//! PostgreSQL's edits.
//!
//! A value is written as a string literal the server reads as the column's type (`'5'`, `'t'`,
//! `'2026-11-03'`, `'\x0102'`), in the form the result showed it, so it is the value read
//! back; one holding a backslash is an escape string (`E'…'`), which reads the same whatever
//! `standard_conforming_strings` is. A row is compared with `=` (`IS NULL` for NULL), which an
//! index serves; a text column whose collation is not deterministic is also compared under
//! `"C"`, byte for byte. Operators, functions and collations are named with their schema: a
//! `search_path` of the user's may list its own `=` first, and a row must never be found by it
//! (only columns of built-in types and enums are compared, whose `=` is `pg_catalog`'s).
//! Statements change the rows they find and give them back (`RETURNING *`); one of several rows
//! the same in every column is picked by its physical place, `(tableoid, ctid)`, which holds
//! across partitions and inheritance.

use super::{ColumnInfo, Decided, EditSql, Exactness, Inexact, Mark, Offer, Scope, Value, WhileOpen, key_now, there};
use crate::driver::structure::{ColumnFill, RelationKind, StructureColumn};
use crate::edit::plan::Where;
use crate::edit::target::{TableColumn, TableRef};
use crate::sql::dialect::{Dialect, Language};

const D: Dialect = Dialect::Postgres;

/// `=`, whatever the session's `search_path` lists first.
const EQ: &str = "OPERATOR(pg_catalog.=)";

pub struct Postgres;

/// Column types whose values, as the result shows them, compare equal only to themselves: the
/// type as `format_type` names it, without its modifier (`character varying(20)`).
const EXACT: &[&str] = &[
    "smallint",
    "integer",
    "bigint",
    "oid",
    "boolean",
    "text",
    "character varying",
    "character",
    "\"char\"",
    "name",
    "uuid",
    "date",
    "time without time zone",
    "timestamp without time zone",
    "timestamp with time zone",
    "bytea",
    "bit",
    "bit varying",
];

/// The types of a key that is asked for ([`EditSql::asks_for`]), named as in [`EXACT`]. Not among them: an `oid` (it
/// reads `070` as another number), a type whose text a setting of the session decides, an approximate number.
const ASKED: &[&str] = &[
    "smallint",
    "integer",
    "bigint",
    "numeric",
    "boolean",
    "text",
    "character varying",
    "character",
    "uuid",
    "date",
    "time without time zone",
    "timestamp without time zone",
    "bytea",
];

/// How many rows one statement asks for.
const ASKED_AT_ONCE: usize = 100;

/// Type `ty` without its modifier, wherever it is (`timestamp(3) without time zone`).
fn unmodified(ty: &str) -> String {
    let base = match (ty.find('('), ty.find(')')) {
        (Some(a), Some(b)) if a < b => format!("{}{}", &ty[..a], &ty[b + 1..]),
        _ => ty.to_string(),
    };
    base.trim().to_string()
}

impl Postgres {
    /// `w`, or the one row it picks among several the same.
    fn scoped(&self, t: &TableRef, w: &Where, scope: Scope) -> String {
        match scope {
            Scope::All => format!("WHERE {}", w.as_str()),
            Scope::One => format!(
                "WHERE (tableoid, ctid) OPERATOR(pg_catalog.=) (SELECT tableoid, ctid FROM {} WHERE {} LIMIT 1)",
                self.table(t),
                w.as_str()
            ),
        }
    }
}

/// [`EditSql::place`], `{name}` the table as a text and `{server}` what tells the server from others. `written`: the
/// tables whose rows a change writes, with the defaults of their columns (`whole`: a `SET DEFAULT`), or only the
/// columns that are generated.
const PLACE: &str = "\
WITH RECURSIVE t AS (\
SELECT c.oid, c.relpersistence, c.relrowsecurity FROM pg_catalog.pg_class c \
WHERE c.oid = pg_catalog.to_regclass({name})\
), reach(id) AS (\
SELECT t.oid FROM t UNION \
SELECT k.conrelid FROM reach JOIN pg_catalog.pg_constraint k ON k.confrelid = reach.id AND k.contype = 'f' \
AND (k.confdeltype IN ('c', 'n', 'd') OR k.confupdtype IN ('c', 'n', 'd'))\
), written(id, whole) AS (\
SELECT t.oid, true FROM t UNION \
SELECT k.conrelid, k.confdeltype = 'd' OR k.confupdtype = 'd' FROM reach \
JOIN pg_catalog.pg_constraint k ON k.confrelid = reach.id AND k.contype = 'f' \
AND (k.confdeltype IN ('n', 'd') OR k.confupdtype IN ('c', 'n', 'd'))\
), defaults AS (\
SELECT 'pg_catalog.pg_attrdef'::pg_catalog.regclass AS class, f.oid, f.adrelid, f.adnum, \
pg_catalog.pg_get_expr(f.adbin, f.adrelid) AS text \
FROM written w JOIN pg_catalog.pg_attrdef f ON f.adrelid = w.id \
JOIN pg_catalog.pg_attribute a ON a.attrelid = f.adrelid AND a.attnum = f.adnum \
WHERE w.whole OR COALESCE(pg_catalog.to_jsonb(a) ->> 'attgenerated', '') <> '' \
UNION SELECT 'pg_catalog.pg_type'::pg_catalog.regclass, y.oid, a.attrelid, a.attnum, y.typdefault \
FROM written w JOIN pg_catalog.pg_attribute a ON a.attrelid = w.id AND w.whole AND a.attnum > 0 \
AND NOT a.attisdropped AND NOT a.atthasdef \
JOIN pg_catalog.pg_type y ON y.oid = a.atttypid AND y.typtype = 'd' AND y.typdefault IS NOT NULL\
) \
SELECT 'server' AS name, {server} AS value \
UNION ALL SELECT 'standby', pg_catalog.pg_is_in_recovery()::text \
UNION ALL SELECT 'database', (SELECT d.oid::text FROM pg_catalog.pg_database d \
WHERE d.datname = pg_catalog.current_database()) \
UNION ALL SELECT 'table', (SELECT t.oid::text FROM t) \
UNION ALL SELECT 'columns', (SELECT pg_catalog.md5(pg_catalog.string_agg(pg_catalog.concat_ws('|', a.attnum, \
a.attname, a.atttypid, a.atttypmod, a.attnotnull, a.attcollation, pg_catalog.to_jsonb(a) ->> 'attidentity', \
pg_catalog.to_jsonb(a) ->> 'attgenerated', f.text), ',' ORDER BY a.attnum)) \
FROM t JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum > 0 AND NOT a.attisdropped \
LEFT JOIN defaults f ON f.adrelid = t.oid AND f.adnum = a.attnum) \
UNION ALL SELECT 'constraints', (SELECT pg_catalog.md5(pg_catalog.string_agg(pg_catalog.concat(k.conname, ' ', \
pg_catalog.pg_get_constraintdef(k.oid)), ',' ORDER BY k.conname)) \
FROM t JOIN pg_catalog.pg_constraint k ON k.conrelid = t.oid) \
UNION ALL SELECT 'current_user', current_user::text \
UNION ALL SELECT 'session_user', session_user::text \
UNION ALL SELECT s.name::text, s.setting::text FROM pg_catalog.pg_settings s WHERE pg_catalog.lower(s.name) IN \
('bytea_output', 'client_encoding', 'datestyle', 'extra_float_digits', 'intervalstyle', 'lc_monetary', \
'row_security', 'search_path', 'session_replication_role', 'standard_conforming_strings', 'timezone', 'xmloption') \
UNION ALL SELECT '?temporary', NULL FROM t WHERE t.relpersistence = 't' \
UNION ALL SELECT '?row_security', NULL FROM t WHERE t.relrowsecurity \
UNION ALL SELECT '?trigger', NULL WHERE {alone} OR EXISTS (SELECT 1 FROM reach \
JOIN pg_catalog.pg_trigger g ON g.tgrelid = reach.id AND NOT g.tgisinternal) \
UNION ALL SELECT '?default', NULL WHERE EXISTS (SELECT 1 FROM defaults f WHERE f.text LIKE '%current_setting%' \
OR EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid = f.class \
AND d.objid = f.oid AND d.refclassid = 'pg_catalog.pg_proc'::pg_catalog.regclass))";

impl EditSql for Postgres {
    fn offers(&self) -> &'static [Offer] {
        &[Offer::Primary, Offer::Unique, Offer::Values]
    }

    fn edit_format(&self) -> crate::driver::EditFormat {
        crate::driver::EditFormat::Postgres
    }

    /// The types of [`EXACT`]; `numeric` only with a scale (every value has it, so `1.5` is not
    /// also `1.50`); an enum (its labels); arrays, floats, JSON, XML, intervals (`1 day` is
    /// `24 hours`), time zones of times, network addresses, geometry and every other type
    /// (domains, extension types like `citext`) are not.
    fn exactness(&self, c: &ColumnInfo) -> Exactness {
        let ty = c.column.type_name.as_str();
        let base = unmodified(ty);
        let base = base.as_str();
        if !c.column.enum_labels.is_empty() || EXACT.contains(&base) || (base == "numeric" && ty.contains(',')) {
            return Exactness::Exact;
        }
        let inexact = match base {
            "real" | "double precision" => Inexact::Approximate,
            "json" | "jsonb" | "xml" => Inexact::Document,
            "point" | "line" | "lseg" | "box" | "path" | "polygon" | "circle" => Inexact::Geometry,
            _ => Inexact::Unknown,
        };
        Exactness::Inexact(inexact)
    }

    fn language(&self) -> Language {
        Language::Sql(D)
    }

    /// No: a write's count is its own rows.
    fn refuses_triggers(&self) -> bool {
        false
    }

    /// With the system's identifier, which a copy made by replication has too (but it is a standby), or for who may
    /// not read it with the server's address. The user's own settings (`app.user`) can't be listed: a table with a
    /// trigger, row level security or a default that may use one is told apart.
    fn place(&self, t: &TableRef, alone: bool) -> Vec<String> {
        let name = D.quote_literal(&self.table(t));
        let servers = [
            "(SELECT s.system_identifier::text FROM pg_catalog.pg_control_system() s)",
            "pg_catalog.concat(pg_catalog.inet_server_addr(), ' ', pg_catalog.inet_server_port())",
        ];
        let alone = if alone { "true" } else { "false" };
        let of = |server: &str| PLACE.replace("{server}", server).replace("{name}", &name).replace("{alone}", alone);
        servers.map(of).into()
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

    fn value(&self, _: &TableColumn, v: &Value) -> String {
        match v {
            Value::Text(s) => D.quote_literal(s),
            Value::Null => "NULL".into(),
            Value::Default => "DEFAULT".into(),
        }
    }

    /// `col = '…'` (which an index serves), and for a collation that is not deterministic also
    /// `col COLLATE "C" = '…'` (byte for byte: the first matches a superset), each named with
    /// its schema; `col IS NULL`.
    fn eq_exact(&self, c: &TableColumn, v: Option<&str>) -> String {
        let col = self.column(&c.column.name);
        let Some(v) = v else { return format!("{col} IS NULL") };
        // A `name` of another collation than its own `"C"`: the literal as a `text`, whose collation
        // gives way to the column's (a `name`'s does not, and the server chooses neither).
        let named = c.column.type_name == "name" && c.column.collation.as_ref().is_some_and(|k| k.name != "C");
        let cast = if named { "::pg_catalog.text" } else { "" };
        let lit = format!("{}{cast}", D.quote_literal(v));
        if c.column.collation.as_ref().is_some_and(|k| !k.deterministic) {
            format!("{col} {EQ} {lit} AND {col} COLLATE pg_catalog.\"C\" {EQ} {lit}")
        } else {
            format!("{col} {EQ} {lit}")
        }
    }

    /// `IS NULL` is true for a composite value whose fields are all NULL too.
    fn is_null(&self, c: &TableColumn) -> String {
        match c.exact {
            Exactness::Exact => self.eq_exact(c, None),
            Exactness::Inexact(_) => format!("{} IS NOT DISTINCT FROM NULL", self.column(&c.column.name)),
        }
    }

    fn count(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT pg_catalog.count(*) FROM {} WHERE {}", self.table(t), w.as_str())
    }

    fn check(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT 1 FROM {} WHERE {} FOR UPDATE NOWAIT", self.table(t), w.as_str())
    }

    fn reads_again(&self) -> bool {
        true
    }

    /// None: the check locks its rows by a clause of its own, or the transaction does.
    fn check_hint(&self) -> &'static str {
        ""
    }

    /// `WHERE false`: no operator to resolve.
    fn columns(&self, t: &TableRef) -> String {
        format!("SELECT * FROM {} WHERE false", self.table(t))
    }

    fn update(&self, t: &TableRef, set: &[(&TableColumn, String)], w: &Where, scope: Scope) -> Option<String> {
        let set: Vec<String> = set.iter().map(|(c, v)| format!("{} = {v}", self.column(&c.column.name))).collect();
        Some(format!("UPDATE {} SET {} {} RETURNING *", self.table(t), set.join(", "), self.scoped(t, w, scope)))
    }

    fn delete(&self, t: &TableRef, w: &Where, scope: Scope) -> Option<String> {
        Some(format!("DELETE FROM {} {}", self.table(t), self.scoped(t, w, scope)))
    }

    fn tails(&self) -> &'static [&'static str] {
        &["", " RETURNING *", " LIMIT 1)", " LIMIT 1) RETURNING *"]
    }

    /// `RETURNING` the columns to read back, whose text is the server's only in a simple query's
    /// answer (`inet::text` adds a mask, `char(n)::text` drops the spaces).
    fn insert_rows(&self, t: &TableRef, columns: &[&TableColumn], back: &[&TableColumn]) -> Option<(String, String)> {
        let names = |of: &[&TableColumn]| of.iter().map(|c| self.column(&c.column.name)).collect::<Vec<_>>().join(", ");
        let identity = columns.iter().any(|c| c.column.fill == ColumnFill::IdentityAlways);
        let overriding = if identity { " OVERRIDING SYSTEM VALUE" } else { "" };
        let head = format!("INSERT INTO {} ({}){overriding} VALUES ", self.table(t), names(columns));
        let tail = if back.is_empty() { String::new() } else { format!(" RETURNING {}", names(back)) };
        Some((head, tail))
    }

    /// Measured: 100 are a third slower.
    fn most_rows(&self) -> usize {
        1000
    }

    fn while_open(&self) -> WhileOpen {
        WhileOpen::SameKeys { cleanup: true }
    }

    /// A time without a zone in a column that has one is of the session's. A type of an extension has an operator of
    /// its own, which only the session's `search_path` finds.
    fn found_by(&self, c: &TableColumn, value: &str) -> Option<String> {
        let sure = c.kind != crate::driver::ValueKind::TimestampTz;
        let eq = if self.asks_for(c) { EQ } else { "=" };
        sure.then(|| format!("{} {eq} {value}", self.column(&c.column.name)))
    }

    fn asks_for(&self, c: &TableColumn) -> bool {
        !c.column.enum_labels.is_empty() || ASKED.contains(&unmodified(c.column.checked_type()).as_str())
    }

    /// Without `ONLY` the rows of the tables that inherit from it would be there too, whose keys are not its own.
    /// A hundred rows a statement: the plan of a longer one takes longer than its rows.
    fn ask(
        &self,
        t: &TableRef,
        kind: RelationKind,
        columns: &[&TableColumn],
        rows: &[Vec<String>],
    ) -> Option<Vec<String>> {
        let only = if kind == RelationKind::PartitionedTable { "" } else { "ONLY " };
        let from = format!("{only}{}", self.table(t));
        let statement = |(i, rows): (usize, &[Vec<String>])| {
            let rows: Option<Vec<String>> = rows.iter().map(|r| there(self, &from, columns, r)).collect();
            Some(format!("SELECT {}, pg_catalog.array_to_string(ARRAY[{}], '')", i * ASKED_AT_ONCE, rows?.join(", ")))
        };
        rows.chunks(ASKED_AT_ONCE).enumerate().map(statement).collect()
    }

    /// `mark`: the transaction's id.
    fn decided(&self, t: &TableRef, key: Option<&str>, mark: Option<&Mark>) -> (Option<String>, Decided) {
        match mark {
            Some(m) => (Some(format!("SELECT pg_catalog.txid_status({})", m.id)), Decided::Status),
            None => key_now(&self.table(t), key),
        }
    }

    fn number_after(&self, t: &TableRef, c: &StructureColumn) -> Option<String> {
        use ColumnFill::{IdentityAlways, IdentityByDefault};
        let sequence = c.default.as_deref().is_some_and(|d| d.starts_with("nextval("));
        if !sequence && !matches!(c.fill, IdentityAlways | IdentityByDefault) {
            return None;
        }
        let (table, column) = (self.table(t), self.column(&c.name));
        Some(format!(
            "SELECT pg_catalog.setval(pg_catalog.pg_get_serial_sequence({}, {}), (SELECT max({column}) FROM {table}))",
            D.quote_literal(&table),
            D.quote_literal(&c.name)
        ))
    }

    /// A `GENERATED ALWAYS AS IDENTITY` column given a value takes it with
    /// `OVERRIDING SYSTEM VALUE`.
    fn insert(&self, t: &TableRef, cells: &[(&TableColumn, String)]) -> String {
        if cells.is_empty() {
            return format!("INSERT INTO {} DEFAULT VALUES RETURNING *", self.table(t));
        }
        let cols: Vec<String> = cells.iter().map(|(c, _)| self.column(&c.column.name)).collect();
        let vals: Vec<&str> = cells.iter().map(|(_, v)| v.as_str()).collect();
        let identity = cells.iter().any(|(c, v)| c.column.fill == ColumnFill::IdentityAlways && v != "DEFAULT");
        let overriding = if identity { " OVERRIDING SYSTEM VALUE" } else { "" };
        format!(
            "INSERT INTO {} ({}){overriding} VALUES ({}) RETURNING *",
            self.table(t),
            cols.join(", "),
            vals.join(", ")
        )
    }
}

#[cfg(test)]
mod tests;
