//! Query plans: what a database did (or would do) for one statement, as a tree of nodes, in a
//! model that does not depend on the database ([`Plan`], [`PlanNode`]). PostgreSQL's
//! `EXPLAIN (FORMAT JSON)` is one source ([`pg`]), MySQL's tree text another ([`mysql`]),
//! MariaDB's JSON ([`mariadb`]), SQLite's `EXPLAIN QUERY PLAN` rows ([`sqlite`]) and SQL
//! Server's XML showplan ([`mssql`]) others; the
//! format a driver gives picks the reader ([`ExplainFormat::read`]). [`text`] writes a plan the
//! way `psql` shows a text `EXPLAIN`, from the model alone: nothing is asked of the server again.
//!
//! **Time and cost.** A plan read with `ANALYZE` (and timing) has measured times: each node's
//! total time ([`PlanNode::total_ms`], its subtree's) and self time ([`PlanNode::self_ms`],
//! the total less its children's), worked out by the source (a source knows how its loops and
//! parallel workers count). Without them only the planner's estimated costs are there, and
//! the views weigh nodes by cost ([`Measure::Cost`]): never presented as time.
//!
//! **Hot nodes and misestimates.** A node is hot when its self time is at least [`HOT`] of the
//! statement's execution time (by cost: of the plan's total cost). Its row estimate is off when
//! the estimated and actual rows per loop differ by a factor of [`MISESTIMATE`] or more.

use crate::driver::{Cell, ColumnMeta, ExplainFormat};
use crate::engine::Why;
use crate::sql::dialect::Dialect;
use crate::sql::lexer::Tok;
use crate::sql::risk::mysql::Judge;

pub mod explain;
pub mod json;
pub mod mariadb;
pub mod mssql;
pub mod mysql;
pub mod pg;
pub mod sqlite;
pub mod text;

/// A node whose self time (or cost) is at least this share of the whole is hot.
pub const HOT: f64 = 0.2;

/// Estimated and actual rows this many times apart (either way) are a misestimate.
pub const MISESTIMATE: f64 = 10.0;

/// At most this many nodes are read from one plan.
pub const MAX_NODES: usize = 100_000;

/// A plan: its nodes in depth-first order (a parent before its children, children in the order
/// the source lists them) and what the statement as a whole took.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub nodes: Vec<PlanNode>,
    /// The plan was measured (`ANALYZE`): nodes have actual rows and loops.
    pub analyzed: bool,
    /// The measurement has times (not `ANALYZE` with timing off).
    pub timed: bool,
    pub planning_ms: Option<f64>,
    pub execution_ms: Option<f64>,
    /// Buffers the planning used, when the source reports them.
    pub planning_buffers: Option<Buffers>,
    pub triggers: Vec<TriggerRun>,
    /// What the statement as a whole reported after the tree (settings, planning, triggers,
    /// JIT, times), as lines of the source's text form: a line and the lines indented under it.
    pub footer: Vec<(String, Vec<String>)>,
    /// Plans of the same statement after the first (a rule adds statements): only the first
    /// is read.
    pub more_plans: usize,
    /// What [`Plan::measure`] and [`Plan::total`] say, worked out once by [`Plan::finish`]
    /// (the views ask for them for every node they draw).
    measured: Option<(Measure, f64)>,
}

/// One node of a plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanNode {
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The root is at depth 0.
    pub depth: usize,
    /// The operation as the source's text names it: `Hash Left Join`, `Parallel Seq Scan`,
    /// `Finalize HashAggregate`.
    pub op: String,
    /// What it works on, as its text says it: `on orders o`, `using orders_pkey on orders o`.
    pub target: Option<String>,
    /// How it hangs under its parent, as the source says (`Outer`, `Inner`, `InitPlan`,
    /// `SubPlan`, `Member`, `Subquery`).
    pub relationship: Option<String>,
    /// The name of a subplan (`InitPlan 1`, `SubPlan 2`, `CTE totals`).
    pub subplan: Option<String>,
    /// Estimated startup and total cost.
    pub cost: Option<(f64, f64)>,
    /// [`PlanNode::cost`] is not the server's: the node has none of its own and carries its
    /// children's together (so shares and heat still add up). Views must say so wherever they
    /// show it; the raw view shows the server's text as it came.
    pub cost_derived: bool,
    /// Estimated rows per loop and their width in bytes.
    pub plan_rows: Option<f64>,
    pub plan_width: Option<f64>,
    /// Measured (`ANALYZE`).
    pub actual: Option<Actual>,
    /// Buffers, the node's subtree included (as the source counts them).
    pub buffers: Option<Buffers>,
    /// Rows a filter, a join filter or an index recheck removed, every loop together.
    pub removed: Option<f64>,
    /// Parallel workers planned and launched (a node that gathers them).
    pub workers: Option<(u64, Option<u64>)>,
    /// Everything else the node says, as its text form says it, in that order
    /// (`Filter`, `(amount > 10)`).
    pub properties: Vec<(String, String)>,
    /// Measured time of the node's subtree, every loop together, in milliseconds.
    pub total_ms: Option<f64>,
    /// [`PlanNode::total_ms`] less its children's: the node's own share.
    pub self_ms: Option<f64>,
    /// Estimated total cost less its children's.
    pub self_cost: Option<f64>,
    /// Its parent may stop reading it before its end (a limit, the inner side of a semi join):
    /// fewer rows than estimated is then no misestimate.
    pub early_stop: bool,
    /// Its time is counted inside other nodes that read it (a CTE inside its scans), not in its
    /// parent's.
    pub elsewhere: bool,
}

/// What `ANALYZE` measured on a node: averages per loop, as the server reports them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Actual {
    /// Time to the first row and to the last, per loop (`None`: timing was off).
    pub startup_ms: Option<f64>,
    pub total_ms: Option<f64>,
    /// Rows per loop (fractional from PostgreSQL 18 on).
    pub rows: f64,
    /// The source wrote the rows with decimals (PostgreSQL 18).
    pub rows_decimals: bool,
    pub loops: f64,
}

/// Blocks a node read and wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buffers {
    pub shared_hit: u64,
    pub shared_read: u64,
    pub shared_dirtied: u64,
    pub shared_written: u64,
    pub local_hit: u64,
    pub local_read: u64,
    pub local_dirtied: u64,
    pub local_written: u64,
    pub temp_read: u64,
    pub temp_written: u64,
}

impl Buffers {
    /// Blocks found in the cache and blocks read from outside it (shared and local).
    pub fn hits(&self) -> u64 {
        self.shared_hit + self.local_hit
    }

    pub fn reads(&self) -> u64 {
        self.shared_read + self.local_read
    }

    /// The share of blocks found in the cache, when any block was asked for.
    pub fn hit_ratio(&self) -> Option<f64> {
        let all = self.hits() + self.reads();
        (all > 0).then(|| self.hits() as f64 / all as f64)
    }

    pub fn is_empty(&self) -> bool {
        *self == Buffers::default()
    }
}

/// A trigger that fired while the statement ran.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TriggerRun {
    pub name: String,
    pub relation: Option<String>,
    pub ms: f64,
    pub calls: f64,
}

/// What the plan's nodes are weighed by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    /// Measured time (`ANALYZE` with timing).
    Time,
    /// The planner's estimated cost: not time.
    Cost,
}

/// How far a node's row estimate is off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowsOff {
    /// `max(estimated / actual, actual / estimated)`, both taken as at least one row.
    pub ratio: f64,
    /// More rows came than the planner thought.
    pub under: bool,
}

/// Why a text is not a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// Not JSON.
    Json,
    /// Not XML (SQL Server's showplan).
    Xml,
    /// JSON, but not a plan of the source.
    NotAPlan,
    /// More than [`MAX_NODES`] nodes.
    TooBig,
}

impl Plan {
    /// Some node has a cost, a time or measured rows: the views can weigh the nodes. A plan of
    /// steps only (SQLite's, which estimates and measures nothing) has none.
    pub fn weighed(&self) -> bool {
        self.nodes.iter().any(|n| n.cost.is_some() || n.total_ms.is_some() || n.actual.is_some())
    }

    /// The roots: one, unless the source listed several trees as one plan.
    pub fn roots(&self) -> impl Iterator<Item = usize> + '_ {
        self.nodes.iter().enumerate().filter(|(_, n)| n.parent.is_none()).map(|(i, _)| i)
    }

    /// Work out what the whole is (call once the nodes are complete; a source does).
    pub fn finish(&mut self) {
        self.measured = None;
        let measure =
            if self.timed && self.nodes.iter().all(|n| n.self_ms.is_some()) { Measure::Time } else { Measure::Cost };
        self.measured = Some((measure, 0.0));
        let roots: f64 = self.roots().map(|r| self.inclusive(r)).sum();
        let total = match (measure, self.execution_ms) {
            (Measure::Time, Some(ms)) => ms.max(roots),
            _ => roots,
        };
        self.measured = Some((measure, total));
    }

    /// What the nodes are weighed by: time when every node that ran has its self time.
    pub fn measure(&self) -> Measure {
        match self.measured {
            Some((m, _)) => m,
            None if self.timed && self.nodes.iter().all(|n| n.self_ms.is_some()) => Measure::Time,
            None => Measure::Cost,
        }
    }

    /// Node `i`'s own weight: its self time, or by cost its self cost.
    pub fn weight(&self, i: usize) -> f64 {
        let n = &self.nodes[i];
        match self.measure() {
            Measure::Time => n.self_ms.unwrap_or(0.0),
            Measure::Cost => n.self_cost.unwrap_or(0.0),
        }
    }

    /// Node `i`'s subtree weight: its total time, or by cost its total cost.
    pub fn inclusive(&self, i: usize) -> f64 {
        let n = &self.nodes[i];
        match self.measure() {
            Measure::Time => n.total_ms.unwrap_or(0.0),
            Measure::Cost => n.cost.map_or(0.0, |c| c.1),
        }
    }

    /// What a node's share is a share of: the execution time (by cost, the roots' total cost).
    /// Never less than the roots' own total (a source's execution time may miss a part).
    pub fn total(&self) -> f64 {
        if let Some((_, total)) = self.measured.filter(|(_, t)| *t > 0.0) {
            return total;
        }
        let roots: f64 = self.roots().map(|r| self.inclusive(r)).sum();
        match (self.measure(), self.execution_ms) {
            (Measure::Time, Some(ms)) => ms.max(roots),
            _ => roots,
        }
    }

    /// Node `i`'s own weight as a share of [`Plan::total`] (0 to 1).
    pub fn share(&self, i: usize) -> f64 {
        let total = self.total();
        if total > 0.0 { (self.weight(i) / total).clamp(0.0, 1.0) } else { 0.0 }
    }

    /// Node `i` takes at least [`HOT`] of the whole.
    pub fn is_hot(&self, i: usize) -> bool {
        self.total() > 0.0 && self.share(i) >= HOT
    }

    /// How far node `i`'s row estimate was from what came (per loop), once it ran.
    pub fn rows_off(&self, i: usize) -> Option<RowsOff> {
        let n = &self.nodes[i];
        let a = n.actual.filter(|a| a.loops > 0.0)?;
        let est = n.plan_rows?.max(1.0);
        let act = a.rows.max(1.0);
        let off = RowsOff { ratio: (est / act).max(act / est), under: act > est };
        // Stopped early on purpose: fewer rows tell nothing about the estimate.
        (off.under || !n.early_stop).then_some(off)
    }

    /// [`Plan::rows_off`] when it is a misestimate (at least [`MISESTIMATE`] apart).
    pub fn misestimate(&self, i: usize) -> Option<RowsOff> {
        self.rows_off(i).filter(|o| o.ratio >= MISESTIMATE)
    }

    /// Rows node `i` passed up, every loop together: measured, else estimated per loop.
    pub fn rows_out(&self, i: usize) -> Option<f64> {
        let n = &self.nodes[i];
        match n.actual {
            Some(a) => Some(a.rows * a.loops),
            None => n.plan_rows,
        }
    }

    /// The node with the largest own weight (the first of equals).
    pub fn slowest(&self) -> Option<usize> {
        (0..self.nodes.len()).fold(None, |best: Option<usize>, i| match best {
            Some(b) if self.weight(b) >= self.weight(i) => Some(b),
            _ => Some(i),
        })
    }

    /// The node whose row estimate is furthest off, if any is a misestimate.
    pub fn worst_misestimate(&self) -> Option<(usize, RowsOff)> {
        (0..self.nodes.len()).filter_map(|i| self.misestimate(i).map(|o| (i, o))).fold(
            None,
            |best, (i, o)| match best {
                Some((_, b)) if b.ratio >= o.ratio => best,
                _ => Some((i, o)),
            },
        )
    }

    /// The buffers of the whole plan: the roots' (each counts its subtree).
    pub fn buffers(&self) -> Option<Buffers> {
        let mut all: Option<Buffers> = None;
        for r in self.roots() {
            if let Some(b) = self.nodes[r].buffers {
                let a = all.get_or_insert_with(Buffers::default);
                a.shared_hit += b.shared_hit;
                a.shared_read += b.shared_read;
                a.shared_dirtied += b.shared_dirtied;
                a.shared_written += b.shared_written;
                a.local_hit += b.local_hit;
                a.local_read += b.local_read;
                a.local_dirtied += b.local_dirtied;
                a.local_written += b.local_written;
                a.temp_read += b.temp_read;
                a.temp_written += b.temp_written;
            }
        }
        all
    }

    /// The node's name as one line: its operation and what it works on.
    pub fn label(&self, i: usize) -> String {
        let n = &self.nodes[i];
        match &n.target {
            Some(t) => format!("{} {t}", n.op),
            None => n.op.clone(),
        }
    }
}

/// The seam between plan formats and the rest of the app: everything that depends on how a
/// server writes its plans goes through the format ([`ExplainFormat`]) a driver says it gives —
/// how to ask for one, how to tell one in a result and how to read it. A new format (MySQL's
/// JSON, MariaDB's) is a variant, a reader module and its fixtures (`fixtures/<flavour>/…`).
impl ExplainFormat {
    /// The statement that asks for `statement`'s plan in this format (`analyze`: run it and
    /// measure).
    pub fn explain_sql(self, statement: &str, analyze: bool) -> String {
        match self {
            ExplainFormat::PostgresJson => explain_sql(statement, analyze),
            // Named, as from 8.3 on the session's `explain_format` picks the form otherwise.
            ExplainFormat::MySqlTree if analyze => format!("EXPLAIN ANALYZE FORMAT=TREE {statement}"),
            ExplainFormat::MySqlTree => format!("EXPLAIN FORMAT=TREE {statement}"),
            // `ANALYZE` runs the statement: the driver undoes it as MySQL's `EXPLAIN ANALYZE`.
            ExplainFormat::MariaDbJson if analyze => format!("ANALYZE FORMAT=JSON {statement}"),
            ExplainFormat::MariaDbJson => format!("EXPLAIN FORMAT=JSON {statement}"),
            // Never runs the statement; the library has no measured form.
            ExplainFormat::SqliteQueryPlan => {
                debug_assert!(!analyze, "SQLite's plans are not asked with ANALYZE");
                format!("EXPLAIN QUERY PLAN {statement}")
            }
            // Three batches the driver sends itself; with `ANALYZE` it undoes the statement.
            ExplainFormat::MssqlShowplanXml => mssql::request_sql(statement, analyze),
        }
    }

    /// Whether a result of one column (`column`, its type `type_name`) holding `text` is a plan
    /// in this format. MySQL's tree: a column `EXPLAIN` whose text reads as a tree with at least
    /// one estimate or measure (not any text that starts with `-> `).
    pub fn holds(self, column: &str, type_name: &str, text: &str) -> bool {
        self.plan_in(column, type_name, text).is_some()
    }

    /// The plan a result of one column holds ([`ExplainFormat::holds`]), read once.
    pub fn plan_in(self, column: &str, type_name: &str, text: &str) -> Option<Plan> {
        match self {
            ExplainFormat::PostgresJson if pg::is_plan_column(column, type_name) => pg::parse(text).ok(),
            ExplainFormat::PostgresJson => None,
            ExplainFormat::MySqlTree if column.eq_ignore_ascii_case("EXPLAIN") && mysql::is_tree(text) => {
                mysql::parse(text).ok().filter(|p| p.nodes.iter().any(|n| n.cost.is_some() || n.actual.is_some()))
            }
            ExplainFormat::MySqlTree => None,
            ExplainFormat::MariaDbJson if column.eq_ignore_ascii_case("EXPLAIN") && mariadb::is_plan(text) => {
                mariadb::parse(text).ok()
            }
            // `ANALYZE FORMAT=JSON` names its column so: the measured plan.
            ExplainFormat::MariaDbJson if column.eq_ignore_ascii_case("ANALYZE") => mariadb::parse_measured(text).ok(),
            ExplainFormat::MariaDbJson => None,
            // Its plans are rows of four columns, never one text ([`ExplainFormat::plan_of`]).
            ExplainFormat::SqliteQueryPlan if column == sqlite::HEAD && sqlite::is_plan(text) => {
                sqlite::parse(text).ok()
            }
            ExplainFormat::SqliteQueryPlan => None,
            ExplainFormat::MssqlShowplanXml if column == mssql::COLUMN && mssql::is_plan(text) => {
                mssql::parse(text).ok()
            }
            ExplainFormat::MssqlShowplanXml => None,
        }
    }

    /// The plan a whole result (`columns`, every row of it) is in this format, read once, and
    /// the text it is kept as: one row of one column whose text the format holds
    /// ([`ExplainFormat::plan_in`]); SQLite's rows of `EXPLAIN QUERY PLAN`, kept as the shell
    /// draws them ([`sqlite::text_of`]).
    pub fn plan_of(self, columns: &[ColumnMeta], rows: &[Vec<Cell>]) -> Option<(Plan, String)> {
        match self {
            ExplainFormat::PostgresJson
            | ExplainFormat::MySqlTree
            | ExplainFormat::MariaDbJson
            | ExplainFormat::MssqlShowplanXml => {
                let ([c], [row]) = (columns, rows) else { return None };
                let text = row.first()?.as_deref()?;
                self.plan_in(&c.name, &c.type_name, text).map(|p| (p, text.to_string()))
            }
            ExplainFormat::SqliteQueryPlan if sqlite::is_result(columns) => {
                let text = sqlite::text_of(rows)?;
                sqlite::parse(&text).ok().map(|p| (p, text))
            }
            ExplainFormat::SqliteQueryPlan => None,
        }
    }

    /// A whole result (`columns`, every row of it) in which the server says it has no plan of
    /// this format for the statement: one row of one column that says so
    /// ([`ExplainFormat::says_no_plan`]); SQLite's `EXPLAIN QUERY PLAN` without a row (an
    /// `INSERT … VALUES`: no step to plan).
    pub fn no_plan_in(self, columns: &[ColumnMeta], rows: &[Vec<Cell>]) -> bool {
        match self {
            ExplainFormat::PostgresJson
            | ExplainFormat::MySqlTree
            | ExplainFormat::MariaDbJson
            | ExplainFormat::MssqlShowplanXml => {
                let ([c], [row]) = (columns, rows) else { return false };
                row.first().and_then(|t| t.as_deref()).is_some_and(|text| self.says_no_plan(&c.name, text))
            }
            ExplainFormat::SqliteQueryPlan => rows.is_empty() && sqlite::is_result(columns),
        }
    }

    /// A result of one column holding `text` is the server saying it has no plan of this format
    /// for the statement (MySQL: `-> <not executable by iterator executor>`, a single-table
    /// `UPDATE` or `DELETE`, an `INSERT … VALUES`; SQL Server: a showplan of statements without
    /// a plan, a `DECLARE`).
    pub fn says_no_plan(self, column: &str, text: &str) -> bool {
        match self {
            ExplainFormat::PostgresJson => false,
            ExplainFormat::MySqlTree => {
                column.eq_ignore_ascii_case("EXPLAIN") && text.trim() == "-> <not executable by iterator executor>"
            }
            ExplainFormat::MariaDbJson => false,
            ExplainFormat::SqliteQueryPlan => false,
            ExplainFormat::MssqlShowplanXml => column == mssql::COLUMN && mssql::is_empty_showplan(text),
        }
    }

    /// The rows the planner expects the statement of plan `text` (written in this format, of
    /// one statement, without `ANALYZE`) to return: its root's estimate, rounded. `None` when
    /// the text is not such a plan or its root has no estimate (unknown, never 0).
    pub fn estimated_rows(self, text: &str) -> Option<u64> {
        let plan = self.read(text).ok()?;
        let root = plan.roots().next()?;
        let rows = plan.nodes[root].plan_rows?;
        (rows.is_finite() && rows >= 0.0 && rows < u64::MAX as f64).then(|| rows.round() as u64)
    }

    /// Read a plan written in this format.
    pub fn read(self, text: &str) -> Result<Plan, PlanError> {
        match self {
            ExplainFormat::PostgresJson => pg::parse(text),
            ExplainFormat::MySqlTree => mysql::parse(text),
            ExplainFormat::MariaDbJson => mariadb::parse(text),
            ExplainFormat::SqliteQueryPlan => sqlite::parse(text),
            ExplainFormat::MssqlShowplanXml => mssql::parse(text),
        }
    }

    /// The plan's text came from the server as it is shown (a text format): the raw view and
    /// a copy show it as it came. Otherwise (JSON) the raw view writes the model as text.
    pub fn is_text(self) -> bool {
        match self {
            ExplainFormat::PostgresJson => false,
            ExplainFormat::MySqlTree => true,
            ExplainFormat::MariaDbJson => false,
            // Kept as the shell draws its rows ([`sqlite::text_of`]).
            ExplainFormat::SqliteQueryPlan => true,
            ExplainFormat::MssqlShowplanXml => false,
        }
    }

    /// The format's plan comes as several rows (SQLite's steps), not one: a run that asks for
    /// one is read whole, never page by page.
    pub fn plan_in_rows(self) -> bool {
        match self {
            ExplainFormat::PostgresJson
            | ExplainFormat::MySqlTree
            | ExplainFormat::MariaDbJson
            | ExplainFormat::MssqlShowplanXml => false,
            ExplainFormat::SqliteQueryPlan => true,
        }
    }

    /// Line `line` of a text format's plan ([`ExplainFormat::is_text`]) starts a node, in the
    /// order of the nodes (a line that does not belongs to the node above it): MySQL's `-> `;
    /// every line of SQLite's (`QUERY PLAN`, the root, then a step per line).
    pub fn starts_node(self, line: &str) -> bool {
        match self {
            ExplainFormat::MySqlTree => line.trim_start_matches(' ').starts_with("-> "),
            ExplainFormat::SqliteQueryPlan => true,
            ExplainFormat::PostgresJson | ExplainFormat::MariaDbJson | ExplainFormat::MssqlShowplanXml => false,
        }
    }

    /// The format reports the statement's own times (planning, execution) beside its nodes':
    /// without them (MySQL's tree) the measured total is the roots' times.
    pub fn reports_statement_times(self) -> bool {
        match self {
            // MariaDB's: a measured plan's optimizer time and its root's. SQL Server's: its
            // compile time and the measured statement's elapsed time.
            ExplainFormat::PostgresJson | ExplainFormat::MariaDbJson | ExplainFormat::MssqlShowplanXml => true,
            ExplainFormat::MySqlTree => false,
            ExplainFormat::SqliteQueryPlan => false,
        }
    }

    /// The format has a measured form (`ANALYZE`) the app asks for: SQLite has none, so the plan
    /// action with `ANALYZE` is not offered there.
    pub fn analyses(self) -> bool {
        self.analyse_refused().is_none()
    }

    /// Why the plan action with `ANALYZE` is refused in this format, if it is: SQLite measures
    /// nothing ([`Why::NotOnEngine`]).
    pub fn analyse_refused(self) -> Option<Why> {
        match self {
            ExplainFormat::PostgresJson
            | ExplainFormat::MySqlTree
            | ExplainFormat::MariaDbJson
            | ExplainFormat::MssqlShowplanXml => None,
            ExplainFormat::SqliteQueryPlan => Some(Why::NotOnEngine),
        }
    }

    /// The format's plans estimate the rows a statement returns
    /// ([`ExplainFormat::estimated_rows`] may answer): SQLite's estimate nothing.
    pub fn estimates(self) -> bool {
        match self {
            ExplainFormat::PostgresJson
            | ExplainFormat::MySqlTree
            | ExplainFormat::MariaDbJson
            | ExplainFormat::MssqlShowplanXml => true,
            ExplainFormat::SqliteQueryPlan => false,
        }
    }

    /// The format's plans show what a `LIMIT` of the statement keeps: MariaDB's JSON leaves it
    /// out (its rows are those the table read expects), so an estimate of a statement with a
    /// `LIMIT` is not read from it ([`limits_rows`]).
    pub fn shows_limit(self) -> bool {
        match self {
            // SQL Server's: a `TOP` or an `OFFSET … FETCH` is a `Top` node over what it keeps.
            ExplainFormat::PostgresJson | ExplainFormat::MySqlTree | ExplainFormat::MssqlShowplanXml => true,
            ExplainFormat::MariaDbJson => false,
            // No estimate at all ([`ExplainFormat::estimates`]).
            ExplainFormat::SqliteQueryPlan => false,
        }
    }

    /// The format can count the blocks a node read (PostgreSQL's `BUFFERS`): a plan without
    /// them was asked without, rather than from a server that has none.
    pub fn has_buffers(self) -> bool {
        match self {
            ExplainFormat::PostgresJson => true,
            ExplainFormat::MySqlTree => false,
            ExplainFormat::MariaDbJson => false,
            ExplainFormat::SqliteQueryPlan => false,
            ExplainFormat::MssqlShowplanXml => false,
        }
    }

    /// A text `EXPLAIN` the user ran (`sql`, in dialect `d`), asked again for a plan in this
    /// format ([`explain::json`], [`explain::tree`]); text of another dialect is not read.
    pub fn again(self, sql: &str, d: Dialect) -> Result<explain::JsonExplain, explain::NotJson> {
        match (self, d) {
            (ExplainFormat::PostgresJson, Dialect::Postgres) => explain::json(sql),
            (ExplainFormat::MySqlTree, Dialect::MySql(mode)) => explain::tree(sql, Judge::mysql(mode)),
            (ExplainFormat::MySqlTree, Dialect::MariaDb(mode)) => explain::tree(sql, Judge::mariadb(mode)),
            (
                ExplainFormat::PostgresJson,
                Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            )
            | (ExplainFormat::MySqlTree, Dialect::Postgres | Dialect::Sqlite | Dialect::Mssql) => {
                Err(explain::NotJson::Unreadable)
            }
            // A text `EXPLAIN` is not asked again in MariaDB's JSON (yet): shown as it came.
            (
                ExplainFormat::MariaDbJson,
                Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            ) => Err(explain::NotJson::Unreadable),
            // A text `EXPLAIN` (the library's program) is not asked again as a plan: shown as
            // it came.
            (
                ExplainFormat::SqliteQueryPlan,
                Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            ) => Err(explain::NotJson::Unreadable),
            // T-SQL has no `EXPLAIN` to ask again.
            (
                ExplainFormat::MssqlShowplanXml,
                Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            ) => Err(explain::NotJson::Unreadable),
        }
    }

    /// [`ExplainFormat::again`] as the lexer alone reads `sql` (cheap enough for every frame).
    pub fn again_text(self, sql: &str, d: Dialect) -> Result<explain::JsonExplain, explain::NotJson> {
        match (self, d) {
            (ExplainFormat::PostgresJson, Dialect::Postgres) => explain::json_text(sql),
            (ExplainFormat::MySqlTree, Dialect::MySql(mode) | Dialect::MariaDb(mode)) => explain::tree_text(sql, mode),
            (
                ExplainFormat::PostgresJson,
                Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            )
            | (ExplainFormat::MySqlTree, Dialect::Postgres | Dialect::Sqlite | Dialect::Mssql) => {
                Err(explain::NotJson::Unreadable)
            }
            (
                ExplainFormat::MariaDbJson,
                Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            ) => Err(explain::NotJson::Unreadable),
            // A text `EXPLAIN` (the library's program) is not asked again as a plan: shown as
            // it came.
            (
                ExplainFormat::SqliteQueryPlan,
                Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            ) => Err(explain::NotJson::Unreadable),
            // T-SQL has no `EXPLAIN` to ask again.
            (
                ExplainFormat::MssqlShowplanXml,
                Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql,
            ) => Err(explain::NotJson::Unreadable),
        }
    }
}

/// The SQL that asks PostgreSQL for `statement`'s plan as JSON (`analyze`: run it and measure,
/// with buffers). PostgreSQL syntax: another database asks in its own words.
pub fn explain_sql(statement: &str, analyze: bool) -> String {
    let options = if analyze { "ANALYZE, BUFFERS, FORMAT JSON" } else { "FORMAT JSON" };
    format!("EXPLAIN ({options}) {statement}")
}

/// PostgreSQL `sql` starts with `EXPLAIN` (comments and blanks before it skipped:
/// [`is_explain_in`]).
pub fn is_explain(sql: &str) -> bool {
    is_explain_in(sql, Dialect::Postgres)
}

/// `sql`, text in dialect `d`, starts with `EXPLAIN` (comments and blanks before it skipped).
/// MySQL: also its synonyms `DESCRIBE` and `DESC` (which describe a table too), and the opening
/// of an executable comment before it is skipped. SQL Server: never.
pub fn is_explain_in(sql: &str, d: Dialect) -> bool {
    let words: &[&str] = match d {
        Dialect::Postgres | Dialect::Sqlite => &["EXPLAIN"],
        Dialect::MySql(_) | Dialect::MariaDb(_) => &["EXPLAIN", "DESCRIBE", "DESC"],
        // T-SQL has no `EXPLAIN`: a plan is asked with `SET SHOWPLAN_XML`.
        Dialect::Mssql => &[],
    };
    crate::sql::lexer::lex_in(sql, d)
        .into_iter()
        .filter(|t| !t.is_trivia())
        .find(|t| !(t.kind == Tok::ExecComment && t.text(sql).starts_with("/*")))
        .is_some_and(|t| words.iter().any(|w| t.text(sql).eq_ignore_ascii_case(w)))
}

/// The word `sql`, text in dialect `d`, asks for a plan with when it is a request for one already,
/// so that no other goes around it: `EXPLAIN` (also for its synonyms, [`is_explain_in`]), or
/// `ANALYZE` for MariaDB's `ANALYZE [FORMAT=…] <statement>`, which runs the statement and measures
/// it. `ANALYZE TABLE` is none, and MySQL has no `ANALYZE` of a statement.
pub fn asks_in(sql: &str, d: Dialect) -> Option<&'static str> {
    if is_explain_in(sql, d) {
        return Some("EXPLAIN");
    }
    match d {
        Dialect::MariaDb(_) => {}
        Dialect::Postgres | Dialect::MySql(_) | Dialect::Sqlite | Dialect::Mssql => return None,
    }
    // Read with what an executable comment holds, as `is_explain_in` reads it.
    let mut toks =
        crate::sql::lexer::lex_in(sql, d).into_iter().filter(|t| !t.is_trivia() && t.kind != Tok::ExecComment);
    let analyze = toks.next().is_some_and(|t| t.text(sql).eq_ignore_ascii_case("ANALYZE"));
    let statement = toks.next().is_some_and(|t| {
        ["FORMAT", "SELECT", "VALUES", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE", "("]
            .iter()
            .any(|w| t.text(sql).eq_ignore_ascii_case(w))
    });
    (analyze && statement).then_some("ANALYZE")
}

/// Whether statement `sql` (in dialect `d`) caps its rows itself: a `LIMIT` or a `FETCH` outside
/// every parenthesis (a subquery's own does not count).
pub fn limits_rows(sql: &str, d: Dialect) -> bool {
    let mut depth = 0usize;
    for t in crate::sql::lexer::lex_in(sql, d) {
        match t.kind {
            crate::sql::lexer::Tok::LParen => depth += 1,
            crate::sql::lexer::Tok::RParen => depth = depth.saturating_sub(1),
            crate::sql::lexer::Tok::Keyword | crate::sql::lexer::Tok::Ident if depth == 0 => {
                let w = t.text(sql);
                if w.eq_ignore_ascii_case("LIMIT") || w.eq_ignore_ascii_case("FETCH") {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests;
