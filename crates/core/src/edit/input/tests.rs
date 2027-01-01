use super::*;
use crate::driver::structure::{Collation, ColumnFill, StructureColumn};
use crate::edit::Exactness;
use crate::sql::dialect::{DollarQuotes, MySqlMode};

const PG: Dialect = Dialect::Postgres;
const MY: Dialect = Dialect::MySql(MySqlMode {
    ansi_quotes: false,
    no_backslash_escapes: false,
    dollar_quotes: DollarQuotes::NotRead,
    ignore_space: false,
    foreign_charset: false,
    no_auto_value_on_zero: false,
});

fn column(type_name: &str, kind: ValueKind, labels: &[&str]) -> TableColumn {
    TableColumn {
        column: StructureColumn {
            name: "c".into(),
            type_name: type_name.into(),
            not_null: false,
            default: None,
            fill: ColumnFill::Default,
            enum_labels: labels.iter().map(|l| l.to_string()).collect(),
            collation: None,
            invisible: false,
            base_type: None,
            money: None,
            unpadded: false,
            inherited_default: None,
            reads: Default::default(),
        },
        kind,
        exact: Exactness::Exact,
        repeated: false,
    }
}

/// Each `(text, expected)` checked against a column of `type_name` and `kind`.
fn table(d: Dialect, type_name: &str, kind: ValueKind, cases: &[(&str, Result<(), Invalid>)]) {
    let c = column(type_name, kind, &[]);
    for (text, want) in cases {
        assert_eq!(check_input(d, &c, text), *want, "{d:?} {type_name} {text:?}");
    }
}

fn range(type_name: &str) -> Result<(), Invalid> {
    Err(Invalid::OutOfRange { type_name: type_name.into() })
}

const OK: Result<(), Invalid> = Ok(());

#[test]
fn an_enum_takes_its_labels_exactly() {
    for d in [PG, MY] {
        let c = column("mood", ValueKind::Other, &["sad", "ok", "It's"]);
        assert_eq!(check_input(d, &c, "ok"), OK);
        assert_eq!(check_input(d, &c, "It's"), OK);
        assert_eq!(check_input(d, &c, "OK"), Err(Invalid::NotLabel), "case counts");
        assert_eq!(check_input(d, &c, "ok "), Err(Invalid::NotLabel));
        assert_eq!(check_input(d, &c, ""), Err(Invalid::NotLabel));
    }
}

#[test]
fn whole_numbers_are_in_their_type_s_range() {
    let nwn = || Err(Invalid::NotWholeNumber);
    table(
        PG,
        "smallint",
        ValueKind::Integer,
        &[
            ("-32768", OK),
            ("32767", OK),
            ("+7", OK),
            ("007", OK),
            ("-32769", range("smallint")),
            ("32768", range("smallint")),
            ("", nwn()),
            ("1 ", nwn()),
            ("1.0", nwn()),
            ("1e3", nwn()),
            ("-", nwn()),
            ("\u{ff11}", nwn()),
        ],
    );
    table(PG, "integer", ValueKind::Integer, &[("-2147483648", OK), ("2147483648", range("integer"))]);
    table(
        PG,
        "bigint",
        ValueKind::Integer,
        &[
            ("9223372036854775807", OK),
            ("9223372036854775808", range("bigint")),
            ("99999999999999999999999999999999999999999", range("bigint")),
        ],
    );
    table(PG, "oid", ValueKind::Integer, &[("4294967295", OK), ("-1", range("oid"))]);
    // PostgreSQL reads a leading zero as octal in these types, and in no other type of numbers.
    for (ty, kind) in [("oid", ValueKind::Integer), ("xid", ValueKind::Other), ("xid8", ValueKind::Other)] {
        let octal = || Err(Invalid::Octal { type_name: ty.into() });
        table(PG, ty, kind, &[("0", OK), ("00", OK), ("007", OK), ("70", OK), ("+70", OK)]);
        table(PG, ty, kind, &[("08", octal()), ("010", octal()), ("070", octal()), ("+0070", octal())]);
    }
    table(PG, "integer", ValueKind::Integer, &[("070", OK), ("08", OK)]);
    table(PG, "tid", ValueKind::Other, &[("070", OK)]);
    table(PG, "mydomain", ValueKind::Integer, &[("99999999999999999999", OK), ("x", nwn())]);
    table(MY, "tinyint(1)", ValueKind::Integer, &[("1", OK), ("2", OK), ("-128", OK), ("128", range("tinyint(1)"))]);
    table(MY, "tinyint unsigned", ValueKind::Integer, &[("255", OK), ("256", range("tinyint unsigned"))]);
    table(MY, "tinyint unsigned", ValueKind::Integer, &[("-1", range("tinyint unsigned"))]);
    table(MY, "mediumint", ValueKind::Integer, &[("8388607", OK), ("8388608", range("mediumint"))]);
    table(MY, "int(11)", ValueKind::Integer, &[("-2147483648", OK), ("-2147483649", range("int(11)"))]);
    table(
        MY,
        "int(10) unsigned zerofill",
        ValueKind::Integer,
        &[("0000000042", OK), ("4294967296", range("int(10) unsigned zerofill"))],
    );
    table(
        MY,
        "bigint unsigned",
        ValueKind::Integer,
        &[("18446744073709551615", OK), ("18446744073709551616", range("bigint unsigned"))],
    );
    table(MY, "year", ValueKind::Integer, &[("2024", OK), ("0000", OK), ("1901", OK), ("24", range("year"))]);
    table(MY, "year", ValueKind::Integer, &[("2156", range("year")), ("-2000", range("year"))]);
}

#[test]
fn decimals_fit_their_precision_and_scale() {
    let many = || Err(Invalid::TooManyDigits { precision: 5, scale: 2 });
    for d in [PG, MY] {
        let ty = if matches!(d, Dialect::Postgres) { "numeric(5,2)" } else { "decimal(5,2)" };
        table(
            d,
            ty,
            ValueKind::Decimal,
            &[
                ("123.45", OK),
                ("-123.45", OK),
                ("1.50", OK),
                ("1.230", OK),
                ("000123.4", OK),
                ("0.00", OK),
                ("12", OK),
                ("1234.5", many()),
                ("1.234", many()),
                ("1e2", Err(Invalid::NotNumber)),
                ("1,5", Err(Invalid::NotNumber)),
                ("", Err(Invalid::NotNumber)),
                (".", Err(Invalid::NotNumber)),
            ],
        );
    }
    table(PG, "numeric(5,2)", ValueKind::Decimal, &[("NaN", OK), ("Infinity", Err(Invalid::NotNumber))]);
    table(PG, "numeric", ValueKind::Decimal, &[("NaN", OK), ("Infinity", OK), ("-Infinity", OK), ("1234567.891", OK)]);
    table(
        PG,
        "numeric(3)",
        ValueKind::Decimal,
        &[("999", OK), ("1.5", Err(Invalid::TooManyDigits { precision: 3, scale: 0 }))],
    );
    table(PG, "money", ValueKind::Decimal, &[("$1,000.00", OK)]);
    table(MY, "decimal(10,2)", ValueKind::Decimal, &[("NaN", Err(Invalid::NotNumber))]);
    table(
        MY,
        "decimal(10,2) unsigned",
        ValueKind::Decimal,
        &[("-1.00", range("decimal(10,2) unsigned")), ("-0.00", OK)],
    );
}

#[test]
fn floats_take_exponents_and_postgres_special_values() {
    for d in [PG, MY] {
        table(
            d,
            "double precision",
            ValueKind::Float,
            &[("1.5", OK), ("-0", OK), ("1e+15", OK), ("5e-324", OK), ("3.4028235e+38", OK), (".5", OK)],
        );
        table(d, "double", ValueKind::Float, &[("1e", Err(Invalid::NotNumber)), ("abc", Err(Invalid::NotNumber))]);
    }
    table(
        PG,
        "real",
        ValueKind::Float,
        &[("NaN", OK), ("Infinity", OK), ("-Infinity", OK), ("inf", Err(Invalid::NotNumber))],
    );
    table(MY, "double", ValueKind::Float, &[("NaN", Err(Invalid::NotNumber))]);
}

#[test]
fn booleans_are_true_or_false() {
    table(
        PG,
        "boolean",
        ValueKind::Bool,
        &[
            ("true", OK),
            ("false", OK),
            ("t", Err(Invalid::NotBool)),
            ("yes", Err(Invalid::NotBool)),
            ("TRUE", Err(Invalid::NotBool)),
        ],
    );
}

#[test]
fn dates_are_days_of_the_calendar() {
    let no = || Err(Invalid::NotDate);
    for d in [PG, MY] {
        table(
            d,
            "date",
            ValueKind::Date,
            &[
                ("2024-02-29", OK),
                ("2000-02-29", OK),
                ("2026-02-28", OK),
                ("2026-02-29", no()),
                ("1900-02-29", no()),
                ("2026-04-31", no()),
                ("2026-13-01", no()),
                ("2026-1-05", no()),
                ("2026-01-05 ", no()),
                ("20260105", no()),
                ("", no()),
            ],
        );
    }
    table(
        PG,
        "date",
        ValueKind::Date,
        &[
            ("infinity", OK),
            ("-infinity", OK),
            ("0044-03-15 BC", OK),
            ("0001-02-29 BC", OK),
            ("0002-02-29 BC", no()),
            ("12345-01-01", OK),
            ("0000-01-01", no()),
            ("0000-00-00", no()),
        ],
    );
    table(
        MY,
        "date",
        ValueKind::Date,
        &[("0000-00-00", OK), ("2024-00-15", OK), ("2024-02-00", OK), ("2024-13-00", no())],
    );
    table(MY, "date", ValueKind::Date, &[("infinity", no()), ("0044-03-15 BC", no()), ("12345-01-01", no())]);
}

#[test]
fn times_of_day_keep_their_type_s_digits_and_offset() {
    let no = || Err(Invalid::NotTime);
    table(
        PG,
        "time without time zone",
        ValueKind::Time,
        &[
            ("12:00:00", OK),
            ("23:59:59.999999", OK),
            ("00:00:00.5", OK),
            ("24:00:00", OK),
            ("24:00:01", no()),
            ("12:60:00", no()),
            ("12:00:60", no()),
            ("12:00", no()),
            ("12:00:00.", no()),
            ("12:00:00+09", no()),
            ("12:00:00.1234567", Err(Invalid::TooPrecise { digits: 6 })),
        ],
    );
    table(
        PG,
        "time(2) without time zone",
        ValueKind::Time,
        &[("12:00:00.25", OK), ("12:00:00.250", OK), ("12:00:00.125", Err(Invalid::TooPrecise { digits: 2 }))],
    );
    table(
        PG,
        "time with time zone",
        ValueKind::Time,
        &[
            ("12:00:00+09", OK),
            ("12:00:00.5-03:30", OK),
            ("12:00:00+08:27:52", OK),
            ("12:00:00", no()),
            ("12:00:00+9", no()),
            ("12:00:00+16", no()),
        ],
    );
}

#[test]
fn timestamps_are_shown_with_the_offset_their_type_has() {
    let no = || Err(Invalid::NotTimestamp);
    table(
        PG,
        "timestamp without time zone",
        ValueKind::Timestamp,
        &[
            ("2024-03-15 12:00:00", OK),
            ("2024-03-15 12:00:00.5", OK),
            ("0044-03-15 12:00:00 BC", OK),
            ("infinity", OK),
            ("-infinity", OK),
            ("2024-03-15T12:00:00", no()),
            ("2024-03-15 12:00:00+09", no()),
            ("2026-02-29 12:00:00", no()),
            ("2024-03-15", no()),
        ],
    );
    table(
        PG,
        "timestamp(0) without time zone",
        ValueKind::Timestamp,
        &[("2024-03-15 12:00:00.5", Err(Invalid::TooPrecise { digits: 0 }))],
    );
    table(
        PG,
        "timestamp with time zone",
        ValueKind::TimestampTz,
        &[
            ("2024-03-15 12:00:00+09", OK),
            ("2024-03-15 12:00:00.123456+05:30", OK),
            ("1900-01-01 00:00:00+08:27:52", OK),
            ("0044-03-15 12:00:00+00 BC", OK),
            ("infinity", OK),
            ("2024-03-15 12:00:00", no()),
            ("2024-03-15 12:00:00 +09", no()),
        ],
    );
    table(
        MY,
        "datetime",
        ValueKind::Timestamp,
        &[
            ("2024-03-15 12:00:00", OK),
            ("0000-00-00 00:00:00", OK),
            ("2024-03-15 12:00:00.5", Err(Invalid::TooPrecise { digits: 0 })),
            ("2024-03-15 24:00:00", no()),
            ("infinity", no()),
        ],
    );
    table(MY, "datetime(6)", ValueKind::Timestamp, &[("2024-03-15 12:00:00.500000", OK)]);
    table(
        MY,
        "datetime(3)",
        ValueKind::Timestamp,
        &[("2024-03-15 12:00:00.500", OK), ("2024-03-15 12:00:00.5001", Err(Invalid::TooPrecise { digits: 3 }))],
    );
    table(
        MY,
        "timestamp",
        ValueKind::TimestampTz,
        &[
            ("2024-03-15 12:00:00", OK),
            ("2024-03-15 12:00:00+09:00", no()),
            ("0000-00-00 00:00:00", OK),
            ("0000-00-00 12:00:00", no()),
            ("2024-00-15 12:00:00", no()),
        ],
    );
}

#[test]
fn bytes_are_hexadecimal_as_the_result_shows_them() {
    table(
        PG,
        "bytea",
        ValueKind::Bytes,
        &[
            ("\\x", OK),
            ("\\xdeadbeef", OK),
            ("\\xDEADbeef", OK),
            ("\\xabc", Err(Invalid::NotBytes { form: BytesForm::BackslashX })),
            ("0xab", Err(Invalid::NotBytes { form: BytesForm::BackslashX })),
            ("abc", Err(Invalid::NotBytes { form: BytesForm::BackslashX })),
        ],
    );
    let no = || Err(Invalid::NotBytes { form: BytesForm::ZeroX });
    table(
        MY,
        "varbinary(16)",
        ValueKind::Bytes,
        &[("0x", OK), ("0xDEADBEEF", OK), ("0xab", no()), ("0xABC", no()), ("\\xAB", no()), ("AB", no())],
    );
}

#[test]
fn bits_have_their_column_s_count() {
    table(
        PG,
        "bit(4)",
        ValueKind::Bit,
        &[
            ("0101", OK),
            ("010", Err(Invalid::BitCount { count: 4, exact: true })),
            ("01010", Err(Invalid::BitCount { count: 4, exact: true })),
            ("0102", Err(Invalid::NotBits { form: BitsForm::Digits })),
            ("b'0101'", Err(Invalid::NotBits { form: BitsForm::Digits })),
        ],
    );
    table(
        PG,
        "bit varying(4)",
        ValueKind::Bit,
        &[("", OK), ("01", OK), ("01010", Err(Invalid::BitCount { count: 4, exact: false }))],
    );
    table(PG, "bit varying", ValueKind::Bit, &[("0101010101", OK)]);
    table(
        MY,
        "bit(4)",
        ValueKind::Bit,
        &[
            ("b'0101'", OK),
            ("b'101'", OK),
            ("b'00101'", OK),
            ("b'10101'", Err(Invalid::BitCount { count: 4, exact: false })),
            ("b''", Err(Invalid::NotBits { form: BitsForm::BQuoted })),
            ("0101", Err(Invalid::NotBits { form: BitsForm::BQuoted })),
            ("b'0102'", Err(Invalid::NotBits { form: BitsForm::BQuoted })),
        ],
    );
}

#[test]
fn uuids_are_hexadecimal_groups() {
    table(
        PG,
        "uuid",
        ValueKind::Other,
        &[
            ("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", OK),
            ("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11", OK),
            ("a0eebc999c0b4ef8bb6d6bb9bd380a11", Err(Invalid::NotUuid)),
            ("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1g", Err(Invalid::NotUuid)),
            ("{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}", Err(Invalid::NotUuid)),
        ],
    );
    // Other types are the server's to check.
    table(PG, "inet", ValueKind::Other, &[("not an address", OK)]);
    // MariaDB's comes as text.
    let maria = Dialect::MariaDb(Default::default());
    let uuid = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
    table(maria, "uuid", ValueKind::Text, &[(uuid, OK), ("x", Err(Invalid::NotUuid)), ("", Err(Invalid::NotUuid))]);
    // SQL Server takes braces, and drops what comes after the digits or the braces.
    let digits = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
    let braces = format!("{{{digits}}}");
    let mut cases = vec![(digits.to_string(), OK), (braces.clone(), OK)];
    let no = [format!("{digits}x"), format!("{braces}x"), format!("{digits}}}"), format!("{{{digits}"), String::new()];
    cases.extend(no.map(|t| (t, Err(Invalid::NotUuid))));
    for (text, want) in cases {
        table(Dialect::Mssql, "uniqueidentifier", ValueKind::Other, &[(&text, want)]);
    }
    table(Dialect::Mssql, "xml", ValueKind::Other, &[("x", OK)]);
}

#[test]
fn a_mysql_set_takes_its_labels_as_they_are_written() {
    let ty = r"set('a','B','it''s','c\\d','\u{c9}t\u{e9}')".replace(r"\u{c9}", "\u{c9}").replace(r"\u{e9}", "\u{e9}");
    let written = |l: &str| Err(Invalid::LabelWritten { label: l.into() });
    let no = || Err(Invalid::NotLabel);
    for d in [MY, Dialect::MariaDb(Default::default())] {
        // The server keeps each once, in its own order: the same value.
        for text in ["", "a", "a,it's", "B,a", "a,a", r"c\d", "\u{c9}t\u{e9}"] {
            table(d, &ty, ValueKind::Text, &[(text, OK)]);
        }
        table(
            d,
            &ty,
            ValueKind::Text,
            &[("b", written("B")), ("a,b", written("B")), ("\u{e9}t\u{e9}", written("\u{c9}t\u{e9}"))],
        );
        table(d, &ty, ValueKind::Text, &[("x", no()), ("a,x", no()), ("a, B", no()), ("a,", no())]);
        // Two labels that differ in case, as a binary collation has them.
        table(d, "set('a','A')", ValueKind::Text, &[("a", OK), ("A", OK)]);
        // Not read as a list: the server's to check.
        table(d, "set", ValueKind::Text, &[("x", OK)]);
    }
}

#[test]
fn text_is_no_longer_than_its_column_s_characters() {
    let long = || Err(Invalid::TooLong { max: 3 });
    for (d, ty) in [(PG, "character varying(3)"), (PG, "character(3)"), (MY, "varchar(3)"), (MY, "char(3)")] {
        table(
            d,
            ty,
            ValueKind::Text,
            &[("abc", OK), ("", OK), ("abcd", long()), ("\u{e9}t\u{e9}", OK), ("\u{4e2d}\u{e9}\u{e9}", OK)],
        );
        table(d, ty, ValueKind::Text, &[("\u{e9}t\u{e9}s", long())]);
    }
    table(PG, "text", ValueKind::Text, &[("any length at all", OK)]);
    table(PG, "character varying", ValueKind::Text, &[("any length at all", OK)]);
    table(MY, "tinytext", ValueKind::Text, &[("any", OK)]);
    // PostgreSQL cuts a `name` at 63 bytes.
    let (fits, over) = ("\u{e9}".repeat(31) + "x", "\u{e9}".repeat(32));
    let mut c = column("name", ValueKind::Text, &[]);
    assert_eq!(check_input(PG, &c, &over), OK, "an encoding not known: the server's to check");
    for (encoding, want) in [("UTF8", Err(Invalid::BytesTooLong { max: 63 })), ("LATIN1", OK)] {
        c.column.collation = Some(Collation { name: "C".into(), charset: Some(encoding.into()), deterministic: true });
        assert_eq!(check_input(PG, &c, &fits), OK, "{encoding}");
        assert_eq!(check_input(PG, &c, &over), want, "{encoding}");
    }
}

#[test]
fn json_intervals_and_arrays_are_the_server_s_to_check() {
    table(PG, "jsonb", ValueKind::Json, &[("{not json", OK)]);
    table(PG, "interval", ValueKind::Interval, &[("1 year 2 mons", OK)]);
    table(MY, "time", ValueKind::Interval, &[("-838:59:59", OK)]);
}

#[test]
fn mysql_times_keep_their_columns_digits_of_a_second() {
    let no = || Err(Invalid::NotTime);
    // The forms people type, as the server reads them exactly.
    let common = [
        ("12:30", OK),
        ("12:30:00", OK),
        ("-12:30:00", OK),
        ("9:05", OK),
        ("838:59:59", OK),
        ("-838:59:59", OK),
        ("1 10:00:00", OK),
        ("2 03:15", OK),
        ("00:00:00", OK),
        ("8:3:2", OK),
        ("8:03", OK),
    ];
    table(MY, "time", ValueKind::Interval, &common);
    table(MY, "time(2)", ValueKind::Interval, &common);
    table(
        MY,
        "time",
        ValueKind::Interval,
        &[
            ("12:30:00.5", Err(Invalid::TooPrecise { digits: 0 })),
            ("12:30:00.0", OK),
            ("12", no()),
            ("12:", no()),
            ("12:123", no()),
            ("12:60", no()),
            ("12:30:60", no()),
            ("1234:00:00", no()),
            ("12:30:00:00", no()),
            ("1 100:00:00", no()),
            ("x 10:00:00", no()),
            ("12:30.5", no()),
            ("noon", no()),
            ("", no()),
        ],
    );
    table(
        MY,
        "time(2)",
        ValueKind::Interval,
        &[
            ("17:51:04.77", OK),
            ("17:51:04.770", OK),
            ("17:51:04.777", Err(Invalid::TooPrecise { digits: 2 })),
            ("1 10:00:00.5", OK),
        ],
    );
    table(PG, "integer[]", ValueKind::Array(crate::driver::ArrayElement::Number), &[("{1,2}", OK)]);
}

fn rounded(type_name: &str, stored: &str) -> Result<(), Invalid> {
    Err(Invalid::Rounded { type_name: type_name.into(), stored: stored.into() })
}

#[test]
fn floats_are_taken_only_as_their_type_holds_them() {
    for ty in ["real", "float4", "float(24)"] {
        table(
            PG,
            ty,
            ValueKind::Float,
            &[
                ("0.123456789012", rounded(ty, "0.12345679")),
                ("16777217", rounded(ty, "16777216")),
                ("1e-50", rounded(ty, "0")),
                ("1e39", range(ty)),
                ("0.100000001", rounded(ty, "0.1")),
            ],
        );
    }
    for ty in ["float", "float(10)"] {
        table(MY, ty, ValueKind::Float, &[("0.123456789012", rounded(ty, "0.12345679"))]);
    }
    for (d, ty) in [(PG, "double precision"), (PG, "float8"), (PG, "float(25)"), (MY, "double"), (MY, "real")] {
        table(
            d,
            ty,
            ValueKind::Float,
            &[
                ("0.123456789012", OK),
                ("0.12345678901234567890", rounded(ty, "0.12345678901234568")),
                ("9007199254740993", rounded(ty, "9007199254740992")),
                ("1e309", range(ty)),
            ],
        );
    }
    table(
        MY,
        "double(5,2)",
        ValueKind::Float,
        &[("1.23", OK), ("1.230", OK), ("1.234", rounded("double(5,2)", "1.23")), ("1234", range("double(5,2)"))],
    );
    table(MY, "double unsigned", ValueKind::Float, &[("-1", range("double unsigned")), ("-0", OK), ("1", OK)]);
}

/// What the drivers show for a float (the shortest digits that read back to it; PostgreSQL's
/// in fixed notation in a range of exponents, else `1e+15`) is taken back as it is.
#[test]
fn floats_as_the_result_shows_them_are_taken_back() {
    let real = [
        "0.1",
        "-1.5",
        "-0",
        "0",
        "123456",
        "1.234567e+06",
        "3.4028235e+38",
        "-3.4028235e+38",
        "1.1754944e-38",
        "1e-45",
        "0.0001",
        "1e-05",
        "0.33333334",
        "16777216",
    ];
    for v in real {
        assert_eq!(check_input(PG, &column("real", ValueKind::Float, &[]), v), OK, "real {v}");
    }
    let double = [
        "0.1",
        "0.30000000000000004",
        "123456789012345",
        "1e+15",
        "1.7976931348623157e+308",
        "2.2250738585072014e-308",
        "5e-324",
        "-0",
        "1e-05",
        "3.141592653589793",
    ];
    for v in double {
        assert_eq!(check_input(PG, &column("double precision", ValueKind::Float, &[]), v), OK, "double {v}");
    }
    // MySQL's: a FLOAT to about six digits, a DOUBLE's shortest digits, with `e` and no sign.
    for v in ["3.14159", "3.40282e38", "1e-7", "-1.5"] {
        assert_eq!(check_input(MY, &column("float", ValueKind::Float, &[]), v), OK, "FLOAT {v}");
    }
    for v in ["0.1", "1.7976931348623157e308", "1e-7", "123456789.123"] {
        assert_eq!(check_input(MY, &column("double", ValueKind::Float, &[]), v), OK, "DOUBLE {v}");
    }
}

#[test]
fn mysql_char_columns_drop_trailing_spaces() {
    for ty in ["char(5)", "character(5)"] {
        table(MY, ty, ValueKind::Text, &[("ab ", Err(Invalid::TrailingSpaces)), (" ab", OK), ("ab", OK)]);
    }
    table(MY, "varchar(5)", ValueKind::Text, &[("ab ", OK)]);
}

/// The server fills them up with blanks, so only text that is full says how many it ends in.
#[test]
fn a_type_that_is_filled_up_takes_blanks_at_the_end_only_when_they_fill_it() {
    let short = || Err(Invalid::TrailingSpaces);
    for (d, ty) in [(PG, "character(5)"), (Dialect::Mssql, "nchar(5)"), (Dialect::Mssql, "char(5)")] {
        table(d, ty, ValueKind::Text, &[("ab ", short()), ("ab   ", OK), ("ab", OK), (" ab", OK), (" ", short())]);
        table(d, ty, ValueKind::Text, &[("", OK), ("     ", OK)]);
    }
    // An emoji takes two of the units SQL Server counts.
    table(Dialect::Mssql, "nchar(3)", ValueKind::Text, &[("\u{1f600} ", OK), ("\u{e9} ", short())]);
    for (d, ty) in [(PG, "character varying(5)"), (PG, "text"), (Dialect::Mssql, "nvarchar(5)")] {
        table(d, ty, ValueKind::Text, &[("ab ", OK)]);
    }
}

#[test]
fn mysql_floats_of_fixed_digits_take_back_what_the_server_shows() {
    // DOUBLE(30,20) shows 0.1 with the digits of its binary value.
    let double = column("double(30,20)", ValueKind::Float, &[]);
    for v in ["0.10000000000000000555", "0.1", "0.5", "-0.10000000000000000555"] {
        assert_eq!(check_input(MY, &double, v), OK, "DOUBLE(30,20) {v}");
    }
    let rounded = |stored: &str| Err(Invalid::Rounded { type_name: "double(30,20)".into(), stored: stored.into() });
    // Read as 0.1, which the server shows otherwise.
    assert_eq!(check_input(MY, &double, "0.1000000000000000056"), rounded("0.10000000000000000555"));
    assert_eq!(check_input(MY, &double, "0.100000000000000005551"), rounded("0.10000000000000000555"));
    let float = column("float(20,15)", ValueKind::Float, &[]);
    assert_eq!(check_input(MY, &float, "0.100000001490116"), OK);
    assert!(matches!(check_input(MY, &float, "0.100000001490117"), Err(Invalid::Rounded { .. })));
}

/// A SQL Server text column of `type_name` whose structure names code page `code_page` (`None`:
/// names none, as for a Unicode type).
fn mssql_text(type_name: &str, code_page: Option<&str>) -> TableColumn {
    let mut c = column(type_name, ValueKind::Text, &[]);
    let charset = code_page.map(str::to_string);
    c.column.collation = Some(Collation { name: "Latin1_General_100_CI_AS".into(), charset, deterministic: true });
    c
}

/// SQL Server keeps a `char`, `varchar` or `text` column's text in its collation's code page, and
/// stores a character the code page lacks as `?` or a character like it without a word: a
/// value is taken where the code page gives back each of its characters, else the first it
/// lacks is named. A `_UTF8` collation keeps every character; a code page not known, ASCII
/// alone. `varchar(n)` holds `n` bytes of the code page.
#[test]
fn sql_server_text_is_taken_where_the_columns_code_page_keeps_it() {
    const MS: Dialect = Dialect::Mssql;
    let lacks = |character: char, code_page: u32| Err(Invalid::NotInCodePage { character, code_page });
    let utf8 = mssql_text("varchar(10)", Some("65001"));
    assert_eq!(check_input(MS, &utf8, "caf\u{e9} \u{d55c}"), OK);
    assert_eq!(check_input(MS, &utf8, "\u{1f600}"), OK);
    assert_eq!(check_input(MS, &utf8, "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}"), OK, "ten bytes");
    assert_eq!(check_input(MS, &utf8, "\u{d55c}\u{d55c}\u{d55c}\u{d55c}"), Err(Invalid::TooManyBytes { max: 10 }));
    assert_eq!(check_input(MS, &utf8, "abcdefghijk"), Err(Invalid::TooLong { max: 10 }));
    let latin = mssql_text("varchar(10)", Some("1252"));
    assert_eq!(check_input(MS, &latin, "caf\u{e9} \u{20ac}5"), OK);
    assert_eq!(check_input(MS, &latin, "caf\u{e9} \u{d55c}"), lacks('\u{d55c}', 1252));
    assert_eq!(check_input(MS, &latin, "\u{101}"), lacks('\u{101}', 1252), "best fit: stored as a");
    let korean = mssql_text("varchar(10)", Some("949"));
    assert_eq!(check_input(MS, &korean, "\u{d55c}\u{ae00} ok"), OK);
    assert_eq!(check_input(MS, &korean, "caf\u{e9}"), lacks('\u{e9}', 949), "best fit: stored as e");
    assert_eq!(
        check_input(MS, &korean, "\u{d55c}\u{d55c}\u{d55c}\u{d55c}\u{d55c}a"),
        Err(Invalid::TooManyBytes { max: 10 })
    );
    let fixed = mssql_text("char(4)", Some("949"));
    assert_eq!(check_input(MS, &fixed, "\u{d55c}\u{ae00}"), OK);
    assert_eq!(check_input(MS, &fixed, "\u{d55c} "), Err(Invalid::TrailingSpaces));
    assert_eq!(check_input(MS, &fixed, "\u{d55c}\u{ae00}a"), Err(Invalid::TooManyBytes { max: 4 }));
    let old = mssql_text("text", Some("1252"));
    assert_eq!(check_input(MS, &old, "na\u{ef}ve"), OK);
    assert_eq!(check_input(MS, &old, "\u{d55c}"), lacks('\u{d55c}', 1252));
    // A type of the user's over varchar: by the code page its structure names.
    let alias = mssql_text("code", Some("1252"));
    assert_eq!(check_input(MS, &alias, "caf\u{e9}"), OK);
    assert_eq!(check_input(MS, &alias, "\u{d55c}"), lacks('\u{d55c}', 1252));
    // A code page not known: ASCII alone.
    let unknown = mssql_text("varchar(10)", Some("0"));
    assert_eq!(check_input(MS, &unknown, "plain ~"), OK);
    assert_eq!(check_input(MS, &unknown, "\u{4e2d}"), Err(Invalid::CodePage));
    assert_eq!(check_input(MS, &column("varchar(10)", ValueKind::Text, &[]), "caf\u{e9}"), Err(Invalid::CodePage));
    // What a result shows for a value it could not read, whole or typed on: never stored.
    let wide = column("nvarchar(40)", ValueKind::Text, &[]);
    for shown in ["\u{FFFD}UTF-16:a\u{FFFD}b", "\u{FFFD}UTF-16:a\u{FFFD}bx", "\u{FFFD}0xC9A1"] {
        assert_eq!(check_input(MS, &wide, shown), Err(Invalid::Unread), "{shown}");
        let variant = column("sql_variant", ValueKind::Other, &[]);
        assert_eq!(check_new(MS, &variant, shown), Err(Invalid::Unread), "{shown}");
    }
    for text in ["\u{FFFD}", "a\u{FFFD}b", "UTF-16:a"] {
        assert_eq!(check_input(MS, &wide, text), Ok(()), "{text}");
    }
    // A Unicode type keeps every character.
    let unicode = mssql_text("nvarchar(10)", None);
    assert_eq!(check_input(MS, &unicode, "caf\u{e9} \u{d55c}\u{1f600}"), OK);
}

/// Code pages 936 and 950 (Chinese) and 437 and 850 (DOS) take the characters the server's own
/// conversion gives back, private use included (936's 0xA2E3 is U+E76C there), counted in the
/// bytes the server stores them in: 936's euro sign is the one byte 0x80. A character the server
/// would store as `?` or as another one is refused, naming it: GB18030's U+FE10 in 936, a
/// glyph 437 stores as a control byte.
#[test]
fn sql_server_text_of_the_chinese_and_dos_code_pages_is_taken_as_the_server_keeps_it() {
    const MS: Dialect = Dialect::Mssql;
    let lacks = |character: char, code_page: u32| Err(Invalid::NotInCodePage { character, code_page });
    let zh = mssql_text("varchar(10)", Some("936"));
    assert_eq!(check_input(MS, &zh, "\u{4e2d}\u{6587}\u{20ac}\u{e76c}"), OK, "seven bytes");
    assert_eq!(check_input(MS, &zh, "plain ~"), OK);
    assert_eq!(check_input(MS, &zh, "\u{4e2d}\u{fe10}"), lacks('\u{fe10}', 936));
    assert_eq!(check_input(MS, &zh, "\u{4e2d}".repeat(6).as_str()), Err(Invalid::TooManyBytes { max: 10 }));
    assert_eq!(check_input(MS, &mssql_text("varchar(1)", Some("936")), "\u{20ac}"), OK, "one byte");
    assert_eq!(
        check_input(MS, &mssql_text("varchar(1)", Some("936")), "\u{e76c}"),
        Err(Invalid::TooManyBytes { max: 1 })
    );
    let tw = mssql_text("varchar(10)", Some("950"));
    assert_eq!(check_input(MS, &tw, "\u{f266}\u{2593}"), OK);
    assert_eq!(check_input(MS, &tw, "\u{4e2d}\u{e01}"), lacks('\u{e01}', 950));
    let dos = mssql_text("char(2)", Some("437"));
    assert_eq!(check_input(MS, &dos, "\u{bd}\u{256c}"), OK);
    assert_eq!(check_input(MS, &dos, "\u{2302}"), lacks('\u{2302}', 437), "stored as 0x7F");
    assert_eq!(check_input(MS, &dos, "\u{263a}"), lacks('\u{263a}', 437), "stored as 0x01");
    assert_eq!(check_input(MS, &dos, "\u{bd}\u{bd}\u{bd}"), Err(Invalid::TooLong { max: 2 }));
    let west = mssql_text("text", Some("850"));
    assert_eq!(check_input(MS, &west, "\u{d8}\u{f8}"), OK);
    assert_eq!(check_input(MS, &west, "\u{3b1}"), lacks('\u{3b1}', 850));
    // A type of the user's over varchar: by the code page its structure names.
    let mut alias = mssql_text("zz_code", Some("936"));
    alias.column.base_type = Some("varchar(2)".into());
    assert_eq!(check_input(MS, &alias, "\u{e76c}"), OK);
    assert_eq!(check_input(MS, &alias, "\u{e76c}a"), Err(Invalid::TooManyBytes { max: 2 }));
}

/// A scale below zero keeps tens or hundreds, and one above the precision only small numbers: what
/// PostgreSQL would round is said with what it would store, and what it refuses is out of range.
#[test]
fn a_scale_below_zero_or_above_the_precision_is_checked() {
    const PG: Dialect = Dialect::Postgres;
    let of = |ty: &str| column(ty, ValueKind::Decimal, &[]);
    let mut domain = of("shop.hundreds");
    domain.column.base_type = Some("numeric(5,-2)".into());
    for (c, name) in [(of("numeric(5,-2)"), "numeric(5,-2)"), (domain, "numeric(5,-2)")] {
        let stores = |stored: &str| Err(Invalid::Rounded { type_name: name.into(), stored: stored.into() });
        for text in ["1200", "-1200", "0", "-0", "1200.00", "00100", "9999900", "NaN"] {
            assert_eq!(check_input(PG, &c, text), OK, "{text}");
        }
        for (text, stored) in [
            ("1234.50", "1200"),
            ("49", "0"),
            ("-49", "0"),
            ("50", "100"),
            ("-50", "-100"),
            ("5", "0"),
            ("0.1", "0"),
            ("950", "1000"),
            ("1200.01", "1200"),
            ("9999949", "9999900"),
        ] {
            assert_eq!(check_input(PG, &c, text), stores(stored), "{text}");
        }
        for text in ["9999950", "10000000", "-10000000"] {
            assert_eq!(check_input(PG, &c, text), Err(out_of_range(name)), "{text}");
        }
        assert_eq!(check_input(PG, &c, "Infinity"), Err(Invalid::NotNumber));
        assert!(same_value(PG, &c, "1200.00", "1200"));
    }
    let c = of("numeric(3,5)");
    let stores = |stored: &str| Err(Invalid::Rounded { type_name: "numeric(3,5)".into(), stored: stored.into() });
    for text in ["0", "0.00999", "-0.00999", "0.00001", "0.001", "0.0099900"] {
        assert_eq!(check_input(PG, &c, text), OK, "{text}");
    }
    assert_eq!(check_input(PG, &c, "0.009994"), stores("0.00999"));
    assert_eq!(check_input(PG, &c, "0.000001"), stores("0.00000"));
    for text in ["0.01", "0.009995", "1", "-0.1", "100"] {
        assert_eq!(check_input(PG, &c, text), Err(out_of_range("numeric(3,5)")), "{text}");
    }
}

/// The one character MySQL and MariaDB store as another one.
#[test]
fn a_character_cp932_stores_as_another_is_refused() {
    let mut c = column("varchar(5)", ValueKind::Text, &[]);
    for d in [Dialect::MySql(MySqlMode::default()), Dialect::MariaDb(MySqlMode::default())] {
        for (charset, taken) in [("cp932", false), ("sjis", true), ("utf8mb4", true)] {
            let name = format!("{charset}_bin");
            c.column.collation = Some(Collation { name, charset: Some(charset.into()), deterministic: true });
            let other = Invalid::OtherCharacter { character: '\u{6661}', stored: '\u{6659}', charset: "cp932".into() };
            assert_eq!(check_input(d, &c, "a\u{6661}"), if taken { OK } else { Err(other) }, "{d:?} {charset}");
            assert_eq!(check_input(d, &c, "a\u{6659}"), OK, "{d:?} {charset}");
        }
    }
}

/// Arguments that are not read are not taken for none: such a type is one the app does not judge, so
/// an import asks the server what it stored, or leaves the column out. A cell is left to the server.
#[test]
fn a_type_whose_arguments_are_not_read_is_not_judged_here() {
    use CheckedBy::{App, Nobody, Server};
    let of = |ty: &str, kind| column(ty, kind, &[]);
    let (text, number, moment) = (ValueKind::Text, ValueKind::Decimal, ValueKind::Timestamp);
    for (d, other) in [
        (Dialect::Postgres, Server),
        (Dialect::MySql(MySqlMode::default()), Nobody),
        (Dialect::MariaDb(MySqlMode::default()), Nobody),
        (Dialect::Mssql, Nobody),
    ] {
        let (chars, stamp, dec) = match d {
            Dialect::Postgres => ("character varying", "timestamp{} without time zone", "numeric"),
            Dialect::Mssql => ("varchar", "datetime2{}", "decimal"),
            Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite => ("varchar", "datetime{}", "decimal"),
        };
        let stamp = |args: &str| stamp.replace("{}", args);
        for (ty, kind) in [
            (format!("{chars}(5)"), text),
            (format!("{dec}(5,2)"), number),
            (format!("{dec}(5)"), number),
            (stamp("(3)"), moment),
            (stamp(""), moment),
        ] {
            assert_eq!(checked_by(d, &of(&ty, kind)), App, "{d:?} {ty}");
        }
        for (ty, kind, value) in [
            (format!("{chars}(n)"), text, "abcdefgh"),
            (format!("{chars}(-5)"), text, "abcdefgh"),
            (format!("{chars}(5,6)"), text, "abcdefgh"),
            (format!("{dec}(5,x)"), number, "123456789.123"),
            (format!("{dec}(5,2,1)"), number, "123456789.123"),
            (format!("{dec}(-5)"), number, "123456789.123"),
            (format!("{dec}()"), number, "123456789.123"),
            (stamp("(x)"), moment, "2026-01-02 03:04:05.123456789"),
        ] {
            let c = of(&ty, kind);
            assert_eq!(checked_by(d, &c), other, "{d:?} {ty}");
            assert_eq!(check_input(d, &c, value), OK, "{d:?} {ty}: left to the server");
        }
    }
    assert_eq!(checked_by(Dialect::Mssql, &of("varchar(max)", text)), App);
    let my = Dialect::MySql(MySqlMode::default());
    assert_eq!(checked_by(my, &of("set('a','b')", text)), App);
    assert_eq!(checked_by(my, &of("set(a)", text)), Nobody);
}

/// A column made under `ANSI_PADDING OFF` keeps no space and no zero byte at the end of a value but one
/// alone, and is not filled up: what it would store is said. The same types made with the setting on,
/// and those it does nothing to, take the value.
#[test]
fn sql_server_columns_that_are_not_padded_say_what_they_would_store() {
    const MS: Dialect = Dialect::Mssql;
    let stores = |stored: &str| Err(Invalid::Unpadded { stored: stored.into() });
    let off = |mut c: TableColumn| {
        c.column.unpadded = true;
        c
    };
    let bytes = |ty: &str| off(column(ty, ValueKind::Bytes, &[]));
    for ty in ["varchar(5)", "char(5)"] {
        let c = off(mssql_text(ty, Some("1252")));
        for text in ["ab", " ab", " ", "abcde", "ab\t"] {
            assert_eq!(check_input(MS, &c, text), OK, "{ty} {text:?}");
        }
        assert_eq!(check_input(MS, &c, "ab  "), stores("'ab'"), "{ty}");
        assert_eq!(check_input(MS, &c, "ab   "), stores("'ab'"), "{ty}: as long as the type");
        assert_eq!(check_input(MS, &c, "  "), stores("' '"), "{ty}");
        let empty = if ty == "char(5)" { stores("' '") } else { OK };
        assert_eq!(check_input(MS, &c, ""), empty, "{ty}");
        assert_eq!(check_input(MS, &c, "abcdef"), Err(Invalid::TooLong { max: 5 }), "{ty}");
    }
    assert_eq!(check_input(MS, &mssql_text("varchar(5)", Some("1252")), "ab  "), OK, "padded");
    for ty in ["varbinary(4)", "binary(4)"] {
        let c = bytes(ty);
        for text in ["0x41", "0x00", "0x0041", "0x41004142", "0x10"] {
            assert_eq!(check_input(MS, &c, text), OK, "{ty} {text}");
        }
        assert_eq!(check_input(MS, &c, "0x41000000"), stores("0x41"), "{ty}");
        assert_eq!(check_input(MS, &c, "0x1000"), stores("0x10"), "{ty}");
        assert_eq!(check_input(MS, &c, "0x0000"), stores("0x00"), "{ty}");
        let none = if ty == "binary(4)" { stores("0x00") } else { OK };
        assert_eq!(check_input(MS, &c, "0x"), none, "{ty}");
        assert_eq!(check_input(MS, &c, "0x4142434400"), Err(Invalid::BytesTooLong { max: 4 }), "{ty}");
    }
    // A type of the user's over one of them.
    let mut alias = bytes("zz_code");
    alias.column.base_type = Some("binary(2)".into());
    assert_eq!(check_input(MS, &alias, "0x4100"), stores("0x41"));
}

/// SQL Server's sized types hold `n` of their unit, and the server cuts the rest away under
/// `ANSI_WARNINGS OFF` (and refuses the statement otherwise): `nchar(n)` and `nvarchar(n)` hold
/// `n` UTF-16 code units, two for a character outside the Basic Multilingual Plane; `binary(n)`
/// and `varbinary(n)` hold `n` bytes. A type of the user's is checked as the type it is over;
/// the `(max)` types have no limit.
#[test]
fn sql_server_sized_types_take_no_more_than_their_length() {
    const MS: Dialect = Dialect::Mssql;
    let units = |max: u32| Err(Invalid::TooManyUnits { max });
    let chars = |max: u32| Err(Invalid::TooLong { max });
    let bytes = |max: u32| Err(Invalid::BytesTooLong { max });
    for ty in ["nvarchar(2)", "nchar(2)"] {
        let c = mssql_text(ty, None);
        assert_eq!(check_input(MS, &c, "\u{1f600}a"), units(2), "{ty}: an emoji and a letter");
        assert_eq!(check_input(MS, &c, "a\u{1f600}"), units(2), "{ty}: a letter and an emoji");
        assert_eq!(check_input(MS, &c, "\u{1f600}"), OK, "{ty}: an emoji alone");
        assert_eq!(check_input(MS, &c, "\u{d55c}\u{ae00}"), OK, "{ty}: two characters of the plane");
        assert_eq!(check_input(MS, &c, "abc"), chars(2), "{ty}");
    }
    assert_eq!(check_input(MS, &mssql_text("sysname(128)", None), &"x".repeat(128)), OK);
    assert_eq!(check_input(MS, &mssql_text("sysname(128)", None), &"x".repeat(129)), chars(128));
    for ty in ["nvarchar(max)", "ntext", "xml"] {
        assert_eq!(check_input(MS, &mssql_text(ty, None), &"\u{1f600}".repeat(5000)), OK, "{ty}");
    }
    for ty in ["binary(2)", "varbinary(2)"] {
        let c = column(ty, ValueKind::Bytes, &[]);
        for (text, stored) in [("0x", "0x0000"), ("0x01", "0x0100")] {
            let want = if ty == "binary(2)" { Err(Invalid::Filled { stored: stored.into() }) } else { OK };
            assert_eq!(check_input(MS, &c, text), want, "{ty} {text}");
        }
        assert_eq!(check_input(MS, &c, "0x0102"), OK, "{ty}");
        assert_eq!(check_input(MS, &c, "0x010203"), bytes(2), "{ty}");
        let form = Err(Invalid::NotBytes { form: BytesForm::ZeroX });
        assert_eq!(check_input(MS, &c, "0x01020"), form, "{ty}: the form first");
    }
    let many = format!("0x{}", "AB".repeat(9000));
    assert_eq!(check_input(MS, &column("varbinary(max)", ValueKind::Bytes, &[]), &many), OK);
    assert_eq!(check_input(MS, &column("image", ValueKind::Bytes, &[]), &many), OK);
    // A type of the user's: as the type it is over, which the structure names.
    let over = |mut c: TableColumn, base: &str| {
        c.column.base_type = Some(base.into());
        c
    };
    let short = over(mssql_text("zz_short", None), "nvarchar(2)");
    assert_eq!(check_input(MS, &short, "\u{1f600}a"), units(2));
    assert_eq!(check_input(MS, &short, "\u{1f600}"), OK);
    let fixed = over(mssql_text("zz_pair", None), "nchar(2)");
    assert_eq!(check_input(MS, &fixed, "abc"), chars(2));
    let hash = over(column("zz_hash", ValueKind::Bytes, &[]), "binary(2)");
    assert_eq!(check_input(MS, &hash, "0x010203"), bytes(2));
    assert_eq!(check_input(MS, &hash, "0x0102"), OK);
    let latin = over(mssql_text("zz_code", Some("1252")), "varchar(2)");
    assert_eq!(check_input(MS, &latin, "\u{e9}\u{e9}"), OK);
    assert_eq!(check_input(MS, &latin, "abc"), chars(2));
    assert_eq!(
        check_input(MS, &latin, "\u{d55c}"),
        Err(Invalid::NotInCodePage { character: '\u{d55c}', code_page: 1252 })
    );
    let utf8 = over(mssql_text("zz_code", Some("65001")), "varchar(2)");
    assert_eq!(check_input(MS, &utf8, "\u{e9}\u{e9}"), Err(Invalid::TooManyBytes { max: 2 }));
    let padded = over(mssql_text("zz_flag", Some("1252")), "char(3)");
    assert_eq!(check_input(MS, &padded, "a "), Err(Invalid::TrailingSpaces));
    assert_eq!(check_input(MS, &padded, "a  "), OK, "filled, as the server shows it");
    assert_eq!(check_input(MS, &padded, "a   "), Err(Invalid::TrailingSpaces));
    let long = over(mssql_text("zz_note", None), "nvarchar(max)");
    assert_eq!(check_input(MS, &long, &"\u{1f600}".repeat(5000)), OK);
    for (base, kind, text, want) in [
        ("smallint", ValueKind::Integer, "32768", range("smallint")),
        ("decimal(6,2)", ValueKind::Decimal, "1.239", Err(Invalid::TooManyDigits { precision: 6, scale: 2 })),
        ("decimal(6,2)", ValueKind::Decimal, "1234.50", OK),
        ("datetime2(3)", ValueKind::Timestamp, "2026-01-02 03:04:05.1234", Err(Invalid::TooPrecise { digits: 3 })),
        ("time(0)", ValueKind::Time, "03:04:05.1", Err(Invalid::TooPrecise { digits: 0 })),
        ("real", ValueKind::Float, "0.1", OK),
    ] {
        assert_eq!(check_input(MS, &over(column("zz_own", kind, &[]), base), text), want, "{base} {text}");
        // A PostgreSQL domain the same way.
        if base != "datetime2(3)" && base != "time(0)" {
            assert_eq!(
                check_input(PG, &over(column("zz_own", kind, &[]), base), text),
                want,
                "domain over {base}: {text}"
            );
        }
    }
    let code = over(column("zz_code", ValueKind::Text, &[]), "character varying(3)");
    assert_eq!(check_input(PG, &code, "abcd"), Err(Invalid::TooLong { max: 3 }));
    assert_eq!(check_input(PG, &code, "abc"), OK);
    // Without the type it is over (not read): its length is not known, and left to the server.
    assert_eq!(check_input(MS, &mssql_text("zz_short", None), "\u{1f600}a"), OK);
    assert_eq!(check_input(MS, &column("zz_hash", ValueKind::Bytes, &[]), "0x010203"), OK);
}

/// The UTF-16 count and the byte limit are SQL Server's: the other engines count an `nvarchar`
/// (a synonym of MySQL's) in characters, and take bytes of any length at the cell.
#[test]
fn other_engines_keep_their_own_lengths() {
    let c = column("varbinary(2)", ValueKind::Bytes, &[]);
    assert_eq!(check_input(MY, &c, "0x010203"), Err(Invalid::BytesTooLong { max: 2 }));
    let fixed = column("binary(2)", ValueKind::Bytes, &[]);
    assert_eq!(check_input(MY, &fixed, "0x01"), Err(Invalid::Filled { stored: "0x0100".into() }));
    assert_eq!(check_input(MY, &fixed, "0x0100"), OK);
    assert_eq!(check_input(Dialect::Sqlite, &c, "0x010203"), OK);
    assert_eq!(check_input(PG, &column("bytea", ValueKind::Bytes, &[]), "\\x010203"), OK);
    assert_eq!(check_input(PG, &column("varchar(2)", ValueKind::Text, &[]), "\u{1f600}a"), OK);
    assert_eq!(check_input(MY, &column("varchar(2)", ValueKind::Text, &[]), "\u{1f600}a"), OK);
}

/// Whether each `(typed, read)` is stored as the same value in a column of `type_name` and
/// `kind`.
fn same_table(d: Dialect, type_name: &str, kind: ValueKind, cases: &[(&str, &str, bool)]) {
    let c = column(type_name, kind, &[]);
    for (typed, read, want) in cases {
        assert_eq!(same_value(d, &c, typed, read), *want, "{d:?} {type_name} {typed:?} over {read:?}");
    }
}

#[test]
fn a_number_typed_over_the_same_value_is_the_value_as_read() {
    for d in [PG, MY, Dialect::Mssql] {
        let int = if d == PG { "int4" } else { "int" };
        let whole = [("+5", "5", true), ("007", "7", true), ("-0", "0", true), ("6", "5", false), ("-5", "5", false)];
        same_table(d, int, ValueKind::Integer, &whole);
        let float = if d == PG { "float8" } else { "float" };
        let approx = [("1.50", "1.5", true), ("+1.5", "1.5", true), ("15e-1", "1.5", true), ("-0", "0", false)];
        same_table(d, float, ValueKind::Float, &approx);
        let ty = if d == PG { "numeric(5,2)" } else { "decimal(5,2)" };
        let fixed = [("1.5", "1.50", true), ("+01.50", "1.50", true), ("1.51", "1.50", false), ("-0", "0.00", false)];
        same_table(d, ty, ValueKind::Decimal, &fixed);
    }
    // A `numeric` without a precision keeps the digits typed after the point.
    same_table(
        PG,
        "numeric",
        ValueKind::Decimal,
        &[("1.50", "1.5", false), ("+1.5", "1.5", true), ("01.5", "1.5", true)],
    );
    // MySQL reads a `YEAR` typed as text by its digits: `00` is 2000, `0` is 0.
    same_table(MY, "year", ValueKind::Integer, &[("02024", "2024", false), ("2024", "2024", true)]);
    // SQLite stores a value by what it looks like, in a column of any type.
    same_table(Dialect::Sqlite, "integer", ValueKind::Integer, &[("+5", "5", false)]);
    // Not numbers: text as typed.
    same_table(PG, "text", ValueKind::Text, &[("5", "5", true), ("+5", "5", false)]);
    same_table(PG, "money", ValueKind::Decimal, &[("1.5", "$1.50", false)]);
}

/// What a server would store as another value is said with the value it would store, by the
/// column's type; what the server shows for a value is taken as it is.
#[test]
fn a_value_the_server_would_change_is_told_with_what_it_would_store() {
    const MS: Dialect = Dialect::Mssql;
    let rounded = |ty: &str, stored: &str| Err(Invalid::Rounded { type_name: ty.into(), stored: stored.into() });
    for ty in ["money", "smallmoney"] {
        let cases =
            [("1.23456", rounded(ty, "1.2346")), ("1.2345", OK), ("1.23450", OK), ("x", Err(Invalid::NotNumber))];
        table(MS, ty, ValueKind::Decimal, &cases);
    }
    table(
        MS,
        "datetime",
        ValueKind::Timestamp,
        &[
            ("2026-01-02 03:04:05.001", rounded("datetime", "2026-01-02 03:04:05.000")),
            ("2026-01-02 03:04:05.000", OK),
            ("2026-01-02 03:04:05.003", OK),
            ("2026-01-02 03:04:05.007", OK),
            ("2026-01-02 03:04:05.997", OK),
            ("2026-01-02 03:04:05", OK),
            ("2026-01-02 03:04:05.1234567", Err(Invalid::TooPrecise { digits: 3 })),
            ("9999-12-31 23:59:59.999", range("datetime")),
        ],
    );
    table(
        MS,
        "smalldatetime",
        ValueKind::Timestamp,
        &[("2026-01-02 03:04:45", rounded("smalldatetime", "2026-01-02 03:05:00")), ("2026-01-02 03:04:00", OK)],
    );
    table(MS, "datetime2(7)", ValueKind::Timestamp, &[("2026-01-02 03:04:05.0010001", OK)]);
    let lite = Dialect::Sqlite;
    for ty in ["NUMERIC", "DECIMAL(20,2)"] {
        let cases = [
            ("12345678901234567.89", rounded(ty, "12345678901234568")),
            ("1234567890.12", OK),
            ("1.50", OK),
            ("007", OK),
            ("1e400", range(ty)),
            ("abc", OK),
        ];
        table(lite, ty, ValueKind::Other, &cases);
    }
    let number = Err(Invalid::AsNumber { type_name: "STRING".into(), stored: "123".into() });
    table(lite, "STRING", ValueKind::Other, &[("00123", number), ("123", OK), ("1.5", OK), ("a0123", OK)]);
    let shown = |s: &str| Err(Invalid::AsNumber { type_name: "DATETIME".into(), stored: s.into() });
    for (text, stored) in
        [("1.50", "1.5"), ("+821012345678", "821012345678"), (" 5", "5"), ("12345678901234567.89", "12345678901234568")]
    {
        table(lite, "DATETIME", ValueKind::Other, &[(text, shown(stored))]);
    }
    for text in ["1e300", "1.5e-7", "-7", "2026-01-02 03:04:05"] {
        table(lite, "DATETIME", ValueKind::Other, &[(text, OK)]);
    }
    let year = |text: &str| check_input(MY, &column("year", ValueKind::Integer, &[]), text);
    assert_eq!([year("0"), year("0000"), year("-0"), year("+0")], [OK, OK, range("year"), range("year")]);
    let ms = Dialect::Mssql;
    let small = |stored: &str| Err(Invalid::Rounded { type_name: "float".into(), stored: stored.into() });
    table(
        ms,
        "float",
        ValueKind::Float,
        &[("5e-324", small("0")), ("2.2250738585072014e-308", OK), ("0", OK), ("-0", OK)],
    );
    table(
        ms,
        "real",
        ValueKind::Float,
        &[
            ("1e-7", OK),
            ("1.0000000116860974e-7", OK),
            ("1.00000001e-7", { Err(Invalid::Rounded { type_name: "real".into(), stored: "1e-7".into() }) }),
        ],
    );
    table(lite, "", ValueKind::Other, &[("00123", OK), ("12345678901234567.89", OK)]);
    // `ANY` keeps text in a `STRICT` table only; elsewhere it makes a number of it.
    let as_number = |stored: &str| Err(Invalid::AsNumber { type_name: "ANY".into(), stored: stored.into() });
    table(lite, "ANY", ValueKind::Other, &[("001", as_number("1")), ("1.50", as_number("1.5")), ("1", OK), ("a", OK)]);
    let mut strict = column("ANY", ValueKind::Other, &[]);
    strict.column.base_type = Some(String::new());
    assert_eq!([check_input(lite, &strict, "001"), check_input(lite, &strict, "1.50")], [OK, OK]);
    let twice = |ty: &str| Err(Invalid::KeyTwice { type_name: ty.into(), key: "a".into() });
    let (two, long) = (r#"{"a": 1, "a": 2}"#, "[123456789012345678901234567890]");
    table(PG, "jsonb", ValueKind::Json, &[(two, twice("jsonb")), (long, OK), (r#"{"b":1,  "a":2}"#, OK)]);
    table(PG, "json", ValueKind::Json, &[(two, OK), (long, OK)]);
    let about = Err(Invalid::JsonNumber {
        number: "123456789012345678901234567890".into(),
        stored: "1.23456789012346e29".into(),
    });
    table(MY, "json", ValueKind::Json, &[(two, twice("json")), (long, about), ("[1.50, 1e3]", OK)]);
    let maria = Dialect::MariaDb(MySqlMode::default());
    table(maria, "json", ValueKind::Json, &[(two, OK), (long, OK)]);
    // `money` only where the server said how it writes one.
    let mut money = column("money", ValueKind::Decimal, &[]);
    assert_eq!(check_input(PG, &money, "1.239"), OK, "not known: left to the server");
    money.column.money = Some("$1,234.00".into());
    assert_eq!(check_input(PG, &money, "1.239"), rounded("money", "1.24"));
    for kept in ["1.23", "$1.23", "$1,234.50", "1.230"] {
        assert_eq!(check_input(PG, &money, kept), OK, "{kept}");
    }
}

/// `0` in an `AUTO_INCREMENT` column of a new row is the next number, unless the session's mode
/// keeps it; in a row the table has it is stored, and so is any other number.
#[test]
fn zero_in_an_auto_increment_column_is_told_in_a_new_row_only() {
    const MS: Dialect = Dialect::Mssql;
    let mut c = column("int", ValueKind::Integer, &[]);
    c.column.fill = ColumnFill::AutoIncrement;
    let kept = MySqlMode { no_auto_value_on_zero: true, ..MySqlMode::default() };
    for d in [MY, Dialect::MariaDb(MySqlMode::default())] {
        for zero in ["0", "-0", "+0", "000"] {
            assert_eq!(check_new(d, &c, zero), Err(Invalid::NextNumber), "{zero}");
            assert_eq!(check_input(d, &c, zero), OK, "{zero}: a row the table has");
        }
        assert_eq!(check_new(d, &c, "1"), OK);
        assert_eq!(check_new(d, &c, "x"), Err(Invalid::NotWholeNumber));
        assert_eq!(check_new(d, &column("int", ValueKind::Integer, &[]), "0"), OK, "another column");
    }
    for d in [Dialect::MySql(kept), Dialect::MariaDb(kept), PG, MS, Dialect::Sqlite] {
        assert_eq!(check_new(d, &c, "0"), OK, "{d:?}");
    }
}

#[test]
fn mysql_text_and_bytes_fit_their_type() {
    for (ty, max) in [("tiny", 0xff), ("", 0xffff), ("medium", 0xff_ffff)] {
        let long = || Err(Invalid::BytesTooLong { max });
        let n = max as usize;
        let (fits, over) = (format!("0x{}", "AB".repeat(n)), format!("0x{}", "AB".repeat(n + 1)));
        table(MY, &format!("{ty}blob"), ValueKind::Bytes, &[(&fits, OK), (&over, long())]);
        let ty = format!("{ty}text");
        table(MY, &ty, ValueKind::Text, &[(&"x".repeat(n), OK), (&"x".repeat(n + 1), long())]);
        // Bytes of UTF-8 count where the column keeps it; else a character is a byte at least.
        let mut c = column(&ty, ValueKind::Text, &[]);
        let two = "\u{e9}".repeat(n);
        assert_eq!(check_input(MY, &c, &two), OK, "{ty}: a character set not known");
        for (charset, want) in [("latin1", OK), ("utf8mb4", long())] {
            let name = format!("{charset}_bin");
            c.column.collation = Some(Collation { name, charset: Some(charset.into()), deterministic: true });
            assert_eq!(check_input(MY, &c, &two), want, "{ty} {charset}");
        }
    }
    table(MY, "longtext", ValueKind::Text, &[(&"x".repeat(0x1_0000), OK)]);
}

#[test]
fn what_a_server_would_refuse_is_said_before_it_is_sent() {
    const MS: Dialect = Dialect::Mssql;
    let past = |ty: &str| range(ty);
    let money = |text, want| table(MS, "money", ValueKind::Decimal, &[(text, want)]);
    money("922337203685477.5807", OK);
    money("922337203685477.5808", past("money"));
    money("-922337203685477.5808", OK);
    money("-922337203685477.5809", past("money"));
    money("0", OK);
    money("0.00010", OK);
    money("123456789012345678901234567890123456789", past("money"));
    let small = [("214748.3647", OK), ("214748.3648", past("smallmoney")), ("-214748.3648", OK)];
    table(MS, "smallmoney", ValueKind::Decimal, &small);
    table(MS, "time(0)", ValueKind::Time, &[("23:59:59", OK), ("24:00:00", Err(Invalid::NotTime))]);
    table(PG, "time without time zone", ValueKind::Time, &[("24:00:00", OK)]);
    let digits = Err(Invalid::TooPrecise { digits: 3 });
    let old = [
        ("1753-01-01 00:00:00", OK),
        ("1752-12-31 23:59:59", past("datetime")),
        ("2026-01-02 03:04:05.1000", digits),
        ("2026-01-02 03:04:05.100", OK),
    ];
    table(MS, "datetime", ValueKind::Timestamp, &old);
    let minutes = [
        ("1900-01-01 00:00:00", OK),
        ("1899-12-31 00:00:00", past("smalldatetime")),
        ("2079-06-06 23:59:00", OK),
        ("2079-06-07 00:00:00", past("smalldatetime")),
    ];
    table(MS, "smalldatetime", ValueKind::Timestamp, &minutes);
    let no = || Err(Invalid::NotTimestamp);
    let offsets = [
        ("2026-01-02 03:04:05+14:00", OK),
        ("2026-01-02 03:04:05-14", OK),
        ("2026-01-02 03:04:05+14:01", no()),
        ("2026-01-02 03:04:05+15", no()),
    ];
    table(MS, "datetimeoffset(0)", ValueKind::TimestampTz, &offsets);
    table(MY, "float", ValueKind::Float, &[("3.4e38", OK), ("3.4028235e38", past("float"))]);
    let hours = [("838:59:59", OK), ("839:00:00", past("time")), ("34 22:00:00", OK), ("34 23:00:00", past("time"))];
    table(MY, "time", ValueKind::Interval, &hours);
    for (d, want) in [(PG, Err(Invalid::Nul)), (MY, OK), (MS, OK), (Dialect::Sqlite, OK)] {
        let c = if d == MS { mssql_text("nvarchar(9)", None) } else { column("text", ValueKind::Text, &[]) };
        assert_eq!(check_input(d, &c, "a\0b"), want, "{d:?}");
    }
}

/// MariaDB's catalogue writes how a column is stored in a comment after its type; a `/*` in a label
/// is the label's.
#[test]
fn a_comment_after_a_type_is_no_part_of_its_name() {
    let read = |t: &str| {
        let ty = TypeName::read(t);
        (ty.name, ty.args, ty.unread)
    };
    for (written, plain) in [
        ("varchar(3) /*M!100301 COMPRESSED*/", "varchar(3)"),
        ("text /*M!100301 COMPRESSED*/", "text"),
        ("datetime(3) /* mariadb-5.3 */", "datetime(3)"),
        ("time /* mariadb-5.3 */", "time"),
    ] {
        assert_eq!(read(written), read(plain), "{written}");
    }
    assert_eq!(read("set('/*','*/')").0, "set");
    assert_eq!(read("*/").0, "*/");
}
