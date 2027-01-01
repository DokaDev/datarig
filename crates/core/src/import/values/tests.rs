use super::super::Row;
use super::super::statements::Statements;
use super::*;
use crate::driver::structure::{ColumnFill, RelationKind, StructureColumn, TableStructure};
use crate::driver::text_style::{DatePart, Dated, reads_same_anywhere};
use crate::driver::{ArrayElement, Beside, ColumnMeta, EditFormat};
use crate::edit::{TableRef, format};
use crate::import::NotFilled;
use crate::sql::dialect::MySqlMode;

const PG: (Dialect, EditFormat) = (Dialect::Postgres, EditFormat::Postgres);
const MS: (Dialect, EditFormat) = (Dialect::Mssql, EditFormat::Mssql);
const LITE: (Dialect, EditFormat) = (Dialect::Sqlite, EditFormat::Sqlite);

fn my() -> (Dialect, EditFormat) {
    (Dialect::MySql(MySqlMode::default()), EditFormat::MySql(Default::default()))
}

fn maria() -> (Dialect, EditFormat) {
    (Dialect::MariaDb(MySqlMode::default()), EditFormat::MariaDb)
}

fn col(name: &str, type_name: &str) -> StructureColumn {
    StructureColumn {
        name: name.into(),
        type_name: type_name.into(),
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

fn target(f: EditFormat, columns: Vec<(StructureColumn, ValueKind)>) -> Target {
    let meta =
        |(c, kind): &(StructureColumn, ValueKind)| ColumnMeta::new(c.name.clone(), c.type_name.clone(), *kind, None);
    let read: Vec<_> = columns.iter().map(meta).collect();
    let columns = columns.into_iter().map(|(c, _)| c).collect();
    let s = TableStructure { columns, ..TableStructure::new(RelationKind::Table) };
    Target::new(TableRef { schema: "app".into(), name: "t".into() }, &s, &read, &*format(f)).unwrap()
}

fn row(number: u64, values: &[Option<&str>]) -> Row {
    Row { number, line: number + 1, values: values.iter().map(|v| v.map(str::to_string)).collect() }
}

/// What becomes of `text` in a column: its SQL, or why it is refused.
fn put(
    (d, f): (Dialect, EditFormat),
    c: StructureColumn,
    kind: ValueKind,
    text: Option<&str>,
) -> Result<String, Unfit> {
    let sql = format(f);
    let t = target(f, vec![(c, kind)]);
    let mut checker = Checker::new(d, &*sql, &t, &Mapping::by_place(1, &t), None).unwrap();
    match checker.line(&row(1, &[text])) {
        Some(line) => {
            assert_eq!(checker.found.problem_count, 0);
            Ok(line.sql.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap().to_string())
        }
        None => Err(checker.found.problems.remove(0).why),
    }
}

/// The SQL of `text` in a column of type `ty`, which takes it.
fn sql(e: (Dialect, EditFormat), ty: &str, kind: ValueKind, text: &str) -> String {
    put(e, col("c", ty), kind, Some(text)).unwrap_or_else(|why| panic!("{ty} {text:?}: {why:?}"))
}

#[test]
fn other_ways_to_write_a_value_become_the_one_a_result_shows() {
    use ValueKind::{Bool, Bytes, Time, Timestamp, TimestampTz};
    for text in ["true", "TRUE", "t", "T", "1"] {
        assert_eq!(sql(PG, "boolean", Bool, text), "'true'");
        assert_eq!(sql(MS, "bit", Bool, text), "1");
    }
    for text in ["false", "False", "f", "F", "0"] {
        assert_eq!(sql(PG, "boolean", Bool, text), "'false'");
        assert_eq!(sql(MS, "bit", Bool, text), "0");
    }
    for text in ["2026-01-02 03:04:05+00", "2026-01-02T03:04:05Z", "2026-01-02 03:04:05 +00", "2026-01-02 03:04:05Z"] {
        assert_eq!(sql(PG, "timestamp with time zone", TimestampTz, text), "'2026-01-02 03:04:05+00'", "{text}");
        assert_eq!(sql(MS, "datetimeoffset", TimestampTz, text), "N'2026-01-02T03:04:05+00:00'", "{text}");
    }
    assert_eq!(sql(my(), "datetime", Timestamp, "2026-01-02T03:04:05"), "'2026-01-02 03:04:05'");
    assert_eq!(sql(PG, "time with time zone", Time, "03:04:05Z"), "'03:04:05+00'");
    for text in ["0xab01", "0XAB01", "\\xAb01"] {
        assert_eq!(sql(my(), "varbinary(2)", Bytes, text), "X'AB01'");
        assert_eq!(sql(MS, "varbinary(2)", Bytes, text), "0xAB01");
        assert_eq!(sql(LITE, "BLOB", Bytes, text), "X'AB01'");
        assert!(sql(PG, "bytea", Bytes, text).to_lowercase().contains("xab01"));
    }
}

#[test]
fn a_value_that_could_be_read_as_two_is_refused() {
    use ValueKind::{Bool, Bytes, Date, Timestamp, TimestampTz};
    let no = |e, ty: &str, kind, text: &str| match put(e, col("c", ty), kind, Some(text)) {
        Err(Unfit::Invalid(why)) => why,
        other => panic!("{ty} {text:?}: {other:?}"),
    };
    for text in ["yes", "on", "2", "", " true", "tr"] {
        assert_eq!(no(PG, "boolean", Bool, text), Invalid::NotBool, "{text:?}");
    }
    for text in ["01/02/2026", "2026-1-2", "20260102", "2026-01-02 00:00:00", "2026-01-02T00:00:00"] {
        assert_eq!(no(PG, "date", Date, text), Invalid::NotDate, "{text}");
        assert_eq!(no(my(), "date", Date, text), Invalid::NotDate, "{text}");
    }
    // An offset where the column keeps none, and none where it needs one.
    for text in ["2026-01-02 03:04:05+09", "2026-01-02T03:04:05Z", "2026-01-02 03:04:05 KST", "2026-01-02 03:04"] {
        assert_eq!(no(PG, "timestamp without time zone", Timestamp, text), Invalid::NotTimestamp, "{text}");
        assert_eq!(no(MS, "datetime2", Timestamp, text), Invalid::NotTimestamp, "{text}");
        assert_eq!(no(my(), "timestamp", TimestampTz, text), Invalid::NotTimestamp, "{text}");
    }
    assert_eq!(no(PG, "timestamp with time zone", TimestampTz, "2026-01-02 03:04:05"), Invalid::NotTimestamp);
    // Text is no bytes, and is not made any.
    assert_eq!(no(my(), "blob", Bytes, "abc"), Invalid::NotBytes { form: BytesForm::ZeroX });
    assert_eq!(no(PG, "bytea", Bytes, "abc"), Invalid::NotBytes { form: BytesForm::BackslashX });
}

/// Text of a text column is never another way to write anything.
#[test]
fn text_stays_as_the_file_has_it() {
    for text in ["TRUE", "2026-01-02T03:04:05Z", "0xab", "007", " a ", "NULL", "", "it's"] {
        let quoted = text.replace('\'', "''");
        assert_eq!(sql(PG, "text", ValueKind::Text, text), format!("'{quoted}'"));
        assert_eq!(sql(LITE, "TEXT", ValueKind::Text, text), format!("'{quoted}'"));
        // SQLite's numeric affinity would keep it as a number.
        if text != "007" {
            assert_eq!(sql(LITE, "DATETIME", ValueKind::Other, text), format!("'{quoted}'"));
        }
    }
}

#[test]
fn the_dates_that_are_taken_read_the_same_in_any_session() {
    let texts = [
        "2026-01-02",
        "0044-03-15 BC",
        "10000-01-01",
        "infinity",
        "-infinity",
        "2026-01-02T03:04:05",
        "03:04:05",
        "2026-01-02 03:04:05.123456",
        "2026-01-02T03:04:05Z",
        "2026-01-02 03:04:05 -03:30",
        "03:04:05+09",
        "24:00:00",
        "0044-03-15 03:04:05 BC",
        "0044-03-15 03:04:05+00 BC",
        "01/02/2026",
        "now",
        "2 January 2026",
    ];
    let types = [
        ("date", ValueKind::Date, DatePart::Date),
        ("time without time zone", ValueKind::Time, DatePart::Time),
        ("time with time zone", ValueKind::Time, DatePart::TimeTz),
        ("timestamp without time zone", ValueKind::Timestamp, DatePart::Timestamp),
        ("timestamp with time zone", ValueKind::TimestampTz, DatePart::TimestampTz),
    ];
    let mut taken = 0;
    for (ty, kind, part) in types {
        for text in texts {
            let Ok(sql) = put(PG, col("c", ty), kind, Some(text)) else { continue };
            assert!(reads_same_anywhere(Dated::Of(part), sql.trim_matches('\'')), "{ty} {text}");
            taken += 1;
        }
    }
    assert!(taken > 15, "{taken}");
}

#[test]
fn null_is_refused_where_the_table_would_not_keep_it() {
    let int = |c: StructureColumn| put(my(), c, ValueKind::Integer, None);
    assert_eq!(int(col("c", "int")), Ok("NULL".into()));
    assert_eq!(int(StructureColumn { not_null: true, ..col("c", "int") }), Err(Unfit::Null));
    // Even one with a default: NULL is not the default.
    let default = StructureColumn { not_null: true, default: Some("1".into()), ..col("c", "int") };
    assert_eq!(int(default), Err(Unfit::Null));
    // The table would number it.
    for fill in [ColumnFill::AutoIncrement, ColumnFill::IdentityAlways, ColumnFill::IdentityByDefault] {
        assert_eq!(int(StructureColumn { fill, ..col("c", "int") }), Err(Unfit::Null));
    }
}

#[test]
fn json_must_be_json() {
    let json = ValueKind::Json;
    for (e, ty) in [(PG, "json"), (PG, "jsonb"), (my(), "json")] {
        for text in ["", "{a:1}", "[1,]", "{\"a\": 1"] {
            assert_eq!(put(e, col("c", ty), json, Some(text)), Err(Unfit::NotJson), "{ty} {text:?}");
        }
        assert_eq!(sql(e, ty, json, "{\"a\": [1, null]}"), "'{\"a\": [1, null]}'");
    }
}

#[test]
fn a_type_nobody_can_judge_is_not_filled() {
    let checked_by = |f, ty: &str, kind| target(f, vec![(col("id", "int"), ValueKind::Integer), (col("c", ty), kind)]);
    let family = [my().1, maria().1];
    let not = |f, ty: &str, kind| {
        let t = checked_by(f, ty, kind);
        assert_eq!(t.columns[1].takes(), Err(NotFilled::Type), "{f:?} {ty}");
        assert_eq!(Mapping::by_name(&["id".into(), "c".into()], &t).unwrap().unused(), [1], "{f:?} {ty}");
        assert!(!Mapping::by_place(1, &t).set(1, Some(0), &t), "{f:?} {ty}");
    };
    for f in family {
        for (ty, kind) in [
            ("geometry", ValueKind::Bytes),
            ("point", ValueKind::Bytes),
            ("vector(3)", ValueKind::Bytes),
            ("inet6", ValueKind::Text),
            ("a_type_of_tomorrow", ValueKind::Text),
        ] {
            not(f, ty, kind);
        }
    }
    for ty in ["xml", "json", "vector(3)", "geography"] {
        not(MS.1, ty, ValueKind::Other);
    }
    // A type over another one is that one.
    let over = |base: &str| StructureColumn { base_type: Some(base.into()), ..col("c", "zz_own") };
    for (base, want) in [("nvarchar(3)", Ok(())), ("xml", Err(NotFilled::Type))] {
        let t = target(MS.1, vec![(col("id", "int"), ValueKind::Integer), (over(base), ValueKind::Text)]);
        assert_eq!(t.columns[1].takes(), want, "{base}");
    }
}

/// PostgreSQL keeps every digit of a number in JSON; to MySQL one past a double's range is none.
#[test]
fn a_json_number_past_a_double_is_the_engines_to_take() {
    assert_eq!(sql(PG, "jsonb", ValueKind::Json, "[1e400]"), "'[1e400]'");
    let past = Err(Unfit::Invalid(Invalid::OutOfRange { type_name: "json".into() }));
    assert_eq!(put(my(), col("c", "json"), ValueKind::Json, Some("[1e400]")), past);
    // Its keys are looked at all the same.
    let twice = put(PG, col("c", "jsonb"), ValueKind::Json, Some(r#"{"a": 1e400, "a": 1}"#));
    assert!(matches!(twice, Err(Unfit::Invalid(Invalid::KeyTwice { .. }))), "{twice:?}");
}

/// PostgreSQL's types no check here knows go as they are, and what the server stored is compared.
#[test]
fn what_only_the_server_can_judge_is_read_back() {
    let f = format(PG.1);
    let server = [
        ("integer[]", ValueKind::Array(ArrayElement::Number)),
        ("numeric(5,2)[]", ValueKind::Array(ArrayElement::Number)),
        ("inet", ValueKind::Other),
        ("interval", ValueKind::Interval),
        ("money", ValueKind::Decimal),
        ("\"char\"", ValueKind::Other),
        // A type of the database's own, named like a built-in one.
        ("text", ValueKind::Other),
    ];
    for (ty, kind) in server {
        let t = target(PG.1, vec![(col("id", "integer"), ValueKind::Integer), (col("c", ty), kind)]);
        assert_eq!(t.columns[1].checked_by, CheckedBy::Server, "{ty}");
        let mut checker = Checker::new(PG.0, &*f, &t, &Mapping::by_place(2, &t), None).unwrap();
        let mut s = Statements::new(&checker, &t);
        for (n, text) in [(1, Some("T")), (2, None)] {
            let line = checker.line(&row(n, &[Some("1"), text])).unwrap();
            assert!(s.push(line).is_none());
        }
        let s = s.end().unwrap();
        assert_eq!(s.sql, r#"INSERT INTO "app"."t" ("id", "c") VALUES ('1', 'T'), ('1', NULL) RETURNING "c""#);
        let stored = |v: &[Option<&str>]| v.iter().map(|v| vec![v.map(str::to_string)]).collect::<Vec<_>>();
        assert_eq!(s.stored_as_sent(&stored(&[Some("T"), None])), Ok(()));
        for (answer, row) in
            [(&[Some("t"), None][..], 1), (&[Some("T"), Some("")], 2), (&[None, None], 1), (&[Some("T")], 2), (&[], 1)]
        {
            let e = s.stored_as_sent(&stored(answer)).unwrap_err();
            assert_eq!((e.row, e.column), (row, 1), "{answer:?}");
        }
    }
}

#[test]
fn every_problem_is_counted_and_the_first_are_kept() {
    let t = target(PG.1, vec![(col("a", "smallint"), ValueKind::Integer), (col("b", "text"), ValueKind::Text)]);
    let f = format(PG.1);
    let mut checker = Checker::new(PG.0, &*f, &t, &Mapping::by_place(2, &t), None).unwrap();
    let long = "x".repeat(MOST_SHOWN + 1);
    for n in 1..=MOST_PROBLEMS as u64 + 5 {
        assert!(checker.line(&row(n, &[Some(&long), None])).is_none());
    }
    assert!(checker.line(&row(9_999, &[Some("1"), None])).is_some());
    let found = checker.found;
    assert_eq!((found.problems.len(), found.problem_count), (MOST_PROBLEMS, MOST_PROBLEMS as u64 + 5));
    assert_eq!(found.nulls, MOST_PROBLEMS as u64 + 6);
    let first = &found.problems[0];
    assert_eq!((first.row, first.line, first.column), (1, 2, Some(0)));
    assert_eq!(first.value.as_deref(), Some(&long[..MOST_SHOWN]));
    assert_eq!(first.why, Unfit::Invalid(Invalid::NotWholeNumber));
}

#[test]
fn both_problems_of_a_row_are_found() {
    let need = StructureColumn { not_null: true, ..col("b", "text") };
    let t = target(PG.1, vec![(col("a", "smallint"), ValueKind::Integer), (need, ValueKind::Text)]);
    let f = format(PG.1);
    let mut checker = Checker::new(PG.0, &*f, &t, &Mapping::by_place(2, &t), None).unwrap();
    assert!(checker.line(&row(1, &[Some("x"), None])).is_none());
    let found: Vec<_> = checker.found.problems.iter().map(|p| (p.column, p.value.as_deref())).collect();
    assert_eq!(found, [(Some(0), Some("x")), (Some(1), None)]);
}

#[test]
fn a_row_longer_than_the_server_takes_is_a_problem() {
    let t = target(my().1, vec![(col("a", "longtext"), ValueKind::Text)]);
    let f = format(my().1);
    let around = "INSERT INTO `app`.`t` (`a`) VALUES ('')".len();
    let mut checker = Checker::new(my().0, &*f, &t, &Mapping::by_place(1, &t), Some(around + 10)).unwrap();
    assert!(checker.line(&row(1, &[Some(&"x".repeat(10))])).is_some());
    assert!(checker.line(&row(2, &[Some(&"x".repeat(11))])).is_none());
    let p = &checker.found.problems[0];
    assert_eq!((p.row, p.column, &p.why), (2, None, &Unfit::RowTooLong { most: around + 10 }));
}

#[test]
fn nothing_starts_without_the_columns_the_table_needs() {
    let need = StructureColumn { not_null: true, ..col("b", "text") };
    let t = target(PG.1, vec![(col("a", "text"), ValueKind::Text), (need, ValueKind::Text)]);
    let f = format(PG.1);
    let start = |m: &Mapping| Checker::new(PG.0, &*f, &t, m, None).map(|_| ());
    assert_eq!(start(&Mapping::by_name(&["a".into()], &t).unwrap()), Err(NotReady::Missing(vec![1])));
    assert_eq!(start(&Mapping::by_name(&["b".into()], &t).unwrap()), Ok(()));
    let t = target(PG.1, vec![(col("a", "text"), ValueKind::Text)]);
    let none = Mapping::by_name(&["x".into()], &t).unwrap();
    assert_eq!(Checker::new(PG.0, &*f, &t, &none, None).map(|_| ()), Err(NotReady::NoColumn));
}

#[test]
fn numbers_mysql_may_change_are_counted_with_a_few_examples() {
    let count = |e: (Dialect, EditFormat), ty: &str, kind| {
        let f = format(e.1);
        let t = target(e.1, vec![(col("a", ty), kind)]);
        let mut checker = Checker::new(e.0, &*f, &t, &Mapping::by_place(1, &t), None).unwrap();
        for n in 1..=3 {
            assert!(checker.line(&row(n, &[Some("[0.1, 126.97806930541992, 1e23]")])).is_some());
        }
        let examples =
            checker.found.unsure.iter().map(|u| (u.row, u.line, u.column, u.number.clone())).collect::<Vec<_>>();
        (checker.found.unsure_count, examples)
    };
    let (n, examples) = count(my(), "json", ValueKind::Json);
    assert_eq!(n, 6);
    let first =
        [(1, 2, 0, "126.97806930541992".to_string()), (1, 2, 0, "1e23".into()), (2, 3, 0, "126.97806930541992".into())];
    assert_eq!(examples, first);
    // Text on MariaDB, every digit on PostgreSQL.
    assert_eq!(count(maria(), "longtext", ValueKind::Text).0, 0);
    assert_eq!(count(PG, "jsonb", ValueKind::Json).0, 0);
    assert_eq!(count(my(), "longtext", ValueKind::Text).0, 0);
}

/// The rows of the JSON file `text` as SQL for columns of `target`, matched by the
/// names of its first `known` keys, and what was found.
fn objects((d, f): (Dialect, EditFormat), t: &Target, known: usize, text: &str) -> (Vec<Option<String>>, Found) {
    let sql = format(f);
    let mut all = json::Objects::new(text.as_bytes(), Default::default());
    assert!(all.by_ref().all(|o| o.is_ok()), "{text}");
    let names = all.keys()[..known].to_vec();
    let mut c = Checker::new(d, &*sql, t, &Mapping::by_name(&names, t).unwrap(), None).unwrap();
    let rows = json::Objects::new(text.as_bytes(), Default::default());
    let lines = rows.map(|o| c.object(&o.unwrap_or_else(|e| panic!("{text}: {e:?}"))).map(|l| l.sql)).collect();
    (lines, c.found)
}

/// What the raw JSON `raw` becomes in a column.
fn json_put(to: (Dialect, EditFormat), c: StructureColumn, kind: ValueKind, raw: &str) -> Result<String, Unfit> {
    let t = target(
        to.1,
        vec![(col("v", &c.type_name), kind)]
            .into_iter()
            .map(|(_, k)| (StructureColumn { name: "v".into(), ..c.clone() }, k))
            .collect(),
    );
    let (mut lines, found) = objects(to, &t, 1, &format!("{{\"v\":{raw}}}"));
    let line = lines.remove(0);
    line.ok_or_else(|| found.problems[0].why.clone())
}

#[test]
fn a_json_value_goes_in_as_the_same_value() {
    let ok = |to, ty: &str, kind, raw: &str, want: &str| {
        assert_eq!(json_put(to, col("v", ty), kind, raw).as_deref(), Ok(want), "{ty} {raw}");
    };
    let no = |to, ty: &str, kind, raw: &str| {
        let why = json_put(to, col("v", ty), kind, raw).expect_err(raw);
        assert!(matches!(why, Unfit::Invalid(_)), "{ty} {raw}: {why:?}");
    };
    use ValueKind::{Bool, Decimal, Float, Integer, Text};
    ok(PG, "integer", Integer, "1.0", "('1')");
    ok(PG, "integer", Integer, "2e3", "('2000')");
    ok(PG, "integer", Integer, "\"5\"", "('5')");
    no(PG, "integer", Integer, "1.5");
    no(PG, "integer", Integer, "\"1.0\"");
    no(PG, "integer", Integer, "3e9");
    no(PG, "integer", Integer, "true");
    ok(PG, "numeric(10,2)", Decimal, "1.50", "('1.50')");
    ok(PG, "numeric(10,2)", Decimal, "1.5e3", "('1500')");
    no(PG, "numeric(10,2)", Decimal, "1.555");
    no(PG, "numeric(10,2)", Decimal, "\"1.5e3\"");
    ok(PG, "double precision", Float, "1.5e3", "('1.5e3')");
    ok(PG, "text", Text, "1.50", "('1.50')");
    ok(PG, "text", Text, "true", "('true')");
    ok(PG, "text", Text, "\"a\\u0041'\"", "('aA''')");
    ok(PG, "boolean", Bool, "true", "('true')");
    ok(PG, "boolean", Bool, "0", "('false')");
    ok(PG, "text", Text, "null", "(NULL)");
    ok(PG, "json", ValueKind::Json, "{ \"a\": 1.0,\"a\":2 }", "('{ \"a\": 1.0,\"a\":2 }')");
    ok(PG, "json", ValueKind::Json, "\"a\"", "('\"a\"')");
    ok(PG, "json", ValueKind::Json, "null", "(NULL)");
    no(PG, "jsonb", ValueKind::Json, "{\"a\":1,\"a\":2}");
    ok(PG, "integer[]", ValueKind::Array(ArrayElement::Number), "[1,2.0]", "('{1,2}')");
    ok(PG, "integer[]", ValueKind::Array(ArrayElement::Number), "\"{1,2}\"", "('{1,2}')");
    // As a number `101` is not the bits `101`.
    ok(PG, "bit(3)", ValueKind::Bit, "\"101\"", "('101')");
    for (to, ty) in [(PG, "bit(3)"), (PG, "bit varying(8)"), (my(), "bit(3)")] {
        assert_eq!(json_put(to, col("v", ty), ValueKind::Bit, "101"), Err(Unfit::BitsAsNumber), "{ty}");
    }
    // The driver says no kind for an array of a type of the database's own, and only one of an enum is said beside.
    let moods = Beside { enum_arrays: vec!["v".into()], ..Beside::default() };
    let t = target(PG.1, vec![(col("v", "mood[]"), ValueKind::Other)]).beside(&moods);
    let (lines, _) = objects(PG, &t, 1, "{\"v\":[\"a\",\"b c\"]}");
    assert_eq!(lines, [Some("('{a,\"b c\"}')".to_string())]);
    for ty in ["box[]", "mood", "mood[]", "\"x[]\""] {
        assert_eq!(json_put(PG, col("v", ty), ValueKind::Other, "[\"a\"]"), Err(Unfit::Nested), "{ty}");
    }
    ok(my(), "tinyint(1)", Integer, "true", "(1)");
    no(my(), "tinyint", Integer, "true");
    ok(LITE, "BOOLEAN", ValueKind::Other, "false", "('0')");
    // A column that keeps the kind of a value: 5 is not "5". In one of a type that says nothing of numbers a
    // number stays one too.
    for (ty, kind) in
        [("", ValueKind::Other), ("BLOB", ValueKind::Bytes), ("ANY", ValueKind::Other), ("STRING", ValueKind::Other)]
    {
        for n in ["5", "-7", "1.50", "5.0", "1e3", "9223372036854775807"] {
            ok(LITE, ty, kind, n, &format!("({n})"));
        }
        for n in ["9223372036854775808", "9223372036854775809", "0.1000000000000000055", "1e400", "true"] {
            no(LITE, ty, kind, n);
        }
    }
    ok(LITE, "", ValueKind::Other, "\"5\"", "('5')");
    ok(LITE, "", ValueKind::Other, "\"1.50\"", "('1.50')");
    ok(MS, "bit", Bool, "true", "(1)");
    for (to, ty, kind) in
        [(PG, "text", Text), (MS, "nvarchar(max)", Text), (LITE, "TEXT", Text), (PG, "integer", Integer)]
    {
        for raw in ["[1]", "{}"] {
            assert_eq!(json_put(to, col("v", ty), kind, raw), Err(Unfit::Nested), "{ty} {raw}");
        }
    }
}

/// A key that is missing gives the column its default, which is no NULL of the file, and is counted; where
/// there is none to give it is a problem.
#[test]
fn a_missing_key_is_the_columns_default() {
    let mut columns = vec![
        (col("a", "integer"), ValueKind::Integer),
        (col("b", "text"), ValueKind::Text),
        (col("c", "text"), ValueKind::Text),
    ];
    columns[1].0.default = Some("'x'".into());
    let file = "{\"a\":1}\n{\"b\":null,\"a\":2}\n{}\n{\"c\":\"z\",\"a\":3,\"b\":\"y\"}";
    for (to, want) in [
        (PG, ["('1', DEFAULT, DEFAULT)", "('2', NULL, DEFAULT)", "(DEFAULT, DEFAULT, DEFAULT)", "('3', 'y', 'z')"]),
        (LITE, ["(1, ('x'), NULL)", "(2, NULL, NULL)", "(NULL, ('x'), NULL)", "(3, 'y', 'z')"]),
    ] {
        let (lines, found) = objects(to, &target(to.1, columns.clone()), 3, file);
        assert_eq!(lines.iter().map(|l| l.as_deref()).collect::<Vec<_>>(), want.map(Some));
        assert_eq!((found.missing, found.nulls, found.problem_count), (vec![(1, 2), (2, 3), (0, 1)], 1, 0));
    }
    let mut required = columns.clone();
    required[2].0.not_null = true;
    let mut numbered = columns;
    numbered[2].0.fill = ColumnFill::IdentityByDefault;
    for columns in [required, numbered] {
        let (lines, found) = objects(PG, &target(PG.1, columns), 3, "{\"c\":\"5\",\"b\":null}\n\n{\"a\":2}");
        assert!(lines[0].is_some() && lines[1].is_none());
        assert_eq!(found.problems, [Problem { row: 2, line: 3, column: Some(2), value: None, why: Unfit::Missing }]);
    }
}

#[test]
fn a_problem_of_an_object_is_on_the_line_of_its_key() {
    let t = target(PG.1, vec![(col("a", "integer"), ValueKind::Integer)]);
    let (_, found) = objects(PG, &t, 2, "[\n{\n \"b\": 1,\n \"a\": \"x\\ty\"}]");
    let p = &found.problems[0];
    assert_eq!((p.row, p.line, p.value.as_deref()), (1, 4, Some("\"x\\ty\"")), "as the file has it");
}

/// Keys that were not there when the columns were chosen are said, and JSON in a string is counted.
#[test]
fn late_keys_and_wrapped_json_are_found() {
    let t = target(PG.1, vec![(col("a", "json"), ValueKind::Json), (col("b", "text"), ValueKind::Text)]);
    let file = "{\"a\":\"{\\\"x\\\":1}\"}\n{\"b\":\"{}\",\"a\":\"plain\"}\n{\"a\":1,\n\"new\":2}\n{\"newer\":1}";
    let (lines, found) = objects(PG, &t, 2, file);
    assert!(lines.iter().all(Option::is_some));
    assert_eq!((found.wrapped, found.late), (1, Some(LateKey { key: 2, row: 3, line: 4 })));
}

/// The first row is kept as it is sent, for the query that asks for it later: NULL and a default are no
/// value to ask for.
#[test]
fn the_first_row_is_kept_as_it_is_sent() {
    let columns = vec![
        (col("a", "integer"), ValueKind::Integer),
        (col("b", "timestamp without time zone"), ValueKind::Timestamp),
        (col("c", "text"), ValueKind::Text),
        (col("d", "text"), ValueKind::Text),
    ];
    let t = target(PG.1, columns);
    let file = "{\"a\":1.0,\"b\":\"2026-01-02T03:04:05\",\"c\":null}\n{\"a\":2,\"d\":\"x\"}";
    let (_, found) = objects(PG, &t, 4, file);
    let first = [(0, "'1'".to_string()), (1, "'2026-01-02 03:04:05'".to_string())];
    assert_eq!(found.first.as_deref(), Some(&first[..]));
    let bare = target(LITE.1, vec![(col("a", ""), ValueKind::Other), (col("b", ""), ValueKind::Other)]);
    let (_, found) = objects(LITE, &bare, 2, "{\"a\":5,\"b\":\"5\"}");
    assert_eq!(found.first, Some(vec![(0, "5".into()), (1, "'5'".into())]), "a number is asked for as one");
}

/// A row that lacks the key of a column numbered from a sequence could get the number of another row; one whose
/// domain takes no NULL has nothing to get.
#[test]
fn a_missing_key_is_a_problem_where_the_table_numbers_or_the_domain_needs_a_value() {
    for (default, problem) in [
        (Some("nextval('t_a_seq'::regclass)"), true),
        (Some("(NEXT VALUE FOR [dbo].[s])"), true),
        (Some("5"), false),
        (None, false),
    ] {
        let mut a = col("a", "integer");
        a.default = default.map(str::to_string);
        let t = target(PG.1, vec![(a, ValueKind::Integer), (col("b", "text"), ValueKind::Text)]);
        let (_, found) = objects(PG, &t, 2, "{\"a\":2,\"b\":\"x\"}\n{\"b\":\"y\"}");
        let why: Vec<_> = found.problems.iter().map(|p| (p.row, p.why.clone())).collect();
        let want = if problem { vec![(2, Unfit::Missing)] } else { Vec::new() };
        assert_eq!(why, want, "{default:?}");
    }
    for (default, why) in [(None, [Unfit::Missing, Unfit::Null].to_vec()), (Some("'d'"), vec![Unfit::Null])] {
        let mut b = col("b", "need");
        b.default = default.map(str::to_string);
        let t = target(PG.1, vec![(col("a", "integer"), ValueKind::Integer), (b, ValueKind::Other)]);
        let t = t.beside(&Beside { no_null: vec!["b".into()], ..Beside::default() });
        let (_, found) = objects(PG, &t, 2, "{\"a\":1,\"b\":\"x\"}\n{\"a\":2}\n{\"a\":3,\"b\":null}");
        assert_eq!(found.problems.iter().map(|p| p.why.clone()).collect::<Vec<_>>(), why, "{default:?}");
    }
}

/// The problems of the keys `keys` when `rows` go through the check twice.
fn twice(t: &Target, keys: &[&[usize]], rows: &[Row]) -> Vec<Problem> {
    let sql = format(PG.1);
    let checker = || Checker::new(PG.0, &*sql, t, &Mapping::by_place(rows[0].values.len(), t), None).unwrap();
    let mut first = checker().with_keys(Keys::new(keys.iter().map(|k| k.to_vec()).collect()));
    rows.iter().for_each(|r| drop(first.line(r)));
    let (mut found, again) = first.done();
    let before = found.problem_count;
    if let Some(keys) = again {
        let mut second = checker().with_keys(keys);
        // Nothing is left to find at the last one, and not before.
        let last = rows.iter().position(|r| {
            second.line(r);
            second.settled()
        });
        let twice = second.twice();
        assert_eq!(
            (rows.get(last.unwrap()).map(|r| r.number), twice.more),
            (twice.problems.last().map(|p| p.row), false)
        );
        found.add(twice);
    }
    assert!(found.problems.is_sorted_by_key(|p| p.row));
    assert_eq!(found.problem_count - before, found.problems.iter().filter(|p| is_twice(p)).count() as u64);
    found.problems
}

fn is_twice(p: &Problem) -> bool {
    matches!(p.why, Unfit::KeyTwice { .. })
}

#[test]
fn two_rows_of_a_file_with_the_same_key_are_both_named() {
    let t = target(
        PG.1,
        vec![
            (col("id", "bigint"), ValueKind::Integer),
            (col("code", "uuid"), ValueKind::Other),
            (col("name", "text"), ValueKind::Text),
        ],
    );
    let (u, v) = ("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "b0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11");
    let rows = [
        row(1, &[Some("1"), Some(u), Some("ann")]),
        row(2, &[Some("x"), Some(v), Some("Ann")]),
        row(3, &[Some("2"), Some(v), Some("ann")]),
        row(4, &[Some("1"), None, Some("bo")]),
        row(5, &[Some("3"), Some(&u.to_uppercase()), Some("cy")]),
    ];
    let clash = |row: u64, columns: &[usize], value: Option<&str>| Problem {
        row,
        line: row + 1,
        column: (columns.len() == 1).then(|| columns[0]),
        value: value.map(str::to_string),
        why: Unfit::KeyTwice { columns: columns.to_vec(), row: 1, line: 2 },
    };
    // With the other problems, in the file's order. The row that is refused already has no key.
    let found = twice(&t, &[&[0], &[1], &[2]], &rows);
    assert!(matches!(found[0], Problem { row: 2, column: Some(0), why: Unfit::Invalid(_), .. }));
    let want = [clash(3, &[2], Some("ann")), clash(4, &[0], Some("1")), clash(5, &[1], Some(&u.to_uppercase()))];
    assert_eq!(found[1..], want);
    // Of a key of several columns every value is shown, and all of them together are cut like one.
    let rows = [row(1, &[Some("1"), Some(u), Some("a")]), row(2, &[Some("1"), Some(u), Some("b")])];
    assert_eq!(twice(&t, &[&[0, 1]], &rows), [clash(2, &[0, 1], Some(&format!("1, {u}")))]);
    assert_eq!(twice(&t, &[&[0, 2]], &rows), []);
    let long = "\u{d55c}".repeat(MOST_SHOWN + 1);
    let rows = [1, 2].map(|n| row(n, &[Some("1"), None, Some(&long)]));
    assert_eq!(twice(&t, &[&[0, 2]], &rows)[0].value.as_ref().unwrap().chars().count(), MOST_SHOWN);
    let rows = [1, 2].map(|n| row(n, &[Some("1"), None, Some("")]));
    assert_eq!(twice(&t, &[&[0, 2]], &rows), [clash(2, &[0, 2], Some("1, ''"))]);
}

/// The first are kept, and no more are looked for then.
#[test]
fn of_very_many_rows_with_the_same_key_the_first_are_found() {
    let t = target(PG.1, vec![(col("id", "bigint"), ValueKind::Integer)]);
    let sql = format(PG.1);
    let checker = || Checker::new(PG.0, &*sql, &t, &Mapping::by_place(1, &t), None).unwrap();
    let n = MOST_PROBLEMS as u64 * 3;
    let read = |c: &mut Checker| (1..=n).for_each(|i| drop(c.line(&row(i, &[Some(&(i % 10).to_string())]))));
    let mut first = checker().with_keys(Keys::new(vec![vec![0]]));
    read(&mut first);
    let (mut found, keys) = first.done();
    let mut second = checker().with_keys(keys.unwrap());
    let read = (1..=n).take_while(|i| {
        second.line(&row(*i, &[Some(&(i % 10).to_string())]));
        !second.settled()
    });
    assert_eq!(read.count(), 9 + MOST_PROBLEMS);
    found.add(second.twice());
    assert_eq!(
        (found.problems.len(), found.problem_count, found.more_problems),
        (MOST_PROBLEMS, MOST_PROBLEMS as u64, true)
    );
    assert_eq!((found.problems[0].row, found.problems[MOST_PROBLEMS - 1].row), (11, 10 + MOST_PROBLEMS as u64));
}

/// A number and a string of a JSON file that are the same number in a column of numbers; a key an object lacks.
#[test]
fn objects_with_the_same_key_are_found() {
    let t = target(PG.1, vec![(col("id", "bigint"), ValueKind::Integer), (col("v", "text"), ValueKind::Text)]);
    let sql = format(PG.1);
    let found = |text: &str| {
        let m = Mapping::by_name(&["id".into(), "v".into()], &t).unwrap();
        let mut c = Checker::new(PG.0, &*sql, &t, &m, None).unwrap().with_keys(Keys::new(vec![vec![0], vec![1]]));
        let all = || json::Objects::new(text.as_bytes(), Default::default()).map(Result::unwrap);
        all().for_each(|o| drop(c.object(&o)));
        let keys = c.done().1?;
        let mut c = Checker::new(PG.0, &*sql, &t, &m, None).unwrap().with_keys(keys);
        all().for_each(|o| drop(c.object(&o)));
        Some(c.twice().problems.into_iter().map(|p| (p.row, p.line, p.value, p.why)).collect::<Vec<_>>())
    };
    let why = Unfit::KeyTwice { columns: vec![0], row: 1, line: 2 };
    let text = "[{\n\"id\": 5, \"v\": \"a\"},\n{\"v\": \"b\",\n\"id\": \"05\"}]";
    assert_eq!(found(text), Some(vec![(2, 4, Some("\"05\"".into()), why.clone())]));
    assert_eq!(found("{\"id\":5,\"v\":\"a\"}\n{\"id\":5}\n{\"v\":\"a\"}"), None);
}

/// SQLite keeps what a `UUID` column is given as text: two ways to write one are two keys there, and one elsewhere.
#[test]
fn a_uuid_is_one_key_in_every_way_to_write_it_only_where_the_type_is_one() {
    let (u, v) = ("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11");
    use ValueKind::{Other, Text};
    for ((d, f), ty, kind, same) in [
        (PG, "uuid", Other, true),
        (maria(), "uuid", Text, true),
        (MS, "uniqueidentifier", Other, true),
        (LITE, "uuid", Other, false),
        (LITE, "uniqueidentifier", Other, false),
        (PG, "text", Text, false),
    ] {
        let sql = format(f);
        let t = target(f, vec![(col("id", ty), kind)]);
        let mut c = Checker::new(d, &*sql, &t, &Mapping::by_place(1, &t), None).unwrap();
        c = c.with_keys(Keys::new(vec![vec![0]]));
        for (n, text) in [(1, u), (2, v)] {
            assert!(c.line(&row(n, &[Some(text)])).is_some(), "{d:?} {ty}: {:?}", c.found.problems);
        }
        assert_eq!(c.done().1.is_some(), same, "{d:?} {ty}");
    }
}

/// Digits are compared as a number only where the type reads every way to write one alike.
#[test]
fn a_number_is_one_key_in_every_way_to_write_it_only_where_the_type_reads_it_so() {
    use ValueKind::{Decimal, Integer};
    let of_domain = StructureColumn { base_type: Some("oid".into()), ..col("id", "app.code") };
    for ((d, f), column, kind, same) in [
        (PG, col("id", "integer"), Integer, true),
        (PG, col("id", "bigint"), Integer, true),
        (PG, col("id", "numeric(10,2)"), Decimal, true),
        // `070` would be 56 there, and is refused.
        (PG, col("id", "oid"), Integer, false),
        (PG, of_domain, Integer, false),
        (PG, col("id", "money"), Decimal, false),
        (my(), col("id", "int unsigned"), Integer, true),
        (maria(), col("id", "decimal(10,2)"), Decimal, true),
        (my(), col("id", "year"), Integer, false),
        (MS, col("id", "bigint"), Integer, true),
        (MS, col("id", "decimal(10,2)"), Decimal, true),
        (LITE, col("id", "integer"), Integer, true),
    ] {
        let (sql, ty) = (format(f), column.type_name.clone());
        let t = target(f, vec![(column, kind)]);
        // Two that a `YEAR` takes too, and two that an `oid` does.
        let [plain, zeros] = if d == PG.0 && !same && kind == Integer { ["7", "007"] } else { ["1970", "01970"] };
        for (texts, same) in [([plain, zeros], same), ([plain, plain], true)] {
            let mut c = Checker::new(d, &*sql, &t, &Mapping::by_place(1, &t), None).unwrap();
            c = c.with_keys(Keys::new(vec![vec![0]]));
            for (n, text) in (1..).zip(texts) {
                assert!(c.line(&row(n, &[Some(text)])).is_some(), "{d:?} {ty} {text}: {:?}", c.found.problems);
            }
            assert_eq!(c.done().1.is_some(), same, "{d:?} {ty} {texts:?}");
        }
    }
}

/// The key of a row is its values as they are asked for, in the key's order; one that is NULL, or that an object lacks,
/// is a problem of the row.
#[test]
fn a_row_has_its_key() {
    let columns = vec![(col("a", "integer"), ValueKind::Integer), (col("b", "text"), ValueKind::Text)];
    let t = target(PG.1, columns);
    let (sql, m) = (format(PG.1), Mapping::by_place(2, &t));
    let mut c = Checker::new(PG.0, &*sql, &t, &m, None).unwrap().by_key(&[1, 0]);
    let line = c.line(&row(7, &[Some("5"), Some("it's")])).unwrap();
    let by_key = line.by_key();
    assert_eq!((by_key.row, by_key.line), (7, 8));
    assert_eq!(by_key.key, ["'it''s'", "'5'"]);
    assert!(c.line(&row(8, &[Some("6"), None])).is_none());
    assert_eq!(c.found.problems.len(), 1);
    let p = &c.found.problems[0];
    assert_eq!((p.row, p.column, &p.why), (8, Some(1), &Unfit::NoKey));

    let names = ["a".to_string(), "b".to_string()];
    let m = Mapping::by_name(&names, &t).unwrap();
    let mut c = Checker::new(PG.0, &*sql, &t, &m, None).unwrap().by_key(&[0]);
    let text = r#"[{"a": 1, "b": "x"}, {"b": "y"}]"#;
    let mut lines = json::Objects::new(text.as_bytes(), Default::default()).map(|o| c.object(&o.ok().unwrap()));
    assert_eq!(lines.next().unwrap().unwrap().by_key().key, ["'1'"]);
    assert!(lines.next().unwrap().is_none());
    drop(lines);
    assert_eq!(c.found.problems[0].why, Unfit::NoKey);
}

/// Where rows may be left out, what the review counts of their values is counted for those that go in alone.
#[test]
fn the_review_counts_the_values_that_go_in() {
    let sql = format(my().1);
    let mut j = col("j", "json");
    j.default = Some("'{}'".into());
    let columns =
        vec![(col("n", "int"), ValueKind::Integer), (j, ValueKind::Json), (col("t", "text"), ValueKind::Text)];
    let t = target(my().1, columns);
    let unsure = "[126.97806930541992]";
    let rows = [[Some("1"), Some(unsure), None], [Some("2"), Some(unsure), None], [Some("3"), Some("{}"), None]];
    for out in [&[][..], &[1], &[2, 3], &[1, 2, 3]] {
        let mut c = Checker::new(my().0, &*sql, &t, &Mapping::by_place(3, &t), None).unwrap().by_key(&[0]);
        let mut lines: Vec<Line> = (1..).zip(&rows).map(|(n, r)| c.line(&row(n, r)).unwrap()).collect();
        assert_eq!((c.found.nulls, c.found.unsure_count), (0, 0), "not known yet");
        lines.iter_mut().filter(|l| !out.contains(&l.number())).for_each(|l| c.found.goes_in(l));
        let named: Vec<u64> = [1, 2].into_iter().filter(|n| !out.contains(n)).collect();
        assert_eq!(c.found.nulls, 3 - out.len() as u64, "{out:?}");
        assert_eq!(c.found.unsure_count, named.len() as u64);
        assert_eq!(c.found.unsure.iter().map(|u| u.row).collect::<Vec<_>>(), named);
    }

    let json = r#"[{"n": 1, "j": "[1]"}, {"n": 2}, {"n": 3, "j": "[1]", "t": "x"}]"#;
    let mut objects = json::Objects::new(json.as_bytes(), super::super::Charset::default());
    let names = ["n".to_string(), "j".into(), "t".into()];
    let mut c = Checker::new(my().0, &*sql, &t, &Mapping::by_name(&names, &t).unwrap(), None).unwrap().by_key(&[0]);
    let mut lines: Vec<Line> = objects.by_ref().map(|o| c.object(&o.unwrap()).unwrap()).collect();
    assert_eq!((c.found.wrapped, c.found.missing.len()), (0, 0));
    lines[1..].iter_mut().for_each(|l| c.found.goes_in(l));
    assert_eq!((c.found.wrapped, &c.found.missing[..]), (1, &[(1, 1), (2, 1)][..]));
}

/// A session refuses `0000-00-00` and the other dates with a zero each by a setting of its own.
#[test]
fn a_date_with_a_zero_is_refused_where_the_session_does() {
    let dates = ["0000-00-00", "2024-00-10", "2024-01-00", "0000-01-01", "2024-01-10"];
    let (d, f) = my();
    let sql = format(f);
    let t = target(f, vec![(col("d", "date"), ValueKind::Date), (col("at", "datetime"), ValueKind::Timestamp)]);
    let refused = |whole, part| {
        let mapping = Mapping::by_place(2, &t);
        let mut c = Checker::new(d, &*sql, &t, &mapping, None).unwrap().without(ZeroDates { whole, part });
        for (n, date) in (1..).zip(dates) {
            c.line(&row(n, &[Some(date), Some(&format!("{date} 00:00:00"))]));
        }
        assert!(c.found.problems.iter().all(|p| p.why == Unfit::ZeroDate), "{:?}", c.found.problems);
        c.found.problems.iter().map(|p| (p.row, p.column.unwrap())).collect::<Vec<_>>()
    };
    assert_eq!(refused(false, false), []);
    assert_eq!(refused(true, false), [(1, 0), (1, 1)]);
    assert_eq!(refused(false, true), [(2, 0), (2, 1), (3, 0), (3, 1)]);
    assert_eq!(refused(true, true), [(1, 0), (1, 1), (2, 0), (2, 1), (3, 0), (3, 1)]);
}
