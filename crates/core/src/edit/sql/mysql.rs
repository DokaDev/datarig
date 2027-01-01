//! The MySQL family's edits: MySQL's, 8.0.17 or later (the binary collation `utf8mb4_0900_bin`
//! it compares text under), and MariaDB's ([`super::mariadb`], `utf8mb4_nopad_bin`). One writer
//! ([`Family`]) for both; each engine says its dialect, its binary collation, whether a locking
//! read fails at once and its format.
//!
//! A value is written as the copy as SQL writes it (`export::sql_value`): a number bare, bytes
//! as `X'…'`, bits as `b'…'`, text as a string literal that reads the same in any sql mode. A row
//! is compared with `<=>` (NULL-safe). A text value (and an enum's or a set's) is also compared
//! byte for byte: the column converted to `utf8mb4` under the binary collation that does not pad,
//! against the value's own UTF-8 bytes, so neither a `_ci` collation (`'a'` is `'A'`) nor padding
//! (`'a'` is `'a '`) makes another row match; only in a character set that converts one to one
//! ([`ONE_TO_ONE`]). One of several rows the same in every column is the first `LIMIT 1` finds.

use super::{ColumnInfo, Decided, EditSql, Exactness, Inexact, Mark, Offer, Scope, Value, WhileOpen, there};
use crate::driver::MySqlEdit;
use crate::driver::structure::{RelationKind, StructureColumn};
use crate::edit::plan::{Deletes, Where};
use crate::edit::target::{TableColumn, TableRef};
use crate::export::{Kind, sql_value};
use crate::sql::dialect::{Dialect, DollarQuotes, Language, MySqlMode};

/// The default sql mode the writers write in.
pub(super) const MODE: MySqlMode = MySqlMode {
    ansi_quotes: false,
    no_backslash_escapes: false,
    dollar_quotes: DollarQuotes::NotRead,
    ignore_space: false,
    foreign_charset: false,
    no_auto_value_on_zero: false,
};

/// MySQL's writer.
pub struct MySql(pub MySqlEdit);

/// What a writer of the family says of its engine: everything else it writes the same way.
pub(super) trait Family {
    /// The dialect it writes in, in the default sql mode.
    fn dialect(&self) -> Dialect;
    /// The binary collation that does not pad, which compares a text byte for byte.
    fn binary(&self) -> &'static str;
    /// Whether a locking read fails at once on a row another session holds (`NOWAIT`).
    fn nowait(&self) -> bool;
    /// What tells its server from others, as a text.
    fn server(&self) -> &'static str;
    /// The sessions' settings that only its engine has and that a place has too.
    fn settings(&self) -> &'static [&'static str];
    /// A query of the session's user variables, a name with `@` and a value, where the user may read them.
    fn variables(&self) -> &'static str;
    /// Its edit format.
    fn format(&self) -> crate::driver::EditFormat;
}

impl Family for MySql {
    fn dialect(&self) -> Dialect {
        Dialect::MySql(MODE)
    }

    fn binary(&self) -> &'static str {
        "utf8mb4_0900_bin"
    }

    fn nowait(&self) -> bool {
        self.0.nowait
    }

    fn server(&self) -> &'static str {
        "@@GLOBAL.server_uuid"
    }

    fn settings(&self) -> &'static [&'static str] {
        &[]
    }

    fn variables(&self) -> &'static str {
        "SELECT CONCAT('@', v.VARIABLE_NAME), CONVERT(v.VARIABLE_VALUE USING utf8mb4) FROM performance_schema.user_variables_by_thread v \
         WHERE v.THREAD_ID = (SELECT h.THREAD_ID FROM performance_schema.threads h \
         WHERE h.PROCESSLIST_ID = CONNECTION_ID())"
    }

    fn format(&self) -> crate::driver::EditFormat {
        crate::driver::EditFormat::MySql(self.0)
    }
}

/// The types of a key that is asked for, beside texts ([`EditSql::asks_for`]).
const ASKED: &[&str] = &[
    "tinyint",
    "smallint",
    "mediumint",
    "int",
    "bigint",
    "decimal",
    "date",
    "datetime",
    "time",
    "year",
    "binary",
    "varbinary",
    "uuid",
];

/// Column types (the first word of `COLUMN_TYPE`) whose values, as the result shows them,
/// compare equal only to themselves.
const EXACT: &[&str] = &[
    "tinyint",
    "smallint",
    "mediumint",
    "int",
    "bigint",
    "decimal",
    "bit",
    "year",
    "date",
    "time",
    "datetime",
    "timestamp",
    "char",
    "varchar",
    "tinytext",
    "text",
    "mediumtext",
    "longtext",
    "enum",
    "set",
    "binary",
    "varbinary",
    "tinyblob",
    "blob",
    "mediumblob",
    "longblob",
];

/// Types compared as text (their characters), not as their value.
const TEXT: &[&str] = &["char", "varchar", "tinytext", "text", "mediumtext", "longtext", "enum", "set"];

/// Types of bytes.
const BYTES: &[&str] = &["binary", "varbinary", "tinyblob", "blob", "mediumblob", "longblob"];

/// Character sets whose every value converts to `utf8mb4` as a value of its own (no two
/// stored values become one: `sjis` and `cp932` map several byte sequences to one character).
const ONE_TO_ONE: &[&str] = &["utf8mb4", "utf8mb3", "utf8", "latin1", "ascii", "ucs2", "utf16", "utf16le", "utf32"];

/// The first word of a column's type (`varchar(20)` → `varchar`, `int unsigned` → `int`).
fn base(c: &StructureColumn) -> String {
    let ty = c.type_name.to_ascii_lowercase();
    ty.split(|ch: char| ch == '(' || ch.is_whitespace()).next().unwrap_or_default().to_string()
}

/// `s` as UTF-8 bytes in hexadecimal.
fn hex(s: &[u8]) -> String {
    s.iter().map(|b| format!("{b:02X}")).collect()
}

/// The end of an `UPDATE` or a `DELETE` of `scope`.
fn tail(scope: Scope) -> &'static str {
    match scope {
        Scope::All => "",
        Scope::One => " LIMIT 1",
    }
}

impl<F: Family> EditSql for F {
    fn offers(&self) -> &'static [Offer] {
        &[Offer::Primary, Offer::Unique, Offer::Values]
    }

    fn edit_format(&self) -> crate::driver::EditFormat {
        self.format()
    }

    /// The types of [`EXACT`] (a text in a character set of its own included: it is compared
    /// as UTF-8); floats, JSON, spatial types and any other are not.
    fn exactness(&self, c: &ColumnInfo) -> Exactness {
        let base = base(c.column);
        let base = base.as_str();
        if TEXT.contains(&base) {
            // Its characters, in a character set that converts one to one (unknown: not).
            let charset = c.column.collation.as_ref().and_then(|k| k.charset.as_deref());
            return match charset {
                Some(cs) if ONE_TO_ONE.contains(&cs.to_ascii_lowercase().as_str()) => Exactness::Exact,
                _ => Exactness::Inexact(Inexact::Unknown),
            };
        }
        if EXACT.contains(&base) {
            return Exactness::Exact;
        }
        let inexact = match base {
            "float" | "double" | "real" => Inexact::Approximate,
            "json" => Inexact::Document,
            "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon"
            | "geometrycollection" | "geomcollection" => Inexact::Geometry,
            _ => Inexact::Unknown,
        };
        Exactness::Inexact(inexact)
    }

    fn language(&self) -> Language {
        Language::Sql(self.dialect())
    }

    /// No: a write's count is its own rows.
    fn refuses_triggers(&self) -> bool {
        false
    }

    fn triggers(&self, _: &TableRef) -> Option<String> {
        None
    }

    /// First with the user variables, which a trigger may use and few users may read. The server lists a table's
    /// triggers only to some users, so whether it has any is what its structure said (`alone`), and a cascade fires
    /// none. A temporary table is in no list: it is no table here. The time it was made is listed in the session's time
    /// zone.
    fn place(&self, t: &TableRef, alone: bool) -> Vec<String> {
        let d = self.dialect();
        let at = format!("TABLE_SCHEMA = {} AND TABLE_NAME = {}", d.quote_literal(&t.schema), d.quote_literal(&t.name));
        // A sum of hashes: a list of them would be cut at `group_concat_max_len`.
        let sum =
            |of: &str| format!("HEX(BIT_XOR(CAST(CONV(LEFT(MD5(CONCAT_WS('|', {of})), 16), 16, 10) AS UNSIGNED)))");
        let columns = sum("COLUMN_NAME, ORDINAL_POSITION, COLUMN_TYPE, IS_NULLABLE, IFNULL(COLUMN_DEFAULT, '-'), \
                           EXTRA, IFNULL(COLLATION_NAME, '-'), IFNULL(GENERATION_EXPRESSION, '-')");
        let keys = sum("INDEX_NAME, SEQ_IN_INDEX, NON_UNIQUE, IFNULL(COLUMN_NAME, '-'), IFNULL(SUB_PART, '-')");
        let mut facts = vec![
            ("server".to_string(), self.server().to_string()),
            (
                "table".into(),
                format!(
                    "(SELECT CONCAT(ENGINE, ' ', UNIX_TIMESTAMP(CREATE_TIME)) FROM information_schema.TABLES WHERE {at})"
                ),
            ),
            ("columns".into(), format!("(SELECT {columns} FROM information_schema.COLUMNS WHERE {at})")),
            ("keys".into(), format!("(SELECT {keys} FROM information_schema.STATISTICS WHERE {at})")),
            ("user".into(), "CURRENT_USER()".into()),
            ("roles".into(), "CURRENT_ROLE()".into()),
            ("system_time_zone".into(), "@@GLOBAL.system_time_zone".into()),
            ("read_only".into(), "@@GLOBAL.read_only".into()),
        ];
        let settings = ["time_zone", "character_set_client", "character_set_connection", "character_set_results"];
        let more = ["collation_connection", "sql_mode", "foreign_key_checks", "unique_checks", "sql_auto_is_null"];
        let steps = ["auto_increment_increment", "auto_increment_offset"];
        let all = settings.iter().chain(&more).chain(&steps).chain(self.settings());
        facts.extend(all.map(|s| (s.to_string(), format!("@@SESSION.{s}"))));
        let one = |(name, value): &(String, String)| format!("SELECT '{name}', CONVERT({value} USING utf8mb4)");
        let mut text = facts.iter().map(one).collect::<Vec<_>>().join(" UNION ALL ");
        if alone {
            text.push_str(" UNION ALL SELECT '?trigger', NULL");
        }
        // MariaDB takes one that reads a variable of the system's, and not all of those are compared.
        text.push_str(&format!(
            " UNION ALL SELECT '?default', NULL FROM information_schema.COLUMNS WHERE {at} AND COLUMN_DEFAULT LIKE '%@@%'"
        ));
        // Its own limit, as of [`EditSql::zone`].
        let end = " LIMIT 100000";
        let variables = format!("{text} UNION ALL SELECT '@', NULL UNION ALL {}{end}", self.variables());
        vec![variables, format!("{text}{end}")]
    }

    /// A `TIMESTAMP` is shown and read in it. Its own `LIMIT` outranks the session's `sql_select_limit`.
    fn zone(&self) -> Option<&'static str> {
        Some("SELECT @@SESSION.time_zone LIMIT 1")
    }

    fn table(&self, t: &TableRef) -> String {
        let d = self.dialect();
        format!("{}.{}", d.force_quote_ident(&t.schema), d.force_quote_ident(&t.name))
    }

    fn column(&self, name: &str) -> String {
        self.dialect().force_quote_ident(name)
    }

    fn value(&self, c: &TableColumn, v: &Value) -> String {
        match v {
            Value::Text(s) => sql_value(self.dialect(), Kind::from(c.kind), Some(s)),
            Value::Null => "NULL".into(),
            Value::Default => "DEFAULT".into(),
        }
    }

    /// `col <=> value`; a text, an enum or a set also byte for byte, after `col = …` under its
    /// own collation, which an index serves and matches a superset (without it the server reads,
    /// and a locking read locks, every row).
    fn eq_exact(&self, c: &TableColumn, v: Option<&str>) -> String {
        let col = self.column(&c.column.name);
        let base = base(&c.column);
        let Some(v) = v else { return format!("{col} <=> NULL") };
        if TEXT.contains(&base.as_str()) {
            // UTF-8 bytes, so the literal reads the same whatever the connection's character set.
            let lit = format!("_utf8mb4 X'{}'", hex(v.as_bytes()));
            let binary = self.binary();
            return format!("{col} = {lit} AND CONVERT({col} USING utf8mb4) COLLATE {binary} <=> {lit}");
        }
        if BYTES.contains(&base.as_str()) {
            // Bytes as the driver shows them (`0x…`), else the text's own bytes.
            let bytes = v.strip_prefix("0x").filter(|h| h.len() % 2 == 0 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            let hex = bytes.map_or_else(|| hex(v.as_bytes()), str::to_ascii_uppercase);
            return format!("{col} <=> X'{hex}'");
        }
        format!("{col} <=> {}", sql_value(self.dialect(), Kind::from(c.kind), Some(v)))
    }

    fn reads_again(&self) -> bool {
        true
    }

    fn count(&self, t: &TableRef, w: &Where) -> String {
        format!("SELECT count(*) FROM {} WHERE {}", self.table(t), w.as_str())
    }

    /// `FOR UPDATE NOWAIT` where the server has it; else `FOR UPDATE`, which waits for a row
    /// another session holds as long as the session's lock wait limit allows.
    fn check(&self, t: &TableRef, w: &Where) -> String {
        let nowait = if self.nowait() { " NOWAIT" } else { "" };
        format!("SELECT 1 FROM {} WHERE {} FOR UPDATE{nowait}", self.table(t), w.as_str())
    }

    /// None: the check locks its rows by a clause of its own, or the transaction does.
    fn check_hint(&self) -> &'static str {
        ""
    }

    /// A temporary table of the same name is the one it reads, as the writes do.
    /// `SHOW COLUMNS`: it lists `INVISIBLE` columns, which `SELECT *` leaves out, and, as the
    /// name reaches it on the session, a temporary table of that name.
    fn columns(&self, t: &TableRef) -> String {
        format!("SHOW COLUMNS FROM {}", self.table(t))
    }

    fn update(&self, t: &TableRef, set: &[(&TableColumn, String)], w: &Where, scope: Scope) -> Option<String> {
        let set: Vec<String> = set.iter().map(|(c, v)| format!("{} = {v}", self.column(&c.column.name))).collect();
        Some(format!("UPDATE {} SET {} WHERE {}{}", self.table(t), set.join(", "), w.as_str(), tail(scope)))
    }

    fn delete(&self, t: &TableRef, w: &Where, scope: Scope) -> Option<String> {
        Some(format!("DELETE FROM {} WHERE {}{}", self.table(t), w.as_str(), tail(scope)))
    }

    /// The keys are read first, each by its own condition, and then each row is found by its key. With the conditions in
    /// the delete itself (`OR`, `IN`) the server may read the whole table, also when it is told the index, and it locks
    /// each row that it reads. The keys come from the table, so they have its types and collations.
    fn deletes(&self, t: &TableRef, key: &[&TableColumn]) -> Option<Deletes> {
        let table = self.table(t);
        let names: Vec<String> = key.iter().map(|c| self.column(&c.column.name)).collect();
        let same: Vec<String> = names.iter().map(|n| format!("{table}.{n} = datarig_keys.{n}")).collect();
        (!names.is_empty()).then(|| Deletes {
            before: format!("DELETE {table} FROM ("),
            each: format!("SELECT {} FROM {table} WHERE ", names.join(", ")),
            after: format!(") datarig_keys STRAIGHT_JOIN {table} FORCE INDEX (PRIMARY) ON {}", same.join(" AND ")),
        })
    }

    fn tails(&self) -> &'static [&'static str] {
        &["", " LIMIT 1"]
    }

    fn insert(&self, t: &TableRef, cells: &[(&TableColumn, String)]) -> String {
        let cols: Vec<String> = cells.iter().map(|(c, _)| self.column(&c.column.name)).collect();
        let vals: Vec<&str> = cells.iter().map(|(_, v)| v.as_str()).collect();
        format!("INSERT INTO {} ({}) VALUES ({})", self.table(t), cols.join(", "), vals.join(", "))
    }

    fn insert_rows(&self, t: &TableRef, columns: &[&TableColumn], back: &[&TableColumn]) -> Option<(String, String)> {
        super::plain_rows(self, t, columns, back)
    }

    /// Measured: 100 are slower on MariaDB, and no faster on MySQL.
    fn most_rows(&self) -> usize {
        1000
    }

    fn while_open(&self) -> WhileOpen {
        WhileOpen::SameKeys { cleanup: false }
    }

    /// `FLOAT = 0.1` compares doubles, and the column's is not that one; a `SET` keeps its members in an order of
    /// its own (`b,a` as `a,b`); a `TIMESTAMP` is read in the session's time zone; a `JSON` is no text.
    fn found_by(&self, c: &TableColumn, value: &str) -> Option<String> {
        let sure = !matches!(base(&c.column).as_str(), "float" | "set" | "timestamp" | "json");
        sure.then(|| format!("{} = {value}", self.column(&c.column.name)))
    }

    /// A text the column's character set does not have would be compared in another one's rules, so only a set that has
    /// every text is asked for.
    fn asks_for(&self, c: &TableColumn) -> bool {
        let base = base(&c.column);
        match base.as_str() {
            "char" | "varchar" => {
                let charset = c.column.collation.as_ref().and_then(|k| k.charset.as_deref());
                charset.is_some_and(|cs| cs.eq_ignore_ascii_case("utf8mb4"))
            }
            base => ASKED.contains(&base),
        }
    }

    /// The condition that finds a row is an `EXISTS` of its own for each.
    fn ask(
        &self,
        t: &TableRef,
        _: RelationKind,
        columns: &[&TableColumn],
        rows: &[Vec<String>],
    ) -> Option<Vec<String>> {
        let from = self.table(t);
        let row = |(i, r): (usize, &Vec<String>)| Some(format!("SELECT {i}, {}", there(self, &from, columns, r)?));
        let rows: Option<Vec<String>> = rows.iter().enumerate().map(row).collect();
        Some(vec![rows?.join(" UNION ALL ")])
    }

    /// `mark`: the connection's id, which the server gives to no other one until it is started again. A locking
    /// read waits for a row that is not committed; without a key it would lock the whole table.
    fn decided(&self, t: &TableRef, key: Option<&str>, mark: Option<&Mark>) -> (Option<String>, Decided) {
        match (key, mark) {
            (Some(key), _) => {
                let sql = format!("SELECT COUNT(*) FROM {} WHERE {key} LOCK IN SHARE MODE", self.table(t));
                (Some(sql), Decided::Waits)
            }
            // Without `PROCESS` the list has the sessions of the user's own account only. One that is not in it
            // has ended for that account; another cannot tell.
            (None, Some(Mark { id, user: Some(user) })) => {
                let same =
                    format!("CAST(CURRENT_USER() AS BINARY) = CAST({} AS BINARY)", self.dialect().quote_literal(user));
                let answer = format!("CASE WHEN COUNT(*) > 0 THEN 1 WHEN {same} THEN 0 END AS open");
                (Some(format!("SELECT {answer} FROM information_schema.PROCESSLIST WHERE ID = {id}")), Decided::Session)
            }
            (None, _) => (None, Decided::Nothing),
        }
    }

    fn number_after(&self, _: &TableRef, _: &StructureColumn) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests;
