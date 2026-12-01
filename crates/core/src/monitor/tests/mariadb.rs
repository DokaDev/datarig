//! MariaDB's probe and ticks as a live MariaDB 11.4.13 answered them (`mariadb114_*`): its own
//! server line and lock waits, the rest read as MySQL's.

use super::*;
use crate::driver::DbError;
use crate::monitor::format::MariaDbMonitor;
use crate::monitor::locks::{Blame, Holder};

/// A fixture of `../fixtures`.
macro_rules! at {
    ($name:literal) => {
        load(include_str!(concat!("../fixtures/", $name, ".json")))
    };
}

const ALL: Want = Want { sessions: Some(IDLE), locks: true, server: true, limit: std::time::Duration::from_secs(5) };

/// The account `root` (every privilege; the performance schema on).
fn root() -> MariaDbMonitor {
    decode::mariadb::probe(&at!("mariadb114_root/probe")).unwrap()
}

#[test]
fn the_probe_reads_mariadb_and_what_the_account_may() {
    let m = root();
    assert_eq!(
        (m.version, m.user.as_str(), m.performance_schema, m.flavour),
        (110413, "root", true, Flavour::Standard)
    );
    assert_eq!(
        (m.process, m.innodb_trx, m.metadata_locks, m.statements, m.threads),
        (Readable::Yes, Readable::Yes, Readable::Yes, Readable::Yes, Readable::Yes)
    );
    assert!(!m.unconfirmed, "the driver's to set");
    let u = decode::mariadb::probe(&at!("mariadb114_unprivileged/probe")).unwrap();
    assert_eq!(
        (u.user.as_str(), u.process, u.innodb_trx, u.metadata_locks, u.statements, u.threads),
        ("datarig", Readable::Unknown, Readable::Refused, Readable::Refused, Readable::Refused, Readable::Refused)
    );
    // MySQL's reads of the same tables: no MySQL version gate holds.
    let family = m.family();
    assert_eq!(family.version, 0);
    assert!(!family.ps_processlist() && !family.lock_waits() && !family.version_confirmed);
}

#[test]
fn the_family_probe_tells_mysql_from_mariadb_and_too_old_ones() {
    assert!(
        matches!(decode::family_probe(&at!("mariadb114_root/probe")), Ok(MonitorFormat::MariaDb(m)) if m == root())
    );
    let mysql = decode::mysql::probe(&at!("my84_root/probe")).unwrap();
    assert!(matches!(decode::family_probe(&at!("my84_root/probe")), Ok(MonitorFormat::MySql(my)) if my == mysql));
    let with_line = |line: &str| {
        let mut answers = at!("mariadb114_root/probe");
        let Answer::Rows(rows) = &mut answers[0] else { unreachable!() };
        rows[0][0] = Some(line.to_owned());
        answers
    };
    for (line, server) in [("10.5.27-MariaDB-log", "MariaDB 10.5.27"), ("5.5.5-10.4.34-MariaDB", "MariaDB 10.4.34")] {
        assert_eq!(
            decode::family_probe(&with_line(line)),
            Err(DbError::VersionUnsupported { server: server.into(), needed: "MariaDB 10.6".into() })
        );
    }
    assert_eq!(decode::mariadb::probe(&with_line("10.6.0-MariaDB")).map(|m| m.version), Ok(100600));
    // MySQL's own line is not MariaDB's.
    assert!(matches!(decode::mariadb::probe(&with_line("8.4.11")), Err(DecodeError::Malformed { .. })));
    let failed = [Answer::Error { code: Some(2013), message: "lost".into() }];
    assert!(matches!(decode::mariadb::probe(&failed), Err(DecodeError::ProbeFailed(_))));
}

#[test]
fn a_tick_reads_the_server_line_by_name() {
    let s = decode::mariadb::tick(
        &root(),
        &Want { locks: false, ..ALL },
        &rows(at!("mariadb114_locks/tick")),
        None,
        Own::default(),
    )
    .unwrap();
    let server = s.server.unwrap();
    assert_eq!(server.version, "11.4.13-MariaDB-ubu2404 mariadb.org binary distribution");
    assert!(!server.read_only);
    assert!(server.max_connections.is_some() && server.cache_bytes.is_some() && server.started.is_some());
    let extra: Vec<(ExtraKey, &str)> = server.extra.iter().map(|e| (e.key, e.value.as_str())).collect();
    assert_eq!(
        extra.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
        [ExtraKey::ServerId, ExtraKey::LogBin, ExtraKey::PerformanceSchema]
    );
    assert!(extra.contains(&(ExtraKey::PerformanceSchema, "ON")));
    // The counters MariaDB keeps (it has no `Performance_schema_` lost counters of MySQL's).
    let kinds: Vec<CounterKind> = s.sample.counters.iter().map(|c| c.kind).collect();
    assert!(kinds.contains(&CounterKind::Statements) && kinds.contains(&CounterKind::Selects));
    let list = s.sessions.unwrap();
    assert!(list.rows.iter().any(|r| r.monitor));
    assert!(s.hidden.is_empty(), "{:?}", s.hidden);
}

#[test]
fn a_missing_setting_is_absent_and_read_only_has_its_new_values() {
    let mut rows = rows(at!("mariadb114_locks/tick"));
    let at = rows.len() - 2;
    rows[at].retain(|r| !matches!(r[0].as_deref(), Some("log_bin" | "max_connections")));
    for r in &mut rows[at] {
        if r[0].as_deref() == Some("read_only") {
            r[1] = Some("NO_LOCK".into());
        }
    }
    let s = decode::mariadb::tick(&root(), &Want { locks: false, ..ALL }, &rows, None, Own::default()).unwrap();
    let server = s.server.unwrap();
    assert!(server.read_only);
    assert_eq!(server.max_connections, None);
    assert!(!server.extra.iter().any(|e| e.key == ExtraKey::LogBin));
    // Not a number where one belongs: an error, never a guess.
    let mut rows = rows.clone();
    rows[at].push(vec![Some("innodb_buffer_pool_size".into()), Some("lots".into())]);
    rows[at].retain(|r| r[1].as_deref() != Some("134217728"));
    assert!(decode::mariadb::server_info(&rows[at - 1..at + 2]).is_err());
}

#[test]
fn an_unprivileged_account_is_told_what_it_cannot_see() {
    let u = decode::mariadb::probe(&at!("mariadb114_unprivileged/probe")).unwrap();
    let s = decode::mariadb::tick(
        &u,
        &Want { locks: false, ..ALL },
        &rows(at!("mariadb114_unprivileged/tick")),
        None,
        Own::default(),
    )
    .unwrap();
    assert!(s.hidden.contains(&Hidden { part: Part::OtherSessions, need: Need::Grant("PROCESS") }), "{:?}", s.hidden);
    assert!(s.hidden.contains(&Hidden { part: Part::TransactionState, need: Need::Grant("PROCESS") }));
    // Without `INNODB_TRX` the row lock waits are not read, and say what would show them.
    assert_eq!(decode::mariadb::row_waits(&u), Some(Need::Grant("PROCESS")));
    let (locks, hidden) =
        decode::mysql::locks_with(&[], &u.family(), decode::mariadb::row_waits(&u), Timestamp(1)).unwrap();
    assert!(locks.waits.is_empty());
    assert_eq!(
        hidden,
        [
            Hidden { part: Part::RowLockWaits, need: Need::Grant("PROCESS") },
            Hidden { part: Part::MetadataLockWaits, need: Need::Grant("SELECT on performance_schema") },
        ]
    );
}

/// A row held in an open transaction (`HOLDER`), an update waiting for it (`WAITER`) and an
/// `ALTER TABLE` waiting for the table both hold (`ALTER`), recorded on zz_ objects.
const HOLDER: i64 = 134558;
const WAITER: i64 = 134559;
const ALTER: i64 = 134562;

#[test]
fn lock_waits_name_their_holders() {
    let m = root();
    let s = decode::mariadb::tick(
        &m,
        &ALL,
        &rows(at!("mariadb114_locks/tick")),
        Some(&at!("mariadb114_locks/locks")),
        Own::default(),
    )
    .unwrap();
    let locks = s.locks.unwrap();
    let row = locks.waits_of(WAITER).next().unwrap();
    assert_eq!((row.holders[0].holder.clone(), row.holders[0].blame), (Holder::Session(HOLDER), Blame::Proven));
    let alter = locks.waits_of(ALTER).next().unwrap();
    assert_eq!((alter.object.kind.as_str(), alter.mode.as_str()), ("TABLE", "EXCLUSIVE"));
    let holders: Vec<Holder> = alter.holders.iter().map(|h| h.holder.clone()).collect();
    assert_eq!(holders, [Holder::Session(HOLDER), Holder::Session(WAITER)]);
    let sessions = s.sessions.unwrap();
    let waiter = sessions.rows.iter().find(|r| r.key.id == WAITER).unwrap();
    assert_eq!(waiter.wait.as_ref().map(|w| w.name.as_str()), Some("row lock"));
}

/// With the performance schema off (as MariaDB ships), whether an idle session holds a
/// transaction is not told, and the setting that would tell it is the performance schema's.
#[test]
fn without_the_performance_schema_it_says_so() {
    let m = MariaDbMonitor {
        performance_schema: false,
        metadata_locks: Readable::Unknown,
        statements: Readable::Unknown,
        ..root()
    };
    let s = decode::mariadb::tick(
        &m,
        &ALL,
        &rows(at!("mariadb114_root/tick")),
        Some(&at!("mariadb114_root/locks_none")),
        Own::default(),
    )
    .unwrap();
    assert_eq!(
        s.hidden,
        [
            Hidden { part: Part::TransactionState, need: Need::Setting("performance_schema") },
            Hidden { part: Part::MetadataLockWaits, need: Need::Setting("performance_schema") },
        ]
    );
    assert!(s.locks.is_some_and(|l| l.waits.is_empty()));
}
