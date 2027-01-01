//! The app's own reads of a table on a query session: `Count`, `GroupCount`, `Peek` and `Export`.
//!
//! Each is one statement the library itself says reads only (`sqlite3_stmt_readonly`, after the
//! classifier's own check): one that would write is refused before it steps. It runs where the
//! session is: inside the user's transaction block it reads there (seeing what the block
//! changed, from one state of the file for the block's whole life); outside it, the statement is
//! a transaction of its own, which ends with it, so no lock of the file is left once it answered.
//! A wait for a file another connection locks is the session's (its lock wait limit, else
//! [`crate::OWN_READS_WAIT`]), at most [`LOCK_WAIT_SECS`] for a whole read that must not queue
//! behind a lock (`ExportGuard::RepeatableBounded` and `ConfirmedBounded`; a keyset chunk keeps
//! the session's wait, as before).
//!
//! A count's time limit stops it at its next steps (the progress handler, as a cancel does):
//! [`DbError::TimedOut`]. An export sends its rows to the export's channel a batch at a time,
//! each right after the storage classes of its values that their shown form does not say,
//! waiting for room before reading on; when nobody reads the channel any more (the file failed)
//! the statement ends there and the answer says it was not read to its end.

use crate::busy;
use crate::errors::{db_error, interrupted};
use crate::query::split;
use crate::session::Served;
use crate::values;
use datarig_core::driver::{
    Cell, ColumnMeta, ColumnOrigin, DbError, EXPORT_BATCH_BYTES, ExportBatch, ExportGuard, ExportRead, ExportSink,
    GroupCounts, PeekedRows, StorageClasses,
};
use datarig_core::export::keyset::LOCK_WAIT_SECS;
use datarig_core::sql::risk::Class;
use datarig_core::sql::risk::sqlite::{classify, repeatable};
use rusqlite::types::ValueRef;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The rows `sql` (the app's `SELECT COUNT(*) FROM (…)` of a statement on the allowlist,
/// checked again here) counts, and whether it counted inside the user's transaction block (one
/// state of the file for the block's whole life).
pub(crate) fn count(s: &mut Served<'_>, sql: &str, limit: Option<Duration>) -> (Result<u64, DbError>, bool) {
    let snapshot = s.block;
    let counted = repeatable(sql).map_err(DbError::NotRepeatable).and_then(|()| {
        own_rows(s, sql, limit, |row| match row.get_ref(0) {
            Ok(ValueRef::Integer(n)) => u64::try_from(n).map_err(|_| DbError::NoResult),
            _ => Err(DbError::NoResult),
        })
    });
    match counted {
        Ok(rows) => (rows.into_iter().next().unwrap_or(Err(DbError::NoResult)), snapshot),
        Err(e) => (Err(e), false),
    }
}

/// The values and their rows `sql` (the app's group count, checked again here) reads, as
/// [`count`] reads. A value shown as a value of another kind is shown too is never one to pick
/// ([`GroupCounts::mark_inexact`], [`alike`]): a filter writes the value as its column's kind
/// takes it, which a column that is not `STRICT` may not hold it as.
pub(crate) fn group_count(
    s: &mut Served<'_>,
    sql: &str,
    limit: Option<Duration>,
) -> (Result<GroupCounts, DbError>, bool) {
    let snapshot = s.block;
    let read = repeatable(sql).map_err(DbError::NotRepeatable).and_then(|()| {
        own_rows(s, sql, limit, |row| {
            let alike = row.get_ref(0).is_ok_and(alike);
            Ok((values::cells(row, 3), alike))
        })
    });
    let rows = match read.and_then(|rows| rows.into_iter().collect::<Result<Vec<_>, DbError>>()) {
        Ok(rows) => rows,
        Err(e) => return (Err(e), false),
    };
    let inexact: Vec<bool> = rows.iter().map(|(_, i)| *i).collect();
    let counted = GroupCounts::from_rows(rows.into_iter().map(|(r, _)| r).collect()).map(|mut counts| {
        counts.mark_inexact(&inexact);
        counts
    });
    (counted, snapshot)
}

/// At most `max_rows` rows of `sql` (a plain read on the allowlist, checked again here), each
/// value as a result's cell is shown (its storage class said where its form does not say it), and
/// whether another row followed (read to tell, then the statement ends there), read as [`count`] reads: inside the user's block it sees what the block
/// changed.
pub(crate) fn peek(s: &mut Served<'_>, sql: &str, max_rows: usize) -> Result<PeekedRows, DbError> {
    repeatable(sql).map_err(DbError::NotRepeatable)?;
    let mut stmt = busy::prepare(s.conn, sql).map_err(db_error)?;
    if !stmt.readonly() || stmt.column_count() == 0 {
        return Err(DbError::NotSupported);
    }
    let columns = values::columns(&stmt);
    let width = columns.len();
    let mut read = stmt.query([]).map_err(db_error)?;
    let mut kept = Vec::new();
    let mut more = false;
    while let Some(row) = read.next().map_err(db_error)? {
        if kept.len() == max_rows {
            more = true;
            break;
        }
        kept.push(values::classed(row, width));
    }
    let (rows, classes) = split(kept);
    Ok(PeekedRows { columns, rows, more, classes: Some(classes) })
}

/// How often the schema of database `name` of `conn` was changed: another program's changes count too.
fn schema_version(conn: &rusqlite::Connection, name: &str) -> rusqlite::Result<i64> {
    conn.pragma_query_value(Some(name), "schema_version", |row| row.get(0))
}

/// Before the rows of a run with `columns` are read: under which schema, for the changes that may come of them
/// ([`facts`]). A table made again after that is another one. Waits for no lock: not known then.
pub(crate) fn reads_under(s: &mut Served<'_>, columns: &[ColumnMeta]) {
    let schema = |c: &ColumnMeta| match &c.origin {
        Some(ColumnOrigin::Named { schema, .. }) => Some(schema.clone()),
        _ => None,
    };
    let names: BTreeSet<String> = columns.iter().filter_map(schema).collect();
    let version = |name: String| {
        let n = crate::busy::at_once(s.conn, || schema_version(s.conn, &name)).ok()?;
        Some((name.to_ascii_lowercase(), n))
    };
    s.read_under = names.into_iter().filter_map(version).collect();
}

/// The facts that `ask` reads of where the session stands, which file it has open, and how often the schema that they
/// name was changed there: now, or (`read`) as the rows of the last run were read.
pub(crate) fn facts(s: &Served<'_>, ask: &str, read: bool) -> Result<BTreeMap<String, Option<String>>, DbError> {
    let mut stmt = busy::prepare(s.conn, ask).map_err(db_error)?;
    let text = |v: ValueRef<'_>| match v {
        ValueRef::Null => None,
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(n) => Some(n.to_string()),
        ValueRef::Text(t) | ValueRef::Blob(t) => Some(String::from_utf8_lossy(t).into_owned()),
    };
    let fact = |row: &rusqlite::Row<'_>| Ok((row.get::<_, String>(0)?, text(row.get_ref(1)?)));
    let facts = stmt.query_map([], fact).and_then(Iterator::collect::<Result<BTreeMap<_, _>, _>>);
    let mut facts = facts.map_err(db_error)?;
    facts.insert("file".into(), Some(s.hold.file()));
    if let Some(Some(schema)) = facts.remove("schema") {
        let version = match read {
            true => s.read_under.get(&schema.to_ascii_lowercase()).copied().ok_or(DbError::NotSupported)?,
            false => schema_version(s.conn, &schema).map_err(db_error)?,
        };
        facts.insert("schema_version".into(), Some(version.to_string()));
    }
    Ok(facts)
}

/// Whether `v` is shown as a value of another kind is shown too: bytes (`0x…`, also text that
/// is not UTF-8 or spells them), and a float's infinity (`Inf`, also the text).
fn alike(v: ValueRef<'_>) -> bool {
    match v {
        ValueRef::Blob(_) => true,
        ValueRef::Real(f) => f.is_infinite(),
        ValueRef::Text(t) => match std::str::from_utf8(t) {
            Err(_) => true,
            Ok(t) => {
                matches!(t, "Inf" | "-Inf")
                    || t.strip_prefix("0x")
                        .is_some_and(|h| h.len() % 2 == 0 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')))
            }
        },
        ValueRef::Null | ValueRef::Integer(_) => false,
    }
}

/// Every row of read `sql`, each as `each` takes it, the statement stopped once `limit` passed.
fn own_rows<T>(
    s: &mut Served<'_>,
    sql: &str,
    limit: Option<Duration>,
    each: impl Fn(&rusqlite::Row<'_>) -> Result<T, DbError>,
) -> Result<Vec<Result<T, DbError>>, DbError> {
    let mut stmt = busy::prepare(s.conn, sql).map_err(db_error)?;
    if !stmt.readonly() || stmt.column_count() == 0 {
        return Err(DbError::NotSupported);
    }
    s.deadline.set(limit);
    let read = (|| {
        let mut rows = stmt.query([]).map_err(db_error)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            out.push(each(row));
        }
        Ok(out)
    })();
    let late = s.deadline.passed();
    s.deadline.set(None);
    match (read, limit) {
        // Stopped by the limit, not by the user.
        (Err(DbError::Cancelled), Some(limit)) if late && !s.mark.asked() => Err(DbError::TimedOut(limit)),
        (read, _) => read,
    }
}

/// An export's answer: what it read, or why not, and whether that was a cancel.
pub(crate) type Exported = (Result<ExportRead, DbError>, bool);

/// Read every row of `sql` into `sink`, `batch` rows (and about [`EXPORT_BATCH_BYTES`]) at a
/// time ([`DbCommand::Export`](datarig_core::driver::DbCommand::Export)). A statement the
/// classifier does not read as a read, or the library says writes, is refused before it runs; on
/// a read-only session one the read-only policy refuses too. `guard` [`ExportGuard::repeatable`]:
/// only one on the allowlist of statements the app runs again; `RepeatableBounded` and
/// `ConfirmedBounded`: the read waits at most [`LOCK_WAIT_SECS`] for a file another connection locks (the session's
/// busy timeout, when longer, is cut to it for the read and set back after it).
pub(crate) fn export(s: &mut Served<'_>, sql: &str, guard: ExportGuard, sink: ExportSink, batch: usize) -> Exported {
    let bound = Duration::from_secs(u64::from(LOCK_WAIT_SECS));
    let longer = if matches!(guard, ExportGuard::RepeatableBounded | ExportGuard::ConfirmedBounded) {
        match busy::total(s.conn) {
            Ok(wait) => Some(wait).filter(|w| *w > bound),
            // How long it would wait is not known: not run.
            Err(e) => return failed(db_error(e)),
        }
    } else {
        None
    };
    if longer.is_some()
        && let Err(e) = busy::set(s.conn, bound)
    {
        return failed(db_error(e));
    }
    let out = read_all(s, sql, guard, sink, batch);
    // Set back failing leaves the shorter wait: the session gives up sooner, never later.
    if let Some(wait) = longer {
        let _ = busy::set(s.conn, wait);
    }
    out
}

/// [`export`] once its wait for a lock is set.
fn read_all(s: &mut Served<'_>, sql: &str, guard: ExportGuard, sink: ExportSink, batch: usize) -> Exported {
    let r = classify(sql);
    if s.read_only && (r.read_write || r.read_only().is_err()) {
        return (Err(DbError::ReadWriteRefused), false);
    }
    if r.class != Class::Read || r.writes || r.danger.is_some() {
        return (Err(DbError::NotSupported), false);
    }
    if guard.repeatable()
        && let Err(why) = repeatable(sql)
    {
        return (Err(DbError::NotRepeatable(why)), false);
    }
    let mut stmt = match busy::prepare(s.conn, sql) {
        Ok(stmt) => stmt,
        Err(e) => return failed(db_error(e)),
    };
    if !stmt.readonly() || stmt.column_count() == 0 {
        return (Err(DbError::NotSupported), false);
    }
    let columns = values::columns(&stmt);
    let width = columns.len();
    let mut read = ExportRead { rows: 0, last: None, complete: true };
    if sink.blocking_send(ExportBatch::Columns(columns)).is_err() {
        read.complete = false;
        return (Ok(read), false);
    }
    let mut rows = match stmt.query([]) {
        Ok(rows) => rows,
        Err(e) => return failed(db_error(e)),
    };
    let batch = batch.max(1);
    loop {
        let mut out: Vec<Vec<Cell>> = Vec::with_capacity(batch.min(1024));
        // The classes of the batch's values their shown forms do not say, sent before its rows.
        let mut classes = Vec::new();
        let mut bytes = 0usize;
        let mut ended = false;
        while out.len() < batch && bytes < EXPORT_BATCH_BYTES {
            match rows.next() {
                Ok(Some(row)) => {
                    let (cells, unsaid) = values::classed(row, width);
                    bytes += cells.iter().flatten().map(String::len).sum::<usize>();
                    classes.extend(unsaid.into_iter().map(|(c, class)| (out.len(), c, class)));
                    out.push(cells);
                }
                Ok(None) => {
                    ended = true;
                    break;
                }
                Err(e) => return failed(db_error(e)),
            }
        }
        if !out.is_empty() {
            read.rows += out.len() as u64;
            read.last = out.last().cloned();
            let sent = sink.blocking_send(ExportBatch::Classes(StorageClasses(classes)));
            if sent.is_err() || sink.blocking_send(ExportBatch::Rows(out)).is_err() {
                // The file failed: the statement ends here, not read to its end.
                read.complete = false;
                return (Ok(read), false);
            }
        }
        if ended {
            return (Ok(read), false);
        }
    }
}

fn failed(error: DbError) -> Exported {
    let cancelled = interrupted(&error);
    (Err(error), cancelled)
}
