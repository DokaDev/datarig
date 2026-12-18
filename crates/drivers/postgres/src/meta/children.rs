//! The tables of a schema whose rows a read of another of its tables reads too
//! (`DbCommand::LoadChildren`): the partitions of a partitioned table and the children of a
//! table others inherit from, each with the tables of the schema it is read with, nearest first.
//! `pg_inherits` also links the partitions of a partitioned index: only tables (plain,
//! partitioned, foreign) are followed. Read on the metadata session, in one catalog read of its
//! own ([`super::read`]), never opening a table.

use datarig_core::driver::{Children, DbError};
use tokio_postgres::Client;
use tokio_postgres::types::Type;

/// Each table of schema `$1` that inherits, with each table it inherits from at any depth (by
/// its name, and how many steps up) in the same schema; by the table's name, then nearest first.
pub const CHILDREN: &str = "WITH RECURSIVE up(child, parent, depth) AS ( \
       SELECT h.inhrelid, h.inhparent, 1 FROM pg_catalog.pg_inherits h \
       JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) h.inhrelid \
       JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace \
       WHERE n.nspname OPERATOR(pg_catalog.=) $1 \
         AND c.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'p', 'f']::pg_catalog.\"char\"[]) \
       UNION \
       SELECT up.child, h.inhparent, up.depth OPERATOR(pg_catalog.+) 1 FROM up \
       JOIN pg_catalog.pg_inherits h ON h.inhrelid OPERATOR(pg_catalog.=) up.parent) \
     SELECT c.relname::pg_catalog.text, p.relname::pg_catalog.text FROM up \
     JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) up.child \
     JOIN pg_catalog.pg_class p ON p.oid OPERATOR(pg_catalog.=) up.parent \
     WHERE p.relnamespace OPERATOR(pg_catalog.=) c.relnamespace \
       AND p.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'p', 'f']::pg_catalog.\"char\"[]) \
     ORDER BY 1, up.depth, 2";

/// The children of the tables of `schema` ([`Children`]).
pub(crate) async fn load_children(client: &Client, schema: &str) -> Result<Children, DbError> {
    let rows = super::read(client, CHILDREN, &[(&schema, Type::TEXT)]).await?;
    let mut out = Children::new();
    for r in rows {
        let parents: &mut Vec<String> = out.entry(r.get(0)).or_default();
        let parent: String = r.get(1);
        // A table reached twice (inherited along two ways) is listed once, at its nearest.
        if !parents.contains(&parent) {
            parents.push(parent);
        }
    }
    Ok(out)
}
