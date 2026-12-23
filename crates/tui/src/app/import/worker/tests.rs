use super::*;

fn read(start: &[u8], whole: bool, delimiter: char) -> Head {
    head_as(start, whole, start.len() as u64 + u64::from(!whole), Format { delimiter, ..Format::csv() })
}

#[test]
fn a_row_cut_off_with_the_piece_read_is_not_shown() {
    let all = read(b"a,b\n1,2\n3,4", true, ',');
    assert_eq!((all.rows.len(), all.error), (2, None));
    // The file goes on after this piece: `3,4` may be `3,45`, and `3` a row of fewer values.
    for piece in [&b"a,b\n1,2\n3,4"[..], b"a,b\n1,2\n3", b"a,b\n1,2\n3,\"4"] {
        let head = read(piece, false, ',');
        assert_eq!((head.rows.len(), head.error), (1, None), "{piece:?}");
    }
}

#[test]
fn a_file_that_is_wrong_at_its_start_says_where() {
    let head = read(b"a,b\n1,2\n3\n", true, ',');
    assert!(matches!((head.rows.len(), head.error), (1, Some(Unread::Text(ReadError { line: 3, .. })))));
    assert!(read(b"", true, ',').error.is_some());
}

/// A row longer than the piece the first rows are read from is read whole, in UTF-16 too.
#[test]
fn a_first_row_longer_than_the_first_piece_is_read() {
    let long = "x".repeat(HEAD_BYTES as usize * 2);
    let text = format!("a,b\n1,\"{long}\n\"\n2,y\n");
    let utf16: Vec<u8> = format!("\u{feff}{text}").encode_utf16().flat_map(u16::to_le_bytes).collect();
    for (name, bytes) in [("utf8", text.into_bytes()), ("utf16", utf16)] {
        let path = std::env::temp_dir().join(format!("datarig-head-{}-{name}.csv", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let options = Options { json: false, delimiter: None, header: true, null: None, charset: Charset::ByMark };
        let head = read_head(&path, &options);
        std::fs::remove_file(&path).unwrap();
        let head = head.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!((head.rows.len(), head.width, head.error), (2, 2, None), "{name}");
        let Shown::Text(value) = &head.rows[0][1] else { panic!("{name}") };
        assert_eq!(value.len(), long.len() + 1, "{name}");
    }
}

/// An object, a word or a character that the piece ends in is not wrong: the file goes on. What is wrong
/// before that is said.
#[test]
fn an_object_cut_off_with_the_piece_read_is_not_shown() {
    let head = |start: &[u8], whole: bool| head_json(start, whole, start.len() as u64, Charset::ByMark);
    let text = "[{\"a\":1,\"b\":null}, {\"b\":\"\u{d55c}\",\"c\":true}, {\"d\":12.5}]".as_bytes();
    let all = head(text, true);
    assert_eq!((all.rows.len(), all.width, &all.error), (3, 4, &None));
    assert_eq!(all.layout, Layout::Json(Charset::ByMark, Some(Form::Array)));
    let values = [0, 1, 2, 3].map(|k| all.value(1, k).unwrap().clone());
    let text_of = |t: &str| Shown::Text(t.into());
    assert_eq!(values, [Shown::Missing, text_of("\u{d55c}"), text_of("true"), Shown::Missing]);
    assert_eq!(all.value(0, 1), Some(&Shown::Null));
    for end in 1..text.len() {
        let cut = head(&text[..end], false);
        assert_eq!(cut.error, None, "{end} bytes");
        assert!(cut.rows.len() <= 3 && cut.rows[..] == all.rows[..cut.rows.len()], "{end} bytes");
    }
    let wrong = head(b"[{\"a\":1}, {\"a\":x}, {\"a\"", false);
    assert!(wrong.rows.len() == 1 && matches!(wrong.error, Some(Unread::Json(NotRead { character: 16, .. }))));
}
