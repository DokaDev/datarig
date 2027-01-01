//! Edits of a result's rows on a real SQL Server (2022 and 2025 in CI's `integration (SQL
//! Server)` jobs), as the app makes them: the key metadata and a table's structure read on the
//! metadata session, the rows read on the query session (each column with the table column the
//! server describes it as), the statements written by `edit`, and the Apply in one transaction.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). The objects made are in schema `zz_edit` of
//! the profile's database (and, for a table of the same name, of database `datarig`), dropped
//! before and after each test. The tests run one at a time
//! ([`SERIAL`]).

#[path = "../../../core/tests/template_live/mod.rs"]
mod template_live;

use datarig_core::driver::keys::KeyCatalog;
use datarig_core::driver::structure::TableStructure;
use datarig_core::driver::{
    AppliedStep, ApplyError, ApplyFailure, ApplyTx, Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent,
    Driver, EditFormat, PagingMode, Session, SessionRole, TxRule,
};
use datarig_core::edit::{
    self, Choice, ColumnReason, EditBatch, EditSql, EditTarget, Expect, Facts, Identity, Origin, PlanError, ReadOnly,
    Step, Value, Write as W, count_statements,
};
use datarig_core::engine::{EngineId, Fact, Why};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_mssql::MssqlDriver;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Held by each test while it runs.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const D: Dialect = Dialect::Mssql;

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) {
        Some(url) => Some(url),
        None => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

fn profile(url: &str) -> ConnectionConfig {
    ConnectionConfig {
        name: "zz_mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    }
}

/// The next event, within 30 seconds.
async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("an event in time").expect("an event")
}

/// A session of `role`, opened: the events after `Connected` stay in the channel.
async fn open(url: &str, role: SessionRole) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(1_000, role, "zz-edit");
    let session = MssqlDriver.connect(&profile(url), role, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// A query session and what it is sent.
struct Query {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    next: u64,
}

impl Query {
    async fn open(url: &str) -> Self {
        let (session, rx) = open(url, SessionRole::Query).await;
        Self { session, rx, next: 1 }
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Runs `sql` (one batch): its answer, `Err` when it failed.
    async fn try_run(&mut self, sql: &str) -> Result<(Option<Vec<ColumnMeta>>, Vec<Vec<Cell>>), DbError> {
        let id = self.id();
        let statements = vec![sql.to_string()];
        self.session.send(DbCommand::Execute {
            id,
            statements,
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        loop {
            match next(&mut self.rx).await {
                DbEvent::Done { id: i, .. } if i == id => return Ok((None, Vec::new())),
                DbEvent::Page { id: i, columns, rows, more: false, .. } if i == id => return Ok((columns, rows)),
                DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
                _ => {}
            }
        }
    }

    /// Runs `sql`; it must succeed.
    async fn run(&mut self, sql: &str) {
        if let Err(e) = self.try_run(sql).await {
            panic!("{sql}: {e:?}");
        }
    }

    /// The rows of `sql`, with its columns.
    async fn rows(&mut self, sql: &str) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
        let (columns, rows) = self.try_run(sql).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        (columns.unwrap_or_else(|| panic!("{sql}: a result")), rows)
    }

    /// The first value of `sql`'s first row.
    async fn one(&mut self, sql: &str) -> Option<String> {
        self.rows(sql).await.1.first().and_then(|r| r.first().cloned()).flatten()
    }

    /// The rows `sql` (the app's count) counts, as the app counts them.
    async fn count(&mut self, sql: &str) -> u64 {
        let id = self.id();
        self.session.send(DbCommand::Count { id, sql: sql.to_string(), limit: None });
        loop {
            if let DbEvent::Counted { id: i, result, .. } = next(&mut self.rx).await
                && i == id
            {
                return result.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            }
        }
    }

    /// Where the session stands for changes to `t`.
    async fn place(&mut self, t: &EditTarget) -> Result<edit::Place, DbError> {
        let id = self.id();
        self.session.send(DbCommand::LoadPlace { id, asks: edit::place_of(t, &edit::Mssql) });
        loop {
            if let DbEvent::Placed { id: got, result } = next(&mut self.rx).await {
                assert_eq!(got, id);
                return result;
            }
        }
    }

    async fn apply(&mut self, steps: Vec<Step>) -> Result<Vec<AppliedStep>, ApplyFailure> {
        let id = self.id();
        self.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
        loop {
            if let DbEvent::Applied { id: got, result } = next(&mut self.rx).await {
                assert_eq!(got, id);
                return result;
            }
        }
    }
}

/// The tables of the tests, each made in a batch of its own.
const FIXTURE: &[&str] = &[
    "CREATE SCHEMA zz_edit",
    "CREATE TABLE zz_edit.zz_keyed (\
         id int IDENTITY(1, 1) NOT NULL CONSTRAINT zz_keyed_pk PRIMARY KEY, \
         name nvarchar(50) NULL, \
         code varchar(10) COLLATE Latin1_General_CI_AS NULL, \
         at datetime NULL, \
         total decimal(10, 2) NOT NULL CONSTRAINT zz_keyed_total DEFAULT (0) CONSTRAINT zz_keyed_plus CHECK (total >= 0), \
         half AS (total / 2), \
         stamp rowversion, \
         shape geography NULL, \
         small smalldatetime NULL, \
         zoned datetimeoffset(3) NULL, \
         raw varbinary(8) NULL)",
    "INSERT INTO zz_edit.zz_keyed (name, code, at, total, shape) VALUES \
         (N'one', 'a', '2026-01-02T10:00:00.997', 1.50, geography::Point(47.65, -122.34, 4326)), \
         (N'two', 'b', NULL, 2.00, NULL), (N'three', 'c', NULL, 3.00, NULL)",
    "CREATE TABLE zz_edit.zz_unique (code nvarchar(10) NOT NULL CONSTRAINT zz_unique_code UNIQUE, n int NULL)",
    "INSERT INTO zz_edit.zz_unique VALUES (N'x', 1), (N'y', 2)",
    "CREATE TABLE zz_edit.zz_nullable (code nvarchar(10) NULL CONSTRAINT zz_nullable_code UNIQUE, n int NULL)",
    "INSERT INTO zz_edit.zz_nullable VALUES (N'x', 1), (NULL, 2)",
    "CREATE TABLE zz_edit.zz_loose (code varchar(10) COLLATE Latin1_General_CI_AS NULL, n int NULL, f float NULL)",
    "INSERT INTO zz_edit.zz_loose VALUES ('a', 1, 0.5), ('A', 1, 0.5), ('a ', 1, 0.5), ('b', 5, NULL), ('b', 5, NULL)",
    "CREATE TABLE zz_edit.zz_twins (code varchar(10) NULL, n int NULL)",
    "INSERT INTO zz_edit.zz_twins VALUES ('b', 5), ('b', 5)",
    "CREATE TABLE zz_edit.zz_audited (id int NOT NULL CONSTRAINT zz_audited_pk PRIMARY KEY, n int NULL)",
    "CREATE TABLE zz_edit.zz_log (n int NULL)",
    "CREATE TRIGGER zz_edit.zz_audited_log ON zz_edit.zz_audited AFTER UPDATE AS \
         INSERT INTO zz_edit.zz_log SELECT n FROM inserted",
    "INSERT INTO zz_edit.zz_audited VALUES (1, 1)",
    "CREATE VIEW zz_edit.zz_view AS SELECT id, name FROM zz_edit.zz_keyed",
    "CREATE TABLE zz_edit.zz_hist (\
         id int NOT NULL CONSTRAINT zz_hist_pk PRIMARY KEY, v int NULL, \
         valid_from datetime2 GENERATED ALWAYS AS ROW START HIDDEN NOT NULL, \
         valid_to datetime2 GENERATED ALWAYS AS ROW END HIDDEN NOT NULL, \
         PERIOD FOR SYSTEM_TIME (valid_from, valid_to)) \
     WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = zz_edit.zz_hist_history))",
    "INSERT INTO zz_edit.zz_hist (id, v) VALUES (1, 1)",
    "CREATE TYPE zz_edit.zz_code FROM varchar(20) NULL",
    "CREATE TABLE zz_edit.zz_pages (\
         id int NOT NULL CONSTRAINT zz_pages_pk PRIMARY KEY, \
         utf8 varchar(20) COLLATE Latin1_General_100_CI_AS_SC_UTF8 NULL, \
         latin varchar(20) COLLATE Latin1_General_CI_AS NULL, \
         korean varchar(20) COLLATE Korean_Wansung_CI_AS NULL, \
         chinese varchar(20) COLLATE Chinese_PRC_CI_AS NULL, \
         alias zz_edit.zz_code, \
         uni nvarchar(20) COLLATE Latin1_General_CI_AS NULL, \
         taiwan varchar(20) COLLATE Chinese_Taiwan_Stroke_CI_AS NULL, \
         dos varchar(20) COLLATE SQL_Latin1_General_CP437_CI_AS NULL, \
         west varchar(20) COLLATE SQL_Latin1_General_CP850_CI_AS NULL)",
    "INSERT INTO zz_edit.zz_pages (id) VALUES (1), (2)",
    "CREATE TYPE zz_edit.zz_short FROM nvarchar(2) NULL",
    "CREATE TABLE zz_edit.zz_sized (\
         id int NOT NULL CONSTRAINT zz_sized_pk PRIMARY KEY, \
         nv nvarchar(2) NULL, nc nchar(2) NULL, vb varbinary(2) NULL, b binary(2) NULL, \
         alias zz_edit.zz_short, v varchar(2) NULL, big nvarchar(max) NULL)",
    "INSERT INTO zz_edit.zz_sized (id) VALUES (1)",
    "CREATE TABLE zz_edit.zz_dated (d date NULL, n int NULL)",
    "INSERT INTO zz_edit.zz_dated VALUES ('2026-01-02', 1), ('2026-01-13', 2)",
    "CREATE TABLE zz_edit.zz_coded (\
         utf8 varchar(20) COLLATE Latin1_General_100_CI_AS_SC_UTF8 NULL, \
         korean varchar(20) COLLATE Korean_Wansung_CI_AS NULL, \
         fixed char(4) COLLATE Korean_Wansung_CI_AS NULL, \
         cyrillic varchar(20) COLLATE Cyrillic_General_CI_AS NULL, \
         n int NULL)",
    "INSERT INTO zz_edit.zz_coded VALUES \
         (N'\u{d55c}\u{ae00} \u{416}', N'\u{d55c}\u{ae00}', N'\u{d55c}', N'\u{416}', 1), \
         ('?? ?', '??', '?', '?', 1), \
         (N'\u{416}', N'\u{ae00}', N'\u{ae00}', N'\u{416}\u{416}', 2)",
    "CREATE TABLE zz_edit.zz_coded_key (\
         code varchar(20) COLLATE Korean_Wansung_CI_AS NOT NULL CONSTRAINT zz_coded_key_pk PRIMARY KEY, \
         n int NULL)",
    "INSERT INTO zz_edit.zz_coded_key VALUES (N'\u{d55c}\u{ae00}', 1), ('??', 2), (N'\u{d55c}', 3)",
    "CREATE TABLE zz_edit.zz_server_pages (\
         chinese varchar(20) COLLATE Chinese_PRC_CI_AS NULL, \
         taiwan varchar(20) COLLATE Chinese_Taiwan_Stroke_CI_AS NULL, \
         dos varchar(20) COLLATE SQL_Latin1_General_CP437_CI_AS NULL, \
         west varchar(20) COLLATE SQL_Latin1_General_CP850_CI_AS NULL, \
         n int NULL)",
    "INSERT INTO zz_edit.zz_server_pages (n) VALUES (1), (2)",
    "CREATE TABLE zz_edit.zz_tpl_keyed (\
         id int NOT NULL CONSTRAINT zz_tpl_keyed_pk PRIMARY KEY, name nvarchar(20) NULL, n decimal(10, 2) NULL)",
    "CREATE TABLE zz_edit.zz_tpl_loose (id int NULL, name nvarchar(20) NULL, n decimal(10, 2) NULL)",
    "CREATE TABLE zz_edit.zz_moment (d datetime NOT NULL, s smalldatetime NOT NULL, a date NOT NULL, t time NOT NULL, \
         d2 datetime2 NOT NULL, v int NULL, CONSTRAINT zz_moment_pk PRIMARY KEY (d, s, a, t, d2))",
    "CREATE TABLE zz_edit.zz_moments (d datetime NULL, s smalldatetime NULL, a date NULL, t time NULL, d2 datetime2 NULL, \
         v int NULL)",
    "CREATE TABLE zz_edit.zz_twin (id int NOT NULL CONSTRAINT zz_twin_pk PRIMARY KEY, n int NULL)",
    "INSERT INTO zz_edit.zz_twin VALUES (1, 1)",
    "CREATE TABLE zz_edit.zz_anew (\
         id int NOT NULL CONSTRAINT zz_anew_pk PRIMARY KEY, name nvarchar(20) NULL, twice AS (id * 2), \
         seen AS (GETDATE()), tag AS (NEWID()), age AS (CAST(DATEDIFF(s, '2026-01-01', GETDATE()) AS float)))",
    "INSERT INTO zz_edit.zz_anew (id, name) VALUES (1, N'a'), (2, N'b')",
    "CREATE TABLE zz_edit.zz_masked (\
         id int NOT NULL CONSTRAINT zz_masked_pk PRIMARY KEY, \
         name nvarchar(20) MASKED WITH (FUNCTION = 'default()') NULL, \
         n int MASKED WITH (FUNCTION = 'random(1, 100000)') NULL, plain nvarchar(20) NULL, \
         loud AS (name + N'!'))",
    "INSERT INTO zz_edit.zz_masked VALUES (1, N'real', 5, N'a'), (2, N'real', 5, N'b')",
];

/// Drops what the tests make, when there.
const DROP: &str = "IF OBJECT_ID(N'zz_edit.zz_hist', N'U') IS NOT NULL \
         ALTER TABLE zz_edit.zz_hist SET (SYSTEM_VERSIONING = OFF); \
     DROP VIEW IF EXISTS zz_edit.zz_view; \
     DROP TABLE IF EXISTS zz_edit.zz_keyed, zz_edit.zz_unique, zz_edit.zz_nullable, zz_edit.zz_loose, zz_edit.zz_twins, \
         zz_edit.zz_audited, zz_edit.zz_log, zz_edit.zz_hist, zz_edit.zz_hist_history, zz_edit.zz_pages, \
         zz_edit.zz_sized, zz_edit.zz_dated, zz_edit.zz_coded, zz_edit.zz_coded_key, zz_edit.zz_server_pages, zz_edit.zz_twin, zz_edit.zz_moment, zz_edit.zz_moments, zz_edit.zz_anew, zz_edit.zz_masked, zz_edit.zz_any, zz_edit.zz_vector, \
         zz_edit.zz_many_child, zz_edit.zz_many, zz_edit.zz_tpl_keyed, zz_edit.zz_tpl_loose; \
     DROP TYPE IF EXISTS zz_edit.zz_code; \
     DROP TYPE IF EXISTS zz_edit.zz_short; \
     IF SCHEMA_ID(N'zz_edit') IS NOT NULL EXEC (N'DROP SCHEMA zz_edit')";

/// What a test works with: the fixture made, a query session that reads and applies, the key
/// metadata read after the fixture was made, and a metadata session for structures.
struct Edits {
    q: Query,
    meta: Session,
    meta_rx: UnboundedReceiver<DbEvent>,
    catalog: KeyCatalog,
}

impl Edits {
    async fn open(url: &str) -> Self {
        let mut q = Query::open(url).await;
        q.run(DROP).await;
        for sql in FIXTURE {
            q.run(sql).await;
        }
        drop(q);
        Self::on(url).await
    }

    /// On what is there already.
    async fn on(url: &str) -> Self {
        let q = Query::open(url).await;
        let (meta, mut meta_rx) = open(url, SessionRole::Meta).await;
        let catalog = loop {
            if let DbEvent::Keys(keys) = next(&mut meta_rx).await {
                break keys.expect("the keys");
            }
        };
        Self { q, meta, meta_rx, catalog }
    }

    async fn structure(&mut self, table: &str) -> TableStructure {
        self.meta.send(DbCommand::LoadStructure { schema: "zz_edit".into(), table: table.into() });
        loop {
            if let DbEvent::Structure { result, .. } = next(&mut self.meta_rx).await {
                return *result.expect("the structure");
            }
        }
    }

    /// The edit target of the rows `sql` reads of `table`, with them, or why it has none.
    async fn target(&mut self, table: &str, sql: &str) -> Result<(EditTarget, Vec<Vec<Cell>>), ReadOnly> {
        let (columns, rows) = self.q.rows(sql).await;
        let source = edit::source(D, Some(&self.catalog), &columns, sql)?;
        let s = self.structure(table).await;
        let mut t = source.target(&s, &edit::Mssql)?;
        let Fact::Known(rules) = EngineId::SqlServer.spec().edit else { panic!("SQL Server takes edits") };
        t.choice_on(rules.duplicates_choice(None, None, EditFormat::Mssql), EditFormat::Mssql);
        Ok((t, rows))
    }

    /// The steps of batch `b` on target `t`, the rows found by their values counted first.
    async fn steps(&mut self, t: &EditTarget, b: &EditBatch) -> Result<Vec<Step>, PlanError> {
        self.steps_of(t, b, &|_, _| true).await
    }

    /// [`Edits::steps`] with the values that were read whole.
    async fn steps_of(
        &mut self,
        t: &EditTarget,
        b: &EditBatch,
        whole: &dyn Fn(usize, usize) -> bool,
    ) -> Result<Vec<Step>, PlanError> {
        let mut matches = BTreeMap::new();
        for (row, sql) in count_statements(t, b, &edit::Mssql, whole)? {
            matches.insert(row, self.q.count(&sql).await);
        }
        let choices: BTreeMap<usize, Choice> = BTreeMap::new();
        let invalid: BTreeSet<(Origin, usize)> = BTreeSet::new();
        let facts = Facts {
            class: &|_, _, _| None,
            whole,
            matches: &matches,
            choices: &choices,
            invalid: &invalid,
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        edit::plan(t, b, &edit::Mssql, &facts).map(|p| p.steps)
    }

    /// The names of the columns that the plan of `b` leaves unchecked.
    fn unchecked(&self, t: &EditTarget, b: &EditBatch) -> Vec<(String, edit::Unchecked)> {
        let none = BTreeMap::new();
        let facts = Facts {
            class: &|_, _, _| None,
            whole: &|_, _| true,
            matches: &none,
            choices: &BTreeMap::new(),
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        let plan = edit::plan(t, b, &edit::Mssql, &facts).expect("a plan");
        let name = |c: usize| t.columns[c].as_ref().expect("a column of the table").column.name.clone();
        plan.unchecked.into_iter().map(|(c, why)| (name(c), why)).collect()
    }
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

/// The count of each step of `steps` as `applied` gives them, but the read of the table's
/// triggers, which must have found none.
fn counted(steps: &[Step], applied: &[AppliedStep]) -> Vec<u64> {
    assert_eq!(steps.len(), applied.len(), "{applied:?}");
    let (reads, counts): (Vec<_>, Vec<_>) = steps.iter().zip(applied).partition(|(s, _)| s.expect == Expect::Triggers);
    assert_eq!(reads.len(), 1, "one read of the table's triggers: {steps:#?}");
    assert!(reads.iter().all(|(_, a)| a.count == 0), "{applied:?}");
    counts.into_iter().map(|(_, a)| a.count).collect()
}

/// Runs `body` with the fixture made, and drops the fixture after, whatever `body` came to: on
/// a session of its own, once the test's sessions closed (the server rolls back what they left).
async fn with_fixture(test: &str, body: impl AsyncFnOnce(&mut Edits, &str)) {
    let Some(url) = url(test) else { return };
    let _serial = SERIAL.lock().await;
    let mut e = Edits::open(&url).await;
    let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(body(&mut e, &url))).await;
    drop(e);
    Query::open(&url).await.run(DROP).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// How a row is found: by the primary key, else by a unique key of `NOT NULL` columns, else by
/// its values; a unique key on a column that takes NULL is no key; a view, a table of another
/// database, a table with a trigger and a read with a lock hint are not edited.
#[tokio::test]
async fn a_row_is_found_by_a_key_or_its_values_and_some_rows_not_at_all() {
    with_fixture("a_row_is_found_by_a_key_or_its_values_and_some_rows_not_at_all", async |e, _| {
        let (t, _) = e.target("zz_keyed", "SELECT * FROM zz_edit.zz_keyed").await.unwrap();
        assert_eq!(t.identity, Identity::Key { primary: true, columns: vec![0] });
        let (t, _) = e.target("zz_unique", "SELECT n, code FROM [zz_edit].[zz_unique]").await.unwrap();
        assert_eq!(t.identity, Identity::Key { primary: false, columns: vec![1] });
        let (t, _) = e.target("zz_nullable", "SELECT * FROM zz_edit.zz_nullable").await.unwrap();
        assert!(matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[0, 1]), "{:?}", t.identity);
        // A float does not compare exactly: left out of the values.
        let (t, _) = e.target("zz_loose", "SELECT * FROM zz_edit.zz_loose").await.unwrap();
        assert!(matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[0, 1]), "{:?}", t.identity);
        let view = e.target("zz_view", "SELECT * FROM zz_edit.zz_view").await;
        assert!(matches!(view, Err(ReadOnly::Source(_))), "{view:?}");
        let triggered = e.target("zz_audited", "SELECT * FROM zz_edit.zz_audited").await;
        assert_eq!(triggered.err(), Some(ReadOnly::Triggers));
        // The wire names no table: a result the server does not describe has no origins.
        let (columns, _) = e.q.rows("SELECT * FROM zz_edit.zz_keyed WITH (NOLOCK)").await;
        assert!(columns.iter().all(|c| c.origin.is_none()), "{columns:?}");
        let db = e.q.one("SELECT DB_NAME()").await.unwrap();
        let (columns, _) = e.q.rows(&format!("SELECT id FROM [{db}].zz_edit.zz_keyed")).await;
        assert!(columns.iter().all(|c| c.origin.is_none()), "{columns:?}");
    })
    .await;
}

/// What each column takes: an identity, a computed column and a `rowversion` are set by the
/// server, a CLR type is never written; a new row leaves them out, and a temporal table's
/// hidden period columns need no value.
#[tokio::test]
async fn columns_the_server_sets_or_shows_in_a_form_of_its_own_are_not_written() {
    with_fixture("columns_the_server_sets_or_shows_in_a_form_of_its_own_are_not_written", async |e, _| {
        let (t, _) = e.target("zz_keyed", "SELECT * FROM zz_edit.zz_keyed").await.unwrap();
        let at = |name: &str| t.columns.iter().position(|c| c.as_ref().is_some_and(|c| c.column.name == name)).unwrap();
        assert_eq!(t.allows(at("id"), W::Update).err(), Some(ColumnReason::IdentityAlways));
        assert_eq!(t.allows(at("half"), W::Update).err(), Some(ColumnReason::Generated));
        assert_eq!(t.allows(at("stamp"), W::Update).err(), Some(ColumnReason::Generated));
        assert_eq!(t.allows(at("stamp"), W::Insert).err(), Some(ColumnReason::Generated));
        assert_eq!(t.allows(at("shape"), W::Update).err(), Some(ColumnReason::Opaque));
        assert!(t.allows(at("name"), W::Update).is_ok());
        let (t, _) = e.target("zz_hist", "SELECT * FROM zz_edit.zz_hist").await.unwrap();
        assert!(t.unshown_required.is_empty(), "{:?}", t.unshown_required);
        let mut b = EditBatch::new();
        b.add(0, None, vec![text("2"), text("20")]);
        let steps = e.steps(&t, &b).await.unwrap();
        assert_eq!(steps.iter().filter(|s| matches!(s.expect, Expect::Affected(_))).count(), 1);
        e.q.apply(steps).await.unwrap();
        assert_eq!(
            e.q.one("SELECT CAST(v AS nvarchar(10)) FROM zz_edit.zz_hist WHERE id = 2").await.as_deref(),
            Some("20")
        );
    })
    .await;
}

/// An update, a delete and new rows by the primary key, in one transaction: the server numbers
/// the identity and sets the `rowversion`; dates and times (`T` between them), bytes and text
/// are written as they were shown, and found again as they were read.
#[tokio::test]
async fn an_edit_by_the_primary_key_updates_deletes_and_inserts() {
    with_fixture("an_edit_by_the_primary_key_updates_deletes_and_inserts", async |e, _| {
        let sql = "SELECT id, name, code, at, total, small, zoned, raw FROM zz_edit.zz_keyed ORDER BY id";
        let (t, rows) = e.target("zz_keyed", sql).await.unwrap();
        let orig = |r: usize| rows[r].clone();
        let stamp = e.q.one("SELECT stamp FROM zz_edit.zz_keyed WHERE id = 1").await;
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("it's ünï"), orig);
        b.set(&[(0, 3)], &text("2026-03-04 05:06:07.123"), orig);
        b.set(&[(2, 5)], &text("2026-03-04 05:06:00"), orig);
        b.set(&[(2, 6)], &text("2026-03-04 05:06:07.123+09:00"), orig);
        b.set(&[(2, 7)], &text("0x00FF"), orig);
        b.delete(&[1], orig);
        b.add(
            3,
            None,
            vec![
                Value::Default,
                text("four"),
                text("d"),
                Value::Null,
                Value::Default,
                Value::Null,
                Value::Null,
                Value::Null,
            ],
        );
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        let (_, rows) =
            e.q.rows("SELECT id, name, CONVERT(nvarchar(30), at, 126), total FROM zz_edit.zz_keyed ORDER BY id").await;
        let got: Vec<Vec<Cell>> = rows;
        assert_eq!(got.len(), 3);
        assert_eq!(
            got[0],
            vec![
                Some("1".into()),
                Some("it's ünï".into()),
                Some("2026-03-04T05:06:07.123".into()),
                Some("1.50".into())
            ]
        );
        assert_eq!(got[1][0].as_deref(), Some("3"));
        assert_eq!(got[2], vec![Some("4".into()), Some("four".into()), None, Some("0.00".into())]);
        let after = e.q.one("SELECT stamp FROM zz_edit.zz_keyed WHERE id = 1").await;
        assert_ne!(stamp, after, "the server set the rowversion");
        let (_, rows) = e.q.rows("SELECT small, zoned, raw FROM zz_edit.zz_keyed WHERE id = 3").await;
        let want = ["2026-03-04 05:06:00", "2026-03-04 05:06:07.123+09:00", "0x00FF"];
        assert_eq!(rows, vec![want.iter().map(|v| Some(v.to_string())).collect::<Vec<Cell>>()]);
        // Found again by the values as read (id 3 is the second row now): the changed ones are
        // checked too.
        let (t, rows) = e.target("zz_keyed", sql).await.unwrap();
        let mut b = EditBatch::new();
        for c in [5, 6, 7] {
            b.set(&[(1, c)], &Value::Null, |r| rows[r].clone());
        }
        let steps = e.steps(&t, &b).await.unwrap();
        assert_eq!(steps.len(), 3, "a check, the read of the triggers, an update: {steps:#?}");
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
    })
    .await;
}

/// A date is written as a typed literal, `CAST(N'2026-01-02' AS date)`, as a copy as SQL writes
/// it, in every statement of an edit: the count and the condition of a row found by its values,
/// a value set, and a new row (as a clone or a paste of the grid adds). Run under
/// `SET LANGUAGE British`, each is the day it was.
#[tokio::test]
async fn a_date_is_written_as_a_typed_literal_in_every_statement() {
    with_fixture("a_date_is_written_as_a_typed_literal_in_every_statement", async |e, _| {
        let (t, rows) = e.target("zz_dated", "SELECT d, n FROM zz_edit.zz_dated ORDER BY n").await.unwrap();
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("10"), orig);
        b.set(&[(1, 0)], &text("2026-01-14"), orig);
        b.add(2, None, vec![text("2026-02-03"), text("3")]);
        e.q.run("SET LANGUAGE British").await;
        let steps = e.steps(&t, &b).await.unwrap();
        let sql: Vec<&str> = steps.iter().map(|s| &*s.sql).collect();
        for day in ["2026-01-02", "2026-01-13", "2026-01-14", "2026-02-03"] {
            let typed = format!("CAST(N'{day}' AS date)");
            assert!(sql.iter().any(|s| s.contains(&typed)), "{typed} in {sql:#?}");
        }
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        e.q.run("SET LANGUAGE us_english").await;
        let (_, rows) = e.q.rows("SELECT CONVERT(varchar(10), d, 23), n FROM zz_edit.zz_dated ORDER BY n").await;
        let got: Vec<String> = rows
            .iter()
            .map(|r| r.iter().map(|v| v.as_deref().unwrap_or("NULL")).collect::<Vec<_>>().join(" | "))
            .collect();
        assert_eq!(got, ["2026-01-14 | 2", "2026-02-03 | 3", "2026-01-02 | 10"]);
    })
    .await;
}

/// A value for an identity column of a new row is refused by the server (`IDENTITY_INSERT` is
/// off), and nothing of the Apply is kept.
#[tokio::test]
async fn an_identity_given_a_value_writes_nothing() {
    with_fixture("an_identity_given_a_value_writes_nothing", async |e, _| {
        let (t, rows) = e.target("zz_keyed", "SELECT id, name FROM zz_edit.zz_keyed ORDER BY id").await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("changed"), |r| rows[r].clone());
        b.add(3, None, vec![text("99"), text("x")]);
        let steps = e.steps(&t, &b).await.unwrap();
        let failed = e.q.apply(steps).await.unwrap_err();
        // The insert, after the check, the read of the table's triggers and the update.
        assert!(
            matches!(failed, ApplyFailure { step: Some(3), why: ApplyError::Db(DbError::Server(_)) }),
            "{failed:?}"
        );
        assert_eq!(e.q.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("one"));
        assert_eq!(e.q.one("SELECT CAST(COUNT(*) AS nvarchar(10)) FROM zz_edit.zz_keyed").await.as_deref(), Some("3"));
    })
    .await;
}

/// A row another session changed since it was read writes nothing (the check finds no row),
/// and a failure after a write rolls the whole Apply back.
#[tokio::test]
async fn a_changed_row_or_a_later_failure_writes_nothing() {
    with_fixture("a_changed_row_or_a_later_failure_writes_nothing", async |e, url| {
        let sql = "SELECT id, name, total FROM zz_edit.zz_keyed ORDER BY id";
        let (t, rows) = e.target("zz_keyed", sql).await.unwrap();
        let orig = |r: usize| rows[r].clone();
        let mut other = Query::open(url).await;
        other.run("UPDATE zz_edit.zz_keyed SET name = N'elsewhere' WHERE id = 2").await;
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), orig);
        b.set(&[(1, 1)], &text("mine too"), orig);
        let steps = e.steps(&t, &b).await.unwrap();
        let failed = e.q.apply(steps).await.unwrap_err();
        assert_eq!(failed, ApplyFailure { step: Some(1), why: ApplyError::Count { got: 0 } });
        assert_eq!(e.q.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("one"));
        // Row 1 written, then row 3 refused by its check constraint (after the two checks and the
        // read of the table's triggers): row 1 is not kept.
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), orig);
        b.set(&[(2, 2)], &text("-1.00"), orig);
        let steps = e.steps(&t, &b).await.unwrap();
        let failed = e.q.apply(steps).await.unwrap_err();
        assert!(
            matches!(failed, ApplyFailure { step: Some(4), why: ApplyError::Db(DbError::Server(_)) }),
            "{failed:?}"
        );
        assert_eq!(e.q.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("one"));
        assert_eq!(e.q.one("SELECT CAST(@@TRANCOUNT AS nvarchar(10))").await.as_deref(), Some("0"));
    })
    .await;
}

/// A row another session holds fails the Apply at once (no wait: `LockBusy`, not a lock wait),
/// nothing is written, and the session's own lock wait and counts are as they were after it.
#[tokio::test]
async fn a_row_another_session_holds_fails_at_once() {
    with_fixture("a_row_another_session_holds_fails_at_once", async |e, url| {
        let (t, rows) = e.target("zz_keyed", "SELECT id, name FROM zz_edit.zz_keyed ORDER BY id").await.unwrap();
        e.q.run("SET LOCK_TIMEOUT 5000").await;
        e.q.run("SET NOCOUNT ON").await;
        let mut other = Query::open(url).await;
        other.run("BEGIN TRANSACTION").await;
        other.run("UPDATE zz_edit.zz_keyed SET total = total WHERE id = 1").await;
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        let start = Instant::now();
        let failed = e.q.apply(steps.clone()).await.unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        assert!(
            matches!(failed, ApplyFailure { step: Some(0), why: ApplyError::Db(DbError::LockBusy(_)) }),
            "{failed:?}"
        );
        other.run("ROLLBACK").await;
        let settings = "SELECT CONCAT(@@LOCK_TIMEOUT, N' ', @@OPTIONS & 512, N' ', @@TRANCOUNT)";
        assert_eq!(e.q.one(settings).await.as_deref(), Some("5000 512 0"));
        // Free again, the same steps apply with the session's counts off.
        e.q.apply(steps).await.unwrap();
        assert_eq!(e.q.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("mine"));
        assert_eq!(e.q.one(settings).await.as_deref(), Some("5000 512 0"));
    })
    .await;
}

/// The check takes an update lock on the row it reads, held to the transaction's end: another
/// session still reads the row, but cannot lock it for an update; the next row stays free.
#[tokio::test]
async fn the_check_locks_its_row_for_an_update() {
    with_fixture("the_check_locks_its_row_for_an_update", async |e, url| {
        let (t, rows) = e.target("zz_keyed", "SELECT id, name FROM zz_edit.zz_keyed ORDER BY id").await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.run("BEGIN TRANSACTION").await;
        let (_, got) = e.q.rows(&steps[0].sql).await;
        assert_eq!(got.len(), 1);
        let mut other = Query::open(url).await;
        other.run("SET LOCK_TIMEOUT 0").await;
        assert_eq!(other.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("one"));
        let locked = other.try_run("SELECT name FROM zz_edit.zz_keyed WITH (UPDLOCK) WHERE id = 1").await;
        assert!(matches!(locked, Err(DbError::LockBusy(_))), "{locked:?}");
        other.run("SELECT name FROM zz_edit.zz_keyed WITH (UPDLOCK) WHERE id = 2").await;
        e.q.run("ROLLBACK").await;
        other.run("SELECT name FROM zz_edit.zz_keyed WITH (UPDLOCK) WHERE id = 1").await;
    })
    .await;
}

/// Rows without a key are found by their values, compared exactly: a case-insensitive column
/// finds `'a'`, never `'A'` nor `'a '`. A row that matches several is refused: they may differ
/// in a column not shown or not compared exactly, and rows the same in every column are not
/// offered one or all.
#[tokio::test]
async fn rows_found_by_their_values_compare_exactly() {
    with_fixture("rows_found_by_their_values_compare_exactly", async |e, _| {
        let (t, rows) = e.target("zz_loose", "SELECT code, n FROM zz_edit.zz_loose ORDER BY code, n").await.unwrap();
        let at = rows.iter().position(|r| r[0].as_deref() == Some("a")).unwrap();
        let mut b = EditBatch::new();
        b.set(&[(at, 1)], &text("2"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.apply(steps).await.unwrap();
        let (_, changed) =
            e.q.rows("SELECT code, CAST(DATALENGTH(code) AS nvarchar(5)) FROM zz_edit.zz_loose WHERE n = 2").await;
        assert_eq!(changed, vec![vec![Some("a".into()), Some("1".into())]]);
        let twice = rows.iter().position(|r| r[0].as_deref() == Some("b")).unwrap();
        let mut b = EditBatch::new();
        b.set(&[(twice, 1)], &text("6"), |r| rows[r].clone());
        let refused = e.steps(&t, &b).await.unwrap_err();
        assert_eq!(refused, PlanError::Ambiguous { row: twice, matches: 2 });
        let (t, rows) = e.target("zz_twins", "SELECT * FROM zz_edit.zz_twins").await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("6"), |r| rows[r].clone());
        let refused = e.steps(&t, &b).await.unwrap_err();
        assert_eq!(refused, PlanError::Withheld { row: 0, matches: 2, why: Why::NotBuilt });
    })
    .await;
}

/// One or all of identical rows is not offered here yet, but a read of the table's columns
/// among an Apply's steps is compared as on the other engines: the names the server lists for
/// the table its name reaches (a `#` temporary table never takes a schema's name), exactly those
/// it must list, else nothing is applied.
#[tokio::test]
async fn a_read_of_the_tables_columns_must_list_exactly_those_expected() {
    with_fixture("a_read_of_the_tables_columns_must_list_exactly_those_expected", async |e, _| {
        let (t, _) = e.target("zz_twins", "SELECT * FROM zz_edit.zz_twins").await.unwrap();
        let read = edit::Mssql.columns(&t.table);
        assert_eq!(read, "SELECT * FROM [zz_edit].[zz_twins] WHERE 1 = 0");
        let step = |sql: &str, expect: Expect| Step {
            sql: sql.into(),
            expect,
            origin: Origin::Row(0),
            one: false,
            alone: false,
            joins: None,
        };
        let steps = |listed: &[&str]| {
            vec![
                step(
                    "SELECT 1 FROM [zz_edit].[zz_twins] WITH (UPDLOCK, ROWLOCK) WHERE [code] = 'b' AND [n] = 5",
                    Expect::Rows(2),
                ),
                step(&read, Expect::Columns(listed.iter().map(|c| c.to_string()).collect())),
                step("UPDATE [zz_edit].[zz_twins] SET [n] = 6 WHERE [code] = 'b' AND [n] = 5", Expect::Affected(2)),
            ]
        };
        let got = e.q.apply(steps(&["code", "n", "extra"])).await;
        let listed = ApplyError::Columns { got: vec!["code".into(), "n".into()] };
        assert_eq!(got.map(|done| done.len()), Err(ApplyFailure { step: Some(1), why: listed }));
        assert_eq!(e.q.one("SELECT CAST(SUM(n) AS nvarchar(10)) FROM zz_edit.zz_twins").await.as_deref(), Some("10"));
        let applied = e.q.apply(steps(&["n", "code"])).await.unwrap();
        assert_eq!(applied.iter().map(|a| a.count).collect::<Vec<_>>(), [2, 0, 2]);
        assert_eq!(e.q.one("SELECT CAST(SUM(n) AS nvarchar(10)) FROM zz_edit.zz_twins").await.as_deref(), Some("12"));
    })
    .await;
}

/// Inside the user's transaction nothing is sent: an error the server ends the batch for would
/// roll all of it back.
#[tokio::test]
async fn an_apply_inside_the_users_transaction_is_refused() {
    with_fixture("an_apply_inside_the_users_transaction_is_refused", async |e, _| {
        let (t, rows) = e.target("zz_keyed", "SELECT id, name FROM zz_edit.zz_keyed ORDER BY id").await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.run("BEGIN TRANSACTION").await;
        let failed = e.q.apply(steps).await.unwrap_err();
        assert_eq!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::TxWouldRollBack) });
        e.q.run("ROLLBACK").await;
        assert_eq!(e.q.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("one"));
    })
    .await;
}

/// Under manual commit (`ApplyTx::Keep`) with no transaction open, the Apply's transaction is
/// left open for the user and said open as a run's first write is; a rollback undoes it. With
/// one open it is refused, as any Apply is.
#[tokio::test]
async fn an_apply_under_manual_commit_leaves_its_transaction_open() {
    with_fixture("an_apply_under_manual_commit_leaves_its_transaction_open", async |e, _| {
        let (t, rows) = e.target("zz_keyed", "SELECT id, name FROM zz_edit.zz_keyed ORDER BY id").await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        let keep = ApplyTx::Keep { idle_timeout: None };
        let id = e.q.id();
        e.q.session.send(DbCommand::ApplyEdits { id, steps: steps.clone(), tx: keep });
        let mut said = Vec::new();
        loop {
            match next(&mut e.q.rx).await {
                DbEvent::Applied { result, .. } => said.push(format!("applied {}", result.is_ok())),
                DbEvent::ManualBegun { index, .. } => said.push(format!("begun {index}")),
                DbEvent::Block(open) => {
                    said.push(format!("block {open}"));
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(said, ["applied true", "begun 0", "block true"]);
        assert_eq!(
            e.q.one("SELECT CONCAT(@@TRANCOUNT, N' ', name) FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(),
            Some("1 mine")
        );
        // Another Apply inside it: refused.
        let failed = e.q.apply(steps).await.unwrap_err();
        assert_eq!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::TxWouldRollBack) });
        let id = e.q.id();
        e.q.session.send(DbCommand::EndTx { id, commit: false });
        loop {
            if let DbEvent::TxEnded { id: got, .. } = next(&mut e.q.rx).await {
                assert_eq!(got, id);
                break;
            }
        }
        assert_eq!(
            e.q.one("SELECT CONCAT(@@TRANCOUNT, N' ', name) FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(),
            Some("0 one")
        );
    })
    .await;
}

/// A session with implicit transactions on: the Apply's own transaction is the only one it
/// opens, its commit keeps the changes, and the option is on again after it.
#[tokio::test]
async fn an_apply_commits_under_implicit_transactions() {
    with_fixture("an_apply_commits_under_implicit_transactions", async |e, url| {
        e.q.run("SET IMPLICIT_TRANSACTIONS ON").await;
        // The read opens a transaction of its own: ended before the Apply.
        let (t, rows) = e.target("zz_keyed", "SELECT id, name FROM zz_edit.zz_keyed ORDER BY id").await.unwrap();
        e.q.run("COMMIT").await;
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("mine"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.apply(steps).await.unwrap();
        let settings = "SELECT CONCAT(@@TRANCOUNT, N' ', @@OPTIONS & 2)";
        assert_eq!(e.q.one(settings).await.as_deref(), Some("0 2"));
        let mut other = Query::open(url).await;
        other.run("SET LOCK_TIMEOUT 0").await;
        assert_eq!(other.one("SELECT name FROM zz_edit.zz_keyed WHERE id = 1").await.as_deref(), Some("mine"));
    })
    .await;
}

/// Text outside ASCII in a column of a code page is taken where the column's code page gives back
/// each character (a `_UTF8` collation every one, Latin1 `\u{e9}` and `\u{20ac}`, Korean Hangul,
/// Chinese with private use, the DOS code pages' letters and box drawing), written, and held by
/// the server as typed. Where it does not (Hangul in Latin1, `\u{e9}` in Korean, a type of the
/// user's over varchar, a glyph 437 stores as a control byte), it is refused before anything is
/// sent, naming the character: written by hand, the server stores it otherwise and says
/// nothing. A Unicode column takes anything.
#[tokio::test]
async fn text_outside_ascii_is_taken_where_the_columns_code_page_keeps_it() {
    with_fixture("text_outside_ascii_is_taken_where_the_columns_code_page_keeps_it", async |e, _| {
        let sql = "SELECT id, utf8, latin, korean, chinese, alias, uni, taiwan, dos, west \
             FROM zz_edit.zz_pages ORDER BY id";
        let (t, rows) = e.target("zz_pages", sql).await.unwrap();
        let col = |i: usize| t.columns[i].clone().expect("a column of the table");
        let pages: Vec<Option<String>> = (1..10).map(|i| col(i).column.collation.and_then(|k| k.charset)).collect();
        let want = [
            Some("65001"),
            Some("1252"),
            Some("949"),
            Some("936"),
            Some("1252"),
            None,
            Some("950"),
            Some("437"),
            Some("850"),
        ];
        assert_eq!(pages, want.map(|p| p.map(str::to_string)));
        let check = |i: usize, v: &str| edit::check_input(D, &col(i), v);
        let taken = [
            (1, "caf\u{e9} \u{d55c}\u{ae00} \u{1f600}"),
            (2, "caf\u{e9} \u{20ac}5"),
            (3, "\u{d55c}\u{ae00} \u{ac12}"),
            (4, "\u{4e2d}\u{6587}\u{20ac}\u{e76c}"),
            (5, "na\u{ef}ve"),
            (6, "\u{d55c}\u{ae00} caf\u{e9} \u{1f600}"),
            (7, "\u{f266}\u{2593}"),
            (8, "\u{bd}\u{256c}"),
            (9, "\u{d8}\u{f8}"),
        ];
        for (c, v) in taken {
            assert_eq!(check(c, v), Ok(()), "column {c}: {v:?}");
        }
        let lacks = |character: char, code_page: u32| Err(edit::Invalid::NotInCodePage { character, code_page });
        assert_eq!(check(2, "\u{d55c}\u{ae00}"), lacks('\u{d55c}', 1252));
        assert_eq!(check(2, "\u{101}"), lacks('\u{101}', 1252));
        assert_eq!(check(3, "caf\u{e9}"), lacks('\u{e9}', 949));
        assert_eq!(check(5, "\u{d55c}"), lacks('\u{d55c}', 1252));
        assert_eq!(check(4, "\u{4e2d}\u{fe10}"), lacks('\u{fe10}', 936));
        assert_eq!(check(7, "\u{e01}"), lacks('\u{e01}', 950));
        assert_eq!(check(8, "\u{2302}"), lacks('\u{2302}', 437));
        assert_eq!(check(9, "\u{3b1}"), lacks('\u{3b1}', 850));
        assert_eq!(check(1, &"\u{d55c}".repeat(7)), Err(edit::Invalid::TooManyBytes { max: 20 }));
        // Written by the app and read back as the app reads them.
        let mut b = EditBatch::new();
        for (c, v) in taken {
            b.set(&[(0, c)], &text(v), |r| rows[r].clone());
        }
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        // The server's own text of each: a code page's column as the server converts it.
        let held = "SELECT id, utf8, latin, korean, CAST(chinese AS nvarchar(20)), alias, uni, \
             CAST(taiwan AS nvarchar(20)), CAST(dos AS nvarchar(20)), CAST(west AS nvarchar(20)) \
             FROM zz_edit.zz_pages ORDER BY id";
        let (_, got) = e.q.rows(held).await;
        let row: Vec<Cell> =
            std::iter::once(Some("1".to_string())).chain(taken.map(|(_, v)| Some(v.to_string()))).collect();
        assert_eq!(got[0], row);
        // What the check refuses, the server would change without a word.
        e.q.run(
            "UPDATE zz_edit.zz_pages SET latin = N'\u{d55c}\u{ae00}', korean = N'caf\u{e9}', \
             alias = N'\u{101}\u{d55c}', chinese = N'\u{fe10}', dos = N'\u{2302}\u{263a}' WHERE id = 2",
        )
        .await;
        let changed = "SELECT latin, korean, alias, CAST(chinese AS nvarchar(20)), CAST(dos AS nvarchar(20)) \
             FROM zz_edit.zz_pages WHERE id = 2";
        let (_, got) = e.q.rows(changed).await;
        let got: Vec<Option<&str>> = got[0].iter().map(|v| v.as_deref()).collect();
        assert_eq!(got[..3], [Some("??"), Some("cafe"), Some("a?")]);
        assert_ne!(got[3], Some("\u{fe10}"));
        assert_eq!(got[4], Some("\u{7f}\u{1}"), "stored as the control bytes");
    })
    .await;
}

/// A value longer than a sized column holds is refused at the cell, before anything is sent:
/// `nvarchar(n)` and `nchar(n)` count UTF-16 code units (an emoji takes two), `binary(n)` and
/// `varbinary(n)` count bytes, and a type of the user's counts as the type it is over, which the
/// structure names. The server refuses such a value too, but only once the Apply runs, with no
/// cell marked. What fits is written and read back as typed; `nvarchar(max)` has no limit.
#[tokio::test]
async fn a_value_longer_than_its_column_holds_is_refused_at_the_cell() {
    with_fixture("a_value_longer_than_its_column_holds_is_refused_at_the_cell", async |e, _| {
        let sql = "SELECT id, nv, nc, vb, b, alias, v, big FROM zz_edit.zz_sized ORDER BY id";
        let (t, rows) = e.target("zz_sized", sql).await.unwrap();
        let col = |i: usize| t.columns[i].clone().expect("a column of the table");
        let bases: Vec<Option<String>> = (1..8).map(|i| col(i).column.base_type).collect();
        assert_eq!(bases, [None, None, None, None, Some("nvarchar(2)".to_string()), None, None]);
        let check = |i: usize, v: &str| edit::check_input(D, &col(i), v);
        let units = Err(edit::Invalid::TooManyUnits { max: 2 });
        let bytes = Err(edit::Invalid::BytesTooLong { max: 2 });
        assert_eq!(check(1, "\u{1f600}a"), units, "nvarchar(2)");
        assert_eq!(check(2, "\u{1f600}a"), units, "nchar(2)");
        assert_eq!(check(3, "0x010203"), bytes, "varbinary(2)");
        assert_eq!(check(4, "0x010203"), bytes, "binary(2)");
        assert_eq!(check(5, "\u{1f600}a"), units, "a type of the user's over nvarchar(2)");
        assert_eq!(check(6, "abc"), Err(edit::Invalid::TooLong { max: 2 }), "varchar(2)");
        let long = "\u{1f600}".repeat(5000);
        let fits = [
            (1, "\u{1f600}"),
            (2, "\u{1f600}"),
            (3, "0x0102"),
            (4, "0x0102"),
            (5, "\u{1f600}"),
            (6, "ab"),
            (7, long.as_str()),
        ];
        for (c, v) in fits {
            assert_eq!(check(c, v), Ok(()), "column {c}");
        }
        // What the check refuses, the server refuses too, but only once the Apply runs.
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("\u{1f600}a"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        let failed = e.q.apply(steps).await.unwrap_err();
        assert!(
            matches!(&failed, ApplyFailure { why: ApplyError::Db(DbError::Server(m)), .. } if m.text.contains("truncated")),
            "{failed:?}"
        );
        assert_eq!(e.q.one("SELECT nv FROM zz_edit.zz_sized WHERE id = 1").await, None);
        // What fits is written and read back as typed.
        let mut b = EditBatch::new();
        for (c, v) in fits {
            b.set(&[(0, c)], &text(v), |r| rows[r].clone());
        }
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.apply(steps).await.unwrap();
        let (_, got) = e.q.rows(sql).await;
        let row: Vec<Cell> =
            std::iter::once(Some("1".to_string())).chain(fits.map(|(_, v)| Some(v.to_string()))).collect();
        assert_eq!(got[0], row);
    })
    .await;
}

/// With `ANSI_WARNINGS` off in the session, the server stores a value too long for its column
/// cut and says nothing (the Apply reported success, and `abc` was stored as `ab`): an Apply is
/// refused before anything is sent, and the setting is left as the user set it. Once it is on
/// again, the Apply runs.
#[tokio::test]
async fn an_apply_under_ansi_warnings_off_sends_nothing() {
    with_fixture("an_apply_under_ansi_warnings_off_sends_nothing", async |e, _| {
        let sql = "SELECT id, nv FROM zz_edit.zz_sized ORDER BY id";
        let (t, rows) = e.target("zz_sized", sql).await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("abc"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.run("SET ANSI_WARNINGS OFF").await;
        let failed = e.q.apply(steps).await.unwrap_err();
        assert_eq!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::ApplyAnsiWarningsOff) });
        assert_eq!(e.q.one("SELECT nv FROM zz_edit.zz_sized WHERE id = 1").await, None, "nothing written");
        let warnings = "SELECT CAST(@@OPTIONS & 8 AS nvarchar(5))";
        assert_eq!(e.q.one(warnings).await.as_deref(), Some("0"), "left as the user set it");
        e.q.run("SET ANSI_WARNINGS ON").await;
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("ab"), |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        e.q.apply(steps).await.unwrap();
        assert_eq!(e.q.one("SELECT nv FROM zz_edit.zz_sized WHERE id = 1").await.as_deref(), Some("ab"));
        assert_eq!(e.q.one(warnings).await.as_deref(), Some("8"));
    })
    .await;
}

/// A row is found by the text of a `char` or `varchar` column whatever its code page: a `_UTF8`
/// column, a Korean one (949) and a Cyrillic one (1251) hold characters outside 1252, which the
/// binary comparison would turn to `?` and match no row. A row whose text is a literal `?` next
/// to them is found alone, and only the rows edited change.
#[tokio::test]
async fn a_row_is_found_by_text_outside_code_page_1252() {
    with_fixture("a_row_is_found_by_text_outside_code_page_1252", async |e, _| {
        // Found by its values: every column takes part.
        let sql = "SELECT utf8, korean, fixed, cyrillic, n FROM zz_edit.zz_coded";
        let (t, rows) = e.target("zz_coded", sql).await.unwrap();
        assert!(
            matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[0, 1, 2, 3, 4]),
            "{:?}",
            t.identity
        );
        let at = |utf8: &str| rows.iter().position(|r| r[0].as_deref() == Some(utf8)).expect("a row of the fixture");
        let (wide, marks, other) = (at("\u{d55c}\u{ae00} \u{416}"), at("?? ?"), at("\u{416}"));
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        b.set(&[(wide, 3)], &text("\u{416}\u{44b}"), orig);
        b.set(&[(wide, 4)], &text("10"), orig);
        b.set(&[(marks, 4)], &text("20"), orig);
        b.delete(&[other], orig);
        let whole = |_: usize, _: usize| true;
        for (row, count) in count_statements(&t, &b, &edit::Mssql, &whole).unwrap() {
            assert_eq!(e.q.count(&count).await, 1, "row {row}: {count}");
        }
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        let (_, got) = e.q.rows("SELECT utf8, korean, fixed, cyrillic, n FROM zz_edit.zz_coded ORDER BY n").await;
        let mut changed = rows[wide].clone();
        changed[3] = Some("\u{416}\u{44b}".into());
        changed[4] = Some("10".into());
        let mut kept = rows[marks].clone();
        kept[4] = Some("20".into());
        assert_eq!(got, vec![changed, kept]);
        // Found by a primary key of Korean text.
        let sql = "SELECT code, n FROM zz_edit.zz_coded_key";
        let (t, rows) = e.target("zz_coded_key", sql).await.unwrap();
        assert_eq!(t.identity, Identity::Key { primary: true, columns: vec![0] });
        let at = |code: &str| rows.iter().position(|r| r[0].as_deref() == Some(code)).expect("a row of the fixture");
        let (word, marks, one) = (at("\u{d55c}\u{ae00}"), at("??"), at("\u{d55c}"));
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        b.set(&[(word, 1)], &text("10"), orig);
        b.set(&[(marks, 1)], &text("20"), orig);
        b.delete(&[one], orig);
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        let (_, got) = e.q.rows("SELECT code, n FROM zz_edit.zz_coded_key ORDER BY n").await;
        let want: Vec<Vec<Cell>> =
            vec![vec![Some("\u{d55c}\u{ae00}".into()), Some("10".into())], vec![Some("??".into()), Some("20".into())]];
        assert_eq!(got, want);
    })
    .await;
}

/// Text of code pages 936, 950, 437 and 850 typed into a table without a key (a row is found by
/// its values): written, read back through the driver as typed and as the server holds it, then
/// edited again and the row deleted, each found by the values read. The driver read other
/// characters (936, 950) or bytes not decoded (437, 850) before, which found no row.
#[tokio::test]
async fn text_of_the_server_tables_code_pages_is_read_edited_again_and_deleted() {
    with_fixture("text_of_the_server_tables_code_pages_is_read_edited_again_and_deleted", async |e, _| {
        let sql = "SELECT chinese, taiwan, dos, west, n FROM zz_edit.zz_server_pages ORDER BY n";
        // The server's own text of each column, as the server converts it.
        let held = "SELECT CAST(chinese AS nvarchar(20)), CAST(taiwan AS nvarchar(20)), CAST(dos AS nvarchar(20)), \
             CAST(west AS nvarchar(20)), n FROM zz_edit.zz_server_pages ORDER BY n";
        let typed = ["\u{4e2d}\u{6587}\u{20ac}\u{e76c}", "\u{f266}\u{2593}", "\u{bd}\u{256c}", "\u{d8}\u{f8}"];
        let again = ["\u{f8f5}\u{4e2d}", "\u{4e2d}\u{2593}", "\u{c7}\u{e9}", "\u{192}\u{d8}"];
        let row = |values: [&str; 4], n: &str| -> Vec<Cell> {
            values.iter().map(|v| Some(v.to_string())).chain(std::iter::once(Some(n.to_string()))).collect()
        };
        let empty: Vec<Cell> = vec![None, None, None, None, Some("2".into())];
        let whole = |_: usize, _: usize| true;
        // Written: row `n = 1` found by its values (NULLs and 1).
        let (t, rows) = e.target("zz_server_pages", sql).await.unwrap();
        assert!(
            matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[0, 1, 2, 3, 4]),
            "{:?}",
            t.identity
        );
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        for (c, v) in typed.iter().enumerate() {
            assert_eq!(edit::check_input(D, &t.columns[c].clone().expect("a column"), v), Ok(()), "{v:?}");
            b.set(&[(0, c)], &text(v), orig);
        }
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        assert_eq!(e.q.rows(held).await.1, vec![row(typed, "1"), empty.clone()]);
        // Read back through the driver as typed, each column read whole.
        let (columns, got) = e.q.rows(sql).await;
        assert_eq!(got, vec![row(typed, "1"), empty.clone()]);
        assert!(columns[..4].iter().all(|c| !c.ascii_whole_only && c.undecodable), "{columns:?}");
        // Edited again, the row found by the values read.
        let (t, rows) = e.target("zz_server_pages", sql).await.unwrap();
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        for (c, v) in again.iter().enumerate() {
            b.set(&[(0, c)], &text(v), orig);
        }
        for (r, count) in count_statements(&t, &b, &edit::Mssql, &whole).unwrap() {
            assert_eq!(e.q.count(&count).await, 1, "row {r}: {count}");
        }
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        assert_eq!(e.q.rows(held).await.1, vec![row(again, "1"), empty.clone()]);
        assert_eq!(e.q.rows(sql).await.1, vec![row(again, "1"), empty.clone()]);
        // Deleted, found by the values read; the other row stays.
        let (t, rows) = e.target("zz_server_pages", sql).await.unwrap();
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        b.delete(&[0], orig);
        for (r, count) in count_statements(&t, &b, &edit::Mssql, &whole).unwrap() {
            assert_eq!(e.q.count(&count).await, 1, "row {r}: {count}");
        }
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert!(counted(&steps, &applied).iter().all(|&n| n == 1), "{applied:?}");
        assert_eq!(e.q.rows(sql).await.1, vec![empty]);
    })
    .await;
}

/// A trigger made on the table after its structure was read, before the Apply: one that sets
/// `NOCOUNT ON` or acts `INSTEAD OF` the write leaves the counts as the write must give them, one
/// that is off fires later. The Apply reads the table's triggers in its transaction and is undone
/// when it finds one: nothing is written, nor what the trigger wrote. With none, it is applied.
#[tokio::test]
async fn a_trigger_made_after_the_structure_was_read_undoes_the_apply() {
    with_fixture("a_trigger_made_after_the_structure_was_read_undoes_the_apply", async |e, _| {
        // Each a batch of its own: a trigger's body is the rest of its batch.
        let made: [&[&str]; 3] = [
            &["CREATE TRIGGER zz_edit.zz_unique_t ON zz_edit.zz_unique AFTER INSERT, UPDATE, DELETE AS \
                 SET NOCOUNT ON; INSERT INTO zz_edit.zz_log SELECT n FROM inserted"],
            &["CREATE TRIGGER zz_edit.zz_unique_t ON zz_edit.zz_unique INSTEAD OF INSERT, UPDATE, DELETE AS \
                 SET NOCOUNT ON; INSERT INTO zz_edit.zz_log SELECT n FROM inserted"],
            &[
                "CREATE TRIGGER zz_edit.zz_unique_t ON zz_edit.zz_unique AFTER INSERT, UPDATE, DELETE AS \
                     INSERT INTO zz_edit.zz_log SELECT n FROM inserted",
                "DISABLE TRIGGER zz_edit.zz_unique_t ON zz_edit.zz_unique",
            ],
        ];
        let sql = "SELECT code, n FROM zz_edit.zz_unique ORDER BY code";
        let before = e.q.rows(sql).await.1;
        for trigger in made {
            for change in ["update", "delete", "insert"] {
                let (t, rows) = e.target("zz_unique", sql).await.unwrap();
                let mut b = EditBatch::new();
                match change {
                    "update" => assert!(b.set(&[(0, 1)], &text("10"), |r| rows[r].clone())),
                    "delete" => assert!(b.delete(&[1], |r| rows[r].clone())),
                    _ => {
                        b.add(1, None, vec![text("z"), text("9")]);
                    }
                }
                let steps = e.steps(&t, &b).await.unwrap();
                for sql in trigger {
                    e.q.run(sql).await;
                }
                let failed = e.q.apply(steps).await;
                let want = ApplyFailure { step: None, why: ApplyError::Db(DbError::ApplyTriggers) };
                assert_eq!(failed.err(), Some(want), "{change}, {trigger:?}");
                assert_eq!(e.q.rows(sql).await.1, before, "{change}, {trigger:?}");
                assert_eq!(e.q.one("SELECT COUNT(*) FROM zz_edit.zz_log").await.as_deref(), Some("0"));
                e.q.run("DROP TRIGGER zz_edit.zz_unique_t").await;
            }
        }
        let (t, rows) = e.target("zz_unique", sql).await.unwrap();
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("10"), |r| rows[r].clone());
        b.add(1, None, vec![text("z"), text("9")]);
        let steps = e.steps(&t, &b).await.unwrap();
        let applied = e.q.apply(steps.clone()).await.unwrap();
        assert_eq!(counted(&steps, &applied), vec![1, 1, 1]);
        let after: Vec<Vec<Cell>> = [("x", "10"), ("y", "2"), ("z", "9")]
            .iter()
            .map(|(c, n)| vec![Some(c.to_string()), Some(n.to_string())])
            .collect();
        assert_eq!(e.q.rows(sql).await.1, after);
    })
    .await;
}

/// `url` (of database `shop`) for database `db` of the same server.
fn in_database(url: &str, db: &str) -> String {
    let (server, _) = url.rsplit_once('/').expect("a URL with a database");
    format!("{server}/{db}")
}

/// A table of the same name in database `datarig`, made and dropped on a session of its own.
const TWIN: &[&str] = &[
    "CREATE SCHEMA zz_edit",
    "CREATE TABLE zz_edit.zz_twin (id int NOT NULL CONSTRAINT zz_twin_pk PRIMARY KEY, n int NULL)",
    "INSERT INTO zz_edit.zz_twin VALUES (1, 1)",
];
const DROP_TWIN: &str =
    "DROP TABLE IF EXISTS zz_edit.zz_twin; IF SCHEMA_ID(N'zz_edit') IS NOT NULL EXEC (N'DROP SCHEMA zz_edit')";

/// A `USE` typed after a table's rows were read is refused: the session stays in its database,
/// so the edit of those rows writes there, never into a table of the same name in the database
/// the `USE` names.
#[tokio::test]
async fn an_edit_after_a_typed_use_writes_into_the_tables_own_database() {
    with_fixture("an_edit_after_a_typed_use_writes_into_the_tables_own_database", async |e, url| {
        let other = in_database(url, "datarig");
        let mut twin = Query::open(&other).await;
        twin.run(DROP_TWIN).await;
        for sql in TWIN {
            twin.run(sql).await;
        }
        let body = async {
            let (t, rows) = e.target("zz_twin", "SELECT id, n FROM zz_edit.zz_twin").await.unwrap();
            let mut b = EditBatch::new();
            b.set(&[(0, 1)], &text("2"), |r| rows[r].clone());
            let steps = e.steps(&t, &b).await.unwrap();
            let used = e.q.try_run("USE datarig").await;
            assert!(matches!(used, Err(DbError::UseRefused)), "refused: {used:?}");
            let _ = e.q.apply(steps).await;
            // Read on sessions of their own: the edit's session may have moved.
            let here =
                Query::open(url).await.one("SELECT CAST(n AS nvarchar(10)) FROM zz_edit.zz_twin WHERE id = 1").await;
            let there = twin.one("SELECT CAST(n AS nvarchar(10)) FROM zz_edit.zz_twin WHERE id = 1").await;
            assert_eq!(
                (here.as_deref(), there.as_deref()),
                (Some("2"), Some("1")),
                "shop's row changed, datarig's not"
            );
        };
        let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(body)).await;
        twin.run(DROP_TWIN).await;
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    })
    .await;
}

/// The explorer's statements to fill in: a place left in one, alone or beside a value, is refused by
/// the server and changes no row, on a table with a primary key and on one without.
#[tokio::test]
async fn templates_change_no_row_until_they_are_filled_in() {
    with_fixture("templates_change_no_row_until_they_are_filled_in", async |e, _| {
        for name in ["zz_tpl_keyed", "zz_tpl_loose"] {
            let structure = e.structure(name).await;
            let run = async |sql: String| e.q.try_run(&sql).await.map(|(_, rows)| rows);
            template_live::change_no_row_until_filled_in(D, "zz_edit", name, &structure, run).await;
        }
    })
    .await;
}

/// A date and time is written in a form that is read the same under every setting: a row found by one is that row
/// after `DATEFORMAT` or the language was changed.
#[tokio::test]
async fn a_row_with_a_date_is_found_again_under_other_settings() {
    with_fixture("a_row_with_a_date_is_found_again_under_other_settings", async |e, _| {
        for table in ["zz_moment", "zz_moments"] {
            for delete in [true, false] {
                for (read, now) in [
                    ("SET DATEFORMAT mdy", "SET DATEFORMAT dmy"),
                    ("SET LANGUAGE us_english", "SET LANGUAGE British"),
                    ("SET DATEFORMAT ydm", "SET LANGUAGE us_english"),
                ] {
                    let row = |d: &str| {
                        format!("('{d}T10:00:00', '{d}T10:00:00', '{d}T00:00:00', '10:00', '{d}T10:00:00', 1)")
                    };
                    let both = format!("{}, {}", row("2026-01-02"), row("2026-02-01"));
                    e.q.run(&format!("DELETE FROM zz_edit.{table}; INSERT INTO zz_edit.{table} VALUES {both}")).await;
                    e.q.run(read).await;
                    let (t, rows) =
                        e.target(table, &format!("SELECT * FROM zz_edit.{table} ORDER BY d")).await.unwrap();
                    let mut b = EditBatch::new();
                    match delete {
                        true => b.delete(&[0], |r| rows[r].clone()),
                        false => b.set(&[(0, 5)], &text("2"), |r| rows[r].clone()),
                    };
                    e.q.run(now).await;
                    let steps = e.steps(&t, &b).await.unwrap();
                    e.q.apply(steps).await.expect("the row that was read");
                    let left = format!("SELECT CAST(MONTH(d) AS nvarchar(9)) FROM zz_edit.{table} WHERE v = 1");
                    assert_eq!(e.q.one(&left).await.as_deref(), Some("2"), "{table} {delete} {read} {now}");
                    assert_eq!(e.q.count(&format!("SELECT COUNT(*) FROM zz_edit.{table} WHERE v = 1")).await, 1);
                }
            }
        }
    })
    .await;
}

/// A computed column that is another value at each read says nothing of a change: a row with one is deleted,
/// and the column named as not checked. One computed from what is stored is compared.
#[tokio::test]
async fn a_row_whose_computed_column_changes_by_itself_is_deleted() {
    with_fixture("a_row_whose_computed_column_changes_by_itself_is_deleted", async |e, url| {
        let (t, rows) = e.target("zz_anew", "SELECT * FROM zz_edit.zz_anew ORDER BY id").await.unwrap();
        let mut b = EditBatch::new();
        b.delete(&[0], |r| rows[r].clone());
        use edit::Unchecked::Anew;
        let named = ["seen", "tag", "age"].map(|n| (n.to_string(), Anew));
        assert_eq!(e.unchecked(&t, &b), named);
        let steps = e.steps(&t, &b).await.unwrap();
        assert!(steps[0].sql.contains("[twice]") && !steps[0].sql.contains("[seen]"), "{}", steps[0].sql);
        e.q.apply(steps).await.expect("nobody changed the row");
        assert_eq!(e.q.count("SELECT COUNT(*) FROM zz_edit.zz_anew").await, 1);
        // Changed elsewhere in a column that is stored: refused as before.
        let mut b = EditBatch::new();
        b.delete(&[1], |r| rows[r].clone());
        let steps = e.steps(&t, &b).await.unwrap();
        Query::open(url).await.run("UPDATE zz_edit.zz_anew SET name = N'elsewhere' WHERE id = 2").await;
        let failed = e.q.apply(steps).await.unwrap_err();
        assert_eq!(failed, ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } });
    })
    .await;
}

/// A masked column, and one computed from it, show a user without `UNMASK` something else than what is stored: they are
/// never compared, and named. A user who sees the values has them compared.
#[tokio::test]
async fn a_mask_is_never_compared_with_what_is_stored() {
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    const DROP_LOGIN: &str = "DECLARE @n int = 0; \
         WHILE @n < 50 AND EXISTS (SELECT 1 FROM sys.dm_exec_sessions WHERE login_name = N'zz_blind') \
         BEGIN WAITFOR DELAY '00:00:00.100'; SET @n += 1 END; \
         IF EXISTS (SELECT 1 FROM shop.sys.database_principals WHERE name = N'zz_blind') \
             EXEC (N'USE shop; DROP USER zz_blind'); \
         IF SUSER_ID(N'zz_blind') IS NOT NULL DROP LOGIN zz_blind";
    with_fixture("a_mask_is_never_compared_with_what_is_stored", async |e, url| {
        let sql = "SELECT * FROM zz_edit.zz_masked ORDER BY id";
        let (t, rows) = e.target("zz_masked", sql).await.unwrap();
        assert_eq!(rows[0][1].as_deref(), Some("real"), "the owner sees it");
        let mut b = EditBatch::new();
        b.delete(&[0], |r| rows[r].clone());
        assert_eq!(e.unchecked(&t, &b), []);
        let mut a = Query::open(&admin).await;
        a.run(DROP_LOGIN).await;
        a.run(
            "CREATE LOGIN zz_blind WITH PASSWORD = N'Zz-blind-pw-1', DEFAULT_DATABASE = shop, CHECK_POLICY = OFF; \
             EXEC (N'USE shop; CREATE USER zz_blind FOR LOGIN zz_blind; \
                 GRANT SELECT, UPDATE, DELETE ON zz_edit.zz_masked TO zz_blind')",
        )
        .await;
        let (scheme, rest) = url.split_once("://").unwrap();
        let limited = format!("{scheme}://zz_blind:Zz-blind-pw-1@{}", rest.rsplit_once('@').unwrap().1);
        let done = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async {
            let mut blind = Edits::on(&limited).await;
            let (t, rows) = blind.target("zz_masked", sql).await.unwrap();
            assert_eq!(rows[0][1].as_deref(), Some("xxxx"), "a mask");
            let mut b = EditBatch::new();
            b.delete(&[0], |r| rows[r].clone());
            b.set(&[(1, 1)], &text("new"), |r| rows[r].clone());
            use edit::Unchecked::Masked;
            assert_eq!(blind.unchecked(&t, &b), ["name", "n", "loud"].map(|n| (n.to_string(), Masked)));
            let steps = blind.steps(&t, &b).await.unwrap();
            blind.q.apply(steps).await.expect("nobody changed the rows");
        }))
        .await;
        a.run(DROP_LOGIN).await;
        done.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        let left = e.q.rows("SELECT id, name FROM zz_edit.zz_masked").await.1;
        assert_eq!(left, [[Some("2".to_string()), Some("new".to_string())]]);
    })
    .await;
}

/// A type, a value of it, another one and one that only looks like it (or that the server compares as equal to it).
const SAMPLES: &[(&str, &str, &str, &str)] = &[
    ("tinyint", "7", "8", "8"),
    ("smallint", "7", "8", "-7"),
    ("int", "7", "8", "-7"),
    ("bigint", "9223372036854775807", "8", "9223372036854775806"),
    ("bit", "1", "0", "0"),
    ("decimal(6, 2)", "1.50", "2", "1.51"),
    ("numeric(6, 2)", "1.50", "2", "1.51"),
    ("money", "1.5", "2", "1.5001"),
    ("smallmoney", "1.5", "2", "1.5001"),
    ("float", "0.1e0 + 0.2e0", "2", "0.3e0"),
    ("real", "0.1", "2", "0.10000001"),
    ("date", "'20260102'", "'20260103'", "'20260103'"),
    ("time", "'10:00:00.1234567'", "'11:00'", "'10:00:00.1234568'"),
    ("datetime", "'2026-01-02T10:00:00.997'", "'2026-01-03T10:00:00'", "'2026-01-02T10:00:00.993'"),
    ("datetime2", "'2026-01-02T10:00:00.1234567'", "'2026-01-03'", "'2026-01-02T10:00:00.1234568'"),
    ("smalldatetime", "'2026-01-02T10:00:00'", "'2026-01-03T10:00:00'", "'2026-01-02T10:01:00'"),
    ("datetimeoffset", "'2026-01-02T10:00:00+01:00'", "'2026-01-03T10:00:00+01:00'", "'2026-01-02T09:00:00+00:00'"),
    ("char(5)", "'ab'", "'x'", "'AB'"),
    ("varchar(20)", "'ab'", "'x'", "'ab '"),
    ("nchar(5)", "N'ab'", "N'x'", "N'AB'"),
    ("nvarchar(20)", "N'ab'", "N'x'", "N'ab '"),
    ("nvarchar(max)", "N'ab'", "N'x'", "N'ab '"),
    ("sysname", "N'ab'", "N'x'", "N'AB'"),
    ("text", "'ab'", "'x'", "'ab '"),
    ("ntext", "N'ab'", "N'x'", "N'AB'"),
    ("image", "0x61", "0x62", "0x6100"),
    ("binary(4)", "0x61", "0x62", "0x6100000A"),
    ("varbinary(8)", "0x61", "0x62", "0x6100"),
    ("uniqueidentifier", "'6F9619FF-8B86-D011-B42D-00C04FC964FF'", "NEWID()", "'6F9619FF-8B86-D011-B42D-00C04FC964FE'"),
    ("xml", "N'<a b=\"1\"/>'", "N'<b/>'", "N'<a b=\"1 \"/>'"),
    (
        "geography",
        "geography::Point(47, -122, 4326)",
        "geography::Point(47, -121, 4326)",
        "geography::Point(47, -122, 4267)",
    ),
    ("geometry", "geometry::Point(1, 2, 0)", "geometry::Point(1, 3, 0)", "geometry::Point(1, 2, 4326)"),
    ("hierarchyid", "'/1/'", "'/2/'", "'/1/1/'"),
    ("sql_variant", "N'ab'", "N'x'", "N'AB'"),
    ("zz_edit.zz_short", "N'ab'", "N'x'", "N'AB'"),
];

/// Samples of the types that SQL Server 2025 brought: tried where the server has them.
const NEWER: &[(&str, &str, &str, &str)] = &[
    ("json", r#"N'{"a":1}'"#, r#"N'{"a":2}'"#, r#"N'{"a":"1"}'"#),
    ("vector(3)", "N'[1,2,3]'", "N'[1,2,4]'", "N'[1,2,3.000001]'"),
];

/// Whatever the type of a column: a value that nobody changed is overwritten and its row deleted, and one that was
/// changed since it was read is not, also when it became NULL or was it. Each type the server has is tried: one that
/// a new version brings fails the test until it has a sample.
#[tokio::test]
async fn a_value_of_any_type_changed_since_it_was_read_is_never_overwritten() {
    with_fixture("a_value_of_any_type_changed_since_it_was_read_is_never_overwritten", async |e, url| {
        // A row version is the server's own, and another one after each change of the row.
        let known = e.q.rows("SELECT name FROM sys.types WHERE is_user_defined = 0 AND name <> 'timestamp'").await.1;
        let known: Vec<String> = known.into_iter().filter_map(|mut r| r.remove(0)).collect();
        let named = |ty: &str| ty.split('(').next().unwrap_or_default().to_string();
        let newer = NEWER.iter().filter(|(ty, ..)| known.contains(&named(ty)));
        let samples: Vec<_> = SAMPLES.iter().chain(newer).collect();
        let without: Vec<_> = known.iter().filter(|ty| !samples.iter().any(|(s, ..)| named(s) == **ty)).collect();
        assert!(without.is_empty(), "no sample of {without:?}");
        let columns: Vec<String> = samples.iter().enumerate().map(|(i, (ty, ..))| format!("c{i} {ty} NULL")).collect();
        let made = "id int NOT NULL CONSTRAINT zz_any_pk PRIMARY KEY";
        e.q.run(&format!("CREATE TABLE zz_edit.zz_any ({made}, {})", columns.join(", "))).await;
        let mut side = Query::open(url).await;
        let mut e = Edits::on(url).await;
        let mut wrong = Vec::new();
        for (k, (ty, value, other, alike)) in samples.iter().enumerate() {
            let cases = [
                ("same", *value, None),
                ("other", *value, Some(*other)),
                ("alike", *value, Some(*alike)),
                ("gone", *value, Some("NULL")),
                ("come", "NULL", Some(*value)),
                ("still NULL", "NULL", None),
            ];
            side.run("DELETE FROM zz_edit.zz_any").await;
            for (i, (_, from, _)) in cases.iter().enumerate() {
                for id in [i, i + 10] {
                    side.run(&format!("INSERT INTO zz_edit.zz_any (id, c{k}) VALUES ({id}, {from})")).await;
                }
            }
            let (t, rows) = e.target("zz_any", "SELECT * FROM zz_edit.zz_any ORDER BY id").await.unwrap();
            for (i, (_, _, to)) in cases.iter().enumerate() {
                if let Some(to) = to {
                    let sql = format!("UPDATE zz_edit.zz_any SET c{k} = {to} WHERE id IN ({i}, {})", i + 10);
                    side.run(&sql).await;
                }
            }
            for (i, (what, _, to)) in cases.iter().enumerate() {
                for delete in [false, true] {
                    let row = if delete { i + cases.len() } else { i };
                    let mut b = EditBatch::new();
                    if delete {
                        b.delete(&[row], |r| rows[r].clone());
                    } else if ["geography", "geometry", "hierarchyid", "sql_variant"].contains(ty) {
                        // Never written.
                        continue;
                    } else {
                        let shown = rows[0][k + 1].clone().expect("a value");
                        let set = if rows[row][k + 1].is_none() { text(&shown) } else { Value::Null };
                        b.set(&[(row, k + 1)], &set, |r| rows[r].clone());
                    }
                    let said: &[_] = match named(ty).as_str() {
                        "vector" if rows[row][k + 1].is_some() => &[(format!("c{k}"), edit::Unchecked::AsShown)],
                        _ => &[],
                    };
                    assert_eq!(e.unchecked(&t, &b), said, "{ty}");
                    let steps = e.steps(&t, &b).await.unwrap();
                    let got = e.q.apply(steps).await.map(drop);
                    let changed = ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } };
                    let want = if to.is_some() { Err(changed) } else { Ok(()) };
                    if got != want {
                        wrong.push(format!("{ty} {what} delete={delete}: {got:?}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    })
    .await;
}

/// A `vector` (SQL Server 2025) is shown with fewer digits than it holds, so two may look the same: that is said, and
/// a row that no key finds is not changed by it, as it may be another one.
#[tokio::test]
async fn a_vector_is_said_to_be_checked_only_as_it_is_shown() {
    with_fixture("a_vector_is_said_to_be_checked_only_as_it_is_shown", async |e, url| {
        if e.q.count("SELECT COUNT(*) FROM sys.types WHERE name = 'vector'").await == 0 {
            let _ = writeln!(std::io::stderr(), "SKIPPED: the server has no vector");
            return;
        }
        // Next to each other as 32-bit numbers.
        let near = "(1, N'[108.76169586]'), (2, N'[108.76170349]'), (3, NULL)";
        for key in ["PRIMARY KEY", ""] {
            e.q.run("DROP TABLE IF EXISTS zz_edit.zz_vector").await;
            e.q.run(&format!("CREATE TABLE zz_edit.zz_vector (id int NOT NULL {key}, v vector(1) NULL)")).await;
            e.q.run(&format!("INSERT INTO zz_edit.zz_vector VALUES {near}")).await;
            let mut e = Edits::on(url).await;
            let (t, rows) = e.target("zz_vector", "SELECT * FROM zz_edit.zz_vector ORDER BY id").await.unwrap();
            let _ = writeln!(std::io::stderr(), "vector shown: {:?} and {:?}", rows[0][1], rows[1][1]);
            for row in [0, 2] {
                let mut b = EditBatch::new();
                b.delete(&[row], |r| rows[r].clone());
                let why = edit::Unchecked::AsShown;
                if key.is_empty() && row == 0 {
                    assert_eq!(e.steps(&t, &b).await.unwrap_err(), PlanError::Doubt { row, column: 1, why });
                    continue;
                }
                let said = if row == 0 { vec![("v".to_string(), why)] } else { Vec::new() };
                let steps = e.steps(&t, &b).await.unwrap();
                if !key.is_empty() {
                    assert_eq!(e.unchecked(&t, &b), said);
                }
                e.q.apply(steps).await.expect("nobody changed it");
            }
        }
    })
    .await;
}

/// A row that no key finds may be gone, and another one there with the same values in what compares exactly: an edit
/// of any column does not go to that one, nor a delete.
#[tokio::test]
async fn another_row_is_never_changed_in_place_of_the_one_read() {
    with_fixture("another_row_is_never_changed_in_place_of_the_one_read", async |e, url| {
        let mut side = Query::open(url).await;
        for set in [Some(1), Some(2), None] {
            for gone in [false, true] {
                side.run("DELETE FROM zz_edit.zz_loose; INSERT INTO zz_edit.zz_loose VALUES ('a', 1, 0.5)").await;
                let (t, rows) = e.target("zz_loose", "SELECT * FROM zz_edit.zz_loose").await.unwrap();
                let mut b = EditBatch::new();
                match set {
                    Some(c) => b.set(&[(0, c)], &text("7"), |r| rows[r].clone()),
                    None => b.delete(&[0], |r| rows[r].clone()),
                };
                let steps = e.steps(&t, &b).await.unwrap();
                if gone {
                    side.run("DELETE FROM zz_edit.zz_loose; INSERT INTO zz_edit.zz_loose VALUES ('a', 1, 0.25)").await;
                }
                let got = e.q.apply(steps).await.map(drop);
                let changed = ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } };
                assert_eq!(got, if gone { Err(changed) } else { Ok(()) }, "set: {set:?}, gone: {gone}");
            }
        }
    })
    .await;
}

/// `TEXTSIZE` cuts what the server sends. Under the one that a value was read in it is the same again; under another
/// one it is said that it may only be cut, unless it is no beginning of the one read.
#[tokio::test]
async fn a_value_that_only_textsize_cuts_is_not_told_as_changed() {
    with_fixture("a_value_that_only_textsize_cuts_is_not_told_as_changed", async |e, url| {
        e.q.run("CREATE TABLE zz_edit.zz_any (id int NOT NULL CONSTRAINT zz_any_pk PRIMARY KEY, v text NULL)").await;
        let mut side = Query::open(url).await;
        let mut e = Edits::on(url).await;
        let changed = || Err(ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } });
        let said = || {
            let settings = vec!["TEXTSIZE".to_string()];
            Err(ApplyFailure { step: Some(0), why: ApplyError::Settings { settings } })
        };
        for (read, now, then, want) in [
            (5, 5, "'abcdefgh'", Ok(())),
            (5, -1, "'abcdefgh'", said()),
            (5, -1, "'abXdefgh'", changed()),
            (-1, 5, "'abcdefgh'", said()),
            (-1, 5, "'abXdefgh'", changed()),
            (-1, -1, "'abcdefghi'", changed()),
            (-1, -1, "'abcdefgh'", Ok(())),
        ] {
            side.run("DELETE FROM zz_edit.zz_any; INSERT INTO zz_edit.zz_any VALUES (1, 'abcdefgh')").await;
            e.q.run(&format!("SET TEXTSIZE {read}")).await;
            let (t, rows) = e.target("zz_any", "SELECT * FROM zz_edit.zz_any").await.unwrap();
            assert_eq!(rows[0][1].as_deref(), Some(if read == 5 { "abcde" } else { "abcdefgh" }));
            let mut b = EditBatch::new();
            b.delete(&[0], |r| rows[r].clone());
            let steps = e.steps_of(&t, &b, &|_, c| c != 1 || read != 5).await.unwrap();
            side.run(&format!("UPDATE zz_edit.zz_any SET v = {then}")).await;
            e.q.run(&format!("SET TEXTSIZE {now}")).await;
            let got = e.q.apply(steps).await.map(drop);
            assert_eq!(got, want, "read under {read}, applied under {now}, then {then}");
        }
    })
    .await;
}

/// A text too long for a statement is read again: it is edited and its row deleted, and a change of one character is
/// seen.
#[tokio::test]
async fn a_text_too_long_for_a_statement_is_read_again() {
    with_fixture("a_text_too_long_for_a_statement_is_read_again", async |e, url| {
        let mut side = Query::open(url).await;
        for length in [300_000, 5_000_000] {
            for case in 0..4 {
                let (delete, change) = (case & 1 != 0, case & 2 != 0);
                let value = format!("REPLICATE(CAST(N'x' AS nvarchar(max)), {length})");
                side.run("DELETE FROM zz_edit.zz_sized").await;
                side.run(&format!("INSERT INTO zz_edit.zz_sized (id, big) VALUES (1, {value})")).await;
                let (t, rows) = e.target("zz_sized", "SELECT id, big FROM zz_edit.zz_sized").await.unwrap();
                assert_eq!(rows[0][1].as_ref().map(String::len), Some(length), "read whole");
                let mut b = EditBatch::new();
                match delete {
                    true => b.delete(&[0], |r| rows[r].clone()),
                    false => b.set(&[(0, 1)], &text("mine"), |r| rows[r].clone()),
                };
                assert_eq!(e.unchecked(&t, &b), []);
                let steps = e.steps(&t, &b).await.unwrap();
                if change {
                    side.run(&format!("UPDATE zz_edit.zz_sized SET big = STUFF(big, {}, 1, N'y')", length / 2)).await;
                }
                let got = e.q.apply(steps).await.map(drop);
                let changed = ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } };
                assert_eq!(got, if change { Err(changed) } else { Ok(()) }, "{length} {delete} {change}");
            }
        }
    })
    .await;
}

/// A way to the server with a long round trip, which counts how often the client waited for an answer before it
/// sent more.
struct Far {
    addr: std::net::SocketAddr,
    waited: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// What passes things on.
    ways: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl Far {
    async fn start(upstream: String) -> Far {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let waited = std::sync::Arc::new(AtomicUsize::new(0));
        let count = waited.clone();
        let ways = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let open = ways.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let server = tokio::net::TcpStream::connect(&upstream).await.unwrap();
                let ((from_client, to_client), (from_server, to_server)) = (client.into_split(), server.into_split());
                let answered = std::sync::Arc::new(AtomicBool::new(false));
                let (count, sent) = (count.clone(), answered.clone());
                let there = tokio::spawn(later(from_client, to_server, move || {
                    if sent.swap(false, Ordering::SeqCst) {
                        count.fetch_add(1, Ordering::SeqCst);
                    }
                }));
                let back = tokio::spawn(later(from_server, to_client, move || answered.store(true, Ordering::SeqCst)));
                open.lock().unwrap().extend([there, back]);
            }
        });
        Far { addr, waited, ways }
    }

    /// `url` on this way.
    async fn to(url: &str) -> (Far, String) {
        let (head, rest) = url.split_once("://").unwrap();
        let (login, rest) = rest.rsplit_once('@').unwrap();
        let end = rest.find(['/', '?', ';']).unwrap_or(rest.len());
        let far = Far::start(rest[..end].to_string()).await;
        let there = format!("{head}://{login}@{}{}", far.addr, &rest[end..]);
        (far, there)
    }

    /// Ends every connection on it.
    fn cut(&self) {
        self.ways.lock().unwrap().drain(..).for_each(|w| w.abort());
    }

    fn waited(&self) -> usize {
        self.waited.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Passes on what comes in, 20 ms later (`seen` once it came).
async fn later(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    seen: impl Fn() + Send + 'static,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tx, mut rx) = unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((at, bytes)) = rx.recv().await {
            tokio::time::sleep_until(at).await;
            if to.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    let mut buf = vec![0; 64 * 1024];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        seen();
        if tx.send((tokio::time::Instant::now() + Duration::from_millis(20), buf[..n].to_vec())).is_err() {
            return;
        }
    }
}

/// `zz_many`: 250 rows, with a float that is read again. What its rows are, and how to change them.
const MANY: &[&str] = &[
    "CREATE TABLE zz_edit.zz_many (id int NOT NULL CONSTRAINT zz_many_pk PRIMARY KEY, \
         v nvarchar(40) NULL CONSTRAINT zz_many_ck CHECK (v <> N'never'), f float NULL DEFAULT 0.1)",
    "INSERT INTO zz_edit.zz_many (id, v) SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT 1)), N'v' FROM sys.all_objects",
];
const MANY_ROWS: &str = "SELECT id, v, f FROM zz_edit.zz_many ORDER BY id";

/// How many rows `zz_many` has, and the session's transactions and settings that an Apply sets for itself.
const MANY_LEFT: &str = "SELECT CONCAT((SELECT COUNT(*) FROM zz_edit.zz_many), N' ', @@TRANCOUNT, N' ', @@LOCK_TIMEOUT, \
     N' ', @@OPTIONS & 16384)";

/// The time of an Apply does not come from one round trip for each row, and the session is as it was after it,
/// whether an error ended its transactions before or not.
#[tokio::test]
async fn many_rows_take_few_round_trips() {
    with_fixture("many_rows_take_few_round_trips", async |e, url| {
        let (far, there) = Far::to(url).await;
        for abort in ["OFF", "ON"] {
            e.q.run("DROP TABLE IF EXISTS zz_edit.zz_many").await;
            for sql in MANY {
                e.q.run(sql).await;
            }
            let mut slow = Edits::on(&there).await;
            slow.q.run(&format!("SET XACT_ABORT {abort}")).await;
            let (t, rows) = slow.target("zz_many", MANY_ROWS).await.unwrap();
            let orig = |r: usize| rows[r].clone();
            let mut b = EditBatch::new();
            b.delete(&(0..125).collect::<Vec<_>>(), orig);
            for r in 125..250 {
                b.set(&[(r, 1)], &text(&format!("new\n{r}")), orig);
            }
            for i in 0..50 {
                b.add(i, None, vec![text(&(1000 + i).to_string()), text("added"), Value::Default]);
            }
            let steps = slow.steps(&t, &b).await.unwrap();
            assert_eq!(steps.len(), 250 + 1 + 250 + 50);
            let before = far.waited();
            let applied = slow.q.apply(steps.clone()).await.expect("applied");
            let waited = far.waited() - before;
            assert!(waited < 30, "{waited} round trips for {} statements", steps.len());
            assert!(counted(&steps, &applied).iter().all(|n| *n == 1));
            let on = if abort == "ON" { 16384 } else { 0 };
            assert_eq!(slow.q.one(MANY_LEFT).await, Some(format!("175 0 -1 {on}")));
            let new = "SELECT CAST(COUNT(*) AS nvarchar(9)) FROM zz_edit.zz_many WHERE v LIKE N'new%'";
            assert_eq!(slow.q.one(new).await.as_deref(), Some("125"));
        }
    })
    .await;
}

/// Of many rows in one batch the first that does not do what it must is named, and nothing is kept: one that was
/// changed, one that is locked, one whose value read again was changed, one that the server refuses to write.
#[tokio::test]
async fn the_row_that_does_not_match_is_named_among_many() {
    with_fixture("the_row_that_does_not_match_is_named_among_many", async |e, url| {
        for sql in MANY {
            e.q.run(sql).await;
        }
        // Its key is read anew.
        *e = Edits::on(url).await;
        let (t, rows) = e.target("zz_many", MANY_ROWS).await.unwrap();
        let orig = |r: usize| rows[r].clone();
        let mut b = EditBatch::new();
        b.delete(&(0..250).collect::<Vec<_>>(), orig);
        let steps = e.steps(&t, &b).await.unwrap();
        let count = |step: usize, got: u64| ApplyFailure { step: Some(step), why: ApplyError::Count { got } };
        let (mut side, mut lock) = (Query::open(url).await, Query::open(url).await);
        // Row 131 is changed, and the later 171 locked: the first is said.
        side.run("UPDATE zz_edit.zz_many SET v = N'theirs' WHERE id = 131").await;
        lock.run("BEGIN TRANSACTION").await;
        lock.run("UPDATE zz_edit.zz_many SET v = v WHERE id = 171").await;
        assert_eq!(e.q.apply(steps.clone()).await.unwrap_err(), count(130, 0));
        side.run("UPDATE zz_edit.zz_many SET v = N'v' WHERE id = 131").await;
        let failed = e.q.apply(steps.clone()).await.unwrap_err();
        assert!(
            matches!(failed, ApplyFailure { step: Some(170), why: ApplyError::Db(DbError::LockBusy(_)) }),
            "{failed:?}"
        );
        lock.run("ROLLBACK").await;
        side.run("UPDATE zz_edit.zz_many SET f = 0.2 WHERE id = 205").await;
        assert_eq!(e.q.apply(steps.clone()).await.unwrap_err(), count(204, 0));
        side.run("DELETE FROM zz_edit.zz_many WHERE id = 205").await;
        assert_eq!(e.q.apply(steps).await.unwrap_err(), count(204, 0));
        assert_eq!(e.q.one(MANY_LEFT).await.as_deref(), Some("249 0 -1 0"));
        // A write that the server refuses: after the checks of 150 rows and the read of the triggers.
        let mut b = EditBatch::new();
        for r in 0..150 {
            b.set(&[(r, 1)], &text(if r == 120 { "never" } else { "mine" }), orig);
        }
        let steps = e.steps(&t, &b).await.unwrap();
        let failed = e.q.apply(steps).await.unwrap_err();
        assert_eq!(failed.step, Some(150 + 1 + 120), "{failed:?}");
        assert!(matches!(&failed.why, ApplyError::Db(DbError::Server(s)) if s.contains("zz_many_ck")), "{failed:?}");
        let mine = "SELECT CAST(COUNT(*) AS nvarchar(9)) FROM zz_edit.zz_many WHERE v = N'mine'";
        assert_eq!(e.q.one(mine).await.as_deref(), Some("0"));
        assert_eq!(e.q.one(MANY_LEFT).await.as_deref(), Some("249 0 -1 0"));
    })
    .await;
}

/// A statement that the server cannot read makes it refuse the whole batch: the line says which one it is.
#[tokio::test]
async fn a_statement_that_cannot_be_read_is_named_among_many() {
    with_fixture("a_statement_that_cannot_be_read_is_named_among_many", async |e, _| {
        for sql in MANY {
            e.q.run(sql).await;
        }
        let step = |sql: String, expect| Step {
            sql: sql.into(),
            expect,
            origin: Origin::Row(0),
            one: false,
            alone: false,
            joins: None,
        };
        for write in [false, true] {
            let one = |i: usize| match write {
                false => step(format!("SELECT 1 FROM zz_edit.zz_many\nWHERE id = {i}"), Expect::Rows(1)),
                true => step(format!("UPDATE zz_edit.zz_many\nSET v = N'a\nb' WHERE id = {i}"), Expect::Affected(1)),
            };
            let mut steps: Vec<Step> = (1..=80).map(one).collect();
            steps[47].sql = steps[47].sql.replace("WHERE id", "WHERE nope").into();
            let failed = e.q.apply(steps).await.unwrap_err();
            assert_eq!(failed.step, Some(47), "{failed:?}");
            assert!(matches!(&failed.why, ApplyError::Db(DbError::Server(s)) if s.contains("nope")), "{failed:?}");
            assert_eq!(e.q.one(MANY_LEFT).await.as_deref(), Some("250 0 -1 0"));
        }
    })
    .await;
}

/// Whatever a trigger adds to the answer of a batch (rows, counts, messages, errors) or does to the rows of a later
/// statement, no answer is taken for that of another statement: either all is applied as it was asked, or nothing is
/// and the right row is named. The trigger is on a table that a delete cascades to, or on one that such a trigger
/// writes to.
#[tokio::test]
async fn an_answer_of_a_trigger_is_never_taken_for_a_statements_own() {
    with_fixture("an_answer_of_a_trigger_is_never_taken_for_a_statements_own", async |e, url| {
        /// What an Apply comes to: applied, or the step that fails with what its reason has in it.
        enum Comes {
            Applied,
            Fails(usize, &'static str),
        }
        use Comes::{Applied, Fails};
        // Rows 1 to 90 are deleted, row 42 has a row of the other table; row 95 is changed. The checks, the read of the
        // triggers, then the writes.
        let (fires, last) = (91 + 1 + 41, 91 + 1 + 90);
        let late = "DELETE FROM zz_edit.zz_many WHERE id = 95";
        let cases: Vec<(String, Comes)> = vec![
            (format!("{late}; SELECT 1 AS a"), Fails(fires, "Count")),
            (format!("{late}; SELECT 1 AS a; SELECT 2 AS a"), Fails(fires, "Count")),
            (format!("SET NOCOUNT ON; {late}; SELECT 1 AS a"), Fails(last, "Count { got: 0 }")),
            (format!("SET NOCOUNT ON; {late}"), Fails(last, "Count { got: 0 }")),
            (format!("SET NOCOUNT ON; {late}; PRINT 'x'"), Fails(last, "Count { got: 0 }")),
            ("SELECT 1 AS a".into(), Fails(fires, "Count")),
            ("SELECT 1 AS a WHERE 1 = 0".into(), Fails(fires, "Count")),
            ("UPDATE zz_edit.zz_many SET f = 1 WHERE id IN (100, 101)".into(), Fails(fires, "Count { got: 3 }")),
            ("SET NOCOUNT ON; SELECT 1 AS a".into(), Applied),
            ("SET NOCOUNT ON; SELECT 1 AS a; SELECT 2 AS a; PRINT 'x'; SELECT 3 AS a".into(), Applied),
            ("SET NOCOUNT ON; SELECT 1 AS a, 2 AS b, 1 AS c, 1 AS d".into(), Applied),
            ("PRINT 'x'".into(), Applied),
            ("RAISERROR('ten', 10, 1)".into(), Applied),
            ("SET NOCOUNT ON; RAISERROR('ten', 10, 1); SELECT 1 AS a".into(), Applied),
            ("RAISERROR('sixteen', 16, 1)".into(), Fails(fires, "sixteen")),
            ("SELECT 1 AS a; RAISERROR('sixteen', 16, 1)".into(), Fails(fires, "sixteen")),
            (format!("{late}; RAISERROR('sixteen', 16, 1)"), Fails(fires, "sixteen")),
            ("THROW 50001, 'thrown', 1".into(), Fails(fires, "thrown")),
            ("ROLLBACK TRANSACTION".into(), Fails(fires, "3609")),
            ("ROLLBACK TRANSACTION; BEGIN TRANSACTION".into(), Fails(fires, "ApplyTxEnded")),
            // The commit would end only the trigger's.
            ("BEGIN TRANSACTION".into(), Fails(fires, "ApplyTxLeftOpen")),
            (
                "SET NOCOUNT ON; BEGIN TRANSACTION; BEGIN TRANSACTION; SELECT 1 AS a".into(),
                Fails(fires, "ApplyTxLeftOpen"),
            ),
            ("BEGIN TRANSACTION; COMMIT TRANSACTION".into(), Applied),
        ];
        for nested in [false, true] {
            for (body, comes) in &cases {
                e.q.run("DROP TABLE IF EXISTS zz_edit.zz_many_child, zz_edit.zz_many, zz_edit.zz_log").await;
                for sql in MANY {
                    e.q.run(sql).await;
                }
                e.q.run("CREATE TABLE zz_edit.zz_log (n int)").await;
                e.q.run("INSERT INTO zz_edit.zz_log VALUES (1)").await;
                e.q.run(
                    "CREATE TABLE zz_edit.zz_many_child (id int NOT NULL PRIMARY KEY, \
                         many int NOT NULL REFERENCES zz_edit.zz_many (id) ON DELETE CASCADE)",
                )
                .await;
                e.q.run("INSERT INTO zz_edit.zz_many_child VALUES (1, 42)").await;
                // A delete fires a trigger of the other table also when none of its rows go.
                let guard = "IF NOT EXISTS (SELECT 1 FROM deleted) RETURN;";
                let (on, fire) = if nested { ("zz_log", "UPDATE") } else { ("zz_many_child", "DELETE") };
                e.q.run(&format!("CREATE TRIGGER zz_edit.{on}_t ON zz_edit.{on} AFTER {fire} AS {guard} {body}")).await;
                if nested {
                    e.q.run(&format!(
                        "CREATE TRIGGER zz_edit.zz_many_child_t ON zz_edit.zz_many_child AFTER DELETE AS \
                         {guard} SET NOCOUNT ON; UPDATE zz_edit.zz_log SET n = n + 1"
                    ))
                    .await;
                }
                *e = Edits::on(url).await;
                let (t, rows) = e.target("zz_many", MANY_ROWS).await.unwrap();
                let orig = |r: usize| rows[r].clone();
                let mut b = EditBatch::new();
                b.delete(&(0..90).collect::<Vec<_>>(), orig);
                b.set(&[(94, 1)], &text("edited"), orig);
                let steps = e.steps(&t, &b).await.unwrap();
                let result = e.q.apply(steps.clone()).await;
                let what = format!("nested {nested}, {body}: {result:?}");
                let left = "SELECT CONCAT(COUNT(*), N' ', COUNT(CASE WHEN v = N'edited' THEN 1 END), N' ', \
                            (SELECT COUNT(*) FROM zz_edit.zz_many_child), N' ', @@TRANCOUNT, N' ', @@OPTIONS & 16384) \
                            FROM zz_edit.zz_many";
                let left = e.q.one(left).await.unwrap();
                // The first trigger counts nothing, and so does the one that it fires: what remains to be seen is that
                // the row of the later change is gone.
                let gone = Fails(last, "Count { got: 0 }");
                let comes = match comes {
                    Fails(_, why) if nested && why.starts_with("Count") => {
                        if body.contains(late) {
                            &gone
                        } else {
                            &Applied
                        }
                    }
                    comes => comes,
                };
                match comes {
                    Applied => {
                        assert!(result.is_ok(), "{what}");
                        assert_eq!(left, "160 1 0 0 0", "{what}");
                    }
                    Fails(step, why) => {
                        let failed = result.as_ref().expect_err(&what);
                        assert_eq!(failed.step, Some(*step), "{what}");
                        assert!(format!("{:?}", failed.why).contains(why), "{what}");
                        assert_eq!(left, "250 0 1 0 0", "{what}");
                    }
                }
            }
        }
    })
    .await;
}

/// A trigger that commits keeps what came before it: that is said, not that nothing was applied, and it is not tried
/// again.
#[tokio::test]
async fn what_a_trigger_committed_is_said_to_be_kept() {
    with_fixture("what_a_trigger_committed_is_said_to_be_kept", async |e, url| {
        for body in ["COMMIT TRANSACTION", "COMMIT TRANSACTION; BEGIN TRANSACTION", "SELECT 1 AS a; COMMIT TRANSACTION"]
        {
            e.q.run("DROP TABLE IF EXISTS zz_edit.zz_many_child, zz_edit.zz_many").await;
            for sql in MANY {
                e.q.run(sql).await;
            }
            e.q.run(
                "CREATE TABLE zz_edit.zz_many_child (id int NOT NULL PRIMARY KEY, \
                     many int NOT NULL REFERENCES zz_edit.zz_many (id) ON DELETE CASCADE)",
            )
            .await;
            e.q.run("INSERT INTO zz_edit.zz_many_child VALUES (1, 42)").await;
            e.q.run(&format!(
                "CREATE TRIGGER zz_edit.zz_many_child_t ON zz_edit.zz_many_child AFTER DELETE AS \
                 IF EXISTS (SELECT 1 FROM deleted) BEGIN {body} END"
            ))
            .await;
            *e = Edits::on(url).await;
            let (t, rows) = e.target("zz_many", MANY_ROWS).await.unwrap();
            let mut b = EditBatch::new();
            b.delete(&(0..90).collect::<Vec<_>>(), |r| rows[r].clone());
            let steps = e.steps(&t, &b).await.unwrap();
            let failed = e.q.apply(steps).await.unwrap_err();
            assert_eq!(failed.why, ApplyError::Db(DbError::ApplyCommitted), "{body}");
            let left = e.q.one(MANY_LEFT).await.unwrap();
            assert!(left.starts_with("208 0 "), "{body}: {left}");
        }
    })
    .await;
}

/// An Apply stopped in the middle of a trigger says what the server said of the transaction: after a cancel, that the
/// trigger committed a part, or that nothing was applied; while the connection is lost, that it is not known. One write
/// alone goes another way than several.
#[tokio::test]
async fn an_apply_stopped_in_a_trigger_says_what_is_known_of_its_changes() {
    with_fixture("an_apply_stopped_in_a_trigger_says_what_is_known_of_its_changes", async |e, url| {
        for (commits, lose, several, abort) in (0..16).map(|i| (i & 1 > 0, i & 2 > 0, i & 4 > 0, i & 8 > 0)) {
            let what = format!("commits {commits}, lose {lose}, several {several}, abort {abort}");
            e.q.run("DROP TABLE IF EXISTS zz_edit.zz_many_child, zz_edit.zz_many").await;
            for sql in MANY {
                e.q.run(sql).await;
            }
            e.q.run(
                "CREATE TABLE zz_edit.zz_many_child (id int NOT NULL PRIMARY KEY, \
                     many int NOT NULL REFERENCES zz_edit.zz_many (id) ON DELETE CASCADE)",
            )
            .await;
            e.q.run("INSERT INTO zz_edit.zz_many_child VALUES (1, 2)").await;
            let commit = if commits { "COMMIT TRANSACTION; BEGIN TRANSACTION;" } else { "" };
            e.q.run(&format!(
                "CREATE TRIGGER zz_edit.zz_many_child_t ON zz_edit.zz_many_child AFTER DELETE AS SET NOCOUNT ON; \
                 IF EXISTS (SELECT 1 FROM deleted) BEGIN {commit} WAITFOR DELAY '00:00:03' END"
            ))
            .await;
            let (far, there) = Far::to(url).await;
            *e = Edits::on(&there).await;
            e.q.run(if abort { "SET XACT_ABORT ON" } else { "SET XACT_ABORT OFF" }).await;
            let (t, rows) = e.target("zz_many", MANY_ROWS).await.unwrap();
            let mut b = EditBatch::new();
            let deleted = if several { 0..6 } else { 1..2 };
            b.delete(&deleted.collect::<Vec<_>>(), |r| rows[r].clone());
            let steps = e.steps(&t, &b).await.unwrap();
            let id = e.q.id();
            e.q.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            if lose {
                far.cut()
            } else {
                e.q.session.cancel()
            }
            let result = loop {
                if let DbEvent::Applied { result, .. } = next(&mut e.q.rx).await {
                    break result;
                }
            };
            let want = match (lose, commits) {
                (true, _) => DbError::CommitUnknown,
                (false, true) => DbError::ApplyCommitted,
                (false, false) => DbError::Cancelled,
            };
            assert_eq!(result.expect_err(&what).why, ApplyError::Db(want), "{what}");
            // The server notices a lost connection as the trigger ends.
            if lose {
                tokio::time::sleep(Duration::from_secs(4)).await;
                *e = Edits::on(url).await;
            }
            let left = e.q.one(MANY_LEFT).await.unwrap();
            let gone = match (commits, several) {
                (true, true) => 2,
                (true, false) => 1,
                (false, _) => 0,
            };
            assert!(left.starts_with(&format!("{} 0 ", 250 - gone)), "{what}: {left}");
        }
    })
    .await;
}

/// A trigger of the table itself, made after its structure was read, whatever it answers: nothing is written.
#[tokio::test]
async fn a_trigger_of_the_table_itself_undoes_many_changes() {
    with_fixture("a_trigger_of_the_table_itself_undoes_many_changes", async |e, url| {
        for sql in MANY {
            e.q.run(sql).await;
        }
        *e = Edits::on(url).await;
        for body in [
            "AFTER DELETE, UPDATE AS SELECT 1 AS a; SELECT 2 AS a",
            "INSTEAD OF DELETE AS SET NOCOUNT ON; SELECT 1 AS a",
            "INSTEAD OF DELETE AS SET NOCOUNT ON",
            "AFTER DELETE AS PRINT 'x'; ROLLBACK TRANSACTION; BEGIN TRANSACTION",
        ] {
            let (t, rows) = e.target("zz_many", MANY_ROWS).await.unwrap();
            let orig = |r: usize| rows[r].clone();
            let mut b = EditBatch::new();
            b.delete(&(0..90).collect::<Vec<_>>(), orig);
            b.set(&[(94, 1)], &text("edited"), orig);
            let steps = e.steps(&t, &b).await.unwrap();
            e.q.run(&format!("CREATE TRIGGER zz_edit.zz_many_t ON zz_edit.zz_many {body}")).await;
            let failed = e.q.apply(steps).await.unwrap_err();
            assert_eq!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::ApplyTriggers) }, "{body}");
            assert_eq!(e.q.one(MANY_LEFT).await.as_deref(), Some("250 0 -1 0"), "{body}");
            e.q.run("DROP TRIGGER zz_edit.zz_many_t").await;
        }
    })
    .await;
}

/// A cancel among many steps stops them, nothing is kept, and the session goes on.
#[tokio::test]
async fn a_cancel_among_many_steps_keeps_nothing() {
    with_fixture("a_cancel_among_many_steps_keeps_nothing", async |e, _| {
        for sql in MANY {
            e.q.run(sql).await;
        }
        let step = |sql: &str, expect| Step {
            sql: sql.into(),
            expect,
            origin: Origin::Row(0),
            one: false,
            alone: false,
            joins: None,
        };
        let mut steps = vec![step("DELETE FROM zz_edit.zz_many WHERE id = 1", Expect::Affected(1))];
        steps.resize(91, step("WAITFOR DELAY '00:00:00.050'; SELECT 1", Expect::Rows(1)));
        let id = e.q.id();
        e.q.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
        tokio::time::sleep(Duration::from_secs(1)).await;
        e.q.session.cancel();
        let start = Instant::now();
        let result = loop {
            if let DbEvent::Applied { result, .. } = next(&mut e.q.rx).await {
                break result;
            }
        };
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        let failed = result.unwrap_err();
        assert_eq!(failed.why, ApplyError::Db(DbError::Cancelled));
        assert!(failed.step.is_some(), "{failed:?}");
        assert_eq!(e.q.one(MANY_LEFT).await.as_deref(), Some("250 0 -1 0"));
    })
    .await;
}

/// What an Apply on another session than the one that read the rows comes to.
#[derive(Debug, PartialEq, Eq)]
enum Comes {
    Applied,
    /// This fact is another one.
    Other(&'static str),
    Hidden(edit::Hidden),
    NoTable,
}

impl Comes {
    fn of(result: Result<Vec<AppliedStep>, ApplyFailure>, names: &[&'static str]) -> Comes {
        match result {
            Ok(_) => Comes::Applied,
            Err(ApplyFailure { step: Some(0), why: ApplyError::Moved(why) }) => match why {
                edit::Moved::NoTable => Comes::NoTable,
                edit::Moved::Hidden(h) => Comes::Hidden(h),
                edit::Moved::Other { name, was, now } => {
                    let known = names.iter().find(|n| **n == name);
                    Comes::Other(known.unwrap_or_else(|| panic!("{name}: {was:?}, {now:?}")))
                }
            },
            Err(failed) => panic!("{failed:?}"),
        }
    }
}

/// Changes go out on another session only where it stands as the one did that read the rows.
#[tokio::test]
async fn another_session_applies_changes_only_where_it_stands_the_same() {
    with_fixture("another_session_applies_changes_only_where_it_stands_the_same", async |e, url| {
        use Comes::{Applied, Hidden, Other};
        use edit::Hidden::{Default, Trigger};
        let child = "CREATE TABLE zz_edit.zz_many_child (id int NOT NULL PRIMARY KEY, \
                     many int NOT NULL REFERENCES zz_edit.zz_many (id) ON DELETE CASCADE)";
        let fires = "CREATE TRIGGER zz_edit.zz_many_child_t ON zz_edit.zz_many_child AFTER DELETE AS SET NOCOUNT ON";
        let uses = "ALTER TABLE zz_edit.zz_many ADD w nvarchar(40) NULL \
                    DEFAULT CONVERT(nvarchar(40), SESSION_CONTEXT(N'who'))";
        let defaults = ["SET DEFAULT", "CASCADE"].map(|action| {
            format!(
                "CREATE TABLE zz_edit.zz_many_child (id int NOT NULL PRIMARY KEY, many int NULL \
                 DEFAULT CONVERT(int, SESSION_CONTEXT(N'who')) REFERENCES zz_edit.zz_many (id) ON DELETE {action})"
            )
        });
        // What is made, what the other session runs before, and what it comes to.
        let cases: Vec<(Vec<&str>, &str, Comes)> = vec![
            (vec![], "", Applied),
            (vec![], "SET DATEFORMAT dmy", Other("DATEFORMAT")),
            (vec![], "SET LANGUAGE Deutsch", Other("DATEFIRST")),
            (vec![], "SET TEXTSIZE 100", Other("TEXTSIZE")),
            (vec![], "SET ANSI_PADDING OFF", Other("@@OPTIONS")),
            (vec![], "SET NOCOUNT ON", Applied),
            (vec![], "SET XACT_ABORT ON", Applied),
            (vec![], "SET CONTEXT_INFO 0x01", Other("CONTEXT_INFO")),
            (vec![], "ALTER TABLE zz_edit.zz_many ADD w int NULL", Other("definition")),
            (vec![], "DROP TABLE zz_edit.zz_many", Comes::NoTable),
            (vec![child], "", Applied),
            (vec![child, fires], "", Hidden(Trigger)),
            (vec![uses], "", Hidden(Default)),
            // A default that the change writes into another table.
            (vec![&defaults[0]], "", Hidden(Default)),
            (vec![&defaults[1]], "", Applied),
        ];
        for (made, before, comes) in cases {
            e.q.run("DROP TABLE IF EXISTS zz_edit.zz_many_child, zz_edit.zz_many").await;
            for sql in MANY.iter().chain(&made) {
                e.q.run(sql).await;
            }
            *e = Edits::on(url).await;
            let (t, rows) = e.target("zz_many", "SELECT * FROM zz_edit.zz_many ORDER BY id").await.unwrap();
            let mut b = EditBatch::new();
            b.delete(&[0], |r| rows[r].clone());
            let steps = e.steps(&t, &b).await.unwrap();
            let place = e.q.place(&t).await.expect("a place");
            *e = Edits::on(url).await;
            if !before.is_empty() {
                e.q.run(before).await;
            }
            let all = [vec![std::sync::Arc::new(place).step(steps[0].origin)], steps].concat();
            let names = ["DATEFORMAT", "DATEFIRST", "TEXTSIZE", "@@OPTIONS", "CONTEXT_INFO", "definition"];
            assert_eq!(Comes::of(e.q.apply(all).await, &names), comes, "{made:?}, {before}");
            if comes != Comes::NoTable {
                let left = e.q.one("SELECT CONVERT(varchar(9), COUNT(*)) FROM zz_edit.zz_many WHERE id = 1").await;
                assert_eq!(left.as_deref(), Some(if comes == Applied { "0" } else { "1" }), "{made:?}, {before}");
            }
        }
        // Not asked in a transaction: an error would roll it back.
        let (t, _) = e.target("zz_keyed", "SELECT * FROM zz_edit.zz_keyed").await.unwrap();
        e.q.run("BEGIN TRANSACTION").await;
        assert_eq!(e.q.place(&t).await, Err(DbError::TxWouldRollBack));
        e.q.run("ROLLBACK TRANSACTION").await;
    })
    .await;
}
