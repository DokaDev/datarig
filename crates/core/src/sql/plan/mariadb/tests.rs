use super::*;
use crate::driver::ExplainFormat;
use std::fmt::Write as _;

/// The fixtures recorded from MariaDB 11.4 for the queries of `fixtures/mysql/queries.txt`.
fn fixtures() -> Vec<(String, String)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/sql/plan/fixtures/mariadb/11.4");
    let queries = include_str!("../fixtures/mysql/queries.txt");
    queries
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(name, _)| {
            let path = format!("{dir}/{name}.json");
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            (name.to_string(), text)
        })
        .collect()
}

/// Each fixture's plan, one node per line: depth, operation, target, rows, cost, relationship.
fn read_all() -> String {
    let mut out = String::new();
    for (name, text) in fixtures() {
        let plan = parse(&text).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let _ = writeln!(
            out,
            "{name}: {} nodes, estimate {:?}",
            plan.nodes.len(),
            ExplainFormat::MariaDbJson.estimated_rows(&text)
        );
        for n in &plan.nodes {
            let _ = writeln!(
                out,
                "  {}{} {} rows={:?} cost={:?}{}",
                "  ".repeat(n.depth),
                n.op,
                n.target.as_deref().unwrap_or(""),
                n.plan_rows,
                n.cost.map(|c| c.1),
                n.relationship.as_deref().map(|r| format!(" ({r})")).unwrap_or_default(),
            );
        }
    }
    out
}

/// Every fixture reads as a plan, as recorded (`fixtures/mariadb/11.4/read.txt`).
#[test]
fn every_mariadb_fixture_reads_as_recorded() {
    let got = read_all();
    let want = include_str!("../fixtures/mariadb/11.4/read.txt");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
}

/// The statement's rows are estimated only for one table access: its rows times the share
/// its condition keeps. A join, a sort, a group, a subquery or a union gives none.
#[test]
fn only_one_table_access_has_an_estimate() {
    let f = ExplainFormat::MariaDbJson;
    let estimate = |name: &str| {
        let (_, text) = fixtures().into_iter().find(|(n, _)| n == name).expect("a fixture");
        f.estimated_rows(&text)
    };
    assert_eq!(estimate("scan"), Some(200));
    for name in
        ["join_group_sort", "hash_join", "subquery_in", "not_exists", "union", "window", "derived", "scalar_sub"]
    {
        assert_eq!(estimate(name), None, "{name}");
    }
    let one = r#"{"query_block": {"select_id": 1, "cost": 0.01, "nested_loop": [{"table": {"table_name": "users", "access_type": "range", "rows": 40, "filtered": 25}}]}}"#;
    assert_eq!(f.estimated_rows(one), Some(10));
    let no_filter =
        r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "access_type": "ALL", "rows": 7}}}"#;
    assert_eq!(f.estimated_rows(no_filter), Some(7));
}

/// Fixture `name`'s plan.
fn plan_of(name: &str) -> Plan {
    let (_, text) = fixtures().into_iter().find(|(n, _)| n == name).expect("a fixture");
    parse(&text).unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

/// A subquery the server costs on its own (a derived table, a scalar subquery: its cost is not
/// inside its parent's) gives no self cost, so no share and no heat, to the node whose children
/// cost more than it does and to everything under it. Plans whose costs add up keep theirs.
#[test]
fn separately_costed_blocks_have_no_share() {
    let selfs = |p: &Plan| p.nodes.iter().map(|n| n.self_cost).collect::<Vec<_>>();
    let derived = plan_of("derived");
    assert_eq!(selfs(&derived), [Some(0.0), None, None, None, None]);
    let scalar = plan_of("scalar_sub");
    assert_eq!(selfs(&scalar), [None; 5]);
    for p in [&derived, &scalar] {
        assert!((0..p.nodes.len()).all(|i| p.share(i) == 0.0 && !p.is_hot(i)), "{:?}", selfs(p));
    }
    for name in ["subquery_in", "union", "join_group_sort"] {
        let p = plan_of(name);
        assert!(p.nodes.iter().all(|n| n.self_cost.is_some()), "{name}: {:?}", selfs(&p));
        let sum: f64 = (0..p.nodes.len()).map(|i| p.share(i)).sum();
        assert!((sum - 1.0).abs() < 1e-9, "{name}: the shares add up to {sum}");
    }
}

/// A node with only a cost, or only a row estimate, keeps it in the text (and its copies): the
/// server's cost of a query block, the rows of a table it gives no cost for. A cost carried from
/// the children is not the server's and is not written.
#[test]
fn a_lone_cost_or_row_estimate_is_in_the_text() {
    let plan = plan_of("update_multi");
    let lines: Vec<String> = (0..plan.nodes.len()).map(|i| super::super::text::node_line(&plan, i)).collect();
    assert_eq!(
        lines,
        ["Query block  (cost=0.00..0.02)", "Table on c  (rows=1)", "Table on o  (cost=0.00..0.02 rows=10 width=0)"]
    );
    let plan = plan_of("not_exists");
    assert_eq!(super::super::text::node_line(&plan, 2), "Materialization");
}

/// A measured plan (`ANALYZE FORMAT=JSON`, which ran the statement) is not read as a plain one
/// ([`parse_measured`] reads it): it stays the server's text. Nor is text that is not MariaDB's JSON plan.
#[test]
fn a_measured_plan_and_other_text_are_not_read() {
    let f = ExplainFormat::MariaDbJson;
    let measured =
        r#"{"query_block": {"select_id": 1, "r_loops": 1, "table": {"table_name": "t", "rows": 3, "r_rows": 3}}}"#;
    assert_eq!(parse(measured), Err(PlanError::NotAPlan));
    assert!(!f.holds("EXPLAIN", "longtext", measured));
    assert_eq!(f.estimated_rows(measured), None);
    for text in ["", "[]", "{}", "{\"Plan\": {}}", "-> Table scan on t", "not json"] {
        assert!(!f.holds("EXPLAIN", "longtext", text), "{text:?}");
    }
    let plain = r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "rows": 3}}}"#;
    assert!(f.holds("EXPLAIN", "longtext", plain));
    assert!(!f.holds("QUERY PLAN", "longtext", plain), "the column MariaDB names it");
}

/// The format's statement and words: `EXPLAIN FORMAT=JSON`, a JSON form, no statement times and
/// no buffers.
#[test]
fn the_format_asks_with_explain_format_json() {
    let f = ExplainFormat::MariaDbJson;
    assert_eq!(f.explain_sql("SELECT 1", false), "EXPLAIN FORMAT=JSON SELECT 1");
    assert_eq!(f.explain_sql("SELECT 1", true), "ANALYZE FORMAT=JSON SELECT 1");
    // A measured plan has the optimizer's time and its root's.
    assert!(!f.is_text() && f.reports_statement_times() && !f.has_buffers());
    assert!(!f.says_no_plan("EXPLAIN", "{}"));
}

/// The measured plans recorded from MariaDB 11.4 (`ANALYZE FORMAT=JSON`, in a column named
/// `ANALYZE`) for the queries of `fixtures/mysql/queries.txt`.
fn measured_fixtures() -> Vec<(String, String)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/sql/plan/fixtures/mariadb/11.4");
    let queries = include_str!("../fixtures/mysql/queries.txt");
    queries
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(name, _)| {
            let path = format!("{dir}/analyze_{name}.json");
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            (name.to_string(), text)
        })
        .collect()
}

/// A measured plan is never read as a plain one: no estimate, and not a plan in `EXPLAIN`'s
/// column. In the column `ANALYZE` names it (`ANALYZE FORMAT=JSON`), it is the measured plan;
/// a plain plan there is none.
#[test]
fn measured_plans_are_read_in_analyzes_column_only() {
    let f = ExplainFormat::MariaDbJson;
    let all = measured_fixtures();
    assert_eq!(all.len(), 15);
    for (name, text) in all {
        assert_eq!(parse(&text), Err(PlanError::NotAPlan), "{name}");
        assert_eq!(f.read(&text), Err(PlanError::NotAPlan), "{name}");
        assert_eq!(f.estimated_rows(&text), None, "{name}");
        assert!(!f.holds("EXPLAIN", "longtext", &text), "{name} in EXPLAIN");
        let plan = f.plan_in("ANALYZE", "longtext", &text).unwrap_or_else(|| panic!("{name} in ANALYZE"));
        assert_eq!(Ok(plan), parse_measured(&text), "{name}");
        assert!(f.holds("analyze", "longtext", &text), "{name}: the name in any case");
    }
    for (name, text) in fixtures() {
        assert!(!f.holds("ANALYZE", "longtext", &text), "plain {name} in ANALYZE");
    }
}

/// Each measured fixture's plan, one node per line: depth, operation, target, estimated rows,
/// measured rows and loops, relationship; the statement's times.
fn read_all_measured() -> String {
    let mut out = String::new();
    for (name, text) in measured_fixtures() {
        let plan = parse_measured(&text).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let _ = writeln!(
            out,
            "{name}: {} nodes, planning {:?} ms, execution {:?} ms",
            plan.nodes.len(),
            plan.planning_ms,
            plan.execution_ms
        );
        for n in &plan.nodes {
            let actual = match n.actual {
                Some(a) if a.loops <= 0.0 => " never executed".to_string(),
                Some(a) => format!(" actual rows={} loops={}", a.rows, a.loops),
                None => String::new(),
            };
            let _ = writeln!(
                out,
                "  {}{} {} rows={:?}{actual}{}",
                "  ".repeat(n.depth),
                n.op,
                n.target.as_deref().unwrap_or(""),
                n.plan_rows,
                n.relationship.as_deref().map(|r| format!(" ({r})")).unwrap_or_default(),
            );
        }
    }
    out
}

/// Every measured fixture reads as a measured plan, as recorded
/// (`fixtures/mariadb/11.4/analyze_read.txt`).
#[test]
fn every_measured_fixture_reads_as_recorded() {
    let got = read_all_measured();
    let want = include_str!("../fixtures/mariadb/11.4/analyze_read.txt");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
}

/// A measured plan is measured, weighed by cost (a node's time is not always its subtree's),
/// with the optimizer's time as planning and the root block's as execution. Its nodes are the
/// plain plan's: the `r_` objects (`r_engine_stats`) are properties, not steps.
#[test]
fn a_measured_plan_is_measured_and_weighed_by_cost() {
    let scan = measured_fixtures().into_iter().find(|(n, _)| n == "scan").expect("a fixture").1;
    let plan = parse_measured(&scan).expect("a measured plan");
    assert!(plan.analyzed && !plan.timed);
    assert_eq!(plan.measure(), super::super::Measure::Cost);
    assert_eq!((plan.planning_ms, plan.execution_ms), (Some(0.045134358), Some(0.04200871)));
    assert_eq!(plan.nodes.iter().map(|n| n.op.as_str()).collect::<Vec<_>>(), ["Query block", "Table"]);
    let table = &plan.nodes[1];
    let a = table.actual.expect("measured");
    assert_eq!((a.rows, a.loops, a.startup_ms, a.total_ms), (200.0, 1.0, None, None));
    assert_eq!(table.total_ms, None);
    let prop = |n: &PlanNode, k: &str| n.properties.iter().find(|(p, _)| p == k).map(|(_, v)| v.clone());
    assert_eq!(prop(table, "r_engine_stats").as_deref(), Some("pages_accessed: 1"));
    assert_eq!(prop(table, "r_filtered").as_deref(), Some("100"));
    assert_eq!(prop(table, "r_table_time_ms").as_deref(), Some("0.026213768"));
    assert_eq!(prop(table, "r_other_time_ms").as_deref(), Some("0.009918723"));
    assert_eq!(prop(table, "r_rows"), None, "read as the measure");
    assert_eq!(prop(table, "r_loops"), None, "read as the measure");
    // A block's loops without rows stay as written, beside its time.
    assert_eq!(plan.nodes[0].actual, None);
    assert_eq!(prop(&plan.nodes[0], "r_loops").as_deref(), Some("1"));
    assert_eq!(prop(&plan.nodes[0], "r_total_time_ms").as_deref(), Some("0.04200871"));
    // A sort's measures as written.
    let sort = measured_fixtures().into_iter().find(|(n, _)| n == "join_group_sort").expect("a fixture").1;
    let plan = parse_measured(&sort).expect("a measured plan");
    let filesort = plan.nodes.iter().find(|n| n.op == "Filesort").expect("a sort");
    assert_eq!(prop(filesort, "r_buffer_size").as_deref(), Some("480"));
    assert_eq!(prop(filesort, "r_total_time_ms").as_deref(), Some("0.008293386"));
    let o = plan.nodes.iter().find(|n| n.target.as_deref() == Some("on o")).expect("o");
    assert_eq!(o.actual.map(|a| (a.rows, a.loops)), Some((10.0, 58.0)));
}

/// `r_loops` 0 (its `r_rows` `null`) never ran; rows without loops (a single-table `UPDATE`'s
/// table) ran once; loops or rows that are not numbers are no measure, kept as written.
#[test]
fn never_run_once_and_unreadable_measures() {
    let fixture = |name: &str| measured_fixtures().into_iter().find(|(n, _)| n == name).expect("a fixture").1;
    let plan = parse_measured(&fixture("update_multi")).expect("a measured plan");
    let c = plan.nodes.iter().find(|n| n.target.as_deref() == Some("on c")).expect("c");
    assert_eq!(c.actual, Some(Actual::default()), "never executed");
    let plan = parse_measured(&fixture("update_single")).expect("a measured plan");
    assert_eq!(plan.nodes[1].actual.map(|a| (a.rows, a.loops)), Some((10.0, 1.0)));
    let odd = r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "r_loops": "x", "r_rows": 3}}}"#;
    let plan = parse_measured(odd).expect("a measured plan");
    assert_eq!(plan.nodes[1].actual, None);
    let kept: Vec<&str> = plan.nodes[1].properties.iter().map(|(k, _)| k.as_str()).collect();
    assert!(kept.contains(&"r_loops") && kept.contains(&"r_rows"), "{kept:?}");
    let decimals = r#"{"query_block": {"r_loops": 1, "table": {"table_name": "t", "r_loops": 4, "r_rows": 2.5}}}"#;
    let a = parse_measured(decimals).expect("a measured plan").nodes[1].actual.expect("measured");
    assert!(a.rows_decimals && a.rows == 2.5 && a.loops == 4.0);
}

/// What is not a measured plan: a plain plan (no `r_` member), another top member, text that is
/// not JSON. A measured plan is still not read by the plain reader, nor held in either column.
#[test]
fn what_is_not_a_measured_plan() {
    let plain = r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "rows": 3}}}"#;
    assert_eq!(parse_measured(plain), Err(PlanError::NotAPlan));
    let other = r#"{"query_block": {"r_loops": 1}, "extra": {}}"#;
    assert_eq!(parse_measured(other), Err(PlanError::NotAPlan));
    let twice = r#"{"query_block": {"r_loops": 1}, "query_block": {"r_loops": 1}}"#;
    assert_eq!(parse_measured(twice), Err(PlanError::NotAPlan));
    assert_eq!(parse_measured(r#"{"query_optimization": {"r_total_time_ms": 1}}"#), Err(PlanError::NotAPlan));
    assert_eq!(parse_measured("not json \"r_"), Err(PlanError::Json));
    for (name, text) in fixtures() {
        assert_eq!(parse_measured(&text), Err(PlanError::NotAPlan), "{name}: a plain plan");
    }
}
