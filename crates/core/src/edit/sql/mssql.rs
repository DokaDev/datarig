//! SQL Server's edits.
//!
//! A value is written as the copy as SQL writes it (`export::sql_value`): a number bare, a `bit`
//! as `1` or `0`, bytes as `0x…`, anything else as a Unicode string (`N'…'`) the server converts
//! to the column's type. A date and time is written with a `T` between them (ISO 8601), which
//! every `DATEFORMAT` and language reads the same (`2026-01-02 10:00:00` is the 1st of February
//! to a `datetime` under `DATEFORMAT ydm`), and a date alone as a typed literal
//! (`CAST(N'2026-01-02' AS date)`), which every setting reads the same in a column of any type.
//!
//! A row is compared with `=` (which an index serves), NULL with `IS NULL`. Text is also compared
//! under a binary collation, code point by code point (a `_CI` collation matches `'A'` for
//! `'a'`), and by its length in UTF-16 bytes, since `=` pads the shorter text with spaces under
//! every collation (`'a' = 'a '`); bytes by their length too. A `char` or `varchar` value is
//! made Unicode (`nvarchar`) before the binary collation applies: `COLLATE` on a value of a code
//! page converts it to the collation's own page (1252), where every character outside it turns
//! to `?` and no row matches. A `datetimeoffset` compares as the
//! instant it is (`10:00+01:00` is `09:00+00:00`), a float may round, and a CLR type
//! (`geography`, `hierarchyid`) or a `sql_variant` is shown in a form of its own: none of them
//! finds a row, and the last two are not written.
//!
//! Each row is checked first, in the Apply's transaction, with a read that takes an update lock
//! on it held to the transaction's end (`WITH (UPDLOCK, ROWLOCK)`); the driver runs the Apply
//! with `LOCK_TIMEOUT 0`, so a row another session holds fails it at once. A table with a trigger is refused: the
//! server's count of a write would hold the counts of the trigger's statements. One made after the
//! table's structure was read is found by a read of its triggers in the Apply's transaction, once a
//! lock of the Apply's holds the table ([`EditSql::triggers`]): making, changing or dropping a
//! trigger waits for it to end. One of several
//! rows the same in every column is not written (`UPDATE TOP (1)` does not start as the planner
//! reads a write).

use super::{ColumnInfo, Decided, EditSql, Exactness, Inexact, Mark, Offer, Scope, Value, WhileOpen};
use crate::driver::ValueKind;
use crate::driver::structure::{RelationKind, StructureColumn};
use crate::edit::plan::Where;
use crate::edit::target::{TableColumn, TableRef};
use crate::export::{Kind, iso_date_time, sql_value};
use crate::sql::dialect::{Dialect, Language};

const D: Dialect = Dialect::Mssql;

/// The binary collation text is compared under: code point by code point, on every version.
const BINARY: &str = "Latin1_General_100_BIN2";

/// The hint after the table a check reads: an update lock on each row it reads, held to the
/// transaction's end, and row locks only.
const HINT: &str = " WITH (UPDLOCK, ROWLOCK)";

pub struct Mssql;

/// The types of a key that is asked for, beside texts ([`EditSql::asks_for`]).
const ASKED: &[&str] = &[
    "tinyint",
    "smallint",
    "int",
    "bigint",
    "bit",
    "decimal",
    "numeric",
    "money",
    "smallmoney",
    "date",
    "time",
    "datetime2",
    "datetime",
    "smalldatetime",
    "uniqueidentifier",
    "binary",
    "varbinary",
];

/// Column types (as the catalogue names them, without their length) whose values, as the
/// result shows them, compare equal only to themselves.
const EXACT: &[&str] = &[
    "tinyint",
    "smallint",
    "int",
    "bigint",
    "bit",
    "decimal",
    "numeric",
    "money",
    "smallmoney",
    "date",
    "time",
    "datetime2",
    "datetime",
    "smalldatetime",
    "uniqueidentifier",
    "binary",
    "varbinary",
    "timestamp",
];

/// Text types: compared under [`BINARY`] and by their length.
const TEXT: &[&str] = &["char", "varchar", "nchar", "nvarchar", "sysname"];

/// The catalogue's type of `c`, without its length, lower case (`nvarchar(50)` is `nvarchar`);
/// for a type of the user's, the type it is over, as the structure names it.
fn base(c: &TableColumn) -> String {
    base_of(c.column.base_type.as_deref().unwrap_or(&c.column.type_name))
}

fn base_of(ty: &str) -> String {
    ty.split('(').next().unwrap_or_default().trim().to_ascii_lowercase()
}

impl Mssql {
    /// Value `v` of column `c` as a literal of its kind, as a copy as SQL writes it: a date and
    /// time with a `T` ([`iso_date_time`]) and the minutes of its offset, a date alone typed (`CAST(N'…' AS date)`).
    fn literal(&self, c: &TableColumn, v: &str) -> String {
        let v = match c.kind {
            ValueKind::Timestamp => iso_date_time(v),
            // The server refuses an offset of hours alone (`+09`).
            ValueKind::TimestampTz => match v.len().checked_sub(3).map(|i| v.as_bytes()[i]) {
                Some(b'+' | b'-') if v.contains(':') => format!("{}:00", iso_date_time(v)).into(),
                _ => iso_date_time(v),
            },
            _ => v.into(),
        };
        sql_value(D, Kind::from(c.kind), Some(&v))
    }
}

/// [`EditSql::place`], `{name}` the table as a text.
const PLACE: &str = "\
WITH reach AS (\
SELECT OBJECT_ID({name}) AS id UNION ALL \
SELECT k.parent_object_id FROM reach JOIN sys.foreign_keys k ON k.referenced_object_id = reach.id \
AND k.parent_object_id <> reach.id AND (k.delete_referential_action <> 0 OR k.update_referential_action <> 0)\
) \
SELECT N'server' AS name, CONVERT(nvarchar(max), @@SERVERNAME) AS value \
UNION ALL SELECT N'database', (SELECT CONCAT(d.database_id, N' ', CONVERT(nvarchar(40), d.create_date, 126)) \
FROM sys.databases d WHERE d.database_id = DB_ID()) \
UNION ALL SELECT N'table', (SELECT CONCAT(o.object_id, N' ', CONVERT(nvarchar(40), o.create_date, 126)) \
FROM sys.objects o WHERE o.object_id = OBJECT_ID({name})) \
UNION ALL SELECT N'definition', (SELECT CONVERT(nvarchar(40), o.modify_date, 126) \
FROM sys.objects o WHERE o.object_id = OBJECT_ID({name})) \
UNION ALL SELECT N'login', CONCAT(ORIGINAL_LOGIN(), N' ', SUSER_SNAME()) \
UNION ALL SELECT N'user', USER_NAME() \
UNION ALL SELECT N'CONTEXT_INFO', CONVERT(nvarchar(300), CONTEXT_INFO(), 1) \
UNION ALL SELECT N'@@OPTIONS', CONVERT(nvarchar(20), @@OPTIONS & ~16898) \
UNION ALL SELECT v.name, v.value FROM sys.dm_exec_sessions s CROSS APPLY (VALUES \
(N'LANGUAGE', CONVERT(nvarchar(max), s.language)), (N'DATEFORMAT', s.date_format), \
(N'DATEFIRST', CONVERT(nvarchar(20), s.date_first)), (N'TEXTSIZE', CONVERT(nvarchar(20), s.text_size))\
) v (name, value) WHERE s.session_id = @@SPID \
UNION ALL SELECT N'?temporary', NULL WHERE PARSENAME({name}, 1) LIKE N'#%' \
UNION ALL SELECT N'?row_security', NULL WHERE EXISTS (SELECT 1 FROM sys.security_predicates p \
WHERE p.target_object_id = OBJECT_ID({name})) \
UNION ALL SELECT N'?trigger', NULL WHERE {alone} OR EXISTS (SELECT 1 FROM reach \
JOIN sys.triggers g ON g.parent_id = reach.id) \
UNION ALL SELECT N'?default', NULL WHERE EXISTS (SELECT 1 FROM sys.default_constraints c \
WHERE (c.parent_object_id = OBJECT_ID({name}) OR c.parent_object_id IN (SELECT k.parent_object_id FROM reach \
JOIN sys.foreign_keys k ON k.referenced_object_id = reach.id \
AND 3 IN (k.delete_referential_action, k.update_referential_action))) AND (c.definition IS NULL \
OR LOWER(c.definition) LIKE N'%session_context%' OR c.definition LIKE N'%].[[]%'))";

impl EditSql for Mssql {
    fn offers(&self) -> &'static [Offer] {
        &[Offer::Primary, Offer::Unique, Offer::Values]
    }

    fn edit_format(&self) -> crate::driver::EditFormat {
        crate::driver::EditFormat::Mssql
    }

    /// The types of [`EXACT`] and [`TEXT`] (`binary`, `varbinary` and `timestamp`, the
    /// `rowversion`, as their bytes); a value the result reads as a CLR type (the wire's UDT: no
    /// type name) or a `sql_variant` is [`Inexact::Opaque`]; floats, `xml`, `json`, `vector`, `datetimeoffset`,
    /// `text`, `ntext`, `image` (which `=` does not take) and any other type (a type of the
    /// user's) are not.
    fn exactness(&self, c: &ColumnInfo) -> Exactness {
        let clr = c.kind == ValueKind::Bytes && c.result_type.is_empty();
        if clr || c.result_type == "sql_variant" {
            return Exactness::Inexact(Inexact::Opaque);
        }
        let base = base_of(&c.column.type_name);
        if EXACT.contains(&base.as_str()) || TEXT.contains(&base.as_str()) {
            return Exactness::Exact;
        }
        let inexact = match base.as_str() {
            "float" | "real" => Inexact::Approximate,
            "xml" | "json" => Inexact::Document,
            "vector" => Inexact::InPart,
            "geography" | "geometry" => Inexact::Geometry,
            _ => Inexact::Unknown,
        };
        Exactness::Inexact(inexact)
    }

    fn language(&self) -> Language {
        Language::Sql(D)
    }

    /// Yes: see the module docs.
    fn refuses_triggers(&self) -> bool {
        true
    }

    /// A row for each trigger of the table (on or off, `INSTEAD OF` or `AFTER`) and one when the
    /// name reaches no table the session may see (`OBJECT_ID` is NULL then).
    /// `@@OPTIONS` without the three that an Apply sets for itself. `SESSION_CONTEXT` can't be listed: a table that may
    /// use it is told apart. Who may not see a default's text is not told what it uses.
    fn place(&self, t: &TableRef, alone: bool) -> Vec<String> {
        let name = D.quote_literal(&self.table(t));
        vec![PLACE.replace("{name}", &name).replace("{alone}", if alone { "1 = 1" } else { "1 = 0" })]
    }

    fn triggers(&self, t: &TableRef) -> Option<String> {
        let name = D.quote_literal(&self.table(t));
        Some(format!(
            "SELECT 1 FROM sys.triggers WHERE parent_id = OBJECT_ID({name}) UNION ALL SELECT 1 WHERE OBJECT_ID({name}) IS NULL"
        ))
    }

    fn table(&self, t: &TableRef) -> String {
        format!("{}.{}", D.force_quote_ident(&t.schema), D.force_quote_ident(&t.name))
    }

    fn column(&self, name: &str) -> String {
        D.force_quote_ident(name)
    }

    fn value(&self, c: &TableColumn, v: &Value) -> String {
        match v {
            Value::Text(s) => self.literal(c, s),
            Value::Null => "NULL".into(),
            Value::Default => "DEFAULT".into(),
        }
    }

    /// `col = value`, which an index serves (and matches a superset); for text also under
    /// [`BINARY`] (a `char` or `varchar` value as `nvarchar` first, see the module docs) and by
    /// its length in UTF-16 bytes, for bytes by their length; `col IS NULL`. A type of the
    /// user's compares as the type it is over.
    fn eq_exact(&self, c: &TableColumn, v: Option<&str>) -> String {
        let col = self.column(&c.column.name);
        let Some(v) = v else { return format!("{col} IS NULL") };
        let lit = self.literal(c, v);
        let base = base(c);
        if TEXT.contains(&base.as_str()) {
            let wide = format!("CAST({col} AS nvarchar(max))");
            let binary = if matches!(base.as_str(), "char" | "varchar") { &wide } else { &col };
            return format!(
                "{col} = {lit} AND {binary} COLLATE {BINARY} = {lit} \
                 AND DATALENGTH({wide}) = DATALENGTH({lit})"
            );
        }
        if matches!(base.as_str(), "binary" | "varbinary" | "timestamp") {
            return format!("{col} = {lit} AND DATALENGTH({col}) = DATALENGTH({lit})");
        }
        format!("{col} = {lit}")
    }

    fn reads_again(&self) -> bool {
        true
    }

    fn count(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT COUNT_BIG(*) FROM {} WHERE {}", self.table(t), w.as_str())
    }

    /// The rows, each locked for an update to the transaction's end ([`HINT`]).
    fn check(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT 1 FROM {}{HINT} WHERE {}", self.table(t), w.as_str())
    }

    fn check_hint(&self) -> &'static str {
        HINT
    }

    /// `WHERE 1 = 0`: there is no boolean literal.
    fn columns(&self, t: &TableRef) -> String {
        format!("SELECT * FROM {} WHERE 1 = 0", self.table(t))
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

    fn insert_rows(&self, t: &TableRef, columns: &[&TableColumn], back: &[&TableColumn]) -> Option<(String, String)> {
        super::plain_rows(self, t, columns, back)
    }

    /// The server makes the values a column has in the rows of a list one type, which is that of the numbers written
    /// bare: `N'+0.25'` beside `1.5` is rounded to `0.3`. So a number is made one of the column's type first, but for
    /// one of digits alone that the column's own type has the places for: such ones have a type together that holds
    /// each of them. (Made so for all of them, the rows take twice the time.)
    fn among_rows(&self, c: &TableColumn, value: String) -> String {
        let ty = c.column.checked_type();
        let places = match base(c).as_str() {
            "tinyint" | "smallint" | "int" | "bigint" => Some(0),
            "money" | "smallmoney" => Some(4),
            "decimal" | "numeric" => {
                let scale = ty.split_once(',').and_then(|(_, s)| s.trim_end_matches(')').trim().parse().ok());
                Some(scale.unwrap_or(0))
            }
            // Beside a longer one an approximate number would be rounded as a decimal one.
            "float" | "real" => None,
            _ => return value,
        };
        let (whole, part) = value.split_once('.').unwrap_or((&value, ""));
        let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
        let plain = digits(whole.strip_prefix('-').unwrap_or(whole)) && digits(part);
        if ["NULL", "DEFAULT"].contains(&value.as_str()) || (plain && places.is_some_and(|n: usize| part.len() <= n)) {
            value
        } else {
            format!("CAST({value} AS {ty})")
        }
    }

    /// Measured: 1,000, the most the server takes (error 10738), go in at a third of the speed.
    fn most_rows(&self) -> usize {
        100
    }

    fn while_open(&self) -> WhileOpen {
        WhileOpen::TableReads
    }

    /// `real = 1E-3` compares doubles, and the column's is not that one. A text of a code page compared with a
    /// Unicode one is compared by the rules for Unicode, which for a `SQL_…` collation are others than its
    /// index has (`N'ß' = 'ss'`): so the value is made one of the column's type, in its collation's code page.
    fn found_by(&self, c: &TableColumn, value: &str) -> Option<String> {
        let col = self.column(&c.column.name);
        match base(c).as_str() {
            "real" | "sql_variant" => None,
            "char" | "varchar" => {
                let collation = c.column.collation.as_ref().map_or("DATABASE_DEFAULT", |c| c.name.as_str());
                Some(format!("{col} = CAST({value} COLLATE {collation} AS {})", c.column.checked_type()))
            }
            _ => Some(format!("{col} = {value}")),
        }
    }

    fn asks_for(&self, c: &TableColumn) -> bool {
        let base = base(c);
        let text = ["char", "varchar", "nchar", "nvarchar"].contains(&base.as_str());
        !c.column.unpadded && if text { c.column.collation.is_some() } else { ASKED.contains(&base.as_str()) }
    }

    /// A list of values: an `EXISTS` for each of a thousand rows takes seconds, or more stack than the server has. A
    /// column of the list is of one type for all its rows, which would round some of them, so each value is made one of
    /// the table's column first, as [`EditSql::found_by`] does. The hint reads no row that is not committed, whatever
    /// the session's isolation level.
    fn ask(
        &self,
        t: &TableRef,
        _: RelationKind,
        columns: &[&TableColumn],
        rows: &[Vec<String>],
    ) -> Option<Vec<String>> {
        let value = |(c, v): (&&TableColumn, &String)| {
            let ty = c.column.checked_type();
            match &c.column.collation {
                Some(k) => format!("CAST({v} COLLATE {0} AS {ty}) COLLATE {0}", k.name),
                None => format!("CAST({v} AS {ty})"),
            }
        };
        let row = |(i, r): (usize, &Vec<String>)| {
            super::askable(self, columns, r)
                .then(|| format!("({i}, {})", columns.iter().zip(r).map(value).collect::<Vec<_>>().join(", ")))
        };
        let rows: Option<Vec<String>> = rows.iter().enumerate().map(row).collect();
        let names: Vec<String> = (0..columns.len()).map(|i| format!("k{i}")).collect();
        let key: Vec<String> =
            columns.iter().zip(&names).map(|(c, k)| format!("t.{} = v.{k}", self.column(&c.column.name))).collect();
        Some(vec![format!(
            "SELECT v.n, CASE WHEN EXISTS (SELECT 1 FROM {} AS t WITH (READCOMMITTEDLOCK) WHERE {}) THEN 1 ELSE 0 END \
             FROM (VALUES {}) AS v(n, {})",
            self.table(t),
            key.join(" AND "),
            rows?.join(", "),
            names.join(", ")
        )])
    }

    /// The hint makes the read wait also where the database reads row versions.
    fn decided(&self, t: &TableRef, key: Option<&str>, _: Option<&Mark>) -> (Option<String>, Decided) {
        let all = format!("SELECT COUNT_BIG(*) FROM {} WITH (READCOMMITTEDLOCK)", self.table(t));
        match key {
            Some(key) => (Some(format!("{all} WHERE {key}")), Decided::Waits),
            None => (Some(all), Decided::WaitsOnly),
        }
    }

    fn number_after(&self, _: &TableRef, _: &StructureColumn) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests;
