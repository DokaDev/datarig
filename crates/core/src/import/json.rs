//! The rows of a JSON file, read a piece at a time ([`Objects`]): an array of objects, or an object
//! after the other with a line end between them (JSON Lines), which its first character tells.
//!
//! As in a delimited file nothing is guessed or repaired: a comma too many, a comment, `NaN`, an item
//! that is no object, a key twice in one object and half of a surrogate pair are refused with their
//! place. A value is the file's own text ([`Object::raw`]), so a number keeps every digit and an object
//! or an array in it every space. What is in those is checked to be JSON and nothing more.
//!
//! One object is in memory at a time, and the names of all the keys.

pub(super) mod values;

use super::{Charset, MAX_COLUMNS, MAX_ROW_BYTES, Source, State, Whole, Why};
use crate::sql::plan::json::{hex4, number, skip_ws};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::Hasher as _;
use std::io::Read;
use std::ops::Range;

/// How the objects of a file are put together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// `[{…}, {…}]`
    Array,
    /// An object, a line end, the next object: JSON Lines, and also a single object.
    Lines,
}

/// Where a file cannot be read, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotRead {
    /// The object it is in or before, from 1.
    pub row: u64,
    /// The line, and the character of that line, both from 1. A file may be one line of any length.
    pub line: u64,
    pub character: u64,
    pub why: WhyNot,
    /// The file's text there; `None` when its bytes are no text, and for an object that is too long,
    /// whose text is not wrong anywhere.
    pub near: Option<Near>,
}

/// The most characters of the file on each side of the place where it cannot be read.
const NEAR: usize = 20;

/// The file's text around a place. Its `Debug` holds none of it, as that may go into a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Near {
    pub before: String,
    /// From the character that cannot be read on; empty at the end of the text.
    pub after: String,
}

impl Near {
    fn at(text: &str, at: usize) -> Self {
        let from = text[..at].char_indices().rev().take(NEAR).last().map_or(at, |(i, _)| i);
        Near { before: text[from..at].into(), after: text[at..].chars().take(NEAR).collect() }
    }
}

impl std::fmt::Debug for Near {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Near(..)")
    }
}

/// Why a file cannot be read. None of them holds a value of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WhyNot {
    /// Its bytes are no text, or cannot be read.
    Source(Why),
    /// It starts with neither `[` nor `{`.
    Start,
    /// A value that is no object where a row should be.
    NotAnObject,
    /// Not JSON from here on.
    Syntax,
    /// The file ends inside an object or the array.
    Unfinished,
    /// Something after the end of the array.
    AfterArray,
    /// Two objects without a line end between them, outside an array.
    SameLine,
    /// The object has this key twice.
    KeyTwice(String),
    /// Half of a surrogate pair (`\ud83d` alone), which is no character.
    HalfPair,
    /// The file has more than [`MAX_COLUMNS`] keys.
    TooManyKeys,
    /// The object that starts here has more than [`MAX_ROW_BYTES`] bytes.
    TooLong,
}

/// What a value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

/// A key of an object and where its value is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The key's place in [`Objects::keys`].
    pub key: usize,
    /// The line of the file the key is on.
    pub line: u64,
    pub kind: Kind,
    /// The value in the object's text.
    at: Range<usize>,
}

/// A row of the file. It has no `Debug`, which would put the file's text in a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Object {
    /// Its place among the objects, and the line it starts on, from 1.
    pub number: u64,
    pub line: u64,
    /// In the file's order. A key that is not here is missing in this object, which is not a `null`.
    pub members: Vec<Member>,
    text: String,
}

impl Object {
    /// The value of `m` as the file has it: a number's digits, a string with its quotes and escapes, an
    /// array or an object with everything in it.
    pub fn raw(&self, m: &Member) -> &str {
        &self.text[m.at.clone()]
    }

    /// What the string of `m` says; the raw text of any other value.
    pub fn text(&self, m: &Member) -> Cow<'_, str> {
        let raw = self.raw(m);
        // It was read before: every escape is one.
        if m.kind == Kind::String { unescaped(&raw[1..raw.len() - 1]).unwrap_or_default() } else { raw.into() }
    }

    /// The member of the key at `key` in [`Objects::keys`].
    pub fn get(&self, key: usize) -> Option<&Member> {
        self.members.iter().find(|m| m.key == key)
    }
}

/// Where the reading of the file is, between two objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Start,
    /// After `[`, where the array may end.
    First,
    /// After a comma of the array.
    Next,
    /// After an object of the array.
    After,
    /// Before an object of JSON Lines; `fresh`: on another line than the one before it.
    Line {
        fresh: bool,
    },
    /// After `]`.
    End,
}

/// The objects of a file, in order. After an error there are no more.
pub struct Objects<R> {
    source: Source<R>,
    form: Option<Form>,
    place: Place,
    keys: Keys,
    /// The piece of text being read, and how far.
    text: String,
    at: usize,
    /// The place of the next character.
    line: u64,
    character: u64,
    rows: u64,
    /// The bytes of the last object, about as many as the next will have.
    last: usize,
    /// The most bytes of an object: [`MAX_ROW_BYTES`].
    most: usize,
    state: State,
}

impl<R: Read> Objects<R> {
    pub fn new(input: R, charset: Charset) -> Self {
        Self {
            source: Source::new(input, charset),
            form: None,
            place: Place::Start,
            keys: Keys::default(),
            text: String::new(),
            at: 0,
            line: 1,
            character: 1,
            rows: 0,
            last: 0,
            most: MAX_ROW_BYTES,
            state: State::Reading,
        }
    }

    /// How its objects are put together, once the first was read; `None` for an empty file.
    pub fn form(&self) -> Option<Form> {
        self.form
    }

    /// The keys of the objects read so far, each once, in the order they came.
    pub fn keys(&self) -> &[String] {
        &self.keys.names
    }

    /// How many bytes of the file have been read, for a progress line.
    pub fn bytes(&self) -> u64 {
        self.source.bytes
    }

    /// What was read, once every object was. `None` before the end and after an error.
    pub fn whole(&self) -> Option<Whole> {
        (self.state == State::Ended).then(|| Whole {
            rows: self.rows,
            bytes: self.source.bytes,
            hash: self.source.hash.finish(),
        })
    }

    /// `why` at the next character, between two objects: what is there is read on for the message.
    fn here(&mut self, why: WhyNot) -> NotRead {
        let (row, line, character) = (self.rows + 1, self.line, self.character);
        let mut after = String::new();
        while after.chars().count() < NEAR && self.fill().is_ok_and(|more| more) {
            let rest = &self.text[self.at..];
            after.extend(rest.chars().take(NEAR - after.chars().count()));
            self.at = self.text.len();
        }
        NotRead { row, line, character, why, near: Some(Near { before: String::new(), after }) }
    }

    /// Read on past `text`.
    fn passed(&mut self, text: &str) {
        (self.line, self.character) = after(text, self.line, self.character);
    }

    /// Have at least one character to read, or `false` at the end of the file.
    fn fill(&mut self) -> Result<bool, NotRead> {
        if self.at < self.text.len() {
            return Ok(true);
        }
        self.at = 0;
        let more = self.source.more(&mut self.text);
        more.map_err(|why| NotRead {
            row: self.rows + 1,
            line: self.line,
            character: self.character,
            why: WhyNot::Source(why),
            near: None,
        })
    }

    /// The next character that is no space, which is not read yet, and whether a line ended before it.
    fn peek(&mut self) -> Result<(Option<u8>, bool), NotRead> {
        let mut ended = false;
        while self.fill()? {
            let (from, to) = (self.at, skip_ws(self.text.as_bytes(), self.at));
            for b in &self.text.as_bytes()[from..to] {
                if *b == b'\n' {
                    (self.line, self.character, ended) = (self.line + 1, 1, true);
                } else {
                    self.character += 1;
                }
            }
            self.at = to;
            if let Some(b) = self.text.as_bytes().get(to) {
                return Ok((Some(*b), ended));
            }
        }
        Ok((None, ended))
    }

    /// Read the character [`Objects::peek`] saw, one of a single byte.
    fn take(&mut self, place: Place) {
        self.at += 1;
        self.character += 1;
        self.place = place;
    }

    fn object(&mut self) -> Result<Option<Object>, NotRead> {
        loop {
            let (next, ended) = self.peek()?;
            match (self.place, next) {
                (Place::Start, Some(b'[')) => {
                    self.form = Some(Form::Array);
                    self.take(Place::First);
                }
                (Place::Start, Some(b'{')) => {
                    self.form = Some(Form::Lines);
                    self.place = Place::Line { fresh: true };
                }
                (Place::Start, Some(_)) => return Err(self.here(WhyNot::Start)),
                (Place::Start | Place::Line { .. } | Place::End, None) => return Ok(None),
                (Place::End, Some(_)) => return Err(self.here(WhyNot::AfterArray)),
                (_, None) => return Err(self.here(WhyNot::Unfinished)),
                (Place::First, Some(b']')) | (Place::After, Some(b']')) => self.take(Place::End),
                (Place::After, Some(b',')) => self.take(Place::Next),
                (Place::After, Some(_)) => return Err(self.here(WhyNot::Syntax)),
                (Place::Line { fresh: false }, Some(b'{')) if !ended => return Err(self.here(WhyNot::SameLine)),
                (place, Some(b'{')) => {
                    let object = self.read()?;
                    self.place =
                        if let Place::Line { .. } = place { Place::Line { fresh: false } } else { Place::After };
                    return Ok(Some(object));
                }
                (_, Some(b)) => {
                    let value = matches!(b, b'"' | b'[' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n');
                    return Err(self.here(if value { WhyNot::NotAnObject } else { WhyNot::Syntax }));
                }
            }
        }
    }

    /// The object that starts at the next character.
    fn read(&mut self) -> Result<Object, NotRead> {
        let number = self.rows + 1;
        let (line, character) = (self.line, self.character);
        let mut text = String::with_capacity(self.last + self.last / 8);
        let mut end = End::default();
        // The bytes up to the one that closes it, whatever is in it.
        let whole = loop {
            let more = self.fill().map_err(|e| {
                // The object's text is counted once it is whole.
                let (line, character) = after(&text, line, character);
                NotRead { line, character, ..e }
            })?;
            if !more {
                break false;
            }
            let rest = &self.text[self.at..];
            let (read, closed) = end.find(rest.as_bytes());
            if text.len() + read > self.most {
                break false;
            }
            text.push_str(&rest[..read]);
            self.at += read;
            if closed {
                break true;
            }
        };
        let place = |at: usize, why| {
            let (line, character) = after(&text[..at], line, character);
            NotRead { row: number, line, character, why, near: Some(Near::at(&text, at)) }
        };
        let members = match members(&text, line, number, &mut self.keys) {
            Ok(members) if whole => members,
            // What is wrong with it is said rather than that it does not end.
            Err((at, why)) if at < text.len() => return Err(place(at, why)),
            _ if self.at < self.text.len() => return Err(NotRead { near: None, ..place(0, WhyNot::TooLong) }),
            _ => return Err(place(text.len(), WhyNot::Unfinished)),
        };
        self.passed(&text);
        self.rows = number;
        self.last = text.len();
        Ok(Object { number, line, members, text })
    }
}

impl<R: Read> Iterator for Objects<R> {
    type Item = Result<Object, NotRead>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state != State::Reading {
            return None;
        }
        let object = self.object();
        match &object {
            Ok(Some(_)) => {}
            Ok(None) => self.state = State::Ended,
            Err(_) => self.state = State::Failed,
        }
        object.transpose()
    }
}

/// The line and the character after `text`, which starts at those given.
fn after(text: &str, line: u64, character: u64) -> (u64, u64) {
    let lines = text.bytes().filter(|b| *b == b'\n').count() as u64;
    let last = text.rfind('\n').map_or(text, |i| &text[i + 1..]);
    let from = if lines == 0 { character } else { 1 };
    (line + lines, from + last.chars().count() as u64)
}

/// The keys of a file.
#[derive(Default)]
struct Keys {
    names: Vec<String>,
    places: HashMap<String, usize>,
    /// The last object that has each.
    seen: Vec<u64>,
}

impl Keys {
    /// The place of `name` in object `row`, where it comes after the key at `before`: most objects have
    /// their keys in one order.
    fn place(&mut self, name: &str, before: Option<usize>, row: u64) -> Result<usize, WhyNot> {
        let guess = before.map_or(0, |b| b + 1);
        let known = if self.names.get(guess).is_some_and(|n| n == name) { Some(guess) } else { None };
        let at = match known.or_else(|| self.places.get(name).copied()) {
            Some(at) => at,
            None if self.names.len() == MAX_COLUMNS => return Err(WhyNot::TooManyKeys),
            None => {
                self.names.push(name.into());
                self.places.insert(name.into(), self.names.len() - 1);
                self.seen.push(0);
                self.names.len() - 1
            }
        };
        if std::mem::replace(&mut self.seen[at], row) == row {
            return Err(WhyNot::KeyTwice(name.into()));
        }
        Ok(at)
    }
}

/// Looks for the end of an object by its brackets alone, piece by piece.
#[derive(Default)]
struct End {
    depth: usize,
    string: bool,
    /// After a backslash.
    escape: bool,
}

impl End {
    /// How many bytes of `b` are the object's, and whether it ends with them.
    fn find(&mut self, b: &[u8]) -> (usize, bool) {
        let mut i = 0;
        while i < b.len() {
            if self.escape {
                (self.escape, i) = (false, i + 1);
                continue;
            }
            let stop = |c: &u8| {
                if self.string { matches!(c, b'"' | b'\\') } else { matches!(c, b'"' | b'{' | b'}' | b'[' | b']') }
            };
            let Some(n) = b[i..].iter().position(stop) else { return (b.len(), false) };
            i += n + 1;
            match b[i - 1] {
                b'"' => self.string = !self.string,
                b'\\' => self.escape = true,
                b'{' | b'[' => self.depth += 1,
                _ => self.depth -= 1,
            }
            if self.depth == 0 {
                return (i, true);
            }
        }
        (i, false)
    }
}

/// Where `text` is wrong, and why; at its end, when it is only not finished.
type Bad = (usize, WhyNot);

/// The members of the object `text`, the `row`th of the file, on its line `line`.
fn members(text: &str, mut line: u64, row: u64, keys: &mut Keys) -> Result<Vec<Member>, Bad> {
    let b = text.as_bytes();
    let mut out: Vec<Member> = Vec::with_capacity(keys.names.len().min(64));
    // The lines up to here are counted.
    let mut counted = 0;
    let mut i = skip_ws(b, 1);
    if b.get(i) == Some(&b'}') {
        return Ok(out);
    }
    loop {
        let from = i;
        i = string(b, i)?;
        let name = unescaped(&text[from + 1..i - 1]).map_err(|at| (from + 1 + at, WhyNot::HalfPair))?;
        line += b[counted..from].iter().filter(|b| **b == b'\n').count() as u64;
        counted = from;
        let key = keys.place(&name, out.last().map(|m| m.key), row).map_err(|why| (from, why))?;
        i = expect(b, skip_ws(b, i), b':')?;
        let from = skip_ws(b, i);
        let kind;
        (kind, i) = value(b, from)?;
        if kind == Kind::String {
            unescaped(&text[from + 1..i - 1]).map_err(|at| (from + 1 + at, WhyNot::HalfPair))?;
        }
        out.push(Member { key, line, kind, at: from..i });
        i = skip_ws(b, i);
        if b.get(i) == Some(&b'}') {
            return Ok(out);
        }
        i = skip_ws(b, expect(b, i, b',')?);
    }
}

fn expect(b: &[u8], i: usize, what: u8) -> Result<usize, Bad> {
    if b.get(i) == Some(&what) { Ok(i + 1) } else { Err((i, WhyNot::Syntax)) }
}

/// The value at `b[i]`: what it is, and where it ends.
fn value(b: &[u8], i: usize) -> Result<(Kind, usize), Bad> {
    // One that the text ends in is not finished, rather than wrong.
    let bad = |unfinished: bool| (if unfinished { b.len() } else { i }, WhyNot::Syntax);
    let word = |word: &str, kind| match b[i..].starts_with(word.as_bytes()) {
        true => Ok((kind, i + word.len())),
        false => Err(bad(word.as_bytes().starts_with(&b[i..]))),
    };
    match b.get(i) {
        Some(b'"') => Ok((Kind::String, string(b, i)?)),
        Some(b'{') => Ok((Kind::Object, nested(b, i)?)),
        Some(b'[') => Ok((Kind::Array, nested(b, i)?)),
        Some(b't') => word("true", Kind::Bool),
        Some(b'f') => word("false", Kind::Bool),
        Some(b'n') => word("null", Kind::Null),
        Some(b'-' | b'0'..=b'9') => {
            let digits = |c: &u8| matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9');
            number(b, i).map(|end| (Kind::Number, end)).ok_or_else(|| bad(b[i..].iter().all(digits)))
        }
        _ => Err((i, WhyNot::Syntax)),
    }
}

/// The end of the array or the object at `b[i]`, however deep: it is read without recursion.
fn nested(b: &[u8], i: usize) -> Result<usize, Bad> {
    // What each one that is open ends with.
    let mut open: Vec<u8> = Vec::new();
    let mut i = i;
    loop {
        // Here a value starts.
        match b.get(i) {
            Some(c @ (b'{' | b'[')) => {
                let end = if *c == b'{' { b'}' } else { b']' };
                i = skip_ws(b, i + 1);
                if b.get(i) != Some(&end) {
                    open.push(end);
                    if end == b'}' {
                        i = key(b, i)?;
                    }
                    continue;
                }
                i += 1;
            }
            _ => i = value(b, i)?.1,
        }
        // Behind it: the end of what it is in, or the next one.
        loop {
            let Some(end) = open.last() else { return Ok(i) };
            i = skip_ws(b, i);
            if b.get(i) == Some(end) {
                open.pop();
                i += 1;
                continue;
            }
            i = skip_ws(b, expect(b, i, b',')?);
            if *end == b'}' {
                i = key(b, i)?;
            }
            break;
        }
    }
}

/// Where the value of the key at `b[i]` starts.
fn key(b: &[u8], i: usize) -> Result<usize, Bad> {
    let i = skip_ws(b, string(b, i)?);
    Ok(skip_ws(b, expect(b, i, b':')?))
}

/// The end of the string at `b[i]`, behind its closing quote.
fn string(b: &[u8], i: usize) -> Result<usize, Bad> {
    let mut i = expect(b, i, b'"')?;
    loop {
        i += b[i..].iter().position(|c| matches!(c, b'"' | b'\\' | 0..0x20)).unwrap_or(b.len() - i);
        match (b.get(i), b.get(i + 1)) {
            (Some(b'"'), _) => return Ok(i + 1),
            (Some(b'\\'), Some(b'u')) => {
                // One that the text ends in is not finished.
                let short = b.len() < i + 6;
                hex4(b, i + 2).map_err(|_| (if short { b.len() } else { i }, WhyNot::Syntax))?;
                i += 6;
            }
            (Some(b'\\'), Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't')) => i += 2,
            (Some(b'\\'), None) => return Err((b.len(), WhyNot::Syntax)),
            _ => return Err((i, WhyNot::Syntax)),
        }
    }
}

/// What the inside of a string says, `Err` with the place of half a surrogate pair.
fn unescaped(inside: &str) -> Result<Cow<'_, str>, usize> {
    let Some(first) = inside.find('\\') else { return Ok(inside.into()) };
    let mut out = String::with_capacity(inside.len());
    let (mut rest, mut from) = (first, 0);
    loop {
        out.push_str(&inside[from..rest]);
        let b = inside.as_bytes();
        let unit = |at: usize| hex4(b, at).map_err(|_| rest);
        from = rest + 2;
        out.push(match b.get(rest + 1) {
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                let high = unit(rest + 2)?;
                from = rest + 6;
                match char::from_u32(high) {
                    Some(c) => c,
                    None if high < 0xDC00 && inside[from..].starts_with("\\u") => {
                        let low = unit(from + 2)?.checked_sub(0xDC00).filter(|l| *l < 0x400).ok_or(rest)?;
                        from += 6;
                        char::from_u32(0x10000 + ((high - 0xD800) << 10) + low).ok_or(rest)?
                    }
                    None => return Err(rest),
                }
            }
            Some(c) => char::from(*c),
            None => return Err(rest),
        });
        match inside[from..].find('\\') {
            Some(n) => rest = from + n,
            None => break,
        }
    }
    out.push_str(&inside[from..]);
    Ok(out.into())
}

#[cfg(test)]
mod tests;
