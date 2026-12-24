//! Keys that are in a file twice ([`Keys`]). The server refuses such a file at the second row, so it is said in
//! the check, with both rows.
//!
//! The first reading keeps a hash of each key of each row, and nothing else. Only when a hash is there twice is
//! the file read again, and the values themselves are compared: what is said is never said of a hash alone.
//!
//! Only what is certain is said. Values are the same when they are written the same, and whole numbers, decimals
//! and UUIDs also when they are written in different ways. What only the server's collation takes for the same is
//! left to the server.

use crate::driver::ValueKind;
use crate::edit::{self, Invalid, TableColumn};
use crate::sql::dialect::Dialect;
use std::cmp::Reverse;
use std::collections::binary_heap::PeekMut;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasher, Hasher, RandomState};

/// The most keys kept of a file, of all its rows: 100 MB of hashes.
const MOST_KEYS: usize = 12_500_000;
/// How many hashes are sorted at a time.
const PIECE: usize = 1 << 20;
/// Of one key: the most values that are there twice the second reading looks at.
const MOST_TWICE: usize = 100_000;
/// The most text of keys it keeps, in bytes.
const MOST_TEXT: usize = 32 << 20;

/// How the values of a column are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Compared {
    Number,
    Uuid,
    /// As the statement has them.
    Written,
}

impl Compared {
    /// For column `c` in a session of dialect `d`.
    pub(super) fn of(d: Dialect, c: &TableColumn) -> Self {
        // The name of the type does not say it: SQLite keeps what a `UUID` column is given as text.
        let uuid = || edit::check_new(d, c, "-") == Err(Invalid::NotUuid);
        match c.kind {
            ValueKind::Integer | ValueKind::Decimal if d.engine().spec().values.input().same_number(c) => Self::Number,
            _ if uuid() => Self::Uuid,
            _ => Self::Written,
        }
    }
}

/// What a row has for a column of a key.
#[derive(Clone, Copy, Debug, Default)]
enum Part {
    /// The column's default, or nothing yet.
    #[default]
    Default,
    Null,
    /// The text from here to there in [`Keys::text`].
    Text(usize, usize),
}

/// A unique key of the table, by the table's columns.
struct Key {
    columns: Vec<usize>,
    /// The places of its columns in [`Keys::parts`].
    parts: Vec<usize>,
    seen: Seen,
}

enum Seen {
    /// The hashes of the first reading.
    First(Hashes),
    /// In the second one: the hashes that are there twice, and the first row that has each.
    Again(HashMap<u64, Option<Had>>),
}

/// A row that has a key.
struct Had {
    row: u64,
    line: u64,
    text: Box<str>,
}

/// The first row that has the key of a later one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Clash {
    pub(super) columns: Vec<usize>,
    pub(super) row: u64,
    pub(super) line: u64,
}

/// The keys of the rows of a file.
pub struct Keys {
    keys: Vec<Key>,
    /// The table's columns that are in a key, and what the row being read has for each.
    columns: Vec<usize>,
    parts: Vec<Part>,
    text: String,
    hasher: RandomState,
    /// How many hashes may still be kept, and how much text.
    room: usize,
    text_room: usize,
    /// There were more than may be kept: nothing is compared.
    pub(super) too_many: bool,
    /// In the second reading: how many rows have a hash of an earlier one and were not looked at yet, and how many
    /// were found to have its key.
    open: u64,
    pub(super) proven: u64,
}

impl Keys {
    /// For the unique keys `keys` of a table, each by its columns ([`Target::keys_filled`]).
    ///
    /// [`Target::keys_filled`]: super::Target::keys_filled
    pub fn new(keys: Vec<Vec<usize>>) -> Self {
        Self::up_to(keys, MOST_KEYS)
    }

    pub(super) fn up_to(keys: Vec<Vec<usize>>, most: usize) -> Self {
        let mut columns: Vec<usize> = keys.iter().flatten().copied().collect();
        columns.sort_unstable();
        columns.dedup();
        let key = |k: Vec<usize>| Key {
            parts: k.iter().filter_map(|c| columns.binary_search(c).ok()).collect(),
            columns: k,
            seen: Seen::First(Hashes::default()),
        };
        Self {
            keys: keys.into_iter().map(key).collect(),
            parts: vec![Part::Default; columns.len()],
            columns,
            text: String::new(),
            hasher: RandomState::new(),
            room: most,
            text_room: MOST_TEXT,
            too_many: false,
            open: 0,
            proven: 0,
        }
    }

    /// A row begins.
    pub(super) fn begin(&mut self) {
        self.text.clear();
        self.parts.fill(Part::Default);
    }

    pub(super) fn null(&mut self, column: usize) {
        if let Ok(at) = self.columns.binary_search(&column) {
            self.parts[at] = Part::Null;
        }
    }

    /// The row has `text` for the table's column `column`, which is `sql` in the statement.
    pub(super) fn value(&mut self, column: usize, how: Compared, text: &str, sql: &str) {
        let Ok(at) = self.columns.binary_search(&column) else { return };
        let from = self.text.len();
        let written = match how {
            Compared::Number => number(text, &mut self.text),
            Compared::Uuid => uuid(text, &mut self.text),
            Compared::Written => false,
        };
        if !written {
            // No number begins so.
            self.text.push('=');
            self.text.push_str(sql);
        }
        self.parts[at] = Part::Text(from, self.text.len());
    }

    /// The row is one the table takes. In the second reading: the keys of it that an earlier row has. `line`: its
    /// line, for a key of these columns.
    pub(super) fn end(&mut self, row: u64, line: impl Fn(&[usize]) -> u64) -> Vec<Clash> {
        let mut out = Vec::new();
        let (parts, text) = (&self.parts, &self.text);
        // A key that a row leaves to the table is not compared at all: which value the table gives is not known.
        let filled = |k: &Key| k.parts.iter().all(|p| !matches!(parts[*p], Part::Default));
        if self.keys.iter().any(|k| !filled(k)) {
            self.keys.retain(filled);
        }
        for k in &mut self.keys {
            let texts = || {
                k.parts.iter().map(|p| match parts[*p] {
                    Part::Text(from, to) => Some(&text[from..to]),
                    Part::Null | Part::Default => None,
                })
            };
            // Two rows with a NULL in it do not have the same key, or the server says so (SQL Server).
            if texts().any(|t| t.is_none()) {
                continue;
            }
            let mut hash = self.hasher.build_hasher();
            for t in texts().flatten() {
                hash.write_usize(t.len());
                hash.write(t.as_bytes());
            }
            let hash = hash.finish();
            match &mut k.seen {
                Seen::First(hashes) => {
                    let Some(room) = self.room.checked_sub(1) else {
                        self.too_many = true;
                        break;
                    };
                    self.room = room;
                    hashes.push(hash);
                }
                Seen::Again(twice) => {
                    let Some(had) = twice.get_mut(&hash) else { continue };
                    let whole: String = texts().flatten().map(|t| format!("{}:{t}", t.len())).collect();
                    match had {
                        Some(h) if *h.text == *whole => {
                            self.open = self.open.saturating_sub(1);
                            self.proven += 1;
                            out.push(Clash { columns: k.columns.clone(), row: h.row, line: h.line });
                        }
                        // The same hash of another value.
                        Some(_) => self.open = self.open.saturating_sub(1),
                        None => {
                            // Without room for this one there is none for a later one either, which could be
                            // the second row with this key.
                            let room = self.text_room.checked_sub(whole.len());
                            self.text_room = room.unwrap_or(0);
                            if room.is_some() {
                                *had = Some(Had { row, line: line(&k.columns), text: whole.into() });
                            }
                        }
                    }
                }
            }
        }
        if self.too_many {
            self.keys.clear();
        }
        out
    }

    /// In the second reading: there may be more rows with a key of an earlier one than were found.
    pub(super) fn more(&self) -> bool {
        self.open > 0
    }

    /// Every row was read: what a second reading has to look at, or `None` when no key can be there twice.
    pub fn again(self) -> Option<Self> {
        let mut open = 0;
        let mut keys = Vec::new();
        for k in self.keys {
            let Seen::First(hashes) = k.seen else { continue };
            let (twice, more) = hashes.twice();
            open += more;
            if !twice.is_empty() {
                keys.push(Key { seen: Seen::Again(twice.into_iter().map(|h| (h, None)).collect()), ..k });
            }
        }
        (!keys.is_empty()).then_some(Self { keys, open, ..self })
    }
}

/// Hashes, sorted a piece at a time: a growing list would take twice their memory while it moves.
#[derive(Default)]
struct Hashes {
    sorted: Vec<Vec<u64>>,
    open: Vec<u64>,
}

impl Hashes {
    fn push(&mut self, hash: u64) {
        if self.open.capacity() == 0 && !self.sorted.is_empty() {
            self.open.reserve_exact(PIECE);
        }
        self.open.push(hash);
        if self.open.len() == PIECE {
            self.close();
        }
    }

    fn close(&mut self) {
        let mut piece = std::mem::take(&mut self.open);
        piece.sort_unstable();
        self.sorted.push(piece);
    }

    /// Those that are there more than once, [`MOST_TWICE`] of them at most, and how many there are beyond the
    /// first of each.
    fn twice(mut self) -> (Vec<u64>, u64) {
        self.close();
        let first = |(i, p): (usize, &Vec<u64>)| p.first().map(|h| Reverse((*h, i, 0)));
        let mut next: BinaryHeap<Reverse<(u64, usize, usize)>> =
            self.sorted.iter().enumerate().filter_map(first).collect();
        let (mut twice, mut count, mut last) = (Vec::new(), 0, None);
        while let Some(mut top) = next.peek_mut() {
            let Reverse((hash, piece, at)) = *top;
            if last == Some(hash) {
                count += 1;
                if twice.last() != Some(&hash) && twice.len() < MOST_TWICE {
                    twice.push(hash);
                }
            }
            last = Some(hash);
            match self.sorted[piece].get(at + 1) {
                Some(h) => *top = Reverse((*h, piece, at + 1)),
                None => drop(PeekMut::pop(top)),
            }
        }
        (twice, count)
    }
}

/// Write the number `text` in one way for all ways to write it. `false`: it is not digits alone.
fn number(text: &str, out: &mut String) -> bool {
    let (minus, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    if whole.len() + part.len() == 0 || !all_digits(whole) || !all_digits(part) {
        return false;
    }
    let (whole, part) = (whole.trim_start_matches('0'), part.trim_end_matches('0'));
    if minus && whole.len() + part.len() > 0 {
        out.push('-');
    }
    out.push_str(whole);
    out.push('.');
    out.push_str(part);
    true
}

/// Write the UUID `text` as its 32 digits. `false`: it is none.
fn uuid(text: &str, out: &mut String) -> bool {
    let inner = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')).unwrap_or(text);
    let digits = || inner.bytes().filter(|b| *b != b'-');
    if digits().count() != 32 || !digits().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    out.extend(digits().map(|b| char::from(b.to_ascii_lowercase())));
    true
}

#[cfg(test)]
mod tests;
