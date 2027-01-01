use super::*;
use crate::driver::structure::{Collation, ColumnFill, StructureColumn};
use crate::driver::{Cell, ValueKind};
use crate::edit::{Choice, Duplicates, EditBatch, EditTarget, Facts, Identity, plan};
use crate::sql::risk::mysql::Judge;
use std::collections::{BTreeMap, BTreeSet};

const MY: MySql = MySql(MySqlEdit { nowait: true });

fn scol(name: &str, ty: &str, collation: Option<&str>) -> StructureColumn {
    StructureColumn {
        name: name.into(),
        type_name: ty.into(),
        not_null: false,
        default: None,
        fill: ColumnFill::Default,
        enum_labels: Vec::new(),
        collation: collation.map(|n| Collation {
            name: n.into(),
            charset: Some("utf8mb4".into()),
            deterministic: false,
        }),
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    }
}

#[test]
fn exact_types_are_an_allowlist() {
    let exactness = |ty: &str| {
        let column = scol("c", ty, Some("utf8mb4_0900_ai_ci"));
        MY.exactness(&ColumnInfo { kind: ValueKind::Other, result_type: "", column: &column })
    };
    for ty in [
        "int",
        "bigint unsigned",
        "tinyint(1)",
        "decimal(10,2)",
        "bit(3)",
        "year",
        "date",
        "datetime(3)",
        "timestamp(6)",
        "time",
        "varchar(20)",
        "char(3)",
        "longtext",
        "enum('a','b')",
        "set('p','q')",
        "binary(16)",
        "varbinary(8)",
        "blob",
    ] {
        assert_eq!(exactness(ty), Exactness::Exact, "{ty}");
    }
    for (ty, why) in [
        ("float", Inexact::Approximate),
        ("double", Inexact::Approximate),
        ("json", Inexact::Document),
        ("point", Inexact::Geometry),
        ("geometry", Inexact::Geometry),
        ("vector(3)", Inexact::Unknown),
    ] {
        assert_eq!(exactness(ty), Exactness::Inexact(why), "{ty}");
    }
}

#[test]
fn text_is_exact_only_in_a_character_set_that_converts_one_to_one() {
    let exactness = |charset: Option<&str>| {
        let mut column = scol("c", "varchar(10)", Some("x"));
        column.collation =
            charset.map(|cs| Collation { name: format!("{cs}_bin"), charset: Some(cs.into()), deterministic: true });
        MY.exactness(&ColumnInfo { kind: ValueKind::Text, result_type: "", column: &column })
    };
    for cs in ["utf8mb4", "utf8mb3", "latin1", "ascii", "UTF16"] {
        assert_eq!(exactness(Some(cs)), Exactness::Exact, "{cs}");
    }
    for cs in [Some("sjis"), Some("cp932"), Some("ujis"), Some("gbk"), None] {
        assert_eq!(exactness(cs), Exactness::Inexact(Inexact::Unknown), "{cs:?}");
    }
}

fn tcol(c: StructureColumn, kind: ValueKind) -> Option<TableColumn> {
    let exact = MY.exactness(&ColumnInfo { kind, result_type: "", column: &c });
    Some(TableColumn { column: c, kind, exact, repeated: false })
}

/// `shop.items` as (id int, name varchar ci, st enum, raw varbinary, price decimal, w float).
fn target(identity: Identity) -> EditTarget {
    EditTarget {
        table: TableRef { schema: "shop".into(), name: "items".into() },
        columns: vec![
            tcol(scol("id", "int", None), ValueKind::Integer),
            tcol(scol("name", "varchar(20)", Some("utf8mb4_0900_ai_ci")), ValueKind::Text),
            tcol(scol("st", "enum('new','old')", Some("utf8mb4_0900_ai_ci")), ValueKind::Other),
            tcol(scol("raw", "varbinary(8)", None), ValueKind::Bytes),
            tcol(scol("price", "decimal(10,2)", None), ValueKind::Decimal),
            tcol(scol("w", "float", None), ValueKind::Float),
        ],
        identity,
        all_columns_shown: true,
        unshown_required: Vec::new(),
        rules: Vec::new(),
        alone: false,
        withheld: None,
        choice_format: None,
    }
}

fn orig(r: usize) -> Vec<Cell> {
    vec![Some(r.to_string()), Some("Ab".into()), Some("new".into()), Some("0x0aff".into()), None, Some("1.5".into())]
}

/// [`orig`] with nothing in the columns that do not compare exactly: a row found by its values is changed only then.
fn known(r: usize) -> Vec<Cell> {
    let mut o = orig(r);
    o[5] = None;
    o
}

fn run(f: &MySql, t: &EditTarget, b: &EditBatch, matches: &[(usize, u64)], choices: &[(usize, Choice)]) -> Vec<String> {
    let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
    let choices: BTreeMap<usize, Choice> = choices.iter().copied().collect();
    let whole = |_: usize, _: usize| true;
    let p = plan(
        t,
        b,
        f,
        &Facts {
            class: &|_, _, _| None,
            whole: &whole,
            matches: &matches,
            choices: &choices,
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        },
    );
    p.unwrap_or_else(|e| panic!("{e:?}")).steps.into_iter().map(|s| s.sql.to_string()).collect()
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

/// The condition of row `r` found by its values (every column but the float).
fn values(r: usize) -> String {
    format!(
        "`id` <=> {r} AND `name` = _utf8mb4 X'4162' AND CONVERT(`name` USING utf8mb4) COLLATE utf8mb4_0900_bin \
         <=> _utf8mb4 X'4162' AND `st` = _utf8mb4 X'6E6577' AND CONVERT(`st` USING utf8mb4) COLLATE utf8mb4_0900_bin <=> _utf8mb4 X'6E6577' AND `raw` <=> X'0AFF' \
         AND `price` <=> NULL"
    )
}

#[test]
fn text_compares_byte_for_byte_and_every_compare_is_null_safe() {
    let t = target(Identity::Key { primary: true, columns: vec![0] });
    let mut b = EditBatch::new();
    b.set(&[(4, 1)], &text("it's \\ x"), orig);
    b.set(&[(4, 4)], &text("2.50"), orig);
    let w = "`id` <=> 4 AND `name` = _utf8mb4 X'4162' AND CONVERT(`name` USING utf8mb4) COLLATE utf8mb4_0900_bin <=> _utf8mb4 X'4162' AND `price` <=> NULL";
    assert_eq!(
        run(&MY, &t, &b, &[], &[]),
        [
            format!("SELECT 1 FROM `shop`.`items` WHERE {w} FOR UPDATE NOWAIT"),
            format!("UPDATE `shop`.`items` SET `name` = _utf8mb4 X'69742773205C2078', `price` = 2.50 WHERE {w}"),
        ]
    );
}

#[test]
fn without_nowait_the_check_waits_as_the_session_allows() {
    let t = target(Identity::Key { primary: true, columns: vec![0] });
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), orig);
    let f = MySql(MySqlEdit { nowait: false });
    assert!(run(&f, &t, &b, &[], &[])[0].ends_with(" FOR UPDATE"));
}

#[test]
fn a_delete_inserts_and_one_of_several_rows() {
    let mut t = target(Identity::Values { columns: vec![0, 1, 2, 3, 4], duplicates: Duplicates::Choose });
    t.choice_on(crate::engine::Fact::Known(()), crate::driver::EditFormat::MySql(MySqlEdit { nowait: true }));
    let mut b = EditBatch::new();
    b.delete(&[2], known);
    b.set(&[(3, 1)], &text("z"), known);
    b.add(3, None, vec![Value::Default; 6]);
    b.add(3, None, vec![text("7"), text("q"), text("old"), text("0x00"), Value::Null, Value::Default]);
    let steps = run(&MY, &t, &b, &[(2, 3), (3, 2)], &[(2, Choice::One), (3, Choice::All)]);
    // The table's columns, read after the checks and before any write.
    assert_eq!(steps[2], "SHOW COLUMNS FROM `shop`.`items`");
    assert_eq!(
        steps[3..],
        [
            format!("DELETE FROM `shop`.`items` WHERE {} LIMIT 1", values(2)),
            format!("UPDATE `shop`.`items` SET `name` = 'z' WHERE {}", values(3)),
            "INSERT INTO `shop`.`items` () VALUES ()".to_string(),
            "INSERT INTO `shop`.`items` (`id`, `name`, `st`, `raw`, `price`) VALUES (7, 'q', 'old', X'00', NULL)"
                .to_string(),
        ]
    );
    // The check reads what does not compare exactly.
    assert!(steps[0].starts_with("SELECT `w` FROM "), "{}", steps[0]);
    assert!(steps[0].ends_with(&format!("WHERE {} FOR UPDATE NOWAIT", values(2))));
}

#[test]
fn the_format_is_chosen_by_the_drivers_word() {
    use crate::driver::EditFormat;
    let t = TableRef { schema: "s".into(), name: "t".into() };
    assert_eq!(crate::edit::format(EditFormat::Postgres).table(&t), "\"s\".\"t\"");
    assert_eq!(crate::edit::format(EditFormat::MySql(MySqlEdit { nowait: true })).table(&t), "`s`.`t`");
}

#[test]
fn the_counts_of_rows_found_by_values_are_on_the_allowlist_of_a_count() {
    let t = target(Identity::Values { columns: vec![0, 1, 2, 3, 4], duplicates: Duplicates::Refuse });
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), orig);
    b.delete(&[2], orig);
    let whole = |_: usize, _: usize| true;
    let counts = crate::edit::count_statements(&t, &b, &MY, &whole, &|_, _, _| None).unwrap();
    assert_eq!(counts.len(), 2);
    for (_, sql) in counts {
        assert_eq!(crate::sql::risk::mysql::repeatable(&sql, Judge::mysql(MySqlMode::default())), Ok(()), "{sql}");
    }
}

/// A table named `nextval` (a sequence's next value on MariaDB only after a name in an
/// expression) is edited as any other: its check, count and update are planned.
#[test]
fn a_table_named_nextval_is_edited_as_any_other() {
    let mut t = target(Identity::Key { primary: true, columns: vec![0] });
    t.table = crate::edit::TableRef { schema: "shop".into(), name: "nextval".into() };
    let mut b = EditBatch::new();
    b.set(&[(4, 1)], &text("x"), known);
    let steps = run(&MY, &t, &b, &[], &[]);
    assert!(steps[0].starts_with("SELECT 1 FROM `shop`.`nextval` WHERE "), "{steps:?}");
    assert!(steps[1].starts_with("UPDATE `shop`.`nextval` SET "), "{steps:?}");
    let mut t = target(Identity::Values { columns: vec![0, 1, 2, 3, 4], duplicates: Duplicates::Refuse });
    t.table = crate::edit::TableRef { schema: "shop".into(), name: "nextval".into() };
    let steps = run(&MY, &t, &b, &[(4, 1)], &[]);
    assert!(steps.iter().any(|s| s.starts_with("UPDATE `shop`.`nextval` SET ")), "{steps:?}");
}

/// Every statement writer `f` gives for a change of each kind on `shop.items`: by its primary
/// key (a text, a number, bytes, an enum, a NULL; a delete; an insert of defaults and of
/// values) and by its values (one of several rows and all of them), one statement per line,
/// with the exactness of each column type the writer is asked about.
fn writer_statements(f: &dyn EditSql) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let plan_of = |t: &EditTarget, b: &EditBatch, matches: &[(usize, u64)], choices: &[(usize, Choice)]| {
        let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
        let choices: BTreeMap<usize, Choice> = choices.iter().copied().collect();
        let whole = |_: usize, _: usize| true;
        let facts = Facts {
            class: &|_, _, _| None,
            whole: &whole,
            matches: &matches,
            choices: &choices,
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        plan(t, b, f, &facts).unwrap_or_else(|e| panic!("{e:?}")).steps.into_iter().map(|s| s.sql).collect::<Vec<_>>()
    };
    let key = target(Identity::Key { primary: true, columns: vec![0] });
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("it's \\ x"), orig);
    b.set(&[(1, 4)], &text("2.50"), orig);
    b.set(&[(2, 3)], &text("0x00ff"), orig);
    b.set(&[(2, 2)], &text("old"), orig);
    b.set(&[(3, 1)], &Value::Null, orig);
    b.delete(&[4], orig);
    b.add(4, None, vec![Value::Default; 6]);
    b.add(4, None, vec![text("7"), text("q"), text("old"), text("0x00"), Value::Null, Value::Default]);
    for s in plan_of(&key, &b, &[], &[]) {
        let _ = writeln!(out, "key: {s}");
    }
    let mut values = target(Identity::Values { columns: vec![0, 1, 2, 3, 4], duplicates: Duplicates::Choose });
    values.choice_on(crate::engine::Fact::Known(()), f.edit_format());
    let mut b = EditBatch::new();
    b.delete(&[2], known);
    b.set(&[(3, 1)], &text("z"), known);
    for s in plan_of(&values, &b, &[(2, 3), (3, 2)], &[(2, Choice::One), (3, Choice::All)]) {
        let _ = writeln!(out, "values: {s}");
    }
    for ty in ["int", "varchar(20)", "longtext", "enum('a','b')", "blob", "float", "json", "point", "vector(3)"] {
        let column = scol("c", ty, Some("utf8mb4_general_ci"));
        let e = f.exactness(&ColumnInfo { kind: ValueKind::Other, result_type: "", column: &column });
        let _ = writeln!(out, "exactness {ty}: {e:?}");
    }
    let _ = writeln!(out, "offers {:?}, tails {:?}, language {:?}", f.offers(), f.tails(), f.language());
    out
}

/// The lines of `got` are those of `want`, one by one.
fn same_lines(got: &str, want: &str) {
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
}

/// The MySQL writer's statements, with and without `NOWAIT`, as recorded
/// (`golden/writer_mysql.txt`).
#[test]
fn edit_sql_mysql_is_byte_identical() {
    let got = format!("{}{}", writer_statements(&MY), writer_statements(&MySql(MySqlEdit { nowait: false })));
    same_lines(&got, include_str!("golden/writer_mysql.txt"));
}

/// MariaDB's writer writes what MySQL's does with `NOWAIT`, in MariaDB's dialect, comparing
/// text under `utf8mb4_nopad_bin`; its statements as recorded (`golden/writer_mariadb.txt`).
#[test]
fn mariadb_writer_statements() {
    use crate::edit::sql::MariaDb;
    let got = writer_statements(&MariaDb);
    let mysql = writer_statements(&MY)
        .replace("utf8mb4_0900_bin", "utf8mb4_nopad_bin")
        .replace("language Sql(MySql(", "language Sql(MariaDb(");
    same_lines(&got, &mysql);
    same_lines(&got, include_str!("golden/writer_mariadb.txt"));
    assert_eq!(MariaDb.edit_format(), crate::driver::EditFormat::MariaDb);
    assert_eq!(crate::edit::format(crate::driver::EditFormat::MariaDb).language(), MariaDb.language());
}

/// A MariaDB JSON column is a `LONGTEXT` (its `json_valid` check aside): its text is compared
/// byte for byte like any other text, under the binary collation that does not pad.
#[test]
fn a_mariadb_json_column_is_compared_as_its_text() {
    use crate::edit::sql::MariaDb;
    let column = scol("doc", "longtext", Some("utf8mb4_bin"));
    let exact = MariaDb.exactness(&ColumnInfo { kind: ValueKind::Text, result_type: "", column: &column });
    assert_eq!(exact, Exactness::Exact);
    let c = TableColumn { column, kind: ValueKind::Text, exact, repeated: false };
    assert_eq!(
        MariaDb.eq_exact(&c, Some("{\"a\": 1}")),
        "`doc` = _utf8mb4 X'7B2261223A20317D' AND CONVERT(`doc` USING utf8mb4) COLLATE utf8mb4_nopad_bin <=> \
         _utf8mb4 X'7B2261223A20317D'"
    );
    assert_eq!(MariaDb.eq_exact(&c, None), "`doc` <=> NULL");
}

/// Several deletes as one: the keys are read by the conditions that the single ones have, and the rows are found by
/// them. Not where a row is found in another way, nor where a write may do more than it says.
#[test]
fn several_deletes_are_one_statement_by_the_primary_key() {
    let steps = |t: &EditTarget, matches: &[(usize, u64)]| {
        let mut b = EditBatch::new();
        b.delete(&[1, 2], known);
        let (matches, choices, whole) = (matches.iter().copied().collect(), BTreeMap::new(), |_: usize, _: usize| true);
        let facts = Facts {
            class: &|_, _, _| None,
            whole: &whole,
            matches: &matches,
            choices: &choices,
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        plan(t, &b, &MY, &facts).expect("a plan").steps.split_off(2)
    };
    let t = target(Identity::Key { primary: true, columns: vec![1, 0] });
    let deletes = steps(&t, &[]);
    let condition = |i: usize| deletes[i].sql.strip_prefix("DELETE FROM `shop`.`items` WHERE ").expect("a delete");
    let read = "SELECT `name`, `id` FROM `shop`.`items` WHERE";
    assert_eq!(
        crate::edit::as_one(&deletes),
        Some(format!(
            "DELETE `shop`.`items` FROM ({read} {} UNION ALL {read} {}) datarig_keys STRAIGHT_JOIN `shop`.`items` \
             FORCE INDEX (PRIMARY) ON `shop`.`items`.`name` = datarig_keys.`name` AND `shop`.`items`.`id` = datarig_keys.`id`",
            condition(0),
            condition(1)
        ))
    );
    assert_eq!(crate::edit::as_one(&steps(&EditTarget { alone: true, ..t }, &[])), None);
    let unique = target(Identity::Key { primary: false, columns: vec![0] });
    assert_eq!(crate::edit::as_one(&steps(&unique, &[])), None);
    let values = target(Identity::Values { columns: vec![0, 1, 2, 3, 4], duplicates: Duplicates::Refuse });
    assert_eq!(crate::edit::as_one(&steps(&values, &[(1, 1), (2, 1)])), None);
}
