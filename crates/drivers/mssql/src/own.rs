//! The app's own reads of a table on a query session: `Count`, `GroupCount`, `Peek`, `Export`,
//! and the planner's `Estimate` (the read planned, never run).
//!
//! Each is one statement the classifier reads as a plain read; a count, a value count and an
//! export but one the user confirmed are on the allowlist of statements the app runs again
//! ([`mssql::repeatable`]). None runs while a transaction is open
//! ([`DbError::TxWouldRollBack`], nothing sent): there an error the server ends the batch for (a
//! conversion error, or any error under `XACT_ABORT ON`) rolls the whole transaction back, which
//! no savepoint stops. Outside one each is a statement of its own, which reads the rows
//! committed as it runs.
//!
//! A count, a value count and a peek wait for a lock another session holds at most
//! [`COUNT_LOCK_WAIT`], a chunk of a keyset export and an export bounded so at most
//! [`LOCK_WAIT_SECS`] (a shorter wait of the session's own stays): `SET LOCK_TIMEOUT` before the
//! statement, and the session's own wait (`@@LOCK_TIMEOUT`, read first) set again after it,
//! whatever it came to. A count's time limit stops it as a cancel does, with TDS's attention
//! signal ([`DbError::TimedOut`]).
//!
//! A value count of a column whose values the session's `TEXTSIZE` may cut is refused
//! ([`DbError::ValuesMayBeCut`]); an export's columns say so, and the app refuses such values.
//!
//! An export sends its rows to the export's channel a batch at a time, waiting for room before
//! it reads on (the server waits meanwhile); when nobody reads the channel any more (the file
//! failed) the statement is stopped there and the answer says it was not read to its end.

use crate::connect::{db_error, not_waited};
use crate::origins;
use crate::query::{Item, Read, item};
use crate::session::{Io, Next, Served, Watched, ends_session};
use datarig_core::driver::{
    COUNT_LOCK_WAIT, Cell, DbError, DbEvent, ESTIMATE_LIMIT, EXPORT_BATCH_BYTES, ExportBatch, ExportGuard, ExportRead,
    ExportSink, GroupCounts, PeekedRows,
};
use datarig_core::edit::Place;
use datarig_core::export::keyset::LOCK_WAIT_SECS;
use datarig_core::sql::risk::{Class, mssql};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Why an own read has no answer of rows.
struct Own {
    error: DbError,
    /// It was cancelled.
    cancelled: bool,
    /// The session is lost, for this reason, once the read is answered.
    lost: Option<DbError>,
}

impl Own {
    /// Refused or failed, the session as it was.
    fn refused(error: DbError) -> Self {
        Self { error, cancelled: false, lost: None }
    }

    /// A failure of the connection's request `e`: the session is lost when the server closes it.
    fn failed(e: &tiberius::error::Error) -> Self {
        let error = db_error(e);
        let lost = ends_session(e).then(|| error.clone());
        Self { error, cancelled: false, lost }
    }
}

/// What stopped a statement before the end of its response.
enum Stop {
    Cancel,
    /// Its time limit passed.
    Late(Duration),
    Failed(tiberius::error::Error),
}

/// `DbCommand::Count`: the rows `sql` (the app's `SELECT COUNT_BIG(*) FROM (…)`) counts.
pub(crate) async fn count(s: &mut Served, id: u64, sql: &str, limit: Option<Duration>) -> Next {
    let counted = match checked(s, sql, true) {
        Err(e) => Err(Own::refused(e)),
        Ok(()) => rows(s, id, sql, COUNT_LOCK_WAIT, limit).await.and_then(|(rows, _)| {
            let n = rows.first().and_then(|r| r.first()).and_then(|c| c.as_deref());
            n.and_then(|n| n.parse::<u64>().ok()).ok_or_else(|| Own::refused(DbError::NoResult))
        }),
    };
    answer(s, id, counted, |result, _| DbEvent::Counted { id, result, snapshot: false })
}

/// `DbCommand::GroupCount`: the values and their rows `sql` (the app's group count) reads.
/// Values the session's `TEXTSIZE` may have cut are not counted ([`DbError::ValuesMayBeCut`]):
/// they would be listed, and ticked, as whole.
pub(crate) async fn group_count(s: &mut Served, id: u64, sql: &str, limit: Option<Duration>) -> Next {
    let counted = match checked(s, sql, true) {
        Err(e) => Err(Own::refused(e)),
        Ok(()) => rows(s, id, sql, COUNT_LOCK_WAIT, limit).await.and_then(|(rows, cut)| match cut {
            true => Err(Own::refused(DbError::ValuesMayBeCut)),
            false => GroupCounts::from_rows(rows).map_err(Own::refused),
        }),
    };
    answer(s, id, counted, |result, _| DbEvent::GroupCounted { id, result, snapshot: false })
}

/// `DbCommand::Peek`: at most `max_rows` rows of `sql` (a plain read on the allowlist) and
/// whether another followed, the session's lock wait at most [`COUNT_LOCK_WAIT`] for it, its columns with the table's they
/// are ([`origins`]), as a run's: an export as SQL is written of them. The
/// response is stopped with the attention signal once the row past them came: it is read no
/// further.
pub(crate) async fn peek(s: &mut Served, id: u64, sql: &str, max_rows: usize) -> Next {
    let read = match checked(s, sql, true) {
        Err(e) => Err(Own::refused(e)),
        Ok(()) => match waits(s, COUNT_LOCK_WAIT).await {
            Err(own) => Err(own),
            Ok(prev) => {
                let read = match read_described(s, sql, max_rows).await {
                    Ok((peeked, true)) => Ok(peeked),
                    // More followed: the rest of the response is stopped.
                    Ok((peeked, false)) => match s.halt(id).await {
                        Ok(()) => Ok(peeked),
                        Err(reason) => Err(Own { error: DbError::Closed, cancelled: false, lost: Some(reason) }),
                    },
                    Err(stop) => Err(stopped(s, id, stop).await),
                };
                restored(s, prev, read).await
            }
        },
    };
    answer(s, id, read, |result, _| DbEvent::Peeked { id, result })
}

/// `DbCommand::LoadPlace`: where the session stands, asked with the first of `asks` that the server does not refuse,
/// while no transaction is open.
pub(crate) async fn place(s: &mut Served, id: u64, asks: &[Arc<str>]) -> Next {
    if s.tx_open() {
        return answer(s, id, Err(Own::refused(DbError::TxWouldRollBack)), |result, _| DbEvent::Placed { id, result });
    }
    let mut place = Err(Own::refused(DbError::NotSupported));
    for ask in asks {
        place = rows(s, id, ask, COUNT_LOCK_WAIT, None).await.map(|(rows, _)| Place::new(ask.clone(), facts(rows)));
        if !matches!(&place, Err(Own { cancelled: false, lost: None, .. })) {
            break;
        }
    }
    answer(s, id, place, |result, _| DbEvent::Placed { id, result })
}

/// The name and the value in each of `rows`.
pub(crate) fn facts(rows: Vec<Vec<Cell>>) -> BTreeMap<String, Option<String>> {
    let fact = |row: Vec<Cell>| match <[Cell; 2]>::try_from(row) {
        Ok([Some(name), value]) => Some((name, value)),
        _ => None,
    };
    rows.into_iter().filter_map(fact).collect()
}

/// `DbCommand::Estimate`: the rows the planner expects `sql` (the app's read of a table) to
/// return, from its plan: `SET SHOWPLAN_XML ON`, `sql` planned and never run, then `OFF`
/// whatever the plan came to (a session left planning would run nothing more, so one where the
/// `OFF` fails is lost). Waits at most [`COUNT_LOCK_WAIT`] for a lock and [`ESTIMATE_LIMIT`] in
/// all; only while no transaction is open, else nothing is sent ([`DbError::NotSupported`]).
pub(crate) async fn estimate(s: &mut Served, id: u64, sql: &str) -> Next {
    let estimated = match checked(s, sql, true) {
        Err(DbError::TxWouldRollBack) => Err(Own::refused(DbError::NotSupported)),
        Err(e) => Err(Own::refused(e)),
        Ok(()) => planned(s, id, sql).await.and_then(|text| {
            let format = crate::engine::capabilities().explain;
            format.and_then(|f| f.estimated_rows(&text)).ok_or_else(|| Own::refused(DbError::NoResult))
        }),
    };
    answer(s, id, estimated, |result, _| DbEvent::Estimated { id, result })
}

/// The showplan of `sql` (see [`estimate`]), the session's lock wait at most
/// [`COUNT_LOCK_WAIT`] for it, set again after it.
async fn planned(s: &mut Served, id: u64, sql: &str) -> Result<String, Own> {
    let prev = waits(s, COUNT_LOCK_WAIT).await?;
    let read = showplan(s, id, sql).await;
    restored(s, prev, read).await
}

/// `sql`'s showplan: the option on, `sql` planned (stopped after [`ESTIMATE_LIMIT`]), the option
/// off.
async fn showplan(s: &mut Served, id: u64, sql: &str) -> Result<String, Own> {
    batch(s, "SET SHOWPLAN_XML ON").await?;
    // Stopped with the attention signal alone: nothing is asked of a session still planning.
    let read = match tokio::time::timeout(ESTIMATE_LIMIT, read_all(s, sql)).await {
        Ok(Ok((rows, _))) => Ok(rows),
        Ok(Err(stop)) => Err(stopped_only(s, stop).await),
        Err(_) => Err(stopped_only(s, Stop::Late(ESTIMATE_LIMIT)).await),
    };
    if let Err(own @ Own { lost: Some(_), .. }) = read {
        return Err(own);
    }
    // Off whatever the plan came to; a session where that fails is lost.
    if let Err(off) = batch(s, "SET SHOWPLAN_XML OFF").await {
        let (error, cancelled) = match read {
            Ok(_) => (off.error.clone(), false),
            Err(first) => (first.error, first.cancelled),
        };
        return Err(Own { error, cancelled, lost: Some(off.error) });
    }
    // A stopped plan: now whether a transaction is open.
    if let Err(first) = &read
        && let Err(reason) = s.settle(id).await
    {
        return Err(Own { error: first.error.clone(), cancelled: first.cancelled, lost: Some(reason) });
    }
    let rows = read?;
    rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()).ok_or_else(|| Own::refused(DbError::NoResult))
}

/// `DbCommand::Export`: every row of `sql` into `sink`, `batch` rows (and about
/// [`EXPORT_BATCH_BYTES`]) at a time. A chunk of a keyset export, and a read that must not queue
/// behind a lock ([`ExportGuard::bounded`]), gives up behind a lock after [`LOCK_WAIT_SECS`]; any
/// other waits as the session does.
pub(crate) async fn export(
    s: &mut Served,
    id: u64,
    sql: &str,
    guard: ExportGuard,
    sink: ExportSink,
    batch: usize,
) -> Next {
    let read = match checked(s, sql, guard.repeatable()) {
        Err(e) => Err(Own::refused(e)),
        Ok(()) if guard.bounded() => {
            let wait = Duration::from_secs(u64::from(LOCK_WAIT_SECS));
            match waits(s, wait).await {
                Err(own) => Err(own),
                Ok(prev) => {
                    let read = streamed(s, id, sql, &sink, batch).await;
                    restored(s, prev, read).await
                }
            }
        }
        // The session's own lock wait applies, which may be none: a lock stop is not said to
        // have waited.
        Ok(()) => streamed(s, id, sql, &sink, batch).await.map_err(|own| Own { error: not_waited(own.error), ..own }),
    };
    // The answer comes once nothing is sent to the sink any more.
    drop(sink);
    answer(s, id, read, |result, cancelled| DbEvent::Exported { id, result, cancelled })
}

/// Whether `sql` may run as an own read now: no transaction open, a plain read as the classifier
/// judges it, and (`repeat`) on the allowlist of statements the app runs again.
fn checked(s: &Served, sql: &str, repeat: bool) -> Result<(), DbError> {
    if s.tx_open() {
        return Err(DbError::TxWouldRollBack);
    }
    let r = mssql::classify(sql);
    if r.class != Class::Read || r.writes || r.danger.is_some() {
        return Err(DbError::NotSupported);
    }
    if repeat {
        mssql::repeatable(sql).map_err(DbError::NotRepeatable)?;
    }
    Ok(())
}

/// Sends the answer `event` makes of `result` (and whether it was a cancel); then, when the
/// session is lost, says so and ends it.
fn answer<T>(
    s: &mut Served,
    id: u64,
    result: Result<T, Own>,
    event: impl FnOnce(Result<T, DbError>, bool) -> DbEvent,
) -> Next {
    match result {
        Ok(v) => {
            s.io.send(event(Ok(v), false));
            s.tx_after(id);
            Next::Wait
        }
        Err(Own { error, cancelled, lost: None }) => {
            s.io.send(event(Err(error), cancelled));
            Next::Wait
        }
        Err(Own { error, cancelled, lost: Some(reason) }) => {
            s.io.send(event(Err(error), cancelled));
            s.io.send(DbEvent::Lost { error: reason });
            Next::End
        }
    }
}

/// The rows of `sql`'s first result set (the rest read and dropped), the session's lock wait at
/// most `wait` for it, stopped after `limit`; and whether a column of it may have values cut
/// ([`datarig_core::driver::ColumnMeta::may_be_cut`]).
async fn rows(
    s: &mut Served,
    id: u64,
    sql: &str,
    wait: Duration,
    limit: Option<Duration>,
) -> Result<(Vec<Vec<Cell>>, bool), Own> {
    let prev = waits(s, wait).await?;
    let read = match limit {
        None => read_all(s, sql).await,
        Some(l) => tokio::time::timeout(l, read_all(s, sql)).await.unwrap_or(Err(Stop::Late(l))),
    };
    let read = match read {
        Ok(rows) => Ok(rows),
        Err(stop) => Err(stopped(s, id, stop).await),
    };
    restored(s, prev, read).await
}

/// Every row of the first result set of `sql`'s response, read to its end, and whether a column
/// of that set may have values cut.
async fn read_all(s: &mut Served, sql: &str) -> Result<(Vec<Vec<Cell>>, bool), Stop> {
    let mut stream = match s.io.watched(s.conn.simple_query_unlimited(sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Stop::Failed(e)),
        Watched::Stopped => return Err(Stop::Cancel),
    };
    let (mut rows, mut sets, mut cut) = (Vec::new(), 0, false);
    loop {
        match item(&s.io, &mut stream).await {
            Read::Got(Item::Set(columns)) => {
                sets += 1;
                if sets == 1 {
                    cut = columns.iter().any(|c| c.may_be_cut);
                }
            }
            Read::Got(Item::Row(row)) if sets == 1 => rows.push(row),
            Read::Got(Item::Row(_)) => {}
            Read::Got(Item::End) => return Ok((rows, cut)),
            Read::Stopped => return Err(Stop::Cancel),
            Read::Failed(e) => return Err(Stop::Failed(e)),
        }
    }
}

/// [`read_capped`], with the columns' origins where `sql` reads one table.
async fn read_described(s: &mut Served, sql: &str, max: usize) -> Result<(PeekedRows, bool), Stop> {
    let described = match origins::wanted(sql) {
        false => None,
        true => match origins::described(&mut s.conn, &s.io, sql).await {
            Read::Got(described) => described,
            Read::Stopped => return Err(Stop::Cancel),
            Read::Failed(e) => return Err(Stop::Failed(e)),
        },
    };
    let mut read = read_capped(s, sql, max).await?;
    if let Some(described) = described {
        described.attach(&mut read.0.columns);
    }
    Ok(read)
}

/// At most `max` rows of the first result set of `sql`'s response, and whether the response
/// was read to its end (`false`: a row past them came, and the response is where it stopped).
async fn read_capped(s: &mut Served, sql: &str, max: usize) -> Result<(PeekedRows, bool), Stop> {
    let mut stream = match s.io.watched(s.conn.simple_query_unlimited(sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Stop::Failed(e)),
        Watched::Stopped => return Err(Stop::Cancel),
    };
    let (mut columns, mut rows, mut sets) = (Vec::new(), Vec::new(), 0);
    loop {
        match item(&s.io, &mut stream).await {
            Read::Got(Item::Set(set)) => {
                sets += 1;
                if sets == 1 {
                    columns = set;
                }
            }
            Read::Got(Item::Row(_)) if sets == 1 && rows.len() == max => {
                return Ok((PeekedRows { columns, rows, more: true, classes: None }, false));
            }
            Read::Got(Item::Row(row)) if sets == 1 => rows.push(row),
            Read::Got(Item::Row(_)) => {}
            Read::Got(Item::End) => return Ok((PeekedRows { columns, rows, more: false, classes: None }, true)),
            Read::Stopped => return Err(Stop::Cancel),
            Read::Failed(e) => return Err(Stop::Failed(e)),
        }
    }
}

/// Every row of `sql` into `sink` (see [`export`]); its response stopped when the sink closed.
async fn streamed(s: &mut Served, id: u64, sql: &str, sink: &ExportSink, batch: usize) -> Result<ExportRead, Own> {
    match sent(s, sql, sink, batch).await {
        Ok((read, true)) => Ok(read),
        // The file failed: the rest of the response is stopped.
        Ok((read, false)) => match s.halt(id).await {
            Ok(()) => Ok(read),
            Err(reason) => Err(Own { error: DbError::Closed, cancelled: false, lost: Some(reason) }),
        },
        Err(Err(own)) => Err(own),
        Err(Ok(stop)) => Err(stopped(s, id, stop).await),
    }
}

/// The rows of `sql` sent to `sink`: what was read, and whether the response was read to its
/// end (`false`: the sink closed first, and the response is where it stopped). A statement with
/// no result set is refused.
async fn sent(
    s: &mut Served,
    sql: &str,
    sink: &ExportSink,
    batch: usize,
) -> Result<(ExportRead, bool), Result<Stop, Own>> {
    let mut stream = match s.io.watched(s.conn.simple_query_unlimited(sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Ok(Stop::Failed(e))),
        Watched::Stopped => return Err(Ok(Stop::Cancel)),
    };
    let batch = batch.max(1);
    let mut read = ExportRead { rows: 0, last: None, complete: true };
    let (mut out, mut bytes, mut sets): (Vec<Vec<Cell>>, usize, u32) = (Vec::new(), 0, 0);
    loop {
        let next = item(&s.io, &mut stream).await;
        let ended = matches!(next, Read::Got(Item::End));
        match next {
            Read::Got(Item::Set(columns)) => {
                sets += 1;
                if sets == 1 && !send(&s.io, sink, ExportBatch::Columns(columns)).await.map_err(Ok)? {
                    read.complete = false;
                    return Ok((read, false));
                }
            }
            Read::Got(Item::Row(row)) if sets == 1 => {
                bytes += row.iter().flatten().map(String::len).sum::<usize>();
                out.push(row);
            }
            Read::Got(Item::Row(_) | Item::End) => {}
            Read::Stopped => return Err(Ok(Stop::Cancel)),
            Read::Failed(e) => return Err(Ok(Stop::Failed(e))),
        }
        if !out.is_empty() && (ended || out.len() >= batch || bytes >= EXPORT_BATCH_BYTES) {
            let rows = std::mem::take(&mut out);
            bytes = 0;
            read.rows += rows.len() as u64;
            read.last = rows.last().cloned();
            if !send(&s.io, sink, ExportBatch::Rows(rows)).await.map_err(Ok)? {
                read.complete = false;
                return Ok((read, ended));
            }
        }
        if ended {
            if sets == 0 {
                return Err(Err(Own::refused(DbError::NotSupported)));
            }
            return Ok((read, true));
        }
    }
}

/// Sends `batch` to `sink` once it has room: `false` when nobody reads it any more.
async fn send(io: &Io, sink: &ExportSink, batch: ExportBatch) -> Result<bool, Stop> {
    match io.watched(sink.send(batch)).await {
        Watched::Done(sent) => Ok(sent.is_ok()),
        Watched::Stopped => Err(Stop::Cancel),
    }
}

/// Why a statement stopped, its response stopped too where it is not at its end: the attention
/// signal after a cancel, a time limit or a failure that is not the server's (which comes once
/// the response was read to its end).
async fn stopped(s: &mut Served, id: u64, stop: Stop) -> Own {
    // The server's error ended the response: nothing was stopped.
    let ended = matches!(&stop, Stop::Failed(e) if ends_session(e) || matches!(e, tiberius::error::Error::Server(_)));
    let own = stopped_only(s, stop).await;
    if ended || own.lost.is_some() {
        return own;
    }
    match s.settle(id).await {
        Ok(()) => own,
        Err(reason) => Own { lost: Some(reason), ..own },
    }
}

/// [`stopped`] without asking whether a transaction is open after it: the attention signal
/// alone, for a session that may still be planning ([`Served::attend`]).
async fn stopped_only(s: &mut Served, stop: Stop) -> Own {
    let (error, cancelled) = match stop {
        Stop::Cancel => (DbError::Cancelled, true),
        Stop::Late(limit) => (DbError::TimedOut(limit), false),
        Stop::Failed(e) if ends_session(&e) || matches!(e, tiberius::error::Error::Server(_)) => {
            return Own::failed(&e);
        }
        Stop::Failed(e) => (db_error(&e), false),
    };
    match s.attend().await {
        Ok(()) => Own { error, cancelled, lost: None },
        Err(reason) => Own { error, cancelled, lost: Some(reason) },
    }
}

/// Sets the session's lock wait to at most `wait` for an own read: the wait it had
/// (`@@LOCK_TIMEOUT` in milliseconds, -1 for none), set again after it ([`restored`]).
async fn waits(s: &mut Served, wait: Duration) -> Result<i32, Own> {
    let row = s.conn.simple_query("SELECT @@LOCK_TIMEOUT").await.map_err(|e| Own::failed(&e))?;
    let prev = row.into_row().await.map_err(|e| Own::failed(&e))?.and_then(|r| r.get::<i32, _>(0)).unwrap_or(-1);
    let ms = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    let ms = if prev >= 0 { prev.min(ms) } else { ms };
    batch(s, &format!("SET LOCK_TIMEOUT {ms}")).await?;
    Ok(prev)
}

/// The session's lock wait set again to `prev` after an own read that came to `read`. A lost
/// session is left as it is. With `prev` 0 the read did not wait: a lock stop found the lock
/// held ([`DbError::LockBusy`]).
async fn restored<T>(s: &mut Served, prev: i32, read: Result<T, Own>) -> Result<T, Own> {
    let read = read.map_err(|own| if prev == 0 { Own { error: not_waited(own.error), ..own } } else { own });
    if matches!(read, Err(Own { lost: Some(_), .. })) {
        return read;
    }
    match (batch(s, &format!("SET LOCK_TIMEOUT {prev}")).await, read) {
        (Ok(()), read) => read,
        (Err(own), Ok(_)) => Err(own),
        (Err(own), Err(mut first)) => {
            first.lost = own.lost;
            Err(first)
        }
    }
}

/// Runs `sql`, a statement of the driver's own that returns no rows.
async fn batch(s: &mut Served, sql: &str) -> Result<(), Own> {
    let stream = s.conn.simple_query(sql).await.map_err(|e| Own::failed(&e))?;
    stream.into_results().await.map(drop).map_err(|e| Own::failed(&e))
}
