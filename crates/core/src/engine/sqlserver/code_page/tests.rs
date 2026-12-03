use super::*;

/// The code pages the app takes a table of, by number; any other holds ASCII alone.
#[test]
fn a_code_page_is_known_by_its_number() {
    assert_eq!(CodePage::numbered("65001"), CodePage::Utf8);
    for n in [874, 932, 949, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258] {
        assert_eq!(CodePage::numbered(&n.to_string()).number(), Some(n), "{n}");
    }
    // Chinese (their tables differ from the server's), the DOS code pages (no table), none.
    for n in ["936", "950", "437", "850", "0", "", "cp1252"] {
        assert_eq!(CodePage::numbered(n), CodePage::Ascii, "{n:?}");
        assert_eq!(CodePage::numbered(n).number(), None, "{n:?}");
    }
}

/// A character is kept where the code page holds it; the first one it lacks is named, a
/// character it would write as another (best fit, or Shift_JIS's yen sign as a backslash) too.
#[test]
fn a_code_page_keeps_the_characters_it_holds() {
    let latin = CodePage::numbered("1252");
    assert_eq!(latin.bytes("caf\u{e9} \u{20ac}5"), Ok(7));
    assert_eq!(latin.bytes("\u{101}"), Err('\u{101}'), "a with macron: best fit to a");
    assert_eq!(latin.bytes("caf\u{e9} \u{d55c}\u{ae00}"), Err('\u{d55c}'));
    assert_eq!(latin.bytes("\u{1f600}"), Err('\u{1f600}'));
    let korean = CodePage::numbered("949");
    assert_eq!(korean.bytes("\u{d55c}\u{ae00} ok"), Ok(7));
    assert_eq!(korean.bytes("\u{d55c}\u{e9}"), Err('\u{e9}'));
    let japanese = CodePage::numbered("932");
    assert_eq!(japanese.bytes("\u{65e5}\u{672c}"), Ok(4));
    assert_eq!(japanese.bytes("\u{a5}"), Err('\u{a5}'), "written as the byte of a backslash");
    let greek = CodePage::numbered("1253");
    assert_eq!(greek.bytes("\u{3b1}\u{3b2}"), Ok(2));
    assert_eq!(greek.bytes("\u{f8f9}"), Err('\u{f8f9}'), "a byte the table leaves out");
}

/// UTF-8 keeps every character, each in its bytes; a code page not known keeps ASCII alone.
#[test]
fn utf8_keeps_everything_and_an_unknown_code_page_ascii_alone() {
    assert_eq!(CodePage::Utf8.bytes("\u{e9}\u{d55c}\u{1f600}"), Ok(9));
    assert_eq!(CodePage::Ascii.bytes("plain ~text"), Ok(11));
    assert_eq!(CodePage::Ascii.bytes("caf\u{e9}"), Err('\u{e9}'));
    assert_eq!(CodePage::numbered("936").bytes("\u{4e2d}"), Err('\u{4e2d}'));
}

/// What the driver decodes with one of the tables above (or UTF-8) is read whole; with any other
/// table (936's, 950's, a DOS one) ASCII alone: the same list as for writes.
#[test]
fn text_decoded_with_a_table_of_the_list_is_read_whole() {
    assert_eq!(CodePage::decoded_with(encoding_rs::UTF_8), CodePage::Utf8);
    assert!(CodePage::decoded_with(encoding_rs::UTF_8).read_whole());
    for n in [874, 932, 949, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258] {
        let Some((_, table)) = tables().into_iter().find(|(m, _)| *m == n) else { panic!("{n}") };
        assert_eq!(CodePage::decoded_with(table), CodePage::numbered(&n.to_string()), "{n}");
        assert!(CodePage::decoded_with(table).read_whole(), "{n}");
    }
    for table in [encoding_rs::GB18030, encoding_rs::GBK, encoding_rs::BIG5, encoding_rs::IBM866, encoding_rs::EUC_JP] {
        assert_eq!(CodePage::decoded_with(table), CodePage::Ascii, "{}", table.name());
        assert!(!CodePage::decoded_with(table).read_whole(), "{}", table.name());
    }
    assert!(!CodePage::Ascii.read_whole());
}
