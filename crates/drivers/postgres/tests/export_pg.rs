//! `DbCommand::Export` against a real PostgreSQL (`DATARIG_TEST_PG_URL`, as `integration_pg`):
//! every row streams into a bounded channel the reader drains (the session waits for it), a
//! keyset's chunks read every row of a table once in key order, a cancel and a reader that
//! stops end the statement and leave nothing open, inside the user's block it reads there under
//! a savepoint, and the allowlist's server side is asked first. Tables are `public.it_export_*`
//! of this process, dropped when each test ends.

#[allow(dead_code)]
mod pg_clean;
#[allow(dead_code)]
mod pg_proxy;

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, ExportBatch, ExportGuard, ExportRead,
    Session, SessionRole,
};
use datarig_core::driver::{PagingMode, TxRule};
use datarig_core::export::keyset::{Keyset, table_key};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_postgres::PgDriver;
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{Receiver, UnboundedReceiver, unbounded_channel};

fn pg_url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_PG_URL") {
        Ok(u) if !u.is_empty() => {
            pg_clean::sweep_stale(&u);
            pg_clean::hold_slot();
            Some(u)
        }
        _ => {
            if std::env::var("DATARIG_REQUIRE_PG").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_PG_URL must be set when DATARIG_REQUIRE_PG=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set DATARIG_TEST_PG_URL");
            None
        }
    }
}

/// Drops a table (or view) on a fresh connection when it goes out of scope.
struct Guard(String, String);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Err(e) = pg_clean::run_fresh(&self.0, &self.1) {
            // Never panic here: this may run while a failed assertion unwinds.
            let _ = writeln!(std::io::stderr(), "warning: {}: {e}", self.1);
        }
    }
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    id: u64,
}

impl Conn {
    async fn open(url: &str, role: SessionRole, read_only: bool) -> Conn {
        let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
        let (tx, rx) = unbounded_channel();
        let opts = ConnectOptions::new(500, role, &format!("it{}", std::process::id())).read_only(read_only);
        let session = PgDriver.connect(&cfg, role, opts, tx);
        let mut c = Conn { session, rx, id: 0 };
        c.wait(|e| matches!(e, DbEvent::Connected), 10).await;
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

    /// Run `sql` (held), its answer.
    async fn run(&mut self, sql: &str) -> DbEvent {
        self.id += 1;
        let id = self.id;
        self.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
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

    /// Every row of a statement run whole (one page).
    async fn rows(&mut self, sql: &str) -> Vec<Vec<Cell>> {
        match self.run(sql).await {
            DbEvent::Page { rows, more: false, .. } => rows,
            other => panic!("{sql}: {other:?}"),
        }
    }

    /// Start export `sql` into a channel of `cap` batches of `batch` rows.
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

    /// Whether export `id` has answered already (without waiting).
    fn answered(&mut self, id: u64) -> bool {
        while let Ok(ev) = self.rx.try_recv() {
            if matches!(ev, DbEvent::Exported { id: i, .. } if i == id) {
                return true;
            }
        }
        false
    }
}

/// The columns and every row from `rx` until it closes, the largest batch seen.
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

fn table(test: &str) -> String {
    format!("public.it_export_{test}_{}", std::process::id())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_export_streams_every_row_and_waits_for_its_reader() {
    let Some(url) = pg_url("an_export_streams_every_row_and_waits_for_its_reader") else { return };
    let t = table("stream");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE {t} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO {t} SELECT g, chr(54620) || ' row ' || g FROM generate_series(1, 25000) g")).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {t}"), ExportGuard::Repeatable, 1, 1_000);
    let Some(ExportBatch::Columns(cols)) = rx.recv().await else { panic!("columns first") };
    assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "v"]);
    // Nobody reads: the session waits with at most a batch in the channel.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!c.answered(id), "the session waits for the reader");
    let (_, rows, largest) = drain(&mut rx).await;
    assert_eq!(rows.len(), 25_000);
    assert!(largest <= 1_000, "{largest}");
    let mut ids: Vec<i64> = rows.iter().map(|r| r[0].as_deref().unwrap().parse().unwrap()).collect();
    ids.sort_unstable();
    assert!(ids.iter().enumerate().all(|(i, id)| *id == i as i64 + 1), "every row once");
    assert!(rows.iter().all(|r| r[1].as_deref().is_some_and(|v| v.starts_with("\u{d55c} row "))));
    let (result, cancelled) = c.exported(id).await;
    let read = result.unwrap();
    assert!(!cancelled && read.complete && read.rows == 25_000 && read.last.is_some());
    // Its own read-only transaction ended with it: another session alters the table at once.
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    side.ok("SET lock_timeout = '2s'").await;
    side.ok(&format!("ALTER TABLE {t} ADD COLUMN w int")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keyset_chunks_read_every_row_once_in_key_order() {
    let Some(url) = pg_url("keyset_chunks_read_every_row_once_in_key_order") else { return };
    let t = table("keyset");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE {t} (k text NOT NULL, n int NOT NULL, v text, PRIMARY KEY (k, n))")).await;
    // Text keys that sort with the column's collation, quotes, backslashes, Hangul.
    c.ok(&format!(
        "INSERT INTO {t} SELECT k, n, k || n FROM unnest(ARRAY['a', 'B', 'b', 'O''Neil', 'back\\slash', \
         chr(54620) || chr(44544), 'z z', '']) k, generate_series(1, 5) n"
    ))
    .await;
    let mut meta = Conn::open(&url, SessionRole::Meta, false).await;
    let name = t.trim_start_matches("public.").to_string();
    meta.session.send(DbCommand::LoadStructure { schema: "public".into(), table: name.clone() });
    let DbEvent::Structure { result: Ok(s), .. } = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 20).await
    else {
        panic!("no structure")
    };
    let key = table_key(&s).unwrap();
    assert_eq!(key, ["k", "n"]);
    let DbEvent::Page { columns: Some(cols), .. } = c.run(&format!("SELECT * FROM {t} LIMIT 1")).await else {
        panic!("no columns")
    };
    let names: Vec<String> = s.columns.iter().map(|c| c.name.clone()).collect();
    let mut k = Keyset::new(Dialect::Postgres, "public", &name, &key, &cols, &names, true).unwrap();
    k.chunk = 7;
    let mut all = Vec::new();
    let mut sql = Some(k.first());
    let mut chunks = 0;
    while let Some(q) = sql.take() {
        chunks += 1;
        let (id, mut rx) = c.export(&q, ExportGuard::Keyset, 2, 3);
        let (_, rows, _) = drain(&mut rx).await;
        let read = c.exported(id).await.0.unwrap();
        assert_eq!(read.rows as usize, rows.len());
        all.extend(rows);
        if read.rows == k.chunk {
            sql = k.after(&read.last.unwrap());
            assert!(sql.is_some());
        }
    }
    assert_eq!(chunks, 40 / 7 + 1);
    let direct = c.rows(&format!("SELECT * FROM {t} ORDER BY k, n")).await;
    assert_eq!(all, direct, "the chunks are the table in key order, every row once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_the_export_and_the_session_goes_on() {
    let Some(url) = pg_url("a_cancel_stops_the_export_and_the_session_goes_on") else { return };
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let sql = "SELECT g, md5(g::text) FROM generate_series(1, 20000000) g";
    let (id, mut rx) = c.export(sql, ExportGuard::Confirmed, 1, 1_000);
    assert!(matches!(rx.recv().await, Some(ExportBatch::Columns(_))));
    assert!(matches!(rx.recv().await, Some(ExportBatch::Rows(_))));
    c.session.cancel();
    drain(&mut rx).await;
    let (result, cancelled) = c.exported(id).await;
    assert!(cancelled, "{result:?}");
    assert_eq!(result, Err(DbError::Cancelled));
    assert_eq!(c.rows("SELECT 1").await, [[Some("1".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn inside_the_users_block_it_reads_there_and_a_failure_keeps_the_block() {
    let Some(url) = pg_url("inside_the_users_block_it_reads_there_and_a_failure_keeps_the_block") else { return };
    let t = table("block");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE {t} (id int PRIMARY KEY)")).await;
    c.ok(&format!("INSERT INTO {t} SELECT generate_series(1, 10)")).await;
    c.ok("BEGIN").await;
    c.ok(&format!("INSERT INTO {t} VALUES (11)")).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {t}"), ExportGuard::Repeatable, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    assert_eq!(rows.len(), 11, "the block's own row is read");
    assert!(c.exported(id).await.0.unwrap().complete);
    // A failure under the savepoint: the block is not aborted.
    let (id, mut rx) = c.export(&format!("SELECT 1 / (id - 5) FROM {t}"), ExportGuard::Confirmed, 2, 1);
    drain(&mut rx).await;
    let (result, _) = c.exported(id).await;
    assert!(matches!(&result, Err(DbError::Server(m)) if m.contains("division by zero")), "{result:?}");
    assert_eq!(c.rows(&format!("SELECT count(*) FROM {t}")).await, [[Some("11".into())]]);
    c.ok("ROLLBACK").await;
    assert_eq!(c.rows(&format!("SELECT count(*) FROM {t}")).await, [[Some("10".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_allowlists_server_side_refuses_a_view() {
    let Some(url) = pg_url("the_allowlists_server_side_refuses_a_view") else { return };
    let v = table("view");
    let _g = Guard(url.clone(), format!("DROP VIEW IF EXISTS {v}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE VIEW {v} AS SELECT 1 AS a")).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {v}"), ExportGuard::Repeatable, 1, 10);
    let (cols, rows, _) = drain(&mut rx).await;
    assert!(cols.is_empty() && rows.is_empty(), "nothing ran");
    let (result, _) = c.exported(id).await;
    assert!(matches!(result, Err(DbError::NotRepeatable(_))), "{result:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_stops_stops_the_statement_and_leaves_no_lock() {
    let Some(url) = pg_url("a_reader_that_stops_stops_the_statement_and_leaves_no_lock") else { return };
    let t = table("stop");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE {t} (id int PRIMARY KEY)")).await;
    c.ok(&format!("INSERT INTO {t} SELECT generate_series(1, 50000)")).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {t}"), ExportGuard::Repeatable, 1, 1_000);
    assert!(matches!(rx.recv().await, Some(ExportBatch::Columns(_))));
    assert!(matches!(rx.recv().await, Some(ExportBatch::Rows(_))));
    drop(rx);
    let read = c.exported(id).await.0.unwrap();
    assert!(!read.complete, "it says it did not read to the end");
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    let name = t.trim_start_matches("public.");
    let locks = side
        .rows(&format!(
            "SELECT count(*) FROM pg_catalog.pg_locks l JOIN pg_catalog.pg_class c ON c.oid = l.relation \
             WHERE c.relname = '{name}' AND l.pid <> pg_catalog.pg_backend_pid()"
        ))
        .await;
    assert_eq!(locks, [[Some("0".into())]], "no lock left on the table");
    assert_eq!(c.rows("SELECT 2").await, [[Some("2".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_session_exports_and_runs_no_write() {
    let Some(url) = pg_url("a_read_only_session_exports_and_runs_no_write") else { return };
    let t = table("ro");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    let mut w = Conn::open(&url, SessionRole::Query, false).await;
    w.ok(&format!("CREATE TABLE {t} (id int PRIMARY KEY)")).await;
    w.ok(&format!("INSERT INTO {t} VALUES (1), (2)")).await;
    let mut c = Conn::open(&url, SessionRole::Query, true).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {t}"), ExportGuard::Repeatable, 1, 10);
    assert_eq!(drain(&mut rx).await.1.len(), 2);
    assert!(c.exported(id).await.0.unwrap().complete);
    let (id, mut rx) = c.export(&format!("INSERT INTO {t} VALUES (3) RETURNING id"), ExportGuard::Confirmed, 1, 10);
    drain(&mut rx).await;
    assert_eq!(c.exported(id).await.0, Err(DbError::NotSupported), "an export never writes");
    // Even a function that writes is refused by the read-only transaction it reads in.
    let _s = Guard(url.clone(), format!("DROP SEQUENCE IF EXISTS {t}_seq"));
    w.ok(&format!("CREATE SEQUENCE {t}_seq")).await;
    let mut w2 = Conn::open(&url, SessionRole::Query, false).await;
    let (id, mut rx) = w2.export(&format!("SELECT nextval('{}_seq')", t), ExportGuard::Confirmed, 1, 10);
    drain(&mut rx).await;
    let (result, _) = w2.exported(id).await;
    assert!(matches!(&result, Err(DbError::Server(m)) if m.contains("read-only")), "{result:?}");
    assert_eq!(w.rows(&format!("SELECT count(*) FROM {t}")).await, [[Some("2".into())]]);
}

/// An export's transaction of its own sets its isolation level, whatever the session's default
/// (each guard, a keyset chunk's among them): under a `SERIALIZABLE` default, while another
/// session's serializable transaction that wrote is open, it takes no predicate lock
/// (`SIReadLock`, kept past its end while that one is open). Inside the user's block it reads
/// there, at the block's level, whose predicate locks it takes.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_takes_no_predicate_lock_under_a_serializable_default() {
    let Some(url) = pg_url("an_export_takes_no_predicate_lock_under_a_serializable_default") else { return };
    let (t, w) = (table("siread"), table("sireadw"));
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}, {w}"));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {t} (id int PRIMARY KEY)")).unwrap();
    pg_clean::run_fresh(&url, &format!("INSERT INTO {t} SELECT generate_series(1, 100)")).unwrap();
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {w} (id int)")).unwrap();
    let mut b = Conn::open(&url, SessionRole::Query, false).await;
    let mut writer = Conn::open(&url, SessionRole::Query, false).await;
    writer.ok("BEGIN ISOLATION LEVEL SERIALIZABLE").await;
    writer.ok(&format!("INSERT INTO {w} VALUES (1)")).await;
    let sep = if url.contains('?') { '&' } else { '?' };
    let serial = format!("{url}{sep}options=-c%20default_transaction_isolation%3Dserializable");
    let level = "SELECT current_setting('transaction_isolation')";
    let sql = format!("SELECT * FROM {t} WHERE id > 10");
    for read_only in [false, true] {
        let mut c = Conn::open(&serial, SessionRole::Query, read_only).await;
        assert_eq!(c.rows(level).await, [[Some("serializable".into())]]);
        let backend = c.rows("SELECT pg_backend_pid()::text").await[0][0].clone().unwrap();
        let locks = format!("SELECT count(*)::text FROM pg_locks WHERE pid = {backend} AND mode = 'SIReadLock'");
        for guard in [ExportGuard::Repeatable, ExportGuard::Confirmed, ExportGuard::Keyset] {
            let (id, mut rx) = c.export(&sql, guard, 2, 1_000);
            assert_eq!(drain(&mut rx).await.1.len(), 90);
            assert_eq!(c.exported(id).await.0.unwrap().rows, 90);
            assert_eq!(b.rows(&locks).await, [[Some("0".into())]], "read-only {read_only}, {guard:?}");
        }
        // In the user's block the export is the block's: its level, its predicate locks.
        c.ok("BEGIN").await;
        let (id, mut rx) = c.export(&sql, ExportGuard::Repeatable, 2, 1_000);
        assert_eq!(drain(&mut rx).await.1.len(), 90);
        assert_eq!(c.exported(id).await.0.unwrap().rows, 90);
        assert_eq!(c.rows(level).await, [[Some("serializable".into())]]);
        assert_ne!(b.rows(&locks).await, [[Some("0".into())]], "read-only {read_only}: in the block");
        c.ok("ROLLBACK").await;
    }
    writer.ok("ROLLBACK").await;
}

/// Under `SERIALIZABLE DEFERRABLE` by default on a read-only session, a transaction at the
/// default level waits for a safe snapshot while another session's serializable transaction
/// that wrote is open. An export, its allowlist question included, sets its own level, so it
/// streams at once all the same.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_does_not_wait_for_a_safe_snapshot() {
    let Some(url) = pg_url("an_export_does_not_wait_for_a_safe_snapshot") else { return };
    let (t, w) = (table("defer"), table("deferw"));
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}, {w}"));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {t} (id int PRIMARY KEY)")).unwrap();
    pg_clean::run_fresh(&url, &format!("INSERT INTO {t} SELECT generate_series(1, 100)")).unwrap();
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {w} (id int)")).unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let serial = format!(
        "{url}{sep}options=-c%20default_transaction_isolation%3Dserializable%20-c%20default_transaction_deferrable%3Don"
    );
    let mut c = Conn::open(&serial, SessionRole::Query, true).await;
    let mut writer = Conn::open(&url, SessionRole::Query, false).await;
    writer.ok("BEGIN ISOLATION LEVEL SERIALIZABLE").await;
    writer.ok(&format!("INSERT INTO {w} VALUES (1)")).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {t}"), ExportGuard::Repeatable, 2, 1_000);
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        let rows = drain(&mut rx).await.1.len();
        (rows, c.exported(id).await.0)
    })
    .await;
    writer.ok("ROLLBACK").await;
    let (rows, read) = answer.expect("streamed at once");
    assert_eq!(rows, 100);
    assert_eq!(read.unwrap().rows, 100);
}

/// An export that fails leaves its own transaction open (and aborted): it is rolled back for
/// sure, whether the statement failed to parse or while its rows streamed. A rollback that fails
/// once (as one a late cancel stops) is sent again, and the session runs on.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_export_ends_its_transaction() {
    let Some(url) = pg_url("a_failed_export_ends_its_transaction") else { return };
    let t = table("clean");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {t} (id int PRIMARY KEY)")).unwrap();
    pg_clean::run_fresh(&url, &format!("INSERT INTO {t} SELECT generate_series(1, 100)")).unwrap();
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut c = Conn::open(&proxy.url(&url), SessionRole::Query, false).await;
    for sql in [format!("SELECT nothing_here FROM {t}"), format!("SELECT 1 / (id - 50) FROM {t} ORDER BY id")] {
        proxy.fault("ROLLBACK", pg_proxy::Fault::Instead("SELECT 1/0".into()));
        let (id, mut rx) = c.export(&sql, ExportGuard::Confirmed, 2, 10);
        drain(&mut rx).await;
        let (result, _) = c.exported(id).await;
        assert!(matches!(result, Err(DbError::Server(_))), "{sql}: {result:?}");
        assert!(!proxy.fault_pending(), "{sql}: the rollback was sent");
        assert_eq!(c.rows("SELECT 1").await, [[Some("1".into())]], "{sql}: no aborted transaction is left");
    }
}

/// The user's cancel that reaches the server between the export's parse and its first page stops
/// nothing there (the session is idle): the statement is not run after it. In a transaction of its
/// own, which is ended, and in the user's block, which goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_between_an_exports_parse_and_its_run_is_kept() {
    let Some(url) = pg_url("a_cancel_between_an_exports_parse_and_its_run_is_kept") else { return };
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut c = Conn::open(&proxy.url(&url), SessionRole::Query, false).await;
    for block in [false, true] {
        if block {
            c.ok("BEGIN").await;
        }
        let before = proxy.pages_asked();
        proxy.fault_parse("zz_gap", pg_proxy::Fault::Hold);
        let (id, mut rx) = c.export("SELECT 1 AS zz_gap, pg_sleep(20)", ExportGuard::Confirmed, 2, 10);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !proxy.answer_held() {
            assert!(Instant::now() < deadline, "the server never answered the parse");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        c.session.cancel();
        tokio::time::sleep(Duration::from_millis(300)).await;
        proxy.hold_answers(false);
        drain(&mut rx).await;
        let (result, cancelled) = c.exported(id).await;
        assert!(matches!(result, Err(DbError::Cancelled)) && cancelled, "block {block}: {result:?}");
        assert_eq!(proxy.pages_asked(), before, "block {block}: not run after the cancel");
        assert_eq!(c.rows("SELECT 1").await, [[Some("1".into())]], "block {block}: the session goes on");
    }
    c.ok("COMMIT").await;
}

/// Behind a pooler in transaction mode (`DATARIG_TEST_POOLER_URL`): the export's statement, its
/// pages and its COMMIT stay in one transaction, so on one server connection.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_through_a_pooler_streams_every_row() {
    let pooler = match std::env::var("DATARIG_TEST_POOLER_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            if std::env::var("DATARIG_REQUIRE_POOLER").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_POOLER_URL must be set when DATARIG_REQUIRE_POOLER=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED an_export_through_a_pooler_streams_every_row");
            return;
        }
    };
    let Some(url) = pg_url("an_export_through_a_pooler_streams_every_row") else { return };
    let t = table("pooler");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {t}"));
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {t} (id int PRIMARY KEY)")).unwrap();
    pg_clean::run_fresh(&url, &format!("INSERT INTO {t} SELECT generate_series(1, 7000)")).unwrap();
    let mut c = Conn::open(&pooler, SessionRole::Query, false).await;
    let (id, mut rx) = c.export(&format!("SELECT * FROM {t}"), ExportGuard::Repeatable, 1, 1_000);
    assert_eq!(drain(&mut rx).await.1.len(), 7_000);
    let read = c.exported(id).await.0.unwrap();
    assert!(read.complete && read.rows == 7_000);
    assert_eq!(c.rows("SELECT 1").await, [[Some("1".into())]]);
}

/// A table others inherit from (legacy inheritance): its key does not bind the children, which
/// `SELECT *` reads too, so the structure says so and no keyset is made of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_with_inheritance_children_is_not_read_by_its_key() {
    let Some(url) = pg_url("a_table_with_inheritance_children_is_not_read_by_its_key") else { return };
    let parent = table("parent");
    let child = table("child");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS {child}, {parent}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE {parent} (id int PRIMARY KEY)")).await;
    c.ok(&format!("CREATE TABLE {child} () INHERITS ({parent})")).await;
    c.ok(&format!("INSERT INTO {parent} VALUES (1), (2)")).await;
    c.ok(&format!("INSERT INTO {child} VALUES (2)")).await;
    let mut meta = Conn::open(&url, SessionRole::Meta, false).await;
    let name = parent.trim_start_matches("public.").to_string();
    meta.session.send(DbCommand::LoadStructure { schema: "public".into(), table: name });
    let DbEvent::Structure { result: Ok(s), .. } = meta.wait(|e| matches!(e, DbEvent::Structure { .. }), 20).await
    else {
        panic!("no structure")
    };
    assert!(s.inherited);
    assert_eq!(table_key(&s), Err(datarig_core::export::keyset::NotKeyset::NoKey));
}

/// Wide rows make smaller batches: memory is bounded by bytes, not only by rows.
#[tokio::test(flavor = "multi_thread")]
async fn wide_rows_come_in_batches_bounded_by_bytes() {
    let Some(url) = pg_url("wide_rows_come_in_batches_bounded_by_bytes") else { return };
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let (id, mut rx) =
        c.export("SELECT g, repeat('x', 1000000) FROM generate_series(1, 120) g", ExportGuard::Confirmed, 1, 2_000);
    let mut largest = 0usize;
    let mut rows = 0;
    while let Some(b) = rx.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows += r.len();
            largest =
                largest.max(r.iter().map(|r| r.iter().map(|v| v.as_ref().map_or(0, String::len)).sum::<usize>()).sum());
        }
    }
    assert_eq!(rows, 120);
    assert!(largest <= 2 * datarig_core::driver::EXPORT_BATCH_BYTES, "{largest}");
    assert!(c.exported(id).await.0.unwrap().complete);
}

/// Wide rows after many narrow ones, in the first page and in later ones: each batch is capped
/// by its own bytes.
#[tokio::test(flavor = "multi_thread")]
async fn wide_rows_after_narrow_ones_stay_in_byte_capped_batches() {
    let Some(url) = pg_url("wide_rows_after_narrow_ones_stay_in_byte_capped_batches") else { return };
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let sql = "SELECT g, CASE WHEN g % 2000 > 1940 THEN repeat('x', 1000000) ELSE 'a' END \
               FROM generate_series(1, 6000) g";
    let (id, mut rx) = c.export(sql, ExportGuard::Confirmed, 1, 2_000);
    let (mut rows, mut largest) = (0, 0usize);
    while let Some(b) = rx.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows += r.len();
            let bytes: usize =
                r.iter().map(|r| r.iter().map(|v| v.as_ref().map_or(0, String::len)).sum::<usize>()).sum();
            largest = largest.max(bytes);
        }
    }
    assert_eq!(rows, 6_000);
    assert!(largest <= 2 * datarig_core::driver::EXPORT_BATCH_BYTES, "{largest}");
    assert!(c.exported(id).await.0.unwrap().complete);
}

/// A table read in one statement bounded so (`RepeatableBounded`, and a view's agreed to with
/// `ConfirmedBounded`) gives up behind another session's lock (`lock_timeout` in its own
/// transaction), as a keyset chunk does, or sooner when the session's own wait is shorter;
/// unbounded it waits as the session does (asked only to be still waiting, then let go). In a
/// schema of its own, `zz_export_lock_<pid>`, dropped when the test ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_bounded_whole_table_read_gives_up_behind_a_lock() {
    let Some(url) = pg_url("a_bounded_whole_table_read_gives_up_behind_a_lock") else { return };
    let s = format!("zz_export_lock_{}", std::process::id());
    let _g = Guard(url.clone(), format!("DROP SCHEMA IF EXISTS {s} CASCADE"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE SCHEMA {s}")).await;
    c.ok(&format!("CREATE TABLE {s}.zz_t (id int PRIMARY KEY)")).await;
    c.ok(&format!("INSERT INTO {s}.zz_t VALUES (1), (2)")).await;
    c.ok(&format!("CREATE VIEW {s}.zz_v AS SELECT id FROM {s}.zz_t")).await;
    let mut holder = Conn::open(&url, SessionRole::Query, false).await;
    holder.ok("BEGIN").await;
    holder.ok(&format!("LOCK TABLE {s}.zz_t IN ACCESS EXCLUSIVE MODE")).await;
    let sql = format!("SELECT * FROM {s}.zz_t");
    let started = Instant::now();
    let (id, mut rx) = c.export(&sql, ExportGuard::RepeatableBounded, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    let (result, cancelled) = c.exported(id).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(!cancelled && rows.is_empty());
    assert!(waited >= Duration::from_secs(4) && waited < Duration::from_secs(10), "{waited:?}");
    // A view's read, agreed to (off the allowlist), is bounded the same way.
    let view = format!("SELECT * FROM {s}.zz_v");
    let started = Instant::now();
    let (id, mut rx) = c.export(&view, ExportGuard::ConfirmedBounded, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    let (result, _) = c.exported(id).await;
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(rows.is_empty() && started.elapsed() < Duration::from_secs(10));
    // Unbounded: still waiting past the bound, and reads once the lock is let go.
    let (id, mut rx) = c.export(&sql, ExportGuard::Repeatable, 2, 100);
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(!c.answered(id), "the unbounded read waits as the session does");
    holder.ok("ROLLBACK").await;
    let (_, rows, _) = drain(&mut rx).await;
    assert_eq!(rows.len(), 2);
    assert!(c.exported(id).await.0.is_ok_and(|r| r.complete && r.rows == 2));
    // Nothing in the way: the bounded read reads every row, and leaves no transaction open.
    let (id, mut rx) = c.export(&sql, ExportGuard::RepeatableBounded, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    assert_eq!(rows.len(), 2);
    assert!(c.exported(id).await.0.is_ok_and(|r| r.complete && r.rows == 2));
    // A shorter wait of the session's own stays: it gives up after it, not after the bound.
    holder.ok("BEGIN").await;
    holder.ok(&format!("LOCK TABLE {s}.zz_t IN ACCESS EXCLUSIVE MODE")).await;
    c.ok("SET lock_timeout = '1s'").await;
    let started = Instant::now();
    let (id, mut rx) = c.export(&sql, ExportGuard::RepeatableBounded, 2, 100);
    let (_, rows, _) = drain(&mut rx).await;
    let (result, _) = c.exported(id).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(rows.is_empty());
    assert!(waited < Duration::from_secs(3), "the session's 1 s, not the bound: {waited:?}");
    holder.ok("ROLLBACK").await;
    c.ok("RESET lock_timeout").await;
    holder.ok("SET lock_timeout = '2s'").await;
    holder.ok(&format!("ALTER TABLE {s}.zz_t ADD COLUMN w int")).await;
}

/// The children of a schema's tables: partitions at any depth with each table up the tree,
/// tables inheriting from one (legacy inheritance), never a partitioned index's partitions nor
/// a table of another schema. In schemas of its own, `zz_children_<pid>` and
/// `zz_children_o_<pid>`, dropped when the test ends.
#[tokio::test(flavor = "multi_thread")]
async fn the_children_of_partitioned_and_inherited_tables_are_read_from_the_catalog() {
    let Some(url) = pg_url("the_children_of_partitioned_and_inherited_tables_are_read_from_the_catalog") else {
        return;
    };
    let s = format!("zz_children_{}", std::process::id());
    let o = format!("zz_children_o_{}", std::process::id());
    let _g = Guard(url.clone(), format!("DROP SCHEMA IF EXISTS {s}, {o} CASCADE"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE SCHEMA {o}"),
        format!("CREATE TABLE {s}.zz_events (d int NOT NULL) PARTITION BY RANGE (d)"),
        format!(
            "CREATE TABLE {s}.zz_events_a PARTITION OF {s}.zz_events FOR VALUES FROM (0) TO (10) PARTITION BY RANGE (d)"
        ),
        format!("CREATE TABLE {s}.zz_events_a1 PARTITION OF {s}.zz_events_a FOR VALUES FROM (0) TO (5)"),
        format!("CREATE INDEX zz_events_d ON {s}.zz_events (d)"),
        format!("CREATE TABLE {s}.zz_p (id int)"),
        format!("CREATE TABLE {s}.zz_c (x int) INHERITS ({s}.zz_p)"),
        // Across schemas: neither side has the other in its schema.
        format!("CREATE TABLE {o}.zz_far () INHERITS ({s}.zz_p)"),
        format!("CREATE TABLE {o}.zz_r (id int)"),
        format!("CREATE TABLE {s}.zz_q () INHERITS ({o}.zz_r)"),
    ] {
        c.ok(&sql).await;
    }
    let mut meta = Conn::open(&url, SessionRole::Meta, false).await;
    meta.session.send(DbCommand::LoadChildren { id: 7, schema: s.clone() });
    let DbEvent::Children { id: 7, result } = meta.wait(|e| matches!(e, DbEvent::Children { .. }), 20).await else {
        unreachable!()
    };
    let got: Vec<(String, Vec<String>)> = result.unwrap().into_iter().collect();
    let want = [
        ("zz_c", vec!["zz_p"]),
        ("zz_events_a", vec!["zz_events"]),
        ("zz_events_a1", vec!["zz_events_a", "zz_events"]),
    ]
    .map(|(c, p)| (c.to_string(), p.into_iter().map(String::from).collect::<Vec<_>>()));
    assert_eq!(got, want);
    meta.session.send(DbCommand::LoadChildren { id: 8, schema: o.clone() });
    let DbEvent::Children { id: 8, result } = meta.wait(|e| matches!(e, DbEvent::Children { .. }), 20).await else {
        unreachable!()
    };
    assert_eq!(result, Ok(Default::default()), "children whose parents are in another schema");
}
