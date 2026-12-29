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
    let object = Named::Object { database: 7, id: 5 };
    all.extend([probe(), query_text(57), databases(&[7, 8]), names("shop", &[object])]);
    for sql in all {
        assert!(!sql.contains("dm_tran_locks") && !sql.contains("OBJECT_NAME"), "{sql}");
        assert!(sql.starts_with("SELECT ") || sql.starts_with("WITH "), "{sql}");
        assert!(!sql.contains(';'), "one statement: {sql}");
    }
}

#[test]
fn a_databases_name_is_quoted_and_a_kind_without_objects_asks_for_none() {
    let sql = names("odd]db", &[Named::Hobt { database: 7, id: 5 }, Named::Hobt { database: 7, id: 6 }]);
    assert!(sql.contains("[odd]]db].sys.partitions") && sql.contains("p.hobt_id IN (5, 6)"), "{sql}");
    assert!(sql.contains("o.object_id IN (NULL)"), "{sql}");
}
