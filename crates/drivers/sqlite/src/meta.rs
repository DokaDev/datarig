//! The metadata session's reads: the schema tree, the completion catalogue, the key metadata, a
//! table's structure and keys, and an object's DDL.
//!
//! A file has one schema the app shows, `main` (`ATTACH` is refused, so there is no other; the
//! temporary one is the connection's own). Its objects are `sqlite_schema`'s rows; SQLite's own
//! (`sqlite_%`: `sqlite_sequence`, `sqlite_stat1`, ...) are left out of the tree and the
//! catalogue, and stay readable by a query. A table's columns, keys and indexes are the
//! library's table-valued pragmas (`pragma_table_xinfo`, `pragma_index_list`,
//! `pragma_index_xinfo`, `pragma_foreign_key_list`, `pragma_table_list`), which read the
//! schema only, never a table's rows. What the pragmas do not say (a generated column's
//! expression, a `CHECK`, a partial index's condition, a trigger's timing and events) is read
//! from the object's own `CREATE` text with the SQLite lexer. SQLite keeps no estimate of a
//! table's rows or size: none is shown.
//!
//! An object's DDL is its `CREATE` text as the file keeps it (`sqlite_schema.sql`), sent as it
//! is ([`DdlSource::Verbatim`]); a table's is followed by its own indexes and triggers. An index
//! SQLite made for a `UNIQUE` or `PRIMARY KEY` constraint has no text of its own: its DDL is its
//! table's.
//!
//! The session is opened read-only with no busy wait: a read of a file another connection
//! holds locked answers [`DbError::Locked`] at once. A table whose virtual-table module is not
//! compiled in cannot be read: its columns are left out of the catalogue and the keys (the rest
//! still loads), and its structure answers the library's error. Any other read that fails (a
//! file another connection locks between two reads) fails the whole catalogue or keys: a table
//! whose keys could not be read is not one without keys.

use crate::engine::DIALECT;
use crate::errors::db_error;
use datarig_core::driver::ddl::{DdlObject, DdlSource, ObjectKind};
use datarig_core::driver::keys::{CatalogColumn, KeyCatalog, OrderKeys};
use datarig_core::driver::structure::{
    CheckConstraint, ColumnFill, FkAction, ForeignKey, Index, KeyConstraint, RelationKind, StructureColumn,
    TableStructure, Trigger, TriggerEvent, TriggerTiming,
};
use datarig_core::driver::{DbError, SchemaObjects};
use datarig_core::sql::complete::{Catalog, ColumnInfo, Relation};
use datarig_core::sql::lexer::{Tok, Token, lex_in};
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};

/// The one schema of a file the app shows.
pub(crate) const SCHEMA: &str = "main";

/// The tables and views of the file but SQLite's own, by name.
const OBJECTS: &str = "SELECT name, type FROM main.sqlite_schema \
     WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name";

/// [`OBJECTS`] with each one's `CREATE` text.
const OBJECTS_WITH_TEXT: &str = "SELECT name, type, sql FROM main.sqlite_schema \
     WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name";

/// A read's failure as the app hears it: a file another connection holds locked is
/// [`DbError::Locked`] (the session never waits); the rest is the library's message.
pub(crate) fn read_error(e: rusqlite::Error) -> DbError {
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => DbError::Locked,
        _ => db_error(e),
    }
}

/// Whether `e` is a read of a table whose virtual-table module is not compiled in: known not
/// to be readable, unlike a read that failed.
fn module_missing(e: &DbError) -> bool {
    matches!(e, DbError::Server(m) if m.text.starts_with("no such module:"))
}

/// The columns of table `table`, a key's target: none for a table of a module not compiled in,
/// which cannot be read (as the tree leaves its columns out); any other failed read is an error.
fn target_columns(conn: &Connection, table: &str) -> Result<Vec<XColumn>, DbError> {
    match columns(conn, table) {
        Err(e) if module_missing(&e) => Ok(Vec::new()),
        read => read,
    }
}

/// The schemas: `main` alone.
pub(crate) fn schemas() -> Vec<String> {
    vec![SCHEMA.to_string()]
}

/// `schema` is the file's (`main`, in any ASCII case, as SQLite reads it).
fn ours(schema: &str) -> Result<(), DbError> {
    if schema.eq_ignore_ascii_case(SCHEMA) { Ok(()) } else { Err(DbError::NotFound) }
}

/// The tables and views, with whether each is a view.
fn listed(conn: &Connection) -> Result<Vec<(String, bool)>, DbError> {
    let mut stmt = conn.prepare(OBJECTS).map_err(read_error)?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)? == "view")));
    rows.and_then(Iterator::collect).map_err(read_error)
}

/// The tables and views of `schema`.
pub(crate) fn objects(conn: &Connection, schema: &str) -> Result<SchemaObjects, DbError> {
    ours(schema)?;
    let mut out = SchemaObjects::default();
    for (name, view) in listed(conn)? {
        if view { out.views.push(name) } else { out.tables.push(name) }
    }
    Ok(out)
}

/// One row of `pragma_table_xinfo`.
#[derive(Clone, Debug)]
struct XColumn {
    cid: i64,
    name: String,
    type_name: String,
    not_null: bool,
    default: Option<String>,
    /// Its place in the primary key, from 1; 0 when it is not in it.
    pk: i64,
    /// 0 an ordinary column, 1 a virtual table's hidden one, 2 generated `VIRTUAL`, 3 generated
    /// `STORED`.
    hidden: i64,
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<XColumn>, DbError> {
    let mut stmt = conn
        .prepare(
            "SELECT cid, name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1, 'main') \
             ORDER BY cid",
        )
        .map_err(read_error)?;
    let rows = stmt.query_map([table], |r| {
        Ok(XColumn {
            cid: r.get(0)?,
            name: r.get(1)?,
            type_name: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            not_null: r.get::<_, i64>(3)? != 0,
            default: r.get(4)?,
            pk: r.get(5)?,
            hidden: r.get(6)?,
        })
    });
    rows.and_then(Iterator::collect).map_err(read_error)
}

/// One row of `pragma_index_list`.
#[derive(Clone, Debug)]
struct XIndex {
    name: String,
    unique: bool,
    /// `c` made by `CREATE INDEX`, `u` by a `UNIQUE` constraint, `pk` by the `PRIMARY KEY`.
    origin: String,
    partial: bool,
}

fn indexes(conn: &Connection, table: &str) -> Result<Vec<XIndex>, DbError> {
    let mut stmt = conn
        .prepare("SELECT name, \"unique\", origin, partial FROM pragma_index_list(?1, 'main') ORDER BY name")
        .map_err(read_error)?;
    let rows = stmt.query_map([table], |r| {
        Ok(XIndex {
            name: r.get(0)?,
            unique: r.get::<_, i64>(1)? != 0,
            origin: r.get(2)?,
            partial: r.get::<_, i64>(3)? != 0,
        })
    });
    rows.and_then(Iterator::collect).map_err(read_error)
}

/// One key of an index (`pragma_index_xinfo` with `key` 1): the table's column (`cid` -1 the
/// rowid, -2 an expression), its name, `DESC`, its collation.
#[derive(Clone, Debug)]
struct XKey {
    cid: i64,
    name: Option<String>,
    desc: bool,
    collation: Option<String>,
}

fn index_keys(conn: &Connection, index: &str) -> Result<Vec<XKey>, DbError> {
    let mut stmt = conn
        .prepare(
            "SELECT cid, name, \"desc\", coll FROM pragma_index_xinfo(?1, 'main') WHERE \"key\" = 1 ORDER BY seqno",
        )
        .map_err(read_error)?;
    let rows = stmt.query_map([index], |r| {
        Ok(XKey { cid: r.get(0)?, name: r.get(1)?, desc: r.get::<_, i64>(2)? != 0, collation: r.get(3)? })
    });
    rows.and_then(Iterator::collect).map_err(read_error)
}

/// The foreign keys of `table`, each with its columns in order.
fn foreign_keys(conn: &Connection, table: &str) -> Result<Vec<ForeignKey>, DbError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, \"table\", \"from\", \"to\", on_update, on_delete \
             FROM pragma_foreign_key_list(?1, 'main') ORDER BY id, seq",
        )
        .map_err(read_error)?;
    let rows = stmt.query_map([table], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    });
    let rows: Vec<_> = rows.and_then(Iterator::collect).map_err(read_error)?;
    let mut out: Vec<(i64, ForeignKey, bool)> = Vec::new();
    for (id, ref_table, from, to, on_update, on_delete) in rows {
        if out.last().is_none_or(|(last, ..)| *last != id) {
            let fk = ForeignKey {
                name: String::new(),
                columns: Vec::new(),
                ref_schema: SCHEMA.to_string(),
                ref_table,
                ref_columns: Vec::new(),
                on_delete: fk_action(&on_delete),
                on_update: fk_action(&on_update),
                definition: String::new(),
            };
            out.push((id, fk, false));
        }
        if let Some((_, fk, implicit)) = out.last_mut() {
            fk.columns.push(from);
            match to {
                Some(to) => fk.ref_columns.push(to),
                // `REFERENCES t` without columns: the referenced table's primary key.
                None => *implicit = true,
            }
        }
    }
    let mut keys = Vec::with_capacity(out.len());
    for (_, mut fk, implicit) in out {
        // The target as written (`REFERENCES Users (ID)`), named as the file keeps it: SQLite
        // finds tables and columns ignoring ASCII case. A target the file does not have keeps
        // the names as written.
        let target = table_name(conn, &fk.ref_table)?;
        if let Some(name) = &target {
            fk.ref_table.clone_from(name);
        }
        if implicit {
            let mut pk = target_columns(conn, &fk.ref_table)?;
            pk.retain(|c| c.pk > 0);
            pk.sort_by_key(|c| c.pk);
            fk.ref_columns = pk.into_iter().map(|c| c.name).collect();
        } else if target.is_some() {
            // A target of a module not compiled in has no columns to read: they stay as written.
            let cols = target_columns(conn, &fk.ref_table)?;
            for c in &mut fk.ref_columns {
                if let Some(own) = cols.iter().find(|x| x.name.eq_ignore_ascii_case(c)) {
                    c.clone_from(&own.name);
                }
            }
        }
        fk.definition = fk_definition(&fk);
        keys.push(fk);
    }
    Ok(keys)
}

/// The name of table `name` as the file keeps it, found ignoring ASCII case as SQLite finds it;
/// `None` when the file has no such table.
fn table_name(conn: &Connection, name: &str) -> Result<Option<String>, DbError> {
    conn.query_row(
        "SELECT name FROM main.sqlite_schema WHERE type = 'table' AND name = ?1 COLLATE NOCASE",
        [name],
        |r| r.get(0),
    )
    .optional()
    .map_err(read_error)
}

fn fk_action(text: &str) -> FkAction {
    match text.to_ascii_uppercase().as_str() {
        "RESTRICT" => FkAction::Restrict,
        "CASCADE" => FkAction::Cascade,
        "SET NULL" => FkAction::SetNull,
        "SET DEFAULT" => FkAction::SetDefault,
        _ => FkAction::NoAction,
    }
}

/// Names as SQLite writes them in a definition: always quoted.
fn names(list: &[String]) -> String {
    list.iter().map(|n| DIALECT.quote_ident(n)).collect::<Vec<_>>().join(", ")
}

fn fk_definition(fk: &ForeignKey) -> String {
    let mut out = format!(
        "FOREIGN KEY ({}) REFERENCES {}({})",
        names(&fk.columns),
        DIALECT.quote_ident(&fk.ref_table),
        names(&fk.ref_columns)
    );
    for (word, action) in [("ON UPDATE", fk.on_update), ("ON DELETE", fk.on_delete)] {
        if action != FkAction::NoAction {
            out.push_str(&format!(" {word} {}", action.sql()));
        }
    }
    out
}

/// The `CREATE` text of object `name` of kind `kind` (`table`, `index`, ...): `None` when there
/// is no such object, `Some(None)` for one SQLite made itself (an automatic index).
fn sql_of(conn: &Connection, kind: &str, name: &str) -> Result<Option<Option<String>>, DbError> {
    conn.query_row("SELECT sql FROM main.sqlite_schema WHERE type = ?1 AND name = ?2", params![kind, name], |r| {
        r.get::<_, Option<String>>(0)
    })
    .optional()
    .map_err(read_error)
}

/// The tables and views with their columns in order (a table of a module not compiled in has
/// none here).
pub(crate) fn catalog(conn: &Connection) -> Result<Catalog, DbError> {
    let mut relations = Vec::new();
    for (name, view) in listed(conn)? {
        let cols = match columns(conn, &name) {
            Ok(cols) => cols,
            Err(e) if module_missing(&e) => Vec::new(),
            Err(e) => return Err(e),
        };
        let columns =
            cols.into_iter().filter(|c| c.hidden != 1).map(|c| ColumnInfo::new(c.name, c.type_name)).collect();
        relations.push(Relation { schema: SCHEMA.to_string(), name, is_view: view, columns });
    }
    Ok(Catalog { schemas: schemas(), relations })
}

/// The key metadata of every table and view ([`keys::catalog`]): primary, foreign and unique
/// keys on whole columns, generated columns, which relations are views, and what the relations
/// graph needs (`NOT NULL`, collations, key sets, the foreign keys as links). Whether the links
/// are checked is this connection's `foreign_keys`, read once.
pub(crate) fn keys(conn: &Connection) -> Result<KeyCatalog, DbError> {
    // No row: a library built without foreign keys, which checks none.
    let checks_on = conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))
        .optional()
        .map_err(read_error)?
        .is_some_and(|on| on != 0);
    let mut tables = Vec::new();
    for (id, (name, view, sql)) in (0u32..).zip(listed_with_text(conn)?) {
        // A table of a module not compiled in: left out, the others still read.
        let columns = match columns(conn, &name) {
            Ok(cols) => cols,
            Err(e) if module_missing(&e) => continue,
            Err(e) => return Err(e),
        };
        let (mut indexes, mut foreign) = (Vec::new(), Vec::new());
        if !view {
            foreign = foreign_keys(conn, &name)?;
            for ix in self::indexes(conn, &name)? {
                let keys = if ix.unique && !ix.partial { index_keys(conn, &ix.name)? } else { Vec::new() };
                indexes.push((ix, keys));
            }
        }
        tables.push(keys::Listed { id, name, view, sql, columns, indexes, foreign });
    }
    Ok(keys::catalog(tables, checks_on))
}

/// The tables and views with whether each is a view and its `CREATE` text.
fn listed_with_text(conn: &Connection) -> Result<Vec<(String, bool, Option<String>)>, DbError> {
    let mut stmt = conn.prepare(OBJECTS_WITH_TEXT).map_err(read_error)?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)? == "view", r.get(2)?)));
    rows.and_then(Iterator::collect).map_err(read_error)
}

/// Whether `table` is a table (`Some(false)`) or a view (`Some(true)`); `None`: neither.
fn relation_kind(conn: &Connection, table: &str) -> Result<Option<bool>, DbError> {
    conn.query_row("SELECT type FROM main.sqlite_schema WHERE type IN ('table', 'view') AND name = ?1", [table], |r| {
        Ok(r.get::<_, String>(0)? == "view")
    })
    .optional()
    .map_err(read_error)
}

/// Whether the primary key `pk` (its columns in key order) of a table (`WITHOUT ROWID`: `wr`)
/// with `indexes` is the rowid's alias: a lone `INTEGER PRIMARY KEY` with no index of its own
/// (`INTEGER PRIMARY KEY DESC` has one, and is not the rowid).
fn rowid_alias(wr: bool, pk: &[&XColumn], indexes: &[XIndex]) -> bool {
    !wr && pk.len() == 1
        && pk[0].type_name.eq_ignore_ascii_case("INTEGER")
        && !indexes.iter().any(|ix| ix.origin == "pk")
}

/// Whether `table` is `WITHOUT ROWID` (its primary key is `NOT NULL` whatever it declares), and
/// whether it is `STRICT`; neither when it cannot be read, which takes nothing for safe.
fn options(conn: &Connection, table: &str) -> (bool, bool) {
    let flag = |r: &rusqlite::Row<'_>, i| r.get::<_, i64>(i).map(|n| n != 0);
    conn.query_row("SELECT wr, strict FROM pragma_table_list(?1) WHERE schema = 'main'", [table], |r| {
        Ok((flag(r, 0)?, flag(r, 1)?))
    })
    .unwrap_or_default()
}

/// The structure of table (or view) `schema.table`, from the schema only.
pub(crate) fn structure(conn: &Connection, schema: &str, table: &str) -> Result<TableStructure, DbError> {
    ours(schema)?;
    let view = relation_kind(conn, table)?.ok_or(DbError::NotFound)?;
    let cols = columns(conn, table)?;
    let create = sql_of(conn, if view { "view" } else { "table" }, table)?.flatten().unwrap_or_default();
    let defs = TableText::read(&create);
    let mut s = TableStructure::new(if view { RelationKind::View } else { RelationKind::Table });
    // SQLite keeps no estimate of a table's rows or size.
    s.estimates = false;
    let (wr, strict) = options(conn, table);
    s.columns = cols
        .iter()
        .map(|c| {
            let generated = || defs.generated(&c.name).unwrap_or_default();
            StructureColumn {
                name: c.name.clone(),
                type_name: c.type_name.clone(),
                not_null: c.not_null,
                default: c.default.clone(),
                fill: match c.hidden {
                    2 => ColumnFill::Virtual(generated()),
                    3 => ColumnFill::Stored(generated()),
                    _ => ColumnFill::Default,
                },
                enum_labels: Vec::new(),
                collation: None,
                // A virtual table's hidden column: `SELECT *` leaves it out.
                invisible: c.hidden == 1,
                base_type: (strict && c.type_name.eq_ignore_ascii_case("ANY")).then(String::new),
                money: None,
                unpadded: false,
                inherited_default: None,
                reads: Default::default(),
            }
        })
        .collect();
    if !view {
        let mut pk: Vec<&XColumn> = cols.iter().filter(|c| c.pk > 0).collect();
        pk.sort_by_key(|c| c.pk);
        let own = indexes(conn, table)?;
        let alias = rowid_alias(wr, &pk, &own);
        let list = &mut s.indexes;
        for ix in own {
            let keys = index_keys(conn, &ix.name)?;
            let text = sql_of(conn, "index", &ix.name)?.flatten();
            list.push(index_of(&ix, &keys, text, &cols, &defs));
        }
        // The rowid's alias is the key of the table's own b-tree: unique and never NULL (a new row
        // that leaves it out, or gives NULL, takes the next number), with no index of its own.
        if alias && let Some(c) = s.columns.iter_mut().find(|c| c.name == pk[0].name) {
            c.not_null = true;
            c.fill = ColumnFill::AutoIncrement;
            s.storage_key = true;
        }
        if !pk.is_empty() {
            let columns: Vec<String> = pk.iter().map(|c| c.name.clone()).collect();
            let name = s.indexes.iter().find(|i| i.primary).map(|i| i.name.clone()).unwrap_or_default();
            s.primary_key =
                Some(KeyConstraint { name, definition: format!("PRIMARY KEY ({})", names(&columns)), columns });
        }
        s.unique_constraints = s
            .indexes
            .iter()
            .filter(|i| i.constraint && !i.primary)
            .map(|i| KeyConstraint {
                name: i.name.clone(),
                columns: i.key_columns.iter().flatten().cloned().collect(),
                definition: format!("UNIQUE ({})", i.columns.join(", ")),
            })
            .collect();
        s.foreign_keys = foreign_keys(conn, table)?;
        s.checks = defs.checks(&cols);
    }
    s.triggers = triggers(conn, table)?;
    Ok(s)
}

/// An index of the structure, from its list row, its keys and its `CREATE INDEX` text (none for
/// an automatic one).
fn index_of(ix: &XIndex, keys: &[XKey], text: Option<String>, cols: &[XColumn], defs: &TableText) -> Index {
    let items = text.as_deref().map(index_items).unwrap_or_default();
    let column_of = |cid: i64| cols.iter().find(|c| c.cid == cid).map(|c| c.name.clone());
    let mut columns = Vec::new();
    let mut options = Vec::new();
    let mut key_columns = Vec::new();
    for (i, k) in keys.iter().enumerate() {
        let column = (k.cid >= 0).then(|| k.name.clone().or_else(|| column_of(k.cid))).flatten();
        let text = match &column {
            Some(name) => DIALECT.quote_ident(name),
            None if k.cid == -1 => "rowid".to_string(),
            None => items.get(i).cloned().unwrap_or_else(|| "?".to_string()),
        };
        let mut option = Vec::new();
        // Said only where it is not the column's own, as of every other engine. An expression has none.
        let own = column.as_ref().map_or_else(|| Some("BINARY".to_string()), |name| defs.compares_by(name));
        if let Some(c) = k.collation.as_deref().filter(|c| !own.is_some_and(|own| c.eq_ignore_ascii_case(&own))) {
            option.push(format!("COLLATE {c}"));
        }
        if k.desc {
            option.push("DESC".to_string());
        }
        columns.push(text);
        options.push(option.join(" "));
        key_columns.push(column);
    }
    Index {
        name: ix.name.clone(),
        columns,
        options,
        include: Vec::new(),
        key_columns,
        include_columns: Vec::new(),
        unique: ix.unique,
        method: "btree".to_string(),
        predicate: if ix.partial { text.as_deref().and_then(index_predicate) } else { None },
        primary: ix.origin == "pk",
        constraint: ix.origin != "c",
        valid: true,
        definition: text.unwrap_or_default(),
    }
}

/// The triggers on `table`, by name, read from their text.
fn triggers(conn: &Connection, table: &str) -> Result<Vec<Trigger>, DbError> {
    let mut stmt = conn
        .prepare(
            "SELECT name, sql FROM main.sqlite_schema WHERE type = 'trigger' AND tbl_name = ?1 COLLATE NOCASE \
             ORDER BY name",
        )
        .map_err(read_error)?;
    let rows = stmt.query_map([table], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)));
    let rows: Vec<(String, Option<String>)> = rows.and_then(Iterator::collect).map_err(read_error)?;
    Ok(rows.into_iter().map(|(name, sql)| trigger_of(name, sql.unwrap_or_default())).collect())
}

/// The keys of table `schema.table` that make an order of its rows total, with its columns.
pub(crate) fn order_keys(conn: &Connection, schema: &str, table: &str) -> Result<OrderKeys, DbError> {
    ours(schema)?;
    let view = relation_kind(conn, table)?.ok_or(DbError::NotFound)?;
    let cols = columns(conn, table)?;
    let fks: Vec<String> =
        if view { Vec::new() } else { foreign_keys(conn, table)?.into_iter().flat_map(|fk| fk.columns).collect() };
    let not_null = |name: &str| cols.iter().any(|c| c.name == name && c.not_null);
    let mut out = OrderKeys::default();
    if !view {
        let mut pk: Vec<&XColumn> = cols.iter().filter(|c| c.pk > 0).collect();
        pk.sort_by_key(|c| c.pk);
        let list = indexes(conn, table)?;
        let (wr, _) = options(conn, table);
        // A rowid table's primary key may hold NULLs (each its own row) unless it is the rowid
        // itself or declared `NOT NULL`; a `WITHOUT ROWID` one never does.
        if rowid_alias(wr, &pk, &list) || pk.iter().all(|c| c.not_null) || wr {
            out.primary_key = pk.iter().map(|c| c.name.clone()).collect();
        }
        // A unique index counts only when it compares each key as a sort by the column does: by
        // the column's own collation (`BINARY` unless declared). One on `COLLATE BINARY` of a
        // `NOCASE` column keeps `a` and `A` apart while the sort takes them for one.
        let create = sql_of(conn, "table", table)?.flatten().unwrap_or_default();
        let defs = TableText::read(&create);
        for ix in list {
            if !ix.unique || ix.partial || ix.origin == "pk" {
                continue;
            }
            let keys = index_keys(conn, &ix.name)?;
            let names: Option<Vec<String>> = keys
                .iter()
                .map(|k| {
                    let name = k.name.clone().filter(|n| k.cid >= 0 && not_null(n))?;
                    let own = defs.collation(&name).unwrap_or_else(|| "BINARY".to_string());
                    k.collation.as_deref().unwrap_or("BINARY").eq_ignore_ascii_case(&own).then_some(name)
                })
                .collect();
            if let Some(names) = names.filter(|n| !n.is_empty()) {
                out.unique_not_null.push(names);
            }
        }
    }
    out.columns = Some(
        cols.iter()
            .map(|c| CatalogColumn {
                name: c.name.clone(),
                type_name: c.type_name.clone(),
                not_null: c.not_null,
                primary_key: c.pk > 0,
                foreign_key: fks.iter().any(|f| f.eq_ignore_ascii_case(&c.name)),
                invisible: c.hidden == 1,
                json: false,
            })
            .collect(),
    );
    Ok(out)
}

/// What a DDL view shows of `object`.
pub(crate) fn ddl(conn: &Connection, object: &DdlObject) -> Result<DdlSource, DbError> {
    match object {
        DdlObject::Relation { schema, name } => {
            ours(schema)?;
            let view = relation_kind(conn, name)?.ok_or(DbError::NotFound)?;
            relation_ddl(conn, name, view)
        }
        DdlObject::Index { schema, name } => {
            ours(schema)?;
            index_ddl(conn, name)
        }
        DdlObject::Trigger { schema, name, .. } => {
            ours(schema)?;
            let text = sql_of(conn, "trigger", name)?.flatten().ok_or(DbError::NotFound)?;
            Ok(verbatim(format!("{SCHEMA}.{name}"), vec![text]))
        }
        // A trigger runs statements of its own: it calls no function.
        DdlObject::TriggerFunction { .. } | DdlObject::Routine { .. } => Err(DbError::NotSupported),
        DdlObject::Named { name, schema } => named_ddl(conn, name, schema.as_deref()),
    }
}

/// A table's or a view's text; a table's own indexes and triggers after it.
fn relation_ddl(conn: &Connection, name: &str, view: bool) -> Result<DdlSource, DbError> {
    let kind = if view { "view" } else { "table" };
    let text = sql_of(conn, kind, name)?.flatten().ok_or(DbError::NotFound)?;
    let mut parts = vec![text];
    let mut stmt = conn
        .prepare(
            "SELECT sql FROM main.sqlite_schema WHERE type IN ('index', 'trigger') AND tbl_name = ?1 COLLATE NOCASE \
             AND sql IS NOT NULL ORDER BY type, name",
        )
        .map_err(read_error)?;
    let rows = stmt.query_map([name], |r| r.get::<_, String>(0));
    parts.extend(rows.and_then(Iterator::collect::<Result<Vec<_>, _>>).map_err(read_error)?);
    Ok(verbatim(format!("{SCHEMA}.{name}"), parts))
}

/// An index's own text; an automatic one's (SQLite's, for a constraint) is its table's.
fn index_ddl(conn: &Connection, name: &str) -> Result<DdlSource, DbError> {
    let found = conn
        .query_row("SELECT sql, tbl_name FROM main.sqlite_schema WHERE type = 'index' AND name = ?1", [name], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        })
        .optional()
        .map_err(read_error)?;
    match found.ok_or(DbError::NotFound)? {
        (Some(text), _) => Ok(verbatim(format!("{SCHEMA}.{name}"), vec![text])),
        (None, table) => relation_ddl(conn, &table, false),
    }
}

/// The text `parts` as one script, each statement ended with `;`.
fn verbatim(name: String, parts: Vec<String>) -> DdlSource {
    let text = parts.iter().map(|p| format!("{};\n", p.trim_end())).collect::<Vec<_>>().join("\n");
    DdlSource::Verbatim { name, text, database: Some(SCHEMA.to_string()), written_in: Some(DIALECT) }
}

/// The kinds a word before a typed name asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wanted {
    Relation,
    Index,
    Trigger,
}

/// A name the user typed (`:ddl [kind] name`, `name` or `main.name`, bare or quoted as SQLite
/// reads names): what it names, looked up as SQLite looks names up (ASCII case ignored). A
/// name of more than one object (a table and a trigger may share one) is
/// [`DbError::Ambiguous`] unless a kind word picks one.
fn named_ddl(conn: &Connection, typed: &str, schema: Option<&str>) -> Result<DdlSource, DbError> {
    let (wanted, parts) = typed_name(typed)?;
    let name = match parts.as_slice() {
        [name] => {
            if let Some(s) = schema {
                ours(s)?;
            }
            name
        }
        [schema, name] => {
            ours(schema)?;
            name
        }
        _ => return Err(DbError::NotAName),
    };
    let mut stmt = conn
        .prepare(
            "SELECT type, name FROM main.sqlite_schema WHERE name = ?1 COLLATE NOCASE \
             AND type IN ('table', 'view', 'index', 'trigger') ORDER BY type",
        )
        .map_err(read_error)?;
    let rows = stmt.query_map([name], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
    let rows: Vec<(String, String)> = rows.and_then(Iterator::collect).map_err(read_error)?;
    let kind = |t: &str| match t {
        "index" => Wanted::Index,
        "trigger" => Wanted::Trigger,
        _ => Wanted::Relation,
    };
    let mut found: Vec<(String, String)> =
        rows.into_iter().filter(|(t, _)| wanted.is_none_or(|w| w == kind(t))).collect();
    match found.len() {
        0 => Err(DbError::NotFound),
        1 => {
            let (t, name) = found.remove(0);
            match t.as_str() {
                "index" => index_ddl(conn, &name),
                "trigger" => ddl(conn, &DdlObject::Trigger { schema: SCHEMA.into(), table: String::new(), name }),
                t => relation_ddl(conn, &name, t == "view"),
            }
        }
        _ => {
            let mut kinds: Vec<ObjectKind> = found
                .iter()
                .filter_map(|(t, _)| match t.as_str() {
                    "table" => Some(ObjectKind::Table),
                    "view" => Some(ObjectKind::View),
                    "trigger" => Some(ObjectKind::Trigger),
                    _ => None,
                })
                .collect();
            kinds.sort();
            kinds.dedup();
            Err(DbError::Ambiguous(kinds))
        }
    }
}

/// A typed name's kind word and its parts, each as the name it stands for.
fn typed_name(typed: &str) -> Result<(Option<Wanted>, Vec<String>), DbError> {
    let d = DIALECT;
    let tokens: Vec<Token> = lex_in(typed, d).into_iter().filter(|t| !t.is_trivia()).collect();
    let word = |t: &Token| t.text(typed).to_ascii_lowercase();
    let (wanted, rest) = match tokens.first().map(word).as_deref() {
        Some("table" | "view") if tokens.len() > 1 => (Some(Wanted::Relation), &tokens[1..]),
        Some("index") if tokens.len() > 1 => (Some(Wanted::Index), &tokens[1..]),
        Some("trigger") if tokens.len() > 1 => (Some(Wanted::Trigger), &tokens[1..]),
        _ => (None, &tokens[..]),
    };
    let mut parts = Vec::new();
    for (i, t) in rest.iter().enumerate() {
        let part = i % 2 == 0;
        match (part, t.kind) {
            (true, Tok::Ident | Tok::Keyword) => parts.push(t.text(typed).to_string()),
            (true, Tok::QuotedIdent | Tok::Str) => parts.push(d.unquote(t.text(typed)).ok_or(DbError::NotAName)?),
            (false, Tok::Dot) => {}
            _ => return Err(DbError::NotAName),
        }
    }
    if parts.is_empty() || rest.len() % 2 == 0 {
        return Err(DbError::NotAName);
    }
    Ok((wanted, parts))
}

/// A name token as the name it stands for.
fn name_of(t: &Token, src: &str) -> String {
    match t.kind {
        Tok::QuotedIdent | Tok::Str => DIALECT.unquote_lenient(t.text(src)),
        _ => t.text(src).to_string(),
    }
}

/// The tokens of `src` but whitespace and comments.
fn tokens(src: &str) -> Vec<Token> {
    lex_in(src, DIALECT).into_iter().filter(|t| !t.is_trivia()).collect()
}

fn is_word(t: &Token, src: &str, word: &str) -> bool {
    matches!(t.kind, Tok::Keyword | Tok::Ident) && t.text(src).eq_ignore_ascii_case(word)
}

/// The index of the `)` that closes the `(` at `open` (`None`: not closed).
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate().skip(open) {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The items of the list in parentheses starting at token `open`, each as a range of tokens
/// (split at the commas of its own level).
fn list_items(tokens: &[Token], open: usize) -> Vec<std::ops::Range<usize>> {
    let Some(close) = closing(tokens, open) else { return Vec::new() };
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    for (i, t) in tokens.iter().enumerate().take(close).skip(open + 1) {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => depth = depth.saturating_sub(1),
            Tok::Comma if depth == 0 => {
                items.push(start..i);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < close {
        items.push(start..close);
    }
    items
}

/// The source text from token `a` to token `b` (both included).
fn text_of(src: &str, tokens: &[Token], a: usize, b: usize) -> String {
    src[tokens[a].start..tokens[b].end].to_string()
}

/// A `CREATE TABLE` text's column definitions and table constraints, read with the lexer for
/// what the pragmas do not say.
struct TableText {
    src: String,
    tokens: Vec<Token>,
    items: Vec<std::ops::Range<usize>>,
}

impl TableText {
    fn read(src: &str) -> Self {
        let tokens = tokens(src);
        let open = tokens.iter().position(|t| t.kind == Tok::LParen);
        let items = open.map(|o| list_items(&tokens, o)).unwrap_or_default();
        Self { src: src.to_string(), tokens, items }
    }

    /// The item that defines column `name` (its first token names it).
    fn column(&self, name: &str) -> Option<std::ops::Range<usize>> {
        self.items.iter().find(|r| self.column_name(r).is_some_and(|n| n.eq_ignore_ascii_case(name))).cloned()
    }

    /// The column an item defines; `None` for a table constraint.
    fn column_name(&self, r: &std::ops::Range<usize>) -> Option<String> {
        let first = self.tokens.get(r.start)?;
        let constraint = ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"];
        if first.kind != Tok::QuotedIdent && constraint.iter().any(|w| is_word(first, &self.src, w)) {
            return None;
        }
        Some(name_of(first, &self.src))
    }

    /// The collation column `name` declares (the last `COLLATE x` at the column's own level, as
    /// SQLite reads it); `None` when it declares none.
    fn collation(&self, name: &str) -> Option<String> {
        let r = self.column(name)?;
        let mut depth = 0usize;
        // SQLite uses the last `COLLATE` of a column: `x TEXT COLLATE NOCASE COLLATE BINARY`
        // compares as `BINARY`.
        let mut last = None;
        for i in r.clone() {
            let t = &self.tokens[i];
            match t.kind {
                Tok::LParen => depth += 1,
                Tok::RParen => depth = depth.saturating_sub(1),
                _ if depth == 0 && is_word(t, &self.src, "COLLATE") => {
                    if let Some(c) = self.tokens.get(i + 1).filter(|_| i + 1 < r.end) {
                        last = Some(name_of(c, &self.src));
                    }
                }
                _ => {}
            }
        }
        last
    }

    /// The collation column `name` compares by, as SQLite reads the definition: the last
    /// `COLLATE x` at the column's own level, else `BINARY`; `None` when no item defines it.
    fn compares_by(&self, name: &str) -> Option<String> {
        let r = self.column(name)?;
        let mut depth = 0usize;
        let mut by = "BINARY".to_string();
        for i in r.clone() {
            let t = &self.tokens[i];
            match t.kind {
                Tok::LParen => depth += 1,
                Tok::RParen => depth = depth.saturating_sub(1),
                _ if depth == 0 && is_word(t, &self.src, "COLLATE") => {
                    if let Some(next) = self.tokens.get(i + 1).filter(|_| i + 1 < r.end) {
                        by = name_of(next, &self.src);
                    }
                }
                _ => {}
            }
        }
        Some(by)
    }

    /// The expression of generated column `name` (`AS (expr)` at the column's own level).
    fn generated(&self, name: &str) -> Option<String> {
        let r = self.column(name)?;
        let mut depth = 0usize;
        for i in r.clone() {
            let t = &self.tokens[i];
            match t.kind {
                Tok::LParen => depth += 1,
                Tok::RParen => depth = depth.saturating_sub(1),
                _ if depth == 0 && is_word(t, &self.src, "AS") => {
                    let open = i + 1;
                    if self.tokens.get(open).is_some_and(|t| t.kind == Tok::LParen) {
                        let close = closing(&self.tokens, open)?;
                        return (close > open + 1).then(|| text_of(&self.src, &self.tokens, open + 1, close - 1));
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The `CHECK` constraints, of a column or of the table, in the order written; each named by
    /// its `CONSTRAINT` name (empty without one), with the table's columns it reads.
    fn checks(&self, cols: &[XColumn]) -> Vec<CheckConstraint> {
        let mut out = Vec::new();
        for r in &self.items {
            let own = self.column_name(r);
            let mut depth = 0usize;
            for i in r.clone() {
                let t = &self.tokens[i];
                match t.kind {
                    Tok::LParen => depth += 1,
                    Tok::RParen => depth = depth.saturating_sub(1),
                    _ if depth == 0 && is_word(t, &self.src, "CHECK") => {
                        let open = i + 1;
                        if !self.tokens.get(open).is_some_and(|t| t.kind == Tok::LParen) {
                            continue;
                        }
                        let Some(close) = closing(&self.tokens, open) else { continue };
                        if close <= open + 1 {
                            continue;
                        }
                        let expression = text_of(&self.src, &self.tokens, open + 1, close - 1);
                        let name = if i >= r.start + 2 && is_word(&self.tokens[i - 2], &self.src, "CONSTRAINT") {
                            name_of(&self.tokens[i - 1], &self.src)
                        } else {
                            String::new()
                        };
                        let read: Vec<String> = cols
                            .iter()
                            .filter(|c| {
                                own.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(&c.name))
                                    || self.tokens[open + 1..close].iter().any(|t| {
                                        matches!(t.kind, Tok::Ident | Tok::QuotedIdent | Tok::Keyword)
                                            && name_of(t, &self.src).eq_ignore_ascii_case(&c.name)
                                    })
                            })
                            .map(|c| c.name.clone())
                            .collect();
                        let definition = format!("CHECK ({expression})");
                        out.push(CheckConstraint { name, expression, columns: read, of_column: false, definition });
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

/// The keys of a `CREATE INDEX` text, each as written (with its `COLLATE` and order).
fn index_items(src: &str) -> Vec<String> {
    let tokens = tokens(src);
    let Some(on) = tokens.iter().position(|t| is_word(t, src, "ON")) else { return Vec::new() };
    let Some(open) = tokens.iter().skip(on).position(|t| t.kind == Tok::LParen).map(|i| i + on) else {
        return Vec::new();
    };
    list_items(&tokens, open).into_iter().map(|r| text_of(src, &tokens, r.start, r.end - 1)).collect()
}

/// The condition of a partial index's `WHERE`.
fn index_predicate(src: &str) -> Option<String> {
    let tokens = tokens(src);
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate() {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => depth = depth.saturating_sub(1),
            _ if depth == 0 && is_word(t, src, "WHERE") => {
                let last = tokens.iter().rposition(|t| t.kind != Tok::Semi)?;
                return (last > i).then(|| text_of(src, &tokens, i + 1, last));
            }
            _ => {}
        }
    }
    None
}

/// A trigger from its `CREATE TRIGGER` text: its timing (`BEFORE` when it says none), its event
/// with the columns of `UPDATE OF`, and its `WHEN` condition. SQLite's triggers are all `FOR
/// EACH ROW`.
fn trigger_of(name: String, src: String) -> Trigger {
    let tokens = tokens(&src);
    let at = |w: &str| tokens.iter().position(|t| is_word(t, &src, w));
    let begin = at("BEGIN").unwrap_or(tokens.len());
    let head = &tokens[..begin];
    let has = |w: &str| head.iter().any(|t| is_word(t, &src, w));
    let timing = if has("INSTEAD") {
        TriggerTiming::InsteadOf
    } else if has("AFTER") {
        TriggerTiming::After
    } else {
        TriggerTiming::Before
    };
    let mut events = Vec::new();
    let mut update_columns = Vec::new();
    for (i, t) in head.iter().enumerate() {
        let event = match () {
            _ if is_word(t, &src, "INSERT") => TriggerEvent::Insert,
            _ if is_word(t, &src, "DELETE") => TriggerEvent::Delete,
            _ if is_word(t, &src, "UPDATE") => TriggerEvent::Update,
            _ => continue,
        };
        if event == TriggerEvent::Update && head.get(i + 1).is_some_and(|t| is_word(t, &src, "OF")) {
            for t in head[i + 2..].iter().take_while(|t| !is_word(t, &src, "ON")) {
                if t.kind != Tok::Comma {
                    update_columns.push(DIALECT.quote_ident(&name_of(t, &src)));
                }
            }
        }
        events.push(event);
        break;
    }
    let condition = head
        .iter()
        .position(|t| is_word(t, &src, "WHEN"))
        .filter(|w| *w + 1 < begin)
        .map(|w| text_of(&src, &tokens, w + 1, begin - 1));
    Trigger {
        name,
        timing,
        events,
        for_each_row: true,
        function: String::new(),
        enabled: true,
        update_columns,
        condition,
        definition: src,
    }
}

mod keys;

#[cfg(test)]
mod tests;
