//! `DbCommand::PrepareImport` and `DbCommand::Import`: the rows of a file into a table, in one
//! transaction. Every error ends it on the server (`XACT_ABORT ON`), and the next `INSERT` would
//! then stay on its own: each statement runs only while the transaction is there (`IF @@TRANCOUNT
//! = 1`), and gives no count otherwise. The table is read again after the first statement, whose
//! lock keeps other sessions from changing it up to the commit; an import that asks which rows are there takes that
//! lock, and reads the table, before it asks ([`locked`]). Whatever the end, `IDENTITY_INSERT`
//! is set off again and the session ends.

use crate::connect::{self, Conn, db_error};
use crate::engine::{DIALECT, EDIT};
use crate::meta::structure::structure;
use crate::query::{Item, Read, item};
use crate::session::{Io, Next, Served, Watched, ends_session};
use crate::values;
use datarig_core::driver::{
    Beside, ColumnMeta, DbError, DbEvent, IMPORT_LOCK_WAIT, ImportBatch, ImportCount, ImportError, ImportFacts,
    ImportFailure, ImportPlace, ImportPlan, ImportRows, KeyQuestions, Left, RowSearch, Tried,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::Target;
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
    let wait = format!("SET LOCK_TIMEOUT {}", IMPORT_LOCK_WAIT.as_millis());
    batch(conn, &wait).await.map_err(|e| db_error(&e))?;
    let structure = structure(conn, &table.schema, &table.name).await?;
    let read = Target::read(table, &structure, &*format(EDIT));
    let columns = columns(conn, &read).await.map_err(|e| db_error(&e))?;
    let place = place(conn).await.map_err(|e| db_error(&e))?;
    let beside = beside(conn, table).await.map_err(|e| db_error(&e))?;
    Ok(ImportFacts { structure, columns, place, no_rollback: None, beside })
}

/// Which table `table` is: its id, and when it was made; and whether a check, a computed column or a default of it calls a
/// function of a schema, as every one that is not the server's own is named (`[dbo].[f](…)`): no column has a name of
/// two parts there. A sequence has one, too.
async fn beside(conn: &mut Conn, table: &TableRef) -> Result<Beside, Error> {
    let sql = "SELECT CONCAT(object_id, ' ', CONVERT(nvarchar(40), create_date, 126)), \
               CASE WHEN EXISTS (SELECT 1 FROM (\
               SELECT definition FROM sys.check_constraints WHERE parent_object_id = o.object_id \
               UNION ALL SELECT definition FROM sys.computed_columns WHERE object_id = o.object_id \
               UNION ALL SELECT definition FROM sys.default_constraints WHERE parent_object_id = o.object_id) c \
               WHERE c.definition IS NULL OR (CHARINDEX(N'].[', c.definition) > 0 \
               AND c.definition NOT LIKE N'(NEXT VALUE FOR %')) THEN 1 ELSE 0 END \
               FROM sys.objects o WHERE object_id = OBJECT_ID(@P1)";
    let name = format(EDIT).table(table);
    let row = conn.query(sql, &[&name]).await?.into_row().await?;
    let which = row.as_ref().and_then(|r| r.try_get::<&str, _>(0).ok().flatten()).map(str::to_string);
    let checks_call = row.as_ref().and_then(|r| r.try_get::<i32, _>(1).ok().flatten()) != Some(0);
    Ok(Beside { which, checks_call, ..Beside::default() })
}

/// The columns of the read `sql`, whose rows are dropped.
async fn columns(conn: &mut Conn, sql: &str) -> Result<Vec<ColumnMeta>, Error> {
    let mut stream = conn.simple_query(sql).await?;
    let columns = stream.columns().await?.map(|c| values::columns(c, false)).unwrap_or_default();
    stream.into_results().await?;
    Ok(columns)
}

/// The session's database, and who it is there. The server has one time zone, its own.
async fn place(conn: &mut Conn) -> Result<ImportPlace, Error> {
    let row = conn.simple_query("SELECT DB_NAME(), USER_NAME()").await?.into_row().await?;
    let get = |i: usize| row.as_ref().and_then(|r| r.try_get::<&str, _>(i).ok().flatten()).unwrap_or_default();
    Ok(ImportPlace {
        format: EDIT,
        dialect: DIALECT,
        database: get(0).to_string(),
        most_bytes: None,
        user: Some(get(1).to_string()),
        time_zone: None,
        zero_dates: Default::default(),
    })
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
    /// [`refusal`].
    refused: Option<String>,
}

impl From<ImportError> for Stopped {
    fn from(why: ImportError) -> Self {
        Self { why, halt: false, lost: false, unknown: false, refused: None }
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
        Self { halt, lost: ends_session(&e), refused: refusal(&e), ..db_error(&e).into() }
    }
}

/// Runs `sql`, a batch of the driver's own that returns no rows.
async fn batch(conn: &mut Conn, sql: &str) -> Result<(), Error> {
    conn.simple_query(sql).await?.into_results().await.map(drop)
}

/// The options of an import's session. `ROWCOUNT` would cut a statement's rows; without `ANSI_WARNINGS` a text too long
/// is cut.
fn options() -> String {
    format!(
        "SET XACT_ABORT ON; SET ANSI_WARNINGS ON; SET NOCOUNT OFF; SET ROWCOUNT 0; SET IMPLICIT_TRANSACTIONS OFF; \
         SET LOCK_TIMEOUT {}",
        IMPORT_LOCK_WAIT.as_millis()
    )
}

/// The read of no row that takes the lock on a table an `INSERT` takes, up to the transaction's end: it keeps other
/// sessions from changing what the table is, and from none of its rows.
fn locked(table: &TableRef) -> String {
    format!("SELECT TOP (0) 1 FROM {} WITH (ROWLOCK, UPDLOCK, HOLDLOCK)", format(EDIT).table(table))
}

/// Answers `AskKeys` `id`, and ends the session. Each question is a statement of its own, which waits for the rows that
/// another session has not committed.
pub(crate) async fn ask_keys(s: &mut Served, id: u64, plan: &ImportPlan, questions: &KeyQuestions) -> Next {
    let result = if s.read_only || s.tx_open() {
        let error = if s.read_only { DbError::ReadWriteRefused } else { DbError::NotSupported };
        Err(ImportFailure::before(error.into()))
    } else {
        let ran = ask_each(s, plan, questions).await;
        ran.map_err(|e| ImportFailure { lost: e.lost, ..ImportFailure::before(e.why) })
    };
    s.io.send(DbEvent::KeysAsked { id, result: result.map_err(Box::new) });
    Next::End
}

async fn ask_each(s: &mut Served, plan: &ImportPlan, questions: &KeyQuestions) -> Result<(), Stopped> {
    batch(&mut s.conn, &options()).await?;
    plan.same_place(&place(&mut s.conn).await?)?;
    while let Some(question) = questions.next(|| s.io.stopping()).await {
        let mut answers = Vec::new();
        for sql in &question.rows.sql {
            answers.extend(read_all(&mut s.conn, &s.io, sql).await?.0);
        }
        question.answered(&answers)?;
    }
    if s.io.stopping() { Err(DbError::Cancelled.into()) } else { Ok(()) }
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
    let numbered = plan.numbers().then(|| format(EDIT).table(&plan.target.table));
    let mut count = ImportCount::new(plan);
    let stopped = match run(s, id, plan, rows, numbered.as_deref(), &mut count).await {
        Ok(()) => return answer(s, Ok(count.rows())),
        Err(stopped) => stopped,
    };
    // A session that cannot be asked ends as its connection closes: the server rolls back.
    let mut asks = !stopped.lost && (!stopped.halt || s.attend().await.is_ok());
    let undone = asks && connect::end(&mut s.conn, UNDO).await.is_ok();
    // The first statement was refused, and the table is read only after it.
    if undone && count.unread() {
        let table = &plan.target.table;
        if let (Ok(read), Ok(beside)) =
            (structure(&mut s.conn, &table.schema, &table.name).await, beside(&mut s.conn, table).await)
        {
            // Another table by now is not searched.
            let _ = count.still(plan, &read, &beside);
        }
    }
    let left = if stopped.unknown { Left::Unknown } else { Left::Nothing };
    let mut failure = ImportFailure { lost: stopped.lost, ..count.failed(stopped.why, left) };
    if undone
        && failure.row.is_none()
        && failure.left == Left::Nothing
        && let Some(mut search) = count.search()
    {
        s.io.send(DbEvent::ImportSearching { id });
        asks = searched(s, &mut search).await;
        failure.searched(&search);
    }
    if let Some(t) = numbered.filter(|_| asks) {
        let _ = connect::end(&mut s.conn, &format!("{UNDO}; SET IDENTITY_INSERT {t} OFF")).await;
    }
    answer(s, Err(failure))
}

/// Rolls back, when the server did not yet.
const UNDO: &str = "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION";

/// The errors that one row is refused for: a constraint, NULL, a value, a key that is taken.
const OF_A_ROW: [u32; 16] = [220, 232, 241, 242, 245, 295, 515, 547, 2601, 2627, 2628, 8114, 8115, 8152, 8169, 9803];

/// What a statement was refused for, when that is one of its rows ([`ImportCount::refused`]).
fn refusal(e: &Error) -> Option<String> {
    match e {
        Error::Server(t) if OF_A_ROW.contains(&t.code()) => Some(format!("{} {}", t.code(), t.message())),
        _ => None,
    }
}

/// The words `refused` ([`refusal`]) are for a key that is taken, whose value they have whole.
fn of_a_key(refused: Option<&str>) -> Option<bool> {
    refused.is_some_and(|words| ["2601 ", "2627 "].iter().any(|code| words.starts_with(code))).then_some(true)
}

/// Looks for the row the server refused. `false`: the connection is of no more use, and the server rolls
/// back as it closes.
async fn searched(s: &mut Served, search: &mut RowSearch) -> bool {
    while let Some(sql) = search.next() {
        // An error ends the transaction and the batch (`XACT_ABORT`), so nothing of it stays either way.
        let sql = format!("{UNDO}; BEGIN TRANSACTION; {sql}; ROLLBACK TRANSACTION");
        let attempt = tokio::time::timeout(search.left(), counts(&mut s.conn, &s.io, &sql)).await;
        let (tried, halt, lost) = match attempt {
            Ok(Ok(_)) => (Tried::Taken, false, false),
            Ok(Err(Stopped { refused, halt, lost, .. })) => (refused.map_or(Tried::Failed, Tried::Refused), halt, lost),
            Err(_) => (Tried::Failed, true, true),
        };
        search.answer(tried);
        if lost || (halt && s.attend().await.is_err()) {
            return false;
        }
    }
    true
}

async fn run(
    s: &mut Served,
    id: u64,
    plan: &ImportPlan,
    rows: &ImportRows,
    numbered: Option<&str>,
    count: &mut ImportCount,
) -> Result<(), Stopped> {
    batch(&mut s.conn, &format!("{}; BEGIN TRANSACTION", options())).await?;
    plan.same_place(&place(&mut s.conn).await?)?;
    if let Some(t) = numbered {
        batch(&mut s.conn, &format!("SET IDENTITY_INSERT {t} ON")).await?;
    }
    let commit = || rows.commit();
    let table = &plan.target.table;
    let mut looked = plan.key.is_some();
    if looked {
        batch(&mut s.conn, &locked(table)).await?;
        let read = structure(&mut s.conn, &table.schema, &table.name).await?;
        count.still(plan, &read, &beside(&mut s.conn, table).await?)?;
    }
    loop {
        match rows.next(|| s.io.stopping()).await {
            Some(ImportBatch::Asked(asked)) => {
                let mut answers = Vec::new();
                for sql in asked.sql() {
                    answers.extend(read_all(&mut s.conn, &s.io, &format!("IF @@TRANCOUNT = 1 {sql}")).await?.0);
                }
                // No answer: the statement did not run.
                if answers.is_empty() {
                    return Err(ImportError::TransactionGone.into());
                }
                count.asked(&asked, &answers)?;
            }
            Some(ImportBatch::Rows(statement)) => {
                let sql = format!("IF @@TRANCOUNT = 1 {}", count.sending(statement)?.sql);
                let counts = counts(&mut s.conn, &s.io, &sql).await;
                let counts =
                    counts.inspect_err(|e| count.refused(e.refused.clone(), of_a_key(e.refused.as_deref())))?;
                // No count: the statement did not run.
                if counts.is_empty() {
                    return Err(ImportError::TransactionGone.into());
                }
                count.answered(counts.iter().sum(), &[])?;
                if !looked {
                    looked = true;
                    let read = structure(&mut s.conn, &table.schema, &table.name).await?;
                    count.still(plan, &read, &beside(&mut s.conn, table).await?)?;
                }
            }
            Some(ImportBatch::End { rows }) => {
                count.end(rows)?;
                commit()?;
                s.io.send(DbEvent::ImportCommitting { id, mark: None });
                return connect::end(&mut s.conn, "COMMIT TRANSACTION").await.map_err(|e| {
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
    read_all(conn, io, sql).await.map(|(_, counts)| counts)
}

/// Runs `sql`, unless it is stopped first: its rows as texts, and the counts the server gave.
async fn read_all(conn: &mut Conn, io: &Io, sql: &str) -> Result<(Vec<Vec<Option<String>>>, Vec<u64>), Stopped> {
    let mut rows = Vec::new();
    let cancelled = || Stopped { halt: true, ..DbError::Cancelled.into() };
    let mut stream = match io.watched(conn.simple_query_unlimited(sql)).await {
        Watched::Done(stream) => stream?,
        Watched::Stopped => return Err(cancelled()),
    };
    loop {
        match item(io, &mut stream).await {
            Read::Got(Item::End) => return Ok((rows, stream.take_counts())),
            Read::Got(Item::Row(row)) => rows.push(row),
            Read::Got(Item::Set(_)) => {}
            Read::Stopped => return Err(cancelled()),
            Read::Failed(e) => return Err(e.into()),
        }
    }
}
