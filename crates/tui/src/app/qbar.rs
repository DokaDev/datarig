//! A table tab's query bar ([`crate::widgets::qbar`] lays it out and draws it): what it says,
//! built from the tab's query as applied and the rows shown; its keys (`Space r w` puts the keys
//! on its conditions, `Space r l` types the limit in it); and its clicks. Every change it makes
//! goes through the tab's query as the filter dialog's do ([`Draft`], [`App::table_run`]): a
//! condition taken out leaves the others' text as it was sent.

use super::filter_dialog::DialogFocus;
use super::filter_dialog::draft::{Draft, Where};
use super::filter_dialog::view::{Anchor, PopupKind};
use super::paging::Paging;
use super::table_query::{Unapplied, filter_text};
use super::tabs::ResultView;
use super::*;
pub use crate::widgets::qbar::BarHit;
use crate::widgets::qbar::{Bar, ChipM, ColsM, Glyphs, LimitM, RowsM, StateM};
use datarig_core::query::{KeyOrigin, Query};
use datarig_i18n::fmt_count;
use ratatui::layout::Position;

pub(crate) mod rows;

/// What the keys of the bar are on, and for which tab and view: they leave the bar when any of
/// it changes (another tab, result or view, the focus elsewhere, a dialog opened).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BarOwner {
    tab: TabId,
    shown: Option<super::tabs::ResultKey>,
    /// The result itself (a run of the same statement brings another one in the same place).
    result: Option<u64>,
    view: ResultView,
    /// The tab's binding and its session's generation (a reconnect is another bar).
    binding: u64,
    session: u64,
}

/// The keys on a part of the `WHERE` segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BarFocus {
    on: BarOwner,
    pub(crate) hit: BarHit,
}

/// The `LIMIT` field typed in.
#[derive(Clone, Debug)]
pub(crate) struct LimitEdit {
    on: BarOwner,
    pub(crate) input: TextInput,
    /// The text is still the cap it opened with, selected: the first digit typed (or a paste)
    /// replaces it, `Backspace` and `Delete` clear it; a key that moves the cursor keeps it.
    pub(crate) selected: bool,
    /// The form the bar was drawn in as the field opened (its step and cut) and the bar's width
    /// then, kept while it fits: typing does not lay the rest of the bar out anew. Set by the
    /// first frame that shows the field, and anew by one at another width.
    pub(crate) hold: Option<(crate::widgets::qbar::Form, usize)>,
}

/// The query bar's state.
#[derive(Debug, Default)]
pub(crate) struct QueryBar {
    pub(crate) focus: Option<BarFocus>,
    pub(crate) edit: Option<LimitEdit>,
    /// A press on a part of the bar, with the bar it was on: it acts on the release over the
    /// same part of the same bar.
    pub(crate) press: overlay::Press<(BarOwner, BarHit)>,
    /// The bar the press clock runs for (another one starts it over).
    pub(crate) drawn_for: Option<BarOwner>,
    /// Where the parts were drawn by the frame before (the pointer's highlight is dropped when
    /// they move).
    pub(crate) last: Vec<(Rect, BarHit)>,
}

/// The keys of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarKey {
    /// The previous and the next part of the `WHERE` segment.
    Prev,
    Next,
    /// Open the part the keys are on.
    Open,
    /// Take the condition out, and run.
    Remove,
    /// Add a condition.
    Add,
    /// Back to the grid.
    Leave,
    /// The `LIMIT` field: apply what is typed, or leave it as it was.
    LimitApply,
    LimitCancel,
}

/// The most characters the `LIMIT` field holds: the largest cap has 19 digits.
const LIMIT_FIELD: usize = 20;

/// How many rows the result shown has, as far as known.
enum Total {
    Exact(u64),
    About(u64),
    AtLeast(u64),
}

impl App {
    /// The bar of the active tab as it is now, when it is a table tab's: the tab, its result and
    /// its view (a press on the bar is bound to it).
    pub(crate) fn bar_place(&self) -> Option<BarOwner> {
        if self.tabs.is_empty() {
            return None;
        }
        let t = self.tab();
        let result = match &t.results {
            Results::Rows(rs) => Some(rs.id),
            _ => None,
        };
        t.is_table().then_some(BarOwner {
            tab: t.id,
            shown: t.exec.shown,
            result,
            view: t.exec.view,
            binding: t.binding,
            session: t.exec.generation,
        })
    }

    /// Nothing else takes input over the active table tab's bar: no dialog, no field over the
    /// grid (its search prompt, a cell editor).
    pub(crate) fn bar_input_free(&self) -> bool {
        self.bar_place().is_some()
            && !self.modal_open()
            && !self.cell_edit_open()
            && !self.cell_lines_open()
            && !self.grid_prompt_open()
    }

    /// The bar the keys may be on now: the active table tab's, its rows shown and focused, with
    /// no dialog open and nothing else typed in over the grid (its search prompt, a cell editor).
    fn bar_owner(&self) -> Option<BarOwner> {
        let place = self.bar_place()?;
        let rows = place.view == ResultView::Rows && !self.plan_shown() && !self.chart_shown() && !self.changes_shown();
        let typing = self.cell_edit_open() || self.cell_lines_open() || self.grid_prompt_open();
        (self.focus == Focus::Results && !self.modal_open() && rows && !typing).then_some(place)
    }

    /// The keys are on the bar's `WHERE` segment.
    pub(crate) fn bar_focused(&self) -> bool {
        self.qbar.focus.is_some_and(|f| Some(f.on) == self.bar_owner())
    }

    /// The bar's `LIMIT` field is typed in.
    pub(crate) fn bar_editing(&self) -> bool {
        self.qbar.edit.as_ref().is_some_and(|e| Some(e.on) == self.bar_owner())
    }

    /// The bar's keys and field leave once what they were for is gone (another tab, result or
    /// view, the focus elsewhere, a dialog or a field over the grid), for good: coming back does
    /// not bring them back. A press on another bar is dropped.
    pub(crate) fn bar_settle(&mut self) {
        if !self.bar_focused() {
            self.qbar.focus = None;
        }
        if !self.bar_editing() {
            self.qbar.edit = None;
        }
        // Something else took the input: a press on the bar is dropped, and the bar arms again
        // only once it has been drawn uncovered for the arming delay.
        if !self.bar_input_free() {
            self.qbar.press = Default::default();
            return;
        }
        let place = self.bar_place();
        if self.qbar.press.armed.is_some_and(|(on, _)| Some(on) != place) {
            self.qbar.press.disarm();
        }
    }

    /// The active table tab shows its rows (from its Chart, Plan, Changes or Messages): what a
    /// part of the bar does is done on them.
    fn bar_to_rows(&mut self) {
        let t = self.tab_mut();
        if t.exec.view != ResultView::Rows && matches!(t.results, Results::Rows(_)) {
            t.exec.view = ResultView::Rows;
        }
    }

    /// What the bar's focus `hit` is drawn as now: itself, else (a condition left out) the count
    /// of those left out, else `+`.
    fn bar_resolve(&self, hit: BarHit) -> BarHit {
        let drawn = |h: BarHit| self.layout.qbar.iter().any(|(_, x)| *x == h);
        match hit {
            h if drawn(h) => h,
            BarHit::Chip(_) if drawn(BarHit::More) => BarHit::More,
            _ => BarHit::Add,
        }
    }

    /// The bar's focus is on a count of conditions (`+1`, `2 conditions`): its remove key opens
    /// them in the dialog.
    pub(crate) fn bar_on_count(&self) -> bool {
        self.qbar.focus.filter(|_| self.bar_focused()).is_some_and(|f| self.bar_resolve(f.hit) == BarHit::More)
    }

    /// What the active tab's bar says, when it is a table tab.
    pub(crate) fn bar_model(&self) -> Option<Bar> {
        let t = self.tab();
        if !t.is_table() {
            return None;
        }
        let tq = t.doc.table_query.as_ref()?;
        let icons = self.icons_on();
        let q = tq.applied();
        let chips: Vec<ChipM> = match filter_text(q) {
            None => Vec::new(),
            Some(text) => match self.table_target(t.id) {
                Some(target) => Where::from_text(text, &target)
                    .chips()
                    .iter()
                    .map(|c| ChipM { term: c.index, text: crate::text::escape_controls(c.text.trim()), expr: c.expr })
                    .collect(),
                None => vec![ChipM { term: 0, text: crate::text::escape_controls(text.trim()), expr: true }],
            },
        };
        let conditions = self.i18n.msg(&Msg::TableBarConditions { count: chips.len() as u64 }).to_string();
        let order = q
            .order
            .iter()
            .filter(|k| k.origin == KeyOrigin::User)
            .map(|k| (crate::text::escape_controls(&k.col), k.dir))
            .collect();
        let limit = match self.qbar.edit.as_ref().filter(|_| self.bar_editing()) {
            Some(e) => {
                let text = e.input.text().to_string();
                let cursor = crate::text::width(&text[..e.input.cursor_byte().min(text.len())]);
                LimitM::Editing { text, cursor, selected: e.selected }
            }
            None => match q.limit {
                Some(n) => LimitM::Cap(n),
                None => LimitM::None(self.i18n.label(Label::TableBarNone).to_string()),
            },
        };
        let (cols, rows) = match &t.results {
            Results::Rows(rs) => {
                let total = rs.columns.len();
                let hidden = t.grid.hidden.iter().filter(|h| **h).count().min(total);
                let shown = total - hidden;
                let full = match hidden {
                    0 => self.i18n.msg(&Msg::TableBarCols { count: total as u64 }).to_string(),
                    _ => self
                        .i18n
                        .msg(&Msg::TableBarColsHidden { shown: shown.to_string(), total: total.to_string() })
                        .to_string(),
                };
                (Some(ColsM { full, short: format!("{shown}/{total}"), hidden }), Some(self.bar_rows(t, rs)))
            }
            _ => (None, None),
        };
        let (prev, next) = crate::icons::page_arrows(icons);
        // Another tab changed the table: the key that reads it again, as the keymap has it.
        let changed = tq.changed_in.map(|(n, _)| {
            let key = self.key_for(crate::app::action::Action::RunStatement, crate::keymap::Ctx::Grid);
            (
                self.i18n.msg(&Msg::TableBarChanged { tab: n.to_string() }).to_string(),
                self.i18n.msg(&Msg::TableBarChangedKey { key }).to_string(),
            )
        });
        Some(Bar {
            state: self.bar_state(t, tq),
            chips,
            conditions,
            order,
            limit,
            cols,
            rows,
            changed,
            advanced: self.i18n.label(Label::TableBarAdvanced).to_string(),
            focus: self.qbar.focus.filter(|_| self.bar_focused()).map(|f| f.hit),
            glyphs: Glyphs { filter: crate::icons::filter_status(icons), prev, next },
            backgrounds: crate::theme::cur().has_backgrounds(),
            hold: self.qbar.edit.as_ref().filter(|_| self.bar_editing()).and_then(|e| e.hold),
        })
    }

    /// The state of tab `t`'s query: its run on its way (the spinner), the run that brought no
    /// rows (failed, cancelled, not applied), or what the user wrote refused before it ran.
    fn bar_state(&self, t: &Tab, tq: &table_query::TableQuery) -> Option<StateM> {
        let running = t
            .exec
            .running
            .filter(|r| !r.count && !r.fetch && !r.peek && tq.requested.as_ref().is_some_and(|(id, _)| *id == r.id))
            .filter(|_| !tq.shows_applied())
            .map(|r| crate::widgets::spinner_at(r.started, self.now()).to_string());
        let word = match tq.failure() {
            Some(f) => Some(match f.how {
                Unapplied::Refused => Label::TableStatusFailed,
                Unapplied::Cancelled => Label::TableStatusCancelled,
                Unapplied::Ended => Label::TableStatusUnapplied,
            }),
            None if tq.refusal.is_some() => Some(Label::TableBarRefused),
            None if running.is_none() && !tq.shows_applied() => Some(Label::TableStatusUnapplied),
            None => None,
        };
        if running.is_none() && word.is_none() {
            return None;
        }
        Some(StateM {
            spinner: running,
            word: word.map(|w| self.i18n.label(w).to_string()),
            mark: crate::icons::warning(self.icons_on()).to_string(),
        })
    }

    /// How many rows the result `rs` shown in tab `t` has: exact once complete or counted; else
    /// about as many as the explorer's statistics (the estimate, also returned) or the planner
    /// say, both no more than the query's cap; else the rows read and more.
    fn rows_total(&self, t: &Tab, rs: &crate::widgets::grid::ResultSet) -> (Total, Option<u64>) {
        let len = rs.rows.len();
        let cap = self.table_query(t.id).and_then(|q| q.shown.as_ref()).and_then(|q| q.limit);
        let capped = |n: u64| cap.map_or(n, |c| n.min(c));
        let estimate = self.table_estimate(t).filter(|&n| n > 0 && n >= len as u64);
        let planner = rs.planner.map(capped).filter(|&n| n > 0 && n >= len as u64);
        let total = match (rs.total(), estimate.or(planner)) {
            (Some(n), _) => Total::Exact(n),
            (None, Some(n)) => Total::About(n),
            (None, None) => Total::AtLeast(len as u64),
        };
        (total, estimate)
    }

    /// The rows of the result `rs` shown in tab `t`: the page shown and how many there are
    /// (exact once complete or counted; else about as many as the explorer's statistics or the
    /// planner say, both no more than the query's cap; else the rows read and more), the state of
    /// its paging, and whether the previous and the next page can be shown.
    fn bar_rows(&self, t: &Tab, rs: &crate::widgets::grid::ResultSet) -> RowsM {
        let size = self.page_size.max(1);
        let len = rs.rows.len();
        let win = t.grid.window(len);
        let paged = rs.more || len > size;
        let (total, estimate) = self.rows_total(t, rs);
        let (long, short) = match total {
            Total::Exact(n) => (fmt_count(n), crate::widgets::qbar::compact(n)),
            Total::About(n) => (format!("~{}", fmt_count(n)), format!("~{}", crate::widgets::qbar::compact(n))),
            Total::AtLeast(n) => (format!("{}+", fmt_count(n)), format!("{}+", crate::widgets::qbar::compact(n))),
        };
        let mid = match total {
            Total::Exact(n) => self.i18n.msg(&Msg::TableBarRows { count: n }).to_string(),
            Total::About(n) => self.i18n.msg(&Msg::TableBarRowsAbout { count: n }).to_string(),
            Total::AtLeast(n) => self.i18n.msg(&Msg::TableBarRowsAtLeast { count: n }).to_string(),
        };
        let short = match total {
            Total::Exact(n) | Total::About(n) | Total::AtLeast(n) if n < 1000 => mid.clone(),
            _ => self.i18n.msg(&Msg::TableBarRowsText { rows: short }).to_string(),
        };
        let full = if paged && !win.is_empty() {
            let (from, to) = (fmt_count(win.start as u64 + 1), fmt_count(win.end.min(len) as u64));
            self.i18n.msg(&Msg::TableBarRowsRange { from, to, total: long }).to_string()
        } else {
            mid.clone()
        };
        // The portal belongs to the last statement of the rows' run.
        let answer = t.exec.shown.is_some() && t.exec.shown == t.answer_index();
        let paging = if answer { t.exec.paging } else { Paging::None };
        let label = |l: Label| self.i18n.label(l).to_string();
        let counting = t.exec.running.is_some_and(|r| r.count);
        // Estimating or counting: said first among the notes (it is short-lived).
        let activity = if t.exec.running.is_some_and(|r| r.estimate) {
            Some(label(Label::ResultsTitleEstimating))
        } else if counting {
            Some(label(Label::ResultsTitleCounting))
        } else {
            None
        };
        let paging_mark = match (paging, self.paging_left()) {
            (Paging::Open { in_block: true, .. }, _) => Some((label(Label::ResultsTitleInTx), false)),
            (Paging::Open { .. }, Some(d)) => Some((super::paging::fmt_left(d), true)),
            (Paging::Open { .. }, None) => Some((label(Label::ResultsTitlePaging), false)),
            (Paging::Released, _) if rs.more && !self.can_run_again() => {
                Some((label(Label::ResultsTitleFirstPageOnly), true))
            }
            (Paging::ClosedIdle | Paging::Replaced | Paging::Interrupted, _) if rs.more => {
                Some((label(Label::ResultsTitlePagingClosed), true))
            }
            _ if rs.committed.is_some() => Some((label(Label::ResultsTitleCommittedCut), true)),
            _ if rs.cut => Some((label(Label::ResultsTitlePagingStopped), true)),
            _ => None,
        };
        // Then where the number comes from: the planner's estimate, a count taken apart from the
        // pages' reads, the key that counts rows not known yet.
        let mut notes: Vec<String> = activity.into_iter().collect();
        if matches!(total, Total::About(_)) && estimate.is_none() {
            notes.push(label(Label::TableBarPlanner));
        }
        if rs.counted.is_some() && rs.more && rs.counted_now {
            notes.push(label(Label::TableBarCountedNow));
        }
        // The cap reached is said by the exact count and the next page's arrow, dim, beside
        // `LIMIT` itself.
        let count_key = (matches!(total, Total::AtLeast(_)) && !counting && self.may_count())
            .then(|| self.keymap.hint_keys(Action::CountRows, Ctx::Grid, self.enhanced_keys))
            .flatten()
            .map(|k| crate::keymap::keys::label(&k));
        if let Some(key) = count_key {
            notes.push(self.i18n.msg(&Msg::TableBarCountKey { key }).to_string());
        }
        // The next page: one read already, or one the paging state can bring.
        let more = rs.more
            && t.exec.running.is_none()
            && match paging {
                Paging::Open { .. } => self.answer_here(),
                p if p.closed() => {
                    rs.edit.applied.is_none() && (self.answer_here() || self.kept_answer_here()) && self.can_run_again()
                }
                _ => false,
            };
        let arrows = paged.then_some((win.start > 0, win.end < len || more));
        RowsM { full, mid, short, state: paging_mark, notes, arrows }
    }

    /// `Space r w`: the keys on the bar's conditions (the first one, else its `+`).
    pub(super) fn bar_where(&mut self) {
        self.bar_to_rows();
        self.focus = Focus::Results;
        self.qbar.edit = None;
        let Some(on) = self.bar_owner() else { return };
        let first = self.layout.qbar.iter().map(|(_, h)| *h).find(|h| h.in_where());
        let hit = first.unwrap_or_else(|| match self.bar_model().and_then(|m| m.chips.first().map(|c| c.term)) {
            Some(t) => BarHit::Chip(t),
            None => BarHit::Add,
        });
        self.qbar.focus = Some(BarFocus { on, hit });
    }

    /// `Space r l` (a click on `LIMIT`): the limit typed in the bar, from the one applied.
    pub(super) fn bar_limit(&mut self) {
        self.bar_to_rows();
        self.focus = Focus::Results;
        // Typed in already: what is typed stays.
        if self.bar_editing() {
            return;
        }
        self.qbar.focus = None;
        let Some(on) = self.bar_owner() else { return };
        let text = self.table_query(on.tab).and_then(|tq| tq.applied().limit).map(|n| n.to_string());
        let text = text.unwrap_or_default();
        let selected = !text.is_empty();
        self.qbar.edit = Some(LimitEdit { on, input: TextInput::new(&text), selected, hold: None });
    }

    /// The filter dialog of the active table tab on column `column` (else the grid's), with its
    /// keys on `focus` when given.
    fn bar_dialog(&mut self, column: Option<String>, focus: Option<DialogFocus>) {
        let id = self.tab().id;
        let Some(q) = self.table_query(id).map(|tq| tq.draft.clone()) else { return };
        let column = column.or_else(|| match &self.tab().results {
            Results::Rows(rs) => rs.columns.get(self.tab().grid.col).map(|c| c.meta.name.clone()),
            _ => None,
        });
        self.open_filter_dialog_with(id, &q, column.as_deref(), super::filter_dialog::view::View::Full);
        if let (Some(f), Some(d)) = (focus, self.filter_dialog_mut()) {
            d.focus_on(f);
        }
    }

    /// Where a popup opened on part `hit` of the bar is drawn from: that part, where it was
    /// drawn last; a part not drawn (`+` left out of a narrow bar), the `WHERE` keyword.
    pub(super) fn bar_anchor(&self, hit: BarHit) -> Anchor {
        let drawn = |hit: BarHit| self.layout.qbar.iter().find(|(_, h)| *h == hit).map(|(r, _)| (*r, hit));
        match drawn(hit).or_else(|| drawn(BarHit::Where)) {
            Some((at, seg)) => Anchor { seg: Some(seg), at },
            None => Anchor { seg: Some(hit), at: self.layout.results },
        }
    }

    /// What a part of the bar does when it is clicked, or opened by its keys.
    pub(super) fn bar_hit(&mut self, hit: BarHit) {
        match hit {
            // The column of a new condition, to pick.
            BarHit::Where | BarHit::Add => self.open_filter_popup(PopupKind::AddPick, self.bar_anchor(hit), None),
            BarHit::Chip(term) => {
                let id = self.tab().id;
                let target = self.table_target(id);
                let queries = self.table_query(id).map(|tq| (tq.applied().clone(), tq.draft.clone()));
                let (Some(target), Some((applied, draft))) = (target, queries) else { return };
                let w = Draft::from_query(&applied, &target).where_;
                let Some(t) = w.terms().get(term) else { return };
                match &t.row {
                    // A column's condition: the popup of that column's conditions under it.
                    Some(row) => {
                        let kind = PopupKind::Condition { col: row.col.clone() };
                        let text = t.text.clone();
                        let anchor = self.bar_anchor(hit);
                        self.open_filter_popup(kind, anchor, text.as_deref());
                    }
                    // An expression: its chip in the dialog's footer, among the chips of the
                    // draft the dialog opens with (found by its text; the first when it is not
                    // there).
                    None => {
                        let text = t.text.clone();
                        let dw = Draft::from_query(&draft, &target).where_;
                        let at = dw.chips().iter().position(|c| Some(c.text) == text.as_deref()).unwrap_or(0);
                        self.bar_dialog(None, Some(DialogFocus::Chips(at)))
                    }
                }
            }
            BarHit::Remove(term) => self.bar_remove(term),
            // The conditions, one a line.
            BarHit::More => self.open_filter_popup(PopupKind::WhereList, self.bar_anchor(hit), None),
            // The order's keys, the columns shown, the rows and their pages: each its popup.
            BarHit::Order => self.open_filter_popup(PopupKind::Order, self.bar_anchor(hit), None),
            BarHit::Cols => self.open_filter_popup(PopupKind::Columns, self.bar_anchor(hit), None),
            BarHit::Advanced => self.bar_dialog(None, None),
            BarHit::Limit => self.bar_limit(),
            BarHit::Rows => {
                self.bar_to_rows();
                self.open_filter_popup(PopupKind::Rows, self.bar_anchor(hit), None)
            }
            BarHit::Prev => {
                self.bar_to_rows();
                self.page_prev()
            }
            BarHit::Next => {
                self.bar_to_rows();
                self.page_next()
            }
        }
    }

    /// Term `term` of the active table tab's condition (as applied) taken out, and the query run:
    /// the other terms are sent as they were written.
    pub(super) fn bar_remove(&mut self, term: usize) {
        let Some((id, q)) = self.bar_without(self.tab().id, term) else { return };
        let Some(tq) = self.table_query_mut(id) else { return };
        tq.draft = q.clone();
        tq.refusal = None;
        self.table_run(id, q);
    }

    /// Table tab `id` and its query (as applied) without term `term` of its condition, the
    /// other terms as they were written; `None` when there is no such term, or the tab is busy
    /// (said). The keys of the tab's bar on the condition taken out move to the one after it.
    pub(super) fn bar_without(&mut self, id: TabId, term: usize) -> Option<(TabId, Query)> {
        // Refused before the draft changes: a busy tab keeps what it would run next.
        if self.tab_busy(id) {
            self.flash_busy();
            return None;
        }
        let target = self.table_target(id)?;
        let base = self.table_query(id).map(|tq| tq.applied().clone())?;
        let mut d = Draft::from_query(&base, &target);
        d.where_.remove(term)?;
        // The keys on the condition taken out move to the next one, else the one before, else
        // `+`.
        let left = d.where_.chips().len();
        if let Some(f) = self.qbar.focus.as_mut().filter(|f| f.on.tab == id) {
            f.hit = match f.hit {
                BarHit::Chip(k) if k == term => match left {
                    0 => BarHit::Add,
                    n if term < n => BarHit::Chip(term),
                    n => BarHit::Chip(n - 1),
                },
                // A condition after it: the same one, one place earlier.
                BarHit::Chip(k) if k > term => BarHit::Chip(k - 1),
                h => h,
            };
        }
        d.to_query(&base, &target).ok().map(|q| (id, q))
    }

    /// A key of the bar.
    pub(super) fn bar_key(&mut self, k: BarKey) {
        match k {
            BarKey::Prev | BarKey::Next => {
                let Some(f) = self.qbar.focus.filter(|_| self.bar_focused()) else { return };
                let mut items: Vec<BarHit> = Vec::new();
                for (_, h) in &self.layout.qbar {
                    if h.in_where() && !items.contains(h) {
                        items.push(*h);
                    }
                }
                let at =
                    items.iter().position(|h| *h == f.hit).or_else(|| items.iter().position(|h| *h == BarHit::More));
                let to = match (at, k) {
                    (Some(i), BarKey::Prev) => i.saturating_sub(1),
                    (Some(i), _) => (i + 1).min(items.len().saturating_sub(1)),
                    (None, _) => 0,
                };
                if let (Some(hit), Some(f)) = (items.get(to).copied(), self.qbar.focus.as_mut()) {
                    f.hit = hit;
                }
            }
            BarKey::Open => {
                if let Some(f) = self.qbar.focus.filter(|_| self.bar_focused()) {
                    self.bar_hit(self.bar_resolve(f.hit));
                }
            }
            BarKey::Remove => {
                let Some(hit) = self.qbar.focus.filter(|_| self.bar_focused()).map(|f| f.hit) else { return };
                match self.bar_resolve(hit) {
                    // Only a condition on screen is taken out; on those left out of the bar
                    // (their count has the focus) it opens the WHERE list, removing nothing.
                    BarHit::Chip(t) => self.bar_remove(t),
                    BarHit::More => self.bar_hit(BarHit::More),
                    _ => {}
                }
            }
            BarKey::Add => self.bar_hit(BarHit::Add),
            BarKey::Leave => self.qbar.focus = None,
            BarKey::LimitApply => self.bar_limit_apply(),
            BarKey::LimitCancel => self.qbar.edit = None,
        }
    }

    /// `Enter` in the `LIMIT` field: the tab's query with that cap (none when blank) runs. A text
    /// that is no cap is refused, said, and stays to be fixed.
    fn bar_limit_apply(&mut self) {
        let Some(e) = self.qbar.edit.as_ref().filter(|_| self.bar_editing()) else { return };
        let (id, text) = (e.on.tab, e.input.text().to_string());
        if self.tab_busy(id) {
            return self.flash_busy();
        }
        let Some(target) = self.table_target(id) else { return };
        let Some(base) = self.table_query(id).map(|tq| tq.applied().clone()) else { return };
        let mut d = Draft::from_query(&base, &target);
        d.limit = text;
        match d.to_query(&base, &target) {
            Err((_, problem)) => {
                let why = table_query::limit_why(&self.i18n, problem);
                self.tab_status(id, Notice::new(Msg::TableLimitRefused { why }, Level::Warning));
            }
            // The cap as it is: nothing to run.
            Ok(q) if q.limit == base.limit => self.qbar.edit = None,
            Ok(q) => {
                self.qbar.edit = None;
                let Some(tq) = self.table_query_mut(id) else { return };
                tq.draft = q.clone();
                tq.refusal = None;
                self.table_run(id, q);
            }
        }
    }

    /// A key typed in the `LIMIT` field: digits and the keys that move and delete in it.
    pub(super) fn bar_text_key(&mut self, key: KeyEvent) {
        let Some(e) = self.qbar.edit.as_mut() else { return };
        let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let selected = std::mem::take(&mut e.selected);
        match key.code {
            KeyCode::Char(c) if plain && !c.is_ascii_digit() => e.selected = selected,
            KeyCode::Char(_) if plain && selected => {
                e.input.set("");
                e.input.handle_key(&key);
            }
            KeyCode::Char(_) if plain && e.input.text().chars().count() >= LIMIT_FIELD => {}
            KeyCode::Backspace | KeyCode::Delete if selected => e.input.set(""),
            _ => {
                e.input.handle_key(&key);
            }
        }
    }

    /// Text pasted into the `LIMIT` field (checked when it is applied).
    pub(super) fn bar_paste(&mut self, text: &str) {
        if let Some(e) = self.qbar.edit.as_mut() {
            // No cap is longer than this: what is past it is left out (the text is checked on
            // `Enter`).
            if std::mem::take(&mut e.selected) {
                e.input.set("");
            }
            let room = LIMIT_FIELD.saturating_sub(e.input.text().chars().count());
            let text: String = text.trim().chars().take(room).collect();
            e.input.insert_str(&text);
        }
    }

    /// The part of the bar drawn at (x, y), while the bar drawn last is the active tab's as it
    /// is now.
    pub(super) fn bar_hit_at(&self, x: u16, y: u16) -> Option<BarHit> {
        if self.qbar.drawn_for.is_none() || self.qbar.drawn_for != self.bar_place() {
            return None;
        }
        self.layout.qbar.iter().find(|(r, _)| r.contains(Position::new(x, y))).map(|(_, h)| *h)
    }

    /// A left press at (x, y): on a part of the bar, it is armed (and taken).
    pub(super) fn bar_press(&mut self, x: u16, y: u16) -> bool {
        let hit = self.bar_hit_at(x, y);
        // A press elsewhere leaves the bar's keys and its field.
        if hit != Some(BarHit::Limit) {
            self.qbar.edit = None;
        }
        if hit.is_none_or(|h| !h.in_where()) {
            self.qbar.focus = None;
        }
        let (Some(hit), Some(on)) = (hit, self.bar_place().filter(|_| self.bar_input_free())) else { return false };
        self.focus = Focus::Results;
        let now = self.now();
        self.qbar.press.press(MouseEventKind::Down(MouseButton::Left), Some((on, hit)), now);
        true
    }

    /// A left release at (x, y): over the part a press armed, of the same bar, that part acts.
    pub(super) fn bar_release(&mut self, x: u16, y: u16) {
        let hit = if self.tabs.is_empty() || !self.bar_input_free() { None } else { self.bar_hit_at(x, y) };
        let hit = self.bar_place().zip(hit);
        let now = self.now();
        if let Some((_, h)) = self.qbar.press.press(MouseEventKind::Up(MouseButton::Left), hit, now) {
            self.bar_hit(h);
        }
    }
}
