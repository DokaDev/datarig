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
    assert_eq!((head.rows.len(), head.error.map(|e| e.line)), (1, Some(3)));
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
        let options = Options { delimiter: None, header: true, null: None, charset: Charset::ByMark };
        let head = read_head(&path, &options);
        std::fs::remove_file(&path).unwrap();
        let head = head.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!((head.rows.len(), head.width, head.error), (2, 2, None), "{name}");
        assert_eq!(head.rows[0].values[1].as_ref().unwrap().len(), long.len() + 1, "{name}");
    }
}
