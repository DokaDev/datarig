//! MariaDB's plans: `EXPLAIN FORMAT=JSON`, a `query_block` object whose members nest the
//! steps (`nested_loop` of `table`s, `filesort`, `temporary_table`, `subqueries`,
//! `union_result`, `materialized`, `window_functions_computation`, …). Each object member is a
//! node named after its key; an array of objects holds one node each (an item that is a single
//! object member, `{"table": {…}}`, is that member's node); every other member is a property of
//! its node, as the server wrote it. `cost` is the node's estimated cost, `rows` its estimated
//! rows per loop; a table names its target. `ANALYZE FORMAT=JSON` (which runs the statement:
//! `r_loops` and the other `r_` measures) is not read: it stays raw text.
//!
//! The statement's estimated rows (the root's) are known only for one table access: the rows
//! the server expects to read times the share its condition keeps (`rows × filtered / 100`).
//! Any other shape (a join, a sort, a group, a subquery, a union) gives none: the server writes
//! no estimate of what the statement returns.

use super::json::{Doc, Value};
use super::{MAX_NODES, Plan, PlanError, PlanNode};

/// The member of a measured plan (`ANALYZE FORMAT=JSON`), which is not read.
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

/// Read a plan written as MariaDB's `EXPLAIN FORMAT=JSON`.
pub fn parse(text: &str) -> Result<Plan, PlanError> {
    if text.contains(MEASURED) {
        return Err(PlanError::NotAPlan);
    }
    let doc = super::json::parse(text).map_err(|_| PlanError::Json)?;
    let Some((key, top)) = single(&doc, doc.root).filter(|(k, _)| *k == "query_block") else {
        return Err(PlanError::NotAPlan);
    };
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
        for (k, v) in doc.members(obj) {
            match doc.get(*v) {
                Value::Object(_) => kids.push((k.clone(), *v, None)),
                Value::Array(items)
                    if !items.is_empty() && items.iter().all(|&x| matches!(doc.get(x), Value::Object(_))) =>
                {
                    let how = (k == "subqueries").then_some("Subquery");
                    for &item in items {
                        match single(&doc, item) {
                            Some((inner, at)) => kids.push((inner.to_string(), at, how)),
                            None => kids.push((k.clone(), item, how)),
                        }
                    }
                }
                _ => {
                    let text = doc.scalar_text(*v).unwrap_or_else(|| list_text(&doc, *v));
                    match k.as_str() {
                        "cost" => n.cost = doc.num(*v).map(|c| (0.0, c)),
                        "rows" => n.plan_rows = doc.num(*v),
                        "table_name" => n.target = Some(format!("on {text}")),
                        _ => n.properties.push((k.clone(), text)),
                    }
                }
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
