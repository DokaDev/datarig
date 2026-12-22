//! `DbCommand::PrepareImport` and `DbCommand::Import`: the rows of a file into a table, in one
//! transaction. Every error ends it on the server (`XACT_ABORT ON`), and the next `INSERT` would
//! then stay on its own: each statement runs only while the transaction is there (`IF @@TRANCOUNT
//! = 1`), and gives no count otherwise. The table is read again after the first statement, whose
//! lock keeps other sessions from changing it up to the commit. Whatever the end, `IDENTITY_INSERT`
//! is set off again and the session ends.

use crate::connect::{Conn, db_error};
use crate::meta::structure::structure;
use crate::query::{Item, Read, item};
use crate::session::{Io, Next, Served, Watched, ends_session};
use crate::values;
use datarig_core::driver::{
    ColumnMeta, DbError, DbEvent, EditFormat, IMPORT_LOCK_WAIT, ImportBatch, ImportCount, ImportError, ImportFacts,
    ImportFailure, ImportPlan, ImportRows, Left,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::Target;
use datarig_core::sql::dialect::Dialect;
use tiberius::error::Error;

/// Answers `PrepareImport` `id` for `table`.
pub(crate) async fn prepare(s: &mut Served, id: u64, table: &TableRef) -> Next {
    if s.read_only || s.tx_open() {
        let error = if s.read_only { DbError::ReadWriteRefused } else { DbError::NotSupported };
        s.io.send(DbEvent::ImportPrepared { id, result: Err(error) });
        return Next::Wait;
    }
    let result = facts(&mut s.conn, table).await.map(Box::new);
    s.io.send(DbEvent::ImportPrepared { id, result });
    Next::Wait
}

async fn facts(conn: &mut Conn, table: &TableRef) -> Result<ImportFacts, DbError> {
    let structure = structure(conn, &table.schema, &table.name).await?;
    let read = Target::read(table, &structure, &*format(EditFormat::Mssql));
    let columns = columns(conn, &read).await.map_err(|e| db_error(&e))?;
    let [database, user] = names(conn).await.map_err(|e| db_error(&e))?;
    Ok(ImportFacts {
        structure,
        columns,
        format: EditFormat::Mssql,
        dialect: Dialect::Mssql,
        database,
        most_bytes: None,
        no_rollback: None,
        user: Some(user),
        time_zone: None,
    })
}

/// The columns of the read `sql`, whose rows are dropped.
async fn columns(conn: &mut Conn, sql: &str) -> Result<Vec<ColumnMeta>, Error> {
    let mut stream = conn.simple_query(sql).await?;
    let columns = stream.columns().await?.map(|c| values::columns(c, false)).unwrap_or_default();
    stream.into_results().await?;
    Ok(columns)
}

/// The session's database, and who it is there.
async fn names(conn: &mut Conn) -> Result<[String; 2], Error> {
    let row = conn.simple_query("SELECT DB_NAME(), USER_NAME()").await?.into_row().await?;
    let get = |i: usize| row.as_ref().and_then(|r| r.try_get::<&str, _>(i).ok().flatten()).unwrap_or_default();
    Ok([get(0).to_string(), get(1).to_string()])
}

/// Why an import stopped, and how the session is.
struct Stopped {
    why: ImportError,
    /// The response of the statement is not at its end.
    halt: bool,
    /// The connection is of no more use.
    lost: bool,
    /// The commit was sent, and not answered.
    unknown: bool,
}

impl From<ImportError> for Stopped {
    fn from(why: ImportError) -> Self {
        Self { why, halt: false, lost: false, unknown: false }
    }
}

impl From<DbError> for Stopped {
    fn from(e: DbError) -> Self {
        ImportError::from(e).into()
    }
}

impl From<Error> for Stopped {
    fn from(e: Error) -> Self {
        // The server's error ends its response; any other leaves it where it stopped.
        let halt = !matches!(e, Error::Server(_));
        Self { halt, lost: ends_session(&e), ..db_error(&e).into() }
    }
}

/// Runs `sql`, a batch of the driver's own that returns no rows.
async fn batch(conn: &mut Conn, sql: &str) -> Result<(), Error> {
    conn.simple_query(sql).await?.into_results().await.map(drop)
}

/// Answers `Import` `id`, and ends the session.
pub(crate) async fn import(s: &mut Served, id: u64, plan: &ImportPlan, rows: &ImportRows) -> Next {
    let answer = |s: &Served, result: Result<u64, ImportFailure>| {
        s.io.send(DbEvent::Imported { id, result: result.map_err(Box::new) });
        Next::End
    };
    if s.read_only || s.tx_open() {
        let error = if s.read_only { DbError::ReadWriteRefused } else { DbError::NotSupported };
        return answer(s, Err(ImportFailure::before(error.into())));
    }
    let numbered = plan.numbers().then(|| format(EditFormat::Mssql).table(&plan.target.table));
    let mut count = ImportCount::default();
    let stopped = match run(s, plan, rows, numbered.as_deref(), &mut count).await {
        Ok(()) => return answer(s, Ok(count.rows())),
        Err(stopped) => stopped,
    };
    // A session that cannot be asked ends as its connection closes: the server rolls back.
    if !stopped.lost && (!stopped.halt || s.attend().await.is_ok()) {
        let off = numbered.map(|t| format!("; SET IDENTITY_INSERT {t} OFF")).unwrap_or_default();
        let _ = batch(&mut s.conn, &format!("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION{off}")).await;
    }
    let left = if stopped.unknown { Left::Unknown } else { Left::Nothing };
    answer(s, Err(count.failed(stopped.why, left)))
}

async fn run(
    s: &mut Served,
    plan: &ImportPlan,
    rows: &ImportRows,
    numbered: Option<&str>,
    count: &mut ImportCount,
) -> Result<(), Stopped> {
    // `ROWCOUNT` would cut a statement's rows; without `ANSI_WARNINGS` a text too long is cut.
    let start = format!(
        "SET XACT_ABORT ON; SET ANSI_WARNINGS ON; SET NOCOUNT OFF; SET ROWCOUNT 0; SET IMPLICIT_TRANSACTIONS OFF; \
         SET LOCK_TIMEOUT {}; BEGIN TRANSACTION",
        IMPORT_LOCK_WAIT.as_millis()
    );
    batch(&mut s.conn, &start).await?;
    let [database, _] = names(&mut s.conn).await?;
    plan.same_place(&database, EditFormat::Mssql, Dialect::Mssql)?;
    if let Some(t) = numbered {
        batch(&mut s.conn, &format!("SET IDENTITY_INSERT {t} ON")).await?;
    }
    let mut looked = false;
    loop {
        match rows.next(|| s.io.stopping()).await {
            Some(ImportBatch::Rows(statement)) => {
                count.sending(&statement);
                let counts = counts(&mut s.conn, &s.io, &format!("IF @@TRANCOUNT = 1 {}", statement.sql)).await?;
                // No count: the statement did not run.
                if counts.is_empty() {
                    return Err(ImportError::TransactionGone.into());
                }
                count.answered(&statement, counts.iter().sum(), &[])?;
                if !looked {
                    looked = true;
                    let table = &plan.target.table;
                    plan.still(&structure(&mut s.conn, &table.schema, &table.name).await?)?;
                }
            }
            Some(ImportBatch::End { rows }) => {
                count.end(rows)?;
                return batch(&mut s.conn, "COMMIT TRANSACTION").await.map_err(|e| {
                    let unknown = ends_session(&e);
                    let mut stopped = Stopped::from(e);
                    if unknown {
                        (stopped.unknown, stopped.why) = (true, DbError::CommitUnknown.into());
                    }
                    stopped
                });
            }
            None if s.io.stopping() => return Err(DbError::Cancelled.into()),
            None => return Err(ImportError::Source.into()),
        }
    }
}

/// Runs `sql`, unless the import is stopped first: the counts the server gave.
async fn counts(conn: &mut Conn, io: &Io, sql: &str) -> Result<Vec<u64>, Stopped> {
    let cancelled = || Stopped { halt: true, ..DbError::Cancelled.into() };
    let mut stream = match io.watched(conn.simple_query(sql)).await {
        Watched::Done(stream) => stream?,
        Watched::Stopped => return Err(cancelled()),
    };
    loop {
        match item(io, &mut stream).await {
            Read::Got(Item::End) => return Ok(stream.take_counts()),
            Read::Got(_) => {}
            Read::Stopped => return Err(cancelled()),
            Read::Failed(e) => return Err(e.into()),
        }
    }
}
