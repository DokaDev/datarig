use super::*;
use crate::driver::{ColumnMeta, ExplainFormat, ValueKind};
use crate::sql::plan::Measure;
use std::fmt::Write as _;

const PLAN: ExplainFormat = ExplainFormat::MssqlShowplanXml;

/// The fixture queries' names, in `fixtures/mssql/queries.txt`'s order.
fn names_of_queries() -> Vec<String> {
    include_str!("../fixtures/mssql/queries.txt")
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(n, _)| n.into())
        .collect()
}

/// A fixture recorded from SQL Server 2022 (`fixtures/mssql/2022/<name>.xml`).
fn fixture(name: &str) -> String {
    let path = format!("{}/src/sql/plan/fixtures/mssql/2022/{name}.xml", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The plan's result as the driver gives it: one row of one column.
fn result(text: &str) -> (Vec<ColumnMeta>, Vec<Vec<Option<String>>>) {
    (vec![ColumnMeta::new(COLUMN.into(), "nvarchar".into(), ValueKind::Text, None)], vec![vec![Some(text.into())]])
}

fn round(v: f64) -> String {
    let r = (v * 10_000.0).round() / 10_000.0;
    format!("{r}")
}

/// Each fixture's plan, one node per line: depth, operation, target, estimated rows, subtree
/// cost, measured rows and loops, total and self time, then its properties.
fn read_all(names: &[String]) -> String {
    let mut out = String::new();
    for name in names {
        let text = fixture(name);
        let plan = parse(&text).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let (columns, rows) = result(&text);
        // Read the same in every way the app asks.
        assert_eq!(PLAN.plan_of(&columns, &rows), Some((plan.clone(), text.clone())), "{name}");
        assert_eq!(PLAN.read(&text), Ok(plan.clone()), "{name}");
        assert!(PLAN.holds(COLUMN, "nvarchar", &text) && !PLAN.no_plan_in(&columns, &rows), "{name}");
        assert!(!PLAN.holds("EXPLAIN", "nvarchar", &text), "{name}: another column");
        let _ = writeln!(
            out,
            "{name}: {} nodes, estimate {:?}, more plans {}, analyzed {}, timed {}, measure {:?}, planning {:?}, execution {:?}",
            plan.nodes.len(),
            PLAN.estimated_rows(&text),
            plan.more_plans,
            plan.analyzed,
            plan.timed,
            plan.measure(),
            plan.planning_ms,
            plan.execution_ms,
        );
        for (i, n) in plan.nodes.iter().enumerate() {
            let mut line = format!("  {}{}", "  ".repeat(n.depth), plan.label(i));
            let _ = write!(line, " rows={:?} cost={:?}", n.plan_rows, n.cost.map(|c| round(c.1)));
            if let Some(a) = n.actual {
                let _ = write!(line, " actual={}x{}", round(a.rows), round(a.loops));
            }
            if n.total_ms.is_some() || n.self_ms.is_some() {
                let _ = write!(line, " ms={:?}/{:?}", n.total_ms, n.self_ms);
            }
            if let Some(r) = &n.relationship {
                let _ = write!(line, " ({r})");
            }
            if n.early_stop {
                line.push_str(" early-stop");
            }
            let _ = writeln!(out, "{line}");
            for (k, v) in &n.properties {
                let _ = writeln!(out, "  {}  | {k}: {v}", "  ".repeat(n.depth));
            }
        }
        for (line, under) in &plan.footer {
            let _ = writeln!(out, "  = {line}");
            for u in under {
                let _ = writeln!(out, "  =   {u}");
            }
        }
    }
    out
}

fn compare(got: &str, want: &str) {
    let (g, w): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (g, w)) in g.iter().zip(&w).enumerate() {
        assert_eq!(g, w, "line {}", n + 1);
    }
    assert_eq!(g.len(), w.len(), "{got}");
}

/// Every plan recorded from SQL Server 2022 reads as recorded (`fixtures/mssql/2022/read.txt`),
/// with the batch of several statements (its first plan, the others counted).
#[test]
fn every_sqlserver_fixture_reads_as_recorded() {
    let mut names = names_of_queries();
    names.push("batch".into());
    compare(&read_all(&names), include_str!("../fixtures/mssql/2022/read.txt"));
}

/// Every measured plan recorded from SQL Server 2022 reads as recorded
/// (`fixtures/mssql/2022/analyze_read.txt`): rows and executions summed over the threads, the
/// times of row and batch mode.
#[test]
fn every_measured_sqlserver_fixture_reads_as_recorded() {
    let names: Vec<String> = names_of_queries().into_iter().map(|n| format!("analyze_{n}")).collect();
    compare(&read_all(&names), include_str!("../fixtures/mssql/2022/analyze_read.txt"));
}

/// A showplan of statements without a plan (`DECLARE`) is the server saying it has none.
#[test]
fn a_batch_without_a_plan_says_so() {
    let text = fixture("no_plan");
    let (columns, rows) = result(&text);
    assert_eq!(parse(&text), Err(PlanError::NotAPlan));
    assert!(PLAN.no_plan_in(&columns, &rows) && PLAN.says_no_plan(COLUMN, &text));
    assert!(PLAN.plan_of(&columns, &rows).is_none() && !PLAN.holds(COLUMN, "nvarchar", &text));
    assert!(!PLAN.says_no_plan(COLUMN, &fixture("scan")) && !PLAN.says_no_plan("x", &text));
}

/// The planner's estimate of a statement is its root's: a page (`OFFSET … FETCH`) is the rows
/// it keeps, not the table's.
#[test]
fn the_estimate_is_the_roots_and_a_page_keeps_its_cap() {
    assert_eq!(PLAN.estimated_rows(&fixture("scan")), Some(200));
    assert_eq!(PLAN.estimated_rows(&fixture("page")), Some(50));
    assert_eq!(PLAN.estimated_rows(&fixture("subquery_in")), Some(5));
    assert!(PLAN.estimates() && PLAN.shows_limit() && PLAN.analyses() && PLAN.analyse_refused().is_none());
    assert!(!PLAN.is_text() && !PLAN.plan_in_rows() && !PLAN.has_buffers() && PLAN.reports_statement_times());
    assert!(!PLAN.starts_node("anything"));
}

/// Not a showplan, or not XML: no plan.
#[test]
fn text_that_is_not_a_showplan_is_no_plan() {
    for text in ["", "{}", "<ShowPlanXML", "<a><b></a>", "<Other><QueryPlan/></Other>", "<ShowPlanXML/><ShowPlanXML/>"]
    {
        assert!(parse(text).is_err(), "{text}");
        assert!(!PLAN.holds(COLUMN, "nvarchar", text), "{text}");
    }
    assert_eq!(parse("<ShowPlanXML><BatchSequence>"), Err(PlanError::Xml));
    assert_eq!(parse("<Other/>"), Err(PlanError::NotAPlan));
}

/// A plan of a function nested inside the statement's is not read; a later statement's plan is
/// counted; warnings, missing indexes and parameters are said.
#[test]
fn nested_plans_warnings_missing_indexes_and_parameters() {
    let text = r#"<ShowPlanXML xmlns="x"><BatchSequence><Batch><Statements>
        <StmtSimple StatementType="SELECT" StatementOptmLevel="FULL" StatementOptmEarlyAbortReason="TimeOut">
          <QueryPlan DegreeOfParallelism="1" CompileTime="7">
            <Warnings NoJoinPredicate="true"><ColumnsWithNoStatistics><ColumnReference Table="[t]" Column="a"/></ColumnsWithNoStatistics></Warnings>
            <MissingIndexes><MissingIndexGroup Impact="91.5"><MissingIndex Database="[d]" Schema="[dbo]" Table="[t]">
              <ColumnGroup Usage="EQUALITY"><Column Name="[a]"/></ColumnGroup>
              <ColumnGroup Usage="INCLUDE"><Column Name="[b]"/><Column Name="[c]"/></ColumnGroup>
            </MissingIndex></MissingIndexGroup></MissingIndexes>
            <RelOp NodeId="0" PhysicalOp="Nested Loops" LogicalOp="Inner Join" EstimateRows="4" EstimatedTotalSubtreeCost="2">
              <Warnings><SpillToTempDb SpillLevel="1"/></Warnings>
              <NestedLoops>
                <OuterReferences><ColumnReference Table="[t]" Alias="[x]" Column="a"/></OuterReferences>
                <RelOp NodeId="1" PhysicalOp="Table Scan" LogicalOp="Table Scan" EstimateRows="2" EstimatedTotalSubtreeCost="1">
                  <TableScan><Object Schema="[dbo]" Table="[t]" Alias="[x]"/>
                    <Predicate><ScalarOperator ScalarString="[x].[a]&gt;(1)"><Compare><ScalarOperator ScalarString="inner"/></Compare></ScalarOperator></Predicate>
                    <QueryPlan><RelOp NodeId="9" PhysicalOp="Nested" LogicalOp="Nested"/></QueryPlan>
                  </TableScan>
                </RelOp>
                <RelOp NodeId="2" PhysicalOp="Compute Scalar" LogicalOp="Compute Scalar" EstimateRows="1" EstimateRebinds="1" EstimateRewinds="0.5" EstimatedTotalSubtreeCost="0.5">
                  <ComputeScalar><DefinedValues><DefinedValue><ScalarOperator><Subquery>
                    <RelOp NodeId="3" PhysicalOp="Constant Scan" LogicalOp="Constant Scan" EstimateRows="1" EstimatedTotalSubtreeCost="0.1"><ConstantScan/></RelOp>
                  </Subquery></ScalarOperator></DefinedValue></DefinedValues></ComputeScalar>
                </RelOp>
              </NestedLoops>
            </RelOp>
            <ParameterList><ColumnReference Column="@1" ParameterCompiledValue="(5)"/></ParameterList>
          </QueryPlan>
        </StmtSimple>
        <StmtSimple StatementType="SELECT"><QueryPlan><RelOp NodeId="0" PhysicalOp="Later" LogicalOp="Later"/></QueryPlan></StmtSimple>
      </Statements></Batch></BatchSequence></ShowPlanXML>"#;
    let plan = parse(text).unwrap();
    let ops: Vec<(usize, &str)> = plan.nodes.iter().map(|n| (n.depth, n.op.as_str())).collect();
    assert_eq!(ops, [(0, "Nested Loops (Inner Join)"), (1, "Table Scan"), (1, "Compute Scalar"), (2, "Constant Scan")]);
    assert_eq!(plan.more_plans, 1);
    assert_eq!(plan.nodes[1].target.as_deref(), Some("[dbo].[t] [x]"));
    assert_eq!(plan.nodes[3].relationship.as_deref(), Some("Subquery"));
    assert_eq!(plan.nodes[3].self_cost, None, "a subquery's cost is apart");
    assert_eq!(plan.nodes[1].self_cost, Some(1.0));
    let props = |i: usize| plan.nodes[i].properties.clone();
    let p = |k: &str, v: &str| (k.to_string(), v.to_string());
    assert_eq!(props(0), [p("Outer References", "[x].[a]"), p("Warning", "SpillToTempDb (SpillLevel=1)")]);
    assert_eq!(props(1), [p("Predicate", "[x].[a]>(1)")]);
    assert_eq!(props(2), [p("Estimated Executions", "2.5")]);
    let footer: Vec<&str> = plan.footer.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(
        footer,
        [
            "Optimisation: FULL, ended early: TimeOut",
            "Warning: NoJoinPredicate",
            "Warning: ColumnsWithNoStatistics: [t].[a]",
            "Missing index (impact 91.5): [dbo].[t] ([a]) INCLUDE ([b], [c])",
            "Parameters:",
        ]
    );
    assert_eq!(plan.footer.last().unwrap().1, ["@1 = (5)"]);
    assert_eq!(plan.planning_ms, Some(7.0));
    assert!(!plan.analyzed && plan.measure() == Measure::Cost);
}

/// The plan action's text, and only it, reads back as a request, its statement as written.
#[test]
fn the_plan_actions_text_reads_back_as_a_request() {
    let stmt = "SELECT 1\n-- GO\nFROM t";
    for analyze in [false, true] {
        let sql = PLAN.explain_sql(stmt, analyze);
        assert_eq!(sql, request_sql(stmt, analyze));
        assert_eq!(request(&sql), Some(Request { statement: stmt, analyze }), "{sql}");
    }
    assert_eq!(request_sql("SELECT 1", false), "SET SHOWPLAN_XML ON\nGO\nSELECT 1\nGO\nSET SHOWPLAN_XML OFF");
    assert_eq!(request_sql("SELECT 1", true), "SET STATISTICS XML ON\nGO\nSELECT 1\nGO\nSET STATISTICS XML OFF");
    let yes = [
        "set showplan_xml on;\ngo\nSELECT 1\ngo\n/* c */ SET SHOWPLAN_XML OFF ;",
        "SET STATISTICS XML ON\r\nGO\r\nUPDATE t SET a = 1\r\nGO\r\nSET STATISTICS XML OFF",
    ];
    for sql in yes {
        assert!(request(sql).is_some(), "{sql}");
    }
    let no = [
        "SELECT 1",
        "SET SHOWPLAN_XML ON\nGO\nSELECT 1",
        "SET SHOWPLAN_XML ON\nGO\nSELECT 1\nGO\nSET STATISTICS XML OFF",
        "SET SHOWPLAN_XML OFF\nGO\nSELECT 1\nGO\nSET SHOWPLAN_XML OFF",
        "SET SHOWPLAN_XML ON\nGO\nSELECT 1\nGO\nSELECT 2\nGO\nSET SHOWPLAN_XML OFF",
        "SET SHOWPLAN_XML ON; SELECT 1\nGO\nSELECT 1\nGO\nSET SHOWPLAN_XML OFF",
        "SET SHOWPLAN_ALL ON\nGO\nSELECT 1\nGO\nSET SHOWPLAN_ALL OFF",
        "SET SHOWPLAN_XML ON\nGO 2\nSELECT 1\nGO\nSET SHOWPLAN_XML OFF",
        "SET SHOWPLAN_XML ON\nGO\nGO\nSET SHOWPLAN_XML OFF",
    ];
    for sql in no {
        assert_eq!(request(sql), None, "{sql}");
    }
}

/// The plan only plans a batch of statements the server runs none of while it plans; `ANALYZE`
/// measures one statement that reads or writes rows.
#[test]
fn what_the_plan_and_analyze_take() {
    let planned = [
        "SELECT * FROM t",
        "WITH c AS (SELECT 1 AS a) SELECT a FROM c",
        "DECLARE @x int = 1; SELECT * FROM t WHERE a = @x",
        "SET @x = 1",
        "UPDATE t SET a = 1",
        "DELETE FROM t",
        "INSERT INTO t VALUES (1)",
        "MERGE t USING s ON t.a = s.a WHEN MATCHED THEN DELETE;",
        "EXEC dbo.p",
        "(SELECT 1) UNION (SELECT 2)",
        "CREATE TABLE z (a int)",
    ];
    for sql in &planned[..10] {
        assert_eq!(plans(sql), Ok(()), "{sql}");
    }
    let not_planned = [
        "SET SHOWPLAN_ALL ON",
        "SET LOCK_TIMEOUT 5",
        "USE master",
        "SELECT 1 SET NOCOUNT ON",
        "CREATE TABLE z (a int)",
        "DBCC CHECKDB",
        "IF 1 = 1 SELECT 1",
        "BEGIN TRAN",
        "",
        "SELECT 'x",
    ];
    for sql in not_planned {
        assert_eq!(plans(sql), Err(Refusal::Planned), "{sql}");
    }
    let measured = [
        ("SELECT * FROM t", false),
        ("WITH c AS (SELECT 1 AS a) SELECT a FROM c", false),
        ("SELECT * FROM t WITH (UPDLOCK)", true),
        ("UPDATE t SET a = 1", true),
        ("UPDATE t SET a = 1 WHERE b = 2;", true),
        ("DELETE FROM t", true),
        ("INSERT INTO t SELECT * FROM s", true),
        ("MERGE t USING s ON t.a = s.a WHEN MATCHED THEN DELETE;", true),
        ("WITH c AS (SELECT a FROM t) DELETE FROM c", true),
    ];
    for (sql, writes) in measured {
        assert_eq!(measures(sql), Ok(writes), "{sql}");
    }
    let not_measured = [
        "SELECT * INTO z FROM t",
        "INSERT INTO t EXEC dbo.p",
        "EXEC dbo.p",
        "CREATE TABLE z (a int)",
        "DROP TABLE t",
        "TRUNCATE TABLE t",
        "DECLARE @x int = 1; SELECT @x",
        "SELECT 1; SELECT 2",
        "SELECT 1 SELECT 2",
        "BEGIN TRAN",
        "SET NOCOUNT ON",
        "SELECT * FROM srv.db.dbo.t",
        "SELECT * FROM OPENQUERY(srv, 'SELECT 1')",
        "",
    ];
    for sql in not_measured {
        assert_eq!(measures(sql), Err(Refusal::Measured), "{sql}");
    }
}

/// The names a measured write is checked by: one or two parts, quoted as the catalogue looks
/// them up; three parts or more apart; temporary tables and variables left out.
#[test]
fn the_names_a_write_is_checked_by() {
    let (local, other) = names(
        "UPDATE o SET amount = @v FROM dbo.orders AS o JOIN [Sales].[Line Items] l ON l.id = o.id \
         JOIN #tmp ON 1 = 1 WHERE o.c IN (SELECT c FROM \"x\"\"y\") AND N'dbo.not_a_name' <> ''",
    );
    assert_eq!(
        local,
        [
            "[Sales].[Line Items]",
            "[amount]",
            "[c]",
            "[dbo].[orders]",
            "[l]",
            "[l].[id]",
            "[o]",
            "[o].[c]",
            "[o].[id]",
            "[x\"y]",
        ]
    );
    assert!(other.is_empty());
    let (_, other) = names("DELETE FROM other.dbo.t WHERE a IN (SELECT a FROM db..u)");
    assert_eq!(other, ["db..u", "other.dbo.t"]);
}

/// Measured times: a row mode node's elapsed time covers its children (the longest thread's), a
/// batch mode node's only its own; a node without counters takes its children's. An operator of
/// a parallel zone the plan runs once runs once per thread: counted once.
#[test]
fn measured_times_by_mode_and_threads() {
    let counters = |threads: &[(u32, f64, f64, f64, &str)]| {
        threads
            .iter()
            .map(|(t, rows, execs, ms, mode)| {
                format!(
                    r#"<RunTimeCountersPerThread Thread="{t}" ActualRows="{rows}" ActualExecutions="{execs}" ActualElapsedms="{ms}" ActualExecutionMode="{mode}"/>"#
                )
            })
            .collect::<String>()
    };
    let text = format!(
        r#"<ShowPlanXML><BatchSequence><Batch><Statements><StmtSimple><QueryPlan CompileTime="2">
        <QueryTimeStats ElapsedTime="40" CpuTime="70"/>
        <RelOp PhysicalOp="Sort" LogicalOp="Sort" EstimateRows="10" EstimatedTotalSubtreeCost="3">
          <RunTimeInformation>{}</RunTimeInformation><Sort>
          <RelOp PhysicalOp="Compute Scalar" LogicalOp="Compute Scalar" EstimateRows="10" EstimatedTotalSubtreeCost="2"><ComputeScalar>
            <RelOp PhysicalOp="Hash Match" LogicalOp="Aggregate" EstimateRows="10" EstimatedTotalSubtreeCost="2" EstimatedExecutionMode="Batch">
              <RunTimeInformation>{}</RunTimeInformation><Hash>
              <RelOp PhysicalOp="Index Scan" LogicalOp="Index Scan" EstimateRows="1000" Parallel="1" EstimatedTotalSubtreeCost="1">
                <RunTimeInformation>{}</RunTimeInformation><IndexScan/>
              </RelOp></Hash>
            </RelOp></ComputeScalar>
          </RelOp></Sort>
        </RelOp></QueryPlan></StmtSimple></Statements></Batch></BatchSequence></ShowPlanXML>"#,
        counters(&[(0, 10.0, 1.0, 30.0, "Row")]),
        counters(&[(1, 6.0, 1.0, 5.0, "Batch"), (2, 4.0, 1.0, 7.0, "Batch")]),
        counters(&[(0, 0.0, 0.0, 0.0, "Row"), (1, 600.0, 1.0, 12.0, "Row"), (2, 400.0, 1.0, 9.0, "Row")]),
    );
    let plan = parse(&text).unwrap();
    assert!(plan.analyzed && plan.timed && plan.measure() == Measure::Time);
    assert_eq!((plan.planning_ms, plan.execution_ms), (Some(2.0), Some(40.0)));
    let times: Vec<(Option<f64>, Option<f64>)> = plan.nodes.iter().map(|n| (n.total_ms, n.self_ms)).collect();
    // The scan: the longest thread. The hash (batch): its own 7 ms on top of the scan's 12. The
    // compute scalar: its child's. The sort (row): 30 ms in all, 11 of its own.
    assert_eq!(
        times,
        [(Some(30.0), Some(11.0)), (Some(19.0), Some(0.0)), (Some(19.0), Some(7.0)), (Some(12.0), Some(12.0))]
    );
    let scan = plan.nodes[3].actual.unwrap();
    assert_eq!((scan.rows, scan.loops), (1000.0, 1.0), "once, on two threads");
    assert_eq!(plan.misestimate(3), None);
    let hash = plan.nodes[2].actual.unwrap();
    assert_eq!((hash.rows, hash.loops), (5.0, 2.0), "not parallel: each thread's execution counts");
    assert!(plan.nodes[1].actual.is_none(), "measured nothing of its own");
    let props = |i: usize| plan.nodes[i].properties.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>();
    assert_eq!(props(3), ["Parallel: true", "Threads: 2"]);
    assert_eq!(props(2), ["Execution Mode: Batch", "Threads: 2"]);
    let footer: Vec<&str> = plan.footer.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(footer, ["CPU time: 70 ms"]);
    // One thread without a time: no times at all, weighed by cost.
    let untimed = text.replace(r#"ActualElapsedms="30.0""#, "").replace(r#"ActualElapsedms="30""#, "");
    let plan = parse(&untimed).unwrap();
    assert!(plan.analyzed && !plan.timed && plan.measure() == Measure::Cost);
}
