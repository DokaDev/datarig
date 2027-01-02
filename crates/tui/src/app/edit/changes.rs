//! A result's pending changes as they are shown: how many of each kind, every reason they
//! cannot be applied yet (each with the row and the column it is about), one line per changed
//! cell, and the statements that apply them ([`ChangesModel`]).
//!
//! The model is made from the changes and what was counted for them ([`Checks`], kept with the
//! result), and kept with the result while neither moves: it is not made again for every frame.
//! What else it reads is read as it is when it is made, also while the preview is open: the
//! server's time zone and the session's values the rows were read in (which say whether a value
//! as read is shown whole).

use super::preview::{PreviewLine, VALUE_W, literals};
use super::*;
use datarig_core::driver::{ReadIn, SessionValues, ValueKind};
use datarig_core::edit::{Choice, Facts, Origin, Plan, PlanError, RowEdit};
use datarig_i18n::{Lang, Localized};
use std::cell::{Cell as Count, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What was counted for a result's changes, and the user's choices of identical rows. Changed
/// only by its methods, each of which moves its version.
#[derive(Debug, Default)]
pub struct Checks {
    asked: Vec<(u64, usize)>,
    matches: BTreeMap<usize, u64>,
    choices: BTreeMap<usize, Choice>,
    failed: Option<String>,
    for_revision: u64,
    /// Moves on every change of these.
    version: u64,
}

impl Checks {
    /// Counts asked and not answered yet: their id and the row each counts.
    pub fn asked(&self) -> &[(u64, usize)] {
        &self.asked
    }

    /// The rows of the table each changed row matched.
    pub fn matches(&self) -> &BTreeMap<usize, u64> {
        &self.matches
    }

    /// The user's choices of rows that match several identical rows.
    pub fn choices(&self) -> &BTreeMap<usize, Choice> {
        &self.choices
    }

    /// Why the rows could not be counted.
    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// The revision of the changes they are for ([`EditBatch::revision`]).
    pub fn for_revision(&self) -> u64 {
        self.for_revision
    }

    /// A count failed, so how many rows the changes match is not known.
    pub(super) fn count_failed(&self) -> bool {
        self.failed.is_some()
    }

    /// Asked again for the changes at `revision`: counts `asked`, nothing answered or chosen.
    pub(super) fn restart(&mut self, revision: u64, asked: Vec<(u64, usize)>) {
        *self = Checks { asked, for_revision: revision, version: self.version + 1, ..Checks::default() };
    }

    /// The answer to count `qid`: the rows it matched, or why it failed (the other counts are
    /// then not waited for).
    pub(super) fn answered(&mut self, qid: u64, result: Result<u64, Option<String>>) {
        let Some(k) = self.asked.iter().position(|(id, _)| *id == qid) else { return };
        let (_, row) = self.asked.remove(k);
        match result {
            Ok(n) => {
                self.matches.insert(row, n);
            }
            Err(text) => {
                self.failed = text;
                self.asked.clear();
            }
        }
        self.version += 1;
    }

    /// The user's choice for row `row`, which matches several identical rows.
    pub(super) fn choose(&mut self, row: usize, choice: Choice) {
        self.choices.insert(row, choice);
        self.version += 1;
    }
}

/// Where the plan of a result's changes stands.
#[derive(Clone, Debug)]
pub(crate) enum Planned {
    Counting,
    /// Its statements are written away from the screen's thread ([`App::write_changes`]).
    Preparing,
    Failed(String),
    /// New rows' cells left to a default their column lacks (`PlanError::NoDefault`,
    /// `PlanError::NotShown`).
    NoDefault(Vec<PlanError>),
    Refused(PlanError),
    Ready(Plan),
    /// Applied: the statements sent.
    Sent(Vec<edit::Step>),
}

/// A reason the changes cannot be applied yet, with the row (and the column) it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// In words, the row named as the list names it (`new 1 · email is NOT NULL …`).
    pub text: String,
    /// In words without the row's name, as it is listed under its row.
    pub bare: String,
    pub at: Option<(RowAt, Option<usize>)>,
    /// A row that matches several identical rows: the Apply asks which.
    pub choice: bool,
}

/// What a line of the changes does to its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Changed,
    Inserted,
    Deleted,
}

/// How a line names its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// By its key's values as read (`id=16`, `a=1,b=2`).
    Key(String),
    /// A row found by its values: its row in the grid, counted from 1.
    Row(usize),
    /// A new row: which one, counted from 1 in the order the grid shows them.
    New(usize),
}

/// A line of the Changes tab's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListEntry {
    /// Problem `k` of the model.
    Problem(usize),
    /// Line `k` of the model's changed cells.
    Line(usize),
    /// The name of a row with problems and no changed cell listed.
    Row(RowAt, Pointer),
    /// Line `k` of what is not checked ([`ChangesModel::unchecked`]).
    Unchecked(usize),
}

/// One changed cell (a whole row for a delete and a new row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListLine {
    pub mark: Mark,
    pub at: RowAt,
    /// The cell's column (`None`: the whole row).
    pub col: Option<usize>,
    /// The row's name, on its first line only.
    pub row: Option<Pointer>,
    /// The column's name (empty for the whole row).
    pub column: String,
    /// The value as read, as a literal.
    pub old: Option<String>,
    /// The value it is to be, as a literal; a new row's cells as `column=value · …`.
    pub new: Option<String>,
}

/// A result's pending changes as they are shown.
#[derive(Debug)]
pub struct ChangesModel {
    pub title: Localized,
    /// How many of each kind (`2 updates · 1 insert`).
    pub summary: String,
    /// Every reason they cannot be applied yet, the count's failure first.
    pub problems: Vec<Problem>,
    /// The changed cells: deletes, updates and inserts, as the plan orders them.
    pub list: Vec<ListLine>,
    /// The lines of the list, in order ([`entries`]).
    pub entries: Vec<ListEntry>,
    /// The columns in which a newer value would be overwritten or deleted unseen, a line for each reason
    /// ([`edit::Unchecked`]).
    pub unchecked: Vec<String>,
    /// The statements as the preview shows them, or why there are none yet.
    pub sql: Vec<PreviewLine>,
    /// The statements' dialect (their colors).
    pub dialect: Dialect,
    pub(super) planned: Planned,
    /// Why the changes cannot be applied now, in words (`None`: they can).
    pub(super) why_not: Option<String>,
}

impl ChangesModel {
    /// How many columns the Apply overwrites or deletes values of without a look whether all of them are newer, and
    /// whether some of those are looked at in part.
    pub(super) fn unchecked_columns(&self) -> (u64, bool) {
        let Planned::Ready(plan) = &self.planned else { return (0, false) };
        let columns: BTreeSet<usize> = plan.unchecked.iter().map(|(c, _)| *c).collect();
        (columns.len() as u64, plan.unchecked.iter().any(|(_, why)| why.in_part()))
    }
}

/// What a model was made for: the result, the revision of its changes, of what was counted, and
/// what its words and the values shown whole depend on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ModelKey {
    result: u64,
    revision: u64,
    checks: u64,
    format: EditFormat,
    lang: Lang,
    /// The rows the grid shows before the new rows.
    before_new: usize,
    zone: Option<String>,
    /// Made from what an Apply changed (no change pending).
    applied: bool,
    /// Made from the statements of an Apply of the changes that is sent and not answered.
    sending: bool,
    /// The tab's dialect and the session's values the rows were read in: whether a value as read
    /// is shown whole.
    dialect: Dialect,
    read_in: ReadIn,
    /// How the session writes dates as text now (a pasted value of a `styled` column is judged
    /// by it).
    text: Option<datarig_core::driver::TextStyle>,
    /// How the rows' own were written: a check reads them again so.
    came_in: Option<datarig_core::driver::TextStyle>,
    /// What the session's values are read in now.
    values: Option<SessionValues>,
    styled: Vec<super::PastedStyle>,
    dated: Vec<datarig_core::driver::Dated>,
    /// The NULL token a paste reads (an empty pasted value's problem names it).
    null: datarig_core::config::PasteNull,
}

/// The values of changes, in bytes, from which their statements are written away from the screen's thread: less is
/// written in a few milliseconds.
const WRITTEN_AWAY: usize = 256 * 1024;

/// What the statements of changes are made from, beside the changes and their target.
struct Source {
    format: EditFormat,
    asked: bool,
    failed: Option<String>,
    matches: BTreeMap<usize, u64>,
    choices: BTreeMap<usize, Choice>,
    read: AsRead,
    /// The columns whose text may be another value now.
    moved: BTreeSet<usize>,
    /// The storage classes of the values as read, where the driver said them.
    classes: Option<datarig_core::results::Classes>,
    invalid: Arc<super::Invalids>,
    text_in: Option<edit::WrittenIn>,
    zone: Option<String>,
    lang: Lang,
}

/// The statements of changes, or why there are none.
#[derive(Clone, Debug)]
pub struct WrittenEdits {
    planned: Planned,
    /// Every reason they cannot be applied (none when they can).
    problems: Vec<PlanError>,
    /// The statements as the preview shows them (none without statements).
    lines: Vec<PreviewLine>,
}

impl Source {
    /// Writes the statements of `batch`'s changes to `target`.
    fn write(&self, target: &EditTarget, batch: &EditBatch) -> WrittenEdits {
        let not_whole = self.read.not_whole(batch);
        let whole = |r: usize, c: usize| !not_whole.contains(&(r, c)) && !self.moved.contains(&c);
        let class = |r: usize, c: usize, v: &str| self.classes.as_ref().map(|k| k.of(r, c, v));
        let facts = Facts {
            class: &class,
            whole: &whole,
            matches: &self.matches,
            choices: &self.choices,
            invalid: &self.invalid.set,
            text_in: self.text_in.clone(),
            invalid_for: self.invalid.revision,
            zone: self.zone.as_deref(),
        };
        let f = edit::format(self.format);
        let planned = self.planned(target, batch, &*f, &facts);
        let problems = match planned {
            // WrittenEdits for every row: none has a problem.
            Planned::Ready(_) => Vec::new(),
            _ => edit::plan_problems(target, batch, &*f, &facts),
        };
        let lines = match &planned {
            Planned::Ready(plan) => step_lines(&I18n::new(self.lang), &plan.steps, f.language().dialect()),
            _ => Vec::new(),
        };
        WrittenEdits { planned, problems, lines }
    }

    /// Where the plan of `batch`'s changes to `target` stands, with what was counted.
    fn planned(&self, target: &EditTarget, batch: &EditBatch, f: &dyn edit::EditSql, facts: &Facts) -> Planned {
        let missing: Vec<PlanError> = edit::no_default(target, batch)
            .into_iter()
            .map(|(id, column)| PlanError::NoDefault { origin: Origin::New(id), column })
            .chain(
                edit::not_shown(target, batch)
                    .into_iter()
                    .map(|(id, column)| PlanError::NotShown { origin: Origin::New(id), column }),
            )
            .collect();
        if !missing.is_empty() {
            return Planned::NoDefault(missing);
        }
        if let Some(e) = &self.failed {
            return Planned::Failed(e.clone());
        }
        if self.asked {
            return Planned::Counting;
        }
        match edit::plan(target, batch, f, facts) {
            Ok(plan) => Planned::Ready(plan),
            Err(e) => Planned::Refused(e),
        }
    }
}

/// Statements with the lines they are shown as, kept while they are sent and after: the same are not read again.
#[derive(Debug)]
struct Lines {
    steps: Vec<Arc<str>>,
    lang: Lang,
    lines: Vec<PreviewLine>,
}

impl Lines {
    fn are_of(&self, steps: &[edit::Step], lang: Lang) -> bool {
        self.lang == lang
            && self.steps.len() == steps.len()
            && self.steps.iter().zip(steps).all(|(a, b)| Arc::ptr_eq(a, &b.sql))
    }
}

/// How many bytes the values of `batch` have, read and new.
fn value_bytes(batch: &EditBatch) -> usize {
    let new = |v: &Value| if let Value::Text(t) = v { t.len() } else { 0 };
    let read = batch
        .rows()
        .map(|(_, e)| e.orig.iter().flatten().map(String::len).sum::<usize>() + e.set.values().map(new).sum::<usize>());
    read.sum::<usize>() + batch.drafts().iter().flat_map(|d| &d.cells).map(new).sum::<usize>()
}

/// What a model is made for, and the target it is for.
type MadeFor = (ModelKey, EditTarget);

/// What statements are written for: as a model, but for what was counted, not for which count it was.
type WrittenFor = (MadeFor, Option<String>, BTreeMap<usize, u64>, BTreeMap<usize, Choice>);

/// A result's changes model as last made.
#[derive(Debug, Default)]
pub struct ModelCache {
    made: RefCell<Option<(MadeFor, Arc<ChangesModel>)>>,
    /// The statements being written away from the screen's thread, by their number: one at a time.
    writing: RefCell<Option<(u64, WrittenFor)>>,
    /// Those written last, for the next look at the same changes: an Apply counts its rows afresh, and
    /// most often finds the same.
    written: RefCell<Option<(WrittenFor, WrittenEdits)>>,
    lines: RefCell<Option<Lines>>,
    /// How many times a model was made: read only by tests, which see from it whether the
    /// model was kept.
    builds: Count<u64>,
}

impl ModelCache {
    /// How many times a model was made (for tests: whether the model was kept).
    pub fn builds(&self) -> u64 {
        self.builds.get()
    }

    /// Statements `job` are written: the model is made again with them, if it still waits for them.
    fn came(&mut self, job: u64, w: WrittenEdits) {
        if let Some((_, made_for)) = self.writing.get_mut().take_if(|(id, _)| *id == job) {
            *self.written.get_mut() = Some((made_for, w));
            *self.made.get_mut() = None;
        }
    }
}

/// How a result's values were read, and what says whether one is shown whole.
struct AsRead {
    dialect: Dialect,
    columns: Vec<datarig_core::driver::ColumnMeta>,
    read_in: ReadIn,
    server_zone: Option<String>,
    /// The settings that text of a `styled` column was written in are not known: none of it is shown whole.
    unsure: bool,
}

impl AsRead {
    /// Of `rs`; `now`: the settings the session writes text in now.
    fn of(dialect: Dialect, rs: &ResultSet, zone: Option<&str>, now: Option<&datarig_core::driver::TextStyle>) -> Self {
        Self {
            dialect,
            columns: rs.columns.iter().map(|c| c.meta.clone()).collect(),
            read_in: rs.read_in.clone(),
            server_zone: zone.map(str::to_string),
            unsure: rs.text_came_in.is_none() && !now.is_some_and(|now| now.reads_anywhere()),
        }
    }

    /// Value `v` of column `c` is shown whole.
    fn whole(&self, c: usize, v: &str) -> bool {
        self.columns.get(c).is_none_or(|m| {
            !(self.unsure && m.styled) && shown_whole(self.dialect, m, &self.read_in, v, self.server_zone.as_deref())
        })
    }

    /// The cells (row, column) of `batch`'s rows as read that are not shown whole.
    fn not_whole(&self, batch: &EditBatch) -> BTreeSet<(usize, usize)> {
        let cells = batch.rows().flat_map(|(r, e)| e.orig.iter().enumerate().map(move |(c, v)| ((r, c), v)));
        cells.filter(|((_, c), v)| v.as_ref().is_some_and(|v| !self.whole(*c, v))).map(|(at, _)| at).collect()
    }
}

/// The time zone of the session that `rs` was read in, where its driver says it.
fn zone_read(rs: &ResultSet) -> Option<&str> {
    match &rs.read_in {
        ReadIn::Values(v) => Some(&v.time_zone),
        ReadIn::Unknown | ReadIn::Changed => None,
    }
}

/// The columns of `rs` (found as `target` says) that hold text which is not compared exactly, where the session writes
/// text in another character set `now` than when they were read: the same text may be another value there (`?` for
/// what the set does not have). A point in time needs no such look: the Apply reads the time zone first
/// ([`edit::Expect::Zone`]), and what was read in settings that are not known is not whole ([`not_whole`]).
fn moved(rs: &ResultSet, target: &EditTarget, now: Option<&SessionValues>) -> BTreeSet<usize> {
    let ReadIn::Values(read) = &rs.read_in else { return BTreeSet::new() };
    if now.is_some_and(|now| now.charset == read.charset) {
        return BTreeSet::new();
    }
    let exact = |c: usize| {
        let column = target.columns.get(c).and_then(Option::as_ref);
        column.is_none_or(|c| c.exact == edit::Exactness::Exact)
    };
    let text = |c: usize| matches!(rs.columns[c].meta.kind, ValueKind::Text | ValueKind::Json | ValueKind::Other);
    (0..rs.columns.len()).filter(|&c| text(c) && !exact(c)).collect()
}

/// `v` as a line of the changes says it: a text quoted and cut as the preview's values are.
fn literal(v: &Value) -> String {
    match v {
        Value::Text(t) => literals::quoted_escaped(t, VALUE_W),
        Value::Null => "NULL".into(),
        Value::Default => "DEFAULT".into(),
    }
}

/// The longest a key pointer is, in columns.
const POINTER_W: usize = 24;

/// Column `c` of `names` as the list names it: its control characters spelled out.
fn column_name(names: &[String], c: usize) -> String {
    crate::text::escape_controls(names.get(c).map_or("", String::as_str))
}

/// How the list names read row `row` of `target` (`orig`: its values as read; `names`: the
/// result's column names): by its key's values, or its row in the grid.
fn read_pointer(target: &EditTarget, names: &[String], row: usize, orig: &[Cell]) -> Pointer {
    match &target.identity {
        Identity::Key { columns, .. } => {
            let parts: Vec<String> = columns
                .iter()
                .map(|&c| {
                    let v = orig.get(c).cloned().flatten();
                    let v = v.as_deref().map_or("NULL".into(), crate::text::escape_controls);
                    format!("{}={v}", column_name(names, c))
                })
                .collect();
            Pointer::Key(crate::text::clip_escaped(&parts.join(","), POINTER_W))
        }
        Identity::Values { .. } => Pointer::Row(row + 1),
    }
}

/// How the list names row `at` of `batch`'s changes to `target` (`names`: the result's column
/// names); a row read with no change, or without a target, is named by its row in the grid.
/// `None`: a new row `batch` does not have.
pub(super) fn row_pointer(
    target: Option<&EditTarget>,
    batch: &EditBatch,
    names: &[String],
    at: RowAt,
) -> Option<Pointer> {
    match at {
        RowAt::Read(r) => Some(match (target, batch.row(r)) {
            (Some(t), Some(e)) => read_pointer(t, names, r, &e.orig),
            _ => Pointer::Row(r + 1),
        }),
        RowAt::New(id) => batch.drafts().iter().position(|d| d.id == id).map(|i| Pointer::New(i + 1)),
    }
}

/// [`row_pointer`] in words, `?` for a row it does not find.
pub(super) fn row_text(
    i18n: &datarig_i18n::I18n,
    target: Option<&EditTarget>,
    batch: &EditBatch,
    names: &[String],
    at: RowAt,
) -> String {
    row_pointer(target, batch, names, at).map_or_else(|| "?".to_string(), |p| pointer_text(i18n, &p))
}

/// Pointer `p` in words (`id=5`, `row 31`, `new 1`).
pub fn pointer_text(i18n: &datarig_i18n::I18n, p: &Pointer) -> String {
    match p {
        Pointer::Key(k) => k.clone(),
        Pointer::Row(n) => i18n.msg(&Msg::ChangesRow { n: n.to_string() }).to_string(),
        Pointer::New(n) => i18n.msg(&Msg::ChangesNew { n: n.to_string() }).to_string(),
    }
}

/// The lines of the list of `list` and `problems`: the problems about no row first, then each
/// row's lines with its problems under them; a row with problems and no line of its own is
/// named (`pointer`) on a line before them.
pub(super) fn entries(problems: &[Problem], list: &[ListLine], pointer: impl Fn(RowAt) -> Pointer) -> Vec<ListEntry> {
    let mut out = Vec::new();
    // Each row's problems, in order.
    let mut of: BTreeMap<RowAt, Vec<usize>> = BTreeMap::new();
    for (k, p) in problems.iter().enumerate() {
        match p.at {
            Some((at, _)) => of.entry(at).or_default().push(k),
            None => out.push(ListEntry::Problem(k)),
        }
    }
    let mut i = 0;
    while i < list.len() {
        let at = list[i].at;
        let end = i + list[i..].iter().take_while(|l| l.at == at).count();
        out.extend((i..end).map(ListEntry::Line));
        out.extend(of.remove(&at).into_iter().flatten().map(ListEntry::Problem));
        i = end;
    }
    // The rows left, in the order of their first problem.
    for p in problems {
        if let Some((at, _)) = p.at
            && let Some(ks) = of.remove(&at)
        {
            out.push(ListEntry::Row(at, pointer(at)));
            out.extend(ks.into_iter().map(ListEntry::Problem));
        }
    }
    out
}

/// The lines of `batch`'s changes to the rows of `target` (`names`: the result's column names):
/// deletes, then updates, then new rows; one line per changed cell, the row named on its first.
/// A new row is one line: the values set, then how many columns are left to their default.
pub(super) fn list_lines(target: &EditTarget, batch: &EditBatch, names: &[String]) -> Vec<ListLine> {
    let name = |c: usize| column_name(names, c);
    let pointer = |row: usize, e: &RowEdit| read_pointer(target, names, row, &e.orig);
    let mut out = Vec::new();
    for (row, e) in batch.rows().filter(|(_, e)| e.delete) {
        let (at, row) = (RowAt::Read(row), Some(pointer(row, e)));
        out.push(ListLine { mark: Mark::Deleted, at, col: None, row, column: String::new(), old: None, new: None });
    }
    for (row, e) in batch.rows().filter(|(_, e)| !e.delete) {
        for (k, (&c, v)) in e.set.iter().enumerate() {
            let old = Some(e.orig.get(c).cloned().flatten().map_or(Value::Null, Value::Text));
            out.push(ListLine {
                mark: Mark::Changed,
                at: RowAt::Read(row),
                col: Some(c),
                row: (k == 0).then(|| pointer(row, e)),
                column: name(c),
                old: old.as_ref().map(literal),
                new: Some(literal(v)),
            });
        }
    }
    for (i, d) in batch.drafts().iter().enumerate() {
        let mut cells: Vec<String> = (d.cells.iter().enumerate())
            .filter(|(_, v)| **v != Value::Default)
            .map(|(c, v)| format!("{}={}", name(c), literal(v)))
            .collect();
        // A computed column takes no value: it is not left to a default.
        let left = (d.cells.iter().enumerate())
            .filter(|(c, v)| **v == Value::Default && target.columns.get(*c).is_some_and(Option::is_some))
            .count();
        if left > 0 {
            cells.push(format!("DEFAULT \u{D7}{left}"));
        }
        out.push(ListLine {
            mark: Mark::Inserted,
            at: RowAt::New(d.id),
            col: None,
            row: Some(Pointer::New(i + 1)),
            column: String::new(),
            old: None,
            new: Some(cells.join(" \u{B7} ")),
        });
    }
    out
}

impl App {
    /// The model of the active tab's shown result's changes, in the format its server takes.
    pub fn shown_changes(&self) -> Option<Arc<ChangesModel>> {
        if self.tabs.is_empty() {
            return None;
        }
        let t = self.tab();
        let rs = rows_of(t)?;
        self.changes_model(t.id, rs.id, self.tab_edit_format(t.id)?)
    }

    /// The model of tab `tab`'s shown result's changes, while it is result `result` and its target
    /// is resolved, in format `format`; made again only when the changes, what was counted for
    /// them, the target, the language, the rows shown before the new rows, the server's time
    /// zone or the session's values the rows were read in moved.
    pub(crate) fn changes_model(&self, tab: TabId, result: u64, format: EditFormat) -> Option<Arc<ChangesModel>> {
        let t = self.tabs.get(tab)?;
        let rs = rows_of(t).filter(|rs| rs.id == result)?;
        let Target::Ready(target) = &rs.edit.target else { return None };
        // One or all of identical rows, as the sessions stand now.
        let target = self.judged_target(t, rs, target, format);
        let zone = self.tab_keys(t).catalog().and_then(|k| k.server_zone());
        let key = ModelKey {
            result,
            revision: rs.edit.batch.revision(),
            checks: rs.edit.checks.version,
            format,
            lang: self.i18n.lang,
            before_new: rs.rows.len() + rs.edit.applied_new(),
            zone: zone.map(str::to_string),
            applied: rs.edit.batch.is_empty() && rs.edit.applied.is_some(),
            sending: sent(t, rs).is_some(),
            dialect: self.tab_dialect(t.id),
            read_in: rs.read_in.clone(),
            text: t.exec.text.clone(),
            came_in: rs.text_came_in.clone(),
            values: t.exec.values.clone(),
            styled: rs.edit.styled.clone(),
            dated: rs.columns.iter().map(|c| c.meta.dated).collect(),
            null: self.prefs.paste_null,
        };
        let cache = &rs.edit.changes;
        if let Some(((k, x), m)) = &*cache.made.borrow()
            && *k == key
            && *x == *target
        {
            return Some(m.clone());
        }
        // Statements of changes that moved are not wanted again, and may be long.
        cache.written.borrow_mut().take_if(|(((k, _), ..), _)| k.revision != key.revision);
        let made_for = (key, target.into_owned());
        let m = Arc::new(self.make_changes(t, rs, &made_for, zone));
        cache.builds.set(cache.builds.get() + 1);
        *cache.made.borrow_mut() = Some((made_for, m.clone()));
        Some(m)
    }

    /// The statements of `rs`'s changes, for `made_for`. Those with many long values are written away from the
    /// screen's thread: [`Planned::Preparing`] until they came ([`App::on_edits_written`]).
    fn write_changes(&self, t: &Tab, rs: &ResultSet, made_for: &MadeFor, source: Source) -> WrittenEdits {
        let cache = &rs.edit.changes;
        let (target, batch) = (&made_for.1, &rs.edit.batch);
        let Some(tx) = self.tx.clone().filter(|_| value_bytes(batch) >= WRITTEN_AWAY) else {
            return source.write(target, batch);
        };
        let none = |planned| WrittenEdits { planned, problems: Vec::new(), lines: Vec::new() };
        // WrittenEdits once every row is counted.
        if source.asked && source.failed.is_none() {
            return none(Planned::Counting);
        }
        let (key, target_of) = made_for.clone();
        let for_these = (
            (ModelKey { checks: 0, ..key }, target_of),
            source.failed.clone(),
            source.matches.clone(),
            source.choices.clone(),
        );
        if let Some((_, w)) = cache.written.borrow().as_ref().filter(|(x, _)| *x == for_these) {
            return w.clone();
        }
        // Others being written are for changes that moved: these come after them.
        let mut writing = cache.writing.borrow_mut();
        if writing.is_none() {
            let job = self.edits_written.get() + 1;
            self.edits_written.set(job);
            *writing = Some((job, for_these));
            let (tab, result) = (t.id, rs.id);
            let (target, batch) = (target.clone(), batch.clone());
            std::thread::spawn(move || {
                let written = Box::new(source.write(&target, &batch));
                let _ = tx.send(AppEvent::EditsWritten { tab, result, job, written });
            });
        }
        none(Planned::Preparing)
    }

    /// Statements `job` of tab `tab`'s result `result` are written.
    pub(in crate::app) fn on_edits_written(&mut self, tab: TabId, result: u64, job: u64, w: WrittenEdits) {
        let Some(t) = self.tabs.get_mut(tab) else { return };
        if let Some(rs) = t.row_results_mut().find(|rs| rs.id == result) {
            rs.edit.changes.came(job, w);
        }
    }

    /// The lines of statements `steps` that were sent, as the preview shows them.
    fn sent_lines(&self, rs: &ResultSet, steps: &[edit::Step], dialect: Dialect) -> Vec<PreviewLine> {
        let (mut kept, lang) = (rs.edit.changes.lines.borrow_mut(), self.i18n.lang);
        if let Some(l) = kept.as_ref().filter(|l| l.are_of(steps, lang)) {
            return l.lines.clone();
        }
        let lines = step_lines(&self.i18n, steps, dialect);
        let steps = steps.iter().map(|s| s.sql.clone()).collect();
        *kept = Some(Lines { steps, lang, lines: lines.clone() });
        lines
    }

    /// Whether value `v` of column `c` of `rs` (shown in tab `t`) is shown whole.
    pub(super) fn whole_as_read(&self, t: &Tab, rs: &ResultSet) -> impl Fn(usize, &str) -> bool + use<> {
        let zone = self.tab_keys(t).catalog().and_then(|k| k.server_zone());
        let read = AsRead::of(self.tab_dialect(t.id), rs, zone, t.exec.text.as_ref());
        move |c, v| read.whole(c, v)
    }

    fn make_changes(&self, t: &Tab, rs: &ResultSet, made_for: &MadeFor, zone: Option<&str>) -> ChangesModel {
        let (ModelKey { format, .. }, target) = made_for;
        let format = *format;
        let i18n = &self.i18n;
        // Nothing pending after an Apply: what it changed, and the statements it sent.
        let applied = rs.edit.applied.as_deref().filter(|_| rs.edit.batch.is_empty());
        let batch = applied.map_or(&rs.edit.batch, |a| &a.batch);
        let table = crate::text::escape_controls(&format!("{}.{}", target.table.schema, target.table.name));
        let title = i18n.msg(&Msg::EditPreviewTitle { table });
        let c = batch.counts();
        let summary = [
            (c.updates > 0).then_some(Msg::EditPreviewUpdates { count: c.updates as u64 }),
            (c.inserts > 0).then_some(Msg::EditPreviewInserts { count: c.inserts as u64 }),
            (c.deletes > 0).then_some(Msg::EditPreviewDeletes { count: c.deletes as u64 }),
        ]
        .into_iter()
        .flatten()
        .map(|m| i18n.msg(&m).to_string())
        .collect::<Vec<_>>()
        .join(" · ");
        let f = edit::format(format);
        let dialect = f.language().dialect();
        let names: Vec<String> = rs.columns.iter().map(|c| c.meta.name.clone()).collect();
        // Sent and not answered: the statements sent, as they were judged when sent.
        if let Some(a) = sent(t, rs) {
            let list = list_lines(target, batch, &names);
            let entries = entries(&[], &list, |at| or_unknown(row_pointer(Some(target), batch, &names, at)));
            let sql = self.sent_lines(rs, &a.steps, dialect);
            let planned = Planned::Sent(a.steps.clone());
            let problems = Vec::new();
            return ChangesModel {
                title,
                summary,
                problems,
                list,
                entries,
                unchecked: Vec::new(),
                sql,
                dialect,
                planned,
                why_not: None,
            };
        }
        if let Some(a) = applied {
            let list = list_lines(target, batch, &names);
            let entries = entries(&[], &list, |at| or_unknown(row_pointer(Some(target), batch, &names, at)));
            let sql = self.sent_lines(rs, &a.sent, dialect);
            let planned = Planned::Sent(a.sent.clone());
            let why_not = Some(i18n.label(Label::EditWhyApplied).to_string());
            let problems = Vec::new();
            return ChangesModel {
                title,
                summary,
                problems,
                list,
                entries,
                unchecked: Vec::new(),
                sql,
                dialect,
                planned,
                why_not,
            };
        }
        // What was counted for other changes is not theirs.
        let none = Checks::default();
        let checks = if rs.edit.checks.for_revision == batch.revision() { &rs.edit.checks } else { &none };
        // The invalid cells and the revision they were found for, from one snapshot.
        let invalid = self.invalid_cells(t, rs);
        let source = Source {
            format,
            asked: !checks.asked.is_empty(),
            failed: checks.failed.clone(),
            matches: checks.matches.clone(),
            choices: checks.choices.clone(),
            read: AsRead::of(self.tab_dialect(t.id), rs, zone, t.exec.text.as_ref()),
            moved: moved(rs, target, t.exec.values.as_ref()),
            classes: rs.classes.clone(),
            invalid: invalid.clone(),
            text_in: match &rs.read_in {
                ReadIn::Values(v) => Some(edit::WrittenIn::Session(v.clone())),
                _ => rs.text_came_in.clone().map(edit::WrittenIn::Style),
            },
            zone: zone_read(rs).map(str::to_string),
            lang: i18n.lang,
        };
        let WrittenEdits { planned, problems: all, lines } = self.write_changes(t, rs, made_for, source);
        let words = |e: &PlanError| self.plan_error_text(rs, &checks.matches, &invalid, e);
        let text = |e: &PlanError| words(e).0;
        // Every row's problem; rows still to be counted are none.
        let mut problems = Vec::new();
        if let Some(error) = &checks.failed {
            let error = crate::text::escape_controls(error);
            let text = i18n.msg(&Msg::EditPreviewCountFailed { error }).to_string();
            problems.push(Problem { bare: text.clone(), text, at: None, choice: false });
        }
        let refused = match &planned {
            Planned::Refused(e) if !all.contains(e) => Some(e),
            _ => None,
        };
        for e in all.iter().filter(|e| !matches!(e, PlanError::NotCounted { .. })).chain(refused) {
            let choice = matches!(e, PlanError::Choose { .. });
            let (text, bare) = words(e);
            problems.push(Problem { text, bare, at: problem_at(e), choice });
        }
        let list = list_lines(target, batch, &names);
        let mut entries = entries(&problems, &list, |at| or_unknown(row_pointer(Some(target), batch, &names, at)));
        let mut sql = Vec::new();
        let why_not = match &planned {
            Planned::Counting => Some(i18n.label(Label::EditPreviewCounting).to_string()),
            Planned::Preparing => Some(i18n.label(Label::EditPreviewPreparing).to_string()),
            Planned::Failed(error) => Some(i18n.msg(&Msg::EditPreviewCountFailed { error: error.clone() }).to_string()),
            Planned::NoDefault(errors) => Some(text(&errors[0])),
            Planned::Refused(e) => Some(text(e)),
            Planned::Ready(_) | Planned::Sent(_) => None,
        };
        match &planned {
            Planned::Counting => sql.push(PreviewLine::Note(i18n.label(Label::EditPreviewCounting).to_string())),
            Planned::Preparing => sql.push(PreviewLine::Note(i18n.label(Label::EditPreviewPreparing).to_string())),
            Planned::Failed(error) => sql.push(PreviewLine::Problem(
                i18n.msg(&Msg::EditPreviewCountFailed { error: error.clone() }).to_string(),
            )),
            Planned::NoDefault(errors) => {
                for e in errors {
                    sql.push(PreviewLine::Problem(text(e)));
                }
            }
            Planned::Refused(e @ PlanError::Choose { matches, .. }) => {
                let keys = i18n.msg(&Msg::EditPreviewChooseKeys { count: *matches }).to_string();
                sql.push(PreviewLine::Choose { text: text(e), keys });
            }
            Planned::Refused(e) => sql.push(PreviewLine::Problem(text(e))),
            Planned::Ready(plan) => {
                let steps = plan.steps.iter().map(|s| s.sql.clone()).collect();
                *rs.edit.changes.lines.borrow_mut() = Some(Lines { steps, lang: i18n.lang, lines: lines.clone() });
                sql = lines;
            }
            // Made above.
            Planned::Sent(_) => {}
        }
        let unchecked = match &planned {
            Planned::Ready(plan) => self.unchecked_lines(plan, &names),
            _ => Vec::new(),
        };
        // First: what is not said by any line of the changes themselves.
        entries.splice(0..0, (0..unchecked.len()).map(ListEntry::Unchecked));
        sql.splice(0..0, unchecked.iter().cloned().map(PreviewLine::Note));
        ChangesModel { title, summary, problems, list, entries, unchecked, sql, dialect, planned, why_not }
    }

    /// The columns of `plan` (`names`: the result's) that it does not check, a line for each reason.
    fn unchecked_lines(&self, plan: &Plan, names: &[String]) -> Vec<String> {
        let mut by_reason: BTreeMap<edit::Unchecked, Vec<String>> = BTreeMap::new();
        for (c, why) in &plan.unchecked {
            by_reason.entry(*why).or_default().push(column_name(names, *c));
        }
        let line = |(why, columns): (edit::Unchecked, Vec<String>)| {
            let columns = columns.join(", ");
            self.i18n.msg(&match why {
                edit::Unchecked::Anew => Msg::ChangesUncheckedAnew { columns },
                edit::Unchecked::Masked => Msg::ChangesUncheckedMasked { columns },
                edit::Unchecked::NotWhole => Msg::ChangesUncheckedNotWhole { columns },
                edit::Unchecked::Long => Msg::ChangesUncheckedLong { columns },
                edit::Unchecked::Parts => Msg::ChangesUncheckedParts { columns },
                edit::Unchecked::AsShown => Msg::ChangesUncheckedAsShown { columns },
                edit::Unchecked::Rounded => Msg::ChangesUncheckedRounded { columns },
                edit::Unchecked::Kind => Msg::ChangesUncheckedKind { columns },
            })
        };
        by_reason.into_iter().map(|e| line(e).to_string()).collect()
    }

    /// Row `at` of `rs` named as the Changes tab's list names it (`id=5`, `row 31`, `new 1`).
    pub(super) fn row_name(&self, rs: &ResultSet, at: RowAt) -> String {
        self.row_name_in(rs, &rs.edit.batch, at)
    }

    /// Row `at` of `batch`, changes to `rs`, named as the Changes tab's list names it.
    pub(super) fn row_name_in(&self, rs: &ResultSet, batch: &EditBatch, at: RowAt) -> String {
        let target = match &rs.edit.target {
            Target::Ready(t) => Some(&**t),
            _ => None,
        };
        let names: Vec<String> = rs.columns.iter().map(|c| c.meta.name.clone()).collect();
        row_text(&self.i18n, target, batch, &names, at)
    }

    /// Problem `problem` (in words, its control characters spelled out) of row `at` of `rs`,
    /// the row named as the list names it.
    pub(super) fn at_row(&self, rs: &ResultSet, at: RowAt, problem: &str) -> String {
        let row = self.row_name(rs, at);
        self.i18n.msg(&Msg::EditPreviewAtRow { row, problem: problem.to_string() }).to_string()
    }

    /// The name of result column `c` of `rs`, its control characters spelled out.
    pub(super) fn preview_column(&self, rs: &ResultSet, c: usize) -> String {
        rs.columns.get(c).map(|c| crate::text::escape_controls(&c.meta.name)).unwrap_or_default()
    }

    /// Why the plan of `rs`'s changes was refused (`matches`: the rows counted), in words: with
    /// the row named as the list names it, and without it (the same when it is about no row).
    /// Control characters of names are spelled out (an invalid value's reason says its value so).
    fn plan_error_text(
        &self,
        rs: &ResultSet,
        matches: &BTreeMap<usize, u64>,
        invalid: &super::Invalids,
        e: &PlanError,
    ) -> (String, String) {
        let column = |c: usize| self.preview_column(rs, c);
        let msg = match e {
            PlanError::Invalid { origin, column: c } => {
                let at = match *origin {
                    Origin::Row(r) => RowAt::Read(r),
                    Origin::New(id) => RowAt::New(id),
                };
                match invalid.cells.get(&(at, *c)).cloned() {
                    Some(reason) => Msg::EditPreviewInvalidWhy { column: column(*c), reason },
                    None => Msg::EditPreviewInvalid { column: column(*c) },
                }
            }
            PlanError::Column { column: c, why, .. } => column_reason(*why, column(*c)),
            PlanError::NotWhole { column: c, .. } => Msg::EditPreviewNotWhole { column: column(*c) },
            PlanError::NotCounted { .. } => Label::EditPreviewNotCounted.into(),
            PlanError::Gone { .. } => Label::EditPreviewGone.into(),
            PlanError::Doubt { column: c, .. } => Msg::EditPreviewDoubt { column: column(*c) },
            PlanError::Ambiguous { matches, .. } => Msg::EditPreviewAmbiguous { count: *matches },
            PlanError::Unseen { matches, .. } => Msg::EditPreviewUnseen { count: *matches },
            PlanError::Choose { matches, .. } => Msg::EditPreviewChoose { count: *matches },
            PlanError::Withheld { matches, why, .. } => withheld_text(*matches, why),
            PlanError::NoOneOfK { row: r } => {
                let count = matches.get(r).copied().unwrap_or(0);
                Msg::EditPreviewNoOneOfK { count }
            }
            PlanError::NoDefault { column: c, .. } => Msg::EditPreviewNoDefault { column: column(*c) },
            PlanError::NotShown { column, .. } => {
                Msg::EditPreviewNotShown { column: crate::text::escape_controls(column) }
            }
            PlanError::Rule { name, .. } => Msg::EditWhyRule { name: crate::text::escape_controls(name) },
            PlanError::TooLong { bytes, .. } => Msg::EditPreviewTooLong {
                size: crate::text::human_bytes(*bytes as u64),
                max: crate::text::human_bytes(datarig_core::sql::risk::MAX_WRITTEN_BYTES as u64),
            },
            PlanError::Internal(_) => Label::EditPreviewInternal.into(),
        };
        let bare = self.i18n.msg(&msg).to_string();
        match problem_at(e) {
            Some((at, _)) => (self.at_row(rs, at, &bare), bare),
            None => (bare.clone(), bare),
        }
    }
}

/// Statements `steps` (in dialect `dialect`) as the preview shows them: the row checks (and
/// the reads of the table's columns and triggers), then the writes, each with the count (or
/// the columns) it must give and the text values it carries read back.
fn step_lines(i18n: &I18n, steps: &[edit::Step], dialect: Dialect) -> Vec<PreviewLine> {
    let mut sql = Vec::new();
    let checks: Vec<&edit::Step> =
        steps.iter().filter(|s| matches!(s.expect, Expect::Rows(_) | Expect::Same(_))).collect();
    if !checks.is_empty() {
        let nowait = checks.iter().all(|s| s.sql.ends_with(" NOWAIT"));
        let head = if nowait { Label::EditPreviewChecks } else { Label::EditPreviewChecksWait };
        sql.push(PreviewLine::Head(i18n.label(head).to_string()));
    }
    let mut writes = false;
    for s in steps {
        let n = match &s.expect {
            Expect::Rows(n) => *n,
            Expect::Same(same) => same.rows,
            // How many columns it must list, the names under it (they may be long).
            Expect::Columns(names) => {
                sql.push(PreviewLine::Head(i18n.label(Label::EditPreviewColumns).to_string()));
                let count = names.len() as u64;
                let expect = i18n.msg(&Msg::EditPreviewExpectColumns { count }).to_string();
                sql.push(PreviewLine::Step { sql: s.sql.clone(), expect, risky: false });
                let names: Vec<String> = names.iter().map(|n| crate::text::sanitize_cell(n)).collect();
                let label = i18n.label(Label::EditPreviewPartColumns);
                sql.push(PreviewLine::Values(format!("{label} {}", names.join(", "))));
                continue;
            }
            Expect::Zone(zone) => {
                sql.push(PreviewLine::Head(i18n.label(Label::EditPreviewZone).to_string()));
                let zone = crate::text::sanitize_cell(zone).to_string();
                let expect = i18n.msg(&Msg::EditPreviewExpectZone { zone }).to_string();
                sql.push(PreviewLine::Step { sql: s.sql.clone(), expect, risky: false });
                continue;
            }
            // None may be found; it may come after the writes (new rows only).
            Expect::Triggers => {
                sql.push(PreviewLine::Head(i18n.label(Label::EditPreviewTriggers).to_string()));
                0
            }
            Expect::Affected(n) => {
                if !writes {
                    writes = true;
                    sql.push(PreviewLine::Head(i18n.label(Label::EditPreviewWrites).to_string()));
                }
                *n
            }
        };
        let delete = matches!(s.expect, Expect::Affected(_)) && s.sql.starts_with("DELETE ");
        sql.push(PreviewLine::Step {
            sql: s.sql.clone(),
            expect: i18n.msg(&Msg::EditPreviewExpect { count: n }).to_string(),
            risky: delete || n > 1,
        });
        // What the values it reads again are compared with.
        if let Expect::Same(same) = &s.expect {
            let value = |(c, v): (&String, &Option<String>)| {
                let v = v.clone().map_or(Value::Null, Value::Text);
                format!("{} = {}", crate::text::sanitize_cell(c), literal(&v))
            };
            let values: Vec<String> = same.columns.iter().zip(&same.cells).map(value).collect();
            let label = i18n.label(Label::EditPreviewPartRead);
            sql.push(PreviewLine::Values(format!("{label} {}", values.join(", "))));
        }
        if let Some(text) = read_back(i18n, &s.sql, dialect) {
            sql.push(PreviewLine::Values(text));
        }
    }
    sql
}

/// Read-back values as the preview says them, by where they are in their statement (`set
/// note = 'text', … · where name = 'text'`): `column = 'text'` (a line break as one
/// character, a long text cut), or how many bytes a value that is not text has.
fn values_text(i18n: &I18n, values: &[(literals::Part, String, literals::Decoded)]) -> String {
    let one = |column: &str, v: &literals::Decoded| match v {
        literals::Decoded::Text(t) => literals::text_pair(column, t, VALUE_W),
        literals::Decoded::Bytes(n) => {
            let not_text = i18n.msg(&Msg::EditPreviewNotText { count: *n as u64 });
            format!("{} = {not_text}", crate::text::sanitize_cell(column))
        }
    };
    let mut groups: Vec<(literals::Part, Vec<String>)> = Vec::new();
    for (part, column, v) in values {
        match groups.last_mut() {
            Some((p, pairs)) if p == part => pairs.push(one(column, v)),
            _ => groups.push((*part, vec![one(column, v)])),
        }
    }
    let label = |p: literals::Part| {
        i18n.label(match p {
            literals::Part::Set => Label::EditPreviewPartSet,
            literals::Part::Where => Label::EditPreviewPartWhere,
            literals::Part::Values => Label::EditPreviewPartValues,
        })
    };
    groups.iter().map(|(p, pairs)| format!("{} {}", label(*p), pairs.join(", "))).collect::<Vec<_>>().join(" \u{B7} ")
}

/// The text values statement `sql` carries as bytes, read back as the preview says them
/// (`None`: it carries none).
fn read_back(i18n: &I18n, sql: &str, d: Dialect) -> Option<String> {
    let values = literals::text_literals(sql, d);
    (!values.is_empty()).then(|| values_text(i18n, &values))
}

/// The Apply of `rs`'s changes (shown in tab `t`) as they are that was sent and not answered: yet, or ever, as its
/// session is gone. What it sent is shown, not made again: without a session its choices cannot be judged.
fn sent<'a>(t: &Tab, rs: &'a ResultSet) -> Option<&'a Applying> {
    let lost = || rs.edit.unanswered.as_deref().filter(|_| t.exec.session.is_none());
    rs.edit.applying.as_deref().or_else(lost).filter(|a| {
        // The same revision is the same changes: compared only when it moved, as by an undo and a redo.
        a.batch.revision() == rs.edit.batch.revision() || a.batch == rs.edit.batch
    })
}

/// Why a row that matches `count` identical rows is not offered one or all of them, in words
/// for `why`. `EditRules::duplicates_choice` gives only the first five reasons, and an engine
/// that takes no edits its own; any other is said as the nearest of them.
pub(super) fn withheld_text(count: u64, why: &datarig_core::engine::Why) -> Msg {
    use datarig_core::engine::Why as W;
    match why {
        W::SessionsDiffer | W::VersionsDisagree | W::EnginesDisagree => {
            Msg::EditPreviewWithheldSessionsDiffer { count }
        }
        W::EditFormatDiffers => Msg::EditPreviewWithheldEditFormatDiffers { count },
        W::VersionTooOld { needed } => Msg::EditPreviewWithheldVersionTooOld {
            count,
            needed: format!("{}.{}.{}", needed.major, needed.minor, needed.patch),
        },
        W::NotBuilt | W::NotOnEngine => Msg::EditPreviewWithheldNotBuilt { count },
        W::NotChecked | W::VersionUnknown | W::FeatureOff(_) | W::MarkerUnconfirmed => {
            Msg::EditPreviewWithheldNotChecked { count }
        }
    }
}

/// `p`, or `?` for a row not found.
fn or_unknown(p: Option<Pointer>) -> Pointer {
    p.unwrap_or_else(|| Pointer::Key("?".into()))
}

/// The row and the column problem `e` is about.
fn problem_at(e: &PlanError) -> Option<(RowAt, Option<usize>)> {
    let at = |o: &Origin| match *o {
        Origin::Row(r) => RowAt::Read(r),
        Origin::New(id) => RowAt::New(id),
    };
    match e {
        PlanError::Column { origin, column, .. }
        | PlanError::NoDefault { origin, column }
        | PlanError::Invalid { origin, column } => Some((at(origin), Some(*column))),
        PlanError::NotShown { origin, .. } | PlanError::Rule { origin, .. } | PlanError::TooLong { origin, .. } => {
            Some((at(origin), None))
        }
        PlanError::NotWhole { row, column } => Some((RowAt::Read(*row), Some(*column))),
        PlanError::NotCounted { row }
        | PlanError::Gone { row }
        | PlanError::Doubt { row, .. }
        | PlanError::Ambiguous { row, .. }
        | PlanError::Unseen { row, .. }
        | PlanError::Choose { row, .. }
        | PlanError::Withheld { row, .. }
        | PlanError::NoOneOfK { row } => Some((RowAt::Read(*row), None)),
        PlanError::Internal(_) => None,
    }
}

#[cfg(test)]
mod tests;
