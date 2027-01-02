//! The plan action (`sql::plan::mssql::request`): the statement's batch between its option's
//! `ON` and `OFF`, sent as three batches of the driver's own, never the text's.
//!
//! * **The plan** (`SET SHOWPLAN_XML`): the server plans the batch and runs none of it. A batch
//!   with a statement that would act even so (a `SET` of an option, a `USE`) is refused, nothing
//!   sent ([`Refusal::Planned`]).
//! * **With `ANALYZE`** (`SET STATISTICS XML`): the statement runs, inside a transaction of the
//!   driver's own rolled back after it (a savepoint of the user's open one, rolled back to), as
//!   every engine's measured plan. Only one `SELECT`, `INSERT`, `UPDATE`, `DELETE` or `MERGE`
//!   that reads or writes rows is measured ([`Refusal::Measured`]: DDL, a procedure, a
//!   transaction or session statement are refused, nothing sent). A write is first checked in
//!   the catalogue ([`Refusal::NotUndone`]): a table with a trigger that is on (or one its
//!   cascading foreign keys reach) may commit or act outside the transaction, a view, an inline
//!   function or a synonym may write elsewhere, and another database's objects are not checked;
//!   any of them refuses it, nothing sent, as does an account that cannot see the whole
//!   catalogue (without `VIEW DEFINITION` a trigger could be missed). Its result sets are read and dropped but the plan's.
//! * **The end** runs whatever the statement came to (a failure, a cancel: its attention signal
//!   first): the option off, and with `ANALYZE` the rollback. A session where it fails is lost
//!   (its connection closes, and the server rolls back what it left open): a session still
//!   planning would answer every later statement without running it.
//!
//! The answer is the plan's result: one row of one column ([`COLUMN`]) holding the document.

use super::{Item, Ran, Read, info, item, keyword};
use crate::connect::db_error;
use crate::session::{Next, Served, Watched, ends_session};
use datarig_core::driver::{Cell, ColumnMeta, DbError, DbEvent, Outcome};
use datarig_core::sql::ident::mssql::quote_literal;
use datarig_core::sql::plan::mssql::{self as plan, COLUMN, Refusal, Request, Undone};
use std::time::{Duration, Instant};

/// The savepoint a measured statement is rolled back to inside the user's transaction.
const SAVEPOINT: &str = "datarig_analyze";

/// How long the end of the action may take before the session is given up, where nothing is rolled back.
const END_WAIT: Duration = Duration::from_secs(30);

/// How a measured statement is undone: a transaction of the driver's own, or a savepoint of the
/// user's open one.
#[derive(Clone, Copy)]
enum Undo {
    Transaction,
    Savepoint,
}

impl Undo {
    fn begin(self) -> String {
        match self {
            Undo::Transaction => "BEGIN TRANSACTION".to_string(),
            Undo::Savepoint => format!("SAVE TRANSACTION {SAVEPOINT}"),
        }
    }

    /// The rollback, only of what is still there to roll back: the server may have rolled the
    /// transaction back already (a deadlock, `XACT_ABORT`, a batch it ended for an error).
    fn end(self) -> String {
        match self {
            Undo::Transaction => "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION".to_string(),
            Undo::Savepoint => format!("IF XACT_STATE() = 1 ROLLBACK TRANSACTION {SAVEPOINT}"),
        }
    }
}

/// What the statement's batch (or a step before it) came to.
enum Came {
    /// Read to its end: the plan's result (`None`: the server gave none), and its messages.
    Plan(Option<(Vec<ColumnMeta>, Vec<Vec<Cell>>)>, Vec<String>),
    /// Cancelled; its response was stopped.
    Cancelled,
    /// Failed: the server's error (its response read to its end), one that ends the session, or
    /// another once the response was stopped.
    Failed(tiberius::error::Error),
    /// The response could not be stopped: the run's answer, and why the session is lost.
    Lost(DbError, DbError),
}

/// Runs the plan action `req` as statement `index` of run `id` (`last`: the run's answer is
/// its). See the module's docs.
pub(super) async fn run(s: &mut Served, id: u64, index: usize, last: bool, req: Request<'_>) -> Ran {
    let start = Instant::now();
    // Checked first: a refusal sends nothing.
    let refusal = match req.analyze {
        false => plan::plans(req.statement).err(),
        true => match plan::measures(req.statement) {
            Err(r) => Some(r),
            Ok(false) => None,
            Ok(true) => match not_undone(s, req.statement).await {
                Ok(objects) if objects.is_empty() => None,
                Ok(objects) => Some(Refusal::NotUndone(objects)),
                Err(came) => return failed(s, id, req.statement, came).await,
            },
        },
    };
    if let Some(r) = refusal {
        s.io.send(DbEvent::Failed { id, error: DbError::PlanRefused(r), cancelled: false });
        return Ran::Stop(Next::Wait);
    }
    s.io.may_change = req.analyze && !super::plain_read(req.statement);
    s.textsize_before(req.statement);
    let undo = req.analyze.then(|| if s.tx_open() { Undo::Savepoint } else { Undo::Transaction });
    if let Some(u) = undo
        && let Err(e) = exec(s, &u.begin()).await
    {
        let came = broken(s, Read::Failed(e)).await;
        return failed(s, id, req.statement, came).await;
    }
    // From here on the end runs, whatever comes, unless the session is lost.
    let option = if req.analyze { "STATISTICS XML" } else { "SHOWPLAN_XML" };
    let came = match exec(s, &format!("SET {option} ON")).await {
        Ok(()) => planned(s, req.statement).await,
        Err(e) => broken(s, Read::Failed(e)).await,
    };
    match &came {
        Came::Lost(..) => return failed(s, id, req.statement, came).await,
        Came::Failed(e) if ends_session(e) => return failed(s, id, req.statement, came).await,
        Came::Plan(..) | Came::Cancelled | Came::Failed(_) => {}
    }
    // `SHOWPLAN_XML OFF` alone in its batch (the server takes it no other way); `STATISTICS XML
    // OFF` with the rollback.
    let ended = match undo {
        None => match tokio::time::timeout(END_WAIT, exec(s, &format!("SET {option} OFF"))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(db_error(&e)),
            Err(_) => Err(DbError::NoAnswer(END_WAIT)),
        },
        Some(u) => s.undo(&format!("SET {option} OFF; {}", u.end())).await,
    };
    if let Err(reason) = ended {
        let answer = match came {
            Came::Plan(..) => reason.clone(),
            Came::Cancelled => DbError::Cancelled,
            Came::Failed(e) => db_error(&e),
            Came::Lost(answer, _) => answer,
        };
        return failed(s, id, req.statement, Came::Lost(answer, reason)).await;
    }
    let (result, messages) = match came {
        Came::Plan(result, messages) => (result, messages),
        other => return failed(s, id, req.statement, other).await,
    };
    s.tx_after(id);
    if let Some(info) = info(messages, 0) {
        s.io.send(DbEvent::Info { id, index, info });
    }
    let elapsed = start.elapsed();
    let outcome = || Outcome::Command(keyword(req.statement));
    match (result, last) {
        (Some((columns, rows)), true) => {
            s.io.send(DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed });
        }
        (Some((columns, rows)), false) => {
            s.io.send(DbEvent::StepRows { id, index, columns: Some(columns), rows, more: false });
            s.io.send(DbEvent::Finished { id, index, outcome: outcome(), elapsed });
        }
        (None, true) => s.io.send(DbEvent::Done { id, outcome: outcome(), elapsed }),
        (None, false) => s.io.send(DbEvent::Finished { id, index, outcome: outcome(), elapsed }),
    }
    Ran::Went
}

/// The run of statement `sql` failed as `came` says: its answer, with the transaction as the
/// server has it now; the session lost when the error ends it or a response could not be
/// stopped.
async fn failed(s: &mut Served, id: u64, sql: &str, came: Came) -> Ran {
    let answered = match came {
        Came::Failed(e) if matches!(e, tiberius::error::Error::Server(_)) || ends_session(&e) => {
            s.failed(id, &e, sql).await
        }
        Came::Failed(e) => answer_after_stop(s, id, db_error(&e), false).await,
        Came::Cancelled => answer_after_stop(s, id, DbError::Cancelled, true).await,
        Came::Plan(..) => answer_after_stop(s, id, DbError::NoResult, false).await,
        Came::Lost(answer, reason) => {
            let cancelled = matches!(answer, DbError::Cancelled);
            s.io.send(DbEvent::Failed { id, error: answer, cancelled });
            s.io.send(DbEvent::Lost { error: reason });
            None
        }
    };
    Ran::Stop(if answered.is_some() { Next::Wait } else { Next::End })
}

/// The run's answer `error` once its response was stopped and the option is off, then the
/// transaction as the server has it.
async fn answer_after_stop(s: &mut Served, id: u64, error: DbError, cancelled: bool) -> Option<()> {
    s.io.send(DbEvent::Failed { id, error, cancelled });
    match s.settle(id).await {
        Ok(()) => Some(()),
        Err(reason) => {
            s.io.send(DbEvent::Lost { error: reason });
            None
        }
    }
}

/// A response that did not come to its end (`read`: cancelled, or failed): stopped where it is
/// (the attention signal alone: nothing is asked while the option may be on) unless the server's
/// error ended it already or the session is gone.
async fn broken(s: &mut Served, read: Read<std::convert::Infallible>) -> Came {
    match read {
        Read::Stopped => match s.attend().await {
            Ok(()) => Came::Cancelled,
            Err(reason) => Came::Lost(DbError::Cancelled, reason),
        },
        Read::Failed(e) if matches!(e, tiberius::error::Error::Server(_)) || ends_session(&e) => Came::Failed(e),
        Read::Failed(e) => match s.attend().await {
            Ok(()) => Came::Failed(e),
            Err(reason) => Came::Lost(db_error(&e), reason),
        },
        Read::Got(never) => match never {},
    }
}

/// Runs `sql`, a statement of the driver's own, to its end.
async fn exec(s: &mut Served, sql: &str) -> Result<(), tiberius::error::Error> {
    s.conn.simple_query(sql).await?.into_results().await.map(drop)
}

/// The statement's batch, read to its end: the plan's result kept, every other result set
/// dropped. A cancel stops the response (the attention signal, read to its acknowledgement).
async fn planned(s: &mut Served, sql: &str) -> Came {
    match read_plan(s, sql).await {
        Ok(came) => came,
        Err(read) => broken(s, read).await,
    }
}

/// The response of `sql`: its first result set of the plan's column ([`COLUMN`]), the others
/// read and dropped.
async fn read_plan(s: &mut Served, sql: &str) -> Result<Came, Read<std::convert::Infallible>> {
    let mut stream = match s.io.watched(s.conn.simple_query_unlimited(sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Read::Failed(e)),
        Watched::Stopped => return Err(Read::Stopped),
    };
    let mut result: Option<(Vec<ColumnMeta>, Vec<Vec<Cell>>)> = None;
    let mut keep = false;
    loop {
        match item(&s.io, &mut stream).await {
            Read::Got(Item::Set(columns)) => {
                keep = result.is_none() && columns.len() == 1 && columns[0].name == COLUMN;
                if keep {
                    result = Some((columns, Vec::new()));
                }
            }
            Read::Got(Item::Row(row)) => {
                if keep && let Some((_, rows)) = result.as_mut() {
                    rows.push(row);
                }
            }
            Read::Got(Item::End) => return Ok(Came::Plan(result, stream.take_messages())),
            Read::Stopped => return Err(Read::Stopped),
            Read::Failed(e) => return Err(Read::Failed(e)),
        }
    }
}

/// What a measured write would change that a rollback may not undo, from the catalogue: the
/// objects `sql` names, looked up as the server does ([`plan::names`]).
async fn not_undone(s: &mut Served, sql: &str) -> Result<Vec<(String, Undone)>, Came> {
    let (names, other) = plan::names(sql);
    if !other.is_empty() {
        return Ok(other.into_iter().map(|n| (n, Undone::OtherDatabase)).collect());
    }
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let rows = match catalogue(s, &not_undone_sql(&names)).await {
        Ok(rows) => rows,
        Err(read) => return Err(broken(s, read).await),
    };
    let why = |k: &str| match k {
        "V" => Undone::View,
        "S" => Undone::Synonym,
        "H" => Undone::Hidden,
        _ => Undone::Trigger,
    };
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let mut r = r.into_iter();
            let (name, kind) = (r.next()??, r.next()??);
            Some((name, why(&kind)))
        })
        .collect())
}

/// The catalogue's answer for the objects `names` (`[schema].[name]` or `[name]`): each one a
/// view, an inline function or an external table names (`V`), a synonym (`S`), and each table
/// with a trigger that is on (`T`) among the tables named and those their cascading foreign
/// keys reach; the database itself (`H`) when the account cannot see all of its catalogue (no
/// `VIEW DEFINITION`: a trigger or a foreign key of a table it has no permission on is not
/// listed to it).
pub(crate) fn not_undone_sql(names: &[String]) -> String {
    let values: Vec<String> = names.iter().map(|n| format!("({})", quote_literal(n))).collect();
    format!(
        "WITH named AS (SELECT DISTINCT o.object_id, o.type FROM (VALUES {}) AS v(n) \
         JOIN sys.objects AS o ON o.object_id = OBJECT_ID(v.n)), \
         reached AS (SELECT object_id FROM named WHERE type = 'U' UNION ALL \
         SELECT fk.parent_object_id FROM sys.foreign_keys AS fk JOIN reached AS r ON fk.referenced_object_id = r.object_id \
         WHERE fk.parent_object_id <> fk.referenced_object_id \
         AND (fk.delete_referential_action <> 0 OR fk.update_referential_action <> 0)) \
         SELECT QUOTENAME(OBJECT_SCHEMA_NAME(t.parent_id)) + N'.' + QUOTENAME(OBJECT_NAME(t.parent_id)), N'T' \
         FROM sys.triggers AS t WHERE t.parent_class = 1 AND t.is_disabled = 0 \
         AND t.parent_id IN (SELECT object_id FROM reached) \
         UNION SELECT QUOTENAME(SCHEMA_NAME(o.schema_id)) + N'.' + QUOTENAME(o.name), \
         CASE WHEN o.type = 'SN' THEN N'S' ELSE N'V' END \
         FROM named AS n JOIN sys.objects AS o ON o.object_id = n.object_id WHERE n.type IN ('V', 'SN', 'IF', 'ET') \
         UNION SELECT QUOTENAME(DB_NAME()), N'H' \
         WHERE ISNULL(HAS_PERMS_BY_NAME(DB_NAME(), N'DATABASE', N'VIEW DEFINITION'), 0) = 0 \
         ORDER BY 1 OPTION (MAXRECURSION 100)",
        values.join(", ")
    )
}

/// Every row of `sql`'s first result set, read to its end.
async fn catalogue(s: &mut Served, sql: &str) -> Result<Vec<Vec<Cell>>, Read<std::convert::Infallible>> {
    let mut stream = match s.io.watched(s.conn.simple_query_unlimited(sql)).await {
        Watched::Done(Ok(stream)) => stream,
        Watched::Done(Err(e)) => return Err(Read::Failed(e)),
        Watched::Stopped => return Err(Read::Stopped),
    };
    let (mut rows, mut sets) = (Vec::new(), 0);
    loop {
        match item(&s.io, &mut stream).await {
            Read::Got(Item::Set(_)) => sets += 1,
            Read::Got(Item::Row(row)) if sets == 1 => rows.push(row),
            Read::Got(Item::Row(_)) => {}
            Read::Got(Item::End) => return Ok(rows),
            Read::Stopped => return Err(Read::Stopped),
            Read::Failed(e) => return Err(Read::Failed(e)),
        }
    }
}
