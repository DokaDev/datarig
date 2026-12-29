use super::*;
use datarig_core::monitor::SessionsWanted;
use std::time::Duration;

fn want(sessions: bool, locks: bool, server: bool) -> Want {
    let sessions = sessions.then_some(SessionsWanted { idle: true });
    Want { sessions, locks, server, limit: Duration::from_secs(5) }
}

#[test]
fn a_tick_asks_for_what_is_wanted_and_the_waits_with_every_session_list() {
    let count = |s, l, i| tick(&want(s, l, i)).len();
    assert_eq!((count(false, false, false), count(false, false, true)), (1, 2));
    assert_eq!((count(true, false, false), count(false, true, false), count(true, true, true)), (3, 3, 4));
    assert_eq!(tick(&want(true, false, false))[2], waits());
}

#[test]
fn nothing_reads_the_lock_table_or_a_name_that_waits_for_a_lock() {
    let mut all = tick(&want(true, true, true));
    all.extend([probe(), query_text(57)]);
    for sql in all {
        assert!(!sql.contains("dm_tran_locks") && !sql.contains("OBJECT_NAME"), "{sql}");
        assert!(sql.starts_with("SELECT ") || sql.starts_with("WITH "), "{sql}");
        assert!(!sql.contains(';'), "one statement: {sql}");
    }
}
