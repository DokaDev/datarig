//! The pointer over the workspace's small clickable targets (no dialog open): the explorer
//! rows' arrows and its pinned rows, the document tab bar's tabs, their `×` and scroll marks, the
//! result tab strip, the paging arrows, the parts of a table tab's query bar, the Plan tab's view
//! names, the entries of the inspector's Row tab, the cells of the grid and of a peek below its
//! row, and the Relations view's cards and lines. The one under the pointer is drawn highlighted
//! (an inspector entry and the cell of its column in the row it shows, the grid's or the peek's,
//! light each other; a card or a line of the Relations view lights its relations; a hover never
//! moves the selection or the focus); it is found in what the last frame drew (the same hits a
//! click uses), and a frame that lays those targets out differently drops it, so no highlight is
//! left on something else.

use super::*;
use crate::widgets::tabbar::TabHit;
use ratatui::layout::Position;

/// A small clickable target of the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerOn {
    /// The arrow of an explorer row: the screen cell its `▸` is drawn on.
    Arrow(u16, u16),
    /// A pinned row of the explorer, on its line or by its name on the path line: the screen line
    /// and the row's index.
    Pinned(u16, usize),
    /// A tab of the document tab bar, its `×` or a scroll mark.
    Tab(TabHit),
    /// A result tab of the strip: its statement (`None`: the Messages or Plan view).
    Strip(Option<tabs::ResultKey>, tabs::ResultView),
    /// The results' previous and next page arrows.
    PagePrev,
    PageNext,
    /// A part of a table tab's query bar.
    Bar(super::qbar::BarHit),
    /// A view's name on the Plan tab's first line.
    PlanView(super::plan::PlanView),
    /// A kind or a column choice on the Chart tab's first lines.
    Chart(super::chart::ChartHit),
    /// A column of the inspector's Row tab (not the selected one).
    Detail(usize),
    /// A cell of the grid (row, column), not the selected one.
    Cell(usize, usize),
    /// A cell of the peek below the grid's row (its row and column), not its cursor's.
    PeekCell(usize, usize),
    /// A card of the Relations view.
    RelationsCard(usize),
    /// A cell of the Relations view's lines, or of a count beside a card: the lines through it,
    /// an index into the sets of lines the last frame drew (`RelationsTab::line_sets`).
    RelationsLine(usize),
}

impl PointerOn {
    /// A cell of the grid or of the peek.
    pub fn is_cell(self) -> bool {
        matches!(self, PointerOn::Cell(..) | PointerOn::PeekCell(..))
    }
}

impl App {
    /// Every frame, also one too small to draw: a dialog that came on top since the last one
    /// (opened, or uncovered by one that closed) starts its arming clock over, even when no
    /// frame showed it covered; a press on a header waiting for its release is over, and so is
    /// one whose grid changed since.
    pub fn note_top(&mut self) {
        self.header_press_settle();
        let top = self.overlays.top().map(|o| o.kind());
        if std::mem::replace(&mut self.pointer.last_top, top) != top {
            self.overlays.rearm_top();
            self.header_press_drop();
        }
    }

    /// The target drawn highlighted: none while a dialog is open.
    pub(crate) fn pointer_hover(&self) -> Option<PointerOn> {
        self.pointer_on.filter(|_| !self.modal_open())
    }

    /// The pointer moved over the workspace: `true` when another target (or none) is under it
    /// now, so the frame changes.
    pub(super) fn workspace_hover(&mut self, m: MouseEvent) -> bool {
        let (x, l) = (m.column, self.layout.clone());
        let at = Position::new(m.column, m.row);
        // A move has no button held: a press it armed lost its release.
        self.pointer.detail_press.disarm();
        self.qbar.press.disarm();
        self.header_press_drop();
        let on = if l.too_small {
            None
        } else if l.tree.contains(at) {
            let pinned = self.explorer_pinned_at(&self.explorer_rows(), m.column, m.row);
            let arrow = || self.explorer_arrow_at(m.column, m.row).map(|(x, y)| PointerOn::Arrow(x, y));
            pinned.map(|i| PointerOn::Pinned(m.row, i)).or_else(arrow)
        } else if !self.tabs.is_empty() && l.detail_list.contains(at) {
            let cursor = self.peek_rows().map_or(self.tab().grid.col, |(_, g)| g.col);
            self.detail_entry_at(m.column, m.row).filter(|c| *c != cursor).map(PointerOn::Detail)
        } else if l.tab_bar.contains(at) {
            self.pointer.tab_hits.iter().find(|(a, b, _)| x >= *a && x < *b).map(|h| PointerOn::Tab(h.2))
        } else if l.strip.contains(at) {
            self.pointer.strip_hits.iter().find(|(a, b, ..)| x >= *a && x < *b).map(|h| PointerOn::Strip(h.2, h.3))
        } else if !self.tabs.is_empty() && l.page_prev.contains(at) {
            Some(PointerOn::PagePrev)
        } else if !self.tabs.is_empty() && l.page_next.contains(at) {
            Some(PointerOn::PageNext)
        } else if let Some(h) = (!self.tabs.is_empty()).then(|| self.bar_hit_at(m.column, m.row)).flatten() {
            Some(PointerOn::Bar(h))
        } else if !self.tabs.is_empty() && self.plan_shown() && l.results.contains(at) {
            let plan = self.tab().exec.plan.as_ref();
            plan.and_then(|p| p.view_hits.iter().find(|(r, _)| r.contains(at))).map(|h| PointerOn::PlanView(h.1))
        } else if !self.tabs.is_empty() && self.chart_shown() && l.results.contains(at) {
            let chart = self.tab().exec.chart.as_ref();
            chart.and_then(|c| c.field_hits.iter().find(|(r, _)| r.contains(at))).map(|h| PointerOn::Chart(h.1))
        } else if self.relations_shown() && l.results.contains(at) {
            self.relations_hover_at(m.column, m.row)
        } else if !self.tabs.is_empty() && l.results.contains(at) {
            let cell = || self.grid_cell_at(m.column, m.row).map(|(r, c)| PointerOn::Cell(r, c));
            self.peek_cell_at(m.column, m.row).map(|(r, c)| PointerOn::PeekCell(r, c)).or_else(cell)
        } else {
            None
        };
        self.pointer.pointer_tab = (!self.tabs.is_empty()).then(|| self.tab().id);
        std::mem::replace(&mut self.pointer_on, on) != on
    }

    /// A grid cell, an inspector entry or a Relations card or line lit for another tab than the
    /// active one (the tab changed under the pointer): no longer under it.
    pub(crate) fn drop_hover_of_other_tab(&mut self) {
        let here = (!self.tabs.is_empty()).then(|| self.tab().id);
        let of_tab = matches!(
            self.pointer_on,
            Some(
                PointerOn::Cell(..)
                    | PointerOn::PeekCell(..)
                    | PointerOn::Detail(_)
                    | PointerOn::RelationsCard(_)
                    | PointerOn::RelationsLine(_)
            )
        );
        if of_tab && self.pointer.pointer_tab != here {
            self.pointer_on = None;
        }
    }

    /// The cells moved under a resting pointer (scrolled, a peek opened, read or closed): the one
    /// it lit is not under it any more.
    pub(crate) fn drop_cell_hover(&mut self) {
        if self.pointer_on.is_some_and(PointerOn::is_cell) {
            self.pointer_on = None;
        }
    }

    /// The Relations view's card or line under the pointer lights nothing until the pointer
    /// moves again: a key or the wheel acts on the focus or moves the view under a resting
    /// pointer, and a frame drawn differently leaves something else there.
    pub(crate) fn drop_relations_hover(&mut self) {
        if matches!(self.pointer_on, Some(PointerOn::RelationsCard(_) | PointerOn::RelationsLine(_))) {
            self.pointer_on = None;
        }
    }

    /// The column of the inspector's Row tab drawn at (x, y), if one is there.
    pub(super) fn detail_entry_at(&self, x: u16, y: u16) -> Option<usize> {
        let l = self.layout.detail_list;
        let t = self.tab();
        let (columns, order) = match (self.peek_rows(), &t.results) {
            (Some((rs, g)), _) => (rs.columns.len(), g.order()),
            (None, Results::Rows(rs)) => (rs.columns.len(), t.grid.order()),
            _ => return None,
        };
        // Its lines are the columns in the order shown.
        let line = l.contains(Position::new(x, y)).then(|| self.detail.first + usize::from(y - l.y));
        line.filter(|at| *at < columns).map(|at| order.at(at))
    }

    /// The peek's cell drawn at (x, y), unless it is its cursor's.
    fn peek_cell_at(&self, x: u16, y: u16) -> Option<(usize, usize)> {
        let (rs, g) = self.peek_rows()?;
        let cell = g.cell_at(x, y, rs.rows.len()).filter(|_| y < g.data_y + g.page_rows as u16)?;
        (cell != (g.row, g.col)).then_some(cell)
    }

    /// The grid's cell drawn at (x, y) while the grid is shown, unless it is the selected one.
    fn grid_cell_at(&self, x: u16, y: u16) -> Option<(usize, usize)> {
        let t = self.tab();
        let Results::Rows(rs) = &t.results else { return None };
        // The data lines: its rows and a peek's lines between them.
        let peek = t.grid.gap.map_or(0, |g| g.height);
        if t.exec.view != tabs::ResultView::Rows || y >= t.grid.data_y + t.grid.page_rows as u16 + peek {
            return None;
        }
        t.grid.cell_at(x, y, rs.rows.len()).filter(|&cell| cell != (t.grid.row, t.grid.col))
    }

    /// The column of the inspector's Row tab drawn at (x, y) with the result it is of: what a
    /// press there arms. None while a peek is open: the inspector shows the peek's row, whose
    /// columns are not the grid's.
    pub(super) fn detail_hit(&self, x: u16, y: u16) -> Option<(u64, usize)> {
        if self.tab().peek.is_some() {
            return None;
        }
        let Results::Rows(rs) = &self.tab().results else { return None };
        self.detail_entry_at(x, y).map(|c| (rs.id, c))
    }
}
