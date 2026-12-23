//! `DbCommand::PrepareImport` and `DbCommand::Import`: the rows of a file into a table, in one
//! transaction that holds the file's write lock from its start (`BEGIN IMMEDIATE`). The table is
//! read again right after it, so nothing changes it between that read and the commit. The first
//! statement that fails, or counts other rows than it has (a trigger's `RAISE(IGNORE)`), ends the
//! import, and so does a transaction the library ended itself (`RAISE(ROLLBACK)`): what is sent
//! after that would stay on its own. Whatever the end, the session ends too, and closing its
//! connection rolls back what is open.

use crate::engine::{DIALECT, EDIT};
use crate::errors::db_error;
use crate::meta;
use crate::session::{Next, Served};
use crate::values;
use datarig_core::driver::{
    Beside, DbError, DbEvent, IMPORT_LOCK_WAIT, ImportBatch, ImportCount, ImportError, ImportFacts, ImportFailure,
    ImportPlace, ImportPlan, ImportRows, Left,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::Target;
use rusqlite::OptionalExtension;
use rusqlite::limits::Limit;

/// Answers `PrepareImport` `id` for `table`.
pub(crate) fn prepare(s: &mut Served<'_>, id: u64, table: &TableRef) -> Next {
    let result = if s.read_only { Err(DbError::ReadWriteRefused) } else { facts(s, table).map(Box::new) };
    s.send(DbEvent::ImportPrepared { id, result });
    Next::Wait
}

fn facts(s: &Served<'_>, table: &TableRef) -> Result<ImportFacts, DbError> {
    s.conn.busy_timeout(IMPORT_LOCK_WAIT).map_err(db_error)?;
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
    })
}

/// Answers `Import` `id`, and ends the session.
pub(crate) fn import(s: &mut Served<'_>, id: u64, plan: &ImportPlan, rows: &ImportRows) -> Next {
    let result = if s.read_only {
        Err(ImportFailure::before(DbError::ReadWriteRefused.into()))
    } else if !s.conn.is_autocommit() {
        Err(ImportFailure::before(DbError::NotSupported.into()))
    } else {
        let mut count = ImportCount::default();
        run(s, id, plan, rows, &mut count).map(|()| count.rows()).map_err(|why| {
            // Fails when the library rolled back already.
            let _ = s.conn.execute_batch("ROLLBACK");
            count.failed(why, Left::Nothing)
        })
    };
    s.send(DbEvent::Imported { id, result: result.map_err(Box::new) });
    Next::End
}

fn run(
    s: &Served<'_>,
    id: u64,
    plan: &ImportPlan,
    rows: &ImportRows,
    count: &mut ImportCount,
) -> Result<(), ImportError> {
    plan.same_place(&place(s)?)?;
    s.conn.busy_timeout(IMPORT_LOCK_WAIT).map_err(db_error)?;
    s.conn.execute_batch("BEGIN IMMEDIATE").map_err(db_error)?;
    let table = &plan.target.table;
    plan.still(&meta::structure(s.conn, &table.schema, &table.name)?, &beside(s, table)?)?;
    let stopped = || s.mark.asked() || s.dropped();
    let commit = || rows.commit();
    loop {
        match rows.next_blocking(stopped) {
            Some(ImportBatch::Rows(statement)) => {
                count.sending(&statement);
                let changed = s.conn.execute(&statement.sql, []).map_err(db_error)?;
                if s.conn.is_autocommit() {
                    return Err(ImportError::TransactionGone);
                }
                count.answered(&statement, changed as u64, &[])?;
            }
            Some(ImportBatch::End { rows }) => {
                count.end(rows)?;
                commit()?;
                s.send(DbEvent::ImportCommitting { id, mark: None });
                return s.conn.execute_batch("COMMIT").map_err(|e| db_error(e).into());
            }
            None if stopped() => return Err(DbError::Cancelled.into()),
            None => return Err(ImportError::Source),
        }
    }
}
