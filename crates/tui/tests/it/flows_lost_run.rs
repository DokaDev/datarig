//! What the app says of a statement whose connection was lost while it ran (#1183): the server
//! may have committed it, or may do so yet, so running it again may write twice.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbError, DbEvent, KeyCatalog, Outcome, SessionRole};
use datarig_core::policy::{CommitRule, Policy};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::{Label, Lang};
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
        assert_eq!(messages(&h).contains("rolls the transaction that was open back"), known, "{sql}: {}", messages(&h));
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
