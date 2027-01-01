//! Opening a connection: the stream ([`Target::dial`]), the PRELOGIN and TLS by the profile's
//! mode ([`crate::tls`]), the SQL login, then what the server is ([`facts`]) and, for a session,
//! the options every session of the app runs with and what a query session starts with.
//!
//! | mode | PRELOGIN asks | the connection |
//! |---|---|---|
//! | `disable` | `NOT_SUP` | plain; a server that requires encryption refuses it ([`DbError::TlsRequired`]) |
//! | `prefer` | `OFF` | the login encrypted, the rest as the server answers: plain after the login (shown as plain), or all of it encrypted when the server requires it |
//! | `require` | `ON` | all of it encrypted, the certificate not checked; a server without TLS fails |
//! | `verify-ca`, `verify-full` | `ON` | as `require`, the certificate checked by `datarig_tls` |
//!
//! TDS 7.x carries TLS 1.2 (TLS 1.3 needs TDS 8.0 strict encryption, which is not asked for).

use crate::engine;
use crate::target::Target;
use crate::tls;
use crate::wire::{Wire, WireStream};
use datarig_core::driver::{DbError, SessionRole, SessionStatement};
use datarig_core::engine::ServerFacts;
use datarig_core::fault::{Fault, FaultKind};
use datarig_core::sql::risk::Classifier;
use datarig_core::tls::{Encryption, TlsMode, TlsProblem, TlsVersion, Verified};
use datarig_core::transport::DialerRef;
use std::time::Duration;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

/// A connection to the server.
pub(crate) type Conn = Client<Compat<WireStream>>;

/// How long a stream to the server may take to open.
pub(crate) const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long opening a session may take in all: a server that takes the connection and never
/// answers would otherwise keep the session's task alive for ever.
pub(crate) const CONNECT_GUARD: Duration = Duration::from_secs(30);

/// The client name every connection gives the server (`host_name` of `sys.dm_exec_sessions`):
/// never the machine's.
const CLIENT_NAME: &str = "datarig";

/// The options every session runs with, set right after the login: those SQL Server's own
/// tools set (a computed column, an indexed view or a filtered index needs them; `QUOTED_IDENTIFIER
/// ON` is how the app's text is read), no implicit transactions, and no limit on how much of a
/// `(max)`, `text`, `ntext` or `image` value the server sends (`TEXTSIZE`, as those tools set it).
pub(crate) const SESSION_OPTIONS: &str = "SET QUOTED_IDENTIFIER ON; SET ANSI_NULLS ON; SET ANSI_PADDING ON; \
     SET ANSI_WARNINGS ON; SET CONCAT_NULL_YIELDS_NULL ON; SET ARITHABORT ON; SET NUMERIC_ROUNDABORT OFF; \
     SET IMPLICIT_TRANSACTIONS OFF; SET TEXTSIZE 2147483647";

/// A connection logged in, and how its traffic goes.
pub(crate) struct LoggedIn {
    pub(crate) conn: Conn,
    /// The stream under it.
    pub(crate) wire: Wire,
    pub(crate) encryption: Encryption,
}

/// Dials the server and logs in as `target` says, the server listing the connection as
/// `program` (`program_name` of `sys.dm_exec_sessions`). The error, and whether the server
/// refused the login.
pub(crate) async fn login(
    target: &Target,
    dialer: Option<&DialerRef>,
    program: &str,
) -> Result<LoggedIn, (DbError, bool)> {
    let mut config = Config::new();
    config.host(&target.host);
    config.port(target.port);
    if !target.database.is_empty() {
        config.database(&target.database);
    }
    config.authentication(AuthMethod::sql_server(&target.user, &target.password));
    config.application_name(program);
    config.client_name(CLIENT_NAME);
    config.handshake_timeout(Some(CONNECT_GUARD));
    tls::configure(&mut config, &target.tls, &target.host).map_err(|p| (DbError::Tls(p), false))?;
    let stream = target.dial(dialer, DIAL_TIMEOUT).await.map_err(|e| (e, false))?;
    let (wire, stream) = Wire::new(stream);
    let conn = Client::connect(config, stream.compat_write()).await.map_err(|e| login_error(&e, target))?;
    let encryption = encryption(target.tls.mode, conn.negotiated_encryption());
    Ok(LoggedIn { conn, wire, encryption })
}

/// Runs `sql`, a `COMMIT` or `ROLLBACK` of the driver's own that returns no rows: it takes as long as the
/// server needs, which sends nothing meanwhile.
pub(crate) async fn end(conn: &mut Conn, sql: &str) -> Result<(), tiberius::error::Error> {
    conn.simple_query_unlimited(sql).await?.into_results().await.map(drop)
}

/// How a connection whose PRELOGIN took `taken` goes, for a profile in `mode`: `OFF` encrypts
/// the login only, which is shown as plain (the rest is).
pub(crate) fn encryption(mode: TlsMode, taken: Option<EncryptionLevel>) -> Encryption {
    match taken {
        // `Strict` (TDS 8.0) is never asked for.
        Some(EncryptionLevel::On | EncryptionLevel::Required | EncryptionLevel::Strict) => {
            let verified = match mode {
                TlsMode::VerifyFull => Verified::Full,
                TlsMode::VerifyCa => Verified::Chain,
                TlsMode::Disable | TlsMode::Prefer | TlsMode::Require => Verified::No,
            };
            Encryption::Tls { version: TlsVersion::Tls12, verified }
        }
        Some(EncryptionLevel::Off | EncryptionLevel::NotSupported) | None => Encryption::Plain,
    }
}

/// The PRELOGIN's refusal of a client that asked for no encryption by a server that requires it
/// (the vendored tiberius's words, `tds/codec/pre_login.rs`).
const SERVER_REQUIRES_ENCRYPTION: &str = "Server requires encryption, which the client does not do.";

/// The PRELOGIN's refusal of a client that asked for encryption by a server that has none.
const SERVER_REFUSES_ENCRYPTION: &str = "Server does not allow the requested encryption level.";

/// Login failed for the user (a wrong password, or no such login).
const LOGIN_FAILED: u32 = 18456;

/// A failure while the connection opens, and whether it is about the login.
pub(crate) fn login_error(e: &tiberius::error::Error, target: &Target) -> (DbError, bool) {
    use tiberius::error::Error;
    if let Some(problem) = tls::problem(e, &target.host) {
        return (DbError::Tls(problem), false);
    }
    match e {
        Error::Server(t) if t.code() == LOGIN_FAILED => (DbError::AccessDenied(server_text(t)), true),
        Error::Protocol(m) if m == SERVER_REQUIRES_ENCRYPTION => (DbError::TlsRequired, false),
        Error::Protocol(m) if m == SERVER_REFUSES_ENCRYPTION => (DbError::Tls(TlsProblem::Unsupported), false),
        Error::Routing { host, port } => (
            DbError::Connection(Fault::other(format!(
                "the server sends the login on to {host}:{port}, which datarig does not follow"
            ))),
            false,
        ),
        e => (db_error(e), false),
    }
}

/// The server's error as `sqlcmd` shows it: `Msg 208, Level 16, State 1: Invalid object name
/// 'x'.`
fn server_text(t: &tiberius::error::TokenError) -> String {
    format!("Msg {}, Level {}, State {}: {}", t.code(), t.class(), t.state(), t.message())
}

/// A statement waited for a lock longer than the session's `LOCK_TIMEOUT`, or found one held
/// with no wait at all (a `LOCK_TIMEOUT` of 0, a `NOWAIT` hint): the server says the same.
const LOCK_TIMEOUT: u32 = 1222;

/// A client error as a [`DbError`]: the server's own message (a lock wait past the session's
/// limit as such), an io failure by its kind, anything else in its words.
pub(crate) fn db_error(e: &tiberius::error::Error) -> DbError {
    use tiberius::error::Error;
    match e {
        Error::Server(t) if t.code() == LOCK_TIMEOUT => DbError::LockTimeout(server_text(t)),
        Error::Server(t) => DbError::Server(server_text(t).into()),
        // A value is not read as text: the session stays.
        Error::Encoding(_) => DbError::TextNotRead,
        Error::Io { kind, message } => DbError::Connection(Fault::new(FaultKind::Io(*kind), message.clone())),
        e => DbError::Connection(Fault::other(e.to_string())),
    }
}

/// A lock stop of a statement that may not have waited for the lock (a `NOWAIT` hint, a lock
/// wait of 0): the server's message as it is ([`DbError::LockBusy`]), which says no wait; any
/// other error as it is.
pub(crate) fn not_waited(e: DbError) -> DbError {
    match e {
        DbError::LockTimeout(text) => DbError::LockBusy(text),
        e => e,
    }
}

/// Runs `sql` (one batch) and reads every result of it to its end.
pub(crate) async fn run(conn: &mut Conn, sql: &str) -> Result<(), DbError> {
    let stream = conn.simple_query(sql).await.map_err(|e| db_error(&e))?;
    stream.into_results().await.map(drop).map_err(|e| db_error(&e))
}

/// What a connection learnt of its own server session as it opened ([`engine::SESSION_SQL`]).
#[derive(Default)]
pub(crate) struct OwnFacts {
    /// The query that says whether it is still on the server ([`engine::session_there`]).
    pub(crate) there: Option<String>,
    /// Its number and the mark of its login.
    pub(crate) session: Option<(i64, u64)>,
}

/// What the server is: its version, edition and provider ([`engine::facts_of`]), refused when
/// it is older than the oldest version the driver works with; its version line; and what this
/// session is on it.
pub(crate) async fn facts(conn: &mut Conn) -> Result<(ServerFacts, String, OwnFacts), DbError> {
    let row = conn
        .simple_query(engine::FACTS_SQL)
        .await
        .map_err(|e| db_error(&e))?
        .into_row()
        .await
        .map_err(|e| db_error(&e))?
        .ok_or_else(|| DbError::Connection(Fault::other("the server did not say what it is")))?;
    let text = |i: usize| row.try_get::<&str, _>(i).ok().flatten().map(str::to_string);
    let product = text(0);
    let edition_number = row.try_get::<i32, _>(1).ok().flatten();
    let edition = text(2);
    let line = text(3).unwrap_or_default();
    let (names, own) = match names_and_session(conn).await {
        Some(read) => read,
        // The session's own row was refused, which fails nothing.
        None => (names_ignore_case(conn).await, OwnFacts::default()),
    };
    let facts = engine::facts_of(product.as_deref(), edition_number, edition, names);
    engine::supported(&facts)?;
    Ok((facts, engine::first_line(&line), own))
}

/// The server's answers to [`engine::NAMES_SQL`] and [`engine::SESSION_SQL`], read in one batch;
/// `None` when it refuses one.
async fn names_and_session(conn: &mut Conn) -> Option<(Option<bool>, OwnFacts)> {
    let sql = format!("{}; {}", engine::NAMES_SQL, engine::SESSION_SQL);
    let sets = conn.simple_query(sql).await.ok()?.into_results().await.ok()?;
    let names = sets.first()?.first()?.try_get::<i32, _>(0).ok().flatten().map(|same| same == 1);
    let own = sets.get(1).and_then(|rows| rows.first()).map(|r| {
        let number = |i: usize| r.try_get::<i32, _>(i).ok().flatten();
        let login = r.try_get::<i64, _>(3).ok().flatten().and_then(|t| u64::try_from(t).ok());
        OwnFacts {
            there: engine::session_there(number(0), r.try_get::<&str, _>(1).ok().flatten(), number(2)),
            session: number(0).map(i64::from).zip(login),
        }
    });
    Some((names, own.unwrap_or_default()))
}

/// The server's answer to [`engine::NAMES_SQL`]; `None` when it gives none, which fails nothing:
/// names are then matched exactly.
async fn names_ignore_case(conn: &mut Conn) -> Option<bool> {
    let row = conn.simple_query(engine::NAMES_SQL).await.ok()?.into_row().await.ok()??;
    row.try_get::<i32, _>(0).ok().flatten().map(|same| same == 1)
}

/// Where the session works, as the server says: the database it is in, and the schemas names
/// without a schema resolve in, in order. SQL Server has no search path of a session's: such a
/// name is the user's default schema's (when that schema exists), else `dbo`'s.
pub(crate) const CONTEXT_SQL: &str =
    "SELECT DB_NAME(), CASE WHEN SCHEMA_ID(SCHEMA_NAME()) IS NOT NULL THEN SCHEMA_NAME() END";

/// The session's database and the schemas names without a schema resolve in ([`CONTEXT_SQL`]).
pub(crate) async fn context(conn: &mut Conn) -> Result<(String, Vec<String>), DbError> {
    let row =
        conn.simple_query(CONTEXT_SQL).await.map_err(|e| db_error(&e))?.into_row().await.map_err(|e| db_error(&e))?;
    let text = |i: usize| row.as_ref().and_then(|r| r.try_get::<&str, _>(i).ok().flatten()).map(str::to_string);
    let database = text(0).ok_or_else(|| DbError::Connection(Fault::other("the server did not say its database")))?;
    Ok((database, path(text(1))))
}

/// The schemas names without a schema resolve in for a user whose default schema is `default`
/// (`None`: it does not exist): that one, then `dbo`.
pub(crate) fn path(default: Option<String>) -> Vec<String> {
    let mut out: Vec<String> = default.into_iter().collect();
    if !out.iter().any(|s| s == "dbo") {
        out.push("dbo".to_string());
    }
    out
}

/// Sets what a session of `role` runs with: [`SESSION_OPTIONS`], then its lock wait limit (a
/// metadata or monitor session never waits for a lock; a query session waits `lock_wait`, else as the
/// server says), then for a query session what it starts with, each statement judged again
/// (`sql::risk::mssql::session_set`) and run alone.
pub(crate) async fn settle(
    conn: &mut Conn,
    role: SessionRole,
    lock_wait: Option<Duration>,
    session_sql: &[SessionStatement],
) -> Result<(), DbError> {
    let lock_timeout = match role {
        SessionRole::Meta | SessionRole::Monitor => Some(0),
        SessionRole::Query => lock_wait.map(lock_timeout_ms),
    };
    let mut options = SESSION_OPTIONS.to_string();
    if let Some(ms) = lock_timeout {
        options.push_str(&format!("; SET LOCK_TIMEOUT {ms}"));
    }
    if role == SessionRole::Monitor {
        // The names of what another session is changing are read as they stand, not waited for.
        options.push_str("; SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED");
    }
    run(conn, &options).await?;
    if role != SessionRole::Query {
        return Ok(());
    }
    for (index, statement) in session_sql.iter().enumerate() {
        let failed =
            |error: DbError| DbError::SessionSql { index, statement: statement.sql.clone(), error: Box::new(error) };
        if Classifier::session_set(engine::spec().language, &statement.sql).is_err() {
            return Err(failed(DbError::NotSupported));
        }
        run(conn, &statement.sql).await.map_err(failed)?;
    }
    Ok(())
}

/// `SET LOCK_TIMEOUT`'s value for a limit of `wait`: whole milliseconds, at least 1 (0 would not
/// wait at all) and at most the largest the server takes.
pub(crate) fn lock_timeout_ms(wait: Duration) -> u32 {
    u32::try_from(wait.as_millis()).unwrap_or(u32::MAX).clamp(1, i32::MAX.unsigned_abs())
}

#[cfg(test)]
mod tests;
