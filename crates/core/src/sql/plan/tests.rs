use super::json::{Value, parse as json};
use super::*;

#[test]
fn json_reads_every_kind_of_value() {
    let d = json(r#" {"a": [1, -2.50, 3e2], "b": "x\"\\\/\n\u00e9\ud83d\ude00", "c": true, "d": false, "e": null, "f": {}, "g": []} "#)
        .unwrap();
    let a = d.field(d.root, "a").unwrap();
    let nums: Vec<&Value> = d.items(a).iter().map(|&i| d.get(i)).collect();
    assert_eq!(
        nums,
        [&Value::Number("1".into(), 1.0), &Value::Number("-2.50".into(), -2.5), &Value::Number("3e2".into(), 300.0)]
    );
    assert_eq!(d.str(d.field(d.root, "b").unwrap()), Some("x\"\\/\n\u{e9}\u{1F600}"));
    assert_eq!(d.get(d.field(d.root, "c").unwrap()), &Value::Bool(true));
    assert_eq!(d.get(d.field(d.root, "e").unwrap()), &Value::Null);
    assert_eq!(d.get(d.field(d.root, "f").unwrap()), &Value::Object(Vec::new()));
    assert_eq!(d.get(d.field(d.root, "g").unwrap()), &Value::Array(Vec::new()));
    assert_eq!(d.scalar_text(a).as_deref(), Some("1, -2.50, 3e2"));
    assert_eq!(json("3").unwrap().num(0), Some(3.0));
    assert_eq!(json("[[], [[]]]").unwrap().items(0).len(), 2);
}

#[test]
fn json_refuses_what_is_not_json() {
    for bad in ["", "{", "[1,]", "{\"a\":1,}", "{\"a\" 1}", "[1] x", "\"\\q\"", "\"a\nb\"", "nul", "{1: 2}", "[}"] {
        assert!(json(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn explain_wraps_the_statement_and_knows_one() {
    assert_eq!(explain_sql("SELECT 1", false), "EXPLAIN (FORMAT JSON) SELECT 1");
    assert_eq!(explain_sql("DELETE FROM t", true), "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) DELETE FROM t");
    assert!(is_explain("  -- why\n explain select 1"));
    assert!(is_explain("/* c */ EXPLAIN ANALYZE DELETE FROM t"));
    assert!(!is_explain("SELECT 'EXPLAIN'"));
    assert!(!is_explain(""));
}

#[test]
fn buffers_add_up_and_say_their_hit_ratio() {
    let b = Buffers { shared_hit: 90, shared_read: 5, local_hit: 0, local_read: 5, ..Buffers::default() };
    assert_eq!(b.hit_ratio(), Some(0.9));
    assert_eq!(Buffers::default().hit_ratio(), None);
    assert!(Buffers::default().is_empty() && !b.is_empty());
}

#[test]
fn json_refuses_numbers_and_escapes_json_does_not_allow() {
    for bad in ["01", "1.", "-.5", "-", "+1", "1e", "1e400", r#""\u+123""#, r#""\u12g4""#, ".5"] {
        assert!(json(bad).is_err(), "{bad}");
    }
    for good in ["0", "-0", "10", "1.5", "1e5", "1E+5", "-2.5e-3"] {
        assert!(json(good).is_ok(), "{good}");
    }
}

#[test]
fn an_estimate_is_the_root_rows_of_a_plan() {
    let pg = r#"[{"Plan": {"Node Type": "Limit", "Parallel Aware": false, "Startup Cost": 0.00, "Total Cost": 1.50,
        "Plan Rows": 12, "Plan Width": 40, "Plans": [{"Node Type": "Seq Scan", "Parent Relationship": "Outer",
        "Parallel Aware": false, "Relation Name": "t", "Alias": "t", "Startup Cost": 0.00, "Total Cost": 25.00,
        "Plan Rows": 1200, "Plan Width": 40, "Filter": "(a > 1)"}]}}]"#;
    assert_eq!(ExplainFormat::PostgresJson.estimated_rows(pg), Some(12));
    let scan = r#"[{"Plan": {"Node Type": "Seq Scan", "Relation Name": "t", "Alias": "t", "Startup Cost": 0.00,
        "Total Cost": 25.00, "Plan Rows": 1199.6, "Plan Width": 40}}]"#;
    assert_eq!(ExplainFormat::PostgresJson.estimated_rows(scan), Some(1200));
    let tree = "-> Limit: 100 row(s)  (cost=0.35 rows=100)\n    -> Filter: (t.a > 1)  (cost=0.35 rows=333)\n        \
                -> Table scan on t  (cost=0.35 rows=1000)\n";
    assert_eq!(ExplainFormat::MySqlTree.estimated_rows(tree), Some(100));
    let scan = "-> Filter: (t.a > 1)  (cost=0.35 rows=333.3)\n    -> Table scan on t  (cost=0.35 rows=1000)\n";
    assert_eq!(ExplainFormat::MySqlTree.estimated_rows(scan), Some(333));
    // Not a plan, or no estimate at its root: not known (never 0).
    assert_eq!(ExplainFormat::PostgresJson.estimated_rows("not json"), None);
    assert_eq!(ExplainFormat::MySqlTree.estimated_rows(""), None);
    assert_eq!(ExplainFormat::MySqlTree.estimated_rows("-> Rows fetched before execution\n"), None);
}

/// The words and statements of the formats there are, as recorded: what a new format beside
/// them must leave as it is.
#[test]
fn the_existing_formats_answer_as_today() {
    use crate::sql::dialect::MySqlMode;
    let mut got = Vec::new();
    for f in [ExplainFormat::PostgresJson, ExplainFormat::MySqlTree] {
        got.push(format!(
            "{f:?}: {:?} {:?} text {} times {} buffers {} no plan {}",
            f.explain_sql("SELECT 1", false),
            f.explain_sql("SELECT 1", true),
            f.is_text(),
            f.reports_statement_times(),
            f.has_buffers(),
            f.says_no_plan("EXPLAIN", "-> <not executable by iterator executor>"),
        ));
        for d in [Dialect::Postgres, Dialect::MySql(MySqlMode::default()), Dialect::MariaDb(MySqlMode::default())] {
            let again = f.again("EXPLAIN SELECT 1", d).map(|j| j.sql.clone());
            let text = f.again_text("EXPLAIN SELECT 1", d).map(|j| j.sql.clone());
            got.push(format!("{f:?} again in {d:?}: {again:?} {text:?}"));
        }
    }
    assert_eq!(got.len(), 8);
    let got = got.join("\n") + "\n";
    assert_eq!(got, include_str!("fixtures/formats.txt"));
}

/// A statement caps its rows itself with a `LIMIT` or a `FETCH` of its own, not one inside a
/// subquery, a string or a comment.
#[test]
fn a_statement_limits_its_rows_with_its_own_limit_only() {
    use crate::sql::dialect::MySqlMode;
    let d = Dialect::MariaDb(MySqlMode::default());
    for sql in [
        "SELECT * FROM t LIMIT 10",
        "SELECT * FROM t WHERE (id > 1) limit 2, 3",
        "SELECT * FROM t FETCH FIRST 2 ROWS ONLY",
    ] {
        assert!(limits_rows(sql, d), "{sql}");
    }
    for sql in [
        "SELECT * FROM t WHERE (id > 1)",
        "SELECT * FROM t WHERE id IN (SELECT id FROM u LIMIT 1)",
        "SELECT 'LIMIT 1' FROM t",
        "SELECT * FROM t /* LIMIT 1 */",
        "SELECT `limit` FROM t",
    ] {
        assert!(!limits_rows(sql, d), "{sql}");
    }
    assert!(!ExplainFormat::MariaDbJson.shows_limit());
    assert!(ExplainFormat::MySqlTree.shows_limit() && ExplainFormat::PostgresJson.shows_limit());
}
