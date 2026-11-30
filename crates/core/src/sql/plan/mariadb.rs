//! MariaDB's plans: `EXPLAIN FORMAT=JSON`, a `query_block` object whose members nest the
//! steps (`nested_loop` of `table`s, `filesort`, `temporary_table`, `subqueries`,
//! `union_result`, `materialized`, `window_functions_computation`, …). Each object member is a
//! node named after its key; an array of objects holds one node each (an item that is a single
//! object member, `{"table": {…}}`, is that member's node); every other member is a property of
//! its node, as the server wrote it. `cost` is the node's estimated cost, `rows` its estimated
//! rows per loop; a table names its target.
//!
//! A measured plan (`ANALYZE FORMAT=JSON`, which runs the statement) is read by
//! [`parse_measured`] only, never by [`parse`]: the same `query_block` beside the optimizer's
//! own time (`query_optimization`), each node with the `r_` members of what it did. A node's
//! `r_loops` and `r_rows` (rows per loop; `null` with `r_loops` 0: never run) are its measured
//! rows and loops; a node with rows and no loops (a single-table `UPDATE`'s table) ran once.
//! Every other `r_` member (`r_total_time_ms`, `r_table_time_ms`, `r_other_time_ms`,
//! `r_filtered`, `r_buffer_size`, `r_engine_stats`, …) is a property as the server wrote it:
//! a node's time is not always its subtree's (a `filesort`'s is the sort's own), so the nodes
//! are weighed by cost, and the statement's times are the optimizer's (planning) and the
//! root `query_block`'s (execution).
//!
//! The statement's estimated rows (the root's) are known only for one table access: the rows
//! the server expects to read times the share its condition keeps (`rows × filtered / 100`).
//! Any other shape (a join, a sort, a group, a subquery, a union) gives none: the server writes
//! no estimate of what the statement returns.

use super::json::{Doc, Value};
use super::{Actual, MAX_NODES, Plan, PlanError, PlanNode};

/// The member of a measured plan (`ANALYZE FORMAT=JSON`), which [`parse`] does not read.
pub(super) const MEASURED: &str = "\"r_loops\"";

/// Whether `text` reads as a plan of MariaDB's JSON (not a measured one).
pub(super) fn is_plan(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('{') && t.contains("\"query_block\"") && !t.contains(MEASURED)
}

/// The node's operation, from the key that holds it.
fn op_of(key: &str) -> String {
    match key {
        "query_block" => "Query block".into(),
        "table" => "Table".into(),
        "nested_loop" => "Nested loop".into(),
        "block-nl-join" => "Block nested loop join".into(),
        "filesort" => "Filesort".into(),
        "temporary_table" => "Temporary table".into(),
        "window_functions_computation" => "Window functions".into(),
        "union_result" => "Union result".into(),
        _ => {
            let words = key.replace(['_', '-'], " ");
            let mut chars = words.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => words,
            }
        }
    }
}

/// The single object member of `i`, if that is all it is (`{"table": {…}}`).
fn single(doc: &Doc, i: usize) -> Option<(&str, usize)> {
    match doc.members(i) {
        [(k, v)] if matches!(doc.get(*v), Value::Object(_)) => Some((k.as_str(), *v)),
        _ => None,
    }
}

/// Read a plan written as MariaDB's `EXPLAIN FORMAT=JSON`; a measured one is not.
pub fn parse(text: &str) -> Result<Plan, PlanError> {
    if text.contains(MEASURED) {
        return Err(PlanError::NotAPlan);
    }
    let doc = super::json::parse(text).map_err(|_| PlanError::Json)?;
    let Some((key, top)) = single(&doc, doc.root).filter(|(k, _)| *k == "query_block") else {
        return Err(PlanError::NotAPlan);
    };
    read(&doc, key, top, false)
}

/// Read a measured plan written as MariaDB's `ANALYZE FORMAT=JSON`: a `query_block`, and
/// beside it at most the optimizer's time (`query_optimization`). A text without any `r_`
/// member measured nothing: not a measured plan.
pub fn parse_measured(text: &str) -> Result<Plan, PlanError> {
    if !text.contains("\"r_") {
        return Err(PlanError::NotAPlan);
    }
    let doc = super::json::parse(text).map_err(|_| PlanError::Json)?;
    let mut top = None;
    let mut optimization = None;
    for (k, v) in doc.members(doc.root) {
        match (k.as_str(), doc.get(*v)) {
            ("query_block", Value::Object(_)) if top.is_none() => top = Some(*v),
            ("query_optimization", Value::Object(_)) if optimization.is_none() => optimization = Some(*v),
            _ => return Err(PlanError::NotAPlan),
        }
    }
    let top = top.ok_or(PlanError::NotAPlan)?;
    let mut plan = read(&doc, "query_block", top, true)?;
    plan.analyzed = true;
    plan.planning_ms = optimization.and_then(|o| time_of(&doc, o));
    plan.execution_ms = time_of(&doc, top);
    plan.finish();
    Ok(plan)
}

/// The `r_total_time_ms` member of object `i`.
fn time_of(doc: &Doc, i: usize) -> Option<f64> {
    doc.members(i).iter().find(|(k, _)| k == "r_total_time_ms").and_then(|(_, v)| doc.num(*v))
}

/// Read the nodes from `query_block` (`top`, under `key`); `measured`: its `r_` members are
/// measures ([`parse_measured`]).
fn read(doc: &Doc, key: &str, top: usize, measured: bool) -> Result<Plan, PlanError> {
    let mut plan = Plan::default();
    // (the key, the object, the parent node, how it hangs under it)
    let mut todo: Vec<(String, usize, Option<usize>, Option<&'static str>)> = vec![(key.into(), top, None, None)];
    while let Some((key, obj, parent, relationship)) = todo.pop() {
        if plan.nodes.len() >= MAX_NODES {
            return Err(PlanError::TooBig);
        }
        let i = plan.nodes.len();
        let depth = parent.map_or(0, |p| plan.nodes[p].depth + 1);
        let mut n = PlanNode {
            op: op_of(&key),
            parent,
            depth,
            relationship: relationship.map(str::to_string),
            ..Default::default()
        };
        let mut kids: Vec<(String, usize, Option<&'static str>)> = Vec::new();
        let (mut loops, mut rows) = (None, None);
        for (k, v) in doc.members(obj) {
            match doc.get(*v) {
                // What a node did (`r_engine_stats`), not a step under it.
                Value::Object(_) if measured && k.starts_with("r_") => {
                    n.properties.push((k.clone(), members_text(doc, *v)));
                }
                Value::Object(_) => kids.push((k.clone(), *v, None)),
                Value::Array(items)
                    if !items.is_empty() && items.iter().all(|&x| matches!(doc.get(x), Value::Object(_))) =>
                {
                    let how = (k == "subqueries").then_some("Subquery");
                    for &item in items {
                        match single(doc, item) {
                            Some((inner, at)) => kids.push((inner.to_string(), at, how)),
                            None => kids.push((k.clone(), item, how)),
                        }
                    }
                }
                _ if measured && k == "r_loops" => loops = Some((k.clone(), *v)),
                _ if measured && k == "r_rows" => rows = Some((k.clone(), *v)),
                _ => {
                    let text = doc.scalar_text(*v).unwrap_or_else(|| list_text(doc, *v));
                    match k.as_str() {
                        "cost" => n.cost = doc.num(*v).map(|c| (0.0, c)),
                        "rows" => n.plan_rows = doc.num(*v),
                        "table_name" => n.target = Some(format!("on {text}")),
                        _ => n.properties.push((k.clone(), text)),
                    }
                }
            }
        }
        n.actual = actual(doc, loops.as_ref().map(|l| l.1), rows.as_ref().map(|r| r.1));
        if n.actual.is_none() {
            // Loops without rows (a query block, a sort), or a measure that is not a number:
            // kept as the server wrote it.
            for (k, v) in [loops, rows].into_iter().flatten() {
                let text = doc.scalar_text(v).unwrap_or_else(|| list_text(doc, v));
                n.properties.push((k, text));
            }
        }
        plan.nodes.push(n);
        if let Some(p) = parent {
            plan.nodes[p].children.push(i);
        }
        // Depth first, in the order the server lists them.
        for (k, v, how) in kids.into_iter().rev() {
            todo.push((k, v, Some(i), how));
        }
    }
    costs(&mut plan);
    plan.nodes[0].plan_rows = statement_rows(&plan);
    plan.finish();
    Ok(plan)
}

/// A node's measured rows and loops from its `r_loops` and `r_rows` (values `loops`, `rows`):
/// `r_loops` 0 never ran (its `r_rows` is `null`); rows without loops ran once; loops without
/// rows, or either not a number, are no measure.
fn actual(doc: &Doc, loops: Option<usize>, rows: Option<usize>) -> Option<Actual> {
    let loops = match loops {
        Some(l) => Some(doc.num(l)?),
        None => None,
    };
    if loops == Some(0.0) {
        return rows.is_none_or(|r| matches!(doc.get(r), Value::Null)).then(Actual::default);
    }
    let rows = doc.num(rows?)?;
    let loops = loops.unwrap_or(1.0);
    (rows.is_finite() && rows >= 0.0 && loops.is_finite() && loops > 0.0).then_some(Actual {
        startup_ms: None,
        total_ms: None,
        rows,
        rows_decimals: rows.fract() != 0.0,
        loops,
    })
}

/// An object's members as the server wrote them: `{"pages_accessed": 4}` as `pages_accessed: 4`.
fn members_text(doc: &Doc, i: usize) -> String {
    doc.members(i)
        .iter()
        .map(|(k, v)| format!("{k}: {}", doc.scalar_text(*v).unwrap_or_else(|| list_text(doc, *v))))
        .collect::<Vec<_>>()
        .join(", ")
}

/// An array of scalars as the server wrote it: `["PRIMARY", "c_id"]` as `PRIMARY, c_id`.
fn list_text(doc: &Doc, i: usize) -> String {
    doc.items(i).iter().filter_map(|&x| doc.scalar_text(x)).collect::<Vec<_>>().join(", ")
}

/// Self costs (a node's cost less its children's), and a node without a cost of its own
/// carrying its children's together, children before parents.
///
/// The server costs some subqueries on their own (a derived table, a scalar subquery): their
/// cost is not inside their parent's. Where the children cost more than their parent, or a node
/// hangs as a subquery, no self cost can be told, for it and for everything under it: no share
/// is better than a wrong one.
fn costs(plan: &mut Plan) {
    let mut apart = vec![false; plan.nodes.len()];
    for i in (0..plan.nodes.len()).rev() {
        let kids = plan.nodes[i].children.clone();
        let below: f64 = kids.iter().filter_map(|&c| plan.nodes[c].cost.map(|c| c.1)).sum();
        let n = &mut plan.nodes[i];
        if n.cost.is_none() && !kids.is_empty() {
            n.cost = Some((0.0, below));
            n.cost_derived = true;
            n.self_cost = Some(0.0);
        } else {
            apart[i] = n.cost.is_some_and(|(_, t)| below - t > 1e-9 * t.abs().max(below));
            n.self_cost = n.cost.map(|(_, t)| (t - below).max(0.0));
        }
    }
    // Parents come before their children.
    for i in 0..plan.nodes.len() {
        let n = &plan.nodes[i];
        apart[i] |= n.relationship.as_deref() == Some("Subquery") || n.parent.is_some_and(|p| apart[p]);
        if apart[i] {
            plan.nodes[i].self_cost = None;
        }
    }
}

/// The rows the statement returns, as far as the plan says it: only for one table access (the
/// query block over one table, through a nested loop or not), its rows times the share its
/// condition keeps.
fn statement_rows(plan: &Plan) -> Option<f64> {
    let tables: Vec<&PlanNode> = plan.nodes.iter().filter(|n| n.op == "Table").collect();
    let only = |op: &str| op == "Query block" || op == "Nested loop" || op == "Table";
    if tables.len() != 1
        || !plan.nodes.iter().all(|n| only(&n.op))
        || plan.nodes.iter().filter(|n| n.op == "Query block").count() != 1
    {
        return None;
    }
    let table = tables[0];
    let rows = table.plan_rows?;
    let filtered = match table.properties.iter().find(|(k, _)| k == "filtered") {
        Some((_, v)) => v.parse::<f64>().ok()?,
        None => 100.0,
    };
    let kept = rows * filtered / 100.0;
    (kept.is_finite() && kept >= 0.0).then_some(kept)
}

#[cfg(test)]
mod tests;
