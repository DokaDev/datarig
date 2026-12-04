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

/// The rule for `char`, `varchar` and `text` read from SQL Server: a column decoded with a table
/// that agrees with the server's code page (1252, 932, 949, 874, 1250 to 1258) is read whole; one
/// decoded otherwise (936, 950), or with none (437 and 850, sort IDs 32 and 42; a collation not
/// known), is read whole only while all ASCII, so its value with another character is not
/// copied as SQL (as an export or a condition would write it); Unicode types are read whole.
#[test]
fn text_of_a_code_page_not_known_to_agree_is_read_whole_only_in_ascii() {
    use datarig_core::driver::ReadIn;
    use datarig_core::export::{NotWhole, Refused, SqlColumn, sql_cells};
    use datarig_core::sql::dialect::Dialect;
    let k = |lcid: u32, sort: u8| Some(Collation::new(lcid, sort));
    let rows: [(&str, ColumnType, Option<Collation>, bool); 14] = [
        ("1252", ColumnType::BigVarChar, k(0x0409, 0), false),
        ("1252 (SQL collation)", ColumnType::BigVarChar, k(0x0409, 52), false),
        ("932", ColumnType::BigChar, k(0x0411, 0), false),
        ("949", ColumnType::Text, k(0x0412, 0), false),
        ("1250", ColumnType::BigVarChar, k(0x0405, 0), false),
        ("874", ColumnType::BigVarChar, k(0x041e, 0), false),
        ("936", ColumnType::BigVarChar, k(0x0804, 0), true),
        ("936 (Singapore)", ColumnType::BigChar, k(0x1004, 0), true),
        ("950", ColumnType::Text, k(0x0404, 0), true),
        ("437", ColumnType::BigVarChar, k(0x0409, 32), true),
        ("850", ColumnType::BigVarChar, k(0x0409, 42), true),
        ("a collation not known", ColumnType::BigVarChar, k(0x7fff, 0), true),
        ("no collation", ColumnType::BigVarChar, None, true),
        ("nvarchar of 936", ColumnType::NVarchar, k(0x0804, 0), false),
    ];
    for (what, t, collation, only) in rows {
        assert_eq!(ascii_whole_only(t, collation), only, "{what}");
        let col = SqlColumn {
            name: "v",
            type_name: type_of(t).0,
            kind: type_of(t).1,
            auto_increment: false,
            ascii_whole_only: ascii_whole_only(t, collation),
            undecodable: code_page_type(t),
            may_be_cut: false,
        };
        let cells = sql_cells(Dialect::Mssql, &[col], &ReadIn::Unknown, None).expect("judged per value");
        assert_eq!(cells.cell(0, "plain ascii").as_deref(), Ok("plain ascii"), "{what}");
        let other = cells.cell(0, "\u{20ac}");
        match only {
            true => {
                assert_eq!(other, Err(Refused { column: "v".into(), why: NotWhole::NotShownWhole }), "{what}")
            }
            false => assert_eq!(other.as_deref(), Ok("\u{20ac}"), "{what}"),
        }
    }
    // Other types are never marked, whatever collation comes with them.
    assert!(!ascii_whole_only(ColumnType::NChar, k(0x0404, 0)));
    assert!(!ascii_whole_only(ColumnType::NText, k(0x0404, 0)));
    assert!(!ascii_whole_only(ColumnType::Int4, None));
}

/// A value of a `char`, `varchar` or `text` column that the vendored tiberius could not decode
/// comes as its bytes: all ASCII, they are the text (the same characters in every code page, 437
/// and 850 too, which have no table); any other are marked not decoded, never shown as text, and
/// every copy refuses them. A decoded value, NULL and a value of any other type are as before.
#[test]
fn a_value_its_code_page_does_not_decode_is_marked_not_decoded() {
    use datarig_core::driver::{ReadIn, not_decoded_bytes};
    use datarig_core::export::{NotWhole, Refused, SqlColumn, code_page_refused, sql_cells};
    use datarig_core::sql::dialect::Dialect;
    let bytes = |b: &[u8]| ColumnData::Binary(Some(b.to_vec().into()));
    // 949's user-defined area, 437's `é`.
    assert_eq!(code_page_text(&bytes(&[0xC9, 0xA1])).as_deref(), Some("\u{FFFD}0xC9A1"));
    assert_eq!(code_page_text(&bytes(&[0x82])).as_deref(), Some("\u{FFFD}0x82"));
    assert_eq!(code_page_text(&bytes(b"abc")).as_deref(), Some("abc"));
    assert_eq!(code_page_text(&bytes(b"")).as_deref(), Some(""));
    assert_eq!(code_page_text(&ColumnData::Binary(None)), None);
    assert_eq!(code_page_text(&ColumnData::String(Some("\u{ac00}".into()))).as_deref(), Some("\u{ac00}"));
    assert_eq!(code_page_text(&ColumnData::String(None)), None);
    assert_eq!(not_decoded_bytes("\u{FFFD}0xC9A1"), Some("0xC9A1"));
    // Only text in a code page can be not decoded.
    for (t, marked) in [
        (ColumnType::BigVarChar, true),
        (ColumnType::BigChar, true),
        (ColumnType::Text, true),
        (ColumnType::NVarchar, false),
        (ColumnType::NText, false),
        (ColumnType::BigVarBin, false),
    ] {
        assert_eq!(code_page_type(t), marked, "{t:?}");
    }
    // Of 949, a code page whose characters are copied: a value not decoded is refused, the
    // others are copied.
    let col = SqlColumn {
        name: "v",
        type_name: "varchar",
        kind: ValueKind::Text,
        auto_increment: false,
        ascii_whole_only: false,
        undecodable: true,
        may_be_cut: false,
    };
    let cells = sql_cells(Dialect::Mssql, &[col], &ReadIn::Unknown, None).expect("judged per value");
    let refused = Err(Refused { column: "v".into(), why: NotWhole::NotDecoded });
    assert_eq!(cells.cell(0, "\u{FFFD}0xC9A1"), refused);
    assert_eq!(cells.cell(0, "\u{ac00}").as_deref(), Ok("\u{ac00}"));
    assert_eq!(code_page_refused("v", false, true, "\u{FFFD}0xC9A1"), refused.clone().err());
    assert_eq!(code_page_refused("v", false, true, "\u{ac00}"), None);
}

/// Only `(max)` types, `text`, `ntext` and `image` are cut by the session's `TEXTSIZE`, and
/// their columns are marked only while it limits (or may limit) them; a sized type, `xml` and a
/// CLR type never are.
#[test]
fn only_types_textsize_cuts_are_marked_and_only_while_it_limits() {
    use tiberius::Column;
    let col = |t, max| Column::with_max("c".into(), t, max);
    for (t, max, cut) in [
        (ColumnType::BigVarChar, true, true),
        (ColumnType::NVarchar, true, true),
        (ColumnType::BigVarBin, true, true),
        (ColumnType::Text, false, true),
        (ColumnType::NText, false, true),
        (ColumnType::Image, false, true),
        (ColumnType::BigVarChar, false, false),
        (ColumnType::NVarchar, false, false),
        (ColumnType::BigVarBin, false, false),
        (ColumnType::NChar, false, false),
        (ColumnType::Xml, false, false),
        (ColumnType::Udt, false, false),
        (ColumnType::Int4, false, false),
    ] {
        assert_eq!(cut_type(&col(t, max)), cut, "{t:?} max {max}");
        assert_eq!(columns(&[col(t, max)], true)[0].may_be_cut, cut, "{t:?} max {max}");
        assert!(!columns(&[col(t, max)], false)[0].may_be_cut, "{t:?} max {max}: no limit");
    }
}
