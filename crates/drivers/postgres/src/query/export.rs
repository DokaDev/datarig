//! `DbCommand::Export`: every row of one statement into the export's bounded channel, a
//! portal page at a time, the next page asked for only once the channel took the one before
//! (so a slow file holds the statement back instead of rows piling up in memory).
//!
//! Outside the user's block the statement runs in a read-only transaction of its own at `READ
//! COMMITTED` ([`BEGIN_OWN_READ`], whatever the session's default: no predicate lock under a
//! `SERIALIZABLE` one), with the session's search path when it is set per transaction and, for
//! a keyset chunk or a read that must not queue behind a lock ([`ExportGuard::bounded`]), a
//! `lock_timeout` of at most 5 s (a shorter one of the session's stays), committed after the
//! last page: one statement, one snapshot (its portal's), nothing written whatever it calls. Inside the user's block it runs under the
//! driver's savepoint ([`Env::savepoint`]), released after it and rolled back to when it fails
//! or is cancelled, so the block is never aborted by it; an aborted block refuses it unasked.
//! Outside it the allowlist's question goes first in a transaction of its own as well
//! ([`own_check`]), and a transaction left open by a failure is ended for sure ([`end_own`]).
//! While whether a block is open is not known (a probe failed) it is refused.

use super::{
    BEGIN_OWN_READ, Closed, Env, Link, State, before_release, check_text, checked, columns_of, copies_with_client,
    count_error, count_undo, decode, end_own, finish, formats_of, held_set, held_start, own_check, probe, undone,
};
use crate::connect::{db_error, is_cancel};
use datarig_core::driver::{Cell, DbError, EXPORT_BATCH_BYTES, ExportBatch, ExportGuard, ExportRead, ExportSink};
use datarig_core::export::keyset::LOCK_WAIT_SECS;
use datarig_core::sql::risk;
use tokio_postgres::{Client, FirstPage, Statement, Transaction};

/// The bytes of a row's values.
fn row_bytes(r: &[Cell]) -> usize {
    r.iter().map(|c| c.as_ref().map_or(1, |v| v.len() + 1)).sum()
}

/// An export's answer: what it read, or why not and whether that was a cancel.
pub(super) type Answer = (Result<ExportRead, DbError>, bool);

/// Run export `sql` into `sink`, `batch` rows a page ([`DbCommand::Export`]).
///
/// [`DbCommand::Export`]: datarig_core::driver::DbCommand::Export
#[allow(clippy::too_many_arguments)]
pub(super) async fn export(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State<'_>,
    sql: &str,
    guard: ExportGuard,
    sink: ExportSink,
    batch: usize,
) -> Result<Answer, Closed> {
    // Whether a block is open must be known: outside it the export opens a transaction of its
    // own, whose `COMMIT` would end a block of the user's.
    if s.tx.unsure {
        probe(client, link, env, s.tx).await?;
        if s.tx.unsure {
            return Ok((Err(DbError::NotRepeatable(risk::repeat::NotRepeatable::TxUnknown)), false));
        }
    }
    if s.tx.block && s.tx.aborted {
        return Ok((Err(DbError::NotSupported), false));
    }
    if copies_with_client(sql) {
        return Ok((Err(DbError::CopyStdio), false));
    }
    let r = risk::classify(sql);
    if env.read_only && r.read_write {
        return Ok((Err(DbError::ReadWriteRefused), false));
    }
    // An export reads: nothing that writes or locks rows runs for one.
    if r.class != risk::Class::Read || r.writes {
        return Ok((Err(DbError::NotSupported), false));
    }
    let check = if guard.repeatable() {
        match check_text(sql) {
            Ok(check) => Some(check),
            Err(why) => return Ok((Err(why), false)),
        }
    } else {
        None
    };
    let max = i32::try_from(batch.max(1)).unwrap_or(i32::MAX);
    let sp = env.savepoint;
    if s.tx.block {
        // A cancel that landed before the savepoint exists, or on its undo, would abort the
        // block: the user's cancels wait meanwhile.
        let Some(mut held) = held_start(env, true).await else {
            return Ok((Err(DbError::Cancelled), true));
        };
        // The savepoint (made read-only before it when that is due), and the allowlist's
        // question, in one request.
        let first = s.tx.take_first_text(env);
        let asked = match &check {
            Some(c) => format!("{first}SAVEPOINT {sp}; {c}"),
            None => format!("{first}SAVEPOINT {sp}"),
        };
        let (_, answer) = checked(link, env, client.simple_query(&asked)).await?;
        let stmt = match held_set(&mut held, env, answer) {
            Ok(()) => prepared(client, link, env, s, sql, &[]).await?,
            Err(why) => Err(why),
        };
        let stmt = match stmt {
            Ok(stmt) => stmt,
            Err(why) => {
                held.hold().await;
                // An aborted block refuses this too, and stays as it was.
                let c = &*client;
                let _ = undone(link, env, &count_undo(env), |q| async move { c.batch_execute(&q).await }).await?;
                probe(client, link, env, s.tx).await?;
                let cancelled = why == DbError::Cancelled;
                return Ok((Err(why), cancelled));
            }
        };
        let txn = client.transaction_in_block();
        let out = stream(&txn, link, env, &stmt, &sink, max).await?;
        drop(sink);
        // Read: the release and the undo after it keep the block as it was. A cancel asked
        // before the release is honoured, one held back meanwhile too: the read is undone instead.
        // Once released, what it did stands.
        held.hold().await;
        let out = match out {
            Ok(_) if env.cancel.asked() => Err((DbError::Cancelled, true)),
            out => out,
        };
        let t = &txn;
        let undo = |q: String| async move { t.batch_execute(&q).await };
        if out.is_ok() {
            before_release(env).await;
        }
        let answer = match out {
            Ok(read) => match link.guard(None, txn.batch_execute(&format!("RELEASE SAVEPOINT {sp}"))).await? {
                Ok(()) => (Ok(read), false),
                Err(e) => {
                    // Not released (a cancel that came late): back to before it, so the block
                    // is not left aborted.
                    let _ = undone(link, env, &count_undo(env), undo).await?;
                    (Err(count_error(&e)), is_cancel(&e))
                }
            },
            Err((error, cancelled)) => {
                let _ = undone(link, env, &count_undo(env), undo).await?;
                (Err(error), cancelled)
            }
        };
        drop(txn);
        probe(client, link, env, s.tx).await?;
        // A cancel held back while the savepoint was released or the block probed came too late:
        // what the statement did stands (a function it calls may write), so the answer is its
        // own; that cancel was never sent.
        return Ok(answer);
    }
    if let Some(c) = &check
        && let Err(why) = own_check(client, link, env, c, false).await?
    {
        let cancelled = why == DbError::Cancelled;
        return Ok((Err(why), cancelled));
    }
    // Its own read-only transaction, opened in the request that parses the statement.
    let mut begin = vec![BEGIN_OWN_READ.to_string()];
    begin.extend(env.each_tx.iter().cloned());
    if guard.bounded() {
        begin.push(bounded_lock_wait());
    }
    let stmt = match prepared(client, link, env, s, sql, &begin).await? {
        Ok(stmt) => stmt,
        Err(why) => {
            // The failure left the transaction it was parsed in open (and aborted).
            end_own(client, link).await?;
            let cancelled = why == DbError::Cancelled;
            return Ok((Err(why), cancelled));
        }
    };
    let txn = client.transaction_opened();
    let out = stream(&txn, link, env, &stmt, &sink, max).await?;
    drop(sink);
    Ok(match out {
        Ok(read) => match finish(txn, true, link).await? {
            Ok(()) => (Ok(read), false),
            Err(e) => (Err(db_error(&e)), false),
        },
        Err((error, cancelled)) => {
            // A rollback a late cancel stopped leaves the transaction open: ended for sure.
            if finish(txn, false, link).await?.is_err_and(|e| !e.is_closed()) {
                end_own(client, link).await?;
            }
            (Err(error), cancelled)
        }
    })
}

/// The statement that makes the transaction's reads give up behind a lock after
/// [`LOCK_WAIT_SECS`], or sooner when the session's own `lock_timeout` is shorter (a wait of 0
/// is none, so it gets the bound). A block, not a `SELECT`: what runs before the statement
/// returns no rows.
fn bounded_lock_wait() -> String {
    format!(
        "DO $$BEGIN PERFORM pg_catalog.set_config('lock_timeout', CASE WHEN \
         pg_catalog.current_setting('lock_timeout')::pg_catalog.interval OPERATOR(pg_catalog.>) \
         '0'::pg_catalog.interval AND \
         pg_catalog.current_setting('lock_timeout')::pg_catalog.interval OPERATOR(pg_catalog.<) \
         '{LOCK_WAIT_SECS}s'::pg_catalog.interval THEN pg_catalog.current_setting('lock_timeout') \
         ELSE '{LOCK_WAIT_SECS}s' END, true); END$$"
    )
}

/// `sql` parsed as the unnamed statement after `before` (a transaction's start), refused when it
/// returns no rows (an export reads; nothing else runs). `Cancelled` when a cancel came by the
/// time it was parsed: it found the session idle and stopped nothing, so the statement must not
/// start after it.
async fn prepared(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State<'_>,
    sql: &str,
    before: &[String],
) -> Result<Result<Statement, DbError>, Closed> {
    let stmt = link.guard(Some(env.token), client.prepare_unnamed_wrapped(sql, before, None)).await?;
    if s.prepared.off {
        // A type lookup's statements go with the transaction too.
        client.forget_typeinfo_statements();
    }
    Ok(match stmt {
        Ok(_) if env.cancel.asked() => Err(DbError::Cancelled),
        Ok(stmt) if stmt.columns().is_empty() => Err(DbError::NotSupported),
        Ok(stmt) => Ok(stmt),
        Err(e) => Err(count_error(&e)),
    })
}

/// Send `batch` to the export's channel, waiting for room: `false` when nobody reads it any
/// more (the file failed).
async fn send(link: &mut Link, sink: &ExportSink, batch: ExportBatch) -> Result<bool, Closed> {
    Ok(link.guard(None, sink.send(batch)).await?.is_ok())
}

/// Rows decoded and not sent yet, each batch counted on its own: it goes out at `max` rows or
/// about [`EXPORT_BATCH_BYTES`], whichever comes first.
struct Batch {
    rows: Vec<Vec<Cell>>,
    bytes: usize,
    max: usize,
}

impl Batch {
    /// Add `row`; whether the batch is full.
    fn push(&mut self, row: Vec<Cell>) -> bool {
        self.bytes += row_bytes(&row);
        self.rows.push(row);
        self.rows.len() >= self.max || self.bytes >= EXPORT_BATCH_BYTES
    }

    fn take(&mut self) -> Vec<Vec<Cell>> {
        self.bytes = 0;
        std::mem::take(&mut self.rows)
    }
}

/// Send the batch's rows (if any), counting them in `read`: `false` when nobody reads them.
async fn flush(link: &mut Link, sink: &ExportSink, batch: &mut Batch, read: &mut ExportRead) -> Result<bool, Closed> {
    let rows = batch.take();
    if rows.is_empty() {
        return Ok(true);
    }
    read.rows += rows.len() as u64;
    read.last = rows.last().cloned();
    send(link, sink, ExportBatch::Rows(rows)).await
}

/// Bind `stmt` and send its rows, `max` a page (the first with the Bind, so a statement of at
/// most `max` rows costs one round trip), each page asked for after the one before was taken.
/// A later page's rows are decoded as they arrive and sent in batches bounded by bytes as well
/// as rows, so wide rows never pile up. A cancel between two pages stops it before the next.
async fn stream(
    txn: &Transaction<'_>,
    link: &mut Link,
    env: &Env<'_>,
    stmt: &Statement,
    sink: &ExportSink,
    max: i32,
) -> Result<Result<ExportRead, (DbError, bool)>, Closed> {
    use futures::StreamExt;
    let formats = formats_of(stmt);
    let FirstPage { portal, columns, rows, complete, .. } =
        match link.guard(Some(env.token), txn.bind_first_page(stmt, &formats, max)).await? {
            Ok(first) => first,
            Err(e) => return Ok(Err((count_error(&e), is_cancel(&e)))),
        };
    let mut read = ExportRead { rows: 0, last: None, complete: true };
    if !send(link, sink, ExportBatch::Columns(columns_of(&columns, &formats))).await? {
        read.complete = false;
        return Ok(Ok(read));
    }
    let mut batch = Batch { rows: Vec::new(), bytes: 0, max: usize::try_from(max).unwrap_or(usize::MAX) };
    // The first page came with the Bind: decoded and sent a byte-capped batch at a time.
    for row in rows {
        let full = batch.push(decode(std::slice::from_ref(&row), &formats).pop().unwrap_or_default());
        if full && !flush(link, sink, &mut batch, &mut read).await? {
            read.complete = false;
            return Ok(Ok(read));
        }
    }
    if !flush(link, sink, &mut batch, &mut read).await? {
        read.complete = false;
        return Ok(Ok(read));
    }
    let mut ended = complete;
    while !ended {
        // Cancelled while the page was being written: nothing runs on the server now, so the
        // cancel stops it here.
        if env.cancel.asked() {
            return Ok(Err((DbError::Cancelled, true)));
        }
        let mut page = match link.guard(Some(env.token), txn.query_portal_raw(&portal, max)).await? {
            Ok(page) => Box::pin(page),
            Err(e) => return Ok(Err((count_error(&e), is_cancel(&e)))),
        };
        let mut got = 0i32;
        loop {
            match link.guard(Some(env.token), page.next()).await? {
                Some(Ok(row)) => {
                    got += 1;
                    let full = batch.push(decode(std::slice::from_ref(&row), &formats).pop().unwrap_or_default());
                    if full && !flush(link, sink, &mut batch, &mut read).await? {
                        read.complete = false;
                        drop(page);
                        drop(portal);
                        return Ok(Ok(read));
                    }
                }
                Some(Err(e)) => return Ok(Err((count_error(&e), is_cancel(&e)))),
                None => break,
            }
        }
        drop(page);
        ended = got < max;
        if !flush(link, sink, &mut batch, &mut read).await? {
            read.complete = false;
            break;
        }
    }
    drop(portal);
    Ok(Ok(read))
}
