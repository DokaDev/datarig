//! `DbCommand::PrepareImport` and `DbCommand::Import`: the rows of a file into a table, in one
//! transaction. It locks the table first, and a partitioned one with its partitions (`ROW
//! EXCLUSIVE`: what an `INSERT` takes, and enough to keep `ALTER TABLE`, `CREATE TRIGGER` and
//! `CREATE RULE` away up to the commit; [`lock_as_insert`] for a user who may fill some of its columns
//! only), and reads what it is after that, before any row is
//! sent. The statements go as simple queries, whose answer is the server's own text of the values
//! it is asked for: a value it alone can judge is compared with the text that was sent. Dates are
//! written in ISO for that. Everything set is `SET LOCAL`, so a pooler's server connection keeps
//! nothing of it. Whatever the end, the session ends too.

use super::{BEGIN_OWN_READ, Closed, Env, Link, Tx, columns_of, end_own, formats_of};
use crate::connect::{db_error, is_cancel};
use crate::engine::{DIALECT, EDIT};
use crate::meta::{READ_NAMES_AS_CATALOGUE, read, structure};
use crate::route::Held;
use datarig_core::driver::structure::RelationKind;
use datarig_core::driver::{
    Beside, DbError, DbEvent, IMPORT_LOCK_WAIT, ImportBatch, ImportCount, ImportError, ImportFacts, ImportFailure,
    ImportPlace, ImportPlan, ImportRows, KeyQuestions, Left, PartitionTrigger, RowSearch, Tried,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::Target;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, Error, Row, SimpleQueryMessage};

/// How the server writes dates and intervals while the rows go in.
const STYLES: &str = "SET LOCAL DateStyle = 'ISO'; SET LOCAL IntervalStyle = 'postgres'";

/// Whether it still does: code of a trigger may have changed it.
const STYLES_KEPT: &str = "SELECT pg_catalog.split_part(pg_catalog.current_setting('DateStyle'), ',', 1), \
     pg_catalog.current_setting('IntervalStyle')";

/// The session's database, user and time zone.
const NAMES: &str = "SELECT pg_catalog.current_database(), CURRENT_USER, pg_catalog.current_setting('TimeZone')";

/// What [`Beside`] has of the table, a row each: `t`, the table and its id; `m`, a trigger of it for
/// replicated rows only; `p`, a row trigger for `INSERT` of a partition below it. A rule of a partition, and a rule
/// or a trigger of a table that inherits from it, does nothing to a row given to this one. `f`, a function
/// a trigger or a default calls, or a domain with its default, for a column that takes it: `pg_get_functiondef` reads the text the server would run now, also in a
/// transaction at `SERIALIZABLE`, whose own reads of the catalogue see it as it was. The copy
/// of a trigger names the one it is of in `tgparentid`, which the server has from 13 on; before, a
/// copy is an internal one. `c`: a check of the table, of a partition or of a domain that a column has anywhere in its type
/// (`types`) calls a function or an operator the server did not come with; it depends on no other. Or a default or a generated
/// column calls one, which is not of an extension: those give keys, and read no table of the user's. `n`: a column whose domain, or the one that is over, takes no NULL. `e`: a column of arrays of an enum.
const BESIDE: &str = "WITH RECURSIVE rel(oid) AS (\
     SELECT pg_catalog.format('%I.%I', $1::pg_catalog.text, $2::pg_catalog.text)::pg_catalog.regclass::pg_catalog.oid), \
     parts(oid) AS (SELECT oid FROM rel UNION ALL \
     SELECT i.inhrelid FROM parts JOIN pg_catalog.pg_inherits i ON i.inhparent OPERATOR(pg_catalog.=) parts.oid \
     JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) i.inhrelid AND c.relispartition), \
     of_domain(oid) AS (SELECT a.atttypid FROM rel JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) rel.oid \
     JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid AND t.typtype OPERATOR(pg_catalog.=) 'd' \
     WHERE a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped AND NOT a.atthasdef), \
     domains(name, oid, base, required) AS (SELECT a.attname, t.oid, t.typbasetype, t.typnotnull FROM rel \
     JOIN pg_catalog.pg_attribute a \
     ON a.attrelid OPERATOR(pg_catalog.=) rel.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
     JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid \
     UNION SELECT domains.name, t.oid, t.typbasetype, t.typnotnull FROM domains JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) domains.base), \
     types(oid) AS (SELECT oid FROM domains UNION SELECT x.oid FROM types \
     JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) types.oid CROSS JOIN LATERAL (\
     SELECT t.typbasetype UNION ALL SELECT t.typelem UNION ALL SELECT a.atttypid FROM pg_catalog.pg_attribute a \
     WHERE a.attrelid OPERATOR(pg_catalog.=) t.typrelid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
     UNION ALL SELECT r.rngsubtype FROM pg_catalog.pg_range r WHERE r.rngtypid OPERATOR(pg_catalog.=) t.oid) x(oid) \
     WHERE x.oid OPERATOR(pg_catalog.<>) 0) \
     SELECT 't', rel.oid::pg_catalog.text, '', '', '', '' FROM rel \
     UNION ALL SELECT 'm', t.tgname::pg_catalog.text, '', '', '', '' FROM rel \
     JOIN pg_catalog.pg_trigger t ON t.tgrelid OPERATOR(pg_catalog.=) rel.oid AND NOT t.tgisinternal \
     AND t.tgenabled::pg_catalog.text OPERATOR(pg_catalog.=) 'R' \
     UNION ALL SELECT 'p', c.relname::pg_catalog.text, t.tgname::pg_catalog.text, t.tgenabled::pg_catalog.text, \
     CASE WHEN t.tgisinternal OR COALESCE(pg_catalog.to_jsonb(t) OPERATOR(pg_catalog.->>) 'tgparentid', '0') \
     OPERATOR(pg_catalog.<>) '0' THEN '' ELSE 'own' END, pg_catalog.pg_get_triggerdef(t.oid, true) \
     FROM parts JOIN pg_catalog.pg_trigger t ON t.tgrelid OPERATOR(pg_catalog.=) parts.oid \
     JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) t.tgrelid \
     WHERE parts.oid OPERATOR(pg_catalog.<>) (SELECT oid FROM rel) \
     AND t.tgconstraint OPERATOR(pg_catalog.=) 0 AND (t.tgtype OPERATOR(pg_catalog.&) 5::pg_catalog.int2) OPERATOR(pg_catalog.=) 5 \
     UNION ALL SELECT DISTINCT 'f', pg_catalog.format_type(t.oid, NULL), \
     COALESCE(pg_catalog.pg_get_expr(t.typdefaultbin, 0), ''), '', '', '' FROM of_domain JOIN pg_catalog.pg_type t \
     ON t.oid OPERATOR(pg_catalog.=) of_domain.oid \
     UNION ALL SELECT 'f', f.oid::pg_catalog.regprocedure::pg_catalog.text, \
     pg_catalog.md5(pg_catalog.pg_get_functiondef(f.oid)), '', '', '' FROM (\
     SELECT t.tgfoid AS oid FROM parts JOIN pg_catalog.pg_trigger t ON t.tgrelid OPERATOR(pg_catalog.=) parts.oid \
     UNION SELECT d.refobjid FROM rel JOIN pg_catalog.pg_attrdef a ON a.adrelid OPERATOR(pg_catalog.=) rel.oid \
     JOIN pg_catalog.pg_depend d ON d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_attrdef'::pg_catalog.regclass \
     AND d.objid OPERATOR(pg_catalog.=) a.oid \
     AND d.refclassid OPERATOR(pg_catalog.=) 'pg_catalog.pg_proc'::pg_catalog.regclass \
     UNION SELECT d.refobjid FROM of_domain \
     JOIN pg_catalog.pg_depend d ON d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_type'::pg_catalog.regclass \
     AND d.objid OPERATOR(pg_catalog.=) of_domain.oid \
     AND d.refclassid OPERATOR(pg_catalog.=) 'pg_catalog.pg_proc'::pg_catalog.regclass) f \
     UNION ALL SELECT DISTINCT 'n', name::pg_catalog.text, '', '', '', '' FROM domains WHERE required \
     UNION ALL SELECT 'e', a.attname::pg_catalog.text, '', '', '', '' FROM rel \
     JOIN pg_catalog.pg_attribute a \
     ON a.attrelid OPERATOR(pg_catalog.=) rel.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
     JOIN pg_catalog.pg_type l ON l.typarray OPERATOR(pg_catalog.=) a.atttypid AND l.typtype OPERATOR(pg_catalog.=) 'e' \
     UNION ALL SELECT DISTINCT 'c', '', '', '', '', '' FROM pg_catalog.pg_constraint k \
     JOIN pg_catalog.pg_depend d ON d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_constraint'::pg_catalog.regclass \
     AND d.objid OPERATOR(pg_catalog.=) k.oid AND d.refclassid OPERATOR(pg_catalog.=) ANY (ARRAY[\
     'pg_catalog.pg_proc'::pg_catalog.regclass, 'pg_catalog.pg_operator'::pg_catalog.regclass]::pg_catalog.oid[]) \
     WHERE k.contype OPERATOR(pg_catalog.=) 'c' AND (k.conrelid OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT oid FROM parts)) \
     OR (k.contypid OPERATOR(pg_catalog.<>) 0 AND k.contypid OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT oid FROM types)))) \
     UNION SELECT 'c', '', '', '', '', '' FROM pg_catalog.pg_depend d \
     WHERE ((d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_attrdef'::pg_catalog.regclass AND d.objid OPERATOR(pg_catalog.=) ANY (ARRAY(\
     SELECT a.oid FROM pg_catalog.pg_attrdef a JOIN parts ON a.adrelid OPERATOR(pg_catalog.=) parts.oid))) \
     OR (d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_type'::pg_catalog.regclass AND d.objid OPERATOR(pg_catalog.=) ANY (ARRAY(\
     SELECT t.oid FROM types JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) types.oid AND t.typtype OPERATOR(pg_catalog.=) 'd')))) \
     AND d.refclassid OPERATOR(pg_catalog.=) ANY (ARRAY[\
     'pg_catalog.pg_proc'::pg_catalog.regclass, 'pg_catalog.pg_operator'::pg_catalog.regclass]::pg_catalog.oid[]) \
     AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend e WHERE e.classid OPERATOR(pg_catalog.=) d.refclassid \
     AND e.objid OPERATOR(pg_catalog.=) d.refobjid AND e.deptype OPERATOR(pg_catalog.=) 'e') \
     ORDER BY 1, 2, 3";

/// The parameters of [`BESIDE`].
fn of(table: &TableRef) -> [(&(dyn ToSql + Sync), Type); 2] {
    [(&table.schema, Type::TEXT), (&table.name, Type::TEXT)]
}

/// The rows of [`BESIDE`].
fn beside(rows: &[Row]) -> Beside {
    let mut out = Beside::default();
    for row in rows {
        let text = |i: usize| row.get::<_, &str>(i).to_string();
        match text(0).as_str() {
            "t" => out.which = Some(text(1)),
            "m" => out.replica_only.push(text(1)),
            "f" => out.calls.push((text(1), text(2))),
            "c" => out.checks_call = true,
            "n" => out.no_null.push(text(1)),
            "e" => out.enum_arrays.push(text(1)),
            _ => out.partitions.push(PartitionTrigger {
                partition: text(1),
                name: text(2),
                enabled: matches!(text(3).as_str(), "O" | "A"),
                own: text(4) == "own",
                definition: text(5),
            }),
        }
    }
    out
}

/// A statement's failure as the answer says it.
fn error(e: &Error) -> DbError {
    if is_cancel(e) { DbError::Cancelled } else { db_error(e) }
}

/// The rows of a simple query's answer, and the count of its last statement.
fn answer(messages: Vec<SimpleQueryMessage>) -> (Vec<Vec<Option<String>>>, u64) {
    let (mut rows, mut count) = (Vec::new(), 0);
    for m in messages {
        match m {
            SimpleQueryMessage::Row(r) => rows.push((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect()),
            SimpleQueryMessage::CommandComplete(n) => count = n,
            _ => {}
        }
    }
    (rows, count)
}

/// The one row of `rows`, a value each; empty text for what is not there.
fn one<const N: usize>(rows: &[Vec<Option<String>>]) -> [String; N] {
    std::array::from_fn(|i| rows.last().and_then(|r| r.get(i).cloned().flatten()).unwrap_or_default())
}

/// The answer to `PrepareImport` for `table`.
pub(super) async fn prepare(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &Tx,
    table: &TableRef,
) -> Result<Result<ImportFacts, DbError>, Closed> {
    if env.read_only || tx.block || tx.unsure {
        return Ok(Err(if env.read_only { DbError::ReadWriteRefused } else { DbError::NotSupported }));
    }
    let known = structure::load_structure_waiting(client, &table.schema, &table.name);
    let structure = match link.guard(None, known).await? {
        Ok(s) => s,
        Err(e) => return Ok(Err(e)),
    };
    let empty = Target::read(table, &structure, &*format(EDIT));
    let mut begin = vec![BEGIN_OWN_READ.to_string()];
    begin.push(format!("SET LOCAL lock_timeout = {}", IMPORT_LOCK_WAIT.as_millis()));
    begin.extend(env.each_tx.iter().cloned());
    let described = link.guard(Some(env.token), client.prepare_unnamed_wrapped(&empty, &begin, None)).await?;
    end_own(client, link).await?;
    let columns = match described {
        Ok(stmt) => columns_of(stmt.columns(), &formats_of(&stmt)),
        Err(e) => return Ok(Err(error(&e))),
    };
    let beside = match link.guard(None, read(client, BESIDE, &of(table))).await? {
        Ok(rows) => beside(&rows),
        Err(e) => return Ok(Err(e)),
    };
    let named = link.guard(Some(env.token), client.simple_query(&format!("{}{NAMES}", env.path_text()))).await?;
    Ok(match named {
        Ok(m) => Ok(ImportFacts { structure, columns, place: place(m), no_rollback: None, beside }),
        Err(e) => Err(error(&e)),
    })
}

/// The answer to [`NAMES`].
fn place(named: Vec<SimpleQueryMessage>) -> ImportPlace {
    let [database, user, zone] = one(&answer(named).0);
    ImportPlace {
        format: EDIT,
        dialect: DIALECT,
        database,
        most_bytes: None,
        user: Some(user),
        time_zone: Some(zone),
        zero_dates: Default::default(),
    }
}

/// Why an import stopped.
enum Stopped {
    /// Before the commit: rolled back.
    Before(ImportError),
    /// As before, and the connection ended.
    Lost(ImportError),
    /// The commit was sent, and not answered.
    Unknown,
    Closed(Closed),
}

impl From<ImportError> for Stopped {
    fn from(why: ImportError) -> Self {
        Self::Before(why)
    }
}

impl From<DbError> for Stopped {
    fn from(e: DbError) -> Self {
        Self::Before(e.into())
    }
}

impl From<Error> for Stopped {
    fn from(e: Error) -> Self {
        let fatal = e.as_db_error().is_some_and(|d| matches!(d.severity(), "FATAL" | "PANIC"));
        let why = error(&e).into();
        if fatal || e.is_closed() { Self::Lost(why) } else { Self::Before(why) }
    }
}

impl From<Closed> for Stopped {
    fn from(c: Closed) -> Self {
        Self::Closed(c)
    }
}

/// The answer to `AskKeys`; the session ends after it.
pub(super) async fn ask_keys(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &Tx,
    plan: &ImportPlan,
    questions: &KeyQuestions,
) -> Result<Result<(), ImportFailure>, Closed> {
    if env.read_only || tx.block || tx.unsure {
        let error = if env.read_only { DbError::ReadWriteRefused } else { DbError::NotSupported };
        return Ok(Err(ImportFailure::before(error.into())));
    }
    match ask_each(client, link, env, plan, questions).await {
        Ok(()) => Ok(Ok(())),
        Err(Stopped::Closed(closed)) => Err(closed),
        Err(Stopped::Unknown) => Ok(Err(ImportFailure::before(DbError::CommitUnknown.into()))),
        // The server ends the transaction as the connection ends.
        Err(Stopped::Before(why)) => Ok(Err(ImportFailure::before(why))),
        Err(Stopped::Lost(why)) => Ok(Err(ImportFailure { lost: true, ..ImportFailure::before(why) })),
    }
}

/// Each question in a read transaction of its own, set as the import's is.
async fn ask_each(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    plan: &ImportPlan,
    questions: &KeyQuestions,
) -> Result<(), Stopped> {
    let wait = format!("SET LOCAL lock_timeout = {}", IMPORT_LOCK_WAIT.as_millis());
    let mut begin = vec![BEGIN_OWN_READ.to_string(), wait.clone()];
    begin.extend(env.each_tx.iter().cloned());
    begin.extend([wait, STYLES.to_string(), NAMES.to_string()]);
    let begin = begin.join("; ");
    let stopped = || env.cancel.asked();
    while let Some(question) = link.guard(None, questions.next(stopped)).await? {
        let named = link.guard(Some(env.token), client.simple_query(&begin)).await??;
        plan.same_place(&place(named))?;
        let sql = format!("{}; COMMIT", question.rows.sql.join("; "));
        let (answers, _) = answer(link.guard(Some(env.token), client.simple_query(&sql)).await??);
        question.answered(&answers)?;
    }
    if stopped() { Err(DbError::Cancelled.into()) } else { Ok(()) }
}

/// The answer to `Import`; the session ends after it.
pub(super) async fn import(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &Tx,
    id: u64,
    plan: &ImportPlan,
    rows: &ImportRows,
) -> Result<Result<u64, ImportFailure>, Closed> {
    if env.read_only || tx.block || tx.unsure {
        let error = if env.read_only { DbError::ReadWriteRefused } else { DbError::NotSupported };
        return Ok(Err(ImportFailure::before(error.into())));
    }
    let mut count = ImportCount::new(plan);
    match run(client, link, env, id, plan, rows, &mut count).await {
        Ok(()) => Ok(Ok(count.rows())),
        Err(Stopped::Closed(closed)) => Err(closed),
        Err(Stopped::Unknown) => Ok(Err(count.failed(DbError::CommitUnknown.into(), Left::Unknown))),
        Err(Stopped::Before(why)) => {
            // Refused or not sent, the server rolls back as the connection ends.
            let undone = link.guard(None, client.batch_execute("ROLLBACK")).await?;
            let mut failure = count.failed(why, Left::Nothing);
            if let Some(mut search) = undone.ok().filter(|()| failure.row.is_none()).and_then(|()| count.search()) {
                let _ = env.events.send(DbEvent::ImportSearching { id });
                searched(client, link, env, &mut search).await;
                failure.searched(&search);
            }
            Ok(Err(failure))
        }
        Err(Stopped::Lost(why)) => Ok(Err(ImportFailure { lost: true, ..count.failed(why, Left::Nothing) })),
    }
}

/// What a statement was refused for, when that is one of its rows ([`ImportCount::refused`]): a constraint or
/// a value. The detail says which key; that of a check has the whole row, with the numbers the table
/// gave it, which are others each time. What a function says may depend on other rows.
fn refusal(e: &Error) -> Option<String> {
    let e = e.as_db_error().filter(|e| e.where_().is_none() && e.severity() == "ERROR")?;
    let code = e.code().code();
    let keyed = [SqlState::UNIQUE_VIOLATION, SqlState::FOREIGN_KEY_VIOLATION, SqlState::EXCLUSION_VIOLATION];
    let detail = e.detail().filter(|_| keyed.contains(e.code())).unwrap_or_default();
    let of_a_row = code.starts_with("22") || code.starts_with("23");
    of_a_row.then(|| format!("{code} {} {} {detail}", e.message(), e.constraint().unwrap_or_default()))
}

/// It was refused for a key that is taken; whether the server says the key so that it is no other. It says none that the
/// user may not read, and `Key (a, b)=(1, 2, 3)` may be two keys.
fn of_a_key(e: &Error) -> Option<bool> {
    let e = e.as_db_error()?;
    let keys = [SqlState::UNIQUE_VIOLATION, SqlState::EXCLUSION_VIOLATION];
    let of_one = |d: &str| d.split_once(")=(").is_some_and(|(columns, _)| !columns.contains(", "));
    keys.contains(e.code()).then(|| e.detail().is_some_and(of_one))
}

/// Looks for the row the server refused. A connection that ends under it, or does not answer in
/// time, is closed: the import is rolled back whatever comes of it.
async fn searched(client: &Client, link: &mut Link, env: &Env<'_>, search: &mut RowSearch) {
    let wait = format!("SET LOCAL lock_timeout = {}", IMPORT_LOCK_WAIT.as_millis());
    while let Some(sql) = search.next().filter(|_| !env.cancel.asked()) {
        let mut all = vec!["BEGIN".to_string(), wait.clone()];
        all.extend(env.each_tx.iter().cloned());
        all.extend([wait.clone(), sql, "ROLLBACK".into()]);
        let all = all.join("; ");
        let attempt = async {
            let tried = match link.guard(Some(env.token), client.simple_query(&all)).await? {
                Ok(_) => return Ok(Tried::Taken),
                Err(e) => refusal(&e).map_or(Tried::Failed, Tried::Refused),
            };
            let undone = link.guard(None, client.batch_execute("ROLLBACK")).await?;
            Ok::<_, Closed>(if undone.is_ok() { tried } else { Tried::Failed })
        };
        match tokio::time::timeout(search.left(), attempt).await {
            Ok(Ok(tried)) => search.answer(tried),
            Ok(Err(_)) | Err(_) => {
                link.close();
                return;
            }
        }
    }
}

/// The plan of an `INSERT` into the columns the rows of `plan` fill. Planning works out the default of any other
/// column where it can: one that fails stops an import that leaves the column out, and no other.
fn plan_of(plan: &ImportPlan) -> String {
    let sql = format(plan.place.format);
    let columns: Vec<String> = plan.filled.iter().map(|&i| sql.column(plan.target.columns[i].name())).collect();
    let nulls = vec!["NULL"; columns.len()].join(", ");
    let (table, columns) = (sql.table(&plan.target.table), columns.join(", "));
    format!("EXPLAIN INSERT INTO {table} ({columns}) OVERRIDING SYSTEM VALUE VALUES ({nulls})")
}

/// How the import's transaction begins. With a key each question is to see the rows as they are when it is asked, not as
/// they were when the transaction began, whatever the session's isolation level.
fn begin_of(plan: &ImportPlan) -> &'static str {
    if plan.key.is_some() { "BEGIN ISOLATION LEVEL READ COMMITTED" } else { "BEGIN" }
}

/// The start of the transaction for a user who may insert into some columns of the table only, and so may not
/// lock it: planning an `INSERT` like the import's takes the same lock for as long, and runs nothing. The partitions
/// stay unlocked; their triggers are compared once more before the commit. The plan takes a snapshot first,
/// though, so only at `READ COMMITTED` is what is read afterwards what the lock guards: refused at another level.
async fn lock_as_insert(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    plan: &ImportPlan,
) -> Result<Vec<SimpleQueryMessage>, Stopped> {
    link.guard(None, client.batch_execute("ROLLBACK")).await??;
    let wait = format!("SET LOCAL lock_timeout = {}", IMPORT_LOCK_WAIT.as_millis());
    let mut begin = vec![begin_of(plan).to_string(), wait.clone()];
    begin.extend(env.each_tx.iter().cloned());
    begin.extend([wait, plan_of(plan)]);
    link.guard(Some(env.token), client.batch_execute(&begin.join("; "))).await??;
    let level = "SELECT pg_catalog.current_setting('transaction_isolation')";
    let level = link.guard(Some(env.token), client.simple_query(level)).await??;
    if one(&answer(level).0) != ["read committed".to_string()] {
        return Err(ImportError::NotLocked.into());
    }
    Ok(link.guard(Some(env.token), client.simple_query(NAMES)).await??)
}

async fn run(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    id: u64,
    plan: &ImportPlan,
    rows: &ImportRows,
    count: &mut ImportCount,
) -> Result<(), Stopped> {
    let table = &plan.target.table;
    let wait = format!("SET LOCAL lock_timeout = {}", IMPORT_LOCK_WAIT.as_millis());
    // The lock comes before any statement that takes a snapshot: at `REPEATABLE READ` the
    // structure read after it is then the one it guards.
    let only = if plan.target.kind == RelationKind::PartitionedTable { "" } else { "ONLY " };
    let lock = format!("LOCK TABLE {only}{} IN ROW EXCLUSIVE MODE", format(plan.place.format).table(table));
    let mut begin = vec![begin_of(plan).to_string(), wait.clone(), lock];
    begin.extend(env.each_tx.iter().cloned());
    begin.extend([wait.clone(), NAMES.to_string()]);
    let begun = match link.guard(Some(env.token), client.simple_query(&begin.join("; "))).await? {
        Err(e) if e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE) => {
            lock_as_insert(client, link, env, plan).await?
        }
        begun => begun?,
    };
    plan.same_place(&place(begun))?;
    // Read as it was for the check, in the same names; what is set for that ends with the
    // savepoint.
    let look = format!("SAVEPOINT datarig_import; {READ_NAMES_AS_CATALOGUE}");
    let back = "ROLLBACK TO SAVEPOINT datarig_import; RELEASE SAVEPOINT datarig_import";
    link.guard(Some(env.token), client.batch_execute(&look)).await??;
    let read = structure::load_structure_here(client, &table.schema, &table.name);
    let read = link.guard(Some(env.token), read).await???;
    let now = link.guard(Some(env.token), client.query_typed(BESIDE, &of(table))).await??;
    count.still(plan, &read, &beside(&now))?;
    link.guard(Some(env.token), client.batch_execute(&format!("{back}; {STYLES}"))).await??;
    let mut read_back = false;
    loop {
        let stopped = || env.cancel.asked();
        match link.guard(None, rows.next(stopped)).await? {
            Some(ImportBatch::Asked(asked)) => {
                let sql = asked.sql().join("; ");
                let (answers, _) = answer(link.guard(Some(env.token), client.simple_query(&sql)).await??);
                count.asked(&asked, &answers)?;
            }
            Some(ImportBatch::Rows(statement)) => {
                read_back |= !statement.back.is_empty();
                let sql = &count.sending(statement)?.sql;
                let ran = link.guard(Some(env.token), client.simple_query(sql)).await?;
                let (stored, n) = answer(ran.inspect_err(|e| count.refused(refusal(e), of_a_key(e)))?);
                count.answered(n, &stored)?;
            }
            Some(ImportBatch::End { rows }) => {
                count.end(rows)?;
                break;
            }
            None if stopped() => return Err(DbError::Cancelled.into()),
            None => return Err(ImportError::Source.into()),
        }
    }
    if read_back {
        let styles = link.guard(Some(env.token), client.simple_query(STYLES_KEPT)).await??;
        if one(&answer(styles).0) != ["ISO".to_string(), "postgres".to_string()] {
            return Err(ImportError::SessionChanged.into());
        }
    }
    // Nothing locks a function: one replaced while the rows went in wrote some of them.
    link.guard(Some(env.token), client.batch_execute(&look)).await??;
    let now = link.guard(Some(env.token), client.query_typed(BESIDE, &of(table))).await??;
    count.still(plan, &read, &beside(&now))?;
    // Its number says later what became of it, should the commit have no answer.
    let number = format!("{back}; SELECT pg_catalog.txid_current()");
    let number = link.guard(Some(env.token), client.simple_query(&number)).await??;
    let [xid] = one(&answer(number).0);
    // A cancel asked before the commit stops it; one asked later waits, and changes nothing.
    let _held = Held::new(&env.token.hold).await;
    if env.cancel.asked() {
        return Err(DbError::Cancelled.into());
    }
    rows.commit()?;
    let _ = env.events.send(DbEvent::ImportCommitting { id, mark: Some(xid).filter(|x| !x.is_empty()) });
    match link.guard(None, client.command_tag("COMMIT")).await? {
        Ok(tag) if tag == "COMMIT" => Ok(()),
        // The transaction was aborted after all: the server rolled it back.
        Ok(_) => Err(ImportError::TransactionGone.into()),
        // The connection ended (a server error that ends the session is a `FATAL` one).
        Err(e) if e.as_db_error().is_none_or(|d| matches!(d.severity(), "FATAL" | "PANIC")) => Err(Stopped::Unknown),
        // Refused (a deferred constraint, a serialization failure): the server rolled back.
        Err(e) => Err(e.into()),
    }
}
