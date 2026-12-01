use super::*;

#[test]
fn decimals_keep_every_digit_of_their_scale() {
    assert_eq!(numeric(Numeric::new_with_scale(12345, 0)), "12345");
    assert_eq!(numeric(Numeric::new_with_scale(-150, 2)), "-1.50");
    assert_eq!(numeric(Numeric::new_with_scale(5, 4)), "0.0005");
    assert_eq!(numeric(Numeric::new_with_scale(-5, 4)), "-0.0005");
    assert_eq!(numeric(Numeric::new_with_scale(9_223_372_036_854_775_807, 4)), "922337203685477.5807");
}

#[test]
fn floats_are_their_shortest_text() {
    assert_eq!(cell(&ColumnData::F64(Some(0.1))).as_deref(), Some("0.1"));
    assert_eq!(cell(&ColumnData::F64(Some(1.0))).as_deref(), Some("1"));
    assert_eq!(cell(&ColumnData::F64(Some(1e300))).as_deref(), Some("1e300"));
    assert_eq!(cell(&ColumnData::F64(Some(-2.5e-10))).as_deref(), Some("-2.5e-10"));
    assert_eq!(cell(&ColumnData::F32(Some(1.5))).as_deref(), Some("1.5"));
}

#[test]
fn dates_and_times_are_the_servers_iso_text() {
    // 2024-02-29 is day 738_944 after 0001-01-01.
    assert_eq!(date(Date::new(738_944)), "2024-02-29");
    assert_eq!(date(Date::new(0)), "0001-01-01");
    assert_eq!(date(Date::new(3_652_058)), "9999-12-31");
    assert_eq!(time(Time::new(863_991_234_567, 7)), "23:59:59.1234567");
    assert_eq!(time(Time::new(3_600, 0)), "01:00:00");
    assert_eq!(datetime2(DateTime2::new(Date::new(0), Time::new(1, 1))), "0001-01-01 00:00:00.1");
    // 1900-01-01 and 1753-01-01 (day -53_690); the 1/300 s ticks rounded as the server does.
    assert_eq!(datetime(DateTime::new(0, 0)), "1900-01-01 00:00:00.000");
    assert_eq!(datetime(DateTime::new(-53_690, 1)), "1753-01-01 00:00:00.003");
    assert_eq!(datetime(DateTime::new(45_349, 45_299 * 300 + 299)), "2024-02-29 12:34:59.997");
    assert_eq!(datetime(DateTime::new(45_349, 2)), "2024-02-29 00:00:00.007");
    assert_eq!(smalldatetime(SmallDateTime::new(45_349, 755)), "2024-02-29 12:35:00");
}

#[test]
fn an_offset_shows_the_local_time_and_the_offset() {
    // 07:04:56.1234567 UTC at +05:30 is 12:34:56.1234567 local.
    let utc = Time::new((7 * 3600 + 4 * 60 + 56) * 10_000_000 + 1_234_567, 7);
    let d = DateTimeOffset::new(DateTime2::new(Date::new(738_944), utc), 330);
    assert_eq!(datetimeoffset(d), "2024-02-29 12:34:56.1234567+05:30");
    // Across midnight backwards: 01:00 UTC at -02:00 is 23:00 the day before.
    let d = DateTimeOffset::new(DateTime2::new(Date::new(738_944), Time::new(3_600, 0)), -120);
    assert_eq!(datetimeoffset(d), "2024-02-28 23:00:00-02:00");
}

#[test]
fn bits_guids_bytes_and_nulls() {
    assert_eq!(cell(&ColumnData::Bit(Some(true))).as_deref(), Some("true"));
    let g = tiberius::Uuid::parse_str("6f9619ff-8b86-d011-b42d-00c04fc964ff").expect("a uuid");
    assert_eq!(cell(&ColumnData::Guid(Some(g))).as_deref(), Some("6F9619FF-8B86-D011-B42D-00C04FC964FF"));
    assert_eq!(cell(&ColumnData::Binary(Some(vec![0, 255].into()))).as_deref(), Some("0x00FF"));
    assert_eq!(cell(&ColumnData::I32(None)), None);
    assert_eq!(cell(&ColumnData::String(None)), None);
}
