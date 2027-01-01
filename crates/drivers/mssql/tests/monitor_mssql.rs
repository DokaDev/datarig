//! The monitor session (`SessionRole::Monitor`) against a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs).
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` as for `integration_mssql.rs`;
//! unset, each test prints `SKIPPED` (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). The
//! monitor only reads. What it should see the tests make with sessions of their own, in a
//! database `zz_mon_<pid>` and with a login of that name, both dropped after each test. The tests
//! run one at a time ([`SERIAL`]).

use datarig_core::driver::{
    ConnectOptions, DbCommand, DbError, DbEvent, Driver, OwnSession, PagingMode, Session, SessionRole, TxRule,
};
use datarig_core::monitor::action::{self, ActionKind, ActionOutcome, ActionTarget, Denied, NotSent, Stale, Via};
use datarig_core::monitor::locks::{self, Holder, LockObject, Tree};
use datarig_core::monitor::{
    Blocker, Confirmation, ExtraKey, FollowUp, FullText, GaugeKind, MonitorFormat, SessionKey, SessionList, SessionRow,
    SessionState, SessionsWanted, Snapshot, TextAsk, Timestamp, Tx, Want,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Held by each test while it runs.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PASSWORD: &str = "Zz-mon-pw-1";

const TICK: Want =
    Want { sessions: Some(SessionsWanted { idle: true }), locks: true, server: true, limit: Duration::from_secs(10) };

fn admin_url(test: &str) -> Option<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match (var("DATARIG_TEST_MSSQL_URL"), var("DATARIG_TEST_MSSQL_ADMIN_URL")) {
        (Some(_), Some(admin)) => Some(admin),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!(
                    "DATARIG_TEST_MSSQL_URL and DATARIG_TEST_MSSQL_ADMIN_URL must be set when DATARIG_REQUIRE_MSSQL=1"
                );
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

/// The login and the database of this process's tests.
fn name() -> String {
    format!("zz_mon_{}", std::process::id())
}

/// `url` in database `db`, with its own login or another.
fn at(url: &str, login: Option<&str>, db: &str) -> String {
    let (_, rest) = url.split_once("://").expect("a URL");
    let (own, server) = rest.rsplit_once('@').expect("a URL with a login");
    let (server, _) = server.split_once('/').unwrap_or((server, ""));
    let login = login.map_or(own.to_string(), |l| format!("{l}:{PASSWORD}"));
    format!("mssql://{login}@{server}/{db}")
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    /// What the monitor's probe found, and the query for a query session's own session.
    monitor: Option<Result<MonitorFormat, DbError>>,
    there: Option<String>,
    next: u64,
}

impl Conn {
    async fn try_open(url: &str, role: SessionRole, tag: &str, read_only: bool) -> Result<Conn, DbError> {
        let cfg = ConnectionConfig {
            name: "zz_mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url.to_string()),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        };
        let (events, rx) = unbounded_channel();
        let mut opts = ConnectOptions::new(500, role, tag);
        opts.read_only = read_only;
        let session = MssqlDriver.connect(&cfg, role, opts, events);
        let mut c = Conn { session, rx, monitor: None, there: None, next: 0 };
        loop {
            match c.event().await {
                DbEvent::ConnectFailed { error, .. } => return Err(error),
                DbEvent::Connected if role != SessionRole::Monitor => {}
                DbEvent::SessionQuery { sql, .. } => {
                    c.there = sql;
                    return Ok(c);
                }
                DbEvent::Monitor(found) => {
                    c.monitor = Some(found);
                    return Ok(c);
                }
                _ => {}
            }
        }
    }

    async fn open(url: &str, tag: &str) -> Conn {
        Conn::try_open(url, SessionRole::Query, tag, false).await.expect("a query session")
    }

    async fn monitor(url: &str) -> Conn {
        Conn::try_open(url, SessionRole::Monitor, "zz-mon", false).await.expect("a monitor session")
    }

    async fn event(&mut self) -> DbEvent {
        tokio::time::timeout(Duration::from_secs(60), self.rx.recv())
            .await
            .expect("an event in time")
            .expect("an event")
    }

    /// Sends `sql` without waiting for its answer.
    fn send(&mut self, sql: &str) -> u64 {
        self.next += 1;
        self.session.send(DbCommand::Execute {
            id: self.next,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        self.next
    }

    async fn answer(&mut self, id: u64) -> Result<(), DbError> {
        loop {
            match self.event().await {
                DbEvent::Done { id: i, .. } | DbEvent::Page { id: i, .. } if i == id => return Ok(()),
                DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
                _ => {}
            }
        }
    }

    async fn run(&mut self, sql: &str) {
        let id = self.send(sql);
        if let Err(e) = self.answer(id).await {
            panic!("{sql}: {e:?}");
        }
    }

    async fn tick(&mut self, want: Want) -> Result<Snapshot, DbError> {
        self.next += 1;
        let asked = self.next;
        self.session.send(DbCommand::MonitorTick { request: asked, want });
        match self.event().await {
            DbEvent::MonitorSnapshot { request, result } if request == asked => result,
            other => panic!("{other:?}"),
        }
    }

    /// The first tick whose sessions satisfy `ready`, within ten seconds.
    async fn when(&mut self, ready: impl Fn(&SessionList) -> bool) -> Snapshot {
        let start = Instant::now();
        loop {
            let s = self.tick(TICK).await.expect("a tick");
            if ready(s.sessions.as_ref().expect("sessions")) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "not seen in time: {:?}", s.sessions);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn act(&mut self, kind: ActionKind, target: &ActionTarget) -> ActionOutcome {
        self.next += 1;
        self.session.send(DbCommand::MonitorAction { request: self.next, kind, target: target.clone() });
        match self.event().await {
            DbEvent::MonitorActionDone { outcome, .. } => outcome,
            other => panic!("{other:?}"),
        }
    }

    async fn follow(&mut self, target: &ActionTarget) -> Result<FollowUp, DbError> {
        self.next += 1;
        self.session.send(DbCommand::MonitorFollowUp { request: self.next, target: target.clone() });
        match self.event().await {
            DbEvent::MonitorFollowUp { result, .. } => result,
            other => panic!("{other:?}"),
        }
    }

    /// The action's target of the test's own query session opened as `tag`.
    async fn target(&mut self, tag: &str) -> ActionTarget {
        let s = self.when(|l| of(l, tag).is_some()).await;
        let r = of(s.sessions.as_ref().unwrap(), tag).unwrap();
        ActionTarget { key: r.key, user: r.user.clone(), thread: r.thread, stamp: r.statement.clone() }
    }

    async fn text(&mut self, ask: TextAsk) -> FullText {
        self.next += 1;
        self.session.send(DbCommand::MonitorQueryText { request: self.next, ask });
        match self.event().await {
            DbEvent::MonitorQueryText { result, .. } => result.expect("the text"),
            other => panic!("{other:?}"),
        }
    }
}

/// The row of the test's query session opened as `tag`.
fn of<'a>(list: &'a SessionList, tag: &str) -> Option<&'a SessionRow> {
    let application = format!("datarig-q-{tag}");
    list.rows.iter().find(|r| r.application.as_deref() == Some(application.as_str()))
}

fn waits(list: &SessionList, application: &str) -> bool {
    of(list, application).is_some_and(SessionRow::waits_for_lock)
}

fn ask(s: &Snapshot, application: &str) -> TextAsk {
    let list = s.sessions.as_ref().unwrap();
    let r = of(list, application).unwrap();
    TextAsk {
        session: r.key,
        query_started: r.query_started,
        start: r.query.as_ref().map(|q| q.text.clone()).unwrap_or_default(),
        seen: list.time,
        stamp: r.statement.clone(),
    }
}

/// Runs `body` with the administrator's URL in a database of the tests' own, which is dropped
/// after it, whatever became of it.
async fn with_database<F, Fut>(test: &str, body: F)
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let Some(url) = admin_url(test) else { return };
    let _one = SERIAL.lock().await;
    let n = name();
    let clean = [
        format!("IF DB_ID('{n}') IS NOT NULL ALTER DATABASE [{n}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE"),
        format!("DROP DATABASE IF EXISTS [{n}]"),
        format!("IF SUSER_ID('{n}') IS NOT NULL DROP LOGIN [{n}]"),
    ];
    let mut admin = Conn::open(&at(&url, None, "master"), "zz-mon-admin").await;
    for sql in &clean {
        admin.run(sql).await;
    }
    admin.run(&format!("CREATE DATABASE [{n}]")).await;
    let done = tokio::spawn(body(at(&url, None, &n))).await;
    // A session that just closed may still be on the server: its login is dropped once it is not.
    for sql in &clean {
        let start = Instant::now();
        loop {
            let id = admin.send(sql);
            match admin.answer(id).await {
                Ok(()) => break,
                Err(e) if start.elapsed() > Duration::from_secs(15) => panic!("{sql}: {e:?}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    }
    admin.session.close();
    if let Err(e) = done {
        std::panic::resume_unwind(e.into_panic());
    }
}

/// Two thousand rows, a page of which a parallel read waits for.
const TABLE: &str = "CREATE TABLE dbo.zz_t (id int PRIMARY KEY, v int NOT NULL, pad char(200) NOT NULL DEFAULT 'x'); \
     INSERT dbo.zz_t (id, v) SELECT TOP 2000 ROW_NUMBER() OVER (ORDER BY (SELECT 1)), 0 \
     FROM sys.all_columns a CROSS JOIN sys.all_columns b";

#[tokio::test]
async fn the_sessions_show_who_waits_for_whom_behind_a_sleeping_head() {
    with_database("the_sessions_show_who_waits_for_whom_behind_a_sleeping_head", |url| async move {
        let mut head = Conn::open(&url, "zz-mon-head").await;
        head.run(TABLE).await;
        head.run("BEGIN TRAN; UPDATE dbo.zz_t SET v = 1 WHERE id = 1").await;
        let mut writer = Conn::open(&url, "zz-mon-writer").await;
        writer.send("SET LOCK_TIMEOUT 30000; BEGIN TRAN; UPDATE dbo.zz_t SET v = 2 WHERE id = 1; ROLLBACK");
        let mut reader = Conn::open(&url, "zz-mon-reader").await;
        reader.send(
            "SET LOCK_TIMEOUT 30000; SELECT SUM(v), COUNT(DISTINCT pad) FROM dbo.zz_t \
             OPTION (USE HINT('ENABLE_PARALLEL_PLAN_PREFERENCE'), MAXDOP 4)",
        );
        let mut m = Conn::monitor(&url).await;
        assert!(matches!(m.monitor, Some(Ok(MonitorFormat::SqlServer(_)))), "{:?}", m.monitor);
        let s = m.when(|l| waits(l, "zz-mon-writer") && waits(l, "zz-mon-reader")).await;
        let list = s.sessions.as_ref().unwrap();
        let head_row = of(list, "zz-mon-head").unwrap();
        let writer_row = of(list, "zz-mon-writer").unwrap();
        assert_eq!(head_row.state, SessionState::IdleInTx);
        assert!(matches!(head_row.tx, Tx::Since(_)));
        assert!(head_row.query_started.is_some(), "when its last batch began");
        assert!(writer_row.query.as_ref().unwrap().text.starts_with("UPDATE"), "{:?}", writer_row.query);
        assert_eq!(writer_row.blocked_by, Some(vec![Blocker::Session(head_row.key.id)]));
        // The reader may wait behind the writer, which is ahead of it in the queue: either way the
        // sleeping session is at the root.
        let tree = Tree::build(&locks::edges(Some(list), s.locks.as_ref(), true));
        for waiter in [writer_row, of(list, "zz-mon-reader").unwrap()] {
            assert!(!waiter.blocked_by.as_ref().unwrap().is_empty());
            let at = tree.lines.iter().position(|l| l.node == Holder::Session(waiter.key.id)).unwrap();
            let (root, sure) = tree.root_of(at).unwrap();
            assert_eq!((tree.lines[root].node.clone(), sure), (Holder::Session(head_row.key.id), true));
        }
        let waiting = s.gauges.iter().find(|g| g.kind == GaugeKind::StateWaiting).unwrap().value;
        assert!(waiting >= 2, "{waiting}");
        assert_eq!(list.rows.iter().filter(|r| r.monitor).count(), 1);
        // The monitor's own batches: a read, then the names of the databases and of one's objects.
        let own = s.sample.own.statements;
        assert_eq!(m.tick(TICK).await.unwrap().sample.own.statements, own + 3);
        head.run("ROLLBACK").await;
        m.when(|l| !waits(l, "zz-mon-writer") && !waits(l, "zz-mon-reader")).await;
    })
    .await;
}

#[tokio::test]
async fn an_open_schema_change_holds_up_no_read() {
    with_database("an_open_schema_change_holds_up_no_read", |url| async move {
        let mut change = Conn::open(&url, "zz-mon-change").await;
        change.run(TABLE).await;
        change.run("BEGIN TRAN; ALTER TABLE dbo.zz_t ADD w int").await;
        let mut m = Conn::monitor(&url).await;
        let start = Instant::now();
        let s = m.tick(TICK).await.expect("a tick beside an open ALTER TABLE");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(of(s.sessions.as_ref().unwrap(), "zz-mon-change").unwrap().state, SessionState::IdleInTx);
        change.run("ROLLBACK").await;
    })
    .await;
}

#[tokio::test]
async fn a_read_past_its_limit_fails_alone() {
    with_database("a_read_past_its_limit_fails_alone", |url| async move {
        let mut m = Conn::monitor(&url).await;
        let limit = Duration::from_micros(1);
        let slow = m.tick(Want { limit, ..TICK }).await;
        assert_eq!(slow.unwrap_err(), DbError::NoAnswer(limit));
        m.tick(TICK).await.expect("the connection still reads");
    })
    .await;
}

#[tokio::test]
async fn a_login_is_told_the_permission_it_needs_and_sees_all_once_it_has_it() {
    with_database("a_login_is_told_the_permission_it_needs", |url| async move {
        const NEEDS: &str = "VIEW SERVER PERFORMANCE STATE";
        let n = name();
        let mut admin = Conn::open(&at(&url, None, "master"), "zz-mon-granting").await;
        admin.run(&format!("CREATE LOGIN [{n}] WITH PASSWORD = '{PASSWORD}', CHECK_POLICY = OFF")).await;
        let login = at(&url, Some(&n), "master");
        let refused = Conn::monitor(&login).await;
        assert_eq!(refused.monitor, Some(Err(DbError::MonitorNeeds(NEEDS))));
        for permission in [NEEDS, "VIEW SERVER STATE"] {
            admin.run(&format!("GRANT {permission} TO [{n}]")).await;
            let mut m = Conn::monitor(&login).await;
            let sees = |s: Snapshot| of(&s.sessions.unwrap(), "zz-mon-granting").is_some();
            assert!(sees(m.tick(TICK).await.expect(permission)));
            // Taken away while the connection is open: said, and never an empty list.
            admin.run(&format!("REVOKE {permission} FROM [{n}]")).await;
            assert_eq!(m.tick(TICK).await.unwrap_err(), DbError::MonitorNeeds(NEEDS));
            // Given back: the same connection reads on.
            admin.run(&format!("GRANT {permission} TO [{n}]")).await;
            assert!(sees(m.tick(TICK).await.expect("given back")));
            admin.run(&format!("REVOKE {permission} FROM [{n}]")).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_statements_whole_text_is_read_only_while_it_is_the_one_shown() {
    with_database("a_statements_whole_text_is_read_only_while_it_is_the_one_shown", |url| async move {
        let mut side = Conn::open(&url, "zz-mon-side").await;
        // Two statements of one batch, the first long to read and short to run.
        side.send(&format!("WAITFOR /* {} zz_end */ DELAY '00:00:03'; WAITFOR DELAY '00:00:30'", "y".repeat(400)));
        let mut m = Conn::monitor(&url).await;
        let s = m.when(|l| of(l, "zz-mon-side").is_some_and(|r| r.state == SessionState::Active)).await;
        let shown = ask(&s, "zz-mon-side");
        assert!(of(s.sessions.as_ref().unwrap(), "zz-mon-side").unwrap().query.as_ref().unwrap().shortened);
        match m.text(shown.clone()).await {
            FullText::Text { text } => {
                assert!(text.text.contains("zz_end") && !text.text.contains("00:00:30"), "{text:?}");
                assert!(!text.shortened);
            }
            other => panic!("{other:?}"),
        }
        let start = Instant::now();
        while m.text(shown.clone()).await != FullText::Moved {
            assert!(start.elapsed() < Duration::from_secs(10), "the first statement still runs");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        side.session.close();
        let start = Instant::now();
        while m.text(shown.clone()).await != FullText::Gone {
            assert!(start.elapsed() < Duration::from_secs(40), "the session is still there");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_read_only_profile_monitors_with_a_login_proved_to_write_nothing() {
    with_database("a_read_only_profile_monitors", |url| async move {
        let n = name();
        let writes = Conn::try_open(&url, SessionRole::Monitor, "zz-mon", true).await;
        assert!(matches!(writes.map(|_| ()), Err(DbError::ReadOnlyWrites { .. })));
        let mut admin = Conn::open(&at(&url, None, "master"), "zz-mon-granting").await;
        admin.run(&format!("CREATE LOGIN [{n}] WITH PASSWORD = '{PASSWORD}', CHECK_POLICY = OFF")).await;
        admin.run(&format!("GRANT VIEW SERVER PERFORMANCE STATE TO [{n}]")).await;
        let login = at(&url, Some(&n), "master");
        let mut m = Conn::try_open(&login, SessionRole::Monitor, "zz-mon", true).await.expect("a proved login");
        m.tick(TICK).await.expect("a tick");
    })
    .await;
}

/// The permission of SQL Server 2022 alone shows other sessions, so whether a lost session is
/// still there can be asked.
#[tokio::test]
async fn a_login_with_the_newer_permission_alone_can_ask_for_a_lost_session() {
    with_database("a_login_with_the_newer_permission_alone", |url| async move {
        let n = name();
        let mut admin = Conn::open(&at(&url, None, "master"), "zz-mon-granting").await;
        admin.run(&format!("CREATE LOGIN [{n}] WITH PASSWORD = '{PASSWORD}', CHECK_POLICY = OFF")).await;
        let login = at(&url, Some(&n), "master");
        assert_eq!(Conn::open(&login, "zz-mon-login").await.there, None, "it sees itself only");
        admin.run(&format!("GRANT VIEW SERVER PERFORMANCE STATE TO [{n}]")).await;
        assert!(Conn::open(&login, "zz-mon-login").await.there.is_some());
    })
    .await;
}

#[tokio::test]
async fn the_monitor_session_runs_no_statement() {
    with_database("the_monitor_session_runs_no_statement", |url| async move {
        let mut m = Conn::monitor(&url).await;
        let id = m.send("SELECT 1");
        assert_eq!(m.answer(id).await, Err(DbError::NotSupported));
        m.tick(TICK).await.expect("it still reads");
    })
    .await;
}

/// What the waiting session opened as `tag` waits for, as the lock read names it.
async fn waited_for(m: &mut Conn, tag: &str) -> LockObject {
    let s = m.when(|l| waits(l, tag)).await;
    let key = of(s.sessions.as_ref().unwrap(), tag).unwrap().key;
    s.locks.unwrap().waits.into_iter().find(|w| w.waiter == key).expect("its wait").object
}

#[tokio::test]
async fn what_a_session_waits_for_is_named_also_while_its_table_is_being_changed() {
    with_database("what_a_session_waits_for_is_named", |url| async move {
        let mut holder = Conn::open(&url, "zz-mon-holder").await;
        holder.run("CREATE TABLE dbo.[zz odd]]t] (id int CONSTRAINT zz_pk PRIMARY KEY, v int)").await;
        holder.run("INSERT dbo.[zz odd]]t] VALUES (1, 0), (2, 0)").await;
        let mut m = Conn::monitor(&url).await;
        let mut waiter = Conn::open(&url, "zz-mon-waiter").await;
        holder.run("BEGIN TRAN; UPDATE dbo.[zz odd]]t] SET v = 1 WHERE id = 1").await;
        let id = waiter.send("SELECT v FROM dbo.[zz odd]]t] WHERE id = 1");
        let row = waited_for(&mut m, "zz-mon-waiter").await;
        assert_eq!((row.kind.as_str(), row.name.as_deref()), ("KEY", Some("dbo.zz odd]t")));
        assert_eq!((row.detail.as_deref(), row.database.as_deref()), (Some("zz_pk"), Some(name().as_str())));
        holder.run("ROLLBACK").await;
        waiter.answer(id).await.expect("the row");
        // The table's own name is locked now: it is read as it stands, not waited for.
        holder.run("BEGIN TRAN; ALTER TABLE dbo.[zz odd]]t] ADD w int").await;
        let id = waiter.send("SELECT v FROM dbo.[zz odd]]t] WHERE id = 1");
        let table = waited_for(&mut m, "zz-mon-waiter").await;
        assert_eq!((table.kind.as_str(), table.name.as_deref()), ("OBJECT", Some("dbo.zz odd]t")));
        holder.run("ROLLBACK").await;
        waiter.answer(id).await.expect("the row");
    })
    .await;
}

#[tokio::test]
async fn an_object_the_login_may_not_name_is_shown_by_its_number() {
    with_database("an_object_the_login_may_not_name", |url| async move {
        let n = name();
        let mut holder = Conn::open(&url, "zz-mon-holder").await;
        holder.run(&format!("CREATE LOGIN [{n}] WITH PASSWORD = '{PASSWORD}', CHECK_POLICY = OFF")).await;
        holder.run("CREATE TABLE dbo.zz_t (id int PRIMARY KEY, v int)").await;
        let mut master = Conn::open(&at(&url, None, "master"), "zz-mon-granting").await;
        master.run(&format!("GRANT VIEW SERVER PERFORMANCE STATE TO [{n}]")).await;
        holder.run("BEGIN TRAN; SELECT * FROM dbo.zz_t WITH (TABLOCKX)").await;
        let mut waiter = Conn::open(&url, "zz-mon-waiter").await;
        waiter.send("SELECT v FROM dbo.zz_t");
        // It may not open the database; then it may, and sees no table there.
        for access in ["", "CREATE USER [zz_u] FOR LOGIN"] {
            if !access.is_empty() {
                let mut admin = Conn::open(&url, "zz-mon-granting").await;
                admin.run(&format!("{access} [{n}]")).await;
            }
            let mut m = Conn::monitor(&at(&url, Some(&n), "master")).await;
            let table = waited_for(&mut m, "zz-mon-waiter").await;
            assert_eq!((table.kind.as_str(), table.name), ("OBJECT", None));
            assert!(table.detail.unwrap().starts_with("object_id "));
            assert_eq!(table.database.as_deref(), Some(n.as_str()));
        }
        holder.run("ROLLBACK").await;
    })
    .await;
}

const END: ActionKind = ActionKind::Terminate;
const SENT: ActionOutcome = ActionOutcome::Acknowledged { via: Via::Standard };

fn stale(s: Stale) -> ActionOutcome {
    ActionOutcome::NotSent(NotSent::Stale(s))
}

/// Ends only sessions the tests opened themselves, told apart as the monitor lists them.
#[tokio::test]
async fn an_end_reaches_only_the_session_the_row_showed() {
    with_database("an_end_reaches_only_the_session_the_row_showed", |url| async move {
        let mut head = Conn::open(&url, "zz-mon-head").await;
        head.run(TABLE).await;
        head.run("BEGIN TRAN; UPDATE dbo.zz_t SET v = 1 WHERE id = 1").await;
        let mut m = Conn::monitor(&url).await;
        let target = m.target("zz-mon-head").await;
        // Another connection of the number, and one a pool handed on: nothing is sent.
        let other = ActionTarget {
            key: SessionKey { started: target.key.started.map(|t| Timestamp(t.0 - 10_000)), ..target.key },
            ..target.clone()
        };
        assert_eq!(m.act(END, &other).await, stale(Stale::SessionReplaced));
        let handed_on = ActionTarget { thread: target.thread.map(|t| t - 10_000), ..target.clone() };
        assert_eq!(m.act(END, &handed_on).await, stale(Stale::HandedOn));
        for unknown in [
            ActionTarget { thread: None, ..target.clone() },
            ActionTarget { key: SessionKey { started: None, ..target.key }, ..target.clone() },
        ] {
            assert_eq!(m.act(END, &unknown).await, stale(Stale::CannotTell));
        }
        let cancel = m.act(ActionKind::Cancel, &target).await;
        assert_eq!(cancel, ActionOutcome::Failed(DbError::NotSupported));
        let there = m.follow(&target).await.unwrap();
        assert_eq!(there.row.as_ref().map(|r| r.key), Some(target.key), "none of these ended it");
        head.run("UPDATE dbo.zz_t SET v = 2 WHERE id = 2").await;
        // The session itself.
        assert_eq!(m.act(END, &target).await, SENT);
        let start = Instant::now();
        while action::confirm(END, &target, &m.follow(&target).await.unwrap()) != Confirmation::Gone {
            assert!(start.elapsed() < Duration::from_secs(10), "it is still there");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(m.act(END, &target).await, stale(Stale::SessionGone));
        let mut side = Conn::open(&url, "zz-mon-side").await;
        side.run("IF EXISTS (SELECT 1 FROM dbo.zz_t WHERE v <> 0) THROW 50000, 'not rolled back', 1").await;
    })
    .await;
}

#[tokio::test]
async fn the_monitors_own_session_and_the_servers_are_never_ended() {
    with_database("the_monitors_own_session_and_the_servers_are_never_ended", |url| async move {
        let mut m = Conn::monitor(&url).await;
        let s = m.tick(TICK).await.unwrap();
        let own = s.sessions.unwrap().rows.into_iter().find(|r| r.monitor).unwrap();
        let mut target = ActionTarget { key: own.key, user: None, thread: own.thread, stamp: None };
        assert_eq!(m.act(END, &target).await, ActionOutcome::NotSent(NotSent::OwnConnection));
        // The server's own sessions, below 51: the batch sees that before it would send anything. Some of them end and
        // start again all the time, so one may be missing at that moment.
        let mut there = 0;
        for id in 1..=20 {
            target.key.id = id;
            match m.act(END, &target).await {
                ActionOutcome::NotSent(NotSent::Stale(Stale::SessionReplaced)) => there += 1,
                other => assert_eq!(other, stale(Stale::SessionGone), "session {id}"),
            }
        }
        assert!(there > 0, "none of the server's own sessions was seen");
        target.key.id = 32_000;
        assert_eq!(m.act(END, &target).await, stale(Stale::SessionGone));
        m.tick(TICK).await.expect("the monitor still reads");
    })
    .await;
}

#[tokio::test]
async fn a_rollback_is_followed_until_the_session_is_gone() {
    with_database("a_rollback_is_followed_until_the_session_is_gone", |url| async move {
        let mut busy = Conn::open(&url, "zz-mon-busy").await;
        busy.run(TABLE).await;
        busy.send("BEGIN TRAN; UPDATE dbo.zz_t SET v = 1; UPDATE dbo.zz_t SET v = 2; WAITFOR DELAY '00:00:30'");
        let mut m = Conn::monitor(&url).await;
        let waits_now = |r: &SessionRow| r.wait.as_ref().is_some_and(|w| w.name == "WAITFOR");
        m.when(|l| of(l, "zz-mon-busy").is_some_and(waits_now)).await;
        let target = m.target("zz-mon-busy").await;
        assert_eq!(m.act(END, &target).await, SENT);
        let start = Instant::now();
        loop {
            match action::confirm(END, &target, &m.follow(&target).await.unwrap()) {
                Confirmation::Gone => break,
                Confirmation::RollingBack(_) | Confirmation::MayBeRollingBack | Confirmation::StillThere => {}
                other => panic!("{other:?}"),
            }
            assert!(start.elapsed() < Duration::from_secs(20), "it is still there");
        }
    })
    .await;
}

#[tokio::test]
async fn an_end_without_the_permission_or_the_sight_of_others_sends_nothing() {
    with_database("an_end_without_the_permission", |url| async move {
        let n = name();
        let mut master = Conn::open(&at(&url, None, "master"), "zz-mon-granting").await;
        master.run(&format!("CREATE LOGIN [{n}] WITH PASSWORD = '{PASSWORD}', CHECK_POLICY = OFF")).await;
        master.run(&format!("GRANT VIEW SERVER PERFORMANCE STATE TO [{n}]")).await;
        let login = at(&url, Some(&n), "master");
        // Even its own login's other session needs the permission.
        let _side = Conn::open(&login, "zz-mon-side").await;
        let mut m = Conn::monitor(&login).await;
        let target = m.target("zz-mon-side").await;
        let refused = ActionOutcome::NotSent(NotSent::Refused(Denied::OnlyGrant(&["ALTER ANY CONNECTION"])));
        assert_eq!(m.act(END, &target).await, refused);
        // A login that no longer sees others would find none: it is not said to have ended.
        master.run(&format!("REVOKE VIEW SERVER PERFORMANCE STATE FROM [{n}]")).await;
        let needs = DbError::MonitorNeeds("VIEW SERVER PERFORMANCE STATE");
        assert_eq!(m.act(END, &target).await, ActionOutcome::Failed(needs.clone()));
        assert_eq!(m.follow(&target).await, Err(needs));
        // With the permission to end, but on a read-only profile's session, nothing goes either.
        master.run(&format!("GRANT VIEW SERVER PERFORMANCE STATE TO [{n}]")).await;
        let mut looks = Conn::try_open(&login, SessionRole::Monitor, "zz-mon", true).await.expect("a proved login");
        assert_eq!(looks.act(END, &target).await, ActionOutcome::NotSent(NotSent::ReadOnly));
        assert!(m.follow(&target).await.unwrap().row.is_some(), "none of these ended it");
    })
    .await;
}

#[tokio::test]
async fn a_query_session_names_its_row_and_its_own_question_is_told_apart() {
    with_database("a_query_session_names_its_row", |url| async move {
        let mut tab = Conn::open(&url, "zz-mon-tab").await;
        tab.run(TABLE).await;
        tab.run("BEGIN TRAN; UPDATE dbo.zz_t SET v = 1 WHERE id = 1").await;
        let mut m = Conn::monitor(&url).await;
        for _ in 0..2 {
            tab.session.send(DbCommand::ServerSession { request: 7 });
            let own = loop {
                if let DbEvent::ServerSession { request: 7, own, .. } = tab.event().await {
                    break own;
                }
            };
            let s = m.when(|l| of(l, "zz-mon-tab").is_some()).await;
            let r = of(s.sessions.as_ref().unwrap(), "zz-mon-tab").unwrap();
            assert_eq!(own, OwnSession::Direct { id: r.key.id, login: r.thread });
            assert!(r.thread.is_some());
            assert_eq!(r.state, SessionState::IdleInTx);
            assert!(r.query.is_none() && r.extra.iter().any(|e| e.key == ExtraKey::OwnCheck), "{r:?}");
        }
        // A statement alone inside the transaction is the session's last batch itself.
        tab.run("UPDATE dbo.zz_t SET v = 2 WHERE id = 2").await;
        let s = m.when(|l| of(l, "zz-mon-tab").is_some_and(|r| r.query.is_some())).await;
        let r = of(s.sessions.as_ref().unwrap(), "zz-mon-tab").unwrap();
        assert!(r.query.as_ref().unwrap().text.contains("UPDATE"), "{:?}", r.query);
        tab.run("ROLLBACK").await;
    })
    .await;
}
