//! The peek keeps its keys to the peek it draws: one that has no room any more closes (and the
//! keys, copies and clicks go to the outer grid again); the leader keys, the menu and the command
//! line either act on the peek (a copy of its cell) or say they do not act while it is open; a
//! key picked in the chooser goes through the checks `K` does, on the row `K` was pressed on; the
//! pointer, the inspector and the status bar's preview follow what is drawn.

use crate::common;
use crate::flows_follow_key::{keys, orders, runs, s};
use crate::flows_peek::{ada, find, items, many_orders, peeks};

use common::*;
use datarig_core::driver::DbEvent;
use datarig_core::driver::keys::{KeyCatalog, KeySets};
use datarig_i18n::Lang;
use datarig_tui::app::hover::PointerOn;
use datarig_tui::app::{DetailTab, Focus};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::time::Duration;

/// Order 5's peek at user 7, its cursor on the user's email (`ada@example.test`), drawn at
/// 120x40; the outer cursor on `user_id` (7).
fn peek_on_email() -> Harness {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    h.keys("l");
    assert!(h.screen(120, 40).contains("Ada Byrne"));
    h
}

/// What the status line was last told for a moment.
fn said(h: &Harness) -> String {
    h.app.transient.as_ref().map(|t| t.0.render(&h.app.i18n).to_string()).unwrap_or_default()
}

fn click(h: &mut Harness, x: u16, y: u16) {
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
}

/// A peek that no longer gets its lines (the results pane made shorter) closes and says why; `y` then
/// copies the outer cell shown, never the hidden peek's.
#[test]
fn a_peek_without_room_closes_and_the_keys_go_back_to_the_grid() {
    let mut h = peek_on_email();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    // The results pane made shorter (its keys pass through the peek) until the peek's lines do
    // not fit.
    for _ in 0..30 {
        if h.app.tab().peek.is_none() || h.app.tab().grid.gap.is_some_and(|g| g.height == 0) {
            break;
        }
        h.keys(" r-");
        h.draw(120, 40);
    }
    assert!(h.app.tab().peek.is_none(), "closed:\n{}", h.screen(120, 40));
    assert_eq!(h.app.key_context(), Ctx::Grid);
    let status = h.status(160, 40);
    assert!(status.contains("Too little room to peek here; g d opens it in a tab"), "{status}");
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("7"), "the outer cell");
}

/// The leader's copies of the selection copy the peek's cell (TSV) or say the peek copies only
/// that way; copies of the outer rows say they do not act while it is open.
#[test]
fn leader_copies_take_the_peeks_cell_or_say_why_not() {
    let mut h = peek_on_email();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys(" ryt");
    assert_eq!(clip.last().as_deref(), Some("ada@example.test"));
    let before = clip.texts.lock().unwrap().len();
    h.app.transient = None;
    h.keys(" ryj");
    assert_eq!(said(&h), "The peek copies as TSV only: y its cell, Y its row; Esc closes it for other copies");
    h.app.transient = None;
    h.keys(" rat");
    assert_eq!(said(&h), "Not in the peek; Esc closes it first");
    h.app.transient = None;
    h.keys(" ryd");
    assert!(said(&h).starts_with("The peek copies as TSV only"), "{}", said(&h));
    assert_eq!(clip.texts.lock().unwrap().len(), before, "nothing else copied");
    // The command line's copy of the selection: the peek's cell; of every row: refused.
    h.command("copy tsv selection");
    assert_eq!(clip.last().as_deref(), Some("ada@example.test"));
    h.command("copy csv");
    assert!(h.cmdline().is_some_and(|c| c.error.is_some()), "said on the command line");
    h.key(KeyCode::Esc);
    assert!(h.screen(120, 40).contains("Ada Byrne"), "the peek stays open");
}

/// A table tab of `orders` (order 5 of user 7), the grid focused on `user_id`, the peek of user
/// 7 open below it.
fn table_tab_peek() -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(keys())));
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((vec!["orders".into()], Vec::new()).into()) });
    h.goto("orders");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let columns = vec![meta("id", "int8", true, false), meta("user_id", "int8", true, false)];
    let page = DbEvent::Page {
        id,
        columns: Some(columns),
        rows: vec![vec![s("5"), s("7")]],
        more: false,
        elapsed: Duration::ZERO,
    };
    h.tab_db(index, page);
    h.key(KeyCode::Tab);
    h.keys("l");
    h.draw(120, 40);
    h.sent();
    h.keys("K");
    assert_eq!(peeks(&mut h).len(), 1);
    ada(&mut h);
    assert!(h.screen(120, 40).contains("Ada Byrne"));
    h
}

/// Leader keys, the menu's actions and commands on the outer table (its filter, its columns, an
/// export) are refused while the peek has the keys: nothing runs, the outer view stays.
#[test]
fn actions_on_the_outer_table_are_refused_while_the_peek_has_the_keys() {
    let mut h = table_tab_peek();
    let hidden = h.app.tab().grid.hidden.clone();
    for k in [" r=", " r!", " rC", " rX", " re", " rs"] {
        h.app.transient = None;
        h.keys(k);
        let status = h.status(200, 40);
        assert!(status.contains("Not in the peek; Esc closes it first"), "{k:?}: {status}");
        assert!(runs(&mut h).is_empty(), "{k:?}: nothing runs");
        assert!(h.app.overlays.top().is_none(), "{k:?}: nothing opens");
    }
    assert_eq!(h.app.tab().grid.hidden, hidden, "no column hidden");
    h.command("where id = 1");
    assert!(h.cmdline().is_some_and(|c| c.error.is_some()), "said on the command line");
    h.key(KeyCode::Esc);
    assert!(runs(&mut h).is_empty());
    assert!(h.screen(120, 40).contains("Ada Byrne"), "the peek stays open");
}

/// The chooser's pick runs the checks `K` does: refused while the tab runs (no peek left
/// reading), and when the cursor's row is no longer the one `K` was pressed on.
#[test]
fn a_key_picked_in_the_chooser_is_checked_again() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    assert!(h.app.overlays.chooser().is_some());
    h.app.run(vec!["SELECT pg_sleep(5)".into()]);
    h.sent();
    h.key(KeyCode::Enter);
    assert!(h.app.tab().peek.is_none(), "no peek left reading");
    assert!(h.status(160, 40).contains("A query is already running"), "{}", h.status(160, 40));
    assert!(peeks(&mut h).is_empty());
    // Another row by the time the key is picked.
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.app.tabs.active_mut().grid.row = 1;
    h.key(KeyCode::Enter);
    assert!(h.app.tab().peek.is_none());
    assert!(peeks(&mut h).is_empty());
    let status = h.status(200, 40);
    assert!(status.contains("The rows changed while a key was picked; K peeks again"), "{status}");
}

/// The peek's rows in the order of the referenced table's primary key (else its shortest unique
/// key of NOT NULL columns), as `g d`'s tab orders them by its key.
#[test]
fn the_peek_reads_its_rows_in_key_order() {
    let mut k: KeyCatalog = keys();
    k.set_key_sets(USERS, KeySets { primary: Some(vec![1]), unique: vec![vec![2]] });
    k.set_key_sets(ORDER_ITEMS, KeySets { primary: None, unique: vec![vec![1, 2], vec![3]] });
    for c in [1, 2] {
        k.set_not_null(ORDER_ITEMS, c, true);
    }
    let columns = vec![
        crate::flows_follow_key::int_from("id", ORDERS, 1),
        crate::flows_follow_key::int_from("user_id", ORDERS, 2),
    ];
    let rows = vec![vec![s("5"), s("7")]];
    let mut h = crate::flows_follow_key::result_with(Some(k), "SELECT id, user_id FROM shop.orders", columns, rows, 1);
    h.draw(120, 40);
    h.keys("K");
    assert_eq!(
        peeks(&mut h),
        vec![(r#"SELECT * FROM "shop"."users" WHERE (id = 7) ORDER BY "id" ASC"#.to_string(), 100)]
    );
    ada(&mut h);
    h.key(KeyCode::Esc);
    h.keys("hK");
    h.key(KeyCode::Enter);
    let sql = peeks(&mut h).into_iter().map(|p| p.0).collect::<Vec<_>>();
    assert_eq!(
        sql,
        [r#"SELECT * FROM "shop"."order_items" WHERE (order_id = 5) ORDER BY "order_id" ASC, "line_no" ASC"#]
    );
}

/// The pointer: a row below the peek lights up to the grid's last line; a click on the peek's
/// bottom line (its keys) moves nothing.
#[test]
fn the_pointer_below_the_peek_and_on_its_bottom_line() {
    let mut h = many_orders(40, 3, 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    let screen = h.screen(120, 40);
    let g = &h.app.tab().grid;
    let last = g.data_y + (g.page_rows + g.gap.expect("a gap").height as usize) as u16 - 1;
    let x = g.hit_cols[1].0 + 2;
    let below = g.data_y + (g.gap.expect("a gap").after - g.top) as u16 + 1 + g.gap.expect("a gap").height;
    assert!(below <= last, "rows below the peek:\n{screen}");
    h.mouse(MouseEventKind::Moved, x, last);
    assert!(matches!(h.app.pointer_on, Some(PointerOn::Cell(..))), "the last line's row lights:\n{screen}");
    // Twelve lines in the peek: a click on its bottom line keeps its cursor where it is.
    h.key(KeyCode::Esc);
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.key(KeyCode::Enter);
    peeks(&mut h);
    items(&mut h, 12, false);
    let screen = h.screen(120, 40);
    let (y, x) = find(&screen, "Esc close").expect("the bottom line");
    click(&mut h, x + 2, y);
    let screen = h.screen(120, 40);
    assert!(screen.contains("1/12 rows"), "{screen}");
}

/// The inspector shows the peek's row: a click on one of its columns picks no column of the
/// outer row; with the preview on the status bar, it previews the peek's cell.
#[test]
fn the_inspector_and_the_preview_follow_the_peek() {
    let mut h = orders(Some("7"), 1);
    assert_eq!(h.app.detail.tab, DetailTab::Row);
    h.draw(160, 45);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    h.draw(160, 45);
    h.advance(datarig_tui::app::overlay::ARM_DELAY);
    let l = h.app.layout.detail_list;
    assert!(l.height > 2, "the inspector's Row tab");
    click(&mut h, l.x + 1, l.y + 2);
    assert_eq!(h.app.tab().grid.col, 1, "the outer cursor stays on user_id");
    // The status bar's preview.
    let mut h = peek_on_email();
    h.command("set detail_view=statusbar");
    h.app.transient = None;
    h.app.focus = Focus::Results;
    let status = h.status(160, 40);
    assert!(status.contains("email: ada@example.test"), "{status}");
}
