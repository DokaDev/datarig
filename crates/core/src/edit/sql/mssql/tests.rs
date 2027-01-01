use super::*;
use crate::driver::structure::{ColumnFill, StructureColumn};
use crate::driver::{Cell, ValueKind};
use crate::edit::{
    ColumnReason, Duplicates, EditBatch, EditTarget, Facts, Identity, PlanError, count_statements, plan,
};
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

/// The kind and the wire's type name a result reads a column of catalogue type `ty` as (the
/// driver's `values::type_of`).
fn read_as(ty: &str) -> (ValueKind, &'static str) {
    match base_of(ty).as_str() {
        "tinyint" => (ValueKind::Integer, "tinyint"),
        "int" | "bigint" | "smallint" => (ValueKind::Integer, "int"),
        "bit" => (ValueKind::Bool, "bit"),
        "decimal" | "numeric" => (ValueKind::Decimal, "decimal"),
        "money" => (ValueKind::Decimal, "money"),
        "float" | "real" => (ValueKind::Float, "float"),
        "date" => (ValueKind::Date, "date"),
        "time" => (ValueKind::Time, "time"),
        "datetime" | "smalldatetime" => (ValueKind::Timestamp, "datetime"),
        "datetime2" => (ValueKind::Timestamp, "datetime2"),
        "datetimeoffset" => (ValueKind::TimestampTz, "datetimeoffset"),
        "uniqueidentifier" => (ValueKind::Other, "uniqueidentifier"),
        "varbinary" | "timestamp" => (ValueKind::Bytes, "varbinary"),
        "binary" => (ValueKind::Bytes, "binary"),
        "image" => (ValueKind::Bytes, "image"),
        "varchar" => (ValueKind::Text, "varchar"),
        "char" => (ValueKind::Text, "char"),
        "nchar" => (ValueKind::Text, "nchar"),
        "nvarchar" | "sysname" => (ValueKind::Text, "nvarchar"),
        "text" => (ValueKind::Text, "text"),
        "ntext" => (ValueKind::Text, "ntext"),
        "xml" => (ValueKind::Text, "xml"),
        "sql_variant" => (ValueKind::Other, "sql_variant"),
        // A CLR type (`geography`, `hierarchyid`, one of the user's): the wire's UDT.
        "geography" | "geometry" | "hierarchyid" | "point" => (ValueKind::Bytes, ""),
        _ => (ValueKind::Text, "nvarchar"),
    }
}

fn tcol(c: StructureColumn) -> Option<TableColumn> {
    let (kind, result_type) = read_as(&c.type_name);
    let exact = Mssql.exactness(&ColumnInfo { kind, result_type, column: &c });
    Some(TableColumn { column: c, kind, exact, repeated: false })
}

/// `dbo.orders` as (id int IDENTITY, name nvarchar(50), code varchar(10), raw varbinary(8),
/// at datetime, total decimal(10,2) with a default, done bit, shape geography, score float).
fn target(identity: Identity) -> EditTarget {
    EditTarget {
        table: TableRef { schema: "dbo".into(), name: "orders".into() },
        columns: vec![
            tcol(StructureColumn { fill: ColumnFill::IdentityAlways, not_null: true, ..scol("id", "int") }),
            tcol(scol("name", "nvarchar(50)")),
            tcol(scol("code", "varchar(10)")),
            tcol(scol("raw", "varbinary(8)")),
            tcol(scol("at", "datetime")),
            tcol(StructureColumn { default: Some("((0))".into()), ..scol("total", "decimal(10,2)") }),
            tcol(scol("done", "bit")),
            tcol(scol("shape", "geography")),
            tcol(scol("score", "float")),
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
        Some("a ".into()),
        Some("0x0AFF".into()),
        Some("2026-01-02 10:00:00.997".into()),
        Some("2.50".into()),
        Some("true".into()),
        Some("0xE6100000".into()),
        Some("1.5".into()),
    ]
}

/// [`orig`] with nothing in the columns that do not compare exactly: a row found by its values is changed only then.
fn known(r: usize) -> Vec<Cell> {
    let mut o = orig(r);
    (o[7], o[8]) = (None, None);
    o
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn facts<'a>(
    b: &EditBatch,
    whole: &'a dyn Fn(usize, usize) -> bool,
    matches: &'a BTreeMap<usize, u64>,
    choices: &'a BTreeMap<usize, crate::edit::Choice>,
    invalid: &'a BTreeSet<(crate::edit::Origin, usize)>,
) -> Facts<'a> {
    let invalid_for = b.revision();
    Facts { class: &|_, _, _| None, whole, matches, choices, invalid, text_in: None, invalid_for, zone: None }
}

fn run(t: &EditTarget, b: &EditBatch, matches: &[(usize, u64)]) -> Result<Vec<String>, PlanError> {
    let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
    let choices = BTreeMap::new();
    let whole = |_: usize, _: usize| true;
    let invalid = BTreeSet::new();
    let f = facts(b, &whole, &matches, &choices, &invalid);
    plan(t, b, &Mssql, &f).map(|p| p.steps.into_iter().map(|s| s.sql.to_string()).collect())
}

/// Every statement the writer gives for a change of each kind on `dbo.orders`, one per line,
/// with the exactness of each catalogue type and what the writer offers.
fn writer_statements() -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let key = target(Identity::Key { primary: true, columns: vec![0] });
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("it's \\ x"), orig);
    b.set(&[(1, 5)], &text("2.75"), orig);
    b.set(&[(2, 3)], &text("0x00FF"), orig);
    b.set(&[(2, 4)], &text("2026-03-04 05:06:07.123"), orig);
    b.set(&[(2, 6)], &text("false"), orig);
    b.set(&[(3, 2)], &Value::Null, orig);
    b.set(&[(3, 5)], &Value::Default, orig);
    b.delete(&[4], orig);
    b.add(4, None, vec![Value::Default; 9]);
    b.add(
        4,
        None,
        vec![
            Value::Default,
            text("q"),
            text("b"),
            text("0x00"),
            text("2026-01-02 00:00:00.000"),
            text("1"),
            text("true"),
            Value::Default,
            text("2.5"),
        ],
    );
    for s in run(&key, &b, &[]).unwrap() {
        let _ = writeln!(out, "key: {s}");
    }
    let values = target(Identity::Values { columns: vec![1, 2, 3, 4, 5, 6], duplicates: Duplicates::Refuse });
    let mut b = EditBatch::new();
    b.delete(&[2], known);
    b.set(&[(3, 1)], &text("z"), known);
    for s in run(&values, &b, &[(2, 1), (3, 1)]).unwrap() {
        let _ = writeln!(out, "values: {s}");
    }
    let whole = |_: usize, _: usize| true;
    for (_, s) in count_statements(&values, &b, &Mssql, &whole, &|_, _, _| None).unwrap() {
        let _ = writeln!(out, "count: {s}");
    }
    let types = [
        "tinyint",
        "int",
        "bigint",
        "bit",
        "decimal(10,2)",
        "money",
        "date",
        "time(7)",
        "datetime",
        "smalldatetime",
        "datetime2(3)",
        "uniqueidentifier",
        "char(10)",
        "varchar(max)",
        "nchar(5)",
        "nvarchar(50)",
        "sysname",
        "binary(4)",
        "varbinary(max)",
        "timestamp",
        "float",
        "real",
        "datetimeoffset(7)",
        "xml",
        "json",
        "vector(3)",
        "text",
        "ntext",
        "image",
        "sql_variant",
        "geography",
        "geometry",
        "hierarchyid",
        "point",
        "Email",
    ];
    for ty in types {
        let column = scol("c", ty);
        let (kind, result_type) = read_as(ty);
        let e = Mssql.exactness(&ColumnInfo { kind, result_type, column: &column });
        let _ = writeln!(out, "exactness {ty:?} read as {result_type:?}: {e:?}");
    }
    let _ = writeln!(
        out,
        "offers {:?}, tails {:?}, language {:?}, refuses triggers {}",
        Mssql.offers(),
        Mssql.tails(),
        Mssql.language(),
        Mssql.refuses_triggers()
    );
    out
}

/// The SQL Server writer's statements, as recorded (`golden/writer_mssql.txt`;
/// `DATARIG_BLESS=1` records them anew).
#[test]
fn edit_sql_mssql_statements() {
    let got = writer_statements();
    if std::env::var_os("DATARIG_BLESS").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/edit/sql/mssql/golden/writer_mssql.txt");
        std::fs::write(path, &got).unwrap();
    }
    let want = include_str!("golden/writer_mssql.txt");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
    assert_eq!(crate::edit::format(crate::driver::EditFormat::Mssql).language(), Mssql.language());
    assert_eq!(crate::edit::format(crate::driver::EditFormat::Mssql).edit_format(), crate::driver::EditFormat::Mssql);
}

/// A date and time is written with a `T` (ISO 8601), which every `DATEFORMAT` reads the same;
/// a date, a time and any other text as they are.
#[test]
fn a_date_and_time_is_written_as_iso_8601() {
    assert_eq!(iso_date_time("2026-01-02 10:00:00"), "2026-01-02T10:00:00");
    assert_eq!(iso_date_time("2026-01-02 10:00:00.1234567+09:00"), "2026-01-02T10:00:00.1234567+09:00");
    assert_eq!(iso_date_time("2026-01-02"), "2026-01-02");
    assert_eq!(iso_date_time("10:00:00"), "10:00:00");
    assert_eq!(iso_date_time("a b"), "a b");
    // Characters of several bytes around the separators: cut at them, never inside a character.
    assert_eq!(iso_date_time("\u{e9}\u{e9}-\u{e9}-\u{e9} \u{fc}"), "\u{e9}\u{e9}-\u{e9}-\u{e9}T\u{fc}");
    let t = target(Identity::Key { primary: true, columns: vec![0] });
    let at = t.columns[4].as_ref().unwrap();
    assert_eq!(Mssql.value(at, &text("2026-01-02 10:00:00.000")), "N'2026-01-02T10:00:00.000'");
}

/// A date alone is written as a typed literal, `CAST(N'2026-01-02' AS date)`, as a copy as SQL
/// writes it: in a value (of a row a clone or a paste adds, or one set) and in the condition
/// that finds a row by its values. A time alone stays text: it has no day and month to read.
#[test]
fn a_date_is_written_as_a_typed_literal() {
    let d = tcol(scol("d", "date")).unwrap();
    assert_eq!(Mssql.value(&d, &text("2026-01-02")), "CAST(N'2026-01-02' AS date)");
    assert_eq!(Mssql.eq_exact(&d, Some("2026-01-13")), "[d] = CAST(N'2026-01-13' AS date)");
    assert_eq!(Mssql.eq_exact(&d, None), "[d] IS NULL");
    let t = tcol(scol("t", "time(7)")).unwrap();
    assert_eq!(Mssql.value(&t, &text("10:00:00.1234567")), "N'10:00:00.1234567'");
}

/// Text is found byte for byte: under a binary collation (a `_CI` column matches `'A'` for
/// `'a'`) and by its length (`=` pads the shorter text with spaces); bytes by their length.
#[test]
fn text_and_bytes_are_compared_exactly() {
    let t = target(Identity::Key { primary: true, columns: vec![0] });
    let col = |i: usize| t.columns[i].as_ref().unwrap();
    assert_eq!(
        Mssql.eq_exact(col(2), Some("a ")),
        "[code] = N'a ' AND CAST([code] AS nvarchar(max)) COLLATE Latin1_General_100_BIN2 = N'a ' \
         AND DATALENGTH(CAST([code] AS nvarchar(max))) = DATALENGTH(N'a ')"
    );
    assert_eq!(Mssql.eq_exact(col(3), Some("0x0A")), "[raw] = 0x0A AND DATALENGTH([raw]) = DATALENGTH(0x0A)");
    assert_eq!(Mssql.eq_exact(col(0), Some("7")), "[id] = 7");
    assert_eq!(Mssql.eq_exact(col(6), Some("true")), "[done] = 1");
    assert_eq!(Mssql.eq_exact(col(1), None), "[name] IS NULL");
}

/// A `char` or `varchar` value is made Unicode before the binary collation applies: `COLLATE`
/// on a value of a code page converts it to 1252 first, where a character outside it (Korean,
/// Cyrillic, anything a `_UTF8` column holds) turns to `?` and no row matches. `nchar` and
/// `nvarchar` are Unicode already; a type of the user's compares as the type it is over.
#[test]
fn text_of_a_code_page_is_compared_as_unicode() {
    let alias = |ty: &str, base: &str| StructureColumn { base_type: Some(base.into()), ..scol("c", ty) };
    let lit = "N'\u{d55c}\u{416}?'";
    let wide = "CAST([c] AS nvarchar(max))";
    let cases = [
        (scol("c", "varchar(10)"), wide),
        (scol("c", "char(10)"), wide),
        (scol("c", "varchar(max)"), wide),
        (alias("Code", "varchar(20)"), wide),
        (alias("Flag", "char(1)"), wide),
        (scol("c", "nvarchar(10)"), "[c]"),
        (scol("c", "nchar(10)"), "[c]"),
        (scol("c", "sysname"), "[c]"),
        (alias("Name", "nvarchar(20)"), "[c]"),
    ];
    for (c, binary) in cases {
        let ty = c.type_name.clone();
        let c = tcol(c).unwrap();
        assert_eq!(
            Mssql.eq_exact(&c, Some("\u{d55c}\u{416}?")),
            format!(
                "[c] = {lit} AND {binary} COLLATE Latin1_General_100_BIN2 = {lit} \
                 AND DATALENGTH({wide}) = DATALENGTH({lit})"
            ),
            "{ty}"
        );
        assert_eq!(Mssql.eq_exact(&c, None), "[c] IS NULL", "{ty}");
    }
}

/// A CLR type and a `sql_variant` are shown in a form of their own: neither finds a row nor is
/// set, in an existing row or a new one.
#[test]
fn a_clr_or_variant_column_is_never_written() {
    let t = target(Identity::Key { primary: true, columns: vec![0] });
    assert_eq!(t.columns[7].as_ref().unwrap().exact, Exactness::Inexact(Inexact::Opaque));
    assert_eq!(t.allows(7, crate::edit::Write::Update), Err(ColumnReason::Opaque));
    assert_eq!(t.allows(7, crate::edit::Write::Insert), Err(ColumnReason::Opaque));
    let mut b = EditBatch::new();
    b.set(&[(1, 7)], &text("0x00"), orig);
    assert_eq!(
        run(&t, &b, &[]),
        Err(PlanError::Column { origin: crate::edit::Origin::Row(1), column: 7, why: ColumnReason::Opaque })
    );
    let variant = scol("v", "sql_variant");
    let e = Mssql.exactness(&ColumnInfo { kind: ValueKind::Other, result_type: "sql_variant", column: &variant });
    assert_eq!(e, Exactness::Inexact(Inexact::Opaque));
}

/// One of several rows the same in every column has no statement: a choice of one is refused
/// before anything runs.
#[test]
fn one_of_several_identical_rows_is_not_written() {
    let mut t = target(Identity::Values { columns: vec![0, 1], duplicates: Duplicates::Choose });
    t.choice_on(crate::engine::Fact::Known(()), Mssql.edit_format());
    let mut b = EditBatch::new();
    b.set(&[(3, 1)], &text("z"), known);
    let matches: BTreeMap<usize, u64> = [(3, 2)].into_iter().collect();
    let choices: BTreeMap<usize, crate::edit::Choice> = [(3, crate::edit::Choice::One)].into_iter().collect();
    let whole = |_: usize, _: usize| true;
    let invalid = BTreeSet::new();
    let f = facts(&b, &whole, &matches, &choices, &invalid);
    assert_eq!(plan(&t, &b, &Mssql, &f), Err(PlanError::NoOneOfK { row: 3 }));
}

/// The count of a row found by its values is a plain read on the allowlist of a count; the
/// check locks the row and reads it as a read that writes nothing.
#[test]
fn the_count_is_a_plain_read_and_the_check_locks() {
    let t = target(Identity::Values { columns: vec![1, 2], duplicates: Duplicates::Refuse });
    let mut b = EditBatch::new();
    b.set(&[(0, 8)], &text("1"), known);
    let whole = |_: usize, _: usize| true;
    let counts = count_statements(&t, &b, &Mssql, &whole, &|_, _, _| None).unwrap();
    let r = crate::sql::risk::mssql::classify(&counts[0].1);
    assert_eq!(r.class, crate::sql::risk::Class::Read, "{}", counts[0].1);
    assert!(crate::sql::risk::mssql::repeatable(&counts[0].1).is_ok(), "{}", counts[0].1);
    let steps = run(&t, &b, &[(0, 1)]).unwrap();
    let check = crate::sql::risk::mssql::classify(&steps[0]);
    let head = "SELECT [shape], [score] FROM [dbo].[orders] WITH (UPDLOCK, ROWLOCK) WHERE ";
    assert!(steps[0].starts_with(head), "{}", steps[0]);
    assert_eq!(check.class, crate::sql::risk::Class::Write);
    assert!(!check.writes);
}

/// The read of the table's triggers runs once a lock of the Apply's holds the table: right after
/// the row checks, or with new rows only after the inserts. It is a plain read of the table the
/// statements name, which also finds a row when that name reaches no table.
#[test]
fn the_triggers_are_read_once_a_lock_holds_the_table() {
    let read = "SELECT 1 FROM sys.triggers WHERE parent_id = OBJECT_ID(N'[dbo].[orders]') \
                UNION ALL SELECT 1 WHERE OBJECT_ID(N'[dbo].[orders]') IS NULL";
    let key = target(Identity::Key { primary: true, columns: vec![0] });
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("z"), orig);
    b.delete(&[2], orig);
    b.add(4, None, vec![Value::Default; 9]);
    let steps = run(&key, &b, &[]).unwrap();
    assert_eq!(steps.len(), 6, "{steps:#?}");
    let hint = "FROM [dbo].[orders] WITH (UPDLOCK, ROWLOCK) WHERE ";
    assert!(steps[0].starts_with(&format!("SELECT 1 {hint}")), "{}", steps[0]);
    assert!(steps[1].starts_with(&format!("SELECT [shape], [score] {hint}")), "{}", steps[1]);
    assert_eq!(steps[2], read);
    assert!(steps[3].starts_with("DELETE ") && steps[4].starts_with("UPDATE ") && steps[5].starts_with("INSERT "));
    let mut b = EditBatch::new();
    b.add(4, None, vec![Value::Default; 9]);
    b.add(4, None, vec![Value::Default; 9]);
    let steps = run(&key, &b, &[]).unwrap();
    assert_eq!(steps.len(), 3, "{steps:#?}");
    assert!(steps[..2].iter().all(|s| s.starts_with("INSERT ")));
    assert_eq!(steps[2], read);
    let r = crate::sql::risk::mssql::classify(read);
    assert_eq!(r.class, crate::sql::risk::Class::Read);
    assert!(!r.writes);
    assert_eq!(run(&key, &EditBatch::new(), &[]).unwrap(), Vec::<String>::new());
}

/// A number that could be read otherwise beside those of other rows is of its column's type; nothing else is touched.
#[test]
fn a_number_among_rows_is_of_its_columns_type() {
    let among = |ty: &str, value: &str| {
        let column =
            TableColumn { column: scol("c", ty), kind: ValueKind::Other, exact: Exactness::Exact, repeated: false };
        Mssql.among_rows(&column, value.to_string())
    };
    for (ty, value) in [
        ("decimal(10,2)", "N'+0.25'"),
        ("decimal(10,2)", "1.500"),
        ("decimal(10,2)", "1e2"),
        ("decimal(10, 0)", "1.0"),
        ("bigint", "N'+1'"),
        ("money", "1.23450"),
        ("float", "1.5"),
        ("real", "1"),
    ] {
        assert_eq!(among(ty, value), format!("CAST({value} AS {ty})"));
    }
    for (ty, value) in [("decimal(10,2)", "-1.55"), ("numeric(38,20)", "7."), ("money", ".1234"), ("int", "-7")] {
        assert_eq!(among(ty, value), value, "{ty}");
    }
    for (ty, value) in [("int", "NULL"), ("int", "DEFAULT"), ("nvarchar(9)", "N'1'"), ("bit", "1"), ("date", "N'x'")] {
        assert_eq!(among(ty, value), value, "{ty}");
    }
}

/// Every value of the list a key is asked for with is made one of the column's type and collation first.
#[test]
fn the_values_of_a_question_are_of_the_columns_types() {
    let col = |name: &str, ty: &str, collation: Option<&str>| {
        let mut column = scol(name, ty);
        column.collation = collation.map(|name| crate::driver::structure::Collation {
            name: name.into(),
            charset: None,
            deterministic: false,
        });
        TableColumn { column, kind: ValueKind::Other, exact: Exactness::Exact, repeated: false }
    };
    let (a, b) = (col("a", "decimal(9,2)", None), col("b", "varchar(9)", Some("Latin1_General_CI_AS")));
    let t = TableRef { schema: "s".into(), name: "t".into() };
    let ask = |columns: &[&TableColumn], rows: &[Vec<String>]| Mssql.ask(&t, RelationKind::Table, columns, rows);
    let rows = [vec!["1.5".to_string(), "N'x'".to_string()], vec!["2".to_string(), "N'y'".to_string()]];
    let text = |v: &str| format!("CAST({v} COLLATE Latin1_General_CI_AS AS varchar(9)) COLLATE Latin1_General_CI_AS");
    let sql = format!(
        "SELECT v.n, CASE WHEN EXISTS (SELECT 1 FROM [s].[t] AS t WITH (READCOMMITTEDLOCK) \
         WHERE t.[a] = v.k0 AND t.[b] = v.k1) THEN 1 ELSE 0 END \
         FROM (VALUES (0, CAST(1.5 AS decimal(9,2)), {}), (1, CAST(2 AS decimal(9,2)), {})) AS v(n, k0, k1)",
        text("N'x'"),
        text("N'y'")
    );
    assert_eq!(ask(&[&a, &b], &rows), Some(vec![sql]));
    assert_eq!(ask(&[&a], &rows), None, "a row of another width");
    let null = [rows[0].clone(), vec!["1".into(), "NULL".into()]];
    assert_eq!(ask(&[&a, &b], &null), None, "the index takes one NULL, which no `=` finds");
    assert_eq!(ask(&[&col("c", "varchar(9)", None)], &[vec!["N'x'".into()]]), None, "a collation that is not known");
    assert_eq!(ask(&[&col("c", "float", None)], &[vec!["1".into()]]), None);
}
