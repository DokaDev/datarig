//! Which row of a statement the server refused ([`RowSearch`]). The statement's rows are sent once
//! more, fewer each time and each time in a transaction that is rolled back, until the shortest
//! start of it that is still refused is known: its last row is the one.
//!
//! A wrong row would be worse than none, so none is named where one could be: the rows before the
//! statement are not there any more ([`ImportCount::still`](super::ImportCount::still)), and a start of it that is refused
//! for another reason than the statement was says nothing about it. A row whose key is that of another row of the
//! statement is refused with the same words as one before both whose key came in an earlier statement; so
//! the row that was found is sent once more alone, and is the one only when it is refused then too.

use super::Statement;
use std::time::{Duration, Instant};

/// How long the search may take in all: after it the rows of the statement are named together.
pub const SEARCH_WAIT: Duration = Duration::from_secs(10);

/// What the server made of the rows of a [`RowSearch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tried {
    /// It took them; they were rolled back.
    Taken,
    /// It refused one of them, with these words (as [`ImportCount::refused`](super::ImportCount::refused)
    /// has them).
    Refused(String),
    /// Anything else: a lock, a stop, a connection that ended. It says nothing of the rows.
    Failed,
}

/// The search for the row a statement was refused for.
#[derive(Debug)]
pub struct RowSearch {
    statement: Statement,
    /// Why the server refused the whole of it.
    words: String,
    /// The server takes this many of its first rows, and refuses this many.
    taken: usize,
    refused: usize,
    /// It refused those now, and not only among the rows before the statement.
    again: bool,
    /// It took all of them now.
    all_taken: bool,
    /// What it made of the row that was found, alone: it refused it. No need to ask for the first statement,
    /// which had no rows before it.
    alone: Option<bool>,
    given_up: bool,
    until: Instant,
}

impl RowSearch {
    /// `None` for a statement of one row, which says itself which it is.
    pub(super) fn new(statement: Statement, words: String) -> Option<Self> {
        let refused = usize::try_from(statement.rows).ok().filter(|n| *n > 1)?;
        let until = Instant::now() + SEARCH_WAIT;
        let alone = (statement.first == 1).then_some(true);
        let (taken, again, all_taken, given_up) = (0, false, false, false);
        Some(Self { statement, words, taken, refused, again, all_taken, alone, given_up, until })
    }

    /// The time that is left for it.
    pub fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }

    /// The next statement to try, in a transaction of its own that is rolled back whatever comes of it;
    /// `None` at the end of the search.
    pub fn next(&self) -> Option<String> {
        if self.given_up || self.all_taken || self.left().is_zero() {
            return None;
        }
        match self.ends() {
            false => self.statement.first_rows(self.trying()),
            true if self.alone.is_none() => self.statement.row_alone(self.taken),
            true => None,
        }
    }

    /// The shortest start that is refused is known.
    fn ends(&self) -> bool {
        self.again && self.refused - self.taken == 1
    }

    /// How many rows are tried next: half of those in question, and at last all of them.
    fn trying(&self) -> usize {
        if self.refused - self.taken > 1 { self.taken.midpoint(self.refused) } else { self.refused }
    }

    /// What came of the statement [`RowSearch::next`] gave.
    pub fn answer(&mut self, tried: Tried) {
        if self.ends() {
            self.alone = match tried {
                Tried::Taken => Some(false),
                Tried::Refused(words) if words == self.words => Some(true),
                _ => None,
            };
            self.given_up |= self.alone.is_none();
            return;
        }
        let rows = self.trying();
        match tried {
            Tried::Taken if rows < self.refused => self.taken = rows,
            Tried::Taken => self.all_taken = true,
            Tried::Refused(words) if words == self.words => (self.refused, self.again) = (rows, true),
            _ => self.given_up = true,
        }
    }

    /// The server took the rows without the ones before them: every row of the statement, or the one that was
    /// found.
    pub fn taken_alone(&self) -> bool {
        self.all_taken || self.alone == Some(false)
    }

    /// The row and its line, once the search came to its end.
    pub fn found(&self) -> Option<(u64, u64)> {
        let sure = self.ends() && !self.given_up && self.alone == Some(true);
        self.statement.place(self.taken).filter(|_| sure)
    }
}

#[cfg(test)]
mod tests;
