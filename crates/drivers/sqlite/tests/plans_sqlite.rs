//! SQLite's plans through the driver, on real files of the bundled library: the plan the app
//! asks for (`EXPLAIN QUERY PLAN`) comes as the rows the reader's fixtures were recorded from,
//! reads as a plan, and never runs its statement, on a read-only session or not.

mod common;

use common::*;
use datarig_core::driver::{Cell, ColumnMeta, DbEvent, ExplainFormat, PagingMode};
use std::fmt::Write as _;
use tokio::sync::mpsc::UnboundedReceiver;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../core/src/sql/plan/fixtures/sqlite");
const PLAN: ExplainFormat = ExplainFormat::SqliteQueryPlan;

/// The fixture queries: (name, statement).
fn queries() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(format!("{FIXTURES}/queries.txt")).unwrap();
    text.lines().filter_map(|l| l.split_once('|')).map(|(name, sql)| (name.to_string(), sql.to_string())).collect()
}

/// The result of `sql`, read whole.
async fn rows(
    session: &datarig_core::driver::Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
    execute_in(session, id, &[sql], None, PagingMode::Hold);
    match next(rx).await {
        DbEvent::Page { columns: Some(columns), rows, more: false, .. } => (columns, rows),
        other => panic!("{sql}: {other:?}"),
    }
}

/// Each fixture query's plan rows as the bundled library gives them through the driver, as
/// `fixtures/sqlite/3.54/rows.txt` keeps them: the query's name, then a row per line.
#[tokio::test]
async fn the_bundled_library_plans_the_fixtures_as_recorded() {
    let dir = Scratch::new("plans-recorded");
    let setup = std::fs::read_to_string(format!("{FIXTURES}/setup.sql")).unwrap();
    let path = dir.db("plans.db", &setup);
    let (session, mut rx) = query(&profile(&path), options(1000)).await;
    let mut got = String::new();
    for (n, (name, sql)) in queries().into_iter().enumerate() {
        let (columns, rows) = rows(&session, &mut rx, n as u64 + 1, &PLAN.explain_sql(&sql, false)).await;
        let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, datarig_core::sql::plan::sqlite::COLUMNS, "{name}");
        let _ = writeln!(got, "{name}");
        for row in &rows {
            let cells: Vec<&str> = row.iter().map(|c| c.as_deref().unwrap_or("NULL")).collect();
            let _ = writeln!(got, "  {}", cells.join("|"));
        }
        // A step to plan reads as a plan; none (an `INSERT … VALUES`) says so.
        match rows.is_empty() {
            true => assert!(PLAN.no_plan_in(&columns, &rows), "{name}"),
            false => assert!(PLAN.plan_of(&columns, &rows).is_some(), "{name}: {rows:?}"),
        }
    }
    let want = std::fs::read_to_string(format!("{FIXTURES}/3.54/rows.txt")).unwrap_or_default();
    assert!(got == want, "the recorded rows differ; the library gives:\n{got}");
}

/// A plan never runs its statement: the plans of writes leave the file's bytes as they were,
/// on a read-write session and on a read-only one (where the plan is a read).
#[tokio::test]
async fn a_plan_never_runs_its_statement() {
    let dir = Scratch::new("plans-no-run");
    let path =
        dir.db("plans.db", "CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT); INSERT INTO t(v) VALUES ('a'), ('b');");
    let before = bytes(&path);
    let writes = [
        "INSERT INTO t(v) VALUES ('c')",
        "INSERT INTO t(v) SELECT v FROM t",
        "UPDATE t SET v = 'z'",
        "DELETE FROM t",
        "CREATE TABLE u(x)",
        "DROP TABLE t",
        "CREATE INDEX t_v ON t(v)",
        "REPLACE INTO t(id, v) VALUES (1, 'q')",
    ];
    for read_only in [false, true] {
        let mut opts = options(100);
        opts.read_only = read_only;
        let (session, mut rx) = query(&profile(&path), opts).await;
        for (n, sql) in writes.iter().enumerate() {
            let explain = PLAN.explain_sql(sql, false);
            assert_eq!(explain, format!("EXPLAIN QUERY PLAN {sql}"));
            let (columns, rows) = rows(&session, &mut rx, n as u64 + 1, &explain).await;
            assert!(
                PLAN.plan_of(&columns, &rows).is_some() || PLAN.no_plan_in(&columns, &rows),
                "{sql} (read-only {read_only}): {rows:?}"
            );
        }
        drop(session);
        assert_eq!(bytes(&path), before, "read-only {read_only}");
    }
}
