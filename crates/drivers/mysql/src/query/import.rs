//! `DbCommand::PrepareImport` and `DbCommand::Import`: the rows of a file into a table, in one
//! transaction. The session is set for it ([`settings`]): strict, so that a value that does not fit
//! is refused, and without autocommit, so that a statement sent after the server rolled the
//! transaction back (a deadlock) does not stay on its own. The table is read once in the
//! transaction, which keeps `ALTER TABLE` and `CREATE TRIGGER` away up to its end, and its structure after that, before
//! any row is sent. A statement answered with a warning ends the import, as it ends an Apply. A
//! table whose engine has no transactions is refused: a rollback would leave rows in it. An import that leaves out
//! the rows that are there runs at `READ COMMITTED` ([`READ_NOW`]). Whatever the end, the session ends too.

use super::apply::{Ran, own, run_step, warnings};
use super::{COMMIT, Closed, Env, Link, ROLLBACK, START, State, Stop, failure, idle};
use crate::engine::{SessionNames, numbers_as_written, structure_version};
use crate::meta::order_keys::json_check;
use crate::meta::structure::load_structure;
use crate::session::{MAX_PACKET, my_error};
use crate::values::column_meta;
use datarig_core::driver::structure::TableStructure;
use datarig_core::driver::{
    Beside, ColumnMeta, DbError, DbEvent, EditFormat, IMPORT_LOCK_WAIT, ImportBatch, ImportCount, ImportError,
    ImportFacts, ImportFailure, ImportPlace, ImportPlan, ImportRows, KeyQuestions, Left, RowSearch, Tried,
};
use datarig_core::edit::{TableRef, format as writer};
use datarig_core::import::Target;
use datarig_core::import::ZeroDates;
use datarig_core::sql::dialect::{Dialect, DollarQuotes};
use datarig_core::sql::lexer::mysql::has_dollar_opener;
use mysql_async::Conn;
use mysql_async::prelude::Queryable;
use std::sync::atomic::Ordering;

/// What a statement needs besides its own text, of the most the server takes in one packet.
const PACKET_ROOM: u64 = 64;

/// The session's `sql_mode` `now` as an import has it: strict, with 0 a value of a numbered column,
/// and without MariaDB's `EMPTY_STRING_IS_NULL`, which stores an empty text as NULL. Worked out here:
/// with that mode on, an empty text in a statement of the driver's own is NULL too.
fn mode_of_import(now: &str) -> String {
    let own = ["STRICT_ALL_TABLES", "NO_AUTO_VALUE_ON_ZERO"];
    let kept = now.split(',').filter(|m| !m.is_empty() && *m != "EMPTY_STRING_IS_NULL" && !own.contains(m));
    kept.chain(own).collect::<Vec<_>>().join(",")
}

/// The settings of the import's session, whose `sql_mode` is `now`.
fn settings(now: &str) -> String {
    let (mode, wait) = (mode_of_import(now), IMPORT_LOCK_WAIT.as_secs());
    format!(
        "SET SESSION sql_mode = '{mode}', SESSION autocommit = 0, SESSION sql_notes = 1, \
         SESSION sql_select_limit = DEFAULT, SESSION lock_wait_timeout = {wait}, \
         SESSION innodb_lock_wait_timeout = {wait}"
    )
}

/// Each question for a key reads the rows as they are when it is asked, and locks none: at `REPEATABLE READ` one that
/// was deleted since the transaction began would still be there, and at `READ UNCOMMITTED` one that is never committed.
/// It outranks what a `SET TRANSACTION` set for the next transaction.
const READ_NOW: &str = "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED";

/// Why no import runs on this session, if none does; else the format of its statements.
fn ready(env: &Env<'_>, s: &State) -> Result<EditFormat, DbError> {
    if env.read_only {
        return Err(DbError::ReadWriteRefused);
    }
    if s.dialect.foreign_charset() {
        return Err(DbError::ForeignCharsetText { reconnect: false });
    }
    let format = crate::engine::derive(env.facts, &s.tracked).edit;
    format.filter(|_| !s.tx.open).ok_or(DbError::NotSupported)
}

/// The structure of `t`, as the metadata session reads it.
async fn structure(conn: &mut Conn, env: &Env<'_>, s: &State, t: &TableRef) -> Result<TableStructure, DbError> {
    let family = SessionNames::of(env.facts).family();
    load_structure(conn, family, structure_version(env.facts), s.dialect, &t.schema, &t.name).await
}

/// The storage engine of `t`, when a rollback does not undo what is written to it.
async fn no_rollback(conn: &mut Conn, d: Dialect, t: &TableRef) -> Result<Option<String>, mysql_async::Error> {
    let sql = format!(
        "SELECT COALESCE(t.ENGINE, t.TABLE_TYPE) FROM information_schema.TABLES t LEFT JOIN \
         information_schema.ENGINES e ON e.ENGINE = t.ENGINE WHERE t.TABLE_SCHEMA = {} AND t.TABLE_NAME = {} \
         AND COALESCE(e.TRANSACTIONS, 'NO') <> 'YES' LIMIT 1",
        d.quote_literal(&t.schema),
        d.quote_literal(&t.name)
    );
    conn.query_first(sql).await
}

/// Which table `t` is: when it was made, or made anew.
async fn beside(conn: &mut Conn, d: Dialect, t: &TableRef) -> Result<Beside, mysql_async::Error> {
    let sql = format!(
        "SELECT CAST(CREATE_TIME AS CHAR) FROM information_schema.TABLES \
         WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} LIMIT 1",
        d.quote_literal(&t.schema),
        d.quote_literal(&t.name)
    );
    let which: Option<Option<String>> = conn.query_first(sql).await?;
    Ok(Beside { which: which.flatten(), ..Beside::default() })
}

/// The answer to `PrepareImport` for `table`.
pub(super) async fn prepare(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &State,
    table: &TableRef,
) -> Result<Result<ImportFacts, DbError>, Stop> {
    let format = match ready(env, s) {
        Ok(f) => f,
        Err(e) => return Ok(Err(e)),
    };
    env.busy.store(true, Ordering::SeqCst);
    let read = link.guard(Some(env.killer), facts(conn, env, s, table, format)).await;
    idle(env, link).await;
    Ok(read?)
}

async fn facts(
    conn: &mut Conn,
    env: &Env<'_>,
    s: &State,
    table: &TableRef,
    format: EditFormat,
) -> Result<ImportFacts, DbError> {
    let error = |e: mysql_async::Error| failure(&e).0;
    let wait = IMPORT_LOCK_WAIT.as_secs();
    let wait = format!("SET SESSION lock_wait_timeout = {wait}, SESSION innodb_lock_wait_timeout = {wait}");
    conn.query_drop(wait).await.map_err(error)?;
    let structure = structure(conn, env, s, table).await?;
    let read = Target::read(table, &structure, &*writer(format));
    let result = conn.query_iter(read).await.map_err(error)?;
    let mut columns: Vec<ColumnMeta> = result.columns_ref().iter().map(column_meta).collect();
    result.drop_result().await.map_err(error)?;
    // MariaDB's `json` is a text with a check, which only its table tells.
    for c in &mut columns {
        c.json |=
            structure.checks.iter().any(|k| json_check(Some(&k.name), Some("Column"), Some(&k.expression), &c.name));
    }
    let no_rollback = no_rollback(conn, s.dialect, table).await.map_err(error)?;
    let place = place(conn, s.dialect, format).await.map_err(error)?.ok_or(DbError::NoResult)?;
    let beside = beside(conn, s.dialect, table).await.map_err(error)?;
    Ok(ImportFacts { structure, columns, place, no_rollback, beside })
}

/// Who the session is, its time zone and the longest statement it takes. The database is the schema
/// each statement names.
async fn place(conn: &mut Conn, d: Dialect, format: EditFormat) -> Result<Option<ImportPlace>, mysql_async::Error> {
    let names = "SELECT CURRENT_USER(), IF(@@SESSION.time_zone = 'SYSTEM', CONCAT('SYSTEM (', @@system_time_zone, ')'), \
                 @@SESSION.time_zone), @@SESSION.max_allowed_packet, @@SESSION.sql_mode LIMIT 1";
    let named: Option<(String, String, u64, String)> = conn.query_first(names).await?;
    Ok(named.map(|(user, zone, packet, mode)| ImportPlace {
        format,
        dialect: numbers_as_written(d),
        database: String::new(),
        most_bytes: usize::try_from(packet.min(MAX_PACKET as u64).saturating_sub(PACKET_ROOM)).ok(),
        user: Some(user),
        time_zone: Some(zone),
        zero_dates: zero_dates(&mode),
    }))
}

/// The dates with a zero that an import's session with the `sql_mode` `mode` refuses: it is strict
/// ([`mode_of_import`]), and without that these modes only warn.
fn zero_dates(mode: &str) -> ZeroDates {
    let has = |m: &str| mode.split(',').any(|w| w == m);
    ZeroDates { whole: has("NO_ZERO_DATE"), part: has("NO_ZERO_IN_DATE") }
}

/// Why an import stopped.
enum Stopped {
    /// Before the commit.
    Before(ImportError),
    /// As before, and the connection is of no more use: the server rolls back as it ends.
    Lost(ImportError),
    /// The commit was sent, and not answered.
    Unknown,
    /// The UI closed the session, or a cancel could not be sent.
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

impl From<mysql_async::Error> for Stopped {
    fn from(e: mysql_async::Error) -> Self {
        let why = failure(&e).0.into();
        if e.is_fatal() { Self::Lost(why) } else { Self::Before(why) }
    }
}

impl From<Closed> for Stopped {
    fn from(c: Closed) -> Self {
        Self::Closed(c)
    }
}

/// Answers `AskKeys` `id`; the session ends after it.
pub(super) async fn ask_keys(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State,
    id: u64,
    plan: &ImportPlan,
    questions: &KeyQuestions,
) -> Stop {
    link.serving(env.events, id);
    s.request = id;
    env.killer.clear();
    let ran = match ready(env, s) {
        Ok(format) => ask_each(conn, link, env, s, format, plan, questions).await,
        Err(e) => Err(e.into()),
    };
    let result = match ran {
        Ok(()) => Ok(()),
        Err(Stopped::Before(why)) => Err(ImportFailure::before(why)),
        Err(Stopped::Lost(why)) => Err(ImportFailure { lost: true, ..ImportFailure::before(why) }),
        Err(Stopped::Unknown) => Err(ImportFailure::before(DbError::CommitUnknown.into())),
        Err(Stopped::Closed(Closed::CancelNotTaken(_))) => Err(ImportFailure::before(DbError::Cancelled.into())),
        Err(Stopped::Closed(closed)) => return closed.into(),
    };
    let _ = env.events.send(DbEvent::KeysAsked { id, result: result.map_err(Box::new) });
    Stop::Closed
}

/// Each question in a transaction of its own, in a session set as the import's is.
async fn ask_each(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &State,
    format: EditFormat,
    plan: &ImportPlan,
    questions: &KeyQuestions,
) -> Result<(), Stopped> {
    set(conn, link, s, format, plan).await?;
    let stopped = || env.asked.asked();
    while let Some(question) = link.guard(None, questions.next(stopped)).await? {
        own(conn, link, START).await??;
        let answers = ask(conn, link, env, &question.rows.sql).await?;
        own(conn, link, ROLLBACK).await??;
        question.answered(&answers)?;
    }
    if stopped() || link.tainted() { Err(DbError::Cancelled.into()) } else { Ok(()) }
}

/// The server's answers to the reads `all`. One it gives with a warning is none: it may have compared something else.
async fn ask(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    all: &[String],
) -> Result<Vec<Vec<Option<String>>>, Stopped> {
    let mut answers = Vec::new();
    for sql in all {
        dollars(env, sql)?;
        env.busy.store(true, Ordering::SeqCst);
        let ran = link.guard(Some(env.killer), read_all(conn, sql)).await;
        idle(env, link).await;
        let (rows, warned) = ran??;
        if warned > 0 {
            let shown = warnings(conn, link).await?.map_err(|e| my_error(&e)).unwrap_or_default();
            return Err(DbError::ApplyWarnings(shown).into());
        }
        answers.extend(rows);
    }
    Ok(answers)
}

/// The rows of `sql` as texts, and how many warnings came with them.
async fn read_all(conn: &mut Conn, sql: &str) -> Result<(Vec<Vec<Option<String>>>, u16), mysql_async::Error> {
    let mut result = conn.query_iter(sql).await?;
    let rows: Vec<mysql_async::Row> = result.collect().await?;
    let warned = result.warnings();
    result.drop_result().await?;
    let text = |v: mysql_async::Value| match v {
        mysql_async::Value::Bytes(b) => String::from_utf8(b).ok(),
        mysql_async::Value::Int(n) => Some(n.to_string()),
        mysql_async::Value::UInt(n) => Some(n.to_string()),
        _ => None,
    };
    Ok((rows.into_iter().map(|r| r.unwrap().into_iter().map(text).collect()).collect(), warned))
}

/// Refuses `sql` where it is not known whether the server reads a `$` in it as a quote.
fn dollars(env: &Env<'_>, sql: &str) -> Result<(), DbError> {
    let unsure = crate::engine::dollar_quotes(env.facts) == DollarQuotes::NotKnown && has_dollar_opener(sql);
    if unsure { Err(DbError::DollarQuotesUnknown) } else { Ok(()) }
}

/// Answers `Import` `id`; the session ends after it.
pub(super) async fn import(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State,
    id: u64,
    plan: &ImportPlan,
    rows: &ImportRows,
) -> Stop {
    link.serving(env.events, id);
    s.request = id;
    env.killer.clear();
    let answer = |result: Result<u64, ImportFailure>| {
        let _ = env.events.send(DbEvent::Imported { id, result: result.map_err(Box::new) });
        Stop::Closed
    };
    let mut count = ImportCount::new(plan);
    let ran = match ready(env, s) {
        Ok(format) => run(conn, link, env, s, format, plan, rows, &mut count).await,
        Err(e) => return answer(Err(ImportFailure::before(e.into()))),
    };
    match ran {
        Ok(()) => answer(Ok(count.rows())),
        Err(Stopped::Before(why)) if !link.tainted() => {
            let undone = own(conn, link, ROLLBACK).await;
            // It warns of a table that kept what was written to it: not the import's own, whose
            // engine was looked at, but one a trigger of it writes to.
            let clean = matches!(undone, Ok(Ok(()))) && conn.get_warnings() == 0;
            let left = match undone {
                Ok(Ok(())) if conn.get_warnings() > 0 => match warnings(conn, link).await {
                    Ok(Ok(shown)) => Left::Elsewhere(shown),
                    _ => Left::Elsewhere(Vec::new()),
                },
                Err(closed) => return closed.into(),
                _ => Left::Nothing,
            };
            let mut failure = count.failed(why, left);
            if let Some(mut search) = Some(()).filter(|()| clean && failure.row.is_none()).and_then(|()| count.search())
            {
                let _ = env.events.send(DbEvent::ImportSearching { id });
                searched(conn, link, env, &mut search).await;
                failure.searched(&search);
            }
            answer(Err(failure))
        }
        Err(Stopped::Before(why)) => answer(Err(count.failed(why, Left::Nothing))),
        Err(Stopped::Lost(why)) => answer(Err(ImportFailure { lost: true, ..count.failed(why, Left::Nothing) })),
        Err(Stopped::Unknown) => answer(Err(count.failed(DbError::CommitUnknown.into(), Left::Unknown))),
        // A cancel that could not be sent cut the connection: the server rolls back.
        Err(Stopped::Closed(Closed::CancelNotTaken(_))) => {
            answer(Err(count.failed(DbError::Cancelled.into(), Left::Nothing)))
        }
        Err(Stopped::Closed(closed)) => closed.into(),
    }
}

/// The errors that one row is refused for: a key that is taken, NULL, a foreign key, a check, a value, no
/// partition for it.
const OF_A_ROW: [u16; 14] = [1048, 1062, 1216, 1264, 1265, 1292, 1366, 1406, 1452, 1526, 1586, 3140, 3819, 4025];

/// What a statement was refused for, when that is one of its rows ([`ImportCount::refused`]).
fn refusal(e: &mysql_async::Error) -> Option<String> {
    match e {
        mysql_async::Error::Server(e) if OF_A_ROW.contains(&e.code) => Some(format!("{} {}", e.code, e.message)),
        _ => None,
    }
}

/// The most bytes of a key's value that the server's words have whole for certain: they are cut at 64, before the
/// character that goes over it or, on MariaDB, up to three bytes earlier for its dots.
const KEY_SHOWN: usize = 60;

/// It was refused for a key that is taken; whether the server's words say it so that it is no other. They may cut
/// it, and have `?` for a character beyond U+FFFF.
fn of_a_key(e: &mysql_async::Error) -> Option<bool> {
    let mysql_async::Error::Server(e) = e else { return None };
    let value = || Some(e.message.split_once('\'')?.1.rsplit_once("' for key")?.0);
    matches!(e.code, 1062 | 1586).then(|| value().is_some_and(|v| v.len() <= KEY_SHOWN && !v.contains('?')))
}

/// Looks for the row the server refused. A connection that ends under it, or does not answer in
/// time, is cut: the import is rolled back whatever comes of it.
async fn searched(conn: &mut Conn, link: &mut Link, env: &Env<'_>, search: &mut RowSearch) {
    while let Some(sql) = search.next().filter(|_| !env.asked.asked() && !link.tainted()) {
        let attempt = async {
            if own(conn, link, START).await?.is_err() {
                return Ok(Tried::Failed);
            }
            env.busy.store(true, Ordering::SeqCst);
            let ran = link.guard(Some(env.killer), run_step(conn, &sql, false)).await;
            idle(env, link).await;
            let tried = match ran? {
                Ok(_) => Tried::Taken,
                Err(e) => refusal(&e).map_or(Tried::Failed, Tried::Refused),
            };
            Ok::<_, Closed>(if own(conn, link, ROLLBACK).await?.is_ok() { tried } else { Tried::Failed })
        };
        match tokio::time::timeout(search.left(), attempt).await {
            Ok(Ok(tried)) => search.answer(tried),
            Ok(Err(_)) | Err(_) => {
                link.cut();
                return;
            }
        }
    }
}

/// Looks that the session is like the one of the check, and sets it for an import of `plan`.
async fn set(
    conn: &mut Conn,
    link: &mut Link,
    s: &State,
    format: EditFormat,
    plan: &ImportPlan,
) -> Result<(), Stopped> {
    let place = link.guard(None, place(conn, s.dialect, format)).await??;
    plan.same_place(&place.ok_or(DbError::NoResult)?)?;
    let mode = link.guard(None, conn.query_first::<String, _>("SELECT @@SESSION.sql_mode LIMIT 1")).await??;
    own(conn, link, &settings(&mode.unwrap_or_default())).await??;
    if plan.key.is_some() {
        own(conn, link, READ_NOW).await??;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run(
    conn: &mut Conn,
    link: &mut Link,
    env: &Env<'_>,
    s: &State,
    format: EditFormat,
    plan: &ImportPlan,
    rows: &ImportRows,
    count: &mut ImportCount,
) -> Result<(), Stopped> {
    set(conn, link, s, format, plan).await?;
    // The server's own number for it: a proxy may have greeted with another.
    let session: Option<u64> = link.guard(None, conn.query_first("SELECT CONNECTION_ID()")).await??;
    let table = &plan.target.table;
    own(conn, link, START).await??;
    // Whatever it reads, the transaction holds the table's definition from here on.
    own(conn, link, &format!("SELECT 1 FROM {} LIMIT 0", writer(format).table(table))).await??;
    if let Some(engine) = link.guard(None, no_rollback(conn, s.dialect, table)).await?? {
        return Err(ImportError::NoRollback(engine).into());
    }
    let read = link.guard(None, structure(conn, env, s, table)).await??;
    count.still(plan, &read, &link.guard(None, beside(conn, s.dialect, table)).await??)?;
    let stopped = || env.asked.asked();
    loop {
        match link.guard(None, rows.next(stopped)).await? {
            Some(ImportBatch::Asked(asked)) => {
                let answers = ask(conn, link, env, asked.sql()).await?;
                count.asked(&asked, &answers)?;
            }
            Some(ImportBatch::Rows(statement)) => {
                dollars(env, &statement.sql)?;
                env.busy.store(true, Ordering::SeqCst);
                let sql = &count.sending(statement)?.sql;
                let ran = link.guard(Some(env.killer), run_step(conn, sql, false)).await;
                idle(env, link).await;
                let Ran { count: changed, warnings: warned, .. } =
                    ran?.inspect_err(|e| count.refused(refusal(e), of_a_key(e)))?;
                if warned > 0 {
                    let shown = warnings(conn, link).await?.map_err(|e| my_error(&e)).unwrap_or_default();
                    return Err(DbError::ApplyWarnings(shown).into());
                }
                count.answered(changed, &[])?;
            }
            Some(ImportBatch::End { rows }) => {
                count.end(rows)?;
                break;
            }
            None if stopped() => return Err(DbError::Cancelled.into()),
            None => return Err(ImportError::Source.into()),
        }
    }
    if stopped() || link.tainted() {
        return Err(DbError::Cancelled.into());
    }
    rows.commit()?;
    let _ = env.events.send(DbEvent::ImportCommitting { id: s.request, mark: session.map(|id| id.to_string()) });
    match own(conn, link, COMMIT).await? {
        Err(e) if e.is_fatal() => Err(Stopped::Unknown),
        done => Ok(done?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modes_say_which_dates_with_a_zero_are_refused() {
        let of = |whole, part| ZeroDates { whole, part };
        assert_eq!(zero_dates("STRICT_ALL_TABLES"), of(false, false));
        assert_eq!(zero_dates("NO_ZERO_DATE,STRICT_ALL_TABLES"), of(true, false));
        assert_eq!(zero_dates("NO_ZERO_IN_DATE,STRICT_ALL_TABLES"), of(false, true));
        assert_eq!(zero_dates("NO_ZERO_IN_DATE,NO_ZERO_DATE"), of(true, true));
    }

    #[test]
    fn an_import_keeps_the_modes_of_the_session_but_the_one_that_changes_values() {
        let own = "STRICT_ALL_TABLES,NO_AUTO_VALUE_ON_ZERO";
        assert_eq!(mode_of_import(""), own);
        assert_eq!(mode_of_import("STRICT_ALL_TABLES"), own);
        assert_eq!(mode_of_import("EMPTY_STRING_IS_NULL"), own);
        let now = "ANSI_QUOTES,EMPTY_STRING_IS_NULL,NO_ZERO_DATE";
        assert_eq!(mode_of_import(now), format!("ANSI_QUOTES,NO_ZERO_DATE,{own}"));
    }
}
