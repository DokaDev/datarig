//! The driver's sessions and test connection against a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs): a login over each TLS mode, what the server is, the
//! options a session runs with and what a query session starts with, as the server lists them
//! for the session (`sys.dm_exec_sessions`, read from the side), a wrong password, an untrusted
//! certificate, and the test connection.
//!
//! `DATARIG_TEST_MSSQL_URL` (`mssql://datarig:Datarig-pw-1@127.0.0.1:51433/shop` with
//! dev/docker-compose.yml's `sqlserver`) and `DATARIG_TEST_MSSQL_ADMIN_URL`
//! (`mssql://sa:Datarig-sa-1@127.0.0.1:51433/master`, to look at the session from the side).
//! Unset: each test prints `SKIPPED` and returns; with `DATARIG_REQUIRE_MSSQL=1` (CI) it fails
//! instead. Nothing is written to the server.

use datarig_core::driver::{
    ConnectOptions, DbCommand, DbError, DbEvent, Driver, PingError, Session, SessionRole, SessionStatement,
};
use datarig_core::engine::{EngineFacts, EngineId, Fact, Provider, ServerFacts, Topology, Version};
use datarig_core::profile::ConnectionConfig;
use datarig_core::tls::{Encryption, TlsProblem, TlsVersion, Verified};
use datarig_driver_mssql::MssqlDriver;
use futures::TryStreamExt;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

struct Env {
    url: String,
    admin: String,
}

fn env(test: &str) -> Option<Env> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match (var("DATARIG_TEST_MSSQL_URL"), var("DATARIG_TEST_MSSQL_ADMIN_URL")) {
        (Some(url), Some(admin)) => Some(Env { url, admin }),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!(
                    "DATARIG_TEST_MSSQL_URL and DATARIG_TEST_MSSQL_ADMIN_URL must be set when DATARIG_REQUIRE_MSSQL=1"
                );
            }
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {test}: start dev/docker-compose.yml's sqlserver, then set \
                 DATARIG_TEST_MSSQL_URL=mssql://datarig:Datarig-pw-1@127.0.0.1:51433/shop \
                 DATARIG_TEST_MSSQL_ADMIN_URL=mssql://sa:Datarig-sa-1@127.0.0.1:51433/master"
            );
            None
        }
    }
}

/// A profile of `url` in TLS mode `mode`.
fn profile(url: &str, mode: &str) -> ConnectionConfig {
    ConnectionConfig {
        name: "zz_mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: mode.into(),
        ..ConnectionConfig::default()
    }
}

/// A program name no other session has: the session is found by it from the side.
fn program(tag: &str) -> String {
    format!("zz_datarig_{tag}_{}", std::process::id())
}

/// The next event, within 30 seconds.
async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("an event in time").expect("an event")
}

/// Opens a session and reads the events of its opening: what the server is and how its traffic
/// goes, or why it failed.
async fn open(
    cfg: &ConnectionConfig,
    opts: ConnectOptions,
) -> Result<(Session, UnboundedReceiver<DbEvent>, Arc<ServerFacts>, Encryption), (DbError, bool)> {
    let (events, mut rx) = unbounded_channel();
    let role = if opts.application_name.contains("meta") { SessionRole::Meta } else { SessionRole::Query };
    let session = MssqlDriver.connect(cfg, role, opts, events);
    let facts = match next(&mut rx).await {
        DbEvent::Server(f) => f,
        DbEvent::ConnectFailed { error, auth } => return Err((error, auth)),
        other => panic!("the server's facts first: {other:?}"),
    };
    let DbEvent::Encryption(encryption) = next(&mut rx).await else { panic!("the encryption second") };
    let mut then = next(&mut rx).await;
    if role == SessionRole::Meta {
        assert!(matches!(then, DbEvent::PasswordAsked), "the login was checked: {then:?}");
        then = next(&mut rx).await;
    }
    assert!(matches!(then, DbEvent::Connected), "then Connected");
    Ok((session, rx, facts, encryption))
}

fn opts(role: SessionRole, program: &str) -> ConnectOptions {
    ConnectOptions { application_name: program.to_string(), ..ConnectOptions::new(100, role, "test") }
}

/// A connection of the admin's of its own, to look at the test's sessions from the side.
mod side {
    use super::*;
    use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
    use tokio::net::TcpStream;
    use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

    pub type Conn = Client<Compat<TcpStream>>;

    pub async fn connect(url: &str) -> Conn {
        let d = datarig_core::profile::dsn::parse(url).expect("an mssql:// URL");
        let mut config = Config::new();
        config.host(&d.host);
        config.port(d.port.unwrap_or(1433));
        config.database(&d.database);
        config.authentication(AuthMethod::sql_server(&d.user, d.password.as_deref().unwrap_or_default()));
        config.application_name("zz_datarig_side");
        config.client_name("datarig");
        config.encryption(EncryptionLevel::NotSupported);
        let tcp = TcpStream::connect((d.host.as_str(), d.port.unwrap_or(1433))).await.expect("the admin's connection");
        Client::connect(config, tcp.compat_write()).await.expect("the admin's login")
    }

    /// The first row of `sql`, each column as text (NULL: `-`).
    pub async fn row(conn: &mut Conn, sql: &str) -> Option<Vec<String>> {
        let row = conn.simple_query(sql).await.expect(sql).into_row().await.expect(sql)?;
        Some(
            (0..row.len())
                .map(|i| {
                    row.try_get::<&str, _>(i)
                        .map(|v| v.map(str::to_string))
                        .or_else(|_| row.try_get::<i32, _>(i).map(|v| v.map(|n| n.to_string())))
                        .or_else(|_| row.try_get::<i16, _>(i).map(|v| v.map(|n| n.to_string())))
                        .or_else(|_| row.try_get::<bool, _>(i).map(|v| v.map(|b| b.to_string())))
                        .expect(sql)
                        .unwrap_or_else(|| "-".to_string())
                })
                .collect(),
        )
    }

    /// The session the program `program` opened, as the server lists it: its options, lock
    /// wait limit, database and encryption, host name and `TEXTSIZE`.
    pub async fn session(conn: &mut Conn, program: &str) -> Option<Vec<String>> {
        let sql = format!(
            "SELECT CAST(s.quoted_identifier AS int), CAST(s.ansi_nulls AS int), CAST(s.ansi_padding AS int), \
             CAST(s.ansi_warnings AS int), CAST(s.concat_null_yields_null AS int), CAST(s.arithabort AS int), \
             s.lock_timeout, DB_NAME(s.database_id), c.encrypt_option, s.host_name, s.text_size \
             FROM sys.dm_exec_sessions s JOIN sys.dm_exec_connections c ON c.session_id = s.session_id \
             WHERE s.program_name = N'{program}'"
        );
        row(conn, &sql).await
    }

    #[allow(dead_code)]
    pub async fn drain(conn: &mut Conn, sql: &str) {
        let mut s = conn.simple_query(sql).await.expect(sql).into_row_stream();
        while s.try_next().await.expect(sql).is_some() {}
    }
}

#[tokio::test]
async fn each_tls_mode_connects_and_says_what_the_server_is() {
    let Some(env) = env("each_tls_mode_connects_and_says_what_the_server_is") else { return };
    let mut admin = side::connect(&env.admin).await;
    for (mode, encrypted) in [("disable", "FALSE"), ("prefer", "FALSE"), ("require", "TRUE")] {
        let program = program(&format!("tls_{mode}"));
        let (session, _rx, facts, encryption) = open(&profile(&env.url, mode), opts(SessionRole::Query, &program))
            .await
            .unwrap_or_else(|e| panic!("{mode}: {e:?}"));
        assert_eq!(facts.engine(), EngineId::SqlServer, "{mode}");
        let Fact::Known(v) = facts.version else { panic!("{mode}: {facts:?}") };
        assert!(v >= Version::new(14, 0, 0), "{mode}: {v:?}");
        assert_eq!(facts.provider, Fact::Known(Provider::Standard), "{mode}");
        assert_eq!(facts.topology, Fact::Known(Topology::Direct), "{mode}");
        let EngineFacts::SqlServer(m) = &facts.detail else { panic!("{facts:?}") };
        // The Developer edition, as the image runs it (2025 names it "Enterprise Developer").
        assert_eq!(m.engine_edition, Some(3), "{mode}");
        assert!(m.edition.as_deref().is_some_and(|e| e.contains("Developer Edition")), "{mode}: {m:?}");
        let _ = writeln!(std::io::stderr(), "LIVE {mode}: {:?} {m:?} {encryption:?}", facts.version_text);
        let want = match encrypted {
            "TRUE" => Encryption::Tls { version: TlsVersion::Tls12, verified: Verified::No },
            _ => Encryption::Plain,
        };
        assert_eq!(encryption, want, "{mode}");
        let listed = side::session(&mut admin, &program).await.expect("the session, listed");
        assert_eq!(listed[7..9], [env_database(&env.url), encrypted.to_string()], "{mode}");
        assert_eq!(listed[9], "datarig", "{mode}: no machine's name");
        session.close();
    }
}

/// The database of `url`.
fn env_database(url: &str) -> String {
    datarig_core::profile::dsn::parse(url).expect("a URL").database
}

#[tokio::test]
async fn a_session_runs_with_the_apps_options_and_what_it_starts_with() {
    let Some(env) = env("a_session_runs_with_the_apps_options_and_what_it_starts_with") else { return };
    let mut admin = side::connect(&env.admin).await;
    let cfg = profile(&env.url, "require");
    // A query session: its lock wait limit, then what it starts with (the last one counts).
    let query = program("query");
    let mut o = opts(SessionRole::Query, &query);
    o.lock_wait = Some(Duration::from_secs(5));
    o.session_sql =
        vec![SessionStatement { sql: "SET LOCK_TIMEOUT 1234".into(), per_transaction: None, identity: false }];
    let (q, _qrx, ..) = open(&cfg, o).await.expect("the query session");
    let listed = side::session(&mut admin, &query).await.expect("listed");
    assert_eq!(listed[..7], ["1", "1", "1", "1", "1", "1", "1234"].map(String::from));
    // No limit on how much of a `(max)` value the server sends.
    assert_eq!(listed[10], "2147483647");
    // A query session without a limit waits as the server says (for ever by default).
    let plain = program("plain");
    let (p, _prx, ..) = open(&cfg, opts(SessionRole::Query, &plain)).await.expect("a plain query session");
    assert_eq!(side::session(&mut admin, &plain).await.expect("listed")[6], "-1");
    // A metadata session never waits for a lock.
    let meta = program("meta");
    let (m, _mrx, ..) = open(&cfg, opts(SessionRole::Meta, &meta)).await.expect("the metadata session");
    assert_eq!(
        side::session(&mut admin, &meta).await.expect("listed")[..7],
        ["1", "1", "1", "1", "1", "1", "0"].map(String::from)
    );
    for s in [q, p, m] {
        s.close();
    }
}

#[tokio::test]
async fn a_start_statement_that_is_not_a_setting_fails_the_connect_unsent() {
    let Some(env) = env("a_start_statement_that_is_not_a_setting_fails_the_connect_unsent") else { return };
    let mut o = opts(SessionRole::Query, &program("refused_start"));
    o.session_sql =
        vec![SessionStatement { sql: "DROP TABLE zz_nothing".into(), per_transaction: None, identity: false }];
    match open(&profile(&env.url, "require"), o).await {
        Err((DbError::SessionSql { index: 0, error, .. }, false)) => assert_eq!(*error, DbError::NotSupported),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("connected"),
    }
}

#[tokio::test]
async fn a_command_is_answered_as_not_done_yet_and_the_session_stays() {
    let Some(env) = env("a_command_is_answered_as_not_done_yet_and_the_session_stays") else { return };
    let (session, mut rx, ..) =
        open(&profile(&env.url, "require"), opts(SessionRole::Query, &program("commands"))).await.expect("a session");
    // A query session says first that its values show as a session opens.
    assert!(matches!(next(&mut rx).await, DbEvent::ValuesAsOpened(true)));
    // How to see later whether the session is still there; none for a login that sees only its own.
    assert!(matches!(next(&mut rx).await, DbEvent::SessionQuery { request: None, .. }));
    session.send(DbCommand::LoadSchemas);
    assert!(matches!(next(&mut rx).await, DbEvent::Schemas(Err(DbError::NotSupported))));
    session.send(DbCommand::LoadCatalog);
    assert!(matches!(next(&mut rx).await, DbEvent::Catalog(Err(DbError::NotSupported))));
    session.close();
}

#[tokio::test]
async fn a_wrong_password_is_the_logins_refusal() {
    let Some(env) = env("a_wrong_password_is_the_logins_refusal") else { return };
    let mut d = datarig_core::profile::dsn::parse(&env.url).expect("a URL");
    d.password = Some("not-the-password".into());
    let cfg = profile(&datarig_core::profile::dsn::format(&d), "require");
    match open(&cfg, opts(SessionRole::Query, &program("wrong"))).await {
        Err((DbError::AccessDenied(text), true)) => assert!(text.starts_with("Msg 18456,"), "{text}"),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("logged in"),
    }
    let r = MssqlDriver.ping(&cfg, Duration::from_secs(30), None).await;
    assert!(matches!(r, Err(PingError::Failed(DbError::AccessDenied(_)))), "{r:?}");
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused_by_verify_full() {
    let Some(env) = env("an_untrusted_certificate_is_refused_by_verify_full") else { return };
    // The server's own self-signed certificate: no system trusts it.
    match open(&profile(&env.url, "verify-full"), opts(SessionRole::Query, &program("verify"))).await {
        Err((DbError::Tls(TlsProblem::Untrusted), false)) => {}
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("connected"),
    }
}

#[tokio::test]
async fn the_test_connection_says_what_the_server_is() {
    let Some(env) = env("the_test_connection_says_what_the_server_is") else { return };
    for (mode, encryption) in [
        ("disable", Encryption::Plain),
        ("require", Encryption::Tls { version: TlsVersion::Tls12, verified: Verified::No }),
    ] {
        let info = MssqlDriver.ping(&profile(&env.url, mode), Duration::from_secs(30), None).await.expect(mode);
        assert!(info.server_version.starts_with("Microsoft SQL Server 20"), "{mode}: {}", info.server_version);
        assert_eq!(info.identity.engine, Fact::Known(EngineId::SqlServer), "{mode}");
        assert!(matches!(info.identity.version, Fact::Known(v) if v >= Version::new(14, 0, 0)), "{mode}");
        assert_eq!(info.encryption, encryption, "{mode}");
    }
}

/// A session says whether its database takes names that differ in case for one name, and the server
/// resolves a column's name so: a `_CI` database does, a `_BIN2` and a `_CS` one do not, a Turkish
/// one does not either (its `i` and `I` are two letters), and a contained one does whatever its own
/// collation (where the server lets one be made). A column's own collation changes nothing. Makes
/// databases `zz_names_<n>_<pid>` and drops them.
#[tokio::test]
async fn a_session_says_whether_its_databases_names_ignore_case() {
    let test = "a_session_says_whether_its_databases_names_ignore_case";
    let Some(env) = env(test) else { return };
    let mut admin = side::connect(&env.admin).await;
    let contained = "SELECT CAST(value_in_use AS int) FROM sys.configurations \
                     WHERE name = 'contained database authentication'";
    let contained = side::row(&mut admin, contained).await == Some(vec!["1".to_string()]);
    if !contained {
        let _ = writeln!(std::io::stderr(), "SKIPPED {test}: a contained database (off on this server)");
    }
    let mut wrong = Vec::new();
    for (n, (options, ignores)) in [
        ("COLLATE Latin1_General_CI_AS", true),
        ("COLLATE SQL_Latin1_General_CP1_CI_AS", true),
        ("COLLATE Latin1_General_100_CI_AI", true),
        ("COLLATE Latin1_General_BIN2", false),
        ("COLLATE Latin1_General_CS_AS", false),
        ("COLLATE Turkish_CI_AS", false),
        ("CONTAINMENT = PARTIAL COLLATE Latin1_General_BIN2", true),
    ]
    .into_iter()
    .enumerate()
    {
        if options.starts_with("CONTAINMENT") && !contained {
            continue;
        }
        let db = format!("zz_names_{n}_{}", std::process::id());
        side::drain(&mut admin, &format!("CREATE DATABASE [{db}] {options}")).await;
        let table = "CREATE TABLE dbo.t ([Limit_id] int, w varchar(9) COLLATE Latin1_General_CS_AS)";
        side::drain(&mut admin, &format!("EXEC [{db}].sys.sp_executesql N'{table}'")).await;
        let url = format!("{}/{db}", env.admin.rsplit_once('/').expect("a URL with a database").0);
        let said = match open(&profile(&url, "require"), opts(SessionRole::Query, &program("names"))).await {
            Ok((session, _rx, facts, _)) => {
                session.close();
                let EngineFacts::SqlServer(m) = &facts.detail else { panic!("{facts:?}") };
                Ok(m.names_ignore_case)
            }
            Err(e) => Err(format!("{e:?}")),
        };
        let find = format!("EXEC [{db}].sys.sp_executesql N'SELECT COUNT(LIMIT_ID) FROM dbo.t'");
        let found = match admin.simple_query(find).await {
            Ok(rows) => rows.into_results().await.is_ok(),
            Err(_) => false,
        };
        let drop = format!("ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]");
        side::drain(&mut admin, &drop).await;
        if said != Ok(Some(ignores)) || found != ignores {
            wrong.push(format!("{options}: said {said:?}, the server finds the column: {found}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The server ends a session (`KILL`, as an administrator or its restart does) that waits for a command: it says so by
/// itself, and once, with and without TLS. The explorer's says it after all that it asked was answered.
#[tokio::test]
async fn a_session_that_the_server_ends_while_it_waits_is_lost_at_once() {
    let Some(env) = env("a_session_that_the_server_ends_while_it_waits_is_lost_at_once") else { return };
    let mut admin = side::connect(&env.admin).await;
    for mode in ["disable", "require"] {
        for (role, tag) in [(SessionRole::Meta, "meta"), (SessionRole::Query, "query")] {
            let what = format!("{mode}, {tag}");
            let program = program(&format!("killed_{mode}_{tag}"));
            let (session, mut rx, ..) = open(&profile(&env.url, mode), opts(role, &program)).await.unwrap();
            // What it says as it opens, and an answer: it works.
            let ask = || match role {
                SessionRole::Meta => DbCommand::LoadDatabases,
                _ => DbCommand::CheckRepeat { id: 7, sql: "SELECT 1".into() },
            };
            session.send(ask());
            let asked = Instant::now();
            loop {
                match next(&mut rx).await {
                    // While another test makes or drops a database, the list of them is locked.
                    DbEvent::Databases(Err(DbError::Locked)) if asked.elapsed() < Duration::from_secs(60) => {
                        session.send(ask());
                    }
                    DbEvent::Databases(all) => break assert!(all.is_ok(), "{what}: {all:?}"),
                    DbEvent::RepeatChecked { id: 7, .. } => break,
                    DbEvent::Lost { error } => panic!("{what}: lost before: {error:?}"),
                    _ => {}
                }
            }
            let quiet = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
            assert!(quiet.is_err(), "{what}: {quiet:?}");
            let sql =
                format!("SELECT CAST(session_id AS int) FROM sys.dm_exec_sessions WHERE program_name = N'{program}'");
            let id = side::row(&mut admin, &sql).await.expect("the session, listed").remove(0);
            side::drain(&mut admin, &format!("KILL {id}")).await;
            let said = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await;
            assert!(matches!(said, Ok(Some(DbEvent::Lost { error: DbError::Closed }))), "{what}: {said:?}");
            // It is over: what is asked then gets no answer, and nothing more is said.
            session.send(DbCommand::LoadSchemas);
            let after = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
            assert!(matches!(after, Ok(None) | Err(_)), "{what}: {after:?}");
        }
    }
}
