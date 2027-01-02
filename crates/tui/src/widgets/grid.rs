//! Result grid: virtualized rows, horizontal scroll by character (the columns at the view's
//! edges partly shown), CJK-safe cells. A
//! header shows the column's key marks (PK/FK/UQ) before its name. The
//! grid shows one page of the result at a time ([`GridState::page`]); row
//! numbers stay those of the whole result.
//!
//! New rows not applied yet are shown after the last row read, on the last page: row `i` of the
//! grid is row `i` of the result while `i` is less than the rows read, else new row
//! `i - rows read` ([`GridState::new_rows`]). Read by a row's index, a new row is no row of the
//! result ([`CellRef::Missing`]). The new rows an Apply added come first among them, and the
//! values it wrote show over the rows as read, until the query runs again.

use crate::text::{Align, fit, head, sanitize_cell, slice_cols, width};
use crate::theme;
use datarig_core::driver::{Cell, CellKind, ColumnMeta, KeyMarks, StorageClass, Undecoded};
use datarig_core::edit::{DefaultShown, Value};
use datarig_core::fault::Fault;
use datarig_core::results::{Row, RowStore};
use datarig_i18n::{I18n, Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::ops::Range;

pub const MAX_COL_WIDTH: usize = 40;
/// Characters the view moves sideways per wheel event (and per drag event past its edge).
pub const SIDE_STEP: usize = 4;

#[derive(Clone, Debug)]
pub struct Column {
    pub meta: ColumnMeta,
    pub width: usize,
}

impl Column {
    /// What value `v` of this column shows when it is one the driver could not read as text
    /// ([`ColumnMeta::undecodable`], [`datarig_core::driver::undecoded`]): never the value.
    pub fn not_decoded<'v>(&self, v: &'v str) -> Option<Undecoded<'v>> {
        self.meta.undecodable.then(|| datarig_core::driver::undecoded(v)).flatten()
    }

    /// Value `v` of this column in words when the driver could not decode it (`(not decoded from
    /// its code page) 0xC9A1`), for where a cell is read in full; `None` for any other value.
    pub fn not_decoded_words(&self, v: &str, i18n: &I18n) -> Option<String> {
        let msg = match self.not_decoded(v)? {
            Undecoded::Bytes(bytes) => Msg::ResultsNotDecoded { bytes: bytes.to_string() },
            Undecoded::Utf16(text) => Msg::ResultsNotUtf16 { text: text.to_string() },
        };
        Some(i18n.msg(&msg).to_string())
    }
}

/// The most bytes of a value that are read to tell its kind for its look. Even.
const LOOK_MOST: usize = 4_096;

/// A result: its columns and its rows ([`RowStore`]: a window in memory, the rest spilled).
#[derive(Debug)]
pub struct ResultSet {
    /// Tells this result apart from every other one of the process (a chart follows the result
    /// it was made for).
    pub id: u64,
    pub columns: Vec<Column>,
    pub rows: RowStore,
    pub more: bool,
    /// Rows of it came that are not kept: its temporary file reached its limit, or could not be
    /// written. What it holds is never told as all of its rows.
    pub cut: bool,
    /// Its statement changed rows and is committed in full: how many rows it returned, of which
    /// this holds the first ([`ResultSet::cut`]).
    pub committed: Option<u64>,
    /// How many rows the result has, when the user had them counted.
    pub counted: Option<u64>,
    /// The count was of the rows committed when it ran, which may differ from the rows paged
    /// (not in the snapshot the pages were read in).
    pub counted_now: bool,
    /// How many rows the planner expects the result to have, when the user asked for its
    /// estimate (a table tab's filtered rows): an estimate, never shown as a count.
    pub planner: Option<u64>,
    /// Why the server refused to have these rows' statement planned, once it said so: the
    /// estimate stays off for them, with this reason.
    pub planner_off: Option<String>,
    /// Which transaction every page so far was read in: a count in that same
    /// transaction, when it has one snapshot, counts what the pages show.
    pub pages_in: PagesIn,
    /// Rows of it were read inside the user's transaction, and what became
    /// of that transaction.
    pub tx: Option<TxMark>,
    /// What its values were read in (the session's time zone and character set when its first
    /// page came, and whether a later page came under others): what a copy as SQL judges it by.
    pub read_in: datarig_core::driver::ReadIn,
    /// The dialect of its tab when its first page came: its values are judged by the rules of
    /// that dialect's engine, and refused for SQL once the tab is on another engine.
    pub read_as: datarig_core::sql::dialect::Dialect,
    /// Whether the server of the session that read it reads a time zone offset written after a
    /// time (`ValueRules::zoned_literal` of what that session said of its server when the first
    /// page came; `Unknown(NotChecked)` when it had said nothing yet).
    pub offsets: datarig_core::engine::Support,
    /// How its values read as text were written (a PostgreSQL session's `DateStyle`,
    /// `IntervalStyle` and `TimeZone` when its first page came; `None`: not known, or a later
    /// page came under others): where its `styled` columns' text reads back the same. Known
    /// for `styled` columns only once the server said its statement runs no code that could
    /// change them while it ran (`text_check`).
    pub text_in: Option<datarig_core::driver::TextStyle>,
    /// The settings its first page came in, while the server is asked whether its statement
    /// is on the plain-read allowlist (`DbCommand::CheckRepeat` of that number): a statement
    /// that runs code (a function of the user's, `set_config`, a view's query) may change them
    /// and change them back within itself, which the server never reports.
    pub text_check: Option<(u64, datarig_core::driver::TextStyle)>,
    /// The settings its pages came in, also where [`Self::text_in`] is not known because the server runs code for a
    /// value (a type of an extension): what an Apply reads the values again in. `None` for a statement that calls
    /// what may change them itself, and once a page came under others.
    pub text_came_in: Option<datarig_core::driver::TextStyle>,
    /// The user's changes of its cells and what may change them: kept with the result, so a
    /// parked result keeps its own.
    pub edit: Box<crate::app::edit::EditState>,
    /// The storage classes of its values that their shown form does not say, as the driver said
    /// them page by page (SQLite: [`datarig_core::driver::DbEvent::Classes`]); `None` when a page
    /// came without them (any other engine's, whose values are of their column's type).
    pub classes: Option<datarig_core::results::Classes>,
}

/// Where the pages of a result were read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PagesIn {
    /// No page yet.
    #[default]
    Nothing,
    /// Every page in the user's transaction `n` (the tab's `n`th).
    Block(u64),
    /// Outside the user's transaction, or in more than one.
    Other,
}

/// What a result read inside the user's transaction says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxMark {
    /// The transaction (the tab's `n`th) is still open: the rows may show uncommitted
    /// changes.
    InTx(u64),
    /// It ended, and the app cannot tell it rolled back (a `COMMIT`, a `PREPARE TRANSACTION`).
    Ended,
    /// It rolled back: `ROLLBACK`, a `COMMIT` of an aborted block, a failed `COMMIT`, a session
    /// that ended (lost, closed, switched).
    RolledBack,
}

impl ResultSet {
    /// Another page came while its session wrote text in `now`: under other settings than the
    /// first page's, its rows are not all written in one.
    pub fn text_page(&mut self, now: Option<&datarig_core::driver::TextStyle>) {
        if self.text_in.as_ref() != now {
            self.text_in = None;
        }
        if self.text_came_in.as_ref() != now {
            self.text_came_in = None;
        }
        if self.text_check.as_ref().is_some_and(|(_, s)| Some(s) != now) {
            self.text_check = None;
        }
    }

    /// Its first page came while its session wrote text in `now`, from statement `sql` of an
    /// engine whose classifier rules are `risk`: known at once when no column is `styled`;
    /// else, for a statement the engine may run again as far as its text tells
    /// ([`RiskRules::rerun_style`](datarig_core::engine::RiskRules::rerun_style)), once the
    /// server says the rest (`text_check`, the number `seq` gives; the question to send,
    /// returned); else not known.
    pub fn first_styled(
        &mut self,
        now: Option<&datarig_core::driver::TextStyle>,
        sql: &str,
        risk: &dyn datarig_core::engine::RiskRules,
        seq: &mut u64,
    ) -> Option<(u64, String)> {
        self.text_in = None;
        self.text_came_in = None;
        self.text_check = None;
        let now = now?;
        if !self.columns.iter().any(|c| c.meta.styled) {
            self.text_in = Some(now.clone());
            self.text_came_in = Some(now.clone());
            return None;
        }
        if risk.rerun_style(sql) != Some(true) {
            return None;
        }
        self.text_came_in = Some(now.clone());
        *seq += 1;
        self.text_check = Some((*seq, now.clone()));
        Some((*seq, sql.to_string()))
    }

    /// Rows came while the user's transaction `epoch` is open (`in_block`): the result says so.
    pub fn mark_read(&mut self, in_block: bool, epoch: u64) {
        if in_block && !matches!(self.tx, Some(TxMark::InTx(e)) if e == epoch) {
            self.tx = Some(TxMark::InTx(epoch));
        }
        self.pages_in = match (self.pages_in, in_block) {
            (PagesIn::Nothing, true) => PagesIn::Block(epoch),
            (PagesIn::Block(e), true) if e == epoch => PagesIn::Block(e),
            _ => PagesIn::Other,
        };
    }

    /// The user's transaction `epoch` ended (`end`: how). Whether what an Apply did in it is
    /// gone, with the label that says why.
    pub fn tx_ended(&mut self, epoch: u64, end: crate::app::tabs::TxEnd) -> Option<datarig_i18n::Label> {
        if self.tx == Some(TxMark::InTx(epoch)) {
            use crate::app::tabs::TxEnd;
            // One whose session ended is never committed either.
            let rolled_back = matches!(end, TxEnd::RolledBack | TxEnd::Session);
            self.tx = Some(if rolled_back { TxMark::RolledBack } else { TxMark::Ended });
        }
        self.edit.tx_ended(epoch, end)
    }
}

/// A cell of a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellRef<'a> {
    Here(&'a Cell),
    /// Its row is not in memory (not loaded yet, or the spill file could not be read): the
    /// value is unknown, never shown as empty or NULL.
    NotRead,
    /// No such row or column.
    Missing,
}

impl ResultSet {
    /// Column width = min(max(header width, first-page value widths), 40).
    pub fn new(cols: Vec<ColumnMeta>, rows: RowStore, more: bool, null_label: &str) -> Self {
        let first = rows.resident();
        let columns = cols
            .into_iter()
            .enumerate()
            .map(|(i, meta)| {
                let header = width(&meta.name).max(width(&meta.type_name));
                let vals = first
                    .clone()
                    .map(|r| match rows.row(r) {
                        Row::Here(r) => match r.get(i) {
                            Some(Some(v)) => width(&sanitize_cell(head(v, MAX_COL_WIDTH))),
                            _ => width(null_label),
                        },
                        _ => 0,
                    })
                    .max()
                    .unwrap_or(0);
                Column { meta, width: header.max(vals).clamp(1, MAX_COL_WIDTH) }
            })
            .collect();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            id,
            columns,
            rows,
            more,
            cut: false,
            committed: None,
            counted: None,
            counted_now: false,
            planner: None,
            planner_off: None,
            pages_in: PagesIn::Nothing,
            tx: None,
            read_in: Default::default(),
            read_as: Default::default(),
            offsets: datarig_core::engine::Fact::Unknown(datarig_core::engine::Why::NotChecked),
            text_in: None,
            text_check: None,
            text_came_in: None,
            edit: Default::default(),
            classes: None,
        }
    }

    /// The storage class of the value at `row` of column `col`, shown as `v`, as read: `None`
    /// when the driver did not say its result's classes, or the cell holds a change not applied
    /// (typed, pasted), which is no value read.
    pub fn class(&self, row: usize, col: usize, v: &str) -> Option<datarig_core::driver::StorageClass> {
        self.over(row, col).is_none().then(|| self.class_read(row, col, v))?
    }

    /// The storage class of the value `v` as read at `row` of column `col`, also below a change
    /// ([`ResultSet::class`]).
    pub fn class_read(&self, row: usize, col: usize, v: &str) -> Option<datarig_core::driver::StorageClass> {
        self.classes.as_ref().map(|classes| classes.of(row, col, v))
    }

    /// The kind value `v` at `row` of column `col` is shown as ([`ColumnMeta::cell_kind`]): told
    /// by its own storage class where its column's values are.
    pub fn cell_kind(&self, row: usize, col: usize, v: &str) -> CellKind {
        self.columns.get(col).map_or(CellKind::Plain, |c| c.meta.cell_kind(v, || self.class_look(row, col, v)))
    }

    /// [`ResultSet::class`] for the look of the cell only, which each frame asks: of a long value only the start is
    /// read. No number is that long; one that starts as binary data does for so long is taken for it.
    fn class_look(&self, row: usize, col: usize, v: &str) -> Option<StorageClass> {
        if v.len() <= LOOK_MOST {
            return self.class(row, col, v);
        }
        // An even length, as the digits of binary data come in pairs.
        let cut = (0..=LOOK_MOST).rev().step_by(2).find(|&i| v.is_char_boundary(i)).unwrap_or(0);
        match self.class(row, col, &v[..cut])? {
            StorageClass::Integer | StorageClass::Real => Some(StorageClass::Text),
            class => Some(class),
        }
    }

    /// `style` as drawn over the cell at `row` of column `col` after its value (a match of the
    /// search, the pointer's): where it sets the text's colour it stands in for the kind's look,
    /// whose dimness (the `terminal` theme's structured values) goes with it. A cell dim for
    /// another reason (its row is to be deleted) stays as it is.
    pub fn over_kind(&self, row: usize, col: usize, style: Style) -> Style {
        let deleted =
            || self.edit.batch.deleted(row) || self.edit.applied.as_ref().is_some_and(|a| a.deleted.contains(&row));
        let as_read = row < self.rows.len() && self.over(row, col).is_none() && !deleted();
        if style.fg.is_some() && as_read { style.remove_modifier(Modifier::DIM) } else { style }
    }

    /// Another page of rows read, whose first row is row `first`, and the classes the driver
    /// said of its values: kept, or (said of no value of it) the result's classes no longer known.
    pub fn classes_page(&mut self, first: usize, classes: Option<&datarig_core::driver::StorageClasses>) {
        match (self.classes.as_mut(), classes) {
            (Some(known), Some(page)) => known.add(first, page),
            _ => self.classes = None,
        }
    }

    /// How many rows the result has, when that is known: all of them are fetched, or the
    /// user had them counted.
    pub fn total(&self) -> Option<u64> {
        if self.more { self.counted } else { Some(self.rows.len() as u64) }
    }

    /// Rows in memory only (tests, and results that never grow).
    pub fn in_memory(cols: Vec<ColumnMeta>, rows: Vec<Vec<Cell>>, more: bool, null_label: &str) -> Self {
        Self::new(cols, RowStore::in_memory(rows), more, null_label)
    }

    pub fn cell(&self, row: usize, col: usize) -> CellRef<'_> {
        match self.rows.row(row) {
            Row::Here(r) => r.get(col).map_or(CellRef::Missing, CellRef::Here),
            Row::NotRead => CellRef::NotRead,
            Row::Missing => CellRef::Missing,
        }
    }

    /// What the grid shows instead of the value as read in cell (`row`, `col`) of a row read:
    /// a pending value, else what an Apply wrote there (or the table holds since), or that a
    /// run shows it. `None`: the value as read.
    pub fn over(&self, row: usize, col: usize) -> Option<Over<'_>> {
        if row >= self.rows.len() {
            return None;
        }
        if let Some(v) = self.edit.batch.value(row, col) {
            return Some(Over::Pending(v));
        }
        let a = self.edit.applied.as_deref()?;
        if a.rerun.contains(&(row, col)) {
            return Some(Over::Rerun);
        }
        a.set.get(&row)?.get(&col).map(Over::Applied)
    }

    /// Cell (`row`, `col`) as the grid shows it: the value as read, or the value over it.
    pub fn shown(&self, row: usize, col: usize) -> Shown<'_> {
        match self.over(row, col) {
            Some(o) => match o.cell() {
                Some(v) => Shown::Text(v),
                None if o == Over::Rerun => Shown::Label(Label::EditRerunToSee),
                None => Shown::Label(Label::EditDefault),
            },
            None => match self.cell(row, col) {
                CellRef::Here(c) => Shown::Text(c.as_deref()),
                CellRef::NotRead => Shown::NotRead,
                CellRef::Missing => Shown::Missing,
            },
        }
    }
}

/// A cell as the grid shows it ([`ResultSet::shown`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown<'a> {
    /// A value (`None`: NULL).
    Text(Option<&'a str>),
    /// No value yet, said by this label (`default`, `re-run to see`).
    Label(Label),
    NotRead,
    Missing,
}

/// What the grid shows over a value as read ([`ResultSet::over`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over<'a> {
    /// A change not applied yet.
    Pending(&'a Value),
    /// What an Apply wrote, or the table returned for it (`Value::Default`: not known).
    Applied(&'a Value),
    /// The table returned it in another form than the result shows: only a run shows it.
    Rerun,
}

impl<'a> Over<'a> {
    /// Its value as a cell (`Some(None)`: NULL); `None` when it has none to show (a DEFAULT, a
    /// value only a run shows).
    pub fn cell(self) -> Option<Option<&'a str>> {
        match self {
            Over::Pending(Value::Text(v)) | Over::Applied(Value::Text(v)) => Some(Some(v)),
            Over::Pending(Value::Null) | Over::Applied(Value::Null) => Some(None),
            _ => None,
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct GridState {
    pub row: usize,
    pub col: usize,
    pub top: usize,
    /// How many characters of the row of all columns (each `"│ " + value + " "`) the view
    /// starts after, right of the row-number gutter.
    pub x_off: usize,
    /// By result column, where it starts and ends in that row (a hidden one: no room), and how
    /// wide the whole row is (set on render).
    pub col_at: Vec<(usize, usize)>,
    pub row_w: usize,
    /// How many characters of it the view shows (set on render).
    pub view_w: u16,
    /// The column whose separator is hidden left of the view, as drawn last (it shows a part).
    pub cut_col: Option<usize>,
    /// Visible data rows (set on render).
    pub page_rows: usize,
    /// Where a selection started (`v`, `V`, a drag): the range is from here to the cursor.
    pub anchor: Option<(usize, usize)>,
    /// What the selection spans ([`Shape`]); only meaningful with an `anchor`.
    pub shape: Shape,
    /// The row-number gutter's columns (x from, x to) and the headers' first row, as drawn
    /// last (a click there selects whole rows or whole columns).
    pub gutter_x: (u16, u16),
    pub header_y: u16,
    /// Hit-test info from the last render: (x_start, x_end, column index) of the part of each
    /// column on screen, data origin y.
    pub hit_cols: Vec<(u16, u16, usize)>,
    /// The sort zones of the headers (a table tab's: a click there sorts by the column), as
    /// drawn last: (x_start, x_end, column index), all on the headers' first row.
    pub sort_zones: Vec<(u16, u16, usize)>,
    pub data_y: u16,
    /// The last render could not read the rows it shows from the result's spill file.
    pub read_error: Option<Fault>,
    /// The page shown (from 0), of [`GridState::page_size`] rows each.
    pub page: usize,
    /// Rows per page; 0: the whole result is one page.
    pub page_size: usize,
    /// The view was scrolled by the wheel: it stays where it was put, even with
    /// the selected cell off screen, until a key or a click moves the selection (which brings
    /// the view back to it).
    pub detached: bool,
    /// How many cells (a column's part on screen on one row, its header's two rows counted as
    /// one) the last render drew: the benchmark's measure of a frame's work.
    pub drawn_cells: usize,
    /// A search's match the next render shows: (row, column, where the match starts in the
    /// cell's text as drawn, in columns). Taken by that render; only for the cursor's cell.
    pub reveal: Option<(usize, usize, usize)>,
    /// How many new rows the grid shows after the result's last row read (set on render and by
    /// every edit).
    pub new_rows: usize,
    /// By result column, whether it is hidden from the grid (a table's view; a column past its
    /// end is shown). Hidden columns are not drawn and the cursor never rests on one; every
    /// selection, copy, paste and search takes the shown columns only.
    pub hidden: Vec<bool>,
    /// The order the columns are shown in ([`ColOrder`]): only [`GridState::set_order`] and
    /// [`GridState::move_cols`] change it.
    order: ColOrder,
    /// Changes whenever [`GridState::hidden`] or the order does: what was worked out over the
    /// shown columns
    /// (a paste waiting for its yes, a search's matches) holds only while it is the same.
    pub vis_rev: u64,
    /// A column picked in the inspector (which lists every column) that the grid does not
    /// show, with the grid's column it was picked at: the inspector shows it until the grid's
    /// cell is moved to a column ([`GridState::go_to`], [`GridState::move_col`]) or the columns
    /// shown change, and only while the grid's cell is on that column.
    pub inspect: Option<(usize, usize)>,
    /// A peek drawn right below a row ([`Gap`]): set by the caller before each render, laid
    /// out by it (where it is and how high); the rows after it move down.
    pub gap: Option<Gap>,
}

/// The lines a peek takes below row `after` of the grid: what it holds asks for its height,
/// the render says where it is (`y`) and how high it is (`height`, 0: not drawn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub after: usize,
    pub body: GapBody,
    pub y: u16,
    pub height: u16,
}

/// What a peek holds: rows of a grid (their count), or lines of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapBody {
    Rows(usize),
    Text(usize),
}

/// The least data lines a grid needs for a peek: the cursor's row, a peek of one row (5 lines)
/// and one line more.
pub const PEEK_MIN_LINES: usize = 7;

/// The rows a peek of `rows` rows shows in a grid of `lines` data lines: at most 8, at most half
/// the lines, leaving the cursor's row and one more line; never under 1.
pub fn peek_rows(rows: usize, lines: usize) -> usize {
    rows.min(8).min(lines / 2).min(lines.saturating_sub(6)).max(1)
}

impl Gap {
    /// A peek below row `after` holding `body`, not laid out yet.
    pub fn new(after: usize, body: GapBody) -> Self {
        Self { after, body, y: 0, height: 0 }
    }

    /// Its height in a grid of `lines` data lines: a title rule, the rows with their two header
    /// lines, a bottom rule; or the rules around one to three lines of text.
    pub fn height_in(&self, lines: usize) -> u16 {
        match self.body {
            GapBody::Rows(n) => (peek_rows(n, lines) + 4) as u16,
            GapBody::Text(n) => (n.clamp(1, 3) + 2) as u16,
        }
    }

    /// Whether screen line `y` is one of its lines, as laid out last.
    pub fn holds(&self, y: u16) -> bool {
        self.height > 0 && y >= self.y && y < self.y + self.height
    }
}

/// What a grid selection spans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// The rectangle between the anchor and the cursor (`v`, a drag over cells).
    #[default]
    Cells,
    /// Whole rows, from the anchor's row to the cursor's (`V`, the row-number gutter).
    Rows,
    /// Whole columns, from the anchor's column to the cursor's, every fetched row (a header).
    Cols,
}

/// The order a grid shows its result's columns in. A column is known by its place in the result
/// everywhere (the cursor, an edit, a value's class); its place on screen is only asked here. The
/// query's order until the user moves a column. Hidden columns have their places too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColOrder {
    /// By place on screen, the result column there; empty for the query's order. Always each of
    /// `0..len` once, so a column past its end is shown in its place in the result.
    at: Vec<usize>,
    /// By result column, its place on screen (`at` the other way round).
    place: Vec<usize>,
}

impl ColOrder {
    /// The order that shows result column `at[i]` in place `i`; `None` unless `at` holds each of
    /// `0..at.len()` once.
    pub fn new(at: Vec<usize>) -> Option<Self> {
        let mut place = vec![usize::MAX; at.len()];
        for (i, &c) in at.iter().enumerate() {
            let p = place.get_mut(c).filter(|p| **p == usize::MAX)?;
            *p = i;
        }
        if at.iter().enumerate().all(|(i, &c)| i == c) {
            return Some(Self::default());
        }
        Some(Self { at, place })
    }

    /// Whether the columns are shown in the query's order.
    pub fn is_query(&self) -> bool {
        self.at.is_empty()
    }

    /// The place on screen of result column `col`.
    pub fn place(&self, col: usize) -> usize {
        self.place.get(col).copied().unwrap_or(col)
    }

    /// The result column in place `place` on screen.
    pub fn at(&self, place: usize) -> usize {
        self.at.get(place).copied().unwrap_or(place)
    }

    /// The columns of a result of `total`, in the order shown (hidden ones too).
    pub fn cols(&self, total: usize) -> impl DoubleEndedIterator<Item = usize> + '_ {
        (0..total.max(self.at.len())).map(|p| self.at(p)).filter(move |&c| c < total)
    }
}

/// The columns a selection takes, as result columns in the order the grid shows them; hidden ones
/// between its ends are among them, in their places. No range of numbers: the columns side by
/// side on screen need not be so in the result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColSpan(Vec<usize>);

impl ColSpan {
    /// Column `col` alone.
    pub fn one(col: usize) -> Self {
        Self(vec![col])
    }

    pub fn contains(&self, col: usize) -> bool {
        self.0.contains(&col)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.0.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Its first column on screen (hidden or not).
    pub fn first(&self) -> Option<usize> {
        self.0.first().copied()
    }
}

/// Where [`GridState::move_cols`] takes columns on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColMove {
    /// Past the next shown column on that side.
    Left,
    Right,
    /// Before or after every other column.
    First,
    Last,
    /// Right before or after this column (one of those moved: nowhere).
    Before(usize),
    After(usize),
}

impl Shape {
    /// The rows and columns between `anchor` and `cursor` in this shape, of a result of
    /// `total` rows and `ncols` columns shown in `order`.
    pub fn span(
        self,
        anchor: (usize, usize),
        cursor: (usize, usize),
        total: usize,
        ncols: usize,
        order: &ColOrder,
    ) -> (Range<usize>, ColSpan) {
        let rows = match self {
            Shape::Cells | Shape::Rows => crate::app::copy::rows_between(anchor.0, cursor.0),
            Shape::Cols => 0..total,
        };
        (rows, ColSpan(order.cols(ncols).filter(|&c| self.takes_col(c, anchor.1, cursor.1, order)).collect()))
    }

    /// Whether column `c` is between the columns `anchor` and `cursor` on screen in this shape.
    fn takes_col(self, c: usize, anchor: usize, cursor: usize, order: &ColOrder) -> bool {
        let (a, b) = (order.place(anchor), order.place(cursor));
        self == Shape::Rows || (a.min(b)..=a.max(b)).contains(&order.place(c))
    }
}

impl GridState {
    /// A grid on page 0 with `page_size` rows a page (0: one page), drawn `page_rows` high.
    pub fn paged(page_size: usize, page_rows: usize) -> Self {
        Self { page_size, page_rows, ..Self::default() }
    }

    /// The rows the grid shows of a result of `total` rows read: its page (the last one when the
    /// page is past the end), the new rows after the last page's rows.
    pub fn window(&self, total: usize) -> std::ops::Range<usize> {
        if self.page_size == 0 || total == 0 {
            return 0..total + self.new_rows;
        }
        let last = (total - 1) / self.page_size;
        let start = self.page.min(last) * self.page_size;
        let end = (start + self.page_size).min(total);
        start..if end == total { total + self.new_rows } else { end }
    }

    /// `added` rows were read after the `read` there were: a cursor, a view or a selection's
    /// anchor among the new rows (shown after the rows read) stays on the same new row, and the
    /// page shown is the cursor's. A selection from a row read to a new row goes (it would take
    /// in the rows that came).
    pub fn rows_came(&mut self, read: usize, added: usize) {
        if added == 0 || self.new_rows == 0 {
            return;
        }
        let on_new = self.row >= read;
        if self.shape != Shape::Cols && self.anchor.is_some_and(|(r, _)| (r >= read) != on_new) {
            self.anchor = None;
        }
        let shift = |r: &mut usize| {
            if *r >= read {
                *r += added;
            }
        };
        shift(&mut self.row);
        shift(&mut self.top);
        if let Some((r, _)) = self.anchor.as_mut() {
            shift(r);
        }
        if on_new && self.page_size > 0 {
            self.page = (read + added - 1) / self.page_size;
        }
    }

    /// Show page `page`: the cursor goes to its first row, a selected range goes.
    pub fn set_page(&mut self, page: usize) {
        self.page = page;
        self.row = page * self.page_size;
        self.top = self.row;
        self.anchor = None;
        self.detached = false;
    }

    /// Scroll the view `rows` rows and `chars` characters (the wheel): the selected cell
    /// stays on its data row, the view stops at the page's ends and at the columns' ends
    /// (as drawn last) and fetches nothing.
    pub fn scroll(&mut self, rows: isize, chars: isize, total: usize) {
        let w = self.window(total);
        let last_top = w.end.saturating_sub(self.page_rows.max(1)).max(w.start);
        self.top = (self.top as isize + rows).clamp(w.start as isize, last_top as isize) as usize;
        self.x_off = self.x_off.saturating_add_signed(chars).min(self.x_max());
        self.detached = true;
    }

    /// The farthest the view can be scrolled right: the last column's end at the view's right
    /// edge (as laid out last).
    pub fn x_max(&self) -> usize {
        self.row_w.saturating_sub(self.view_w as usize)
    }

    /// Bring the selected column into view, moving the view as little as it takes: a column
    /// cut on the left shows from its start, one cut on the right up to its end, one wider
    /// than the view from its start unless it fills the view already. A column already whole
    /// on screen moves nothing.
    fn follow(&mut self) {
        let Some(&(start, end)) = self.col_at.get(self.col) else { return };
        let view = self.view_w as usize;
        if end - start > view {
            if !(start <= self.x_off && self.x_off + view <= end) {
                self.x_off = start;
            }
        } else if start < self.x_off {
            self.x_off = start;
        } else if end > self.x_off + view {
            self.x_off = end - view;
        }
    }

    /// Whether column `x` of the screen is left or right of the view (as laid out last).
    pub fn beside(&self, x: u16) -> bool {
        x < self.gutter_x.1 || x >= self.gutter_x.1 + self.view_w
    }

    /// A drag at column `x` of the screen past the left or right edge of the view: the view
    /// moves [`SIDE_STEP`] characters that way and the cursor goes to the column at that edge
    /// that shows whole (the one cut there when none does). `None` within the view.
    pub fn drag_edge(&mut self, x: u16) -> Option<usize> {
        // The shown columns in the order shown, each with where it starts and ends.
        let cols: Vec<(usize, usize, usize)> =
            self.shown_cols(self.col_at.len()).into_iter().map(|c| (c, self.col_at[c].0, self.col_at[c].1)).collect();
        let last = cols.last()?.0;
        let (from, view) = (self.gutter_x.1, self.view_w as usize);
        let at = |vx: usize| cols.iter().find(|&&(_, _, end)| end > vx).map_or(last, |&(c, ..)| c);
        if x < from {
            self.x_off = self.x_off.saturating_sub(SIDE_STEP);
            let x_off = self.x_off;
            let whole = cols.iter().find(|&&(_, start, end)| start >= x_off && end <= x_off + view);
            Some(whole.map_or_else(|| at(x_off), |&(c, ..)| c))
        } else if x >= from + self.view_w {
            self.x_off = (self.x_off + SIDE_STEP).min(self.x_max());
            let x_off = self.x_off;
            let whole = cols.iter().rev().find(|&&(_, start, end)| start >= x_off && end <= x_off + view);
            Some(whole.map_or_else(|| at((x_off + view).saturating_sub(1)), |&(c, ..)| c))
        } else {
            None
        }
    }

    pub fn move_row(&mut self, delta: isize, total: usize) {
        self.detached = false;
        let w = self.window(total);
        if w.is_empty() {
            return;
        }
        self.row = (self.row as isize + delta).clamp(w.start as isize, w.end as isize - 1) as usize;
    }

    /// Move the cursor `delta` shown columns (of `total`) on screen, hidden ones stepped over; it
    /// stops at the first and the last shown one.
    pub fn move_col(&mut self, delta: isize, total: usize) {
        self.detached = false;
        self.inspect = None;
        if total == 0 {
            return;
        }
        let mut c = self.col.min(total - 1);
        for _ in 0..delta.unsigned_abs() {
            let next = if delta < 0 { self.shown_before(c, total) } else { self.shown_after(c, total) };
            match next {
                Some(x) => c = x,
                None => break,
            }
        }
        self.col = if self.shown(c) { c } else { self.nearest_shown(c, total).unwrap_or(c) };
    }

    /// The column the inspector shows of the cursor's row: the grid's, or a hidden one picked
    /// there ([`GridState::inspect`]).
    pub fn inspected(&self) -> usize {
        self.inspect.filter(|&(_, at)| at == self.col).map_or(self.col, |(c, _)| c)
    }

    /// The grid's cell moves to row `row`, column `col` (a key, a click, a jump): a column the
    /// inspector picked is dropped, so that it shows the grid's cell again.
    pub fn go_to(&mut self, row: usize, col: usize) {
        (self.row, self.col) = (row, col);
        self.inspect = None;
    }

    /// Column `c` (of `total`) picked in the inspector: a shown one moves the grid's cell
    /// there, a hidden one is the inspector's only (the grid's cell stays on a shown column).
    pub fn inspect_col(&mut self, c: usize, total: usize) {
        if c >= total {
            return;
        }
        self.detached = false;
        if self.shown(c) {
            self.col = c;
            self.inspect = None;
        } else {
            self.inspect = Some((c, self.col));
        }
    }

    /// Whether column `c` is shown (not hidden from the grid).
    pub fn shown(&self, c: usize) -> bool {
        !self.hidden.get(c).copied().unwrap_or(false)
    }

    /// The order the columns are shown in.
    pub fn order(&self) -> &ColOrder {
        &self.order
    }

    /// The shown columns of `total`, in the order shown: where the grid's own positions (a
    /// copy's columns, a search's) go in the result.
    pub fn shown_cols(&self, total: usize) -> Vec<usize> {
        self.order.cols(total).filter(|&c| self.shown(c)).collect()
    }

    /// The shown columns of `total` from column `col` to the last one on screen: where the values
    /// of a paste at `col` go.
    pub fn shown_from(&self, col: usize, total: usize) -> Vec<usize> {
        let from = self.order.place(col);
        self.order.cols(total).filter(|&c| self.order.place(c) >= from && self.shown(c)).collect()
    }

    /// The shown columns among `cols` (a selection's), in the order shown.
    pub fn shown_in(&self, cols: &ColSpan) -> Vec<usize> {
        cols.iter().filter(|&c| self.shown(c)).collect()
    }

    /// The first shown column of `total` on screen (`None`: every one is hidden).
    pub fn first_shown(&self, total: usize) -> Option<usize> {
        self.order.cols(total).find(|&c| self.shown(c))
    }

    /// The last shown column of `total` on screen.
    pub fn last_shown(&self, total: usize) -> Option<usize> {
        self.order.cols(total).rev().find(|&c| self.shown(c))
    }

    /// The next shown column of `total` right of column `col` on screen.
    pub fn shown_after(&self, col: usize, total: usize) -> Option<usize> {
        let at = self.order.place(col);
        self.order.cols(total).find(|&c| self.order.place(c) > at && self.shown(c))
    }

    /// The next shown column of `total` left of column `col` on screen.
    pub fn shown_before(&self, col: usize, total: usize) -> Option<usize> {
        let at = self.order.place(col);
        self.order.cols(total).rev().find(|&c| self.order.place(c) < at && self.shown(c))
    }

    /// The shown column nearest column `c` on screen: itself, else the next one right of it, else
    /// the one left of it.
    pub fn nearest_shown(&self, c: usize, total: usize) -> Option<usize> {
        let own = (c < total && self.shown(c)).then_some(c);
        own.or_else(|| self.shown_after(c, total)).or_else(|| self.shown_before(c, total))
    }

    /// Show the columns in `order` from now on (never a change of the result). A selection goes:
    /// what lies between its ends is another set of columns now. The revision changes when the
    /// order did.
    pub fn set_order(&mut self, order: ColOrder) -> bool {
        if order == self.order {
            return false;
        }
        self.order = order;
        self.vis_rev += 1;
        self.anchor = None;
        self.detached = false;
        true
    }

    /// Move the columns selected as whole columns, else the cursor's, on screen (`to`): the
    /// cursor stays on its column, and so does a selection of whole columns; any other goes. A
    /// hidden column within the ones moved goes with them, one stepped over stays where it is.
    /// Whether anything moved.
    pub fn move_cols(&mut self, to: ColMove, total: usize) -> bool {
        let Some(order) = self.moved(to, total) else { return false };
        let whole = self.anchor.filter(|_| self.shape == Shape::Cols);
        self.set_order(order);
        self.anchor = whole;
        true
    }

    /// The order [`GridState::move_cols`] makes; `None` when nothing moves.
    fn moved(&self, to: ColMove, total: usize) -> Option<ColOrder> {
        if self.col >= total {
            return None;
        }
        let whole = self.anchor.filter(|_| self.shape == Shape::Cols);
        let from = whole.map_or(self.col, |(_, c)| c);
        let (_, block) = Shape::Cols.span((0, from), (0, self.col), 0, total, &self.order);
        let (first, last) = (block.iter().next()?, block.iter().next_back()?);
        // The others, and how many of them come before the block then.
        let rest: Vec<usize> = self.order.cols(total).filter(|&c| !block.contains(c)).collect();
        let at = |col: usize| rest.iter().position(|&c| c == col);
        let before = match to {
            ColMove::First => 0,
            ColMove::Last => rest.len(),
            ColMove::Left => at(self.shown_before(first, total)?)?,
            ColMove::Right => at(self.shown_after(last, total)?)? + 1,
            ColMove::Before(col) => at(col)?,
            ColMove::After(col) => at(col)? + 1,
        };
        let (left, right) = rest.split_at(before);
        let at: Vec<usize> = left.iter().copied().chain(block.iter()).chain(right.iter().copied()).collect();
        ColOrder::new(at).filter(|order| *order != self.order)
    }

    /// Where columns let go at column `x` of the screen go: before the column there or after it,
    /// whichever side is nearer; past the columns drawn last, the end on that side.
    pub fn drop_at(&self, x: u16) -> Option<ColMove> {
        let (first, last) = (self.hit_cols.first()?, self.hit_cols.last()?);
        if x < first.0 {
            return Some(ColMove::Before(first.2));
        }
        let Some(&(a, b, c)) = self.hit_cols.iter().find(|(_, b, _)| x < *b) else {
            return Some(ColMove::After(last.2));
        };
        Some(if x < a + (b - a) / 2 { ColMove::Before(c) } else { ColMove::After(c) })
    }

    /// Where on screen the columns moved `to` would go in (the separator there, as drawn last);
    /// `None` when they would stay where they are.
    pub fn drop_x(&self, to: ColMove, total: usize) -> Option<u16> {
        self.moved(to, total)?;
        let edge = |col: usize| self.hit_cols.iter().find(|h| h.2 == col);
        match to {
            ColMove::Before(col) => edge(col).map(|h| h.0),
            ColMove::After(col) => edge(col).map(|h| h.1.min((self.gutter_x.1 + self.view_w).saturating_sub(1))),
            _ => None,
        }
    }

    /// The view one step ([`SIDE_STEP`]) towards column `x` of the screen when that is past its
    /// left or right edge, the cursor left where it is.
    pub fn scroll_towards(&mut self, x: u16) {
        if self.beside(x) {
            let left = x < self.gutter_x.1;
            let to = if left { self.x_off.saturating_sub(SIDE_STEP) } else { self.x_off + SIDE_STEP };
            self.x_off = to.min(self.x_max());
            self.detached = true;
        }
    }

    /// The columns of `total` hidden become `hidden` (by result column): the cursor and the
    /// selection's anchor move off a hidden column to the nearest shown one, and the revision
    /// changes when anything did.
    pub fn set_hidden(&mut self, hidden: Vec<bool>, total: usize) {
        if hidden == self.hidden {
            return;
        }
        self.hidden = hidden;
        self.vis_rev += 1;
        self.inspect = None;
        if let Some(c) = self.nearest_shown(self.col, total) {
            self.col = c;
        }
        if let Some((r, c)) = self.anchor
            && !self.shown(c)
        {
            self.anchor = self.nearest_shown(c, total).map(|c| (r, c));
        }
    }

    /// The cursor is on the last row of its page.
    pub fn at_page_end(&self, total: usize) -> bool {
        self.window(total).end == self.row + 1
    }

    /// The data row screen line `y` is of, as laid out last: counted from the view's top past a
    /// peek's lines (`None` above the rows and on a peek's lines). Past the last line drawn it
    /// goes on counting, as the rows would.
    pub fn row_at(&self, y: u16) -> Option<usize> {
        if y < self.data_y {
            return None;
        }
        let mut off = (y - self.data_y) as usize;
        if let Some(g) = self.gap.filter(|g| g.height > 0) {
            if g.holds(y) {
                return None;
            }
            if y >= g.y + g.height {
                off -= g.height as usize;
            }
        }
        Some(self.top + off)
    }

    /// The screen line data row `row` was drawn on last (after a peek's lines when it is below
    /// one), if it was.
    pub fn row_y(&self, row: usize) -> Option<u16> {
        if row < self.top || row >= self.top + self.page_rows {
            return None;
        }
        let below = self.gap.filter(|g| g.height > 0 && row > g.after).map_or(0, |g| g.height);
        Some(self.data_y + (row - self.top) as u16 + below)
    }

    /// The cell at (x, y) as drawn last, if there is one.
    pub fn cell_at(&self, x: u16, y: u16, total: usize) -> Option<(usize, usize)> {
        let r = self.row_at(y)?;
        if r >= self.window(total).end {
            return None;
        }
        self.hit_cols.iter().find(|(a, b, _)| x >= *a && x < *b).map(|&(_, _, c)| (r, c))
    }

    /// Where cell (row, col) was drawn last (between its separators; of a column at an edge of
    /// the view, the part on screen), if it was.
    pub fn cell_rect(&self, row: usize, col: usize, total: usize) -> Option<Rect> {
        let shown = self.top..(self.top + self.page_rows).min(self.window(total).end);
        let &(a, b, _) = self.hit_cols.iter().find(|h| h.2 == col).filter(|_| shown.contains(&row))?;
        let x = if self.cut_col == Some(col) { a } else { a + 1 };
        Some(Rect::new(x, self.row_y(row)?, b.saturating_sub(x), 1)).filter(|r| r.width > 0)
    }

    /// Where a drag at (x, y) takes the cursor: the cell there, clamped to
    /// the result; past an edge of the grid one row or column beyond the last one shown, so
    /// the grid scrolls that way (over rows not in memory too: drawing reads them).
    pub fn drag_target(&self, x: u16, y: u16, total: usize, cols: usize) -> (usize, usize) {
        let w = self.window(total);
        let last_row = w.end.saturating_sub(1);
        let row = if y < self.data_y {
            self.top.saturating_sub(1).max(w.start)
        } else {
            // On a peek's lines: the row it is below.
            let r = self.row_at(y).or(self.gap.map(|g| g.after)).unwrap_or(self.top);
            if r >= self.top + self.page_rows.max(1) {
                (self.top + self.page_rows).min(last_row)
            } else {
                r.min(last_row)
            }
        };
        let (first, last) = match (self.hit_cols.first(), self.hit_cols.last()) {
            (Some(f), Some(l)) => (*f, *l),
            _ => return (row, self.col),
        };
        let col = if x < first.0 {
            self.shown_before(first.2, cols).unwrap_or(first.2)
        } else if x >= last.1 {
            self.shown_after(last.2, cols).unwrap_or(last.2)
        } else {
            self.hit_cols.iter().find(|(a, b, _)| x >= *a && x < *b).map_or(self.col, |&(_, _, c)| c)
        };
        (row, col)
    }

    /// The selected rows and columns of a result of `total` rows and `ncols` columns, if
    /// something is selected: whole rows span every column, whole columns every fetched row. The
    /// columns are those between its ends on screen, hidden ones too ([`ColSpan`]).
    pub fn selection(&self, total: usize, ncols: usize) -> Option<(Range<usize>, ColSpan)> {
        self.anchor.map(|a| self.shape.span(a, (self.row, self.col), total, ncols, &self.order))
    }

    /// Whether (row, col) is in the selected range.
    pub fn in_range(&self, (row, col): (usize, usize), total: usize, ncols: usize) -> bool {
        self.anchor.is_some_and(|a| {
            let rows = match self.shape {
                Shape::Cols => 0..total,
                _ => crate::app::copy::rows_between(a.0, self.row),
            };
            rows.contains(&row) && col < ncols && self.shape.takes_col(col, a.1, self.col, &self.order)
        })
    }

    /// The row whose number is at (x, y) in the gutter, as drawn last.
    pub fn gutter_row(&self, x: u16, y: u16, total: usize) -> Option<usize> {
        if x < self.gutter_x.0 || x >= self.gutter_x.1 {
            return None;
        }
        self.drawn_row(y, total)
    }

    /// The row on screen line `y`, as drawn last, whatever stands there.
    pub fn drawn_row(&self, y: u16, total: usize) -> Option<usize> {
        self.row_at(y).filter(|r| *r < self.window(total).end)
    }

    /// The column whose sort zone is at (x, y), as drawn last (only a table tab's grid has
    /// them).
    pub fn sort_zone_col(&self, x: u16, y: u16) -> Option<usize> {
        if y != self.header_y || y >= self.data_y {
            return None;
        }
        self.sort_zones.iter().find(|(a, b, _)| x >= *a && x < *b).map(|&(_, _, c)| c)
    }

    /// The column whose header is at (x, y), as drawn last.
    pub fn header_col(&self, x: u16, y: u16) -> Option<usize> {
        if y < self.header_y || y >= self.data_y {
            return None;
        }
        self.hit_cols.iter().find(|(a, b, _)| x >= *a && x < *b).map(|&(_, _, c)| c)
    }

    /// Select whole rows or columns (`shape`) from `anchor` (row, column) to the cursor at
    /// `to`; `extend` keeps an anchor there is (Shift+click).
    pub fn select_whole(&mut self, shape: Shape, to: (usize, usize), extend: bool) {
        let keep = extend && self.anchor.is_some();
        if !keep {
            self.anchor = Some(to);
        }
        self.shape = shape;
        self.go_to(to.0, to.1);
        self.detached = false;
    }

    pub fn click(&mut self, x: u16, y: u16, total: usize) -> bool {
        let Some(r) = self.row_at(y) else { return false };
        if r >= self.window(total).end {
            return false;
        }
        if let Some(&(_, _, c)) = self.hit_cols.iter().find(|(a, b, _)| x >= *a && x < *b) {
            self.go_to(r, c);
            self.detached = false;
            return true;
        }
        false
    }
}

/// What `cell` shows in `w` columns (not cut to them yet), and whether it is NULL.
fn cell_text(cell: &Cell, null_label: &str, w: usize) -> (String, bool) {
    match cell {
        Some(v) => (sanitize_cell(head(v, w)), false),
        None => (null_label.to_string(), true),
    }
}

/// How the grid draws: the column headers' key marks (by column, empty: none), whether they
/// are Nerd Font glyphs, and the cells an Apply is refused for: changed cells whose value their
/// column does not take, and cells of new rows left to a default their column lacks.
#[derive(Clone, Copy, Default)]
pub struct Look<'a> {
    pub marks: &'a [KeyMarks],
    pub icons: bool,
    pub invalid: Option<&'a crate::app::edit::Invalids>,
    /// By result column, what a new row's cell left to its default shows (none: the column's
    /// default is not known, `default`).
    pub defaults: &'a [Option<DefaultShown>],
    /// By result column, what its header says of a table tab's query: how it sorts the rows,
    /// and whether its condition compares the column (none: nothing said).
    pub heads: &'a [HeadMarks],
    /// The headers have sort zones (a table tab's grid): the last two columns of a header's
    /// first row, where a click sorts by its column; the cursor's column shows its mark there.
    pub sort_zone: bool,
    /// What the grid says in place of its columns when every one is hidden.
    pub all_hidden: &'a str,
    /// The cursor's value is a key `K` peeks through (a foreign key's value, or a column of the
    /// key other rows reference): underlined, in the link colour.
    pub peek_here: bool,
    /// The values as read are coloured by their kind (`[grid] cell_colors = "type"`).
    pub kinds: bool,
}

/// What a column's header says of the table tab's query, after the column's name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeadMarks {
    /// The rows are sorted by it: going up (`true`) or down, and its level among the keys
    /// (1 for the first).
    pub sort: Option<(bool, usize)>,
    /// The condition compares it.
    pub filtered: bool,
    /// Its header is tinted: a condition of its own (one the filter dialog shows as the
    /// column's, not an expression naming it) filters it, or the rows are sorted by it.
    pub tinted: bool,
}

impl HeadMarks {
    /// The marks as text, each after a blank (` ↓2 =`; empty for none).
    pub fn text(self, icons: bool) -> String {
        let mut s = String::new();
        if let Some((asc, level)) = self.sort {
            s.push(' ');
            s.push_str(&crate::icons::sort_mark(asc, level, icons));
        }
        if self.filtered {
            s.push(' ');
            s.push_str(crate::icons::column_filter(icons));
        }
        s
    }
}

/// How wide a default's expression is shown in a new row's cell, at most (`<default: now()>`).
const EXPR_W: usize = 20;

/// The mark of a row in the gutter's free column: `!` a cell an Apply is refused for (a value
/// its column does not take, or a default it lacks), else `+` a new row, `-` a row to be
/// deleted, `~` cells changed.
fn row_mark(problem: bool, new: bool, deleted: bool, changed: bool) -> Option<&'static str> {
    match (new, deleted) {
        _ if problem => Some("!"),
        (true, _) => Some("+"),
        (false, true) => Some("-"),
        (false, false) => changed.then_some("~"),
    }
}

pub fn render(
    rs: &mut ResultSet,
    st: &mut GridState,
    area: Rect,
    buf: &mut Buffer,
    i18n: &I18n,
    focused: bool,
    look: Look,
) {
    let th = theme::cur();
    buf.set_style(area, th.base());
    st.hit_cols.clear();
    st.sort_zones.clear();
    st.cut_col = None;
    st.drawn_cells = 0;
    if let Some(g) = st.gap.as_mut() {
        g.height = 0;
    }
    if area.height < 3 || area.width < 8 || rs.columns.is_empty() {
        return;
    }
    let total = rs.rows.len();
    st.new_rows = rs.edit.new_shown();
    // The page shown: the rows of the window, numbered as in the whole result.
    let win = st.window(total);
    let null_label = i18n.label(Label::ResultsNull);
    // A peek below a row takes its lines from the rows (none when it would not fit).
    let lines = area.height as usize - 2;
    let gap_h = st.gap.map_or(0, |g| g.height_in(lines) as usize).min(lines);
    let gap_h = if gap_h + 1 > lines { 0 } else { gap_h };
    let page_rows = lines - gap_h;
    st.page_rows = page_rows;
    st.row = st.row.clamp(win.start, win.end.saturating_sub(1).max(win.start));
    st.col = st.col.min(rs.columns.len() - 1);
    // The cursor never rests on a hidden column; with every column hidden nothing is drawn but
    // the note of the results pane.
    match st.nearest_shown(st.col, rs.columns.len()) {
        Some(c) => st.col = c,
        None => {
            // No row numbers either: nothing for the pointer to select.
            st.gutter_x = (0, 0);
            let w = area.width.saturating_sub(2) as usize;
            let lines = crate::text::wrap_words(look.all_hidden, w);
            for (i, line) in lines.iter().take(area.height as usize).enumerate() {
                buf.set_stringn(area.x + 1, area.y + i as u16, line, w, Style::new().fg(th.fg_dim));
            }
            return;
        }
    }
    st.top = st.top.max(win.start);
    // The view stays within the page, filled to its last row (a jump to another page, as a
    // search's, may leave it past the rows there).
    st.top = st.top.min(win.end.saturating_sub(page_rows).max(win.start));
    // Scrolled by the wheel (detached), the view stays; else it follows the selected row.
    if !st.detached && st.row < st.top {
        st.top = st.row;
    } else if !st.detached && st.row >= st.top + page_rows {
        st.top = st.row + 1 - page_rows;
    }
    // The row a peek is below and the whole peek in view: the rows scroll up near the bottom.
    let data_y = area.y + 2;
    if let Some(g) = st.gap.as_mut() {
        let after = g.after.clamp(win.start, win.end.saturating_sub(1).max(win.start));
        if gap_h == 0 {
            g.height = 0;
        } else {
            st.top = st.top.min(after).max((after + 1).saturating_sub(page_rows));
            g.y = data_y + (after - st.top) as u16 + 1;
            g.height = gap_h as u16;
        }
    }
    // The rows on screen (the selected one among them) from the spill file, when they are not
    // in memory.
    if let Err(e) = rs.rows.load(st.top..st.top + page_rows) {
        st.read_error = Some(e);
    }
    let not_read = i18n.label(Label::ResultsNotRead);
    let default_label = i18n.label(Label::EditDefault);
    let needed_label = i18n.label(Label::EditValueNeeded);
    let rerun_label = i18n.label(Label::EditRerunToSee);
    // What each column's cells of new rows left to their default show, and whether it is a
    // value (aligned as one); none for a cell that needs a value (`! value needed`).
    let generated_label = i18n.label(Label::EditDefaultGenerated);
    let draft_defaults: Vec<Option<(String, bool)>> = (0..rs.columns.len())
        .map(|c| match look.defaults.get(c)?.as_ref()? {
            DefaultShown::Needed => None,
            DefaultShown::Generated => Some((generated_label.to_string(), false)),
            DefaultShown::Null => Some((null_label.to_string(), false)),
            // A string that reads like a marker (empty, NULL, `<…>`) is quoted.
            DefaultShown::Value(v) if v.is_empty() || v.eq_ignore_ascii_case(&null_label) || v.starts_with('<') => {
                Some((format!("'{}'", sanitize_cell(v)), false))
            }
            DefaultShown::Value(v) => Some((sanitize_cell(v), true)),
            DefaultShown::Expression(e) => {
                let e = sanitize_cell(e);
                let expr = if width(&e) > EXPR_W { fit(&e, EXPR_W, Align::Left) } else { e };
                // In angle brackets, as `<generated>`: no value of the column.
                Some((format!("<{}>", i18n.msg(&Msg::EditDefaultExpr { expr })), false))
            }
        })
        .collect();
    // The columns where a new row is left to its default, wide enough for what it shows.
    let mut defaulted = std::collections::BTreeSet::new();
    for d in rs.edit.batch.drafts() {
        for c in 0..rs.columns.len() {
            if d.cells.get(c).is_none_or(|v| *v == Value::Default) {
                defaulted.insert(c);
            }
        }
    }

    let gutter = win.end.max(1).to_string().len().max(2) + 1;
    let avail = (area.width as usize).saturating_sub(gutter);
    // A column is as wide as its values, or its header with the key marks before the name.
    // A column with a new row's cell that needs a value is wide enough for its marker.
    let needs: std::collections::BTreeSet<usize> =
        look.invalid.map(|m| m.no_default.iter().map(|&(_, c)| c).collect()).unwrap_or_default();
    let marks: Vec<String> = (0..rs.columns.len())
        .map(|i| look.marks.get(i).map(|m| crate::icons::key_marks_text(*m, look.icons)).unwrap_or_default())
        .collect();
    // The sort and filter marks after a header's name: the column is wide enough for them, so
    // they never hide the name (up to the widest a column gets).
    // A table tab's header leaves room at its end for the sort zone's mark and a blank before
    // it (the mark ends on the blank after the column).
    let zone_mark = crate::icons::sort_zone(look.icons);
    let zone = if look.sort_zone { width(zone_mark) } else { 0 };
    let tails: Vec<String> =
        (0..rs.columns.len()).map(|i| look.heads.get(i).map(|h| h.text(look.icons)).unwrap_or_default()).collect();
    let widths: Vec<usize> = rs
        .columns
        .iter()
        .zip(marks.iter().zip(&tails))
        .enumerate()
        .map(|(i, (c, (m, tail)))| {
            let needed = if needs.contains(&i) { width(&needed_label) } else { 0 };
            let shown = match draft_defaults.get(i) {
                Some(Some((t, _))) if defaulted.contains(&i) => width(t),
                _ => 0,
            };
            c.width.max(width(m) + width(&c.meta.name) + width(tail) + zone).max(needed).max(shown).min(MAX_COL_WIDTH)
        })
        .collect();
    // The row of all columns, scrolled by character: the selected column whole in view unless
    // the wheel moved the view, never past the last column's end (also when the widths or the
    // view's width changed).
    // A hidden column takes no room.
    let on_screen = st.shown_cols(widths.len());
    st.col_at.clear();
    st.col_at.resize(widths.len(), (0, 0));
    st.row_w = 0;
    for &c in &on_screen {
        let start = st.row_w;
        st.row_w += widths[c] + 3;
        st.col_at[c] = (start, st.row_w);
    }
    st.view_w = avail as u16;
    if !st.detached {
        st.follow();
    }
    // A search's match in a column wider than the view: its start in view, a little of what
    // comes before it too (past a value's cut, the cut's `…`).
    if let Some((r, c, at)) = st.reveal.take()
        && (r, c) == (st.row, st.col)
        && !st.detached
        && let Shown::Text(Some(v)) = rs.shown(r, c)
    {
        let w = widths[c];
        let text = sanitize_cell(head(v, w));
        let tw = width(&text);
        let k = if tw > w {
            at.min(w - 1)
        } else if rs.columns[c].meta.numeric {
            w - tw + at
        } else {
            at
        };
        let start = st.col_at[c].0;
        let p = start + 2 + k;
        if p < st.x_off || p >= st.x_off + avail {
            st.x_off = p.saturating_sub((avail / 4).min(8)).max(start);
        }
    }
    st.x_off = st.x_off.min(st.x_max());

    let header_style = Style::new().bg(th.surface).fg(th.fg).add_modifier(Modifier::BOLD);
    let type_style = Style::new().bg(th.surface).fg(th.fg_muted);
    let sep_style = |bg| Style::new().fg(th.border).bg(bg);
    let y0 = area.y;
    buf.set_style(Rect::new(area.x, y0, area.width, 2), Style::new().bg(th.surface));
    st.data_y = y0 + 2;
    st.header_y = y0;
    st.gutter_x = (area.x, area.x + gutter as u16);

    let right = area.x + area.width;
    // Column layout: "│ " + cell + " ", from the gutter's end, `x_off` characters of it hidden;
    // the columns at the edges show their part on screen.
    let from = area.x + gutter as u16;
    let mut layout: Vec<(i32, usize, usize)> = Vec::new(); // (x of its separator, col index, width)
    for &ci in &on_screen {
        let ((start, end), w) = (st.col_at[ci], widths[ci]);
        if end <= st.x_off {
            continue;
        }
        if start >= st.x_off + avail {
            break;
        }
        let x = i32::from(from) + start as i32 - st.x_off as i32;
        if x < i32::from(from) {
            st.cut_col = Some(ci);
        }
        layout.push((x, ci, w));
        // A column of which only the separator shows is no cell to point at.
        if x + 1 < i32::from(right) {
            let to = (x + 3 + w as i32).min(i32::from(right));
            st.hit_cols.push((x.max(i32::from(from)) as u16, to as u16, ci));
        }
    }
    // `s` drawn from column `x` of the screen (left of the view when the view cut it), only
    // what falls between the gutter and the right edge.
    let put = |buf: &mut Buffer, x: i32, y: u16, s: &str, style: Style| {
        let at = x.max(i32::from(from));
        let room = (i32::from(right) - at).max(0) as usize;
        let part = slice_cols(s, (at - x) as usize, room);
        if !part.is_empty() {
            buf.set_stringn(at as u16, y, &part, room, style);
        }
    };
    // A cell cut by the right edge whose text columns on screen are blank though its text is
    // not (a right-aligned number under the edge, a value after blanks): a dim `›` in its last
    // column on screen (the muted text, made to read on the cell's background), so it never
    // reads as empty. Only where at least one of its text columns shows (not its separator or
    // blank alone). `s` is its text as drawn from column `x`, `w` wide; text of blanks only (an
    // empty value) is not hidden and gets none.
    let edge_mark = |buf: &mut Buffer, x: i32, w: usize, s: &str, y: u16, style: Style| {
        let r = i32::from(right);
        if x + w as i32 <= r || x >= r || s.trim().is_empty() {
            return;
        }
        let at = x.max(i32::from(from));
        if slice_cols(s, (at - x) as usize, (r - at).max(0) as usize).trim().is_empty() {
            let fg = theme::Theme::readable_on(th.fg_muted, style.bg.unwrap_or(th.bg), 3.0);
            buf.set_stringn(right - 1, y, "›", 1, style.fg(fg));
        }
    };

    // A selected range (`v`, `V`, the gutter, a header), from its anchor to the cursor.
    let range = st.selection(total, rs.columns.len());
    let mut in_cols = vec![false; rs.columns.len()];
    for c in range.iter().flat_map(|(_, cols)| cols.iter()) {
        in_cols[c] = true;
    }
    let selected_col = |c: usize| in_cols[c];
    // Between two selected columns the separator is the range's too: the block reads as one
    // (hidden columns between them are no gap).
    let mut inner = vec![false; rs.columns.len()];
    for side in on_screen.windows(2) {
        inner[side[1]] = in_cols[side[0]] && in_cols[side[1]];
    }
    let inner_sep = |c: usize| inner[c];
    for &(cx, ci, w) in &layout {
        st.drawn_cells += 1;
        let col = &rs.columns[ci];
        // The headers of the selected columns, else the cursor's column's header: tinted.
        let tint = if selected_col(ci) {
            Some(th.range)
        } else if ci == st.col {
            Some(th.grid_cursor_header)
        } else if look.heads.get(ci).is_some_and(|h| h.tinted) {
            Some(th.filtered_header())
        } else {
            None
        };
        let (header_style, type_style) = match tint {
            Some(t) => (header_style.patch(t), type_style.patch(t)),
            None => (header_style, type_style),
        };
        if let Some(t) = tint {
            let (a, b) = ((cx + 1).max(i32::from(from)), (cx + 3 + w as i32).min(i32::from(right)));
            buf.set_style(Rect::new(a as u16, y0, (b - a).max(0) as u16, 2), t);
        }
        let sep = if inner_sep(ci) { sep_style(th.surface).patch(th.range) } else { sep_style(th.surface) };
        put(buf, cx, y0, "│", sep);
        put(buf, cx, y0 + 1, "│", sep);
        // A table tab's sort zone: the header's last column and the blank after it. The cursor's
        // column shows its mark there, dimmed, ending on that blank; its name leaves the mark
        // its room and a blank before it.
        let zone_x = cx + 1 + w as i32;
        let zoned = look.sort_zone && ci == st.col && w > zone;
        if look.sort_zone {
            let (a, b) = (zone_x.max(i32::from(from)), (zone_x + 2).min(i32::from(right)));
            if a < b {
                st.sort_zones.push((a as u16, b as u16, ci));
            }
        }
        // The key marks in their colors, then the name, then the sort and filter marks.
        let mut hx = cx + 2;
        let mut left = if zoned { w - zone } else { w };
        for m in crate::icons::key_marks(look.marks.get(ci).copied().unwrap_or_default()) {
            let text = format!("{} ", m.text(look.icons));
            let mw = width(&text);
            if mw >= left {
                break;
            }
            put(buf, hx, y0, &text, header_style.fg(th.key_color(m)));
            hx += mw as i32;
            left -= mw;
        }
        // The marks keep their room while the name has a column left; the name is cut first.
        let tail = &tails[ci];
        let tw = width(tail);
        let name_w = if tw < left { left - tw } else { left };
        let name = fit(&col.meta.name, name_w, Align::Left);
        let nw = width(&col.meta.name).min(name_w);
        put(buf, hx, y0, &name, header_style);
        if tw < left {
            put(buf, hx + nw as i32, y0, tail, header_style.fg(th.accent));
        }
        if zoned {
            let dim = header_style.fg(th.fg_dim).remove_modifier(Modifier::BOLD);
            put(buf, cx + 3 + (w - zone) as i32, y0, zone_mark, dim);
        }
        put(buf, cx + 2, y0 + 1, &fit(&col.meta.type_name, w, Align::Left), type_style);
    }

    for vy in 0..page_rows {
        let r = st.top + vy;
        if r >= win.end {
            break;
        }
        let below = st.gap.filter(|g| g.height > 0 && r > g.after).map_or(0, |g| g.height);
        let y = st.data_y + vy as u16 + below;
        // A new row is after the rows read and those an Apply added.
        let applied = rs.edit.applied.as_deref();
        let added = r.checked_sub(total);
        let applied_new = added.and_then(|i| applied?.new.get(i));
        let new = added.and_then(|i| i.checked_sub(rs.edit.applied_new())).and_then(|i| rs.edit.batch.drafts().get(i));
        // A row of the selected range; its row tint and number only for a range of rows or cells
        // (whole columns take in every row).
        let in_block_rows = range.as_ref().is_some_and(|(rr, _)| rr.contains(&r));
        let in_rows = in_block_rows && st.shape != Shape::Cols;
        // A new row is tinted as a whole: its cells, the separators and its number; the cursor's
        // row and the rows of a selected range get the cursor row's tint the same way (a new row
        // keeps its own: its number says where the cursor is).
        let stripe = if r % 2 == 1 { th.surface_alt } else { th.bg };
        // On the terminal's own background the cursor's row gets no band (it would show as an
        // opaque block): its cell and its number say where it is.
        let zebra = match new {
            Some(_) => th.edit_inserted_row,
            None if (r == st.row || in_rows) && !theme::see_through() => th.grid_cursor_row.bg.unwrap_or(stripe),
            None => stripe,
        };
        buf.set_style(Rect::new(area.x, y, area.width, 1), Style::new().bg(zebra));
        // Selected rows (whole, or of a range of cells): their numbers too.
        let num_bg = if in_rows { th.range } else { Style::new().bg(zebra) };
        let num_style = num_bg.fg(if r == st.row { th.accent } else { th.fg_muted });
        let num_style =
            if r == st.row && theme::see_through() { num_style.add_modifier(Modifier::BOLD) } else { num_style };
        // Deleted by an Apply: it stays, crossed out.
        let deleted = added.is_none()
            && (rs.edit.batch.deleted(r)
                || (applied.is_some_and(|a| a.deleted.contains(&r)) && rs.edit.batch.row(r).is_none()));
        // Rows an Apply added and new rows continue the numbers of the rows read.
        let number = (r + 1).to_string();
        buf.set_stringn(area.x, y, fit(&number, gutter - 1, Align::Right), gutter - 1, num_style);
        // What is pending in the row, in the gutter's free column ([`row_mark`]).
        use crate::app::edit::RowAt;
        let at = match (added, new) {
            (None, _) => Some(RowAt::Read(r)),
            (Some(_), Some(d)) => Some(RowAt::New(d.id)),
            (Some(_), None) => None,
        };
        let found = at.zip(look.invalid);
        let bad = |c: usize| found.is_some_and(|(a, m)| m.cells.contains_key(&(a, c)));
        // A cell of a new row left to a default its column lacks.
        let needed = |c: usize| found.is_some_and(|(a, m)| m.no_default.contains(&(a, c)));
        // Or a new row of a table with a column the result does not show that needs a value.
        let row_bad = found.is_some_and(|(a, m)| {
            let row = (a, 0)..=(a, usize::MAX);
            m.cells.range(row.clone()).next().is_some()
                || m.no_default.range(row).next().is_some()
                || matches!(a, RowAt::New(id) if m.not_shown.contains(&id))
        });
        let mark = row_mark(row_bad, new.is_some(), deleted, rs.edit.batch.row(r).is_some());
        if let Some(mark) = mark {
            let style = if row_bad { num_bg.fg(th.error) } else { num_style };
            buf.set_stringn(area.x + gutter as u16 - 1, y, mark, 1, style);
        }
        for &(cx, ci, w) in &layout {
            st.drawn_cells += 1;
            let col = &rs.columns[ci];
            let selected = r == st.row && ci == st.col;
            let in_range = in_block_rows && selected_col(ci);
            let bg = if selected {
                if focused { th.selection } else { th.selection_unfocused() }
            } else if in_range {
                th.range
            } else {
                Style::new().bg(zebra)
            };
            let in_block = in_block_rows && inner_sep(ci);
            put(buf, cx, y, "│", if in_block { sep_style(zebra).patch(th.range) } else { sep_style(zebra) });
            // A pending value is shown instead of the value as read; a new row's own values. So is
            // a value an Apply wrote, when nothing is pending there.
            let pending = match new {
                Some(d) => Some(d.cells.get(ci).unwrap_or(&Value::Default)),
                None if added.is_some() => None,
                None => rs.edit.batch.value(r, ci),
            };
            let done = match applied_new {
                Some(cells) => Some(cells.get(ci).unwrap_or(&Value::Default)),
                None if added.is_some() || pending.is_some() => None,
                None => applied.and_then(|a| a.set.get(&r)?.get(&ci)),
            };
            // Shown as applied: what the Apply wrote, every value of a row it added. Returned in
            // another form than the result shows: dim, a run shows it.
            let (written, rerun) = match (applied, added) {
                (Some(a), Some(i)) if applied_new.is_some() => (true, a.rerun_new.contains(&(i, ci))),
                (Some(a), None) if pending.is_none() => (a.written.contains(&(r, ci)), a.rerun.contains(&(r, ci))),
                _ => (false, false),
            };
            let needed = needed(ci);
            // A new row's cell left to its default: what the server will put there.
            let drafted = match (new, pending) {
                (Some(_), Some(Value::Default)) if !needed => draft_defaults.get(ci).and_then(Option::as_ref),
                _ => None,
            };
            // A value the driver could not decode: its bytes, in the look of a marker (as NULL).
            let undecoded = pending.or(done).is_none()
                && matches!(rs.cell(r, ci), CellRef::Here(Some(v)) if col.not_decoded(v).is_some());
            let (text, is_null, default) = match (pending.or(done), rs.cell(r, ci)) {
                _ if rerun => (rerun_label.to_string(), true, true),
                // Not the dim `default`: an Apply is refused until it has a value.
                _ if needed => (needed_label.to_string(), true, false),
                _ if drafted.is_some() => drafted.map(|(t, value)| (t.clone(), !value, true)).unwrap_or_default(),
                (Some(Value::Text(v)), _) => (sanitize_cell(head(v, w)), false, false),
                (Some(Value::Null), _) => (null_label.to_string(), true, false),
                (Some(Value::Default), _) => (default_label.to_string(), true, true),
                (None, CellRef::Here(c)) => {
                    let (t, n) = cell_text(c, &null_label, w);
                    (t, n, false)
                }
                (None, CellRef::NotRead) => (not_read.to_string(), true, false),
                (None, CellRef::Missing) => {
                    let (t, n) = cell_text(&None, &null_label, w);
                    (t, n, false)
                }
            };
            let align = if col.meta.numeric && !is_null { Align::Right } else { Align::Left };
            // The text colour of the blanks around a value in the colour of its kind: the same, so
            // that a row changes colour no more often than without them (it is sent to the
            // terminal at each change).
            let mut blank = bg;
            let style = if needed {
                Style::new().fg(th.fg)
            } else if drafted.is_some() {
                // Muted, not dim: it must read on the new row's background.
                Style::new().fg(th.fg_muted).add_modifier(Modifier::ITALIC)
            } else if default {
                Style::new().fg(th.fg_muted).add_modifier(Modifier::DIM)
            } else if is_null || undecoded {
                Style::new().fg(th.null_fg).add_modifier(Modifier::ITALIC)
            } else if look.marks.get(ci).is_some_and(|m| m.fk) {
                // A foreign key's value: `K` peeks at the row it references.
                Style::new().fg(th.link)
            } else {
                // A value as read in the colour of its kind; never one of a new row, changed, to be
                // deleted or just written: those say so by their own look, which must not be
                // lost among colours.
                let edited = added.is_some() || pending.is_some() || deleted || written;
                let value = match (done, rs.cell(r, ci)) {
                    (Some(Value::Text(v)), _) => Some(v.as_str()),
                    (None, CellRef::Here(Some(v))) => Some(v.as_str()),
                    _ => None,
                };
                let kind = value.filter(|_| look.kinds && !edited).map(|v| rs.cell_kind(r, ci, v));
                let kind = kind.map_or(Style::new(), |k| th.cell(k, bg));
                blank.fg = kind.fg.or(bg.fg);
                Style::new().fg(th.fg).patch(kind)
            };
            let style = match (new, pending) {
                _ if needed || bad(ci) => style.patch(th.edit_invalid),
                // A default keeps its dim look in a new row.
                (Some(_), _) if default => style,
                (Some(_), _) => style.patch(th.edit_inserted),
                (None, Some(_)) => style.patch(th.edit_changed),
                (None, None) if deleted => style.patch(th.edit_deleted),
                // What the table filled in for a new row is not known: its dim `default`.
                (None, None) if default => style,
                (None, None) if done.is_some() && written => style.patch(th.edit_applied),
                (None, None) => style,
            }
            .patch(bg);
            // On the cursor or in a range too: the selection's text color would hide the problem.
            let problem = needed || bad(ci);
            let style = match th.edit_invalid.fg {
                Some(fg) if problem => style.fg(fg),
                _ => style,
            };
            put(buf, cx + 1, y, &" ".repeat(w + 2), blank);
            let text = fit(&text, w, align);
            put(buf, cx + 2, y, &text, style);
            // Where the cursor's value is a key `K` peeks through: the value (not the blanks
            // around it) underlined, bold, in the link colour; static. Not another value of a row
            // `K` peeks from: plain data, not a link.
            if selected && look.peek_here && !is_null {
                let lead = text.len() - text.trim_start().len();
                let link = style.fg(th.link).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                put(buf, cx + 2 + width(&text[..lead]) as i32, y, text.trim(), link);
            }
            // NULL (and a row not read) keeps its own look; what a new row's default shows is
            // marked where the view cuts it off, as a value is.
            if !is_null || drafted.is_some() {
                edge_mark(buf, cx + 2, w, &text, y, bg);
            }
        }
    }
}

/// Full value of column `c` of row `row` for the cell viewer, as the grid shows it; json/jsonb
/// pretty-printed. A cell whose row is not in memory is "not read".
pub fn viewer_text_of(rs: &ResultSet, row: usize, c: usize, i18n: &I18n) -> Option<(String, String)> {
    let col = rs.columns.get(c)?;
    let text = match rs.shown(row, c) {
        Shown::Missing => return None,
        Shown::NotRead => i18n.label(Label::ResultsNotRead).to_string(),
        Shown::Label(l) => i18n.label(l).to_string(),
        Shown::Text(None) => i18n.label(Label::ResultsNull).to_string(),
        Shown::Text(Some(v)) if col.not_decoded(v).is_some() => col.not_decoded_words(v, i18n)?,
        Shown::Text(Some(v)) if col.meta.json => serde_json::from_str::<serde_json::Value>(v)
            .ok()
            .and_then(|j| serde_json::to_string_pretty(&j).ok())
            .unwrap_or_else(|| v.to_string()),
        Shown::Text(Some(v)) => v.to_string(),
    };
    Some((col.meta.name.clone(), text))
}

impl GridState {
    /// Make the selected row resident (before reading it outside a render).
    pub fn load_selected(&mut self, rs: &mut ResultSet) {
        if let Err(e) = rs.rows.load(self.row..self.row + 1) {
            self.read_error = Some(e);
        }
    }
}

#[cfg(test)]
mod tests;
