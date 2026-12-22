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
    Collation, Generated, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links, TypesAlike,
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
    /// Its collation and how it compares values for equality.
    pub collation: Collation,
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
    /// The types of `columns` and of `target_columns`: a domain as the type under it, a type of
    /// `pg_catalog` (and `citext`) by its name, any other by its number.
    pub types: Vec<Option<String>>,
    pub target_types: Vec<Option<String>>,
}

/// Whether the server checks a foreign key: never, for new rows only, or always.
pub(crate) fn link_state(validated: bool, enforced: bool) -> LinkState {
    match (enforced, validated) {
        (false, _) => LinkState::NotEnforced,
        (true, false) => LinkState::NotValidated,
        (true, true) => LinkState::Enforced,
    }
}

/// Whether a filter finds the rows a key from a column of type `child` to one of type `parent`
/// joins (both as [`ForeignRow::types`] has them), each way. The key is checked with an operator
/// of the parent's type; a filter reads the value shown as a literal of the type of the column
/// it is on. So `char` pads (`'ab   '` is no `text` `'ab'`), `name` cuts a longer value, `date`
/// drops the time, `float4` reads `0.1` as another number than `float8` does, and a time with a
/// zone depends on the session's. `checked`: every row of the key was checked, so a child value
/// the parent cannot hold is not there.
fn alike(parent: &str, child: &str, checked: bool) -> TypesAlike {
    let text = |t| matches!(t, "text" | "varchar");
    let both = parent == child
        || (text(parent) && text(child))
        || matches!(
            (parent, child),
            ("int2" | "int4" | "int8" | "numeric", "int2" | "int4" | "int8")
                | ("float8", "int2" | "int4")
                | ("float4", "int2")
                | ("inet" | "cidr", "inet" | "cidr")
                | ("bit" | "varbit", "bit" | "varbit")
        );
    if both {
        return TypesAlike::BOTH;
    }
    let referenced = match (parent, child) {
        ("text" | "varchar", "citext" | "name") | ("bpchar" | "name", "varchar") | ("bpchar", "text") => true,
        // Compared whole, where the filter cuts it: the same only for a value that fits.
        ("name", "text") | ("date", "timestamp") => checked,
        ("float8", "int8" | "numeric")
        | ("float4", "float8")
        | ("oid", "int2" | "int4" | "int8")
        | ("timestamp", "date")
        | ("interval", "time")
        | ("macaddr8", "macaddr") => true,
        _ => false,
    };
    let referencing = matches!((parent, child), ("date", "timestamp") | ("macaddr", "macaddr8"));
    TypesAlike { referenced, referencing }
}

/// [`alike`] for every pair of columns of key `f`.
fn types_alike(f: &ForeignRow) -> TypesAlike {
    if f.types.len() != f.columns.len() || f.target_types.len() != f.target_columns.len() {
        return TypesAlike::NEITHER;
    }
    let checked = f.validated && f.enforced;
    f.types.iter().zip(&f.target_types).fold(TypesAlike::BOTH, |all, (c, p)| {
        all.and(match (p, c) {
            (Some(p), Some(c)) => alike(p, c, checked),
            _ => TypesAlike::NEITHER,
        })
    })
}

/// Whether a column of type `ty` with collation `collation` (`None`: not read) is a `name` whose
/// collation is not that type's own `"C"`: a value compared with it is written as a `text`
/// ([`datarig_core::driver::keys::ColumnKeys::name_collated`]).
fn name_collated(ty: &str, collation: Option<&Collation>) -> bool {
    match (ty, collation) {
        ("name", Some(Collation::Named(c) | Collation::PgDeterministic(c))) => c != "\"C\"",
        ("name", _) => true,
        _ => false,
    }
}

/// Whether a filter on a column of type `ty` with collation `collation` (`None`: not read) finds
/// what the key joins: on a `name` of another collation than its own ([`name_collated`]) only
/// where equality is known to be bytewise.
fn filterable(ty: &str, collation: Option<&Collation>) -> bool {
    !name_collated(ty, collation) || matches!(collation, Some(Collation::PgDeterministic(_)))
}

/// [`types_alike`] of key `f`, and neither way where the filter would be on a column a filter
/// does not find the key's rows on ([`filterable`]): the parent's for the referenced rows, the
/// child's for the referencing ones. Nor to a parent whose values are compared as `text`
/// ([`name_collated`]) from a `varchar`: the key's own check cuts a longer value to a `name`, which
/// a `text` is not. `collation`: a column's, by table and number.
fn link_types(f: &ForeignRow, collation: impl Fn(u32, i16) -> Option<Collation>) -> TypesAlike {
    let mut t = types_alike(f);
    let can = |table: u32, cols: &[i16], types: &[Option<String>]| {
        cols.iter()
            .zip(types)
            .all(|(&c, ty)| ty.as_deref().is_some_and(|ty| filterable(ty, collation(table, c).as_ref())))
    };
    let whole = f.target_columns.iter().zip(&f.target_types).zip(&f.types).all(|((&c, parent), child)| {
        let as_text = parent.as_deref().is_some_and(|ty| name_collated(ty, collation(f.target, c).as_ref()));
        !as_text || matches!(child.as_deref(), Some("name" | "text"))
    });
    t.referenced &= whole && can(f.target, &f.target_columns, &f.target_types);
    t.referencing &= can(f.table, &f.columns, &f.types);
    t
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
    // Each column's collation, for the links below.
    let mut collations: BTreeMap<(u32, i16), Collation> = BTreeMap::new();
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
            collations.insert((id, c.number), c.collation.clone());
            keys.set_collation(id, c.number, c.collation);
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
            for (table, cols, types) in
                [(f.table, &f.columns, &f.types), (f.target, &f.target_columns, &f.target_types)]
            {
                for (&c, ty) in cols.iter().zip(types) {
                    if ty.as_deref().is_some_and(|ty| name_collated(ty, collations.get(&(table, c)))) {
                        keys.set_name_collated(table, c);
                    }
                }
            }
            Link {
                types: link_types(&f, |t, c| collations.get(&(t, c)).cloned()),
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
