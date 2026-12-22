//! The order a grid shows its columns in, changed by the user: a view of the result only. The
//! query, its rows and what an edit writes stay as they are ([`crate::widgets::grid::ColOrder`]).
//! A table tab's is kept with its hidden columns ([`super::table_view`]), a console's as long as
//! its result.

use super::column_popup::HeaderPress;
use super::tabs::ResultView;
use super::*;
use crate::widgets::grid::{ColMove, ColOrder, Shape};

/// The columns selected whole, held by the header of one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColsDrag {
    /// The grid pressed: its tab, its result, the columns it showed.
    tab: TabId,
    result: u64,
    vis_rev: u64,
    /// The column whose header was pressed.
    col: usize,
    /// On a table tab, what the press would have armed: its release is that click.
    press: Option<HeaderPress>,
    /// The pointer left the header pressed: the columns move.
    lifted: bool,
    /// The pointer's column of the screen (`None`: off the results). Where they go is asked of the
    /// grid as it is laid out then ([`App::columns_drop`]): the view scrolls under the pointer.
    at: Option<u16>,
}

impl App {
    /// `<`, `>`, `g <`, `g >`: the cursor's column, or the columns selected whole, moved on screen.
    /// Nothing at the edge it moves towards.
    pub(super) fn move_columns(&mut self, to: ColMove) {
        self.reorder_columns(|g, ncols| g.move_cols(to, ncols));
    }

    /// `Space r R`: the columns in the query's order again.
    pub(super) fn reset_columns(&mut self) {
        if !self.reorder_columns(|g, _| g.set_order(ColOrder::default())) {
            self.forget_unseen_order(self.tab().id);
            self.flash(Notice::new(Label::ResultsQueryOrder, Level::Info));
        }
    }

    /// A press at (x, y) on the header of one of the columns selected whole: they are held by it
    /// ([`Drag::Columns`]), still selected. `false` anywhere else.
    pub(super) fn columns_press(&mut self, x: u16, y: u16) -> bool {
        let t = self.tab();
        let Results::Rows(rs) = &t.results else { return false };
        let g = &t.grid;
        let Some(col) = g.header_col(x, y).filter(|_| g.sort_zone_col(x, y).is_none()) else { return false };
        let (total, ncols) = (rs.rows.len(), rs.columns.len());
        let selected = g.shape == Shape::Cols
            && t.exec.view == ResultView::Rows
            && g.selection(total, ncols).is_some_and(|(_, cols)| cols.contains(col));
        if !selected {
            return false;
        }
        let (tab, result, vis_rev) = (t.id, rs.id, g.vis_rev);
        let press = self.header_press_at(x, y);
        let d = ColsDrag { tab, result, vis_rev, col, press, lifted: false, at: None };
        self.pointer.drag = Some(Drag::Columns(d));
        true
    }

    /// The grid `d` holds columns of is still the one shown, as it was.
    fn columns_held(&self, d: &ColsDrag) -> bool {
        if self.modal_open() || self.tabs.is_empty() || self.focus != Focus::Results {
            return false;
        }
        let t = self.tab();
        let same = matches!(&t.results, Results::Rows(rs) if rs.id == d.result);
        same && t.id == d.tab && t.exec.view == ResultView::Rows && t.grid.vis_rev == d.vis_rev
    }

    /// The pointer moved to (x, y) with columns held: past the grid's left or right edge, off the
    /// results too, the view scrolls that way.
    pub(super) fn columns_drag_to(&mut self, d: ColsDrag, x: u16, y: u16) {
        self.columns_drag_at(d, x, y);
        let area = self.layout.results;
        if let Some(Drag::Columns(d)) = self.pointer.drag
            && d.lifted
            && (area.y..area.y + area.height).contains(&y)
        {
            self.tab_mut().grid.scroll_towards(x);
        }
    }

    /// Columns held by `d` over (x, y).
    fn columns_drag_at(&mut self, mut d: ColsDrag, x: u16, y: u16) {
        self.pointer.drag = None;
        if !self.columns_held(&d) {
            return;
        }
        let on = self.layout.results.contains(ratatui::layout::Position::new(x, y));
        d.lifted |= self.tab().grid.header_col(x, y) != Some(d.col);
        d.at = on.then_some(x);
        self.pointer.drag = Some(Drag::Columns(d));
    }

    /// Where the columns held by `d` go when let go now, in the grid as drawn last (`None`:
    /// nowhere, off the results).
    fn columns_drop(&self, d: &ColsDrag) -> Option<ColMove> {
        self.tab().grid.drop_at(d.at?)
    }

    /// The button released at (x, y) with columns held by `d`: they go where they were shown to
    /// go; let go on the header pressed it is a click: the column's popup on a table tab, that
    /// column alone selected on a console.
    pub(super) fn columns_release(&mut self, mut d: ColsDrag, x: u16, y: u16) {
        self.columns_drag_at(d, x, y);
        match self.pointer.drag.take() {
            Some(Drag::Columns(now)) => d = now,
            _ => return,
        }
        match (d.lifted, d.press) {
            (true, _) => {
                if let Some(to) = self.columns_drop(&d) {
                    self.move_columns(to);
                }
            }
            (false, Some(p)) => self.header_release(p, x, y),
            (false, None) => {
                let g = &mut self.tab_mut().grid;
                let to = (g.row, d.col);
                g.select_whole(Shape::Cols, to, false);
            }
        }
    }

    /// `Esc` with columns held: they stay where they are, selected. `false`: none were moving.
    pub(super) fn cancel_columns_drag(&mut self) -> bool {
        let Some(Drag::Columns(d)) = self.pointer.drag else { return false };
        self.pointer.drag = None;
        d.lifted && self.columns_held(&d)
    }

    /// The columns held are let go where they are once the grid is no longer as it was.
    pub(super) fn columns_drag_settle(&mut self) {
        if let Some(Drag::Columns(d)) = self.pointer.drag
            && !self.columns_held(&d)
        {
            self.pointer.drag = None;
        }
    }

    /// Where on screen the columns held would go in: the line drawn there. `None` when they are
    /// not moving, or would stay.
    pub(crate) fn columns_drop_x(&self) -> Option<u16> {
        let Some(Drag::Columns(d)) = &self.pointer.drag else { return None };
        if !d.lifted || !self.columns_held(d) {
            return None;
        }
        let Results::Rows(rs) = &self.tab().results else { return None };
        self.tab().grid.drop_x(self.columns_drop(d)?, rs.columns.len())
    }

    /// Change the order of the active tab's shown result with `change` (whether it changed): the
    /// search that is on looks again in the new order, and a selection dropped with it takes its
    /// notice along.
    fn reorder_columns(&mut self, change: impl FnOnce(&mut GridState, usize) -> bool) -> bool {
        let t = self.tabs.active_mut();
        let Results::Rows(rs) = &t.results else { return false };
        if !change(&mut t.grid, rs.columns.len()) {
            return false;
        }
        let (id, selecting) = (t.id, t.grid.anchor.is_some());
        if !selecting {
            self.selecting_done();
        }
        self.grid_search_columns_changed(id);
        self.keep_order(id);
        true
    }
}
