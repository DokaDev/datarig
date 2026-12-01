//! What the vendored tiberius does against a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs): a login over each TLS mode, the certificate checked by
//! `datarig_tls`, a wrong password, a cancel after the result stream was dropped, and the
//! transaction changes the server reports.
//!
//! `DATARIG_TEST_MSSQL_URL` (`mssql://datarig:Datarig-pw-1@127.0.0.1:51433/shop` with
//! dev/docker-compose.yml's `sqlserver`) and `DATARIG_TEST_MSSQL_ADMIN_URL`
//! (`mssql://sa:Datarig-sa-1@127.0.0.1:51433/master`, to look at the test's session from the
//! side). Unset: each test prints `SKIPPED` and returns; with `DATARIG_REQUIRE_MSSQL=1` (CI) it
//! fails instead. Nothing is written to the server.

use datarig_core::tls::{TlsMode, TlsProblem, TlsSettings};
use datarig_driver_mssql::tls;
use futures::TryStreamExt;
use std::io::Write;
use std::time::{Duration, Instant};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel, TransactionEvent};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type Conn = Client<Compat<TcpStream>>;

/// A server's address and a login, from an `mssql://user:password@host:port/database` URL.
#[derive(Clone, Debug)]
struct Target {
    user: String,
    password: String,
    host: String,
    port: u16,
    database: String,
}

impl Target {
    fn parse(url: &str) -> Self {
        let rest = url.strip_prefix("mssql://").expect("an mssql:// URL");
        let (login, rest) = rest.rsplit_once('@').expect("user:password@ in the URL");
        let (user, password) = login.split_once(':').expect("user:password in the URL");
        let (address, database) = rest.split_once('/').unwrap_or((rest, "master"));
        let (host, port) = address.rsplit_once(':').expect("host:port in the URL");
        Target {
            user: user.into(),
            password: password.into(),
            host: host.into(),
            port: port.parse().expect("a port number"),
            database: database.into(),
        }
    }
}

struct Env {
    user: Target,
    admin: Target,
}

fn env(test: &str) -> Option<Env> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match (var("DATARIG_TEST_MSSQL_URL"), var("DATARIG_TEST_MSSQL_ADMIN_URL")) {
        (Some(user), Some(admin)) => Some(Env { user: Target::parse(&user), admin: Target::parse(&admin) }),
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

fn settings(mode: TlsMode) -> TlsSettings {
    TlsSettings { mode, ..TlsSettings::plain() }
}

async fn connect(target: &Target, mode: TlsMode) -> Result<Conn, tiberius::error::Error> {
    let mut config = Config::new();
    config.host(&target.host);
    config.port(target.port);
    config.database(&target.database);
    config.authentication(AuthMethod::sql_server(&target.user, &target.password));
    config.application_name("datarig-probe");
    config.client_name("datarig-probe");
    config.handshake_timeout(Some(Duration::from_secs(30)));
    tls::configure(&mut config, &settings(mode), &target.host).expect("usable TLS settings");
    let tcp = TcpStream::connect((target.host.as_str(), target.port)).await?;
    tcp.set_nodelay(true)?;
    Client::connect(config, tcp.compat_write()).await
}

/// The first column of the first row of `sql`'s first result, as text.
async fn one(client: &mut Conn, sql: &str) -> Option<String> {
    let row = client.simple_query(sql).await.expect(sql).into_row().await.expect(sql)?;
    match row.try_get::<&str, _>(0) {
        Ok(text) => text.map(str::to_string),
        Err(_) => row.try_get::<i32, _>(0).expect(sql).map(|n| n.to_string()),
    }
}

async fn session_id(client: &mut Conn) -> String {
    one(client, "SELECT CAST(@@SPID AS int)").await.expect("a session id")
}

/// Whether the server encrypts session `spid`'s traffic, asked from the side.
async fn encrypted(admin: &mut Conn, spid: &str) -> String {
    one(admin, &format!("SELECT encrypt_option FROM sys.dm_exec_connections WHERE session_id = {spid}"))
        .await
        .expect("the session's connection")
}

#[tokio::test]
async fn each_tls_mode_logs_in_and_gets_what_it_asked_for() {
    let Some(env) = env("each_tls_mode_logs_in_and_gets_what_it_asked_for") else { return };
    let mut admin = connect(&env.admin, TlsMode::Require).await.expect("the admin login");
    let version = one(&mut admin, "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128))").await;
    let _ = writeln!(std::io::stderr(), "PROBE server {version:?}");

    for mode in [TlsMode::Disable, TlsMode::Prefer, TlsMode::Require] {
        let mut client = connect(&env.user, mode).await.unwrap_or_else(|e| panic!("{mode:?}: {e}"));
        let answer = client.server_encryption();
        let got = client.negotiated_encryption();
        let spid = session_id(&mut client).await;
        let on_server = encrypted(&mut admin, &spid).await;
        let _ = writeln!(
            std::io::stderr(),
            "PROBE {mode:?}: server answered {answer:?}, took {got:?}, the server says encrypt_option {on_server}"
        );
        // A server that does not force encryption answers in kind (`NOT_SUP` to `NOT_SUP`,
        // `OFF` to `OFF`, `ON` to `ON`); one that forces it answers `REQ`, which `disable` must
        // not have reached here with.
        match (mode, answer) {
            // Nothing encrypted, the login neither.
            (TlsMode::Disable, Some(EncryptionLevel::NotSupported | EncryptionLevel::Off)) => {
                assert_eq!(got, Some(EncryptionLevel::NotSupported));
                assert_eq!(on_server, "FALSE");
            }
            // The login encrypted, then plain.
            (TlsMode::Prefer, Some(EncryptionLevel::Off)) => {
                assert_eq!(got, Some(EncryptionLevel::Off));
                assert_eq!(on_server, "FALSE");
            }
            (TlsMode::Prefer | TlsMode::Require, Some(EncryptionLevel::On | EncryptionLevel::Required)) => {
                assert_eq!(got, Some(EncryptionLevel::On), "{mode:?}");
                assert_eq!(on_server, "TRUE", "{mode:?}");
            }
            (mode, answer) => panic!("{mode:?}: the server answered {answer:?}"),
        }
        assert_eq!(one(&mut client, "SELECT DB_NAME()").await.as_deref(), Some(env.user.database.as_str()));
    }
}

#[tokio::test]
async fn the_certificate_is_checked_by_datarig_tls() {
    let Some(env) = env("the_certificate_is_checked_by_datarig_tls") else { return };
    // The server's own self-signed certificate: no system trusts it.
    let err = connect(&env.user, TlsMode::VerifyFull).await.expect_err("an untrusted certificate refused");
    assert_eq!(tls::problem(&err, &env.user.host), Some(TlsProblem::Untrusted), "{err:?}");
}

#[tokio::test]
async fn a_wrong_password_is_the_servers_login_error() {
    let Some(env) = env("a_wrong_password_is_the_servers_login_error") else { return };
    let wrong = Target { password: "not-the-password".into(), ..env.user.clone() };
    let err = connect(&wrong, TlsMode::Require).await.expect_err("a wrong password refused");
    assert_eq!(err.code(), Some(18456), "{err:?}");
    assert_eq!(tls::problem(&err, &wrong.host), None);
}

/// A batch that runs `seconds` before it answers.
fn waitfor(seconds: u32) -> String {
    format!("WAITFOR DELAY '00:00:{seconds:02}'; SELECT 1")
}

#[tokio::test]
async fn a_cancel_after_the_request_was_dropped_stops_it_and_keeps_the_connection() {
    let Some(env) = env("a_cancel_after_the_request_was_dropped_stops_it_and_keeps_the_connection") else { return };
    let mut client = connect(&env.user, TlsMode::Require).await.expect("a login");
    // The request is sent, and its answer not awaited past a second: the future is dropped.
    let waiting = tokio::time::timeout(Duration::from_secs(1), async {
        client.simple_query(waitfor(30)).await?.into_results().await
    })
    .await;
    assert!(waiting.is_err(), "the batch answered within a second: {waiting:?}");
    let start = Instant::now();
    client.cancel_query().await.expect("the cancel");
    let took = start.elapsed();
    let _ = writeln!(std::io::stderr(), "PROBE cancel after a dropped WAITFOR: acknowledged in {took:?}");
    assert!(took < Duration::from_secs(10), "the server went on waiting: {took:?}");
    assert_eq!(one(&mut client, "SELECT 7").await.as_deref(), Some("7"));
}

#[tokio::test]
async fn a_cancel_after_a_result_stream_was_dropped_midway_keeps_the_connection() {
    let Some(env) = env("a_cancel_after_a_result_stream_was_dropped_midway_keeps_the_connection") else { return };
    let mut client = connect(&env.user, TlsMode::Require).await.expect("a login");
    let rows = "SELECT TOP (5000000) CAST(a.object_id AS int) AS n, REPLICATE(N'x', 200) AS pad \
                FROM sys.all_objects a CROSS JOIN sys.all_objects b CROSS JOIN sys.all_objects c";
    {
        let mut stream = client.simple_query(rows).await.expect("the query").into_row_stream();
        // A few rows read, then the stream dropped in the middle of the result.
        for _ in 0..1000 {
            stream.try_next().await.expect("a row").expect("more rows");
        }
    }
    let start = Instant::now();
    client.cancel_query().await.expect("the cancel");
    let took = start.elapsed();
    let _ = writeln!(std::io::stderr(), "PROBE cancel after a dropped result stream: acknowledged in {took:?}");
    assert!(took < Duration::from_secs(20), "the server went on sending: {took:?}");
    assert_eq!(one(&mut client, "SELECT 7").await.as_deref(), Some("7"));
    assert_eq!(one(&mut client, "SELECT N'still here'").await.as_deref(), Some("still here"));
}

#[tokio::test]
async fn the_servers_transaction_changes_are_reported_in_order() {
    let Some(env) = env("the_servers_transaction_changes_are_reported_in_order") else { return };
    let mut client = connect(&env.user, TlsMode::Require).await.expect("a login");
    assert!(client.take_transaction_events().is_empty(), "none at login");
    assert!(!client.in_transaction());

    client.simple_query("BEGIN TRANSACTION").await.unwrap().into_results().await.unwrap();
    assert_eq!(client.take_transaction_events(), [TransactionEvent::Begin]);
    assert!(client.in_transaction());
    client.simple_query("ROLLBACK").await.unwrap().into_results().await.unwrap();
    assert_eq!(client.take_transaction_events(), [TransactionEvent::Rollback]);
    assert!(!client.in_transaction());

    // Both in one batch, in order; then nothing more until the next change.
    client.simple_query("BEGIN TRANSACTION; COMMIT").await.unwrap().into_results().await.unwrap();
    assert_eq!(client.take_transaction_events(), [TransactionEvent::Begin, TransactionEvent::Commit]);
    assert!(client.take_transaction_events().is_empty());

    // An implicit transaction begins with the first statement that needs one.
    client.simple_query("SET IMPLICIT_TRANSACTIONS ON").await.unwrap().into_results().await.unwrap();
    assert!(client.take_transaction_events().is_empty());
    client.simple_query("SELECT COUNT(*) FROM sys.objects").await.unwrap().into_results().await.unwrap();
    let implicit = client.take_transaction_events();
    let _ = writeln!(std::io::stderr(), "PROBE a SELECT under IMPLICIT_TRANSACTIONS ON: {implicit:?}");
    client
        .simple_query("IF @@TRANCOUNT > 0 ROLLBACK; SET IMPLICIT_TRANSACTIONS OFF")
        .await
        .unwrap()
        .into_results()
        .await
        .unwrap();
    assert!(!client.in_transaction());
}
