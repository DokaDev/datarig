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
//! So that the time does not come from one round trip for each, the steps of a group ([`together`]:
//! checks, or writes) go in one batch first ([`batch_of`]). Another table's trigger, fired by a
//! cascade, may add rows, counts, messages and errors of its own to the answer, so none of it is taken
//! for a statement's by its place alone: a marker after each write has a number of this Apply, the
//! write's own and the rows it changed, and the whole answer has to be just what the steps give, no
//! more and no less ([`run_group`]). When it is not, all is rolled back, and the same is done with the
//! steps of that group one by one, which say what there is to say. In a batch of writes an error ends
//! the batch and the transaction (`XACT_ABORT ON`), and a write runs only while the transaction is
//! open. A step that ends the Apply's transaction (a trigger) fails it ([`DbError::ApplyTxEnded`]), one
//! that leaves another open in it does too ([`DbError::ApplyTxLeftOpen`]: the commit would end only that
//! one), and once something was committed nothing is tried again ([`DbError::ApplyCommitted`]).
//!
//! What an Apply that failed left behind is said as the server said it of the transaction, whatever it
//! failed for ([`came_to`]): also what it says as it takes a cancel, and while the connection is lost
//! with a write not answered, that it is not known.
//!
//! The session's lock wait is set to none for the Apply (`SET LOCK_TIMEOUT 0`: a row another
//! session holds fails the step at once, nothing waits), its counts on (`SET NOCOUNT OFF`) and its
//! implicit transactions off (`SET IMPLICIT_TRANSACTIONS OFF`: with them on, `BEGIN TRANSACTION`
//! opens two levels and one `COMMIT` ends one), and these and `XACT_ABORT` are set back as they were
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
use datarig_core::edit::{Expect, Same, Step, together};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use tiberius::TransactionEvent;

/// The session's transactions, lock wait, counts, implicit transactions, `ANSI_WARNINGS` and
/// `XACT_ABORT`, read before an Apply.
const SETTINGS: &str = "SELECT @@TRANCOUNT, @@LOCK_TIMEOUT, CAST(@@OPTIONS & 512 AS int), CAST(@@OPTIONS & 2 AS int), \
     CAST(@@OPTIONS & 8 AS int), CAST(@@OPTIONS & 16384 AS int)";

/// What the Apply's transaction starts with.
const START: &str = "SET LOCK_TIMEOUT 0; SET NOCOUNT OFF; SET IMPLICIT_TRANSACTIONS OFF; BEGIN TRANSACTION";

/// Undoes what the Apply did.
const UNDO: &str = "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION";

/// The Apply failed at `step` with `error`. Its statements never wait for a lock ([`START`]): a
/// lock stop found the lock held ([`DbError::LockBusy`]).
fn fail(step: Option<usize>, error: DbError) -> ApplyFailure {
    ApplyFailure { step, why: ApplyError::Db(not_waited(error)) }
}

/// What the session had before an Apply: a transaction open, its lock wait (milliseconds, -1
/// for none), whether its counts were off, whether its implicit transactions were on, whether its
/// `ANSI_WARNINGS` was on and whether an error ended its transactions (`XACT_ABORT`).
struct Before {
    open: bool,
    wait: i32,
    nocount: bool,
    implicit: bool,
    warnings: bool,
    abort: bool,
}

impl Before {
    /// The batch that sets the session back as it was.
    fn restore(&self) -> String {
        let nocount = if self.nocount { "; SET NOCOUNT ON" } else { "" };
        let implicit = if self.implicit { "; SET IMPLICIT_TRANSACTIONS ON" } else { "" };
        format!("{}; SET LOCK_TIMEOUT {}{nocount}{implicit}", self.xact_abort(), self.wait)
    }

    /// Sets `XACT_ABORT` as the session had it.
    fn xact_abort(&self) -> &'static str {
        if self.abort { "SET XACT_ABORT ON" } else { "SET XACT_ABORT OFF" }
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
        abort: get(5).unwrap_or(0) != 0,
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
    /// The open transactions after a write.
    levels: Option<String>,
    /// Of a check that reads values again, the columns with a value that looks other than it was read, each with
    /// whether one of the two is the beginning of the other.
    differ: BTreeMap<usize, bool>,
    /// The rows of a read of where the session stands.
    facts: Vec<Vec<Option<String>>>,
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
    let write = is_write(step);
    let sql = match write {
        true => Cow::Owned(format!("{};\nSELECT @@TRANCOUNT", step.sql)),
        false => Cow::Borrowed(&*step.sql),
    };
    let mut stream = match io.watched(conn.simple_query_unlimited(&*sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Stop::Failed(e)),
        Watched::Stopped => return Err(Stop::Cancel),
    };
    let (mut ran, mut sets) = (Ran::default(), 0u32);
    loop {
        match item(io, &mut stream).await {
            // Of a write, the last set counts.
            Read::Got(Item::Set(_)) if write => ran.levels = None,
            Read::Got(Item::Row(row)) if write => ran.levels = row.into_iter().next().flatten(),
            Read::Got(Item::Set(columns)) => {
                if sets == 0 {
                    ran.names = columns.into_iter().map(|c| c.name).collect();
                }
                sets += 1;
            }
            Read::Got(Item::Row(row)) if matches!(step.expect, Expect::Place(_)) => ran.facts.push(row),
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
        (
            Expect::Rows(_)
            | Expect::Same(_)
            | Expect::Columns(_)
            | Expect::Zone(_)
            | Expect::Place(_)
            | Expect::Triggers,
            _,
        ) => Ok(ran),
        // The last one is of the open transactions.
        (Expect::Affected(_), [n, _]) => Ok(Ran { count: *n, ..ran }),
        (Expect::Affected(_), [counts @ .., _]) => Err(Stop::Counts(counts.to_vec())),
        (Expect::Affected(_), []) => Err(Stop::Counts(Vec::new())),
    }
}

fn is_write(step: &Step) -> bool {
    matches!(step.expect, Expect::Affected(_))
}

/// A group's steps as one batch. In front of the rows of a check is which one it is (from 0). A write runs only while
/// the transaction is open, and its marker follows it: `mark`, which one it is, the rows it changed and the open
/// transactions. `back` sets `XACT_ABORT` back.
fn batch_of(steps: &[Step], mark: u32, back: &str) -> Option<String> {
    let writes = steps.iter().all(|s| matches!(s.expect, Expect::Affected(_)));
    let one = |(i, s): (usize, &Step)| match writes {
        true => Some(format!("IF @@TRANCOUNT = 1 {};\nSELECT {mark}, {i}, @@ROWCOUNT, @@TRANCOUNT;", s.sql)),
        false => Some(format!("SELECT {i}, {};", s.sql.strip_prefix("SELECT ")?)),
    };
    let all = steps.iter().enumerate().map(one).collect::<Option<Vec<_>>>()?.join("\n");
    Some(if writes { format!("SET XACT_ABORT ON;\n{all}\n{back};") } else { all })
}

/// The marker of write `i`, as it is when the write did what it must.
fn marker(mark: u32, i: usize, step: &Step) -> [Option<String>; 4] {
    [mark.to_string(), i.to_string(), step.expect.count().to_string(), "1".into()].map(Some)
}

/// What a group's batch came to.
enum Group {
    /// The answer is just what the steps give when each does what it must.
    Did(Vec<AppliedStep>),
    /// It is something else, after so many steps that did; with the server's error, when it gave one. Which step it is
    /// of is not certain. Last what the server said of the transaction.
    Else(usize, Option<tiberius::error::Error>, Vec<TransactionEvent>),
}

/// Runs `steps`, more than one that [`together`] put in one group, as the batch `sql` ([`batch_of`]), unless the run is
/// stopped first. Each result set has to be one of the steps', each count, and nothing else may be there.
async fn run_group(conn: &mut Conn, io: &Io, steps: &[Step], sql: &str, mark: u32) -> Result<Group, Stop> {
    let mut stream = match io.watched(conn.simple_query_unlimited(sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e @ tiberius::error::Error::Server(_))) => {
            return Ok(Group::Else(0, Some(e), Vec::new()));
        }
        Watched::Done(Err(e)) => return Err(Stop::Failed(e)),
        Watched::Stopped => return Err(Stop::Cancel),
    };
    let writes = matches!(steps[0].expect, Expect::Affected(_));
    // The counts before each result set, and after the last.
    let mut counts: Vec<Vec<u64>> = Vec::new();
    // The rows of each result set, and how many of the sets, from the first, are as they must be.
    let (mut rows, mut right) = (Vec::<u64>::new(), true);
    let whole = |rows: &[u64]| {
        let as_expected = |(s, n): (&Step, &u64)| if writes { *n == 1 } else { *n == s.expect.count() };
        steps.iter().zip(rows).take_while(|x| as_expected(*x)).count()
    };
    let mut did = 0;
    let error = loop {
        match item(io, &mut stream).await {
            Read::Got(Item::Set(_)) => {
                if right {
                    did = whole(&rows);
                }
                counts.push(stream.take_counts());
                rows.push(0);
            }
            Read::Got(Item::Row(row)) => {
                let i = rows.len().saturating_sub(1);
                let Some((n, step)) = rows.last_mut().zip(steps.get(i)) else {
                    right = false;
                    continue;
                };
                *n += 1;
                right &= match &step.expect {
                    Expect::Affected(_) => row == marker(mark, i, step),
                    expect => {
                        let values = match expect {
                            Expect::Same(same) => row.get(1..) == Some(&same.cells[..]),
                            _ => true,
                        };
                        row.first().and_then(Option::as_deref) == Some(i.to_string().as_str()) && values
                    }
                };
            }
            Read::Got(Item::End) => break None,
            Read::Stopped => return Err(Stop::Cancel),
            Read::Failed(e @ tiberius::error::Error::Server(_)) => break Some(e),
            Read::Failed(e) => return Err(Stop::Failed(e)),
        }
    };
    counts.push(stream.take_counts());
    let messages = stream.take_messages();
    drop(stream);
    if right {
        did = whole(&rows);
    }
    let own = |s: &Step| s.expect.count();
    // A write has its count and then its marker's, a check has its own after its set.
    let mut expected: Vec<Vec<u64>> = vec![Vec::new()];
    for s in steps {
        match writes {
            true => {
                expected.last_mut().expect("one").push(own(s));
                expected.push(vec![1]);
            }
            false => expected.push(vec![own(s)]),
        }
    }
    let just = right && rows.len() == steps.len() && did == steps.len() && counts == expected;
    let events = conn.take_transaction_events();
    if just && error.is_none() && messages.is_empty() && events.is_empty() {
        return Ok(Group::Did(steps.iter().map(|s| AppliedStep { count: own(s), ..AppliedStep::default() }).collect()));
    }
    Ok(Group::Else(did.min(steps.len() - 1), error, events))
}

/// A number of this Apply alone, for its markers.
fn new_mark() -> u32 {
    (RandomState::new().hash_one(0) as u32) >> 1
}

/// Why an Apply whose transaction a step of it ended can't go on, if one did.
fn tx_ended(events: &[TransactionEvent]) -> Option<DbError> {
    match events {
        [] => None,
        events if events.contains(&TransactionEvent::Commit) => Some(DbError::ApplyCommitted),
        _ => Some(DbError::ApplyTxEnded),
    }
}

/// What is said of an Apply that failed with `failure`, by what the server said of its transaction (`events`): a commit
/// that it did not ask for keeps what came before it. `unanswered`: the connection was lost while a write had no whole
/// answer, which may have held one.
fn came_to(mut failure: ApplyFailure, events: &[TransactionEvent], unanswered: bool) -> ApplyFailure {
    if events.contains(&TransactionEvent::Commit) {
        failure.why = ApplyError::Db(DbError::ApplyCommitted);
    } else if unanswered && failure.why != ApplyError::Db(DbError::ApplyCommitted) {
        failure.why = ApplyError::Db(DbError::CommitUnknown);
    }
    failure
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
    let (groups, mark) = (together(steps), new_mark());
    let start = format!("{}; {START}", before.xact_abort());
    // The groups whose steps go one by one, by their first one.
    let mut single: BTreeSet<usize> = BTreeSet::new();
    let (mut done, mut failure);
    // The response of the step that stopped is not at its end: the attention signal first.
    let mut halt = false;
    // What stopped is a write.
    let mut write = false;
    'again: loop {
        (done, failure) = (Vec::with_capacity(steps.len()), None);
        if let Err(e) = batch(&mut s.conn, &start).await {
            if ends_session(&e) {
                return lost_or(s, id, fail(None, db_error(&e)), &e);
            }
            failure = Some(fail(None, db_error(&e)));
            break;
        }
        // The start of the Apply's own.
        let _ = s.conn.take_transaction_events();
        'steps: for group in groups.iter().cloned() {
            if s.io.stopping() {
                failure = Some(fail(Some(group.start), DbError::Cancelled));
                break;
            }
            let (first, of) = (group.start, &steps[group.clone()]);
            write = is_write(&of[0]);
            let sql = batch_of(of, mark, before.xact_abort()).filter(|_| of.len() > 1 && !single.contains(&first));
            if let Some(sql) = sql {
                match run_group(&mut s.conn, &s.io, of, &sql, mark).await {
                    Ok(Group::Did(did)) => {
                        done.extend(did);
                        continue;
                    }
                    Ok(Group::Else(_, Some(e), events)) if ends_session(&e) => {
                        let failure = came_to(fail(Some(first), db_error(&e)), &events, write);
                        return lost_or(s, id, failure, &e);
                    }
                    Ok(Group::Else(did, error, mut events)) => {
                        events.extend(s.conn.take_transaction_events());
                        // What was committed can't be done again.
                        if let Some(why @ DbError::ApplyCommitted) = tx_ended(&events) {
                            failure = Some(fail(Some(first + did), why));
                            break;
                        }
                        single.insert(first);
                        // A check changed nothing, so its group goes on one by one. Not after an error, nor a change of
                        // the transaction, which may be gone then: all begins anew, in one of its own.
                        let gone = error.is_some() || !events.is_empty() || !s.conn.in_transaction();
                        if matches!(of[0].expect, Expect::Affected(_)) || gone {
                            if connect::end(&mut s.conn, UNDO).await.is_err() {
                                let why = fail(Some(first + did), DbError::ApplyNotUndone);
                                return lost(s, id, Some(why), DbError::ApplyNotUndone);
                            }
                            // After a few of them, every one.
                            if single.len() > 3 {
                                single.extend(groups.iter().map(|g| g.start));
                            }
                            continue 'again;
                        }
                    }
                    Err(Stop::Cancel) => {
                        halt = true;
                        failure = Some(fail(Some(first), DbError::Cancelled));
                        break;
                    }
                    Err(Stop::Failed(e)) if ends_session(&e) => {
                        let events = s.conn.take_transaction_events();
                        return lost_or(s, id, came_to(fail(Some(first), db_error(&e)), &events, write), &e);
                    }
                    Err(Stop::Failed(e)) => {
                        halt = true;
                        failure = Some(fail(Some(first), db_error(&e)));
                        break;
                    }
                    Err(Stop::Counts(counts)) => {
                        failure = Some(ApplyFailure {
                            step: Some(first),
                            why: ApplyError::Count { got: counts.iter().sum() },
                        });
                        break;
                    }
                }
            }
            for i in group {
                let step = &steps[i];
                if s.io.stopping() {
                    failure = Some(fail(Some(i), DbError::Cancelled));
                    break 'steps;
                }
                match run_step(&mut s.conn, &s.io, step).await {
                    Ok(mut ran) if matches!(step.expect, Expect::Place(_)) => {
                        let now = crate::own::facts(std::mem::take(&mut ran.facts));
                        let Expect::Place(place) = &step.expect else { continue };
                        match place.moved(&now) {
                            Some(why) => {
                                failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Moved(why) });
                            }
                            None => done.push(AppliedStep::default()),
                        }
                    }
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
                    Ok(ran) if write && ran.levels.as_deref() != Some("1") => {
                        // Ended, unless more than one is open: then the events say how.
                        let open = ran.levels.as_deref().is_some_and(|n| n != "0");
                        let why = if open { DbError::ApplyTxLeftOpen } else { DbError::ApplyTxEnded };
                        failure = Some(fail(Some(i), why));
                    }
                    // The table the name reaches here has other columns than the rows were found the
                    // same in.
                    Ok(ran) if matches!(step.expect, Expect::Columns(_)) && !step.expect.columns_are(&ran.names) => {
                        failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Columns { got: ran.names } });
                    }
                    Ok(ran) => done.push(AppliedStep { count: ran.count, ..AppliedStep::default() }),
                    Err(Stop::Counts(counts)) => {
                        failure =
                            Some(ApplyFailure { step: Some(i), why: ApplyError::Count { got: counts.iter().sum() } });
                    }
                    Err(Stop::Cancel) => {
                        halt = true;
                        failure = Some(fail(Some(i), DbError::Cancelled));
                    }
                    Err(Stop::Failed(e)) if ends_session(&e) => {
                        let events = s.conn.take_transaction_events();
                        return lost_or(s, id, came_to(fail(Some(i), db_error(&e)), &events, write), &e);
                    }
                    Err(Stop::Failed(e)) => {
                        // The server's error ends its response; any other leaves it where it stopped.
                        halt = !matches!(e, tiberius::error::Error::Server(_));
                        failure = Some(fail(Some(i), db_error(&e)));
                    }
                }

                // Nothing of it is in the Apply's transaction any more.
                let events = s.conn.take_transaction_events();
                failure = match failure {
                    Some(f) => Some(came_to(f, &events, false)),
                    None => tx_ended(&events).map(|why| fail(Some(i), why)),
                };
                if failure.is_some() {
                    break 'steps;
                }
            }
        }
        break;
    }
    if halt {
        let attended = s.attend().await;
        let events = std::mem::take(&mut s.io.stopped);
        failure = failure.map(|f| came_to(f, &events, write && attended.is_err()));
        if let Err(reason) = attended {
            return lost(s, id, failure, reason);
        }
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
            Ok(()) if !s.conn.in_transaction() => {}
            // It ended another one than the Apply's.
            Ok(()) => failure = Some(fail(None, DbError::ApplyTxLeftOpen)),
            Err(e) if ends_session(&e) => return lost_or(s, id, fail(None, DbError::CommitUnknown), &e),
            Err(e) => failure = Some(fail(None, db_error(&e))),
        }
    }
    if failure.is_some() && connect::end(&mut s.conn, UNDO).await.is_err() {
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
