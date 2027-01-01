//! `DbCommand::ApplyEdits`: a result's changes, as the statements `edit` wrote for them, in one
//! transaction on the tab's own session (so a temporary table that shadows a table is the one
//! its rows came from). Each step is one request; a check's count is the rows it returned, a
//! write's the rows it matched (the session runs with `CLIENT_FOUND_ROWS`, so a value set to
//! what it was counts). The count is compared with the one it must give before the next goes
//! out, and so are the columns a read of the table's columns lists (the name reaches the
//! temporary table there too).
//!
//! The server takes one statement at a time, so over a slow connection the time comes from how many
//! there are. Several checks, and several deletes found by the primary key, go as one statement where
//! they can ([`in_one`], [`as_one`]). That one only makes it faster: when it does not do all that the
//! single ones must (a row that does not match, a lock, an error, a warning), what it did is undone
//! and the single ones say what there is to say. After an error all begins anew in a transaction of
//! its own, as the server may have ended the one there was (a deadlock). Deletes of a table that
//! keeps its changes past a rollback, or that has a trigger, are never made one: that is asked once
//! the checks hold the table, so that it stays as it is.
//!
//! Inside the user's transaction (or one opened for manual commit) the steps run under the
//! driver's savepoint [`SAVEPOINT`]: released when every step stood, rolled back to otherwise,
//! so the transaction keeps what it held before (unless the server rolls all of it back, a
//! deadlock: said with `TxClosedBy`). Outside one they run in a transaction of their own,
//! committed after the last step, or left open for manual commit; rolled back when a step fails.
//!
//! A step whose answer carries warnings fails ([`DbError::ApplyWarnings`], with what the server
//! said): without strict mode the server stores a value it had to change (cut, converted, made
//! zero, a SET member dropped) and only warns, so whatever the server's mode nothing it changed
//! is kept. An undo that itself warns (a table that does not take part in transactions kept its
//! changes) answers [`DbError::ApplyKept`].

use super::{
    COMMIT, Closed, Env, Link, ROLLBACK, START, State, Stop, after, cells, drain, facts, failure, idle, peek_rows, rest,
};
use crate::session::my_error;
use crate::values::value_kind;
use datarig_core::driver::{
    AppliedStep, ApplyError, ApplyFailure, ApplyTx, DbError, DbEvent, SessionValues, ValueKind,
};
use datarig_core::edit::{Expect, Same, Step, WrittenIn, as_one, in_one};
use mysql_async::Conn;
use mysql_async::consts::StatusFlags;
use mysql_async::prelude::Queryable;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

/// The savepoint an Apply runs under inside a transaction.
const SAVEPOINT: &str = "datarig_apply";

/// How the session's writes reach the binary log: its format, whether the server keeps one,
/// whether this session's writes go to it. Its own `LIMIT` outranks the session's
/// `sql_select_limit`, which could return no row.
const LOGGING: &str = "SELECT @@SESSION.binlog_format, @@GLOBAL.log_bin, @@SESSION.sql_log_bin LIMIT 1";

/// Whether the server counts notes in a statement's warnings. Its own `LIMIT` outranks the
/// session's `sql_select_limit`, which could return no row.
const NOTES: &str = "SELECT @@SESSION.sql_notes LIMIT 1";

/// How many seconds a statement of the session waits for a lock.
const LOCK_WAIT: &str = "SELECT @@SESSION.innodb_lock_wait_timeout LIMIT 1";

/// Whether `e` is the server's error `code` (1205: it gave up waiting for a lock).
fn is_error(e: &mysql_async::Error, code: u16) -> bool {
    matches!(e, mysql_async::Error::Server(e) if e.code == code)
}

/// Sets the session's lock wait back to `waits`, where the Apply changed it.
async fn wait_as_before(
    conn: &mut Conn,
    link: &mut Link,
    waits: Option<u64>,
) -> Result<Result<(), mysql_async::Error>, Closed> {
    match waits {
        Some(n) => own(conn, link, &format!("SET SESSION innodb_lock_wait_timeout = {n}")).await,
        None => Ok(Ok(())),
    }
}

/// Where the steps run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Under [`SAVEPOINT`] in the open transaction.
    Savepoint,
    /// In a transaction of their own, committed after them.
    Own,
    /// In a transaction opened for manual commit, left open after them.
    Keep,
}

fn fail(step: Option<usize>, error: DbError) -> ApplyFailure {
    ApplyFailure { step, why: ApplyError::Db(error) }
}

/// What one step did ([`run_step`]).
pub(super) struct Ran {
    /// The rows it returned (when it returns rows) or matched.
    pub(super) count: u64,
    /// The `AUTO_INCREMENT` value an insert took.
    insert_id: Option<u64>,
    /// The warnings (and notes) the server reported with its answer.
    pub(super) warnings: u16,
    /// The names of the columns it returned, as the session reads them; none for a write. For a
    /// read of the table's columns ([`Expect::Columns`]: `SHOW COLUMNS`), the columns it lists; for one of the
    /// session's time zone ([`Expect::Zone`]), that.
    columns: Vec<String>,
}

/// Run one step. `listing`: a read of the session's time zone, or of the table's columns (`SHOW COLUMNS`, which lists
/// `INVISIBLE` columns and a session's temporary table, where `SELECT *` leaves the first
/// out): its rows name the columns (the first field of each), and it returns no row of data.
pub(super) async fn run_step(conn: &mut Conn, sql: &str, listing: bool) -> Result<Ran, mysql_async::Error> {
    let mut qr = conn.query_iter(sql).await?;
    if listing {
        let rows: Vec<mysql_async::Row> = qr.collect().await?;
        let warnings = qr.warnings();
        rest(&mut qr, None).await?;
        let name = |r: &mysql_async::Row| match r.as_ref(0) {
            Some(mysql_async::Value::Bytes(b)) => String::from_utf8_lossy(b).into_owned(),
            _ => String::new(),
        };
        return Ok(Ran { count: 0, insert_id: None, warnings, columns: rows.iter().map(name).collect() });
    }
    let columns: Vec<String> =
        qr.columns().map(|c| c.iter().map(|c| c.name_str().into_owned()).collect()).unwrap_or_default();
    let returns = !columns.is_empty();
    let rows = drain(&mut qr).await?;
    let (affected, insert_id, warnings) = (qr.affected_rows(), qr.last_insert_id(), qr.warnings());
    rest(&mut qr, None).await?;
    let count = if returns { rows } else { affected };
    Ok(Ran { count, insert_id: insert_id.filter(|n| *n > 0), warnings, columns })
}

/// Run check `sql`, which reads values again, and compare each row with `same`, its cells made as a result's are:
/// what the step did, and the kinds of the columns that differ (`None`: one of them is NULL on one side alone).
async fn read_again(
    conn: &mut Conn,
    sql: &str,
    same: &Same,
) -> Result<(Ran, Vec<Option<ValueKind>>), mysql_async::Error> {
    let mut qr = conn.query_iter(sql).await?;
    let columns = qr.columns().unwrap_or_default();
    let (mut count, mut differ) = (0, BTreeMap::new());
    while let Some(row) = qr.next_in_set().await? {
        count += 1;
        let now = cells(&columns, &row);
        for i in 0..same.cells.len().max(now.len()) {
            let (read, now) = (same.cells.get(i), now.get(i));
            if read != now {
                let one_null = read.is_none_or(Option::is_none) || now.is_none_or(Option::is_none);
                differ.insert(i, columns.get(i).map(value_kind).filter(|_| !one_null));
            }
        }
    }
    let warnings = qr.warnings();
    rest(&mut qr, None).await?;
    Ok((Ran { count, insert_id: None, warnings, columns: Vec::new() }, differ.into_values().collect()))
}

/// Run `sql`, which [`as_one`] made of `steps`: what each did, or `None` when they do not all do what they must (which
/// one, and why, the single ones tell).
async fn run_as_one(
    conn: &mut Conn,
    sql: &str,
    steps: &[Step],
) -> Result<Option<Vec<AppliedStep>>, mysql_async::Error> {
    let did = |count: u64| AppliedStep { count, ..AppliedStep::default() };
    let mut qr = conn.query_iter(sql).await?;
    let columns = qr.columns().unwrap_or_default();
    let mut counts = vec![0; steps.len()];
    let mut stands = true;
    while let Some(row) = qr.next_in_set().await? {
        // In front, which check it is of.
        let now = cells(&columns, &row);
        let (of, now) = now.split_first().map_or((None, &[][..]), |(i, rest)| (i.as_deref(), rest));
        let Some(i) = of.and_then(|i| i.parse::<usize>().ok()).filter(|i| *i < steps.len()) else {
            stands = false;
            continue;
        };
        counts[i] += 1;
        stands &= match &steps[i].expect {
            Expect::Same(same) => now == same.cells,
            _ => true,
        };
    }
    let (affected, warnings) = (qr.affected_rows(), qr.warnings());
    rest(&mut qr, None).await?;
    if columns.is_empty() {
        // Deletes of one row each.
        stands &= affected == steps.len() as u64;
        counts = vec![1; steps.len()];
    }
    stands &= warnings == 0 && steps.iter().zip(&counts).all(|(s, n)| s.expect.count() == *n);
    Ok(stands.then(|| counts.into_iter().map(did).collect()))
}

/// Why values of the kinds `differ` look other than they were read under `read`, in a session that writes them under
/// `now`: changed, unless each may be only written in another way.
fn looks_other(differ: &[Option<ValueKind>], read: Option<&WrittenIn>, now: Option<&SessionValues>) -> ApplyError {
    let read = match read {
        Some(WrittenIn::Session(v)) => Some(v),
        _ => None,
    };
    let known = |v: &str| v != SessionValues::UNKNOWN;
    let same = |of: fn(&SessionValues) -> &str| matches!((read, now), (Some(read), Some(now)) if of(read) == of(now) && known(of(now)));
    let (zone, charset) = (same(|v| &v.time_zone), same(|v| &v.charset));
    let setting = |kind: &Option<ValueKind>| match kind {
        Some(ValueKind::TimestampTz) if !zone => Some("time_zone"),
        // Also what comes as bytes: a text that is not converted does.
        Some(ValueKind::Text | ValueKind::Json | ValueKind::Bytes | ValueKind::Other) if !charset => {
            Some("character_set_results")
        }
        _ => None,
    };
    match differ.iter().map(setting).collect::<Option<BTreeSet<&str>>>() {
        Some(settings) => ApplyError::Settings { settings: settings.into_iter().map(String::from).collect() },
        None => ApplyError::Count { got: 0 },
    }
}

/// The most warnings of a step an Apply's failure shows.
const WARNINGS_SHOWN: usize = 5;

/// The warnings of the statement before (`SHOW WARNINGS`, whose own `LIMIT` outranks the session's
/// `sql_select_limit`), each as `Level Code: Message`; none when they cannot be read (the
/// failure says so all the same).
pub(super) async fn warnings(
    conn: &mut Conn,
    link: &mut Link,
) -> Result<Result<Vec<String>, mysql_async::Error>, Closed> {
    let sql = format!("SHOW WARNINGS LIMIT {WARNINGS_SHOWN}");
    let read = link.guard(None, conn.query::<mysql_async::Row, _>(sql)).await?;
    // Read as bytes: the message comes in the session's result character set, not always UTF-8.
    let text = |row: &mysql_async::Row, i: usize| match row.as_ref(i) {
        Some(mysql_async::Value::Bytes(b)) => String::from_utf8_lossy(b).into_owned(),
        Some(mysql_async::Value::Int(n)) => n.to_string(),
        Some(mysql_async::Value::UInt(n)) => n.to_string(),
        _ => String::new(),
    };
    Ok(read.map(|rows| rows.iter().map(|r| format!("{} {}: {}", text(r, 0), text(r, 1), text(r, 2))).collect()))
}

/// One statement of the driver's own around the steps.
pub(super) async fn own(conn: &mut Conn, link: &mut Link, sql: &str) -> Result<Result<(), mysql_async::Error>, Closed> {
    link.guard(None, conn.query_drop(sql)).await
}

/// Apply `steps` for request `id` and answer with exactly one `Applied`, then the state. A
/// session the UI closed meanwhile answers nothing; a lost one answers before it is said lost.
pub(super) async fn apply(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State,
    id: u64,
    steps: &[Step],
    rule: ApplyTx,
) -> Result<(), Stop> {
    link.serving(env.events, id);
    s.request = id;
    env.failed.store(false, Ordering::SeqCst);
    env.killer.clear();
    let answer = |result| {
        let _ = env.events.send(DbEvent::Applied { id, result });
    };
    if env.read_only {
        answer(Err(fail(None, DbError::ReadWriteRefused)));
        return Ok(());
    }
    // The statements need what the server's edit rules take (MySQL 8.0.17 on, MariaDB); the app
    // does not send them otherwise.
    if crate::engine::derive(env.facts, &s.tracked).edit.is_none() {
        answer(Err(fail(None, DbError::NotSupported)));
        return Ok(());
    }
    if steps.is_empty() {
        answer(Ok(Vec::new()));
        return Ok(());
    }
    // A step fails on the warnings and notes its answer carries: with `sql_notes` off the
    // server counts no note (a value it rounded), so the Apply is not sent. Read in this
    // session right before, so a `SET` of the user's counts; a value not read refuses.
    let notes = link.guard(None, conn.query_first::<Option<i64>, _>(NOTES)).await?;
    match notes {
        Ok(Some(Some(1))) => {}
        Err(e) if e.is_fatal() => return lost_or(e, answer),
        _ => {
            answer(Err(fail(None, DbError::ApplyNotesOff)));
            return Ok(());
        }
    }
    // "Just one" of identical rows is the server's pick (`LIMIT 1`), and a replica replaying the
    // statement picks again: it is sent only while the binary log keeps rows, or nothing of
    // this session. MIXED keeps such a statement as rows (it is unsafe as a statement). Read in
    // this session right before, so a `SET` of the user's counts; a value not read refuses.
    if steps.iter().any(|st| st.one) {
        let read = link.guard(None, conn.query_first::<(Option<String>, Option<i64>, Option<i64>), _>(LOGGING)).await?;
        let refused = match read {
            Ok(Some((format, log_bin, sql_log_bin))) => {
                let rows =
                    format.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("ROW") || f.eq_ignore_ascii_case("MIXED"));
                let unlogged = log_bin == Some(0) || sql_log_bin == Some(0);
                (!rows && !unlogged).then_some(DbError::StatementLogged(format))
            }
            Ok(None) => Some(DbError::StatementLogged(None)),
            Err(e) if e.is_fatal() => return lost_or(e, answer),
            Err(_) => Some(DbError::StatementLogged(None)),
        };
        if let Some(why) = refused {
            answer(Err(fail(None, why)));
            return Ok(());
        }
    }
    let mode = match rule {
        _ if s.tx.open => Mode::Savepoint,
        ApplyTx::Commit => Mode::Own,
        ApplyTx::Keep { .. } => Mode::Keep,
    };
    // A check's rows come whatever the session's limit is: one that could cut them is reset.
    // Before a read of the table's columns the limit is reset whatever it is known to be:
    // `SHOW COLUMNS` is cut by it too, and a cut list may be just the columns the rows were
    // compared on.
    let groups = in_one(steps);
    let rows = |st: &Step| matches!(st.expect, Expect::Rows(_) | Expect::Same(_)).then(|| st.expect.count());
    let most = groups.iter().filter_map(|g| steps[g.clone()].iter().map(rows).sum::<Option<u64>>()).max();
    let listing = steps.iter().any(|st| matches!(st.expect, Expect::Columns(_)));
    let cuts = s.limit.current.is_some_and(|limit| most.is_some_and(|most| limit <= most));
    if listing || cuts {
        if let Err(e) = own(conn, link, "SET SESSION sql_select_limit = DEFAULT").await? {
            return lost_or(e, answer);
        }
        s.tracked.update(conn);
        s.tracked.select_limit = None;
        s.limit.current = None;
    }
    // Whether checks go as one statement, and whether deletes do: not known before the table is held. In the user's
    // transaction the server may tell of triggers and engines what it told at its start: they never do there.
    let mut checks = true;
    let old = crate::engine::Greeting::of(env.facts).family().catalogue_as_at_the_start();
    let mut deletes = (old && mode == Mode::Savepoint).then_some(false);
    // The session's lock wait, while the single deletes wait only shortly.
    let mut waits: Option<u64> = None;
    let start = if mode == Mode::Savepoint { format!("SAVEPOINT {SAVEPOINT}") } else { START.to_string() };
    let mut single = BTreeSet::new();
    let (mut done, mut failed);
    'again: loop {
        if let Err(e) = own(conn, link, &start).await? {
            return lost_or(e, answer);
        }
        done = Vec::with_capacity(steps.len());
        failed = None;
        // The deletes that went as one and did not do what they must.
        let mut wrong = None;
        'steps: for group in groups.iter().cloned() {
            let write = matches!(steps[group.start].expect, Expect::Affected(_));
            let goes = !single.contains(&group.start) && (if write { deletes != Some(false) } else { checks });
            let mut one = as_one(&steps[group.clone()]).filter(|_| goes);
            if write && one.is_some() && deletes.is_none() {
                let kept = super::not_undone(conn, link, env, s, &steps[group.start].sql).await?;
                deletes = Some(kept.is_some_and(|t| t.is_empty()));
                one = one.filter(|_| deletes == Some(true));
            }
            if let Some(sql) = one.filter(|_| !env.asked.asked() && !link.tainted()) {
                env.busy.store(true, Ordering::SeqCst);
                let ran = match link.guard(Some(env.killer), run_as_one(conn, &sql, &steps[group.clone()])).await {
                    Ok(ran) => ran,
                    Err(Closed::CancelNotTaken(why)) => {
                        answer(Err(fail(Some(group.start), DbError::Cancelled)));
                        return Err(Stop::Lost(DbError::CancelNotTaken(why)));
                    }
                    Err(Closed::Ui) => return Err(Stop::Closed),
                };
                idle(env, link).await;
                match ran {
                    Ok(Some(did)) => {
                        done.extend(did);
                        continue;
                    }
                    Err(e) if e.is_fatal() => {
                        let why = failure(&e).0;
                        failed = Some((fail(Some(group.start), why), Some(e)));
                        break;
                    }
                    // The single checks say which row it is.
                    Ok(None) if !write => {}
                    // What was deleted is undone first, and so is all before it. After an error the transaction may
                    // be gone, so a check begins anew too. Which row it was is not known yet.
                    ran => {
                        let (why, waited) = match ran {
                            Err(e) => {
                                // A temporary table can't be read twice in a statement: nor in the next one.
                                checks &= !is_error(&e, 1137);
                                (failure(&e).0, is_error(&e, 1205))
                            }
                            Ok(_) => (DbError::NoResult, false),
                        };
                        wrong = Some((group.start, waited));
                        failed = Some((fail(None, why), None));
                        break;
                    }
                }
            }
            for i in group {
                let step = &steps[i];
                // A cancel asked for, or a connection that runs nothing more (a kill not answered).
                if env.asked.asked() || link.tainted() {
                    failed = Some((fail(Some(i), DbError::Cancelled), None));
                    break 'steps;
                }
                env.busy.store(true, Ordering::SeqCst);
                let listing = matches!(step.expect, Expect::Columns(_) | Expect::Zone(_));
                let mut differ = Vec::new();
                let mut moved = None;
                let run = async {
                    if let Expect::Place(place) = &step.expect {
                        moved = place.moved(&facts(peek_rows(conn, &step.sql, usize::MAX).await?.rows));
                        return Ok(Ran { count: 0, insert_id: None, warnings: 0, columns: Vec::new() });
                    }
                    let Expect::Same(same) = &step.expect else { return run_step(conn, &step.sql, listing).await };
                    let (ran, others) = read_again(conn, &step.sql, same).await?;
                    differ = others;
                    Ok(ran)
                };
                let ran = match link.guard(Some(env.killer), run).await {
                    Ok(ran) => ran,
                    // A kill that did not take cut the connection: the step ends cancelled all the same,
                    // and the server rolls back what is open as the connection ends.
                    Err(Closed::CancelNotTaken(why)) => {
                        answer(Err(fail(Some(i), DbError::Cancelled)));
                        return Err(Stop::Lost(DbError::CancelNotTaken(why)));
                    }
                    Err(Closed::Ui) => return Err(Stop::Closed),
                };
                idle(env, link).await;
                match ran {
                    Ok(_) if moved.is_some() => {
                        let why = moved.take().map_or(ApplyError::Db(DbError::NoResult), ApplyError::Moved);
                        failed = Some((ApplyFailure { step: Some(i), why }, None));
                        break 'steps;
                    }
                    // The server changed or dropped what was sent (a text cut to the column's length,
                    // a character the column cannot hold, a date it made zero, a member of a SET it
                    // dropped: what a server without strict mode does, saying so only in a warning),
                    // or a condition compared values it had to convert: never applied as it is, whatever
                    // the server's mode.
                    Ok(ran) if ran.warnings > 0 => {
                        let shown = match warnings(conn, link).await {
                            Ok(Ok(shown)) => shown,
                            // The connection ended: a table that does not take part in transactions may
                            // keep what the step did, so what was applied is not known.
                            Ok(Err(e)) if e.is_fatal() => {
                                answer(Err(fail(Some(i), DbError::CommitUnknown)));
                                return Err(Stop::Lost(my_error(&e)));
                            }
                            Ok(Err(_)) => Vec::new(),
                            Err(Closed::CancelNotTaken(why)) => {
                                answer(Err(fail(Some(i), DbError::Cancelled)));
                                return Err(Stop::Lost(DbError::CancelNotTaken(why)));
                            }
                            Err(Closed::Ui) => return Err(Stop::Closed),
                        };
                        failed = Some((fail(Some(i), DbError::ApplyWarnings(shown)), None));
                        break 'steps;
                    }
                    Ok(ran) if ran.count != step.expect.count() => {
                        failed =
                            Some((ApplyFailure { step: Some(i), why: ApplyError::Count { got: ran.count } }, None));
                        break 'steps;
                    }
                    // The same text is another moment there.
                    Ok(ran) if matches!(&step.expect, Expect::Zone(read) if ran.columns != [read.as_str()]) => {
                        let got = ran.columns.into_iter().next().unwrap_or_default();
                        failed = Some((ApplyFailure { step: Some(i), why: ApplyError::Zone { got } }, None));
                        break 'steps;
                    }
                    Ok(_) if !differ.is_empty() => {
                        let read = match &step.expect {
                            Expect::Same(same) => same.text_in.as_ref(),
                            _ => None,
                        };
                        let why = looks_other(&differ, read, s.tracked.values().as_ref());
                        failed = Some((ApplyFailure { step: Some(i), why }, None));
                        break 'steps;
                    }
                    // The table there has other columns than the rows were found the same in.
                    Ok(ran) if matches!(step.expect, Expect::Columns(_)) && !step.expect.columns_are(&ran.columns) => {
                        failed =
                            Some((ApplyFailure { step: Some(i), why: ApplyError::Columns { got: ran.columns } }, None));
                        break 'steps;
                    }
                    Ok(Ran { count, insert_id, .. }) => {
                        let insert_id = insert_id.filter(|_| matches!(step.expect, Expect::Affected(_)));
                        done.push(AppliedStep { count, returned: None, unshown: Vec::new(), insert_id });
                    }
                    Err(e) => {
                        let family = crate::engine::Greeting::of(env.facts).family();
                        let why = crate::engine::lock_error(family, &step.sql, failure(&e).0);
                        failed = Some((fail(Some(i), why), Some(e)));
                        break 'steps;
                    }
                }
            }
        }
        // A cancel asked for once the last step ran: nothing is kept.
        if failed.is_none() && env.asked.asked() {
            failed = Some((fail(None, DbError::Cancelled), None));
        }
        // A connection that runs nothing more (a kill not answered) is cut at its next request:
        // nothing more reaches the server, which rolls back what is open as the connection ends.
        if link.tainted() {
            let failure = failed.map_or(fail(None, DbError::Cancelled), |(f, _)| f);
            answer(Err(failure));
            return Ok(());
        }
        if let Some((failure, error)) = failed {
            if let Some(e) = error.filter(|e| e.is_fatal()) {
                answer(Err(failure));
                return Err(Stop::Lost(my_error(&e)));
            }
            let undo = if mode == Mode::Savepoint {
                format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}")
            } else {
                ROLLBACK.to_string()
            };
            let undone = undone(conn, link, &undo).await?;
            if mode == Mode::Savepoint && matches!(undone, Undone::Ran | Undone::Kept) {
                // Gone back to it: what the steps did is undone, whether the release works or not.
                let _ = own(conn, link, &format!("RELEASE SAVEPOINT {SAVEPOINT}")).await?;
            }
            let cancelled = wrong.is_some() && env.asked.asked();
            if let Some((group, waited)) = wrong.filter(|_| undone == Undone::Ran && !cancelled && !link.tainted()) {
                // All again, only these one by one. After a few of them, every one.
                single.insert(group);
                if single.len() >= 3 {
                    (checks, deletes) = (false, Some(false));
                }
                // The single one that waits for the same lock is only to name its row.
                if waited && waits.is_none() {
                    match link.guard(None, conn.query_first::<u64, _>(LOCK_WAIT)).await? {
                        Ok(Some(n)) if n > 1 => {
                            if let Err(e) = own(conn, link, "SET SESSION innodb_lock_wait_timeout = 1").await? {
                                return lost_or(e, answer);
                            }
                            waits = Some(n);
                        }
                        Err(e) if e.is_fatal() => return lost_or(e, answer),
                        _ => {}
                    }
                }
                continue 'again;
            }
            if let Err(e) = wait_as_before(conn, link, waits).await? {
                answer(Err(undone.said(failure)));
                return Err(Stop::Lost(my_error(&e)));
            }
            let failure = if cancelled { fail(None, DbError::Cancelled) } else { failure };
            answer(Err(undone.said(failure)));
            if undone == Undone::Unsure {
                return Err(not_undone(link));
            }
            // The server may have rolled the whole transaction back (a deadlock): the state as it
            // says.
            if mode == Mode::Savepoint
                && let Some(error) = after(conn, link, env, s, "", false, true, false).await?
            {
                return Err(Stop::Lost(error));
            }
            return Ok(());
        }
        break;
    }
    // Before the commit, so that a session that can't be set back applies nothing.
    if let Err(e) = wait_as_before(conn, link, waits).await? {
        answer(Err(fail(None, my_error(&e))));
        return Err(Stop::Lost(my_error(&e)));
    }
    match mode {
        Mode::Savepoint => {
            if let Err(e) = own(conn, link, &format!("RELEASE SAVEPOINT {SAVEPOINT}")).await? {
                if e.is_fatal() {
                    return lost_or(e, answer);
                }
                let undone = undone(conn, link, &format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}")).await?;
                answer(Err(undone.said(fail(None, my_error(&e)))));
                if undone == Undone::Unsure {
                    return Err(not_undone(link));
                }
                if let Some(error) = after(conn, link, env, s, "", false, true, false).await? {
                    return Err(Stop::Lost(error));
                }
                return Ok(());
            }
            answer(Ok(done));
        }
        Mode::Own => match own(conn, link, COMMIT).await? {
            Ok(()) => answer(Ok(done)),
            Err(e) if e.is_fatal() => {
                answer(Err(fail(None, DbError::CommitUnknown)));
                return Err(Stop::Lost(my_error(&e)));
            }
            // Refused: the server says what it left, and it is rolled back.
            Err(e) => {
                let undone = undone(conn, link, ROLLBACK).await?;
                answer(Err(undone.said(fail(None, my_error(&e)))));
                if undone == Undone::Unsure {
                    return Err(not_undone(link));
                }
            }
        },
        Mode::Keep => {
            answer(Ok(done));
            // Reported as a transaction opened for manual commit.
            s.tx.opening = Some((id, 0));
            if let Some(error) = after(conn, link, env, s, START, false, true, true).await? {
                return Err(Stop::Lost(error));
            }
        }
    }
    Ok(())
}

/// Undo what the steps did with `sql` (a rollback, or going back to the savepoint): whether
/// nothing of it is left. When the server refuses it, it is asked whether a transaction is still
/// open: none means the server rolled all of it back already (a deadlock, a lock wait timeout
/// under `innodb_rollback_on_timeout`: the savepoint went with it), and nothing is kept; one
/// open, or no answer, means it may be. One that ran with warnings (1196: a table that does not
/// take part in transactions, such as MyISAM, kept its changes) may have kept some.
async fn undone(conn: &mut Conn, link: &mut Link, sql: &str) -> Result<Undone, Closed> {
    let closed =
        |c: &Conn| c.last_ok_packet().is_some_and(|p| !p.status_flags().contains(StatusFlags::SERVER_STATUS_IN_TRANS));
    match own(conn, link, sql).await? {
        Ok(()) if conn.get_warnings() > 0 => Ok(Undone::Kept),
        Ok(()) => Ok(Undone::Ran),
        Err(e) if e.is_fatal() => Ok(Undone::Unsure),
        Err(_) => Ok(match link.guard(None, conn.ping()).await? {
            Ok(()) if closed(conn) => Undone::Gone,
            _ => Undone::Unsure,
        }),
    }
}

/// What became of an undo ([`undone`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Undone {
    /// It ran.
    Ran,
    /// It ran with warnings: some of what the steps did may be kept (a table that does not
    /// take part in transactions).
    Kept,
    /// It failed, and no transaction is open: the server rolled it back already.
    Gone,
    /// It failed, and a transaction may still hold what the steps did.
    Unsure,
}

impl Undone {
    /// The Apply's failure as it is answered after this undo: one that may have kept changes
    /// says so ([`DbError::ApplyKept`]), never "nothing was applied".
    fn said(self, failure: ApplyFailure) -> ApplyFailure {
        match self {
            Undone::Kept => ApplyFailure { step: failure.step, why: ApplyError::Db(DbError::ApplyKept) },
            _ => failure,
        }
    }
}

/// What the steps did could not be undone for sure (the server refused the rollback): the
/// connection is cut, so the server rolls the transaction back as it ends, and the session is
/// lost; a later `COMMIT` could otherwise keep changes said not to be applied.
fn not_undone(link: &Link) -> Stop {
    link.cut();
    Stop::Lost(DbError::ApplyNotUndone)
}

/// Answer the failure of a statement of the driver's own around the steps (nothing of them was
/// kept); a connection that failed for good is lost after it.
fn lost_or(e: mysql_async::Error, answer: impl Fn(Result<Vec<AppliedStep>, ApplyFailure>)) -> Result<(), Stop> {
    answer(Err(fail(None, my_error(&e))));
    if e.is_fatal() { Err(Stop::Lost(my_error(&e))) } else { Ok(()) }
}
