//! Values and column types as the protocol carries them. SQLite types values, not columns: a
//! column's declared type gives its kind by the library's affinity rules, and each value is
//! written by its own storage class, never lossily.

use datarig_core::driver::{Cell, CellKind, CellRule, ColumnMeta, ColumnOrigin, StorageClass, ValueKind};
use rusqlite::types::ValueRef;
use rusqlite::{Row, Statement};

/// The columns of a prepared statement that returns rows: each one's declared type as the
/// table's definition writes it (none for an expression), the kind it gives, and the column of
/// a table it is, as the library says (none for an expression; a view's column is its table's:
/// the edits refuse a result whose statement does not read that table).
pub(crate) fn columns(stmt: &Statement<'_>) -> Vec<ColumnMeta> {
    stmt.columns()
        .zip(stmt.columns_with_metadata())
        .map(|(c, m)| {
            let declared = c.decl_type().unwrap_or("").to_string();
            let kind = kind_of(&declared);
            let origin = match (m.database_name(), m.table_name(), m.origin_name()) {
                (Some(schema), Some(table), Some(column)) => Some(ColumnOrigin::Named {
                    schema: schema.to_string(),
                    table: table.to_string(),
                    column: column.to_string(),
                }),
                _ => None,
            };
            let cells = cells_of(&declared);
            ColumnMeta { cells, ..ColumnMeta::new(c.name().to_string(), declared, kind, origin) }
        })
        .collect()
}

/// How the values of a column declared `declared` are told apart in the grid: each by its own
/// storage class, since a column holds values of any class whatever it is declared. The
/// declaration says only what its text and its integers stand for, by how it starts (never by
/// a word within it, which `RUNTIME` and `UPDATED` have too): text of a column declared a date
/// or a time (`DATE`, `DATETIME`, `TIME`, `TIMESTAMP`) is one (SQLite has no type for them),
/// text of one declared `JSON` or `UUID` is structured, and `0` and `1` in one declared `BOOL`
/// or `BOOLEAN` are booleans.
pub(crate) fn cells_of(declared: &str) -> CellRule {
    let t = declared.to_ascii_uppercase();
    let t = t.trim_start();
    let text = if t.starts_with("DATE") || t.starts_with("TIME") {
        CellKind::Date
    } else if t.starts_with("JSON") || t.starts_with("UUID") {
        CellKind::Structured
    } else {
        CellKind::Plain
    };
    CellRule::ByClass { text, flag: t.starts_with("BOOL") }
}

/// The kind a declared type gives, by the library's five affinity rules, in their order: `INT`
/// (integer), `CHAR`, `CLOB` or `TEXT` (text), `BLOB` (bytes), `REAL`, `FLOA` or `DOUB`
/// (float). No declared type (an expression, a column declared without one) and the numeric
/// affinity (`NUMERIC`, `DECIMAL`, `BOOLEAN`, `DATE`, ...) hold values of any storage class,
/// so they are [`ValueKind::Other`]: their cells are shown as the library stores each one.
pub(crate) fn kind_of(declared: &str) -> ValueKind {
    let t = declared.to_ascii_uppercase();
    if t.is_empty() {
        ValueKind::Other
    } else if t.contains("INT") {
        ValueKind::Integer
    } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
        ValueKind::Text
    } else if t.contains("BLOB") {
        ValueKind::Bytes
    } else if t.contains("REAL") || t.contains("FLOA") || t.contains("DOUB") {
        ValueKind::Float
    } else {
        ValueKind::Other
    }
}

/// The `width` cells of a row.
pub(crate) fn cells(row: &Row<'_>, width: usize) -> Vec<Cell> {
    classed(row, width).0
}

/// A row as read: its cells, and the storage class of each value its shown form does not say,
/// by column ([`StorageClass::of_shown`]).
pub(crate) type Classed = (Vec<Cell>, Vec<(usize, StorageClass)>);

/// The `width` cells of a row, and the class of each value whose form does not say it: text
/// spelling a blob, a number or an infinity, and text that is not UTF-8 (shown as bytes are).
pub(crate) fn classed(row: &Row<'_>, width: usize) -> Classed {
    let mut unsaid = Vec::new();
    let cells = (0..width)
        .map(|i| {
            let value = row.get_ref(i).ok()?;
            let shown = cell(value)?;
            let class = class(value)?;
            if StorageClass::of_shown(&shown) != class {
                unsaid.push((i, class));
            }
            Some(shown)
        })
        .collect();
    (cells, unsaid)
}

/// The storage class of one value; `None` for NULL.
pub(crate) fn class(value: ValueRef<'_>) -> Option<StorageClass> {
    Some(match value {
        ValueRef::Null => return None,
        ValueRef::Integer(_) => StorageClass::Integer,
        ValueRef::Real(_) => StorageClass::Real,
        ValueRef::Text(t) if std::str::from_utf8(t).is_err() => StorageClass::TextNotUtf8,
        ValueRef::Text(_) => StorageClass::Text,
        ValueRef::Blob(_) => StorageClass::Blob,
    })
}

/// One value, by its storage class: `None` for NULL, an integer in decimal, a real as the
/// shortest text that reads back as the same double, text as it is, and bytes (a blob, or text
/// that is not valid UTF-8) as the engine shows bytes (`0x` and hexadecimal digits).
pub(crate) fn cell(value: ValueRef<'_>) -> Cell {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(f) => Some(real(f)),
        ValueRef::Text(t) => Some(std::str::from_utf8(t).map_or_else(|_| bytes(t), str::to_string)),
        ValueRef::Blob(b) => Some(bytes(b)),
    }
}

/// A double as the shortest text that reads back as it (Rust's `{:?}`, which keeps the point of
/// a whole number, `1.0`, and writes an exponent for the very large and small, `1e300`); the
/// infinities as the library writes them (it stores no NaN).
fn real(f: f64) -> String {
    match f {
        f64::INFINITY => "Inf".to_string(),
        f64::NEG_INFINITY => "-Inf".to_string(),
        f => format!("{f:?}"),
    }
}

fn bytes(b: &[u8]) -> String {
    crate::engine::spec().values.bytes_shown(b)
}

#[cfg(test)]
mod tests;
