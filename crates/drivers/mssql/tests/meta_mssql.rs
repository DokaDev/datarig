//! The metadata session against a real SQL Server (2022 and 2025 in CI's `integration (SQL
//! Server)` jobs): what it says when it opens (the schemas, the completion catalogue, the keys),
//! the tables and views of a schema with their estimates, the profile's database alone, a
//! table's structure and keys (identity, computed, sparse, temporal, heap, clustered
//! columnstore, a disabled check), a read that would wait for a lock giving up within a second,
//! and the DDL of tables, views and routines (a table's runs again to the same DDL), and a
//! foreign key to a table the user cannot see (not known whole, its DDL refused), and the links
//! between tables the keys read when the session opens.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). The objects made are in schemas `zz_meta`,
//! `zz_meta_lock`, `zz_meta_other`, `zz_meta_own`, `zz_meta_ddl`, `zz_meta_chg`,
//! `zz_meta_chg_quiet`, `zz_meta_rt`, `zz_rtvis`, `zz_fkvis` and
//! `zz_it_rel_<pid>`, `zz_it_rel2_<pid>`, `zz_it_vis_<pid>` of the profile's database, dropped
//! before and after; two tests also make a login and user (`zz_fkvis`, `zz_it_vis_<pid>`)
//! through `DATARIG_TEST_MSSQL_ADMIN_URL` (a login that may make logins; unset, they print
//! `SKIPPED`). The tests run one at a time ([`SERIAL`]): a schema change one leaves uncommitted would make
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

    // The databases the login may open (contexts_mssql.rs looks at the list closer).
    m.send(DbCommand::LoadDatabases);
    let databases = meta(&mut rx, |e| match e {
        DbEvent::Databases(r) => Some(r),
        _ => None,
    })
    .await
    .expect("the databases");
    assert!(databases.iter().any(|d| d == "shop") && databases.iter().any(|d| d == "datarig"), "{databases:?}");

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
    // A schema change of another table, not committed, is not in the way of this table's
    // structure: its parts are read by the table's own number, and the change holds none of
    // them.
    run(&q, &mut qrx, 6, "BEGIN TRAN; CREATE TABLE zz_meta_lock.zz_other (a int NOT NULL)").await;
    m.send(DbCommand::LoadStructure { schema: "zz_meta_lock".into(), table: "zz_t".into() });
    let result = meta(&mut rx, |e| match e {
        DbEvent::Structure { result, .. } => Some(result),
        _ => None,
    })
    .await;
    assert!(result.is_ok(), "{result:?}");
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

/// While another session holds a schema change of another table, not committed yet (an `ALTER`,
/// a `CREATE`), a table's structure, order keys and DDL read whole: the catalogue rows the change
/// holds are another object's, and the table's parts are read by its own number. Its estimates
/// may be unknown then (a table made and not committed yet is in the way of reading them). The
/// table being changed still answers that it is locked.
#[tokio::test]
async fn a_tables_structure_reads_while_another_table_is_being_changed() {
    use datarig_core::driver::ddl::DdlObject;
    let Some(url) = url("a_tables_structure_reads_while_another_table_is_being_changed") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let drop_all = "DROP TABLE IF EXISTS zz_meta_other.t, zz_meta_other.o, zz_meta_other.p, zz_meta_other.n; \
         IF SCHEMA_ID(N'zz_meta_other') IS NOT NULL EXEC (N'DROP SCHEMA zz_meta_other')";
    run(&q, &mut qrx, 1, drop_all).await;
    for (i, sql) in (2u64..).zip([
        "CREATE SCHEMA zz_meta_other",
        "CREATE TABLE zz_meta_other.p (id int NOT NULL CONSTRAINT zz_mo_p_pk PRIMARY KEY)",
        "CREATE TABLE zz_meta_other.t (id int NOT NULL CONSTRAINT zz_mo_t_pk PRIMARY KEY, \
             p int NULL CONSTRAINT zz_mo_t_p FOREIGN KEY REFERENCES zz_meta_other.p (id), \
             n int NOT NULL CONSTRAINT zz_mo_t_n CHECK (n > 0) CONSTRAINT zz_mo_t_d DEFAULT (1))",
        "CREATE INDEX zz_mo_t_i ON zz_meta_other.t (n)",
        "CREATE TRIGGER zz_meta_other.zz_mo_t_tr ON zz_meta_other.t AFTER INSERT AS SET NOCOUNT ON;",
        "CREATE TABLE zz_meta_other.o (a int NULL)",
    ]) {
        run(&q, &mut qrx, i, sql).await;
    }
    let (m, mut rx) = open(&url, SessionRole::Meta).await;
    let read = async |m: &Session, rx: &mut UnboundedReceiver<DbEvent>, table: &str| {
        m.send(DbCommand::LoadStructure { schema: "zz_meta_other".into(), table: table.into() });
        meta(rx, |e| match e {
            DbEvent::Structure { result, .. } => Some(result.map(|s| *s)),
            _ => None,
        })
        .await
    };
    let whole = read(&m, &mut rx, "t").await.expect("the structure, nothing held");
    let t_ddl =
        ddl_text(ddl(&m, &mut rx, 20, DdlObject::Relation { schema: "zz_meta_other".into(), name: "t".into() }).await);
    for held in ["ALTER TABLE zz_meta_other.o ADD b int NULL", "CREATE TABLE zz_meta_other.n (a int NULL)"] {
        run(&q, &mut qrx, 30, &format!("BEGIN TRAN; {held}")).await;
        let s = read(&m, &mut rx, "t").await;
        // The structure but its estimates.
        let known = |s: &TableStructure| TableStructure {
            estimated_rows: None,
            total_bytes: None,
            estimates: true,
            ..s.clone()
        };
        assert_eq!(s.as_ref().ok().map(known), Some(known(&whole)), "{held}: {s:?}");
        if held.starts_with("CREATE") {
            assert_eq!(s.as_ref().map(TableStructure::stats), Ok(None), "{held}: the estimates are not known");
        }
        m.send(DbCommand::LoadTableKeys { id: 31, schema: "zz_meta_other".into(), table: "t".into() });
        let keys = meta(&mut rx, |e| match e {
            DbEvent::TableKeys { id: 31, result } => Some(result),
            _ => None,
        })
        .await;
        assert_eq!(keys.map(|k| k.primary_key), Ok(vec!["id".to_string()]), "{held}");
        let object = DdlObject::Relation { schema: "zz_meta_other".into(), name: "t".into() };
        assert_eq!(ddl_text(ddl(&m, &mut rx, 32, object).await), t_ddl, "{held}");
        if held.starts_with("ALTER") {
            assert_eq!(read(&m, &mut rx, "o").await, Err(DbError::Locked), "the table being changed");
        }
        run(&q, &mut qrx, 33, "ROLLBACK").await;
    }
    assert_eq!((whole.foreign_keys.len(), whole.checks.len(), whole.triggers.len()), (1, 1, 1));
    assert!(whole.stats().is_some(), "the estimates, nothing held");
    drop(m);
    run(&q, &mut qrx, 40, drop_all).await;
}

/// Drops schemas `zz_meta_chg` and `zz_meta_chg_quiet` and what the tests of a schema's objects
/// beside a schema change make in them, when there.
const DROP_CHG: &str = "DROP VIEW IF EXISTS zz_meta_chg.v, zz_meta_chg.nv; \
     DROP TABLE IF EXISTS zz_meta_chg.a, zz_meta_chg.b, zz_meta_chg.zz_b_new, zz_meta_chg.d, zz_meta_chg.k, \
         zz_meta_chg.n, zz_meta_chg_quiet.q; \
     IF SCHEMA_ID(N'zz_meta_chg') IS NOT NULL EXEC (N'DROP SCHEMA zz_meta_chg'); \
     IF SCHEMA_ID(N'zz_meta_chg_quiet') IS NOT NULL EXEC (N'DROP SCHEMA zz_meta_chg_quiet')";

/// Schema `zz_meta_chg` (tables `a`, `b`, `d`, `k`, view `v`) and `zz_meta_chg_quiet` (table
/// `q`), committed, on query session `q`; and a metadata session.
async fn chg_fixture(
    url: &str,
    q: &Session,
    qrx: &mut UnboundedReceiver<DbEvent>,
) -> (Session, UnboundedReceiver<DbEvent>) {
    run(q, qrx, 1, DROP_CHG).await;
    for (i, sql) in (2u64..).zip([
        "CREATE SCHEMA zz_meta_chg",
        "CREATE SCHEMA zz_meta_chg_quiet",
        "CREATE TABLE zz_meta_chg.a (x int NULL)",
        "CREATE TABLE zz_meta_chg.b (x int NULL)",
        "CREATE TABLE zz_meta_chg.d (x int NULL)",
        "CREATE TABLE zz_meta_chg.k (x int NULL)",
        "CREATE VIEW zz_meta_chg.v AS SELECT 1 AS one",
        "CREATE TABLE zz_meta_chg_quiet.q (x int NULL)",
        "INSERT INTO zz_meta_chg_quiet.q VALUES (1), (2), (3)",
    ]) {
        run(q, qrx, i, sql).await;
    }
    open(url, SessionRole::Meta).await
}

/// The objects of `schema`, read by metadata session `m`.
async fn objects_of(m: &Session, rx: &mut UnboundedReceiver<DbEvent>, schema: &str) -> Result<SchemaObjects, DbError> {
    m.send(DbCommand::LoadObjects { schema: schema.into() });
    meta(rx, |e| match e {
        DbEvent::Objects { schema: s, result } if s == schema => Some(result),
        _ => None,
    })
    .await
}

/// While another session holds schema changes not committed yet in a schema (an `ALTER`, a
/// `CREATE` of a table and of a view, a rename, a `DROP`), its objects are listed all the same:
/// the committed ones the changes do not hold by name, and those being changed only counted. A
/// table being dropped is neither (it shows again if the drop is rolled back). A schema the
/// changes do not touch lists whole, nothing counted, its estimates unknown while a table is
/// being made. Rolled back, everything lists again with its estimates.
#[tokio::test]
async fn a_schemas_objects_list_beside_another_sessions_schema_change() {
    let Some(url) = url("a_schemas_objects_list_beside_another_sessions_schema_change") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let (m, mut rx) = chg_fixture(&url, &q, &mut qrx).await;
    let held = "BEGIN TRAN; ALTER TABLE zz_meta_chg.a ADD y int NULL; CREATE TABLE zz_meta_chg.n (x int NULL); \
         EXEC sp_rename N'zz_meta_chg.b', N'zz_b_new'; EXEC (N'CREATE VIEW zz_meta_chg.nv AS SELECT 2 AS two'); \
         DROP TABLE zz_meta_chg.d";
    run(&q, &mut qrx, 20, held).await;
    let o = objects_of(&m, &mut rx, "zz_meta_chg").await;
    let quiet = objects_of(&m, &mut rx, "zz_meta_chg_quiet").await;
    run(&q, &mut qrx, 21, "ROLLBACK").await;
    let o = o.expect("the objects, beside the changes");
    // The altered table is listed by its committed name or counted, never both, never neither.
    let a = o.tables.iter().any(|t| t == "a");
    let tables: Vec<&str> = o.tables.iter().map(String::as_str).filter(|t| *t != "a").collect();
    assert_eq!(tables, ["k"], "{o:?}");
    assert_eq!(o.views, ["v"], "{o:?}");
    assert_eq!(o.changing.tables, 2 + usize::from(!a), "made, renamed (and altered): {o:?}");
    assert_eq!(o.changing.views, 1, "{o:?}");
    let quiet = quiet.expect("the objects of a schema the changes do not touch");
    assert_eq!(quiet.tables, ["q"]);
    assert_eq!(quiet.changing, Default::default());
    assert!(quiet.stats.is_empty(), "the estimates are not known beside a table being made: {quiet:?}");
    let o = objects_of(&m, &mut rx, "zz_meta_chg").await.expect("the objects, rolled back");
    assert_eq!(
        (o.tables, o.views, o.changing),
        (vec!["a".into(), "b".into(), "d".into(), "k".into()], vec!["v".into()], Default::default())
    );
    let quiet = objects_of(&m, &mut rx, "zz_meta_chg_quiet").await.expect("the objects, rolled back");
    assert_eq!(quiet.stats.get("q").and_then(|s| s.rows), Some(3));
    drop(m);
    run(&q, &mut qrx, 40, DROP_CHG).await;
}

/// Each schema change held alone, not committed yet: the list of the schema's objects has only
/// names that are committed, never one the change makes (a table, a view, a new name), and
/// counts what it leaves out.
#[tokio::test]
async fn a_schemas_objects_never_show_a_name_of_a_change_not_committed() {
    let Some(url) = url("a_schemas_objects_never_show_a_name_of_a_change_not_committed") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let (m, mut rx) = chg_fixture(&url, &q, &mut qrx).await;
    let committed = ["a", "b", "d", "k", "v"];
    // (the change, the tables and views it may leave out by name, how many of each it counts)
    let cases: [(&str, &[&str], (usize, usize)); 5] = [
        ("CREATE TABLE zz_meta_chg.n (x int NULL)", &[], (1, 0)),
        ("EXEC (N'CREATE VIEW zz_meta_chg.nv AS SELECT 2 AS two')", &[], (0, 1)),
        ("EXEC sp_rename N'zz_meta_chg.b', N'zz_b_new'", &["b"], (1, 0)),
        ("EXEC sp_rename N'zz_meta_chg.v', N'nv'", &["v"], (0, 1)),
        ("DROP TABLE zz_meta_chg.d", &["d"], (0, 0)),
    ];
    for (i, (change, out, counted)) in (50u64..).step_by(2).zip(cases) {
        run(&q, &mut qrx, i, &format!("BEGIN TRAN; {change}")).await;
        let o = objects_of(&m, &mut rx, "zz_meta_chg").await;
        run(&q, &mut qrx, i + 1, "ROLLBACK").await;
        let o = o.unwrap_or_else(|e| panic!("{change}: {e:?}"));
        let names: Vec<&str> = o.tables.iter().chain(&o.views).map(String::as_str).collect();
        let expected: Vec<&str> = committed.iter().copied().filter(|n| !out.contains(n)).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, expected, "{change}: {o:?}");
        assert_eq!((o.changing.tables, o.changing.views), counted, "{change}: {o:?}");
    }
    drop(m);
    run(&q, &mut qrx, 90, DROP_CHG).await;
}

/// While another session drops a check or a default of the table itself, not committed yet, the
/// table's structure and DDL answer that it is locked: never the table without the constraint,
/// which the change may still roll back. Rolled back, they read whole again. A drop that begins
/// while the table's parts are read and is rolled back soon after is not missed either.
#[tokio::test]
async fn a_tables_structure_is_locked_while_its_own_constraint_is_being_dropped() {
    use datarig_core::driver::ddl::DdlObject;
    let Some(url) = url("a_tables_structure_is_locked_while_its_own_constraint_is_being_dropped") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let drop_all = "DROP TABLE IF EXISTS zz_meta_own.t; IF SCHEMA_ID(N'zz_meta_own') IS NOT NULL EXEC (N'DROP SCHEMA zz_meta_own')";
    run(&q, &mut qrx, 1, drop_all).await;
    run(&q, &mut qrx, 2, "CREATE SCHEMA zz_meta_own").await;
    run(
        &q,
        &mut qrx,
        3,
        "CREATE TABLE zz_meta_own.t (id int NOT NULL CONSTRAINT zz_mw_t_pk PRIMARY KEY, \
             n int NOT NULL CONSTRAINT zz_mw_t_n CHECK (n > 0) CONSTRAINT zz_mw_t_d DEFAULT (1))",
    )
    .await;
    let (m, mut rx) = open(&url, SessionRole::Meta).await;
    let read = async |m: &Session, rx: &mut UnboundedReceiver<DbEvent>| {
        m.send(DbCommand::LoadStructure { schema: "zz_meta_own".into(), table: "t".into() });
        meta(rx, |e| match e {
            DbEvent::Structure { result, .. } => Some(result.map(|s| *s)),
            _ => None,
        })
        .await
    };
    let object = || DdlObject::Relation { schema: "zz_meta_own".into(), name: "t".into() };
    let whole = read(&m, &mut rx).await.expect("the structure, nothing held");
    assert_eq!((whole.checks.len(), whole.columns[1].default.as_deref()), (1, Some("((1))")));
    let t_ddl = ddl_text(ddl(&m, &mut rx, 10, object()).await);
    for held in
        ["ALTER TABLE zz_meta_own.t DROP CONSTRAINT zz_mw_t_n", "ALTER TABLE zz_meta_own.t DROP CONSTRAINT zz_mw_t_d"]
    {
        run(&q, &mut qrx, 20, &format!("BEGIN TRAN; {held}")).await;
        let s = read(&m, &mut rx).await;
        assert_eq!(s, Err(DbError::Locked), "{held}");
        let d = ddl(&m, &mut rx, 21, object()).await;
        assert!(matches!(d, Err(DbError::Locked)), "{held}: {d:?}");
        run(&q, &mut qrx, 22, "ROLLBACK").await;
        assert_eq!(read(&m, &mut rx).await.as_ref(), Ok(&whole), "{held}, rolled back");
        assert_eq!(ddl_text(ddl(&m, &mut rx, 23, object()).await), t_ddl, "{held}, rolled back");
    }
    // A drop that begins while the parts are read, and is rolled back before the read ends:
    // each read shows the check, or answers that the table is locked, never the table without it.
    for i in 0..60u64 {
        let id = 100 + i;
        if i % 2 == 0 {
            m.send(DbCommand::LoadStructure { schema: "zz_meta_own".into(), table: "t".into() });
        } else {
            m.send(DbCommand::LoadDdl { id, object: object() });
        }
        tokio::time::sleep(Duration::from_micros((i % 30) * 500)).await;
        q.send(DbCommand::Execute {
            id,
            statements: vec![
                "BEGIN TRAN; ALTER TABLE zz_meta_own.t DROP CONSTRAINT zz_mw_t_n; WAITFOR DELAY '00:00:00.030'; ROLLBACK"
                    .into(),
            ],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        let read = meta(&mut rx, |e| match e {
            DbEvent::Structure { result, .. } => Some(result.map(|s| s.checks.len() == 1)),
            DbEvent::Ddl { id: d, result } if d == id => Some(result.map(|d| ddl_text(Ok(d)).contains("zz_mw_t_n"))),
            _ => None,
        })
        .await;
        assert!(matches!(read, Ok(true) | Err(DbError::Locked)), "read {i}: {read:?}");
        loop {
            match next(&mut qrx).await {
                DbEvent::Done { id: d, .. } | DbEvent::Page { id: d, .. } if d == id => break,
                DbEvent::Failed { id: d, error, .. } if d == id => panic!("{error:?}"),
                _ => {}
            }
        }
    }
    drop(m);
    run(&q, &mut qrx, 30, drop_all).await;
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

/// Drops login `login` and its user of database `db`, when there. The test's own sessions of
/// the login end first: a login with a session cannot be dropped, and the metadata session's may
/// still be closing (one that ends before its KILL is fine).
fn drop_login(login: &str, db: &str) -> String {
    format!(
        "DECLARE @k nvarchar(max) = N''; \
         SELECT @k += N'KILL ' + CAST(session_id AS nvarchar(10)) + N'; ' \
             FROM sys.dm_exec_sessions WHERE login_name = N'{login}'; \
         BEGIN TRY EXEC (@k) END TRY BEGIN CATCH END CATCH; \
         DECLARE @n int = 0; \
         WHILE @n < 50 AND EXISTS (SELECT 1 FROM sys.dm_exec_sessions WHERE login_name = N'{login}') \
         BEGIN WAITFOR DELAY '00:00:00.100'; SET @n += 1 END; \
         IF EXISTS (SELECT 1 FROM {db}.sys.database_principals WHERE name = N'{login}') \
             EXEC (N'USE {db}; DROP USER {login}'); \
         IF SUSER_ID(N'{login}') IS NOT NULL DROP LOGIN {login}"
    )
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
    let drop_login = drop_login("zz_fkvis", db);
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

/// Drops schemas `schemas`, when there, with their tables and the foreign keys on them.
fn drop_schemas(schemas: &[&str]) -> String {
    let list = schemas.iter().map(|s| format!("N'{s}'")).collect::<Vec<_>>().join(", ");
    let mut sql = format!(
        "DECLARE @d nvarchar(max) = N''; \
         SELECT @d += N'ALTER TABLE ' + QUOTENAME(OBJECT_SCHEMA_NAME(f.parent_object_id)) + N'.' \
             + QUOTENAME(OBJECT_NAME(f.parent_object_id)) + N' DROP CONSTRAINT ' + QUOTENAME(f.name) + N'; ' \
             FROM sys.foreign_keys f WHERE OBJECT_SCHEMA_NAME(f.parent_object_id) IN ({list}); \
         SELECT @d += N'DROP TABLE ' + QUOTENAME(SCHEMA_NAME(t.schema_id)) + N'.' + QUOTENAME(t.name) + N'; ' \
             FROM sys.tables t WHERE SCHEMA_NAME(t.schema_id) IN ({list}); \
         EXEC (@d); "
    );
    for s in schemas {
        sql.push_str(&format!("IF SCHEMA_ID(N'{s}') IS NOT NULL EXEC (N'DROP SCHEMA {s}'); "));
    }
    sql
}

/// Runs `sql` on query session `q`; it must fail, and the failure is returned.
async fn refused(q: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> DbError {
    q.send(DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    loop {
        match next(rx).await {
            DbEvent::Done { id: i, .. } | DbEvent::Page { id: i, .. } if i == id => panic!("{sql}: ran"),
            DbEvent::Failed { id: i, error, .. } if i == id => return error,
            _ => {}
        }
    }
}

/// The keys a metadata session of `url` reads when it opens.
async fn opening_keys(url: &str) -> KeyCatalog {
    let (m, mut rx) = open(url, SessionRole::Meta).await;
    let keys = meta(&mut rx, |e| match e {
        DbEvent::Keys(r) => Some(r),
        _ => None,
    })
    .await;
    drop(m);
    keys.expect("the keys")
}

/// The connect key read keeps every foreign key as a link, and the relations graph built from
/// it alone: a composite key keeps its column pairs in the key's order (not the table's); a
/// self-reference is a loop; a key may reference a unique key that is not the primary key, or a
/// table of another schema; the parent side is "one" for a NOT NULL key and "zero or one" for a
/// nullable, not trusted (`WITH NOCHECK`) or disabled (`NOCHECK CONSTRAINT`) one; the child side
/// is "zero or one" when the key is the child's own primary key. Key sets leave filtered,
/// disabled and included columns out. A key between columns of two collations is refused by the
/// server itself.
#[tokio::test]
async fn connect_keys_read_the_links_between_tables() {
    use datarig_core::driver::keys::{Collation, KeySets, Link, LinkState, LinkTarget, Links};
    use datarig_core::relations::{self, Card, Node, Unknown};
    use futures::FutureExt;
    let Some(url) = url("connect_keys_read_the_links_between_tables") else { return };
    let _serial = SERIAL.lock().await;
    let (s, s2) = (format!("zz_it_rel_{}", std::process::id()), format!("zz_it_rel2_{}", std::process::id()));
    let drop_all = drop_schemas(&[&s2, &s]);
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    run(&q, &mut qrx, 1, &drop_all).await;
    let body = async {
        for (i, sql) in [
            format!("CREATE SCHEMA {s}"),
            format!("CREATE SCHEMA {s2}"),
            format!("CREATE TABLE {s}.pair (a int NOT NULL, b int NOT NULL, CONSTRAINT pair_pk PRIMARY KEY (a, b))"),
            format!("CREATE UNIQUE INDEX pair_b ON {s}.pair (b) INCLUDE (a)"),
            format!(
                "CREATE TABLE {s}.comp (id int NOT NULL PRIMARY KEY, x int NOT NULL, y int NOT NULL, \
                 CONSTRAINT comp_pair FOREIGN KEY (y, x) REFERENCES {s}.pair (a, b))"
            ),
            format!(
                "CREATE TABLE {s}.node (id int NOT NULL PRIMARY KEY, \
                 parent int NULL CONSTRAINT node_parent REFERENCES {s}.node (id))"
            ),
            format!(
                "CREATE TABLE {s}.acct (id int NOT NULL PRIMARY KEY, \
                 code nvarchar(20) NOT NULL CONSTRAINT acct_code UNIQUE)"
            ),
            format!(
                "CREATE TABLE {s}.by_code (id int NOT NULL PRIMARY KEY, \
                 code nvarchar(20) NOT NULL CONSTRAINT by_code_acct REFERENCES {s}.acct (code))"
            ),
            format!(
                "CREATE TABLE {s}.maybe (id int NOT NULL PRIMARY KEY, \
                 acct_id int NULL CONSTRAINT maybe_acct REFERENCES {s}.acct)"
            ),
            format!(
                "CREATE TABLE {s}.sure (id int NOT NULL PRIMARY KEY, \
                 acct_id int NOT NULL CONSTRAINT sure_acct REFERENCES {s}.acct)"
            ),
            format!(
                "CREATE TABLE {s}.profile (code nvarchar(20) NOT NULL PRIMARY KEY \
                 CONSTRAINT profile_acct REFERENCES {s}.acct (code))"
            ),
            format!(
                "CREATE TABLE {s2}.ext (id int NOT NULL PRIMARY KEY, \
                 acct_id int NOT NULL CONSTRAINT ext_acct REFERENCES {s}.acct)"
            ),
            format!("CREATE TABLE {s}.legacy (id int NOT NULL PRIMARY KEY, acct_id int NOT NULL)"),
            format!(
                "ALTER TABLE {s}.legacy WITH NOCHECK ADD CONSTRAINT legacy_acct FOREIGN KEY (acct_id) \
                 REFERENCES {s}.acct"
            ),
            format!(
                "CREATE TABLE {s}.paused (id int NOT NULL PRIMARY KEY, \
                 acct_id int NOT NULL CONSTRAINT paused_acct REFERENCES {s}.acct)"
            ),
            format!("ALTER TABLE {s}.paused NOCHECK CONSTRAINT paused_acct"),
            format!("CREATE UNIQUE INDEX acct_some ON {s}.acct (code) WHERE id > 0"),
            format!("CREATE UNIQUE INDEX acct_off ON {s}.acct (id, code)"),
            format!("ALTER INDEX acct_off ON {s}.acct DISABLE"),
        ]
        .iter()
        .enumerate()
        {
            run(&q, &mut qrx, 10 + i as u64, sql).await;
        }
        // The server takes no key between columns of two collations.
        let error = refused(
            &q,
            &mut qrx,
            40,
            &format!(
                "CREATE TABLE {s}.other (code nvarchar(20) COLLATE Latin1_General_BIN2 NOT NULL \
                 CONSTRAINT other_acct REFERENCES {s}.acct (code))"
            ),
        )
        .await;
        assert!(format!("{error:?}").contains("same collation"), "{error:?}");

        let keys = opening_keys(&url).await;
        let Links::Read(links) = keys.links() else { panic!("links not read: {:?}", keys.links()) };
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
        let comp = own.iter().find(|l| l.name.as_deref() == Some("comp_pair")).unwrap();
        let LinkTarget::Id { table: pair, columns: pair_columns } = &comp.target else { panic!("{comp:?}") };
        assert_eq!(*pair, id(&s, "pair"));
        assert_eq!(
            (column_names(comp.table, &comp.columns), column_names(*pair, pair_columns)),
            (vec!["y".to_string(), "x".to_string()], vec!["a".to_string(), "b".to_string()]),
            "the key's order"
        );
        let mut states: Vec<(Option<&str>, LinkState)> =
            own.iter().filter(|l| l.state != LinkState::Enforced).map(|l| (l.name.as_deref(), l.state)).collect();
        states.sort_by_key(|(name, _)| *name);
        assert_eq!(states, [(Some("legacy_acct"), LinkState::NotTrusted), (Some("paused_acct"), LinkState::Disabled)]);
        let sets = |t: &str| keys.table(id(&s, t)).unwrap().key_sets.clone();
        assert_eq!(sets("pair"), Some(KeySets { primary: Some(vec![1, 2]), unique: vec![vec![2]] }));
        assert_eq!(sets("acct"), Some(KeySets { primary: Some(vec![1]), unique: vec![vec![2]] }));
        let column = |t: &str, n: i16| keys.table(id(&s, t)).unwrap().columns[&n].clone();
        assert_eq!((column("acct", 1).not_null, column("acct", 1).collation), (Some(true), Some(Collation::None)));
        assert_eq!(column("maybe", 2).not_null, Some(false));
        let code = column("acct", 2).collation;
        assert!(matches!(code, Some(Collation::Named(_))), "{code:?}");
        assert_eq!(column("profile", 1).collation, code, "the database's collation");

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
        let edge = |name: &str, from: &str, to: &str, parent, child| {
            (name.to_string(), from.to_string(), to.to_string(), parent, child)
        };
        assert_eq!(
            edges,
            [
                edge("by_code_acct", "by_code", "acct", Card::One, Card::Many),
                edge("comp_pair", "comp", "pair", Card::One, Card::Many),
                edge("ext_acct", "ext", "acct", Card::One, Card::Many),
                edge("legacy_acct", "legacy", "acct", Card::ZeroOrOne, Card::Many),
                edge("maybe_acct", "maybe", "acct", Card::ZeroOrOne, Card::Many),
                edge("node_parent", "node", "node", Card::ZeroOrOne, Card::Many),
                edge("paused_acct", "paused", "acct", Card::ZeroOrOne, Card::Many),
                edge("profile_acct", "profile", "acct", Card::One, Card::ZeroOrOne),
                edge("sure_acct", "sure", "acct", Card::One, Card::Many),
            ]
        );
        // The one-hop neighbourhood: every table that references `acct`, the second schema's
        // too; a self-reference is a loop of its own.
        let acct = g.neighbourhood(id(&s, "acct"));
        let mut around: Vec<String> = acct.neighbours.iter().map(|n| name_of(*n)).collect();
        around.sort();
        assert_eq!(around, ["by_code", "ext", "legacy", "maybe", "paused", "profile", "sure"]);
        assert_eq!((acct.outgoing.len(), acct.incoming.len()), (0, 7));
        let node = g.neighbourhood(id(&s, "node"));
        assert_eq!((node.outgoing.len(), node.incoming.len(), node.neighbours.len()), (1, 0, 0));
    };
    let result = std::panic::AssertUnwindSafe(body).catch_unwind().await;
    run(&q, &mut qrx, 99, &drop_all).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// A login that can see a child table but not the table it references, nor a table that
/// references the child: the child's key stays a link to a table the catalogue does not hold (a
/// stub the user cannot see), and the key of the table it cannot see is not there.
#[tokio::test]
async fn a_link_to_a_table_the_user_cannot_see_stays_as_a_stub() {
    use datarig_core::driver::keys::{LinkTarget, Links};
    use datarig_core::relations::{self, Node, Stub};
    use futures::FutureExt;
    let test = "a_link_to_a_table_the_user_cannot_see_stays_as_a_stub";
    let Some(url) = url(test) else { return };
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED {test}: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    let _serial = SERIAL.lock().await;
    let s = format!("zz_it_vis_{}", std::process::id());
    let (db, login, password) = ("shop", s.clone(), "Zz-it-vis-pw-1");
    let drop_all = drop_schemas(&[&s]);
    let drop_user = drop_login(&login, db);
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let (a, mut arx) = open(&admin, SessionRole::Query).await;
    run(&a, &mut arx, 1, &drop_user).await;
    run(&q, &mut qrx, 2, &drop_all).await;
    let body = async {
        for (i, sql) in [
            format!("CREATE SCHEMA {s}"),
            format!("CREATE TABLE {s}.p (id int NOT NULL PRIMARY KEY)"),
            format!(
                "CREATE TABLE {s}.c (id int NOT NULL PRIMARY KEY, pid int NOT NULL CONSTRAINT c_p REFERENCES {s}.p)"
            ),
            format!(
                "CREATE TABLE {s}.g (id int NOT NULL PRIMARY KEY, cid int NOT NULL CONSTRAINT g_c REFERENCES {s}.c)"
            ),
        ]
        .iter()
        .enumerate()
        {
            run(&q, &mut qrx, 10 + i as u64, sql).await;
        }
        let grant = format!(
            "CREATE LOGIN {login} WITH PASSWORD = N'{password}', DEFAULT_DATABASE = {db}, CHECK_POLICY = OFF; \
             EXEC (N'USE {db}; CREATE USER {login} FOR LOGIN {login}; GRANT SELECT ON {s}.c TO {login}')"
        );
        run(&a, &mut arx, 20, &grant).await;
        let keys = opening_keys(&limited_url(&url, &login, password)).await;
        let Links::Read(links) = keys.links() else { panic!("links not read: {:?}", keys.links()) };
        let c = keys.table_id(&s, "c").expect("the table it can see");
        assert_eq!((keys.table_id(&s, "p"), keys.table_id(&s, "g")), (None, None));
        assert!(keys.marks_by_name(&s, "c", "pid").fk, "the key still marks its column");
        let own: Vec<_> = links.iter().filter(|l| l.table == c).collect();
        assert_eq!(own.len(), 1, "{own:?}");
        assert_eq!(own[0].name.as_deref(), Some("c_p"));
        let LinkTarget::Id { table: p, columns } = &own[0].target else { panic!("{:?}", own[0]) };
        assert!(keys.table(*p).is_none() && columns == &[1], "{:?}", own[0]);
        assert!(links.iter().all(|l| l.name.as_deref() != Some("g_c")), "no key of a table it cannot see");

        let g = relations::build(&keys).expect("links were read");
        let around = g.neighbourhood(c);
        assert_eq!(around.incoming.len(), 0, "the table that references it is not known");
        let [Node::Stub(stub)] = around.neighbours[..] else { panic!("{:?}", around.neighbours) };
        assert_eq!(g.stub(stub), Some(&Stub::Unseen { id: *p }));
    };
    let result = std::panic::AssertUnwindSafe(body).catch_unwind().await;
    run(&a, &mut arx, 98, &drop_user).await;
    run(&q, &mut qrx, 99, &drop_all).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// Drops schema `schema` with its routines, its type and its tables, when there.
fn drop_routines(schema: &str) -> String {
    format!(
        "DECLARE @d nvarchar(max) = N''; \
         SELECT @d += CASE o.type WHEN 'P' THEN N'DROP PROCEDURE ' WHEN 'U' THEN N'DROP TABLE ' ELSE N'DROP FUNCTION ' END \
             + QUOTENAME(SCHEMA_NAME(o.schema_id)) + N'.' + QUOTENAME(o.name) + N'; ' \
             FROM sys.objects o WHERE SCHEMA_NAME(o.schema_id) = N'{schema}' AND o.type IN ('P', 'FN', 'IF', 'TF', 'U'); \
         EXEC (@d); IF SCHEMA_ID(N'{schema}') IS NOT NULL EXEC (N'DROP SCHEMA {schema}')"
    )
}

/// The routines of `schema`, read by metadata session `m`.
async fn routines_of(
    m: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    schema: &str,
) -> Result<datarig_core::driver::SchemaRoutines, DbError> {
    m.send(DbCommand::LoadRoutines { schema: schema.into() });
    meta(rx, |e| match e {
        DbEvent::Routines { schema: s, result } if s == schema => Some(result),
        _ => None,
    })
    .await
}

fn names_of(list: &[datarig_core::driver::Routine]) -> Vec<&str> {
    list.iter().map(|r| r.name.as_str()).collect()
}

fn routine(
    schema: &str,
    name: &str,
    kind: datarig_core::driver::ddl::RoutineKind,
) -> datarig_core::driver::ddl::DdlObject {
    datarig_core::driver::ddl::DdlObject::Routine { schema: schema.into(), name: name.into(), kind, args: None }
}

/// A schema's procedures and functions of every T-SQL kind, by name, apart from its tables; the
/// definition of one by its kind; every number of a numbered procedure, which run again to the
/// same; an encrypted one listed, its definition not given. Beside another session's change the
/// list does not wait, and counts what the change holds.
#[tokio::test]
async fn a_schemas_routines_and_their_definitions() {
    use datarig_core::driver::ddl::{DdlObject, RoutineKind::*};
    let Some(url) = url("a_schemas_routines_and_their_definitions") else { return };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let drop_all = drop_routines("zz_meta_rt");
    run(&q, &mut qrx, 1, &drop_all).await;
    for (i, sql) in (2u64..).zip([
        "CREATE SCHEMA zz_meta_rt",
        "CREATE TABLE zz_meta_rt.t (x int NULL)",
        "CREATE PROCEDURE zz_meta_rt.plain AS SELECT 1 AS one",
        "CREATE PROCEDURE zz_meta_rt.[odd ]] name] AS SELECT 2 AS two",
        "CREATE PROCEDURE zz_meta_rt.secret WITH ENCRYPTION AS SELECT 3 AS three",
        "CREATE PROCEDURE zz_meta_rt.numbered;1 AS SELECT 'one' AS a",
        "CREATE PROCEDURE zz_meta_rt.numbered;2 AS SELECT 'two' AS a",
        "CREATE PROCEDURE zz_meta_rt.numbered;7 AS SELECT 'seven' AS a",
        "CREATE FUNCTION zz_meta_rt.scalar (@x int) RETURNS int AS BEGIN RETURN @x END",
        "CREATE FUNCTION zz_meta_rt.inline_rows () RETURNS TABLE AS RETURN SELECT 1 AS one",
        "CREATE FUNCTION zz_meta_rt.many_rows () RETURNS @r TABLE (x int) AS BEGIN INSERT @r VALUES (1); RETURN END",
    ]) {
        run(&q, &mut qrx, i, sql).await;
    }
    let (m, mut rx) = open(&url, SessionRole::Meta).await;
    let r = routines_of(&m, &mut rx, "zz_meta_rt").await.expect("the routines");
    assert_eq!(names_of(&r.procedures), ["numbered", "odd ] name", "plain", "secret"]);
    assert_eq!(names_of(&r.functions), ["inline_rows", "many_rows", "scalar"]);
    assert_eq!(r.changing, Default::default());
    let o = objects_of(&m, &mut rx, "zz_meta_rt").await.expect("the objects");
    assert_eq!((o.tables, o.views), (vec!["t".to_string()], vec![]), "the tables have no routine among them");
    assert_eq!(routines_of(&m, &mut rx, "zz_meta_none").await, Ok(Default::default()), "no such schema");

    let text = ddl_text(ddl(&m, &mut rx, 20, routine("zz_meta_rt", "odd ] name", Procedure)).await);
    assert!(text.contains("SELECT 2 AS two"), "{text}");
    for f in ["inline_rows", "many_rows", "scalar"] {
        let text = ddl_text(ddl(&m, &mut rx, 21, routine("zz_meta_rt", f, Function)).await);
        assert!(text.starts_with(&format!("CREATE FUNCTION zz_meta_rt.{f}")), "{text}");
    }
    // Its kind is part of what is asked; a table is none.
    for (name, kind) in [("scalar", Procedure), ("plain", Function), ("t", Procedure), ("gone", Procedure)] {
        assert_eq!(ddl(&m, &mut rx, 22, routine("zz_meta_rt", name, kind)).await, Err(DbError::NotFound), "{name}");
    }
    assert_eq!(
        ddl(&m, &mut rx, 23, routine("zz_meta_rt", "secret", Procedure)).await,
        Err(DbError::DefinitionNotGiven)
    );

    // Every number, from the tree and by its name; they run again to the same.
    let whole = ddl_text(ddl(&m, &mut rx, 24, routine("zz_meta_rt", "numbered", Procedure)).await);
    let at = |t: &str| whole.find(t).unwrap_or_else(|| panic!("{t} in {whole}"));
    assert!(at("numbered;1") < at("numbered;2") && at("numbered;2") < at("numbered;7"), "{whole}");
    assert_eq!(whole.lines().filter(|l| *l == "GO").count(), 3, "{whole}");
    let typed = DdlObject::Named { name: "procedure zz_meta_rt.numbered".into(), schema: None };
    assert_eq!(ddl_text(ddl(&m, &mut rx, 25, typed).await), whole);
    run(&q, &mut qrx, 30, "DROP PROCEDURE zz_meta_rt.numbered").await;
    run_script(&q, &mut qrx, &whole).await;
    let again = ddl_text(ddl(&m, &mut rx, 26, routine("zz_meta_rt", "numbered", Procedure)).await);
    assert_eq!(again, whole);
    assert!(!whole.contains("--"), "nothing to note: {whole}");
    // Made under other settings: known of number 1, said to be unknown of the others.
    for sql in [
        "DROP PROCEDURE zz_meta_rt.numbered",
        "SET QUOTED_IDENTIFIER OFF",
        "CREATE PROCEDURE zz_meta_rt.numbered;1 AS SELECT \"one\" AS a",
        "CREATE PROCEDURE zz_meta_rt.numbered;2 AS SELECT \"two\" AS a",
        "SET QUOTED_IDENTIFIER ON",
    ] {
        run(&q, &mut qrx, 30, sql).await;
    }
    let off = ddl_text(ddl(&m, &mut rx, 26, routine("zz_meta_rt", "numbered", Procedure)).await);
    let at = |t: &str| off.find(t).unwrap_or_else(|| panic!("{t} in {off}"));
    assert!(at("-- Made under SET QUOTED_IDENTIFIER OFF") < at("numbered;1"), "{off}");
    assert!(at("numbered;1") < at("-- The server does not say under which settings"), "{off}");
    assert!(at("-- The server does not say under which settings") < at("numbered;2"), "{off}");

    // Another session alters one, makes one and drops one, not committed yet.
    let held = "BEGIN TRAN; EXEC (N'ALTER PROCEDURE zz_meta_rt.plain AS SELECT 9 AS nine'); \
         EXEC (N'CREATE FUNCTION zz_meta_rt.brand_new () RETURNS int AS BEGIN RETURN 1 END'); \
         DROP FUNCTION zz_meta_rt.scalar";
    run(&q, &mut qrx, 31, held).await;
    let began = Instant::now();
    let r = routines_of(&m, &mut rx, "zz_meta_rt").await;
    let took = began.elapsed();
    let plain = ddl(&m, &mut rx, 27, routine("zz_meta_rt", "plain", Procedure)).await;
    let other = ddl(&m, &mut rx, 28, routine("zz_meta_rt", "many_rows", Function)).await;
    run(&q, &mut qrx, 32, "ROLLBACK").await;
    let r = r.expect("the routines, beside the change");
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(names_of(&r.procedures), ["numbered", "odd ] name", "secret"]);
    assert_eq!(names_of(&r.functions), ["inline_rows", "many_rows"], "no name of a change not committed");
    assert_eq!((r.changing.procedures, r.changing.functions), (1, 1));
    assert_eq!(plain, Err(DbError::Locked), "never the text the change may still undo");
    assert!(ddl_text(other).contains("many_rows"), "another one reads");
    let r = routines_of(&m, &mut rx, "zz_meta_rt").await.expect("the routines, rolled back");
    assert_eq!((r.procedures.len(), r.functions.len(), r.changing), (4, 3, Default::default()));
    drop(m);
    run(&q, &mut qrx, 40, &drop_all).await;
}

/// An account that may run one procedure and nothing else: that one is listed, its definition is
/// not given, and the others do not exist for it.
#[tokio::test]
async fn a_routine_the_user_may_only_run() {
    use datarig_core::driver::ddl::RoutineKind::Procedure;
    let Some(url) = url("a_routine_the_user_may_only_run") else { return };
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    let _serial = SERIAL.lock().await;
    let (q, mut qrx) = open(&url, SessionRole::Query).await;
    let (a, mut arx) = open(&admin, SessionRole::Query).await;
    let (drop_all, drop_login) = (drop_routines("zz_rtvis"), drop_login("zz_rtvis", "shop"));
    run(&q, &mut qrx, 1, &drop_all).await;
    run(&a, &mut arx, 2, &drop_login).await;
    run(&q, &mut qrx, 3, "CREATE SCHEMA zz_rtvis").await;
    run(&q, &mut qrx, 4, "CREATE PROCEDURE zz_rtvis.may_run AS SELECT 1 AS one").await;
    run(&q, &mut qrx, 5, "CREATE PROCEDURE zz_rtvis.unseen AS SELECT 2 AS two").await;
    let login = "CREATE LOGIN zz_rtvis WITH PASSWORD = N'Zz-rtvis-pw-1', DEFAULT_DATABASE = shop, CHECK_POLICY = OFF; \
         EXEC (N'USE shop; CREATE USER zz_rtvis FOR LOGIN zz_rtvis; GRANT EXECUTE ON zz_rtvis.may_run TO zz_rtvis')";
    run(&a, &mut arx, 6, login).await;
    let (m, mut rx) = open(&limited_url(&url, "zz_rtvis", "Zz-rtvis-pw-1"), SessionRole::Meta).await;
    let r = routines_of(&m, &mut rx, "zz_rtvis").await;
    let may_run = ddl(&m, &mut rx, 7, routine("zz_rtvis", "may_run", Procedure)).await;
    let unseen = ddl(&m, &mut rx, 8, routine("zz_rtvis", "unseen", Procedure)).await;
    drop(m);
    run(&a, &mut arx, 9, &drop_login).await;
    run(&q, &mut qrx, 10, &drop_all).await;
    assert_eq!(names_of(&r.expect("the routines").procedures), ["may_run"]);
    assert_eq!(may_run, Err(DbError::DefinitionNotGiven));
    assert_eq!(unseen, Err(DbError::NotFound));
}
