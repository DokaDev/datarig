//! The keys of one table that make an order total (`DbCommand::LoadTableKeys`): what a sorted
//! table tab appends as its tie-breaker. Asked for by the app on its own (a table tab opening),
//! so it must never disturb another session: one `information_schema` statement on `TABLES`,
//! `STATISTICS` (no `CARDINALITY`) and `COLUMNS`, which the data dictionary answers without
//! opening the table, in autocommit like every read of the metadata session. Each is filtered
//! by the schema's and the table's names as literals, none joined on another's row: MariaDB,
//! which has no data dictionary, reads a catalog table it cannot filter so by opening every
//! table of the server (slow, and it can wait on another table's lock).
//!
//! A unique key counts when every part is a whole column (no expression, no prefix); the
//! primary key always, another one when all its columns are `NOT NULL`.
//!
//! With them come the table's columns in its order ([`OrderKeys::columns`]): `COLUMNS` (type,
//! `NOT NULL`, an `INVISIBLE` column, which `SELECT *` leaves out), `KEY_COLUMN_USAGE` (the
//! columns of its foreign keys) and, on MariaDB, `CHECK_CONSTRAINTS` (a JSON column is a
//! `LONGTEXT` with a check of its own). `COLUMNS` lists only the columns the user has a privilege
//! on. MariaDB lists no check to a user whose privileges are on the table alone: only then, and only
//! for a table with a `LONGTEXT` column, a second statement (`SHOW CREATE TABLE`) is asked for them. It
//! opens the table, so it can wait on another session's lock on it as long as the session's
//! `lock_wait_timeout`; the keys come without the checks then.

use crate::engine::Family;
use datarig_core::driver::DbError;
use datarig_core::driver::keys::{CatalogColumn, OrderKeys};
use datarig_core::sql::dialect::Dialect;
use mysql_async::Conn;
use std::collections::BTreeMap;

const SQL: &str = "SELECT 'T', NULL, NULL, NULL, NULL, NULL
FROM information_schema.TABLES t WHERE t.TABLE_SCHEMA = {schema} AND t.TABLE_NAME = {table}
UNION ALL
SELECT 'K', x.INDEX_NAME, CAST(x.SEQ_IN_INDEX AS CHAR), x.COLUMN_NAME, CAST(x.SUB_PART AS CHAR), NULL
FROM information_schema.STATISTICS x
WHERE x.TABLE_SCHEMA = {schema} AND x.TABLE_NAME = {table} AND x.NON_UNIQUE = 0
UNION ALL
SELECT 'C', c.COLUMN_NAME, CAST(c.ORDINAL_POSITION AS CHAR), c.COLUMN_TYPE, c.IS_NULLABLE, c.EXTRA
FROM information_schema.COLUMNS c WHERE c.TABLE_SCHEMA = {schema} AND c.TABLE_NAME = {table}
UNION ALL
SELECT 'F', NULL, NULL, u.COLUMN_NAME, NULL, NULL
FROM information_schema.KEY_COLUMN_USAGE u
WHERE u.TABLE_SCHEMA = {schema} AND u.TABLE_NAME = {table} AND u.REFERENCED_TABLE_NAME IS NOT NULL{json}";

/// One row: `T` (the table is there); `K` with a unique key's name, the part's place, its
/// column (none for an expression) and its prefix length (whether the column takes NULL is
/// its `C` row's); `C`
/// with a column's name, place, type, whether it takes NULL and its extra (`INVISIBLE`, …); or
/// `F` with a column of a foreign key in the fourth place; or, where the family reads them
/// ([`Family::json_checks`]), `J` with a check's name, its level and its clause in the second,
/// fifth and sixth places, and `S` when the user's own grants surely list the checks.
type RawRow = (String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>);

/// The statement for `schema.table` on a server of family `f`, the names written as `d` reads
/// literals.
pub(crate) fn statement(f: &dyn Family, d: Dialect, schema: &str, table: &str) -> String {
    let granted = super::structure::schema_granted("0", d, schema);
    let (schema, table) = (d.quote_literal(schema), d.quote_literal(table));
    let json = super::fill(f.json_checks(), &[("schema", &schema), ("table", &table), ("schema_granted", &granted)]);
    super::fill(SQL, &[("schema", &schema), ("table", &table), ("json", &json)])
}

/// The keys the rows describe. No `T` row: there is no such table to the user
/// ([`DbError::NotFound`]), never "no key".
pub(crate) fn keys_of(rows: Vec<RawRow>) -> Result<OrderKeys, DbError> {
    if !rows.iter().any(|r| r.0 == "T") {
        return Err(DbError::NotFound);
    }
    // Per key: (place, column, prefix) of each part.
    type Part = (u32, Option<String>, Option<String>);
    let mut parts: BTreeMap<String, Vec<Part>> = BTreeMap::new();
    let mut rows_c = Vec::new();
    let mut foreign = Vec::new();
    let mut checks = Vec::new();
    for (kind, index, seq, column, prefix, extra) in rows {
        match kind.as_str() {
            "C" => {
                rows_c.push((index, seq, column, prefix, extra));
                continue;
            }
            "J" => {
                checks.push((index, prefix, extra));
                continue;
            }
            "F" => {
                foreign.extend(column);
                continue;
            }
            "K" => {}
            _ => continue,
        }
        let (Some(index), Some(seq)) = (index, seq.and_then(|s| s.parse::<u32>().ok())) else {
            return Err(DbError::Server("key metadata: a unique key part".to_string().into()));
        };
        parts.entry(index).or_default().push((seq, column, prefix));
    }
    let mut keys = OrderKeys::default();
    let primary: Vec<String> =
        parts.get("PRIMARY").map(|p| p.iter().filter_map(|x| x.1.clone()).collect()).unwrap_or_default();
    keys.columns = columns_of(&rows_c, &primary, &foreign, &checks);
    for (index, mut p) in parts {
        p.sort_by_key(|x| x.0);
        if p.iter().any(|x| x.1.is_none() || x.2.is_some()) {
            continue;
        }
        let columns: Vec<String> = p.iter().filter_map(|x| x.1.clone()).collect();
        if index == "PRIMARY" {
            keys.primary_key = columns;
        } else if p.iter().all(|x| x.1.as_deref().is_some_and(|c| not_null(&rows_c, c))) {
            keys.unique_not_null.push(columns);
        }
    }
    keys.unique_not_null.sort();
    Ok(keys)
}

/// Whether column `name` is `NOT NULL` by its `C` row (names compared as the server does,
/// regardless of case). A column not listed (no privilege on it) is not known to be.
fn not_null(rows: &[ColumnRow], name: &str) -> bool {
    rows.iter().any(|r| r.0.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)) && r.3.as_deref() == Some("NO"))
}

/// A `C` row's name, place, type, whether it takes NULL and extra.
type ColumnRow = (Option<String>, Option<String>, Option<String>, Option<String>, Option<String>);

/// A `J` row's check name, level and clause.
type CheckRow = (Option<String>, Option<String>, Option<String>);

/// Whether column `name` is a JSON document by one of `checks`: the column's own check (its
/// level `Column`, named as the column) whose clause is exactly `json_valid(`name`)`, as MariaDB
/// writes the check of its JSON type. Any other check (one that does more, a table's, another
/// column's) leaves it text.
fn json_checked(checks: &[CheckRow], name: &str) -> bool {
    checks.iter().any(|(check, level, clause)| json_check(check.as_deref(), level.as_deref(), clause.as_deref(), name))
}

/// Whether a check (its name, level and clause) is column `name`'s own JSON check, as
/// [`json_checked`] reads it; the profile's key catalogue reads them so too.
pub(crate) fn json_check(check: Option<&str>, level: Option<&str>, clause: Option<&str>, name: &str) -> bool {
    check == Some(name) && level == Some("Column") && clause == Some(format!("json_valid({})", quoted(name)).as_str())
}

/// `name` as MariaDB writes it in a check's clause: in backticks, a backtick doubled.
pub(super) fn quoted(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// The table's columns in its order from its `C` rows (name, place, type, nullable, extra),
/// the columns of its primary key and those of its foreign keys, and its checks (`J` rows).
/// `None` (not known) when a row does not read: no name or type, a place that is no number or
/// one taken twice.
fn columns_of(
    rows: &[ColumnRow],
    primary: &[String],
    foreign: &[String],
    checks: &[CheckRow],
) -> Option<Vec<CatalogColumn>> {
    let mut placed = Vec::with_capacity(rows.len());
    for (name, place, type_name, nullable, extra) in rows {
        let place: u32 = place.as_deref()?.trim().parse().ok()?;
        let (name, type_name) = (name.clone()?, type_name.clone()?);
        // `EXTRA` lists words such as `auto_increment`, `DEFAULT_GENERATED`, `INVISIBLE`.
        let invisible =
            extra.as_deref().is_some_and(|e| super::extra_words(e).any(|w| w.eq_ignore_ascii_case("INVISIBLE")));
        let column = CatalogColumn {
            json: json_checked(checks, &name),
            primary_key: primary.contains(&name),
            foreign_key: foreign.contains(&name),
            not_null: nullable.as_deref() == Some("NO"),
            name,
            type_name,
            invisible,
        };
        placed.push((place, column));
    }
    placed.sort_by_key(|(place, _)| *place);
    if placed.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    Some(placed.into_iter().map(|(_, c)| c).collect())
}

/// Whether a column of `rows` may be a JSON document whose check the server keeps from the user: a
/// `LONGTEXT`, on a server that has such checks, with none listed and no grant that surely lists them.
fn json_unsure(f: &dyn Family, rows: &[RawRow]) -> bool {
    !f.json_checks().is_empty()
        && !rows.iter().any(|r| matches!(r.0.as_str(), "J" | "S"))
        && rows.iter().any(|r| r.0 == "C" && r.3.as_deref().is_some_and(|t| t.starts_with("longtext")))
}

/// Read the keys of `schema.table` in one round trip, or two when a column may be JSON and the server
/// keeps the checks from the user ([`json_unsure`]): `SHOW CREATE TABLE` has them. A column whose
/// check cannot be read stays text.
pub(crate) async fn load_order_keys(
    conn: &mut Conn,
    f: &dyn Family,
    d: Dialect,
    schema: &str,
    table: &str,
) -> Result<OrderKeys, DbError> {
    let mut rows: Vec<RawRow> = super::rows_of(conn, statement(f, d, schema, table)).await?;
    if json_unsure(f, &rows) {
        // The keys are read all the same behind a lock the second statement gave up on.
        let shown = match super::show_create::read(conn, schema, table).await {
            Err(DbError::Locked) => None,
            shown => shown?,
        };
        let own = shown.into_iter().flat_map(|s| s.checks).filter(|c| c.of_column);
        rows.extend(own.map(|c| ("J".into(), Some(c.name), None, None, Some("Column".into()), Some(c.clause))));
    }
    keys_of(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datarig_core::sql::dialect::MySqlMode;

    fn part(index: &str, seq: &str, col: Option<&str>, prefix: Option<&str>) -> RawRow {
        let s = |v: &str| Some(v.to_string());
        ("K".into(), s(index), s(seq), col.map(str::to_string), prefix.map(str::to_string), None)
    }

    /// Whether a part's column takes NULL is read from the table's columns (`C` rows), names
    /// compared regardless of case; a column not listed (no privilege on it) is not known to be
    /// `NOT NULL`.
    #[test]
    fn whole_column_keys_count_and_nullable_ones_only_as_the_primary_key() {
        let t: RawRow = ("T".into(), None, None, None, None, None);
        let rows = vec![
            t.clone(),
            part("PRIMARY", "2", Some("b"), None),
            part("PRIMARY", "1", Some("a"), None),
            part("email", "1", Some("email"), None),
            part("nick", "1", Some("nick"), None),
            part("pre", "1", Some("name"), Some("10")),
            part("fn", "1", None, None),
            part("hidden", "1", Some("secret"), None),
            column("a", "1", "int", "NO", ""),
            column("b", "2", "int", "NO", ""),
            column("Email", "3", "varchar(80)", "NO", ""),
            column("nick", "4", "varchar(80)", "YES", ""),
            column("name", "5", "varchar(80)", "NO", ""),
        ];
        let k = keys_of(rows).unwrap();
        assert_eq!(k.primary_key, ["a", "b"]);
        assert_eq!(k.unique_not_null, vec![vec!["email".to_string()]]);
        assert_eq!(keys_of(vec![t]).unwrap(), OrderKeys { columns: Some(Vec::new()), ..OrderKeys::default() });
        assert_eq!(keys_of(Vec::new()), Err(DbError::NotFound));
    }

    /// Each catalog table of the statement is filtered by the schema's and the table's names as
    /// literals, none joined on another's row: MariaDB reads a catalog table it cannot filter so
    /// by opening every table of the server.
    #[test]
    fn every_catalog_table_is_filtered_by_the_names_as_literals() {
        let mysql = crate::engine::family(datarig_core::engine::EngineId::MySql);
        let sql = statement(mysql, Dialect::MySql(MySqlMode::default()), "shop", "items")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!sql.contains(" JOIN "), "{sql}");
        for (table, filter) in [
            ("TABLES t", "t.TABLE_SCHEMA = 'shop' AND t.TABLE_NAME = 'items'"),
            ("STATISTICS x", "x.TABLE_SCHEMA = 'shop' AND x.TABLE_NAME = 'items'"),
            ("COLUMNS c", "c.TABLE_SCHEMA = 'shop' AND c.TABLE_NAME = 'items'"),
            ("KEY_COLUMN_USAGE u", "u.TABLE_SCHEMA = 'shop' AND u.TABLE_NAME = 'items'"),
        ] {
            assert_eq!(sql.matches(&format!("information_schema.{table}")).count(), 1, "{table}: {sql}");
            assert!(sql.contains(&format!("information_schema.{table} WHERE {filter}")), "{table}: {sql}");
        }
    }

    /// MariaDB's read lists the table's checks too, filtered as the rest; MySQL's has none.
    #[test]
    fn mariadb_reads_the_tables_checks_filtered_by_the_names() {
        let maria = crate::engine::family(datarig_core::engine::EngineId::MariaDb);
        let mysql = crate::engine::family(datarig_core::engine::EngineId::MySql);
        let d = Dialect::MariaDb(MySqlMode::default());
        let sql = statement(maria, d, "shop", "items").split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!sql.contains(" JOIN "), "{sql}");
        let filter =
            "information_schema.CHECK_CONSTRAINTS cc WHERE cc.CONSTRAINT_SCHEMA = 'shop' AND cc.TABLE_NAME = 'items'";
        assert_eq!(sql.matches("information_schema.CHECK_CONSTRAINTS").count(), 1, "{sql}");
        assert!(sql.contains(filter), "{sql}");
        assert!(!statement(mysql, Dialect::MySql(MySqlMode::default()), "shop", "items").contains("CHECK_CONSTRAINTS"));
    }

    /// Only a column-level check whose clause is exactly `json_valid` of the column itself
    /// marks it a JSON document; any other check, another column's, a missing level, or a clause
    /// that does more leaves it text. A name with a backtick is matched as MariaDB writes it.
    #[test]
    fn a_json_check_marks_only_its_column() {
        let s = |v: &str| Some(v.to_string());
        let check = |name: &str, level: Option<&str>, clause: &str| -> RawRow {
            ("J".into(), s(name), None, None, level.map(str::to_string), s(clause))
        };
        let rows = vec![
            ("T".into(), None, None, None, None, None),
            column("doc", "1", "longtext", "YES", ""),
            column("other", "2", "longtext", "YES", ""),
            column("more", "3", "longtext", "YES", ""),
            column("lvl", "4", "longtext", "YES", ""),
            column("a`b", "5", "longtext", "YES", ""),
            column("plain", "6", "longtext", "YES", ""),
            check("doc", Some("Column"), "json_valid(`doc`)"),
            check("other", Some("Column"), "json_valid(`doc`) and 1"),
            check("more", Some("Column"), "json_valid(`more`) and json_length(`more`) > 0"),
            check("lvl", None, "json_valid(`lvl`)"),
            check("t_chk", Some("Table"), "json_valid(`plain`)"),
            check("a`b", Some("Column"), "json_valid(`a``b`)"),
        ];
        let keys = keys_of(rows).unwrap();
        let json: Vec<(String, bool)> = keys.columns.unwrap().into_iter().map(|c| (c.name, c.json)).collect();
        let want = [("doc", true), ("other", false), ("more", false), ("lvl", false), ("a`b", true), ("plain", false)];
        assert_eq!(json, want.map(|(n, j)| (n.to_string(), j)));
    }

    fn column(name: &str, place: &str, type_name: &str, nullable: &str, extra: &str) -> RawRow {
        let s = |v: &str| Some(v.to_string());
        ("C".into(), s(name), s(place), s(type_name), s(nullable), s(extra))
    }

    #[test]
    fn the_columns_come_in_the_tables_order_with_their_keys_and_invisible_ones() {
        let t: RawRow = ("T".into(), None, None, None, None, None);
        let fk: RawRow = ("F".into(), None, None, Some("owner".into()), None, None);
        let rows = vec![
            t.clone(),
            column("owner", "3", "bigint unsigned", "YES", ""),
            column("id", "1", "int", "NO", "auto_increment"),
            column("note", "2", "varchar(20)", "YES", "INVISIBLE"),
            part("PRIMARY", "1", Some("id"), None),
            fk,
        ];
        let cols = keys_of(rows).unwrap().columns.unwrap();
        let got: Vec<(&str, &str, bool, bool, bool, bool)> = cols
            .iter()
            .map(|c| (c.name.as_str(), c.type_name.as_str(), c.not_null, c.primary_key, c.foreign_key, c.invisible))
            .collect();
        assert_eq!(
            got,
            [
                ("id", "int", true, true, false, false),
                ("note", "varchar(20)", false, false, false, true),
                ("owner", "bigint unsigned", false, false, true, false),
            ]
        );
        // A place that does not read, or one taken twice: not known.
        assert_eq!(keys_of(vec![t.clone(), column("a", "x", "int", "NO", "")]).unwrap().columns, None);
        let twice = vec![t, column("a", "1", "int", "NO", ""), column("b", "1", "int", "NO", "")];
        assert_eq!(keys_of(twice).unwrap().columns, None);
    }
}
