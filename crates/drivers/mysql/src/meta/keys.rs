//! The key metadata of every database the user may see (`DbEvent::Keys`): which columns are
//! part of a primary key, a foreign key or a unique key, which are generated, which tables are
//! views, and how the server compares names. One `information_schema` statement (its parts
//! joined by `UNION ALL`), read at connect after the catalog and again on `DbCommand::LoadKeys`.
//! Like every read of the metadata session it reads the data dictionary only (no `TABLE_ROWS`,
//! no `CARDINALITY`: nothing that opens a table) and holds no lock once it has answered.
//!
//! Tables get ids of their own (MySQL has no table numbers); a column's number is its
//! `ORDINAL_POSITION`. A unique key marks its columns only when it is on whole columns: a key on
//! a prefix (`b(10)`) or an expression does not make a column unique. The same statement reads
//! whether each column is `NOT NULL` and its collation (none for a type without one), each table's primary key and unique keys on whole columns
//! in their order, its type (a key between two types is followed only where InnoDB stores their
//! values alike, [`stored_alike`]), and its foreign keys ([`Links`]): each by its constraint name, its columns in
//! `ORDINAL_POSITION` order and the database, table and columns it references by name, which
//! the catalog finds by its [`NameRule`]. The server checks them on each write of a session
//! with `foreign_key_checks` on, and never again rows written while a session had it off
//! ([`LinkState::CheckedOnWrite`]).
//! A key whose column the catalog does not hold (a column the user has no privilege on) makes
//! the table's keys unknown ([`KeyCatalog::set_keys_unknown`]). `information_schema` lists only
//! what the user may see: a link may name a table the catalog does not hold, which does not
//! exist (`foreign_key_checks = 0` when it was made) or which the user cannot see, and the links
//! of tables the user cannot see are not known. A table of an engine that drops `REFERENCES`
//! (MyISAM, Aria) has no link. A `VIRTUAL` or `STORED`
//! generated column takes no value ([`Generated::Expression`]); an `AUTO_INCREMENT` one does
//! ([`Generated::AutoIncrement`]: 0 stands for the next number). It also reads the server's own
//! time zone (`@@system_time_zone`, what a session's `SYSTEM` zone is). On MariaDB it reads the
//! columns' own checks too ([`Family::catalogue_json_checks`]): a JSON column is a `LONGTEXT`
//! whose check is exactly `json_valid(<the column>)` ([`order_keys::json_check`]), marked so
//! ([`KeyCatalog::set_json`]). `CHECK_CONSTRAINTS`, like `COLUMNS`, is read from the tables'
//! definitions, not their rows. MariaDB lists no check of a table to a user whose privileges are on
//! the table alone: a `LONGTEXT` of a database none of whose checks is listed is marked as one that
//! may be JSON ([`KeyCatalog::set_json_unsure`]), and the app asks for its table's keys when a result
//! has it. To a user of single columns it lists only the keys of those.
//!
//! A temporary table is the session's own and is not in `information_schema`: one that shadows
//! a table of the same name makes a result of it look like that table's. It is not detected.
//!
//! Names compare as the server compares them ([`NameRule::MySql`]): a column's never minds the
//! case, a database's or a table's does unless `lower_case_table_names` is 1 or 2. With 2 (macOS,
//! Windows) the result metadata and `information_schema` may write a name in other cases; that
//! setting is not tested. `COLUMNS` lists only the columns the user has a privilege on.

use super::{HIDDEN, order_keys};
use crate::engine::Family;
use datarig_core::driver::DbError;
use datarig_core::driver::keys::{
    Collation, Generated, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links, NameRule, TypesAlike,
};
use mysql_async::Conn;
use std::collections::{BTreeMap, BTreeSet};

/// One row of the statement: what it is (`L` the server's `lower_case_table_names`, `C` a
/// column, `P` a primary key column, `F` a foreign key column, `U` a unique key part), its
/// database and table, and seven values by kind (`C`: the position, the name, `EXTRA`, the
/// table's type, `IS_NULLABLE`, `COLLATION_NAME`, `COLUMN_TYPE`; `P`: the position in the key, the column; `F`:
/// the position in the key, the column, the constraint's name, the database, table and column
/// it references; `U`: the key, the column or NULL for an expression, the prefix length, the
/// position in the key); `Z` has the server's time zone first; `J` (MariaDB) a column check's
/// name, level and clause. MySQL gives `COLLATION_NAME` another collation than the referenced
/// column's name in the same place, which `UNION` refuses to mix: it is read as `utf8mb4`.
pub(crate) type RawRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// The statement on a server of family `f`.
pub(crate) fn statement(f: &dyn Family) -> String {
    let json = super::fill(f.catalogue_json_checks(), &[("hidden", HIDDEN)]);
    format!(
        "SELECT 'L', '', '', CAST(@@lower_case_table_names AS CHAR), NULL, NULL, NULL, NULL, NULL, NULL \
         UNION ALL SELECT 'Z', '', '', @@system_time_zone, NULL, NULL, NULL, NULL, NULL, NULL \
         UNION ALL SELECT 'C', c.TABLE_SCHEMA, c.TABLE_NAME, CAST(c.ORDINAL_POSITION AS CHAR), c.COLUMN_NAME, \
           c.EXTRA, t.TABLE_TYPE, c.IS_NULLABLE, \
           CONVERT(c.COLLATION_NAME USING utf8mb4), c.COLUMN_TYPE \
         FROM information_schema.COLUMNS c JOIN information_schema.TABLES t \
           ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
         WHERE c.TABLE_SCHEMA NOT IN {HIDDEN} \
         UNION ALL SELECT IF(k.REFERENCED_TABLE_NAME IS NULL, 'P', 'F'), k.TABLE_SCHEMA, k.TABLE_NAME, \
           CAST(k.ORDINAL_POSITION AS CHAR), k.COLUMN_NAME, k.CONSTRAINT_NAME, k.REFERENCED_TABLE_SCHEMA, \
           k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME, NULL \
         FROM information_schema.KEY_COLUMN_USAGE k \
         WHERE k.TABLE_SCHEMA NOT IN {HIDDEN} \
           AND ((k.CONSTRAINT_NAME = 'PRIMARY' AND k.REFERENCED_TABLE_NAME IS NULL) \
             OR k.REFERENCED_TABLE_NAME IS NOT NULL) \
         UNION ALL SELECT 'U', x.TABLE_SCHEMA, x.TABLE_NAME, x.INDEX_NAME, x.COLUMN_NAME, \
           CAST(x.SUB_PART AS CHAR), CAST(x.SEQ_IN_INDEX AS CHAR), NULL, NULL, NULL \
         FROM information_schema.STATISTICS x \
         WHERE x.TABLE_SCHEMA NOT IN {HIDDEN} AND x.NON_UNIQUE = 0 AND x.INDEX_NAME <> 'PRIMARY'{json}"
    )
}

/// Read the key metadata in one round trip.
pub(crate) async fn load_keys(conn: &mut Conn, f: &dyn Family) -> Result<KeyCatalog, DbError> {
    let rows: Vec<RawRow> = super::rows_of(conn, statement(f)).await?;
    catalog(rows, !f.catalogue_json_checks().is_empty())
}

/// A column of a table being built: its name, `EXTRA`, whether it is `NOT NULL`, its collation, its type
/// (`COLUMN_TYPE`; empty when not said).
struct Col {
    name: String,
    extra: String,
    not_null: bool,
    collation: Collation,
    ty: String,
}

/// A table being built: whether it is a view, its columns by position.
#[derive(Default)]
struct Table {
    view: bool,
    columns: BTreeMap<i16, Col>,
}

/// Whether InnoDB stores equal values of column types `a` and `b` (`COLUMN_TYPE`) alike, and only
/// them, both of collation `by`: it checks a key by the values as stored (an `ENUM` by its
/// number, a `DECIMAL` by its packed digits), where a filter compares them as SQL does. `false`
/// for a pair it is not known of.
fn stored_alike(a: &str, b: &str, by: &Collation) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    // The type's word, and what its parentheses hold.
    let parts = |t: &str| -> (String, Vec<u32>, bool) {
        let word = t.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default().to_ascii_lowercase();
        let inner = t.split_once('(').and_then(|(_, r)| r.split_once(')')).map_or("", |(i, _)| i);
        (word, inner.split(',').filter_map(|n| n.trim().parse().ok()).collect(), t.contains(" unsigned"))
    };
    let ((x, p, x_unsigned), (y, q, y_unsigned)) = (parts(a), parts(b));
    // The bytes of `digits` decimal digits: nine in four bytes, the rest in as few as hold them.
    let packed = |digits: u32| digits / 9 * 4 + (digits % 9).div_ceil(2);
    let decimal = |p: &[u32]| match *p {
        [m, d] => Some((packed(m.checked_sub(d)?), d)),
        _ => None,
    };
    // A fraction of a second takes a byte for each two digits. A type with a comment is stored
    // in the format of an older version.
    let fraction = |t: &str, p: &[u32]| (!t.contains("/*")).then(|| p.first().copied().unwrap_or(0).div_ceil(2));
    // One list of values goes on where the other ends: each has the same number in both.
    let goes_on = |short: &str, long: &str| {
        short.strip_suffix(')').is_some_and(|s| long.strip_prefix(s).is_some_and(|rest| rest.starts_with(',')))
    };
    match (x.as_str(), y.as_str()) {
        // The display width says nothing of the value.
        ("tinyint", "tinyint")
        | ("smallint", "smallint")
        | ("mediumint", "mediumint")
        | ("int", "int")
        | ("bigint", "bigint") => x_unsigned == y_unsigned,
        ("float", "float") | ("double", "double") | ("varchar", "varchar") | ("char", "char") => true,
        ("binary" | "varbinary", "binary" | "varbinary") => true,
        ("char", "varchar") | ("varchar", "char") => pads(by),
        ("decimal", "decimal") => decimal(&p).is_some() && decimal(&p) == decimal(&q),
        ("datetime", "datetime") | ("timestamp", "timestamp") | ("time", "time") => {
            fraction(a, &p).is_some() && fraction(a, &p) == fraction(b, &q)
        }
        ("bit", "bit") => matches!((&p[..], &q[..]), ([m], [n]) if m.div_ceil(8) == n.div_ceil(8)),
        ("enum", "enum") | ("set", "set") => goes_on(a, b) || goes_on(b, a),
        _ => false,
    }
}

/// Whether collation `by` takes trailing spaces for nothing, as a `CHAR` is stored without them:
/// every one but MySQL's `0900` ones and MariaDB's `nopad` ones.
fn pads(by: &Collation) -> bool {
    matches!(by, Collation::Named(n) if !n.contains("_0900_") && !n.contains("nopad") && n != "binary")
}

/// The catalog the statement's rows describe. A row the model has no words for (a kind, a
/// position, a `lower_case_table_names` it cannot read) fails the read: the keys are then not
/// known, never taken for none. `json_checks`: the server has JSON columns that are text with a check
/// ([`Family::catalogue_json_checks`]).
pub(crate) fn catalog(rows: Vec<RawRow>, json_checks: bool) -> Result<KeyCatalog, DbError> {
    let bad = |what: &str| DbError::Server(format!("key metadata: {what}").into());
    let mut rule = None;
    let mut zone = None;
    let mut tables: BTreeMap<(String, String), Table> = BTreeMap::new();
    // (database, table, column, kind) of each key column; unique key parts by key.
    let mut keys: Vec<(String, String, String, KeyKind)> = Vec::new();
    // Unique key parts (position, column or none) by key; primary key columns (position, column)
    // by table; foreign key columns (position, column, referenced database, table and column)
    // by table and constraint.
    // (database, table, key or constraint name).
    type Key = (String, String, String);
    type Part = (u32, String, String, String, String);
    let mut unique: BTreeMap<Key, Vec<(u32, Option<String>)>> = BTreeMap::new();
    let mut primary: BTreeMap<(String, String), Vec<(u32, String)>> = BTreeMap::new();
    let mut foreign: BTreeMap<Key, Vec<Part>> = BTreeMap::new();
    // (name, level, clause) of each column check, by database and table.
    type Check = (Option<String>, Option<String>, Option<String>);
    let mut checks: BTreeMap<(String, String), Vec<Check>> = BTreeMap::new();
    let position = |p: Option<&str>| p.and_then(|p| p.parse::<u32>().ok());
    for (kind, schema, table, a, b, c, d, e, f, g) in rows {
        match kind.as_str() {
            "L" => {
                rule = Some(match a.as_deref() {
                    Some("0") => NameRule::MySql { tables_ignore_case: false },
                    Some("1" | "2") => NameRule::MySql { tables_ignore_case: true },
                    other => return Err(bad(&format!("lower_case_table_names {other:?}"))),
                })
            }
            "Z" => zone = a,
            "C" => {
                let position = a.as_deref().and_then(|p| p.parse::<i16>().ok());
                let not_null = match e.as_deref() {
                    Some("NO") => Some(true),
                    Some("YES") => Some(false),
                    _ => None,
                };
                let (Some(position), Some(name), Some(not_null)) = (position, b, not_null) else {
                    return Err(bad(&format!("a column of {schema}.{table}")));
                };
                let t = tables.entry((schema, table)).or_default();
                t.view = d.as_deref() == Some("VIEW");
                // NULL: a type without a collation (a number, a date, a binary string).
                let collation = f.map_or(Collation::None, Collation::Named);
                let (extra, ty) = (c.unwrap_or_default(), g.unwrap_or_default());
                t.columns.insert(position, Col { name, extra, not_null, collation, ty });
            }
            "P" => {
                let (Some(n), Some(column)) = (position(a.as_deref()), b) else {
                    return Err(bad(&format!("a key column of {schema}.{table}")));
                };
                keys.push((schema.clone(), table.clone(), column.clone(), KeyKind::Primary));
                primary.entry((schema, table)).or_default().push((n, column));
            }
            "F" => {
                let (Some(n), Some(column), Some(name), Some(to_schema), Some(to_table), Some(to_column)) =
                    (position(a.as_deref()), b, c, d, e, f)
                else {
                    return Err(bad(&format!("a foreign key column of {schema}.{table}")));
                };
                keys.push((schema.clone(), table.clone(), column.clone(), KeyKind::Foreign));
                foreign.entry((schema, table, name)).or_default().push((n, column, to_schema, to_table, to_column));
            }
            "U" => {
                let (Some(index), Some(n)) = (a, position(d.as_deref())) else {
                    return Err(bad(&format!("a unique key of {schema}.{table}")));
                };
                // A prefix part (a length) or an expression (no column) is no whole column.
                let part = if c.is_some() { None } else { b };
                unique.entry((schema, table, index)).or_default().push((n, part));
            }
            "J" => checks.entry((schema, table)).or_default().push((a, b, c)),
            other => return Err(bad(&format!("a row of kind {other}"))),
        }
    }
    let rule = rule.ok_or_else(|| bad("no lower_case_table_names"))?;
    // The unique keys on whole columns, each in its order.
    let mut whole: Vec<((String, String), Vec<String>)> = Vec::new();
    for ((schema, table, _), mut parts) in unique {
        parts.sort_by_key(|(n, _)| *n);
        // Every part a whole column, or the key marks none of them.
        if let Some(columns) = parts.into_iter().map(|(_, c)| c).collect::<Option<Vec<String>>>() {
            keys.extend(columns.iter().map(|c| (schema.clone(), table.clone(), c.clone(), KeyKind::Unique)));
            whole.push(((schema, table), columns));
        }
    }
    let mut out = KeyCatalog::default();
    out.set_names(rule);
    if let Some(zone) = zone {
        out.set_server_zone(&zone);
    }
    // The key sets of every table (not of a view), filled below.
    let mut sets: BTreeMap<u32, KeySets> = BTreeMap::new();
    // Each column's type and collation, by table id and position.
    let mut types: BTreeMap<(u32, i16), (String, Collation)> = BTreeMap::new();
    // The checks are listed by database, all or none: one listed says the user sees them all there.
    let sees_checks: BTreeSet<String> = checks.keys().map(|(schema, _)| schema.clone()).collect();
    for (id, ((schema, name), t)) in (1u32..).zip(tables) {
        let unsure = json_checks && !t.view && !sees_checks.contains(&schema);
        out.add_table(id, &schema, &name, t.columns.iter().map(|(n, c)| (*n, c.name.clone())));
        if t.view {
            out.set_view(id);
        } else {
            sets.insert(id, KeySets::default());
        }
        let own = checks.get(&(schema, name)).map_or(&[][..], Vec::as_slice);
        for (n, c) in &t.columns {
            out.set_not_null(id, *n, c.not_null);
            out.set_collation(id, *n, c.collation.clone());
            types.insert((id, *n), (c.ty.clone(), c.collation.clone()));
            if own.iter().any(|(k, l, x)| order_keys::json_check(k.as_deref(), l.as_deref(), x.as_deref(), &c.name)) {
                out.set_json(id, *n);
            }
            if unsure && c.ty.starts_with("longtext") {
                out.set_json_unsure(id, *n);
            }
            // `VIRTUAL GENERATED`, `STORED GENERATED` (not `DEFAULT_GENERATED`, a default).
            let word = |w: &str| super::extra_words(&c.extra).any(|e| e.eq_ignore_ascii_case(w));
            if word("GENERATED") {
                out.set_generated(id, *n, Generated::Expression);
            } else if word("auto_increment") {
                out.set_generated(id, *n, Generated::AutoIncrement);
            }
        }
    }
    // Names as the server compares them ([`NameRule`]): `KEY_COLUMN_USAGE` and `STATISTICS` may
    // write them otherwise than `COLUMNS` (`lower_case_table_names = 2`).
    for (schema, table, column, kind) in keys {
        let Some(id) = out.table_id(&schema, &table) else { continue };
        if let Some(n) = out.column_number(id, &column) {
            out.mark(id, &[n], kind);
        }
    }
    // Keys and links by column number. A column the catalog does not hold makes its table's keys
    // unknown: a key or link without it would claim less, or more, than the server has.
    let mut unknown: BTreeSet<u32> = BTreeSet::new();
    let mut numbers = |out: &KeyCatalog, schema: &str, table: &str, columns: &[&str]| {
        let id = out.table_id(schema, table)?;
        let found: Option<Vec<i16>> = columns.iter().map(|c| out.column_number(id, c)).collect();
        if found.is_none() {
            unknown.insert(id);
        }
        Some((id, found?))
    };
    for ((schema, table), mut parts) in primary {
        parts.sort_by_key(|(n, _)| *n);
        let columns: Vec<&str> = parts.iter().map(|(_, c)| c.as_str()).collect();
        if let Some((id, key)) = numbers(&out, &schema, &table, &columns)
            && let Some(s) = sets.get_mut(&id)
        {
            s.primary = Some(key);
        }
    }
    for ((schema, table), columns) in &whole {
        let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
        if let Some((id, key)) = numbers(&out, schema, table, &columns)
            && let Some(s) = sets.get_mut(&id)
        {
            s.unique.push(key);
        }
    }
    let mut links = Vec::new();
    for ((schema, table, name), mut parts) in foreign {
        parts.sort_by_key(|p| p.0);
        let columns: Vec<&str> = parts.iter().map(|p| p.1.as_str()).collect();
        let Some((id, columns)) = numbers(&out, &schema, &table, &columns) else { continue };
        let (to_schema, to_table) = (parts[0].2.clone(), parts[0].3.clone());
        let parent = out.table_id(&to_schema, &to_table);
        let alike = columns.iter().zip(&parts).all(|(n, part)| {
            let to = parent.and_then(|p| Some((p, out.column_number(p, &part.4)?)));
            match (types.get(&(id, *n)), to.and_then(|to| types.get(&to))) {
                (Some((child, by)), Some((parent, _))) => stored_alike(parent, child, by),
                _ => false,
            }
        });
        let types = if alike { TypesAlike::BOTH } else { TypesAlike::NEITHER };
        let target =
            LinkTarget::Named { schema: to_schema, table: to_table, columns: parts.into_iter().map(|p| p.4).collect() };
        links.push(Link { name: Some(name), table: id, columns, target, state: LinkState::CheckedOnWrite, types });
    }
    for (id, s) in sets {
        if !unknown.contains(&id) {
            out.set_key_sets(id, s);
        }
    }
    for id in unknown {
        out.set_keys_unknown(id);
    }
    out.set_links(Links::Read(links));
    Ok(out)
}

#[cfg(test)]
mod tests;
