//! One table's structure (`DbCommand::LoadStructure`): a single `information_schema` statement
//! that builds the whole structure as one JSON document on the server (`JSON_OBJECT` of
//! `JSON_ARRAYAGG` subqueries), so opening a table's node costs one round trip. Every part is
//! read for the one table (`TABLE_SCHEMA` and `TABLE_NAME`, as literals), and the table itself is
//! never read: no `CARDINALITY` (which can open the table), and a `SHOW` statement only where the
//! server keeps the constraints from this user (MariaDB, below).
//!
//! Like every read of the metadata session it runs in autocommit, gives up after the session's
//! `lock_wait_timeout` behind another session's metadata lock ([`DbError::Locked`]) and holds
//! none once it has answered. It does not read the table's estimates (`TABLE_ROWS`,
//! `DATA_LENGTH`): the server opens a table to estimate it when it has no statistics of it
//! cached. The schema's listing has them ([`TableStructure::estimates`] is false).
//!
//! MySQL keeps the text of an expression (a check's condition, a generated column's, a
//! functional key's, an expression default) with one level of string escaping (`\'`, `\\`):
//! it is unescaped once ([`unescaped`]) so that it is SQL again. MariaDB keeps it as it is.
//!
//! `COLUMNS` lists only the columns the user has a privilege on: a grant of single columns
//! shows a part of the table, rows that look the same may differ in the others. Every column is
//! listed to a user with `SELECT`, `INSERT`, `UPDATE` or `REFERENCES` on the table, its schema
//! or every schema; without such a grant of the user's own (`information_schema`'s privilege
//! tables, which do not show a role's) the table's columns are unknown
//! ([`TableStructure::hidden`]), those listed shown all the same. MariaDB before 10.5 has no `JSON_ARRAYAGG`: the read fails there with the
//! server's message. With `lower_case_table_names = 2` (macOS, Windows) the names are compared
//! as the server stores them, which is not tested.
//!
//! What the server's version has not is not asked for: an index key's `EXPRESSION` (functional
//! keys, MySQL 8.0.13) and `CHECK_CONSTRAINTS` (MySQL 8.0.16). A MySQL older than 8.0.16 parses
//! a check and drops it, so a table there has none and the list is empty in fact. MariaDB keeps
//! its checks (every one enforced) and has no functional keys.
//!
//! MySQL lists a table's triggers only to a user with the `TRIGGER` privilege on it: with none
//! listed and no such grant of the user's own (`information_schema`'s privilege tables, which do
//! not show a role's), the group is unknown ([`TableStructure::hidden`]), not empty. MariaDB does
//! the same for a user with `SELECT` alone; one who may write the table too is given every trigger
//! without its text (`ACTION_STATEMENT` is NULL), so its definition is empty.
//!
//! MariaDB lists a table's checks only to a user with a privilege on its schema or on every schema,
//! and its foreign keys' rules only to one with more than `SELECT`; the keys themselves are listed.
//! Where the user's own grants do not surely show the checks, or a key comes without its rules, a
//! second statement (`SHOW CREATE TABLE`, [`show_create`]) has both. A user it is refused to (a
//! grant of single columns) has the two groups unknown ([`TableStructure::hidden`]), not empty. MySQL
//! names every foreign key to such a user but shows only those of the columns granted: with one
//! missing, the foreign keys are unknown there too.
//!
//! A MySQL trigger's definition here is for display only: `ACTION_STATEMENT` has its body with
//! the string literals' escapes undone (`'it''s'` reads `'it's'`), so the text is not SQL when a
//! literal holds a quote or a backslash. The trigger's DDL comes from `SHOW CREATE TRIGGER`.

use super::show_create::{self, Shown, ShownRules};
use crate::engine::Family;
use datarig_core::driver::DbError;
use datarig_core::driver::structure::{
    CheckConstraint, Collation, ColumnFill, FkAction, ForeignKey, Index, KeyConstraint, Reads, RelationKind,
    StructureColumn, StructureGroup, TableStructure, Trigger, TriggerEvent, TriggerTiming,
};
use datarig_core::engine::Version;
use datarig_core::sql::dialect::Dialect;
use datarig_core::sql::lexer::lex_in;
use mysql_async::Conn;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// The statement, `{schema}` and `{table}` the table's names as literals. `{expression}` is an
/// index key's expression (or `NULL`), `{visible}` whether an index is visible (or `NULL`),
/// `{checks}` the checks' subquery (or `NULL`), `{grantee}`
/// the session's user ([`GRANTEE`]). No subquery is a derived table that names the outer table:
/// MariaDB and MySQL before 8.0.14 have no such reference. Each catalog table is filtered by the
/// literals, never by the outer row or a join: MariaDB reads a catalog table it cannot filter so
/// as a scan of every table of the server, opening each (slow, and it can wait on another
/// table's lock); the foreign keys' rules are therefore a list of their own. (An outer join of them
/// as a derived table is such a scan too.) `{checks_listed}` is whether the checks surely are listed
/// to the user.
const SQL: &str = "SELECT JSON_OBJECT(
  'kind', t.TABLE_TYPE,
  'columns', (SELECT JSON_ARRAYAGG(JSON_OBJECT('position', c.ORDINAL_POSITION, 'name', c.COLUMN_NAME,
      'type', c.COLUMN_TYPE, 'data_type', c.DATA_TYPE, 'nullable', c.IS_NULLABLE, 'default', c.COLUMN_DEFAULT,
      'extra', c.EXTRA, 'generation', c.GENERATION_EXPRESSION, 'charset', c.CHARACTER_SET_NAME,
      'collation', c.COLLATION_NAME))
    FROM information_schema.COLUMNS c WHERE c.TABLE_SCHEMA = {schema} AND c.TABLE_NAME = {table}),
  'indexes', (SELECT JSON_ARRAYAGG(JSON_OBJECT('name', x.INDEX_NAME, 'seq', x.SEQ_IN_INDEX,
      'column', x.COLUMN_NAME, 'expression', {expression}, 'sub_part', x.SUB_PART, 'collation', x.COLLATION,
      'non_unique', x.NON_UNIQUE, 'type', x.INDEX_TYPE, 'visible', {visible}))
    FROM information_schema.STATISTICS x WHERE x.TABLE_SCHEMA = {schema} AND x.TABLE_NAME = {table}),
  'foreign_keys', (SELECT JSON_ARRAYAGG(JSON_OBJECT('name', k.CONSTRAINT_NAME, 'position', k.ORDINAL_POSITION,
      'column', k.COLUMN_NAME, 'ref_schema', k.REFERENCED_TABLE_SCHEMA, 'ref_table', k.REFERENCED_TABLE_NAME,
      'ref_column', k.REFERENCED_COLUMN_NAME))
    FROM information_schema.KEY_COLUMN_USAGE k
    WHERE k.TABLE_SCHEMA = {schema} AND k.TABLE_NAME = {table} AND k.REFERENCED_TABLE_NAME IS NOT NULL),
  'foreign_key_rules', (SELECT JSON_ARRAYAGG(JSON_OBJECT('name', r.CONSTRAINT_NAME, 'on_delete', r.DELETE_RULE,
      'on_update', r.UPDATE_RULE))
    FROM information_schema.REFERENTIAL_CONSTRAINTS r
    WHERE r.CONSTRAINT_SCHEMA = {schema} AND r.TABLE_NAME = {table}),
  'checks', {checks},
  'checks_listed', {checks_listed},
  'triggers', (SELECT JSON_ARRAYAGG(JSON_OBJECT('name', g.TRIGGER_NAME, 'timing', g.ACTION_TIMING,
      'event', g.EVENT_MANIPULATION, 'orientation', g.ACTION_ORIENTATION, 'statement', g.ACTION_STATEMENT,
      'order', g.ACTION_ORDER))
    FROM information_schema.TRIGGERS g
    WHERE g.EVENT_OBJECT_SCHEMA = {schema} AND g.EVENT_OBJECT_TABLE = {table}),
  'trigger_privilege', EXISTS (SELECT 1 FROM information_schema.USER_PRIVILEGES p
      WHERE p.PRIVILEGE_TYPE = 'TRIGGER' AND p.GRANTEE = {grantee})
    OR EXISTS (SELECT 1 FROM information_schema.SCHEMA_PRIVILEGES p
      WHERE p.PRIVILEGE_TYPE = 'TRIGGER' AND p.GRANTEE = {grantee} AND {schema} LIKE p.TABLE_SCHEMA)
    OR EXISTS (SELECT 1 FROM information_schema.TABLE_PRIVILEGES p
      WHERE p.PRIVILEGE_TYPE = 'TRIGGER' AND p.GRANTEE = {grantee}
      AND p.TABLE_SCHEMA = {schema} AND p.TABLE_NAME = {table}),
  'column_privilege', {columns_granted})
FROM information_schema.TABLES t WHERE t.TABLE_SCHEMA = {schema} AND t.TABLE_NAME = {table}";

/// Whether the user's own grants list every column of the table (`COLUMNS` lists a column to a
/// user with `SELECT`, `INSERT`, `UPDATE` or `REFERENCES` on it): such a privilege on every
/// schema, on the table's schema or on the table. Each is taken only where it surely holds,
/// else the columns are unknown:
///
/// - on every schema, not while `partial_revokes` ({partial}) may take it back for a schema;
/// - on the schema, a pattern (`_` and `%`) when `partial_revokes` is off, a name when it is on,
///   and only when one pattern of the user's names the schema: of several, the server takes the
///   first in its own order, which may grant less;
/// - names are compared byte for byte: a grant of a name in another case does not count, nor
///   the grant of an account whose name differs in case (listed to a user who may read `mysql`).
///
/// `{escape}` is a backslash as the session reads literals (`NO_BACKSLASH_ESCAPES`).
const COLUMNS_GRANTED: &str = "({schema_granted}
    OR EXISTS (SELECT 1 FROM information_schema.TABLE_PRIVILEGES p
      WHERE p.PRIVILEGE_TYPE IN ('SELECT', 'INSERT', 'UPDATE', 'REFERENCES') AND CAST(p.GRANTEE AS BINARY) = CAST({grantee} AS BINARY)
      AND CAST(p.TABLE_SCHEMA AS BINARY) = CAST({schema} AS BINARY)
      AND CAST(p.TABLE_NAME AS BINARY) = CAST({table} AS BINARY)))";

/// The part of [`COLUMNS_GRANTED`] that holds for every table of the schema: such a privilege on
/// every schema or on this one.
const SCHEMA_GRANTED: &str = "(({partial} = 0 AND EXISTS (SELECT 1 FROM information_schema.USER_PRIVILEGES p
      WHERE p.PRIVILEGE_TYPE IN ('SELECT', 'INSERT', 'UPDATE', 'REFERENCES') AND CAST(p.GRANTEE AS BINARY) = CAST({grantee} AS BINARY)))
    OR (EXISTS (SELECT 1 FROM information_schema.SCHEMA_PRIVILEGES p
        WHERE p.PRIVILEGE_TYPE IN ('SELECT', 'INSERT', 'UPDATE', 'REFERENCES') AND CAST(p.GRANTEE AS BINARY) = CAST({grantee} AS BINARY)
        AND {schema_named})
      AND (SELECT COUNT(DISTINCT CAST(p.TABLE_SCHEMA AS BINARY)) FROM information_schema.SCHEMA_PRIVILEGES p
        WHERE CAST(p.GRANTEE AS BINARY) = CAST({grantee} AS BINARY) AND {schema_named}) = 1))";

/// A schema grant `p` names the table's schema: as a pattern, or as a name while
/// `partial_revokes` is on.
const SCHEMA_NAMED: &str =
    "IF({partial} = 0, CAST({schema} AS BINARY) LIKE CAST(p.TABLE_SCHEMA AS BINARY) ESCAPE {escape},
        CAST(p.TABLE_SCHEMA AS BINARY) = CAST({schema} AS BINARY))";

/// The user the session is, as the privilege tables name a grantee (`'user'@'host'`): the host
/// is after the last `@` (a user name may hold one).
const GRANTEE: &str = "CONCAT('''', LEFT(CURRENT_USER(), CHAR_LENGTH(CURRENT_USER()) \
     - CHAR_LENGTH(SUBSTRING_INDEX(CURRENT_USER(), '@', -1)) - 1), \
     '''@''', SUBSTRING_INDEX(CURRENT_USER(), '@', -1), '''')";

/// The statement for `schema.table` on the server of greeting `g` by the greeting's engine and
/// version (a session straight to it), the names written as `d` reads literals.
#[cfg(test)]
pub(crate) fn statement(g: crate::engine::Greeting, d: Dialect, schema: &str, table: &str) -> String {
    statement_at(g.family(), g.handshake, d, schema, table)
}

/// The statement for `schema.table` on a server of family `f` (what its engine reads at version
/// `v`, [`crate::engine::structure_version`]), the names written as `d` reads literals.
pub(crate) fn statement_at(f: &dyn Family, v: Version, d: Dialect, schema: &str, table: &str) -> String {
    let shape = f.structure(v);
    let names = [("schema", d.quote_literal(schema)), ("table", d.quote_literal(table))];
    let names = names.each_ref().map(|(k, v)| (*k, v.as_str()));
    // The checks' subquery names the table too; it is filled first, as a value of the
    // statement is never read again for places.
    let checks = super::fill(shape.checks, &names);
    let in_schema = schema_granted(shape.partial_revokes, d, schema);
    let granted =
        super::fill(COLUMNS_GRANTED, &[("schema_granted", &in_schema), ("grantee", GRANTEE), names[0], names[1]]);
    let checks_listed = if shape.checks_need_schema { &in_schema } else { "1" };
    // In one pass: a name is never read as a place for another value.
    super::fill(
        SQL,
        &[
            ("expression", shape.expression),
            ("visible", shape.visible),
            ("checks", &checks),
            ("checks_listed", checks_listed),
            ("columns_granted", &granted),
            ("grantee", GRANTEE),
            names[0],
            names[1],
        ],
    )
}

/// [`SCHEMA_GRANTED`] for `schema`, written as `d` reads literals; `partial` is whether a global
/// grant may be revoked for a schema.
pub(super) fn schema_granted(partial: &str, d: Dialect, schema: &str) -> String {
    let named = schema_named(partial, d, &d.quote_literal(schema));
    super::fill(SCHEMA_GRANTED, &[("partial", partial), ("schema_named", &named), ("grantee", GRANTEE)])
}

/// [`SCHEMA_NAMED`] for the schema that the SQL expression `schema` gives.
pub(crate) fn schema_named(partial: &str, d: Dialect, schema: &str) -> String {
    super::fill(SCHEMA_NAMED, &[("partial", partial), ("escape", &d.quote_literal("\\")), ("schema", schema)])
}

/// Read the structure of `schema.table` in one round trip, or two where the server keeps its
/// constraints from the user ([`Raw::keeps_constraints`]): [`DbError::NotFound`] when the
/// server lists no such table (or view) to the user. The statement is the one of family `f` for
/// version `v` ([`statement_at`]), and its answer is read as `f` writes its catalogue.
pub(crate) async fn load_structure(
    conn: &mut Conn,
    f: &dyn Family,
    v: Version,
    d: Dialect,
    schema: &str,
    table: &str,
) -> Result<TableStructure, DbError> {
    let rows: Vec<String> = super::rows_of(conn, statement_at(f, v, d, schema, table)).await?;
    let mut raw = document(rows.first().ok_or(DbError::NotFound)?)?;
    if f.structure(v).checks_need_schema
        && raw.keeps_constraints()
        && let Some(shown) = show_create::read(conn, schema, table).await?
    {
        raw.take(shown);
    }
    model(raw, f, d, schema, table)
}

#[derive(Deserialize)]
pub(crate) struct Raw {
    kind: String,
    columns: Option<Vec<RawColumn>>,
    indexes: Option<Vec<RawIndexPart>>,
    foreign_keys: Option<Vec<RawForeignKeyPart>>,
    foreign_key_rules: Option<Vec<ShownRules>>,
    checks: Option<Vec<RawCheck>>,
    /// Whether every check is surely listed to the user, so that none listed is none there.
    checks_listed: Flag,
    triggers: Option<Vec<RawTrigger>>,
    trigger_privilege: Flag,
    column_privilege: Flag,
}

impl Raw {
    /// Whether the table may have constraints the catalogue does not show this user.
    fn keeps_constraints(&self) -> bool {
        self.kind != "VIEW" && (!self.checks_listed.on() || self.keeps_keys())
    }

    /// Whether a foreign key is there that is not known whole: one without its rules (MariaDB), or one
    /// of a column the user has no privilege on, which both servers leave out.
    fn keeps_keys(&self) -> bool {
        let mut columns: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
        for k in self.foreign_keys.iter().flatten() {
            let (count, last) = columns.entry(&k.name).or_default();
            (*count, *last) = (*count + 1, k.position.max(*last));
        }
        let ruled: BTreeSet<&str> = self.foreign_key_rules.iter().flatten().map(|r| r.name.as_str()).collect();
        !columns.keys().eq(&ruled) || columns.values().any(|(count, last)| count != last)
    }

    /// Put in what `SHOW CREATE TABLE` says and the catalogue does not.
    fn take(&mut self, shown: Shown) {
        self.foreign_key_rules = Some(shown.rules);
        if !self.checks_listed.on() {
            let check = |c: show_create::ShownCheck| RawCheck {
                name: c.name,
                clause: c.clause,
                enforced: "YES".into(),
                of_column: Some(Flag::Bool(c.of_column)),
            };
            self.checks = Some(shown.checks.into_iter().map(check).collect());
            self.checks_listed = Flag::Bool(true);
        }
    }
}

/// A boolean as a server writes it into JSON: `true`, or `1` (MariaDB).
#[derive(Deserialize)]
#[serde(untagged)]
enum Flag {
    Bool(bool),
    Int(i64),
}

impl Flag {
    fn on(&self) -> bool {
        match self {
            Flag::Bool(b) => *b,
            Flag::Int(n) => *n != 0,
        }
    }
}

#[derive(Deserialize)]
struct RawColumn {
    position: u32,
    name: String,
    #[serde(rename = "type")]
    type_name: String,
    data_type: String,
    nullable: String,
    default: Option<String>,
    extra: Option<String>,
    generation: Option<String>,
    /// The character set and collation of a text column (`None` for another type).
    #[serde(default)]
    charset: Option<String>,
    #[serde(default)]
    collation: Option<String>,
}

/// One key part of an index (`STATISTICS` has a row per part).
#[derive(Deserialize)]
struct RawIndexPart {
    name: String,
    seq: u32,
    /// `None` for a functional key part.
    column: Option<String>,
    expression: Option<String>,
    /// The length of a prefix key part.
    sub_part: Option<u32>,
    /// `D` for a descending key part.
    collation: Option<String>,
    non_unique: i64,
    #[serde(rename = "type")]
    method: String,
    /// `NO` for an invisible index (MySQL; `None` on MariaDB).
    #[serde(default)]
    visible: Option<String>,
}

/// One column of a foreign key.
#[derive(Deserialize)]
struct RawForeignKeyPart {
    name: String,
    position: u32,
    column: String,
    ref_schema: String,
    ref_table: String,
    ref_column: String,
}

#[derive(Deserialize)]
struct RawCheck {
    name: String,
    clause: String,
    enforced: String,
    /// `None`: MySQL, which does not say it.
    of_column: Option<Flag>,
}

#[derive(Deserialize)]
struct RawTrigger {
    name: String,
    timing: String,
    event: String,
    orientation: String,
    /// `None`: the server does not show it to this user (MariaDB without the `TRIGGER` privilege).
    statement: Option<String>,
    /// Its place among the table's triggers of the same timing and event (1 fires first).
    #[serde(default)]
    order: u32,
}

/// The document the statement built.
fn document(json: &str) -> Result<Raw, DbError> {
    serde_json::from_str(json).map_err(|e| DbError::Server(format!("table structure: {e}").into()))
}

/// The document the statement built on a server of family `f`, as the model (see [`model`]).
#[cfg(test)]
fn parse(json: &str, f: &dyn Family, d: Dialect, schema: &str, table: &str) -> Result<TableStructure, DbError> {
    model(document(json)?, f, d, schema, table)
}

/// The structure the statement's document describes, of `schema.table`. Lists are in the
/// server's order: columns by position, key parts by their place in the key, the rest by name.
/// A kind of table the explorer does not list is not supported; a trigger or a foreign key rule
/// the model has no words for fails the read (it is not left out).
pub(crate) fn model(
    raw: Raw,
    f: &dyn Family,
    d: Dialect,
    schema: &str,
    table: &str,
) -> Result<TableStructure, DbError> {
    let kind = match raw.kind.as_str() {
        "BASE TABLE" | "SYSTEM VERSIONED" => RelationKind::Table,
        "VIEW" => RelationKind::View,
        _ => return Err(DbError::NotSupported),
    };
    // The constraints are still not all known: a group in part is no group.
    let unlisted = raw.keeps_constraints();
    let mut s = TableStructure::new(kind);
    s.estimates = false;
    // MySQL's expressions are kept escaped once (see the module's documentation).
    let sql = |text: String| if f.escapes_sql_text() { unescaped(&text) } else { text };
    let mut columns = raw.columns.unwrap_or_default();
    columns.sort_by_key(|c| c.position);
    s.columns = columns
        .into_iter()
        .map(|mut c| {
            c.generation = c.generation.map(sql);
            let generated = c.extra.as_deref().is_some_and(|e| super::extra_words(e).any(|w| w == "DEFAULT_GENERATED"));
            if generated {
                c.default = c.default.map(sql);
            }
            column(c, f, d)
        })
        .collect();
    let qualified = format!("{}.{}", d.quote_ident(schema), d.quote_ident(table));

    let mut parts = raw.indexes.unwrap_or_default();
    parts.sort_by(|a, b| (&a.name, a.seq).cmp(&(&b.name, b.seq)));
    // The indexes with a prefix key part, and those that are invisible.
    let (mut prefixed, mut invisible) = (Vec::new(), Vec::new());
    for p in parts {
        if s.indexes.last().is_none_or(|x| x.name != p.name) {
            s.indexes.push(Index {
                primary: p.name == "PRIMARY",
                name: p.name.clone(),
                columns: Vec::new(),
                options: Vec::new(),
                include: Vec::new(),
                key_columns: Vec::new(),
                include_columns: Vec::new(),
                unique: p.non_unique == 0,
                method: p.method.clone(),
                predicate: None,
                constraint: false,
                definition: String::new(),
                valid: true,
            });
        }
        let Some(x) = s.indexes.last_mut() else { continue };
        if p.visible.as_deref() == Some("NO") && !invisible.contains(&p.name) {
            invisible.push(p.name.clone());
        }
        // A spatial key has no prefix of its own, whatever `SUB_PART` says (32 on MySQL 8.4).
        let sub_part = p.sub_part.filter(|_| p.method != "SPATIAL");
        if sub_part.is_some() && !prefixed.contains(&p.name) {
            prefixed.push(p.name.clone());
        }
        let text = match (&p.column, p.expression) {
            (Some(c), _) => match sub_part {
                Some(n) => format!("{}({n})", d.quote_ident(c)),
                None => d.quote_ident(c),
            },
            (None, Some(e)) => format!("({})", sql(e)),
            (None, None) => {
                return Err(DbError::Server(
                    format!("table structure: index {} has a key part of nothing", p.name).into(),
                ));
            }
        };
        x.columns.push(text);
        x.options.push(if p.collation.as_deref() == Some("D") { "DESC".into() } else { String::new() });
        x.key_columns.push(p.column);
    }
    for x in &mut s.indexes {
        let keys = x.keys().join(", ");
        // Whole columns: no expression, no prefix.
        let on_columns = x.key_columns.iter().all(Option::is_some) && !prefixed.contains(&x.name);
        if x.primary {
            x.constraint = true;
            x.definition = format!("ALTER TABLE {qualified} ADD PRIMARY KEY ({keys})");
            let columns = x.key_columns.iter().flatten().cloned().collect();
            s.primary_key =
                Some(KeyConstraint { name: x.name.clone(), columns, definition: format!("PRIMARY KEY ({keys})") });
            continue;
        }
        let what = match x.method.as_str() {
            "FULLTEXT" => "FULLTEXT ",
            "SPATIAL" => "SPATIAL ",
            _ if x.unique => "UNIQUE ",
            _ => "",
        };
        let using = if x.method == "HASH" { " USING HASH" } else { "" };
        let hidden = if invisible.contains(&x.name) { " INVISIBLE" } else { "" };
        x.definition = format!("CREATE {what}INDEX {} ON {qualified} ({keys}){using}{hidden}", d.quote_ident(&x.name));
        // A unique key on whole columns is the table's unique constraint; one on an expression
        // or a prefix only an index (only the prefix is unique).
        if x.unique && on_columns {
            x.constraint = true;
            s.unique_constraints.push(KeyConstraint {
                name: x.name.clone(),
                columns: x.key_columns.iter().flatten().cloned().collect(),
                definition: format!("UNIQUE KEY {} ({keys})", d.quote_ident(&x.name)),
            });
        }
    }

    if unlisted {
        s.hidden.push(StructureGroup::ForeignKeys);
    }
    let mut fk_parts = raw.foreign_keys.filter(|_| !unlisted).unwrap_or_default();
    fk_parts.sort_by(|a, b| (&a.name, a.position).cmp(&(&b.name, b.position)));
    let rules = raw.foreign_key_rules.unwrap_or_default();
    for p in fk_parts {
        // Every key has its rules, or none is listed here.
        let Some(r) = rules.iter().find(|r| r.name == p.name) else { continue };
        if s.foreign_keys.last().is_none_or(|f| f.name != p.name) {
            s.foreign_keys.push(ForeignKey {
                name: p.name.clone(),
                columns: Vec::new(),
                ref_schema: p.ref_schema.clone(),
                ref_table: p.ref_table.clone(),
                ref_columns: Vec::new(),
                on_delete: fk_action(&p.name, &r.on_delete)?,
                on_update: fk_action(&p.name, &r.on_update)?,
                definition: String::new(),
            });
        }
        if let Some(f) = s.foreign_keys.last_mut() {
            f.columns.push(p.column);
            f.ref_columns.push(p.ref_column);
        }
    }
    for f in &mut s.foreign_keys {
        let list = |cols: &[String]| cols.iter().map(|c| d.quote_ident(c)).collect::<Vec<_>>().join(", ");
        let mut def = format!(
            "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({})",
            d.quote_ident(&f.name),
            list(&f.columns),
            d.quote_ident(&f.ref_schema),
            d.quote_ident(&f.ref_table),
            list(&f.ref_columns)
        );
        for (what, action) in [("ON DELETE", f.on_delete), ("ON UPDATE", f.on_update)] {
            if action != FkAction::NoAction {
                def.push_str(&format!(" {what} {}", action.sql()));
            }
        }
        f.definition = def;
    }

    let mut checks = raw.checks.unwrap_or_default();
    if kind == RelationKind::Table && checks.is_empty() && !raw.checks_listed.on() {
        s.hidden.push(StructureGroup::CheckConstraints);
    }
    checks.sort_by(|a, b| a.name.cmp(&b.name));
    for c in checks {
        let expression = unwrapped(&sql(c.clause)).to_string();
        // A column's name is not case sensitive: the condition may write it otherwise.
        let names = quoted_names(&expression);
        let columns = s
            .columns
            .iter()
            .filter(|col| names.iter().any(|n| n.eq_ignore_ascii_case(&col.name)))
            .map(|col| col.name.clone())
            .collect();
        let mut definition = format!("CONSTRAINT {} CHECK ({expression})", d.quote_ident(&c.name));
        if c.enforced == "NO" {
            definition.push(' ');
            definition.push_str(CheckConstraint::MYSQL_NOT_ENFORCED);
        }
        let of_column = c.of_column.is_some_and(|f| f.on());
        s.checks.push(CheckConstraint { name: c.name, expression, columns, of_column, definition });
    }

    // In the order they fire: by timing and event, then their order among those.
    let mut triggers = raw.triggers.unwrap_or_default();
    let rank = |t: &RawTrigger| {
        let timing = ["BEFORE", "AFTER"].iter().position(|w| *w == t.timing);
        let event = ["INSERT", "UPDATE", "DELETE"].iter().position(|w| *w == t.event);
        (timing, event, t.order)
    };
    triggers.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name)));
    for t in triggers {
        let timing = match t.timing.as_str() {
            "BEFORE" => TriggerTiming::Before,
            "AFTER" => TriggerTiming::After,
            other => return Err(DbError::Server(format!("table structure: trigger {} fires {other}", t.name).into())),
        };
        let event = match t.event.as_str() {
            "INSERT" => TriggerEvent::Insert,
            "UPDATE" => TriggerEvent::Update,
            "DELETE" => TriggerEvent::Delete,
            other => {
                return Err(DbError::Server(format!("table structure: trigger {} fires on {other}", t.name).into()));
            }
        };
        let for_each_row = t.orientation == "ROW";
        // For display only: the body's literals have lost their escapes (see the module's
        // documentation).
        let definition = t.statement.map_or_else(String::new, |statement| {
            format!(
                "CREATE TRIGGER {} {} {} ON {qualified} FOR EACH {} {statement}",
                d.quote_ident(&t.name),
                timing.sql(),
                event.sql(),
                if for_each_row { "ROW" } else { "STATEMENT" },
            )
        });
        s.triggers.push(Trigger {
            name: t.name,
            timing,
            events: vec![event],
            for_each_row,
            function: String::new(),
            enabled: true,
            update_columns: Vec::new(),
            condition: None,
            definition,
        });
    }
    if kind == RelationKind::Table && s.triggers.is_empty() && !raw.trigger_privilege.on() {
        s.hidden.push(StructureGroup::Triggers);
    }
    if kind == RelationKind::Table && !raw.column_privilege.on() {
        s.hidden.push(StructureGroup::Columns);
    }
    Ok(s)
}

/// Mark in `s`, a table's structure read in form `shape` at a version the server's could not be
/// told to be, what that form may miss ([`TableStructure::version_unsure`]): a form without the
/// checks' catalogue (MySQL before 8.0.16) lists no CHECK constraint and counts a global grant
/// a partial revoke may take back, so the columns listed may not all be the user's.
pub(crate) fn mark_version_unsure(s: &mut TableStructure, shape: &crate::engine::StructureShape) {
    if s.kind != RelationKind::Table || shape.checks != "NULL" {
        return;
    }
    s.version_unsure.push(StructureGroup::CheckConstraints);
    if !s.hidden.contains(&StructureGroup::Columns) {
        s.version_unsure.push(StructureGroup::Columns);
    }
}

/// Column `c`: how it is filled (generated, `AUTO_INCREMENT`, its default) and whether `SELECT *`
/// leaves it out (`INVISIBLE`), from `EXTRA`.
fn column(c: RawColumn, f: &dyn Family, d: Dialect) -> StructureColumn {
    let extra = c.extra.unwrap_or_default();
    let has = |word: &str| super::extra_words(&extra).any(|w| w.eq_ignore_ascii_case(word));
    // MySQL puts some expressions in parentheses (`(`qty` * 2)`), others not: the model has
    // them without, as a check's condition.
    let generation = unwrapped(&c.generation.unwrap_or_default()).to_string();
    let fill = if has("STORED") && has("GENERATED") {
        ColumnFill::Stored(generation)
    } else if has("VIRTUAL") && has("GENERATED") {
        ColumnFill::Virtual(generation)
    } else if has("auto_increment") {
        ColumnFill::AutoIncrement
    } else {
        ColumnFill::Default
    };
    let reads = match &fill {
        ColumnFill::Virtual(e) if f.virtual_may_vary() && !steady(e, d) => Reads::Anew,
        _ => Reads::Stored,
    };
    let default = match fill {
        ColumnFill::Default => default_text(c.default, &c.data_type, &extra, f, d),
        _ => None,
    };
    let collation = c.collation.map(|name| Collation { deterministic: byte_wise(&name), name, charset: c.charset });
    StructureColumn {
        enum_labels: super::enum_values(&c.type_name, d).unwrap_or_default(),
        name: c.name,
        type_name: c.type_name,
        not_null: c.nullable == "NO",
        default,
        fill,
        collation,
        invisible: has("INVISIBLE"),
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads,
    }
}

/// Whether expression `e` of a generated column is known to give the same at each read of the same row: it calls
/// no function, or only ones listed here.
fn steady(e: &str, d: Dialect) -> bool {
    const SAME: &[&str] = &[
        "abs",
        "cast",
        "ceiling",
        "char_length",
        "coalesce",
        "concat",
        "concat_ws",
        "floor",
        "greatest",
        "hex",
        "if",
        "ifnull",
        "json_extract",
        "json_unquote",
        "json_value",
        "lcase",
        "least",
        "left",
        "length",
        "lower",
        "lpad",
        "ltrim",
        "md5",
        "mod",
        "month",
        "nullif",
        "octet_length",
        "replace",
        "right",
        "round",
        "rpad",
        "rtrim",
        "sha2",
        "substr",
        "substring",
        "trim",
        "truncate",
        "ucase",
        "upper",
        "year",
    ];
    // Words that a parenthesis follows without a call.
    const WORDS: &[&str] = &["and", "or", "not", "in", "is", "between", "like", "when", "then", "else", "case", "as"];
    let tokens: Vec<_> = lex_in(e, d).into_iter().filter(|t| !t.is_trivia()).collect();
    tokens.windows(2).all(|t| {
        let name = t[0].text(e).to_ascii_lowercase();
        let call = t[1].text(e) == "(" && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '`' || c == '_');
        !call || SAME.contains(&name.as_str()) || WORDS.contains(&name.as_str())
    }) && !tokens.iter().any(|t| {
        let word = t.text(e).to_ascii_lowercase();
        word.starts_with("current_") || word.starts_with('@') || matches!(word.as_str(), "localtime" | "localtimestamp")
    })
}

/// Collation `name` takes two strings for equal only when their bytes are: a binary one that
/// does not pad (`utf8mb4_0900_bin`, MariaDB's `_nopad_bin`). A `_ci` one takes `'a'` for `'A'`,
/// and one that pads (`utf8mb4_bin`, every collation before MySQL 8's `0900` ones) `'a'` for
/// `'a '`. (Binary strings have no collation of their own: `COLLATION_NAME` is `NULL`.)
fn byte_wise(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with("_0900_bin") || name.ends_with("_nopad_bin")
}

/// A column's default as SQL writes it, with what an `UPDATE` sets the column to
/// (`… ON UPDATE CURRENT_TIMESTAMP`); `None` when it has none.
///
/// MySQL's `COLUMN_DEFAULT` is the value, unquoted: a literal is quoted here unless it is a
/// number (or a bit or hexadecimal value, written as such); an expression (`DEFAULT_GENERATED`)
/// is written in its parentheses, but `CURRENT_TIMESTAMP`, which a temporal column takes bare.
/// MariaDB's is already SQL (`'text'`, `current_timestamp()`, `NULL` for none).
pub(crate) fn default_text(
    value: Option<String>,
    data_type: &str,
    extra: &str,
    f: &dyn Family,
    d: Dialect,
) -> Option<String> {
    let current = |v: &str| v.to_ascii_uppercase().starts_with("CURRENT_TIMESTAMP");
    let value = match value {
        None => None,
        Some(v) if !f.escapes_sql_text() => (!v.eq_ignore_ascii_case("NULL")).then_some(v),
        Some(v) if super::extra_words(extra).any(|w| w == "DEFAULT_GENERATED") && !current(&v) => {
            Some(format!("({v})"))
        }
        Some(v) if current(&v) && matches!(data_type, "timestamp" | "datetime") => Some(v),
        Some(v) if is_number_type(data_type) => Some(v),
        Some(v) if data_type == "bit" && v.starts_with("b'") => Some(v),
        Some(v) if v.starts_with("0x") && is_binary_type(data_type) => Some(v),
        Some(v) => Some(d.quote_literal(&v)),
    };
    // `EXTRA` lists other words too (`DEFAULT_GENERATED`, `INVISIBLE`): only the word after
    // `on update` is the timestamp an `UPDATE` sets.
    let mut w = super::extra_words(extra);
    let on_update = loop {
        match w.next() {
            Some(a) if a.eq_ignore_ascii_case("on") => {
                if w.next().is_some_and(|b| b.eq_ignore_ascii_case("update")) {
                    break w.next();
                }
            }
            Some(_) => {}
            None => break None,
        }
    };
    match on_update {
        Some(t) => Some(format!("{} ON UPDATE {t}", value.as_deref().unwrap_or("NULL"))),
        None => value,
    }
}

fn is_number_type(t: &str) -> bool {
    matches!(t, "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "decimal" | "float" | "double")
}

fn is_binary_type(t: &str) -> bool {
    matches!(t, "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob")
}

/// `REFERENTIAL_CONSTRAINTS.DELETE_RULE` / `UPDATE_RULE` of foreign key `name`: a rule the model
/// has no words for fails the read.
fn fk_action(name: &str, rule: &str) -> Result<FkAction, DbError> {
    Ok(match rule {
        "NO ACTION" => FkAction::NoAction,
        "RESTRICT" => FkAction::Restrict,
        "CASCADE" => FkAction::Cascade,
        "SET NULL" => FkAction::SetNull,
        "SET DEFAULT" => FkAction::SetDefault,
        other => {
            return Err(DbError::Server(format!("table structure: foreign key {name} has the rule {other}").into()));
        }
    })
}

/// `text` with one level of MySQL's string escaping undone (`\'` is `'`, `\\` is `\`, `\n` a
/// line break, …), as MySQL keeps an expression's text in `information_schema`. A backslash
/// before any other character stays as it is.
fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('0') => out.push('\0'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('b') => out.push('\u{8}'),
            Some('Z') => out.push('\u{1a}'),
            Some(e @ ('\\' | '\'' | '"')) => out.push(e),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// `clause` without the parentheses MySQL puts around a check's condition (`(`qty` > 0)`):
/// only when the first one closes at its end, outside quotes (a backslash in a string literal
/// escapes the character after it).
fn unwrapped(clause: &str) -> &str {
    let t = clause.trim();
    if !t.starts_with('(') || !t.ends_with(')') {
        return t;
    }
    let (mut quote, mut depth, mut escaped) = (None, 0usize, false);
    for (i, b) in t.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, b) {
            (Some(b'\'' | b'"'), b'\\') => escaped = true,
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'`' | b'\'' | b'"') => quote = Some(b),
            (None, b'(') => depth += 1,
            (None, b')') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return if i == t.len() - 1 { &t[1..i] } else { t };
                }
            }
            _ => {}
        }
    }
    t
}

/// The names `text` quotes with backticks (a doubled backtick inside is one), outside string
/// literals: the columns a check's condition reads, as the server prints it.
fn quoted_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    let mut literal = None;
    while let Some(c) = chars.next() {
        match (literal, c) {
            (Some(q), _) if c == q => literal = None,
            (Some(_), '\\') => {
                chars.next();
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => literal = Some(c),
            (None, '`') => {
                let mut name = String::new();
                while let Some(n) = chars.next() {
                    if n == '`' {
                        if chars.peek() == Some(&'`') {
                            chars.next();
                            name.push('`');
                            continue;
                        }
                        break;
                    }
                    name.push(n);
                }
                out.push(name);
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests;
