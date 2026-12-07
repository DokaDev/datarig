//! The metadata session against a real SQL Server (2022 and 2025 in CI's `integration (SQL
//! Server)` jobs): what it says when it opens (the schemas, the completion catalogue, the keys),
//! the tables and views of a schema with their estimates, the profile's database alone, a
//! table's structure and keys (identity, computed, sparse, temporal, heap, clustered
//! columnstore, a disabled check), a read that would wait for a lock giving up within a second,
//! and the DDL of tables, views and routines (a table's runs again to the same DDL), and a
//! foreign key to a table the user cannot see (not known whole, its DDL refused).
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). The objects made are in schemas `zz_meta`,
//! `zz_meta_lock`, `zz_meta_ddl` and `zz_fkvis` of the profile's database, dropped before and
//! after; the last test also makes login and user `zz_fkvis` through
//! `DATARIG_TEST_MSSQL_ADMIN_URL` (a login that may make logins; unset, it prints `SKIPPED`). The
//! tests run one at a time ([`SERIAL`]): a schema change one leaves uncommitted would make
//! another's catalogue read give up.

use datarig_core::driver::keys::KeyCatalog;
use datarig_core::driver::structure::{
    ColumnFill, FkAction, RelationKind, StructureGroup, TableStructure, TriggerEvent, TriggerTiming,
};
use datarig_core::driver::{
    ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, SchemaObjects, Session, SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::complete::Catalog;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Held by each test while it runs.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    let opts = ConnectOptions::new(100, role, "zz-meta");
    let session = MssqlDriver.connect(&profile(url), role, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// Runs `sql` (one batch) on query session `q`; it must succeed.
async fn run(q: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) {
    q.send(DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    loop {
        match next(rx).await {
            DbEvent::Done { id: i, .. } | DbEvent::Page { id: i, .. } if i == id => return,
            DbEvent::Failed { id: i, error, .. } if i == id => panic!("{sql}: {error:?}"),
            _ => {}
        }
    }
}

/// Drops schema `schema` and what this file makes in it, when there.
async fn drop_fixture(q: &Session, rx: &mut UnboundedReceiver<DbEvent>, schema: &str) {
    let sql = format!(
        "IF OBJECT_ID(N'{schema}.zz_hist', N'U') IS NOT NULL \
             ALTER TABLE {schema}.zz_hist SET (SYSTEM_VERSIONING = OFF); \
         DROP VIEW IF EXISTS {schema}.zz_big; \
         DROP TABLE IF EXISTS {schema}.zz_orders, {schema}.zz_users, {schema}.zz_heap, {schema}.zz_facts, \
             {schema}.zz_hist, {schema}.zz_hist_history; \
         IF SCHEMA_ID(N'{schema}') IS NOT NULL EXEC (N'DROP SCHEMA {schema}')"
    );
    run(q, rx, 900, &sql).await;
}

/// The fixture: tables with identity, computed, sparse, rowversion, temporal and collated
/// columns, a heap, a clustered columnstore, a view and a trigger.
async fn make_fixture(q: &Session, rx: &mut UnboundedReceiver<DbEvent>) {
    drop_fixture(q, rx, "zz_meta").await;
    let batches = [
        "CREATE SCHEMA zz_meta",
        "CREATE TABLE zz_meta.zz_users (\
             id int IDENTITY(10, 5) NOT NULL CONSTRAINT zz_users_pk PRIMARY KEY CLUSTERED, \
             email nvarchar(200) COLLATE Latin1_General_CS_AS NOT NULL CONSTRAINT zz_users_email UNIQUE, \
             note varchar(max) SPARSE NULL, \
             created datetime2(3) NOT NULL CONSTRAINT zz_users_created DEFAULT (sysutcdatetime()), \
             CONSTRAINT zz_users_email_at CHECK (email LIKE N'%@%'))",
        "ALTER TABLE zz_meta.zz_users NOCHECK CONSTRAINT zz_users_email_at",
        "CREATE TABLE zz_meta.zz_orders (\
             id bigint NOT NULL, line smallint NOT NULL, \
             user_id int NOT NULL CONSTRAINT zz_orders_user FOREIGN KEY REFERENCES zz_meta.zz_users (id) \
                 ON DELETE CASCADE, \
             total decimal(12, 2) NOT NULL CONSTRAINT zz_orders_total CHECK (total >= 0), \
             half AS (total / 2) PERSISTED, \
             code AS (upper(CAST(id AS varchar(20)))), \
             stamp rowversion, \
             CONSTRAINT zz_orders_pk PRIMARY KEY NONCLUSTERED (id, line DESC))",
        "CREATE INDEX zz_orders_user_ix ON zz_meta.zz_orders (user_id) INCLUDE (total) WHERE total > 100",
        "CREATE TABLE zz_meta.zz_heap (a int NULL, b nchar(10) NULL)",
        "CREATE TABLE zz_meta.zz_facts (k int NOT NULL, v float NULL)",
        "CREATE CLUSTERED COLUMNSTORE INDEX zz_facts_cci ON zz_meta.zz_facts",
        "CREATE TABLE zz_meta.zz_hist (\
             id int NOT NULL CONSTRAINT zz_hist_pk PRIMARY KEY, v int NULL, \
             valid_from datetime2 GENERATED ALWAYS AS ROW START HIDDEN NOT NULL, \
             valid_to datetime2 GENERATED ALWAYS AS ROW END HIDDEN NOT NULL, \
             PERIOD FOR SYSTEM_TIME (valid_from, valid_to)) \
         WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = zz_meta.zz_hist_history))",
        "CREATE VIEW zz_meta.zz_big AS SELECT id, total FROM zz_meta.zz_orders WHERE total > 100",
        "CREATE TRIGGER zz_meta.zz_orders_audit ON zz_meta.zz_orders AFTER INSERT, UPDATE AS SET NOCOUNT ON;",
        "INSERT INTO zz_meta.zz_users (email) VALUES (N'a@x'), (N'b@x')",
        // A row of a clustered columnstore stays in its delta store.
        "INSERT INTO zz_meta.zz_facts VALUES (1, 1.5)",
    ];
    for (i, sql) in (1u64..).zip(batches) {
        run(q, rx, i, sql).await;
    }
}

/// The answer to a metadata command, the events before it skipped.
async fn meta<T>(rx: &mut UnboundedReceiver<DbEvent>, pick: impl Fn(DbEvent) -> Option<T>) -> T {
    loop {
        if let Some(t) = pick(next(rx).await) {
            return t;
        }
    }
}

async fn structure(m: &Session, rx: &mut UnboundedReceiver<DbEvent>, table: &str) -> TableStructure {
    m.send(DbCommand::LoadStructure { schema: "zz_meta".into(), table: table.into() });
    let result = meta(rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    *result.unwrap_or_else(|e| panic!("the structure of {table}: {e:?}"))
}

#[tokio::test]
async fn the_metadata_session_reads_the_tree_keys_and_structure() {
    let Some(url) = url("the_metadata_session_reads_the_tree_keys_and_structure") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    make_fixture(&q, &mut qrx).await;
    let (m, mut rx) = open(&url, SessionRole::Meta).await;

    // What it says when it opens: the schemas, the catalogue, the keys.
    let schemas = meta(&mut rx, |e| match e {
        DbEvent::Schemas(r) => Some(r),
        _ => None,
    })
    .await
    .expect("the schemas");
    assert!(schemas.contains(&"dbo".to_string()) && schemas.contains(&"zz_meta".to_string()), "{schemas:?}");
    for system in ["sys", "INFORMATION_SCHEMA", "db_owner", "db_datareader"] {
        assert!(!schemas.contains(&system.to_string()), "{system} is the server's: {schemas:?}");
    }
    let catalog: Catalog = meta(&mut rx, |e| match e {
        DbEvent::Catalog(r) => Some(r),
        _ => None,
    })
    .await
    .expect("the catalogue");
    let orders = catalog.relations.iter().find(|r| r.schema == "zz_meta" && r.name == "zz_orders").expect("zz_orders");
    let cols: Vec<(&str, &str)> = orders.columns.iter().map(|c| (c.name.as_str(), c.type_name.as_str())).collect();
    assert_eq!(
        cols,
        [
            ("id", "bigint"),
            ("line", "smallint"),
            ("user_id", "int"),
            ("total", "decimal(12,2)"),
            ("half", "decimal(16,6)"),
            ("code", "varchar(20)"),
            ("stamp", "timestamp"),
        ]
    );
    let big = catalog.relations.iter().find(|r| r.name == "zz_big").expect("the view");
    assert!(big.is_view && big.columns.len() == 2);
    let keys: KeyCatalog = meta(&mut rx, |e| match e {
        DbEvent::Keys(r) => Some(r),
        _ => None,
    })
    .await
    .expect("the keys");
    let marks = |t: &str, c: &str| keys.marks_by_name("zz_meta", t, c);
    assert!(marks("zz_orders", "id").pk && marks("zz_orders", "line").pk);
    assert!(marks("zz_orders", "user_id").fk && !marks("zz_orders", "total").any());
    assert!(marks("zz_users", "email").unique && marks("zz_users", "id").pk);

    // The profile's database alone.
    m.send(DbCommand::LoadDatabases);
    let databases = meta(&mut rx, |e| match e {
        DbEvent::Databases(r) => Some(r),
        _ => None,
    })
    .await
    .expect("the databases");
    assert_eq!(databases, ["shop"]);

    // The tables and views of a schema, the tables with their estimates.
    m.send(DbCommand::LoadObjects { schema: "zz_meta".into() });
    let objects: SchemaObjects = meta(&mut rx, |e| match e {
        DbEvent::Objects { result, .. } => Some(result),
        _ => None,
    })
    .await
    .expect("the objects");
    assert_eq!(objects.tables, ["zz_facts", "zz_heap", "zz_hist", "zz_hist_history", "zz_orders", "zz_users"]);
    assert_eq!(objects.views, ["zz_big"]);
    assert_eq!(objects.stats.get("zz_users").and_then(|s| s.rows), Some(2));
    assert!(objects.stats.get("zz_users").and_then(|s| s.bytes).is_some_and(|b| b > 0));
    assert!(objects.stats.get("zz_facts").and_then(|s| s.bytes).is_some_and(|b| b > 0), "its delta store counts");

    // A table's structure: identity, a collation of its own, sparse, a named default.
    let users = structure(&m, &mut rx, "zz_users").await;
    assert_eq!(users.kind, RelationKind::Table);
    let col = |s: &TableStructure, n: &str| s.columns.iter().find(|c| c.name == n).cloned().expect(n);
    let types: Vec<(String, String)> = users.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect();
    assert_eq!(
        types,
        [
            ("id".into(), "int".into()),
            ("email".into(), "nvarchar(200)".into()),
            ("note".into(), "varchar(max)".into()),
            ("created".into(), "datetime2(3)".into())
        ]
    );
    assert_eq!(col(&users, "id").fill, ColumnFill::IdentityAlways);
    assert_eq!(col(&users, "created").default.as_deref(), Some("(sysutcdatetime())"));
    assert!(col(&users, "created").not_null && !col(&users, "note").not_null);
    assert_eq!(col(&users, "email").collation.map(|c| c.name), Some("Latin1_General_CS_AS".to_string()));
    assert_eq!(col(&users, "id").collation, None);
    // Every text column says its collation, the database's too; a type of a code page that code
    // page (a Unicode type none).
    assert_eq!(col(&users, "email").collation.and_then(|c| c.charset), None);
    let note = col(&users, "note").collation.expect("the database's collation");
    assert!(note.charset.as_deref().and_then(|p| p.parse::<u32>().ok()).is_some_and(|p| p > 0), "{note:?}");
    let pk = users.primary_key.clone().expect("a primary key");
    assert_eq!((pk.name.as_str(), pk.columns.as_slice()), ("zz_users_pk", ["id".to_string()].as_slice()));
    assert_eq!(pk.definition, "PRIMARY KEY CLUSTERED ([id])");
    assert_eq!(users.unique_constraints.len(), 1);
    assert_eq!(users.unique_constraints[0].definition, "UNIQUE NONCLUSTERED ([email])");
    assert_eq!(users.estimated_rows, Some(2));
    // A disabled check is kept, and said not to be enforced.
    let at = users.checks.iter().find(|c| c.name == "zz_users_email_at").expect("the disabled check");
    assert!(!at.enforced(), "{at:?}");

    // Computed columns, a descending key, a foreign key, a check, a filtered index, a trigger.
    let orders = structure(&m, &mut rx, "zz_orders").await;
    assert_eq!(col(&orders, "half").fill, ColumnFill::Stored("([total]/(2))".into()));
    assert_eq!(col(&orders, "code").fill, ColumnFill::Virtual("(upper(CONVERT([varchar](20),[id])))".into()));
    let pk = orders.primary_key.clone().expect("a primary key");
    assert_eq!(pk.definition, "PRIMARY KEY NONCLUSTERED ([id], [line] DESC)");
    let fk = &orders.foreign_keys[0];
    assert_eq!(
        (fk.name.as_str(), fk.ref_schema.as_str(), fk.ref_table.as_str()),
        ("zz_orders_user", "zz_meta", "zz_users")
    );
    assert_eq!((fk.on_delete, fk.on_update), (FkAction::Cascade, FkAction::NoAction));
    assert_eq!(fk.definition, "FOREIGN KEY ([user_id]) REFERENCES [zz_meta].[zz_users] ([id]) ON DELETE CASCADE");
    let check = &orders.checks[0];
    assert_eq!((check.name.as_str(), check.expression.as_str()), ("zz_orders_total", "([total]>=(0))"));
    assert_eq!(check.columns, ["total"]);
    let ix = orders.indexes.iter().find(|i| i.name == "zz_orders_user_ix").expect("the index");
    assert_eq!(
        (ix.columns.as_slice(), ix.include.as_slice()),
        (["[user_id]".to_string()].as_slice(), ["[total]".to_string()].as_slice())
    );
    assert_eq!(ix.predicate.as_deref(), Some("([total]>(100))"));
    assert_eq!(ix.method, "nonclustered");
    assert!(!ix.unique && !ix.primary && !ix.constraint);
    let pk_ix = orders.indexes.iter().find(|i| i.primary).expect("the primary key's index");
    assert_eq!(pk_ix.options, ["", "DESC"]);
    let t = &orders.triggers[0];
    assert_eq!(t.name, "zz_orders_audit");
    assert_eq!(
        (t.timing, t.events.as_slice()),
        (TriggerTiming::After, [TriggerEvent::Insert, TriggerEvent::Update].as_slice())
    );
    assert!(t.enabled && !t.for_each_row);

    // A heap has no index; a clustered columnstore is one.
    let heap = structure(&m, &mut rx, "zz_heap").await;
    assert!(heap.indexes.is_empty() && heap.primary_key.is_none());
    assert_eq!(col(&heap, "b").type_name, "nchar(10)");
    let facts = structure(&m, &mut rx, "zz_facts").await;
    assert_eq!(facts.indexes.iter().map(|i| i.method.as_str()).collect::<Vec<_>>(), ["clustered columnstore"]);

    // A temporal table's period columns are hidden from `SELECT *`.
    let hist = structure(&m, &mut rx, "zz_hist").await;
    assert!(col(&hist, "valid_from").invisible && col(&hist, "valid_to").invisible && !col(&hist, "v").invisible);

    // A view: its columns.
    let view = structure(&m, &mut rx, "zz_big").await;
    assert_eq!(view.kind, RelationKind::View);
    assert_eq!(view.columns.len(), 2);

    // The keys that make an order total.
    m.send(DbCommand::LoadTableKeys { id: 7, schema: "zz_meta".into(), table: "zz_users".into() });
    let keys = meta(&mut rx, |e| match e {
        DbEvent::TableKeys { id: 7, result } => Some(result),
        _ => None,
    })
    .await
    .expect("the keys");
    assert_eq!(keys.primary_key, ["id"]);
    assert_eq!(keys.unique_not_null, [["email".to_string()]]);
    assert_eq!(keys.columns.map(|c| c.len()), Some(4));

    // A table that is not there.
    m.send(DbCommand::LoadStructure { schema: "zz_meta".into(), table: "zz_none".into() });
    let missing = meta(&mut rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    assert!(matches!(missing, Err(DbError::NotFound)), "{missing:?}");

    // It never runs statements.
    m.send(DbCommand::Execute {
        id: 3,
        statements: vec!["DELETE FROM zz_meta.zz_users".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    let refused = meta(&mut rx, |e| match e {
        DbEvent::Failed { id: 3, error, .. } => Some(error),
        _ => None,
    })
    .await;
    assert!(matches!(refused, DbError::NotSupported));

    drop(m);
    drop_fixture(&q, &mut qrx, "zz_meta").await;
}

/// A read behind a schema change another session has not committed is sent again a few times
/// (the session never waits for a lock inside the server), then gives up: the table's structure
/// and the keys of the tree answer that it is locked, each after the pauses between its tries
/// (0.6 s in all) and well within a few seconds. The change may be of another table: the
/// structure of one gives up behind a table made in a transaction not committed yet.
#[tokio::test]
async fn a_read_behind_another_sessions_schema_change_gives_up_within_a_second() {
    let Some(url) = url("a_read_behind_another_sessions_schema_change_gives_up_within_a_second") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    run(&q, &mut qrx, 1, "IF SCHEMA_ID(N'zz_meta_lock') IS NOT NULL BEGIN DROP TABLE IF EXISTS zz_meta_lock.zz_t; EXEC (N'DROP SCHEMA zz_meta_lock') END").await;
    run(&q, &mut qrx, 2, "CREATE SCHEMA zz_meta_lock").await;
    run(&q, &mut qrx, 3, "CREATE TABLE zz_meta_lock.zz_t (a int NOT NULL)").await;
    let (m, mut rx) = open(&url, SessionRole::Meta).await;
    let opened = meta(&mut rx, |e| match e {
        DbEvent::Keys(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(opened.is_ok(), "{opened:?}");
    // A schema change another session has not committed holds the table's schema lock.
    run(&q, &mut qrx, 4, "BEGIN TRAN; ALTER TABLE zz_meta_lock.zz_t ADD b int NULL").await;
    let tried = Duration::from_millis(600);
    let start = Instant::now();
    m.send(DbCommand::LoadStructure { schema: "zz_meta_lock".into(), table: "zz_t".into() });
    let result = meta(&mut rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    let took = start.elapsed();
    assert!(matches!(result, Err(DbError::Locked)), "{result:?}");
    assert!(took >= tried && took < Duration::from_secs(4), "{took:?}");
    let start = Instant::now();
    m.send(DbCommand::LoadKeys);
    let keys = meta(&mut rx, |e| match e {
        DbEvent::Keys(result) => Some(result),
        _ => None,
    })
    .await;
    let took = start.elapsed();
    assert!(matches!(keys, Err(DbError::Locked)), "{keys:?}");
    assert!(took >= tried && took < Duration::from_secs(4), "{took:?}");
    run(&q, &mut qrx, 5, "ROLLBACK").await;
    // The change rolled back, the same reads answer.
    m.send(DbCommand::LoadKeys);
    let keys = meta(&mut rx, |e| match e {
        DbEvent::Keys(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(keys.is_ok(), "{keys:?}");
    // A schema change of another table, not committed, is in the way too: the structure reads
    // the catalogue's foreign keys, checks and triggers by views that pass every table's rows.
    run(&q, &mut qrx, 6, "BEGIN TRAN; CREATE TABLE zz_meta_lock.zz_other (a int NOT NULL)").await;
    m.send(DbCommand::LoadStructure { schema: "zz_meta_lock".into(), table: "zz_t".into() });
    let result = meta(&mut rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    assert!(matches!(result, Err(DbError::Locked)), "{result:?}");
    run(&q, &mut qrx, 7, "ROLLBACK").await;
    m.send(DbCommand::LoadStructure { schema: "zz_meta_lock".into(), table: "zz_t".into() });
    let result = meta(&mut rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    assert!(result.is_ok(), "{result:?}");
    drop(m);
    run(&q, &mut qrx, 8, "DROP TABLE zz_meta_lock.zz_t; EXEC (N'DROP SCHEMA zz_meta_lock')").await;
}

/// The DDL of `object`.
async fn ddl(
    m: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    object: datarig_core::driver::ddl::DdlObject,
) -> Result<datarig_core::driver::ddl::DdlSource, DbError> {
    m.send(DbCommand::LoadDdl { id, object });
    meta(rx, |e| match e {
        DbEvent::Ddl { id: i, result } if i == id => Some(result),
        _ => None,
    })
    .await
}

/// The text of a DDL answer, which must be the server's (or the writer's) text.
fn ddl_text(r: Result<datarig_core::driver::ddl::DdlSource, DbError>) -> String {
    match r {
        Ok(datarig_core::driver::ddl::DdlSource::Verbatim { text, database, .. }) => {
            assert_eq!(database.as_deref(), Some("shop"));
            text
        }
        other => panic!("a text: {other:?}"),
    }
}

/// Runs a DDL text on query session `q`, a batch at each `GO` line.
async fn run_script(q: &Session, rx: &mut UnboundedReceiver<DbEvent>, text: &str) {
    let mut batch = String::new();
    let mut id = 500;
    for line in text.lines() {
        if line.trim() == "GO" {
            id += 1;
            run(q, rx, id, &batch).await;
            batch.clear();
        } else {
            batch.push_str(line);
            batch.push('\n');
        }
    }
    assert!(batch.trim().is_empty(), "every statement ends with GO: {batch:?}");
}

const DROP_DDL: &str = "IF OBJECT_ID(N'zz_meta_ddl.zz_h', N'U') IS NOT NULL \
         ALTER TABLE zz_meta_ddl.zz_h SET (SYSTEM_VERSIONING = OFF); \
     DROP VIEW IF EXISTS zz_meta_ddl.zz_v; DROP PROCEDURE IF EXISTS zz_meta_ddl.zz_p, zz_meta_ddl.zz_secret; \
     DROP FUNCTION IF EXISTS zz_meta_ddl.zz_f; \
     DROP TABLE IF EXISTS zz_meta_ddl.zz_ddl, zz_meta_ddl.zz_h, zz_meta_ddl.zz_h_history, zz_meta_ddl.zz_mem; \
     IF SCHEMA_ID(N'zz_meta_ddl') IS NOT NULL EXEC (N'DROP SCHEMA zz_meta_ddl')";

#[tokio::test]
async fn the_ddl_of_tables_views_and_routines_runs_again_to_the_same_ddl() {
    use datarig_core::driver::ddl::DdlObject;
    let Some(url) = url("the_ddl_of_tables_views_and_routines_runs_again_to_the_same_ddl") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    run(&q, &mut qrx, 1, DROP_DDL).await;
    let batches = [
        "CREATE SCHEMA zz_meta_ddl",
        "CREATE TABLE zz_meta_ddl.zz_ddl (\
             id int IDENTITY(100, 2) NOT NULL CONSTRAINT zz_ddl_pk PRIMARY KEY NONCLUSTERED, \
             code nvarchar(20) COLLATE Latin1_General_CS_AS NOT NULL CONSTRAINT zz_ddl_code DEFAULT (N'x'), \
             n decimal(10, 2) NOT NULL CONSTRAINT zz_ddl_n CHECK (n >= 0), \
             twice AS (n * 2) PERSISTED NOT NULL, \
             upper_code AS (upper(code)), \
             note varchar(100) SPARSE NULL, \
             g uniqueidentifier ROWGUIDCOL NOT NULL CONSTRAINT zz_ddl_g DEFAULT (newid()), \
             stamp rowversion, \
             CONSTRAINT zz_ddl_code_u UNIQUE CLUSTERED (code DESC), \
             parent int NULL CONSTRAINT zz_ddl_parent REFERENCES zz_meta_ddl.zz_ddl (id), \
             CONSTRAINT zz_ddl_off CHECK (id > 0))",
        "ALTER TABLE zz_meta_ddl.zz_ddl NOCHECK CONSTRAINT zz_ddl_off, zz_ddl_parent",
        "CREATE INDEX zz_ddl_ix ON zz_meta_ddl.zz_ddl (n) INCLUDE (note) WHERE n > 10",
        "CREATE TRIGGER zz_meta_ddl.zz_ddl_t ON zz_meta_ddl.zz_ddl AFTER DELETE AS SET NOCOUNT ON;",
        "DISABLE TRIGGER zz_meta_ddl.zz_ddl_t ON zz_meta_ddl.zz_ddl",
        "CREATE TABLE zz_meta_ddl.zz_h (id int NOT NULL CONSTRAINT zz_h_pk PRIMARY KEY, \
             valid_from datetime2 GENERATED ALWAYS AS ROW START HIDDEN NOT NULL, \
             valid_to datetime2 GENERATED ALWAYS AS ROW END HIDDEN NOT NULL, \
             PERIOD FOR SYSTEM_TIME (valid_from, valid_to)) \
         WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = zz_meta_ddl.zz_h_history))",
        "CREATE VIEW zz_meta_ddl.zz_v AS SELECT id, n FROM zz_meta_ddl.zz_ddl",
        "CREATE PROCEDURE zz_meta_ddl.zz_p AS SELECT 1",
        "CREATE PROCEDURE zz_meta_ddl.zz_secret WITH ENCRYPTION AS SELECT 2",
        "CREATE FUNCTION zz_meta_ddl.zz_f (@a int) RETURNS int AS BEGIN RETURN @a + 1 END",
    ];
    for (i, sql) in (2u64..).zip(batches) {
        run(&q, &mut qrx, i, sql).await;
    }
    let (m, mut rx) = open(&url, SessionRole::Meta).await;
    let relation = |name: &str| DdlObject::Relation { schema: "zz_meta_ddl".into(), name: name.into() };

    // A table's statements run again (once it is dropped) to a table whose DDL is the same.
    let table = ddl_text(ddl(&m, &mut rx, 1, relation("zz_ddl")).await);
    assert!(table.starts_with("-- Written by datarig from the catalogue\n"), "{table}");
    for part in [
        "[id] int IDENTITY(100, 2) NOT NULL",
        "[code] nvarchar(20) COLLATE Latin1_General_CS_AS NOT NULL CONSTRAINT [zz_ddl_code] DEFAULT (N'x')",
        "[twice] AS ([n]*(2)) PERSISTED NOT NULL",
        "[note] varchar(100) SPARSE NULL",
        "[g] uniqueidentifier ROWGUIDCOL NOT NULL",
        "CONSTRAINT [zz_ddl_pk] PRIMARY KEY NONCLUSTERED ([id])",
        "CONSTRAINT [zz_ddl_code_u] UNIQUE CLUSTERED ([code] DESC)",
        "CONSTRAINT [zz_ddl_n] CHECK ([n]>=(0))",
        "CONSTRAINT [zz_ddl_off] CHECK ([id]>(0)),\n",
        "CONSTRAINT [zz_ddl_parent] FOREIGN KEY ([parent]) REFERENCES [zz_meta_ddl].[zz_ddl] ([id])\n",
        "ALTER TABLE [zz_meta_ddl].[zz_ddl] NOCHECK CONSTRAINT [zz_ddl_off];\nGO\n",
        "ALTER TABLE [zz_meta_ddl].[zz_ddl] NOCHECK CONSTRAINT [zz_ddl_parent];\nGO\n",
        "DISABLE TRIGGER [zz_meta_ddl].[zz_ddl_t] ON [zz_meta_ddl].[zz_ddl];\nGO\n",
        "CREATE NONCLUSTERED INDEX [zz_ddl_ix] ON [zz_meta_ddl].[zz_ddl] ([n]) INCLUDE ([note]) WHERE ([n]>(10));\nGO\n",
        "CREATE TRIGGER zz_meta_ddl.zz_ddl_t ON zz_meta_ddl.zz_ddl AFTER DELETE AS SET NOCOUNT ON;\nGO\n",
    ] {
        assert!(table.contains(part), "{part:?} in {table}");
    }
    // An index's DDL is its table's.
    let index = DdlObject::Index { schema: "zz_meta_ddl".into(), name: "zz_ddl_ix".into() };
    assert_eq!(ddl_text(ddl(&m, &mut rx, 2, index).await), table);
    run(&q, &mut qrx, 20, "DROP TABLE zz_meta_ddl.zz_ddl").await;
    run_script(&q, &mut qrx, &table).await;
    assert_eq!(ddl_text(ddl(&m, &mut rx, 3, relation("zz_ddl")).await), table);

    // A temporal table's, with its period and history table.
    let temporal = ddl_text(ddl(&m, &mut rx, 4, relation("zz_h")).await);
    assert!(temporal.contains("PERIOD FOR SYSTEM_TIME ([valid_from], [valid_to])"), "{temporal}");
    assert!(temporal.contains("[valid_from] datetime2(7) GENERATED ALWAYS AS ROW START HIDDEN NOT NULL"), "{temporal}");
    assert!(
        temporal.contains(") WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = [zz_meta_ddl].[zz_h_history]));"),
        "{temporal}"
    );
    run(
        &q,
        &mut qrx,
        21,
        "ALTER TABLE zz_meta_ddl.zz_h SET (SYSTEM_VERSIONING = OFF); DROP TABLE zz_meta_ddl.zz_h, zz_meta_ddl.zz_h_history",
    )
    .await;
    run_script(&q, &mut qrx, &temporal).await;
    assert_eq!(ddl_text(ddl(&m, &mut rx, 5, relation("zz_h")).await), temporal);

    // A procedure, a function, a trigger: the server's text.
    let named = |name: &str| DdlObject::Named { name: name.into(), schema: None };
    let p = ddl_text(ddl(&m, &mut rx, 6, named("proc zz_meta_ddl.zz_p")).await);
    assert_eq!(p, "CREATE PROCEDURE zz_meta_ddl.zz_p AS SELECT 1\nGO\n");
    let f = ddl_text(ddl(&m, &mut rx, 7, named("[zz_meta_ddl].[zz_f]")).await);
    assert!(f.starts_with("CREATE FUNCTION zz_meta_ddl.zz_f (@a int)"), "{f}");
    let trigger = DdlObject::Trigger { schema: "zz_meta_ddl".into(), table: "zz_ddl".into(), name: "zz_ddl_t".into() };
    let t = ddl_text(ddl(&m, &mut rx, 8, trigger).await);
    assert!(t.starts_with("CREATE TRIGGER zz_meta_ddl.zz_ddl_t"), "{t}");
    // A view: run again, the same.
    let v = ddl_text(ddl(&m, &mut rx, 9, relation("zz_v")).await);
    assert_eq!(v, "CREATE VIEW zz_meta_ddl.zz_v AS SELECT id, n FROM zz_meta_ddl.zz_ddl\nGO\n");

    // What has no text, names nothing or is not a name.
    assert_eq!(ddl(&m, &mut rx, 10, named("zz_meta_ddl.zz_secret")).await, Err(DbError::DefinitionNotGiven));
    assert_eq!(ddl(&m, &mut rx, 11, named("zz_meta_ddl.zz_none")).await, Err(DbError::NotFound));
    assert_eq!(ddl(&m, &mut rx, 12, named("zz_meta_ddl zz_p")).await, Err(DbError::NotAName));
    assert_eq!(ddl(&m, &mut rx, 13, named("other.zz_meta_ddl.zz_p")).await, Err(DbError::NotFound));
    let index_of_view = DdlObject::Index { schema: "zz_meta_ddl".into(), name: "zz_none".into() };
    assert_eq!(ddl(&m, &mut rx, 14, index_of_view).await, Err(DbError::NotFound));

    drop(m);
    run(&q, &mut qrx, 30, DROP_DDL).await;
}

/// `url` with the user and password swapped for `user` and `password`.
fn limited_url(url: &str, user: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("a URL with a scheme");
    let (_, host) = rest.rsplit_once('@').expect("a URL with a user");
    format!("{scheme}://{user}:{password}@{host}")
}

/// A foreign key to a table the user cannot see. SQL Server lists the key (the user sees the
/// table it is on), but not the table it references: no name, no columns. The key is not
/// dropped silently: the Foreign Keys group says it is not known whole, the key still marks
/// its column, and the table's DDL, which could not be written with the key, is refused.
#[tokio::test]
async fn a_key_to_a_table_the_user_cannot_see_is_not_dropped_silently() {
    use datarig_core::driver::ddl::DdlObject;
    let Some(url) = url("a_key_to_a_table_the_user_cannot_see_is_not_dropped_silently") else { return };
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let (a, mut arx) = open(&admin, SessionRole::Query).await;
    let db = "shop";
    // The test's own sessions of the login end first: a login with a session cannot be dropped,
    // and the metadata session's may still be closing (one that ends before its KILL is fine).
    let drop_login = format!(
        "DECLARE @k nvarchar(max) = N''; \
         SELECT @k += N'KILL ' + CAST(session_id AS nvarchar(10)) + N'; ' \
             FROM sys.dm_exec_sessions WHERE login_name = N'zz_fkvis'; \
         BEGIN TRY EXEC (@k) END TRY BEGIN CATCH END CATCH; \
         DECLARE @n int = 0; \
         WHILE @n < 50 AND EXISTS (SELECT 1 FROM sys.dm_exec_sessions WHERE login_name = N'zz_fkvis') \
         BEGIN WAITFOR DELAY '00:00:00.100'; SET @n += 1 END; \
         IF EXISTS (SELECT 1 FROM {db}.sys.database_principals WHERE name = N'zz_fkvis') \
             EXEC (N'USE {db}; DROP USER zz_fkvis'); \
         IF SUSER_ID(N'zz_fkvis') IS NOT NULL DROP LOGIN zz_fkvis"
    );
    let drop_tables = "DROP TABLE IF EXISTS zz_fkvis.c, zz_fkvis.p; \
         IF SCHEMA_ID(N'zz_fkvis') IS NOT NULL EXEC (N'DROP SCHEMA zz_fkvis')";
    run(&q, &mut qrx, 1, drop_tables).await;
    run(&a, &mut arx, 2, &drop_login).await;
    run(&q, &mut qrx, 3, "CREATE SCHEMA zz_fkvis").await;
    run(&q, &mut qrx, 4, "CREATE TABLE zz_fkvis.p (id int NOT NULL CONSTRAINT zz_fkvis_p_pk PRIMARY KEY)").await;
    run(
        &q,
        &mut qrx,
        5,
        "CREATE TABLE zz_fkvis.c (id int NOT NULL CONSTRAINT zz_fkvis_c_pk PRIMARY KEY, \
             pid int NULL CONSTRAINT zz_fkvis_c_p FOREIGN KEY REFERENCES zz_fkvis.p (id))",
    )
    .await;
    run(
        &a,
        &mut arx,
        6,
        &format!(
            "CREATE LOGIN zz_fkvis WITH PASSWORD = N'Zz-fkvis-pw-1', DEFAULT_DATABASE = {db}, CHECK_POLICY = OFF; \
             EXEC (N'USE {db}; CREATE USER zz_fkvis FOR LOGIN zz_fkvis; GRANT SELECT ON zz_fkvis.c TO zz_fkvis')"
        ),
    )
    .await;
    let (m, mut rx) = open(&limited_url(&url, "zz_fkvis", "Zz-fkvis-pw-1"), SessionRole::Meta).await;
    m.send(DbCommand::LoadStructure { schema: "zz_fkvis".into(), table: "c".into() });
    let c = meta(&mut rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    m.send(DbCommand::LoadTableKeys { id: 7, schema: "zz_fkvis".into(), table: "c".into() });
    let keys = meta(&mut rx, |e| match e {
        DbEvent::TableKeys { id: 7, result } => Some(result),
        _ => None,
    })
    .await;
    let table = DdlObject::Relation { schema: "zz_fkvis".into(), name: "c".into() };
    let script = ddl(&m, &mut rx, 8, table).await;
    drop(m);
    run(&a, &mut arx, 9, &drop_login).await;
    run(&q, &mut qrx, 10, drop_tables).await;

    let c = *c.expect("the structure of c");
    assert!(c.foreign_keys.is_empty(), "{:?}", c.foreign_keys);
    assert_eq!(c.hidden, [StructureGroup::ForeignKeys], "not known whole, rather than none");
    let columns = keys.expect("the keys of c").columns.expect("its columns");
    let fk: Vec<_> = columns.iter().filter(|c| c.foreign_key).map(|c| c.name.as_str()).collect();
    assert_eq!(fk, ["pid"]);
    assert_eq!(script, Err(DbError::ReferenceHidden));
}
