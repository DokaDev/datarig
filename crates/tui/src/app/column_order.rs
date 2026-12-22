//! The order a grid shows its columns in, changed by the user: a view of the result only. The
//! query, its rows and what an edit writes stay as they are ([`crate::widgets::grid::ColOrder`]).
//! A table tab's is kept with its hidden columns ([`super::table_view`]), a console's as long as
//! its result.

use super::*;
use crate::widgets::grid::{ColMove, ColOrder};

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
