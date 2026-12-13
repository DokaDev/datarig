//! The pointer over a peek (#934) lights its cells as it does the grid's, and the inspector's
//! entries with them: on the peek's own rows, never on the outer ones, and gone with them.

use crate::common;
use crate::flows_follow_key::orders;
use crate::flows_peek::{ada, items, many_orders};

use common::*;
use datarig_tui::app::DetailTab;
use ratatui::crossterm::event::{KeyCode, MouseEventKind};
use ratatui::layout::Rect;

const W: u16 = 160;
const H: u16 = 45;

/// What is on the hover's background: cells of the peek, cells of the outer grid (row, column)
/// and entries of the inspector (their index from the list's first).
#[derive(Debug, Default, PartialEq, Eq)]
struct Lit {
    peek: Vec<(usize, usize)>,
    outer: Vec<(usize, usize)>,
    entries: Vec<u16>,
}

fn lit(h: &mut Harness) -> Lit {
    let screen = h.draw(W, H);
    let buf = screen.backend().buffer();
    let hover = datarig_tui::theme::DARK.hover.bg;
    let on = |r: Rect| Some(buf[(r.x, r.y)].bg) == hover;
    let cells = |g: &datarig_tui::widgets::grid::GridState, len: usize| {
        let all = (0..len).flat_map(|r| g.hit_cols.iter().map(move |c| (r, c.2)));
        all.filter(|&(r, c)| g.cell_rect(r, c, len).is_some_and(on)).collect::<Vec<_>>()
    };
    let t = h.app.tab();
    let datarig_tui::app::Results::Rows(rs) = &t.results else { panic!("rows") };
    let l = h.app.layout.detail_list;
    Lit {
        peek: t.peek.as_deref().and_then(|p| Some(cells(&p.grid, p.rows()?.rows.len()))).unwrap_or_default(),
        outer: cells(&t.grid, rs.rows.len()),
        entries: (0..l.height).filter(|&i| on(Rect::new(l.x + 1, l.y + i, 1, 1))).collect(),
    }
}

/// Where the peek's cell (row, column) is on screen.
fn cell(h: &Harness, row: usize, col: usize) -> (u16, u16) {
    let p = h.app.tab().peek.as_deref().expect("a peek");
    let r = p.grid.cell_rect(row, col, p.rows().expect("rows").rows.len()).expect("on screen");
    (r.x, r.y)
}

/// Move the pointer there; whether the frame changes.
fn move_to(h: &mut Harness, (x, y): (u16, u16)) -> bool {
    h.mouse(MouseEventKind::Moved, x, y);
    !h.app.take_idle_event()
}

/// The peek of order 5's twelve items, its cursor on the first cell.
fn peek_of_items() -> Harness {
    let mut h = orders(Some("7"), 0);
    h.draw(W, H);
    h.keys("K");
    h.key(KeyCode::Enter);
    items(&mut h, 12, false);
    h.draw(W, H);
    h
}

/// A cell of the peek under the pointer is lit, the cursor's is not, and moving within it
/// changes nothing; its title and bottom lines light nothing.
#[test]
fn a_cell_of_the_peek_lights_under_the_pointer() {
    let mut h = peek_of_items();
    assert_eq!(lit(&mut h), Lit::default());
    let at = cell(&h, 2, 1);
    assert!(move_to(&mut h, at), "a new frame");
    assert_eq!(lit(&mut h), Lit { peek: vec![(2, 1)], ..Lit::default() });
    assert!(!move_to(&mut h, (at.0 + 1, at.1)), "the same cell");
    let cursor = cell(&h, 0, 0);
    move_to(&mut h, cursor);
    assert_eq!(lit(&mut h).peek, [], "the cursor's cell");
    let area = h.app.tab().peek.as_ref().unwrap().area;
    for y in [area.y, area.y + area.height - 1] {
        move_to(&mut h, at);
        move_to(&mut h, (at.0, y));
        assert_eq!(lit(&mut h), Lit::default(), "line {y}");
    }
    // The outer grid's rows light as before.
    let g = &h.app.tab().grid;
    let outer = g.cell_rect(1, 1, 2).expect("the outer row below the peek");
    move_to(&mut h, (outer.x, outer.y));
    assert_eq!(lit(&mut h), Lit { outer: vec![(1, 1)], ..Lit::default() });
}

/// The inspector shows the peek's row: its entry of the hovered cell is lit, an entry under the
/// pointer lights the peek's cell; the outer grid, whose row has the same number, lights neither.
#[test]
fn the_peek_and_the_inspector_light_each_other() {
    let mut h = peek_of_items();
    assert_eq!(h.app.detail.tab, DetailTab::Row);
    let at = cell(&h, 0, 2);
    move_to(&mut h, at);
    assert_eq!(lit(&mut h), Lit { peek: vec![(0, 2)], entries: vec![2], ..Lit::default() });
    let l = h.app.layout.detail_list;
    move_to(&mut h, (l.x + 1, l.y + 1));
    assert_eq!(lit(&mut h), Lit { peek: vec![(0, 1)], entries: vec![1], ..Lit::default() });
    // The entry of the peek's cursor, whatever the outer cursor's column.
    move_to(&mut h, (l.x + 1, l.y));
    assert_eq!(lit(&mut h), Lit::default());
    h.keys("l");
    h.draw(W, H);
    move_to(&mut h, (l.x + 1, l.y));
    assert_eq!(lit(&mut h), Lit { peek: vec![(0, 0)], entries: vec![0], ..Lit::default() });
    // An outer cell of the row with the number of the peek's: no entry.
    let outer = h.app.tab().grid.cell_rect(0, 2, 2).expect("on screen");
    move_to(&mut h, (outer.x, outer.y));
    assert_eq!(lit(&mut h), Lit { outer: vec![(0, 2)], ..Lit::default() });
}

/// Scrolled (the wheel, a key), read again or closed, what was under the pointer is not there
/// any more: nothing stays lit until the pointer moves.
#[test]
fn the_hover_goes_when_the_peeks_rows_move_or_go() {
    let mut h = peek_of_items();
    let at = cell(&h, 4, 1);
    move_to(&mut h, at);
    h.mouse(MouseEventKind::ScrollDown, at.0, at.1);
    assert_eq!(lit(&mut h), Lit::default(), "the wheel");
    move_to(&mut h, at);
    assert_ne!(lit(&mut h).peek, [(4, 1)]);
    assert_eq!(lit(&mut h).peek.len(), 1, "the row scrolled there");
    h.keys("G");
    assert_eq!(lit(&mut h), Lit::default(), "a key that scrolls");
    move_to(&mut h, at);
    assert_eq!(lit(&mut h).peek.len(), 1);
    h.keys("r");
    assert_eq!(lit(&mut h), Lit::default(), "reading");
    items(&mut h, 12, false);
    assert_eq!(lit(&mut h), Lit::default(), "other rows");
    move_to(&mut h, at);
    assert_eq!(lit(&mut h).peek.len(), 1);
    h.key(KeyCode::Esc);
    assert!(h.app.tab().peek.is_none());
    assert_eq!(lit(&mut h), Lit::default(), "closed");
}

/// Opening a peek moves the rows below the cursor's down, and closing it moves them back: the
/// outer cell lit under a resting pointer is not under it any more.
#[test]
fn an_outer_hover_goes_when_a_peek_opens_or_closes() {
    let mut h = many_orders(40, 3, 1);
    h.draw(W, H);
    let below = h.app.tab().grid.cell_rect(6, 2, 40).expect("on screen");
    move_to(&mut h, (below.x, below.y));
    assert_eq!(lit(&mut h).outer, [(6, 2)]);
    h.keys("K");
    assert_eq!(lit(&mut h), Lit::default(), "opened");
    ada(&mut h);
    h.draw(W, H);
    let below = h.app.tab().grid.cell_rect(6, 2, 40).expect("on screen");
    move_to(&mut h, (below.x, below.y));
    assert_eq!(lit(&mut h).outer, [(6, 2)]);
    h.key(KeyCode::Esc);
    assert_eq!(lit(&mut h), Lit::default(), "closed");
}

/// A copy under the pointer's hover flashes, then the hover is there as before.
#[test]
fn a_flash_fades_back_to_the_hover() {
    use datarig_tui::app::yank_flash::{FADE, HOLD};
    let mut h = peek_of_items();
    FakeClipboard::attach(&mut h, false, &[]);
    let at = cell(&h, 0, 1);
    move_to(&mut h, at);
    h.keys("Y");
    assert_eq!(lit(&mut h).peek, [], "the flash covers it");
    h.advance(HOLD + FADE);
    assert_eq!(lit(&mut h).peek, [(0, 1)]);
}
