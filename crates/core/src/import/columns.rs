//! Which columns of a table a file can fill ([`Target`]), and which column of the file goes into
//! which of them ([`Mapping`]).

use super::ask::{KeyToAsk, NotAsked};
use crate::driver::structure::{
    ColumnFill, ForeignKey, Index, RelationKind, StructureGroup, TableStructure, Trigger, TriggerEvent,
};
use crate::driver::{Beside, ColumnMeta, ValueKind};
use crate::edit::{
    CheckedBy, ColumnInfo, ColumnReason, EditSql, TableColumn, TableRef, Write, checked_by, needs_value,
};

/// Why rows cannot be imported into a relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotATarget {
    /// A view, or a table of another server.
    Kind(RelationKind),
    /// It has a trigger, which edits of this engine refuse too ([`EditSql::refuses_triggers`]).
    Triggers,
    /// The result of [`Target::read`] does not have the columns of the structure it was made from.
    /// A column added since that structure was read does not show here: [`Target::still`] tells.
    Changed,
    /// It has no column a file can fill.
    NoColumn,
}

/// A table rows are imported into.
#[derive(Clone, Debug)]
pub struct Target {
    pub table: TableRef,
    /// Every column of the table, in its order, those left out of `SELECT *` too.
    pub columns: Vec<TargetColumn>,
    pub kind: RelationKind,
    triggers: Triggers,
}

/// The triggers of a table; `None`: the server does not say which it has.
type Triggers = Option<Vec<Trigger>>;

fn triggers(s: &TableStructure) -> Triggers {
    (!s.hidden.contains(&StructureGroup::Triggers)).then(|| s.triggers.clone())
}

/// A column of the table.
#[derive(Clone, Debug)]
pub struct TargetColumn {
    pub column: TableColumn,
    /// As the server describes its values in a result.
    pub meta: ColumnMeta,
    /// Who can tell whether it stores a value as the file has it.
    pub checked_by: CheckedBy,
    /// Its domain takes no NULL ([`Target::beside`]).
    domain_not_null: bool,
    /// It holds arrays of an enum ([`Target::beside`]).
    pub(super) enum_array: bool,
}

/// Why a file cannot fill a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotFilled {
    /// The table sets it itself, or its values are not written back.
    Set(ColumnReason),
    /// Of a type whose values nobody can tell to be stored as the file has them ([`CheckedBy::Nobody`]).
    Type,
}

impl TargetColumn {
    pub fn name(&self) -> &str {
        &self.column.column.name
    }

    /// Whether a file may fill it, and why not.
    pub fn takes(&self) -> Result<(), NotFilled> {
        self.column.allows(Write::Insert).map_err(NotFilled::Set)?;
        if self.checked_by == CheckedBy::Nobody { Err(NotFilled::Type) } else { Ok(()) }
    }

    /// A row must give it a value: it is `NOT NULL`, and the table neither numbers nor computes
    /// it and has no default for it.
    pub fn required(&self) -> bool {
        let c = &self.column.column;
        needs_value(c) || (self.domain_not_null && c.left_out().is_none() && c.fill == ColumnFill::Default)
    }

    /// It takes no NULL.
    pub fn not_null(&self) -> bool {
        self.column.column.not_null || self.domain_not_null
    }

    /// The table numbers it when a row does not, by itself or from a sequence that is its default. Rows with
    /// numbers of the file beside rows without one could get the same.
    pub fn gives_numbers(&self) -> bool {
        let of_a_sequence = |default: &str| {
            let default = default.to_ascii_lowercase();
            default.contains("nextval(") || default.contains("next value for")
        };
        self.numbered() || self.column.column.left_out().is_some_and(of_a_sequence)
    }

    /// The table numbers it when a row does not.
    pub fn numbered(&self) -> bool {
        use ColumnFill::{AutoIncrement, IdentityAlways, IdentityByDefault};
        matches!(self.column.column.fill, IdentityAlways | IdentityByDefault | AutoIncrement)
    }
}

impl Target {
    /// The read whose result describes the values of every column of `table` ([`Target::new`]).
    /// It returns no row. It names the columns, because `*` leaves out an invisible one.
    pub fn read(table: &TableRef, s: &TableStructure, f: &dyn EditSql) -> String {
        let columns = s.columns.iter().map(|c| f.column(&c.name)).collect::<Vec<_>>().join(", ");
        format!("SELECT {columns} FROM {} WHERE 1 = 0", f.table(table))
    }

    /// `table` with its structure `s` and the columns `read` of the result of [`Target::read`],
    /// for statements of format `f`.
    pub fn new(table: TableRef, s: &TableStructure, read: &[ColumnMeta], f: &dyn EditSql) -> Result<Self, NotATarget> {
        takes_rows(s, f)?;
        if !s.columns.iter().map(|c| &c.name).eq(read.iter().map(|m| &m.name)) {
            return Err(NotATarget::Changed);
        }
        let column = |(column, meta): (&_, &ColumnMeta)| {
            let info = ColumnInfo { kind: meta.kind, result_type: &meta.type_name, column };
            let exact = f.exactness(&info);
            let column = TableColumn { column: column.clone(), kind: meta.kind, exact, repeated: false };
            let checked_by = checked_by(f.language().dialect(), &column);
            TargetColumn { column, meta: meta.clone(), checked_by, domain_not_null: false, enum_array: false }
        };
        let columns: Vec<_> = s.columns.iter().zip(read).map(column).collect();
        if columns.iter().all(|c| c.takes().is_err()) {
            return Err(NotATarget::NoColumn);
        }
        Ok(Self { table, columns, kind: s.kind, triggers: triggers(s) })
    }

    /// The table with what its structure does not say of its columns: which take no NULL because of their domains, and
    /// which are arrays of an enum.
    pub fn beside(mut self, b: &Beside) -> Self {
        for c in &mut self.columns {
            let name = &c.column.column.name;
            (c.domain_not_null, c.enum_array) = (b.no_null.contains(name), b.enum_arrays.contains(name));
        }
        self
    }

    /// Whether the structure `s` of the table, read again, is still the one the rows were checked
    /// against: the same columns with the same defaults, none added, the same triggers, and nothing
    /// that refuses the import. To be asked inside the import's transaction, before it commits. Keys,
    /// checks and policies are not compared: what one refuses ends the import, and none changes a
    /// value. Of a trigger whose text the server hides, a new text is not seen.
    pub fn still(&self, s: &TableStructure, f: &dyn EditSql) -> bool {
        takes_rows(s, f).is_ok() && s.kind == self.kind && triggers(s) == self.triggers && self.same_columns(s)
    }

    /// Whether what the server does with a row can be told without the rows before it, and without doing
    /// more than a rollback undoes: the table has no trigger, as far as the server says, and no foreign
    /// key to itself. `s`: its structure as it is while the rows go in, as a key may be new since the check.
    pub fn rows_alone(&self, s: &TableStructure) -> bool {
        let to_itself = |k: &ForeignKey| k.ref_table.eq_ignore_ascii_case(&self.table.name);
        triggers(s).is_some_and(|t| t.is_empty())
            && !s.hidden.contains(&StructureGroup::ForeignKeys)
            && !s.foreign_keys.iter().any(to_itself)
    }

    /// Whether a server that says the value of a key that is taken says which key it is: every unique one is a
    /// column alone, of whole numbers, texts or UUIDs. The values of several are put together (`a-b`, `c` and `a`, `b-c`
    /// are both `a-b-c`), and an approximate number is rounded.
    pub fn keys_said(&self, s: &TableStructure) -> bool {
        let said = |name: &Option<String>| {
            let column = self.columns.iter().find(|c| Some(&c.column.column.name) == name.as_ref());
            column.is_some_and(|c| {
                let ty = &c.column.column.type_name;
                matches!(c.column.kind, ValueKind::Integer | ValueKind::Text)
                    || ["uuid", "uniqueidentifier"].iter().any(|t| ty.eq_ignore_ascii_case(t))
            })
        };
        !s.hidden.contains(&StructureGroup::Indexes)
            && s.indexes
                .iter()
                .filter(|i| i.unique || i.constraint)
                .all(|i| matches!(&i.key_columns[..], [k] if said(k)))
    }

    /// The unique keys that no two rows of a file may have the same values of, each by its columns: those on
    /// columns alone, for every row of the table, that the file fills as `m` says. None when a trigger may give a
    /// row another key, or take the row elsewhere. `s` and `b`: what the table was made from.
    pub fn keys_filled(&self, s: &TableStructure, b: &Beside, m: &Mapping) -> Vec<Vec<usize>> {
        if s.hidden.contains(&StructureGroup::Triggers) || may_fire(s, b) {
            return Vec::new();
        }
        let holds = |i: &&Index| i.unique && i.valid && i.predicate.is_none();
        let indexes = s.indexes.iter().filter(holds);
        let indexes = indexes.filter_map(|i| i.key_columns.iter().map(Option::as_ref).collect::<Option<Vec<_>>>());
        // Every other primary key has its index, which says whether it holds.
        let stored = s.primary_key.iter().filter(|_| s.storage_key).map(|k| k.columns.iter().collect());
        let at = |name: &String| {
            let at = self.columns.iter().position(|c| c.name() == name)?;
            m.from(at).map(|_| at)
        };
        let columns = |names: Vec<&String>| names.into_iter().map(at).collect::<Option<Vec<usize>>>();
        let keys: Vec<Vec<usize>> = stored.chain(indexes).filter_map(columns).filter(|k| !k.is_empty()).collect();
        // Rows that have a key of more columns twice have the one of some of them twice as well.
        let within = |a: &[usize], b: &[usize]| a.iter().all(|c| b.contains(c));
        let spare = |i: usize, k: &[usize]| {
            keys.iter().enumerate().any(|(j, other)| j != i && within(other, k) && (j < i || !within(k, other)))
        };
        keys.iter().enumerate().filter(|(i, k)| !spare(*i, k)).map(|(_, k)| k.clone()).collect()
    }

    /// The unique keys of the table, the primary one first, and which of them can be asked for: whether a row of a file
    /// whose columns go where `m` says is there already. `s` and `b`: what the table was made from. The keys that the
    /// server does not show are not among them.
    pub fn keys_to_ask(&self, s: &TableStructure, b: &Beside, filled: &[usize], f: &dyn EditSql) -> Vec<KeyToAsk> {
        let at = |name: &String| self.columns.iter().position(|c| c.name() == name);
        // Every row is held to the key's columns as the column itself compares.
        let columns = |names: &[Option<String>]| -> Result<Vec<usize>, NotAsked> {
            if s.hidden.contains(&StructureGroup::Triggers) {
                return Err(NotAsked::TriggersHidden);
            }
            if may_fire(s, b) {
                return Err(NotAsked::Trigger);
            }
            let whole: Option<Vec<usize>> = names.iter().map(|n| n.as_ref().and_then(at)).collect();
            let whole = whole.filter(|k| !k.is_empty()).ok_or(NotAsked::Expression)?;
            if let Some(c) = whole.iter().find(|c| !filled.contains(c)) {
                return Err(NotAsked::NotFilled(*c));
            }
            match whole.iter().find(|c| !f.asks_for(&self.columns[**c].column)) {
                Some(c) => Err(NotAsked::Type(*c)),
                None => Ok(whole),
            }
        };
        let of_index = |i: &Index| {
            // The start of a text is written as more than the column's name.
            let d = f.language().dialect();
            let named = |(text, name): (&String, &Option<String>)| {
                name.as_ref().is_none_or(|n| text == n || d.unquote(text).as_ref() == Some(n))
            };
            let order = |o: &String| ["", "DESC", "DESC NULLS LAST", "NULLS FIRST"].contains(&o.as_str());
            match i {
                _ if i.predicate.is_some() => Err(NotAsked::Partial),
                _ if !i.valid => Err(NotAsked::NotHeld),
                _ if i.columns.len() != i.key_columns.len() => Err(NotAsked::Expression),
                _ if !i.columns.iter().zip(&i.key_columns).all(named) => Err(NotAsked::Expression),
                _ if !i.options.iter().all(order) => Err(NotAsked::OtherRules),
                _ => columns(&i.key_columns),
            }
        };
        let stored = s.primary_key.iter().filter(|_| s.storage_key).map(|k| {
            let names: Vec<_> = k.columns.iter().cloned().map(Some).collect();
            KeyToAsk { index: None, primary: true, columns: columns(&names) }
        });
        let indexes = s.indexes.iter().filter(|i| i.unique);
        let indexes =
            indexes.map(|i| KeyToAsk { index: Some(i.name.clone()), primary: i.primary, columns: of_index(i) });
        let mut keys: Vec<KeyToAsk> = stored.chain(indexes).collect();
        keys.sort_by_key(|k| !k.primary);
        keys
    }

    /// Whether the table has the same columns still, so that what was chosen for them holds.
    pub fn same_columns(&self, s: &TableStructure) -> bool {
        s.columns.iter().eq(self.columns.iter().map(|c| &c.column.column))
    }
}

/// Whether a trigger of the table may fire for the rows of an import. One for replicated rows only fires in a session
/// that says it replicates (`session_replication_role`), and of a partition's it is not known whether it is one of these
/// or off.
fn may_fire(s: &TableStructure, b: &Beside) -> bool {
    s.triggers.iter().any(|t| t.enabled && t.events.contains(&TriggerEvent::Insert)) || !b.partitions.is_empty()
}

/// Whether rows can be imported into a relation of structure `s`, whatever its columns.
fn takes_rows(s: &TableStructure, f: &dyn EditSql) -> Result<(), NotATarget> {
    if !matches!(s.kind, RelationKind::Table | RelationKind::PartitionedTable) {
        return Err(NotATarget::Kind(s.kind));
    }
    if f.refuses_triggers() && !s.triggers.is_empty() {
        return Err(NotATarget::Triggers);
    }
    Ok(())
}

/// A column of the table that several columns of the file could go into by their names, so none is
/// chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SameName {
    /// The table's column, from 0.
    pub column: usize,
    /// The file's columns, from 0.
    pub from: Vec<usize>,
}

/// Which column of the file each column of the table takes its values from. A column of the file
/// goes into one column at most.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    from: Vec<Option<usize>>,
    /// The columns of the file.
    width: usize,
}

impl Mapping {
    /// By the names in the file's header line: the very name, or else the one name that differs
    /// in case only. No name is taken for a similar one.
    pub fn by_name(names: &[String], t: &Target) -> Result<Self, SameName> {
        let mut m = Self { from: vec![None; t.columns.len()], width: names.len() };
        let takes = |i: &usize| t.columns[*i].takes().is_ok();
        for i in (0..t.columns.len()).filter(takes) {
            m.from[i] = one(i, names, |n| n == t.columns[i].name())?;
        }
        let exact = m.clone();
        let fold = |i: usize| t.columns[i].name().to_lowercase();
        for i in (0..t.columns.len()).filter(takes).filter(|&i| exact.from[i].is_none()) {
            // A file's column that is another table column's by its very name is that one's.
            let free = |k: usize, n: &String| !exact.from.contains(&Some(k)) && n.to_lowercase() == fold(i);
            let from: Vec<usize> = names.iter().enumerate().filter(|(k, n)| free(*k, n)).map(|(k, _)| k).collect();
            // Two of the table's columns that differ in case only could both take it: neither does.
            let rival = |j: usize| j != i && takes(&j) && exact.from[j].is_none() && fold(j) == fold(i);
            if (0..t.columns.len()).any(rival) {
                continue;
            }
            m.from[i] = at_most_one(i, from)?;
        }
        Ok(m)
    }

    /// By place, for a file of `width` columns without a header line: when it has as many as the
    /// table, or as many as the table has columns a file can fill. Otherwise which is left out is
    /// not known, and none is chosen.
    pub fn by_place(width: usize, t: &Target) -> Self {
        let takes: Vec<usize> = (0..t.columns.len()).filter(|&i| t.columns[i].takes().is_ok()).collect();
        let mut from = vec![None; t.columns.len()];
        if width == t.columns.len() {
            takes.iter().for_each(|&i| from[i] = Some(i));
        } else if width == takes.len() {
            takes.iter().enumerate().for_each(|(k, &i)| from[i] = Some(k));
        }
        Self { from, width }
    }

    /// More columns of the file are known, `names` being all of them now, the ones from before first: what was
    /// chosen stays, and a new one goes into the column of its name that takes values from none.
    pub fn grow(&mut self, names: &[String], t: &Target) {
        let (before, mut all) = (self.width, names.to_vec());
        self.width = names.len().max(before);
        let found = loop {
            match Self::by_name(&all, t) {
                Ok(m) => break m,
                // Several have the column's name: none is chosen. A name with a NUL is no column's.
                Err(same) => same.from.iter().for_each(|k| all[*k] = "\0".into()),
            }
        };
        for (at, from) in self.from.iter_mut().zip(found.from) {
            *at = at.or(from.filter(|k| *k >= before));
        }
    }

    /// The column of the file that goes into column `column` of the table.
    pub fn from(&self, column: usize) -> Option<usize> {
        self.from.get(column).copied().flatten()
    }

    /// Take the values of column `column` of the table from column `from` of the file, which goes
    /// there and nowhere else from now on, or from none. `false`, and nothing changes, when the
    /// table has no such column or it takes no value, or the file has no such column.
    pub fn set(&mut self, column: usize, from: Option<usize>, t: &Target) -> bool {
        let takes = t.columns.get(column).is_some_and(|c| c.takes().is_ok());
        if !takes || from.is_some_and(|k| k >= self.width) {
            return false;
        }
        if from.is_some() {
            self.from.iter_mut().filter(|f| **f == from).for_each(|f| *f = None);
        }
        self.from[column] = from;
        true
    }

    /// The columns of the table that take values from the file, with the file's column of each, in
    /// the table's order.
    pub fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.from.iter().enumerate().filter_map(|(i, from)| from.map(|k| (i, k)))
    }

    /// How many columns the file has.
    pub fn width(&self) -> usize {
        self.width
    }

    /// The columns of the file that go nowhere: their values are not imported.
    pub fn unused(&self) -> Vec<usize> {
        (0..self.width).filter(|k| !self.from.contains(&Some(*k))).collect()
    }

    /// The columns of the table that need a value ([`TargetColumn::required`]) and get none: the
    /// import cannot start while there is one.
    pub fn missing(&self, t: &Target) -> Vec<usize> {
        (0..t.columns.len()).filter(|&i| t.columns[i].required() && self.from(i).is_none()).collect()
    }
}

/// The one name of `names` that is `same`, for the table's column `column`.
fn one(column: usize, names: &[String], same: impl Fn(&str) -> bool) -> Result<Option<usize>, SameName> {
    at_most_one(column, names.iter().enumerate().filter(|(_, n)| same(n)).map(|(k, _)| k).collect())
}

fn at_most_one(column: usize, from: Vec<usize>) -> Result<Option<usize>, SameName> {
    match from[..] {
        [] => Ok(None),
        [k] => Ok(Some(k)),
        _ => Err(SameName { column, from }),
    }
}

#[cfg(test)]
mod tests;
