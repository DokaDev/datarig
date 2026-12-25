//! Whether the values of a file can go into a table as they are ([`Checker`]). Every row is checked
//! before the first one is sent, by the checks of the edits ([`edit::check_new`]).

use super::Row;
use super::columns::{Mapping, Target, TargetColumn};
use super::instants;
use super::json::values::{Put, put, wrapped};
use super::json::{self, Object};
use super::keys::{Compared, Keys};
use super::statements::Sent;
use crate::driver::{KeyRow, ValueKind};
use crate::edit::{self, BytesForm, CheckedBy, EditSql, Invalid, TableColumn, Value};
use crate::sql::dialect::Dialect;
use crate::sql::plan::json::parse_any;
use std::borrow::Cow;

/// The most problems that are kept to be shown; all are counted.
pub const MOST_PROBLEMS: usize = 1000;
/// The most characters of a value that are kept to be shown.
pub const MOST_SHOWN: usize = 200;
/// The most numbers kept as examples of those the server may change.
const MOST_EXAMPLES: usize = 3;

/// Why a value, or a row, cannot go into the table as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unfit {
    /// NULL in a column that takes none, or that would be numbered instead.
    Null,
    /// Not a value of the column's type, or one the server would store as another.
    Invalid(Invalid),
    /// Not JSON.
    NotJson,
    /// The object lacks the key, and the column has nothing to put there: it needs a value, or the table
    /// would number this row among the file's own numbers.
    Missing,
    /// An array or an object of a JSON file in a column that is of neither.
    Nested,
    /// An array of a JSON file has an element the column's type of array does not take.
    Element,
    /// A number of a JSON file in a column of bits: `101` could be five or a hundred and one.
    BitsAsNumber,
    /// The row alone is a statement longer than the server takes.
    RowTooLong { most: usize },
    /// An earlier row of the file, `row` on line `line`, has the same values in these columns of the table, which
    /// are a unique key.
    KeyTwice { columns: Vec<usize>, row: u64, line: u64 },
    /// The row has no value for a column of the key by which rows that are in the table are left out, so it cannot be
    /// told whether it is one of them.
    NoKey,
    /// A date whose month or day is 0, which the session refuses ([`ZeroDates`]).
    ZeroDate,
}

/// The dates with a zero that a session refuses, by its settings: `0000-00-00` (at midnight), and every other one
/// whose month or day is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZeroDates {
    pub whole: bool,
    pub part: bool,
}

impl ZeroDates {
    /// Whether it refuses `text`, a date (`YYYY-MM-DD`), or one and a time: with a time, `0000-00-00` is a date with a zero
    /// like another.
    fn refuse(self, text: &str) -> bool {
        if edit::input::zero_date(text) {
            return self.whole;
        }
        self.part && text.get(5..10).is_some_and(|day| day.starts_with("00") || day.ends_with("00"))
    }
}

/// A value the table does not take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The row, from 1, and the line of the file it starts on.
    pub row: u64,
    pub line: u64,
    /// The table's column, from 0; `None` when it is the whole row.
    pub column: Option<usize>,
    /// The file's text for it, at most [`MOST_SHOWN`] characters; for a key ([`Unfit::KeyTwice`]) that of each of
    /// its columns, with commas between.
    pub value: Option<String>,
    pub why: Unfit,
}

/// A number the server may store with another last digit ([`edit::unsure_numbers`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsure {
    pub row: u64,
    pub line: u64,
    pub column: usize,
    pub number: String,
}

/// What a reading of the file found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The first [`MOST_PROBLEMS`] problems, in the file's order, and how many there are.
    pub problems: Vec<Problem>,
    pub problem_count: u64,
    /// There may be more than were counted: rows with a key of an earlier one.
    pub more_problems: bool,
    /// The values that are NULL, of the columns that go into the table.
    pub nulls: u64,
    /// The first few numbers the server may change, and how many there are.
    pub unsure: Vec<Unsure>,
    pub unsure_count: u64,
    /// Of a JSON file: how many objects lack the key that goes into a column, by the table's column.
    pub missing: Vec<(usize, u64)>,
    /// The JSON strings that are JSON themselves, in columns that hold JSON: they stay strings.
    pub wrapped: u64,
    /// The first row: what is sent for each of the table's columns it gives a value to, as SQL.
    pub first: Option<Vec<(usize, String)>>,
    /// The first key that no object before had when the columns were chosen.
    pub late: Option<LateKey>,
    /// The file has more keys than are compared: those that are in it twice were not looked for.
    pub keys_left_out: bool,
}

/// What [`Found`] counts of the values that go in, of one row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Says {
    nulls: u64,
    unsure: Vec<Unsure>,
    unsure_count: u64,
    missing: Vec<(usize, u64)>,
    wrapped: u64,
}

/// The rows with a key of an earlier one ([`Checker::twice`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Twice {
    /// The first [`MOST_PROBLEMS`], and how many were found.
    pub problems: Vec<Problem>,
    pub count: u64,
    /// There may be more.
    pub more: bool,
}

/// A key of a JSON file that was not known yet when its keys were matched with the columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LateKey {
    /// Its place in [`Objects::keys`](super::json::Objects::keys).
    pub key: usize,
    pub row: u64,
    pub line: u64,
}

/// Why nothing can be imported with a mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotReady {
    /// No column of the file goes into the table.
    NoColumn,
    /// These columns of the table need a value and get none ([`Mapping::missing`]).
    Missing(Vec<usize>),
}

/// A row that the table takes, as SQL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The row's number, and the line of the file it starts on, from 1.
    pub(super) row: u64,
    pub(super) line: u64,
    /// `(value, …)`, a value per column that goes into the table.
    pub(super) sql: String,
    /// The text of each value to be read back ([`CheckedBy::Server`]), in the columns' order.
    pub(super) back: Vec<Sent>,
    /// Its value for each column of [`Checker::by_key`], as SQL.
    key: Vec<String>,
    /// What the review says of its values, where the row may still be left out ([`Found::goes_in`]).
    says: Option<Box<Says>>,
}

impl Line {
    pub fn number(&self) -> u64 {
        self.row
    }

    /// The line of the file it starts on.
    pub fn line(&self) -> u64 {
        self.line
    }

    /// How many bytes it is as SQL.
    pub fn bytes(&self) -> usize {
        self.sql.len()
    }

    /// The row by its key ([`Checker::by_key`]).
    pub fn by_key(&self) -> KeyRow {
        KeyRow { row: self.row, line: self.line, key: self.key.clone() }
    }
}

/// A column of the table that takes values from the file.
struct Column<'a> {
    /// Its place in the table, and in the file.
    at: usize,
    from: usize,
    of: &'a TargetColumn,
    column: &'a TableColumn,
    checked_by: CheckedBy,
    /// How its values are compared, when it is in a key.
    compared: Compared,
    /// It holds JSON, and `true` and `false` are 1 and 0 in it.
    json: bool,
    flag: bool,
    /// It holds timestamps with a time zone among other marks ([`instants::held_by`]).
    instants: bool,
}

/// What a row has for a column: the value, what is shown of it, and its line.
struct Given<'r> {
    value: Result<Put<'r>, Unfit>,
    shown: Option<&'r str>,
    line: u64,
}

/// Checks the rows of a file one by one against the table, and writes them as SQL.
pub struct Checker<'a> {
    d: Dialect,
    zero_dates: ZeroDates,
    sql: &'a dyn EditSql,
    columns: Vec<Column<'a>>,
    /// The text of a statement around its rows, and the most bytes one may have.
    around: usize,
    most: Option<usize>,
    /// The columns of the file that are known.
    width: usize,
    /// The keys no two rows may have the same values of, when they are looked at.
    keys: Option<Keys>,
    /// The table's columns of the key by which rows are left out ([`Checker::by_key`]).
    left_out_by: Vec<usize>,
    /// The first [`MOST_PROBLEMS`] rows with a key of an earlier one.
    clashes: Vec<Problem>,
    pub found: Found,
}

impl<'a> Checker<'a> {
    /// For rows whose columns go into `t` as `m` says, in a session of dialect `d` that takes
    /// statements of at most `most` bytes (`None`: of any length).
    pub fn new(
        d: Dialect,
        sql: &'a dyn EditSql,
        t: &'a Target,
        m: &Mapping,
        most: Option<usize>,
    ) -> Result<Self, NotReady> {
        let missing = m.missing(t);
        if !missing.is_empty() {
            return Err(NotReady::Missing(missing));
        }
        let column = |(at, from): (usize, usize)| {
            let c = &t.columns[at];
            let json = c.column.kind == ValueKind::Json || c.meta.json;
            let flag = edit::is_flag(d, &c.column);
            let compared = Compared::of(d, &c.column);
            let instants = instants::held_by(c.column.column.checked_type());
            Column { at, from, of: c, column: &c.column, checked_by: c.checked_by, compared, json, flag, instants }
        };
        let columns: Vec<_> = m.pairs().map(column).collect();
        let (width, found) = (m.width(), Found::default());
        let (keys, left_out_by, clashes) = (None, Vec::new(), Vec::new());
        let zero_dates = ZeroDates::default();
        let mut out = Self { d, zero_dates, sql, columns, around: 0, most, width, keys, left_out_by, clashes, found };
        let (head, tail) = out.around(t).ok_or(NotReady::NoColumn)?;
        out.around = head.len() + tail.len();
        Ok(out)
    }

    /// Look at the keys of the rows too: in a first reading, or in the second one ([`Keys::again`]).
    pub fn with_keys(mut self, keys: Keys) -> Self {
        self.keys = Some(keys);
        self
    }

    /// Rows are left out by the key on the table's columns `key`: every one has to have a value for each, and
    /// [`Line::by_key`] has them. What the review counts of its values is then with each row ([`Found::goes_in`]).
    pub fn by_key(mut self, key: &[usize]) -> Self {
        self.left_out_by = key.to_vec();
        self
    }

    /// The session refuses these dates.
    pub fn without(mut self, dates: ZeroDates) -> Self {
        self.zero_dates = dates;
        self
    }

    /// Every row was read: what was found, and what a second reading has to look at.
    pub fn done(mut self) -> (Found, Option<Keys>) {
        self.found.keys_left_out = self.keys.as_ref().is_some_and(|k| k.too_many);
        (self.found, self.keys.and_then(Keys::again))
    }

    /// In a second reading: it has nothing more to find, or as many as are kept.
    pub fn settled(&self) -> bool {
        self.keys.as_ref().is_none_or(|k| !k.more()) || self.clashes.len() >= MOST_PROBLEMS
    }

    /// After the second reading: the rows with a key of an earlier one.
    pub fn twice(self) -> Twice {
        let (count, more) = self.keys.map_or((0, false), |k| (k.proven, k.more()));
        Twice { problems: self.clashes, count, more }
    }

    /// The text of a statement before its rows and after them ([`EditSql::insert_rows`]).
    pub(super) fn around(&self, t: &Target) -> Option<(String, String)> {
        let columns: Vec<_> = self.columns.iter().map(|c| c.column).collect();
        let back: Vec<_> =
            self.columns.iter().filter(|c| c.checked_by == CheckedBy::Server).map(|c| c.column).collect();
        if columns.is_empty() { None } else { self.sql.insert_rows(&t.table, &columns, &back) }
    }

    pub(super) fn most_rows(&self) -> usize {
        self.sql.most_rows()
    }

    /// The most bytes a statement may have.
    pub(super) fn most_bytes(&self) -> Option<usize> {
        self.most
    }

    /// The table's columns whose values are read back, in the statement's order.
    pub(super) fn read_back(&self) -> Vec<usize> {
        self.columns.iter().filter(|c| c.checked_by == CheckedBy::Server).map(|c| c.at).collect()
    }

    /// `row` as SQL, or `None` when it has a problem, which [`Checker::found`] then has.
    pub fn line(&mut self, row: &Row) -> Option<Line> {
        self.of_row(|checker| {
            checker.written(row.number, row.line, |c| {
                // The reader gives every row the width of the first line.
                let shown = row.values.get(c.from).and_then(Option::as_deref);
                Given { value: Ok(shown.map_or(Put::Null, |t| Put::Text(t.into()))), shown, line: row.line }
            })
        })
    }

    /// `written` writes a row. Where the row may be left out, what it adds to the counts of the review goes with it.
    fn of_row(&mut self, written: impl FnOnce(&mut Self) -> Option<Line>) -> Option<Line> {
        if self.left_out_by.is_empty() {
            return written(self);
        }
        let before = self.found.says(Says::default());
        let line = written(self);
        let says = self.found.says(before);
        line.map(|line| Line { says: (says != Says::default()).then(|| Box::new(says)), ..line })
    }

    /// [`Checker::line`] for an object of a JSON file, whose keys are the file's columns.
    pub fn object(&mut self, o: &Object) -> Option<Line> {
        if self.found.late.is_none() {
            let late = o.members.iter().find(|m| m.key >= self.width);
            self.found.late = late.map(|m| LateKey { key: m.key, row: o.number, line: m.line });
        }
        self.of_row(|checker| {
            let strings = checker.columns.iter().filter(|c| c.json).filter_map(|c| o.get(c.from));
            let is_wrapped = |m: &&json::Member| m.kind == json::Kind::String && wrapped(&o.text(m));
            checker.found.wrapped += strings.filter(is_wrapped).count() as u64;
            let d = checker.d;
            checker.written(o.number, o.line, |c| match o.get(c.from) {
                None => Given { value: Ok(Put::Default), shown: None, line: o.line },
                Some(m) => Given {
                    value: put(d, c.column, (c.json, c.flag, c.of.enum_array), o, m),
                    shown: Some(o.raw(m)),
                    line: m.line,
                },
            })
        })
    }

    fn written<'r>(&mut self, row: u64, line: u64, given: impl Fn(&Column) -> Given<'r>) -> Option<Line> {
        let before = self.found.problem_count;
        let mut first = if self.found.first.is_none() { Some(Vec::new()) } else { None };
        let mut cells = Vec::with_capacity(self.columns.len());
        let mut back = Vec::new();
        let mut key = vec![String::new(); self.left_out_by.len()];
        if let Some(keys) = &mut self.keys {
            keys.begin();
        }
        for c in &self.columns {
            let Given { value, shown, line } = given(c);
            let server = c.checked_by == CheckedBy::Server;
            let of_key = self.left_out_by.iter().position(|k| *k == c.at);
            let (value, sent) = match value {
                Err(why) => {
                    self.found.problem((row, line), Some(c.at), shown, why);
                    continue;
                }
                Ok(Put::Default) if c.of.required() || c.of.gives_numbers() => {
                    self.found.problem((row, line), Some(c.at), None, Unfit::Missing);
                    continue;
                }
                Ok(Put::Default) => {
                    self.found.lacks(c.at, 1);
                    (Value::Default, Sent::Default)
                }
                Ok(Put::Number(n)) => {
                    if let Some(k) = of_key {
                        key[k] = n.to_string();
                    }
                    if let Some(first) = &mut first {
                        first.push((c.at, n.to_string()));
                    }
                    if let Some(keys) = &mut self.keys {
                        keys.value(c.at, c.compared, n, n);
                    }
                    cells.push(self.sql.among_rows(c.column, n.to_string()));
                    if server {
                        back.push(Sent::Default);
                    }
                    continue;
                }
                Ok(Put::Items { text, .. }) if c.instants => (Value::Text(text.clone()), Sent::Instants(text)),
                Ok(Put::Items { text, of }) => (Value::Text(text.clone()), Sent::Items(text, of)),
                Ok(value) => {
                    let text = if let Put::Text(t) = value { Some(t) } else { None };
                    let stored = text.as_deref().map(|t| if server { t.into() } else { as_shown(self.d, c.column, t) });
                    let dated =
                        matches!(c.column.kind, ValueKind::Date | ValueKind::Timestamp | ValueKind::TimestampTz);
                    let zero = dated && stored.as_deref().is_some_and(|t| self.zero_dates.refuse(t));
                    let fit = fits(self.d, c, stored.as_deref());
                    if let Err(why) = fit.and(if zero { Err(Unfit::ZeroDate) } else { Ok(()) }) {
                        self.found.problem((row, line), Some(c.at), shown, why);
                        continue;
                    }
                    self.found.count(self.d, (row, line), c, stored.as_deref());
                    let sent = match text.as_deref().filter(|_| server) {
                        Some(t) if c.instants => Sent::Instants(t.to_string()),
                        t => Sent::Value(t.map(str::to_string)),
                    };
                    (stored.map_or(Value::Null, |t| Value::Text(t.into_owned())), sent)
                }
            };
            let cell = self.sql.value(c.column, &value);
            match (of_key, &value) {
                (Some(k), Value::Text(_)) => key[k].clone_from(&cell),
                (Some(_), _) => self.found.problem((row, line), Some(c.at), None, Unfit::NoKey),
                (None, _) => {}
            }
            if let (Some(first), Value::Text(_)) = (&mut first, &value) {
                first.push((c.at, cell.clone()));
            }
            match (&mut self.keys, &value) {
                (Some(keys), Value::Text(text)) => keys.value(c.at, c.compared, text, &cell),
                (Some(keys), Value::Null) => keys.null(c.at),
                (Some(_), Value::Default) | (None, _) => {}
            }
            cells.push(self.sql.among_rows(c.column, cell));
            if server {
                back.push(sent);
            }
        }
        self.found.first = self.found.first.take().or(first);
        let sql = format!("({})", cells.join(", "));
        if let Some(most) = self.most.filter(|most| self.around + sql.len() > *most) {
            self.found.problem((row, line), None, None, Unfit::RowTooLong { most });
        }
        if self.found.problem_count > before {
            return None;
        }
        if let Some(keys) = &mut self.keys {
            let of = |k: usize| self.columns.iter().find(|c| c.at == k).map(&given);
            // A key of one column is where its value is.
            let at = |k: &[usize]| if let [c] = *k { of(c).map_or(line, |g| g.line) } else { line };
            let clashes = keys.end(row, at);
            for clash in clashes.into_iter().take(MOST_PROBLEMS - self.clashes.len()) {
                let at = at(&clash.columns);
                let (column, shown) = match clash.columns[..] {
                    [c] => (Some(c), of(c).and_then(|g| g.shown).map(Cow::Borrowed)),
                    _ => {
                        let shown = clash.columns.iter().map(|c| match of(*c).and_then(|g| g.shown) {
                            None | Some("") => "''",
                            // More is not shown of all of them.
                            Some(t) => t.char_indices().nth(MOST_SHOWN).map_or(t, |(end, _)| &t[..end]),
                        });
                        (None, Some(Cow::Owned(shown.collect::<Vec<_>>().join(", "))))
                    }
                };
                let why = Unfit::KeyTwice { columns: clash.columns, row: clash.row, line: clash.line };
                self.clashes.push(problem((row, at), column, shown.as_deref(), why));
            }
        }
        Some(Line { row, line, sql, back, key, says: None })
    }
}

fn problem((row, line): (u64, u64), column: Option<usize>, text: Option<&str>, why: Unfit) -> Problem {
    Problem { row, line, column, value: text.map(|t| t.chars().take(MOST_SHOWN).collect()), why }
}

impl Found {
    /// Add the problems of a second reading ([`Checker::twice`]) to those of the first.
    pub fn add(&mut self, twice: Twice) {
        self.problems.extend(twice.problems);
        self.problems.sort_by_key(|p| p.row);
        self.problems.truncate(MOST_PROBLEMS);
        self.problem_count += twice.count;
        self.more_problems |= twice.more;
    }

    /// Count what `line`, which is not left out, says of its values.
    pub fn goes_in(&mut self, line: &mut Line) {
        let Some(says) = line.says.take() else { return };
        self.nulls += says.nulls;
        self.unsure_count += says.unsure_count;
        self.wrapped += says.wrapped;
        self.unsure.extend(says.unsure);
        self.unsure.truncate(MOST_EXAMPLES);
        says.missing.into_iter().for_each(|(c, n)| self.lacks(c, n));
    }

    /// Put `of` in the place of the counts of the values, and take them.
    fn says(&mut self, of: Says) -> Says {
        let Says { nulls, unsure, unsure_count, missing, wrapped } = of;
        Says {
            nulls: std::mem::replace(&mut self.nulls, nulls),
            unsure: std::mem::replace(&mut self.unsure, unsure),
            unsure_count: std::mem::replace(&mut self.unsure_count, unsure_count),
            missing: std::mem::replace(&mut self.missing, missing),
            wrapped: std::mem::replace(&mut self.wrapped, wrapped),
        }
    }

    fn problem(&mut self, at: (u64, u64), column: Option<usize>, text: Option<&str>, why: Unfit) {
        self.problem_count += 1;
        if self.problems.len() < MOST_PROBLEMS {
            self.problems.push(problem(at, column, text, why));
        }
    }

    /// `rows` more objects lack the key for column `column`.
    fn lacks(&mut self, column: usize, rows: u64) {
        match self.missing.iter_mut().find(|(c, _)| *c == column) {
            Some((_, n)) => *n += rows,
            None => self.missing.push((column, rows)),
        }
    }

    /// What the review says of a value that is taken.
    fn count(&mut self, d: Dialect, (row, line): (u64, u64), c: &Column, text: Option<&str>) {
        let Some(text) = text else {
            self.nulls += 1;
            return;
        };
        for number in edit::unsure_numbers(d, c.column, text) {
            self.unsure_count += 1;
            if self.unsure.len() < MOST_EXAMPLES {
                self.unsure.push(Unsure { row, line, column: c.at, number });
            }
        }
    }
}

/// Whether column `c` takes `text` (as a result shows it), and stores it so.
fn fits(d: Dialect, c: &Column, text: Option<&str>) -> Result<(), Unfit> {
    use crate::driver::structure::ColumnFill::{AutoIncrement, IdentityAlways, IdentityByDefault};
    let Some(text) = text else {
        // MySQL and SQLite give a numbered column the next number for NULL.
        let numbered = matches!(c.column.column.fill, IdentityAlways | IdentityByDefault | AutoIncrement);
        return if c.of.not_null() || numbered { Err(Unfit::Null) } else { Ok(()) };
    };
    if c.column.kind == ValueKind::Json && parse_any(text).is_err() {
        return Err(Unfit::NotJson);
    }
    edit::check_new(d, c.column, text).map_err(Unfit::Invalid)
}

/// `text` of a file in the form a result shows the column's values in, which the checks and the SQL
/// of the edits take: other ways to write the same value, none that could be read as two. Text that
/// is in none of them stays as it is, for the checks to refuse.
fn as_shown<'t>(d: Dialect, c: &TableColumn, text: &'t str) -> Cow<'t, str> {
    let shown = match c.kind {
        ValueKind::Bool => boolean(text).map(str::to_string),
        ValueKind::Timestamp | ValueKind::TimestampTz | ValueKind::Time => instant(text),
        ValueKind::Bytes => bytes(d.engine().spec().values.input().bytes_form(), text),
        _ => None,
    };
    shown.map_or(Cow::Borrowed(text), Cow::Owned)
}

pub(super) fn boolean(text: &str) -> Option<&'static str> {
    let is = |words: [&str; 3]| words.iter().any(|w| text.eq_ignore_ascii_case(w));
    match () {
        () if is(["true", "t", "1"]) => Some("true"),
        () if is(["false", "f", "0"]) => Some("false"),
        () => None,
    }
}

/// `2026-01-02T10:00:00Z` as `2026-01-02 10:00:00+00`, also with a space before the offset.
pub(super) fn instant(text: &str) -> Option<String> {
    // Between two digits, so that no other text with a `T` is touched.
    let digit = |b: Option<&u8>| b.is_some_and(u8::is_ascii_digit);
    let b = text.as_bytes();
    let t = b.iter().position(|&c| c == b'T').filter(|&i| i > 0 && digit(b.get(i - 1)) && digit(b.get(i + 1)));
    let mut out = text.to_string();
    if let Some(i) = t {
        out.replace_range(i..=i, " ");
    }
    if let Some(rest) = out.strip_suffix('Z').filter(|r| digit(r.as_bytes().last())) {
        out = format!("{rest}+00");
    } else if let Some((time, offset)) = out.rsplit_once(' ').filter(|(_, o)| o.starts_with(['+', '-'])) {
        out = format!("{time}{offset}");
    }
    Some(out)
}

/// `0x` or `\x` and hexadecimal digits of either case, as `form` writes them.
fn bytes(form: BytesForm, text: &str) -> Option<String> {
    let hex = ["0x", "0X", "\\x"].iter().find_map(|p| text.strip_prefix(p))?;
    Some(match form {
        BytesForm::BackslashX => format!("\\x{hex}"),
        BytesForm::ZeroX => format!("0x{}", hex.to_ascii_uppercase()),
    })
}

#[cfg(test)]
mod tests;
