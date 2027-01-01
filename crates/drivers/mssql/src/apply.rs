//! `DbCommand::ApplyEdits`: a result's changes, as the statements `edit` wrote for them, in one
//! transaction of their own on the tab's session. Each step is one batch; a check's count is the
//! rows it returned (each locked for an update to the transaction's end), a write's the one
//! count the server gave for it (the rows its condition matched). The count is compared with the
//! one it must give before the next step goes out, and the columns a read of the table's columns
//! lists with those it must list. A write the server counted otherwise than once (the statements
//! of a trigger another table's cascade fires) fails with their sum. A read of the table's
//! triggers ([`Expect::Triggers`]) that finds one (made after the table's structure was read, and
//! so before the Apply's first lock on the table: one made later waits for the transaction's
//! end) fails it ([`DbError::ApplyTriggers`]).
//!
//! The session's lock wait is set to none for the Apply (`SET LOCK_TIMEOUT 0`: a row another
//! session holds fails the step at once, nothing waits), its counts on (`SET NOCOUNT OFF`) and its
//! implicit transactions off (`SET IMPLICIT_TRANSACTIONS OFF`: with them on, `BEGIN TRANSACTION`
//! opens two levels and one `COMMIT` ends one), and all three are set back as they were
//! (`@@LOCK_TIMEOUT`, `@@OPTIONS`, read first) whatever the Apply came to. The transaction is
//! committed after the last step (under manual commit, `ApplyTx::Keep`, it is left open for the
//! user instead, and said open as a run's first write is), and rolled back when a step fails, gives
//! another count or is cancelled, or the commit is refused: nothing is written then. A connection
//! lost during the commit leaves it unknown ([`DbError::CommitUnknown`]); an undo the server
//! refuses ends the session ([`DbError::ApplyNotUndone`]): closing it rolls the transaction back.
//!
//! Nothing is sent while the session's `ANSI_WARNINGS` is off, or when it could not be read
//! ([`DbError::ApplyAnsiWarningsOff`]): the server would then store a value too long for its
//! column cut, and say nothing. The setting is left as the user set it.
//!
//! Nothing is sent while the user's transaction is open ([`DbError::TxWouldRollBack`]): an error
//! the server ends the batch for (a conversion error, or any error under `XACT_ABORT ON`) would
//! roll all of it back, which no savepoint stops. A change of one of several rows the same in
//! every column is refused before anything runs ([`DbError::NotSupported`]).

use crate::connect::{self, Conn, db_error, not_waited};
use crate::query::{Item, Read, item};
use crate::session::{Io, Next, Served, TextSize, Watched, ends_session};
use datarig_core::driver::{AppliedStep, ApplyError, ApplyFailure, ApplyTx, DbError, DbEvent};
use datarig_core::edit::{Expect, Same, Step};
use std::collections::BTreeMap;

/// The session's transactions, lock wait, counts, implicit transactions and `ANSI_WARNINGS`,
/// read before an Apply.
const SETTINGS: &str = "SELECT @@TRANCOUNT, @@LOCK_TIMEOUT, CAST(@@OPTIONS & 512 AS int), CAST(@@OPTIONS & 2 AS int), \
     CAST(@@OPTIONS & 8 AS int)";

/// What the Apply's transaction starts with.
const START: &str = "SET LOCK_TIMEOUT 0; SET NOCOUNT OFF; SET IMPLICIT_TRANSACTIONS OFF; BEGIN TRANSACTION";

/// The Apply failed at `step` with `error`. Its statements never wait for a lock ([`START`]): a
/// lock stop found the lock held ([`DbError::LockBusy`]).
fn fail(step: Option<usize>, error: DbError) -> ApplyFailure {
    ApplyFailure { step, why: ApplyError::Db(not_waited(error)) }
}

/// What the session had before an Apply: a transaction open, its lock wait (milliseconds, -1
/// for none), whether its counts were off, whether its implicit transactions were on and
/// whether its `ANSI_WARNINGS` was on.
struct Before {
    open: bool,
    wait: i32,
    nocount: bool,
    implicit: bool,
    warnings: bool,
}

impl Before {
    /// The batch that sets the session back as it was.
    fn restore(&self) -> String {
        let nocount = if self.nocount { "; SET NOCOUNT ON" } else { "" };
        let implicit = if self.implicit { "; SET IMPLICIT_TRANSACTIONS ON" } else { "" };
        format!("SET LOCK_TIMEOUT {}{nocount}{implicit}", self.wait)
    }
}

/// Why a step stopped before it gave its count.
enum Stop {
    /// Cancelled (or the app dropped the session): its response is where it stopped.
    Cancel,
    Failed(tiberius::error::Error),
    /// A write the server counted otherwise than once: these counts.
    Counts(Vec<u64>),
}

/// Runs `sql`, a statement of the driver's own that returns no rows.
async fn batch(conn: &mut Conn, sql: &str) -> Result<(), tiberius::error::Error> {
    conn.simple_query(sql).await?.into_results().await.map(drop)
}

/// The session's settings before an Apply ([`SETTINGS`]).
async fn before(conn: &mut Conn) -> Result<Before, tiberius::error::Error> {
    let row = conn.simple_query(SETTINGS).await?.into_row().await?;
    let get = |i: usize| row.as_ref().and_then(|r| r.try_get::<i32, _>(i).ok().flatten());
    Ok(Before {
        open: get(0).unwrap_or(1) > 0,
        wait: get(1).unwrap_or(-1),
        nocount: get(2).unwrap_or(0) != 0,
        implicit: get(3).unwrap_or(0) != 0,
        warnings: get(4).unwrap_or(0) != 0,
    })
}

/// What one step came to.
#[derive(Default)]
struct Ran {
    /// The rows of its first result set (a check, a read of the table's columns), or the one count the server gave
    /// (a write).
    count: u64,
    /// The names of the first result set's columns (none for a write).
    names: Vec<String>,
    /// Of a check that reads values again, the columns with a value that looks other than it was read, each with
    /// whether one of the two is the beginning of the other.
    differ: BTreeMap<usize, bool>,
}

impl Ran {
    /// A row of a check that reads values again.
    fn compare(&mut self, same: &Same, row: &[Option<String>]) {
        for i in 0..same.cells.len().max(row.len()) {
            let (read, now) = (same.cells.get(i), row.get(i));
            if read == now {
                continue;
            }
            let begins = match (read, now) {
                (Some(Some(read)), Some(Some(now))) => now.starts_with(&**read) || read.starts_with(&**now),
                _ => false,
            };
            *self.differ.entry(i).or_insert(true) &= begins;
        }
    }

    /// Why the values that [`Ran::differ`] names look other than those of `same`, in a session that sends as much
    /// of a value as `size` says: changed, unless each may be only cut.
    fn looks_other(&self, same: &Same, size: TextSize) -> ApplyError {
        let cut = |(i, begins): (&usize, &bool)| *begins && (size != TextSize::Whole || same.as_shown.contains(i));
        match self.differ.iter().all(cut) {
            true => ApplyError::Settings { settings: vec!["TEXTSIZE".into()] },
            false => ApplyError::Count { got: 0 },
        }
    }
}

/// Runs one step, unless the run is stopped first.
async fn run_step(conn: &mut Conn, io: &Io, step: &Step) -> Result<Ran, Stop> {
    let mut stream = match io.watched(conn.simple_query_unlimited(&*step.sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Stop::Failed(e)),
        Watched::Stopped => return Err(Stop::Cancel),
    };
    let (mut ran, mut sets) = (Ran::default(), 0u32);
    loop {
        match item(io, &mut stream).await {
            Read::Got(Item::Set(columns)) => {
                if sets == 0 {
                    ran.names = columns.into_iter().map(|c| c.name).collect();
                }
                sets += 1;
            }
            Read::Got(Item::Row(row)) if sets == 1 => {
                ran.count += 1;
                if let Expect::Same(same) = &step.expect {
                    ran.compare(same, &row);
                }
            }
            Read::Got(Item::Row(_)) => {}
            Read::Got(Item::End) => break,
            Read::Stopped => return Err(Stop::Cancel),
            Read::Failed(e) => return Err(Stop::Failed(e)),
        }
    }
    match (&step.expect, stream.take_counts().as_slice()) {
        (Expect::Rows(_) | Expect::Same(_) | Expect::Columns(_) | Expect::Zone(_) | Expect::Triggers, _) => Ok(ran),
        (Expect::Affected(_), [n]) => Ok(Ran { count: *n, ..Ran::default() }),
        (Expect::Affected(_), counts) => Err(Stop::Counts(counts.to_vec())),
    }
}

/// Apply `steps` for request `id` and answer with exactly one `Applied`, then the state of the
/// transaction where it changed.
pub(crate) async fn apply(s: &mut Served, id: u64, steps: &[Step], rule: ApplyTx) -> Next {
    let answer = |s: &Served, result| s.io.send(DbEvent::Applied { id, result });
    let keep = matches!(rule, ApplyTx::Keep { .. });
    if steps.iter().any(|st| st.one) {
        answer(s, Err(fail(None, DbError::NotSupported)));
        return Next::Wait;
    }
    if s.tx_open() {
        answer(s, Err(fail(None, DbError::TxWouldRollBack)));
        return Next::Wait;
    }
    if steps.is_empty() {
        answer(s, Ok(Vec::new()));
        return Next::Wait;
    }
    let before = match before(&mut s.conn).await {
        Ok(b) => b,
        Err(e) => return lost_or(s, id, fail(None, db_error(&e)), &e),
    };
    if before.open {
        answer(s, Err(fail(None, DbError::TxWouldRollBack)));
        return settled(s, id).await;
    }
    if !before.warnings {
        answer(s, Err(fail(None, DbError::ApplyAnsiWarningsOff)));
        return settled(s, id).await;
    }
    let mut done = Vec::with_capacity(steps.len());
    let mut failure = None;
    // The response of the step that stopped is not at its end: the attention signal first.
    let mut halt = false;
    if let Err(e) = batch(&mut s.conn, START).await {
        if ends_session(&e) {
            return lost_or(s, id, fail(None, db_error(&e)), &e);
        }
        failure = Some(fail(None, db_error(&e)));
    }
    for (i, step) in steps.iter().enumerate() {
        if failure.is_some() {
            break;
        }
        if s.io.stopping() {
            failure = Some(fail(Some(i), DbError::Cancelled));
            break;
        }
        match run_step(&mut s.conn, &s.io, step).await {
            Ok(ran) if step.expect == Expect::Triggers && ran.count > 0 => {
                failure = Some(fail(None, DbError::ApplyTriggers));
            }
            Ok(ran) if ran.count != step.expect.count() => {
                failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Count { got: ran.count } });
            }
            Ok(ran) if !ran.differ.is_empty() => {
                let why = match &step.expect {
                    Expect::Same(same) => ran.looks_other(same, s.io.textsize),
                    _ => ApplyError::Count { got: 0 },
                };
                failure = Some(ApplyFailure { step: Some(i), why });
            }
            // The table the name reaches here has other columns than the rows were found the
            // same in.
            Ok(ran) if matches!(step.expect, Expect::Columns(_)) && !step.expect.columns_are(&ran.names) => {
                failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Columns { got: ran.names } });
            }
            Ok(ran) => done.push(AppliedStep { count: ran.count, ..AppliedStep::default() }),
            Err(Stop::Counts(counts)) => {
                failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Count { got: counts.iter().sum() } });
            }
            Err(Stop::Cancel) => {
                halt = true;
                failure = Some(fail(Some(i), DbError::Cancelled));
            }
            Err(Stop::Failed(e)) if ends_session(&e) => return lost_or(s, id, fail(Some(i), db_error(&e)), &e),
            Err(Stop::Failed(e)) => {
                // The server's error ends its response; any other leaves it where it stopped.
                halt = !matches!(e, tiberius::error::Error::Server(_));
                failure = Some(fail(Some(i), db_error(&e)));
            }
        }
    }
    if halt && let Err(reason) = s.attend().await {
        return lost(s, id, failure, reason);
    }
    // A cancel asked for once the last step ran: nothing is kept.
    if failure.is_none() && s.io.stopping() {
        failure = Some(fail(None, DbError::Cancelled));
    }
    if failure.is_none() && keep {
        // Left open for the user, said open once the session settled (`ManualBegun` first).
        s.io.manual = Some(crate::session::Manual { opening: Some(0), opened: Some(0), ..Default::default() });
    } else if failure.is_none() {
        match connect::end(&mut s.conn, "COMMIT TRANSACTION").await {
            Ok(()) => {}
            Err(e) if ends_session(&e) => return lost_or(s, id, fail(None, DbError::CommitUnknown), &e),
            Err(e) => failure = Some(fail(None, db_error(&e))),
        }
    }
    if failure.is_some() && connect::end(&mut s.conn, "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION").await.is_err() {
        return lost(s, id, failure, DbError::ApplyNotUndone);
    }
    let restored = batch(&mut s.conn, &before.restore()).await;
    answer(s, failure.map_or(Ok(done), Err));
    match restored {
        Ok(()) => {
            let next = settled(s, id).await;
            s.io.manual = None;
            next
        }
        // A session left without its lock wait: closed.
        Err(e) => {
            s.io.send(DbEvent::Lost { error: db_error(&e) });
            Next::End
        }
    }
}

/// Whether a transaction is open, as the server says, said where it changed; the session is lost
/// when it cannot say.
async fn settled(s: &mut Served, id: u64) -> Next {
    match s.settle(id).await {
        Ok(()) => Next::Wait,
        Err(reason) => {
            s.io.send(DbEvent::Lost { error: reason });
            Next::End
        }
    }
}

/// The Apply's answer, `failure` (none: why the session is lost), then the session is lost for
/// `reason`: closing it rolls back what is open.
fn lost(s: &mut Served, id: u64, failure: Option<ApplyFailure>, reason: DbError) -> Next {
    let failure = failure.unwrap_or_else(|| fail(None, reason.clone()));
    s.io.send(DbEvent::Applied { id, result: Err(failure) });
    s.io.send(DbEvent::Lost { error: reason });
    Next::End
}

/// The Apply's answer `failure` for the connection's error `e`; the session is lost when `e`
/// ends it, else it stays as it was.
fn lost_or(s: &mut Served, id: u64, failure: ApplyFailure, e: &tiberius::error::Error) -> Next {
    if ends_session(e) {
        return lost(s, id, Some(failure), db_error(e));
    }
    s.io.send(DbEvent::Applied { id, result: Err(failure) });
    Next::Wait
}
