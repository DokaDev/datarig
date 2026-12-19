use super::*;
use datarig_core::engine::Fact;
use datarig_core::transport::TcpDialer;

#[test]
fn it_serves_sql_server_and_runs_statements_whose_held_results_are_read_to_their_end() {
    let d = MssqlDriver;
    assert_eq!(d.engines(), &[EngineId::SqlServer]);
    let caps = d.capabilities();
    assert!(caps.reads_held_to_end);
    assert!(!caps.server_paging && caps.manual_commit);
    assert!(caps.introspection && caps.key_metadata && caps.structure && caps.ddl);
    // A session opens in a database of the caller's choice.
    assert!(caps.contexts);
    assert!(caps.export && !caps.monitor);
    let edit = Some(datarig_core::driver::EditFormat::Mssql);
    assert_eq!((caps.explain, caps.edit), (Some(datarig_core::driver::ExplainFormat::MssqlShowplanXml), edit));
    // Manual commit is the engine's rule, not the driver's.
    assert!(matches!(EngineId::SqlServer.spec().tx.manual_commit(), Fact::Known(())));
}

/// A profile whose sessions would go through a dialer that counts its dials.
fn through(dialer: &Arc<TcpDialer>, role: SessionRole, read_only: bool) -> ConnectOptions {
    let mut opts = ConnectOptions::new(100, role, "test");
    opts.read_only = read_only;
    opts.dialer = Some(DialerRef(dialer.clone()));
    opts
}

fn profile() -> ConnectionConfig {
    ConnectionConfig {
        driver: "sqlserver".into(),
        host: "127.0.0.1".into(),
        port: 1,
        user: "u".into(),
        ..ConnectionConfig::default()
    }
}

#[tokio::test]
async fn a_read_only_profile_is_refused_before_anything_is_sent() {
    for role in [SessionRole::Query, SessionRole::Meta] {
        let dialer = Arc::new(TcpDialer::default());
        let (events, mut rx) = unbounded_channel();
        let _session = MssqlDriver.connect(&profile(), role, through(&dialer, role, true), events);
        match rx.recv().await {
            Some(DbEvent::ConnectFailed { error: DbError::ReadOnlyNotOffered, auth: false }) => {}
            other => panic!("{role:?}: {other:?}"),
        }
        assert_eq!(dialer.dials.load(Ordering::SeqCst), 0, "{role:?}: nothing dialled");
    }
}

#[tokio::test]
async fn a_monitor_session_is_not_offered() {
    let dialer = Arc::new(TcpDialer::default());
    let (events, mut rx) = unbounded_channel();
    let role = SessionRole::Monitor;
    let _session = MssqlDriver.connect(&profile(), role, through(&dialer, role, false), events);
    assert!(matches!(rx.recv().await, Some(DbEvent::ConnectFailed { error: DbError::NotSupported, auth: false })));
    assert_eq!(dialer.dials.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_url_of_another_engine_fails_before_anything_is_sent() {
    let dialer = Arc::new(TcpDialer::default());
    let (events, mut rx) = unbounded_channel();
    let cfg = ConnectionConfig { dsn: Some("postgres://u@127.0.0.1:1/db".into()), ..profile() };
    let role = SessionRole::Query;
    let _session = MssqlDriver.connect(&cfg, role, through(&dialer, role, false), events);
    match rx.recv().await {
        Some(DbEvent::ConnectFailed { error: DbError::Settings(f), auth: false }) => {
            assert_eq!(f.detail, "not a sqlserver:// URL");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(dialer.dials.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_test_connection_of_a_server_that_is_not_there_fails() {
    let r = MssqlDriver.ping(&profile(), Duration::from_secs(5), None).await;
    assert!(matches!(r, Err(PingError::Failed(DbError::Connection(_)))), "{r:?}");
}

#[test]
fn only_a_monitor_session_or_a_read_only_profile_is_refused_at_once() {
    use SessionRole::{Meta, Monitor, Query};
    let table = [
        (Query, false, None),
        (Meta, false, None),
        (Query, true, Some(DbError::ReadOnlyNotOffered)),
        (Meta, true, Some(DbError::ReadOnlyNotOffered)),
        (Monitor, false, Some(DbError::NotSupported)),
        (Monitor, true, Some(DbError::NotSupported)),
    ];
    for (role, read_only, want) in table {
        assert_eq!(refused_at_once(role, read_only), want, "{role:?} {read_only}");
    }
}
