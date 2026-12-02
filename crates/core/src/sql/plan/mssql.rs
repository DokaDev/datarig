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

use super::{Plan, PlanError};

/// The column the server gives a showplan in: one row, the document of the whole batch.
pub const COLUMN: &str = "Microsoft SQL Server 2005 XML Showplan";

/// The text of the plan action for `statement` (`analyze`: run it and measure). Not built yet.
pub fn request_sql(statement: &str, analyze: bool) -> String {
    let _ = (statement, analyze);
    String::new()
}

/// The plan action's text read back ([`request_sql`]): the statement's batch, and whether it is
/// measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub statement: &'a str,
    pub analyze: bool,
}

/// `sql` as the plan action's text. Not built yet: never.
pub fn request(sql: &str) -> Option<Request<'_>> {
    let _ = sql;
    None
}

/// Why the plan action sends nothing on SQL Server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A statement of the batch is not one the plan only plans.
    Planned,
    /// With `ANALYZE`: the batch is not one statement that only reads and writes rows.
    Measured,
    /// With `ANALYZE`: a write that names objects whose changes the rollback may not undo.
    NotUndone(Vec<(String, Undone)>),
}

/// Why a rollback may not undo what a measured write changes in an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undone {
    Trigger,
    View,
    Synonym,
    OtherDatabase,
    Hidden,
}

/// Not built yet: nothing is planned.
pub fn plans(batch: &str) -> Result<(), Refusal> {
    let _ = batch;
    Err(Refusal::Planned)
}

/// Not built yet: nothing is measured.
pub fn measures(batch: &str) -> Result<bool, Refusal> {
    let _ = batch;
    Err(Refusal::Measured)
}

/// Not built yet: no name.
pub fn names(batch: &str) -> (Vec<String>, Vec<String>) {
    let _ = batch;
    (Vec::new(), Vec::new())
}

pub(super) fn is_plan(text: &str) -> bool {
    let _ = text;
    false
}

pub(super) fn is_empty_showplan(text: &str) -> bool {
    let _ = text;
    false
}

/// Not built yet: no plan is read.
pub fn parse(text: &str) -> Result<Plan, PlanError> {
    let _ = text;
    Err(PlanError::NotAPlan)
}

#[cfg(test)]
mod tests;
