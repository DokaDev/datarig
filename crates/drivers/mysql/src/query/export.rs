//! `DbCommand::Export`: every row of one statement into the export's bounded channel, read off
//! the result as the channel takes them (a slow file holds the statement back instead of rows
//! piling up in memory). The statement runs without the session's paging limit
//! (`sql_select_limit` is the user's own, if any): an export is never cut at a page.
//!
//! It reads only (a statement that writes or locks rows is refused unsent): outside the user's
//! transaction in a `START TRANSACTION READ ONLY` of its own at `REPEATABLE READ` whatever the
//! session's level (a stored function that writes fails, and every row comes from one snapshot
//! read without row locks), inside it in the user's transaction and its
//! snapshot (a failed read does not end a MySQL transaction). Inside a transaction whose level
//! is `SERIALIZABLE` or not known it is refused unsent: InnoDB would read every row with a shared
//! lock, held until the user ends the transaction. A cancel is the session's `KILL QUERY`;
//! when nobody reads the channel any more (the file failed) the result is stopped the same way
//! and the answer says it was not read to its end.
//!
//! While the file is slow the server waits to send the rest, at most its `net_write_timeout`
//! (60 s by default): past that it drops the connection, the export fails and the session is
//! lost, as a connection that broke.

use super::{
    Closed, Env, Link, State, Stop, after, asked_server, begin_own, cells, failure, hold_mode, idle, keeps_next,
    limit_applies, no_locking_read, open_before, rest, runs_server_code, stop_result,
};
use crate::session::my_error;
use crate::values::column_meta;
use datarig_core::driver::{
    Cell, ColumnMeta, DbError, EXPORT_BATCH_BYTES, ExportBatch, ExportGuard, ExportRead, ExportSink,
};
use datarig_core::sql::risk::Class;
use datarig_core::sql::risk::mysql as risk;
use mysql_async::prelude::Queryable;
use mysql_async::{Column, Conn, QueryResult, TextProtocol};
use std::sync::atomic::Ordering;

/// An export's answer: what it read, or why not and whether that was a cancel.
pub(super) type Answer = (Result<ExportRead, DbError>, bool);

/// Run export `sql` into `sink`, `batch` rows at a time ([`DbCommand::Export`]).
///
/// [`DbCommand::Export`]: datarig_core::driver::DbCommand::Export
#[allow(clippy::too_many_arguments)]
pub(super) async fn export(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State,
    sql: &str,
    guard: ExportGuard,
    sink: ExportSink,
    batch: usize,
) -> Result<Answer, Stop> {
    env.killer.clear();
    let r = risk::classify(sql, s.judge());
    if env.read_only && (r.read_write || r.read_only_in(&env.read_only_cx).is_err()) {
        return Ok((Err(DbError::ReadWriteRefused), false));
    }
    if r.class != Class::Read || r.writes {
        return Ok((Err(DbError::NotSupported), false));
    }
    // What is sent: a keyset chunk, or a read that must not queue behind a lock, with its lock
    // wait bound, added once it was read as a read, in the form of the engine the version line
    // names: behind a greeting of the other engine MariaDB reads MySQL's hint as a comment (no
    // bound at all), and MySQL refuses MariaDB's `SET STATEMENT`.
    let text = if guard.bounded() {
        match env.names.family().keyset_text(sql) {
            Some(text) => text,
            None => return Ok((Err(DbError::NotSupported), false)),
        }
    } else {
        sql.to_string()
    };
    // A transaction open before the app's own reads (the user's, or one the server cannot rule
    // out) is read in, never ended.
    let was_open = open_before(conn, link, s).await?;
    if let Err(why) = keeps_next(s, was_open) {
        return Ok((Err(why), false));
    }
    // Inside the user's transaction at `SERIALIZABLE` (or a level not known) InnoDB would read
    // every row with a shared lock, held until the user ends it: refused unsent.
    if let Err(why) = no_locking_read(s, was_open) {
        return Ok((Err(why), false));
    }
    if guard.repeatable() {
        if let Err(why) = risk::repeatable(sql, s.judge()) {
            return Ok((Err(DbError::NotRepeatable(why)), false));
        }
        if let Err(why) = asked_server(conn, link, env, s, sql).await? {
            let cancelled = why == DbError::Cancelled;
            return Ok((Err(why), cancelled));
        }
    }
    // No limit of the app's: the user's own, if they set one.
    let wanted = s.limit.user;
    if limit_applies(sql, s.dialect) && wanted != s.limit.current {
        let set = format!("SET SESSION sql_select_limit = {}", wanted.map_or("DEFAULT".to_string(), |n| n.to_string()));
        if let Err(e) = link.guard(None, conn.query_drop(set)).await? {
            return Ok((Err(my_error(&e)), false));
        }
        s.tracked.update(conn);
        s.tracked.select_limit = None;
        s.limit.current = wanted;
    }
    s.routine = runs_server_code(sql, s.dialect, r.runs_code);
    // Outside the user's transaction it reads in a read-only one of its own: nothing it calls
    // writes, and every row comes from one snapshot, read without locking rows.
    let own = !was_open;
    if own && let Err((e, _)) = begin_own(conn, link, env, s.tx.autocommit).await? {
        return Ok((Err(my_error(&e)), false));
    }
    env.busy.store(true, Ordering::SeqCst);
    // Cancelled while the export was set up (a cancel then only marks the run): not sent.
    if env.asked.asked() {
        idle(env, link).await;
        let _ = end_own(conn, link, own, false).await?;
        return Ok((Err(DbError::Cancelled), true));
    }
    s.unheld = env.read_only;
    let sent = link.guard(Some(env.killer), conn.query_iter(text.as_str())).await?;
    let mut qr = match sent {
        Ok(qr) => qr,
        Err(e) => {
            idle(env, link).await;
            return failed(conn, link, env, s, &e, was_open, own).await;
        }
    };
    let Some(columns) = qr.columns().filter(|c| !c.is_empty()) else {
        // No rows to read: what it did is read to its end (nothing for a read).
        let done = link.guard(Some(env.killer), rest(&mut qr, None)).await?;
        drop(qr);
        idle(env, link).await;
        if let Err(e) = done {
            return failed(conn, link, env, s, &e, was_open, own).await;
        }
        // The session holds its mode before its own transaction ends (else in [`after`]).
        if let Some(error) = hold_mode(conn, link, env, s).await? {
            return Err(Stop::Lost(error));
        }
        if let Err(e) = end_own(conn, link, own, true).await? {
            return failed(conn, link, env, s, &e, was_open, own).await;
        }
        if let Some(error) = after(conn, link, env, s, sql, r.implicit_commit, was_open, true).await? {
            return Err(Stop::Lost(error));
        }
        return Ok((Err(DbError::NotSupported), false));
    };
    let metas: Vec<ColumnMeta> = columns.iter().map(column_meta).collect();
    let mut read_rows = ExportRead { rows: 0, last: None, complete: true };
    let mut stopped = link.guard(None, sink.send(ExportBatch::Columns(metas))).await?.is_err();
    let mut cancelled = false;
    let batch = batch.max(1);
    while !stopped {
        if env.asked.asked() {
            cancelled = true;
            stopped = true;
            break;
        }
        match link.guard(Some(env.killer), read_batch(&mut qr, &columns, batch)).await? {
            Ok((rows, ended)) => {
                if !rows.is_empty() {
                    read_rows.rows += rows.len() as u64;
                    read_rows.last = rows.last().cloned();
                    if link.guard(None, sink.send(ExportBatch::Rows(rows))).await?.is_err() {
                        stopped = true;
                        break;
                    }
                }
                if ended {
                    break;
                }
            }
            Err(e) => {
                drop(qr);
                idle(env, link).await;
                return failed(conn, link, env, s, &e, was_open, own).await;
            }
        }
    }
    drop(sink);
    if stopped {
        // Not read to its end: stopped on the server, the rest read and dropped.
        stop_result(&mut qr, link, env).await?;
        drop(qr);
        idle(env, link).await;
        if let Some(error) = hold_mode(conn, link, env, s).await? {
            return Err(Stop::Lost(error));
        }
        if !link.tainted() {
            let _ = end_own(conn, link, own, false).await?;
        }
        if let Some(error) = after(conn, link, env, s, sql, false, true, false).await? {
            return Err(Stop::Lost(error));
        }
        if cancelled {
            return Ok((Err(DbError::Cancelled), true));
        }
        read_rows.complete = false;
        return Ok((Ok(read_rows), false));
    }
    // A procedure's further result sets (none for a read).
    let done = link.guard(Some(env.killer), rest(&mut qr, None)).await?;
    drop(qr);
    idle(env, link).await;
    if let Err(e) = done {
        return failed(conn, link, env, s, &e, was_open, own).await;
    }
    if let Some(error) = hold_mode(conn, link, env, s).await? {
        return Err(Stop::Lost(error));
    }
    if let Err(e) = end_own(conn, link, own, true).await? {
        return failed(conn, link, env, s, &e, was_open, own).await;
    }
    if let Some(error) = after(conn, link, env, s, sql, r.implicit_commit, was_open, true).await? {
        return Err(Stop::Lost(error));
    }
    Ok((Ok(read_rows), false))
}

/// End the export's own transaction (`own`): `COMMIT`, or `ROLLBACK` (nothing to keep), never
/// chained into another (whatever the session's `completion_type`), which would stay open.
async fn end_own(
    conn: &mut Conn,
    link: &mut Link,
    own: bool,
    commit: bool,
) -> Result<Result<(), mysql_async::Error>, Closed> {
    if !own {
        return Ok(Ok(()));
    }
    link.guard(None, conn.query_drop(if commit { super::COMMIT } else { super::ROLLBACK })).await
}

/// Up to `max` rows of the current result set, and fewer when they reach about
/// [`EXPORT_BATCH_BYTES`]; whether the set ended.
async fn read_batch(
    qr: &mut QueryResult<'_, 'static, TextProtocol>,
    columns: &[Column],
    max: usize,
) -> Result<(Vec<Vec<Cell>>, bool), mysql_async::Error> {
    let (mut rows, mut bytes) = (Vec::new(), 0usize);
    while rows.len() < max && bytes < EXPORT_BATCH_BYTES {
        match qr.next().await? {
            Some(row) => {
                let r = cells(columns, &row);
                bytes += r.iter().map(|c| c.as_ref().map_or(1, |v| v.len() + 1)).sum::<usize>();
                rows.push(r);
            }
            None => return Ok((rows, true)),
        }
    }
    Ok((rows, false))
}

/// The statement failed (`e`): its answer, after the session asked the server what it left. A
/// broken connection ends the session.
async fn failed(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State,
    e: &mysql_async::Error,
    was_open: bool,
    own: bool,
) -> Result<Answer, Stop> {
    if e.is_fatal() {
        return Err(Stop::Lost(my_error(e)));
    }
    if let Some(error) = hold_mode(conn, link, env, s).await? {
        return Err(Stop::Lost(error));
    }
    // Its own transaction ends with it.
    if !link.tainted() {
        let _ = end_own(conn, link, own, false).await?;
    }
    let (error, cancelled) = failure(e);
    if let Some(lost) = after(conn, link, env, s, "", false, was_open || cancelled, false).await? {
        return Err(Stop::Lost(lost));
    }
    Ok((Err(error), cancelled))
}
