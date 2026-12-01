use super::*;
use datarig_core::engine::Fact;

#[test]
fn it_serves_sql_server_and_offers_nothing_yet() {
    let d = MssqlDriver;
    assert_eq!(d.engines(), &[EngineId::SqlServer]);
    let caps = d.capabilities();
    assert!(!caps.server_paging && !caps.reads_held_to_end && !caps.manual_commit);
    assert!(!caps.introspection && !caps.key_metadata && !caps.structure && !caps.ddl && !caps.contexts);
    assert!(!caps.export && !caps.monitor);
    assert_eq!((caps.explain, caps.edit), (None, None));
    // Manual commit is the engine's rule, not the driver's.
    assert!(matches!(EngineId::SqlServer.spec().tx.manual_commit(), Fact::No(_)));
}

#[test]
fn every_session_fails_before_anything_is_sent() {
    for role in [SessionRole::Query, SessionRole::Meta, SessionRole::Monitor] {
        let (events, mut rx) = unbounded_channel();
        let opts = ConnectOptions::new(100, role, "test");
        let session = MssqlDriver.connect(&ConnectionConfig::default(), role, opts, events);
        assert!(
            matches!(rx.try_recv(), Ok(DbEvent::ConnectFailed { error: DbError::NotBuilt, auth: false })),
            "{role:?}"
        );
        assert!(rx.try_recv().is_err(), "{role:?}");
        session.cancel();
        session.close();
    }
}

#[tokio::test]
async fn the_test_connection_fails_before_anything_is_sent() {
    let r = MssqlDriver.ping(&ConnectionConfig::default(), Duration::from_secs(1), None).await;
    assert!(matches!(r, Err(PingError::Failed(DbError::NotBuilt))), "{r:?}");
}
