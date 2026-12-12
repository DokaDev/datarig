//! The key catalogue from what the connect key read reads per table ([`super::keys`]).
//!
//! A table's id is its place in the file's list of tables and views (by name). Besides the marks
//! the catalogue keeps what the relations graph needs:
//!
//! * Whether each column is `NOT NULL`: as declared, and the rowid's alias (a lone `INTEGER
//!   PRIMARY KEY` with no index of its own) too, which is never NULL.
//! * How each column compares: by the collation its definition declares (the last `COLLATE` at
//!   the column's own level, as SQLite reads it), else `BINARY`. The pragmas do not say it; the
//!   table's `CREATE` text does, and SQLite itself reads it from that text when it opens the
//!   file. A column the text does not define as a column (a virtual table's) is not known.
//!   Neither is a link column whose affinity differs from its target column's: SQLite converts
//!   a value to the parent's affinity before it looks the parent up, so the child's `'1'` and
//!   `'01'` (text) both reference the parent's `1` (integer), and two rows that a unique child
//!   key keeps apart may reference one parent.
//! * Each table's primary key (in the key's order) and its unique keys (unique indexes on whole
//!   columns with no `WHERE`, in the index's order). A key whose index compares a column by
//!   another collation than the column's own is left out: under a `BINARY` index on a `NOCASE`
//!   column, `a` and `A` are two rows the column takes for equal. When a column's collation is
//!   not known, only a `BINARY` index on it counts.
//! * Every foreign key as a [`Link`] by name (`main` and the parent's name as the file keeps
//!   it, or as written when the file has no such table), with no name (SQLite's have none). A
//!   link is [`LinkState::CheckedOnWrite`] when the connection that read it has `foreign_keys`
//!   on, else [`LinkState::Declared`]: SQLite checks a foreign key only on a connection that
//!   turned the checks on, a setting of each connection, not of the file.
//!
//! The file holds every table there is, and names compare as SQLite compares them (ASCII case
//! ignored).

use super::{SCHEMA, TableText, Tok, XColumn, XIndex, XKey, is_word, rowid_alias};
use crate::values::kind_of;
use datarig_core::driver::ValueKind;
use datarig_core::driver::keys::{
    Collation, Generated, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links, NameRule, TypesAlike,
};
use datarig_core::driver::structure::ForeignKey;
use std::collections::BTreeMap;

/// One table or view of the file, as the connect key read reads it.
pub(super) struct Listed {
    /// Its id in the catalogue.
    pub id: u32,
    pub name: String,
    pub view: bool,
    /// Its `CREATE` text.
    pub sql: Option<String>,
    pub columns: Vec<XColumn>,
    /// Its indexes, each with its key columns in order (read for a unique index with no
    /// `WHERE`; empty for the others).
    pub indexes: Vec<(XIndex, Vec<XKey>)>,
    /// Its foreign keys, each with its target named as the file keeps it.
    pub foreign: Vec<ForeignKey>,
}

/// Whether a foreign key is checked, by whether the connection checks foreign keys.
pub(super) fn link_state(checks_on: bool) -> LinkState {
    if checks_on { LinkState::CheckedOnWrite } else { LinkState::Declared }
}

/// The catalogue of `tables`; `checks_on`: the connection that read them has `foreign_keys` on.
pub(super) fn catalog(tables: Vec<Listed>, checks_on: bool) -> KeyCatalog {
    let mut out = KeyCatalog::default();
    out.set_names(NameRule::Sqlite);
    out.set_every_table();
    let mut links = Vec::new();
    // Every column's collation and affinity, by table id and column number, set once the links
    // are known.
    let mut compare: BTreeMap<(u32, i16), (Option<String>, ValueKind)> = BTreeMap::new();
    for t in tables {
        let id = t.id;
        let number = |cid: i64| i16::try_from(cid).ok();
        out.add_table(id, SCHEMA, &t.name, t.columns.iter().filter_map(|c| Some((number(c.cid)?, c.name.clone()))));
        if t.view {
            out.set_view(id);
            continue;
        }
        let pk: Vec<i16> = t.columns.iter().filter(|c| c.pk > 0).filter_map(|c| number(c.cid)).collect();
        out.mark(id, &pk, KeyKind::Primary);
        for c in t.columns.iter().filter(|c| matches!(c.hidden, 2 | 3)) {
            if let Some(n) = number(c.cid) {
                out.set_generated(id, n, Generated::Expression);
            }
        }
        let text = t.sql.as_deref().map(TableText::read).filter(|d| !virtual_table(d));
        let strict = text.as_ref().is_some_and(strict);
        let mut in_pk: Vec<&XColumn> = t.columns.iter().filter(|c| c.pk > 0).collect();
        in_pk.sort_by_key(|c| c.pk);
        let indexes: Vec<XIndex> = t.indexes.iter().map(|(ix, _)| ix.clone()).collect();
        // A `WITHOUT ROWID` table's primary key has an index of its own, so it is never taken
        // for the rowid's alias; its columns read `NOT NULL` already.
        let alias = rowid_alias(false, &in_pk, &indexes);
        let mut collations: Vec<(i64, Option<String>)> = Vec::new();
        for c in &t.columns {
            let Some(n) = number(c.cid) else { continue };
            out.set_not_null(id, n, c.not_null || (alias && c.pk > 0));
            let collation = text.as_ref().and_then(|d| d.compares_by(&c.name)).map(|s| s.to_ascii_uppercase());
            compare.insert((id, n), (collation.clone(), affinity(&c.type_name, strict)));
            collations.push((c.cid, collation));
        }
        // Whether index key `k` compares as its column does.
        let compares_as_column = |k: &XKey| {
            let by = k.collation.as_deref().unwrap_or("BINARY");
            match collations.iter().find(|(cid, _)| *cid == k.cid).and_then(|(_, c)| c.as_deref()) {
                Some(own) => by.eq_ignore_ascii_case(own),
                None => by.eq_ignore_ascii_case("BINARY"),
            }
        };
        let mut sets = KeySets::default();
        let pk_index = t.indexes.iter().find(|(ix, _)| ix.origin == "pk");
        let pk_compares = pk_index.is_none_or(|(_, keys)| !keys.is_empty() && keys.iter().all(compares_as_column));
        if !in_pk.is_empty() && pk_compares {
            sets.primary = in_pk.iter().map(|c| number(c.cid)).collect();
        }
        let from_of =
            |name: &str| t.columns.iter().find(|c| c.name.eq_ignore_ascii_case(name)).and_then(|c| number(c.cid));
        for fk in t.foreign {
            let from: Vec<i16> = fk.columns.iter().filter_map(|c| from_of(c)).collect();
            out.mark(id, &from, KeyKind::Foreign);
            // SQLite refuses a key on a column the table does not have: every column is found.
            if from.len() != fk.columns.len() {
                out.set_keys_unknown(id);
                continue;
            }
            links.push(Link {
                name: None,
                table: id,
                columns: from,
                target: LinkTarget::Named { schema: SCHEMA.to_string(), table: fk.ref_table, columns: fk.ref_columns },
                state: link_state(checks_on),
                // `g d` compares as the key does; the other way, a pair of two affinities has no
                // collation (below).
                types: TypesAlike::BOTH,
            });
        }
        for (ix, keys) in &t.indexes {
            if !ix.unique || ix.partial || ix.origin == "pk" {
                continue;
            }
            if keys.is_empty() || keys.iter().any(|k| k.cid < 0) {
                continue;
            }
            let cids: Vec<i16> = keys.iter().filter_map(|k| number(k.cid)).collect();
            out.mark(id, &cids, KeyKind::Unique);
            if cids.len() == keys.len() && keys.iter().all(compares_as_column) {
                sets.unique.push(cids);
            }
        }
        out.set_key_sets(id, sets);
    }
    // A link column of another affinity than its target column compares as it does not.
    for l in &links {
        let LinkTarget::Named { schema, table, columns } = &l.target else { continue };
        let Some(parent) = out.table_id(schema, table) else { continue };
        for (c, target) in l.columns.iter().zip(columns) {
            let Some(p) = out.column_number(parent, target) else { continue };
            let of = |key| compare.get(&key).map(|(_, affinity)| *affinity);
            if of((l.table, *c)) != of((parent, p))
                && let Some((collation, _)) = compare.get_mut(&(l.table, *c))
            {
                *collation = None;
            }
        }
    }
    for ((id, n), (collation, _)) in compare {
        if let Some(name) = collation {
            out.set_collation(id, n, Collation::Named(name));
        }
    }
    out.set_links(Links::Read(links));
    out
}

/// The affinity a declared type gives, by SQLite's rules: as the kind its values read as
/// ([`kind_of`]), with no type at all the `BLOB` affinity (bytes), not `NUMERIC`; `ANY` has none
/// either in a `STRICT` table, and is `NUMERIC` in any other.
fn affinity(declared: &str, strict: bool) -> ValueKind {
    let declared = declared.trim();
    let none = declared.is_empty() || (strict && declared.eq_ignore_ascii_case("ANY"));
    if none { ValueKind::Bytes } else { kind_of(declared) }
}

/// Whether `text` is of a `STRICT` table: the word is among the options after its columns.
fn strict(text: &TableText) -> bool {
    let end = text.tokens.iter().rposition(|t| t.kind == Tok::RParen).map_or(0, |i| i + 1);
    text.tokens[end..].iter().any(|t| is_word(t, &text.src, "STRICT"))
}

/// Whether `text` is a `CREATE VIRTUAL TABLE`, whose list is the module's arguments, not columns.
fn virtual_table(text: &TableText) -> bool {
    text.tokens.get(1).is_some_and(|t| is_word(t, &text.src, "VIRTUAL"))
}

#[cfg(test)]
mod tests;
