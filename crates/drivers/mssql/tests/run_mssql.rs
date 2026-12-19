//! A query session running statements against a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs): results and their pages, the outcome of a write, the events
//! of a run of several statements, a batch of several statements, what the server says beside
//! (`PRINT`), every result set of a batch (held, failed between, past the cap), the transaction
//! the server reports (nested, ended by a failure), a cancel while a statement runs (the session
//! stays usable, in a transaction too), a lock wait past the session's limit, the values of every
//! type as the server writes them, and a typed `USE` refused before anything is sent.
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` as for `integration_mssql.rs`;
//! unset, each test prints `SKIPPED` (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only
//! temporary tables (`#zz_…`, `##zz_…`) are made, and they end with their session.

use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbError, DbEvent, Driver, Outcome, PagingMode, ServerEnd, Session, SessionRole,
    TxRule,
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

/// A query session of `url` with pages of `page` rows, opened.
async fn open_with(url: &str, opts: ConnectOptions) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let session = MssqlDriver.connect(&profile(url), SessionRole::Query, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

async fn open(url: &str, page: usize) -> (Session, UnboundedReceiver<DbEvent>) {
    open_with(url, ConnectOptions::new(page, SessionRole::Query, "zz-run")).await
}

fn execute(id: u64, statements: &[&str]) -> DbCommand {
    execute_max(id, statements, None)
}

fn execute_max(id: u64, statements: &[&str], max_rows: Option<u64>) -> DbCommand {
    DbCommand::Execute {
        id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows,
    }
}

/// Every event up to the run's answer (`Page`, `Done` or `Failed` of `id`), the answer last.
async fn run(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statements: &[&str]) -> Vec<DbEvent> {
    session.send(execute(id, statements));
    answer(rx, id).await
}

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

/// The rows of a run's answer, which must be one page with every row.
fn answered(events: &[DbEvent]) -> Vec<Vec<Cell>> {
    match events.last() {
        Some(DbEvent::Page { rows, more: false, .. }) => rows.clone(),
        other => panic!("one page with every row: {other:?} ({events:?})"),
    }
}

fn text(v: &str) -> Cell {
    Some(v.to_string())
}

/// The transaction events of a run, in order (`true`: open), and how a failure ended one.
fn tx(events: &[DbEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            DbEvent::TxOpen(open) => Some(format!("open {open}")),
            DbEvent::TxClosedBy { how: ServerEnd::RolledBack, .. } => Some("rolled back".to_string()),
            DbEvent::TxClosedBy { how, .. } => Some(format!("closed {how:?}")),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_read_answers_its_columns_and_rows() {
    let Some(env) = env("a_read_answers_its_columns_and_rows") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events = run(&session, &mut rx, 1, &["SELECT CAST(1 AS int) AS n, N'é ü' AS t, CAST(NULL AS int) AS z"]).await;
    let Some(DbEvent::Page { columns: Some(columns), .. }) = events.last() else { panic!("a page: {events:?}") };
    let names: Vec<_> = columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["n", "t", "z"]);
    assert_eq!(answered(&events), vec![vec![text("1"), text("é ü"), None]]);
    session.close();
}

#[tokio::test]
async fn a_write_answers_how_many_rows_it_changed() {
    let Some(env) = env("a_write_answers_how_many_rows_it_changed") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events = run(&session, &mut rx, 1, &["CREATE TABLE #zz_w (id int)"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { outcome: Outcome::Command(_), .. })), "{events:?}");
    let events = run(&session, &mut rx, 2, &["INSERT INTO #zz_w VALUES (1), (2), (3)"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { outcome: Outcome::Affected(3), .. })), "{events:?}");
    let events = run(&session, &mut rx, 3, &["UPDATE #zz_w SET id = id + 1 WHERE id > 1"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Done { outcome: Outcome::Affected(2), .. })), "{events:?}");
    session.close();
}

#[tokio::test]
async fn a_run_of_several_statements_says_each_ones_start_and_end() {
    let Some(env) = env("a_run_of_several_statements_says_each_ones_start_and_end") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events = run(&session, &mut rx, 1, &["CREATE TABLE #zz_s (id int)", "SELECT 7 AS seven"]).await;
    let order: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            DbEvent::Started { index, .. } => Some(format!("started {index}")),
            DbEvent::Finished { index, .. } => Some(format!("finished {index}")),
            DbEvent::Page { .. } => Some("page".to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["started 0", "finished 0", "started 1", "page"]);
    assert_eq!(answered(&events), vec![vec![text("7")]]);
    // A failure stops the run: the statements after it do not run.
    let events = run(&session, &mut rx, 2, &["SELECT 1 FROM zz_no_such_table", "INSERT INTO #zz_s VALUES (1)"]).await;
    let Some(DbEvent::Failed { error: DbError::Server(m), cancelled: false, .. }) = events.last() else {
        panic!("the first statement fails the run: {events:?}")
    };
    assert!(m.to_string().contains("208"), "{m}");
    let events = run(&session, &mut rx, 3, &["SELECT COUNT(*) FROM #zz_s"]).await;
    assert_eq!(answered(&events), vec![vec![text("0")]]);
    session.close();
}

#[tokio::test]
async fn a_batch_of_statements_keeps_its_variables_and_says_what_the_server_said() {
    let Some(env) = env("a_batch_of_statements_keeps_its_variables_and_says_what_the_server_said") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events =
        run(&session, &mut rx, 1, &["DECLARE @x int = 5 PRINT 'zz said' SELECT @x AS x SELECT 2 AS later"]).await;
    assert_eq!(answered(&events), vec![vec![text("5")]]);
    let info = events.iter().find_map(|e| match e {
        DbEvent::Info { info, .. } => Some(info.clone()),
        _ => None,
    });
    let info = info.expect("what the server said beside");
    assert_eq!(info.message.as_deref(), Some("zz said"));
    assert_eq!(info.more_results, 0, "the later result set is shown, not dropped");
    assert_eq!(results(&events), [(Some(0), 1, names(&["later"]), vec![vec![text("2")]]), answer_set(&["x"], &["5"])]);
    session.close();
}

/// A result of a run as it came: the statement and the result set of it (`None`: the run's
/// answer, the last statement's first set), its column names and its rows.
type Got = (Option<usize>, u32, Vec<String>, Vec<Vec<Cell>>);

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|n| n.to_string()).collect()
}

/// The run's answer as [`results`] gives it: one row of `values`.
fn answer_set(columns: &[&str], values: &[&str]) -> Got {
    (None, 0, names(columns), vec![values.iter().map(|v| text(v)).collect()])
}

/// The results of a run's events in the order they came (their pages joined): a statement's
/// first result set from its `StepRows`, a later one from its `SetRows`, the answer from its
/// `Page`s.
fn results(events: &[DbEvent]) -> Vec<Got> {
    let mut out: Vec<Got> = Vec::new();
    let mut add =
        |at: (Option<usize>, u32), columns: &Option<Vec<datarig_core::driver::ColumnMeta>>, rows: &[Vec<Cell>]| {
            match columns {
                Some(c) => out.push((at.0, at.1, c.iter().map(|c| c.name.clone()).collect(), rows.to_vec())),
                None => {
                    let last = out.iter_mut().rev().find(|g| (g.0, g.1) == at).expect("the result's first page came");
                    last.3.extend_from_slice(rows);
                }
            }
        };
    for e in events {
        match e {
            DbEvent::StepRows { index, columns, rows, .. } => add((Some(*index), 0), columns, rows),
            DbEvent::SetRows { index, set, columns, rows, .. } => add((Some(*index), *set), columns, rows),
            DbEvent::Page { columns, rows, .. } => add((None, 0), columns, rows),
            _ => {}
        }
    }
    out
}

/// What the server said beside a run's statements, as `more_results` of each `Info`.
fn more_results(events: &[DbEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|e| match e {
            DbEvent::Info { info, .. } => Some(info.more_results),
            _ => None,
        })
        .collect()
}

/// Every result set of a batch is a result of its own, in the order the server sent them: the
/// later ones (an empty one too) come before the run's answer, the batch's first set, which ends
/// the run as before. Nothing is dropped below the cap.
#[tokio::test]
async fn every_result_set_of_a_batch_is_a_result() {
    let Some(env) = env("every_result_set_of_a_batch_is_a_result") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let _ = run(&session, &mut rx, 1, &["CREATE TABLE #zz_ed269_sets (id int)"]).await;
    let events =
        run(&session, &mut rx, 2, &["SELECT 1 AS a; INSERT INTO #zz_ed269_sets VALUES (1); SELECT 2 AS b, 3 AS c"])
            .await;
    assert_eq!(
        results(&events),
        [(Some(0), 1, names(&["b", "c"]), vec![vec![text("2"), text("3")]]), answer_set(&["a"], &["1"])]
    );
    assert!(matches!(events.last(), Some(DbEvent::Page { more: false, .. })), "{events:?}");
    assert!(more_results(&events).iter().all(|n| *n == 0), "{events:?}");
    // An empty later set is a result too: its columns, no rows.
    let events = run(&session, &mut rx, 3, &["SELECT 1 AS a; SELECT name FROM sys.objects WHERE 1 = 0"]).await;
    assert_eq!(results(&events), [(Some(0), 1, names(&["name"]), Vec::new()), answer_set(&["a"], &["1"])]);
    // A procedure's result sets.
    let events = run(&session, &mut rx, 4, &["EXEC tempdb.dbo.sp_help N'#zz_ed269_sets'"]).await;
    let got = results(&events);
    assert!(got.len() > 2, "several result sets: {got:?}");
    assert!(got[..got.len() - 1].iter().enumerate().all(|(i, g)| (g.0, g.1) == (Some(0), i as u32 + 1)), "{got:?}");
    assert_eq!(got.last().map(|g| g.0), Some(None), "the first set answers the run last: {got:?}");
    session.close();
}

/// A first result set longer than a page is held as before; once the app read it to its end,
/// the later sets come, and then its last page ends the run.
#[tokio::test]
async fn later_result_sets_of_a_held_result_come_before_its_last_page() {
    let Some(env) = env("later_result_sets_of_a_held_result_come_before_its_last_page") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let sql = "SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_columns; SELECT 9 AS z";
    let events = run(&session, &mut rx, 1, &[sql]).await;
    let Some(DbEvent::Page { rows, more: true, .. }) = events.last() else { panic!("a first page: {events:?}") };
    assert_eq!(rows.len(), 100);
    assert!(results(&events).len() == 1, "nothing of the later set yet: {events:?}");
    session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { more: true, .. } = next(&mut rx).await else { panic!("a second page") };
    session.send(DbCommand::FetchMore { id: 1 });
    let events = answer(&mut rx, 1).await;
    let order: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            DbEvent::SetRows { set, rows, more, .. } => Some(format!("set {set} {} {more}", rows.len())),
            DbEvent::Page { rows, more, .. } => Some(format!("page {} {more}", rows.len())),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["set 1 1 false", "page 50 false"], "{events:?}");
    let events = run(&session, &mut rx, 2, &["SELECT 2"]).await;
    assert_eq!(answered(&events), vec![vec![text("2")]]);
    session.close();
}

/// A batch that fails between its result sets: what the server sent before the failure stays
/// (the failing set's columns, and the first set, its answer that never came, as set 0 of
/// `SetRows`), and the run fails.
#[tokio::test]
async fn result_sets_before_a_failure_stay() {
    let Some(env) = env("result_sets_before_a_failure_stay") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events = run(&session, &mut rx, 1, &["SELECT 1 AS a; SELECT 1 / 0 AS z; SELECT 2 AS b"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { cancelled: false, .. })), "{events:?}");
    // The failing set's columns came before its error: it is there, empty. The batch went on
    // (a statement's error) and its next set came before the error surfaced; the first set
    // follows, then the failure.
    let got = [
        (Some(0), 1, names(&["z"]), Vec::new()),
        (Some(0), 2, names(&["b"]), vec![vec![text("2")]]),
        (Some(0), 0, names(&["a"]), vec![vec![text("1")]]),
    ];
    assert_eq!(results(&events), got, "{events:?}");
    let events = run(&session, &mut rx, 2, &["SELECT 2"]).await;
    assert_eq!(answered(&events), vec![vec![text("2")]]);
    session.close();
}

/// Past the cap (100 result sets of a batch) the sets are read, dropped and counted.
#[tokio::test]
async fn result_sets_past_the_cap_are_counted() {
    let Some(env) = env("result_sets_past_the_cap_are_counted") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let sql = "DECLARE @i int = 0 WHILE @i < 102 BEGIN SELECT @i AS i SET @i += 1 END";
    let events = run(&session, &mut rx, 1, &[sql]).await;
    let got = results(&events);
    assert_eq!(got.len(), 100, "{got:?}");
    let sets: Vec<u32> = got[..99].iter().map(|g| g.1).collect();
    assert_eq!(sets, (1..100).collect::<Vec<u32>>());
    assert_eq!(got[98].3, vec![vec![text("99")]]);
    assert_eq!(got[99], answer_set(&["i"], &["0"]));
    assert_eq!(more_results(&events), [2]);
    session.close();
}

/// A batch before the last (`GO`) with two result sets: its first as `StepRows`, the second as
/// `SetRows`, then its end; the last batch answers the run.
#[tokio::test]
async fn a_batch_before_the_last_shows_each_of_its_result_sets() {
    let Some(env) = env("a_batch_before_the_last_shows_each_of_its_result_sets") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events = run(&session, &mut rx, 1, &["SELECT 1 AS a SELECT 2 AS b", "SELECT 3 AS c"]).await;
    let order: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            DbEvent::Started { index, .. } => Some(format!("started {index}")),
            DbEvent::StepRows { index, .. } => Some(format!("rows {index}")),
            DbEvent::SetRows { index, set, .. } => Some(format!("set {index}.{set}")),
            DbEvent::Finished { index, .. } => Some(format!("finished {index}")),
            DbEvent::Page { .. } => Some("page".to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["started 0", "rows 0", "set 0.1", "finished 0", "started 1", "page"]);
    assert_eq!(
        results(&events),
        [
            (Some(0), 0, names(&["a"]), vec![vec![text("1")]]),
            (Some(0), 1, names(&["b"]), vec![vec![text("2")]]),
            answer_set(&["c"], &["3"])
        ]
    );
    session.close();
}

#[tokio::test]
async fn a_result_comes_page_by_page_and_stops_at_its_cap() {
    let Some(env) = env("a_result_comes_page_by_page_and_stops_at_its_cap") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let sql = "SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_columns";
    let events = run(&session, &mut rx, 1, &[sql]).await;
    let Some(DbEvent::Page { rows, more: true, .. }) = events.last() else { panic!("a first page: {events:?}") };
    assert_eq!(rows.len(), 100);
    session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, more: true, columns: None, .. } = next(&mut rx).await else { panic!("a second page") };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (100, Some("101")));
    session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { rows, more: false, .. } = next(&mut rx).await else { panic!("the last page") };
    assert_eq!(rows.len(), 50);
    // Capped: no row past the cap, and the result ends there.
    session.send(execute_max(2, &[sql], Some(150)));
    let events = answer(&mut rx, 2).await;
    assert!(matches!(events.last(), Some(DbEvent::Page { more: true, .. })));
    session.send(DbCommand::FetchMore { id: 2 });
    let DbEvent::Page { rows: capped, more: false, .. } = next(&mut rx).await else { panic!("the capped last page") };
    assert_eq!(capped.len(), 50);
    // A command while a result is held ends it first, then is answered.
    session.send(execute(3, &[sql]));
    let _ = answer(&mut rx, 3).await;
    let events = run(&session, &mut rx, 4, &["SELECT 4 AS four"]).await;
    assert_eq!(answered(&events), vec![vec![text("4")]]);
    session.close();
}

#[tokio::test]
async fn a_capped_write_runs_to_its_end_and_a_capped_read_stops() {
    let Some(env) = env("a_capped_write_runs_to_its_end_and_a_capped_read_stops") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let _ = run(&session, &mut rx, 1, &["CREATE TABLE #zz_o (id int)"]).await;
    let write = "INSERT INTO #zz_o OUTPUT inserted.id \
         SELECT TOP 300 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) FROM sys.all_columns";
    session.send(execute_max(2, &[write], Some(10)));
    let events = answer(&mut rx, 2).await;
    assert_eq!(answered(&events).len(), 10, "the rows past the cap are not shown");
    let events = run(&session, &mut rx, 3, &["SELECT COUNT(*) FROM #zz_o"]).await;
    assert_eq!(answered(&events), vec![vec![text("300")]], "every row was written");
    // A read's rest is stopped: a result far longer than its cap answers at once.
    let read = "SELECT a.object_id FROM sys.all_columns a CROSS JOIN sys.all_columns b CROSS JOIN sys.all_columns c";
    let asked = std::time::Instant::now();
    session.send(execute_max(4, &[read], Some(10)));
    let events = answer(&mut rx, 4).await;
    assert_eq!(answered(&events).len(), 10);
    assert!(asked.elapsed() < Duration::from_secs(10), "stopped, not read to its end");
    let events = run(&session, &mut rx, 5, &["SELECT 5"]).await;
    assert_eq!(answered(&events), vec![vec![text("5")]]);
    session.close();
}

#[tokio::test]
async fn transactions_are_the_servers_nested_and_ended_by_a_failure() {
    let Some(env) = env("transactions_are_the_servers_nested_and_ended_by_a_failure") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    assert_eq!(tx(&run(&session, &mut rx, 1, &["BEGIN TRAN"]).await), ["open true"]);
    // Nested: only the outermost COMMIT ends it.
    assert!(tx(&run(&session, &mut rx, 2, &["BEGIN TRANSACTION"]).await).is_empty());
    assert!(tx(&run(&session, &mut rx, 3, &["COMMIT"]).await).is_empty());
    assert_eq!(tx(&run(&session, &mut rx, 4, &["COMMIT"]).await), ["open false"]);
    // A failure under XACT_ABORT rolls the whole transaction back.
    assert_eq!(tx(&run(&session, &mut rx, 5, &["BEGIN TRAN"]).await), ["open true"]);
    let events = run(&session, &mut rx, 6, &["SET XACT_ABORT ON SELECT CAST('x' AS int)"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { .. })), "{events:?}");
    // What the failure did to the transaction comes right after the run's answer.
    let events = run(&session, &mut rx, 7, &["SELECT @@TRANCOUNT"]).await;
    assert_eq!(tx(&events), ["rolled back", "open false"], "{events:?}");
    assert_eq!(answered(&events), vec![vec![text("0")]]);
    // A ROLLBACK with none open is the server's error, and nothing changes.
    let events = run(&session, &mut rx, 8, &["SET XACT_ABORT OFF ROLLBACK"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { error: DbError::Server(_), .. })), "{events:?}");
    let events = run(&session, &mut rx, 9, &["SELECT @@TRANCOUNT"]).await;
    assert!(tx(&events).is_empty(), "{events:?}");
    session.close();
}

#[tokio::test]
async fn a_cancel_stops_the_statement_and_the_session_goes_on() {
    let Some(env) = env("a_cancel_stops_the_statement_and_the_session_goes_on") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    for (id, open_tx) in [(1, false), (3, true)] {
        if open_tx {
            assert_eq!(tx(&run(&session, &mut rx, 2, &["BEGIN TRAN"]).await), ["open true"]);
        }
        session.send(execute(id, &["WAITFOR DELAY '00:00:30'"]));
        tokio::time::sleep(Duration::from_millis(500)).await;
        let asked = std::time::Instant::now();
        session.cancel();
        let events = answer(&mut rx, id).await;
        assert!(matches!(events.last(), Some(DbEvent::Failed { cancelled: true, .. })), "{events:?}");
        assert!(asked.elapsed() < Duration::from_secs(10), "stopped in time");
    }
    // The transaction stays open after the cancel, and the session goes on in it.
    let events = run(&session, &mut rx, 4, &["SELECT @@TRANCOUNT"]).await;
    assert_eq!(answered(&events), vec![vec![text("1")]]);
    assert_eq!(tx(&run(&session, &mut rx, 5, &["ROLLBACK"]).await), ["open false"]);
    // A cancel while rows come.
    session.send(execute(6, &["SELECT a.object_id FROM sys.all_columns a CROSS JOIN sys.all_columns b"]));
    let first = next(&mut rx).await;
    session.cancel();
    let mut events = vec![first];
    if !matches!(events[0], DbEvent::Page { .. } | DbEvent::Failed { .. }) {
        events.extend(answer(&mut rx, 6).await);
    }
    if matches!(events.last(), Some(DbEvent::Page { more: true, .. })) {
        session.send(DbCommand::FetchMore { id: 6 });
        loop {
            match next(&mut rx).await {
                DbEvent::Page { more: true, .. } => session.send(DbCommand::FetchMore { id: 6 }),
                e => {
                    events.push(e);
                    break;
                }
            }
        }
    }
    let events = run(&session, &mut rx, 7, &["SELECT 7"]).await;
    assert_eq!(answered(&events), vec![vec![text("7")]]);
    // A cancel while a result is held and the app asks for nothing: its request is stopped.
    let big = "SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_columns";
    session.send(execute(8, &[big]));
    let events = answer(&mut rx, 8).await;
    assert!(matches!(events.last(), Some(DbEvent::Page { more: true, .. })), "{events:?}");
    session.cancel();
    let events = answer(&mut rx, 8).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { cancelled: true, .. })), "{events:?}");
    // A held result whose rest fails: the command that ended it is still answered.
    session.send(execute(9, &[&format!("{big} THROW 50000, 'zz after the rows', 1")]));
    let _ = answer(&mut rx, 9).await;
    let events = run(&session, &mut rx, 10, &["SELECT 10"]).await;
    assert_eq!(answered(&events), vec![vec![text("10")]]);
    session.close();
}

#[tokio::test]
async fn a_lock_held_past_the_sessions_limit_fails_as_a_lock_wait() {
    let Some(env) = env("a_lock_held_past_the_sessions_limit_fails_as_a_lock_wait") else { return };
    let table = format!("##zz_lock_{}", std::process::id());
    let (holder, mut hrx) = open(&env.admin, 100).await;
    let create = format!("CREATE TABLE {table} (id int)");
    let _ = run(&holder, &mut hrx, 1, &[&create]).await;
    let lock = format!("BEGIN TRAN INSERT INTO {table} WITH (TABLOCKX) VALUES (1)");
    assert_eq!(tx(&run(&holder, &mut hrx, 2, &[&lock]).await), ["open true"]);
    let opts = ConnectOptions {
        lock_wait: Some(Duration::from_millis(200)),
        ..ConnectOptions::new(100, SessionRole::Query, "zz-lock")
    };
    let (session, mut rx) = open_with(&env.url, opts).await;
    let read = format!("SELECT COUNT(*) FROM {table}");
    let events = run(&session, &mut rx, 1, &[&read]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { error: DbError::LockTimeout(_), .. })), "{events:?}");
    let _ = run(&holder, &mut hrx, 3, &["ROLLBACK"]).await;
    let drop = format!("DROP TABLE {table}");
    let _ = run(&holder, &mut hrx, 4, &[&drop]).await;
    session.close();
    holder.close();
}

/// A statement a lock stopped without any wait did not wait: the session's own `SET LOCK_TIMEOUT
/// 0`, a `NOWAIT` hint, a batch that sets the wait itself (`LockBusy`, the server's message as
/// it is). One that waited past the limit the user set for the session is a lock wait
/// (`LockTimeout`).
#[tokio::test]
async fn a_lock_stop_without_a_wait_is_not_a_lock_wait() {
    let Some(env) = env("a_lock_stop_without_a_wait_is_not_a_lock_wait") else { return };
    let table = format!("##zz_lock_stop_{}", std::process::id());
    let (holder, mut hrx) = open(&env.admin, 100).await;
    let create = format!("CREATE TABLE {table} (id int PRIMARY KEY, v int)");
    let fill = format!("INSERT INTO {table} VALUES (1, 1), (2, 2)");
    let _ = run(&holder, &mut hrx, 1, &[&create, &fill]).await;
    let lock = format!("BEGIN TRAN UPDATE {table} SET v = 10 WHERE id = 1");
    assert_eq!(tx(&run(&holder, &mut hrx, 2, &[&lock]).await), ["open true"]);
    let (session, mut rx) = open(&env.url, 100).await;
    let busy = |events: &[DbEvent]| matches!(events.last(), Some(DbEvent::Failed { error: DbError::LockBusy(m), .. }) if m.contains("Msg 1222"));
    let read = format!("SELECT v FROM {table} WHERE id = 1");
    let _ = run(&session, &mut rx, 1, &["SET LOCK_TIMEOUT 0"]).await;
    let events = run(&session, &mut rx, 2, &[&read]).await;
    assert!(busy(&events), "the session's wait of none: {events:?}");
    let _ = run(&session, &mut rx, 3, &["SET LOCK_TIMEOUT 5000"]).await;
    let start = std::time::Instant::now();
    let events = run(&session, &mut rx, 4, &[&format!("SELECT v FROM {table} WITH (NOWAIT) WHERE id = 1")]).await;
    assert!(busy(&events), "a NOWAIT hint: {events:?}");
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    let batch = format!("SET LOCK_TIMEOUT 0; {read}; SET LOCK_TIMEOUT 5000");
    let events = run(&session, &mut rx, 5, &[&batch]).await;
    assert!(busy(&events), "a batch that sets the wait: {events:?}");
    let _ = run(&session, &mut rx, 6, &["SET LOCK_TIMEOUT 300"]).await;
    let events = run(&session, &mut rx, 7, &[&read]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { error: DbError::LockTimeout(_), .. })), "{events:?}");
    let _ = run(&holder, &mut hrx, 3, &["ROLLBACK"]).await;
    let drop = format!("DROP TABLE {table}");
    let _ = run(&holder, &mut hrx, 4, &[&drop]).await;
    session.close();
    holder.close();
}

#[tokio::test]
async fn values_are_shown_as_the_server_writes_them() {
    let Some(env) = env("values_are_shown_as_the_server_writes_them") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let sql = "SELECT CAST(255 AS tinyint), CAST(-32768 AS smallint), CAST(-2147483648 AS int), \
         CAST(9223372036854775807 AS bigint), CAST(12345 AS decimal(10,0)), CAST(-1.50 AS decimal(10,2)), \
         CAST(922337203685477.5807 AS money), CAST(-214748.3648 AS smallmoney), CAST(0.1 AS float), \
         CAST(1.5 AS real), CAST(1 AS bit), N'Ω', CAST('abc' AS varchar(10)), CAST('2024-02-29' AS date), \
         CAST('23:59:59.1234567' AS time(7)), CAST('0001-01-01T00:00:00.1' AS datetime2(1)), \
         CAST('2024-02-29T12:34:56.1234567+05:30' AS datetimeoffset), CAST('2024-02-29T12:34:56.997' AS datetime), \
         CAST('2024-02-29 12:35:00' AS smalldatetime), CAST('6F9619FF-8B86-D011-B42D-00C04FC964FF' AS uniqueidentifier), \
         CAST(0x00FF AS varbinary(4)), CAST(N'<a b=\"1\"/>' AS xml), CAST(CAST(7 AS int) AS sql_variant), \
         CAST(N'/1/2/' AS hierarchyid), CAST(NULL AS datetime2)";
    let events = run(&session, &mut rx, 1, &[sql]).await;
    let expected = [
        "255",
        "-32768",
        "-2147483648",
        "9223372036854775807",
        "12345",
        "-1.50",
        "922337203685477.5807",
        "-214748.3648",
        "0.1",
        "1.5",
        "true",
        "Ω",
        "abc",
        "2024-02-29",
        "23:59:59.1234567",
        "0001-01-01 00:00:00.1",
        "2024-02-29 12:34:56.1234567+05:30",
        "2024-02-29 12:34:56.997",
        "2024-02-29 12:35:00",
        "6F9619FF-8B86-D011-B42D-00C04FC964FF",
        "0x00FF",
        "<a b=\"1\"/>",
        "7",
        "0x5B40",
    ];
    let mut want: Vec<Cell> = expected.iter().map(|v| text(v)).collect();
    want.push(None);
    assert_eq!(answered(&events), vec![want]);
    session.close();
}

/// The columns and rows of a run's answer, which must be one page with every row.
fn answered_columns(events: &[DbEvent]) -> (Vec<datarig_core::driver::ColumnMeta>, Vec<Vec<Cell>>) {
    match events.last() {
        Some(DbEvent::Page { columns: Some(columns), rows, more: false, .. }) => (columns.clone(), rows.clone()),
        other => panic!("one page with its columns and every row: {other:?} ({events:?})"),
    }
}

/// The session's `TEXTSIZE`: no limit as a session starts; `SET TEXTSIZE 10` run in it cuts a
/// `(max)`, `text`, `ntext` or `image` value to 10 bytes, and from then on such a result column
/// is marked (its values may have come cut), in a run of several statements too; a sized type,
/// `xml` and a number never are. Reading the setting changes nothing and it stays as the user set
/// it. A statement that may set it otherwise than `SET TEXTSIZE n` alone leaves it not known:
/// its results and the next ones are marked until `SET TEXTSIZE n` alone lifts the limit (`-1` or
/// the largest), when the columns read whole and unmarked again. Nothing is made on the server,
/// and nothing of the driver's own is sent between the statements (`@@ROWCOUNT` is the user's).
#[tokio::test]
async fn columns_the_sessions_textsize_may_cut_are_marked_while_it_limits_them() {
    let Some(env) = env("columns_the_sessions_textsize_may_cut_are_marked_while_it_limits_them") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let select = "SELECT CAST(REPLICATE(N'x', 20) AS nvarchar(max)) AS nv, CAST(REPLICATE('y', 20) AS varchar(max)) AS v, \
         CAST(0x000102030405060708090A0B AS varbinary(max)) AS vb, CAST(REPLICATE('t', 20) AS text) AS t, \
         CAST(REPLICATE(N'n', 20) AS ntext) AS nt, CAST(0x000102030405060708090A0B AS image) AS im, \
         CAST(REPLICATE(N'z', 20) AS nvarchar(40)) AS sized, CAST(N'<a>xxxxxxxxxxxxxxxx</a>' AS xml) AS x, 1 AS n";
    let whole: Vec<Cell> = [
        "x".repeat(20),
        "y".repeat(20),
        "0x000102030405060708090A0B".into(),
        "t".repeat(20),
        "n".repeat(20),
        "0x000102030405060708090A0B".into(),
        "z".repeat(20),
        "<a>xxxxxxxxxxxxxxxx</a>".into(),
        "1".into(),
    ]
    .into_iter()
    .map(Some)
    .collect();
    let cut: Vec<Cell> = [
        "xxxxx",
        "yyyyyyyyyy",
        "0x00010203040506070809",
        "tttttttttt",
        "nnnnn",
        "0x00010203040506070809",
        "zzzzzzzzzzzzzzzzzzzz",
        "<a>xxxxxxxxxxxxxxxx</a>",
        "1",
    ]
    .map(text)
    .to_vec();
    let marked =
        |columns: &[datarig_core::driver::ColumnMeta]| -> Vec<bool> { columns.iter().map(|c| c.may_be_cut).collect() };
    let six = [true, true, true, true, true, true, false, false, false];
    let none = [false; 9];

    let (columns, rows) = answered_columns(&run(&session, &mut rx, 1, &[select]).await);
    assert_eq!((marked(&columns), rows), (none.to_vec(), vec![whole.clone()]), "as the session starts");
    run(&session, &mut rx, 2, &["SET TEXTSIZE 10"]).await;
    let (columns, rows) = answered_columns(&run(&session, &mut rx, 3, &[select]).await);
    assert_eq!((marked(&columns), rows), (six.to_vec(), vec![cut.clone()]), "under TEXTSIZE 10");
    // Read: the setting is the user's, still 10, and reading it changes nothing.
    assert_eq!(answered(&run(&session, &mut rx, 4, &["SELECT @@TEXTSIZE"]).await), vec![vec![text("10")]]);
    let (columns, _) = answered_columns(&run(&session, &mut rx, 5, &[select]).await);
    assert_eq!(marked(&columns), six, "read again");
    // Set in a statement with more in it: not known, marked whatever it set, until it is set alone.
    let (columns, rows) = answered_columns(&run(&session, &mut rx, 6, &[&format!("SET TEXTSIZE -1 {select}")]).await);
    assert_eq!((marked(&columns), rows), (six.to_vec(), vec![whole.clone()]), "in the statement that sets it");
    let (columns, rows) = answered_columns(&run(&session, &mut rx, 7, &[select]).await);
    assert_eq!((marked(&columns), rows), (six.to_vec(), vec![whole.clone()]), "not known since");
    for (id, unlimited) in [(8, "-1"), (10, "2147483647")] {
        run(&session, &mut rx, id, &[&format!("SET TEXTSIZE {unlimited}")]).await;
        let (columns, rows) = answered_columns(&run(&session, &mut rx, id + 1, &[select]).await);
        assert_eq!((marked(&columns), rows), (none.to_vec(), vec![whole.clone()]), "TEXTSIZE {unlimited}");
    }
    // A run of several statements: the read after the one that limits it is marked.
    let (columns, rows) = answered_columns(&run(&session, &mut rx, 12, &["SET TEXTSIZE 10", select]).await);
    assert_eq!((marked(&columns), rows), (six.to_vec(), vec![cut]), "a run of two statements");
    // `@@ROWCOUNT` after a statement is that statement's: nothing of the driver's came between.
    run(&session, &mut rx, 13, &["SET TEXTSIZE -1"]).await;
    assert_eq!(answered(&run(&session, &mut rx, 14, &["SELECT @@ROWCOUNT"]).await), vec![vec![text("0")]]);
    session.close();
}

/// The one value a run answered.
fn value(events: &[DbEvent]) -> Cell {
    match events.last() {
        Some(DbEvent::Page { rows, more: false, .. }) if rows.len() == 1 && rows[0].len() == 1 => rows[0][0].clone(),
        other => panic!("one value: {other:?} ({events:?})"),
    }
}

/// A `USE` would move the session without the app following it: a run with one is refused
/// before any of it is sent, and the session stays in its database. `USE` in text that runs in
/// a scope of its own, in a name or a comment, and the query hints, run.
#[tokio::test]
async fn a_typed_use_is_refused_and_the_session_stays_in_its_database() {
    let Some(env) = env("a_typed_use_is_refused_and_the_session_stays_in_its_database") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let db = async |session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64| {
        value(&run(session, rx, id, &["SELECT DB_NAME()"]).await)
    };
    assert_eq!(db(&session, &mut rx, 1).await.as_deref(), Some("shop"));
    let typed =
        ["USE datarig", "use [datarig];", "SELECT 1; USE datarig", "IF 1 = 1 USE datarig", "/* c */ USE\n  datarig"];
    for (n, sql) in typed.into_iter().enumerate() {
        let id = 10 + n as u64;
        let events = run(&session, &mut rx, id, &[sql]).await;
        assert!(
            matches!(events.last(), Some(DbEvent::Failed { error: DbError::UseRefused, .. })),
            "{sql}: refused: {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(e, DbEvent::Page { .. } | DbEvent::Started { .. })),
            "{sql}: {events:?}"
        );
        assert_eq!(db(&session, &mut rx, 100 + id).await.as_deref(), Some("shop"), "{sql}");
    }
    // A run of several statements: refused whole, before its first one.
    let events = run(&session, &mut rx, 30, &["SELECT 1", "USE datarig"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { error: DbError::UseRefused, .. })), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, DbEvent::Page { .. } | DbEvent::StepRows { .. })), "{events:?}");
    let fine = [
        "EXEC ('USE datarig; SELECT 1')",
        "SELECT [use] FROM (SELECT 1 AS [use]) t",
        "SELECT 1 -- USE datarig",
        "SELECT 1 AS n OPTION (USE HINT ('DISABLE_OPTIMIZER_ROWGOAL'))",
        "SELECT N'USE datarig'",
    ];
    for (n, sql) in fine.into_iter().enumerate() {
        let id = 40 + n as u64;
        let events = run(&session, &mut rx, id, &[sql]).await;
        assert!(!matches!(events.last(), Some(DbEvent::Failed { .. })), "{sql}: runs: {events:?}");
        assert_eq!(db(&session, &mut rx, 100 + id).await.as_deref(), Some("shop"), "{sql}");
    }
    session.close();
}

/// A query session says whether its settings that change how values are shown (`TEXTSIZE`) are
/// those it opened with: right after it connects, then whenever that changes; a statement that
/// may have changed it without saying to what leaves it not so.
#[tokio::test]
async fn the_session_says_whether_its_values_show_as_a_session_opens() {
    let Some(env) = env("the_session_says_whether_its_values_show_as_a_session_opens") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    assert!(matches!(next(&mut rx).await, DbEvent::ValuesAsOpened(true)));
    let said = |events: &[DbEvent]| -> Vec<bool> {
        events
            .iter()
            .filter_map(|e| match e {
                DbEvent::ValuesAsOpened(b) => Some(*b),
                _ => None,
            })
            .collect()
    };
    assert_eq!(said(&run(&session, &mut rx, 1, &["SET TEXTSIZE 10"]).await), [false]);
    assert_eq!(said(&run(&session, &mut rx, 2, &["SELECT 1"]).await), Vec::<bool>::new());
    assert_eq!(said(&run(&session, &mut rx, 3, &["SET TEXTSIZE -1"]).await), [true]);
    assert_eq!(said(&run(&session, &mut rx, 4, &["EXEC sp_executesql N'SET TEXTSIZE 5'"]).await), [false]);
    assert_eq!(said(&run(&session, &mut rx, 5, &["SET TEXTSIZE 2147483647"]).await), [true]);
    // Implicit transactions: a read may open one a session of its own would not see.
    assert_eq!(said(&run(&session, &mut rx, 6, &["SET IMPLICIT_TRANSACTIONS ON"]).await), [false]);
    assert_eq!(said(&run(&session, &mut rx, 7, &["SET IMPLICIT_TRANSACTIONS OFF"]).await), [true]);
    session.close();
}

/// The rows of a held first set fetched to its end, then whether the run failed: every event
/// from the last `FetchMore` on, and the number of the first set's rows in all.
async fn held_to_end(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> (usize, DbEvent) {
    let events = run(session, rx, id, &[sql]).await;
    let Some(DbEvent::Page { rows, more: true, .. }) = events.last() else { panic!("held: {events:?}") };
    let mut n = rows.len();
    loop {
        session.send(DbCommand::FetchMore { id });
        for e in answer(rx, id).await {
            match e {
                DbEvent::Page { rows, more: true, .. } => n += rows.len(),
                DbEvent::Page { rows, more: false, .. } => {
                    return (
                        n + rows.len(),
                        DbEvent::Done { id, outcome: Outcome::Command(String::new()), elapsed: Duration::ZERO },
                    );
                }
                DbEvent::SetRows { set: 0, columns: None, rows, .. } => n += rows.len(),
                e @ DbEvent::Failed { .. } => return (n, e),
                _ => {}
            }
        }
    }
}

/// A held first set whose batch fails after it (in a later set, or with a `THROW` right after
/// its rows) keeps every row the server sent: its last page comes before the failure, as set 0
/// with no columns, and the run fails.
#[tokio::test]
async fn a_held_result_keeps_its_last_page_when_its_batch_fails_after_it() {
    let Some(env) = env("a_held_result_keeps_its_last_page_when_its_batch_fails_after_it") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let big = "SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_columns";
    for (id, sql) in
        [(1, format!("{big}; SELECT 1 AS one; SELECT 1 / 0 AS z")), (2, format!("{big}; THROW 50000, 'zz', 1"))]
    {
        let (rows, end) = held_to_end(&session, &mut rx, id, &sql).await;
        assert!(matches!(end, DbEvent::Failed { cancelled: false, .. }), "{sql}: {end:?}");
        assert_eq!(rows, 250, "every row of the first set: {sql}");
    }
    let events = run(&session, &mut rx, 3, &["SELECT 3"]).await;
    assert_eq!(answered(&events), vec![vec![text("3")]]);
    session.close();
}

/// A held write's result closed early: its later result sets are read and dropped, and said
/// (`more_results`) once the response ended.
#[tokio::test]
async fn a_held_write_closed_early_says_the_sets_it_dropped() {
    let Some(env) = env("a_held_write_closed_early_says_the_sets_it_dropped") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let _ = run(&session, &mut rx, 1, &["CREATE TABLE #zz_ed269_held (id int)"]).await;
    let write = "INSERT INTO #zz_ed269_held OUTPUT inserted.id \
         SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) FROM sys.all_columns; SELECT 1 AS a; SELECT 2 AS b";
    let events = run(&session, &mut rx, 2, &[write]).await;
    assert!(matches!(events.last(), Some(DbEvent::Page { more: true, .. })), "held: {events:?}");
    session.send(DbCommand::ClosePortal { id: 2 });
    let events = run(&session, &mut rx, 3, &["SELECT COUNT(*) FROM #zz_ed269_held"]).await;
    let said: Vec<u32> = events
        .iter()
        .filter_map(|e| match e {
            DbEvent::Info { id: 2, info, .. } => Some(info.more_results),
            _ => None,
        })
        .collect();
    assert_eq!(said, [2], "{events:?}");
    assert_eq!(answered(&events), vec![vec![text("250")]], "the write ran to its end");
    session.close();
}

/// A batch that fails right after a later result set (`THROW`) keeps that set's columns and
/// every row of it, one page or several, and the first set; then the run fails.
#[tokio::test]
async fn a_later_set_before_a_throw_keeps_every_row() {
    let Some(env) = env("a_later_set_before_a_throw_keeps_every_row") else { return };
    let (session, mut rx) = open(&env.url, 100).await;
    let events = run(&session, &mut rx, 1, &["SELECT 1 AS a; SELECT 2 AS b; THROW 50000, 'oops', 1;"]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { cancelled: false, .. })), "{events:?}");
    let got = [(Some(0), 1, names(&["b"]), vec![vec![text("2")]]), (Some(0), 0, names(&["a"]), vec![vec![text("1")]])];
    assert_eq!(results(&events), got, "{events:?}");
    let big = "SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_columns";
    let events = run(&session, &mut rx, 2, &[&format!("SELECT 1 AS a; {big}; THROW 50000, 'oops', 1;")]).await;
    assert!(matches!(events.last(), Some(DbEvent::Failed { cancelled: false, .. })), "{events:?}");
    let got = results(&events);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!((got[0].1, got[0].3.len()), (1, 250), "every row of the later set");
    assert_eq!(got[0].3.last(), Some(&vec![text("250")]));
    assert_eq!(got[1], (Some(0), 0, names(&["a"]), vec![vec![text("1")]]));
    session.close();
}
