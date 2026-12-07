use super::*;

#[test]
fn a_generated_columns_expression_is_read_at_its_own_level() {
    let t = TableText::read(
        "CREATE TABLE t(a INT, \"b c\" TEXT CHECK (length(\"b c\") < 9), \
         d INT GENERATED ALWAYS AS (a * 2) STORED, e AS (CAST(a AS TEXT) || 'x'), [f] INT DEFAULT (1))",
    );
    assert_eq!(t.generated("d").as_deref(), Some("a * 2"));
    assert_eq!(t.generated("E").as_deref(), Some("CAST(a AS TEXT) || 'x'"), "names compare ignoring ASCII case");
    assert_eq!(t.generated("a"), None);
    assert_eq!(t.generated("f"), None, "a default is not generated");
    assert_eq!(t.generated("missing"), None);
}

#[test]
fn checks_of_columns_and_of_the_table_with_their_names_and_columns() {
    let cols = |names: &[&str]| -> Vec<XColumn> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| XColumn {
                cid: i as i64,
                name: n.to_string(),
                type_name: String::new(),
                not_null: false,
                default: None,
                pk: 0,
                hidden: 0,
            })
            .collect()
    };
    let t = TableText::read(
        "CREATE TABLE t(price REAL CHECK (price >= 0), qty INT CONSTRAINT qty_pos CHECK(qty > 0), \
         CONSTRAINT \"cheap\" CHECK (price * qty < 100), UNIQUE (price))",
    );
    let got: Vec<(String, String, Vec<String>)> =
        t.checks(&cols(&["price", "qty"])).into_iter().map(|c| (c.name, c.expression, c.columns)).collect();
    assert_eq!(
        got,
        [
            (String::new(), "price >= 0".to_string(), vec!["price".to_string()]),
            ("qty_pos".to_string(), "qty > 0".to_string(), vec!["qty".to_string()]),
            ("cheap".to_string(), "price * qty < 100".to_string(), vec!["price".to_string(), "qty".to_string()]),
        ]
    );
}

#[test]
fn an_indexs_keys_and_condition_are_read_from_its_text() {
    let sql = "CREATE UNIQUE INDEX ix ON t(lower(name) COLLATE NOCASE DESC, \"id\") WHERE deleted IS NULL AND (a, b) > (1, 2)";
    assert_eq!(index_items(sql), ["lower(name) COLLATE NOCASE DESC", "\"id\""]);
    assert_eq!(index_predicate(sql).as_deref(), Some("deleted IS NULL AND (a, b) > (1, 2)"));
    assert_eq!(index_predicate("CREATE INDEX ix ON t(a)"), None);
}

#[test]
fn a_triggers_timing_events_and_condition() {
    let t = trigger_of(
        "audit".into(),
        "CREATE TRIGGER audit AFTER UPDATE OF price, \"q t\" ON items FOR EACH ROW WHEN new.price > 0 \
         BEGIN INSERT INTO log VALUES (new.id); END"
            .into(),
    );
    assert_eq!(
        (t.timing, t.events.as_slice(), t.for_each_row),
        (TriggerTiming::After, &[TriggerEvent::Update][..], true)
    );
    assert_eq!(t.update_columns, ["\"price\"", "\"q t\""]);
    assert_eq!(t.condition.as_deref(), Some("new.price > 0"));
    let t = trigger_of("v_ins".into(), "CREATE TRIGGER v_ins INSTEAD OF INSERT ON v BEGIN SELECT 1; END".into());
    assert_eq!(
        (t.timing, t.events.as_slice(), t.condition),
        (TriggerTiming::InsteadOf, &[TriggerEvent::Insert][..], None)
    );
    // No timing written: BEFORE.
    let t = trigger_of("d".into(), "CREATE TRIGGER d DELETE ON t BEGIN SELECT 1; END".into());
    assert_eq!((t.timing, t.events.as_slice()), (TriggerTiming::Before, &[TriggerEvent::Delete][..]));
}

#[test]
fn a_typed_name_is_read_as_sqlite_reads_names() {
    let parts = typed_name;
    assert_eq!(parts("users"), Ok((None, vec!["users".to_string()])));
    assert_eq!(parts("main.\"Order Items\""), Ok((None, vec!["main".to_string(), "Order Items".to_string()])));
    assert_eq!(parts("index [ix a]"), Ok((Some(Wanted::Index), vec!["ix a".to_string()])));
    assert_eq!(parts("trigger `t`"), Ok((Some(Wanted::Trigger), vec!["t".to_string()])));
    assert_eq!(parts("table"), Ok((None, vec!["table".to_string()])), "a kind word alone is a name");
    for bad in ["", "a.", ".a", "a b", "a..b"] {
        assert_eq!(parts(bad), Err(DbError::NotAName), "{bad:?}");
    }
}

#[test]
fn a_foreign_keys_definition_names_its_actions() {
    let fk = ForeignKey {
        name: String::new(),
        columns: vec!["a".into(), "b".into()],
        ref_schema: SCHEMA.into(),
        ref_table: "p".into(),
        ref_columns: vec!["x".into(), "y".into()],
        on_delete: FkAction::Cascade,
        on_update: FkAction::NoAction,
        definition: String::new(),
    };
    assert_eq!(fk_definition(&fk), "FOREIGN KEY (\"a\", \"b\") REFERENCES \"p\"(\"x\", \"y\") ON DELETE CASCADE");
    assert_eq!(fk_action("set null"), FkAction::SetNull);
}

/// A file whose tables have foreign and unique keys, read on a connection that refuses one
/// pragma: as a read of a file another connection holds locked fails between two reads.
fn refusing(pragma: &'static str) -> Connection {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE p(id INTEGER PRIMARY KEY, code TEXT UNIQUE);
         CREATE TABLE c(id INTEGER PRIMARY KEY, pid INTEGER REFERENCES p, code TEXT REFERENCES p(code));",
    )
    .unwrap();
    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Pragma { pragma_name, .. } if pragma_name == pragma => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    conn
}

#[test]
fn a_key_read_that_fails_is_an_error_not_no_keys() {
    for pragma in ["table_xinfo", "foreign_key_list", "index_list", "index_xinfo"] {
        assert!(keys(&refusing(pragma)).is_err(), "keys, {pragma} refused");
    }
    assert!(catalog(&refusing("table_xinfo")).is_err(), "the catalogue");
}

#[test]
fn a_keys_target_that_cannot_be_read_is_an_error_not_no_columns() {
    // `REFERENCES p`: the target's columns are its primary key, read from `p`'s columns.
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let mut conn = refusing("none");
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Pragma { pragma_name: "table_xinfo", pragma_value: Some("p") } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    let read = structure(&conn, "main", "c");
    assert!(read.is_err(), "{read:?}");
}

#[test]
fn a_without_rowid_table_reads_the_same_when_its_rowid_read_fails() {
    // Whether a table has a rowid is read on its own; for a `WITHOUT ROWID` table it changes
    // nothing when that read fails: its primary key has an index of its own (so it is never
    // the rowid's alias) and its columns are `NOT NULL` (so it orders the rows).
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE w(id INTEGER PRIMARY KEY, v TEXT) WITHOUT ROWID;
         CREATE TABLE w2(x TEXT, y INT, v TEXT, PRIMARY KEY (x, y)) WITHOUT ROWID;",
    )
    .unwrap();
    let read = |conn: &Connection| {
        ["w", "w2"].map(|t| (structure(conn, "main", t).unwrap(), order_keys(conn, "main", t).unwrap().primary_key))
    };
    let whole = read(&conn);
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Pragma { pragma_name: "table_list", .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    assert_eq!(read(&conn), whole);
    assert!(!whole[0].0.storage_key && whole[0].0.columns[0].fill == ColumnFill::Default);
    assert_eq!(whole[1].1, ["x", "y"]);
}

#[test]
fn a_columns_collation_is_its_last_collate() {
    let t = TableText::read(
        "CREATE TABLE t(a TEXT COLLATE NOCASE COLLATE BINARY, b TEXT COLLATE RTRIM, c TEXT CHECK (c > 'x' COLLATE NOCASE), d TEXT)",
    );
    assert_eq!(t.collation("a").as_deref(), Some("BINARY"), "SQLite uses the last COLLATE");
    assert_eq!(t.collation("b").as_deref(), Some("RTRIM"));
    assert_eq!(t.collation("c"), None, "a COLLATE inside a CHECK is not the column's");
    assert_eq!(t.collation("d"), None);
}
