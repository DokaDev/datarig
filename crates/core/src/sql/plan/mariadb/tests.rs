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

/// A measured plan (`ANALYZE FORMAT=JSON`, which ran the statement) is not read: it stays the
/// server's text. Nor is text that is not MariaDB's JSON plan.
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
    assert!(!f.is_text() && !f.reports_statement_times() && !f.has_buffers());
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

/// A measured plan is never read as a plain one, in the column MariaDB names it or any other:
/// no plan, no estimate, as before measured plans were read.
#[test]
fn measured_plans_are_not_plain_plans() {
    let f = ExplainFormat::MariaDbJson;
    let all = measured_fixtures();
    assert_eq!(all.len(), 15);
    for (name, text) in all {
        assert_eq!(parse(&text), Err(PlanError::NotAPlan), "{name}");
        assert_eq!(f.read(&text), Err(PlanError::NotAPlan), "{name}");
        assert_eq!(f.estimated_rows(&text), None, "{name}");
        for column in ["EXPLAIN", "ANALYZE"] {
            assert!(!f.holds(column, "longtext", &text), "{name} in {column}");
        }
    }
}
