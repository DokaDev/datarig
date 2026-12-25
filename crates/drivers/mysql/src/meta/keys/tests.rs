use super::*;
use datarig_core::driver::ColumnOrigin;
use datarig_core::driver::keys::KeyMarks;

fn row(
    kind: &str,
    schema: &str,
    table: &str,
    a: Option<&str>,
    b: Option<&str>,
    c: Option<&str>,
    d: Option<&str>,
) -> RawRow {
    let s = |v: Option<&str>| v.map(str::to_string);
    (kind.into(), schema.into(), table.into(), s(a), s(b), s(c), s(d), None, None, None)
}

/// An `int` column that may be NULL.
fn col(schema: &str, table: &str, n: &str, name: &str, extra: &str, kind: &str) -> RawRow {
    let mut r = row("C", schema, table, Some(n), Some(name), Some(extra), Some(kind));
    r.7 = Some("YES".into());
    r.9 = Some("int".into());
    r
}

/// Part `n` of foreign key `name` of `schema.table`: its column `column` references `to`
/// (database, table, column).
fn fk(schema: &str, table: &str, name: &str, n: u32, column: &str, to: (&str, &str, &str)) -> RawRow {
    let s = |v: &str| Some(v.to_string());
    let (to_schema, to_table, to_column) = to;
    (
        "F".into(),
        schema.into(),
        table.into(),
        s(&n.to_string()),
        s(column),
        s(name),
        s(to_schema),
        s(to_table),
        s(to_column),
        None,
    )
}

fn lctn(v: &str) -> RawRow {
    row("L", "", "", Some(v), None, None, None)
}

/// `shop.orders` (a key, a foreign key, a unique key on whole columns, one on a prefix, one on
/// an expression, a generated and an `AUTO_INCREMENT` column) and the view `shop.summary`.
fn rows(l: &str) -> Vec<RawRow> {
    vec![
        lctn(l),
        col("shop", "orders", "1", "id", "auto_increment", "BASE TABLE"),
        col("shop", "orders", "2", "user_id", "", "BASE TABLE"),
        col("shop", "orders", "3", "Code", "", "BASE TABLE"),
        col("shop", "orders", "4", "note", "", "BASE TABLE"),
        col("shop", "orders", "5", "twice", "STORED GENERATED", "BASE TABLE"),
        col("shop", "orders", "6", "low", "VIRTUAL GENERATED", "BASE TABLE"),
        col("shop", "orders", "7", "at", "DEFAULT_GENERATED on update CURRENT_TIMESTAMP", "BASE TABLE"),
        col("shop", "summary", "1", "id", "", "VIEW"),
        row("P", "shop", "orders", Some("1"), Some("id"), Some("PRIMARY"), None),
        fk("shop", "orders", "fk_user", 1, "user_id", ("shop", "users", "id")),
        row("U", "shop", "orders", Some("uq_code"), Some("Code"), None, Some("1")),
        row("U", "shop", "orders", Some("uq_note_prefix"), Some("note"), Some("10"), Some("1")),
        row("U", "shop", "orders", Some("uq_fn"), None, None, Some("1")),
        row("U", "shop", "orders", Some("uq_pair"), Some("user_id"), None, Some("1")),
        row("U", "shop", "orders", Some("uq_pair"), Some("note"), Some("5"), Some("2")),
    ]
}

fn marks(k: &KeyCatalog, table: &str, column: &str) -> KeyMarks {
    k.marks_by_name("shop", table, column)
}

#[test]
fn keys_mark_whole_columns_only() {
    let k = catalog(rows("0"), false).unwrap();
    assert_eq!(marks(&k, "orders", "id"), KeyMarks { pk: true, fk: false, unique: false });
    assert_eq!(
        marks(&k, "orders", "user_id"),
        KeyMarks { pk: false, fk: true, unique: false },
        "a key with a prefix part marks none of its columns"
    );
    assert_eq!(marks(&k, "orders", "Code"), KeyMarks { pk: false, fk: false, unique: true });
    assert!(!marks(&k, "orders", "note").any(), "a unique prefix makes only the prefix unique");
}

#[test]
fn generated_columns_take_no_value_and_auto_increment_is_marked() {
    let k = catalog(rows("0"), false).unwrap();
    let t = k.find(Some("shop"), "orders").unwrap();
    let generated: Vec<(&str, Generated)> = t.columns.values().map(|c| (c.name.as_str(), c.generated)).collect();
    assert_eq!(
        generated,
        [
            ("id", Generated::AutoIncrement),
            ("user_id", Generated::No),
            ("Code", Generated::No),
            ("note", Generated::No),
            ("twice", Generated::Expression),
            ("low", Generated::Expression),
            ("at", Generated::No),
        ]
    );
    assert!(!t.view);
    assert!(k.find(Some("shop"), "summary").unwrap().view);
}

#[test]
fn names_compare_as_the_server_does() {
    let origin = |schema: &str, table: &str, column: &str| ColumnOrigin::Named {
        schema: schema.into(),
        table: table.into(),
        column: column.into(),
    };
    // A column's name never minds the case; a table's does with lower_case_table_names = 0.
    let exact = catalog(rows("0"), false).unwrap();
    assert!(exact.marks(Some(&origin("shop", "orders", "ID"))).pk);
    assert!(exact.marks(Some(&origin("shop", "orders", "code"))).unique);
    assert!(!exact.marks(Some(&origin("shop", "Orders", "id"))).pk);
    assert!(exact.find(Some("SHOP"), "orders").is_err());
    for l in ["1", "2"] {
        let k = catalog(rows(l), false).unwrap();
        assert!(k.marks(Some(&origin("SHOP", "Orders", "Id"))).pk, "lower_case_table_names = {l}");
        assert!(k.find(Some("Shop"), "ORDERS").is_ok());
        assert!(k.find(None, "Orders").is_ok());
        assert_eq!(k.names(), NameRule::MySql { tables_ignore_case: true });
    }
    assert_eq!(exact.names(), NameRule::MySql { tables_ignore_case: false });
}

#[test]
fn what_the_model_cannot_read_fails_the_read() {
    let mut no_rule = rows("0");
    no_rule.remove(0);
    assert!(matches!(catalog(no_rule, false), Err(DbError::Server(m)) if m.contains("lower_case_table_names")));
    assert!(matches!(catalog(rows("7"), false), Err(DbError::Server(_))));
    let mut odd = rows("0");
    odd.push(row("X", "shop", "orders", None, None, None, None));
    assert!(matches!(catalog(odd, false), Err(DbError::Server(m)) if m.contains("kind X")));
    let mut bad = rows("0");
    bad.push(col("shop", "orders", "x", "y", "", "BASE TABLE"));
    assert!(catalog(bad, false).is_err(), "a position that is no number");
}

#[test]
fn the_statement_reads_nothing_that_opens_a_table() {
    for (mariadb, parts) in [(false, 3), (true, 4)] {
        let sql = statement(crate::engine::family_of(mariadb));
        for opens in ["TABLE_ROWS", "DATA_LENGTH", "INDEX_LENGTH", "CARDINALITY", "SHOW "] {
            assert!(!sql.contains(opens), "{opens}: {sql}");
        }
        assert_eq!(sql.matches("NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')").count(), parts);
        assert_eq!(sql.contains("CHECK_CONSTRAINTS"), mariadb, "{sql}");
    }
}

/// MariaDB: a column whose own check is exactly `json_valid(<the column>)` holds JSON documents;
/// a check that does more, a table's check, another column's or one of another table marks
/// nothing. A name with a backtick is written doubled in the clause.
#[test]
fn a_column_whose_own_check_is_json_valid_is_json() {
    let check = |table: &str, name: &str, level: &str, clause: &str| {
        row("J", "shop", table, Some(name), Some(level), Some(clause), None)
    };
    let mut r = rows("0");
    r.extend([
        col("shop", "orders", "8", "doc", "", "BASE TABLE"),
        col("shop", "orders", "9", "more", "", "BASE TABLE"),
        col("shop", "orders", "10", "t`ick", "", "BASE TABLE"),
        col("shop", "orders", "11", "whole", "", "BASE TABLE"),
        col("shop", "summary", "2", "doc", "", "VIEW"),
        check("orders", "doc", "Column", "json_valid(`doc`)"),
        check("orders", "more", "Column", "json_valid(`more`) and json_length(`more`) > 0"),
        check("orders", "t`ick", "Column", "json_valid(`t``ick`)"),
        check("orders", "whole", "Table", "json_valid(`whole`)"),
        check("orders", "note", "Column", "json_valid(`doc`)"),
        check("items", "doc", "Column", "json_valid(`doc`)"),
    ]);
    let k = catalog(r, false).unwrap();
    let json = |table: &str, column: &str| {
        let o = ColumnOrigin::Named { schema: "shop".into(), table: table.into(), column: column.into() };
        k.json(Some(&o))
    };
    assert!(json("orders", "doc"));
    assert!(json("orders", "t`ick"));
    for (table, column) in
        [("orders", "more"), ("orders", "whole"), ("orders", "note"), ("orders", "id"), ("summary", "doc")]
    {
        assert!(!json(table, column), "{table}.{column}");
    }
    assert!(!k.json(None), "no origin");
}

/// A foreign key may be named `PRIMARY`: only a key that references nothing is the primary key.
#[test]
fn the_primary_key_is_the_one_that_references_nothing() {
    let sql = statement(crate::engine::family_of(false));
    assert!(sql.contains("IF(k.REFERENCED_TABLE_NAME IS NULL, 'P', 'F')"), "{sql}");
    assert!(sql.contains("(k.CONSTRAINT_NAME = 'PRIMARY' AND k.REFERENCED_TABLE_NAME IS NULL)"), "{sql}");
    assert!(!sql.contains("IF(k.CONSTRAINT_NAME = 'PRIMARY'"), "{sql}");
}

/// `KEY_COLUMN_USAGE` may write a name in another case than `COLUMNS`: the keys still mark it.
/// The server's own time zone is kept.
#[test]
fn key_columns_are_found_as_the_server_compares_names() {
    let mut r = rows("1");
    r.push(row("Z", "", "", Some("UTC"), None, None, None));
    r.push(row("U", "SHOP", "ORDERS", Some("uq_low"), Some("LOW"), None, Some("1")));
    let k = catalog(r, false).unwrap();
    assert!(marks(&k, "orders", "low").unique);
    assert_eq!(k.server_zone(), Some("UTC"));
    assert_eq!(catalog(rows("0"), false).unwrap().server_zone(), None);
}

/// A column of `shop.table` that is `NOT NULL`.
fn not_null(table: &str, n: &str, name: &str) -> RawRow {
    let mut r = col("shop", table, n, name, "", "BASE TABLE");
    r.7 = Some("NO".into());
    r
}

/// `shop.users` (a primary key on `id`, a unique `email`), `shop.lines` (a composite primary
/// key, a composite foreign key to `shop.orders` written in another order than its columns, a
/// self-reference, a link to another database's table and one to a table that is not there)
/// and `shop.orders` (a composite unique key whose parts come out of order).
fn linked(l: &str) -> Vec<RawRow> {
    let u =
        |table: &str, key: &str, column: &str, n: &str| row("U", "shop", table, Some(key), Some(column), None, Some(n));
    let p = |table: &str, column: &str, n: &str| row("P", "shop", table, Some(n), Some(column), Some("PRIMARY"), None);
    vec![
        lctn(l),
        not_null("users", "1", "id"),
        col("shop", "users", "2", "email", "", "BASE TABLE"),
        not_null("orders", "1", "id"),
        not_null("orders", "2", "region"),
        not_null("orders", "3", "number"),
        not_null("lines", "1", "order_number"),
        not_null("lines", "2", "order_region"),
        not_null("lines", "3", "n"),
        col("shop", "lines", "4", "parent_n", "", "BASE TABLE"),
        col("shop", "lines", "5", "user_id", "", "BASE TABLE"),
        col("shop", "lines", "6", "gone_id", "", "BASE TABLE"),
        col("shop", "plain", "1", "v", "", "BASE TABLE"),
        col("shop", "summary", "1", "id", "", "VIEW"),
        p("users", "id", "1"),
        p("orders", "id", "1"),
        u("users", "uq_email", "email", "1"),
        u("orders", "uq_number", "number", "2"),
        u("orders", "uq_number", "region", "1"),
        p("lines", "n", "2"),
        p("lines", "order_region", "1"),
        fk("shop", "lines", "fk_order", 2, "order_number", ("shop", "orders", "number")),
        fk("shop", "lines", "fk_order", 1, "order_region", ("shop", "orders", "region")),
        fk("shop", "lines", "fk_parent", 1, "parent_n", ("shop", "lines", "n")),
        fk("shop", "lines", "fk_user", 1, "user_id", ("crm", "Users", "id")),
        fk("shop", "lines", "fk_gone", 1, "gone_id", ("shop", "gone", "id")),
    ]
}

fn links(k: &KeyCatalog) -> &[Link] {
    match k.links() {
        Links::Read(links) => links,
        Links::NotRead => panic!("the links were read"),
    }
}

/// Each foreign key is one link: its name, its columns in the key's order (not the table's, not
/// the rows'), the database, table and columns it references by name, checked by the server.
#[test]
fn foreign_keys_are_links_in_the_keys_order() {
    let k = catalog(linked("0"), false).unwrap();
    let id = |table: &str| k.table_id("shop", table).unwrap();
    let named = |schema: &str, table: &str, columns: &[&str]| LinkTarget::Named {
        schema: schema.into(),
        table: table.into(),
        columns: columns.iter().map(|c| c.to_string()).collect(),
    };
    let link = |name: &str, columns: Vec<i16>, target: LinkTarget, types| Link {
        name: Some(name.into()),
        table: id("lines"),
        columns,
        target,
        state: LinkState::CheckedOnWrite,
        types,
    };
    // The types of a table that is not listed are not known.
    let (same, unknown) = (TypesAlike::BOTH, TypesAlike::NEITHER);
    assert_eq!(
        links(&k),
        [
            link("fk_gone", vec![6], named("shop", "gone", &["id"]), unknown),
            link("fk_order", vec![2, 1], named("shop", "orders", &["region", "number"]), same),
            link("fk_parent", vec![4], named("shop", "lines", &["n"]), same),
            link("fk_user", vec![5], named("crm", "Users", &["id"]), unknown),
        ]
    );
    for column in ["order_number", "order_region", "parent_n", "user_id", "gone_id"] {
        assert!(marks(&k, "lines", column).fk, "{column}");
    }
}

/// Whether each column is `NOT NULL`; each table's primary key and unique keys on whole columns,
/// in the key's order; a table without keys has none, a view no key sets at all.
#[test]
fn columns_say_not_null_and_tables_their_key_sets() {
    let k = catalog(linked("0"), false).unwrap();
    let t = |table: &str| k.find(Some("shop"), table).unwrap();
    let nulls: Vec<(&str, Option<bool>)> = t("lines").columns.values().map(|c| (c.name.as_str(), c.not_null)).collect();
    assert_eq!(
        nulls,
        [
            ("order_number", Some(true)),
            ("order_region", Some(true)),
            ("n", Some(true)),
            ("parent_n", Some(false)),
            ("user_id", Some(false)),
            ("gone_id", Some(false)),
        ]
    );
    assert_eq!(t("lines").key_sets, Some(KeySets { primary: Some(vec![2, 3]), unique: vec![] }));
    assert_eq!(t("orders").key_sets, Some(KeySets { primary: Some(vec![1]), unique: vec![vec![2, 3]] }));
    assert_eq!(t("users").key_sets, Some(KeySets { primary: Some(vec![1]), unique: vec![vec![2]] }));
    assert_eq!(t("plain").key_sets, Some(KeySets::default()), "read: no keys");
    assert_eq!(t("summary").key_sets, None, "a view has no keys");
    // A key on a prefix or an expression is no key on whole columns.
    let k = catalog(rows("0"), false).unwrap();
    assert_eq!(
        k.find(Some("shop"), "orders").unwrap().key_sets,
        Some(KeySets { primary: Some(vec![1]), unique: vec![vec![3]] })
    );
    assert!(k.tables().all(|(_, t)| !t.keys_unknown));
}

/// Read, and none: a catalog whose tables have no foreign keys.
#[test]
fn no_foreign_keys_read_as_none_not_as_not_read() {
    let k = catalog(vec![lctn("0"), col("shop", "plain", "1", "v", "", "BASE TABLE")], false).unwrap();
    assert_eq!(k.links(), &Links::Read(vec![]));
}

/// A key or a link with a column the catalog does not hold (the user has no privilege on it)
/// makes that table's keys unknown and is left out; other tables keep theirs. A link of a table
/// the catalog does not hold is left out.
#[test]
fn a_key_column_the_catalog_does_not_hold_makes_the_keys_unknown() {
    let mut r = linked("0");
    r.retain(|row| !(row.0 == "C" && row.2 == "lines" && row.4.as_deref() == Some("user_id")));
    r.push(fk("shop", "hidden", "fk_hidden", 1, "x", ("shop", "users", "id")));
    r.push(row("P", "shop", "orders", Some("2"), Some("secret"), Some("PRIMARY"), None));
    let k = catalog(r, false).unwrap();
    let t = |table: &str| k.find(Some("shop"), table).unwrap();
    assert!(t("lines").keys_unknown && t("orders").keys_unknown);
    assert!(!t("users").keys_unknown);
    assert_eq!(t("users").key_sets, Some(KeySets { primary: Some(vec![1]), unique: vec![vec![2]] }));
    let names: Vec<&str> = links(&k).iter().filter_map(|l| l.name.as_deref()).collect();
    assert_eq!(names, ["fk_gone", "fk_order", "fk_parent"]);
}

/// A foreign key row without what it references, a column without `IS_NULLABLE` or a key part
/// without its position fails the read.
#[test]
fn key_rows_the_model_cannot_read_fail_the_read() {
    let mut no_target = linked("0");
    no_target.push(row("F", "shop", "lines", Some("1"), Some("n"), Some("fk_x"), Some("shop")));
    assert!(matches!(catalog(no_target, false), Err(DbError::Server(m)) if m.contains("foreign key")));
    let mut no_null = linked("0");
    no_null.push(row("C", "shop", "plain", Some("2"), Some("w"), Some(""), Some("BASE TABLE")));
    assert!(catalog(no_null, false).is_err());
    let mut no_seq = linked("0");
    no_seq.push(row("U", "shop", "plain", Some("uq_v"), Some("v"), None, None));
    assert!(catalog(no_seq, false).is_err());
    let mut no_position = linked("0");
    no_position.push(row("P", "shop", "plain", None, Some("v"), Some("PRIMARY"), None));
    assert!(catalog(no_position, false).is_err());
}

/// The relations graph of the catalog: targets found by the server's name rule, a target the
/// catalog does not hold a stub, and how many rows each end has.
#[test]
fn the_links_make_a_graph_with_multiplicity() {
    use datarig_core::relations::{Card, Node, Stub, build};
    // `crm.users (id NOT NULL PRIMARY KEY)`.
    let crm_users = || {
        let mut id = not_null("users", "1", "id");
        id.1 = "crm".into();
        [id, row("P", "crm", "users", Some("1"), Some("id"), Some("PRIMARY"), None)]
    };
    let mut r = linked("1");
    r.extend(crm_users());
    let k = catalog(r, false).unwrap();
    let g = build(&k).expect("links read");
    let edge = |name: &str| {
        let i = links(&k).iter().position(|l| l.name.as_deref() == Some(name)).unwrap();
        g.edges().iter().find(|e| e.link == i).unwrap()
    };
    let crm = k.table_id("crm", "users").unwrap();
    // `crm.Users` is `crm.users` with lower_case_table_names = 1.
    assert_eq!(edge("fk_user").to, Node::Table(crm));
    let order = edge("fk_order");
    assert_eq!(order.to, Node::Table(k.table_id("shop", "orders").unwrap()));
    assert_eq!(order.target_columns, Some(vec![2, 3]));
    assert_eq!((order.multiplicity.parent, order.multiplicity.child), (Card::One, Card::Many));
    let user = edge("fk_user");
    assert_eq!((user.multiplicity.parent, user.multiplicity.child), (Card::ZeroOrOne, Card::Many));
    let parent = edge("fk_parent");
    assert_eq!(parent.from, parent.to, "a self-reference");
    let Node::Stub(s) = edge("fk_gone").to else { panic!("a stub") };
    assert_eq!(g.stub(s), Some(&Stub::MissingOrUnseen { schema: "shop".into(), table: "gone".into() }));
    // With lower_case_table_names = 0 the name `Users` is another table's.
    let mut r = linked("0");
    r.extend(crm_users());
    let k = catalog(r, false).unwrap();
    let g = build(&k).unwrap();
    let i = links(&k).iter().position(|l| l.name.as_deref() == Some("fk_user")).unwrap();
    assert!(matches!(g.edges()[i].to, Node::Stub(_)));
}

/// Each column's collation: NULL for a type without one. A link on the child's unique key is
/// one to one only when every pair of columns compares by the same collation.
#[test]
fn columns_keep_their_collation_and_links_compare_by_it() {
    use datarig_core::driver::keys::Collation;
    use datarig_core::relations::{Card, build};
    let text = |table: &str, n: &str, name: &str, collation: &str| {
        let mut r = not_null(table, n, name);
        r.8 = Some(collation.into());
        r
    };
    let p = |table: &str, column: &str| row("P", "shop", table, Some("1"), Some(column), Some("PRIMARY"), None);
    let r = |child_collation: &str| {
        vec![
            lctn("0"),
            text("codes", "1", "code", "utf8mb4_bin"),
            not_null("uses", "1", "id"),
            text("uses", "2", "code", child_collation),
            p("codes", "code"),
            p("uses", "id"),
            row("U", "shop", "uses", Some("uq_code"), Some("code"), None, Some("1")),
            fk("shop", "uses", "fk_code", 1, "code", ("shop", "codes", "code")),
        ]
    };
    let k = catalog(r("utf8mb4_bin"), false).unwrap();
    let collations: Vec<Option<Collation>> =
        k.find(Some("shop"), "uses").unwrap().columns.values().map(|c| c.collation.clone()).collect();
    assert_eq!(collations, [Some(Collation::None), Some(Collation::Named("utf8mb4_bin".into()))]);
    let child = |k: &KeyCatalog| build(k).unwrap().edges()[0].multiplicity;
    assert_eq!(child(&k).child, Card::ZeroOrOne);
    let other = catalog(r("utf8mb4_general_ci"), false).unwrap();
    assert_eq!(child(&other).child, Card::Many, "another collation: values that differ may compare equal");
}

/// A key between two types is followed only where InnoDB stores equal values alike: never for a
/// type not said, and one pair of columns of a key that is not takes the whole key.
#[test]
fn types_compare_alike_only_where_they_are_stored_alike() {
    let alike = |a: &str, b: &str, by: &str| {
        let by = if by.is_empty() { Collation::None } else { Collation::Named(by.into()) };
        let one = stored_alike(a, b, &by);
        assert_eq!(one, stored_alike(b, a, &by), "{a} {b}: the same both ways");
        one
    };
    for (a, b, by) in [
        ("int", "int(11)", ""),
        ("tinyint(1)", "tinyint", ""),
        ("int unsigned", "int(10) unsigned", ""),
        ("varchar(20)", "varchar(30)", "utf8mb4_0900_ai_ci"),
        ("char(5)", "varchar(30)", "utf8mb4_general_ci"),
        ("char(5)", "varchar(30)", "utf8mb4_uca1400_ai_ci"),
        ("binary(5)", "varbinary(20)", ""),
        ("decimal(10,2)", "decimal(9,2)", ""),
        ("datetime(3)", "datetime(4)", ""),
        ("bit(5)", "bit(8)", ""),
        ("enum('a','b')", "enum('a','b','c')", "utf8mb4_0900_ai_ci"),
        ("float", "float(7,3)", ""),
        ("year", "year", ""),
    ] {
        assert!(alike(a, b, by), "{a} {b} {by}");
    }
    for (a, b, by) in [
        ("int", "", ""),
        ("int", "int unsigned", ""),
        ("int", "bigint", ""),
        ("char(5)", "varchar(30)", "utf8mb4_0900_ai_ci"),
        ("char(5)", "varchar(30)", "utf8mb4_ja_0900_as_cs"),
        ("char(5)", "varchar(30)", "utf8mb4_uca1400_nopad_ai_ci"),
        ("decimal(10,2)", "decimal(10,4)", ""),
        ("decimal(10,2)", "decimal(6,2)", ""),
        ("datetime", "datetime(6)", ""),
        ("datetime", "datetime /* mariadb-5.3 */", ""),
        ("datetime", "timestamp", ""),
        ("bit(5)", "bit(9)", ""),
        ("enum('a','b')", "enum('b','a')", "utf8mb4_0900_ai_ci"),
        ("enum('a')", "enum('a'',b')", "utf8mb4_0900_ai_ci"),
        ("enum('a','b')", "set('a','b')", "utf8mb4_0900_ai_ci"),
        ("year", "enum('a','b')", ""),
        ("decimal(10,2)", "binary(5)", ""),
    ] {
        assert!(!alike(a, b, by), "{a} {b} {by}");
    }
    let mut r = linked("0");
    let region = r.iter_mut().find(|r| r.0 == "C" && r.4.as_deref() == Some("region")).unwrap();
    region.9 = Some("bigint".into());
    let k = catalog(r, false).unwrap();
    let order = links(&k).iter().find(|l| l.name.as_deref() == Some("fk_order")).unwrap();
    assert_eq!(order.types, TypesAlike::NEITHER);
}

/// A `LONGTEXT` of a database none of whose checks is listed may be a JSON column the server keeps
/// from the user; where one is listed, all are. Nothing is unsure on a server without such columns.
#[test]
fn a_longtext_may_be_json_where_no_check_is_listed() {
    let rows = || {
        let of = |schema: &str, table: &str, n: &str, name: &str, ty: &str, kind: &str| {
            let mut r = col(schema, table, n, name, "", kind);
            r.9 = Some(ty.into());
            r
        };
        let s = |v: &str| Some(v.to_string());
        let check = ("J".into(), "seen".into(), "t".into(), s("doc"), s("Column"), s("json_valid(`doc`)"));
        vec![
            lctn("0"),
            of("kept", "t", "1", "id", "int(11)", "BASE TABLE"),
            of("kept", "t", "2", "doc", "longtext", "BASE TABLE"),
            of("kept", "v", "1", "doc", "longtext", "VIEW"),
            of("seen", "t", "1", "doc", "longtext", "BASE TABLE"),
            of("seen", "u", "1", "doc", "longtext", "BASE TABLE"),
            (check.0, check.1, check.2, check.3, check.4, check.5, None, None, None, None),
        ]
    };
    let at = |schema: &str, table: &str, column: &str| {
        Some(ColumnOrigin::Named { schema: schema.into(), table: table.into(), column: column.into() })
    };
    let k = catalog(rows(), true).unwrap();
    assert_eq!(k.json_unsure(at("kept", "t", "DOC").as_ref()), Some(("kept", "t", "doc")));
    assert!(!k.json(at("kept", "t", "doc").as_ref()));
    for (schema, table, column) in
        [("kept", "t", "id"), ("kept", "v", "doc"), ("seen", "t", "doc"), ("seen", "u", "doc")]
    {
        assert_eq!(k.json_unsure(at(schema, table, column).as_ref()), None, "{schema}.{table}.{column}");
    }
    assert!(k.json(at("seen", "t", "doc").as_ref()));
    let mysql = catalog(rows(), false).unwrap();
    assert_eq!(mysql.json_unsure(at("kept", "t", "doc").as_ref()), None);
}
