//! A peek beside a result on a real SQL Server (`DbCommand::Peek`): a few rows of a plain read
//! and whether more follow (the response stopped past them, the session going on), refused
//! unsent inside a transaction (which stays open) and for anything but a plain read, and given
//! up behind a row another session's change locks after the app's short lock wait.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Each test makes `dbo.zz_peek_…` tables of
//! its own and drops them, and any a failed run left.

use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, PeekedRows, Session, SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) {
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
        name: "zz_peek".into(),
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
    open_paged(url, 1000).await
}

/// A query session of `url` with `page` rows a page, opened.
async fn open_paged(url: &str, page: usize) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(page, SessionRole::Query, "zz-peek");
    let session = MssqlDriver.connect(&profile(url), SessionRole::Query, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// Runs `sql` (one batch) as run `id`: its rows (empty for a statement without a result set),
/// or why it failed.
async fn run(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> Result<Vec<Vec<Cell>>, DbError> {
    s.send(DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    loop {
        match next(rx).await {
            DbEvent::Page { id: i, rows, more: false, .. } if i == id => return Ok(rows),
            DbEvent::Page { id: i, .. } if i == id => panic!("{sql}: every row in one page"),
            DbEvent::Done { id: i, .. } if i == id => return Ok(Vec::new()),
            DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
            _ => {}
        }
    }
}

async fn peek(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    max_rows: usize,
) -> Result<PeekedRows, DbError> {
    s.send(DbCommand::Peek { id, sql: sql.to_string(), max_rows });
    loop {
        if let DbEvent::Peeked { id: i, result } = next(rx).await
            && i == id
        {
            return result;
        }
    }
}

fn text(v: &str) -> Cell {
    Some(v.to_string())
}

/// Up to the cap and whether more follow, none, and only a plain read: the session goes on
/// after a response stopped past the cap, with no transaction left open.
#[tokio::test]
async fn a_peek_reads_up_to_its_rows_outside_a_transaction() {
    let Some(url) = url("a_peek_reads_up_to_its_rows_outside_a_transaction") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_peek_rows").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_peek_rows (id int NOT NULL PRIMARY KEY, name nvarchar(20) NULL)")
        .await
        .unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_peek_rows VALUES (1, N'a'), (2, N'b'), (3, NULL), (4, N'é')")
        .await
        .unwrap();
    let p = peek(&s, &mut rx, 4, "SELECT * FROM dbo.zz_peek_rows WHERE id >= 2", 2).await.expect("rows");
    assert_eq!(p.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "name"]);
    assert_eq!(p.rows.len(), 2);
    assert!(p.more, "a third row follows");
    assert_eq!(
        run(&s, &mut rx, 5, "SELECT @@TRANCOUNT, COUNT(*) FROM dbo.zz_peek_rows").await,
        Ok(vec![vec![text("0"), text("4")]])
    );
    let p = peek(&s, &mut rx, 6, "SELECT * FROM dbo.zz_peek_rows WHERE id = 4", 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("4"), text("é")]]);
    assert!(!p.more);
    let p = peek(&s, &mut rx, 7, "SELECT * FROM dbo.zz_peek_rows WHERE id > 99", 100).await.expect("no rows");
    assert!(p.rows.is_empty() && !p.more && p.columns.len() == 2);
    for (id, sql) in [
        (8, "DELETE FROM dbo.zz_peek_rows"),
        (9, "SELECT * FROM dbo.zz_peek_rows; DELETE FROM dbo.zz_peek_rows"),
        (10, "UPDATE dbo.zz_peek_rows SET name = N'x' OUTPUT inserted.*"),
    ] {
        let got = peek(&s, &mut rx, id, sql, 10).await;
        assert!(matches!(got, Err(DbError::NotSupported | DbError::NotRepeatable(_))), "{sql}: {got:?}");
    }
    assert_eq!(
        run(&s, &mut rx, 11, "SELECT COUNT(*) FROM dbo.zz_peek_rows WHERE name IS NULL OR name <> N'x'").await,
        Ok(vec![vec![text("4")]])
    );
    run(&s, &mut rx, 12, "DROP TABLE IF EXISTS dbo.zz_peek_rows").await.unwrap();
}

/// Inside a transaction: refused, nothing sent, and the transaction is still open.
#[tokio::test]
async fn a_peek_is_refused_while_a_transaction_is_open() {
    let Some(url) = url("a_peek_is_refused_while_a_transaction_is_open") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_peek_tx").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_peek_tx (id int NOT NULL PRIMARY KEY)").await.unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_peek_tx VALUES (1), (2)").await.unwrap();
    run(&s, &mut rx, 4, "BEGIN TRANSACTION; DELETE FROM dbo.zz_peek_tx WHERE id = 1").await.unwrap();
    let got = peek(&s, &mut rx, 5, "SELECT * FROM dbo.zz_peek_tx WHERE id = 2", 100).await;
    assert!(matches!(got, Err(DbError::TxWouldRollBack)), "{got:?}");
    assert_eq!(
        run(&s, &mut rx, 6, "SELECT @@TRANCOUNT, COUNT(*) FROM dbo.zz_peek_tx").await,
        Ok(vec![vec![text("1"), text("1")]])
    );
    run(&s, &mut rx, 7, "ROLLBACK").await.unwrap();
    let p = peek(&s, &mut rx, 8, "SELECT * FROM dbo.zz_peek_tx WHERE id = 1", 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("1")]]);
    run(&s, &mut rx, 9, "DROP TABLE IF EXISTS dbo.zz_peek_tx").await.unwrap();
}

/// Behind a row another session's change not committed yet locks (`READ COMMITTED` waits for
/// it): given up after the app's lock wait, the session's own wait (none) set again after it.
#[tokio::test]
async fn a_peek_gives_up_behind_a_locked_row() {
    let Some(url) = url("a_peek_gives_up_behind_a_locked_row") else { return };
    let (s, mut rx) = open(&url).await;
    let (other, mut orx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_peek_lock").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_peek_lock (id int NOT NULL PRIMARY KEY, v int NOT NULL)").await.unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_peek_lock VALUES (1, 1), (2, 2)").await.unwrap();
    run(&other, &mut orx, 1, "BEGIN TRANSACTION; UPDATE dbo.zz_peek_lock SET v = 10 WHERE id = 1").await.unwrap();
    let start = Instant::now();
    let got = peek(&s, &mut rx, 4, "SELECT * FROM dbo.zz_peek_lock WHERE id = 1", 100).await;
    let waited = start.elapsed();
    assert!(matches!(got, Err(DbError::LockTimeout(_))), "{got:?}");
    assert!(waited >= Duration::from_millis(1500) && waited < Duration::from_secs(5), "{waited:?}");
    assert_eq!(run(&s, &mut rx, 5, "SELECT @@LOCK_TIMEOUT, @@TRANCOUNT").await, Ok(vec![vec![text("-1"), text("0")]]));
    run(&other, &mut orx, 2, "ROLLBACK").await.unwrap();
    let p = peek(&s, &mut rx, 6, "SELECT * FROM dbo.zz_peek_lock WHERE id = 1", 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("1"), text("1")]]);
    run(&s, &mut rx, 7, "DROP TABLE IF EXISTS dbo.zz_peek_lock").await.unwrap();
}

/// Behind a locked row on a session whose own wait is none (`SET LOCK_TIMEOUT 0`, kept as the
/// shorter): stopped at once, without a wait (`LockBusy`), the session's wait set again after
/// it.
#[tokio::test]
async fn a_peek_on_a_session_that_never_waits_stops_without_a_wait() {
    let Some(url) = url("a_peek_on_a_session_that_never_waits_stops_without_a_wait") else { return };
    let table = format!("##zz_peek_stop_{}", std::process::id());
    let (s, mut rx) = open(&url).await;
    let (other, mut orx) = open(&url).await;
    run(&s, &mut rx, 1, &format!("CREATE TABLE {table} (id int NOT NULL PRIMARY KEY, v int NOT NULL)")).await.unwrap();
    run(&s, &mut rx, 2, &format!("INSERT INTO {table} VALUES (1, 1)")).await.unwrap();
    run(&other, &mut orx, 1, &format!("BEGIN TRANSACTION; UPDATE {table} SET v = 10 WHERE id = 1")).await.unwrap();
    run(&s, &mut rx, 3, "SET LOCK_TIMEOUT 0").await.unwrap();
    let start = Instant::now();
    let got = peek(&s, &mut rx, 4, &format!("SELECT * FROM {table} WHERE id = 1"), 100).await;
    assert!(matches!(&got, Err(DbError::LockBusy(m)) if m.contains("Msg 1222")), "{got:?}");
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    assert_eq!(run(&s, &mut rx, 5, "SELECT @@LOCK_TIMEOUT").await, Ok(vec![vec![text("0")]]));
    run(&other, &mut orx, 2, "ROLLBACK").await.unwrap();
    run(&s, &mut rx, 6, &format!("DROP TABLE {table}")).await.unwrap();
}

/// While a result is held (rows still to read): refused at once with `ResultHeld`, sent as the
/// app sends it (judged), and the result goes on paging to its end; a peek after it reads.
#[tokio::test]
async fn a_peek_while_a_result_is_held_is_refused_and_the_result_goes_on() {
    let Some(url) = url("a_peek_while_a_result_is_held_is_refused_and_the_result_goes_on") else { return };
    let (s, mut rx) = open_paged(&url, 10).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_peek_held").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_peek_held (id int NOT NULL PRIMARY KEY)").await.unwrap();
    run(
        &s,
        &mut rx,
        3,
        "INSERT INTO dbo.zz_peek_held SELECT TOP 25 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) FROM sys.all_columns",
    )
    .await
    .unwrap();
    s.send(DbCommand::Execute {
        id: 4,
        statements: vec!["SELECT id FROM dbo.zz_peek_held ORDER BY id".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    let rows = loop {
        match next(&mut rx).await {
            DbEvent::Page { id: 4, rows, more: true, .. } => break rows,
            DbEvent::Page { id: 4, .. } | DbEvent::Failed { id: 4, .. } => panic!("a first page with more"),
            _ => {}
        }
    };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (10, Some("1")));
    let judged = datarig_core::sql::risk::mysql::Judged::Own;
    let refused = DbCommand::Peek { id: 5, sql: "SELECT * FROM dbo.zz_peek_held WHERE id = 1".into(), max_rows: 100 };
    s.send(DbCommand::Judged { judged, dialect: None, command: Box::new(refused) });
    let got = next(&mut rx).await;
    assert!(matches!(got, DbEvent::Peeked { id: 5, result: Err(DbError::ResultHeld) }), "{got:?}");
    s.send(DbCommand::FetchMore { id: 4 });
    let DbEvent::Page { id: 4, rows, more: true, .. } = next(&mut rx).await else { panic!("a second page") };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (10, Some("11")));
    s.send(DbCommand::FetchMore { id: 4 });
    let rows = loop {
        match next(&mut rx).await {
            DbEvent::Page { id: 4, rows, more: false, .. } => break rows,
            DbEvent::Page { id: 4, .. } | DbEvent::Failed { id: 4, .. } => panic!("the last page"),
            _ => {}
        }
    };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (5, Some("21")));
    let p = peek(&s, &mut rx, 6, "SELECT * FROM dbo.zz_peek_held WHERE id = 25", 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("25")]]);
    run(&s, &mut rx, 7, "DROP TABLE IF EXISTS dbo.zz_peek_held").await.unwrap();
}

/// The columns alone (`max_rows` 0) are those of the rows: an identity, a computed column and types of
/// every kind, each with its origin. No row is asked for, so a locked one holds nothing up.
#[tokio::test]
async fn the_columns_alone_are_those_of_the_rows() {
    let Some(url) = url("the_columns_alone_are_those_of_the_rows") else { return };
    let (s, mut rx) = open(&url).await;
    let (other, mut orx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.[zz_peek ]] cols]").await.unwrap();
    run(
        &s,
        &mut rx,
        2,
        "CREATE TABLE dbo.[zz_peek ]] cols] (id int IDENTITY PRIMARY KEY, n decimal(12, 3) NULL, v nvarchar(max) NULL, \
         d datetime2(3) NULL, b varbinary(8) NULL, c AS (n * 2), x xml NULL, r rowversion, [a.b] bit NOT NULL)",
    )
    .await
    .unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.[zz_peek ]] cols] (n, v, [a.b]) VALUES (1.5, N'a', 1)").await.unwrap();
    let sql = "SELECT * FROM [dbo].[zz_peek ]] cols]";
    let rows = peek(&s, &mut rx, 4, sql, 10).await.expect("rows");
    assert_eq!(rows.rows.len(), 1);
    run(&other, &mut orx, 1, "BEGIN TRANSACTION; UPDATE dbo.[zz_peek ]] cols] SET n = 2").await.unwrap();
    let alone = peek(&s, &mut rx, 5, sql, 0).await.expect("the columns");
    run(&other, &mut orx, 2, "ROLLBACK").await.unwrap();
    assert!(alone.rows.is_empty());
    assert_eq!(format!("{:?}", alone.columns), format!("{:?}", rows.columns));
    assert!(alone.columns.len() == 9 && alone.columns.iter().all(|c| c.origin.is_some()), "{:?}", alone.columns);
    run(&s, &mut rx, 6, "DROP TABLE IF EXISTS dbo.[zz_peek ]] cols]").await.unwrap();
}
