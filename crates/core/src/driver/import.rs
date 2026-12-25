//! What a session puts the rows of a file into a table with ([`DbCommand::Import`]), and what came
//! of it: every row is in the table, or none is.
//!
//! [`DbCommand::Import`]: super::DbCommand::Import

mod asked;
mod search;

pub use asked::{AskedRows, KeyAsker, KeyBatches, KeyQuestion, KeyQuestions, KeyRow, KeyRows, RowsThere, key_channel};
pub use search::{RowSearch, SEARCH_WAIT, Tried};

use super::structure::{TableStructure, TriggerEvent};
use super::{ColumnMeta, DbError, EditFormat};
use crate::edit::format;
use crate::import::{KeyToAsk, Statement, StoredElse, Target, ZeroDates};
use crate::sql::dialect::Dialect;
use asked::Incoming;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{Sender, channel};

/// How long an import waits for a lock another session holds.
pub const IMPORT_LOCK_WAIT: Duration = Duration::from_secs(5);

/// How often an import that waits for the next statement looks whether it was cancelled.
const LOOK: Duration = Duration::from_millis(100);

/// The statements on their way to the session: a file read faster than the server takes it waits.
const ON_THE_WAY: usize = 2;

/// What a session says of a table before a file is checked against it
/// ([`DbCommand::PrepareImport`](super::DbCommand::PrepareImport)).
#[derive(Clone, Debug)]
pub struct ImportFacts {
    pub structure: TableStructure,
    /// The columns of the empty read of the table ([`Target::read`]).
    pub columns: Vec<ColumnMeta>,
    pub place: ImportPlace,
    /// The table's storage engine, when it keeps what a rollback should undo: nothing can be
    /// imported into it.
    pub no_rollback: Option<String>,
    pub beside: Beside,
}

/// What decides, beside its structure, what becomes of the rows a table is given. An import reads it
/// again in its transaction, behind the lock that keeps it as it is: another one than at the check
/// ends the import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Beside {
    /// Which table it is, where the server can tell it from another one that took its name (an id,
    /// the time it was made, the text that made it).
    pub which: Option<String>,
    /// The row triggers for `INSERT` of its partitions (PostgreSQL). They fire for the rows that go
    /// there.
    pub partitions: Vec<PartitionTrigger>,
    /// The triggers of the table itself that fire for replicated rows only (PostgreSQL's `ENABLE REPLICA`),
    /// by name: they are not off in the structure, but do nothing to an import's rows.
    pub replica_only: Vec<String>,
    /// The functions its triggers, those of its partitions and its defaults call (PostgreSQL), each with a
    /// hash of its text; and the defaults its columns have of their domains. No lock keeps these from being replaced, so they are compared once more right
    /// before the commit. What such a function calls in turn is not followed.
    pub calls: Vec<(String, String)>,
    /// A check or a computed column of it, of a partition or of a domain calls a function that is not the server's own. It may
    /// read other rows, so what it says of a row is not said of that row alone.
    pub checks_call: bool,
    /// The columns, by name, that take no NULL because their domain takes none (PostgreSQL): the table has them as
    /// columns that may be NULL.
    pub no_null: Vec<String>,
    /// The columns, by name, that are arrays of an enum (PostgreSQL): the driver gives these no kind.
    pub enum_arrays: Vec<String>,
}

/// A trigger of a partition ([`Beside::partitions`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionTrigger {
    pub partition: String,
    pub name: String,
    /// It is the partition's own, not the copy of one of the whole table.
    pub own: bool,
    /// It fires for the rows of an import: it is neither off nor for replicated rows only.
    pub enabled: bool,
    pub definition: String,
}

/// What of a session decides what becomes of the rows. The rows are checked in one session and put in
/// by a later one, which a pooler or another Startup SQL may have made another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPlace {
    /// The format an import's session takes statements in, and the dialect it reads them in.
    pub format: EditFormat,
    pub dialect: Dialect,
    /// The database the table is in, as the server names it; empty where a file is the database.
    pub database: String,
    /// The most bytes of a statement the server takes, when it has a limit.
    pub most_bytes: Option<usize>,
    /// Who the rows are written as, and the session's time zone, where the server has them.
    pub user: Option<String>,
    pub time_zone: Option<String>,
    /// The dates with a zero that the session refuses, on a server that has such dates.
    pub zero_dates: ZeroDates,
}

/// What an import is held to.
#[derive(Clone, Debug)]
pub struct ImportPlan {
    /// The table as the rows were checked against it.
    pub target: Arc<Target>,
    /// The table's columns the file fills, from 0.
    pub filled: Vec<usize>,
    /// What the rows were checked and the statements are written for ([`ImportFacts::place`]).
    pub place: ImportPlace,
    /// As it was at the check ([`ImportFacts::beside`]).
    pub beside: Beside,
    /// The unique key by which a row that is in the table already is left out, one of
    /// [`Target::keys_to_ask`]; `None`: every row goes in.
    pub key: Option<KeyToAsk>,
}

impl ImportPlan {
    /// Whether the file gives values to a column the table numbers itself.
    pub fn numbers(&self) -> bool {
        self.filled.iter().any(|&i| self.target.columns.get(i).is_some_and(|c| c.numbered()))
    }

    /// Whether the table, read again as `s` and `beside` inside the import's transaction, is the one
    /// the rows were checked against. A rule for `INSERT`, on or off, may put the rows elsewhere, as
    /// many as were sent: none may be there. The key that says which rows are left out has to be there as it was.
    pub fn still(&self, s: &TableStructure, beside: &Beside) -> Result<(), ImportError> {
        let sql = format(self.place.format);
        if !self.target.still(s, &*sql) || s.rules_for(TriggerEvent::Insert).next().is_some() {
            return Err(ImportError::TableChanged);
        }
        // Before what tells the table from another one: MySQL and MariaDB give a table a new time when an index of it
        // changes, and the key is what the user has to know of then.
        let there = |k: &KeyToAsk| {
            k.columns.is_ok() && self.target.keys_to_ask(s, &self.beside, &self.filled, &*sql).contains(k)
        };
        if !self.key.as_ref().is_none_or(there) {
            return Err(ImportError::KeyChanged);
        }
        if *beside == self.beside { Ok(()) } else { Err(ImportError::TableChanged) }
    }

    /// Whether the session, which has `now`, is as the one the rows were checked for.
    pub fn same_place(&self, now: &ImportPlace) -> Result<(), ImportError> {
        if now.database != self.place.database {
            return Err(ImportError::Database { got: now.database.clone() });
        }
        if *now == self.place { Ok(()) } else { Err(ImportError::SessionChanged) }
    }
}

/// What the reader of the file sends the session.
#[derive(Debug)]
pub enum ImportBatch {
    /// The next rows by their key, for a plan that has one: they are asked for again before those of them that are not
    /// there go in, and any other answer than at the check ends the import.
    Asked(AskedRows),
    Rows(Statement),
    /// The file was read to its end and is the one that was checked: these many rows in all, with those left out. Only
    /// after it does the session commit.
    End {
        rows: u64,
    },
}

/// The session's end of the statements ([`import_channel`]). A clone reads from the same end.
#[derive(Clone, Debug)]
pub struct ImportRows {
    rows: Incoming<ImportBatch>,
    gate: ImportGate,
}

/// Whether the rows of an import may still be taken back: a stop and the commit exclude each other.
#[derive(Clone, Debug, Default)]
pub struct ImportGate(Arc<AtomicU8>);

const OPEN: u8 = 0;
const STOPPED: u8 = 1;
const COMMITTING: u8 = 2;

impl ImportGate {
    /// Stop: `false` when the server was told to commit already.
    pub fn stop(&self) -> bool {
        self.0.compare_exchange(OPEN, STOPPED, Ordering::SeqCst, Ordering::SeqCst) != Err(COMMITTING)
    }

    /// The commit goes to the server next, and nothing stops it from now on: `false` when it was stopped
    /// before, and nothing may be committed.
    pub fn commit(&self) -> bool {
        self.0.compare_exchange(OPEN, COMMITTING, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst) == STOPPED
    }

    pub fn committing(&self) -> bool {
        self.0.load(Ordering::SeqCst) == COMMITTING
    }
}

/// The way from the reader of the file to the session. A sender dropped before
/// [`ImportBatch::End`] makes the session roll back. The session passes `gate` right before its commit.
pub fn import_channel(gate: ImportGate) -> (Sender<ImportBatch>, ImportRows) {
    let (tx, rx) = channel(ON_THE_WAY);
    (tx, ImportRows { rows: Incoming::new(rx), gate })
}

impl ImportRows {
    /// The statements all went well and the commit is next: `Err` when the import was stopped before.
    pub fn commit(&self) -> Result<(), ImportError> {
        if self.gate.commit() { Ok(()) } else { Err(DbError::Cancelled.into()) }
    }

    /// The next batch; `None` when there is none, or `stop` says so meanwhile.
    pub async fn next(&self, stop: impl Fn() -> bool) -> Option<ImportBatch> {
        self.rows.next(stop).await
    }

    /// [`ImportRows::next`] for a session on a thread of its own.
    pub fn next_blocking(&self, stop: impl Fn() -> bool) -> Option<ImportBatch> {
        self.rows.next_blocking(stop)
    }
}

/// How far an import is, and what it is held to: the same steps on every engine, around the
/// statements each driver sends its own way.
#[derive(Debug, Default)]
pub struct ImportCount {
    /// Rows in the statements that went well.
    rows: u64,
    /// The statement at the server.
    at: Option<Statement>,
    /// Why the server refused it, when that was one of its rows.
    refused: Option<String>,
    /// It was for a key that is taken.
    of_key: bool,
    /// A row can be tried again without the ones before it ([`Target::rows_alone`]), in the partitions
    /// too; `None`: the table was not read yet.
    alone: Option<bool>,
    /// What the server calls a key that is taken is that key and no other ([`Target::keys_said`]).
    keys_said: bool,
    /// The plan has a key: the rows by their numbers that were asked for and go in next, in order, and how many were
    /// left out. The questions have the rows of the file one after another: the last one that was asked for.
    due: Option<VecDeque<u64>>,
    left_out: u64,
    asked_to: u64,
}

impl ImportCount {
    pub fn new(plan: &ImportPlan) -> Self {
        Self { due: plan.key.as_ref().map(|_| VecDeque::new()), ..Self::default() }
    }

    /// `s` goes to the server now. Its rows are the next of those that were asked for, when the plan has a key: none
    /// goes in before it was, and none is passed over.
    pub fn sending(&mut self, s: Statement) -> Result<&Statement, ImportError> {
        if let Some(due) = &mut self.due
            && !(0..s.rows).all(|i| s.place(i as usize).is_some_and(|(row, _)| due.pop_front() == Some(row)))
        {
            return Err(ImportError::Source);
        }
        Ok(self.at.insert(s))
    }

    /// The server gave `answers` for `asked`, inside the import's transaction.
    pub fn asked(&mut self, asked: &AskedRows, answers: &[Vec<Option<String>>]) -> Result<(), ImportError> {
        let due = self.due.as_mut().ok_or(ImportError::Source)?;
        // A question that came twice, or that is missing, would leave out rows no one asked for.
        let to = asked.follows(self.asked_to).ok_or(ImportError::Source)?;
        let (new, left_out) = asked.again(answers)?;
        self.asked_to = to;
        due.extend(new);
        self.left_out += left_out;
        Ok(())
    }

    /// [`ImportPlan::still`] for the table as it is behind the lock that keeps it so.
    pub fn still(&mut self, plan: &ImportPlan, s: &TableStructure, beside: &Beside) -> Result<(), ImportError> {
        plan.still(s, beside)?;
        self.alone = Some(plan.target.rows_alone(s) && beside.partitions.is_empty() && !beside.checks_call);
        self.keys_said = plan.target.keys_said(s);
        Ok(())
    }

    /// The server refused the statement at it for one of its rows, and for nothing else: a key that is
    /// taken, a value or a check. `words` are the same for the same row whenever it is sent; a driver
    /// leaves out what is not, such as the numbers the table gives. An error of any other kind (a right,
    /// a lock) is not for here.
    ///
    /// `key` is for a key that is taken: whether the words say its whole value. Where they do not, or could say the
    /// same of another key, a row of the statement whose key came in an earlier one may be refused with the very
    /// same; only the first statement has no rows before it.
    pub fn refused(&mut self, words: Option<String>, key: Option<bool>) {
        self.of_key = words.is_some() && key.is_some();
        let first = self.at.as_ref().is_some_and(|s| s.starts);
        self.refused = words.filter(|_| first || key.is_none_or(|said| said && self.keys_said));
    }

    /// A row was refused before the table was read ([`ImportCount::still`]): without that nothing is
    /// searched.
    pub fn unread(&self) -> bool {
        self.refused.is_some() && self.alone.is_none()
    }

    /// The search for the row the statement was refused for, where there is one. Only once the server
    /// said that the import is rolled back, and [`ImportCount::failed`] has its answer.
    pub fn search(&mut self) -> Option<RowSearch> {
        let words = self.refused.take()?;
        RowSearch::new(self.at.take().filter(|_| self.alone == Some(true))?, words)
    }

    /// The server answered the statement at it with a count of `answered` rows, and with `stored`, the values it
    /// is asked for ([`Statement::back`]).
    pub fn answered(&mut self, answered: u64, stored: &[Vec<Option<String>>]) -> Result<(), ImportError> {
        let Some(s) = &self.at else { return Err(ImportError::Source) };
        if answered != s.rows {
            return Err(ImportError::Rows { sent: s.rows, answered });
        }
        s.stored_as_sent(stored).map_err(ImportError::StoredElse)?;
        self.rows += answered;
        self.at = None;
        Ok(())
    }

    /// The file ended after `rows` rows: they are the ones that were sent and those that were left out.
    pub fn end(&self, rows: u64) -> Result<(), ImportError> {
        let none_due = self.due.as_ref().is_none_or(VecDeque::is_empty);
        if none_due && self.rows + self.left_out == rows { Ok(()) } else { Err(ImportError::Source) }
    }

    /// The rows that went in.
    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// The answer of an import that stopped for `why` and left `left`.
    pub fn failed(&self, why: ImportError, left: Left) -> ImportFailure {
        let at = self.at.as_ref();
        // A statement of one row says which row it is.
        let row = at.filter(|s| s.rows == 1).and_then(|s| s.place(0));
        ImportFailure {
            why,
            at: at.map(|s| (s.first, s.last)),
            row,
            taken_alone: false,
            key: self.of_key,
            left,
            lost: false,
        }
    }
}

/// Why an import did not put its rows into the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportFailure {
    pub why: ImportError,
    /// The rows of the statement it stopped at, when it did at one: the first and the last.
    pub at: Option<(u64, u64)>,
    /// The one row of them the server refused, and its line, where that is known.
    pub row: Option<(u64, u64)>,
    /// The server took all of them when they were sent again without the ones before: what they were
    /// refused for may be in an earlier row of the file, such as the same key.
    pub taken_alone: bool,
    /// They were refused for a key that is taken. Which row has it, too, is not known without [`ImportFailure::row`].
    pub key: bool,
    pub left: Left,
    /// The connection ended under it: neither the file nor the table was refused.
    pub lost: bool,
}

impl ImportFailure {
    /// What `search` found of the rows it stopped at.
    pub fn searched(&mut self, search: &RowSearch) {
        (self.row, self.taken_alone) = (search.found(), search.taken_alone());
    }

    /// It stopped for `why` before a row was sent.
    pub fn before(why: ImportError) -> Self {
        Self { why, at: None, row: None, taken_alone: false, key: false, left: Left::Nothing, lost: false }
    }
}

/// What a failed import left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    /// No row of it is in the table.
    Nothing,
    /// The server did not answer the commit: every row is in the table, or none is.
    Unknown,
    /// No row of it is in the table, but the server said while it rolled back that another table
    /// kept what a trigger wrote there (MySQL and MariaDB: one of an engine without transactions).
    /// The server's words.
    Elsewhere(Vec<String>),
}

/// Why an import stopped ([`ImportFailure`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    /// The server refused something, the connection was lost, or it was cancelled.
    Db(DbError),
    /// The statements ended before the file did: its reader found it changed, or gave up.
    Source,
    /// The server counted other rows than it was sent: a trigger or a rule may have left some out.
    Rows { sent: u64, answered: u64 },
    /// The server stored a value as another one.
    StoredElse(StoredElse),
    /// The table is not the one the rows were checked against.
    TableChanged,
    /// The key by which rows are left out is not in the table any more, or is another one.
    KeyChanged,
    /// At the check the key of this row, on this line, was in the table and now is not, or the other way round:
    /// `there` says which it is now.
    KeyElse { row: u64, line: u64, there: bool },
    /// The server did not say of every row, once, whether its key is there.
    NoAnswer,
    /// The session is in database `got`, not in the one of the table.
    Database { got: String },
    /// The session is not as the one the rows were checked for ([`ImportPlace`]): another user, time
    /// zone or limit, or it reads statements otherwise.
    SessionChanged,
    /// The table's storage engine keeps what a rollback should undo.
    NoRollback(String),
    /// The user may fill some columns of the table only, and so may not lock it, and at the session's isolation
    /// level a change of the table could then go unseen.
    NotLocked,
    /// The transaction was gone before the rows were in the table.
    TransactionGone,
}

impl From<DbError> for ImportError {
    fn from(e: DbError) -> Self {
        Self::Db(e)
    }
}

#[cfg(test)]
mod tests;
