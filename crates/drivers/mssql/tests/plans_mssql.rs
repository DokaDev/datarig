//! SQL Server's plans through the driver, on a real server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs): the plan action's text comes back as the showplan the
//! reader's fixtures were recorded from, a plan never runs its statement, `ANALYZE` measures a
//! read or a write and rolls it back (to a savepoint inside the user's transaction), refuses
//! what a rollback may not undo with nothing sent, ends cleanly after a cancel, and the
//! planner's estimate of a table's read answers without running it.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Each test makes `dbo.zz_plan_…` objects of
//! its own (the tests run side by side) and drops them, and any a failed run left.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, ExplainFormat, PagingMode, Session,
    SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::plan::Plan;
use datarig_core::sql::plan::mssql::{COLUMN, Refusal, Undone};
use datarig_driver_mssql::MssqlDriver;
use std::fmt::Write as _;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const PLAN: ExplainFormat = ExplainFormat::MssqlShowplanXml;
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../core/src/sql/plan/fixtures/mssql");

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) {
        Some(url) => Some(url),
        None => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

fn profile(url: &str) -> ConnectionConfig {
    ConnectionConfig {
        name: "zz_plan".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    }
}

/// The next event, within 60 seconds.
async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("an event in time").expect("an event")
}

/// A query session of `url`, opened.
async fn open(url: &str) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(1000, SessionRole::Query, "zz-plan");
    let session = MssqlDriver.connect(&profile(url), SessionRole::Query, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// What a run came to: its last result (columns and rows; none for a statement without one), and
/// the `Info` events said of it.
struct Ran {
    columns: Vec<ColumnMeta>,
    rows: Vec<Vec<Cell>>,
    infos: usize,
}

/// Runs `sql` (one unit) as run `id`.
async fn run(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> Result<Ran, DbError> {
    s.send(DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    let mut infos = 0;
    loop {
        match next(rx).await {
            DbEvent::Info { id: i, .. } if i == id => infos += 1,
            DbEvent::Page { id: i, columns, rows, more: false, .. } if i == id => {
                return Ok(Ran { columns: columns.unwrap_or_default(), rows, infos });
            }
            DbEvent::Page { id: i, .. } if i == id => panic!("{sql}: every row in one page"),
            DbEvent::Done { id: i, .. } if i == id => return Ok(Ran { columns: Vec::new(), rows: Vec::new(), infos }),
            DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
            _ => {}
        }
    }
}

/// [`run`] that must go well.
async fn ok(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> Vec<Vec<Cell>> {
    run(s, rx, id, sql).await.unwrap_or_else(|e| panic!("{sql}: {e:?}")).rows
}

/// The one value of `sql`'s result, as text.
async fn one(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> String {
    let rows = ok(s, rx, id, sql).await;
    rows.first().and_then(|r| r.first().cloned()).flatten().unwrap_or_else(|| panic!("{sql}: {rows:?}"))
}

/// The plan of `statement` the plan action asks for (`analyze`: measured), read.
async fn plan(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    statement: &str,
    analyze: bool,
) -> (Plan, String) {
    let sql = PLAN.explain_sql(statement, analyze);
    let ran = run(s, rx, id, &sql).await.unwrap_or_else(|e| panic!("{statement}: {e:?}"));
    let names: Vec<&str> = ran.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, [COLUMN], "{statement}");
    PLAN.plan_of(&ran.columns, &ran.rows).unwrap_or_else(|| panic!("{statement}: {:?}", ran.rows))
}

/// The plan action's answer for `statement` (`analyze`: measured), which must be a refusal.
async fn refused(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statement: &str, analyze: bool) -> Refusal {
    match run(s, rx, id, &PLAN.explain_sql(statement, analyze)).await {
        Err(DbError::PlanRefused(r)) => r,
        other => panic!("{statement}: {:?}", other.map(|r| r.rows)),
    }
}

/// A checksum of table `t`'s rows and its count.
async fn sum(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, t: &str) -> String {
    let rows = ok(s, rx, id, &format!("SELECT CHECKSUM_AGG(CHECKSUM(*)), COUNT(*) FROM {t}")).await;
    format!("{:?}", rows)
}

/// Drops the objects `names` (`(type, name)`, as `DROP <type> IF EXISTS` takes them), in order.
async fn drop_all(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, names: &[(&str, &str)]) {
    for (n, (kind, name)) in names.iter().enumerate() {
        ok(s, rx, id + n as u64, &format!("DROP {kind} IF EXISTS {name}")).await;
    }
}

/// Runs `body`, then drops `objects` on a session of its own, whatever `body` came to (a failed
/// assertion too), and fails as `body` did.
async fn cleaned(url: &str, objects: &[(&str, &str)], body: impl std::future::Future<Output = ()>) {
    use futures::FutureExt;
    let came = std::panic::AssertUnwindSafe(body).catch_unwind().await;
    let (s, mut rx) = open(url).await;
    drop_all(&s, &mut rx, 9000, objects).await;
    if let Err(panic) = came {
        std::panic::resume_unwind(panic);
    }
}

/// The rows the first node of `plan` that measured them passed up, every execution together.
fn measured_rows(plan: &Plan) -> Option<f64> {
    plan.nodes.iter().find_map(|n| n.actual).map(|a| a.rows * a.loops)
}

/// Each node of `plan`: its depth, operation and target, one per line.
fn shape(plan: &Plan) -> String {
    let mut out = String::new();
    for (i, n) in plan.nodes.iter().enumerate() {
        let _ = writeln!(out, "{}{}", "  ".repeat(n.depth), plan.label(i));
    }
    out
}

/// The fixture queries: (name, statement).
fn queries() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(format!("{FIXTURES}/queries.txt")).unwrap();
    text.lines().filter_map(|l| l.split_once('|')).map(|(n, sql)| (n.to_string(), sql.to_string())).collect()
}

/// The tables of the fixtures.
const FIXTURE_TABLES: &[(&str, &str)] =
    &[("TABLE", "dbo.zz_plan_o"), ("TABLE", "dbo.zz_plan_c"), ("TABLE", "dbo.zz_plan_s")];

/// Each fixture query's plan, and measured plan, as the server gives it through the driver: the
/// same nodes (depth, operation, target) as the plan recorded from SQL Server 2022
/// (`fixtures/mssql/2022/<name>.xml`), or from the server's own release when it plans otherwise
/// (`fixtures/mssql/<release>/`). A plan of another shape is printed, to be recorded.
#[tokio::test]
async fn the_server_plans_the_fixtures_as_recorded() {
    let Some(url) = url("the_server_plans_the_fixtures_as_recorded") else { return };
    cleaned(&url, FIXTURE_TABLES, async {
        let (s, mut rx) = open(&url).await;
        drop_all(&s, &mut rx, 1, FIXTURE_TABLES).await;
        let setup = std::fs::read_to_string(format!("{FIXTURES}/setup.sql")).unwrap();
        for (n, batch) in setup.lines().filter(|l| !l.trim().is_empty()).enumerate() {
            ok(&s, &mut rx, 10 + n as u64, batch).await;
        }
        let version = one(&s, &mut rx, 30, "SELECT CAST(SERVERPROPERTY('ProductMajorVersion') AS nvarchar(8))").await;
        let release = match version.as_str() {
            "16" => "2022",
            "17" => "2025",
            other => panic!("SQL Server {other} has no fixtures"),
        };
        let mut differ = Vec::new();
        let mut id = 100;
        for (name, sql) in queries() {
            for analyze in [false, true] {
                id += 1;
                let (got, text) = plan(&s, &mut rx, id, &sql, analyze).await;
                assert_eq!(got.analyzed, analyze, "{name}");
                if analyze {
                    assert!(got.nodes.iter().any(|n| n.actual.is_some()), "{name}: measured");
                }
                let file = if analyze { format!("analyze_{name}") } else { name.clone() };
                let recorded = ["2022", release]
                    .iter()
                    .rev()
                    .find_map(|r| std::fs::read_to_string(format!("{FIXTURES}/{r}/{file}.xml")).ok())
                    .expect("a recorded plan");
                let want = PLAN.read(&recorded).unwrap();
                if shape(&got) != shape(&want) {
                    differ.push(format!("{file} (SQL Server {release}):\n{}\n{text}", shape(&got)));
                }
            }
        }
        // Nothing the measured writes changed is left.
        let counts = one(
            &s,
            &mut rx,
            900,
            "SELECT CONCAT((SELECT COUNT(*) FROM dbo.zz_plan_o), N' ', (SELECT COUNT(*) FROM dbo.zz_plan_c))",
        )
        .await;
        assert_eq!(one(&s, &mut rx, 901, "SELECT CAST(@@TRANCOUNT AS int)").await, "0");
        assert!(differ.is_empty(), "plans of another shape:\n{}", differ.join("\n\n"));
        assert_eq!(counts, "2000 200");
    })
    .await;
}

/// A plan never runs its statement: writes, a batch of several statements and a procedure are
/// planned and leave the table as it was; a batch with a statement that would act while the
/// server plans is refused with nothing sent; the session runs statements again after each.
#[tokio::test]
async fn a_plan_never_runs_its_statement() {
    let Some(url) = url("a_plan_never_runs_its_statement") else { return };
    let objects = [("PROCEDURE", "dbo.zz_plan_nr_p"), ("TABLE", "dbo.zz_plan_nr")];
    cleaned(&url, &objects, async {
        let (s, mut rx) = open(&url).await;
        drop_all(&s, &mut rx, 1, &objects).await;
        ok(&s, &mut rx, 10, "CREATE TABLE dbo.zz_plan_nr (id int IDENTITY PRIMARY KEY, v int)").await;
        ok(&s, &mut rx, 11, "INSERT INTO dbo.zz_plan_nr (v) VALUES (1), (2), (3)").await;
        ok(&s, &mut rx, 12, "CREATE PROCEDURE dbo.zz_plan_nr_p AS DELETE FROM dbo.zz_plan_nr").await;
        let before = sum(&s, &mut rx, 13, "dbo.zz_plan_nr").await;
        let ident = "SELECT CAST(IDENT_CURRENT('dbo.zz_plan_nr') AS int)";
        let ident_before = one(&s, &mut rx, 14, ident).await;
        let writes = [
            "INSERT INTO dbo.zz_plan_nr (v) VALUES (4)",
            "UPDATE dbo.zz_plan_nr SET v = v + 1",
            "DELETE FROM dbo.zz_plan_nr",
            "MERGE dbo.zz_plan_nr AS t USING (SELECT 1 AS id) AS s ON t.id = s.id WHEN MATCHED THEN DELETE;",
            "DECLARE @x int = 2; DELETE FROM dbo.zz_plan_nr WHERE v = @x; SELECT COUNT(*) FROM dbo.zz_plan_nr",
            "EXEC dbo.zz_plan_nr_p",
        ];
        for (n, w) in writes.iter().enumerate() {
            let (p, _) = plan(&s, &mut rx, 100 + n as u64, w, false).await;
            assert!(!p.analyzed && !p.nodes.is_empty(), "{w}");
            assert_eq!(sum(&s, &mut rx, 200 + n as u64, "dbo.zz_plan_nr").await, before, "{w}");
        }
        let refusals = [
            "SET SHOWPLAN_ALL ON",
            "SET LOCK_TIMEOUT 1",
            "SELECT 1 SET NOCOUNT ON",
            "TRUNCATE TABLE dbo.zz_plan_nr",
            "DROP TABLE dbo.zz_plan_nr",
            "USE master",
        ];
        for (n, r) in refusals.iter().enumerate() {
            assert_eq!(refused(&s, &mut rx, 300 + n as u64, r, false).await, Refusal::Planned, "{r}");
        }
        // The session plans nothing more: a statement runs, and its options are its own.
        assert_eq!(one(&s, &mut rx, 400, "SELECT CAST(COUNT(*) AS int) FROM dbo.zz_plan_nr").await, "3");
        assert_eq!(one(&s, &mut rx, 401, "SELECT CAST(@@LOCK_TIMEOUT AS int)").await, "-1");
        assert_eq!(sum(&s, &mut rx, 402, "dbo.zz_plan_nr").await, before);
        assert_eq!(one(&s, &mut rx, 403, ident).await, ident_before, "no identity value taken");
    })
    .await;
}

/// `ANALYZE` runs and measures a read and a write, and rolls the write back: outside a
/// transaction in one of its own, inside the user's to a savepoint (the user's own change and
/// transaction stay). The session measures nothing more after it.
#[tokio::test]
async fn analyze_measures_and_rolls_back() {
    let Some(url) = url("analyze_measures_and_rolls_back") else { return };
    let objects = [("TABLE", "dbo.zz_plan_an")];
    cleaned(&url, &objects, async {
        let (s, mut rx) = open(&url).await;
        drop_all(&s, &mut rx, 1, &objects).await;
        ok(&s, &mut rx, 10, "CREATE TABLE dbo.zz_plan_an (id int IDENTITY PRIMARY KEY, v int)").await;
        ok(&s, &mut rx, 11, "INSERT INTO dbo.zz_plan_an (v) SELECT TOP (50) 1 FROM sys.all_objects").await;
        let before = sum(&s, &mut rx, 12, "dbo.zz_plan_an").await;

        let (read, _) = plan(&s, &mut rx, 20, "SELECT v, COUNT(*) FROM dbo.zz_plan_an GROUP BY v", true).await;
        assert!(read.analyzed && read.execution_ms.is_some());
        assert_eq!(measured_rows(&read), Some(1.0), "one value of v");

        for (n, w) in
            ["UPDATE dbo.zz_plan_an SET v = v + 1", "DELETE FROM dbo.zz_plan_an WHERE v = 1"].iter().enumerate()
        {
            let (p, _) = plan(&s, &mut rx, 30 + n as u64, w, true).await;
            assert_eq!(measured_rows(&p), Some(50.0), "{w}");
            assert_eq!(sum(&s, &mut rx, 40 + n as u64, "dbo.zz_plan_an").await, before, "{w}: rolled back");
            assert_eq!(one(&s, &mut rx, 50 + n as u64, "SELECT CAST(@@TRANCOUNT AS int)").await, "0");
        }

        // Inside the user's transaction: back to a savepoint, the user's own row kept.
        ok(&s, &mut rx, 60, "BEGIN TRANSACTION").await;
        ok(&s, &mut rx, 61, "INSERT INTO dbo.zz_plan_an (v) VALUES (7)").await;
        let mine = sum(&s, &mut rx, 62, "dbo.zz_plan_an").await;
        plan(&s, &mut rx, 63, "DELETE FROM dbo.zz_plan_an", true).await;
        assert_eq!(sum(&s, &mut rx, 64, "dbo.zz_plan_an").await, mine, "back to the savepoint");
        assert_eq!(one(&s, &mut rx, 65, "SELECT CAST(@@TRANCOUNT AS int)").await, "1", "the user's transaction stays");
        ok(&s, &mut rx, 66, "ROLLBACK TRANSACTION").await;
        assert_eq!(sum(&s, &mut rx, 67, "dbo.zz_plan_an").await, before);

        // A measured statement that fails: rolled back, the session measures nothing more.
        let failed = run(&s, &mut rx, 70, &PLAN.explain_sql("UPDATE dbo.zz_plan_an SET v = 1 / (v - v)", true)).await;
        assert!(matches!(failed, Err(DbError::Server(_))), "{:?}", failed.map(|r| r.rows));
        assert_eq!(one(&s, &mut rx, 71, "SELECT CAST(@@TRANCOUNT AS int)").await, "0");
        let plain = run(&s, &mut rx, 72, "SELECT 1").await.unwrap();
        assert_eq!((plain.rows.len(), plain.infos), (1, 0), "no measured plan follows a plain statement");
        assert_eq!(sum(&s, &mut rx, 73, "dbo.zz_plan_an").await, before);
    })
    .await;
}

/// `ANALYZE` refuses, with nothing sent, a statement it does not measure (DDL, a procedure, a
/// batch of several) and a write whose changes a rollback may not undo: a table with a trigger
/// that is on, one a cascading foreign key reaches, a view, a synonym, another database's table,
/// and any write of an account that cannot see the whole catalogue.
#[tokio::test]
async fn analyze_refuses_what_a_rollback_may_not_undo() {
    let Some(url) = url("analyze_refuses_what_a_rollback_may_not_undo") else { return };
    let objects = [
        ("SYNONYM", "dbo.zz_plan_rf_syn"),
        ("VIEW", "dbo.zz_plan_rf_v"),
        ("TABLE", "dbo.zz_plan_rf_child"),
        ("TABLE", "dbo.zz_plan_rf_log"),
        ("TABLE", "dbo.zz_plan_rf_t"),
        ("TABLE", "dbo.zz_plan_rf_made"),
        ("USER", "zz_plan_rf_u"),
    ];
    cleaned(&url, &objects, async {
        let (s, mut rx) = open(&url).await;
        drop_all(&s, &mut rx, 1, &objects).await;
        ok(&s, &mut rx, 10, "CREATE TABLE dbo.zz_plan_rf_t (id int PRIMARY KEY, v int)").await;
        ok(&s, &mut rx, 11, "CREATE TABLE dbo.zz_plan_rf_log (n int)").await;
        ok(&s, &mut rx, 12, "INSERT INTO dbo.zz_plan_rf_t VALUES (1, 1), (2, 2)").await;
        ok(
            &s,
            &mut rx,
            13,
            "CREATE TABLE dbo.zz_plan_rf_child (id int PRIMARY KEY, t_id int REFERENCES dbo.zz_plan_rf_t (id) ON DELETE CASCADE)",
        )
        .await;
        ok(&s, &mut rx, 14, "CREATE VIEW dbo.zz_plan_rf_v AS SELECT id, v FROM dbo.zz_plan_rf_t").await;
        ok(&s, &mut rx, 15, "CREATE SYNONYM dbo.zz_plan_rf_syn FOR dbo.zz_plan_rf_t").await;
        let before = sum(&s, &mut rx, 16, "dbo.zz_plan_rf_t").await;

        for (n, sql) in
            ["CREATE TABLE dbo.zz_plan_rf_made (a int)", "SELECT * INTO dbo.zz_plan_rf_made FROM dbo.zz_plan_rf_t", "EXEC sp_who", "SELECT 1; SELECT 2", "TRUNCATE TABLE dbo.zz_plan_rf_t"]
                .iter()
                .enumerate()
        {
            assert_eq!(refused(&s, &mut rx, 20 + n as u64, sql, true).await, Refusal::Measured, "{sql}");
        }
        assert_eq!(one(&s, &mut rx, 30, "SELECT CAST(COUNT(*) AS int) FROM sys.tables WHERE name = N'zz_plan_rf_made'").await, "0");

        // The cascade reaches a table with a trigger once it has one.
        let delete = "DELETE FROM dbo.zz_plan_rf_t WHERE id = 1";
        plan(&s, &mut rx, 40, delete, true).await;
        ok(&s, &mut rx, 41, "CREATE TRIGGER dbo.zz_plan_rf_tr ON dbo.zz_plan_rf_child AFTER DELETE AS INSERT INTO dbo.zz_plan_rf_log VALUES (1)").await;
        let t = |n: &str| (n.to_string(), Undone::Trigger);
        assert_eq!(refused(&s, &mut rx, 42, delete, true).await, Refusal::NotUndone(vec![t("[dbo].[zz_plan_rf_child]")]));
        // A trigger that is off does not.
        ok(&s, &mut rx, 43, "DISABLE TRIGGER dbo.zz_plan_rf_tr ON dbo.zz_plan_rf_child").await;
        plan(&s, &mut rx, 44, delete, true).await;
        ok(&s, &mut rx, 45, "ENABLE TRIGGER dbo.zz_plan_rf_tr ON dbo.zz_plan_rf_child").await;
        ok(&s, &mut rx, 46, "CREATE TRIGGER dbo.zz_plan_rf_tt ON dbo.zz_plan_rf_t AFTER UPDATE AS INSERT INTO dbo.zz_plan_rf_log VALUES (2)").await;
        assert_eq!(
            refused(&s, &mut rx, 47, "UPDATE dbo.zz_plan_rf_t SET v = 0", true).await,
            Refusal::NotUndone(vec![t("[dbo].[zz_plan_rf_child]"), t("[dbo].[zz_plan_rf_t]")])
        );
        assert_eq!(
            refused(&s, &mut rx, 48, "UPDATE dbo.zz_plan_rf_v SET v = 0", true).await,
            Refusal::NotUndone(vec![("[dbo].[zz_plan_rf_v]".to_string(), Undone::View)])
        );
        assert_eq!(
            refused(&s, &mut rx, 49, "DELETE FROM zz_plan_rf_syn", true).await,
            Refusal::NotUndone(vec![("[dbo].[zz_plan_rf_syn]".to_string(), Undone::Synonym)])
        );
        assert_eq!(
            refused(&s, &mut rx, 50, "DELETE FROM other_db.dbo.zz_plan_rf_t", true).await,
            Refusal::NotUndone(vec![("other_db.dbo.zz_plan_rf_t".to_string(), Undone::OtherDatabase)])
        );
        // An account that cannot see the whole catalogue measures no write.
        ok(&s, &mut rx, 52, "CREATE USER zz_plan_rf_u WITHOUT LOGIN").await;
        ok(&s, &mut rx, 53, "GRANT SELECT, UPDATE ON dbo.zz_plan_rf_log TO zz_plan_rf_u").await;
        ok(&s, &mut rx, 54, "EXECUTE AS USER = N'zz_plan_rf_u'").await;
        let hidden = refused(&s, &mut rx, 55, "UPDATE dbo.zz_plan_rf_log SET n = 0", true).await;
        ok(&s, &mut rx, 56, "REVERT").await;
        let db = one(&s, &mut rx, 57, "SELECT QUOTENAME(DB_NAME())").await;
        assert_eq!(hidden, Refusal::NotUndone(vec![(db, Undone::Hidden)]));
        // Reads are measured whatever they name.
        plan(&s, &mut rx, 51, "SELECT * FROM dbo.zz_plan_rf_v", true).await;
        assert_eq!(sum(&s, &mut rx, 60, "dbo.zz_plan_rf_t").await, before, "nothing sent");
        assert_eq!(one(&s, &mut rx, 61, "SELECT CAST(COUNT(*) AS int) FROM dbo.zz_plan_rf_log").await, "0");
    })
    .await;
}

/// A cancel stops a measured statement where it is (waiting for rows another session holds
/// locked): the option off and the rollback still run, and the session runs plain statements
/// again.
#[tokio::test]
async fn a_cancelled_measure_ends_cleanly() {
    let Some(url) = url("a_cancelled_measure_ends_cleanly") else { return };
    let objects = [("TABLE", "dbo.zz_plan_cm")];
    cleaned(&url, &objects, async {
        let (s, mut rx) = open(&url).await;
        let (other, mut orx) = open(&url).await;
        drop_all(&s, &mut rx, 1, &objects).await;
        ok(&s, &mut rx, 10, "CREATE TABLE dbo.zz_plan_cm (id int PRIMARY KEY, v int)").await;
        ok(&s, &mut rx, 11, "INSERT INTO dbo.zz_plan_cm VALUES (1, 1), (2, 2)").await;
        // The other session holds the rows locked until it rolls back.
        ok(&other, &mut orx, 1, "BEGIN TRANSACTION").await;
        ok(&other, &mut orx, 2, "UPDATE dbo.zz_plan_cm SET v = v + 1").await;
        s.send(DbCommand::Execute {
            id: 20,
            statements: vec![PLAN.explain_sql("SELECT SUM(v) FROM dbo.zz_plan_cm", true)],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        tokio::time::sleep(Duration::from_millis(700)).await;
        s.cancel();
        loop {
            match next(&mut rx).await {
                DbEvent::Failed { id: 20, error, cancelled } => {
                    assert!(cancelled && error == DbError::Cancelled, "{error:?}");
                    break;
                }
                DbEvent::Page { id: 20, .. } | DbEvent::Done { id: 20, .. } => {
                    panic!("the statement ended before the cancel")
                }
                DbEvent::Lost { error } => panic!("the session is lost: {error:?}"),
                _ => {}
            }
        }
        assert_eq!(one(&s, &mut rx, 21, "SELECT CAST(@@TRANCOUNT AS int)").await, "0");
        let plain = run(&s, &mut rx, 22, "SELECT 1").await.unwrap();
        assert_eq!((plain.rows.len(), plain.infos), (1, 0), "no measured plan follows a plain statement");
        ok(&other, &mut orx, 3, "ROLLBACK TRANSACTION").await;
    })
    .await;
}

/// The planner's estimate of a table's read (`DbCommand::Estimate`): its plan's rows, the read
/// never run, the session's lock wait set again after it; refused inside a transaction, which
/// stays open.
#[tokio::test]
async fn the_estimate_of_a_filtered_read() {
    let Some(url) = url("the_estimate_of_a_filtered_read") else { return };
    let objects = [("TABLE", "dbo.zz_plan_est")];
    cleaned(&url, &objects, async {
        let (s, mut rx) = open(&url).await;
        drop_all(&s, &mut rx, 1, &objects).await;
        ok(&s, &mut rx, 10, "CREATE TABLE dbo.zz_plan_est (id int PRIMARY KEY, v int)").await;
        ok(&s, &mut rx, 11, "INSERT INTO dbo.zz_plan_est SELECT TOP (1000) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), 0 FROM sys.all_objects").await;
        let estimate = |id: u64, sql: &str| DbCommand::Estimate { id, sql: sql.to_string() };
        let answer = |ev: DbEvent, id: u64| match ev {
            DbEvent::Estimated { id: i, result } if i == id => Some(result),
            _ => None,
        };
        let read = "SELECT * FROM [dbo].[zz_plan_est] WHERE [id] <= 100 ORDER BY [id]";
        s.send(estimate(20, read));
        let got = loop {
            if let Some(r) = answer(next(&mut rx).await, 20) {
                break r;
            }
        };
        let rows = got.expect("an estimate");
        assert!((90..=110).contains(&rows), "{rows}");
        s.send(estimate(21, "SELECT * FROM [dbo].[zz_plan_est] ORDER BY [id] OFFSET 0 ROWS FETCH NEXT 30 ROWS ONLY"));
        let capped = loop {
            if let Some(r) = answer(next(&mut rx).await, 21) {
                break r;
            }
        };
        assert_eq!(capped, Ok(30));
        assert_eq!(one(&s, &mut rx, 22, "SELECT CAST(@@LOCK_TIMEOUT AS int)").await, "-1");
        assert_eq!(one(&s, &mut rx, 23, "SELECT CAST(COUNT(*) AS int) FROM dbo.zz_plan_est").await, "1000");
        ok(&s, &mut rx, 30, "BEGIN TRANSACTION").await;
        s.send(estimate(31, read));
        let in_tx = loop {
            if let Some(r) = answer(next(&mut rx).await, 31) {
                break r;
            }
        };
        assert_eq!(in_tx, Err(DbError::NotSupported));
        assert_eq!(one(&s, &mut rx, 32, "SELECT CAST(@@TRANCOUNT AS int)").await, "1");
        ok(&s, &mut rx, 33, "ROLLBACK TRANSACTION").await;
    })
    .await;
}

/// A cancel while the server plans (its compile waiting behind another session's schema lock)
/// stops the plan, and the estimate, without asking anything of a session still planning: the
/// option is off first, and the session runs plain statements again.
#[tokio::test]
async fn a_cancelled_plan_ends_cleanly() {
    let Some(url) = url("a_cancelled_plan_ends_cleanly") else { return };
    let objects = [("TABLE", "dbo.zz_plan_cx")];
    cleaned(&url, &objects, async {
        let (s, mut rx) = open(&url).await;
        let (other, mut orx) = open(&url).await;
        drop_all(&s, &mut rx, 1, &objects).await;
        ok(&s, &mut rx, 10, "CREATE TABLE dbo.zz_plan_cx (id int PRIMARY KEY, v int)").await;
        // The other session holds the table's schema lock until it rolls back.
        ok(&other, &mut orx, 1, "BEGIN TRANSACTION").await;
        ok(&other, &mut orx, 2, "ALTER TABLE dbo.zz_plan_cx ADD w int").await;
        let read = "SELECT * FROM [dbo].[zz_plan_cx] WHERE [id] > 1 ORDER BY [id]";
        let cancelled = |ev: &DbEvent, id: u64| match ev {
            DbEvent::Failed { id: i, error, cancelled } if *i == id => Some(*cancelled && *error == DbError::Cancelled),
            DbEvent::Estimated { id: i, result } if *i == id => Some(*result == Err(DbError::Cancelled)),
            DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } if *i == id => Some(false),
            _ => None,
        };
        let commands = [
            DbCommand::Execute {
                id: 20,
                statements: vec![PLAN.explain_sql(read, false)],
                paging: PagingMode::Hold,
                tx: TxRule::Auto,
                max_rows: None,
            },
            DbCommand::Estimate { id: 21, sql: read.to_string() },
        ];
        for cmd in commands {
            let id = match &cmd {
                DbCommand::Execute { id, .. } | DbCommand::Estimate { id, .. } => *id,
                _ => unreachable!(),
            };
            s.send(cmd);
            tokio::time::sleep(Duration::from_millis(700)).await;
            s.cancel();
            let came = loop {
                let ev = next(&mut rx).await;
                if let DbEvent::Lost { error } = &ev {
                    panic!("run {id}: the session is lost: {error:?}");
                }
                if let Some(c) = cancelled(&ev, id) {
                    break c;
                }
            };
            assert!(came, "run {id} was cancelled");
            let plain = run(&s, &mut rx, id + 100, "SELECT CAST(@@TRANCOUNT AS int)").await.unwrap();
            assert_eq!(plain.rows, [[Some("0".to_string())]], "run {id}: the session runs statements again");
            assert_eq!(plain.columns[0].name, "", "run {id}: a value, not a plan");
        }
        ok(&other, &mut orx, 3, "ROLLBACK TRANSACTION").await;
    })
    .await;
}
