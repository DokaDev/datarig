use super::*;
use datarig_core::engine::Fact;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn it_serves_sqlite_and_offers_nothing_yet() {
    let d = SqliteDriver;
    assert_eq!(d.engines(), &[EngineId::Sqlite]);
    let caps = d.capabilities();
    assert!(!caps.manual_commit);
    assert!(!caps.server_paging && !caps.introspection && !caps.export && !caps.monitor);
    assert_eq!((caps.explain, caps.edit), (None, None));
    // Manual commit is the engine's rule, not the driver's.
    assert!(matches!(EngineId::Sqlite.spec().tx.manual_commit(), Fact::No(_)));
}

#[test]
fn every_session_fails_before_anything_is_opened() {
    for role in [SessionRole::Query, SessionRole::Meta, SessionRole::Monitor] {
        let (events, mut rx) = unbounded_channel();
        let opts = ConnectOptions::new(100, role, "test");
        let session = SqliteDriver.connect(&ConnectionConfig::default(), role, opts, events);
        match rx.try_recv() {
            Ok(DbEvent::ConnectFailed { error: DbError::NotBuilt, auth: false }) => {}
            other => panic!("{role:?}: {other:?}"),
        }
        // Nothing else comes, and a command sent goes nowhere.
        assert!(rx.try_recv().is_err(), "{role:?}");
        session.cancel();
        session.close();
    }
}

#[tokio::test]
async fn the_test_connection_fails_before_anything_is_opened() {
    let r = SqliteDriver.ping(&ConnectionConfig::default(), Duration::from_secs(1), None).await;
    assert_eq!(r, Err(PingError::Failed(DbError::NotBuilt)));
}
