//! One table's structure (`DbCommand::LoadStructure`): a single catalog statement that builds
//! the whole structure as one JSON document on the server, so opening a table's node costs
//! one round trip. It reads the catalog only (never the table), and it never waits for a lock
//! another session holds or waits for:
//!
//! * the row and size estimates are the statistics in `pg_class` and the cumulative statistics,
//!   as the explorer's list of a schema's objects has them (`stats_ctes!`: no lock on any
//!   relation);
//! * the server deparses defaults, check constraints, indexes and trigger conditions only
//!   against the open table: `pg_get_expr` with a relation, `pg_get_indexdef`, and
//!   `pg_get_constraintdef` of a check and `pg_get_triggerdef` of a trigger with `WHEN` lock the
//!   table (`AccessShareLock`, PostgreSQL 17). They run only when `pg_locks` shows no
//!   `AccessExclusiveLock` on the table, held or asked for (the only mode that conflicts); when
//!   there is one the statement answers `locked` and asks for no lock ([`DbError::Locked`]).
//!   One taken between that check and the deparsing ends the wait after the metadata session's
//!   `lock_timeout` (the same error).
//!
//! The rest (`regclass`, `format_type`, the catalogs' own rows, `pg_get_constraintdef` of a
//! key) takes no lock on the table: an index key's order, operator class and collation come
//! from `pg_index` (not `pg_get_indexdef`), as do the table's columns each key and `INCLUDE`
//! column is (`indkey`, 0 for an expression); a trigger's `UPDATE OF` columns from `tgattr`. Its
//! `WHEN` condition only `pg_get_triggerdef` prints ([`when_condition`]). A column's enum labels
//! (through domains over one) and its collation come from `pg_type`, `pg_enum` and
//! `pg_collation`.
//!
//! A foreign key that references a partitioned table is listed once: the server keeps a copy of
//! it on the same table for each partition of the referenced one (`conparentid` naming a
//! constraint of that table), which is left out. A partition's own copy of its parent's key
//! (`conparentid` naming a constraint of the parent) is the partition's key, and is listed.

use datarig_core::driver::DbError;
use datarig_core::driver::structure::{
    CheckConstraint, Collation, ColumnFill, FkAction, ForeignKey, Index, KeyConstraint, Reads, RelationKind, Rule,
    StructureColumn, TableStructure, Trigger, TriggerEvent, TriggerTiming,
};
use serde::Deserialize;
use tokio_postgres::Client;
use tokio_postgres::types::Type;

/// The structure's columns, constraints, indexes and triggers as `json_build_object` arguments
/// (`'columns', …, 'triggers', …`), of the relation `rel.oid`. Every deparsing function among
/// them locks the relation (see the module's documentation): they run only when it is not
/// locked. The DDL's statement has them too ([`super::ddl`]).
macro_rules! structure_parts {
    () => {
        "  'encoding', pg_catalog.getdatabaseencoding(), 'money', 1234::pg_catalog.numeric::pg_catalog.money::pg_catalog.text,
  'columns', (
    SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
      'name', a.attname, 'type', pg_catalog.format_type(a.atttypid, a.atttypmod),
      'not_null', a.attnotnull, 'default', pg_catalog.pg_get_expr(d.adbin, d.adrelid, true),
      -- A type of the server's own kind has its default as a value, a domain as an expression.
      'inherited_default', (SELECT COALESCE(pg_catalog.pg_get_expr(t.typdefaultbin, 0, true), pg_catalog.quote_literal(t.typdefault))
        FROM pg_catalog.pg_type t WHERE t.oid OPERATOR(pg_catalog.=) a.atttypid AND d.oid IS NULL),
      'generated', a.attgenerated::pg_catalog.text, 'identity', a.attidentity::pg_catalog.text,
      'enum_labels', (WITH RECURSIVE base(typ) AS (
          SELECT a.atttypid
          UNION ALL
          SELECT t.typbasetype FROM base JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) base.typ WHERE t.typtype OPERATOR(pg_catalog.=) 'd')
        SELECT pg_catalog.json_agg(e.enumlabel ORDER BY e.enumsortorder)
        FROM base JOIN pg_catalog.pg_enum e ON e.enumtypid OPERATOR(pg_catalog.=) base.typ),
      'collation', (SELECT pg_catalog.json_build_object('name', co.collname, 'deterministic', co.collisdeterministic)
        FROM pg_catalog.pg_collation co WHERE co.oid OPERATOR(pg_catalog.=) a.attcollation),
      -- A domain's type, through any domains between: its modifier is the last one's.
      'base_type', (WITH RECURSIVE d(typ, mod, n) AS (
          SELECT t.typbasetype, t.typtypmod, 1 FROM pg_catalog.pg_type t
          WHERE t.oid OPERATOR(pg_catalog.=) a.atttypid AND t.typtype OPERATOR(pg_catalog.=) 'd'
          UNION ALL
          SELECT t.typbasetype, t.typtypmod, d.n OPERATOR(pg_catalog.+) 1
          FROM d JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) d.typ WHERE t.typtype OPERATOR(pg_catalog.=) 'd')
        SELECT pg_catalog.format_type(d.typ, d.mod) FROM d ORDER BY d.n DESC LIMIT 1)) ORDER BY a.attnum)
    FROM pg_catalog.pg_attribute a
    LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid OPERATOR(pg_catalog.=) a.attrelid AND d.adnum OPERATOR(pg_catalog.=) a.attnum
    WHERE a.attrelid OPERATOR(pg_catalog.=) rel.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped),
  'constraints', (
    SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
      'name', con.conname, 'type', con.contype::pg_catalog.text,
      'columns', (SELECT pg_catalog.json_agg(a.attname ORDER BY k.i)
        FROM pg_catalog.unnest(con.conkey) WITH ORDINALITY k(n, i)
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) con.conrelid AND a.attnum OPERATOR(pg_catalog.=) k.n),
      'ref_schema', rn.nspname, 'ref_table', rc.relname,
      'ref_columns', (SELECT pg_catalog.json_agg(a.attname ORDER BY k.i)
        FROM pg_catalog.unnest(con.confkey) WITH ORDINALITY k(n, i)
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) con.confrelid AND a.attnum OPERATOR(pg_catalog.=) k.n),
      'on_delete', con.confdeltype::pg_catalog.text, 'on_update', con.confupdtype::pg_catalog.text,
      'expression', CASE WHEN con.contype OPERATOR(pg_catalog.=) 'c' THEN pg_catalog.pg_get_expr(con.conbin, con.conrelid, true) END,
      'definition', pg_catalog.pg_get_constraintdef(con.oid, true)) ORDER BY con.conname)
    FROM pg_catalog.pg_constraint con
    LEFT JOIN pg_catalog.pg_class rc ON rc.oid OPERATOR(pg_catalog.=) con.confrelid
    LEFT JOIN pg_catalog.pg_namespace rn ON rn.oid OPERATOR(pg_catalog.=) rc.relnamespace
    WHERE con.conrelid OPERATOR(pg_catalog.=) rel.oid AND con.contype OPERATOR(pg_catalog.=) ANY (ARRAY['p', 'f', 'u', 'c']::pg_catalog.\"char\"[])
      AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint pc
        WHERE pc.oid OPERATOR(pg_catalog.=) con.conparentid AND pc.conrelid OPERATOR(pg_catalog.=) con.conrelid)),
  'indexes', (
    SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
      'name', ic.relname, 'unique', i.indisunique, 'primary', i.indisprimary, 'valid', i.indisvalid AND i.indimmediate,
      'constraint', EXISTS (SELECT 1 FROM pg_catalog.pg_constraint x
        WHERE x.conrelid OPERATOR(pg_catalog.=) i.indrelid AND x.conindid OPERATOR(pg_catalog.=) i.indexrelid AND x.contype OPERATOR(pg_catalog.=) ANY (ARRAY['p', 'u', 'x']::pg_catalog.\"char\"[])),
      'method', am.amname,
      'columns', (SELECT pg_catalog.json_agg(pg_catalog.pg_get_indexdef(i.indexrelid, k, true) ORDER BY k)
        FROM pg_catalog.generate_series(1, i.indnkeyatts) k),
      'options', (SELECT pg_catalog.json_agg(pg_catalog.concat_ws(' ',
          CASE WHEN i.indcollation[k OPERATOR(pg_catalog.-) 1] OPERATOR(pg_catalog.<>) 0 AND i.indcollation[k OPERATOR(pg_catalog.-) 1] OPERATOR(pg_catalog.<>) coalesce(ta.attcollation, ty.typcollation)
            THEN 'COLLATE ' OPERATOR(pg_catalog.||) pg_catalog.quote_ident(co.collname) END,
          CASE WHEN NOT oc.opcdefault THEN pg_catalog.quote_ident(oc.opcname) END,
          CASE WHEN pg_catalog.pg_indexam_has_property(am.oid, 'can_order') THEN
            CASE WHEN (i.indoption[k OPERATOR(pg_catalog.-) 1]::int OPERATOR(pg_catalog.&) 3) OPERATOR(pg_catalog.=) 1 THEN 'DESC NULLS LAST'
              WHEN (i.indoption[k OPERATOR(pg_catalog.-) 1]::int OPERATOR(pg_catalog.&) 3) OPERATOR(pg_catalog.=) 2 THEN 'NULLS FIRST'
              WHEN (i.indoption[k OPERATOR(pg_catalog.-) 1]::int OPERATOR(pg_catalog.&) 3) OPERATOR(pg_catalog.=) 3 THEN 'DESC' END
          END) ORDER BY k)
        FROM pg_catalog.generate_series(1, i.indnkeyatts) k
        LEFT JOIN pg_catalog.pg_attribute ta ON ta.attrelid OPERATOR(pg_catalog.=) i.indrelid AND ta.attnum OPERATOR(pg_catalog.=) i.indkey[k OPERATOR(pg_catalog.-) 1]
        LEFT JOIN pg_catalog.pg_attribute ia ON ia.attrelid OPERATOR(pg_catalog.=) i.indexrelid AND ia.attnum OPERATOR(pg_catalog.=) k
        LEFT JOIN pg_catalog.pg_type ty ON ty.oid OPERATOR(pg_catalog.=) ia.atttypid
        LEFT JOIN pg_catalog.pg_opclass oc ON oc.oid OPERATOR(pg_catalog.=) i.indclass[k OPERATOR(pg_catalog.-) 1]
        LEFT JOIN pg_catalog.pg_collation co ON co.oid OPERATOR(pg_catalog.=) i.indcollation[k OPERATOR(pg_catalog.-) 1]),
      'include', (SELECT pg_catalog.json_agg(pg_catalog.pg_get_indexdef(i.indexrelid, k, true) ORDER BY k)
        FROM pg_catalog.generate_series(i.indnkeyatts OPERATOR(pg_catalog.+) 1, i.indnatts) k),
      'key_columns', (SELECT pg_catalog.json_agg(ta.attname ORDER BY k)
        FROM pg_catalog.generate_series(1, i.indnkeyatts) k
        LEFT JOIN pg_catalog.pg_attribute ta ON ta.attrelid OPERATOR(pg_catalog.=) i.indrelid AND ta.attnum OPERATOR(pg_catalog.=) i.indkey[k OPERATOR(pg_catalog.-) 1]),
      'include_columns', (SELECT pg_catalog.json_agg(ta.attname ORDER BY k)
        FROM pg_catalog.generate_series(i.indnkeyatts OPERATOR(pg_catalog.+) 1, i.indnatts) k
        JOIN pg_catalog.pg_attribute ta ON ta.attrelid OPERATOR(pg_catalog.=) i.indrelid AND ta.attnum OPERATOR(pg_catalog.=) i.indkey[k OPERATOR(pg_catalog.-) 1]),
      'predicate', pg_catalog.pg_get_expr(i.indpred, i.indrelid, true),
      'definition', pg_catalog.pg_get_indexdef(i.indexrelid)) ORDER BY ic.relname)
    FROM pg_catalog.pg_index i
    JOIN pg_catalog.pg_class ic ON ic.oid OPERATOR(pg_catalog.=) i.indexrelid
    JOIN pg_catalog.pg_am am ON am.oid OPERATOR(pg_catalog.=) ic.relam
    WHERE i.indrelid OPERATOR(pg_catalog.=) rel.oid),
  'triggers', (
    SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
      'name', t.tgname, 'type', t.tgtype, 'enabled', t.tgenabled::pg_catalog.text,
      'function', pn.nspname OPERATOR(pg_catalog.||) '.' OPERATOR(pg_catalog.||) p.proname,
      'update_columns', (SELECT pg_catalog.json_agg(pg_catalog.quote_ident(a.attname) ORDER BY k.i)
        FROM pg_catalog.unnest(t.tgattr::pg_catalog.int2[]) WITH ORDINALITY k(n, i)
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) t.tgrelid AND a.attnum OPERATOR(pg_catalog.=) k.n),
      'when', t.tgqual IS NOT NULL,
      'definition', pg_catalog.pg_get_triggerdef(t.oid, true)) ORDER BY t.tgname)
    FROM pg_catalog.pg_trigger t
    JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) t.tgfoid
    JOIN pg_catalog.pg_namespace pn ON pn.oid OPERATOR(pg_catalog.=) p.pronamespace
    WHERE t.tgrelid OPERATOR(pg_catalog.=) rel.oid AND NOT t.tgisinternal),
  -- Without its text, whose reading locks the tables it names. '1' is the one of a view.
  'rules', COALESCE((
    SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
      'name', w.rulename, 'event', w.ev_type::pg_catalog.text, 'instead', w.is_instead,
      'enabled', w.ev_enabled::pg_catalog.text) ORDER BY w.rulename)
    FROM pg_catalog.pg_rewrite w
    WHERE w.ev_class OPERATOR(pg_catalog.=) rel.oid AND w.ev_type::pg_catalog.text OPERATOR(pg_catalog.<>) '1'),
    '[]'::pg_catalog.json)"
    };
}

/// The statement. `$1` and `$2` are the schema and the table; the cast to `regclass` (which
/// locks nothing) fails with the server's own "does not exist" when the table is gone. The row
/// and size estimates are the explorer's list's (`stats_ctes!`, for the one root).
pub const SQL: &str = concat!(
    "WITH RECURSIVE rel AS (
  SELECT c.oid, c.relkind::pg_catalog.text AS kind, c.relhassubclass AND c.relkind OPERATOR(pg_catalog.=) 'r' AS inherited,
         EXISTS (SELECT 1 FROM pg_catalog.pg_locks l
           WHERE l.locktype OPERATOR(pg_catalog.=) 'relation' AND l.relation OPERATOR(pg_catalog.=) c.oid AND l.mode OPERATOR(pg_catalog.=) 'AccessExclusiveLock'
             AND l.database OPERATOR(pg_catalog.=) (SELECT d.oid FROM pg_catalog.pg_database d
                               WHERE d.datname OPERATOR(pg_catalog.=) pg_catalog.current_database())) AS locked
  FROM pg_catalog.pg_class c
  WHERE c.oid OPERATOR(pg_catalog.=) pg_catalog.format('%I.%I', $1::pg_catalog.text, $2::pg_catalog.text)::pg_catalog.regclass
), roots AS (
  SELECT rel.oid, rel.kind FROM rel
), ",
    stats_ctes!(),
    "
SELECT CASE WHEN rel.locked THEN pg_catalog.json_build_object('kind', rel.kind, 'locked', true)
ELSE pg_catalog.json_build_object(
  'kind', rel.kind,
  'inherited', rel.inherited,
  'rows', ",
    stats_rows!("rel.kind"),
    ",
  'bytes', ",
    stats_bytes!("rel.kind"),
    ",
",
    structure_parts!(),
    "
) END::pg_catalog.text
FROM rel LEFT JOIN stats s ON s.root OPERATOR(pg_catalog.=) rel.oid"
);

/// Read the structure of `schema.table` in one round trip.
pub(crate) async fn load_structure(client: &Client, schema: &str, table: &str) -> Result<TableStructure, DbError> {
    let rows = super::read(client, SQL, &[(&schema, Type::TEXT), (&table, Type::TEXT)]).await?;
    match rows.first() {
        Some(row) => parse(row.get(0)),
        None => Err(DbError::NoResult),
    }
}

/// Waits for whoever holds the table so that its structure cannot be read, for as long as a read
/// waits for a lock (`lock_timeout`, [`super::BEGIN_READ`]): the size of a relation is read under
/// its `AccessShareLock`, without a right to the table. `$1` and `$2` as for [`SQL`].
pub(crate) const WAIT: &str = "SELECT pg_catalog.pg_relation_size(pg_catalog.format('%I.%I', $1::pg_catalog.text, \
     $2::pg_catalog.text)::pg_catalog.regclass)";

/// [`load_structure`] that waits for a table that is locked, then reads it once more. It asks for the
/// lock instead of looking again: autovacuum, which locks a table for a moment to cut off its empty
/// end, gives way to a session that waits, and does not see one that looks. For a session of the
/// caller's own: others that share it would wait too.
pub(crate) async fn load_structure_waiting(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<TableStructure, DbError> {
    match load_structure(client, schema, table).await {
        Err(DbError::Locked) => {
            super::read(client, WAIT, &[(&schema, Type::TEXT), (&table, Type::TEXT)]).await?;
            load_structure(client, schema, table).await
        }
        read => read,
    }
}

/// [`load_structure`] inside the transaction that is open, in the names it has set.
pub(crate) async fn load_structure_here(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Result<TableStructure, DbError>, tokio_postgres::Error> {
    let rows = client.query_typed(SQL, &[(&schema, Type::TEXT), (&table, Type::TEXT)]).await?;
    Ok(rows.first().map_or(Err(DbError::NoResult), |row| parse(row.get(0))))
}

#[derive(Deserialize)]
pub(crate) struct Raw {
    kind: String,
    /// Another session holds or asked for an `AccessExclusiveLock` on the table: nothing was
    /// deparsed.
    #[serde(default)]
    locked: bool,
    /// Tables inherit from it (legacy inheritance, not partitions).
    #[serde(default)]
    inherited: bool,
    rows: Option<f64>,
    bytes: Option<i64>,
    /// The database's encoding (`UTF8`).
    #[serde(default)]
    encoding: Option<String>,
    /// The amount 1234 as the server writes it for a `money`.
    #[serde(default)]
    money: Option<String>,
    columns: Option<Vec<RawColumn>>,
    constraints: Option<Vec<RawConstraint>>,
    indexes: Option<Vec<RawIndex>>,
    triggers: Option<Vec<RawTrigger>>,
    #[serde(default)]
    rules: Option<Vec<RawRule>>,
}

#[derive(Deserialize)]
struct RawColumn {
    name: String,
    #[serde(rename = "type")]
    type_name: String,
    not_null: bool,
    default: Option<String>,
    #[serde(default)]
    inherited_default: Option<String>,
    generated: String,
    identity: String,
    enum_labels: Option<Vec<String>>,
    collation: Option<RawCollation>,
    /// The type a domain is over.
    #[serde(default)]
    base_type: Option<String>,
}

#[derive(Deserialize)]
struct RawCollation {
    name: String,
    deterministic: bool,
}

#[derive(Deserialize)]
struct RawConstraint {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    columns: Option<Vec<String>>,
    ref_schema: Option<String>,
    ref_table: Option<String>,
    ref_columns: Option<Vec<String>>,
    on_delete: String,
    on_update: String,
    expression: Option<String>,
    definition: String,
}

#[derive(Deserialize)]
struct RawIndex {
    name: String,
    unique: bool,
    primary: bool,
    valid: bool,
    constraint: bool,
    method: String,
    columns: Option<Vec<String>>,
    options: Option<Vec<String>>,
    include: Option<Vec<String>>,
    /// Each key's column (`null`: an expression, `indkey` 0).
    key_columns: Option<Vec<Option<String>>>,
    include_columns: Option<Vec<String>>,
    predicate: Option<String>,
    definition: String,
}

#[derive(Deserialize)]
struct RawTrigger {
    name: String,
    #[serde(rename = "type")]
    tgtype: i32,
    enabled: String,
    function: String,
    update_columns: Option<Vec<String>>,
    /// It has a `WHEN` condition, which only `definition` prints.
    #[serde(default)]
    when: bool,
    definition: String,
}

#[derive(Deserialize)]
struct RawRule {
    name: String,
    /// `2` `UPDATE`, `3` `INSERT`, `4` `DELETE`.
    event: String,
    instead: bool,
    enabled: String,
}

fn rule(r: RawRule) -> Option<Rule> {
    let event = match r.event.as_str() {
        "2" => TriggerEvent::Update,
        "3" => TriggerEvent::Insert,
        "4" => TriggerEvent::Delete,
        _ => return None,
    };
    Some(Rule { name: r.name, event, instead: r.instead, enabled: matches!(r.enabled.as_str(), "O" | "A") })
}

/// The document the statement built, as the model. A kind of relation the explorer does not
/// list (an index, a sequence) is not supported.
fn parse(json: &str) -> Result<TableStructure, DbError> {
    let raw: Raw = serde_json::from_str(json).map_err(|e| DbError::Server(format!("table structure: {e}").into()))?;
    model(raw)
}

/// The structure the statement's document describes (see [`parse`]).
pub(crate) fn model(raw: Raw) -> Result<TableStructure, DbError> {
    if raw.locked {
        return Err(DbError::Locked);
    }
    let kind = match raw.kind.as_str() {
        "r" => RelationKind::Table,
        "p" => RelationKind::PartitionedTable,
        "f" => RelationKind::ForeignTable,
        "v" => RelationKind::View,
        "m" => RelationKind::MaterializedView,
        _ => return Err(DbError::NotSupported),
    };
    let mut s = TableStructure::new(kind);
    s.inherited = raw.inherited;
    let stats = super::relation_stats(raw.rows, raw.bytes);
    (s.estimated_rows, s.total_bytes) = (stats.rows, stats.bytes);
    let (money, encoding) = (raw.money, raw.encoding);
    s.columns = raw
        .columns
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            let fill = match (c.generated.as_str(), c.identity.as_str()) {
                ("s", _) => ColumnFill::Stored(c.default.clone().unwrap_or_default()),
                ("v", _) => ColumnFill::Virtual(c.default.clone().unwrap_or_default()),
                (_, "a") => ColumnFill::IdentityAlways,
                (_, "d") => ColumnFill::IdentityByDefault,
                _ => ColumnFill::Default,
            };
            // A generated column's expression is its fill, not a default.
            let (default, inherited_default) = match fill {
                ColumnFill::Default => (c.default, c.inherited_default),
                _ => (None, None),
            };
            let checked_as = c.base_type.as_deref().unwrap_or(&c.type_name);
            // Said where it counts: how many bytes a value of the type takes.
            let charset = encoding.clone().filter(|_| checked_as == "name");
            let collation = c.collation.map(|k| Collation { name: k.name, charset, deterministic: k.deterministic });
            StructureColumn {
                name: c.name,
                not_null: c.not_null,
                default,
                fill,
                enum_labels: c.enum_labels.unwrap_or_default(),
                collation,
                invisible: false,
                money: money.clone().filter(|_| checked_as == "money"),
                base_type: c.base_type,
                type_name: c.type_name,
                unpadded: false,
                inherited_default,
                // An expression of a generated column has to give the same for the same row.
                reads: Reads::Stored,
            }
        })
        .collect();
    for c in raw.constraints.unwrap_or_default() {
        let columns = c.columns.unwrap_or_default();
        match c.kind.as_str() {
            "p" => s.primary_key = Some(KeyConstraint { name: c.name, columns, definition: c.definition }),
            "u" => s.unique_constraints.push(KeyConstraint { name: c.name, columns, definition: c.definition }),
            "c" => s.checks.push(CheckConstraint {
                name: c.name,
                expression: c.expression.unwrap_or_default(),
                columns,
                of_column: false,
                definition: c.definition,
            }),
            "f" => s.foreign_keys.push(ForeignKey {
                name: c.name,
                columns,
                ref_schema: c.ref_schema.unwrap_or_default(),
                ref_table: c.ref_table.unwrap_or_default(),
                ref_columns: c.ref_columns.unwrap_or_default(),
                on_delete: fk_action(&c.on_delete),
                on_update: fk_action(&c.on_update),
                definition: c.definition,
            }),
            _ => {}
        }
    }
    s.indexes = raw
        .indexes
        .unwrap_or_default()
        .into_iter()
        .map(|i| Index {
            name: i.name,
            columns: i.columns.unwrap_or_default(),
            options: i.options.unwrap_or_default(),
            include: i.include.unwrap_or_default(),
            key_columns: i.key_columns.unwrap_or_default(),
            include_columns: i.include_columns.unwrap_or_default(),
            unique: i.unique,
            method: i.method,
            predicate: i.predicate,
            primary: i.primary,
            constraint: i.constraint,
            definition: i.definition,
            valid: i.valid,
        })
        .collect();
    s.triggers = raw.triggers.unwrap_or_default().into_iter().map(trigger).collect();
    s.rules = raw.rules.map(|r| r.into_iter().filter_map(rule).collect());
    Ok(s)
}

/// `pg_constraint.confdeltype` / `confupdtype`.
fn fk_action(code: &str) -> FkAction {
    match code {
        "r" => FkAction::Restrict,
        "c" => FkAction::Cascade,
        "n" => FkAction::SetNull,
        "d" => FkAction::SetDefault,
        _ => FkAction::NoAction,
    }
}

/// A trigger from `pg_trigger`: `tgtype` is a bit set (`TRIGGER_TYPE_*` of the server's
/// `pg_trigger.h`), `tgenabled` is `D` when it is disabled.
fn trigger(t: RawTrigger) -> Trigger {
    const ROW: i32 = 1 << 0;
    const BEFORE: i32 = 1 << 1;
    const INSERT: i32 = 1 << 2;
    const DELETE: i32 = 1 << 3;
    const UPDATE: i32 = 1 << 4;
    const TRUNCATE: i32 = 1 << 5;
    const INSTEAD: i32 = 1 << 6;
    let timing = if t.tgtype & INSTEAD != 0 {
        TriggerTiming::InsteadOf
    } else if t.tgtype & BEFORE != 0 {
        TriggerTiming::Before
    } else {
        TriggerTiming::After
    };
    let events = [
        (INSERT, TriggerEvent::Insert),
        (UPDATE, TriggerEvent::Update),
        (DELETE, TriggerEvent::Delete),
        (TRUNCATE, TriggerEvent::Truncate),
    ]
    .into_iter()
    .filter(|(bit, _)| t.tgtype & bit != 0)
    .map(|(_, e)| e)
    .collect();
    Trigger {
        name: t.name,
        timing,
        events,
        for_each_row: t.tgtype & ROW != 0,
        function: t.function,
        enabled: t.enabled != "D",
        update_columns: t.update_columns.unwrap_or_default(),
        condition: if t.when { when_condition(&t.definition) } else { None },
        definition: t.definition,
    }
}

/// The condition of the `WHEN (…)` clause of `definition` (`pg_get_triggerdef`), without its
/// parentheses. The clause is the first `WHEN (` outside quoted names and string literals (a
/// name or an argument may contain the words), up to its matching parenthesis.
fn when_condition(definition: &str) -> Option<String> {
    let bytes = definition.as_bytes();
    let (mut quote, mut depth, mut start) = (None, 0usize, None);
    for (i, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            // A doubled quote inside a name or a literal closes and reopens it: the same.
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'(') => {
                if start.is_none() && depth == 0 && definition[..i].ends_with(" WHEN ") {
                    start = Some(i + 1);
                }
                depth += 1;
            }
            (None, b')') => {
                depth = depth.saturating_sub(1);
                if let Some(s) = start.filter(|_| depth == 0) {
                    return Some(definition[s..i].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests;
