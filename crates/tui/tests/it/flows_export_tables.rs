//! The explorer's export of several tables, through the real `App` event path with the fake
//! driver and real files in a scratch folder: the job opens a query session of its own (the test
//! plays it: it answers the peek of each table's columns and streams the rows into the export's
//! channel), reads each table's structure on the metadata session, and writes a file per table
//! with the tab export's writer. A table that fails is skipped; a file in the way or a lost
//! session stops the job; a cancel stops the table being written and the rest. Every table ends
//! once, and the job once.

use crate::common;

use common::*;
use datarig_core::driver::{
    ColumnMeta, DbCommand, DbError, DbEvent, ExportBatch, ExportGuard, ExportRead, ExportSink, PeekedRows, SessionRole,
};
use datarig_core::export::tables::Kind;
use datarig_i18n::Lang;
use datarig_tui::app::export::{ExportFormat, TableState, TablesConfirm, TablesRefused, TablesRequest, TablesTarget};
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{AppEvent, EventTarget};
use std::path::PathBuf;
use std::time::Duration;

pub(crate) const WAIT: Duration = Duration::from_secs(10);

/// A new empty folder for a test's files.
pub(crate) fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-export-tables-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(crate) fn columns() -> Vec<ColumnMeta> {
    vec![meta("id", "int4", true, false), meta("v", "text", false, false)]
}

pub(crate) fn rows(from: usize, n: usize) -> Vec<Vec<Option<String>>> {
    (from..from + n).map(|i| vec![Some(i.to_string()), Some(format!("r{i}"))]).collect()
}

/// `shop.<name>` with columns `id`, `v`; keyed by `id` when `key`.
pub(crate) fn structure(key: bool) -> datarig_core::driver::structure::TableStructure {
    let mut s = users_structure();
    s.columns.truncate(2);
    s.columns[1].name = "v".into();
    s.unique_constraints.clear();
    s.indexes.clear();
    if !key {
        s.primary_key = None;
    }
    s
}

/// The request for `tables` of `shop` (every one a table) into `dir/out`, as CSV.
pub(crate) fn request(h: &Harness, dir: &std::path::Path, tables: &[&str]) -> TablesRequest {
    TablesRequest {
        profile: h.app.profiles[0].id,
        database: None,
        schema: "shop".into(),
        tables: tables.iter().map(|t| (t.to_string(), Kind::Table)).collect(),
        format: ExportFormat::Csv,
        csv: Default::default(),
        target: TablesTarget::Folder(dir.join("out")),
        replace: Default::default(),
        confirmed: false,
    }
}

/// An event of the job's session (its generation as it is now).
pub(crate) fn job_db(h: &mut Harness, ev: DbEvent) {
    let j = h.app.tables_export().expect("a job");
    let (target, generation) = (EventTarget::Export(j.id), j.generation());
    h.app.on_app_event(AppEvent::Db { target, generation, ev });
}

/// The index of the job's session among those opened (the last query session).
fn job_session(h: &Harness) -> usize {
    h.roles().iter().rposition(|r| *r == SessionRole::Query).expect("the job's session")
}

/// Hand the workers' events in until a command `pick` takes was sent.
pub(crate) fn wait_sent<T>(h: &mut Harness, what: &str, mut pick: impl FnMut(DbCommand) -> Option<T>) -> T {
    let start = std::time::Instant::now();
    loop {
        if let Some(t) = h.sent().into_iter().find_map(&mut pick) {
            return t;
        }
        assert!(start.elapsed() < WAIT, "waited for {what}: {:?}", h.app.tables_export().map(|j| j.tables.clone()));
        h.app.pump_exports(Duration::from_millis(20));
    }
}

/// Hand the workers' events in until `done` holds.
pub(crate) fn pump_until(h: &mut Harness, what: &str, done: impl Fn(&Harness) -> bool) {
    let start = std::time::Instant::now();
    while !done(h) {
        assert!(start.elapsed() < WAIT, "waited for {what}: {:?}", h.app.tables_export().map(|j| j.tables.clone()));
        h.app.pump_exports(Duration::from_millis(20));
    }
}

/// The structure of `table` was asked for: answered (`key`: with a primary key).
pub(crate) fn answer_structure(h: &mut Harness, table: &str, key: bool) {
    let t = table.to_string();
    wait_sent(h, "the structure", |c| {
        matches!(&c, DbCommand::LoadStructure { table, .. } if *table == t).then_some(())
    });
    h.meta_db(
        "local-pg",
        DbEvent::Structure { schema: "shop".into(), table: table.into(), result: Ok(Box::new(structure(key))) },
    );
}

/// The peek of the current table's columns: its id and statement.
pub(crate) fn peek_sent(h: &mut Harness) -> (u64, String) {
    wait_sent(h, "the peek", |c| match c {
        DbCommand::Peek { id, sql, max_rows: 0 } => Some((id, sql)),
        _ => None,
    })
}

pub(crate) fn answer_peek(h: &mut Harness, result: Result<(), DbError>) {
    let (id, _) = peek_sent(h);
    let result = result.map(|()| PeekedRows { columns: columns(), rows: Vec::new(), more: false, classes: None });
    job_db(h, DbEvent::Peeked { id, result });
}

pub(crate) fn export_sent(h: &mut Harness) -> (u64, String, ExportGuard, ExportSink) {
    wait_sent(h, "the statement", |c| match c {
        DbCommand::Export { id, sql, guard, sink, .. } => Some((id, sql, guard, sink)),
        _ => None,
    })
}

/// Play the session: the columns and `rows` into `sink`.
pub(crate) fn stream(sink: ExportSink, rows: Vec<Vec<Option<String>>>) {
    std::thread::spawn(move || {
        if sink.blocking_send(ExportBatch::Columns(columns())).is_err() {
            return;
        }
        let _ = sink.blocking_send(ExportBatch::Rows(rows));
    })
    .join()
    .unwrap();
}

/// The current table's statement reads `n` rows to the end.
pub(crate) fn read_all(h: &mut Harness, n: usize) {
    let (id, _, _, sink) = export_sent(h);
    stream(sink, rows(0, n));
    let last = rows(n - 1, 1).pop();
    job_db(
        h,
        DbEvent::Exported { id, result: Ok(ExportRead { rows: n as u64, last, complete: true }), cancelled: false },
    );
}

/// Play the session from a thread: the columns, `n` rows, then (after the writer's progress
/// interval) one more, so the writer says how far it got; the sink is kept open (the statement
/// still runs) and handed back.
pub(crate) fn feed(sink: ExportSink, n: usize) -> std::thread::JoinHandle<ExportSink> {
    std::thread::spawn(move || {
        let _ = sink.blocking_send(ExportBatch::Columns(columns()));
        let _ = sink.blocking_send(ExportBatch::Rows(rows(0, n)));
        std::thread::sleep(Duration::from_millis(300));
        let _ = sink.blocking_send(ExportBatch::Rows(rows(n, 1)));
        sink
    })
}

pub(crate) fn states(h: &Harness) -> Vec<TableState> {
    h.app.tables_export().map(|j| j.tables.iter().map(|t| t.state.clone()).collect()).unwrap_or_default()
}

pub(crate) fn ended(h: &Harness) -> bool {
    h.app.tables_export().is_some_and(|j| j.ended.is_some())
}

fn status_text(h: &Harness) -> String {
    h.app.status.as_ref().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default()
}

#[test]
fn a_failed_table_is_skipped_and_the_job_goes_on() {
    let dir = scratch("skip");
    let mut h = Harness::connected(Lang::En);
    h.sent();
    h.app.start_tables_export(request(&h, &dir, &["a", "b", "c"])).unwrap();
    let session = job_session(&h);
    // a: its columns cannot be read (no permission).
    answer_structure(&mut h, "a", true);
    answer_peek(&mut h, Err("permission denied for table a".into()));
    // b: by its key, to the end; the answer of another peek is not its.
    answer_structure(&mut h, "b", true);
    let (peek, sql) = peek_sent(&mut h);
    assert_eq!(sql, "SELECT * FROM \"shop\".\"b\"");
    job_db(&mut h, DbEvent::Peeked { id: peek + 100, result: Err(DbError::Cancelled) });
    assert!(matches!(states(&h)[1], TableState::Running { .. }), "{:?}", states(&h));
    job_db(
        &mut h,
        DbEvent::Peeked {
            id: peek,
            result: Ok(PeekedRows { columns: columns(), rows: vec![], more: false, classes: None }),
        },
    );
    let (id, sql, guard, sink) = export_sent(&mut h);
    assert_eq!(guard, ExportGuard::Keyset);
    assert_eq!(sql, "SELECT * FROM \"shop\".\"b\" ORDER BY \"id\" LIMIT 10000");
    stream(sink, rows(0, 3));
    let last = rows(2, 1).pop();
    job_db(
        &mut h,
        DbEvent::Exported { id, result: Ok(ExportRead { rows: 3, last, complete: true }), cancelled: false },
    );
    // c: no key, one statement bounded by the lock wait; another session's lock is in the way.
    answer_structure(&mut h, "c", false);
    answer_peek(&mut h, Ok(()));
    let (id, sql, guard, sink) = export_sent(&mut h);
    assert_eq!((sql.as_str(), guard), ("SELECT * FROM \"shop\".\"c\"", ExportGuard::RepeatableBounded));
    drop(sink);
    job_db(
        &mut h,
        DbEvent::Exported { id, result: Err(DbError::LockTimeout("lock timeout".into())), cancelled: false },
    );
    pump_until(&mut h, "the end", ended);
    let s = states(&h);
    assert!(
        matches!(&s[0], TableState::Failed { reason, partial: None, .. } if reason.contains("permission denied")),
        "{s:?}"
    );
    let out = dir.join("out");
    assert!(matches!(&s[1], TableState::Done { rows: 3, path, .. } if *path == out.join("b.csv")), "{s:?}");
    assert_eq!(std::fs::read_to_string(out.join("b.csv")).unwrap(), "id,v\n0,r0\n1,r1\n2,r2\n");
    assert!(
        matches!(&s[2], TableState::Failed { reason, .. } if reason == "busy: another session holds a lock on it"),
        "{s:?}"
    );
    assert!(!out.join("c.csv").exists() && !out.join("c.csv.partial").exists(), "nothing kept without a row");
    assert_eq!(status_text(&h), "Exported 1 table; 2 failed, 0 not exported");
    assert!(h.session_closed(session), "its session closes at the end");
    // A late word of its session is dropped.
    job_db(&mut h, DbEvent::Lost { error: DbError::Closed });
    assert_eq!(states(&h), s);
}

#[test]
fn a_table_locked_for_a_moment_is_still_read_by_its_key() {
    let dir = scratch("locked");
    let mut h = Harness::connected(Lang::En);
    h.sent();
    h.app.start_tables_export(request(&h, &dir, &["a"])).unwrap();
    let asked = |h: &mut Harness| {
        wait_sent(h, "the structure", |c| matches!(c, DbCommand::LoadStructure { .. }).then_some(()));
    };
    asked(&mut h);
    let locked = DbEvent::Structure { schema: "shop".into(), table: "a".into(), result: Err(DbError::Locked) };
    h.meta_db("local-pg", locked);
    assert!(!h.sent().iter().any(|c| matches!(c, DbCommand::Peek { .. })), "it waits for the second read");
    h.advance(Duration::from_millis(500));
    answer_structure(&mut h, "a", true);
    answer_peek(&mut h, Ok(()));
    let (_, _, guard, sink) = export_sent(&mut h);
    assert_eq!(guard, ExportGuard::Keyset);
    drop(sink);
}

#[test]
fn a_file_in_the_way_stops_the_job() {
    let dir = scratch("in-the-way");
    let mut h = Harness::connected(Lang::En);
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("a.csv"), "keep me").unwrap();
    let req = request(&h, &dir, &["a", "b"]);
    let check = h.app.check_tables_targets(&req);
    pump_until(&mut h, "the check", |h| h.app.tables_targets_found(check).is_some());
    assert_eq!(h.app.tables_targets_found(check).unwrap(), [out.join("a.csv")]);
    h.sent();
    // Not agreed to replace it: a stops at its file, b is not exported.
    h.app.start_tables_export(req).unwrap();
    answer_structure(&mut h, "a", true);
    answer_peek(&mut h, Ok(()));
    pump_until(&mut h, "the end", ended);
    let s = states(&h);
    assert!(matches!(&s[0], TableState::Failed { reason, .. } if reason.contains("was not replaced")), "{s:?}");
    assert_eq!(s[1], TableState::NotRun);
    assert_eq!(std::fs::read_to_string(out.join("a.csv")).unwrap(), "keep me");
    assert!(h.sent().iter().all(|c| !matches!(c, DbCommand::Export { .. })), "nothing read");
    // Agreed to: replaced.
    let mut req = request(&h, &dir, &["a"]);
    req.replace.insert(out.join("a.csv"));
    h.app.start_tables_export(req).unwrap();
    answer_structure(&mut h, "a", true);
    answer_peek(&mut h, Ok(()));
    read_all(&mut h, 2);
    pump_until(&mut h, "the end", ended);
    assert_eq!(std::fs::read_to_string(out.join("a.csv")).unwrap(), "id,v\n0,r0\n1,r1\n");
}

#[test]
fn a_folder_that_cannot_be_made_stops_the_job() {
    let dir = scratch("no-folder");
    let mut h = Harness::connected(Lang::En);
    let mut req = request(&h, &dir, &["a", "b"]);
    req.target = TablesTarget::Folder(dir.join("missing").join("out"));
    h.app.start_tables_export(req).unwrap();
    pump_until(&mut h, "the end", ended);
    let s = states(&h);
    assert!(matches!(&s[0], TableState::Failed { reason, .. } if reason.contains("could not be made")), "{s:?}");
    assert_eq!(s[1], TableState::NotRun);
}

#[test]
fn losing_the_session_stops_the_job() {
    let dir = scratch("lost");
    let mut h = Harness::connected(Lang::En);
    h.app.start_tables_export(request(&h, &dir, &["a", "b"])).unwrap();
    answer_structure(&mut h, "a", false);
    answer_peek(&mut h, Ok(()));
    let (_, _, _, sink) = export_sent(&mut h);
    let feeder = feed(sink, 5);
    pump_until(&mut h, "the rows", |h| matches!(states(h)[0], TableState::Running { rows: 6, .. }));
    job_db(&mut h, DbEvent::Lost { error: DbError::Closed });
    pump_until(&mut h, "the end", ended);
    drop(feeder.join().unwrap());
    let s = states(&h);
    let partial = dir.join("out").join("a.csv.partial");
    assert!(
        matches!(&s[0], TableState::Failed { reason, rows: 6, partial: Some(p) }
            if reason.starts_with("the export's session ended") && *p == partial),
        "{s:?}"
    );
    assert_eq!(s[1], TableState::NotRun);
    assert_eq!(std::fs::read_to_string(&partial).unwrap().lines().count(), 7, "the rows written are kept");
}

#[test]
fn a_cancel_stops_the_table_being_written_and_the_rest() {
    let dir = scratch("cancel");
    let mut h = Harness::connected(Lang::En);
    h.app.start_tables_export(request(&h, &dir, &["a", "b", "c"])).unwrap();
    let session = job_session(&h);
    answer_structure(&mut h, "a", true);
    answer_peek(&mut h, Ok(()));
    read_all(&mut h, 1);
    answer_structure(&mut h, "b", true);
    answer_peek(&mut h, Ok(()));
    let (_, _, _, sink) = export_sent(&mut h);
    let feeder = feed(sink, 3);
    pump_until(&mut h, "the rows", |h| matches!(states(h)[1], TableState::Running { rows: 4, .. }));
    let st = status_text(&h);
    assert_eq!(st, "Exporting 2/3 b · 4 rows");
    assert!(h.app.stop_tables_export());
    assert!(h.session_cancelled(session), "its statement is cancelled");
    pump_until(&mut h, "the end", ended);
    drop(feeder.join().unwrap());
    let s = states(&h);
    assert!(matches!(s[0], TableState::Done { rows: 1, .. }), "{s:?}");
    let partial = dir.join("out").join("b.csv.partial");
    assert!(matches!(&s[1], TableState::Cancelled { rows: 4, partial: Some(p) } if *p == partial), "{s:?}");
    assert_eq!(s[2], TableState::NotRun);
    let c = h.app.tables_export().unwrap().counts();
    assert_eq!((c.done, c.failed, c.stopped, c.skipped), (1, 0, 1, 1), "stopped, not failed");
    let said = "Export stopped at b: 1 table exported, 0 failed, 1 not exported";
    assert_eq!(status_text(&h), said);
    assert!(h.app.tables_status_shown(), "a click there shows it");
    assert!(!h.app.stop_tables_export(), "nothing runs any more");
}

#[test]
fn one_job_at_a_time() {
    let dir = scratch("one");
    let mut h = Harness::connected(Lang::En);
    h.app.start_tables_export(request(&h, &dir, &["a"])).unwrap();
    assert_eq!(h.app.start_tables_export(request(&h, &dir, &["b"])), Err(TablesRefused::Running));
    let n = TablesRefused::Running.notice().unwrap();
    assert_eq!(n.render(&h.app.i18n).to_string(), "An export of tables runs already: stop it first, or wait for it");
    let mut file = request(&h, &dir, &["a", "b"]);
    file.target = TablesTarget::File(dir.join("x.csv"));
    h.app.stop_tables_export();
    assert_eq!(h.app.start_tables_export(file), Err(TablesRefused::OneFileManyTables));
}

#[test]
fn one_question_covers_views_and_a_prod_like_environment() {
    let dir = scratch("asks");
    // Views are asked about in every environment.
    let mut h = Harness::connected(Lang::En);
    let mut req = request(&h, &dir, &["a", "v"]);
    req.tables[1].1 = Kind::View;
    let Err(TablesRefused::NeedsConfirm(ask)) = h.app.start_tables_export(req.clone()) else { panic!("asks first") };
    assert_eq!(ask, TablesConfirm { views: vec!["v".into()], environment: None });
    let words: Vec<String> = ask.reasons().iter().map(|m| h.app.i18n.msg(m).to_string()).collect();
    assert_eq!(words, ["1 view: reading it runs its query on the server."]);
    assert!(h.app.start_tables_export(request(&h, &dir, &["a"])).is_ok(), "tables alone are not asked");
    h.app.stop_tables_export();
    // A read-only environment: the tables of no known key too, in the same question.
    let mut cfg = test_db_config();
    cfg.policies.insert("ro", datarig_core::policy::Policy { read_only: true, ..Default::default() });
    cfg.connections[0].policy = Some("ro".into());
    let mut h = Harness::connected_with(&cfg, Lang::En);
    req.profile = h.app.profiles[0].id;
    let asked = h.app.start_tables_export(req.clone());
    let Err(TablesRefused::NeedsConfirm(ask)) = asked else { panic!("asks first: {asked:?}") };
    assert_eq!(ask, TablesConfirm { views: vec!["v".into()], environment: Some(("ro".into(), vec!["a".into()])) });
    assert_eq!(ask.reasons().len(), 2);
    req.confirmed = true;
    h.app.start_tables_export(req).unwrap();
    assert!(h.app.tables_exporting());
}

/// A view is read with one agreed statement bounded by the lock wait; its writer's columns are
/// those its read sends (no peek).
#[test]
fn a_view_is_read_once_with_the_columns_its_read_sends() {
    let dir = scratch("view");
    let mut h = Harness::connected(Lang::En);
    let mut req = request(&h, &dir, &["v"]);
    req.tables[0].1 = Kind::View;
    req.confirmed = true;
    h.app.start_tables_export(req).unwrap();
    let (id, sql, guard, sink) = export_sent(&mut h);
    assert_eq!((sql.as_str(), guard), ("SELECT * FROM \"shop\".\"v\"", ExportGuard::ConfirmedBounded));
    stream(sink, rows(0, 2));
    let last = rows(1, 1).pop();
    job_db(
        &mut h,
        DbEvent::Exported { id, result: Ok(ExportRead { rows: 2, last, complete: true }), cancelled: false },
    );
    pump_until(&mut h, "the end", ended);
    assert!(matches!(states(&h)[0], TableState::Done { rows: 2, .. }), "{:?}", states(&h));
    assert_eq!(std::fs::read_to_string(dir.join("out").join("v.csv")).unwrap(), "id,v\n0,r0\n1,r1\n");
    assert!(h.sent().iter().all(|c| !matches!(c, DbCommand::Peek { .. } | DbCommand::LoadStructure { .. })));
}

#[test]
fn quit_disconnect_and_delete_count_the_job() {
    let dir = scratch("prompts");
    let mut h = Harness::connected(Lang::En);
    h.app.start_tables_export(request(&h, &dir, &["a", "b"])).unwrap();
    answer_structure(&mut h, "a", true);
    answer_peek(&mut h, Ok(()));
    let (_, _, _, sink) = export_sent(&mut h);
    // Quitting asks: work runs.
    h.ctrl('q');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    h.keys("n");
    assert!(!h.app.quit && h.app.tables_exporting());
    // Deleting the profile says the export stops.
    h.key(ratatui::crossterm::event::KeyCode::BackTab);
    h.goto("local-pg");
    h.keys("d");
    let details = h.app.overlays.confirm().map(|c| c.details.clone()).unwrap_or_default();
    assert!(details.contains(&datarig_i18n::Msg::Label(datarig_i18n::Label::ExplorerDeleteExport)), "{details:?}");
    h.keys("n");
    // Disconnecting asks, then stops it as its cancel does.
    h.keys(" cx");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "asks first");
    h.keys("y");
    drop(sink);
    pump_until(&mut h, "the end", ended);
    let s = states(&h);
    assert!(matches!(s[0], TableState::Cancelled { rows: 0, partial: None }), "{s:?}");
    assert_eq!(s[1], TableState::NotRun);
    // Both are said: the disconnect in the status bar, how the export ended in the Messages.
    assert!(h.status(160, 45).contains("Disconnected from local-pg"), "{}", h.status(160, 45));
    let kept = "Export stopped at a: 0 tables exported, 0 failed, 1 not exported";
    assert!(h.app.notices.iter().any(|n| *n.render(&h.app.i18n) == *kept), "{:?}", h.app.notices);
}

/// Closed while a table is written: how far it got is not said any more, neither from before the
/// close nor by what its writer still sends.
#[test]
fn a_closed_connection_leaves_no_progress_in_the_status_bar() {
    // Also deleted with a tab of another connection shown, which stays.
    for (delete, elsewhere) in [(false, false), (true, false), (true, true)] {
        let dir = scratch(&format!("progress-{delete}-{elsewhere}"));
        let mut cfg = test_db_config();
        let other = datarig_core::profile::ConnectionConfig { name: "other".into(), ..Default::default() };
        cfg.connections.push(other);
        let mut h = Harness::connected_with(&cfg, Lang::En);
        if elsewhere {
            let (tab, other) = (h.app.tab().id, h.app.profiles[1].id);
            h.app.tabs.bind(tab, Some(other));
        }
        h.app.start_tables_export(request(&h, &dir, &["a", "b"])).unwrap();
        answer_structure(&mut h, "a", true);
        answer_peek(&mut h, Ok(()));
        let (_, _, _, sink) = export_sent(&mut h);
        let feeder = feed(sink, 5);
        pump_until(&mut h, "the rows", |h| matches!(states(h)[0], TableState::Running { rows: 6, .. }));
        assert_eq!(status_text(&h), "Exporting 1/2 a · 6 rows");
        // More rows that the writer has not told of yet.
        let sink = feeder.join().unwrap();
        sink.blocking_send(ExportBatch::Rows(rows(6, 3))).unwrap();
        h.explore("local-pg");
        h.keys(if delete { "d" } else { " cx" });
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "asks first");
        h.keys("y");
        pump_until(&mut h, "the end", ended);
        drop(sink);
        let s = states(&h);
        assert!(matches!(s[0], TableState::Cancelled { rows: 6..=9, partial: Some(_) }), "{s:?}");
        let said = status_text(&h);
        assert!(!said.contains("Exporting"), "delete: {delete}, elsewhere: {elsewhere}: {said}");
        assert_eq!(said.contains("Disconnected from local-pg"), !delete, "{said}");
    }
}
