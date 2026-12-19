//! Databases on a real SQL Server (2022 and 2025 in CI's `integration (SQL Server)` jobs): the
//! metadata session lists the databases the login may open, a session opens in the database
//! its context names and says where it is, and one that cannot be opened fails the connect (a
//! typed `USE` is refused: `run_mssql.rs`).
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` as for `integration_mssql.rs`
//! (the login reaches `shop` and `datarig`); unset, each test prints `SKIPPED` (with
//! `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only temporary tables are made.

use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbEvent, Driver, PagingMode, Session, SessionContext, SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn url(test: &str) -> Option<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match var("DATARIG_TEST_MSSQL_URL") {
        Some(url) => Some(url),
        None => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

fn profile(url: &str) -> ConnectionConfig {
    ConnectionConfig {
        name: "zz_mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    }
}

/// The next event, within 30 seconds.
async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("an event in time").expect("an event")
}

fn options(role: SessionRole, database: Option<&str>) -> ConnectOptions {
    let mut opts = ConnectOptions::new(100, role, "zz-contexts");
    opts.context = SessionContext { database: database.map(str::to_string), schema: None };
    opts
}

/// A session of `role` in `database` (`None`: the profile's), with every event up to
/// `Connected` and the one right after it, or the connect's failure.
async fn open(
    url: &str,
    role: SessionRole,
    database: Option<&str>,
) -> (Session, UnboundedReceiver<DbEvent>, Vec<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let session = MssqlDriver.connect(&profile(url), role, options(role, database), events);
    let mut seen = Vec::new();
    loop {
        let e = next(&mut rx).await;
        let end = matches!(e, DbEvent::Connected | DbEvent::ConnectFailed { .. });
        seen.push(e);
        if end {
            break;
        }
    }
    (session, rx, seen)
}

fn execute(id: u64, statements: &[&str]) -> DbCommand {
    DbCommand::Execute {
        id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    }
}

/// Every event up to the run's answer, the answer last.
async fn run(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statements: &[&str]) -> Vec<DbEvent> {
    session.send(execute(id, statements));
    let mut out = Vec::new();
    loop {
        let e = next(rx).await;
        let last = matches!(&e, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id);
        out.push(e);
        if last {
            return out;
        }
    }
}

/// The one value a run answered.
fn value(events: &[DbEvent]) -> Cell {
    match events.last() {
        Some(DbEvent::Page { rows, more: false, .. }) if rows.len() == 1 && rows[0].len() == 1 => rows[0][0].clone(),
        other => panic!("one value: {other:?} ({events:?})"),
    }
}

/// The database a session is in, as the server says.
async fn database_of(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64) -> Cell {
    value(&run(session, rx, id, &["SELECT DB_NAME()"]).await)
}

#[tokio::test]
async fn a_session_opens_in_the_database_its_context_names_and_says_so() {
    let Some(url) = url("a_session_opens_in_the_database_its_context_names_and_says_so") else { return };
    for role in [SessionRole::Query, SessionRole::Meta] {
        let (session, mut rx, mut seen) = open(&url, role, Some("datarig")).await;
        assert!(matches!(seen.last(), Some(DbEvent::Connected)), "{role:?}: {seen:?}");
        seen.push(next(&mut rx).await);
        let context = seen.iter().find_map(|e| match e {
            DbEvent::Context { database, schemas } => Some((database.clone(), schemas.clone())),
            _ => None,
        });
        assert_eq!(context, Some(("datarig".to_string(), vec!["dbo".to_string()])), "{role:?}: {seen:?}");
        if role == SessionRole::Query {
            assert_eq!(database_of(&session, &mut rx, 1).await.as_deref(), Some("datarig"));
        }
        session.close();
    }
    // The profile's own database: nothing to say.
    let (session, mut rx, _) = open(&url, SessionRole::Query, None).await;
    assert_eq!(database_of(&session, &mut rx, 1).await.as_deref(), Some("shop"));
    session.close();
}

#[tokio::test]
async fn a_database_that_cannot_be_opened_fails_the_connect() {
    let Some(url) = url("a_database_that_cannot_be_opened_fails_the_connect") else { return };
    for db in ["zz_no_such_database", "model"] {
        let (_session, _rx, seen) = open(&url, SessionRole::Query, Some(db)).await;
        assert!(matches!(seen.last(), Some(DbEvent::ConnectFailed { .. })), "{db}: {seen:?}");
        assert!(!seen.iter().any(|e| matches!(e, DbEvent::Connected)), "{db}: {seen:?}");
    }
}

#[tokio::test]
async fn the_metadata_session_lists_the_databases_the_login_may_open() {
    let Some(url) = url("the_metadata_session_lists_the_databases_the_login_may_open") else { return };
    let (session, mut rx, seen) = open(&url, SessionRole::Meta, None).await;
    assert!(matches!(seen.last(), Some(DbEvent::Connected)), "{seen:?}");
    session.send(DbCommand::LoadDatabases);
    let listed = loop {
        if let DbEvent::Databases(r) = next(&mut rx).await {
            break r.expect("the databases");
        }
    };
    for db in ["datarig", "master", "shop", "tempdb"] {
        assert!(listed.contains(&db.to_string()), "{db} in {listed:?}");
    }
    // `model` takes no user's session (HAS_DBACCESS is 0 for a login that is no administrator).
    assert!(!listed.contains(&"model".to_string()), "{listed:?}");
    let mut sorted = listed.clone();
    sorted.sort();
    assert_eq!(listed, sorted);
    session.close();
}
