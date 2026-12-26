//! `DbCommand::PrepareImport` and `DbCommand::Import`: the rows of a file into a table, in one
//! transaction that holds the file's write lock from its start (`BEGIN IMMEDIATE`). The table is
//! read again right after it, so nothing changes it between that read and the commit. The first
//! statement that fails, or counts other rows than it has (a trigger's `RAISE(IGNORE)`), ends the
//! import, and so does a transaction the library ended itself (`RAISE(ROLLBACK)`): what is sent
//! after that would stay on its own. Whatever the end, the session ends too, and closing its
//! connection rolls back what is open.

use crate::busy;
use crate::engine::{DIALECT, EDIT};
use crate::errors::{commit_error, db_error};
use crate::meta;
use crate::session::{Next, Served};
use crate::values;
use datarig_core::driver::{
    Beside, DbError, DbEvent, IMPORT_LOCK_WAIT, ImportBatch, ImportCount, ImportError, ImportFacts, ImportFailure,
    ImportPlace, ImportPlan, ImportRows, KeyQuestions, Left, RowSearch, Tried,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::Target;
use rusqlite::limits::Limit;
use rusqlite::{Connection, ErrorCode, OptionalExtension};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

/// Answers `PrepareImport` `id` for `table`.
pub(crate) fn prepare(s: &mut Served<'_>, id: u64, table: &TableRef) -> Next {
    let result = if s.read_only { Err(DbError::ReadWriteRefused) } else { facts(s, table).map(Box::new) };
    s.send(DbEvent::ImportPrepared { id, result });
    Next::Wait
}

fn facts(s: &Served<'_>, table: &TableRef) -> Result<ImportFacts, DbError> {
    busy::set(s.conn, IMPORT_LOCK_WAIT).map_err(db_error)?;
    let structure = meta::structure(s.conn, &table.schema, &table.name)?;
    let read = Target::read(table, &structure, &*format(EDIT));
    let columns = values::columns(&s.conn.prepare(&read).map_err(db_error)?);
    Ok(ImportFacts { structure, columns, place: place(s)?, no_rollback: None, beside: beside(s, table)? })
}

/// Which table `table` is: the text that made it.
fn beside(s: &Served<'_>, table: &TableRef) -> Result<Beside, DbError> {
    let sql = format!(
        "SELECT sql FROM {}.sqlite_schema WHERE type = 'table' AND name = ?1 COLLATE NOCASE",
        DIALECT.quote_ident(&table.schema)
    );
    let which = s.conn.query_row(&sql, [&table.name], |r| r.get(0)).optional().map_err(db_error)?;
    Ok(Beside { which: which.flatten(), ..Beside::default() })
}

fn place(s: &Served<'_>) -> Result<ImportPlace, DbError> {
    let most = s.conn.limit(Limit::SQLITE_LIMIT_SQL_LENGTH).map_err(db_error)?;
    Ok(ImportPlace {
        format: EDIT,
        dialect: DIALECT,
        database: String::new(),
        most_bytes: usize::try_from(most).ok(),
        user: None,
        time_zone: None,
        zero_dates: Default::default(),
    })
}

/// Answers `AskKeys` `id`, and ends the session. A question is one read, which holds the file only while it runs.
pub(crate) fn ask_keys(s: &mut Served<'_>, id: u64, plan: &ImportPlan, questions: &KeyQuestions) -> Next {
    let result = if s.read_only {
        Err(DbError::ReadWriteRefused.into())
    } else if !s.conn.is_autocommit() {
        Err(DbError::NotSupported.into())
    } else {
        ask_each(s, plan, questions)
    };
    let result = result.map_err(|why| Box::new(ImportFailure::before(why)));
    s.send(DbEvent::KeysAsked { id, result });
    Next::End
}

fn ask_each(s: &Served<'_>, plan: &ImportPlan, questions: &KeyQuestions) -> Result<(), ImportError> {
    plan.same_place(&place(s)?)?;
    busy::set(s.conn, IMPORT_LOCK_WAIT).map_err(db_error)?;
    let stopped = || s.mark.asked() || s.dropped();
    while let Some(question) = questions.next_blocking(stopped) {
        let answers = ask(s.conn, &question.rows.sql)?;
        question.answered(&answers)?;
    }
    if stopped() { Err(DbError::Cancelled.into()) } else { Ok(()) }
}

/// The library's answers to the reads `all`.
fn ask(conn: &Connection, all: &[String]) -> Result<Vec<Vec<Option<String>>>, DbError> {
    let text = |r: &rusqlite::Row<'_>, i: usize| r.get::<_, Option<i64>>(i).map(|n| n.map(|n| n.to_string()));
    let mut answers = Vec::new();
    for sql in all {
        let mut read = conn.prepare(sql).map_err(db_error)?;
        let rows = read.query_map([], |r| Ok(vec![text(r, 0)?, text(r, 1)?])).map_err(db_error)?;
        for row in rows {
            answers.push(row.map_err(db_error)?);
        }
    }
    Ok(answers)
}

/// Answers `Import` `id`, and ends the session.
pub(crate) fn import(s: &mut Served<'_>, id: u64, plan: &ImportPlan, rows: &ImportRows) -> Next {
    let result = if s.read_only {
        Err(ImportFailure::before(DbError::ReadWriteRefused.into()))
    } else if !s.conn.is_autocommit() {
        Err(ImportFailure::before(DbError::NotSupported.into()))
    } else {
        let mut count = ImportCount::new(plan);
        run(s, id, plan, rows, &mut count).map(|()| count.rows()).map_err(|why| {
            let why = match why {
                ImportError::Db(e) => ImportError::Db(s.why(e)),
                why => why,
            };
            // Fails when the library rolled back already.
            let _ = s.conn.execute_batch("ROLLBACK");
            let left = match why {
                ImportError::Db(DbError::WriteUnknown(_)) => Left::Unknown,
                _ => Left::Nothing,
            };
            let mut failure = count.failed(why, left);
            if failure.left == Left::Nothing
                && !matches!(failure.why, ImportError::Db(DbError::FileAstray { .. }))
                && s.conn.is_autocommit()
                && failure.row.is_none()
                && let Some(mut rows) = count.search()
            {
                search(s, id, &mut rows);
                failure.searched(&rows);
            }
            failure
        })
    };
    s.send(DbEvent::Imported { id, result: result.map_err(Box::new) });
    Next::End
}

/// What a statement was refused for, when that is one of its rows ([`ImportCount::refused`]).
fn refusal(e: &rusqlite::Error) -> Option<String> {
    (e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation)).then(|| e.to_string())
}

/// It was refused for a key that is taken: the library names the columns, and never says the value.
fn of_a_key(e: &rusqlite::Error) -> Option<bool> {
    use rusqlite::ffi::{SQLITE_CONSTRAINT_PRIMARYKEY, SQLITE_CONSTRAINT_ROWID, SQLITE_CONSTRAINT_UNIQUE};
    let code = e.sqlite_error().map(|e| e.extended_code);
    let keys = [SQLITE_CONSTRAINT_PRIMARYKEY, SQLITE_CONSTRAINT_ROWID, SQLITE_CONSTRAINT_UNIQUE];
    code.is_some_and(|c| keys.contains(&c)).then_some(false)
}

/// Stops what runs on `conn` once `left` is over, until what it gives is dropped. The library looks for that
/// at every row; at the session's deadline it looks after a thousand steps, which some fifty rows take.
fn stopped_after(conn: &Connection, left: Duration) -> std::io::Result<Sender<()>> {
    let (handle, (goes_on, over)) = (conn.get_interrupt_handle(), channel());
    let watch = move || {
        let mut wait = left;
        // Again and again, as one that comes between two statements stops neither.
        while over.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
            handle.interrupt();
            wait = Duration::from_millis(100);
        }
    };
    std::thread::Builder::new().name("datarig-import-row".into()).spawn(watch)?;
    Ok(goes_on)
}

/// Looks for the row the library refused, once everything is rolled back. The session ends
/// after it: a rollback that is stopped too is made up for as the connection closes.
fn search(s: &Served<'_>, id: u64, search: &mut RowSearch) {
    s.send(DbEvent::ImportSearching { id });
    let Ok(_goes_on) = stopped_after(s.conn, search.left()) else { return };
    while let Some(sql) = search.next().filter(|_| !s.mark.asked() && !s.dropped()) {
        let begun = busy::set(s.conn, search.left().min(IMPORT_LOCK_WAIT));
        let tried = match begun.and_then(|()| s.conn.execute_batch("BEGIN IMMEDIATE")) {
            Err(_) => Tried::Failed,
            Ok(()) => match s.conn.execute(&sql, []) {
                Ok(_) => Tried::Taken,
                Err(e) => refusal(&e).map_or(Tried::Failed, Tried::Refused),
            },
        };
        let _ = s.conn.execute_batch("ROLLBACK");
        search.answer(if s.conn.is_autocommit() { tried } else { Tried::Failed });
    }
}

fn run(
    s: &Served<'_>,
    id: u64,
    plan: &ImportPlan,
    rows: &ImportRows,
    count: &mut ImportCount,
) -> Result<(), ImportError> {
    plan.same_place(&place(s)?)?;
    busy::set(s.conn, IMPORT_LOCK_WAIT).map_err(db_error)?;
    s.in_place()?;
    s.conn.execute_batch("BEGIN IMMEDIATE").map_err(db_error)?;
    let table = &plan.target.table;
    count.still(plan, &meta::structure(s.conn, &table.schema, &table.name)?, &beside(s, table)?)?;
    let stopped = || s.mark.asked() || s.dropped();
    let commit = || rows.commit();
    loop {
        match rows.next_blocking(stopped) {
            Some(ImportBatch::Asked(asked)) => count.asked(&asked, &ask(s.conn, asked.sql())?)?,
            Some(ImportBatch::Rows(statement)) => {
                let changed = s.conn.execute(&count.sending(statement)?.sql, []).map_err(|e| {
                    count.refused(refusal(&e), of_a_key(&e));
                    db_error(e)
                })?;
                if s.conn.is_autocommit() {
                    return Err(ImportError::TransactionGone);
                }
                count.answered(changed as u64, &[])?;
            }
            Some(ImportBatch::End { rows }) => {
                count.end(rows)?;
                s.in_place()?;
                commit()?;
                s.send(DbEvent::ImportCommitting { id, mark: None });
                s.conn.execute_batch("COMMIT").map_err(commit_error)?;
                return match s.hold.astray() {
                    Some(astray) => Err(DbError::FileAstray { astray, committed: true }.into()),
                    None => Ok(()),
                };
            }
            None if stopped() => return Err(DbError::Cancelled.into()),
            None => return Err(ImportError::Source),
        }
    }
}
