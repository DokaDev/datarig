use super::*;
use datarig_core::engine::{EngineFacts, EngineId, Fact, MyFacts, ServerFacts, Topology, Version, Why};
use datarig_core::monitor::Flavour;
use datarig_core::monitor::decode::mysql::{
    CLOCK, METADATA_LOCKS, NAME_VALUE, PROBE, PROBE_LOCKS, PROBE_STATEMENTS, QUERY_TEXT, ROW_LOCK_WAITS, SERVER_INFO,
    SESSIONS,
};
use std::time::Duration;

fn my(version: u32, performance_schema: bool, readable: Readable) -> MySqlMonitor {
    MySqlMonitor {
        version,
        performance_schema,
        user: "datarig".into(),
        process: Readable::Unknown,
        innodb_trx: readable,
        metadata_locks: readable,
        statements: readable,
        threads: Readable::Yes,
        unconfirmed: false,
        version_confirmed: true,
        flavour: Flavour::Standard,
    }
}

/// A monitor connection's marker.
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

const IDLE: SessionsWanted = SessionsWanted { idle: true };
const NO_IDLE: SessionsWanted = SessionsWanted { idle: false };

/// Every statement of a version, each with the shape its decoder reads.
fn every(m: &MySqlMonitor) -> Vec<(&'static str, String, &'static [&'static str])> {
    let probe = probe();
    let shapes: [&'static [&'static str]; 7] =
        [PROBE, NAME_VALUE, &["PRIVILEGE_TYPE"], &["trx_id"], PROBE_LOCKS, PROBE_STATEMENTS, &["probe"]];
    let mut out: Vec<_> = probe.into_iter().zip(shapes).map(|(sql, shape)| ("probe", sql, shape)).collect();
    let info = server_info();
    out.push(("server info", info[0].clone(), SERVER_INFO));
    out.push(("server info uptime", info[1].clone(), NAME_VALUE));
    let c = counters(m);
    out.push(("clock", c[0].clone(), CLOCK));
    out.push(("status", c[1].clone(), NAME_VALUE));
    out.push(("sessions", sessions(m, IDLE).remove(0), SESSIONS));
    out.push(("sessions without idle", sessions(m, NO_IDLE).remove(0), SESSIONS));
    out.push(("query text", query_text(4211), QUERY_TEXT));
    let guarded: &'static [&'static str] = Vec::leak([SESSIONS, GUARD_MARKER].concat());
    out.push(("session before an action", guard(m, 63114, TOKEN), guarded));
    out.push(("session after an action", session(m, 63114), SESSIONS));
    out.push(("row lock waits", row_lock_waits(m), ROW_LOCK_WAITS));
    out.push(("metadata lock waits", metadata_lock_waits(), METADATA_LOCKS));
    out
}

fn variants() -> [(&'static str, MySqlMonitor); 4] {
    [
        ("8_0_17", my(80017, true, Readable::Yes)),
        ("8_0_22_no_trx", my(80022, true, Readable::Refused)),
        ("8_4", my(80411, true, Readable::Yes)),
        ("8_4_no_performance_schema", my(80411, false, Readable::Yes)),
    ]
}

#[test]
fn statements_per_version() {
    for (name, m) in variants() {
        let text: Vec<String> = every(&m).iter().map(|(n, sql, _)| format!("-- {n}\n{sql}\n")).collect();
        insta::assert_snapshot!(format!("mysql_{name}"), text.join("\n"));
    }
}

#[test]
fn every_provider_marker_is_asked_for_and_never_the_host_name() {
    let probe = probe().join("\n");
    for (marker, _) in MYSQL_MARKERS {
        match marker {
            Marker::Variable(name) => assert!(probe.contains(&format!("'{name}'")), "{name}"),
            Marker::Basedir(_) => assert!(probe.contains("'basedir'")),
            other => panic!("{other:?} is not a MySQL marker"),
        }
    }
    assert!(!probe.contains("hostname"));
    assert!(super::probe()[2].contains("PRIVILEGE_TYPE = 'PROCESS'"), "SUPER does not show sessions");
}

#[test]
fn idle_sessions_are_left_out_only_when_their_transactions_are_known() {
    let with = sessions(&my(80411, true, Readable::Yes), NO_IDLE).join("");
    assert!(with.contains("p.COMMAND <> 'Sleep' OR t.trx_id IS NOT NULL OR l.id IS NOT NULL"));
    for unknown in [Readable::Refused, Readable::Unknown] {
        let without = sessions(&my(80411, true, unknown), NO_IDLE).join("");
        assert!(!without.contains("WHERE"), "{without}");
    }
    // InnoDB transactions known, metadata locks not: a session may still hold a transaction.
    let locks_unknown = MySqlMonitor { metadata_locks: Readable::Refused, ..my(80411, true, Readable::Yes) };
    assert!(!sessions(&locks_unknown, NO_IDLE)[0].contains("p.COMMAND <> 'Sleep'"));
    assert!(sessions(&my(80021, true, Readable::Yes), IDLE)[0].contains("information_schema.PROCESSLIST"));
    assert!(sessions(&my(80022, true, Readable::Yes), IDLE)[0].contains("performance_schema.processlist"));
}

#[test]
fn a_running_statement_is_named_by_its_event_only_when_the_events_are_read() {
    let with = sessions(&my(80411, true, Readable::Yes), IDLE).remove(0);
    assert!(with.contains("IF(pt.INSTRUMENTED = 'YES', e.EVENT_ID, NULL) AS EVENT_ID"));
    assert!(with.contains("e.NESTING_EVENT_LEVEL = 0 AND e.END_EVENT_ID IS NULL"));
    // Without the events the thread is still read, from `threads`, where it is readable.
    let unknown = MySqlMonitor { statements: Readable::Unknown, ..my(80411, true, Readable::Yes) };
    let without = sessions(&unknown, IDLE).remove(0);
    assert!(without.contains("pt.THREAD_ID, NULL AS EVENT_ID") && !without.contains("events_statements"));
    let neither = MySqlMonitor { threads: Readable::Refused, ..unknown };
    let off = my(80411, false, Readable::Yes);
    for m in [neither, off] {
        let without = sessions(&m, IDLE).remove(0);
        assert!(without.contains("NULL AS THREAD_ID, NULL AS EVENT_ID") && !without.contains("events_statements"));
    }
    assert!(with.contains("MD5(p.INFO) AS info_md5"), "the whole text, not the list's start of it");
    assert!(probe()[5].contains("'events_statements_current'"));
}

#[test]
fn a_tick_reads_what_is_wanted_in_order() {
    let m = my(80411, true, Readable::Yes);
    let limit = Duration::from_secs(2);
    assert_eq!(tick(&m, &Want { sessions: None, locks: false, server: false, limit }), counters(&m));
    let statements = tick(&m, &Want { sessions: Some(IDLE), locks: false, server: true, limit });
    assert_eq!(statements.len(), 5);
    assert_eq!(statements[..2], counters(&m)[..]);
    assert_eq!(statements[2..3], sessions(&m, IDLE)[..]);
    assert_eq!(statements[3..], server_info()[..]);
    assert_eq!(super::limit(limit), "SET SESSION max_execution_time = 2000");
    assert_eq!(super::limit(Duration::ZERO), "SET SESSION max_execution_time = 1");
}

/// Whether the server is MariaDB, from its own version line. The monitor reads no MariaDB: on
/// one, only the probe's statements are sent, each still gives its decoder's columns, and the
/// probe's answers are refused as a server the monitor does not read. Says so on stderr.
async fn refused_as_mariadb(conn: &mut mysql_async::Conn, test: &str) -> bool {
    use mysql_async::prelude::Queryable;
    use std::io::Write;
    let line: String = conn.query_first("SELECT VERSION()").await.expect("version").expect("a row");
    if !line.contains("MariaDB") {
        return false;
    }
    let shapes: [&[&str]; 7] =
        [PROBE, NAME_VALUE, &["PRIVILEGE_TYPE"], &["trx_id"], PROBE_LOCKS, PROBE_STATEMENTS, &["probe"]];
    let mut answers = Vec::new();
    for (sql, shape) in probe().into_iter().zip(shapes) {
        let result = conn.query_iter(sql.as_str()).await.unwrap_or_else(|e| panic!("probe {sql}: {e}"));
        let columns: Vec<String> = result.columns_ref().iter().map(|c| c.name_str().into_owned()).collect();
        let rows: Vec<mysql_async::Row> = result.collect_and_drop().await.expect("the probe's rows");
        assert_eq!(columns, shape, "probe {sql}");
        let cell = |v: mysql_async::Value| match v {
            mysql_async::Value::NULL => None,
            mysql_async::Value::Bytes(b) => Some(String::from_utf8_lossy(&b).into_owned()),
            other => Some(other.as_sql(false)),
        };
        answers.push(datarig_core::monitor::decode::Answer::Rows(
            rows.into_iter().map(|r| r.unwrap().into_iter().map(cell).collect()).collect(),
        ));
    }
    let decoded = datarig_core::monitor::decode::mysql::probe(&answers);
    assert!(
        matches!(&decoded, Err(datarig_core::monitor::decode::DecodeError::NotRead(l)) if l.starts_with("MariaDB ")),
        "{decoded:?}"
    );
    // Written to the real stderr handle so it is visible even with output capture.
    let _ = writeln!(
        std::io::stderr(),
        "MARIADB {test}: no monitor statement past the probe, the monitor does not read MariaDB"
    );
    true
}

/// Each statement of every variant gives exactly the columns its decoder reads, in order, on
/// the real server (`DATARIG_TEST_MYSQL_ADMIN_URL`, an account that may read them all). They
/// only read; the older versions' statements read tables the newer servers still have.
#[tokio::test]
async fn every_statement_gives_its_decoders_columns() {
    let url = match std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            let required = std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1");
            assert!(!required, "DATARIG_TEST_MYSQL_ADMIN_URL must be set");
            eprintln!("SKIPPED every_statement_gives_its_decoders_columns: set DATARIG_TEST_MYSQL_ADMIN_URL");
            return;
        }
    };
    use mysql_async::prelude::Queryable;
    let opts =
        mysql_async::OptsBuilder::from_opts(mysql_async::Opts::from_url(&url).expect("a URL")).prefer_socket(false);
    let mut conn = mysql_async::Conn::new(opts).await.expect("connect");
    if refused_as_mariadb(&mut conn, "every_statement_gives_its_decoders_columns").await {
        let _ = conn.disconnect().await;
        return;
    }
    for (variant, m) in variants() {
        for (name, sql, shape) in every(&m) {
            let result = conn.query_iter(sql.as_str()).await.unwrap_or_else(|e| panic!("{variant} {name}: {e}"));
            let columns: Vec<String> = result.columns_ref().iter().map(|c| c.name_str().into_owned()).collect();
            drop(result.drop_result().await);
            assert_eq!(columns, shape, "{variant} {name}");
        }
    }
    let _ = conn.disconnect().await;
}

/// The statements that act, and the read of a statement's end.
#[test]
fn action_statements() {
    let text = [
        ("cancel", kill(ActionKind::Cancel, 63114)),
        ("terminate", kill(ActionKind::Terminate, 63114)),
        ("procedure", call("mysql.rds_kill_query", 63114)),
        ("statement errno", statement_errno(63154, 1207)),
    ]
    .map(|(name, sql)| format!("-- {name}\n{sql}\n"));
    insta::assert_snapshot!("actions", text.join("\n"));
}

#[test]
fn the_read_before_an_action_tells_the_statement_as_the_tick_does() {
    let m = my(80411, true, Readable::Yes);
    let before = guard(&m, 63114, TOKEN);
    let tick = sessions(&m, IDLE).remove(0);
    for part in [
        "IF(pt.INSTRUMENTED = 'YES', e.EVENT_ID, NULL) AS EVENT_ID",
        "e.NESTING_EVENT_LEVEL = 0 AND e.END_EVENT_ID IS NULL",
        "MD5(p.INFO) AS info_md5",
        "p.COMMAND, p.TIME",
        "FROM performance_schema.processlist p",
    ] {
        assert!(before.contains(part) && tick.contains(part), "{part}");
    }
    assert!(before.contains("WHERE p.ID IN (63114, CONNECTION_ID())"), "{before}");
    assert!(!before.contains("INNODB_TRX") && !before.contains("metadata_locks"), "{before}");
    let old = guard(&my(80017, true, Readable::Yes), 1, TOKEN);
    assert!(old.contains("FROM information_schema.PROCESSLIST p"), "{old}");
    let weak = guard(&my(80411, false, Readable::Yes), 1, TOKEN);
    assert!(weak.contains("NULL AS THREAD_ID, NULL AS EVENT_ID") && weak.contains("MD5(p.INFO)"), "{weak}");
    assert!(session(&m, 63114).contains("INNODB_TRX"), "the follow-up reads the tick's columns");
}

/// The thread is read wherever `performance_schema.threads` is, also with the statement events
/// off or refused: it tells a session apart from a later one given the same id.
#[test]
fn the_thread_is_read_without_the_statement_events() {
    let no_events = MySqlMonitor { statements: Readable::Refused, ..my(80411, true, Readable::Yes) };
    for sql in [sessions(&no_events, IDLE).remove(0), guard(&no_events, 1, TOKEN), session(&no_events, 1)] {
        assert!(sql.contains("pt.THREAD_ID, NULL AS EVENT_ID"), "{sql}");
        assert!(sql.contains("LEFT JOIN performance_schema.threads pt ON pt.PROCESSLIST_ID = p.ID"), "{sql}");
        assert!(!sql.contains("events_statements_current"), "{sql}");
    }
    let no_threads = MySqlMonitor { threads: Readable::Refused, ..no_events.clone() };
    let sql = guard(&no_threads, 1, TOKEN);
    assert!(
        sql.contains("NULL AS THREAD_ID, NULL AS EVENT_ID") && !sql.contains("performance_schema.threads"),
        "{sql}"
    );
}

/// The read before an action also says the reading session's id and where its marker is; only
/// a marker as the driver makes them is written into it.
#[test]
fn the_read_before_an_action_names_the_monitors_marker() {
    let m = my(80411, true, Readable::Yes);
    let sql = guard(&m, 1, TOKEN);
    assert!(sql.contains("CONNECTION_ID() AS own_id"), "{sql}");
    assert!(sql.contains(&format!("{} AS marker", crate::session::marked_once(TOKEN))), "{sql}");
    // Only one connection with it names an id: a marker listed twice confirms nothing.
    assert!(sql.contains("IF(COUNT(*) = 1, MIN(PROCESSLIST_ID), NULL)"), "{sql}");
    assert!(guard(&m, 1, "x' OR '1").contains("ATTR_VALUE = '') AS marker"));
    assert!(!sessions(&m, IDLE)[0].contains("marker") && !session(&m, 1).contains("marker"));
}

#[test]
fn the_lock_reads_follow_what_the_account_may_read() {
    let m = my(80411, true, Readable::Yes);
    assert_eq!(locks(&m), [row_lock_waits(&m), metadata_lock_waits()]);
    for unreadable in [Readable::Refused, Readable::Unknown] {
        assert_eq!(locks(&MySqlMonitor { metadata_locks: unreadable, ..m.clone() }), [row_lock_waits(&m)]);
    }
    // Never every lock the engine holds: `data_locks` is not read.
    let rows = row_lock_waits(&m);
    // The blocking transaction's session now (a detached XA transaction has none), not the
    // thread that took the lock.
    assert!(rows.contains("NULLIF(bx.trx_mysql_thread_id, 0) AS blocker"), "{rows}");
    assert!(!rows.contains("BLOCKING_THREAD_ID"), "{rows}");
    let blind = row_lock_waits(&MySqlMonitor { innodb_trx: Readable::Refused, ..m.clone() });
    assert!(blind.contains("CAST(NULL AS UNSIGNED) AS blocker") && !blind.contains("INNODB_TRX"), "{blind}");
    assert!(rows.contains("FROM performance_schema.data_lock_waits w"), "{rows}");
    assert!(!rows.contains("data_locks "), "{rows}");
    // Other threads' locks on the object only; pending first, bounded.
    let mdl = metadata_lock_waits();
    assert!(mdl.contains("p.thread <> g.thread") && mdl.contains("ORDER BY LOCK_STATUS DESC"), "{mdl}");
    assert!(rows.ends_with(&format!("LIMIT {LOCK_ROWS}")) && mdl.ends_with(&format!("LIMIT {LOCK_ROWS}")));
}

#[test]
fn the_row_lock_waits_are_not_read_where_their_read_stalls_the_server() {
    let old = my(80037, true, Readable::Yes);
    assert_eq!(locks(&old), [metadata_lock_waits()], "8.0.37: the metadata lock waits only");
    let fixed = my(80038, true, Readable::Yes);
    assert_eq!(locks(&fixed), [row_lock_waits(&fixed), metadata_lock_waits()]);
}

#[test]
fn replication_statements_per_version() {
    for (name, version, ps) in [
        ("mysql_8_0_17", 80017, true),
        ("mysql_8_0_22", 80022, true),
        ("mysql_8_4", 80411, true),
        ("mysql_8_4_no_performance_schema", 80411, false),
    ] {
        let text: Vec<String> = replication::read(&my(version, ps, Readable::Yes))
            .iter()
            .map(|s| {
                format!(
                    "-- {:?}{}\n{}\n",
                    s.read,
                    s.columns.map_or(String::new(), |c| format!(" ({})", c.join(", "))),
                    s.sql
                )
            })
            .collect();
        insta::assert_snapshot!(format!("replication_{name}"), text.join("\n"));
    }
}

#[test]
fn replication_statements_are_chosen_by_version_and_the_performance_schema() {
    use datarig_core::monitor::decode::mysql::replication::{REPLICA_STATUS, Read, SLAVE_STATUS};
    let reads = |m: &MySqlMonitor| replication::read(m).into_iter().map(|s| s.read).collect::<Vec<_>>();
    let all = [Read::Clock, Read::Channels, Read::ChannelTimes, Read::ThreadsLost, Read::Replicas, Read::GroupMembers];
    assert_eq!(reads(&my(80411, true, Readable::Yes)), all);
    // The replication tables are filled with the performance schema off too: only the thread
    // loss (of the performance schema's session list) is not read then.
    assert_eq!(
        reads(&my(80411, false, Readable::Yes)),
        [Read::Clock, Read::Channels, Read::ChannelTimes, Read::Replicas, Read::GroupMembers]
    );
    // Before 8.0.22 the list comes from information_schema: no thread to lose there.
    assert!(!reads(&my(80021, true, Readable::Yes)).contains(&Read::ThreadsLost));
    let find = |m: &MySqlMonitor, r: Read| replication::read(m).into_iter().find(|s| s.read == r).expect("a read");
    let old = my(80021, true, Readable::Yes);
    let channels = find(&old, Read::Channels);
    assert_eq!((channels.sql.as_str(), channels.columns), ("SHOW SLAVE STATUS", Some(SLAVE_STATUS)));
    let replicas = find(&old, Read::Replicas);
    assert!(
        replicas.sql.contains("FROM information_schema.PROCESSLIST p") && replicas.columns.is_none(),
        "{replicas:?}"
    );
    let new = my(80022, true, Readable::Yes);
    let channels = find(&new, Read::Channels);
    assert_eq!((channels.sql.as_str(), channels.columns), ("SHOW REPLICA STATUS", Some(REPLICA_STATUS)));
    assert!(find(&new, Read::Replicas).sql.contains("FROM performance_schema.processlist p"));
    // Never `SHOW REPLICAS`, which gives the replicas' passwords where `show_replica_auth_info`
    // is on.
    for m in [my(80021, true, Readable::Yes), my(80411, true, Readable::Yes)] {
        assert!(replication::read(&m).iter().all(|s| !s.sql.contains("REPLICAS") && !s.sql.contains("SLAVE HOSTS")));
    }
}

/// Each replication statement for the server's own version gives the columns its decoder
/// reads, on the real server (`DATARIG_TEST_MYSQL_ADMIN_URL`, an account that may read them):
/// exactly, or (the `SHOW` statements, which give more) each of them by name.
#[tokio::test]
async fn every_replication_statement_gives_its_decoders_columns() {
    use datarig_core::monitor::decode::mysql::replication::{CHANNEL_TIMES, GROUP_MEMBERS, REPLICAS, Read};
    let url = match std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            let required = std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1");
            assert!(!required, "DATARIG_TEST_MYSQL_ADMIN_URL must be set");
            eprintln!(
                "SKIPPED every_replication_statement_gives_its_decoders_columns: set DATARIG_TEST_MYSQL_ADMIN_URL"
            );
            return;
        }
    };
    use mysql_async::prelude::Queryable;
    let opts =
        mysql_async::OptsBuilder::from_opts(mysql_async::Opts::from_url(&url).expect("a URL")).prefer_socket(false);
    let mut conn = mysql_async::Conn::new(opts).await.expect("connect");
    if refused_as_mariadb(&mut conn, "every_replication_statement_gives_its_decoders_columns").await {
        let _ = conn.disconnect().await;
        return;
    }
    let line: String = conn.query_first("SELECT VERSION()").await.expect("version").expect("a row");
    let mut parts = line.split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    let version = parts.next().unwrap_or(0) * 10000 + parts.next().unwrap_or(0) * 100 + parts.next().unwrap_or(0);
    for statement in replication::read(&my(version, true, Readable::Yes)) {
        let result =
            conn.query_iter(statement.sql.as_str()).await.unwrap_or_else(|e| panic!("{:?}: {e}", statement.read));
        let columns: Vec<String> = result.columns_ref().iter().map(|c| c.name_str().into_owned()).collect();
        drop(result.drop_result().await);
        match (statement.read, statement.columns) {
            (_, Some(wanted)) => {
                for name in wanted {
                    assert!(columns.iter().any(|c| c == name), "{:?}: no {name} in {columns:?}", statement.read);
                }
            }
            (Read::Clock, None) => assert_eq!(columns, datarig_core::monitor::decode::mysql::replication::STATE),
            (Read::ChannelTimes, None) => assert_eq!(columns, CHANNEL_TIMES),
            (Read::GroupMembers, None) => assert_eq!(columns, GROUP_MEMBERS),
            (Read::Replicas, None) => assert_eq!(columns, REPLICAS),
            (Read::ThreadsLost, None) => assert_eq!(columns, NAME_VALUE),
            (read, None) => panic!("{read:?} has no shape"),
        }
    }
    let _ = conn.disconnect().await;
}

/// The SQL form of the rule that tells another account's thread gives what the core's gives,
/// on the real server, for names with `@`, an anonymous account, a thread without a user and a
/// name differing only in case.
#[tokio::test]
async fn another_accounts_thread_is_told_alike_in_sql_and_in_the_core() {
    use datarig_core::monitor::decode::mysql::{account_user, other_account};
    let url = match std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            let required = std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1");
            assert!(!required, "DATARIG_TEST_MYSQL_ADMIN_URL must be set");
            eprintln!(
                "SKIPPED another_accounts_thread_is_told_alike_in_sql_and_in_the_core: set DATARIG_TEST_MYSQL_ADMIN_URL"
            );
            return;
        }
    };
    use mysql_async::prelude::Queryable;
    let opts =
        mysql_async::OptsBuilder::from_opts(mysql_async::Opts::from_url(&url).expect("a URL")).prefer_socket(false);
    let mut conn = mysql_async::Conn::new(opts).await.expect("connect");
    let accounts = ["datarig@%", "ops@corp@10.0.0.%", "@localhost", "root@localhost"];
    let users = [None, Some(""), Some("datarig"), Some("Datarig"), Some("ops"), Some("ops@corp"), Some("root")];
    for account in accounts {
        for user in users {
            let quote = |v: &str| format!("'{}'", v.replace('\'', "''"));
            let column = user.map_or("NULL".to_string(), quote);
            let sql = format!("SELECT {} AS other", other_account_sql(&column, &quote(account)));
            let other: Option<i64> = conn.query_first(&sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
            assert_eq!(other, Some(i64::from(other_account(user, account_user(account)))), "{user:?} of {account}");
        }
    }
}

/// The probe's answers of a server whose `VERSION()` is `line`, the performance schema on,
/// every table of the probe readable and its switches on.
fn probe_answers(line: &str) -> Vec<datarig_core::monitor::decode::Answer> {
    use datarig_core::monitor::decode::Answer;
    let cells = |c: &[&str]| vec![c.iter().map(|v| Some((*v).to_owned())).collect::<Vec<_>>()];
    vec![
        Answer::Rows(cells(&[line, "1", "datarig@%"])),
        Answer::Rows(Vec::new()),
        Answer::Rows(Vec::new()),
        Answer::Rows(cells(&["1"])),
        Answer::Rows(cells(&["YES", "0"])),
        Answer::Rows(cells(&["YES", "0"])),
        Answer::Rows(cells(&["0"])),
    ]
}

/// Every statement of `every` but the lock reads.
fn without_lock_reads(m: &MySqlMonitor) -> Vec<String> {
    every(m).into_iter().filter(|(n, _, _)| !n.contains("lock waits")).map(|(_, sql, _)| sql).collect()
}

/// The monitor reads what its own probe's `VERSION()` says, whatever the session's facts say
/// (a greeting that names another version leaves them `VersionsDisagree`; they are no input):
/// a probe that answers 8.4.11 gets every statement of 8.4 (the lock reads aside, whose gate
/// is the stall's).
#[test]
fn the_statements_follow_the_probes_number_when_the_reports_disagree() {
    let m = datarig_core::monitor::decode::mysql::probe(&probe_answers("8.4.11")).unwrap();
    assert_eq!(m, MySqlMonitor { version_confirmed: false, ..my(80411, true, Readable::Yes) });
    assert_eq!(without_lock_reads(&m), without_lock_reads(&my(80411, true, Readable::Yes)));
    assert!(m.ps_processlist());
    let replication: Vec<String> = replication::read(&m).into_iter().map(|s| s.sql).collect();
    let want: Vec<String> = replication::read(&my(80411, true, Readable::Yes)).into_iter().map(|s| s.sql).collect();
    assert_eq!(replication, want);
}

/// A probe number below 8.0.22 on a newer server (a proxy that answers `VERSION()` itself, on
/// a session whose facts say 8.4.11) reads the session list from
/// `information_schema.PROCESSLIST`, as the number says, though the performance schema is on.
#[test]
fn a_probe_number_below_8_0_22_reads_the_information_schema_list() {
    let m = datarig_core::monitor::decode::mysql::probe(&probe_answers("8.0.21")).unwrap();
    assert_eq!((m.version, m.performance_schema), (80021, true));
    assert!(!m.ps_processlist());
    for wanted in [IDLE, NO_IDLE] {
        let list = sessions(&m, wanted).join("\n");
        assert!(list.contains("information_schema.PROCESSLIST"), "{list}");
        assert!(!list.contains("performance_schema.processlist"), "{list}");
    }
    assert!(session(&m, 63114).contains("information_schema.PROCESSLIST"));
    assert!(guard(&m, 63114, TOKEN).contains("information_schema.PROCESSLIST"));
}

/// What a monitor session of a MySQL server found it to be: its version and how it reaches the
/// server, the greeting's engine MySQL (MariaDB when the reports name both engines).
fn monitor_facts(version: Fact<Version>, topology: Fact<Topology>) -> ServerFacts {
    let greeting = if version == Fact::Unknown(Why::EnginesDisagree) { EngineId::MariaDb } else { EngineId::MySql };
    ServerFacts {
        version,
        version_text: None,
        provider: Fact::Unknown(Why::NotChecked),
        topology,
        detail: EngineFacts::MySql(MyFacts::new(Version::new(8, 4, 11), greeting)),
    }
}

/// The lock reads a monitor session of `facts` sends when its probe answers `answers`, through
/// the probe's decoder, the driver's set-up and the lock reads' builder.
fn statements_of(facts: &ServerFacts, answers: &[datarig_core::monitor::decode::Answer]) -> Vec<String> {
    let probed = datarig_core::monitor::decode::mysql::probe(answers).unwrap();
    let marker = crate::monitor::Marker { token: TOKEN.into(), handshake: 1 };
    locks(&crate::monitor::set_up(probed, Some(&marker), facts))
}

/// `performance_schema.data_lock_waits` is read only where the monitor session's own facts
/// confirm the server's version (known, and the number its probe read) and that it reaches the
/// server directly: behind a proxy or a pooler the server that answers a later read may be a
/// version whose read stalls it.
#[test]
fn the_row_lock_wait_read_needs_a_confirmed_version_and_connection() {
    let direct = || Fact::Known(Topology::Direct);
    let v8411 = || Fact::Known(Version::new(8, 4, 11));
    let reads = |sql: &[String]| sql.iter().any(|s| s.contains("data_lock_waits"));
    let unconfirmed = [
        ("reports disagree", Fact::Unknown(Why::VersionsDisagree), direct(), "8.4.11"),
        ("version unknown", Fact::Unknown(Why::VersionUnknown), direct(), "8.4.11"),
        ("engines disagree", Fact::Unknown(Why::EnginesDisagree), Fact::Unknown(Why::EnginesDisagree), "8.4.11"),
        ("pooled", v8411(), Fact::Known(Topology::Pooled), "8.4.11"),
        ("not checked", v8411(), Fact::Unknown(Why::NotChecked), "8.4.11"),
        ("facts older than the probe", Fact::Known(Version::new(8, 4, 10)), direct(), "8.4.11"),
        ("facts newer than the probe", v8411(), direct(), "8.4.10"),
        // Part by part: 8.3.100 packed would read as 8.4.0.
        ("8.3.100 is not 8.4.0", Fact::Known(Version::new(8, 3, 100)), direct(), "8.4.0"),
    ];
    let mut read = Vec::new();
    for (name, version, topology, line) in unconfirmed {
        let sql = statements_of(&monitor_facts(version, topology), &probe_answers(line));
        if reads(&sql) {
            read.push(name);
        } else {
            assert_eq!(sql, [metadata_lock_waits()], "{name}: the metadata lock waits still read");
        }
    }
    assert!(read.is_empty(), "the row lock waits are read on: {read:?}");
    // Confirmed, directly: as before.
    let sql = statements_of(&monitor_facts(v8411(), direct()), &probe_answers("8.4.11"));
    let m = my(80411, true, Readable::Yes);
    assert_eq!(sql, [row_lock_waits(&m), metadata_lock_waits()]);
}

/// A probe line whose major overflows the packed number never confirms the server. Unchecked
/// in a release build, `429504.77.7` wraps to 80411, the number of the facts' 8.4.11 on a
/// direct session, and would read `data_lock_waits` on whatever server answers: the probe
/// refuses it instead.
#[test]
fn a_version_whose_number_overflows_never_reads_the_row_lock_waits() {
    let line = "429504.77.7";
    let facts = monitor_facts(Fact::Known(Version::new(8, 4, 11)), Fact::Known(Topology::Direct));
    match datarig_core::monitor::decode::mysql::probe(&probe_answers(line)) {
        Ok(probed) => {
            let marker = crate::monitor::Marker { token: TOKEN.into(), handshake: 1 };
            let sql = locks(&crate::monitor::set_up(probed, Some(&marker), &facts));
            assert!(!sql.iter().any(|s| s.contains("data_lock_waits")), "{line} reads the row lock waits: {sql:?}");
            panic!("{line} is read as a version");
        }
        Err(e) => {
            assert_eq!(e, datarig_core::monitor::decode::DecodeError::Unsupported(format!("MySQL {line}")))
        }
    }
}

/// MariaDB's statements never name what only MySQL has (`performance_schema.processlist`,
/// `data_lock_waits`, `max_execution_time`, `@@super_read_only`, `@@gtid_mode`), with the
/// performance schema on or off: its process list is `information_schema`'s, its settings are
/// read by name, its limit is `max_statement_time`, its row lock waits InnoDB's.
#[test]
fn mariadb_statements_name_only_what_mariadb_has() {
    use datarig_core::monitor::MariaDbMonitor;
    let off = MariaDbMonitor {
        version: 110413,
        performance_schema: false,
        user: "root".into(),
        process: Readable::Yes,
        innodb_trx: Readable::Yes,
        metadata_locks: Readable::Unknown,
        statements: Readable::Unknown,
        threads: Readable::Unknown,
        unconfirmed: false,
        flavour: Flavour::Standard,
    };
    let on = MariaDbMonitor {
        performance_schema: true,
        metadata_locks: Readable::Yes,
        statements: Readable::Yes,
        threads: Readable::Yes,
        ..off.clone()
    };
    let want = Want {
        sessions: Some(SessionsWanted { idle: true }),
        locks: true,
        server: true,
        limit: std::time::Duration::from_millis(2500),
    };
    for m in [&off, &on] {
        let mut all = crate::engine::monitor_mariadb::tick(m, &want);
        all.extend(crate::engine::monitor_mariadb::locks(m));
        all.push(crate::engine::monitor_mariadb::limit(want.limit));
        for s in &all {
            for mysql_only in [
                "performance_schema.processlist",
                "data_lock_waits",
                "max_execution_time",
                "@@super_read_only",
                "@@gtid_mode",
            ] {
                assert!(!s.contains(mysql_only), "{mysql_only} in {s}");
            }
        }
        assert!(all.iter().any(|s| s.contains("FROM information_schema.PROCESSLIST p")));
        assert!(all.iter().any(|s| s.contains("information_schema.INNODB_LOCK_WAITS")));
    }
    assert_eq!(crate::engine::monitor_mariadb::limit(want.limit), "SET SESSION max_statement_time = 2.500");
    assert_eq!(
        crate::engine::monitor_mariadb::limit(std::time::Duration::ZERO),
        "SET SESSION max_statement_time = 0.001"
    );
    // The metadata lock waits only with the performance schema showing them.
    assert_eq!(crate::engine::monitor_mariadb::locks(&off).len(), 1);
    assert_eq!(crate::engine::monitor_mariadb::locks(&on).len(), 2);
    // Without `INNODB_TRX` the row lock waits are not read.
    let unprivileged = MariaDbMonitor { innodb_trx: Readable::Refused, ..off.clone() };
    assert!(crate::engine::monitor_mariadb::locks(&unprivileged).is_empty());
    // A tick's statements: MySQL's counters and sessions as the family reads, then the server's
    // three.
    assert_eq!(crate::engine::monitor_mariadb::tick(&off, &want).len(), 2 + 1 + 3);
    assert_eq!(
        &crate::engine::monitor_mariadb::tick(&off, &want)[..3],
        &tick(&off.family(), &Want { server: false, ..want })[..]
    );
}

/// MariaDB's replication read: the clock without `gtid_mode`, its connections by name with the
/// decoder's columns by MariaDB's names (the two it lacks read as NULL), its replicas from
/// `information_schema`; nothing of MySQL's performance schema tables or group.
#[test]
fn mariadb_replication_reads_its_own_statements() {
    use datarig_core::monitor::decode::mysql::replication::Read;
    let statements = crate::engine::monitor_mariadb::replication();
    let reads: Vec<Read> = statements.iter().map(|s| s.read).collect();
    assert_eq!(reads, [Read::Clock, Read::Channels, Read::Replicas]);
    assert!(statements[0].sql.ends_with("NULL AS gtid_mode"));
    assert_eq!(statements[1].sql, "SHOW ALL REPLICAS STATUS");
    let columns = statements[1].columns.expect("the decoder's columns");
    assert_eq!(columns.len(), datarig_core::monitor::decode::mysql::replication::REPLICA_STATUS.len());
    assert_eq!(columns.iter().filter(|c| c.is_empty()).count(), 2);
    for s in &statements {
        assert!(!s.sql.contains("performance_schema"), "{}", s.sql);
    }
}

/// Every statement of a tick and of a replication read is stopped at the read's limit by the
/// server or by the driver: on MySQL `max_execution_time` stops the `SELECT`s only, so the
/// status counters and the replication status are the driver's to bound; on MariaDB
/// `max_statement_time` stops all but `SHOW ALL REPLICAS STATUS`.
#[test]
fn the_statements_the_server_does_not_stop_are_the_drivers_to_bound() {
    use crate::monitor::Reads;
    let want = Want {
        sessions: Some(datarig_core::monitor::SessionsWanted { idle: true }),
        locks: true,
        server: true,
        limit: Duration::from_secs(2),
    };
    let unbounded = |reads: &dyn Reads| -> Vec<String> {
        let replication = reads.replication().unwrap_or_default().into_iter().map(|s| s.sql);
        let all: Vec<String> = reads.tick(&want).into_iter().chain(reads.locks()).chain(replication).collect();
        assert!(all.len() > 5, "{all:?}");
        all.into_iter().filter(|s| !reads.bounded(s)).collect()
    };
    let starts = |v: Vec<String>| -> Vec<String> {
        v.iter().map(|s| s.split(" WHERE").next().unwrap_or(s).to_string()).collect()
    };
    let my84 = || my(80411, true, Readable::Yes);
    let maria = datarig_core::monitor::MariaDbMonitor {
        version: 110413,
        performance_schema: true,
        user: "root".into(),
        process: Readable::Yes,
        innodb_trx: Readable::Yes,
        metadata_locks: Readable::Yes,
        statements: Readable::Yes,
        threads: Readable::Yes,
        unconfirmed: false,
        flavour: Flavour::Standard,
    };
    for my in [my84(), MySqlMonitor { version: 80021, ..my84() }] {
        let channels = if my.version >= 80022 { "SHOW REPLICA STATUS" } else { "SHOW SLAVE STATUS" };
        let want = ["SHOW GLOBAL STATUS", "SHOW GLOBAL STATUS", channels, "SHOW GLOBAL STATUS"];
        let got = starts(unbounded(&my));
        let want: Vec<&str> = if my.ps_processlist() { want.to_vec() } else { want[..3].to_vec() };
        assert_eq!(got, want, "{}", my.version);
    }
    assert_eq!(starts(unbounded(&maria)), ["SHOW ALL REPLICAS STATUS"]);
    // A statement is told by its first word, whatever its case and the space before it.
    assert!(super::bounded("  select 1") && super::bounded("WITH m AS (SELECT 1) SELECT * FROM m"));
    assert!(!super::bounded("SHOW GLOBAL STATUS") && !super::bounded("DO SLEEP(1)"));
    assert!(!crate::engine::monitor_mariadb::bounded(" show all replicas status"));
    assert!(crate::engine::monitor_mariadb::bounded("SHOW GLOBAL STATUS WHERE Variable_name = 'Uptime'"));
}
