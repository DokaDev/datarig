//! `DbCommand::ApplyEdits`: a result's changes, as the statements `edit` wrote for them, in one
//! transaction. Each step is one round trip (the unnamed statement, every column in text), its
//! count read from the server's command tag and compared with the one it must give before the
//! next goes out, and the columns a read of the table's columns lists with those it must list;
//! the transaction's start and its end are one more each.
//!
//! Inside a block (the user's, or one opened for manual commit) the steps run under the driver's
//! savepoint [`SAVEPOINT`]: released when every step stood, rolled back to otherwise, so the
//! block is as it was and not aborted. Outside a block they run in a transaction of their own
//! that starts as the session's do ([`Env::begin`]: the search path and the lock wait limit
//! behind a pooler go in it, nothing is left on the server connection), committed after the
//! last step, or left open for manual commit; rolled back when a step fails.

use super::{Closed, Env, Link, Tx, columns_of, decode, formats_of, idle_limit, probe};
use crate::connect::{db_error, is_cancel};
use crate::engine::DIALECT;
use crate::route::Held;
use crate::values::{styled_in, text_as_shown};
use datarig_core::driver::{AppliedStep, ApplyError, ApplyFailure, ApplyTx, DbError, DbEvent, TextStyle};
use datarig_core::edit::{Expect, Same, Step, WrittenIn};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio_postgres::{Client, SimpleQueryMessage};

/// The savepoint an Apply runs under inside a block.
const SAVEPOINT: &str = "datarig_apply";

/// Back to before [`SAVEPOINT`]: the block as it was before the Apply, not aborted.
const UNDO: &str = "ROLLBACK TO SAVEPOINT datarig_apply; RELEASE SAVEPOINT datarig_apply";

/// Where the steps run.
#[derive(Clone, Copy)]
enum Mode {
    /// Under [`SAVEPOINT`] in the open block.
    Savepoint,
    /// In a transaction of their own, committed after them.
    Own,
    /// In a transaction opened for manual commit (its idle limit), left open after them.
    Keep(Option<Duration>),
}

fn fail(step: Option<usize>, error: DbError) -> ApplyFailure {
    ApplyFailure { step, why: ApplyError::Db(error) }
}

/// A step's failure as the answer says it (a cancel is `Cancelled`).
fn step_error(e: &tokio_postgres::Error) -> DbError {
    if is_cancel(e) { DbError::Cancelled } else { db_error(e) }
}

/// Tests: what happens at given points of an Apply, so the paths a cancel takes can be run at
/// will.
#[derive(Default)]
pub(super) struct Hooks<'a> {
    /// Runs before step `i` is sent, and with the number of steps once the last one ran (a test
    /// asks for a cancel there).
    #[cfg(test)]
    pub(super) before_step: Option<&'a (dyn Fn(usize) + Sync)>,
    /// Sent in front of the first undo, in its request (a statement that fails as a cancel that
    /// landed on the undo does).
    #[cfg(test)]
    pub(super) undo_first: Option<&'a str>,
    pub(super) _hooks: std::marker::PhantomData<&'a ()>,
}

impl Hooks<'_> {
    fn before_step(&self, _i: usize) {
        #[cfg(test)]
        if let Some(h) = self.before_step {
            h(_i);
        }
    }
}

/// Run `sql`, one of the driver's own statements that undo an Apply: again once when a cancel
/// landed on it (a block it would leave aborted takes it then). Whether it ran.
async fn undo(client: &Client, link: &mut Link, sql: &str, _hooks: &Hooks<'_>) -> Result<bool, Closed> {
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut first = sql.to_string();
    #[cfg(test)]
    if let Some(pre) = _hooks.undo_first {
        first = format!("{pre}; {sql}");
    }
    for text in [first.as_str(), sql] {
        match link.guard(None, client.batch_execute(text)).await? {
            Ok(()) => return Ok(true),
            Err(e) if is_cancel(&e) => {}
            Err(_) => return Ok(false),
        }
    }
    Ok(false)
}

/// What the checks of an Apply that read values again know from the ones before.
#[derive(Default)]
struct Reading {
    /// The formats a result has the columns of a check in, by the columns' names: the same columns of the same
    /// table in every check, and the locks of the first keep their types.
    formats: BTreeMap<Vec<String>, Vec<i16>>,
    /// The session's `extra_float_digits` where the user lowered it so that two numbers may be written alike, once
    /// it was asked.
    digits: Option<Option<String>>,
}

/// `extra_float_digits` where it was changed in the session to less than what writes each number as itself.
const LOWERED: &str = "SELECT setting FROM pg_catalog.pg_settings \
     WHERE name OPERATOR(pg_catalog.=) 'extra_float_digits' AND setting IS DISTINCT FROM reset_val \
     AND setting::pg_catalog.int4 OPERATOR(pg_catalog.<) 1";

/// The settings that decide how the server writes a value of a type it writes itself, and that it does not
/// report: digits of numbers, bytes, money, the name of a table that another schema hides.
const UNREPORTED: &str = "SELECT name FROM pg_catalog.pg_settings \
     WHERE name OPERATOR(pg_catalog.=) ANY (ARRAY['extra_float_digits', 'bytea_output', 'lc_monetary', 'search_path']) \
     AND setting IS DISTINCT FROM reset_val ORDER BY name";

/// The statements that write dates and intervals in `s` until the transaction ends.
fn set_style(s: &TextStyle) -> String {
    let lit = |v: &str| DIALECT.quote_literal(v);
    format!(
        "SET LOCAL DateStyle = {}; SET LOCAL IntervalStyle = {}; SET LOCAL TimeZone = {}",
        lit(&s.date_style),
        lit(&s.interval_style),
        lit(&s.time_zone)
    )
}

/// Runs check `sql`, which reads values again, in the formats and the settings that a result has them in, and
/// compares each row with `same`: `None` when all are as they were read.
async fn read_again(
    client: &Client,
    env: &Env<'_>,
    reading: &mut Reading,
    sql: &str,
    same: &Same,
) -> Result<Option<ApplyError>, tokio_postgres::Error> {
    let asked = match reading.formats.get(&same.columns) {
        Some(f) => f.clone(),
        None => {
            let f = formats_of(&client.prepare_unnamed_wrapped(sql, &[], None).await?);
            reading.formats.insert(same.columns.clone(), f.clone());
            f
        }
    };
    // Only what the server writes itself is written by its settings.
    let now = env.events.style();
    let text_in = match &same.text_in {
        Some(WrittenIn::Style(read)) => Some(read),
        _ => None,
    };
    let other = text_in.filter(|read| asked.contains(&0) && now.as_ref().is_some_and(|now| now != *read));
    if asked.contains(&0) && reading.digits.is_none() {
        let rows = client.simple_query(LOWERED).await?;
        let value = |m: &SimpleQueryMessage| match m {
            SimpleQueryMessage::Row(r) => r.get(0).map(String::from),
            _ => None,
        };
        reading.digits = Some(rows.iter().find_map(value));
    }
    // With all digits a number that was changed looks other. One that was read without them may, too: then it is
    // said that the setting was changed.
    let digits = reading.digits.as_ref().and_then(Option::as_ref).filter(|_| asked.contains(&0));
    let digits_to = |v: &str| format!("SET LOCAL extra_float_digits = {}", DIALECT.quote_literal(v));
    if digits.is_some() {
        client.batch_execute(&digits_to("1")).await?;
    }
    if let Some(read) = other {
        client.batch_execute(&set_style(read)).await?;
    }
    let ran = client.execute_pipelined_in(sql, &asked).await?;
    if let (Some(_), Some(now)) = (other, &now) {
        client.batch_execute(&set_style(now)).await?;
    }
    if let Some(v) = digits {
        client.batch_execute(&digits_to(v)).await?;
    }
    let got = ran.rows.len() as u64;
    if got != same.rows {
        return Ok(Some(ApplyError::Count { got }));
    }
    let rows = decode(&ran.rows, &asked);
    let differ = |c: usize| rows.iter().any(|r| r.get(c) != same.cells.get(c));
    let differing: Vec<usize> = (0..same.cells.len()).filter(|c| differ(*c)).collect();
    if differing.is_empty() {
        return Ok(None);
    }
    // One that no setting touches was changed, and so was one that is NULL on one side alone.
    let null = |c: usize| rows.iter().any(|r| r[c].is_none() != same.cells[c].is_none());
    if differing.iter().any(|&c| asked.get(c) != Some(&0) || null(c)) {
        return Ok(Some(ApplyError::Count { got: 0 }));
    }
    let mut settings: Vec<String> = Vec::new();
    for m in client.simple_query(UNREPORTED).await? {
        if let SimpleQueryMessage::Row(r) = m {
            settings.extend(r.get(0).map(String::from));
        }
    }
    let dated = |c: &usize| {
        let stmt = ran.statement.as_ref();
        stmt.and_then(|s| s.columns().get(*c)).is_some_and(|col| styled_in(col.type_(), 0))
    };
    if (text_in.is_none() || now.is_none()) && differing.iter().any(dated) {
        settings.extend(["DateStyle", "IntervalStyle", "TimeZone"].map(String::from));
    }
    Ok(Some(match settings.is_empty() {
        true => ApplyError::Count { got: 0 },
        false => ApplyError::Settings { settings },
    }))
}

/// Apply `steps` for request `id` and answer with exactly one `Applied`, then the state. A
/// session the UI closed meanwhile answers nothing; a cancel that could not be sent comes back
/// for the caller to answer. `Some` when the session must end now, for that reason: what the
/// steps did could not be undone for sure, and closing the connection makes the server roll it
/// back (a later `COMMIT` could keep changes said not to be applied).
#[allow(clippy::too_many_arguments)]
pub(super) async fn apply(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    id: u64,
    steps: &[Step],
    rule: ApplyTx,
    cache_off: bool,
    hooks: &Hooks<'_>,
) -> Result<Option<DbError>, Closed> {
    env.failed.store(false, Ordering::SeqCst);
    let answer = |result| {
        let _ = env.events.send(DbEvent::Applied { id, result });
    };
    if env.read_only {
        answer(Err(fail(None, DbError::ReadWriteRefused)));
        return Ok(None);
    }
    // A cancel lands only on a step: inside the user's block one that lands on the probe, the
    // start (before the savepoint exists), an undo or the release would abort the block, and the
    // user's earlier work in it would be lost. One asked meanwhile stops the steps before the
    // next.
    let mut held = Held::new(&env.token.hold).await;
    // Asked before the hold: it may be on its way (a cancel names no statement), so nothing is
    // sent for it to land on.
    if env.cancel.asked() {
        answer(Err(fail(None, DbError::Cancelled)));
        return Ok(None);
    }
    if tx.unsure {
        probe(client, link, env, tx).await?;
    }
    // Whether a block is open is not known (asking failed): nothing is sent.
    if tx.unsure {
        answer(Err(fail(None, DbError::Closed)));
        return Ok(None);
    }
    if tx.block && tx.aborted {
        answer(Err(fail(None, DbError::NotSupported)));
        return Ok(None);
    }
    if steps.is_empty() {
        answer(Ok(Vec::new()));
        return Ok(None);
    }
    if client.is_closed() {
        tx.unsure = true;
        answer(Err(fail(None, DbError::Closed)));
        return Ok(None);
    }
    let mode = match rule {
        _ if tx.block => Mode::Savepoint,
        ApplyTx::Commit => Mode::Own,
        ApplyTx::Keep { idle_timeout } => Mode::Keep(idle_timeout),
    };
    // In a transaction of its own a cancel ends nothing of the user's: it may land anywhere.
    if !matches!(mode, Mode::Savepoint) {
        held.end();
    }
    let start = match mode {
        Mode::Savepoint => {
            let mut first = tx.take_first(env);
            first.push(format!("SAVEPOINT {SAVEPOINT}"));
            first
        }
        Mode::Own => env.begin(),
        Mode::Keep(idle) => {
            let mut begin = env.begin();
            begin.extend(idle.map(idle_limit));
            begin
        }
    };
    if let Err(e) = link.guard(None, client.batch_execute(&start.join("; "))).await? {
        // A block opened by it is aborted, a savepoint not set: back to before it.
        let sql = if matches!(mode, Mode::Savepoint) { "ROLLBACK TO SAVEPOINT datarig_apply" } else { "ROLLBACK" };
        undo(client, link, sql, hooks).await?;
        probe(client, link, env, tx).await?;
        answer(Err(fail(None, step_error(&e))));
        return Ok(None);
    }
    let mut done = Vec::with_capacity(steps.len());
    let mut failure = None;
    let mut reading = Reading::default();
    for (i, step) in steps.iter().enumerate() {
        hooks.before_step(i);
        if env.cancel.asked() {
            failure = Some(fail(Some(i), DbError::Cancelled));
            break;
        }
        // Every row it matches (0: no limit), so a check locks them all.
        held.release();
        // Asked while held, after the check above: it was not sent.
        if env.cancel.asked() {
            failure = Some(fail(Some(i), DbError::Cancelled));
            held.hold().await;
            break;
        }
        if let Expect::Same(same) = &step.expect {
            let read = link.guard(Some(env.token), read_again(client, env, &mut reading, &step.sql, same)).await;
            held.hold().await;
            if cache_off {
                client.forget_typeinfo_statements();
            }
            match read? {
                Ok(None) => {
                    done.push(AppliedStep { count: same.rows, returned: None, unshown: Vec::new(), insert_id: None });
                    continue;
                }
                Ok(Some(why)) => failure = Some(ApplyFailure { step: Some(i), why }),
                Err(e) => failure = Some(fail(Some(i), step_error(&e))),
            }
            break;
        }
        let ran = link.guard(Some(env.token), client.execute_pipelined_wrapped(&step.sql, 0, &[], None)).await;
        held.hold().await;
        let ran = ran?;
        if cache_off {
            // A type lookup's statements go with the transaction too.
            client.forget_typeinfo_statements();
        }
        let ran = match ran {
            Ok(ran) => ran,
            Err(e) => {
                failure = Some(fail(Some(i), step_error(&e)));
                break;
            }
        };
        let Some(count) = ran.rows_affected else {
            failure = Some(fail(Some(i), DbError::NoResult));
            break;
        };
        if count != step.expect.count() {
            failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Count { got: count } });
            break;
        }
        // The columns of the table the name reaches here, as the server describes the read's
        // answer (none when it described none).
        if let Expect::Columns(_) = &step.expect {
            let got: Vec<String> = ran
                .statement
                .as_ref()
                .map_or_else(Vec::new, |stmt| stmt.columns().iter().map(|c| c.name().to_string()).collect());
            if !step.expect.columns_are(&got) {
                failure = Some(ApplyFailure { step: Some(i), why: ApplyError::Columns { got } });
                break;
            }
        }
        let (returned, unshown) = match (&step.expect, ran.statement) {
            (Expect::Affected(_), Some(stmt)) => {
                let text = vec![0; stmt.columns().len()];
                let mut rows = decode(&ran.rows, &text);
                // In the form a result shows them, else said to be in another.
                let mut unshown = Vec::new();
                for (c, col) in stmt.columns().iter().enumerate() {
                    let mut alike = true;
                    for v in rows.iter_mut().filter_map(|r| r.get_mut(c)?.as_mut()) {
                        match text_as_shown(col.type_(), v) {
                            Some(shown) => *v = shown,
                            None => alike = false,
                        }
                    }
                    if !alike {
                        unshown.push(c);
                    }
                }
                (Some((columns_of(stmt.columns(), &text), rows)), unshown)
            }
            _ => (None, Vec::new()),
        };
        done.push(AppliedStep { count, returned, unshown, insert_id: None });
    }
    // A cancel asked for once the last step ran: nothing is kept.
    if failure.is_none() {
        hooks.before_step(steps.len());
    }
    if failure.is_none() && env.cancel.asked() {
        failure = Some(fail(None, DbError::Cancelled));
    }
    if let Some(failure) = failure {
        let sql = if matches!(mode, Mode::Savepoint) { UNDO } else { "ROLLBACK" };
        let undone = undo(client, link, sql, hooks).await?;
        answer(Err(failure));
        if !undone {
            return Ok(Some(DbError::ApplyNotUndone));
        }
        return Ok(None);
    }
    match mode {
        Mode::Savepoint => {
            let released = link.guard(None, client.batch_execute(&format!("RELEASE SAVEPOINT {SAVEPOINT}"))).await?;
            if let Err(e) = released {
                let undone = undo(client, link, UNDO, hooks).await?;
                answer(Err(fail(None, db_error(&e))));
                if !undone {
                    return Ok(Some(DbError::ApplyNotUndone));
                }
                return Ok(None);
            }
            answer(Ok(done));
        }
        Mode::Own => match link.guard(None, client.command_tag("COMMIT")).await? {
            Ok(tag) if tag == "COMMIT" => answer(Ok(done)),
            // The block was aborted after all: the server rolled it back.
            Ok(_) => answer(Err(fail(None, DbError::NoResult))),
            // The connection ended (a server error that ends the session is a `FATAL` one):
            // whether the server committed is not known.
            Err(e) if e.as_db_error().is_none_or(|d| matches!(d.severity(), "FATAL" | "PANIC")) => {
                tx.unsure = true;
                answer(Err(fail(None, DbError::CommitUnknown)));
            }
            // Stopped by a cancel: nothing was committed. Either the `COMMIT` did not run (a
            // second signal of one asked earlier), and the block is still open, aborted; or the
            // cancel came during its own work (a deferred trigger), and the server ended the
            // block. Rolled back here, as a failed Apply's own block is, so no aborted block is
            // left behind (a `ROLLBACK` with none open only warns).
            Err(e) if is_cancel(&e) => {
                let undone = undo(client, link, "ROLLBACK", hooks).await?;
                answer(Err(fail(None, DbError::Cancelled)));
                if !undone {
                    return Ok(Some(DbError::ApplyNotUndone));
                }
            }
            // Refused (a deferred constraint): the server rolled back and ended the block.
            Err(e) => answer(Err(fail(None, db_error(&e)))),
        },
        Mode::Keep(idle) => {
            (tx.block, tx.aborted, tx.first_pending) = (true, false, false);
            (tx.idle, tx.idle_due) = (idle, false);
            tx.opening = Some((id, 0));
            answer(Ok(done));
            // Reported as a block opened for manual commit.
            env.report(tx, true);
        }
    }
    Ok(None)
}
