//! The metadata session on real files: the schema tree, the completion catalogue, the keys, a
//! table's structure and order keys, and DDL, read from the schema only. Each test makes its file
//! in a scratch folder (`common`).

mod common;

use common::*;
use datarig_core::driver::ddl::{DdlObject, DdlSource, ObjectKind};
use datarig_core::driver::keys::{Generated, KeyCatalog};
use datarig_core::driver::structure::{
    ColumnFill, FkAction, RelationKind, TableStructure, TriggerEvent, TriggerTiming,
};
use datarig_core::driver::{ConnectOptions, DbCommand, DbError, DbEvent, Session, SessionRole};
use datarig_core::sql::complete::Catalog;
use datarig_core::sql::dialect::Dialect;
use tokio::sync::mpsc::UnboundedReceiver;

/// Every kind of object the explorer shows, with SQLite's own tables beside them.
const SHOP: &str = "
    CREATE TABLE users(id INTEGER PRIMARY KEY AUTOINCREMENT, email TEXT NOT NULL UNIQUE, name TEXT);
    CREATE TABLE orders(
        id INTEGER PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        total REAL CHECK (total >= 0),
        CONSTRAINT big CHECK (total < 1e9)
    );
    CREATE TABLE lines(
        order_id INTEGER NOT NULL, n INTEGER NOT NULL, qty INTEGER NOT NULL,
        price REAL, amount REAL GENERATED ALWAYS AS (qty * price) STORED, half AS (qty / 2),
        PRIMARY KEY (order_id, n),
        FOREIGN KEY (order_id) REFERENCES orders
    ) WITHOUT ROWID;
    CREATE TABLE strict_t(a INTEGER, b TEXT) STRICT;
    CREATE INDEX orders_user ON orders(user_id);
    CREATE INDEX users_lower ON users(lower(name) DESC) WHERE name IS NOT NULL;
    CREATE VIEW big_orders AS SELECT id, total FROM orders WHERE total > 100;
    CREATE TRIGGER orders_audit AFTER UPDATE OF total ON orders WHEN new.total > 1000 BEGIN SELECT 1; END;
    CREATE VIRTUAL TABLE docs USING fts5(title, body);
    INSERT INTO users(email, name) VALUES ('a@x', 'a');
    ANALYZE;
";

/// A metadata session on `cfg`, with its first answers (schemas, catalogue, keys).
async fn meta(
    cfg: &datarig_core::profile::ConnectionConfig,
) -> (Session, UnboundedReceiver<DbEvent>, Vec<String>, Catalog, KeyCatalog) {
    let (session, mut rx) = connect(cfg, SessionRole::Meta, ConnectOptions::new(100, SessionRole::Meta, "it"));
    connected(&mut rx).await;
    let DbEvent::Schemas(Ok(schemas)) = next(&mut rx).await else { panic!("schemas first") };
    let DbEvent::Catalog(Ok(catalog)) = next(&mut rx).await else { panic!("then the catalogue") };
    let DbEvent::Keys(Ok(keys)) = next(&mut rx).await else { panic!("then the keys") };
    (session, rx, schemas, catalog, keys)
}

async fn structure(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    table: &str,
) -> Result<TableStructure, DbError> {
    session.send(DbCommand::LoadStructure { schema: "main".into(), table: table.into() });
    match next(rx).await {
        DbEvent::Structure { table: t, result, .. } if t == table => result.map(|s| *s),
        other => panic!("{other:?}"),
    }
}

async fn ddl(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, object: DdlObject) -> Result<String, DbError> {
    session.send(DbCommand::LoadDdl { id: 7, object });
    match next(rx).await {
        DbEvent::Ddl { id: 7, result } => result.map(|d| match d {
            DdlSource::Verbatim { text, database, written_in, .. } => {
                assert_eq!((database.as_deref(), written_in), (Some("main"), Some(Dialect::Sqlite)));
                text
            }
            other => panic!("{other:?}"),
        }),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_tree_lists_main_and_its_objects_but_sqlites_own() {
    let dir = Scratch::new("meta-tree");
    let path = dir.db("shop.db", SHOP);
    let before = bytes(&path);
    let (session, mut rx, schemas, catalog, _) = meta(&profile(&path)).await;
    assert_eq!(schemas, ["main"]);
    session.send(DbCommand::LoadObjects { schema: "main".into() });
    let DbEvent::Objects { schema, result: Ok(objects) } = next(&mut rx).await else { panic!() };
    assert_eq!(schema, "main");
    // `sqlite_sequence` and `sqlite_stat1` are SQLite's own; FTS5's shadow tables are tables.
    assert_eq!(
        objects.tables,
        [
            "docs",
            "docs_config",
            "docs_content",
            "docs_data",
            "docs_docsize",
            "docs_idx",
            "lines",
            "orders",
            "strict_t",
            "users"
        ]
    );
    assert_eq!(objects.views, ["big_orders"]);
    assert!(objects.stats.is_empty(), "SQLite keeps no estimates");
    assert!(catalog.relations.iter().all(|r| !r.name.starts_with("sqlite_")));
    let lines = catalog.relations.iter().find(|r| r.name == "lines").unwrap();
    let cols: Vec<(&str, &str)> = lines.columns.iter().map(|c| (c.name.as_str(), c.type_name.as_str())).collect();
    assert_eq!(
        cols,
        [
            ("order_id", "INTEGER"),
            ("n", "INTEGER"),
            ("qty", "INTEGER"),
            ("price", "REAL"),
            ("amount", "REAL"),
            ("half", "")
        ]
    );
    // FTS5's hidden columns are not offered.
    let docs = catalog.relations.iter().find(|r| r.name == "docs").unwrap();
    assert_eq!(docs.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["title", "body"]);
    assert!(catalog.relations.iter().find(|r| r.name == "big_orders").unwrap().is_view);
    // Another schema has nothing.
    session.send(DbCommand::LoadObjects { schema: "temp".into() });
    assert!(matches!(next(&mut rx).await, DbEvent::Objects { result: Err(DbError::NotFound), .. }));
    session.send(DbCommand::LoadSchemas);
    assert!(matches!(next(&mut rx).await, DbEvent::Schemas(Ok(s)) if s == ["main"]));
    drop(session);
    assert_eq!(bytes(&path), before, "reading the schema changed nothing");
}

#[tokio::test]
async fn keys_mark_primary_foreign_unique_and_generated_columns() {
    let dir = Scratch::new("meta-keys");
    let (_session, _rx, _, _, keys) = meta(&profile(&dir.db("shop.db", SHOP))).await;
    let marks = |table: &str, column: &str| keys.marks_by_name("main", table, column);
    assert!(marks("users", "id").pk && !marks("users", "id").unique);
    assert!(marks("users", "email").unique, "a UNIQUE constraint's automatic index");
    assert!(!marks("users", "name").any(), "an index on an expression marks nothing");
    assert!(marks("orders", "user_id").fk);
    assert!(marks("lines", "order_id").pk && marks("lines", "order_id").fk && marks("lines", "n").pk);
    let table = |name: &str| keys.table_id("main", name).and_then(|id| keys.table(id));
    let lines = table("lines").unwrap();
    let generated: Vec<(&str, Generated)> = lines.columns.values().map(|c| (c.name.as_str(), c.generated)).collect();
    assert_eq!(
        generated,
        [
            ("order_id", Generated::No),
            ("n", Generated::No),
            ("qty", Generated::No),
            ("price", Generated::No),
            ("amount", Generated::Expression),
            ("half", Generated::Expression),
        ]
    );
    assert!(table("big_orders").unwrap().view);
}

#[tokio::test]
async fn a_tables_structure_has_its_columns_keys_indexes_checks_and_triggers() {
    let dir = Scratch::new("meta-structure");
    let (session, mut rx, ..) = meta(&profile(&dir.db("shop.db", SHOP))).await;

    let orders = structure(&session, &mut rx, "orders").await.unwrap();
    assert_eq!(orders.kind, RelationKind::Table);
    assert_eq!((orders.estimated_rows, orders.total_bytes, orders.estimates), (None, None, false));
    assert_eq!(orders.stats(), None, "no estimate is shown");
    assert_eq!(orders.primary_key.as_ref().unwrap().columns, ["id"]);
    let fk = &orders.foreign_keys[0];
    assert_eq!(
        (fk.columns.as_slice(), fk.ref_table.as_str(), fk.ref_columns.as_slice(), fk.on_delete),
        (&["user_id".to_string()][..], "users", &["id".to_string()][..], FkAction::Cascade)
    );
    assert_eq!(fk.definition, "FOREIGN KEY (\"user_id\") REFERENCES \"users\"(\"id\") ON DELETE CASCADE");
    let checks: Vec<(&str, &str)> = orders.checks.iter().map(|c| (c.name.as_str(), c.expression.as_str())).collect();
    assert_eq!(checks, [("", "total >= 0"), ("big", "total < 1e9")]);
    // The rowid's alias: the key of the table's own b-tree (no index of its own), never NULL,
    // numbered by the table when a new row leaves it out.
    let id = orders.column("id").unwrap();
    assert!(id.not_null && id.fill == datarig_core::driver::structure::ColumnFill::AutoIncrement);
    assert!(!orders.indexes.iter().any(|i| i.primary) && orders.storage_key);
    let ix = &orders.indexes[0];
    assert_eq!(
        (ix.name.as_str(), ix.columns.as_slice(), ix.unique),
        ("orders_user", &["\"user_id\"".to_string()][..], false)
    );
    assert_eq!(ix.definition, "CREATE INDEX orders_user ON orders(user_id)");
    let t = &orders.triggers[0];
    assert_eq!(
        (t.name.as_str(), t.timing, t.events.as_slice()),
        ("orders_audit", TriggerTiming::After, &[TriggerEvent::Update][..])
    );
    assert_eq!(
        (t.update_columns.as_slice(), t.condition.as_deref()),
        (&["\"total\"".to_string()][..], Some("new.total > 1000"))
    );

    let users = structure(&session, &mut rx, "users").await.unwrap();
    let auto = users.indexes.iter().find(|i| i.name.starts_with("sqlite_autoindex_users")).unwrap();
    assert!(auto.unique && auto.constraint && !auto.primary && auto.definition.is_empty());
    assert_eq!(users.unique_constraints[0].columns, ["email"]);
    let lower = users.indexes.iter().find(|i| i.name == "users_lower").unwrap();
    assert_eq!(
        (lower.columns.as_slice(), lower.key_columns.as_slice()),
        (&["lower(name) DESC".to_string()][..], &[None][..])
    );
    assert_eq!(lower.predicate.as_deref(), Some("name IS NOT NULL"));

    let lines = structure(&session, &mut rx, "lines").await.unwrap();
    assert_eq!(lines.primary_key.as_ref().unwrap().columns, ["order_id", "n"]);
    assert_eq!(lines.foreign_keys[0].ref_columns, ["id"], "REFERENCES orders: its primary key");
    let fills: Vec<&ColumnFill> = lines.columns.iter().map(|c| &c.fill).collect();
    assert_eq!(fills[4], &ColumnFill::Stored("qty * price".into()));
    assert_eq!(fills[5], &ColumnFill::Virtual("qty / 2".into()));

    let docs = structure(&session, &mut rx, "docs").await.unwrap();
    let hidden: Vec<(&str, bool)> = docs.columns.iter().map(|c| (c.name.as_str(), c.invisible)).collect();
    assert_eq!(hidden, [("title", false), ("body", false), ("docs", true), ("rank", true)]);

    let view = structure(&session, &mut rx, "big_orders").await.unwrap();
    assert_eq!(view.kind, RelationKind::View);
    assert_eq!(view.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "total"]);

    assert_eq!(structure(&session, &mut rx, "nope").await, Err(DbError::NotFound));
}

async fn keys(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    table: &str,
) -> Result<datarig_core::driver::keys::OrderKeys, DbError> {
    session.send(DbCommand::LoadTableKeys { id: 3, schema: "main".into(), table: table.into() });
    match next(rx).await {
        DbEvent::TableKeys { id: 3, result } => result,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn order_keys_are_keys_no_null_can_break() {
    let dir = Scratch::new("meta-order");
    let path = dir.db(
        "k.db",
        "CREATE TABLE a(id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, maybe TEXT UNIQUE);
         CREATE TABLE b(x TEXT PRIMARY KEY, y INT);
         CREATE TABLE c(x TEXT NOT NULL, y INT NOT NULL, PRIMARY KEY (x, y));
         CREATE TABLE d(x TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE e(id INTEGER PRIMARY KEY DESC, v INT);
         CREATE TABLE f(n TEXT NOT NULL COLLATE NOCASE, m TEXT NOT NULL COLLATE NOCASE UNIQUE);
         CREATE UNIQUE INDEX f_n ON f(n COLLATE BINARY);
         CREATE TABLE g(n TEXT NOT NULL COLLATE BINARY COLLATE NOCASE, m TEXT NOT NULL COLLATE NOCASE COLLATE BINARY UNIQUE);
         CREATE UNIQUE INDEX g_n ON g(n COLLATE BINARY);",
    );
    {
        // A column with two `COLLATE` clauses compares by the last: `n` by NOCASE, `m` by BINARY.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("INSERT INTO g VALUES ('a', 'a'), ('A', 'A')").unwrap();
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT count(*) FROM g WHERE n = 'a'"), 2);
        assert_eq!(count("SELECT count(*) FROM g WHERE m = 'a'"), 1);
    }
    let (session, mut rx, ..) = meta(&profile(&path)).await;
    let a = keys(&session, &mut rx, "a").await.unwrap();
    assert_eq!(
        (a.primary_key.as_slice(), a.unique_not_null.as_slice()),
        (&["id".to_string()][..], &[vec!["code".to_string()]][..])
    );
    let cols = a.columns.unwrap();
    assert_eq!(
        cols.iter().map(|c| (c.name.as_str(), c.not_null, c.primary_key)).collect::<Vec<_>>(),
        [("id", false, true), ("code", true, false), ("maybe", false, false)]
    );
    // A rowid table's TEXT primary key may hold NULLs: no key.
    assert!(keys(&session, &mut rx, "b").await.unwrap().primary_key.is_empty());
    assert_eq!(keys(&session, &mut rx, "c").await.unwrap().primary_key, ["x", "y"]);
    assert_eq!(keys(&session, &mut rx, "d").await.unwrap().primary_key, ["x"], "WITHOUT ROWID: never NULL");
    // `INTEGER PRIMARY KEY DESC` is not the rowid: it may hold NULLs.
    assert!(keys(&session, &mut rx, "e").await.unwrap().primary_key.is_empty());
    // A unique index on another collation than the column's sorts apart what it keeps apart.
    assert_eq!(keys(&session, &mut rx, "f").await.unwrap().unique_not_null, [vec!["m".to_string()]]);
    // The same with a column's collation given twice: the last counts.
    assert_eq!(keys(&session, &mut rx, "g").await.unwrap().unique_not_null, [vec!["m".to_string()]]);
    assert_eq!(keys(&session, &mut rx, "none").await, Err(DbError::NotFound));
}

#[tokio::test]
async fn ddl_is_the_files_own_text() {
    let dir = Scratch::new("meta-ddl");
    let (session, mut rx, ..) = meta(&profile(&dir.db("shop.db", SHOP))).await;
    let rel = |name: &str| DdlObject::Relation { schema: "main".into(), name: name.into() };
    let orders = ddl(&session, &mut rx, rel("orders")).await.unwrap();
    assert!(orders.starts_with("CREATE TABLE orders(\n"), "{orders}");
    assert!(orders.contains(");\n\nCREATE INDEX orders_user ON orders(user_id);\n"), "{orders}");
    assert!(orders.ends_with("BEGIN SELECT 1; END;\n"), "its trigger last: {orders}");
    let lines = ddl(&session, &mut rx, rel("lines")).await.unwrap();
    assert!(lines.contains(") WITHOUT ROWID;"), "{lines}");
    assert!(ddl(&session, &mut rx, rel("strict_t")).await.unwrap().ends_with(") STRICT;\n"));
    assert_eq!(
        ddl(&session, &mut rx, rel("big_orders")).await.unwrap(),
        "CREATE VIEW big_orders AS SELECT id, total FROM orders WHERE total > 100;\n"
    );
    // An index's own text; an automatic one's is its table's.
    let index = |name: &str| DdlObject::Index { schema: "main".into(), name: name.into() };
    assert_eq!(
        ddl(&session, &mut rx, index("orders_user")).await.unwrap(),
        "CREATE INDEX orders_user ON orders(user_id);\n"
    );
    let auto = ddl(&session, &mut rx, index("sqlite_autoindex_users_1")).await.unwrap();
    assert!(auto.starts_with("CREATE TABLE users("), "{auto}");
    let trigger = DdlObject::Trigger { schema: "main".into(), table: "orders".into(), name: "orders_audit".into() };
    assert!(ddl(&session, &mut rx, trigger).await.unwrap().starts_with("CREATE TRIGGER orders_audit AFTER UPDATE"));
    let function =
        DdlObject::TriggerFunction { schema: "main".into(), table: "orders".into(), trigger: "orders_audit".into() };
    assert_eq!(ddl(&session, &mut rx, function).await, Err(DbError::NotSupported));
    // A typed name, as SQLite reads names.
    let named = |name: &str| DdlObject::Named { name: name.into(), schema: None };
    assert!(ddl(&session, &mut rx, named("ORDERS")).await.unwrap().starts_with("CREATE TABLE orders("));
    assert!(ddl(&session, &mut rx, named("main.\"users\"")).await.unwrap().starts_with("CREATE TABLE users("));
    assert!(ddl(&session, &mut rx, named("index orders_user")).await.unwrap().starts_with("CREATE INDEX"));
    assert_eq!(ddl(&session, &mut rx, named("other.users")).await, Err(DbError::NotFound));
    assert_eq!(ddl(&session, &mut rx, named("nope")).await, Err(DbError::NotFound));
    assert_eq!(ddl(&session, &mut rx, named("a b")).await, Err(DbError::NotAName));
}

#[tokio::test]
async fn a_table_and_a_trigger_of_one_name_are_ambiguous_unless_a_kind_is_given() {
    let dir = Scratch::new("meta-ambiguous");
    let path = dir.db("a.db", "CREATE TABLE x(a); CREATE TRIGGER x AFTER INSERT ON x BEGIN SELECT 1; END;");
    let (session, mut rx, ..) = meta(&profile(&path)).await;
    let named = |name: &str| DdlObject::Named { name: name.into(), schema: None };
    assert_eq!(
        ddl(&session, &mut rx, named("x")).await,
        Err(DbError::Ambiguous(vec![ObjectKind::Table, ObjectKind::Trigger]))
    );
    assert!(ddl(&session, &mut rx, named("trigger x")).await.unwrap().starts_with("CREATE TRIGGER x"));
    assert!(ddl(&session, &mut rx, named("table x")).await.unwrap().starts_with("CREATE TABLE x"));
}

/// A table of a virtual-table module the library does not have: its own reads fail with the
/// library's words; the tree, the catalogue and the keys still load.
#[tokio::test]
async fn a_table_of_a_missing_module_does_not_stop_the_tree() {
    let dir = Scratch::new("meta-module");
    // `keyed`'s keys reference `gone`: they still read, with the target's columns as written
    // (none for a bare `REFERENCES gone`), as `gone`'s own columns cannot be read.
    let path = dir.db(
        "m.db",
        "CREATE TABLE ok(a INTEGER PRIMARY KEY);
         CREATE TABLE keyed(x INTEGER REFERENCES gone (a), y INTEGER REFERENCES gone);",
    );
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_schema(type, name, tbl_name, rootpage, sql)
               VALUES ('table', 'gone', 'gone', 0, 'CREATE VIRTUAL TABLE gone USING nosuchmodule(a, b)');
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }
    let (session, mut rx, _, catalog, keys) = meta(&profile(&path)).await;
    let names: Vec<&str> = catalog.relations.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["gone", "keyed", "ok"]);
    assert!(catalog.relations[0].columns.is_empty());
    assert!(keys.table_id("main", "ok").is_some() && keys.table_id("main", "gone").is_none());
    assert!(keys.marks_by_name("main", "keyed", "x").fk && keys.marks_by_name("main", "keyed", "y").fk);
    let keyed = structure(&session, &mut rx, "keyed").await.expect("the structure of keyed");
    let targets: Vec<(&str, Vec<String>)> =
        keyed.foreign_keys.iter().map(|k| (k.ref_table.as_str(), k.ref_columns.clone())).collect();
    assert_eq!(targets, [("gone", vec![]), ("gone", vec!["a".to_string()])]);
    match structure(&session, &mut rx, "gone").await {
        Err(DbError::Server(m)) => assert!(m.text.contains("no such module: nosuchmodule"), "{}", m.text),
        other => panic!("{other:?}"),
    }
    assert!(
        ddl(&session, &mut rx, DdlObject::Relation { schema: "main".into(), name: "gone".into() })
            .await
            .unwrap()
            .starts_with("CREATE VIRTUAL TABLE gone")
    );
}

/// The metadata session never waits: a file another connection holds locked answers "locked"
/// at once, and the read works again once it is let go.
#[tokio::test]
async fn a_locked_file_answers_locked_at_once() {
    let dir = Scratch::new("meta-locked");
    let path = dir.db("l.db", "CREATE TABLE t(a);");
    let (session, mut rx, ..) = meta(&profile(&path)).await;
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE; INSERT INTO t VALUES (1);").unwrap();
    let started = std::time::Instant::now();
    session.send(DbCommand::LoadObjects { schema: "main".into() });
    assert!(matches!(next(&mut rx).await, DbEvent::Objects { result: Err(DbError::Locked), .. }));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    other.execute_batch("COMMIT").unwrap();
    session.send(DbCommand::LoadObjects { schema: "main".into() });
    assert!(matches!(next(&mut rx).await, DbEvent::Objects { result: Ok(o), .. } if o.tables == ["t"]));
}

/// A key names its target as written, and SQLite finds tables and columns ignoring ASCII case:
/// the structure names the target table and its columns as the file keeps them, so that the
/// explorer finds the table. A target the file does not have keeps the name as written.
#[tokio::test]
async fn a_keys_target_is_named_as_the_file_keeps_it() {
    let dir = Scratch::new("meta-target-case");
    let path = dir.db(
        "case.db",
        "CREATE TABLE users(id INTEGER PRIMARY KEY, code TEXT UNIQUE);
         CREATE TABLE orders(
             id INTEGER PRIMARY KEY, uid INTEGER, c TEXT, bare INTEGER, gone INTEGER,
             FOREIGN KEY (uid) REFERENCES Users (ID),
             FOREIGN KEY (c) REFERENCES USERS (Code),
             FOREIGN KEY (bare) REFERENCES uSeRs,
             FOREIGN KEY (gone) REFERENCES Missing (Id)
         );",
    );
    let (session, mut rx, ..) = meta(&profile(&path)).await;
    let orders = structure(&session, &mut rx, "orders").await.unwrap();
    let mut targets: Vec<(String, String, String)> = orders
        .foreign_keys
        .iter()
        .map(|k| (k.columns.join(","), k.ref_table.clone(), k.ref_columns.join(",")))
        .collect();
    targets.sort();
    let t = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(
        targets,
        [t("bare", "users", "id"), t("c", "users", "code"), t("gone", "Missing", "Id"), t("uid", "users", "id")]
    );
    let uid = orders.foreign_keys.iter().find(|k| k.columns == ["uid"]).unwrap();
    assert_eq!(uid.definition, "FOREIGN KEY (\"uid\") REFERENCES \"users\"(\"id\")");
}
