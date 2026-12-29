use super::*;
use crate::open::PathRefused;
use datarig_core::engine::Fact;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn it_serves_sqlite_and_offers_what_it_does() {
    let d = SqliteDriver;
    assert_eq!(d.engines(), &[EngineId::Sqlite]);
    let caps = d.capabilities();
    assert!(caps.server_paging && caps.reads_held_to_end);
    assert!(caps.manual_commit);
    assert!(caps.introspection && caps.key_metadata && caps.structure && caps.ddl);
    assert!(!caps.contexts, "one file, one database");
    assert!(caps.export, "a table's rows are exported");
    assert!(!caps.monitor);
    assert_eq!(
        (caps.explain, caps.edit),
        (Some(datarig_core::driver::ExplainFormat::SqliteQueryPlan), Some(datarig_core::driver::EditFormat::Sqlite))
    );
    // Manual commit is the engine's rule, not the driver's.
    assert!(matches!(EngineId::Sqlite.spec().tx.manual_commit(), Fact::Known(())));
}

#[test]
fn a_profile_without_a_file_fails_before_anything_is_opened() {
    for role in [SessionRole::Query, SessionRole::Meta] {
        let (events, mut rx) = unbounded_channel();
        let opts = ConnectOptions::new(100, role, "test");
        let session = SqliteDriver.connect(&ConnectionConfig::default(), role, opts, events);
        match rx.try_recv() {
            Ok(DbEvent::ConnectFailed { error: DbError::DatabaseFile { path, refused }, auth: false }) => {
                assert_eq!((path.as_str(), refused), ("", PathRefused::Empty), "{role:?}");
            }
            other => panic!("{role:?}: {other:?}"),
        }
        assert!(rx.try_recv().is_err(), "{role:?}");
        session.cancel();
        session.close();
    }
}

/// A connection that ended while a session of it was about to open: the file is not opened.
#[test]
fn a_session_of_a_connection_that_ended_opens_nothing() {
    let files = datarig_core::driver::Files::default();
    files.end();
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(100, SessionRole::Query, "test").files(files);
    let cfg = ConnectionConfig { path: Some("/no/such/file.db".into()), ..ConnectionConfig::default() };
    let _session = SqliteDriver.connect(&cfg, SessionRole::Query, opts, events);
    assert!(matches!(rx.try_recv(), Ok(DbEvent::ConnectFailed { error: DbError::Closed, auth: false })));
}

#[test]
fn a_monitor_session_is_not_offered() {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(100, SessionRole::Monitor, "test");
    let cfg = ConnectionConfig { path: Some("/no/such/file.db".into()), ..ConnectionConfig::default() };
    let _session = SqliteDriver.connect(&cfg, SessionRole::Monitor, opts, events);
    assert!(matches!(rx.try_recv(), Ok(DbEvent::ConnectFailed { error: DbError::NotSupported, auth: false })));
}

#[tokio::test]
async fn the_test_connection_of_a_profile_without_a_file_fails() {
    let r = SqliteDriver.ping(&ConnectionConfig::default(), Duration::from_secs(1), None).await;
    assert!(matches!(r, Err(PingError::Failed(DbError::DatabaseFile { refused: PathRefused::Empty, .. }))), "{r:?}");
}
