//! A copy in the peek (#934) flashes the cells it took, as one in the grid does: on the peek's own
//! rows wherever they are scrolled, and gone with them.

use crate::common;
use crate::flows_follow_key::orders;
use crate::flows_peek::{ada, items};

use common::*;
use datarig_core::config::{ClipboardSetting, YankFlash};
use datarig_tui::app::peek::PeekState;
use datarig_tui::app::yank_flash::{FADE, FRAME, HOLD, YANK_FLASH};
use ratatui::crossterm::event::{KeyCode, MouseEventKind};
use std::time::Duration;

/// Order 5's peek at user 7, the cursor on its first cell.
fn peek_of_ada() -> Harness {
    let mut h = orders(Some("7"), 1);
    h.draw(120, 40);
    h.keys("K");
    ada(&mut h);
    h.draw(120, 40);
    h
}

/// The cells of the peek's rows drawn on the copy flash's background at 120x40, as (row, column).
fn flashed(h: &mut Harness) -> Vec<(usize, usize)> {
    let screen = h.draw(120, 40);
    let buf = screen.backend().buffer();
    let flash = h.app.theme.yank_flash.bg;
    let Some(p) = h.app.tab().peek.as_deref() else { return Vec::new() };
    let PeekState::Rows(rs) = &p.state else { return Vec::new() };
    let (g, len) = (&p.grid, rs.rows.len());
    let cells = (0..len).flat_map(|r| g.hit_cols.iter().map(move |c| (r, c.2)));
    cells.filter(|&(r, c)| g.cell_rect(r, c, len).is_some_and(|a| Some(buf[(a.x, a.y)].bg) == flash)).collect()
}

/// Whether any cell of the screen is on the copy flash's background.
fn any_flash(h: &mut Harness) -> bool {
    let flash = h.app.theme.yank_flash.bg;
    h.draw(120, 40).backend().buffer().content.iter().any(|c| Some(c.bg) == flash)
}

/// A copy in the peek flashes what it took, as in the grid: `y` the cell, `Y` the row, the
/// selection's copy the cell; at the full colour, then fading, and gone at its end.
#[test]
fn a_copy_in_the_peek_flashes_the_cells_it_took() {
    let mut h = peek_of_ada();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("l");
    assert!(!any_flash(&mut h), "nothing copied yet");
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("ada@example.test"));
    assert_eq!(flashed(&mut h), [(0, 1)], "the cursor's cell");
    h.advance(HOLD + FRAME);
    assert!(h.app.copy_flash_shown().is_some() && flashed(&mut h).is_empty(), "fading");
    h.keys("Y");
    assert_eq!(flashed(&mut h), [(0, 0), (0, 1), (0, 2)], "the row, from the start again");
    h.advance(HOLD + FADE);
    assert!(h.app.copy_flash.is_none() && !any_flash(&mut h), "gone at its end");
    h.keys(" ryt");
    assert_eq!(flashed(&mut h), [(0, 1)], "the selection's copy");
    // In the terminal's own colours it cannot fade: on, then off.
    h.app.theme = std::sync::Arc::new(datarig_tui::theme::TERMINAL);
    h.keys("y");
    h.advance(YANK_FLASH - Duration::from_millis(1));
    assert_eq!(flashed(&mut h), [(0, 1)]);
    h.advance(Duration::from_millis(1));
    assert!(!any_flash(&mut h));
}

/// The flash is on the copied row wherever the peek's own rows are scrolled, in a peek at the
/// rows that reference the outer one too.
#[test]
fn the_flash_follows_the_peeks_rows() {
    let mut h = orders(Some("7"), 0);
    h.draw(120, 40);
    h.keys("K");
    h.key(KeyCode::Enter);
    items(&mut h, 12, false);
    FakeClipboard::attach(&mut h, false, &[]);
    h.draw(120, 40);
    h.keys("G");
    h.draw(120, 40);
    h.keys("y");
    assert_eq!(flashed(&mut h), [(11, 0)], "scrolled to its end");
    // Scrolled so that the row is on another line, then off the peek.
    let top = h.app.tab().peek.as_ref().unwrap().grid.top;
    let area = h.app.tab().peek.as_ref().unwrap().area;
    h.mouse(MouseEventKind::ScrollUp, area.x + 4, area.y + 2);
    h.draw(120, 40);
    let p = h.app.tab().peek.as_ref().unwrap();
    assert!(p.grid.top < top);
    let shown = p.grid.cell_rect(11, 0, 12).is_some();
    assert_eq!(flashed(&mut h), if shown { vec![(11, 0)] } else { vec![] });
    assert!(shown || !any_flash(&mut h), "no other row takes its place");
}

/// The flash goes with the rows it was copied from: the peek read again or closed, and it is
/// never on the outer grid's cells. None with `yank_flash` off, nor for a copy that failed.
#[test]
fn the_flash_goes_with_the_peeks_rows() {
    let mut h = peek_of_ada();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("y");
    assert!(any_flash(&mut h));
    h.keys("r");
    assert!(!any_flash(&mut h), "reading again");
    ada(&mut h);
    assert!(!any_flash(&mut h), "other rows");
    h.keys("y");
    assert!(any_flash(&mut h));
    h.key(KeyCode::Esc);
    assert!(h.app.tab().peek.is_none() && !any_flash(&mut h), "closed");
    // The outer grid's own copy flashes there, and not in a peek opened meanwhile.
    h.keys("yK");
    ada(&mut h);
    assert!(any_flash(&mut h) && flashed(&mut h).is_empty());
    h.advance(HOLD + FADE);
    h.app.prefs.yank_flash = YankFlash::Off;
    h.keys("y");
    assert!(clip.last().is_some() && !any_flash(&mut h), "off");
    h.app.prefs.yank_flash = YankFlash::On;
    h.app.prefs.clipboard = ClipboardSetting::System;
    FakeClipboard::attach(&mut h, true, &[]);
    h.keys("y");
    assert!(!any_flash(&mut h), "nothing was copied");
    h.app.prefs.clipboard = ClipboardSetting::Osc52;
    h.app.take_terminal_output();
    h.keys("y");
    assert_eq!(h.app.take_terminal_output().len(), 1, "sent through the terminal");
    assert!(any_flash(&mut h));
}
