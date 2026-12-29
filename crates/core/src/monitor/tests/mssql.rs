//! SQL Server's probe and ticks as a live SQL Server 2022 answered them (`mssql2022/*`), and
//! what no test server can be brought to say safely (owners that are no session, several
//! requests in one session, a clock set back), written by hand here and said so.

use super::*;
use crate::driver::DbError;
use crate::monitor::action::{self, NotSent, Stale, StatementStamp};
use crate::monitor::decode::mssql::{self, Name, Named, Names, SESSIONS, WAITS};
use crate::monitor::format::MssqlMonitor;
use crate::monitor::locks::NoSession;

/// A fixture of `../fixtures/mssql2022`.
macro_rules! at {
    ($name:literal) => {
        load(include_str!(concat!("../fixtures/mssql2022/", $name, ".json")))
    };
}

const ALL: Want = Want { sessions: Some(IDLE), locks: true, server: true, limit: std::time::Duration::from_secs(5) };

fn server() -> MssqlMonitor {
    mssql::probe(&single(at!("probe"))).unwrap()
}

fn tick(want: &Want) -> Snapshot {
    let mut all = rows(at!("tick"));
    if !want.server {
        all.pop();
    }
    mssql::tick(&server(), want, &all, &names(), Own { statements: 7, ..Own::default() }).unwrap()
}

fn named(object: &str, index: Option<&str>) -> Name {
    Name { object: object.into(), index: index.map(Into::into) }
}

/// The names of the fixture's objects.
fn names() -> Names {
    Names {
        objects: [
            (Named::Hobt { database: 7, id: 72057594045726720 }, named("dbo.zz_t", Some("PK_zz_t"))),
            (Named::Object { database: 7, id: 901578250 }, named("dbo.zz_t", None)),
        ]
        .into(),
        databases: [(7, "shop".to_owned())].into(),
    }
}

/// `cells` by column name, the others NULL.
fn row(shape: &[&str], cells: &[(&str, &str)]) -> Vec<crate::driver::Cell> {
    for (name, _) in cells {
        assert!(shape.contains(name), "no column {name}");
    }
    shape.iter().map(|c| cells.iter().find(|(n, _)| n == c).map(|(_, v)| (*v).to_owned())).collect()
}

const NOW: i64 = 1_800_000_000_000_000;

/// A session written by hand: number 70, a client that runs nothing, with `cells` besides.
fn session_row(cells: &[(&str, &str)]) -> Vec<crate::driver::Cell> {
    let mut all = vec![
        ("now", "1800000000000000"),
        ("sees", "1"),
        ("id", "70"),
        ("connected", "1799999000000000"),
        ("login", "1799999000000000"),
        ("is_user", "1"),
        ("open_transactions", "0"),
        ("monitor", "0"),
    ];
    all.retain(|(n, _)| !cells.iter().any(|(c, _)| c == n));
    all.extend_from_slice(cells);
    row(SESSIONS, &all)
}

/// A waiting task of session 70 written by hand.
fn wait_row(cells: &[(&str, &str)]) -> Vec<crate::driver::Cell> {
    let mut all = vec![
        ("now", "1800000000000000"),
        ("id", "70"),
        ("connected", "1799999000000000"),
        ("wait_type", "LCK_M_S"),
        ("wait_ms", "1500"),
    ];
    all.retain(|(n, _)| !cells.iter().any(|(c, _)| c == n));
    all.extend_from_slice(cells);
    row(WAITS, &all)
}

fn read(sessions: &Rows, waits: &Rows, wanted: SessionsWanted) -> SessionList {
    let waits = mssql::waits(waits, &Names::default(), Timestamp(NOW)).unwrap();
    mssql::sessions(&server(), sessions, &waits, wanted).unwrap()
}

#[test]
fn the_probe_reads_a_server_the_login_sees() {
    assert_eq!(server(), MssqlMonitor { version: 16, may_end: true, flavour: Flavour::Standard });
    let probe = |v: &str, edition: Option<&str>, sees: &str| {
        mssql::probe(&vec![vec![Some(v.into()), edition.map(Into::into), Some(sees.into()), Some("0".into())]])
    };
    // Express, Standard and Enterprise, and a Managed Instance, which says 12.0.
    for edition in ["2", "3", "4"] {
        assert_eq!(probe("14.0.3500.1", Some(edition), "1").unwrap().flavour, Flavour::Standard);
    }
    assert_eq!(probe("12.0.2000.8", Some("8"), "1").unwrap().flavour, Flavour::AzureDatabase);
}

#[test]
fn a_server_of_another_or_an_unknown_kind_is_not_read_whatever_the_login_sees() {
    for (edition, said) in [
        (Some("5"), "Azure SQL Database"),
        (Some("6"), "SQL Server (EngineEdition 6)"),
        (Some("9"), "SQL Server (EngineEdition 9)"),
        (Some("12"), "SQL Server (EngineEdition 12)"),
        (Some("99"), "SQL Server (EngineEdition 99)"),
        (None, "SQL Server (EngineEdition ?)"),
    ] {
        for sees in ["0", "1"] {
            let cells =
                vec![vec![Some("16.0.1".into()), edition.map(Into::into), Some(sees.into()), Some("1".to_owned())]];
            assert_eq!(mssql::probe(&cells), Err(DecodeError::NotRead(said.into())));
        }
    }
}

#[test]
fn a_login_that_sees_itself_only_is_told_the_permission_of_its_version() {
    let refused = mssql::probe(&single(at!("probe_own_only"))).unwrap_err();
    assert_eq!(refused, DecodeError::NeedsGrant("VIEW SERVER PERFORMANCE STATE"));
    assert_eq!(refused.into_db("SQL Server 2017"), DbError::MonitorNeeds("VIEW SERVER PERFORMANCE STATE"));
    let needs = |version: &str, edition: &str| {
        let cells = [version, edition, "0", "0"].map(|c| Some(c.to_owned())).to_vec();
        mssql::probe(&vec![cells]).unwrap_err()
    };
    assert_eq!(needs("15.0.4430.1", "3"), DecodeError::NeedsGrant("VIEW SERVER STATE"));
    assert_eq!(needs("14.0.3500.1", "2"), DecodeError::NeedsGrant("VIEW SERVER STATE"));
    assert_eq!(needs("17.0.1000.7", "3"), DecodeError::NeedsGrant("VIEW SERVER PERFORMANCE STATE"));
    // A Managed Instance says 12.0, and has the newer permission.
    assert_eq!(needs("12.0.2000.8", "8"), DecodeError::NeedsGrant("VIEW SERVER PERFORMANCE STATE"));
    // The server refuses the session list to such a login; it is no list of one session.
    assert!(matches!(at!("sessions_own_only").as_slice(), [Answer::Error { code: Some(300), .. }]));
}

#[test]
fn a_permission_taken_away_fails_the_read_and_never_empties_it() {
    let mut all = rows(at!("tick"));
    all[0][0][1] = Some("0".into());
    let gone = mssql::tick(&server(), &ALL, &all, &names(), Own::default());
    assert_eq!(gone, Err(DecodeError::NeedsGrant("VIEW SERVER PERFORMANCE STATE")));
    // Taken away between the statements of one tick: the list says so itself.
    let mut all = rows(at!("tick"));
    let own = all[1].iter().find(|r| r[23].as_deref() == Some("1")).cloned().unwrap();
    all[1] = vec![own];
    all[1][0][1] = Some("0".into());
    let gone = mssql::tick(&server(), &ALL, &all, &names(), Own::default());
    assert_eq!(gone, Err(DecodeError::NeedsGrant("VIEW SERVER PERFORMANCE STATE")));
}

#[test]
fn a_tick_reads_the_counters_and_the_sessions_by_state() {
    let s = tick(&ALL);
    assert_eq!(s.sample.get(CounterKind::Batches), Some(746_276));
    assert_eq!(s.sample.get(CounterKind::PageRequests), Some(27_580_531));
    assert_eq!(s.sample.get(CounterKind::PageWrites), Some(39_318));
    assert_eq!(s.sample.get(CounterKind::LockWaits), Some(328));
    assert_eq!(s.sample.own.statements, 7);
    let gauge = |k| s.gauges.iter().find(|g| g.kind == k).map(|g| g.value);
    // The parallel reader waits too, though its request shows a wait of another kind.
    assert_eq!(gauge(GaugeKind::StateWaiting), Some(4));
    assert_eq!((gauge(GaugeKind::StateIdleInTx), gauge(GaugeKind::StateIdle)), (Some(1), Some(3)));
    assert_eq!(gauge(GaugeKind::Sessions), Some(9));
    assert_eq!(s.sessions.unwrap().rows.len(), 9);
    // A counter the server does not give is left out, never zero.
    let mut all = rows(at!("tick"));
    all[0][0][3] = None;
    let s = mssql::tick(&server(), &ALL, &all, &names(), Own::default()).unwrap();
    assert_eq!(s.sample.get(CounterKind::Batches), None);
}

#[test]
fn the_monitors_own_batches_are_taken_out() {
    let sample = |t: i64, batches, own| Sample {
        time: Timestamp(t),
        epoch: Epoch::Mark(1, 0),
        counters: vec![Counter { kind: CounterKind::Batches, value: batches }],
        own: Own { statements: own, ..Own::default() },
    };
    let mut pending = Pending::default();
    let r = rate::rate(&sample(0, 100, 1), &sample(1_000_000, 105, 3), CounterKind::Batches, &mut pending);
    assert_eq!(r, Some(Rate::PerSecond(3.0)));
}

#[test]
fn the_sessions_say_what_they_do_and_wait_for() {
    let list = tick(&ALL).sessions.unwrap();
    let head = by_application(&list, "app-head");
    assert_eq!(head.state, SessionState::IdleInTx);
    assert_eq!(head.tx, Tx::Since(Timestamp(list.time.0 - 3_102_000)));
    assert!(head.query.as_ref().unwrap().text.starts_with("BEGIN TRAN; UPDATE dbo.zz_t"), "its last batch");
    assert_eq!((&head.wait, &head.blocked_by, head.query_started), (&None, &None, None));
    let writer = by_application(&list, "app-writer");
    assert_eq!(writer.state, SessionState::Active);
    assert_eq!(writer.wait, Some(Wait { class: WaitClass::Lock, name: "LCK_M_X".into() }));
    assert_eq!(writer.blocked_by, Some(vec![Blocker::Session(57)]));
    assert!(writer.query.as_ref().unwrap().text.starts_with("UPDATE "), "the running statement, not its batch");
    assert_eq!(writer.query_started, Some(Timestamp(list.time.0 - 3_100_000)));
    assert_eq!(extra(writer, ExtraKey::Command), Some("UPDATE"));
    assert_eq!(extra(writer, ExtraKey::HostName), Some("app-host"));
    let monitor: Vec<i64> = list.rows.iter().filter(|r| r.monitor).map(|r| r.key.id).collect();
    assert_eq!(monitor, [56]);
}

#[test]
fn a_parallel_request_waits_for_the_lock_its_tasks_wait_for() {
    let raw = rows(at!("tick"));
    let request = raw[1].iter().find(|r| r[8].as_deref() == Some("app-parallel")).unwrap();
    assert_eq!(request[17].as_deref(), Some("CXSYNC_PORT"), "the request itself names no lock");
    let list = tick(&ALL).sessions.unwrap();
    let parallel = by_application(&list, "app-parallel");
    assert!(parallel.waits_for_lock());
    // Everyone its tasks wait for, each once; its own other tasks are none of them.
    assert_eq!(parallel.blocked_by, Some(vec![Blocker::Session(58), Blocker::Session(57)]));
}

#[test]
fn the_tree_has_the_sleeping_head_at_its_root() {
    let s = tick(&ALL);
    let waits = lk::edges(s.sessions.as_ref(), s.locks.as_ref(), true);
    let tree = Tree::build(&waits);
    assert_eq!((tree.lines[0].node.clone(), tree.lines[0].behind, tree.waiting), (Holder::Session(57), 4, 4));
    assert!(!tree.partial && waits.alone.is_empty());
    let reader = tree.lines.iter().position(|l| l.node == Holder::Session(59)).unwrap();
    assert_eq!(tree.root_of(reader), Some((0, true)));
    let locks = s.locks.unwrap();
    let of = |id| locks.waits_of(id).next().unwrap().clone();
    assert_eq!(of(58).object.name.as_deref(), Some("dbo.zz_t"));
    assert_eq!((of(58).object.kind.as_str(), of(61).object.kind.as_str()), ("KEY", "OBJECT"));
    assert_eq!(of(60).object.detail.as_deref(), Some("PK_zz_t 1:344"));
    assert_eq!(of(58).object.detail.as_deref(), Some("PK_zz_t"));
    assert_eq!(of(58).object.database.as_deref(), Some("shop"));
    assert_eq!(locks.waits_of(60).count(), 1, "one wait of a session, whatever its tasks");
    // What a blocker holds is not known: one may only be ahead in the queue.
    assert!(locks.waits.iter().flat_map(|w| &w.holders).all(|h| h.modes.is_empty() && h.blame == Blame::Proven));
}

#[test]
fn what_the_waits_are_on_is_named_or_shown_by_its_number() {
    let raw = rows(at!("tick"));
    let to_name = mssql::to_name(&raw[2]).unwrap();
    assert_eq!(
        to_name,
        [Named::Hobt { database: 7, id: 72057594045726720 }, Named::Object { database: 7, id: 901578250 }]
    );
    let bare = mssql::waits(&raw[2], &Names::default(), Timestamp(NOW)).unwrap();
    let table = &bare.waits_of(61).next().unwrap().object;
    assert_eq!((table.name.as_deref(), table.detail.as_deref()), (None, Some("object_id 901578250")));
    assert_eq!(table.database.as_deref(), Some("database_id 7"));
    let page = &bare.waits_of(60).next().unwrap().object;
    assert_eq!(page.detail.as_deref(), Some("hobt_id 72057594045726720 1:344"));
}

#[test]
fn the_names_rows_are_read_by_database() {
    let cells = |all: &[Option<&str>]| all.iter().map(|c| c.map(str::to_owned)).collect::<Vec<_>>();
    let databases = vec![
        cells(&[Some("7"), Some("shop"), Some("1")]),
        cells(&[Some("8"), Some("hr"), Some("0")]),
        cells(&[Some("9"), Some("gone"), None]),
    ];
    let read = mssql::databases(&databases).unwrap();
    assert_eq!(read, [(7, "shop".into(), true), (8, "hr".into(), false), (9, "gone".into(), false)]);
    let rows = vec![
        cells(&[Some("object"), Some("5"), Some("dbo"), Some("orders"), None]),
        cells(&[Some("hobt"), Some("5"), Some("dbo"), Some("orders"), Some("PK_orders")]),
    ];
    let read = mssql::objects(&rows, 7).unwrap();
    assert_eq!(read[0], (Named::Object { database: 7, id: 5 }, named("dbo.orders", None)));
    assert_eq!(read[1], (Named::Hobt { database: 7, id: 5 }, named("dbo.orders", Some("PK_orders"))));
    let other = vec![cells(&[Some("page"), Some("5"), Some("dbo"), Some("orders"), None])];
    assert!(mssql::objects(&other, 7).is_err());
}

#[test]
fn a_resource_is_read_by_what_it_says_and_never_guessed() {
    let r = mssql::resource("applicationlock hash=zz_app9f8374f5 databasePrincipalId=0 dbid=7 id=lockdcc03e300 mode=X");
    assert_eq!((r.kind.as_str(), r.detail.as_deref(), r.named), ("APPLICATION", Some("zz_app9f8374f5"), None));
    let r = mssql::resource("ridlock fileid=1 pageid=20 dbid=5 id=lock1 mode=X associatedObjectId=33");
    assert_eq!((r.named, r.detail.as_deref()), (Some(Named::Hobt { database: 5, id: 33 }), Some("1:20")));
    // No database, no number, a number that is none: nothing to name.
    for text in ["keylock hobtid=5", "objectlock dbid=5", "keylock hobtid=x dbid=5", "objectlock objid=0 dbid=5"] {
        assert_eq!(mssql::resource(text).named, None, "{text}");
    }
    let r = mssql::resource("newlock dbid=9 thing=1");
    assert_eq!((r.kind.as_str(), r.named, r.database), ("newlock", None, Some(9)));
    assert_eq!(mssql::resource("  "), mssql::Resource::default());
}

#[test]
fn an_owner_that_is_no_session_is_a_root_of_its_own() {
    // Written by hand: none of these can be made on a test server.
    let owners = [
        ("-2", Holder::NoSession(NoSession::Distributed)),
        ("-3", Holder::NoSession(NoSession::DeferredRecovery)),
        ("-4", Holder::NoSession(NoSession::Unknown(-4))),
        ("-77", Holder::NoSession(NoSession::Unknown(-77))),
    ];
    for (number, holder) in owners {
        let waits = vec![wait_row(&[("blocker", number)])];
        let sessions = vec![session_row(&[("request", "0"), ("wait_type", "LCK_M_S"), ("elapsed_ms", "1500")])];
        let locks = mssql::waits(&waits, &Names::default(), Timestamp(NOW)).unwrap();
        let list = read(&sessions, &waits, NO_IDLE);
        assert!(matches!(list.rows[0].blocked_by.as_deref(), Some([Blocker::NoSession(_)])), "{number}");
        let tree = Tree::build(&lk::edges(Some(&list), Some(&locks), true));
        assert_eq!(tree.lines[0].node, holder);
        assert_eq!((tree.lines[0].behind, tree.lines[1].node.clone()), (1, Holder::Session(70)));
    }
}

#[test]
fn a_wait_whose_blocker_is_not_named_is_waiting_all_the_same() {
    let sessions = vec![session_row(&[("request", "0"), ("wait_type", "CXSYNC_PORT")])];
    for blocker in [None, Some("0"), Some("70")] {
        let cells: Vec<(&str, &str)> = blocker.map(|b| ("blocker", b)).into_iter().collect();
        let waits = vec![wait_row(&cells)];
        let list = read(&sessions, &waits, NO_IDLE);
        assert!(list.rows[0].waits_for_lock());
        assert_eq!(list.rows[0].blocked_by, Some(Vec::new()));
        let locks = mssql::waits(&waits, &Names::default(), Timestamp(NOW)).unwrap();
        assert_eq!(lk::edges(Some(&list), Some(&locks), true).alone, [70], "{blocker:?}");
    }
}

#[test]
fn a_lock_wait_read_earlier_is_over_once_the_session_waits_for_something_else() {
    let earlier = vec![wait_row(&[("wait_type", "LCK_M_X"), ("blocker", "71")])];
    let locks = mssql::waits(&earlier, &Names::default(), Timestamp(NOW)).unwrap();
    let edges = |wait: Option<&str>| {
        let mut cells = vec![("request", "0")];
        cells.extend(wait.map(|w| ("wait_type", w)));
        // The session list is read again, with no waiting task.
        let list = read(&vec![session_row(&cells)], &Vec::new(), IDLE);
        lk::edges(Some(&list), Some(&locks), true)
    };
    for now in [Some("PAGEIOLATCH_SH"), Some("ASYNC_NETWORK_IO"), Some("LCK_M_S"), None] {
        let waits = edges(now);
        assert_eq!(waits.edges, [], "{now:?}");
        // Another lock is waited for: who holds that one is not known.
        assert_eq!(waits.alone, if now == Some("LCK_M_S") { vec![70] } else { vec![] }, "{now:?}");
    }
    assert_eq!(edges(Some("LCK_M_X")).edges.len(), 1);
}

#[test]
fn a_read_of_the_waits_cut_short_leaves_no_root_sure() {
    let one = wait_row(&[("blocker", "71")]);
    let whole = mssql::waits(&vec![one.clone(); mssql::WAIT_ROWS - 1], &Names::default(), Timestamp(NOW)).unwrap();
    assert_eq!((whole.more, whole.waits.len()), (0, 1));
    let cut = mssql::waits(&vec![one; mssql::WAIT_ROWS], &Names::default(), Timestamp(NOW)).unwrap();
    assert!(cut.more > 0 && lk::edges(None, Some(&cut), true).partial);
}

#[test]
fn several_requests_of_a_session_are_one_row_of_the_one_that_tells_most() {
    // Written by hand: a client with several result sets open at once.
    let request = |n: &str, ms: &str, wait: &str, text: &str| {
        session_row(&[("request", n), ("elapsed_ms", ms), ("wait_type", wait), ("query", text), ("mark", text)])
    };
    let long = request("0", "90000", "ASYNC_NETWORK_IO", "SELECT 1");
    let waiting = request("1", "20", "LCK_M_U", "UPDATE t");
    let short = request("2", "5", "ASYNC_NETWORK_IO", "SELECT 2");
    for order in [[&long, &waiting, &short], [&short, &long, &waiting], [&waiting, &short, &long]] {
        let list = read(&order.into_iter().cloned().collect(), &Vec::new(), IDLE);
        let [row] = list.rows.as_slice() else { panic!("{} rows", list.rows.len()) };
        assert_eq!(row.query.as_ref().unwrap().text, "UPDATE t");
        assert_eq!(row.statement, Some(StatementStamp::Mssql { mark: "UPDATE t".into() }));
        assert_eq!(extra(row, ExtraKey::Requests), Some("3"));
    }
    let list = read(&vec![long, short], &Vec::new(), IDLE);
    assert_eq!(list.rows[0].query.as_ref().unwrap().text, "SELECT 1", "the longest running");
    // The same number on another connection is another session.
    let other = session_row(&[("connected", "1799999500000000")]);
    assert_eq!(read(&vec![session_row(&[]), other], &Vec::new(), IDLE).rows.len(), 2);
}

#[test]
fn a_session_being_rolled_back_says_how_far() {
    let list = read(&single(at!("sessions_rolling_back")), &Vec::new(), IDLE);
    let killed = by_application(&list, "app-killed");
    assert_eq!(killed.state, SessionState::RollingBack(Some(21)));
    assert!(matches!(killed.tx, Tx::Since(_)));
    // Written by hand: the older name of the command, and percentages that are none.
    for (percent, read_as) in [(None, None), (Some("-1"), None), (Some("101"), None), (Some("0"), Some(0))] {
        let mut cells = vec![("request", "0"), ("command", "KILLED/ROLLBACK")];
        cells.extend(percent.map(|p| ("percent", p)));
        let list = read(&vec![session_row(&cells)], &Vec::new(), IDLE);
        assert_eq!(list.rows[0].state, SessionState::RollingBack(read_as));
    }
}

#[test]
fn an_age_the_server_cannot_tell_is_unknown() {
    // Its clock set back, or a count of milliseconds run over: written by hand.
    let row = |tx: Option<&str>, open: &str| {
        let mut cells = vec![("open_transactions", open), ("request", "0"), ("elapsed_ms", "-5")];
        cells.extend(tx.map(|t| ("tx_ms", t)));
        read(&vec![session_row(&cells)], &Vec::new(), IDLE).rows.remove(0)
    };
    assert_eq!((row(Some("-3600000"), "1").tx, row(None, "1").tx, row(None, "0").tx), (Tx::Open, Tx::Open, Tx::None));
    assert_eq!(row(None, "0").query_started, None);
    assert_eq!(row(Some("2000"), "1").tx, Tx::Since(Timestamp(NOW - 2_000_000)));
    assert_eq!(row(Some("9223372036854775807"), "1").tx, Tx::Open);
    let idle = read(&vec![session_row(&[("idle_ms", "-1")])], &Vec::new(), IDLE);
    assert_eq!(idle.rows[0].state_since, None);
    let waits = mssql::waits(&vec![wait_row(&[("wait_ms", "-1")])], &Names::default(), Timestamp(NOW)).unwrap();
    assert_eq!(waits.waits[0].since, None);
}

#[test]
fn a_session_still_logging_in_is_not_told_apart() {
    let list = read(&vec![session_row(&[("login", "-2208988800000000")])], &Vec::new(), IDLE);
    assert_eq!(list.rows[0].thread, None);
}

#[test]
fn a_connection_a_pool_hands_on_is_still_there_and_never_acted_on() {
    // On a live server a pooled client's next use kept the number and the connection's time, and
    // only the login time was new.
    let one = |cells: &[(&str, &str)]| {
        let mut all = vec![("request", "0"), ("mark", "m")];
        all.extend_from_slice(cells);
        read(&vec![session_row(&all)], &Vec::new(), IDLE).rows.remove(0)
    };
    let shown = one(&[]);
    let target =
        ActionTarget { key: shown.key, user: shown.user.clone(), thread: shown.thread, stamp: shown.statement.clone() };
    let after = |row: Option<SessionRow>| {
        let sent = action::recheck(ActionKind::Terminate, &target, row.as_ref());
        (sent, action::confirm(ActionKind::Terminate, &target, &FollowUp { row, interrupted: None }))
    };
    let stale = |s| Some(NotSent::Stale(s));
    assert_eq!(after(Some(shown.clone())), (None, Confirmation::StillThere));
    // Handed on: not what the row showed, so nothing is sent, but it has not ended.
    let handed_on = one(&[("login", "1799999900000000")]);
    assert_eq!(handed_on.key, shown.key, "the list keeps it selected");
    assert_eq!(after(Some(handed_on)), (stale(Stale::HandedOn), Confirmation::StillThere));
    // Another connection has the number: the one shown has ended.
    let other = one(&[("connected", "1799999900000000"), ("login", "1799999900000000")]);
    assert_eq!(after(Some(other)), (stale(Stale::SessionReplaced), Confirmation::Gone));
    assert_eq!(after(None), (stale(Stale::SessionGone), Confirmation::Gone));
}

/// The answers of an action's rules on hand-written rows.
#[test]
fn an_end_is_offered_only_for_a_client_told_apart_and_a_cancel_never() {
    use crate::engine::{MSSQL_MONITOR, Why};
    let format = MonitorFormat::SqlServer(server());
    let one = |cells: &[(&str, &str)]| read(&vec![session_row(cells)], &Vec::new(), IDLE).rows.remove(0);
    let decide =
        |r: &SessionRow, read_only, kind| action::decide_with(|_| Ok(MSSQL_MONITOR), &format, r, read_only, kind);
    let end = |r: &SessionRow| decide(r, false, ActionKind::Terminate);
    let refuse = Decision::Refuse;
    let running = one(&[("request", "0"), ("mark", "m")]);
    assert_eq!(end(&running), Decision::Offer(Ask::Modal { warnings: vec![] }));
    // An idle session too, and the dialog says what a rollback holds up when there is one.
    let open = one(&[("open_transactions", "1"), ("tx_ms", "5")]);
    assert_eq!(end(&open), Decision::Offer(Ask::Modal { warnings: vec![Warning::RollbackTakesLong] }));
    assert_eq!(decide(&running, false, ActionKind::Cancel), refuse(Refusal::NoCancel));
    for kind in [ActionKind::Cancel, ActionKind::Terminate] {
        assert_eq!(decide(&running, true, kind), refuse(Refusal::ReadOnly));
        assert_eq!(decide(&one(&[("monitor", "1")]), false, kind), refuse(Refusal::MonitorConnection));
        assert_eq!(decide(&one(&[("is_user", "0")]), false, kind), refuse(Refusal::Background));
    }
    assert_eq!(end(&one(&[("login", "-2208988800000000")])), refuse(Refusal::LoggingIn));
    assert_eq!(end(&one(&[("connected", "0")])), refuse(Refusal::LoggingIn));
    assert_eq!(end(&one(&[("request", "0"), ("request_status", "rollback")])), refuse(Refusal::RollingBack));
    // The registry's row gives these rules, which read no other engine's format.
    assert_eq!(action::decide(&format, &running, false, ActionKind::Terminate), end(&running));
    assert_eq!(action::rules_for_with(Ok(MSSQL_MONITOR), &pg(170011).into()).err(), Some(Why::EnginesDisagree));
}

#[test]
fn what_follows_an_end_says_a_rollback_and_never_a_guess() {
    let rows = |cells: &[(&str, &str)]| vec![session_row(cells)];
    let sees = |s: &str| vec![vec![Some(s.to_owned())]];
    let now = |s: &str, r: Rows| mssql::session_now(&server(), &[sees(s), r], 70);
    let shown = now("1", rows(&[("open_transactions", "1"), ("mark", "m")])).unwrap().unwrap();
    let target = ActionTarget { key: shown.key, user: None, thread: shown.thread, stamp: shown.statement.clone() };
    let after = |r: Rows| {
        let row = now("1", r).unwrap();
        action::confirm(ActionKind::Terminate, &target, &FollowUp { row, interrupted: None })
    };
    assert_eq!(after(Vec::new()), Confirmation::Gone);
    let rolling = [("request", "0"), ("request_status", "rollback"), ("open_transactions", "1"), ("mark", "m")];
    assert_eq!(after(rows(&rolling)), Confirmation::RollingBack(None));
    let part = [rolling.as_slice(), &[("percent", "38")]].concat();
    assert_eq!(after(rows(&part)), Confirmation::RollingBack(Some(38)));
    assert_eq!(after(rows(&[("open_transactions", "1"), ("mark", "m")])), Confirmation::MayBeRollingBack);
    assert_eq!(after(rows(&[("mark", "m")])), Confirmation::StillThere);
    // Its connection closes before the session goes: with the same login it is still there.
    let closing = [("connected", "0"), ("request", "0"), ("request_status", "rollback"), ("mark", "m")];
    assert_eq!(after(rows(&closing)), Confirmation::RollingBack(None));
    assert_eq!(after(rows(&[("connected", "0"), ("mark", "m")])), Confirmation::StillThere);
    let other = [("connected", "0"), ("login", "1799999900000000"), ("mark", "m")];
    assert_eq!(after(rows(&other)), Confirmation::Gone, "another login on the number");
    // A login that no longer sees other sessions finds none: that is no end.
    assert_eq!(now("0", Vec::new()), Err(DecodeError::NeedsGrant("VIEW SERVER PERFORMANCE STATE")));
    assert!(now("1", rows(&[("id", "71")])).is_err());
}

#[test]
fn a_refused_kill_names_the_one_permission() {
    use crate::engine::MSSQL_MONITOR;
    let format = MonitorFormat::SqlServer(server());
    let shown = read(&vec![session_row(&[])], &Vec::new(), IDLE).rows.remove(0);
    let target = ActionTarget { key: shown.key, user: None, thread: shown.thread, stamp: None };
    let said = |number| {
        let e = action::NativeError::Mssql { number };
        action::denied_with(Ok(MSSQL_MONITOR), &format, &target, action::Via::Standard, e)
    };
    assert_eq!(said(6102), Some(action::Denied::OnlyGrant(&["ALTER ANY CONNECTION"])));
    assert_eq!((said(6106), said(300)), (None, None));
}

#[test]
fn a_system_session_that_blocks_is_shown_as_the_servers_own() {
    // Written by hand: the server's own sessions rarely hold a lock for long.
    let system = [
        ("now", "1800000000000000"),
        ("sees", "1"),
        ("id", "9"),
        ("is_user", "0"),
        ("open_transactions", "0"),
        ("command", "GHOST CLEANUP"),
        ("request", "0"),
        ("monitor", "0"),
    ];
    let waits = vec![wait_row(&[("blocker", "9")])];
    let list = read(&vec![row(SESSIONS, &system), session_row(&[("request", "0")])], &waits, NO_IDLE);
    let locks = mssql::waits(&waits, &Names::default(), Timestamp(NOW)).unwrap();
    let tree = Tree::build(&lk::edges(Some(&list), Some(&locks), true));
    assert_eq!(tree.lines[0].node, Holder::Session(9));
    let blocker = by_id(&list, 9);
    assert_eq!(blocker.kind, SessionKind::Background("GHOST CLEANUP".into()));
    assert_eq!((&blocker.state, blocker.key.started), (&SessionState::Background, None));
}

#[test]
fn idle_sessions_are_left_out_but_those_that_hold_others_up() {
    let list = tick(&Want { sessions: Some(NO_IDLE), ..ALL }).sessions.unwrap();
    assert!(list.idle_left_out && list.rows.iter().all(|r| r.state != SessionState::Idle));
    assert!(list.rows.iter().any(|r| r.application.as_deref() == Some("app-head")));
    // A session that holds an application lock with no transaction open.
    let sessions = vec![session_row(&[]), session_row(&[("id", "71"), ("request", "0")])];
    let waits = vec![wait_row(&[("id", "71"), ("blocker", "70")])];
    assert_eq!(read(&sessions, &waits, NO_IDLE).rows.len(), 2);
    assert_eq!(read(&sessions, &Vec::new(), NO_IDLE).rows.len(), 1);
}

#[test]
fn a_statement_is_cut_to_what_the_list_holds() {
    let text = |query: &str| {
        let list = read(&vec![session_row(&[("query", query)])], &Vec::new(), IDLE);
        list.rows[0].query.clone().unwrap()
    };
    let whole = "x".repeat(QUERY_CHARS);
    assert_eq!((text(&whole).text.len(), text(&whole).shortened), (QUERY_CHARS, false));
    let more = "x".repeat(QUERY_CHARS + 1);
    assert_eq!((text(&more).text.len(), text(&more).shortened), (QUERY_CHARS, true));
    // The server's empty list of parameters is no part of what was sent; one with parameters stays.
    assert_eq!(text("()SELECT 1").text, "SELECT 1");
    assert_eq!(text("(@P1 int)SELECT @P1").text, "(@P1 int)SELECT @P1");
    assert!(text(&format!("(){}", "x".repeat(QUERY_CHARS))).shortened);
    // Two units each, as the server counts: never half a character.
    let wide = "\u{1F600}".repeat(QUERY_CHARS / 2 + 1);
    assert_eq!((text(&wide).text.chars().count(), text(&wide).shortened), (QUERY_CHARS / 2, true));
    let hidden = read(&vec![session_row(&[("encrypted", "1")])], &Vec::new(), IDLE);
    assert_eq!((&hidden.rows[0].query, extra(&hidden.rows[0], ExtraKey::Encrypted)), (&None, Some("1")));
}

#[test]
fn the_whole_text_is_given_only_for_the_statement_the_list_showed() {
    let list = tick(&ALL).sessions.unwrap();
    let r = by_application(&list, "app-writer");
    let ask = TextAsk {
        session: r.key,
        query_started: r.query_started,
        start: "UPDATE ".into(),
        seen: list.time,
        stamp: r.statement.clone(),
    };
    let Some(StatementStamp::Mssql { mark }) = &r.statement else { panic!("no mark") };
    let connected = r.key.started.unwrap().0.to_string();
    let row = |connected: &str, mark: &str, text: Option<&str>| {
        vec![vec![
            Some("58".to_owned()),
            Some(connected.to_owned()),
            Some(mark.to_owned()),
            text.map(str::to_owned),
            Some("0".to_owned()),
        ]]
    };
    let whole = mssql::query_text(&ask, &row(&connected, mark, Some("UPDATE t SET a = 1"))).unwrap();
    assert!(matches!(whole, FullText::Text { text } if text.text == "UPDATE t SET a = 1" && !text.shortened));
    let sent = mssql::query_text(&ask, &row(&connected, mark, Some("()UPDATE t"))).unwrap();
    assert!(matches!(sent, FullText::Text { text } if text.text == "UPDATE t"));
    // Another session has the number now, at once: its text is never given.
    assert_eq!(mssql::query_text(&ask, &row("5", mark, Some("UPDATE t"))), Ok(FullText::Gone));
    assert_eq!(mssql::query_text(&ask, &row(&connected, "other", Some("UPDATE t"))), Ok(FullText::Moved));
    assert_eq!(mssql::query_text(&ask, &row(&connected, mark, None)), Ok(FullText::Unknown(None)));
    assert_eq!(mssql::query_text(&ask, &Vec::new()), Ok(FullText::Gone));
    let unmarked = TextAsk { stamp: None, ..ask };
    assert_eq!(mssql::query_text(&unmarked, &Vec::new()), Ok(FullText::Unknown(None)));
}

#[test]
fn a_start_worked_out_from_an_age_may_move_and_the_statement_stays_the_same() {
    let ask = |started: i64, mark: &str| TextAsk {
        session: SessionKey { id: 70, started: Some(Timestamp(1)) },
        query_started: Some(Timestamp(started)),
        start: "UPDATE".into(),
        seen: Timestamp(NOW),
        stamp: Some(StatementStamp::Mssql { mark: mark.into() }),
    };
    assert!(ask(1_000, "m").same_statement(&ask(2_000, "m"), false));
    assert!(!ask(1_000, "m").same_statement(&ask(1_000, "n"), false));
}

#[test]
fn an_idle_sessions_last_batch_has_an_age_too() {
    let list = read(&vec![session_row(&[("elapsed_ms", "720000"), ("open_transactions", "1")])], &Vec::new(), IDLE);
    assert_eq!(list.rows[0].query_started, Some(Timestamp(NOW - 720_000_000)));
}

#[test]
fn the_server_line_names_what_it_is() {
    let s = tick(&ALL).server.unwrap();
    assert_eq!(s.version, "SQL Server 16.0.4325.4");
    assert_eq!(s.started, Some(Timestamp(s.read_at.0 - 278_776_160_000)));
    assert_eq!((s.max_connections, s.cache_bytes), (Some(32_767), None));
    let extra: Vec<(&str, &str)> = s.extra.iter().map(|e| (e.key.name(), e.value.as_str())).collect();
    assert_eq!(
        extra,
        [
            ("Edition", "Developer Edition (64-bit)"),
            ("committed_target_kb", "3025160"),
            ("cpu_count", "8"),
            ("IsHadrEnabled", "off")
        ]
    );
}

#[test]
fn a_tick_of_another_shape_is_an_error() {
    let all = rows(at!("tick"));
    assert!(matches!(
        mssql::tick(&server(), &ALL, &all[..3], &names(), Own::default()),
        Err(DecodeError::Malformed { what: "tick", .. })
    ));
    let counters = Want { sessions: None, locks: false, server: false, ..ALL };
    let s = mssql::tick(&server(), &counters, &all[..1], &names(), Own::default()).unwrap();
    assert!(s.sessions.is_none() && s.locks.is_none() && s.server.is_none());
}

#[test]
fn a_session_told_to_wait_alone_twice_is_one_line() {
    let waits = Waits {
        edges: vec![lk::Edge { waiter: 2, holder: Holder::Session(1), blame: Blame::Proven }],
        alone: vec![9, 1, 9, 5],
        partial: false,
    };
    let tree = Tree::build(&waits);
    let nodes: Vec<Holder> = tree.lines.iter().map(|l| l.node.clone()).collect();
    assert_eq!(nodes, [1, 2, 5, 9].map(Holder::Session));
    assert_eq!((tree.lines[0].alone, tree.lines[1].alone, tree.lines[3].alone, tree.waiting), (true, false, true, 4));
}

#[test]
fn the_question_datarig_asks_itself_is_no_statement_of_a_session() {
    let row = |program: &str, query: &str, more: &[(&str, &str)]| {
        let cells = [&[("program", program), ("query", query)], more].concat();
        read(&vec![session_row(&cells)], &Vec::new(), IDLE).rows.remove(0)
    };
    let is_check = |r: &SessionRow| r.query.is_none() && extra(r, ExtraKey::OwnCheck) == Some("1");
    for check in [mssql::OWN_CHECK, mssql::OWN_CHECK_WITH_WAIT] {
        assert!(is_check(&row("datarig-q-1a2b", check, &[("open_transactions", "1")])));
        // Another program's, another text, or one that runs now is shown as it is.
        for shown in [
            row("app", check, &[]),
            row("datarig-q-1a2b", &format!("{check} "), &[]),
            row("datarig-q-1a2b", check, &[("request", "0")]),
        ] {
            assert!(!is_check(&shown) && shown.query.is_some());
        }
    }
}
