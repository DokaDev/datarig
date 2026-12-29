use super::*;

#[test]
fn decimals_keep_without_exponent_of_their_scale() {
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
/// that agrees with the server's code page (1252, 932, 949, 874, 1250 to 1258), or of a code page
/// whose table was read from the server (936, 950, 437 and 850, every collation and sort order of
/// them), is read whole; one of a collation not known is read whole only while all ASCII, so its
/// value with another character is not copied as SQL (as an export or a condition would write
/// it); Unicode types are read whole.
#[test]
fn text_of_a_code_page_not_known_to_agree_is_read_whole_only_in_ascii() {
    use datarig_core::driver::ReadIn;
    use datarig_core::export::{NotWhole, Refused, SqlColumn, sql_cells};
    use datarig_core::sql::dialect::Dialect;
    let k = |lcid: u32, sort: u8| Some(Collation::new(lcid, sort));
    let rows: [(&str, ColumnType, Option<Collation>, bool); 30] = [
        ("1252", ColumnType::BigVarChar, k(0x0409, 0), false),
        ("1252 (SQL collation)", ColumnType::BigVarChar, k(0x0409, 52), false),
        ("932", ColumnType::BigChar, k(0x0411, 0), false),
        ("949", ColumnType::Text, k(0x0412, 0), false),
        ("1250", ColumnType::BigVarChar, k(0x0405, 0), false),
        ("874", ColumnType::BigVarChar, k(0x041e, 0), false),
        ("936", ColumnType::BigVarChar, k(0x0804, 0), false),
        ("936 (Singapore)", ColumnType::BigChar, k(0x1004, 0), false),
        ("936 (stroke order)", ColumnType::BigVarChar, k(0x0002_0804, 0), false),
        ("936 (SQL collation)", ColumnType::BigVarChar, k(0x0804, 198), false),
        ("950", ColumnType::Text, k(0x0404, 0), false),
        ("950 (Hong Kong)", ColumnType::BigVarChar, k(0x0c04, 0), false),
        ("950 (Macau)", ColumnType::BigVarChar, k(0x1404, 0), false),
        ("950 (stroke order)", ColumnType::BigVarChar, k(0x0002_1404, 0), false),
        ("950 (bopomofo)", ColumnType::BigVarChar, k(0x0003_0404, 0), false),
        ("950 (SQL collation)", ColumnType::BigVarChar, k(0x0404, 196), false),
        ("437", ColumnType::BigVarChar, k(0x0409, 32), false),
        ("437 (first sort order)", ColumnType::BigVarChar, k(0x0409, 30), false),
        ("437 (last sort order)", ColumnType::Text, k(0x0409, 35), false),
        ("850", ColumnType::BigVarChar, k(0x0409, 42), false),
        ("850 (sort order 40)", ColumnType::BigVarChar, k(0x0409, 40), false),
        ("850 (sort order 45)", ColumnType::BigChar, k(0x0409, 45), false),
        ("850 (sort order 49)", ColumnType::BigVarChar, k(0x0409, 49), false),
        ("850 (sort order 55)", ColumnType::BigVarChar, k(0x0409, 55), false),
        ("850 (sort order 61)", ColumnType::BigVarChar, k(0x0409, 61), false),
        ("sort order 36, of no code page known", ColumnType::BigVarChar, k(0x0409, 36), true),
        ("sort order 62, of no code page known", ColumnType::BigVarChar, k(0x0409, 62), true),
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
/// comes as its bytes: all ASCII, they are the text (the same characters in every code page);
/// any other are decoded with the table read from the server for the column's code page (936,
/// 950, 437, 850), and the bytes it does not define, or of another code page, are marked not
/// decoded, never shown as text, and every copy refuses them. A decoded value, NULL and a value
/// of any other type are as before.
#[test]
fn a_value_its_code_page_does_not_decode_is_marked_not_decoded() {
    use datarig_core::driver::{ReadIn, Undecoded, undecoded};
    use datarig_core::export::{NotWhole, Refused, SqlColumn, code_page_refused, sql_cells};
    use datarig_core::sql::dialect::Dialect;
    let bytes = |b: &[u8]| ColumnData::Binary(Some(b.to_vec().into()));
    // 949's user-defined area, and a byte of a code page not known.
    assert_eq!(code_page_text(&bytes(&[0xC9, 0xA1]), Some(949)).as_deref(), Some("\u{FFFD}0xC9A1"));
    assert_eq!(code_page_text(&bytes(&[0x82]), None).as_deref(), Some("\u{FFFD}0x82"));
    for page in [None, Some(437), Some(936), Some(949)] {
        assert_eq!(code_page_text(&bytes(b"abc"), page).as_deref(), Some("abc"), "{page:?}");
        assert_eq!(code_page_text(&bytes(b""), page).as_deref(), Some(""), "{page:?}");
        assert_eq!(code_page_text(&ColumnData::Binary(None), page), None, "{page:?}");
    }
    let string = |s: &str| ColumnData::String(Some(s.to_string().into()));
    assert_eq!(code_page_text(&string("\u{ac00}"), Some(949)).as_deref(), Some("\u{ac00}"));
    assert_eq!(code_page_text(&ColumnData::String(None), Some(949)), None);
    // The server's tables: 936's 0xA2E3 is private use (not the euro sign), 0x80 the euro sign,
    // in a mixed value too; 437's 0x80 and 0x82, 850's 0x9D and 0x9F.
    let decoded = |b: &[u8], page: u32| code_page_text(&bytes(b), Some(page));
    assert_eq!(decoded(&[0xA2, 0xE3], 936).as_deref(), Some("\u{E76C}"));
    assert_eq!(
        decoded(&[b'a', 0xD6, 0xD0, 0x80, 0xA2, 0xE3, b'z'], 936).as_deref(),
        Some("a\u{4E2D}\u{20AC}\u{E76C}z")
    );
    assert_eq!(decoded(&[0xA4, 0x40], 950).as_deref(), Some("\u{4E00}"));
    assert_eq!(decoded(&[0xF9, 0xFE], 950).as_deref(), Some("\u{2593}"));
    assert_eq!(decoded(&[0x80, 0x82], 437).as_deref(), Some("\u{C7}\u{E9}"));
    assert_eq!(decoded(&[0x9D, 0x9F], 850).as_deref(), Some("\u{D8}\u{192}"));
    // Bytes the server does not define, and a lead byte that ends the value: not decoded.
    assert_eq!(decoded(&[0xA3, 0xC0], 950).as_deref(), Some("\u{FFFD}0xA3C0"));
    assert_eq!(decoded(&[b'a', 0xD6], 936).as_deref(), Some("\u{FFFD}0x61D6"));
    // A code page without a table read from the server is not decoded with another's.
    assert_eq!(decoded(&[0xA2, 0xE3], 949).as_deref(), Some("\u{FFFD}0xA2E3"));
    assert_eq!(undecoded("\u{FFFD}0xC9A1"), Some(Undecoded::Bytes("0xC9A1")));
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

/// The columns of UTF-16 text say that a value of theirs may not be text, and such a value is
/// shown marked; a column of numbers, dates or bytes never says it.
#[test]
fn a_column_of_utf16_text_says_a_value_may_not_be_text() {
    use tiberius::Column;
    let marked = |t| columns(&[Column::new("c".into(), t)], false)[0].undecodable;
    for t in [ColumnType::NVarchar, ColumnType::NChar, ColumnType::NText, ColumnType::Xml, ColumnType::SSVariant] {
        assert!(marked(t), "{t:?}");
    }
    for t in [ColumnType::Int4, ColumnType::Datetime2, ColumnType::BigVarBin, ColumnType::Guid, ColumnType::Udt] {
        assert!(!marked(t), "{t:?}");
    }
    let half = ColumnData::InvalidUtf16(vec![0x61, 0, 0x3D, 0xD8].into());
    assert_eq!(cell(&half).as_deref(), Some("\u{FFFD}UTF-16:a\u{FFFD}"));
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

/// A column of a time type says the digits of a second it declares; no other column does.
#[test]
fn a_time_column_says_its_declared_precision() {
    use tiberius::Column;
    for t in [ColumnType::Timen, ColumnType::Datetime2, ColumnType::DatetimeOffsetn] {
        for scale in 0..=7 {
            let column = Column::with_time_scale("c".into(), t, scale);
            assert_eq!(columns(&[column], false)[0].second_digits, Some(scale), "{t:?}");
        }
    }
    for t in [ColumnType::Datetime, ColumnType::Datetime4, ColumnType::Daten, ColumnType::SSVariant] {
        assert_eq!(columns(&[Column::new("c".into(), t)], false)[0].second_digits, None, "{t:?}");
    }
}

/// Text held in a `sql_variant` that is not all ASCII comes as its bytes with the value's own
/// collation, and is decoded as a column of that collation is: 936, 950, 437 and 850 with the
/// tables read from the server (936's 0xA2E3 the private-use U+E76C, not the euro sign), the
/// code pages whose tables agree with the library's (1252, 932, 949), UTF-8 (a collation with
/// that flag, which the server sends only here), and bytes neither defines,
/// or of a code page not known, marked not decoded, never other characters. A `sql_variant`
/// column may so hold a value not decoded, which every copy refuses.
#[test]
fn text_held_in_a_sql_variant_is_decoded_with_its_own_collation() {
    use datarig_core::export::{NotWhole, Refused, code_page_refused};
    let v = |lcid: u32, sort: u8, b: &[u8]| {
        let shown = cell(&ColumnData::VariantText(Collation::new(lcid, sort), b.to_vec().into()));
        shown.expect("a value")
    };
    let cases: [(&str, u32, u8, &[u8], &str); 19] = [
        ("936", 0x0804, 0, &[0xA2, 0xE3], "\u{E76C}"),
        ("936, mixed", 0x0804, 0, &[b'a', 0xD6, 0xD0, 0x80], "a\u{4E2D}\u{20AC}"),
        ("936 (SQL collation)", 0x0804, 198, &[0xA2, 0xE3], "\u{E76C}"),
        ("950", 0x0404, 0, &[0x8E, 0x69], "\u{E33A}"),
        ("950, box drawing", 0x0404, 0, &[0xF9, 0xFE], "\u{2593}"),
        ("950, a pair the server does not define", 0x0404, 0, &[0xA3, 0xC0], "\u{FFFD}0xA3C0"),
        ("936, a lead byte last", 0x0804, 0, &[b'a', 0xD6], "\u{FFFD}0x61D6"),
        ("437", 0x0409, 32, &[0x80, 0x82], "\u{C7}\u{E9}"),
        ("850", 0x0409, 42, &[0x9D, 0x9F], "\u{D8}\u{192}"),
        ("1252", 0x0409, 0, &[0xE9, 0x80], "\u{E9}\u{20AC}"),
        ("1252 (SQL collation)", 0x0409, 52, &[0xE9], "\u{E9}"),
        ("932", 0x0411, 0, &[0x93, 0xFA], "\u{65E5}"),
        ("949", 0x0412, 0, &[0xB0, 0xA1], "\u{AC00}"),
        ("949, its user-defined area", 0x0412, 0, &[0xC9, 0xA1], "\u{FFFD}0xC9A1"),
        ("UTF-8 (the collation's flag)", 0x0400_0409, 0, &[0xED, 0x95, 0x9C, 0xC3, 0xA9], "\u{D55C}\u{E9}"),
        ("UTF-8 of a Korean locale", 0x0400_0412, 0, &[0xED, 0x95, 0x9C], "\u{D55C}"),
        ("UTF-8, bytes it does not define", 0x0400_0409, 0, &[0xED, 0x95], "\u{FFFD}0xED95"),
        ("a collation not known", 0x7fff, 0, &[0xE9], "\u{FFFD}0xE9"),
        ("a sort order of no code page known", 0x0409, 36, &[0xE9], "\u{FFFD}0xE9"),
    ];
    for (what, lcid, sort, bytes, shown) in cases {
        assert_eq!(v(lcid, sort, bytes), shown, "{what}");
    }
    // Text the library decodes itself, NULL and other values held in a `sql_variant` are as before.
    assert_eq!(cell(&ColumnData::String(Some("ab".into()))).as_deref(), Some("ab"));
    assert_eq!(cell(&ColumnData::String(None)), None);
    assert_eq!(cell(&ColumnData::I32(Some(7))).as_deref(), Some("7"));
    // A `sql_variant` column may hold a value not decoded; a text copy refuses only such a value.
    let column = tiberius::Column::new("v".into(), ColumnType::SSVariant);
    let meta = &columns(&[column], false)[0];
    assert!(meta.undecodable && !meta.ascii_whole_only);
    let refused = Refused { column: "v".into(), why: NotWhole::NotDecoded };
    assert_eq!(code_page_refused("v", meta.ascii_whole_only, meta.undecodable, "\u{FFFD}0xA3C0"), Some(refused));
    assert_eq!(code_page_refused("v", meta.ascii_whole_only, meta.undecodable, "\u{E76C}"), None);
    assert_eq!(code_page_refused("v", meta.ascii_whole_only, meta.undecodable, "0xA3C0"), None);
}
