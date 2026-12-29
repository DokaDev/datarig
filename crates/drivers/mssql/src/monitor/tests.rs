use super::*;
use crate::connect;
use crate::session::MssqlCanceller;
use crate::target::Target;
use datarig_core::driver::SessionRole;
use datarig_core::profile::ConnectionConfig;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::unbounded_channel;

/// Against a real server (`DATARIG_TEST_MSSQL_URL`, see `tests/integration_mssql.rs`): no read of
/// the monitor's own can be made slow at will, so a batch that takes 20 seconds stands for one.
#[tokio::test]
async fn a_batch_past_its_limit_is_stopped_on_the_server_and_the_next_one_runs_at_once() {
    let Some(url) = std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|u| !u.is_empty()) else {
        assert!(!std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1"), "DATARIG_TEST_MSSQL_URL must be set");
        let _ = writeln!(std::io::stderr(), "SKIPPED: see integration_mssql.rs for the server to start");
        return;
    };
    let cfg = ConnectionConfig {
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let target = Target::of(&cfg).expect("a profile");
    let mut conn = connect::login(&target, None, "zz-mon-limit").await.map_err(|(e, _)| e).expect("a login").conn;
    connect::settle(&mut conn, SessionRole::Monitor, None, &[]).await.expect("its options");
    let (events, _events) = unbounded_channel();
    let (_commands, rx) = unbounded_channel();
    let canceller = Arc::new(MssqlCanceller::new());
    let mut s = Served::new(conn, events, rx, 100, &canceller, String::new());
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
