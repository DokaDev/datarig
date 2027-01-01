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
//! different kinds may be shown alike. Once a key finds the row, such a value is compared too, by
//! the storage class it was read with ([`EditSql::eq_class`]), so a change made meanwhile is seen.
//!
//! Only the columns of the table's own definition find a row: the rowid of a table is never a
//! key (a `VACUUM` may renumber the rows of a table without an `INTEGER PRIMARY KEY`). A change
//! of one of several rows the same in every column is not offered: the library has no way to
//! pick one in a statement, other than by the rowid.

use super::{ColumnInfo, Decided, EditSql, Exactness, Inexact, Mark, Offer, Scope, Value, WhileOpen, key_now, there};
use crate::driver::structure::{RelationKind, StructureColumn};
use crate::driver::{StorageClass, ValueKind};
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

/// The most bytes of a value, as shown, in one condition.
const PIECE: usize = 32 * 1024;

/// The most pieces of one value compared: of a longer one the first, the last and those between at equal
/// distances. Each is a statement that reads the value again.
const MOST: usize = 64;

/// The pieces of `most` units at most a value of `len` is compared in, each as where it starts and its length.
fn pieces(len: usize, most: usize) -> impl Iterator<Item = (usize, usize)> {
    let n = len.div_ceil(most).min(MOST);
    let last = len.saturating_sub(most);
    let all = len <= n * most;
    (0..n).map(move |i| {
        let from = if all { i * most } else { last / (n - 1).max(1) * i };
        let from = if !all && i + 1 == n { last } else { from };
        (from, most.min(len - from))
    })
}

/// The conditions of a long value of class `class` shown as bytes, `v` (`0x…`): `bytes` is column `col` as a
/// blob.
fn in_bytes(col: &str, class: &str, bytes: &str, v: &str) -> Option<Vec<String>> {
    let digits = v.strip_prefix("0x")?;
    let len = digits.len() / 2;
    let whole = format!("typeof({col}) = '{class}' AND length({bytes}) = {len}");
    let piece = |(from, n)| format!("substr({bytes}, {}, {n}) = X'{}'", from + 1, &digits[from * 2..(from + n) * 2]);
    Some(std::iter::once(whole).chain(pieces(len, PIECE / 2).map(piece)).collect())
}

/// The bytes a file may hold for text that is not UTF-8, shown as `v` (`0x…`), as blob literals: those
/// shown, and in a UTF-16 file (whose text the library gives as UTF-8) half a surrogate pair at the end,
/// in either byte order: the statement does not know the file's encoding.
fn stored(v: &str) -> Option<Vec<String>> {
    let digits = v.strip_prefix("0x")?;
    let bytes: Vec<u8> = (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok())
        .collect::<Option<_>>()?;
    let blob = |b: &[u8]| format!("X'{}'", b.iter().map(|b| format!("{b:02X}")).collect::<String>());
    let mut out = vec![blob(&bytes)];
    if let Some((head, &[0xED, b @ 0xA0..=0xBF, c @ 0x80..=0xBF])) = bytes.split_last_chunk::<3>()
        && let Ok(head) = std::str::from_utf8(head)
    {
        let half = 0xD000 | u16::from(b & 0x3F) << 6 | u16::from(c & 0x3F);
        let units: Vec<u16> = head.encode_utf16().chain([half]).collect();
        out.push(blob(&units.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>()));
        out.push(blob(&units.iter().flat_map(|u| u.to_be_bytes()).collect::<Vec<u8>>()));
    }
    Some(out)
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

    /// A trigger reads nothing of a session but the tables it is made on, and a temporary one is gone with its session:
    /// it is among the table's definition. Which file it is, its driver says, and how often the schema changed in it
    /// (of `schema`): nothing else tells a table from one made again with the same text.
    fn place(&self, t: &TableRef, _alone: bool) -> Vec<String> {
        let (schema, name) = (D.force_quote_ident(&t.schema), D.quote_literal(&t.name));
        let of_schema = D.quote_literal(&t.schema);
        let of = format!("lower(tbl_name) = lower({name})");
        let all = "group_concat(type || ' ' || name || ' ' || ifnull(sql, ''), ';')";
        let in_order = "ORDER BY type, name";
        let mut text = format!(
            "SELECT 'schema' AS name, {of_schema} AS value \
             UNION ALL SELECT 'table', (SELECT sql FROM {schema}.sqlite_master WHERE type = 'table' AND {of}) \
             UNION ALL SELECT 'definition', (SELECT {all} FROM (SELECT * FROM {schema}.sqlite_master WHERE {of} {in_order})) \
             UNION ALL SELECT 'temporary triggers', \
             (SELECT {all} FROM (SELECT * FROM temp.sqlite_master WHERE type = 'trigger' AND {of} {in_order}))"
        );
        for setting in ["foreign_keys", "ignore_check_constraints", "recursive_triggers", "legacy_alter_table"] {
            text.push_str(&format!(" UNION ALL SELECT '{setting}', (SELECT {setting} FROM pragma_{setting})"));
        }
        if t.schema.eq_ignore_ascii_case("temp") {
            text.push_str(" UNION ALL SELECT '?temporary', NULL");
        }
        vec![text]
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

    /// The value's class (`typeof`) and the value as that class writes it: a blob and the text that spells
    /// it are two values, as are the integer `1` and the text `'1'`. A real is written as the shortest
    /// text that reads back as it. Text that is not UTF-8 has no literal: its bytes are compared, as a
    /// file stores them ([`stored`]). A long value is compared by its length and in [`pieces`].
    fn eq_class(&self, c: &TableColumn, v: Option<&str>, class: Option<StorageClass>) -> Vec<String> {
        let col = self.column(&c.column.name);
        let Some(v) = v else { return vec![format!("{col} IS NULL")] };
        let literal = |class, v: &str| D.engine().spec().values.class_literal(class, v);
        let bytes = format!("CAST({col} AS BLOB)");
        let same = || -> Option<Vec<String>> {
            Some(match class? {
                StorageClass::Integer => vec![format!("typeof({col}) = 'integer' AND {col} = {}", literal(class?, v)?)],
                StorageClass::Real => vec![format!("typeof({col}) = 'real' AND {col} = {}", literal(class?, v)?)],
                StorageClass::Blob if v.len() <= PIECE => {
                    vec![format!("typeof({col}) = 'blob' AND {col} = {}", literal(class?, v)?)]
                }
                StorageClass::Text if v.len() <= PIECE => {
                    vec![format!("typeof({col}) = 'text' AND {col} = {} COLLATE BINARY", literal(class?, v)?)]
                }
                StorageClass::Blob => in_bytes(&col, "blob", &col, v)?,
                // `length` and `substr` read a text up to a NUL.
                StorageClass::Text => {
                    let read = &v[..v.find('\0').unwrap_or(v.len())];
                    // Where each character starts; of ASCII alone that is its place.
                    let ends: Option<Vec<usize>> =
                        (!read.is_ascii()).then(|| read.char_indices().map(|(i, _)| i).chain([read.len()]).collect());
                    let at = |i: usize| ends.as_ref().map_or(i, |ends| ends[i]);
                    let chars = ends.as_ref().map_or(read.len(), |ends| ends.len() - 1);
                    let piece = |(from, n): (usize, usize)| {
                        let text = literal(StorageClass::Text, &read[at(from)..at(from + n)])?;
                        Some(format!("substr({col}, {}, {n}) = {text} COLLATE BINARY", from + 1))
                    };
                    let whole = format!("typeof({col}) = 'text' AND length({col}) = {chars}");
                    // A character is at most four bytes.
                    let pieces = pieces(chars, PIECE / 4).map(piece);
                    std::iter::once(Some(whole)).chain(pieces).collect::<Option<_>>()?
                }
                StorageClass::TextNotUtf8 => match stored(v)? {
                    one if one.len() == 1 && v.len() > PIECE => in_bytes(&col, "text", &bytes, v)?,
                    all if v.len() > PIECE => {
                        // `X'…'`: two digits a byte.
                        let lengths: Vec<String> = all.iter().map(|b| ((b.len() - 3) / 2).to_string()).collect();
                        vec![format!("typeof({col}) = 'text' AND length({bytes}) IN ({})", lengths.join(", "))]
                    }
                    all => vec![format!("typeof({col}) = 'text' AND {bytes} IN ({})", all.join(", "))],
                },
            })
        };
        same().unwrap_or_default()
    }

    /// Of a long value: more than [`MOST`] pieces, text after a NUL, and text that is not UTF-8 and may be stored
    /// as one of several, of which the length alone is compared.
    fn in_part(&self, v: &str, class: StorageClass) -> bool {
        let bytes = || v.len() / 2 - 1 > MOST * (PIECE / 2);
        v.len() > PIECE
            && match class {
                StorageClass::Integer | StorageClass::Real => false,
                StorageClass::Blob => bytes(),
                StorageClass::Text => v.contains('\0') || v.chars().count() > MOST * (PIECE / 4),
                StorageClass::TextNotUtf8 => bytes() || stored(v).is_none_or(|all| all.len() > 1),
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
