use super::*;

/// A grid laid out as columns of `widths` (each `"│ " + w + " "`) in a view `view` characters
/// wide right of a gutter that ends at column 4, scrolled `x_off`, the cursor on `col`.
fn laid_out(widths: &[usize], view: u16, x_off: usize, col: usize) -> GridState {
    let mut g = GridState { x_off, col, view_w: view, gutter_x: (0, 4), ..GridState::default() };
    let mut end = 0;
    for w in widths {
        g.col_x.push(end);
        end += w + 3;
    }
    g.col_x.push(end);
    g
}

#[test]
fn the_view_stops_at_the_columns_ends() {
    // 3 columns of 12: 36 characters in a view of 20.
    let mut g = laid_out(&[9, 9, 9], 20, 0, 0);
    assert_eq!(g.x_max(), 16);
    g.scroll(0, -4, 0);
    assert_eq!(g.x_off, 0);
    g.scroll(0, 100, 0);
    assert_eq!(g.x_off, 16);
    // Every column fits: no scrolling at all.
    let mut g = laid_out(&[4, 4], 40, 0, 0);
    assert_eq!(g.x_max(), 0);
    g.scroll(0, 4, 0);
    assert_eq!(g.x_off, 0);
    // No room at all: the row's whole length.
    let g = laid_out(&[9, 9], 0, 0, 0);
    assert_eq!(g.x_max(), 24);
}

#[test]
fn follow_moves_the_view_as_little_as_it_takes() {
    // Whole on screen: nothing moves.
    let mut g = laid_out(&[9, 9, 9], 20, 4, 1);
    g.follow();
    assert_eq!(g.x_off, 4);
    // Cut on the right: up to its end.
    let mut g = laid_out(&[9, 9, 9], 20, 4, 2);
    g.follow();
    assert_eq!(g.x_off, 36 - 20);
    // Cut on the left: from its start.
    let mut g = laid_out(&[9, 9, 9], 20, 16, 0);
    g.follow();
    assert_eq!(g.x_off, 0);
    // Wider than the view: from its start, unless it fills the view already.
    let mut g = laid_out(&[9, 37, 9], 20, 0, 1);
    g.follow();
    assert_eq!(g.x_off, 12);
    let mut g = laid_out(&[9, 37, 9], 20, 24, 1);
    g.follow();
    assert_eq!(g.x_off, 24, "the view is inside the column: it stays");
    let mut g = laid_out(&[9, 37, 9], 20, 40, 1);
    g.follow();
    assert_eq!(g.x_off, 12, "partly shown: from its start");
    // A view of no width: the column's start.
    let mut g = laid_out(&[9, 9], 0, 0, 1);
    g.follow();
    assert_eq!(g.x_off, 12);
}

#[test]
fn a_drag_past_an_edge_steps_four_characters_and_never_snaps_back() {
    // Right edge: the view moves four, the cursor on the last column whole on screen.
    let mut g = laid_out(&[9, 9, 9], 20, 0, 0);
    assert_eq!(g.drag_edge(30), Some(1));
    assert_eq!(g.x_off, 4);
    assert_eq!(g.drag_edge(10), None, "within the view");
    // Left edge (over the gutter): back four, the first column whole on screen.
    assert_eq!(g.drag_edge(2), Some(0));
    assert_eq!(g.x_off, 0);
    // Across a column wider than the view: the cursor on it, the view from its start, then four
    // characters an event where the drag puts it (it fills the view), never back.
    let mut g = laid_out(&[9, 37, 9], 20, 0, 0);
    let drag = |g: &mut GridState| {
        g.col = g.drag_edge(30).unwrap();
        g.follow();
    };
    drag(&mut g);
    assert_eq!((g.col, g.x_off), (1, 12));
    for step in 1..=5 {
        drag(&mut g);
        assert_eq!((g.col, g.x_off), (1, 12 + 4 * step), "step {step}");
    }
    // Past it: the next column, up to its end.
    drag(&mut g);
    assert_eq!((g.col, g.x_off), (2, g.x_max()));
    // A wide last column at the end: the view stays at its end, never flips back.
    let mut g = laid_out(&[9, 37], 20, 0, 0);
    for _ in 0..20 {
        drag(&mut g);
    }
    assert_eq!((g.col, g.x_off), (1, g.x_max()));
    drag(&mut g);
    assert_eq!(g.x_off, g.x_max());
}

/// A row with a cell an Apply is refused for is `!` whatever else it is; else its kind.
#[test]
fn a_row_an_apply_is_refused_for_is_marked_first() {
    for (new, deleted, changed) in [(true, false, false), (false, false, true), (false, true, true)] {
        assert_eq!(row_mark(true, new, deleted, changed), Some("!"), "{new} {deleted} {changed}");
    }
    assert_eq!(row_mark(false, true, false, false), Some("+"));
    assert_eq!(row_mark(false, false, true, true), Some("-"));
    assert_eq!(row_mark(false, false, false, true), Some("~"));
    assert_eq!(row_mark(false, false, false, false), None);
}

/// A grid of 20 data lines from line 10, scrolled to row 4, with a peek of `height` lines below
/// row `after` laid out as a render lays it out.
fn with_gap(after: usize, height: u16) -> GridState {
    let mut g =
        GridState { top: 4, data_y: 10, page_rows: 20 - height as usize, gutter_x: (0, 4), ..GridState::default() };
    g.hit_cols = vec![(4, 10, 0), (10, 20, 1)];
    g.gap = Some(Gap { after, body: GapBody::Rows(1), y: 10 + (after - 4) as u16 + 1, height });
    g
}

#[test]
fn rows_below_a_peek_are_found_past_its_lines() {
    let g = with_gap(6, 5);
    // Rows 4..=6 on lines 10..=12, the peek on 13..=17, row 7 on 18.
    assert_eq!(g.row_at(9), None, "the headers");
    assert_eq!(g.row_at(12), Some(6));
    for y in 13..18 {
        assert_eq!(g.row_at(y), None, "the peek's line {y}");
        assert_eq!(g.cell_at(12, y, 100), None);
        assert_eq!(g.gutter_row(1, y, 100), None);
    }
    assert_eq!(g.row_at(18), Some(7));
    assert_eq!(g.row_y(6), Some(12));
    assert_eq!(g.row_y(7), Some(18));
    assert_eq!(g.row_y(3), None, "above the view");
    assert_eq!(g.row_y(4 + 15), None, "past the rows drawn");
    assert_eq!(g.cell_at(12, 18, 100), Some((7, 1)));
    assert_eq!(g.cell_rect(7, 1, 100).map(|r| r.y), Some(18));
    assert_eq!(g.gutter_row(1, 18, 100), Some(7));
    // A drag over the peek stays on the row it is below.
    assert_eq!(g.drag_target(12, 15, 100, 2).0, 6);
    let mut g = g;
    assert!(!g.click(12, 14, 100), "a click on the peek is not the grid's");
    assert!(g.click(12, 19, 100));
    assert_eq!((g.row, g.col), (8, 1));
}

#[test]
fn without_a_peek_lines_are_rows() {
    let mut g = with_gap(6, 5);
    g.gap = None;
    g.page_rows = 20;
    assert_eq!(g.row_at(13), Some(7));
    assert_eq!(g.row_y(7), Some(13));
}

#[test]
fn a_peek_shows_at_most_eight_rows_and_half_the_lines() {
    assert_eq!(peek_rows(12, 33), 8);
    assert_eq!(peek_rows(12, 17), 8);
    assert_eq!(peek_rows(12, 15), 7);
    assert_eq!(peek_rows(3, 33), 3);
    assert_eq!(peek_rows(0, 33), 1);
    assert_eq!(peek_rows(5, PEEK_MIN_LINES), 1, "the cursor's row and one line more stay");
    assert_eq!(Gap::new(0, GapBody::Rows(12)).height_in(33), 12);
    assert_eq!(Gap::new(0, GapBody::Text(5)).height_in(33), 5);
}
