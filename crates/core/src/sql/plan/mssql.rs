//! SQL Server's plans: the XML showplan, read with `quick-xml`. The plan action asks for one
//! around its statement ([`request_sql`]): `SET SHOWPLAN_XML ON` in a batch of its own, the
//! statement's batch (planned, never run: the server runs nothing of a batch while the option is
//! on, `SET` and all, but the `OFF` alone in its batch), then `OFF`; with `ANALYZE`, `SET
//! STATISTICS XML ON` around it instead (the statement runs, and each statement's measured plan
//! comes as a result after its own). The driver recognises the request ([`request`]), sends the
//! three itself (the `OFF` whatever the statement came to) and answers with the plan's result:
//! one row of one column ([`COLUMN`]) holding the document.
//!
//! **The document.** `ShowPlanXML` > `BatchSequence` > `Batch` > `Statements` > `StmtSimple`
//! (and the other statement kinds), each with its `QueryPlan` when it has one (a `DECLARE`, a
//! `SET` has none). The first statement with a plan is read; the plans of the others are counted
//! ([`Plan::more_plans`]). A plan nested inside another (a function's) is not read. Each `RelOp`
//! is a node: its operation is its `PhysicalOp`, with its `LogicalOp` after it when that says
//! more (`Hash Match (Inner Join)`, as the server's own tools write it); its target the `Object`
//! its operator names (`[dbo].[orders].[orders_pk] [o]`); its estimates `EstimateRows` (per
//! execution), `AvgRowSize` and `EstimatedTotalSubtreeCost` (the subtree's: a node's own cost is
//! its subtree's less its children's). A `RelOp` under a `ScalarOperator` (a subquery a scalar
//! expression runs) hangs as a `Subquery`.
//!
//! **Measured.** With `STATISTICS XML` each node has a `RunTimeCountersPerThread` per thread
//! that ran it: its rows and executions are summed over the threads; its elapsed time is the
//! longest thread's, and covers the node's children in row mode but only the node itself in
//! batch mode. An operator of a parallel zone that the plan expects to run once runs once on
//! every thread, so its executions are counted once per thread there (the threads are said
//! apart), and its rows are compared with the estimate as one execution's. A node without
//! counters (a `Compute Scalar` the server folds into its parent) measured nothing of its own.
//! The statement's own times are its `CompileTime` (planning) and `QueryTimeStats`'s
//! `ElapsedTime` (execution).

use super::{Actual, MAX_NODES, Plan, PlanError, PlanNode};
use crate::sql::lexer::Tok;
use crate::sql::lexer::mssql::lex;
use crate::sql::risk::{Class, Danger, mssql as risk};
use crate::sql::split::mssql_batches;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// The column the server gives a showplan in: one row, the document of the whole batch.
pub const COLUMN: &str = "Microsoft SQL Server 2005 XML Showplan";

/// The session option around the statement: the plan only, or the statement run and measured.
fn option(analyze: bool) -> &'static str {
    if analyze { "STATISTICS XML" } else { "SHOWPLAN_XML" }
}

/// The text of the plan action for `statement` (`analyze`: run it and measure): the option on
/// in a batch of its own, the statement's batch, the option off, cut by `GO` lines. Sent as one
/// unit, which only the driver reads so ([`request`]).
pub fn request_sql(statement: &str, analyze: bool) -> String {
    let o = option(analyze);
    format!("SET {o} ON\nGO\n{statement}\nGO\nSET {o} OFF")
}

/// The plan action's text read back ([`request_sql`]): the statement's batch, and whether it is
/// measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub statement: &'a str,
    pub analyze: bool,
}

/// `sql` as the plan action's text: exactly three batches, the first turning one of the options
/// on (`SET SHOWPLAN_XML ON`, `SET STATISTICS XML ON`, a `;` and comments around it let be), the
/// last turning the same one off. The driver sends its own `ON` and `OFF`, never these.
pub fn request(sql: &str) -> Option<Request<'_>> {
    let batches = mssql_batches(sql).ok()?;
    let [on, statement, off] = batches.as_slice() else { return None };
    let (analyze, true) = setting(on.text(sql))? else { return None };
    (setting(off.text(sql))? == (analyze, false)).then(|| Request { statement: statement.text(sql), analyze })
}

/// A batch that is only `SET SHOWPLAN_XML ON|OFF` or `SET STATISTICS XML ON|OFF`: (measured, on).
fn setting(batch: &str) -> Option<(bool, bool)> {
    let toks = lex(batch);
    let mut words: Vec<String> =
        toks.iter().filter(|t| !t.is_trivia()).map(|t| t.text(batch).to_ascii_uppercase()).collect();
    if words.last().is_some_and(|w| w == ";") {
        words.pop();
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (measured, value) = match words.as_slice() {
        ["SET", "SHOWPLAN_XML", v] => (false, *v),
        ["SET", "STATISTICS", "XML", v] => (true, *v),
        _ => return None,
    };
    match value {
        "ON" => Some((measured, true)),
        "OFF" => Some((measured, false)),
        _ => None,
    }
}

/// Why the plan action sends nothing on SQL Server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A statement of the batch is not one the plan only plans: a `SET` of an option, a `USE`
    /// and the like act even while the server plans (`SET SHOWPLAN_ALL ON` would stay on after
    /// the action's `OFF`). Planned: `SELECT`, `WITH`, `INSERT`, `UPDATE`, `DELETE`, `MERGE`,
    /// `DECLARE`, `SET @variable`, `EXEC`.
    Planned,
    /// With `ANALYZE`: the batch is not one `SELECT`, `INSERT`, `UPDATE`, `DELETE` or `MERGE`
    /// that only reads and writes rows, the kind a rollback undoes.
    Measured,
    /// With `ANALYZE`: a write that names objects whose changes the rollback may not undo, or
    /// may not undo alone. Each with why.
    NotUndone(Vec<(String, Undone)>),
}

/// Why a rollback may not undo what a measured write changes in an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undone {
    /// A table with a trigger that is on, or one its cascading foreign keys reach: a trigger may
    /// commit, or act outside the transaction.
    Trigger,
    /// A view or an inline function: what it writes to is not read.
    View,
    /// A synonym: it may name another server's object.
    Synonym,
    /// A name of three parts or more: another database's object, not checked.
    OtherDatabase,
    /// The database (its name): the account cannot see all of its catalogue (no `VIEW
    /// DEFINITION`), so a trigger or a cascade could be missed.
    Hidden,
}

/// The words a statement the plan only plans starts with ([`Refusal::Planned`]).
const PLANNED: &[&str] = &["(", "DECLARE", "DELETE", "EXEC", "EXECUTE", "INSERT", "MERGE", "SELECT", "UPDATE", "WITH"];

/// The words a statement the plan action measures starts with ([`Refusal::Measured`]).
const MEASURED: &[&str] = &["(", "DELETE", "INSERT", "MERGE", "SELECT", "UPDATE", "WITH"];

/// Whether the plan only plans every statement of `batch` ([`Refusal::Planned`]).
pub fn plans(batch: &str) -> Result<(), Refusal> {
    let heads = risk::heads(batch).ok_or(Refusal::Planned)?;
    let planned = |(word, variable): &(String, bool)| PLANNED.contains(&word.as_str()) || (word == "SET" && *variable);
    (!heads.is_empty() && heads.iter().all(planned)).then_some(()).ok_or(Refusal::Planned)
}

/// Whether the plan action measures `batch` ([`Refusal::Measured`]): one statement of
/// [`MEASURED`] that the classifier reads as a read or a write of rows (an `INSERT … EXEC`, a
/// `SELECT … INTO` are not). `Ok(true)` when it writes.
pub fn measures(batch: &str) -> Result<bool, Refusal> {
    let heads = risk::heads(batch).ok_or(Refusal::Measured)?;
    let [(word, _)] = heads.as_slice() else { return Err(Refusal::Measured) };
    if !MEASURED.contains(&word.as_str()) {
        return Err(Refusal::Measured);
    }
    let r = risk::classify(batch);
    let rows_only =
        matches!(r.danger, None | Some(Danger::UpdateAll | Danger::DeleteAll | Danger::Merge | Danger::Locks));
    match r.class {
        Class::Read if rows_only => Ok(false),
        Class::Write if rows_only => Ok(true),
        _ => Err(Refusal::Measured),
    }
}

/// The names `batch` writes as they are looked up: every name of one or two parts it holds, as
/// `[schema].[name]` or `[name]` (temporary tables, variables and parts left out are not), and
/// the names of three parts or more apart, as written ([`Undone::OtherDatabase`]).
pub fn names(batch: &str) -> (Vec<String>, Vec<String>) {
    let toks: Vec<_> = lex(batch).into_iter().filter(|t| !t.is_trivia()).collect();
    let (mut local, mut other) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < toks.len() {
        let name = |k: usize| toks.get(k).is_some_and(|t| matches!(t.kind, Tok::Ident | Tok::QuotedIdent));
        let dot = |k: usize| toks.get(k).is_some_and(|t| t.kind == Tok::Dot);
        if !name(i) {
            i += 1;
            continue;
        }
        // A chain of parts: `a`, `a.b`, `a..b`, `a.b.c`, a part left out between two dots.
        let start = i;
        let mut parts: Vec<Option<String>> = Vec::new();
        loop {
            if name(i) {
                parts.push(crate::sql::ident::mssql::unquote(toks[i].text(batch)));
                i += 1;
            } else {
                parts.push(None);
            }
            if !dot(i) {
                break;
            }
            i += 1;
        }
        let written = &batch[toks[start].start..toks[i.saturating_sub(1).max(start)].end];
        let temporary = parts.first().and_then(|p| p.as_deref()).is_some_and(|p| p.starts_with('#'));
        match parts.as_slice() {
            _ if temporary => {}
            [Some(n)] => local.push(crate::sql::ident::mssql::quote_ident(n)),
            [Some(s), Some(n)] => local.push(format!(
                "{}.{}",
                crate::sql::ident::mssql::quote_ident(s),
                crate::sql::ident::mssql::quote_ident(n)
            )),
            p if p.len() >= 3 => other.push(written.to_string()),
            _ => {}
        }
    }
    local.sort();
    local.dedup();
    other.sort();
    other.dedup();
    (local, other)
}

/// Whether `text` is a showplan with a plan in it.
pub(super) fn is_plan(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<ShowPlanXML") && t.contains("<QueryPlan")
}

/// Whether `text` is a showplan with no plan in it: a batch of statements the server has no
/// plan for (`DECLARE @x int`).
pub(super) fn is_empty_showplan(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<ShowPlanXML") && !t.contains("<QueryPlan")
}

/// What the threads of a node counted (`RunTimeCountersPerThread`), summed.
#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    rows: f64,
    executions: f64,
    /// Threads that ran the node at least once.
    threads: u32,
    /// The longest thread's elapsed time; `None` once one thread had none.
    elapsed: Option<f64>,
    timed: bool,
    rows_read: Option<f64>,
    logical_reads: Option<f64>,
    physical_reads: Option<f64>,
    batch: bool,
}

/// A node as it is read, before its times are worked out.
#[derive(Default)]
struct Read {
    counters: Option<Counters>,
    /// Estimated executions (`1 + EstimateRebinds + EstimateRewinds`).
    executions: f64,
    parallel: bool,
    /// The plan expects it to run in batch mode.
    batch: bool,
    /// Its elements' depth: its operator's children are two below.
    depth: usize,
    /// The operator element (the first child that is not one of every node's).
    operator: bool,
    /// The properties the operator's elements give, in their order.
    props: Vec<(String, String)>,
    warnings: Vec<String>,
}

/// The children every `RelOp` may have beside its operator.
const NODE_PARTS: &[&str] =
    &["OutputList", "Warnings", "MemoryFractions", "RunTimeInformation", "RunTimePartitionSummary", "InternalInfo"];

/// A property being read from an operator's element ([`property_of`]).
enum Prop {
    /// The first `ScalarString` inside.
    Scalar,
    /// The column references inside, joined.
    Columns,
    /// `OrderByColumn`s: a column and its direction.
    Order,
    /// `SeekKeys`: prefixes and ranges.
    Seek,
}

/// The property an element of an operator gives, by its name: its label and how it is read.
fn property_of(name: &str) -> Option<(&'static str, Prop)> {
    Some(match name {
        "SeekPredicates" => ("Seek Keys", Prop::Seek),
        "Predicate" => ("Predicate", Prop::Scalar),
        "ProbeResidual" => ("Probe Residual", Prop::Scalar),
        "BuildResidual" => ("Build Residual", Prop::Scalar),
        "PassThru" => ("Pass Through", Prop::Scalar),
        "StartupExpression" => ("Startup Expression", Prop::Scalar),
        "TopExpression" => ("Top Expression", Prop::Scalar),
        "OffsetExpression" => ("Offset Expression", Prop::Scalar),
        "OrderBy" => ("Order By", Prop::Order),
        "GroupBy" => ("Group By", Prop::Columns),
        "HashKeysBuild" => ("Hash Keys Build", Prop::Columns),
        "HashKeysProbe" => ("Hash Keys Probe", Prop::Columns),
        "OuterReferences" => ("Outer References", Prop::Columns),
        "PartitionColumns" => ("Partition Columns", Prop::Columns),
        _ => return None,
    })
}

/// A property being read: whose, its label, how, its element's depth and what was read so far.
struct Reading {
    node: usize,
    label: &'static str,
    how: Prop,
    depth: usize,
    parts: Vec<String>,
    /// Seek keys: the key being read (a `Prefix`, `StartRange` or `EndRange`): its scan type,
    /// its columns and its expressions.
    key: Option<(String, Vec<String>, Vec<String>)>,
    /// Seek keys: the keys of the `SeekKeys` being read, joined at its end.
    keys: Vec<String>,
    /// Order: the next column's direction.
    ascending: Option<bool>,
}

/// The statement's parts outside the tree, for the footer.
#[derive(Default)]
struct Statement {
    optimisation: Option<String>,
    early_abort: Option<String>,
    estimator: Option<String>,
    dop: Option<String>,
    no_parallel: Option<String>,
    memory: Option<(String, Option<String>)>,
    cpu: Option<String>,
    parameters: Vec<String>,
    warnings: Vec<String>,
    missing: Vec<String>,
}

/// A warning being read (a `Warnings` element: its attributes, then each child with its own
/// attributes and the columns under it): its element's depth, the warnings so far, and the
/// node it is of (`None`: the statement's).
struct Warn {
    depth: usize,
    node: Option<usize>,
    out: Vec<String>,
}

/// A missing index being read: its group's impact, the table, and the columns by usage.
#[derive(Default)]
struct Missing {
    impact: String,
    table: String,
    equality: Vec<String>,
    inequality: Vec<String>,
    include: Vec<String>,
    usage: String,
}

/// An attribute of `e`, its value unescaped.
fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
}

/// Every attribute of `e` as `name=value`.
fn attrs_text(e: &BytesStart) -> Vec<String> {
    e.attributes()
        .flatten()
        .filter_map(|a| {
            let v = a.normalized_value(XmlVersion::Implicit1_0).ok()?;
            Some(format!("{}={v}", a.key.local_name().as_ref()))
        })
        .collect()
}

fn num(e: &BytesStart, name: &str) -> Option<f64> {
    attr(e, name).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite())
}

/// A number as the server wrote it, without a fraction when it has none.
fn num_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { format!("{v:.0}") } else { format!("{v}") }
}

/// A `ColumnReference` as the server's tools write it: `[o].[amount]` (the alias, else the
/// table), `[Expr1002]`.
fn column(e: &BytesStart) -> String {
    let col = attr(e, "Column").unwrap_or_default();
    let col = if col.starts_with('[') { col } else { format!("[{}]", col.replace(']', "]]")) };
    match attr(e, "Alias").or_else(|| attr(e, "Table")) {
        Some(owner) => format!("{owner}.{col}"),
        None => col,
    }
}

/// The target an `Object` names: `[dbo].[orders].[orders_pk] [o]`.
fn target(e: &BytesStart) -> Option<String> {
    let table = attr(e, "Table")?;
    let mut t = match attr(e, "Schema") {
        Some(s) => format!("{s}.{table}"),
        None => table,
    };
    if let Some(i) = attr(e, "Index") {
        t = format!("{t}.{i}");
    }
    if let Some(a) = attr(e, "Alias") {
        t = format!("{t} {a}");
    }
    Some(t)
}

/// A seek key as text: `[c].[id] = (5)` for a prefix, `[c].[id] > (5)` for a range.
fn seek_text(scan: &str, columns: &[String], exprs: &[String]) -> String {
    let op = match scan {
        "EQ" => "=",
        "GT" => ">",
        "GE" => ">=",
        "LT" => "<",
        "LE" => "<=",
        "NE" => "<>",
        "IS" => "IS",
        "IS NOT" => "IS NOT",
        other => other,
    };
    let pairs: Vec<String> = columns
        .iter()
        .enumerate()
        .map(|(n, c)| match exprs.get(n) {
            Some(e) => format!("{c} {op} {e}"),
            None => format!("{c} {op}"),
        })
        .collect();
    pairs.join(" AND ")
}

/// The local name of an element.
fn local(e: &BytesStart) -> String {
    e.local_name().as_ref().to_string()
}

/// Read a showplan: the first statement's plan with a tree ([`Plan`]), measured when the
/// document has the counters `STATISTICS XML` adds.
pub fn parse(text: &str) -> Result<Plan, PlanError> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut plan = Plan::default();
    let mut reads: Vec<Read> = Vec::new();
    // Every open element: its local name and, for a node, its index.
    let mut stack: Vec<(String, Option<usize>)> = Vec::new();
    let mut open = Open { reading: None, done: false, prop: None, warn: None, missing: None };
    let mut plans = 0usize;
    let mut seen_root = false;
    let mut statement = Statement::default();
    let mut pending = Statement::default();
    let mut execution_ms: Option<f64> = None;
    loop {
        let event = reader.read_event().map_err(|_| PlanError::Xml)?;
        let (e, empty) = match &event {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(_) => {
                let (name, _) = stack.pop().ok_or(PlanError::Xml)?;
                end_element(&name, stack.len(), &mut open, &mut reads, &mut statement);
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        let name = local(e);
        let depth = stack.len();
        if depth == 0 {
            if name != "ShowPlanXML" || seen_root {
                return Err(PlanError::NotAPlan);
            }
            seen_root = true;
        }
        if name.starts_with("Stmt") && open.reading.is_none() {
            pending = Statement {
                optimisation: attr(e, "StatementOptmLevel"),
                early_abort: attr(e, "StatementOptmEarlyAbortReason"),
                estimator: attr(e, "CardinalityEstimationModelVersion"),
                ..Statement::default()
            };
        }
        if name == "QueryPlan" && !stack.iter().any(|(n, _)| n == "QueryPlan") {
            plans += 1;
            if plans == 1 {
                open.reading = Some(depth);
                statement = std::mem::take(&mut pending);
                plan.planning_ms = num(e, "CompileTime");
                statement.dop = attr(e, "DegreeOfParallelism").filter(|d| d != "0" && d != "1");
                statement.no_parallel = attr(e, "NonParallelPlanReason");
                statement.memory = attr(e, "MemoryGrant").filter(|m| m != "0").map(|m| (m, None));
            }
        }
        let mut node = None;
        // Inside the plan being read, not inside a plan nested in it.
        if let Some(r) = open.reading.filter(|&r| !open.done && depth > r)
            && !stack[r + 1..].iter().any(|(n, _)| n == "QueryPlan")
        {
            node = element(e, &name, depth, r, &stack, &mut open, &mut plan, &mut reads, &mut statement)?;
            if name == "QueryTimeStats" && depth == r + 1 {
                execution_ms = num(e, "ElapsedTime");
            }
        }
        if empty {
            end_element(&name, depth, &mut open, &mut reads, &mut statement);
        } else {
            stack.push((name, node));
        }
    }
    if !seen_root || !stack.is_empty() {
        return Err(PlanError::Xml);
    }
    if plan.nodes.is_empty() {
        return Err(PlanError::NotAPlan);
    }
    plan.more_plans = plans.saturating_sub(1);
    plan.analyzed = reads.iter().any(|r| r.counters.is_some()) || execution_ms.is_some();
    plan.execution_ms = execution_ms.filter(|_| plan.analyzed);
    measured(&mut plan, &reads);
    plan.timed = plan.analyzed && reads.iter().all(|r| r.counters.is_none_or(|c| c.timed));
    for (i, r) in reads.into_iter().enumerate() {
        let n = &mut plan.nodes[i];
        let mut props = r.props;
        if let Some(c) = r.counters {
            if let Some(read) = c.rows_read {
                props.push(("Actual Rows Read".to_string(), num_text(read)));
                n.removed = Some((read - c.rows).max(0.0));
            }
            if let Some(l) = c.logical_reads.filter(|l| *l > 0.0) {
                props.push(("Logical Reads".to_string(), num_text(l)));
            }
            if let Some(p) = c.physical_reads.filter(|p| *p > 0.0) {
                props.push(("Physical Reads".to_string(), num_text(p)));
            }
            if c.threads > 1 {
                props.push(("Threads".to_string(), c.threads.to_string()));
            }
            // Said only where it is not the mode the plan expected.
            if c.batch != r.batch {
                let mode = if c.batch { "Batch" } else { "Row" };
                props.push(("Actual Execution Mode".to_string(), mode.to_string()));
            }
        }
        props.extend(r.warnings.into_iter().map(|w| ("Warning".to_string(), w)));
        n.properties = props;
    }
    costs(&mut plan);
    plan.footer = footer(statement);
    plan.finish();
    Ok(plan)
}

/// An element `e` (`name`, at `depth`) inside the plan read (at depth `r`), under the open
/// elements `stack`: a node it starts (its index), or what it gives the node or the statement
/// it is in.
#[allow(clippy::too_many_arguments)]
fn element(
    e: &BytesStart,
    name: &str,
    depth: usize,
    r: usize,
    stack: &[(String, Option<usize>)],
    open: &mut Open,
    plan: &mut Plan,
    reads: &mut Vec<Read>,
    statement: &mut Statement,
) -> Result<Option<usize>, PlanError> {
    let parent = stack.iter().rev().find_map(|(_, n)| *n);
    let mut node = None;
    if name == "RelOp" {
        if plan.nodes.len() >= MAX_NODES {
            return Err(PlanError::TooBig);
        }
        let i = plan.nodes.len();
        let (n, read) = relop(e, parent, depth, stack, plan);
        if let Some(p) = parent {
            plan.nodes[p].children.push(i);
        }
        plan.nodes.push(n);
        reads.push(read);
        node = Some(i);
    } else if let Some(p) = parent {
        let read = &mut reads[p];
        if depth == read.depth + 1 && !NODE_PARTS.contains(&name) && !read.operator {
            read.operator = true;
        } else if depth == read.depth + 2 && name == "Object" && plan.nodes[p].target.is_none() {
            plan.nodes[p].target = target(e);
        } else if depth == read.depth + 2
            && open.prop.is_none()
            && let Some((label, how)) = property_of(name)
        {
            open.prop = Some(Reading {
                node: p,
                label,
                how,
                depth,
                parts: Vec::new(),
                key: None,
                keys: Vec::new(),
                ascending: None,
            });
        } else if name == "RunTimeCountersPerThread" && depth == read.depth + 2 {
            count(read.counters.get_or_insert(Counters { elapsed: Some(0.0), timed: true, ..Counters::default() }), e);
        } else if name == "Warnings" && depth == read.depth + 1 && open.warn.is_none() {
            open.warn = Some(Warn { depth, node: Some(p), out: attrs_flags(e) });
        }
    } else {
        statement_part(e, name, depth, r, stack, open, statement);
    }
    // What a property or a warning being read takes from the elements inside it.
    if let Some(p) = open.prop.as_mut() {
        read_property(p, name, e, depth);
    }
    if let Some(w) = open.warn.as_mut()
        && depth > w.depth
    {
        if depth == w.depth + 1 {
            let attrs = attrs_text(e);
            w.out.push(if attrs.is_empty() { name.to_string() } else { format!("{name} ({})", attrs.join(", ")) });
        } else if name == "ColumnReference"
            && let Some(last) = w.out.last_mut()
        {
            last.push_str(if last.contains(": ") { ", " } else { ": " });
            last.push_str(&column(e));
        }
    }
    Ok(node)
}

/// A `RelOp` `e` at `depth` under node `parent` (the open elements `stack`): its node, and what
/// is read of it beside.
fn relop(
    e: &BytesStart,
    parent: Option<usize>,
    depth: usize,
    stack: &[(String, Option<usize>)],
    plan: &Plan,
) -> (PlanNode, Read) {
    let mut n = PlanNode { parent, ..PlanNode::default() };
    let physical = attr(e, "PhysicalOp").unwrap_or_default();
    let logical = attr(e, "LogicalOp").unwrap_or_default();
    n.op = if logical.is_empty() || logical == physical { physical } else { format!("{physical} ({logical})") };
    n.plan_rows = num(e, "EstimateRows");
    n.plan_width = num(e, "AvgRowSize");
    n.cost = num(e, "EstimatedTotalSubtreeCost").map(|c| (0.0, c));
    let executions = 1.0 + num(e, "EstimateRebinds").unwrap_or(0.0) + num(e, "EstimateRewinds").unwrap_or(0.0);
    let parallel = attr(e, "Parallel").is_some_and(|p| p == "1" || p == "true");
    let mut props = Vec::new();
    if executions > 1.0 {
        props.push(("Estimated Executions".to_string(), num_text((executions * 100.0).round() / 100.0)));
    }
    if let Some(read) = num(e, "EstimatedRowsRead").filter(|r| Some(*r) != n.plan_rows) {
        props.push(("Estimated Rows Read".to_string(), num_text(read)));
    }
    if let Some(goal) = num(e, "EstimateRowsWithoutRowGoal") {
        props.push(("Estimated Rows Without Row Goal".to_string(), num_text(goal)));
        n.early_stop = true;
    }
    let batch = attr(e, "EstimatedExecutionMode").is_some_and(|m| m == "Batch");
    if batch {
        props.push(("Execution Mode".to_string(), "Batch".to_string()));
    }
    if parallel {
        props.push(("Parallel".to_string(), "true".to_string()));
    }
    // Under a scalar expression of its parent: a subquery it runs.
    let from = stack.iter().rposition(|(_, n)| n.is_some()).map_or(0, |p| p + 1);
    if stack[from..].iter().any(|(n, _)| n == "ScalarOperator") {
        n.relationship = Some("Subquery".to_string());
    }
    if let Some(p) = parent {
        n.depth = plan.nodes[p].depth + 1;
        n.early_stop |= plan.nodes[p].op == "Top";
    }
    (n, Read { executions, parallel, batch, depth, props, ..Read::default() })
}

/// One thread's counters of a node added to `c`.
fn count(c: &mut Counters, e: &BytesStart) {
    let executions = num(e, "ActualExecutions").unwrap_or(0.0);
    c.rows += num(e, "ActualRows").unwrap_or(0.0);
    c.executions += executions;
    if executions > 0.0 {
        c.threads += 1;
    }
    match num(e, "ActualElapsedms") {
        Some(ms) => c.elapsed = c.elapsed.map(|m| m.max(ms)),
        None => c.timed = false,
    }
    let add = |sum: &mut Option<f64>, v: Option<f64>| {
        if let Some(v) = v {
            *sum = Some(sum.unwrap_or(0.0) + v);
        }
    };
    add(&mut c.rows_read, num(e, "ActualRowsRead"));
    add(&mut c.logical_reads, num(e, "ActualLogicalReads"));
    add(&mut c.physical_reads, num(e, "ActualPhysicalReads"));
    c.batch |= attr(e, "ActualExecutionMode").is_some_and(|m| m == "Batch");
}

/// An element `e` of the statement's own parts, outside the tree (the plan read is at depth `r`).
fn statement_part(
    e: &BytesStart,
    name: &str,
    depth: usize,
    r: usize,
    stack: &[(String, Option<usize>)],
    open: &mut Open,
    statement: &mut Statement,
) {
    match name {
        "QueryTimeStats" if depth == r + 1 => statement.cpu = attr(e, "CpuTime"),
        "MemoryGrantInfo" if depth == r + 1 => {
            if let Some(granted) = attr(e, "GrantedMemory").filter(|g| g != "0") {
                statement.memory = Some((granted, attr(e, "MaxUsedMemory")));
            }
        }
        "Warnings" if depth == r + 1 && open.warn.is_none() => {
            open.warn = Some(Warn { depth, node: None, out: attrs_flags(e) });
        }
        "MissingIndexGroup" => {
            open.missing = Some(Missing { impact: attr(e, "Impact").unwrap_or_default(), ..Missing::default() });
        }
        "MissingIndex" => {
            if let Some(m) = open.missing.as_mut() {
                m.table = format!("{}.{}", attr(e, "Schema").unwrap_or_default(), attr(e, "Table").unwrap_or_default());
            }
        }
        "ColumnGroup" => {
            if let Some(m) = open.missing.as_mut() {
                m.usage = attr(e, "Usage").unwrap_or_default();
            }
        }
        "Column" => {
            if let Some(m) = open.missing.as_mut() {
                let c = attr(e, "Name").unwrap_or_default();
                match m.usage.as_str() {
                    "EQUALITY" => m.equality.push(c),
                    "INEQUALITY" => m.inequality.push(c),
                    _ => m.include.push(c),
                }
            }
        }
        "ColumnReference" if stack.last().is_some_and(|(n, _)| n == "ParameterList") => {
            let value = attr(e, "ParameterRuntimeValue").or_else(|| attr(e, "ParameterCompiledValue"));
            if let (Some(c), Some(v)) = (attr(e, "Column"), value) {
                statement.parameters.push(format!("{c} = {v}"));
            }
        }
        _ => {}
    }
}

/// The attributes of a `Warnings` element that are flags set (`NoJoinPredicate="true"`), by name.
fn attrs_flags(e: &BytesStart) -> Vec<String> {
    e.attributes()
        .flatten()
        .filter(|a| a.normalized_value(XmlVersion::Implicit1_0).is_ok_and(|v| v == "true" || v == "1"))
        .map(|a| a.key.local_name().as_ref().to_string())
        .collect()
}

/// What property `p` takes from element `name` (`e`, at `depth`) inside it.
fn read_property(p: &mut Reading, name: &str, e: &BytesStart, depth: usize) {
    if depth <= p.depth {
        return;
    }
    match p.how {
        Prop::Scalar => {
            if p.parts.is_empty()
                && name == "ScalarOperator"
                && let Some(s) = attr(e, "ScalarString")
            {
                p.parts.push(s);
            }
        }
        Prop::Columns => {
            if name == "ColumnReference" {
                p.parts.push(column(e));
            }
        }
        Prop::Order => match name {
            "OrderByColumn" => p.ascending = Some(attr(e, "Ascending").is_none_or(|a| a == "1" || a == "true")),
            "ColumnReference" => {
                let dir = if p.ascending.take().unwrap_or(true) { "ASC" } else { "DESC" };
                p.parts.push(format!("{} {dir}", column(e)));
            }
            _ => {}
        },
        Prop::Seek => match name {
            "Prefix" | "StartRange" | "EndRange" => {
                p.key = Some((attr(e, "ScanType").unwrap_or_default(), Vec::new(), Vec::new()));
            }
            "ColumnReference" => {
                if let Some(k) = p.key.as_mut()
                    && k.2.is_empty()
                {
                    k.1.push(column(e));
                }
            }
            "ScalarOperator" => {
                if let (Some(k), Some(s)) = (p.key.as_mut(), attr(e, "ScalarString")) {
                    // Only the expressions themselves, not the operators inside them.
                    if k.2.len() < k.1.len() {
                        k.2.push(s);
                    }
                }
            }
            _ => {}
        },
    }
}

/// What is being read beside the tree, ended by the elements that close it ([`end_element`]).
struct Open {
    /// The depth of the plan being read (the first), and whether it was read to its end.
    reading: Option<usize>,
    done: bool,
    prop: Option<Reading>,
    warn: Option<Warn>,
    missing: Option<Missing>,
}

/// An element `name` at `depth` ended.
fn end_element(name: &str, depth: usize, open: &mut Open, reads: &mut [Read], statement: &mut Statement) {
    let Open { reading, done, prop, warn, missing } = open;
    if let Some(p) = prop.as_mut() {
        if matches!(p.how, Prop::Seek) {
            match name {
                "Prefix" | "StartRange" | "EndRange" => {
                    if let Some((scan, cols, exprs)) = p.key.take() {
                        p.keys.push(seek_text(&scan, &cols, &exprs));
                    }
                }
                "SeekKeys" => {
                    let keys = std::mem::take(&mut p.keys);
                    if !keys.is_empty() {
                        p.parts.push(keys.join(" AND "));
                    }
                }
                _ => {}
            }
        }
        if depth == p.depth
            && let Some(p) = prop.take()
        {
            let sep = match p.how {
                Prop::Seek => " OR ",
                _ => ", ",
            };
            if !p.parts.is_empty() {
                reads[p.node].props.push((p.label.to_string(), p.parts.join(sep)));
            }
        }
    }
    if let Some(w) = warn.as_ref()
        && depth == w.depth
        && let Some(w) = warn.take()
    {
        match w.node {
            Some(n) => reads[n].warnings.extend(w.out),
            None => statement.warnings.extend(w.out),
        }
    }
    if name == "MissingIndexGroup"
        && let Some(m) = missing.take()
    {
        let mut keys = m.equality;
        keys.extend(m.inequality);
        let mut text = format!("{} ({})", m.table, keys.join(", "));
        if !m.include.is_empty() {
            text = format!("{text} INCLUDE ({})", m.include.join(", "));
        }
        statement.missing.push(format!("Missing index (impact {}): {text}", m.impact));
    }
    if name == "QueryPlan" && *reading == Some(depth) {
        // Done with the plan read; a later one is only counted.
        *done = true;
    }
}

/// Each node's measured rows and times, children before parents (see the module's docs).
fn measured(plan: &mut Plan, reads: &[Read]) {
    if !plan.nodes.iter().enumerate().any(|(i, _)| reads[i].counters.is_some()) {
        return;
    }
    for i in (0..plan.nodes.len()).rev() {
        let r = &reads[i];
        let below: Option<f64> = plan.nodes[i].children.iter().map(|&c| plan.nodes[c].total_ms).sum();
        let total = match r.counters {
            Some(c) => {
                let loops = if r.parallel && r.executions < 1.5 && c.threads > 0 {
                    c.executions / f64::from(c.threads)
                } else {
                    c.executions
                };
                let rows = if loops > 0.0 { c.rows / loops } else { 0.0 };
                plan.nodes[i].actual =
                    Some(Actual { startup_ms: None, total_ms: None, rows, rows_decimals: rows.fract() != 0.0, loops });
                match (c.elapsed.filter(|_| c.timed), c.batch) {
                    (Some(ms), false) => Some(ms),
                    (Some(ms), true) => below.map(|b| b + ms),
                    (None, _) => None,
                }
            }
            // Measured nothing of its own: its children's time is its.
            None => below,
        };
        let n = &mut plan.nodes[i];
        n.total_ms = total;
        n.self_ms = total.map(|t| (t - below.unwrap_or(0.0)).max(0.0));
    }
}

/// Self costs (a node's subtree cost less its children's). A subquery a scalar expression runs
/// may be costed apart from its parent: where the children cost more than their parent, or a
/// node hangs as a subquery, no self cost can be told, for it and for everything under it.
fn costs(plan: &mut Plan) {
    let mut apart = vec![false; plan.nodes.len()];
    for i in (0..plan.nodes.len()).rev() {
        let kids = plan.nodes[i].children.clone();
        let below: f64 = kids.iter().filter_map(|&c| plan.nodes[c].cost.map(|c| c.1)).sum();
        let n = &mut plan.nodes[i];
        apart[i] = n.cost.is_some_and(|(_, t)| below - t > 1e-9 * t.abs().max(below));
        n.self_cost = n.cost.map(|(_, t)| (t - below).max(0.0));
    }
    for i in 0..plan.nodes.len() {
        let n = &plan.nodes[i];
        apart[i] |= n.relationship.as_deref() == Some("Subquery") || n.parent.is_some_and(|p| apart[p]);
        if apart[i] {
            plan.nodes[i].self_cost = None;
        }
    }
}

/// The statement's lines after the tree.
fn footer(s: Statement) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut line = |l: String| out.push((l, Vec::new()));
    if let Some(level) = s.optimisation {
        match s.early_abort {
            Some(why) => line(format!("Optimisation: {level}, ended early: {why}")),
            None => line(format!("Optimisation: {level}")),
        }
    }
    if let Some(v) = s.estimator {
        line(format!("Cardinality estimation model: {v}"));
    }
    if let Some(d) = s.dop {
        line(format!("Degree of parallelism: {d}"));
    }
    if let Some(why) = s.no_parallel {
        line(format!("Not parallel: {why}"));
    }
    match s.memory {
        Some((granted, Some(used))) => line(format!("Memory grant: {granted} KB, {used} KB used")),
        Some((granted, None)) => line(format!("Memory grant: {granted} KB")),
        None => {}
    }
    if let Some(cpu) = s.cpu {
        line(format!("CPU time: {cpu} ms"));
    }
    for w in s.warnings {
        line(format!("Warning: {w}"));
    }
    for m in s.missing {
        line(m);
    }
    if !s.parameters.is_empty() {
        out.push(("Parameters:".to_string(), s.parameters));
    }
    out
}

#[cfg(test)]
mod tests;
