//! The keys of one table that make an order total (`DbCommand::LoadTableKeys`): what a sorted
//! table tab appends as its tie-breaker. Asked for by the app on its own (a table tab opening),
//! so it must never disturb another session: it reads `pg_class`, `pg_namespace`, `pg_index` and
//! `pg_attribute` by the table's name and nothing else. No function that opens the relation
//! (`pg_get_indexdef`, `pg_get_expr`, a `regclass` cast of a name) is called, so no lock is
//! taken on the table and none is waited for: an `ALTER TABLE` holding it does not stop the
//! read, and the read does not stop the `ALTER TABLE`.
//!
//! A unique index counts when it is on whole columns (no expression), for every row (no
//! predicate), checked at once (not deferred) and valid, and compares each column as an
//! `ORDER BY` of it does (the column's collation, and the btree class the server picks for the
//! column's type: its own default, else the one of a type it converts to without a function);
//! only its key columns count (not those of `INCLUDE`). The other unique keys count only when all their columns are `NOT NULL`.
//!
//! With them comes, per column, whether its collation is deterministic (`pg_collation`, by the
//! column's `attcollation`; a column of no collation is): a pattern without case (`ILIKE`) is
//! written only on such a column, the server refuses it on another. And the table's columns in
//! its order ([`OrderKeys::columns`]): each one's type (`format_type`, which reads `pg_type`;
//! with its modifier only when the server's own procedure writes that, as a type's own
//! `typmodout` may be any code), `NOT NULL`, and whether a primary or a foreign key constraint
//! names it (`pg_constraint`, by its column numbers).

use super::read;
use datarig_core::driver::DbError;
use datarig_core::driver::keys::{CatalogColumn, OrderKeys};
use tokio_postgres::Client;
use tokio_postgres::types::Type;

/// The pick of the default class among `cands (oid, exact, preferred)`, as PostgreSQL's
/// `GetDefaultOpClass` does: the class of exactly the type; else the only one whose type is the
/// preferred type of the column type's category; else the only one; else none (`NULL`).
macro_rules! pick {
    () => {
        "COALESCE(
          (SELECT (pg_catalog.array_agg(c.oid))[1] FROM cands c WHERE c.exact HAVING pg_catalog.count(*) OPERATOR(pg_catalog.=) 1),
          (SELECT (pg_catalog.array_agg(c.oid))[1] FROM cands c WHERE c.preferred HAVING pg_catalog.count(*) OPERATOR(pg_catalog.=) 1),
          (SELECT (pg_catalog.array_agg(c.oid))[1] FROM cands c HAVING pg_catalog.count(*) OPERATOR(pg_catalog.=) 1))"
    };
}

/// Whether key column `k.k` of index `i`, the column `a`, is compared by the index as an
/// `ORDER BY` of the column compares it: in the column's collation, with the btree class the
/// server picks for its type ([`pick!`]). A fragment of a statement on `pg_index i` and
/// `pg_attribute a`, with `k.k` the column's place in the index (from 0).
macro_rules! same_order {
    () => {
        concat!(
            "i.indcollation[k.k] OPERATOR(pg_catalog.=) a.attcollation AND EXISTS (
      WITH RECURSIVE dom (t, base) AS (
        SELECT ty.oid, ty.typbasetype FROM pg_catalog.pg_type ty WHERE ty.oid OPERATOR(pg_catalog.=) a.atttypid
        UNION ALL
        SELECT ty.oid, ty.typbasetype FROM dom JOIN pg_catalog.pg_type ty ON ty.oid OPERATOR(pg_catalog.=) dom.base WHERE dom.base OPERATOR(pg_catalog.<>) 0
      ), defaults AS (
        SELECT d.oid, d.opcintype FROM pg_catalog.pg_opclass d
        JOIN pg_catalog.pg_am m ON m.oid OPERATOR(pg_catalog.=) d.opcmethod
        WHERE m.amname OPERATOR(pg_catalog.=) 'btree' AND d.opcdefault
      )
      SELECT 1 FROM dom b
      JOIN pg_catalog.pg_type bt ON bt.oid OPERATOR(pg_catalog.=) b.t
      WHERE b.base OPERATOR(pg_catalog.=) 0 AND i.indclass[k.k] OPERATOR(pg_catalog.=) (
        -- Every default btree class the base type is binary compatible with, as the server
        -- collects them: its own, the polymorphic one an enum (`anyenum`) or an array
        -- (`anyarray`) matches, and those of types it converts to implicitly without a
        -- function. Ranges match none here (not taken as the same order).
        WITH cands (oid, exact, preferred) AS (
          SELECT d.oid, d.opcintype OPERATOR(pg_catalog.=) b.t, pt.typispreferred AND pt.typcategory OPERATOR(pg_catalog.=) bt.typcategory
          FROM defaults d JOIN pg_catalog.pg_type pt ON pt.oid OPERATOR(pg_catalog.=) d.opcintype
          WHERE d.opcintype OPERATOR(pg_catalog.=) b.t
             OR (bt.typtype OPERATOR(pg_catalog.=) 'e' AND d.opcintype OPERATOR(pg_catalog.=) 'pg_catalog.anyenum'::pg_catalog.regtype)
             OR (bt.typelem OPERATOR(pg_catalog.<>) 0 AND bt.typlen OPERATOR(pg_catalog.=) -1 AND bt.typcategory OPERATOR(pg_catalog.=) 'A'
                 AND d.opcintype OPERATOR(pg_catalog.=) 'pg_catalog.anyarray'::pg_catalog.regtype)
             OR EXISTS (SELECT 1 FROM pg_catalog.pg_cast cs
                        WHERE cs.castsource OPERATOR(pg_catalog.=) b.t AND cs.casttarget OPERATOR(pg_catalog.=) d.opcintype
                          AND cs.castmethod OPERATOR(pg_catalog.=) 'b' AND cs.castcontext OPERATOR(pg_catalog.=) 'i')
        )
        SELECT ",
            pick!(),
            "\n      ))"
        )
    };
}

/// [`pick!`] as text: the live tests run it on candidates of their own.
pub const PICK: &str = pick!();

/// One row per usable unique index of the table, or one row with NULL index columns when it has
/// none; no row when there is no such table. Columns: whether reading it reads other tables'
/// rows (inheritance children of a plain table), whether the index is the primary key, its key
/// columns in order, whether they are all `NOT NULL`; then the table's columns and whether the
/// collation of each is deterministic, and what else [`Described`] says of each (the same on
/// every row).
pub const ORDER_KEYS: &str = concat!(
    "SELECT c.relhassubclass AND c.relkind OPERATOR(pg_catalog.=) 'r', x.indisprimary, x.columns, x.not_null, d.names, d.deterministic,
       d.types, d.attnotnull, d.pk, d.fk, d.name_collated
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace
LEFT JOIN LATERAL (
  SELECT i.indisprimary,
         pg_catalog.array_agg(a.attname::pg_catalog.text ORDER BY k.k) AS columns,
         pg_catalog.bool_and(a.attnotnull) AS not_null
  FROM pg_catalog.pg_index i
  CROSS JOIN LATERAL pg_catalog.generate_series(0, i.indnkeyatts OPERATOR(pg_catalog.-) 1) AS k(k)
  JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) i.indrelid AND a.attnum OPERATOR(pg_catalog.=) i.indkey[k.k]
  WHERE i.indrelid OPERATOR(pg_catalog.=) c.oid AND i.indisunique AND i.indimmediate AND i.indisvalid
    AND i.indpred IS NULL AND i.indexprs IS NULL
  GROUP BY i.indexrelid, i.indisprimary, i.indnkeyatts
  -- Every key column found (an expression's place, 0, has none), each compared as an ORDER BY
  -- of the column compares it: in the column's collation, with the operator class an ORDER BY
  -- picks for its type (a key unique only under another collation or class proves nothing).
  -- The class is picked as the server picks a default one ([`PICK`]) among the classes the
  -- type, its domains resolved, is binary compatible with. Anything else (a range, no single
  -- class) is not taken as the same order.
  HAVING pg_catalog.count(*) OPERATOR(pg_catalog.=) i.indnkeyatts
    AND pg_catalog.bool_and(",
    same_order!(),
    ")
) x ON true
LEFT JOIN LATERAL (
  -- Per column, in the table's order: whether its collation is deterministic (a column of no
  -- collation, 0, is), its type as the server writes it, NOT NULL, and whether it is part of
  -- the primary key or of a foreign key (constraints by their column numbers).
  SELECT pg_catalog.array_agg(a.attname::pg_catalog.text ORDER BY a.attnum) AS names,
         pg_catalog.array_agg(co.collisdeterministic IS NOT FALSE ORDER BY a.attnum) AS deterministic,
         -- A type's modifier is written by its `typmodout` procedure (an array's, by its
         -- element type's): taken only when that is the server's own (an object number below
         -- 16384, `FirstNormalObjectId`), else the type is written without it, so that no
         -- procedure of a user's or an extension's runs here. Every comparison names the
         -- server's own operator on `oid`s: another one in the path (`>=(oid, integer)`) would
         -- be a closer match than a cast.
         pg_catalog.array_agg(pg_catalog.format_type(a.atttypid, CASE WHEN NOT EXISTS (
           SELECT 1 FROM pg_catalog.pg_type t
           WHERE (t.oid OPERATOR(pg_catalog.=) a.atttypid OR t.oid OPERATOR(pg_catalog.=) (
               SELECT e.typelem FROM pg_catalog.pg_type e WHERE e.oid OPERATOR(pg_catalog.=) a.atttypid))
             AND t.typmodout::pg_catalog.oid OPERATOR(pg_catalog.>=) 16384::pg_catalog.oid
         ) THEN a.atttypmod END) ORDER BY a.attnum) AS types,
         pg_catalog.array_agg(a.attnotnull ORDER BY a.attnum) AS attnotnull,
         pg_catalog.array_agg(EXISTS (
           SELECT 1 FROM pg_catalog.pg_constraint k
           WHERE k.conrelid OPERATOR(pg_catalog.=) c.oid AND k.contype OPERATOR(pg_catalog.=) 'p' AND a.attnum OPERATOR(pg_catalog.=) ANY (k.conkey)
         ) ORDER BY a.attnum) AS pk,
         pg_catalog.array_agg(EXISTS (
           SELECT 1 FROM pg_catalog.pg_constraint k
           WHERE k.conrelid OPERATOR(pg_catalog.=) c.oid AND k.contype OPERATOR(pg_catalog.=) 'f' AND a.attnum OPERATOR(pg_catalog.=) ANY (k.conkey)
         ) ORDER BY a.attnum) AS fk,
         -- A `name` (19; a domain, as the type under it) of another collation than the type's own
         -- `\"C\"` (950), looked at only where the column has one.
         pg_catalog.array_agg(CASE WHEN a.attcollation OPERATOR(pg_catalog.=) 0::pg_catalog.oid
             OR a.attcollation OPERATOR(pg_catalog.=) 950::pg_catalog.oid THEN false ELSE (
           WITH RECURSIVE b(id, under) AS (
             SELECT t.oid, t.typbasetype FROM pg_catalog.pg_type t WHERE t.oid OPERATOR(pg_catalog.=) a.atttypid
             UNION ALL
             SELECT u.oid, u.typbasetype FROM b JOIN pg_catalog.pg_type u ON u.oid OPERATOR(pg_catalog.=) b.under)
           SELECT pg_catalog.bool_or(b.id OPERATOR(pg_catalog.=) 19::pg_catalog.oid) FROM b) END ORDER BY a.attnum) AS name_collated
  FROM pg_catalog.pg_attribute a
  LEFT JOIN pg_catalog.pg_collation co ON co.oid OPERATOR(pg_catalog.=) a.attcollation
  WHERE a.attrelid OPERATOR(pg_catalog.=) c.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped
) d ON true
WHERE n.nspname OPERATOR(pg_catalog.=) $1 AND c.relname OPERATOR(pg_catalog.=) $2 AND c.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'p', 'f', 'v', 'm']::pg_catalog.\"char\"[])"
);

/// One row of [`ORDER_KEYS`]: `(inherited, primary, columns, all NOT NULL, the table's
/// columns, whether each one's collation is deterministic)`, then the table's columns
/// ([`Described`]).
type RawRow =
    (bool, Option<bool>, Option<Vec<String>>, Option<bool>, Option<Vec<String>>, Option<Vec<bool>>, Described);

/// Per column of the table, in its order: its type, NOT NULL, part of the primary key, part of
/// a foreign key, a `name` of another collation than its own.
type Described =
    (Option<Vec<String>>, Option<Vec<bool>>, Option<Vec<bool>>, Option<Vec<bool>>, Option<Vec<Option<bool>>>);

/// The table's columns from the names and what [`Described`] says of each: `None` (not known)
/// when the lists do not pair up; none at all for a table of no column (the lists are NULL).
fn columns_of(names: &Option<Vec<String>>, (types, not_null, pk, fk, _): &Described) -> Option<Vec<CatalogColumn>> {
    let (Some(names), Some(types), Some(not_null), Some(pk), Some(fk)) = (names, types, not_null, pk, fk) else {
        let none = names.is_none() && types.is_none() && not_null.is_none() && pk.is_none() && fk.is_none();
        return none.then(Vec::new);
    };
    let n = names.len();
    if [types.len(), not_null.len(), pk.len(), fk.len()].iter().any(|&l| l != n) {
        return None;
    }
    Some(
        (0..n)
            .map(|i| CatalogColumn {
                name: names[i].clone(),
                type_name: types[i].clone(),
                not_null: not_null[i],
                primary_key: pk[i],
                foreign_key: fk[i],
                invisible: false,
                json: false,
            })
            .collect(),
    )
}

/// The rows of [`ORDER_KEYS`] as the keys.
/// No row: there is no such table ([`DbError::NotFound`]).
pub(crate) fn keys_of(rows: Vec<RawRow>) -> Result<OrderKeys, DbError> {
    let Some(first) = rows.first() else { return Err(DbError::NotFound) };
    let mut keys = OrderKeys { inherited: first.0, columns: columns_of(&first.4, &first.6), ..OrderKeys::default() };
    // One answer per column, or none taken (not known).
    if let (Some(names), Some(det)) = (&first.4, &first.5)
        && names.len() == det.len()
    {
        keys.deterministic = names.iter().cloned().zip(det.iter().copied()).collect();
    }
    if let (Some(names), Some(named)) = (&first.4, &first.6.4)
        && names.len() == named.len()
    {
        keys.name_collated =
            names.iter().zip(named).filter(|(_, n)| **n == Some(true)).map(|(c, _)| c.clone()).collect();
    }
    for (_, primary, columns, not_null, ..) in rows {
        let (Some(primary), Some(columns)) = (primary, columns) else { continue };
        if columns.is_empty() {
            continue;
        }
        if primary {
            keys.primary_key = columns;
        } else if not_null == Some(true) && !keys.unique_not_null.contains(&columns) {
            keys.unique_not_null.push(columns);
        }
    }
    keys.unique_not_null.sort();
    Ok(keys)
}

/// Read the keys of `schema.table` ([`ORDER_KEYS`], in a read-only transaction of its own) on a
/// server of version `version` (`server_version_num`).
pub(crate) async fn load_order_keys(
    client: &Client,
    schema: &str,
    table: &str,
    version: u32,
) -> Result<OrderKeys, DbError> {
    let rows = read(client, ORDER_KEYS, &[(&schema, Type::TEXT), (&table, Type::TEXT)]).await?;
    let keys = keys_of(
        rows.iter()
            .map(|r| {
                (
                    r.get(0),
                    r.get(1),
                    r.get(2),
                    r.get(3),
                    r.get(4),
                    r.get(5),
                    (r.get(6), r.get(7), r.get(8), r.get(9), r.get(10)),
                )
            })
            .collect(),
    )?;
    Ok(OrderKeys { like_nondeterministic: Some(like_nondeterministic(version)), ..keys })
}

/// Whether a server of version `version` takes `LIKE` on a nondeterministic collation: since 18
/// (`ILIKE` and the regular expressions still refuse it).
pub(crate) fn like_nondeterministic(version: u32) -> bool {
    version >= 180_000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(c: &[&str]) -> Option<Vec<String>> {
        Some(c.iter().map(|s| s.to_string()).collect())
    }

    /// No description of the columns (the lists did not come).
    fn none() -> Described {
        (None, None, None, None, None)
    }

    #[test]
    fn the_columns_come_in_the_tables_order_with_their_types_and_keys() {
        let described: Described = (
            cols(&["integer", "character varying(20)", "bigint"]),
            Some(vec![true, false, false]),
            Some(vec![true, false, false]),
            Some(vec![false, false, true]),
            Some(vec![Some(false), Some(true), Some(false)]),
        );
        let row =
            (false, Some(true), cols(&["id"]), Some(true), cols(&["id", "name", "owner"]), None, described.clone());
        let k = keys_of(vec![row]).unwrap();
        let col = |name: &str, type_name: &str, not_null, primary_key, foreign_key| CatalogColumn {
            name: name.into(),
            type_name: type_name.into(),
            not_null,
            primary_key,
            foreign_key,
            invisible: false,
            json: false,
        };
        assert_eq!(
            k.columns,
            Some(vec![
                col("id", "integer", true, true, false),
                col("name", "character varying(20)", false, false, false),
                col("owner", "bigint", false, false, true),
            ])
        );
        assert_eq!(k.name_collated, ["name".to_string()].into());
        // Lists that do not pair up: not known, never a shorter list.
        let short = (cols(&["integer"]), described.1.clone(), described.2.clone(), described.3.clone(), None);
        assert_eq!(columns_of(&cols(&["id", "name", "owner"]), &short), None);
        assert_eq!(columns_of(&None, &described), None);
        // A table of no column: known, none.
        assert_eq!(columns_of(&None, &none()), Some(Vec::new()));
        // Nothing that opens the relation reads them.
        for part in [
            "pg_catalog.format_type(a.atttypid, CASE WHEN NOT EXISTS (",
            "k.contype OPERATOR(pg_catalog.=) 'p'",
            "k.contype OPERATOR(pg_catalog.=) 'f'",
        ] {
            assert!(ORDER_KEYS.contains(part), "{part}");
        }
        // A modifier only where the server's own procedure writes it: of the type and of an
        // array's element type; never the modifier passed as it is.
        for part in [
            "WHERE (t.oid OPERATOR(pg_catalog.=) a.atttypid OR t.oid OPERATOR(pg_catalog.=) (",
            "SELECT e.typelem FROM pg_catalog.pg_type e WHERE e.oid OPERATOR(pg_catalog.=) a.atttypid))",
            "AND t.typmodout::pg_catalog.oid OPERATOR(pg_catalog.>=) 16384::pg_catalog.oid",
            ") THEN a.atttypmod END) ORDER BY a.attnum) AS types",
        ] {
            assert!(ORDER_KEYS.contains(part), "{part}");
        }
        assert!(!ORDER_KEYS.contains("format_type(a.atttypid, a.atttypmod)"));
    }

    /// A key counts only where it compares each column as an ORDER BY of it does, and on whole,
    /// immediate, valid, full keys (the live test reads such tables).
    #[test]
    fn the_read_keeps_only_keys_an_order_by_compares_alike() {
        for part in [
            "i.indcollation[k.k] OPERATOR(pg_catalog.=) a.attcollation",
            "WHERE m.amname OPERATOR(pg_catalog.=) 'btree' AND d.opcdefault",
            "WITH cands (oid, exact, preferred) AS (",
            "AND cs.castmethod OPERATOR(pg_catalog.=) 'b' AND cs.castcontext OPERATOR(pg_catalog.=) 'i'",
            "'pg_catalog.anyenum'::pg_catalog.regtype",
            "'pg_catalog.anyarray'::pg_catalog.regtype",
            "pt.typispreferred AND pt.typcategory OPERATOR(pg_catalog.=) bt.typcategory",
            "ty.typbasetype",
            "i.indimmediate AND i.indisvalid",
            "i.indpred IS NULL AND i.indexprs IS NULL",
            "pg_catalog.generate_series(0, i.indnkeyatts OPERATOR(pg_catalog.-) 1)",
            "co.collisdeterministic IS NOT FALSE",
            "LEFT JOIN pg_catalog.pg_collation co ON co.oid OPERATOR(pg_catalog.=) a.attcollation",
            "a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped",
        ] {
            assert!(ORDER_KEYS.contains(part), "{part}");
        }
        // One pick, after every candidate is collected (no class of a kind decided first).
        assert_eq!(ORDER_KEYS.matches(PICK).count(), 1);
        assert_eq!(ORDER_KEYS.matches("COALESCE").count(), 1);
        // Nothing that opens the relation.
        for f in ["pg_get_", "::regclass", "::pg_catalog.regclass", "pg_relation_size", "pg_total_relation_size"] {
            assert!(!ORDER_KEYS.contains(f), "{f}");
        }
    }

    #[test]
    fn the_rows_give_the_primary_key_and_the_not_null_unique_keys() {
        let names = cols(&["id", "email", "nick"]);
        let det = Some(vec![true, true, false]);
        let rows = vec![
            (false, Some(false), cols(&["email"]), Some(true), names.clone(), det.clone(), none()),
            (false, Some(true), cols(&["id"]), Some(true), names.clone(), det.clone(), none()),
            (false, Some(false), cols(&["nick"]), Some(false), names.clone(), det.clone(), none()),
        ];
        let k = keys_of(rows).unwrap();
        assert_eq!(k.primary_key, ["id"]);
        assert_eq!(k.unique_not_null, vec![vec!["email".to_string()]]);
        assert!(!k.inherited);
        let want = [("email", true), ("id", true), ("nick", false)].map(|(c, d)| (c.to_string(), d));
        assert_eq!(k.deterministic, want.into_iter().collect());
        // A table without a usable key: one row without an index, its columns still read.
        let k = keys_of(vec![(true, None, None, None, cols(&["a"]), Some(vec![false]), none())]).unwrap();
        let deterministic = [("a".to_string(), false)].into_iter().collect();
        assert_eq!(k, OrderKeys { inherited: true, deterministic, columns: None, ..OrderKeys::default() });
        // Answers that do not pair up with the columns: none taken (not known).
        let k = keys_of(vec![(false, None, None, None, cols(&["a", "b"]), Some(vec![true]), none())]).unwrap();
        assert!(k.deterministic.is_empty());
        // No such table: not found, never "no key".
        assert_eq!(keys_of(Vec::new()), Err(DbError::NotFound));
    }

    #[test]
    fn like_takes_a_nondeterministic_collation_from_18() {
        assert!(!like_nondeterministic(120_000));
        assert!(!like_nondeterministic(170_006));
        assert!(like_nondeterministic(180_000));
        assert!(like_nondeterministic(190_001));
    }
}
