//! Manual commit (`TxRule::Manual`): the transaction the session opens for the user, and
//! `DbCommand::EndTx`.
//!
//! **Opening.** Right before a statement that may write, while none is open: `BEGIN IMMEDIATE`,
//! which takes the file's write lock at once, waiting for it as long as the session's lock wait
//! allows. So the statement runs with the lock or not at all, and no other connection's commit
//! can come between a read and a write of the transaction. The statement is prepared first: a
//! text the library cannot read takes no lock. It is said open ([`DbEvent::ManualBegun`]) once
//! the statement succeeded; when it fails, or the run fails later, the transaction is rolled
//! back at once ([`DbEvent::ManualRolledBack`]).
//!
//! **Each later run** goes under the savepoint [`SAVEPOINT`]: one that fails is undone, whatever
//! part of it the library kept (`INSERT OR FAIL` keeps the rows before the one that failed), and
//! the transaction stays with what it held ([`DbEvent::RunRolledBack`]). So does a run
//! whose own savepoints begin and end in it ([`closes_its_own`]). One with other transaction
//! control gets none, as ending ours would end the user's: when it fails, what it did stays, and
//! that is said ([`DbEvent::RunKept`]). Some failures end the whole transaction in the library, the
//! savepoint too (`RAISE(ROLLBACK)`, a write that was interrupted): said with `TxClosedBy`.
//!
//! **The file.** Nothing is written or committed once the path of the file leads to another file
//! or to none ([`Served::in_place`]): the transaction stays open, its rows can be read, and it can
//! be committed when the file is back.
//!
//! Whether a transaction is open is always the library's word (`sqlite3_get_autocommit`), never
//! told from an error.

use crate::closing;
use crate::errors::{commit_undecided, db_error};
use crate::session::{Next, Served};
use datarig_core::driver::{DbError, DbEvent, TxOutcome, TxStep};
use datarig_core::fault::Fault;
use datarig_core::sql::dialect::Dialect;
use datarig_core::sql::lexer::sqlite::lex;
use datarig_core::sql::risk::{Class, sqlite::classify};

/// The savepoint a run in the transaction opened for manual commit goes under.
const SAVEPOINT: &str = "datarig_run";

/// What the names of the driver's own savepoints start with.
const RESERVED: &str = "datarig_";

/// The transaction the session opened for manual commit, if one is open, and the run in it.
#[derive(Default)]
pub(crate) struct ManualTx {
    /// The open transaction is one the session opened.
    open: bool,
    /// The statement of the run going on that opened it.
    opened: Option<usize>,
    /// That is not said yet.
    unsaid: bool,
    /// The run going on is under [`SAVEPOINT`].
    savepoint: bool,
    /// The run going on is in the transaction and under no savepoint of ours.
    loose: bool,
    /// The run going on failed.
    failed: bool,
}

impl ManualTx {
    /// The library says that no transaction is open.
    pub(crate) fn closed(&mut self) {
        *self = Self { failed: self.failed, ..Self::default() };
    }

    /// It is open and not said so.
    pub(crate) fn unsaid(&self) -> bool {
        self.unsaid
    }

    /// The statement that opened it, to be said now (`None`: said already, or not the session's).
    pub(crate) fn said(&mut self) -> Option<usize> {
        std::mem::take(&mut self.unsaid).then_some(self.opened).flatten()
    }

    /// The session opened it, for statement `index`.
    pub(crate) fn began(&mut self, index: usize) {
        (self.open, self.opened, self.unsaid) = (true, Some(index), true);
    }

    /// The run going on failed.
    pub(crate) fn run_failed(&mut self) {
        self.failed = true;
    }
}

/// Run `statements` starts: in the open transaction of the session's under a savepoint, unless
/// it has transaction control of its own; a savepoint of a name of the driver's is refused.
pub(crate) fn run_starts(s: &mut Served<'_>, statements: &[String], manual: bool) -> Result<(), DbError> {
    (s.manual.opened, s.manual.failed, s.manual.savepoint, s.manual.loose) = (None, false, false, false);
    let control: Vec<&String> = statements.iter().filter(|sql| classify(sql).class == Class::Tx).collect();
    if (manual || s.manual.open) && control.iter().any(|sql| reserved(sql)) {
        return Err(DbError::ReservedSavepoint);
    }
    if s.manual.open {
        if closes_its_own(&control) {
            s.conn.execute_batch(&format!("SAVEPOINT {SAVEPOINT}")).map_err(db_error)?;
            s.manual.savepoint = true;
        } else {
            s.manual.loose = true;
        }
    }
    Ok(())
}

/// Whether the transaction control of a run is savepoints alone, each begun and released in the
/// run: then the run may go under one of ours. One left open for the next run would go with ours,
/// and a `ROLLBACK TO` one of an earlier run would undo ours.
fn closes_its_own(control: &[&String]) -> bool {
    let mut open: Vec<String> = Vec::new();
    for sql in control {
        let words: Vec<String> = lex(sql)
            .iter()
            .filter(|t| !t.is_trivia() && t.text(sql) != ";")
            .map(|t| t.text(sql))
            .map(|word| Dialect::Sqlite.unquote(word).unwrap_or_else(|| word.to_string()).to_ascii_lowercase())
            .collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let at = |open: &[String], name: &str| open.iter().rposition(|n| n == name);
        match words[..] {
            ["savepoint", name] => open.push(name.to_string()),
            ["release", name] | ["release", "savepoint", name] => match at(&open, name) {
                Some(i) => open.truncate(i),
                None => return false,
            },
            ["rollback", "to", name]
            | ["rollback", "to", "savepoint", name]
            | ["rollback", "transaction", "to", name]
            | ["rollback", "transaction", "to", "savepoint", name] => match at(&open, name) {
                Some(i) => open.truncate(i + 1),
                None => return false,
            },
            _ => return false,
        }
    }
    open.is_empty()
}

/// Whether transaction control `sql` names something that starts as the driver's savepoints do.
fn reserved(sql: &str) -> bool {
    lex(sql).iter().filter(|t| !t.is_trivia()).any(|t| {
        let name = t.text(sql).trim_start_matches(['"', '`', '[', '\'']).to_ascii_lowercase();
        name.starts_with(RESERVED)
    })
}

/// Statement `index`, whose `step` the app gave, is about to run: opens the transaction when it
/// may write and none is open. `writes`: it is a query, and the library says that it does not
/// only read (none is known: then the library's word counts).
pub(crate) fn before(s: &mut Served<'_>, index: usize, step: Option<TxStep>, writes: bool) -> Result<(), DbError> {
    let opens = match step {
        Some(TxStep::Open) => true,
        Some(TxStep::ReadOnly) => writes,
        Some(TxStep::AsIs) | None => false,
    };
    // A read-only session refuses the write itself.
    if !opens || s.read_only || !s.conn.is_autocommit() {
        return Ok(());
    }
    s.conn.execute_batch("BEGIN IMMEDIATE").map_err(db_error)?;
    if s.conn.is_autocommit() {
        return Err(DbError::TxNotOpened);
    }
    s.manual.began(index);
    Ok(())
}

/// Every statement of the run succeeded (its last result may still be held): its savepoint goes,
/// and what it did stays in the transaction.
pub(crate) fn run_stands(s: &mut Served<'_>) -> Result<(), DbError> {
    if std::mem::take(&mut s.manual.savepoint) && !s.conn.is_autocommit() {
        s.conn.execute_batch(&format!("RELEASE {SAVEPOINT}")).map_err(db_error)?;
    }
    s.manual.opened = s.manual.opened.filter(|_| s.manual.unsaid);
    Ok(())
}

/// Run `id` is over, its answer sent: what a failed one did is undone, with the transaction when
/// the run opened it. Should the undo fail with the transaction still open, the session ends, as
/// closing the connection rolls it back.
pub(crate) fn run_over(s: &mut Served<'_>, id: u64, next: Next) -> Next {
    let (opened, savepoint) = (s.manual.opened.take(), std::mem::take(&mut s.manual.savepoint));
    let loose = std::mem::take(&mut s.manual.loose);
    if !std::mem::take(&mut s.manual.failed) || matches!(next, Next::End) {
        return next;
    }
    if let Some(index) = opened {
        if !s.conn.is_autocommit() {
            let _ = s.conn.execute_batch("ROLLBACK");
        }
        if !s.conn.is_autocommit() {
            return lost(s);
        }
        s.manual.closed();
        s.send(DbEvent::ManualRolledBack { id, index });
        s.tx_after(id, false);
    } else if savepoint && !s.conn.is_autocommit() {
        if s.conn.execute_batch(&format!("ROLLBACK TO {SAVEPOINT}; RELEASE {SAVEPOINT}")).is_err() {
            return lost(s);
        }
        s.send(DbEvent::RunRolledBack { id });
    } else if loose && !s.conn.is_autocommit() {
        s.send(DbEvent::RunKept { id });
    }
    next
}

fn lost(s: &Served<'_>) -> Next {
    s.send(DbEvent::Lost { error: DbError::Connection(Fault::other("the failed run could not be rolled back")) });
    Next::End
}

/// `DbCommand::EndTx` `id`: the open transaction, the session's or the user's, committed
/// (`commit`) or rolled back. A commit the library refuses may leave it open (a file another
/// connection reads, in the rollback journal's modes; a deferred foreign key):
/// [`DbError::TxStillOpen`]. One that ended it with a failure of the file is
/// [`DbError::CommitUnknown`].
pub(crate) fn end_tx(s: &mut Served<'_>, id: u64, commit: bool) -> Next {
    let failed = |s: &Served<'_>, error| s.send(DbEvent::Failed { id, error, cancelled: false });
    if s.conn.is_autocommit() {
        failed(s, DbError::NoTransaction);
        return Next::Wait;
    }
    // Stopped before its turn came: not tried, as it could get through.
    if commit && s.end_stopped(id) {
        failed(s, DbError::TxStillOpen(Box::new(DbError::Cancelled)));
        return Next::Wait;
    }
    // A rollback needs no file to go to.
    if commit && let Err(e) = s.in_place() {
        failed(s, DbError::TxStillOpen(Box::new(e.clone())));
        s.say_refused(Some(e));
        return Next::Wait;
    }
    let ended = s.while_ending(id, || s.conn.execute_batch(if commit { "COMMIT" } else { "ROLLBACK" }));
    match (ended, s.conn.is_autocommit()) {
        (Ok(()), true) => {
            let outcome = if commit { TxOutcome::Committed } else { TxOutcome::RolledBack };
            s.send(DbEvent::TxEnded { id, outcome });
            if commit {
                s.say_committed();
            }
        }
        (Err(e), false) => {
            if commit && s.dropped() {
                closing::give_up(id);
            }
            let why = db_error(e);
            if commit && matches!(why, DbError::LockTimeout(_)) {
                s.readers_wait();
            }
            let why = match why {
                DbError::LockTimeout(_) if commit && s.end_stopped(id) => DbError::Cancelled,
                e => e,
            };
            failed(s, DbError::TxStillOpen(Box::new(why)));
        }
        (Ok(()), false) => failed(s, DbError::TxStillOpen(Box::new(DbError::NoResult))),
        (Err(e), true) if commit && commit_undecided(&e) => failed(s, DbError::CommitUnknown),
        (Err(e), true) if commit => {
            failed(s, db_error(e));
            s.tx_after(id, true);
        }
        // Refused, and gone all the same: nothing committed it.
        (Err(_), true) => s.send(DbEvent::TxEnded { id, outcome: TxOutcome::RolledBack }),
    }
    s.tx_after(id, false);
    Next::Wait
}
