//! SQLite's edits.
//!
//! A column that is not `STRICT` holds a value of any kind, whatever its type says: each value
//! is written as its column's kind takes it (`export::sql_value`, the copy as SQL's literal): a
//! number bare, bytes as `X'…'`, text as `'…'`; the library converts it as it stores it, by the
//! column's affinity. A row is found again by comparing each value with `=` (which an index
//! serves) and, for text, also under `BINARY`, byte for byte (a `NOCASE` or `RTRIM` column's
//! collation would match `'A'` or `'a '` for `'a'`); NULL with `IS NULL`. A value whose text
//! another kind of value is shown as too (`0x…` of bytes, `Inf` of a float) is not taken as
//! read whole (`export`'s copy rules refuse it), so it never finds a row; nor does a value of a
//! column whose values are stored as they come (`BLOB`, `ANY`, no type), where two values of
//! different kinds may be shown alike.
//!
//! Only the columns of the table's own definition find a row: the rowid of a table is never a
//! key (a `VACUUM` may renumber the rows of a table without an `INTEGER PRIMARY KEY`). A change
//! of one of several rows the same in every column is not offered: the library has no way to
//! pick one in a statement, other than by the rowid.

use super::{ColumnInfo, Decided, EditSql, Exactness, Inexact, Mark, Offer, Scope, Value, WhileOpen, key_now, there};
use crate::driver::ValueKind;
use crate::driver::structure::{RelationKind, StructureColumn};
use crate::edit::plan::Where;
use crate::edit::target::{TableColumn, TableRef};
use crate::export::{Kind, sql_value};
use crate::sql::dialect::{Dialect, Language};
use crate::sql::lexer::{Tok, lex_in};

const D: Dialect = Dialect::Sqlite;

/// Default `e` of a column as an expression that gives what the library gives a row without the column. A name
/// alone, bare or in any quotes, is its own text there and a column anywhere else; a comment may end it.
fn default(e: &str) -> String {
    let tokens: Vec<_> = lex_in(e, D).into_iter().filter(|t| !t.is_trivia()).collect();
    let word = |w: &str| {
        ["null", "true", "false", "current_time", "current_date", "current_timestamp"]
            .iter()
            .any(|k| w.eq_ignore_ascii_case(k))
    };
    match tokens.as_slice() {
        [t] if matches!(t.kind, Tok::Ident | Tok::Keyword) && !word(t.text(e)) => D.quote_literal(t.text(e)),
        [t] if t.kind == Tok::QuotedIdent => {
            D.unquote(t.text(e)).map_or_else(|| format!("({e})"), |name| D.quote_literal(&name))
        }
        _ if e.contains("--") => format!("({e}\n)"),
        _ => format!("({e})"),
    }
}

pub struct Sqlite;

impl Sqlite {
    /// Value `v` of column `c` as a literal of its kind.
    fn literal(&self, c: &TableColumn, v: &str) -> String {
        sql_value(D, Kind::from(c.kind), Some(v))
    }
}

impl EditSql for Sqlite {
    fn offers(&self) -> &'static [Offer] {
        &[Offer::Primary, Offer::Unique, Offer::Values]
    }

    fn edit_format(&self) -> crate::driver::EditFormat {
        crate::driver::EditFormat::Sqlite
    }

    /// By the kind the declared type's affinity gives: integers, text and the numeric affinity
    /// (`NUMERIC`, `DECIMAL`, `DATE`, …: a value it stores as a number is shown as the number,
    /// one it keeps as text as the text) are exact. A float may round. A column whose values are
    /// stored as they come may hold the integer `1` and the text `'1'`, both shown `1`, or a
    /// blob and text that spells it, both shown `0x…`: one declared without a type, a `BLOB`
    /// column, and an `ANY` column (which a `STRICT` table does not convert).
    fn exactness(&self, c: &ColumnInfo) -> Exactness {
        if c.column.type_name.trim().eq_ignore_ascii_case("ANY") {
            return Exactness::Inexact(Inexact::Unknown);
        }
        match c.kind {
            ValueKind::Integer | ValueKind::Text => Exactness::Exact,
            ValueKind::Other if !c.column.type_name.trim().is_empty() => Exactness::Exact,
            ValueKind::Float => Exactness::Inexact(Inexact::Approximate),
            _ => Exactness::Inexact(Inexact::Unknown),
        }
    }

    fn language(&self) -> Language {
        Language::Sql(D)
    }

    /// No: a write's count is its own rows.
    fn refuses_triggers(&self) -> bool {
        false
    }

    fn triggers(&self, _: &TableRef) -> Option<String> {
        None
    }

    fn table(&self, t: &TableRef) -> String {
        format!("{}.{}", D.force_quote_ident(&t.schema), D.force_quote_ident(&t.name))
    }

    fn column(&self, name: &str) -> String {
        D.force_quote_ident(name)
    }

    /// The default as the column's own expression, in parentheses (the library has no
    /// `DEFAULT` in an `UPDATE`; a new row leaves such a column out), or NULL without one.
    fn value(&self, c: &TableColumn, v: &Value) -> String {
        match v {
            Value::Text(s) => self.literal(c, s),
            Value::Null => "NULL".into(),
            Value::Default => c.column.default.as_deref().map_or_else(|| "NULL".into(), default),
        }
    }

    /// `col = value`; for a value written as text, also `col = value COLLATE BINARY`, after the
    /// first (which an index of the column's own collation serves and matches a superset);
    /// `col IS NULL`.
    fn eq_exact(&self, c: &TableColumn, v: Option<&str>) -> String {
        let col = self.column(&c.column.name);
        let Some(v) = v else { return format!("{col} IS NULL") };
        let lit = self.literal(c, v);
        // Text: `'…'`, or `(… || char(0) || …)` for text with a NUL.
        match lit.starts_with(['\'', '(']) {
            true => format!("{col} = {lit} AND {col} = {lit} COLLATE BINARY"),
            false => format!("{col} = {lit}"),
        }
    }

    fn count(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT count(*) FROM {} WHERE {}", self.table(t), w.as_str())
    }

    /// A plain read: the Apply's transaction holds the file's write lock from its start
    /// (`BEGIN IMMEDIATE`), so no other connection changes a row between the check and the
    /// write.
    fn check(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT 1 FROM {} WHERE {}", self.table(t), w.as_str())
    }

    /// None: the check locks its rows by a clause of its own, or the transaction does.
    fn check_hint(&self) -> &'static str {
        ""
    }

    /// `WHERE 0`: a boolean is an integer.
    fn columns(&self, t: &TableRef) -> String {
        format!("SELECT * FROM {} WHERE 0", self.table(t))
    }

    /// Every row it finds; none of several (see the module docs).
    fn update(&self, t: &TableRef, set: &[(&TableColumn, String)], w: &Where, scope: Scope) -> Option<String> {
        if scope == Scope::One {
            return None;
        }
        let set: Vec<String> = set.iter().map(|(c, v)| format!("{} = {v}", self.column(&c.column.name))).collect();
        Some(format!("UPDATE {} SET {} WHERE {}", self.table(t), set.join(", "), w.as_str()))
    }

    /// Every row it finds; none of several (see the module docs).
    fn delete(&self, t: &TableRef, w: &Where, scope: Scope) -> Option<String> {
        if scope == Scope::One {
            return None;
        }
        Some(format!("DELETE FROM {} WHERE {}", self.table(t), w.as_str()))
    }

    fn tails(&self) -> &'static [&'static str] {
        &[""]
    }

    fn insert(&self, t: &TableRef, cells: &[(&TableColumn, String)]) -> String {
        if cells.is_empty() {
            return format!("INSERT INTO {} DEFAULT VALUES", self.table(t));
        }
        let cols: Vec<String> = cells.iter().map(|(c, _)| self.column(&c.column.name)).collect();
        let vals: Vec<&str> = cells.iter().map(|(_, v)| v.as_str()).collect();
        format!("INSERT INTO {} ({}) VALUES ({})", self.table(t), cols.join(", "), vals.join(", "))
    }

    /// `OR ABORT`, which outranks what a table's own key says of a value already there
    /// (`UNIQUE ON CONFLICT REPLACE` would delete the row that has it).
    fn insert_rows(&self, t: &TableRef, columns: &[&TableColumn], back: &[&TableColumn]) -> Option<(String, String)> {
        let (head, tail) = super::plain_rows(self, t, columns, back)?;
        Some((head.replacen("INSERT", "INSERT OR ABORT", 1), tail))
    }

    /// As many as the servers take well: there is no round trip to save.
    fn most_rows(&self) -> usize {
        1000
    }

    fn while_open(&self) -> WhileOpen {
        WhileOpen::EveryWrite
    }

    fn found_by(&self, c: &TableColumn, value: &str) -> Option<String> {
        Some(format!("{} = {value}", self.column(&c.column.name)))
    }

    /// Any but one of approximate numbers: the library compares a value with a column as it stores it there.
    fn asks_for(&self, c: &TableColumn) -> bool {
        c.kind != ValueKind::Float
    }

    /// `VALUES` has no limit of rows, unlike a `UNION`.
    fn ask(
        &self,
        t: &TableRef,
        _: RelationKind,
        columns: &[&TableColumn],
        rows: &[Vec<String>],
    ) -> Option<Vec<String>> {
        let from = self.table(t);
        let row = |(i, r): (usize, &Vec<String>)| Some(format!("({i}, {})", there(self, &from, columns, r)?));
        let rows: Option<Vec<String>> = rows.iter().enumerate().map(row).collect();
        Some(vec![format!("VALUES {}", rows?.join(", "))])
    }

    fn decided(&self, t: &TableRef, key: Option<&str>, _: Option<&Mark>) -> (Option<String>, Decided) {
        key_now(&self.table(t), key)
    }

    fn number_after(&self, _: &TableRef, _: &StructureColumn) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests;
