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
fn sqlite_keeps_a_whole_number_or_a_double() {
    for (typed, stored) in [
        ("12345678901234567.89", Some("12345678901234568")),
        ("12345678901234567890", Some("1.2345678901234567e19")),
        ("0.1000000000000000055", Some("0.1")),
        ("9223372036854775807", None),
        ("-9223372036854775808", None),
        ("9007199254740993", None),
        ("9007199254740993.0", Some("9007199254740992")),
        ("1.50", None),
        ("0.1", None),
        ("1e3", None),
        ("007", None),
        ("2026-01-02", None),
        ("abc", None),
        ("nan", None),
        ("", None),
    ] {
        assert_eq!(sqlite_number(typed).as_deref(), stored, "{typed}");
    }
    for (typed, stored) in [
        ("00123", Some("123")),
        ("-007", Some("-7")),
        ("1e5", Some("100000")),
        ("00.5", Some("0.5")),
        ("0", None),
        ("0.5", None),
        ("1.50", None),
        ("20260102", None),
        ("00-11", None),
        ("0x10", None),
    ] {
        assert_eq!(sqlite_text(typed).as_deref(), stored, "{typed}");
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
