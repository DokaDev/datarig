//! The values of a result coloured by the kind of their type (`[grid] cell_colors`): in the grid,
//! in a peek and on the inspector's Row tab, told by each value's storage class where the driver
//! says it, and turned off with `:set`.

use crate::common;

use common::*;
use datarig_core::config::CellColors;
use datarig_core::driver::{CellKind, CellRule, ColumnMeta, DbEvent, StorageClass, StorageClasses, ValueKind};
use datarig_i18n::Lang;
use datarig_tui::app::{DetailTab, Focus, Results};
use ratatui::style::Color;
use std::time::Duration;

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

fn column(name: &str, ty: &str, kind: ValueKind) -> ColumnMeta {
    ColumnMeta::new(name.into(), ty.into(), kind, None)
}

/// A result of `columns` and `rows` in the grid, the storage classes of its values said first
/// when there are any.
fn shown(columns: Vec<ColumnMeta>, rows: Vec<Vec<Option<String>>>, classes: Option<StorageClasses>) -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.app.run(vec!["SELECT 1".to_string()]);
    let id = h.app.tab().exec.query_id;
    if let Some(classes) = classes {
        h.db(DbEvent::Classes { id, classes });
    }
    h.db(DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
    h
}

/// The text colour of the grid's cell (`row`, `col`), at its first character.
fn colour(h: &mut Harness, row: usize, col: usize) -> Color {
    let t = h.draw(160, 45);
    let Results::Rows(rs) = &h.app.tab().results else { panic!("rows") };
    let at = h.app.tab().grid.cell_rect(row, col, rs.rows.len()).expect("on screen");
    let buf = t.backend().buffer();
    let x = (at.x..at.right()).find(|&x| buf[(x, at.y)].symbol() != " ").expect("some text");
    buf[(x, at.y)].fg
}

/// The text colour of `text`'s first character in the inspector (`None`: not there).
fn inspector_colour(h: &mut Harness, text: &str) -> Option<Color> {
    let t = h.draw(160, 45);
    let (buf, panel) = (t.backend().buffer(), h.app.layout.detail);
    assert!(panel.width > 0, "the inspector is on screen");
    (panel.y..panel.bottom()).find_map(|y| {
        let line: Vec<&str> = (panel.x..panel.right()).map(|x| buf[(x, y)].symbol()).collect();
        let at = (0..line.len()).find(|&i| line[i..].concat().starts_with(text))?;
        Some(buf[(panel.x + at as u16, y)].fg)
    })
}

#[test]
fn the_setting_turns_the_colours_of_values_off_and_on() {
    let columns = vec![column("n", "int8", ValueKind::Integer), column("at", "date", ValueKind::Date)];
    let mut h = shown(columns, vec![vec![s("1"), s("2026-12-22")], vec![s("2"), s("2026-12-23")]], None);
    let th = h.app.theme.clone();
    let on = [th.cell_number.fg.unwrap(), th.cell_date.fg.unwrap()];
    assert_eq!([colour(&mut h, 1, 0), colour(&mut h, 1, 1)], on, "on by default");
    h.command("set grid.cell_colors=off");
    assert_eq!(h.app.prefs.cell_colors, CellColors::Off);
    assert_eq!([colour(&mut h, 1, 0), colour(&mut h, 1, 1)], [th.fg; 2]);
    h.command("set grid.cell_colors=type");
    assert_eq!([colour(&mut h, 1, 0), colour(&mut h, 1, 1)], on);
}

/// A result whose values are of any class (SQLite): each is coloured by its own, whatever the
/// column is declared; text that spells a number is text.
#[test]
fn a_value_is_coloured_by_its_own_storage_class() {
    let any = ColumnMeta {
        cells: CellRule::ByClass { text: CellKind::Date, flag: false },
        ..column("d", "DATETIME", ValueKind::Other)
    };
    let plain = ColumnMeta {
        cells: CellRule::ByClass { text: CellKind::Plain, flag: false },
        ..column("x", "", ValueKind::Other)
    };
    let rows = vec![vec![s("2026-12-22"), s("7")], vec![s("1782000000"), s("7")], vec![s("0x41"), s("1.5")]];
    let classes = StorageClasses(vec![(1, 1, StorageClass::Text)]);
    let mut h = shown(vec![any.clone(), plain.clone()], rows.clone(), Some(classes));
    let th = h.app.theme.clone();
    let [number, date, structured] = [th.cell_number, th.cell_date, th.cell_structured].map(|s| s.fg.unwrap());
    let got: Vec<[Color; 2]> = (0..3).map(|r| [colour(&mut h, r, 0), colour(&mut h, r, 1)]).collect();
    assert_eq!(got, [[date, number], [number, th.fg], [structured, number]]);
    // No classes said: nothing is guessed from what a value looks like.
    let mut h = shown(vec![any, plain], rows, None);
    assert_eq!([colour(&mut h, 0, 0), colour(&mut h, 1, 0), colour(&mut h, 0, 1)], [th.fg; 3]);
}

/// The inspector's Row tab lists the row's values in the same colours; its Cell tab, one value
/// read in full, does not.
#[test]
fn the_row_tab_colours_values_as_the_grid_does() {
    let columns = vec![
        column("first", "text", ValueKind::Text),
        column("count", "int8", ValueKind::Integer),
        column("note", "text", ValueKind::Text),
    ];
    let mut h = shown(columns, vec![vec![s("Ada"), s("4711"), s("hello")]], None);
    let th = h.app.theme.clone();
    let number = th.cell_number.fg;
    assert_eq!(h.app.detail.tab, DetailTab::Row);
    assert_eq!(inspector_colour(&mut h, "4711"), number);
    assert_eq!(inspector_colour(&mut h, "hello"), Some(th.fg));
    h.keys("l");
    assert_eq!(inspector_colour(&mut h, "4711"), number, "on the grid's column too");
    h.command("set grid.cell_colors=off");
    assert_eq!(inspector_colour(&mut h, "4711"), Some(th.fg));
    h.command("set grid.cell_colors=type");
    h.keys("I");
    assert_eq!(h.app.detail.tab, DetailTab::Cell);
    assert_eq!(inspector_colour(&mut h, "4711"), Some(th.fg), "one value, in the text's colour");
}

/// On the terminal theme a structured value is dim text. Where a match of the search or the
/// pointer sets the cell's text colour, that colour is whole: dim, it would not read on theirs.
#[test]
fn a_match_and_the_pointer_are_never_dim_over_a_structured_value() {
    use ratatui::crossterm::event::{KeyCode, MouseEventKind};
    use ratatui::style::Modifier;
    let columns = vec![column("n", "int8", ValueKind::Integer), column("doc", "jsonb", ValueKind::Json)];
    let rows = (1..=3).map(|n| vec![s(&n.to_string()), s("{\"tag\": 1}")]).collect();
    let mut h = shown(columns, rows, None);
    let th = datarig_tui::theme::TERMINAL;
    h.app.theme = std::sync::Arc::new(th.clone());
    let look = |h: &mut Harness, row: usize| {
        let t = h.draw(160, 45);
        let at = h.app.tab().grid.cell_rect(row, 1, 3).expect("on screen");
        let c = &t.backend().buffer()[(at.x + 1, at.y)];
        ((at.x + 1, at.y), (c.fg, c.bg, c.modifier))
    };
    let (_, plain) = look(&mut h, 1);
    assert_eq!(plain, (Color::Reset, Color::Reset, Modifier::DIM), "as read");
    let ((x, y), _) = look(&mut h, 2);
    h.mouse(MouseEventKind::Moved, x, y);
    let (_, hovered) = look(&mut h, 2);
    assert_eq!(hovered, (th.hover.fg.unwrap(), th.hover.bg.unwrap(), Modifier::empty()), "under the pointer");
    h.keys("/tag");
    h.key(KeyCode::Enter);
    h.app.pump_grid_search(Duration::from_secs(30));
    let (_, matched) = look(&mut h, 1);
    assert_eq!(matched, (th.grid_match.fg.unwrap(), th.grid_match.bg.unwrap(), Modifier::empty()), "a match");
}
