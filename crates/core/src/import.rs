//! Importing a file into a table: the rows of a delimited text file (CSV, TSV), read a piece at a
//! time so that a file of any size can be read ([`Reader`]), which of its columns goes where
//! ([`Mapping`]), whether the table takes each value as it is ([`Checker`]), and the statements that
//! put the rows into it ([`Statements`]).
//!
//! It reads what [`crate::export`] writes. Nothing is guessed or repaired: a row of another
//! width than the first, a line end that is a lone carriage return, a quote left open and text
//! after a closing quote are refused with their line, and so are bytes that are not text in the
//! file's encoding. A value is the text as the file has it, spaces included. One final line end
//! is the last line's.
//!
//! Quotes and line ends are those of a paste ([`crate::edit::paste`]). Two things differ:
//!
//! * An empty field without quotes is NULL unless told otherwise ([`Format::null`]), as that is
//!   how an export writes NULL; `""` is an empty text. A paste has empty text for both.
//! * An empty line is a row of one empty value, so a file of more columns refuses it. A paste
//!   takes it for a row of empty values.

mod ask;
mod charset;
mod columns;
mod instants;
pub mod json;
mod keys;
mod statements;
mod values;

pub use ask::{KeyToAsk, NotAsked, answered};
pub use charset::{CHOICES, Charset, Script};
pub use columns::{Mapping, NotATarget, NotFilled, SameName, Target, TargetColumn};
pub use keys::Keys;
pub use statements::{STATEMENT_BYTES, Statement, Statements, StoredElse};
pub use values::{
    Checker, Found, LateKey, Line, MOST_PROBLEMS, MOST_SHOWN, NotReady, Problem, Twice, Unfit, Unsure, ZeroDates,
};

use std::hash::Hasher as _;
use std::io::{self, Read};

use crate::export::stream::{BadDelimited, Delimited};
use charset::{Decode, LONGEST_MARK};

/// The most text one row may have, its delimiters and quotes included. Without a limit, a quote
/// left open would take the rest of the file into memory.
pub const MAX_ROW_BYTES: usize = 16 << 20;
/// The most columns a file may have: as many as a table has on any engine, or more.
pub const MAX_COLUMNS: usize = 32_767;
/// How much of the file is read at a time.
const PIECE: usize = 64 << 10;

/// How the file is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Format {
    /// Between the values of a line (`,`, `;`, a tab, …).
    pub delimiter: char,
    /// The first line has the names of the columns.
    pub header: bool,
    /// A field without quotes that is exactly this text is NULL: an empty one by default. With
    /// `None` no field is NULL, and an empty one is an empty text.
    pub null: Option<String>,
    /// What its bytes are text in.
    pub charset: Charset,
}

impl Format {
    /// Comma-separated values as an export writes them by default.
    pub fn csv() -> Self {
        Self { delimiter: ',', header: true, null: Some(String::new()), charset: Charset::ByMark }
    }

    /// Tab-separated values as an export writes them. NULL and an empty text are both an empty
    /// field there, so [`Self::null`] says which of the two an empty field is.
    pub fn tsv() -> Self {
        Self { delimiter: '\t', ..Self::csv() }
    }

    /// Whether the options can tell the values of a line apart, as an export's must.
    pub fn check(&self) -> Result<(), BadDelimited> {
        let null = self.null.clone().unwrap_or_default();
        Delimited { delimiter: self.delimiter, header: self.header, null, ..Delimited::default() }.check()
    }
}

/// One row of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Its place among the rows, from 1; the header line is not one.
    pub number: u64,
    /// The line it starts on, from 1. A value with line breaks takes more than one.
    pub line: u64,
    /// A value per column, `None` for NULL.
    pub values: Vec<Option<String>>,
}

/// Why the file cannot be read, and the line where it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadError {
    pub line: u64,
    pub why: Why,
}

/// Why a file cannot be read. None of them holds a value of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// The options cannot tell the values of a line apart.
    Format(BadDelimited),
    /// The file system says so.
    Io { kind: io::ErrorKind, message: String },
    /// Bytes that are not UTF-8, in a file without a byte order mark or with UTF-8's.
    NotUtf8,
    /// Half a character of UTF-16.
    NotUtf16,
    /// Bytes that are no character of the encoding chosen.
    NotIn(Charset),
    /// The byte order mark of another encoding than the one chosen.
    OtherMark(Charset),
    /// The byte order mark of UTF-32, which is not read.
    Utf32,
    /// Nothing where the header line should be.
    NoHeader,
    /// The first line has more than [`MAX_COLUMNS`] columns.
    TooManyColumns { columns: usize },
    /// A row of `got` values where the first line has `want`.
    Width { want: usize, got: usize },
    /// A quote opened on this line is not closed before the file ends.
    OpenQuote,
    /// Text between a closing quote and the next delimiter or line end.
    AfterQuote,
    /// A carriage return outside quotes without a line feed after it.
    LoneCr,
    /// The row starting on this line has more than [`MAX_ROW_BYTES`] bytes; `quote` is the line
    /// where the quote open at that point was opened, which is probably one left open.
    TooLong { quote: Option<u64> },
}

impl Why {
    /// Another encoding may read the file.
    pub fn of_charset(&self) -> bool {
        matches!(self, Self::NotUtf8 | Self::NotUtf16 | Self::NotIn(_) | Self::OtherMark(_))
    }
}

/// What a file was when it was read from its start to its end: two readings of the same bytes
/// give the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Whole {
    pub rows: u64,
    pub bytes: u64,
    /// Of the bytes, as [`crate::textfile::hash`] makes it.
    pub hash: u64,
}

/// The rows of a file, in order. After an error there are no more. It has no `Debug`, which would
/// put the file's text in a log.
pub struct Reader<R> {
    source: Source<R>,
    format: Format,
    names: Option<Vec<String>>,
    /// The values of a line: as many as the first one has.
    width: Option<usize>,
    /// The piece of text being read, and how far.
    text: String,
    at: usize,
    /// The line of the next character.
    line: u64,
    rows: u64,
    /// The most bytes of a row: [`MAX_ROW_BYTES`].
    most: usize,
    state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Reading,
    /// Every row was read.
    Ended,
    Failed,
}

impl<R: Read> Reader<R> {
    /// Start reading `input` as `format` says: its encoding, and its header line if it has one.
    pub fn new(input: R, format: Format) -> Result<Self, ReadError> {
        format.check().map_err(|bad| ReadError { line: 1, why: Why::Format(bad) })?;
        let header = format.header;
        let mut reader = Self {
            source: Source::new(input, format.charset),
            format,
            names: None,
            width: None,
            text: String::new(),
            at: 0,
            line: 1,
            rows: 0,
            most: MAX_ROW_BYTES,
            state: State::Reading,
        };
        if header {
            let first = reader.record()?.ok_or(ReadError { line: 1, why: Why::NoHeader })?;
            reader.names = Some(first.fields.into_iter().map(|f| f.text).collect());
        }
        Ok(reader)
    }

    /// The names in the header line, if the file has one.
    pub fn names(&self) -> Option<&[String]> {
        self.names.as_deref()
    }

    /// How many bytes of the file have been read, for a progress line.
    pub fn bytes(&self) -> u64 {
        self.source.bytes
    }

    /// What was read, once every row was. `None` before the end and after an error.
    pub fn whole(&self) -> Option<Whole> {
        (self.state == State::Ended).then(|| Whole {
            rows: self.rows,
            bytes: self.source.bytes,
            hash: self.source.hash.finish(),
        })
    }

    fn row(&mut self) -> Result<Option<Row>, ReadError> {
        let Some(record) = self.record()? else { return Ok(None) };
        self.rows += 1;
        let null = self.format.null.as_deref();
        let value = |f: Field| if !f.quoted && null == Some(f.text.as_str()) { None } else { Some(f.text) };
        let values = record.fields.into_iter().map(value).collect();
        Ok(Some(Row { number: self.rows, line: record.line, values }))
    }

    /// The next line's fields, as many as the first line has. `None` at the end of the file.
    fn record(&mut self) -> Result<Option<Record>, ReadError> {
        let keep = self.width.unwrap_or(MAX_COLUMNS);
        let Some(record) = self.split(keep)? else { return Ok(None) };
        let (line, got) = (record.line, record.width);
        match self.width {
            Some(want) if want != got => Err(ReadError { line, why: Why::Width { want, got } }),
            None if got > MAX_COLUMNS => Err(ReadError { line, why: Why::TooManyColumns { columns: got } }),
            _ => {
                self.width = Some(got);
                Ok(Some(record))
            }
        }
    }

    /// The next line's fields. It counts all of them but keeps the first `keep` only, so that a
    /// line of delimiters does not take many times its size in memory.
    fn split(&mut self, keep: usize) -> Result<Option<Record>, ReadError> {
        let delimiter = self.format.delimiter;
        let mut record = Record { line: self.line, fields: Vec::new(), width: 0 };
        let mut field = Field::default();
        let mut inside = Inside::Start;
        // Nothing of the record was read yet.
        let mut fresh = true;
        // The line of the last opening quote, and the bytes of the record so far.
        let (mut opened, mut size) = (self.line, 0);
        loop {
            if self.at == self.text.len() {
                self.at = 0;
                let more = self.source.more(&mut self.text);
                if !more.map_err(|why| ReadError { line: self.line, why })? {
                    return match inside {
                        Inside::Quoted => Err(ReadError { line: opened, why: Why::OpenQuote }),
                        Inside::Cr => Err(ReadError { line: self.line, why: Why::LoneCr }),
                        Inside::Start if fresh => Ok(None),
                        Inside::Start | Inside::Plain | Inside::Quote => {
                            record.push(&mut field, keep);
                            Ok(Some(record))
                        }
                    };
                }
            }
            let rest = &self.text[self.at..];
            // What this step reads of `rest`, and the character that ended the field, if one did.
            let (read, end) = match inside {
                Inside::Start if rest.starts_with('"') => {
                    (field.quoted, opened, inside) = (true, self.line, Inside::Quoted);
                    (1, None)
                }
                Inside::Start | Inside::Plain => {
                    inside = Inside::Plain;
                    let stop = rest.find([delimiter, '\n', '\r']);
                    let plain = &rest[..stop.unwrap_or(rest.len())];
                    field.text.push_str(plain);
                    let end = rest[plain.len()..].chars().next();
                    (plain.len() + end.map_or(0, char::len_utf8), end)
                }
                Inside::Quoted => {
                    let stop = rest.find('"');
                    let quoted = &rest[..stop.unwrap_or(rest.len())];
                    field.text.push_str(quoted);
                    self.line += quoted.bytes().filter(|b| *b == b'\n').count() as u64;
                    if stop.is_some() {
                        inside = Inside::Quote;
                    }
                    (quoted.len() + usize::from(stop.is_some()), None)
                }
                Inside::Quote if rest.starts_with('"') => {
                    field.text.push('"');
                    inside = Inside::Quoted;
                    (1, None)
                }
                Inside::Quote => {
                    let end = rest.chars().next().filter(|c| *c == delimiter || matches!(c, '\n' | '\r'));
                    let end = end.ok_or(ReadError { line: self.line, why: Why::AfterQuote })?;
                    (end.len_utf8(), Some(end))
                }
                Inside::Cr if rest.starts_with('\n') => (1, Some('\n')),
                Inside::Cr => return Err(ReadError { line: self.line, why: Why::LoneCr }),
            };
            fresh = false;
            self.at += read;
            size += read;
            if size > self.most {
                let quote = (inside == Inside::Quoted).then_some(opened);
                return Err(ReadError { line: record.line, why: Why::TooLong { quote } });
            }
            match end {
                None => {}
                Some('\n') => {
                    self.line += 1;
                    record.push(&mut field, keep);
                    return Ok(Some(record));
                }
                Some('\r') => inside = Inside::Cr,
                Some(_) => {
                    record.push(&mut field, keep);
                    inside = Inside::Start;
                }
            }
        }
    }
}

impl<R: Read> Iterator for Reader<R> {
    type Item = Result<Row, ReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state != State::Reading {
            return None;
        }
        let row = self.row();
        match &row {
            Ok(Some(_)) => {}
            Ok(None) => self.state = State::Ended,
            Err(_) => self.state = State::Failed,
        }
        row.transpose()
    }
}

/// Where the reading of a line is. A piece of the file may end anywhere, so what the next
/// character decides is kept here and not looked up ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inside {
    /// At the start of a field.
    Start,
    /// In a field without quotes.
    Plain,
    /// In a field with quotes.
    Quoted,
    /// After a quote in a field with quotes: the first of two, or the closing one.
    Quote,
    /// After a carriage return outside quotes.
    Cr,
}

#[derive(Debug, Default)]
struct Field {
    text: String,
    quoted: bool,
}

#[derive(Debug)]
struct Record {
    line: u64,
    fields: Vec<Field>,
    /// The fields the line has, also those not kept.
    width: usize,
}

impl Record {
    fn push(&mut self, field: &mut Field, keep: usize) {
        let field = std::mem::take(field);
        self.width += 1;
        if self.width <= keep {
            self.fields.push(field);
        }
    }
}

/// A file's bytes as text, a piece at a time.
struct Source<R> {
    input: R,
    charset: Charset,
    /// Known once its first bytes are read.
    decode: Option<Decode>,
    /// Where a piece is read to, [`PIECE`] long.
    piece: Vec<u8>,
    /// Bytes read but not decoded yet, such as half a character at the end of a piece.
    raw: Vec<u8>,
    hash: fnv::FnvHasher,
    bytes: u64,
    ended: bool,
    /// Why the bytes after the last text given are not text.
    bad: Option<Why>,
}

impl<R: Read> Source<R> {
    fn new(input: R, charset: Charset) -> Self {
        Self {
            input,
            charset,
            decode: None,
            piece: vec![0; PIECE],
            raw: Vec::new(),
            hash: fnv::FnvHasher::default(),
            bytes: 0,
            ended: false,
            bad: None,
        }
    }

    /// Put the next piece of text in `text`: at least one character, or `false` at the end.
    /// The text before bytes that cannot be decoded is given first, and the error next, so that
    /// a reader knows the line of the error.
    fn more(&mut self, text: &mut String) -> Result<bool, Why> {
        text.clear();
        while text.is_empty() {
            if let Some(why) = self.bad.take() {
                return Err(why);
            }
            if self.ended {
                return Ok(false);
            }
            self.read().map_err(|e| Why::Io { kind: e.kind(), message: e.to_string() })?;
            if self.decode.is_none() {
                if self.raw.len() < LONGEST_MARK && !self.ended {
                    continue;
                }
                let (decode, mark) = Decode::of(self.charset, &self.raw)?;
                self.raw.drain(..mark);
                self.decode = Some(decode);
            }
            match &mut self.decode {
                Some(Decode::Utf16(unit)) => {
                    let unit = *unit;
                    self.utf16(unit, text);
                }
                Some(Decode::Old(charset, decoder)) => {
                    if !charset::old(decoder, &self.raw, self.ended, text) {
                        self.bad = Some(Why::NotIn(*charset));
                    }
                    self.raw.clear();
                }
                Some(Decode::Utf8) | None => self.utf8(text),
            }
        }
        Ok(true)
    }

    fn read(&mut self) -> io::Result<()> {
        let read = loop {
            match self.input.read(&mut self.piece) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => break read?,
            }
        };
        let piece = &self.piece[..read];
        self.raw.extend_from_slice(piece);
        self.hash.write(piece);
        self.bytes += read as u64;
        self.ended = read == 0;
        Ok(())
    }

    fn utf8(&mut self, text: &mut String) {
        let good = match std::str::from_utf8(&self.raw) {
            Ok(all) => all.len(),
            Err(e) => {
                // Without a length the piece ends inside a character.
                if e.error_len().is_some() || self.ended {
                    self.bad = Some(Why::NotUtf8);
                }
                e.valid_up_to()
            }
        };
        text.push_str(std::str::from_utf8(&self.raw[..good]).unwrap_or_default());
        self.raw.drain(..good);
    }

    fn utf16(&mut self, unit: fn([u8; 2]) -> u16, text: &mut String) {
        let units = self.raw.chunks_exact(2).map(|b| unit([b[0], b[1]]));
        let start = text.len();
        text.extend(char::decode_utf16(units).map_while(Result::ok));
        let good = 2 * text[start..].chars().map(char::len_utf16).sum::<usize>();
        // What is left may be the start of a character: one byte, or the first unit of a pair
        // and perhaps one byte of the second.
        let starts = match self.raw[good..] {
            [] => true,
            [_] => !self.ended,
            [a, b] | [a, b, _] => !self.ended && (0xD800..0xDC00).contains(&unit([a, b])),
            _ => false,
        };
        if !starts {
            // Said by the file's mark, or chosen.
            self.bad = Some(match self.charset {
                Charset::ByMark => Why::NotUtf16,
                chosen => Why::NotIn(chosen),
            });
        }
        self.raw.drain(..good);
    }
}

#[cfg(test)]
mod tests;
