//! The *meta* connection: schemas, relations and columns for the explorer tree and completion,
//! the key constraints of the tables (`Capabilities::key_metadata`), and one table's structure
//! when its node opens (`Capabilities::structure`, [`structure`]). Every read reports its
//! failure: a catalog or key list that could not be read is never sent as an empty one.
//!
//! Every read is one unnamed statement, parsed, bound and run in one round trip
//! (`Client::query_typed`): nothing depends on a statement prepared in an earlier transaction,
//! which a pooler in transaction mode may have run on another server connection.
//!
//! A lookup never waits on another session: every read runs in a transaction of its own whose
//! `lock_timeout` is short ([`read`]), so a read that would wait for a lock (a catalog locked
//! by a `VACUUM FULL`, a table an `ALTER TABLE` holds) gives up with [`DbError::Locked`] instead
//! of hanging, and of holding up the sessions queued behind it. The structure also checks for
//! such a lock before it asks for one ([`structure`]).

use crate::connect::db_error;
use crate::link::{Link, Next};
use datarig_core::driver::keys::{Collation, Generated, KeyCatalog};
use datarig_core::driver::structure::RelationStats;
use datarig_core::driver::{
    ApplyError, ApplyFailure, DbCommand, DbError, DbEvent, Routine, SchemaObjects, SchemaRoutines, Signature,
};
use datarig_core::sql::complete::{Catalog, ColumnInfo, Relation};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, Row};

/// The estimates of rows and size of the relations of a CTE `roots (oid, kind)` (`kind` its
/// `relkind` as text), as CTEs to follow it in a `WITH RECURSIVE`: `stats (root, known_rows,
/// est_rows, known_size, bytes)`, one row per root with storage of its own or through its
/// partitions; `stats_rows!` and `stats_bytes!` read it (`LEFT JOIN stats s`). The rules are
/// the table structure's ([`structure`]) and the explorer's list of a schema's objects alike:
///
/// * `heaps` are the relations whose statistics are a root's: itself (a table, a materialized
///   view), or a partitioned table's leaf partitions (found in `pg_inherits`, at any depth);
/// * a heap's rows are `reltuples` (the last `VACUUM` or `ANALYZE`), or the live rows the
///   cumulative statistics count (`n_live_tup` of `pg_stat_all_tables`, read with
///   `pg_stat_get_live_tuples`) when they are more than twice as many: rows added since count
///   before the next `ANALYZE`. Only then, as the counters are estimates too: they start again
///   from 0 when the statistics are reset (a crash, `pg_stat_reset`) while `reltuples` stays,
///   and they count again the rows an `ANALYZE` saw that a session had not reported yet (at
///   most as many as it saw). Rows deleted since count at the next `ANALYZE`;
/// * rows are counted only where every heap has an estimate (`reltuples` `-1`: never vacuumed
///   or analyzed), and the size where every one has statistics of its own (the same, unless its
///   own `relpages` is set, by a `CREATE INDEX`; a foreign table has no storage): its indexes and
///   its TOAST table's index have pages from their creation on, which are not its size;
/// * the size is `relpages` of the heaps, their TOAST tables and all their indexes, times
///   `block_size`, each heap's grown as its rows did since `reltuples` (its pages hold as many
///   rows each as they did then, as the planner assumes), in whole pages.
///
/// It reads `pg_class`, `pg_inherits`, `pg_index` and the cumulative statistics only, and locks
/// no relation (the functions that give the exact size, `pg_total_relation_size` and
/// `pg_partition_tree`, lock each one and wait behind an `ALTER TABLE` or a `VACUUM FULL`).
/// Indexes are found in one pass, grouped by heap, never looked up per heap: the planned cost
/// stays linear in the catalog, under `jit_above_cost` with thousands of relations, for a table
/// of thousands of partitions and for a schema of thousands of tables.
macro_rules! stats_ctes {
    () => {
        "tree AS (
  SELECT r.oid AS root, r.oid FROM roots r WHERE r.kind OPERATOR(pg_catalog.=) 'p'
  UNION ALL
  SELECT tree.root, i.inhrelid FROM pg_catalog.pg_inherits i JOIN tree ON i.inhparent OPERATOR(pg_catalog.=) tree.oid
), heaps AS (
  SELECT m.root, h.oid, h.relkind, h.reltuples::pg_catalog.float8 AS reltuples, h.relpages::pg_catalog.int8 AS relpages,
         h.reltoastrelid, pg_catalog.pg_stat_get_live_tuples(h.oid)::pg_catalog.float8 AS live
  FROM (SELECT r.oid AS root, r.oid FROM roots r WHERE r.kind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'm'])
        UNION ALL SELECT tree.root, tree.oid FROM tree) m
  JOIN pg_catalog.pg_class h ON h.oid OPERATOR(pg_catalog.=) m.oid
  WHERE h.relkind OPERATOR(pg_catalog.<>) 'p'
), index_pages AS (
  SELECT x.root, x.heap, pg_catalog.sum(ic.relpages)::pg_catalog.int8 AS pages
  FROM (SELECT y.root, y.oid AS heap, y.oid FROM heaps y
        UNION ALL SELECT y.root, y.oid, y.reltoastrelid FROM heaps y) x
  JOIN pg_catalog.pg_index i ON i.indrelid OPERATOR(pg_catalog.=) x.oid
  JOIN pg_catalog.pg_class ic ON ic.oid OPERATOR(pg_catalog.=) i.indexrelid
  GROUP BY x.root, x.heap
), sized AS (
  SELECT h.root, h.relkind, h.reltuples, h.relpages,
         CASE WHEN h.live OPERATOR(pg_catalog.>) (2 OPERATOR(pg_catalog.*) h.reltuples)
                   AND h.reltuples OPERATOR(pg_catalog.>=) 0 THEN h.live
              WHEN h.reltuples OPERATOR(pg_catalog.>=) 0 THEN h.reltuples END
           AS est_rows,
         (h.relpages OPERATOR(pg_catalog.+) coalesce(t.relpages, 0) OPERATOR(pg_catalog.+) coalesce(ix.pages, 0))
           ::pg_catalog.float8 AS pages
  FROM heaps h
  LEFT JOIN pg_catalog.pg_class t ON t.oid OPERATOR(pg_catalog.=) h.reltoastrelid
  LEFT JOIN index_pages ix ON ix.root OPERATOR(pg_catalog.=) h.root AND ix.heap OPERATOR(pg_catalog.=) h.oid
), stats AS (
  SELECT z.root, pg_catalog.bool_and(z.est_rows IS NOT NULL) AS known_rows,
         pg_catalog.sum(z.est_rows)::pg_catalog.float8 AS est_rows,
         pg_catalog.bool_and(z.relkind OPERATOR(pg_catalog.=) 'f' OR z.reltuples OPERATOR(pg_catalog.>=) 0
                             OR z.relpages OPERATOR(pg_catalog.>) 0) AS known_size,
         pg_catalog.round(pg_catalog.sum(CASE WHEN z.reltuples OPERATOR(pg_catalog.>) 0
             THEN z.pages OPERATOR(pg_catalog.*) z.est_rows OPERATOR(pg_catalog./) z.reltuples ELSE z.pages END))
           ::pg_catalog.int8
           OPERATOR(pg_catalog.*) pg_catalog.current_setting('block_size')::pg_catalog.int8 AS bytes
  FROM sized z
  GROUP BY z.root
)"
    };
}

/// The row estimate of a root of kind `kind` joined to its `stats_ctes!` row as `s`: `-1`
/// unknown, `NULL` without storage (a view, a foreign table). A partitioned table without
/// partitions (no heaps, no row) has none: 0.
macro_rules! stats_rows {
    ($kind:literal) => {
        concat!(
            "CASE WHEN ",
            $kind,
            " OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'm', 'p']) \
             THEN CASE WHEN s.root IS NULL THEN 0 WHEN s.known_rows THEN s.est_rows ELSE -1 END END"
        )
    };
}

/// The size estimate in bytes, as `stats_rows!`: `NULL` unknown or without storage.
macro_rules! stats_bytes {
    ($kind:literal) => {
        concat!(
            "CASE WHEN ",
            $kind,
            " OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'm', 'p']) \
             THEN CASE WHEN s.root IS NULL THEN 0 WHEN s.known_size THEN s.bytes END END"
        )
    };
}

#[macro_use]
pub(crate) mod structure;
pub(crate) mod children;
pub(crate) mod ddl;
pub(crate) mod extension_functions;
pub(crate) mod keys;
pub(crate) mod monitor;
#[macro_use]
pub(crate) mod order_keys;
pub(crate) mod type_kinds;

/// The schemas the explorer and completion leave out: the system's own, TOAST and temporary
/// ones. A fragment of a statement on `pg_namespace n`.
macro_rules! hidden_schemas {
    () => {
        "n.nspname OPERATOR(pg_catalog.<>) ALL (ARRAY['pg_catalog', 'information_schema']::pg_catalog.name[]) \
         AND NOT (n.nspname OPERATOR(pg_catalog.~~) 'pg\\_toast%') \
         AND NOT (n.nspname OPERATOR(pg_catalog.~~) 'pg\\_temp%')"
    };
}

/// See [`BEGIN_READ`].
macro_rules! names_as_catalogue {
    () => {
        "SELECT pg_catalog.set_config('search_path', \
       CASE WHEN pg_catalog.current_setting('search_path') OPERATOR(pg_catalog.=) '' THEN 'pg_catalog' \
       ELSE pg_catalog.concat('pg_catalog, ', pg_catalog.current_setting('search_path')) END, true)"
    };
}

/// What each read starts with: its own read-only transaction at `READ COMMITTED` (never the
/// session's default level: at `SERIALIZABLE` the read would take predicate locks that others
/// can fail on, wait for a safe snapshot when the default is also `DEFERRABLE`, and be refused
/// on a standby; one statement sees what was committed when it started either way), whose
/// waits for a lock end after 2 s, without JIT compilation (PostgreSQL 11 and later:
/// `set_config(…, true)` is a `SET LOCAL` the older servers, which have no `jit`, skip). A
/// catalog read is short, but a catalog of some thousand relations can raise its planned cost
/// over `jit_above_cost`, and compiling it costs far more than running it.
///
/// The reads name every operator, function and type they use with its schema
/// (`OPERATOR(pg_catalog.=)`, `pg_catalog.sum`, `::pg_catalog.int8`): PostgreSQL takes the best
/// match of the argument types among all the schemas of the path, so an operator of another
/// schema that matches the types exactly (`oid >= integer`) would be chosen over the server's
/// own wherever the path lists that schema. The path itself stays the session's, with
/// `pg_catalog` put first: what `format_type` and `regclass` show as visible, and which object a
/// name the user typed stands for, is what the session sees. All of this ends with
/// the transaction, so nothing is left on a server connection a pooler hands to another client.
pub const BEGIN_READ: &str = concat!(
    "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; SET LOCAL lock_timeout = '2s'; ",
    names_as_catalogue!(),
    "; SELECT pg_catalog.set_config('jit', 'off', true) \
     WHERE pg_catalog.current_setting('server_version_num')::int OPERATOR(pg_catalog.>=) 110000"
);

/// The search path of [`BEGIN_READ`], for the rest of the transaction.
pub(crate) const READ_NAMES_AS_CATALOGUE: &str = names_as_catalogue!();

/// Run the catalog read `sql` in a transaction of its own ([`BEGIN_READ`]). The `BEGIN`, the
/// statement and the `COMMIT` go out together (one round trip); a failed statement leaves the
/// transaction aborted, which the `COMMIT` rolls back. A lock wait that timed out (SQLSTATE
/// `55P03`) is [`DbError::Locked`].
pub(crate) async fn read(
    client: &Client,
    sql: &str,
    params: &[(&(dyn ToSql + Sync), Type)],
) -> Result<Vec<Row>, DbError> {
    let (begun, rows, _) =
        tokio::join!(client.batch_execute(BEGIN_READ), client.query_typed(sql, params), client.batch_execute("COMMIT"));
    let error = |e: tokio_postgres::Error| {
        if e.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) { DbError::Locked } else { db_error(&e) }
    };
    begun.map_err(error)?;
    rows.map_err(error)
}

pub(crate) async fn meta_loop(client: Client, mut link: Link, events: UnboundedSender<DbEvent>) {
    let Ok(schemas) = link.guard(None, load_schemas(&client)).await else { return };
    let _ = events.send(DbEvent::Schemas(schemas));
    let Ok(catalog) = link.guard(None, load_catalog(&client)).await else { return };
    let _ = events.send(DbEvent::Catalog(catalog));
    // The server's version, read once per connection: key metadata needs PostgreSQL 12.
    let Ok(version) = link.guard(None, server_version(&client)).await else { return };
    let Ok(keys) = link.guard(None, load_keys(&client, &version)).await else { return };
    let _ = events.send(DbEvent::Keys(keys));
    loop {
        let cmd = match link.next().await {
            // No portal is ever open here.
            Next::Command(DbCommand::ClosePortal { .. }) => continue,
            Next::Command(c) => c,
            Next::Closed => return,
            Next::Lost(error) => {
                let _ = events.send(DbEvent::Lost { error });
                return;
            }
        };
        let request = async {
            match cmd {
                DbCommand::LoadSchemas => DbEvent::Schemas(load_schemas(&client).await),
                DbCommand::LoadObjects { schema } => {
                    let result = load_objects(&client, &schema).await;
                    DbEvent::Objects { schema, result }
                }
                DbCommand::LoadRoutines { schema } => {
                    // It reads `prokind` (11); their DDL asks for 12.
                    let result = match version.clone().and_then(keys_supported) {
                        Ok(()) => load_routines(&client, &schema).await,
                        Err(e) => Err(e),
                    };
                    DbEvent::Routines { schema, result }
                }
                DbCommand::LoadCatalog => DbEvent::Catalog(load_catalog(&client).await),
                DbCommand::LoadKeys => DbEvent::Keys(load_keys(&client, &version).await),
                DbCommand::LoadDatabases => DbEvent::Databases(load_databases(&client).await),
                DbCommand::LoadTypeKinds { oids } => {
                    let result = type_kinds::load_type_kinds(&client, &oids).await;
                    DbEvent::TypeKinds { oids, result }
                }
                DbCommand::LoadExtensionFunctions { extensions } => {
                    let result = extension_functions::load_extension_functions(&client, &extensions).await;
                    DbEvent::ExtensionFunctions { extensions, result }
                }
                DbCommand::LoadStructure { schema, table } => {
                    // It reads `attgenerated` and `pg_partition_tree`, as the keys do (12).
                    let result = match version.clone().and_then(keys_supported) {
                        Ok(()) => structure::load_structure(&client, &schema, &table).await.map(Box::new),
                        Err(e) => Err(e),
                    };
                    DbEvent::Structure { schema, table, result }
                }
                DbCommand::LoadTableKeys { id, schema, table } => {
                    // It reads `indnkeyatts` (11); the key reads ask for 12.
                    let result = match version.clone().and_then(|v| keys_supported(v).map(|()| v)) {
                        Ok(v) => order_keys::load_order_keys(&client, &schema, &table, v).await,
                        Err(e) => Err(e),
                    };
                    DbEvent::TableKeys { id, result }
                }
                DbCommand::LoadDdl { id, object } => {
                    // It reads the structure's parts (12).
                    let result = match version.clone().and_then(keys_supported) {
                        Ok(()) => ddl::load_ddl(&client, &object).await,
                        Err(e) => Err(e),
                    };
                    DbEvent::Ddl { id, result }
                }
                DbCommand::LoadChildren { id, schema } => {
                    DbEvent::Children { id, result: children::load_children(&client, &schema).await }
                }
                // Statements run on a tab's query session, never on the shared metadata one.
                DbCommand::Execute { id, .. }
                | DbCommand::Resume { id, .. }
                | DbCommand::FetchMore { id }
                | DbCommand::ClosePortal { id }
                | DbCommand::EndTx { id, .. } => DbEvent::Failed { id, error: DbError::NotSupported, cancelled: false },
                DbCommand::Count { id, .. } => {
                    DbEvent::Counted { id, result: Err(DbError::NotSupported), snapshot: false }
                }
                DbCommand::GroupCount { id, .. } => {
                    DbEvent::GroupCounted { id, result: Err(DbError::NotSupported), snapshot: false }
                }
                DbCommand::Peek { id, .. } => DbEvent::Peeked { id, result: Err(DbError::NotSupported) },
                DbCommand::Estimate { id, .. } => DbEvent::Estimated { id, result: Err(DbError::NotSupported) },
                DbCommand::CheckRepeat { id, .. } => DbEvent::RepeatChecked { id, result: Err(DbError::NotSupported) },
                DbCommand::LoadPlace { id, .. } => DbEvent::Placed { id, result: Err(DbError::NotSupported) },
                DbCommand::Export { id, .. } => {
                    DbEvent::Exported { id, result: Err(DbError::NotSupported), cancelled: false }
                }
                DbCommand::ApplyEdits { id, .. } => {
                    let why = ApplyError::Db(DbError::NotSupported);
                    DbEvent::Applied { id, result: Err(ApplyFailure { step: None, why }) }
                }
                // The monitor has a session of its own; the app asks a query session whose
                // server session it is, and imports on one.
                cmd @ (DbCommand::PrepareImport { .. }
                | DbCommand::AskKeys { .. }
                | DbCommand::Import { .. }
                | DbCommand::MonitorTick { .. }
                | DbCommand::MonitorQueryText { .. }
                | DbCommand::MonitorReplication { .. }
                | DbCommand::MonitorAction { .. }
                | DbCommand::MonitorFollowUp { .. }
                | DbCommand::ServerSession { .. }
                | DbCommand::SessionQuery { .. }
                | DbCommand::Judged { .. }) => cmd.not_supported(),
            }
        };
        let Ok(ev) = link.guard(None, request).await else { return };
        if events.send(ev).is_err() {
            return;
        }
    }
}

/// The schemas of the explorer, by name.
pub const SCHEMAS: &str =
    concat!("SELECT n.nspname FROM pg_catalog.pg_namespace n WHERE ", hidden_schemas!(), " ORDER BY n.nspname");

async fn load_schemas(client: &Client) -> Result<Vec<String>, DbError> {
    let rows = read(client, SCHEMAS, &[]).await?;
    Ok(rows.iter().map(|r| r.get::<_, String>(0)).collect())
}

/// The databases the user may connect to (templates and databases that refuse connections
/// left out), by name.
pub const DATABASES: &str = "SELECT d.datname::pg_catalog.text FROM pg_catalog.pg_database d \
     WHERE d.datallowconn AND NOT d.datistemplate \
     AND pg_catalog.has_database_privilege(d.datname, 'CONNECT') ORDER BY 1";

async fn load_databases(client: &Client) -> Result<Vec<String>, DbError> {
    let rows = read(client, DATABASES, &[]).await?;
    Ok(rows.iter().map(|r| r.get::<_, String>(0)).collect())
}

/// A schema's relations with the estimates of those with storage (`stats_ctes!`), in one
/// statement.
pub const SCHEMA_OBJECTS: &str = concat!(
    "WITH RECURSIVE roots AS (
  SELECT c.oid, c.relname, c.relkind::pg_catalog.text AS kind
  FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace
  WHERE n.nspname OPERATOR(pg_catalog.=) $1 AND c.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'p', 'f', 'v', 'm']::pg_catalog.\"char\"[])
), ",
    stats_ctes!(),
    "
SELECT r.relname, r.kind, (",
    stats_rows!("r.kind"),
    ")::pg_catalog.float8, (",
    stats_bytes!("r.kind"),
    ")::pg_catalog.int8
FROM roots r LEFT JOIN stats s ON s.root OPERATOR(pg_catalog.=) r.oid
ORDER BY r.relname"
);

async fn load_objects(client: &Client, schema: &str) -> Result<SchemaObjects, DbError> {
    let rows = read(client, SCHEMA_OBJECTS, &[(&schema, Type::TEXT)]).await?;
    let mut out = SchemaObjects::default();
    for r in rows {
        let name: String = r.get(0);
        let kind: String = r.get(1);
        if matches!(kind.as_str(), "r" | "p" | "m") {
            out.stats.insert(name.clone(), relation_stats(r.get(2), r.get(3)));
        }
        match kind.as_str() {
            "m" => {
                out.materialized.insert(name.clone());
                out.views.push(name);
            }
            "v" => out.views.push(name),
            _ => out.tables.push(name),
        }
    }
    Ok(out)
}

/// The types of the input arguments of routine `p` (`pg_proc`), in order, each `schema.type`
/// whatever the search path: what tells the overloads of a name apart, an array of text (`???`,
/// as the server writes it, for a type that is gone). A dot of the schema's own name is `~.` and a
/// `~` is `~~`: `"a.b".c` and `a."b.c"` are two types.
macro_rules! routine_args {
    () => {
        "ARRAY(SELECT coalesce((SELECT pg_catalog.concat( \
             pg_catalog.replace(pg_catalog.replace(tn.nspname::pg_catalog.text, '~', '~~'), '.', '~.'), \
             '.', ty.typname) FROM pg_catalog.pg_type ty \
           JOIN pg_catalog.pg_namespace tn ON tn.oid OPERATOR(pg_catalog.=) ty.typnamespace \
           WHERE ty.oid OPERATOR(pg_catalog.=) a.t), '???') \
         FROM pg_catalog.unnest(p.proargtypes) WITH ORDINALITY a(t, i) ORDER BY a.i)"
    };
}
pub(crate) use routine_args;

/// A schema's procedures and functions (window functions among them), by name and argument
/// types, with the extension each belongs to. Not its aggregates: the server prints no
/// definition of one. It reads catalogs only and locks no relation, whose types and the
/// extensions' members are looked up by index per routine: the cost stays linear in them.
pub const SCHEMA_ROUTINES: &str = concat!(
    "SELECT p.proname::pg_catalog.text, p.prokind OPERATOR(pg_catalog.=) 'p', \
       ARRAY(SELECT pg_catalog.format_type(a.t, NULL) \
         FROM pg_catalog.unnest(p.proargtypes) WITH ORDINALITY a(t, i) ORDER BY a.i) AS types, ",
    routine_args!(),
    ", pg_catalog.pg_get_function_identity_arguments(p.oid), pg_catalog.pg_get_function_result(p.oid), \
       (SELECT e.extname::pg_catalog.text FROM pg_catalog.pg_depend d \
         JOIN pg_catalog.pg_extension e ON e.oid OPERATOR(pg_catalog.=) d.refobjid \
         WHERE d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_proc'::pg_catalog.regclass \
           AND d.objid OPERATOR(pg_catalog.=) p.oid \
           AND d.refclassid OPERATOR(pg_catalog.=) 'pg_catalog.pg_extension'::pg_catalog.regclass \
           AND d.deptype OPERATOR(pg_catalog.=) 'e' LIMIT 1) \
     FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) p.pronamespace \
     WHERE n.nspname OPERATOR(pg_catalog.=) $1 \
       AND p.prokind OPERATOR(pg_catalog.=) ANY (ARRAY['f', 'p', 'w']::pg_catalog.\"char\"[]) \
     ORDER BY p.proname, types"
);

async fn load_routines(client: &Client, schema: &str) -> Result<SchemaRoutines, DbError> {
    let mut out = SchemaRoutines::default();
    for r in read(client, SCHEMA_ROUTINES, &[(&schema, Type::TEXT)]).await? {
        // The server's function has no answer (`NULL`) for a routine it no longer finds: dropped.
        let Some(arguments) = r.get(4) else { continue };
        let signature = Signature { types: r.get(2), args: r.get(3), arguments, result: r.get(5) };
        let routine = Routine { name: r.get(0), signature: Some(signature), extension: r.get(6) };
        if r.get(1) { &mut out.procedures } else { &mut out.functions }.push(routine);
    }
    // Those of extensions after the schema's own, each in the order read.
    out.procedures.sort_by_key(|r| r.extension.is_some());
    out.functions.sort_by_key(|r| r.extension.is_some());
    Ok(out)
}

/// The estimates as `stats_rows!` and `stats_bytes!` read them: a row estimate of `-1` is
/// none yet (never vacuumed or analyzed), which is not "no rows".
pub(crate) fn relation_stats(rows: Option<f64>, bytes: Option<i64>) -> RelationStats {
    RelationStats { rows: rows.filter(|r| *r >= 0.0).map(|r| r.round() as u64), bytes: bytes.map(|b| b.max(0) as u64) }
}

/// The values of each column whose type is an enum, or a domain over one (through domains over
/// domains): the enum's labels in their order. Read with the columns, from `pg_type` and
/// `pg_enum` only, so no relation is locked. An array of an enum has none.
pub(crate) const ENUM_CTES: &str = "WITH RECURSIVE domains AS (
  SELECT t.oid, t.typbasetype AS base FROM pg_catalog.pg_type t WHERE t.typtype OPERATOR(pg_catalog.=) 'd'
  UNION ALL
  SELECT d.oid, t.typbasetype FROM domains d JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) d.base
  WHERE t.typtype OPERATOR(pg_catalog.=) 'd'
), labels AS (
  SELECT e.enumtypid, pg_catalog.array_agg(e.enumlabel::pg_catalog.text ORDER BY e.enumsortorder) AS labels
  FROM pg_catalog.pg_enum e GROUP BY e.enumtypid
), enum_of AS (
  SELECT l.enumtypid AS typ, l.enumtypid AS enum FROM labels l
  UNION ALL
  SELECT d.oid, d.base FROM domains d JOIN labels l ON l.enumtypid OPERATOR(pg_catalog.=) d.base
)";

/// The relations of the completion catalog with their columns (after [`ENUM_CTES`]). The type
/// names are `format_type`'s on the session's path: a type of a schema on it is written without
/// the schema, as the user writes it.
pub const CATALOG: &str = concat!(
    "SELECT n.nspname, c.relname, c.relkind::pg_catalog.text, a.attname, \
     pg_catalog.format_type(a.atttypid, a.atttypmod), l.enumtypid::pg_catalog.int8, l.labels \
     FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace \
     LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) c.oid \
       AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
     LEFT JOIN enum_of eo ON eo.typ OPERATOR(pg_catalog.=) a.atttypid \
     LEFT JOIN labels l ON l.enumtypid OPERATOR(pg_catalog.=) eo.enum \
     WHERE c.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'p', 'f', 'v', 'm']::pg_catalog.\"char\"[]) AND ",
    hidden_schemas!(),
    " ORDER BY n.nspname, c.relname, a.attnum"
);

async fn load_catalog(client: &Client) -> Result<Catalog, DbError> {
    let schemas = load_schemas(client).await?;
    let sql = format!("{ENUM_CTES} {CATALOG}");
    let rows = read(client, &sql, &[]).await?;
    let mut relations: Vec<Relation> = Vec::new();
    // Columns of one enum share its labels.
    let mut enums: HashMap<i64, Arc<[String]>> = HashMap::new();
    for r in rows {
        let (schema, name): (String, String) = (r.get(0), r.get(1));
        let is_new = relations.last().is_none_or(|l| l.schema != schema || l.name != name);
        if is_new {
            let kind: String = r.get(2);
            relations.push(Relation { schema, name, is_view: matches!(kind.as_str(), "v" | "m"), columns: Vec::new() });
        }
        if let (Some(col), Some(ty)) = (r.get::<_, Option<String>>(3), r.get::<_, Option<String>>(4))
            && let Some(rel) = relations.last_mut()
        {
            let mut column = ColumnInfo::new(col, ty);
            if let (Some(oid), Some(labels)) = (r.get::<_, Option<i64>>(5), r.get::<_, Option<Vec<String>>>(6)) {
                column.values = Some(enums.entry(oid).or_insert_with(|| labels.into()).clone());
            }
            rel.columns.push(column);
        }
    }
    Ok(Catalog { schemas, relations })
}

/// `server_version_num` (`120000` for 12.0).
async fn server_version(client: &Client) -> Result<u32, DbError> {
    let row = client
        .query_typed_one("SELECT pg_catalog.current_setting('server_version_num')::int", &[])
        .await
        .map_err(|e| db_error(&e))?;
    Ok(row.get::<_, i32>(0).max(0) as u32)
}

/// Key metadata reads `attgenerated`, which PostgreSQL has since 12.
fn keys_supported(version: u32) -> Result<(), DbError> {
    if version < 120_000 { Err(DbError::ServerTooOld) } else { Ok(()) }
}

/// The columns of the tables and views outside the system schemas ([`load_keys`]): with
/// whether each is `NOT NULL`, its collation (NULL for a type that takes none, `attcollation`
/// 0; else as `COLLATE` would name it: a collation of `pg_catalog` by its name, another with its
/// schema) and, for a partition, the table it is a partition of.
pub const KEY_COLUMNS: &str = concat!(
    "SELECT c.oid, n.nspname, c.relname, a.attnum, a.attname, a.attgenerated::pg_catalog.text, \
     a.attidentity::pg_catalog.text, c.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['v', 'm']::pg_catalog.\"char\"[]), \
     a.attnotnull, CASE WHEN co.oid IS NULL THEN NULL \
       WHEN cn.nspname OPERATOR(pg_catalog.=) 'pg_catalog' THEN pg_catalog.quote_ident(co.collname) \
       ELSE pg_catalog.concat(pg_catalog.quote_ident(cn.nspname), '.', pg_catalog.quote_ident(co.collname)) END, \
     inh.inhparent, co.collisdeterministic \
     FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace \
     JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) c.oid \
       AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
     LEFT JOIN pg_catalog.pg_collation co ON co.oid OPERATOR(pg_catalog.=) a.attcollation \
     LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid OPERATOR(pg_catalog.=) co.collnamespace \
     LEFT JOIN pg_catalog.pg_inherits inh ON inh.inhrelid OPERATOR(pg_catalog.=) c.oid AND c.relispartition \
     WHERE c.relkind OPERATOR(pg_catalog.=) ANY (ARRAY['r', 'p', 'f', 'v', 'm']::pg_catalog.\"char\"[]) AND ",
    hidden_schemas!(),
    " ORDER BY c.oid, a.attnum"
);

/// The unique indexes on plain columns of those tables ([`load_keys`]): their columns in the
/// index's order, how many of them are its key (the rest are `INCLUDE`d), and whether it keeps
/// the rows unique as the columns compare: valid (one a failed `CREATE INDEX CONCURRENTLY` left
/// behind does not keep rows unique), and every key column compared as an `ORDER BY` of the
/// column compares it ([`same_order!`]). An index of another collation or operator class
/// (`COLLATE "C"` on a case-blind column) lets in values the column takes for equal. The
/// common case, the default btree class of exactly the column's type, is checked first: it is
/// the class [`same_order!`] picks then, and the full check costs far more per column.
pub const KEY_INDEXES: &str = concat!(
    "SELECT i.indrelid, i.indisprimary, i.indkey::pg_catalog.int2[], i.indnkeyatts, i.indisvalid AND ( \
       SELECT pg_catalog.count(*) OPERATOR(pg_catalog.=) i.indnkeyatts AND pg_catalog.bool_and( \
         (i.indcollation[k.k] OPERATOR(pg_catalog.=) a.attcollation AND EXISTS ( \
           SELECT 1 FROM pg_catalog.pg_opclass d JOIN pg_catalog.pg_am m ON m.oid OPERATOR(pg_catalog.=) d.opcmethod \
           WHERE d.oid OPERATOR(pg_catalog.=) i.indclass[k.k] AND d.opcintype OPERATOR(pg_catalog.=) a.atttypid \
             AND d.opcdefault AND m.amname OPERATOR(pg_catalog.=) 'btree')) OR (",
    same_order!(),
    ")) FROM pg_catalog.generate_series(0, i.indnkeyatts OPERATOR(pg_catalog.-) 1) AS k(k) \
       JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) i.indrelid \
         AND a.attnum OPERATOR(pg_catalog.=) i.indkey[k.k]) \
     FROM pg_catalog.pg_index i \
     JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) i.indrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace \
     WHERE i.indisunique AND i.indpred IS NULL AND i.indexprs IS NULL AND ",
    hidden_schemas!(),
    " ORDER BY i.indrelid, i.indexrelid"
);

/// The types of columns `$columns` of table `$table`, in that order, as [`keys::alike`] takes
/// them: a domain as the type under it (under a domain over a domain too), a type of `pg_catalog`
/// and `citext` by name, any other by its number.
macro_rules! key_types {
    ($table:literal, $columns:literal) => {
        concat!(
            "ARRAY(SELECT CASE WHEN tn.nspname OPERATOR(pg_catalog.=) 'pg_catalog' \
                 OR u.typname OPERATOR(pg_catalog.=) 'citext' THEN u.typname::pg_catalog.text \
               ELSE u.oid::pg_catalog.text END \
             FROM pg_catalog.unnest(",
            $columns,
            ") WITH ORDINALITY k(n, i) JOIN pg_catalog.pg_attribute a \
               ON a.attnum OPERATOR(pg_catalog.=) k.n AND a.attrelid OPERATOR(pg_catalog.=) ",
            $table,
            " JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid \
             JOIN pg_catalog.pg_type u ON u.oid OPERATOR(pg_catalog.=) \
               CASE WHEN t.typbasetype OPERATOR(pg_catalog.=) 0::pg_catalog.oid THEN t.oid ELSE ( \
                 WITH RECURSIVE b(id, under) AS (SELECT t.oid, t.typbasetype \
                   UNION ALL SELECT d.oid, d.typbasetype \
                   FROM b JOIN pg_catalog.pg_type d ON d.oid OPERATOR(pg_catalog.=) b.under) \
                 SELECT b.id FROM b WHERE b.under OPERATOR(pg_catalog.=) 0::pg_catalog.oid) END \
             JOIN pg_catalog.pg_namespace tn ON tn.oid OPERATOR(pg_catalog.=) u.typnamespace",
            " ORDER BY k.i)"
        )
    };
}

/// Their foreign keys ([`load_keys`]), with `$enforced` as whether the server checks each: its
/// table and columns, name, the table and columns it references (`conkey` and `confkey` pair
/// up in the key's order), and whether the rows from before it were checked. A key the server
/// adds on its own for each partition of a referenced partitioned table (its parent is a key
/// of the same table) is left out; a partition's copy of its partitioned table's key is not.
/// Then the types of both lists of columns ([`key_types!`]).
macro_rules! key_foreign {
    ($enforced:literal) => {
        concat!(
            "SELECT con.conrelid, con.conkey, con.conname, con.confrelid, con.confkey, con.convalidated, ",
            $enforced,
            ", ",
            key_types!("con.conrelid", "con.conkey"),
            ", ",
            key_types!("con.confrelid", "con.confkey"),
            " FROM pg_catalog.pg_constraint con \
             JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) con.conrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace \
             WHERE con.contype OPERATOR(pg_catalog.=) 'f' \
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint pc \
               WHERE pc.oid OPERATOR(pg_catalog.=) con.conparentid AND pc.conrelid OPERATOR(pg_catalog.=) con.conrelid) \
             AND ",
            hidden_schemas!(),
            " ORDER BY con.conrelid, con.conname"
        )
    };
}

/// [`key_foreign!`] before PostgreSQL 18: every foreign key is enforced.
pub const KEY_FOREIGN: &str = key_foreign!("true");

/// [`key_foreign!`] on PostgreSQL 18 and later, which has `NOT ENFORCED` (`conenforced`).
pub const KEY_FOREIGN_18: &str = key_foreign!("con.conenforced");

/// The functions outside the system schemas by schema and name, and whether every one of that
/// name there only reads: none is `VOLATILE`, nor is what an aggregate calls (the server keeps
/// an aggregate itself as `IMMUTABLE` whatever it calls).
pub const FUNCTIONS: &str = concat!(
    "SELECT n.nspname::pg_catalog.text, p.proname::pg_catalog.text, \
       pg_catalog.bool_and(p.provolatile OPERATOR(pg_catalog.<>) 'v' AND NOT EXISTS ( \
         SELECT 1 FROM pg_catalog.pg_aggregate g JOIN pg_catalog.pg_proc s ON s.oid OPERATOR(pg_catalog.=) ANY ( \
           ARRAY[g.aggtransfn, g.aggfinalfn, g.aggcombinefn, g.aggmtransfn, g.aggminvtransfn, g.aggmfinalfn] \
             ::pg_catalog.oid[]) \
         WHERE g.aggfnoid::pg_catalog.oid OPERATOR(pg_catalog.=) p.oid AND s.provolatile OPERATOR(pg_catalog.=) 'v')) \
     FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) p.pronamespace \
     WHERE p.prokind OPERATOR(pg_catalog.<>) 'p' AND ",
    hidden_schemas!(),
    " GROUP BY 1, 2"
);

/// The foreign key statement for server version `version` (`server_version_num`).
fn key_foreign(version: u32) -> &'static str {
    if version >= 180_000 { KEY_FOREIGN_18 } else { KEY_FOREIGN }
}

/// The tables and views outside the system schemas with their columns (and which of them are
/// generated: `attgenerated`, `attidentity`, PostgreSQL 12 or later), and their keys: the
/// primary key and the unique keys (from their indexes: full ones on plain columns, so unique
/// constraints and unique indexes alike), and the foreign keys. Every column of a composite key
/// is marked. The same three statements read what the relations graph needs
/// ([`keys::catalog`]). With them, once per read of the keys, which functions only read
/// ([`FUNCTIONS`]): what a run needs to know of the functions it calls costs no query then.
async fn load_keys(client: &Client, version: &Result<u32, DbError>) -> Result<KeyCatalog, DbError> {
    let version = version.clone()?;
    keys_supported(version)?;
    let columns = read(client, KEY_COLUMNS, &[])
        .await?
        .into_iter()
        .map(|r| keys::ColumnRow {
            table: r.get(0),
            schema: r.get(1),
            name: r.get(2),
            number: r.get(3),
            column: r.get(4),
            generated: match (r.get::<_, &str>(5), r.get::<_, &str>(6)) {
                // `s` stored, `v` virtual (PostgreSQL 18).
                ("s" | "v", _) => Generated::Expression,
                (_, "a") => Generated::IdentityAlways,
                _ => Generated::No,
            },
            view: r.get(7),
            not_null: r.get(8),
            collation: match r.get::<_, Option<String>>(9) {
                Some(name) if r.get::<_, bool>(11) => Collation::PgDeterministic(name),
                Some(name) => Collation::Named(name),
                None => Collation::None,
            },
            partition_of: r.get(10),
        })
        .collect();
    let indexes = read(client, KEY_INDEXES, &[])
        .await?
        .into_iter()
        .map(|r| keys::IndexRow {
            table: r.get(0),
            primary: r.get(1),
            columns: r.get(2),
            key_columns: r.get(3),
            comparable: r.get(4),
        })
        .collect();
    let foreign = read(client, key_foreign(version), &[])
        .await?
        .into_iter()
        .map(|r| keys::ForeignRow {
            table: r.get(0),
            columns: r.get(1),
            name: r.get(2),
            target: r.get(3),
            target_columns: r.get(4),
            validated: r.get(5),
            enforced: r.get(6),
            types: r.get(7),
            target_types: r.get(8),
        })
        .collect();
    let mut keys = keys::catalog(columns, indexes, foreign);
    // Not read, no function is known to only read: the keys are there all the same.
    for r in read(client, FUNCTIONS, &[]).await.unwrap_or_default() {
        keys.add_function(r.get(0), r.get(1), r.get(2));
    }
    Ok(keys)
}

#[cfg(test)]
mod path_names;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_enforced_is_read_from_postgresql_18() {
        assert_eq!(key_foreign(170_011), KEY_FOREIGN);
        assert_eq!(key_foreign(179_999), KEY_FOREIGN);
        assert_eq!(key_foreign(180_000), KEY_FOREIGN_18);
        assert_eq!(key_foreign(190_002), KEY_FOREIGN_18);
        assert!(KEY_FOREIGN.contains("con.convalidated, true, ARRAY("), "{KEY_FOREIGN}");
        assert!(!KEY_FOREIGN.contains("conenforced"), "{KEY_FOREIGN}");
        assert_eq!(KEY_FOREIGN_18, KEY_FOREIGN.replace("con.convalidated, true", "con.convalidated, con.conenforced"));
    }

    #[test]
    fn key_metadata_needs_postgresql_12() {
        assert_eq!(keys_supported(110_022), Err(DbError::ServerTooOld));
        assert_eq!(keys_supported(96_024), Err(DbError::ServerTooOld));
        assert_eq!(keys_supported(120_000), Ok(()));
        assert_eq!(keys_supported(170_011), Ok(()));
    }
}
