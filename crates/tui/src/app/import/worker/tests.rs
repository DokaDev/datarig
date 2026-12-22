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

/// A row longer than the piece the first rows are read from is read whole.
#[test]
fn a_first_row_longer_than_the_first_piece_is_read() {
    let path = std::env::temp_dir().join(format!("datarig-head-{}.csv", std::process::id()));
    let long = "x".repeat(HEAD_BYTES as usize * 2);
    std::fs::write(&path, format!("a,b\n1,\"{long}\n\"\n2,y\n")).unwrap();
    let options = Options { delimiter: None, header: true, null: None };
    let head = read_head(&path, &options);
    std::fs::remove_file(&path).unwrap();
    let head = head.unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((head.rows.len(), head.width, head.error), (2, 2, None));
    assert_eq!(head.rows[0].values[1].as_ref().unwrap().len(), long.len() + 1);
}

#[test]
fn a_gate_stops_or_ends_never_both() {
    let gate = Gate::default();
    assert!(gate.stop() && !gate.end() && gate.stopped());
    assert!(gate.stop(), "asked twice");
    let gate = Gate::default();
    assert!(gate.end() && !gate.stop() && gate.ended());
}
