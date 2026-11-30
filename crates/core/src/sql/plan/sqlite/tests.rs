use super::*;
use crate::driver::{ExplainFormat, ValueKind};
use crate::engine::Why;
use std::fmt::Write as _;

const PLAN: ExplainFormat = ExplainFormat::SqliteQueryPlan;

/// The columns of `EXPLAIN QUERY PLAN` as the driver gives them.
fn columns() -> Vec<ColumnMeta> {
    let col = |name: &str, kind| ColumnMeta::new(name.into(), String::new(), kind, None);
    vec![
        col("id", ValueKind::Integer),
        col("parent", ValueKind::Integer),
        col("notused", ValueKind::Integer),
        col("detail", ValueKind::Text),
    ]
}

fn row(id: &str, parent: &str, detail: &str) -> Vec<Cell> {
    vec![Some(id.into()), Some(parent.into()), Some("0".into()), Some(detail.into())]
}

/// The rows recorded from the bundled library (`fixtures/sqlite/3.54/rows.txt`, kept in step
/// by the driver's `the_bundled_library_plans_the_fixtures_as_recorded`): (name, rows).
fn fixtures() -> Vec<(String, Vec<Vec<Cell>>)> {
    let mut out: Vec<(String, Vec<Vec<Cell>>)> = Vec::new();
    for line in include_str!("../fixtures/sqlite/3.54/rows.txt").lines() {
        match line.strip_prefix("  ") {
            Some(cells) => {
                let row = cells.splitn(4, '|').map(|c| Some(c.to_string())).collect();
                out.last_mut().expect("a query's name first").1.push(row);
            }
            None => out.push((line.to_string(), Vec::new())),
        }
    }
    out
}

/// Each fixture as it reads: its text as the shell draws it, then its nodes (depth, detail).
fn read_all() -> String {
    let mut out = String::new();
    for (name, rows) in fixtures() {
        if rows.is_empty() {
            assert!(PLAN.no_plan_in(&columns(), &rows), "{name}");
            assert!(PLAN.plan_of(&columns(), &rows).is_none(), "{name}");
            let _ = writeln!(out, "{name}: no plan");
            continue;
        }
        let (plan, text) = PLAN.plan_of(&columns(), &rows).unwrap_or_else(|| panic!("{name}: {rows:?}"));
        assert!(!PLAN.no_plan_in(&columns(), &rows), "{name}");
        // The text reads back as the same plan, in every way the app asks.
        assert_eq!(PLAN.read(&text), Ok(plan.clone()), "{name}");
        assert_eq!(PLAN.plan_in(HEAD, "", &text), Some(plan.clone()), "{name}");
        assert_eq!(PLAN.estimated_rows(&text), None, "{name}: no estimate");
        let _ = writeln!(out, "{name}: {} nodes", plan.nodes.len());
        for l in text.lines() {
            let _ = writeln!(out, "  | {l}");
        }
        for n in &plan.nodes {
            let _ = writeln!(out, "  {}{} (parent {:?})", "  ".repeat(n.depth), n.op, n.parent);
            assert!(n.cost.is_none() && n.plan_rows.is_none() && n.actual.is_none(), "{name}: nothing estimated");
        }
    }
    out
}

/// Every fixture reads as a plan, as recorded (`fixtures/sqlite/3.54/read.txt`).
#[test]
fn every_sqlite_fixture_reads_as_recorded() {
    let got = read_all();
    let want = include_str!("../fixtures/sqlite/3.54/read.txt");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
}

/// The rows are drawn as the `sqlite3` shell draws them: siblings in the library's order, a
/// step's own steps under it.
#[test]
fn rows_are_drawn_as_the_shell_draws_them() {
    let rows = [
        row("2", "0", "CO-ROUTINE sub"),
        row("5", "2", "SCAN o"),
        row("7", "2", "USE TEMP B-TREE FOR GROUP BY"),
        row("20", "0", "SCAN sub"),
        row("25", "0", "CORRELATED SCALAR SUBQUERY 1"),
        row("30", "25", "SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"),
    ];
    let text = text_of(&rows).unwrap();
    assert_eq!(
        text,
        "QUERY PLAN\n\
         |--CO-ROUTINE sub\n\
         |  |--SCAN o\n\
         |  `--USE TEMP B-TREE FOR GROUP BY\n\
         |--SCAN sub\n\
         `--CORRELATED SCALAR SUBQUERY 1\n\
         \x20  `--SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"
    );
    let plan = parse(&text).unwrap();
    let ops: Vec<(&str, usize, Option<usize>)> =
        plan.nodes.iter().map(|n| (n.op.as_str(), n.depth, n.parent)).collect();
    assert_eq!(
        ops,
        [
            ("QUERY PLAN", 0, None),
            ("CO-ROUTINE sub", 1, Some(0)),
            ("SCAN o", 2, Some(1)),
            ("USE TEMP B-TREE FOR GROUP BY", 2, Some(1)),
            ("SCAN sub", 1, Some(0)),
            ("CORRELATED SCALAR SUBQUERY 1", 1, Some(0)),
            ("SEARCH c USING INTEGER PRIMARY KEY (rowid=?)", 2, Some(5)),
        ]
    );
    assert_eq!(plan.nodes[0].children, [1, 4, 5]);
    assert_eq!(plan.nodes[1].children, [2, 3]);
    assert_eq!(plan.roots().collect::<Vec<_>>(), [0], "one tree, as the shell draws it");
    // The raw view finds a node on every line, the root on the first.
    assert!(text.lines().all(|l| PLAN.starts_node(l)));
}

/// Rows the reader could not read back are no plan (shown as the rows they are), never a plan
/// of other steps.
#[test]
fn rows_that_are_no_plan_stay_rows() {
    let refused: &[(&str, Vec<Vec<Cell>>)] = &[
        ("no row", vec![]),
        ("a parent that is no step before it", vec![row("2", "9", "SCAN t")]),
        ("a parent after its step", vec![row("2", "3", "SCAN t"), row("3", "0", "SCAN u")]),
        ("the same id twice", vec![row("2", "0", "SCAN t"), row("2", "0", "SCAN u")]),
        ("an id of 0", vec![row("0", "0", "SCAN t")]),
        ("an id that is no number", vec![row("x", "0", "SCAN t")]),
        ("a NULL detail", vec![vec![Some("2".into()), Some("0".into()), Some("0".into()), None]]),
        ("an empty detail", vec![row("2", "0", " ")]),
        ("a detail over two lines", vec![row("2", "0", "SCAN \"a\nb\"")]),
        ("a short row", vec![vec![Some("2".into()), Some("0".into())]]),
    ];
    for (why, rows) in refused {
        assert_eq!(text_of(rows), None, "{why}");
        assert!(PLAN.plan_of(&columns(), rows).is_none(), "{why}");
    }
    // Other columns: not the result of `EXPLAIN QUERY PLAN`.
    let rows = vec![row("2", "0", "SCAN t")];
    let mut other = columns();
    other[3].name = "info".into();
    assert!(PLAN.plan_of(&other, &rows).is_none());
    assert!(!PLAN.no_plan_in(&other, &[]));
    assert!(PLAN.plan_of(&columns()[..3], &rows).is_none());
    // Names in any case are the library's.
    let mut upper = columns();
    upper.iter_mut().for_each(|c| c.name = c.name.to_uppercase());
    assert!(PLAN.plan_of(&upper, &rows).is_some());
}

/// Text that is not drawn as the shell draws a plan is not read.
#[test]
fn text_that_is_not_a_plan_is_not_read() {
    for text in [
        "",
        "QUERY PLAN",
        "query plan\n`--SCAN t",
        "SCAN t",
        "QUERY PLAN\nSCAN t",
        "QUERY PLAN\n`--",
        "QUERY PLAN\n   `--SCAN t",
        "QUERY PLAN\n`--SCAN t\n      `--SCAN u",
    ] {
        assert_eq!(parse(text), Err(PlanError::NotAPlan), "{text:?}");
        assert!(PLAN.plan_in(HEAD, "", text).is_none(), "{text:?}");
    }
    // A plan's text under another column's name is not this format's.
    assert!(PLAN.plan_in("EXPLAIN", "", "QUERY PLAN\n`--SCAN t").is_none());
}

/// SQLite measures nothing and estimates nothing: the plan action with `ANALYZE` is refused as
/// the engine having no such thing, and no estimate is read; a text `EXPLAIN` is not asked again.
#[test]
fn sqlite_plans_are_never_measured_nor_estimated() {
    assert_eq!(PLAN.explain_sql("SELECT 1", false), "EXPLAIN QUERY PLAN SELECT 1");
    assert!(!PLAN.analyses());
    assert_eq!(PLAN.analyse_refused(), Some(Why::NotOnEngine));
    assert!(!PLAN.estimates() && !PLAN.shows_limit());
    assert!(PLAN.is_text() && !PLAN.reports_statement_times() && !PLAN.has_buffers());
    assert!(PLAN.plan_in_rows(), "read whole, never page by page");
    assert!(!PLAN.says_no_plan("EXPLAIN", "-> <not executable by iterator executor>"));
    let d = crate::sql::dialect::Dialect::Sqlite;
    assert_eq!(PLAN.again("EXPLAIN SELECT 1", d), Err(crate::sql::plan::explain::NotJson::Unreadable));
    assert_eq!(PLAN.again_text("EXPLAIN SELECT 1", d), Err(crate::sql::plan::explain::NotJson::Unreadable));
    // The other formats answer as before.
    assert_eq!(ExplainFormat::MariaDbJson.analyse_refused(), Some(Why::NotBuilt));
    for f in [ExplainFormat::PostgresJson, ExplainFormat::MySqlTree] {
        assert_eq!(f.analyse_refused(), None);
    }
    for f in [ExplainFormat::PostgresJson, ExplainFormat::MySqlTree, ExplainFormat::MariaDbJson] {
        assert!(f.estimates() && !f.plan_in_rows());
    }
}
