//! Paging without holding (`PagingMode::NoHold`) against a real SQL Server: a plain read's first
//! page comes after `Released`, its request ended (another session may change the table it read
//! between two pages), and the next pages come from running it again (`Resume`). A result inside
//! a transaction, one paged with holding, a write's and a batch of several statements (its later
//! result sets) are held as before.
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` as for `integration_mssql.rs`;
//! unset, each test prints `SKIPPED` (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only
//! temporary tables (`#zz_…`, `##zz_…`) are made, and they end with their session.

use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule,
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

/// A query session of `url` with pages of 100 rows, opened.
async fn open(url: &str) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(100, SessionRole::Query, "zz-paging");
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

async fn run(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    paging: PagingMode,
) -> Vec<DbEvent> {
    let statements = vec![sql.to_string()];
    session.send(DbCommand::Execute { id, statements, paging, tx: TxRule::Auto, max_rows: None });
    answer(rx, id).await
}

#[allow(clippy::too_many_arguments)]
async fn resume(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    skip: u64,
    paging: PagingMode,
    max_rows: Option<u64>,
) -> Vec<DbEvent> {
    session.send(DbCommand::Resume { id, sql: sql.to_string(), skip, paging, max_rows });
    answer(rx, id).await
}

/// The answer's rows, whether more follow, and whether `Released` came before it.
fn page(events: &[DbEvent]) -> (Vec<Vec<Cell>>, bool, bool) {
    let released = events.iter().any(|e| matches!(e, DbEvent::Released { .. }));
    match events.last() {
        Some(DbEvent::Page { rows, more, .. }) => (rows.clone(), *more, released),
        other => panic!("a page: {other:?} ({events:?})"),
    }
}

/// The first and last values of `rows`.
fn ends(rows: &[Vec<Cell>]) -> (Option<&str>, Option<&str>) {
    (rows.first().and_then(|r| r[0].as_deref()), rows.last().and_then(|r| r[0].as_deref()))
}

/// How many rows [`numbers`] makes: with their padding, more than the server sends before the
/// client reads (so a result held stops the statement on the server, its locks kept).
const ROWS: u64 = 2000;

/// A table of [`ROWS`] numbered rows of 4 kB each, `name` (`##…`: another session sees it), on
/// `session`.
async fn numbers(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, name: &str) {
    let sql = format!(
        "CREATE TABLE {name} (id int PRIMARY KEY, v int NOT NULL, pad nchar(2000) NOT NULL) \
         INSERT INTO {name} (id, v, pad) SELECT TOP {ROWS} ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), 0, N'x' \
         FROM sys.all_columns a CROSS JOIN sys.all_columns b"
    );
    let events = run(session, rx, 900, &sql, PagingMode::NoHold).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{events:?}");
}

/// Whether another session can change table `name` within 3 seconds: it cannot while a request
/// that read the table is still open (its schema stability lock).
async fn altered(admin: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, name: &str) -> bool {
    let sql = format!("SET LOCK_TIMEOUT 3000 ALTER TABLE {name} ADD zz_c{id} int NULL");
    match run(admin, rx, id, &sql, PagingMode::NoHold).await.last() {
        Some(DbEvent::Done { .. }) => true,
        Some(DbEvent::Failed { error: DbError::LockTimeout(_) | DbError::LockBusy(_), .. }) => false,
        other => panic!("the change runs or waits: {other:?}"),
    }
}

fn table(test: &str) -> String {
    format!("##zz_paging_{}_{test}", std::process::id())
}

#[tokio::test]
async fn a_read_paged_without_holding_ends_its_request_and_runs_again_for_its_next_pages() {
    let Some(env) = env("a_read_paged_without_holding_ends_its_request_and_runs_again_for_its_next_pages") else {
        return;
    };
    let (session, mut rx) = open(&env.url).await;
    let (admin, mut arx) = open(&env.admin).await;
    let name = table("released");
    numbers(&session, &mut rx, &name).await;
    let sql = format!("SELECT id, pad FROM {name} ORDER BY id");

    let (rows, more, released) = page(&run(&session, &mut rx, 1, &sql, PagingMode::NoHold).await);
    assert_eq!((ends(&rows), rows.len(), more, released), ((Some("1"), Some("100")), 100, true, true));
    // Nothing of the read is left on the server: another session changes the table at once.
    assert!(altered(&admin, &mut arx, 2, &name).await, "the request ended with its first page");

    let (rows, more, released) = page(&resume(&session, &mut rx, 3, &sql, 100, PagingMode::NoHold, None).await);
    assert_eq!((ends(&rows), rows.len(), more, released), ((Some("101"), Some("200")), 100, true, true));
    assert!(altered(&admin, &mut arx, 4, &name).await, "the run again ended with its page");
    // The last page: nothing more, nothing released.
    let (rows, more, released) = page(&resume(&session, &mut rx, 5, &sql, ROWS - 50, PagingMode::NoHold, None).await);
    assert_eq!((ends(&rows), rows.len(), more, released), ((Some("1951"), Some("2000")), 50, false, false));
    // No more rows than were skipped: an empty last page.
    let (rows, more, released) = page(&resume(&session, &mut rx, 6, &sql, ROWS, PagingMode::NoHold, None).await);
    assert_eq!((rows.len(), more, released), (0, false, false));
    // The cap counts past the rows skipped.
    let (rows, more, _) = page(&resume(&session, &mut rx, 7, &sql, 100, PagingMode::NoHold, Some(30)).await);
    assert_eq!((ends(&rows), rows.len(), more), ((Some("101"), Some("130")), 30, false));
    // The session goes on.
    let (rows, more, _) = page(&run(&session, &mut rx, 8, "SELECT 7", PagingMode::NoHold).await);
    assert_eq!((rows, more), (vec![vec![Some("7".to_string())]], false));
    admin.close();
    session.close();
}

#[tokio::test]
async fn a_result_inside_a_transaction_or_paged_with_holding_is_held() {
    let Some(env) = env("a_result_inside_a_transaction_or_paged_with_holding_is_held") else { return };
    let (session, mut rx) = open(&env.url).await;
    let name = table("held");
    numbers(&session, &mut rx, &name).await;
    let sql = format!("SELECT id, pad FROM {name} ORDER BY id");

    // Paged with holding: the result stays where it stopped (whether the server is still at
    // the statement depends on how much its network buffers took), and its next page is read
    // from there.
    let (rows, more, released) = page(&run(&session, &mut rx, 1, &sql, PagingMode::Hold).await);
    assert_eq!((rows.len(), more, released), (100, true, false));
    session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, more: true, .. } = next(&mut rx).await else { panic!("the second page") };
    assert_eq!(ends(&rows), (Some("101"), Some("200")));
    session.send(DbCommand::ClosePortal { id: 1 });

    // Inside a transaction: held whatever the paging.
    let events = run(&session, &mut rx, 3, "BEGIN TRANSACTION", PagingMode::NoHold).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{events:?}");
    let (rows, more, released) = page(&run(&session, &mut rx, 4, &sql, PagingMode::NoHold).await);
    assert_eq!((rows.len(), more, released), (100, true, false));
    session.send(DbCommand::FetchMore { id: 4 });
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!("the second page") };
    assert_eq!(ends(&rows), (Some("101"), Some("200")));
    session.send(DbCommand::ClosePortal { id: 4 });
    // Run again inside the transaction: refused, nothing sent (a failure could roll it back).
    let events = resume(&session, &mut rx, 5, &sql, 100, PagingMode::NoHold, None).await;
    assert!(
        matches!(events.last(), Some(DbEvent::Failed { error: DbError::TxWouldRollBack, cancelled: false, .. })),
        "{events:?}"
    );
    let events = run(&session, &mut rx, 6, "ROLLBACK", PagingMode::NoHold).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{events:?}");

    // With implicit transactions on, the read itself opens one: held as inside any other.
    let events = run(&session, &mut rx, 7, "SET IMPLICIT_TRANSACTIONS ON", PagingMode::NoHold).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{events:?}");
    let (rows, more, released) = page(&run(&session, &mut rx, 8, &sql, PagingMode::NoHold).await);
    assert_eq!((rows.len(), more, released), (100, true, false), "a read that opened a transaction is held");
    session.send(DbCommand::FetchMore { id: 8 });
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!("the second page") };
    assert_eq!(ends(&rows), (Some("101"), Some("200")));
    session.send(DbCommand::ClosePortal { id: 8 });
    for (id, sql) in [(9, "COMMIT"), (10, "SET IMPLICIT_TRANSACTIONS OFF")] {
        let events = run(&session, &mut rx, id, sql, PagingMode::NoHold).await;
        assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{sql}: {events:?}");
    }
    // Off again: paged without holding again.
    let (_, more, released) = page(&run(&session, &mut rx, 11, &sql, PagingMode::NoHold).await);
    assert_eq!((more, released), (true, true));
    session.close();
}

#[tokio::test]
async fn a_write_that_returns_rows_is_held_and_only_a_repeatable_read_runs_again() {
    let Some(env) = env("a_write_that_returns_rows_is_held_and_only_a_repeatable_read_runs_again") else { return };
    let (session, mut rx) = open(&env.url).await;
    let name = table("write");
    numbers(&session, &mut rx, &name).await;

    // A write with `OUTPUT`: never cut short, held and read to its end.
    let write = format!("UPDATE {name} SET v = v + 1 OUTPUT inserted.id");
    let (rows, more, released) = page(&run(&session, &mut rx, 1, &write, PagingMode::NoHold).await);
    assert_eq!((rows.len(), more, released), (100, true, false));
    let mut read = rows.len() as u64;
    loop {
        session.send(DbCommand::FetchMore { id: 1 });
        let DbEvent::Page { rows, more, .. } = next(&mut rx).await else { panic!("the next page") };
        read += rows.len() as u64;
        if !more {
            break;
        }
    }
    assert_eq!(read, ROWS);
    let sum = format!("SELECT SUM(v) FROM {name}");
    let all = Some(ROWS.to_string());
    let (rows, _, _) = page(&run(&session, &mut rx, 2, &sum, PagingMode::NoHold).await);
    assert_eq!(rows, vec![vec![all.clone()]], "every row was changed");

    // Only a statement that may run again is run again: nothing is sent otherwise.
    for (id, sql) in [(3, write.clone()), (4, format!("SELECT id, GETDATE() FROM {name}"))] {
        let events = resume(&session, &mut rx, id, &sql, 100, PagingMode::NoHold, None).await;
        assert!(
            matches!(events.last(), Some(DbEvent::Failed { error: DbError::NotRepeatable(_), cancelled: false, .. })),
            "{sql}: {events:?}"
        );
    }
    let (rows, _, _) = page(&run(&session, &mut rx, 5, &sum, PagingMode::NoHold).await);
    assert_eq!(rows, vec![vec![all]], "the write did not run again");
    session.close();
}

/// Every event of run `id` from its first answer on, its first set fetched to its end: the
/// first set's rows in all, the later sets' (set, rows), whether `Released` came, and the end
/// (`Page` with no more, or `Failed`).
async fn to_end(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
) -> (usize, Vec<(u32, usize)>, bool, DbEvent) {
    let mut events = run(session, rx, id, sql, PagingMode::NoHold).await;
    let (mut first, mut later, mut released) = (0, Vec::new(), false);
    loop {
        let mut more = false;
        for e in events {
            match e {
                DbEvent::Released { .. } => released = true,
                DbEvent::Page { rows, more: true, .. } => (first, more) = (first + rows.len(), true),
                DbEvent::SetRows { set: 0, rows, .. } => first += rows.len(),
                DbEvent::SetRows { set, rows, .. } => later.push((set, rows.len())),
                DbEvent::Page { ref rows, more: false, .. } => return (first + rows.len(), later, released, e),
                e @ DbEvent::Failed { .. } => return (first, later, released, e),
                _ => {}
            }
        }
        assert!(more, "the run goes on");
        session.send(DbCommand::FetchMore { id });
        events = answer(rx, id).await;
    }
}

/// Paged without holding, a batch of several statements is held all the same: stopping its
/// request after the first page would lose its later result sets. Its first set longer than a
/// page comes whole, the later set before its last page; a failure after them keeps every row
/// the server sent. A read of one statement is still released.
#[tokio::test]
async fn a_batch_of_several_result_sets_is_held_without_holding_paging() {
    let Some(env) = env("a_batch_of_several_result_sets_is_held_without_holding_paging") else { return };
    let (session, mut rx) = open(&env.url).await;
    let big = "SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_columns";
    let (first, later, released, end) = to_end(&session, &mut rx, 1, &format!("{big}; SELECT 9 AS z")).await;
    assert_eq!((first, later, released), (250, vec![(1, 1)], false), "{end:?}");
    assert!(matches!(end, DbEvent::Page { more: false, .. }), "{end:?}");
    let sql = format!("{big}; SELECT 1 AS one; SELECT 1 / 0 AS z");
    let (first, later, released, end) = to_end(&session, &mut rx, 2, &sql).await;
    assert_eq!((first, released), (250, false), "every row of the first set: {end:?}");
    assert_eq!(later.first(), Some(&(1, 1)), "{later:?}");
    assert!(matches!(end, DbEvent::Failed { cancelled: false, .. }), "{end:?}");
    let events = run(&session, &mut rx, 3, big, PagingMode::NoHold).await;
    let (rows, more, released) = page(&events);
    assert_eq!((rows.len(), more, released), (100, true, true), "one statement: released");
    session.close();
}
