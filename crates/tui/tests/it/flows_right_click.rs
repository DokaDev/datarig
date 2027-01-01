//! A right click opens a menu about what is under the pointer, in every list: never about what was selected
//! before. Above all where an entry deletes, ends or closes something.

use crate::common;
use crate::{flows_edit_rows, flows_follow_key, flows_monitor, flows_peek};

use common::*;
use datarig_core::driver::DbCommand;
use datarig_i18n::Lang;
use datarig_tui::app::Results;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::widgets::tabbar::TabHit;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};

fn right(h: &mut Harness, (x, y): (u16, u16)) {
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu), "a menu at ({x}, {y})");
}

/// Run the entry of the open menu whose label is `label`.
fn pick(h: &mut Harness, label: &str) {
    let labels = h.menu_labels();
    let n = labels.iter().position(|l| l == label).unwrap_or_else(|| panic!("{label}: {labels:?}"));
    h.draw(160, 45);
    for _ in 0..n {
        h.key(KeyCode::Down);
    }
    h.key(KeyCode::Enter);
}

/// Where `text` stands on the screen.
fn at(h: &mut Harness, text: &str) -> (u16, u16) {
    let screen = h.screen(160, 45);
    let (y, line) = screen.lines().enumerate().find(|(_, l)| l.contains(text)).unwrap_or_else(|| {
        panic!("{text}: {screen}");
    });
    (line[..line.find(text).unwrap()].chars().count() as u16, y as u16)
}

/// The screen line of row `n` of the grid.
fn row(h: &mut Harness, n: usize) -> u16 {
    h.screen(160, 45);
    h.app.tab().grid.row_y(n).expect("on screen")
}

/// The rows of the grid marked to be deleted.
fn deleted(h: &Harness) -> Vec<usize> {
    let Results::Rows(rs) = &h.app.tab().results else { panic!("rows") };
    (0..rs.rows.len()).filter(|r| rs.edit.batch.deleted(*r)).collect()
}

/// A list: how it stands with its first line selected, where its line `n` is, the entry that loses something,
/// and what that entry was about.
struct List {
    name: &'static str,
    open: fn() -> Harness,
    line: fn(&mut Harness, usize) -> (u16, u16),
    entry: &'static str,
    about: fn(&mut Harness) -> String,
    lines: &'static [&'static str],
}

const LISTS: &[List] = &[
    List {
        name: "connections of the explorer",
        open: || {
            let mut h = Harness::launched(
                &sample_config(None),
                Lang::En,
                std::sync::Arc::new(datarig_core::secret::MemoryStore::new()),
                datarig_tui::app::Startup::Normal,
            );
            h.explore("local-pg");
            h
        },
        line: |h, n| at(h, ["local-pg", "-replica", "v6"][n]),
        entry: "Delete connection",
        about: |h| {
            // The question stands in its dialog, over the list.
            let screen = h.screen(160, 45);
            let from = screen.find("Delete").expect("a question");
            let text = &screen[from..];
            let found = ["local-pg", "-replica", "v6"].iter().filter(|n| text.contains(&format!("{n}\u{201d}")));
            found.map(|n| n.to_string()).collect::<Vec<_>>().join(" ")
        },
        lines: &["local-pg", "-replica", "v6"],
    },
    List {
        name: "tabs",
        open: || {
            let mut h = Harness::connected(Lang::En);
            h.ctrl('t');
            h.ctrl('t');
            h
        },
        line: |h, n| {
            h.draw(160, 45);
            let hit = h.app.tab_hits().into_iter().find(|t| t.2 == TabHit::Tab(n)).expect("the tab");
            (hit.0 + 1, h.app.layout.tab_bar.y)
        },
        entry: "Close tab",
        about: |h| {
            let bar = h.screen(160, 45).lines().next().unwrap().to_string();
            ["console 1", "console 2", "console 3"].iter().find(|n| !bar.contains(**n)).unwrap().to_string()
        },
        lines: &["console 1", "console 2", "console 3"],
    },
    List {
        name: "cells of the results",
        open: || flows_edit_rows::ready(Lang::En),
        line: |h, n| {
            let y = row(h, n);
            (h.app.tab().grid.hit_cols[1].0 + 2, y)
        },
        entry: "Delete row",
        about: |h| format!("{:?}", deleted(h)),
        lines: &["[0]", "[1]", "[2]"],
    },
    List {
        name: "row numbers of the results",
        open: || flows_edit_rows::ready(Lang::En),
        line: |h, n| {
            let y = row(h, n);
            (h.app.tab().grid.gutter_x.0, y)
        },
        entry: "Delete row",
        about: |h| format!("{:?}", deleted(h)),
        lines: &["[0]", "[1]", "[2]"],
    },
    List {
        name: "right of the last column of the results",
        open: || flows_edit_rows::ready(Lang::En),
        line: |h, n| {
            let y = row(h, n);
            (h.app.tab().grid.hit_cols.iter().map(|c| c.1).max().unwrap() + 3, y)
        },
        entry: "Delete row",
        about: |h| format!("{:?}", deleted(h)),
        lines: &["[0]", "[1]", "[2]"],
    },
    List {
        name: "sessions of the monitor",
        open: || flows_monitor::pg_selected(3907),
        line: |h, n| at(h, ["3907", "4211", "4302"][n]),
        entry: "End session",
        about: ended,
        lines: &["3907", "4211", "4302"],
    },
];

/// The session that `y` ends, which the question names.
fn ended(h: &mut Harness) -> String {
    let screen = h.screen(160, 45);
    h.sent();
    h.keys("y");
    let sent = h.sent().into_iter().find_map(|c| match c {
        DbCommand::MonitorAction { target, .. } => Some(target.key.id.to_string()),
        _ => None,
    });
    let id = sent.expect("sent");
    assert!(screen.contains(&format!("Session {id}:")), "the question names it: {screen}");
    id
}

#[test]
fn an_entry_that_loses_something_is_about_the_line_under_the_pointer() {
    let mut wrong = Vec::new();
    for l in LISTS {
        for (n, expected) in l.lines.iter().enumerate() {
            let mut h = (l.open)();
            let xy = (l.line)(&mut h, n);
            right(&mut h, xy);
            h.type_text(l.entry);
            h.key(KeyCode::Enter);
            let about = (l.about)(&mut h);
            if about != *expected {
                wrong.push(format!("{}: {expected} clicked, {about} meant", l.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The rows selected whole, or a range of cells, stay when the click is on one of them: the menu is for all.
#[test]
fn a_right_click_on_a_selected_row_number_keeps_the_rows() {
    let mut h = flows_edit_rows::ready(Lang::En);
    let (first, second, third) = (row(&mut h, 0), row(&mut h, 1), row(&mut h, 2));
    let x = h.app.tab().grid.gutter_x.0;
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, first);
    h.mouse(MouseEventKind::Drag(MouseButton::Left), x, second);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, second);
    right(&mut h, (x, first));
    h.type_text("Delete row");
    h.key(KeyCode::Enter);
    assert_eq!(deleted(&h), [0, 1], "both");
    right(&mut h, (x, third));
    h.type_text("Delete row");
    h.key(KeyCode::Enter);
    assert_eq!(deleted(&h), [0, 1, 2], "the one clicked, and the others as they were");
}

/// Below the last row there is no row: the menu offers nothing that would act on the one selected, and keeps what
/// concerns the result. On a column's header nothing that edits the row selected either.
#[test]
fn a_right_click_on_no_row_offers_nothing_for_a_row() {
    let acts_on_a_row = [
        "Edit",
        "Set NULL",
        "Set DEFAULT",
        "Duplicate row",
        "Delete row",
        "Paste copied cells",
        "Copy cell",
        "Copy row",
        "Copy selection",
        "Copy selection ▸",
    ];
    let mut h = flows_edit_rows::ready(Lang::En);
    h.keys("j");
    let y = row(&mut h, 1);
    let on_row = (h.app.tab().grid.hit_cols[1].0 + 2, y);
    right(&mut h, on_row);
    let labels = h.menu_labels();
    assert!(labels.iter().any(|l| l == "Delete row") && labels.iter().any(|l| l == "Duplicate row"), "{labels:?}");
    h.key(KeyCode::Esc);
    let below = (on_row.0, row(&mut h, 2) + 2);
    right(&mut h, below);
    let labels = h.menu_labels();
    let wrong: Vec<&String> = labels.iter().filter(|l| acts_on_a_row.contains(&l.as_str())).collect();
    assert!(wrong.is_empty(), "{wrong:?} of {labels:?}");
    assert!(labels.iter().any(|l| l == "New row") && labels.iter().any(|l| l.starts_with("Export")), "{labels:?}");
    assert_eq!(h.app.tab().grid.row, 1, "the selection stays");
    h.key(KeyCode::Esc);
    let header = (on_row.0, h.app.tab().grid.header_y);
    right(&mut h, header);
    let labels = h.menu_labels();
    let edits = ["Edit", "Set NULL", "Duplicate row", "Delete row"];
    assert!(!labels.iter().any(|l| edits.contains(&l.as_str())), "{labels:?}");
}

/// Order 5 selected in the grid, and below it the preview of its items: lines 1 to 3, products 301 to 303.
fn preview() -> Harness {
    let mut h = flows_follow_key::orders(Some("7"), 0);
    h.draw(160, 45);
    h.keys("K");
    h.key(KeyCode::Enter);
    flows_peek::peeks(&mut h);
    flows_peek::items(&mut h, 3, false);
    h
}

fn preview_open(h: &Harness) -> bool {
    h.app.tab().peek.is_some()
}

/// In the preview of a linked row the menu is for the row clicked there: it copies that one, and nothing in it
/// changes a row, not even one found by typing. The preview stays open.
#[test]
fn a_right_click_in_the_preview_is_for_its_own_row() {
    let mut h = preview();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    for product in ["303", "302"] {
        let spot = at(&mut h, product);
        right(&mut h, spot);
        let labels = h.menu_labels();
        let edits = ["Edit", "Set NULL", "Duplicate row", "Delete row", "New row", "Apply changes"];
        assert!(!labels.iter().any(|l| edits.contains(&l.as_str())), "{labels:?}");
        if product == "302" {
            insta::assert_snapshot!("preview_menu_en_120x40", h.draw(120, 40).backend());
        }
        pick(&mut h, "Copy cell");
        assert_eq!(clip.last().as_deref(), Some(product));
        right(&mut h, spot);
        pick(&mut h, "Copy row");
        assert!(clip.last().is_some_and(|t| t.contains(product)), "{:?}", clip.last());
        assert!(preview_open(&h) && h.app.tab().grid.row == 0, "both stay");
    }
    // Right of the last column: the row there.
    let (_, y) = at(&mut h, "301");
    let far = h.app.layout.results.right() - 3;
    right(&mut h, (far, y));
    pick(&mut h, "Copy row");
    assert!(clip.last().is_some_and(|t| t.contains("301")), "{:?}", clip.last());
    // The search of the menu knows every action: one that changes a row is refused here.
    let spot = at(&mut h, "302");
    right(&mut h, spot);
    h.type_text("delete row");
    h.draw(160, 45);
    h.key(KeyCode::Enter);
    assert!(deleted(&h).is_empty(), "nothing behind it is marked");
}

/// The rows of the preview open in a tab from the menu too, also where no row is under the pointer. Outside of it
/// the preview closes, and the menu is the one of the grid.
#[test]
fn the_preview_menu_opens_its_rows_and_ends_at_its_edge() {
    let mut h = preview();
    let (x, y) = at(&mut h, "303");
    let area = h.app.tab().peek.as_ref().unwrap().area;
    right(&mut h, (x, area.bottom() - 1));
    let labels = h.menu_labels();
    assert!(!labels.iter().any(|l| l.starts_with("Copy")), "{labels:?}");
    h.key(KeyCode::Esc);
    assert!(preview_open(&h));
    let tabs = h.app.tabs.len();
    right(&mut h, (x, y));
    pick(&mut h, "Go to the referencing rows");
    assert_eq!(h.app.tabs.len(), tabs + 1, "a table tab with them");

    let mut h = preview();
    let y = row(&mut h, 0);
    right(&mut h, (x, y));
    assert!(!preview_open(&h));
    assert!(h.menu_labels().iter().any(|l| l == "Delete row"), "{:?}", h.menu_labels());
}

/// While its rows are read there is none to copy. The menu stays good when they come.
#[test]
fn the_preview_menu_while_its_rows_are_read() {
    let mut h = preview();
    h.keys("r");
    h.draw(160, 45);
    let area = h.app.tab().peek.as_ref().expect("open").area;
    right(&mut h, (area.x + 5, area.y + 1));
    let labels = h.menu_labels();
    assert!(!labels.iter().any(|l| l.starts_with("Copy")), "{labels:?}");
    flows_peek::items(&mut h, 2, false);
    let tabs = h.app.tabs.len();
    pick(&mut h, "Go to the referencing rows");
    assert_eq!(h.app.tabs.len(), tabs + 1, "a table tab with them");
}
