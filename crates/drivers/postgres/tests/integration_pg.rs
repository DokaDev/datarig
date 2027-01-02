//! Integration tests against a real PostgreSQL loaded with `dev/init/*.sql`.
//!
//! Connection: `DATARIG_TEST_PG_URL` (e.g.
//! `postgres://datarig:datarig@127.0.0.1:55432/datarig`).
//! * unset locally  -> each test prints a visible `SKIPPED` line to stderr and returns;
//! * unset with `DATARIG_REQUIRE_PG=1` (CI's `integration` job) -> the test fails, so that job
//!   can never silently skip. Other CI jobs run without a database and skip like a local run.
//!
//! Tables a test creates are `public.it_*` with a drop guard, and stale ones of killed runs are
//! swept before the first test (see `pg_clean`), so a run leaves `public` empty.
//!
//! `DATARIG_TEST_DIAL=tcp` runs the suite with every session, test connection and cancel
//! request going through a dialer (`transport::TcpDialer`), as they do through
//! an SSH tunnel; CI runs the suite both ways. The few tests of the direct path's own errors
//! stay direct.

mod pg_clean;
mod pg_proxy;

use datarig_core::driver::{
    CancelFailure, ConnectOptions, DbCommand, DbError, DbEvent, Driver, Outcome, PingError, Session, SessionRole,
    TxOutcome, TxStep,
};
use datarig_core::driver::{PagingMode, ServerMessage, TxRule};
use datarig_core::fault::FaultKind;
use datarig_core::profile::ConnectionConfig;
use datarig_core::transport::{DialError, Dialer, DialerRef, TcpDialer};
use datarig_driver_postgres::PgDriver;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const PAGE: usize = 500;

fn pg_url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_PG_URL") {
        Ok(u) if !u.is_empty() => {
            pg_clean::sweep_stale(&u);
            pg_clean::hold_slot();
            Some(u)
        }
        _ => {
            if std::env::var("DATARIG_REQUIRE_PG").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_PG_URL must be set when DATARIG_REQUIRE_PG=1");
            }
            // Written to the real stderr handle so it is visible even with output capture.
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {test}: set DATARIG_TEST_PG_URL=postgres://datarig:datarig@127.0.0.1:55432/datarig"
            );
            None
        }
    }
}

fn opts(role: SessionRole) -> ConnectOptions {
    ConnectOptions::new(PAGE, role, &format!("it{}", std::process::id())).dialer(dialer())
}

/// The dialer every session of the run goes through (`DATARIG_TEST_DIAL=tcp`), or none.
fn dialer() -> Option<DialerRef> {
    run_dialer().map(|d| DialerRef(d as Arc<dyn Dialer>))
}

fn run_dialer() -> Option<Arc<TcpDialer>> {
    static DIALER: std::sync::OnceLock<Option<Arc<TcpDialer>>> = std::sync::OnceLock::new();
    DIALER
        .get_or_init(|| match std::env::var("DATARIG_TEST_DIAL").as_deref() {
            Ok("tcp") => Some(Arc::new(TcpDialer::default())),
            Ok("") | Err(_) => None,
            Ok(other) => panic!("DATARIG_TEST_DIAL={other}: only `tcp` is known"),
        })
        .clone()
}

/// With `DATARIG_TEST_DIAL=tcp` the suite's sessions really go through the run's dialer.
#[tokio::test(flavor = "multi_thread")]
async fn the_suite_dials_when_asked_to() {
    let Some(url) = pg_url("the_suite_dials_when_asked_to") else { return };
    let Some(d) = run_dialer() else { return };
    let before = d.dials.load(std::sync::atomic::Ordering::SeqCst);
    let mut c = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(c.run(1, "SELECT 1").await, DbEvent::Page { .. }));
    assert!(d.dials.load(std::sync::atomic::Ordering::SeqCst) > before, "the session dialed");
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
}

impl Conn {
    async fn open(url: &str, role: SessionRole) -> Conn {
        Conn::open_with(url, role, false).await
    }

    /// A session of a profile whose policy is read-only (`read_only`) or not.
    async fn open_with(url: &str, role: SessionRole, read_only: bool) -> Conn {
        Conn::open_in(url, role, read_only, Default::default()).await
    }

    /// A session in `context` (a database and schema of the server).
    async fn open_in(
        url: &str,
        role: SessionRole,
        read_only: bool,
        context: datarig_core::driver::SessionContext,
    ) -> Conn {
        let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
        let (tx, rx) = unbounded_channel();
        let session = PgDriver.connect(&cfg, role, opts(role).read_only(read_only).context(context), tx);
        let mut c = Conn { session, rx };
        c.wait(|e| matches!(e, DbEvent::Connected), 10).await;
        c
    }

    /// Wait for the first event matching `pred` (other events are dropped).
    async fn wait(&mut self, pred: impl Fn(&DbEvent) -> bool, secs: u64) -> DbEvent {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.rx.recv()).await {
                Ok(Some(DbEvent::ConnectFailed { error, .. })) => panic!("connect failed: {error:?}"),
                Ok(Some(ev)) if pred(&ev) => return ev,
                Ok(Some(_)) => {}
                Ok(None) => panic!("event channel closed"),
                Err(_) => panic!("timed out after {secs}s waiting for event"),
            }
        }
    }

    async fn result(&mut self, id: u64) -> DbEvent {
        self.wait(
            |e| matches!(e, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id),
            30,
        )
        .await
    }

    async fn run(&mut self, id: u64, sql: &str) -> DbEvent {
        self.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
        });
        self.result(id).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn introspection_lists_schemas_objects_and_catalog() {
    let Some(url) = pg_url("introspection_lists_schemas_objects_and_catalog") else { return };
    let mut c = Conn::open(&url, SessionRole::Meta).await;
    let DbEvent::Schemas(Ok(schemas)) = c.wait(|e| matches!(e, DbEvent::Schemas(_)), 10).await else {
        panic!("schemas failed")
    };
    assert!(schemas.contains(&"analytics".to_string()) && schemas.contains(&"shop".to_string()), "{schemas:?}");
    assert!(schemas.iter().all(|s| s != "pg_catalog" && s != "information_schema" && !s.starts_with("pg_toast")));
    let mut sorted = schemas.clone();
    sorted.sort();
    assert_eq!(schemas, sorted, "schemas must be sorted by name");

    let DbEvent::Catalog(Ok(cat)) = c.wait(|e| matches!(e, DbEvent::Catalog(_)), 10).await else {
        panic!("catalog failed")
    };
    let users = cat.relations.iter().find(|r| r.schema == "shop" && r.name == "users").expect("shop.users in catalog");
    assert_eq!(users.columns[0].name, "id");
    assert_eq!(users.columns[0].type_name, "bigint");
    assert!(cat.relations.iter().any(|r| r.name == "order_summary" && r.is_view));

    c.session.send(DbCommand::LoadObjects { schema: "shop".into() });
    let DbEvent::Objects { result: Ok(objects), .. } = c.wait(|e| matches!(e, DbEvent::Objects { .. }), 10).await
    else {
        panic!("objects failed")
    };
    assert_eq!(objects.tables, ["audit_log", "order_items", "orders", "products", "reviews", "users"]);
    assert_eq!(objects.views, ["order_summary"]);
    assert!(objects.materialized.is_empty(), "order_summary is a plain view");
    // Every table has its estimates, the same as its structure's (one set of rules); the view none.
    assert_eq!(objects.stats.keys().collect::<Vec<_>>(), objects.tables.iter().collect::<Vec<_>>());
    for table in &objects.tables {
        c.session.send(DbCommand::LoadStructure { schema: "shop".into(), table: table.clone() });
        let DbEvent::Structure { result, .. } = c.wait(|e| matches!(e, DbEvent::Structure { .. }), 10).await else {
            unreachable!()
        };
        assert_eq!(result.expect(table).stats().as_ref(), objects.stats.get(table), "{table}");
    }
}

/// Completion's values: an enum column's labels in their order (`enumsortorder`, which
/// `ADD VALUE … BEFORE` makes differ from the labels' creation), also through domains over it
/// (columns of one enum share them), none for an array of it or another type; read with the
/// catalog. The values a check lists come from the table's structure, in the shapes the server
/// writes for `text` and `varchar` columns; the dev database's `shop.orders.status` check too.
#[tokio::test(flavor = "multi_thread")]
async fn enum_and_check_values_for_completion() {
    use datarig_core::sql::dialect::Dialect;
    use datarig_core::sql::values::{CheckValues, check_values};
    let Some(url) = pg_url("enum_and_check_values_for_completion") else { return };
    let schema = format!("zz_values_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TYPE {s}.mood AS ENUM ('b', 'a')"),
        format!("ALTER TYPE {s}.mood ADD VALUE 'c' BEFORE 'b'"),
        format!("ALTER TYPE {s}.mood ADD VALUE 'it''s'"),
        format!("ALTER TYPE {s}.mood ADD VALUE 'back\\slash'"),
        format!("CREATE DOMAIN {s}.d1 AS {s}.mood"),
        format!("CREATE DOMAIN {s}.d2 AS {s}.d1 NOT NULL"),
        format!(
            "CREATE TABLE {s}.t (m {s}.mood, d {s}.d2, arr {s}.mood[], \
             txt text CHECK (txt IN ('x', 'y''z')), vc varchar(10) CHECK (vc IN ('u', 'v')), \
             one text CHECK (one = 'k' OR one = 'l'), n int CHECK (n IN (1, 2)))"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut c = Conn::open(&url, SessionRole::Meta).await;
    let DbEvent::Catalog(Ok(cat)) = c.wait(|e| matches!(e, DbEvent::Catalog(_)), 30).await else {
        panic!("catalog failed")
    };
    let t = cat.relations.iter().find(|r| r.schema == *s && r.name == "t").expect("the table");
    let values = |name: &str| {
        let col = t.columns.iter().find(|c| c.name == name).expect(name);
        col.values.as_ref().map(|v| v.to_vec())
    };
    let labels: Vec<String> = ["c", "b", "a", "it's", "back\\slash"].map(String::from).into();
    assert_eq!(values("m"), Some(labels.clone()));
    assert_eq!(values("d"), Some(labels), "through two domains");
    let (m, d) = (&t.columns[0], &t.columns[1]);
    assert!(std::sync::Arc::ptr_eq(m.values.as_ref().unwrap(), d.values.as_ref().unwrap()), "shared");
    assert_eq!((values("arr"), values("txt"), values("n")), (None, None, None));
    let orders = cat.relations.iter().find(|r| r.schema == "shop" && r.name == "orders").expect("shop.orders");
    assert!(orders.columns.iter().all(|c| c.values.is_none()), "the dev database has no enum");

    let mut structure = async |table: &str, schema: &str| {
        c.session.send(DbCommand::LoadStructure { schema: schema.into(), table: table.into() });
        let DbEvent::Structure { result, .. } = c.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await else {
            unreachable!()
        };
        result.expect(table)
    };
    let st = structure("t", s).await;
    let v = |column: &str, xs: &[&str]| CheckValues {
        column: column.into(),
        values: xs.iter().map(|x| x.to_string()).collect(),
    };
    let mut found = check_values(Dialect::Postgres, &st.checks);
    found.sort_by(|a, b| a.column.cmp(&b.column));
    assert_eq!(found, [v("one", &["k", "l"]), v("txt", &["x", "y'z"]), v("vc", &["u", "v"])], "{:?}", st.checks);
    let st = structure("orders", "shop").await;
    assert_eq!(
        check_values(Dialect::Postgres, &st.checks),
        [v("status", &["pending", "paid", "shipped", "cancelled"])]
    );
}

/// A schema's materialized views are listed with its views and named as materialized (step
/// 2.7.5: the explorer draws them with an icon of their own); partitioned and foreign tables
/// are tables.
#[tokio::test(flavor = "multi_thread")]
async fn materialized_views_are_views_marked_materialized() {
    let Some(url) = pg_url("materialized_views_are_views_marked_materialized") else { return };
    let schema = format!("zz_mv_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.t (id int)"),
        format!("CREATE TABLE {schema}.p (id int) PARTITION BY RANGE (id)"),
        format!("CREATE VIEW {schema}.v AS SELECT id FROM {schema}.t"),
        format!("CREATE MATERIALIZED VIEW {schema}.m AS SELECT id FROM {schema}.t"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut c = Conn::open(&url, SessionRole::Meta).await;
    c.session.send(DbCommand::LoadObjects { schema: schema.clone() });
    let DbEvent::Objects { result: Ok(objects), .. } = c.wait(|e| matches!(e, DbEvent::Objects { .. }), 10).await
    else {
        panic!("objects failed")
    };
    assert_eq!(objects.tables, ["p", "t"]);
    assert_eq!(objects.views, ["m", "v"]);
    assert_eq!(objects.materialized.iter().collect::<Vec<_>>(), ["m"]);
    assert_eq!(objects.stats.keys().collect::<Vec<_>>(), ["m", "p", "t"], "a view has no estimates");
}

/// Key metadata: the metadata session reports the keys of every table
/// after the catalog (single and composite primary keys, foreign keys, unique constraints), and
/// the columns of a JOIN name the table column they come from; an expression names none.
#[tokio::test(flavor = "multi_thread")]
async fn keys_and_column_origins_mark_a_join() {
    use datarig_core::driver::{ColumnOrigin, KeyMarks};
    let Some(url) = pg_url("keys_and_column_origins_mark_a_join") else { return };
    // Tables of its own, so other tests' DDL (in parallel runs) cannot change what it compares.
    let schema = format!("zz_keys_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.a (id int PRIMARY KEY, code text UNIQUE, note text)"),
        format!(
            "CREATE TABLE {schema}.b (a_id int REFERENCES {schema}.a, n int, tag text, \
             PRIMARY KEY (a_id, n), UNIQUE (n, tag))"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    let DbEvent::Keys(Ok(keys)) = meta.wait(|e| matches!(e, DbEvent::Keys(_)), 10).await else { panic!("keys failed") };
    let m = |t: &str, c: &str| keys.marks_by_name("shop", t, c);
    let (pk, fk, uq) = (
        KeyMarks { pk: true, ..KeyMarks::default() },
        KeyMarks { fk: true, ..KeyMarks::default() },
        KeyMarks { unique: true, ..KeyMarks::default() },
    );
    assert_eq!(m("users", "id"), pk);
    assert_eq!(m("users", "email"), uq);
    assert_eq!(m("users", "name"), KeyMarks::default());
    assert_eq!(m("orders", "user_id"), fk);
    assert_eq!(m("order_items", "order_id"), KeyMarks { pk: true, fk: true, unique: false }, "composite PK + FK");
    assert_eq!(m("order_items", "line_no"), pk, "composite PK");
    assert_eq!(m("order_items", "product_id"), fk);
    assert_eq!(
        (m("reviews", "product_id"), m("reviews", "user_id")),
        (KeyMarks { fk: true, unique: true, pk: false }, KeyMarks { fk: true, unique: true, pk: false }),
        "composite UNIQUE"
    );
    assert_eq!(keys.marks_by_name("analytics", "daily_stats", "metric"), pk);
    let own = |k: &datarig_core::driver::KeyCatalog| {
        [("a", "id"), ("a", "code"), ("a", "note"), ("b", "a_id"), ("b", "n"), ("b", "tag")]
            .map(|(t, c)| k.marks_by_name(&schema, t, c))
    };
    let both = |pk, fk, unique| KeyMarks { pk, fk, unique };
    let want = [pk, uq, KeyMarks::default(), both(true, true, false), both(true, false, true), uq];
    assert_eq!(own(&keys), want);
    // Asked again (a refresh), the same for its own tables (the rest of the catalog may change
    // under parallel runs).
    meta.session.send(DbCommand::LoadKeys);
    let DbEvent::Keys(Ok(again)) = meta.wait(|e| matches!(e, DbEvent::Keys(_)), 10).await else { panic!() };
    assert_eq!(own(&again), want);

    let mut q = Conn::open(&url, SessionRole::Query).await;
    let sql = "SELECT o.id, o.user_id, u.email, u.name, i.order_id, i.line_no, i.product_id, \
               o.total_amount * 2 AS doubled, now() AS at \
               FROM shop.orders o JOIN shop.users u ON u.id = o.user_id \
               JOIN shop.order_items i ON i.order_id = o.id LIMIT 3";
    let DbEvent::Page { columns: Some(cols), .. } = q.run(1, sql).await else { panic!("no rows") };
    let marks: Vec<KeyMarks> = cols.iter().map(|c| keys.marks(c.origin.as_ref())).collect();
    assert_eq!(
        marks,
        [
            pk,
            fk,
            uq,
            KeyMarks::default(),
            KeyMarks { pk: true, fk: true, unique: false },
            pk,
            fk,
            KeyMarks::default(),
            KeyMarks::default()
        ]
    );
    assert!(cols[7].origin.is_none() && cols[8].origin.is_none(), "expressions have no origin");
    let Some(ColumnOrigin::Pg { table, .. }) = cols[2].origin else { panic!("a table's oid") };
    let users = keys.table(table).unwrap();
    assert_eq!((users.schema.as_str(), users.name.as_str()), ("shop", "users"));
}

/// The keys tell which functions only read: none of the name is `VOLATILE` in the schema, nor
/// what an aggregate calls; without a schema, in every schema that has the name. A procedure, a
/// built-in and a name that is not there are not known to.
#[tokio::test(flavor = "multi_thread")]
async fn the_keys_tell_which_functions_only_read() {
    let Some(url) = pg_url("the_keys_tell_which_functions_only_read") else { return };
    let s = format!("zz_fns_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &s);
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE FUNCTION {s}.zz_fixed(int) RETURNS int IMMUTABLE LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE FUNCTION {s}.zz_stable(int) RETURNS int STABLE LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE FUNCTION {s}.zz_any(int) RETURNS int LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE FUNCTION {s}.zz_two(int) RETURNS int IMMUTABLE LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE FUNCTION {s}.zz_two(text) RETURNS text LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE FUNCTION {s}.zz_step(int, int) RETURNS int LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE AGGREGATE {s}.zz_sum(int) (sfunc = int4pl, stype = int)"),
        format!("CREATE AGGREGATE {s}.zz_steps(int) (sfunc = {s}.zz_step, stype = int)"),
        format!("CREATE PROCEDURE {s}.zz_proc() LANGUAGE sql AS 'SELECT 1'"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    let DbEvent::Keys(Ok(keys)) = meta.wait(|e| matches!(e, DbEvent::Keys(_)), 10).await else { panic!("keys failed") };
    for (name, reads) in [
        ("zz_fixed", true),
        ("zz_stable", true),
        ("zz_any", false),
        ("zz_two", false),
        ("zz_sum", true),
        ("zz_steps", false),
        ("zz_proc", false),
        ("zz_gone", false),
        ("lower", false),
    ] {
        assert_eq!(keys.only_reads(&[s.clone(), name.to_string()]), reads, "{name}");
        assert_eq!(keys.only_reads(&[name.to_string()]), reads, "{name} without a schema");
    }
    assert!(!keys.only_reads(&["public".to_string(), "zz_fixed".to_string()]), "of another schema");
}

/// A table's structure: exact columns (identity, stored generated, defaults), the
/// primary key, foreign keys (multi-column, `ON DELETE CASCADE`, `ON UPDATE SET NULL`), indexes
/// (partial, expression, gin, `INCLUDE`, the key's), checks and triggers (enabled and disabled);
/// no row estimate before the table is analyzed (never 0), one after; a partitioned table sums
/// its partitions (no size either before they have statistics); a view has its `INSTEAD OF`
/// trigger, a materialized view its index; quoted names work, and a table that does not exist
/// is the server's error. Each read is one unnamed
/// statement (one Parse on the wire), and the dev tables are not touched.
#[tokio::test(flavor = "multi_thread")]
async fn table_structure_reads_the_catalog_in_one_statement() {
    use datarig_core::driver::structure::*;
    let Some(url) = pg_url("table_structure_reads_the_catalog_in_one_statement") else { return };
    let schema = format!("zz_struct_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    // Autovacuum off where the test expects no statistics yet: nothing analyzes them behind the
    // test's back (the partitions' 400 rows are enough for it to).
    let off = "WITH (autovacuum_enabled = false)";
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TYPE {s}.mood AS ENUM ('sad', 'ok', 'happy')"),
        format!("CREATE DOMAIN {s}.dmood AS {s}.mood"),
        format!("CREATE TABLE {s}.moods (m {s}.mood, d {s}.dmood, ms {s}.mood[], c text COLLATE \"C\")"),
        format!("CREATE TABLE {s}.dups (v int NOT NULL, w int UNIQUE DEFERRABLE)"),
        format!("INSERT INTO {s}.dups VALUES (1), (1)"),
        format!(
            "CREATE TABLE {s}.parent (a int, b int, code text, PRIMARY KEY (a, b), CONSTRAINT parent_code_key UNIQUE (code))"
        ),
        format!(
            "CREATE TABLE {s}.child (\
             id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, pa int NOT NULL, pb int NOT NULL, \
             qty int NOT NULL DEFAULT 1 CONSTRAINT child_qty_check CHECK (qty > 0), doc jsonb, \
             twice int GENERATED ALWAYS AS (qty * 2) STORED, note text, \
             CONSTRAINT child_parent_fkey FOREIGN KEY (pa, pb) REFERENCES {s}.parent (a, b) ON DELETE CASCADE, \
             CONSTRAINT child_note_fkey FOREIGN KEY (note) REFERENCES {s}.parent (code) ON UPDATE SET NULL) {off}"
        ),
        format!(
            "CREATE INDEX child_note_partial ON {s}.child (note COLLATE \"C\" text_pattern_ops, qty NULLS FIRST) \
             WHERE note IS NOT NULL"
        ),
        format!("CREATE INDEX child_lower_note ON {s}.child (lower(note) DESC)"),
        format!("CREATE INDEX child_doc_gin ON {s}.child USING gin (doc)"),
        format!("CREATE UNIQUE INDEX child_pa_key ON {s}.child (pa) INCLUDE (qty)"),
        format!("CREATE FUNCTION {s}.touch() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$"),
        format!(
            "CREATE TRIGGER child_touch BEFORE INSERT OR UPDATE OF qty, note ON {s}.child FOR EACH ROW \
             WHEN (NEW.note <> ') EXECUTE (') EXECUTE FUNCTION {s}.touch()"
        ),
        format!("CREATE TRIGGER child_audit AFTER DELETE ON {s}.child FOR EACH STATEMENT EXECUTE FUNCTION {s}.touch()"),
        format!("ALTER TABLE {s}.child DISABLE TRIGGER child_audit"),
        format!("INSERT INTO {s}.parent SELECT g, g, 'c' || g FROM generate_series(1, 3) g"),
        format!("ANALYZE {s}.parent"),
        format!("CREATE TABLE {s}.part (id int, at date) PARTITION BY RANGE (at)"),
        format!(
            "CREATE TABLE {s}.part_2025 PARTITION OF {s}.part FOR VALUES FROM ('2025-01-01') TO ('2026-01-01') {off}"
        ),
        format!(
            "CREATE TABLE {s}.part_2026 PARTITION OF {s}.part FOR VALUES FROM ('2026-01-01') TO ('2027-01-01') {off}"
        ),
        format!("INSERT INTO {s}.part SELECT g, date '2025-06-01' + g FROM generate_series(1, 400) g"),
        format!("CREATE MATERIALIZED VIEW {s}.mv {off} AS SELECT pa, count(*) AS n FROM {s}.child GROUP BY pa"),
        format!("CREATE INDEX mv_pa ON {s}.mv (pa)"),
        format!("CREATE VIEW {s}.v AS SELECT id, qty FROM {s}.child"),
        format!("CREATE TRIGGER v_ins INSTEAD OF INSERT ON {s}.v FOR EACH ROW EXECUTE FUNCTION {s}.touch()"),
        format!(r#"CREATE TABLE {s}."Odd ""Name""" (x int)"#),
        format!(
            "CREATE TABLE {s}.keyed (k1 int, k2 text, lo int, hi int, note text, \"Mixed Case\" int, \"user\" int, \
             PRIMARY KEY (k2, k1), CONSTRAINT keyed_pair_key UNIQUE (hi, lo), \
             CONSTRAINT keyed_parent_fkey FOREIGN KEY (hi, lo) REFERENCES {s}.parent (a, b), \
             CONSTRAINT keyed_range_check CHECK (lo < hi))"
        ),
        format!(
            "CREATE INDEX keyed_mixed ON {s}.keyed (note COLLATE \"C\" text_pattern_ops, lower(note) DESC, \
             \"Mixed Case\" DESC NULLS LAST) INCLUDE (hi, k1)"
        ),
        format!(
            "CREATE TRIGGER keyed_touch BEFORE UPDATE OF note, \"Mixed Case\", \"user\" ON {s}.keyed \
             FOR EACH ROW EXECUTE FUNCTION {s}.touch()"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    // Building a unique index on values that are not unique fails, and leaves it invalid.
    let failed = pg_clean::run_fresh(&url, &format!("CREATE UNIQUE INDEX CONCURRENTLY dups_v ON {s}.dups (v)"));
    assert!(failed.is_err(), "{failed:?}");
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut meta = Conn::open(&proxy.url(&url), SessionRole::Meta).await;
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut read = async |table: &str| {
        let parses = proxy.sent().iter().filter(|m| matches!(m, pg_proxy::Sent::Parse(_))).count();
        meta.session.send(DbCommand::LoadStructure { schema: schema.clone(), table: table.to_string() });
        let ev = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await;
        let DbEvent::Structure { schema: sch, table: t, result } = ev else { unreachable!() };
        assert_eq!((sch.as_str(), t.as_str()), (schema.as_str(), table));
        let sent = proxy.sent();
        let new: Vec<_> = sent.iter().filter(|m| matches!(m, pg_proxy::Sent::Parse(_))).skip(parses).collect();
        assert_eq!(new.len(), 1, "{table}: one statement: {new:?}");
        result.map(|b| *b)
    };
    // Enum labels through a domain, none for an array of the enum; a column's collation.
    let moods = read("moods").await.expect("moods");
    let mood = ["sad", "ok", "happy"];
    let labels: Vec<&[String]> = moods.columns.iter().map(|c| &c.enum_labels[..]).collect();
    assert_eq!(labels, [&mood[..], &mood[..], &[], &[]]);
    let collations: Vec<_> = moods.columns.iter().map(|c| c.collation.clone()).collect();
    let c = Collation { name: "C".into(), charset: None, deterministic: true };
    assert_eq!(collations, [None, None, None, Some(c)]);
    let dups = read("dups").await.expect("dups");
    let valid: Vec<(&str, bool, bool)> = dups.indexes.iter().map(|x| (x.name.as_str(), x.unique, x.valid)).collect();
    assert_eq!(valid, [("dups_v", true, false), ("dups_w_key", true, false)], "a deferrable key may not hold");
    let child = read("child").await.expect("child");
    let names = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let col = |name: &str, ty: &str, not_null: bool, default: Option<&str>, fill: ColumnFill| StructureColumn {
        name: name.into(),
        type_name: ty.into(),
        not_null,
        default: default.map(str::to_string),
        fill,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    };
    assert_eq!(
        child.columns,
        [
            col("id", "bigint", true, None, ColumnFill::IdentityAlways),
            col("pa", "integer", true, None, ColumnFill::Default),
            col("pb", "integer", true, None, ColumnFill::Default),
            col("qty", "integer", true, Some("1"), ColumnFill::Default),
            col("doc", "jsonb", false, None, ColumnFill::Default),
            col("twice", "integer", false, None, ColumnFill::Stored("qty * 2".into())),
            StructureColumn {
                collation: Some(Collation { name: "default".into(), charset: None, deterministic: true }),
                ..col("note", "text", false, None, ColumnFill::Default)
            },
        ]
    );
    assert_eq!(
        child.primary_key,
        Some(KeyConstraint {
            name: "child_pkey".into(),
            columns: names(&["id"]),
            definition: "PRIMARY KEY (id)".into()
        })
    );
    assert_eq!(
        child.foreign_keys,
        [
            ForeignKey {
                name: "child_note_fkey".into(),
                columns: names(&["note"]),
                ref_schema: schema.clone(),
                ref_table: "parent".into(),
                ref_columns: names(&["code"]),
                on_delete: FkAction::NoAction,
                on_update: FkAction::SetNull,
                definition: format!("FOREIGN KEY (note) REFERENCES {s}.parent(code) ON UPDATE SET NULL"),
            },
            ForeignKey {
                name: "child_parent_fkey".into(),
                columns: names(&["pa", "pb"]),
                ref_schema: schema.clone(),
                ref_table: "parent".into(),
                ref_columns: names(&["a", "b"]),
                on_delete: FkAction::Cascade,
                on_update: FkAction::NoAction,
                definition: format!("FOREIGN KEY (pa, pb) REFERENCES {s}.parent(a, b) ON DELETE CASCADE"),
            },
        ]
    );
    let index =
        |name: &str, cols: &[&str], include: &[&str], unique, method: &str, predicate: Option<&str>, key, def: &str| {
            Index {
                name: name.into(),
                columns: names(cols),
                options: vec![String::new(); cols.len()],
                include: names(include),
                key_columns: cols.iter().map(|c| Some(c.to_string())).collect(),
                include_columns: names(include),
                unique,
                method: method.into(),
                predicate: predicate.map(str::to_string),
                primary: key,
                constraint: key,
                definition: def.to_string(),
                valid: true,
            }
        };
    let mut expected = [
        index(
            "child_doc_gin",
            &["doc"],
            &[],
            false,
            "gin",
            None,
            false,
            &format!("CREATE INDEX child_doc_gin ON {s}.child USING gin (doc)"),
        ),
        index(
            "child_lower_note",
            &["lower(note)"],
            &[],
            false,
            "btree",
            None,
            false,
            &format!("CREATE INDEX child_lower_note ON {s}.child USING btree (lower(note) DESC)"),
        ),
        index(
            "child_note_partial",
            &["note", "qty"],
            &[],
            false,
            "btree",
            Some("note IS NOT NULL"),
            false,
            &format!(
                "CREATE INDEX child_note_partial ON {s}.child USING btree \
                     (note COLLATE \"C\" text_pattern_ops, qty NULLS FIRST) WHERE (note IS NOT NULL)"
            ),
        ),
        index(
            "child_pa_key",
            &["pa"],
            &["qty"],
            true,
            "btree",
            None,
            false,
            &format!("CREATE UNIQUE INDEX child_pa_key ON {s}.child USING btree (pa) INCLUDE (qty)"),
        ),
        index(
            "child_pkey",
            &["id"],
            &[],
            true,
            "btree",
            None,
            true,
            &format!("CREATE UNIQUE INDEX child_pkey ON {s}.child USING btree (id)"),
        ),
    ];
    // Each key's collation, operator class and order, when not the defaults (no lock: catalogs).
    expected[1].options = names(&["DESC"]);
    // An expression is no column of the table.
    expected[1].key_columns = vec![None];
    expected[2].options = names(&["COLLATE \"C\" text_pattern_ops", "NULLS FIRST"]);
    assert_eq!(child.indexes, expected);
    for x in &child.indexes {
        let keys = format!("({})", x.keys().join(", "));
        assert!(x.definition.contains(&keys), "{keys} as the server prints it: {}", x.definition);
    }
    assert!(child.unique_constraints.is_empty(), "a unique index is no constraint");
    assert_eq!(
        child.checks,
        [CheckConstraint {
            name: "child_qty_check".into(),
            expression: "qty > 0".into(),
            columns: names(&["qty"]),
            of_column: false,
            definition: "CHECK (qty > 0)".into()
        }]
    );
    assert_eq!(
        child.triggers,
        [
            Trigger {
                name: "child_audit".into(),
                timing: TriggerTiming::After,
                events: vec![TriggerEvent::Delete],
                for_each_row: false,
                function: format!("{s}.touch"),
                enabled: false,
                update_columns: Vec::new(),
                condition: None,
                definition: format!(
                    "CREATE TRIGGER child_audit AFTER DELETE ON {s}.child FOR EACH STATEMENT EXECUTE FUNCTION {s}.touch()"
                ),
            },
            Trigger {
                name: "child_touch".into(),
                timing: TriggerTiming::Before,
                events: vec![TriggerEvent::Insert, TriggerEvent::Update],
                for_each_row: true,
                function: format!("{s}.touch"),
                enabled: true,
                update_columns: names(&["qty", "note"]),
                condition: Some("new.note <> ') EXECUTE ('::text".into()),
                definition: format!(
                    "CREATE TRIGGER child_touch BEFORE INSERT OR UPDATE OF qty, note ON {s}.child FOR EACH ROW \
                     WHEN (new.note <> ') EXECUTE ('::text) EXECUTE FUNCTION {s}.touch()"
                ),
            },
        ]
    );
    assert_eq!(child.kind, RelationKind::Table);
    assert_eq!(child.estimated_rows, None, "never analyzed: unknown, not 0");
    assert_eq!(child.total_bytes, None, "no statistics yet: its indexes' pages are not its size");
    let m = |c| child.marks(c);
    assert_eq!(
        (m("id").pk, m("pa").fk, m("pa").unique, m("note").fk, m("qty").unique),
        (true, true, true, true, false)
    );

    let parent = read("parent").await.expect("parent");
    assert_eq!(parent.estimated_rows, Some(3), "analyzed");
    assert_eq!(parent.primary_key.as_ref().map(|k| k.columns.clone()), Some(names(&["a", "b"])));
    assert_eq!(
        parent.unique_constraints,
        [KeyConstraint {
            name: "parent_code_key".into(),
            columns: names(&["code"]),
            definition: "UNIQUE (code)".into()
        }]
    );

    // The columns each key, index and check covers, from the catalog's positions (`indkey`,
    // `conkey`, `confkey`): in the key's order, an expression's key none, `INCLUDE` last.
    let keyed = read("keyed").await.expect("keyed");
    let item = |g, k| keyed.item_columns(g, k);
    let plain = |c: &str| ItemColumn {
        column: Some(c.into()),
        text: c.into(),
        options: String::new(),
        include: false,
        references: None,
    };
    assert_eq!(item(StructureGroup::PrimaryKey, 0), [plain("k2"), plain("k1")]);
    assert_eq!(item(StructureGroup::UniqueConstraints, 0), [plain("hi"), plain("lo")]);
    assert_eq!(
        item(StructureGroup::ForeignKeys, 0),
        [
            ItemColumn { references: Some("a".into()), ..plain("hi") },
            ItemColumn { references: Some("b".into()), ..plain("lo") }
        ]
    );
    assert_eq!(keyed.checks[0].columns, names(&["lo", "hi"]));
    assert_eq!(item(StructureGroup::CheckConstraints, 0), [plain("lo"), plain("hi")]);
    let mixed = keyed.indexes.iter().position(|i| i.name == "keyed_mixed").expect("keyed_mixed");
    assert_eq!(keyed.indexes[mixed].key_columns, [Some("note".to_string()), None, Some("Mixed Case".to_string())]);
    assert_eq!(keyed.indexes[mixed].include_columns, names(&["hi", "k1"]));
    assert_eq!(
        item(StructureGroup::Indexes, mixed),
        [
            ItemColumn { options: "COLLATE \"C\" text_pattern_ops".into(), ..plain("note") },
            ItemColumn { column: None, text: "lower(note)".into(), options: "DESC".into(), ..plain("") },
            ItemColumn { options: "DESC NULLS LAST".into(), ..plain("Mixed Case") },
            ItemColumn { include: true, ..plain("hi") },
            ItemColumn { include: true, ..plain("k1") },
        ]
    );
    // `UPDATE OF` names its columns as SQL writes them, as the index's keys are.
    assert_eq!(keyed.triggers[0].update_columns, names(&["note", "\"Mixed Case\"", "\"user\""]));
    assert!(keyed.indexes[mixed].columns[2].starts_with("\"Mixed Case\""), "{:?}", keyed.indexes[mixed].columns);
    let pkey = keyed.indexes.iter().position(|i| i.name == "keyed_pkey").expect("keyed_pkey");
    assert_eq!(item(StructureGroup::Indexes, pkey), [plain("k2"), plain("k1")]);

    let part = read("part").await.expect("part");
    assert_eq!((part.kind, part.estimated_rows), (RelationKind::PartitionedTable, None), "partitions never analyzed");
    assert_eq!(part.total_bytes, None, "no statistics yet: the size is unknown too, not 0");
    pg_clean::run_fresh(&url, &format!("ANALYZE {s}.part")).unwrap();
    let part = read("part").await.expect("part");
    assert_eq!(part.estimated_rows, Some(400), "the partitions' estimates");
    assert!(part.total_bytes.is_some_and(|b| b > 0), "its partitions' size: {:?}", part.total_bytes);

    let mv = read("mv").await.expect("mv");
    assert_eq!(mv.kind, RelationKind::MaterializedView);
    assert_eq!(mv.indexes.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["mv_pa"]);
    assert_eq!(mv.total_bytes, None, "never analyzed");
    pg_clean::run_fresh(&url, &format!("ANALYZE {s}.mv")).unwrap();
    assert!(read("mv").await.expect("mv").total_bytes.is_some_and(|b| b > 0), "analyzed: its index's pages");
    let v = read("v").await.expect("v");
    assert_eq!((v.kind, v.estimated_rows, v.total_bytes), (RelationKind::View, None, None));
    assert_eq!(v.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "qty"]);
    let t = &v.triggers[0];
    assert_eq!(
        (t.timing, t.events.as_slice(), t.for_each_row),
        (TriggerTiming::InsteadOf, [TriggerEvent::Insert].as_slice(), true)
    );

    let odd = read("Odd \"Name\"").await.expect("a quoted name");
    assert_eq!(odd.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["x"]);
    match read("no_such_table").await {
        Err(DbError::Server(e)) => assert!(e.contains("does not exist"), "{e}"),
        other => panic!("{other:?}"),
    }
    // The metadata session still answers (a failed read leaves nothing open).
    assert!(read("parent").await.is_ok());
}

/// A foreign key that references a partitioned table is listed once. The server keeps one more
/// row of it per partition of the referenced table, on the referencing table, under names of
/// its own (`c_pid_fkey1`, ...); those are its parts, not keys of their own. A partition of a
/// referencing partitioned table still lists the key it inherits.
#[tokio::test(flavor = "multi_thread")]
async fn table_structure_lists_a_key_to_a_partitioned_table_once() {
    let Some(url) = pg_url("table_structure_lists_a_key_to_a_partitioned_table_once") else { return };
    let schema = format!("zz_fkpart_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.p (id int PRIMARY KEY) PARTITION BY RANGE (id)"),
        format!("CREATE TABLE {s}.p1 PARTITION OF {s}.p FOR VALUES FROM (0) TO (10)"),
        format!("CREATE TABLE {s}.p2 PARTITION OF {s}.p FOR VALUES FROM (10) TO (20)"),
        format!("CREATE TABLE {s}.c (id int PRIMARY KEY, pid int REFERENCES {s}.p (id))"),
        format!("CREATE TABLE {s}.cp (id int, pid int REFERENCES {s}.p (id)) PARTITION BY RANGE (id)"),
        format!("CREATE TABLE {s}.cp1 PARTITION OF {s}.cp FOR VALUES FROM (0) TO (10)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut read = async |table: &str| {
        meta.session.send(DbCommand::LoadStructure { schema: schema.clone(), table: table.to_string() });
        let ev = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await;
        let DbEvent::Structure { result, .. } = ev else { unreachable!() };
        result.map(|b| *b).unwrap_or_else(|e| panic!("{table}: {e:?}"))
    };
    for (table, name) in [("c", "c_pid_fkey"), ("cp", "cp_pid_fkey"), ("cp1", "cp_pid_fkey")] {
        let keys: Vec<(String, String, String)> =
            read(table).await.foreign_keys.into_iter().map(|k| (k.name, k.ref_schema, k.ref_table)).collect();
        assert_eq!(keys, [(name.to_string(), schema.clone(), "p".to_string())], "{table}");
    }
}

/// The connect key read keeps every foreign key as a link, and the relations graph built from
/// it alone: a composite key keeps its column pairs in the key's order (not the tables'); a
/// self-reference is a loop; a key may reference a unique key that is not the primary key, or a
/// table of another schema; the parent side is "one" for a NOT NULL key and "zero or one" for a
/// nullable or NOT VALID one; the child side is "zero or one" when the key is the child's own
/// unique key with the same collation or another deterministic one (`"C"` against
/// the database's default). A key to a partitioned table is one link (the rows the server adds
/// per referenced partition are left out), and the key of a partitioned table counts once
/// though each partition holds its own copy; partitions fold into their table.
#[tokio::test(flavor = "multi_thread")]
async fn connect_keys_read_the_links_between_tables() {
    use datarig_core::driver::keys::{Link, LinkState, LinkTarget, Links};
    use datarig_core::relations::{self, Card, Node, Unknown};
    let Some(url) = pg_url("connect_keys_read_the_links_between_tables") else { return };
    let (s, s2) = (format!("zz_rel_{}", std::process::id()), format!("zz_rel2_{}", std::process::id()));
    let _guard = SchemaGuard::new(&url, &s);
    let _guard2 = SchemaGuard::new(&url, &s2);
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE SCHEMA {s2}"),
        format!("CREATE TABLE {s}.pair (a int, b int, PRIMARY KEY (a, b))"),
        format!(
            "CREATE TABLE {s}.comp (id int PRIMARY KEY, x int NOT NULL, y int NOT NULL, \
             CONSTRAINT comp_pair FOREIGN KEY (y, x) REFERENCES {s}.pair (a, b))"
        ),
        format!("CREATE TABLE {s}.node (id int PRIMARY KEY, parent int CONSTRAINT node_parent REFERENCES {s}.node)"),
        format!("CREATE TABLE {s}.acct (id int PRIMARY KEY, code text NOT NULL UNIQUE)"),
        format!(
            "CREATE TABLE {s}.by_code (id int PRIMARY KEY, code text NOT NULL CONSTRAINT by_code_acct REFERENCES {s}.acct (code))"
        ),
        format!("CREATE TABLE {s}.maybe (id int PRIMARY KEY, acct_id int CONSTRAINT maybe_acct REFERENCES {s}.acct)"),
        format!(
            "CREATE TABLE {s}.sure (id int PRIMARY KEY, acct_id int NOT NULL CONSTRAINT sure_acct REFERENCES {s}.acct)"
        ),
        format!("CREATE TABLE {s}.profile (code text PRIMARY KEY CONSTRAINT profile_acct REFERENCES {s}.acct (code))"),
        format!(
            "CREATE TABLE {s}.badge (code text COLLATE \"C\" PRIMARY KEY CONSTRAINT badge_acct REFERENCES {s}.acct (code))"
        ),
        format!(
            "CREATE TABLE {s2}.ext (id int PRIMARY KEY, acct_id int NOT NULL CONSTRAINT ext_acct REFERENCES {s}.acct)"
        ),
        format!("CREATE TABLE {s}.legacy (id int PRIMARY KEY, acct_id int NOT NULL)"),
        format!(
            "ALTER TABLE {s}.legacy ADD CONSTRAINT legacy_acct FOREIGN KEY (acct_id) REFERENCES {s}.acct NOT VALID"
        ),
        format!("CREATE TABLE {s}.ev (id int PRIMARY KEY) PARTITION BY RANGE (id)"),
        format!("CREATE TABLE {s}.ev1 PARTITION OF {s}.ev FOR VALUES FROM (0) TO (10)"),
        format!("CREATE TABLE {s}.ev2 PARTITION OF {s}.ev FOR VALUES FROM (10) TO (20)"),
        format!(
            "CREATE TABLE {s}.ev_ref (id int PRIMARY KEY, ev_id int NOT NULL CONSTRAINT ev_ref_ev REFERENCES {s}.ev)"
        ),
        format!(
            "CREATE TABLE {s}.log (id int, acct_id int NOT NULL CONSTRAINT log_acct REFERENCES {s}.acct, \
             PRIMARY KEY (id)) PARTITION BY RANGE (id)"
        ),
        format!("CREATE TABLE {s}.log1 PARTITION OF {s}.log FOR VALUES FROM (0) TO (10)"),
        format!("CREATE TABLE {s}.log2 PARTITION OF {s}.log FOR VALUES FROM (10) TO (20)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    let DbEvent::Keys(Ok(keys)) = meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await else { panic!("keys failed") };
    let Links::Read(links) = keys.links() else { panic!("links not read: {:?}", keys.links()) };
    assert!(keys.every_table());
    let id = |schema: &str, t: &str| keys.table_id(schema, t).unwrap_or_else(|| panic!("{schema}.{t}"));
    let name_of = |node: Node| match node {
        Node::Table(t) => keys.table(t).map(|t| t.name.clone()).unwrap_or_default(),
        Node::Stub(i) => format!("stub {i}"),
    };
    let column_names = |table: u32, numbers: &[i16]| -> Vec<String> {
        numbers.iter().map(|n| keys.table(table).unwrap().columns[n].name.clone()).collect()
    };
    let own: Vec<&Link> =
        links.iter().filter(|l| keys.table(l.table).is_some_and(|t| t.schema == s || t.schema == s2)).collect();
    // The rows of one key: a key to a partitioned table is one (its per-partition rows are left
    // out); a partitioned table's key is its own and each partition's copy.
    let count = |table: &str| own.iter().filter(|l| keys.table(l.table).unwrap().name == table).count();
    assert_eq!([count("ev_ref"), count("log"), count("log1"), count("log2")], [1, 1, 1, 1]);
    let comp = own.iter().find(|l| l.name.as_deref() == Some("comp_pair")).unwrap();
    let LinkTarget::Id { table: pair, columns: pair_columns } = &comp.target else { panic!("{comp:?}") };
    assert_eq!(*pair, id(&s, "pair"));
    assert_eq!(
        (column_names(comp.table, &comp.columns), column_names(*pair, pair_columns)),
        (vec!["y".to_string(), "x".to_string()], vec!["a".to_string(), "b".to_string()]),
        "the key's order"
    );
    let states: Vec<(Option<&str>, LinkState)> =
        own.iter().filter(|l| l.state != LinkState::Enforced).map(|l| (l.name.as_deref(), l.state)).collect();
    assert_eq!(states, [(Some("legacy_acct"), LinkState::NotValidated)]);

    let g = relations::build(&keys).expect("links were read");
    // Every edge of the two schemas: (link, child, parent, parent side, child side).
    let mut edges: Vec<(String, String, String, Card, Card)> = g
        .edges()
        .iter()
        .filter(|e| own.iter().any(|l| std::ptr::eq(*l, &links[e.link])))
        .map(|e| {
            assert_eq!(e.multiplicity.unknown, Unknown::default(), "{e:?}");
            let name = links[e.link].name.clone().unwrap_or_default();
            (name, name_of(e.from), name_of(e.to), e.multiplicity.parent, e.multiplicity.child)
        })
        .collect();
    edges.sort_by(|a, b| a.0.cmp(&b.0));
    let e =
        |n: &str, from: &str, to: &str, parent, child| (n.to_string(), from.to_string(), to.to_string(), parent, child);
    use Card::{Many, One, ZeroOrOne};
    assert_eq!(
        edges,
        [
            e("badge_acct", "badge", "acct", One, ZeroOrOne),
            e("by_code_acct", "by_code", "acct", One, Many),
            e("comp_pair", "comp", "pair", One, Many),
            e("ev_ref_ev", "ev_ref", "ev", One, Many),
            e("ext_acct", "ext", "acct", One, Many),
            e("legacy_acct", "legacy", "acct", ZeroOrOne, Many),
            e("log_acct", "log", "acct", One, Many),
            e("maybe_acct", "maybe", "acct", ZeroOrOne, Many),
            e("node_parent", "node", "node", ZeroOrOne, Many),
            e("profile_acct", "profile", "acct", One, ZeroOrOne),
            e("sure_acct", "sure", "acct", One, Many),
        ]
    );
    let parts = |t: &str| -> Vec<String> {
        let mut p: Vec<String> = g.partitions(id(&s, t)).iter().map(|p| name_of(Node::Table(*p))).collect();
        p.sort();
        p
    };
    assert_eq!(
        (parts("ev"), parts("log")),
        (vec!["ev1".to_string(), "ev2".into()], vec!["log1".to_string(), "log2".into()])
    );
    assert_eq!(g.node_of(id(&s, "log2")), Node::Table(id(&s, "log")));
    // The one-hop neighbourhood of the account table: every table that references it, once
    // (the partitioned table for its partitions), none that it references.
    let around = g.neighbourhood(id(&s, "acct"));
    let mut neighbours: Vec<String> = around.neighbours.iter().map(|n| name_of(*n)).collect();
    neighbours.sort();
    assert_eq!(neighbours, ["badge", "by_code", "ext", "legacy", "log", "maybe", "profile", "sure"]);
    assert!(around.outgoing.is_empty());
    let node = g.neighbourhood(id(&s, "node"));
    assert_eq!((node.outgoing.len(), node.incoming.len(), node.neighbours.len()), (1, 0, 0), "a loop");
}

/// A unique index makes its columns a key of the relations graph only when it compares them as
/// the columns do: a unique index `COLLATE "C"` on a case-blind column (a nondeterministic ICU
/// collation) lets in `a` and `A`, which the column and the link take for one value, so a link
/// on it is "many" on the child side; a plain unique index on the same column makes it "zero
/// or one". An index of another operator class (`text_pattern_ops`) counts as none too. Every
/// unique index still marks its column.
#[tokio::test(flavor = "multi_thread")]
async fn connect_keys_take_only_keys_that_compare_as_their_columns() {
    use datarig_core::driver::KeyMarks;
    use datarig_core::relations::{self, Card};
    let Some(url) = pg_url("connect_keys_take_only_keys_that_compare_as_their_columns") else { return };
    let s = format!("zz_relci_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &s);
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE COLLATION {s}.ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false)"),
        format!("CREATE TABLE {s}.acct (code text COLLATE {s}.ci PRIMARY KEY)"),
        format!("CREATE TABLE {s}.bin (code text COLLATE {s}.ci NOT NULL CONSTRAINT bin_acct REFERENCES {s}.acct)"),
        format!("CREATE UNIQUE INDEX bin_code ON {s}.bin (code COLLATE \"C\")"),
        format!("CREATE TABLE {s}.plain (code text COLLATE {s}.ci NOT NULL CONSTRAINT plain_acct REFERENCES {s}.acct)"),
        format!("CREATE UNIQUE INDEX plain_code ON {s}.plain (code)"),
        format!("CREATE TABLE {s}.word (code text PRIMARY KEY)"),
        format!("CREATE TABLE {s}.pat (code text NOT NULL CONSTRAINT pat_word REFERENCES {s}.word)"),
        format!("CREATE UNIQUE INDEX pat_code ON {s}.pat (code text_pattern_ops)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    let DbEvent::Keys(Ok(keys)) = meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await else { panic!("keys failed") };
    let g = relations::build(&keys).expect("links were read");
    let card = |table: &str| -> (Card, Card) {
        let id = keys.table_id(&s, table).unwrap();
        let e = &g.edges()[g.outgoing(g.node_of(id))[0]];
        assert!(!e.multiplicity.unknown.child_keys && !e.multiplicity.unknown.comparison, "{table}: {e:?}");
        (e.multiplicity.parent, e.multiplicity.child)
    };
    assert_eq!(
        [card("bin"), card("plain"), card("pat")],
        [(Card::One, Card::Many), (Card::One, Card::ZeroOrOne), (Card::One, Card::Many)]
    );
    let uq = KeyMarks { fk: true, unique: true, pk: false };
    assert_eq!(["bin", "plain", "pat"].map(|t| keys.marks_by_name(&s, t, "code")), [uq, uq, uq]);
}

/// A lookup never waits on another session. Another session's `ACCESS EXCLUSIVE` lock on a
/// table, held (an `ALTER TABLE`) or waited for behind a reader (a migration queued behind a
/// long transaction): the table's structure answers at once with `DbError::Locked`, and the
/// metadata session has asked for no lock on the table meanwhile (none in `pg_locks`), so it
/// waits behind no one and no one waits behind it. A partitioned table whose partition is
/// locked still has its structure and size (statistics: no lock on the partition). Without a
/// lock the size is the statistics' estimate, in whole pages, and a read after the lock is
/// gone works. Listing the schema's objects with their estimates takes no lock on any of them
/// either: behind a held or a queued lock it answers at once, the locked table's estimates
/// included.
#[tokio::test(flavor = "multi_thread")]
async fn table_structure_never_waits_for_a_lock() {
    let Some(url) = pg_url("table_structure_never_waits_for_a_lock") else { return };
    let schema = format!("zz_lock_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!(
            "CREATE TABLE {s}.t (id int PRIMARY KEY, n int DEFAULT 1 CHECK (n > 0), \
             twice int GENERATED ALWAYS AS (n * 2) STORED, note text)"
        ),
        format!("CREATE INDEX t_lower ON {s}.t (lower(note)) WHERE n > 1"),
        format!("CREATE FUNCTION {s}.touch() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$"),
        format!(
            "CREATE TRIGGER t_touch BEFORE UPDATE ON {s}.t FOR EACH ROW \
             WHEN (OLD.n IS DISTINCT FROM NEW.n) EXECUTE FUNCTION {s}.touch()"
        ),
        format!(
            "INSERT INTO {s}.t (id, n, note) SELECT g, 1 + g % 5, repeat('x', 200) FROM generate_series(1, 2000) g"
        ),
        format!("ANALYZE {s}.t"),
        format!("CREATE TABLE {s}.p (id int) PARTITION BY RANGE (id)"),
        format!("CREATE TABLE {s}.p1 PARTITION OF {s}.p FOR VALUES FROM (0) TO (1000)"),
        format!("INSERT INTO {s}.p SELECT g FROM generate_series(0, 999) g"),
        format!("ANALYZE {s}.p"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let tag = format!("lock{}", std::process::id());
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Meta, &tag).dialer(dialer());
    let mut meta = Conn { session: PgDriver.connect(&cfg, SessionRole::Meta, o, tx), rx };
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut observer = Conn::open(&url, SessionRole::Query).await;
    // The structure of `table` (the schema's objects with `None`), how long it took, and the
    // relation locks the metadata session held or asked for on any relation of the schema while
    // it was being read (looked at 300 ms in, or when it came if it came earlier: none either
    // way).
    let mut n = 100;
    let mut ask = async |table: Option<&str>| {
        let t0 = Instant::now();
        meta.session.send(match table {
            Some(table) => DbCommand::LoadStructure { schema: schema.clone(), table: table.to_string() },
            None => DbCommand::LoadObjects { schema: schema.clone() },
        });
        let ev = tokio::time::timeout(Duration::from_millis(300), meta.rx.recv()).await;
        n += 1;
        let sql = format!(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE a.application_name = 'datarig-meta-{tag}' AND l.locktype = 'relation' \
             AND l.relation IN (SELECT c.oid FROM pg_catalog.pg_class c WHERE c.relnamespace = '{s}'::regnamespace)"
        );
        let DbEvent::Page { rows, .. } = observer.run(n, &sql).await else { panic!("pg_locks") };
        let locks = rows[0][0].clone().unwrap_or_default();
        let ev = match ev {
            Ok(Some(ev)) => ev,
            _ => tokio::time::timeout(Duration::from_secs(10), meta.rx.recv())
                .await
                .unwrap_or_else(|_| panic!("{table:?}: no answer within 10 s ({locks} locks asked for)"))
                .expect("the metadata session ended"),
        };
        (ev, t0.elapsed(), locks)
    };
    let structure = |(ev, took, locks)| match ev {
        DbEvent::Structure { result, .. } => (result.map(|b| *b), took, locks),
        ev => panic!("{ev:?}"),
    };
    let objects = |(ev, took, locks)| match ev {
        DbEvent::Objects { result, .. } => (result.expect("objects"), took, locks),
        ev => panic!("{ev:?}"),
    };

    let (t, _, _) = structure(ask(Some("t")).await);
    let t = t.expect("t, not locked");
    assert_eq!(t.estimated_rows, Some(2000));
    let bytes = t.total_bytes.expect("analyzed: a size");
    assert!(bytes > 2000 * 200 && bytes % 8192 == 0, "whole pages of the heap and its indexes: {bytes}");
    assert_eq!(t.checks.len(), 1);
    assert_eq!(t.indexes.len(), 2);
    let t_stats = t.stats().expect("a table's estimates");
    // The schema's objects with their estimates, `t` locked: at once, no lock asked for.
    let listed_at_once = |(listed, took, locks): (datarig_core::driver::SchemaObjects, Duration, String), why: &str| {
        assert!(took < Duration::from_secs(1), "{why}: at once: {took:?}");
        assert_eq!(locks, "0", "{why}: no lock asked for on any relation of the schema");
        assert_eq!(listed.tables, ["p", "p1", "t"], "{why}");
        assert_eq!(listed.stats["t"], t_stats, "{why}: the locked table's estimates");
        assert_eq!((listed.stats["p"].rows, listed.stats["p1"].rows), (Some(1000), Some(1000)), "{why}");
    };

    // Held: an open transaction's `LOCK TABLE` on the table and on the partition.
    let mut holder = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(holder.run(1, "BEGIN").await, DbEvent::Done { .. }));
    let lock = format!("LOCK TABLE {s}.t, {s}.p1 IN ACCESS EXCLUSIVE MODE");
    assert!(matches!(holder.run(2, &lock).await, DbEvent::Done { .. }));
    let (t, took, locks) = structure(ask(Some("t")).await);
    assert_eq!(t, Err(DbError::Locked));
    assert!(took < Duration::from_secs(1), "at once: {took:?}");
    assert_eq!(locks, "0", "no lock asked for on the locked table");
    let (p, took, locks) = structure(ask(Some("p")).await);
    let p = p.expect("the partitioned table is not locked, only its partition");
    assert!(took < Duration::from_secs(1), "at once: {took:?}");
    assert_eq!(locks, "0", "the parent's lock was taken and let go with the read");
    assert_eq!((p.estimated_rows, p.total_bytes.is_some_and(|b| b > 0)), (Some(1000), true), "{p:?}");
    listed_at_once(objects(ask(None).await), "held");
    assert!(matches!(holder.run(3, "ROLLBACK").await, DbEvent::Done { .. }));

    // Waited for: a reader's transaction holds the table, and a `LOCK TABLE` waits behind it.
    let mut reader = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(reader.run(1, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(reader.run(2, &format!("SELECT count(*) FROM {s}.t")).await, DbEvent::Page { .. }));
    let mut migration = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(migration.run(1, "BEGIN").await, DbEvent::Done { .. }));
    migration.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec![format!("LOCK TABLE {s}.t")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let waiting = format!(
        "SELECT count(*) FROM pg_locks WHERE relation = '{s}.t'::regclass \
         AND mode = 'AccessExclusiveLock' AND NOT granted"
    );
    let mut watch = Conn::open(&url, SessionRole::Query).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    for id in 1.. {
        let DbEvent::Page { rows, .. } = watch.run(id, &waiting).await else { panic!("pg_locks") };
        if rows[0][0].as_deref() == Some("1") {
            break;
        }
        assert!(Instant::now() < deadline, "the LOCK TABLE never queued");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (t, took, locks) = structure(ask(Some("t")).await);
    assert_eq!(t, Err(DbError::Locked));
    assert!(took < Duration::from_secs(1), "at once: {took:?}");
    assert_eq!(locks, "0", "not queued behind the waiting lock");
    listed_at_once(objects(ask(None).await), "waited for");
    assert!(matches!(reader.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
    assert!(matches!(migration.result(2).await, DbEvent::Done { .. }), "the lock was granted");
    assert!(matches!(migration.run(3, "ROLLBACK").await, DbEvent::Done { .. }));

    // Asked again once the lock is gone.
    assert!(structure(ask(Some("t")).await).0.is_ok());
}

/// The default class of a key column is picked among every class its type is binary
/// compatible with as the server picks it (`GetDefaultOpClass`): exactly the type's; else the
/// only one of the preferred type of its category, also when a polymorphic class is a
/// candidate too; else the only one; else none. Candidates are written out here, as the
/// catalog read collects them (a type with its own extra compatible classes needs C
/// functions to make).
#[tokio::test(flavor = "multi_thread")]
async fn the_default_class_is_picked_as_the_server_picks() {
    use datarig_driver_postgres::catalog_sql::ORDER_KEY_CLASS_PICK;
    let Some(url) = pg_url("the_default_class_is_picked_as_the_server_picks") else { return };
    let mut q = Conn::open(&url, SessionRole::Query).await;
    let mut n = 0;
    let mut pick = async |cands: &str| {
        n += 1;
        let sql =
            format!("WITH cands (oid, exact, preferred) AS (VALUES {cands}) SELECT ({ORDER_KEY_CLASS_PICK})::text");
        rows_of(q.run(n, &sql).await)[0][0].clone()
    };
    let c = |oid: u32, exact: bool, preferred: bool| format!("({oid}::oid, {exact}, {preferred})");
    let set = |xs: &[String]| xs.join(", ");
    // Exactly the type's wins over everything.
    assert_eq!(pick(&set(&[c(1, false, true), c(2, true, false), c(3, false, false)])).await.as_deref(), Some("2"));
    // A preferred candidate wins over a polymorphic one (no early polymorphic choice).
    assert_eq!(pick(&set(&[c(10, false, false), c(11, false, true)])).await.as_deref(), Some("11"));
    // Two preferred: none; one compatible alone: it; two, none preferred: none.
    assert_eq!(pick(&set(&[c(20, false, true), c(21, false, true)])).await, None);
    assert_eq!(pick(&set(&[c(30, false, false)])).await.as_deref(), Some("30"));
    assert_eq!(pick(&set(&[c(40, false, false), c(41, false, false)])).await, None);
}

/// `url` with `options` that make every transaction of its sessions `SERIALIZABLE` by default,
/// and `DEFERRABLE` too when `deferrable` (a read-only one then waits for a snapshot no
/// serializable writer can upset).
fn serializable_url(url: &str, deferrable: bool) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    let more = if deferrable { "%20-c%20default_transaction_deferrable%3Don" } else { "" };
    format!("{url}{sep}options=-c%20default_transaction_isolation%3Dserializable{more}")
}

/// The app's own catalog reads (a table tab's order keys among them) set their isolation level,
/// whatever the session's default: under `SERIALIZABLE DEFERRABLE` by default, a read-only
/// transaction at the default level waits for a safe snapshot while another session's
/// serializable transaction that wrote is open; the keys come at once all the same.
#[tokio::test(flavor = "multi_thread")]
async fn catalog_reads_do_not_take_a_serializable_default() {
    let Some(url) = pg_url("catalog_reads_do_not_take_a_serializable_default") else { return };
    let schema = format!("zz_serialmeta_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.t (id int PRIMARY KEY)"),
        format!("CREATE TABLE {s}.w (id int)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let serial = serializable_url(&url, true);
    let mut probe = Conn::open(&serial, SessionRole::Query).await;
    let set = first_cell(&mut probe, 1, "SELECT current_setting('default_transaction_isolation')").await;
    assert_eq!(set.as_deref(), Some("serializable"), "the default is in effect");
    let tag = format!("serialmeta{}", std::process::id());
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(serial), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Meta, &tag).dialer(dialer());
    let mut meta = Conn { session: PgDriver.connect(&cfg, SessionRole::Meta, o, tx), rx };
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut writer = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(writer.run(1, "BEGIN ISOLATION LEVEL SERIALIZABLE").await, DbEvent::Done { .. }));
    assert!(matches!(writer.run(2, &format!("INSERT INTO {s}.w VALUES (1)")).await, DbEvent::Done { .. }));
    meta.session.send(DbCommand::LoadTableKeys { id: 7, schema: schema.clone(), table: "t".into() });
    let ev = tokio::time::timeout(Duration::from_secs(5), meta.rx.recv()).await;
    let answered = matches!(&ev, Ok(Some(DbEvent::TableKeys { id: 7, .. })));
    assert!(matches!(writer.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
    assert!(answered, "the keys waited for the writer: {ev:?}");
    let Ok(Some(DbEvent::TableKeys { result, .. })) = ev else { unreachable!() };
    assert_eq!(result.map(|k| k.primary_key), Ok(vec!["id".to_string()]));
}

/// A filter written for a `real` column (`ColumnKind::Real`) finds the row of each value as the
/// session shows it (its shortest text): the number goes as a string the server reads as a
/// `real` (a bare `0.1` is a `numeric`, compared after both widen to `double precision`, and
/// finds nothing). A `double precision` value is shown exactly and written bare.
#[tokio::test(flavor = "multi_thread")]
async fn a_filter_finds_a_real_by_the_value_shown() {
    use datarig_core::query::{CmpOp, ColumnFacts, ColumnKind, Cond, Target, Value, render};
    let Some(url) = pg_url("a_filter_finds_a_real_by_the_value_shown") else { return };
    let schema = format!("zz_real_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.f (id int PRIMARY KEY, r real, d double precision)"),
        format!(
            "INSERT INTO {s}.f VALUES (1, 0.1, 0.1), (2, 1.5, 0.30000000000000004), (3, 3.4028235e38, 1e-300), \
             (4, -0.3, NULL), (5, NULL, 2.5)"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let shown = rows_of(c.run(1, &format!("SELECT id, r, d FROM {s}.f ORDER BY id")).await);
    let target = Target::new(
        datarig_core::sql::dialect::Dialect::Postgres,
        vec![ColumnFacts::new("r", ColumnKind::Real), ColumnFacts::new("d", ColumnKind::Number)],
    );
    let mut n = 10;
    let mut ids = async |c: &mut Conn, cond: Cond| -> Vec<String> {
        n += 1;
        let text = render(&cond, &target).unwrap();
        let sql = format!("SELECT id FROM {s}.f WHERE {text} ORDER BY id");
        rows_of(c.run(n, &sql).await).into_iter().map(|r| r[0].clone().unwrap()).collect()
    };
    for (col, i) in [("r", 1), ("d", 2)] {
        for row in &shown {
            let (id, Some(v)) = (row[0].clone().unwrap(), row[i].clone()) else { continue };
            let eq = Cond::Cmp { col: col.into(), op: CmpOp::Eq, value: Value::Number(v.clone()) };
            assert_eq!(ids(&mut c, eq).await, vec![id.clone()], "{col} = {v}");
            let ne = Cond::NotDistinct { col: col.into(), value: Value::Number(v.clone()), negated: true };
            assert_eq!(ids(&mut c, ne).await.len(), 4, "{col} distinct from {v}");
            let one = Cond::In { col: col.into(), values: vec![Value::Number(v.clone())], negated: false };
            assert_eq!(ids(&mut c, one).await, vec![id.clone()], "{col} in ({v})");
        }
    }
}

/// The keys of a table for a total order are read from the catalog only: while another
/// session holds the table in `ACCESS EXCLUSIVE` mode (an open transaction's `LOCK TABLE`), or
/// waits for that lock behind a reader, the read answers at once with the keys, and the
/// metadata session holds or asks for no lock on any relation of the schema meanwhile. Only
/// whole-column, immediate, full unique keys count, the others only with all columns `NOT
/// NULL`; a table that others inherit from says so; no such table is not found. With them
/// comes whether each column's collation is deterministic (a nondeterministic ICU collation of
/// the schema's is not), read the same way.
#[tokio::test(flavor = "multi_thread")]
async fn order_keys_are_read_without_a_lock() {
    use datarig_core::driver::keys::OrderKeys;
    let Some(url) = pg_url("order_keys_are_read_without_a_lock") else { return };
    let schema = format!("zz_okeys_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!(
            "CREATE TABLE {s}.keys_probe (a int, b int, email text NOT NULL UNIQUE, nick text UNIQUE,              note text NOT NULL, later int NOT NULL, PRIMARY KEY (b, a))"
        ),
        format!("CREATE UNIQUE INDEX probe_lower ON {s}.keys_probe (lower(note))"),
        format!("CREATE UNIQUE INDEX probe_part ON {s}.keys_probe (note) WHERE a > 0"),
        format!("CREATE UNIQUE INDEX probe_incl ON {s}.keys_probe (later) INCLUDE (nick)"),
        format!("ALTER TABLE {s}.keys_probe ADD CONSTRAINT probe_deferred UNIQUE (note) DEFERRABLE"),
        format!("CREATE TABLE {s}.parent (id int PRIMARY KEY)"),
        format!("CREATE TABLE {s}.child () INHERITS ({s}.parent)"),
        // Columns in the table's order, one dropped, a foreign key.
        format!(
            "CREATE TABLE {s}.described (gone int, \"Mixed\" varchar(20) NOT NULL, parent_id int REFERENCES {s}.parent, \
             at timestamptz, id bigint PRIMARY KEY, amount numeric(14, 2), tags text[])"
        ),
        format!("ALTER TABLE {s}.described DROP COLUMN gone"),
        // Unique only under another collation or operator class than an ORDER BY uses.
        format!("CREATE COLLATION {s}.ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false)"),
        format!(
            "CREATE TABLE {s}.coll (v text COLLATE {s}.ci NOT NULL, w text NOT NULL, vc varchar(9) NOT NULL UNIQUE)"
        ),
        format!("CREATE UNIQUE INDEX coll_c ON {s}.coll (v COLLATE \"C\")"),
        format!("CREATE UNIQUE INDEX coll_pattern ON {s}.coll (w text_pattern_ops)"),
        // The class an ORDER BY of each type picks, or another: a domain over text (text's own
        // class), varchar (text's, through the cast without a function), bpchar (its own).
        format!("CREATE DOMAIN {s}.label AS text"),
        format!("CREATE DOMAIN {s}.label2 AS {s}.label"),
        format!(
            "CREATE TABLE {s}.classes (d {s}.label2 NOT NULL, dp {s}.label NOT NULL, vp varchar(9) NOT NULL, \
             b char(3) NOT NULL, bp char(3) NOT NULL, vb varchar(9) NOT NULL)"
        ),
        // Another type's default class (bpchar's) on a varchar column: an ORDER BY of varchar
        // compares as text does, so it is not the same order.
        format!("CREATE UNIQUE INDEX classes_vb ON {s}.classes (vb bpchar_ops)"),
        // Primary keys whose type takes a polymorphic or a cast's class: each one's own order.
        format!("CREATE TYPE {s}.mood AS ENUM ('sad', 'ok', 'happy')"),
        format!("CREATE DOMAIN {s}.relname AS regclass"),
        format!("CREATE TABLE {s}.by_enum (m {s}.mood PRIMARY KEY)"),
        format!("CREATE TABLE {s}.by_array (a integer[] PRIMARY KEY)"),
        format!("CREATE TABLE {s}.by_regclass (r regclass PRIMARY KEY)"),
        format!("CREATE TABLE {s}.by_domain (r {s}.relname PRIMARY KEY)"),
        format!("CREATE UNIQUE INDEX classes_d ON {s}.classes (d)"),
        format!("CREATE UNIQUE INDEX classes_dp ON {s}.classes (dp text_pattern_ops)"),
        format!("CREATE UNIQUE INDEX classes_vp ON {s}.classes (vp varchar_pattern_ops)"),
        format!("CREATE UNIQUE INDEX classes_b ON {s}.classes (b)"),
        format!("CREATE UNIQUE INDEX classes_bp ON {s}.classes (bp bpchar_pattern_ops)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let tag = format!("okeys{}", std::process::id());
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Meta, &tag).dialer(dialer());
    let mut meta = Conn { session: PgDriver.connect(&cfg, SessionRole::Meta, o, tx), rx };
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut observer = Conn::open(&url, SessionRole::Query).await;
    // The server's version: `LIKE` takes a nondeterministic collation from 18 on.
    let DbEvent::Page { rows, .. } = observer.run(1, "SELECT current_setting('server_version_num')::int").await else {
        panic!("server_version_num")
    };
    let version: u32 = rows[0][0].as_deref().and_then(|v| v.parse().ok()).expect("a version");
    let mut n = 100;
    // The keys of `table`, how long they took, and the relation locks the metadata session held
    // or asked for on the schema's relations while they were read (looked at 300 ms in, or when
    // they came).
    let mut ask = async |table: &str| {
        n += 1;
        let t0 = Instant::now();
        meta.session.send(DbCommand::LoadTableKeys { id: n, schema: schema.clone(), table: table.to_string() });
        let ev = tokio::time::timeout(Duration::from_millis(300), meta.rx.recv()).await;
        let sql = format!(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE a.application_name = 'datarig-meta-{tag}' AND l.locktype = 'relation' \
             AND l.relation IN (SELECT c.oid FROM pg_catalog.pg_class c WHERE c.relnamespace = '{s}'::regnamespace)"
        );
        let DbEvent::Page { rows, .. } = observer.run(n, &sql).await else { panic!("pg_locks") };
        let locks = rows[0][0].clone().unwrap_or_default();
        let ev = match ev {
            Ok(Some(ev)) => ev,
            _ => tokio::time::timeout(Duration::from_secs(10), meta.rx.recv())
                .await
                .unwrap_or_else(|_| panic!("{table}: no answer within 10 s ({locks} locks asked for)"))
                .expect("the metadata session ended"),
        };
        let DbEvent::TableKeys { id, result } = ev else { panic!("{ev:?}") };
        assert_eq!(id, n);
        (result, t0.elapsed(), locks)
    };
    let probe = OrderKeys {
        primary_key: vec!["b".into(), "a".into()],
        unique_not_null: vec![vec!["email".into()], vec!["later".into()]],
        ..OrderKeys::default()
    };
    // The keys alone (whether each column's collation is deterministic, what `LIKE` takes and
    // the table's columns, looked at apart).
    let strip = |r: &Result<OrderKeys, DbError>| {
        r.clone().map(|k| OrderKeys {
            deterministic: Default::default(),
            like_nondeterministic: None,
            columns: None,
            ..k
        })
    };
    // The table's columns as (name, type, NOT NULL, primary key, foreign key).
    let described = |r: &Result<OrderKeys, DbError>| -> Vec<(String, String, bool, bool, bool)> {
        let k = r.as_ref().expect("keys");
        let columns = k.columns.as_ref().expect("the columns are known");
        assert!(columns.iter().all(|c| !c.invisible), "PostgreSQL has no invisible column");
        columns
            .iter()
            .map(|c| (c.name.clone(), c.type_name.clone(), c.not_null, c.primary_key, c.foreign_key))
            .collect()
    };
    let col = |n: &str, t: &str, nn, pk, fk| (n.to_string(), t.to_string(), nn, pk, fk);
    let probe_described = vec![
        col("a", "integer", true, true, false),
        col("b", "integer", true, true, false),
        col("email", "text", true, false, false),
        col("nick", "text", false, false, false),
        col("note", "text", true, false, false),
        col("later", "integer", true, false, false),
    ];
    let deterministic = |pairs: &[(&str, bool)]| pairs.iter().map(|(c, d)| (c.to_string(), *d)).collect();
    let probe_columns: std::collections::BTreeMap<String, bool> =
        deterministic(&[("a", true), ("b", true), ("email", true), ("nick", true), ("note", true), ("later", true)]);
    let (keys, _, _) = ask("keys_probe").await;
    assert_eq!(strip(&keys), Ok(probe.clone()));
    assert_eq!(described(&keys), probe_described);
    let (other, _, _) = ask("described").await;
    assert_eq!(
        described(&other),
        vec![
            col("Mixed", "character varying(20)", true, false, false),
            col("parent_id", "integer", false, false, true),
            col("at", "timestamp with time zone", false, false, false),
            col("id", "bigint", true, true, false),
            col("amount", "numeric(14,2)", false, false, false),
            col("tags", "text[]", false, false, false),
        ]
    );
    // Said for the server: `LIKE` on a nondeterministic collation is taken from 18 on.
    assert_eq!(keys.as_ref().map(|k| k.like_nondeterministic), Ok(Some(version >= 180_000)), "{version}");
    assert_eq!(
        keys.as_ref().map(|k| &k.deterministic),
        Ok(&probe_columns),
        "every column, of no collation or a deterministic one"
    );
    let (keys, _, _) = ask("parent").await;
    assert_eq!(strip(&keys), Ok(OrderKeys { primary_key: vec!["id".into()], inherited: true, ..OrderKeys::default() }));
    let (keys, _, _) = ask("coll").await;
    assert_eq!(
        strip(&keys),
        Ok(OrderKeys { unique_not_null: vec![vec!["vc".into()]], ..OrderKeys::default() }),
        "only vc"
    );
    // The column of the nondeterministic ICU collation is said to be one; the others are not.
    let want = deterministic(&[("v", false), ("w", true), ("vc", true)]);
    assert_eq!(keys.map(|k| k.deterministic), Ok(want), "the collations read with the keys");
    let (keys, _, _) = ask("classes").await;
    let want = vec![vec!["b".to_string()], vec!["d".to_string()]];
    assert_eq!(
        strip(&keys),
        Ok(OrderKeys { unique_not_null: want, ..OrderKeys::default() }),
        "the default classes only"
    );
    for (table, column) in [("by_enum", "m"), ("by_array", "a"), ("by_regclass", "r"), ("by_domain", "r")] {
        let (keys, _, _) = ask(table).await;
        assert_eq!(strip(&keys), Ok(OrderKeys { primary_key: vec![column.into()], ..OrderKeys::default() }), "{table}");
    }
    let (keys, _, _) = ask("nosuch").await;
    assert_eq!(keys, Err(DbError::NotFound));

    // Held: an open transaction's `LOCK TABLE … ACCESS EXCLUSIVE`.
    let mut holder = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(holder.run(1, "BEGIN").await, DbEvent::Done { .. }));
    let lock = format!("LOCK TABLE {s}.keys_probe IN ACCESS EXCLUSIVE MODE");
    assert!(matches!(holder.run(2, &lock).await, DbEvent::Done { .. }));
    let (keys, took, locks) = ask("keys_probe").await;
    assert_eq!(strip(&keys), Ok(probe.clone()), "read past the held lock");
    assert_eq!(described(&keys), probe_described, "the columns too");
    assert_eq!(keys.map(|k| k.deterministic), Ok(probe_columns.clone()), "the collations too");
    assert!(took < Duration::from_secs(1), "at once: {took:?}");
    assert_eq!(locks, "0", "no lock held or asked for on the locked table");
    assert!(matches!(holder.run(3, "ROLLBACK").await, DbEvent::Done { .. }));

    // Waited for: a reader holds the table, a `LOCK TABLE` waits behind it.
    let mut reader = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(reader.run(1, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(reader.run(2, &format!("SELECT count(*) FROM {s}.keys_probe")).await, DbEvent::Page { .. }));
    let mut migration = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(migration.run(1, "BEGIN").await, DbEvent::Done { .. }));
    migration.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec![format!("LOCK TABLE {s}.keys_probe")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let waiting = format!(
        "SELECT count(*) FROM pg_locks WHERE relation = '{s}.keys_probe'::regclass \
         AND mode = 'AccessExclusiveLock' AND NOT granted"
    );
    let mut watch = Conn::open(&url, SessionRole::Query).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    for id in 1.. {
        let DbEvent::Page { rows, .. } = watch.run(id, &waiting).await else { panic!("pg_locks") };
        if rows[0][0].as_deref() == Some("1") {
            break;
        }
        assert!(Instant::now() < deadline, "the LOCK TABLE never queued");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (keys, took, locks) = ask("keys_probe").await;
    assert_eq!(strip(&keys), Ok(probe), "not queued behind the waiting lock");
    assert_eq!(described(&keys), probe_described, "the columns too");
    assert_eq!(keys.map(|k| k.deterministic), Ok(probe_columns), "the collations too");
    assert!(took < Duration::from_secs(1), "at once: {took:?}");
    assert_eq!(locks, "0", "no lock asked for behind the waiting one");
    assert!(matches!(reader.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
    assert!(matches!(migration.result(2).await, DbEvent::Done { .. }), "the lock was granted");
    assert!(matches!(migration.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// A column's type is written with its modifier only when the server's own procedure writes
/// that: a type of the schema's own whose `typmodout` is a procedure of its own (here one over
/// `int4out`, which the server would call and write after the name) is written without it, for
/// the type and for an array of it, so the key read runs no procedure but the server's own,
/// while another session holds the table in `ACCESS EXCLUSIVE` mode. Built-in modifiers are
/// still written. A `>=` of the schema's on `(oid, integer)` in the session's path is not called
/// for the check either.
#[tokio::test(flavor = "multi_thread")]
async fn order_keys_never_run_a_types_own_modifier_output() {
    let Some(url) = pg_url("order_keys_never_run_a_types_own_modifier_output") else { return };
    let (_database, url) = own_database(&url, "tmod");
    let schema = format!("zz_tmod_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TYPE {s}.tm"),
        format!("CREATE FUNCTION {s}.tm_in(cstring) RETURNS {s}.tm AS 'textin' LANGUAGE internal IMMUTABLE STRICT"),
        format!("CREATE FUNCTION {s}.tm_out({s}.tm) RETURNS cstring AS 'textout' LANGUAGE internal IMMUTABLE STRICT"),
        format!(
            "CREATE FUNCTION {s}.tm_tmi(cstring[]) RETURNS integer AS 'varchartypmodin' LANGUAGE internal IMMUTABLE STRICT"
        ),
        format!("CREATE FUNCTION {s}.tm_tmo(integer) RETURNS cstring AS 'int4out' LANGUAGE internal IMMUTABLE STRICT"),
        format!(
            "CREATE TYPE {s}.tm (INPUT = {s}.tm_in, OUTPUT = {s}.tm_out, INTERNALLENGTH = VARIABLE, \
             TYPMOD_IN = {s}.tm_tmi, TYPMOD_OUT = {s}.tm_tmo)"
        ),
        format!(
            "CREATE TABLE {s}.modded (v {s}.tm(7), w {s}.tm(7)[], n numeric(5, 2), vc varchar(3)[], \
             ts timestamptz(3), id int PRIMARY KEY)"
        ),
        // A `>=` of the schema's on (oid, integer): a closer match than the server's (oid, oid)
        // for an unqualified `oid >= 16384`. It refuses to run.
        format!(
            "CREATE FUNCTION {s}.ge_refused(oid, integer) RETURNS boolean LANGUAGE plpgsql AS \
             $$BEGIN RAISE EXCEPTION 'zz_ge_refused ran'; END$$"
        ),
        format!("CREATE OPERATOR {s}.>= (LEFTARG = oid, RIGHTARG = integer, FUNCTION = {s}.ge_refused)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut observer = Conn::open(&url, SessionRole::Query).await;
    // The type's own procedure is live: the server calls it when asked for the modifier.
    let sql = format!(
        "SELECT pg_catalog.string_agg(pg_catalog.format_type(atttypid, atttypmod), ',' ORDER BY attnum) \
         FROM pg_catalog.pg_attribute WHERE attrelid = '{s}.modded'::regclass AND attnum IN (1, 2)"
    );
    let DbEvent::Page { rows, .. } = observer.run(1, &sql).await else { panic!("format_type") };
    assert_eq!(rows[0][0].as_deref(), Some(&format!("{s}.tm11,{s}.tm11[]")[..]), "the procedure writes 11");
    // The schema's operator is live where the schema is in the path: it runs, and refuses.
    let context = || datarig_core::driver::SessionContext { database: None, schema: Some(schema.clone()) };
    let mut inside = Conn::open_in(&url, SessionRole::Query, false, context()).await;
    let ev = inside.run(1, "SELECT 1::oid >= 16384").await;
    assert!(format!("{ev:?}").contains("zz_ge_refused ran"), "{ev:?}");

    let mut holder = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(holder.run(1, "BEGIN").await, DbEvent::Done { .. }));
    let lock = format!("LOCK TABLE {s}.modded IN ACCESS EXCLUSIVE MODE");
    assert!(matches!(holder.run(2, &lock).await, DbEvent::Done { .. }));
    let tag = format!("tmod{}", std::process::id());
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    // The metadata session's path holds the schema (and its operator) too.
    let o = ConnectOptions::new(PAGE, SessionRole::Meta, &tag).dialer(dialer()).context(context());
    let mut meta = Conn { session: PgDriver.connect(&cfg, SessionRole::Meta, o, tx), rx };
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    meta.session.send(DbCommand::LoadTableKeys { id: 7, schema: schema.clone(), table: "modded".into() });
    let ev = meta.wait(|e| matches!(e, DbEvent::TableKeys { .. }), 10).await;
    let DbEvent::TableKeys { id: 7, result } = ev else { panic!("{ev:?}") };
    let keys = result.expect("keys");
    let types: Vec<String> = keys.columns.expect("the columns are known").into_iter().map(|c| c.type_name).collect();
    assert_eq!(
        types,
        vec![
            // Unqualified: the schema is in the session's path.
            "tm".to_string(),
            "tm[]".to_string(),
            "numeric(5,2)".to_string(),
            "character varying(3)[]".to_string(),
            "timestamp(3) with time zone".to_string(),
            "integer".to_string(),
        ],
        "no modifier of the type's own procedure; the server's own still written"
    );
    assert_eq!(keys.primary_key, vec!["id".to_string()]);
    assert!(matches!(holder.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// The size of a table that was never vacuumed or analyzed is unknown, as its rows are: its
/// heap's `relpages` is still 0 however many rows it has, while its indexes and its TOAST
/// table's index have pages from their creation on (a text column, a primary key, a partitioned
/// table's partitions). Once analyzed it is its heap, TOAST table and indexes, as the server
/// counts them (in whole pages). The schema's list has the same estimates for each of them,
/// read with it (a partitioned table its leaf partitions' sum, each partition its own).
#[tokio::test(flavor = "multi_thread")]
async fn table_size_is_unknown_until_the_table_has_statistics() {
    use datarig_core::driver::structure::RelationStats;
    let Some(url) = pg_url("table_size_is_unknown_until_the_table_has_statistics") else { return };
    let schema = format!("zz_size_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    // Autovacuum off: nothing analyzes them behind the test's back.
    let off = "WITH (autovacuum_enabled = false)";
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.text_only (note text) {off}"),
        format!("INSERT INTO {s}.text_only SELECT repeat('x', 30) FROM generate_series(1, 5000)"),
        format!("CREATE TABLE {s}.keyed (id int PRIMARY KEY, note text) {off}"),
        format!("INSERT INTO {s}.keyed SELECT g, repeat('y', 200) FROM generate_series(1, 20000) g"),
        format!("CREATE TABLE {s}.part (id int, note text) PARTITION BY RANGE (id)"),
        format!("CREATE TABLE {s}.part_a PARTITION OF {s}.part FOR VALUES FROM (0) TO (10000) {off}"),
        format!("CREATE TABLE {s}.part_b PARTITION OF {s}.part FOR VALUES FROM (10000) TO (20000) {off}"),
        format!("CREATE INDEX part_id ON {s}.part (id)"),
        format!("INSERT INTO {s}.part SELECT g, repeat('z', 100) FROM generate_series(0, 19999) g"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut observer = Conn::open(&url, SessionRole::Query).await;
    let mut n = 0;
    let mut read = async |table: &str| {
        meta.session.send(DbCommand::LoadStructure { schema: schema.clone(), table: table.to_string() });
        let DbEvent::Structure { result, .. } = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await else {
            unreachable!()
        };
        let st = result.unwrap_or_else(|e| panic!("{table}: {e:?}"));
        // What the server counts (it locks the tables: fine here, nothing else holds them).
        n += 1;
        let sql = format!(
            "SELECT (pg_catalog.pg_total_relation_size('{s}.{table}') \
             + coalesce((SELECT sum(pg_catalog.pg_total_relation_size(r.relid)) \
             FROM pg_catalog.pg_partition_tree('{s}.{table}') r WHERE r.isleaf), 0))::int8"
        );
        let real: u64 = rows_of(observer.run(n, &sql).await)[0][0].as_deref().unwrap().parse().unwrap();
        meta.session.send(DbCommand::LoadObjects { schema: schema.clone() });
        let DbEvent::Objects { result, .. } = meta.wait(|e| matches!(e, DbEvent::Objects { .. }), 30).await else {
            unreachable!()
        };
        let listed = result.expect("objects").stats;
        assert_eq!(listed.get(table), st.stats().as_ref(), "{table}: the list's estimates are its structure's");
        (st.estimated_rows, st.total_bytes, real, listed)
    };

    for table in ["text_only", "keyed", "part"] {
        let (rows, bytes, real, listed) = read(table).await;
        assert!(real > 100_000, "{table} has rows: {real}");
        assert_eq!((rows, bytes), (None, None), "{table}: never analyzed, rows and size unknown");
        for partition in ["part_a", "part_b"] {
            assert_eq!(listed[partition], RelationStats::default(), "{partition}: never analyzed");
        }
    }
    for (table, count) in [("text_only", 5000), ("keyed", 20_000), ("part", 20_000)] {
        pg_clean::run_fresh(&url, &format!("ANALYZE {s}.{table}")).unwrap();
        let (rows, bytes, real, listed) = read(table).await;
        assert_eq!(rows, Some(count), "{table}");
        if table == "part" {
            let [a, b] = ["part_a", "part_b"].map(|p| listed[p]);
            assert_eq!((a.rows, b.rows), (Some(10_000), Some(10_000)), "each partition its own");
            assert_eq!(a.bytes.zip(b.bytes).map(|(a, b)| a + b), bytes, "the parent's is their sum");
        }
        let bytes = bytes.unwrap_or_else(|| panic!("{table}: analyzed, a size"));
        // The server's count adds the free space maps, which the statistics leave out.
        assert!(bytes <= real && bytes >= real * 9 / 10, "{table}: ~{bytes} for {real} bytes");
    }
}

/// Rows added after the last `ANALYZE` count before the next one: a table analyzed at 1000 rows
/// that has 200000 now is estimated at 200000 (the live rows of the cumulative statistics), and
/// its size grows with them, near what the server counts; a partitioned table sums its
/// partitions'. The schema's list has the same estimates. Neither read asks for a lock on any
/// relation, also while another session holds a grown partition (`pg_locks`). Rows deleted
/// since never lower the estimate below the last `ANALYZE`'s, and neither do counters that
/// count again the rows it saw (no more than twice as many: its estimate stays).
#[tokio::test(flavor = "multi_thread")]
async fn estimates_follow_rows_added_since_the_last_analyze() {
    let Some(url) = pg_url("estimates_follow_rows_added_since_the_last_analyze") else { return };
    let schema = format!("zz_grow_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    // Autovacuum off: nothing analyzes them behind the test's back.
    let off = "WITH (autovacuum_enabled = false)";
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.t (id int PRIMARY KEY, note text) {off}"),
        format!("CREATE TABLE {s}.p (id int, note text) PARTITION BY RANGE (id)"),
        format!("CREATE TABLE {s}.p_a PARTITION OF {s}.p FOR VALUES FROM (0) TO (1000000) {off}"),
        format!("CREATE TABLE {s}.p_b PARTITION OF {s}.p FOR VALUES FROM (1000000) TO (2000000) {off}"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    // The writer's counters are flushed at once where the server can (PostgreSQL 15 and later;
    // else within a second or so).
    let flush = "DO $$BEGIN IF pg_catalog.current_setting('server_version_num')::int >= 150000 THEN \
                 PERFORM pg_catalog.pg_stat_force_next_flush(); END IF; END$$";
    let mut writer = Conn::open(&url, SessionRole::Query).await;
    let mut w = 0;
    let mut write = async |sql: &str| {
        w += 1;
        match writer.run(w, sql).await {
            DbEvent::Done { .. } => {}
            ev => panic!("{sql}: {ev:?}"),
        }
    };
    // Analyzed before its counters are flushed: they count its rows again.
    write(&format!("INSERT INTO {s}.t SELECT g, repeat('x', 100) FROM generate_series(1, 1000) g")).await;
    write(&format!("INSERT INTO {s}.p SELECT g * 1000, 'n' FROM generate_series(0, 1999) g")).await;
    write(&format!("ANALYZE {s}.t, {s}.p")).await;
    write(flush).await;
    let tag = format!("grow{}", std::process::id());
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Meta, &tag).dialer(dialer());
    let mut meta = Conn { session: PgDriver.connect(&cfg, SessionRole::Meta, o, tx), rx };
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    let mut observer = Conn::open(&url, SessionRole::Query).await;
    let mut n = 0;
    // The estimates of `table` (its structure's, the same in the schema's list), the relation
    // locks the metadata session held or asked for meanwhile (looked at 300 ms in, or when the
    // structure came), and how long the structure took.
    let mut read = async |table: &str| {
        let t0 = Instant::now();
        meta.session.send(DbCommand::LoadStructure { schema: schema.clone(), table: table.to_string() });
        let ev = tokio::time::timeout(Duration::from_millis(300), meta.rx.recv()).await;
        n += 1;
        let sql = format!(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE a.application_name = 'datarig-meta-{tag}' AND l.locktype = 'relation' \
             AND l.relation IN (SELECT c.oid FROM pg_catalog.pg_class c WHERE c.relnamespace = '{s}'::regnamespace)"
        );
        let locks = rows_of(observer.run(n, &sql).await)[0][0].clone().unwrap_or_default();
        let ev = match ev {
            Ok(Some(ev)) => ev,
            _ => meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 10).await,
        };
        let took = t0.elapsed();
        let DbEvent::Structure { result, .. } = ev else { panic!("{ev:?}") };
        let st = result.unwrap_or_else(|e| panic!("{table}: {e:?}"));
        meta.session.send(DbCommand::LoadObjects { schema: schema.clone() });
        let DbEvent::Objects { result, .. } = meta.wait(|e| matches!(e, DbEvent::Objects { .. }), 10).await else {
            unreachable!()
        };
        assert_eq!(result.expect("objects").stats.get(table), st.stats().as_ref(), "{table}: the list's are the same");
        (st.estimated_rows, st.total_bytes, locks, took)
    };
    let (rows, small, locks, _) = read("t").await;
    assert_eq!((rows, locks.as_str()), (Some(1000), "0"));
    let small = small.expect("analyzed: a size");
    assert_eq!(read("p").await.0, Some(2000));

    // 199000 more rows (counted with the 1000 counted again).
    write(&format!("INSERT INTO {s}.t SELECT g, repeat('x', 100) FROM generate_series(1001, 200000) g")).await;
    write(&format!("INSERT INTO {s}.p SELECT 1000000 + g, 'n' FROM generate_series(1, 48000) g")).await;
    write(flush).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let (rows, bytes, locks, _) = loop {
        let got = read("t").await;
        if got.0 != Some(1000) || Instant::now() > deadline {
            break got;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(locks, "0");
    let rows = rows.expect("rows");
    assert!((200_000..=201_000).contains(&rows), "the rows added since the ANALYZE: {rows}");
    let bytes = bytes.expect("a size");
    // What the server counts (it locks the table: fine here, nothing else holds it).
    let real = format!("SELECT pg_catalog.pg_total_relation_size('{s}.t')::int8");
    let mut sizer = Conn::open(&url, SessionRole::Query).await;
    let real: u64 = rows_of(sizer.run(1, &real).await)[0][0].as_deref().unwrap().parse().unwrap();
    assert!(bytes > small * 100, "grown with its rows: {small} then {bytes}");
    assert!(bytes <= real * 3 / 2 && bytes >= real * 2 / 3, "~{bytes} for {real} bytes");
    assert_eq!(bytes % 8192, 0, "whole pages");
    let rows = read("p").await.0.expect("rows");
    assert!((50_000..=51_000).contains(&rows), "the partitions' sum: {rows}");

    // Another session holds the table: the estimates come at once, no lock asked for.
    let mut holder = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(holder.run(1, "BEGIN").await, DbEvent::Done { .. }));
    let lock = format!("LOCK TABLE {s}.p_b IN ACCESS EXCLUSIVE MODE");
    assert!(matches!(holder.run(2, &lock).await, DbEvent::Done { .. }));
    let (held, _, locks, took) = read("p").await;
    assert_eq!((held, locks.as_str()), (Some(rows), "0"), "a partition held");
    assert!(took < Duration::from_secs(1), "at once: {took:?}");
    assert!(matches!(holder.run(3, "ROLLBACK").await, DbEvent::Done { .. }));

    // Rows deleted since: the last ANALYZE's estimate stays the floor.
    write(&format!("DELETE FROM {s}.t WHERE id > 500")).await;
    write(flush).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let rows = loop {
        let rows = read("t").await.0;
        if rows.is_some_and(|r| r < 200_000) || Instant::now() > deadline {
            break rows;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(rows, Some(1000), "never below the ANALYZE's");
}

/// A table's structure, and the list of a schema's objects with their estimates, stay fast in a
/// database of some thousand relations (a partitioned table of 2000 partitions and hundreds of
/// small tables, all in one schema): their planned cost grows with the catalog, not with its
/// square, so it stays under `jit_above_cost`, and the metadata session's transaction turns JIT
/// off anyway (a JIT compilation of them costs far more than running them).
/// Here the database compiles every statement (`jit_above_cost = 0`, inlined and optimized),
/// so a read that JIT compiled would take hundreds of milliseconds.
#[tokio::test(flavor = "multi_thread")]
async fn table_structure_stays_fast_with_thousands_of_relations() {
    use datarig_driver_postgres::catalog_sql::{BEGIN_READ, SCHEMA_OBJECTS, TABLE_STRUCTURE};
    let Some(url) = pg_url("table_structure_stays_fast_with_thousands_of_relations") else { return };
    let db = format!("zz_many_{}", std::process::id());
    let _db_guard = DatabaseGuard { url: url.clone(), name: db.clone() };
    pg_clean::run_fresh(&url, &format!("CREATE DATABASE {db}")).unwrap();
    for setting in ["jit_above_cost", "jit_inline_above_cost", "jit_optimize_above_cost"] {
        pg_clean::run_fresh(&url, &format!("ALTER DATABASE {db} SET {setting} = 0")).unwrap();
    }
    let ctx = datarig_core::driver::SessionContext { database: Some(db.clone()), schema: None };
    let mut q = Conn::open_in(&url, SessionRole::Query, false, ctx.clone()).await;
    let mut id = 0;
    let mut run = async |sql: &str| {
        id += 1;
        match q.run(id, sql).await {
            DbEvent::Failed { error, .. } => panic!("{sql}: {error:?}"),
            ev => ev,
        }
    };
    // In slices, so no transaction holds thousands of locks.
    for i in 0..3 {
        run(&format!(
            "DO $$BEGIN FOR i IN {} .. {} LOOP \
             EXECUTE format('CREATE TABLE zz_small_%s (id int PRIMARY KEY, note text)', i); END LOOP; END$$",
            i * 200,
            i * 200 + 199
        ))
        .await;
    }
    run("CREATE TABLE zz_t (id int PRIMARY KEY, note text)").await;
    run("INSERT INTO zz_t SELECT g, 'n' FROM generate_series(1, 100) g").await;
    run("CREATE TABLE zz_part (id int, note text) PARTITION BY RANGE (id)").await;
    for i in 0..10 {
        run(&format!(
            "DO $$BEGIN FOR i IN {} .. {} LOOP EXECUTE format(\
             'CREATE TABLE zz_part_%s PARTITION OF zz_part FOR VALUES FROM (%s) TO (%s)', i, i * 10, i * 10 + 10); \
             END LOOP; END$$",
            i * 200,
            i * 200 + 199
        ))
        .await;
    }
    run("INSERT INTO zz_part SELECT g, 'n' FROM generate_series(0, 19999) g").await;
    run("ANALYZE zz_t, zz_part").await;
    let rows = rows_of(run("SELECT count(*)::text, pg_catalog.pg_jit_available()::text FROM pg_class").await);
    assert!(rows[0][0].as_deref().unwrap().parse::<u32>().unwrap() > 7000, "{rows:?}");
    let jit_available = rows[0][1].as_deref() == Some("true");

    let objects = SCHEMA_OBJECTS.replace("$1", "'public'");
    for (table, sql) in [
        ("zz_t", TABLE_STRUCTURE.replace("$1", "'public'").replace("$2", "'zz_t'")),
        ("zz_part", TABLE_STRUCTURE.replace("$1", "'public'").replace("$2", "'zz_part'")),
        ("the objects of public", objects),
    ] {
        let explain = |sql: &str| format!("EXPLAIN (ANALYZE, FORMAT JSON) {sql}");
        let plan =
            |ev: DbEvent| -> serde_json::Value { serde_json::from_str(rows_of(ev)[0][0].as_deref().unwrap()).unwrap() };
        // The planned cost, under the default `jit_above_cost` (100000).
        let bare = plan(run(&explain(&sql)).await);
        let cost = bare[0]["Plan"]["Total Cost"].as_f64().unwrap();
        assert!(cost < 100_000.0, "{table}: planned cost {cost}");
        // This database compiles every statement, but not in the metadata session's transaction.
        assert_eq!(bare[0].get("JIT").is_some(), jit_available, "{table}: {bare}");
        for begin in BEGIN_READ.split(';') {
            run(begin).await;
        }
        let read = plan(run(&explain(&sql)).await);
        run("COMMIT").await;
        assert!(read[0].get("JIT").is_none(), "{table}: {read}");
    }

    let mut meta = Conn::open_in(&url, SessionRole::Meta, false, ctx).await;
    meta.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await;
    for (table, rows, budget) in [("zz_t", 100, 100), ("zz_part", 20_000, 200)] {
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let t0 = Instant::now();
            meta.session.send(DbCommand::LoadStructure { schema: "public".into(), table: table.into() });
            let DbEvent::Structure { result, .. } = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await
            else {
                unreachable!()
            };
            best = best.min(t0.elapsed());
            let st = result.expect(table);
            assert_eq!(st.estimated_rows, Some(rows), "{table}");
            assert!(st.total_bytes.is_some_and(|b| b > 0), "{table}");
        }
        assert!(best < Duration::from_millis(budget), "{table}: {best:?} (budget {budget} ms)");
    }
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let t0 = Instant::now();
        meta.session.send(DbCommand::LoadObjects { schema: "public".into() });
        let DbEvent::Objects { result, .. } = meta.wait(|e| matches!(e, DbEvent::Objects { .. }), 30).await else {
            unreachable!()
        };
        best = best.min(t0.elapsed());
        let objects = result.expect("objects");
        assert_eq!(objects.tables.len(), 2602);
        assert_eq!(objects.stats["zz_part"].rows, Some(20_000));
        assert_eq!(objects.stats["zz_part_7"].rows, Some(10));
        assert_eq!(objects.stats["zz_t"].rows, Some(100));
    }
    assert!(best < Duration::from_millis(300), "the objects of public: {best:?} (budget 300 ms)");
}

/// One connection per session, named after its role; the metadata session refuses statements.
#[tokio::test(flavor = "multi_thread")]
async fn each_session_is_one_connection_named_after_its_role() {
    let Some(url) = pg_url("each_session_is_one_connection_named_after_its_role") else { return };
    let tag = format!("role{}", std::process::id());
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
    let open = |role| {
        let (tx, rx) = unbounded_channel();
        let session = PgDriver.connect(&cfg, role, ConnectOptions::new(PAGE, role, &tag).dialer(dialer()), tx);
        Conn { session, rx }
    };
    let mut meta = open(SessionRole::Meta);
    meta.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    let mut q = open(SessionRole::Query);
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    let sql = format!("SELECT application_name FROM pg_stat_activity WHERE application_name LIKE '%-{tag}' ORDER BY 1");
    let DbEvent::Page { rows, .. } = q.run(1, &sql).await else { panic!("pg_stat_activity") };
    let names: Vec<_> = rows.iter().map(|r| r[0].clone().unwrap_or_default()).collect();
    assert_eq!(names, [format!("datarig-meta-{tag}"), format!("datarig-q-{tag}")]);
    let ev = meta.run(2, "SELECT 1").await;
    assert!(matches!(ev, DbEvent::Failed { id: 2, cancelled: false, .. }), "{ev:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn portal_paging_fetches_500_rows_per_page() {
    let Some(url) = pg_url("portal_paging_fetches_500_rows_per_page") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec!["SELECT * FROM analytics.events".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    c.wait(|e| matches!(e, DbEvent::TxOpen(true)), 10).await;
    let t0 = Instant::now();
    let DbEvent::Page { columns: Some(cols), rows, more, .. } = c.result(1).await else {
        panic!("expected first page")
    };
    // The whole table would take much longer; the bound is loose for loaded machines.
    assert!(t0.elapsed() < Duration::from_secs(5), "first page took {:?}", t0.elapsed());
    assert_eq!(cols.len(), 6);
    assert_eq!(cols[0].type_name, "int8");
    assert!(cols[0].numeric && cols[4].json);
    assert_eq!(rows.len(), PAGE);
    assert!(more);

    c.session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { columns: None, rows: page2, more, .. } = c.result(1).await else {
        panic!("expected next page")
    };
    assert_eq!(page2.len(), PAGE);
    assert!(more);
    let ids: std::collections::HashSet<_> = rows.iter().chain(page2.iter()).map(|r| r[0].clone()).collect();
    assert_eq!(ids.len(), 2 * PAGE, "pages must not overlap");

    // Running another statement closes the implicit transaction first.
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec!["SELECT 1 AS one".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
    let DbEvent::Page { rows, more, .. } = c.result(2).await else { panic!() };
    assert_eq!(rows, vec![vec![Some("1".to_string())]]);
    assert!(!more);
}

/// A result with a cap (`max_rows`) asks its portal for no row past it, on its first page and
/// its later ones, held or not, and run again past the rows it has: the row counts of the
/// `Execute`s that ask for some add up to the cap (the skipped rows too), with no row to look
/// ahead at it, and the result ends there. (An `Execute` of 0 is a statement's without rows to
/// page, `BEGIN` or `COMMIT`: the uncapped run sends as many.)
#[tokio::test(flavor = "multi_thread")]
async fn a_capped_result_reads_no_row_past_its_cap() {
    let Some(url) = pg_url("a_capped_result_reads_no_row_past_its_cap") else { return };
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut c = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let sql = "SELECT id FROM analytics.events ORDER BY id";
    let asked = |from: usize| proxy.executes()[from..].iter().copied().filter(|n| *n > 0).collect::<Vec<i32>>();
    let zeros = |from: usize| proxy.executes()[from..].iter().filter(|n| **n == 0).count();
    let execute = |id: u64, paging: PagingMode, max_rows: Option<u64>| DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging,
        tx: TxRule::Auto,
        max_rows,
    };
    // Within the first page, not held.
    let before = proxy.executes().len();
    c.session.send(execute(1, PagingMode::NoHold, Some(3)));
    let DbEvent::Page { rows, more, .. } = c.result(1).await else { panic!("a page") };
    assert_eq!((rows.len(), more), (3, false));
    assert_eq!(asked(before), [3], "no row past the cap, none to look ahead");
    let capped_zeros = zeros(before);
    // Past the first page, held: the next request stops at the cap.
    let before = proxy.executes().len();
    c.session.send(execute(2, PagingMode::Hold, Some(503)));
    let DbEvent::Page { rows, more, .. } = c.result(2).await else { panic!("a page") };
    assert_eq!((rows.len(), more), (PAGE, true));
    c.session.send(DbCommand::FetchMore { id: 2 });
    let DbEvent::Page { columns: None, rows, more, .. } = c.result(2).await else { panic!("the next page") };
    assert_eq!((rows.len(), more), (3, false));
    let rows = asked(before);
    assert_eq!(rows.iter().sum::<i32>(), 503, "{rows:?}");
    // Run again past the rows it has: the rows skipped, then what the cap leaves.
    let before = proxy.executes().len();
    c.session.send(DbCommand::Resume {
        id: 3,
        sql: sql.into(),
        skip: PAGE as u64,
        paging: PagingMode::NoHold,
        max_rows: Some(3),
    });
    let DbEvent::Page { rows, more, .. } = c.result(3).await else { panic!("a page") };
    assert_eq!((rows.len(), more), (3, false));
    let rows = asked(before);
    assert_eq!(rows.iter().sum::<i32>(), 503, "{rows:?}");
    // Without a cap, as before: a page and one row more.
    let before = proxy.executes().len();
    c.session.send(execute(4, PagingMode::NoHold, None));
    let DbEvent::Page { rows, more, .. } = c.result(4).await else { panic!("a page") };
    assert_eq!((rows.len(), more), (PAGE, true));
    assert_eq!(asked(before), [PAGE as i32 + 1]);
    assert_eq!(zeros(before), capped_zeros, "no Execute of the capped run asks for every row");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_request_stops_slow_function() {
    let Some(url) = pg_url("cancel_request_stops_slow_function") else { return };
    let tag = format!("cancel{}", std::process::id());
    let (mut c, mut obs) = tagged(&url, &tag).await;
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec!["SELECT analytics.slow(30)".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    // Cancel once the server runs it.
    started(&mut obs, &tag).await;
    let t0 = Instant::now();
    c.session.cancel();
    let ev = c.result(1).await;
    // The statement would run 30s; a bound this loose holds on a loaded machine too.
    assert!(t0.elapsed() < Duration::from_secs(10), "cancel took {:?}", t0.elapsed());
    assert!(matches!(ev, DbEvent::Failed { cancelled: true, .. }), "{ev:?}");
    // The connection is immediately usable again.
    let DbEvent::Page { rows, .. } = c.run(2, "SELECT 42").await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("42"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cjk_and_emoji_edge_rows_decode() {
    let Some(url) = pg_url("cjk_and_emoji_edge_rows_decode") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let DbEvent::Page { rows, .. } = c
        .run(1, "SELECT id, name, nickname, address, bio, profile, is_active FROM shop.users WHERE id <= 8 ORDER BY id")
        .await
    else {
        panic!()
    };
    assert_eq!(rows.len(), 8);
    let v = |r: usize, c: usize| rows[r][c].clone();
    assert_eq!(v(0, 1).as_deref(), Some("陳大文"));
    assert_eq!(v(0, 2).as_deref(), Some("大文🐘"));
    assert_eq!(v(1, 2), None, "NULL nickname stays NULL");
    assert_eq!(v(2, 2).as_deref(), Some("👨‍👩‍👧‍👦 family"));
    assert!(v(3, 4).unwrap().contains("🇯🇵🇹🇼🇺🇸"));
    assert_eq!(v(4, 1).as_deref(), Some("山田太郎"));
    assert_eq!(v(5, 1).as_deref(), Some("王小明"));
    assert_eq!(v(7, 3).as_deref(), Some("タブ\t入り住所 (tab inside)"));
    assert_eq!(v(7, 4).as_deref(), Some("複数行\nテキスト\n三行目"));
    assert_eq!(v(2, 6).as_deref(), Some("false"));
    let profile: serde_json::Value = serde_json::from_str(&v(0, 5).unwrap()).unwrap();
    assert_eq!(profile["lang"], "zh-TW");
}

#[tokio::test(flavor = "multi_thread")]
async fn value_formats_and_outcomes() {
    let Some(url) = pg_url("value_formats_and_outcomes") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let DbEvent::Page { rows, .. } = c
        .run(1, "SELECT 1234.50::numeric(10,2), -0.001::numeric, ARRAY[1,2,NULL], '2024-01-02'::date, '1 day 02:00'::interval, ''::text, 'a,b'::text")
        .await
    else {
        panic!()
    };
    let r: Vec<Option<&str>> = rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(
        r,
        [
            Some("1234.50"),
            Some("-0.001"),
            Some("{1,2,NULL}"),
            Some("2024-01-02"),
            Some("1 day 02:00:00"),
            Some(""),
            Some("a,b")
        ]
    );

    // DDL / DML outcomes on the same (query) connection; temp table is session-local.
    let ev = c.run(2, "CREATE TEMP TABLE it_tmp (x int)").await;
    assert!(matches!(ev, DbEvent::Done { outcome: Outcome::Command(ref t), .. } if t == "CREATE TABLE"), "{ev:?}");
    let ev = c.run(3, "INSERT INTO it_tmp VALUES (1), (2)").await;
    assert!(matches!(ev, DbEvent::Done { outcome: Outcome::Affected(2), .. }), "{ev:?}");

    // Visual selection of two statements: last one's result.
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 4,
        statements: vec!["SELECT 1".into(), "SELECT 'last'".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { rows, .. } = c.result(4).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("last"));

    let ev = c.run(5, "SELECT * FROM no_such_table").await;
    match ev {
        DbEvent::Failed { error, cancelled: false, .. } => {
            assert!(matches!(&error, DbError::Server(s) if s.contains("no_such_table")), "{error:?}")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_port_reports_failure() {
    let Some(_) = pg_url("wrong_port_reports_failure") else { return };
    let cfg = ConnectionConfig { port: 1, ..ConnectionConfig::test_db() };
    let (tx, mut rx) = unbounded_channel();
    let _session = PgDriver.connect(&cfg, SessionRole::Query, opts(SessionRole::Query), tx);
    let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("no event").expect("closed");
    assert!(matches!(ev, DbEvent::ConnectFailed { auth: false, .. }), "{ev:?}");
    // Before `Connected` a failure is only `ConnectFailed` (never `Lost`).
    let next = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
    assert!(matches!(next, Ok(None)), "{next:?}");
}

// ── test connection (profile manager "Test") ─────────────────────────────────

fn url_profile(url: &str) -> ConnectionConfig {
    ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_connection_reports_server_version_and_latency() {
    let Some(url) = pg_url("test_connection_reports_server_version_and_latency") else { return };
    let info =
        PgDriver.ping(&url_profile(&url), Duration::from_secs(5), dialer()).await.expect("test connection succeeds");
    assert!(info.server_version.starts_with(|c: char| c.is_ascii_digit()), "{info:?}");
    assert!(info.latency > Duration::ZERO && info.latency < Duration::from_secs(5), "{info:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_connection_wrong_port_fails_within_timeout() {
    let Some(_) = pg_url("test_connection_wrong_port_fails_within_timeout") else { return };
    let cfg = ConnectionConfig { port: 1, ..ConnectionConfig::test_db() };
    let t0 = Instant::now();
    let r = PgDriver.ping(&cfg, Duration::from_secs(5), dialer()).await;
    assert!(t0.elapsed() < Duration::from_secs(6), "took {:?}", t0.elapsed());
    match r {
        Err(PingError::Failed(DbError::Connection(_))) if dialer().is_none() => {}
        Err(PingError::Failed(DbError::Transport(DialError::Failed(_)))) if dialer().is_some() => {}
        other => panic!("expected a readable failure, got {other:?}"),
    }
}

/// A listener that accepts TCP but never speaks the protocol: the test must give up at the
/// timeout instead of hanging, and dropping the future must stop it (cancel button).
#[tokio::test(flavor = "multi_thread")]
async fn test_connection_times_out_and_can_be_cancelled() {
    let Some(_) = pg_url("test_connection_times_out_and_can_be_cancelled") else { return };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hold = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((sock, _)) = listener.accept().await {
            open.push(sock); // keep the socket open, never answer
        }
    });
    let cfg = ConnectionConfig { port, ..ConnectionConfig::test_db() };
    let t0 = Instant::now();
    let r = PgDriver.ping(&cfg, Duration::from_millis(400), dialer()).await;
    assert_eq!(r, Err(PingError::Timeout(Duration::from_millis(400))));
    assert!(t0.elapsed() < Duration::from_secs(5), "took {:?}", t0.elapsed());

    let task = tokio::spawn(PgDriver.ping(&cfg, Duration::from_secs(30), dialer()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t1 = Instant::now();
    task.abort();
    let err = task.await.expect_err("aborted");
    assert!(err.is_cancelled());
    assert!(t1.elapsed() < Duration::from_secs(2), "abort took {:?}", t1.elapsed());
    hold.abort();
}

// ── session lifetime and transactions ────────────────────────────

/// A query session with its own `application_name` tag, and an observer session.
async fn tagged(url: &str, tag: &str) -> (Conn, Conn) {
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Query, tag).dialer(dialer());
    let session = PgDriver.connect(&cfg, SessionRole::Query, o, tx);
    let mut q = Conn { session, rx };
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    (q, Conn::open(url, SessionRole::Query).await)
}

/// Wait (at most 10s) until the session tagged `tag` runs a statement on the server that sleeps
/// (`pg_sleep`) or waits for a lock. An active session alone is not enough: it is active while it
/// parses the statement too, and a cancel that comes between the parse and the run keeps the
/// statement from running.
async fn started(observer: &mut Conn, tag: &str) {
    let sql = format!(
        "SELECT count(*) FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}' \
         AND state = 'active' AND (wait_event = 'PgSleep' OR wait_event_type = 'Lock')"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut n = 1_000;
    while observer.value(n, &sql).await == "0" {
        assert!(Instant::now() < deadline, "the statement never slept nor waited for a lock");
        n += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Drops a scratch schema with everything in it when it goes out of scope (also when an
/// assertion fails).
struct SchemaGuard {
    url: String,
    schema: String,
}

impl SchemaGuard {
    fn new(url: &str, schema: &str) -> Self {
        Self { url: url.to_string(), schema: schema.to_string() }
    }
}

impl Drop for SchemaGuard {
    fn drop(&mut self) {
        let sql = format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema);
        if let Err(e) = pg_clean::run_fresh(&self.url, &sql) {
            let _ = writeln!(std::io::stderr(), "warning: {sql}: {e}");
        }
    }
}

/// Statements of the session tagged `tag` that the server still runs.
async fn active_queries(observer: &mut Conn, id: u64, tag: &str) -> Vec<String> {
    let sql =
        format!("SELECT query FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}' AND state = 'active'");
    let DbEvent::Page { rows, .. } = observer.run(id, &sql).await else { panic!("pg_stat_activity") };
    rows.into_iter().map(|r| r[0].clone().unwrap_or_default()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_session_cancels_the_running_statement() {
    let Some(url) = pg_url("closing_the_session_cancels_the_running_statement") else { return };
    let tag = format!("close{}", std::process::id());
    let (q, mut obs) = tagged(&url, &tag).await;
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec!["SELECT pg_sleep(60)".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    started(&mut obs, &tag).await;
    let mut n = 100;
    let Conn { session, mut rx } = q;
    while rx.try_recv().is_ok() {} // TxOpen(true) of the portal
    let t0 = Instant::now();
    session.close();
    loop {
        n += 1;
        if active_queries(&mut obs, n, &tag).await.is_empty() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "still running {:?} after close", t0.elapsed());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // No event after `close` (the UI closed it on purpose).
    let late = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(matches!(late, Ok(None) | Err(_)), "{late:?}");
}

/// Closing the session while a long result streams in (a statement before the last is read to
/// its end) ends the session at once: rows that keep arriving never hide the close.
#[tokio::test(flavor = "multi_thread")]
async fn closing_the_session_while_rows_stream_in_ends_it_at_once() {
    let Some(url) = pg_url("closing_the_session_while_rows_stream_in_ends_it_at_once") else { return };
    let tag = format!("stream{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (q, mut obs) = tagged(&url, &tag).await;
    // A set-returning function in the select list streams its rows (one in `FROM` would be
    // materialized first).
    let endless = "SELECT generate_series(1, 1000000000000) AS g, repeat('x', 200) AS pad";
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![endless.into(), "SELECT 1".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let Conn { session, mut rx } = q;
    let mut pages = 0;
    while pages < 3 {
        match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
            Ok(Some(DbEvent::StepRows { .. })) => pages += 1,
            Ok(Some(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    let t0 = Instant::now();
    session.close();
    // The session task ends (its events end) soon after the close, whatever streams in.
    let drained = tokio::time::timeout(Duration::from_secs(5), async { while rx.recv().await.is_some() {} }).await;
    assert!(drained.is_ok(), "the session still read rows {:?} after close", t0.elapsed());
    let mut n = 30_000;
    while !active_queries(&mut obs, n, &tag).await.is_empty() {
        n += 1;
        assert!(t0.elapsed() < Duration::from_secs(10), "still running {:?} after close", t0.elapsed());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminated_backend_fails_the_statement_then_reports_lost_once() {
    let Some(url) = pg_url("a_terminated_backend_fails_the_statement_then_reports_lost_once") else { return };
    // Held or not: the first page and its pipelined COMMIT go out in one write either way.
    for (paging, mode) in [(PagingMode::Hold, "h"), (PagingMode::NoHold, "n")] {
        let tag = format!("lost{mode}{}", std::process::id());
        let (mut q, mut obs) = tagged(&url, &tag).await;
        q.session.send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec!["SELECT pg_sleep(30)".into()],
            paging,
            tx: TxRule::Auto,
        });
        started(&mut obs, &tag).await;
        let kill = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}'"
        );
        let DbEvent::Page { .. } = obs.run(1, &kill).await else { panic!("terminate") };
        let mut seen = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), q.rx.recv()).await {
                Ok(Some(DbEvent::TxOpen(_))) => {}
                Ok(Some(ev)) => seen.push(ev),
                Ok(None) | Err(_) => break,
            }
        }
        assert!(matches!(&seen[..], [DbEvent::Failed { id: 1, .. }, DbEvent::Lost { .. }]), "{paging:?}: {seen:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_inside_a_transaction_keeps_it_open() {
    let Some(url) = pg_url("reading_inside_a_transaction_keeps_it_open") else { return };
    let tag = format!("tx{}", std::process::id());
    let table = format!("public.it_tx_{tag}");
    // Dropped last: even a failed assertion leaves no committed table behind.
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let visible = |n| format!("SELECT count(*) FROM pg_class WHERE relname = 'it_tx_{tag}' AND {n} > 0");
    assert!(matches!(q.run(1, "BEGIN").await, DbEvent::Done { .. }));
    q.wait(|e| matches!(e, DbEvent::TxOpen(true)), 5).await;
    assert!(matches!(q.run(2, &format!("CREATE TABLE {table} (x int)")).await, DbEvent::Done { .. }));
    assert!(matches!(q.run(3, &format!("INSERT INTO {table} VALUES (1)")).await, DbEvent::Done { .. }));
    // A row-returning statement inside the block: its portal must not commit the block.
    let DbEvent::Page { rows, .. } = q.run(4, &format!("SELECT x FROM {table}")).await else { panic!() };
    assert_eq!(rows, vec![vec![Some("1".to_string())]]);
    let DbEvent::Page { rows, .. } = obs.run(1, &visible(1)).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("0"), "another session must not see the uncommitted table");
    // An error aborts the block; it stays open until ROLLBACK.
    assert!(matches!(q.run(5, "SELECT 1/0").await, DbEvent::Failed { .. }));
    assert!(matches!(q.run(6, "SELECT 1").await, DbEvent::Failed { .. }), "aborted block refuses statements");
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 7,
        statements: vec!["ROLLBACK".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    q.wait(|e| matches!(e, DbEvent::TxOpen(false)), 5).await;
    let DbEvent::Page { rows, .. } =
        q.run(8, &format!("SELECT count(*) FROM pg_class WHERE relname = 'it_tx_{tag}'")).await
    else {
        panic!()
    };
    assert_eq!(rows[0][0].as_deref(), Some("0"), "rolled back");
}

// ── the transaction indicator (probe only when the state can change) ─────────

/// A query session that follows `TxOpen` like the UI's transaction indicator does.
struct Indicator {
    c: Conn,
    open: bool,
    id: u64,
}

impl Indicator {
    async fn open(url: &str) -> Indicator {
        Indicator { c: Conn::open(url, SessionRole::Query).await, open: false, id: 0 }
    }

    /// Run `sql` and return its result, following `TxOpen` on the way.
    async fn run(&mut self, sql: &str) -> DbEvent {
        self.id += 1;
        let id = self.id;
        self.c.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.c.rx.recv()).await {
                Ok(Some(DbEvent::TxOpen(open))) => self.open = open,
                Ok(Some(ev @ (DbEvent::Page { .. } | DbEvent::Done { .. } | DbEvent::Failed { .. }))) => return ev,
                Ok(Some(_)) => {}
                Ok(None) => panic!("event channel closed"),
                Err(_) => panic!("{sql:?} did not finish within 30s"),
            }
        }
    }

    /// The indicator once every event of the statements before has arrived: a statement the
    /// session never asks about (`SET`, no rows, no `TxOpen` of its own) runs after them, so its
    /// result comes after all of their events. In a failed block it fails, which changes
    /// nothing either (the block stays open).
    async fn settled(&mut self) -> bool {
        self.run("SET lock_timeout = 0").await;
        self.open
    }

    async fn done(&mut self, sql: &str) {
        let ev = self.run(sql).await;
        assert!(matches!(ev, DbEvent::Done { .. }), "{sql:?}: {ev:?}");
    }

    async fn fails(&mut self, sql: &str) -> String {
        match self.run(sql).await {
            // A statement's failure is the server's own message.
            DbEvent::Failed { error: DbError::Server(s), .. } => s.text,
            ev => panic!("{sql:?} should fail: {ev:?}"),
        }
    }

    async fn scalar(&mut self, sql: &str) -> Option<String> {
        match self.run(sql).await {
            DbEvent::Page { rows, .. } => rows[0][0].clone(),
            ev => panic!("{sql:?}: {ev:?}"),
        }
    }
}

/// A `COMMIT` that fails (a deferred foreign key) ends the block: the indicator must close, every
/// time. The error arrives before the server's `ReadyForQuery`, so this is asked after the
/// failure, never read from the failed request.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_commit_closes_the_transaction_every_time() {
    let Some(url) = pg_url("a_failed_commit_closes_the_transaction_every_time") else { return };
    let mut s = Indicator::open(&url).await;
    s.done("CREATE TEMP TABLE parent (id int PRIMARY KEY)").await;
    s.done("CREATE TEMP TABLE child (p int REFERENCES parent DEFERRABLE INITIALLY DEFERRED)").await;
    for i in 0..200 {
        s.done("BEGIN").await;
        assert!(s.settled().await, "run {i}: BEGIN opens the block");
        s.done("INSERT INTO child VALUES (1)").await;
        let error = s.fails("COMMIT").await;
        assert!(error.contains("foreign key"), "run {i}: {error}");
        assert!(!s.settled().await, "run {i}: the failed COMMIT ended the block");
    }
    assert_eq!(s.scalar("SELECT count(*) FROM child").await.as_deref(), Some("0"));
}

/// An error inside a block aborts it: the indicator stays on while the server refuses
/// statements, `ROLLBACK TO SAVEPOINT` repairs the block, and only its end turns it off.
#[tokio::test(flavor = "multi_thread")]
async fn an_aborted_block_stays_open_until_it_ends() {
    let Some(url) = pg_url("an_aborted_block_stays_open_until_it_ends") else { return };
    let mut s = Indicator::open(&url).await;
    s.done("CREATE TEMP TABLE t (x int PRIMARY KEY)").await;
    s.done("BEGIN").await;
    s.done("INSERT INTO t VALUES (1)").await;
    s.done("SAVEPOINT sp").await;
    // A failing statement without rows, then one with rows.
    s.fails("INSERT INTO t VALUES (1)").await;
    assert!(s.settled().await, "aborted, still a block");
    let error = s.fails("SELECT x FROM t").await;
    assert!(error.contains("current transaction is aborted"), "{error}");
    assert!(s.settled().await);
    s.done("ROLLBACK TO SAVEPOINT sp").await;
    assert!(s.settled().await, "repaired, still a block");
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("1"));
    s.fails("SELECT 1/0").await;
    assert!(s.settled().await);
    // COMMIT of an aborted block rolls it back, and ends it.
    s.done("COMMIT").await;
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("0"));
}

/// A server error keeps where it points in the statement, counted in characters: a syntax error
/// at the end, and a name after multibyte text.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_error_keeps_its_position_in_the_statement() {
    let Some(url) = pg_url("a_server_error_keeps_its_position_in_the_statement") else { return };
    let mut s = Indicator::open(&url).await;
    let DbEvent::Failed { error: DbError::Server(e), .. } = s.run("SELECT 1 +").await else { panic!("a syntax error") };
    assert!(e.position.is_some(), "{e:?}");
    let sql = "SELECT 'é€' FROM zz_no_such_table";
    let DbEvent::Failed { error: DbError::Server(e), .. } = s.run(sql).await else { panic!("no such table") };
    let at = e.position.and_then(|p| ServerMessage::byte_offset(sql, p)).expect("a position in the statement");
    assert!(sql[at..].starts_with("zz_no_such_table"), "{e:?}");
}

/// `COMMIT AND CHAIN` commits and opens the next block at once.
#[tokio::test(flavor = "multi_thread")]
async fn commit_and_chain_keeps_a_block_open() {
    let Some(url) = pg_url("commit_and_chain_keeps_a_block_open") else { return };
    let mut s = Indicator::open(&url).await;
    s.done("CREATE TEMP TABLE t (x int)").await;
    s.done("BEGIN ISOLATION LEVEL REPEATABLE READ").await;
    s.done("INSERT INTO t VALUES (1)").await;
    s.done("COMMIT AND CHAIN").await;
    assert!(s.settled().await, "the chained block is open");
    // Only possible in a block, and the chained one keeps the isolation level.
    s.done("SAVEPOINT sp").await;
    assert_eq!(s.scalar("SHOW transaction_isolation").await.as_deref(), Some("repeatable read"));
    s.done("INSERT INTO t VALUES (2)").await;
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT string_agg(x::text, ',') FROM t").await.as_deref(), Some("1"), "1 committed");
}

/// A chained block is another one: the end of the old one is said, then the new one, once each.
#[tokio::test(flavor = "multi_thread")]
async fn a_chained_block_ends_the_one_before_it() {
    let Some(url) = pg_url("a_chained_block_ends_the_one_before_it") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let mut blocks = async |id: u64, sql: &str| {
        c.session.send(DbCommand::Execute {
            id,
            statements: vec![sql.to_string()],
            tx: TxRule::Auto,
            paging: PagingMode::Hold,
            max_rows: None,
        });
        // `Done` comes first; what follows it comes before the next answer.
        let mut said = Vec::new();
        for answer in [id, id + 1] {
            if answer != id {
                c.session.send(DbCommand::Execute {
                    id: answer,
                    statements: vec!["SET lock_timeout = 0".to_string()],
                    tx: TxRule::Auto,
                    paging: PagingMode::Hold,
                    max_rows: None,
                });
            }
            loop {
                match tokio::time::timeout(Duration::from_secs(20), c.rx.recv()).await.unwrap().unwrap() {
                    DbEvent::Block(open) => said.push(open),
                    DbEvent::Done { id: i, .. } if i == answer => break,
                    DbEvent::Failed { error, .. } => panic!("{sql}: {error:?}"),
                    _ => {}
                }
            }
        }
        said
    };
    assert_eq!(blocks(1, "BEGIN").await, [true]);
    assert_eq!(blocks(3, "COMMIT AND CHAIN").await, [false, true]);
    assert_eq!(blocks(5, "ROLLBACK AND CHAIN").await, [false, true]);
    assert_eq!(blocks(7, "SAVEPOINT s").await, [false; 0]);
    assert_eq!(blocks(9, "COMMIT").await, [false]);
}

/// A procedure may commit: after `CALL` the session asks, whatever happened inside.
#[tokio::test(flavor = "multi_thread")]
async fn call_of_a_procedure_that_commits() {
    let Some(url) = pg_url("call_of_a_procedure_that_commits") else { return };
    let mut s = Indicator::open(&url).await;
    s.done("CREATE TEMP TABLE t (x int)").await;
    s.done(
        "CREATE PROCEDURE pg_temp.commit_then(fail bool) LANGUAGE plpgsql AS $$
         BEGIN
           INSERT INTO t VALUES (1);
           COMMIT;
           INSERT INTO t VALUES (2);
           IF fail THEN RAISE EXCEPTION 'after the commit'; END IF;
         END $$",
    )
    .await;
    // Outside a block the procedure's COMMIT works, and nothing stays open.
    s.done("CALL pg_temp.commit_then(false)").await;
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("2"));
    // A failure after the COMMIT keeps what was committed; still nothing open.
    s.fails("CALL pg_temp.commit_then(true)").await;
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("3"));
    // Inside the user's block a procedure cannot commit: the block is aborted, still open.
    s.done("BEGIN").await;
    let error = s.fails("CALL pg_temp.commit_then(false)").await;
    assert!(error.contains("invalid transaction termination"), "{error}");
    assert!(s.settled().await);
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
    // DO blocks commit the same way.
    s.done("DO $$ BEGIN INSERT INTO t VALUES (9); COMMIT; END $$").await;
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("4"));
}

// ── round trips per statement (wire-level count) ─────────────────────────────

/// Protocol messages seen by [`wire_proxy`]. Every simple `Query` and every `Sync` from the
/// client is answered by one `ReadyForQuery`, i.e. is one request.
#[derive(Default)]
struct Wire {
    /// Simple-protocol `Query` messages from the client.
    queries: std::sync::atomic::AtomicUsize,
    /// Extended-protocol `Sync` messages from the client.
    syncs: std::sync::atomic::AtomicUsize,
    /// Simple queries that ask for the transaction state (`statement_timestamp()`).
    probes: std::sync::atomic::AtomicUsize,
    /// Round trips: reads from the client that follow something from the server (what the
    /// client sends before it hears back is one flight, however it is split up).
    flights: std::sync::atomic::AtomicUsize,
    /// The server spoke since the client's last read.
    server_spoke: std::sync::atomic::AtomicBool,
    /// `flights` when the proxy last passed something from the server on to the client: a
    /// statement's result is in front of the client after this many round trips, whatever it
    /// sends right after (a `COMMIT` that is not waited for).
    delivered: std::sync::atomic::AtomicUsize,
    /// The text of every simple `Query` and every `Parse` from the client, in order.
    texts: std::sync::Mutex<Vec<String>>,
}

impl Wire {
    /// (requests, probes) so far.
    fn get(&self) -> (usize, usize) {
        use std::sync::atomic::Ordering::SeqCst;
        (self.queries.load(SeqCst) + self.syncs.load(SeqCst), self.probes.load(SeqCst))
    }

    fn flights(&self) -> usize {
        self.flights.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn delivered(&self) -> usize {
        self.delivered.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The texts sent so far ([`Wire::texts`]).
    fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }
}

/// Relay one direction, splitting the client's byte stream into messages and counting them
/// (the startup message has no type byte). Each read is passed on `delay` after it arrived,
/// without holding up the reads behind it: a stand-in for a remote server's latency.
async fn relay(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    wire: std::sync::Arc<Wire>,
    client: bool,
    delay: Duration,
) {
    use std::sync::atomic::Ordering::SeqCst;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (late_tx, mut late_rx) = unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    let w = wire.clone();
    tokio::spawn(async move {
        while let Some((at, bytes)) = late_rx.recv().await {
            tokio::time::sleep_until(at).await;
            if to.write_all(&bytes).await.is_err() {
                return;
            }
            if !client {
                w.delivered.store(w.flights(), SeqCst);
            }
        }
    });
    let mut buf = Vec::new();
    let mut untyped = true;
    let mut chunk = [0u8; 8192];
    loop {
        let n = match from.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if !client {
            wire.server_spoke.store(true, SeqCst);
        } else {
            if wire.server_spoke.swap(false, SeqCst) {
                wire.flights.fetch_add(1, SeqCst);
            }
            buf.extend_from_slice(&chunk[..n]);
            loop {
                let head = if untyped { 0 } else { 1 };
                if buf.len() < head + 4 {
                    break;
                }
                let len = u32::from_be_bytes(buf[head..head + 4].try_into().unwrap()) as usize;
                if buf.len() < head + len {
                    break;
                }
                match (untyped, buf[0]) {
                    (true, _) => {}
                    (false, b'Q') => {
                        wire.queries.fetch_add(1, SeqCst);
                        if buf[5..1 + len].windows(19).any(|w| w == b"statement_timestamp") {
                            wire.probes.fetch_add(1, SeqCst);
                        }
                        let text = buf[5..1 + len].split(|b| *b == 0).next().unwrap_or_default();
                        wire.texts.lock().unwrap().push(String::from_utf8_lossy(text).into_owned());
                    }
                    // `Parse`: the statement's name, then its text.
                    (false, b'P') => {
                        let text = buf[5..1 + len].split(|b| *b == 0).nth(1).unwrap_or_default();
                        wire.texts.lock().unwrap().push(String::from_utf8_lossy(text).into_owned());
                    }
                    (false, b'S') => _ = wire.syncs.fetch_add(1, SeqCst),
                    _ => {}
                }
                untyped = false;
                buf.drain(..head + len);
            }
        }
        if late_tx.send((tokio::time::Instant::now() + delay, chunk[..n].to_vec())).is_err() {
            return;
        }
    }
}

/// A TCP proxy in front of the test server that counts the client's requests and round trips
/// and delays each direction by `delay`. Returns its port.
async fn wire_proxy(host: String, port: u16, wire: std::sync::Arc<Wire>, delay: Duration) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((down, _)) = listener.accept().await {
            let Ok(up) = tokio::net::TcpStream::connect((host.as_str(), port)).await else { return };
            let (dr, dw) = down.into_split();
            let (ur, uw) = up.into_split();
            tokio::spawn(relay(dr, uw, wire.clone(), true, delay));
            tokio::spawn(relay(ur, dw, wire.clone(), false, delay));
        }
    });
    local
}

/// A query session behind [`wire_proxy`], and the proxy's counts.
async fn wired(url: &str, delay: Duration) -> (Indicator, std::sync::Arc<Wire>) {
    wired_with(url, delay, false).await
}

/// [`wired`] for a profile whose policy is read-only (`read_only`) or not.
async fn wired_with(url: &str, delay: Duration, read_only: bool) -> (Indicator, std::sync::Arc<Wire>) {
    let d = datarig_core::profile::dsn::parse(url).expect("a postgres:// URL");
    let wire = std::sync::Arc::new(Wire::default());
    let port = wire_proxy(d.host.clone(), d.port.unwrap_or(5432), wire.clone(), delay).await;
    let cfg = ConnectionConfig {
        name: "it-wire".into(),
        host: "127.0.0.1".into(),
        port,
        user: d.user.clone(),
        password: d.password.clone().unwrap_or_default(),
        database: d.database.clone(),
        sslmode: "disable".into(),
        ..ConnectionConfig::test_db()
    };
    let (tx, rx) = unbounded_channel();
    let session = PgDriver.connect(&cfg, SessionRole::Query, opts(SessionRole::Query).read_only(read_only), tx);
    let mut c = Conn { session, rx };
    c.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    (Indicator { c, open: false, id: 0 }, wire)
}

/// Statements that cannot change the transaction state, and transaction control, cost no
/// question about it: counted on the wire (requests and probes) and timed behind a proxy that
/// adds `DELAY` to every answer.
#[tokio::test(flavor = "multi_thread")]
async fn only_statements_that_can_change_the_transaction_ask_for_it() {
    const DELAY: Duration = Duration::from_millis(20);
    const N: usize = 20;
    let Some(url) = pg_url("only_statements_that_can_change_the_transaction_ask_for_it") else { return };
    let (mut s, wire) = wired(&url, DELAY).await;
    s.done("CREATE TEMP TABLE t (x int)").await;
    // Requests and probes of `sqls`, counted up to the result of the settling statement after
    // them (it runs once every probe of theirs is answered, and asks nothing itself), and the
    // time per statement.
    let mut cost = async |sqls: &[&str]| {
        s.settled().await;
        let before = wire.get();
        let t0 = Instant::now();
        for sql in sqls {
            s.run(sql).await;
        }
        let per = t0.elapsed() / sqls.len() as u32;
        s.settled().await;
        let after = wire.get();
        (after.0 - before.0, after.1 - before.1, per)
    };
    let inserts = vec!["INSERT INTO t VALUES (1)"; N];
    let (requests, probes, per) = cost(&inserts).await;
    let _ = writeln!(
        std::io::stderr(),
        "wire: {N} INSERTs: {requests} requests, {probes} probes, {per:?} per INSERT (answers delayed {DELAY:?})"
    );
    assert_eq!(probes, 0, "DML never asks");
    // Parse, Describe, Bind, Execute and Sync in one request, plus at most
    // the settling statements' own.
    assert!((N..=N + 6).contains(&requests), "{requests}");
    let ddl_set = ["CREATE TEMP TABLE u (x int)", "ALTER TABLE u ADD COLUMN y int", "SET search_path = public"];
    assert_eq!(cost(&ddl_set).await.1, 0, "DDL and SET never ask");
    let (_, probes, per_select) = cost(&["SELECT 1"; 5]).await;
    assert_eq!(probes, 0, "a successful SELECT never asks");
    let _ = writeln!(std::io::stderr(), "wire: {per_select:?} per SELECT");
    // Transaction control sets the state without asking; so does DML inside the block.
    assert_eq!(cost(&["BEGIN"]).await.1, 0);
    assert_eq!(cost(&["UPDATE t SET x = 2", "DELETE FROM t WHERE x = 0"]).await.1, 0);
    assert_eq!(cost(&["SAVEPOINT a"; N]).await.1, 0);
    assert_eq!(cost(&["RELEASE a", "COMMIT"]).await.1, 0);
    // For comparison, statements that ask (the probe runs after the result, so it holds up
    // the next statement). Timings are only printed: they depend on the machine's load.
    let (requests, probes, per_do) = cost(&["DO $$ BEGIN NULL; END $$"; N]).await;
    assert_eq!(probes, N);
    let _ = writeln!(std::io::stderr(), "wire: {N} DOs: {requests} requests, {probes} probes, {per_do:?} per DO");
    // Every failure asks.
    assert_eq!(cost(&["INSERT INTO t VALUES ('x')", "SELECT 1/0"]).await.1, 2);
    assert!(!s.open);
}

/// Every successful transaction control statement sets the indicator from the statement alone
/// (no probe on the wire), in every state it can run in; failures still ask.
#[tokio::test(flavor = "multi_thread")]
async fn transaction_control_sets_the_indicator_without_asking() {
    let Some(url) = pg_url("transaction_control_sets_the_indicator_without_asking") else { return };
    let (mut s, wire) = wired(&url, Duration::ZERO).await;
    let probes = || wire.get().1;
    // `sql` succeeds, asks nothing, and leaves the indicator at `open`. The settling statement
    // runs after any probe of `sql` would have been sent, and asks nothing itself (a success
    // never leaves an aborted block, where it would fail).
    macro_rules! control {
        ($sql:expr, $open:expr) => {{
            let before = probes();
            s.done($sql).await;
            assert_eq!(s.settled().await, $open, "{}: indicator", $sql);
            assert_eq!(probes() - before, 0, "{}: probes", $sql);
        }};
    }
    // `sql` fails and asks once; returns once that probe has been sent.
    macro_rules! failure {
        ($sql:expr) => {{
            let before = probes();
            s.fails($sql).await;
            let deadline = Instant::now() + Duration::from_secs(5);
            while probes() == before {
                assert!(Instant::now() < deadline, "{}: no probe after the failure", $sql);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }};
    }
    // BEGIN / START, also inside a block (a warning); COMMIT / END / ROLLBACK / ABORT, also
    // outside one (a warning).
    control!("BEGIN", true);
    control!("BEGIN", true);
    control!("COMMIT", false);
    control!("COMMIT", false);
    control!("ROLLBACK", false);
    control!("START TRANSACTION", true);
    control!("END", false);
    control!("BEGIN WORK", true);
    control!("ABORT", false);
    // COMMIT of an aborted block rolls it back and ends it.
    control!("BEGIN", true);
    failure!("SELECT 1/0");
    assert!(s.open);
    control!("COMMIT", false);
    // AND CHAIN: a new block, also from an aborted one.
    control!("BEGIN", true);
    control!("COMMIT AND CHAIN", true);
    control!("ROLLBACK AND CHAIN", true);
    failure!("SELECT 1/0");
    control!("COMMIT AND CHAIN", true);
    assert_eq!(s.scalar("SELECT 1").await.as_deref(), Some("1"), "the chained block is not aborted");
    failure!("SELECT 1/0");
    control!("ROLLBACK AND CHAIN", true);
    control!("END AND CHAIN", true);
    control!("ABORT AND CHAIN", true);
    control!("ROLLBACK", false);
    // Outside a block AND CHAIN fails: asked, still idle.
    failure!("COMMIT AND CHAIN");
    assert!(!s.settled().await);
    // Savepoints: ROLLBACK TO repairs an aborted block.
    control!("BEGIN", true);
    control!("SAVEPOINT a", true);
    failure!("SELECT 1/0");
    control!("ROLLBACK TO SAVEPOINT a", true);
    assert_eq!(s.scalar("SELECT 1").await.as_deref(), Some("1"), "repaired");
    control!("RELEASE SAVEPOINT a", true);
    control!("SAVEPOINT b", true);
    control!("ROLLBACK WORK TO b", true);
    control!("RELEASE b", true);
    control!("COMMIT", false);
    failure!("SAVEPOINT c");
    assert!(!s.settled().await);
    // PREPARE TRANSACTION outside a block or in an aborted one rolls back (a warning outside).
    control!("PREPARE TRANSACTION 'it_none'", false);
    control!("BEGIN", true);
    failure!("SELECT 1/0");
    control!("PREPARE TRANSACTION 'it_none'", false);
    // COMMIT / ROLLBACK PREPARED of nothing, and inside a block: failures, asked.
    failure!("COMMIT PREPARED 'it_none'");
    assert!(!s.settled().await);
    control!("BEGIN", true);
    failure!("ROLLBACK PREPARED 'it_none'");
    // Aborted, still a block (settling would fail and ask as well).
    assert!(s.open);
    control!("ROLLBACK", false);
}

/// Nothing runs a query between the user's transaction control and the user's next statement:
/// `SET TRANSACTION` must come before the transaction's first query.
#[tokio::test(flavor = "multi_thread")]
async fn set_transaction_works_right_after_transaction_control() {
    let Some(url) = pg_url("set_transaction_works_right_after_transaction_control") else { return };
    let mut s = Indicator::open(&url).await;
    s.done("BEGIN").await;
    s.done("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").await;
    assert_eq!(s.scalar("SHOW transaction_isolation").await.as_deref(), Some("repeatable read"));
    s.done("ROLLBACK").await;
    s.done("START TRANSACTION").await;
    s.done("SET TRANSACTION READ ONLY").await;
    assert_eq!(s.scalar("SHOW transaction_read_only").await.as_deref(), Some("on"));
    s.done("ROLLBACK").await;
    s.done("BEGIN READ ONLY").await;
    s.done("SET TRANSACTION READ WRITE").await;
    assert_eq!(s.scalar("SHOW transaction_read_only").await.as_deref(), Some("off"));
    // The chained transaction is a new one: its characteristics can be set again.
    s.done("COMMIT AND CHAIN").await;
    s.done("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").await;
    assert_eq!(s.scalar("SHOW transaction_isolation").await.as_deref(), Some("serializable"));
    s.done("ROLLBACK AND CHAIN").await;
    s.done("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").await;
    assert_eq!(s.scalar("SHOW transaction_isolation").await.as_deref(), Some("repeatable read"));
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
}

/// A `REPEATABLE READ` transaction takes its snapshot at the user's first query, not at `BEGIN`:
/// a row another session commits in between is visible, one committed after it is not.
#[tokio::test(flavor = "multi_thread")]
async fn repeatable_read_takes_its_snapshot_at_the_first_query() {
    let Some(url) = pg_url("repeatable_read_takes_its_snapshot_at_the_first_query") else { return };
    let table = format!("public.it_rrsnap_{}", std::process::id());
    // Dropped last: even a failed assertion leaves no committed table behind.
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let mut other = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(other.run(1, &format!("CREATE TABLE {table} (x int)")).await, DbEvent::Done { .. }));
    let mut s = Indicator::open(&url).await;
    let count = format!("SELECT count(*) FROM {table}");
    for (i, begin) in ["BEGIN ISOLATION LEVEL REPEATABLE READ", "START TRANSACTION ISOLATION LEVEL REPEATABLE READ"]
        .iter()
        .enumerate()
    {
        let id = 10 * (i as u64 + 1);
        assert!(matches!(other.run(id, &format!("TRUNCATE {table}")).await, DbEvent::Done { .. }));
        s.done(begin).await;
        assert!(matches!(other.run(id + 1, &format!("INSERT INTO {table} VALUES (1)")).await, DbEvent::Done { .. }));
        assert_eq!(s.scalar(&count).await.as_deref(), Some("1"), "{begin}: committed before the first query");
        assert!(matches!(other.run(id + 2, &format!("INSERT INTO {table} VALUES (2)")).await, DbEvent::Done { .. }));
        assert_eq!(s.scalar(&count).await.as_deref(), Some("1"), "{begin}: the snapshot holds");
        s.done("COMMIT").await;
        assert_eq!(s.scalar(&count).await.as_deref(), Some("2"));
    }
}

/// A host name that does not resolve is told apart from other connection failures (no server
/// needed: `.invalid` never resolves).
#[tokio::test(flavor = "multi_thread")]
async fn a_host_name_that_does_not_resolve_is_host_not_found() {
    let cfg = ConnectionConfig { host: "datarig-no-such-host.invalid".into(), ..ConnectionConfig::test_db() };
    // The direct path's own lookup (a tunnel resolves names at its far end).
    match PgDriver.ping(&cfg, Duration::from_secs(5), None).await {
        Err(PingError::Failed(DbError::Connection(f))) => assert_eq!(f.kind, FaultKind::HostNotFound, "{f:?}"),
        other => panic!("expected a failed lookup, got {other:?}"),
    }
}

/// Every value is shown as PostgreSQL's own text output: types decoded from binary match
/// the type's output function (`format('%s', …)`; `::text` of `inet` adds the mask) exactly (infinity and BC dates, far years), and every other type (bit strings,
/// ranges, multiranges, geometry, text search, network, money, `"char"`, `reg*`, …) comes in
/// the text format, never as raw binary.
#[tokio::test(flavor = "multi_thread")]
async fn values_are_the_servers_own_text() {
    let Some(url) = pg_url("values_are_the_servers_own_text") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let exprs = [
        "B'1011'::bit(4)",
        "B'101'::varbit",
        "int4range(1, 10)",
        "numrange(1.5, NULL, '[]')",
        "'[2024-01-01,infinity)'::daterange",
        "'[\"2024-01-01 00:00\",\"2024-01-02 00:00\")'::tsrange",
        "'{[1,3), [5,7)}'::int4multirange",
        "'(1.5,2)'::point",
        "'{1,2,3}'::line",
        "'[(0,0),(1,1)]'::lseg",
        "'(1,1),(0,0)'::box",
        "'<(0,0),2>'::circle",
        "'((0,0),(1,0),(1,1))'::polygon",
        "'[(0,0),(1,1)]'::path",
        "'a fat cat:2A sat'::tsvector",
        "'fat & (rat | cat)'::tsquery",
        "'192.168.0.1/24'::inet",
        "'10.0.0.0/8'::cidr",
        "'::1'::inet",
        "'08:00:2b:01:02:03'::macaddr",
        "'08:00:2b:01:02:03:04:05'::macaddr8",
        "12.34::money",
        "'x'::\"char\"",
        "'pg_class'::regclass",
        "'int4'::regtype",
        "'16/B374D848'::pg_lsn",
        "'<a>1</a>'::xml",
        "'$.a'::jsonpath",
        "'infinity'::date",
        "'-infinity'::date",
        "'0044-03-15 BC'::date",
        "'0001-01-01 BC'::date",
        "'15689-12-12'::date",
        "'infinity'::timestamp",
        "'-infinity'::timestamp",
        "'0044-03-15 12:00:00.5 BC'::timestamp",
        "'294276-12-31 23:59:59.999999'::timestamp",
        "'infinity'::timestamptz",
        "'Infinity'::float8",
        "'-Infinity'::float4",
        "'1.7976931348623157e308'::float8",
        "'5e-324'::float8",
        "'2.2250738585072014e-308'::float8",
        "'1e15'::float8",
        "'123456789012345'::float8",
        "'0.00001'::float8",
        "'-0'::float8",
        "'3.4028235e38'::float4",
        "'1e-45'::float4",
        "'1234567'::float4",
        "'123456'::float4",
        "'0.1'::float4",
        "'NaN'::float8",
        "'NaN'::numeric",
        "'Infinity'::numeric",
        "'-1 year -2 mons +3 days -04:05:06.5'::interval",
        "'1 year'::interval",
        "'-1 year'::interval",
        "'1 mon -1 day'::interval",
        "'100:00:00'::interval",
        "'0'::interval",
        "'-00:00:01'::interval",
        "'1 day 00:00:01'::interval",
        "'infinity'::interval",
        "ARRAY['(1,2)'::point, NULL]",
        "ARRAY[int4range(1, 2)]",
        "ARRAY['a b', 'tab\there', '', 'NULL', 'q\"uote', 'back\\slash', 'c,d']",
        "ARRAY[[1,2],[3,4]]",
        "'{{{1},{2}},{{3},{NULL}}}'::int[]",
        "'[0:1]={7,8}'::int[]",
        "'[-2:-1][1:2]={{1,2},{3,4}}'::int8[]",
        "'{}'::int[]",
        "ARRAY[[true,false]]",
        "ARRAY[['a b','{x}'],['NULL',NULL]]",
        "ARRAY[['2024-01-01'::date,'infinity']]",
    ];
    let sql =
        format!("SELECT {}", exprs.iter().map(|e| format!("{e}, format('%s', {e})")).collect::<Vec<_>>().join(", "));
    let DbEvent::Page { rows, .. } = c.run(1, &sql).await else { panic!("{sql}") };
    for (i, e) in exprs.iter().enumerate() {
        let (got, want) = (&rows[0][2 * i], &rows[0][2 * i + 1]);
        assert!(got.as_deref().is_some_and(|v| !v.contains('\0')), "{e}: {got:?}");
        assert_eq!(got, want, "{e}");
    }
}

// ── pipelining ────────────────────────────────────────────

/// One way latency of the pipelining tests: long enough that the pieces of one flight always
/// reach the proxy before the server can answer any of them.
const ONE_WAY: Duration = Duration::from_millis(15);

impl Indicator {
    /// Round trips until `sql`'s result was in front of the client, counted once the requests
    /// of the statement before (a trailing `COMMIT`, closes) have been answered.
    async fn rtt(&mut self, wire: &Wire, sql: &str) -> (usize, DbEvent) {
        tokio::time::sleep(ONE_WAY * 8).await;
        let before = wire.flights();
        let ev = self.run(sql).await;
        (wire.delivered() - before, ev)
    }

    /// Round trips until the next page of result `id`.
    async fn fetch_rtt(&mut self, wire: &Wire, id: u64) -> (usize, DbEvent) {
        tokio::time::sleep(ONE_WAY * 8).await;
        let before = wire.flights();
        self.c.session.send(DbCommand::FetchMore { id });
        let ev = self.c.result(id).await;
        (wire.delivered() - before, ev)
    }
}

/// The first page of a row-returning statement costs two round trips when the statement is new
/// to the session (Parse, then BEGIN + Bind + Execute in one write) and one when it is prepared
/// already; each next page one; a statement without rows one.
#[tokio::test(flavor = "multi_thread")]
async fn first_pages_and_commands_cost_one_or_two_round_trips() {
    let Some(url) = pg_url("first_pages_and_commands_cost_one_or_two_round_trips") else { return };
    let (mut s, wire) = wired(&url, ONE_WAY).await;
    let (n, ev) = s.rtt(&wire, "CREATE TEMP TABLE zz_rtt (x int)").await;
    assert!(matches!(ev, DbEvent::Done { .. }), "{ev:?}");
    assert_eq!(n, 1, "DDL: one round trip");
    for i in 0..3 {
        let (n, ev) = s.rtt(&wire, &format!("INSERT INTO zz_rtt VALUES ({i})")).await;
        assert!(matches!(ev, DbEvent::Done { outcome: Outcome::Affected(1), .. }), "{ev:?}");
        assert_eq!(n, 1, "INSERT: one round trip");
    }
    let small = "SELECT x FROM zz_rtt ORDER BY x";
    let (n, ev) = s.rtt(&wire, small).await;
    let DbEvent::Page { rows, more: false, .. } = ev else { panic!("{ev:?}") };
    assert_eq!(rows.len(), 3);
    assert_eq!(n, 2, "a new SELECT: Parse, then the first page");
    for _ in 0..3 {
        let (n, ev) = s.rtt(&wire, small).await;
        assert!(matches!(ev, DbEvent::Page { more: false, .. }), "{ev:?}");
        assert_eq!(n, 1, "a prepared SELECT: one round trip");
    }
    assert!(!s.settled().await, "nothing stays open after a complete result");
    // A large result: the first page, then one round trip per page.
    let big = "SELECT * FROM analytics.events";
    let (n, ev) = s.rtt(&wire, big).await;
    assert!(matches!(ev, DbEvent::Page { more: true, .. }), "{ev:?}");
    assert_eq!(n, 2);
    let id = s.id;
    for _ in 0..3 {
        let (n, ev) = s.fetch_rtt(&wire, id).await;
        let DbEvent::Page { rows, more: true, .. } = ev else { panic!("{ev:?}") };
        assert_eq!(rows.len(), PAGE);
        assert_eq!(n, 1, "a next page: one round trip");
    }
    assert!(s.open, "the portal's transaction holds it open");
    s.c.session.send(DbCommand::ClosePortal { id });
    assert!(!s.settled().await, "closing the portal ends its transaction");
    let (n, ev) = s.rtt(&wire, big).await;
    assert!(matches!(ev, DbEvent::Page { more: true, .. }), "{ev:?}");
    assert_eq!(n, 1, "prepared: the first page of a large result in one round trip");
    s.c.session.send(DbCommand::ClosePortal { id: s.id });
    // Inside the user's block a statement is prepared again (a stale one would abort the block).
    s.done("BEGIN").await;
    let (n, ev) = s.rtt(&wire, small).await;
    assert!(matches!(ev, DbEvent::Page { more: false, .. }), "{ev:?}");
    assert_eq!(n, 2);
    let (n, _) = s.rtt(&wire, "INSERT INTO zz_rtt VALUES (9)").await;
    assert_eq!(n, 1);
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
}

/// Behind latency, pipelined statements keep every transaction rule: a result that fits in a
/// page leaves nothing open, a larger one holds its portal's transaction until it is closed,
/// the user's block is never ended by reading, and rows of a statement that may write are shown
/// only when its COMMIT succeeded.
#[tokio::test(flavor = "multi_thread")]
async fn pipelined_statements_keep_the_transaction_rules() {
    let Some(url) = pg_url("pipelined_statements_keep_the_transaction_rules") else { return };
    let (mut s, _wire) = wired(&url, ONE_WAY).await;
    s.done("CREATE TEMP TABLE t (x int)").await;
    s.done("CREATE TEMP TABLE parent (id int PRIMARY KEY)").await;
    s.done("CREATE TEMP TABLE child (p int REFERENCES parent DEFERRABLE INITIALLY DEFERRED)").await;
    assert_eq!(s.scalar("SELECT 1").await.as_deref(), Some("1"));
    assert!(!s.settled().await);
    let DbEvent::Page { more: true, .. } = s.run("SELECT * FROM analytics.events").await else { panic!() };
    assert!(s.open);
    s.c.session.send(DbCommand::ClosePortal { id: s.id });
    assert!(!s.settled().await);
    // The user's block: reading keeps it, a large result's portal lives in it, closing that
    // portal keeps the block.
    s.done("BEGIN").await;
    s.done("INSERT INTO t VALUES (1)").await;
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("1"));
    assert!(s.settled().await);
    let DbEvent::Page { more: true, .. } = s.run("SELECT * FROM analytics.events").await else { panic!() };
    s.c.session.send(DbCommand::ClosePortal { id: s.id });
    assert!(s.settled().await, "the block stays open");
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT count(*) FROM t").await.as_deref(), Some("0"), "rolled back");
    // INSERT ... RETURNING whose COMMIT fails (a deferred foreign key): the failure, never the
    // rows first.
    s.id += 1;
    let id = s.id;
    s.c.session.send(DbCommand::Execute {
        max_rows: None,
        id,
        statements: vec!["INSERT INTO child VALUES (1) RETURNING p".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    match s.c.result(id).await {
        DbEvent::Failed { error: DbError::Server(e), .. } => assert!(e.contains("foreign key"), "{e}"),
        ev => panic!("the rows of a failed COMMIT were shown: {ev:?}"),
    }
    assert!(!s.settled().await);
    assert_eq!(s.scalar("SELECT count(*) FROM child").await.as_deref(), Some("0"));
    // Committed rows of INSERT ... RETURNING are shown once the COMMIT succeeded.
    s.done("INSERT INTO parent VALUES (1)").await;
    let DbEvent::Page { rows, .. } = s.run("INSERT INTO child VALUES (1), (1) RETURNING p").await else { panic!() };
    assert_eq!(rows.len(), 2);
    assert_eq!(s.scalar("SELECT count(*) FROM child").await.as_deref(), Some("2"));
    assert!(!s.settled().await);
}

/// Cancelling a first page that is still running (its BEGIN, Bind and Execute went out in one
/// write, and its COMMIT when it is not held) fails it as cancelled and ends the transaction it
/// started; inside the user's block the block stays, aborted, until the user ends it, whatever
/// the paging.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_first_page_ends_its_transaction() {
    let Some(url) = pg_url("cancelling_a_first_page_ends_its_transaction") else { return };
    let (mut s, _wire) = wired(&url, ONE_WAY).await;
    let slow = "SELECT pg_sleep(0.5), x FROM generate_series(1, 20) x";
    // Held, and not held (its COMMIT went out with it too, after the Execute that is cancelled).
    for (round, paging) in
        [PagingMode::Hold, PagingMode::NoHold, PagingMode::Hold, PagingMode::NoHold].into_iter().enumerate()
    {
        s.id += 1;
        let id = s.id;
        s.c.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![slow.into()],
            paging,
            tx: TxRule::Auto,
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        s.c.session.cancel();
        match s.c.result(id).await {
            DbEvent::Failed { cancelled: true, .. } => {}
            ev => panic!("round {round}: {ev:?}"),
        }
        assert!(!s.settled().await, "round {round}: nothing stays open");
        assert_eq!(s.scalar("SELECT 1").await.as_deref(), Some("1"));
    }
    s.done("BEGIN").await;
    assert!(s.settled().await);
    s.id += 1;
    let id = s.id;
    s.c.session.send(DbCommand::Execute {
        max_rows: None,
        id,
        statements: vec![slow.into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    s.c.session.cancel();
    let ev = s.c.result(id).await;
    assert!(matches!(ev, DbEvent::Failed { cancelled: true, .. }), "{ev:?}");
    assert!(s.settled().await, "the user's block stays, aborted");
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
}

/// A failure anywhere in a pipelined request (parsing, binding, executing after some rows)
/// fails the statement, leaves no transaction of its own open, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_in_the_middle_of_a_pipeline() {
    let Some(url) = pg_url("a_failure_in_the_middle_of_a_pipeline") else { return };
    let (mut s, _wire) = wired(&url, ONE_WAY).await;
    for sql in [
        "SELEC 1",
        "SELECT 1/(x - 3) FROM generate_series(1, 5) x",
        // Fails before anything is sent (no value for the parameter).
        "SELECT $1::int",
        "INSERT INTO no_such_table VALUES (1)",
        "SELECT * FROM analytics.events WHERE id = 1/(id - 700)",
    ] {
        for _ in 0..2 {
            let ev = s.run(sql).await;
            assert!(matches!(ev, DbEvent::Failed { cancelled: false, .. }), "{sql}: {ev:?}");
            assert!(!s.settled().await, "{sql}: nothing stays open");
            assert_eq!(s.scalar("SELECT 2").await.as_deref(), Some("2"), "{sql}: the session goes on");
        }
    }
    // Inside the user's block a failure aborts the block, which stays until the user ends it.
    s.done("BEGIN").await;
    s.fails("SELECT 1/(x - 3) FROM generate_series(1, 5) x").await;
    assert!(s.settled().await);
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
}

/// A prepared statement is run again after the table changed: a changed result type makes the
/// server refuse it before it runs, and it is prepared and run once more; renamed columns and
/// another table through `search_path` are described as they are now, never as prepared.
/// Inside the user's block the statement is prepared again, so DDL there never aborts the block.
#[tokio::test(flavor = "multi_thread")]
async fn prepared_statements_follow_the_schema() {
    let Some(url) = pg_url("prepared_statements_follow_the_schema") else { return };
    let (a, b) = (format!("zz_pipe_a_{}", std::process::id()), format!("zz_pipe_b_{}", std::process::id()));
    let _ga = SchemaGuard::new(&url, &a);
    let _gb = SchemaGuard::new(&url, &b);
    let (mut s, _wire) = wired(&url, ONE_WAY).await;
    s.done("CREATE TEMP TABLE zz_s (a int)").await;
    s.done("INSERT INTO zz_s VALUES (1)").await;
    let star = "SELECT * FROM zz_s";
    let columns = |ev: &DbEvent| match ev {
        DbEvent::Page { columns: Some(c), rows, .. } => (
            c.iter().map(|c| (c.name.clone(), c.type_name.clone(), c.origin.clone())).collect::<Vec<_>>(),
            rows.clone(),
        ),
        ev => panic!("{ev:?}"),
    };
    let (c, _) = columns(&s.run(star).await);
    assert_eq!((c[0].0.as_str(), c[0].1.as_str()), ("a", "int4"));
    s.done("ALTER TABLE zz_s ALTER a TYPE text USING a::text || 'x'").await;
    let (c, rows) = columns(&s.run(star).await);
    assert_eq!((c[0].0.as_str(), c[0].1.as_str()), ("a", "text"), "prepared again");
    assert_eq!(rows[0][0].as_deref(), Some("1x"));
    assert!(!s.settled().await);
    s.done("ALTER TABLE zz_s RENAME a TO b").await;
    let (c, _) = columns(&s.run(star).await);
    assert_eq!(c[0].0, "b", "the portal's own description");
    // The same text, another table.
    for (schema, v) in [(&a, "from a"), (&b, "from b")] {
        s.done(&format!("CREATE SCHEMA {schema}")).await;
        s.done(&format!("CREATE TABLE {schema}.t (v text)")).await;
        s.done(&format!("INSERT INTO {schema}.t VALUES ('{v}')")).await;
    }
    s.done(&format!("SET search_path = {a}")).await;
    let (ca, rows) = columns(&s.run("SELECT v FROM t").await);
    assert_eq!(rows[0][0].as_deref(), Some("from a"));
    s.done(&format!("SET search_path = {b}")).await;
    let (cb, rows) = columns(&s.run("SELECT v FROM t").await);
    assert_eq!(rows[0][0].as_deref(), Some("from b"));
    assert!(ca[0].2.is_some() && cb[0].2.is_some() && ca[0].2 != cb[0].2, "{ca:?} {cb:?}");
    s.done("RESET search_path").await;
    // Inside the user's block.
    s.done("BEGIN").await;
    assert!(matches!(s.run(star).await, DbEvent::Page { .. }));
    s.done("ALTER TABLE zz_s ALTER b TYPE int USING length(b)").await;
    let (c, rows) = columns(&s.run(star).await);
    assert_eq!((c[0].1.as_str(), rows[0][0].as_deref()), ("int4", Some("2")));
    assert!(s.settled().await, "the block is not aborted");
    assert_eq!(s.scalar("SELECT 1").await.as_deref(), Some("1"));
    s.done("ROLLBACK").await;
    assert!(!s.settled().await);
}

/// Every run ends with exactly one terminal event, also while another session changes the
/// table's column type over and over: through the latency proxy a
/// type change lands between a statement's Parse and its Bind, also right after it was prepared
/// again. Each run answers with its rows or with `SchemaChanged` within a bounded time, never
/// with nothing (the tab would stay "running" and ignore cancel), and nothing stays open.
#[tokio::test(flavor = "multi_thread")]
async fn every_run_ends_while_the_table_keeps_changing() {
    const RUNS: usize = 60;
    const PER_RUN: Duration = Duration::from_secs(10);
    let Some(url) = pg_url("every_run_ends_while_the_table_keeps_changing") else { return };
    let table = format!("public.it_flip_{}", std::process::id());
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let mut alter = Indicator::open(&url).await;
    alter.done(&format!("CREATE TABLE {table} (a int4)")).await;
    alter.done(&format!("INSERT INTO {table} SELECT generate_series(1, 3)")).await;
    let (mut s, _wire) = wired(&url, Duration::from_millis(50)).await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flips = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (stop2, flips2, table2) = (stop.clone(), flips.clone(), table.clone());
    let flipper = tokio::spawn(async move {
        use std::sync::atomic::Ordering::SeqCst;
        while !stop2.load(SeqCst) {
            let ty = if flips2.fetch_add(1, SeqCst).is_multiple_of(2) { "int8" } else { "int4" };
            alter.done(&format!("ALTER TABLE {table2} ALTER a TYPE {ty}")).await;
        }
    });
    let sql = format!("SELECT a FROM {table}");
    let (mut rows, mut changed) = (0, 0);
    let t0 = Instant::now();
    for i in 0..RUNS {
        s.id += 1;
        let id = s.id;
        // Held and not held in turn (not held, the first page's COMMIT goes out with it).
        let paging = if i % 2 == 0 { PagingMode::Hold } else { PagingMode::NoHold };
        s.c.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.clone()],
            paging,
            tx: TxRule::Auto,
        });
        let ended = tokio::time::timeout(PER_RUN, async {
            loop {
                match s.c.rx.recv().await {
                    Some(DbEvent::TxOpen(open)) => s.open = open,
                    Some(ev @ (DbEvent::Page { .. } | DbEvent::Done { .. } | DbEvent::Failed { .. })) => return ev,
                    Some(_) => {}
                    None => panic!("event channel closed"),
                }
            }
        })
        .await;
        match ended {
            Ok(DbEvent::Page { rows: r, more: false, .. }) => {
                assert_eq!(r.len(), 3, "run {i}");
                rows += 1;
            }
            Ok(DbEvent::Failed { error: DbError::SchemaChanged, cancelled: false, .. }) => changed += 1,
            Ok(ev) => panic!("run {i}: {ev:?}"),
            Err(_) => panic!("run {i}: no terminal event within {PER_RUN:?} (the tab would hang)"),
        }
    }
    let elapsed = t0.elapsed();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    flipper.await.unwrap();
    let flips = flips.load(std::sync::atomic::Ordering::SeqCst);
    let _ = writeln!(
        std::io::stderr(),
        "flip: {RUNS} runs in {elapsed:?}: {rows} with rows, {changed} SchemaChanged, {flips} type changes meanwhile"
    );
    assert_eq!(rows + changed, RUNS);
    assert!(rows > 0, "some runs get their rows");
    assert!(flips > RUNS, "the table kept changing: {flips}");
    assert!(elapsed < Duration::from_secs(90), "{elapsed:?}");
    assert!(!s.settled().await, "nothing stays open");
    assert_eq!(s.scalar("SELECT 1").await.as_deref(), Some("1"), "the session goes on");
}

/// Statements prepared inside the user's block are not kept: a block full of other SELECTs
/// does not evict the statements runs outside it reuse, which still cost one round trip.
#[tokio::test(flavor = "multi_thread")]
async fn a_block_does_not_evict_the_statements_kept_outside_it() {
    let Some(url) = pg_url("a_block_does_not_evict_the_statements_kept_outside_it") else { return };
    let (mut s, wire) = wired(&url, ONE_WAY).await;
    let sql = "SELECT 1 AS kept";
    assert!(matches!(s.run(sql).await, DbEvent::Page { .. }));
    assert_eq!(s.rtt(&wire, sql).await.0, 1);
    s.done("BEGIN").await;
    for i in 0..80 {
        assert!(matches!(s.run(&format!("SELECT {i} AS in_block")).await, DbEvent::Page { .. }));
    }
    s.done("COMMIT").await;
    let (n, ev) = s.rtt(&wire, sql).await;
    assert!(matches!(ev, DbEvent::Page { .. }), "{ev:?}");
    assert_eq!(n, 1, "still prepared from before the block");
}

/// Prepared statements the server dropped: after `DEALLOCATE ALL`, `DISCARD ALL` or `DISCARD
/// PLANS` run in the session, the session forgets its statements and prepares again at once
/// (two round trips, no failed attempt first); after one run behind its back (a `DO` block),
/// the server's `26000` makes it prepare again once. The first run after either works.
#[tokio::test(flavor = "multi_thread")]
async fn statements_the_server_dropped_are_prepared_again() {
    let Some(url) = pg_url("statements_the_server_dropped_are_prepared_again") else { return };
    let (mut s, wire) = wired(&url, ONE_WAY).await;
    let sql = "SELECT 7 AS x";
    let seven = |ev: &DbEvent| matches!(ev, DbEvent::Page { rows, .. } if rows[0][0].as_deref() == Some("7"));
    for reset in ["DEALLOCATE ALL", "DISCARD ALL", "DISCARD PLANS", "DEALLOCATE PREPARE ALL"] {
        assert!(seven(&s.run(sql).await));
        assert_eq!(s.rtt(&wire, sql).await.0, 1, "{reset}: prepared");
        s.done(reset).await;
        let (n, ev) = s.rtt(&wire, sql).await;
        assert!(seven(&ev), "{reset}: {ev:?}");
        assert_eq!(n, 2, "{reset}: prepared again at once");
        assert_eq!(s.rtt(&wire, sql).await.0, 1, "{reset}: and kept");
    }
    s.done("DO $$ BEGIN EXECUTE 'DEALLOCATE ALL'; END $$").await;
    let ev = s.run(sql).await;
    assert!(seven(&ev), "{ev:?}");
    assert_eq!(s.rtt(&wire, sql).await.0, 1, "kept");
    assert!(!s.settled().await);
}

/// DML the lexer expects to return no rows runs in one round trip, also when a rule turns it
/// into a SELECT (the extended protocol returns the command's outcome, never the rule's rows,
/// as before). VACUUM and CREATE INDEX CONCURRENTLY, which refuse to run in a transaction block,
/// run on their own.
#[tokio::test(flavor = "multi_thread")]
async fn statements_expected_without_rows() {
    let Some(url) = pg_url("statements_expected_without_rows") else { return };
    let table = format!("public.it_norows_{}", std::process::id());
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let (mut s, wire) = wired(&url, ONE_WAY).await;
    s.done("CREATE TEMP TABLE zz_r (x int)").await;
    s.done("CREATE RULE zz_r_rows AS ON INSERT TO zz_r DO INSTEAD SELECT n FROM generate_series(1, 600) n").await;
    let (n, ev) = s.rtt(&wire, "INSERT INTO zz_r VALUES (1)").await;
    assert!(matches!(ev, DbEvent::Done { outcome: Outcome::Affected(0), .. }), "{ev:?}");
    assert_eq!(n, 1);
    assert!(!s.settled().await);
    s.done(&format!("CREATE TABLE {table} (x int)")).await;
    s.done(&format!("VACUUM {table}")).await;
    s.done(&format!("CREATE INDEX CONCURRENTLY ON {table} (x)")).await;
    s.done("SET lock_timeout = 0").await;
    assert!(!s.settled().await);
}

// ── read-only policy ──────────────────────────────────────

/// Drops a function (`name(args)`) on a fresh connection when it goes out of scope.
struct FunctionGuard(String, String);

impl Drop for FunctionGuard {
    fn drop(&mut self) {
        let _ = pg_clean::run_fresh(&self.0, &format!("DROP FUNCTION IF EXISTS {}", self.1));
    }
}

/// The text of the first cell of a one-row result.
fn cell(ev: &DbEvent) -> Option<String> {
    match ev {
        DbEvent::Page { rows, .. } => rows.first().and_then(|r| r.first()).cloned().flatten(),
        _ => None,
    }
}

fn read_only_refusal(ev: &DbEvent) -> bool {
    // SQLSTATE 25006 read_only_sql_transaction; the message is the server's own.
    matches!(ev, DbEvent::Failed { error: DbError::Server(m), .. } if m.contains("read-only transaction"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_session_refuses_writes_the_text_does_not_show() {
    let Some(url) = pg_url("a_read_only_session_refuses_writes_the_text_does_not_show") else { return };
    let tag = format!("ro{}", std::process::id());
    let table = format!("public.it_ro_{tag}");
    let func = format!("public.it_ro_write_{tag}");
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let _func = FunctionGuard(url.clone(), format!("{func}()"));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {table} (id serial, x int)")).unwrap();
    // A plain-string body: no dependency on the table, so either can go first.
    let body = format!("INSERT INTO {table} (x) VALUES (1) RETURNING x");
    pg_clean::run_fresh(&url, &format!("CREATE FUNCTION {func}() RETURNS int LANGUAGE sql VOLATILE AS $${body}$$"))
        .unwrap();
    // The DSN asks for the opposite: the policy's option comes after it and wins.
    let sep = if url.contains('?') { '&' } else { '?' };
    let dsn = format!("{url}{sep}options=-c%20default_transaction_read_only%3Doff");
    let mut q = Conn::open_with(&dsn, SessionRole::Query, true).await;
    assert_eq!(cell(&q.run(1, "SHOW default_transaction_read_only").await).as_deref(), Some("on"));
    // Functions called from a SELECT that write: the text is a read, the server refuses.
    let ev = q.run(2, &format!("SELECT {func}()")).await;
    assert!(read_only_refusal(&ev), "{ev:?}");
    let ev = q.run(3, &format!("SELECT nextval('{table}_id_seq')")).await;
    assert!(read_only_refusal(&ev), "{ev:?}");
    let ev = q.run(4, &format!("INSERT INTO {table} (x) VALUES (1)")).await;
    assert!(read_only_refusal(&ev), "{ev:?}");
    // RESET and DISCARD go back to the value the session started with.
    assert!(matches!(q.run(5, "RESET ALL").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(6, "DISCARD ALL").await, DbEvent::Done { .. }));
    assert_eq!(cell(&q.run(7, "SHOW default_transaction_read_only").await).as_deref(), Some("on"));
    // A transaction is read-only too, and so is the metadata session.
    assert!(matches!(q.run(8, "BEGIN").await, DbEvent::Done { .. }));
    assert_eq!(cell(&q.run(9, "SHOW transaction_read_only").await).as_deref(), Some("on"));
    assert!(matches!(q.run(10, "ROLLBACK").await, DbEvent::Done { .. }));
    let _meta = Conn::open_with(&dsn, SessionRole::Meta, true).await;
    // Nothing was written.
    let mut rw = Conn::open(&url, SessionRole::Query).await;
    assert_eq!(cell(&rw.run(1, &format!("SELECT count(*) FROM {table}")).await).as_deref(), Some("0"));
    assert_eq!(
        cell(&rw.run(2, "SHOW default_transaction_read_only").await).as_deref(),
        Some("off"),
        "other sessions keep theirs"
    );
}

// ── read-only per transaction (a known escape) ──────

/// A read-only session makes every transaction it opens `READ ONLY` on the server: what a
/// statement does to the session's default (a function that calls `set_config()`, which the
/// app cannot see) does not make any later transaction writable, implicit or the user's own.
/// Statements that ask for read-write are not even sent.
#[tokio::test(flavor = "multi_thread")]
async fn every_transaction_of_a_read_only_session_is_read_only() {
    let Some(url) = pg_url("every_transaction_of_a_read_only_session_is_read_only") else { return };
    let tag = format!("rt{}", std::process::id());
    let table = format!("public.it_ro_{tag}");
    let write = format!("public.it_ro_write_{tag}");
    let off = format!("public.it_ro_off_{tag}");
    let tx_off = format!("public.it_ro_txoff_{tag}");
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let _fns = [&write, &off, &tx_off].map(|f| FunctionGuard(url.clone(), format!("{f}()")));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {table} (id serial, x int)")).unwrap();
    let body = format!("INSERT INTO {table} (x) VALUES (1) RETURNING x");
    pg_clean::run_fresh(&url, &format!("CREATE FUNCTION {write}() RETURNS int LANGUAGE sql VOLATILE AS $${body}$$"))
        .unwrap();
    for (f, setting) in [(&off, "default_transaction_read_only"), (&tx_off, "transaction_read_only")] {
        let local = setting == "transaction_read_only";
        let body = format!("SELECT set_config('{setting}', 'off', {local})");
        pg_clean::run_fresh(&url, &format!("CREATE FUNCTION {f}() RETURNS text LANGUAGE sql VOLATILE AS $${body}$$"))
            .unwrap();
    }
    let mut q = Conn::open_with(&url, SessionRole::Query, true).await;
    // A known escape, spelled out: the driver does not send it.
    let ev = q.run(1, "SELECT set_config('default_transaction_read_only','off',false)").await;
    assert!(matches!(ev, DbEvent::Failed { error: DbError::ReadWriteRefused, .. }), "{ev:?}");
    for (id, sql) in [
        (2, "SET default_transaction_read_only = off"),
        (3, "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE"),
        (4, "RESET default_transaction_read_only"),
    ] {
        let ev = q.run(id, sql).await;
        assert!(matches!(ev, DbEvent::Failed { error: DbError::ReadWriteRefused, .. }), "{sql}: {ev:?}");
    }
    // The same through a function the text does not show: the default is off now...
    assert!(matches!(q.run(5, &format!("SELECT {off}()")).await, DbEvent::Page { .. }));
    assert_eq!(cell(&q.run(6, "SHOW default_transaction_read_only").await).as_deref(), Some("off"));
    // ...and still every implicit transaction is read-only.
    assert_eq!(cell(&q.run(7, "SELECT current_setting('transaction_read_only')").await).as_deref(), Some("on"));
    for (id, sql) in [
        (8, format!("SELECT {write}()")),
        (9, format!("SELECT nextval('{table}_id_seq')")),
        (10, format!("INSERT INTO {table} (x) VALUES (1)")),
        (11, format!("WITH i AS (INSERT INTO {table} (x) VALUES (1) RETURNING x) SELECT * FROM i")),
        (12, "EXECUTE nothing_prepared".to_string()),
    ] {
        let ev = q.run(id, &sql).await;
        let refused = read_only_refusal(&ev)
            || matches!(&ev, DbEvent::Failed { error: DbError::Server(m), .. } if m.contains("does not exist"));
        assert!(refused, "{sql}: {ev:?}");
    }
    // A new transaction of the user's: read-only too, before and after a query.
    assert!(matches!(q.run(13, "BEGIN").await, DbEvent::Done { .. }));
    assert_eq!(cell(&q.run(14, "SHOW transaction_read_only").await).as_deref(), Some("on"));
    assert!(read_only_refusal(&q.run(15, &format!("INSERT INTO {table} (x) VALUES (1)")).await));
    assert!(matches!(q.run(16, "ROLLBACK").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(17, "BEGIN").await, DbEvent::Done { .. }));
    // Its first statement asks for read-write: not sent (before a query the server would allow it).
    let ev = q.run(18, "SET transaction_read_only = off").await;
    assert!(matches!(ev, DbEvent::Failed { error: DbError::ReadWriteRefused, .. }), "{ev:?}");
    let ev = q.run(19, &format!("SELECT {write}()")).await;
    assert!(read_only_refusal(&ev), "{ev:?}");
    assert!(matches!(q.run(20, "ROLLBACK").await, DbEvent::Done { .. }));
    // A function that turns the transaction read-write: too late, a query already runs.
    assert!(matches!(q.run(21, "BEGIN").await, DbEvent::Done { .. }));
    let ev = q.run(22, &format!("SELECT {tx_off}()")).await;
    assert!(
        matches!(&ev, DbEvent::Failed { error: DbError::Server(m), .. } if m.contains("before any query")),
        "{ev:?}"
    );
    assert!(matches!(q.run(23, "ROLLBACK").await, DbEvent::Done { .. }));
    // EXPLAIN ANALYZE inside the block: read-only before its savepoint.
    assert!(matches!(q.run(24, "BEGIN").await, DbEvent::Done { .. }));
    let ev = q.run(25, &format!("EXPLAIN ANALYZE INSERT INTO {table} (x) VALUES (1)")).await;
    assert!(read_only_refusal(&ev), "{ev:?}");
    assert_eq!(cell(&q.run(26, "SHOW transaction_read_only").await).as_deref(), Some("on"));
    assert!(matches!(q.run(27, "ROLLBACK").await, DbEvent::Done { .. }));
    // Settings and session statements run as before (DISCARD ALL cannot run in a block).
    assert!(matches!(q.run(28, "DISCARD ALL").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(29, "SET work_mem = '8MB'").await, DbEvent::Done { .. }));
    assert_eq!(cell(&q.run(30, "SHOW default_transaction_read_only").await).as_deref(), Some("on"), "DISCARD ALL");
    // Nothing was written.
    let mut rw = Conn::open(&url, SessionRole::Query).await;
    assert_eq!(cell(&rw.run(1, &format!("SELECT count(*) FROM {table}")).await).as_deref(), Some("0"));
    assert_eq!(cell(&rw.run(2, &format!("SELECT last_value FROM {table}_id_seq")).await).as_deref(), Some("1"));
}

/// A TCP proxy in front of the test server that drops the `options` startup parameter, as a
/// connection pooler may. Returns its port.
async fn options_dropping_proxy(host: String, port: u16) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut down, _)) = listener.accept().await {
            let Ok(mut up) = tokio::net::TcpStream::connect((host.as_str(), port)).await else { return };
            tokio::spawn(async move {
                // Untyped messages until the startup message (an SSL request is answered by the
                // server with one byte).
                loop {
                    let mut len = [0u8; 4];
                    if down.read_exact(&mut len).await.is_err() {
                        return;
                    }
                    let n = u32::from_be_bytes(len) as usize;
                    let mut body = vec![0u8; n - 4];
                    if down.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    let code = u32::from_be_bytes(body[..4].try_into().unwrap());
                    if code != 196608 {
                        let _ = up.write_all(&[&len[..], &body[..]].concat()).await;
                        let mut answer = [0u8; 1];
                        if up.read_exact(&mut answer).await.is_err() || down.write_all(&answer).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    let mut fields: Vec<&[u8]> = body[4..].split(|b| *b == 0).collect();
                    fields.retain(|f| !f.is_empty());
                    let mut out = body[..4].to_vec();
                    for pair in fields.chunks(2) {
                        if pair[0] != b"options" {
                            for f in pair {
                                out.extend_from_slice(f);
                                out.push(0);
                            }
                        }
                    }
                    out.push(0);
                    let mut msg = ((out.len() + 4) as u32).to_be_bytes().to_vec();
                    msg.extend_from_slice(&out);
                    if up.write_all(&msg).await.is_err() {
                        return;
                    }
                    break;
                }
                let _ = tokio::io::copy_bidirectional(&mut down, &mut up).await;
            });
        }
    });
    local
}

/// A pooler that drops the read-only startup option: the session opens (the UI is told), and
/// every transaction is still read-only.
#[tokio::test(flavor = "multi_thread")]
async fn a_pooler_that_drops_the_startup_option_still_gets_read_only_transactions() {
    let Some(url) = pg_url("a_pooler_that_drops_the_startup_option_still_gets_read_only_transactions") else {
        return;
    };
    let tag = format!("rp{}", std::process::id());
    let table = format!("public.it_ro_{tag}");
    let write = format!("public.it_ro_write_{tag}");
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let _fn = FunctionGuard(url.clone(), format!("{write}()"));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {table} (id serial, x int)")).unwrap();
    let body = format!("INSERT INTO {table} (x) VALUES (1) RETURNING x");
    pg_clean::run_fresh(&url, &format!("CREATE FUNCTION {write}() RETURNS int LANGUAGE sql VOLATILE AS $${body}$$"))
        .unwrap();
    let d = datarig_core::profile::dsn::parse(&url).expect("a postgres:// URL");
    let port = options_dropping_proxy(d.host.clone(), d.port.unwrap_or(5432)).await;
    let cfg = ConnectionConfig {
        name: "it-pooler".into(),
        host: "127.0.0.1".into(),
        port,
        user: d.user.clone(),
        password: d.password.clone().unwrap_or_default(),
        database: d.database.clone(),
        sslmode: "disable".into(),
        ..ConnectionConfig::test_db()
    };
    let connect = |role: SessionRole, read_only: bool| {
        let (tx, rx) = unbounded_channel();
        Conn { session: PgDriver.connect(&cfg, role, opts(role).read_only(read_only), tx), rx }
    };
    for role in [SessionRole::Meta, SessionRole::Query] {
        let mut c = connect(role, true);
        c.wait(|e| matches!(e, DbEvent::Connected), 10).await;
        c.wait(|e| matches!(e, DbEvent::ReadOnlyPerTransaction), 5).await;
    }
    let mut q = connect(SessionRole::Query, true);
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    assert_eq!(cell(&q.run(1, "SHOW default_transaction_read_only").await).as_deref(), Some("off"), "dropped");
    assert!(read_only_refusal(&q.run(2, &format!("SELECT {write}()")).await));
    assert!(read_only_refusal(&q.run(3, &format!("INSERT INTO {table} (x) VALUES (1)")).await));
    assert!(matches!(q.run(4, "BEGIN").await, DbEvent::Done { .. }));
    assert!(read_only_refusal(&q.run(5, &format!("UPDATE {table} SET x = 2")).await));
    assert!(matches!(q.run(6, "ROLLBACK").await, DbEvent::Done { .. }));
    // A profile that is not read-only is told nothing.
    let mut rw = connect(SessionRole::Query, false);
    rw.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    assert!(matches!(rw.run(1, "SELECT 1").await, DbEvent::Page { .. }));
    while let Ok(ev) = rw.rx.try_recv() {
        assert!(!matches!(ev, DbEvent::ReadOnlyPerTransaction));
    }
    let mut check = Conn::open(&url, SessionRole::Query).await;
    assert_eq!(cell(&check.run(1, &format!("SELECT count(*) FROM {table}")).await).as_deref(), Some("0"));
}

/// Making each transaction read-only costs no round trip: `BEGIN READ ONLY` goes out with the
/// first page, `SET TRANSACTION READ ONLY` with the first statement of the user's block.
#[tokio::test(flavor = "multi_thread")]
async fn read_only_transactions_cost_no_round_trips() {
    let Some(url) = pg_url("read_only_transactions_cost_no_round_trips") else { return };
    let small = "SELECT id FROM analytics.events WHERE id <= 5";
    let mut counts = Vec::new();
    for read_only in [false, true] {
        let (mut s, wire) = wired_with(&url, ONE_WAY, read_only).await;
        let mut n = Vec::new();
        for sql in [small, small, "SET work_mem = '8MB'", "SHOW work_mem", "BEGIN", small, small, "COMMIT"] {
            let (rtt, ev) = s.rtt(&wire, sql).await;
            assert!(matches!(ev, DbEvent::Page { .. } | DbEvent::Done { .. }), "{sql}: {ev:?}");
            n.push(rtt);
        }
        let (rtt, ev) = s.rtt(&wire, "SELECT * FROM analytics.events").await;
        assert!(matches!(ev, DbEvent::Page { more: true, .. }), "{ev:?}");
        n.push(rtt);
        s.c.session.send(DbCommand::ClosePortal { id: s.id });
        assert!(!s.settled().await);
        counts.push(n);
    }
    let _ = writeln!(std::io::stderr(), "rtt read-write {:?}, read-only {:?}", counts[0], counts[1]);
    assert_eq!(counts[0], counts[1]);
}

/// Built-ins a minor release added (PostgreSQL 17.12): a server of an earlier minor release of
/// the same major lacks them, so the lists of the server's built-ins are compared without them
/// there.
const MINOR_RELEASE_BUILTINS: &[&str] = &["binary_upgrade_set_next_attribute_versions"];

/// `names` (one per line) less the [`MINOR_RELEASE_BUILTINS`] the server does not have.
async fn on_this_server(c: &mut Conn, names: &str) -> String {
    let list: Vec<String> = MINOR_RELEASE_BUILTINS.iter().map(|n| format!("'{n}'")).collect();
    let sql = format!(
        "SELECT string_agg(n, ',') FROM unnest(ARRAY[{}]::text[]) n WHERE NOT EXISTS (SELECT 1 FROM pg_proc \
         WHERE pronamespace = 'pg_catalog'::regnamespace AND oid < 10000 AND proname = n)",
        list.join(", ")
    );
    let DbEvent::Page { rows, .. } = c.run(9, &sql).await else { panic!("{sql}") };
    let lacking = rows[0][0].clone().unwrap_or_default();
    let lacking: Vec<&str> = lacking.split(',').collect();
    names.lines().filter(|n| !lacking.contains(n)).collect::<Vec<_>>().join("\n")
}

/// The server's major version (`server_version_num / 10000`).
async fn server_major(c: &mut Conn) -> u32 {
    let sql = "SELECT current_setting('server_version_num')::int / 10000";
    let DbEvent::Page { rows, .. } = c.run(8, sql).await else { panic!("{sql}") };
    rows[0][0].as_deref().and_then(|v| v.parse().ok()).expect("a version")
}

/// The PostgreSQL 17 built-ins PostgreSQL 18 no longer has (`pg_timezone_abbrevs` became
/// `pg_timezone_abbrevs_zone` and `pg_timezone_abbrevs_abbrevs`). The classifier keeps them as
/// built-ins on every server.
const LACKING_IN_18: &[&str] = &["pg_timezone_abbrevs"];

/// The built-in functions of the server's major version as the classifier knows them:
/// PostgreSQL 17's (`risk::BUILTINS`), and from 18 on those 18 adds
/// (`risk::allow::BUILTINS_18`) less those it no longer has ([`LACKING_IN_18`]), one per line
/// in byte order.
fn builtins_of(major: u32) -> String {
    use datarig_core::sql::risk::BUILTINS;
    use datarig_core::sql::risk::allow::BUILTINS_18;
    let mut names: Vec<&str> = BUILTINS.lines().collect();
    if major >= 18 {
        names.retain(|n| !LACKING_IN_18.contains(n));
        names.extend(BUILTINS_18.lines());
        names.sort_unstable();
    }
    names.join("\n")
}

/// The classifier's list of built-in functions (`risk::BUILTINS`, which a call may name
/// without making a tab's prepared statements unknown, and from PostgreSQL 18 on
/// `risk::allow::BUILTINS_18`, which a read-only policy lets run called in `pg_catalog`) is exactly the
/// server's: every function of `pg_catalog` that initdb creates, less the ones that run SQL or
/// code they are given (`risk::RUNS_CODE`). Each name of `RUNS_CODE`, `SERVER_FILES` and
/// `SERVER_ACTIONS` is one of the server's built-ins (those PostgreSQL 18 adds from 18 on).
#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_functions_are_the_servers() {
    use datarig_core::sql::risk::allow::builtin_18;
    use datarig_core::sql::risk::{RUNS_CODE, SERVER_ACTIONS, SERVER_FILES};
    let Some(url) = pg_url("the_builtin_functions_are_the_servers") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let major = server_major(&mut c).await;
    let list = |names: &[&str]| names.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
    let catalog = "FROM pg_proc WHERE pronamespace = 'pg_catalog'::regnamespace AND oid < 10000";
    let sql = format!(
        "SELECT string_agg(DISTINCT proname::text COLLATE \"C\", E'\\n' ORDER BY proname::text COLLATE \"C\") \
         {catalog} AND proname NOT IN ({})",
        list(RUNS_CODE)
    );
    let DbEvent::Page { rows, .. } = c.run(1, &sql).await else { panic!("{sql}") };
    assert_eq!(rows[0][0].as_deref(), Some(on_this_server(&mut c, &builtins_of(major)).await.as_str()));
    for (what, names) in [("RUNS_CODE", RUNS_CODE), ("SERVER_FILES", SERVER_FILES), ("SERVER_ACTIONS", SERVER_ACTIONS)]
    {
        let names: Vec<&str> = names.iter().copied().filter(|n| major >= 18 || !builtin_18(n)).collect();
        let names = names.as_slice();
        let sql = format!(
            "SELECT string_agg(n, ',' ORDER BY n) FROM unnest(ARRAY[{}]::text[]) n \
             WHERE NOT EXISTS (SELECT {catalog} AND proname = n)",
            list(names)
        );
        let DbEvent::Page { rows, .. } = c.run(2, &sql).await else { panic!("{sql}") };
        assert_eq!(rows[0][0], None, "{what} names functions the server does not have");
    }
}

/// The built-in types a call may name as a cast of a string constant
/// (`risk::BUILTIN_TYPES`) are exactly the server's base, range and multirange types of
/// `pg_catalog` that initdb creates.
#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_types_are_the_servers() {
    use datarig_core::sql::risk::BUILTIN_TYPES;
    let Some(url) = pg_url("the_builtin_types_are_the_servers") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let sql = "SELECT string_agg(typname::text COLLATE \"C\", E'\\n' ORDER BY typname::text COLLATE \"C\") \
               FROM pg_type WHERE typnamespace = 'pg_catalog'::regnamespace AND oid < 10000 \
               AND typtype IN ('b', 'r', 'm', 'e', 'd') AND typname NOT LIKE '\\_%'";
    let DbEvent::Page { rows, .. } = c.run(1, sql).await else { panic!("{sql}") };
    assert_eq!(rows[0][0].as_deref(), Some(BUILTIN_TYPES.trim_end()));
}

/// The volatile built-ins PostgreSQL 18 adds (`provolatile = 'v'`), in byte order. None is a
/// built-in to the classifier, which knows PostgreSQL 17's (each is in `allow::BUILTINS_18`),
/// so none is run again or counted on the user's behalf either.
const VOLATILE_18: &[&str] = &[
    "pg_clear_attribute_stats",
    "pg_clear_relation_stats",
    "pg_get_aios",
    "pg_get_loaded_modules",
    "pg_get_sequence_data",
    "pg_get_shmem_allocations_numa",
    "pg_ls_summariesdir",
    "pg_restore_attribute_stats",
    "pg_restore_relation_stats",
    "pg_stat_get_backend_io",
    "pg_stat_get_backend_wal",
    "pg_stat_reset_backend_stats",
    "uuidv4",
    "uuidv7",
];

/// The allowlist's volatile built-ins (`risk::repeat::VOLATILE`, PostgreSQL 17's, which the app
/// never runs again or counts on the user's behalf) are exactly the server's: every function of
/// `pg_catalog` that initdb creates with `provolatile = 'v'`; on PostgreSQL 18 with the ones it
/// adds ([`VOLATILE_18`]), which the classifier does not take for built-ins.
#[tokio::test(flavor = "multi_thread")]
async fn the_volatile_builtins_are_the_servers() {
    use datarig_core::sql::risk::allow::builtin_18;
    use datarig_core::sql::risk::repeat::VOLATILE;
    let Some(url) = pg_url("the_volatile_builtins_are_the_servers") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let sql = "SELECT string_agg(DISTINCT proname::text COLLATE \"C\", E'\\n' ORDER BY proname::text COLLATE \"C\") \
               FROM pg_proc WHERE pronamespace = 'pg_catalog'::regnamespace AND oid < 10000 AND provolatile = 'v'";
    let DbEvent::Page { rows, .. } = c.run(1, sql).await else { panic!("{sql}") };
    let mut want: Vec<String> = on_this_server(&mut c, VOLATILE).await.lines().map(str::to_string).collect();
    if server_major(&mut c).await >= 18 {
        want.extend(VOLATILE_18.iter().map(|n| n.to_string()));
        want.sort();
    }
    assert_eq!(rows[0][0].as_deref(), Some(want.join("\n").as_str()));
    for name in VOLATILE_18 {
        assert!(builtin_18(name) && !VOLATILE.lines().any(|v| v == *name), "{name}: a PostgreSQL 18 built-in only");
    }
}

/// An audit, pinned: every volatile built-in (a function with side effects is
/// volatile) is either classified (`risk::RUNS_CODE`, `SERVER_FILES`, `SERVER_ACTIONS`) or one
/// of these, read one by one and found harmless for the classifier. A PostgreSQL that adds a
/// volatile built-in fails here until it is read too.
#[tokio::test(flavor = "multi_thread")]
async fn every_volatile_builtin_was_read() {
    use datarig_core::sql::risk::{RUNS_CODE, SERVER_ACTIONS, SERVER_FILES};
    const HARMLESS: &[&str] = &[
        // Access method and tablesample handlers, validators: they take `internal` or check.
        "amvalidate",
        "bernoulli",
        "brinhandler",
        "bthandler",
        "ginhandler",
        "gisthandler",
        "hashhandler",
        "heap_tableam_handler",
        "spghandler",
        "system",
        // Fail outside initdb, pg_upgrade and extension scripts.
        "binary_upgrade_add_sub_rel_state",
        "binary_upgrade_create_empty_extension",
        "binary_upgrade_logical_slot_has_caught_up",
        "binary_upgrade_replorigin_advance",
        "binary_upgrade_set_missing_value",
        "binary_upgrade_set_next_array_pg_type_oid",
        "binary_upgrade_set_next_attribute_versions",
        "binary_upgrade_set_next_heap_pg_class_oid",
        "binary_upgrade_set_next_heap_relfilenode",
        "binary_upgrade_set_next_index_pg_class_oid",
        "binary_upgrade_set_next_index_relfilenode",
        "binary_upgrade_set_next_multirange_array_pg_type_oid",
        "binary_upgrade_set_next_multirange_pg_type_oid",
        "binary_upgrade_set_next_pg_authid_oid",
        "binary_upgrade_set_next_pg_enum_oid",
        "binary_upgrade_set_next_pg_tablespace_oid",
        "binary_upgrade_set_next_pg_type_oid",
        "binary_upgrade_set_next_toast_pg_class_oid",
        "binary_upgrade_set_next_toast_relfilenode",
        "binary_upgrade_set_record_init_privs",
        "pg_extension_config_dump",
        "pg_stop_making_pinned_objects",
        // Values, clocks and random numbers; the session's own state.
        "array_sample",
        "array_shuffle",
        "clock_timestamp",
        "current_query",
        "gen_random_uuid",
        // PostgreSQL 18.
        "uuidv4",
        "uuidv7",
        "pg_nextoid",
        "pg_sleep",
        "pg_sleep_for",
        "pg_sleep_until",
        "pg_stat_clear_snapshot",
        "pg_stat_force_next_flush",
        "random",
        "random_normal",
        "set_config",
        "setseed",
        "timeofday",
        // Sequences: `nextval` and `setval` are refused by a read-only transaction.
        "currval",
        "lastval",
        "nextval",
        "pg_sequence_last_value",
        "setval",
        // Large objects: the writes are refused by a read-only transaction.
        "lo_close",
        "lo_creat",
        "lo_create",
        "lo_from_bytea",
        "lo_get",
        "lo_lseek",
        "lo_lseek64",
        "lo_open",
        "lo_put",
        "lo_tell",
        "lo_tell64",
        "lo_truncate",
        "lo_truncate64",
        "lo_unlink",
        "loread",
        "lowrite",
        // Locks the session holds, a notification, a snapshot for other sessions to import.
        "pg_advisory_lock",
        "pg_advisory_lock_shared",
        "pg_advisory_unlock",
        "pg_advisory_unlock_all",
        "pg_advisory_unlock_shared",
        "pg_advisory_xact_lock",
        "pg_advisory_xact_lock_shared",
        "pg_try_advisory_lock",
        "pg_try_advisory_lock_shared",
        "pg_try_advisory_xact_lock",
        "pg_try_advisory_xact_lock_shared",
        "pg_notify",
        "pg_export_snapshot",
        // Read the server's state, or one fixed file of it.
        "currtid2",
        "pg_available_wal_summaries",
        "pg_blocking_pids",
        "pg_collation_actual_version",
        "pg_control_checkpoint",
        "pg_control_init",
        "pg_control_recovery",
        "pg_control_system",
        "pg_current_logfile",
        "pg_current_wal_flush_lsn",
        "pg_current_wal_insert_lsn",
        "pg_current_wal_lsn",
        "pg_database_collation_actual_version",
        "pg_database_size",
        "pg_get_backend_memory_contexts",
        // PostgreSQL 18.
        "pg_get_aios",
        "pg_get_loaded_modules",
        "pg_get_sequence_data",
        "pg_get_shmem_allocations_numa",
        "pg_get_multixact_members",
        "pg_get_shmem_allocations",
        "pg_get_wait_events",
        "pg_get_wal_replay_pause_state",
        "pg_get_wal_resource_managers",
        "pg_get_wal_summarizer_state",
        "pg_hba_file_rules",
        "pg_ident_file_mappings",
        "pg_indexes_size",
        "pg_is_in_recovery",
        "pg_is_wal_replay_paused",
        "pg_isolation_test_session_is_blocked",
        "pg_jit_available",
        "pg_last_committed_xact",
        "pg_last_wal_receive_lsn",
        "pg_last_wal_replay_lsn",
        "pg_last_xact_replay_timestamp",
        "pg_lock_status",
        "pg_logical_slot_peek_binary_changes",
        "pg_logical_slot_peek_changes",
        "pg_notification_queue_usage",
        "pg_partition_ancestors",
        "pg_partition_tree",
        "pg_prepared_xact",
        "pg_relation_size",
        "pg_replication_origin_progress",
        "pg_replication_origin_session_is_setup",
        "pg_replication_origin_session_progress",
        "pg_safe_snapshot_blocking_pids",
        "pg_show_all_file_settings",
        "pg_show_replication_origin_status",
        "pg_table_size",
        "pg_tablespace_size",
        "pg_total_relation_size",
        "pg_wal_summary_contents",
        "pg_xact_commit_timestamp",
        "pg_xact_commit_timestamp_origin",
        "pg_xact_status",
        "txid_status",
    ];
    let Some(url) = pg_url("every_volatile_builtin_was_read") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let read: Vec<String> =
        [RUNS_CODE, SERVER_FILES, SERVER_ACTIONS, HARMLESS].concat().iter().map(|n| format!("'{n}'")).collect();
    // Trigger functions only run as triggers; the statistics getters only read.
    let sql = format!(
        "SELECT string_agg(DISTINCT proname::text, ',' ORDER BY proname::text) FROM pg_proc \
         WHERE pronamespace = 'pg_catalog'::regnamespace AND oid < 10000 AND provolatile = 'v' \
         AND prorettype <> 'trigger'::regtype AND proname !~ '^pg_stat_(get|have)_' \
         AND proname NOT IN ({})",
        read.join(", ")
    );
    let DbEvent::Page { rows, .. } = c.run(1, &sql).await else { panic!("{sql}") };
    assert_eq!(rows[0][0], None, "volatile built-ins nobody read");
}

// ── the user's block, counts and resumed results ─────────────────────────

impl Conn {
    /// Every event that arrives within `ms` milliseconds of quiet.
    async fn drain(&mut self, ms: u64) -> Vec<DbEvent> {
        let mut out = Vec::new();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(ms), self.rx.recv()).await {
            out.push(ev);
        }
        out
    }

    /// Send `Count` for result `id` and wait for its answer (and nothing but one).
    async fn count(&mut self, id: u64, sql: &str) -> Result<u64, DbError> {
        self.count_in(id, sql).await.0
    }

    /// [`Conn::count`], with whether it counted in a transaction with one snapshot.
    async fn count_in(&mut self, id: u64, sql: &str) -> (Result<u64, DbError>, bool) {
        self.session.send(DbCommand::Count { id, sql: sql.to_string(), limit: None });
        let DbEvent::Counted { id: got, result, snapshot } =
            self.wait(|e| matches!(e, DbEvent::Counted { .. }), 30).await
        else {
            unreachable!()
        };
        assert_eq!(got, id);
        let more = self.drain(150).await;
        assert!(!more.iter().any(|e| matches!(e, DbEvent::Counted { .. })), "one answer per count: {more:?}");
        (result, snapshot)
    }
}

fn count_of(sql: &str) -> String {
    datarig_core::sql::risk::repeat::count_query(sql).expect("on the allowlist")
}

/// `Block` reports the user's own block only: a portal's transaction of its own is `TxOpen`
/// alone, `BEGIN` and `COMMIT`/`ROLLBACK` move `Block`, and it comes before the `TxOpen` of the
/// same change.
#[tokio::test(flavor = "multi_thread")]
async fn block_reports_the_users_transaction_only() {
    let Some(url) = pg_url("block_reports_the_users_transaction_only") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec!["SELECT g FROM generate_series(1, 2000) g".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = c.result(1).await else { panic!("a page with more") };
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Block(_))), "{events:?}");
    c.session.send(DbCommand::ClosePortal { id: 1 });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;

    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec!["BEGIN".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let mut seen = Vec::new();
    while seen.len() < 3 {
        let ev = c.wait(|e| matches!(e, DbEvent::Block(_) | DbEvent::TxOpen(_) | DbEvent::Done { .. }), 10).await;
        seen.push(ev);
    }
    let block = seen.iter().position(|e| matches!(e, DbEvent::Block(true))).expect("Block(true)");
    let open = seen.iter().position(|e| matches!(e, DbEvent::TxOpen(true))).expect("TxOpen(true)");
    assert!(block < open, "{seen:?}");
    // A failure in the block keeps it open (aborted); ROLLBACK ends it.
    let _ = c.run(3, "SELECT 1/0").await;
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Block(false))), "{events:?}");
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 4,
        statements: vec!["ROLLBACK".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    c.wait(|e| matches!(e, DbEvent::Block(false)), 10).await;
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
}

/// A count while a result pages runs in the portal's transaction under a savepoint: it
/// answers once, and the portal pages on from where it was, also after a count that failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_count_while_paging_keeps_the_portal() {
    let Some(url) = pg_url("a_count_while_paging_keeps_the_portal") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let sql = "SELECT g FROM generate_series(1, 2345) g ORDER BY g";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![sql.into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { rows, more: true, .. } = c.result(1).await else { panic!("a page with more") };
    assert_eq!(rows.last().unwrap()[0].as_deref(), Some("500"));
    assert_eq!(c.count(1, &count_of(sql)).await, Ok(2345));
    // A count that fails (division by zero on its way) is rolled back to its savepoint.
    let failing = count_of("SELECT g FROM generate_series(1, 10) g WHERE 1 / (g - 7) > 0");
    assert!(matches!(c.count(1, &failing).await, Err(DbError::Server(_))));
    c.session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { columns: None, rows, more: true, .. } = c.result(1).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"));
    // Text off the allowlist is never sent.
    assert_eq!(c.count(1, "SELECT nextval('zz_none')").await, Err(DbError::NotSupported));
    assert_eq!(c.count(1, "SELECT 1; DROP TABLE zz_none").await, Err(DbError::NotSupported));
    c.session.send(DbCommand::ClosePortal { id: 1 });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
}

/// Inside the user's block a count never aborts the block nor loses its changes; without a
/// portal it runs on its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_count_in_the_users_block_keeps_the_block() {
    let Some(url) = pg_url("a_count_in_the_users_block_keeps_the_block") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let _ = c.run(1, "CREATE TEMP TABLE zz_count (x int)").await;
    let _ = c.run(2, "BEGIN").await;
    let _ = c.run(3, "INSERT INTO zz_count SELECT g FROM generate_series(1, 3) g").await;
    assert_eq!(c.count(3, &count_of("SELECT * FROM zz_count")).await, Ok(3));
    let failing = count_of("SELECT x FROM zz_count WHERE 1 / (x - 2) > 0");
    assert!(matches!(c.count(3, &failing).await, Err(DbError::Server(_))));
    // Not aborted: the block still sees its own insert.
    let DbEvent::Page { rows, .. } = c.run(4, "SELECT count(*) FROM zz_count").await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("3"));
    let _ = c.run(5, "ROLLBACK").await;
    // Outside any transaction.
    assert_eq!(c.count(5, &count_of("SELECT * FROM zz_count")).await, Ok(0));
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::TxOpen(true))), "{events:?}");
}

impl Conn {
    /// Send `CheckRepeat` and wait for its answer (and nothing but one).
    async fn check_repeat(&mut self, id: u64, sql: &str) -> Result<(), DbError> {
        self.session.send(DbCommand::CheckRepeat { id, sql: sql.to_string() });
        let DbEvent::RepeatChecked { id: got, result } =
            self.wait(|e| matches!(e, DbEvent::RepeatChecked { .. }), 30).await
        else {
            unreachable!()
        };
        assert_eq!(got, id);
        let more = self.drain(150).await;
        assert!(!more.iter().any(|e| matches!(e, DbEvent::RepeatChecked { .. })), "one answer: {more:?}");
        result
    }
}

/// The allowlist's question alone: a view is refused by the server's half and text off the
/// allowlist is never sent, outside a transaction, inside the user's block (which it leaves
/// as it was, not aborted) and while a portal pages (which pages on).
#[tokio::test(flavor = "multi_thread")]
async fn the_allowlist_question_alone_changes_nothing() {
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let Some(url) = pg_url("the_allowlist_question_alone_changes_nothing") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let _ = c.run(1, "CREATE TEMP TABLE zz_check (x int)").await;
    let _ = c.run(2, "CREATE TEMP VIEW zz_check_v AS SELECT x FROM zz_check").await;
    let view = |r: Result<(), DbError>| matches!(r, Err(DbError::NotRepeatable(NotRepeatable::NotATable(_))));
    assert_eq!(c.check_repeat(10, "SELECT * FROM zz_check").await, Ok(()));
    assert!(view(c.check_repeat(11, "SELECT * FROM zz_check_v").await));
    assert!(matches!(c.check_repeat(12, "DELETE FROM zz_check").await, Err(DbError::NotRepeatable(_))));
    // Inside the user's block: its changes stay, and it is not aborted.
    let _ = c.run(3, "BEGIN").await;
    let _ = c.run(4, "INSERT INTO zz_check VALUES (1), (2)").await;
    assert_eq!(c.check_repeat(13, "SELECT * FROM zz_check").await, Ok(()));
    assert!(view(c.check_repeat(14, "SELECT * FROM zz_check_v").await));
    let DbEvent::Page { rows, .. } = c.run(5, "SELECT count(*) FROM zz_check").await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("2"));
    // And no savepoint of the question is left in it (looking for one aborts the block).
    let sp = datarig_driver_postgres::count_savepoint();
    let DbEvent::Failed { error: DbError::Server(e), .. } = c.run(16, &format!("RELEASE SAVEPOINT {sp}")).await else {
        panic!("{sp} is left")
    };
    assert!(e.contains(sp), "{e}");
    let _ = c.run(6, "ROLLBACK").await;
    // While a portal pages.
    let sql = "SELECT g FROM generate_series(1, 2345) g ORDER BY g";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 7,
        statements: vec![sql.into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = c.result(7).await else { panic!("a page with more") };
    assert!(view(c.check_repeat(15, "SELECT * FROM zz_check_v").await));
    c.session.send(DbCommand::FetchMore { id: 7 });
    let DbEvent::Page { columns: None, rows, more: true, .. } = c.result(7).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"));
    c.session.send(DbCommand::ClosePortal { id: 7 });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
}

/// The driver's own savepoint never meets one of the user's, whatever its name: inside an
/// aborted block the allowlist's question is not asked (a refusal, so the app asks the user),
/// and a count there leaves the user's `datarig_count` savepoint (and the block) as they were.
#[tokio::test(flavor = "multi_thread")]
async fn the_users_own_savepoints_are_never_the_drivers() {
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let Some(url) = pg_url("the_users_own_savepoints_are_never_the_drivers") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let _ = c.run(1, "CREATE TEMP TABLE zz_sp (x int)").await;
    let _ = c.run(2, "BEGIN").await;
    let _ = c.run(3, "INSERT INTO zz_sp VALUES (1)").await;
    let _ = c.run(4, "SAVEPOINT datarig_count").await;
    let _ = c.run(5, "INSERT INTO zz_sp VALUES (2)").await;
    let _ = c.run(6, "SELECT 1/0").await;
    // Aborted: refused without asking the server.
    assert_eq!(c.check_repeat(10, "SELECT * FROM zz_sp").await, Err(DbError::NotRepeatable(NotRepeatable::Unreadable)));
    assert!(c.count(11, &count_of("SELECT * FROM zz_sp")).await.is_err());
    // Still aborted, and the user's savepoint is still there to go back to.
    let DbEvent::Failed { .. } = c.run(7, "SELECT 1").await else { panic!("the block stays aborted") };
    let DbEvent::Done { .. } = c.run(8, "ROLLBACK TO SAVEPOINT datarig_count").await else {
        panic!("the user's savepoint is there")
    };
    let DbEvent::Page { rows, .. } = c.run(9, "SELECT count(*) FROM zz_sp").await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("1"));
    // In a healthy block a count and the question leave the user's savepoint too.
    assert_eq!(c.count(12, &count_of("SELECT * FROM zz_sp")).await, Ok(1));
    assert_eq!(c.check_repeat(13, "SELECT * FROM zz_sp").await, Ok(()));
    let DbEvent::Done { .. } = c.run(14, "RELEASE SAVEPOINT datarig_count").await else {
        panic!("the user's savepoint is still there")
    };
    let _ = c.run(15, "ROLLBACK").await;
}

/// On a read-only session a count runs in a read-only transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_count_on_a_read_only_session_is_read_only() {
    let Some(url) = pg_url("a_count_on_a_read_only_session_is_read_only") else { return };
    let mut c = Conn::open_with(&url, SessionRole::Query, true).await;
    let sql = "SELECT current_setting('transaction_read_only') AS ro FROM generate_series(1, 3) WHERE \
               current_setting('transaction_read_only') = 'on'";
    assert_eq!(c.count(1, &count_of(sql)).await, Ok(3));
}

/// `Resume` runs the statement again, drops `skip` rows (over several chunks too) and answers
/// like a run: the next page with its columns, `more` while rows follow; an empty last page
/// when the result now ends within the skipped rows.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_result_starts_after_the_skipped_rows() {
    let Some(url) = pg_url("a_resumed_result_starts_after_the_skipped_rows") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let sql = "SELECT g FROM generate_series(1, 25000) g ORDER BY g";
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 1,
        sql: sql.into(),
        skip: 12_000,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { columns: Some(cols), rows, more: true, .. } = c.result(1).await else { panic!("a page") };
    assert_eq!(cols[0].name, "g");
    assert_eq!(rows.len(), PAGE);
    assert_eq!(rows[0][0].as_deref(), Some("12001"));
    c.session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, .. } = c.result(1).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("12501"));
    c.session.send(DbCommand::ClosePortal { id: 1 });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
    // Past a chunk and just short of one: the page is topped up to its size.
    for (id, skip) in [(4, 9_800), (5, 10_000), (6, 1)] {
        c.session.send(DbCommand::Resume { max_rows: None, id, sql: sql.into(), skip, paging: PagingMode::Hold });
        let DbEvent::Page { rows, more: true, .. } = c.result(id).await else { panic!("{skip}") };
        assert_eq!(rows.len(), PAGE, "{skip}");
        assert_eq!(rows[0][0].as_deref(), Some((skip + 1).to_string().as_str()), "{skip}");
        assert_eq!(rows[PAGE - 1][0].as_deref(), Some((skip + PAGE as u64).to_string().as_str()), "{skip}");
        c.session.send(DbCommand::FetchMore { id });
        let DbEvent::Page { rows, .. } = c.result(id).await else { panic!("{skip}") };
        assert_eq!(rows[0][0].as_deref(), Some((skip + PAGE as u64 + 1).to_string().as_str()), "{skip}");
        c.session.send(DbCommand::ClosePortal { id });
        c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
    }
    // The last rows: a short last page without more.
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 7,
        sql: sql.into(),
        skip: 24_900,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { rows, more: false, .. } = c.result(7).await else { panic!("the last page") };
    assert_eq!(rows.len(), 100);
    for (id, skip) in [(2, 25_000), (3, 30_000)] {
        c.session.send(DbCommand::Resume { max_rows: None, id, sql: sql.into(), skip, paging: PagingMode::Hold });
        let DbEvent::Page { columns: Some(_), rows, more: false, .. } = c.result(id).await else { panic!("{skip}") };
        assert!(rows.is_empty(), "{skip}");
    }
    // Every command ended once: nothing is left open.
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Page { .. } | DbEvent::Failed { .. })), "{events:?}");
}

/// A resumed result on a read-only session is read in a read-only transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_result_is_read_only_on_a_read_only_session() {
    let Some(url) = pg_url("a_resumed_result_is_read_only_on_a_read_only_session") else { return };
    let mut c = Conn::open_with(&url, SessionRole::Query, true).await;
    let sql = "SELECT current_setting('transaction_read_only') FROM generate_series(1, 700)";
    c.session.send(DbCommand::Resume { max_rows: None, id: 1, sql: sql.into(), skip: 1, paging: PagingMode::Hold });
    let DbEvent::Page { rows, more: true, .. } = c.result(1).await else { panic!("a page") };
    assert_eq!(rows[0][0].as_deref(), Some("on"));
}

/// A cancelled count answers `Cancelled`, once, and a portal open meanwhile pages on.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_count_answers_once_and_the_portal_pages_on() {
    let Some(url) = pg_url("a_cancelled_count_answers_once_and_the_portal_pages_on") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let sql = "SELECT g FROM generate_series(1, 2000) g ORDER BY g";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![sql.into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = c.result(1).await else { panic!("a page with more") };
    let slow = count_of("SELECT g FROM generate_series(1, 2000000000) g");
    c.session.send(DbCommand::Count { id: 1, sql: slow, limit: None });
    tokio::time::sleep(Duration::from_millis(300)).await;
    c.session.cancel();
    let DbEvent::Counted { result, .. } = c.wait(|e| matches!(e, DbEvent::Counted { .. }), 20).await else {
        unreachable!()
    };
    assert_eq!(result, Err(DbError::Cancelled));
    c.session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, .. } = c.result(1).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"));
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Counted { .. })), "{events:?}");
}

/// Inside the user's block a statement run again for the user (`Resume`) runs under a
/// savepoint, as a count does: when it fails while it skips, on its first page or on a later
/// page, the block is not aborted and keeps its changes; when it succeeds the savepoint is
/// released with its portal. On a read-only session the block stays read-only.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_result_in_the_users_block_keeps_the_block() {
    let Some(url) = pg_url("a_resumed_result_in_the_users_block_keeps_the_block") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let _ = c.run(1, "CREATE TEMP TABLE zz_resume (x int)").await;
    let _ = c.run(2, "BEGIN").await;
    let _ = c.run(3, "INSERT INTO zz_resume SELECT g FROM generate_series(1, 3) g").await;
    let rows_kept = async |c: &mut Conn, id: u64| {
        let DbEvent::Page { rows, .. } = c.run(id, "SELECT count(*) FROM zz_resume").await else {
            panic!("the block is aborted")
        };
        rows[0][0].clone()
    };
    // Fails while it skips (row 1,000 of the rows it drops).
    let failing = "SELECT 1 / (g - 1000) AS q FROM generate_series(1, 2000) g";
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 4,
        sql: failing.into(),
        skip: 500,
        paging: PagingMode::Hold,
    });
    assert!(matches!(c.result(4).await, DbEvent::Failed { .. }));
    assert_eq!(rows_kept(&mut c, 5).await.as_deref(), Some("3"));
    // Fails on its first page.
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 6,
        sql: failing.into(),
        skip: 700,
        paging: PagingMode::Hold,
    });
    assert!(matches!(c.result(6).await, DbEvent::Failed { .. }));
    assert_eq!(rows_kept(&mut c, 7).await.as_deref(), Some("3"));
    // Fails on a later page (row 1,800).
    let later = "SELECT 1 / (g - 1800) AS q FROM generate_series(1, 3000) g";
    c.session.send(DbCommand::Resume { max_rows: None, id: 8, sql: later.into(), skip: 500, paging: PagingMode::Hold });
    let DbEvent::Page { more: true, .. } = c.result(8).await else { panic!("a page with more") };
    c.session.send(DbCommand::FetchMore { id: 8 });
    let DbEvent::Page { columns: None, more: true, .. } = c.result(8).await else { panic!("the next page") };
    c.session.send(DbCommand::FetchMore { id: 8 });
    assert!(matches!(c.result(8).await, DbEvent::Failed { .. }));
    assert_eq!(rows_kept(&mut c, 9).await.as_deref(), Some("3"));
    // Succeeds: the savepoint is gone once the portal ended (the next statement ended it).
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 10,
        sql: "SELECT x FROM zz_resume ORDER BY x".into(),
        skip: 1,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { rows, more: false, .. } = c.result(10).await else { panic!("the rest") };
    assert_eq!(rows.iter().map(|r| r[0].as_deref()).collect::<Vec<_>>(), [Some("2"), Some("3")]);
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 11,
        sql: "SELECT g FROM generate_series(1, 2000) g".into(),
        skip: 1,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { more: true, .. } = c.result(11).await else { panic!("a page with more") };
    assert_eq!(rows_kept(&mut c, 12).await.as_deref(), Some("3"));
    let DbEvent::Failed { error: DbError::Server(e), .. } = c.run(13, "RELEASE SAVEPOINT datarig_resume").await else {
        panic!("no savepoint is left")
    };
    assert!(e.contains("datarig_resume"), "{e}");
    let _ = c.run(14, "ROLLBACK").await;

    // Read-only: the block is made read-only before the savepoint, and stays so after a failure.
    let mut c = Conn::open_with(&url, SessionRole::Query, true).await;
    let _ = c.run(1, "BEGIN").await;
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 2,
        sql: failing.into(),
        skip: 500,
        paging: PagingMode::Hold,
    });
    assert!(matches!(c.result(2).await, DbEvent::Failed { .. }));
    let DbEvent::Page { rows, .. } = c.run(3, "SELECT current_setting('transaction_read_only')").await else {
        panic!("the block is aborted")
    };
    assert_eq!(rows[0][0].as_deref(), Some("on"));
    let _ = c.run(4, "ROLLBACK").await;
    let _ = c.run(5, "BEGIN").await;
    let ro = "SELECT current_setting('transaction_read_only') FROM generate_series(1, 700)";
    c.session.send(DbCommand::Resume { max_rows: None, id: 6, sql: ro.into(), skip: 1, paging: PagingMode::Hold });
    let DbEvent::Page { rows, more: true, .. } = c.result(6).await else { panic!("a page") };
    assert_eq!(rows[0][0].as_deref(), Some("on"));
    let _ = c.run(7, "ROLLBACK").await;
}

/// Right before the app runs a statement again or counts it, the server is asked what only it
/// can tell for the allowlist (`risk::repeat::check_query`): a view, a table
/// with row-level security (also on a table that inherits from the one read), a relation it
/// cannot find, a function of the user's with the name of a built-in the statement calls (an
/// overload), one it may call in attribute notation, an operator of the user's that takes a
/// built-in type with the name of one it uses, a type of the user's ahead of `pg_catalog` in
/// `search_path`, and a column type of the user's that functions of the user's take all refuse
/// it (`NotRepeatable`, nothing is run); a count or a re-run inside the user's block that is
/// refused leaves the block as it was. What the text shows (an operator or a type of the
/// user's) is refused without asking. Plain tables, an enum column without code of the user's
/// and `WITH` queries pass.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_is_asked_before_a_statement_runs_again() {
    use datarig_core::sql::risk::repeat::NotRepeatable as N;
    let Some(url) = pg_url("the_server_is_asked_before_a_statement_runs_again") else { return };
    let (_database, url) = own_database(&url, "rep");
    let schema = format!("zz_rep_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let setup = [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.t AS SELECT g AS id FROM generate_series(1, 700) g"),
        format!("CREATE VIEW {schema}.v AS SELECT * FROM {schema}.t"),
        format!("CREATE FUNCTION {schema}.attr({schema}.t) RETURNS int LANGUAGE sql AS 'SELECT 1'"),
        format!("CREATE FUNCTION {schema}.abs(text) RETURNS text LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE FUNCTION {schema}.plus(int, text) RETURNS int LANGUAGE sql AS 'SELECT $1'"),
        format!("CREATE OPERATOR {schema}.+ (LEFTARG = int, RIGHTARG = text, FUNCTION = {schema}.plus)"),
        format!("CREATE TABLE {schema}.p (x int)"),
        format!("CREATE TABLE {schema}.kid () INHERITS ({schema}.p)"),
        format!("ALTER TABLE {schema}.kid ENABLE ROW LEVEL SECURITY"),
        format!("CREATE TYPE {schema}.mood AS ENUM ('a', 'b')"),
        format!("CREATE TYPE {schema}.hue AS ENUM ('r', 'g')"),
        format!("CREATE FUNCTION {schema}.sad({schema}.mood) RETURNS bool LANGUAGE sql AS 'SELECT true'"),
        format!("CREATE TABLE {schema}.m AS SELECT 'a'::{schema}.mood AS x"),
        format!("CREATE TABLE {schema}.h AS SELECT 'r'::{schema}.hue AS x FROM generate_series(1, 3)"),
        format!("CREATE DOMAIN {schema}.int8 AS bigint"),
    ];
    for sql in &setup {
        pg_clean::run_fresh(&url, sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let _ = c.run(1, &format!("SET search_path = {schema}, pg_catalog, public")).await;
    let refused = |r: Result<u64, DbError>| match r {
        Err(DbError::NotRepeatable(n)) => n,
        other => panic!("not refused: {other:?}"),
    };
    for (sql, why) in [
        ("SELECT * FROM v", N::NotATable("v".into())),
        ("SELECT * FROM zz_nowhere", N::NotATable("zz_nowhere".into())),
        ("SELECT * FROM p", N::RowSecurity("kid".into())),
        ("SELECT abs('x')", N::Shadowed("abs".into())),
        ("SELECT t.attr FROM t", N::Shadowed("attr".into())),
        ("SELECT (t).attr FROM t", N::Shadowed("attr".into())),
        ("SELECT id + 1 FROM t", N::Shadowed("+".into())),
        ("SELECT '1'::int8", N::UserType("int8".into())),
        ("SELECT * FROM m", N::UserColumnType("mood".into())),
    ] {
        assert_eq!(refused(c.count(2, &count_of(sql)).await), why, "{sql}");
        c.session.send(DbCommand::Resume { max_rows: None, id: 3, sql: sql.into(), skip: 1, paging: PagingMode::Hold });
        let DbEvent::Failed { error: DbError::NotRepeatable(n), cancelled: false, .. } = c.result(3).await else {
            panic!("{sql}: run again")
        };
        assert_eq!(n, why, "{sql}");
    }
    // What the text shows is refused without asking the server.
    for (sql, why) in [
        (format!("SELECT 1 OPERATOR({schema}.+) 'x'"), N::UserOperator(format!("{schema}.+"))),
        ("SELECT 1::mood".to_string(), N::UserType("mood".into())),
        ("SELECT * FROM json_to_record('{}') AS r(c mood)".to_string(), N::UserType("mood".into())),
    ] {
        assert_eq!(c.count(4, &sql).await, Err(DbError::NotSupported), "{sql}");
        c.session.send(DbCommand::Resume {
            max_rows: None,
            id: 5,
            sql: sql.clone(),
            skip: 1,
            paging: PagingMode::Hold,
        });
        let DbEvent::Failed { error: DbError::NotRepeatable(n), .. } = c.result(5).await else { panic!("{sql}") };
        assert_eq!(n, why, "{sql}");
    }
    // Plain tables, an enum column no code of the user's takes, `WITH` queries, built-in
    // operators and types in every form.
    for (sql, n) in [
        ("SELECT id FROM t WHERE id BETWEEN 1 AND 700 ORDER BY id", 700),
        ("SELECT * FROM h", 3),
        ("WITH w AS (SELECT id FROM t) SELECT * FROM w WHERE id OPERATOR(pg_catalog.<=) 5", 5),
        ("SELECT id::text, '1'::pg_catalog.int8, date '2020-01-01' FROM pg_catalog.pg_class, t LIMIT 2", 2),
    ] {
        assert_eq!(c.count(6, &count_of(sql)).await, Ok(n), "{sql}");
    }
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 7,
        sql: "SELECT id FROM t ORDER BY id".into(),
        skip: 10,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { rows, more: true, .. } = c.result(7).await else { panic!("a page") };
    assert_eq!(rows[0][0].as_deref(), Some("11"));
    let _ = c.run(8, "SELECT 1").await;
    // Refused inside the user's block: the block is as it was, and no savepoint is left. Each
    // savepoint is looked for in a block of its own (a failed RELEASE aborts the block).
    for sp in ["datarig_resume", datarig_driver_postgres::count_savepoint()] {
        let _ = c.run(9, "BEGIN").await;
        let _ = c.run(10, "CREATE TEMP TABLE zz_kept (x int)").await;
        let _ = c.run(11, "INSERT INTO zz_kept VALUES (1)").await;
        assert_eq!(refused(c.count(12, &count_of("SELECT * FROM v")).await), N::NotATable("v".into()));
        c.session.send(DbCommand::Resume {
            max_rows: None,
            id: 13,
            sql: "SELECT abs('x')".into(),
            skip: 1,
            paging: PagingMode::Hold,
        });
        assert!(matches!(c.result(13).await, DbEvent::Failed { error: DbError::NotRepeatable(_), .. }));
        assert_eq!(cell(&c.run(14, "SELECT count(*) FROM zz_kept").await).as_deref(), Some("1"));
        let DbEvent::Failed { error: DbError::Server(e), .. } = c.run(15, &format!("RELEASE SAVEPOINT {sp}")).await
        else {
            panic!("{sp} is left")
        };
        assert!(e.contains(sp), "{e}");
        let _ = c.run(16, "ROLLBACK").await;
    }
}

/// The allowlist's built-in operators and types (`risk::repeat::OPERATORS`, `TYPES`) are
/// exactly the server's: every operator and type of `pg_catalog` that initdb creates.
#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_operators_and_types_are_the_servers() {
    use datarig_core::sql::risk::repeat::{OPERATORS, TYPES};
    let Some(url) = pg_url("the_builtin_operators_and_types_are_the_servers") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    for (sql, list) in [
        (
            "SELECT string_agg(DISTINCT oprname::text COLLATE \"C\", E'\\n' ORDER BY oprname::text COLLATE \"C\") \
             FROM pg_operator WHERE oprnamespace = 'pg_catalog'::regnamespace AND oid < 10000",
            OPERATORS,
        ),
        (
            "SELECT string_agg(DISTINCT typname::text COLLATE \"C\", E'\\n' ORDER BY typname::text COLLATE \"C\") \
             FROM pg_type WHERE typnamespace = 'pg_catalog'::regnamespace AND oid < 10000",
            TYPES,
        ),
    ] {
        let DbEvent::Page { rows, .. } = c.run(1, sql).await else { panic!("{sql}") };
        assert_eq!(rows[0][0].as_deref(), Some(list.trim_end()), "{sql}");
    }
}

/// What a count counts: the rows committed when it runs, except in the
/// user's block at `REPEATABLE READ` or `SERIALIZABLE`, whose one snapshot the pages were read
/// in too. 1,000 rows, a portal open at row 500, another session commits 100 more, then a
/// count: (i) outside a transaction (the portal's own, at the default `READ COMMITTED`): 1,100,
/// not the pages' (`snapshot` false); (ii) in the user's `BEGIN` at `READ COMMITTED`: 1,100,
/// `snapshot` false; (iii) in a `REPEATABLE READ` block: 1,000, `snapshot` true; after the
/// portal closed, outside a transaction: 1,100, `snapshot` false. The pages are the 1,000 rows
/// every time, and the count costs the round trips it did before (the isolation is asked in the
/// allowlist's request).
#[tokio::test(flavor = "multi_thread")]
async fn a_count_says_whether_it_counted_the_rows_being_paged() {
    let Some(url) = pg_url("a_count_says_whether_it_counted_the_rows_being_paged") else { return };
    let table = format!("public.it_snap_{}", std::process::id());
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let sql = format!("SELECT x FROM {table}");
    let count = count_of(&sql);
    for (case, begin, want, snapshot) in [
        ("(i) outside a transaction", None, 1100, false),
        ("(ii) BEGIN at READ COMMITTED", Some("BEGIN"), 1100, false),
        ("(iii) BEGIN ISOLATION LEVEL REPEATABLE READ", Some("BEGIN ISOLATION LEVEL REPEATABLE READ"), 1000, true),
    ] {
        pg_clean::run_fresh(&url, &format!("DROP TABLE IF EXISTS {table}")).unwrap();
        pg_clean::run_fresh(&url, &format!("CREATE TABLE {table} AS SELECT generate_series(1, 1000) AS x")).unwrap();
        let mut c = Conn::open(&url, SessionRole::Query).await;
        if let Some(b) = begin {
            let _ = c.run(1, b).await;
        }
        let DbEvent::Page { rows, more: true, .. } = c.run(3, &sql).await else { panic!("{case}: a page") };
        let mut paged = rows.len();
        pg_clean::run_fresh(&url, &format!("INSERT INTO {table} SELECT generate_series(1001, 1100)")).unwrap();
        assert_eq!(c.count_in(3, &count).await, (Ok(want), snapshot), "{case}");
        loop {
            c.session.send(DbCommand::FetchMore { id: 3 });
            let DbEvent::Page { rows, more, .. } = c.result(3).await else { panic!("{case}: fetch") };
            paged += rows.len();
            if !more {
                break;
            }
        }
        assert_eq!(paged, 1000, "{case}: the pages");
        if begin.is_some() {
            let _ = c.run(9, "ROLLBACK").await;
        }
    }
    // After the portal closed, outside a transaction: the rows committed now.
    pg_clean::run_fresh(&url, &format!("DROP TABLE IF EXISTS {table}")).unwrap();
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {table} AS SELECT generate_series(1, 1000) AS x")).unwrap();
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let DbEvent::Page { more: true, .. } = c.run(3, &sql).await else { panic!("a page") };
    c.session.send(DbCommand::ClosePortal { id: 3 });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
    pg_clean::run_fresh(&url, &format!("INSERT INTO {table} SELECT generate_series(1001, 1100)")).unwrap();
    assert_eq!(c.count_in(3, &count).await, (Ok(1100), false));
}

/// A plain `SELECT` pages exactly as psql reads it:
/// a plain `BEGIN` with its first page, no `LOCK TABLE` and no isolation of the app's, so the
/// session's default isolation holds (never raised, never lowered). On a table of 60 partitions
/// the open portal holds the locks a cursor of psql holds for the same `SELECT` (the parent and
/// the partitions the plan reads), not one per partition: a `LOCK TABLE` of the parent would
/// lock all 61 (other sessions ran out of shared memory for locks).
#[tokio::test(flavor = "multi_thread")]
async fn a_plain_select_pages_without_a_lock_or_an_isolation_of_its_own() {
    let Some(url) = pg_url("a_plain_select_pages_without_a_lock_or_an_isolation_of_its_own") else { return };
    let parent = format!("it_part_{}", std::process::id());
    let _guard = pg_clean::TableGuard::new(&url, &[&format!("public.{parent}")]);
    pg_clean::run_fresh(&url, &format!("CREATE TABLE public.{parent} (k int, v text) PARTITION BY RANGE (k)")).unwrap();
    let partitions = format!(
        "DO $$ BEGIN FOR i IN 0..59 LOOP EXECUTE format('CREATE TABLE public.{parent}_%s PARTITION OF \
         public.{parent} FOR VALUES FROM (%s) TO (%s)', i, i * 100, (i + 1) * 100); END LOOP; END $$"
    );
    pg_clean::run_fresh(&url, &partitions).unwrap();
    let rows = format!("INSERT INTO public.{parent} SELECT g, 'r' || g FROM generate_series(0, 5999) g");
    pg_clean::run_fresh(&url, &rows).unwrap();
    let sql = format!("SELECT k, v FROM public.{parent} WHERE k < 1500");
    risk_allows(&sql);
    // Relation locks of the backend `pid` on the table and its partitions.
    let locks = |pid: &str| {
        format!(
            "SELECT count(*) FROM pg_catalog.pg_locks l JOIN pg_catalog.pg_class c ON c.oid = l.relation \
             WHERE l.pid = {pid} AND l.locktype = 'relation' AND c.relname LIKE '{parent}%'"
        )
    };
    let scalar = |ev: DbEvent| match ev {
        DbEvent::Page { rows, .. } => rows[0][0].clone().unwrap_or_default(),
        other => panic!("{other:?}"),
    };
    let mut observer = Conn::open(&url, SessionRole::Query).await;

    // psql's way: a cursor in a block of its own, one row fetched.
    let mut psql = Conn::open(&url, SessionRole::Query).await;
    let psql_pid = scalar(psql.run(1, "SELECT pg_backend_pid()").await);
    let _ = psql.run(2, "BEGIN").await;
    let _ = psql.run(3, &format!("DECLARE zz_c CURSOR FOR {sql}")).await;
    let _ = psql.run(4, "FETCH 1 FROM zz_c").await;
    let want = scalar(observer.run(1, &locks(&psql_pid)).await);
    let _ = psql.run(5, "ROLLBACK").await;
    assert!(want.parse::<u32>().unwrap() < 61, "the plan reads a few partitions: {want}");

    // The app's portal, outside the user's block, behind a proxy that keeps what it sends.
    let (mut s, wire) = wired(&url, Duration::ZERO).await;
    let pid = s.scalar("SELECT pg_backend_pid()").await.unwrap();
    let DbEvent::Page { rows, more: true, .. } = s.run(&sql).await else { panic!("a first page") };
    assert_eq!(rows.len(), PAGE);
    let id = s.id;
    assert!(s.open, "the portal's transaction is open");
    assert_eq!(scalar(observer.run(2, &locks(&pid)).await), want, "the locks psql's read holds");
    let sent = wire.texts();
    assert!(sent.iter().all(|t| !t.to_ascii_uppercase().contains("LOCK")), "no LOCK TABLE: {sent:?}");
    assert!(sent.iter().all(|t| !t.to_ascii_uppercase().contains("ISOLATION")), "no isolation: {sent:?}");
    assert!(sent.iter().any(|t| t == "BEGIN"), "a plain BEGIN: {sent:?}");
    s.c.session.send(DbCommand::ClosePortal { id });
    s.c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;

    // The session's default isolation holds, whatever it is.
    let iso = "SELECT current_setting('transaction_isolation') FROM generate_series(1, 700)";
    assert_eq!(s.scalar(iso).await.as_deref(), Some("read committed"));
    s.c.session.send(DbCommand::ClosePortal { id: s.id });
    let _ = s.run("SET default_transaction_isolation = 'serializable'").await;
    assert_eq!(s.scalar(iso).await.as_deref(), Some("serializable"), "never lowered");
    s.c.session.send(DbCommand::ClosePortal { id: s.id });
    let mut r = Conn::open_with(&url, SessionRole::Query, true).await;
    let ro = "SELECT current_setting('transaction_isolation') || ' ' || current_setting('transaction_read_only') \
              FROM generate_series(1, 700)";
    assert_eq!(scalar(r.run(1, ro).await), "read committed on", "read-only as before");
}

/// `sql` is on the plain-`SELECT` allowlist: the statements that were once paged in a snapshot.
fn risk_allows(sql: &str) {
    assert!(datarig_core::sql::risk::repeat::repeatable(sql).is_ok(), "{sql}");
}

/// Drops database `name` when the test ends (`WITH (FORCE)`: its sessions are closed first).
struct DatabaseGuard {
    url: String,
    name: String,
}

impl Drop for DatabaseGuard {
    fn drop(&mut self) {
        let sql = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        if let Err(e) = pg_clean::run_fresh(&self.url, &sql) {
            let _ = writeln!(std::io::stderr(), "warning: {sql}: {e}");
        }
    }
}

/// A database of the test's own (`zz_<what>db_<pid>`, dropped when the test ends) and `url` with
/// it in place of the shared one. For a test that adds an operator or a function named as the
/// server's own, a cast between built-in types or a default operator class: the allowlist's and
/// the planner's questions look for those in every schema of their database, so in the shared
/// one they would refuse the counts and estimates of the tests running at the same time.
fn own_database(url: &str, what: &str) -> (DatabaseGuard, String) {
    let name = format!("zz_{what}db_{}", std::process::id());
    let guard = DatabaseGuard { url: url.to_string(), name: name.clone() };
    for sql in [format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"), format!("CREATE DATABASE {name}")] {
        pg_clean::run_fresh(url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let host = url.rfind('@').map_or(url.find("//").unwrap() + 2, |i| i + 1);
    let path = url[host..].find(['/', '?']).map_or(url.len(), |i| host + i);
    let query = url[path..].find('?').map_or("", |i| &url[path + i..]);
    (guard, format!("{}/{name}{query}", &url[..path]))
}

fn rows_of(ev: DbEvent) -> Vec<Vec<Option<String>>> {
    match ev {
        DbEvent::Page { rows, .. } => rows,
        other => panic!("rows expected: {other:?}"),
    }
}

/// A session opens in a schema and a database of the profile's server. The schema
/// is the search path's first schema (quoted: a name with a capital, a space and a quote),
/// `public` after it, set as a startup option so `RESET ALL` returns to it,
/// `pg_catalog` still first; the session says
/// where it works (`Context`), a missing schema is missing there; a read-only session in a
/// schema stays read-only; the metadata session lists the databases the user may connect to.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_opens_in_a_database_and_schema() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("a_session_opens_in_a_database_and_schema") else { return };
    let pid = std::process::id();
    let schema = format!("zz_Ctx \"q\" {pid}");
    let quoted = format!("\"{}\"", schema.replace('"', "\"\""));
    let _guard = SchemaGuard::new(&url, &quoted);
    for sql in [
        format!("CREATE SCHEMA {quoted}"),
        format!("CREATE TABLE {quoted}.zz_t (x int)"),
        format!("INSERT INTO {quoted}.zz_t VALUES (7)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let ctx = |db: Option<&str>, s: Option<&str>| SessionContext {
        database: db.map(str::to_string),
        schema: s.map(str::to_string),
    };
    let mut c = Conn::open_in(&url, SessionRole::Query, false, ctx(None, Some(&schema))).await;
    let DbEvent::Context { database, schemas } = c.wait(|e| matches!(e, DbEvent::Context { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!((database.as_str(), schemas.clone()), ("datarig", vec![schema.clone(), "public".to_string()]));
    assert_eq!(rows_of(c.run(1, "SELECT x FROM zz_t").await), [[Some("7".to_string())]]);
    let path = rows_of(c.run(2, "SELECT pg_catalog.current_schemas(true)::text").await);
    assert!(path[0][0].as_deref().unwrap().starts_with("{pg_catalog,"), "{path:?}");
    // `RESET ALL` goes back to the startup option, not to the server's default.
    c.run(3, "RESET ALL").await;
    assert_eq!(rows_of(c.run(4, "SELECT x FROM zz_t").await), [[Some("7".to_string())]]);
    drop(c);
    // Read-only in a schema: reads work, writes are refused.
    let mut ro = Conn::open_in(&url, SessionRole::Query, true, ctx(None, Some(&schema))).await;
    assert_eq!(rows_of(ro.run(1, "SELECT x FROM zz_t").await), [[Some("7".to_string())]]);
    let DbEvent::Failed { error, .. } = ro.run(2, "INSERT INTO zz_t VALUES (8)").await else { panic!("a write ran") };
    assert!(error.raw().contains("read-only"), "{error:?}");
    drop(ro);
    // A schema that does not exist: the session opens, and its context says it is missing.
    let mut none = Conn::open_in(&url, SessionRole::Query, false, ctx(None, Some("zz_no_such_schema"))).await;
    let DbEvent::Context { schemas, .. } = none.wait(|e| matches!(e, DbEvent::Context { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!(schemas, ["public"], "only public is there");
    drop(none);
    // Another database: a connection of its own.
    let db = format!("zz_ctxdb_{pid}");
    let _db_guard = DatabaseGuard { url: url.clone(), name: db.clone() };
    pg_clean::run_fresh(&url, &format!("CREATE DATABASE {db}")).unwrap();
    let mut meta = Conn::open(&url, SessionRole::Meta).await;
    meta.session.send(DbCommand::LoadDatabases);
    let DbEvent::Databases(Ok(dbs)) = meta.wait(|e| matches!(e, DbEvent::Databases(_)), 10).await else {
        panic!("databases failed")
    };
    assert!(dbs.contains(&"datarig".to_string()) && dbs.contains(&db), "{dbs:?}");
    assert!(!dbs.iter().any(|d| d.starts_with("template")), "{dbs:?}");
    drop(meta);
    let mut other = Conn::open_in(&url, SessionRole::Query, false, ctx(Some(&db), Some("public"))).await;
    let DbEvent::Context { database, schemas } = other.wait(|e| matches!(e, DbEvent::Context { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!((database.as_str(), schemas), (db.as_str(), vec!["public".to_string()]));
    assert_eq!(rows_of(other.run(1, "SELECT current_database()::text").await), [[Some(db.clone())]]);
    drop(other);
    // The metadata session of another database lists that database's schemas.
    let mut meta = Conn::open_in(&url, SessionRole::Meta, false, ctx(Some(&db), None)).await;
    let DbEvent::Schemas(Ok(schemas)) = meta.wait(|e| matches!(e, DbEvent::Schemas(_)), 10).await else {
        panic!("schemas failed")
    };
    assert_eq!(schemas, ["public"]);
}

/// Drops a table on a fresh connection when it goes out of scope.
struct TableGuard(String, String);

impl Drop for TableGuard {
    fn drop(&mut self) {
        let sql = format!("DROP TABLE IF EXISTS {}", self.1);
        if let Err(e) = pg_clean::run_fresh(&self.0, &sql) {
            // Never panic here: this may run while a failed assertion unwinds.
            let _ = writeln!(std::io::stderr(), "warning: {sql}: {e}");
        }
    }
}

/// `public` follows the chosen schema. With schema `s` chosen, a function only
/// `public` has resolves unqualified, a table of `s` wins over `public`'s of the same name, and
/// `pg_catalog` stays first (a function of `s` named like a built-in does not shadow it).
#[tokio::test(flavor = "multi_thread")]
async fn public_follows_the_chosen_schema() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("public_follows_the_chosen_schema") else { return };
    let (_database, url) = own_database(&url, "pubctx");
    let pid = std::process::id();
    let schema = format!("zz_pubctx_{pid}");
    let function = format!("public.zz_pubfn_{pid}()");
    let table = format!("zz_pubt_{pid}");
    let _schema = SchemaGuard::new(&url, &schema);
    let _function = FunctionGuard(url.clone(), function.clone());
    let _table = TableGuard(url.clone(), format!("public.{table}"));
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE FUNCTION {function} RETURNS int LANGUAGE sql AS 'SELECT 42'"),
        format!("CREATE TABLE public.{table} (w text)"),
        format!("INSERT INTO public.{table} VALUES ('public')"),
        format!("CREATE TABLE {schema}.{table} (w text)"),
        format!("INSERT INTO {schema}.{table} VALUES ('chosen')"),
        format!("CREATE FUNCTION {schema}.lower(text) RETURNS text LANGUAGE sql AS $$SELECT 'shadow'$$"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let ctx = SessionContext { database: None, schema: Some(schema.clone()) };
    let mut c = Conn::open_in(&url, SessionRole::Query, false, ctx).await;
    let DbEvent::Context { schemas, .. } = c.wait(|e| matches!(e, DbEvent::Context { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!(schemas, [schema.clone(), "public".to_string()]);
    assert_eq!(cell(&c.run(1, &format!("SELECT zz_pubfn_{pid}()")).await).as_deref(), Some("42"));
    assert_eq!(cell(&c.run(2, &format!("SELECT w FROM {table}")).await).as_deref(), Some("chosen"));
    assert_eq!(cell(&c.run(3, "SELECT lower('X')").await).as_deref(), Some("x"), "pg_catalog first");
    let path = c.run(4, "SELECT pg_catalog.current_setting('search_path')").await;
    assert_eq!(cell(&path), Some(format!("\"{schema}\", public")));
    // `public` itself: the path is `public` alone.
    let ctx = SessionContext { database: None, schema: Some("public".to_string()) };
    let mut p = Conn::open_in(&url, SessionRole::Query, false, ctx).await;
    let path = p.run(1, "SELECT pg_catalog.current_setting('search_path')").await;
    assert_eq!(cell(&path).as_deref(), Some("\"public\""));
}

/// Behind a pooler that drops the startup `options` (the in-process proxy of
/// `pg_proxy`), a session in a schema never sets `search_path` for the session (on a pooled
/// connection it would stay for other clients, and later transactions may land elsewhere): it
/// says `ContextPerTransaction` and sends `SET LOCAL search_path …` in every transaction, in the
/// same write as what goes there anyway. Every path is exercised: a prepared statement and its
/// portal, a statement without rows, one the lexer does not know returns none (`EXECUTE`),
/// `PREPARE`, the user's block (with `SET TRANSACTION ISOLATION LEVEL` after it, which still
/// works: `SET LOCAL` takes no snapshot), a count and a statement run again; `RESET ALL` and
/// `DISCARD ALL` no longer lose the schema; a read-only profile still refuses writes. The wire
/// shows no session-level set and `SET LOCAL` in each block.
#[tokio::test(flavor = "multi_thread")]
async fn behind_a_pooler_the_path_is_set_in_each_transaction() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("behind_a_pooler_the_path_is_set_in_each_transaction") else { return };
    let pid = std::process::id();
    let schema = format!("zz_pool_{pid}");
    let _guard = SchemaGuard::new(&url, &schema);
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.zz_pt (x int)"),
        format!("INSERT INTO {schema}.zz_pt SELECT generate_series(1, 3)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let purl = proxy.url(&url);
    let ctx = SessionContext { database: None, schema: Some(schema.clone()) };
    let mut c = Conn::open_in(&purl, SessionRole::Query, false, ctx.clone()).await;
    assert_eq!(*proxy.dropped.lock().unwrap(), 1, "the proxy dropped the options");
    c.wait(|e| matches!(e, DbEvent::ContextPerTransaction), 10).await;
    let DbEvent::Context { schemas, .. } = c.wait(|e| matches!(e, DbEvent::Context { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!(schemas, [schema.clone(), "public".to_string()], "asked with the path set");
    let one = |ev: DbEvent| cell(&ev);
    // A prepared statement and its portal (twice: prepared again, then reused).
    assert_eq!(one(c.run(1, "SELECT count(*) FROM zz_pt").await).as_deref(), Some("3"));
    assert_eq!(one(c.run(2, "SELECT count(*) FROM zz_pt").await).as_deref(), Some("3"));
    // Without rows (known and not), and `PREPARE`.
    assert!(matches!(c.run(3, "INSERT INTO zz_pt VALUES (4)").await, DbEvent::Done { .. }));
    assert!(matches!(c.run(4, "PREPARE zz_ins AS INSERT INTO zz_pt VALUES (5)").await, DbEvent::Done { .. }));
    assert!(matches!(c.run(5, "EXECUTE zz_ins").await, DbEvent::Done { .. }));
    assert_eq!(one(c.run(6, "SELECT count(*) FROM zz_pt").await).as_deref(), Some("5"));
    // `RESET ALL` and `DISCARD ALL` (outside a block) keep the schema: each transaction sets it.
    for (id, sql) in [(7, "RESET ALL"), (9, "DISCARD ALL")] {
        assert!(matches!(c.run(id, sql).await, DbEvent::Done { .. }), "{sql}");
        assert_eq!(one(c.run(id + 1, "SELECT count(*) FROM zz_pt").await).as_deref(), Some("5"), "after {sql}");
    }
    // The user's block: the path first, then `SET TRANSACTION` still works.
    assert!(matches!(c.run(11, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(c.run(12, "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").await, DbEvent::Done { .. }));
    let iso = c.run(13, "SELECT current_setting('transaction_isolation')").await;
    assert_eq!(cell(&iso).as_deref(), Some("serializable"));
    assert_eq!(one(c.run(14, "SELECT count(*) FROM zz_pt").await).as_deref(), Some("5"));
    assert!(matches!(c.run(15, "DELETE FROM zz_pt WHERE x > 3").await, DbEvent::Done { .. }));
    assert!(matches!(c.run(16, "COMMIT").await, DbEvent::Done { .. }));
    // A count, and a statement run again past rows it skips.
    assert_eq!(c.count(17, &count_of("SELECT x FROM zz_pt")).await, Ok(3));
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 18,
        sql: "SELECT x FROM zz_pt ORDER BY x".into(),
        skip: 1,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { rows, .. } = c.result(18).await else { panic!("resume failed") };
    assert_eq!(rows, [[Some("2".to_string())], [Some("3".to_string())]]);
    // What the user reads is the path of their transaction (the session's own is untouched:
    // the wire check below). A `SET` statement stores it as the server quotes it.
    let shown = c.run(19, "SHOW search_path").await;
    assert_eq!(cell(&shown), Some(format!("{schema}, public")));
    drop(c);
    // Read-only behind the pooler: each transaction read-only and in the schema.
    let mut ro = Conn::open_in(&purl, SessionRole::Query, true, ctx).await;
    assert_eq!(one(ro.run(1, "SELECT count(*) FROM zz_pt").await).as_deref(), Some("3"));
    let DbEvent::Failed { error, .. } = ro.run(2, "INSERT INTO zz_pt VALUES (9)").await else { panic!("a write ran") };
    assert!(error.raw().contains("read-only"), "{error:?}");
    drop(ro);
    let sent = proxy.sent();
    // `DATARIG_TEST_WIRE_LOG=<file>`: what went over the wire, for a person to read.
    if let Ok(path) = std::env::var("DATARIG_TEST_WIRE_LOG") {
        let text: String = sent.iter().map(|s| format!("{s:?}\n")).collect();
        std::fs::write(path, text).expect("wire log");
    }
    let blocks = pg_proxy::check_wire(&sent, "zz_pt");
    assert!(blocks >= 10, "{blocks} blocks: {sent:#?}");
    // The profile's defaults behind the pooler: nothing is added.
    let before = proxy.sent().len();
    let mut d = Conn::open(&purl, SessionRole::Query).await;
    assert_eq!(one(d.run(1, "SELECT 1").await).as_deref(), Some("1"));
    let added = proxy.sent()[before..].to_vec();
    assert!(!added.iter().any(|s| format!("{s:?}").contains("search_path")), "{added:?}");
}

/// A pooler that refuses the startup options (PgBouncer without `options` in
/// `ignore_startup_parameters`): a read-only profile's metadata and query sessions, and a
/// session in a schema of its own, are refused once with them and connect once more without
/// them, which they say after what they say of themselves. Each transaction is then read-only
/// and in the schema, nothing is set for the session, and a statement that cannot run in a
/// transaction says so. A session with no option of the app's sends none and is told nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_pooler_that_refuses_the_startup_options_gets_them_per_transaction() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("a_pooler_that_refuses_the_startup_options_gets_them_per_transaction") else { return };
    let pid = std::process::id();
    let schema = format!("zz_refuse_{pid}");
    let _guard = SchemaGuard::new(&url, &schema);
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.zz_rt (x int)"),
        format!("INSERT INTO {schema}.zz_rt SELECT generate_series(1, 3)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let read_only = "-c default_transaction_read_only=on";
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    proxy.refuse_options();
    let purl = proxy.url(&url);
    for (n, role) in [SessionRole::Meta, SessionRole::Query].into_iter().enumerate() {
        let mut c = Conn::open_with(&purl, role, true).await;
        c.wait(|e| matches!(e, DbEvent::ReadOnlyPerTransaction), 5).await;
        c.wait(|e| matches!(e, DbEvent::StartupOptionsRefused), 5).await;
        // Refused once with the option; the attempt without it carried no options at all.
        assert_eq!(*proxy.options.lock().unwrap(), vec![read_only; n + 1], "{role:?}");
        assert_eq!(*proxy.refused.lock().unwrap(), n + 1, "{role:?}");
    }
    let mut q = Conn::open_with(&purl, SessionRole::Query, true).await;
    let shown = q.run(1, "SHOW default_transaction_read_only").await;
    assert_eq!(cell(&shown).as_deref(), Some("off"), "nothing set for the session");
    assert!(read_only_refusal(&q.run(2, &format!("INSERT INTO {schema}.zz_rt VALUES (9)")).await));
    assert!(matches!(q.run(3, "BEGIN").await, DbEvent::Done { .. }));
    assert!(read_only_refusal(&q.run(4, &format!("DELETE FROM {schema}.zz_rt")).await));
    assert!(matches!(q.run(5, "ROLLBACK").await, DbEvent::Done { .. }));
    drop(q);
    // The profile's defaults: no option of the app's, so nothing is refused or said.
    let refused = *proxy.refused.lock().unwrap();
    let mut d = Conn::open(&purl, SessionRole::Query).await;
    assert_eq!(cell(&d.run(1, "SELECT 1").await).as_deref(), Some("1"));
    assert_eq!(*proxy.refused.lock().unwrap(), refused);
    while let Ok(ev) = d.rx.try_recv() {
        assert!(!matches!(ev, DbEvent::StartupOptionsRefused | DbEvent::ReadOnlyPerTransaction), "{ev:?}");
    }
    drop(d);
    // A schema tab, through a proxy of its own (its wire is checked).
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    proxy.refuse_options();
    let ctx = SessionContext { database: None, schema: Some(schema.clone()) };
    let mut c = Conn::open_in(&proxy.url(&url), SessionRole::Query, false, ctx).await;
    c.wait(|e| matches!(e, DbEvent::ContextPerTransaction), 5).await;
    let DbEvent::Context { schemas, .. } = c.wait(|e| matches!(e, DbEvent::Context { .. }), 5).await else {
        unreachable!()
    };
    assert_eq!(schemas, [schema.clone(), "public".to_string()], "asked with the path set");
    c.wait(|e| matches!(e, DbEvent::StartupOptionsRefused), 5).await;
    assert_eq!(*proxy.options.lock().unwrap(), [format!("-c search_path=\"{schema}\",\\ public")]);
    assert_eq!(cell(&c.run(1, "SELECT count(*) FROM zz_rt").await).as_deref(), Some("3"));
    assert!(matches!(c.run(2, "INSERT INTO zz_rt VALUES (4)").await, DbEvent::Done { .. }));
    assert_eq!(cell(&c.run(3, "SHOW search_path").await), Some(format!("{schema}, public")));
    let ev = c.run(4, "VACUUM zz_rt").await;
    assert!(matches!(&ev, DbEvent::Failed { error: DbError::NeedsNoTransaction(_), .. }), "{ev:?}");
    assert_eq!(cell(&c.run(5, "SELECT count(*) FROM zz_rt").await).as_deref(), Some("4"));
    drop(c);
    let sent = proxy.sent();
    let blocks = pg_proxy::check_wire(&sent, "zz_rt");
    assert!(blocks >= 4, "{blocks} blocks: {sent:#?}");
}

/// `url` with `password` in place of its own.
fn with_password(url: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("a URL");
    let (login, host) = rest.rsplit_once('@').expect("a URL with a user");
    let user = login.split_once(':').map_or(login, |(u, _)| u);
    format!("{scheme}://{user}:{password}@{host}")
}

/// `url` naming database `database` in place of its own.
fn with_database(url: &str, database: &str) -> String {
    let (head, query) = url.split_once('?').map_or((url, None), |(h, q)| (h, Some(q)));
    let at = head.find("://").map_or(0, |i| i + 3);
    let base = head[at..].find('/').map_or(head, |i| &head[..at + i]);
    format!("{base}/{database}{}", query.map(|q| format!("?{q}")).unwrap_or_default())
}

/// The server asks for the password of the tests' URL: said before the session is connected, and only by the
/// metadata session.
#[tokio::test(flavor = "multi_thread")]
async fn a_checked_login_is_said_before_the_session_is_connected() {
    let Some(url) = pg_url("a_checked_login_is_said_before_the_session_is_connected") else { return };
    for role in [SessionRole::Meta, SessionRole::Query] {
        let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
        let (tx, mut rx) = unbounded_channel();
        let _session = PgDriver.connect(&cfg, role, opts(role), tx);
        let mut asked = false;
        loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("no answer") {
                Some(DbEvent::PasswordAsked) => asked = true,
                Some(DbEvent::Connected) => break,
                Some(DbEvent::ConnectFailed { error, .. }) => panic!("{error:?}"),
                Some(_) => {}
                None => panic!("the session ended"),
            }
        }
        assert_eq!(asked, role == SessionRole::Meta, "{role:?}");
    }
}

/// How a session of `role` at `url` failed to connect: its error, and whether it was a password's.
async fn connect_failure(url: &str, role: SessionRole, read_only: bool) -> (DbError, bool) {
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
    let (tx, mut rx) = unbounded_channel();
    let _session = PgDriver.connect(&cfg, role, opts(role).read_only(read_only), tx);
    loop {
        match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("no answer") {
            Some(DbEvent::ConnectFailed { error, auth }) => return (error, auth),
            Some(DbEvent::Connected) => panic!("connected"),
            Some(_) => {}
            None => panic!("closed without a failure"),
        }
    }
}

/// `url` logging in as `user` with no password.
fn as_user_without_password(url: &str, user: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("a URL");
    let (_, host) = rest.rsplit_once('@').expect("a URL with a user");
    format!("{scheme}://{user}@{host}")
}

/// A server that asks for a password the connection has none of (here an unknown role, which a
/// server checking passwords asks for one all the same): the client fails on its own side,
/// before it sends any. Every session and a test connection tell it as `PasswordNeeded`, a
/// password's failure, never a fault of the connection. A server that checks no password
/// (`trust`) refuses the role itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_the_server_asks_for_and_none_given_is_needed() {
    let Some(url) = pg_url("a_password_the_server_asks_for_and_none_given_is_needed") else { return };
    let none = as_user_without_password(&url, &format!("zz_no_such_role_{}", std::process::id()));
    for role in [SessionRole::Query, SessionRole::Meta, SessionRole::Monitor] {
        let (error, auth) = connect_failure(&none, role, false).await;
        if matches!(&error, DbError::Server(m) if m.text.contains("does not exist")) {
            assert!(std::env::var_os("CI").is_none(), "CI's PostgreSQL must check passwords");
            eprintln!("note: this server checks no password (trust auth): {error:?}");
            return;
        }
        assert_eq!((&error, auth), (&DbError::PasswordNeeded, true), "{role:?}");
    }
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(none), ..ConnectionConfig::test_db() };
    match PgDriver.ping(&cfg, Duration::from_secs(5), None).await {
        Err(PingError::Failed(DbError::PasswordNeeded)) => {}
        other => panic!("a test connection: {other:?}"),
    }
}

/// Only a pooler's refusal of the startup options connects once more, and only once, without
/// the app's own options (a DSN's own stay): a failure then (refused again, a password) is the
/// one told. A wrong password or a database that is not there, with the options, is told at
/// once and not tried again.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_startup_is_tried_again_once_and_only_for_the_options() {
    let Some(url) = pg_url("a_refused_startup_is_tried_again_once_and_only_for_the_options") else { return };
    let read_only = "-c default_transaction_read_only=on";
    let refusing = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    refusing.refuse_options();
    let purl = refusing.url(&url);
    let sep = if purl.contains('?') { '&' } else { '?' };
    let own = "-c statement_timeout=5000";
    let dsn = format!("{purl}{sep}options=-c%20statement_timeout%3D5000");
    // The DSN's own options are refused again, without the app's: that refusal is told.
    let (error, auth) = connect_failure(&dsn, SessionRole::Query, true).await;
    assert!(!auth && error.raw().contains("unsupported startup parameter in options: statement_timeout"), "{error:?}");
    assert_eq!(*refusing.options.lock().unwrap(), [format!("{own} {read_only}"), own.to_string()]);
    // With no option of the app's there is nothing to leave out: one try.
    let (error, _) = connect_failure(&dsn, SessionRole::Query, false).await;
    assert!(error.raw().contains("statement_timeout"), "{error:?}");
    assert_eq!(refusing.options.lock().unwrap().len(), 3);
    // Refused, then a wrong password: the password's failure is told.
    let (error, auth) = connect_failure(&with_password(&purl, "zz-wrong"), SessionRole::Query, true).await;
    assert!(auth, "{error:?}");
    assert_eq!(refusing.options.lock().unwrap().len(), 4, "one try with the option, one without");
    assert_eq!(*refusing.refused.lock().unwrap(), 4);
    // Behind a pooler that passes the options on, other failures are not tried again.
    let dropping = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let durl = dropping.url(&url);
    let (error, auth) = connect_failure(&with_password(&durl, "zz-wrong"), SessionRole::Meta, true).await;
    assert!(auth, "{error:?}");
    assert_eq!(*dropping.dropped.lock().unwrap(), 1, "a password's failure is not tried again");
    let missing = with_database(&durl, &format!("zz_missing_{}", std::process::id()));
    let (error, auth) = connect_failure(&missing, SessionRole::Query, true).await;
    assert!(!auth && error.raw().contains("does not exist"), "{error:?}");
    assert_eq!(*dropping.dropped.lock().unwrap(), 2, "nor is a missing database");
}

/// Behind a pooler that drops the startup `options`, `COMMIT AND CHAIN` and
/// `ROLLBACK AND CHAIN` open a new transaction, which gets `SET LOCAL search_path …` with its
/// next statement like any new block (the old one's ended with it): unqualified names resolve in
/// the tab's schema there too, and the wire shows the path in every block.
#[tokio::test(flavor = "multi_thread")]
async fn behind_a_pooler_a_chained_transaction_gets_the_path() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("behind_a_pooler_a_chained_transaction_gets_the_path") else { return };
    let pid = std::process::id();
    let schema = format!("zz_chain_{pid}");
    let _guard = SchemaGuard::new(&url, &schema);
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.zz_ct (x int)"),
        format!("INSERT INTO {schema}.zz_ct SELECT generate_series(1, 4)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let purl = proxy.url(&url);
    for read_only in [false, true] {
        let ctx = SessionContext { database: None, schema: Some(schema.clone()) };
        let mut c = Conn::open_in(&purl, SessionRole::Query, read_only, ctx).await;
        c.wait(|e| matches!(e, DbEvent::ContextPerTransaction), 10).await;
        // As a `SET` statement stores it (the server quotes it only where it must).
        let path = format!("{schema}, public");
        assert!(matches!(c.run(1, "BEGIN").await, DbEvent::Done { .. }));
        assert_eq!(cell(&c.run(2, "SELECT count(*) FROM zz_ct").await).as_deref(), Some("4"));
        for (id, chain) in [(3, "COMMIT AND CHAIN"), (6, "ROLLBACK AND CHAIN")] {
            assert!(matches!(c.run(id, chain).await, DbEvent::Done { .. }), "{chain}");
            let shown = c.run(id + 1, "SELECT pg_catalog.current_setting('search_path')").await;
            assert_eq!(cell(&shown).as_deref(), Some(path.as_str()), "after {chain} (read-only: {read_only})");
            let counted = c.run(id + 2, "SELECT count(*) FROM zz_ct").await;
            assert_eq!(cell(&counted).as_deref(), Some("4"), "after {chain} (read-only: {read_only})");
        }
        if read_only {
            // The chained transaction keeps the block's read-only characteristic.
            let DbEvent::Failed { error, .. } = c.run(9, "INSERT INTO zz_ct VALUES (5)").await else {
                panic!("a write ran")
            };
            assert!(error.raw().contains("read-only"), "{error:?}");
        }
        assert!(matches!(c.run(10, "ROLLBACK").await, DbEvent::Done { .. }));
    }
    let sent = proxy.sent();
    let blocks = pg_proxy::check_wire(&sent, "zz_ct");
    assert!(blocks >= 6, "{blocks} blocks: {sent:#?}");
}

/// Whether the startup option applied is told by where the path comes from, not
/// by its value alone. A database whose default path is exactly the tab's (as a pooled
/// connection may carry another client's `set_config(…, false)`) fooled the check behind a pooler
/// that drops the option: the session took the value as its own and set nothing per
/// transaction. Now `pg_settings.source` must say `client`: behind the proxy the session sets the
/// path in each transaction; connected directly, the option applied and nothing more is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_the_client_did_not_set_is_not_taken_as_applied() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("a_path_the_client_did_not_set_is_not_taken_as_applied") else { return };
    let pid = std::process::id();
    let db = format!("zz_srcdb_{pid}");
    // A capital: the server quotes it in the value as the session's option does.
    let schema = format!("zz_Src_{pid}");
    let _db_guard = DatabaseGuard { url: url.clone(), name: db.clone() };
    pg_clean::run_fresh(&url, &format!("CREATE DATABASE {db}")).unwrap();
    // The database's default: the very value the session asks for.
    let default = format!("ALTER DATABASE {db} SET search_path TO \"{schema}\", public");
    pg_clean::run_fresh(&url, &default).unwrap();
    let ctx = SessionContext { database: Some(db.clone()), schema: Some(schema.clone()) };
    // Every event up to the session's `Context`: whether it said `ContextPerTransaction`.
    async fn per_transaction(c: &mut Conn) -> bool {
        let mut seen = false;
        loop {
            match c.wait(|_| true, 10).await {
                DbEvent::ContextPerTransaction => seen = true,
                DbEvent::Context { .. } => return seen,
                _ => {}
            }
        }
    }
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut pooled = Conn::open_in(&proxy.url(&url), SessionRole::Query, false, ctx.clone()).await;
    assert!(per_transaction(&mut pooled).await, "behind the pooler the path is set per transaction");
    assert!(matches!(pooled.run(1, "SELECT 1").await, DbEvent::Page { .. }));
    drop(pooled);
    let sent = proxy.sent();
    assert!(sent.iter().any(|s| format!("{s:?}").contains("SET LOCAL search_path")), "{sent:#?}");
    let mut direct = Conn::open_in(&url, SessionRole::Query, false, ctx).await;
    assert!(!per_transaction(&mut direct).await, "connected directly the option applied");
}

/// Behind a pooler, in a session with a schema of its own, a
/// statement that cannot run in a transaction block (`VACUUM`, `CREATE INDEX CONCURRENTLY`) and a
/// procedure that commits are still sent as they are, and the server refuses them in the
/// transaction that sets the path: that failure is `NeedsNoTransaction` (the UI says why and how to
/// run it), and nothing is left open. The same statement in the user's own block is a plain server
/// error; connected directly (the option applied) it runs.
#[tokio::test(flavor = "multi_thread")]
async fn behind_a_pooler_a_statement_that_needs_no_transaction_says_so() {
    use datarig_core::driver::SessionContext;
    let Some(url) = pg_url("behind_a_pooler_a_statement_that_needs_no_transaction_says_so") else { return };
    let pid = std::process::id();
    let schema = format!("zz_notx_{pid}");
    let _guard = SchemaGuard::new(&url, &schema);
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.zz_nt (x int)"),
        format!("CREATE PROCEDURE {schema}.zz_commits() LANGUAGE plpgsql AS $$ BEGIN COMMIT; END $$"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let ctx = SessionContext { database: None, schema: Some(schema.clone()) };
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut c = Conn::open_in(&proxy.url(&url), SessionRole::Query, false, ctx.clone()).await;
    c.wait(|e| matches!(e, DbEvent::ContextPerTransaction), 10).await;
    let needs = |ev: &DbEvent| matches!(ev, DbEvent::Failed { error: DbError::NeedsNoTransaction(m), cancelled: false, .. } if m.starts_with("ERROR"));
    for (id, sql) in [
        (1, "VACUUM zz_nt".to_string()),
        (2, format!("CREATE INDEX CONCURRENTLY zz_nt_i_{pid} ON zz_nt (x)")),
        (3, "CALL zz_commits()".to_string()),
    ] {
        let ev = c.run(id, &sql).await;
        assert!(needs(&ev), "{sql}: {ev:?}");
    }
    // Nothing stays open: the next statement runs.
    assert_eq!(cell(&c.run(4, "SELECT count(*) FROM zz_nt").await).as_deref(), Some("0"));
    // In the user's own block the server says the same, as a plain error.
    assert!(matches!(c.run(5, "BEGIN").await, DbEvent::Done { .. }));
    let ev = c.run(6, "VACUUM zz_nt").await;
    assert!(matches!(&ev, DbEvent::Failed { error: DbError::Server(_), .. }), "{ev:?}");
    assert!(matches!(c.run(7, "ROLLBACK").await, DbEvent::Done { .. }));
    drop(c);
    // Connected directly the option applied: it runs.
    let mut d = Conn::open_in(&url, SessionRole::Query, false, ctx).await;
    assert!(matches!(d.run(1, "VACUUM zz_nt").await, DbEvent::Done { .. }));
    assert!(matches!(d.run(2, "CALL zz_commits()").await, DbEvent::Done { .. }));
}

/// The statement cache off (a profile behind a pooler in transaction mode):
/// runs outside and inside the user's block, of new and repeated statements, a table's row
/// type (a type lookup) and a statement without rows the lexer does not know leave no prepared
/// statement on the connection; with the cache on the same runs keep theirs.
#[tokio::test(flavor = "multi_thread")]
async fn statement_cache_off_leaves_no_prepared_statement() {
    let Some(url) = pg_url("statement_cache_off_leaves_no_prepared_statement") else { return };
    for cache in [false, true] {
        let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
        let (tx, rx) = unbounded_channel();
        let o = opts(SessionRole::Query).statement_cache(cache);
        let mut c = Conn { session: PgDriver.connect(&cfg, SessionRole::Query, o, tx), rx };
        c.wait(|e| matches!(e, DbEvent::Connected), 10).await;
        // `DEALLOCATE` is not one the lexer knows returns no rows: it takes the prepared path.
        let runs = [
            "DEALLOCATE ALL",
            "SELECT id FROM shop.users ORDER BY id LIMIT 3",
            "SELECT id FROM shop.users ORDER BY id LIMIT 3",
            "SELECT u FROM shop.users u ORDER BY u.id LIMIT 2",
            "SELECT pg_catalog.pg_sleep(0)",
            "BEGIN",
            "DEALLOCATE ALL",
            "SELECT id FROM shop.products ORDER BY id LIMIT 3",
            "SELECT u FROM shop.orders u ORDER BY u.id LIMIT 2",
            "COMMIT",
            "VALUES (1), (2)",
        ];
        for (i, sql) in runs.into_iter().enumerate() {
            let ev = c.run(i as u64 + 1, sql).await;
            assert!(!matches!(ev, DbEvent::Failed { .. }), "cache {cache}: {sql}: {ev:?}");
        }
        let DbEvent::Page { rows, .. } = c.run(99, "SELECT count(*) FROM pg_catalog.pg_prepared_statements").await
        else {
            panic!()
        };
        let left = rows[0][0].as_deref().unwrap_or_default().to_string();
        if cache {
            assert_ne!(left, "0", "the cache keeps what it prepared");
        } else {
            assert_eq!(left, "0", "nothing may outlive its transaction with the cache off");
        }
    }
}

/// Through a dialer (an SSH tunnel), every connection goes through it: the
/// query session (paging as usual), its cancel request, the cancel that closing it sends, a
/// metadata session and a test connection. Counted by the dialer itself.
#[tokio::test(flavor = "multi_thread")]
async fn sessions_cancels_and_tests_go_through_the_dialer() {
    let Some(url) = pg_url("sessions_cancels_and_tests_go_through_the_dialer") else { return };
    let counting = Arc::new(TcpDialer::default());
    let through = || Some(DialerRef(counting.clone() as Arc<dyn Dialer>));
    let dials = || counting.dials.load(std::sync::atomic::Ordering::SeqCst);
    let tag = format!("dial{}", std::process::id());
    let cfg = url_profile(&url);
    let open = |tag: &str| {
        let (tx, rx) = unbounded_channel();
        let o = ConnectOptions::new(PAGE, SessionRole::Query, tag).dialer(through());
        Conn { session: PgDriver.connect(&cfg, SessionRole::Query, o, tx), rx }
    };
    let mut q = open(&tag);
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    assert_eq!(dials(), 1, "the session's connection");
    let mut obs = Conn::open(&url, SessionRole::Query).await;

    let DbEvent::Page { rows, more: true, .. } = q.run(1, "SELECT g FROM generate_series(1, 1200) g").await else {
        panic!("first page")
    };
    assert_eq!(rows.len(), PAGE);
    q.session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, .. } = q.wait(|e| matches!(e, DbEvent::Page { id: 1, .. }), 10).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some(&*(PAGE + 1).to_string()));

    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec!["SELECT pg_sleep(60)".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    started(&mut obs, &tag).await;
    let t0 = Instant::now();
    q.session.cancel();
    let ev = q.wait(|e| matches!(e, DbEvent::Failed { id: 2, .. }), 10).await;
    assert!(matches!(ev, DbEvent::Failed { cancelled: true, .. }), "{ev:?}");
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(dials(), 2, "the cancel request dialed");

    // Closing the session while it runs cancels the statement through the dialer too. (Waited
    // for by its own text: the cancelled one may still show as active for a moment.)
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 3,
        statements: vec!["SELECT pg_sleep(61)".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let mut n = 20_000;
    while !active_queries(&mut obs, n, &tag).await.iter().any(|t| t.contains("pg_sleep(61)")) {
        n += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let Conn { session, .. } = q;
    let t0 = Instant::now();
    session.close();
    let mut n = 10_000;
    while !active_queries(&mut obs, n, &tag).await.is_empty() {
        n += 1;
        assert!(t0.elapsed() < Duration::from_secs(10), "still running {:?} after close", t0.elapsed());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(dials(), 3, "closing sent its cancel through the dialer");

    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Meta, &tag).dialer(through());
    let mut meta = Conn { session: PgDriver.connect(&cfg, SessionRole::Meta, o, tx), rx };
    let DbEvent::Schemas(Ok(schemas)) = meta.wait(|e| matches!(e, DbEvent::Schemas(_)), 10).await else {
        panic!("schemas")
    };
    assert!(schemas.contains(&"shop".to_string()));
    assert_eq!(dials(), 4);
    PgDriver.ping(&cfg, Duration::from_secs(5), through()).await.expect("test connection");
    assert_eq!(dials(), 5);
}

/// Terminates the backends of the query session tagged `tag` on a fresh connection when it
/// goes out of scope (also when an assertion fails): a statement a test left running ends.
struct Backends {
    url: String,
    tag: String,
}

impl Backends {
    fn new(url: &str, tag: &str) -> Self {
        Self { url: url.to_string(), tag: tag.to_string() }
    }
}

impl Drop for Backends {
    fn drop(&mut self) {
        let sql = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{}'",
            self.tag
        );
        if let Err(e) = pg_clean::run_fresh(&self.url, &sql) {
            let _ = writeln!(std::io::stderr(), "warning: {sql}: {e}");
        }
    }
}

/// What a [`CancelDial`] does with the dials after the session's own: its cancel requests.
#[derive(Clone, Copy)]
enum LaterDials {
    /// Refused at once.
    Refuse,
    /// Never answered.
    Hang,
    /// Connected, but closing the stream's write side fails once the request is written (an
    /// SSH channel the far end already closed).
    ShutdownFails,
    /// Connected, but closing the stream's write side never ends (an SSH channel whose end of
    /// file cannot be queued).
    ShutdownHangs,
    /// Connected, after a second (a slow tunnel).
    Slow,
    /// Connected at once, but what is written reaches the server a second later (a slow
    /// tunnel's far end).
    SlowWrite,
}

/// A dialer that gives the session its connection and treats every later dial (a cancel
/// request) as `later` says. The session's stream can be stalled: nothing it receives is read
/// any more, so a request in flight never ends by itself.
struct CancelDial {
    tcp: TcpDialer,
    dials: std::sync::atomic::AtomicUsize,
    later: LaterDials,
    stalled: Arc<std::sync::atomic::AtomicBool>,
}

impl Dialer for CancelDial {
    fn dial(
        &self,
        host: &str,
        port: u16,
    ) -> futures::future::BoxFuture<'static, Result<datarig_core::transport::BoxedStream, DialError>> {
        use datarig_core::transport::BoxedStream;
        let first = self.dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        match (first, self.later) {
            (true, _) => {
                let (dial, stalled) = (self.tcp.dial(host, port), self.stalled.clone());
                Box::pin(async move { dial.await.map(|inner| Box::new(Stalling { inner, stalled }) as BoxedStream) })
            }
            (false, LaterDials::Refuse) => Box::pin(async { Err(DialError::NotOpen) }),
            (false, LaterDials::Hang) => Box::pin(std::future::pending()),
            (false, LaterDials::Slow) => {
                let dial = self.tcp.dial(host, port);
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    dial.await
                })
            }
            (false, LaterDials::SlowWrite) => {
                let dial = self.tcp.dial(host, port);
                Box::pin(async move {
                    let late = Box::pin(tokio::time::sleep(Duration::from_secs(1)));
                    dial.await.map(|inner| Box::new(LateWrites { inner, late }) as BoxedStream)
                })
            }
            (false, later @ (LaterDials::ShutdownFails | LaterDials::ShutdownHangs)) => {
                let (dial, hangs) = (self.tcp.dial(host, port), matches!(later, LaterDials::ShutdownHangs));
                Box::pin(async move { dial.await.map(|inner| Box::new(FailingShutdown(inner, hangs)) as BoxedStream) })
            }
        }
    }
}

/// A stream whose reads stop while `stalled` is set (they never resume: the test ends there).
struct Stalling {
    inner: datarig_core::transport::BoxedStream,
    stalled: Arc<std::sync::atomic::AtomicBool>,
}

impl tokio::io::AsyncRead for Stalling {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.stalled.load(std::sync::atomic::Ordering::SeqCst) {
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Stalling {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A stream whose first write goes out once `late` is over.
struct LateWrites {
    inner: datarig_core::transport::BoxedStream,
    late: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl tokio::io::AsyncRead for LateWrites {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for LateWrites {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::ready!(self.late.as_mut().poll(cx));
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A stream whose write side cannot be closed: closing it fails, or never ends (`.1`).
struct FailingShutdown(datarig_core::transport::BoxedStream, bool);

impl tokio::io::AsyncRead for FailingShutdown {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for FailingShutdown {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.1 {
            true => std::task::Poll::Pending,
            false => std::task::Poll::Ready(Err(std::io::Error::other("the channel is closed"))),
        }
    }
}

/// A query session tagged `tag` through a [`CancelDial`] (`later`), its stall switch, and an
/// observer session.
async fn open_cancel_dial(url: &str, tag: &str, later: LaterDials) -> (Conn, Arc<std::sync::atomic::AtomicBool>, Conn) {
    let stalled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dialer = CancelDial { tcp: TcpDialer::default(), dials: Default::default(), later, stalled: stalled.clone() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Query, tag).dialer(Some(DialerRef(Arc::new(dialer))));
    let mut q = Conn { session: PgDriver.connect(&url_profile(url), SessionRole::Query, o, tx), rx };
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    (q, stalled, Conn::open(url, SessionRole::Query).await)
}

/// A statement that never ends by itself and writes to the client now and then (so the server
/// finds a closed connection soon).
const ENDLESS_NOTICES: &str = "DO $$ BEGIN LOOP RAISE NOTICE 'tick'; PERFORM pg_sleep(0.05); END LOOP; END $$";

/// Start `sql` on `q` (tagged `tag`) and wait until the server runs it.
async fn start(q: &Conn, obs: &mut Conn, tag: &str, sql: &str) {
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![sql.into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    started(obs, tag).await;
}

/// Every event until the session ends (its channel closes), within `secs`.
async fn until_ended(q: &mut Conn, secs: u64) -> Vec<DbEvent> {
    let mut seen = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(secs), q.rx.recv()).await {
            Ok(Some(ev)) => seen.push(ev),
            Ok(None) => return seen,
            Err(_) => panic!("the session neither ended nor said why: {seen:?}"),
        }
    }
}

/// The session ended with exactly one answer `answered` to request `id` and then `Lost` with a
/// cancel that was not sent, for `why`.
fn ended_unsent(seen: &[DbEvent], answered: impl Fn(&DbEvent) -> bool, why: impl Fn(&DbError) -> bool) {
    let answers = seen.iter().filter(|e| answered(e)).count();
    assert_eq!(answers, 1, "{seen:?}");
    match seen.last() {
        Some(DbEvent::Lost { error: DbError::CancelNotTaken(CancelFailure::NotSent(w)) }) => assert!(why(w), "{w:?}"),
        other => panic!("{other:?} in {seen:?}"),
    }
}

/// Wait (at most 10s after `t0`) until the session tagged `tag` runs nothing on the server.
async fn ended_on_server(obs: &mut Conn, tag: &str, t0: Instant) {
    let mut n = 50_000;
    while !active_queries(obs, n, tag).await.is_empty() {
        n += 1;
        assert!(t0.elapsed() < Duration::from_secs(10), "still running {:?} after", t0.elapsed());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn run_failed_cancelled(e: &DbEvent) -> bool {
    matches!(e, DbEvent::Page { id: 1, .. } | DbEvent::Done { id: 1, .. } | DbEvent::Failed { id: 1, .. })
}

/// A cancel request that cannot reach the server is said, never swallowed: the run ends
/// cancelled (one terminal event, a cancel), the session closes its connection and reports
/// itself lost with that reason. This statement writes to the client, so the server notices
/// the closed connection and ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_that_cannot_reach_the_server_closes_the_session_and_says_so() {
    let Some(url) = pg_url("a_cancel_that_cannot_reach_the_server_closes_the_session_and_says_so") else { return };
    let tag = format!("unsent{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::Refuse).await;
    start(&q, &mut obs, &tag, ENDLESS_NOTICES).await;
    let t0 = Instant::now();
    q.session.cancel();
    let seen = until_ended(&mut q, 10).await;
    assert!(seen.iter().any(|e| matches!(e, DbEvent::Failed { id: 1, cancelled: true, .. })), "{seen:?}");
    ended_unsent(&seen, run_failed_cancelled, |w| *w == DbError::Transport(DialError::NotOpen));
    ended_on_server(&mut obs, &tag, t0).await;
}

/// A cancel whose dial never answers is given up within the cancel's own bound (10 s): the
/// session then closes and says the cancel was not sent, with that reason.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_whose_dial_never_answers_is_given_up_within_its_bound() {
    let Some(url) = pg_url("a_cancel_whose_dial_never_answers_is_given_up_within_its_bound") else { return };
    let tag = format!("unsenthang{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::Hang).await;
    start(&q, &mut obs, &tag, ENDLESS_NOTICES).await;
    let t0 = Instant::now();
    q.session.cancel();
    let seen = until_ended(&mut q, 15).await;
    assert!(t0.elapsed() < Duration::from_secs(12), "{:?}", t0.elapsed());
    ended_unsent(&seen, run_failed_cancelled, |w| {
        matches!(w, DbError::NoAnswer(_) | DbError::Transport(DialError::Timeout(_)))
    });
}

/// A statement that catches a cancel and then sleeps 12 s. PostgreSQL 17 and older signal the
/// backend twice for one cancel request (the process, then its process group): when the second
/// signal comes after the first was caught, it stops the handler's sleep. The outer block catches
/// that one and sleeps the same way, so the statement ends after a cancel either way.
const CATCHES_A_CANCEL: &str = "DO $$ BEGIN \
    BEGIN PERFORM pg_sleep(30); EXCEPTION WHEN query_canceled THEN PERFORM pg_sleep(12); END; \
    EXCEPTION WHEN query_canceled THEN PERFORM pg_sleep(12); END $$";

/// A cancel is sent once it is written and flushed: a stream whose write side then cannot be
/// closed (an SSH channel already closed, or one whose end of file never goes out) is never
/// taken for a cancel that was not sent, and the session works on. The statement here catches
/// the cancel and runs on past the cancel's own bound (10 s), so a cancel wrongly taken for one
/// not sent would close the session while it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_written_is_sent_even_when_its_stream_cannot_be_shut_down() {
    let Some(url) = pg_url("a_cancel_written_is_sent_even_when_its_stream_cannot_be_shut_down") else { return };
    for (name, later) in [("fails", LaterDials::ShutdownFails), ("hangs", LaterDials::ShutdownHangs)] {
        let tag = format!("sentshut{name}{}", std::process::id());
        let _backends = Backends::new(&url, &tag);
        let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, later).await;
        start(&q, &mut obs, &tag, CATCHES_A_CANCEL).await;
        // It sleeps, so the blocks (and their handlers) are entered: a cancel before that is not
        // caught, and the run would fail instead of ending.
        q.session.cancel();
        let ev = q
            .wait(
                |e| matches!(e, DbEvent::Done { id: 1, .. } | DbEvent::Failed { id: 1, .. } | DbEvent::Lost { .. }),
                20,
            )
            .await;
        assert!(matches!(ev, DbEvent::Done { .. }), "{name}: the cancel was taken, caught, and the run ended: {ev:?}");
        let late = q.rx.try_recv();
        assert!(!matches!(late, Ok(DbEvent::Lost { .. })), "{name}: {late:?}");
        let DbEvent::Page { rows, .. } = q.run(2, "SELECT 42").await else { panic!("{name}: the session works on") };
        assert_eq!(rows[0][0].as_deref(), Some("42"));
    }
}

/// What a cancel that was not sent leaves on the server is unknown: a statement outside a
/// transaction block may run to its end and commit after the session closed. This pins that
/// the app never claims otherwise: the row a silent `INSERT` writes is there afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_whose_cancel_was_not_sent_may_still_commit() {
    let Some(url) = pg_url("a_write_whose_cancel_was_not_sent_may_still_commit") else { return };
    let pid = std::process::id();
    let (tag, table) = (format!("unsentwrite{pid}"), format!("public.it_unsent_{pid}"));
    let _table = pg_clean::TableGuard::new(&url, &[&table]);
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {table} (x int)")).expect("create");
    let _backends = Backends::new(&url, &tag);
    let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::Refuse).await;
    start(&q, &mut obs, &tag, &format!("INSERT INTO {table} SELECT 1 FROM pg_sleep(2)")).await;
    let t0 = Instant::now();
    q.session.cancel();
    let seen = until_ended(&mut q, 10).await;
    ended_unsent(&seen, run_failed_cancelled, |_| true);
    let mut n = 60_000;
    loop {
        let DbEvent::Page { rows, .. } = obs.run(n, &format!("SELECT count(*) FROM {table}")).await else {
            panic!("count")
        };
        if rows[0][0].as_deref() == Some("1") {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "the write never committed: {rows:?}");
        n += 1;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A run of several statements ends so too when the cancel of a later statement, which runs, is
/// not sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_not_sent_ends_a_run_of_several_statements_once() {
    let Some(url) = pg_url("a_cancel_not_sent_ends_a_run_of_several_statements_once") else { return };
    let tag = format!("unsentsteps{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::Refuse).await;
    let statements = vec!["SELECT 1".into(), "SELECT pg_sleep(30)".into()];
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements,
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    started(&mut obs, &tag).await;
    q.session.cancel();
    let seen = until_ended(&mut q, 10).await;
    assert!(seen.iter().any(|e| matches!(e, DbEvent::Failed { id: 1, cancelled: true, .. })), "{seen:?}");
    ended_unsent(&seen, run_failed_cancelled, |w| *w == DbError::Transport(DialError::NotOpen));
}

/// A dialer that gives the session its connection and refuses every later dial (a cancel
/// request) once it is told to.
struct RefusesWhenTold {
    tcp: TcpDialer,
    dials: Arc<std::sync::atomic::AtomicUsize>,
    told: Arc<tokio::sync::Notify>,
}

impl Dialer for RefusesWhenTold {
    fn dial(
        &self,
        host: &str,
        port: u16,
    ) -> futures::future::BoxFuture<'static, Result<datarig_core::transport::BoxedStream, DialError>> {
        if self.dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            return self.tcp.dial(host, port);
        }
        let told = self.told.clone();
        Box::pin(async move {
            told.notified().await;
            Err(DialError::NotOpen)
        })
    }
}

/// A cancel asked between a statement's parse and its run, whose dial fails after that: nothing
/// ran at the server that it could not stop. The run ends cancelled, once, no later statement of
/// it is sent, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_not_sent_between_a_parse_and_its_run_ends_the_run_alone() {
    let Some(url) = pg_url("a_cancel_not_sent_between_a_parse_and_its_run_ends_the_run_alone") else { return };
    let tag = format!("unsentgap{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let (dials, told) = (Arc::new(std::sync::atomic::AtomicUsize::new(0)), Arc::new(tokio::sync::Notify::new()));
    let dialer = RefusesWhenTold { tcp: TcpDialer::default(), dials: dials.clone(), told: told.clone() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Query, &tag).dialer(Some(DialerRef(Arc::new(dialer))));
    let mut q = Conn { session: PgDriver.connect(&url_profile(&proxy.url(&url)), SessionRole::Query, o, tx), rx };
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;

    let before = proxy.pages_asked();
    let several = ["SELECT 1 AS zz_first", "SELECT 3 AS zz_gap, pg_sleep(30)", "SELECT 1 AS zz_last"];
    cancel_after_parse(&proxy, &q, run_of(1, &several, TxRule::Auto)).await;
    let mut events = Vec::new();
    while !events.iter().any(|e| matches!(e, DbEvent::Failed { .. })) {
        match tokio::time::timeout(Duration::from_secs(10), q.rx.recv()).await {
            Ok(Some(ev)) => events.push(ev),
            other => panic!("{other:?} after {events:?}"),
        }
    }
    // The run is over; only now the cancel fails.
    told.notify_one();
    events.extend(q.marked().await);
    assert!(
        matches!(answer(&events), DbEvent::Failed { id: 1, error: DbError::Cancelled, cancelled: true }),
        "{events:?}"
    );
    assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 2, "the cancel was tried");
    assert_eq!(proxy.pages_asked() - before, 1, "only the first statement ran");
    for id in [2, 3] {
        assert_eq!(q.value(id, "SELECT 42").await, "42", "the session goes on");
    }
}

/// Every other request a cancel stops gets its one answer before the session reports the
/// cancel that was not sent: a page fetch fails cancelled, a count and the allowlist's
/// question answer `Cancelled`, alone and in an open portal's transaction. (The session's
/// stream is stalled, so the request never ends by itself.)
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_not_sent_answers_a_fetch_a_count_and_a_check_once() {
    let Some(url) = pg_url("a_cancel_not_sent_answers_a_fetch_a_count_and_a_check_once") else { return };
    let rows = "SELECT g FROM generate_series(1, 1200) g";
    let cases: [(&str, bool, DbCommand); 5] = [
        ("fetch", true, DbCommand::FetchMore { id: 1 }),
        ("count", false, DbCommand::Count { id: 2, sql: rows.into(), limit: None }),
        ("countin", true, DbCommand::Count { id: 2, sql: rows.into(), limit: None }),
        ("check", false, DbCommand::CheckRepeat { id: 2, sql: rows.into() }),
        ("checkin", true, DbCommand::CheckRepeat { id: 2, sql: rows.into() }),
    ];
    for (name, portal, cmd) in cases {
        let tag = format!("unsent{name}{}", std::process::id());
        let _backends = Backends::new(&url, &tag);
        let (mut q, stalled, _obs) = open_cancel_dial(&url, &tag, LaterDials::Refuse).await;
        if portal {
            let DbEvent::Page { more: true, .. } = q.run(1, rows).await else { panic!("{name}: a first page") };
        }
        stalled.store(true, std::sync::atomic::Ordering::SeqCst);
        q.session.send(cmd);
        // The request is in flight (and stays so) when the cancel is asked.
        tokio::time::sleep(Duration::from_millis(300)).await;
        q.session.cancel();
        let seen = until_ended(&mut q, 10).await;
        let answer = |e: &DbEvent| match name {
            "fetch" => matches!(e, DbEvent::Failed { id: 1, error: DbError::Cancelled, cancelled: true }),
            "count" | "countin" => matches!(e, DbEvent::Counted { id: 2, result: Err(DbError::Cancelled), .. }),
            _ => matches!(e, DbEvent::RepeatChecked { id: 2, result: Err(DbError::Cancelled) }),
        };
        ended_unsent(&seen, answer, |w| *w == DbError::Transport(DialError::NotOpen));
    }
}

/// Closing a session whose cancel request cannot reach the server closes its connection,
/// never leaving it read on in the background: this statement writes to the client, so the
/// server notices and ends it.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_session_whose_cancel_cannot_reach_the_server_stops_the_statement() {
    let Some(url) = pg_url("closing_a_session_whose_cancel_cannot_reach_the_server_stops_the_statement") else {
        return;
    };
    let tag = format!("unsentclose{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::Refuse).await;
    start(&q, &mut obs, &tag, ENDLESS_NOTICES).await;
    let t0 = Instant::now();
    q.session.close();
    ended_on_server(&mut obs, &tag, t0).await;
}

/// A dialer that cannot give a stream fails the connect with its reason, and a session whose
/// server is not one TCP host is refused before anything is dialed.
#[tokio::test(flavor = "multi_thread")]
async fn a_dial_that_fails_fails_the_connect() {
    struct Closed;
    impl Dialer for Closed {
        fn dial(
            &self,
            _: &str,
            _: u16,
        ) -> futures::future::BoxFuture<'static, Result<datarig_core::transport::BoxedStream, DialError>> {
            Box::pin(async { Err(DialError::NotOpen) })
        }
    }
    let closed = Some(DialerRef(Arc::new(Closed) as Arc<dyn Dialer>));
    let cfg = ConnectionConfig::test_db();
    let (tx, mut rx) = unbounded_channel();
    let _s = PgDriver.connect(&cfg, SessionRole::Query, opts(SessionRole::Query).dialer(closed.clone()), tx);
    match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
        Ok(Some(DbEvent::ConnectFailed { error: DbError::Transport(DialError::NotOpen), auth: false })) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(
        PgDriver.ping(&cfg, Duration::from_secs(5), closed.clone()).await,
        Err(PingError::Failed(DbError::Transport(DialError::NotOpen)))
    );
    let two = ConnectionConfig { dsn: Some("postgres://u@a,b/db".into()), ..ConnectionConfig::test_db() };
    match PgDriver.ping(&two, Duration::from_secs(5), closed).await {
        Err(PingError::Failed(DbError::Settings(f))) => assert!(f.detail.contains("several hosts"), "{f:?}"),
        other => panic!("{other:?}"),
    }
}

// ── results not held (`PagingMode::NoHold`) ───────────────────────────────

/// What the server shows of the session tagged `tag`: its state in `pg_stat_activity` (`idle`,
/// `idle in transaction`, …) and how many locks it holds or waits for in `pg_locks`.
async fn server_view(observer: &mut Conn, id: u64, tag: &str) -> (String, String) {
    let sql = format!(
        "SELECT a.state, (SELECT count(*) FROM pg_catalog.pg_locks l WHERE l.pid = a.pid) \
         FROM pg_catalog.pg_stat_activity a WHERE a.application_name = 'datarig-q-{tag}'"
    );
    let DbEvent::Page { rows, .. } = observer.run(id, &sql).await else { panic!("pg_stat_activity") };
    assert_eq!(rows.len(), 1, "one session tagged {tag}: {rows:?}");
    (rows[0][0].clone().unwrap_or_default(), rows[0][1].clone().unwrap_or_default())
}

/// Run `ALTER TABLE` on `table` from `migration` as a deploy would, giving up after a short
/// `lock_timeout`; whether it went through (`Err` with the server's message when it did not).
async fn alter_quickly(migration: &mut Conn, id: u64, table: &str, column: &str) -> Result<(), String> {
    let statements = vec![
        "BEGIN".to_string(),
        "SET LOCAL lock_timeout = '500ms'".to_string(),
        format!("ALTER TABLE {table} ADD COLUMN {column} int"),
        "COMMIT".to_string(),
    ];
    migration.session.send(DbCommand::Execute {
        max_rows: None,
        id,
        statements,
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    match migration.result(id).await {
        DbEvent::Done { .. } => Ok(()),
        DbEvent::Failed { error, .. } => {
            assert!(matches!(migration.run(id + 1, "ROLLBACK").await, DbEvent::Done { .. }));
            Err(error.raw().to_string())
        }
        ev => panic!("{ev:?}"),
    }
}

/// By default nothing of a result stays on the server: its first page comes with the portal
/// and its transaction already ended (`Released` right before the page, no `TxOpen`), so the
/// session is idle (not idle in transaction) and holds no lock while the page is on screen, and
/// a deploy's `ALTER TABLE` with a short `lock_timeout` goes through. The next page runs the
/// statement again (`Resume`), continues after the rows shown, and leaves nothing either; the
/// last page is not released (nothing was left to release).
#[tokio::test(flavor = "multi_thread")]
async fn a_result_not_held_leaves_no_lock_and_no_transaction() {
    let Some(url) = pg_url("a_result_not_held_leaves_no_lock_and_no_transaction") else { return };
    let tag = format!("nohold{}", std::process::id());
    let table = format!("public.it_nohold_{}", std::process::id());
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let create = format!("CREATE TABLE {table} AS SELECT g AS x FROM generate_series(1, 1200) g");
    assert!(matches!(obs.run(1, &create).await, DbEvent::Done { .. }));
    let sql = format!("SELECT x FROM {table} ORDER BY x");
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![sql.clone()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    });
    let mut events = Vec::new();
    loop {
        let ev = q.wait(|_| true, 30).await;
        let page = matches!(ev, DbEvent::Page { id: 1, .. } | DbEvent::Failed { id: 1, .. });
        events.push(ev);
        if page {
            break;
        }
    }
    assert!(matches!(events[..], [.., DbEvent::Released { id: 1 }, DbEvent::Page { more: true, .. }]), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, DbEvent::TxOpen(true))), "never reported open: {events:?}");
    let DbEvent::Page { rows, .. } = events.last().unwrap() else { unreachable!() };
    assert_eq!((rows.len(), rows[0][0].as_deref(), rows[PAGE - 1][0].as_deref()), (PAGE, Some("1"), Some("500")));
    assert_eq!(server_view(&mut obs, 2, &tag).await, ("idle".to_string(), "0".to_string()), "nothing held");
    let mut migration = Conn::open(&url, SessionRole::Query).await;
    assert_eq!(alter_quickly(&mut migration, 1, &table, "y").await, Ok(()), "the deploy is not blocked");
    // The next page: the statement again, after the 500 rows shown.
    q.session.send(DbCommand::Resume {
        max_rows: None,
        id: 2,
        sql: sql.clone(),
        skip: 500,
        paging: PagingMode::NoHold,
    });
    let released = q.wait(|e| matches!(e, DbEvent::Released { .. } | DbEvent::Page { .. }), 30).await;
    assert!(matches!(released, DbEvent::Released { id: 2 }), "{released:?}");
    let DbEvent::Page { columns: Some(_), rows, more: true, .. } = q.result(2).await else { panic!("page 2") };
    assert_eq!((rows[0][0].as_deref(), rows[PAGE - 1][0].as_deref()), (Some("501"), Some("1000")));
    assert_eq!(server_view(&mut obs, 3, &tag).await, ("idle".to_string(), "0".to_string()));
    assert_eq!(alter_quickly(&mut migration, 3, &table, "z").await, Ok(()));
    // The last page ends the result: nothing to release.
    q.session.send(DbCommand::Resume { max_rows: None, id: 3, sql, skip: 1000, paging: PagingMode::NoHold });
    let DbEvent::Page { rows, more: false, .. } = q.result(3).await else { panic!("the last page") };
    assert_eq!((rows.len(), rows[199][0].as_deref()), (200, Some("1200")));
    let events = q.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Released { .. } | DbEvent::TxOpen(true))), "{events:?}");
    assert_eq!(server_view(&mut obs, 4, &tag).await, ("idle".to_string(), "0".to_string()));
}

/// `PagingMode::Hold` is the behaviour before no-hold became the default: the portal stays
/// open in a transaction of its own, which holds `ACCESS SHARE` on the table, so a deploy's
/// `ALTER TABLE` waits and gives up at its `lock_timeout`; once the portal closes it goes
/// through.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_result_keeps_its_transaction_and_lock_until_closed() {
    let Some(url) = pg_url("a_held_result_keeps_its_transaction_and_lock_until_closed") else { return };
    let tag = format!("hold{}", std::process::id());
    let table = format!("public.it_hold_{}", std::process::id());
    let _guard = pg_clean::TableGuard::new(&url, &[&table]);
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let create = format!("CREATE TABLE {table} AS SELECT g AS x FROM generate_series(1, 1200) g");
    assert!(matches!(obs.run(1, &create).await, DbEvent::Done { .. }));
    let sql = format!("SELECT x FROM {table} ORDER BY x");
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![sql],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    q.wait(|e| matches!(e, DbEvent::TxOpen(true)), 10).await;
    let DbEvent::Page { more: true, .. } = q.result(1).await else { panic!("a page with more") };
    let (state, locks) = server_view(&mut obs, 2, &tag).await;
    assert_eq!(state, "idle in transaction");
    assert_ne!(locks, "0", "the portal's transaction holds its locks");
    let mut migration = Conn::open(&url, SessionRole::Query).await;
    let blocked = alter_quickly(&mut migration, 1, &table, "y").await;
    assert!(blocked.as_ref().is_err_and(|e| e.contains("lock timeout")), "{blocked:?}");
    q.session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, .. } = q.result(1).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"), "fetched from the open portal");
    q.session.send(DbCommand::ClosePortal { id: 1 });
    q.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
    assert_eq!(server_view(&mut obs, 3, &tag).await, ("idle".to_string(), "0".to_string()));
    assert_eq!(alter_quickly(&mut migration, 3, &table, "y").await, Ok(()));
}

/// Inside the user's block a result is never released, whatever the paging: its portal lives
/// in the block and pages from it.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_in_the_users_block_is_held_without_hold_too() {
    let Some(url) = pg_url("a_result_in_the_users_block_is_held_without_hold_too") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(c.run(1, "BEGIN").await, DbEvent::Done { .. }));
    let sql = "SELECT g FROM generate_series(1, 1200) g";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec![sql.into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = c.result(2).await else { panic!("a page with more") };
    c.session.send(DbCommand::FetchMore { id: 2 });
    let DbEvent::Page { columns: None, rows, more: true, .. } = c.result(2).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"));
    assert!(matches!(c.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Released { .. })), "{events:?}");
}

/// On a read-only session a result not held reads in a read-only transaction, its first page
/// and the statement run again alike.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_not_held_is_read_only_on_a_read_only_session() {
    let Some(url) = pg_url("a_result_not_held_is_read_only_on_a_read_only_session") else { return };
    let mut c = Conn::open_with(&url, SessionRole::Query, true).await;
    let sql = "SELECT current_setting('transaction_read_only') FROM generate_series(1, 700)";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![sql.into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { rows, more: true, .. } = c.result(1).await else { panic!("a page") };
    assert_eq!(rows[0][0].as_deref(), Some("on"));
    c.session.send(DbCommand::Resume { max_rows: None, id: 2, sql: sql.into(), skip: 500, paging: PagingMode::NoHold });
    let DbEvent::Page { rows, more: false, .. } = c.result(2).await else { panic!("the rest") };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (200, Some("on")));
}

/// A statement that writes and returns more rows than a page, not held: its first page is
/// shown once its `COMMIT` (sent with it) succeeded, and the rest of its rows are gone with the
/// transaction (what it wrote stays). When that `COMMIT` fails (a deferred constraint) the run
/// fails, no page is shown, and the session goes on outside any transaction. A big skip (more
/// than one request of skipped rows) is ended right after its page too, before the page.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_not_held_is_shown_only_once_committed() {
    let Some(url) = pg_url("a_write_not_held_is_shown_only_once_committed") else { return };
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let create = "CREATE TEMP TABLE zz_nohold_w (x int UNIQUE DEFERRABLE INITIALLY DEFERRED)";
    assert!(matches!(c.run(1, create).await, DbEvent::Done { .. }));
    let insert = "INSERT INTO zz_nohold_w SELECT g FROM generate_series(1, 700) g RETURNING x";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec![insert.into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { rows, more: true, .. } = c.result(2).await else { panic!("a page with more") };
    assert_eq!(rows.len(), PAGE);
    let DbEvent::Page { rows, .. } = c.run(3, "SELECT count(*) FROM zz_nohold_w").await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("700"), "committed");
    let twice = "INSERT INTO zz_nohold_w SELECT 1 FROM generate_series(1, 600) RETURNING x";
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 4,
        statements: vec![twice.into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    });
    let DbEvent::Failed { error: DbError::Server(e), .. } = c.result(4).await else { panic!("the COMMIT fails") };
    assert!(e.contains("duplicate key"), "{e}");
    let DbEvent::Page { rows, .. } = c.run(5, "SELECT count(*) FROM zz_nohold_w").await else {
        panic!("the session goes on, outside any transaction")
    };
    assert_eq!(rows[0][0].as_deref(), Some("700"));
    let sql = "SELECT g FROM generate_series(1, 25000) g ORDER BY g";
    c.session.send(DbCommand::Resume {
        max_rows: None,
        id: 6,
        sql: sql.into(),
        skip: 12_000,
        paging: PagingMode::NoHold,
    });
    let DbEvent::Page { rows, more: true, .. } = c.result(6).await else { panic!("a page") };
    assert_eq!(rows[0][0].as_deref(), Some("12001"));
    let events = c.drain(150).await;
    assert!(!events.iter().any(|e| matches!(e, DbEvent::TxOpen(true))), "nothing stays open: {events:?}");
    // Ended: a statement that cannot run in a transaction block runs.
    assert!(matches!(c.run(7, "VACUUM zz_nohold_w").await, DbEvent::Done { .. }), "no transaction open");
}

// ── COPY to or from the client ──────────────────────────────────────────────

/// Ends every backend of the session tagged `tag` when it goes out of scope (also when an
/// assertion fails), so a COPY a test started never keeps running on the server.
struct TerminateGuard {
    url: String,
    tag: String,
}

impl Drop for TerminateGuard {
    fn drop(&mut self) {
        let sql = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{}'",
            self.tag
        );
        if let Err(e) = pg_clean::run_fresh(&self.url, &sql) {
            let _ = writeln!(std::io::stderr(), "warning: {sql}: {e}");
        }
    }
}

/// The answers to run `id` and the `Lost` events: read until the first of them (at most 10s),
/// then for 300ms more, so a second one would be seen.
async fn answers_to(q: &mut Conn, id: u64) -> Vec<DbEvent> {
    let mut seen = Vec::new();
    let mut deadline = Instant::now() + Duration::from_secs(10);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline.into(), q.rx.recv()).await {
        let answer = matches!(&ev, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id);
        if answer || matches!(ev, DbEvent::Lost { .. }) {
            if seen.is_empty() {
                deadline = Instant::now() + Duration::from_millis(300);
            }
            seen.push(ev);
        }
    }
    seen
}

/// Wait (at most 5s) until the server runs nothing of the session tagged `tag`.
async fn nothing_running(obs: &mut Conn, tag: &str, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut n = 100;
    loop {
        let active = active_queries(obs, n, tag).await;
        if active.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "{what}: the server still runs {active:?}");
        n += 1;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `COPY … TO STDOUT` and `COPY … FROM STDIN` (the client's side of a COPY, which the session
/// does not carry), held or not, small or large: the run gets exactly one answer, the server
/// runs nothing of it afterwards, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn copy_to_or_from_the_client_ends_the_run_and_leaves_nothing_running() {
    let Some(url) = pg_url("copy_to_or_from_the_client_ends_the_run_and_leaves_nothing_running") else { return };
    let copies = [
        "COPY (SELECT g FROM generate_series(1, 10) g) TO STDOUT",
        "COPY zz_copy TO STDOUT WITH (FORMAT csv)",
        "COPY zz_copy FROM STDIN",
        // Large enough to run for minutes if the server is left to it.
        "COPY (SELECT g, repeat('x', 200) FROM generate_series(1, 200000000) g) TO STDOUT",
    ];
    for (paging, mode) in [(PagingMode::Hold, "h"), (PagingMode::NoHold, "n")] {
        for (i, copy) in copies.iter().enumerate() {
            let tag = format!("copy{mode}{i}x{}", std::process::id());
            let _guard = TerminateGuard { url: url.clone(), tag: tag.clone() };
            let (mut q, mut obs) = tagged(&url, &tag).await;
            let create = "CREATE TEMP TABLE zz_copy AS SELECT g FROM generate_series(1, 10) g";
            assert!(matches!(q.run(1, create).await, DbEvent::Done { .. }));
            q.session.send(DbCommand::Execute {
                max_rows: None,
                id: 2,
                statements: vec![copy.to_string()],
                paging,
                tx: TxRule::Auto,
            });
            let answers = answers_to(&mut q, 2).await;
            assert_eq!(answers.len(), 1, "{copy} ({paging:?}): one answer: {answers:?}");
            assert!(
                matches!(answers[0], DbEvent::Failed { id: 2, error: DbError::CopyStdio, cancelled: false }),
                "{copy} ({paging:?}): {answers:?}"
            );
            let what = format!("{copy} ({paging:?})");
            nothing_running(&mut obs, &tag, &what).await;
            let after = q.run(3, "SELECT count(*) FROM zz_copy").await;
            let DbEvent::Page { rows, .. } = after else {
                panic!("{copy} ({paging:?}): the session goes on: {after:?}")
            };
            assert_eq!(rows[0][0].as_deref(), Some("10"), "{copy} ({paging:?}): nothing was copied in");
            // The count's own statement may still show as active for a moment after its answer.
            nothing_running(&mut obs, &tag, &what).await;
        }
    }
}

/// Below the session's own check: a COPY with the client that reaches the connection anyway
/// (sent through the client library directly) ends the connection, so the server stops it,
/// instead of the connection reading it in the background while the server goes on (or, for
/// `FROM STDIN`, both waiting for each other).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_no_request_reads_ends_the_connection() {
    let Some(url) = pg_url("a_copy_no_request_reads_ends_the_connection") else { return };
    let mut obs = Conn::open(&url, SessionRole::Query).await;
    let copies =
        ["COPY (SELECT g, repeat('x', 200) FROM generate_series(1, 200000000) g) TO STDOUT", "COPY zz_copy FROM STDIN"];
    for (i, copy) in copies.iter().enumerate() {
        let tag = format!("copyconn{i}x{}", std::process::id());
        let _guard = TerminateGuard { url: url.clone(), tag: tag.clone() };
        let mut cfg: tokio_postgres::Config = url.parse().expect("the test URL");
        cfg.application_name(format!("datarig-q-{tag}"));
        let (client, conn) = cfg.connect(tokio_postgres::NoTls).await.expect("connect");
        let conn = tokio::spawn(conn);
        client.batch_execute("CREATE TEMP TABLE zz_copy (g int)").await.expect("temp table");
        let err = client.execute(*copy, &[]).await.expect_err("nothing reads the COPY");
        let ended = tokio::time::timeout(Duration::from_secs(5), conn).await;
        let Ok(Ok(Err(why))) = ended else { panic!("{copy}: the connection ends ({err}): {ended:?}") };
        assert!(why.is_unexpected_copy(), "{copy}: the reason is the COPY: {why}");
        nothing_running(&mut obs, &tag, copy).await;
        drop(client);
    }
}

/// A COPY with the client hidden from a lexer that keeps `standard_conforming_strings` on (the
/// server, with it off, reads `\'` as a quote, so the rest is code and the `--` a comment): set
/// off for the session or only for the user's block, small or large, it is refused before it is
/// sent. Before the session read the text both ways it reached the server, and only the client
/// library's check ended it (the session was `Lost`).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_hidden_by_backslash_strings_is_refused_too() {
    let Some(url) = pg_url("a_copy_hidden_by_backslash_strings_is_refused_too") else { return };
    let hidden = |rows: u64| format!(r"COPY (SELECT g, 'a\'' FROM generate_series(1, {rows}) g) TO STDOUT -- '");
    let off = "SET standard_conforming_strings = off";
    let cases: [(&str, Vec<&str>, u64); 3] = [
        ("session", vec![off], 10),
        ("block", vec!["BEGIN", "SET LOCAL standard_conforming_strings = off"], 10),
        // Large enough to run for minutes if the server is left to it.
        ("large", vec![off], 200_000_000),
    ];
    for (i, (case, setup, rows)) in cases.iter().enumerate() {
        let tag = format!("copymiss{i}x{}", std::process::id());
        let _guard = TerminateGuard { url: url.clone(), tag: tag.clone() };
        let (mut q, mut obs) = tagged(&url, &tag).await;
        for (k, sql) in setup.iter().enumerate() {
            let ev = q.run(k as u64 + 1, sql).await;
            assert!(matches!(ev, DbEvent::Done { .. }), "{case}: {sql}: {ev:?}");
        }
        q.session.send(DbCommand::Execute {
            max_rows: None,
            id: 10,
            statements: vec![hidden(*rows)],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
        });
        let seen = answers_to(&mut q, 10).await;
        assert!(
            matches!(&seen[..], [DbEvent::Failed { id: 10, error: DbError::CopyStdio, cancelled: false }]),
            "{case}: refused, and the session goes on: {seen:?}"
        );
        nothing_running(&mut obs, &tag, case).await;
        let DbEvent::Page { rows, .. } = q.run(11, r"SELECT 'b\''").await else {
            panic!("{case}: the session goes on")
        };
        assert_eq!(rows[0][0].as_deref(), Some("b'"), "{case}: still off");
    }
}

/// A table named by a reserved word after its schema (`pg_temp.to`): the word is the table's
/// name, not where the data goes. Read as the direction, the COPY reached the server and only
/// the client library's check ended it (the session was `Lost`); it is refused before it is
/// sent, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_a_table_named_to_is_refused() {
    let Some(url) = pg_url("a_copy_of_a_table_named_to_is_refused") else { return };
    let tag = format!("copyto{}", std::process::id());
    let _guard = TerminateGuard { url: url.clone(), tag: tag.clone() };
    let (mut q, mut obs) = tagged(&url, &tag).await;
    assert!(matches!(q.run(1, r#"CREATE TEMP TABLE "to" (a int)"#).await, DbEvent::Done { .. }));
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec!["COPY pg_temp.to TO STDOUT".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let seen = answers_to(&mut q, 2).await;
    assert!(
        matches!(&seen[..], [DbEvent::Failed { id: 2, error: DbError::CopyStdio, cancelled: false }]),
        "refused, and the session goes on: {seen:?}"
    );
    nothing_running(&mut obs, &tag, "COPY pg_temp.to").await;
    let DbEvent::Page { rows, .. } = q.run(3, "SELECT count(*) FROM pg_temp.to").await else {
        panic!("the session goes on")
    };
    assert_eq!(rows[0][0].as_deref(), Some("0"));
}

// ── manual commit ────────────────────────────────────────────────

/// Manual commit: statement `i` opens a transaction when `opens[i]` and none is open
/// ([`TxStep::Open`]), else runs as it is ([`TxStep::AsIs`]).
fn manual(opens: &[bool]) -> TxRule {
    steps(&opens.iter().map(|&o| if o { TxStep::Open } else { TxStep::AsIs }).collect::<Vec<_>>())
}

/// Manual commit with these steps, no idle limit.
fn steps(steps: &[TxStep]) -> TxRule {
    TxRule::Manual { steps: steps.to_vec(), idle_timeout: None }
}

/// The id of a fetch of no result: the session answers it at once without asking the server, so
/// sent after a command its answer comes after every event of that command.
const MARK: u64 = u64::MAX;

impl Conn {
    /// Every event `cmd` brings, up to the state that follows its answer.
    async fn events_of(&mut self, cmd: DbCommand) -> Vec<DbEvent> {
        self.session.send(cmd);
        self.marked().await
    }

    /// Every event up to the answer of a [`MARK`] fetch sent now.
    async fn marked(&mut self) -> Vec<DbEvent> {
        self.session.send(DbCommand::FetchMore { id: MARK });
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.rx.recv()).await {
                Ok(Some(DbEvent::Page { id: MARK, .. })) => return out,
                Ok(Some(ev)) => out.push(ev),
                Ok(None) => panic!("event channel closed: {out:?}"),
                Err(_) => panic!("no answer within 30s: {out:?}"),
            }
        }
    }

    /// Run `statements` under manual commit (`opens`): every event of the run.
    async fn manual(&mut self, id: u64, statements: &[&str], opens: &[bool]) -> Vec<DbEvent> {
        self.manual_with(id, statements, manual(opens)).await
    }

    async fn manual_with(&mut self, id: u64, statements: &[&str], tx: TxRule) -> Vec<DbEvent> {
        let statements = statements.iter().map(|s| s.to_string()).collect();
        self.events_of(DbCommand::Execute { max_rows: None, id, statements, paging: PagingMode::Hold, tx }).await
    }

    /// End the open transaction (`commit` or roll back): every event it brings.
    async fn end_tx(&mut self, id: u64, commit: bool) -> Vec<DbEvent> {
        self.events_of(DbCommand::EndTx { id, commit }).await
    }

    /// The first value of the first row of `sql`.
    async fn value(&mut self, id: u64, sql: &str) -> String {
        match self.run(id, sql).await {
            DbEvent::Page { rows, .. } => rows[0][0].clone().unwrap_or_default(),
            ev => panic!("{sql}: {ev:?}"),
        }
    }
}

/// The one answer among `events`: a first page, `Done`, `Failed` or `TxEnded`.
fn answer(events: &[DbEvent]) -> &DbEvent {
    let mut answers = events.iter().filter(|e| {
        matches!(
            e,
            DbEvent::Page { columns: Some(_), .. }
                | DbEvent::Done { .. }
                | DbEvent::Failed { .. }
                | DbEvent::TxEnded { .. }
        )
    });
    let first = answers.next().unwrap_or_else(|| panic!("no answer: {events:?}"));
    assert!(answers.next().is_none(), "one answer: {events:?}");
    first
}

/// What `events` say about the transaction, in order.
fn facts(events: &[DbEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            DbEvent::ManualBegun { index, .. } => Some(format!("begun {index}")),
            DbEvent::ManualRolledBack { index, .. } => Some(format!("not kept {index}")),
            DbEvent::RunRolledBack { .. } => Some("run undone".to_string()),
            DbEvent::TxEnded { outcome, .. } => Some(format!("{outcome:?}")),
            DbEvent::Block(b) => Some(format!("block {b}")),
            DbEvent::TxOpen(b) => Some(format!("open {b}")),
            DbEvent::TxAborted(b) => Some(format!("aborted {b}")),
            _ => None,
        })
        .collect()
}

const OPENED: [&str; 3] = ["begun 0", "block true", "open true"];
const CLOSED: [&str; 2] = ["block false", "open false"];

/// A scratch schema `zz_<what>_<pid>` with a table `t (x int PRIMARY KEY)`, dropped with the
/// guard; and a guard that ends the sessions tagged `<what><pid>` first (their open
/// transactions would hold the drop up).
fn scratch(url: &str, what: &str) -> (SchemaGuard, TerminateGuard, String, String) {
    let schema = format!("zz_{what}_{}", std::process::id());
    let guard = SchemaGuard::new(url, &schema);
    for sql in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.t (x int PRIMARY KEY)"),
    ] {
        pg_clean::run_fresh(url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let tag = format!("{what}{}", std::process::id());
    (guard, TerminateGuard { url: url.to_string(), tag: tag.clone() }, schema, tag)
}

/// The state of the session tagged `tag` (`pg_stat_activity.state`) and how many locks it holds.
async fn session_state(obs: &mut Conn, id: u64, tag: &str) -> (String, String) {
    let sql = format!(
        "SELECT a.state, (SELECT count(*) FROM pg_locks l WHERE l.pid = a.pid) \
         FROM pg_stat_activity a WHERE a.application_name = 'datarig-q-{tag}'"
    );
    let DbEvent::Page { rows, .. } = obs.run(id, &sql).await else { panic!("pg_stat_activity") };
    assert_eq!(rows.len(), 1, "{rows:?}");
    (rows[0][0].clone().unwrap_or_default(), rows[0][1].clone().unwrap_or_default())
}

/// [`session_state`] once the session tagged `tag` is idle, asked again for at most 10 s: for a
/// check right after an answer the session sends before it ends its own transaction.
async fn idle_soon(obs: &mut Conn, id: u64, tag: &str) -> (String, String) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut n = id * 1_000;
    loop {
        let state = session_state(obs, n, tag).await;
        if state.0 == "idle" || Instant::now() >= deadline {
            return state;
        }
        n += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The first write of manual commit costs what an autocommit write costs: its `BEGIN` goes out
/// in the same write (one round trip, no probe); a write in the open transaction is one round
/// trip too, its run savepoint (and the release of the last run's) pipelined with it; `EndTx`
/// is one. Autocommit sends none of these.
#[tokio::test(flavor = "multi_thread")]
async fn a_manual_first_write_costs_what_an_autocommit_write_costs() {
    let Some(url) = pg_url("a_manual_first_write_costs_what_an_autocommit_write_costs") else { return };
    let (_schema, _end, s, _) = scratch(&url, "mrtt");
    let (mut q, wire) = wired(&url, ONE_WAY).await;
    // Round trips until the run's answer was in front of the client, the texts it sent, and
    // its events.
    let mut cost = async |cmd: DbCommand| {
        tokio::time::sleep(ONE_WAY * 8).await;
        let (before, texts, probes) = (wire.flights(), wire.texts().len(), wire.get().1);
        let events = q.c.events_of(cmd).await;
        assert_eq!(wire.get().1, probes, "no probe: {events:?}");
        (wire.delivered() - before, wire.texts()[texts..].to_vec(), events)
    };
    let exec = |id, sql: &str, tx| DbCommand::Execute {
        max_rows: None,
        id,
        statements: vec![sql.into()],
        paging: PagingMode::Hold,
        tx,
    };
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    let (n, texts, events) = cost(exec(1, &insert(1), TxRule::Auto)).await;
    assert_eq!((n, texts), (1, vec![insert(1)]), "autocommit");
    assert!(facts(&events).is_empty(), "{events:?}");
    let (n, texts, events) = cost(exec(2, &insert(2), manual(&[true]))).await;
    assert_eq!((n, texts), (1, vec!["BEGIN".to_string(), insert(2)]), "the first write");
    assert_eq!(facts(&events), OPENED);
    let (n, texts, events) = cost(exec(3, &insert(3), manual(&[true]))).await;
    assert_eq!((n, texts), (1, vec!["SAVEPOINT datarig_run_1".to_string(), insert(3)]), "a write in the transaction");
    assert!(facts(&events).is_empty(), "{events:?}");
    let (n, texts, _) = cost(exec(4, &insert(4), manual(&[true]))).await;
    let run = ["RELEASE SAVEPOINT datarig_run_1", "SAVEPOINT datarig_run_2"].map(String::from);
    assert_eq!((n, texts), (1, [&run[..], &[insert(4)]].concat()));
    let (n, texts, events) = cost(DbCommand::EndTx { id: 5, commit: true }).await;
    assert_eq!((n, texts), (1, vec!["COMMIT".to_string()]));
    assert_eq!(facts(&events), ["Committed", "block false", "open false"]);
    let (n, texts, events) = cost(exec(6, &insert(5), manual(&[true]))).await;
    assert_eq!((n, texts), (1, vec!["BEGIN".to_string(), insert(5)]), "the next transaction's first write");
    assert_eq!(facts(&events), OPENED);
    let (_, _, events) = cost(DbCommand::EndTx { id: 7, commit: true }).await;
    assert_eq!(facts(&events), ["Committed", "block false", "open false"]);
    assert_eq!(q.c.value(8, &format!("SELECT count(*) FROM {s}.t")).await, "5");
}

/// Reads before the first write leave nothing open (the session idle, no lock); the first write
/// opens the transaction, which another session does not see into until it commits; a read
/// inside sees it; a rollback keeps nothing; ending a transaction when none is open is refused.
#[tokio::test(flavor = "multi_thread")]
async fn manual_commit_opens_at_the_first_write_and_ends_when_asked() {
    let Some(url) = pg_url("manual_commit_opens_at_the_first_write_and_ends_when_asked") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mopen");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let count = format!("SELECT count(*) FROM {s}.t");
    let events = q.manual(1, &[&count, "SELECT 1"], &[false, false]).await;
    assert!(matches!(answer(&events), DbEvent::Page { .. }), "{events:?}");
    assert!(facts(&events).is_empty(), "{events:?}");
    assert_eq!(session_state(&mut obs, 1, &tag).await, ("idle".to_string(), "0".to_string()), "reads hold nothing");
    let events = q.manual(2, &[&count, &format!("INSERT INTO {s}.t VALUES (1)"), &count], &[false, true, false]).await;
    let DbEvent::Page { rows, .. } = answer(&events) else { panic!("{events:?}") };
    assert_eq!(rows[0][0].as_deref(), Some("1"), "the read after the write sees it");
    assert_eq!(facts(&events), ["begun 1", "block true", "open true"]);
    assert_eq!(session_state(&mut obs, 2, &tag).await.0, "idle in transaction");
    assert_eq!(obs.value(3, &count).await, "0", "uncommitted");
    let events = q.end_tx(3, true).await;
    assert!(matches!(answer(&events), DbEvent::TxEnded { id: 3, outcome: TxOutcome::Committed }), "{events:?}");
    assert_eq!(facts(&events), ["Committed", "block false", "open false"]);
    assert_eq!(obs.value(4, &count).await, "1", "committed");
    assert_eq!(session_state(&mut obs, 5, &tag).await, ("idle".to_string(), "0".to_string()));
    let events = q.manual(4, &[&format!("INSERT INTO {s}.t VALUES (2)")], &[true]).await;
    assert_eq!(facts(&events), OPENED);
    let events = q.end_tx(5, false).await;
    assert!(matches!(answer(&events), DbEvent::TxEnded { id: 5, outcome: TxOutcome::RolledBack }), "{events:?}");
    assert_eq!(q.value(6, &count).await, "1", "rolled back");
    let events = q.end_tx(7, true).await;
    assert!(
        matches!(answer(&events), DbEvent::Failed { id: 7, error: DbError::NoTransaction, cancelled: false }),
        "{events:?}"
    );
    assert!(facts(&events).is_empty());
}

/// A run that fails or is cancelled in a transaction opened for manual commit before it goes
/// back to its savepoint: the transaction stays open, not aborted, with what earlier runs did.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_or_cancelled_run_is_undone_and_the_transaction_kept() {
    let Some(url) = pg_url("a_failed_or_cancelled_run_is_undone_and_the_transaction_kept") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mundo");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    let count = format!("SELECT count(*) FROM {s}.t");
    assert_eq!(facts(&q.manual(1, &[&insert(1)], &[true]).await), OPENED);
    let events = q.manual(2, &[&insert(2), &insert(1)], &[true, true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 2, cancelled: false, .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"], "not aborted, still open");
    let events = q.manual(3, &[&count], &[false]).await;
    let DbEvent::Page { rows, .. } = answer(&events) else { panic!("{events:?}") };
    assert_eq!(rows[0][0].as_deref(), Some("1"), "the failed run's insert is gone, the earlier one kept");
    // Cancelled while its second statement runs.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 4,
        statements: vec![insert(3), "SELECT pg_sleep(30)".into()],
        paging: PagingMode::Hold,
        tx: manual(&[true, false]),
    });
    started(&mut obs, &tag).await;
    q.session.cancel();
    let events = q.marked().await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 4, cancelled: true, .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    let events = q.manual(5, &[&format!("SELECT array_agg(x ORDER BY x)::text FROM {s}.t")], &[false]).await;
    let DbEvent::Page { rows, .. } = answer(&events) else { panic!("{events:?}") };
    assert_eq!(rows[0][0].as_deref(), Some("{1}"));
    assert_eq!(facts(&q.end_tx(6, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(obs.value(7, &count).await, "1");
}

/// A transaction opened for a run that then fails is rolled back at once: nothing of it is
/// kept and no transaction is left open, whether the first write failed (nothing was reported
/// open) or a later statement did.
#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_opened_by_a_failed_run_is_not_kept() {
    let Some(url) = pg_url("a_transaction_opened_by_a_failed_run_is_not_kept") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mfail");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let events = q.manual(1, &[&format!("INSERT INTO {s}.t VALUES ('x')")], &[true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::Server(_), .. }), "{events:?}");
    assert_eq!(facts(&events), ["not kept 0"], "never reported open");
    assert_eq!(session_state(&mut obs, 1, &tag).await, ("idle".to_string(), "0".to_string()));
    let insert = format!("INSERT INTO {s}.t VALUES (1)");
    let events = q.manual(2, &[&insert, &insert], &[true, true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 2, .. }), "{events:?}");
    assert_eq!(facts(&events), [&OPENED[..], &["not kept 0"], &CLOSED[..]].concat());
    assert_eq!(session_state(&mut obs, 2, &tag).await, ("idle".to_string(), "0".to_string()));
    assert_eq!(obs.value(3, &format!("SELECT count(*) FROM {s}.t")).await, "0");
    // A statement refused before it is sent opens nothing.
    let events = q.manual(3, &["COPY pg_catalog.pg_class TO STDOUT"], &[true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::CopyStdio, .. }), "{events:?}");
    assert!(facts(&events).is_empty(), "{events:?}");
    assert!(matches!(q.run(4, "SELECT 1").await, DbEvent::Page { .. }));
    // A plain read's rows come before the `COMMIT` of the transaction of its own (the driver
    // shows them at once and ends that transaction right after), so the session may still be in
    // it when the page arrives: it must be idle, holding nothing, once that `COMMIT` is in.
    assert_eq!(idle_soon(&mut obs, 4, &tag).await, ("idle".to_string(), "0".to_string()));
}

/// `COMMIT` of an aborted block (the user's own `BEGIN`, with PostgreSQL's own rules: no
/// savepoint, nothing opened by the session) is answered as rolled back instead, never as
/// committed; a deferred constraint that fails at `COMMIT` fails it, and the block is closed.
#[tokio::test(flavor = "multi_thread")]
async fn end_tx_tells_a_rollback_instead_and_a_failed_commit() {
    let Some(url) = pg_url("end_tx_tells_a_rollback_instead_and_a_failed_commit") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mend");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let count = format!("SELECT count(*) FROM {s}.t");
    let events = q.manual(1, &["BEGIN", &format!("INSERT INTO {s}.t VALUES (1)")], &[false, true]).await;
    assert_eq!(facts(&events), ["block true", "open true"], "the user's block: nothing opened by the session");
    let events = q.manual(2, &["SELECT 1/0"], &[false]).await;
    assert_eq!(facts(&events), ["aborted true"], "the server's own rules");
    let events = q.end_tx(3, true).await;
    assert!(matches!(answer(&events), DbEvent::TxEnded { id: 3, outcome: TxOutcome::RolledBackInstead }), "{events:?}");
    assert_eq!(facts(&events), ["RolledBackInstead", "block false", "open false", "aborted false"]);
    assert_eq!(obs.value(1, &count).await, "0");
    for sql in [
        format!("CREATE TABLE {s}.parent (id int PRIMARY KEY)"),
        format!("CREATE TABLE {s}.child (p int REFERENCES {s}.parent DEFERRABLE INITIALLY DEFERRED)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    assert_eq!(facts(&q.manual(4, &[&format!("INSERT INTO {s}.child VALUES (1)")], &[true]).await), OPENED);
    let events = q.end_tx(5, true).await;
    let DbEvent::Failed { id: 5, error: DbError::Server(e), .. } = answer(&events) else { panic!("{events:?}") };
    assert!(e.contains("foreign key"), "{e}");
    assert_eq!(facts(&events), CLOSED, "the failed commit ended the transaction");
    assert!(matches!(answer(&q.end_tx(6, false).await), DbEvent::Failed { error: DbError::NoTransaction, .. }));
    assert_eq!(obs.value(2, &format!("SELECT count(*) FROM {s}.child")).await, "0");
}

/// The idle limit of manual commit goes out with the `BEGIN`, for that transaction only: past
/// it the server ends the session (SQLSTATE `25P03`, a reason of its own) and rolls back.
#[tokio::test(flavor = "multi_thread")]
async fn the_idle_limit_ends_an_idle_manual_transaction() {
    let Some(url) = pg_url("the_idle_limit_ends_an_idle_manual_transaction") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "midle");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    // Three seconds: a run under load stays well within it, and the limit comes again after a
    // `COMMIT AND CHAIN` (the chained transaction's own `SET LOCAL`).
    let rule = TxRule::Manual { steps: vec![TxStep::Open], idle_timeout: Some(Duration::from_secs(3)) };
    let show = "SHOW idle_in_transaction_session_timeout";
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    let events = q.manual_with(1, &[&insert(1), "COMMIT AND CHAIN", &insert(2), show], rule).await;
    let DbEvent::Page { rows, .. } = answer(&events) else { panic!("{events:?}") };
    assert_eq!(rows[0][0].as_deref(), Some("3s"), "set again in the chained transaction");
    let chained = ["block false", "open false", "begun 1", "block true", "open true"];
    assert_eq!(facts(&events), [&OPENED[..], &chained].concat());
    assert_eq!(obs.value(1, &format!("SELECT count(*) FROM {s}.t")).await, "1", "the chain committed");
    let lost = q.wait(|e| matches!(e, DbEvent::Lost { .. }), 30).await;
    let DbEvent::Lost { error: DbError::IdleInTransactionTimeout(msg) } = lost else { panic!("{lost:?}") };
    assert!(msg.starts_with("FATAL"), "{msg}");
    assert_eq!(obs.value(2, &format!("SELECT count(*) FROM {s}.t")).await, "1", "the chained one rolled back");
}

/// A manual transaction whose backend is terminated: `Lost`, the server rolled back. One
/// terminated while its `COMMIT` runs (a slow deferred trigger): the commit's outcome is not
/// known (`CommitUnknown`, never `TxEnded`), then `Lost`.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminated_manual_transaction_is_lost_and_its_commit_unknown() {
    let Some(url) = pg_url("a_terminated_manual_transaction_is_lost_and_its_commit_unknown") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mlost");
    let kill =
        format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}'");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    assert_eq!(facts(&q.manual(1, &[&format!("INSERT INTO {s}.t VALUES (1)")], &[true]).await), OPENED);
    let DbEvent::Page { .. } = obs.run(1, &kill).await else { panic!("terminate") };
    let lost = q.wait(|e| matches!(e, DbEvent::Lost { .. }), 10).await;
    assert!(matches!(lost, DbEvent::Lost { error: DbError::Server(_) | DbError::Closed }), "{lost:?}");
    for sql in [
        format!(
            "CREATE FUNCTION {s}.slow() RETURNS trigger LANGUAGE plpgsql AS \
             $$BEGIN PERFORM pg_sleep(30); RETURN NULL; END$$"
        ),
        format!(
            "CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON {s}.t DEFERRABLE INITIALLY DEFERRED \
             FOR EACH ROW EXECUTE FUNCTION {s}.slow()"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let (mut q, _) = tagged(&url, &tag).await;
    assert_eq!(facts(&q.manual(1, &[&format!("INSERT INTO {s}.t VALUES (2)")], &[true]).await), OPENED);
    q.session.send(DbCommand::EndTx { id: 2, commit: true });
    started(&mut obs, &tag).await;
    let DbEvent::Page { .. } = obs.run(2, &kill).await else { panic!("terminate") };
    let mut seen = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), q.rx.recv()).await {
        seen.push(ev);
    }
    assert!(
        matches!(&seen[..], [DbEvent::Failed { id: 2, error: DbError::CommitUnknown, .. }, DbEvent::Lost { .. }]),
        "{seen:?}"
    );
    assert_eq!(obs.value(3, &format!("SELECT count(*) FROM {s}.t")).await, "0");
}

/// A statement that changes rows and returns more than a page of them is not held (`PagingMode::Hold`): its rows all
/// come first, it is committed, and only then answered, with nothing left open. A cancel meanwhile leaves none of
/// its changes; a connection that ends during its `COMMIT` leaves the outcome open.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_statement_that_writes_is_read_to_its_end_and_committed() {
    let Some(url) = pg_url("a_held_statement_that_writes_is_read_to_its_end_and_committed") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "hwrite");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    // The rows that came before the answer, whether the last of them said so, and the answer.
    async fn all(q: &mut Conn, id: u64, sql: &str) -> (usize, bool, DbEvent) {
        q.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
        });
        let (mut n, mut ended) = (0, false);
        loop {
            match q
                .wait(
                    |e| {
                        matches!(
                            e,
                            DbEvent::StepRows { .. }
                                | DbEvent::Page { .. }
                                | DbEvent::Done { .. }
                                | DbEvent::Failed { .. }
                        )
                    },
                    30,
                )
                .await
            {
                DbEvent::StepRows { index, columns, rows, more, .. } => {
                    assert_eq!((index, columns.is_some()), (0, n == 0));
                    (n, ended) = (n + rows.len(), !more);
                }
                answer => return (n, ended, answer),
            }
        }
    }
    let count = format!("SELECT count(*) FROM {s}.t");
    let insert = |from: i32, to: i32| format!("INSERT INTO {s}.t SELECT generate_series({from}, {to}) RETURNING x");
    let (n, ended, answer) = all(&mut q, 1, &insert(1, 1_700)).await;
    assert!(matches!(answer, DbEvent::Done { outcome: Outcome::Affected(1_700), .. }), "{answer:?}");
    assert_eq!((n, ended), (1_700, true));
    assert_eq!(obs.value(1, &count).await, "1700", "another session sees them at once");
    assert_eq!(session_state(&mut obs, 2, &tag).await, ("idle".into(), "0".into()));
    // Exactly full pages, and a `WITH`, whose rows are those of its last part.
    let (n, ended, _) = all(&mut q, 2, &insert(2_001, 2_000 + 2 * PAGE as i32)).await;
    assert_eq!((n, ended), (2 * PAGE, true));
    let with = format!("WITH d AS (DELETE FROM {s}.t RETURNING x) SELECT x FROM d WHERE x <= 1200");
    let (n, _, answer) = all(&mut q, 3, &with).await;
    assert!(
        matches!(&answer, DbEvent::Done { outcome: Outcome::Command(tag), .. } if tag == "SELECT 1200"),
        "{answer:?}"
    );
    assert_eq!((n, obs.value(3, &count).await.as_str()), (1_200, "0"));
    // One page is answered as such, once it is committed.
    let (n, _, answer) = all(&mut q, 4, &insert(1, 10)).await;
    assert!(matches!(&answer, DbEvent::Page { rows, more: false, .. } if rows.len() == 10), "{answer:?}");
    assert_eq!((n, obs.value(4, &count).await.as_str()), (0, "10"));

    // Cancelled while its rows come.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 5,
        statements: vec![insert(1_000, 200_000)],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    q.wait(|e| matches!(e, DbEvent::StepRows { .. }), 30).await;
    q.session.cancel();
    let answer = q.result(5).await;
    assert!(matches!(answer, DbEvent::Failed { cancelled: true, .. }), "{answer:?}");
    assert_eq!(obs.value(5, &count).await, "10", "none of its rows");

    // What only locks rows, or calls a function that may write, is held as before.
    let writer =
        format!("CREATE FUNCTION {s}.f(int) RETURNS int LANGUAGE sql AS 'INSERT INTO {s}.t VALUES ($1) RETURNING x'");
    pg_clean::run_fresh(&url, &writer).unwrap();
    pg_clean::run_fresh(&url, &format!("INSERT INTO {s}.t SELECT generate_series(5000, 6000)")).unwrap();
    for (id, sql) in [
        (6, format!("SELECT x FROM {s}.t FOR UPDATE")),
        (7, format!("SELECT {s}.f(n) FROM generate_series(10001, 12000) n")),
    ] {
        let (n, _, answer) = all(&mut q, id, &sql).await;
        assert!(matches!(&answer, DbEvent::Page { rows, more: true, .. } if rows.len() == PAGE), "{sql}: {answer:?}");
        assert_eq!((n, session_state(&mut obs, id, &tag).await.0.as_str()), (0, "idle in transaction"), "{sql}");
        q.session.send(DbCommand::ClosePortal { id });
    }

    // The connection ends while the server commits.
    for sql in [
        format!(
            "CREATE FUNCTION {s}.slow() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN PERFORM pg_sleep(30); RETURN NULL; END$$"
        ),
        format!(
            "CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON {s}.t DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION {s}.slow()"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let kill =
        format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}'");
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 8,
        statements: vec![insert(20_000, 21_000)],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    started(&mut obs, &tag).await;
    let DbEvent::Page { .. } = obs.run(8, &kill).await else { panic!("terminate") };
    let answer = q.result(8).await;
    assert!(matches!(answer, DbEvent::Failed { error: DbError::CommitUnknown, cancelled: false, .. }), "{answer:?}");
    q.wait(|e| matches!(e, DbEvent::Lost { .. }), 10).await;
}

/// What the server answers when a cancel lands on a statement (PostgreSQL can deliver one
/// cancel's signal twice, so a second one may land on the next statement): sent instead of the
/// statement through the proxy, it leaves the block open and aborted, as such a cancel does.
const STOPPED: &str = "DO $$BEGIN RAISE EXCEPTION 'canceling statement due to user request' \
     USING ERRCODE = 'query_canceled'; END$$";

/// The app's own `ROLLBACK` or `COMMIT` of the user's block, stopped by a cancel: the end fails
/// as stopped by a cancel (not as the server's words for it), the block is still open and
/// aborted, and ending it again works.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_of_the_block_stopped_by_a_cancel_says_so() {
    let Some(url) = pg_url("an_end_of_the_block_stopped_by_a_cancel_says_so") else { return };
    let (_schema, _end, s, _tag) = scratch(&url, "mstop");
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    for (i, commit) in [(10, false), (20, true)] {
        let events = q.manual(i, &[&format!("INSERT INTO {s}.t VALUES ({i})")], &[true]).await;
        assert_eq!(facts(&events), OPENED, "{commit}");
        proxy.fault(if commit { "COMMIT" } else { "ROLLBACK" }, pg_proxy::Fault::Instead(STOPPED.into()));
        let events = q.end_tx(i + 1, commit).await;
        let DbEvent::Failed { id, error, .. } = answer(&events) else { panic!("{commit}: {events:?}") };
        assert_eq!((*id, error), (i + 1, &DbError::TxEndStopped { commit }));
        assert!(facts(&events).contains(&"aborted true".to_string()), "{commit}: {events:?}");
        let events = q.end_tx(i + 2, false).await;
        assert!(matches!(answer(&events), DbEvent::TxEnded { .. }), "{commit}: {events:?}");
        assert_eq!(facts(&events), ["RolledBack", "block false", "open false", "aborted false"], "{commit}");
    }
}

/// A `COMMIT` cancelled while it runs a deferred constraint's trigger (here by another session's
/// `pg_cancel_backend`) is the same SQLSTATE, but the server rolled the transaction back and
/// ended it: the end fails with the server's words, never as "still open", and the block is
/// closed, with nothing committed.
#[tokio::test(flavor = "multi_thread")]
async fn a_commit_cancelled_inside_a_deferred_trigger_says_the_server_ended_it() {
    let Some(url) = pg_url("a_commit_cancelled_inside_a_deferred_trigger_says_the_server_ended_it") else {
        return;
    };
    let (_schema, _end, s, tag) = scratch(&url, "mdefer");
    for sql in [
        format!(
            "CREATE FUNCTION {s}.slow() RETURNS trigger LANGUAGE plpgsql AS \
             $$BEGIN PERFORM pg_sleep(5); RETURN NULL; END$$"
        ),
        format!(
            "CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON {s}.t DEFERRABLE INITIALLY DEFERRED \
             FOR EACH ROW EXECUTE FUNCTION {s}.slow()"
        ),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let (mut q, mut obs) = tagged(&url, &tag).await;
    assert_eq!(facts(&q.manual(1, &[&format!("INSERT INTO {s}.t VALUES (1)")], &[true]).await), OPENED);
    q.session.send(DbCommand::EndTx { id: 2, commit: true });
    started(&mut obs, &tag).await;
    let cancel = format!(
        "SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}' \
         AND state = 'active'"
    );
    let DbEvent::Page { .. } = obs.run(3, &cancel).await else { panic!("cancel") };
    let events = q.marked().await;
    let DbEvent::Failed { id: 2, error, .. } = answer(&events) else { panic!("{events:?}") };
    assert!(matches!(error, DbError::Server(m) if m.text.contains("canceling statement")), "{error:?}");
    assert!(facts(&events).contains(&"block false".to_string()), "ended by the server: {events:?}");
    assert_eq!(obs.value(4, &format!("SELECT count(*) FROM {s}.t")).await, "0");
}

/// `EXPLAIN ANALYZE`, a count and a `Resume` inside a manual transaction run under their own
/// savepoints, as in the user's block: the transaction keeps what it did, and a failed run after
/// them is still undone to its own savepoint.
#[tokio::test(flavor = "multi_thread")]
async fn explain_count_and_resume_inside_a_manual_transaction() {
    let Some(url) = pg_url("explain_count_and_resume_inside_a_manual_transaction") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mtools");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let fill = format!("INSERT INTO {s}.t SELECT generate_series(1, 30)");
    assert_eq!(facts(&q.manual(1, &[&fill], &[true]).await), OPENED);
    let events = q.manual(2, &[&format!("EXPLAIN ANALYZE DELETE FROM {s}.t")], &[false]).await;
    assert!(matches!(answer(&events), DbEvent::Page { .. }), "{events:?}");
    assert!(facts(&events).is_empty(), "{events:?}");
    let select = format!("SELECT x FROM {s}.t ORDER BY x");
    assert_eq!(q.count(3, &count_of(&select)).await, Ok(30));
    q.session.send(DbCommand::Resume {
        max_rows: None,
        id: 4,
        sql: select.clone(),
        skip: 25,
        paging: PagingMode::Hold,
    });
    let DbEvent::Page { rows, more: false, .. } = q.result(4).await else { panic!("the rest") };
    assert_eq!(
        rows.iter().map(|r| r[0].clone().unwrap_or_default()).collect::<Vec<_>>(),
        ["26", "27", "28", "29", "30"]
    );
    let events = q.manual(5, &[&format!("INSERT INTO {s}.t VALUES (31)"), "SELECT 1/0"], &[true, false]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 5, .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    assert_eq!(q.count(6, &count_of(&select)).await, Ok(30));
    assert_eq!(facts(&q.end_tx(7, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(obs.value(1, &format!("SELECT count(*) FROM {s}.t")).await, "30");
}

/// Transaction control of the user's inside manual commit: `INSERT; COMMIT; INSERT` opens twice
/// (the second stays open), a `ROLLBACK` mid-run ends the transaction, and the user's own
/// savepoints keep their meaning across runs (a run with one gets no run savepoint, and the last
/// run's is released before it).
#[tokio::test(flavor = "multi_thread")]
async fn the_users_transaction_control_inside_manual_commit() {
    let Some(url) = pg_url("the_users_transaction_control_inside_manual_commit") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mctl");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    let rows = format!("SELECT coalesce(array_agg(x ORDER BY x)::text, '{{}}') FROM {s}.t");
    let events = q.manual(1, &[&insert(1), "COMMIT", &insert(2)], &[true, false, true]).await;
    assert!(matches!(answer(&events), DbEvent::Done { id: 1, .. }), "{events:?}");
    let reopened = ["block false", "open false", "begun 2", "block true", "open true"];
    assert_eq!(facts(&events), [&OPENED[..], &reopened[..]].concat());
    assert_eq!(obs.value(1, &rows).await, "{1}");
    assert_eq!(facts(&q.end_tx(2, false).await), ["RolledBack", "block false", "open false"]);
    // In a transaction open before the run (whose savepoint the run before left).
    assert_eq!(facts(&q.manual(3, &[&insert(3)], &[true]).await), OPENED);
    assert!(facts(&q.manual(4, &[&insert(4)], &[true]).await).is_empty());
    let events = q.manual(5, &[&insert(5), "COMMIT", &insert(6)], &[true, false, true]).await;
    assert!(matches!(answer(&events), DbEvent::Done { id: 5, .. }), "{events:?}");
    assert_eq!(facts(&events), reopened);
    assert_eq!(obs.value(2, &rows).await, "{1,3,4,5}");
    let events = q.manual(6, &[&insert(7), "ROLLBACK", "SELECT 1"], &[true, false, false]).await;
    assert!(matches!(answer(&events), DbEvent::Page { id: 6, .. }), "{events:?}");
    assert_eq!(facts(&events), CLOSED);
    assert_eq!(obs.value(3, &rows).await, "{1,3,4,5}");
    // The user's savepoints.
    assert_eq!(facts(&q.manual(7, &[&insert(8)], &[true]).await), OPENED);
    assert!(facts(&q.manual(8, &["SAVEPOINT x", &insert(9)], &[false, true]).await).is_empty());
    assert!(facts(&q.manual(9, &[&insert(10)], &[true]).await).is_empty());
    let events = q.manual(10, &["ROLLBACK TO SAVEPOINT x"], &[false]).await;
    assert!(matches!(answer(&events), DbEvent::Done { id: 10, .. }), "{events:?}");
    assert!(facts(&events).is_empty(), "{events:?}");
    assert_eq!(q.value(11, &rows).await, "{1,3,4,5,8}");
    let events = q.manual(12, &[&insert(1)], &[true]).await;
    assert_eq!(facts(&events), ["run undone"]);
    let events = q.manual(13, &["RELEASE SAVEPOINT x", &insert(11)], &[false, true]).await;
    assert!(matches!(answer(&events), DbEvent::Done { id: 13, .. }), "{events:?}");
    assert_eq!(facts(&q.end_tx(14, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(obs.value(4, &rows).await, "{1,3,4,5,8,11}");
}

/// A procedure that commits cannot run in a transaction (`2D000`): as the first write, the
/// transaction opened for it is rolled back and the failure says it needs none; with earlier
/// changes, the run alone is undone and they stay; outside a transaction it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_procedure_that_commits_inside_manual_commit() {
    let Some(url) = pg_url("a_procedure_that_commits_inside_manual_commit") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mcall");
    let sql =
        format!("CREATE PROCEDURE {s}.p() LANGUAGE plpgsql AS $$BEGIN INSERT INTO {s}.t VALUES (100); COMMIT; END$$");
    pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let call = format!("CALL {s}.p()");
    let count = format!("SELECT count(*) FROM {s}.t");
    let events = q.manual(1, &[&call], &[true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::NeedsNoTransaction(_), .. }), "{events:?}");
    assert_eq!(facts(&events), ["not kept 0"]);
    assert_eq!(session_state(&mut obs, 1, &tag).await, ("idle".to_string(), "0".to_string()));
    assert_eq!(facts(&q.manual(2, &[&format!("INSERT INTO {s}.t VALUES (1)")], &[true]).await), OPENED);
    let events = q.manual(3, &[&call], &[true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::Server(_), .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    assert_eq!(facts(&q.end_tx(4, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(obs.value(2, &count).await, "1");
    let events = q.manual(5, &[&call], &[false]).await;
    assert!(matches!(answer(&events), DbEvent::Done { .. }), "{events:?}");
    assert_eq!(obs.value(3, &count).await, "2");
}

/// Round trips until `cmd`'s answer was in front of the client, the texts it sent, and its events.
async fn cost(q: &mut Indicator, wire: &Wire, cmd: DbCommand) -> (usize, Vec<String>, Vec<DbEvent>) {
    tokio::time::sleep(ONE_WAY * 8).await;
    let (before, texts) = (wire.flights(), wire.texts().len());
    let events = q.c.events_of(cmd).await;
    (wire.delivered() - before, wire.texts()[texts..].to_vec(), events)
}

/// A plain read outside a transaction (`TxStep::ReadOnly`) runs in a read-only transaction of its
/// own, `BEGIN READ ONLY` where `BEGIN` would go and no round trip more, so a write a function
/// hides behind it fails instead of committing by itself (also on the path of statements without
/// rows); inside an open transaction it runs as it is. Autocommit sends `BEGIN`.
#[tokio::test(flavor = "multi_thread")]
async fn a_plain_read_outside_a_transaction_runs_read_only() {
    let Some(url) = pg_url("a_plain_read_outside_a_transaction_runs_read_only") else { return };
    let (_schema, _end, s, _) = scratch(&url, "mro");
    let sql = format!(
        "CREATE FUNCTION {s}.sneaky() RETURNS int LANGUAGE sql AS $$INSERT INTO {s}.t VALUES (7) RETURNING x$$"
    );
    pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    let (mut q, wire) = wired(&url, ONE_WAY).await;
    let exec = |id, sql: &str, tx| DbCommand::Execute {
        max_rows: None,
        id,
        statements: vec![sql.into()],
        paging: PagingMode::Hold,
        tx,
    };
    let read = format!("SELECT count(*) FROM {s}.t");
    let (_, texts, _) = cost(&mut q, &wire, exec(1, &read, TxRule::Auto)).await;
    let begin_commit = |begin: &str| [begin.to_string(), "COMMIT".to_string()];
    assert_eq!(texts, [&[read.clone()][..], &begin_commit("BEGIN")].concat(), "autocommit: Parse, then the bind");
    // Prepared already: what autocommit costs (the page, then its COMMIT), no more.
    let (auto, texts, _) = cost(&mut q, &wire, exec(20, &read, TxRule::Auto)).await;
    assert_eq!(texts, begin_commit("BEGIN"));
    let (n, texts, events) = cost(&mut q, &wire, exec(2, &read, steps(&[TxStep::ReadOnly]))).await;
    assert_eq!((n, texts), (auto, begin_commit("BEGIN READ ONLY").to_vec()), "the same round trips");
    assert!(matches!(answer(&events), DbEvent::Page { .. }) && facts(&events).is_empty(), "{events:?}");
    let sneaky = format!("SELECT {s}.sneaky()");
    let (_, _, events) = cost(&mut q, &wire, exec(3, &sneaky, steps(&[TxStep::ReadOnly]))).await;
    let DbEvent::Failed { error: DbError::Server(e), .. } = answer(&events) else { panic!("{events:?}") };
    assert!(e.contains("read-only transaction"), "{e}");
    assert!(facts(&events).is_empty(), "{events:?}");
    // Statements without rows go the same way.
    let block = format!("DO $$BEGIN INSERT INTO {s}.t VALUES (8); END$$");
    let (_, texts, events) = cost(&mut q, &wire, exec(4, &block, steps(&[TxStep::ReadOnly]))).await;
    assert!(matches!(answer(&events), DbEvent::Failed { .. }), "{events:?}");
    assert_eq!(texts.first().map(String::as_str), Some("BEGIN READ ONLY"), "{texts:?}");
    assert_eq!(q.c.value(5, &read).await, "0", "nothing written");
    // Inside an open transaction it runs as it is (and sees the transaction's own write).
    let insert = format!("INSERT INTO {s}.t VALUES (1)");
    assert_eq!(facts(&q.c.manual(6, &[&insert], &[true]).await), OPENED);
    let (_, texts, events) = cost(&mut q, &wire, exec(7, &sneaky, steps(&[TxStep::ReadOnly]))).await;
    assert!(matches!(answer(&events), DbEvent::Page { .. }), "{events:?}");
    assert!(!texts.iter().any(|t| t.contains("READ ONLY")), "{texts:?}");
    assert_eq!(facts(&q.c.end_tx(8, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(q.c.value(9, &read).await, "2");
}

/// In a transaction opened for manual commit the session's own savepoint names (`datarig_…`)
/// are refused before they are sent: the user can neither drop the run savepoint nor go back to
/// one, and the transaction is not aborted by the refusal.
#[tokio::test(flavor = "multi_thread")]
async fn the_sessions_savepoints_are_refused_in_a_manual_transaction() {
    let Some(url) = pg_url("the_sessions_savepoints_are_refused_in_a_manual_transaction") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mres");
    let (mut q, _) = tagged(&url, &tag).await;
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    assert_eq!(facts(&q.manual(1, &[&insert(1)], &[true]).await), OPENED);
    assert!(facts(&q.manual(2, &[&insert(2)], &[true]).await).is_empty());
    for (id, sql) in
        [(3, "RELEASE SAVEPOINT datarig_run_1"), (4, "ROLLBACK TO datarig_run_1"), (5, "SAVEPOINT datarig_x")]
    {
        let events = q.manual(id, &[sql], &[false]).await;
        assert!(
            matches!(answer(&events), DbEvent::Failed { error: DbError::ReservedSavepoint, .. }),
            "{sql}: {events:?}"
        );
        assert!(facts(&events).is_empty(), "{sql}: nothing was sent: {events:?}");
    }
    let events = q.manual(6, &[&insert(3), "RELEASE datarig_run_2"], &[true, false]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::ReservedSavepoint, .. }), "{events:?}");
    // A run naming a savepoint is transaction control: no run savepoint, so its insert stays (the
    // refusal sent nothing, so nothing was aborted either).
    assert!(facts(&events).is_empty(), "{events:?}");
    assert!(facts(&q.manual(7, &[&insert(4)], &[true]).await).is_empty(), "not aborted");
    assert_eq!(facts(&q.end_tx(8, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(q.value(9, &format!("SELECT array_agg(x ORDER BY x)::text FROM {s}.t")).await, "{1,2,3,4}");
    // Outside a manual transaction the name is the user's (autocommit sends it as it is).
    assert!(matches!(q.run(10, "SAVEPOINT datarig_x").await, DbEvent::Failed { error: DbError::Server(_), .. }));
}

/// `COMMIT AND CHAIN` inside a run that opened the transaction commits what the run did: a
/// failure after it is not said to have undone those writes (no `ManualRolledBack`); the chained
/// transaction goes by the server's rules and stays open, aborted, for the user to end.
#[tokio::test(flavor = "multi_thread")]
async fn commit_and_chain_in_a_manual_run_keeps_what_it_committed() {
    let Some(url) = pg_url("commit_and_chain_in_a_manual_run_keeps_what_it_committed") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mchain");
    let (mut q, mut obs) = tagged(&url, &tag).await;
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    let events = q.manual(1, &[&insert(1), "COMMIT AND CHAIN", &insert(1)], &[true, false, true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 1, .. }), "{events:?}");
    // The old transaction ended, and the chained one is the session's as well.
    let chained = ["block false", "open false", "begun 1", "block true", "open true", "aborted true"];
    assert_eq!(facts(&events), [&OPENED[..], &chained].concat(), "{events:?}");
    assert_eq!(obs.value(1, &format!("SELECT count(*) FROM {s}.t")).await, "1", "committed by the chain");
    let events = q.end_tx(2, true).await;
    assert!(matches!(answer(&events), DbEvent::TxEnded { outcome: TxOutcome::RolledBackInstead, .. }), "{events:?}");
}

/// Gaps around manual commit: the first write on a read-only session (`BEGIN READ ONLY`, the write
/// fails, nothing kept); a cancel of the opening write; `VACUUM` as an opening statement (it needs
/// no transaction); a result held open in the transaction, then `EndTx`; a later page that fails
/// in the transaction (the run undone, the transaction kept); an `Auto` run in the transaction
/// (undone alike).
#[tokio::test(flavor = "multi_thread")]
async fn manual_commit_around_reads_cancels_and_held_results() {
    let Some(url) = pg_url("manual_commit_around_reads_cancels_and_held_results") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "mgaps");
    let insert = |x| format!("INSERT INTO {s}.t VALUES ({x})");
    let count = format!("SELECT count(*) FROM {s}.t");
    // Read-only session.
    let (mut ro, wire) = wired_with(&url, ONE_WAY, true).await;
    tokio::time::sleep(ONE_WAY * 8).await;
    let texts = wire.texts().len();
    let events = ro.c.manual(1, &[&insert(1)], &[true]).await;
    let DbEvent::Failed { error: DbError::Server(e), .. } = answer(&events) else { panic!("{events:?}") };
    assert!(e.contains("read-only transaction"), "{e}");
    assert_eq!(facts(&events), ["not kept 0"]);
    assert_eq!(wire.texts()[texts..][..2], ["BEGIN READ ONLY".to_string(), insert(1)]);
    let events = ro.c.manual(2, &["SELECT 1"], &[true]).await;
    assert_eq!(facts(&events), OPENED, "a read may open one too");
    assert_eq!(facts(&ro.c.end_tx(3, true).await), ["Committed", "block false", "open false"]);
    let (mut q, mut obs) = tagged(&url, &tag).await;
    // A cancel of the opening write.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec![format!("INSERT INTO {s}.t SELECT 1 FROM pg_sleep(30)")],
        paging: PagingMode::Hold,
        tx: manual(&[true]),
    });
    started(&mut obs, &tag).await;
    q.session.cancel();
    let events = q.marked().await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 1, cancelled: true, .. }), "{events:?}");
    assert_eq!(facts(&events), ["not kept 0"]);
    assert_eq!(session_state(&mut obs, 1, &tag).await, ("idle".to_string(), "0".to_string()));
    // VACUUM where a transaction would be opened.
    let events = q.manual(2, &[&format!("VACUUM {s}.t")], &[true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::NeedsNoTransaction(_), .. }), "{events:?}");
    assert_eq!(facts(&events), ["not kept 0"]);
    // A held result, then EndTx.
    assert_eq!(facts(&q.manual(3, &[&insert(1)], &[true]).await), OPENED);
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 4,
        statements: vec!["SELECT g FROM generate_series(1, 2000) g".into()],
        paging: PagingMode::Hold,
        tx: manual(&[false]),
    });
    let DbEvent::Page { more: true, .. } = q.result(4).await else { panic!("a page with more") };
    let events = q.end_tx(5, true).await;
    assert!(matches!(answer(&events), DbEvent::TxEnded { id: 5, outcome: TxOutcome::Committed }), "{events:?}");
    assert_eq!(obs.value(2, &count).await, "1");
    // A later page that fails.
    assert_eq!(facts(&q.manual(6, &[&insert(2)], &[true]).await), OPENED);
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 7,
        statements: vec!["SELECT 1 / (600 - g) FROM generate_series(1, 1000) g".into()],
        paging: PagingMode::Hold,
        tx: manual(&[false]),
    });
    let DbEvent::Page { more: true, .. } = q.result(7).await else { panic!("a page with more") };
    let events = q.events_of(DbCommand::FetchMore { id: 7 }).await;
    assert!(events.iter().any(|e| matches!(e, DbEvent::Failed { id: 7, .. })), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    // An autocommit run in the transaction: undone alike.
    let events = q.manual_with(8, &[&insert(3), &insert(2)], TxRule::Auto).await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 8, .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    assert_eq!(q.value(9, &count).await, "2", "the transaction kept its write");
    assert_eq!(facts(&q.end_tx(10, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(obs.value(3, &count).await, "2");
}

/// With the statement cache off (and no pooler), manual commit runs row-returning statements in
/// its transaction (prepared as the unnamed statement there): the opening `INSERT … RETURNING`, a
/// failed run undone, the commit.
#[tokio::test(flavor = "multi_thread")]
async fn manual_commit_with_the_statement_cache_off() {
    let Some(url) = pg_url("manual_commit_with_the_statement_cache_off") else { return };
    let (_schema, _end, s, _) = scratch(&url, "mnocache");
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.clone()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = opts(SessionRole::Query).statement_cache(false);
    let mut q = Conn { session: PgDriver.connect(&cfg, SessionRole::Query, o, tx), rx };
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    let events = q.manual(1, &[&format!("INSERT INTO {s}.t VALUES (1) RETURNING x")], &[true]).await;
    let DbEvent::Page { rows, .. } = answer(&events) else { panic!("{events:?}") };
    assert_eq!(rows[0][0].as_deref(), Some("1"));
    assert_eq!(facts(&events), OPENED);
    let read = format!("SELECT x FROM {s}.t ORDER BY x");
    let events = q
        .manual(2, &[&format!("INSERT INTO {s}.t VALUES (2) RETURNING x"), &read, "SELECT 1/0"], &[true, false, false])
        .await;
    assert!(matches!(answer(&events), DbEvent::Failed { id: 2, .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    let events = q.manual(3, &[&read], &[false]).await;
    let DbEvent::Page { rows, .. } = answer(&events) else { panic!("{events:?}") };
    assert_eq!(rows.len(), 1);
    assert_eq!(facts(&q.end_tx(4, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(q.value(5, &format!("SELECT count(*) FROM {s}.t")).await, "1");
}

// ── session limits: lock wait, the server's idle limit ──────────

/// A query session of `tag` opened with these limits.
async fn limited(url: &str, tag: &str, lock_wait: Option<Duration>, server_idle: Option<Duration>) -> Conn {
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Query, tag)
        .dialer(dialer())
        .lock_wait(lock_wait)
        .server_idle(server_idle);
    let mut q = Conn { session: PgDriver.connect(&cfg, SessionRole::Query, o, tx), rx };
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    q
}

/// The lock wait limit cancels a statement waiting for a row of a `zz_` table another session
/// locked (`LockTimeout`, the session stays); `NOWAIT` is not one; inside a manual transaction
/// only the run that waited is undone (its savepoint) and the transaction keeps what it did; the
/// limit is the session's on a direct connection (`SHOW`), and a session without one has the
/// server's.
#[tokio::test(flavor = "multi_thread")]
async fn the_lock_wait_limit_cancels_a_statement_waiting_for_another_sessions_lock() {
    let Some(url) = pg_url("the_lock_wait_limit_cancels_a_statement_waiting_for_another_sessions_lock") else {
        return;
    };
    let (_schema, _end, s, tag) = scratch(&url, "lockw");
    for sql in [format!("CREATE TABLE {s}.u (x int)"), format!("INSERT INTO {s}.t VALUES (1)")] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut q = limited(&url, &tag, Some(Duration::from_secs(1)), None).await;
    assert_eq!(q.value(1, "SHOW lock_timeout").await, "1s", "the session's own");
    let mut holder = Conn::open(&url, SessionRole::Query).await;
    let row = format!("SELECT x FROM {s}.t WHERE x = 1 FOR UPDATE");
    assert_eq!(facts(&holder.manual(1, &[&row], &[true]).await), OPENED);
    let update = format!("UPDATE {s}.t SET x = x WHERE x = 1");
    let start = Instant::now();
    let DbEvent::Failed { error: DbError::LockTimeout(msg), .. } = q.run(2, &update).await else {
        panic!("the wait was not cut short")
    };
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    assert!(msg.contains("lock timeout"), "{msg}");
    assert_eq!(q.value(3, "SELECT 1").await, "1", "the session stays");
    // `NOWAIT` did not wait: a lock not waited for, with the server's message.
    let DbEvent::Failed { error, .. } = q.run(4, &format!("{row} NOWAIT")).await else { panic!("NOWAIT") };
    assert!(matches!(&error, DbError::LockBusy(m) if m.contains("could not obtain lock")), "{error:?}");
    // In a manual transaction: the run that waited goes back to its savepoint.
    let events = q.manual(5, &[&format!("INSERT INTO {s}.u VALUES (1)")], &[true]).await;
    assert_eq!(facts(&events), OPENED);
    let events = q.manual(6, &[&update], &[true]).await;
    assert!(matches!(answer(&events), DbEvent::Failed { error: DbError::LockTimeout(_), .. }), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    assert_eq!(facts(&holder.end_tx(2, false).await), ["RolledBack", "block false", "open false"]);
    assert_eq!(facts(&q.end_tx(7, true).await), ["Committed", "block false", "open false"]);
    assert_eq!(q.value(8, &format!("SELECT count(*) FROM {s}.u")).await, "1", "the transaction kept its insert");
    // Without a limit: the server's (none on the dev server).
    let mut plain = limited(&url, &format!("{tag}p"), None, None).await;
    assert_eq!(plain.value(1, "SHOW lock_timeout").await, "0");
}

/// The server's idle limit ends a session that sat idle past it (`IdleSessionTimeout`, PostgreSQL
/// 14 and later); a session without one stays.
#[tokio::test(flavor = "multi_thread")]
async fn the_servers_idle_limit_ends_an_idle_session() {
    let Some(url) = pg_url("the_servers_idle_limit_ends_an_idle_session") else { return };
    let tag = format!("sidle{}", std::process::id());
    let mut q = limited(&url, &tag, None, Some(Duration::from_secs(1))).await;
    let version: u32 = q.value(1, "SHOW server_version_num").await.parse().expect("version");
    if version < 140000 {
        return;
    }
    assert_eq!(q.value(2, "SHOW idle_session_timeout").await, "1s");
    let lost = q.wait(|e| matches!(e, DbEvent::Lost { .. }), 15).await;
    let DbEvent::Lost { error: DbError::IdleSessionTimeout(msg) } = lost else { panic!("{lost:?}") };
    assert!(msg.starts_with("FATAL"), "{msg}");
    let mut plain = limited(&url, &format!("{tag}p"), None, None).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(plain.value(1, "SHOW idle_session_timeout").await, "0", "the server's");
}

// ── session presets: what a query session starts with ──────────

/// The statements `profile` (its own `session_sql`, a preset it names) starts its query sessions
/// with, as the app makes them (`profile::session::plan`).
fn start_up_of(
    profile: &ConnectionConfig,
    presets: &[datarig_core::profile::session::SessionPreset],
) -> Vec<datarig_core::driver::SessionStatement> {
    use datarig_core::profile::session::{Defaults, plan};
    plan(profile, &Default::default(), Defaults::default(), presets).expect("a valid plan").statements()
}

/// A session of `role` that starts with `sql` (and lock wait limit `lock_wait`): connected, or
/// why not (no `Connected` came before the failure).
async fn starting(
    url: &str,
    role: SessionRole,
    tag: &str,
    sql: Vec<datarig_core::driver::SessionStatement>,
    lock_wait: Option<Duration>,
) -> Result<Conn, DbError> {
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
    let (tx, mut rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, role, tag).dialer(dialer()).lock_wait(lock_wait).session_sql(sql);
    let session = PgDriver.connect(&cfg, role, o, tx);
    loop {
        match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
            Ok(Some(DbEvent::Connected)) => return Ok(Conn { session, rx }),
            Ok(Some(DbEvent::ConnectFailed { error, .. })) => return Err(error),
            Ok(Some(_)) => {}
            Ok(None) => panic!("event channel closed"),
            Err(_) => panic!("timed out connecting"),
        }
    }
}

/// On a direct connection the preset's statements, then the profile's, are the session's own, in
/// that order (a later one of the same setting wins), after the app's lock wait limit (a setting
/// of its own, which they leave as it is); a metadata session gets none of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_session_starts_with_its_preset_then_its_own_statements() {
    use datarig_core::profile::session::{Dbms, SessionPreset, SessionRef};
    let Some(url) = pg_url("a_query_session_starts_with_its_preset_then_its_own_statements") else { return };
    let tag = format!("sess{}", std::process::id());
    let preset = SessionPreset::new(
        "reporting",
        Dbms::Postgres,
        vec!["SET statement_timeout = '45s'".into(), "SET work_mem = '7MB'".into()],
    );
    let profile = ConnectionConfig {
        session: SessionRef::Named("reporting".into()),
        session_sql: vec!["SET work_mem = '9MB'".into()],
        ..ConnectionConfig::test_db()
    };
    let sql = start_up_of(&profile, std::slice::from_ref(&preset));
    assert_eq!(sql.len(), 3);
    let mut q =
        starting(&url, SessionRole::Query, &tag, sql.clone(), Some(Duration::from_secs(2))).await.expect("connects");
    assert_eq!(q.value(1, "SHOW statement_timeout").await, "45s", "the preset's");
    assert_eq!(q.value(2, "SHOW work_mem").await, "9MB", "the profile's, after the preset's");
    assert_eq!(q.value(3, "SHOW lock_timeout").await, "2s", "the app's limit stays");
    // Each was the session's own setting (not a transaction's): the source says so.
    assert_eq!(q.value(4, "SELECT source FROM pg_settings WHERE name = 'work_mem'").await, "session");
    // A metadata session never starts with them.
    let meta = starting(&url, SessionRole::Meta, &tag, sql, None).await;
    assert!(meta.is_ok(), "the metadata session connects");
    let mut plain = starting(&url, SessionRole::Query, &format!("{tag}p"), Vec::new(), None).await.unwrap();
    assert_eq!(plain.value(1, "SHOW statement_timeout").await, "0", "the server's");
}

/// A start-up statement the server refuses fails the connect: which one and the server's words,
/// and no `Connected` before it (the session never runs without it).
#[tokio::test(flavor = "multi_thread")]
async fn a_failing_start_up_statement_fails_the_connect() {
    use datarig_core::driver::SessionStatement;
    let Some(url) = pg_url("a_failing_start_up_statement_fails_the_connect") else { return };
    let tag = format!("sessf{}", std::process::id());
    let st = |sql: &str| SessionStatement { sql: sql.into(), per_transaction: None, identity: false };
    let sql = vec![st("SET work_mem = '7MB'"), st("SET work_mem = 'lots'"), st("SET statement_timeout = '1s'")];
    match starting(&url, SessionRole::Query, &tag, sql, None).await {
        Err(DbError::SessionSql { index: 1, statement, error }) => {
            assert_eq!(statement, "SET work_mem = 'lots'");
            assert!(matches!(*error, DbError::Server(ref m) if m.contains("work_mem")), "{error:?}");
        }
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("connected"),
    }
    // A setting the server does not know is refused the same way.
    let unknown = vec![st("SET no_such_setting = 1")];
    assert!(matches!(
        starting(&url, SessionRole::Query, &tag, unknown, None).await,
        Err(DbError::SessionSql { index: 0, .. })
    ));
}

/// Create in `schema` an operator `op` for `ty` whose answer is always `answer`.
fn shadow_operator(url: &str, schema: &str, op: &str, ty: &str, answer: bool) {
    for sql in [
        format!("CREATE FUNCTION {schema}.shadow(a {ty}, b {ty}) RETURNS boolean LANGUAGE sql AS 'SELECT {answer}'"),
        format!("CREATE OPERATOR {schema}.{op} (LEFTARG = {ty}, RIGHTARG = {ty}, FUNCTION = {schema}.shadow)"),
    ] {
        pg_clean::run_fresh(url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
}

/// The first column of the first row `sql` answers.
async fn first_cell(c: &mut Conn, id: u64, sql: &str) -> Option<String> {
    let DbEvent::Page { rows, .. } = c.run(id, sql).await else { panic!("no rows: {sql}") };
    rows[0][0].clone()
}

/// A session whose `search_path` lists a schema ahead of `pg_catalog`, with a `<>` for time
/// stamps of its own that always answers true: asked whether a block is open after a failed
/// statement, the session still says no.
#[tokio::test(flavor = "multi_thread")]
async fn a_schema_ahead_of_pg_catalog_does_not_answer_whether_a_block_is_open() {
    let Some(url) = pg_url("a_schema_ahead_of_pg_catalog_does_not_answer_whether_a_block_is_open") else { return };
    let (_database, url) = own_database(&url, "pathblock");
    let (_schema_guard, _terminate, schema, _tag) = scratch(&url, "pathblock");
    shadow_operator(&url, &schema, "<>", "timestamptz", true);
    let mut c = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(c.run(1, &format!("SET search_path = {schema}, pg_catalog")).await, DbEvent::Done { .. }));
    let now = "SELECT pg_catalog.now() <> pg_catalog.now()";
    assert_eq!(first_cell(&mut c, 2, now).await.as_deref(), Some("true"), "the schema's operator is in effect");
    c.drain(200).await;
    c.session.send(DbCommand::Execute {
        id: 3,
        statements: vec!["SELECT 1 / 0".to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    let events = c.drain(500).await;
    assert!(events.iter().any(|e| matches!(e, DbEvent::Failed { id: 3, .. })), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, DbEvent::TxOpen(true))), "no block is open: {events:?}");
}

/// A catalog read is not led by a schema listed ahead of `pg_catalog`, whatever the session's
/// path, and the rest of the path stays what it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_read_puts_pg_catalog_first_on_the_path() {
    use datarig_driver_postgres::catalog_sql::BEGIN_READ;
    let Some(url) = pg_url("a_catalog_read_puts_pg_catalog_first_on_the_path") else { return };
    let (_database, url) = own_database(&url, "pathread");
    let (_schema_guard, _terminate, schema, _tag) = scratch(&url, "pathread");
    shadow_operator(&url, &schema, "=", "int", false);
    let mut c = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(c.run(1, &format!("SET search_path = {schema}, pg_catalog")).await, DbEvent::Done { .. }));
    assert_eq!(first_cell(&mut c, 2, "SELECT 1 = 1").await.as_deref(), Some("false"), "the schema's `=` is in effect");
    let mut id = 3;
    let mut begin = async |c: &mut Conn| {
        for statement in BEGIN_READ.split(';') {
            id += 1;
            assert!(!matches!(c.run(id, statement).await, DbEvent::Failed { .. }), "{statement}");
        }
    };
    begin(&mut c).await;
    assert_eq!(first_cell(&mut c, 100, "SELECT 1 = 1").await.as_deref(), Some("true"), "`pg_catalog` answers");
    let path = first_cell(&mut c, 101, "SELECT pg_catalog.current_setting('search_path')").await;
    assert_eq!(path, Some(format!("pg_catalog, {schema}, pg_catalog")));
    c.run(102, "ROLLBACK").await;
    assert_eq!(first_cell(&mut c, 103, "SELECT 1 = 1").await.as_deref(), Some("false"), "gone with the transaction");

    // An empty path is no list to add to.
    c.run(104, "SELECT pg_catalog.set_config('search_path', '', false)").await;
    begin(&mut c).await;
    let path = first_cell(&mut c, 105, "SELECT pg_catalog.current_setting('search_path')").await;
    assert_eq!(path.as_deref(), Some("pg_catalog"));
    c.run(106, "ROLLBACK").await;
}

/// A session still connecting, with nothing waited for yet: what is sent and cancelled now is
/// queued behind the connection.
fn connecting(url: &str) -> Conn {
    let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
    let (tx, rx) = unbounded_channel();
    let session = PgDriver.connect(&cfg, SessionRole::Query, opts(SessionRole::Query), tx);
    Conn { session, rx }
}

fn execute(id: u64, sql: &str) -> DbCommand {
    DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    }
}

/// A Ctrl+C while a run waits for the connection cancels that run: it is answered cancelled and
/// never reaches the server, and the run after it is not touched.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_of_a_queued_run_stops_that_run_and_no_later_one() {
    let Some(url) = pg_url("a_cancel_of_a_queued_run_stops_that_run_and_no_later_one") else { return };
    let (_schema_guard, _terminate, schema, _tag) = scratch(&url, "cancelq");
    let mut c = connecting(&url);
    c.session.send(execute(1, &format!("INSERT INTO {schema}.t VALUES (1)")));
    c.session.cancel();
    let ev = c.result(1).await;
    assert!(matches!(ev, DbEvent::Failed { error: DbError::Cancelled, cancelled: true, .. }), "{ev:?}");
    assert!(matches!(c.run(2, &format!("INSERT INTO {schema}.t VALUES (2)")).await, DbEvent::Done { .. }));
    let DbEvent::Page { rows, .. } = c.run(3, &format!("SELECT x FROM {schema}.t")).await else { panic!("rows") };
    assert_eq!(rows, [vec![Some("2".to_string())]], "only the run after it ran");
}

/// A count cancelled and asked again has the same id, and is another run: it is answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_count_asked_again_after_a_cancel_is_not_cancelled() {
    let Some(url) = pg_url("a_count_asked_again_after_a_cancel_is_not_cancelled") else { return };
    let (_schema_guard, _terminate, schema, _tag) = scratch(&url, "cancelc");
    let sql = format!("SELECT count(*) FROM {schema}.t");
    let mut c = connecting(&url);
    c.session.send(DbCommand::Count { id: 7, sql: sql.clone(), limit: None });
    c.session.cancel();
    let counted = |e: &DbEvent| matches!(e, DbEvent::Counted { id: 7, .. });
    let ev = c.wait(counted, 10).await;
    assert!(matches!(ev, DbEvent::Counted { result: Err(DbError::Cancelled), .. }), "{ev:?}");
    c.session.send(DbCommand::Count { id: 7, sql, limit: None });
    let ev = c.wait(counted, 10).await;
    assert!(matches!(ev, DbEvent::Counted { result: Ok(0), .. }), "{ev:?}");
}

/// A cancel is for the last run sent: a run queued before it still runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_of_a_queued_run_leaves_the_run_before_it() {
    let Some(url) = pg_url("a_cancel_of_a_queued_run_leaves_the_run_before_it") else { return };
    let (_schema_guard, _terminate, schema, _tag) = scratch(&url, "cancelb");
    let mut c = connecting(&url);
    c.session.send(execute(1, &format!("INSERT INTO {schema}.t VALUES (1)")));
    c.session.send(execute(2, &format!("INSERT INTO {schema}.t VALUES (2)")));
    c.session.cancel();
    assert!(matches!(c.result(1).await, DbEvent::Done { .. }), "the run before it");
    let ev = c.result(2).await;
    assert!(matches!(ev, DbEvent::Failed { cancelled: true, .. }), "{ev:?}");
    let DbEvent::Page { rows, .. } = c.run(3, &format!("SELECT x FROM {schema}.t")).await else { panic!("rows") };
    assert_eq!(rows, [vec![Some("1".to_string())]]);
}

/// A cancel whose stream takes long to open, while its run ends and the next one starts: a
/// cancel request names no statement, so it is not sent to stop the next one.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_delayed_past_its_run_does_not_stop_the_next_run() {
    let Some(url) = pg_url("a_cancel_delayed_past_its_run_does_not_stop_the_next_run") else { return };
    let tag = format!("slowcancel{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::Slow).await;
    start(&q, &mut obs, &tag, "SELECT pg_sleep(0.5)").await;
    q.session.cancel();
    assert!(matches!(q.result(1).await, DbEvent::Page { .. }), "the run ended before its cancel left");
    let ev = q.run(2, "SELECT pg_sleep(2)").await;
    assert!(matches!(ev, DbEvent::Page { .. }), "the next run is not stopped: {ev:?}");
}

/// A cancel sent while its run goes on that reaches the server only after the run ended (a slow
/// tunnel): a cancel request names no statement, so the next run starts once the server took it
/// in, which stops nothing on an idle session. The next run is not stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_that_reaches_the_server_late_does_not_stop_the_next_run() {
    let Some(url) = pg_url("a_cancel_that_reaches_the_server_late_does_not_stop_the_next_run") else { return };
    let tag = format!("latecancel{}", std::process::id());
    let _backends = Backends::new(&url, &tag);
    let (mut q, _, mut obs) = open_cancel_dial(&url, &tag, LaterDials::SlowWrite).await;
    start(&q, &mut obs, &tag, "SELECT pg_sleep(0.5)").await;
    q.session.cancel();
    assert!(matches!(q.result(1).await, DbEvent::Page { .. }), "the run ended before its cancel came");
    let ev = q.run(2, "SELECT pg_sleep(2)").await;
    assert!(matches!(ev, DbEvent::Page { .. }), "the next run is not stopped: {ev:?}");
}

// ── a count with a time limit, and the planner's estimate ─────────────────

impl Conn {
    /// Send `Count` with `limit` for result `id`: its answer, and how long it took.
    async fn count_within(&mut self, id: u64, sql: &str, limit: Option<Duration>) -> (Result<u64, DbError>, Duration) {
        let t0 = Instant::now();
        self.session.send(DbCommand::Count { id, sql: sql.to_string(), limit });
        let DbEvent::Counted { result, .. } = self.wait(|e| matches!(e, DbEvent::Counted { .. }), 30).await else {
            unreachable!()
        };
        (result, t0.elapsed())
    }

    /// Send `Estimate` of `sql`: its answer, and how long it took.
    async fn estimate(&mut self, id: u64, sql: &str) -> (Result<u64, DbError>, Duration) {
        let t0 = Instant::now();
        self.session.send(DbCommand::Estimate { id, sql: sql.to_string() });
        let DbEvent::Estimated { result, .. } = self.wait(|e| matches!(e, DbEvent::Estimated { .. }), 30).await else {
            unreachable!()
        };
        (result, t0.elapsed())
    }

    /// The first value of the first row `sql` answers.
    async fn first_value(&mut self, id: u64, sql: &str) -> Option<String> {
        match self.run(id, sql).await {
            DbEvent::Page { rows, .. } => rows.first().and_then(|r| r[0].clone()),
            other => panic!("{sql}: {other:?}"),
        }
    }
}

/// A count with a time limit, behind an `ACCESS EXCLUSIVE` lock another session holds: the
/// server stops it at the limit (`TimedOut`, told from a cancel), or it gives up waiting for the
/// lock after 2 s (`LockTimeout`) when the limit is longer; the user's cancel is `Cancelled`; a
/// shorter limit of the session's own is kept; the connection lost is the usual error. None of
/// them is a number, and the session's settings are as before each.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_count_is_told_apart_when_stopped_cancelled_or_lost() {
    let Some(url) = pg_url("a_bounded_count_is_told_apart_when_stopped_cancelled_or_lost") else { return };
    let pid = std::process::id();
    let table = format!("public.it_bounded_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let tag = format!("bounded{pid}");
    let (mut q, mut b) = tagged(&url, &tag).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 2000) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let rows = format!("SELECT * FROM {table} WHERE (id > 100)");
    let counted = count_of(&rows);
    let limit = Some(Duration::from_secs(30));
    let settings = "SELECT current_setting('statement_timeout') || ' ' || current_setting('lock_timeout')";
    let before = q.first_value(1, settings).await;
    assert_eq!(q.count_within(2, &counted, limit).await.0, Ok(1900));
    assert_eq!(q.first_value(3, settings).await, before, "nothing stays on the session");
    // Held by another session.
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let (got, took) = q.count_within(4, &counted, Some(Duration::from_secs(1))).await;
    assert_eq!(got, Err(DbError::TimedOut(Duration::from_secs(1))), "{took:?}");
    assert!(took < Duration::from_millis(1900), "stopped at the limit, before the lock wait's: {took:?}");
    let (got, took) = q.count_within(5, &counted, limit).await;
    assert!(matches!(got, Err(DbError::LockTimeout(_))), "{got:?}");
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(10), "{took:?}");
    assert_eq!(q.first_value(6, settings).await, before);
    // The user's cancel while it waits.
    q.session.send(DbCommand::Count { id: 7, sql: counted.clone(), limit });
    tokio::time::sleep(Duration::from_millis(300)).await;
    q.session.cancel();
    let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 20).await else {
        unreachable!()
    };
    assert_eq!(result, Err(DbError::Cancelled));
    // A shorter limit the session has stays the limit (and is the one said).
    assert!(matches!(q.run(8, "SET statement_timeout = '700ms'").await, DbEvent::Done { .. }));
    let (got, _) = q.count_within(9, &counted, limit).await;
    assert_eq!(got, Err(DbError::TimedOut(Duration::from_millis(700))));
    assert_eq!(q.first_value(10, "SELECT current_setting('statement_timeout')").await.as_deref(), Some("700ms"));
    assert!(matches!(q.run(11, "RESET statement_timeout").await, DbEvent::Done { .. }));
    // Inside the user's block: no limit of the count's own, the block's settings unchanged.
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(12, "BEGIN").await, DbEvent::Done { .. }));
    assert_eq!(q.count_within(13, &counted, limit).await.0, Ok(1900));
    assert_eq!(q.first_value(14, settings).await, before, "the block's own settings");
    assert!(matches!(q.run(15, "ROLLBACK").await, DbEvent::Done { .. }));
    // The connection lost while it waits: the usual error, never a number.
    assert!(matches!(b.run(5, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(6, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    q.session.send(DbCommand::Count { id: 16, sql: counted.clone(), limit });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let kill =
        format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'datarig-q-{tag}'");
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let DbEvent::Page { .. } = c.run(1, &kill).await else { panic!("terminate") };
    let mut seen = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), q.rx.recv()).await {
        let lost = matches!(ev, DbEvent::Lost { .. });
        seen.push(ev);
        if lost {
            break;
        }
    }
    assert!(seen.iter().any(|e| matches!(e, DbEvent::Lost { .. })), "{seen:?}");
    assert!(
        !seen.iter().any(|e| matches!(
            e,
            DbEvent::Counted { result: Ok(_) | Err(DbError::TimedOut(_) | DbError::Cancelled), .. }
        )),
        "{seen:?}"
    );
    assert!(matches!(b.run(7, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// The planner's estimate takes no lock but the `AccessShareLock` of planning, and only while it
/// plans: it is answered while another session holds `EXCLUSIVE` (which conflicts with every
/// other lock), waits for `ACCESS EXCLUSIVE` asking for nothing more (`pg_locks`) and gives up
/// after 2 s, holding nothing after. Not asked inside a transaction block.
#[tokio::test(flavor = "multi_thread")]
async fn an_estimate_takes_no_lock_beyond_access_share() {
    let Some(url) = pg_url("an_estimate_takes_no_lock_beyond_access_share") else { return };
    let pid = std::process::id();
    let table = format!("public.it_estimate_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let tag = format!("estimate{pid}");
    let (mut q, mut b) = tagged(&url, &tag).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 5000) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    assert!(matches!(b.run(1, &format!("ANALYZE {table}")).await, DbEvent::Done { .. }));
    let rows = format!("SELECT * FROM {table} WHERE (id > 1000)");
    let settings = "SELECT current_setting('statement_timeout') || ' ' || current_setting('lock_timeout')";
    let before = q.first_value(1, settings).await;
    let (est, _) = q.estimate(2, &rows).await;
    let est = est.expect("an estimate");
    assert!((2_000..=6_000).contains(&est), "{est}");
    let capped = format!("{rows} LIMIT 10");
    assert_eq!(q.estimate(3, &capped).await.0, Ok(10), "the cap is the planner's too");
    assert_eq!(q.first_value(4, settings).await, before, "nothing stays on the session");
    // EXCLUSIVE conflicts with every lock but ACCESS SHARE.
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    assert!(q.estimate(5, &rows).await.0.is_ok(), "asked for nothing stronger than ACCESS SHARE");
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
    // ACCESS EXCLUSIVE: it waits, asking for ACCESS SHARE only, then gives up.
    assert!(matches!(b.run(5, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(6, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let t0 = Instant::now();
    q.session.send(DbCommand::Estimate { id: 6, sql: rows.clone() });
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let locks = format!(
        "SELECT string_agg(l.mode || ':' || l.granted, ',' ORDER BY l.mode) FROM pg_locks l JOIN pg_stat_activity a \
         ON a.pid = l.pid WHERE a.application_name = 'datarig-q-{tag}' AND l.relation = '{table}'::regclass"
    );
    let mut seen = None;
    for i in 0..50 {
        seen = c.first_value(10 + i, &locks).await;
        if seen.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(seen.as_deref(), Some("AccessShareLock:false"));
    let DbEvent::Estimated { result, .. } = q.wait(|e| matches!(e, DbEvent::Estimated { .. }), 20).await else {
        unreachable!()
    };
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(c.first_value(100, &locks).await, None, "nothing held after");
    assert!(matches!(b.run(7, "ROLLBACK").await, DbEvent::Done { .. }));
    // Inside a transaction block: not asked.
    assert!(matches!(q.run(7, "BEGIN").await, DbEvent::Done { .. }));
    assert_eq!(q.estimate(8, &rows).await.0, Err(DbError::NotSupported));
    assert!(matches!(q.run(9, "ROLLBACK").await, DbEvent::Done { .. }));
    assert_eq!(q.first_value(10, settings).await, before);
}

/// The limits of a bounded count and of an estimate are set by the app's own statement, which
/// names every function it calls in `pg_catalog` and takes no operator or cast whose meaning the
/// search path could change: with a schema first on the path that has operators of the same
/// names and argument types as the built-in ones (each fails when it runs), both are answered,
/// and the session's settings are as before. So does the question whether a block is open, which
/// a bounded read asks first when that is not known.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_read_runs_nothing_the_search_path_can_shadow() {
    let Some(url) = pg_url("a_bounded_read_runs_nothing_the_search_path_can_shadow") else { return };
    let (_database, url) = own_database(&url, "shadow");
    let pid = std::process::id();
    let schema = format!("zz_shadow_{pid}");
    let _schema = SchemaGuard::new(&url, &schema);
    let table = format!("public.it_shadowt_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let fails = |name: &str, args: &str| {
        format!(
            "CREATE FUNCTION {schema}.{name}({args}) RETURNS boolean LANGUAGE plpgsql AS \
             $$BEGIN RAISE EXCEPTION 'zz_ shadow {name} ran'; END$$"
        )
    };
    let operator = |op: &str, function: &str, ty: &str| {
        format!("CREATE OPERATOR {schema}.{op} (LEFTARG = {ty}, RIGHTARG = {ty}, FUNCTION = {schema}.{function})")
    };
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {table} AS SELECT g::bigint AS id FROM generate_series(1, 50) g"),
        fails("zz_int", "bigint, bigint"),
        fails("zz_text", "text, text"),
        fails("zz_time", "timestamptz, timestamptz"),
        operator("<>", "zz_time", "timestamptz"),
        operator("<", "zz_int", "bigint"),
        operator(">", "zz_int", "bigint"),
        operator("=", "zz_int", "bigint"),
        operator("=", "zz_text", "text"),
        format!(
            "CREATE FUNCTION {schema}.set_config(text, text, boolean) RETURNS text LANGUAGE plpgsql AS \
             $$BEGIN RAISE EXCEPTION 'zz_ shadow set_config ran'; END$$"
        ),
    ] {
        assert!(matches!(b.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let settings = "SELECT current_setting('statement_timeout') || ' ' || current_setting('lock_timeout')";
    let before = q.first_value(1, settings).await;
    let path = format!("SET search_path = {schema}, pg_catalog, public");
    assert!(matches!(q.run(2, &path).await, DbEvent::Done { .. }));
    // The path is the session's: its operators are the ones a statement of the user's gets. The
    // question after that failure gets no answer, so the session does not know whether a block
    // is open, and the count must ask again.
    proxy.fault_start("SELECT pg_catalog.now()", pg_proxy::Fault::Instead("SELECT 1/0".into()));
    let shadowed = q.run(3, "SELECT 1::bigint < 2::bigint").await;
    assert!(
        matches!(&shadowed, DbEvent::Failed { error, .. } if format!("{error:?}").contains("zz_ shadow zz_int ran")),
        "{shadowed:?}"
    );
    // Asked after the run's answer went out.
    let deadline = Instant::now() + Duration::from_secs(5);
    while proxy.fault_pending() {
        assert!(Instant::now() < deadline, "the question after the failure never came");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id IS NOT NULL)"));
    let limit = Some(Duration::from_secs(30));
    assert_eq!(q.count_within(4, &counted, limit).await.0, Ok(50));
    let bounded = |s: &pg_proxy::Sent| matches!(s, pg_proxy::Sent::Query(t) if t.starts_with("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; SELECT s.name"));
    assert!(proxy.sent().iter().any(bounded), "the question was answered: the count ran within its limits");
    let rows = format!("SELECT * FROM {table} WHERE (id IS NOT NULL) LIMIT 10");
    assert_eq!(q.estimate(5, &rows).await.0, Ok(10));
    assert!(matches!(q.run(6, "RESET search_path").await, DbEvent::Done { .. }));
    assert_eq!(q.first_value(7, settings).await, before, "nothing stays on the session");
}

/// A bounded count or an estimate is answered only when its transaction ended: a `COMMIT` the
/// server refuses (as one a cancel stops before it runs, which leaves the transaction open and
/// aborted) makes it a failure, and the session is out of that transaction after it (the next
/// statement runs, with the session's own settings); a connection lost before the `COMMIT` is
/// answered is never a number either.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_read_whose_commit_fails_is_no_answer() {
    let Some(url) = pg_url("a_bounded_read_whose_commit_fails_is_no_answer") else { return };
    let pid = std::process::id();
    let table = format!("public.it_commitf_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    let limit = Some(Duration::from_secs(30));
    let settings = "SELECT current_setting('statement_timeout') || ' ' || current_setting('lock_timeout')";
    let before = q.first_value(1, settings).await;
    assert_eq!(q.count_within(2, &counted, limit).await.0, Ok(40));
    // Answered once what the session sent before is done (the `COMMIT` that ends a statement's
    // transaction of its own too): a count without a limit sends none of its own.
    let settled = async |q: &mut Conn, id| assert_eq!(q.count_within(id, &counted, None).await.0, Ok(40));
    let refused = || pg_proxy::Fault::Instead("SELECT 1/0".into());
    proxy.fault("COMMIT", refused());
    let (got, _) = q.count_within(3, &counted, limit).await;
    assert!(!proxy.fault_pending(), "the count's COMMIT met the fault");
    assert!(matches!(got, Err(DbError::Server(_))), "{got:?}");
    assert_eq!(q.first_value(4, settings).await, before, "out of the count's transaction");
    settled(&mut q, 40).await;
    proxy.fault("COMMIT", refused());
    let (got, _) = q.estimate(5, &rows).await;
    assert!(!proxy.fault_pending(), "the estimate's COMMIT met the fault");
    assert!(matches!(got, Err(DbError::Server(_))), "{got:?}");
    assert_eq!(q.first_value(6, settings).await, before, "out of the estimate's transaction");
    settled(&mut q, 60).await;
    // The connection closed where the COMMIT was to go.
    proxy.fault("COMMIT", pg_proxy::Fault::Close);
    q.session.send(DbCommand::Count { id: 7, sql: counted.clone(), limit });
    let mut seen = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), q.rx.recv()).await {
        let lost = matches!(ev, DbEvent::Lost { .. });
        seen.push(ev);
        if lost {
            break;
        }
    }
    assert!(seen.iter().any(|e| matches!(e, DbEvent::Lost { .. })), "{seen:?}");
    assert!(!seen.iter().any(|e| matches!(e, DbEvent::Counted { result: Ok(_), .. })), "{seen:?}");
}

/// A bounded read goes out only once the query with the `BEGIN … READ ONLY` and the limits it needs
/// said they took effect: with the `BEGIN` failing where it stands (as one a cancel stops before
/// it runs), nothing more is sent. A read that ran anyway would wait for the lock held here, with
/// no limit at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_read_whose_begin_fails_never_runs() {
    let Some(url) = pg_url("a_bounded_read_whose_begin_fails_never_runs") else { return };
    let pid = std::process::id();
    let table = format!("public.it_beginf_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    let limit = Some(Duration::from_secs(30));
    let settings = "SELECT current_setting('statement_timeout') || ' ' || current_setting('lock_timeout')";
    let before = q.first_value(1, settings).await;
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let failing = || pg_proxy::Fault::Head("SELECT 1/0".into());
    proxy.fault_start("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY", failing());
    q.session.send(DbCommand::Count { id: 2, sql: counted.clone(), limit });
    let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 5).await else {
        unreachable!()
    };
    assert!(!proxy.fault_pending(), "the count's BEGIN met the fault");
    assert!(matches!(&result, Err(DbError::Server(m)) if m.text.contains("division by zero")), "{result:?}");
    assert_eq!(q.first_value(3, settings).await, before, "the session is as it was");
    proxy.fault_start("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY", failing());
    q.session.send(DbCommand::Estimate { id: 4, sql: rows.clone() });
    let DbEvent::Estimated { result, .. } = q.wait(|e| matches!(e, DbEvent::Estimated { .. }), 5).await else {
        unreachable!()
    };
    assert!(!proxy.fault_pending(), "the estimate's BEGIN met the fault");
    assert!(matches!(&result, Err(DbError::Server(m)) if m.text.contains("division by zero")), "{result:?}");
    assert_eq!(q.first_value(5, settings).await, before, "the session is as it was");
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
    assert_eq!(q.count_within(6, &counted, limit).await.0, Ok(40));
}

/// The app's bounded reads (a count with its limit, an estimate) set their isolation level:
/// under a `SERIALIZABLE` default, while another session's serializable transaction that wrote
/// is open, they take no predicate lock (`SIReadLock`, kept past their end while that one is
/// open) that other sessions' serializable transactions could fail on. A statement of the
/// user's at that default takes one, as the server's rules say.
#[tokio::test(flavor = "multi_thread")]
async fn bounded_reads_take_no_predicate_lock_under_a_serializable_default() {
    let Some(url) = pg_url("bounded_reads_take_no_predicate_lock_under_a_serializable_default") else { return };
    let pid = std::process::id();
    let (table, other) = (format!("public.it_siread_{pid}"), format!("public.it_sireadw_{pid}"));
    let (_guard, _other) = (TableGuard(url.clone(), table.clone()), TableGuard(url.clone(), other.clone()));
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 100) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    assert!(matches!(b.run(2, &format!("CREATE TABLE {other} (id int)")).await, DbEvent::Done { .. }));
    let mut q = Conn::open(&serializable_url(&url, false), SessionRole::Query).await;
    let default = q.first_value(1, "SELECT current_setting('default_transaction_isolation')").await;
    assert_eq!(default.as_deref(), Some("serializable"));
    let backend = q.first_value(2, "SELECT pg_backend_pid()::text").await.unwrap();
    let mut writer = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(writer.run(1, "BEGIN ISOLATION LEVEL SERIALIZABLE").await, DbEvent::Done { .. }));
    assert!(matches!(writer.run(2, &format!("INSERT INTO {other} VALUES (1)")).await, DbEvent::Done { .. }));
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    assert_eq!(q.count_within(3, &count_of(&rows), Some(Duration::from_secs(30))).await.0, Ok(90));
    q.session.send(DbCommand::Estimate { id: 4, sql: rows.clone() });
    let DbEvent::Estimated { result, .. } = q.wait(|e| matches!(e, DbEvent::Estimated { .. }), 10).await else {
        unreachable!()
    };
    assert!(result.is_ok(), "{result:?}");
    let locks = format!("SELECT count(*)::text FROM pg_locks WHERE pid = {backend} AND mode = 'SIReadLock'");
    assert_eq!(b.first_value(3, &locks).await.as_deref(), Some("0"), "the app's reads");
    // The measure holds: the user's own statement there takes one.
    assert!(matches!(q.run(5, &rows).await, DbEvent::Page { .. }));
    assert_ne!(b.first_value(4, &locks).await.as_deref(), Some("0"), "the user's statement");
    assert!(matches!(writer.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// A count without a time limit outside the user's block (the exact count of a table tab) sets
/// its isolation level too, on a read-only session and on one that is not: under a
/// `SERIALIZABLE` default, while another session's serializable transaction that wrote is open,
/// it takes no predicate lock. Inside the user's block it runs in that block as it is: at the
/// block's level (the default, `SERIALIZABLE`), whose predicate locks it takes.
#[tokio::test(flavor = "multi_thread")]
async fn an_exact_count_takes_no_predicate_lock_under_a_serializable_default() {
    let Some(url) = pg_url("an_exact_count_takes_no_predicate_lock_under_a_serializable_default") else { return };
    let pid = std::process::id();
    let (table, other) = (format!("public.it_xsiread_{pid}"), format!("public.it_xsireadw_{pid}"));
    let (_guard, _other) = (TableGuard(url.clone(), table.clone()), TableGuard(url.clone(), other.clone()));
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 100) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    assert!(matches!(b.run(2, &format!("CREATE TABLE {other} (id int)")).await, DbEvent::Done { .. }));
    let mut writer = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(writer.run(1, "BEGIN ISOLATION LEVEL SERIALIZABLE").await, DbEvent::Done { .. }));
    assert!(matches!(writer.run(2, &format!("INSERT INTO {other} VALUES (1)")).await, DbEvent::Done { .. }));
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    let level = "SELECT current_setting('transaction_isolation')";
    let mut id = 2;
    for read_only in [false, true] {
        let mut q = Conn::open_with(&serializable_url(&url, false), SessionRole::Query, read_only).await;
        assert_eq!(q.first_value(1, level).await.as_deref(), Some("serializable"), "read-only {read_only}");
        let backend = q.first_value(2, "SELECT pg_backend_pid()::text").await.unwrap();
        let locks = format!("SELECT count(*)::text FROM pg_locks WHERE pid = {backend} AND mode = 'SIReadLock'");
        assert_eq!(q.count_within(3, &counted, None).await.0, Ok(90), "read-only {read_only}");
        id += 1;
        assert_eq!(b.first_value(id, &locks).await.as_deref(), Some("0"), "read-only {read_only}: the count");
        // In the user's block the count is the block's: its level, its predicate locks.
        assert!(matches!(q.run(4, "BEGIN").await, DbEvent::Done { .. }));
        assert_eq!(q.count_within(5, &counted, None).await.0, Ok(90), "read-only {read_only}");
        assert_eq!(q.first_value(6, level).await.as_deref(), Some("serializable"), "read-only {read_only}");
        id += 1;
        assert_ne!(b.first_value(id, &locks).await.as_deref(), Some("0"), "read-only {read_only}: in the block");
        assert!(matches!(q.run(7, "ROLLBACK").await, DbEvent::Done { .. }));
    }
    assert!(matches!(writer.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// The user's cancel is for the last run sent, and never for one sent after it: asked before a
/// bounded count was sent, the count is not cancelled (it runs to its limit, `TimedOut`); asked
/// while the count waits behind a run, the count is cancelled (`Cancelled`, at once when its
/// turn comes), never left to run to its limit and called stopped there.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_is_for_the_last_run_sent_before_it() {
    let Some(url) = pg_url("a_cancel_is_for_the_last_run_sent_before_it") else { return };
    let pid = std::process::id();
    let table = format!("public.it_cancelfor_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let tag = format!("cancelfor{pid}");
    let (mut q, mut b) = tagged(&url, &tag).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    let limit = Some(Duration::from_secs(1));
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    // Asked before the count was sent: an earlier command's.
    q.session.cancel();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (got, took) = q.count_within(1, &counted, limit).await;
    assert_eq!(got, Err(DbError::TimedOut(Duration::from_secs(1))), "{took:?}");
    // Asked while the count waits behind a run of the user's: the count's, not the run's.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec!["SELECT pg_sleep(1)".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    q.session.send(DbCommand::Count { id: 3, sql: counted.clone(), limit });
    let mut side = Conn::open(&url, SessionRole::Query).await;
    started(&mut side, &tag).await;
    q.session.cancel();
    let ran = q.result(2).await;
    assert!(!matches!(ran, DbEvent::Failed { .. }), "the run before it goes on: {ran:?}");
    let t0 = Instant::now();
    let DbEvent::Counted { id, result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 20).await else {
        unreachable!()
    };
    assert_eq!((id, result), (3, Err(DbError::Cancelled)));
    assert!(t0.elapsed() < Duration::from_secs(1), "cancelled at once: {:?}", t0.elapsed());
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
    // A command sent after the cancel is not cancelled by it.
    assert_eq!(q.count_within(5, &counted, limit).await.0, Ok(40));
}

/// A count taken while a portal is open is cancelled like any other run. A cancel is for the last
/// one sent: asked while a count runs and another waits behind it, the one waiting does not
/// start and the one running goes on; asked for the one running, it stops. The portal goes on
/// paging after either.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_of_a_count_in_a_held_portal_is_for_the_last_one_sent() {
    let Some(url) = pg_url("a_cancel_of_a_count_in_a_held_portal_is_for_the_last_one_sent") else { return };
    let pid = std::process::id();
    let (paged, locked) = (format!("public.it_cancelp_{pid}"), format!("public.it_cancell_{pid}"));
    // A count keeps its read lock until the portal's transaction ends: the second lock is on another table.
    let again = format!("public.it_cancela_{pid}");
    let _guards = (
        TableGuard(url.clone(), paged.clone()),
        TableGuard(url.clone(), locked.clone()),
        TableGuard(url.clone(), again.clone()),
    );
    let tag = format!("cancelp{pid}");
    let (mut q, mut b) = tagged(&url, &tag).await;
    for sql in [
        format!("CREATE TABLE {paged} AS SELECT g AS id FROM generate_series(1, 5000) g"),
        format!("CREATE TABLE {locked} AS SELECT g AS id FROM generate_series(1, 50) g"),
        format!("CREATE TABLE {again} AS SELECT g AS id FROM generate_series(1, 50) g"),
    ] {
        assert!(matches!(b.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let page = q.run(1, &format!("SELECT * FROM {paged} ORDER BY id")).await;
    assert!(matches!(page, DbEvent::Page { more: true, .. }), "{page:?}");
    let lock = |table: &str| format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE");
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &lock(&locked)).await, DbEvent::Done { .. }));
    // Outside a transaction, whose view of the server's activity would stay as first read.
    let mut side = Conn::open(&url, SessionRole::Query).await;
    let counted = count_of(&format!("SELECT * FROM {locked} WHERE (id > 10)"));
    q.session.send(DbCommand::Count { id: 2, sql: counted.clone(), limit: None });
    q.session.send(DbCommand::Count { id: 3, sql: counted.clone(), limit: None });
    started(&mut side, &tag).await;
    q.session.cancel();
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
    for (want, answer) in [(2, Ok(40)), (3, Err(DbError::Cancelled))] {
        let DbEvent::Counted { id, result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 5).await else {
            unreachable!()
        };
        assert_eq!((id, result), (want, answer));
    }
    assert!(matches!(b.run(5, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(6, &lock(&again)).await, DbEvent::Done { .. }));
    // An estimate refused here is a run all the same: the cancel below finds the count after it.
    let rows = format!("SELECT * FROM {again} WHERE (id > 10)");
    assert_eq!(q.estimate(9, &rows).await.0, Err(DbError::NotSupported));
    q.session.send(DbCommand::Count { id: 4, sql: count_of(&rows), limit: None });
    started(&mut side, &tag).await;
    q.session.cancel();
    let DbEvent::Counted { id, result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 5).await else {
        unreachable!()
    };
    assert_eq!((id, result), (4, Err(DbError::Cancelled)));
    assert!(matches!(b.run(7, "ROLLBACK").await, DbEvent::Done { .. }));
    q.session.send(DbCommand::FetchMore { id: 1 });
    let more = q.result(1).await;
    assert!(matches!(&more, DbEvent::Page { rows, .. } if !rows.is_empty()), "{more:?}");
    assert_eq!(q.count_within(5, &counted, None).await.0, Ok(40));
}

/// A statement stopped by something other than the user's cancel and before its limit (another
/// session's `pg_cancel_backend`) is what the server says it is, not called a cancel of the
/// user's.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_read_stopped_by_someone_else_is_no_cancel_of_the_users() {
    let Some(url) = pg_url("a_bounded_read_stopped_by_someone_else_is_no_cancel_of_the_users") else { return };
    let pid = std::process::id();
    let table = format!("public.it_stopped_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let tag = format!("stopped{pid}");
    let (mut q, mut b) = tagged(&url, &tag).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let backend = q.first_value(1, "SELECT pg_backend_pid()").await.unwrap();
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    q.session.send(DbCommand::Count { id: 2, sql: counted, limit: Some(Duration::from_secs(30)) });
    let mut side = Conn::open(&url, SessionRole::Query).await;
    started(&mut side, &tag).await;
    assert!(matches!(side.run(1, &format!("SELECT pg_cancel_backend({backend})")).await, DbEvent::Page { .. }));
    let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 10).await else {
        unreachable!()
    };
    assert!(matches!(&result, Err(DbError::Server(_))), "{result:?}");
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// The server's time limit stopping a statement is not the user's cancel, wherever it strikes:
/// on the allowlist's question, on the setup of a bounded read (whose own limit is not in force
/// yet, so it is not said to be), or on a count without a limit. A cancel asked after the read
/// was stopped at its limit, while its `COMMIT` is still on its way, changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_time_limit_is_no_cancel_of_the_users() {
    let Some(url) = pg_url("a_server_time_limit_is_no_cancel_of_the_users") else { return };
    let pid = std::process::id();
    let table = format!("public.it_nocancel_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    let timed_out =
        |got: &Result<u64, DbError>| matches!(got, Err(DbError::Server(m)) if m.text.contains("statement timeout"));
    assert!(matches!(q.run(1, "SET statement_timeout = '300ms'").await, DbEvent::Done { .. }));
    // Answered once what the session sent before is done, as in the tests of a failed `COMMIT`.
    assert_eq!(q.count_within(2, &counted, None).await.0, Ok(40));
    let sleep = "SELECT pg_sleep(5)";
    // The question goes in a read-only transaction of its own, as the count does.
    let own = "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY";
    let question = format!("{own}; WITH RECURSIVE named");

    proxy.fault_start(&question, pg_proxy::Fault::Instead(format!("{own}; {sleep}; COMMIT")));
    let (got, _) = q.count_within(3, &counted, None).await;
    assert!(!proxy.fault_pending());
    assert!(timed_out(&got), "the count's question: {got:?}");
    proxy.fault_start("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY", pg_proxy::Fault::Head(sleep.into()));
    let (got, _) = q.estimate(4, &rows).await;
    assert!(!proxy.fault_pending());
    assert!(timed_out(&got), "the estimate's setup: {got:?}");

    // The session's limit stops the setup, past the limit the count asked for.
    proxy.fault_start("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY", pg_proxy::Fault::Head(sleep.into()));
    let (got, _) = q.count_within(5, &counted, Some(Duration::from_millis(100))).await;
    assert!(!proxy.fault_pending());
    assert!(timed_out(&got), "the setup: {got:?}");

    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let (got, _) = q.count_within(6, &counted, None).await;
    assert!(timed_out(&got), "a count without a limit: {got:?}");

    // Stopped at its limit; the cancel comes while the `COMMIT` is held back.
    proxy.fault("COMMIT", pg_proxy::Fault::Delay(Duration::from_millis(900)));
    q.session.send(DbCommand::Count { id: 7, sql: counted.clone(), limit: Some(Duration::from_millis(200)) });
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!proxy.fault_pending(), "the COMMIT is on its way");
    q.session.cancel();
    let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!(result, Err(DbError::TimedOut(Duration::from_millis(200))));
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// A bounded read is a query of its own, sent after the answer to the one that set its limits: on
/// a server before PostgreSQL 13 a statement in the same query keeps the timer begun under the
/// session's longer limit, so the limit asked for would not apply to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_read_is_a_query_of_its_own() {
    let Some(url) = pg_url("a_bounded_read_is_a_query_of_its_own") else { return };
    let pid = std::process::id();
    let table = format!("public.it_ownq_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    assert_eq!(q.count_within(1, &counted, Some(Duration::from_secs(30))).await.0, Ok(40));
    assert!(q.estimate(2, &rows).await.0.is_ok());
    let texts: Vec<String> = proxy
        .sent()
        .into_iter()
        .filter_map(|s| match s {
            pg_proxy::Sent::Query(t) => Some(t),
            pg_proxy::Sent::Parse(_) => None,
        })
        .collect();
    let setups: Vec<usize> = texts
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; SELECT s.name"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(setups.len(), 2, "{texts:?}");
    assert_eq!(texts[setups[0] + 1], counted, "{texts:?}");
    assert_eq!(texts[setups[0] + 2], "COMMIT", "{texts:?}");
    assert!(texts[setups[1] + 1].starts_with("EXPLAIN"), "{texts:?}");
    assert_eq!(texts[setups[1] + 2], "COMMIT", "{texts:?}");
}

/// A bounded read's own transaction never stays open: when its `COMMIT` and the `ROLLBACK` after
/// it both fail, the `ROLLBACK` goes out again and the session is idle after it; when that fails
/// too the session is lost, never kept in a transaction the user did not open. Neither is a
/// number.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_read_never_leaves_its_transaction_open() {
    let Some(url) = pg_url("a_bounded_read_never_leaves_its_transaction_open") else { return };
    let pid = std::process::id();
    let table = format!("public.it_ownend_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    let limit = Some(Duration::from_secs(30));
    let refused = || pg_proxy::Fault::Instead("SELECT 1/0".into());
    // Once for the count, once for the estimate: the session goes on, out of the transaction.
    proxy.fault("COMMIT", refused());
    proxy.fault("ROLLBACK", refused());
    let (got, _) = q.count_within(1, &counted, limit).await;
    assert!(!proxy.fault_pending(), "the COMMIT and the ROLLBACK met their faults");
    assert!(matches!(got, Err(DbError::Server(_))), "{got:?}");
    assert_eq!(q.first_value(2, "SELECT 'idle'").await.as_deref(), Some("idle"));
    // Answered once the `COMMIT` that ends that statement's transaction is done too.
    assert_eq!(q.count_within(20, &counted, None).await.0, Ok(40));
    proxy.fault("COMMIT", refused());
    proxy.fault("ROLLBACK", refused());
    let (got, _) = q.estimate(3, &rows).await;
    assert!(!proxy.fault_pending(), "the COMMIT and the ROLLBACK met their faults");
    assert!(matches!(got, Err(DbError::Server(_))), "{got:?}");
    assert_eq!(q.first_value(4, "SELECT 'idle'").await.as_deref(), Some("idle"));
    assert_eq!(q.count_within(40, &counted, None).await.0, Ok(40));
    // Neither `ROLLBACK` goes through: the session is lost.
    proxy.fault("COMMIT", refused());
    proxy.fault("ROLLBACK", refused());
    proxy.fault("ROLLBACK", refused());
    q.session.send(DbCommand::Count { id: 5, sql: counted.clone(), limit });
    let mut seen = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), q.rx.recv()).await {
        let lost = matches!(ev, DbEvent::Lost { .. });
        seen.push(ev);
        if lost {
            break;
        }
    }
    assert!(seen.iter().any(|e| matches!(e, DbEvent::Lost { .. })), "{seen:?}");
    assert!(!seen.iter().any(|e| matches!(e, DbEvent::Counted { result: Ok(_), .. })), "{seen:?}");
}

/// A count that cannot learn whether a transaction is open is refused, never run without the
/// limit it asked for: a count that ran here would wait for the lock held below with no limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_count_is_refused_when_the_transaction_state_is_unknown() {
    let Some(url) = pg_url("a_bounded_count_is_refused_when_the_transaction_state_is_unknown") else { return };
    let pid = std::process::id();
    let table = format!("public.it_unsure_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let question = "SELECT pg_catalog.now()";
    let refused = || pg_proxy::Fault::Instead("SELECT 1/0".into());
    proxy.fault_start(question, refused());
    assert!(matches!(q.run(1, "SELECT 1/0").await, DbEvent::Failed { .. }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while proxy.fault_pending() {
        assert!(Instant::now() < deadline, "the question after the failure never came");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    proxy.fault_start(question, refused());
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    let (got, _) = q.count_within(2, &counted, Some(Duration::from_secs(30))).await;
    assert!(!proxy.fault_pending(), "the count asked again");
    assert_eq!(got, Err(DbError::NotRepeatable(datarig_core::sql::risk::repeat::NotRepeatable::TxUnknown)));
    let ran = |s: &pg_proxy::Sent| matches!(s, pg_proxy::Sent::Query(t) if t.contains(&counted));
    assert!(!proxy.sent().iter().any(ran), "the count was not sent");
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// A count without a limit, or an export, that cannot learn whether a transaction is open is
/// refused, never sent: its own transaction's `COMMIT` would end a block of the user's, and
/// without one it would run at the session's default level.
#[tokio::test(flavor = "multi_thread")]
async fn an_exact_count_and_an_export_are_refused_when_the_transaction_state_is_unknown() {
    use datarig_core::driver::ExportGuard;
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let test = "an_exact_count_and_an_export_are_refused_when_the_transaction_state_is_unknown";
    let Some(url) = pg_url(test) else { return };
    let pid = std::process::id();
    let table = format!("public.it_xunsure_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let question = "SELECT pg_catalog.now()";
    let refused = || pg_proxy::Fault::Instead("SELECT 1/0".into());
    proxy.fault_start(question, refused());
    assert!(matches!(q.run(1, "SELECT 1/0").await, DbEvent::Failed { .. }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while proxy.fault_pending() {
        assert!(Instant::now() < deadline, "the question after the failure never came");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    proxy.fault_start(question, refused());
    let (got, _) = q.count_within(2, &counted, None).await;
    assert!(!proxy.fault_pending(), "the count asked again");
    assert_eq!(got, Err(DbError::NotRepeatable(NotRepeatable::TxUnknown)));
    proxy.fault_start(question, refused());
    let (sink, mut batches) = tokio::sync::mpsc::channel(4);
    q.session.send(DbCommand::Export { id: 3, sql: rows.clone(), guard: ExportGuard::Repeatable, sink, batch: 100 });
    let DbEvent::Exported { result, .. } = q.wait(|e| matches!(e, DbEvent::Exported { .. }), 10).await else {
        unreachable!()
    };
    assert!(!proxy.fault_pending(), "the export asked again");
    assert_eq!(result.map(|r| r.rows), Err(DbError::NotRepeatable(NotRepeatable::TxUnknown)));
    assert!(batches.recv().await.is_none(), "nothing read");
    let ran = |s: &pg_proxy::Sent| matches!(s, pg_proxy::Sent::Query(t) if t.contains(&rows) || t.contains("BEGIN ISOLATION"));
    assert!(!proxy.sent().iter().any(ran), "neither was sent: {:?}", proxy.sent());
    // Once the session can tell again, both run.
    assert_eq!(q.count_within(4, &counted, None).await.0, Ok(40));
}

/// A count without a limit that fails leaves its own transaction open and aborted (its `COMMIT`
/// does not run): it is rolled back for sure. A rollback that fails once (as one a late cancel
/// stops) is sent again, and the session runs on outside any transaction; one that fails again
/// leaves the session's state not known, so its connection is closed (`Lost`) rather than used.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_exact_count_ends_its_transaction_or_the_session() {
    let Some(url) = pg_url("a_failed_exact_count_ends_its_transaction_or_the_session") else { return };
    let pid = std::process::id();
    let table = format!("public.it_xclean_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    let own = format!("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; {counted}; COMMIT");
    let failing =
        || pg_proxy::Fault::Instead("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; SELECT 1/0; COMMIT".into());
    let rollback_fails = || pg_proxy::Fault::Instead("SELECT 1/0".into());
    let zero =
        |got: &Result<u64, DbError>| matches!(got, Err(DbError::Server(m)) if m.text.contains("division by zero"));

    // The rollback fails once: sent again, and the session is out of the transaction.
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    proxy.fault(&own, failing());
    proxy.fault("ROLLBACK", rollback_fails());
    let (got, _) = q.count_within(1, &counted, None).await;
    assert!(!proxy.fault_pending());
    assert!(zero(&got), "{got:?}");
    let level = "SELECT current_setting('transaction_isolation')";
    assert!(matches!(q.run(2, level).await, DbEvent::Page { .. }), "no aborted transaction is left");
    assert_eq!(q.count_within(3, &counted, None).await.0, Ok(40));

    // It fails twice: the connection is closed, never used in a state not known.
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    proxy.fault(&own, failing());
    proxy.fault("ROLLBACK", rollback_fails());
    proxy.fault("ROLLBACK", rollback_fails());
    q.session.send(DbCommand::Count { id: 1, sql: counted.clone(), limit: None });
    let mut seen = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), q.rx.recv()).await {
        let lost = matches!(ev, DbEvent::Lost { .. });
        seen.push(ev);
        if lost {
            break;
        }
    }
    assert!(!proxy.fault_pending());
    assert!(seen.iter().any(|e| matches!(e, DbEvent::Lost { .. })), "{seen:?}");
    assert!(!seen.iter().any(|e| matches!(e, DbEvent::Counted { result: Ok(_), .. })), "{seen:?}");
}

/// Under `SERIALIZABLE DEFERRABLE` by default on a read-only session, a transaction at the
/// default level waits for a safe snapshot while another session's serializable transaction
/// that wrote is open. A count without a limit, its allowlist question included, sets its own
/// level, so it is answered at once all the same.
#[tokio::test(flavor = "multi_thread")]
async fn an_exact_count_does_not_wait_for_a_safe_snapshot() {
    let Some(url) = pg_url("an_exact_count_does_not_wait_for_a_safe_snapshot") else { return };
    let pid = std::process::id();
    let (table, other) = (format!("public.it_xdefer_{pid}"), format!("public.it_xdeferw_{pid}"));
    let (_guard, _other) = (TableGuard(url.clone(), table.clone()), TableGuard(url.clone(), other.clone()));
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 100) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    assert!(matches!(b.run(2, &format!("CREATE TABLE {other} (id int)")).await, DbEvent::Done { .. }));
    let mut q = Conn::open_with(&serializable_url(&url, true), SessionRole::Query, true).await;
    let mut writer = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(writer.run(1, "BEGIN ISOLATION LEVEL SERIALIZABLE").await, DbEvent::Done { .. }));
    assert!(matches!(writer.run(2, &format!("INSERT INTO {other} VALUES (1)")).await, DbEvent::Done { .. }));
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    q.session.send(DbCommand::Count { id: 1, sql: counted, limit: None });
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match q.rx.recv().await {
                Some(DbEvent::Counted { result, .. }) => return result,
                Some(_) => {}
                None => panic!("event channel closed"),
            }
        }
    })
    .await;
    assert!(matches!(writer.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
    assert_eq!(answer.expect("answered at once"), Ok(90));
}

/// What stopped a bounded read is told by what the server said, not by when the answer arrived:
/// a time limit whose answer is held back while the user cancels is still the time limit, and
/// another session's cancel whose answer arrives after the limit passed is the server's words.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_answer_does_not_change_what_stopped_a_bounded_read() {
    let Some(url) = pg_url("a_late_answer_does_not_change_what_stopped_a_bounded_read") else { return };
    let pid = std::process::id();
    let table = format!("public.it_lateans_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let backend = q.first_value(1, "SELECT pg_backend_pid()").await.unwrap();
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    async fn answer_held(proxy: &pg_proxy::Proxy) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !proxy.answer_held() {
            assert!(Instant::now() < deadline, "the server never answered the read");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    // Stopped at its limit, its answer held from when the read went out; the user cancels once
    // the server has answered.
    let limit = Duration::from_millis(300);
    proxy.fault(&counted, pg_proxy::Fault::Hold);
    q.session.send(DbCommand::Count { id: 2, sql: counted.clone(), limit: Some(limit) });
    answer_held(&proxy).await;
    q.session.cancel();
    tokio::time::sleep(Duration::from_millis(200)).await;
    proxy.hold_answers(false);
    let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 10).await else {
        unreachable!()
    };
    assert_eq!(result, Err(DbError::TimedOut(limit)));

    // Another session's cancel of a read waiting for the lock; its answer arrives after the limit
    // passed. The limit stays shorter than the wait for the lock, so only a cancel answered
    // within it shows anything: a try the server answered later may have been stopped by the
    // limit, and is made again.
    let limit = Duration::from_millis(1500);
    let mut side = Conn::open(&url, SessionRole::Query).await;
    let waiting = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {backend} AND wait_event_type = 'Lock'");
    let (mut tries, mut n) = (3..23, 100);
    let result = loop {
        let id = tries.next().expect("no cancel was answered within the limit");
        let asked = Instant::now();
        proxy.fault(&counted, pg_proxy::Fault::Hold);
        q.session.send(DbCommand::Count { id, sql: counted.clone(), limit: Some(limit) });
        while !proxy.answer_held() && side.first_value(n, &waiting).await.as_deref() != Some("1") {
            n += 1;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        n += 1;
        assert!(matches!(side.run(n, &format!("SELECT pg_cancel_backend({backend})")).await, DbEvent::Page { .. }));
        answer_held(&proxy).await;
        let in_time = asked.elapsed() < limit;
        tokio::time::sleep(limit).await;
        proxy.hold_answers(false);
        let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 10).await else {
            unreachable!()
        };
        if in_time {
            break result;
        }
    };
    assert!(matches!(&result, Err(DbError::Server(m)) if m.text.contains("user request")), "{result:?}");
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// The proxy rewords a message whole, however the server's answer is cut on its way.
#[tokio::test(flavor = "multi_thread")]
async fn the_proxy_rewords_a_message_cut_across_reads() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = pg_proxy::Proxy::start(&server.local_addr().unwrap().to_string()).await;
    proxy.reword("canceling", "zz_words_");
    let mut client = tokio::net::TcpStream::connect(&proxy.addr).await.unwrap();
    client.write_all(&[&9i32.to_be_bytes()[..], &196608i32.to_be_bytes(), &[0]].concat()).await.unwrap();
    let (mut upstream, _) = server.accept().await.unwrap();
    upstream.set_nodelay(true).unwrap();
    upstream.read_exact(&mut [0; 9]).await.unwrap();
    let body = b"Mcanceling statement\0\0";
    let message = [&[b'E'][..], &(body.len() as i32 + 4).to_be_bytes(), body].concat();
    let cut = message.windows(9).position(|w| w == b"canceling").unwrap() + 4;
    upstream.write_all(&message[..cut]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    upstream.write_all(&message[cut..]).await.unwrap();
    let mut got = vec![0; message.len()];
    client.read_exact(&mut got).await.unwrap();
    assert_eq!(got, [&message[..6], b"zz_words_", &message[15..]].concat());
}

/// A server that answers in another language says nothing the app can read: however the user
/// asked to cancel, what stopped the statement is told in the server's own words, never called a
/// cancel. Whether the time limit fired or the cancel did, bounded or not, in the user's block too.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_said_in_another_language_is_the_servers_words() {
    let Some(url) = pg_url("a_stop_said_in_another_language_is_the_servers_words") else { return };
    let pid = std::process::id();
    let table = format!("public.it_translated_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let words = "zz other words";
    for english in ["canceling statement due to statement timeout", "canceling statement due to user request"] {
        proxy.reword(english, &format!("{words:_<width$}", width = english.len()));
    }
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let rows = format!("SELECT * FROM {table} WHERE (id > 10)");
    let counted = count_of(&rows);
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    async fn sent(proxy: &pg_proxy::Proxy, start: &str, times: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let seen = |s: &&pg_proxy::Sent| matches!(s, pg_proxy::Sent::Query(t) if t.starts_with(start));
        while proxy.sent().iter().filter(seen).count() < times {
            assert!(Instant::now() < deadline, "the read never went out");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    async fn answer(q: &mut Conn) -> Result<u64, DbError> {
        let done = |e: &DbEvent| matches!(e, DbEvent::Counted { .. } | DbEvent::Estimated { .. });
        match q.wait(done, 10).await {
            DbEvent::Counted { result, .. } | DbEvent::Estimated { result, .. } => result,
            other => panic!("{other:?}"),
        }
    }
    let in_its_words = |got: &Result<u64, DbError>| matches!(got, Err(DbError::Server(m)) if m.text.contains(words));
    let hold_then_cancel = async |q: &mut Conn, wait: Duration| {
        proxy.hold_answers(true);
        tokio::time::sleep(wait).await;
        q.session.cancel();
        tokio::time::sleep(Duration::from_millis(200)).await;
        proxy.hold_answers(false);
    };

    // A bounded count at its limit, the answer held while the user cancels.
    let limit = Duration::from_millis(300);
    q.session.send(DbCommand::Count { id: 2, sql: counted.clone(), limit: Some(limit) });
    sent(&proxy, &counted, 1).await;
    hold_then_cancel(&mut q, Duration::from_millis(600)).await;
    let got = answer(&mut q).await;
    assert!(in_its_words(&got), "at the limit: {got:?}");

    // The user's own cancel of a bounded count, and of an estimate waiting for its lock.
    q.session.send(DbCommand::Count { id: 3, sql: counted.clone(), limit: Some(Duration::from_secs(30)) });
    sent(&proxy, &counted, 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    q.session.cancel();
    let got = answer(&mut q).await;
    assert!(in_its_words(&got), "a cancel: {got:?}");
    q.session.send(DbCommand::Estimate { id: 4, sql: rows.clone() });
    sent(&proxy, "BEGIN", 3).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    q.session.cancel();
    let got = answer(&mut q).await;
    assert!(in_its_words(&got), "an estimate: {got:?}");

    // Without a limit of the app's: the session's own fires, the answer held.
    assert!(matches!(q.run(5, "SET statement_timeout = 300").await, DbEvent::Done { .. }));
    q.session.send(DbCommand::Count { id: 6, sql: counted.clone(), limit: None });
    sent(&proxy, &format!("BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; {counted}; COMMIT"), 1).await;
    hold_then_cancel(&mut q, Duration::from_millis(600)).await;
    let got = answer(&mut q).await;
    assert!(in_its_words(&got), "unbounded: {got:?}");

    // In the user's block, under its savepoint.
    assert!(matches!(q.run(7, "BEGIN").await, DbEvent::Done { .. }));
    q.session.send(DbCommand::Count { id: 8, sql: counted.clone(), limit: Some(limit) });
    sent(&proxy, &counted, 3).await;
    hold_then_cancel(&mut q, Duration::from_millis(600)).await;
    let got = answer(&mut q).await;
    assert!(in_its_words(&got), "in a block: {got:?}");
    assert!(matches!(q.run(9, "ROLLBACK").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// A count without a limit that failed before the user cancelled is not called cancelled by a
/// cancel that came during its cleanup.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_a_counts_cleanup_changes_nothing() {
    let Some(url) = pg_url("a_cancel_during_a_counts_cleanup_changes_nothing") else { return };
    let pid = std::process::id();
    let table = format!("public.it_cleanup_{pid}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id FROM generate_series(1, 50) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open_with(&proxy.url(&url), SessionRole::Query, true).await;
    let backend = q.first_value(1, "SELECT pg_backend_pid()").await.unwrap();
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let counted = count_of(&format!("SELECT * FROM {table} WHERE (id > 10)"));
    proxy.fault("ROLLBACK", pg_proxy::Fault::Delay(Duration::from_millis(800)));
    q.session.send(DbCommand::Count { id: 3, sql: counted, limit: None });
    let mut side = Conn::open(&url, SessionRole::Query).await;
    let waiting = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {backend} AND wait_event_type = 'Lock'");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut n = 100;
    while side.first_value(n, &waiting).await.as_deref() != Some("1") {
        assert!(Instant::now() < deadline, "the count never waited for the lock");
        n += 1;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(matches!(side.run(1, &format!("SELECT pg_cancel_backend({backend})")).await, DbEvent::Page { .. }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while proxy.fault_pending() {
        assert!(Instant::now() < deadline, "the ROLLBACK never went out");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    q.session.cancel();
    let DbEvent::Counted { result, .. } = q.wait(|e| matches!(e, DbEvent::Counted { .. }), 10).await else {
        unreachable!()
    };
    assert!(matches!(&result, Err(DbError::Server(m)) if m.text.contains("user request")), "{result:?}");
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// What an estimate asks about stays what it planned: the relation is locked in the transaction
/// that asks and plans, so swapping it for a view whose function planning would run waits behind
/// the estimate instead of slipping in between.
#[tokio::test(flavor = "multi_thread")]
async fn an_estimate_plans_the_relation_it_asked_about() {
    let Some(url) = pg_url("an_estimate_plans_the_relation_it_asked_about") else { return };
    let pid = std::process::id();
    let schema = format!("zz_swap_{pid}");
    let _schema = SchemaGuard::new(&url, &schema);
    let mut b = Conn::open(&url, SessionRole::Query).await;
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.t AS SELECT g AS id FROM generate_series(1, 50) g"),
        format!(
            "CREATE FUNCTION {schema}.boom() RETURNS int IMMUTABLE LANGUAGE plpgsql AS \
             $$BEGIN RAISE EXCEPTION 'zz_ boom ran'; END$$"
        ),
    ] {
        assert!(matches!(b.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    // Held between the question's answer and the planning.
    proxy.fault_start("EXPLAIN", pg_proxy::Fault::Delay(Duration::from_millis(1200)));
    q.session.send(DbCommand::Estimate { id: 1, sql: format!("SELECT * FROM {schema}.t WHERE (id > 10)") });
    let deadline = Instant::now() + Duration::from_secs(5);
    while proxy.fault_pending() {
        assert!(Instant::now() < deadline, "the EXPLAIN never went out");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, "SET LOCAL lock_timeout = '300ms'").await, DbEvent::Done { .. }));
    let swapped = b.run(4, &format!("ALTER TABLE {schema}.t RENAME TO old")).await;
    if matches!(swapped, DbEvent::Done { .. }) {
        let view = format!("CREATE VIEW {schema}.t AS SELECT * FROM {schema}.old WHERE {schema}.boom() > 0");
        assert!(matches!(b.run(5, &view).await, DbEvent::Done { .. }));
        assert!(matches!(b.run(6, "COMMIT").await, DbEvent::Done { .. }));
    } else {
        assert!(matches!(b.run(5, "ROLLBACK").await, DbEvent::Done { .. }));
    }
    let DbEvent::Estimated { result, .. } = q.wait(|e| matches!(e, DbEvent::Estimated { .. }), 10).await else {
        unreachable!()
    };
    assert!(result.is_ok(), "{result:?}");
    assert!(matches!(swapped, DbEvent::Failed { .. }), "the rename waited behind the estimate: {swapped:?}");
}

/// A relation the server cannot lock gets no estimate, and says which.
#[tokio::test(flavor = "multi_thread")]
async fn an_estimate_of_what_cannot_be_locked_is_refused() {
    let Some(url) = pg_url("an_estimate_of_what_cannot_be_locked_is_refused") else { return };
    let pid = std::process::id();
    let schema = format!("zz_nolock_{pid}");
    let _schema = SchemaGuard::new(&url, &schema);
    let mut q = Conn::open(&url, SessionRole::Query).await;
    for sql in [format!("CREATE SCHEMA {schema}"), format!("CREATE MATERIALIZED VIEW {schema}.m AS SELECT 1 AS id")] {
        assert!(matches!(q.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let rows = format!("SELECT * FROM {schema}.m WHERE (id > 0)");
    let (got, _) = q.estimate(2, &rows).await;
    let not_a_table = datarig_core::sql::risk::repeat::NotRepeatable::NotATable(format!("{schema}.m"));
    assert_eq!(got, Err(DbError::NotRepeatable(not_a_table)));
    // The session goes on.
    assert_eq!(q.count_within(3, &count_of(&rows), Some(Duration::from_secs(30))).await.0, Ok(1));
}

/// Planning compares values of a column's type by itself: on a server before 14 a range of the
/// user's over a built-in subtype takes no function of the user's on its own type, yet its
/// selectivity runs the comparison of its subtype's operator class. Only columns of types the
/// server ships, compared with its own code, are planned; the function never runs. In a database
/// of its own ([`own_database`]): it adds a default operator class and a cast for built-in types.
#[tokio::test(flavor = "multi_thread")]
async fn an_estimate_takes_only_columns_of_types_planning_is_known_to_handle() {
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let Some(url) = pg_url("an_estimate_takes_only_columns_of_types_planning_is_known_to_handle") else { return };
    let (_database, url) = own_database(&url, "plantype");
    let schema = format!("zz_plantype_{}", std::process::id());
    let _schema = SchemaGuard::new(&url, &schema);
    let s = &schema;
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let raising = "IMMUTABLE LANGUAGE plpgsql AS $$BEGIN RAISE EXCEPTION 'zz_ planning ran the function'; END$$";
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE FUNCTION {s}.cmp(int4, int4) RETURNS int {raising}"),
        format!(
            "CREATE OPERATOR CLASS {s}.cls FOR TYPE int4 USING btree AS OPERATOR 1 <, OPERATOR 2 <=, OPERATOR 3 =, \
             OPERATOR 4 >=, OPERATOR 5 >, FUNCTION 1 {s}.cmp(int4, int4)"
        ),
        format!("CREATE TYPE {s}.span AS RANGE (subtype = int4, subtype_opclass = {s}.cls)"),
        format!("CREATE TABLE {s}.spans (id int, v {s}.span)"),
        format!("CREATE DOMAIN {s}.positive AS int"),
        format!("CREATE TABLE {s}.domained (id int, v {s}.positive)"),
        format!("CREATE TABLE {s}.domains (id int, v {s}.positive[])"),
        format!("CREATE TYPE {s}.mood AS ENUM ('calm')"),
        format!("CREATE TABLE {s}.moods (id int, v {s}.mood)"),
        format!("CREATE TYPE {s}.pair AS (a int, b int)"),
        format!("CREATE TABLE {s}.pairs (id int, v {s}.pair)"),
        format!("CREATE TABLE {s}.jsons (id int, v json)"),
        format!(
            "CREATE TABLE {s}.fine (id int, a text, b numeric(10, 2), c int4range, d int[], e jsonb, f timestamptz, \
             g uuid, h varchar(5), i bool)"
        ),
        format!("CREATE FUNCTION {s}.jcmp(json, json) RETURNS int {raising}"),
        format!("CREATE FUNCTION {s}.tojson(int4) RETURNS json {raising}"),
    ] {
        assert!(matches!(b.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let mut q = Conn::open(&url, SessionRole::Query).await;
    let rows = |t: &str| format!("SELECT * FROM {s}.{t} WHERE (id IS NOT NULL)");

    // The range, by the operator that makes planning compare. From 14 on the server's generated
    // multirange takes it, which the question about column types refuses first.
    let (got, _) = q.estimate(1, &format!("SELECT * FROM {s}.spans WHERE (v @> 5)")).await;
    let named = format!("{s}.span");
    assert!(
        got == Err(DbError::NotRepeatable(NotRepeatable::PlannerType(named.clone())))
            || got == Err(DbError::NotRepeatable(NotRepeatable::UserColumnType(named))),
        "{got:?}"
    );
    let mut id = 2;
    for (table, named) in [
        ("domained", format!("{s}.positive")),
        ("domains", format!("{s}.positive[]")),
        ("moods", format!("{s}.mood")),
        ("pairs", format!("{s}.pair")),
    ] {
        let (got, _) = q.estimate(id, &rows(table)).await;
        assert_eq!(got, Err(DbError::NotRepeatable(NotRepeatable::PlannerType(named))), "{table}");
        id += 1;
    }
    for table in ["fine", "jsons"] {
        let (got, _) = q.estimate(id, &rows(table)).await;
        assert!(got.is_ok(), "{table}: {got:?}");
        id += 1;
    }

    // A built-in type that has no comparison may be given one, which an array's comparison finds.
    let class =
        format!("CREATE OPERATOR CLASS {s}.jcls DEFAULT FOR TYPE json USING btree AS FUNCTION 1 {s}.jcmp(json, json)");
    assert!(matches!(b.run(2, &class).await, DbEvent::Done { .. }));
    let (got, _) = q.estimate(id, &rows("jsons")).await;
    assert_eq!(got, Err(DbError::NotRepeatable(NotRepeatable::PlannerType("json".into()))));
    id += 1;
    assert!(q.estimate(id, &rows("fine")).await.0.is_ok(), "other types go on");
    id += 1;
    assert!(matches!(b.run(3, &format!("DROP OPERATOR FAMILY {s}.jcls USING btree")).await, DbEvent::Done { .. }));

    // A cast between built-in types is applied by the server on its own.
    let cast = format!("CREATE CAST (int4 AS json) WITH FUNCTION {s}.tojson(int4)");
    assert!(matches!(b.run(4, &cast).await, DbEvent::Done { .. }));
    let (got, _) = q.estimate(id, &rows("fine")).await;
    let dropped = b.run(5, "DROP CAST (int4 AS json)").await;
    assert!(matches!(dropped, DbEvent::Done { .. }), "{dropped:?}");
    assert_eq!(got, Err(DbError::NotRepeatable(NotRepeatable::PlannerCode(format!("{s}.fine")))));
}

/// A refusal names its relation without running a cast of the user's: the server ships none from
/// `regclass` to `text`, so one may be added, and a `::text` would run it. In a database of its
/// own, as it would otherwise reach every session of the server.
#[tokio::test(flavor = "multi_thread")]
async fn naming_a_refused_relation_runs_no_cast_of_the_users() {
    use datarig_core::driver::SessionContext;
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let Some(url) = pg_url("naming_a_refused_relation_runs_no_cast_of_the_users") else { return };
    let db = format!("zz_castdb_{}", std::process::id());
    let _db_guard = DatabaseGuard { url: url.clone(), name: db.clone() };
    pg_clean::run_fresh(&url, &format!("CREATE DATABASE {db}")).unwrap();
    let context = || SessionContext { database: Some(db.clone()), schema: Some("public".to_string()) };
    let mut b = Conn::open_in(&url, SessionRole::Query, false, context()).await;
    for sql in [
        "CREATE TABLE plain (id int)",
        "CREATE SCHEMA zz_s",
        "CREATE TABLE zz_s.\"Odd t\" (id int)",
        "CREATE TABLE secured (id int)",
        "ALTER TABLE secured ENABLE ROW LEVEL SECURITY",
        "CREATE VIEW shown AS SELECT id FROM plain",
        "CREATE FUNCTION zz_name(regclass) RETURNS text IMMUTABLE LANGUAGE plpgsql AS \
         $$BEGIN RAISE EXCEPTION 'zz_ the refusal ran the cast'; END$$",
        "CREATE CAST (regclass AS text) WITH FUNCTION zz_name(regclass)",
    ] {
        assert!(matches!(b.run(1, sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let mut q = Conn::open_in(&url, SessionRole::Query, false, context()).await;
    let refused = |why| Err(DbError::NotRepeatable(why));
    let rows = |t: &str| format!("SELECT * FROM {t} WHERE (id IS NOT NULL)");
    let limit = Some(Duration::from_secs(30));

    // The cast itself is what planning is refused for, on a table with nothing else to it.
    assert_eq!(q.estimate(1, &rows("plain")).await.0, refused(NotRepeatable::PlannerCode("plain".into())));
    let odd = "zz_s.\"Odd t\"";
    assert_eq!(q.estimate(2, &rows(odd)).await.0, refused(NotRepeatable::PlannerCode(odd.into())));

    // The allowlist's question names what it refuses the same way, for a count and an estimate.
    let secured = NotRepeatable::RowSecurity("secured".into());
    assert_eq!(q.count_within(3, &count_of(&rows("secured")), limit).await.0, refused(secured.clone()));
    assert_eq!(q.estimate(4, &rows("secured")).await.0, refused(secured));
    let shown = NotRepeatable::NotATable("shown".into());
    assert_eq!(q.count_within(5, &count_of(&rows("shown")), limit).await.0, refused(shown.clone()));
    assert_eq!(q.estimate(6, &rows("shown")).await.0, refused(shown));
}

/// The types a planner's estimate takes are what their numbers say on the server (the multiranges
/// are there from 14 on).
#[tokio::test(flavor = "multi_thread")]
async fn the_types_planning_takes_are_the_servers_own() {
    use datarig_core::sql::risk::repeat::PLANNER_TYPES;
    let Some(url) = pg_url("the_types_planning_takes_are_the_servers_own") else { return };
    let mut q = Conn::open(&url, SessionRole::Query).await;
    for (i, (oid, name)) in PLANNER_TYPES.iter().enumerate() {
        let ask = format!("SELECT typname::text FROM pg_type WHERE oid = {oid} AND typtype IN ('b', 'r', 'm')");
        match q.first_value(i as u64 + 1, &ask).await {
            None => assert!(name.ends_with("multirange"), "{name}"),
            got => assert_eq!(got.as_deref(), Some(*name)),
        }
    }
}

/// Planning a table can run a function its text never names: an index's predicate or expression,
/// a `CHECK` constraint, a statistics expression, a partition key and a generated column are
/// folded by the planner. Each is refused on a fresh session and its function never runs (it
/// would raise); what uses built-ins only is planned.
#[tokio::test(flavor = "multi_thread")]
async fn an_estimate_refuses_a_table_whose_planning_could_run_a_function() {
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let Some(url) = pg_url("an_estimate_refuses_a_table_whose_planning_could_run_a_function") else { return };
    let schema = format!("zz_planfn_{}", std::process::id());
    let _schema = SchemaGuard::new(&url, &schema);
    let s = &schema;
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let function = |body: &str| {
        format!("CREATE OR REPLACE FUNCTION {s}.f() RETURNS int IMMUTABLE LANGUAGE plpgsql AS $$BEGIN {body} END$$")
    };
    for sql in [
        format!("CREATE SCHEMA {s}"),
        function("RETURN 0;"),
        format!("CREATE TABLE {s}.partial (id int)"),
        format!("CREATE INDEX ON {s}.partial (id) WHERE id > {s}.f()"),
        format!("CREATE TABLE {s}.expression (id int)"),
        format!("CREATE INDEX ON {s}.expression ((id + {s}.f()))"),
        format!("CREATE TABLE {s}.checked (id int CHECK (id > {s}.f()))"),
        format!("CREATE TABLE {s}.stats (id int, n int)"),
        format!("CREATE STATISTICS {s}.st ON (id + {s}.f()), n FROM {s}.stats"),
        format!("CREATE TABLE {s}.parted (id int) PARTITION BY RANGE ((id + {s}.f()))"),
        format!("CREATE TABLE {s}.parted_a PARTITION OF {s}.parted FOR VALUES FROM (0) TO (10)"),
        format!("CREATE TABLE {s}.generated (id int, g int GENERATED ALWAYS AS (id + {s}.f()) STORED)"),
        format!("CREATE TABLE {s}.ruled (id int)"),
        format!("CREATE RULE r AS ON INSERT TO {s}.ruled DO ALSO NOTHING"),
        format!("CREATE TABLE {s}.fine (id int CHECK (id > 0), g int GENERATED ALWAYS AS (id + 1) STORED)"),
        format!("CREATE INDEX ON {s}.fine (id) WHERE id > 5"),
        format!("CREATE INDEX ON {s}.fine (abs(id))"),
        format!("CREATE TABLE {s}.defaulted (id int DEFAULT {s}.f())"),
        function("RAISE EXCEPTION 'zz_ planner ran the function';"),
    ] {
        assert!(matches!(b.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let mut q = Conn::open(&url, SessionRole::Query).await;
    let rows = |t: &str| format!("SELECT * FROM {s}.{t} WHERE (id IS NOT NULL)");
    let mut id = 1;
    for (read, named) in [
        ("partial", "partial"),
        ("expression", "expression"),
        ("checked", "checked"),
        ("stats", "stats"),
        ("parted", "parted"),
        // A partition's own bounds come from the key of the table above it.
        ("parted_a", "parted"),
        ("generated", "generated"),
        ("ruled", "ruled"),
    ] {
        let (got, _) = q.estimate(id, &rows(read)).await;
        let want = NotRepeatable::PlannerCode(format!("{s}.{named}"));
        assert_eq!(got, Err(DbError::NotRepeatable(want)), "{read}");
        id += 1;
    }
    for read in ["fine", "defaulted"] {
        let (got, _) = q.estimate(id, &rows(read)).await;
        assert!(got.is_ok(), "{read}: {got:?}");
        id += 1;
    }
}

// ── a count of a column's values ──────────────────────────────────────────

/// The app's group count of `column` (of type `type_name`, kind `kind`) of `schema.table`, under
/// filter text `other`, as `query::group_count` writes it.
fn group_sql(
    schema: &str,
    table: &str,
    column: &str,
    (type_name, kind): (&str, datarig_core::driver::ValueKind),
    other: Option<&str>,
) -> String {
    use datarig_core::query::{ColumnFacts, ColumnKind, GroupCount, TableName, Target, group_count};
    use datarig_core::sql::dialect::{Dialect, Language};
    let t = TableName { database: None, schema: schema.into(), name: table.into() };
    let target = Target::new(Dialect::Postgres, vec![ColumnFacts::new(column, ColumnKind::Other)]);
    let meta = datarig_core::driver::ColumnMeta::new(column.into(), type_name.into(), kind, None);
    let classifier = datarig_core::sql::risk::Classifier::new(Language::Sql(Dialect::Postgres));
    let g = GroupCount {
        table: &t,
        target: &target,
        column: &meta,
        enum_known: false,
        other,
        classifier: &classifier,
        read_only: false,
    };
    group_count(&g).expect("a group count")
}

impl Conn {
    /// Send `GroupCount` with `limit`: its answer, whether it counted in a snapshot, and how long
    /// it took.
    async fn group_within(
        &mut self,
        id: u64,
        sql: &str,
        limit: Option<Duration>,
    ) -> (Result<datarig_core::driver::GroupCounts, DbError>, bool, Duration) {
        let t0 = Instant::now();
        self.session.send(DbCommand::GroupCount { id, sql: sql.to_string(), limit });
        let DbEvent::GroupCounted { id: got, result, snapshot } =
            self.wait(|e| matches!(e, DbEvent::GroupCounted { .. }), 30).await
        else {
            unreachable!()
        };
        assert_eq!(got, id);
        (result, snapshot, t0.elapsed())
    }
}

/// The values and their rows of a group count, as pairs.
fn pairs(g: &datarig_core::driver::GroupCounts) -> Vec<(Option<String>, u64)> {
    g.values.iter().map(|v| (v.value.clone(), v.rows)).collect()
}

/// A count of a column's values in a read-only transaction of its own (with a time limit or
/// without) sets its isolation level: under a `SERIALIZABLE` default, while another session's
/// serializable transaction that wrote is open, it takes no predicate lock (`SIReadLock`).
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_takes_no_predicate_lock_under_a_serializable_default() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("a_group_count_takes_no_predicate_lock_under_a_serializable_default") else { return };
    let pid = std::process::id();
    let name = format!("it_gsiread_{pid}");
    let (table, other) = (format!("public.{name}"), format!("public.it_gsireadw_{pid}"));
    let (_guard, _other) = (TableGuard(url.clone(), table.clone()), TableGuard(url.clone(), other.clone()));
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id, (g % 3)::text AS k FROM generate_series(1, 300) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    assert!(matches!(b.run(2, &format!("CREATE TABLE {other} (id int)")).await, DbEvent::Done { .. }));
    let mut q = Conn::open(&serializable_url(&url, false), SessionRole::Query).await;
    let backend = q.first_value(1, "SELECT pg_backend_pid()::text").await.unwrap();
    let mut writer = Conn::open(&url, SessionRole::Query).await;
    assert!(matches!(writer.run(1, "BEGIN ISOLATION LEVEL SERIALIZABLE").await, DbEvent::Done { .. }));
    assert!(matches!(writer.run(2, &format!("INSERT INTO {other} VALUES (1)")).await, DbEvent::Done { .. }));
    let sql = group_sql("public", &name, "k", ("text", ValueKind::Text), Some("id > 100"));
    let locks = format!("SELECT count(*)::text FROM pg_locks WHERE pid = {backend} AND mode = 'SIReadLock'");
    for (id, limit) in [(2, Some(Duration::from_secs(30))), (3, None)] {
        let (got, _, _) = q.group_within(id, &sql, limit).await;
        assert_eq!(got.expect("counted").values.len(), 3);
        assert_eq!(b.first_value(id, &locks).await.as_deref(), Some("0"), "limit {limit:?}");
    }
    assert!(matches!(writer.run(3, "ROLLBACK").await, DbEvent::Done { .. }));
}

/// A group count with a time limit runs as a bounded count does: in a read-only transaction of
/// its own whose limits end with it (the session's settings as before), stopped at its limit
/// (`TimedOut`) or after 2 s behind another session's `ACCESS EXCLUSIVE` lock (`LockTimeout`),
/// cancelled by the user (`Cancelled`), never a list; inside the user's block without a limit of
/// its own, in the block's snapshot, the block's isolation and settings untouched.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_is_bounded_and_told_apart_when_stopped_cancelled_or_locked() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("a_group_count_is_bounded_and_told_apart_when_stopped_cancelled_or_locked") else { return };
    let pid = std::process::id();
    let name = format!("it_group_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let tag = format!("group{pid}");
    let (mut q, mut b) = tagged(&url, &tag).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id, (g % 3)::text AS k FROM generate_series(1, 2000) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let sql = group_sql("public", &name, "k", ("text", ValueKind::Text), Some("id > 100"));
    let limit = Some(Duration::from_secs(30));
    let settings = "SELECT current_setting('statement_timeout') || ' ' || current_setting('lock_timeout') || ' ' \
                    || current_setting('idle_in_transaction_session_timeout') || ' ' || current_setting('transaction_isolation')";
    let before = q.first_value(1, settings).await;
    let (got, snapshot, _) = q.group_within(2, &sql, limit).await;
    let got = got.expect("counted");
    let mut want = vec![(Some("0".to_string()), 633), (Some("1".to_string()), 633), (Some("2".to_string()), 634)];
    let mut seen = pairs(&got);
    seen.sort();
    want.sort();
    assert_eq!(seen, want);
    assert!(!got.more && !snapshot);
    assert_eq!(q.first_value(3, settings).await, before, "nothing stays on the session");
    assert!(matches!(q.run(4, "SELECT 1").await, DbEvent::Page { .. }), "the session goes on");
    // Held by another session.
    assert!(matches!(b.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(b.run(3, &format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await, DbEvent::Done { .. }));
    let (got, _, took) = q.group_within(5, &sql, Some(Duration::from_secs(1))).await;
    assert_eq!(got, Err(DbError::TimedOut(Duration::from_secs(1))), "{took:?}");
    assert!(took < Duration::from_millis(1900), "stopped at the limit, before the lock wait's: {took:?}");
    let (got, _, took) = q.group_within(6, &sql, limit).await;
    assert!(matches!(got, Err(DbError::LockTimeout(_))), "{got:?}");
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(10), "{took:?}");
    assert_eq!(q.first_value(7, settings).await, before);
    // The user's cancel while it waits.
    q.session.send(DbCommand::GroupCount { id: 8, sql: sql.clone(), limit });
    tokio::time::sleep(Duration::from_millis(300)).await;
    q.session.cancel();
    let DbEvent::GroupCounted { result, .. } = q.wait(|e| matches!(e, DbEvent::GroupCounted { .. }), 20).await else {
        unreachable!()
    };
    assert_eq!(result, Err(DbError::Cancelled));
    assert_eq!(q.first_value(9, settings).await, before);
    assert!(matches!(b.run(4, "ROLLBACK").await, DbEvent::Done { .. }));
    // Inside the user's block: no limit of its own, the block's level and settings unchanged.
    assert!(matches!(q.run(10, "BEGIN ISOLATION LEVEL REPEATABLE READ").await, DbEvent::Done { .. }));
    let in_block = q.first_value(11, settings).await;
    let (got, snapshot, _) = q.group_within(12, &sql, limit).await;
    assert_eq!(got.map(|g| g.values.len()), Ok(3));
    assert!(snapshot, "counted in the block's snapshot");
    assert_eq!(q.first_value(13, settings).await, in_block, "the block's own settings");
    // A failed one is rolled back to its savepoint: the block goes on.
    let failing = group_sql("public", &name, "k", ("text", ValueKind::Text), Some("1 / (id - 7) > 0"));
    let (got, _, _) = q.group_within(14, &failing, limit).await;
    assert!(matches!(got, Err(DbError::Server(_))), "{got:?}");
    assert_eq!(q.first_value(15, "SELECT count(*) FROM pg_catalog.pg_class WHERE false").await.as_deref(), Some("0"));
    assert!(matches!(q.run(16, "ROLLBACK").await, DbEvent::Done { .. }));
    // Text off the allowlist is never sent.
    let (got, _, _) = q.group_within(17, "SELECT nextval('zz_none')", limit).await;
    assert_eq!(got, Err(DbError::NotSupported));
}

/// Every value of a group count is the text a cell of it shows in the grid (the same result
/// formats and decoding): numbers, `numeric` with its scale, `timestamptz`, `bytea`, `float8`,
/// booleans, arrays, `jsonb`, and NULL; a value over 4 KiB comes as its length alone, not whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_decodes_values_as_the_grid_does() {
    use datarig_core::driver::{ArrayElement, ValueKind};
    let Some(url) = pg_url("a_group_count_decodes_values_as_the_grid_does") else { return };
    let pid = std::process::id();
    let name = format!("it_group_values_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut q = Conn::open(&url, SessionRole::Query).await;
    for sql in [
        format!(
            "CREATE TABLE {table} (id int, n numeric(10, 4), at timestamptz, b bytea, f float8, ok bool, \
             tags text[], doc jsonb, t text)"
        ),
        format!(
            "INSERT INTO {table} VALUES \
             (1, 12.5, '2026-01-02 03:04:05.123456+00', '\\x00ff10', 0.1, true, '{{a,\"b c\"}}', '{{\"k\": [1, 2]}}', 'x'), \
             (2, 12.5, '2026-01-02 03:04:05.123456+00', '\\x00ff10', 0.1, true, '{{a,\"b c\"}}', '{{\"k\": [1, 2]}}', 'x'), \
             (3, -0.0001, '1999-12-31 23:59:59+05:30', '\\x', 1e300, false, '{{}}', 'null', ''), \
             (4, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL), \
             (5, 7, '2026-06-01 00:00:00+00', decode(repeat('ab', 5000), 'hex'), -2.5, NULL, '{{z}}', '[]', repeat('y', 5000))"
        ),
    ] {
        assert!(matches!(q.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    // The session shows times in a zone of its own: both read them in it.
    assert!(matches!(q.run(2, "SET TIME ZONE 'Asia/Seoul'").await, DbEvent::Done { .. }));
    let columns = [
        ("n", ("numeric", ValueKind::Decimal)),
        ("at", ("timestamptz", ValueKind::TimestampTz)),
        ("b", ("bytea", ValueKind::Bytes)),
        ("f", ("float8", ValueKind::Float)),
        ("ok", ("bool", ValueKind::Bool)),
        ("tags", ("text[]", ValueKind::Array(ArrayElement::Text))),
        ("doc", ("jsonb", ValueKind::Json)),
        ("t", ("text", ValueKind::Text)),
    ];
    let mut id = 10;
    for (column, ty) in columns {
        id += 1;
        let DbEvent::Page { rows, .. } = q.run(id, &format!("SELECT {column} FROM {table} ORDER BY id")).await else {
            panic!("{column}")
        };
        let grid: Vec<Option<String>> = rows.into_iter().map(|r| r[0].clone()).collect();
        id += 1;
        let (got, _, _) = q.group_within(id, &group_sql("public", &name, column, ty, None), None).await;
        let got = got.unwrap_or_else(|e| panic!("{column}: {e:?}"));
        let total: u64 = got.values.iter().map(|v| v.rows).sum();
        assert_eq!(total, 5, "{column}");
        for v in &got.values {
            if v.whole {
                let rows = grid.iter().filter(|g| **g == v.value).count() as u64;
                assert_eq!(rows, v.rows, "{column}: {:?} as the grid shows it", v.value);
            } else {
                // Only the value over 4 KiB, by its length.
                assert_eq!((column, v.value.as_deref(), v.bytes, v.rows), (column, None, Some(5000), 1));
            }
        }
        let long = got.values.iter().filter(|v| !v.whole).count();
        assert_eq!(long, usize::from(matches!(column, "b" | "t")), "{column}");
        let null = got.values.iter().find(|v| v.value.is_none() && v.whole).expect("the NULL group");
        assert_eq!((null.bytes, null.rows), (None, 1 + u64::from(column == "ok")), "{column}");
    }
}

/// While a portal pages, a group count runs in its transaction under a savepoint: the portal
/// goes on paging after it, also after one that fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_while_paging_keeps_the_portal() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("a_group_count_while_paging_keeps_the_portal") else { return };
    let pid = std::process::id();
    let name = format!("it_group_paged_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id, g % 2 AS odd FROM generate_series(1, 1234) g");
    assert!(matches!(c.run(1, &setup).await, DbEvent::Done { .. }));
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: 2,
        statements: vec![format!("SELECT * FROM {table} ORDER BY id")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = c.result(2).await else { panic!("a page with more") };
    let sql = group_sql("public", &name, "odd", ("int4", ValueKind::Integer), None);
    let (got, _, _) = c.group_within(3, &sql, Some(Duration::from_secs(30))).await;
    let mut got = pairs(&got.expect("counted"));
    got.sort();
    assert_eq!(got, vec![(Some("0".into()), 617), (Some("1".into()), 617)]);
    let failing = group_sql("public", &name, "odd", ("int4", ValueKind::Integer), Some("1 / (id - 7) > 0"));
    let (got, _, _) = c.group_within(4, &failing, None).await;
    assert!(matches!(got, Err(DbError::Server(_))), "{got:?}");
    c.session.send(DbCommand::FetchMore { id: 2 });
    let DbEvent::Page { columns: None, rows, .. } = c.result(2).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"));
    c.session.send(DbCommand::ClosePortal { id: 2 });
    c.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
}

/// A group count sends only values of a bounded size, whatever the metadata it was written
/// from says: written for a number column that became text since (another session's `ALTER
/// TABLE`), it is refused as changed (`SchemaChanged`) in a transaction of its own, in the
/// user's block and while a portal is held, never read with its long values whole; a column of
/// a domain over `numeric` (by the domain's name) has a value over 4 KiB sent as its length
/// alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_sends_only_bounded_values_of_the_columns_current_type() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("a_group_count_sends_only_bounded_values_of_the_columns_current_type") else { return };
    let schema = format!("zz_group_bound_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    let mut q = Conn::open(&url, SessionRole::Query).await;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE DOMAIN {s}.amount AS numeric"),
        format!("CREATE TABLE {s}.t (id int, k int, n {s}.amount)"),
        format!(
            "INSERT INTO {s}.t SELECT g, g % 3, CASE WHEN g = 1 THEN repeat('9', 5000)::numeric ELSE 1.5 END \
             FROM generate_series(1, 1234) g"
        ),
    ] {
        assert!(matches!(q.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    // Written while `k` is a number: sent as it is, without its length.
    let stale = group_sql(s, "t", "k", ("int4", ValueKind::Integer), None);
    let (got, _, _) = q.group_within(2, &stale, None).await;
    assert_eq!(got.map(|g| g.values.len()), Ok(3), "counted while it is a number");
    for sql in [
        format!("ALTER TABLE {s}.t ALTER COLUMN k TYPE text USING k::text"),
        format!("UPDATE {s}.t SET k = repeat('x', 5000) || id WHERE id <= 10"),
    ] {
        assert!(matches!(q.run(3, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let (got, _, _) = q.group_within(4, &stale, Some(Duration::from_secs(30))).await;
    assert_eq!(got, Err(DbError::SchemaChanged), "in a transaction of its own");
    assert_eq!(q.first_value(5, "SELECT 1").await.as_deref(), Some("1"));
    assert!(matches!(q.run(6, "BEGIN").await, DbEvent::Done { .. }));
    let (got, _, _) = q.group_within(7, &stale, None).await;
    assert_eq!(got, Err(DbError::SchemaChanged), "in the user's block");
    assert_eq!(q.first_value(8, "SELECT 2").await.as_deref(), Some("2"), "the block goes on");
    assert!(matches!(q.run(9, "ROLLBACK").await, DbEvent::Done { .. }));
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 10,
        statements: vec![format!("SELECT * FROM {s}.t ORDER BY id")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = q.result(10).await else { panic!("a page with more") };
    let (got, _, _) = q.group_within(11, &stale, None).await;
    assert_eq!(got, Err(DbError::SchemaChanged), "while a portal is held");
    q.session.send(DbCommand::ClosePortal { id: 10 });
    q.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
    // Written again from the column as it is now: counted, the long values by their length.
    let fresh = group_sql(s, "t", "k", ("text", ValueKind::Text), None);
    let (got, _, _) = q.group_within(12, &fresh, None).await;
    let got = got.expect("counted");
    assert_eq!(got.values.iter().filter(|v| !v.whole).count(), 10, "{got:?}");
    // A domain over numeric, named as the domain.
    let amount = group_sql(s, "t", "n", ("amount", ValueKind::Decimal), None);
    let (got, _, _) = q.group_within(13, &amount, Some(Duration::from_secs(30))).await;
    let mut got: Vec<_> =
        got.expect("counted").values.into_iter().map(|v| (v.value, v.whole, v.bytes, v.rows)).collect();
    got.sort();
    assert_eq!(got, vec![(None, false, Some(5000), 1), (Some("1.5".to_string()), true, Some(3), 1233)]);
}

/// An array whose text is within the preview is sent whole although its binary form, which the
/// grid reads, is several times longer (a `numeric[]` of 2000 zeroes: 4001 bytes of text, 24020
/// binary; an `interval[]` of 2000 zeroes written `0`: 40020 binary): counted in a transaction of
/// its own, in the user's block and while a portal is held. In the user's block the work done
/// before the count is kept, and the block goes on and commits it.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_sends_arrays_whose_binary_form_is_longer_than_their_text() {
    use datarig_core::driver::{ArrayElement, ValueKind};
    let Some(url) = pg_url("a_group_count_sends_arrays_whose_binary_form_is_longer_than_their_text") else { return };
    let pid = std::process::id();
    let name = format!("it_group_arrays_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut q = Conn::open(&url, SessionRole::Query).await;
    for sql in [
        format!("CREATE TABLE {table} (id int, n numeric[], i interval[])"),
        format!(
            "INSERT INTO {table} SELECT g, CASE WHEN g = 1 THEN array_fill(0::numeric, ARRAY[2000]) ELSE '{{1}}' END, \
             CASE WHEN g = 1 THEN array_fill('0'::interval, ARRAY[2000]) ELSE '{{1 day}}' END \
             FROM generate_series(1, 1234) g"
        ),
    ] {
        assert!(matches!(q.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    assert!(matches!(q.run(2, "SET IntervalStyle = sql_standard").await, DbEvent::Done { .. }));
    let numbers = group_sql("public", &name, "n", ("numeric[]", ValueKind::Array(ArrayElement::Number)), None);
    let intervals = group_sql("public", &name, "i", ("interval[]", ValueKind::Array(ArrayElement::Text)), None);
    // Whether the long one came whole as the grid shows it (its 2000 elements as `zero`), and its
    // length.
    let long = |got: Result<datarig_core::driver::GroupCounts, DbError>, zero: &str| {
        let got = got.unwrap_or_else(|e| panic!("{e:?}"));
        let v = got.values.iter().find(|v| v.rows == 1 && v.bytes.is_some()).expect("the long one").clone();
        let zeroes = format!("{{{}}}", vec![zero; 2000].join(","));
        (v.value.as_deref() == Some(zeroes.as_str()), v.whole, v.bytes)
    };
    let want = (true, true, Some(4001));
    let (got, _, _) = q.group_within(3, &numbers, Some(Duration::from_secs(30))).await;
    assert_eq!(long(got, "0"), want, "in a transaction of its own");
    let (got, _, _) = q.group_within(4, &intervals, Some(Duration::from_secs(30))).await;
    assert_eq!(long(got, "00:00:00"), want, "intervals");
    // In the user's block, after work of its own.
    assert!(matches!(q.run(5, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(6, &format!("INSERT INTO {table} VALUES (0, NULL, NULL)")).await, DbEvent::Done { .. }));
    let (got, _, _) = q.group_within(7, &numbers, None).await;
    assert_eq!(long(got, "0"), want, "in the user's block");
    let (got, _, _) = q.group_within(8, &intervals, None).await;
    assert_eq!(long(got, "00:00:00"), want);
    let kept = format!("SELECT count(*) FROM {table} WHERE id = 0");
    assert_eq!(q.first_value(9, &kept).await.as_deref(), Some("1"), "the block goes on");
    // While a portal is held.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 10,
        statements: vec![format!("SELECT id FROM {table} ORDER BY id")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = q.result(10).await else { panic!("a page with more") };
    let (got, _, _) = q.group_within(11, &numbers, None).await;
    assert_eq!(long(got, "0"), want, "while a portal is held");
    q.session.send(DbCommand::ClosePortal { id: 10 });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(matches!(q.run(12, "COMMIT").await, DbEvent::Done { .. }));
    assert_eq!(q.first_value(13, &kept).await.as_deref(), Some("1"), "committed with the block");
}

/// A `bit varying` value is measured by its packed bytes and sent as text, a character for each
/// bit: one of 8192 bits (1024 bytes) and one at the preview's limit (4096 bytes, 32768 bits)
/// are sent whole, one byte more is not, in a transaction of its own, in the user's block (whose
/// work is kept) and while a portal is held; `bit(n)` the same.
#[tokio::test(flavor = "multi_thread")]
async fn bit_strings_are_sent_by_a_group_count_up_to_the_preview_of_their_bytes() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("bit_strings_are_sent_by_a_group_count_up_to_the_preview_of_their_bytes") else { return };
    let pid = std::process::id();
    let name = format!("it_group_bits_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut q = Conn::open(&url, SessionRole::Query).await;
    for sql in [
        format!("CREATE TABLE {table} (id int, v varbit, b bit(8192))"),
        format!(
            "INSERT INTO {table} SELECT g, CASE g WHEN 1 THEN repeat('1', 8192)::varbit WHEN 2 THEN repeat('10', 16384)::varbit \
             WHEN 3 THEN repeat('1', 32776)::varbit ELSE B'1' END, repeat(CASE WHEN g = 1 THEN '1' ELSE '0' END, 8192)::bit(8192) \
             FROM generate_series(1, 1234) g"
        ),
    ] {
        assert!(matches!(q.run(1, &sql).await, DbEvent::Done { .. }), "{sql}");
    }
    let varbit = group_sql("public", &name, "v", ("varbit", ValueKind::Bit), None);
    let bit = group_sql("public", &name, "b", ("bit", ValueKind::Bit), None);
    // (bits shown, whole, bytes) of each value held by one row, by its length.
    let once = |got: Result<datarig_core::driver::GroupCounts, DbError>| {
        let got = got.unwrap_or_else(|e| panic!("{e:?}"));
        let mut out: Vec<_> = got
            .values
            .iter()
            .filter(|v| v.rows == 1 && v.bytes.is_some())
            .map(|v| (v.value.as_ref().map(String::len), v.whole, v.bytes))
            .collect();
        out.sort();
        out
    };
    let want = vec![(None, false, Some(4097)), (Some(8192), true, Some(1024)), (Some(32768), true, Some(4096))];
    let (got, _, _) = q.group_within(2, &varbit, Some(Duration::from_secs(30))).await;
    assert_eq!(once(got), want, "in a transaction of its own");
    let (got, _, _) = q.group_within(3, &bit, Some(Duration::from_secs(30))).await;
    assert_eq!(once(got), vec![(Some(8192), true, Some(1024))], "bit(8192)");
    assert!(matches!(q.run(4, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(5, &format!("INSERT INTO {table} VALUES (0, NULL, NULL)")).await, DbEvent::Done { .. }));
    let (got, _, _) = q.group_within(6, &varbit, None).await;
    assert_eq!(once(got), want, "in the user's block");
    let kept = format!("SELECT count(*) FROM {table} WHERE id = 0");
    assert_eq!(q.first_value(7, &kept).await.as_deref(), Some("1"), "the block's work is kept");
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 8,
        statements: vec![format!("SELECT id FROM {table} ORDER BY id")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = q.result(8).await else { panic!("a page with more") };
    let (got, _, _) = q.group_within(9, &varbit, None).await;
    assert_eq!(once(got), want, "while a portal is held");
    let (got, _, _) = q.group_within(10, &bit, None).await;
    assert_eq!(once(got), vec![(Some(8192), true, Some(1024))]);
    q.session.send(DbCommand::ClosePortal { id: 8 });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(matches!(q.run(11, "COMMIT").await, DbEvent::Done { .. }));
    assert_eq!(q.first_value(12, &kept).await.as_deref(), Some("1"), "committed");
}

/// Whatever a group count in the user's block answers, the block goes on with the work done
/// before it, and commits it: a count whose page is refused after it ran is undone back to its
/// savepoint, which is released only once the page was taken. (A `numeric[]` whose binary form is
/// several times its text was such a page.)
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_in_the_users_block_keeps_the_blocks_work() {
    use datarig_core::driver::{ArrayElement, ValueKind};
    let Some(url) = pg_url("a_group_count_in_the_users_block_keeps_the_blocks_work") else { return };
    let pid = std::process::id();
    let name = format!("it_group_kept_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut q = Conn::open(&url, SessionRole::Query).await;
    let setup = format!(
        "CREATE TABLE {table} AS SELECT g AS id, CASE WHEN g = 1 THEN array_fill(0::numeric, ARRAY[2000]) \
         ELSE '{{1}}' END AS n FROM generate_series(1, 10) g"
    );
    assert!(matches!(q.run(1, &setup).await, DbEvent::Done { .. }));
    let sql = group_sql("public", &name, "n", ("numeric[]", ValueKind::Array(ArrayElement::Number)), None);
    assert!(matches!(q.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(3, &format!("INSERT INTO {table} VALUES (0, NULL)")).await, DbEvent::Done { .. }));
    let _ = q.group_within(4, &sql, None).await;
    let kept = format!("SELECT count(*) FROM {table} WHERE id = 0");
    assert_eq!(q.first_value(5, &kept).await.as_deref(), Some("1"), "the block goes on with its work");
    assert!(matches!(q.run(6, "COMMIT").await, DbEvent::Done { .. }));
    assert_eq!(q.first_value(7, &kept).await.as_deref(), Some("1"), "committed");
}

/// A group count in the user's block that stops at its row limit (more values than it lists)
/// leaves no portal behind: after several of them the session has none open, the block goes on
/// with what it did before them, and a portal the user pages through meanwhile still pages.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_count_in_the_users_block_leaves_no_portal() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("a_group_count_in_the_users_block_leaves_no_portal") else { return };
    let pid = std::process::id();
    let name = format!("it_group_portals_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut q = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id, g % 300 AS k FROM generate_series(1, 1234) g");
    assert!(matches!(q.run(1, &setup).await, DbEvent::Done { .. }));
    let sql = group_sql("public", &name, "k", ("int4", ValueKind::Integer), None);
    // The session's portals of a group count (not the one that reads this).
    let portals = r"SELECT count(*) FROM pg_catalog.pg_cursors WHERE statement ~ 'GROUP\sBY'";
    assert!(matches!(q.run(2, "BEGIN").await, DbEvent::Done { .. }));
    assert!(matches!(q.run(3, &format!("INSERT INTO {table} VALUES (0, -1)")).await, DbEvent::Done { .. }));
    for id in 4..7 {
        let (got, _, _) = q.group_within(id, &sql, None).await;
        let got = got.expect("counted");
        assert_eq!((got.values.len(), got.more), (200, true));
    }
    assert_eq!(q.first_value(7, portals).await.as_deref(), Some("0"), "no portal left open");
    // A portal the user pages through, with counts in between.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 8,
        statements: vec![format!("SELECT * FROM {table} ORDER BY id")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = q.result(8).await else { panic!("a page with more") };
    for id in 9..11 {
        let (got, _, _) = q.group_within(id, &sql, None).await;
        assert_eq!(got.map(|g| g.values.len()), Ok(200));
    }
    q.session.send(DbCommand::FetchMore { id: 8 });
    let DbEvent::Page { columns: None, rows, .. } = q.result(8).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("500"), "the portal goes on paging");
    q.session.send(DbCommand::ClosePortal { id: 8 });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(q.first_value(12, portals).await.as_deref(), Some("0"));
    // The block goes on, with what it did before the counts.
    let kept = format!("SELECT count(*) FROM {table} WHERE id = 0");
    assert_eq!(q.first_value(13, &kept).await.as_deref(), Some("1"));
    assert!(matches!(q.run(14, "COMMIT").await, DbEvent::Done { .. }));
    assert_eq!(q.first_value(15, &kept).await.as_deref(), Some("1"), "committed");
}

/// A cancel that reaches the server after it answered a group count's preparation stops
/// nothing there (the session is idle): the count is not started after it, but answered
/// `Cancelled`, in each of its three places: in a transaction of its own (ended), in the user's
/// block (rolled back to its savepoint, the block goes on) and while a portal is held (the
/// portal goes on paging). The server's answer to the preparation is held back by a proxy until
/// the cancel went through.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_between_a_group_counts_preparation_and_its_run_is_kept() {
    use datarig_core::driver::ValueKind;
    let Some(url) = pg_url("a_cancel_between_a_group_counts_preparation_and_its_run_is_kept") else { return };
    let pid = std::process::id();
    let name = format!("it_group_gap_{pid}");
    let table = format!("public.{name}");
    let _guard = TableGuard(url.clone(), table.clone());
    let mut b = Conn::open(&url, SessionRole::Query).await;
    let setup = format!("CREATE TABLE {table} AS SELECT g AS id, g % 2 AS odd FROM generate_series(1, 1234) g");
    assert!(matches!(b.run(1, &setup).await, DbEvent::Done { .. }));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let sql = group_sql("public", &name, "odd", ("int4", ValueKind::Integer), None);
    // The group count's preparation answered by the server but held back; the user cancels then.
    async fn cancelled_between(proxy: &pg_proxy::Proxy, q: &mut Conn, id: u64, sql: &str, limit: Option<Duration>) {
        proxy.fault_parse("GROUP BY", pg_proxy::Fault::Hold);
        q.session.send(DbCommand::GroupCount { id, sql: sql.to_string(), limit });
        let deadline = Instant::now() + Duration::from_secs(30);
        while !proxy.answer_held() {
            assert!(Instant::now() < deadline, "the server never answered the preparation");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(!proxy.fault_pending(), "held at the preparation");
        q.session.cancel();
        tokio::time::sleep(Duration::from_millis(300)).await;
        proxy.hold_answers(false);
        let DbEvent::GroupCounted { id: got, result, .. } =
            q.wait(|e| matches!(e, DbEvent::GroupCounted { .. }), 20).await
        else {
            unreachable!()
        };
        assert_eq!(got, id);
        assert_eq!(result, Err(DbError::Cancelled), "{id}: not counted after the cancel");
    }
    // In a transaction of its own, ended: the session goes on outside a block.
    cancelled_between(&proxy, &mut q, 2, &sql, Some(Duration::from_secs(30))).await;
    let ran = |p: &pg_proxy::Proxy| p.executes().len();
    assert_eq!(q.first_value(3, "SELECT 1").await.as_deref(), Some("1"));
    let (got, _, _) = q.group_within(4, &sql, Some(Duration::from_secs(30))).await;
    assert_eq!(got.map(|g| g.values.len()), Ok(2), "the next one counts");
    // In the user's block: back to its savepoint, the block goes on.
    assert!(matches!(q.run(5, "BEGIN").await, DbEvent::Done { .. }));
    let before = ran(&proxy);
    cancelled_between(&proxy, &mut q, 6, &sql, None).await;
    assert_eq!(ran(&proxy), before, "nothing run after the preparation");
    assert_eq!(q.first_value(7, "SELECT 2").await.as_deref(), Some("2"), "the block goes on");
    assert!(matches!(q.run(8, "ROLLBACK").await, DbEvent::Done { .. }));
    // While a portal is held: the portal goes on paging.
    q.session.send(DbCommand::Execute {
        max_rows: None,
        id: 9,
        statements: vec![format!("SELECT * FROM {table} ORDER BY id")],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
    });
    let DbEvent::Page { more: true, .. } = q.result(9).await else { panic!("a page with more") };
    let before = ran(&proxy);
    cancelled_between(&proxy, &mut q, 10, &sql, None).await;
    assert_eq!(ran(&proxy), before, "nothing run after the preparation");
    q.session.send(DbCommand::FetchMore { id: 9 });
    let DbEvent::Page { columns: None, rows, .. } = q.result(9).await else { panic!("the next page") };
    assert_eq!(rows[0][0].as_deref(), Some("501"));
    q.session.send(DbCommand::ClosePortal { id: 9 });
    q.wait(|e| matches!(e, DbEvent::TxOpen(false)), 10).await;
}

/// Sends `cmd`, whose `Parse` holding `zz_gap` the server answers while `proxy` keeps the answer
/// back, cancels then, and lets the answer through once the server took the cancel in: it found
/// the session idle and stopped nothing there.
async fn cancel_after_parse(proxy: &pg_proxy::Proxy, q: &Conn, cmd: DbCommand) {
    proxy.fault_parse("zz_gap", pg_proxy::Fault::Hold);
    q.session.send(cmd);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !proxy.answer_held() {
        assert!(Instant::now() < deadline, "the server never answered the parse");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    q.session.cancel();
    tokio::time::sleep(Duration::from_millis(300)).await;
    proxy.hold_answers(false);
}

/// A run of `statements` under `tx`.
fn run_of(id: u64, statements: &[&str], tx: TxRule) -> DbCommand {
    let statements = statements.iter().map(|s| s.to_string()).collect();
    DbCommand::Execute { max_rows: None, id, statements, paging: PagingMode::Hold, tx }
}

/// The user's cancel that reaches the server between a statement's parse and its run stops
/// nothing there (the session is idle): the statement is not sent after it, and its run ends
/// cancelled. Outside a transaction and in the user's block, which goes on; a write without rows
/// writes nothing; a run of several statements goes no further; an `EXPLAIN ANALYZE` and a result
/// read again in the user's block leave no savepoint of theirs.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_between_a_statements_parse_and_its_run_is_kept() {
    let Some(url) = pg_url("a_cancel_between_a_statements_parse_and_its_run_is_kept") else { return };
    let (_schema, _end, s, _) = scratch(&url, "gap");
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut q = Conn::open(&proxy.url(&url), SessionRole::Query).await;
    let read = "SELECT 1 AS zz_gap, pg_sleep(20)";
    let write = format!("WITH zz_gap AS (SELECT 7 AS x) INSERT INTO {s}.t SELECT x FROM zz_gap");
    let explain = "EXPLAIN ANALYZE SELECT 2 AS zz_gap, pg_sleep(20)";
    let resume = |id| DbCommand::Resume {
        max_rows: None,
        id,
        sql: "SELECT g AS zz_gap FROM generate_series(1, 100) g".into(),
        skip: 10,
        paging: PagingMode::Hold,
    };
    let mut id = 0;
    for block in [false, true] {
        if block {
            assert!(matches!(q.run(1_000, "BEGIN").await, DbEvent::Done { .. }));
            assert!(matches!(q.run(1_001, &format!("INSERT INTO {s}.t VALUES (1)")).await, DbEvent::Done { .. }));
        }
        let several = ["SELECT 1 AS zz_first", "SELECT 3 AS zz_gap, pg_sleep(20)", "SELECT 1 AS zz_last"];
        type Make<'a> = Box<dyn Fn(u64) -> DbCommand + 'a>;
        let runs: [(&str, Make<'_>); 5] = [
            ("a read", Box::new(|id| run_of(id, &[read], TxRule::Auto))),
            ("a write", Box::new(|id| run_of(id, &[&write], TxRule::Auto))),
            ("a measure", Box::new(|id| run_of(id, &[explain], TxRule::Auto))),
            ("a result read again", Box::new(resume)),
            ("several", Box::new(|id| run_of(id, &several, TxRule::Auto))),
        ];
        for (what, cmd) in runs {
            id += 1;
            let before = proxy.pages_asked();
            let t0 = Instant::now();
            cancel_after_parse(&proxy, &q, cmd(id)).await;
            let events = q.marked().await;
            let ev = answer(&events);
            assert!(
                matches!(ev, DbEvent::Failed { error: DbError::Cancelled, cancelled: true, .. }),
                "{what}, block {block}: {ev:?}"
            );
            assert!(t0.elapsed() < Duration::from_secs(10), "{what}, block {block}: {:?}", t0.elapsed());
            // The first of several ran before the cancel.
            let ran = proxy.pages_asked() - before;
            assert_eq!(ran, usize::from(what == "several"), "{what}, block {block}: not sent after the cancel");
            assert_eq!(q.value(2_000 + id, "SELECT 42").await, "42", "{what}, block {block}: the session goes on");
        }
        if block {
            // No savepoint of the session's own is left in it, and what the user did stays.
            for own in ["datarig_explain", "datarig_resume"] {
                assert!(matches!(q.run(3_000, "SAVEPOINT zz_mine").await, DbEvent::Done { .. }));
                let ev = q.run(3_001, &format!("RELEASE SAVEPOINT {own}")).await;
                assert!(
                    matches!(&ev, DbEvent::Failed { error: DbError::Server(m), .. } if m.text.contains(own)),
                    "{ev:?}"
                );
                assert!(matches!(q.run(3_002, "ROLLBACK TO zz_mine").await, DbEvent::Done { .. }));
            }
            assert!(matches!(q.run(3_003, "COMMIT").await, DbEvent::Done { .. }));
        }
        let kept = q.value(3_004, &format!("SELECT coalesce(string_agg(x::text, ','), '') FROM {s}.t")).await;
        assert_eq!(kept, if block { "1" } else { "" }, "the cancelled write wrote nothing");
    }
}

/// The same with the statement cache off, where outside the user's block a transaction is open
/// from the parse on: it is ended, also for a statement without rows, which is sent again as one
/// that has none once that transaction ended: a cancel by then keeps it from being sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_after_a_parse_with_the_statement_cache_off_leaves_no_transaction() {
    let Some(url) = pg_url("a_cancel_after_a_parse_with_the_statement_cache_off_leaves_no_transaction") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "gapoff");
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let (tx, rx) = unbounded_channel();
    let o = ConnectOptions::new(PAGE, SessionRole::Query, &tag).dialer(dialer()).statement_cache(false);
    let mut q = Conn { session: PgDriver.connect(&url_profile(&proxy.url(&url)), SessionRole::Query, o, tx), rx };
    q.wait(|e| matches!(e, DbEvent::Connected), 10).await;
    let mut obs = Conn::open(&url, SessionRole::Query).await;
    let write = format!("WITH zz_gap AS (SELECT 7 AS x) INSERT INTO {s}.t SELECT x FROM zz_gap");
    let cancelled = |events: &[DbEvent]| {
        matches!(answer(events), DbEvent::Failed { error: DbError::Cancelled, cancelled: true, .. })
    };
    for (id, sql) in [(1, "SELECT 1 AS zz_gap, pg_sleep(20)"), (2, &*write)] {
        cancel_after_parse(&proxy, &q, run_of(id, &[sql], TxRule::Auto)).await;
        let events = q.marked().await;
        assert!(cancelled(&events), "{sql}: {events:?}");
        assert_eq!(session_state(&mut obs, id, &tag).await, ("idle".into(), "0".into()), "{sql}");
    }
    // Asked while that transaction is ended.
    proxy.fault("ROLLBACK", pg_proxy::Fault::Hold);
    q.session.send(run_of(3, &[&write], TxRule::Auto));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !proxy.answer_held() {
        assert!(Instant::now() < deadline, "the transaction of the parse was never ended");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    q.session.cancel();
    tokio::time::sleep(Duration::from_millis(300)).await;
    proxy.hold_answers(false);
    let events = q.marked().await;
    assert!(cancelled(&events), "{events:?}");
    assert_eq!(q.value(4, &format!("SELECT count(*) FROM {s}.t")).await, "0", "nothing was written");
}

/// The same under manual commit: a transaction opened for the run is rolled back, and one opened
/// before it goes back to where the run began, what earlier runs did kept. The cancel may still
/// be on its way then (a slow tunnel): that undo waits until the server took it in.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_after_a_parse_undoes_only_its_run_under_manual_commit() {
    let Some(url) = pg_url("a_cancel_after_a_parse_undoes_only_its_run_under_manual_commit") else { return };
    let (_schema, _end, s, tag) = scratch(&url, "gapman");
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let (mut q, _, _obs) = open_cancel_dial(&proxy.url(&url), &tag, LaterDials::SlowWrite).await;
    let insert = |x: u32| format!("INSERT INTO {s}.t VALUES ({x}) RETURNING x AS zz_gap");
    let cancelled = |events: &[DbEvent]| {
        matches!(answer(events), DbEvent::Failed { error: DbError::Cancelled, cancelled: true, .. })
    };
    // Each undo takes longer than the cancel is on its way, so one sent at once would meet it.
    let slowly = |undo: &str| proxy.fault_start(undo, pg_proxy::Fault::Head(format!("SELECT pg_sleep(2); {undo}")));
    slowly("ROLLBACK");
    cancel_after_parse(&proxy, &q, run_of(1, &[&insert(1)], manual(&[true]))).await;
    let events = q.marked().await;
    assert!(cancelled(&events), "{events:?}");
    let said = facts(&events);
    assert!(said.contains(&"not kept 0".to_string()) && !said.contains(&"aborted true".to_string()), "{said:?}");
    assert!(!proxy.fault_pending(), "rolled back");
    // One opened before.
    let events = q.manual(2, &[&insert(2)], &[true]).await;
    assert_eq!(facts(&events), OPENED);
    slowly("ROLLBACK TO SAVEPOINT");
    cancel_after_parse(&proxy, &q, run_of(3, &[&insert(3)], manual(&[false]))).await;
    let events = q.marked().await;
    assert!(cancelled(&events), "{events:?}");
    assert_eq!(facts(&events), ["run undone"]);
    assert!(!proxy.fault_pending(), "undone");
    assert_eq!(facts(&q.end_tx(4, true).await), ["Committed", "block false", "open false"]);
    let kept = q.value(5, &format!("SELECT string_agg(x::text, ',') FROM {s}.t")).await;
    assert_eq!(kept, "2", "only the cancelled runs are undone");
}

/// Every role's session says what the server is first and once, before anything else it says
/// at connect: PostgreSQL, its version as the server reported it at startup (the same text
/// `SHOW server_version` answers), parsed when it starts with a number; whether it reaches the
/// server directly is not checked by a session with no limits or start-up statements, and the
/// provider is not checked.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_facts_come_first_and_say_postgres() {
    use datarig_core::engine::{EngineId, Fact, Version, Why};
    let Some(url) = pg_url("the_server_facts_come_first_and_say_postgres") else { return };
    let shown = PgDriver.ping(&url_profile(&url), Duration::from_secs(5), dialer()).await.expect("test connection");
    let version = match Version::parse(&shown.server_version) {
        Some(v) => Fact::Known(v),
        None => Fact::Unknown(Why::VersionUnknown),
    };
    for role in [SessionRole::Query, SessionRole::Meta, SessionRole::Monitor] {
        let cfg = url_profile(&url);
        let (tx, mut rx) = unbounded_channel();
        let _session = PgDriver.connect(&cfg, role, opts(role), tx);
        let mut before = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("an answer") {
                Some(DbEvent::Connected) => break,
                Some(DbEvent::ConnectFailed { error, .. }) => panic!("connect failed: {error:?}"),
                Some(ev) => before.push(ev),
                None => panic!("event channel closed"),
            }
        }
        let said = before.iter().filter(|e| matches!(e, DbEvent::Server(_))).count();
        assert_eq!(said, 1, "{role:?}: once: {before:?}");
        let Some(DbEvent::Server(f)) = before.first() else { panic!("{role:?}: the facts first: {before:?}") };
        assert_eq!(f.engine(), EngineId::Postgres, "{role:?}: {f:?}");
        assert_eq!(f.version_text.as_deref(), Some(shown.server_version.as_str()), "{role:?}: {f:?}");
        assert_eq!(f.version, version, "{role:?}: {f:?}");
        assert_eq!(f.topology, Fact::Unknown(Why::NotChecked), "{role:?}: {f:?}");
        assert_eq!(f.provider, Fact::Unknown(Why::NotChecked), "{role:?}: {f:?}");
    }
}

/// A read-only profile's query and metadata sessions check whether they reach the server
/// directly with their read-only check, also with no limits or start-up statements: here they
/// do (a read-only profile lets a newer server's built-ins run without their schema only on
/// such a session). A monitor session checks nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_session_says_it_reaches_the_server_directly() {
    use datarig_core::engine::{Fact, Topology, Why};
    let Some(url) = pg_url("a_read_only_session_says_it_reaches_the_server_directly") else { return };
    for (role, topology) in [
        (SessionRole::Query, Fact::Known(Topology::Direct)),
        (SessionRole::Meta, Fact::Known(Topology::Direct)),
        (SessionRole::Monitor, Fact::Unknown(Why::NotChecked)),
    ] {
        let (tx, mut rx) = unbounded_channel();
        let _session = PgDriver.connect(&url_profile(&url), role, opts(role).read_only(true), tx);
        let facts = loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("an answer") {
                Some(DbEvent::Server(f)) => break f,
                Some(DbEvent::ConnectFailed { error, .. }) => panic!("{role:?}: connect failed: {error:?}"),
                Some(_) => {}
                None => panic!("event channel closed"),
            }
        };
        assert_eq!(facts.topology, topology, "{role:?}: {facts:?}");
    }
}

/// A test connection says the server's engine and its version, as `SHOW server_version` answers
/// it.
#[tokio::test(flavor = "multi_thread")]
async fn a_test_connection_says_the_engine_and_version() {
    use datarig_core::engine::{EngineId, Fact, Version, Why};
    let Some(url) = pg_url("a_test_connection_says_the_engine_and_version") else { return };
    let info = PgDriver.ping(&url_profile(&url), Duration::from_secs(5), dialer()).await.expect("test connection");
    assert_eq!(info.identity.engine, Fact::Known(EngineId::Postgres), "{info:?}");
    let version = match Version::parse(&info.server_version) {
        Some(v) => Fact::Known(v),
        None => Fact::Unknown(Why::VersionUnknown),
    };
    assert_eq!(info.identity.version, version, "{info:?}");
    assert!(matches!(info.identity.version, Fact::Known(_)), "the dev and CI servers report a number: {info:?}");
}

/// How each value of a result is shown in the grid (`ColumnMeta::cell_kind`), as the live server
/// types it: domains by their base type, expressions and generated columns by their own, and a
/// type of the database's own named like a built-in one as plain text.
#[tokio::test(flavor = "multi_thread")]
async fn the_shown_kind_of_a_value_follows_the_servers_type() {
    use datarig_core::driver::CellKind::{self, *};
    let Some(url) = pg_url("the_shown_kind_of_a_value_follows_the_servers_type") else { return };
    let schema = format!("zz_cellkind_{}", std::process::id());
    let _guard = SchemaGuard::new(&url, &schema);
    let s = &schema;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE DOMAIN {s}.at AS timestamptz"),
        format!("CREATE DOMAIN {s}.at2 AS {s}.at"),
        format!("CREATE DOMAIN {s}.yes AS boolean"),
        format!("CREATE DOMAIN {s}.doc AS jsonb"),
        format!("CREATE DOMAIN {s}.label AS text"),
        format!("CREATE DOMAIN {s}.amount AS numeric(10, 2)"),
        format!("CREATE TYPE {s}.uuid AS ENUM ('a')"),
        format!("CREATE TYPE {s}.pair AS (a int, b date)"),
        format!("CREATE TABLE {s}.t (qty int, twice int GENERATED ALWAYS AS (qty * 2) STORED)"),
        format!("INSERT INTO {s}.t VALUES (1)"),
    ] {
        pg_clean::run_fresh(&url, &sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    }
    let mut c = Conn::open(&url, SessionRole::Query).await;
    let cases: Vec<(String, CellKind)> = [
        ("1::int2", Number),
        ("1::int8", Number),
        ("1.5::numeric", Number),
        ("1.5::float8", Number),
        ("1::oid", Number),
        ("'1.50'::money", Number),
        ("count(*)", Number),
        ("true", Boolean),
        ("1 = 1", Boolean),
        ("current_date", Date),
        ("now()", Date),
        ("localtimestamp", Date),
        ("localtime", Date),
        ("current_time", Date),
        ("interval '1 day'", Date),
        ("'{}'::json", Structured),
        ("'{}'::jsonb", Structured),
        ("'<a/>'::xml", Structured),
        ("ARRAY[1, 2]", Structured),
        ("ARRAY[current_date]", Structured),
        ("'\\x01'::bytea", Structured),
        ("B'01'", Structured),
        ("'123e4567-e89b-12d3-a456-426655440000'::uuid", Structured),
        ("'x'::text", Plain),
        ("'x'::varchar", Plain),
        ("'::1'::inet", Plain),
        ("int4range(1, 2)", Plain),
        ("daterange('2026-01-01', '2026-01-02')", Plain),
        ("point(1, 2)", Plain),
    ]
    .map(|(e, k)| (e.to_string(), k))
    .into_iter()
    .chain([
        (format!("now()::{s}.at"), Date),
        (format!("now()::{s}.at2"), Date),
        (format!("true::{s}.yes"), Boolean),
        (format!("'{{}}'::{s}.doc"), Structured),
        (format!("'x'::{s}.label"), Plain),
        (format!("1.5::{s}.amount"), Number),
        (format!("ARRAY[now()::{s}.at]"), Structured),
        (format!("'a'::{s}.uuid"), Plain),
        (format!("ROW(1, current_date)::{s}.pair"), Plain),
        (format!("(SELECT twice FROM {s}.t)"), Number),
    ])
    .collect();
    let list: Vec<&str> = cases.iter().map(|(e, _)| e.as_str()).collect();
    let ev = c.run(1, &format!("SELECT {}", list.join(", "))).await;
    let DbEvent::Page { columns: Some(columns), rows, .. } = ev else { panic!("a page: {ev:?}") };
    assert_eq!(columns.len(), cases.len());
    for ((column, value), (expr, want)) in columns.iter().zip(&rows[0]).zip(&cases) {
        let v = value.as_deref().unwrap_or_else(|| panic!("{expr} is NULL"));
        let class = || panic!("PostgreSQL types columns, not values");
        assert_eq!(column.cell_kind(v, class), *want, "{expr} ({})", column.type_name);
    }
}
