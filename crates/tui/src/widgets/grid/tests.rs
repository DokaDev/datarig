use super::*;

/// A grid laid out as columns of `widths` (each `"│ " + w + " "`) in a view `view` characters
/// wide right of a gutter that ends at column 4, scrolled `x_off`, the cursor on `col`.
fn laid_out(widths: &[usize], view: u16, x_off: usize, col: usize) -> GridState {
    let mut g = GridState { x_off, col, view_w: view, gutter_x: (0, 4), ..GridState::default() };
    for w in widths {
        g.col_at.push((g.row_w, g.row_w + w + 3));
        g.row_w += w + 3;
    }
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

/// Result columns of every kind a cell is shown as, a foreign key and text, and what the grid
/// draws of them.
mod kinds {
    use super::*;
    use crate::app::edit::{Applied, Invalids, RowAt};
    use crate::theme::{DARK, TERMINAL, Theme};
    use datarig_core::driver::ValueKind;
    use ratatui::style::Color;
    use std::sync::Arc;

    const NUMBER: usize = 0;
    const DATE: usize = 1;
    const BOOL: usize = 2;
    const JSON: usize = 3;
    const TEXT: usize = 4;
    const KEY: usize = 5;
    const COLUMNS: usize = 6;

    /// Six rows, the third one all NULL.
    fn result() -> ResultSet {
        let column = |n: &str, t: &str, k| ColumnMeta::new(n.into(), t.into(), k, None);
        let columns = vec![
            column("total", "numeric", ValueKind::Decimal),
            column("day", "date", ValueKind::Date),
            column("paid", "bool", ValueKind::Bool),
            column("doc", "jsonb", ValueKind::Json),
            column("name", "text", ValueKind::Text),
            column("user_id", "int8", ValueKind::Integer),
        ];
        let row = |r: usize| {
            let v =
                [format!("{r}9"), format!("2026-12-0{}", r + 1), "true".into(), "{}".into(), "Ada".into(), "42".into()];
            v.into_iter().map(|v| (r != 2).then_some(v)).collect()
        };
        ResultSet::in_memory(columns, (0..6).map(row).collect(), false, "NULL")
    }

    /// The first character of each cell's text: its style as drawn (`kinds` on or off).
    fn drawn(rs: &mut ResultSet, st: &mut GridState, th: &Theme, look: Look) -> Vec<Vec<ratatui::buffer::Cell>> {
        let _theme = theme::scope(Arc::new(th.clone()));
        let area = Rect::new(0, 0, 100, 12);
        let mut buf = Buffer::empty(area);
        let mut marks = vec![KeyMarks::default(); COLUMNS];
        marks[KEY].fk = true;
        render(rs, st, area, &mut buf, &I18n::new(datarig_i18n::Lang::En), true, Look { marks: &marks, ..look });
        let total = rs.rows.len();
        (0..total + st.new_rows)
            .map(|r| {
                (0..COLUMNS)
                    .map(|c| {
                        let at = st.cell_rect(r, c, total).unwrap();
                        let x = (at.x..at.right()).find(|&x| buf[(x, at.y)].symbol() != " ").unwrap();
                        buf[(x, at.y)].clone()
                    })
                    .collect()
            })
            .collect()
    }

    fn fg(cells: &[ratatui::buffer::Cell]) -> Vec<Color> {
        cells.iter().map(|c| c.fg).collect()
    }

    fn of(s: Style) -> Color {
        s.fg.unwrap()
    }

    /// The text colours of a row of values as read.
    fn by_kind(th: &Theme) -> Vec<Color> {
        vec![of(th.cell_number), of(th.cell_date), of(th.cell_bool), of(th.cell_structured), th.fg, th.link]
    }

    #[test]
    fn values_are_coloured_by_their_kind_and_text_null_and_keys_keep_theirs() {
        let mut st = GridState { row: 5, ..GridState::default() };
        let on = drawn(&mut result(), &mut st, &DARK, Look { kinds: true, ..Look::default() });
        assert_eq!(fg(&on[0]), by_kind(&DARK));
        assert_eq!(fg(&on[1]), by_kind(&DARK), "on an alternate row");
        assert_eq!(fg(&on[2]), [DARK.null_fg; COLUMNS], "NULL is of no kind");
        assert_eq!(fg(&on[5]), by_kind(&DARK), "on the cursor's row and cell");
        let off = drawn(&mut result(), &mut st, &DARK, Look::default());
        let plain = [DARK.fg, DARK.fg, DARK.fg, DARK.fg, DARK.fg, DARK.link];
        assert_eq!(fg(&off[0]), plain, "off: as text");
        // Only the text's colour differs.
        for (a, b) in on.iter().flatten().zip(off.iter().flatten()) {
            assert_eq!((a.symbol(), a.bg, a.modifier), (b.symbol(), b.bg, b.modifier));
        }
    }

    /// A `TINYINT(1)` holding 2 is the number it is.
    #[test]
    fn a_value_is_told_by_what_it_holds_where_its_column_says_so() {
        let bool_column = ColumnMeta {
            cells: datarig_core::driver::CellRule::ZeroOne,
            ..ColumnMeta::new("b".into(), "tinyint(1)".into(), ValueKind::Integer, None)
        };
        let rows = ["1", "2", "0"].map(|v| vec![Some(v.to_string())]).to_vec();
        let rs = ResultSet::in_memory(vec![bool_column], rows, false, "NULL");
        let kinds: Vec<CellKind> = ["1", "2", "0"].iter().enumerate().map(|(r, v)| rs.cell_kind(r, 0, v)).collect();
        assert_eq!(kinds, [CellKind::Boolean, CellKind::Number, CellKind::Boolean]);
        assert_eq!(rs.cell_kind(0, 9, "1"), CellKind::Plain, "no such column");
    }

    /// Every edit keeps its look, whatever the column holds: the same with the colours on and
    /// off, so a pending change is never lost among coloured values.
    #[test]
    fn an_edited_value_looks_the_same_with_the_colours_on_and_off() {
        let mut rs = result();
        let read = |_: usize| vec![None; COLUMNS];
        let text = Value::Text("7".into());
        let every: Vec<(usize, usize)> = (0..COLUMNS).map(|c| (0, c)).collect();
        rs.edit.batch.set(&every, &text, read);
        rs.edit.batch.delete(&[1], read);
        let id = rs.edit.batch.add(usize::MAX, None, vec![text.clone(); COLUMNS]);
        // A change refused, and a refused value of the new row.
        rs.edit.batch.set(&[(3, NUMBER), (3, DATE)], &Value::Text("no".into()), read);
        let refused = [(RowAt::Read(3), NUMBER), (RowAt::Read(3), DATE), (RowAt::New(id), JSON)];
        let invalid = Invalids {
            revision: rs.edit.batch.revision(),
            cells: refused.into_iter().map(|at| (at, "why".to_string())).collect(),
            set: Default::default(),
            no_default: Default::default(),
            not_shown: Default::default(),
        };
        // Written by an Apply, and a value the table changed of itself.
        let mut applied = Applied::default();
        applied.set.insert(4, (0..COLUMNS).map(|c| (c, text.clone())).collect());
        applied.written.extend([(4, NUMBER), (4, DATE), (4, BOOL), (4, JSON)]);
        rs.edit.applied = Some(Box::new(applied));
        let mut st = GridState { row: 5, col: TEXT, ..GridState::default() };
        for th in [&DARK, &TERMINAL] {
            let look = Look { invalid: Some(&invalid), ..Look::default() };
            let on = drawn(&mut rs, &mut st, th, Look { kinds: true, ..look });
            let off = drawn(&mut rs, &mut st, th, look);
            for (r, what) in [(0, "changed"), (1, "to be deleted"), (6, "a new row")] {
                assert_eq!(on[r], off[r], "{what}");
            }
            assert_eq!(on[3][..=DATE], off[3][..=DATE], "refused");
            assert_eq!(on[4][..=JSON], off[4][..=JSON], "written by an Apply");
        }
        let on = drawn(&mut rs, &mut st, &DARK, Look { kinds: true, invalid: Some(&invalid), ..Look::default() });
        assert_eq!(fg(&on[0]), [of(DARK.edit_changed); COLUMNS]);
        assert_eq!(fg(&on[1]), [of(DARK.edit_deleted); COLUMNS]);
        assert_eq!(fg(&on[3])[..=DATE], [of(DARK.edit_invalid); 2]);
        assert_eq!(fg(&on[3])[BOOL..], by_kind(&DARK)[BOOL..], "the rest of a changed row is as read");
        assert_eq!(fg(&on[4])[..=JSON], [of(DARK.edit_applied); 4]);
        assert_eq!((on[6][NUMBER].fg, on[6][JSON].fg), (of(DARK.edit_inserted), of(DARK.edit_invalid)));
    }

    /// What is drawn over a value with a text colour of its own takes the kind's dimness away, and
    /// only that: a row to be deleted, dim itself, keeps its look.
    #[test]
    fn a_text_colour_over_a_value_as_read_is_not_dim() {
        let mut rs = result();
        rs.edit.batch.delete(&[1], |_| vec![None; COLUMNS]);
        rs.edit.batch.set(&[(3, JSON)], &Value::Text("[]".into()), |_| vec![None; COLUMNS]);
        let own = Style::new().fg(Color::Black).bg(Color::Magenta);
        assert_eq!(rs.over_kind(0, JSON, own), own.remove_modifier(Modifier::DIM));
        for (row, what) in [(1, "to be deleted"), (3, "changed"), (6, "a new row")] {
            assert_eq!(rs.over_kind(row, JSON, own), own, "{what}");
        }
        let back = Style::new().bg(Color::Magenta);
        assert_eq!(rs.over_kind(0, JSON, back), back, "a background only: the value keeps its look");
    }

    /// The terminal theme's cursor is a reversed block and its range only a text colour: both are
    /// the same over every kind. A range of a theme with backgrounds keeps the kinds.
    #[test]
    fn the_cursor_and_a_range_show_over_every_kind() {
        let on = Look { kinds: true, ..Look::default() };
        for col in [NUMBER, DATE, BOOL, JSON, TEXT] {
            let mut st = GridState { row: 0, col, ..GridState::default() };
            let cells = drawn(&mut result(), &mut st, &TERMINAL, on);
            let cursor = &cells[0][col];
            assert_eq!((cursor.fg, cursor.modifier), (Color::Reset, Modifier::REVERSED), "column {col}");
        }
        let mut st = GridState { row: 1, col: JSON, anchor: Some((0, NUMBER)), ..GridState::default() };
        let cells = drawn(&mut result(), &mut st, &TERMINAL, on);
        for (c, cell) in cells[0][..=JSON].iter().enumerate() {
            assert_eq!((cell.fg, cell.modifier), (of(TERMINAL.range), Modifier::BOLD), "column {c} of the range");
        }
        assert_eq!(cells[3][NUMBER].fg, of(TERMINAL.cell_number), "outside it");
        let mut st = GridState { row: 1, col: JSON, anchor: Some((0, NUMBER)), ..GridState::default() };
        let cells = drawn(&mut result(), &mut st, &DARK, on);
        assert_eq!(fg(&cells[0]), by_kind(&DARK));
        assert_eq!(Some(cells[0][NUMBER].bg), DARK.range.bg);
    }
}

/// The order of the columns on screen ([`ColOrder`]).
mod order {
    use super::*;
    use datarig_core::driver::ValueKind;
    use datarig_i18n::Lang;

    /// Numbers that look random, the same ones each time.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as usize) % n
        }

        fn order(&mut self, n: usize) -> ColOrder {
            let mut at: Vec<usize> = (0..n).collect();
            for i in (1..n).rev() {
                at.swap(i, self.below(i + 1));
            }
            ColOrder::new(at).unwrap()
        }
    }

    /// `rows` rows of `n` columns; column `c` is named `c<c>`, its value in row `r` is `r<r>c<c>`.
    fn result(rows: usize, n: usize) -> ResultSet {
        let cols = (0..n).map(|c| ColumnMeta::new(format!("c{c}"), "text".into(), ValueKind::Text, None)).collect();
        let rows = (0..rows).map(|r| (0..n).map(|c| Some(format!("r{r}c{c}"))).collect()).collect();
        ResultSet::in_memory(cols, rows, false, "NULL")
    }

    fn draw(rs: &mut ResultSet, g: &mut GridState, w: u16) -> Buffer {
        let area = Rect::new(0, 0, w, 8);
        let mut buf = Buffer::empty(area);
        render(rs, g, area, &mut buf, &I18n::new(Lang::En), true, Look::default());
        buf
    }

    fn text(buf: &Buffer, y: u16, from: u16, to: u16) -> String {
        (from..to).map(|x| buf[(x, y)].symbol()).collect()
    }

    fn at(order: &ColOrder, n: usize) -> Vec<usize> {
        order.cols(n).collect()
    }

    #[test]
    fn an_order_holds_each_column_once() {
        for bad in [vec![0, 0], vec![0, 2], vec![1], vec![2, 1, 1]] {
            assert_eq!(ColOrder::new(bad.clone()), None, "{bad:?}");
        }
        assert!(ColOrder::new(vec![0, 1, 2]).unwrap().is_query(), "the query's order is no order of its own");
        let o = ColOrder::new(vec![2, 0, 1]).unwrap();
        assert!(!o.is_query());
        assert_eq!((0..3).map(|c| o.place(c)).collect::<Vec<_>>(), [1, 2, 0]);
        assert_eq!(at(&o, 3), [2, 0, 1]);
        // Of a result with more or fewer columns: still each of its columns once.
        assert_eq!(at(&o, 5), [2, 0, 1, 3, 4]);
        assert_eq!(at(&o, 2), [0, 1]);
    }

    /// In any order, with any columns hidden and any view: the column a click on the screen gives
    /// is the one drawn there (its header, its value), and the columns between two clicks are the
    /// ones selected, marked and taken.
    #[test]
    fn what_a_place_on_screen_gives_is_what_is_drawn_there() {
        let mut dice = Dice(367);
        for round in 0..400 {
            let n = 1 + dice.below(9);
            let mut rs = result(4, n);
            let mut g = GridState::default();
            g.set_order(dice.order(n));
            let mut hidden: Vec<bool> = (0..n).map(|_| dice.below(3) == 0).collect();
            hidden[dice.below(n)] = false;
            g.set_hidden(hidden.clone(), n);
            let shown: Vec<usize> = at(g.order(), n).into_iter().filter(|&c| !hidden[c]).collect();
            g.go_to(dice.below(4), shown[dice.below(shown.len())]);
            let w = [14, 30, 90][dice.below(3)];
            let buf = draw(&mut rs, &mut g, w);
            let hits = g.hit_cols.clone();
            assert!(hits.iter().any(|h| h.2 == g.col), "{round}: the cursor's column is on screen");
            // Side by side on screen, as the shown columns are in the order.
            let drawn: Vec<usize> = hits.iter().map(|h| h.2).collect();
            assert!(shown.windows(drawn.len()).any(|s| s == drawn), "{round}: {drawn:?} of {shown:?}");
            for &(a, b, c) in hits.iter().filter(|h| g.cut_col != Some(h.2) && h.1 - h.0 >= 8) {
                assert_eq!(text(&buf, g.header_y, a + 2, a + 4), format!("c{c}"), "{round}");
                for r in 0..4 {
                    let y = g.data_y + r as u16;
                    assert_eq!(text(&buf, y, a + 2, a + 6), format!("r{r}c{c}"), "{round}");
                    assert_eq!(g.cell_at(b - 1, y, 4), Some((r, c)), "{round}");
                }
                assert_eq!(g.header_col(a + 2, g.header_y), Some(c), "{round}");
            }
            // From one column to another: those between them on screen, whichever came first.
            let (i, j) = (dice.below(shown.len()), dice.below(shown.len()));
            let between = &shown[i.min(j)..=i.max(j)];
            g.shape = [Shape::Cells, Shape::Cols][dice.below(2)];
            g.anchor = Some((0, shown[i]));
            g.go_to(3, shown[j]);
            let (_, cols) = g.selection(4, n).unwrap();
            assert_eq!(g.shown_in(&cols), between, "{round}: what a copy takes");
            assert_eq!(cols.first(), Some(between[0]), "{round}: where a paste starts");
            let buf = draw(&mut rs, &mut g, 90);
            let range = theme::cur().range.bg;
            for &(a, _, c) in &g.hit_cols {
                let marked = Some(buf[(a + 2, g.data_y + 1)].bg) == range;
                assert_eq!(marked, between.contains(&c), "{round}: column {c} marked");
                assert_eq!(g.in_range((1, c), 4, n), between.contains(&c), "{round}: column {c} in range");
            }
        }
    }

    #[test]
    fn the_cursor_moves_as_the_columns_are_on_screen() {
        let mut g = GridState::default();
        g.set_order(ColOrder::new(vec![3, 1, 0, 2]).unwrap());
        g.set_hidden(vec![false, true, false, false], 4);
        assert_eq!((g.first_shown(4), g.last_shown(4)), (Some(3), Some(2)));
        g.go_to(0, 3);
        g.move_col(1, 4);
        assert_eq!(g.col, 0, "the hidden one stepped over");
        g.move_col(1, 4);
        assert_eq!(g.col, 2);
        g.move_col(1, 4);
        assert_eq!(g.col, 2, "the last one");
        g.move_col(-9, 4);
        assert_eq!(g.col, 3);
        // Off a hidden column: the next one right of it on screen.
        assert_eq!(g.nearest_shown(1, 4), Some(0));
        assert_eq!(g.shown_from(0, 4), [0, 2], "a paste there goes right on screen");
    }

    /// `<`, `>`, `g <`, `g >`: past the next column shown, never past an end; the cursor stays on
    /// its column, the result's columns are never touched.
    #[test]
    fn a_column_moves_past_the_shown_ones() {
        let mut g = GridState::default();
        g.set_hidden(vec![false, false, true, false, false], 5);
        g.go_to(0, 1);
        let rev = g.vis_rev;
        assert!(g.move_cols(ColMove::Right, 5));
        assert_eq!((at(g.order(), 5), g.col), (vec![0, 2, 3, 1, 4], 1), "past the hidden one too");
        assert!(g.vis_rev > rev, "what waits on the columns shown no longer holds");
        assert!(g.move_cols(ColMove::Right, 5));
        assert_eq!(at(g.order(), 5), [0, 2, 3, 4, 1]);
        let rev = g.vis_rev;
        assert!(!g.move_cols(ColMove::Right, 5), "at the end");
        assert_eq!(g.vis_rev, rev);
        assert!(g.move_cols(ColMove::First, 5));
        assert_eq!(at(g.order(), 5), [1, 0, 2, 3, 4]);
        assert!(!g.move_cols(ColMove::Left, 5) && !g.move_cols(ColMove::First, 5));
        assert!(g.move_cols(ColMove::Right, 5));
        assert!(g.order().is_query(), "moved back by hand: the query's order again");
        // A selection of cells goes: other columns would be between its ends.
        g.anchor = Some((2, 4));
        assert!(g.move_cols(ColMove::Last, 5));
        assert_eq!((g.anchor, g.col), (None, 1));
    }

    /// The columns selected whole move together, a hidden one between them with them, and stay
    /// selected; whichever end the cursor is on.
    #[test]
    fn the_columns_selected_whole_move_together() {
        for (anchor, cursor) in [(1, 3), (3, 1)] {
            let mut g = GridState::default();
            g.set_hidden(vec![false, false, true, false, false, false], 6);
            g.select_whole(Shape::Cols, (0, anchor), false);
            g.go_to(0, cursor);
            assert!(g.move_cols(ColMove::Right, 6));
            assert_eq!(at(g.order(), 6), [0, 4, 1, 2, 3, 5]);
            assert_eq!((g.anchor, g.col), (Some((0, anchor)), cursor));
            let (_, cols) = g.selection(9, 6).unwrap();
            assert_eq!(cols.iter().collect::<Vec<_>>(), [1, 2, 3]);
            assert!(g.move_cols(ColMove::Left, 6));
            assert!(g.order().is_query());
            assert!(g.move_cols(ColMove::Last, 6));
            assert_eq!(at(g.order(), 6), [0, 4, 5, 1, 2, 3]);
            assert!(!g.move_cols(ColMove::Last, 6) && !g.move_cols(ColMove::Right, 6));
        }
    }

    /// Past an edge of the view a drag goes on to the next column on screen.
    #[test]
    fn a_drag_past_an_edge_goes_on_as_on_screen() {
        let mut rs = result(4, 6);
        let mut g = GridState::default();
        g.set_order(ColOrder::new(vec![5, 3, 1, 0, 2, 4]).unwrap());
        g.go_to(0, 5);
        draw(&mut rs, &mut g, 24);
        let last = g.hit_cols.last().unwrap().2;
        let next = g.shown_after(last, 6).unwrap();
        assert_eq!(g.drag_target(200, g.data_y, 4, 6).1, next);
        let mut seen = vec![g.col];
        for _ in 0..40 {
            g.col = g.drag_edge(60).unwrap();
            if seen.last() != Some(&g.col) {
                seen.push(g.col);
            }
            draw(&mut rs, &mut g, 24);
        }
        let order = at(g.order(), 6);
        let places: Vec<usize> = seen.iter().map(|c| order.iter().position(|o| o == c).unwrap()).collect();
        assert!(places.windows(2).all(|p| p[0] < p[1]), "{seen:?} on screen from left to right");
        assert_eq!(seen.last(), Some(&4), "as far as the last one on screen");
    }
}
