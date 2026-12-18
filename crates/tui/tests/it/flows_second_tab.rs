//! A table in a second tab: `T` in the explorer (its menu entry, a middle click on the row)
//! always opens a new tab of the table reading every row; `Space t d` (the tab menu,
//! `:tabduplicate`) copies a table tab with its filter, order and limit as applied and its
//! results pane's layout, never its pending edits. The later tabs of one table are titled
//! ` (2)`, ` (3)`, renumbered when one closes. `Enter` on a table goes to the tab of it used
//! most recently. Two tabs of one table both come back after a restart.

use crate::common;

use common::*;
use datarig_core::config::{Config, IconsSetting};
use datarig_core::driver::{ColumnMeta, DbCommand, DbEvent, SchemaObjects};
use datarig_core::paths::Paths;
use datarig_core::query::{Dir, OrderKey};
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::{Label, Lang, Msg};
use datarig_tui::app::action::Action;
use datarig_tui::app::table_query::filter_text;
use datarig_tui::app::{Focus, Results, Startup, TabId};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const ALL: &str = r#"SELECT * FROM "shop"."users""#;

/// Connected `local-pg`, `shop` open with its tables `orders` and `users` and its view
/// `order_summary`, the explorer focused, nothing sent since.
fn explorer(lang: Lang) -> Harness {
    let mut h = Harness::connected(lang);
    h.app.icons = IconsSetting::Off;
    shop_objects(&mut h);
    h
}

/// `shop` opened in the explorer and its objects listed, the explorer focused.
fn shop_objects(h: &mut Harness) {
    h.key(KeyCode::BackTab);
    assert_eq!(h.app.focus, Focus::Tree);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    let objects = SchemaObjects {
        tables: vec!["orders".into(), "users".into()],
        views: vec!["order_summary".into()],
        ..Default::default()
    };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.sent();
}

/// The explorer's cursor on the row shown as `name` (trimmed), the explorer focused.
fn on(h: &mut Harness, name: &str) {
    h.app.focus = Focus::Tree;
    let rows = h.app.explorer_rows();
    let i = h.rows().iter().position(|r| r.trim() == name).unwrap_or_else(|| panic!("no {name} in {:?}", h.rows()));
    h.app.explorer.select(&rows, i);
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

/// The runs sent since the last look; a first ordered run that waits for the table's keys gets
/// them (the primary key `id`) and is sent then.
fn runs_with_keys(h: &mut Harness) -> Vec<Vec<String>> {
    let sent = h.sent();
    let mut out: Vec<Vec<String>> = sent
        .iter()
        .filter_map(|c| match c {
            DbCommand::Execute { statements, .. } => Some(statements.clone()),
            _ => None,
        })
        .collect();
    let request = sent.iter().find_map(|c| match c {
        DbCommand::LoadTableKeys { id, .. } => Some(*id),
        _ => None,
    });
    if let Some(id) = request {
        let keys = datarig_core::driver::keys::OrderKeys { primary_key: vec!["id".into()], ..Default::default() };
        h.meta_db("local-pg", DbEvent::TableKeys { id, result: Ok(keys) });
        out.extend(runs(h));
    }
    out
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

/// `Enter` on `users`: its table tab, which runs every row (answered).
fn open_users(h: &mut Harness) -> TabId {
    on(h, "users");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    assert_eq!(runs(h), vec![vec![ALL.to_string()]]);
    answer(h);
    h.app.tab().id
}

/// The tab bar's row at `w` columns, the explorer hidden (a bar narrower than the smallest
/// screen is drawn right of an explorer that takes the rest of 100 columns).
fn titles(h: &mut Harness, w: u16) -> String {
    let (hidden, width) = (h.app.explorer.hidden, h.app.explorer.width);
    let total = if w < 80 {
        h.app.explorer.hidden = false;
        h.app.explorer.width = Some(100 - w);
        100
    } else {
        h.app.explorer.hidden = true;
        w
    };
    let row = h.screen(total, 24).lines().next().unwrap().to_string();
    (h.app.explorer.hidden, h.app.explorer.width) = (hidden, width);
    match row.split_once('╮') {
        Some((_, bar)) => bar.to_string(),
        None => row,
    }
}

/// `T` on `name`: a new tab of it, its run answered.
fn new_tab(h: &mut Harness, name: &str) {
    on(h, name);
    h.keys("T");
    assert_eq!(runs(h).len(), 1);
    answer(h);
}

fn ids(h: &Harness) -> Vec<TabId> {
    h.app.tabs.iter().map(|t| t.id).collect()
}

/// What the status line said last (and forget it).
fn said(h: &mut Harness) -> Option<Msg> {
    h.app.transient.take().map(|(n, _)| n.msg)
}

/// `T` on a table with a tab of it open: a second tab of it, active, which runs every row once;
/// the first tab is not run again. The focus stays in the explorer.
#[test]
fn t_opens_a_table_in_a_new_tab_also_when_one_is_open() {
    let mut h = explorer(Lang::En);
    let first = open_users(&mut h);
    let n = h.app.tabs.len();
    on(&mut h, "users");
    h.keys("T");
    assert_eq!(h.app.tabs.len(), n + 1);
    let second = h.app.tab().id;
    assert_ne!(second, first, "a new tab");
    assert!(h.app.tab().is_table());
    assert_eq!(h.app.tab().doc.table.as_ref().map(|t| t.label()), Some("shop.users".to_string()));
    assert_eq!(h.app.tabs.position(second), h.app.tabs.position(first).map(|i| i + 1), "right after it");
    assert_eq!(runs(&mut h), vec![vec![ALL.to_string()]], "one run, every row");
    assert_eq!(h.app.focus, Focus::Tree);
    // Again: a third.
    on(&mut h, "users");
    h.keys("T");
    assert_eq!(h.app.tabs.len(), n + 2);
    assert_eq!(runs(&mut h).len(), 1);
    // A view too; a schema opens nothing.
    on(&mut h, "order_summary");
    h.keys("T");
    assert_eq!(h.app.tabs.len(), n + 3);
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."order_summary""#.to_string()]]);
    on(&mut h, "shop");
    h.keys("T");
    assert_eq!(h.app.tabs.len(), n + 3);
    assert!(runs(&mut h).is_empty());
}

/// `T` starts clean: every row, whatever the open tab of the table filters.
#[test]
fn t_reads_every_row_whatever_the_open_tab_filters() {
    let mut h = explorer(Lang::En);
    open_users(&mut h);
    h.command("where id > 1");
    assert_eq!(runs_with_keys(&mut h), vec![vec![format!("{ALL} WHERE (id > 1)")]]);
    on(&mut h, "users");
    h.keys("T");
    assert_eq!(runs(&mut h), vec![vec![ALL.to_string()]]);
    let q = h.app.tab().doc.table_query.as_ref().expect("a table query").applied().clone();
    assert_eq!(filter_text(&q), None);
}

/// The explorer's menu has "Open in new tab" right under "Open" on a table, and it does what
/// `T` does; a row that is no table or view does not list it.
#[test]
fn the_explorer_menu_opens_a_table_in_a_new_tab() {
    let mut h = explorer(Lang::En);
    open_users(&mut h);
    let n = h.app.tabs.len();
    h.right_click_row("users");
    let labels = h.menu_labels();
    let open = labels.iter().position(|l| l == "Open").expect("Open");
    assert_eq!(labels.get(open + 1).map(String::as_str), Some("Open in new tab"), "{labels:?}");
    h.menu_pick("Open in new tab");
    assert_eq!(h.app.tabs.len(), n + 1);
    assert_eq!(runs(&mut h), vec![vec![ALL.to_string()]]);
    h.key(KeyCode::Esc);
    h.right_click_row("shop");
    assert!(!h.menu_labels().iter().any(|l| l == "Open in new tab"), "{:?}", h.menu_labels());
}

/// A middle click on a table or view row in the explorer opens it in a new tab (as `T`); on
/// any other row it does nothing, not even select it.
#[test]
fn a_middle_click_on_a_table_opens_it_in_a_new_tab() {
    let mut h = explorer(Lang::En);
    open_users(&mut h);
    h.app.focus = Focus::Results;
    let n = h.app.tabs.len();
    let at = |h: &mut Harness, name: &str| {
        h.draw(120, 40);
        let i = h.rows().iter().position(|r| r.trim() == name).unwrap() as u16;
        let area = h.app.explorer.area;
        (area.x + 8, area.y + i)
    };
    let (x, y) = at(&mut h, "users");
    h.mouse(MouseEventKind::Down(MouseButton::Middle), x, y);
    assert_eq!(h.app.tabs.len(), n + 1);
    assert_eq!(runs(&mut h), vec![vec![ALL.to_string()]]);
    assert!(h.explorer_line().contains("users"), "{}", h.explorer_line());
    assert_eq!(h.app.focus, Focus::Tree);
    // On the schema: nothing opens, the cursor stays.
    let (x, y) = at(&mut h, "shop");
    h.mouse(MouseEventKind::Down(MouseButton::Middle), x, y);
    assert_eq!(h.app.tabs.len(), n + 1);
    assert!(h.sent().is_empty());
    assert!(h.explorer_line().contains("users"), "{}", h.explorer_line());
}

/// The source tab of the duplicate tests: `shop.users` filtered, ordered and limited, answered,
/// with a pending edit in its grid and its results pane laid out its own way.
fn filtered_source(lang: Lang) -> Harness {
    let mut h = explorer(lang);
    open_users(&mut h);
    h.command("where id > 1");
    runs_with_keys(&mut h);
    answer(&mut h);
    h.command("orderby email desc");
    runs_with_keys(&mut h);
    answer(&mut h);
    // The limit, in the filter dialog.
    h.key(KeyCode::Tab);
    h.keys("f");
    for _ in 0..6 {
        if h.app.key_context() == Ctx::FilterDialogText {
            break;
        }
        h.key(KeyCode::Tab);
    }
    assert_eq!(h.app.key_context(), Ctx::FilterDialogText);
    h.ctrl('u');
    h.type_text("50");
    h.key(KeyCode::Enter);
    runs_with_keys(&mut h);
    answer(&mut h);
    // A pending edit: the first row's email.
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.focus = Focus::Results;
    h.keys("le");
    let name = h.app.profiles[0].name.clone();
    let structure = Box::new(users_structure());
    h.meta_db(&name, DbEvent::Structure { schema: "shop".into(), table: "users".into(), result: Ok(structure) });
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    h.type_text("y");
    h.key(KeyCode::Enter);
    assert!(!pending_empty(&h), "the source has a pending edit");
    let pane = &mut h.app.tab_mut().pane;
    pane.share = 63;
    pane.zoom = Some(Focus::Results);
    h.app.transient = None;
    h.sent();
    h
}

/// Whether the active tab holds no pending edit.
fn pending_empty(h: &Harness) -> bool {
    match &h.app.tab().results {
        Results::Rows(rs) => rs.edit.batch.is_empty(),
        _ => true,
    }
}

/// The active tab's query as applied: its filter text, order and limit.
fn applied(h: &Harness) -> (Option<String>, Vec<OrderKey>, Option<u64>) {
    let q = h.app.tab().doc.table_query.as_ref().expect("a table query").applied();
    (filter_text(q).map(str::to_string), q.order.clone(), q.limit)
}

/// Duplicate the active tab with `how`, then check the copy against the source.
fn check_duplicate(how: impl FnOnce(&mut Harness)) {
    let mut h = filtered_source(Lang::En);
    let source = h.app.tab().id;
    let want = applied(&h);
    assert_eq!(want, (Some("id > 1".into()), vec![OrderKey::user("email", Dir::Desc)], Some(50)));
    let n = h.app.tabs.len();
    how(&mut h);
    assert_eq!(h.app.tabs.len(), n + 1);
    let copy = h.app.tab().id;
    assert_ne!(copy, source, "the copy is active");
    assert_eq!(h.app.tabs.position(copy), h.app.tabs.position(source).map(|i| i + 1), "right after it");
    assert_eq!(applied(&h), want, "the same query applied");
    // Its first run sends the copied query.
    let runs = runs_with_keys(&mut h);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let sql = runs[0].join(";");
    assert!(sql.starts_with(&format!(r#"{ALL} WHERE (id > 1) ORDER BY "email" DESC"#)), "{sql}");
    let pane = h.app.tab().pane;
    assert_eq!((pane.share, pane.zoom), (63, Some(Focus::Results)), "the pane's layout");
    answer(&mut h);
    assert!(pending_empty(&h), "no pending edit copied");
    // The source is as it was.
    h.app.dispatch(Action::GotoTab((h.app.tabs.position(source).unwrap() + 1) as u8));
    assert_eq!(h.app.tab().id, source);
    assert_eq!(applied(&h), want);
    assert!(!pending_empty(&h), "the source keeps its edit");
}

#[test]
fn space_t_d_duplicates_a_table_tab_with_its_query_and_not_its_edits() {
    check_duplicate(|h| {
        h.app.focus = Focus::Results;
        assert_eq!(h.app.key_context(), Ctx::Grid);
        h.keys(" td");
    });
}

#[test]
fn tabduplicate_duplicates_a_table_tab() {
    check_duplicate(|h| h.command("tabduplicate"));
}

#[test]
fn the_tab_menu_duplicates_a_table_tab() {
    check_duplicate(|h| {
        h.app.dispatch(Action::TabMenu);
        let labels = h.menu_labels();
        let close = labels.iter().position(|l| l == "Close tab").expect("Close tab");
        assert_eq!(labels.get(close + 1).map(String::as_str), Some("Duplicate tab"), "{labels:?}");
        h.menu_pick("Duplicate tab");
    });
}

/// Only a table tab is duplicated: on a console `Space t d` and `:tabduplicate` open nothing
/// and say why; the tab menu shows the entry dimmed with why.
#[test]
fn a_console_is_not_duplicated_and_why_is_said() {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = Harness::connected(lang);
        assert!(!h.app.tab().is_table());
        let n = h.app.tabs.len();
        h.app.focus = Focus::Tree;
        h.keys(" td");
        assert_eq!(h.app.tabs.len(), n);
        let why = Msg::Label(Label::TabDuplicateOnlyTableTabs);
        let text = h.app.i18n.msg(&why).to_string();
        if lang == Lang::Ko {
            assert_eq!(text, ko(Label::TabDuplicateOnlyTableTabs));
        }
        assert!(h.status(160, 40).contains(&text), "{}", h.status(160, 40));
        assert_eq!(said(&mut h), Some(why.clone()));
        h.command("tabduplicate");
        assert_eq!(h.app.tabs.len(), n);
        assert!(h.cmdline().is_none(), "the command line closed");
        assert_eq!(said(&mut h), Some(why.clone()));
        assert!(h.sent().iter().all(|c| !matches!(c, DbCommand::Execute { .. })));
        h.app.dispatch(Action::TabMenu);
        let dimmed: Vec<String> = h.app.menu_dimmed_rows().into_iter().map(|(l, k)| format!("{l} {k}")).collect();
        let label = h.app.i18n.label(Label::ActionTabDuplicate).to_string();
        let off = h.app.i18n.label(Label::MenuOffOnlyTableTabs).to_string();
        assert!(dimmed.contains(&format!("{label} {off}")), "{dimmed:?}");
    }
}

/// The later tabs of one table are titled ` (2)`, ` (3)` (by the order they opened), before
/// the filter mark; closing one renumbers the ones after it; a tab of the same table in another
/// database, and a DDL tab, have no number.
#[test]
fn the_later_tabs_of_one_table_are_numbered() {
    let mut h = explorer(Lang::En);
    open_users(&mut h);
    new_tab(&mut h, "users");
    new_tab(&mut h, "users");
    let bar = titles(&mut h, 160);
    assert!(bar.contains(" 2 users × ") || bar.contains(" 2 shop.users × "), "{bar}");
    assert!(bar.contains("users (2) ×"), "{bar}");
    assert!(bar.contains("shop.users (3) ×"), "{bar}");
    // Filtered: the number first, then the filter mark.
    h.command("where id > 1");
    assert_eq!(runs_with_keys(&mut h).len(), 1);
    answer(&mut h);
    assert!(titles(&mut h, 160).contains("shop.users (3) = ×"), "{}", titles(&mut h, 160));
    // The second closes: the third is the second now.
    h.app.dispatch(Action::GotoTab(3));
    h.app.dispatch(Action::CloseTab);
    let bar = titles(&mut h, 160);
    assert!(bar.contains("shop.users (2) = ×"), "{bar}");
    assert!(!bar.contains("(3)"), "{bar}");
    // The same table in another database is no copy; a DDL tab is not counted.
    let other = h.app.tabs.iter().nth(1).map(|t| t.id).unwrap();
    let t = h.app.tabs.get_mut(other).unwrap();
    t.context.database = Some("sales".into());
    let bar = titles(&mut h, 160);
    assert!(!bar.contains("(2)"), "{bar}");
}

/// At a narrow width the other titles are shortened and cut, never the number.
#[test]
fn the_number_is_never_cut() {
    let mut h = explorer(Lang::En);
    open_users(&mut h);
    for _ in 0..3 {
        new_tab(&mut h, "users");
    }
    new_tab(&mut h, "orders");
    let bar = titles(&mut h, 60);
    assert!(bar.contains(" users (3) ×  "), "{bar}");
    assert!(bar.contains(" users (4) ×  "), "{bar}");
}

/// The tab bar with three tabs of one table (the last filtered) and another table, at 80 and
/// 160 columns.
#[test]
fn tab_titles_copies() {
    let mut out = String::new();
    for w in [80, 160] {
        let mut h = explorer(Lang::En);
        open_users(&mut h);
        new_tab(&mut h, "users");
        new_tab(&mut h, "orders");
        new_tab(&mut h, "users");
        h.command("where id > 1");
        assert_eq!(runs_with_keys(&mut h).len(), 1);
        answer(&mut h);
        out.push_str(&format!("{w:>3} |{}|\n", titles(&mut h, w)));
    }
    insta::assert_snapshot!(out);
}

/// `Enter` on a table with several tabs of it open goes to the one used most recently, not the
/// first in the bar.
#[test]
fn enter_goes_to_the_tab_of_the_table_used_last() {
    let mut h = explorer(Lang::En);
    let first = open_users(&mut h);
    new_tab(&mut h, "users");
    let second = h.app.tab().id;
    let console = ids(&h)[0];
    let go = |h: &mut Harness, id: TabId| {
        let i = h.app.tabs.position(id).unwrap();
        h.app.dispatch(Action::GotoTab((i + 1) as u8));
        assert_eq!(h.app.tab().id, id);
    };
    // The second used last (the first is first in the bar).
    go(&mut h, console);
    on(&mut h, "users");
    h.key(KeyCode::Enter);
    assert_eq!(h.app.tab().id, second);
    // The first, then the second, then the first.
    go(&mut h, first);
    go(&mut h, second);
    go(&mut h, first);
    go(&mut h, console);
    on(&mut h, "users");
    h.key(KeyCode::Enter);
    assert_eq!(h.app.tab().id, first);
    assert!(runs(&mut h).is_empty(), "nothing runs again");
}

/// A state directory of the test's own, removed when it ends.
struct State(PathBuf);

impl State {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-second-tab-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        State(dir)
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

/// Two tabs of one table, one filtered, are saved and both come back after a restart, each
/// with its own filter.
#[test]
fn two_tabs_of_one_table_come_back_after_a_restart() {
    let state = State::new("restore");
    let cfg = test_db_config();
    let mut h = launch(&cfg, &state);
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
    answer(&mut h);
    assert_eq!(runs(&mut h).len(), 1);
    answer(&mut h);
    h.app.focus = Focus::Tree;
    h.keys("T");
    assert_eq!(runs(&mut h).len(), 1);
    answer(&mut h);
    h.command("where id > 1");
    assert_eq!(runs_with_keys(&mut h).len(), 1);
    answer(&mut h);
    h.app.dispatch(Action::Quit);
    assert!(h.app.quit);
    drop(h);

    let h = relaunch(&state.0, || launch(&cfg, &state));
    let tables: Vec<Option<String>> = h
        .app
        .tabs
        .iter()
        .filter(|t| t.is_table())
        .map(|t| {
            assert_eq!(t.doc.table.as_ref().map(|t| t.label()), Some("shop.users".to_string()));
            t.doc.table_query.as_ref().and_then(|q| filter_text(q.applied()).map(str::to_string))
        })
        .collect();
    assert_eq!(tables, [None, Some("id > 1".to_string())]);
}
