//! The statements that put the rows of a file into a table: several rows in each ([`Statements`]).

use super::columns::Target;
use super::instants;
use super::json::values::{same_json, same_numbers};
use super::values::{Checker, Line};
use crate::driver::ArrayElement;

/// How long a statement grows before the next one starts, where the server takes one so long. A
/// longer row has one of its own.
pub const STATEMENT_BYTES: usize = 512 << 10;

/// One `INSERT` of rows of the file, in its order. Rows between them may have been left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    /// The numbers of its first and its last row in the file, from 1, and how many it has.
    pub first: u64,
    pub last: u64,
    pub rows: u64,
    /// No row was sent before it.
    pub starts: bool,
    /// The table's columns the statement answers, and the text sent for each, a row each.
    pub back: Vec<usize>,
    sent: Vec<Vec<Sent>>,
    /// Where the first row starts in `sql`.
    head: usize,
    /// Its rows, in order.
    places: Vec<Place>,
}

/// Where a row of a [`Statement`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    /// Where it ends in the statement.
    end: usize,
    /// Its number, and the line of the file it starts on.
    row: u64,
    line: u64,
}

/// What was sent for a value the server alone can judge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Sent {
    /// The column's default, whatever it is.
    Default,
    Value(Option<String>),
    /// An array of a JSON file: `1.0` may come back as `1`, and an object with other blanks.
    Items(String, ArrayElement),
    /// Timestamps with a time zone in an array or a range, which come back at the session's offset.
    Instants(String),
}

impl Sent {
    fn is(&self, stored: &Option<String>) -> bool {
        match (self, stored) {
            (Sent::Default, _) => true,
            (Sent::Value(sent), _) => sent == stored,
            (Sent::Items(sent, ArrayElement::Number), Some(stored)) => same_numbers(sent, stored),
            (Sent::Items(sent, ArrayElement::Json), Some(stored)) => same_json(sent, stored),
            (Sent::Instants(sent), Some(stored)) => instants::same(sent, stored),
            (Sent::Items(sent, _) | Sent::Instants(sent), _) => stored.as_ref() == Some(sent),
        }
    }

    fn text(&self) -> Option<String> {
        match self {
            Sent::Default => None,
            Sent::Value(sent) => sent.clone(),
            Sent::Items(sent, _) | Sent::Instants(sent) => Some(sent.clone()),
        }
    }
}

/// A value the server stored as another text than the file has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredElse {
    /// The row, from 1, and the table's column, from 0.
    pub row: u64,
    pub column: usize,
    pub sent: Option<String>,
    pub stored: Option<String>,
}

impl Statement {
    /// The statement of its first `n` rows only.
    pub(crate) fn first_rows(&self, n: usize) -> Option<String> {
        let (end, last) = (self.places.get(n.checked_sub(1)?)?.end, self.places.last()?.end);
        Some(format!("{}{}", &self.sql[..end], &self.sql[last..]))
    }

    /// The statement of its row `i` alone, from 0.
    pub(crate) fn row_alone(&self, i: usize) -> Option<String> {
        let (end, last) = (self.places.get(i)?.end, self.places.last()?.end);
        let from = if i == 0 { self.head } else { self.places.get(i - 1)?.end + BETWEEN.len() };
        Some(format!("{}{}{}", &self.sql[..self.head], &self.sql[from..end], &self.sql[last..]))
    }

    /// The number and the line of its row `i`, from 0.
    pub(crate) fn place(&self, i: usize) -> Option<(u64, u64)> {
        self.places.get(i).map(|p| (p.row, p.line))
    }

    /// Whether the server stored the values it alone can judge as they were sent. `stored`: the
    /// rows of its answer, read as the server's own text (a simple query's), by a session that
    /// writes dates in ISO: other dates read as two days. A missing row counts as changed.
    pub fn stored_as_sent(&self, stored: &[Vec<Option<String>>]) -> Result<(), StoredElse> {
        for (i, sent) in self.sent.iter().enumerate() {
            for (k, (&column, sent)) in self.back.iter().zip(sent).enumerate() {
                let got = stored.get(i).and_then(|r| r.get(k));
                if !got.is_some_and(|got| sent.is(got)) {
                    let row = self.places.get(i).map_or(self.first, |p| p.row);
                    return Err(StoredElse { row, column, sent: sent.text(), stored: got.cloned().flatten() });
                }
            }
        }
        Ok(())
    }
}

/// What stands between two rows.
const BETWEEN: &str = ", ";

/// Puts rows together into statements.
pub struct Statements {
    head: String,
    tail: String,
    back: Vec<usize>,
    most_rows: usize,
    most_bytes: usize,
    open: Option<Statement>,
    /// A row came already.
    started: bool,
}

impl Statements {
    /// For the rows `c` writes for table `t`.
    pub fn new(c: &Checker, t: &Target) -> Self {
        let (head, tail) = c.around(t).unwrap_or_default();
        let (back, most_rows) = (c.read_back(), c.most_rows());
        let most_bytes = c.most_bytes().map_or(STATEMENT_BYTES, |most| most.min(STATEMENT_BYTES));
        Self { head, tail, back, most_rows, most_bytes, open: None, started: false }
    }

    /// Add the next row. The statement before it, when that one is full.
    pub fn push(&mut self, line: Line) -> Option<Statement> {
        let full = |s: &Statement| {
            s.rows as usize >= self.most_rows
                || s.sql.len() + BETWEEN.len() + line.sql.len() + self.tail.len() > self.most_bytes
        };
        let done = if self.open.as_ref().is_some_and(full) { self.end() } else { None };
        match &mut self.open {
            Some(s) => {
                s.sql.push_str(BETWEEN);
                s.sql.push_str(&line.sql);
                s.rows += 1;
                s.sent.push(line.back);
                s.last = line.row;
                s.places.push(Place { end: s.sql.len(), row: line.row, line: line.line });
            }
            None => {
                let sql = format!("{}{}", self.head, line.sql);
                let back = self.back.clone();
                let places = vec![Place { end: sql.len(), row: line.row, line: line.line }];
                self.open = Some(Statement {
                    sql,
                    head: self.head.len(),
                    first: line.row,
                    last: line.row,
                    rows: 1,
                    starts: !std::mem::replace(&mut self.started, true),
                    back,
                    sent: vec![line.back],
                    places,
                });
            }
        }
        done
    }

    /// The last statement, after the last row.
    pub fn end(&mut self) -> Option<Statement> {
        let mut s = self.open.take()?;
        s.sql.push_str(&self.tail);
        Some(s)
    }
}

#[cfg(test)]
mod tests;
