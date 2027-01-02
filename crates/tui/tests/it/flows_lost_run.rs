//! What the app says of a statement whose connection was lost while it ran (#1183): the server
//! may have committed it, or may do so yet, so running it again may write twice.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbError, DbEvent, KeyCatalog, Outcome, ServerEnd, SessionRole};
use datarig_core::policy::{CommitRule, Policy};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::{Label, Lang};
use datarig_tui::app::Focus;
use datarig_tui::app::action::Action;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::widgets::editor::Editor;
use ratatui::crossterm::event::KeyCode;
use std::sync::atomic::Ordering;
use std::time::Duration;

const NOT_KNOWN: &str = "Not known if it was committed, check the data";

fn connected(mysql: bool, manual: bool, lang: Lang) -> Harness {
    let driver = FakeDriver::default();
    driver.mysql.store(mysql, Ordering::SeqCst);
    let mut p = ConnectionConfig { policy: Some("rules".into()), ..ConnectionConfig::test_db() };
    if mysql {
        p.driver = "mysql".into();
    }
    let mut cfg = Config { connections: vec![p], ..Config::default() };
    let commit = if manual { CommitRule::Manual } else { CommitRule::default() };
    cfg.policies.insert("rules", Policy { commit, ..Policy::default() });
    let mut h = Harness::with_driver(&cfg, lang, driver);
    h.db(DbEvent::Connected);
    let mut keys = KeyCatalog::default();
    keys.add_function("app", "reads", true);
    keys.add_function("app", "writes", false);
    let name = h.app.profiles[0].name.clone();
    h.meta_db(&name, DbEvent::Keys(Ok(keys)));
    h
}

/// Send all of `sql`; its run's id.
fn send(h: &mut Harness, sql: &str) -> u64 {
    let mut editor = Editor::new(sql);
    editor.set_language(h.app.tab_language(h.app.tab().id));
    h.app.tab_mut().editor = editor;
    h.keys("ggvG$");
    h.ctrl('e');
    if h.app.overlays.run_confirm().is_some() {
        h.keys("y");
    }
    assert!(h.app.tab().exec.running.is_some(), "{sql} runs");
    h.app.tab().exec.query_id
}

/// The connection ends under the run `id`: its failure, then `Lost`.
fn lose(h: &mut Harness, id: u64, error: DbError) {
    h.tab_db(0, DbEvent::Failed { id, error: error.clone(), cancelled: false });
    h.tab_db(0, DbEvent::Lost { error });
}

/// The connection ends under `id`, which fails with `error`.
fn lose_as(h: &mut Harness, id: u64, error: DbError) {
    h.tab_db(0, DbEvent::Failed { id, error, cancelled: false });
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
}

fn messages(h: &Harness) -> String {
    h.app.tab().exec.run.notes.iter().map(|n| n.render(&h.app.i18n).to_string()).collect::<Vec<_>>().join("\n")
}

fn status(h: &Harness) -> String {
    h.app.tab().status.as_ref().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default()
}

/// What may write is not known to be committed; what only reads says nothing of it.
#[test]
fn a_statement_that_may_write_is_not_known_to_be_committed() {
    for (mysql, sql, known) in [
        (false, "INSERT INTO shop.users (email) VALUES ('x')", false),
        (false, "INSERT INTO shop.users (email) VALUES ('x') RETURNING id", false),
        (false, "WITH w AS (DELETE FROM shop.users WHERE id = 1 RETURNING id) SELECT * FROM w", false),
        (false, "CREATE TABLE shop.zz (n int)", false),
        (false, "CALL app.p()", false),
        (false, "SELECT app.writes(1)", false),
        (false, "SELECT app.new_one(1)", false),
        (false, "SELECT app.reads(1)", true),
        (false, "SELECT id FROM shop.users", true),
        (false, "SELECT id FROM shop.users FOR UPDATE", true),
        (false, "EXPLAIN ANALYZE DELETE FROM shop.users WHERE id = 1", true),
        (false, "VACUUM shop.users", true),
        (true, "INSERT INTO shop.users (email) VALUES ('x')", false),
        (true, "CALL shop.p()", false),
        (true, "SELECT id FROM shop.users", true),
    ] {
        for error in [DbError::Closed, DbError::Server("FATAL: terminating connection".into())] {
            let mut h = connected(mysql, false, Lang::En);
            let id = send(&mut h, sql);
            lose(&mut h, id, error);
            assert_eq!(status(&h).starts_with(NOT_KNOWN), !known, "{sql}: {}", status(&h));
            assert_eq!(messages(&h).contains("may still come"), !known, "{sql}: {}", messages(&h));
            assert_eq!(status(&h).contains("connection was lost: "), known, "{sql}: {}", status(&h));
        }
    }
}

/// `Lost` alone, without the failure of the run before it, says the same.
#[test]
fn a_run_that_never_failed_is_told_by_the_loss() {
    let mut h = connected(false, false, Lang::En);
    send(&mut h, "INSERT INTO shop.users (email) VALUES ('x')");
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(status(&h).starts_with(NOT_KNOWN), "{}", status(&h));
}

/// Of a run of several, the one that ran is named. At 80 columns the status line starts with what
/// matters, in both languages.
#[test]
fn the_statement_of_several_is_named_and_80_columns_say_what_matters() {
    let sql = "INSERT INTO shop.users (id) VALUES (1);\nINSERT INTO shop.users (id) VALUES (2);\n\
               INSERT INTO shop.users (id) VALUES (3);";
    for (lang, words) in [
        (Lang::En, [NOT_KNOWN, "statement 2 of 3"]),
        (Lang::Ko, ["커밋 여부를 알 수 없음, 데이터 확인 필요", "3개 중 2번째"]),
    ] {
        let mut h = connected(false, false, lang);
        let id = send(&mut h, sql);
        h.tab_db(0, DbEvent::Started { id, index: 0 });
        let elapsed = Duration::from_millis(3);
        h.tab_db(0, DbEvent::Finished { id, index: 0, outcome: Outcome::Affected(1), elapsed });
        h.tab_db(0, DbEvent::Started { id, index: 1 });
        lose(&mut h, id, DbError::Closed);
        assert!(words.iter().all(|w| status(&h).contains(w)), "{}", status(&h));
        // The Hangul of a drawn line takes two cells, the second of them blank.
        let line = h.status(80, 24);
        let packed = |s: &str| s.replace(' ', "");
        assert!(packed(&line).contains(&packed(words[0])), "{line}");
        println!("{line}");
    }
}

/// In a transaction of the user's the server rolls the statement back with it, but for one that
/// commits by itself.
#[test]
fn in_a_transaction_only_what_commits_by_itself_is_not_known() {
    for (mysql, sql, known) in [
        (false, "INSERT INTO shop.users (email) VALUES ('x')", true),
        (false, "CREATE TABLE shop.zz (n int)", true),
        (false, "COMMIT", false),
        (false, "END", false),
        (false, "ROLLBACK", true),
        (true, "INSERT INTO shop.users (email) VALUES ('x')", true),
        (true, "CREATE TABLE shop.zz (n int)", false),
        (true, "COMMIT", false),
    ] {
        let mut h = connected(mysql, false, Lang::En);
        h.tab_db(0, DbEvent::Block(true));
        h.tab_db(0, DbEvent::TxOpen(true));
        let id = send(&mut h, sql);
        lose(&mut h, id, DbError::Closed);
        assert_eq!(status(&h).starts_with(NOT_KNOWN), !known, "{sql}: {}", status(&h));
        assert_eq!(messages(&h).contains("rolls back what was not committed"), known, "{sql}: {}", messages(&h));
        assert!(!h.app.tab().exec.in_block && !h.app.tab().exec.tx_open, "{sql}");
    }
}

/// Manual commit opened its transaction right before the statement: it was not committed.
#[test]
fn under_manual_commit_the_first_write_was_not_committed() {
    let mut h = connected(false, true, Lang::En);
    let id = send(&mut h, "INSERT INTO shop.users (email) VALUES ('x')");
    lose(&mut h, id, DbError::Closed);
    assert!(status(&h).contains("changes were not committed"), "{}", status(&h));
    assert!(!messages(&h).contains("Not known"), "{}", messages(&h));
}

/// A procedure that commits by itself, which the user chose to run outside a transaction under manual
/// commit: no transaction was opened for it, so it is not known.
#[test]
fn under_manual_commit_a_statement_sent_outside_a_transaction_is_not_known() {
    let mut h = connected(false, true, Lang::En);
    let id = send(&mut h, "CALL shop.archive()");
    let error = DbError::NeedsNoTransaction("invalid transaction termination".into());
    h.tab_db(0, DbEvent::Failed { id, error, cancelled: false });
    h.tab_db(0, DbEvent::ManualRolledBack { id, index: 0 });
    assert!(h.app.overlays.run_confirm().is_some(), "asks to run it outside a transaction");
    // A choice taken the moment it shows could be a key meant for something else.
    h.draw(100, 30);
    h.advance(Duration::from_secs(1));
    h.keys("y");
    assert!(h.app.tab().exec.running.is_some());
    let id = h.app.tab().exec.query_id;
    lose(&mut h, id, DbError::Closed);
    assert!(status(&h).starts_with(NOT_KNOWN), "{}", status(&h));
}

/// A statement that failed or was cancelled on its own, and the connection lost later: nothing
/// of it is open. The next run starts anew.
#[test]
fn a_loss_after_the_statement_ended_says_nothing_of_it() {
    let insert = "INSERT INTO shop.users (email) VALUES ('x')";
    for (error, cancelled) in [(DbError::Server("ERROR: no".into()), false), (DbError::Cancelled, true)] {
        let mut h = connected(false, false, Lang::En);
        let id = send(&mut h, insert);
        h.tab_db(0, DbEvent::Failed { id, error, cancelled });
        h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
        assert!(!status(&h).contains("Not known"), "{}", status(&h));
    }
    // One whose failure is of a kind that may come with the loss, which came much later.
    let mut h = connected(false, false, Lang::En);
    let id = send(&mut h, insert);
    h.tab_db(0, DbEvent::Failed { id, error: DbError::SchemaChanged, cancelled: false });
    h.advance(Duration::from_secs(60));
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!status(&h).contains("Not known"), "{}", status(&h));
    let mut h = connected(false, false, Lang::En);
    let id = send(&mut h, insert);
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed: Duration::from_millis(3) });
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!status(&h).contains("Not known"), "{}", status(&h));
}

/// An Apply whose commit had no answer says so on the status line after the loss too, until the
/// tab does something else.
#[test]
fn an_unknown_apply_stays_on_the_status_line() {
    let mut h = connected(false, false, Lang::En);
    let unknown = datarig_tui::app::Notice::new(Label::EditFailedUnknown, datarig_tui::app::Level::Error);
    h.app.tab_mut().status = Some(unknown);
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(status(&h).starts_with("Apply result unknown, check the data"), "{}", status(&h));
    assert!(messages(&h).contains("connection was lost: "), "{}", messages(&h));
    h.key(KeyCode::Esc);
    let line = h.status(80, 24);
    assert!(line.contains("Apply result unknown, check the data"), "{line}");
    let id = send(&mut h, "SELECT 1");
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Affected(0), elapsed: Duration::from_millis(3) });
    assert!(!status(&h).contains("unknown"), "{}", status(&h));
}

/// The asks for the query of the tab's session since the last look.
fn asks(h: &mut Harness) -> Vec<u64> {
    let session = h.roles().iter().rposition(|r| *r == SessionRole::Query).expect("a query session");
    let asked = |c: DbCommand| if let DbCommand::SessionQuery { request } = c { Some(request) } else { None };
    h.sent_to(session).into_iter().filter_map(asked).collect()
}

fn done(h: &mut Harness, id: u64) {
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed: Duration::from_millis(3) });
}

/// After a session's first run it is asked, once, for the query that says whether it is still on its
/// server; that query shows once its connection was lost under a write, and not under a read.
#[test]
fn the_query_for_the_lost_session_shows_with_a_write_that_is_not_known() {
    let there = "SELECT count(*) FROM sessions WHERE id = 7";
    for (sql, shows) in [("INSERT INTO shop.users (email) VALUES ('x')", true), ("SELECT id FROM shop.users", false)] {
        for lang in [Lang::En, Lang::Ko] {
            let mut h = connected(false, false, lang);
            let id = send(&mut h, "SELECT 1");
            assert!(asks(&mut h).is_empty(), "nothing waits for it");
            done(&mut h, id);
            let asked = asks(&mut h);
            assert_eq!(asked.len(), 1);
            h.tab_db(0, DbEvent::SessionQuery { request: Some(asked[0]), sql: Some(there.into()) });
            let id = send(&mut h, sql);
            assert!(asks(&mut h).is_empty(), "asked once");
            lose(&mut h, id, DbError::Closed);
            assert_eq!(messages(&h).contains(there), shows, "{sql}: {}", messages(&h));
        }
    }
}

/// Not asked in a transaction, nor while a result is held; asked after the run that ended that. Without
/// an answer that names the session nothing is said of it.
#[test]
fn the_query_is_asked_once_nothing_is_open() {
    let mut h = connected(false, false, Lang::En);
    let id = send(&mut h, "BEGIN");
    done(&mut h, id);
    let asked = asks(&mut h);
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    for request in asked {
        h.tab_db(0, DbEvent::SessionQuery { request: Some(request), sql: None });
    }
    let id = send(&mut h, "SELECT 1");
    done(&mut h, id);
    assert!(asks(&mut h).is_empty(), "not in a transaction");
    let id = send(&mut h, "COMMIT");
    h.tab_db(0, DbEvent::Block(false));
    h.tab_db(0, DbEvent::TxOpen(false));
    done(&mut h, id);
    let asked = asks(&mut h);
    assert_eq!(asked.len(), 1, "after it");
    h.tab_db(0, DbEvent::SessionQuery { request: Some(asked[0]), sql: None });
    let id = send(&mut h, "INSERT INTO shop.users (email) VALUES ('x')");
    lose(&mut h, id, DbError::Closed);
    assert!(status(&h).starts_with(NOT_KNOWN) && !messages(&h).contains("To see whether"), "{}", messages(&h));
}

/// A driver that knows the query as it connects says it then: it shows also when the connection was
/// lost under the session's first run, and the session is not asked.
#[test]
fn a_query_said_at_connect_shows_for_the_first_run() {
    let there = "SELECT count(*) FROM sessions WHERE id = 7";
    let mut h = connected(true, false, Lang::En);
    let id = send(&mut h, "INSERT INTO shop.users (email) VALUES ('x')");
    h.tab_db(0, DbEvent::SessionQuery { request: None, sql: Some(there.into()) });
    h.tab_db(0, DbEvent::Connected);
    lose(&mut h, id, DbError::Closed);
    assert!(messages(&h).contains(there), "{}", messages(&h));
    assert!(asks(&mut h).is_empty());
}

/// A commit of the user's whose answer was lost is not known either: the query shows with it.
#[test]
fn the_query_shows_after_a_commit_that_is_not_known() {
    let there = "SELECT count(*) FROM sessions WHERE id = 7";
    let mut h = connected(false, true, Lang::En);
    let id = send(&mut h, "INSERT INTO shop.users (email) VALUES ('x')");
    h.tab_db(0, DbEvent::SessionQuery { request: None, sql: Some(there.into()) });
    h.tab_db(0, DbEvent::ManualBegun { id, index: 0 });
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    done(&mut h, id);
    h.command("commit");
    let ends = |c: DbCommand| if let DbCommand::EndTx { id, .. } = c { Some(id) } else { None };
    let id = h.sent().into_iter().find_map(ends).expect("the commit is sent");
    lose_as(&mut h, id, DbError::CommitUnknown);
    assert!(messages(&h).contains(there), "{}", messages(&h));
}

/// Manual commit opened the transaction for it, but a procedure may have committed that: not said to be rolled back.
#[test]
fn a_procedure_in_the_transaction_of_manual_commit_is_not_known() {
    for (sql, known) in [("CALL shop.p()", false), ("INSERT INTO shop.users (email) VALUES ('x')", true)] {
        let mut h = connected(true, true, Lang::En);
        let id = send(&mut h, sql);
        lose(&mut h, id, DbError::Closed);
        let said = messages(&h);
        assert_eq!(said.contains("Not known if it was committed"), !known, "{sql}: {said}");
        assert_eq!(said.contains("The statement's changes were not committed"), known, "{sql}: {said}");
    }
}

/// What the run is doing when its session ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// The server works on it and has said nothing.
    Waits,
    /// Its first rows came, and the next ones do.
    RowsCome,
    /// Its first rows came and the server holds the rest: nothing runs in the app.
    Held,
    /// `Ctrl+C` was pressed and is not answered.
    Cancelled,
    /// The same while rows came.
    CancelledWithRows,
    /// After `Ctrl+C` the rest still comes.
    Draining,
    /// After `Ctrl+C` the server says nothing, and may still be undoing changes.
    Undoing,
    /// The run is said cancelled, and the session goes on.
    SaidCancelled,
}

const STATES: [At; 8] = [
    At::Waits,
    At::RowsCome,
    At::Held,
    At::Cancelled,
    At::CancelledWithRows,
    At::Draining,
    At::Undoing,
    At::SaidCancelled,
];

/// Ends the session under the run of the given number, and gives what the app asked first. `None`: not a way out of
/// that state.
type End = fn(&mut Harness, u64, At) -> Option<String>;

/// How the session of a tab that runs something in an open transaction ends.
const ENDS: [(&str, End); 14] = [
    ("Ctrl+C again while the rest still comes", |h, _, at| {
        runs(at).then(|| {
            stop(h, at);
            h.tab_db(0, DbEvent::Draining(Some(2_000_000)));
            h.ctrl('c');
            yes(h)
        })
    }),
    ("Ctrl+C again while the server may still be undoing changes", |h, _, at| {
        runs(at).then(|| {
            stop(h, at);
            h.tab_db(0, DbEvent::MayUndo(Some(Duration::from_secs(42))));
            h.ctrl('c');
            yes(h)
        })
    }),
    ("no answer to Ctrl+C: given up by datarig", |h, id, at| given_up(h, id, at, DbError::StopNoAnswer(LIMIT))),
    ("no end to what comes: given up by datarig", |h, id, at| given_up(h, id, at, DbError::StopEndless(LIMIT))),
    // Not while the server may be undoing changes: that wait has no end of its own.
    ("no word from the session after Ctrl+C", |h, _, at| {
        (runs(at) && at != At::Undoing).then(|| {
            stop(h, at);
            h.advance(datarig_tui::app::CANCEL_GRACE + Duration::from_secs(1));
            String::new()
        })
    }),
    ("the line is cut", |h, id, at| {
        match at {
            At::Held | At::SaidCancelled => h.tab_db(0, DbEvent::Lost { error: DbError::Closed }),
            _ => lose(h, id, DbError::Closed),
        }
        Some(String::new())
    }),
    ("the line is cut after Ctrl+C", |h, id, at| given_up(h, id, at, DbError::Closed)),
    ("the server ends the session", |h, _, _| {
        h.tab_db(0, DbEvent::Lost { error: DbError::Server("Cannot continue the execution".into()) });
        Some(String::new())
    }),
    ("the server ends the session, and says so as the statement's error", |h, id, at| {
        // As SQL Server does for a session that was killed.
        let killed = || DbError::Server("Msg 596, Level 21, State 1: the session is in the kill state.".into());
        runs(at).then(|| {
            h.tab_db(0, DbEvent::Failed { id, error: killed(), cancelled: false });
            h.tab_db(0, DbEvent::Lost { error: killed() });
            String::new()
        })
    }),
    ("the tab is closed", |h, _, _| Some(goes(h, Action::CloseTab))),
    ("disconnect", |h, _, _| Some(goes(h, Action::DisconnectCurrent))),
    ("quit", |h, _, _| Some(goes(h, Action::Quit))),
    ("another connection for the tab", |h, _, _| {
        let asked = goes(h, Action::SetTabConnection);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::QuickConnect));
        h.key(KeyCode::Enter);
        Some(asked)
    }),
    ("the profile is deleted", |h, _, _| {
        h.app.focus = Focus::Tree;
        h.explore("local-pg");
        h.keys("d");
        Some(yes(h))
    }),
];

const LIMIT: Duration = Duration::from_secs(30);

fn runs(at: At) -> bool {
    !matches!(at, At::Held | At::SaidCancelled)
}

/// `Ctrl+C`, unless it was pressed already.
fn stop(h: &mut Harness, at: At) {
    if matches!(at, At::Waits | At::RowsCome) {
        h.ctrl('c');
    }
}

/// `y` to the question, and what it asked.
fn yes(h: &mut Harness) -> String {
    let c = h.app.overlays.confirm().expect("it asks");
    let asked = format!("{}\n{}", h.app.i18n.msg(&c.text), h.app.i18n.label(c.keys));
    h.keys("y");
    asked
}

fn goes(h: &mut Harness, action: Action) -> String {
    h.app.dispatch(action);
    let asked = yes(h);
    if action == Action::Quit && !h.app.quit {
        h.app.on_tick(std::time::Instant::now() + datarig_tui::app::QUIT_GRACE);
    }
    asked
}

/// The user stops the run, which the driver says first, then why the session ended: as it does on a real server
/// (`integration_mssql.rs`, `a_stopped_run_that_had_committed_is_not_said_to_be_rolled_back`).
fn given_up(h: &mut Harness, id: u64, at: At, why: DbError) -> Option<String> {
    runs(at).then(|| {
        stop(h, at);
        h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true });
        h.tab_db(0, DbEvent::Lost { error: why });
        String::new()
    })
}

/// A tab on SQL Server with an open transaction in which `sql` runs, as far as `at`, and the number of its run.
fn in_a_transaction(sql: &str, at: At) -> (Harness, u64) {
    let p = ConnectionConfig { driver: "sqlserver".into(), ..ConnectionConfig::test_db() };
    // A result is read to its end at once, as SQL Server's and MySQL's are; held, it is not.
    let driver = FakeDriver::default();
    driver.mysql.store(at != At::Held, Ordering::SeqCst);
    let mut h = Harness::with_driver(&Config { connections: vec![p], ..Config::default() }, Lang::En, driver);
    h.db(DbEvent::Connected);
    let id = send(&mut h, "SELECT 1");
    h.tab_db(0, DbEvent::Connected);
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed: Duration::ZERO });
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    let mut id = send(&mut h, sql);
    if matches!(at, At::RowsCome | At::Held | At::CancelledWithRows | At::Draining) {
        let columns = Some(vec![meta("id", "int", true, false)]);
        let rows = (0..500).map(|i| vec![Some(i.to_string())]).collect();
        h.tab_db(0, DbEvent::Page { id, columns, rows, more: true, elapsed: Duration::ZERO });
        assert_eq!(h.app.tab().exec.running.is_some_and(|r| r.fetch), at != At::Held, "{at:?}, {sql}");
        id = h.app.tab().exec.query_id;
    }
    if matches!(at, At::Cancelled | At::CancelledWithRows | At::Draining | At::Undoing | At::SaidCancelled) {
        h.ctrl('c');
    }
    match at {
        At::Draining => h.tab_db(0, DbEvent::Draining(Some(1_000_000))),
        At::Undoing => h.tab_db(0, DbEvent::MayUndo(Some(Duration::from_secs(42)))),
        At::SaidCancelled => h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true }),
        _ => {}
    }
    (h, id)
}

/// All that the app said since, and what the next run says, when there is a tab for one.
fn all_said(h: &mut Harness) -> Vec<String> {
    let mut said: Vec<String> = h.app.transient.iter().map(|(n, _)| n.render(&h.app.i18n).to_string()).collect();
    said.extend(h.app.status.iter().map(|n| n.render(&h.app.i18n).to_string()));
    said.extend(h.app.parting.iter().cloned());
    if !h.app.quit && !h.app.tabs.is_empty() {
        said.extend([status(h), messages(h)]);
        if h.app.tab().profile.is_some_and(|p| h.app.conns.is_connected(p)) {
            h.app.run(vec!["SELECT 1".to_string()]);
            h.tab_db(0, DbEvent::Connected);
            said.extend([messages(h), h.status(300, 45)]);
        }
    }
    said
}

/// The rollback as it is said: of what was not committed, never of "the transaction" or of a number of changes.
const ROLLED_BACK: [&str; 2] = ["what was not committed", "the transaction that was open is gone"];

/// What would say more than is known, even where a rollback is sure.
const TOO_MUCH: [&str; 7] = [
    "rolls the open transaction back",
    "rolls its open transaction back",
    "rolls the transaction back",
    "rolls the transaction that was open back",
    "transaction with it",
    "gone with it",
    "its uncommitted changes",
];

/// Whichever way the session ends, and whatever the run was doing: a rollback is said only of a statement that is
/// proven unable to commit the transaction. Of any other nothing says so, before or after, and something says that it
/// is not known.
#[test]
fn a_rollback_is_only_said_when_it_is_sure_in_every_state_and_by_every_way() {
    let sqls = [
        ("SELECT id FROM dbo.users", true),
        ("INSERT INTO dbo.users (name) VALUES ('x')", true),
        ("UPDATE dbo.users SET name = 'x' WHERE id = 1", true),
        ("DELETE FROM dbo.users WHERE id = 1", true),
        ("MERGE dbo.users u USING dbo.n ON u.id = n.id WHEN MATCHED THEN UPDATE SET name = n.name;", true),
        ("EXEC('COMMIT; WAITFOR DELAY ''00:03:00''')", false),
        ("EXEC dbo.p", false),
        ("dbo.p", false),
        ("COMMIT; WAITFOR DELAY '00:03:00'", false),
        ("WAITFOR DELAY '00:03:00'", false),
        ("CREATE TABLE dbo.t (id int)", false),
    ];
    let mut went = 0;
    for (way, end) in ENDS {
        for at in STATES {
            for (sql, sure) in sqls {
                let (mut h, id) = in_a_transaction(sql, at);
                let Some(asked) = end(&mut h, id, at) else { continue };
                went += 1;
                let said = [vec![asked], all_said(&mut h)].concat().join("\n");
                let what = format!("{way}, {at:?}, {sql}:\n{said}");
                let rolled_back = ROLLED_BACK.iter().any(|w| said.contains(w));
                let unknown = ["not known", "Not known", "could not be confirmed"].iter().any(|w| said.contains(w));
                assert!(!TOO_MUCH.iter().any(|w| said.contains(w)), "{what}");
                if sure {
                    // Of a question: true in both cases.
                    let either = said.contains("rolls back what is not committed yet");
                    assert!(rolled_back || unknown || either, "nothing is said of the transaction: {what}");
                } else {
                    assert!(unknown && !rolled_back, "{what}");
                }
            }
        }
    }
    assert_eq!(
        went,
        (ENDS.len() * STATES.len() - 7 * 2 - 1) * sqls.len(),
        "every way out of every state but those of a run"
    );
}

/// Once the server answered the whole run, with rows or an error of its own, what it says of the transaction holds
/// again: an open one is rolled back when the session ends.
#[test]
fn after_the_servers_last_answer_the_transaction_is_known_again() {
    for failed in [false, true] {
        let (mut h, id) = in_a_transaction("EXEC dbo.p", At::Waits);
        let elapsed = Duration::ZERO;
        h.tab_db(
            0,
            match failed {
                true => DbEvent::Failed { id, error: DbError::Server("Divide by zero".into()), cancelled: false },
                false => DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed },
            },
        );
        // It may have committed what came before and begun another one: what was read in it is not said to be undone.
        assert!(h.app.tab().exec.in_block && h.app.tab().exec.tx_mixed);
        // The end of the session comes later: right after the error it would be the same news.
        h.advance(Duration::from_secs(6));
        h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
        assert!(messages(&h).contains("rolls back what was not committed"), "{failed}: {}", messages(&h));
        assert!(!TOO_MUCH.iter().any(|w| messages(&h).contains(w)), "{failed}: {}", messages(&h));
        let ended = h.app.tab().exec.tx_ended.expect("it is not open any more").1;
        assert_eq!(ended, datarig_tui::app::tabs::TxEnd::Unknown, "{failed}");
    }
}

/// The statement ended the open transaction and began another, and the driver says so: how the earlier one ended is
/// what it says, before the run's answer, after it or after a cancel. Then the session ends: where the earlier end is
/// known nothing is in doubt, and only what was not committed is rolled back; where it is not, a cancelled run stays
/// not known.
#[test]
fn the_news_of_a_transaction_that_began_inside_the_statement_wins() {
    use datarig_tui::app::tabs::TxEnd;
    for (how, end, said) in [
        (ServerEnd::Committed, TxEnd::Committed, "Statement 1 committed the open transaction and began a new"),
        (ServerEnd::RolledBack, TxEnd::RolledBack, "Statement 1 rolled back the open transaction and began a new"),
        (ServerEnd::Unknown, TxEnd::Unknown, "Statement 1 may have ended the open transaction and begun a new"),
    ] {
        for when in ["before the answer", "after the answer", "after its error", "after a cancel"] {
            let what = format!("{how:?}, {when}");
            let (mut h, id) = in_a_transaction("EXEC dbo.p", At::Waits);
            let answer = || DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed: Duration::ZERO };
            match when {
                "after the answer" => h.tab_db(0, answer()),
                "after its error" => {
                    let error = DbError::Server("Divide by zero".into());
                    h.tab_db(0, DbEvent::Failed { id, error, cancelled: false });
                }
                "after a cancel" => {
                    h.ctrl('c');
                    h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true });
                }
                _ => {}
            }
            h.tab_db(0, DbEvent::TxBeganInside { id, ended: Some(how) });
            h.tab_db(0, DbEvent::Block(false));
            h.tab_db(0, DbEvent::TxOpen(false));
            let earlier = h.app.tab().exec.tx_ended.expect("the earlier one ended").1;
            assert_eq!(earlier, end, "{what}");
            h.tab_db(0, DbEvent::Block(true));
            h.tab_db(0, DbEvent::TxOpen(true));
            if when == "before the answer" {
                h.tab_db(0, answer());
            }
            assert!(messages(&h).contains(said), "{what}: {}", messages(&h));
            assert!(h.app.tab().exec.user_tx(), "{what}");

            h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
            let all = messages(&h);
            assert!(all.contains(said), "{what}: {all}");
            let doubt = ["after its error", "after a cancel"].contains(&when) && how == ServerEnd::Unknown;
            assert_eq!(all.contains(NOT_KNOWN) || status(&h).starts_with(NOT_KNOWN), doubt, "{what}: {all}");
            assert_eq!(all.contains("rolls back what was not committed"), !doubt, "{what}: {all}");
            assert!(!TOO_MUCH.iter().any(|w| all.contains(w)), "{what}: {all}");
        }
    }
}
