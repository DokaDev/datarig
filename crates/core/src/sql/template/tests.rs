use super::*;
use crate::driver::structure::{KeyConstraint, RelationKind};
use crate::sql::dialect::MySqlMode;

fn my() -> Dialect {
    Dialect::MySql(MySqlMode::default())
}

fn maria() -> Dialect {
    Dialect::MariaDb(MySqlMode::default())
}

fn dialects() -> [Dialect; 5] {
    [Dialect::Postgres, my(), maria(), Dialect::Sqlite, Dialect::Mssql]
}

fn col(name: &str, type_name: &str, fill: ColumnFill) -> StructureColumn {
    StructureColumn {
        name: name.into(),
        type_name: type_name.into(),
        not_null: false,
        default: None,
        fill,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    }
}

fn plain(name: &str, type_name: &str) -> StructureColumn {
    col(name, type_name, ColumnFill::Default)
}

fn table(columns: Vec<StructureColumn>, key: &[&str]) -> TableStructure {
    let columns_of = key.iter().map(|k| k.to_string()).collect();
    let primary_key =
        (!key.is_empty()).then(|| KeyConstraint { name: "pk".into(), columns: columns_of, definition: String::new() });
    TableStructure { columns, primary_key, ..TableStructure::new(RelationKind::Table) }
}

fn users() -> TableStructure {
    let columns = vec![
        col("id", "integer", ColumnFill::IdentityAlways),
        plain("name", "text"),
        plain("paid", "numeric(10,2)"),
        col("total", "numeric(12,2)", ColumnFill::Stored("paid * 2".into())),
    ];
    table(columns, &["id"])
}

fn all(d: Dialect, t: &TableStructure) -> Vec<String> {
    Statement::ALL.iter().map(|s| template(d, *s, "shop", "users", t).unwrap()).collect()
}

/// Each statement on PostgreSQL, whole: the numbered and the computed column are read but never
/// written, and the row is found by the primary key.
#[test]
fn the_statements_of_a_table() {
    assert_eq!(
        all(Dialect::Postgres, &users()),
        [
            "SELECT id,\n       name,\n       paid,\n       total\nFROM shop.users;\n",
            "INSERT INTO shop.users\n       (name,\n        paid)\nVALUES (<text>,\n        <numeric(10,2)>);\n",
            "UPDATE shop.users\nSET name = <text>,\n    paid = <numeric(10,2)>\nWHERE id = <integer>;\n",
            "DELETE FROM shop.users WHERE id = <integer>;\n",
        ]
    );
}

/// Names are written as each engine reads them back: its quotes, and a column's always where a bare
/// name may be read as a call.
#[test]
fn names_are_written_as_each_engine_reads_them() {
    let cases = [
        (Dialect::Postgres, "shop.\"Order Items\"", "id, \"Mixed\", \"order\""),
        (my(), "shop.`Order Items`", "`id`, `Mixed`, `order`"),
        (maria(), "shop.`Order Items`", "`id`, `Mixed`, `order`"),
        (Dialect::Sqlite, "\"shop\".\"Order Items\"", "\"id\", \"Mixed\", \"order\""),
        (Dialect::Mssql, "[shop].[Order Items]", "[id], [Mixed], [order]"),
    ];
    let t = table(vec![plain("id", "int"), plain("Mixed", "int"), plain("order", "int")], &[]);
    for (d, name, columns) in cases {
        assert_eq!(qualified_name(d, "shop", "Order Items"), name, "{d:?}");
        assert_eq!(column_list(d, &t).as_deref(), Ok(columns), "{d:?}");
        let select = template(d, Statement::Select, "shop", "Order Items", &t).unwrap();
        assert!(select.contains(&format!("FROM {name};")), "{d:?}: {select}");
    }
}

/// An `UPDATE` and a `DELETE` always have a `WHERE` with something to fill in: every column of the
/// key, else a condition.
#[test]
fn a_write_always_has_a_where_to_fill_in() {
    let two = table(vec![plain("a", "int"), plain("b", "int"), plain("c", "text")], &["b", "a"]);
    let none = table(vec![plain("a", "int")], &[]);
    // A key with a column the server does not list to this user is not taken for a shorter key.
    let hidden = table(vec![plain("a", "int"), plain("c", "text")], &["a", "secret"]);
    for d in dialects() {
        for (s, and) in [(Statement::Update, "\n  AND "), (Statement::Delete, " AND ")] {
            let sql = |t| template(d, s, "shop", "t", t).unwrap();
            let (a, b) = (column(d, "a"), column(d, "b"));
            assert!(sql(&two).ends_with(&format!("WHERE {b} = <int>{and}{a} = <int>;\n")), "{d:?} {}", sql(&two));
            assert!(sql(&none).ends_with("WHERE <condition>;\n"), "{d:?} {}", sql(&none));
            assert!(sql(&hidden).ends_with("WHERE <condition>;\n"), "{d:?} {}", sql(&hidden));
        }
    }
}

/// A `DELETE` is one line, and one too long breaks before each `AND`: its first line always has the
/// `WHERE`, as that line run alone would else delete every row.
#[test]
fn a_deletes_first_line_has_its_where() {
    let short = table(vec![plain("a", "int"), plain("b", "int")], &["a", "b"]);
    let long = ["a_rather_long_column_name", "another_rather_long_name", "a_third_long_name"];
    let wide = table(long.map(|c| plain(c, "integer")).to_vec(), &long);
    for d in dialects() {
        let sql = template(d, Statement::Delete, "shop", "t", &short).unwrap();
        assert_eq!(sql.lines().count(), 1, "{d:?}: {sql}");
        let sql = template(d, Statement::Delete, "shop", "t", &wide).unwrap();
        let lines: Vec<&str> = sql.lines().collect();
        assert_eq!(lines.len(), 3, "{d:?}: {sql}");
        assert!(lines[0].contains(" WHERE ") && lines[0].ends_with("= <integer>"), "{d:?}: {sql}");
        assert!(lines[1..].iter().all(|l| l.starts_with("  AND ")), "{d:?}: {sql}");
    }
}

/// The front of a filled-in `UPDATE` or `DELETE` selected and run without its `WHERE` is known for
/// what it is on every engine: a write of every row, which asks before it runs.
#[test]
fn the_front_of_a_write_alone_asks_before_it_runs() {
    use crate::sql::risk::mysql::Judged;
    use crate::sql::risk::{Danger, NoWhere};
    let t = table(vec![plain("id", "int"), plain("v", "int")], &["id"]);
    for d in dialects() {
        for (s, danger) in [(Statement::Update, Danger::UpdateAll), (Statement::Delete, Danger::DeleteAll)] {
            let filled = template(d, s, "shop", "t", &t).unwrap().replace("<int>", "1");
            let mut c = d.engine().spec().risk.new_classifier(d, Judged::Own);
            let whole = c.classify(&filled);
            assert!(whole.no_where.is_none() && whole.danger.is_none(), "{d:?}: {filled}: {whole:?}");
            let front = filled[..filled.find("WHERE").unwrap()].trim_end();
            let risk = c.classify(front);
            assert_eq!(risk.no_where, Some(NoWhere::Missing), "{d:?}: {front}");
            assert_eq!(risk.danger, Some(danger), "{d:?}: {front}: {risk:?}");
        }
    }
}

/// What the server fills in itself is never given a value: with no other column there is no
/// `INSERT` (one with `DEFAULT VALUES` would run as it is), and no `UPDATE` where none may be set.
#[test]
fn columns_the_server_fills_in_are_left_out() {
    let serial = StructureColumn { default: Some("nextval('s'::regclass)".into()), ..plain("id", "integer") };
    let fills = [
        col("c", "int", ColumnFill::Stored("1".into())),
        col("c", "int", ColumnFill::Virtual("1".into())),
        col("c", "int", ColumnFill::IdentityAlways),
        col("c", "int", ColumnFill::IdentityByDefault),
        col("c", "int", ColumnFill::AutoIncrement),
        col("c", "timestamp", ColumnFill::ServerSet),
        StructureColumn { name: "c".into(), ..serial },
    ];
    for c in fills {
        let of = |s, t: &TableStructure| template(Dialect::Postgres, s, "s", "t", t);
        let what = format!("{:?}", c.fill);
        let alone = table(vec![c.clone()], &[]);
        assert_eq!(of(Statement::Insert, &alone), Err(NoTemplate::NothingToWrite), "{what}");
        let with = of(Statement::Insert, &table(vec![c, plain("v", "text")], &[])).unwrap();
        assert_eq!(with, "INSERT INTO s.t\n       (v)\nVALUES (<text>);\n", "{what}");
    }
    let computed = table(vec![col("c", "int", ColumnFill::Stored("1".into()))], &[]);
    assert_eq!(template(my(), Statement::Update, "s", "t", &computed), Err(NoTemplate::NothingToWrite));
    // A column with another default is written: its place says a value may be given.
    let c = StructureColumn { default: Some("now()".into()), ..plain("at", "date") };
    assert!(template(my(), Statement::Insert, "s", "t", &table(vec![c], &[])).unwrap().contains("VALUES (<date>)"));
    // A table of its key only sets the key.
    let key = table(vec![plain("a", "int")], &["a"]);
    let update = template(Dialect::Postgres, Statement::Update, "s", "t", &key).unwrap();
    assert_eq!(update, "UPDATE s.t\nSET a = <int>\nWHERE a = <int>;\n");
}

/// A view gets a `SELECT` only, and a table without a column listed gets nothing.
#[test]
fn a_view_is_only_read() {
    for kind in [RelationKind::View, RelationKind::MaterializedView] {
        let v = TableStructure { kind, ..users() };
        assert!(template(my(), Statement::Select, "s", "v", &v).is_ok());
        for s in [Statement::Insert, Statement::Update, Statement::Delete] {
            assert_eq!(template(my(), s, "s", "v", &v), Err(NoTemplate::View), "{kind:?}");
        }
    }
    let empty = table(Vec::new(), &[]);
    assert_eq!(column_list(my(), &empty), Err(NoTemplate::NoColumns));
    for s in Statement::ALL {
        assert_eq!(template(my(), s, "s", "t", &empty), Err(NoTemplate::NoColumns));
    }
}

/// Whatever the names of the table, its columns and its types hold, a template is one statement,
/// and each place in it is `<`, plain characters and `>`: nothing in a place ends the statement
/// or opens a string or a comment.
#[test]
fn no_name_breaks_a_template() {
    use crate::sql::split::split_in;
    let odd =
        ["a;b", "x; DELETE FROM t; --", "it's", "q\"q", "b`b", "c]c", "-- c", "/* c", "a\nb", "> 0 OR 1 = 1", "é"];
    for d in dialects() {
        for n in odd {
            let t = table(vec![plain("id", n), plain(n, n), plain("v", "enum('a;b','c')")], &["id"]);
            for s in Statement::ALL {
                let sql = template(d, s, n, n, &t).unwrap();
                assert_eq!(split_in(&sql, d).len(), 1, "{d:?} {n:?}: {sql}");
                if s != Statement::Select {
                    assert!(sql.contains("<value>"), "{d:?} {n:?}: {sql}");
                }
            }
        }
    }
    let kept = ["integer", "character varying(255)", "numeric(10,2)", "timestamp with time zone", "sys.geography"];
    assert!(kept.iter().all(|t| place(t) == format!("<{t}>")));
    let not = ["", "integer[]", "\"My Type\"", "enum('a')", "(x)", "1a", "a-b", "a/b", "int unsigned;", "<int>"];
    assert!(not.iter().all(|t| place(t) == "<value>"), "{:?}", not.map(place));
}
