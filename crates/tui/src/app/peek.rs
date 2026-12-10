//! `K` in the grid: a peek at the rows a foreign key links, drawn full width right below the
//! cursor's row (#895). The cell's column in a key: the row it references (the keys `g d`
//! follows); otherwise the rows that reference this row (`g r`'s). Several keys: the chooser of
//! `g d` and `g r`, the pick peeks. Nothing opens, and the status line says why, for every
//! reason `g d` and `g r` refuse a row, and when the grid has too little room for it.
//!
//! The rows are read on the tab's own session (`DbCommand::Peek`, at most [`PEEK_ROWS`]), never
//! as a run: the tab's result and its paging stay as they are. The read goes through the checks
//! of a count (the allowlist, the read-only policy, what asks); it is refused while the tab runs.
//! A session that cannot answer it now says why (MySQL and MariaDB with a result still read,
//! SQL Server with a transaction open): the peek closes with that reason.
//!
//! The peek has the keys while it is open ([`Ctx::GridPeek`]): it moves, views and copies its
//! own cells; `g d` / `g r` open its rows in a table tab and close it; nothing in it changes a
//! row, and it is one level only. It closes with `Esc` (the outer rows scrolled back to where
//! they were), and with anything that takes the outer rows or the focus away
//! ([`App::sweep_peek`]).

use super::follow_key::{Choice, FollowOpen, Way};
use super::relations::RelationsAction as RA;
use super::tabs::ResultView;
use super::*;
use crate::keymap::Target;
use crate::widgets::grid::{CellRef, GapBody, GridState, PEEK_MIN_LINES, ResultSet, peek_rows};
use datarig_core::driver::{DbError, PeekedRows};
use datarig_core::export::{self, Kind};
use datarig_core::query::{self, Query, TableName};

/// The most rows a peek reads (whether there are more is said).
pub const PEEK_ROWS: usize = 100;

/// What a peek shows.
pub enum PeekState {
    /// Its read is on its way.
    Reading,
    /// The rows it read (none: no row matches).
    Rows(Box<ResultSet>),
    /// Why it read nothing.
    Failed(Msg),
}

/// A peek below the grid's row.
pub struct Peek {
    /// The key followed: the table and the filter of its rows (what `g d` / `g r` open).
    pub open: FollowOpen,
    /// The statement that reads them.
    pub sql: String,
    /// The outer row it is below, the result, page and shown columns it was opened on.
    pub anchor: usize,
    pub result: u64,
    pub page: usize,
    pub vis_rev: u64,
    /// Where the outer rows were scrolled when it opened (`Esc` puts them back).
    pub top: usize,
    pub state: PeekState,
    /// The query id of its read on its way.
    pub asked: Option<u64>,
    /// Its own grid's cursor and view.
    pub grid: GridState,
    /// Where it was drawn last, all its lines.
    pub area: Rect,
}

impl Peek {
    /// The text it shows in place of rows, if any (reading, none found, failed).
    pub fn text(&self, i18n: &I18n) -> Option<String> {
        match &self.state {
            PeekState::Reading => Some(i18n.label(Label::PeekReading).to_string()),
            PeekState::Rows(rs) if rs.rows.is_empty() => Some(
                i18n.label(match self.open.way {
                    Way::Referenced => Label::FollowNotFound,
                    Way::Referencing => Label::FollowNoneReference,
                })
                .to_string(),
            ),
            PeekState::Rows(_) => None,
            PeekState::Failed(m) => Some(i18n.msg(m).to_string()),
        }
    }

    /// What it asks of the grid's lines, `width` columns wide.
    pub fn body(&self, i18n: &I18n, width: u16) -> GapBody {
        match (&self.state, self.text(i18n)) {
            (_, Some(t)) => GapBody::Text(crate::text::wrap_words(&t, (width as usize).saturating_sub(2).max(1)).len()),
            (PeekState::Rows(rs), None) => GapBody::Rows(rs.rows.len()),
            _ => GapBody::Text(1),
        }
    }

    /// The count its title says on the right: the rows, the cursor's among more than are shown,
    /// or the first ones read of more. `lines`: the grid's data lines.
    pub fn count(&self, lines: usize) -> Option<Msg> {
        let PeekState::Rows(rs) = &self.state else { return None };
        let n = rs.rows.len();
        if n == 0 {
            return Some(Msg::PeekRows { count: 0 });
        }
        Some(if rs.more {
            Msg::PeekFirst { count: n as u64 }
        } else if n > peek_rows(n, lines) {
            Msg::PeekAt { at: (self.grid.row + 1).to_string(), count: n as u64 }
        } else {
            Msg::PeekRows { count: n as u64 }
        })
    }
}

impl App {
    /// A peek of the active tab has the keys: the grid focused on its rows.
    pub fn peek_focused(&self) -> bool {
        !self.tabs.is_empty()
            && self.focus == Focus::Results
            && self.tab().peek.is_some()
            && self.tab().exec.view == ResultView::Rows
    }

    /// `K` would peek from the active tab's cursor cell: the grid focused with no peek open, and
    /// a key through the cell that can be followed (`g d`'s way) or, with none through it, one
    /// referencing the row (`g r`'s). The keys as read, no database call: asked on every frame
    /// (the cell's underline, the hint line).
    pub fn peek_acts(&self) -> bool {
        if self.tabs.is_empty() || self.focus != Focus::Results || self.tab().peek.is_some() {
            return false;
        }
        let any = |c: Vec<(String, Choice)>| c.iter().any(|(_, c)| c.is_ok());
        match self.follow_choices(Way::Referenced) {
            Ok(c) => any(c),
            Err(off) if matches!(off.notice.msg, Msg::Label(Label::FollowNoKey)) => {
                self.follow_choices(Way::Referencing).is_ok_and(any)
            }
            Err(_) => false,
        }
    }

    /// The key that opens the rows of a key followed `way` in a tab, as the grid binds it.
    fn open_key(&self, way: Way) -> String {
        let a = match way {
            Way::Referenced => RA::Referenced,
            Way::Referencing => RA::Referencing,
        };
        self.key_for(Action::Relations(a), Ctx::Grid)
    }

    /// The way the open peek follows its key (`g d`'s when none is open).
    fn peek_way(&self) -> Way {
        self.tab().peek.as_ref().map_or(Way::Referenced, |p| p.open.way)
    }

    /// `K` in the grid: the key through the cell peeked at, the one referencing the row
    /// otherwise; several asked about; why none can be, said.
    pub(super) fn peek_key(&mut self) {
        self.close_search_prompt();
        if self.peek_focused() {
            let key = self.open_key(self.peek_way());
            return self.flash(Notice::new(Msg::PeekOneLevel { key }, Level::Info));
        }
        if self.tabs.is_empty() {
            return;
        }
        if self.tab_busy(self.tab().id) {
            // A result still being read (MySQL and MariaDB read a held one to its end at once):
            // said as the session would answer a peek then.
            if self.tab().exec.running.is_some_and(|r| r.fetch) {
                return self.flash(Notice::new(Label::PeekResultHeld, Level::Warning));
            }
            return self.flash_busy();
        }
        let (way, choices) = match self.follow_choices(Way::Referenced) {
            Ok(c) => (Way::Referenced, c),
            Err(off) if matches!(off.notice.msg, Msg::Label(Label::FollowNoKey)) => {
                match self.follow_choices(Way::Referencing) {
                    Ok(c) => (Way::Referencing, c),
                    Err(off) => return self.flash(off.notice),
                }
            }
            Err(off) => return self.flash(off.notice),
        };
        // The data lines as drawn last: the cursor's row, a peek of one row and a line more.
        if self.tab().grid.page_rows < PEEK_MIN_LINES {
            let key = self.open_key(way);
            return self.flash(Notice::new(Msg::PeekTooSmall { key }, Level::Warning));
        }
        if let [(_, choice)] = choices.as_slice() {
            return match choice.clone() {
                Ok(open) => self.peek_start(open),
                Err(off) => self.flash(off.notice),
            };
        }
        self.choose_key(way, choices, true);
    }

    /// The key picked in the chooser `K` opened: peeked at, or why not is said.
    pub(super) fn peek_picked(&mut self, choices: Vec<Choice>, value: Option<String>) {
        let Some(choice) = value.and_then(|v| v.parse::<usize>().ok()).and_then(|i| choices.into_iter().nth(i)) else {
            return;
        };
        match choice {
            Ok(open) => self.peek_start(open),
            Err(off) => self.flash(off.notice),
        }
    }

    /// The statement that reads the rows of key `o` on tab `id`'s session, past the checks a
    /// count goes by; or why there is none.
    fn peek_sql(&self, id: TabId, pid: ProfileId, o: &FollowOpen) -> Result<String, Notice> {
        let d = self.tab_dialect(id);
        let table =
            TableName { database: o.database.clone(), schema: o.table.schema.clone(), name: o.table.name.clone() };
        let q =
            Query { filter: Some(query::Filter { text: o.filter.clone(), recognised: None }), ..Query::table(table) };
        let sql = query::compile(&q, &query::Target::new(d, Vec::new())).sql;
        let refused = |why: String| Notice::new(Msg::PeekFailed { error: why }, Level::Warning);
        let Some(t) = self.tabs.get(id) else { return Err(refused(String::new())) };
        t.exec.prepared.repeatable(&sql).map_err(|r| refused(self.i18n.msg(&super::pages::why(&r)).to_string()))?;
        let statements = vec![sql.clone()];
        if let Some(n) = self.unsupported(id, &statements).or_else(|| self.read_only_refusal(id, pid, &statements)) {
            return Err(n);
        }
        if !self.dangerous(id, pid, &statements).is_empty() {
            return Err(refused(self.i18n.label(Label::RepeatWrites).to_string()));
        }
        Ok(sql)
    }

    /// Open the peek of key `o` below the active tab's cursor row and read its rows.
    fn peek_start(&mut self, open: FollowOpen) {
        let id = self.tab().id;
        let Some(pid) = self.tab().profile else { return };
        let sql = match self.peek_sql(id, pid, &open) {
            Ok(sql) => sql,
            Err(n) => return self.flash(n),
        };
        let t = self.tab_mut();
        let Results::Rows(rs) = &t.results else { return };
        let peek = Peek {
            open,
            sql,
            anchor: t.grid.row,
            result: rs.id,
            page: t.grid.page,
            vis_rev: t.grid.vis_rev,
            top: t.grid.top,
            state: PeekState::Reading,
            asked: None,
            grid: GridState::default(),
            area: Rect::default(),
        };
        t.grid.detached = false;
        t.peek = Some(Box::new(peek));
        self.peek_send();
    }

    /// Read the active tab's peek (again): on the tab's session, refused while it runs.
    fn peek_send(&mut self) {
        let id = self.tab().id;
        if self.tab_busy(id) {
            return self.flash_busy();
        }
        if !(self.answer_here() || self.kept_answer_here()) {
            self.peek_close(true);
            return self.flash(Notice::new(Label::ResultsPageStale, Level::Warning));
        }
        let now = self.now();
        let t = self.tab_mut();
        let qid = t.exec.query_id;
        let Some(p) = t.peek.as_deref_mut() else { return };
        p.asked = Some(qid);
        p.state = PeekState::Reading;
        p.grid = GridState::default();
        let sql = p.sql.clone();
        t.exec.running = Some(Running {
            id: qid,
            started: now,
            fetch: false,
            count: false,
            estimate: false,
            cancelling: None,
            stopping: false,
            refused: false,
            export: false,
            apply: false,
            peek: true,
        });
        self.send_tab(id, DbCommand::Peek { id: qid, sql, max_rows: PEEK_ROWS });
    }

    /// The rows of tab `id`'s peek read `qid` came, or why not. An answer of no peek open (or
    /// of another read) is not shown.
    pub(in crate::app) fn on_peeked(&mut self, id: TabId, qid: u64, result: Result<PeekedRows, DbError>) {
        let null = self.i18n.label(Label::ResultsNull).to_string();
        let text = match &result {
            Err(DbError::NotRepeatable(r)) => self.i18n.msg(&super::pages::why(r)).to_string(),
            Err(e) => self.db_error_text(e),
            Ok(_) => String::new(),
        };
        let Some(t) = self.tabs.get_mut(id) else { return };
        if !t.exec.running.is_some_and(|r| r.peek && r.id == qid) {
            return;
        }
        t.exec.running = None;
        let Some(p) = t.peek.as_deref_mut().filter(|p| p.asked == Some(qid)) else { return };
        p.asked = None;
        let way = p.open.way;
        let refused = match result {
            Ok(r) => {
                p.state = PeekState::Rows(Box::new(ResultSet::in_memory(r.columns, r.rows, r.more, &null)));
                p.grid = GridState::default();
                None
            }
            Err(DbError::ResultHeld) => Some(Msg::Label(Label::PeekResultHeld)),
            Err(DbError::TxWouldRollBack) => Some(Msg::PeekTxOpen { key: self.open_key(way) }),
            Err(DbError::LockTimeout(_)) => {
                p.state = PeekState::Failed(Msg::Label(Label::PeekLocked));
                None
            }
            Err(_) => {
                p.state = PeekState::Failed(Msg::PeekFailed { error: text });
                None
            }
        };
        if let Some(m) = refused {
            if self.tab().id == id {
                self.peek_close(true);
            } else if let Some(t) = self.tabs.get_mut(id) {
                t.peek = None;
            }
            self.tab_status(id, Notice::new(m, Level::Warning));
        }
    }

    /// Close the active tab's peek; `restore`: the outer rows scrolled back to where they were
    /// (while they are the same rows).
    pub(super) fn peek_close(&mut self, restore: bool) {
        if self.tabs.is_empty() {
            return;
        }
        let t = self.tab_mut();
        let Some(p) = t.peek.take() else { return };
        let same = matches!(&t.results, Results::Rows(rs) if rs.id == p.result) && t.grid.page == p.page;
        if restore && same {
            t.grid.top = p.top;
        }
    }

    /// A peek closes with what it was opened on: the focus out of the grid (or on its query
    /// bar), another tab, other rows, page or columns shown, the outer cursor moved. A read
    /// that stopped without an answer (its session closed) says so in it.
    pub(super) fn sweep_peek(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let active = self.tab().id;
        let focused = self.focus == Focus::Results && !self.bar_focused() && !self.bar_editing();
        for t in self.tabs.iter_mut() {
            let Some(p) = t.peek.as_deref_mut() else { continue };
            if p.asked.is_some() && !t.exec.running.is_some_and(|r| r.peek) {
                p.asked = None;
                p.state = PeekState::Failed(Msg::Label(Label::PeekSessionClosed));
            }
            let same = matches!(&t.results, Results::Rows(rs) if rs.id == p.result) && t.grid.page == p.page;
            let holds = t.id == active
                && focused
                && same
                && t.exec.view == ResultView::Rows
                && t.grid.vis_rev == p.vis_rev
                && t.grid.row == p.anchor;
            if !holds {
                if same {
                    t.grid.top = p.top;
                }
                t.peek = None;
                t.grid.gap = None;
            }
        }
    }

    /// An action while the peek has the keys: its own, and the grid's it takes over; `false`
    /// for any other (it runs as usual).
    pub(super) fn peek_action(&mut self, a: Action) -> bool {
        match a {
            Action::Grid(g) => self.peek_grid(g),
            Action::Relations(RA::Referenced | RA::Referencing) => {
                let Some(open) = self.tab().peek.as_ref().map(|p| p.open.clone()) else { return false };
                self.peek_close(true);
                self.follow_open(open);
            }
            Action::Relations(RA::Peek) => self.peek_key(),
            Action::Relations(RA::PeekClose) => self.peek_close(true),
            Action::Relations(RA::PeekRead) | Action::RunStatement => self.peek_send(),
            Action::Edit(_) => self.peek_read_only(),
            // Its few rows are not searched.
            Action::GridSearch(_) => {}
            _ => return false,
        }
        true
    }

    /// A key that changes rows, in the peek: said, nothing changes.
    fn peek_read_only(&mut self) {
        let key = self.open_key(self.peek_way());
        self.flash(Notice::new(Msg::PeekReadOnly { key }, Level::Info));
    }

    /// Keys no action of the peek claims: one that changes rows in the grid says it is read
    /// only here.
    pub(super) fn peek_forward(&mut self, keys: &[crate::keymap::KeyChord]) {
        if let (Some(Target::Action(Action::Edit(_))), _) = self.keymap.resolve_seq(Ctx::Grid, keys) {
            self.peek_read_only();
        }
    }

    /// A grid key in the peek: on its own rows.
    fn peek_grid(&mut self, g: GridAction) {
        let i18n = &self.i18n;
        let t = self.tabs.active_mut();
        let Some(p) = t.peek.as_deref_mut() else { return };
        let PeekState::Rows(rs) = &p.state else { return };
        let (total, ncols) = (rs.rows.len(), rs.columns.len());
        if total == 0 || ncols == 0 {
            return;
        }
        let grid = &mut p.grid;
        let page = grid.page_rows.max(1) as isize;
        grid.detached = false;
        match g {
            GridAction::Down => grid.move_row(1, total),
            GridAction::Up => grid.move_row(-1, total),
            GridAction::Left => grid.move_col(-1, ncols),
            GridAction::Right => grid.move_col(1, ncols),
            GridAction::PageDown => grid.move_row(page, total),
            GridAction::PageUp => grid.move_row(-page, total),
            GridAction::HalfDown => grid.move_row(page / 2, total),
            GridAction::HalfUp => grid.move_row(-page / 2, total),
            GridAction::Top => grid.row = 0,
            GridAction::Bottom => grid.row = total - 1,
            GridAction::FirstCol => grid.go_to(grid.row, 0),
            GridAction::LastCol => grid.go_to(grid.row, ncols - 1),
            GridAction::ViewCell => {
                let (row, col) = (grid.row.min(total - 1), grid.col.min(ncols - 1));
                if let Some((column, text)) = crate::widgets::grid::viewer_text_of(rs, row, col, i18n) {
                    self.overlays.push(Overlay::CellViewer(Viewer { column, text, scroll: 0, view_h: 1 }));
                }
            }
            GridAction::CopyCell => self.peek_copy(false),
            GridAction::CopyRow => self.peek_copy(true),
            // No selection, no other copy format in a peek.
            GridAction::CopyDefault | GridAction::Select | GridAction::SelectRows | GridAction::SelectAll => {}
        }
    }

    /// `y` / `Y` in the peek: the cursor's value, or its row as TSV with the header line.
    fn peek_copy(&mut self, row: bool) {
        let t = self.tab();
        let Some(PeekState::Rows(rs)) = t.peek.as_deref().map(|p| &p.state) else { return };
        let Some(g) = t.peek.as_deref().map(|p| &p.grid) else { return };
        let (r, c) = (g.row.min(rs.rows.len().saturating_sub(1)), g.col.min(rs.columns.len().saturating_sub(1)));
        let value = |c: usize| match rs.cell(r, c) {
            CellRef::Here(v) => v.clone(),
            _ => None,
        };
        // A value its code page does not let be read whole, or that may have come cut: refused,
        // as any copy refuses it.
        let cols: Vec<usize> = if row { (0..rs.columns.len()).collect() } else { vec![c] };
        let values: Vec<Option<String>> = cols.iter().map(|&c| value(c)).collect();
        for (&c, v) in cols.iter().zip(&values) {
            let m = &rs.columns[c].meta;
            let why = v.as_deref().and_then(|v| {
                export::code_page_refused(&m.name, m.ascii_whole_only, m.undecodable, v)
                    .or_else(|| export::cut_refused(&m.name, m.may_be_cut))
            });
            if let Some(r) = why {
                let (column, reason) = (r.column, self.not_whole_reason(&r.why));
                return self.flash(Notice::new(Msg::CopyNotWhole { column, reason }, Level::Warning));
            }
        }
        let text = if row {
            let columns: Vec<export::Column> = rs
                .columns
                .iter()
                .map(|c| export::Column { name: &c.meta.name, kind: Kind::of_column(&c.meta) })
                .collect();
            let mut w = export::Writer::new(export::Format::Tsv { header: true }, &columns);
            w.rows(&[values.iter().map(|v| v.as_deref()).collect()]);
            w.finish()
        } else {
            values.into_iter().next().flatten().unwrap_or_default()
        };
        match self.deliver(&text) {
            Ok(m) => {
                let method = self.method_text(m);
                let done = if row { Msg::PeekCopiedRow { method } } else { Msg::PeekCopiedCell { method } };
                let done = Notice::new(done, Level::Success);
                self.show_status(done.clone());
                self.flash(done);
            }
            Err(msg) => {
                let failed = Notice::new(msg, Level::Error);
                self.show_status(failed.clone());
                self.flash(failed);
            }
        }
    }

    /// A left click at (x, y) on the results while a peek is open: in it, its cell (a second
    /// click views it), and `true`; elsewhere the peek closes first (the outer rows stay as
    /// they are on screen) and the click acts as usual.
    pub(super) fn peek_click(&mut self, x: u16, y: u16, double: bool) -> bool {
        if self.tabs.is_empty() {
            return false;
        }
        let t = self.tabs.active_mut();
        let Some(p) = t.peek.as_deref_mut() else { return false };
        if !rect_holds(p.area, x, y) {
            self.peek_close(false);
            return false;
        }
        let hit = match &p.state {
            PeekState::Rows(rs) => p.grid.click(x, y, rs.rows.len()),
            _ => false,
        };
        if hit && double {
            self.pointer.last_click = None;
            self.peek_grid(GridAction::ViewCell);
        }
        true
    }

    /// The wheel at (x, y) on the results while a peek is open: over it, its rows scroll
    /// (`true`); elsewhere it closes first and the wheel acts as usual.
    pub(super) fn peek_wheel(&mut self, x: u16, y: u16, rows: isize, chars: isize) -> bool {
        if self.tabs.is_empty() {
            return false;
        }
        let t = self.tabs.active_mut();
        let Some(p) = t.peek.as_deref_mut() else { return false };
        if !rect_holds(p.area, x, y) {
            self.peek_close(false);
            return false;
        }
        if let PeekState::Rows(rs) = &p.state {
            p.grid.scroll(rows, chars, rs.rows.len());
        }
        true
    }
}

/// Whether (x, y) is in `r`.
fn rect_holds(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}
