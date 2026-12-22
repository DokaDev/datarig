//! How the grid shows where `K` acts (#895): a foreign key column's values (not NULL) in the
//! theme's link colour, in the outer grid and inside the peek; the cursor's value underlined,
//! static, only where it is itself a key `K` peeks through: a foreign key's value, or a column
//! of the key other rows reference (#963); the hint line offers `K peek` wherever `K` acts.

use crate::common;
use crate::flows_follow_key::{int_from, keys, orders, result_with, s, text_from};

use common::*;
use datarig_core::driver::{DbEvent, PeekedRows};
use datarig_tui::app::Focus;
use datarig_tui::theme;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

/// The theme's link colour (none: the theme has no such token).
fn link(h: &Harness) -> Option<Color> {
    theme::color_of(&h.app.theme, "link")
}

/// The cells of the value drawn in the outer grid's cell (`row`, `col`): its non-blank cells.
fn value_cells(h: &Harness, buf: &Buffer, row: usize, col: usize) -> Vec<(u16, u16)> {
    let t = h.app.tab();
    let datarig_tui::app::Results::Rows(rs) = &t.results else { panic!("rows") };
    let r = t.grid.cell_rect(row, col, rs.rows.len()).expect("the cell on screen");
    (r.x..r.x + r.width).filter(|&x| buf[(x, r.y)].symbol() != " ").map(|x| (x, r.y)).collect()
}

/// Every cell of the value in (`row`, `col`) has the foreground `fg`.
fn all_fg(h: &Harness, buf: &Buffer, row: usize, col: usize, fg: Option<Color>) -> bool {
    let cells = value_cells(h, buf, row, col);
    !cells.is_empty() && cells.iter().all(|&p| Some(buf[p].fg) == fg)
}

/// Every cell of the value in (`row`, `col`) is underlined.
fn underlined(h: &Harness, buf: &Buffer, row: usize, col: usize) -> bool {
    let cells = value_cells(h, buf, row, col);
    !cells.is_empty() && cells.iter().all(|&p| buf[p].modifier.contains(Modifier::UNDERLINED))
}

/// No cell of the value in (`row`, `col`) is underlined.
fn plain(h: &Harness, buf: &Buffer, row: usize, col: usize) -> bool {
    value_cells(h, buf, row, col).iter().all(|&p| !buf[p].modifier.contains(Modifier::UNDERLINED))
}

fn hint_peek(h: &Harness) -> bool {
    h.app.hints().iter().any(|(k, l)| k == "K" && l.starts_with("peek at "))
}

/// The values of a foreign key column are in the link colour, NULL and the other columns are
/// not; the cursor's cell keeps it too.
#[test]
fn foreign_key_values_are_drawn_in_the_link_colour() {
    let mut h = orders(Some("7"), 0);
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    let th = h.app.theme.clone();
    assert!(link(&h).is_some_and(|c| c != th.fg), "a link colour of its own");
    // `user_id` (a key to users): rows 0 and 1.
    assert!(all_fg(&h, buf, 0, 1, link(&h)), "user 7");
    assert!(all_fg(&h, buf, 1, 1, link(&h)), "user 8");
    // `id` and `status`: no key of their own (a number in the colour of numbers, text).
    assert!(all_fg(&h, buf, 1, 0, th.cell_number.fg), "an id");
    assert!(all_fg(&h, buf, 0, 2, Some(th.fg)), "a status");
    // NULL keeps its own look.
    let mut h = orders(None, 0);
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    assert!(all_fg(&h, buf, 0, 1, Some(th.null_fg)), "NULL");
    assert!(all_fg(&h, buf, 1, 1, link(&h)), "user 8");
}

/// Inside the peek too: its own foreign key columns' values in the link colour.
#[test]
fn the_peek_draws_its_key_values_in_the_link_colour() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.key(ratatui::crossterm::event::KeyCode::Enter);
    h.sent();
    let columns = vec![
        int_from("order_id", ORDER_ITEMS, 1),
        int_from("line_no", ORDER_ITEMS, 2),
        int_from("product_id", ORDER_ITEMS, 3),
    ];
    let rows = vec![vec![s("5"), s("1"), s("301")], vec![s("5"), s("2"), s("302")]];
    let (id, index) = (h.app.tab().exec.query_id, h.app.tabs.active_index());
    h.tab_db(index, DbEvent::Peeked { id, result: Ok(PeekedRows { columns, rows, more: false, classes: None }) });
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    let screen = buffer_text(buf);
    let at = |text: &str| -> (u16, u16) {
        screen
            .lines()
            .enumerate()
            .find_map(|(y, l)| {
                let i = l.find(text)?;
                Some((datarig_tui::text::width(&l[..i]) as u16, y as u16))
            })
            .unwrap_or_else(|| panic!("{text} in\n{screen}"))
    };
    // `302` (a key to products) on the peek's second line, `2` (its line number) before it.
    let (x, y) = at("302");
    assert_eq!(Some(buf[(x, y)].fg), link(&h), "a product id");
    let line: String = (0..120).map(|x| buf[(x, y)].symbol().to_string()).collect();
    let before = &line[..line.find("302").expect("302")];
    let sep = before.rfind('│').expect("its separator");
    let two = before[..sep].rfind('2').map(|i| datarig_tui::text::width(&before[..i]) as u16).expect("line 2");
    assert_eq!(buf[(two, y)].symbol(), "2");
    assert_eq!(Some(buf[(two, y)].fg), h.app.theme.cell_number.fg, "a line number, as in the grid: {line}");
}

/// The cursor's value is underlined, in the link colour, where it is a key `K` peeks through:
/// a key cell (to the row it references) or the key other rows reference; not on another cell
/// of a referenced row (plain data, though `K` still peeks there and the hint line offers it),
/// not on NULL, not where no key goes either way, not while the grid is not focused.
#[test]
fn the_cursor_value_is_underlined_where_k_acts() {
    // On `user_id` 7: K peeks at user 7.
    let mut h = orders(Some("7"), 1);
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    assert!(underlined(&h, buf, 0, 1), "the cursor's key value");
    assert!(all_fg(&h, buf, 0, 1, link(&h)), "in the link colour");
    assert!(plain(&h, buf, 1, 1), "only the cursor's cell");
    assert!(plain(&h, buf, 0, 0) && plain(&h, buf, 0, 2), "only the cursor's cell");
    assert!(hint_peek(&h), "{:?}", h.app.hints());
    // On `status`: no key through it; order 5 is referenced, so K peeks the other way, but a
    // status is plain data, not a key: no underline. The hint line still offers K.
    h.keys("l");
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    assert!(plain(&h, buf, 0, 2), "a plain column of a referenced row");
    assert!(plain(&h, buf, 0, 1), "the key cell left");
    assert!(hint_peek(&h), "{:?}", h.app.hints());
    // On `id`: the key the order's items and shipments reference.
    h.keys("hh");
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    assert!(underlined(&h, buf, 0, 0), "the referenced key");
    assert!(plain(&h, buf, 0, 1) && plain(&h, buf, 0, 2), "only the cursor's cell");
    assert!(hint_peek(&h));
    // The grid not focused: nothing to peek from.
    h.app.focus = Focus::Editor;
    let t = h.draw(120, 40);
    assert!(plain(&h, t.backend().buffer(), 0, 2), "not focused");
    // On NULL: the key references nothing.
    let mut h = orders(None, 1);
    let t = h.draw(120, 40);
    assert!(plain(&h, t.backend().buffer(), 0, 1), "NULL");
    assert!(!hint_peek(&h), "{:?}", h.app.hints());
    // A result with no keys read: nothing anywhere.
    let columns = vec![int_from("id", ORDERS, 1), int_from("user_id", ORDERS, 2), text_from("status", ORDERS, 3)];
    let rows = vec![vec![s("5"), s("7"), s("paid")]];
    let mut h = result_with(None, "SELECT id, user_id, status FROM shop.orders", columns, rows, 1);
    let t = h.draw(120, 40);
    assert!(plain(&h, t.backend().buffer(), 0, 1), "no keys");
    assert!(!hint_peek(&h));
    // A row of a table no key references, on a column of no key: nothing.
    let mut k = keys();
    k.add_table(77_001, "shop", "notes", vec![(1, "id".to_string()), (2, "body".to_string())]);
    let columns = vec![int_from("id", 77_001, 1), text_from("body", 77_001, 2)];
    let rows = vec![vec![s("1"), s("hello")]];
    let mut h = result_with(Some(k), "SELECT id, body FROM shop.notes", columns, rows, 1);
    let t = h.draw(120, 40);
    assert!(plain(&h, t.backend().buffer(), 0, 1), "not referenced");
    assert!(!hint_peek(&h));
}

/// While the peek is open the outer cursor's value is not underlined (the peek has the keys).
#[test]
fn no_underline_outside_while_the_peek_is_open() {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    let t = h.draw(120, 40);
    assert!(plain(&h, t.backend().buffer(), 0, 1));
    assert!(!hint_peek(&h));
}

/// `SELECT order_id, line_no, product_id, quantity FROM shop.order_items`: item (5, 1) of
/// product 301, the cursor on column `col`.
fn items(col: usize) -> Harness {
    let columns = vec![
        int_from("order_id", ORDER_ITEMS, 1),
        int_from("line_no", ORDER_ITEMS, 2),
        int_from("product_id", ORDER_ITEMS, 3),
        int_from("quantity", ORDER_ITEMS, 4),
    ];
    let rows = vec![vec![s("5"), s("1"), s("301"), s("2")]];
    let sql = "SELECT order_id, line_no, product_id, quantity FROM shop.order_items";
    result_with(Some(keys()), sql, columns, rows, col)
}

/// A key of two columns other rows reference (shipments reference an item by `order_id` and
/// `line_no`): each of its columns underlined; a foreign key's value too; a plain column of the
/// row not, though `K` peeks from it.
#[test]
fn each_column_of_a_composite_referenced_key_is_underlined() {
    for (col, key) in [(0, true), (1, true), (2, true), (3, false)] {
        let mut h = items(col);
        let t = h.draw(120, 40);
        let buf = t.backend().buffer();
        if key {
            assert!(underlined(&h, buf, 0, col), "column {col}: a key");
            assert!(all_fg(&h, buf, 0, col, link(&h)), "column {col}: in the link colour");
        } else {
            assert!(plain(&h, buf, 0, col), "column {col}: plain data");
        }
        assert!(hint_peek(&h), "column {col}: {:?}", h.app.hints());
        assert!((0..4).filter(|&c| c != col).all(|c| plain(&h, buf, 0, c)), "only the cursor's cell");
    }
}

/// A row referenced through two keys (orders by the user's `id`, invites by the user's unique
/// `email`): the columns of each underlined; the user's name, a plain column, not.
#[test]
fn every_referenced_key_of_a_row_is_underlined() {
    let columns = vec![int_from("id", USERS, 1), text_from("email", USERS, 2), text_from("name", USERS, 3)];
    let sql = "SELECT id, email, name FROM shop.users";
    for (col, key) in [(0, true), (1, true), (2, false)] {
        let rows = vec![vec![s("7"), s("ada@example.com"), s("Ada")]];
        let mut h = result_with(Some(keys()), sql, columns.clone(), rows, col);
        let t = h.draw(120, 40);
        let buf = t.backend().buffer();
        assert_eq!(underlined(&h, buf, 0, col), key, "column {col}");
        assert!(plain(&h, buf, 0, col) != key, "column {col}");
        assert!(hint_peek(&h), "column {col}: {:?}", h.app.hints());
    }
}

/// A peek of an engine that types each value (SQLite) says their storage classes with its rows:
/// each value is coloured by its own, as in the grid, and text that spells a number is text.
#[test]
fn the_peek_colours_values_by_the_classes_said_with_its_rows() {
    use datarig_core::driver::{CellKind, CellRule, ColumnMeta, StorageClass, StorageClasses, ValueKind};
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.key(ratatui::crossterm::event::KeyCode::Enter);
    h.sent();
    let any = |name: &str| ColumnMeta {
        cells: CellRule::ByClass { text: CellKind::Plain, flag: false },
        ..ColumnMeta::new(name.into(), String::new(), ValueKind::Other, None)
    };
    let rows = vec![vec![s("first"), s("90210")], vec![s("second"), s("90211")]];
    // The second one is text.
    let classes = Some(StorageClasses(vec![(1, 1, StorageClass::Text)]));
    let (id, index) = (h.app.tab().exec.query_id, h.app.tabs.active_index());
    let result = Ok(PeekedRows { columns: vec![any("a"), any("b")], rows, more: false, classes });
    h.tab_db(index, DbEvent::Peeked { id, result });
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    let colour = |text: &str| {
        let at = |x: u16, y: u16| (x..(x + 5).min(120)).map(|x| buf[(x, y)].symbol()).collect::<String>();
        let cells = (0..40).flat_map(|y| (0..120).map(move |x| (x, y)));
        cells.into_iter().find(|&(x, y)| at(x, y) == text).map(|at| buf[at].fg).expect("on screen")
    };
    assert_eq!(Some(colour("90210")), h.app.theme.cell_number.fg);
    assert_eq!(colour("90211"), h.app.theme.fg);
}
