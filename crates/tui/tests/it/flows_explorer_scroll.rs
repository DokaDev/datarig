//! The explorer scrolled through a long list: what the pointer and the menus act on is the row
//! drawn there.

use crate::common;

use common::*;
use datarig_core::config::IconsSetting;
use datarig_core::driver::{DbEvent, SchemaObjects};
use datarig_i18n::Lang;
use datarig_tui::app::hover::PointerOn;
use datarig_tui::app::overlay::OverlayKind;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};

/// Open the schema `shop`, with 60 tables and 3 views; the explorer has the focus.
fn open_shop(h: &mut Harness) {
    h.goto("shop");
    h.keys("l");
    let objects = SchemaObjects {
        tables: (0..60).map(|i| format!("item_{i:02}")).collect(),
        views: (0..3).map(|i| format!("view_{i}")).collect(),
        ..Default::default()
    };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
}

/// Connected `local-pg`, the explorer focused, `shop` open and selected, drawn at `w` x `hh`.
fn long_list(w: u16, hh: u16) -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.app.icons = IconsSetting::Off;
    h.key(KeyCode::BackTab);
    open_shop(&mut h);
    h.draw(w, hh);
    h
}

/// `s` with one space for every run of them.
fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The explorer's line under the cursor, as [`drawn`] has it.
fn selected(h: &mut Harness) -> String {
    squeeze(&h.explorer_line())
}

/// The explorer's lines as drawn, without its border, each run of spaces as one.
fn drawn(h: &mut Harness, w: u16, hh: u16) -> Vec<String> {
    let t = h.draw(w, hh);
    let area = h.app.explorer.area;
    let buf = t.backend().buffer();
    (area.y..area.bottom())
        .map(|y| squeeze(&(area.x..area.right()).map(|x| buf[(x, y)].symbol()).collect::<String>()))
        .collect()
}

/// The screen line that shows `text`.
fn line_of(h: &mut Harness, w: u16, hh: u16, text: &str) -> u16 {
    let lines = drawn(h, w, hh);
    let at = lines.iter().position(|l| l == text).unwrap_or_else(|| panic!("no {text:?} in {lines:?}"));
    h.app.explorer.area.y + at as u16
}

fn wheel(h: &mut Harness, w: u16, hh: u16, kind: MouseEventKind, times: usize) {
    for _ in 0..times {
        let area = h.app.explorer.area;
        h.mouse(kind, area.x + 2, area.y + area.height / 2);
        h.draw(w, hh);
    }
}

fn click(h: &mut Harness, x: u16, y: u16) {
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
}

#[test]
fn the_pointer_acts_on_the_row_drawn_under_it_in_a_scrolled_list() {
    for (w, hh) in [(120, 40), (80, 24)] {
        let mut h = long_list(w, hh);
        wheel(&mut h, w, hh, MouseEventKind::ScrollDown, 8);
        let x = h.app.explorer.area.x + 10;
        let y = line_of(&mut h, w, hh, "▸ item_30");
        // Its arrow, under the pointer, is lit.
        h.mouse(MouseEventKind::Moved, x, y);
        assert_eq!(h.app.pointer_on, Some(PointerOn::Arrow(x, y)), "{w}x{hh}");
        click(&mut h, x + 4, y);
        assert_eq!(selected(&mut h), "▸ item_30", "{w}x{hh}: a click");
        let y = line_of(&mut h, w, hh, "▸ item_32");
        h.mouse(MouseEventKind::Down(MouseButton::Right), x + 4, y);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu));
        assert_eq!(selected(&mut h), "▸ item_32", "{w}x{hh}: a right click");
    }
}

#[test]
fn the_keyboards_menu_opens_at_the_selected_row_or_the_end_nearest_to_it() {
    let (w, hh) = (120, 40);
    let mut h = long_list(w, hh);
    h.goto("item_40");
    let y = line_of(&mut h, w, hh, "▸ item_40");
    let menu = |h: &mut Harness| {
        h.key_mod(KeyCode::F(10), KeyModifiers::SHIFT);
        let at = h.app.overlays.menu().expect("a menu").at.1;
        h.key(KeyCode::Esc);
        at
    };
    assert_eq!(menu(&mut h), y);
    // The wheel takes the row off the screen, above and below it.
    let area = h.app.explorer.area;
    wheel(&mut h, w, hh, MouseEventKind::ScrollUp, 30);
    assert_eq!(menu(&mut h), area.bottom() - 1);
}

/// The four rows `long_list` is in, as their own rows read.
const PARENTS: [&str; 4] = ["▾ ● local-pg", "▾ datarig default", "▾ shop", "▾ Tables"];

fn rule(line: &str) -> bool {
    !line.is_empty() && line.chars().all(|c| c == '─')
}

/// `long_list` scrolled on by `notches` of the wheel.
fn scrolled(w: u16, hh: u16, notches: usize) -> Harness {
    let mut h = long_list(w, hh);
    wheel(&mut h, w, hh, MouseEventKind::ScrollDown, notches);
    h
}

/// Where `name` starts on the path line (the second line of the list).
fn on_path(h: &mut Harness, name: &str) -> (u16, u16) {
    let lines = drawn(h, 80, 24);
    let at = lines[1].find(name).unwrap_or_else(|| panic!("no {name:?} in {:?}", lines[1]));
    let area = h.app.explorer.area;
    (area.x + lines[1][..at].chars().count() as u16, area.y + 1)
}

#[test]
fn the_rows_a_scrolled_list_is_in_stay_on_top_with_a_rule_under_them() {
    let mut h = long_list(120, 40);
    let at_rest = drawn(&mut h, 120, 40);
    assert!(!at_rest.iter().any(|l| rule(l)), "nothing scrolled away, nothing pinned: {at_rest:?}");
    wheel(&mut h, 120, 40, MouseEventKind::ScrollDown, 4);
    let lines = drawn(&mut h, 120, 40);
    assert!(lines[0].starts_with('＋'), "{lines:?}");
    assert_eq!(lines[1..5], PARENTS, "{lines:?}");
    assert!(rule(&lines[5]), "{lines:?}");
    assert!(lines[6].starts_with("▸ item_"), "{lines:?}");
    // Each of them once.
    for p in PARENTS {
        assert_eq!(lines.iter().filter(|l| *l == p).count(), 1, "{p}: {lines:?}");
    }
    // Past the tables, the group is the views'.
    h.app.explorer.detached = false;
    h.goto("view_2");
    h.keys("j");
    let lines = drawn(&mut h, 120, 40);
    assert!(lines.contains(&"▸ view_2".to_string()), "{lines:?}");
}

#[test]
fn a_short_list_names_them_on_one_line() {
    // 29 lines are enough for a line each, 28 are not.
    let mut h = scrolled(120, 29, 6);
    assert_eq!(drawn(&mut h, 120, 29)[1..5], PARENTS);
    let lines = drawn(&mut h, 120, 28);
    assert_eq!(lines[1], "local-pg › datarig › shop");
    assert!(lines[2].starts_with("▸ item_"), "{lines:?}");
    // A narrower one leaves out the middle.
    let lines = drawn(&mut h, 80, 24);
    assert_eq!(lines[1], "local-pg › … › shop");
    // Opening the filter's line takes a line and changes neither form.
    let mut h = scrolled(120, 29, 6);
    h.keys("/");
    assert!(drawn(&mut h, 120, 29).iter().any(|l| rule(l)));
}

#[test]
fn an_open_table_is_pinned_instead_of_its_group() {
    use datarig_core::driver::structure::{ColumnFill, RelationKind, StructureColumn, TableStructure};
    let mut h = long_list(120, 40);
    h.goto("item_03");
    h.keys("l");
    let mut s = TableStructure::new(RelationKind::Table);
    s.columns = (0..50)
        .map(|i| StructureColumn {
            name: format!("col_{i:02}"),
            type_name: "int".into(),
            not_null: false,
            default: None,
            fill: ColumnFill::Default,
            enum_labels: Vec::new(),
            collation: None,
            invisible: false,
            base_type: None,
            money: None,
            unpadded: false,
            inherited_default: None,
            reads: Default::default(),
        })
        .collect();
    h.db(DbEvent::Structure { schema: "shop".into(), table: "item_03".into(), result: Ok(Box::new(s)) });
    h.goto("Columns");
    h.keys("l");
    h.goto("col_45");
    let lines = drawn(&mut h, 120, 40);
    assert_eq!(lines[1..4], PARENTS[..3], "{lines:?}");
    assert_eq!(lines[4], "▾ item_03", "{lines:?}");
    assert!(rule(&lines[5]) && lines[6].starts_with("col_"), "{lines:?}");
    assert_eq!(drawn(&mut h, 120, 28)[1], "local-pg › … › item_03");
}

#[test]
fn a_click_on_a_pinned_row_selects_it_and_scrolls_to_it() {
    for (k, parent) in PARENTS.into_iter().enumerate() {
        // On its name and on its arrow alike: the arrow closes nothing from there.
        for x in [k as u16 * 2 + 2, k as u16 * 2 + 6] {
            let mut h = scrolled(120, 40, 8);
            let rows = h.rows();
            let area = h.app.explorer.area;
            click(&mut h, area.x + x, area.y + 1 + k as u16);
            assert_eq!(selected(&mut h), parent);
            assert_eq!(h.rows(), rows, "{parent}: nothing opened or closed");
            let lines = drawn(&mut h, 120, 40);
            let own = lines.iter().position(|l| l == parent).expect(parent);
            let under = lines.iter().position(|l| rule(l)).map_or(0, |r| r + 1);
            assert!(own >= under, "{parent} itself, below the pinned rows: {lines:?}");
            // The second click of a double click: the list moved, it acts on nothing.
            click(&mut h, area.x + x, area.y + 1 + k as u16);
            assert_eq!((selected(&mut h), h.rows()), (parent.to_string(), rows));
        }
    }
    // The rule is no row.
    let mut h = scrolled(120, 40, 8);
    let before = (h.explorer_line(), drawn(&mut h, 120, 40));
    let area = h.app.explorer.area;
    click(&mut h, area.x + 4, area.y + 5);
    assert_eq!((h.explorer_line(), drawn(&mut h, 120, 40)), before);
}

#[test]
fn a_click_on_a_name_of_the_path_selects_its_row() {
    for (name, row) in [("local-pg", PARENTS[0]), ("shop", PARENTS[2])] {
        let mut h = scrolled(80, 24, 8);
        let (x, y) = on_path(&mut h, name);
        click(&mut h, x + 1, y);
        assert_eq!(selected(&mut h), row);
        assert!(drawn(&mut h, 80, 24)[1..].iter().any(|l| l.starts_with(row.trim_end_matches(" default"))));
    }
    // Neither the part left out nor a separator is a name.
    let mut h = scrolled(80, 24, 8);
    let before = h.explorer_line();
    for (part, off) in [("…", 0), (" › ", 1)] {
        let (x, y) = on_path(&mut h, part);
        click(&mut h, x + off, y);
        h.mouse(MouseEventKind::Down(MouseButton::Right), x + off, y);
        assert_eq!((h.explorer_line(), h.overlay_kind()), (before.clone(), None), "{part:?}");
    }
}

/// The cells of line `y` from `x`, `n` of them, are lit as a hovered arrow is.
fn lit(h: &mut Harness, (w, hh): (u16, u16), (x, y): (u16, u16), n: u16) -> bool {
    use ratatui::style::Modifier;
    let t = h.draw(w, hh);
    let buf = t.backend().buffer();
    (x..x + n)
        .all(|x| buf[(x, y)].fg == datarig_tui::theme::DARK.accent && buf[(x, y)].modifier.contains(Modifier::BOLD))
}

#[test]
fn a_pinned_row_is_lit_under_the_pointer() {
    let mut h = scrolled(120, 40, 8);
    let area = h.app.explorer.area;
    // The database: the schema is the selected row, which keeps its own colours.
    let database = (area.x + 6, area.y + 2);
    assert!(!lit(&mut h, (120, 40), database, 4));
    h.mouse(MouseEventKind::Moved, database.0, database.1);
    assert!(lit(&mut h, (120, 40), database, 4), "the whole row");
    // The same row again: no frame. The rule: nothing lit.
    h.mouse(MouseEventKind::Moved, database.0 + 1, database.1);
    assert!(h.app.take_idle_event());
    h.mouse(MouseEventKind::Moved, database.0, area.y + 5);
    assert!(!lit(&mut h, (120, 40), database, 4));
    // Scrolled back to the top under a resting pointer, nothing stays lit.
    h.mouse(MouseEventKind::Moved, database.0, database.1);
    wheel(&mut h, 120, 40, MouseEventKind::ScrollUp, 10);
    assert_eq!(h.app.pointer_on, None);
    // A name of the path line, alone.
    let mut h = scrolled(80, 24, 8);
    let (first, last) = (on_path(&mut h, "local-pg"), on_path(&mut h, "shop"));
    h.mouse(MouseEventKind::Moved, first.0, first.1);
    assert!(lit(&mut h, (80, 24), first, 8) && !lit(&mut h, (80, 24), last, 4));
}

#[test]
fn the_menus_of_a_pinned_row() {
    // The pointer's: the row under it, selected; none on the rule.
    let mut h = scrolled(120, 40, 8);
    let area = h.app.explorer.area;
    h.mouse(MouseEventKind::Down(MouseButton::Right), area.x + 8, area.y + 5);
    assert_eq!(h.overlay_kind(), None, "the rule");
    h.mouse(MouseEventKind::Down(MouseButton::Right), area.x + 8, area.y + 3);
    assert_eq!(selected(&mut h), PARENTS[2]);
    assert_eq!(h.app.overlays.menu().expect("a menu").at, (area.x + 8, area.y + 3));
    h.key(KeyCode::Esc);
    let mut h = scrolled(80, 24, 8);
    let (x, y) = on_path(&mut h, "shop");
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!((selected(&mut h), h.overlay_kind()), (PARENTS[2].to_string(), Some(OverlayKind::ContextMenu)));
    // The keyboard's: next to the selected row where it is drawn, here pinned.
    for (w, hh, line) in [(120, 40, 3), (80, 24, 1)] {
        let mut h = long_list(w, hh);
        assert_eq!(selected(&mut h), PARENTS[2], "the cursor is on the schema");
        wheel(&mut h, w, hh, MouseEventKind::ScrollDown, 8);
        h.key_mod(KeyCode::F(10), KeyModifiers::SHIFT);
        assert_eq!(h.app.overlays.menu().expect("a menu").at.1, h.app.explorer.area.y + line, "{w}x{hh}");
    }
}

#[test]
fn the_selected_row_is_never_hidden_under_the_pinned_ones() {
    for (w, hh) in [(120, 40), (80, 24)] {
        let mut h = long_list(w, hh);
        let shown = |h: &mut Harness| {
            // The row's line: on the selection's background, below the pinned ones.
            let t = h.draw(w, hh);
            let area = h.app.explorer.area;
            let buf = t.backend().buffer();
            let bg = datarig_tui::theme::DARK.selection.bg.unwrap();
            let on: Vec<u16> = (area.y..area.bottom()).filter(|y| buf[(area.x, *y)].bg == bg).collect();
            let lines = drawn(h, w, hh);
            let own = selected(h).chars().take(8).collect::<String>();
            assert_eq!(on.len(), 1, "{w}x{hh} {own}: {lines:?}");
            let at = usize::from(on[0] - area.y);
            assert!(lines[at].starts_with(&own), "{w}x{hh} {own}: {lines:?}");
            let under = lines.iter().position(|l| rule(l) || l.contains(" › ")).unwrap_or(0);
            assert!(at == 0 || at > under, "{w}x{hh} {own}: {lines:?}");
        };
        let n = h.rows().len();
        h.keys("gg");
        for key in ["j", "k"] {
            for _ in 0..n {
                h.keys(key);
                shown(&mut h);
            }
        }
        h.keys("G");
        shown(&mut h);
        // From far down the list to the group itself (`h`).
        h.keys("gg");
        h.goto("item_50");
        h.keys("h");
        assert_eq!(selected(&mut h), PARENTS[3]);
        shown(&mut h);
    }
}

#[test]
fn gg_goes_back_to_the_top_of_the_list() {
    for (w, hh) in [(120, 40), (80, 24)] {
        let mut h = long_list(w, hh);
        h.keys("gg");
        let top = drawn(&mut h, w, hh);
        h.keys("G");
        assert_ne!(drawn(&mut h, w, hh), top);
        h.keys("gg");
        assert_eq!(drawn(&mut h, w, hh), top, "{w}x{hh}");
        // A click on the first row selects it, and the list stays.
        wheel(&mut h, w, hh, MouseEventKind::ScrollDown, 6);
        let scrolled = drawn(&mut h, w, hh);
        let area = h.app.explorer.area;
        click(&mut h, area.x + 6, area.y);
        assert_eq!(h.app.explorer_selected(), 0);
        assert_eq!(drawn(&mut h, w, hh), scrolled, "{w}x{hh}");
    }
}

#[test]
fn the_filters_matches_have_their_parents_on_top_too() {
    for (w, hh) in [(120, 40), (80, 24)] {
        let mut h = scrolled(w, hh, 8);
        h.keys("/item");
        let lines = drawn(&mut h, w, hh);
        assert_eq!(selected(&mut h), "▸ item_00", "the first match, as without pinned rows");
        assert!(lines.contains(&"▸ item_00".to_string()), "{lines:?}");
        h.key(KeyCode::Enter);
        h.keys("G");
        let lines = drawn(&mut h, w, hh);
        assert!(lines.contains(&"▸ item_59".to_string()), "{lines:?}");
        match hh {
            40 => assert_eq!(lines[1..5], PARENTS, "{lines:?}"),
            _ => assert_eq!(lines[1], "local-pg › … › shop", "{lines:?}"),
        }
        let area = h.app.explorer.area;
        let text = h.screen(w, hh);
        assert!(text.lines().nth(usize::from(area.y - 1)).unwrap().contains("/ item"), "the filter above them");
        h.key(KeyCode::Esc);
        assert!(h.rows().iter().any(|r| r.trim() == "view_0"), "the tree as it was");
    }
}

#[test]
fn other_sections_have_their_parents_on_top() {
    use datarig_core::config::Config;
    use datarig_core::profile::ConnectionConfig;
    let connections = (0..60)
        .map(|i| {
            let mut c = ConnectionConfig::test_db();
            c.id = datarig_core::profile::ProfileId::new();
            c.name = format!("branch-{i:02}");
            c.folder = Some("field/north".into());
            c
        })
        .collect();
    let mut h = Harness::with_config(&Config { connections, ..Config::default() }, Lang::En);
    h.app.icons = IconsSetting::Off;
    h.draw(120, 40);
    h.app.explorer.detached = true;
    h.keys("gg");
    for f in ["field", "north"] {
        let open = h.rows().iter().any(|r| r.contains("branch-00"));
        if !open {
            h.goto(f);
            h.keys("l");
        }
    }
    h.draw(120, 40);
    wheel(&mut h, 120, 40, MouseEventKind::ScrollDown, 5);
    let lines = drawn(&mut h, 120, 40);
    assert_eq!(lines[1..4], ["▾ Connections 60", "▾ field", "▾ north"], "{lines:?}");
    assert!(rule(&lines[4]) && lines[5].contains("branch-"), "{lines:?}");
    assert_eq!(drawn(&mut h, 80, 24)[1], "Conne…ions › … › north");
}

/// Where a level ends its pinned lines go all at once: the wheel gets past there both ways.
#[test]
fn the_wheel_goes_back_up_over_the_end_of_a_long_list() {
    use datarig_core::config::Config;
    use datarig_core::profile::{ConnectionConfig, ProfileId};
    let mut connections = vec![ConnectionConfig::test_db()];
    connections.extend((0..50).map(|i| {
        let mut c = ConnectionConfig::test_db();
        c.id = ProfileId::new();
        c.name = format!("other-{i:02}");
        c
    }));
    for (w, hh) in [(120, 40), (80, 24)] {
        let cfg = Config { connections: connections.clone(), ..Config::default() };
        let mut h = Harness::connected_with(&cfg, Lang::En);
        h.app.icons = IconsSetting::Off;
        h.key(KeyCode::BackTab);
        open_shop(&mut h);
        let top = drawn(&mut h, w, hh);
        for kind in [MouseEventKind::ScrollDown, MouseEventKind::ScrollUp] {
            loop {
                let before = drawn(&mut h, w, hh);
                let there = match kind {
                    MouseEventKind::ScrollDown => before.iter().any(|l| l.contains("other-49")),
                    _ => before == top,
                };
                if there {
                    break;
                }
                wheel(&mut h, w, hh, kind, 1);
                assert_ne!(drawn(&mut h, w, hh), before, "{w}x{hh}: {kind:?} is stuck");
            }
        }
    }
}

#[test]
fn pinned_parents_screens() {
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        for (w, hh) in [(120, 40), (80, 24)] {
            let mut h = Harness::connected(lang);
            h.app.icons = IconsSetting::Off;
            h.key(KeyCode::BackTab);
            open_shop(&mut h);
            h.draw(w, hh);
            wheel(&mut h, w, hh, MouseEventKind::ScrollDown, 6);
            let tag = match lang {
                Lang::En => "en",
                Lang::Ko => "ko",
                Lang::Ja => "ja",
            };
            assert_screen!(format!("explorer_pinned_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
        }
    }
}
