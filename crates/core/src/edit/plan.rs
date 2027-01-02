//! A result's pending changes as the statements that apply them, each with the count it must
//! give, fixed before anything runs: what the preview shows is what is sent.
//!
//! In order, where a value that the changes compare or set is shown in the session's time zone: a
//! read of that zone ([`Expect::Zone`]), as the same text is another moment in another one; a check of every existing row the changes touch (it locks the row and counts the
//! rows its condition matches, before anything is written), then, when a change is for one or
//! all of several rows the same in every column, a read of the table's columns as the session
//! that applies it has them ([`Expect::Columns`]), then the deletes, the updates and the inserts.
//! Deleting first frees unique values the new rows may take. For a format that refuses a table
//! with a trigger, a read of the table's triggers too ([`Expect::Triggers`]), once a lock of the
//! Apply's holds the table: after the checks, or (new rows only) after the inserts.
//!
//! This is the only code that asks a format for an `UPDATE` or a `DELETE`, and the condition it
//! gives is never empty: every statement is read back as a statement of the format's language
//! and kept only when it is one statement of the kind asked for, and a write is limited by the
//! condition as it was given and nothing else ([`shaped`]). Anything else is an internal error,
//! and nothing runs.

use super::batch::{Counts, Draft, EditBatch, RowEdit};
use super::sql::{EditSql, Exactness, Inexact, Scope, Value};
use super::target::{ColumnReason, Duplicates, EditTarget, Identity, TableColumn, TableRef, Write};
use crate::driver::structure::TriggerEvent;
use crate::driver::{Cell, SessionValues, StorageClass, TextStyle};
use crate::engine::Why;
use crate::sql::dialect::Language;
use crate::sql::lexer::{Tok, Token, lex_in};
use crate::sql::risk::{Class, Classifier, MAX_WRITTEN_BYTES};
use crate::sql::split::split_in;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The condition that finds a row: never empty, and made only here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Where(String);

impl Where {
    /// Every one of `parts`; `None` for none. Many are joined in groups: each `AND` in a row is one level
    /// deeper to the server, and SQLite reads no more than 1,000 levels.
    fn all(parts: Vec<String>) -> Option<Self> {
        const GROUP: usize = 50;
        if parts.len() > 2 * GROUP {
            let groups = parts.chunks(GROUP).map(|g| format!("({})", g.join(" AND ")));
            return Some(Self(groups.collect::<Vec<_>>().join(" AND ")));
        }
        (!parts.is_empty()).then(|| Self(parts.join(" AND ")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a statement must give for the changes to stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expect {
    /// A check: this many rows returned.
    Rows(u64),
    /// A check that reads values again: this many rows returned, each with these values.
    Same(Box<Same>),
    /// A write: this many rows changed (matched).
    Affected(u64),
    /// A read of the table that returns no row ([`EditSql::columns`]): it lists exactly these
    /// columns, the ones `SELECT *` gives of the table the rows were found the same in
    /// ([`Expect::columns_are`]). Rows the same in every column the structure lists may differ
    /// in a column the table has only on the session that applies the change (a temporary table
    /// of the same name, another server behind a proxy): one or all of them stands only when
    /// that session's table has these columns and no other.
    Columns(Vec<String>),
    /// A read of the session's time zone ([`EditSql::zone`]): it must be this one, which the rows were read in. In
    /// another one the text of a value stands for another moment, and a condition finds another row.
    Zone(String),
    /// A read of the table's triggers ([`EditSql::triggers`]): it must return no row. One it
    /// returns is a trigger made after the table's structure was read: the Apply is undone.
    Triggers,
}

impl Expect {
    /// The rows the statement must return or change: none for a read of the columns.
    pub fn count(&self) -> u64 {
        match self {
            Expect::Rows(n) | Expect::Affected(n) => *n,
            Expect::Same(s) => s.rows,
            Expect::Columns(_) | Expect::Zone(_) | Expect::Triggers => 0,
        }
    }

    /// For [`Expect::Columns`], whether `got` (the columns a read listed, as the server names
    /// them) are exactly these: each name byte for byte, as many times, in any order. Both name
    /// the columns as the server stores them, so a name that differs at all (in case too) is
    /// another column. Never for another expectation.
    pub fn columns_are(&self, got: &[String]) -> bool {
        fn sorted(names: &[String]) -> Vec<&str> {
            let mut v: Vec<&str> = names.iter().map(String::as_str).collect();
            v.sort_unstable();
            v
        }
        let Expect::Columns(want) = self else { return false };
        sorted(want) == sorted(got)
    }
}

/// What a check that reads values again must return ([`Expect::Same`]). The driver makes the cells of its answer
/// as it makes those of a result, so a value that nobody changed is the same, whatever its type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Same {
    pub rows: u64,
    /// The columns read, as the table names them.
    pub columns: Vec<String>,
    /// The value of each as the result read it.
    pub cells: Vec<Cell>,
    /// Which of `cells` were not read whole ([`Unchecked::AsShown`]).
    pub as_shown: BTreeSet<usize>,
    /// The settings that the values were written in ([`Facts::text_in`]).
    pub text_in: Option<WrittenIn>,
}

/// The settings of a session that decide how it writes a value, as they were when a result was read. A value that
/// is read again under others may look different though nobody changed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WrittenIn {
    /// How a PostgreSQL server writes dates and intervals.
    Style(TextStyle),
    /// The time zone and the character set of a MySQL session's results.
    Session(SessionValues),
}

/// What a statement is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// A row of the result (its index in the row store).
    Row(usize),
    /// A new row (its id in the batch).
    New(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Shared: the preview, the question and the Apply hold the same statements, which may be hundreds of
    /// megabytes together.
    pub sql: Arc<str>,
    pub expect: Expect,
    pub origin: Origin,
    /// A write of one of several rows the same in every column ("just one"): which of them it
    /// changes is the server's pick. A replica that replays the statement picks again, so a
    /// driver whose server may log the statement as it is (MySQL `binlog_format = STATEMENT`)
    /// refuses the Apply before sending anything.
    pub one: bool,
    /// A write that is sent only once the one before was answered ([`EditTarget::alone`]).
    pub alone: bool,
    /// How a delete goes with others of its table in one statement, where the format has one ([`super::as_one`]).
    pub joins: Option<Joins>,
}

/// The one statement that several deletes of a table make ([`EditSql::deletes`]): `before`, then for each of them
/// `each` and its condition, with `UNION ALL` between them, then `after`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deletes {
    pub before: String,
    pub each: String,
    pub after: String,
}

/// How a delete takes part in one statement with others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joins {
    pub form: Arc<Deletes>,
    /// Where the condition of this delete begins in [`Step::sql`], which it ends.
    pub at: usize,
}

/// The statements of one Apply, in the order they run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub counts: Counts,
    /// The columns (of the result) with a value that is overwritten or deleted without a look whether it was
    /// changed since it was read, and why: said before anything is applied.
    pub unchecked: BTreeSet<(usize, Unchecked)>,
}

/// Why a value is not compared with the one that was read. Whatever is not compared has one of these: a column
/// is never left out without a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unchecked {
    /// Its column gives another value at each read ([`Inexact::Anew`]).
    Anew,
    /// The server shows a mask in its place ([`Inexact::Masked`]).
    Masked,
    /// It was not read whole ([`Facts::whole`]).
    NotWhole,
    /// It was not read whole; what is shown of it is compared.
    AsShown,
    /// A floating-point number that the server rounds: what is shown is compared.
    Rounded,
    /// It is too long for a statement.
    Long,
    /// It is that long that only parts of it are compared ([`EditSql::in_part`]).
    Parts,
    /// The format does not compare values of its type.
    Kind,
}

impl Unchecked {
    /// Something of the value is compared, though not all of it.
    pub fn in_part(self) -> bool {
        matches!(self, Self::Parts | Self::AsShown | Self::Rounded)
    }

    /// Whether it leaves a doubt which row it is that was found by its values. Not a value computed anew at each
    /// read, which follows from the row's others, nor a rounded one: a row that differs in nothing but the digits
    /// left out is shown the same.
    fn doubt(self) -> bool {
        !matches!(self, Self::Anew | Self::Rounded)
    }
}

/// How a value of a row is compared with the one that was read.
enum Compared {
    /// By a condition of the write itself.
    Exactly,
    /// By these conditions, in the check alone.
    By(Vec<String>),
    /// The check reads it again; that says less than all of it, for this reason.
    Again(Option<Unchecked>),
    /// Not at all.
    Not(Unchecked),
}

/// How value `v` of column `c` is compared: the one place that decides it.
fn compared(
    f: &dyn EditSql,
    c: &TableColumn,
    v: Option<&str>,
    whole: bool,
    by_class: impl FnOnce() -> Vec<String>,
) -> Compared {
    match c.exact {
        Exactness::Inexact(Inexact::Anew) => return Compared::Not(Unchecked::Anew),
        Exactness::Inexact(Inexact::Masked) => return Compared::Not(Unchecked::Masked),
        Exactness::Exact if whole => return Compared::Exactly,
        _ => {}
    }
    if v.is_none() && !f.reads_again() {
        return Compared::By(vec![f.is_null(c)]);
    }
    let by_class = by_class();
    match by_class.is_empty() {
        false => Compared::By(by_class),
        true if f.reads_again() => Compared::Again(match c.exact {
            Exactness::Inexact(Inexact::InPart) if v.is_some() => Some(Unchecked::AsShown),
            _ if whole => None,
            Exactness::Inexact(Inexact::Approximate) => Some(Unchecked::Rounded),
            _ => Some(Unchecked::AsShown),
        }),
        true => Compared::Not(if whole { Unchecked::Kind } else { Unchecked::NotWhole }),
    }
}

/// Which of several rows the same in every column a change is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    One,
    All,
}

/// What the planner needs beyond the batch.
pub struct Facts<'a> {
    /// Whether the value of cell (row, column) was read whole, so it may go in a condition: not a
    /// value cut short, nor one read in a character set or a time zone that changes it (a MySQL
    /// `TIMESTAMP` shown in a zone with daylight saving is two instants in the hour the clock goes
    /// back), as the copy as SQL refuses them (`export::NotWhole`), nor one written by settings that are not known
    /// (a PostgreSQL range of dates), whose text may stand for another value now.
    pub whole: &'a dyn Fn(usize, usize) -> bool,
    /// The storage class of the value as read of cell (row, column), shown as given, where the driver says it
    /// (SQLite): with it a value is compared that its text alone does not tell.
    pub class: &'a dyn Fn(usize, usize, &str) -> Option<StorageClass>,
    /// The settings the server wrote the result's values in, where it is known.
    pub text_in: Option<WrittenIn>,
    /// For rows found by their values: how many rows of the table matched, as counted
    /// ([`count_statements`]).
    pub matches: &'a BTreeMap<usize, u64>,
    /// For rows that matched several rows the same in every column: the user's choice.
    pub choices: &'a BTreeMap<usize, Choice>,
    /// Cells (row or new row, result column) known to hold a value that is not one of their
    /// column's type, as checked where they were set: none of them is ever sent.
    pub invalid: &'a BTreeSet<(Origin, usize)>,
    /// The batch revision ([`EditBatch::revision`]) `invalid` was found for: for any other, it is
    /// not known which cells are invalid, and nothing is planned.
    pub invalid_for: u64,
    /// The time zone of the session that the rows were read in, where the server shows values in it.
    pub zone: Option<&'a str>,
}

/// Why the changes cannot be applied as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// A cell set holds a value its column does not take ([`Facts::invalid`]).
    Invalid { origin: Origin, column: usize },
    /// A cell is set that may not be.
    Column { origin: Origin, column: usize, why: ColumnReason },
    /// A value that finds the row was not read whole.
    NotWhole { row: usize, column: usize },
    /// The row was not counted (rows found by their values are, before a plan).
    NotCounted { row: usize },
    /// No row of the table matches the row any more: it changed or was deleted.
    Gone { row: usize },
    /// The row is found by its values, and that of `column` is not compared, for `why`: another row may have
    /// taken its place that differs in it alone.
    Doubt { row: usize, column: usize, why: Unchecked },
    /// The row matches several rows that may differ in what the result does not show.
    Ambiguous { row: usize, matches: u64 },
    /// The row matches several rows the same in every column the user may see; the table may
    /// have others ([`super::Duplicates::Unseen`]).
    Unseen { row: usize, matches: u64 },
    /// The row matches several rows the same in every column: one, or all?
    Choose { row: usize, matches: u64 },
    /// The row matches several rows the same in every column, but one or all is not offered
    /// ([`super::Duplicates::Withheld`]), for `why`.
    Withheld { row: usize, matches: u64, why: Why },
    /// The format cannot change just one of several rows.
    NoOneOfK { row: usize },
    /// A new row leaves a column to its default that has none and takes no NULL: the server
    /// would refuse the row, or (MySQL, not strict) store an empty value of its own.
    NoDefault { origin: Origin, column: usize },
    /// A new row leaves `column` of the table, which the result does not show, to its default,
    /// which it lacks (as [`PlanError::NoDefault`]).
    NotShown { origin: Origin, column: String },
    /// The table's rule `name` may make the change elsewhere ([`EditTarget::ruled`]).
    Rule { origin: Origin, name: String },
    /// The statement of the row would have `bytes`, more than are written ([`MAX_WRITTEN_BYTES`]).
    TooLong { origin: Origin, bytes: usize },
    /// A statement the format wrote is not what it must be. A bug: nothing runs.
    Internal(String),
}

/// The storage class of a value as read, as [`Facts::class`] says it.
pub type ClassOf<'a> = &'a dyn Fn(usize, usize, &str) -> Option<StorageClass>;

/// A row as the statements find it.
struct Located {
    /// The condition of its write: the row's identity, and the values compared exactly.
    find: Where,
    /// `find` has every value that compares exactly. Where all do (as for a choice, [`super::Duplicates::Choose`]),
    /// the rows it finds are the same in all of them, and one that a write of the Apply changed is no longer found.
    exact: bool,
    /// The conditions of its checks, all of which have to hold: the write's with what is compared by its class
    /// ([`EditSql::eq_class`]), and further ones for what does not fit into one statement. The write goes
    /// without these: the Apply holds what it checked, and a change that a trigger of its own made to the row
    /// meanwhile is none of others.
    checks: Vec<Where>,
    /// The columns whose values the first check reads again.
    again: Vec<usize>,
    /// What none of them compares.
    unchecked: BTreeSet<(usize, Unchecked)>,
}

/// The most bytes of conditions that a check takes more of.
const CHECK: usize = 64 * 1024;

/// The most bytes of a check's condition: the classifier reads no longer statement, and the names of the table
/// go with it.
const MOST: usize = crate::sql::risk::MAX_BYTES - 4 * 1024;

/// Whether a key finds the row read as `orig`. Not one that is NULL in a column: a primary key may be (SQLite's),
/// in any number of rows. Without a key a row is only what its values say.
fn by_key(t: &EditTarget, orig: &[Cell]) -> bool {
    match &t.identity {
        Identity::Key { columns, .. } => columns.iter().all(|&c| orig.get(c).is_some_and(Option::is_some)),
        Identity::Values { .. } => false,
    }
}

/// The condition that finds row `row` (`e` its changes): the values of its identity as read,
/// and, so that a change made elsewhere since is not overwritten, each changed column's (an
/// update's) or every column's (a delete's, and any change of a row that no key finds: it may be
/// another row) that compares exactly and was read whole, or that the format compares by its
/// storage class ([`EditSql::eq_class`]). What is not compared is named ([`compared`]).
fn locate(
    t: &EditTarget,
    row: usize,
    e: &RowEdit,
    f: &dyn EditSql,
    whole: &dyn Fn(usize, usize) -> bool,
    class: ClassOf,
) -> Result<Located, PlanError> {
    let identity: &[usize] = match &t.identity {
        Identity::Key { columns, .. } | Identity::Values { columns, .. } => columns,
    };
    // Every value as read is known: a missing one is not NULL.
    if e.orig.len() != t.columns.len() {
        return Err(internal("a row without its values as read"));
    }
    let keyed = by_key(t, &e.orig);
    let every = e.delete || !keyed;
    let checked: Vec<usize> = if every { t.table_columns() } else { e.set.keys().copied().collect() };
    let mut key = Vec::new();
    for &c in identity {
        if !whole(row, c) {
            return Err(PlanError::NotWhole { row, column: c });
        }
        let column = t.columns.get(c).and_then(Option::as_ref);
        let column = column.ok_or_else(|| internal("a condition on a computed column"))?;
        if matches!(t.identity, Identity::Key { .. }) {
            key.push(f.eq_exact(column, e.orig[c].as_deref()));
        }
    }
    // What does not fit is not written out: a long value would be, for nothing.
    let too_long = |v: Option<&str>| v.is_some_and(|v| v.len() > MOST);
    let mut long = false;
    let (mut exact, mut same) = (Vec::new(), Vec::new());
    let (mut again, mut unchecked) = (Vec::new(), BTreeSet::new());
    let of_key = |c: &usize| matches!(&t.identity, Identity::Key { columns, .. } if columns.contains(c));
    for c in checked.into_iter().filter(|c| !of_key(c)) {
        let Some(col) = t.columns.get(c).and_then(Option::as_ref) else { continue };
        let v = e.orig[c].as_deref();
        let of = v.and_then(|v| class(row, c, v));
        let by_class = || f.eq_class(col, v, of);
        let in_part = || v.zip(of).is_some_and(|(v, of)| f.in_part(v, of));
        match compared(f, col, v, whole(row, c), by_class) {
            Compared::Exactly => {
                let by_class = by_class();
                let left = too_long(v) && (!by_class.is_empty() || f.reads_again());
                long |= left;
                let in_part = !by_class.is_empty() && in_part();
                exact.push((c, if left { String::new() } else { f.eq_exact(col, v) }, by_class, in_part));
            }
            Compared::Again(part) => {
                again.push(c);
                unchecked.extend(part.map(|why| (c, why)));
            }
            Compared::By(conditions) => {
                same.extend(conditions.into_iter().map(|one| (c, one)));
                unchecked.extend(in_part().then_some((c, Unchecked::Parts)));
            }
            Compared::Not(why) => {
                unchecked.insert((c, why));
            }
        }
    }
    let size = |of: &[String]| of.iter().map(|c| c.len() + " AND ".len()).sum::<usize>();
    let mut find = key.clone();
    let set = |(c, v): (&usize, &Value)| t.columns.get(*c).and_then(Option::as_ref).map_or(0, |c| f.value(c, v).len());
    let set = e.set.iter().map(set).sum::<usize>();
    // They stay in the write as long as that is no longer than what can be sent: whole, whatever is in them.
    let fits = !long && exact.iter().map(|(_, one, ..)| one.len()).sum::<usize>() + size(&key) + set <= MOST;
    let first = exact.first().map(|(c, ..)| *c);
    let mut room = CHECK;
    let values = exact.len();
    for (c, one, by_class, in_part) in exact {
        // Too long for one statement: each in pieces, where the format has them. What finds a row without a key
        // stays as far as there is room.
        match () {
            _ if fits => find.push(one),
            _ if !keyed && !one.is_empty() && one.len() <= room => {
                room -= one.len();
                find.push(one);
            }
            _ if !by_class.is_empty() => {
                same.extend(by_class.into_iter().map(|one| (c, one)));
                unchecked.extend(in_part.then_some((c, Unchecked::Parts)));
            }
            _ if f.reads_again() => again.push(c),
            _ => find.push(one),
        }
    }
    let exact = find.len() == key.len() + values;
    if let Some(column) = first.filter(|_| find.is_empty()) {
        return Err(PlanError::Doubt { row, column, why: Unchecked::Long });
    }
    // What each check has: the key, or without one all that finds the row.
    let base = if keyed { key } else { find.clone() };
    let (mut checks, mut now) = (Vec::new(), find.clone());
    for (c, one) in same {
        // It does not even fit beside the key: the key is that long.
        if size(&base) + one.len() > MOST {
            unchecked.insert((c, Unchecked::Long));
            continue;
        }
        if size(&now) + one.len() > CHECK {
            checks.push(std::mem::replace(&mut now, base.clone()));
        }
        now.push(one);
    }
    checks.push(now);
    let all = |parts| Where::all(parts).ok_or_else(|| internal("an empty condition"));
    let checks = checks.into_iter().map(all).collect::<Result<_, _>>()?;
    Ok(Located { find: all(find)?, exact, checks, again, unchecked })
}

fn internal(what: &str) -> PlanError {
    PlanError::Internal(what.to_string())
}

/// The statements that count the rows each changed row matches, for the rows found by their
/// values (none for rows found by a key): plain reads, run before the plan is made. `class` as
/// [`Facts::class`]: what the plan compares in pieces is not in the count either.
pub fn count_statements(
    t: &EditTarget,
    b: &EditBatch,
    f: &dyn EditSql,
    whole: &dyn Fn(usize, usize) -> bool,
    class: ClassOf,
) -> Result<Vec<(usize, String)>, PlanError> {
    if matches!(t.identity, Identity::Key { .. }) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (row, e) in b.rows() {
        let w = locate(t, row, e, f, whole, class)?.find;
        let sql = f.count(&t.table, &w);
        verify(f, &t.table, &sql, Kind::Count(&w))?;
        out.push((row, sql));
    }
    Ok(out)
}

/// The cells of new rows left to their column's default (new row, result column) where the
/// column has none: `NOT NULL`, no default expression, not numbered nor computed by the table.
pub fn no_default(t: &EditTarget, b: &EditBatch) -> Vec<(u64, usize)> {
    let none = |c: usize| t.columns.get(c).and_then(Option::as_ref).is_some_and(|c| super::needs_value(&c.column));
    b.drafts()
        .iter()
        .flat_map(|d| d.cells.iter().enumerate().map(move |(c, v)| (d.id, c, v)))
        .filter(|&(_, c, v)| *v == Value::Default && none(c))
        .map(|(id, c, _)| (id, c))
        .collect()
}

/// The new rows of batch `b` and the columns of the table they leave to a default it lacks
/// because the result does not show them ([`EditTarget::unshown_required`]), each new row with
/// each column.
pub fn not_shown(t: &EditTarget, b: &EditBatch) -> Vec<(u64, String)> {
    b.drafts().iter().flat_map(|d| t.unshown_required.iter().map(move |c| (d.id, c.clone()))).collect()
}

/// The cells of batch `b` that [`Facts::invalid`] has, each as its problem, in order: cells set
/// in rows of the result (not ones a row to be deleted had), then cells of new rows that are not
/// left to their default. When the set was found for another revision of `b`, that alone.
fn invalid(b: &EditBatch, facts: &Facts) -> Vec<PlanError> {
    if facts.invalid_for != b.revision() {
        return vec![PlanError::Internal(format!(
            "invalid cells found for revision {}, the changes are at {}",
            facts.invalid_for,
            b.revision()
        ))];
    }
    let touched = |o: Origin, c: usize| match o {
        Origin::Row(r) => b.value(r, c).is_some(),
        Origin::New(id) => {
            b.drafts().iter().any(|d| d.id == id && d.cells.get(c).is_some_and(|v| *v != Value::Default))
        }
    };
    facts
        .invalid
        .iter()
        .filter(|&&(o, c)| touched(o, c))
        .map(|&(origin, column)| PlanError::Invalid { origin, column })
        .collect()
}

/// Each change of `b` a rule of the table may make elsewhere.
fn ruled<'a>(t: &'a EditTarget, b: &'a EditBatch) -> impl Iterator<Item = PlanError> + 'a {
    let of = |origin, event| t.ruled(event).map(|r| PlanError::Rule { origin, name: r.name.clone() });
    let event = |e: &RowEdit| if e.delete { TriggerEvent::Delete } else { TriggerEvent::Update };
    let rows = b.rows().filter_map(move |(row, e)| of(Origin::Row(row), event(e)));
    rows.chain(b.drafts().iter().filter_map(move |d| of(Origin::New(d.id), TriggerEvent::Insert)))
}

/// The changed rows of `b` that no key finds and that look the same as others changed before them, each with how many
/// those are: rows found by the same values, of which there must be one for each.
fn twins(t: &EditTarget, b: &EditBatch) -> BTreeMap<usize, u64> {
    let columns = t.table_columns();
    let mut seen: BTreeMap<Vec<&Cell>, u64> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for (row, e) in b.rows().filter(|(_, e)| !by_key(t, &e.orig)) {
        let before = seen.entry(columns.iter().filter_map(|&c| e.orig.get(c)).collect()).or_default();
        if *before > 0 {
            out.insert(row, *before);
        }
        *before += 1;
    }
    out
}

/// The statements that apply batch `b` to target `t` in format `f`. Nothing is made while a cell
/// it sets is invalid, nor while the invalid cells are not known for this revision of `b`.
pub fn plan(t: &EditTarget, b: &EditBatch, f: &dyn EditSql, facts: &Facts) -> Result<Plan, PlanError> {
    plan_within(t, b, f, facts, MAX_WRITTEN_BYTES)
}

/// A statement has `most` bytes at most.
fn not_too_long(sql: &str, origin: Origin, most: usize) -> Result<(), PlanError> {
    if sql.len() > most { Err(PlanError::TooLong { origin, bytes: sql.len() }) } else { Ok(()) }
}

/// [`plan`], with no write longer than `most` bytes.
fn plan_within(t: &EditTarget, b: &EditBatch, f: &dyn EditSql, facts: &Facts, most: usize) -> Result<Plan, PlanError> {
    if let Some(e) = invalid(b, facts).into_iter().next() {
        return Err(e);
    }
    if let Some(e) = ruled(t, b).next() {
        return Err(e);
    }
    if let Some(&(id, column)) = no_default(t, b).first() {
        return Err(PlanError::NoDefault { origin: Origin::New(id), column });
    }
    if let Some((id, column)) = not_shown(t, b).into_iter().next() {
        return Err(PlanError::NotShown { origin: Origin::New(id), column });
    }
    let (mut checks, mut deletes, mut updates, mut inserts) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut columns, mut unchecked) = (None, BTreeSet::new());
    let twins = twins(t, b);
    let joined = match &t.identity {
        Identity::Key { primary: true, columns } if !t.alone => {
            let key: Option<Vec<&TableColumn>> = columns.iter().map(|&c| t.columns.get(c)?.as_ref()).collect();
            key.and_then(|key| f.deletes(&t.table, &key)).map(Arc::new)
        }
        _ => None,
    };
    for (row, e) in b.rows() {
        let origin = Origin::Row(row);
        let (Located { find: w, checks: all, again, unchecked: not, .. }, n, scope) =
            row_checks(t, row, e, f, facts, &twins)?;
        let as_shown = |c: usize| not.contains(&(c, Unchecked::AsShown));
        let as_shown: BTreeSet<usize> = (0..again.len()).filter(|&i| as_shown(again[i])).collect();
        unchecked.extend(not);
        for (i, w) in all.iter().enumerate() {
            let read: Vec<(usize, &TableColumn)> =
                again.iter().filter(|_| i == 0).filter_map(|&c| Some((c, t.columns.get(c)?.as_ref()?))).collect();
            let (check, expect) = if read.is_empty() {
                (f.check(&t.table, w), Expect::Rows(n))
            } else {
                let columns: Vec<&TableColumn> = read.iter().map(|(_, c)| *c).collect();
                let same = Same {
                    rows: n,
                    columns: columns.iter().map(|c| c.column.name.clone()).collect(),
                    cells: read.iter().map(|(c, _)| e.orig[*c].clone()).collect(),
                    as_shown: as_shown.clone(),
                    text_in: facts.text_in.clone(),
                };
                (f.check_reading(&t.table, w, &columns), Expect::Same(Box::new(same)))
            };
            verify(f, &t.table, &check, Kind::Check(w))?;
            checks.push(Step { sql: check.into(), expect, origin, one: false, alone: false, joins: None });
        }
        // Several rows matched: the user chose one or all of rows the same in every column
        // ([`row_checks`]). Once for the Apply, after the checks (whose locks keep the table as
        // it is until the end) and before any write.
        if n > 1 && columns.is_none() {
            let sql = f.columns(&t.table);
            verify(f, &t.table, &sql, Kind::Columns)?;
            columns = Some(Step {
                sql: sql.into(),
                expect: Expect::Columns(listed(t)),
                origin,
                one: false,
                alone: false,
                joins: None,
            });
        }
        let affected = Expect::Affected(if scope == Scope::One { 1 } else { n });
        let sql = write_sql(t, row, e, f, &w, scope)?;
        not_too_long(&sql, origin, most)?;
        // Each finds one row, by the primary key.
        let joins = match &joined {
            Some(form) if e.delete && scope == Scope::All && by_key(t, &e.orig) => {
                Some(Joins { form: form.clone(), at: sql.len() - w.as_str().len() })
            }
            _ => None,
        };
        let kind = if e.delete { Kind::Delete(&w, scope) } else { Kind::Update(&w, scope) };
        verify(f, &t.table, &sql, kind)?;
        let step = Step { sql: sql.into(), expect: affected, origin, one: scope == Scope::One, alone: t.alone, joins };
        if e.delete { deletes.push(step) } else { updates.push(step) }
    }
    for d in b.drafts() {
        let cells = insert_cells(t, d)?.into_iter().map(|(col, v)| (col, f.value(col, v))).collect::<Vec<_>>();
        let sql = f.insert(&t.table, &cells);
        not_too_long(&sql, Origin::New(d.id), most)?;
        verify(f, &t.table, &sql, Kind::Insert)?;
        inserts.push(Step {
            sql: sql.into(),
            expect: Expect::Affected(1),
            origin: Origin::New(d.id),
            one: false,
            alone: t.alone,
            joins: None,
        });
    }
    let triggers = match f.triggers(&t.table) {
        Some(sql) => {
            verify(f, &t.table, &sql, Kind::Triggers)?;
            Some(Arc::<str>::from(sql))
        }
        None => None,
    };
    let triggers = |origin| {
        triggers.clone().map(|sql| Step {
            sql,
            expect: Expect::Triggers,
            origin,
            one: false,
            alone: false,
            joins: None,
        })
    };
    // Read once a lock of the Apply's holds the table to its end, so that no trigger is made,
    // changed or dropped until then: a check's row locks, or else an insert's.
    let mut steps: Vec<Step> = checks.into_iter().chain(columns).collect();
    let checked = steps.first().map(|s| s.origin);
    steps.extend(checked.and_then(triggers));
    steps.extend(deletes.into_iter().chain(updates).chain(inserts));
    if checked.is_none() {
        let last = steps.last().map(|s| s.origin);
        steps.extend(last.and_then(triggers));
    }
    // First of all, in the Apply's transaction: behind a proxy it is the session that the others run on.
    if let (Some(origin), Some(sql), Some(zone)) = (zoned(t, b), f.zone(), facts.zone) {
        verify(f, &t.table, sql, Kind::Zone)?;
        steps.insert(
            0,
            Step { sql: sql.into(), expect: Expect::Zone(zone.into()), origin, one: false, alone: false, joins: None },
        );
    }
    Ok(Plan { steps, counts: b.counts(), unchecked })
}

/// The first change of `b` that finds, compares or sets a value which stands for a moment and is shown in the
/// session's time zone. A column computed at each read may come from one, or from a number by the time zone
/// (`FROM_UNIXTIME`), whatever its own type, and the result need not show that one.
fn zoned(t: &EditTarget, b: &EditBatch) -> Option<Origin> {
    let zoned = |c: usize| {
        t.columns.get(c).and_then(Option::as_ref).is_some_and(|c| {
            let computed = matches!(c.column.fill, crate::driver::structure::ColumnFill::Virtual(_));
            c.kind == crate::driver::ValueKind::TimestampTz || computed
        })
    };
    let (Identity::Key { columns: found, .. } | Identity::Values { columns: found, .. }) = &t.identity;
    let row = |e: &RowEdit| {
        let read = |c: usize| zoned(c) && e.orig.get(c).is_none_or(Option::is_some);
        let set = |(c, v): (&usize, &Value)| zoned(*c) && matches!(v, Value::Text(_));
        found.iter().any(|&c| read(c))
            || e.set.iter().any(set)
            || e.set.keys().any(|&c| read(c))
            || e.delete && (0..t.columns.len()).any(read)
    };
    let new = |d: &Draft| d.cells.iter().enumerate().any(|(c, v)| zoned(c) && matches!(v, Value::Text(_)));
    let changed = b.rows().find(|(_, e)| row(e)).map(|(r, _)| Origin::Row(r));
    changed.or_else(|| b.drafts().iter().find(|d| new(d)).map(|d| Origin::New(d.id)))
}

/// The columns `SELECT *` lists of target `t`'s table as its structure has them: each table
/// column of the result once, but those `SELECT *` leaves out (invisible). Rows are a choice
/// only when the result shows every column of the table ([`Duplicates::Choose`]), so these are
/// all of them.
fn listed(t: &EditTarget) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for c in t.columns.iter().flatten().filter(|c| !c.column.invisible) {
        if !names.contains(&c.column.name) {
            names.push(c.column.name.clone());
        }
    }
    names
}

/// Every reason the changes cannot be applied, of every row, in the order [`plan`] meets them:
/// every invalid cell first, then the checks [`plan`] makes of each row and new row, without the
/// statements, so the first is the one [`plan`] stops at. A row or a target that is not as it
/// must be ([`PlanError::Internal`]: a row without its values as read, a condition on a computed
/// column) is among them; a statement the format writes wrong (also [`PlanError::Internal`]) is
/// found only by [`plan`], which reads each one back. Invalid cells found for another revision
/// are the only problem ([`PlanError::Internal`]).
pub fn plan_problems(t: &EditTarget, b: &EditBatch, f: &dyn EditSql, facts: &Facts) -> Vec<PlanError> {
    let mut out: Vec<PlanError> = invalid(b, facts);
    if matches!(out.first(), Some(PlanError::Internal(_))) {
        return out;
    }
    out.extend(ruled(t, b));
    out.extend(
        no_default(t, b)
            .into_iter()
            .map(|(id, column)| PlanError::NoDefault { origin: Origin::New(id), column })
            .chain(
                not_shown(t, b).into_iter().map(|(id, column)| PlanError::NotShown { origin: Origin::New(id), column }),
            ),
    );
    let twins = twins(t, b);
    for (row, e) in b.rows() {
        // The write is made only to learn whether the format can change one of several rows.
        let checked = row_checks(t, row, e, f, facts, &twins).and_then(|(w, _, scope)| {
            if scope == Scope::One { write_sql(t, row, e, f, &w.find, scope).map(drop) } else { Ok(()) }
        });
        out.extend(checked.err());
    }
    out.extend(b.drafts().iter().filter_map(|d| insert_cells(t, d).err()));
    out
}

/// The checks of changed row `row` (`e` its changes) before any statement: the cells it sets may
/// be set, the condition that finds it, and how many rows of the table that is (with the scope of
/// its write).
fn row_checks(
    t: &EditTarget,
    row: usize,
    e: &RowEdit,
    f: &dyn EditSql,
    facts: &Facts,
    twins: &BTreeMap<usize, u64>,
) -> Result<(Located, u64, Scope), PlanError> {
    let origin = Origin::Row(row);
    for &c in e.set.keys() {
        t.allows(c, Write::Update).map_err(|why| PlanError::Column { origin, column: c, why })?;
    }
    let w = locate(t, row, e, f, facts.whole, facts.class)?;
    let (n, scope) = match &t.identity {
        Identity::Key { .. } => (1, Scope::All),
        Identity::Values { duplicates, .. } => match facts.matches.get(&row).copied() {
            None => return Err(PlanError::NotCounted { row }),
            Some(0) => return Err(PlanError::Gone { row }),
            Some(1) => (1, Scope::All),
            Some(k) => match (duplicates, facts.choices.get(&row)) {
                (Duplicates::Refuse, _) => return Err(PlanError::Ambiguous { row, matches: k }),
                // They may differ in a value that the count does not have, and the write of one of them could take a
                // row that another write of the Apply changed in it.
                _ if !w.exact => return Err(PlanError::Ambiguous { row, matches: k }),
                (Duplicates::Unseen, _) => return Err(PlanError::Unseen { row, matches: k }),
                (Duplicates::Withheld, _) => {
                    let why = t.withheld.clone().unwrap_or(Why::NotChecked);
                    return Err(PlanError::Withheld { row, matches: k, why });
                }
                // A choice never checked against the sessions that read and apply it
                // ([`EditTarget::choice_on`]), or checked for another format, is not offered.
                (Duplicates::Choose, _) if t.choice_checked_for(f.edit_format()).is_err() => {
                    let why = t.choice_checked_for(f.edit_format()).err().unwrap_or(Why::NotChecked);
                    return Err(PlanError::Withheld { row, matches: k, why });
                }
                (Duplicates::Choose, None) => return Err(PlanError::Choose { row, matches: k }),
                (Duplicates::Choose, Some(Choice::All)) => (k, Scope::All),
                (Duplicates::Choose, Some(Choice::One)) => (k, Scope::One),
            },
        },
    };
    // More rows changed that look the same than there are: two changes would go to one row. The checks lock as many
    // as were counted, so none of them goes until all are written.
    if let Some(&before) = twins.get(&row).filter(|before| **before >= n) {
        return Err(match &t.identity {
            Identity::Values { .. } => PlanError::Gone { row },
            Identity::Key { .. } => PlanError::Ambiguous { row, matches: before + 1 },
        });
    }
    match w.unchecked.iter().find(|(_, why)| why.doubt()) {
        Some(&(column, why)) if !by_key(t, &e.orig) => Err(PlanError::Doubt { row, column, why }),
        _ => Ok((w, n, scope)),
    }
}

/// The `DELETE` or `UPDATE` of changed row `row`, as the format writes it (not yet read back).
fn write_sql(
    t: &EditTarget,
    row: usize,
    e: &RowEdit,
    f: &dyn EditSql,
    w: &Where,
    scope: Scope,
) -> Result<String, PlanError> {
    let write = if e.delete {
        f.delete(&t.table, w, scope)
    } else {
        let set = e
            .set
            .iter()
            .map(|(c, v)| {
                let col =
                    t.columns.get(*c).and_then(Option::as_ref).ok_or_else(|| internal("a computed column set"))?;
                Ok((col, f.value(col, v)))
            })
            .collect::<Result<Vec<_>, PlanError>>()?;
        f.update(&t.table, &set, w, scope)
    };
    write.ok_or(PlanError::NoOneOfK { row })
}

/// The cells new row `d` gives (every one not left to its default), each with its column, which
/// must take it.
fn insert_cells<'a>(t: &'a EditTarget, d: &'a Draft) -> Result<Vec<(&'a TableColumn, &'a Value)>, PlanError> {
    let origin = Origin::New(d.id);
    d.cells
        .iter()
        .enumerate()
        .filter(|(_, v)| **v != Value::Default)
        .map(|(c, v)| {
            let col = t.allows(c, Write::Insert).map_err(|why| PlanError::Column { origin, column: c, why })?;
            Ok((col, v))
        })
        .collect()
}

/// What a statement must be.
#[derive(Clone, Copy)]
enum Kind<'a> {
    /// A plain read that counts the rows `w` matches.
    Count(&'a Where),
    /// A read that locks the rows `w` matches.
    Check(&'a Where),
    /// A read of the table's columns that returns no row.
    Columns,
    /// A read of the table's triggers.
    Triggers,
    /// A read of the session's time zone.
    Zone,
    Update(&'a Where, Scope),
    Delete(&'a Where, Scope),
    Insert,
}

/// Read `sql` back in the format's language: one statement, without comments, of the kind it
/// must be, a read that changes nothing or a write of that kind; an `UPDATE` or a `DELETE` of
/// the shape [`shaped`] allows.
fn verify(f: &dyn EditSql, t: &TableRef, sql: &str, kind: Kind) -> Result<(), PlanError> {
    let lang = f.language();
    let Language::Sql(d) = lang;
    let bad = || PlanError::Internal(sql.to_string());
    let toks: Vec<Token> = lex_in(sql, d).into_iter().filter(|t| t.kind != Tok::Whitespace).collect();
    let noise = |t: &Token| {
        matches!(t.kind, Tok::LineComment | Tok::BlockComment | Tok::ExecComment | Tok::Directive | Tok::Semi)
    };
    if split_in(sql, d).len() != 1 || toks.iter().any(noise) || !names(f, t) {
        return Err(bad());
    }
    let first = toks.first().filter(|t| t.is_word()).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    let r = Classifier::classify_written(lang, sql);
    // A read of the table's rows that `w` matches, the table named with `hint` after it.
    let reads = |w: &Where, hint: &str| follows(sql, &format!(" FROM {}{hint} WHERE ", f.table(t)), w.as_str());
    let ok = match kind {
        Kind::Count(w) => first == "SELECT" && r.class == Class::Read && !r.writes && reads(w, ""),
        Kind::Check(w) => {
            let read = matches!(r.class, Class::Read | Class::Write) && !r.writes;
            first == "SELECT" && read && reads(w, f.check_hint())
        }
        Kind::Columns => {
            let every = sql.starts_with(&format!("SELECT * FROM {} WHERE ", f.table(t)))
                || sql == format!("SHOW COLUMNS FROM {}", f.table(t));
            every && r.class == Class::Read && !r.writes
        }
        Kind::Triggers | Kind::Zone => first == "SELECT" && r.class == Class::Read && !r.writes,
        Kind::Update(w, scope) => {
            let head = format!("UPDATE {} SET ", f.table(t));
            // What it sets: values only, from no other table.
            let set = sql.strip_prefix(&head).and_then(|rest| rest.find(" WHERE ").map(|i| &rest[..i]));
            let plain = set.is_some_and(|set| !has_word(set, d, &["FROM", "JOIN", "USING", "SELECT", "WHERE"]));
            plain && write(&r) && shaped(f, sql, w, scope)
        }
        Kind::Delete(w, scope) => {
            sql.starts_with(&format!("DELETE FROM {} WHERE ", f.table(t))) && write(&r) && shaped(f, sql, w, scope)
        }
        Kind::Insert => {
            let rest = sql.strip_prefix(&format!("INSERT INTO {} ", f.table(t)));
            rest.is_some_and(|rest| !has_word(rest, d, &["SELECT", "WHERE"])) && r.writes && r.class == Class::Write
        }
    };
    if ok { Ok(()) } else { Err(bad()) }
}

/// The format's name of table `t` ([`EditSql::table`]) is `t`'s, as the server reads it: a schema,
/// a dot and a name, each quoted and unquoted to the catalog's name, or bare and folded to it.
fn names(f: &dyn EditSql, t: &TableRef) -> bool {
    let Language::Sql(d) = f.language();
    let text = f.table(t);
    let toks: Vec<Token> = lex_in(&text, d).into_iter().filter(|x| !x.is_trivia()).collect();
    let ident = |x: &Token| match x.kind {
        Tok::QuotedIdent => d.unquote(x.text(&text)),
        Tok::Ident | Tok::Keyword => Some(d.fold(x.text(&text))),
        _ => None,
    };
    match toks.as_slice() {
        [s, dot, n] if dot.kind == Tok::Dot => {
            ident(s).is_some_and(|s| s == t.schema) && ident(n).is_some_and(|n| n == t.name)
        }
        _ => false,
    }
}

/// `text` (in dialect `d`) has one of `words` as a word of its own (not in a string or a quoted
/// name).
fn has_word(text: &str, d: crate::sql::dialect::Dialect, words: &[&str]) -> bool {
    lex_in(text, d).iter().any(|t| t.is_word() && words.iter().any(|w| t.text(text).eq_ignore_ascii_case(w)))
}

/// `sql` has `rest` right after `head` somewhere. As `sql.contains(head + rest)`, without a search for
/// `rest`, which may be as long as a statement can be: of thousands of those it took most of the time.
fn follows(sql: &str, head: &str, rest: &str) -> bool {
    let mut from = 0;
    while let Some(at) = sql[from..].find(head) {
        let start = from + at;
        if sql[start + head.len()..].starts_with(rest) {
            return true;
        }
        from = start + 1;
    }
    false
}

/// A write with a condition the classifier finds reads a column.
fn write(r: &crate::sql::risk::Risk) -> bool {
    r.class == Class::Write && r.writes && r.no_where.is_none()
}

/// The condition `w` is what limits the write: it is at the end, right after a `WHERE`, but for
/// one of the format's own ends ([`EditSql::tails`]); the rest of the text has no `AND`, `OR` or
/// `NOT` of its own (a second copy of the condition would), and one `WHERE` (two for one of
/// several rows, whose second is in the subquery that picks the row).
fn shaped(f: &dyn EditSql, sql: &str, w: &Where, scope: Scope) -> bool {
    let Language::Sql(d) = f.language();
    let w = w.as_str();
    // At the end: a value set may hold the condition's text in a literal. Not searched for ([`follows`]).
    let split = |tail: &&'static str| Some((sql.strip_suffix(*tail)?.strip_suffix(w)?, *tail));
    let Some((before, after)) = f.tails().iter().filter_map(split).find(|(before, _)| before.ends_with(" WHERE "))
    else {
        return false;
    };
    let words = |part: &str| -> Vec<String> {
        lex_in(part, d).into_iter().filter(|t| t.is_word()).map(|t| t.text(part).to_ascii_uppercase()).collect()
    };
    let outside: Vec<String> = words(before).into_iter().chain(words(after)).collect();
    let wheres = outside.iter().filter(|x| *x == "WHERE").count();
    let most = if scope == Scope::One { 2 } else { 1 };
    !outside.iter().any(|x| matches!(x.as_str(), "AND" | "OR" | "NOT")) && (1..=most).contains(&wheres)
}

#[cfg(test)]
mod tests;
