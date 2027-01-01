use super::*;
use crate::connect::{self, LoggedIn};
use crate::session::MssqlCanceller;
use crate::target::Target;
use datarig_core::driver::SessionRole;
use datarig_core::profile::ConnectionConfig;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The profile of the real server `var` names (`DATARIG_TEST_MSSQL_URL` and its administrator's,
/// see `tests/integration_mssql.rs`), or `None` where there is none.
fn server(var: &str) -> Option<ConnectionConfig> {
    let Some(url) = std::env::var(var).ok().filter(|u| !u.is_empty()) else {
        assert!(!std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1"), "{var} must be set");
        let _ = writeln!(std::io::stderr(), "SKIPPED: see integration_mssql.rs for the server to start");
        return None;
    };
    Some(ConnectionConfig {
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    })
}

async fn login(target: &Target, name: &str) -> LoggedIn {
    connect::login(target, None, name).await.map_err(|(e, _)| e).expect("a login")
}

/// A monitor session at `target`, and the ends of its channels, which keep it open.
async fn monitor(
    target: &Target,
) -> (Served, UnboundedReceiver<DbEvent>, UnboundedSender<DbCommand>, Arc<MssqlCanceller>) {
    let LoggedIn { mut conn, wire, .. } = login(target, "zz-mon-limit").await;
    connect::settle(&mut conn, SessionRole::Monitor, None, &[]).await.expect("its options");
    let (events, seen) = unbounded_channel();
    let (commands, rx) = unbounded_channel();
    let canceller = Arc::new(MssqlCanceller::new());
    (Served::new(conn, wire, events, rx, 100, &canceller, String::new()), seen, commands, canceller)
}

/// Against a real server (`DATARIG_TEST_MSSQL_URL`, see `tests/integration_mssql.rs`): no read of
/// the monitor's own can be made slow at will, so a batch that takes 20 seconds stands for one.
#[tokio::test]
async fn a_batch_past_its_limit_is_stopped_on_the_server_and_the_next_one_runs_at_once() {
    let Some(cfg) = server("DATARIG_TEST_MSSQL_URL") else { return };
    let (mut s, _events, _commands, _canceller) = monitor(&Target::of(&cfg).expect("a profile")).await;
    let mut own = Own::default();
    let start = Instant::now();
    let limit = Duration::from_millis(300);
    let slow = ["WAITFOR DELAY '00:00:20'; SELECT 1".to_string()];
    match read(&mut s, &slow, limit, &mut own).await {
        Err(Failure::Failed { code: None, error }) => assert_eq!(error, DbError::NoAnswer(limit)),
        Err(Failure::Failed { code, error }) => panic!("{code:?} {error:?}"),
        Err(Failure::Lost(e)) => panic!("the connection was given up: {e:?}"),
        Ok(rows) => panic!("{rows:?}"),
    }
    let Ok(rows) = read(&mut s, &["SELECT 1".to_string()], Duration::from_secs(10), &mut own).await else {
        panic!("the connection still reads");
    };
    assert_eq!(rows, [vec![vec![Some("1".to_string())]]]);
    assert!(start.elapsed() < Duration::from_secs(10), "it waited for the batch to end: {:?}", start.elapsed());
    assert_eq!(own.statements, 2);
}

/// A server that falls silent (here a way to it that carries nothing back any more) ends the
/// session soon after the limit, not after the time a query's cancel may take.
#[tokio::test]
async fn a_server_that_falls_silent_ends_the_session_soon_after_the_limit() {
    let Some(cfg) = server("DATARIG_TEST_MSSQL_URL") else { return };
    let mut target = Target::of(&cfg).expect("a profile");
    let there = (target.host.clone(), target.port);
    let way = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port");
    target.port = way.local_addr().expect("its address").port();
    target.host = "127.0.0.1".into();
    let silent = Arc::new(AtomicBool::new(false));
    let says = silent.clone();
    let carried = tokio::spawn(async move {
        let (near, _) = way.accept().await.expect("the monitor's connection");
        let (mut near_in, mut near_out) = near.into_split();
        let (mut far_in, mut far_out) = TcpStream::connect(there).await.expect("the server").into_split();
        let sent = tokio::spawn(async move { tokio::io::copy(&mut near_in, &mut far_out).await });
        let mut some = [0; 4096];
        while let Ok(n @ 1..) = far_in.read(&mut some).await {
            if !says.load(Ordering::Relaxed) && near_out.write_all(&some[..n]).await.is_err() {
                break;
            }
        }
        // The server closed: the way stays open, and silent.
        let _ = sent.await;
    });
    let (mut s, _events, _commands, _canceller) = monitor(&target).await;
    let mut own = Own::default();
    let one = ["SELECT 1".to_string()];
    assert!(read(&mut s, &one, Duration::from_secs(10), &mut own).await.is_ok(), "it carries both ways");
    silent.store(true, Ordering::Relaxed);
    let (start, limit) = (Instant::now(), Duration::from_millis(300));
    assert!(
        matches!(read(&mut s, &one, limit, &mut own).await, Err(Failure::Lost(e)) if e == DbError::NoAnswer(limit))
    );
    let took = start.elapsed();
    assert!(took < limit + STOP_WAIT + Duration::from_secs(2), "{took:?}");
    carried.abort();
}

/// The list asks for one character more than it holds, and the server cuts there: half of a
/// surrogate pair may be all that comes of the last character. Neither that, nor a statement
/// another program sent with half of one in it, ends the monitor's session or fails its read: a
/// running session, an idle one (whose last batch is read) and one with such a statement are shown.
#[tokio::test]
async fn half_of_a_pair_in_another_sessions_statement_fails_no_read() {
    let Some(cfg) = server("DATARIG_TEST_MSSQL_ADMIN_URL") else { return };
    let target = Target::of(&cfg).expect("a profile");
    // `statement`, padded so that the first half of the pair after it is unit 257.
    let cut = |statement: &str| format!("{statement} /*{}\u{1F600}*/", "a".repeat(256 - statement.len() - 3));
    let idle_text = cut("SELECT 1");
    let mut idle = login(&target, "zz-mon-idle").await.conn;
    idle.simple_query(idle_text.as_str()).await.expect("sent").into_results().await.expect("run");
    let running_text = cut("WAITFOR DELAY '00:00:30'");
    let broken = "DECLARE @s nvarchar(99) = N'WAITFOR DELAY ''00:00:30'' --' + NCHAR(55357) + N'z'; EXEC (@s)";
    let mut runs = Vec::new();
    for (name, sql) in [("zz-mon-running", running_text.clone()), ("zz-mon-broken", broken.to_string())] {
        let mut conn = login(&target, name).await.conn;
        runs.push(tokio::spawn(async move {
            let _ = conn.simple_query(sql).await.expect("sent").into_results().await;
        }));
    }
    let (mut s, _events, _commands, _canceller) = monitor(&target).await;
    let mut own = Own::default();
    let Ok(m) = probe(&mut s, &mut own).await else { panic!("the probe") };
    let want = Want {
        sessions: Some(datarig_core::monitor::SessionsWanted { idle: true }),
        locks: true,
        server: true,
        limit: Duration::from_secs(10),
    };
    let shown = |list: &datarig_core::monitor::SessionList, name: &str| {
        let row = list.rows.iter().find(|r| r.application.as_deref() == Some(name))?;
        row.query.as_ref().map(|q| (q.text.clone(), q.shortened))
    };
    let start = Instant::now();
    let list = loop {
        let list = match tick(&mut s, &m, &want, &mut own).await {
            Ok(snapshot) => snapshot.sessions.expect("sessions"),
            Err(Failure::Failed { error, .. } | Failure::Lost(error)) => panic!("{error:?}"),
        };
        if shown(&list, "zz-mon-running").is_some()
            && shown(&list, "zz-mon-broken").is_some_and(|q| q.0.starts_with("WAITFOR"))
        {
            break list;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{list:?}");
    };
    let held = |text: &str| Some((text.chars().take(256).collect::<String>(), true));
    assert_eq!(shown(&list, "zz-mon-idle"), held(&idle_text));
    assert_eq!(shown(&list, "zz-mon-running"), held(&running_text));
    assert_eq!(shown(&list, "zz-mon-broken"), Some(("WAITFOR DELAY '00:00:30' --\u{FFFD}z".to_string(), false)));
    runs.iter().for_each(|r| r.abort());
}

#[test]
fn only_a_lost_connection_fails_what_an_optional_read_is_for() {
    let failed = || Failure::Failed { code: Some(1222), error: DbError::Locked };
    assert!(matches!(optional(Ok(1)), Ok(Some(1))));
    assert!(matches!(optional::<i32>(Err(failed())), Ok(None)));
    assert!(matches!(optional::<i32>(Err(Failure::Lost(DbError::Closed))), Err(Failure::Lost(DbError::Closed))));
}

#[test]
fn only_what_proves_that_nothing_was_sent_says_so() {
    use datarig_core::monitor::action::Denied;
    use datarig_core::monitor::{Flavour, SessionKey, Timestamp};
    let m = MssqlMonitor { version: 16, may_end: true, flavour: Flavour::Standard };
    let key = SessionKey { id: 57, started: Some(Timestamp(1)) };
    let target = ActionTarget { key, user: None, thread: Some(1), stamp: None };
    let of = |answer| outcome(&m, &target, answer);
    let word = |w: &str| of(Ok(vec![vec![vec![Some(w.to_string())]]]));
    let code = |code| of(Err(Failure::Failed { code, error: DbError::Closed }));
    let stale = |s| ActionOutcome::NotSent(NotSent::Stale(s));
    let needs = ActionOutcome::Failed(DbError::MonitorNeeds("VIEW SERVER PERFORMANCE STATE"));
    assert_eq!(word("sent"), ActionOutcome::Acknowledged { via: Via::Standard });
    assert_eq!((word("gone"), word("replaced")), (stale(Stale::SessionGone), stale(Stale::SessionReplaced)));
    assert_eq!((word("handed on"), word("unseen")), (stale(Stale::HandedOn), needs.clone()));
    assert_eq!(word("closing"), stale(Stale::CannotTell));
    assert_eq!(word("own"), ActionOutcome::NotSent(NotSent::OwnConnection));
    let refused = ActionOutcome::NotSent(NotSent::Refused(Denied::OnlyGrant(&["ALTER ANY CONNECTION"])));
    assert_eq!((code(Some(6102)), code(Some(300))), (refused, needs));
    assert_eq!((code(Some(6106)), code(Some(6107))), (stale(Stale::SessionGone), stale(Stale::SessionReplaced)));
    // The answer is lost, cut short, or not one the batch gives: it may have been sent.
    for unknown in [
        code(None),
        code(Some(1205)),
        of(Err(Failure::Lost(DbError::Closed))),
        of(Ok(Vec::new())),
        of(Ok(vec![Vec::new()])),
        of(Ok(vec![vec![vec![None]]])),
        word("else"),
    ] {
        assert_eq!(unknown, ActionOutcome::OutcomeUnknown);
    }
}
