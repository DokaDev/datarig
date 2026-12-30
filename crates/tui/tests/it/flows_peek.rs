//! `K` in the grid: a peek at the rows a foreign key links, drawn full width right below the
//! cursor's row, read on the tab's own session (`DbCommand::Peek`), never a new tab. The cell's
//! column in a key: the row it references; otherwise the rows that reference this row (a chooser
//! when several keys qualify). Inside it the keys move in it, read it again, or open it in a tab
//! (`g d` / `g r`); nothing in it changes a row. It closes with `Esc`, and with anything that
//! takes the outer rows or the focus away.

use crate::common;
use crate::flows_follow_key::{
    PRODUCTS, chooser_items, int_from, keys, orders, result_with, runs, s, table_label, text_from,
};

use common::*;
use datarig_core::driver::{ColumnMeta, DbCommand, DbError, DbEvent, PeekedRows};
use datarig_i18n::Lang;
use datarig_tui::app::Focus;
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use std::time::Duration;

/// The peeks sent since the last look: (sql, max_rows).
pub(crate) fn peeks(h: &mut Harness) -> Vec<(String, usize)> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::Peek { sql, max_rows, .. } => Some((sql, max_rows)),
            _ => None,
        })
        .collect()
}

/// The answer to the active tab's peek in flight.
pub(crate) fn peeked(h: &mut Harness, result: Result<PeekedRows, DbError>) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Peeked { id, result });
}

pub(crate) fn user_columns() -> Vec<ColumnMeta> {
    vec![int_from("id", USERS, 1), text_from("email", USERS, 2), text_from("name", USERS, 3)]
}

/// User 7 as the peek reads it.
pub(crate) fn ada(h: &mut Harness) {
    let rows = vec![vec![s("7"), s("ada@example.test"), s("Ada Byrne")]];
    peeked(h, Ok(PeekedRows { columns: user_columns(), rows, more: false, classes: None }));
}

fn item_columns() -> Vec<ColumnMeta> {
    vec![
        int_from("order_id", ORDER_ITEMS, 1),
        int_from("line_no", ORDER_ITEMS, 2),
        int_from("product_id", ORDER_ITEMS, 3),
    ]
}

/// `n` lines of order 5, as the peek reads them.
pub(crate) fn items(h: &mut Harness, n: usize, more: bool) {
    let rows = (1..=n).map(|i| vec![s("5"), Some(i.to_string()), Some((300 + i).to_string())]).collect();
    peeked(h, Ok(PeekedRows { columns: item_columns(), rows, more, classes: None }));
}

/// `n` orders (ids from 1, each of user 7, 8, 9 in turn), the grid on row `row`, column `col`.
pub(crate) fn many_orders(n: usize, row: usize, col: usize) -> Harness {
    let columns = vec![int_from("id", ORDERS, 1), int_from("user_id", ORDERS, 2), text_from("status", ORDERS, 3)];
    let rows = (1..=n).map(|i| vec![Some(i.to_string()), Some((7 + i % 3).to_string()), s("paid")]).collect();
    let mut h = result_with(Some(keys()), "SELECT id, user_id, status FROM shop.orders", columns, rows, col);
    for _ in 0..row {
        h.keys("j");
    }
    h
}

/// The screen's line holding `text` (its row), and where `text` starts on it.
pub(crate) fn find(screen: &str, text: &str) -> Option<(u16, u16)> {
    screen.lines().enumerate().find_map(|(y, l)| {
        let at = l.find(text)?;
        Some((y as u16, datarig_tui::text::width(&l[..at]) as u16))
    })
}

/// `K` on a foreign key cell: the peek opens at once below the row (reading), sends the read of
/// the referenced row on the tab's session (no new tab), and shows the row when it comes, with
/// the focus in it.
#[test]
fn k_on_a_key_cell_peeks_at_the_referenced_row() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    let tabs = h.app.tabs.len();
    h.keys("K");
    assert_eq!(h.app.tabs.len(), tabs, "no new tab");
    assert_eq!(peeks(&mut h), vec![(r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string(), 100)]);
    let screen = h.screen(120, 40);
    assert!(screen.contains("shop.users · id = 7"), "{screen}");
    assert!(screen.contains("Reading…"), "{screen}");
    ada(&mut h);
    let screen = h.screen(120, 40);
    assert!(screen.contains("Ada Byrne"), "{screen}");
    assert!(screen.contains("1 row"), "{screen}");
    assert!(screen.contains("Esc close · g d open in a tab · r read again"), "{screen}");
    assert_eq!(h.app.focus, Focus::Results);
    assert_ne!(h.app.key_context(), Ctx::Grid, "the peek has the keys");
    // The outer row is below it, moved down: order 6 after the peek's last line.
    let (peek_y, _) = find(&screen, "Ada Byrne").expect("the peek's row");
    let (next_y, _) = find(&screen, "│     6 │").expect("order 6");
    assert!(next_y > peek_y, "{screen}");
}

/// The peek as drawn: reading, the referenced row (mock-up C), at both sizes.
#[test]
fn the_peek_as_drawn() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    assert_screen!("peek_reading_en_80x24", Lang::En, h.draw(80, 24));
    ada(&mut h);
    assert_screen!("peek_referenced_en_120x40", Lang::En, h.draw(120, 40));
    assert_screen!("peek_referenced_en_80x24", Lang::En, h.draw(80, 24));
}

/// `K` on a column of no key: the rows that reference this row; several keys ask which first,
/// the one picked peeks (no tab). Twelve lines: a few shown, `j` scrolls inside, the title says
/// where the cursor is (mock-up D).
#[test]
fn k_elsewhere_peeks_at_the_referencing_rows_after_the_chooser() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    let tabs = h.app.tabs.len();
    h.keys("K");
    assert_eq!(
        chooser_items(&h),
        ["shop.order_items · order_items_order_fk (order_id)", "shop.shipments · shipments_order_fk (order_id)"]
    );
    assert!(peeks(&mut h).is_empty(), "nothing read before a key is picked");
    h.key(KeyCode::Enter);
    assert_eq!(h.app.tabs.len(), tabs, "no new tab");
    assert_eq!(peeks(&mut h), vec![(r#"SELECT * FROM "shop"."order_items" WHERE (order_id = 5)"#.to_string(), 100)]);
    items(&mut h, 12, false);
    let screen = h.screen(120, 40);
    assert!(screen.contains("shop.order_items · order_id = 5"), "{screen}");
    assert!(screen.contains("1/12 rows"), "{screen}");
    assert!(screen.contains("g r open in a tab"), "{screen}");
    let outer = h.app.tab().grid.row;
    h.keys("jjj");
    assert_eq!(h.app.tab().grid.row, outer, "the outer cursor stays");
    assert!(h.screen(120, 40).contains("4/12 rows"));
    h.keys("G");
    assert!(h.screen(120, 40).contains("12/12 rows"));
    h.keys("gg");
    assert_screen!("peek_referencing_en_120x40", Lang::En, h.draw(120, 40));
}

/// `K` on a table referenced by one key: no chooser. More rows than the peek reads: said.
#[test]
fn k_referencing_with_one_key_and_more_rows_than_read() {
    let columns = vec![int_from("id", PRODUCTS, 1), text_from("name", PRODUCTS, 2)];
    let mut h = result_with(Some(keys()), "SELECT * FROM shop.products", columns, vec![vec![s("3"), s("lamp")]], 1);
    h.draw(120, 40);
    h.keys("K");
    assert!(h.app.overlays.chooser().is_none());
    assert_eq!(peeks(&mut h), vec![(r#"SELECT * FROM "shop"."order_items" WHERE (product_id = 3)"#.to_string(), 100)]);
    items(&mut h, 100, true);
    assert!(h.screen(120, 40).contains("first 100 rows"), "{}", h.screen(120, 40));
}

/// The reasons `K` opens nothing are `g d`'s and `g r`'s, said the same way; nothing is sent.
#[test]
fn the_reasons_k_peeks_at_nothing() {
    let mut h = orders(None, 1);
    h.draw(120, 40);
    h.keys("K");
    assert!(h.status(160, 40).contains("The row references nothing: user_id is NULL"), "{}", h.status(160, 40));
    assert!(peeks(&mut h).is_empty());
    assert_eq!(h.app.key_context(), Ctx::Grid);
    // A key column with a change not saved: refused when picked, as `g r` refuses it.
    let columns = vec![int_from("id", USERS, 1), text_from("email", USERS, 2), text_from("nickname", USERS, 4)];
    let rows = vec![vec![s("1"), s("a@x"), s("ann")]];
    let mut h = result_with(Some(keys()), "SELECT id, email, nickname FROM shop.users", columns, rows, 1);
    h.draw(120, 40);
    h.keys("e");
    let name = h.app.profiles[0].name.clone();
    let result = Ok(Box::new(users_structure()));
    h.meta_db(&name, DbEvent::Structure { schema: "shop".into(), table: "users".into(), result });
    h.type_text("y");
    h.key(KeyCode::Enter);
    h.sent();
    h.keys("K");
    assert_eq!(
        chooser_items(&h),
        ["shop.invites · invites_email_fk (email) · unsaved change", "shop.orders · orders_user_fk (user_id)"]
    );
    h.key(KeyCode::Enter);
    let status = h.status(160, 40);
    assert!(status.contains("A column of the key has a change not saved in this row"), "{status}");
    assert!(peeks(&mut h).is_empty());
    // A new row.
    h.keys("o");
    h.app.transient = None;
    h.keys("K");
    assert!(h.status(160, 40).contains("A new row is not saved yet"), "{}", h.status(160, 40));
    assert!(peeks(&mut h).is_empty());
}

/// Too little room below the rows: no peek, said with the key that opens it in a tab.
#[test]
fn too_little_room_to_peek() {
    let mut h = orders(Some("7"), 1);
    // The results pane made smaller until its grid has fewer data lines than a peek needs.
    h.draw(120, 40);
    for _ in 0..30 {
        if h.app.tab().grid.page_rows < 7 {
            break;
        }
        h.keys("-");
        h.draw(120, 40);
    }
    assert!((1..7).contains(&h.app.tab().grid.page_rows), "{}", h.screen(120, 40));
    let y = 40;
    h.keys("K");
    let status = h.status(160, y);
    assert!(status.contains("Too little room to peek here; g d opens it in a tab"), "{status}");
    assert!(peeks(&mut h).is_empty());
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

/// While the tab runs, `K` is refused as any read is.
#[test]
fn k_is_refused_while_the_tab_runs() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.app.run(vec!["SELECT pg_sleep(5)".into()]);
    h.sent();
    h.keys("K");
    assert!(h.status(160, 40).contains("A query is already running"), "{}", h.status(160, 40));
    assert!(peeks(&mut h).is_empty());
}

/// The session refuses the read (MySQL/MariaDB: a result still being read; SQL Server: a
/// transaction open): the peek closes and the status line says why, in words.
#[test]
fn refusals_of_the_session_close_the_peek_with_words() {
    for (error, want) in [
        (DbError::ResultHeld, "Can't peek while this tab's result is still being read"),
        (DbError::TxWouldRollBack, "Can't peek while a transaction is open"),
    ] {
        let mut h = orders(Some("7"), 1);
        h.draw(120, 40);
        h.keys("K");
        assert_eq!(peeks(&mut h).len(), 1);
        peeked(&mut h, Err(error));
        let status = h.status(200, 40);
        assert!(status.contains(want), "{want:?} in {status}");
        assert_eq!(h.app.key_context(), Ctx::Grid, "{want}");
        assert!(!h.screen(120, 40).contains("shop.users · id = 7"));
    }
}

/// A read that fails shows why in the peek; `r` reads it again (as `Ctrl+E` does).
#[test]
fn an_error_shows_in_the_peek_and_r_reads_again() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    peeked(&mut h, Err(DbError::LockTimeout("canceling statement due to lock timeout".into())));
    let screen = h.screen(120, 40);
    assert!(screen.contains("Locked: another session is changing the table"), "{screen}");
    assert_screen!("peek_error_en_80x24", Lang::En, h.draw(80, 24));
    h.keys("r");
    assert_eq!(peeks(&mut h), vec![(r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string(), 100)]);
    assert!(h.screen(120, 40).contains("Reading…"));
    ada(&mut h);
    h.ctrl('e');
    assert_eq!(peeks(&mut h).len(), 1, "Ctrl+E reads the peek again");
    assert!(runs(&mut h).is_empty(), "and runs nothing");
}

/// One level only, and read only: `K`, and the keys that change rows, inside the peek say so;
/// the outer row is never touched.
#[test]
fn one_level_and_read_only_inside() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    h.keys("K");
    assert!(h.status(160, 40).contains("One level only here; g d opens it in a tab"), "{}", h.status(160, 40));
    assert!(peeks(&mut h).is_empty());
    for k in ["D", "e", "o", "p"] {
        h.app.transient = None;
        h.keys(k);
        let status = h.status(160, 40);
        assert!(status.contains("Read only here; g d opens it in a tab to change it"), "{k}: {status}");
    }
    assert_eq!(h.app.edits_pending(), 0, "no change to the outer rows");
    assert!(h.screen(120, 40).contains("Ada Byrne"), "the peek stays open");
}

/// `g d` (or `g r`) inside opens the peek's rows as a table tab, filtered, and closes the peek.
#[test]
fn g_d_inside_opens_a_tab_and_closes_the_peek() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    let first = h.app.tab().id;
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    let tabs = h.app.tabs.len();
    h.keys("gd");
    assert_eq!(h.app.tabs.len(), tabs + 1);
    assert_eq!(table_label(&h), "shop.users");
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string()]]);
    h.keys("gT");
    assert_eq!(h.app.tab().id, first);
    h.app.focus = Focus::Results;
    assert!(!h.screen(120, 40).contains("Ada Byrne"), "the peek closed");
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

/// `Esc` (and `q`) close the peek: the keys go back to the outer cell, the outer rows scrolled
/// back to where they were. Near the bottom the outer rows scroll up so the peek fits (mock-up E).
#[test]
fn esc_closes_and_the_outer_rows_come_back() {
    let mut h = many_orders(40, 0, 1);
    h.draw(80, 24);
    let lines = h.app.tab().grid.page_rows;
    // The last row on screen.
    for _ in 0..lines - 1 {
        h.keys("j");
    }
    h.draw(80, 24);
    let (top, row) = (h.app.tab().grid.top, h.app.tab().grid.row);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    assert_screen!("peek_near_bottom_en_80x24", Lang::En, h.draw(80, 24));
    let screen = h.screen(80, 24);
    assert!(screen.contains("Ada Byrne"), "the whole peek fits:\n{screen}");
    assert!(h.app.tab().grid.top > top, "the outer rows scrolled up");
    h.key(KeyCode::Esc);
    h.draw(80, 24);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert_eq!((h.app.tab().grid.top, h.app.tab().grid.row), (top, row));
    assert!(!h.screen(80, 24).contains("Ada Byrne"));
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    h.keys("q");
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

/// The outer rows replaced (a run), the focus leaving the grid, another tab: the peek closes and
/// is not opened again by itself.
#[test]
fn the_peek_closes_with_the_outer_rows_and_the_focus() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    h.app.run(vec!["SELECT id, user_id, status FROM shop.orders".into()]);
    let id = h.app.tab().exec.query_id;
    let columns = vec![int_from("id", ORDERS, 1), int_from("user_id", ORDERS, 2), text_from("status", ORDERS, 3)];
    let rows = vec![vec![s("5"), s("7"), s("paid")]];
    h.db(DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
    assert!(!h.screen(120, 40).contains("Ada Byrne"), "{}", h.screen(120, 40));
    assert_eq!(h.app.key_context(), Ctx::Grid);
    // The focus leaves the grid.
    h.sent();
    h.keys("lK");
    peeks(&mut h);
    ada(&mut h);
    h.key(KeyCode::Tab);
    h.app.focus = Focus::Results;
    assert!(!h.screen(120, 40).contains("Ada Byrne"));
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

/// An answer for a peek closed (or not of the tab's read) is not shown.
#[test]
fn a_stale_answer_is_ignored() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    h.key(KeyCode::Esc);
    ada(&mut h);
    assert!(!h.screen(120, 40).contains("Ada Byrne"), "closed before its rows came");
    assert_eq!(h.app.key_context(), Ctx::Grid);
    // Read again: an answer of another id is not this one.
    h.keys("K");
    assert_eq!(peeks(&mut h).len(), 1, "the tab is free again");
    let index = h.app.tabs.active_index();
    let id = h.app.tab().exec.query_id + 7;
    let rows = vec![vec![s("7"), s("ada@example.test"), s("Ada Byrne")]];
    h.tab_db(
        index,
        DbEvent::Peeked { id, result: Ok(PeekedRows { columns: user_columns(), rows, more: false, classes: None }) },
    );
    let screen = h.screen(120, 40);
    assert!(screen.contains("Reading…") && !screen.contains("Ada Byrne"), "{screen}");
}

/// The mouse: a click in the peek moves its cursor, a double click views the cell, the wheel
/// over it scrolls it; a click or the wheel on the outer rows closes it, then acts as usual.
#[test]
fn the_mouse_in_and_around_the_peek() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.key(KeyCode::Enter);
    peeks(&mut h);
    items(&mut h, 12, false);
    let screen = h.screen(120, 40);
    // The third line of the peek: `5 │ 3 │ 303`.
    let (y, x) = find(&screen, "303").expect("line 3 of the peek");
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
    assert!(h.screen(120, 40).contains("3/12 rows"), "{}", h.screen(120, 40));
    assert_eq!(h.app.tab().grid.row, 0, "the outer cursor stays");
    // The wheel over it scrolls it, the outer rows stay.
    let top = h.app.tab().grid.top;
    let shown = h.screen(120, 40);
    h.mouse(MouseEventKind::ScrollDown, x, y);
    assert_eq!(h.app.tab().grid.top, top);
    assert_ne!(h.app.key_context(), Ctx::Grid, "still open");
    assert_ne!(h.screen(120, 40), shown, "its rows scrolled");
    // A double click views the cell.
    let screen = h.screen(120, 40);
    let (y, x) = find(&screen, "305").expect("a line of the peek");
    for _ in 0..2 {
        h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
        h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
    }
    assert!(h.viewer().is_some_and(|v| v.column == "product_id" && v.text == "305"), "the cell viewer");
    h.key(KeyCode::Esc);
    // A click on the outer row below the peek: the peek closes, the outer cursor goes there.
    let screen = h.screen(120, 40);
    let lines: Vec<&str> = screen.lines().collect();
    let (y, l) = lines.iter().enumerate().rev().find(|(_, l)| l.contains("paid")).expect("order 6 below the peek");
    let x = datarig_tui::text::width(&l[..l.find("paid").unwrap()]) as u16;
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y as u16);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y as u16);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert_eq!(h.app.tab().grid.row, 1, "order 6");
    assert!(!h.screen(120, 40).contains("order_id = 5"));
    // The wheel over the outer rows closes it too.
    h.keys("kK");
    h.key(KeyCode::Enter);
    peeks(&mut h);
    items(&mut h, 2, false);
    let screen = h.screen(120, 40);
    let (y, x) = find(&screen, "│ paid").expect("order 5");
    h.mouse(MouseEventKind::ScrollDown, x, y);
    assert_eq!(h.app.key_context(), Ctx::Grid, "{y} {x}\n{screen}");
}

/// Shift + arrows and other modifiers in the peek do nothing to the outer grid either.
#[test]
fn keys_inside_never_move_the_outer_cursor() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    peeks(&mut h);
    ada(&mut h);
    let (row, col) = (h.app.tab().grid.row, h.app.tab().grid.col);
    h.keys("jkhl0$");
    h.key_mod(KeyCode::Char('d'), KeyModifiers::CONTROL);
    h.key(KeyCode::PageDown);
    assert_eq!((h.app.tab().grid.row, h.app.tab().grid.col), (row, col));
    h.keys("0l");
    h.key(KeyCode::Enter);
    assert!(h.viewer().is_some_and(|v| v.column == "email" && v.text == "ada@example.test"), "the peek's cell");
}

/// A MySQL tab (`values`: what its session said it reads values in) whose result of
/// `shop.orders` is held (paged, more on the server), the cursor on `user_id`, a key to
/// `shop.users` read; nothing sent left over.
fn mysql_held(values: Option<datarig_core::driver::SessionValues>) -> Harness {
    use datarig_core::driver::keys::{KeyCatalog, KeyKind, Links, NameRule};
    use datarig_core::driver::{ColumnOrigin, ValueKind};
    let driver = FakeDriver::default();
    driver.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut p = datarig_core::profile::ConnectionConfig::test_db();
    p.name = "local-my".into();
    p.driver = "mysql".into();
    let cfg = datarig_core::config::Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, Lang::En, driver);
    h.db(DbEvent::Connected);
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::MySql { tables_ignore_case: false });
    k.add_table(1, "shop", "users", [(1, "id".to_string()), (2, "email".to_string())]);
    k.add_table(2, "shop", "orders", [(1, "id".to_string()), (2, "user_id".to_string())]);
    k.mark(1, &[1], KeyKind::Primary);
    k.mark(2, &[1], KeyKind::Primary);
    k.set_links(Links::Read(vec![crate::flows_follow_key::named("orders_user_fk", 2, vec![2], 1, vec![1])]));
    k.set_every_table();
    h.db(DbEvent::Keys(Ok(k)));
    h.app.run(vec!["SELECT id, user_id FROM shop.orders".into()]);
    let run = h.app.tab().exec.query_id;
    if let Some(v) = values {
        h.tab_db(0, DbEvent::SessionValues(v));
    }
    let col = |name: &str| {
        let origin = ColumnOrigin::Named { schema: "shop".into(), table: "orders".into(), column: name.into() };
        ColumnMeta::new(name.into(), "int".into(), ValueKind::Integer, Some(origin))
    };
    let rows = vec![vec![s("1"), s("7")], vec![s("2"), s("8")]];
    h.tab_db(
        0,
        DbEvent::Page {
            id: run,
            columns: Some(vec![col("id"), col("user_id")]),
            rows,
            more: true,
            elapsed: Duration::ZERO,
        },
    );
    h.app.tab_mut().exec.paging = datarig_tui::app::Paging::Open { since: std::time::Instant::now(), in_block: false };
    h.app.focus = Focus::Results;
    h.keys("0l");
    h.draw(120, 40);
    h.sent();
    h
}

fn utc() -> datarig_core::driver::SessionValues {
    datarig_core::driver::SessionValues { time_zone: "+00:00".into(), charset: "utf8mb4".into() }
}

/// An event of the active tab's peek's session of its own.
fn own_db(h: &mut Harness, ev: DbEvent) {
    let id = h.app.tab().id;
    let generation = h.app.tab().peek.as_ref().and_then(|p| p.own_generation()).expect("a read on its own session");
    h.app.on_app_event(datarig_tui::app::AppEvent::Db {
        target: datarig_tui::app::EventTarget::Peek(id),
        generation,
        ev,
    });
}

/// A disconnect closes a peek's own session too: it would keep a file open.
#[test]
fn a_disconnect_closes_the_own_session_of_a_peek() {
    let mut h = mysql_held(Some(utc()));
    let own = h.roles().len();
    h.keys("K");
    assert!(!h.session_closed(own));
    h.app.dispatch(datarig_tui::app::action::Action::DisconnectCurrent);
    if h.overlay_kind().is_some() {
        h.keys("y");
    }
    assert!(h.session_closed(own));
}

/// MySQL holds the tab's result on its session: `K` reads on a session of its own, opened for
/// it and closed with the answer, and the peek's title says so.
#[test]
fn a_mysql_peek_beside_a_held_result_reads_on_a_session_of_its_own() {
    let mut h = mysql_held(Some(utc()));
    let before = h.roles().len();
    h.keys("K");
    assert_eq!(h.roles().len(), before + 1, "a session of its own");
    let own = h.sent_to(before);
    assert!(matches!(own.as_slice(), [DbCommand::Peek { max_rows: 100, .. }]), "{own:?}");
    assert!(peeks(&mut h).is_empty(), "nothing on the tab's session");
    // Reading while the session connects and reads, keys pressed meanwhile.
    h.keys("j");
    h.key(KeyCode::Esc);
    h.keys("K");
    let own = h.sent_to(before + 1);
    assert!(matches!(own.as_slice(), [DbCommand::Peek { .. }]), "read again on a new session: {own:?}");
    assert!(h.session_closed(before), "the first one closed");
    let screen = h.screen(220, 45);
    assert!(screen.contains("Reading…") && !screen.contains("connection was closed"), "{screen}");
    let before = before + 1;
    own_db(&mut h, DbEvent::Connected);
    let screen = h.screen(220, 45);
    assert!(screen.contains("Reading…") && !screen.contains("connection was closed"), "{screen}");
    own_db(&mut h, DbEvent::SessionValues(utc()));
    let id = h.app.tab().peek.as_ref().and_then(|p| p.own_generation()).unwrap();
    let cols = vec![ColumnMeta::new("id".into(), "int".into(), datarig_core::driver::ValueKind::Integer, None)];
    own_db(
        &mut h,
        DbEvent::Peeked {
            id,
            result: Ok(PeekedRows { columns: cols, rows: vec![vec![s("7")]], more: false, classes: None }),
        },
    );
    assert!(h.session_closed(before), "closed with the answer");
    let screen = h.screen(220, 45);
    assert!(screen.contains("shop.users · `id` = 7 · read on a session of its own"), "{screen}");
    assert!(!screen.contains("Reading"), "{screen}");
}

/// A session of its own is not used where it could show the rows otherwise: inside a
/// transaction, while the tab's session has not said its values, and when the own session
/// says other values. Each says why.
#[test]
fn a_mysql_peek_on_a_session_of_its_own_is_refused_where_it_could_differ() {
    // In a transaction.
    let mut h = mysql_held(Some(utc()));
    h.app.tab_mut().exec.in_block = true;
    let before = h.roles().len();
    h.keys("K");
    assert_eq!(h.roles().len(), before, "no session opened");
    assert!(
        h.status(220, 40).contains("in a transaction: a session of its own would not see"),
        "{}",
        h.status(220, 40)
    );
    // The tab's values not said.
    let mut h = mysql_held(None);
    let before = h.roles().len();
    h.keys("K");
    assert_eq!(h.roles().len(), before, "no session opened");
    assert!(h.status(220, 40).contains("time zone and character set are not known"), "{}", h.status(220, 40));
    // Other values on the own session: the rows are not shown.
    let mut h = mysql_held(Some(utc()));
    let before = h.roles().len();
    h.keys("K");
    own_db(&mut h, DbEvent::Connected);
    own_db(
        &mut h,
        DbEvent::SessionValues(datarig_core::driver::SessionValues {
            time_zone: "Europe/Berlin".into(),
            charset: "utf8mb4".into(),
        }),
    );
    let id = h.app.tab().peek.as_ref().and_then(|p| p.own_generation()).unwrap();
    let cols = vec![ColumnMeta::new("id".into(), "int".into(), datarig_core::driver::ValueKind::Integer, None)];
    own_db(
        &mut h,
        DbEvent::Peeked {
            id,
            result: Ok(PeekedRows { columns: cols, rows: vec![vec![s("7")]], more: false, classes: None }),
        },
    );
    assert!(h.session_closed(before));
    let screen = h.screen(160, 40);
    assert!(screen.contains("reads values in another time zone"), "{screen}");
}

/// A tab of `driver` (SQL Server or SQLite) whose result of `<schema>.orders` is held (paged,
/// more to read), the cursor on `user_id`, a key to `<schema>.users` read; `as_opened`: what
/// its session said of its settings that change how values are shown. Nothing sent left over.
fn held_on(
    driver: &str,
    schema: &str,
    names: datarig_core::driver::keys::NameRule,
    as_opened: Option<bool>,
) -> Harness {
    use datarig_core::driver::keys::{KeyCatalog, KeyKind, Links};
    use datarig_core::driver::{ColumnOrigin, ValueKind};
    let mut p = datarig_core::profile::ConnectionConfig::test_db();
    p.name = format!("local-{driver}");
    p.driver = driver.into();
    let cfg = datarig_core::config::Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, Lang::En, FakeDriver::default());
    h.db(DbEvent::Connected);
    let mut k = KeyCatalog::default();
    k.set_names(names);
    k.add_table(1, schema, "users", [(1, "id".to_string()), (2, "email".to_string())]);
    k.add_table(2, schema, "orders", [(1, "id".to_string()), (2, "user_id".to_string())]);
    k.mark(1, &[1], KeyKind::Primary);
    k.mark(2, &[1], KeyKind::Primary);
    k.set_links(Links::Read(vec![crate::flows_follow_key::named("orders_user_fk", 2, vec![2], 1, vec![1])]));
    k.set_every_table();
    h.db(DbEvent::Keys(Ok(k)));
    h.app.run(vec![format!("SELECT id, user_id FROM {schema}.orders")]);
    let run = h.app.tab().exec.query_id;
    if let Some(as_opened) = as_opened {
        h.tab_db(0, DbEvent::ValuesAsOpened(as_opened));
    }
    let col = |name: &str| {
        let origin = ColumnOrigin::Named { schema: schema.into(), table: "orders".into(), column: name.into() };
        ColumnMeta::new(name.into(), "int".into(), ValueKind::Integer, Some(origin))
    };
    let rows = vec![vec![s("1"), s("7")], vec![s("2"), s("8")]];
    h.tab_db(
        0,
        DbEvent::Page {
            id: run,
            columns: Some(vec![col("id"), col("user_id")]),
            rows,
            more: true,
            elapsed: Duration::ZERO,
        },
    );
    h.app.tab_mut().exec.paging = datarig_tui::app::Paging::Open { since: std::time::Instant::now(), in_block: false };
    h.app.focus = Focus::Results;
    h.keys("0l");
    h.draw(120, 40);
    h.sent();
    h
}

fn mssql_held(as_opened: Option<bool>) -> Harness {
    held_on("sqlserver", "dbo", datarig_core::driver::keys::NameRule::Exact, as_opened)
}

fn sqlite_held() -> Harness {
    held_on("sqlite", "main", datarig_core::driver::keys::NameRule::Sqlite, None)
}

/// The answer of the peek's own session: one row.
fn own_peeked(h: &mut Harness) {
    let id = h.app.tab().peek.as_ref().and_then(|p| p.own_generation()).unwrap();
    let cols = vec![ColumnMeta::new("id".into(), "int".into(), datarig_core::driver::ValueKind::Integer, None)];
    own_db(
        h,
        DbEvent::Peeked {
            id,
            result: Ok(PeekedRows { columns: cols, rows: vec![vec![s("7")]], more: false, classes: None }),
        },
    );
}

/// SQL Server and SQLite hold the tab's result too: `K` reads on a session of its own (SQLite:
/// a second connection to the file), opened for it and closed with the answer.
#[test]
fn a_sql_server_or_sqlite_peek_beside_a_held_result_reads_on_a_session_of_its_own() {
    for (name, mut h) in [("sqlserver", mssql_held(Some(true))), ("sqlite", sqlite_held())] {
        let before = h.roles().len();
        h.keys("K");
        assert_eq!(h.roles().len(), before + 1, "{name}: a session of its own");
        let own = h.sent_to(before);
        assert!(matches!(own.as_slice(), [DbCommand::Peek { max_rows: 100, .. }]), "{name}: {own:?}");
        assert!(peeks(&mut h).is_empty(), "{name}: nothing on the tab's session");
        own_db(&mut h, DbEvent::Connected);
        if name == "sqlserver" {
            own_db(&mut h, DbEvent::ValuesAsOpened(true));
        }
        own_peeked(&mut h);
        assert!(h.session_closed(before), "{name}: closed with the answer");
        let screen = h.screen(220, 45);
        assert!(screen.contains("users") && screen.contains("read on a session of its own"), "{name}: {screen}");
    }
}

/// A session of its own is not used where it could show the rows otherwise: inside a
/// transaction (both engines), and on SQL Server while the tab's session has a setting that
/// changes how values are shown (`TEXTSIZE`), has not said, or the own session says it has.
#[test]
fn a_sql_server_or_sqlite_peek_on_a_session_of_its_own_is_refused_where_it_could_differ() {
    for (name, mut h) in [("sqlserver", mssql_held(Some(true))), ("sqlite", sqlite_held())] {
        h.app.tab_mut().exec.in_block = true;
        let before = h.roles().len();
        h.keys("K");
        assert_eq!(h.roles().len(), before, "{name}: no session opened");
        assert!(h.status(220, 40).contains("in a transaction: a session of its own would not see"), "{name}");
    }
    for as_opened in [Some(false), None] {
        let mut h = mssql_held(as_opened);
        let before = h.roles().len();
        h.keys("K");
        assert_eq!(h.roles().len(), before, "{as_opened:?}: no session opened");
        assert!(
            h.status(220, 40).contains("a setting run in this tab (TEXTSIZE, IMPLICIT_TRANSACTIONS)"),
            "{}",
            h.status(220, 40)
        );
    }
    let mut h = mssql_held(Some(true));
    let before = h.roles().len();
    h.keys("K");
    own_db(&mut h, DbEvent::Connected);
    own_db(&mut h, DbEvent::ValuesAsOpened(false));
    own_peeked(&mut h);
    assert!(h.session_closed(before));
    let screen = h.screen(220, 40);
    assert!(screen.contains("a setting run in this tab (TEXTSIZE, IMPLICIT_TRANSACTIONS)"), "{screen}");
}

/// What an engine that types each value (SQLite) says of the storage classes of a peek's values
/// is kept with its rows, whichever session read them: the tab's, or one of the peek's own.
#[test]
fn a_peek_keeps_the_storage_classes_said_with_its_rows() {
    use datarig_core::driver::{CellKind, CellRule, StorageClass, StorageClasses, ValueKind};
    let answer = || {
        let cells = CellRule::ByClass { text: CellKind::Plain, flag: false };
        let column = ColumnMeta { cells, ..ColumnMeta::new("v".into(), String::new(), ValueKind::Other, None) };
        // The second value is text that spells a number.
        let classes = Some(StorageClasses(vec![(1, 0, StorageClass::Text)]));
        PeekedRows { columns: vec![column], rows: vec![vec![s("7")], vec![s("8")]], more: false, classes }
    };
    let kinds = |h: &Harness| {
        let peek = h.app.tab().peek.as_deref().expect("a peek is open");
        let datarig_tui::app::peek::PeekState::Rows(rs) = &peek.state else { panic!("the rows came") };
        let kind = |r: usize, v: &str| rs.columns[0].meta.cell_kind(v, || rs.class(r, 0, v));
        [kind(0, "7"), kind(1, "8")]
    };
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.key(KeyCode::Enter);
    h.sent();
    peeked(&mut h, Ok(answer()));
    assert_eq!(kinds(&h), [CellKind::Number, CellKind::Plain], "read on the tab's session");
    let mut h = sqlite_held();
    h.keys("K");
    own_db(&mut h, DbEvent::Connected);
    let id = h.app.tab().peek.as_ref().and_then(|p| p.own_generation()).unwrap();
    own_db(&mut h, DbEvent::Peeked { id, result: Ok(answer()) });
    assert_eq!(kinds(&h), [CellKind::Number, CellKind::Plain], "read on a session of its own");
}
