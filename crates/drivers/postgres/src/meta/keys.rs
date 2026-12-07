//! The key catalogue from the rows of the connect key read ([`super::load_keys`]).
//!
//! Besides the marks it keeps what the relations graph needs: whether each column is `NOT NULL`
//! and its collation, each table's primary key and unique keys (valid unique indexes on whole
//! columns that compare each key column as the column does, each in its order, without
//! `INCLUDE`d columns; every unique index still marks its columns), which partitioned table a partition
//! belongs to, and every foreign key as a [`Link`] to the table and columns it references by id
//! (`confrelid`, `confkey`). A link is [`LinkState::NotEnforced`] when the server never checks
//! it (PostgreSQL 18), else [`LinkState::NotValidated`] when rows from before it were not
//! checked (`NOT VALID`), else [`LinkState::Enforced`].
//!
//! `pg_catalog` lists every table of the database, whatever the user's privileges: the
//! catalogue holds every table outside the system schemas ([`KeyCatalog::set_every_table`]). A
//! link to a table it does not hold could only be to a table of a system schema, which the
//! graph shows as a table it cannot name.

use datarig_core::driver::keys::{
    Collation, Generated, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links,
};
use std::collections::BTreeMap;

/// A column of a table or view (`KEY_COLUMNS`).
pub(crate) struct ColumnRow {
    pub table: u32,
    pub schema: String,
    pub name: String,
    pub number: i16,
    pub column: String,
    pub generated: Generated,
    pub view: bool,
    pub not_null: bool,
    /// Its collation's name; `None`: its type takes no collation.
    pub collation: Option<String>,
    /// The partitioned table the table is a partition of.
    pub partition_of: Option<u32>,
}

/// A unique index on whole columns (`KEY_INDEXES`).
pub(crate) struct IndexRow {
    pub table: u32,
    pub primary: bool,
    /// Its columns in the index's order: the key's, then the `INCLUDE`d ones.
    pub columns: Vec<i16>,
    /// How many of `columns` are the key's.
    pub key_columns: i16,
    /// It keeps the rows unique as the columns compare: valid, and each key column compared in
    /// the column's collation with the default operator class of its type.
    pub comparable: bool,
}

/// A foreign key (`KEY_FOREIGN`).
pub(crate) struct ForeignRow {
    pub table: u32,
    pub columns: Vec<i16>,
    pub name: String,
    pub target: u32,
    pub target_columns: Vec<i16>,
    pub validated: bool,
    pub enforced: bool,
}

/// Whether the server checks a foreign key: never, for new rows only, or always.
pub(crate) fn link_state(validated: bool, enforced: bool) -> LinkState {
    match (enforced, validated) {
        (false, _) => LinkState::NotEnforced,
        (true, false) => LinkState::NotValidated,
        (true, true) => LinkState::Enforced,
    }
}

/// The catalogue of the rows of the three statements, each in the order they come.
pub(crate) fn catalog(columns: Vec<ColumnRow>, indexes: Vec<IndexRow>, foreign: Vec<ForeignRow>) -> KeyCatalog {
    // A table and its columns, in the order they come.
    struct Table {
        schema: String,
        name: String,
        view: bool,
        partition_of: Option<u32>,
        columns: Vec<ColumnRow>,
    }
    let mut tables: BTreeMap<u32, Table> = BTreeMap::new();
    for c in columns {
        let t = tables.entry(c.table).or_insert_with(|| Table {
            schema: c.schema.clone(),
            name: c.name.clone(),
            view: c.view,
            partition_of: c.partition_of,
            columns: Vec::new(),
        });
        t.columns.push(c);
    }
    let mut keys = KeyCatalog::default();
    // The key sets of every table (not of a view), filled below.
    let mut sets: BTreeMap<u32, KeySets> = BTreeMap::new();
    for (id, t) in tables {
        keys.add_table(id, &t.schema, &t.name, t.columns.iter().map(|c| (c.number, c.column.clone())));
        if t.view {
            keys.set_view(id);
        } else {
            sets.insert(id, KeySets::default());
        }
        if let Some(parent) = t.partition_of {
            keys.set_partition_of(id, parent);
        }
        for c in t.columns {
            if c.generated != Generated::No {
                keys.set_generated(id, c.number, c.generated);
            }
            keys.set_not_null(id, c.number, c.not_null);
            keys.set_collation(id, c.number, c.collation.map_or(Collation::None, Collation::Named));
        }
    }
    for i in indexes {
        let kind = if i.primary { KeyKind::Primary } else { KeyKind::Unique };
        keys.mark(i.table, &i.columns, kind);
        if let Some(s) = sets.get_mut(&i.table).filter(|_| i.comparable) {
            let n = usize::try_from(i.key_columns).unwrap_or(0).min(i.columns.len());
            let key = i.columns[..n].to_vec();
            if i.primary {
                s.primary = Some(key);
            } else {
                s.unique.push(key);
            }
        }
    }
    for (id, s) in sets {
        keys.set_key_sets(id, s);
    }
    let links = foreign
        .into_iter()
        .map(|f| {
            keys.mark(f.table, &f.columns, KeyKind::Foreign);
            Link {
                name: Some(f.name),
                table: f.table,
                columns: f.columns,
                target: LinkTarget::Id { table: f.target, columns: f.target_columns },
                state: link_state(f.validated, f.enforced),
            }
        })
        .collect();
    keys.set_links(Links::Read(links));
    keys.set_every_table();
    keys
}

#[cfg(test)]
mod tests;
