//! The key catalogue from the rows of the connect key read ([`super::keys`]).
//!
//! A table's id in the catalogue is its `object_id`. Besides the marks the catalogue keeps what
//! the relations graph needs: whether each column is `NOT NULL` and its collation, each table's
//! primary key and unique keys (unique indexes and constraints on whole columns that are not
//! disabled and have no filter, each in its order, without included columns), and every foreign
//! key as a [`Link`] to the table and columns it references by id (`referenced_object_id`,
//! `referenced_column_id`). A link is [`LinkState::Disabled`] when the server does not check it
//! (`NOCHECK CONSTRAINT`), else [`LinkState::NotTrusted`] when rows from before it was checked
//! again were not (`WITH NOCHECK`), else [`LinkState::Enforced`].
//!
//! The server shows a user only the objects it has some permission on: the catalogue holds the
//! tables the user can see. A key on such a table still names the table it references by id
//! when the user cannot see that one, and the graph shows it as a table it cannot name; the keys
//! of the tables the user cannot see are not known.

use super::ListedColumn;
use datarig_core::driver::keys::{
    Collation, Generated, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links, TypesAlike,
};
use std::collections::BTreeMap;

/// A primary key or unique index on whole columns of a listed table or view.
pub(crate) struct IndexRow {
    /// The table's `object_id`.
    pub table: i32,
    pub primary: bool,
    /// Disabled (`ALTER INDEX … DISABLE`): the server does not keep it.
    pub disabled: bool,
    /// Its key columns in the key's order (`key_ordinal`).
    pub columns: Vec<i16>,
}

/// A foreign key, its columns in the key's order (`constraint_column_id`).
pub(crate) struct ForeignRow {
    pub name: String,
    /// The `object_id` of the table it is on.
    pub table: i32,
    pub columns: Vec<i16>,
    /// The `object_id` of the table it references.
    pub target: i32,
    pub target_columns: Vec<i16>,
    pub disabled: bool,
    pub not_trusted: bool,
}

/// Whether the server checks a foreign key: not at all, for new rows only, or always.
pub(crate) fn link_state(disabled: bool, not_trusted: bool) -> LinkState {
    match (disabled, not_trusted) {
        (true, _) => LinkState::Disabled,
        (false, true) => LinkState::NotTrusted,
        (false, false) => LinkState::Enforced,
    }
}

/// The catalogue of the rows of the three statements: `columns` grouped by table (as the
/// statement orders them), `indexes` and `foreign` each in the order they come.
pub(crate) fn catalog(columns: Vec<ListedColumn>, indexes: Vec<IndexRow>, foreign: Vec<ForeignRow>) -> KeyCatalog {
    let mut keys = KeyCatalog::default();
    // The key sets of every table (not of a view), filled below.
    let mut sets: BTreeMap<u32, KeySets> = BTreeMap::new();
    let mut at = 0;
    while at < columns.len() {
        let first = &columns[at];
        let end = columns[at..].iter().position(|c| c.object != first.object).map_or(columns.len(), |n| at + n);
        let own = &columns[at..end];
        at = end;
        let Ok(id) = u32::try_from(first.object) else { continue };
        keys.add_table(
            id,
            &first.schema,
            &first.table,
            own.iter().filter_map(|c| c.column.clone().map(|(n, name, _)| (n, name))),
        );
        if first.view {
            keys.set_view(id);
        } else {
            sets.insert(id, KeySets::default());
        }
        for c in own {
            let Some((n, ..)) = &c.column else { continue };
            if c.generated != Generated::No {
                keys.set_generated(id, *n, c.generated);
            }
            keys.set_not_null(id, *n, c.not_null);
            keys.set_collation(id, *n, c.collation.clone().map_or(Collation::None, Collation::Named));
        }
    }
    for i in indexes {
        let Ok(id) = u32::try_from(i.table) else { continue };
        keys.mark(id, &i.columns, if i.primary { KeyKind::Primary } else { KeyKind::Unique });
        if let Some(s) = sets.get_mut(&id).filter(|_| !i.disabled) {
            if i.primary {
                s.primary = Some(i.columns);
            } else {
                s.unique.push(i.columns);
            }
        }
    }
    for (id, s) in sets {
        keys.set_key_sets(id, s);
    }
    let links = foreign
        .into_iter()
        .filter_map(|f| {
            let (table, target) = (u32::try_from(f.table).ok()?, u32::try_from(f.target).ok()?);
            // A key the user can see is on a listed table; one on a table of a schema the tree
            // does not list stays out, as its marks do.
            keys.table(table)?;
            keys.mark(table, &f.columns, KeyKind::Foreign);
            Some(Link {
                name: Some(f.name),
                table,
                columns: f.columns,
                target: LinkTarget::Id { table: target, columns: f.target_columns },
                state: link_state(f.disabled, f.not_trusted),
                // The server takes a key only between columns of one type, length, scale and
                // collation (an alias type counts as the type it names).
                types: TypesAlike::BOTH,
            })
        })
        .collect();
    keys.set_links(Links::Read(links));
    keys
}

#[cfg(test)]
mod tests;
