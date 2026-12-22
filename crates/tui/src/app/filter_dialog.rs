//! The filter and sort dialog of a table tab (`f`, `Space r f`; small popups of it by the query
//! bar, `Space r o` the order's): the conditions, order and cap of the table's rows, built as
//! chips and keys and applied as one query through the tab's run ([`App::table_run`]), every
//! check and question included.
//!
//! [`draft`] holds what the dialog edits, as data: no drawing, no keys, no app state. This
//! module holds the dialog's state ([`FilterDialog`]): the table's columns, the draft and what
//! is applied, where the keys are, the operator picker, the column search, and what the last
//! apply was told. The keys are in [`keys`], applying, undoing and closing in [`apply`].
//!
//! The dialog is modal and centred over the whole screen, dimmed around it, the key bar included
//! (it has its own hint line). Under the selected column's conditions it lists the column's values ([`list`]):
//! counted in the rows loaded, remembered from an earlier load of the table ([`values`]), or
//! counted by the server on request ([`count`]); ticking one writes the column's condition.
//! Applying keeps it open until the tab's statement is sent: a refusal of the app (the
//! filter's check, the limit, a busy tab, a read-only profile) is said in its hint line and
//! the part refused underlined; a question (functions to confirm, reads that lock rows, edits
//! to leave) opens above it, and a no leaves it as it was. `Esc` closes it and drops the draft.

mod apply;
mod complete;
pub(crate) mod count;
pub(crate) mod draft;
mod keys;
pub(crate) mod list;
mod mouse;
mod popups;
pub(crate) mod values;
pub mod view;

#[cfg(test)]
pub(super) mod tests;

pub use apply::DialogAction;
pub(crate) use keys::op_off_label;

use std::collections::HashMap;

use super::table_query::OrderKeysState;
use super::*;
use crate::widgets::text_input::TextInput;
use datarig_core::query::{Query, Target, order_text};
use draft::{ColumnInfo, Draft, Undo, Where};
use std::ops::Range;
use view::View;

/// A text field of the dialog typing coalesces in ([`Undo`]): a value field of a condition
/// (term index, field) or the `LIMIT` field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKey {
    Value(usize, usize),
    Limit,
}

/// Where the dialog's keys go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogFocus {
    /// The column list (with the search field while it is open).
    Columns,
    /// The operator of the condition of term `.0`.
    Op(usize),
    /// Value field `.1` of the condition of term `.0`.
    Value(usize, usize),
    /// `+ add condition` under the selected column's conditions.
    Add,
    /// The selected column's sort line.
    Sort,
    /// The chip at this place among the chips of the footer's `Where` row.
    Chips(usize),
    /// The key at this place of the footer's `Order` row.
    Order(usize),
    /// The footer's `LIMIT` field.
    Limit,
    /// The footer's `SQL` toggle.
    Sql,
    /// The SQL view's `WHERE` field (the view of the fields).
    SqlWhere,
    /// The SQL view's `ORDER BY` field (the view of the fields).
    SqlOrder,
    /// The SQL view's `Open in editor` button.
    SqlOpen,
    /// The value at this place of the selected column's value list ([`list::ValuesView`]).
    Values(usize),
    /// The line at this place of the order popup ([`FilterDialog::sort_rows`]).
    Sorted(usize),
    /// An item of the rows popup.
    RowsItem(RowsItem),
    /// A line above a column's condition popup ([`ColumnLines`]).
    Line(ColumnLine),
}

/// A line above a column's condition popup opened on the column (`F`, a right click on its
/// header): what the grid does to the column there, as one press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColumnLine {
    /// Only the value of the grid's cell (or of the cells selected in the column), as `=`.
    Only,
    /// Everything but it, as `!`.
    Exclude,
    /// The column hidden from the grid, as `C`.
    Hide,
    /// Every column back in the query's order, as `Space r R`.
    QueryOrder,
}

/// The lines above a column's condition popup, written when it opened: hiding the column, the
/// query's order once columns were moved, and, opened on a cell, the filters by the cell's value with the text each sends (or why it
/// cannot), for the grid as it was then ([`ValueLines::target`]). What runs is what the lines
/// showed: a line pressed once anything they were written from changed runs nothing.
#[derive(Clone, Debug)]
pub(crate) struct ColumnLines {
    /// The column the popup is on, by its name in the rows shown.
    pub(crate) col: String,
    /// The filters by value, when the popup was opened on a cell.
    pub(crate) values: Option<ValueLines>,
    /// The grid's columns are not in the query's order.
    pub(crate) moved: bool,
}

/// The filters by the value of the grid's cells shown above a condition popup.
#[derive(Clone, Debug)]
pub(crate) struct ValueLines {
    /// The grid and the result its cells were read from, when the lines were written, and
    /// the columns it showed then ([`crate::widgets::grid::GridState::vis_rev`]).
    pub(crate) target: super::menu::MenuTarget,
    pub(crate) vis_rev: u64,
    pub(crate) only: Result<super::filter_value::Picked, Box<super::menu::Off>>,
    pub(crate) exclude: Result<super::filter_value::Picked, Box<super::menu::Off>>,
}

impl ColumnLines {
    /// The lines, top to bottom.
    pub(crate) fn lines(&self) -> Vec<ColumnLine> {
        let values = self.values.is_some().then_some([ColumnLine::Only, ColumnLine::Exclude]);
        let order = self.moved.then_some(ColumnLine::QueryOrder);
        values.into_iter().flatten().chain([ColumnLine::Hide]).chain(order).collect()
    }

    /// Why line `l` cannot run, when it cannot.
    pub(crate) fn off(&self, l: ColumnLine) -> Option<&super::menu::Off> {
        let v = self.values.as_ref()?;
        match l {
            ColumnLine::Only => v.only.as_ref().err().map(|o| &**o),
            ColumnLine::Exclude => v.exclude.as_ref().err().map(|o| &**o),
            ColumnLine::Hide | ColumnLine::QueryOrder => None,
        }
    }
}

/// What an item of the rows popup does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowsItem {
    /// The previous and the next page.
    Prev,
    Next,
    /// The planner's estimate of the rows.
    Estimate,
    /// The rows counted exactly.
    Exact,
}

impl RowsItem {
    /// The items, in their order in the popup.
    pub(crate) const ALL: [RowsItem; 4] = [RowsItem::Prev, RowsItem::Next, RowsItem::Estimate, RowsItem::Exact];
}

/// Where the dialog's columns come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ColumnSource {
    /// The table's catalogue, in its order.
    Catalogue,
    /// The catalogue is not read yet: the columns of the rows loaded.
    Result,
    /// The catalogue could not be read (`.0` says why): the columns of the rows loaded.
    ResultFailed(String),
}

/// The part of the dialog the last refusal is about, underlined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// Bytes `at` of the `WHERE` text sent (the SQL view's `WHERE` field shows them), in
    /// the chip of term `term` when they are in one.
    Where { term: Option<usize>, at: Range<usize> },
    /// Bytes of the `ORDER BY` field's text.
    Order(Range<usize>),
    /// Bytes of the `LIMIT` field's text.
    Limit(Range<usize>),
}

impl Mark {
    /// The chip of term `t` is underlined.
    pub(crate) fn term(&self, t: usize) -> bool {
        matches!(self, Mark::Where { term: Some(x), .. } if *x == t)
    }
}

/// A text field of the SQL view: what it holds, and the draft's text it was given (it is
/// read back only when typed in since: [`SqlField::edited`]).
#[derive(Clone, Debug)]
pub(crate) struct SqlField {
    pub(crate) input: TextInput,
    /// The draft's text it was given.
    from: String,
    /// The text it held then (a line break is a blank in a field).
    shown: String,
}

impl SqlField {
    /// A field given the draft's text `from`.
    pub(crate) fn new(from: &str) -> Self {
        let input = TextInput::new(from);
        let shown = input.text().to_string();
        Self { input, from: from.to_string(), shown }
    }

    /// It holds another text than it was given.
    pub(crate) fn edited(&self) -> bool {
        self.input.text() != self.shown
    }

    /// The draft's text it was given.
    pub(crate) fn from(&self) -> &str {
        &self.from
    }
}

/// What the SQL view in the right pane shows, one at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SqlView {
    /// The statement as it would be sent, read only.
    Statement,
    /// The draft's `WHERE` text and order, each in a field to edit.
    Fields,
}

/// The SQL view in the right pane, in place of the selected column's conditions (`Q`, `SQL ▸`
/// cycle: none, the statement, the fields, none): the statement as it would be sent, or the
/// draft's `WHERE` text and order, each in a field. What is typed in the fields is read back into
/// the draft when a field is left, the view closes, the draft is applied or opened in an editor.
#[derive(Clone, Debug)]
pub(crate) struct SqlSection {
    pub(crate) where_: SqlField,
    pub(crate) order: SqlField,
    pub(crate) view: SqlView,
}

impl SqlSection {
    /// The fields of draft `d` (dialect `dialect`), shown as `view`.
    pub(crate) fn of(d: &Draft, dialect: Dialect, view: SqlView) -> Self {
        Self { where_: SqlField::new(&d.where_.text()), order: SqlField::new(&order_text(&d.order, dialect)), view }
    }
}

/// Where the parts of the dialog were drawn last, for the pointer.
#[derive(Clone, Debug, Default)]
pub(crate) struct DialogHits {
    pub(crate) columns: Vec<(Rect, usize)>,
    pub(crate) ops: Vec<(Rect, usize)>,
    pub(crate) values: Vec<(Rect, usize, usize)>,
    /// The values of the list: the line of each, its place in the list.
    pub(crate) items: Vec<(Rect, usize)>,
    /// `# count exactly`.
    pub(crate) count: Rect,
    pub(crate) removes: Vec<(Rect, usize)>,
    pub(crate) add: Rect,
    pub(crate) sort: Vec<(Rect, Option<datarig_core::query::Dir>)>,
    pub(crate) picker: Vec<(Rect, usize)>,
    /// The open operator picker's box, border included.
    pub(crate) picker_box: Rect,
    pub(crate) chips: Vec<(Rect, usize)>,
    pub(crate) chip_removes: Vec<(Rect, usize)>,
    pub(crate) keys: Vec<(Rect, usize)>,
    pub(crate) undo: Rect,
    pub(crate) clear_all: Rect,
    pub(crate) limit: Rect,
    pub(crate) sql: Rect,
    /// The SQL view's `WHERE` field (all its rows), `ORDER BY` field, `Open in editor`.
    pub(crate) sql_where: Rect,
    pub(crate) sql_order: Rect,
    pub(crate) open_sql: Rect,
    pub(crate) apply: Rect,
    pub(crate) cancel: Rect,
    /// A popup's box, border included (a press outside it closes the popup).
    pub(crate) frame: Rect,
    /// A popup's `⋯ Advanced`.
    pub(crate) advanced: Rect,
    /// The order popup's lines, by their place ([`FilterDialog::sort_rows`]).
    pub(crate) sorted: Vec<(Rect, usize)>,
    /// The rows popup's items.
    pub(crate) rows_items: Vec<(Rect, RowsItem)>,
    /// The lines above a column's condition popup.
    pub(crate) lines: Vec<(Rect, ColumnLine)>,
}

/// A part of the dialog the pointer can be over, as [`DialogHits`] keeps where it was drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogHit {
    /// The column at this place of the list (among those the search leaves).
    Column(usize),
    /// The operator of the condition of term `.0`.
    Op(usize),
    /// The operator at this place of the open picker.
    Pick(usize),
    /// Value field `.1` of the condition of term `.0`.
    Value(usize, usize),
    /// The `×` of the condition of term `.0`.
    Remove(usize),
    /// `+ add condition`.
    Add,
    /// The value at this place of the value list.
    Item(usize),
    /// `# count exactly`.
    Count,
    /// A choice of the sort line (`None`: not sorted).
    Sort(Option<datarig_core::query::Dir>),
    /// The chip at this place of the `Where` row, and its `×`.
    Chip(usize),
    ChipRemove(usize),
    /// The key at this place of the `Order` row.
    Key(usize),
    Undo,
    ClearAll,
    Limit,
    /// The `SQL` toggle.
    Sql,
    SqlWhere,
    SqlOrder,
    /// `Open in editor`.
    OpenSql,
    Apply,
    Cancel,
    /// A popup's `⋯ Advanced`.
    Advanced,
    /// The line at this place of the order popup.
    Sorted(usize),
    /// An item of the rows popup.
    RowsItem(RowsItem),
    /// A line above a column's condition popup.
    Line(ColumnLine),
}

impl DialogHit {
    /// A text field: a press there focuses it and puts the cursor under the pointer (the
    /// other parts act on the release over the part pressed).
    pub(crate) fn field(self) -> bool {
        matches!(self, DialogHit::Value(..) | DialogHit::Limit | DialogHit::SqlWhere | DialogHit::SqlOrder)
    }

    /// A row of a list: lit as a list's row under the pointer (the other parts as small
    /// targets).
    pub(crate) fn row(self) -> bool {
        matches!(
            self,
            DialogHit::Column(_)
                | DialogHit::Item(_)
                | DialogHit::Pick(_)
                | DialogHit::Sorted(_)
                | DialogHit::RowsItem(_)
                | DialogHit::Line(_)
        )
    }
}

impl DialogHits {
    /// What was drawn at (x, y): only the open operator picker's entries while it is open (it
    /// covers the parts under it).
    pub(crate) fn at(&self, x: u16, y: u16) -> Option<DialogHit> {
        let p = ratatui::layout::Position::new(x, y);
        let find = |v: &[(Rect, usize)]| v.iter().find(|(r, _)| r.contains(p)).map(|h| h.1);
        if !self.picker.is_empty() {
            return find(&self.picker).map(DialogHit::Pick);
        }
        let single = [
            (self.add, DialogHit::Add),
            (self.count, DialogHit::Count),
            (self.undo, DialogHit::Undo),
            (self.clear_all, DialogHit::ClearAll),
            (self.limit, DialogHit::Limit),
            (self.sql, DialogHit::Sql),
            (self.sql_where, DialogHit::SqlWhere),
            (self.sql_order, DialogHit::SqlOrder),
            (self.open_sql, DialogHit::OpenSql),
            (self.apply, DialogHit::Apply),
            (self.cancel, DialogHit::Cancel),
            (self.advanced, DialogHit::Advanced),
        ];
        find(&self.chip_removes)
            .map(DialogHit::ChipRemove)
            .or_else(|| find(&self.chips).map(DialogHit::Chip))
            .or_else(|| find(&self.removes).map(DialogHit::Remove))
            .or_else(|| self.values.iter().find(|v| v.0.contains(p)).map(|v| DialogHit::Value(v.1, v.2)))
            .or_else(|| find(&self.ops).map(DialogHit::Op))
            .or_else(|| find(&self.items).map(DialogHit::Item))
            .or_else(|| self.sort.iter().find(|s| s.0.contains(p)).map(|s| DialogHit::Sort(s.1)))
            .or_else(|| find(&self.columns).map(DialogHit::Column))
            .or_else(|| find(&self.keys).map(DialogHit::Key))
            .or_else(|| find(&self.sorted).map(DialogHit::Sorted))
            .or_else(|| self.rows_items.iter().find(|r| r.0.contains(p)).map(|r| DialogHit::RowsItem(r.1)))
            .or_else(|| self.lines.iter().find(|r| r.0.contains(p)).map(|r| DialogHit::Line(r.1)))
            .or_else(|| single.iter().find(|(r, _)| r.contains(p)).map(|s| s.1))
    }

    /// Where `h` was drawn, when it was.
    pub(crate) fn rect(&self, h: DialogHit) -> Option<Rect> {
        let find = |v: &[(Rect, usize)], i: usize| v.iter().find(|x| x.1 == i).map(|x| x.0);
        let drawn = |r: Rect| (!r.is_empty()).then_some(r);
        match h {
            DialogHit::Column(i) => find(&self.columns, i),
            DialogHit::Op(t) => find(&self.ops, t),
            DialogHit::Pick(i) => find(&self.picker, i),
            DialogHit::Value(t, k) => self.values.iter().find(|v| v.1 == t && v.2 == k).map(|v| v.0),
            DialogHit::Remove(t) => find(&self.removes, t),
            DialogHit::Item(i) => find(&self.items, i),
            DialogHit::Sort(d) => self.sort.iter().find(|s| s.1 == d).map(|s| s.0),
            DialogHit::Chip(i) => find(&self.chips, i),
            DialogHit::ChipRemove(i) => find(&self.chip_removes, i),
            DialogHit::Key(i) => find(&self.keys, i),
            DialogHit::Add => drawn(self.add),
            DialogHit::Count => drawn(self.count),
            DialogHit::Undo => drawn(self.undo),
            DialogHit::ClearAll => drawn(self.clear_all),
            DialogHit::Limit => drawn(self.limit),
            DialogHit::Sql => drawn(self.sql),
            DialogHit::SqlWhere => drawn(self.sql_where),
            DialogHit::SqlOrder => drawn(self.sql_order),
            DialogHit::OpenSql => drawn(self.open_sql),
            DialogHit::Apply => drawn(self.apply),
            DialogHit::Cancel => drawn(self.cancel),
            DialogHit::Advanced => drawn(self.advanced),
            DialogHit::Sorted(i) => find(&self.sorted, i),
            DialogHit::RowsItem(item) => self.rows_items.iter().find(|r| r.1 == item).map(|r| r.0),
            DialogHit::Line(l) => self.lines.iter().find(|r| r.1 == l).map(|r| r.0),
        }
    }

    /// The rows `v` were drawn on, as one rectangle (empty when none were).
    pub(crate) fn span(v: &[(Rect, usize)]) -> Rect {
        v.iter().map(|x| x.0).reduce(|a, b| a.union(b)).unwrap_or_default()
    }
}

/// The filter and sort dialog of table tab [`FilterDialog::tab`].
pub struct FilterDialog {
    pub(crate) tab: TabId,
    /// The table as the title names it (`schema.table`).
    pub(crate) table: String,
    pub(crate) dialect: Dialect,
    /// The table's columns, in the table's order.
    pub(crate) columns: Vec<ColumnInfo>,
    pub(crate) source: ColumnSource,
    /// How many rows the tab holds of its query; `None` when it holds none.
    pub(crate) loaded: Option<usize>,
    pub(crate) draft: Draft,
    /// What the tab holds as applied, as a draft: the title says `edited` while they differ.
    pub(crate) applied: Draft,
    /// The tab's query before its last applied change: an undo with no step left goes back
    /// to it.
    pub(crate) before_last: Option<Draft>,
    pub(crate) undo: Undo<FieldKey>,
    pub(crate) focus: DialogFocus,
    /// The selected column, among those the search leaves ([`FilterDialog::shown_columns`]).
    pub(crate) cursor: usize,
    /// The first column row shown.
    pub(crate) scroll: usize,
    /// The column search, while it is open.
    pub(crate) search: Option<TextInput>,
    /// The operator picker of the focused condition, open: the place of its selection among
    /// the operators offered.
    pub(crate) picker: Option<usize>,
    /// The value fields of the focused condition.
    pub(crate) inputs: Vec<TextInput>,
    pub(crate) limit: TextInput,
    /// What the dialog says in its hint line instead of the keys: a refusal, a failure, a note.
    pub(crate) message: Option<Notice>,
    pub(crate) mark: Option<Mark>,
    /// The SQL view in the right pane, while it is open (`Q`).
    pub(crate) sql: Option<SqlSection>,
    /// The query applied, waiting for its statement to be sent (questions asked meanwhile).
    pub(crate) applying: Option<Query>,
    /// The columns hidden from the grid once that query is sent, when they change with it.
    pub(crate) applying_hidden: Option<Vec<String>>,
    /// What the dialog shows of the session; changed only by [`FilterDialog::set_view`].
    pub(crate) view: View,
    /// Bumped by every change of [`FilterDialog::view`].
    pub(crate) view_gen: u64,
    pub(crate) hits: DialogHits,
    /// What a press of the pointer armed (it acts on the release over it).
    pub(crate) press: super::overlay::Press<DialogHit>,
    /// What the pointer is over, lit.
    pub(crate) hover: Option<DialogHit>,
    /// The value field typed in narrows the value list: its term and the text it looks for.
    pub(crate) narrow: Option<(usize, String)>,
    /// The first value of the list shown.
    pub(crate) values_scroll: usize,
    /// The first line of the selected column's conditions drawn (they scroll when they do not
    /// fit).
    pub(crate) rows_scroll: usize,
    /// How many values the list of the selected column shows now (kept as the list is made;
    /// none while the pane has no room to draw it).
    pub(crate) listed: usize,
    /// The pane had room to draw the values when it was drawn last (in this view; taken as
    /// drawn until then).
    pub(crate) values_drawn: bool,
    /// The column the list was made for last: another one starts its list from the top.
    pub(crate) list_of: Option<String>,
    /// The selected column's values counted in the rows loaded, for those rows.
    pub(crate) tally: Option<(list::TallyOf, values::Tally)>,
    /// The count of a column's values sent and not answered.
    pub(crate) counting: Option<count::Counting>,
    /// The counts of the server, by column.
    pub(crate) exact: HashMap<String, count::Exact>,
    /// The lines above a column's condition popup opened on the column; none in any other
    /// view (a change of view drops them).
    pub(crate) column_lines: Option<ColumnLines>,
    /// The width a popup was drawn last in this view: it does not shrink while open.
    pub(crate) popup_w: u16,
}

impl FilterDialog {
    /// The columns the search leaves, as indices of [`FilterDialog::columns`].
    pub(crate) fn shown_columns(&self) -> Vec<usize> {
        let needle = self.search.as_ref().map(|s| s.text().to_lowercase()).unwrap_or_default();
        (0..self.columns.len())
            .filter(|&i| needle.is_empty() || self.columns[i].name.to_lowercase().contains(&needle))
            .collect()
    }

    /// The selected column, when there is one.
    pub(crate) fn column(&self) -> Option<&ColumnInfo> {
        self.shown_columns().get(self.cursor).map(|&i| &self.columns[i])
    }

    /// The lines of the order popup, by column: the order's keys in their order, then the
    /// other columns in the table's order.
    pub(crate) fn sort_rows(&self) -> Vec<String> {
        let keys = self.draft.order.iter().map(|k| k.col.clone());
        let others = self.columns.iter().map(|c| &c.name).filter(|n| self.draft.sort_of(n).is_none()).cloned();
        keys.chain(others).collect()
    }

    /// The terms of the selected column's conditions.
    pub(crate) fn rows(&self) -> Vec<usize> {
        self.column().map(|c| self.draft.where_.rows_of(&c.name)).unwrap_or_default()
    }

    /// The draft sends something else than what is applied, or hides other columns.
    pub(crate) fn edited(&self) -> bool {
        !self.draft.same_as(&self.applied) || !self.draft.same_hidden(&self.applied)
    }

    /// A text field has the keys: what is typed goes into it.
    pub(crate) fn typing(&self) -> bool {
        self.picker.is_none()
            && (self.search.is_some() && self.focus == DialogFocus::Columns
                || matches!(self.focus, DialogFocus::Value(..) | DialogFocus::Limit)
                || self.sql_fields().is_some() && matches!(self.focus, DialogFocus::SqlWhere | DialogFocus::SqlOrder))
    }

    /// The SQL view's fields, while it shows them (the statement's view has none to edit).
    pub(crate) fn sql_fields(&self) -> Option<&SqlSection> {
        self.sql.as_ref().filter(|s| s.view == SqlView::Fields)
    }

    /// The SQL view's view, while it is open.
    pub(crate) fn sql_view(&self) -> Option<SqlView> {
        self.sql.as_ref().map(|s| s.view)
    }

    /// The text field with the keys.
    pub(crate) fn input_mut(&mut self) -> Option<&mut TextInput> {
        if self.picker.is_some() {
            return None;
        }
        match self.focus {
            DialogFocus::Columns => self.search.as_mut(),
            DialogFocus::Value(_, k) => self.inputs.get_mut(k),
            DialogFocus::Limit => Some(&mut self.limit),
            DialogFocus::SqlWhere => {
                self.sql.as_mut().filter(|s| s.view == SqlView::Fields).map(|s| &mut s.where_.input)
            }
            DialogFocus::SqlOrder => {
                self.sql.as_mut().filter(|s| s.view == SqlView::Fields).map(|s| &mut s.order.input)
            }
            _ => None,
        }
    }

    /// The SQL view's field with the keys, when one has them.
    pub(crate) fn sql_field(&self) -> Option<&SqlField> {
        let s = self.sql_fields()?;
        match self.focus {
            DialogFocus::SqlWhere => Some(&s.where_),
            DialogFocus::SqlOrder => Some(&s.order),
            _ => None,
        }
    }

    /// Column `name` selected (the search closed when it hides it).
    pub(crate) fn select_column(&mut self, name: &str) {
        if !self.shown_columns().iter().any(|&i| self.columns[i].name == name) {
            self.search = None;
        }
        if let Some(at) = self.shown_columns().iter().position(|&i| self.columns[i].name == name) {
            self.cursor = at;
        }
    }

    /// What the dialog knows of column `name`; a column it does not list is of no known kind.
    pub(crate) fn column_info(&self, name: &str) -> ColumnInfo {
        self.columns.iter().find(|c| c.name == name).cloned().unwrap_or_else(|| ColumnInfo {
            name: name.to_string(),
            type_name: String::new(),
            kind: datarig_core::query::ColumnKind::Other,
            meta: None,
            enum_known: false,
            primary_key: false,
            foreign_key: false,
            not_null: false,
            invisible: false,
        })
    }

    /// The value fields of term `t`'s condition, as its values are now.
    pub(crate) fn fill_inputs(&mut self, t: usize) {
        let d = self.dialect;
        self.inputs = match self.draft.where_.terms().get(t).and_then(|t| t.row.as_ref()) {
            Some(row) => match row.op.arity() {
                draft::Arity::Zero => Vec::new(),
                draft::Arity::Two => {
                    let v = row.field_texts(d, &self.column_info(&row.col));
                    (0..2).map(|i| TextInput::new(v.get(i).map_or("", String::as_str))).collect()
                }
                _ => vec![TextInput::new(&row.input_text(d, &self.column_info(&row.col)))],
            },
            None => Vec::new(),
        };
    }

    /// The focus moved: typing starts a new undo step, and the value fields are those of the
    /// condition now focused.
    pub(crate) fn focus_on(&mut self, f: DialogFocus) {
        if f != self.focus {
            self.undo.leave_field();
        }
        // The search narrows the list while the list has the keys; leaving it keeps the column.
        if self.focus == DialogFocus::Columns && f != DialogFocus::Columns && self.search.is_some() {
            let name = self.column().map(|c| c.name.clone());
            self.search = None;
            if let Some(name) = name {
                self.select_column(&name);
            }
        }
        // The list narrows while its value field or the list itself has the keys.
        if let Some((t, _)) = self.narrow
            && !matches!(f, DialogFocus::Value(x, _) if x == t)
            && !matches!(f, DialogFocus::Values(_))
        {
            self.narrow = None;
        }
        let same_term = matches!((self.focus, f), (DialogFocus::Op(a) | DialogFocus::Value(a, _), DialogFocus::Op(b) | DialogFocus::Value(b, _)) if a == b);
        self.focus = f;
        if let DialogFocus::Op(t) | DialogFocus::Value(t, _) = f
            && !same_term
        {
            self.fill_inputs(t);
        }
        if let DialogFocus::Value(t, k) = f
            && self.inputs.len() <= k
        {
            self.focus = if k > 0 && !self.inputs.is_empty() { DialogFocus::Value(t, 0) } else { DialogFocus::Op(t) };
        }
    }

    /// The draft's terms changed from `before` (whatever changed them: a condition taken out,
    /// one added, undo, clear all, a text read back or picked): the focus, the value fields and
    /// the narrowing of the list stay on the term they were on, at its place now. A term changed
    /// in its place gets its value fields again from the draft, unless the change is what was
    /// `typed` in them. The focus on a term gone goes to the selected column's next condition,
    /// else to `+ add condition`.
    pub(crate) fn follow_terms(&mut self, before: &Where, typed: bool) {
        let (old, new) = (before.terms(), self.draft.where_.terms());
        if old == new {
            return;
        }
        let narrow = self.narrow.take().and_then(|(t, s)| match draft::follow(old, new, t) {
            draft::Moved::To(n) => Some((n, s)),
            draft::Moved::Gone(_) => None,
        });
        let focused = match self.focus {
            DialogFocus::Op(t) | DialogFocus::Value(t, _) => Some((t, draft::follow(old, new, t))),
            _ => None,
        };
        let changed = |t: usize, n: usize| old.get(t) != new.get(n);
        let refill = focused.and_then(|(t, m)| match m {
            draft::Moved::To(n) => (!typed && changed(t, n)).then_some(n),
            draft::Moved::Gone(_) => None,
        });
        self.narrow = narrow;
        match focused {
            None => {}
            Some((_, draft::Moved::To(n))) => {
                self.focus = match self.focus {
                    DialogFocus::Value(_, k) => DialogFocus::Value(n, k),
                    _ => DialogFocus::Op(n),
                };
                if let Some(n) = refill {
                    self.fill_inputs(n);
                }
            }
            Some((_, draft::Moved::Gone(at))) => {
                self.picker = None;
                self.undo.leave_field();
                match self.rows().into_iter().find(|&r| r >= at) {
                    Some(r) => {
                        self.focus = DialogFocus::Op(r);
                        self.fill_inputs(r);
                    }
                    None => {
                        self.inputs.clear();
                        self.focus = if self.column().is_some() { DialogFocus::Add } else { DialogFocus::Columns };
                    }
                }
            }
        }
    }

    /// The lines of the right pane the keys move through, top to bottom; none while the SQL view
    /// holds the pane.
    pub(crate) fn pane_lines(&self) -> Vec<DialogFocus> {
        if self.sql.is_some() {
            return Vec::new();
        }
        let above = self.column_lines.as_ref().map(ColumnLines::lines).unwrap_or_default();
        let mut lines: Vec<DialogFocus> = above.into_iter().map(DialogFocus::Line).collect();
        lines.extend(self.rows().into_iter().map(DialogFocus::Op));
        if self.column().is_some() {
            lines.push(DialogFocus::Add);
            if self.listed > 0 {
                lines.push(DialogFocus::Values(0));
            }
            lines.push(DialogFocus::Sort);
        }
        lines
    }

    /// The focus kept where the draft still has it: a term gone, a chip or key past the last.
    pub(crate) fn settle(&mut self) {
        // A condition popup stays on its column.
        if let Some(view::PopupKind::Condition { col }) = self.popup_kind()
            && self.column().is_none_or(|c| c.name != *col)
        {
            let col = col.clone();
            self.select_column(&col);
        }
        let terms = self.draft.where_.terms().len();
        let chips = self.draft.where_.chips().len();
        let keys = self.draft.order.len();
        self.focus = match self.focus {
            DialogFocus::Op(t) | DialogFocus::Value(t, _) if t >= terms || !self.rows().contains(&t) => {
                if self.column().is_some() { DialogFocus::Add } else { DialogFocus::Columns }
            }
            // The WHERE list keeps its `+ add condition` when no condition is left.
            DialogFocus::Chips(_) if chips == 0 && matches!(self.popup_kind(), Some(view::PopupKind::WhereList)) => {
                DialogFocus::Add
            }
            DialogFocus::Chips(_) if chips == 0 => DialogFocus::Columns,
            DialogFocus::Chips(i) => DialogFocus::Chips(i.min(chips - 1)),
            DialogFocus::Order(_) if keys == 0 => DialogFocus::Columns,
            DialogFocus::Order(i) => DialogFocus::Order(i.min(keys - 1)),
            DialogFocus::Values(_) if self.listed == 0 => DialogFocus::Add,
            DialogFocus::Values(i) => DialogFocus::Values(i.min(self.listed - 1)),
            DialogFocus::Sorted(i) => DialogFocus::Sorted(i.min(self.sort_rows().len().saturating_sub(1))),
            DialogFocus::Line(l) if !self.column_lines.as_ref().is_some_and(|c| c.lines().contains(&l)) => {
                if self.column().is_some() { DialogFocus::Add } else { DialogFocus::Columns }
            }
            f => f,
        };
        if let DialogFocus::Op(t) = self.focus {
            self.fill_inputs(t);
        }
        if let DialogFocus::Value(t, k) = self.focus
            && k >= self.inputs.len()
        {
            self.focus = DialogFocus::Op(t);
        }
        if self.limit.text() != self.draft.limit {
            self.limit.set(&self.draft.limit);
        }
        // The SQL view's fields follow the draft they were given (undone, a history pick).
        let (where_, order) = (self.draft.where_.text(), order_text(&self.draft.order, self.dialect));
        if let Some(s) = self.sql.as_mut() {
            if s.where_.from() != where_ {
                s.where_ = SqlField::new(&where_);
            }
            if s.order.from() != order {
                s.order = SqlField::new(&order);
            }
        }
        // The focus follows what is drawn: the SQL view in the right pane hides the column's
        // lines and the chips; its statement has no field to edit.
        let in_pane = matches!(
            self.focus,
            DialogFocus::Op(_)
                | DialogFocus::Value(..)
                | DialogFocus::Add
                | DialogFocus::Values(_)
                | DialogFocus::Sort
                | DialogFocus::Line(_)
                | DialogFocus::Chips(_)
        );
        let fields = matches!(self.focus, DialogFocus::SqlWhere | DialogFocus::SqlOrder);
        match self.sql_view() {
            None if fields || self.focus == DialogFocus::SqlOpen => self.focus = DialogFocus::Sql,
            Some(_) if in_pane => self.focus_on(DialogFocus::Sql),
            Some(SqlView::Statement) if fields => self.focus = DialogFocus::SqlOpen,
            _ => {}
        }
        let n = self.shown_columns().len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }
}

impl App {
    /// The open filter dialog.
    pub(crate) fn filter_dialog(&self) -> Option<&FilterDialog> {
        self.overlays.iter().find_map(|o| if let Overlay::FilterDialog(d) = o { Some(&**d) } else { None })
    }

    /// The filter dialog is the top overlay and its operator picker is open.
    pub(crate) fn filter_dialog_picker_on_top(&self) -> bool {
        matches!(self.overlays.top(), Some(Overlay::FilterDialog(d)) if d.picker.is_some())
    }

    /// The open filter dialog's draft as it would be sent: its `WHERE` text and its order as
    /// the app writes it.
    pub fn filter_dialog_draft(&self) -> Option<(String, String)> {
        let d = self.filter_dialog()?;
        Some((d.draft.where_.text(), datarig_core::query::order_text(&d.draft.order, d.dialect)))
    }

    /// What the open filter dialog's SQL view's `WHERE` and `ORDER BY` fields hold, while it
    /// shows them.
    pub fn filter_dialog_sql_fields(&self) -> Option<(String, String)> {
        let s = self.filter_dialog()?.sql_fields()?;
        Some((s.where_.input.text().to_string(), s.order.input.text().to_string()))
    }

    /// The kind of popup the open filter dialog is shown as, when it is one.
    pub fn filter_dialog_popup(&self) -> Option<view::PopupKindId> {
        self.filter_dialog()?.popup_kind().map(view::PopupKind::id)
    }

    pub(crate) fn filter_dialog_mut(&mut self) -> Option<&mut FilterDialog> {
        self.overlays.filter_dialog_mut()
    }

    /// `f`, `Space r f`: the filter dialog of the active table tab, on the grid's column, with
    /// the query its next run sends as its draft (what is applied, or what was asked for last
    /// and refused, declined or failed; a run the server refused: what the server said).
    pub(super) fn open_filter_dialog(&mut self) {
        let id = self.tab().id;
        let Some(q) = self.table_query_mut(id).map(|tq| tq.draft.clone()) else { return };
        let column = match &self.tab().results {
            Results::Rows(rs) => rs.columns.get(self.tab().grid.col).map(|c| c.meta.name.clone()),
            _ => None,
        };
        self.open_filter_dialog_with(id, &q, column.as_deref(), View::Full);
    }

    /// The filter dialog of table tab `id` with `q` as its draft, on column `column`, shown
    /// as `view`; it returns whether the dialog shows `view` now. The tab's dialog already open
    /// is the same editing session shown as `view` (its draft, undo and apply waiting kept, `q`
    /// not taken), except that the whole dialog does not turn into a popup; another tab's
    /// dialog waiting for its apply to be sent stays open, nothing else opened.
    pub(super) fn open_filter_dialog_with(&mut self, id: TabId, q: &Query, column: Option<&str>, view: View) -> bool {
        self.close_search_prompt();
        if let Some(d) = self.filter_dialog_mut() {
            if d.tab == id {
                if !d.is_popup() && matches!(view, View::Popup { .. }) {
                    return false;
                }
                d.set_view(view);
                if let Some(c) = column {
                    d.select_column(c);
                }
                d.narrow = None;
                d.values_scroll = 0;
                d.settle();
                return true;
            }
            if d.applying.is_some() {
                return false;
            }
        }
        let (Some(target), Some(name)) = (self.table_target(id), self.table_name(id)) else { return false };
        // The tab's own hidden columns (its table's saved ones, taken now, when it has none yet).
        self.table_view_seed(id);
        let hidden = self.hidden_columns(id);
        let Some(tq) = self.table_query(id) else { return false };
        let applied = Draft::from_query(tq.applied(), &target).with_hidden(&hidden);
        let before_last = tq
            .before_last
            .as_ref()
            .map(|q| Draft::from_query(q, &target).with_hidden(tq.before_hidden.as_deref().unwrap_or(&hidden)));
        let failure = tq.failure().map(|f| (f.message.clone(), f.at.clone()));
        let draft = Draft::from_query(q, &target).with_hidden(&hidden);
        let (columns, source) = self.filter_dialog_columns(id, &target);
        let loaded = self.filter_dialog_loaded(id);
        // Where the server said the failed filter is wrong: that chip underlined.
        let mark = failure
            .as_ref()
            .and_then(|(_, at)| at.clone())
            .map(|at| Mark::Where { term: apply::term_at(&draft.where_, &at), at });
        let message = failure.map(|(said, _)| match said {
            Some(text) => Notice::new(Msg::TableDialogFailed { said: text }, Level::Error),
            None => Notice::new(Label::TableDialogFailedPlain, Level::Error),
        });
        let mut d = FilterDialog {
            tab: id,
            table: format!("{}.{}", name.schema, name.name),
            dialect: target.dialect,
            columns,
            source,
            loaded,
            limit: TextInput::new(&draft.limit),
            draft,
            applied,
            before_last,
            undo: Undo::default(),
            focus: DialogFocus::Columns,
            cursor: 0,
            scroll: 0,
            search: None,
            picker: None,
            inputs: Vec::new(),
            message,
            mark,
            sql: None,
            applying: None,
            applying_hidden: None,
            view,
            view_gen: 0,
            hits: DialogHits::default(),
            press: Default::default(),
            hover: None,
            narrow: None,
            values_scroll: 0,
            rows_scroll: 0,
            listed: 0,
            values_drawn: true,
            list_of: None,
            tally: None,
            counting: None,
            exact: HashMap::new(),
            column_lines: None,
            popup_w: 0,
        };
        if let Some(c) = column {
            d.select_column(c);
        }
        self.overlays.push(Overlay::FilterDialog(Box::new(d)));
        true
    }

    /// The filter dialog of the active table tab, with the query its next run sends as its
    /// draft, shown as popup `kind` by `anchor`. A condition popup is on its column, its keys
    /// on the condition whose text is `term` (the first of the column's when none is), else on
    /// `+ add condition`; the add popup and the columns popup on the first column; the WHERE
    /// list on its first condition, else on its `+ add condition`; the order popup on its first
    /// line; the rows popup on its next page. The tab's dialog already open turns into the
    /// popup (the whole dialog stays as it is).
    pub(super) fn open_filter_popup(&mut self, kind: view::PopupKind, anchor: view::Anchor, term: Option<&str>) {
        let id = self.tab().id;
        let Some(q) = self.table_query(id).map(|tq| tq.draft.clone()) else { return };
        let column = match &kind {
            view::PopupKind::Condition { col } => Some(col.clone()),
            _ => None,
        };
        let id_of = kind.id();
        if !self.open_filter_dialog_with(id, &q, column.as_deref(), View::Popup { kind, anchor }) {
            return;
        }
        let Some(d) = self.filter_dialog_mut() else { return };
        match id_of {
            view::PopupKindId::WhereList => {
                let f = if d.draft.where_.chips().is_empty() { DialogFocus::Add } else { DialogFocus::Chips(0) };
                return d.focus_on(f);
            }
            view::PopupKindId::Order => return d.focus_on(DialogFocus::Sorted(0)),
            view::PopupKindId::Rows => return d.focus_on(DialogFocus::RowsItem(RowsItem::Next)),
            view::PopupKindId::Condition => {}
            view::PopupKindId::AddPick | view::PopupKindId::Columns => {
                d.cursor = 0;
                d.scroll = 0;
                return d.focus_on(DialogFocus::Columns);
            }
        }
        let rows = d.rows();
        let same = rows.iter().copied().find(|&t| term.is_some() && d.draft.where_.terms()[t].text.as_deref() == term);
        let focus = same.or(rows.first().copied()).map_or(DialogFocus::Add, DialogFocus::Op);
        d.focus_on(focus);
    }

    /// What table tab `id`'s bar showed is gone (another tab active, another result shown, the
    /// tab bound to another connection): a popup of the tab's dialog closes as `Esc` closes it.
    /// The whole dialog stays.
    pub(super) fn filter_popup_leave(&mut self, id: TabId) {
        if self.filter_dialog().is_some_and(|d| d.tab == id && d.is_popup()) {
            self.filter_dialog_dismiss();
        }
    }

    /// How many rows table tab `id` holds of its query; `None` when it holds none.
    fn filter_dialog_loaded(&self, id: TabId) -> Option<usize> {
        let shown = self.table_query(id).is_some_and(|tq| tq.shown.is_some());
        match self.tabs.get(id).map(|t| &t.results) {
            Some(Results::Rows(rs)) if shown => Some(rs.rows.len()),
            _ => None,
        }
    }

    /// Table tab `id` read its table's catalogue (with its keys) or rows of its query: its open
    /// dialog's columns become those it would open with now, the selected one kept by its name
    /// (the list's first when it is gone). A condition popup whose column is gone from them
    /// would show another column: it turns into the whole dialog in place (its draft, undo and
    /// apply waiting kept, the lines it had above it dropped), saying why.
    pub(crate) fn filter_dialog_columns_came(&mut self, id: TabId) {
        if self.filter_dialog().is_none_or(|d| d.tab != id) {
            return;
        }
        let Some(target) = self.table_target(id) else { return };
        let (columns, source) = self.filter_dialog_columns(id, &target);
        let loaded = self.filter_dialog_loaded(id);
        let Some(d) = self.filter_dialog_mut() else { return };
        let selected = d.column().map(|c| c.name.clone());
        d.columns = columns;
        d.source = source;
        d.loaded = loaded;
        match selected {
            Some(name) if d.columns.iter().any(|c| c.name == name) => d.select_column(&name),
            _ => d.cursor = 0,
        }
        let gone = match d.popup_kind() {
            Some(view::PopupKind::Condition { col }) if !d.columns.iter().any(|c| c.name == *col) => Some(col.clone()),
            _ => None,
        };
        if let Some(col) = gone {
            d.set_view(View::Full);
            d.focus_on(DialogFocus::Columns);
            let column = crate::text::escape_controls(&col);
            d.message = Some(Notice::new(Msg::TableColumnPopupGone { column }, Level::Warning));
        }
        d.settle();
    }

    /// The columns of table tab `id`'s table: the catalogue's, in the table's order, when the
    /// key-only read on the tab's metadata session said them; else those of the rows loaded
    /// (with why when that read failed); else the names the app knows. Each with the rows'
    /// column of that name when rows are loaded: what it compares by is known only then.
    fn filter_dialog_columns(&self, id: TabId, target: &Target) -> (Vec<ColumnInfo>, ColumnSource) {
        let Some(t) = self.tabs.get(id) else { return (Vec::new(), ColumnSource::Result) };
        let d = target.dialect;
        let on = self.keys_on(t);
        let tq = t.doc.table_query.as_ref();
        let metas: Vec<&datarig_core::driver::ColumnMeta> = match &t.results {
            Results::Rows(rs) if tq.is_some_and(|q| q.shown.is_some()) => rs.columns.iter().map(|c| &c.meta).collect(),
            _ => Vec::new(),
        };
        let structure = self.table_structure_of(id);
        let enum_known = |name: &str| {
            structure.and_then(|s| s.columns.iter().find(|c| c.name == name)).is_some_and(|c| !c.enum_labels.is_empty())
        };
        let with_meta = |mut c: ColumnInfo| {
            if let Some(m) = metas.iter().find(|m| m.name == c.name) {
                c = c.with_meta(m);
            }
            c.enum_known = enum_known(&c.name);
            c
        };
        let (catalogue, failed) = match tq.map(|q| &q.order_keys) {
            Some(OrderKeysState::Known { on: o, keys }) if Some(o) == on.as_ref() => (keys.columns.as_ref(), None),
            Some(OrderKeysState::Failed { on: o, reason }) if Some(o) == on.as_ref() => (None, Some(reason.clone())),
            _ => (None, None),
        };
        if let Some(cols) = catalogue.filter(|c| !c.is_empty()) {
            return (
                cols.iter().map(|c| with_meta(ColumnInfo::from_catalogue(d, c))).collect(),
                ColumnSource::Catalogue,
            );
        }
        let source = failed.map_or(ColumnSource::Result, ColumnSource::ResultFailed);
        let columns = if metas.is_empty() {
            target
                .columns
                .iter()
                .map(|f| ColumnInfo {
                    name: f.name.clone(),
                    type_name: String::new(),
                    kind: f.kind,
                    meta: None,
                    enum_known: false,
                    primary_key: false,
                    foreign_key: false,
                    not_null: false,
                    invisible: false,
                })
                .map(with_meta)
                .collect()
        } else {
            metas.iter().map(|m| with_meta(ColumnInfo::from_meta(m))).collect()
        };
        (columns, source)
    }
}
