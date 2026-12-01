//! The core's judging of SQL Server text against a real server: every statement the classifier
//! takes for a plain read (no danger, no rows changed, no unchecked call) runs inside a
//! transaction that writes no log record to the session's database
//! (`sys.dm_tran_database_transactions`), and is rolled back. A write run the same way does
//! write one: the check sees what it looks for.
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` (the admin reads the server's
//! views of transactions) as for `integration_mssql.rs`; unset, the test prints `SKIPPED` (with
//! `DATARIG_REQUIRE_MSSQL=1` it fails instead). The write is a `zz_` table made and rolled back.

use datarig_core::driver::{ConnectOptions, DbCommand, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::{Dialect, Language};
use datarig_core::sql::risk::{Class, Classifier};
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Reads of the core's corpus (`sql/risk/mssql/tests.rs`), on the catalogue's views so that they
/// run on any database.
const READS: &[&str] = &[
    "SELECT 1",
    "SELECT TOP (10) name FROM sys.objects WITH (NOLOCK) ORDER BY name",
    "SELECT name FROM sys.objects ORDER BY name OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
    "SELECT name FROM sys.objects WITH (READUNCOMMITTED, NOWAIT) WHERE type IN (SELECT type FROM sys.objects WITH (READPAST))",
    "WITH c (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5) SELECT n FROM c",
    "SELECT CAST(object_id AS decimal(20, 2)), CONVERT(nvarchar(30), create_date, 120), LEFT(name, 2), ISNULL(parent_object_id, 0) FROM sys.objects",
    "SELECT ROW_NUMBER() OVER (PARTITION BY type ORDER BY name), STRING_AGG(name, ',') WITHIN GROUP (ORDER BY name) FROM sys.objects GROUP BY type, name",
    "SELECT * FROM sys.schemas s CROSS APPLY (SELECT TOP 1 name FROM sys.objects o WHERE o.schema_id = s.schema_id) AS x(n)",
    "SELECT * FROM OPENJSON(N'{\"a\":1}') WITH (a int '$.a')",
    "SELECT name FROM sys.schemas FOR XML PATH('r'), ROOT('x')",
    "SELECT name FROM sys.schemas FOR JSON PATH",
    "SELECT CASE WHEN schema_id = 1 THEN 'x' ELSE 'y' END AS c FROM sys.schemas",
    "SELECT type FROM sys.objects GROUP BY GROUPING SETS ((type), ())",
    "DECLARE @x int = 1 SELECT @x = COUNT(*) FROM sys.objects SELECT @x",
    "DECLARE @t TABLE (a int PRIMARY KEY, b varchar(10) DEFAULT ('x') CHECK (b <> '')) SELECT * FROM @t",
    "PRINT 'x'",
    "DECLARE c CURSOR FOR SELECT name FROM sys.schemas DECLARE @a sysname OPEN c FETCH NEXT FROM c INTO @a CLOSE c DEALLOCATE c",
    "SELECT 1 SELECT 2",
];

/// The log records the open transaction of session `spid` wrote to database `db`, read from the
/// admin's side (the server's views of transactions need `VIEW SERVER STATE`).
fn log_records(spid: &str, db: &str) -> String {
    format!(
        "SELECT COALESCE(SUM(t.database_transaction_log_record_count), 0) \
         FROM sys.dm_tran_database_transactions t JOIN sys.dm_tran_session_transactions s \
         ON s.transaction_id = t.transaction_id WHERE s.session_id = {spid} AND t.database_id = DB_ID(N'{db}')"
    )
}

/// The first value of `sql`'s first row.
async fn value(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> String {
    let DbEvent::Page { rows, .. } = run(session, rx, id, sql).await else { panic!("{sql:?} answers a row") };
    rows[0][0].clone().unwrap_or_default()
}

async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("an event in time").expect("an event")
}

/// Runs `sql` as run `id`: its answer.
async fn run(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> DbEvent {
    let statements = vec![sql.to_string()];
    session.send(DbCommand::Execute { id, statements, paging: PagingMode::Hold, tx: TxRule::Auto, max_rows: None });
    loop {
        if let e @ (DbEvent::Page { .. } | DbEvent::Done { .. } | DbEvent::Failed { .. }) = next(rx).await {
            return e;
        }
    }
}

/// A session of `url`, open.
async fn open(url: String, tag: &str) -> (Session, UnboundedReceiver<DbEvent>) {
    let cfg = ConnectionConfig {
        name: "zz_mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(1000, SessionRole::Query, tag);
    let session = MssqlDriver.connect(&cfg, SessionRole::Query, opts, events);
    while !matches!(next(&mut rx).await, DbEvent::Connected) {}
    (session, rx)
}

/// The session the statements run on, and the admin's that looks at its transaction.
struct Sides {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    admin: Session,
    arx: UnboundedReceiver<DbEvent>,
    /// What the admin asks of the session's transaction.
    probe: String,
}

/// Runs `sql` inside a transaction: how many log records it wrote, once rolled back. A read is
/// run once before, outside the transaction: what the server does the first time it reads a
/// table (statistics made or brought up to date, which it logs) is not the statement's doing.
async fn logged(s: &mut Sides, id: u64, sql: &str, warm: bool) -> String {
    if warm {
        let ran = run(&s.session, &mut s.rx, id + 4, sql).await;
        assert!(!matches!(ran, DbEvent::Failed { .. }), "{sql:?} runs: {ran:?}");
    }
    assert!(matches!(run(&s.session, &mut s.rx, id, "BEGIN TRAN").await, DbEvent::Done { .. }));
    let ran = run(&s.session, &mut s.rx, id + 1, sql).await;
    assert!(!matches!(ran, DbEvent::Failed { .. }), "{sql:?} runs: {ran:?}");
    let records = value(&s.admin, &mut s.arx, id, &s.probe).await;
    assert!(matches!(run(&s.session, &mut s.rx, id + 3, "ROLLBACK").await, DbEvent::Done { .. }));
    records
}

#[tokio::test]
async fn what_the_classifier_takes_for_a_read_writes_no_log() {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let (Some(url), Some(admin_url)) = (var("DATARIG_TEST_MSSQL_URL"), var("DATARIG_TEST_MSSQL_ADMIN_URL")) else {
        if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
            panic!("DATARIG_TEST_MSSQL_URL and DATARIG_TEST_MSSQL_ADMIN_URL must be set when DATARIG_REQUIRE_MSSQL=1");
        }
        let _ = writeln!(std::io::stderr(), "SKIPPED what_the_classifier_takes_for_a_read_writes_no_log");
        return;
    };
    let (session, mut rx) = open(url, "zz-classify").await;
    let (admin, arx) = open(admin_url, "zz-classify-side").await;
    let spid = value(&session, &mut rx, 1, "SELECT @@SPID").await;
    let db = value(&session, &mut rx, 2, "SELECT DB_NAME()").await;
    let mut s = Sides { session, rx, admin, arx, probe: log_records(&spid, &db) };
    let language = Language::Sql(Dialect::Mssql);
    // The check sees a write.
    let write = "CREATE TABLE zz_classify_write (a int)";
    assert_eq!(Classifier::classify_once(language, write).class, Class::Ddl);
    assert_ne!(logged(&mut s, 3, write, false).await, "0", "a write writes log records");
    for (i, sql) in READS.iter().enumerate() {
        let r = Classifier::classify_once(language, sql);
        assert!(
            r.class == Class::Read && r.danger.is_none() && !r.writes && r.unchecked_call.is_none(),
            "{sql:?} is a plain read: {r:?}"
        );
        let id = 10 + 10 * i as u64;
        assert_eq!(logged(&mut s, id, sql, true).await, "0", "{sql:?} wrote log records");
    }
    s.session.close();
    s.admin.close();
}
