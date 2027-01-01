//! `DbCommand::ApplyEdits`: a result's changes, as the statements `edit` wrote for them, in one
//! transaction on the tab's own session. A check's count is the rows it returned, a write's the
//! rows it changed (`sqlite3_changes`: the rows its condition matched, a value set to what it
//! was included, a trigger's own changes not); each count is compared with the one it must
//! give before the next step runs, and the columns a read of the table's columns lists with
//! those it must list.
//!
//! Outside the user's transaction the steps run in one of their own that takes the file's write
//! lock at its start (`BEGIN IMMEDIATE`, waiting for it as long as the session's lock wait
//! allows, else not at all): no other connection writes between a check and its write. It is
//! committed after the last step, and rolled back when a step fails, gives another count, or
//! the commit is refused (a file another connection reads, in the rollback journal's mode):
//! nothing is written then. Inside the user's transaction the steps run under the driver's
//! savepoint [`SAVEPOINT`], released when every step stood and rolled back to otherwise, so the
//! transaction keeps what it held before. With manual commit ([`ApplyTx::Keep`]) a transaction of
//! its own is left open once every step stood, as one the session opened for a run.
//!
//! A cancel stops the step that runs (the library rolls back the whole transaction a write was
//! interrupted in, the user's included: said with `TxClosedBy`) or the next one, and nothing of
//! the Apply stays. Should the undo itself fail with the transaction still open, the session
//! ends: closing the connection rolls it back.

use crate::errors::{commit_error, db_error};
use crate::session::{Next, Served};
use datarig_core::driver::{AppliedStep, ApplyError, ApplyFailure, ApplyTx, DbError, DbEvent};
use datarig_core::edit::{Expect, Step};
use rusqlite::Connection;

/// The savepoint an Apply runs under inside the user's transaction.
const SAVEPOINT: &str = "datarig_apply";

fn fail(step: Option<usize>, error: DbError) -> ApplyFailure {
    ApplyFailure { step, why: ApplyError::Db(error) }
}

/// Run one step: the rows a check (or a read of the table's columns) returned, or the rows a
/// write changed; with the table's names of the columns it returns (none for a write).
fn run_step(conn: &Connection, step: &Step) -> rusqlite::Result<(u64, Vec<String>)> {
    let mut stmt = conn.prepare(&step.sql)?;
    match step.expect {
        Expect::Rows(_)
        | Expect::Same(_)
        | Expect::Columns(_)
        | Expect::Zone(_)
        | Expect::Place(_)
        | Expect::Triggers => {
            // The table's own name of each column (its origin), not the session's label of it
            // (`full_column_names` writes `t.k`); none where the library does not tell it.
            let names = stmt.columns_with_metadata().map(|m| m.origin_name().unwrap_or_default().to_string()).collect();
            let mut rows = stmt.query([])?;
            let mut n = 0u64;
            while rows.next()?.is_some() {
                n += 1;
            }
            Ok((n, names))
        }
        Expect::Affected(_) => Ok((stmt.execute([])? as u64, Vec::new())),
    }
}

/// Apply `steps` for request `id` and answer with exactly one `Applied`, then the state of the
/// user's transaction where it changed.
pub(crate) fn apply(s: &mut Served<'_>, id: u64, steps: &[Step], rule: ApplyTx) -> Next {
    let answer = |s: &Served<'_>, result| s.send(DbEvent::Applied { id, result });
    if s.read_only {
        answer(s, Err(fail(None, DbError::ReadWriteRefused)));
        return Next::Wait;
    }
    let savepoint = s.block;
    let keep = !savepoint && matches!(rule, ApplyTx::Keep { .. });
    // One of several identical rows is never written (the writer has no form for it).
    if steps.iter().any(|st| st.one) {
        answer(s, Err(fail(None, DbError::NotSupported)));
        return Next::Wait;
    }
    // Never written for this engine ([`EditSql::reads_again`](datarig_core::edit::EditSql::reads_again)): its rows
    // alone would be counted, and a changed value taken for the one read.
    if steps.iter().any(|s| matches!(s.expect, Expect::Same(_))) {
        answer(s, Err(fail(None, DbError::NotSupported)));
        return Next::Wait;
    }
    if steps.is_empty() {
        answer(s, Ok(Vec::new()));
        return Next::Wait;
    }
    if let Err(e) = s.in_place() {
        answer(s, Err(fail(None, e.clone())));
        s.say_refused(Some(e));
        return Next::Wait;
    }
    let start = if savepoint { format!("SAVEPOINT {SAVEPOINT}") } else { "BEGIN IMMEDIATE".to_string() };
    if let Err(e) = s.conn.execute_batch(&start) {
        answer(s, Err(fail(None, s.or_cancelled(db_error(e)))));
        s.tx_after(id, true);
        return Next::Wait;
    }
    let mut done = Vec::with_capacity(steps.len());
    let mut failed = None;
    for (i, step) in steps.iter().enumerate() {
        if s.mark.asked() {
            failed = Some(fail(Some(i), DbError::Cancelled));
            break;
        }
        if let Expect::Place(place) = &step.expect {
            let why = match crate::own::facts(s, &step.sql, false) {
                Ok(now) => place.moved(&now).map(ApplyError::Moved),
                Err(e) => Some(ApplyError::Db(s.or_cancelled(e))),
            };
            if let Some(why) = why {
                failed = Some(ApplyFailure { step: Some(i), why });
                break;
            }
            done.push(AppliedStep::default());
            continue;
        }
        match run_step(s.conn, step) {
            Ok((count, _)) if count != step.expect.count() => {
                failed = Some(ApplyFailure { step: Some(i), why: ApplyError::Count { got: count } });
                break;
            }
            // The table the name reaches here has other columns than the rows were found the
            // same in.
            Ok((_, got)) if matches!(step.expect, Expect::Columns(_)) && !step.expect.columns_are(&got) => {
                failed = Some(ApplyFailure { step: Some(i), why: ApplyError::Columns { got } });
                break;
            }
            Ok((count, _)) => done.push(AppliedStep { count, ..AppliedStep::default() }),
            Err(e) => {
                failed = Some(fail(Some(i), s.or_cancelled(s.why(db_error(e)))));
                break;
            }
        }
    }
    // A cancel asked for once the last step ran: nothing is kept.
    if failed.is_none() && s.mark.asked() {
        failed = Some(fail(None, DbError::Cancelled));
    }
    // The steps took their time: looked again before the commit.
    if failed.is_none() && !savepoint && !keep {
        failed = s.in_place().err().map(|e| fail(None, e));
    }
    let failed = match failed {
        Some(f) => Some(f),
        None if keep => None,
        None => {
            let end = if savepoint { format!("RELEASE {SAVEPOINT}") } else { "COMMIT".to_string() };
            let error = |e| match savepoint || !s.conn.is_autocommit() {
                true => db_error(e),
                false => commit_error(e),
            };
            s.conn.execute_batch(&end).err().map(|e| fail(None, s.or_cancelled(error(e))))
        }
    };
    let Some(failure) = failed else {
        answer(s, Ok(done));
        if keep {
            s.manual.began(0);
        }
        s.tx_after(id, false);
        if !savepoint && !keep {
            s.say_committed();
        }
        return Next::Wait;
    };
    let astray = match &failure.why {
        ApplyError::Db(e @ DbError::FileAstray { .. }) => Some(e.clone()),
        _ => None,
    };
    if !undone(s.conn, savepoint) {
        // What the steps did may stay: the session ends, and the library rolls back the
        // transaction as the connection closes.
        answer(s, Err(failure));
        let error = DbError::Connection(datarig_core::fault::Fault::other("the Apply could not be rolled back"));
        s.send(DbEvent::Lost { error });
        return Next::End;
    }
    answer(s, Err(failure));
    s.tx_after(id, true);
    s.say_refused(astray);
    Next::Wait
}

/// Undo what the steps did: go back to the savepoint (when the user's transaction is still
/// open: an interrupted write rolls all of it back) and release it, or roll the Apply's own
/// transaction back. Whether nothing of it is left open.
fn undone(conn: &Connection, savepoint: bool) -> bool {
    if conn.is_autocommit() {
        return true;
    }
    if savepoint {
        let back = conn.execute_batch(&format!("ROLLBACK TO {SAVEPOINT}; RELEASE {SAVEPOINT}"));
        return back.is_ok();
    }
    let _ = conn.execute_batch("ROLLBACK");
    conn.is_autocommit()
}
