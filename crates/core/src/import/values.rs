//! Whether the values of a file can go into a table as they are ([`Checker`]). Every row is checked
//! before the first one is sent, by the checks of the edits ([`edit::check_new`]).

use super::Row;
use super::columns::{Mapping, Target};
use crate::driver::ValueKind;
use crate::edit::{self, BytesForm, CheckedBy, EditSql, Invalid, TableColumn, Value};
use crate::sql::dialect::Dialect;
use crate::sql::plan::json;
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
    /// The row alone is a statement longer than the server takes.
    RowTooLong { most: usize },
}

/// A value the table does not take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The row, from 1, and the line of the file it starts on.
    pub row: u64,
    pub line: u64,
    /// The table's column, from 0; `None` when it is the whole row.
    pub column: Option<usize>,
    /// The file's text for it, at most [`MOST_SHOWN`] characters.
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
    /// The values that are NULL, of the columns that go into the table.
    pub nulls: u64,
    /// The first few numbers the server may change, and how many there are.
    pub unsure: Vec<Unsure>,
    pub unsure_count: u64,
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
    pub(super) back: Vec<Option<String>>,
}

/// A column of the table that takes values from the file.
struct Column<'a> {
    /// Its place in the table, and in the file.
    at: usize,
    from: usize,
    column: &'a TableColumn,
    checked_by: CheckedBy,
}

/// Checks the rows of a file one by one against the table, and writes them as SQL.
pub struct Checker<'a> {
    d: Dialect,
    sql: &'a dyn EditSql,
    columns: Vec<Column<'a>>,
    /// The text of a statement around its rows, and the most bytes one may have.
    around: usize,
    most: Option<usize>,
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
            Column { at, from, column: &c.column, checked_by: c.checked_by }
        };
        let columns: Vec<_> = m.pairs().map(column).collect();
        let mut out = Self { d, sql, columns, around: 0, most, found: Found::default() };
        let (head, tail) = out.around(t).ok_or(NotReady::NoColumn)?;
        out.around = head.len() + tail.len();
        Ok(out)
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
        let before = self.found.problem_count;
        let mut cells = Vec::with_capacity(self.columns.len());
        let mut back = Vec::new();
        for c in &self.columns {
            // The reader gives every row the width of the first line.
            let text = row.values.get(c.from).and_then(Option::as_deref);
            let shown =
                text.map(|t| if c.checked_by == CheckedBy::App { as_shown(self.d, c.column, t) } else { t.into() });
            if let Err(why) = fits(self.d, c, shown.as_deref()) {
                self.found.problem(row, Some(c.at), text, why);
                continue;
            }
            self.found.count(self.d, row, c, shown.as_deref());
            let value = shown.map_or(Value::Null, |t| Value::Text(t.into_owned()));
            cells.push(self.sql.value(c.column, &value));
            if c.checked_by == CheckedBy::Server {
                back.push(text.map(str::to_string));
            }
        }
        let sql = format!("({})", cells.join(", "));
        if let Some(most) = self.most.filter(|most| self.around + sql.len() > *most) {
            self.found.problem(row, None, None, Unfit::RowTooLong { most });
        }
        (self.found.problem_count == before).then_some(Line { row: row.number, line: row.line, sql, back })
    }
}

impl Found {
    fn problem(&mut self, row: &Row, column: Option<usize>, text: Option<&str>, why: Unfit) {
        self.problem_count += 1;
        if self.problems.len() < MOST_PROBLEMS {
            let value = text.map(|t| t.chars().take(MOST_SHOWN).collect());
            self.problems.push(Problem { row: row.number, line: row.line, column, value, why });
        }
    }

    /// What the review says of a value that is taken.
    fn count(&mut self, d: Dialect, row: &Row, c: &Column, text: Option<&str>) {
        let Some(text) = text else {
            self.nulls += 1;
            return;
        };
        for number in edit::unsure_numbers(d, c.column, text) {
            self.unsure_count += 1;
            if self.unsure.len() < MOST_EXAMPLES {
                self.unsure.push(Unsure { row: row.number, line: row.line, column: c.at, number });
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
        return if c.column.column.not_null || numbered { Err(Unfit::Null) } else { Ok(()) };
    };
    if c.column.kind == ValueKind::Json && json::parse_any(text).is_err() {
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

fn boolean(text: &str) -> Option<&'static str> {
    let is = |words: [&str; 3]| words.iter().any(|w| text.eq_ignore_ascii_case(w));
    match () {
        () if is(["true", "t", "1"]) => Some("true"),
        () if is(["false", "f", "0"]) => Some("false"),
        () => None,
    }
}

/// `2026-01-02T10:00:00Z` as `2026-01-02 10:00:00+00`, also with a space before the offset.
fn instant(text: &str) -> Option<String> {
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
