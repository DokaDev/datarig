use super::*;
use crate::import::{Format, ReadError, Reader, Row};
use std::io::{Cursor, Read};

/// Gives `.1` bytes at a time.
struct Slow(Cursor<Vec<u8>>, usize);

impl Read for Slow {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.1.min(buf.len());
        self.0.read(&mut buf[..n])
    }
}

fn read(bytes: &[u8], step: usize, charset: Charset) -> Result<Vec<Vec<String>>, ReadError> {
    let input = Slow(Cursor::new(bytes.to_vec()), step);
    let reader = Reader::new(input, Format { header: false, charset, ..Format::csv() })?;
    reader.map(|r| r.map(|r: Row| r.values.into_iter().map(Option::unwrap_or_default).collect())).collect()
}

#[test]
fn every_old_encoding_reads_what_it_writes_wherever_the_pieces_end() {
    let text = |s: Script| match s {
        Script::Korean => "\u{ac00}\u{b098},\u{ba39}\u{b290}\u{b77c} \u{b620}\u{bc29}\u{ac01}\u{d558}",
        Script::Japanese => "\u{65e5}\u{672c}\u{8a9e},\u{8868}\u{30bd}\u{80fd} \u{ff76}",
        Script::SimplifiedChinese => "\u{4e2d}\u{6587},\u{20ac} \u{9555}",
        Script::TraditionalChinese => "\u{4e2d}\u{6587},\u{8a31}\u{529f}\u{84cb}",
        Script::WesternEuropean => "caf\u{e9},\u{fc}\u{df} \u{f1}",
        Script::CentralEuropean => "\u{159}e\u{10d},\u{17c}\u{f3}\u{142}w",
        Script::Cyrillic => "\u{41f}\u{440}\u{438},\u{44f}\u{447}",
        Script::Greek => "\u{3b1}\u{3b2},\u{3ac}\u{3c9}",
        Script::Turkish => "\u{131}\u{15f},\u{11f}\u{130}",
        Script::Hebrew => "\u{5d0}\u{5d1},\u{5ea}",
        Script::Arabic => "\u{627}\u{628},\u{64a}",
        Script::Baltic => "\u{105}\u{10d},\u{17e}",
        Script::Vietnamese => "\u{111}\u{1b0},\u{1a1}",
        Script::Thai => "\u{e01}\u{e32},\u{e44}\u{e17}\u{e22}",
    };
    for (encoding, name, script) in CHOICES {
        let text = text(script);
        let (bytes, _, lost) = encoding.encode(text);
        assert!(!lost, "{name}");
        assert_eq!(Charset::Old(encoding).name(), Some(name));
        for step in [1, 2, 3, 64] {
            let rows = read(&bytes, step, Charset::Old(encoding)).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(rows, [text.split(',').collect::<Vec<_>>()], "{name}, {step} bytes at a time");
        }
    }
}

/// The second byte of a character may be a quote's, a backslash's or a delimiter's: it is none.
#[test]
fn bytes_inside_a_character_are_no_delimiter() {
    // U+8868 is 95 5C and U+30DD is 83 7C, in which 5C is a backslash and 7C the delimiter.
    let input = Cursor::new(b"\x95\x5c|\x83\x7c".to_vec());
    let format = Format { delimiter: '|', header: false, charset: Charset::Old(e::SHIFT_JIS), ..Format::csv() };
    let row = Reader::new(input, format).unwrap().next().unwrap().unwrap();
    assert_eq!(row.values, [Some("\u{8868}".to_string()), Some("\u{30dd}".to_string())]);
}

#[test]
fn bytes_that_mean_nothing_are_refused_with_their_line() {
    let cases: [(&e::Encoding, &[u8]); 7] = [
        // A lead byte without its second, in the file and at its end.
        (e::EUC_KR, b"a\nb\nc\xc0 d\n"),
        (e::EUC_KR, b"a\nb\nc\xb0"),
        (e::SHIFT_JIS, b"a\nb\nc\x81"),
        // Bytes the code page does not use, and ones for characters of one's own.
        (e::WINDOWS_1252, b"a\nb\nc\x81d\n"),
        (e::SHIFT_JIS, b"a\nb\n\xf0\x40\n"),
        (e::WINDOWS_1253, b"a\nb\n\xaa\n"),
        (e::GB18030, b"a\nb\n\xff\n"),
    ];
    for (encoding, bytes) in cases {
        let charset = Charset::Old(encoding);
        for step in [1, 64] {
            let got = read(bytes, step, charset);
            assert_eq!(got, Err(ReadError { line: 3, why: Why::NotIn(charset) }), "{} {bytes:?}", encoding.name());
        }
    }
}

#[test]
fn utf_16_without_its_mark_is_read_when_it_is_chosen() {
    let units = "a,\u{ac00}\n\u{1f600},b".encode_utf16();
    let want = Ok(vec![vec!["a".to_string(), "\u{ac00}".into()], vec!["\u{1f600}".into(), "b".into()]]);
    let le: Vec<u8> = units.clone().flat_map(u16::to_le_bytes).collect();
    let be: Vec<u8> = units.flat_map(u16::to_be_bytes).collect();
    assert_eq!(read(&le, 1, Charset::Utf16Le), want);
    assert_eq!(read(&be, 1, Charset::Utf16Be), want);
    // With its own mark too, which is no character of the first name.
    assert_eq!(read(&[b"\xff\xfe", &le[..]].concat(), 1, Charset::Utf16Le), want);
    // Half a character: the encoding was chosen, so nothing is said of a mark. By the mark it is the file's.
    let half = [&b"a\0\n\0"[..], b"\x00\xd8b\0"].concat();
    let refused = |why| Err(ReadError { line: 2, why });
    assert_eq!(read(&half, 1, Charset::Utf16Le), refused(Why::NotIn(Charset::Utf16Le)));
    assert_eq!(read(&[b"\xff\xfe", &half[..]].concat(), 1, Charset::ByMark), refused(Why::NotUtf16));
}

#[test]
fn a_mark_of_another_encoding_is_refused() {
    let korean = Charset::Old(e::EUC_KR);
    for charset in [korean, Charset::Utf16Be] {
        for bytes in [&b"\xef\xbb\xbfa"[..], b"\xff\xfea\0"] {
            let why = Why::OtherMark(charset);
            assert_eq!(read(bytes, 64, charset), Err(ReadError { line: 1, why }), "{bytes:?}");
        }
    }
}
