//! The peek is easy to find (#935): where `K` would show one, the bottom line offers it first and
//! names what it shows, the grid's menu has it first with its key, and Ctrl+click opens it.

use crate::common;
use crate::flows_follow_key::{int_from, keys, orders, result_with, runs, s};
use crate::flows_peek::{ada, peeks};

use common::*;
use datarig_i18n::Lang;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};

/// The first entry of the hint line.
fn first_hint(h: &Harness) -> (String, String) {
    h.app.hints().into_iter().next().map(|(k, l)| (k, l.to_string())).expect("a hint")
}

fn peek_hint(h: &Harness) -> Option<String> {
    h.app.hints().into_iter().find(|(k, _)| k == "K").map(|(_, l)| l.to_string())
}

/// Where the outer grid's cell (row, column) is on screen.
fn cell(h: &Harness, row: usize, col: usize) -> (u16, u16) {
    let t = h.app.tab();
    let datarig_tui::app::Results::Rows(rs) = &t.results else { panic!("rows") };
    let r = t.grid.cell_rect(row, col, rs.rows.len()).expect("on screen");
    (r.x, r.y)
}

fn ctrl_click(h: &mut Harness, (x, y): (u16, u16)) {
    h.mouse_mod(MouseEventKind::Down(MouseButton::Left), x, y, KeyModifiers::CONTROL);
    h.mouse_mod(MouseEventKind::Up(MouseButton::Left), x, y, KeyModifiers::CONTROL);
}

fn cursor(h: &Harness) -> (usize, usize) {
    (h.app.tab().grid.row, h.app.tab().grid.col)
}

/// The menu's rows: label and keys.
fn menu(h: &Harness) -> Vec<(String, String)> {
    h.app.menu_rows().into_iter().map(|(l, k)| (l.to_string(), k)).collect()
}

/// On a key's value the hint line starts with the peek and its table, at 80x24 too; on a row
/// several tables reference it counts them; where `K` shows nothing it is not offered.
#[test]
fn the_hint_line_offers_the_peek_first_and_names_its_table() {
    let mut h = orders(Some("7"), 1);
    assert_eq!(first_hint(&h), ("K".into(), "peek at users".into()));
    for (w, rows) in [(120, 40), (80, 24)] {
        let status = h.status(w, rows);
        assert!(status.contains("K peek at users"), "{w}x{rows}: {status}");
    }
    // `id`: no key of its own, but `order_items` and `shipments` reference the order.
    h.keys("h");
    assert_eq!(first_hint(&h), ("K".into(), "peek at 2 tables".into()));
    for lang in [Lang::Ko, Lang::Ja] {
        h.app.i18n.set_lang(lang);
        assert_eq!(first_hint(&h).1, h.app.i18n.msg(&datarig_i18n::Msg::HintPeekAtTables { count: 2 }).to_string());
    }
    let h = orders(None, 1);
    assert_eq!(peek_hint(&h), None, "NULL references nothing");
    // While a search is on, its own keys come first.
    let mut h = orders(Some("7"), 1);
    h.keys("/7");
    h.key(KeyCode::Enter);
    assert_eq!(first_hint(&h).0, "n");
    assert_eq!(peek_hint(&h).as_deref(), Some("peek at users"));
}

/// A long table name is cut in its middle; where the name does not fit next to the message, the
/// hint is there without it.
#[test]
fn a_long_table_name_gives_way() {
    let mut k = keys();
    let name = "customer_addresses_before_the_2019_migration";
    k.add_table(77_010, "shop", name, vec![(1, "id".to_string())]);
    k.add_table(77_011, "shop", "letters", vec![(1, "id".to_string()), (2, "address_id".to_string())]);
    let link = crate::flows_follow_key::named("letters_address_fk", 77_011, vec![2], 77_010, vec![1]);
    k.set_links(datarig_core::driver::keys::Links::Read(vec![link]));
    k.set_every_table();
    let columns = vec![int_from("id", 77_011, 1), int_from("address_id", 77_011, 2)];
    let mut h = result_with(Some(k), "SELECT * FROM shop.letters", columns, vec![vec![s("1"), s("3")]], 1);
    let hint = peek_hint(&h).expect("offered");
    assert!(hint.starts_with("peek at customer_") && hint.contains('…') && hint.ends_with("migration"), "{hint}");
    assert!(datarig_tui::text::width(&hint) <= "peek at ".len() + 24, "{hint}");
    assert!(h.status(80, 24).contains(&hint), "{}", h.status(80, 24));
    let long = datarig_i18n::Msg::QueryError { error: "a message of about thirty".into() };
    h.app.status = Some(datarig_tui::app::Notice::new(long, datarig_tui::app::Level::Info));
    h.app.transient = None;
    let status = h.status(80, 24);
    assert!(!status.contains(&hint) && status.contains("K peek"), "{status}");
}

/// A right click on a cell where `K` acts: the menu starts with the peek, named, with its key,
/// and picking it opens the peek on that cell; elsewhere the menu has none.
#[test]
fn the_grids_menu_starts_with_the_peek() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    let (x, y) = cell(&h, 1, 1);
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    let first = menu(&h).into_iter().next().expect("a menu");
    assert_eq!(first, ("Peek at users".into(), "K".into()));
    h.draw(120, 40);
    h.key(KeyCode::Enter);
    assert_eq!(cursor(&h), (1, 1));
    assert_eq!(peeks(&mut h), [(r#"SELECT * FROM "shop"."users" WHERE (id = 8)"#.to_string(), 100)]);
    ada(&mut h);
    assert!(h.screen(120, 40).contains("Ada Byrne"));
    h.key(KeyCode::Esc);
    // Two tables: said, and asked.
    h.draw(120, 40);
    let (x, y) = cell(&h, 0, 0);
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!(menu(&h)[0], ("Peek at 2 tables…".into(), "K".into()));
    h.draw(120, 40);
    h.key(KeyCode::Enter);
    assert!(h.app.overlays.chooser().is_some(), "which key");
    // NULL: nothing to peek at.
    let mut h = orders(None, 0);
    h.draw(120, 40);
    let (x, y) = cell(&h, 0, 1);
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert!(menu(&h).iter().all(|(l, k)| !l.starts_with("Peek") && k != "K"), "{:?}", menu(&h));
}

/// Ctrl+click on a cell peeks from it as `K` does; where `K` shows nothing it selects the cell
/// only, without a word. A plain click never peeks.
#[test]
fn ctrl_click_opens_the_peek() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    let at = cell(&h, 0, 1);
    h.mouse(MouseEventKind::Down(MouseButton::Left), at.0, at.1);
    h.mouse(MouseEventKind::Up(MouseButton::Left), at.0, at.1);
    assert!(h.app.tab().peek.is_none() && peeks(&mut h).is_empty(), "a plain click");
    let at = cell(&h, 1, 1);
    ctrl_click(&mut h, at);
    assert_eq!(cursor(&h), (1, 1));
    assert_eq!(peeks(&mut h), [(r#"SELECT * FROM "shop"."users" WHERE (id = 8)"#.to_string(), 100)]);
    ada(&mut h);
    // On another outer cell: that peek goes, the new one opens, also soon after the first.
    h.draw(120, 40);
    let at = cell(&h, 0, 1);
    ctrl_click(&mut h, at);
    assert!(h.viewer().is_none(), "no double click");
    assert_eq!(peeks(&mut h), [(r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string(), 100)]);
    ada(&mut h);
    // In the peek: its cell, one level only.
    h.draw(120, 40);
    let p = h.app.tab().peek.as_ref().unwrap();
    let r = p.grid.cell_rect(0, 1, 1).expect("the email");
    ctrl_click(&mut h, (r.x, r.y));
    assert_eq!(h.app.tab().peek.as_ref().map(|p| p.grid.col), Some(1));
    assert!(peeks(&mut h).is_empty());
    // NULL: selected, nothing said or opened.
    let mut h = orders(None, 0);
    h.draw(120, 40);
    h.app.transient = None;
    let at = cell(&h, 0, 1);
    ctrl_click(&mut h, at);
    assert_eq!(cursor(&h), (0, 1));
    assert!(h.app.tab().peek.is_none() && h.app.transient.is_none());
    assert!(peeks(&mut h).is_empty() && runs(&mut h).is_empty());
}
