//! Manual commit (`TxRule::Manual`, `DbCommand::EndTx`) against a real SQL Server: the session
//! opens a transaction right before the first statement that may write and keeps it open for
//! the user, says it open only once that statement succeeded, rolls back what a failed run
//! opened, says how the server ended a transaction, and ends every level of it when asked.
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` as for `integration_mssql.rs`;
//! unset, each test prints `SKIPPED` (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only
//! global temporary tables (`##zz_…`) are made, and they end with their session.

use datarig_core::driver::{
    ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule, TxStep,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::Duration;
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

/// A query session of `url`, opened.
async fn open(url: &str) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(100, SessionRole::Query, "zz-manual");
    let session = MssqlDriver.connect(&profile(url), SessionRole::Query, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// Every event up to the answer of run `id` (`Page`, `Done` or `Failed`), the answer last.
async fn answer(rx: &mut UnboundedReceiver<DbEvent>, id: u64) -> Vec<DbEvent> {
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

fn send(session: &Session, id: u64, statements: &[&str], tx: TxRule) {
    let statements = statements.iter().map(|s| s.to_string()).collect();
    session.send(DbCommand::Execute { id, statements, paging: PagingMode::NoHold, tx, max_rows: None });
}

/// Run `id` of `statements` under automatic commit: every event up to its answer.
async fn auto(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statements: &[&str]) -> Vec<DbEvent> {
    send(session, id, statements, TxRule::Auto);
    answer(rx, id).await
}

/// The events that come before the session answers a run of its own (`SELECT 0`, id 999):
/// what it said after its last answer, that run's own left out.
async fn idle(session: &Session, rx: &mut UnboundedReceiver<DbEvent>) -> Vec<DbEvent> {
    send(session, 999, &["SELECT 0"], TxRule::Auto);
    let mut events = answer(rx, 999).await;
    events.pop();
    events
}

/// How statement `sql` stands to the transaction, as the app would judge it (near enough for
/// these statements).
fn step(sql: &str) -> TxStep {
    match sql.split_whitespace().next().unwrap_or("").to_ascii_uppercase().as_str() {
        "SELECT" => TxStep::ReadOnly,
        "BEGIN" | "COMMIT" | "ROLLBACK" | "SAVE" | "SET" => TxStep::AsIs,
        _ => TxStep::Open,
    }
}

/// Run `id` of `statements` under manual commit: every event up to its answer and after it.
async fn manual(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statements: &[&str]) -> Vec<DbEvent> {
    let steps = statements.iter().map(|s| step(s)).collect();
    send(session, id, statements, TxRule::Manual { steps, idle_timeout: None });
    let mut events = answer(rx, id).await;
    events.extend(idle(session, rx).await);
    events
}

/// `EndTx` `id`: every event up to its answer and after it.
async fn end(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, commit: bool) -> Vec<DbEvent> {
    session.send(DbCommand::EndTx { id, commit });
    let mut out = Vec::new();
    loop {
        let e = next(rx).await;
        let last = matches!(&e, DbEvent::TxEnded { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id);
        out.push(e);
        if last {
            break;
        }
    }
    out.extend(idle(session, rx).await);
    out
}

/// What the events say of the transaction and the answer, in order, as words.
fn said(events: &[DbEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            DbEvent::ManualBegun { index, .. } => Some(format!("begun {index}")),
            DbEvent::ManualRolledBack { index, .. } => Some(format!("rolled back {index}")),
            DbEvent::Block(open) => Some(format!("block {open}")),
            DbEvent::TxLevels(n) => Some(format!("levels {n}")),
            DbEvent::TxClosedBy { how, .. } => Some(format!("closed {how:?}")),
            DbEvent::TxBeganInside { ended, .. } => Some(format!("inside {ended:?}")),
            DbEvent::TxEnded { outcome, .. } => Some(format!("ended {outcome:?}")),
            DbEvent::Done { .. } | DbEvent::Page { .. } => Some("answer".to_string()),
            DbEvent::Failed { error: DbError::Server(_), .. } => Some("failed".to_string()),
            DbEvent::Failed { error, .. } => Some(format!("failed {error:?}")),
            DbEvent::Lost { .. } => Some("lost".to_string()),
            _ => None,
        })
        .collect()
}

/// The one value the last page of `events` holds.
fn value(events: &[DbEvent]) -> String {
    match events.iter().rev().find(|e| matches!(e, DbEvent::Page { .. })) {
        Some(DbEvent::Page { rows, .. }) => rows[0][0].clone().unwrap_or_default(),
        _ => panic!("a page: {events:?}"),
    }
}

fn table(test: &str) -> String {
    format!("##zz_manual_{}_{test}", std::process::id())
}

/// A table `name` (other sessions see it) of whole numbers, made by `admin`.
async fn made(admin: &Session, rx: &mut UnboundedReceiver<DbEvent>, name: &str) {
    let events = auto(admin, rx, 900, &[&format!("CREATE TABLE {name} (id int PRIMARY KEY)")]).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{events:?}");
}

/// How many committed rows `name` holds, as `admin` sees them without waiting (`READPAST`
/// skips the rows another transaction holds). Under `READ COMMITTED` the server now and then counts a row without
/// asking for its lock, also one that is held, so it is read under a level that always asks.
async fn committed(admin: &Session, rx: &mut UnboundedReceiver<DbEvent>, name: &str) -> String {
    value(&auto(admin, rx, 901, &[&format!("SELECT COUNT(*) FROM {name} WITH (READPAST, REPEATABLEREAD)")]).await)
}

/// `@@TRANCOUNT` of `session`.
async fn trancount(session: &Session, rx: &mut UnboundedReceiver<DbEvent>) -> String {
    value(&auto(session, rx, 902, &["SELECT @@TRANCOUNT"]).await)
}

#[tokio::test]
async fn a_transaction_opens_at_the_first_write_and_ends_when_asked() {
    let Some(env) = env("a_transaction_opens_at_the_first_write_and_ends_when_asked") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("opens");
    made(&admin, &mut arx, &t).await;

    // A read opens nothing.
    let events = manual(&session, &mut rx, 1, &[&format!("SELECT COUNT(*) FROM {t}")]).await;
    assert_eq!(said(&events), ["answer"]);
    // The first write opens it, said open once it succeeded; the next ones run inside it.
    let insert = format!("INSERT INTO {t} VALUES (1)");
    let events = manual(&session, &mut rx, 2, &["SELECT 1", &insert]).await;
    assert_eq!(said(&events), ["begun 1", "block true", "answer"]);
    let events = manual(&session, &mut rx, 3, &[&format!("INSERT INTO {t} VALUES (2)")]).await;
    assert_eq!(said(&events), ["answer"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "0", "nothing is committed yet");
    // Committed when asked.
    assert_eq!(said(&end(&session, &mut rx, 4, true).await), ["ended Committed", "block false"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "2");
    // Rolled back when asked.
    let events = manual(&session, &mut rx, 5, &[&format!("DELETE FROM {t}")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    assert_eq!(said(&end(&session, &mut rx, 6, false).await), ["ended RolledBack", "block false"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "2");
    // Nothing open: nothing to end, nothing sent.
    assert_eq!(said(&end(&session, &mut rx, 7, true).await), ["failed NoTransaction"]);
    // DDL is the server's to undo too: it opens the transaction like a write.
    let events = manual(&session, &mut rx, 8, &[&format!("ALTER TABLE {t} ADD c int NULL")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    assert_eq!(said(&end(&session, &mut rx, 9, false).await), ["ended RolledBack", "block false"]);
    let events = auto(&admin, &mut arx, 10, &[&format!("SELECT COL_LENGTH('tempdb..{t}', 'c')")]).await;
    assert_eq!(value(&events), "", "the column was rolled back");
    session.close();
    admin.close();
}

#[tokio::test]
async fn a_failed_run_rolls_back_what_it_opened_and_never_says_it_open() {
    let Some(env) = env("a_failed_run_rolls_back_what_it_opened_and_never_says_it_open") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("failed");
    made(&admin, &mut arx, &t).await;

    // The opening statement fails: rolled back, never said open.
    let events = manual(&session, &mut rx, 1, &["INSERT INTO zz_no_such_table VALUES (1)"]).await;
    assert_eq!(said(&events), ["failed", "rolled back 0"]);
    assert_eq!(trancount(&session, &mut rx).await, "0");
    // A later statement of the run fails: what the run opened is rolled back after its answer.
    let insert = format!("INSERT INTO {t} VALUES (1)");
    let events = manual(&session, &mut rx, 2, &[&insert, "SELECT 1/0"]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "failed", "rolled back 0", "block false"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "0");
    assert_eq!(trancount(&session, &mut rx).await, "0");
    // A statement the server refuses inside a transaction: the transaction it opened goes.
    let events = manual(&session, &mut rx, 3, &["CREATE DATABASE zz_ed271_manual_never"]).await;
    assert_eq!(said(&events), ["failed", "rolled back 0"]);
    let events =
        auto(&admin, &mut arx, 4, &["SELECT COUNT(*) FROM sys.databases WHERE name = 'zz_ed271_manual_never'"]).await;
    assert_eq!(value(&events), "0");
    // A failure inside a transaction an earlier run opened keeps it (the server undid the
    // statement): no savepoint, nothing rolled back by the session.
    let events = manual(&session, &mut rx, 5, &[&insert]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    let events = manual(&session, &mut rx, 6, &[&insert]).await;
    assert_eq!(said(&events), ["failed"], "a duplicate key undoes the statement only");
    assert_eq!(trancount(&session, &mut rx).await, "1");
    assert_eq!(said(&end(&session, &mut rx, 7, true).await), ["ended Committed", "block false"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "1");
    session.close();
    admin.close();
}

#[tokio::test]
async fn the_server_ending_the_transaction_is_said_as_it_ended_it() {
    let Some(env) = env("the_server_ending_the_transaction_is_said_as_it_ended_it") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("ended");
    made(&admin, &mut arx, &t).await;

    // `XACT_ABORT`: a failure rolls the whole transaction back.
    assert_eq!(said(&manual(&session, &mut rx, 1, &["SET XACT_ABORT ON"]).await), ["answer"]);
    let events = manual(&session, &mut rx, 2, &[&format!("INSERT INTO {t} VALUES (1)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    let events = manual(&session, &mut rx, 3, &[&format!("INSERT INTO {t} VALUES (1)")]).await;
    assert_eq!(said(&events), ["failed", "closed RolledBack", "block false"]);
    // A transaction doomed inside a batch: the server rolls it back as the batch ends.
    let events = manual(&session, &mut rx, 4, &[&format!("INSERT INTO {t} VALUES (2)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    let doomed = "BEGIN TRY SELECT CONVERT(int, 'x') END TRY BEGIN CATCH SELECT XACT_STATE() END CATCH";
    let events = manual(&session, &mut rx, 5, &[doomed]).await;
    assert!(said(&events).ends_with(&["closed RolledBack".to_string(), "block false".to_string()]), "{events:?}");
    assert_eq!(trancount(&session, &mut rx).await, "0");
    assert_eq!(said(&manual(&session, &mut rx, 6, &["SET XACT_ABORT OFF"]).await), ["answer"]);
    // A statement that is not the user's transaction control commits: said committed.
    let events = manual(&session, &mut rx, 7, &[&format!("INSERT INTO {t} VALUES (3)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    let events = manual(&session, &mut rx, 8, &["EXEC sp_executesql N'COMMIT TRANSACTION'"]).await;
    assert!(said(&events).ends_with(&["closed Committed".to_string(), "block false".to_string()]), "{events:?}");
    assert_eq!(committed(&admin, &mut arx, &t).await, "1");
    // The user's own `COMMIT` is not the server's doing.
    let events = manual(&session, &mut rx, 9, &[&format!("INSERT INTO {t} VALUES (4)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    assert_eq!(said(&manual(&session, &mut rx, 10, &["COMMIT TRANSACTION"]).await), ["block false", "answer"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "2");
    session.close();
    admin.close();
}

#[tokio::test]
async fn ending_commits_every_level_and_a_closed_session_commits_nothing() {
    let Some(env) = env("ending_commits_every_level_and_a_closed_session_commits_nothing") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("levels");
    made(&admin, &mut arx, &t).await;

    // Nested: the user's `BEGIN TRANSACTION` inside, a commit ends both levels.
    let events = manual(&session, &mut rx, 1, &[&format!("INSERT INTO {t} VALUES (1)"), "BEGIN TRANSACTION"]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "levels 2", "answer"]);
    assert_eq!(trancount(&session, &mut rx).await, "2");
    // The user's `COMMIT` ends the inner level only: said, the transaction stays.
    assert_eq!(said(&manual(&session, &mut rx, 11, &["COMMIT TRANSACTION"]).await), ["levels 1", "answer"]);
    let events = manual(&session, &mut rx, 12, &["BEGIN TRANSACTION"]).await;
    assert_eq!(said(&events), ["levels 2", "answer"]);
    assert_eq!(said(&end(&session, &mut rx, 2, true).await), ["ended Committed", "block false"]);
    assert_eq!(trancount(&session, &mut rx).await, "0");
    assert_eq!(committed(&admin, &mut arx, &t).await, "1");
    // `IMPLICIT_TRANSACTIONS`: the session's `BEGIN` makes two levels; both end.
    assert_eq!(said(&manual(&session, &mut rx, 3, &["SET IMPLICIT_TRANSACTIONS ON"]).await), ["answer"]);
    let events = manual(&session, &mut rx, 4, &[&format!("INSERT INTO {t} VALUES (2)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "levels 2", "answer"]);
    assert_eq!(said(&end(&session, &mut rx, 5, true).await), ["ended Committed", "block false"]);
    assert_eq!(committed(&admin, &mut arx, &t).await, "2");
    assert_eq!(said(&auto(&session, &mut rx, 6, &["SET IMPLICIT_TRANSACTIONS OFF"]).await), ["answer"]);
    // A session closed with its transaction open: the server rolls it back.
    let events = manual(&session, &mut rx, 7, &[&format!("INSERT INTO {t} VALUES (3)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    session.close();
    drop(rx);
    let mut gone = String::new();
    for _ in 0..50 {
        gone = value(&auto(&admin, &mut arx, 8, &[&format!("SELECT COUNT(*) FROM {t}")]).await);
        if gone == "2" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(gone, "2", "the open transaction was rolled back with its session");
    admin.close();
}

#[tokio::test]
async fn a_cancelled_opening_statement_leaves_no_transaction() {
    let Some(env) = env("a_cancelled_opening_statement_leaves_no_transaction") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("cancel");
    made(&admin, &mut arx, &t).await;

    let slow = format!("INSERT INTO {t} VALUES (1) WAITFOR DELAY '00:00:20'");
    send(&session, 1, &[&slow], TxRule::Manual { steps: vec![TxStep::Open], idle_timeout: None });
    tokio::time::sleep(Duration::from_millis(500)).await;
    session.cancel();
    let mut events = answer(&mut rx, 1).await;
    events.extend(idle(&session, &mut rx).await);
    assert!(
        matches!(
            events.iter().find(|e| matches!(e, DbEvent::Failed { .. })),
            Some(DbEvent::Failed { cancelled: true, .. })
        ),
        "{events:?}"
    );
    assert_eq!(said(&events).last().map(String::as_str), Some("rolled back 0"), "{events:?}");
    assert!(!said(&events).iter().any(|s| s == "block true"), "never said open: {events:?}");
    assert_eq!(trancount(&session, &mut rx).await, "0");
    assert_eq!(committed(&admin, &mut arx, &t).await, "0");
    session.close();
    admin.close();
}

/// Under `XACT_ABORT ON` the server ends the transaction as it takes a cancel: that is said, and the session goes on.
#[tokio::test]
async fn a_cancel_that_ends_the_transaction_leaves_the_session_usable() {
    let Some(env) = env("a_cancel_that_ends_the_transaction_leaves_the_session_usable") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("cancel_abort");
    made(&admin, &mut arx, &t).await;
    assert_eq!(said(&auto(&session, &mut rx, 1, &["SET XACT_ABORT ON"]).await), ["answer"]);
    let events = manual(&session, &mut rx, 2, &[&format!("INSERT INTO {t} VALUES (1)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    send(&session, 3, &["WAITFOR DELAY '00:00:20'"], TxRule::Auto);
    tokio::time::sleep(Duration::from_millis(500)).await;
    session.cancel();
    let mut events = answer(&mut rx, 3).await;
    events.extend(idle(&session, &mut rx).await);
    assert!(events.iter().any(|e| matches!(e, DbEvent::Failed { cancelled: true, .. })), "{events:?}");
    assert_eq!(said(&events), ["failed Cancelled", "closed RolledBack", "block false"]);
    assert_eq!(trancount(&session, &mut rx).await, "0");
    assert_eq!(committed(&admin, &mut arx, &t).await, "0");
    session.close();
    admin.close();
}

/// What a cancel leaves of the transaction that was open is said as the server says it: rolled back with the cancel,
/// or committed by the statement that it stopped, whatever that one did after. Where it goes on, nothing is said.
#[tokio::test]
async fn a_cancel_says_how_the_open_transaction_ended() {
    let Some(env) = env("a_cancel_says_how_the_open_transaction_ended") else { return };
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("cancel_says");
    made(&admin, &mut arx, &t).await;
    let wait = "WAITFOR DELAY '00:00:20'";
    let few = "SELECT TOP 5 a.* FROM sys.all_columns a";
    // 160 MB, more than any buffer on the way holds: the server does not come to what follows them.
    let many = "SELECT TOP 20000 REPLICATE(CAST('x' AS varchar(max)), 8000) AS x FROM sys.all_columns a, sys.objects o";
    let mut cases = vec![
        ("ON", wait.to_string(), Some("RolledBack"), 0),
        ("OFF", wait.to_string(), None, 0),
        ("ON", format!("COMMIT TRANSACTION; {wait}"), Some("Committed"), 1),
        ("OFF", format!("COMMIT TRANSACTION; {wait}"), Some("Committed"), 1),
        ("OFF", format!("ROLLBACK TRANSACTION; {wait}"), Some("RolledBack"), 0),
        ("ON", format!("COMMIT TRANSACTION; BEGIN TRANSACTION; {wait}"), Some("Committed"), 1),
        ("ON", format!("ROLLBACK TRANSACTION; BEGIN TRANSACTION; {wait}"), Some("RolledBack"), 0),
        ("ON", format!("{few}; COMMIT TRANSACTION; BEGIN TRANSACTION; {wait}"), Some("Committed"), 1),
        ("ON", format!("{many}; COMMIT TRANSACTION; BEGIN TRANSACTION; {wait}"), Some("RolledBack"), 0),
    ];
    // Rows that the buffers may hold or not, which differs between systems: whether the server came to the commit is
    // seen by the row that is kept.
    let either = cases.len();
    for n in [500, 2_000, 4_000, 8_000, 20_000] {
        let sql = format!("SELECT TOP {n} a.* FROM sys.all_columns a; COMMIT TRANSACTION; BEGIN TRANSACTION; {wait}");
        cases.push(("ON", sql, Some("RolledBack"), 0));
    }
    for (i, (abort, sql, how, kept)) in cases.iter().enumerate() {
        let (session, mut rx) = open(&env.url).await;
        auto(&admin, &mut arx, 800, &[&format!("DELETE FROM {t}")]).await;
        auto(&session, &mut rx, 1, &[&format!("SET XACT_ABORT {abort}")]).await;
        manual(&session, &mut rx, 2, &[&format!("INSERT INTO {t} VALUES ({i})")]).await;
        send(&session, 3, &[sql], TxRule::Auto);
        tokio::time::sleep(Duration::from_millis(900)).await;
        session.cancel();
        let mut events = answer(&mut rx, 3).await;
        events.extend(idle(&session, &mut rx).await);
        let left = committed(&admin, &mut arx, &t).await;
        let (how, kept) = match i >= either && left == "1" {
            true => (&Some("Committed"), &1),
            false => (how, kept),
        };
        let after: Vec<String> = said(&events).into_iter().filter(|s| s != "answer").collect();
        let want = match how {
            Some(how) => vec!["failed Cancelled".to_string(), format!("closed {how}"), "block false".to_string()],
            None => vec!["failed Cancelled".to_string()],
        };
        assert_eq!(after, want, "{abort} {sql}");
        assert_eq!(trancount(&session, &mut rx).await, if how.is_some() { "0" } else { "1" }, "{abort} {sql}");
        assert_eq!(left, kept.to_string(), "{abort} {sql}");
        session.close();
    }
    admin.close();
}

#[tokio::test]
async fn levels_a_held_result_changed_are_said_once_it_ends() {
    let Some(env) = env("levels_a_held_result_changed_are_said_once_it_ends") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("held");
    made(&admin, &mut arx, &t).await;
    let events = manual(&session, &mut rx, 1, &[&format!("INSERT INTO {t} VALUES (1)")]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    // A batch that adds a level and returns more rows than a page: held (inside the
    // transaction), and ended by the next run.
    let nested = "BEGIN TRANSACTION SELECT TOP 250 a.object_id FROM sys.all_columns a";
    let events = manual(&session, &mut rx, 2, &[nested]).await;
    assert_eq!(said(&events), ["answer", "levels 2"]);
    assert_eq!(said(&end(&session, &mut rx, 3, true).await), ["ended Committed", "block false"]);
    session.close();
    admin.close();
}

/// The result sets of a batch, one after the other, in manual commit: a batch that writes opens
/// the transaction and shows every set; one that fails after its first set keeps the rows the
/// server sent, rolls back what it opened and is never said open.
#[tokio::test]
async fn a_batch_of_several_result_sets_opens_and_rolls_back_as_one_statement() {
    let Some(env) = env("a_batch_of_several_result_sets_opens_and_rolls_back_as_one_statement") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("sets");
    made(&admin, &mut arx, &t).await;
    let sets = |events: &[DbEvent]| -> Vec<(u32, Vec<Vec<Option<String>>>)> {
        events
            .iter()
            .filter_map(|e| match e {
                DbEvent::SetRows { set, rows, .. } => Some((*set, rows.clone())),
                _ => None,
            })
            .collect()
    };

    let batch = format!("INSERT INTO {t} VALUES (1); SELECT 1 AS a; SELECT 2 AS b");
    let events = manual(&session, &mut rx, 1, &[&batch]).await;
    assert_eq!(said(&events), ["begun 0", "block true", "answer"]);
    assert_eq!(value(&events), "1", "the first set is the answer");
    assert_eq!(sets(&events), [(1, vec![vec![Some("2".to_string())]])], "the later set: {events:?}");
    assert_eq!(trancount(&session, &mut rx).await, "1");
    assert_eq!(committed(&admin, &mut arx, &t).await, "0");
    assert_eq!(said(&end(&session, &mut rx, 2, false).await), ["ended RolledBack", "block false"]);

    let batch = format!("INSERT INTO {t} VALUES (2); SELECT 1 AS a; SELECT 1/0 AS b");
    let events = manual(&session, &mut rx, 3, &[&batch]).await;
    assert_eq!(said(&events), ["failed", "rolled back 0"]);
    // The first set's page comes last, before the failure; the failing set shows its columns.
    let mut kept = sets(&events);
    kept.sort_by_key(|(set, _)| *set);
    assert_eq!(kept, [(0, vec![vec![Some("1".to_string())]]), (1, vec![])], "the rows sent stay: {events:?}");
    assert_eq!(trancount(&session, &mut rx).await, "0");
    assert_eq!(committed(&admin, &mut arx, &t).await, "0");
    session.close();
    admin.close();
}

/// A statement that ends the open transaction and begins another inside it: how the first one ended is said, and that
/// the one open now began inside a statement. Levels and savepoints end none.
#[tokio::test]
async fn a_transaction_that_a_statement_ends_and_begins_again_is_another_one() {
    let Some(env) = env("a_transaction_that_a_statement_ends_and_begins_again_is_another_one") else { return };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let t = table("inside");
    made(&admin, &mut arx, &t).await;
    let insert = |n: u32| format!("INSERT INTO {t} VALUES ({n})");
    let again = ["block false", "block true"];
    for (k, (sql, ends, kept)) in [
        (format!("COMMIT; BEGIN TRANSACTION; {}", insert(2)), Some("Committed"), "1"),
        (format!("ROLLBACK; BEGIN TRANSACTION; {}", insert(2)), Some("RolledBack"), "0"),
        // Each of them is another one: what the first did was kept.
        (format!("COMMIT; BEGIN TRANSACTION; {}; ROLLBACK; BEGIN TRANSACTION", insert(2)), Some("Committed"), "1"),
        (format!("BEGIN TRANSACTION; {}; COMMIT", insert(2)), None, "0"),
        (format!("SAVE TRANSACTION a; {}; ROLLBACK TRANSACTION a", insert(2)), None, "0"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 10 * (k as u64 + 1);
        auto(&session, &mut rx, id, &["BEGIN TRANSACTION"]).await;
        auto(&session, &mut rx, id + 1, &[&insert(1)]).await;
        let mut events = auto(&session, &mut rx, id + 2, &[&format!("EXEC('{sql}')")]).await;
        events.extend(idle(&session, &mut rx).await);
        let want: Vec<String> = match ends {
            Some(how) => std::iter::once(format!("inside Some({how})")).chain(again.map(String::from)).collect(),
            None => Vec::new(),
        };
        let got: Vec<String> = said(&events).into_iter().filter(|s| s != "answer").collect();
        assert_eq!(got, want, "{sql}");
        end(&session, &mut rx, id + 3, false).await;
        assert_eq!(committed(&admin, &mut arx, &t).await, kept, "{sql}");
        auto(&admin, &mut arx, id + 4, &[&format!("DELETE FROM {t}")]).await;
    }
    // One that failed after it, in the same batch.
    auto(&session, &mut rx, 80, &["BEGIN TRANSACTION"]).await;
    let sql = format!("EXEC('COMMIT; BEGIN TRANSACTION; {}; SELECT 1/0')", insert(1));
    let mut events = auto(&session, &mut rx, 81, &[&sql]).await;
    events.extend(idle(&session, &mut rx).await);
    assert!(said(&events).contains(&"inside Some(Committed)".to_string()), "{events:?}");
    end(&session, &mut rx, 82, false).await;
    // None was open: what came before the `BEGIN` is committed already.
    let sql = format!("EXEC('{}; BEGIN TRANSACTION; {}')", insert(5), insert(6));
    let mut events = auto(&session, &mut rx, 83, &[&sql]).await;
    events.extend(idle(&session, &mut rx).await);
    // The server calls it an error that the count of transactions is another one, and leaves it open.
    assert_eq!(said(&events), ["failed", "inside None", "block true"], "{events:?}");
    end(&session, &mut rx, 84, false).await;
    assert_eq!(committed(&admin, &mut arx, &t).await, "1");
    // The one that manual commit opened for the statement.
    let sql = format!("EXEC('{}; COMMIT; BEGIN TRANSACTION; {}')", insert(7), insert(8));
    let events = manual(&session, &mut rx, 85, &[&sql]).await;
    assert_eq!(said(&events)[..3], ["inside None", "begun 0", "block true"], "{events:?}");
    end(&session, &mut rx, 86, false).await;
    assert_eq!(committed(&admin, &mut arx, &t).await, "2");
    session.close();
    admin.close();
}
