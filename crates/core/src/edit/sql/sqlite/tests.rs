use super::*;
use crate::driver::structure::{ColumnFill, StructureColumn};
use crate::driver::{Cell, ValueKind};
use crate::edit::{Choice, Duplicates, EditBatch, EditTarget, Facts, Identity, PlanError, count_statements, plan};
use std::collections::{BTreeMap, BTreeSet};

fn scol(name: &str, ty: &str) -> StructureColumn {
    StructureColumn {
        name: name.into(),
        type_name: ty.into(),
        not_null: false,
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
    }
}

/// The kind a declared type gives (the driver's affinity rules, `values::kind_of`).
fn kind_of(ty: &str) -> ValueKind {
    let t = ty.to_ascii_uppercase();
    if t.is_empty() {
        ValueKind::Other
    } else if t.contains("INT") {
        ValueKind::Integer
    } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
        ValueKind::Text
    } else if t.contains("BLOB") {
        ValueKind::Bytes
    } else if t.contains("REAL") || t.contains("FLOA") || t.contains("DOUB") {
        ValueKind::Float
    } else {
        ValueKind::Other
    }
}

fn tcol(c: StructureColumn) -> Option<TableColumn> {
    let kind = kind_of(&c.type_name);
    let exact = Sqlite.exactness(&ColumnInfo { kind, result_type: "", column: &c });
    Some(TableColumn { column: c, kind, exact, repeated: false })
}

/// `main.items` as (id INTEGER PRIMARY KEY, name TEXT, raw BLOB, price NUMERIC with a default,
/// score REAL, any declared without a type).
fn target(identity: Identity) -> EditTarget {
    EditTarget {
        table: TableRef { schema: "main".into(), name: "items".into() },
        columns: vec![
            tcol(StructureColumn { fill: ColumnFill::AutoIncrement, ..scol("id", "INTEGER") }),
            tcol(scol("name", "TEXT")),
            tcol(scol("raw", "BLOB")),
            tcol(StructureColumn { default: Some("0.5".into()), ..scol("price", "NUMERIC(10,2)") }),
            tcol(scol("score", "REAL")),
            tcol(scol("any", "")),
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
    vec![
        Some(r.to_string()),
        Some("it's A".into()),
        Some("0x0AFF".into()),
        Some("2.5".into()),
        Some("1.5".into()),
        Some("5".into()),
    ]
}

/// [`orig`] with nothing in the columns that do not compare exactly: a row found by its values is changed only then.
fn known(r: usize) -> Vec<Cell> {
    let mut o = orig(r);
    (o[2], o[4], o[5]) = (None, None, None);
    o
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn facts<'a>(
    b: &EditBatch,
    whole: &'a dyn Fn(usize, usize) -> bool,
    matches: &'a BTreeMap<usize, u64>,
    choices: &'a BTreeMap<usize, Choice>,
    invalid: &'a BTreeSet<(crate::edit::Origin, usize)>,
) -> Facts<'a> {
    let invalid_for = b.revision();
    Facts { class: &|_, _, _| None, whole, matches, choices, invalid, text_in: None, invalid_for, zone: None }
}

fn run(
    t: &EditTarget,
    b: &EditBatch,
    matches: &[(usize, u64)],
    choices: &[(usize, Choice)],
) -> Result<Vec<String>, PlanError> {
    let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
    let choices: BTreeMap<usize, Choice> = choices.iter().copied().collect();
    let whole = |_: usize, _: usize| true;
    let invalid = BTreeSet::new();
    let f = facts(b, &whole, &matches, &choices, &invalid);
    plan(t, b, &Sqlite, &f).map(|p| p.steps.into_iter().map(|s| s.sql.to_string()).collect())
}

/// Every statement the writer gives for a change of each kind on `main.items`, one per line,
/// with the exactness of each declared type and what the writer offers.
fn writer_statements() -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let key = target(Identity::Key { primary: true, columns: vec![0] });
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("it's \\ x"), orig);
    b.set(&[(1, 3)], &text("2.50"), orig);
    b.set(&[(2, 2)], &text("0x00FF"), orig);
    b.set(&[(2, 5)], &text("7"), orig);
    b.set(&[(3, 1)], &Value::Null, orig);
    b.set(&[(3, 3)], &Value::Default, orig);
    b.delete(&[4], orig);
    b.add(4, None, vec![Value::Default; 6]);
    b.add(4, None, vec![text("7"), text("q"), text("0x00"), text("1"), Value::Null, Value::Default]);
    for s in run(&key, &b, &[], &[]).unwrap() {
        let _ = writeln!(out, "key: {s}");
    }
    let mut values = target(Identity::Values { columns: vec![0, 1, 3], duplicates: Duplicates::Choose });
    values.choice_on(crate::engine::Fact::Known(()), Sqlite.edit_format());
    let mut b = EditBatch::new();
    b.delete(&[2], known);
    b.set(&[(3, 1)], &text("z"), known);
    for s in run(&values, &b, &[(2, 1), (3, 2)], &[(3, Choice::All)]).unwrap() {
        let _ = writeln!(out, "values: {s}");
    }
    for ty in ["INTEGER", "int", "TEXT", "varchar(20)", "BLOB", "NUMERIC", "DATE", "REAL", "double", "", "ANY", "any"] {
        let column = scol("c", ty);
        let e = Sqlite.exactness(&ColumnInfo { kind: kind_of(ty), result_type: "", column: &column });
        let _ = writeln!(out, "exactness {ty:?}: {e:?}");
    }
    let _ = writeln!(out, "offers {:?}, tails {:?}, language {:?}", Sqlite.offers(), Sqlite.tails(), Sqlite.language());
    out
}

/// The SQLite writer's statements, as recorded (`golden/writer_sqlite.txt`; `DATARIG_BLESS=1`
/// records them anew).
#[test]
fn edit_sql_sqlite_statements() {
    let got = writer_statements();
    if std::env::var_os("DATARIG_BLESS").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/edit/sql/sqlite/golden/writer_sqlite.txt");
        std::fs::write(path, &got).unwrap();
    }
    let want = include_str!("golden/writer_sqlite.txt");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
    assert_eq!(crate::edit::format(crate::driver::EditFormat::Sqlite).language(), Sqlite.language());
}

/// One of several rows the same in every column has no statement on SQLite: a choice of one is
/// refused before anything runs, the choice of all is written.
#[test]
fn one_of_several_identical_rows_is_not_written() {
    let mut t = target(Identity::Values { columns: vec![0, 1, 3], duplicates: Duplicates::Choose });
    t.choice_on(crate::engine::Fact::Known(()), Sqlite.edit_format());
    let mut b = EditBatch::new();
    b.set(&[(3, 1)], &text("z"), known);
    assert_eq!(run(&t, &b, &[(3, 2)], &[(3, Choice::One)]), Err(PlanError::NoOneOfK { row: 3 }));
    let all = run(&t, &b, &[(3, 2)], &[(3, Choice::All)]).unwrap();
    assert_eq!(all[1], r#"SELECT * FROM "main"."items" WHERE 0"#, "the table's columns, before the write");
    assert!(all[2].starts_with(r#"UPDATE "main"."items" SET "name" = 'z' WHERE "#), "{all:?}");
}

/// A row found by its values is counted first, with a plain read on the allowlist of a count.
#[test]
fn the_counts_of_rows_found_by_values_are_plain_reads() {
    let t = target(Identity::Values { columns: vec![0, 1, 3], duplicates: Duplicates::Choose });
    let mut b = EditBatch::new();
    b.set(&[(0, 4)], &text("1"), orig);
    let whole = |_: usize, _: usize| true;
    let counts = count_statements(&t, &b, &Sqlite, &whole, &|_, _, _| None).unwrap();
    assert_eq!(
        counts,
        [(
            0,
            r#"SELECT count(*) FROM "main"."items" WHERE "id" = 0 AND "name" = 'it''s A' AND "name" = 'it''s A' COLLATE BINARY AND "price" = '2.5' AND "price" = '2.5' COLLATE BINARY"#
                .to_string()
        )]
    );
    let classifier = crate::sql::risk::Classifier::new(Sqlite.language());
    assert!(classifier.repeatable(&counts[0].1).is_ok());
}

/// A value that is not read whole (a text shown as bytes are, `export`'s copy rules) never
/// finds a row: refused as the key, left out as a check of an update's other columns.
#[test]
fn a_value_not_read_whole_never_finds_a_row() {
    let key = target(Identity::Key { primary: true, columns: vec![1] });
    let mut b = EditBatch::new();
    b.set(&[(0, 3)], &text("1"), orig);
    let none = BTreeMap::new();
    let no = BTreeMap::new();
    let invalid = BTreeSet::new();
    let name_not_whole = |_: usize, c: usize| c != 1;
    let f = facts(&b, &name_not_whole, &none, &no, &invalid);
    assert_eq!(plan(&key, &b, &Sqlite, &f), Err(PlanError::NotWhole { row: 0, column: 1 }));
}

/// A default given in place of a value is what the library gives a row without the column (measured): a name
/// alone is its own text there, and a comment may end the expression.
#[test]
fn a_default_is_written_as_the_library_reads_it() {
    for (e, sql) in [
        ("5", "(5)"),
        ("'it''s'", "('it''s')"),
        ("bare", "'bare'"),
        ("random", "'random'"),
        ("[a b]", "'a b'"),
        ("`b``t`", "'b`t'"),
        ("\"d\"\"q\"", "'d\"q'"),
        ("TRUE", "(TRUE)"),
        ("null", "(null)"),
        ("current_timestamp", "(current_timestamp)"),
        ("x'41'", "(x'41')"),
        ("-5", "(-5)"),
        ("random()*0+4", "(random()*0+4)"),
        ("5 -- c", "(5 -- c\n)"),
        ("5 /* c */", "(5 /* c */)"),
    ] {
        assert_eq!(default(e), sql, "{e}");
    }
}

/// Of which values a part is left out is said just where the pieces do not cover them.
#[test]
fn a_value_compared_in_part_says_so() {
    let covered = |len, most| pieces(len, most).map(|(_, n)| n).sum::<usize>() >= len;
    for n in [PIECE / 4, PIECE / 2] {
        assert!(covered(MOST * n, n) && !covered(MOST * n + 1, n), "{n}");
    }
    let blob = |bytes: usize, end: &str| format!("0x{}{end}", "61".repeat(bytes - end.len() / 2));
    let (chars, bytes) = (MOST * (PIECE / 4), MOST * (PIECE / 2));
    for (v, class, part) in [
        ("1".into(), StorageClass::Integer, false),
        ("1.5".into(), StorageClass::Real, false),
        ("a\0b".into(), StorageClass::Text, false),
        ("a".repeat(chars), StorageClass::Text, false),
        ("\u{AC00}".repeat(chars), StorageClass::Text, false),
        ("a".repeat(chars + 1), StorageClass::Text, true),
        (format!("{}\0", "a".repeat(PIECE)), StorageClass::Text, true),
        (blob(bytes, ""), StorageClass::Blob, false),
        (blob(bytes + 1, ""), StorageClass::Blob, true),
        (blob(bytes, "FF"), StorageClass::TextNotUtf8, false),
        (blob(bytes + 1, "FF"), StorageClass::TextNotUtf8, true),
        (blob(9, "EDA080"), StorageClass::TextNotUtf8, false),
        (blob(PIECE, "EDA080"), StorageClass::TextNotUtf8, true),
    ] {
        assert_eq!(Sqlite.in_part(&v, class), part, "{class:?} {} {}", v.len(), &v[..1]);
    }
}
