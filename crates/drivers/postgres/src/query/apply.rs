//! `DbCommand::ApplyEdits`: a result's changes, as the statements `edit` wrote for them, in one
//! transaction. Each step is one request (the unnamed statement, every column in text), its
//! count read from the server's command tag and compared with the one it must give, and the
//! columns a read of the table's columns lists with those it must list. The steps of a group
//! ([`together`]: checks, or writes of a table without triggers) are on their way at once, so a
//! group costs one round trip: the answers of all of them are looked at before the next group goes
//! out. Whether a table has triggers is known from before, so it is looked at again ([`RUNS_MORE`])
//! after the first write, whose lock keeps others from making one until the transaction ends. After
//! an error the server does nothing more in the block. The transaction's start and its
//! end are one round trip more each.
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
use datarig_core::edit::{Expect, Same, Step, WrittenIn, together};
use futures::FutureExt;
use futures::future::BoxFuture;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::task::Poll;
use std::time::Duration;
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Executed, SimpleQueryMessage};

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
    /// The settings that were asked, once one of the columns is written by the server.
    asked: Option<Asked>,
}

/// The settings of the session that the server does not report ([`LOWERED`], [`UNREPORTED`]).
struct Asked {
    /// The session's `extra_float_digits` where the user lowered it so that two numbers may be written alike.
    digits: Option<String>,
    /// Those of [`UNREPORTED`] that were changed.
    changed: Vec<String>,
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

/// Whether the writes of this transaction run more than themselves, or it can't be known: a table that it writes to has
/// a trigger or a rule. The lock of a write keeps others from making one. Where the transaction sees the catalogue as
/// it was at its start, a newer trigger would not be seen.
const RUNS_MORE: &str = "SELECT pg_catalog.current_setting('transaction_isolation') \
     OPERATOR(pg_catalog.=) ANY (ARRAY['repeatable read', 'serializable']) OR EXISTS (\
     SELECT FROM pg_catalog.pg_locks l WHERE l.pid OPERATOR(pg_catalog.=) pg_catalog.pg_backend_pid() \
     AND l.locktype OPERATOR(pg_catalog.=) 'relation' AND l.mode OPERATOR(pg_catalog.=) 'RowExclusiveLock' AND (\
     EXISTS (SELECT FROM pg_catalog.pg_trigger g WHERE g.tgrelid OPERATOR(pg_catalog.=) l.relation AND NOT g.tgisinternal) \
     OR EXISTS (SELECT FROM pg_catalog.pg_rewrite r WHERE r.ev_class OPERATOR(pg_catalog.=) l.relation)))";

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

/// Runs `requests` with all of them on their way at once, in their order: the client sends a request the first time
/// it is polled, and the server answers them one after the other. Each is answered, also after one that failed.
async fn at_once<T>(requests: Vec<BoxFuture<'_, T>>) -> Vec<T> {
    let mut answers: Vec<Option<T>> = requests.iter().map(|_| None).collect();
    let mut waiting: Vec<_> = requests.into_iter().enumerate().collect();
    std::future::poll_fn(move |cx| {
        waiting.retain_mut(|(i, request)| match request.poll_unpin(cx) {
            Poll::Ready(answer) => {
                answers[*i] = Some(answer);
                false
            }
            Poll::Pending => true,
        });
        match waiting.is_empty() {
            true => Poll::Ready(std::mem::take(&mut answers).into_iter().flatten().collect()),
            false => Poll::Pending,
        }
    })
    .await
}

/// The first column of each row.
fn firsts(messages: &[SimpleQueryMessage]) -> Vec<String> {
    let first = |m: &SimpleQueryMessage| match m {
        SimpleQueryMessage::Row(r) => r.get(0).map(String::from),
        _ => None,
    };
    messages.iter().filter_map(first).collect()
}

/// Asks what the checks of `steps` that read values again need to know before they are sent; else the step (from 0)
/// that could not be asked about.
async fn learn(client: &Client, reading: &mut Reading, steps: &[Step]) -> Result<(), (usize, tokio_postgres::Error)> {
    let mut new: BTreeMap<&Vec<String>, usize> = BTreeMap::new();
    for (i, step) in steps.iter().enumerate() {
        if let Expect::Same(same) = &step.expect
            && !reading.formats.contains_key(&same.columns)
        {
            new.entry(&same.columns).or_insert(i);
        }
    }
    let described = new.values().map(|i| client.prepare_unnamed_wrapped(&steps[*i].sql, &[], None).boxed());
    let described = root_cause(at_once(described.collect()).await);
    let which: Vec<usize> = new.values().copied().collect();
    for (columns, statement) in new.into_keys().zip(described.map_err(|(n, e)| (which[n], e))?) {
        reading.formats.insert(columns.clone(), formats_of(&statement));
    }
    if reading.asked.is_none() && reading.formats.values().any(|f| f.contains(&0)) {
        let asked = at_once(vec![client.simple_query(LOWERED).boxed(), client.simple_query(UNREPORTED).boxed()]);
        let asked = root_cause(asked.await).map_err(|(_, e)| (0, e))?;
        reading.asked = Some(Asked { digits: firsts(&asked[0]).pop(), changed: firsts(&asked[1]) });
    }
    Ok(())
}

/// Whether a statement was refused only because one before it had failed: the block is aborted.
fn after_another(e: &tokio_postgres::Error) -> bool {
    e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION)
}

/// The answers, or the error that made the others fail, with which one it is.
fn root_cause<T>(answers: Vec<Result<T, tokio_postgres::Error>>) -> Result<Vec<T>, (usize, tokio_postgres::Error)> {
    let mut all = Vec::with_capacity(answers.len());
    let mut failed: Option<(usize, tokio_postgres::Error)> = None;
    for (i, answer) in answers.into_iter().enumerate() {
        match (answer, &failed) {
            (Ok(v), _) => all.push(v),
            (Err(e), None) => failed = Some((i, e)),
            (Err(e), Some((_, before))) if after_another(before) && !after_another(&e) => failed = Some((i, e)),
            (Err(_), Some(_)) => {}
        }
    }
    failed.map_or(Ok(all), Err)
}

/// A step that runs, and how its values are read.
struct Sent<'a> {
    step: &'a Step,
    /// The formats its values are read in, for a check that reads them again.
    formats: Vec<i16>,
    /// What is set for it alone, and set back: a result has its values in other settings than the session has now.
    set: Option<(String, String)>,
}

impl<'a> Sent<'a> {
    /// `now`: how the session writes dates and intervals.
    fn new(step: &'a Step, reading: &Reading, now: Option<&TextStyle>) -> Self {
        let Expect::Same(same) = &step.expect else { return Self { step, formats: Vec::new(), set: None } };
        let formats = reading.formats.get(&same.columns).cloned().unwrap_or_default();
        // Only what the server writes itself is written by its settings.
        if !formats.contains(&0) {
            return Self { step, formats, set: None };
        }
        let (mut set, mut back) = (Vec::new(), Vec::new());
        // With all digits a number that was changed looks other. One that was read without them may, too: then it is
        // said that the setting was changed.
        if let Some(digits) = reading.asked.as_ref().and_then(|a| a.digits.as_ref()) {
            let digits_to = |v: &str| format!("SET LOCAL extra_float_digits = {}", DIALECT.quote_literal(v));
            set.push(digits_to("1"));
            back.push(digits_to(digits));
        }
        if let (Some(WrittenIn::Style(read)), Some(now)) = (&same.text_in, now)
            && read != now
        {
            set.push(set_style(read));
            back.push(set_style(now));
        }
        Self { step, formats, set: (!set.is_empty()).then(|| (set.join("; "), back.join("; "))) }
    }

    /// The requests it is, in their order.
    fn requests<'c>(
        &'c self,
        client: &'c Client,
    ) -> Vec<BoxFuture<'c, Result<Option<Executed>, tokio_postgres::Error>>> {
        let setting = |sql: &'c String| client.batch_execute(sql).map(|r| r.map(|()| None)).boxed();
        let run = match &self.step.expect {
            Expect::Same(_) => client.execute_pipelined_in(&self.step.sql, &self.formats).boxed(),
            _ => client.execute_pipelined_wrapped(&self.step.sql, 0, &[], None).boxed(),
        };
        let run = run.map(|r| r.map(Some)).boxed();
        match &self.set {
            Some((set, back)) => vec![setting(set), run, setting(back)],
            None => vec![run],
        }
    }

    /// What its answer says: what it did, or why the changes cannot stand.
    fn outcome(&self, ran: Executed, reading: &Reading, now: Option<&TextStyle>) -> Result<AppliedStep, ApplyError> {
        if let Expect::Same(same) = &self.step.expect {
            return match differs(same, &ran, &self.formats, reading, now) {
                Some(why) => Err(why),
                None => Ok(AppliedStep { count: same.rows, ..AppliedStep::default() }),
            };
        }
        if let Expect::Place(place) = &self.step.expect {
            let facts = decode(&ran.rows, &[0, 0]).into_iter().filter_map(|row| match &row[..] {
                [Some(name), value] => Some((name.clone(), value.clone())),
                _ => None,
            });
            return match place.moved(&facts.collect()) {
                Some(why) => Err(ApplyError::Moved(why)),
                None => Ok(AppliedStep::default()),
            };
        }
        let count = ran.rows_affected.ok_or(ApplyError::Db(DbError::NoResult))?;
        if count != self.step.expect.count() {
            return Err(ApplyError::Count { got: count });
        }
        // The columns of the table the name reaches here, as the server describes the read's
        // answer (none when it described none).
        if let Expect::Columns(_) = &self.step.expect {
            let got: Vec<String> = ran
                .statement
                .as_ref()
                .map_or_else(Vec::new, |stmt| stmt.columns().iter().map(|c| c.name().to_string()).collect());
            if !self.step.expect.columns_are(&got) {
                return Err(ApplyError::Columns { got });
            }
        }
        let (returned, unshown) = match (&self.step.expect, ran.statement) {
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
        Ok(AppliedStep { count, returned, unshown, insert_id: None })
    }
}

/// Compares the rows of a check that read values again, in the formats `asked`, with `same`: `None` when all are as
/// they were read.
fn differs(
    same: &Same,
    ran: &Executed,
    asked: &[i16],
    reading: &Reading,
    now: Option<&TextStyle>,
) -> Option<ApplyError> {
    let got = ran.rows.len() as u64;
    if got != same.rows {
        return Some(ApplyError::Count { got });
    }
    let rows = decode(&ran.rows, asked);
    let differ = |c: usize| rows.iter().any(|r| r.get(c) != same.cells.get(c));
    let differing: Vec<usize> = (0..same.cells.len()).filter(|c| differ(*c)).collect();
    if differing.is_empty() {
        return None;
    }
    // One that no setting touches was changed, and so was one that is NULL on one side alone.
    let null = |c: usize| rows.iter().any(|r| r[c].is_none() != same.cells[c].is_none());
    if differing.iter().any(|&c| asked.get(c) != Some(&0) || null(c)) {
        return Some(ApplyError::Count { got: 0 });
    }
    let mut settings = reading.asked.as_ref().map_or_else(Vec::new, |a| a.changed.clone());
    let dated = |c: &usize| {
        let stmt = ran.statement.as_ref();
        stmt.and_then(|s| s.columns().get(*c)).is_some_and(|col| styled_in(col.type_(), 0))
    };
    let text_in = matches!(same.text_in, Some(WrittenIn::Style(_)));
    if (!text_in || now.is_none()) && differing.iter().any(dated) {
        settings.extend(["DateStyle", "IntervalStyle", "TimeZone"].map(String::from));
    }
    Some(match settings.is_empty() {
        true => ApplyError::Count { got: 0 },
        false => ApplyError::Settings { settings },
    })
}

/// Runs `steps`, which [`together`] put in one group, all of them on their way at once. What each did, up to the
/// first that failed, and that one (from 0) with why. In the block that an Apply runs in, the server does nothing of
/// what comes after an error, and the undo takes back what came after another failure.
async fn run_group(
    client: &Client,
    env: &Env<'_>,
    reading: &mut Reading,
    steps: &[Step],
) -> Result<Vec<AppliedStep>, (usize, ApplyError)> {
    learn(client, reading, steps).await.map_err(|(i, e)| (i, ApplyError::Db(step_error(&e))))?;
    let now = env.events.style();
    let sent: Vec<Sent<'_>> = steps.iter().map(|s| Sent::new(s, reading, now.as_ref())).collect();
    let parts: Vec<_> = sent.iter().map(|s| s.requests(client)).collect();
    let sizes: Vec<usize> = parts.iter().map(Vec::len).collect();
    let mut answers = at_once(parts.into_iter().flatten().collect()).await.into_iter();
    let (mut done, mut after) = (Vec::with_capacity(steps.len()), None);
    for (i, (s, n)) in sent.iter().zip(sizes).enumerate() {
        let ran = match root_cause(answers.by_ref().take(n).collect()) {
            Ok(ran) => ran.into_iter().flatten().next(),
            // The types of its answer could not be looked up any more: a later one failed first.
            Err((_, e)) if after_another(&e) => {
                after.get_or_insert((i, e));
                continue;
            }
            Err((_, e)) => return Err((i, ApplyError::Db(step_error(&e)))),
        };
        if after.is_some() {
            continue;
        }
        let ran = ran.ok_or((i, ApplyError::Db(DbError::NoResult)))?;
        done.push(s.outcome(ran, reading, now.as_ref()).map_err(|why| (i, why))?);
    }
    match after {
        Some((i, e)) => Err((i, ApplyError::Db(step_error(&e)))),
        None => Ok(done),
    }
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
    let mut groups: VecDeque<Range<usize>> = together(steps).into();
    // Whether the writes may go together: not known before the first one.
    let mut joined: Option<bool> = None;
    while let Some(group) = groups.pop_front() {
        let first = group.start;
        let writes = group.len() > 1 && matches!(steps[first].expect, Expect::Affected(_));
        // The first write goes by itself, or every one.
        let group = if writes && joined != Some(true) {
            groups.push_front(first + 1..group.end);
            first..first + 1
        } else {
            group
        };
        let ask = writes && joined.is_none();
        hooks.before_step(first);
        if env.cancel.asked() {
            failure = Some(fail(Some(first), DbError::Cancelled));
            break;
        }
        // Every row it matches (0: no limit), so a check locks them all.
        held.release();
        // Asked while held, after the check above: it was not sent.
        if env.cancel.asked() {
            failure = Some(fail(Some(first), DbError::Cancelled));
            held.hold().await;
            break;
        }
        let run = async {
            let ran = run_group(client, env, &mut reading, &steps[group]);
            if !ask {
                return (ran.await, None);
            }
            // On their way together: this costs no round trip of its own.
            let (ran, more) = futures::join!(ran, client.simple_query(RUNS_MORE));
            (ran, Some(more))
        };
        let (ran, more) = match link.guard(Some(env.token), run).await {
            Ok((ran, more)) => (Ok(ran), more),
            Err(closed) => (Err(closed), None),
        };
        if let Some(more) = more {
            // Not answered: as if there were one.
            joined = Some(more.is_ok_and(|m| firsts(&m) == ["f"]));
        }
        held.hold().await;
        if cache_off {
            // A type lookup's statements go with the transaction too.
            client.forget_typeinfo_statements();
        }
        match ran? {
            Ok(ran) => done.extend(ran),
            Err((i, why)) => {
                failure = Some(ApplyFailure { step: Some(first + i), why });
                break;
            }
        }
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
