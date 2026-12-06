use super::*;

/// The code pages the app takes a table of, by number; any other holds ASCII alone.
#[test]
fn a_code_page_is_known_by_its_number() {
    assert_eq!(CodePage::numbered("65001"), CodePage::Utf8);
    for n in [874, 932, 949, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258] {
        assert_eq!(CodePage::numbered(&n.to_string()).number(), Some(n), "{n}");
    }
    // Chinese and the DOS code pages: the tables read from the server.
    for n in [936, 950, 437, 850] {
        let page = CodePage::numbered(&n.to_string());
        assert!(matches!(page, CodePage::Server(m, _) if m == n), "{n}: {page:?}");
        assert_eq!(page.number(), Some(n), "{n}");
        assert!(page.read_whole(), "{n}");
    }
    for n in ["0", "", "cp1252", "1200"] {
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
    assert_eq!(CodePage::numbered("0").bytes("\u{4e2d}"), Err('\u{4e2d}'));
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

/// The table read from the server for code page `n`.
fn server(n: u32) -> &'static ServerTable {
    server_table(n).unwrap_or_else(|| panic!("a table of {n}"))
}

/// Every byte sequence a table can define: each byte from 0x80 up, and each pair of a lead byte
/// (0x81 to 0xFE) and a trail byte (0x40 to 0xFE).
fn sequences() -> impl Iterator<Item = Vec<u8>> {
    let singles = (0x80..=0xFF_u8).map(|b| vec![b]);
    singles.chain((0x81..=0xFE_u8).flat_map(|lead| (0x40..=0xFE_u8).map(move |trail| vec![lead, trail])))
}

/// Each character outside ASCII a table reads from one sequence, with the fewest bytes it is
/// read from.
fn shortest(table: &ServerTable) -> std::collections::HashMap<char, usize> {
    let mut shortest = std::collections::HashMap::new();
    for bytes in sequences() {
        let Some(text) = table.decode(&bytes) else { continue };
        let mut chars = text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { continue };
        if !c.is_ascii() {
            let n = shortest.entry(c).or_insert(bytes.len());
            *n = (*n).min(bytes.len());
        }
    }
    shortest
}

/// The characters of the plane outside ASCII that a code page keeps.
fn kept(page: CodePage) -> usize {
    (0x80..=0xFFFF_u32).filter_map(char::from_u32).filter(|c| page.bytes(&c.to_string()).is_ok()).count()
}

/// Text is read left to right: ASCII as itself, a lead byte with the next byte as its pair. A
/// byte or a pair the server defines no character for, and a lead byte that ends the text, read
/// as nothing: the server holds `?` there.
#[test]
fn a_server_table_reads_bytes_as_the_server_does() {
    let zh = server(936);
    assert_eq!(zh.decode(b"plain ~"), Some("plain ~".into()));
    assert_eq!(zh.decode(&[]), Some(String::new()));
    assert_eq!(zh.decode(&[0xD6, 0xD0]), Some("\u{4e2d}".into()));
    assert_eq!(zh.decode(&[0x61, 0xD6, 0xD0, 0x80, 0x62]), Some("a\u{4e2d}\u{20ac}b".into()));
    assert_eq!(zh.decode(&[0xA2, 0xE3]), Some("\u{e76c}".into()), "private use, not the euro sign");
    assert_eq!(zh.decode(&[0xA8, 0xBC]), Some("\u{e7c7}".into()));
    assert_eq!(zh.decode(&[0x80]), Some("\u{20ac}".into()), "one byte");
    assert_eq!(zh.decode(&[0xFF]), Some("\u{f8f5}".into()));
    assert_eq!(zh.decode(&[0x61, 0xD6]), None, "a lead byte last");
    assert_eq!(zh.decode(&[0xD6, 0x30]), None, "a trail byte below 0x40");
    assert_eq!(zh.decode(&[0xD6, 0xFF]), None, "a trail byte above 0xFE");
    let tw = server(950);
    assert_eq!(tw.decode(&[0xA4, 0xA4]), Some("\u{4e2d}".into()));
    assert_eq!(tw.decode(&[0xA4, 0x61]), Some("\u{5140}".into()));
    assert_eq!(tw.decode(&[0x8E, 0x69]), Some("\u{e33a}".into()), "a user-defined area: private use");
    assert_eq!(tw.decode(&[0xC6, 0xA1]), Some("\u{f6b1}".into()));
    assert_eq!(tw.decode(&[0xF9, 0xFE]), Some("\u{2593}".into()));
    for trail in 0xC0..=0xE0 {
        assert_eq!(tw.decode(&[0xA3, trail]), None, "0xA3{trail:02X}: undefined");
    }
    let dos = server(437);
    assert_eq!(dos.decode(&[0x80, 0x41, 0xAB, 0xFF]), Some("\u{c7}A\u{bd}\u{a0}".into()), "no pairs");
    assert_eq!(dos.decode(&[0x01, 0x7F]), Some("\u{1}\u{7f}".into()), "controls, not the DOS glyphs");
    let west = server(850);
    assert_eq!(west.decode(&[0x9D, 0x9B, 0x9F]), Some("\u{d8}\u{f8}\u{192}".into()));
}

/// Every byte from 0x80 up is a character in 437 and 850; ASCII below.
#[test]
fn the_dos_code_pages_read_every_byte() {
    for n in [437, 850] {
        let table = server(n);
        for b in 0..=0xFF_u8 {
            let text = table.decode(&[b]).unwrap_or_else(|| panic!("{n}: 0x{b:02X}"));
            assert_eq!(text.chars().count(), 1, "{n}: 0x{b:02X}");
            assert_eq!(b < 0x80, text == char::from(b).to_string(), "{n}: 0x{b:02X} is {text:?}");
        }
        assert_eq!(kept(CodePage::numbered(&n.to_string())), 128, "{n}");
    }
}

/// What the server reads differently from the Encoding Standard's tables (the driver's decoding
/// before), counted per byte sequence: 936's 101 characters GB18030 remaps from private use
/// (0xA2E3 is U+E76C on the server, the euro sign there) and its 0xFF, which GB18030 does not
/// decode; 950's 5059 other characters (its user-defined areas are private use on the server),
/// the 1161 sequences Big5 does not decode, and the 33 it decodes that the server defines no
/// character for (0xA3C0 to 0xA3E0).
#[test]
fn the_server_tables_differ_from_the_encoding_standard_where_the_server_does() {
    for (n, standard, other, not_decoded, undefined) in
        [(936, encoding_rs::GB18030, 101, 1, 0), (950, encoding_rs::BIG5, 5059, 1161, 33)]
    {
        let table = server(n);
        let (mut others, mut not_decodeds, mut undefineds) = (Vec::new(), 0, Vec::new());
        for bytes in sequences() {
            let theirs = standard.decode_without_bom_handling_and_without_replacement(&bytes).map(|t| t.into_owned());
            match (table.decode(&bytes), theirs) {
                (Some(ours), Some(theirs)) if ours != theirs => others.push((bytes, ours, theirs)),
                (Some(_), None) => not_decodeds += 1,
                (None, Some(theirs)) => undefineds.push((bytes, theirs)),
                _ => {}
            }
        }
        assert_eq!(others.len(), other, "{n}: {others:X?}");
        assert_eq!(not_decodeds, not_decoded, "{n}");
        assert_eq!(undefineds.len(), undefined, "{n}: {undefineds:X?}");
        let (page, held) = (CodePage::numbered(&n.to_string()), shortest(table));
        for (bytes, ours, theirs) in &others {
            // The server's character is kept; the other one only where the server reads it too.
            assert!(page.bytes(ours).is_ok(), "{n}: {bytes:X?} {ours:?}");
            let elsewhere = theirs.chars().all(|c| held.contains_key(&c));
            assert_eq!(page.bytes(theirs).is_ok(), elsewhere, "{n}: {bytes:X?} {theirs:?}");
        }
    }
    let zh = server(936);
    assert_eq!(zh.decode(&[0xA2, 0xE3]), Some("\u{e76c}".into()));
    assert_eq!(encoding_rs::GB18030.decode_without_bom_handling(&[0xA2, 0xE3]).0, "\u{20ac}");
}

/// A character is taken where the table holds it, in the bytes the table reads it from (936's
/// euro sign is one byte, 0x80); the first character it lacks is named. Glyphs the server
/// writes as control bytes in 437 (`\u{263a}` as 0x01, `\u{2302}` as 0x7F) read back as the
/// controls, so they are refused.
#[test]
fn a_server_table_keeps_the_characters_it_reads() {
    let zh = CodePage::numbered("936");
    assert_eq!(zh.bytes("\u{4e2d}\u{20ac}\u{e76c}"), Ok(5));
    assert_eq!(zh.bytes("ab\u{20ac}"), Ok(3));
    assert_eq!(zh.bytes("\u{f8f5}"), Ok(1));
    assert_eq!(zh.bytes("\u{4e2d}\u{fe10}"), Err('\u{fe10}'), "GB18030's, not the server's");
    assert_eq!(zh.bytes("\u{1e3f}"), Err('\u{1e3f}'));
    assert_eq!(zh.bytes("\u{1f600}"), Err('\u{1f600}'));
    let tw = CodePage::numbered("950");
    assert_eq!(tw.bytes("\u{f266}\u{2593}"), Ok(4));
    assert_eq!(tw.bytes("\u{4e2d}\u{5140}"), Ok(4));
    assert_eq!(tw.bytes("\u{e01}"), Err('\u{e01}'));
    let dos = CodePage::numbered("437");
    assert_eq!(dos.bytes("\u{bd}\u{256c}\u{c7}"), Ok(3));
    assert_eq!(dos.bytes("\u{2302}"), Err('\u{2302}'));
    assert_eq!(dos.bytes("\u{263a}"), Err('\u{263a}'));
    let west = CodePage::numbered("850");
    assert_eq!(west.bytes("\u{d8}\u{f8}"), Ok(2));
    assert_eq!(west.bytes("\u{192}\u{d7}"), Ok(2), "0x9F and 0x9E");
    assert_eq!(west.bytes("\u{3b1}"), Err('\u{3b1}'), "437's 0xE0, 850's is \u{d3}");
    // As many characters as the server keeps: every one the table reads, outside ASCII.
    assert_eq!(kept(zh), 23_942);
    assert_eq!(kept(tw), 19_712);
}

/// Each character a table reads is taken back, in the fewest bytes it is read from; no other
/// character outside ASCII is.
#[test]
fn what_a_server_table_reads_is_taken_back() {
    for n in [936, 950, 437, 850] {
        let (page, held) = (CodePage::numbered(&n.to_string()), shortest(server(n)));
        for c in (0x80..=0xFFFF_u32).filter_map(char::from_u32) {
            let want = held.get(&c).copied().ok_or(c);
            assert_eq!(page.bytes(&c.to_string()), want, "{n}: {c:?}");
        }
        assert_eq!(page.bytes("\u{1f600}"), Err('\u{1f600}'), "{n}: outside the plane");
    }
}
