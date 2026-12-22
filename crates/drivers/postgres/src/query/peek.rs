//! `DbCommand::Peek`: a few rows of a statement beside a result's, read as a group count is read
//! ([`group`](super::group)): through the extended protocol, every value in the result format
//! the grid asks for its type and decoded as a cell of it is ([`formats_of`], [`decode`]), its
//! portal asked for one row more than the peek shows (that row only says that more follow).
//!
//! Outside the user's block it runs in a read-only transaction of its own whose lock wait is at
//! most [`COUNT_LOCK_WAIT`] ([`limited_begin`], no time limit beyond the session's own). Inside
//! the user's block, and in the transaction of a held portal (which goes on paging after it), it
//! runs under the driver's savepoint with the same lock wait set for the savepoint alone
//! ([`LOCK_WAIT`]), and the savepoint is always rolled back to after it: a peek changes nothing,
//! and the lock wait ends with it.

use super::*;
use datarig_core::driver::PeekedRows;

/// The lock wait of a peek inside a transaction, for this transaction alone (`set_config(…,
/// true)`, undone with the savepoint it is set under): [`COUNT_LOCK_WAIT`], or the session's own
/// when that is shorter. Only functions named in `pg_catalog`, as in [`limited_begin`]: it runs on
/// the session's search path.
fn lock_wait() -> String {
    let ms = COUNT_LOCK_WAIT.as_millis();
    format!(
        "SELECT pg_catalog.set_config('lock_timeout', pg_catalog.textin(pg_catalog.int8out(CASE WHEN \
         pg_catalog.int8gt(g.v, '0') AND pg_catalog.int8lt(g.v, pg_catalog.int8in('{ms}')) THEN g.v ELSE \
         pg_catalog.int8in('{ms}') END)), true) FROM (SELECT pg_catalog.int8in(pg_catalog.textout(p.setting)) AS v \
         FROM pg_catalog.pg_settings p WHERE pg_catalog.texteq(p.name, 'lock_timeout')) AS g"
    )
}

/// The rows a peek's portal is asked for: one more than it shows, so that it knows whether more
/// follow.
fn asked_rows(max_rows: usize) -> i32 {
    i32::try_from(max_rows.saturating_add(1)).unwrap_or(i32::MAX)
}

/// The rows of a peek's page (fetched in `formats`): at most `max_rows`, and whether more followed.
fn peeked(stmt: &Statement, rows: &[Row], formats: &[i16], max_rows: usize) -> PeekedRows {
    let more = rows.len() > max_rows;
    let rows = decode(&rows[..rows.len().min(max_rows)], formats);
    PeekedRows { columns: columns_of(stmt.columns(), formats), rows, more, classes: None }
}

/// Read up to `max_rows` rows of `sql` (a plain read on the allowlist, checked again here, the
/// server's side asked first) while no portal is open; see the module docs.
pub(super) async fn peek(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    sql: &str,
    max_rows: usize,
) -> Result<Result<PeekedRows, DbError>, Closed> {
    if !countable(sql) {
        return Ok(Err(DbError::NotSupported));
    }
    let check = match check_text(sql) {
        Ok(check) => check,
        Err(why) => return Ok(Err(why)),
    };
    // Inside the user's block (or maybe in it) a cancel that landed before the savepoint exists
    // would abort the block: the user's cancels wait until it does, and while it is undone.
    let Some(mut held) = held_start(env, tx.block || tx.unsure).await else {
        return Ok(Err(DbError::Cancelled));
    };
    // Whether a block is open must be known before a transaction of its own begins.
    if tx.unsure {
        probe(client, link, env, tx).await?;
        if tx.unsure {
            return Ok(Err(DbError::NotRepeatable(risk::repeat::NotRepeatable::TxUnknown)));
        }
    }
    if tx.block {
        let sp = env.savepoint;
        let first = tx.take_first_text(env);
        let asked = format!("{first}SAVEPOINT {sp}; {}; {check}", lock_wait());
        let (_, answer) = count_checked(link, env, client.simple_query(&asked)).await?;
        let read = match held_set(&mut held, env, answer) {
            Ok(()) => in_block(client, link, env, sql, max_rows).await?,
            Err(why) => Err(why),
        };
        // Back to before it whatever it read (an aborted block refuses this too, and stays as it
        // was): its lock wait ends there.
        held.hold().await;
        let c = &*client;
        let undo = undone(link, env, &count_undo(env), |q| async move { c.batch_execute(&q).await }).await?;
        let read = match (read, undo) {
            (Ok(rows), Ok(())) => return Ok(Ok(rows)),
            (Ok(_), Err(e)) => Err(db_error(&e)),
            (Err(why), _) => Err(why),
        };
        // The probe tells the block's state either way.
        probe(client, link, env, tx).await?;
        return Ok(read);
    }
    held.end();
    own(client, link, env, &check, sql, max_rows).await
}

/// The read of [`peek`] in the user's block, under the savepoint its question set: the statement
/// prepared, then its first page read and its portal closed (the caller rolls back to the
/// savepoint after it).
async fn in_block(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    sql: &str,
    max_rows: usize,
) -> Result<Result<PeekedRows, DbError>, Closed> {
    let prepared = link.guard(Some(env.token), client.prepare_unnamed_wrapped(sql, &[], None)).await?;
    client.forget_typeinfo_statements();
    let stmt = match prepared {
        Ok(stmt) => stmt,
        Err(e) => return Ok(Err(asked_error(&e, env.cancel.asked()))),
    };
    // A cancel that came while the server answered the preparation stopped nothing: the peek
    // must not start after it.
    if env.cancel.asked() {
        return Ok(Err(DbError::Cancelled));
    }
    let formats = formats_of(&stmt);
    let txn = client.transaction_in_block_with(Vec::new());
    let read = link.guard(Some(env.token), txn.bind_first_page(&stmt, &formats, asked_rows(max_rows))).await?;
    let read = match read {
        Ok(page) => Ok(peeked(&stmt, &page.rows, &formats, max_rows)),
        Err(e) => Err(asked_error(&e, env.cancel.asked())),
    };
    drop(txn);
    Ok(read)
}

/// The read of [`peek`] outside a block, in a read-only transaction of its own whose lock wait
/// is bounded ([`limited_begin`], the session's own time limit kept): a lock wait past its
/// limit is [`DbError::LockTimeout`], a cancel `Cancelled`. The transaction is ended whatever
/// happens ([`end_own`]); an answer comes only once the `COMMIT` went through.
async fn own(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    check: &str,
    sql: &str,
    max_rows: usize,
) -> Result<Result<PeekedRows, DbError>, Closed> {
    // No time limit of the app's: the longest it takes, cut to the session's own when it has one.
    let first = format!("{}; {check}", limited_begin(env.each_tx, Duration::MAX, COUNT_LOCK_WAIT));
    let start = Instant::now();
    let (msgs, end) = link.guard(Some(env.token), streamed(client, &first)).await?;
    let (asked, ran) = (env.cancel.asked(), start.elapsed());
    let set = limits_end(&msgs);
    let applied = set.and_then(|end| applied_limit(&msgs[..end]));
    let failed = |e: &tokio_postgres::Error, asked: bool, ran: Duration| {
        if is_cancel(e) { stopped(asked, said(e), ran, applied).unwrap_or_else(|| db_error(e)) } else { db_error(e) }
    };
    let admitted = match (&end, set) {
        (Err(e), _) => Err(failed(e, asked, ran)),
        (Ok(()), None) => Err(DbError::NoResult),
        // A cancel that came after the question found nothing running to stop.
        (Ok(()), Some(_)) if asked => Err(DbError::Cancelled),
        (Ok(()), Some(at)) => check_answer(&msgs[at..]),
    };
    if let Err(why) = admitted {
        if !end.is_err_and(|e| e.is_closed()) {
            end_own(client, link).await?;
        }
        return Ok(Err(why));
    }
    let start = Instant::now();
    let prepared = link.guard(Some(env.token), client.prepare_unnamed_wrapped(sql, &[], None)).await?;
    client.forget_typeinfo_statements();
    let stmt = match prepared {
        Ok(stmt) => stmt,
        Err(e) => {
            let why = failed(&e, env.cancel.asked(), start.elapsed());
            if !e.is_closed() {
                end_own(client, link).await?;
            }
            return Ok(Err(why));
        }
    };
    // A cancel that came while the server answered the preparation stopped nothing.
    if env.cancel.asked() {
        end_own(client, link).await?;
        return Ok(Err(DbError::Cancelled));
    }
    let formats = formats_of(&stmt);
    let mut txn = client.transaction_opened();
    let rows = asked_rows(max_rows);
    let read = link.guard(Some(env.token), txn.bind_first_page_then(&stmt, &formats, rows, "COMMIT")).await?;
    let (asked, ran) = (env.cancel.asked(), start.elapsed());
    drop(txn);
    match read {
        Ok(page) => Ok(Ok(peeked(&stmt, &page.rows, &formats, max_rows))),
        Err(e) => {
            let why = failed(&e, asked, ran);
            if !e.is_closed() {
                end_own(client, link).await?;
            }
            Ok(Err(why))
        }
    }
}

/// [`peek`] while a portal is open, in the portal's transaction under the driver's savepoint
/// (rolled back to after it, whatever it read), as [`counted_in`] counts: the portal goes on
/// paging after it. `block`: that transaction is the user's block.
pub(super) async fn peeked_in(
    txn: &Transaction<'_>,
    link: &mut Link,
    env: &Env<'_>,
    sql: &str,
    max_rows: usize,
    block: bool,
) -> Result<Result<PeekedRows, DbError>, Closed> {
    if !countable(sql) {
        return Ok(Err(DbError::NotSupported));
    }
    let check = match check_text(sql) {
        Ok(check) => check,
        Err(why) => return Ok(Err(why)),
    };
    // In the user's block, its cancels wait while the savepoint is set and undone.
    let Some(mut held) = held_start(env, block).await else {
        return Ok(Err(DbError::Cancelled));
    };
    let sp = env.savepoint;
    let asked = format!("SAVEPOINT {sp}; {}; {check}", lock_wait());
    let (_, answer) = count_checked(link, env, txn.simple_query(&asked)).await?;
    let read = match held_set(&mut held, env, answer) {
        Ok(()) => match link.guard(Some(env.token), txn.prepare(sql)).await? {
            // A cancel that came while the server answered the preparation stopped nothing.
            Ok(_) if env.cancel.asked() => Err(DbError::Cancelled),
            Ok(stmt) => {
                let formats = formats_of(&stmt);
                match link.guard(Some(env.token), txn.bind_first_page(&stmt, &formats, asked_rows(max_rows))).await? {
                    Ok(page) => Ok(peeked(&stmt, &page.rows, &formats, max_rows)),
                    Err(e) => Err(asked_error(&e, env.cancel.asked())),
                }
            }
            Err(e) => Err(asked_error(&e, env.cancel.asked())),
        },
        Err(why) => Err(why),
    };
    held.hold().await;
    let undo = undone(link, env, &count_undo(env), |q| async move { txn.batch_execute(&q).await }).await?;
    Ok(match (read, undo) {
        (Ok(rows), Ok(())) => Ok(rows),
        (Ok(_), Err(e)) => Err(db_error(&e)),
        (Err(why), _) => Err(why),
    })
}
