//! `Execute`: the statements of a run, one after another, each prepared alone (a text of more
//! than one is refused by the library's own check: the text sent is the text the app judged).
//!
//! * A statement before the last runs to its end: its rows come page by page (`StepRows`), then
//!   its outcome (`Finished`).
//! * The last one answers the run: its first page (`Page`) or its outcome (`Done`).
//! * Every page (`Page`, `StepRows`) comes right after the storage classes of its values that
//!   their shown form does not say (`Classes`: text spelling a blob, a number or an infinity, and
//!   text that is not UTF-8), so that a value is written back as what it holds.
//! * A result with more rows than a page, paged without holding (`PagingMode::NoHold`) outside
//!   the user's transaction block: its statement ends right after the first page and the row
//!   that says more follow (`Released` comes before the page), so no lock of the file is left
//!   while the user reads. The next pages come from running it again (`Resume`), its rows
//!   before them read and dropped.
//! * Any other result with more rows than a page is held: its statement stays where it
//!   stopped, and `FetchMore` reads on from there, until the result is read to its end,
//!   `ClosePortal` closes it, or another command comes (which ends it first; a peek is refused
//!   instead, with `ResultHeld`, and the result goes on). A held statement
//!   keeps the file's shared lock, so the app reads such a result to its end at once
//!   (`reads_held_to_end`).
//! * `max_rows`: no row past it is read; the result ends there.
//! * A write that returns rows (`RETURNING`) commits only when its statement ends, so it is
//!   never held nor stopped early: it runs to its end before its rows are reported, in one page.
//! * Transactions: whether a block is open is the library's (`sqlite3_get_autocommit`) after
//!   every statement, never a guess from the text. A read-only session refuses `BEGIN` and
//!   `SAVEPOINT` before they are sent (a read transaction would hold the file's lock); one
//!   that is left in a transaction anyway is rolled back and closed.
//! * Manual commit: what opens a transaction, and what a failed run leaves of it, is `manual`'s.

use crate::busy;
use crate::closing;
use crate::errors::{commit_error, db_error, interrupted};
use crate::manual;
use crate::session::{Next, Served};
use crate::values;
use datarig_core::driver::{Cell, ColumnMeta, DbError, DbEvent, Outcome, PagingMode, StorageClasses, TxStep};
use datarig_core::sql::lexer::{Tok, sqlite::lex};
use datarig_core::sql::risk::Class;
use datarig_core::sql::risk::sqlite::{classify, plain_vacuum, repeatable};
use rusqlite::Rows;
use std::time::{Duration, Instant};

/// The statements whose outcome is how many rows they changed.
const CHANGES_ROWS: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "REPLACE"];

/// The statements that are queries, by their first word (a `WITH` may be a write).
const QUERIES: [&str; 3] = ["SELECT", "VALUES", "WITH"];

/// The statements that commit the open transaction (`RELEASE` of the savepoint that opened it).
const COMMITS: [&str; 3] = ["COMMIT", "END", "RELEASE"];

/// The statements that open a transaction (`SAVEPOINT` when none is open).
const OPENS_BLOCK: [&str; 2] = ["BEGIN", "SAVEPOINT"];

/// The statements of run `id`, each with its step under manual commit (`steps`, empty without).
pub(crate) fn execute(
    s: &mut Served<'_>,
    id: u64,
    statements: &[String],
    steps: &[TxStep],
    paging: PagingMode,
    max_rows: Option<u64>,
) -> Next {
    if let Err(e) = manual::run_starts(s, statements, !steps.is_empty()) {
        return fail(s, id, e);
    }
    s.committed = false;
    let next = run(s, id, statements, steps, paging, max_rows);
    let next = manual::run_over(s, id, next);
    if std::mem::take(&mut s.committed) {
        s.say_committed();
    }
    next
}

fn run(
    s: &mut Served<'_>,
    id: u64,
    statements: &[String],
    steps: &[TxStep],
    paging: PagingMode,
    max_rows: Option<u64>,
) -> Next {
    let Some(last) = statements.len().checked_sub(1) else {
        s.send(DbEvent::Done { id, outcome: Outcome::Command(String::new()), elapsed: Duration::ZERO });
        return Next::Wait;
    };
    for (index, sql) in statements.iter().enumerate() {
        if last > 0 {
            if index > 0 && s.mark.asked() {
                return fail(s, id, DbError::Cancelled);
            }
            s.send(DbEvent::Started { id, index });
        }
        let word = keyword(sql);
        if s.read_only && OPENS_BLOCK.contains(&word.as_str()) {
            return fail(s, id, DbError::ReadWriteRefused);
        }
        let start = Instant::now();
        // It reads or sets the library's own wait.
        if word == "PRAGMA"
            && sql.to_ascii_lowercase().contains("busy_timeout")
            && let Err(e) = busy::library(s.conn)
        {
            return failed_statement(s, id, db_error(e));
        }
        let mut stmt = match s.conn.prepare(sql) {
            Ok(stmt) => stmt,
            Err(e) => return failed_statement(s, id, db_error(e)),
        };
        let writes = QUERIES.contains(&word.as_str()) && !stmt.readonly();
        // What may write (a transaction that takes the write lock too), and a commit.
        // Some pragmas write though the library calls them read-only: `optimize` may analyse the
        // tables, and a checkpoint moves rows from the `-wal` file.
        let maintains = word == "PRAGMA" && classify(sql).class == Class::Maintenance;
        let needs_file = (!s.read_only && (maintains || !stmt.readonly()))
            || (COMMITS.contains(&word.as_str()) && !s.conn.is_autocommit());
        if needs_file && let Err(e) = s.in_place() {
            drop(stmt);
            return failed_statement(s, id, e);
        }
        if let Err(e) = manual::before(s, index, steps.get(index).copied(), writes) {
            return failed_statement(s, id, e);
        }
        // A write outside a transaction commits itself.
        let commits = COMMITS.contains(&word.as_str()) || (s.conn.is_autocommit() && (maintains || !stmt.readonly()));
        if stmt.column_count() == 0 {
            let readonly = stmt.readonly();
            // A read-only session's is refused by the barrier, as before.
            let ran = match plain_vacuum(sql) && !s.read_only {
                true => s.barrier.vacuum(s.conn, &mut stmt),
                false => stmt.execute([]).map(drop),
            };
            if let Err(e) = ran {
                // The outermost savepoint's: the library goes on saying that a transaction is open,
                // though the commit may be in the file. It is ended, so that nothing rests on it.
                if word == "RELEASE" && e.sqlite_error_code() == Some(rusqlite::ErrorCode::SystemIoFailure) {
                    let _ = s.conn.execute_batch("ROLLBACK");
                }
                let typed = COMMITS.contains(&word.as_str());
                let error = ended_with(s, e, commits);
                return failed_commit(s, id, error, typed);
            }
            drop(stmt);
            s.committed |= commits && s.conn.is_autocommit();
            if let Some(next) = left_in_tx(s, id) {
                return next;
            }
            let outcome = if CHANGES_ROWS.contains(&word.as_str()) || (word == "WITH" && !readonly) {
                Outcome::Affected(s.conn.changes())
            } else {
                Outcome::Command(word)
            };
            let elapsed = start.elapsed();
            s.tx_after(id, false);
            if index == last
                && let Err(e) = manual::run_stands(s)
            {
                return failed_statement(s, id, e);
            }
            if index == last {
                s.send(DbEvent::Done { id, outcome, elapsed });
            } else {
                s.send(DbEvent::Finished { id, index, outcome, elapsed });
            }
            continue;
        }
        let columns = values::columns(&stmt);
        let width = columns.len();
        let writes = !stmt.readonly();
        let error = if commits { commit_error } else { db_error };
        let mut rows = match stmt.query([]) {
            Ok(rows) => rows,
            Err(e) => return failed_statement(s, id, ended_with(s, e, commits)),
        };
        if index < last {
            // Read to its end, page by page.
            let mut columns = Some(columns);
            let mut ahead = None;
            loop {
                let (page, next) = match read_page(&mut rows, width, ahead.take(), s.page, None, error) {
                    Ok(read) => read,
                    Err(e) => {
                        drop(rows);
                        return failed_statement(s, id, e);
                    }
                };
                let more = next.is_some();
                let (page, classes) = split(page);
                s.send(DbEvent::Classes { id, classes });
                s.send(DbEvent::StepRows { id, index, columns: columns.take(), rows: page, more });
                if !more {
                    break;
                }
                ahead = next;
            }
            drop(rows);
            s.committed |= commits && s.conn.is_autocommit();
            if let Some(next) = left_in_tx(s, id) {
                return next;
            }
            s.tx_after(id, false);
            s.send(DbEvent::Finished { id, index, outcome: Outcome::Command(word), elapsed: start.elapsed() });
            continue;
        }
        if writes {
            // A write that returns rows (`RETURNING`) commits, or fails to, only when its
            // statement ends: it runs to its end before anything of it is said, and its rows
            // come in one page, those past the cap dropped.
            let all = read_to_end(&mut rows, width, s.page, max_rows, error);
            drop(rows);
            let all = match all {
                Ok(all) => all,
                Err(e) => return failed_statement(s, id, e),
            };
            s.committed |= commits && s.conn.is_autocommit();
            if let Some(next) = left_in_tx(s, id) {
                return next;
            }
            s.tx_after(id, false);
            if let Err(e) = manual::run_stands(s) {
                return failed_statement(s, id, e);
            }
            let (all, classes) = split(all);
            s.send(DbEvent::Classes { id, classes });
            s.send(DbEvent::Page { id, columns: Some(columns), rows: all, more: false, elapsed: start.elapsed() });
            return Next::Wait;
        }
        let next = rows_answer(s, id, &mut rows, columns, start, paging, max_rows);
        drop(rows);
        s.committed |= commits && s.conn.is_autocommit();
        return match next {
            Next::End => Next::End,
            next => left_in_tx(s, id).unwrap_or(next),
        };
    }
    Next::Wait
}

/// `Resume`: statement `sql` run again (only one on the allowlist of statements that may be:
/// a read whose rows do not change from one run to the next but by what others write), its
/// first `skip` rows read and dropped, then answered as the last statement of a run is, its cap
/// counted past the rows skipped.
pub(crate) fn resume(
    s: &mut Served<'_>,
    id: u64,
    sql: &str,
    skip: u64,
    paging: PagingMode,
    max_rows: Option<u64>,
) -> Next {
    if let Err(why) = repeatable(sql) {
        return fail(s, id, DbError::NotRepeatable(why));
    }
    let start = Instant::now();
    let mut stmt = match s.conn.prepare(sql) {
        Ok(stmt) => stmt,
        Err(e) => return failed_statement(s, id, db_error(e)),
    };
    let columns = values::columns(&stmt);
    let mut rows = match stmt.query([]) {
        Ok(rows) => rows,
        Err(e) => return failed_statement(s, id, db_error(e)),
    };
    for _ in 0..skip {
        match rows.next() {
            Ok(Some(_)) => {}
            // No more rows than were skipped: an empty last page.
            Ok(None) => {
                drop(rows);
                s.tx_after(id, false);
                s.send(DbEvent::Classes { id, classes: StorageClasses::default() });
                s.send(DbEvent::Page {
                    id,
                    columns: Some(columns),
                    rows: Vec::new(),
                    more: false,
                    elapsed: start.elapsed(),
                });
                return Next::Wait;
            }
            Err(e) => return failed_statement(s, id, db_error(e)),
        }
    }
    let next = rows_answer(s, id, &mut rows, columns, start, paging, max_rows);
    drop(rows);
    match next {
        Next::End => Next::End,
        next => left_in_tx(s, id).unwrap_or(next),
    }
}

/// The answer of a run whose result is `rows`: its first page, and what becomes of the rest.
/// Outside the user's transaction block a result paged without holding (`NoHold`) ends with
/// its first page (`Released` comes before it): the caller drops `rows`, which resets the
/// statement and lets the file go. Otherwise it is held ([`hold`]).
fn rows_answer(
    s: &mut Served<'_>,
    id: u64,
    rows: &mut Rows<'_>,
    columns: Vec<ColumnMeta>,
    start: Instant,
    paging: PagingMode,
    max_rows: Option<u64>,
) -> Next {
    let width = columns.len();
    let (page, ahead) = match read_page(rows, width, None, s.page, max_rows, db_error) {
        Ok(read) => read,
        Err(e) => return failed_statement(s, id, e),
    };
    s.tx_after(id, false);
    if let Err(e) = manual::run_stands(s) {
        return failed_statement(s, id, e);
    }
    let more = ahead.is_some();
    let held = more && (paging == PagingMode::Hold || s.block);
    if more && !held {
        s.send(DbEvent::Released { id });
    }
    let shown = page.len() as u64;
    let (rows_read, classes) = split(page);
    s.send(DbEvent::Classes { id, classes });
    s.send(DbEvent::Page { id, columns: Some(columns), rows: rows_read, more, elapsed: start.elapsed() });
    if held { hold(s, id, rows, width, ahead, shown, max_rows) } else { Next::Wait }
}

/// A held result: its next pages as the app asks for them, until it is read to its end, closed,
/// or another command than a peek comes (returned, to be served once the statement ended).
fn hold(
    s: &mut Served<'_>,
    id: u64,
    rows: &mut Rows<'_>,
    width: usize,
    mut ahead: Option<values::Classed>,
    mut shown: u64,
    max_rows: Option<u64>,
) -> Next {
    loop {
        let Some(cmd) = s.recv() else { return Next::End };
        match cmd {
            datarig_core::driver::DbCommand::FetchMore { id: asked } if asked == id => {
                let start = Instant::now();
                let left = max_rows.map(|m| m.saturating_sub(shown));
                match read_page(rows, width, ahead.take(), s.page, left, db_error) {
                    Ok((page, next)) => {
                        shown += page.len() as u64;
                        let more = next.is_some();
                        let (rows_read, classes) = split(page);
                        s.send(DbEvent::Classes { id, classes });
                        s.send(DbEvent::Page { id, columns: None, rows: rows_read, more, elapsed: start.elapsed() });
                        if !more {
                            return Next::Wait;
                        }
                        ahead = next;
                    }
                    Err(error) => {
                        let cancelled = interrupted(&error);
                        s.send(DbEvent::Failed { id, error, cancelled });
                        s.tx_after(id, true);
                        return Next::Wait;
                    }
                }
            }
            datarig_core::driver::DbCommand::ClosePortal { id: closed } if closed == id => return Next::Wait,
            other => {
                // A peek is refused at once: served after the result ended, it would end it (the
                // next fetch an empty last page). A run all the same, whose number is used up in
                // its place. Any other command ends the result.
                let (_, datarig_core::driver::DbCommand::Peek { id: peek, .. }) = other.clone().unwrap_judged() else {
                    return Next::Serve(other);
                };
                if !other.cancelled_before_start(&s.mark, &s.events) {
                    s.send(DbEvent::Peeked { id: peek, result: Err(DbError::ResultHeld) });
                }
            }
        }
    }
}

/// A page's rows (each with the classes of its values that their shown form does not say),
/// and the row read past them when more follow.
type Page = (Vec<values::Classed>, Option<values::Classed>);

/// Rows `read` as a page carries them, and the storage classes of their values that their
/// shown forms do not say, by row in the page ([`DbEvent::Classes`], sent right before it).
pub(crate) fn split(read: Vec<values::Classed>) -> (Vec<Vec<Cell>>, StorageClasses) {
    let mut classes = Vec::new();
    let rows = read
        .into_iter()
        .enumerate()
        .map(|(r, (cells, unsaid))| {
            classes.extend(unsaid.into_iter().map(|(c, class)| (r, c, class)));
            cells
        })
        .collect();
    (rows, StorageClasses(classes))
}

/// The next page of `rows`: `ahead` (the row read past the last page) first, then up to `page`
/// rows in all, at most `left` (the rows the result may still show; `None`: no limit). The row
/// after them is read only when the result may show it: `Some` says more follow.
fn read_page(
    rows: &mut Rows<'_>,
    width: usize,
    ahead: Option<values::Classed>,
    page: usize,
    left: Option<u64>,
    error: fn(rusqlite::Error) -> DbError,
) -> Result<Page, DbError> {
    let take = left.map_or(page, |l| page.min(usize::try_from(l).unwrap_or(usize::MAX)));
    let mut out: Vec<values::Classed> = Vec::with_capacity(take);
    out.extend(ahead.into_iter().take(take));
    while out.len() < take {
        match rows.next().map_err(error)? {
            Some(row) => out.push(values::classed(row, width)),
            None => return Ok((out, None)),
        }
    }
    if left.is_some_and(|l| l <= out.len() as u64) {
        return Ok((out, None));
    }
    let next = rows.next().map_err(error)?.map(|row| values::classed(row, width));
    Ok((out, next))
}

/// Every row of `rows`, read a page at a time, the first `cap` of them kept.
fn read_to_end(
    rows: &mut Rows<'_>,
    width: usize,
    page: usize,
    cap: Option<u64>,
    error: fn(rusqlite::Error) -> DbError,
) -> Result<Vec<values::Classed>, DbError> {
    let mut kept = Vec::new();
    let mut ahead = None;
    loop {
        let (read, next) = read_page(rows, width, ahead.take(), page, None, error)?;
        let room = cap.map_or(usize::MAX, |c| usize::try_from(c).unwrap_or(usize::MAX).saturating_sub(kept.len()));
        kept.extend(read.into_iter().take(room));
        match next {
            Some(row) => ahead = Some(row),
            None => return Ok(kept),
        }
    }
}

/// A read-only session left in a transaction (a statement the check before it did not catch):
/// rolled back, the run fails and the session ends.
fn left_in_tx(s: &mut Served<'_>, id: u64) -> Option<Next> {
    if !s.read_only || s.conn.is_autocommit() {
        return None;
    }
    let _ = s.conn.execute_batch("ROLLBACK");
    s.send(DbEvent::Failed { id, error: DbError::ReadOnlyLost, cancelled: false });
    s.send(DbEvent::Lost { error: DbError::ReadOnlyLost });
    Some(Next::End)
}

/// The failure `e` of a statement that `commits` its work or the transaction's: not known to be
/// undone once the library says that no transaction is open ([`commit_error`]).
fn ended_with(s: &Served<'_>, e: rusqlite::Error, commits: bool) -> DbError {
    if commits && s.conn.is_autocommit() { commit_error(e) } else { db_error(e) }
}

/// A statement of run `id` failed: the run's answer, then what it did to the transaction.
fn failed_statement(s: &mut Served<'_>, id: u64, error: DbError) -> Next {
    failed_commit(s, id, error, false)
}

/// [`failed_statement`], one that was to commit the open transaction with `commits`.
fn failed_commit(s: &mut Served<'_>, id: u64, error: DbError, commits: bool) -> Next {
    if let Some(next) = left_in_tx(s, id) {
        return next;
    }
    // A typed commit that waited, with the app gone meanwhile.
    if commits && s.dropped() && !s.conn.is_autocommit() {
        closing::give_up(id);
    }
    let held_up = commits && matches!(error, DbError::LockTimeout(_));
    let error = s.or_cancelled(s.why(error));
    if held_up && !matches!(error, DbError::FileAstray { .. }) {
        s.readers_wait();
    }
    s.unknown = matches!(error, DbError::WriteUnknown(_));
    let refused = matches!(error, DbError::FileAstray { .. }).then(|| error.clone());
    let next = fail(s, id, error);
    s.tx_after(id, true);
    s.say_refused(refused);
    next
}

fn fail(s: &mut Served<'_>, id: u64, error: DbError) -> Next {
    s.manual.run_failed();
    let cancelled = interrupted(&error);
    s.send(DbEvent::Failed { id, error, cancelled });
    Next::Wait
}

/// The first word of a statement, upper case (comments before it are skipped).
fn keyword(sql: &str) -> String {
    lex(sql)
        .into_iter()
        .find(|t| !t.is_trivia())
        .filter(|t| matches!(t.kind, Tok::Keyword | Tok::Ident))
        .map(|t| t.text(sql).to_ascii_uppercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
