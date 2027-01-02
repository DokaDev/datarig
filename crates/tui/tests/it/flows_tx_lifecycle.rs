//! An open transaction meets what would end its session: closing the tab, disconnecting,
//! switching the connection or the database, deleting the profile, quitting. The question
//! offers to commit (`c`) or roll back (`r`) first, and goes on only once the server confirmed
//! each; anything else stops it. The idle warning, the explorer's mark, and the notes about
//! locks and rule changes.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbError, DbEvent, Outcome, TxOutcome};
use datarig_core::policy::{CommitRule, Policy};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::{I18n, Label, Lang, Msg};
use datarig_tui::app::action::Action;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::widgets::editor::Editor;
use ratatui::crossterm::event::KeyCode;
use std::time::Duration;

const MS: Duration = Duration::from_millis(3);

/// The test profile in environment `stg` (manual commit; idle warning `warning`).
fn config(warning: Option<Duration>) -> Config {
    let p = ConnectionConfig { policy: Some("stg".to_string()), ..ConnectionConfig::test_db() };
    let mut cfg = Config { connections: vec![p], ..Config::default() };
    cfg.policies.insert("stg", Policy { commit: CommitRule::Manual, tx_idle_warning: warning, ..Policy::default() });
    cfg
}

fn connected_in(lang: Lang, warning: Option<Duration>) -> Harness {
    let mut h = Harness::with_config(&config(warning), lang);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["public".into(), "shop".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    h.sent();
    h
}

fn connected() -> Harness {
    connected_in(Lang::En, Some(Duration::from_secs(300)))
}

/// Run `sql` in the active tab (yes to a question) and return the run's id.
fn run(h: &mut Harness, sql: &str) -> u64 {
    let mut editor = Editor::new(sql);
    editor.set_language(h.app.tab_language(h.app.tab().id));
    h.app.tab_mut().editor = editor;
    h.keys("ggvG$");
    h.sent();
    h.ctrl('e');
    if h.overlay_kind() == Some(OverlayKind::RunConfirm) {
        h.keys("y");
    }
    h.app.tab().exec.query_id
}

/// A write in the active tab that opens the transaction (`affected` rows).
fn write(h: &mut Harness, sql: &str, affected: u64) {
    let i = h.app.tabs.active_index();
    let id = run(h, sql);
    h.tab_db(i, DbEvent::Done { id, outcome: Outcome::Affected(affected), elapsed: MS });
    if !h.app.tab().exec.user_tx() {
        h.tab_db(i, DbEvent::ManualBegun { id, index: 0 });
        h.tab_db(i, DbEvent::Block(true));
        h.tab_db(i, DbEvent::TxOpen(true));
    }
}

/// The `EndTx` requests sent since the last look, with the session they went to.
fn ends(h: &mut Harness) -> Vec<(u64, bool)> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::EndTx { id, commit } => Some((id, commit)),
            _ => None,
        })
        .collect()
}

/// Tab `i`'s session answers its `EndTx` `id` with `outcome`, and the block ends.
fn ended(h: &mut Harness, i: usize, id: u64, outcome: TxOutcome) {
    let tabs = h.app.tabs.len();
    h.tab_db(i, DbEvent::TxEnded { id, outcome });
    h.tab_db(i, DbEvent::Block(false));
    // The answer may have gone on already (the tab closed).
    if h.app.tabs.len() == tabs {
        h.tab_db(i, DbEvent::TxOpen(false));
    }
}

fn buttons(h: &Harness) -> Vec<Label> {
    h.app.overlays.confirm().map(|c| c.buttons().0.into_iter().map(|b| b.0).collect()).unwrap_or_default()
}

fn status(h: &Harness) -> Option<Msg> {
    h.app.status.as_ref().map(|n| n.msg.clone())
}

#[test]
fn closing_a_tab_commits_or_rolls_back_first_and_closes_once_the_server_said() {
    for (key, commit, outcome) in [("c", true, TxOutcome::Committed), ("r", false, TxOutcome::RolledBack)] {
        let mut h = connected();
        h.ctrl('t');
        write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
        h.advance(Duration::from_secs(12));
        let tabs = h.app.tabs.len();
        h.ctrl('w');
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
        assert_eq!(
            buttons(&h),
            [Label::DialogButtonKeep, Label::TxButtonRollback, Label::TxButtonCommit, Label::DialogButtonClose]
        );
        let screen = h.screen(100, 30);
        assert!(screen.contains("1 change (3 rows) uncommitted for 0:12"), "{screen}");
        assert!(screen.contains("c commit · r roll back · y close anyway (rolls back) · Enter/n stay"), "{screen}");
        // Enter stays.
        h.key(KeyCode::Enter);
        assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, tabs));
        h.ctrl('w');
        h.keys(key);
        assert_eq!(h.overlay_kind(), None);
        let sent = ends(&mut h);
        assert_eq!(sent.len(), 1, "{key}");
        assert_eq!(sent[0].1, commit);
        assert_eq!(h.app.tabs.len(), tabs, "{key}: nothing closes before the server answered");
        let i = h.app.tabs.active_index();
        h.tab_db(i, DbEvent::TxEnded { id: sent[0].0, outcome });
        h.tab_db(i, DbEvent::Block(false));
        assert_eq!(h.app.tabs.len(), tabs, "{key}: not before the session says no transaction is open");
        h.tab_db(i, DbEvent::TxOpen(false));
        assert_eq!(h.app.tabs.len(), tabs - 1, "{key}: closed once it ended");
        // Closed with nothing open: it does not say a transaction was rolled back.
        let said = h.app.status.as_ref().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default();
        assert!(!said.contains("rolled back"), "{key}: {said}");
    }
}

#[test]
fn a_commit_that_does_not_happen_stops_and_the_tab_stays() {
    // Refused by the server.
    let mut h = connected();
    h.ctrl('t');
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let tabs = h.app.tabs.len();
    h.ctrl('w');
    h.keys("c");
    let (id, _) = ends(&mut h)[0];
    let i = h.app.tabs.active_index();
    h.tab_db(i, DbEvent::Failed { id, error: DbError::Server("deferred constraint".into()), cancelled: false });
    h.tab_db(i, DbEvent::Block(false));
    h.tab_db(i, DbEvent::TxOpen(false));
    assert_eq!(h.app.tabs.len(), tabs, "the tab stays");
    assert_eq!(status(&h), Some(Msg::TxEndStoppedCommit { tab: (i + 1).to_string() }));
    let notes: Vec<Msg> = h.app.tab().exec.run.notes.iter().map(|n| n.msg.clone()).collect();
    assert!(notes.contains(&Msg::TxCommitFailed { error: "deferred constraint".into() }), "{notes:?}");
    // Rolled back instead of committed: not what was asked, it stops too.
    let mut h = connected();
    h.ctrl('t');
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let tabs = h.app.tabs.len();
    h.ctrl('w');
    h.keys("c");
    let (id, _) = ends(&mut h)[0];
    let i = h.app.tabs.active_index();
    ended(&mut h, i, id, TxOutcome::RolledBackInstead);
    assert_eq!(h.app.tabs.len(), tabs);
    assert!(matches!(status(&h), Some(Msg::TxEndStoppedCommit { .. })));
    // The connection drops while committing: unknown, it stops.
    let mut h = connected();
    h.ctrl('t');
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let tabs = h.app.tabs.len();
    h.ctrl('w');
    h.keys("c");
    let (id, _) = ends(&mut h)[0];
    let i = h.app.tabs.active_index();
    h.tab_db(i, DbEvent::Failed { id, error: DbError::CommitUnknown, cancelled: false });
    assert!(matches!(status(&h), Some(Msg::TxEndStoppedCommit { .. })));
    h.tab_db(i, DbEvent::Lost { error: DbError::Closed });
    assert_eq!(h.app.tabs.len(), tabs, "the tab stays");
    assert_eq!(status(&h), Some(Msg::Label(Label::DbCommitUnknown)), "what matters is that it is not known");
    assert!(ends(&mut h).is_empty());
}

#[test]
fn a_failed_transaction_offers_only_rollback_and_running_statements_keep_todays_question() {
    let mut h = connected();
    h.ctrl('t');
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let i = h.app.tabs.active_index();
    h.tab_db(i, DbEvent::TxAborted(true));
    h.ctrl('w');
    assert_eq!(buttons(&h), [Label::DialogButtonKeep, Label::TxButtonRollback, Label::DialogButtonClose]);
    assert!(h.screen(100, 30).contains("r roll back · y close anyway (rolls back) · Enter/n stay"));
    h.keys("c");
    assert!(ends(&mut h).is_empty(), "no commit of a failed transaction");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    h.key(KeyCode::Esc);
    // A statement runs: cancelling comes first; the question is today's.
    h.tab_db(i, DbEvent::TxAborted(false));
    run(&mut h, "UPDATE shop.users SET name = 'y' WHERE id = 1");
    h.ctrl('w');
    assert_eq!(buttons(&h), [Label::DialogButtonKeep, Label::DialogButtonClose]);
}

#[test]
fn quitting_commits_every_open_transaction_one_by_one_then_quits() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.command("qa");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    let screen = h.screen(100, 30);
    assert!(screen.contains("Transactions are open in 2 tabs. Quitting rolls back what is not"), "{screen}");
    assert!(screen.contains("y quit anyway (rolls back)"), "{screen}");
    assert!(screen.contains("Tab 1: 1 change (3 rows) uncommitted for 0:00"), "{screen}");
    assert!(screen.contains("Tab 2: 1 change (1 row) uncommitted for 0:00"), "{screen}");
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let mut q = connected_in(lang, Some(Duration::from_secs(300)));
        write(&mut q, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
        q.ctrl('t');
        write(&mut q, "DELETE FROM shop.orders WHERE id = 9", 1);
        q.command("qa");
        let code = match lang {
            Lang::En => "en",
            Lang::Ko => "ko",
            Lang::Ja => "ja",
        };
        assert_screen!(format!("tx_quit_choices_{code}_80x24"), lang, q.draw(80, 24));
        assert_screen!(format!("tx_quit_choices_{code}_160x45"), lang, q.draw(160, 45));
    }
    h.keys("c");
    // One at a time: the first tab's first.
    let first = ends(&mut h);
    assert_eq!(first.len(), 1);
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    assert!(!h.app.quit, "not before every one ended");
    let second = ends(&mut h);
    assert_eq!(second.len(), 1);
    ended(&mut h, 1, second[0].0, TxOutcome::Committed);
    assert!(h.app.quit, "quit once both committed");

    // The second fails: it stops there, nothing quits.
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.command("qa");
    h.keys("c");
    let first = ends(&mut h);
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    let second = ends(&mut h);
    h.tab_db(1, DbEvent::Failed { id: second[0].0, error: DbError::Server("serialization".into()), cancelled: false });
    assert!(!h.app.quit);
    assert_eq!(status(&h), Some(Msg::TxEndStoppedCommit { tab: "2".into() }));
}

/// One tab's transaction failed, another's did not: quitting still offers to commit; `c` commits
/// the healthy one and rolls the failed one back (it cannot commit), then quits.
#[test]
fn quitting_commits_the_healthy_transactions_and_rolls_back_the_failed_ones() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.tab_db(1, DbEvent::TxAborted(true));
    h.command("qa");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    assert!(buttons(&h).contains(&Label::TxButtonCommit), "{:?}", buttons(&h));
    let screen = h.screen(100, 30);
    assert!(screen.contains("c commit · r roll back · y quit anyway (rolls back) · Enter/n stay"), "{screen}");
    assert!(screen.contains("1 transaction failed (tab 2): c rolls it back and commits the others."), "{screen}");
    h.keys("c");
    let first = ends(&mut h);
    assert_eq!(first.len(), 1);
    assert!(first[0].1, "the healthy one commits");
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    assert!(!h.app.quit);
    let second = ends(&mut h);
    assert_eq!(second.len(), 1);
    assert!(!second[0].1, "the failed one rolls back");
    ended(&mut h, 1, second[0].0, TxOutcome::RolledBack);
    assert!(h.app.quit, "quit once both ended");

    // The failed one recovers (a `ROLLBACK TO SAVEPOINT`) while the first commits: it is still
    // rolled back, as the question said.
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.tab_db(1, DbEvent::TxAborted(true));
    h.command("qa");
    h.keys("c");
    let first = ends(&mut h);
    h.tab_db(1, DbEvent::TxAborted(false));
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    let second = ends(&mut h);
    assert!(!second[0].1, "rolled back as the question said");

    // The rollback of the failed one fails: stopped there, said as a mixed end.
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.tab_db(1, DbEvent::TxAborted(true));
    h.command("qa");
    h.keys("c");
    let first = ends(&mut h);
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    let second = ends(&mut h);
    h.tab_db(1, DbEvent::Failed { id: second[0].0, error: DbError::Server("gone".into()), cancelled: false });
    assert!(!h.app.quit);
    assert_eq!(status(&h), Some(Msg::TxEndStoppedMixed { tab: "2".into() }));
    // Every one failed: only rollback, as before.
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.tab_db(0, DbEvent::TxAborted(true));
    h.command("qa");
    assert!(!buttons(&h).contains(&Label::TxButtonCommit), "{:?}", buttons(&h));
}

#[test]
fn disconnect_rolls_back_first_then_disconnects() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.app.dispatch(Action::DisconnectCurrent);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    assert!(buttons(&h).contains(&Label::TxButtonRollback));
    h.keys("r");
    let sent = ends(&mut h);
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].1);
    assert!(h.app.tab().exec.session.is_some(), "not before the server answered");
    ended(&mut h, 0, sent[0].0, TxOutcome::RolledBack);
    assert!(h.app.tab().exec.session.is_none(), "disconnected once it rolled back");
    assert_eq!(h.app.conns.state(h.app.profiles[0].id), datarig_tui::app::NodeState::Disconnected);
}

#[test]
fn switching_the_connection_or_the_database_offers_it_too() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.app.dispatch(Action::SetTabConnection);
    assert!(buttons(&h).contains(&Label::TxButtonCommit), "{:?}", buttons(&h));
    h.keys("c");
    let sent = ends(&mut h);
    ended(&mut h, 0, sent[0].0, TxOutcome::Committed);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::QuickConnect), "then the switch goes on");
}

#[test]
fn an_idle_transaction_is_warned_about_once_per_idle_period() {
    let mut h = connected_in(Lang::En, Some(Duration::from_secs(120)));
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    // The deadline is the only timer besides the status bar's second.
    let now = h.clock.now();
    h.ctrl('t');
    h.app.transient = None;
    assert_eq!(h.app.next_tick(now), Some(now + Duration::from_secs(120)), "another tab active: the deadline only");
    h.app.dispatch(Action::PrevTab);
    h.app.transient = None;
    h.advance(Duration::from_secs(119));
    assert!(!h.app.tab().exec.tx.as_ref().unwrap().warned);
    h.advance(Duration::from_secs(1));
    let tx = h.app.tab().exec.tx.clone().unwrap();
    assert!(tx.warned);
    let warning = Msg::TxIdleWarning {
        tab: "1".into(),
        time: "2:00".into(),
        commit: "Space x c".into(),
        rollback: "Space x r".into(),
    };
    assert_eq!(status(&h), Some(warning.clone()));
    let status_bar = h.status(160, 45);
    assert!(status_bar.contains("idle 2:00 · holding locks"), "{status_bar}");
    // A warning shorter than a minute shows the idle time too.
    let mut q = connected_in(Lang::En, Some(Duration::from_secs(10)));
    write(&mut q, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    q.advance(Duration::from_secs(10));
    assert!(q.status(160, 45).contains("idle 0:10 · holding locks"), "{}", q.status(160, 45));
    assert!(h.explorer_line().contains('◆') || h.screen(160, 45).contains("local-pg ◆"));
    insta::assert_snapshot!("tx_idle_warned_en_160x45", h.draw(160, 45).backend());
    insta::assert_snapshot!("tx_idle_warned_en_80x24", h.draw(80, 24).backend());
    // Once per idle period.
    h.app.status = None;
    h.advance(Duration::from_secs(600));
    assert_eq!(status(&h), None);
    let count =
        |h: &Harness| h.app.tab().exec.run.notes.iter().filter(|n| matches!(n.msg, Msg::TxIdleWarning { .. })).count();
    assert_eq!(count(&h), 1);
    // A statement starts a new idle period.
    write(&mut h, "UPDATE shop.users SET name = 'y' WHERE id = 1", 1);
    assert!(!h.app.tab().exec.tx.as_ref().unwrap().warned);
    h.advance(Duration::from_secs(121));
    assert!(h.app.tab().exec.tx.as_ref().unwrap().warned, "warned again");
    // Ended: no timer at all.
    h.keys(" xc");
    let sent = ends(&mut h);
    ended(&mut h, 0, sent[0].0, TxOutcome::Committed);
    h.app.transient = None;
    assert_eq!(h.app.next_tick(h.clock.now()), None);
    // `off`: no warning deadline; from another tab the only wakeup is the idle rollback's
    // warning, a minute before its 30m.
    let mut h = connected_in(Lang::En, None);
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    h.app.transient = None;
    let now = h.clock.now();
    assert_eq!(h.app.next_tick(now), Some(now + Duration::from_secs(29 * 60)), "no warning: no earlier wakeup");
}

#[test]
fn the_explorer_marks_a_profile_with_an_open_transaction() {
    let mut h = connected();
    assert!(!h.screen(160, 45).contains("local-pg ◆"));
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    assert!(h.screen(160, 45).contains("local-pg ◆"), "{}", h.screen(160, 45));
    // With icons off the same mark.
    h.app.icons = datarig_core::config::IconsSetting::Off;
    assert!(h.screen(160, 45).contains("local-pg ◆"));
}

#[test]
fn ddl_in_a_transaction_says_which_lock_it_holds() {
    let mut h = connected();
    run(&mut h, "ALTER TABLE shop.users ADD COLUMN zz_c int");
    let notes: Vec<Msg> = h.app.tab().exec.run.notes.iter().map(|n| n.msg.clone()).collect();
    assert!(
        notes
            .iter()
            .any(|m| matches!(m, Msg::TxDdlLockExclusive { step, target } if step == "1" && target.contains("users"))),
        "{notes:?}"
    );
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("ALTER TABLE".into()), elapsed: MS });
    run(&mut h, "CREATE INDEX zz_i ON shop.users (name)");
    let notes: Vec<Msg> = h.app.tab().exec.run.notes.iter().map(|n| n.msg.clone()).collect();
    assert!(notes.iter().any(|m| matches!(m, Msg::TxDdlLockShare { .. })), "{notes:?}");
}

#[test]
fn a_procedure_that_fails_in_the_open_transaction_says_how_to_run_it() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let id = run(&mut h, "CALL shop.archive()");
    h.tab_db(
        0,
        DbEvent::Failed { id, error: DbError::Server("invalid transaction termination".into()), cancelled: false },
    );
    h.tab_db(0, DbEvent::RunRolledBack { id });
    let notes: Vec<Msg> = h.app.tab().exec.run.notes.iter().map(|n| n.msg.clone()).collect();
    assert!(notes.contains(&Msg::Label(Label::TxCallInTx)), "{notes:?}");
    assert!(h.app.tab().exec.user_tx(), "the transaction stays");
}

#[test]
fn the_korean_close_question_comes_from_the_catalog() {
    let mut h = connected_in(Lang::Ko, Some(Duration::from_secs(300)));
    h.ctrl('t');
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('w');
    let ko = I18n::new(Lang::Ko);
    let screen = h.screen(100, 30);
    for l in [Label::TxButtonRollback, Label::TxButtonCommit] {
        assert!(screen.contains(ko.label(l).as_str()), "{screen}");
    }
}

#[test]
fn changing_the_commit_rule_keeps_the_open_transaction_and_says_so() {
    use datarig_tui::app::explorer::RowKind;
    use datarig_tui::app::profiles::Field;
    let dir = std::env::temp_dir().join(format!("datarig-txrule-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = config(Some(Duration::from_secs(300)));
    cfg.path = Some(dir.join("config.toml"));
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let env = h.app.environments().iter().find(|e| e.name == "stg").unwrap().id;
    h.app.focus = datarig_tui::app::Focus::Tree;
    h.app.explorer.select_kind(RowKind::Environment(env));
    h.keys("e");
    while h.form().focus != Field::EnvCommit {
        h.key(KeyCode::Tab);
    }
    h.key(KeyCode::Left);
    h.ctrl('s');
    assert!(!h.form_open());
    assert_eq!(h.app.transient.as_ref().map(|t| t.0.msg.clone()), Some(Msg::Label(Label::TxRuleChanged)));
    assert!(h.app.tab().exec.run.notes.iter().any(|n| n.msg == Msg::Label(Label::TxRuleChanged)));
    assert!(h.app.tab().exec.user_tx(), "the transaction stays open");
    assert!(!h.app.manual_commit(h.app.tab().id), "the next runs commit by themselves");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A press and a release on `text` (past the dialog's arming delay).
fn click_on(h: &mut Harness, text: &str) {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let t = h.draw(100, 30);
    let buf = t.backend().buffer();
    let (x, y) = (0..30)
        .find_map(|y| {
            let row = row_text(buf, y);
            row.find(text).map(|i| (datarig_tui::text::width(&row[..i]) as u16 + 1, y))
        })
        .unwrap_or_else(|| panic!("no {text:?}:\n{}", h.screen(100, 30)));
    h.advance(Duration::from_millis(500));
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
}

#[test]
fn the_buttons_take_clicks() {
    // The close question's "Commit first".
    let mut h = connected();
    h.ctrl('t');
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('w');
    click_on(&mut h, "Commit first");
    let sent = ends(&mut h);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1);
    // The summary's "Roll back" (and "Close").
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.keys(" xs");
    click_on(&mut h, "[ Close ]");
    assert_eq!(h.overlay_kind(), None);
    h.keys(" xs");
    click_on(&mut h, "Roll back  ");
    assert_eq!(h.overlay_kind(), None);
    let sent = ends(&mut h);
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].1);
}

#[test]
fn close_question_and_summary_snapshots() {
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let code = match lang {
            Lang::En => "en",
            Lang::Ko => "ko",
            Lang::Ja => "ja",
        };
        let mut h = connected_in(lang, Some(Duration::from_secs(300)));
        h.ctrl('t');
        write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
        h.ctrl('w');
        for (w, hgt) in [(80, 24), (160, 45)] {
            assert_screen!(format!("tx_close_choices_{code}_{w}x{hgt}"), lang, h.draw(w, hgt));
        }
        h.key(KeyCode::Esc);
        h.keys(" xs");
        assert_screen!(format!("tx_summary_{code}_80x24"), lang, h.draw(80, 24));
    }
}

#[test]
fn what_started_while_the_transactions_ended_asks_again_and_nothing_is_cancelled() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    run(&mut h, "SELECT 1");
    let i = h.app.tabs.active_index();
    let id = h.app.tab().exec.query_id;
    h.tab_db(i, DbEvent::Done { id, outcome: Outcome::Command("SELECT".into()), elapsed: MS });
    h.command("qa");
    h.keys("c");
    let first = ends(&mut h);
    assert_eq!(first.len(), 1);
    // While tab 1 commits, a statement starts in tab 2.
    run(&mut h, "SELECT pg_sleep(10)");
    assert!(h.app.tab().exec.running.is_some());
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    assert!(!h.app.quit, "not quit: something runs now");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "asked again");
    assert!(h.screen(100, 30).contains("A query is still running"), "{}", h.screen(100, 30));
    assert!(!h.cancelled.load(std::sync::atomic::Ordering::SeqCst), "nothing cancelled");
}

#[test]
fn a_pending_answer_says_it_waits_and_esc_stops_it() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.command("qa");
    h.keys("c");
    let first = ends(&mut h);
    h.app.transient = None;
    let bar = h.status(160, 45);
    assert!(bar.contains("Committing tab 1 of 2 first, then quit anyway · Esc stops waiting"), "{bar}");
    // Shown on the other tab too.
    h.app.dispatch(Action::PrevTab);
    h.app.transient = None;
    assert!(h.status(160, 45).contains("Committing tab 1 of 2"), "{}", h.status(160, 45));
    // A second question meanwhile offers no commit or rollback first.
    h.app.dispatch(Action::NextTab);
    h.ctrl('w');
    assert!(!buttons(&h).contains(&Label::TxButtonCommit), "{:?}", buttons(&h));
    h.key(KeyCode::Esc);
    // Esc stops waiting: the commit still says how it ended, nothing quits, nothing else ends.
    h.key(KeyCode::Esc);
    assert_eq!(h.app.transient.as_ref().map(|t| t.0.msg.clone()), Some(Msg::Label(Label::TxEndDropped)));
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    assert!(!h.app.quit);
    assert!(ends(&mut h).is_empty(), "tab 2 is not ended");
    assert!(h.app.tabs.iter().next().unwrap().exec.run.notes.iter().any(|n| matches!(n.msg, Msg::TxCommitted { .. })));
}

#[test]
fn a_tab_the_answer_waits_for_that_closes_stops_it() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.ctrl('t');
    write(&mut h, "DELETE FROM shop.orders WHERE id = 9", 1);
    h.command("qa");
    h.keys("c");
    let first = ends(&mut h);
    // Tab 2, still to be ended, is closed meanwhile (the server rolls it back).
    h.ctrl('w');
    h.keys("y");
    assert_eq!(h.app.transient.as_ref().map(|t| t.0.msg.clone()), Some(Msg::Label(Label::TxEndTabGone)));
    ended(&mut h, 0, first[0].0, TxOutcome::Committed);
    assert!(!h.app.quit);
}

#[test]
fn the_summary_closes_when_its_transaction_ends() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.keys(" xs");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::TxSummary));
    // The server ends it (a connection lost, the user's COMMIT elsewhere): it closes.
    h.tab_db(0, DbEvent::Block(false));
    h.tab_db(0, DbEvent::TxOpen(false));
    assert_eq!(h.overlay_kind(), None);
}

/// The summary closes by itself when its transaction ends: a `c` pressed as it goes, meant to
/// commit, does not open the chart of the rows under it but says it was ignored; a moment later
/// `c` opens the chart again. So when the summary went because its tab's session was closed (it
/// closes as it is drawn next).
#[test]
fn a_c_as_the_summary_closes_by_itself_is_ignored() {
    use datarig_tui::app::tabs::ResultView;
    for lost in [false, true] {
        let what = if lost { "session closed" } else { "ended by the server" };
        let mut h = connected();
        write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
        // Rows to chart, read in the transaction.
        let id = run(&mut h, "SELECT name, id FROM shop.users");
        let columns = vec![meta("name", "text", false, false), meta("id", "int4", true, false)];
        let rows = vec![vec![Some("a".into()), Some("1".into())], vec![Some("b".into()), Some("2".into())]];
        h.tab_db(0, DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: MS });
        h.keys(" xs");
        assert_eq!(h.overlay_kind(), Some(OverlayKind::TxSummary), "{what}");
        if lost {
            h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
            h.draw(100, 30);
        } else {
            h.tab_db(0, DbEvent::Block(false));
            h.tab_db(0, DbEvent::TxOpen(false));
        }
        assert_eq!(h.overlay_kind(), None, "{what}: closed");
        h.app.focus = datarig_tui::app::Focus::Results;
        h.keys("c");
        assert_eq!(h.app.tab().exec.view, ResultView::Rows, "{what}: no chart");
        let said = h.app.i18n.label(Label::TxSummaryClosed).to_string();
        let ignored = Msg::EditAskIgnored { said, key: "c".into() };
        assert_eq!(h.app.transient.as_ref().map(|t| t.0.msg.clone()), Some(ignored), "{what}");
        assert!(ends(&mut h).is_empty(), "{what}: nothing ended");
        h.advance(datarig_tui::app::edit::ANSWER_GUARD);
        h.keys("c");
        assert_eq!(h.app.tab().exec.view, ResultView::Chart, "{what}: a moment later c opens the chart");
    }
}

#[test]
fn an_idle_failed_transaction_is_told_to_roll_back() {
    let mut h = connected_in(Lang::En, Some(Duration::from_secs(60)));
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    h.tab_db(0, DbEvent::TxAborted(true));
    h.advance(Duration::from_secs(60));
    assert_eq!(
        status(&h),
        Some(Msg::TxIdleWarningAborted { tab: "1".into(), time: "1:00".into(), rollback: "Space x r".into() })
    );
}

#[test]
fn a_procedure_failing_otherwise_says_nothing_about_transactions() {
    let mut h = connected();
    write(&mut h, "UPDATE shop.users SET name = 'x' WHERE id < 4", 3);
    let id = run(&mut h, "CALL shop.archive()");
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Server("division by zero".into()), cancelled: false });
    h.tab_db(0, DbEvent::RunRolledBack { id });
    assert!(!h.app.tab().exec.run.notes.iter().any(|n| n.msg == Msg::Label(Label::TxCallInTx)));
}

// ── A commit that is on its way ─────────────────────────────────────────────

/// A tab with an open transaction whose commit was sent and has no answer; on a SQLite file with
/// `file`. The commit's number.
fn committing(file: bool) -> (Harness, u64) {
    let mut h = connected();
    write(&mut h, "INSERT INTO shop.users (name) VALUES ('a')", 1);
    if file {
        h.app.profiles[0].driver = "sqlite".into();
        h.app.profiles[0].path = Some("/data/shop.db".into());
    }
    h.sent();
    h.app.dispatch(Action::TxCommit);
    let sent = ends(&mut h);
    assert_eq!(sent.len(), 1);
    (h, sent[0].0)
}

fn still_open(id: u64) -> DbEvent {
    let error = DbError::TxStillOpen(Box::new(DbError::Cancelled));
    DbEvent::Failed { id, error, cancelled: false }
}

/// While a commit is on its way nothing says that closing rolls back. On a file it can be waited
/// for, or stopped and rolled back; on a server it may have arrived, so how it ends is not known.
#[test]
fn a_commit_on_its_way_is_asked_about_as_that() {
    for file in [true, false] {
        for action in [Action::Quit, Action::CloseTab] {
            let (mut h, id) = committing(file);
            h.app.dispatch(action);
            let text = h.app.overlays.confirm().expect("it asks").text.clone();
            let last = if file {
                assert_eq!(text, Msg::TxCommitWayFile { tabs: "1".into() });
                Label::TxButtonStopCommit
            } else {
                assert_eq!(text, Msg::TxCommitWayServer { tabs: "1".into() });
                buttons(&h)[2]
            };
            assert_eq!(buttons(&h)[1..], [Label::TxButtonWait, last], "{action:?}");
            // Without a word on how it ends nothing goes on.
            if file {
                h.keys("y");
                assert!(h.app.overlays.confirm().is_some(), "{action:?}: y is no answer");
            }
            h.key(KeyCode::Enter);
            assert!(h.app.overlays.confirm().is_none() && !h.app.quit && h.app.tabs.len() == 1);
            // Waited for: it goes on once the commit is through.
            h.app.dispatch(action);
            h.keys("c");
            assert!(!h.app.quit && ends(&mut h).is_empty(), "nothing more is asked");
            ended(&mut h, 0, id, TxOutcome::Committed);
            let gone = if action == Action::Quit { h.app.quit } else { h.app.tabs.is_empty() };
            assert!(gone, "{action:?} on a file: {file}");
        }
    }
}

/// `r` stops the commit and rolls back; one that got through first is saved: said, and nothing is
/// closed over it.
#[test]
fn a_commit_that_is_stopped_is_rolled_back_or_said_to_be_saved() {
    let (mut h, id) = committing(true);
    h.app.dispatch(Action::Quit);
    h.keys("r");
    assert!(ends(&mut h).is_empty(), "its answer comes first");
    h.tab_db(0, still_open(id));
    let back = ends(&mut h);
    assert!(matches!(back[..], [(_, false)]), "{back:?}");
    assert!(!h.app.quit);
    ended(&mut h, 0, back[0].0, TxOutcome::RolledBack);
    assert!(h.app.quit);

    let (mut h, id) = committing(true);
    h.app.dispatch(Action::Quit);
    h.keys("r");
    ended(&mut h, 0, id, TxOutcome::Committed);
    assert!(!h.app.quit);
    assert_eq!(status(&h), Some(Msg::TxCommitGotThrough { tab: "1".into() }));
}

/// A commit that does not happen stops the answer that waited for it.
#[test]
fn a_refused_commit_stops_what_waited_for_it() {
    let (mut h, id) = committing(true);
    h.app.dispatch(Action::Quit);
    h.keys("c");
    let error = DbError::TxStillOpen(Box::new(DbError::Server("busy".into())));
    h.tab_db(0, DbEvent::Failed { id, error, cancelled: false });
    assert!(!h.app.quit && h.app.tab().exec.user_tx());
    assert_eq!(status(&h), Some(Msg::TxEndStoppedCommit { tab: "1".into() }));
}

/// The question goes when the commit ends before it is answered, and its keys do nothing after.
#[test]
fn the_question_goes_when_the_commit_ends() {
    let (mut h, id) = committing(true);
    h.app.dispatch(Action::Quit);
    ended(&mut h, 0, id, TxOutcome::Committed);
    assert!(h.app.overlays.confirm().is_none() && !h.app.quit);
}

/// `Ctrl+C` while a commit waits: said to be stopped, with the transaction open.
#[test]
fn a_cancelled_commit_says_that_nothing_was_committed() {
    let (mut h, id) = committing(true);
    assert!(h.status(160, 45).contains("Ctrl+C cancel"), "a file's commit can be stopped: {}", h.status(160, 45));
    h.app.dispatch(Action::CancelQuery);
    assert_eq!(status(&h), Some(Msg::Label(Label::QueryCancelling)));
    h.tab_db(0, still_open(id));
    assert!(matches!(status(&h), Some(Msg::TxCommitCancelled { .. })), "{:?}", status(&h));
    assert!(h.app.tab().exec.user_tx());
}

/// A tab with an open transaction in which `sql` was run and has no answer; on a SQLite file with
/// `file`. The run's number.
fn typing_commit(file: bool, sql: &str) -> (Harness, u64) {
    let mut h = connected();
    write(&mut h, "INSERT INTO shop.users (name) VALUES ('a')", 1);
    let id = run(&mut h, sql);
    if file {
        h.app.profiles[0].driver = "sqlite".into();
        h.app.profiles[0].path = Some("/data/shop.db".into());
    }
    h.sent();
    (h, id)
}

fn stopped(id: u64) -> DbEvent {
    DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true }
}

/// What the database says when the typed `COMMIT` got through: the end of the transaction `before`
/// the run's answer, as a file's session does, or after it.
fn got_through(h: &mut Harness, before: bool, id: u64) {
    let done = DbEvent::Done { id, outcome: Outcome::Command("COMMIT".into()), elapsed: MS };
    let ends = [DbEvent::Block(false), DbEvent::TxOpen(false)];
    let events: Vec<DbEvent> =
        if before { ends.into_iter().chain([done]).collect() } else { [done].into_iter().chain(ends).collect() };
    for ev in events {
        assert!(!h.app.quit && !h.app.tabs.is_empty(), "gone on before the end was said");
        h.tab_db(0, ev);
    }
}

/// The ways out that end the tab's session: each asks about a commit that is on its way.
const WAYS_OUT: [Action; 3] = [Action::Quit, Action::CloseTab, Action::DisconnectCurrent];

fn went(h: &Harness, action: &Action) -> bool {
    match action {
        Action::Quit => h.app.quit,
        Action::CloseTab => h.app.tabs.is_empty(),
        _ => h.app.tabs.iter().all(|t| t.exec.session.is_none()),
    }
}

/// A typed `COMMIT` that is stopped leaves the transaction open: it is rolled back then, and what
/// was asked for goes on.
#[test]
fn a_typed_commit_that_is_stopped_is_rolled_back() {
    for action in WAYS_OUT {
        let (mut h, id) = typing_commit(true, "COMMIT");
        h.app.dispatch(action);
        assert_eq!(h.app.overlays.confirm().expect("it asks").text, Msg::TxCommitWayFile { tabs: "1".into() });
        h.keys("r");
        assert!(ends(&mut h).is_empty(), "its answer comes first");
        h.tab_db(0, stopped(id));
        let back = ends(&mut h);
        assert!(matches!(back[..], [(_, false)]), "{action:?}: {back:?}");
        assert!(!went(&h, &action));
        ended(&mut h, 0, back[0].0, TxOutcome::RolledBack);
        assert!(went(&h, &action), "{action:?}");
    }
}

/// A typed `COMMIT` that is waited for: on when it is through, whichever is said first; not when it
/// was refused or stopped.
#[test]
fn a_typed_commit_is_waited_for() {
    for action in WAYS_OUT {
        for file in [true, false] {
            // A file's session always says the end first.
            for before in if file { &[true][..] } else { &[true, false] } {
                let (mut h, id) = typing_commit(file, "COMMIT");
                h.app.dispatch(action);
                h.keys("c");
                got_through(&mut h, *before, id);
                assert!(went(&h, &action), "{action:?} on a file: {file}, its end said first: {before}");
            }

            let (mut h, id) = typing_commit(file, "COMMIT");
            h.app.dispatch(action);
            h.keys("c");
            h.tab_db(0, stopped(id));
            assert!(!went(&h, &action) && h.app.tab().exec.user_tx());
            assert_eq!(status(&h), Some(Msg::TxEndStoppedCommit { tab: "1".into() }), "{action:?}: {file}");
            assert!(h.app.end_pending_status().is_none(), "nothing waits any more");
        }
    }
    // It got through before it was stopped: said, and not closed over.
    let (mut h, id) = typing_commit(true, "COMMIT");
    h.app.dispatch(Action::Quit);
    h.keys("r");
    got_through(&mut h, true, id);
    assert!(!h.app.quit);
    assert_eq!(status(&h), Some(Msg::TxCommitGotThrough { tab: "1".into() }));
}

/// A run that commits and begins again: the new transaction is asked about, not waited for.
#[test]
fn a_transaction_begun_after_the_commit_is_asked_about() {
    let (mut h, id) = typing_commit(true, "COMMIT; BEGIN");
    h.tab_db(0, DbEvent::Started { id, index: 0 });
    h.app.dispatch(Action::Quit);
    h.keys("c");
    h.tab_db(0, DbEvent::Block(false));
    h.tab_db(0, DbEvent::TxOpen(false));
    h.tab_db(0, DbEvent::Finished { id, index: 0, outcome: Outcome::Command("COMMIT".into()), elapsed: MS });
    h.tab_db(0, DbEvent::Started { id, index: 1 });
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("BEGIN".into()), elapsed: MS });
    assert!(!h.app.quit && h.app.end_pending_status().is_none());
    assert!(h.app.overlays.confirm().is_some(), "asked again, about the new one");
}

/// A run that commits, begins and commits again: what waited for the first commit goes on once the
/// run is over. The second one ends another transaction, however that goes.
#[test]
fn a_commit_after_the_awaited_one_does_not_hide_it() {
    for second in [true, false] {
        let (mut h, id) = typing_commit(true, "COMMIT; BEGIN; COMMIT");
        h.tab_db(0, DbEvent::Started { id, index: 0 });
        h.app.dispatch(Action::Quit);
        h.keys("c");
        h.tab_db(0, DbEvent::Block(false));
        h.tab_db(0, DbEvent::TxOpen(false));
        h.tab_db(0, DbEvent::Finished { id, index: 0, outcome: Outcome::Command("COMMIT".into()), elapsed: MS });
        h.tab_db(0, DbEvent::Started { id, index: 1 });
        h.tab_db(0, DbEvent::Block(true));
        h.tab_db(0, DbEvent::TxOpen(true));
        h.tab_db(0, DbEvent::Finished { id, index: 1, outcome: Outcome::Command("BEGIN".into()), elapsed: MS });
        h.tab_db(0, DbEvent::Started { id, index: 2 });
        assert!(!h.app.quit && h.app.end_pending_status().is_some(), "the run goes on");
        if second {
            h.tab_db(0, DbEvent::Block(false));
            h.tab_db(0, DbEvent::TxOpen(false));
            h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("COMMIT".into()), elapsed: MS });
            assert!(h.app.quit);
        } else {
            h.tab_db(0, stopped(id));
            assert!(!h.app.quit && h.app.end_pending_status().is_none());
            assert!(h.app.overlays.confirm().is_some(), "asked about the second one, which is open");
        }
    }
}

/// SQL Server: a `COMMIT` of an inner level ends nothing, so nothing waits for the end.
#[test]
fn an_inner_commit_is_no_commit_on_its_way() {
    let (mut h, _) = typing_commit(false, "SELECT 1");
    h.tab_db(0, DbEvent::TxLevels(2));
    run(&mut h, "COMMIT");
    h.app.dispatch(Action::Quit);
    let text = &h.app.overlays.confirm().expect("it asks").text;
    assert!(!matches!(text, Msg::TxCommitWayServer { .. }), "{text:?}");
}

/// A session lost while its typed `COMMIT` is waited for: how it ended is not known, nothing goes on
/// and nothing waits for good.
#[test]
fn a_session_lost_under_a_typed_commit_stops_what_waited() {
    let (mut h, _) = typing_commit(false, "COMMIT");
    h.app.dispatch(Action::Quit);
    h.keys("c");
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!h.app.quit && h.app.end_pending_status().is_none(), "{:?}", status(&h));
}

/// A `COMMIT` that was cancelled and whose transaction is gone may have committed or not: an Apply
/// in it is not said to be in the table.
#[test]
fn a_cancelled_commit_that_ended_the_transaction_is_not_said_to_be_committed() {
    let (mut h, id) = typing_commit(false, "COMMIT");
    let epoch = h.app.tab().exec.tx_epoch;
    h.tab_db(0, stopped(id));
    h.tab_db(0, DbEvent::Block(false));
    assert_eq!(h.app.tab().exec.tx_ended, Some((epoch, datarig_tui::app::tabs::TxEnd::Unknown)));
}

/// A file's session says that the transaction ended before the answer of the `COMMIT` that did it:
/// known to be committed all the same.
#[test]
fn a_typed_commit_on_a_file_is_known_to_have_committed() {
    let (mut h, _) = typing_commit(true, "COMMIT");
    let epoch = h.app.tab().exec.tx_epoch;
    h.tab_db(0, DbEvent::Block(false));
    assert_eq!(h.app.tab().exec.tx_ended, Some((epoch, datarig_tui::app::tabs::TxEnd::Committed)));
}

/// A commit that a reader held up keeps other programs from reading the file until the transaction
/// ends: said in the status line and in Messages, typed or not, stopped or refused. Not of a commit
/// that was stopped before it was tried.
#[test]
fn a_commit_that_a_reader_held_up_says_that_nobody_can_read_the_file() {
    let locked = || DbError::LockTimeout("database is locked".into());
    let said = |h: &Harness| {
        let m = status(h).expect("it says so");
        assert!(h.app.tab().exec.run.notes.iter().any(|n| n.msg == m), "in Messages too: {m:?}");
        assert!(h.app.tab().exec.user_tx() && !h.app.tab().exec.readers_wait);
        let (msg, text) = (m.clone(), h.app.i18n.msg(&m).to_string());
        assert!(text.ends_with("other programs can't read the file either"), "{text}");
        msg
    };
    let (mut h, id) = committing(true);
    h.tab_db(0, DbEvent::ReadersWait);
    h.tab_db(0, still_open(id));
    assert!(matches!(said(&h), Msg::TxFileCommitStopped { .. }));

    let (mut h, id) = committing(true);
    h.tab_db(0, DbEvent::ReadersWait);
    h.tab_db(0, DbEvent::Failed { id, error: DbError::TxStillOpen(Box::new(locked())), cancelled: false });
    assert!(matches!(said(&h), Msg::TxFileNotCommitted { .. }));

    let (mut h, id) = typing_commit(true, "COMMIT");
    h.tab_db(0, DbEvent::ReadersWait);
    h.tab_db(0, stopped(id));
    assert!(matches!(said(&h), Msg::TxFileCommitStopped { .. }));

    let (mut h, id) = typing_commit(true, "COMMIT");
    h.tab_db(0, DbEvent::ReadersWait);
    h.tab_db(0, DbEvent::Failed { id, error: locked(), cancelled: false });
    assert!(matches!(said(&h), Msg::TxFileNotCommitted { .. }));

    let (mut h, id) = committing(true);
    h.tab_db(0, still_open(id));
    assert!(matches!(status(&h), Some(Msg::TxCommitCancelled { .. })), "never tried");
}

/// On a server `y` leaves a commit on its way: whether it was kept nobody will learn, so nothing says
/// that it was rolled back, the app's own commit or a typed one.
#[test]
fn leaving_a_commit_on_a_server_says_that_its_end_is_not_known() {
    for typed in [false, true] {
        for action in WAYS_OUT {
            let mut h = if typed { typing_commit(false, "COMMIT").0 } else { committing(false).0 };
            h.app.dispatch(action);
            h.keys("y");
            if action == Action::Quit && !h.app.quit {
                // The cancel of a typed one is given a moment.
                h.app.on_tick(std::time::Instant::now() + datarig_tui::app::QUIT_GRACE);
            }
            assert!(went(&h, &action), "{action:?}");
            let said = match action {
                Action::Quit => h.app.parting.join(" "),
                _ => h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default(),
            };
            assert!(said.contains("on its way") && said.contains("not known"), "{action:?} {typed}: {said:?}");
            assert!(!said.contains("roll"), "{action:?} {typed}: {said:?}");
            if action == Action::DisconnectCurrent {
                let ended = h.app.tab().exec.tx_ended.expect("it is not open any more").1;
                assert_eq!(ended, datarig_tui::app::tabs::TxEnd::Unknown);
            }
        }
    }
    // One that only holds changes is rolled back, and says so.
    let mut h = connected();
    write(&mut h, "INSERT INTO shop.users (name) VALUES ('a')", 1);
    h.app.dispatch(Action::DisconnectCurrent);
    h.keys("y");
    assert!(matches!(status(&h), Some(Msg::ConnDisconnectedTx { .. })), "{:?}", status(&h));
}

/// `COMMIT AND CHAIN`: the transaction waited for ended, and the next one is another. What waited goes
/// on, and the changes of the old one are not counted as open.
#[test]
fn a_chained_commit_ends_what_was_waited_for() {
    let (mut h, id) = typing_commit(false, "COMMIT AND CHAIN");
    h.app.dispatch(Action::Quit);
    h.keys("c");
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("COMMIT".into()), elapsed: MS });
    h.tab_db(0, DbEvent::Block(false));
    h.tab_db(0, DbEvent::TxOpen(false));
    assert!(h.app.quit);

    let (mut h, id) = typing_commit(false, "COMMIT AND CHAIN");
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("COMMIT".into()), elapsed: MS });
    for ev in [DbEvent::Block(false), DbEvent::TxOpen(false), DbEvent::Block(true), DbEvent::TxOpen(true)] {
        h.tab_db(0, ev);
    }
    assert_eq!(h.app.tab().exec.tx.as_ref().expect("the next one is open").changes, 0);
}

/// Another tab that reads the file is named as what a commit waits for.
#[test]
fn a_tab_that_reads_the_file_is_named() {
    let (mut h, id) = committing(true);
    h.ctrl('t');
    h.tab_db(1, DbEvent::FileRead(true));
    h.app.dispatch(Action::Quit);
    let text = &h.app.overlays.confirm().expect("it asks").text;
    assert_eq!(*text, Msg::TxCommitWayFileTab { tabs: "1".into(), tab: "2".into() });
    h.key(KeyCode::Enter);
    let error = || DbError::TxStillOpen(Box::new(DbError::LockTimeout("database is locked".into())));
    h.tab_db(0, DbEvent::ReadersWait);
    h.tab_db(0, DbEvent::Failed { id, error: error(), cancelled: false });
    let said = h.app.tabs.iter().next().unwrap().exec.run.notes.last().unwrap().msg.clone();
    assert!(matches!(&said, Msg::TxFileNotCommittedTab { tab, .. } if tab == "2"), "{said:?}");
    h.tab_db(1, DbEvent::FileRead(false));
    h.keys("gT");
    h.app.dispatch(Action::TxCommit);
    let id = ends(&mut h)[0].0;
    h.tab_db(0, DbEvent::ReadersWait);
    h.tab_db(0, DbEvent::Failed { id, error: error(), cancelled: false });
    assert!(matches!(status(&h), Some(Msg::TxFileNotCommitted { .. })), "{:?}", status(&h));
}

/// A tab on a SQLite file, in a transaction, whose `RELEASE` has no answer. The run's number.
fn releasing() -> (Harness, u64) {
    let mut cfg = config(None);
    cfg.connections[0].driver = "sqlite".into();
    cfg.connections[0].path = Some("/data/shop.db".into());
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["main".into()])));
    let id = run(&mut h, "SAVEPOINT a; INSERT INTO t VALUES (1)");
    h.tab_db(0, DbEvent::Started { id, index: 0 });
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed: MS });
    let id = run(&mut h, "RELEASE a");
    h.sent();
    (h, id)
}

/// On a file the outermost savepoint's `RELEASE` is a commit: waited for, or stopped. An inner one
/// ends nothing, so what is open is asked about.
#[test]
fn a_release_that_waits_is_a_commit() {
    let (mut h, id) = releasing();
    h.app.dispatch(Action::Quit);
    let text = &h.app.overlays.confirm().expect("it asks").text;
    assert_eq!(*text, Msg::TxCommitWayFile { tabs: "1".into() });
    h.keys("c");
    for ev in [DbEvent::Block(false), DbEvent::TxOpen(false)] {
        h.tab_db(0, ev);
    }
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("RELEASE".into()), elapsed: MS });
    assert!(h.app.quit);

    let (mut h, id) = releasing();
    h.app.dispatch(Action::Quit);
    h.keys("r");
    h.tab_db(0, stopped(id));
    assert!(matches!(ends(&mut h)[..], [(_, false)]));

    let (mut h, id) = releasing();
    h.app.dispatch(Action::Quit);
    h.keys("c");
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("RELEASE".into()), elapsed: MS });
    assert!(!h.app.quit && h.app.end_pending_status().is_none(), "nothing waits for good");
    assert!(h.app.overlays.confirm().is_some());

    // On a server it is no commit.
    let (mut h, _) = typing_commit(false, "RELEASE a");
    h.app.dispatch(Action::Quit);
    let text = &h.app.overlays.confirm().expect("it asks").text;
    assert!(!matches!(text, Msg::TxCommitWayServer { .. }), "{text:?}");
}

/// The question before a cancel counts no changes once a `ROLLBACK TO` undid some of them.
#[test]
fn a_cancel_after_going_back_to_a_savepoint_counts_nothing() {
    for back in [false, true] {
        let mut h = connected();
        write(&mut h, "INSERT INTO shop.users (name) VALUES ('a')", 1);
        if back {
            let id = run(&mut h, "ROLLBACK TRANSACTION TO SAVEPOINT s");
            h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Command("ROLLBACK".into()), elapsed: MS });
        }
        run(&mut h, "INSERT INTO shop.users (name) VALUES ('b')");
        h.app.profiles[0].driver = "sqlite".into();
        h.app.profiles[0].path = Some("/data/shop.db".into());
        h.app.dispatch(Action::CancelQuery);
        let text = &h.app.overlays.confirm().expect("it asks").text;
        match back {
            true => assert_eq!(*text, Msg::Label(Label::TxCancelWriteTextSome)),
            false => assert_eq!(*text, Msg::TxCancelWriteText { count: 1 }),
        }
    }
}
