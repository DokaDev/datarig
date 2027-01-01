//! A SQL Server (2022 and 2025 in CI's `integration (SQL Server)` jobs) that sends nothing for a long
//! time: while a statement works or waits for a lock, which ends as it ends however long it takes, and
//! because it is gone without a word, which is noticed (#1321). The library's own limit is 30 seconds, so
//! each wait here is longer; they run side by side.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only a temporary table is made.

use datarig_core::driver::{
    ApplyTx, Cell, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule,
};
use datarig_core::edit::{Expect, Origin, Step};
use datarig_core::profile::{ConnectionConfig, dsn};
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Longer than the library's limit between two parts of an answer (30 seconds).
const LONG: Duration = Duration::from_secs(33);

/// The server's URL; `None` (said) without one.
fn url(test: &str) -> Option<String> {
    let url = std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty());
    if url.is_none() {
        assert!(
            !std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1"),
            "DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1"
        );
        let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
    }
    url
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    next: u64,
}

impl Conn {
    async fn open(url: &str) -> Conn {
        let cfg = ConnectionConfig {
            name: "zz_mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url.into()),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        };
        let (events, rx) = unbounded_channel();
        let opts = ConnectOptions::new(500, SessionRole::Query, "zz-silence");
        let session = MssqlDriver.connect(&cfg, SessionRole::Query, opts, events);
        let mut c = Conn { session, rx, next: 0 };
        while !matches!(c.event().await, DbEvent::Connected) {}
        c
    }

    async fn event(&mut self) -> DbEvent {
        let ev = tokio::time::timeout(Duration::from_secs(120), self.rx.recv()).await;
        let ev = ev.expect("in time").expect("an event");
        assert!(!matches!(ev, DbEvent::ConnectFailed { .. }), "{ev:?}");
        ev
    }

    fn send(&mut self, sql: &str) -> u64 {
        self.next += 1;
        let (id, statements) = (self.next, vec![sql.to_string()]);
        let (paging, tx) = (PagingMode::Hold, TxRule::Auto);
        self.session.send(DbCommand::Execute { id, statements, paging, tx, max_rows: None });
        id
    }

    /// How run `run` ended: its rows, or its error and whether it was cancelled.
    async fn answer(&mut self, run: u64) -> Result<Vec<Vec<Cell>>, (DbError, bool)> {
        loop {
            match self.event().await {
                DbEvent::Page { id, rows, .. } if id == run => return Ok(rows),
                DbEvent::Done { id, .. } if id == run => return Ok(Vec::new()),
                DbEvent::Failed { id, error, cancelled } if id == run => return Err((error, cancelled)),
                DbEvent::Lost { error } => panic!("the session was lost: {error:?}"),
                _ => {}
            }
        }
    }

    async fn run(&mut self, sql: &str) -> Vec<Vec<Cell>> {
        let id = self.send(sql);
        self.answer(id).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
    }

    /// Why the session was lost, and how long that took.
    async fn lost(&mut self) -> (DbError, Duration) {
        let start = Instant::now();
        loop {
            if let DbEvent::Lost { error } = self.event().await {
                return (error, start.elapsed());
            }
        }
    }
}

fn one(v: &str) -> Vec<Vec<Cell>> {
    vec![vec![Some(v.to_string())]]
}

/// A statement that works, one that waits for a lock, an Apply that takes long and a cancel after a
/// long wait: each ends as it does after a short one, and the session goes on with its transaction.
#[tokio::test]
async fn a_statement_may_take_longer_than_the_librarys_limit() {
    let Some(url) = url("a_statement_may_take_longer_than_the_librarys_limit") else { return };
    let mut holder = Conn::open(&url).await;
    holder.run("CREATE TABLE ##zz_silence (id int PRIMARY KEY, v int); INSERT ##zz_silence VALUES (1, 0)").await;
    holder.run("BEGIN TRANSACTION; UPDATE ##zz_silence SET v = 10").await;
    let hold = async {
        tokio::time::sleep(LONG).await;
        holder.run("COMMIT").await;
        holder
    };
    let works = async {
        let mut c = Conn::open(&url).await;
        c.run("BEGIN TRANSACTION").await;
        // Nothing before the wait, and between two parts of one answer.
        let wait = format!("WAITFOR DELAY '00:00:{}'", LONG.as_secs());
        c.run(&wait).await;
        assert_eq!(c.run("SELECT @@TRANCOUNT").await, one("1"), "the transaction is still there");
        c.run("ROLLBACK").await;
    };
    let waits = async {
        let mut c = Conn::open(&url).await;
        let start = Instant::now();
        c.run("UPDATE ##zz_silence SET v = v + 1 WHERE id = 1").await;
        assert!(start.elapsed() > Duration::from_secs(30), "it waited");
        assert_eq!(c.run("SELECT v FROM ##zz_silence WHERE id = 1").await, one("11"));
    };
    let applies = async {
        let mut c = Conn::open(&url).await;
        c.run("CREATE TABLE #zz_own (v int); INSERT #zz_own VALUES (0)").await;
        // It never waits for a lock; a change may still take long (a trigger, an index).
        let step = Step {
            sql: format!("WAITFOR DELAY '00:00:{}'; UPDATE #zz_own SET v = 5", LONG.as_secs()).into(),
            expect: Expect::Affected(1),
            origin: Origin::Row(0),
            one: false,
            alone: false,
            joins: None,
        };
        c.session.send(DbCommand::ApplyEdits { id: 100, steps: vec![step], tx: ApplyTx::Commit });
        loop {
            match c.event().await {
                DbEvent::Applied { result, .. } => {
                    assert_eq!(result.map(|steps| steps[0].count), Ok(1));
                    break;
                }
                DbEvent::Lost { error } => panic!("the session was lost: {error:?}"),
                _ => {}
            }
        }
        assert_eq!(c.run("SELECT v FROM #zz_own").await, one("5"));
    };
    let cancelled = async {
        let mut c = Conn::open(&url).await;
        let id = c.send("WAITFOR DELAY '00:01:00'");
        tokio::time::sleep(LONG).await;
        let asked = Instant::now();
        c.session.cancel();
        assert!(matches!(c.answer(id).await, Err((_, true))));
        assert!(asked.elapsed() < Duration::from_secs(10), "stopped in time");
        assert_eq!(c.run("SELECT 1").await, one("1"));
    };
    let (mut holder, ..) = tokio::join!(hold, works, waits, applies, cancelled);
    holder.run("DROP TABLE ##zz_silence").await;
}

/// Passes on what comes `from` one side, until `cut`: then it is read and dropped.
async fn pass(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, cut: Arc<AtomicBool>) {
    let mut buf = vec![0; 16 * 1024];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        if !cut.load(Ordering::SeqCst) && to.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
}

/// The way to the server through this process; once `cut`, nothing passes any more and nothing is
/// said, as when a machine or a network is gone.
async fn relay(url: &str, cut: Arc<AtomicBool>) -> String {
    let server = dsn::parse(url).expect("a URL");
    let port_of = server.port.unwrap_or(1433);
    let to = (server.host.clone(), port_of);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((near, _)) = listener.accept().await {
            let far = TcpStream::connect((to.0.as_str(), to.1)).await.unwrap();
            let ((nr, nw), (fr, fw)) = (near.into_split(), far.into_split());
            tokio::spawn(pass(nr, fw, cut.clone()));
            tokio::spawn(pass(fr, nw, cut.clone()));
        }
    });
    url.replace(&format!("{}:{port_of}", server.host), &format!("127.0.0.1:{port}"))
}

/// A server that is gone without a word: a cancel of the statement ends the session, and so does a
/// question of the driver's own that nobody can cancel (the lock wait it reads before a count).
#[tokio::test]
async fn a_server_that_is_gone_holds_no_session_for_ever() {
    let Some(url) = url("a_server_that_is_gone_holds_no_session_for_ever") else { return };
    let limit = Duration::from_secs(30)..Duration::from_secs(45);
    let cancel = async {
        let cut = Arc::new(AtomicBool::new(false));
        let mut c = Conn::open(&relay(&url, cut.clone()).await).await;
        assert_eq!(c.run("SELECT 1").await, one("1"));
        cut.store(true, Ordering::SeqCst);
        c.send("SELECT 2");
        tokio::time::sleep(Duration::from_secs(1)).await;
        c.session.cancel();
        let (error, took) = c.lost().await;
        assert!(matches!(error, DbError::NoAnswer(_)) && limit.contains(&took), "{error:?} after {took:?}");
    };
    let own = async {
        let cut = Arc::new(AtomicBool::new(false));
        let mut c = Conn::open(&relay(&url, cut.clone()).await).await;
        assert_eq!(c.run("SELECT 1").await, one("1"));
        cut.store(true, Ordering::SeqCst);
        c.session.send(DbCommand::Count { id: 100, sql: "SELECT 1 AS a".into(), limit: None });
        let (error, took) = c.lost().await;
        assert!(limit.contains(&took), "{error:?} after {took:?}");
    };
    tokio::join!(cancel, own);
}
