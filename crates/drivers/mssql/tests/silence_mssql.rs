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
        Self::open_paged(url, 500).await
    }

    async fn open_paged(url: &str, page: usize) -> Conn {
        Self::open_as(url, page, "require").await
    }

    async fn open_as(url: &str, page: usize, sslmode: &str) -> Conn {
        let cfg = ConnectionConfig {
            name: "zz_mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url.into()),
            sslmode: sslmode.into(),
            ..ConnectionConfig::default()
        };
        let (events, rx) = unbounded_channel();
        let opts = ConnectOptions::new(page, SessionRole::Query, "zz-silence");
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
        assert!(matches!(error, DbError::StopNoAnswer(_)) && limit.contains(&took), "{error:?} after {took:?}");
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

/// A slow connection ([`slow_relay`]).
struct Slow {
    url: String,
    /// What the client says is dropped from now on.
    deaf: Arc<AtomicBool>,
    /// The client closed its side.
    closed: Arc<AtomicBool>,
}

/// As [`relay`], but at most 4.5 MB are on their way from the server, which arrive at 100 KB a second: what was
/// sent before a statement is stopped takes long to come.
async fn slow_relay(url: &str) -> Slow {
    let server = dsn::parse(url).expect("a URL");
    let port_of = server.port.unwrap_or(1433);
    let to = (server.host.clone(), port_of);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (deaf, closed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (drops, closes) = (deaf.clone(), closed.clone());
    tokio::spawn(async move {
        let (near, _) = listener.accept().await.unwrap();
        let far = TcpStream::connect((to.0.as_str(), to.1)).await.unwrap();
        let ((nr, mut nw), (mut fr, fw)) = (near.into_split(), far.into_split());
        tokio::spawn(async move {
            pass(nr, fw, drops).await;
            closes.store(true, Ordering::SeqCst);
        });
        let (on_its_way, mut arrives) = tokio::sync::mpsc::channel::<Vec<u8>>(450);
        tokio::spawn(async move {
            let mut buf = vec![0; 10_000];
            while let Ok(n @ 1..) = fr.read(&mut buf).await {
                if on_its_way.send(buf[..n].to_vec()).await.is_err() {
                    break;
                }
            }
        });
        while let Some(part) = arrives.recv().await {
            if nw.write_all(&part).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_micros(10 * part.len() as u64)).await;
        }
    });
    let url = url.replace(&format!("{}:{port_of}", server.host), &format!("127.0.0.1:{port}"));
    Slow { url, deaf, closed }
}

/// The events of `c` until `last`, which is given with whether the rest was said to be still coming.
async fn until(c: &mut Conn, last: impl Fn(&DbEvent) -> bool) -> (DbEvent, bool) {
    let mut drained = false;
    loop {
        let ev = c.event().await;
        if last(&ev) {
            return (ev, drained);
        }
        match ev {
            DbEvent::Draining(bytes) => drained |= bytes.is_some(),
            DbEvent::Lost { error } => panic!("the session was lost: {error:?}"),
            _ => {}
        }
    }
}

/// Over a slow connection (#1382): the columns of a table come without its rows. Wherever a read ends early, the
/// server is told to stop, or its result of some 5 GB would not end; what was on its way is waited for, however
/// long it takes, and the session goes on, with its transaction.
#[tokio::test]
async fn a_slow_connection_loses_no_session_where_a_read_ends_early() {
    let Some(url) = url("a_slow_connection_loses_no_session_where_a_read_ends_early") else { return };
    let mut holder = Conn::open(&url).await;
    holder
        .run(
            "CREATE TABLE ##zz_slow (id int IDENTITY PRIMARY KEY, v char(4000) NOT NULL); \
             INSERT ##zz_slow (v) SELECT TOP (1100) 'x' FROM sys.all_columns a CROSS JOIN sys.all_columns b",
        )
        .await;
    const ENDLESS: &str = "SELECT a.id, a.v FROM ##zz_slow AS a CROSS JOIN ##zz_slow AS b";
    let long = Duration::from_secs(31);
    let columns = async {
        let mut c = Conn::open(&slow_relay(&url).await.url).await;
        let start = Instant::now();
        c.session.send(DbCommand::Peek { id: 100, sql: "SELECT * FROM ##zz_slow".into(), max_rows: 0 });
        let (ev, _) = until(&mut c, |e| matches!(e, DbEvent::Peeked { .. })).await;
        let DbEvent::Peeked { result: Ok(peeked), .. } = ev else { panic!("the columns: {ev:?}") };
        assert_eq!(peeked.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "v"]);
        assert!(peeked.rows.is_empty());
        assert!(start.elapsed() < Duration::from_secs(10), "no rows were sent: {:?}", start.elapsed());
        assert_eq!(c.run("SELECT 1").await, one("1"));
    };
    let peek = async {
        let mut c = Conn::open(&slow_relay(&url).await.url).await;
        let start = Instant::now();
        c.session.send(DbCommand::Peek { id: 100, sql: ENDLESS.into(), max_rows: 5 });
        let (ev, drained) = until(&mut c, |e| matches!(e, DbEvent::Peeked { .. })).await;
        let DbEvent::Peeked { result: Ok(peeked), .. } = ev else { panic!("the rows: {ev:?}") };
        assert!(peeked.rows.len() == 5 && peeked.more && drained);
        assert!(start.elapsed() > long, "it was slow enough: {:?}", start.elapsed());
        assert_eq!(c.run("SELECT 1").await, one("1"));
    };
    // A limit of rows, and the first page of a result that is not held.
    let paged = async |paging, max_rows| {
        let mut c = Conn::open_paged(&slow_relay(&url).await.url, 5).await;
        let start = Instant::now();
        c.next += 1;
        let (id, statements) = (c.next, vec![ENDLESS.to_string()]);
        c.session.send(DbCommand::Execute { id, statements, paging, tx: TxRule::Auto, max_rows });
        let (ev, drained) = until(&mut c, |e| matches!(e, DbEvent::Page { .. } | DbEvent::Failed { .. })).await;
        assert!(matches!(&ev, DbEvent::Page { rows, more, .. } if rows.len() == 5 && *more == max_rows.is_none()));
        assert!(drained && start.elapsed() > long, "it was slow enough: {:?}", start.elapsed());
        assert_eq!(c.run("SELECT 1").await, one("1"));
    };
    let cancelled = async {
        let mut c = Conn::open_paged(&slow_relay(&url).await.url, 1_000_000).await;
        c.run("CREATE TABLE #zz_own (v int); BEGIN TRANSACTION; INSERT #zz_own VALUES (1)").await;
        let id = c.send(ENDLESS);
        tokio::time::sleep(Duration::from_secs(5)).await;
        let asked = Instant::now();
        c.session.cancel();
        let (ev, drained) = until(&mut c, |e| matches!(e, DbEvent::Failed { .. })).await;
        assert!(matches!(ev, DbEvent::Failed { id: i, cancelled: true, .. } if i == id) && drained);
        assert!(asked.elapsed() > long, "it was slow enough: {:?}", asked.elapsed());
        assert_eq!(c.run("SELECT @@TRANCOUNT").await, one("1"), "the transaction is still there");
        c.run("ROLLBACK").await;
    };
    // The cancel does not reach the server, which goes on: the app that closes the session is not kept waiting.
    let closed = async {
        let slow = slow_relay(&url).await;
        let mut c = Conn::open_paged(&slow.url, 1_000_000).await;
        c.send(ENDLESS);
        tokio::time::sleep(Duration::from_secs(5)).await;
        slow.deaf.store(true, Ordering::SeqCst);
        c.session.cancel();
        until(&mut c, |e| matches!(e, DbEvent::Draining(Some(_)))).await;
        assert!(!slow.closed.load(Ordering::SeqCst));
        c.session.close();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(slow.closed.load(Ordering::SeqCst), "closed at once");
    };
    tokio::join!(columns, peek, paged(PagingMode::Hold, Some(5)), paged(PagingMode::NoHold, None), cancelled, closed);
    holder.run("DROP TABLE ##zz_slow").await;
}

/// The way to the server through this process, whose answers are held back for `hold` once the client sent what
/// `from` finds: a cancel, or the text of a statement. The client's side closing is seen in `closed`.
async fn holding_relay(url: &str, hold: Duration, from: fn(&[u8]) -> bool) -> (String, Arc<AtomicBool>) {
    let server = dsn::parse(url).expect("a URL");
    let port_of = server.port.unwrap_or(1433);
    let to = (server.host.clone(), port_of);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let closed = Arc::new(AtomicBool::new(false));
    let closes = closed.clone();
    tokio::spawn(async move {
        let (near, _) = listener.accept().await.unwrap();
        let far = TcpStream::connect((to.0.as_str(), to.1)).await.unwrap();
        let ((mut nr, mut nw), (mut fr, mut fw)) = (near.into_split(), far.into_split());
        let until = Arc::new(std::sync::Mutex::new(None::<Instant>));
        let held = until.clone();
        tokio::spawn(async move {
            let mut buf = vec![0; 16 * 1024];
            while let Ok(n @ 1..) = nr.read(&mut buf).await {
                if from(&buf[..n]) {
                    held.lock().unwrap().get_or_insert(Instant::now() + hold);
                }
                if fw.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            closes.store(true, Ordering::SeqCst);
        });
        let mut buf = vec![0; 16 * 1024];
        while let Ok(n @ 1..) = fr.read(&mut buf).await {
            let until = *until.lock().unwrap();
            if let Some(until) = until {
                tokio::time::sleep_until(until.into()).await;
            }
            if nw.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });
    (url.replace(&format!("{}:{port_of}", server.host), &format!("127.0.0.1:{port}")), closed)
}

/// The client sends its attention signal (a packet of its own).
fn a_cancel(sent: &[u8]) -> bool {
    sent.first() == Some(&6)
}

/// The client sends a rollback (its text is UTF-16).
fn a_rollback(sent: &[u8]) -> bool {
    let text: Vec<u8> = "ROLLBACK".encode_utf16().flat_map(u16::to_le_bytes).collect();
    sent.windows(text.len()).any(|w| w == text)
}

/// The events of `c` until `last`, which is given with how long the server was said to be undoing changes, at most.
async fn undone(c: &mut Conn, last: impl Fn(&DbEvent) -> bool) -> (DbEvent, Duration) {
    let (mut most, mut over) = (Duration::ZERO, true);
    loop {
        let ev = c.event().await;
        if last(&ev) {
            assert!(over, "said to be over first");
            return (ev, most);
        }
        match ev {
            DbEvent::MayUndo(time) => {
                over = time.is_none();
                most = most.max(time.unwrap_or_default());
            }
            DbEvent::Lost { error } => panic!("the session was lost: {error:?}"),
            _ => {}
        }
    }
}

/// A server that undoes changes says nothing until it is done (#1325), here for 40 seconds: the answers are held
/// back. After a cancel and after a measured statement the session waits, says so, and goes on. A plain read has
/// nothing to undo, and the app that closes the session is not kept waiting.
#[tokio::test]
async fn a_server_that_undoes_changes_is_waited_for() {
    let Some(url) = url("a_server_that_undoes_changes_is_waited_for") else { return };
    const HOLD: Duration = Duration::from_secs(40);
    const WRITES: &str = "UPDATE #zz_own SET v = v + 1; WAITFOR DELAY '00:02:00'";
    let open = async |from| {
        let (url, closed) = holding_relay(&url, HOLD, from).await;
        // Without TLS the relay can read what is sent.
        let mut c = Conn::open_as(&url, 500, "disable").await;
        c.run("CREATE TABLE #zz_own (v int); INSERT #zz_own VALUES (1)").await;
        (c, closed)
    };
    let cancelled = async {
        let (mut c, _) = open(a_cancel).await;
        let id = c.send(WRITES);
        tokio::time::sleep(Duration::from_secs(1)).await;
        c.session.cancel();
        let (ev, most) = undone(&mut c, |e| matches!(e, DbEvent::Failed { .. })).await;
        assert!(matches!(ev, DbEvent::Failed { id: i, cancelled: true, .. } if i == id), "{ev:?}");
        assert!(most > Duration::from_secs(35) && most < HOLD, "{most:?}");
        assert_eq!(c.run("SELECT COUNT(*) FROM #zz_own").await, one("1"), "the session is the same");
    };
    // A read inside a transaction too: what runs in it may be undone with it.
    let in_a_transaction = async {
        let (mut c, _) = open(a_cancel).await;
        c.run("BEGIN TRANSACTION; UPDATE #zz_own SET v = 7").await;
        c.send("SELECT COUNT_BIG(*) FROM sys.all_columns a, sys.all_columns b, sys.all_columns c");
        tokio::time::sleep(Duration::from_secs(1)).await;
        c.session.cancel();
        let (_, most) = undone(&mut c, |e| matches!(e, DbEvent::Failed { .. })).await;
        assert!(most > Duration::from_secs(35), "{most:?}");
        assert_eq!(c.run("SELECT v + @@TRANCOUNT FROM #zz_own").await, one("8"), "the transaction is still there");
    };
    // With XACT_ABORT the cancel undoes the whole transaction, and its end is known after the wait.
    let with_the_transaction = async {
        let (mut c, _) = open(a_cancel).await;
        c.run("SET XACT_ABORT ON").await;
        c.run("BEGIN TRANSACTION; UPDATE #zz_own SET v = 7").await;
        c.send(WRITES);
        tokio::time::sleep(Duration::from_secs(1)).await;
        c.session.cancel();
        let (_, most) = undone(&mut c, |e| matches!(e, DbEvent::Failed { .. })).await;
        assert!(most > Duration::from_secs(35), "{most:?}");
        assert_eq!(c.run("SELECT v + @@TRANCOUNT FROM #zz_own").await, one("1"), "all of it is undone");
    };
    let measured = async {
        let (mut c, _) = open(a_rollback).await;
        let sql = datarig_core::sql::plan::mssql::request_sql("UPDATE #zz_own SET v = 9", true);
        c.send(&sql);
        let (ev, most) = undone(&mut c, |e| matches!(e, DbEvent::Page { .. } | DbEvent::Failed { .. })).await;
        assert!(matches!(&ev, DbEvent::Page { rows, .. } if rows.len() == 1), "the plan: {ev:?}");
        assert!(most > Duration::from_secs(35), "{most:?}");
        assert_eq!(c.run("SELECT v FROM #zz_own").await, one("1"), "rolled back");
    };
    let read = async {
        let (mut c, _) = open(a_cancel).await;
        c.send("SELECT COUNT_BIG(*) FROM sys.all_columns a, sys.all_columns b, sys.all_columns c");
        tokio::time::sleep(Duration::from_secs(1)).await;
        c.session.cancel();
        let (error, took) = c.lost().await;
        assert_eq!(error, DbError::StopNoAnswer(Duration::from_secs(30)));
        assert!(took < Duration::from_secs(33), "{took:?}");
    };
    let closed = async {
        for (from, measure) in [(a_cancel as fn(&[u8]) -> bool, false), (a_rollback, true)] {
            let (mut c, closed) = open(from).await;
            match measure {
                true => drop(c.send(&datarig_core::sql::plan::mssql::request_sql("UPDATE #zz_own SET v = 9", true))),
                false => {
                    c.send(WRITES);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    c.session.cancel();
                }
            }
            loop {
                if let DbEvent::MayUndo(Some(_)) = c.event().await {
                    break;
                }
            }
            assert!(!closed.load(Ordering::SeqCst));
            c.session.close();
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert!(closed.load(Ordering::SeqCst), "closed at once");
        }
    };
    tokio::join!(cancelled, in_a_transaction, with_the_transaction, measured, read, closed);
}
