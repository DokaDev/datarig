//! SQLite's plans: `EXPLAIN QUERY PLAN`, a result of rows `id`, `parent`, `notused` and
//! `detail`, one step each. A step hangs under the step whose `id` is its `parent` (0: under
//! none), and the library lists a parent before its steps, in the order they run. The library
//! gives no cost, no row estimate and no measured form (it measures nothing): a node is the
//! step's `detail` as the library wrote it (`SCAN t`, `SEARCH t USING INDEX i (a=?)`,
//! `USE TEMP B-TREE FOR ORDER BY`), nothing else.
//!
//! The rows are kept as text the way the `sqlite3` shell draws them ([`text_of`]): `QUERY PLAN`,
//! then a line per step, `|--` before a step with a sibling after it and `` `-- `` before the
//! last, under `|  ` or three blanks for each level above. That is what the raw view and a copy
//! show, and what [`parse`] reads back.

use super::{MAX_NODES, Plan, PlanError, PlanNode};
use crate::driver::{Cell, ColumnMeta};
use std::collections::HashMap;

/// The columns of the result of `EXPLAIN QUERY PLAN`, in order.
pub const COLUMNS: [&str; 4] = ["id", "parent", "notused", "detail"];

/// The first line of a plan's text.
pub(super) const HEAD: &str = "QUERY PLAN";

/// A step with a sibling after it, the last one, and the levels above each.
const MORE: &str = "|--";
const LAST: &str = "`--";
const ABOVE_MORE: &str = "|  ";
const ABOVE_LAST: &str = "   ";

/// The result has the columns of `EXPLAIN QUERY PLAN`, by their names (as the library names
/// them, any case).
pub(super) fn is_result(columns: &[ColumnMeta]) -> bool {
    columns.len() == COLUMNS.len() && columns.iter().zip(COLUMNS).all(|(c, n)| c.name.eq_ignore_ascii_case(n))
}

/// The text of the plan the rows of `EXPLAIN QUERY PLAN` hold, as the shell draws it. `None`
/// when they hold none the reader can read back: no row, an `id` or `parent` that is not a
/// number, the same `id` twice, a step whose parent is no step before it, a `detail` that is
/// empty, `NULL` or spans lines, or more than [`MAX_NODES`] steps.
pub(super) fn text_of(rows: &[Vec<Cell>]) -> Option<String> {
    if rows.is_empty() || rows.len() > MAX_NODES {
        return None;
    }
    let number = |c: Option<&Cell>| c?.as_deref()?.parse::<i64>().ok();
    // Each step's detail and its steps, in the library's order; `top` the steps under none.
    let mut index: HashMap<i64, usize> = HashMap::with_capacity(rows.len());
    let mut steps: Vec<(&str, Vec<usize>)> = Vec::with_capacity(rows.len());
    let mut top: Vec<usize> = Vec::new();
    for row in rows {
        let (id, parent) = (number(row.first())?, number(row.get(1))?);
        let detail = row.get(3)?.as_deref()?;
        if detail.trim().is_empty() || detail.contains(['\n', '\r']) || id == 0 || index.contains_key(&id) {
            return None;
        }
        let i = steps.len();
        match parent {
            0 => top.push(i),
            p => steps[*index.get(&p)?].1.push(i),
        }
        index.insert(id, i);
        steps.push((detail, Vec::new()));
    }
    let mut out = String::from(HEAD);
    // (the step, the prefix of the levels above it, it is the last of its siblings): depth
    // first, in the library's order.
    let mut todo: Vec<(usize, String, bool)> = Vec::new();
    let push = |todo: &mut Vec<(usize, String, bool)>, kids: &[usize], prefix: &str| {
        for (n, &i) in kids.iter().enumerate().rev() {
            todo.push((i, prefix.to_string(), n + 1 == kids.len()));
        }
    };
    push(&mut todo, &top, "");
    while let Some((i, prefix, last)) = todo.pop() {
        let (detail, kids) = &steps[i];
        out.push('\n');
        out.push_str(&prefix);
        out.push_str(if last { LAST } else { MORE });
        out.push_str(detail);
        let below = format!("{prefix}{}", if last { ABOVE_LAST } else { ABOVE_MORE });
        push(&mut todo, kids, &below);
    }
    Some(out)
}

/// Whether `text` reads as a plan's text ([`text_of`]): its first line is `QUERY PLAN`.
pub(super) fn is_plan(text: &str) -> bool {
    text.lines().next() == Some(HEAD)
}

/// Read a plan's text ([`text_of`]): the first line is the root (`QUERY PLAN`, the statement),
/// every other line a node under it, its depth the levels in front of its step. One tree, as
/// the shell draws it, though the library lists the steps of a join side by side.
pub fn parse(text: &str) -> Result<Plan, PlanError> {
    let mut lines = text.lines();
    if lines.next() != Some(HEAD) {
        return Err(PlanError::NotAPlan);
    }
    let mut plan = Plan::default();
    plan.nodes.push(PlanNode { op: HEAD.to_string(), ..Default::default() });
    // The last node at each depth so far: a node's parent is the last one a level up.
    let mut at: Vec<usize> = vec![0];
    for line in lines {
        if plan.nodes.len() >= MAX_NODES {
            return Err(PlanError::TooBig);
        }
        let mut rest = line;
        let mut depth = 1;
        while let Some(r) = rest.strip_prefix(ABOVE_MORE).or_else(|| rest.strip_prefix(ABOVE_LAST)) {
            rest = r;
            depth += 1;
        }
        let detail = rest.strip_prefix(MORE).or_else(|| rest.strip_prefix(LAST)).ok_or(PlanError::NotAPlan)?;
        if detail.trim().is_empty() || depth > at.len() {
            return Err(PlanError::NotAPlan);
        }
        at.truncate(depth);
        let parent = at.last().copied();
        let i = plan.nodes.len();
        plan.nodes.push(PlanNode { parent, depth, op: detail.to_string(), ..Default::default() });
        if let Some(p) = parent {
            plan.nodes[p].children.push(i);
        }
        at.push(i);
    }
    if plan.nodes.len() == 1 {
        return Err(PlanError::NotAPlan);
    }
    plan.finish();
    Ok(plan)
}

#[cfg(test)]
mod tests;
