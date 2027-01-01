use super::*;
use crate::driver::ValueKind;
use crate::driver::structure::{ColumnFill, Index, KeyConstraint, RelationKind, StructureColumn};

const PG: Dialect = Dialect::Postgres;

fn my() -> Dialect {
    Dialect::MySql(Default::default())
}

fn meta(name: &str, ty: &str, kind: ValueKind) -> ColumnMeta {
    ColumnMeta::new(name.into(), ty.into(), kind, None)
}

fn structure(columns: &[(&str, bool)], pk: Option<&[&str]>, unique: &[&[&str]]) -> TableStructure {
    let key = |cols: &[&str]| KeyConstraint {
        name: "k".into(),
        columns: cols.iter().map(|c| c.to_string()).collect(),
        definition: String::new(),
    };
    TableStructure {
        kind: RelationKind::Table,
        estimated_rows: None,
        total_bytes: None,
        columns: columns
            .iter()
            .map(|(n, not_null)| StructureColumn {
                name: n.to_string(),
                type_name: "int".into(),
                not_null: *not_null,
                default: None,
                fill: ColumnFill::Default,
                enum_labels: Vec::new(),
                collation: None,
                invisible: false,
                base_type: None,
                money: None,
                unpadded: false,
                inherited_default: None,
                reads: Default::default(),
            })
            .collect(),
        primary_key: pk.map(key),
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
        unique_constraints: unique.iter().map(|u| key(u)).collect(),
        checks: Vec::new(),
        rules: None,
        triggers: Vec::new(),
        hidden: Vec::new(),
        estimates: false,
        inherited: false,
        storage_key: false,
        version_unsure: Vec::new(),
    }
}

fn index(cols: &[&str], options: &[&str]) -> Index {
    Index {
        name: "i".into(),
        columns: cols.iter().map(|c| c.to_string()).collect(),
        options: options.iter().map(|o| o.to_string()).collect(),
        include: Vec::new(),
        key_columns: cols.iter().map(|c| Some(c.to_string())).collect(),
        include_columns: Vec::new(),
        unique: true,
        method: "btree".into(),
        predicate: None,
        primary: false,
        constraint: true,
        definition: String::new(),
        valid: true,
    }
}

#[test]
fn the_primary_key_comes_first_then_a_unique_key_of_not_null_columns() {
    let s = structure(&[("a", true), ("b", true), ("c", false)], Some(&["b", "a"]), &[&["c"]]);
    assert_eq!(table_key(&s), Ok(vec!["b".to_string(), "a".to_string()]), "in the constraint's order");
    let s = structure(&[("a", true), ("b", false)], None, &[&["b"], &["a"]]);
    assert_eq!(table_key(&s), Ok(vec!["a".to_string()]), "a nullable unique column never reaches its NULLs");
    let s = structure(&[("a", false)], None, &[&["a"]]);
    assert_eq!(table_key(&s), Err(NotKeyset::NoKey));
    assert_eq!(table_key(&structure(&[("a", true)], None, &[])), Err(NotKeyset::NoKey));
}

#[test]
fn a_key_whose_index_orders_otherwise_is_not_used() {
    let mut s = structure(&[("a", true), ("b", true)], Some(&["a", "b"]), &[]);
    s.indexes.push(index(&["a", "b"], &["", "DESC"]));
    assert_eq!(table_key(&s), Err(NotKeyset::Ordered("b".into())));
    s.indexes[0].options = vec![String::new(), String::new()];
    assert_eq!(table_key(&s), Ok(vec!["a".to_string(), "b".to_string()]));
}

fn cols() -> Vec<ColumnMeta> {
    vec![
        meta("id", "int8", ValueKind::Integer),
        meta("name", "text", ValueKind::Text),
        meta("price", "float8", ValueKind::Float),
        meta("data", "bytea", ValueKind::Bytes),
    ]
}

fn names(c: &[ColumnMeta]) -> Vec<String> {
    c.iter().map(|c| c.name.clone()).collect()
}

#[test]
fn postgres_chunks_compare_the_key_as_a_row_in_index_order() {
    let c = cols();
    let key = ["name".to_string(), "id".to_string()];
    let k = Keyset::new(PG, "s", "t", &key, &c, &names(&c), true).unwrap();
    assert_eq!(k.first(), "SELECT * FROM \"s\".\"t\" ORDER BY \"name\", \"id\" LIMIT 10000");
    let last = [Some("9007199254740993".into()), Some("O'Neil \\ x".into()), None, None];
    assert_eq!(
        k.after(&last).unwrap(),
        "SELECT * FROM \"s\".\"t\" WHERE (\"name\", \"id\") OPERATOR(pg_catalog.>) (E'O''Neil \\\\ x', 9007199254740993) ORDER BY \"name\", \"id\" LIMIT 10000",
        "numbers bare (every digit), text a literal"
    );
    let one = Keyset::new(PG, "s", "t", &["id".to_string()], &c, &names(&c), true).unwrap();
    assert_eq!(
        one.after(&[Some("5".into()), None, None, None]).unwrap(),
        "SELECT * FROM \"s\".\"t\" WHERE \"id\" OPERATOR(pg_catalog.>) 5 ORDER BY \"id\" LIMIT 10000"
    );
    let bytes = Keyset::new(PG, "s", "t", &["data".to_string()], &c, &names(&c), true).unwrap();
    assert!(
        bytes
            .after(&[None, None, None, Some("\\x00ff".into())])
            .unwrap()
            .contains("\"data\" OPERATOR(pg_catalog.>) E'\\\\x00ff'")
    );
}

/// A key value ending in a backslash reads the same with `standard_conforming_strings` off: the
/// chunk's text is the same tokens either way, the next key value still its own.
#[test]
fn postgres_chunk_literals_read_the_same_whatever_standard_conforming_strings_is() {
    use crate::sql::lexer::{lex, lex_backslash_strings};
    let c = cols();
    let key = ["name".to_string(), "id".to_string()];
    let k = Keyset::new(PG, "s", "t", &key, &c, &names(&c), true).unwrap();
    let sql = k.after(&[Some("7".into()), Some("C:\\dir\\".into()), None, None]).unwrap();
    assert!(sql.contains("(E'C:\\\\dir\\\\', 7)"), "{sql}");
    assert_eq!(lex(&sql), lex_backslash_strings(&sql), "{sql}");
}

#[test]
fn mysql_chunks_write_the_comparison_out() {
    let c = cols();
    let key = ["id".to_string(), "name".to_string(), "data".to_string()];
    let k = Keyset::new(my(), "s", "t", &key, &c, &names(&c), true).unwrap();
    assert_eq!(k.first(), "SELECT * FROM `s`.`t` ORDER BY `id`, `name`, `data` LIMIT 10000");
    let last = [Some("18446744073709551615".into()), Some("a\\b".into()), None, Some("0x00FF".into())];
    assert_eq!(
        k.after(&last).unwrap(),
        "SELECT * FROM `s`.`t` WHERE `id` > 18446744073709551615 OR \
         (`id` = 18446744073709551615 AND (`name` > _utf8mb4 X'615C62' OR (`name` = _utf8mb4 X'615C62' AND \
         (`data` > X'00FF')))) ORDER BY `id`, `name`, `data` LIMIT 10000",
        "a backslash is read the same whatever NO_BACKSLASH_ESCAPES says"
    );
    // Bytes not in the driver's form cannot be compared back.
    assert_eq!(k.after(&[Some("1".into()), Some("a".into()), None, Some("raw".into())]), None);
    // A NULL key value (never in a key, but not trusted) ends the chunks.
    assert_eq!(k.after(&[None, Some("a".into()), None, Some("0x00".into())]), None);
}

#[test]
fn key_kinds_are_an_allowlist() {
    let pg = |m: ColumnMeta| key_kind(PG, &m, true);
    assert_eq!(pg(meta("f", "float8", ValueKind::Float)), Err(NotKeyset::Kind("f".into())), "floats are rounded");
    assert_eq!(pg(meta("m", "money", ValueKind::Decimal)), Err(NotKeyset::Kind("m".into())));
    assert_eq!(pg(meta("u", "uuid", ValueKind::Other)), Ok(Kind::Text));
    assert_eq!(pg(meta("t", "timestamptz", ValueKind::TimestampTz)), Ok(Kind::Text));
    assert_eq!(pg(meta("j", "jsonb", ValueKind::Json)), Err(NotKeyset::Kind("j".into())));
    assert_eq!(pg(meta("e", "mood", ValueKind::Other)), Err(NotKeyset::Kind("e".into())));
    let mysql = |m: ColumnMeta, text_ok| key_kind(my(), &m, text_ok);
    assert_eq!(mysql(meta("t", "TIMESTAMP", ValueKind::TimestampTz), true), Err(NotKeyset::Kind("t".into())));
    assert_eq!(mysql(meta("v", "VARCHAR", ValueKind::Text), false), Err(NotKeyset::Kind("v".into())));
    assert_eq!(mysql(meta("v", "VARCHAR", ValueKind::Text), true), Ok(Kind::Text));
    assert_eq!(mysql(meta("d", "DATETIME", ValueKind::Timestamp), true), Ok(Kind::Text));
    assert_eq!(mysql(meta("u", "uuid", ValueKind::Other), true), Err(NotKeyset::Kind("u".into())));
    assert_eq!(mysql(meta("e", "enum", ValueKind::Text), true), Err(NotKeyset::Kind("e".into())), "sorted by number");
    assert_eq!(mysql(meta("s", "set", ValueKind::Text), true), Err(NotKeyset::Kind("s".into())));
}

/// A MySQL or MariaDB key read as bytes is a key only in a session whose results are `utf8mb4`:
/// with results in the binary character set, text and MariaDB's `INET6`, `UUID` and `INET4` come
/// as bytes of their text, and a chunk's bound written as `X'…'` would be another value (an
/// `INET6` text of 16 characters is another address), so the table is read with one statement.
#[test]
fn a_mysql_key_read_as_bytes_needs_results_in_utf8mb4() {
    let mysql = |m: ColumnMeta, text_ok| key_kind(my(), &m, text_ok);
    assert_eq!(mysql(meta("b", "varbinary", ValueKind::Bytes), true), Ok(Kind::Bytes));
    assert_eq!(mysql(meta("i", "binary", ValueKind::Bytes), false), Err(NotKeyset::Kind("i".into())));
}

#[test]
fn the_result_must_be_the_table_itself() {
    let c = cols();
    let mut other = names(&c);
    other.swap(0, 1);
    assert_eq!(Keyset::new(PG, "s", "t", &["id".to_string()], &c, &other, true), Err(NotKeyset::NotTheTable));
    assert_eq!(
        Keyset::new(PG, "s", "t", &["price".to_string()], &c, &names(&c), true),
        Err(NotKeyset::Kind("price".into()))
    );
}

#[test]
fn a_key_read_with_replaced_characters_is_not_written_back() {
    let c = cols();
    let k = Keyset::new(PG, "s", "t", &["name".to_string()], &c, &names(&c), true).unwrap();
    assert_eq!(k.after(&[None, Some("caf\u{FFFD}".into()), None, None]), None);
    assert!(k.after(&[None, Some("caf\u{e9}".into()), None, None]).is_some());
}

#[test]
fn a_table_others_inherit_from_is_not_read_by_its_key() {
    let mut s = structure(&[("a", true)], Some(&["a"]), &[]);
    s.inherited = true;
    assert_eq!(table_key(&s), Err(NotKeyset::NoKey));
}

#[test]
fn a_prefix_key_is_not_used() {
    let mut s = structure(&[("a", true)], None, &[&["a"]]);
    let mut i = index(&["a"], &[""]);
    i.columns = vec!["`a`(10)".into()];
    s.indexes.push(i);
    assert_eq!(table_key(&s), Err(NotKeyset::Ordered("a".into())));
}

/// A chunk is a plain `SELECT` on every engine: the MySQL driver adds its bounds when it sends
/// the chunk, after reading what it does (a bound written before the `SELECT`, as MariaDB's is,
/// would not read as a read).
#[test]
fn keyset_chunk_select_is_plain() {
    let c = cols();
    let key = ["id".to_string()];
    for d in [my(), PG] {
        let k = Keyset::new(d, "s", "t", &key, &c, &names(&c), true).unwrap();
        let first = k.first();
        let after = k.after(&[Some("7".into()), Some("a".into()), None, Some("0x00".into())]).unwrap();
        for sql in [first, after] {
            let plain = if d == PG { "SELECT * FROM \"s\".\"t\" " } else { "SELECT * FROM `s`.`t` " };
            assert!(sql.starts_with(plain), "{d:?}: {sql}");
            assert!(!sql.contains("/*"), "{d:?}: {sql}");
        }
    }
}

/// A keyset export of a read that names invisible columns names them in every chunk, after `*`:
/// the key's places in the result are the table's own, before them.
#[test]
fn a_keyset_names_the_invisible_columns_it_is_given() {
    let columns = [meta("id", "int", ValueKind::Integer)];
    let names = vec!["secret".to_string(), "a`b".to_string()];
    for (d, select) in [
        (my(), "SELECT *, `secret`, `a``b` FROM `shop`.`users`"),
        (PG, r#"SELECT *, "secret", "a`b" FROM "shop"."users""#),
    ] {
        let k = Keyset::new(d, "shop", "users", &["id".into()], &columns, &["id".into()], false)
            .unwrap()
            .with_invisible(names.clone());
        let order = if d == PG { r#""id""# } else { "`id`" };
        assert_eq!(k.first(), format!("{select} ORDER BY {order} LIMIT 10000"));
        let after = k.after(&[Some("7".into()), Some("x".into()), None]).unwrap();
        assert!(after.starts_with(&format!("{select} WHERE ")), "{after}");
    }
}
