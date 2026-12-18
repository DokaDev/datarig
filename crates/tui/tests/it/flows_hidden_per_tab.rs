//! Hidden columns belong to the table tab: a column hidden in one tab of a table leaves every
//! other open tab of it as it was, and the filter dialog's undo of a tab only brings back that
//! tab's own change. The last change is kept as the table's saved set: a new tab of the table
//! starts from it, a duplicate from the tab it copies. Each tab's set comes back after a
//! restart; a tab the file says nothing of (an earlier build's) takes the table's saved set, and
//! a set the file holds that cannot be read is said and kept in the file.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{ColumnMeta, DbCommand, DbEvent};
use datarig_core::paths::Paths;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::{Lang, Msg};
use datarig_tui::app::action::Action;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{Focus, Startup, TabId};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::KeyCode;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// A state directory of the test's own, removed when it ends.
struct State(PathBuf);

impl State {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-hidden-per-tab-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        State(dir)
    }

    fn workspace(&self) -> PathBuf {
        self.0.join("workspace.toml")
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn launch(cfg: &Config, state: &State) -> Harness {
    let (mut app, clock) = new_app_with_clock(cfg, Lang::En);
    let store = Arc::new(MemoryStore::new());
    app.set_secret_store(store.clone() as Arc<dyn SecretStore>);
    app.set_paths(Paths { data: None, state: Some(state.0.clone()) });
    let h = Harness { app, cancelled: Default::default(), driver: FakeDriver::default(), store, clock };
    let mut h = h.with_fake_driver();
    h.app.launch(Startup::Normal);
    h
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

/// `shop.users`' id, email and nickname.
fn users_columns() -> Vec<ColumnMeta> {
    vec![
        meta_from("id", "int8", true, USERS, 1),
        meta_from("email", "text", false, USERS, 2),
        meta_from("nickname", "text", false, USERS, 4),
    ]
}

/// Answer the active tab's current run with three rows of `shop.users`.
fn answer(h: &mut Harness) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let rows = (1..=3).map(|i| vec![Some(i.to_string()), Some(format!("u{i}@x")), Some(format!("n{i}"))]).collect();
    h.tab_db(index, DbEvent::Page { id, columns: Some(users_columns()), rows, more: false, elapsed: Duration::ZERO });
}

/// Connected `local-pg` with `shop.users` open in a table tab and answered; nothing sent since.
fn users(h: &mut Harness) -> TabId {
    h.explore("local-pg");
    h.key(KeyCode::Enter);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["analytics".into(), "public".into(), "shop".into()])));
    h.explore("local-pg");
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((vec!["users".to_string()], Vec::new()).into()) });
    h.goto("users");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    assert_eq!(runs(h).len(), 1);
    answer(h);
    h.sent();
    h.app.tab().id
}

/// `T` on `users` in the explorer: a new tab of it, its run answered; nothing sent since.
fn new_tab(h: &mut Harness) -> TabId {
    h.app.focus = Focus::Tree;
    h.goto("users");
    h.keys("T");
    assert_eq!(runs(h).len(), 1, "the new tab reads its rows");
    answer(h);
    h.sent();
    h.app.tab().id
}

/// `tab.duplicate` on the active tab: its copy, its run answered; nothing sent since.
fn duplicate(h: &mut Harness) -> TabId {
    h.app.dispatch(Action::DuplicateTab);
    assert_eq!(runs(h).len(), 1, "the copy reads its rows");
    answer(h);
    h.sent();
    h.app.tab().id
}

/// Tab `id` active, its grid focused.
fn go(h: &mut Harness, id: TabId) {
    let n = h.app.tabs.iter().position(|t| t.id == id).expect("the tab is open");
    h.app.dispatch(Action::GotoTab(u8::try_from(n + 1).unwrap()));
    assert_eq!(h.app.tab().id, id);
    h.app.focus = Focus::Results;
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

/// `C` on column `col` of the active tab's grid.
fn hide(h: &mut Harness, col: usize) {
    let g = &mut h.app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (0, col, None);
    h.keys("C");
}

/// Which columns tab `id`'s grid hides.
fn mask(h: &Harness, id: TabId) -> Vec<bool> {
    h.app.tabs.iter().find(|t| t.id == id).expect("the tab is open").grid.hidden.clone()
}

/// The filter dialog's undo, applied, in the active tab.
fn undo(h: &mut Harness) {
    h.keys("f");
    assert!(h.app.overlays.is_open(OverlayKind::FilterDialog));
    h.keys("u");
    h.key(KeyCode::Enter);
    assert!(!h.app.overlays.is_open(OverlayKind::FilterDialog));
}

/// A column hidden in the second tab of a table hides it there only: the first tab's grid and
/// set stay as they were, and nothing is sent for either.
#[test]
fn a_column_hidden_in_one_tab_leaves_the_other_tab_as_it_is() {
    let state = State::new("one");
    let mut h = launch(&test_db_config(), &state);
    let first = users(&mut h);
    let second = new_tab(&mut h);
    go(&mut h, second);
    hide(&mut h, 1);
    assert!(h.sent().is_empty(), "a view only: nothing is sent");
    assert_eq!(mask(&h, second), [false, true, false]);
    assert_eq!(mask(&h, first), [false, false, false], "the first tab is as it was");
    assert_eq!(h.app.hidden_columns(second), ["email"]);
    assert!(h.app.hidden_columns(first).is_empty());
    go(&mut h, first);
    assert_eq!(mask(&h, first), [false, false, false]);
    assert!(h.sent().is_empty());
}

/// The filter dialog's undo in a tab brings back only that tab's own change: never one made in
/// another tab of the same table.
#[test]
fn the_dialogs_undo_never_undoes_another_tabs_change() {
    let state = State::new("undo");
    let mut h = launch(&test_db_config(), &state);
    let first = users(&mut h);
    let second = new_tab(&mut h);
    go(&mut h, first);
    hide(&mut h, 2);
    go(&mut h, second);
    hide(&mut h, 1);
    assert_eq!((mask(&h, first), mask(&h, second)), (vec![false, false, true], vec![false, true, false]));
    go(&mut h, first);
    undo(&mut h);
    assert!(runs(&mut h).is_empty());
    assert_eq!(mask(&h, first), [false, false, false], "its own change undone");
    assert_eq!(mask(&h, second), [false, true, false], "the other tab's change stays");
    // Undone again: its own change back, the other tab's still as it was.
    undo(&mut h);
    assert_eq!((mask(&h, first), mask(&h, second)), (vec![false, false, true], vec![false, true, false]));
    go(&mut h, second);
    undo(&mut h);
    assert_eq!((mask(&h, first), mask(&h, second)), (vec![false, false, true], vec![false, false, false]));
}

/// A new tab of a table starts from the set changed last (in any tab of it); a duplicate starts
/// from the set of the tab it copies, also when that is not the table's saved set.
#[test]
fn a_new_tab_starts_from_the_last_change_and_a_duplicate_from_its_source() {
    let state = State::new("start");
    let mut h = launch(&test_db_config(), &state);
    let first = users(&mut h);
    go(&mut h, first);
    hide(&mut h, 1);
    let second = new_tab(&mut h);
    assert_eq!(mask(&h, second), [false, true, false], "the table's saved set");
    go(&mut h, second);
    hide(&mut h, 2);
    assert_eq!(mask(&h, first), [false, true, false]);
    let third = new_tab(&mut h);
    assert_eq!(mask(&h, third), [false, true, true], "the last change");
    go(&mut h, first);
    let copy = duplicate(&mut h);
    assert_eq!(mask(&h, copy), [false, true, false], "the source tab's set");
    assert_eq!(h.app.hidden_columns(copy), ["email"]);
    // The copy's own change stays in the copy.
    go(&mut h, copy);
    hide(&mut h, 0);
    assert_eq!(mask(&h, first), [false, true, false]);
    assert_eq!(mask(&h, copy), [true, true, false]);
}

/// After a restart each table tab has its own set again, without running. A tab the file says
/// nothing of takes the table's saved set; one whose `hidden` cannot be read is said, takes the
/// saved set too, and the value is kept in the file as it was.
#[test]
fn each_tab_comes_back_with_its_own_set() {
    let state = State::new("restart");
    let cfg = test_db_config();
    let mut h = launch(&cfg, &state);
    let first = users(&mut h);
    go(&mut h, first);
    hide(&mut h, 1);
    let second = new_tab(&mut h);
    go(&mut h, second);
    hide(&mut h, 2);
    h.app.dispatch(Action::Quit);
    assert!(h.app.quit);
    drop(h);
    let text = std::fs::read_to_string(state.workspace()).unwrap();
    assert!(text.contains(r#"hidden = ["email"]"#), "{text}");
    assert!(text.contains(r#"hidden = ["email", "nickname"]"#), "{text}");

    let mut h = relaunch(&state.0, || launch(&cfg, &state));
    let tables: Vec<TabId> = h.app.tabs.iter().filter(|t| t.is_table()).map(|t| t.id).collect();
    assert_eq!(tables.len(), 2);
    assert_eq!(h.app.hidden_columns(tables[0]), ["email"]);
    assert_eq!(h.app.hidden_columns(tables[1]), ["email", "nickname"]);
    assert!(runs(&mut h).is_empty(), "nothing runs by itself");
    drop(h);

    // The first tab's `hidden` edited into something that cannot be read, the second's taken
    // out (as an earlier build writes it).
    let text = std::fs::read_to_string(state.workspace()).unwrap();
    let text =
        text.replacen(r#"hidden = ["email"]"#, "hidden = 3", 1).replacen(r#"hidden = ["email", "nickname"]"#, "", 1);
    std::fs::write(state.workspace(), &text).unwrap();
    let mut h = relaunch(&state.0, || launch(&cfg, &state));
    assert!(h.app.notices.iter().any(|n| matches!(n.msg, Msg::WorkspaceQueriesUnread { count: 1 })));
    let said: Vec<String> = h.app.notices.iter().map(|n| h.app.i18n.msg(&n.msg).to_string()).collect();
    assert!(said.iter().any(|t| t.contains("row cap or column view could not be read")), "{said:?}");
    let tables: Vec<TabId> = h.app.tabs.iter().filter(|t| t.is_table()).map(|t| t.id).collect();
    // The dialog shows the second tab's set: the table's saved one.
    go(&mut h, tables[1]);
    h.keys("f");
    h.key(KeyCode::Esc);
    assert_eq!(h.app.hidden_columns(tables[1]), ["email", "nickname"], "the table's saved set");
    h.app.dispatch(Action::Quit);
    assert!(h.app.quit);
    drop(h);
    let text = std::fs::read_to_string(state.workspace()).unwrap();
    assert!(text.contains("hidden = 3"), "kept in the file: {text}");
}

/// A tab that comes back with both its hidden set and its invisible choice in the file still
/// keeps its later changes as the table's saved set: a new tab starts from the last change, not
/// from what the file held before it.
#[test]
fn a_restored_tabs_change_is_the_tables_saved_set() {
    let state = State::new("restored-change");
    let cfg = test_db_config();
    let mut h = launch(&cfg, &state);
    let first = users(&mut h);
    go(&mut h, first);
    hide(&mut h, 1);
    h.app.dispatch(Action::Quit);
    assert!(h.app.quit);
    drop(h);
    // The tab's entry holds both keys.
    let text = std::fs::read_to_string(state.workspace()).unwrap();
    assert!(text.contains(r#"hidden = ["email"]"#), "{text}");
    let text = text.replacen(r#"hidden = ["email"]"#, "hidden = [\"email\"]\ninvisible = false", 1);
    std::fs::write(state.workspace(), &text).unwrap();

    let mut h = relaunch(&state.0, || launch(&cfg, &state));
    let restored = users(&mut h);
    assert_eq!(h.app.hidden_columns(restored), ["email"]);
    go(&mut h, restored);
    hide(&mut h, 2);
    assert_eq!(h.app.hidden_columns(restored), ["email", "nickname"]);
    let fresh = new_tab(&mut h);
    assert_eq!(mask(&h, fresh), [false, true, true], "the last change");
}
