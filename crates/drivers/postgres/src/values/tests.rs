use super::*;

fn num(ndigits: i16, weight: i16, sign: u16, dscale: u16, digits: &[i16]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend(ndigits.to_be_bytes());
    v.extend(weight.to_be_bytes());
    v.extend(sign.to_be_bytes());
    v.extend(dscale.to_be_bytes());
    for d in digits {
        v.extend(d.to_be_bytes());
    }
    v
}

#[test]
fn numeric_decoding() {
    assert_eq!(numeric_to_string(&num(2, 0, 0, 2, &[1234, 5000])).unwrap(), "1234.50");
    assert_eq!(numeric_to_string(&num(1, -1, 0, 2, &[100])).unwrap(), "0.01");
    assert_eq!(numeric_to_string(&num(2, 1, 0x4000, 0, &[12, 3456])).unwrap(), "-123456");
    assert_eq!(numeric_to_string(&num(0, 0, 0, 0, &[])).unwrap(), "0");
    assert_eq!(numeric_to_string(&num(0, 0, 0, 2, &[])).unwrap(), "0.00");
    assert_eq!(numeric_to_string(&num(1, 2, 0, 0, &[7])).unwrap(), "700000000");
    assert_eq!(numeric_to_string(&num(1, -2, 0, 6, &[5000])).unwrap(), "0.000050");
    assert_eq!(numeric_to_string(&num(0, 0, 0xC000, 0, &[])).unwrap(), "NaN");
}

#[test]
fn scalar_formats() {
    assert_eq!(format_value(&Type::INT8, &42i64.to_be_bytes(), false), "42");
    assert_eq!(format_value(&Type::BOOL, &[1], false), "true");
    assert_eq!(format_value(&Type::TEXT, "漢字".as_bytes(), false), "漢字");
    assert_eq!(format_value(&Type::JSONB, b"\x01{\"a\":1}", false), "{\"a\":1}");
    assert_eq!(format_value(&Type::BYTEA, &[0xde, 0xad], false), "\\xdead");
    assert_eq!(format_value(&Type::TIME, &3_723_500_000i64.to_be_bytes(), false), "01:02:03.5");
    let mut iv = Vec::new();
    iv.extend(3_600_000_000i64.to_be_bytes());
    iv.extend(2i32.to_be_bytes());
    iv.extend(14i32.to_be_bytes());
    assert_eq!(format_value(&Type::INTERVAL, &iv, false), "1 year 2 mons 2 days 01:00:00");
}

#[test]
fn types_without_a_binary_decoder_are_fetched_as_text() {
    for ty in [Type::INT8, Type::NUMERIC, Type::TIMESTAMPTZ, Type::DATE, Type::JSONB, Type::INT4_ARRAY, Type::TEXT] {
        assert_eq!(format_code(&ty), 1, "{ty}");
    }
    for ty in [
        Type::BIT,
        Type::VARBIT,
        Type::INT4_RANGE,
        Type::INT4MULTI_RANGE,
        Type::POINT,
        Type::LINE,
        Type::BOX,
        Type::CIRCLE,
        Type::POLYGON,
        Type::PATH,
        Type::TS_VECTOR,
        Type::TSQUERY,
        Type::MACADDR,
        Type::MACADDR8,
        Type::MONEY,
        Type::CHAR,
        Type::REGCLASS,
        Type::PG_LSN,
        Type::XML,
        Type::POINT_ARRAY,
        Type::TSTZ_RANGE_ARRAY,
    ] {
        assert_eq!(format_code(&ty), 0, "{ty}");
    }
    // An unknown type (an extension's) is text too, and text is passed on as it is.
    let unknown = Type::new("hstore".into(), 99_999, Kind::Simple, "public".into());
    assert_eq!(format_code(&unknown), 0);
    assert_eq!(format_value(&unknown, b"\"a\"=>\"1\"", true), "\"a\"=>\"1\"");
    assert_eq!(format_value(&Type::BIT, b"1010", true), "1010", "never the binary bytes");
}

/// Only a column read as text whose text may hold a date, a time or an interval is read in the
/// session's settings: ranges and multiranges of them, a composite with such a field, an array
/// of those, and any type the driver cannot tell. Dates and times read in binary, numbers,
/// text, JSON, geometry, ranges of numbers and enums are not.
#[test]
fn only_text_that_may_hold_dates_or_times_is_read_in_the_sessions_settings() {
    for ty in [
        Type::DATE_RANGE,
        Type::TS_RANGE,
        Type::TSTZ_RANGE,
        Type::DATEMULTI_RANGE,
        Type::TSTZMULTI_RANGE,
        Type::TSTZ_RANGE_ARRAY,
        Type::DATEMULTI_RANGE_ARRAY,
        Type::RECORD,
    ] {
        assert!(styled(&ty), "{ty}");
    }
    for ty in [
        Type::DATE,
        Type::TIMESTAMPTZ,
        Type::INTERVAL,
        Type::TIME,
        Type::DATE_ARRAY,
        Type::TIMESTAMPTZ_ARRAY,
        Type::INTERVAL_ARRAY,
        Type::TEXT,
        Type::INT8,
        Type::NUMERIC,
        Type::JSONB,
        Type::UUID,
        Type::INT4_RANGE,
        Type::NUMMULTI_RANGE,
        Type::POINT,
        Type::MONEY,
        Type::BIT,
        Type::TS_VECTOR,
        Type::REGCLASS,
        Type::POINT_ARRAY,
    ] {
        assert!(!styled(&ty), "{ty}");
    }
    let user = |name: &str, kind: Kind| Type::new(name.into(), 90_000, kind, "public".into());
    // A type of an extension's the connection reports as a base type (`citext`, `hstore`) may
    // be a multirange of the database's own: written in the session's settings until its kind
    // is looked up; a pseudo-type (an anonymous `record`) may hold anything.
    // (an anonymous `record`) may hold anything.
    assert!(styled(&user("hstore", Kind::Simple)));
    assert!(styled(&user("citext", Kind::Simple)));
    assert!(styled(&user("anyrecord", Kind::Pseudo)));
    assert!(!styled(&user("mood", Kind::Enum(vec!["sad".into()]))));
    let field = |name: &str, ty: Type| tokio_postgres::types::Field::new(name.into(), ty);
    let dated = user("stay", Kind::Composite(vec![field("guest", Type::TEXT), field("night", Type::DATE)]));
    let plain = user("pair", Kind::Composite(vec![field("a", Type::INT4), field("b", Type::TEXT)]));
    assert!(styled(&dated), "a composite writes its date field in DateStyle");
    // The fields the connection keeps for a composite may be out of date (`ALTER TYPE … ADD
    // ATTRIBUTE d date`): a composite, or an array of one, may hold dates, whatever its fields.
    assert!(styled(&plain));
    assert!(styled(&user("_pair", Kind::Array(plain.clone()))));
    assert!(styled(&user("_stay", Kind::Array(dated.clone()))));
    assert!(styled(&user("stays", Kind::Domain(dated))));
    assert!(styled(&user("stamprange", Kind::Range(Type::TIMESTAMP))));
    assert!(!styled(&user("floatrange", Kind::Range(Type::FLOAT8))));
}

/// What dates a column holds reads through domains, arrays, ranges and multiranges to one kind;
/// a composite that holds some, and a type not known, are not known; what holds none is none.
#[test]
fn what_dates_a_type_holds_reads_through_domains_and_arrays() {
    use datarig_core::driver::{DatePart, Dated};
    let user = |name: &str, kind: Kind| Type::new(name.into(), 90_000, kind, "public".into());
    let d = user("zz_d", Kind::Domain(Type::DATE));
    let dd = user("zz_dd", Kind::Domain(d.clone()));
    for (ty, want) in [
        (Type::DATE, Dated::Of(DatePart::Date)),
        (Type::DATE_RANGE_ARRAY, Dated::Of(DatePart::Date)),
        (Type::TSTZMULTI_RANGE, Dated::Of(DatePart::TimestampTz)),
        (Type::INTERVAL_ARRAY, Dated::Of(DatePart::Interval)),
        (Type::TIMETZ, Dated::Of(DatePart::TimeTz)),
        (d.clone(), Dated::Of(DatePart::Date)),
        (user("_zz_d", Kind::Array(d.clone())), Dated::Of(DatePart::Date)),
        (dd, Dated::Of(DatePart::Date)),
        (user("zz_iv", Kind::Domain(Type::INTERVAL)), Dated::Of(DatePart::Interval)),
        (Type::TEXT, Dated::No),
        (Type::INT4_RANGE, Dated::No),
        (user("mood", Kind::Enum(vec!["a".into()])), Dated::No),
        (user("zz_t", Kind::Domain(Type::TEXT)), Dated::No),
        (user("hstore", Kind::Simple), Dated::Lookup(90_000)),
        (user("_citext", Kind::Array(user("citext", Kind::Simple))), Dated::Lookup(90_000)),
        (Type::RECORD, Dated::Unknown),
    ] {
        assert_eq!(dated(&ty), want, "{ty}");
    }
    let field = |name: &str, ty: Type| tokio_postgres::types::Field::new(name.into(), ty);
    let stay = user("stay", Kind::Composite(vec![field("night", Type::DATE)]));
    assert_eq!(dated(&stay), Dated::Unknown);
    let pair = user("pair", Kind::Composite(vec![field("a", Type::TEXT)]));
    assert_eq!(dated(&pair), Dated::Unknown, "its fields may have changed since they were read");
    assert_eq!(dated(&user("_pair", Kind::Array(pair.clone()))), Dated::Unknown);
    assert_eq!(dated(&user("pairs", Kind::Domain(pair))), Dated::Unknown);
}

#[test]
fn dates_and_timestamps_keep_infinity_bc_and_far_years() {
    let date = |days: i32| format_value(&Type::DATE, &days.to_be_bytes(), false);
    let ts = |micros: i64| format_value(&Type::TIMESTAMP, &micros.to_be_bytes(), false);
    assert_eq!(date(0), "2000-01-01");
    assert_eq!(date(i32::MAX), "infinity");
    assert_eq!(date(i32::MIN), "-infinity");
    // 0044-03-15 BC is year -43; 0001-01-01 BC is year 0.
    assert_eq!(date(-746_117), "0044-03-15 BC");
    assert_eq!(date(-730_485), "0001-01-01 BC");
    assert_eq!(date(-730_119), "0001-01-01");
    assert_eq!(date(2_914_635), "9980-01-01");
    assert_eq!(date(5_000_151), "15689-12-12", "beyond four digits");
    assert_eq!(ts(i64::MAX), "infinity");
    assert_eq!(ts(i64::MIN), "-infinity");
    assert_eq!(ts(-746_117 * 86_400_000_000 + 43_200_500_000), "0044-03-15 12:00:00.5 BC");
    assert_eq!(
        ts(106_751_982 * 86_400_000_000 + 86_399_999_999),
        "294276-12-31 23:59:59.999999",
        "the last day PostgreSQL stores"
    );
    assert_eq!(ts(-1), "1999-12-31 23:59:59.999999");
}

#[test]
fn offsets_and_floats_are_written_as_postgres_writes_them() {
    assert_eq!(fmt_offset(9 * 3600), "+09");
    assert_eq!(fmt_offset(-(3 * 3600 + 1800)), "-03:30");
    assert_eq!(fmt_offset(8 * 3600 + 27 * 60 + 52), "+08:27:52", "local mean time keeps its seconds");
    assert_eq!(fmt_timestamp(0, Some(0)), "2000-01-01 00:00:00+00");
    assert_eq!(fmt_timestamp(-746_117 * 86_400_000_000, Some(0)), "0044-03-15 00:00:00+00 BC");
    assert_eq!(format_value(&Type::FLOAT8, &f64::INFINITY.to_be_bytes(), false), "Infinity");
    assert_eq!(format_value(&Type::FLOAT8, &f64::NEG_INFINITY.to_be_bytes(), false), "-Infinity");
    assert_eq!(format_value(&Type::FLOAT4, &f32::NAN.to_be_bytes(), false), "NaN");
    assert_eq!(format_value(&Type::FLOAT8, &0.1f64.to_be_bytes(), false), "0.1");
}

/// Microseconds since 2000-01-01 00:00:00 UTC of a UTC date and time in the proleptic
/// Gregorian calendar, year 0 being 1 BC (H. Hinnant's `days_from_civil`).
const fn utc(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 - 10_957;
    (((days * 24 + h) * 60 + mi) * 60 + s) * 1_000_000
}

/// How a `timestamptz` is shown when the local time zone is the zone: (zone, instant, text).
/// The offset is the zone's at that instant, local mean time before its first rule and
/// daylight saving included; from 262143-01-01 UTC on, the value is shown in UTC.
const ZONED: &[(&str, i64, &str)] = &[
    ("UTC", utc(2024, 6, 1, 12, 0, 0), "2024-06-01 12:00:00+00"),
    ("UTC", utc(1, 1, 1, 0, 0, 0), "0001-01-01 00:00:00+00"),
    ("UTC", utc(-4713, 11, 24, 0, 0, 0), "4714-11-24 00:00:00+00 BC"),
    ("UTC", utc(294_276, 12, 31, 23, 59, 59) + 999_999, "294276-12-31 23:59:59.999999+00"),
    // Daylight saving: the last instant before each change and the first after it.
    ("America/New_York", utc(2024, 3, 10, 6, 59, 59) + 999_999, "2024-03-10 01:59:59.999999-05"),
    ("America/New_York", utc(2024, 3, 10, 7, 0, 0), "2024-03-10 03:00:00-04"),
    ("America/New_York", utc(2024, 11, 3, 5, 59, 59), "2024-11-03 01:59:59-04"),
    ("America/New_York", utc(2024, 11, 3, 6, 0, 0), "2024-11-03 01:00:00-05"),
    // Local mean time until the zone's first rule (1883-11-18 17:00 UTC), back to the first
    // day PostgreSQL stores.
    ("America/New_York", utc(1883, 11, 18, 16, 59, 59), "1883-11-18 12:03:57-04:56:02"),
    ("America/New_York", utc(1883, 11, 18, 17, 0, 0), "1883-11-18 12:00:00-05"),
    ("America/New_York", utc(1900, 7, 1, 12, 0, 0), "1900-07-01 07:00:00-05"),
    ("America/New_York", utc(1, 1, 1, 0, 0, 0), "0001-12-31 19:03:58-04:56:02 BC"),
    ("America/New_York", utc(-43, 3, 15, 12, 0, 0), "0044-03-15 07:03:58-04:56:02 BC"),
    ("America/New_York", utc(-4713, 11, 24, 0, 0, 0), "4714-11-23 19:03:58-04:56:02 BC"),
    // The rule goes on past year 9999, on the same dates every 400 years.
    ("America/New_York", utc(9999, 7, 1, 12, 0, 0), "9999-07-01 08:00:00-04"),
    ("America/New_York", utc(9999, 12, 31, 23, 0, 0), "9999-12-31 18:00:00-05"),
    ("America/New_York", utc(10_000, 3, 12, 6, 59, 59), "10000-03-12 01:59:59-05"),
    ("America/New_York", utc(10_000, 3, 12, 7, 0, 0), "10000-03-12 03:00:00-04"),
    ("America/New_York", utc(200_000, 7, 1, 12, 0, 0), "200000-07-01 08:00:00-04"),
    // In UTC from 262143-01-01 UTC on.
    ("America/New_York", utc(262_143, 1, 1, 0, 0, 0) - 1, "262142-12-31 18:59:59.999999-05"),
    ("America/New_York", utc(262_143, 1, 1, 0, 0, 0), "262143-01-01 00:00:00+00"),
    ("America/New_York", i64::MAX, "infinity"),
    ("America/New_York", i64::MIN, "-infinity"),
    ("Asia/Seoul", utc(2024, 6, 1, 0, 0, 0), "2024-06-01 09:00:00+09"),
    ("Asia/Seoul", utc(1900, 1, 1, 0, 0, 0), "1900-01-01 08:27:52+08:27:52"),
    ("Asia/Seoul", utc(262_142, 12, 31, 20, 0, 0), "262143-01-01 05:00:00+09"),
    ("America/Sao_Paulo", utc(2024, 6, 1, 12, 0, 0), "2024-06-01 09:00:00-03"),
    ("America/Sao_Paulo", utc(2018, 12, 1, 12, 0, 0), "2018-12-01 10:00:00-02"),
    ("America/Sao_Paulo", utc(1900, 1, 1, 0, 0, 0), "1899-12-31 20:53:32-03:06:28"),
    ("America/Sao_Paulo", utc(10_000, 1, 1, 0, 0, 0), "9999-12-31 21:00:00-03"),
    ("Asia/Kolkata", utc(2024, 6, 1, 0, 0, 0), "2024-06-01 05:30:00+05:30"),
    ("Asia/Kolkata", utc(1943, 1, 1, 0, 0, 0), "1943-01-01 06:30:00+06:30"),
    ("Asia/Kolkata", utc(1900, 1, 1, 0, 0, 0), "1900-01-01 05:21:10+05:21:10"),
    ("Asia/Kolkata", utc(1, 1, 1, 0, 0, 0), "0001-01-01 05:53:28+05:53:28"),
    // Daylight saving of half an hour.
    ("Australia/Lord_Howe", utc(2024, 4, 6, 14, 59, 59), "2024-04-07 01:59:59+11"),
    ("Australia/Lord_Howe", utc(2024, 4, 6, 15, 0, 0), "2024-04-07 01:30:00+10:30"),
    ("Australia/Lord_Howe", utc(2024, 10, 5, 15, 29, 59), "2024-10-06 01:59:59+10:30"),
    ("Australia/Lord_Howe", utc(2024, 10, 5, 15, 30, 0), "2024-10-06 02:30:00+11"),
    ("Australia/Lord_Howe", utc(1900, 1, 1, 0, 0, 0), "1900-01-01 10:00:00+10"),
    ("Australia/Lord_Howe", utc(10_000, 1, 1, 0, 0, 0), "10000-01-01 11:00:00+11"),
    ("Pacific/Chatham", utc(2024, 7, 1, 0, 0, 0), "2024-07-01 12:45:00+12:45"),
    ("Pacific/Chatham", utc(2024, 1, 1, 0, 0, 0), "2024-01-01 13:45:00+13:45"),
    ("Pacific/Chatham", utc(1900, 1, 1, 0, 0, 0), "1900-01-01 12:15:00+12:15"),
    ("Pacific/Chatham", utc(1, 1, 1, 0, 0, 0), "0001-01-01 12:13:48+12:13:48"),
    ("Pacific/Chatham", utc(9999, 12, 31, 12, 0, 0), "10000-01-01 01:45:00+13:45"),
    // An offset west of UTC by less than an hour, and a zone with no local time at first
    // (`-00` in the zone database), shown with offset zero.
    ("Europe/Dublin", utc(1900, 1, 1, 0, 0, 0), "1899-12-31 23:34:39-00:25:21"),
    ("Europe/Dublin", utc(2024, 1, 1, 0, 0, 0), "2024-01-01 00:00:00+00"),
    ("Europe/Dublin", utc(2024, 7, 1, 0, 0, 0), "2024-07-01 01:00:00+01"),
    ("Antarctica/Troll", utc(2000, 1, 1, 0, 0, 0), "2000-01-01 00:00:00+00"),
    ("Antarctica/Troll", utc(2024, 1, 1, 0, 0, 0), "2024-01-01 00:00:00+00"),
    ("Antarctica/Troll", utc(2024, 7, 1, 0, 0, 0), "2024-07-01 02:00:00+02"),
];

/// Set in the child processes of `timestamptz_is_shown_in_the_local_zone`, which print how
/// the local zone shows each instant of [`ZONED`].
const ZONED_CHILD: &str = "DATARIG_TEST_ZONED_CHILD";

/// Each instant of [`ZONED`] as a child process shows it, with `TZ` set to `tz` or unset.
fn shown_with_tz(tz: Option<&str>) -> Vec<String> {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "values::tests::timestamptz_is_shown_in_the_local_zone", "--nocapture"]);
    child.env(ZONED_CHILD, "1");
    match tz {
        Some(tz) => child.env("TZ", tz),
        None => child.env_remove("TZ"),
    };
    let out = child.output().unwrap();
    assert!(out.status.success(), "TZ={tz:?}: {}", String::from_utf8_lossy(&out.stderr));
    let shown: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        // The test harness may write its own text before the first line on the same line.
        .filter_map(|line| line.split_once("zoned\t"))
        .map(|(_, shown)| shown.to_string())
        .collect();
    assert_eq!(shown.len(), ZONED.len(), "TZ={tz:?}");
    shown
}

#[test]
fn timestamptz_is_shown_at_each_zones_offset() {
    for (zone, micros, want) in ZONED {
        let tz = jiff::tz::TimeZone::get(zone).unwrap();
        // Infinity is written before any zone is asked.
        if !matches!(*micros, i64::MAX | i64::MIN) {
            assert_eq!(fmt_timestamptz(*micros, &tz), *want, "{zone}, {micros} microseconds since 2000-01-01 UTC");
        }
    }
}

#[test]
fn timestamptz_is_shown_in_the_local_zone() {
    if std::env::var_os(ZONED_CHILD).is_some() {
        for (_, micros, _) in ZONED {
            println!("zoned\t{}", format_value(&Type::TIMESTAMPTZ, &micros.to_be_bytes(), false));
        }
        return;
    }
    assert_eq!(utc(-43, 3, 15, 0, 0, 0), -746_117 * 86_400_000_000, "0044-03-15 BC, as above");
    let mut zones: Vec<&str> = ZONED.iter().map(|(zone, ..)| *zone).collect();
    zones.dedup();
    for zone in zones {
        let shown = shown_with_tz(Some(zone));
        for ((_, micros, want), got) in ZONED.iter().zip(&shown).filter(|((z, ..), _)| *z == zone) {
            assert_eq!(got, want, "TZ={zone}, {micros} microseconds since 2000-01-01 UTC");
        }
    }
    assert_eq!(shown_with_tz(Some("No/Such_Zone")), shown_with_tz(None), "a TZ that names no zone: the system's zone");
}

#[test]
fn floats_are_the_servers_shortest_text() {
    let f8 = |v: f64| format_value(&Type::FLOAT8, &v.to_be_bytes(), false);
    let f4 = |v: f32| format_value(&Type::FLOAT4, &v.to_be_bytes(), false);
    // What PostgreSQL writes for these (`extra_float_digits = 1`).
    for (v, want) in [
        (f64::MAX, "1.7976931348623157e+308"),
        (-f64::MAX, "-1.7976931348623157e+308"),
        (5e-324, "5e-324"),
        (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
        (1e15, "1e+15"),
        (123456789012345.0, "123456789012345"),
        (1e22, "1e+22"),
        (100.0, "100"),
        (0.1, "0.1"),
        (0.0001, "0.0001"),
        (0.00001, "1e-05"),
        (-1.5e-7, "-1.5e-07"),
        (1.5, "1.5"),
        (0.0, "0"),
        (-0.0, "-0"),
    ] {
        assert_eq!(f8(v), want, "{v:e}");
    }
    for (v, want) in [
        (f32::MAX, "3.4028235e+38"),
        (1e-45, "1e-45"),
        (f32::MIN_POSITIVE, "1.1754944e-38"),
        (123456.0, "123456"),
        (1234567.0, "1.234567e+06"),
        (1e6, "1e+06"),
        (100000.0, "100000"),
        (0.1, "0.1"),
        (0.00001, "1e-05"),
        (-0.0, "-0"),
    ] {
        assert_eq!(f4(v), want, "{v:e}");
    }
}

/// The binary form of an int4 array with `dims` (length, lower bound) and `values`.
fn int4_array(dims: &[(i32, i32)], values: &[Option<i32>]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend((dims.len() as i32).to_be_bytes());
    v.extend(i32::from(values.contains(&None)).to_be_bytes());
    v.extend(23u32.to_be_bytes());
    for (len, lower) in dims {
        v.extend(len.to_be_bytes());
        v.extend(lower.to_be_bytes());
    }
    for x in values {
        match x {
            None => v.extend((-1i32).to_be_bytes()),
            Some(x) => {
                v.extend(4i32.to_be_bytes());
                v.extend(x.to_be_bytes());
            }
        }
    }
    v
}

#[test]
fn arrays_keep_their_dimensions_and_bounds() {
    let arr =
        |dims: &[(i32, i32)], values: &[Option<i32>]| format_value(&Type::INT4_ARRAY, &int4_array(dims, values), false);
    assert_eq!(arr(&[(3, 1)], &[Some(1), None, Some(3)]), "{1,NULL,3}");
    assert_eq!(arr(&[(2, 1), (2, 1)], &[Some(1), Some(2), Some(3), Some(4)]), "{{1,2},{3,4}}");
    assert_eq!(arr(&[(2, 1), (1, 1), (2, 1)], &[Some(1), Some(2), Some(3), Some(4)]), "{{{1,2}},{{3,4}}}");
    assert_eq!(arr(&[(2, 0)], &[Some(7), Some(8)]), "[0:1]={7,8}");
    assert_eq!(arr(&[(1, -2), (2, 1)], &[Some(7), Some(8)]), "[-2:-2][1:2]={{7,8}}");
    assert_eq!(arr(&[], &[]), "{}");
}

/// Every type a column can have here: each built-in type, a domain over each and an array of
/// that domain, and types of a database's own named like built-in ones.
fn every_type() -> Vec<Type> {
    let builtin: Vec<Type> = (0..=u32::from(u16::MAX)).filter_map(Type::from_oid).collect();
    let mut out = builtin.clone();
    for (i, ty) in builtin.into_iter().enumerate() {
        let n = 1_000_000 + 2 * i as u32;
        let domain = Type::new(format!("d{n}"), n, Kind::Domain(ty), "public".into());
        out.push(Type::new(format!("_d{n}"), n + 1, Kind::Array(domain.clone()), "public".into()));
        out.push(domain);
    }
    // A database's own types named like built-in ones, or with their names in theirs: an enum,
    // a composite and a domain (over text, over a number, over a timestamp) of each name, and an
    // array of each.
    let names = [
        "timestamp_kind",
        "My_Timestamp",
        "my_datetime",
        "date",
        "time",
        "timetz",
        "time of day",
        "bool",
        "boolean",
        "json",
        "jsonb",
        "int4",
        "numeric",
        "x[]",
        "mood",
    ];
    let mut n = 2_000_000;
    for name in names {
        for kind in [
            Kind::Enum(vec!["a".into()]),
            Kind::Composite(Vec::new()),
            Kind::Domain(Type::TEXT),
            Kind::Domain(Type::INT4),
            Kind::Domain(Type::TIMESTAMPTZ),
        ] {
            let ty = Type::new(name.into(), n, kind, "public".into());
            out.push(Type::new(format!("_{name}"), n + 1, Kind::Array(ty.clone()), "public".into()));
            out.push(ty);
            n += 2;
        }
    }
    out
}

fn meta_of(ty: &Type) -> datarig_core::driver::ColumnMeta {
    datarig_core::driver::ColumnMeta {
        name: "c".into(),
        type_name: type_display(ty),
        numeric: is_numeric(ty),
        json: is_json(ty),
        kind: value_kind(ty),
        origin: None,
        styled: styled(ty),
        zoned: zoned_in(ty, format_code(ty)),
        dated: dated(ty),
        ascii_whole_only: false,
        undecodable: false,
        may_be_cut: false,
        second_digits: None,
        cells: datarig_core::driver::CellRule::Is(cell_kind(ty)),
    }
}

/// The copy writes every column as it did when it read the type's name: its kind of a column
/// (`Kind::of_column`) is [`export::Kind::of`] over the column's type name and flags.
#[test]
fn the_copy_kind_of_every_type_is_what_its_name_said() {
    use datarig_core::export::Kind as CopyKind;
    for ty in every_type() {
        let m = meta_of(&ty);
        // Bytes, bits and a date alone are kinds of their own, written as text is on PostgreSQL
        // (see the export tests).
        let kind = match CopyKind::of_column(&m) {
            CopyKind::Bytes | CopyKind::Bit | CopyKind::Date => CopyKind::Text,
            k => k,
        };
        assert_eq!(kind, CopyKind::of(&m.type_name, m.numeric, m.json), "{}", m.type_name);
        assert_eq!(m.numeric, m.kind.is_number(), "{}", m.type_name);
        assert_eq!(m.json, m.kind == ValueKind::Json, "{}", m.type_name);
    }
}

/// The chart gives every column the role it gave when it read the type's name: the role from
/// the name (or, when the name says nothing, from the values) equals the role from the kind.
#[test]
fn the_chart_role_of_every_type_is_what_its_name_said() {
    use datarig_core::chart::{Role, TimeKind, roles};
    // The role as the chart told it from the type's name, `None` when it looked at the values.
    let by_name = |m: &datarig_core::driver::ColumnMeta| {
        let t = m.type_name.to_ascii_lowercase();
        if m.json || t.ends_with("[]") {
            Some(Role::Unusable)
        } else if m.numeric {
            Some(Role::Number)
        } else if t.contains("timestamp") || t.contains("datetime") {
            Some(Role::Time(TimeKind::DateTime))
        } else if t == "date" {
            Some(Role::Time(TimeKind::Date))
        } else if t == "time" || t == "timetz" || t.starts_with("time ") {
            Some(Role::Time(TimeKind::Time))
        } else {
            None
        }
    };
    let samples: [Vec<Vec<Option<String>>>; 3] = [
        vec![vec![Some("2024-02-29".into())]],
        vec![vec![Some("2024-02-29 12:00:00".into())]],
        vec![vec![Some("x".into())]],
    ];
    let mut kinds = std::collections::HashSet::new();
    for ty in every_type() {
        let m = meta_of(&ty);
        kinds.insert(m.kind);
        for sample in &samples {
            let from_values = datarig_core::driver::ColumnMeta { kind: ValueKind::Text, ..m.clone() };
            let want = by_name(&m).unwrap_or_else(|| roles(&[from_values], sample)[0]);
            assert_eq!(roles(std::slice::from_ref(&m), sample)[0], want, "{} {sample:?}", m.type_name);
        }
    }
    assert!(kinds.len() >= 15, "the types reach every kind: {kinds:?}");
}

#[test]
fn text_output_is_shown_as_a_result_shows_it_or_not_at_all() {
    assert_eq!(text_as_shown(&Type::BOOL, "t").as_deref(), Some("true"));
    assert_eq!(text_as_shown(&Type::BOOL, "f").as_deref(), Some("false"));
    let alike = [
        (Type::INT2, "-3"),
        (Type::INT4, "42"),
        (Type::INT8, "9007199254740993"),
        (Type::OID, "16384"),
        (Type::NUMERIC, "9.90"),
        (Type::NUMERIC, "NaN"),
        (Type::TEXT, "t"),
        (Type::VARCHAR, "it's"),
        (Type::BPCHAR, "ab  "),
        (Type::NAME, "users"),
        (Type::JSON, r#"{"a":  1}"#),
        (Type::JSONB, r#"{"a": 1}"#),
        (Type::UUID, "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        (Type::INT4_ARRAY, "{1,2,NULL}"),
        (Type::BOOL_ARRAY, "{t,f}"),
        (Type::NUMERIC_ARRAY, "{1.50}"),
        // Read as text by a result too.
        (Type::INT4_RANGE, "[1,5)"),
        (Type::MONEY, "$1.00"),
    ];
    for (ty, v) in alike {
        assert_eq!(text_as_shown(&ty, v).as_deref(), Some(v), "{ty}");
    }
    let unlike = [
        (Type::BOOL, "yes"),
        (Type::TIMESTAMPTZ, "2024-01-01 09:00:00+09"),
        (Type::TIMESTAMP, "01/02/2024 00:00:00"),
        (Type::DATE, "2024-01-01"),
        (Type::TIME, "12:00:00"),
        (Type::TIMETZ, "12:00:00+00"),
        (Type::INTERVAL, "1 day"),
        (Type::FLOAT4, "1.5"),
        (Type::FLOAT8, "0.1"),
        (Type::BYTEA, "\\x00ff"),
        (Type::INET, "10.0.0.1"),
        (Type::CIDR, "10.0.0.0/8"),
        (Type::TEXT_ARRAY, "{a,\"b c\"}"),
        (Type::TIMESTAMPTZ_ARRAY, "{\"2024-01-01 00:00:00+00\"}"),
    ];
    for (ty, v) in unlike {
        assert_eq!(text_as_shown(&ty, v), None, "{ty}");
    }
}

/// What a cell is shown as says no more than the type does: it agrees with the column's kind
/// wherever that tells one, a domain is its base type's, and a type of the database's own named
/// like a built-in one is not taken for it.
#[test]
fn the_shown_kind_of_every_type_follows_its_kind_and_reads_through_domains() {
    use datarig_core::driver::CellKind;
    for ty in every_type() {
        let (shown, kind) = (cell_kind(&ty), CellKind::of_kind(value_kind(&ty)));
        if kind != CellKind::Plain {
            assert_eq!(shown, kind, "{ty}");
        }
        match ty.kind() {
            Kind::Array(_) => assert_eq!(shown, CellKind::Structured, "{ty}"),
            Kind::Domain(base) => assert_eq!(shown, cell_kind(base), "{ty}"),
            Kind::Enum(_) | Kind::Composite(_) => assert_eq!(shown, CellKind::Plain, "{ty}"),
            _ => {}
        }
    }
    for (ty, want) in [
        (Type::UUID, CellKind::Structured),
        (Type::XML, CellKind::Structured),
        (Type::INET, CellKind::Plain),
        (Type::INT4_RANGE, CellKind::Plain),
        (Type::POINT, CellKind::Plain),
    ] {
        assert_eq!(cell_kind(&ty), want, "{ty}");
    }
    let own = Type::new("uuid".into(), 3_000_000, Kind::Enum(vec!["a".into()]), "public".into());
    assert_eq!(cell_kind(&own), CellKind::Plain, "the database's own type named uuid");
}
