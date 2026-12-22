use std::collections::VecDeque;

use super::*;
use crate::edit::Value;
use crate::edit::paste::{self, PasteOpts};
use crate::export::stream::{Quote, RowSink as _, TextWriter};
use crate::export::{self, Column, Kind};

/// A file that comes in pieces of `size` bytes, wherever they end.
struct Pieces<'a> {
    left: &'a [u8],
    size: usize,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.size.min(self.left.len()).min(buf.len());
        buf[..n].copy_from_slice(&self.left[..n]);
        self.left = &self.left[n..];
        Ok(n)
    }
}

/// The header, the rows and what the file was, or the first error.
type All = Result<(Option<Vec<String>>, Vec<Row>, Whole), ReadError>;

fn read_in(file: &[u8], format: &Format, size: usize) -> All {
    let mut reader = Reader::new(Pieces { left: file, size }, format.clone())?;
    let rows = reader.by_ref().collect::<Result<Vec<_>, _>>()?;
    let whole = reader.whole().expect("every row was read");
    Ok((reader.names().map(<[String]>::to_vec), rows, whole))
}

/// The whole file, which must read the same whatever the pieces it comes in.
fn read(file: &[u8], format: &Format) -> All {
    let all = read_in(file, format, usize::MAX);
    for size in [1, 2, 3, 5, 7] {
        assert_eq!(read_in(file, format, size), all, "in pieces of {size} bytes: {file:?}");
    }
    all
}

fn plain(format: Format) -> Format {
    Format { header: false, ..format }
}

/// The values of a file without a header line, `NULL` written as `~`.
fn values(text: &str, format: &Format) -> Vec<Vec<String>> {
    let (names, rows, whole) =
        read(text.as_bytes(), &plain(format.clone())).unwrap_or_else(|e| panic!("{text:?}: {e:?}"));
    assert_eq!(names, None);
    assert_eq!(whole.rows, rows.len() as u64);
    rows.into_iter().map(|r| r.values.into_iter().map(|v| v.unwrap_or_else(|| "~".into())).collect()).collect()
}

fn refused(file: &[u8], format: &Format) -> (u64, Why) {
    let e = read(file, format).expect_err("refused");
    (e.line, e.why)
}

fn utf16(text: &str, mark: bool, bytes: fn(u16) -> [u8; 2]) -> Vec<u8> {
    let mark = mark.then_some('\u{FEFF}');
    mark.into_iter().chain(text.chars()).collect::<String>().encode_utf16().flat_map(bytes).collect()
}

#[test]
fn values_are_the_text_of_the_file() {
    let csv = Format::csv();
    let cases: &[(&str, &[&[&str]])] = &[
        ("", &[]),
        ("a", &[&["a"]]),
        ("a,b\n", &[&["a", "b"]]),
        ("a,b\r\nc,d\r\n", &[&["a", "b"], &["c", "d"]]),
        // Spaces are the value's, and a quote inside a value without quotes is a character.
        (" a , b\n", &[&[" a ", " b"]]),
        ("5\" pipe,x\n", &[&["5\" pipe", "x"]]),
        ("a, \"b\"\n", &[&["a", " \"b\""]]),
        // Quoted: delimiters, quotes and line breaks of every kind.
        ("\"a,b\",\"c\"\"d\"\n", &[&["a,b", "c\"d"]]),
        ("\"\"\"\",\"\"\"\"\"\"\n", &[&["\"", "\"\""]]),
        ("\"a\nb\r\nc\rd\",e\n", &[&["a\nb\r\nc\rd", "e"]]),
        ("\"a\"", &[&["a"]]),
        ("a,\"b\"\r\n", &[&["a", "b"]]),
        // An empty field is NULL, quoted it is an empty text.
        (",\n", &[&["~", "~"]]),
        ("a,", &[&["a", "~"]]),
        ("\"\",\n", &[&["", "~"]]),
        ("\"\"", &[&[""]]),
        // One column: an empty line is a row, the final line end adds none.
        ("a\n\nb\n", &[&["a"], &["~"], &["b"]]),
        ("a\n\n", &[&["a"], &["~"]]),
        ("\n", &[&["~"]]),
        // Characters of two, three and four bytes.
        ("\u{e9},\u{d55c}\u{ae00},\u{1f600}\n", &[&["\u{e9}", "\u{d55c}\u{ae00}", "\u{1f600}"]]),
        // A byte order mark is one at the start only.
        ("\u{feff}a,\u{feff}b\n", &[&["a", "\u{feff}b"]]),
    ];
    for (text, want) in cases {
        assert_eq!(values(text, &csv), *want, "{text:?}");
    }
}

#[test]
fn options_say_what_separates_values_and_what_null_is() {
    let semicolon = Format { delimiter: ';', ..Format::csv() };
    assert_eq!(values("a;1,5\n", &semicolon), [["a", "1,5"]]);
    assert_eq!(values("a\tb,c\n\"d\te\"\t\n", &Format::tsv()), [["a", "b,c"], ["d\te", "~"]]);
    // A delimiter of more than one byte.
    let broken_bar = Format { delimiter: '\u{a6}', ..Format::csv() };
    assert_eq!(values("a\u{a6}\u{a7}\u{a6}\"\u{a6}\"\n", &broken_bar), [["a", "\u{a7}", "\u{a6}"]]);
    // Another text for NULL: then an empty field is an empty text. Quoted, neither is NULL.
    let slash_n = Format { null: Some("\\N".into()), ..Format::csv() };
    assert_eq!(values("\\N,,\"\\N\",\\n\n", &slash_n), [["~", "", "\\N", "\\n"]]);
    let none = Format { null: None, ..Format::csv() };
    assert_eq!(values(",\"\",\\N\n", &none), [["", "", "\\N"]]);
}

#[test]
fn options_that_cannot_tell_values_apart_are_refused() {
    for (delimiter, null, bad) in [
        ('"', "", BadDelimited::Delimiter),
        ('\n', "", BadDelimited::Delimiter),
        ('\r', "", BadDelimited::Delimiter),
        (',', "a,b", BadDelimited::Null),
        (',', "\"", BadDelimited::Null),
    ] {
        let format = Format { delimiter, header: true, null: Some(null.into()) };
        assert_eq!(format.check(), Err(bad));
        assert_eq!(refused(b"a\n", &format), (1, Why::Format(bad)));
    }
}

#[test]
fn the_header_is_no_row_and_its_names_are_never_null() {
    let (names, rows, whole) = read(b"id,,\"na\nme\"\n1,,x\n2,y,\"\n\"\n3,,\n", &Format::csv()).unwrap();
    assert_eq!(names.unwrap(), ["id", "", "na\nme"]);
    let at: Vec<_> = rows.iter().map(|r| (r.number, r.line)).collect();
    assert_eq!(at, [(1, 3), (2, 4), (3, 6)]);
    assert_eq!(whole.rows, 3);

    let (names, rows, _) = read(b"id,name\n", &Format::csv()).unwrap();
    assert_eq!((names.unwrap().len(), rows.len()), (2, 0));
    assert_eq!(refused(b"", &Format::csv()), (1, Why::NoHeader));
    assert_eq!(refused(b"\xEF\xBB\xBF", &Format::csv()), (1, Why::NoHeader));
}

#[test]
fn what_cannot_be_read_is_refused_with_its_line() {
    let format = plain(Format::csv());
    let cases: &[(&[u8], u64, Why)] = &[
        // Rows of another width, a final empty line among them.
        (b"a,b\nc\n", 2, Why::Width { want: 2, got: 1 }),
        (b"a,b\nc,d\ne,f,g,h\n", 3, Why::Width { want: 2, got: 4 }),
        (b"a,b\n\nc,d\n", 2, Why::Width { want: 2, got: 1 }),
        (b"a,b\n\n", 2, Why::Width { want: 2, got: 1 }),
        (b"\na,b\n", 2, Why::Width { want: 1, got: 2 }),
        // The line a quote was opened on, and the line a row starts on.
        (b"a,b\nc,\"d\ne,f\ng,h\n", 2, Why::OpenQuote),
        (b"\"a\nb\",c\n\"d\ne\"\n", 3, Why::Width { want: 2, got: 1 }),
        (b"a,\"b\" ,c\n", 1, Why::AfterQuote),
        (b"a\n\"b\nc\"d\n", 3, Why::AfterQuote),
        // Carriage returns that end no line.
        (b"a\rb\n", 1, Why::LoneCr),
        (b"a\nb\r", 2, Why::LoneCr),
        (b"a\n\"b\"\rc", 2, Why::LoneCr),
        // Bytes that are not UTF-8: a lone one, half a character, an encoded surrogate.
        (b"a\nb\n\xB0\xA1\n", 3, Why::NotUtf8),
        (b"a\n\"b\nc\xFF\"\n", 3, Why::NotUtf8),
        (b"a\nb\xED\x95", 2, Why::NotUtf8),
        (b"\xED\xA0\x80", 1, Why::NotUtf8),
    ];
    for (file, line, why) in cases {
        assert_eq!(refused(file, &format), (*line, why.clone()), "{:?}", String::from_utf8_lossy(file));
    }
}

#[test]
fn utf16_is_read_by_its_mark() {
    let text = "id,name\n1,\"\u{d55c}\u{ae00}\"\n2,\u{1f600}\n3,\n";
    let utf8 = read(text.as_bytes(), &Format::csv()).unwrap();
    for bytes in [u16::to_le_bytes, u16::to_be_bytes] {
        let file = utf16(text, true, bytes);
        let (names, rows, whole) = read(&file, &Format::csv()).unwrap();
        assert_eq!((names, rows), (utf8.0.clone(), utf8.1.clone()));
        assert_eq!(whole.bytes, file.len() as u64);

        // Cut in the middle of a character, or of a pair.
        assert_eq!(refused(&file[..file.len() - 1], &Format::csv()), (4, Why::NotUtf16));
        let pair = utf16("a\n\u{1f600}", true, bytes);
        assert_eq!(refused(&pair[..pair.len() - 2], &Format::csv()), (2, Why::NotUtf16));
        assert_eq!(refused(&pair[..pair.len() - 1], &Format::csv()), (2, Why::NotUtf16));
        // A second half alone, and a first half before another character.
        for (unit, next) in [(0xDE00, 0x61), (0xD83D, 0x61)] {
            let mut file = utf16("a\nb", true, bytes);
            file.extend([unit, next].into_iter().flat_map(bytes));
            assert_eq!(refused(&file, &Format::csv()), (2, Why::NotUtf16));
        }
    }
    assert_eq!(refused(b"\xFF\xFE\0\0a\0\0\0", &Format::csv()), (1, Why::Utf32));
    assert_eq!(refused(b"\0\0\xFE\xFF\0\0\0a", &Format::csv()), (1, Why::Utf32));
}

#[test]
fn an_error_ends_the_rows_and_the_file_is_not_whole() {
    let mut reader = Reader::new(&b"a,b\nc,d\ne\nf,g\n"[..], plain(Format::csv())).unwrap();
    assert_eq!(reader.whole(), None);
    assert!(reader.next().unwrap().is_ok());
    assert!(reader.next().unwrap().is_ok());
    assert!(reader.next().unwrap().is_err());
    assert!(reader.next().is_none(), "no row after an error, also not the good one");
    assert_eq!(reader.whole(), None);
}

/// A disk that fails, after giving `left`.
struct Failing(VecDeque<u8>);

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.pop_front() {
            Some(b) => {
                buf[0] = b;
                Ok(1)
            }
            None => Err(io::Error::other("the disk is gone")),
        }
    }
}

#[test]
fn a_disk_error_is_not_the_end_of_the_file() {
    let mut reader = Reader::new(Failing(b"a,b\nc,d\n".iter().copied().collect()), plain(Format::csv())).unwrap();
    assert!(reader.next().unwrap().is_ok());
    assert!(reader.next().unwrap().is_ok());
    let e = reader.next().unwrap().unwrap_err();
    assert_eq!((e.line, e.why), (3, Why::Io { kind: io::ErrorKind::Other, message: "the disk is gone".into() }));
    assert_eq!(reader.whole(), None);
}

#[test]
fn the_same_bytes_are_the_same_file() {
    let whole = |file: &[u8]| read(file, &Format::csv()).unwrap().2;
    let file = b"\xEF\xBB\xBFid,name\n1,a\n2,b\n";
    assert_eq!(whole(file), whole(file));
    assert_eq!(whole(file).hash, crate::textfile::hash(file));
    assert_eq!(whole(file).bytes, file.len() as u64);
    // Of the same length and the same number of rows.
    assert_ne!(whole(file), whole(b"\xEF\xBB\xBFid,name\n1,a\n2,c\n"));
}

#[test]
fn a_row_without_an_end_does_not_fill_the_memory() {
    let reader = |file: Box<dyn Read>| {
        let mut reader = Reader::new(file, plain(Format::csv())).unwrap();
        assert_eq!(reader.most, MAX_ROW_BYTES);
        reader.most = 3 * PIECE; // Enough to go over, and quicker.
        reader
    };
    // A quote left open on line 2 of a file that never ends.
    let mut open = reader(Box::new((&b"a,b\nc,\""[..]).chain(io::repeat(b'x'))));
    assert!(open.next().unwrap().is_ok());
    let e = open.next().unwrap().unwrap_err();
    assert_eq!((e.line, e.why), (2, Why::TooLong { quote: Some(2) }));
    assert!(open.bytes() <= 5 * PIECE as u64, "{} bytes read", open.bytes());
    // Nothing but delimiters.
    let e = reader(Box::new(io::repeat(b','))).next().unwrap().unwrap_err();
    assert_eq!((e.line, e.why), (1, Why::TooLong { quote: None }));
    // The longest row that is taken, with its line end, and one byte more.
    for (more, taken) in [(0, true), (1, false)] {
        let long = [b"x".repeat(3 * PIECE - 1 + more), b"\n".to_vec()].concat();
        assert_eq!(reader(Box::new(io::Cursor::new(long))).next().unwrap().is_ok(), taken);
    }
}

#[test]
fn too_many_values_are_counted_and_not_kept() {
    let file = b",".repeat(MAX_COLUMNS);
    let e = read_in(&file, &plain(Format::csv()), usize::MAX).unwrap_err();
    assert_eq!((e.line, e.why), (1, Why::TooManyColumns { columns: MAX_COLUMNS + 1 }));
    let (_, rows, _) = read_in(&file[1..], &plain(Format::csv()), usize::MAX).unwrap();
    assert_eq!(rows[0].values.len(), MAX_COLUMNS);
    let mut reader = Reader::new(&file[..], plain(Format::csv())).unwrap();
    let record = reader.split(2).unwrap().unwrap();
    assert_eq!((record.fields.len(), record.width), (2, MAX_COLUMNS + 1));
}

/// Numbers that look random and are the same on every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn text(&mut self, alphabet: &[&str], most: usize) -> String {
        (0..self.below(most + 1)).map(|_| alphabet[self.below(alphabet.len())]).collect()
    }
}

/// What values are made of: everything that means something to a reader, and characters of one
/// to four bytes.
const ALPHABET: &[&str] =
    &["a", "\"", ",", ";", "\t", "\n", "\r", "\r\n", "\\N", " ", "\u{e9}", "\u{d55c}", "\u{1f600}", "\u{feff}"];

#[test]
fn an_exported_file_is_read_back_as_it_was() {
    let mut dice = Dice(0x5eed);
    let formats = [
        (',', "", Quote::Necessary),
        (',', "\\N", Quote::Necessary),
        (';', "", Quote::Always),
        ('\t', "NULL", Quote::NonNumeric),
        ('\u{a6}', "", Quote::Necessary),
    ];
    for round in 0..400 {
        // Two columns or more: of one, a last NULL is an empty line, which an export does not end.
        let width = 2 + dice.below(3);
        let names: Vec<String> = (0..width).map(|_| dice.text(ALPHABET, 4)).collect();
        let rows: Vec<Vec<Option<String>>> = (0..dice.below(6))
            .map(|_| (0..width).map(|_| (dice.below(4) > 0).then(|| dice.text(ALPHABET, 5))).collect())
            .collect();
        // At the very start of a file this character is its byte order mark.
        let first = rows.first().and_then(|r| r[0].as_deref());
        if [Some(names[0].as_str()), first].into_iter().flatten().any(|v| v.starts_with('\u{feff}')) {
            continue;
        }
        let columns: Vec<Column> =
            names.iter().map(|n| Column { name: n, kind: [Kind::Text, Kind::Number][round % 2] }).collect();
        let shown: Vec<export::Row> = rows.iter().map(|r| r.iter().map(|v| v.as_deref()).collect()).collect();

        let (delimiter, null, quote) = formats[round % formats.len()];
        let header = round % 3 > 0;
        let options = Delimited { delimiter, quote, header, null: null.into() };
        let mut out = TextWriter::new(export::Format::Delimited(options), &columns, Vec::new()).trailing_newline(true);
        out.begin().unwrap();
        out.rows(&shown).unwrap();
        out.end().unwrap();
        let file = out.into_inner();

        let format = Format { delimiter, header, null: Some(null.into()) };
        let (read_names, read_rows, _) = read(&file, &format).unwrap_or_else(|e| panic!("round {round}: {e:?}"));
        assert_eq!(read_names, header.then_some(names.clone()), "round {round}");
        let read_rows: Vec<_> = read_rows.into_iter().map(|r| r.values).collect();
        assert_eq!(read_rows, rows, "round {round}: {:?}", String::from_utf8_lossy(&file));

        // TSV: the same, but for NULL and the empty text, which are written alike.
        let file = export::tsv(&columns, &shown, true) + "\n";
        let (read_names, read_rows, _) = read(file.as_bytes(), &Format { null: None, ..Format::tsv() }).unwrap();
        assert_eq!(read_names.unwrap(), names, "round {round}");
        let empty: Vec<Vec<_>> =
            rows.iter().map(|r| r.iter().map(|v| Some(v.clone().unwrap_or_default())).collect()).collect();
        assert_eq!(read_rows.into_iter().map(|r| r.values).collect::<Vec<_>>(), empty, "round {round}: {file:?}");
    }
}

/// The rules of quotes and line ends are written twice, once for a paste, which is in memory as
/// a whole, and once here: random text reads the same with both, or is refused by both.
#[test]
fn a_paste_and_a_file_read_alike() {
    let mut dice = Dice(0xda7a);
    let alphabet = ["a", "N", "\"", "\"", ",", ",", "\n", "\r\n", "\r", "\u{d55c}"];
    let (mut same, mut both_refuse) = (0, 0);
    for _ in 0..60_000 {
        let text = dice.text(&alphabet, 12);
        let pasted = paste::parse_as(&text, paste::Format::Csv, &PasteOpts { null: "N".into() });
        let format = Format { delimiter: ',', header: false, null: Some("N".into()) };
        let file = read_in(text.as_bytes(), &format, 1 + dice.below(4));
        match (pasted, file) {
            (Ok(pasted), Ok((_, rows, _))) => {
                let values = |v: &Value| match v {
                    Value::Null => None,
                    Value::Text(t) => Some(t.clone()),
                    other => panic!("{other:?}"),
                };
                let pasted: Vec<Vec<_>> = pasted.rows.iter().map(|r| r.iter().map(values).collect()).collect();
                assert_eq!(rows.into_iter().map(|r| r.values).collect::<Vec<_>>(), pasted, "{text:?}");
                same += 1;
            }
            (Err(_), Err(_)) => both_refuse += 1,
            // Nothing but line ends is no paste, and is a file of empty rows.
            (Err(paste::PasteError::Empty), Ok(_)) => {}
            // An empty line among rows of more values: the paste fills it, the file refuses it.
            (Ok(_), Err(ReadError { why: Why::Width { want: 1, .. } | Why::Width { got: 1, .. }, .. })) => {}
            (pasted, file) => panic!("{text:?}: {pasted:?}, {file:?}"),
        }
    }
    assert!(same > 10_000 && both_refuse > 10_000, "{same} the same, {both_refuse} refused");
}
