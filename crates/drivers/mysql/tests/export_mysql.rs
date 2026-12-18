//! `DbCommand::Export` against a real MySQL (`DATARIG_TEST_MYSQL_URL` and
//! `DATARIG_TEST_MYSQL_ADMIN_URL`, as `integration_mysql`): every row streams into a bounded
//! channel the reader drains, never cut by the session's paging limit; a keyset's chunks read
//! every row once in key order; a cancel (`KILL QUERY`) and a reader that stops end the statement
//! and its metadata lock; inside the user's transaction it reads there; at `SERIALIZABLE` it
//! locks no rows (inside the user's transaction at that level it is refused). Tables are
//! `shop.zz_it_export_*` of this process, dropped when each test ends.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, ExportBatch, ExportGuard, ExportRead,
    PagingMode, Session, SessionRole, TxOutcome, TxRule, TxStep,
};
use datarig_core::export::keyset::{Keyset, table_key};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_mysql::MyDriver;
use mysql_async::prelude::Queryable;
use std::io::Write;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{Receiver, UnboundedReceiver, unbounded_channel};

const PAGE: usize = 500;

fn env_url(var: &str, test: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1") {
                panic!("{var} must be set when DATARIG_REQUIRE_MYSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set {var}");
            None
        }
    }
}

fn urls(test: &str) -> Option<(String, String)> {
    Some((env_url("DATARIG_TEST_MYSQL_URL", test)?, env_url("DATARIG_TEST_MYSQL_ADMIN_URL", test)?))
}

fn profile(url: &str) -> ConnectionConfig {
    let sslmode = std::env::var("DATARIG_TEST_MYSQL_SSLMODE").unwrap_or_else(|_| "DISABLED".into());
    ConnectionConfig {
        name: "it".into(),
        driver: "mysql".into(),
        dsn: Some(url.to_string()),
        sslmode,
        ..Default::default()
    }
}

async fn side(url: &str) -> mysql_async::Conn {
    let opts = mysql_async::Opts::from_url(url).expect("a mysql:// URL");
    let opts = mysql_async::OptsBuilder::from_opts(opts).prefer_socket(false);
    mysql_async::Conn::new(opts).await.expect("the side connection opens")
}
/// Runs the drop `sql` on a connection of its own to `url` (the server that made the object), on
/// a thread of its own (the test's runtime may be shutting down), and writes a warning on stderr
/// when it fails, also when the connection does not open.
fn drop_or_warn(url: &str, sql: &str) {
    let (url, owned) = (url.to_string(), sql.to_string());
    let done = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        rt.block_on(async move {
            let mut c = side(&url).await;
            c.query_drop(owned).await.map_err(|e| e.to_string())?;
            c.disconnect().await.map_err(|e| e.to_string())
        })
    })
    .join();
    if !matches!(done, Ok(Ok(()))) {
        let _ = writeln!(std::io::stderr(), "warning: {sql}: {done:?}");
    }
}

/// Whether the server is MariaDB, from its own version line (asked once per process).
async fn mariadb(url: &str) -> bool {
    static MARIADB: OnceLock<bool> = OnceLock::new();
    if let Some(m) = MARIADB.get() {
        return *m;
    }
    let mut c = side(url).await;
    let line: String = c.query_first("SELECT VERSION()").await.unwrap().expect("a version");
    let _ = c.disconnect().await;
    *MARIADB.get_or_init(|| line.contains("MariaDB"))
}

/// The collation the seed gives `shop` (dev/init-mysql/01_schema.sql): `utf8mb4_0900_ai_ci`, or
/// on a MariaDB without it (10.11) the one CI's start-mariadb.sh loads the seed with.
async fn seed_collation(url: &str) -> String {
    let mut c = side(url).await;
    let name: String = c
        .query_first("SELECT DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = 'shop'")
        .await
        .unwrap()
        .expect("shop's collation");
    let _ = c.disconnect().await;
    name
}

/// `sql` with the transaction settings named as the server names them: on a MariaDB older than
/// 11.1, which has only the older names, `tx_isolation` for `transaction_isolation` (asked once
/// per process).
async fn tx_names(url: &str, sql: &str) -> String {
    use datarig_core::engine::Version;
    static OLDER: OnceLock<bool> = OnceLock::new();
    let older = match OLDER.get() {
        Some(o) => *o,
        None => {
            let mut c = side(url).await;
            let line: String = c.query_first("SELECT VERSION()").await.unwrap().expect("a version");
            let _ = c.disconnect().await;
            let v = Version::parse(&line).expect("the version line starts with its number");
            *OLDER.get_or_init(|| line.contains("MariaDB") && v < Version::new(11, 1, 0))
        }
    };
    if older { sql.replace("transaction_isolation", "tx_isolation") } else { sql.to_string() }
}

/// What MariaDB does otherwise, said on stderr with why.
fn on_mariadb(test: &str, reason: &str) {
    let _ = writeln!(std::io::stderr(), "MARIADB {test}: {reason}");
}

/// `shop.zz_it_export_<name>_<pid>`, made on a side connection, dropped with the guard.
struct Table {
    url: String,
    name: String,
}

impl Table {
    async fn make(url: &str, name: &str, ddl: &[&str]) -> Table {
        let name = format!("zz_it_export_{name}_{}", std::process::id());
        let mut c = side(url).await;
        c.query_drop(format!("DROP TABLE IF EXISTS shop.{name}")).await.unwrap();
        let t = Table { url: url.to_string(), name };
        for sql in ddl {
            c.query_drop(sql.replace("{t}", &t.q())).await.unwrap();
        }
        c.disconnect().await.unwrap();
        t
    }

    fn q(&self) -> String {
        format!("shop.{}", self.name)
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        drop_or_warn(&self.url, &format!("DROP TABLE IF EXISTS shop.{}", self.name));
    }
}

/// A table of `n` rows (`id` 1..=n, `v` text).
async fn numbers(url: &str, name: &str, n: u32) -> Table {
    let fill = format!(
        "INSERT INTO {{t}} (id, v) WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
         SELECT g.n, CONCAT('row ', g.n) FROM (SELECT a.i + b.i * 100 + c.i * 10000 + 1 AS n FROM d a, d b, d c) g \
         WHERE g.n <= {n}"
    );
    Table::make(url, name, &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40))", &fill]).await
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    id: u64,
}

impl Conn {
    async fn open(url: &str, role: SessionRole, test: &str) -> Conn {
        let (tx, rx) = unbounded_channel();
        let tag = format!("it{}-export-{test}", std::process::id());
        let session = MyDriver.connect(&profile(url), role, ConnectOptions::new(PAGE, role, &tag), tx);
        let mut c = Conn { session, rx, id: 0 };
        c.wait(|e| matches!(e, DbEvent::Connected), 15).await;
        c
    }

    async fn wait(&mut self, pred: impl Fn(&DbEvent) -> bool, secs: u64) -> DbEvent {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.rx.recv()).await {
                Ok(Some(DbEvent::ConnectFailed { error, .. })) => panic!("connect failed: {error:?}"),
                Ok(Some(ev)) if pred(&ev) => return ev,
                Ok(Some(_)) => {}
                Ok(None) => panic!("event channel closed"),
                Err(_) => panic!("timed out after {secs}s waiting for event"),
            }
        }
    }

    async fn run(&mut self, sql: &str) -> DbEvent {
        self.id += 1;
        let id = self.id;
        self.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        });
        self.wait(
            |e| matches!(e, DbEvent::Page { id: i, columns: Some(_), .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id),
            60,
        )
        .await
    }

    async fn ok(&mut self, sql: &str) {
        let ev = self.run(sql).await;
        assert!(!matches!(ev, DbEvent::Failed { .. }), "{sql}: {ev:?}");
    }

    async fn rows(&mut self, sql: &str) -> Vec<Vec<Cell>> {
        match self.run(sql).await {
            DbEvent::Page { rows, more: false, .. } => rows,
            other => panic!("{sql}: {other:?}"),
        }
    }

    fn export(&mut self, sql: &str, guard: ExportGuard, cap: usize, batch: usize) -> (u64, Receiver<ExportBatch>) {
        self.id += 1;
        let (sink, rx) = tokio::sync::mpsc::channel(cap);
        self.session.send(DbCommand::Export { id: self.id, sql: sql.to_string(), guard, sink, batch });
        (self.id, rx)
    }

    async fn exported(&mut self, id: u64) -> (Result<ExportRead, DbError>, bool) {
        match self.wait(|e| matches!(e, DbEvent::Exported { id: i, .. } if *i == id), 60).await {
            DbEvent::Exported { result, cancelled, .. } => (result, cancelled),
            _ => unreachable!(),
        }
    }

    fn answered(&mut self, id: u64) -> bool {
        while let Ok(ev) = self.rx.try_recv() {
            if matches!(ev, DbEvent::Exported { id: i, .. } if i == id) {
                return true;
            }
        }
        false
    }
}

async fn drain(rx: &mut Receiver<ExportBatch>) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>, usize) {
    let (mut cols, mut rows, mut largest) = (Vec::new(), Vec::new(), 0);
    while let Some(b) = rx.recv().await {
        match b {
            ExportBatch::Columns(c) => cols = c,
            ExportBatch::Rows(r) => {
                largest = largest.max(r.len());
                rows.extend(r);
            }
            // Only a driver whose columns hold values of any class says them.
            ExportBatch::Classes(_) => {}
        }
    }
    (cols, rows, largest)
}

/// The metadata locks other client sessions hold on `table` (by name, in `shop`), once there are
/// none or after 10 s. Only client sessions count: a server's own background threads take short
/// locks of their own on a table just written (MariaDB's InnoDB does, right after the rows the
/// tests insert). Asked again while there are some: the server releases a statement's locks as
/// it closes the statement, after the last of its answer went out.
async fn metadata_locks(admin: &str, table: &str) -> u64 {
    let mut a = side(admin).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let n = loop {
        let n: Option<u64> = a
            .exec_first(
                "SELECT COUNT(*) FROM performance_schema.metadata_locks WHERE OBJECT_SCHEMA = 'shop' AND OBJECT_NAME = ? \
                 AND OWNER_THREAD_ID IN (SELECT THREAD_ID FROM performance_schema.threads \
                 WHERE TYPE = 'FOREGROUND' AND PROCESSLIST_ID <> CONNECTION_ID())",
                (table,),
            )
            .await
            .unwrap();
        let n = n.unwrap_or(0);
        if n == 0 || Instant::now() > deadline {
            break n;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    a.disconnect().await.unwrap();
    n
}

#[tokio::test(flavor = "multi_thread")]
async fn every_row_streams_past_the_paging_limit_and_waits_for_its_reader() {
    let Some((url, admin)) = urls("every_row_streams_past_the_paging_limit_and_waits_for_its_reader") else { return };
    let t = numbers(&admin, "stream", 30_000).await;
    let mut c = Conn::open(&url, SessionRole::Query, "stream").await;
    // A run not held sets the session's limit to a page and one row.
    let DbEvent::Page { more: true, .. } = c.run(&format!("SELECT * FROM {}", t.q())).await else { panic!("a page") };
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 1, 1_000);
    let Some(ExportBatch::Columns(cols)) = rx.recv().await else { panic!("columns first") };
    assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "v"]);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!c.answered(id), "the session waits for the reader");
    let (_, rows, largest) = drain(&mut rx).await;
    assert_eq!(rows.len(), 30_000, "never cut at a page");
    assert!(largest <= 1_000);
    let read = c.exported(id).await.0.unwrap();
    assert!(read.complete && read.rows == 30_000);
    assert_eq!(metadata_locks(&admin, &t.name).await, 0, "the statement ended");
    // The next run pages again.
    let DbEvent::Page { rows, more: true, .. } = c.run(&format!("SELECT * FROM {}", t.q())).await else {
        panic!("a page")
    };
    assert_eq!(rows.len(), PAGE);
}

#[tokio::test(flavor = "multi_thread")]
async fn keyset_chunks_read_every_row_once_in_key_order() {
    let Some((url, admin)) = urls("keyset_chunks_read_every_row_once_in_key_order") else { return };
    // Text keys that sort with the column's collation, quotes, backslashes, Hangul.
    let keys = ["'a'", "'B'", "'c'", "'O''Neil'", "'back\\\\slash'", "_utf8mb4 X'ED959CEAB880'", "'z z'", "''"];
    let values: Vec<String> =
        keys.iter().flat_map(|k| (1..=5).map(move |n| format!("({k}, {n}, CONCAT({k}, {n}))"))).collect();
    let fill = format!("INSERT INTO {{t}} (k, n, v) VALUES {}", values.join(", "));
    let make = format!(
        "CREATE TABLE {{t}} (k VARCHAR(20) NOT NULL, n INT NOT NULL, v VARCHAR(40), PRIMARY KEY (k, n)) \
         DEFAULT CHARSET utf8mb4 COLLATE {}",
        seed_collation(&admin).await
    );
    let t = Table::make(&admin, "keyset", &[&make, &fill]).await;
    let mut c = Conn::open(&url, SessionRole::Query, "keyset").await;
    let mut meta = Conn::open(&url, SessionRole::Meta, "keyset_meta").await;
    meta.session.send(DbCommand::LoadStructure { schema: "shop".into(), table: t.name.clone() });
    let DbEvent::Structure { result: Ok(s), .. } = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 20).await
    else {
        panic!("no structure")
    };
    let key = table_key(&s).unwrap();
    assert_eq!(key, ["k", "n"]);
    let DbEvent::Page { columns: Some(cols), .. } = c.run(&format!("SELECT * FROM {} LIMIT 1", t.q())).await else {
        panic!("no columns")
    };
    let names: Vec<String> = s.columns.iter().map(|c| c.name.clone()).collect();
    let d = Dialect::MySql(Default::default());
    let mut k = Keyset::new(d, "shop", &t.name, &key, &cols, &names, true).unwrap();
    k.chunk = 6;
    let (mut all, mut sql, mut chunks) = (Vec::new(), Some(k.first()), 0);
    while let Some(q) = sql.take() {
        chunks += 1;
        let (id, mut rx) = c.export(&q, ExportGuard::Keyset, 2, 4);
        let (_, rows, _) = drain(&mut rx).await;
        let read = c.exported(id).await.0.unwrap();
        all.extend(rows);
        if read.rows == k.chunk {
            sql = k.after(&read.last.unwrap());
        }
    }
    assert_eq!(chunks, 40 / 6 + 1);
    let direct = c.rows(&format!("SELECT * FROM {} ORDER BY k, n", t.q())).await;
    assert_eq!(all.len(), 40);
    assert_eq!(all, direct, "the chunks are the table in key order, every row once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_kills_the_export_and_the_session_goes_on() {
    let Some((url, admin)) = urls("a_cancel_kills_the_export_and_the_session_goes_on") else { return };
    let t = numbers(&admin, "cancel", 200_000).await;
    let mut c = Conn::open(&url, SessionRole::Query, "cancel").await;
    // A cross join of the table with itself: far more rows than it takes to cancel.
    let sql = format!("SELECT a.id, b.v FROM {} a, {} b", t.q(), t.q());
    let (id, mut rx) = c.export(&sql, ExportGuard::Confirmed, 1, 1_000);
    assert!(matches!(rx.recv().await, Some(ExportBatch::Columns(_))));
    assert!(matches!(rx.recv().await, Some(ExportBatch::Rows(_))));
    c.session.cancel();
    drain(&mut rx).await;
    let (result, cancelled) = c.exported(id).await;
    assert!(cancelled && result == Err(DbError::Cancelled), "{result:?}");
    assert_eq!(c.rows("SELECT 1").await, [[Some("1".into())]]);
    assert_eq!(metadata_locks(&admin, &t.name).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_stops_stops_the_statement() {
    let Some((url, admin)) = urls("a_reader_that_stops_stops_the_statement") else { return };
    let t = numbers(&admin, "stop", 100_000).await;
    let mut c = Conn::open(&url, SessionRole::Query, "stop").await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 1, 1_000);
    assert!(matches!(rx.recv().await, Some(ExportBatch::Columns(_))));
    assert!(matches!(rx.recv().await, Some(ExportBatch::Rows(_))));
    drop(rx);
    let read = c.exported(id).await.0.unwrap();
    assert!(!read.complete);
    assert_eq!(metadata_locks(&admin, &t.name).await, 0, "no lock left");
    assert_eq!(c.rows("SELECT 2").await, [[Some("2".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn inside_the_users_transaction_it_reads_there() {
    let Some((url, admin)) = urls("inside_the_users_transaction_it_reads_there") else { return };
    let t = numbers(&admin, "tx", 10).await;
    let mut c = Conn::open(&url, SessionRole::Query, "tx").await;
    c.ok("BEGIN").await;
    c.ok(&format!("INSERT INTO {} VALUES (11, 'new')", t.q())).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 2, 3);
    assert_eq!(drain(&mut rx).await.1.len(), 11, "the transaction's own row");
    assert!(c.exported(id).await.0.unwrap().complete);
    // A failed export leaves the transaction open.
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}_missing", t.q()), ExportGuard::Confirmed, 2, 3);
    drain(&mut rx).await;
    assert!(matches!(c.exported(id).await.0, Err(DbError::Server(_))));
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await, [[Some("11".into())]]);
    c.ok("ROLLBACK").await;
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await, [[Some("10".into())]]);
    // A write is never run for an export.
    let (id, mut rx) = c.export(&format!("DELETE FROM {}", t.q()), ExportGuard::Confirmed, 2, 3);
    drain(&mut rx).await;
    assert_eq!(c.exported(id).await.0, Err(DbError::NotSupported));
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await, [[Some("10".into())]]);
}

/// Outside the user's transaction an export reads in a read-only one: a stored function that
/// writes fails, and nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_never_writes_through_a_function() {
    let Some((url, admin)) = urls("an_export_never_writes_through_a_function") else { return };
    let t = numbers(&admin, "fnw", 3).await;
    let f = format!("shop.zz_it_export_fn_{}", std::process::id());
    let _drop = FunctionGuard(admin.clone(), f.clone());
    let mut a = side(&admin).await;
    a.query_drop(format!("DROP FUNCTION IF EXISTS {f}")).await.unwrap();
    a.query_drop(format!(
        "CREATE FUNCTION {f}(x INT) RETURNS INT DETERMINISTIC MODIFIES SQL DATA \
         BEGIN INSERT INTO {} VALUES (x + 1000, 'w'); RETURN x; END",
        t.q()
    ))
    .await
    .unwrap();
    a.disconnect().await.unwrap();
    let mut c = Conn::open(&url, SessionRole::Query, "fnw").await;
    let (id, mut rx) = c.export(&format!("SELECT {f}(id) FROM {}", t.q()), ExportGuard::Confirmed, 2, 10);
    drain(&mut rx).await;
    let (result, _) = c.exported(id).await;
    assert!(
        matches!(&result, Err(DbError::Server(m)) if m.contains("READ ONLY") || m.contains("read only")),
        "{result:?}"
    );
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await, [[Some("3".into())]]);
    // The session is out of the export's transaction: a plain write goes through.
    c.ok(&format!("INSERT INTO {} VALUES (4, 'ok')", t.q())).await;
}

/// Wide rows come in batches bounded by bytes.
#[tokio::test(flavor = "multi_thread")]
async fn wide_rows_come_in_batches_bounded_by_bytes() {
    let Some((url, admin)) = urls("wide_rows_come_in_batches_bounded_by_bytes") else { return };
    let t = Table::make(&admin, "wide", &["CREATE TABLE {t} (id INT PRIMARY KEY, v LONGTEXT)"]).await;
    let mut a = side(&admin).await;
    for i in 0..60 {
        a.query_drop(format!("INSERT INTO {} VALUES ({i}, REPEAT('x', 1000000))", t.q())).await.unwrap();
    }
    a.disconnect().await.unwrap();
    let mut c = Conn::open(&url, SessionRole::Query, "wide").await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 1, 2_000);
    let (mut rows, mut largest) = (0, 0usize);
    while let Some(b) = rx.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows += r.len();
            largest =
                largest.max(r.iter().map(|r| r.iter().map(|v| v.as_ref().map_or(0, String::len)).sum::<usize>()).sum());
        }
    }
    assert_eq!(rows, 60);
    assert!(largest <= 2 * datarig_core::driver::EXPORT_BATCH_BYTES, "{largest}");
    assert!(c.exported(id).await.0.unwrap().complete);
}

/// Drops a function from the side when the test ends.
struct FunctionGuard(String, String);

impl Drop for FunctionGuard {
    fn drop(&mut self) {
        drop_or_warn(&self.0, &format!("DROP FUNCTION IF EXISTS {}", self.1));
    }
}

/// The events of `c` up to the answer of export `id`.
async fn export_events(c: &mut Conn, id: u64) -> Vec<DbEvent> {
    let mut evs = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(60), c.rx.recv()).await.expect("an event").expect("open");
        let end = matches!(ev, DbEvent::Exported { id: i, .. } if i == id);
        evs.push(ev);
        if end {
            return evs;
        }
    }
}

/// Manual commit and exports: inside the open manual transaction an export reads there (its
/// uncommitted rows) and neither opens nor ends anything; outside one its own read-only
/// transaction ends unchained, so a session's `completion_type = CHAIN` leaves no transaction
/// open after it.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_keeps_to_the_manual_transaction_and_never_chains_its_own() {
    let Some((url, admin)) = urls("an_export_keeps_to_the_manual_transaction") else { return };
    let t = numbers(&admin, "manual", 10).await;
    let mut c = Conn::open(&url, SessionRole::Query, "manual").await;
    let tx_events = |evs: &[DbEvent]| {
        evs.iter()
            .filter(|e| {
                matches!(
                    e,
                    DbEvent::Block(_)
                        | DbEvent::TxOpen(_)
                        | DbEvent::ManualBegun { .. }
                        | DbEvent::ManualRolledBack { .. }
                        | DbEvent::TxClosedBy { .. }
                )
            })
            .count()
    };
    c.ok("SET SESSION completion_type = 1").await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 2, 3);
    assert_eq!(drain(&mut rx).await.1.len(), 10);
    let evs = export_events(&mut c, id).await;
    assert!(matches!(evs.last(), Some(DbEvent::Exported { result: Ok(_), .. })), "{evs:?}");
    assert_eq!(tx_events(&evs), 0, "no transaction left open: {evs:?}");
    // A manual transaction, then an export in it.
    c.id += 1;
    let run = c.id;
    let insert = format!("INSERT INTO {} VALUES (11, 'new')", t.q());
    let tx = TxRule::Manual { steps: vec![TxStep::Open], idle_timeout: None };
    c.session.send(DbCommand::Execute {
        max_rows: None,
        id: run,
        statements: vec![insert],
        paging: PagingMode::NoHold,
        tx,
    });
    c.wait(|e| matches!(e, DbEvent::TxOpen(true)), 30).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 2, 3);
    assert_eq!(drain(&mut rx).await.1.len(), 11, "the transaction's own row");
    let evs = export_events(&mut c, id).await;
    assert!(matches!(evs.last(), Some(DbEvent::Exported { result: Ok(_), .. })), "{evs:?}");
    assert_eq!(tx_events(&evs), 0, "the transaction stays as it was: {evs:?}");
    c.id += 1;
    let end = c.id;
    c.session.send(DbCommand::EndTx { id: end, commit: false });
    match c.wait(|e| matches!(e, DbEvent::TxEnded { .. } | DbEvent::Failed { .. }), 30).await {
        DbEvent::TxEnded { outcome: TxOutcome::RolledBack, .. } => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await, [[Some("10".into())]]);
}

/// InnoDB's lists of transactions and locks (`information_schema.INNODB_TRX` and the like) come
/// from a cache the server fills again only once nobody has read it for 100 ms: a read sooner
/// returns the earlier snapshot, so a reader that polls, or tests that read at once, can see a
/// transaction long after it began (or ended). Held while reading them, this makes the reads of
/// this process go one at a time, each more than 100 ms after the last one ended, so each sees
/// the server's lists as they are.
struct InnodbLists(tokio::sync::MutexGuard<'static, Option<Instant>>);

impl Drop for InnodbLists {
    fn drop(&mut self) {
        *self.0 = Some(Instant::now());
    }
}

async fn innodb_lists() -> InnodbLists {
    static LAST_READ: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
    let last = LAST_READ.lock().await;
    if let Some(at) = *last {
        tokio::time::sleep_until((at + Duration::from_millis(150)).into()).await;
    }
    InnodbLists(last)
}

/// The InnoDB locks session `id` (its connection id) holds or waits for on `table` in `shop`.
/// MariaDB lists only the locks of a wait: there, the rows its transaction locks (the tests'
/// sessions touch no other table).
async fn data_locks(admin: &str, id: u64, table: &str) -> u64 {
    if mariadb(admin).await {
        let mut a = side(admin).await;
        let fresh = innodb_lists().await;
        let n: Option<u64> = a
            .exec_first(
                "SELECT IFNULL(SUM(trx_rows_locked), 0) FROM information_schema.INNODB_TRX WHERE trx_mysql_thread_id = ?",
                (id,),
            )
            .await
            .unwrap();
        drop(fresh);
        a.disconnect().await.unwrap();
        return n.unwrap_or(0);
    }
    let mut a = side(admin).await;
    let n: Option<u64> = a
        .exec_first(
            "SELECT COUNT(*) FROM performance_schema.data_locks l JOIN performance_schema.threads t \
             ON t.THREAD_ID = l.THREAD_ID WHERE t.PROCESSLIST_ID = ? AND l.OBJECT_SCHEMA = 'shop' \
             AND l.OBJECT_NAME = ?",
            (id, table),
        )
        .await
        .unwrap();
    a.disconnect().await.unwrap();
    n.unwrap_or(0)
}

/// Whether another session changes row `id` of `table` at once (it waits at most 1 s for a
/// lock), rolled back after.
async fn writes_at_once(admin: &str, table: &str, id: u32) -> Result<(), mysql_async::Error> {
    let mut a = side(admin).await;
    a.query_drop("SET SESSION innodb_lock_wait_timeout = 1").await.unwrap();
    a.query_drop("START TRANSACTION").await.unwrap();
    let r = a.query_drop(format!("UPDATE {table} SET v = CONCAT(v, '') WHERE id = {id}")).await;
    a.query_drop("ROLLBACK").await.unwrap();
    a.disconnect().await.unwrap();
    r
}

/// At `SERIALIZABLE` InnoDB reads every row of a transaction with a shared lock: an export's own
/// transaction reads at `REPEATABLE READ` instead, so it locks no rows and another session's
/// write of an exported row goes through while the export is open, with or without autocommit.
/// The session's own level is left as it was.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_locks_no_rows_when_the_session_is_serializable() {
    let Some((url, admin)) = urls("an_export_locks_no_rows_when_the_session_is_serializable") else { return };
    let t = numbers(&admin, "serial", 1_000).await;
    let mut c = Conn::open(&url, SessionRole::Query, "serial").await;
    let id: u64 = c.rows("SELECT CONNECTION_ID()").await[0][0].as_deref().unwrap().parse().unwrap();
    c.ok("SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE").await;
    for autocommit in ["1", "0"] {
        c.ok(&format!("SET autocommit = {autocommit}")).await;
        let (export, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), ExportGuard::Repeatable, 1, 10);
        assert!(matches!(rx.recv().await, Some(ExportBatch::Columns(_))));
        let Some(ExportBatch::Rows(first)) = rx.recv().await else { panic!("rows") };
        // The export is open, its statement read in part.
        assert!(!c.answered(export));
        assert_eq!(data_locks(&admin, id, &t.name).await, 0, "autocommit = {autocommit}: no lock");
        let wrote = writes_at_once(&admin, &t.q(), 1).await;
        assert!(wrote.is_ok(), "autocommit = {autocommit}: an exported row is written at once: {wrote:?}");
        let (_, rows, _) = drain(&mut rx).await;
        assert_eq!(first.len() + rows.len(), 1_000);
        assert!(c.exported(export).await.0.unwrap().complete);
        assert_eq!(
            c.rows(&tx_names(&admin, "SELECT @@SESSION.transaction_isolation, @@SESSION.autocommit").await).await,
            [[Some("SERIALIZABLE".into()), Some(autocommit.into())]],
            "the session's own level is left as it was"
        );
        if autocommit == "0" {
            c.ok("ROLLBACK").await;
        }
    }
}

/// Count with `sql`: the count, or why not, and whether it counted in the transaction's
/// snapshot.
async fn counted_in(c: &mut Conn, sql: &str) -> (Result<u64, DbError>, bool) {
    c.id += 1;
    let id = c.id;
    c.session.send(DbCommand::Count { id, sql: sql.to_string(), limit: None });
    match c.wait(|e| matches!(e, DbEvent::Counted { id: i, .. } if *i == id), 30).await {
        DbEvent::Counted { result, snapshot, .. } => (result, snapshot),
        _ => unreachable!(),
    }
}

/// Inside the user's transaction at `SERIALIZABLE` InnoDB reads every row with a shared lock,
/// held until the user ends the transaction: a count and an export there are refused unsent
/// and lock nothing, and another session writes the rows at once. At `READ COMMITTED` a count
/// reads the latest committed rows (no snapshot); at `REPEATABLE READ` the transaction's
/// snapshot.
#[tokio::test(flavor = "multi_thread")]
async fn a_count_or_export_in_a_serializable_transaction_is_refused() {
    let Some((url, admin)) = urls("a_count_or_export_in_a_serializable_transaction_is_refused") else { return };
    let t = numbers(&admin, "sertx", 20).await;
    let mut c = Conn::open(&url, SessionRole::Query, "sertx").await;
    let id: u64 = c.rows("SELECT CONNECTION_ID()").await[0][0].as_deref().unwrap().parse().unwrap();
    let count = format!("SELECT COUNT(*) FROM (\nSELECT id FROM {}\n) AS datarig_count", t.q());
    c.ok("SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE").await;
    c.ok("START TRANSACTION").await;
    assert_eq!(counted_in(&mut c, &count).await, (Err(DbError::LockingRead), false));
    assert_eq!(data_locks(&admin, id, &t.name).await, 0, "the count locked nothing");
    for guard in [ExportGuard::Repeatable, ExportGuard::Confirmed] {
        let (export, mut rx) = c.export(&format!("SELECT * FROM {}", t.q()), guard, 2, 3);
        drain(&mut rx).await;
        assert_eq!(c.exported(export).await.0, Err(DbError::LockingRead), "{guard:?}");
    }
    assert_eq!(data_locks(&admin, id, &t.name).await, 0, "the export locked nothing");
    let wrote = writes_at_once(&admin, &t.q(), 1).await;
    assert!(wrote.is_ok(), "another session writes at once: {wrote:?}");
    c.ok("ROLLBACK").await;
    for (level, snapshot) in [("READ COMMITTED", false), ("REPEATABLE READ", true)] {
        c.ok(&format!("SET SESSION TRANSACTION ISOLATION LEVEL {level}")).await;
        c.ok("START TRANSACTION").await;
        assert_eq!(counted_in(&mut c, &count).await, (Ok(20), snapshot), "{level}");
        c.ok("ROLLBACK").await;
    }
}

/// What another session reads of `sql` (one value, in autocommit).
async fn seen_from_side(url: &str, sql: &str) -> Option<String> {
    let mut a = side(url).await;
    let v: Option<Option<String>> = a.query_first(sql).await.unwrap();
    a.disconnect().await.unwrap();
    v.flatten()
}

/// Without autocommit the user's statements open a transaction: an export and a count after
/// the user's uncommitted `UPDATE` read inside it (they see the change) and never end it, so
/// the change stays uncommitted (another session does not see it) and is not rolled back. At
/// `SERIALIZABLE` they are refused (their reads would lock rows), and nothing ends it either.
#[tokio::test(flavor = "multi_thread")]
async fn without_autocommit_the_users_uncommitted_work_is_never_ended() {
    let Some((url, admin)) = urls("without_autocommit_the_users_uncommitted_work_is_never_ended") else { return };
    let t = numbers(&admin, "noac", 10).await;
    let mut c = Conn::open(&url, SessionRole::Query, "noac").await;
    let id: u64 = c.rows("SELECT CONNECTION_ID()").await[0][0].as_deref().unwrap().parse().unwrap();
    let open_trx = |admin: String| async move {
        let mut a = side(&admin).await;
        let fresh = innodb_lists().await;
        let n: Option<u64> = a
            .exec_first("SELECT COUNT(*) FROM information_schema.INNODB_TRX WHERE trx_mysql_thread_id = ?", (id,))
            .await
            .unwrap();
        drop(fresh);
        a.disconnect().await.unwrap();
        n.unwrap_or(0)
    };
    let v1 = format!("SELECT v FROM {} WHERE id = 1", t.q());
    for serializable in [false, true] {
        if serializable {
            c.ok("SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE").await;
        }
        c.ok("SET autocommit = 0").await;
        c.ok(&format!("UPDATE {} SET v = 'user' WHERE id = 1", t.q())).await;
        // At `SERIALIZABLE` a read in the user's transaction would lock every row it reads:
        // refused unsent.
        for guard in [ExportGuard::Repeatable, ExportGuard::Confirmed] {
            let (export, mut rx) = c.export(&format!("SELECT * FROM {} ORDER BY id", t.q()), guard, 2, 3);
            let (_, rows, _) = drain(&mut rx).await;
            if serializable {
                assert_eq!(c.exported(export).await.0, Err(DbError::LockingRead), "{guard:?}");
                continue;
            }
            assert!(c.exported(export).await.0.unwrap().complete);
            assert_eq!(rows[0][1].as_deref(), Some("user"), "{guard:?}: read inside the user's transaction");
        }
        c.id += 1;
        let count = c.id;
        let sql = format!("SELECT COUNT(*) FROM (\nSELECT id FROM {} WHERE v = 'user'\n) AS datarig_count", t.q());
        c.session.send(DbCommand::Count { id: count, sql, limit: None });
        let want = if serializable { Err(DbError::LockingRead) } else { Ok(1) };
        match c.wait(|e| matches!(e, DbEvent::Counted { id: i, .. } if *i == count), 30).await {
            DbEvent::Counted { result, .. } => assert_eq!(result, want, "counted inside the user's transaction"),
            _ => unreachable!(),
        }
        assert_eq!(seen_from_side(&admin, &v1).await.as_deref(), Some("row 1"), "never committed");
        assert_eq!(open_trx(admin.clone()).await, 1, "the user's transaction is still open");
        // Since the user's UPDATE the session sent nothing that sets, starts or ends a transaction.
        let mut a = side(&admin).await;
        let sent: Vec<String> = a
            .exec(
                "SELECT h.SQL_TEXT FROM performance_schema.events_statements_history h \
                 JOIN performance_schema.threads t ON t.THREAD_ID = h.THREAD_ID WHERE t.PROCESSLIST_ID = ? \
                 AND h.EVENT_ID > (SELECT MAX(u.EVENT_ID) FROM performance_schema.events_statements_history u \
                 WHERE u.THREAD_ID = h.THREAD_ID AND u.SQL_TEXT LIKE 'UPDATE%') ORDER BY h.EVENT_ID",
                (id,),
            )
            .await
            .unwrap();
        a.disconnect().await.unwrap();
        // Nothing at all when every read was refused.
        assert!(serializable || sent.len() >= 4, "{sent:?}");
        assert!(
            !sent.iter().any(|q| {
                let q = q.trim_start().to_uppercase();
                ["SET TRANSACTION", "START", "BEGIN", "COMMIT", "ROLLBACK"].iter().any(|w| q.starts_with(w))
            }),
            "{sent:?}"
        );
        assert_eq!(c.rows(&v1).await, [[Some("user".into())]], "never rolled back");
        c.ok("ROLLBACK").await;
        assert_eq!(seen_from_side(&admin, &v1).await.as_deref(), Some("row 1"));
        c.ok("SET autocommit = 1").await;
    }
}

/// Count with `sql`: the count, or why not.
async fn counted(c: &mut Conn, sql: &str) -> Result<u64, DbError> {
    c.id += 1;
    let id = c.id;
    c.session.send(DbCommand::Count { id, sql: sql.to_string(), limit: None });
    match c.wait(|e| matches!(e, DbEvent::Counted { id: i, .. } if *i == id), 30).await {
        DbEvent::Counted { result, .. } => result,
        _ => unreachable!(),
    }
}

/// The allowlist's question alone: why not, if refused.
async fn checked(c: &mut Conn, sql: &str) -> Result<(), DbError> {
    c.id += 1;
    let id = c.id;
    c.session.send(DbCommand::CheckRepeat { id, sql: sql.to_string() });
    match c.wait(|e| matches!(e, DbEvent::RepeatChecked { id: i, .. } if *i == id), 30).await {
        DbEvent::RepeatChecked { result, .. } => result,
        _ => unreachable!(),
    }
}

/// A `SET TRANSACTION` without `SESSION` sets the next transaction only, which the server does
/// not report: until a transaction starts or ends, a count, an export and the allowlist's
/// question are refused, so they never use it up and the user's next transaction runs with it
/// (at `SERIALIZABLE` its read takes shared locks). In every spelling, a procedure's or an
/// executable comment's included (but MySQL 8's version comment on MariaDB, which skips it), and for the access mode too; never after a `SET TRANSACTION`
/// the server refused, nor after a `SET` that only reads the variable.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_transactions_own_settings_are_never_used_up() {
    let Some((url, admin)) = urls("the_next_transactions_own_settings_are_never_used_up") else { return };
    let t = numbers(&admin, "once", 10).await;
    let mut c = Conn::open(&url, SessionRole::Query, "once").await;
    let id: u64 = c.rows("SELECT CONNECTION_ID()").await[0][0].as_deref().unwrap().parse().unwrap();
    let all = format!("SELECT * FROM {}", t.q());
    let count = format!("SELECT COUNT(*) FROM (\n{all}\n) AS datarig_count");
    // The locks the user's next transaction takes reading the table.
    let next_reads_lock = async |c: &mut Conn| {
        c.ok("START TRANSACTION").await;
        c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await;
        let n = data_locks(&admin, id, &t.name).await;
        c.ok("ROLLBACK").await;
        n
    };
    assert_eq!(next_reads_lock(&mut c).await, 0, "REPEATABLE READ: no lock");
    for set in [
        "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "SET @@transaction_isolation = 'SERIALIZABLE'",
        "SET @@`transaction_isolation` = 'SERIALIZABLE'",
        "/*!80000 SET TRANSACTION ISOLATION LEVEL SERIALIZABLE */",
    ] {
        let set = &tx_names(&admin, set).await;
        c.ok(set).await;
        // MariaDB skips MySQL's version comments: that spelling sets nothing there, and the app
        // knows it, so its reads go on.
        let skipped = set.starts_with("/*!80000") && mariadb(&admin).await;
        if skipped {
            assert_eq!(counted(&mut c, &count).await, Ok(10), "{set}");
            assert!(checked(&mut c, &all).await.is_ok(), "{set}");
            for guard in [ExportGuard::Repeatable, ExportGuard::Confirmed, ExportGuard::Keyset] {
                let (export, mut rx) = c.export(&all, guard, 2, 3);
                drain(&mut rx).await;
                assert!(c.exported(export).await.0.is_ok(), "{set} {guard:?}");
            }
        } else {
            assert_eq!(counted(&mut c, &count).await, Err(DbError::NextTransactionSet), "{set}");
            assert_eq!(checked(&mut c, &all).await, Err(DbError::NextTransactionSet), "{set}");
            for guard in [ExportGuard::Repeatable, ExportGuard::Confirmed, ExportGuard::Keyset] {
                let (export, mut rx) = c.export(&all, guard, 2, 3);
                assert!(drain(&mut rx).await.1.is_empty());
                assert_eq!(c.exported(export).await.0, Err(DbError::NextTransactionSet), "{set} {guard:?}");
            }
        }
        if skipped {
            on_mariadb(
                "the_next_transactions_own_settings_are_never_used_up",
                "the server skips /*!80000 */, so that spelling leaves the next transaction as it was",
            );
            assert_eq!(next_reads_lock(&mut c).await, 0, "{set}: skipped by the server");
        } else {
            assert!(next_reads_lock(&mut c).await > 0, "{set}: the next transaction is SERIALIZABLE");
        }
        // Used up by that transaction: the app's reads go on, the transaction after it is at the
        // session's level.
        assert_eq!(counted(&mut c, &count).await, Ok(10), "{set}");
        assert_eq!(next_reads_lock(&mut c).await, 0, "{set}");
    }
    // The access mode.
    c.ok("SET TRANSACTION READ ONLY").await;
    assert_eq!(counted(&mut c, &count).await, Err(DbError::NextTransactionSet));
    c.ok("START TRANSACTION").await;
    let insert = c.run(&format!("INSERT INTO {} VALUES (11, 'x')", t.q())).await;
    assert!(matches!(insert, DbEvent::Failed { .. }), "the next transaction is read-only: {insert:?}");
    c.ok("ROLLBACK").await;
    // A COMMIT with none open clears them too.
    c.ok("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").await;
    c.ok("COMMIT").await;
    assert_eq!(counted(&mut c, &count).await, Ok(10));
    assert_eq!(next_reads_lock(&mut c).await, 0);
    // A `SET TRANSACTION` the server refused, and a `SET` that only reads the variable, set
    // nothing.
    let refused = c.run("SET TRANSACTION ISOLATION LEVEL NO_SUCH_LEVEL").await;
    assert!(matches!(refused, DbEvent::Failed { .. }), "{refused:?}");
    c.ok(&tx_names(&admin, "SET @saved = @@transaction_isolation").await).await;
    assert_eq!(counted(&mut c, &count).await, Ok(10));
}

/// A test of a table shape MySQL does not have says so on stderr when the server is MySQL.
fn only_on_mariadb(test: &str) {
    let _ = writeln!(std::io::stderr(), "MYSQL {test}: MariaDB-only shape");
}

/// An export of a MariaDB table with `INVISIBLE` columns and of a system-versioned one, read as
/// a table tab reads them (`SELECT *`, on the allowlist): every row once, the columns the table
/// tab shows (`SELECT *` leaves the invisible ones out), the same rows as the table read; and
/// no metadata lock is left once it ended.
#[tokio::test(flavor = "multi_thread")]
async fn mariadb_invisible_and_versioned_tables_are_exported_whole() {
    let test = "mariadb_invisible_and_versioned_tables_are_exported_whole";
    let Some((url, admin)) = urls(test) else { return };
    if !mariadb(&url).await {
        only_on_mariadb(test);
        return;
    }
    let fill = "INSERT INTO {t} (id, v) WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
         SELECT g.n, CONCAT('row ', g.n) FROM (SELECT a.i + b.i * 100 + 1 AS n FROM d a, d b) g WHERE g.n <= 300";
    let invisible = Table::make(
        &admin,
        "invisible",
        &["CREATE TABLE {t} (id INT PRIMARY KEY, c INT INVISIBLE DEFAULT 7, v VARCHAR(40))", fill],
    )
    .await;
    let versioned = Table::make(
        &admin,
        "versioned",
        &[
            "CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40)) WITH SYSTEM VERSIONING",
            fill,
            "UPDATE {t} SET v = CONCAT('new ', id) WHERE id <= 10",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, test).await;
    for t in [&invisible, &versioned] {
        let sql = format!("SELECT * FROM `shop`.`{}`", t.name);
        let (id, mut rx) = c.export(&sql, ExportGuard::Repeatable, 2, 100);
        let (cols, rows, _) = drain(&mut rx).await;
        let read = c.exported(id).await.0;
        assert!(read.as_ref().is_ok_and(|r| r.complete && r.rows == 300), "{}: {read:?}", t.name);
        assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "v"], "{}", t.name);
        assert_eq!(rows, c.rows(&sql).await, "{}: the rows the table read shows", t.name);
        assert_eq!(metadata_locks(&admin, &t.name).await, 0, "{}: the statement ended", t.name);
    }
}

/// A keyset chunk waits at most 5 s for a metadata lock on every server: MySQL through its
/// optimizer hint, MariaDB (which reads the hint as a comment) through `SET STATEMENT … FOR`,
/// never longer than the session's own wait. The text the server ran says which.
#[tokio::test(flavor = "multi_thread")]
async fn a_mariadb_keyset_export_is_bounded() {
    let test = "a_mariadb_keyset_export_is_bounded";
    let Some((url, admin)) = urls(test) else { return };
    let t = numbers(&admin, "kbound", 10).await;
    let mut c = Conn::open(&url, SessionRole::Query, "kbound").await;
    let id: u64 = c.rows("SELECT CONNECTION_ID()").await[0][0].as_deref().unwrap().parse().unwrap();
    let DbEvent::Page { columns: Some(cols), .. } = c.run(&format!("SELECT * FROM {} LIMIT 1", t.q())).await else {
        panic!("no columns")
    };
    let names = ["id".to_string(), "v".to_string()];
    let k = Keyset::new(Dialect::MySql(Default::default()), "shop", &t.name, &names[..1], &cols, &names, true).unwrap();
    let chunk = k.first();
    let (export, mut rx) = c.export(&chunk, ExportGuard::Keyset, 2, 4);
    let (_, rows, _) = drain(&mut rx).await;
    assert_eq!(c.exported(export).await.0.unwrap().rows, 10);
    assert_eq!(rows.len(), 10);
    let plain = chunk.strip_prefix("SELECT ").unwrap();
    let want = if mariadb(&admin).await {
        on_mariadb(test, "the chunk is bounded by SET STATEMENT, the hint being a comment there");
        format!("SET STATEMENT lock_wait_timeout = LEAST(@@SESSION.lock_wait_timeout, 5) FOR {chunk}")
    } else {
        format!("SELECT /*+ SET_VAR(lock_wait_timeout=5) */ {plain}")
    };
    let mut a = side(&admin).await;
    let sent: Vec<String> = a
        .exec(
            "SELECT h.SQL_TEXT FROM performance_schema.events_statements_history h \
             JOIN performance_schema.threads t ON t.THREAD_ID = h.THREAD_ID WHERE t.PROCESSLIST_ID = ? \
             AND h.SQL_TEXT LIKE '%ORDER BY%' ORDER BY h.EVENT_ID",
            (id,),
        )
        .await
        .unwrap();
    a.disconnect().await.unwrap();
    assert_eq!(sent.last(), Some(&want), "{sent:?}");
}

/// A table read in one statement bounded so (`RepeatableBounded`) gives up behind another
/// session's table lock as a keyset chunk does, with the lock wait error; unbounded it waits as
/// the session does (asked only to be still waiting, then let go). In a database of its own,
/// `zz_export_lock_<pid>`, dropped when the test ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_whole_table_read_gives_up_behind_a_lock() {
    let test = "a_bounded_whole_table_read_gives_up_behind_a_lock";
    let Some((_, admin)) = urls(test) else { return };
    let db = format!("zz_export_lock_{}", std::process::id());
    struct Db(String, String);
    impl Drop for Db {
        fn drop(&mut self) {
            drop_or_warn(&self.0, &format!("DROP DATABASE IF EXISTS {}", self.1));
        }
    }
    let _db = Db(admin.clone(), db.clone());
    let mut holder = side(&admin).await;
    holder.query_drop(format!("DROP DATABASE IF EXISTS {db}")).await.unwrap();
    holder.query_drop(format!("CREATE DATABASE {db}")).await.unwrap();
    holder.query_drop(format!("CREATE TABLE {db}.zz_t (id INT PRIMARY KEY)")).await.unwrap();
    holder.query_drop(format!("INSERT INTO {db}.zz_t VALUES (1), (2)")).await.unwrap();
    let mut c = Conn::open(&admin, SessionRole::Query, "lockwait").await;
    let sql = format!("SELECT * FROM {db}.zz_t");
    holder.query_drop(format!("LOCK TABLES {db}.zz_t WRITE")).await.unwrap();
    let started = Instant::now();
    let (id, mut rx) = c.export(&sql, ExportGuard::RepeatableBounded, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    let (result, cancelled) = c.exported(id).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(!cancelled && rows.is_empty());
    assert!(waited >= Duration::from_secs(4) && waited < Duration::from_secs(10), "{waited:?}");
    // Unbounded: still waiting past the bound, and reads once the lock is let go.
    let (id, mut rx) = c.export(&sql, ExportGuard::Repeatable, 2, 100);
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(!c.answered(id), "the unbounded read waits as the session does");
    holder.query_drop("UNLOCK TABLES").await.unwrap();
    let (_, rows, _) = drain(&mut rx).await;
    assert_eq!(rows.len(), 2);
    assert!(c.exported(id).await.0.is_ok_and(|r| r.complete && r.rows == 2));
    // Nothing in the way: the bounded read reads every row.
    let (id, mut rx) = c.export(&sql, ExportGuard::RepeatableBounded, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    assert_eq!(rows.len(), 2);
    assert!(c.exported(id).await.0.is_ok_and(|r| r.complete && r.rows == 2));
    holder.disconnect().await.unwrap();
}
