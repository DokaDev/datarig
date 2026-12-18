//! The app's own reads of a table on a real SQL Server (2022 and 2025 in CI's `integration (SQL
//! Server)` jobs), in the statements the app writes for them: a count and a value count (outside
//! a transaction; refused inside one, which stays open; stopped behind another session's lock
//! and at a time limit, the session's own lock wait set again after), the allowlist's check, an
//! export by a composite key while another session writes between its chunks, an export that
//! refuses a write and stops when the file fails, a value count of values the session's
//! `TEXTSIZE` may cut (refused), and a filter's patterns, which match `[`, `%` and `_` as text.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Each test makes `dbo.zz_own_…` tables of
//! its own (the tests run side by side) and drops them, and any a failed run left.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, ExportBatch, ExportGuard, PagingMode,
    Session, SessionRole, TxRule,
};
use datarig_core::export::keyset::Keyset;
use datarig_core::profile::ConnectionConfig;
use datarig_core::query::{
    CaseMode, CmpOp, ColumnFacts, ColumnKind, Cond, GroupCount, Query, TableName, Target, Value, compile, group_count,
    like_contains, like_starts_with, render,
};
use datarig_core::sql::dialect::{Dialect, Language};
use datarig_core::sql::risk::Classifier;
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
        name: "zz_own".into(),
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
    let opts = ConnectOptions::new(1000, SessionRole::Query, "zz-own");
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
    Ok(run_columns(s, rx, id, sql).await?.1)
}

/// [`run`], with the result's columns.
async fn run_columns(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
) -> Result<(Vec<ColumnMeta>, Vec<Vec<Cell>>), DbError> {
    s.send(DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    loop {
        match next(rx).await {
            DbEvent::Page { id: i, columns, rows, more: false, .. } if i == id => {
                return Ok((columns.unwrap_or_default(), rows));
            }
            DbEvent::Page { id: i, .. } if i == id => panic!("{sql}: every row in one page"),
            DbEvent::Done { id: i, .. } if i == id => return Ok((Vec::new(), Vec::new())),
            DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
            _ => {}
        }
    }
}

fn text(v: &str) -> Cell {
    Some(v.to_string())
}

fn table(name: &str) -> TableName {
    TableName { database: None, schema: "dbo".into(), name: name.into() }
}

/// What the app knows of a table's columns, for its statements.
fn target(columns: &[(&str, ColumnKind)]) -> Target {
    Target::new(Dialect::Mssql, columns.iter().map(|(n, k)| ColumnFacts::new(*n, *k)).collect())
}

fn classifier() -> Classifier {
    Classifier::new(Language::Sql(Dialect::Mssql))
}

/// The count the app asks of a table's rows.
fn count_sql(name: &str, t: &Target) -> String {
    let read = compile(&Query::table(table(name)), t).sql;
    classifier().count_query(&read).expect("a count of a table read")
}

async fn counted(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    limit: Option<Duration>,
) -> (Result<u64, DbError>, bool) {
    s.send(DbCommand::Count { id, sql: sql.to_string(), limit });
    loop {
        if let DbEvent::Counted { id: i, result, snapshot } = next(rx).await
            && i == id
        {
            return (result, snapshot);
        }
    }
}

/// A count and a value count read the table's rows as committed; inside a transaction they are
/// refused unsent and the transaction stays open; the allowlist's check answers by the text.
#[tokio::test]
async fn a_count_and_a_value_count_read_outside_a_transaction_only() {
    let Some(url) = url("a_count_and_a_value_count_read_outside_a_transaction_only") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_count").await.expect("dropped");
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_count (id int NOT NULL PRIMARY KEY, name nvarchar(20) NULL)")
        .await
        .unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_own_count VALUES (1, N'a'), (2, N'a'), (3, N'b'), (4, NULL), (5, N'é')")
        .await
        .unwrap();
    let t = target(&[("id", ColumnKind::Number), ("name", ColumnKind::Text)]);
    let count = count_sql("zz_own_count", &t);
    assert_eq!(counted(&s, &mut rx, 4, &count, None).await, (Ok(5), false));
    let name = ColumnMeta::new("name".into(), "nvarchar".into(), datarig_core::driver::ValueKind::Text, None);
    let grouped = group_count(&GroupCount {
        table: &table("zz_own_count"),
        target: &t,
        column: &name,
        enum_known: false,
        other: Some("[id] > 1"),
        classifier: &classifier(),
        read_only: false,
    })
    .expect("a value count");
    s.send(DbCommand::GroupCount { id: 5, sql: grouped.clone(), limit: Some(Duration::from_secs(10)) });
    let counts = loop {
        if let DbEvent::GroupCounted { id: 5, result, snapshot } = next(&mut rx).await {
            assert!(!snapshot);
            break result.expect("values counted");
        }
    };
    let mut got: Vec<(Cell, u64, Option<u64>)> =
        counts.values.iter().map(|v| (v.value.clone(), v.rows, v.bytes)).collect();
    got.sort();
    assert_eq!(got, [(None, 1, None), (text("a"), 1, Some(2)), (text("b"), 1, Some(2)), (text("é"), 1, Some(2))]);
    assert!(!counts.more);
    // The allowlist's check: by the text alone.
    s.send(DbCommand::CheckRepeat { id: 6, sql: count.clone() });
    s.send(DbCommand::CheckRepeat { id: 7, sql: "SELECT * FROM dbo.zz_own_count WHERE id = @x".into() });
    for (id, ok) in [(6, true), (7, false)] {
        loop {
            if let DbEvent::RepeatChecked { id: i, result } = next(&mut rx).await
                && i == id
            {
                assert_eq!(result.is_ok(), ok, "{id}: {result:?}");
                break;
            }
        }
    }
    // Inside a transaction: refused, nothing sent, and the transaction is still open.
    run(&s, &mut rx, 8, "BEGIN TRANSACTION; DELETE FROM dbo.zz_own_count WHERE id = 1").await.unwrap();
    assert_eq!(counted(&s, &mut rx, 9, &count, None).await, (Err(DbError::TxWouldRollBack), false));
    s.send(DbCommand::GroupCount { id: 10, sql: grouped, limit: None });
    loop {
        if let DbEvent::GroupCounted { id: 10, result, .. } = next(&mut rx).await {
            assert_eq!(result, Err(DbError::TxWouldRollBack));
            break;
        }
    }
    assert_eq!(
        run(&s, &mut rx, 11, "SELECT @@TRANCOUNT, COUNT(*) FROM dbo.zz_own_count").await,
        Ok(vec![vec![text("1"), text("4")]])
    );
    run(&s, &mut rx, 12, "ROLLBACK").await.unwrap();
    assert_eq!(counted(&s, &mut rx, 13, &count, None).await, (Ok(5), false));
    run(&s, &mut rx, 14, "DROP TABLE IF EXISTS dbo.zz_own_count").await.unwrap();
}

/// The value count of a column, as the app sends it.
async fn value_counted(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
) -> Result<Vec<(Cell, u64)>, DbError> {
    s.send(DbCommand::GroupCount { id, sql: sql.to_string(), limit: Some(Duration::from_secs(10)) });
    loop {
        if let DbEvent::GroupCounted { id: i, result, .. } = next(rx).await
            && i == id
        {
            let mut got: Vec<(Cell, u64)> = result?.values.iter().map(|v| (v.value.clone(), v.rows)).collect();
            got.sort();
            return Ok(got);
        }
    }
}

/// Under a `TEXTSIZE` the session limits, a value count of an `nvarchar(max)` column is refused
/// (it listed two values both cut to `01234` before, which a filter would take as whole); a
/// sized column is counted as before; with the limit lifted the values are counted whole again.
/// An export's columns say their values may have come cut.
#[tokio::test]
async fn values_the_sessions_textsize_may_cut_are_not_counted() {
    let Some(url) = url("values_the_sessions_textsize_may_cut_are_not_counted") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_cut").await.expect("dropped");
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_cut (id int NOT NULL PRIMARY KEY, nv nvarchar(max), n nvarchar(20))")
        .await
        .unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_own_cut VALUES (1, N'0123456789ABCDEFGHIJ', N'a'), (2, N'01234', N'a')")
        .await
        .unwrap();
    let t = target(&[("id", ColumnKind::Number), ("nv", ColumnKind::Text), ("n", ColumnKind::Text)]);
    let counts = |name: &str, type_name: &str| {
        let column = ColumnMeta::new(name.into(), type_name.into(), datarig_core::driver::ValueKind::Text, None);
        group_count(&GroupCount {
            table: &table("zz_own_cut"),
            target: &t,
            column: &column,
            enum_known: false,
            other: None,
            classifier: &classifier(),
            read_only: false,
        })
        .expect("a value count")
    };
    let (nv, n) = (counts("nv", "nvarchar"), counts("n", "nvarchar"));
    let whole = Ok(vec![(text("01234"), 1), (text("0123456789ABCDEFGHIJ"), 1)]);
    assert_eq!(value_counted(&s, &mut rx, 4, &nv).await, whole);
    run(&s, &mut rx, 5, "SET TEXTSIZE 10").await.unwrap();
    assert_eq!(value_counted(&s, &mut rx, 6, &nv).await, Err(DbError::ValuesMayBeCut));
    assert_eq!(value_counted(&s, &mut rx, 7, &n).await, Ok(vec![(text("a"), 2)]));
    let read = compile(&Query::table(table("zz_own_cut")), &t).sql;
    let (sink, mut batches) = tokio::sync::mpsc::channel(2);
    s.send(DbCommand::Export { id: 8, sql: read, guard: ExportGuard::Repeatable, sink, batch: 2 });
    let mut marked = None;
    while let Some(b) = batches.recv().await {
        if let ExportBatch::Columns(columns) = b {
            marked = Some(columns.iter().map(|c| (c.name.clone(), c.may_be_cut)).collect::<Vec<_>>());
        }
    }
    let marks = [("id", false), ("nv", true), ("n", false)].map(|(c, m)| (c.to_string(), m));
    assert_eq!(marked, Some(marks.to_vec()));
    loop {
        if let DbEvent::Exported { id: 8, result, .. } = next(&mut rx).await {
            result.expect("exported");
            break;
        }
    }
    run(&s, &mut rx, 9, "SET TEXTSIZE -1").await.unwrap();
    assert_eq!(value_counted(&s, &mut rx, 10, &nv).await, whole);
    run(&s, &mut rx, 11, "DROP TABLE IF EXISTS dbo.zz_own_cut").await.unwrap();
}

/// A count behind a row another session locks gives up after the app's wait for a lock, or at
/// its time limit when that comes first; either way the session's own lock wait is set again
/// and the session goes on.
#[tokio::test]
async fn a_count_gives_up_behind_a_lock_and_at_its_limit() {
    let Some(url) = url("a_count_gives_up_behind_a_lock_and_at_its_limit") else { return };
    let (s, mut rx) = open(&url).await;
    let (other, mut orx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_lock").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_lock (id int NOT NULL PRIMARY KEY, v int NOT NULL)").await.unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_own_lock VALUES (1, 1), (2, 2)").await.unwrap();
    run(&s, &mut rx, 4, "SET LOCK_TIMEOUT 60000").await.unwrap();
    // A change of the table's schema in an open transaction: every read waits for it, row
    // versions or not.
    run(&other, &mut orx, 1, "BEGIN TRANSACTION; ALTER TABLE dbo.zz_own_lock ADD zz int NULL").await.unwrap();
    let count = count_sql("zz_own_lock", &target(&[("id", ColumnKind::Number), ("v", ColumnKind::Number)]));
    let start = Instant::now();
    let (result, _) = counted(&s, &mut rx, 5, &count, None).await;
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    let limit = Duration::from_millis(300);
    assert_eq!(counted(&s, &mut rx, 6, &count, Some(limit)).await, (Err(DbError::TimedOut(limit)), false));
    assert_eq!(
        run(&s, &mut rx, 7, "SELECT @@LOCK_TIMEOUT, @@TRANCOUNT").await,
        Ok(vec![vec![text("60000"), text("0")]])
    );
    run(&other, &mut orx, 2, "ROLLBACK").await.unwrap();
    assert_eq!(counted(&s, &mut rx, 8, &count, None).await, (Ok(2), false));
    run(&s, &mut rx, 9, "DROP TABLE IF EXISTS dbo.zz_own_lock").await.unwrap();
}

/// Every row of `sql`'s export, run `id`, with a sink of room for `room` batches: the columns,
/// the rows, and the answer.
async fn exported(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    guard: ExportGuard,
) -> (Vec<Vec<Cell>>, Result<datarig_core::driver::ExportRead, DbError>, bool) {
    let (sink, mut batches) = tokio::sync::mpsc::channel(2);
    s.send(DbCommand::Export { id, sql: sql.to_string(), guard, sink, batch: 2 });
    let mut rows = Vec::new();
    while let Some(b) = batches.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows.extend(r);
        }
    }
    loop {
        if let DbEvent::Exported { id: i, result, cancelled } = next(rx).await
            && i == id
        {
            return (rows, result, cancelled);
        }
    }
}

/// A table read by its composite key (a number and Unicode text) in chunks while another
/// session writes between them: every row before the last key read is read once, in key order;
/// a row written behind the last key is not read, one written ahead of it is.
#[tokio::test]
async fn an_export_by_a_composite_key_reads_on_while_another_session_writes() {
    let Some(url) = url("an_export_by_a_composite_key_reads_on_while_another_session_writes") else { return };
    let (s, mut rx) = open(&url).await;
    let (other, mut orx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_lines").await.unwrap();
    run(
        &s,
        &mut rx,
        2,
        "CREATE TABLE dbo.zz_own_lines (order_id int NOT NULL, code nvarchar(10) NOT NULL, qty int NOT NULL, \
         CONSTRAINT zz_own_lines_pk PRIMARY KEY (order_id, code))",
    )
    .await
    .unwrap();
    run(
        &s,
        &mut rx,
        3,
        "INSERT INTO dbo.zz_own_lines VALUES (1, N'a', 1), (1, N'b''s', 2), (1, N'c[d]', 3), (2, N'%', 4), \
         (2, N'_', 5), (3, N'é', 6), (3, N'z', 7)",
    )
    .await
    .unwrap();
    let (columns, _) = run_columns(&s, &mut rx, 4, "SELECT * FROM dbo.zz_own_lines").await.unwrap();
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let key = ["order_id".to_string(), "code".to_string()];
    let mut keyset =
        Keyset::new(Dialect::Mssql, "dbo", "zz_own_lines", &key, &columns, &names, true).expect("a keyset");
    keyset.chunk = 3;
    let mut sql = keyset.first();
    let mut all: Vec<Vec<Cell>> = Vec::new();
    for (chunk, id) in (0..).zip(10u64..) {
        let (rows, read, cancelled) = exported(&s, &mut rx, id, &sql, ExportGuard::Keyset).await;
        let read = read.expect("a chunk read");
        assert!(read.complete && !cancelled);
        assert_eq!(read.rows, rows.len() as u64);
        all.extend(rows);
        if chunk == 0 {
            // Behind the last key read, and ahead of it.
            run(&other, &mut orx, id, "INSERT INTO dbo.zz_own_lines VALUES (1, N'0', 8), (9, N'q', 9)").await.unwrap();
        }
        match read.last.as_deref().and_then(|last| keyset.after(last)) {
            Some(next) if read.rows == keyset.chunk => sql = next,
            _ => break,
        }
    }
    // In the order of the key's index, as the server sorts it now: all but the row written
    // behind the last key read.
    let keys: Vec<Vec<Cell>> = all.iter().map(|r| r[..2].to_vec()).collect();
    let sorted =
        run(&s, &mut rx, 98, "SELECT order_id, code FROM dbo.zz_own_lines ORDER BY order_id, code").await.unwrap();
    let behind = vec![text("1"), text("0")];
    assert_eq!(sorted.len(), 9);
    assert_eq!(keys, sorted.into_iter().filter(|k| *k != behind).collect::<Vec<_>>());
    run(&s, &mut rx, 99, "DROP TABLE IF EXISTS dbo.zz_own_lines").await.unwrap();
}

/// An export reads only: a write is refused unsent (the rows stay), and so is an export inside
/// a transaction. When the file fails the statement is stopped, said not read to its end, and
/// the session goes on.
#[tokio::test]
async fn an_export_refuses_a_write_and_stops_when_the_file_fails() {
    let Some(url) = url("an_export_refuses_a_write_and_stops_when_the_file_fails") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_export, dbo.zz_own_export_copy").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_export (id int NOT NULL PRIMARY KEY)").await.unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_own_export SELECT TOP (5000) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) FROM sys.all_columns a CROSS JOIN sys.all_columns b").await.unwrap();
    for (id, sql) in
        [(4, "DELETE FROM dbo.zz_own_export"), (5, "SELECT * INTO dbo.zz_own_export_copy FROM dbo.zz_own_export")]
    {
        let (rows, read, _) = exported(&s, &mut rx, id, sql, ExportGuard::Confirmed).await;
        assert_eq!((rows.len(), read), (0, Err(DbError::NotSupported)), "{sql}");
    }
    assert_eq!(
        run(&s, &mut rx, 6, "SELECT COUNT(*), OBJECT_ID(N'dbo.zz_own_export_copy') FROM dbo.zz_own_export").await,
        Ok(vec![vec![text("5000"), None]])
    );
    // The file fails after the first batch.
    let (sink, mut batches) = tokio::sync::mpsc::channel(1);
    s.send(DbCommand::Export {
        id: 7,
        sql: "SELECT * FROM dbo.zz_own_export ORDER BY id".into(),
        guard: ExportGuard::Repeatable,
        sink,
        batch: 10,
    });
    assert!(matches!(batches.recv().await, Some(ExportBatch::Columns(_))));
    assert!(matches!(batches.recv().await, Some(ExportBatch::Rows(r)) if r.len() == 10));
    drop(batches);
    let read = loop {
        if let DbEvent::Exported { id: 7, result, cancelled } = next(&mut rx).await {
            assert!(!cancelled);
            break result.expect("read until the file failed");
        }
    };
    assert!(!read.complete && read.rows < 5000, "{read:?}");
    assert_eq!(run(&s, &mut rx, 8, "SELECT COUNT(*) FROM dbo.zz_own_export").await, Ok(vec![vec![text("5000")]]));
    // Inside a transaction: refused.
    run(&s, &mut rx, 9, "BEGIN TRANSACTION").await.unwrap();
    let (_, read, _) = exported(&s, &mut rx, 10, "SELECT * FROM dbo.zz_own_export", ExportGuard::Repeatable).await;
    assert_eq!(read, Err(DbError::TxWouldRollBack));
    run(&s, &mut rx, 11, "ROLLBACK").await.unwrap();
    run(&s, &mut rx, 12, "DROP TABLE IF EXISTS dbo.zz_own_export, dbo.zz_own_export_copy").await.unwrap();
}

/// A filter's patterns match `[`, `%` and `_` as the text typed (T-SQL reads `[` as the start
/// of a set of characters), with case or without; the NULL-safe inequality keeps the NULLs.
#[tokio::test]
async fn a_filters_patterns_match_brackets_percent_and_underscore_as_text() {
    let Some(url) = url("a_filters_patterns_match_brackets_percent_and_underscore_as_text") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_names").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_names (id int NOT NULL PRIMARY KEY, name nvarchar(20) COLLATE Latin1_General_100_CS_AS NULL)").await.unwrap();
    run(
        &s,
        &mut rx,
        3,
        "INSERT INTO dbo.zz_own_names VALUES (1, N'a[b]'), (2, N'ab'), (3, N'a%b'), (4, N'axb'), (5, N'a_b'), \
         (6, N'a!b'), (7, N'A[B]'), (8, NULL)",
    )
    .await
    .unwrap();
    let t = target(&[("id", ColumnKind::Number), ("name", ColumnKind::Text)]);
    let like = |pattern: String, case| Cond::Like { col: "name".into(), pattern, negated: false, case };
    let cases = [
        (like(like_contains("["), CaseMode::Server), vec!["1", "7"]),
        (like(like_starts_with("a[b"), CaseMode::Server), vec!["1"]),
        (like(like_starts_with("a[b"), CaseMode::Insensitive), vec!["1", "7"]),
        (like(like_contains("%"), CaseMode::Server), vec!["3"]),
        (like(like_contains("_"), CaseMode::Server), vec!["5"]),
        (like(like_contains("!"), CaseMode::Server), vec!["6"]),
        (
            Cond::NotDistinct { col: "name".into(), value: Value::Text("ab".into()), negated: true },
            vec!["1", "3", "4", "5", "6", "7", "8"],
        ),
        (Cond::Cmp { col: "id".into(), op: CmpOp::Le, value: Value::Number("2".into()) }, vec!["1", "2"]),
    ];
    for (id, (cond, want)) in (10..).zip(cases) {
        let filter = render(&cond, &t).expect("written");
        let sql = format!("SELECT id FROM dbo.zz_own_names WHERE {filter} ORDER BY id");
        let got = run(&s, &mut rx, id, &sql).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(got, want.iter().map(|v| vec![text(v)]).collect::<Vec<_>>(), "{sql}");
    }
    run(&s, &mut rx, 99, "DROP TABLE IF EXISTS dbo.zz_own_names").await.unwrap();
}

/// A date and time a filter compares with a `datetime` finds its row whatever date format the
/// session reads text by (the login's language sets it: `dmy` for British English).
#[tokio::test]
async fn a_filters_date_and_time_find_their_row_under_every_date_format() {
    let Some(url) = url("a_filters_date_and_time_find_their_row_under_every_date_format") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_dates").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_dates (id int NOT NULL PRIMARY KEY, at datetime NOT NULL)")
        .await
        .unwrap();
    run(&s, &mut rx, 3, "INSERT INTO dbo.zz_own_dates VALUES (1, '20260102 03:04:05.123'), (2, '20260102')")
        .await
        .unwrap();
    let shown = run(&s, &mut rx, 4, "SELECT at FROM dbo.zz_own_dates ORDER BY id").await.unwrap();
    let shown: Vec<String> = shown.into_iter().map(|r| r[0].clone().expect("a value")).collect();
    let t = target(&[("id", ColumnKind::Number), ("at", ColumnKind::Other)]);
    for (id, format) in (10..).step_by(10).zip(["mdy", "dmy", "ydm"]) {
        run(&s, &mut rx, id, &format!("SET DATEFORMAT {format}")).await.unwrap();
        let values = [(shown[0].as_str(), "1"), (shown[1].as_str(), "2"), (&shown[1][..10], "2")];
        for (n, (value, want)) in (id + 1..).zip(values) {
            let cond = Cond::Cmp { col: "at".into(), op: CmpOp::Eq, value: Value::Text(value.into()) };
            let sql = format!("SELECT id FROM dbo.zz_own_dates WHERE {}", render(&cond, &t).unwrap());
            assert_eq!(run(&s, &mut rx, n, &sql).await, Ok(vec![vec![text(want)]]), "{format}: {sql}");
        }
    }
    run(&s, &mut rx, 99, "DROP TABLE IF EXISTS dbo.zz_own_dates").await.unwrap();
}

/// Text with a line break, longer than 4,000 characters, finds its row: its parts are joined as
/// `nvarchar(max)`, which a join of shorter strings would cut at 4,000.
#[tokio::test]
async fn a_filters_long_text_with_a_line_break_finds_its_row() {
    let Some(url) = url("a_filters_long_text_with_a_line_break_finds_its_row") else { return };
    let (s, mut rx) = open(&url).await;
    run(&s, &mut rx, 1, "DROP TABLE IF EXISTS dbo.zz_own_long").await.unwrap();
    run(&s, &mut rx, 2, "CREATE TABLE dbo.zz_own_long (id int NOT NULL PRIMARY KEY, body nvarchar(max) NOT NULL)")
        .await
        .unwrap();
    let long = format!("{}\n{}", "a".repeat(3000), "b".repeat(3000));
    let cut: String = long.chars().take(4000).collect();
    let t = target(&[("id", ColumnKind::Number), ("body", ColumnKind::Text)]);
    let literal = |v: &str| {
        let cond = Cond::Cmp { col: "body".into(), op: CmpOp::Eq, value: Value::Text(v.into()) };
        render(&cond, &t).unwrap().trim_start_matches("[body] = ").to_string()
    };
    let insert = format!("INSERT INTO dbo.zz_own_long VALUES (1, {}), (2, {})", literal(&long), literal(&cut));
    run(&s, &mut rx, 3, &insert).await.unwrap();
    let lengths = run(&s, &mut rx, 4, "SELECT LEN(body) FROM dbo.zz_own_long ORDER BY id").await.unwrap();
    assert_eq!(lengths, [vec![text("6001")], vec![text("4000")]]);
    let cond = Cond::Cmp { col: "body".into(), op: CmpOp::Eq, value: Value::Text(long) };
    let sql = format!("SELECT id FROM dbo.zz_own_long WHERE {}", render(&cond, &t).unwrap());
    assert_eq!(run(&s, &mut rx, 5, &sql).await, Ok(vec![vec![text("1")]]));
    run(&s, &mut rx, 99, "DROP TABLE IF EXISTS dbo.zz_own_long").await.unwrap();
}

/// `DROP DATABASE` of database `db`, its sessions ended first.
fn drop_db(db: &str) -> String {
    format!(
        "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; \
         DROP DATABASE [{db}]; END"
    )
}

/// Drops database `.1` through admin URL `.0` when it goes out of scope, on a thread and a
/// runtime of its own (the test's may be unwinding), warning on stderr when it cannot.
struct DropDb(String, String);

impl Drop for DropDb {
    fn drop(&mut self) {
        let (admin, db) = (self.0.clone(), self.1.clone());
        let done = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            rt.block_on(async move {
                let (a, mut arx) = open(&admin).await;
                run(&a, &mut arx, 1, &drop_db(&db)).await.ok()
            })
        })
        .join();
        if !matches!(done, Ok(Some(_))) {
            let _ = writeln!(std::io::stderr(), "warning: {} was not dropped", self.1);
        }
    }
}

/// A table read in one statement bounded so (`RepeatableBounded`) gives up behind another
/// session's table lock after the app's wait, the session's own wait (none) set again after it;
/// unbounded it waits as the session does (asked only to be still waiting, then let go). In a
/// database of its own, `zz_export_lock_<pid>` (`DATARIG_TEST_MSSQL_ADMIN_URL`), dropped when
/// the test ends.
#[tokio::test]
async fn a_bounded_whole_table_read_gives_up_behind_a_lock() {
    let test = "a_bounded_whole_table_read_gives_up_behind_a_lock";
    if url(test).is_none() {
        return;
    }
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED {test}: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    let db = format!("zz_export_lock_{}", std::process::id());
    let in_db = format!("{}/{db}", admin.rsplit_once('/').expect("a URL with a database").0);
    let _drop = DropDb(admin.clone(), db.clone());
    {
        let (a, mut arx) = open(&admin).await;
        run(&a, &mut arx, 1, &drop_db(&db)).await.unwrap();
        run(&a, &mut arx, 2, &format!("CREATE DATABASE [{db}]")).await.unwrap();
    }
    let (s, mut rx) = open(&in_db).await;
    let (holder, mut hrx) = open(&in_db).await;
    run(&s, &mut rx, 1, "CREATE TABLE dbo.zz_t (id int NOT NULL PRIMARY KEY)").await.unwrap();
    run(&s, &mut rx, 2, "INSERT INTO dbo.zz_t VALUES (1), (2)").await.unwrap();
    run(&holder, &mut hrx, 1, "BEGIN TRANSACTION; SELECT COUNT(*) FROM dbo.zz_t WITH (TABLOCKX, HOLDLOCK)")
        .await
        .unwrap();
    let sql = "SELECT * FROM dbo.zz_t";
    let started = Instant::now();
    let (rows, result, cancelled) = exported(&s, &mut rx, 3, sql, ExportGuard::RepeatableBounded).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(!cancelled && rows.is_empty());
    assert!(waited >= Duration::from_secs(4) && waited < Duration::from_secs(10), "{waited:?}");
    assert_eq!(run(&s, &mut rx, 4, "SELECT @@LOCK_TIMEOUT").await, Ok(vec![vec![text("-1")]]));
    // Unbounded: still waiting past the bound, and reads once the lock is let go.
    let (sink, mut batches) = tokio::sync::mpsc::channel(2);
    s.send(DbCommand::Export { id: 5, sql: sql.into(), guard: ExportGuard::Repeatable, sink, batch: 2 });
    let waiting = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if let DbEvent::Exported { id: 5, .. } = next(&mut rx).await {
                return;
            }
        }
    })
    .await;
    assert!(waiting.is_err(), "the unbounded read waits as the session does");
    run(&holder, &mut hrx, 2, "ROLLBACK").await.unwrap();
    let mut rows = Vec::new();
    while let Some(b) = batches.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows.extend(r);
        }
    }
    assert_eq!(rows.len(), 2);
    loop {
        if let DbEvent::Exported { id: 5, result, .. } = next(&mut rx).await {
            assert!(result.is_ok_and(|r| r.complete && r.rows == 2));
            break;
        }
    }
    // Nothing in the way: the bounded read reads every row.
    let (rows, result, _) = exported(&s, &mut rx, 6, sql, ExportGuard::RepeatableBounded).await;
    assert_eq!(rows.len(), 2);
    assert!(result.is_ok_and(|r| r.complete && r.rows == 2));
}
