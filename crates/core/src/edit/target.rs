//! The table a result's rows are, and how each of its rows is found again.

use super::shown::needs_value;
use super::sql::{ColumnInfo, EditSql, Exactness, Inexact, Offer};
use crate::driver::keys::{NotInsertable, single_table};
use crate::driver::structure::{
    ColumnFill, Index, RelationKind, Rule, StructureColumn, StructureGroup, TableStructure, TriggerEvent,
};
use crate::driver::{ColumnMeta, EditFormat, KeyCatalog, ValueKind};
use crate::engine::{Fact, Support, Why};
use crate::sql::dialect::Dialect;
use crate::sql::lexer::{Tok, Token, lex_in};
use std::borrow::Cow;

/// A table by schema and name, as the catalog has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
}

/// Why a result's rows cannot be edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOnly {
    /// The connection's driver (or its server) takes no edits.
    NoFormat,
    /// The rows are not provably rows of one table: a join, a subquery, grouping, a view, or
    /// a table the key cache does not know (the reason, as the `INSERT` copy refuses them).
    Source(NotInsertable),
    /// No column of the result is a column of the table (each is computed).
    NoTableColumn,
    /// The relation is not a plain table (a view, a materialized view, a foreign table).
    NotATable(RelationKind),
    /// A column of the result is not in the table's structure as read: the table changed.
    TableChanged,
    /// The table offers no way of finding a row the format takes.
    NoIdentity,
    /// Rows would be found by their values, but none of the result's columns compares
    /// exactly.
    NoExactColumn,
    /// The table has a trigger, and the format refuses such a table
    /// ([`EditSql::refuses_triggers`]).
    Triggers,
}

/// One result column of a result that may be editable: the table column it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceColumn {
    /// The table column's name, as the catalog has it (not the result's alias).
    pub name: String,
    /// The table column is shown more than once in the result.
    pub repeated: bool,
    /// The kind the result reads its values as.
    pub kind: ValueKind,
    /// The result's type name for it, as the server named it.
    pub result_type: String,
}

/// The table a result's rows are, from its statement and column origins
/// ([`source`]), before the table's structure is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditSource {
    pub table: TableRef,
    /// Per result column, the table column it is; `None` for a computed one.
    pub columns: Vec<Option<SourceColumn>>,
}

/// The table rows of a result are, when that is sure: `sql` (the statement that produced the
/// result) must be one `SELECT` of exactly one plain table ([`single_table`]), every result
/// column with an origin must be a column of that table, and the table must not be a view.
/// Unlike the `INSERT` copy, a computed column is allowed: it is read-only, the others are not.
pub fn source(
    d: Dialect,
    catalog: Option<&KeyCatalog>,
    cols: &[ColumnMeta],
    sql: &str,
) -> Result<EditSource, ReadOnly> {
    use NotInsertable::*;
    let from = single_table(d, sql).map_err(ReadOnly::Source)?;
    if distinct(d, sql) {
        return Err(ReadOnly::Source(Grouping));
    }
    let catalog = catalog.ok_or(ReadOnly::Source(NoCatalog))?;
    let located = cols
        .iter()
        .map(|c| c.origin.as_ref().map(|o| catalog.locate(o).ok_or(ReadOnly::Source(UnknownTable))).transpose())
        .collect::<Result<Vec<Option<(u32, i16)>>, _>>()?;
    let mut tables = located.iter().flatten().map(|(t, _)| *t);
    let id = tables.next().ok_or(ReadOnly::NoTableColumn)?;
    if tables.any(|t| t != id) {
        return Err(ReadOnly::Source(SeveralTables));
    }
    let table = catalog.table(id).ok_or(ReadOnly::Source(UnknownTable))?;
    if !from.names(table, catalog.names()) {
        return Err(ReadOnly::Source(OtherTable));
    }
    if table.view {
        return Err(ReadOnly::Source(View));
    }
    let columns = located
        .iter()
        .zip(cols)
        .map(|(l, meta)| {
            let Some((_, n)) = l else { return Ok(None) };
            let c = table.columns.get(n).ok_or(ReadOnly::Source(UnknownTable))?;
            let repeated = located.iter().flatten().filter(|(_, m)| m == n).count() > 1;
            let (kind, result_type) = (meta.kind, meta.type_name.clone());
            Ok(Some(SourceColumn { name: c.name.clone(), repeated, kind, result_type }))
        })
        .collect::<Result<_, ReadOnly>>()?;
    Ok(EditSource { table: TableRef { schema: table.schema.clone(), name: table.name.clone() }, columns })
}

/// `SELECT DISTINCT` (or MySQL's `DISTINCTROW`): a row of the result may stand for several rows
/// of the table. Read from the words before the top level `FROM` (an aggregate's `DISTINCT` is
/// in parentheses).
fn distinct(d: Dialect, sql: &str) -> bool {
    let toks: Vec<Token> = lex_in(sql, d).into_iter().filter(|t| !t.is_trivia()).collect();
    let mut depth = 0i32;
    for t in &toks {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => depth -= 1,
            _ if depth == 0 && t.is_word() => {
                let w = t.text(sql);
                if w.eq_ignore_ascii_case("FROM") {
                    return false;
                }
                if w.eq_ignore_ascii_case("DISTINCT") || w.eq_ignore_ascii_case("DISTINCTROW") {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// What a change does to a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// Set it in an existing row.
    Update,
    /// Give it in a new row.
    Insert,
}

/// Why a column of an editable result cannot be set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnReason {
    /// It is computed in the statement, not a column of the table.
    Computed,
    /// The database computes it (`GENERATED ALWAYS AS (…)`).
    Generated,
    /// `GENERATED ALWAYS AS IDENTITY`: an existing row's value is not changed (a new row may
    /// be given one).
    IdentityAlways,
    /// The same table column is shown more than once: one copy would contradict the other.
    Repeated,
    /// Its values are shown in a form the format does not write back ([`Inexact::Opaque`]).
    Opaque,
}

/// A result column that is a column of the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableColumn {
    /// The table's column (its name as the catalog has it).
    pub column: StructureColumn,
    /// The kind the result reads its values as.
    pub kind: ValueKind,
    pub exact: Exactness,
    pub repeated: bool,
}

impl TableColumn {
    /// Whether `w` may set it, and why not.
    pub fn allows(&self, w: Write) -> Result<(), ColumnReason> {
        if self.repeated {
            return Err(ColumnReason::Repeated);
        }
        if self.exact == Exactness::Inexact(Inexact::Opaque) {
            return Err(ColumnReason::Opaque);
        }
        match (&self.column.fill, w) {
            (ColumnFill::Stored(_) | ColumnFill::Virtual(_) | ColumnFill::ServerSet, _) => Err(ColumnReason::Generated),
            (ColumnFill::IdentityAlways, Write::Update) => Err(ColumnReason::IdentityAlways),
            _ => Ok(()),
        }
    }
}

/// When rows are found by their values, what to do when several rows match one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Duplicates {
    /// Refuse the change: the matching rows may differ in values the result does not show or
    /// that do not compare exactly, or the table has a key the result does not hold.
    Refuse,
    /// The rows are the same in every column (the table has no key, the result shows every
    /// column, and every one compares exactly): the user may change one of them or all.
    Choose,
    /// The rows would be [`Duplicates::Choose`], but the server may not list every column of
    /// the table to this user (a grant of single columns): they may differ in the others.
    Unseen,
    /// The rows would be [`Duplicates::Choose`], but the choice is not shown to rest on the
    /// session that applies it ([`EditTarget::withheld`] says why): refused.
    Withheld,
}

/// How a row of the result is found in the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    /// By a key the result holds whole: the primary key, or a unique key of `NOT NULL`
    /// columns. The result columns of the key, in the key's order.
    Key { primary: bool, columns: Vec<usize> },
    /// By every value the result shows that compares exactly: these result columns (each table
    /// column once).
    Values { columns: Vec<usize>, duplicates: Duplicates },
}

/// An editable result: its table, what each column allows, and how a row is found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTarget {
    pub table: TableRef,
    /// Per result column, the table column it is; `None` for a computed one.
    pub columns: Vec<Option<TableColumn>>,
    pub identity: Identity,
    /// Every column of the table is in the result.
    pub all_columns_shown: bool,
    /// The table's columns the result does not show that a new row must be given a value:
    /// `NOT NULL`, no default expression, neither numbered nor computed by the table.
    pub unshown_required: Vec<String>,
    /// The table's rules that are on and may send a change elsewhere, though the server answers as if it
    /// had made it ([`EditTarget::ruled`]).
    pub rules: Vec<Rule>,
    /// A write may run a trigger or a rule, or may go to a table that is not looked at here (a partition). What such
    /// a one does elsewhere no rollback undoes, so each write waits for the answer of the one before ([`Step::alone`]).
    ///
    /// [`Step::alone`]: super::Step::alone
    pub alone: bool,
    /// Why rows the same in every column are [`Duplicates::Withheld`].
    pub withheld: Option<Why>,
    /// The format the choice among rows the same in every column was checked for
    /// ([`EditTarget::choice_on`]); `None` until it is.
    pub choice_format: Option<EditFormat>,
}

impl EditTarget {
    /// The result columns that are columns of the table, each table column once (its first copy).
    pub fn table_columns(&self) -> Vec<usize> {
        fn name(c: &Option<TableColumn>) -> Option<&str> {
            c.as_ref().map(|c| c.column.name.as_str())
        }
        let first = |i: usize, n: &str| self.columns[..i].iter().all(|o| name(o) != Some(n));
        (0..self.columns.len()).filter(|&i| name(&self.columns[i]).is_some_and(|n| first(i, n))).collect()
    }

    /// The rule for which no row is added (`event` an `INSERT`), changed or deleted: what it does is not
    /// looked at. `UPDATE` and `DELETE` run themselves beside a rule that is no `DO INSTEAD`.
    pub fn ruled(&self, event: TriggerEvent) -> Option<&Rule> {
        self.rules.iter().find(|r| r.event == event && (r.instead || event == TriggerEvent::Insert))
    }

    /// Whether `w` may set result column `i`, and why not.
    pub fn allows(&self, i: usize, w: Write) -> Result<&TableColumn, ColumnReason> {
        let c = self.columns.get(i).and_then(Option::as_ref).ok_or(ColumnReason::Computed)?;
        c.allows(w).map(|()| c)
    }

    /// The choice among rows the same in every column, checked for edits written in `format`:
    /// kept where `s` is known, else withheld with its reason. Nothing else changes.
    pub fn choice_on(&mut self, s: Support, format: EditFormat) {
        self.choice_format = Some(format);
        let Identity::Values { duplicates, .. } = &mut self.identity else { return };
        if *duplicates != Duplicates::Choose {
            return;
        }
        match s {
            Fact::Known(()) => {}
            Fact::No(why) | Fact::Unknown(why) => {
                *duplicates = Duplicates::Withheld;
                self.withheld = Some(why);
            }
        }
    }

    /// Whether the choice among rows the same in every column was checked
    /// ([`EditTarget::choice_on`]) for edits written in format `f`, and why not.
    pub fn choice_checked_for(&self, f: EditFormat) -> Result<(), Why> {
        match self.choice_format {
            Some(checked) if checked == f => Ok(()),
            Some(_) => Err(Why::EditFormatDiffers),
            None => Err(Why::NotChecked),
        }
    }

    /// The target as it stands for edits written in format `f`: a choice checked for another
    /// format (or not checked) is withheld.
    pub fn for_format(&self, f: EditFormat) -> Cow<'_, EditTarget> {
        let choose = matches!(self.identity, Identity::Values { duplicates: Duplicates::Choose, .. });
        if !choose || self.choice_format == Some(f) {
            return Cow::Borrowed(self);
        }
        let mut t = self.clone();
        if let Identity::Values { duplicates, .. } = &mut t.identity {
            *duplicates = Duplicates::Withheld;
        }
        t.withheld = Some(Why::EditFormatDiffers);
        Cow::Owned(t)
    }
}

impl EditSource {
    /// With the table's structure `s`: what each result column allows, and how a row is found,
    /// the first of the format's offers the table and result allow.
    ///
    /// A key finds rows only through a valid index that enforces it: the primary key's, or a
    /// unique index on plain columns, not partial, whose columns are all `NOT NULL`. (PostgreSQL
    /// leaves an index invalid when building it failed, and the table may then hold the
    /// duplicates it failed on.) A row is found by comparing values exactly, byte for byte, at
    /// least as finely as any index compares them, so such a key matches one row at most,
    /// whatever its collation or operator class.
    ///
    /// A table others inherit from (legacy inheritance) is read with their rows, and its keys
    /// do not hold across them: its rows are found by their values only. Rows the same in every
    /// column are a choice only when the table surely may hold such rows (no key at all, none
    /// that names a column not listed, no key group the server would not list) and the result
    /// shows every column, each exactly; with columns the server may not list
    /// ([`Duplicates::Unseen`]) they are refused, saying why. A table with a trigger, enabled
    /// or not, is refused when the format says so ([`EditSql::refuses_triggers`]).
    pub fn target(&self, s: &TableStructure, f: &dyn EditSql) -> Result<EditTarget, ReadOnly> {
        use StructureGroup as G;
        if !matches!(s.kind, RelationKind::Table | RelationKind::PartitionedTable) {
            return Err(ReadOnly::NotATable(s.kind));
        }
        if f.refuses_triggers() && !s.triggers.is_empty() {
            return Err(ReadOnly::Triggers);
        }
        let columns = self
            .columns
            .iter()
            .map(|src| {
                let Some(src) = src else { return Ok(None) };
                let column = s.column(&src.name).ok_or(ReadOnly::TableChanged)?.clone();
                let info = ColumnInfo { kind: src.kind, result_type: &src.result_type, column: &column };
                let exact = info.exactness(f);
                Ok(Some(TableColumn { exact, kind: src.kind, repeated: src.repeated, column }))
            })
            .collect::<Result<Vec<Option<TableColumn>>, ReadOnly>>()?;
        // Groups whose being whole decides whether rows may be the same in every column.
        let unseen = s.hidden.contains(&G::Columns);
        let partial = s.hidden.iter().any(|g| matches!(g, G::PrimaryKey | G::Indexes | G::UniqueConstraints));
        let shown = |name: &str| columns.iter().flatten().any(|c| c.column.name == name);
        let listed_shown = s.columns.iter().all(|c| shown(&c.name));
        let all_columns_shown = !unseen && listed_shown;
        // The result column of table column `name`, when it compares exactly (its first copy).
        let exact = |name: &str| {
            columns
                .iter()
                .position(|c| c.as_ref().is_some_and(|c| c.column.name == name && c.exact == Exactness::Exact))
        };
        let whole = |key: &[String]| key.iter().map(|c| exact(c)).collect::<Option<Vec<usize>>>();
        // An index's key columns, when each is a plain column.
        let plain =
            |x: &Index| x.key_columns.iter().cloned().collect::<Option<Vec<String>>>().filter(|k| !k.is_empty());
        let enforces = |x: &&Index| x.unique && x.valid && x.predicate.is_none();
        let not_null = |key: &Vec<String>| key.iter().all(|c| s.column(c).is_some_and(|c| c.not_null));
        // The primary key's index; or the key the rows are stored by (SQLite's rowid alias),
        // when each of its columns is `NOT NULL`.
        let stored = || s.primary_key.as_ref().map(|k| k.columns.clone()).filter(|k| !k.is_empty() && not_null(k));
        let primary = s
            .indexes
            .iter()
            .filter(enforces)
            .filter(|x| x.primary)
            .find_map(plain)
            .or_else(|| stored().filter(|_| s.storage_key));
        let uniques: Vec<Vec<String>> =
            s.indexes.iter().filter(enforces).filter(|x| !x.primary).filter_map(plain).filter(not_null).collect();
        // Any key (valid or not) whose columns are each `NOT NULL`, or not listed (unknown).
        let keys = s.primary_key.iter().chain(&s.unique_constraints).map(|k| k.columns.clone());
        let index_keys = s.indexes.iter().filter(|x| x.unique && x.predicate.is_none()).filter_map(plain);
        let keyed = keys.chain(index_keys).any(|k| k.iter().all(|c| s.column(c).is_none_or(|c| c.not_null)));
        let may_repeat = !s.inherited && !partial && !keyed;
        let identity = || {
            for offer in f.offers() {
                match offer {
                    Offer::Primary if !s.inherited => {
                        if let Some(columns) = primary.as_deref().and_then(whole) {
                            return Ok(Identity::Key { primary: true, columns });
                        }
                    }
                    Offer::Unique if !s.inherited => {
                        if let Some(columns) = uniques.iter().find_map(|k| whole(k)) {
                            return Ok(Identity::Key { primary: false, columns });
                        }
                    }
                    Offer::Primary | Offer::Unique => {}
                    Offer::Values => {
                        // Each exact table column once (its first copy).
                        let found: Vec<usize> = (0..columns.len())
                            .filter(|&i| columns[i].as_ref().is_some_and(|c| exact(&c.column.name) == Some(i)))
                            .collect();
                        if found.is_empty() {
                            return Err(ReadOnly::NoExactColumn);
                        }
                        let all_exact = columns.iter().flatten().all(|c| c.exact == Exactness::Exact);
                        let duplicates = match may_repeat && listed_shown && all_exact {
                            true if unseen => Duplicates::Unseen,
                            true => Duplicates::Choose,
                            false => Duplicates::Refuse,
                        };
                        return Ok(Identity::Values { columns: found, duplicates });
                    }
                }
            }
            Err(ReadOnly::NoIdentity)
        };
        let identity = identity()?;
        let unshown_required =
            s.columns.iter().filter(|c| !shown(&c.name) && needs_value(c)).map(|c| c.name.clone()).collect();
        Ok(EditTarget {
            table: self.table.clone(),
            columns,
            identity,
            all_columns_shown,
            unshown_required,
            rules: s.rules.iter().flatten().filter(|r| r.enabled).cloned().collect(),
            alone: s.inherited
                || s.kind == RelationKind::PartitionedTable
                || !s.triggers.is_empty()
                || s.hidden.contains(&G::Triggers)
                || s.rules.iter().flatten().any(|r| r.enabled),
            withheld: None,
            choice_format: None,
        })
    }
}
