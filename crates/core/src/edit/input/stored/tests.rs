use super::*;

#[test]
fn a_number_rounds_half_away_from_zero_as_the_servers_do() {
    // As SQL Server answered for `money`.
    for (typed, stored) in [
        ("1.23456", Some("1.2346")),
        ("-1.23456", Some("-1.2346")),
        ("1.00005", Some("1.0001")),
        ("-1.00005", Some("-1.0001")),
        ("1.00004999", Some("1.0000")),
        ("0.00004", Some("0.0000")),
        ("-0.00004", Some("0.0000")),
        ("9.99995", Some("10.0000")),
        ("999.99995", Some("1000.0000")),
        (".00005", Some("0.0001")),
        ("007.00005", Some("7.0001")),
        ("1.2345", None),
        ("1.23450", None),
        ("1.5", None),
        ("+1.5", None),
        ("5.", None),
        ("12", None),
        ("abc", None),
    ] {
        assert_eq!(rounded(typed, 4).as_deref(), stored, "{typed}");
    }
    assert_eq!(rounded("2.5", 0).as_deref(), Some("3"));
}

#[test]
fn a_datetime_keeps_steps_of_a_third_of_a_hundredth() {
    // Every thousandth: only those that end in 0, 3 or 7 are kept (the live test asks the server).
    for ms in 0..1000 {
        let kept = mssql_datetime("2026-01-02", &format!("03:04:05.{ms:03}"));
        assert_eq!(kept.is_none(), matches!(ms % 10, 0 | 3 | 7), "{ms}");
    }
    let day = |time: &str| mssql_datetime("2026-01-02", time).map(|t| t.unwrap());
    for (time, stored) in [
        ("03:04:05.001", "2026-01-02 03:04:05.000"),
        ("03:04:05.002", "2026-01-02 03:04:05.003"),
        ("03:04:05.004", "2026-01-02 03:04:05.003"),
        ("03:04:05.995", "2026-01-02 03:04:05.997"),
        ("03:04:05.998", "2026-01-02 03:04:05.997"),
        ("03:04:05.999", "2026-01-02 03:04:06.000"),
        ("23:59:59.999", "2026-01-03 00:00:00.000"),
    ] {
        assert_eq!(day(time).as_deref(), Some(stored), "{time}");
    }
    for time in ["03:04:05", "03:04:05.1", "03:04:05.12", "03:04:05.120", "03:04:05.1230000", "03:04:05.997"] {
        assert_eq!(day(time), None, "{time}");
    }
    let at = |date: &str| mssql_datetime(date, "23:59:59.999");
    assert_eq!(at("2024-02-28"), Some(Ok("2024-02-29 00:00:00.000".into())));
    assert_eq!(at("2026-02-28"), Some(Ok("2026-03-01 00:00:00.000".into())));
    assert_eq!(at("2026-12-31"), Some(Ok("2027-01-01 00:00:00.000".into())));
    assert_eq!(at("9999-12-31"), Some(Err(())), "refused by the server");
}

#[test]
fn a_smalldatetime_keeps_minutes() {
    for (time, stored) in [
        ("03:04:05", "2026-12-31 03:04:00"),
        ("03:04:00.5", "2026-12-31 03:04:00"),
        ("03:04:29.998", "2026-12-31 03:04:00"),
        ("03:04:29.999", "2026-12-31 03:05:00"),
        ("03:04:30", "2026-12-31 03:05:00"),
        ("23:59:30", "2027-01-01 00:00:00"),
    ] {
        assert_eq!(mssql_smalldatetime("2026-12-31", time), Some(Ok(stored.into())), "{time}");
    }
    assert_eq!(mssql_smalldatetime("2026-12-31", "03:04:00"), None);
    assert_eq!(mssql_smalldatetime("2026-12-31", "03:04:00.000"), None);
}

#[test]
fn sqlite_shows_a_text_it_made_a_number_of_as_that_number() {
    for (typed, shown) in [
        ("00123", Some("123")),
        ("+821012345678", Some("821012345678")),
        ("1.50", Some("1.5")),
        (" 5\t", Some("5")),
        ("-0.0", Some("0")),
        ("1e5", Some("100000")),
        (".5", Some("0.5")),
        ("5.", Some("5")),
        ("1e300", Some("1e300")),
        ("1.5E-7", Some("1.5e-7")),
        ("9223372036854775807", Some("9223372036854775807")),
        ("9223372036854775808", Some("9.223372036854776e18")),
        ("123", Some("123")),
        ("", None),
        (" ", None),
        ("00-11", None),
        ("0x10", None),
        ("1e", None),
        ("1 2", None),
        ("inf", None),
    ] {
        assert_eq!(sqlite_shown(typed).as_deref(), shown, "{typed}");
    }
}

#[test]
fn json_loses_a_member_of_the_same_name_and_the_digits_a_double_does_not_hold() {
    let twice = |key: &str| Err(Invalid::KeyTwice { type_name: "json".into(), key: key.into() });
    for doubles in [false, true] {
        assert_eq!(json(r#"{"a": 1, "a": 2}"#, "json", doubles), twice("a"));
        assert_eq!(json(r#"[0, {"b": {"a": 1, "c": 2, "a": 1}}]"#, "json", doubles), twice("a"));
        assert_eq!(json(r#"{"a": 1, "\u0061": 2}"#, "json", doubles), twice("a"), "the same name, escaped");
        for kept in [r#"{"a": 1, "A": 2}"#, r#"[{"a": 1}, {"a": 1}]"#, r#"{"a": {"a": 1}}"#, "[]", "null", r#""a""#] {
            assert_eq!(json(kept, "json", doubles), Ok(()), "{kept}");
        }
        assert_eq!(json(r#"{"a": 1, "a": "#, "json", doubles), Ok(()), "not JSON: the server refuses it");
    }
    let number = |n: &str, stored: &str| Err(Invalid::JsonNumber { number: n.into(), stored: stored.into() });
    for (n, stored) in [
        ("123456789012345678901234567890", "1.23456789012346e29"),
        ("18446744073709551616", "1.84467440737096e19"),
        ("0.1000000000000000055", "0.1"),
        ("9007199254740993.0", "9007199254740990"),
    ] {
        assert_eq!(json(&format!("[{n}]"), "json", true), number(n, stored), "{n}");
        assert_eq!(json(&format!("[{n}]"), "jsonb", false), Ok(()), "{n}: jsonb keeps every digit");
    }
    // Kept, or changed by MySQL in the last digit only, which is not said.
    for n in [
        "18446744073709551615",
        "-9223372036854775808",
        "0.1",
        "1.10",
        "1e3",
        "-0",
        "-969221.3102831673",
        "37.56653512345678",
    ] {
        assert_eq!(json(&format!("[{n}]"), "json", true), Ok(()), "{n}");
    }
}

#[test]
fn money_keeps_the_digits_the_server_shows() {
    let us = |s| pg_money("$1,234.00", s);
    for (typed, stored) in [
        ("1.239", Some("1.24")),
        ("$1.239", Some("1.24")),
        ("-1.235", Some("-1.24")),
        ("(1.239)", Some("-1.24")),
        ("$1,234.567", Some("1234.57")),
        ("999.999", Some("1000.00")),
        ("1.2349", Some("1.23")),
        ("1.23", None),
        ("$1.230", None),
        ("$1,234.50", None),
        ("12", None),
        ("", None),
    ] {
        assert_eq!(us(typed).as_deref(), stored, "{typed}");
    }
    // Where the comma is the point, a point stands between the thousands.
    assert_eq!(pg_money("1.234,00 \u{20ac}", "1.239"), None);
    assert_eq!(pg_money("1.234,00 \u{20ac}", "1,239").as_deref(), Some("1,24"));
    // No digits after the point, and three.
    assert_eq!(pg_money("\u{ffe5}1,234", "1.5").as_deref(), Some("2"));
    assert_eq!(pg_money("KD 1,234.000", "1.239"), None);
    // A form this does not read: left to the server.
    for sample in ["", "$1,235.00", "\u{661}\u{662}\u{663}\u{664}", "1234 00"] {
        assert_eq!(pg_money(sample, "1.239"), None, "{sample}");
    }
}

/// Which numbers MySQL may change is told by a rule that says too many, never too few: the live test
/// `mysql_changes_no_json_number_it_was_not_said_of` compares it with a server.
#[test]
fn the_json_numbers_mysql_reads_exactly_are_not_said_to_change() {
    let unsure = |n: &str| match json_unsure(&format!("{{\"a\": [{n}]}}")).as_slice() {
        [] => false,
        [one] => one == n,
        more => panic!("{more:?}"),
    };
    for n in [
        "0",
        "-0",
        "0.1",
        "-1.5",
        "1e22",
        "1e-22",
        "1.5E+3",
        "123456789.123456",
        "18446744073709551615",
        "-9223372036854775808",
        "9007199254740992e1",
        "9007199254740.992",
        "0.0000000000000000000001",
    ] {
        assert!(!unsure(n), "{n}");
    }
    for n in [
        "-969221.3102831673",
        "126.97806930541992",
        "1e23",
        "1e-23",
        "5e-324",
        "1.7976931348623157e308",
        "9007199254740993e1",
        "900719925474.0993",
        "18446744073709551616",
        "-9223372036854775809",
        "1e400",
        // The zeros at the end are read as digits too.
        "0.10000000000000000000",
        "0.00000000000000000000001",
    ] {
        assert!(unsure(n), "{n}");
    }
    assert_eq!(
        json_unsure("{\"1e99\": \"1e99\", \"b\": {\"c\": 1e99, \"d\": [1e98]}}").len(),
        2,
        "keys and text are none"
    );
    assert_eq!(json_unsure("not json 1e99"), Vec::<String>::new());
}

#[test]
fn sqlite_says_the_whole_number_it_keeps_when_it_has_other_digits() {
    assert_eq!(sqlite_number("6.811786198285142e16").as_deref(), Some("68117861982851424"));
    assert_eq!(sqlite_number("-68117861982851420.0").as_deref(), Some("-68117861982851424"));
    for same in ["68117861982851420", "1e18", "1.50", "0", "-0.0", "1e300", "0.1", "1e-7", "9.2e18"] {
        assert_eq!(sqlite_number(same), None, "{same}");
    }
}
