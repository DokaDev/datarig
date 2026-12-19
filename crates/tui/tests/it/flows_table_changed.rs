//! Changes applied in one table tab mark the other open tabs of the same table (same profile,
//! database, schema and table) once they are in the table: an Apply that committed, or the
//! commit of the transaction it ran in. The query bar of a marked tab says which tab changed
//! the table and the key that reads it again; nothing is read by itself. A run of the tab sent
//! after the mark clears it once its rows come. A rollback, a failed Apply, another database's tab of
//! the table, and the tab that applied are never marked.

use crate::common;

use common::*;
use datarig_core::config::{Config, IconsSetting};
use datarig_core::driver::{
    AppliedStep, ApplyError, ApplyFailure, ApplyTx, ColumnMeta, DbCommand, DbError, DbEvent, SchemaObjects, TxOutcome,
};
use datarig_core::edit::Step;
use datarig_core::policy::{CommitRule, Confirm, Policy};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::{Lang, Msg};
use datarig_tui::app::action::Action;
use datarig_tui::app::{Focus, TabId};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::KeyCode;
use std::time::Duration;

/// The profile confirms every write (an Apply shows its preview before `y`); `manual`: it
/// commits by hand.
fn config(manual: bool) -> Config {
    let mut cfg = Config {
        connections: vec![ConnectionConfig { policy: Some("stg".into()), ..ConnectionConfig::test_db() }],
        ..Config::default()
    };
    let commit = if manual { CommitRule::Manual } else { CommitRule::default() };
    cfg.policies.insert("stg", Policy { commit, confirm: Confirm::Writes, ..Policy::default() });
    cfg
}

/// Connected, the keys of `shop` read, `shop` open in the explorer with its tables `orders` and
/// `users`, the explorer focused.
fn explorer(lang: Lang, manual: bool) -> Harness {
    let mut h = Harness::connected_with(&config(manual), lang);
    h.app.icons = IconsSetting::Off;
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    let objects = SchemaObjects { tables: vec!["orders".into(), "users".into()], ..Default::default() };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.sent();
    h
}

fn users_columns() -> Vec<ColumnMeta> {
    vec![
        meta_from("id", "int8", true, USERS, 1),
        meta_from("email", "text", false, USERS, 2),
        meta_from("nickname", "text", false, USERS, 4),
    ]
}

/// The statements of the runs sent since the last look.
fn runs(h: &mut Harness) -> Vec<Vec<String>> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::Execute { statements, .. } => Some(statements),
            _ => None,
        })
        .collect()
}

/// Answer the active tab's current run with three rows of `shop.users`.
fn answer(h: &mut Harness) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let rows = (1..=3).map(|i| vec![Some(i.to_string()), Some(format!("u{i}@x")), Some(format!("n{i}"))]).collect();
    h.tab_db(index, DbEvent::Page { id, columns: Some(users_columns()), rows, more: false, elapsed: Duration::ZERO });
}

/// The explorer's cursor on `name`, the explorer focused.
fn on(h: &mut Harness, name: &str) {
    h.app.focus = Focus::Tree;
    let rows = h.app.explorer_rows();
    let i = h.rows().iter().position(|r| r.trim() == name).unwrap_or_else(|| panic!("no {name} in {:?}", h.rows()));
    h.app.explorer.select(&rows, i);
}

/// `Enter` on `users` (`new`: `T`, a new tab of it): its table tab, its run answered.
fn open(h: &mut Harness, name: &str, new: bool) -> TabId {
    on(h, name);
    match new {
        true => h.keys("T"),
        false => h.key(KeyCode::Enter),
    }
    assert!(h.app.tab().is_table());
    assert_eq!(runs(h).len(), 1);
    answer(h);
    h.app.tab().id
}

/// Two tabs of `shop.users`, the second active: their ids.
fn two_tabs(h: &mut Harness) -> (TabId, TabId) {
    let a = open(h, "users", false);
    let b = open(h, "users", true);
    assert_ne!(a, b);
    (a, b)
}

fn activate(h: &mut Harness, id: TabId) {
    let i = h.app.tabs.position(id).unwrap();
    h.app.tabs.activate(i);
}

fn index(h: &Harness, id: TabId) -> usize {
    h.app.tabs.position(id).unwrap()
}

/// The number the tab bar shows for `id`.
fn number(h: &Harness, id: TabId) -> usize {
    index(h, id) + 1
}

/// In the active table tab: the first row's email typed as `v`, applied (`y` in the preview):
/// the Apply sent, nothing answered.
fn edit_and_apply(h: &mut Harness, v: &str) -> (u64, Vec<Step>, ApplyTx) {
    h.app.focus = Focus::Results;
    h.keys("gg0le");
    if h.app.key_context() != Ctx::CellEdit {
        let name = h.app.profiles[0].name.clone();
        let st = users_structure();
        let ev = DbEvent::Structure { schema: "shop".into(), table: "users".into(), result: Ok(Box::new(st)) };
        h.meta_db(&name, ev);
    }
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    let n = h.app.tab().cell_edit.as_ref().map_or(0, |e| e.input.text().chars().count());
    for _ in 0..n {
        h.key(KeyCode::Backspace);
    }
    h.type_text(v);
    h.key(KeyCode::Enter);
    h.sent();
    h.command("apply");
    h.key(KeyCode::Char('y'));
    let mut sent: Vec<(u64, Vec<Step>, ApplyTx)> = h
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::ApplyEdits { id, steps, tx } => Some((id, steps, tx)),
            _ => None,
        })
        .collect();
    assert_eq!(sent.len(), 1, "one Apply sent");
    sent.remove(0)
}

/// Every step stood.
fn stood(steps: &[Step]) -> Vec<AppliedStep> {
    steps.iter().map(|s| AppliedStep { count: s.expect.count(), ..AppliedStep::default() }).collect()
}

/// An edit applied in tab `a` with automatic commit, answered: done.
fn applied_in(h: &mut Harness, a: TabId) {
    activate(h, a);
    let (id, steps, tx) = edit_and_apply(h, "z@x");
    assert_eq!(tx, ApplyTx::Commit);
    let i = index(h, a);
    h.tab_db(i, DbEvent::Applied { id, result: Ok(stood(&steps)) });
    assert_eq!(h.app.transient.take().map(|(n, _)| n.msg), Some(Msg::EditApplied { count: 1 }));
}

/// The tab `id` the mark is on: the number of the tab that changed its table.
fn mark(h: &Harness, id: TabId) -> Option<usize> {
    h.app.tabs.get(id).and_then(|t| t.doc.table_query.as_ref()).and_then(|q| q.changed_in).map(|(n, _)| n)
}

/// The text of the active tab's query bar at `w` columns, the explorer hidden.
fn bar_line(h: &mut Harness, w: u16) -> String {
    bar_beside(h, w, true)
}

/// [`bar_line`], the explorer shown unless `hidden` (the bar narrower than the screen).
fn bar_beside(h: &mut Harness, w: u16, hide: bool) -> String {
    let hidden = h.app.explorer.hidden;
    h.app.explorer.hidden = hide;
    h.app.detail.visible = false;
    let t = h.draw(w, 30);
    let y = h.app.layout.results.y + 1;
    h.app.explorer.hidden = hidden;
    row_text(t.backend().buffer(), y).trim_end().to_string()
}

/// An Apply that committed in one tab marks the other open tab of the table with its number;
/// the tab that applied is not marked. Nothing is sent to the marked tab.
#[test]
fn an_apply_marks_the_other_tabs_of_the_table() {
    let mut h = explorer(Lang::En, false);
    let (a, b) = two_tabs(&mut h);
    let c = open(&mut h, "users", true);
    let orders = open(&mut h, "orders", false);
    applied_in(&mut h, a);
    let n = number(&h, a);
    assert_eq!(mark(&h, b), Some(n));
    assert_eq!(mark(&h, c), Some(n));
    assert_eq!(mark(&h, a), None, "not its own apply");
    assert_eq!(mark(&h, orders), None, "another table");
    assert!(runs(&mut h).is_empty(), "nothing read by itself");
    let key = h.app.key_for(Action::RunStatement, Ctx::Grid);
    activate(&mut h, b);
    let bar = bar_line(&mut h, 160);
    assert!(bar.contains(&format!("changed in tab {n} · {key} reads again")), "{bar}");
    activate(&mut h, a);
    assert!(!bar_line(&mut h, 160).contains("changed in tab"));
    // A later Apply in another tab: its number wins, and the tab that applied first is marked.
    applied_in(&mut h, b);
    assert_eq!(mark(&h, a), Some(number(&h, b)));
    assert_eq!(mark(&h, c), Some(number(&h, b)));
    assert_eq!(mark(&h, b), Some(n), "its own Apply leaves its mark as it was");
}

/// The mark keeps the number the tab had at the Apply, also once that tab closes.
#[test]
fn the_number_stays_when_the_tab_that_applied_closes() {
    let mut h = explorer(Lang::En, false);
    let (a, b) = two_tabs(&mut h);
    applied_in(&mut h, a);
    let n = number(&h, a);
    activate(&mut h, a);
    h.app.dispatch(Action::CloseTab);
    assert!(h.app.tabs.get(a).is_none());
    activate(&mut h, b);
    assert!(bar_line(&mut h, 160).contains(&format!("changed in tab {n}")));
}

/// Under manual commit an Apply is not in the table until its transaction commits: the commit
/// marks the other tabs; a rollback marks none.
#[test]
fn under_manual_commit_only_the_commit_marks() {
    for commit in [true, false] {
        let mut h = explorer(Lang::En, true);
        let (a, b) = two_tabs(&mut h);
        activate(&mut h, a);
        let (id, steps, tx) = edit_and_apply(&mut h, "z@x");
        assert!(matches!(tx, ApplyTx::Keep { .. }), "{tx:?}");
        let i = index(&h, a);
        h.tab_db(i, DbEvent::Applied { id, result: Ok(stood(&steps)) });
        h.tab_db(i, DbEvent::ManualBegun { id, index: 0 });
        h.tab_db(i, DbEvent::Block(true));
        h.tab_db(i, DbEvent::TxOpen(true));
        assert_eq!(mark(&h, b), None, "not committed yet");
        h.command(if commit { "commit" } else { "rollback" });
        let end = h.sent().into_iter().find_map(|c| match c {
            DbCommand::EndTx { id, commit: c } if c == commit => Some(id),
            _ => None,
        });
        let end = end.expect("the end sent");
        let outcome = if commit { TxOutcome::Committed } else { TxOutcome::RolledBack };
        h.tab_db(i, DbEvent::TxEnded { id: end, outcome });
        h.tab_db(i, DbEvent::Block(false));
        h.tab_db(i, DbEvent::TxOpen(false));
        let want = commit.then(|| number(&h, a));
        assert_eq!(mark(&h, b), want, "commit {commit}");
        assert_eq!(mark(&h, a), None);
    }
}

/// A savepoint statement run in the tab after its Apply, before the commit: `SAVEPOINT` and
/// `RELEASE` keep the Apply's write, so the commit marks the other tabs; `ROLLBACK TO` may undo
/// it (the app cannot tell which savepoint came first), so the commit marks none.
#[test]
fn a_commit_after_a_savepoint_marks_unless_rolled_back_to_one() {
    use datarig_core::driver::Outcome;
    for (sql, tag, marks) in [
        ("SAVEPOINT s", "SAVEPOINT", true),
        ("RELEASE SAVEPOINT s", "RELEASE", true),
        ("ROLLBACK TO SAVEPOINT s", "ROLLBACK", false),
    ] {
        let mut h = explorer(Lang::En, true);
        let (a, b) = two_tabs(&mut h);
        activate(&mut h, a);
        let (id, steps, _) = edit_and_apply(&mut h, "z@x");
        let i = index(&h, a);
        h.tab_db(i, DbEvent::Applied { id, result: Ok(stood(&steps)) });
        h.tab_db(i, DbEvent::ManualBegun { id, index: 0 });
        h.tab_db(i, DbEvent::Block(true));
        h.tab_db(i, DbEvent::TxOpen(true));
        h.app.run(vec![sql.to_string()]);
        let q = h.app.tab().exec.query_id;
        h.tab_db(i, DbEvent::Done { id: q, outcome: Outcome::Command(tag.into()), elapsed: std::time::Duration::ZERO });
        h.command("commit");
        let end = h.sent().into_iter().find_map(|c| match c {
            DbCommand::EndTx { id, commit: true } => Some(id),
            _ => None,
        });
        h.tab_db(i, DbEvent::TxEnded { id: end.expect("the commit sent"), outcome: TxOutcome::Committed });
        h.tab_db(i, DbEvent::Block(false));
        h.tab_db(i, DbEvent::TxOpen(false));
        assert_eq!(mark(&h, b), marks.then(|| number(&h, a)), "{sql}");
    }
}

/// An Apply that failed, or was cancelled, changed nothing: no tab is marked.
#[test]
fn a_failed_apply_marks_nothing() {
    for why in [ApplyError::Count { got: 0 }, ApplyError::Db(DbError::Cancelled)] {
        let mut h = explorer(Lang::En, false);
        let (a, b) = two_tabs(&mut h);
        activate(&mut h, a);
        let (id, _, _) = edit_and_apply(&mut h, "z@x");
        let i = index(&h, a);
        h.tab_db(i, DbEvent::Applied { id, result: Err(ApplyFailure { step: Some(1), why }) });
        assert_eq!(mark(&h, b), None);
    }
}

/// A tab of the same table in another database is not marked.
#[test]
fn another_databases_tab_is_not_marked() {
    let mut h = explorer(Lang::En, false);
    let (a, b) = two_tabs(&mut h);
    h.app.tabs.get_mut(b).unwrap().context.database = Some("sales".into());
    applied_in(&mut h, a);
    assert_eq!(mark(&h, b), None);
}

/// The run key in the marked tab sends its run; the mark stays until the rows come, then goes.
#[test]
fn a_run_of_the_marked_tab_clears_the_mark_once_its_rows_come() {
    let mut h = explorer(Lang::En, false);
    let (a, b) = two_tabs(&mut h);
    applied_in(&mut h, a);
    activate(&mut h, b);
    h.app.focus = Focus::Results;
    h.app.dispatch(Action::RunStatement);
    assert_eq!(runs(&mut h).len(), 1, "the run sent");
    assert!(mark(&h, b).is_some(), "until its rows come");
    answer(&mut h);
    assert_eq!(mark(&h, b), None);
    assert!(!bar_line(&mut h, 160).contains("changed in tab"));
}

/// A marked tab of `shop.users` in `lang`, active, filtered by email (tab 2 applied).
fn marked(lang: Lang) -> Harness {
    let mut h = explorer(lang, false);
    let (a, b) = two_tabs(&mut h);
    activate(&mut h, b);
    h.command("where email LIKE '%@example.com'");
    let request = h.sent().into_iter().find_map(|c| match c {
        DbCommand::LoadTableKeys { id, .. } => Some(id),
        _ => None,
    });
    if let Some(id) = request {
        let keys = datarig_core::driver::keys::OrderKeys { primary_key: vec!["id".into()], ..Default::default() };
        h.meta_db("local-pg", DbEvent::TableKeys { id, result: Ok(keys) });
        h.sent();
    }
    answer(&mut h);
    applied_in(&mut h, a);
    activate(&mut h, b);
    h
}

/// The bar of a marked tab at a normal width and narrower ones: the key's words go before the
/// conditions are cut, what changed stays.
#[test]
fn table_changed_bar() {
    let mut h = marked(Lang::En);
    let mut out = String::new();
    for w in [160, 100, 80] {
        out.push_str(&format!("{w:>3} |{}|\n", bar_line(&mut h, w)));
    }
    // Beside the explorer: narrower still.
    out.push_str(&format!(" 80 explorer |{}|\n", bar_beside(&mut h, 80, false)));
    insta::assert_snapshot!(out);
}

/// The notice in Korean: its own words, the key as the keymap has it.
#[test]
fn the_notice_in_korean() {
    let mut h = marked(Lang::Ko);
    let key = h.app.key_for(Action::RunStatement, Ctx::Grid);
    let what = h.app.i18n.msg(&Msg::TableBarChanged { tab: "2".into() }).to_string();
    let again = h.app.i18n.msg(&Msg::TableBarChangedKey { key: key.clone() }).to_string();
    assert!(!what.contains("changed") && again.contains(&key), "{what} {again}");
    let bar = bar_line(&mut h, 160);
    assert!(bar.contains(&format!("{what} \u{00b7} {again}")), "{bar}");
    let bar = bar_line(&mut h, 80);
    assert!(bar.contains(&what) && !bar.contains(&again), "{bar}");
}

/// Under manual commit the tab that applied runs again before the commit: the rows its Apply
/// changed are replaced, the changes are still in the transaction. Its commit marks the other
/// tabs all the same.
#[test]
fn a_commit_marks_after_the_tab_that_applied_ran_again() {
    let mut h = explorer(Lang::En, true);
    let (a, b) = two_tabs(&mut h);
    activate(&mut h, a);
    let (id, steps, _) = edit_and_apply(&mut h, "z@x");
    let i = index(&h, a);
    h.tab_db(i, DbEvent::Applied { id, result: Ok(stood(&steps)) });
    h.tab_db(i, DbEvent::ManualBegun { id, index: 0 });
    h.tab_db(i, DbEvent::Block(true));
    h.tab_db(i, DbEvent::TxOpen(true));
    // Run again in the transaction: its rows replace those the Apply changed.
    h.app.focus = Focus::Results;
    h.app.dispatch(Action::RunStatement);
    assert_eq!(runs(&mut h).len(), 1, "the run sent");
    answer(&mut h);
    assert_eq!(mark(&h, b), None, "not committed yet");
    h.command("commit");
    let end = h.sent().into_iter().find_map(|c| match c {
        DbCommand::EndTx { id, commit: true } => Some(id),
        _ => None,
    });
    h.tab_db(i, DbEvent::TxEnded { id: end.expect("the commit sent"), outcome: TxOutcome::Committed });
    h.tab_db(i, DbEvent::Block(false));
    h.tab_db(i, DbEvent::TxOpen(false));
    assert_eq!(mark(&h, b), Some(number(&h, a)));
    assert_eq!(mark(&h, a), None);
}

/// A run of the marked tab sent before the changes were in the table may have read the rows
/// as they were: its rows leave the mark; only a run sent after it clears it.
#[test]
fn a_run_sent_before_the_change_keeps_the_mark() {
    let mut h = explorer(Lang::En, false);
    let (a, b) = two_tabs(&mut h);
    activate(&mut h, b);
    h.app.focus = Focus::Results;
    h.app.dispatch(Action::RunStatement);
    assert_eq!(runs(&mut h).len(), 1, "the run sent");
    applied_in(&mut h, a);
    let n = number(&h, a);
    assert_eq!(mark(&h, b), Some(n));
    activate(&mut h, b);
    answer(&mut h);
    assert_eq!(mark(&h, b), Some(n), "its run was sent before the change");
    h.app.focus = Focus::Results;
    h.app.dispatch(Action::RunStatement);
    assert_eq!(runs(&mut h).len(), 1, "the run sent");
    answer(&mut h);
    assert_eq!(mark(&h, b), None);
}

/// While a tab is marked, the hint line leads with the key that reads it again, in the grid
/// and with the focus in the explorer (the query bar may be too narrow for the key); offered
/// once, and gone once the tab's rows were read again.
#[test]
fn the_hint_line_leads_with_the_key_that_reads_again() {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = explorer(lang, false);
        let (a, b) = two_tabs(&mut h);
        applied_in(&mut h, a);
        activate(&mut h, b);
        let key = h.app.key_for(Action::RunStatement, Ctx::Grid);
        let label = h.app.i18n.label(datarig_i18n::Label::HintReadAgain).to_string();
        for focus in [Focus::Results, Focus::Tree] {
            h.app.focus = focus;
            let hints: Vec<(String, String)> = h.app.hints().into_iter().map(|(k, l)| (k, l.to_string())).collect();
            assert_eq!(hints.first(), Some(&(key.clone(), label.clone())), "{focus:?}: {hints:?}");
            assert_eq!(hints.iter().filter(|(k, _)| *k == key).count(), 1, "{focus:?}: {hints:?}");
        }
        // Not on the tab that applied.
        activate(&mut h, a);
        h.app.focus = Focus::Results;
        assert!(!h.app.hints().iter().any(|(_, l)| l.to_string() == label));
        // Gone once the marked tab read its rows again.
        activate(&mut h, b);
        h.app.focus = Focus::Results;
        h.app.dispatch(Action::RunStatement);
        answer(&mut h);
        assert!(!h.app.hints().iter().any(|(_, l)| l.to_string() == label));
    }
}
