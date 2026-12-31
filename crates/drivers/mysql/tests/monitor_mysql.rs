//! The monitor session (`SessionRole::Monitor`) against a real MySQL (`DATARIG_TEST_MYSQL_URL`
//! and `DATARIG_TEST_MYSQL_ADMIN_URL`, see `integration_mysql.rs`). In a binary of its own: it
//! makes an account (`zz_it_mon_u_<pid>`, dropped when the test ends).
//!
//! The monitor only reads. The tests make what it should see with sessions of their own: a
//! table `zz_it_mon_<pid>` (dropped when the test ends), a transaction holding a row of it, an
//! update waiting for that row and an `ALTER TABLE` waiting for the table, read as sessions and
//! as lock waits. The actions are sent only to sessions the tests open themselves.

#[allow(dead_code)]
mod my_proxy;

use datarig_core::driver::TxRule;
use datarig_core::driver::{
    ConnectOptions, DbCommand, DbError, DbEvent, Driver, OwnSession, PagingMode, Session, SessionRole,
};
use datarig_core::monitor::action::{self, ActionOutcome, Decision, Denied, NotSent, Refusal, Stale, Via};
use datarig_core::monitor::locks::{self, Blame, Holder, Tree};
use datarig_core::monitor::rate::{self, Pending, Rate};
use datarig_core::monitor::replication::Running;
use datarig_core::monitor::{
    ActionKind, ActionTarget, Confirmation, FollowUp, FullText, Hidden, MariaDbMonitor, MonitorFormat, MySqlMonitor,
    Need, Part, QUERY_CHARS, Readable, Replication, SessionKey, SessionRow, SessionState, SessionsWanted, Snapshot,
    StatementStamp, TextAsk, Timestamp, Tx, Wait, WaitClass, Want,
};
use datarig_core::monitor::{CounterKind, GaugeKind};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mysql::MyDriver;
use my_proxy::{Fault, Proxy, upstream};
use mysql_async::prelude::Queryable;
use std::io::Write;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn env_url(var: &str, test: &str, example: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1") {
                panic!("{var} must be set when DATARIG_REQUIRE_MYSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set {var}={example}");
            None
        }
    }
}

/// The server's URL and an administrator's.
fn urls(test: &str) -> Option<(String, String)> {
    let url = env_url("DATARIG_TEST_MYSQL_URL", test, "mysql://datarig:datarig@127.0.0.1:53306/shop")?;
    let admin = env_url("DATARIG_TEST_MYSQL_ADMIN_URL", test, "mysql://root:datarig-root@127.0.0.1:53306/")?;
    Some((url, admin))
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

/// `url` with another user and password, and no database (the account may use none).
fn as_user(url: &str, user: &str, password: &str) -> String {
    let mut d = datarig_core::profile::dsn::parse(url).expect("a mysql:// URL");
    d.user = user.to_string();
    d.password = Some(password.to_string());
    d.database = String::new();
    datarig_core::profile::dsn::format(&d)
}

const TICK: Want =
    Want { sessions: Some(SessionsWanted { idle: true }), locks: false, server: true, limit: Duration::from_secs(5) };

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    next: u64,
}

impl Conn {
    async fn open(url: &str, role: SessionRole, tag: &str) -> Conn {
        Conn::open_with(url, role, ConnectOptions::new(500, role, tag)).await
    }

    async fn open_with(url: &str, role: SessionRole, opts: ConnectOptions) -> Conn {
        let (tx, rx) = unbounded_channel();
        let session = MyDriver.connect(&profile(url), role, opts, tx);
        let mut c = Conn { session, rx, next: 0 };
        c.wait(|e| matches!(e, DbEvent::Connected), 15).await;
        c
    }

    async fn monitor(url: &str, tag: &str) -> (Conn, MySqlMonitor) {
        let mut c = Conn::open(url, SessionRole::Monitor, tag).await;
        match c.wait(|e| matches!(e, DbEvent::Monitor(_)), 20).await {
            DbEvent::Monitor(Ok(MonitorFormat::MySql(my))) => (c, my),
            other => panic!("probe: {other:?}"),
        }
    }

    /// A monitor session of a profile that is read-only.
    async fn read_only_monitor(url: &str, tag: &str) -> (Conn, MySqlMonitor) {
        let opts = ConnectOptions::new(500, SessionRole::Monitor, tag).read_only(true);
        let mut c = Conn::open_with(url, SessionRole::Monitor, opts).await;
        match c.wait(|e| matches!(e, DbEvent::Monitor(_)), 20).await {
            DbEvent::Monitor(Ok(MonitorFormat::MySql(my))) => (c, my),
            other => panic!("probe: {other:?}"),
        }
    }

    async fn act(&mut self, kind: ActionKind, target: &ActionTarget) -> ActionOutcome {
        self.next += 1;
        let request = self.next;
        self.session.send(DbCommand::MonitorAction { request, kind, target: target.clone() });
        match self.wait(|e| matches!(e, DbEvent::MonitorActionDone { request: r, .. } if *r == request), 30).await {
            DbEvent::MonitorActionDone { outcome, .. } => outcome,
            _ => unreachable!(),
        }
    }

    async fn follow(&mut self, target: &ActionTarget) -> FollowUp {
        self.next += 1;
        let request = self.next;
        self.session.send(DbCommand::MonitorFollowUp { request, target: target.clone() });
        match self.wait(|e| matches!(e, DbEvent::MonitorFollowUp { request: r, .. } if *r == request), 30).await {
            DbEvent::MonitorFollowUp { result, .. } => result.expect("follow-up"),
            _ => unreachable!(),
        }
    }

    /// The row of session `id` once `ready` holds for it (at most ten seconds).
    async fn row_when(&mut self, id: i64, ready: impl Fn(&SessionRow) -> bool) -> SessionRow {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let s = self.tick(TICK).await.expect("tick");
            let r = row(&s, id).clone();
            if ready(&r) {
                return r;
            }
            assert!(Instant::now() < deadline, "session {id} never got ready: {r:?}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The row of session `id` once it runs `SLEEP`.
    async fn sleeping(&mut self, id: i64) -> SessionRow {
        self.row_when(id, |r| {
            r.state == SessionState::Active && r.query.as_ref().is_some_and(|q| q.text.contains("SLEEP"))
        })
        .await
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
                Err(_) => panic!("timed out after {secs}s waiting for an event"),
            }
        }
    }

    /// Which server session is the connection's own ([`DbCommand::ServerSession`]).
    async fn own_session(&mut self) -> OwnSession {
        self.next += 1;
        let request = self.next;
        self.session.send(DbCommand::ServerSession { request });
        match self.wait(|e| matches!(e, DbEvent::ServerSession { request: r, .. } if *r == request), 30).await {
            DbEvent::ServerSession { own, .. } => own,
            _ => unreachable!(),
        }
    }

    async fn replication(&mut self) -> Result<Replication, DbError> {
        self.replication_within(Duration::from_secs(5)).await
    }

    async fn replication_within(&mut self, limit: Duration) -> Result<Replication, DbError> {
        self.next += 1;
        let request = self.next;
        self.session.send(DbCommand::MonitorReplication { request, limit });
        match self.wait(|e| matches!(e, DbEvent::MonitorReplication { request: r, .. } if *r == request), 30).await {
            DbEvent::MonitorReplication { result, .. } => result,
            _ => unreachable!(),
        }
    }

    async fn tick(&mut self, want: Want) -> Result<Snapshot, DbError> {
        self.next += 1;
        let request = self.next;
        self.session.send(DbCommand::MonitorTick { request, want });
        match self.wait(|e| matches!(e, DbEvent::MonitorSnapshot { request: r, .. } if *r == request), 30).await {
            DbEvent::MonitorSnapshot { result, .. } => result,
            _ => unreachable!(),
        }
    }

    /// The whole text of the statement `row` shows.
    async fn text(&mut self, row: &SessionRow, seen: Timestamp) -> Result<FullText, DbError> {
        let start = row.query.as_ref().map(|q| q.text.clone()).unwrap_or_default();
        self.ask(TextAsk {
            session: row.key,
            query_started: row.query_started,
            start,
            seen,
            stamp: row.statement.clone(),
        })
        .await
    }

    async fn ask(&mut self, ask: TextAsk) -> Result<FullText, DbError> {
        self.next += 1;
        let request = self.next;
        self.session.send(DbCommand::MonitorQueryText { request, ask });
        match self.wait(|e| matches!(e, DbEvent::MonitorQueryText { request: r, .. } if *r == request), 30).await {
            DbEvent::MonitorQueryText { result, .. } => result,
            _ => unreachable!(),
        }
    }

    fn send(&mut self, sql: &str) -> u64 {
        self.next += 1;
        let id = self.next;
        let statements = vec![sql.to_string()];
        self.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements,
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        });
        id
    }

    async fn answer(&mut self, id: u64) -> Result<(), String> {
        let ev = self
            .wait(
                |e| matches!(e, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id),
                60,
            )
            .await;
        match ev {
            DbEvent::Failed { error, .. } => Err(format!("{error:?}")),
            _ => Ok(()),
        }
    }

    async fn run(&mut self, sql: &str) {
        let id = self.send(sql);
        self.answer(id).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
}

/// A plain client connection to look at the server from the side and clean up.
async fn side(url: &str) -> mysql_async::Conn {
    let opts = mysql_async::Opts::from_url(url).expect("a mysql:// URL");
    mysql_async::Conn::new(mysql_async::OptsBuilder::from_opts(opts).prefer_socket(false)).await.expect("side")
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

/// A test of what MariaDB does not offer says so on stderr, with why.
fn not_on_mariadb(test: &str, reason: &str) {
    let _ = writeln!(std::io::stderr(), "MARIADB {test}: {reason}");
}

/// Why a test of MySQL's monitor does not run on MariaDB.
const MYSQL_READS: &str = "it checks MySQL's own reads (performance_schema.processlist, data_lock_waits, \
                           the MySQL-only grants); MariaDB's monitor is checked by the mariadb_monitor tests";

/// On MariaDB: says so on stderr, with why, and gives true; false on MySQL. A test of what only
/// MySQL's monitor reads stops there.
async fn refuses_monitor(url: &str, test: &str, _read_only: bool) -> bool {
    if !mariadb(url).await {
        return false;
    }
    not_on_mariadb(test, MYSQL_READS);
    true
}

/// A monitor session on MariaDB (`read_only` as the profile says): its format.
async fn mariadb_monitor(url: &str, tag: &str, read_only: bool) -> (Conn, MariaDbMonitor) {
    let opts = ConnectOptions::new(500, SessionRole::Monitor, tag).read_only(read_only);
    let mut c = Conn::open_with(url, SessionRole::Monitor, opts).await;
    match c.wait(|e| matches!(e, DbEvent::Monitor(_)), 20).await {
        DbEvent::Monitor(Ok(MonitorFormat::MariaDb(m))) => (c, m),
        other => panic!("probe: {other:?}"),
    }
}

/// On MariaDB, as an account with every privilege: the probe reads MariaDB; a tick reads the
/// server's line by name, the counters and the sessions (the monitor's own marked), under
/// `max_statement_time`; a row held in an open transaction and an update waiting for it are read
/// as a row lock wait naming its holder; a replication connection to no source is read by its
/// name with its error; the account without `PROCESS` is told what it cannot see. Nothing to
/// check on MySQL.
#[tokio::test(flavor = "multi_thread")]
async fn mariadb_monitor_reads_the_server_sessions_and_lock_waits() {
    let test = "mariadb_monitor_reads_the_server_sessions_and_lock_waits";
    let Some((url, admin_url)) = urls(test) else { return };
    if !mariadb(&url).await {
        return;
    }
    let pid = std::process::id();
    let (table, user) = (format!("shop.zz_it_mdb_{pid}"), format!("zz_it_mdb_u_{pid}"));
    let mut admin = side(&admin_url).await;
    let _drop_table = Cleanup { url: admin_url.clone(), sql: format!("DROP TABLE IF EXISTS {table}") };
    let _drop_user = Cleanup { url: admin_url.clone(), sql: format!("DROP USER IF EXISTS '{user}'@'%'") };
    admin.query_drop(format!("CREATE TABLE {table} (id INT PRIMARY KEY, v INT) ENGINE=InnoDB")).await.unwrap();
    admin.query_drop(format!("INSERT INTO {table} VALUES (1, 0)")).await.unwrap();
    admin.query_drop(format!("CREATE USER '{user}'@'%' IDENTIFIED BY 'zz-pass'")).await.unwrap();

    let (mut mon, m) = mariadb_monitor(&admin_url, &format!("mdb{pid}"), false).await;
    assert!(m.version >= 100600 && m.process == Readable::Yes && m.innodb_trx == Readable::Yes, "{m:?}");
    // A statement's whole text asked before any tick: under MariaDB's own limit.
    let ask = TextAsk {
        session: SessionKey { id: i64::from(u32::MAX), started: None },
        query_started: None,
        start: String::new(),
        seen: Timestamp(0),
        stamp: Some(StatementStamp::MySqlEvent { thread_id: 1, event_id: 1 }),
    };
    assert_eq!(mon.ask(ask).await, Ok(FullText::Gone));
    let all = Want {
        sessions: Some(SessionsWanted { idle: true }),
        locks: true,
        server: true,
        limit: Duration::from_secs(5),
    };
    let s = mon.tick(all).await.expect("tick");
    let server = s.server.as_ref().expect("the server");
    assert!(
        server.version.contains("MariaDB") && server.started.is_some() && server.max_connections.is_some(),
        "{server:?}"
    );
    let sessions = s.sessions.as_ref().expect("sessions");
    assert!(sessions.rows.iter().any(|r| r.monitor), "the monitor's own session is marked");
    assert!(s.locks.as_ref().is_some_and(|l| l.waits.is_empty()), "{:?}", s.locks);

    let mut holder = side(&admin_url).await;
    let holder_id: i64 = holder.query_first("SELECT CONNECTION_ID()").await.unwrap().unwrap();
    holder.query_drop("BEGIN").await.unwrap();
    holder.query_drop(format!("UPDATE {table} SET v = 1 WHERE id = 1")).await.unwrap();
    let mut waiter = side(&admin_url).await;
    let waiter_id: i64 = waiter.query_first("SELECT CONNECTION_ID()").await.unwrap().unwrap();
    waiter.query_drop("SET innodb_lock_wait_timeout = 20").await.unwrap();
    let update = format!("UPDATE {table} SET v = 2 WHERE id = 1");
    let waiting = tokio::spawn(async move {
        let r = waiter.query_drop(update).await;
        let _ = waiter.query_drop("ROLLBACK").await;
        let _ = waiter.disconnect().await;
        r
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let wait = loop {
        let s = mon.tick(all).await.expect("tick");
        if let Some(w) = s.locks.as_ref().and_then(|l| l.waits_of(waiter_id).next().cloned()) {
            break w;
        }
        assert!(Instant::now() < deadline, "no wait of {waiter_id}: {:?}", s.locks);
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(wait.holders.iter().map(|h| h.holder.clone()).collect::<Vec<_>>(), [Holder::Session(holder_id)]);
    holder.query_drop("ROLLBACK").await.unwrap();
    let _ = holder.disconnect().await;
    waiting.await.unwrap().expect("the update went on once the row was free");

    // A replication connection of its own to a source that refuses it (no source exists): read
    // by its name, its receiver not running, its error said; removed when the test ends.
    let channel = format!("zz_it_mdb_{pid}");
    // Dropped in reverse: stopped first, then removed.
    let _reset_channel = Cleanup { url: admin_url.clone(), sql: format!("RESET SLAVE '{channel}' ALL") };
    let _stop_channel = Cleanup { url: admin_url.clone(), sql: format!("STOP SLAVE '{channel}'") };
    admin
        .query_drop(format!(
            "CHANGE MASTER '{channel}' TO MASTER_HOST = '127.0.0.1', MASTER_PORT = 1, MASTER_USER = 'zz_none', \
             MASTER_CONNECT_RETRY = 60"
        ))
        .await
        .unwrap();
    admin.query_drop(format!("START SLAVE '{channel}'")).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let upstream = loop {
        let r = mon.replication().await.expect("replication");
        let c = r.upstream.unwrap_or_default().into_iter().find(|c| c.channel.as_deref() == Some(channel.as_str()));
        if let Some(c) = c.filter(|c| !c.errors.is_empty()) {
            assert!(r.hidden.iter().any(|h| h.part == Part::ReplicationTimes && h.need == Need::NotReported));
            break c;
        }
        assert!(Instant::now() < deadline, "no error on {channel} yet");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(upstream.source.as_deref(), Some("127.0.0.1:1"));
    assert_ne!(upstream.receiver, Running::Yes);

    // The account without `PROCESS`: its own sessions only, and the lock waits not read.
    let plain = as_user(&url, &user, "zz-pass");
    let (mut mon_u, u) = mariadb_monitor(&plain, &format!("mdbu{pid}"), false).await;
    assert_eq!((u.process, u.innodb_trx), (Readable::Unknown, Readable::Refused));
    let s = mon_u.tick(all).await.expect("tick");
    assert!(
        s.hidden.iter().any(|h| h.part == Part::OtherSessions && h.need == Need::Grant("PROCESS")),
        "{:?}",
        s.hidden
    );
    assert!(
        s.hidden.iter().any(|h| h.part == Part::RowLockWaits && h.need == Need::Grant("PROCESS")),
        "{:?}",
        s.hidden
    );
    let _ = admin.disconnect().await;
}

/// On MariaDB with the performance schema on, as an account with every privilege: a cancel
/// stops only the statement of a session the test opened as its own zz_ account (the session
/// goes on), and an end ends it; a read-only profile sends nothing. The only sessions acted on
/// are the test's own. Nothing to check on MySQL.
#[tokio::test(flavor = "multi_thread")]
async fn mariadb_monitor_cancels_and_ends_its_own_test_session() {
    let test = "mariadb_monitor_cancels_and_ends_its_own_test_session";
    let Some((url, admin_url)) = urls(test) else { return };
    if !mariadb(&url).await {
        return;
    }
    let pid = std::process::id();
    let user = format!("zz_it_mdbk_{pid}");
    let mut admin = side(&admin_url).await;
    let _drop_user = Cleanup { url: admin_url.clone(), sql: format!("DROP USER IF EXISTS '{user}'@'%'") };
    admin.query_drop(format!("CREATE USER '{user}'@'%' IDENTIFIED BY 'zz-pass'")).await.unwrap();
    let ps: Option<String> = admin.query_first("SELECT @@performance_schema").await.unwrap();
    let (mut mon, m) = mariadb_monitor(&admin_url, &format!("mdbk{pid}"), false).await;
    let format = MonitorFormat::MariaDb(m.clone());
    if ps.as_deref() != Some("1") || m.unconfirmed {
        // As MariaDB ships: nothing is offered nor sent.
        let mut other = side(&as_user(&url, &user, "zz-pass")).await;
        let id: i64 = other.query_first("SELECT CONNECTION_ID()").await.unwrap().expect("an id");
        let row = mon.row_when(id, |_| true).await;
        let target =
            ActionTarget { key: row.key, user: row.user.clone(), thread: row.thread, stamp: row.statement.clone() };
        assert!(matches!(action::decide(&format, &row, false, ActionKind::Terminate), Decision::Refuse(_)));
        let outcome = mon.act(ActionKind::Terminate, &target).await;
        assert!(matches!(outcome, ActionOutcome::NotSent(_)), "{outcome:?}");
        let alive: Option<i64> = other.query_first("SELECT 1").await.expect("the session goes on");
        assert_eq!(alive, Some(1));
        let _ = other.disconnect().await;
        not_on_mariadb(test, "the performance schema is off: no action is offered or sent");
        return;
    }
    let target_url = as_user(&url, &user, "zz-pass");
    let mut other = side(&target_url).await;
    let id: i64 = other.query_first("SELECT CONNECTION_ID()").await.unwrap().expect("an id");
    let sleeping = tokio::spawn(async move {
        let r: Result<Option<i64>, _> = other.query_first("SELECT SLEEP(30)").await;
        (other, r)
    });
    let row = mon.sleeping(id).await;
    assert_eq!(row.user.as_deref(), Some(user.as_str()), "only the test's own session");
    assert!(matches!(action::decide(&format, &row, false, ActionKind::Cancel), Decision::Offer(_)));
    let target = action::target(&format, &row).expect("a target");
    let started = Instant::now();
    assert_eq!(mon.act(ActionKind::Cancel, &target).await, ActionOutcome::Acknowledged { via: Via::Standard });
    let (mut other, _) = sleeping.await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(20), "the statement was stopped");
    let alive: Option<i64> = other.query_first("SELECT 1").await.expect("the session goes on");
    assert_eq!(alive, Some(1));

    // A read-only profile: nothing is sent.
    let (mut read_only, _) = mariadb_monitor(&admin_url, &format!("mdbr{pid}"), true).await;
    let row = read_only.row_when(id, |_| true).await;
    let target = action::target(&format, &row).expect("a target");
    assert_eq!(read_only.act(ActionKind::Terminate, &target).await, ActionOutcome::NotSent(NotSent::ReadOnly));
    let alive: Option<i64> = other.query_first("SELECT 1").await.expect("the session goes on");
    assert_eq!(alive, Some(1));

    let row = mon.row_when(id, |_| true).await;
    let target = action::target(&format, &row).expect("a target");
    assert_eq!(mon.act(ActionKind::Terminate, &target).await, ActionOutcome::Acknowledged { via: Via::Standard });
    assert!(other.query_first::<i64, _>("SELECT 1").await.is_err(), "the session was ended");
    let _ = admin.disconnect().await;
}

/// The server error code of `r`, if it failed with one.
fn server_code<T>(r: &Result<T, mysql_async::Error>) -> Option<u16> {
    match r {
        Err(mysql_async::Error::Server(e)) => Some(e.code),
        _ => None,
    }
}

/// What a MariaDB monitor will read, on the servers CI runs (11.4 and 10.11): InnoDB's lock
/// tables `information_schema.INNODB_LOCKS` and `INNODB_LOCK_WAITS` exist, an account with
/// `PROCESS` reads them and one without is refused (1227); `SET STATEMENT max_statement_time`
/// bounds `SHOW GLOBAL VARIABLES` and `SHOW GLOBAL STATUS` (1969 under a limit too short for
/// them). Only reads; says what it found on stderr. Nothing to check on MySQL.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_mariadb_monitor_reads_is_there() {
    let test = "what_a_mariadb_monitor_reads_is_there";
    let Some((url, admin_url)) = urls(test) else { return };
    if !mariadb(&url).await {
        return;
    }
    let mut admin = side(&admin_url).await;
    let version: String = admin.query_first("SELECT VERSION()").await.unwrap().expect("a version");
    let tables: Vec<String> = admin
        .query(
            "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = 'information_schema' \
             AND TABLE_NAME IN ('INNODB_LOCKS', 'INNODB_LOCK_WAITS') ORDER BY TABLE_NAME",
        )
        .await
        .unwrap();
    assert_eq!(tables, ["INNODB_LOCKS", "INNODB_LOCK_WAITS"], "{version}");
    let mut plain = side(&url).await;
    for table in ["INNODB_LOCKS", "INNODB_LOCK_WAITS"] {
        let sql = format!("SELECT COUNT(*) FROM information_schema.{table}");
        let read: Option<i64> = admin.query_first(&sql).await.unwrap_or_else(|e| panic!("{version} {table}: {e}"));
        assert!(read.is_some(), "{version} {table}");
        let refused = plain.query_first::<i64, _>(&sql).await;
        assert_eq!(server_code(&refused), Some(1227), "{version} {table} without PROCESS: {refused:?}");
    }
    for show in ["SHOW GLOBAL VARIABLES", "SHOW GLOBAL STATUS"] {
        let sql = format!("SET STATEMENT max_statement_time = 0.000001 FOR {show}");
        let mut codes = Vec::new();
        for _ in 0..5 {
            let r = admin.query::<mysql_async::Row, _>(&sql).await;
            codes.push(server_code(&r));
            if server_code(&r) == Some(1969) {
                break;
            }
        }
        assert_eq!(codes.last(), Some(&Some(1969)), "{version} {show}: {codes:?}");
    }
    let _ = plain.disconnect().await;
    let _ = admin.disconnect().await;
    let _ = writeln!(
        std::io::stderr(),
        "MARIADB {test}: {version}: INNODB_LOCKS and INNODB_LOCK_WAITS read with PROCESS, refused (1227) \
         without; max_statement_time bounds SHOW GLOBAL VARIABLES and SHOW GLOBAL STATUS (1969)"
    );
}

/// The connection id of the one session whose `program_name` is `program`.
async fn id_of(admin: &mut mysql_async::Conn, program: &str) -> i64 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ids: Vec<i64> = admin
            .exec(
                "SELECT PROCESSLIST_ID FROM performance_schema.session_connect_attrs \
                 WHERE ATTR_NAME = 'program_name' AND ATTR_VALUE = ?",
                (program,),
            )
            .await
            .expect("session_connect_attrs reads");
        if let [id] = ids[..] {
            return id;
        }
        assert!(Instant::now() < deadline, "sessions of {program}: {ids:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Drops what a test made when it ends, on a connection of its own, also when it fails.
struct Cleanup {
    url: String,
    sql: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let (url, sql) = (self.url.clone(), self.sql.clone());
        let done = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            rt.block_on(async move {
                let mut c = side(&url).await;
                c.query_drop(sql).await.map_err(|e| e.to_string())
            })
        })
        .join();
        if !matches!(done, Ok(Ok(()))) {
            let _ = writeln!(std::io::stderr(), "warning: {}: {done:?}", self.sql);
        }
    }
}

fn row(snapshot: &Snapshot, id: i64) -> &SessionRow {
    let list = snapshot.sessions.as_ref().expect("sessions were asked for");
    list.rows.iter().find(|r| r.key.id == id).unwrap_or_else(|| panic!("no session {id} in {:?}", list.rows))
}

/// Seen by an account with `PROCESS`: a transaction holding a row is idle in transaction since
/// its start, the update waiting for the row waits for a row lock, the `ALTER TABLE` behind the
/// transaction for the table's metadata lock; the monitor's own session is marked; each tick
/// counts the statements it sent.
#[tokio::test(flavor = "multi_thread")]
async fn sessions_show_row_and_metadata_lock_waits() {
    let test = "sessions_show_row_and_metadata_lock_waits";
    let Some((url, admin_url)) = urls(test) else { return };
    if refuses_monitor(&url, "sessions_show_row_and_metadata_lock_waits", false).await {
        return;
    }
    let pid = std::process::id();
    let table = format!("zz_it_mon_{pid}");
    let myisam = format!("zz_it_mon_m_{pid}");
    let _drop = Cleanup { url: url.clone(), sql: format!("DROP TABLE IF EXISTS {table}, {myisam}") };
    let tag = format!("mon{pid}");
    let mut first = side(&url).await;
    first.query_drop(format!("DROP TABLE IF EXISTS {table}, {myisam}")).await.expect("start drop");
    first.disconnect().await.expect("disconnect");
    let mut holder = Conn::open(&url, SessionRole::Query, &format!("{tag}h")).await;
    holder.run(&format!("CREATE TABLE {table} (id INT PRIMARY KEY, v INT) ENGINE=InnoDB")).await;
    holder.run(&format!("INSERT INTO {table} VALUES (1, 0)")).await;
    holder.run(&format!("CREATE TABLE {myisam} (id INT) ENGINE=MyISAM")).await;
    // A transaction that read only a MyISAM table: no InnoDB transaction, its locks held.
    let mut reader = Conn::open(&url, SessionRole::Query, &format!("{tag}r")).await;
    reader.run("BEGIN").await;
    reader.run(&format!("SELECT COUNT(*) FROM {myisam}")).await;
    holder.run("BEGIN").await;
    holder.run(&format!("UPDATE {table} SET v = v + 1 WHERE id = 1")).await;
    let mut waiter = Conn::open(&url, SessionRole::Query, &format!("{tag}w")).await;
    waiter.run("SET SESSION innodb_lock_wait_timeout = 30").await;
    let waiting = waiter.send(&format!("UPDATE {table} SET v = v + 10 WHERE id = 1"));
    let mut alter = Conn::open(&url, SessionRole::Query, &format!("{tag}a")).await;
    alter.run("SET SESSION lock_wait_timeout = 30").await;
    let altering = alter.send(&format!("ALTER TABLE {table} ADD COLUMN x INT"));

    let mut admin = side(&admin_url).await;
    let (h, w, a) = (
        id_of(&mut admin, &format!("datarig-q-{tag}h")).await,
        id_of(&mut admin, &format!("datarig-q-{tag}w")).await,
        id_of(&mut admin, &format!("datarig-q-{tag}a")).await,
    );
    let r = id_of(&mut admin, &format!("datarig-q-{tag}r")).await;
    let (mut monitor, my) = Conn::monitor(&admin_url, &tag).await;
    assert_eq!((my.process, my.innodb_trx, my.metadata_locks), (Readable::Yes, Readable::Yes, Readable::Yes), "{my:?}");
    let deadline = Instant::now() + Duration::from_secs(10);
    let snapshot = loop {
        let s = monitor.tick(TICK).await.expect("tick");
        if (row(&s, w).waits_for_lock() && row(&s, a).waits_for_lock()) || Instant::now() > deadline {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let holder_row = row(&snapshot, h);
    assert_eq!(holder_row.state, SessionState::IdleInTx);
    assert!(matches!(holder_row.tx, Tx::Since(_)));
    assert_eq!(row(&snapshot, w).wait, Some(Wait { class: WaitClass::Lock, name: "row lock".into() }));
    assert_eq!(row(&snapshot, a).wait, Some(Wait { class: WaitClass::Lock, name: "table metadata lock".into() }));
    let reader_row = row(&snapshot, r);
    assert_eq!((&reader_row.state, reader_row.tx), (&SessionState::IdleInTx, Tx::Open));
    // Kept when idle sessions are left out: it holds locks.
    let busy = monitor.tick(Want { sessions: Some(SessionsWanted { idle: false }), ..TICK }).await.expect("tick");
    assert!(busy.sessions.as_ref().unwrap().idle_left_out);
    row(&busy, r);
    row(&busy, h);
    let own: Vec<_> = snapshot.sessions.as_ref().unwrap().rows.iter().filter(|r| r.monitor).collect();
    assert_eq!(own.len(), 1);
    assert!(snapshot.hidden.is_empty(), "{:?}", snapshot.hidden);
    assert!(snapshot.server.as_ref().is_some_and(|s| !s.version.is_empty()));

    // Counters only: the clock and the status, two statements of ours.
    let counted = snapshot.sample.own.statements;
    let only = monitor.tick(Want { sessions: None, server: false, ..TICK }).await.expect("tick");
    assert_eq!(
        only.sample.own.statements,
        counted + 2 + 1 + 2 + (2 + 1 + 2),
        "sessions and server info of the tick, the whole next tick, then two"
    );

    // The Locks view's read: the row lock wait names its blocker; the ALTER's metadata lock
    // request is paired with the incompatible locks the two transactions on the table hold.
    let locked = monitor
        .tick(Want { sessions: Some(SessionsWanted { idle: false }), locks: true, server: false, ..TICK })
        .await
        .expect("tick");
    let lock_list = locked.locks.as_ref().expect("the locks were asked for");
    assert!(locked.hidden.is_empty(), "{:?}", locked.hidden);
    let row_wait = lock_list.waits_of(w).next().unwrap_or_else(|| panic!("{lock_list:?}"));
    assert_eq!(row_wait.object.kind, "RECORD");
    assert!(row_wait.holders.iter().any(|x| x.holder == Holder::Session(h) && x.blame == Blame::Proven));
    let mdl = lock_list.waits_of(a).find(|x| x.object.kind == "TABLE").unwrap_or_else(|| panic!("{lock_list:?}"));
    assert_eq!(mdl.mode, "EXCLUSIVE");
    let holders: Vec<&Holder> =
        mdl.holders.iter().filter(|x| x.blame == Blame::Incompatible).map(|x| &x.holder).collect();
    assert!(holders.contains(&&Holder::Session(h)) && holders.contains(&&Holder::Session(w)), "{mdl:?}");
    let tree = Tree::build(&locks::edges(locked.sessions.as_ref(), Some(lock_list), true));
    let line =
        |id: i64| tree.lines.iter().find(|l| l.node == Holder::Session(id)).unwrap_or_else(|| panic!("{tree:?}"));
    assert_eq!(line(h).depth, 0);
    assert!(line(w).depth >= 1 && line(a).depth >= 1, "{tree:?}");

    holder.run("ROLLBACK").await;
    reader.run("ROLLBACK").await;
    waiter.answer(waiting).await.expect("the waiter goes on once the holder is gone");
    alter.answer(altering).await.expect("the ALTER goes on once the transactions end");
}

/// An account without `PROCESS` sees only its own sessions and no transaction state, and the
/// monitor says which privilege would show them; granted `PROCESS` it sees every session, and
/// with `SELECT` on `performance_schema` too, every transaction.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_account_cannot_see_names_the_privilege() {
    let test = "what_an_account_cannot_see_names_the_privilege";
    let Some((url, admin_url)) = urls(test) else { return };
    if refuses_monitor(&url, "what_an_account_cannot_see_names_the_privilege", false).await {
        return;
    }
    let pid = std::process::id();
    let user = format!("zz_it_mon_u_{pid}");
    let password = format!("zz-{pid}");
    let _drop = Cleanup { url: admin_url.clone(), sql: format!("DROP USER IF EXISTS '{user}'@'%'") };
    let mut admin = side(&admin_url).await;
    admin.query_drop(format!("DROP USER IF EXISTS '{user}'@'%'")).await.expect("start drop");
    admin.query_drop(format!("CREATE USER '{user}'@'%' IDENTIFIED BY '{password}'")).await.expect("user");

    let (mut monitor, my) = Conn::monitor(&as_user(&url, &user, &password), &format!("monu{pid}")).await;
    assert_eq!(
        (my.process, my.innodb_trx, my.metadata_locks),
        (Readable::Unknown, Readable::Refused, Readable::Refused),
        "{my:?}"
    );
    let s = monitor.tick(TICK).await.expect("tick");
    assert_eq!(
        s.hidden,
        [
            Hidden { part: Part::OtherSessions, need: Need::Grant("PROCESS") },
            Hidden { part: Part::TransactionState, need: Need::Grant("PROCESS") },
        ]
    );
    let list = s.sessions.as_ref().unwrap();
    assert!(list.rows.iter().all(|r| r.user.as_deref() == Some(user.as_str())), "{:?}", list.rows);
    assert!(list.rows.iter().all(|r| r.tx == Tx::Unknown));
    // The lock tables are refused: said, never an empty list of waits. The row lock waits are
    // read only on a version with the fix (else that version is said first) and where the
    // session's facts confirm the server (its version, and a direct connection, which an account
    // that cannot read the marker may not confirm): said as refused then, and as not confirmed
    // otherwise.
    let s = monitor.tick(Want { locks: true, server: false, ..TICK }).await.expect("tick");
    let grant = Need::Grant("SELECT on performance_schema");
    let row = if !my.lock_waits_fixed() {
        Need::Version(datarig_core::monitor::format::LOCK_WAITS_FROM)
    } else if my.version_confirmed {
        grant.clone()
    } else {
        Need::Unconfirmed
    };
    eprintln!("{test}: row lock waits of the unprivileged account: {row:?}");
    assert!(s.hidden.contains(&Hidden { part: Part::RowLockWaits, need: row }), "{:?}", s.hidden);
    assert!(s.hidden.contains(&Hidden { part: Part::MetadataLockWaits, need: grant }), "{:?}", s.hidden);
    drop(monitor);

    admin.query_drop(format!("GRANT PROCESS ON *.* TO '{user}'@'%'")).await.expect("grant");
    let (mut monitor, my) = Conn::monitor(&as_user(&url, &user, &password), &format!("monp{pid}")).await;
    assert_eq!(
        (my.process, my.innodb_trx, my.metadata_locks),
        (Readable::Yes, Readable::Yes, Readable::Refused),
        "{my:?}"
    );
    let s = monitor.tick(TICK).await.expect("tick");
    // Every session now; whether an idle one without an InnoDB transaction holds locks still
    // needs the metadata lock table.
    assert_eq!(s.hidden, [Hidden { part: Part::TransactionState, need: Need::Grant("SELECT on performance_schema") }]);
    assert!(s.sessions.as_ref().unwrap().rows.iter().any(|r| r.user.as_deref() != Some(user.as_str())));
    drop(monitor);

    admin.query_drop(format!("GRANT SELECT ON performance_schema.* TO '{user}'@'%'")).await.expect("grant");
    let (mut monitor, my) = Conn::monitor(&as_user(&url, &user, &password), &format!("monl{pid}")).await;
    assert_eq!(my.metadata_locks, Readable::Yes, "{my:?}");
    assert!(monitor.tick(TICK).await.expect("tick").hidden.is_empty());
}

/// A statement's whole text is read while the statement event the list showed runs (the text
/// past the list's start too); once it ended the read says the session runs another statement
/// or none, and once the session has ended, that it is gone. A later statement that begins
/// alike and seems to have started when the listed one did (the session set its clock back with
/// `SET timestamp`, which MySQL's `TIME` follows) is never given as the one listed. The same on
/// MariaDB with the performance schema's statement events.
#[tokio::test(flavor = "multi_thread")]
async fn a_statements_whole_text_is_read_only_while_its_event_runs() {
    let test = "a_statements_whole_text_is_read_only_while_its_event_runs";
    let Some((url, admin_url)) = urls(test) else { return };
    let maria = mariadb(&url).await;
    let pid = std::process::id();
    let tag = format!("mont{pid}");
    let mut runner = side(&url).await;
    let runner_id: i64 = runner.query_first("SELECT CONNECTION_ID()").await.unwrap().expect("an id");
    let marker = format!("t{pid}");
    let pad = "x".repeat(QUERY_CHARS);
    let sql = |tail: &str| format!("SELECT '{marker}' AS m, SLEEP(9) AS s, '{pad}' AS pad, '{tail}' AS e");
    let first = sql("the first");
    let running = {
        let first = first.clone();
        tokio::spawn(async move { runner.query_drop(first).await.map(|_| runner) })
    };
    // An account that may read the statement events (the test account may not: see below).
    let open = async |url: &str, tag: &str| match maria {
        true => mariadb_monitor(url, tag, false).await.0,
        false => Conn::monitor(url, tag).await.0,
    };
    let mut monitor = open(&admin_url, &tag).await;
    // The runner's statement, listed once it has run long enough to be told apart by its start.
    let listed = async |monitor: &mut Conn, other_than: Option<&SessionRow>| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let s = monitor.tick(TICK).await.expect("tick");
            let list = s.sessions.as_ref().expect("sessions were asked for");
            let found = list.rows.iter().find(|r| {
                r.key.id == runner_id
                    && r.query.as_ref().is_some_and(|q| q.text.contains(&marker))
                    && other_than.is_none_or(|o| o.statement != r.statement)
            });
            if let Some(row) = found
                && row.query_started.is_some_and(|q| list.time.0 - q.0 >= 6_000_000)
            {
                break (row.clone(), list.time);
            }
            assert!(Instant::now() < deadline, "the statement is not listed long enough: {:?}", list.rows);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let (row, seen) = listed(&mut monitor, None).await;
    assert!(matches!(row.statement, Some(StatementStamp::MySqlEvent { .. })), "{row:?}");
    let shown = row.query.clone().expect("the statement is listed");
    assert!(shown.shortened && shown.text.chars().count() == QUERY_CHARS, "{shown:?}");
    match monitor.text(&row, seen).await.expect("read") {
        FullText::Text { text } => {
            assert_eq!((text.text.as_str(), text.shortened), (first.as_str(), false));
        }
        other => panic!("{other:?}"),
    }
    // Without `SELECT` on the performance schema the list names no statement event: the whole
    // text is not read, and the details are told what would show it.
    let mut blind = open(&url, &format!("monb{pid}")).await;
    let s = blind.tick(TICK).await.expect("tick");
    let weak = s.sessions.as_ref().and_then(|l| l.rows.iter().find(|r| r.key.id == runner_id)).cloned();
    let weak = weak.expect("the account's own session is listed");
    assert!(weak.statement.as_ref().is_some_and(StatementStamp::weak), "{weak:?}");
    let need = Some(Need::Grant("SELECT on performance_schema"));
    assert_eq!(blind.text(&weak, s.sessions.as_ref().unwrap().time).await, Ok(FullText::Unknown(need)));
    drop(blind);
    let mut runner = running.await.unwrap().expect("the statement ends");
    assert_eq!(monitor.text(&row, seen).await, Ok(FullText::Moved), "no statement now");

    // A later statement, its start set back to the listed one's: the same session, the same
    // beginning, a start the server tells as the same.
    let started = row.query_started.expect("a start").0 / 1_000_000;
    runner.query_drop(format!("SET timestamp = {started}")).await.unwrap();
    let second = sql("the second");
    let running = tokio::spawn(async move { runner.query_drop(second).await.map(|_| runner) });
    let (later, _) = listed(&mut monitor, Some(&row)).await;
    // MySQL's `TIME` follows the session's clock; MariaDB's does not.
    let apart = (later.query_started.unwrap().0 - row.query_started.unwrap().0).abs();
    assert!(maria || apart < 2_000_000, "the later one seems to have started then: {later:?}");
    assert_eq!(monitor.text(&row, seen).await, Ok(FullText::Moved), "never the later statement's text");
    let runner = running.await.unwrap().expect("the statement ends");
    drop(runner);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match monitor.text(&row, seen).await.expect("read") {
            FullText::Gone => break,
            other => assert!(Instant::now() < deadline, "still {other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Inside a stored program the process list shows the statement the program runs now, while the
/// running top-level statement event stays the `CALL`: the program's second statement, which
/// begins as its first, is never given as the first one's whole text (nor is the first's: the
/// text read is not the event's own).
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_programs_statements_are_never_given_as_its_calls_text() {
    let test = "a_stored_programs_statements_are_never_given_as_its_calls_text";
    let Some((url, admin_url)) = urls(test) else { return };
    let maria = mariadb(&url).await;
    let pid = std::process::id();
    let db = format!("zz_it_monp_{pid}");
    let marker = format!("p{pid}");
    let pad = "x".repeat(QUERY_CHARS);
    let mut admin = side(&admin_url).await;
    let _drop = Cleanup { url: admin_url.clone(), sql: format!("DROP DATABASE IF EXISTS {db}") };
    admin.query_drop(format!("CREATE DATABASE {db}")).await.unwrap();
    admin
        .query_drop(format!(
            "CREATE PROCEDURE {db}.p() BEGIN \
             SELECT '{marker}' AS m, SLEEP(5) AS s, '{pad}' AS pad, 'the first' AS e; \
             SELECT '{marker}' AS m, SLEEP(5) AS s, '{pad}' AS pad, 'the second' AS e; END"
        ))
        .await
        .unwrap();
    let mut runner = side(&admin_url).await;
    let runner_id: i64 = runner.query_first("SELECT CONNECTION_ID()").await.unwrap().expect("an id");
    let call = format!("CALL {db}.p()");
    let running = tokio::spawn(async move { runner.query_drop(call).await.map(|_| runner) });
    let mut monitor = match maria {
        true => mariadb_monitor(&admin_url, &format!("monp{pid}"), false).await.0,
        false => Conn::monitor(&admin_url, &format!("monp{pid}")).await.0,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let (row, seen) = loop {
        let s = monitor.tick(TICK).await.expect("tick");
        let list = s.sessions.as_ref().expect("sessions were asked for");
        let found = list
            .rows
            .iter()
            .find(|r| r.key.id == runner_id && r.query.as_ref().is_some_and(|q| q.text.contains(&marker)));
        if let Some(row) = found {
            break (row.clone(), list.time);
        }
        assert!(Instant::now() < deadline, "the program's statement is not listed: {:?}", list.rows);
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(matches!(row.statement, Some(StatementStamp::MySqlEvent { .. })), "the CALL's event: {row:?}");
    // The first statement of the program, then the second, under the same event.
    assert_eq!(monitor.text(&row, seen).await, Ok(FullText::Unknown(None)), "not the event's own text");
    let mut admin = side(&admin_url).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let info: Option<String> = admin
            .query_first(format!("SELECT INFO FROM information_schema.PROCESSLIST WHERE ID = {runner_id}"))
            .await
            .unwrap()
            .flatten();
        if info.is_some_and(|i| i.contains("the second")) {
            break;
        }
        assert!(Instant::now() < deadline, "the second statement does not run");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    match monitor.text(&row, seen).await {
        Ok(FullText::Text { text }) => panic!("another statement's text: {}", text.text),
        other => assert_eq!(other, Ok(FullText::Unknown(None))),
    }
    running.await.unwrap().expect("the program ends");
}

/// The monitor session runs nothing but its own reads, and the other sessions answer a tick
/// sent to them, so nothing waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_monitor_session_reads_ticks() {
    let Some((url, _)) = urls("only_the_monitor_session_reads_ticks") else { return };
    if refuses_monitor(&url, "only_the_monitor_session_reads_ticks", false).await {
        return;
    }
    let pid = std::process::id();
    let (mut monitor, _) = Conn::monitor(&url, &format!("monx{pid}")).await;
    let id = monitor.send("SELECT 1");
    assert_eq!(monitor.answer(id).await, Err(format!("{:?}", DbError::NotSupported)));
    monitor.tick(TICK).await.expect("still reads");
    let mut query = Conn::open(&url, SessionRole::Query, &format!("monq{pid}")).await;
    assert_eq!(query.tick(TICK).await, Err(DbError::NotSupported));
    query.run("SELECT 1").await;
    let ask = TextAsk {
        session: SessionKey { id: 1, started: None },
        query_started: None,
        start: String::new(),
        seen: Timestamp(0),
        stamp: None,
    };
    assert_eq!(query.ask(ask.clone()).await, Err(DbError::NotSupported));
    let mut meta = Conn::open(&url, SessionRole::Meta, &format!("monm{pid}")).await;
    assert_eq!(meta.tick(TICK).await, Err(DbError::NotSupported));
    assert_eq!(meta.ask(ask).await, Err(DbError::NotSupported));
}

/// Statements by type count every client's but the monitor's own `SELECT`s, so an idle server
/// reads none; the threads are counted by command from the session list's process list.
#[tokio::test(flavor = "multi_thread")]
async fn statements_by_type_leave_out_our_own_selects() {
    let test = "statements_by_type_leave_out_our_own_selects";
    let Some((url, admin_url)) = urls(test) else { return };
    if refuses_monitor(&url, "statements_by_type_leave_out_our_own_selects", false).await {
        return;
    }
    let pid = std::process::id();
    let table = format!("zz_it_mon_t_{pid}");
    let _drop = Cleanup { url: url.clone(), sql: format!("DROP TABLE IF EXISTS {table}, {table}_b") };
    let (mut monitor, _) = Conn::monitor(&admin_url, &format!("mont{pid}")).await;
    // Our own reads only between two ticks: none (tried again while another client is busy).
    let mut quiet = None;
    for _ in 0..10 {
        let a = monitor.tick(TICK).await.expect("tick");
        let b = monitor.tick(TICK).await.expect("tick");
        assert!(b.sample.own.selects > a.sample.own.selects, "each tick sends SELECTs");
        let r = rate::rate(&a.sample, &b.sample, CounterKind::Selects, &mut Pending::default());
        if r == Some(Rate::PerSecond(0.0)) {
            quiet = r;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert_eq!(quiet, Some(Rate::PerSecond(0.0)), "an idle server reads 0 SELECT/s");
    let mut client = side(&url).await;
    client.query_drop(format!("DROP TABLE IF EXISTS {table}_b, {table}")).await.expect("start drop");
    let before = monitor.tick(TICK).await.expect("tick");
    for sql in [
        format!("CREATE TABLE {table} (id INT PRIMARY KEY, v INT)"),
        format!("CREATE TABLE {table}_b (id INT PRIMARY KEY)"),
        format!("INSERT INTO {table} VALUES (1, 0), (2, 0)"),
        format!("INSERT INTO {table}_b SELECT id FROM {table}"),
        format!("REPLACE INTO {table} VALUES (3, 0)"),
        format!("UPDATE {table} SET v = 1 WHERE id = 1"),
        format!("UPDATE {table} t JOIN {table}_b b ON b.id = t.id SET t.v = 2"),
        format!("DELETE FROM {table} WHERE id = 3"),
        format!("DELETE t FROM {table} t JOIN {table}_b b ON b.id = t.id WHERE t.id = 2"),
        format!("SELECT COUNT(*) FROM {table}"),
    ] {
        client.query_drop(&sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let after = monitor.tick(TICK).await.expect("tick");
    let moved = |k| after.sample.get(k).unwrap() - before.sample.get(k).unwrap();
    // At least ours (another client may add to them).
    assert!(moved(CounterKind::Inserts) >= 3, "INSERT, INSERT ... SELECT, REPLACE: {}", moved(CounterKind::Inserts));
    assert!(moved(CounterKind::Updates) >= 2, "single and multiple table: {}", moved(CounterKind::Updates));
    assert!(moved(CounterKind::Deletes) >= 2, "single and multiple table: {}", moved(CounterKind::Deletes));
    let own = after.sample.own.selects - before.sample.own.selects;
    assert!(moved(CounterKind::Selects) > own, "the other client's SELECT counts");
    let gauge = |k| after.gauges.iter().find(|g| g.kind == k).map(|g| g.value).unwrap_or_else(|| panic!("{k:?}"));
    assert!(gauge(GaugeKind::CommandSleep) >= 1, "the other client's connection sleeps");
    assert!(!after.hidden.iter().any(|h| h.part == Part::OtherSessions), "root sees every thread");
}

/// What an action on `row` carries, as the app makes it.
fn target_of(my: &MySqlMonitor, row: &SessionRow) -> ActionTarget {
    action::target(&MonitorFormat::MySql(my.clone()), row).expect("a MySQL session is always told apart")
}

/// A table of one row: a `SLEEP` read from it is stopped by `KILL QUERY` with an error (alone it
/// would return 1 and no error).
async fn sleep_table(url: &str, table: &str) {
    let mut c = side(url).await;
    c.query_drop(format!("DROP TABLE IF EXISTS {table}")).await.expect("start drop");
    c.query_drop(format!("CREATE TABLE {table} (id INT PRIMARY KEY) ENGINE=InnoDB")).await.expect("table");
    c.query_drop(format!("INSERT INTO {table} VALUES (1)")).await.expect("row");
}

/// `KILL QUERY` goes only to the statement event the row showed: a later event sends nothing;
/// the right one stops the test's own `SLEEP`, and the statement history proves it
/// interrupted. The monitor's own connection is never killed.
#[tokio::test(flavor = "multi_thread")]
async fn kill_query_stops_only_the_statement_the_row_showed() {
    let test = "kill_query_stops_only_the_statement_the_row_showed";
    let Some((url, admin_url)) = urls(test) else { return };
    if refuses_monitor(&url, "kill_query_stops_only_the_statement_the_row_showed", false).await {
        return;
    }
    let pid = std::process::id();
    let table = format!("zz_it_mon_k_{pid}");
    let _drop = Cleanup { url: url.clone(), sql: format!("DROP TABLE IF EXISTS {table}") };
    sleep_table(&url, &table).await;
    let tag = format!("monk{pid}");
    let mut sleeper = Conn::open(&url, SessionRole::Query, &format!("{tag}s")).await;
    let sleeping = sleeper.send(&format!("SELECT SLEEP(60) FROM {table}"));
    let mut admin = side(&admin_url).await;
    let id = id_of(&mut admin, &format!("datarig-q-{tag}s")).await;
    let (mut monitor, my) = Conn::monitor(&admin_url, &tag).await;
    assert_eq!(my.statements, Readable::Yes, "{my:?}");
    let r = monitor.sleeping(id).await;
    let target = target_of(&my, &r);
    let Some(StatementStamp::MySqlEvent { thread_id, event_id }) = target.stamp else { panic!("{target:?}") };

    let later = ActionTarget {
        stamp: Some(StatementStamp::MySqlEvent { thread_id, event_id: event_id + 1 }),
        ..target.clone()
    };
    assert_eq!(
        monitor.act(ActionKind::Cancel, &later).await,
        ActionOutcome::NotSent(NotSent::Stale(Stale::StatementChanged))
    );
    let other_thread = ActionTarget { thread: Some(thread_id + 100_000), ..target.clone() };
    assert_eq!(
        monitor.act(ActionKind::Terminate, &other_thread).await,
        ActionOutcome::NotSent(NotSent::Stale(Stale::SessionReplaced))
    );
    let still = monitor.follow(&target).await;
    assert_eq!(action::confirm(ActionKind::Cancel, &target, &still), Confirmation::StillRunning);

    assert_eq!(monitor.act(ActionKind::Cancel, &target).await, ActionOutcome::Acknowledged { via: Via::Standard });
    // The query session reads the server's 1317 as a cancel.
    let error = sleeper.answer(sleeping).await.expect_err("the statement was stopped");
    assert_eq!(error, "Cancelled");
    // The server ends the statement's event, which writes the history row the follow-up reads,
    // only after it has sent the error: until then the follow-up cannot tell.
    let deadline = Instant::now() + Duration::from_secs(10);
    let after = loop {
        let after = monitor.follow(&target).await;
        if after.interrupted.is_some() || Instant::now() > deadline {
            break after;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(after.interrupted, Some(true), "{after:?}");
    assert_eq!(action::confirm(ActionKind::Cancel, &target, &after), Confirmation::Interrupted);
    sleeper.run("SELECT 1").await;

    let own = monitor.row_when(id_of(&mut admin, &format!("datarig-mon-{tag}")).await, |r| r.monitor).await;
    let own = target_of(&my, &own);
    for kind in [ActionKind::Cancel, ActionKind::Terminate] {
        assert_eq!(monitor.act(kind, &own).await, ActionOutcome::NotSent(NotSent::OwnConnection), "{kind:?}");
    }
    monitor.tick(TICK).await.expect("the monitor goes on");
}

/// `KILL` of a test connection is confirmed only when a later read no longer finds it.
#[tokio::test(flavor = "multi_thread")]
async fn kill_is_confirmed_when_the_session_is_gone() {
    let Some((url, admin_url)) = urls("kill_is_confirmed_when_the_session_is_gone") else { return };
    if refuses_monitor(&url, "kill_is_confirmed_when_the_session_is_gone", false).await {
        return;
    }
    let tag = format!("monkt{}", std::process::id());
    let mut victim = Conn::open(&url, SessionRole::Query, &format!("{tag}v")).await;
    victim.run("SELECT 1").await;
    let mut admin = side(&admin_url).await;
    let id = id_of(&mut admin, &format!("datarig-q-{tag}v")).await;
    let (mut monitor, my) = Conn::monitor(&admin_url, &tag).await;
    let r = monitor.row_when(id, |r| r.state == SessionState::Idle).await;
    let target = target_of(&my, &r);
    assert_eq!(monitor.act(ActionKind::Terminate, &target).await, ActionOutcome::Acknowledged { via: Via::Standard });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let follow = monitor.follow(&target).await;
        match action::confirm(ActionKind::Terminate, &target, &follow) {
            Confirmation::Gone => break,
            other => assert!(Instant::now() < deadline, "still there: {other:?} {follow:?}"),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        monitor.act(ActionKind::Terminate, &target).await,
        ActionOutcome::NotSent(NotSent::Stale(Stale::SessionGone)),
        "never sent twice to a session that is gone"
    );
}

/// On a read-only profile neither action is sent, nor the read before it: the session goes on
/// sleeping.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_profile_sends_no_action() {
    let Some((url, admin_url)) = urls("a_read_only_profile_sends_no_action") else { return };
    if refuses_monitor(&url, "a_read_only_profile_sends_no_action", true).await {
        return;
    }
    let pid = std::process::id();
    let table = format!("zz_it_mon_r_{pid}");
    let _drop = Cleanup { url: url.clone(), sql: format!("DROP TABLE IF EXISTS {table}") };
    sleep_table(&url, &table).await;
    let tag = format!("monr{pid}");
    let mut sleeper = Conn::open(&url, SessionRole::Query, &format!("{tag}s")).await;
    let sleeping = sleeper.send(&format!("SELECT SLEEP(60) FROM {table}"));
    let mut admin = side(&admin_url).await;
    let id = id_of(&mut admin, &format!("datarig-q-{tag}s")).await;
    let (mut monitor, my) = Conn::read_only_monitor(&admin_url, &tag).await;
    let target = target_of(&my, &monitor.sleeping(id).await);
    for kind in [ActionKind::Cancel, ActionKind::Terminate] {
        assert_eq!(monitor.act(kind, &target).await, ActionOutcome::NotSent(NotSent::ReadOnly), "{kind:?}");
    }
    let monitor_id = id_of(&mut admin, &format!("datarig-mon-{tag}")).await;
    let sent: Vec<String> = admin
        .exec(
            "SELECT h.SQL_TEXT FROM performance_schema.events_statements_history h \
             JOIN performance_schema.threads t ON t.THREAD_ID = h.THREAD_ID WHERE t.PROCESSLIST_ID = ?",
            (monitor_id,),
        )
        .await
        .expect("the history reads");
    assert!(sent.iter().all(|s| !s.starts_with("KILL") && !s.contains("WHERE p.ID IN (")), "{sent:?}");
    let still = monitor.follow(&target).await;
    assert_eq!(action::confirm(ActionKind::Cancel, &target, &still), Confirmation::StillRunning);
    admin.query_drop(format!("KILL QUERY {id}")).await.expect("kill");
    assert!(sleeper.answer(sleeping).await.is_err());
}

/// An account without `CONNECTION_ADMIN` is refused another account's session and told the
/// privilege (a self-managed server has no procedure to fall back on); one with it is refused
/// a session holding `SYSTEM_USER`, and so is one with `SYSTEM_USER` alone: it takes both. An account may stop its
/// own sessions without either.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_names_what_would_allow_it() {
    let Some((url, admin_url)) = urls("a_refusal_names_what_would_allow_it") else { return };
    if refuses_monitor(&url, "a_refusal_names_what_would_allow_it", false).await {
        return;
    }
    let pid = std::process::id();
    let (plain, admin_user) = (format!("zz_it_mon_act_{pid}"), format!("zz_it_mon_a_{pid}"));
    let password = format!("zz-{pid}");
    let table = format!("zz_it_mon_g_{pid}");
    let _drop_table = Cleanup { url: url.clone(), sql: format!("DROP TABLE IF EXISTS {table}") };
    let _drop_users =
        Cleanup { url: admin_url.clone(), sql: format!("DROP USER IF EXISTS '{plain}'@'%', '{admin_user}'@'%'") };
    let mut admin = side(&admin_url).await;
    for user in [&plain, &admin_user] {
        admin.query_drop(format!("DROP USER IF EXISTS '{user}'@'%'")).await.expect("start drop");
        admin.query_drop(format!("CREATE USER '{user}'@'%' IDENTIFIED BY '{password}'")).await.expect("user");
        admin.query_drop(format!("GRANT PROCESS ON *.* TO '{user}'@'%'")).await.expect("grant");
        admin.query_drop(format!("GRANT SELECT ON performance_schema.* TO '{user}'@'%'")).await.expect("grant");
    }
    admin.query_drop(format!("GRANT CONNECTION_ADMIN ON *.* TO '{admin_user}'@'%'")).await.expect("grant");
    sleep_table(&url, &table).await;

    let tag = format!("mong{pid}");
    let mut sleeper = Conn::open(&url, SessionRole::Query, &format!("{tag}s")).await;
    let sleeping = sleeper.send(&format!("SELECT SLEEP(60) FROM {table}"));
    let id = id_of(&mut admin, &format!("datarig-q-{tag}s")).await;
    let (mut monitor, my) = Conn::monitor(&as_user(&url, &plain, &password), &format!("{tag}p")).await;
    let target = target_of(&my, &monitor.sleeping(id).await);
    for kind in [ActionKind::Cancel, ActionKind::Terminate] {
        assert_eq!(
            monitor.act(kind, &target).await,
            ActionOutcome::NotSent(NotSent::Refused(Denied::GrantOrSystemUser(&["CONNECTION_ADMIN"]))),
            "{kind:?}"
        );
    }
    admin.query_drop(format!("KILL QUERY {id}")).await.expect("kill");
    assert!(sleeper.answer(sleeping).await.is_err());

    // The administrator's own session holds SYSTEM_USER: an account with CONNECTION_ADMIN but
    // without it is refused as one without the grant (the server answers 1095 for both).
    let mut root_sleeper = side(&admin_url).await;
    let root_id: i64 = root_sleeper.query_first("SELECT CONNECTION_ID()").await.expect("id").expect("a row");
    let root_sleep = tokio::spawn(async move {
        let _ = root_sleeper.query_drop("SELECT SLEEP(60)").await;
    });
    let (mut privileged, my_admin) = Conn::monitor(&as_user(&url, &admin_user, &password), &format!("{tag}a")).await;
    let root_target = target_of(&my_admin, &privileged.sleeping(root_id).await);
    assert_eq!(
        privileged.act(ActionKind::Cancel, &root_target).await,
        ActionOutcome::NotSent(NotSent::Refused(Denied::GrantOrSystemUser(&["CONNECTION_ADMIN"])))
    );
    // The account's own session: no privilege needed.
    let mut own = Conn::open(&as_user(&url, &plain, &password), SessionRole::Query, &format!("{tag}o")).await;
    let own_sleep = own.send("SELECT SLEEP(60)");
    let own_id = id_of(&mut admin, &format!("datarig-q-{tag}o")).await;
    let own_target = target_of(&my, &monitor.sleeping(own_id).await);
    assert_eq!(
        monitor.act(ActionKind::Terminate, &own_target).await,
        ActionOutcome::Acknowledged { via: Via::Standard }
    );
    assert!(own.answer(own_sleep).await.is_err());

    // SYSTEM_USER alone does not do either, and with both it does (a session keeps the privileges it started with).
    for user in [&plain, &admin_user] {
        admin.query_drop(format!("GRANT SYSTEM_USER ON *.* TO '{user}'@'%'")).await.expect("grant");
    }
    for (user, allowed) in [(&plain, false), (&admin_user, true)] {
        let (mut both, my) = Conn::monitor(&as_user(&url, user, &password), &format!("{tag}{allowed}")).await;
        let root_target = target_of(&my, &both.sleeping(root_id).await);
        let want = match allowed {
            true => ActionOutcome::Acknowledged { via: Via::Standard },
            false => ActionOutcome::NotSent(NotSent::Refused(Denied::GrantOrSystemUser(&["CONNECTION_ADMIN"]))),
        };
        assert_eq!(both.act(ActionKind::Cancel, &root_target).await, want, "CONNECTION_ADMIN too: {allowed}");
    }
    root_sleep.await.expect("the sleep ends");
    drop((monitor, privileged, own));
}

/// A query session says which server session is its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_session_names_its_server_session() {
    let Some((url, admin_url)) = urls("a_query_session_names_its_server_session") else { return };
    let tag = format!("mons{}", std::process::id());
    let mut query = Conn::open(&url, SessionRole::Query, &tag).await;
    let mut admin = side(&admin_url).await;
    let id = id_of(&mut admin, &format!("datarig-q-{tag}")).await;
    assert_eq!(query.own_session().await, OwnSession::Direct { id, login: None });
}

/// A statement the server does not stop at a read's limit (MySQL: every one but a `SELECT`, so
/// the replication status and the status counters; MariaDB: the replication status only) gets
/// that limit from the driver: past it the read fails as unanswered within the limit, and the
/// connection is given up on (its answer may still come). One the server stops fails as the
/// server says, and the connection goes on. A statement that sleeps takes each one's place.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_the_server_does_not_stop_is_given_up_at_the_reads_limit() {
    let test = "a_statement_the_server_does_not_stop_is_given_up_at_the_reads_limit";
    let Some((url, _)) = urls(test) else { return };
    let maria = mariadb(&url).await;
    let limit = Duration::from_secs(1);
    let (replicas, sleeper) = match maria {
        // Not stopped by the session's own limit, as the replication status is not.
        true => ("SHOW ALL REPLICAS STATUS", "SET STATEMENT max_statement_time = 0 FOR DO SLEEP(20)"),
        false => ("SHOW REPLICA STATUS", "DO SLEEP(20)"),
    };
    let open = async |proxy: &Proxy, tag: &str| match maria {
        true => mariadb_monitor(&proxy.url(&url), tag, false).await.0,
        false => Conn::monitor(&proxy.url(&url), tag).await.0,
    };
    let pid = std::process::id();
    let proxy = Proxy::start(&upstream(&url)).await;
    proxy.fault_start(replicas, Fault::Instead(sleeper.into()));
    let mut monitor = open(&proxy, &format!("monb{pid}")).await;
    let sent = Instant::now();
    let read = monitor.replication_within(limit).await;
    assert!(!proxy.fault_pending(), "the replication status was sent");
    assert_eq!(read.map(|_| ()), Err(DbError::NoAnswer(limit)), "unanswered within the read's own limit");
    assert!(sent.elapsed() < limit + Duration::from_millis(1500), "{:?}", sent.elapsed());
    match monitor.wait(|e| matches!(e, DbEvent::Lost { .. }), 5).await {
        DbEvent::Lost { error } => assert_eq!(error, DbError::NoAnswer(limit)),
        _ => unreachable!(),
    }

    // The status counters of a tick: MySQL does not stop `SHOW GLOBAL STATUS`, MariaDB does.
    let proxy = Proxy::start(&upstream(&url)).await;
    proxy.fault_start("SHOW GLOBAL STATUS", Fault::Instead("DO SLEEP(20)".into()));
    let mut monitor = open(&proxy, &format!("mons{pid}")).await;
    let want = Want { sessions: None, locks: false, server: false, limit };
    let sent = Instant::now();
    let tick = monitor.tick(want).await;
    assert!(!proxy.fault_pending(), "the counters were read");
    assert!(sent.elapsed() < limit + Duration::from_millis(1500), "{:?}", sent.elapsed());
    match maria {
        false => {
            assert_eq!(tick.map(|_| ()), Err(DbError::NoAnswer(limit)));
            assert!(matches!(monitor.wait(|e| matches!(e, DbEvent::Lost { .. }), 5).await, DbEvent::Lost { .. }));
        }
        true => {
            // Stopped in time by the server (the stand-in then answers no rows): a failed read,
            // not an unanswered one.
            assert!(tick.as_ref().is_err_and(|e| !matches!(e, DbError::NoAnswer(_))), "{tick:?}");
            assert!(monitor.tick(want).await.is_ok(), "the connection goes on");
        }
    }
}

/// A MariaDB server with its performance schema off, as MariaDB ships
/// (`DATARIG_TEST_MARIADB_NOPS_URL`, see `cancel_nops_mariadb.rs`), once checked to be one.
async fn nops_url(test: &str) -> Option<String> {
    let url = match std::env::var("DATARIG_TEST_MARIADB_NOPS_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            if std::env::var("DATARIG_REQUIRE_MARIADB_NOPS").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MARIADB_NOPS_URL must be set when DATARIG_REQUIRE_MARIADB_NOPS=1");
            }
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {test}: set DATARIG_TEST_MARIADB_NOPS_URL to a MariaDB with performance_schema off"
            );
            return None;
        }
    };
    let mut c = side(&url).await;
    let (version, ps): (String, u8) =
        c.query_first("SELECT VERSION(), @@GLOBAL.performance_schema").await.unwrap().expect("a row");
    let _ = c.disconnect().await;
    assert!(version.contains("MariaDB") && ps == 0, "not a MariaDB with performance_schema off: {version}");
    Some(url)
}

/// The `KILL` statements the server has run.
async fn kills(c: &mut mysql_async::Conn) -> u64 {
    let row: Option<(String, u64)> =
        c.query_first("SHOW GLOBAL STATUS WHERE Variable_name = 'Com_kill'").await.unwrap();
    row.expect("Com_kill").1
}

/// On MariaDB with the performance schema off no marker can be read, so the monitor connection
/// is not confirmed: a running statement of the test's own session is still cancelled, by its
/// query id (one `KILL`, the session goes on), while ending the session is refused and nothing
/// is sent; a cancel of a statement that has ended sends nothing either.
#[tokio::test(flavor = "multi_thread")]
async fn mariadb_without_performance_schema_cancels_by_query_id_and_never_ends() {
    let test = "mariadb_without_performance_schema_cancels_by_query_id_and_never_ends";
    let Some(url) = nops_url(test).await else { return };
    let pid = std::process::id();
    let (mut mon, m) = mariadb_monitor(&url, &format!("mdbn{pid}"), false).await;
    assert!(!m.performance_schema && m.unconfirmed, "{m:?}");
    let format = MonitorFormat::MariaDb(m.clone());
    let mut watch = side(&url).await;
    let before = kills(&mut watch).await;
    let mut other = side(&url).await;
    let id: i64 = other.query_first("SELECT CONNECTION_ID()").await.unwrap().expect("an id");
    let sleeping = tokio::spawn(async move {
        let r: Result<Option<i64>, _> = other.query_first("SELECT SLEEP(30)").await;
        (other, r)
    });
    let row = mon.sleeping(id).await;
    assert!(matches!(action::decide(&format, &row, false, ActionKind::Cancel), Decision::Offer(_)));
    assert_eq!(action::decide(&format, &row, false, ActionKind::Terminate), Decision::Refuse(Refusal::Unconfirmed));
    let target = action::target(&format, &row).expect("a target");
    let started = Instant::now();
    assert_eq!(mon.act(ActionKind::Cancel, &target).await, ActionOutcome::Acknowledged { via: Via::Standard });
    let (mut other, _) = sleeping.await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(20), "the statement was stopped");
    let alive: Option<i64> = other.query_first("SELECT 1").await.expect("the session goes on");
    assert_eq!(alive, Some(1));
    // The statement has ended: a cancel of it sends nothing.
    let outcome = mon.act(ActionKind::Cancel, &target).await;
    assert!(matches!(outcome, ActionOutcome::NotSent(NotSent::Stale(_))), "{outcome:?}");
    // Ending the session: nothing is sent.
    let row = mon.row_when(id, |_| true).await;
    let target = action::target(&format, &row).expect("a target");
    assert_eq!(mon.act(ActionKind::Terminate, &target).await, ActionOutcome::NotSent(NotSent::Unconfirmed));
    let alive: Option<i64> = other.query_first("SELECT 1").await.expect("the session goes on");
    assert_eq!(alive, Some(1));
    assert_eq!(kills(&mut watch).await - before, 1, "one KILL: the cancel's");
    let _ = other.disconnect().await;
    let _ = watch.disconnect().await;
}
