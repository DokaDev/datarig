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

/// The explorer's lines as drawn, its border and the spaces around them cut off.
fn drawn(h: &mut Harness, w: u16, hh: u16) -> Vec<String> {
    let t = h.draw(w, hh);
    let area = h.app.explorer.area;
    let buf = t.backend().buffer();
    (area.y..area.bottom())
        .map(|y| (area.x..area.right()).map(|x| buf[(x, y)].symbol()).collect::<String>().trim().to_string())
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
        assert_eq!(h.explorer_line().trim(), "▸ item_30", "{w}x{hh}: a click");
        let y = line_of(&mut h, w, hh, "▸ item_32");
        h.mouse(MouseEventKind::Down(MouseButton::Right), x + 4, y);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu));
        assert_eq!(h.explorer_line().trim(), "▸ item_32", "{w}x{hh}: a right click");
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
