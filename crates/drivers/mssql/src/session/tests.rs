use super::*;
use tiberius::error::Error;

#[test]
fn severe_errors_and_broken_connections_end_the_session() {
    assert!(!fatal(16) && !fatal(19));
    assert!(fatal(20) && fatal(25));
    assert!(ends_session(&Error::Io { kind: std::io::ErrorKind::ConnectionReset, message: "reset".into() }));
    assert!(!ends_session(&Error::Conversion("not a number".into())));
}

#[test]
fn a_cancel_marks_its_run_and_a_dropped_canceller_wakes_the_session() {
    let c = Arc::new(MssqlCanceller::new());
    let (mark, wake) = (c.mark.clone(), c.wake.clone());
    assert!(!mark.begin());
    c.cancel(1);
    assert!(mark.asked());
    let alive = Arc::downgrade(&c);
    drop(c);
    assert_eq!(alive.strong_count(), 0);
    // The permit the drop left wakes the next wait at once.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), wake.notified()).await.expect("woken") });
}
