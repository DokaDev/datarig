//! Which row each screen line of the explorer's list shows. The renderer, the clicks, the hover
//! and the menus all ask here, so they always agree.

use super::Row;

/// What a screen line of the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// The row of this index.
    Row(usize),
    /// Nothing: the rows end above it.
    Blank,
}

/// The list as laid out in some lines: the first row on the first one, the others scrolled below.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The scroll position, within the list.
    pub scroll: usize,
    rows: usize,
    height: usize,
}

impl View {
    /// `rows` scrolled by `scroll` (clamped) in `height` lines.
    pub fn of(rows: &[Row], scroll: usize, height: usize) -> Self {
        Self { scroll: scroll.min(rows.len().saturating_sub(height)), rows: rows.len(), height }
    }

    /// As [`View::of`], scrolled on by the least that shows row `sel`.
    pub fn showing(rows: &[Row], sel: usize, scroll: usize, height: usize) -> Self {
        let view = Self::of(rows, scroll, height);
        if sel == 0 || height < 2 || view.line_of(sel).is_some() {
            return view;
        }
        let to = if sel <= view.scroll { sel - 1 } else { sel + 1 - height };
        Self::of(rows, to, height)
    }

    /// What line `at` (from the top of the list) shows.
    pub fn line(&self, at: usize) -> Line {
        let row = if at == 0 { 0 } else { at + self.scroll };
        if row < self.rows && at < self.height { Line::Row(row) } else { Line::Blank }
    }

    /// The line that shows row `row`, if one does.
    pub fn line_of(&self, row: usize) -> Option<usize> {
        let at = if row == 0 { 0 } else { row.checked_sub(self.scroll).filter(|at| *at > 0)? };
        (at < self.height && row < self.rows).then_some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::explorer::RowKind;

    fn rows(n: usize) -> Vec<Row> {
        (0..n).map(|i| Row::new(RowKind::Script(i.to_string()), 0)).collect()
    }

    #[test]
    fn a_line_and_its_row_agree_at_every_scroll_position() {
        for n in 1..14 {
            let rows = rows(n);
            for height in 1..16 {
                for scroll in 0..16 {
                    let v = View::of(&rows, scroll, height);
                    assert_eq!(v.line(0), Line::Row(0), "the first row stays");
                    let shown: Vec<usize> = (0..height).filter(|at| matches!(v.line(*at), Line::Row(_))).collect();
                    assert_eq!(shown.len(), n.min(height), "no line is left blank while there are rows");
                    for at in shown {
                        let Line::Row(i) = v.line(at) else { unreachable!() };
                        assert_eq!(v.line_of(i), Some(at));
                    }
                    assert_eq!((0..n).filter(|i| v.line_of(*i).is_some()).count(), n.min(height));
                }
            }
        }
    }

    #[test]
    fn the_selected_row_is_shown_with_the_least_move() {
        let rows = rows(20);
        // Already shown: nothing moves.
        assert_eq!(View::showing(&rows, 5, 3, 6).scroll, 3);
        assert_eq!(View::showing(&rows, 0, 3, 6).scroll, 3, "the first row is always shown");
        // Above and below: it becomes the first or the last scrolled line.
        assert_eq!(View::showing(&rows, 2, 3, 6).line_of(2), Some(1));
        assert_eq!(View::showing(&rows, 12, 3, 6).line_of(12), Some(5));
    }
}
