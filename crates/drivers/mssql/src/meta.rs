//! The metadata session's reads: the schema tree, the completion catalogue, the key metadata,
//! a table's structure and keys ([`structure`]), and an object's DDL ([`ddl`]).
//!
//! A session works in one database, the one it opened in (a `USE` of the user's is refused
//! before it is sent): the tree lists that database's schemas but the server's own (`sys`,
//! `INFORMATION_SCHEMA` and the schemas of the fixed database roles), and in a schema its tables and views but those the server ships
//! (`is_ms_shipped`). Every read is one statement on the catalogue views (`sys.objects`,
//! `sys.columns`, `sys.indexes`, …), never on a table's rows. The server shows a user only the
//! objects it has some permission on. The estimates of a table's rows and size are the
//! server's own (`sys.partitions`, `sys.allocation_units`): the explorer labels them
//! approximate.
//!
//! The session was set up never to wait for a lock (`SET LOCK_TIMEOUT 0`): a request that waits
//! in the server's lock queue would make other sessions' requests (a user's schema change) queue
//! behind it. A read a lock is in the way of is sent again a few times from here instead, after
//! short pauses ([`LOCKED_PAUSES`], under a second in all): such a lock is often there for a
//! moment only (the server updating the statistics of its own catalogue tables as a read of
//! another session compiles, after schema changes). A read behind a schema change another
//! session has not committed still gives up then ([`DbError::Locked`]), but for the list of a
//! schema's objects, which reads past such a change and counts what it leaves out ([`objects`]).

use crate::connect::{Conn, db_error};
use datarig_core::driver::keys::{Generated, KeyCatalog};
use datarig_core::driver::structure::RelationStats;
use datarig_core::driver::{DbCommand, DbError, DbEvent, Routine, SchemaObjects, SchemaRoutines};
use datarig_core::sql::complete::{Catalog, ColumnInfo, Relation};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tiberius::{ColumnData, Row, ToSql};

mod ddl;
mod keys;
pub(crate) mod monitor;
pub(crate) mod structure;

/// A statement waited for a lock longer than the session's `LOCK_TIMEOUT` (0: not at all).
const LOCK_TIMEOUT: u32 = 1222;

/// The pauses before each new try of a read a lock was in the way of: three more tries, the
/// last one about 0.6 s after the first.
const LOCKED_PAUSES: [Duration; 3] =
    [Duration::from_millis(50), Duration::from_millis(150), Duration::from_millis(400)];

/// Whether a lock was in the way of the read that failed with `e` (the server gave up on it at
/// once).
fn lock_in_the_way(e: &tiberius::error::Error) -> bool {
    matches!(e, tiberius::error::Error::Server(t) if t.code() == LOCK_TIMEOUT)
}

/// A failed read as the app hears it: a lock it would have waited for is [`DbError::Locked`].
pub(crate) fn read_error(e: &tiberius::error::Error) -> DbError {
    match lock_in_the_way(e) {
        true => DbError::Locked,
        false => db_error(e),
    }
}

/// The pause before sending again a read whose try number `tries` (from 1) failed, `locked`
/// when a lock was in its way: each of [`LOCKED_PAUSES`] in turn, then none (the read gives
/// up), and none at once for any other failure.
fn pause_before_next(tries: usize, locked: bool) -> Option<Duration> {
    match locked {
        true => LOCKED_PAUSES.get(tries.checked_sub(1)?).copied(),
        false => None,
    }
}

/// The rows of `sql` with `params` (`@P1`, `@P2`, …), its first result. Sent again while a lock
/// is in its way ([`pause_before_next`]): each try is a statement of its own on a session that
/// opens no transaction, so nothing is held during a pause.
pub(crate) async fn rows(conn: &mut Conn, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Row>, DbError> {
    let mut tries = 0;
    loop {
        tries += 1;
        let read = async { conn.query(sql, params).await?.into_first_result().await };
        match read.await {
            Ok(rows) => return Ok(rows),
            Err(e) => match pause_before_next(tries, lock_in_the_way(&e)) {
                Some(pause) => tokio::time::sleep(pause).await,
                None => return Err(read_error(&e)),
            },
        }
    }
}

/// Column `i` of `row` as text; `None` for `NULL` (or a value that is not text: the queries
/// cast what they read). A name that is not valid UTF-16 is marked as a value is
/// ([`crate::values::cell`]): it is there, and no statement finds an object by what is shown.
pub(crate) fn text(row: &Row, i: usize) -> Option<String> {
    match row.cells().nth(i)?.1 {
        v @ (ColumnData::String(_) | ColumnData::InvalidUtf16(_)) => crate::values::cell(v),
        _ => None,
    }
}

/// Column `i` of `row` as text, `NULL` as empty.
pub(crate) fn name(row: &Row, i: usize) -> String {
    text(row, i).unwrap_or_default()
}

/// Column `i` of `row`, an `int`; `NULL` as 0.
pub(crate) fn int(row: &Row, i: usize) -> i32 {
    row.try_get::<i32, _>(i).ok().flatten().unwrap_or(0)
}

/// Column `i` of `row`, a `bigint`; `None` for `NULL`.
pub(crate) fn big(row: &Row, i: usize) -> Option<i64> {
    row.try_get::<i64, _>(i).ok().flatten()
}

/// Column `i` of `row`, an `int` flag.
pub(crate) fn flag(row: &Row, i: usize) -> bool {
    int(row, i) != 0
}

/// The schemas of the server's own, never listed (with those of the fixed database roles,
/// numbered from 16384).
const OWN_SCHEMAS: &str = "s.schema_id < 16384 AND s.name NOT IN (N'sys', N'INFORMATION_SCHEMA')";

/// The tables and views the tree lists (`o` is `sys.objects`).
const LISTED: &str = "o.type IN ('U', 'V') AND o.is_ms_shipped = 0";

/// The routines the tree lists, on `sys.objects o`: T-SQL procedures and functions (scalar, inline
/// and table-valued) of the user's.
const ROUTINES: &str = "o.type IN ('P', 'FN', 'IF', 'TF') AND o.is_ms_shipped = 0";

/// The columns a type is written from, of `sys.columns c` joined with `sys.types t`: the
/// type's name, its system type's, its length in bytes, precision and scale, and whether it is
/// a type of the user's (with its schema). See [`type_text`].
pub(crate) const TYPE_COLUMNS: &str = "TYPE_NAME(c.user_type_id), TYPE_NAME(c.system_type_id), \
     CAST(c.max_length AS int), CAST(c.precision AS int), CAST(c.scale AS int), CAST(t.is_user_defined AS int), \
     SCHEMA_NAME(t.schema_id)";

/// A column's type as SQL Server writes it, from the [`TYPE_COLUMNS`] of `row` at `at`.
pub(crate) fn type_at(row: &Row, at: usize) -> String {
    let user = flag(row, at + 5);
    let own = name(row, at);
    let own = match text(row, at + 6) {
        // A type of the user's, with its schema unless it is `dbo`'s.
        Some(schema) if user && schema != "dbo" => format!("{schema}.{own}"),
        _ => own,
    };
    type_text(&own, &name(row, at + 1), int(row, at + 2), int(row, at + 3), int(row, at + 4), user)
}

/// For a column of a type of the user's, the system type it is over as SQL Server writes it,
/// with its length (`nvarchar(20)`), from the [`TYPE_COLUMNS`] of `row` at `at`; `None` for a
/// column of any other type.
pub(crate) fn base_at(row: &Row, at: usize) -> Option<String> {
    let base = name(row, at + 1);
    flag(row, at + 5).then(|| type_text(&base, &base, int(row, at + 2), int(row, at + 3), int(row, at + 4), false))
}

/// Type `name` (of system type `base`) as SQL Server writes it: with its length (`nvarchar(50)`,
/// `varbinary(max)`; a Unicode type's in characters), precision and scale (`decimal(12,2)`) or
/// fractional digits (`datetime2(3)`). A type of the user's carries them itself.
pub(crate) fn type_text(name: &str, base: &str, max_length: i32, precision: i32, scale: i32, user: bool) -> String {
    if user {
        return name.to_string();
    }
    let length = |chars: i32| if max_length == -1 { "max".to_string() } else { chars.to_string() };
    match base {
        "varchar" | "char" | "varbinary" | "binary" => format!("{name}({})", length(max_length)),
        "nvarchar" | "nchar" => format!("{name}({})", length(max_length / 2)),
        "decimal" | "numeric" => format!("{name}({precision},{scale})"),
        "datetime2" | "time" | "datetimeoffset" => format!("{name}({scale})"),
        _ => name.to_string(),
    }
}

/// The schemas of the session's database the tree lists, by name.
pub(crate) async fn schemas(conn: &mut Conn) -> Result<Vec<String>, DbError> {
    let sql = format!("SELECT s.name FROM sys.schemas s WHERE {OWN_SCHEMAS} ORDER BY s.name");
    Ok(rows(conn, &sql, &[]).await?.iter().map(|r| name(r, 0)).collect())
}

/// The databases a session of the login may open, by name: those online whose access the login
/// has (`HAS_DBACCESS`: its user there, `guest`, or a server permission that reaches every
/// database). A database restoring, offline or single-user elsewhere takes no new session.
pub(crate) const DATABASES: &str =
    "SELECT d.name FROM sys.databases d WHERE d.state = 0 AND HAS_DBACCESS(d.name) = 1 ORDER BY d.name";

/// The databases of [`DATABASES`].
pub(crate) async fn databases(conn: &mut Conn) -> Result<Vec<String>, DbError> {
    Ok(rows(conn, DATABASES, &[]).await?.iter().map(|r| name(r, 0)).collect())
}

/// The database the session is in, as the profile names it (the server took that name), else
/// as the server does: the one database the tree lists.
pub(crate) async fn home(conn: &mut Conn, profile_database: &str) -> Result<String, DbError> {
    if !profile_database.is_empty() {
        return Ok(profile_database.to_string());
    }
    let row = rows(conn, "SELECT DB_NAME()", &[]).await?;
    Ok(row.first().map(|r| name(r, 0)).unwrap_or_default())
}

/// A subquery of the size in bytes of table `object` (an expression of its number): every page
/// allocated to its heap or clustered index, its other indexes, their large values and row
/// overflow (a partition's), and its columnstore indexes' delta stores (a row group's).
pub(crate) fn size_of(object: &str) -> String {
    format!(
        "(SELECT CAST(SUM(a.total_pages) AS bigint) * 8192 FROM sys.allocation_units a \
             WHERE a.container_id IN (SELECT p.hobt_id FROM sys.partitions p WHERE p.object_id = {object} \
                 UNION SELECT p.partition_id FROM sys.partitions p WHERE p.object_id = {object} \
                 UNION SELECT g.delta_store_hobt_id FROM sys.column_store_row_groups g \
                     WHERE g.object_id = {object} AND g.delta_store_hobt_id IS NOT NULL))"
    )
}

/// The tables and views of `schema`, the tables with the estimates of their rows (of the heap
/// or the clustered index) and size ([`size_of`]).
///
/// Another session's schema change not committed yet holds the catalogue's rows of what it
/// changes, and a plain read of the schema's objects passes every object's row: it would give
/// up beside any such change in the database. The list is read past the rows a change holds
/// (`READPAST`): it never waits, and never shows a name the change may still undo, but it
/// leaves out the objects being changed (made, renamed or altered). A second read of the ids
/// and types alone, uncommitted ones too (`NOLOCK`), finds them: they are counted
/// ([`SchemaObjects::changing`]), and nothing else of that read is kept, so no name of a change
/// not committed reaches the tree. A table being dropped is in neither read: it is left out,
/// and not counted, until the drop ends. The estimates are a third read ([`estimates`]).
pub(crate) async fn objects(conn: &mut Conn, schema: &str) -> Result<SchemaObjects, DbError> {
    let sql = format!(
        "SELECT o.object_id, o.name, CAST(CASE o.type WHEN 'V' THEN 1 ELSE 0 END AS int) \
         FROM sys.objects o WITH (READPAST) JOIN sys.schemas s WITH (READPAST) ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND {OWN_SCHEMAS} AND {LISTED} ORDER BY o.name"
    );
    let listed = rows(conn, &sql, &[&schema]).await?;
    let sql = format!(
        "SELECT o.object_id, CAST(CASE o.type WHEN 'V' THEN 1 ELSE 0 END AS int) \
         FROM sys.objects o WITH (NOLOCK) JOIN sys.schemas s WITH (NOLOCK) ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND {OWN_SCHEMAS} AND {LISTED}"
    );
    let all = rows(conn, &sql, &[&schema]).await?;
    let stats = estimates(conn, schema).await?;
    let mut out = SchemaObjects::default();
    let mut ids = HashSet::new();
    for r in &listed {
        let (id, name) = (int(r, 0), name(r, 1));
        ids.insert(id);
        if flag(r, 2) {
            out.views.push(name);
            continue;
        }
        if let Some(s) = stats.get(&id) {
            out.stats.insert(name.clone(), *s);
        }
        out.tables.push(name);
    }
    for r in all.iter().filter(|r| !ids.contains(&int(r, 0))) {
        match flag(r, 1) {
            true => out.changing.views += 1,
            false => out.changing.tables += 1,
        }
    }
    Ok(out)
}

/// The procedures and functions of `schema` written in T-SQL: those with a text to show. CLR and
/// extended ones have none, and are left out. Read as [`objects`] reads the tables: past the rows
/// another session's schema change holds, then the ids and types alone with those, to count the
/// ones left out.
pub(crate) async fn routines(conn: &mut Conn, schema: &str) -> Result<SchemaRoutines, DbError> {
    let procedure = "CAST(CASE o.type WHEN 'P' THEN 1 ELSE 0 END AS int)";
    let sql = format!(
        "SELECT o.object_id, o.name, {procedure} \
         FROM sys.objects o WITH (READPAST) JOIN sys.schemas s WITH (READPAST) ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND {OWN_SCHEMAS} AND {ROUTINES} ORDER BY o.name"
    );
    let listed = rows(conn, &sql, &[&schema]).await?;
    let sql = format!(
        "SELECT o.object_id, {procedure} \
         FROM sys.objects o WITH (NOLOCK) JOIN sys.schemas s WITH (NOLOCK) ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND {OWN_SCHEMAS} AND {ROUTINES}"
    );
    let all = rows(conn, &sql, &[&schema]).await?;
    let mut out = SchemaRoutines::default();
    let mut ids = HashSet::new();
    for r in &listed {
        ids.insert(int(r, 0));
        let list = if flag(r, 2) { &mut out.procedures } else { &mut out.functions };
        list.push(Routine { name: name(r, 1), ..Routine::default() });
    }
    for r in all.iter().filter(|r| !ids.contains(&int(r, 0))) {
        match flag(r, 1) {
            true => out.changing.procedures += 1,
            false => out.changing.functions += 1,
        }
    }
    Ok(out)
}

/// The estimates of the tables of `schema` ([`objects`]), by number; none when another
/// session's schema change holds rows they pass (`sys.partitions` is not read by the table
/// alone: a table made or dropped and not committed yet is in the way of any other's), as they
/// are not known then.
async fn estimates(conn: &mut Conn, schema: &str) -> Result<HashMap<i32, RelationStats>, DbError> {
    let sql = format!(
        "SELECT o.object_id, \
             (SELECT CAST(SUM(p.rows) AS bigint) FROM sys.partitions p \
                 WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)), \
             {} \
         FROM sys.objects o WITH (READPAST) JOIN sys.schemas s WITH (READPAST) ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND {OWN_SCHEMAS} AND o.type = 'U' AND o.is_ms_shipped = 0",
        size_of("o.object_id")
    );
    let found = match rows(conn, &sql, &[&schema]).await {
        Ok(found) => found,
        Err(DbError::Locked) => return Ok(HashMap::new()),
        Err(e) => return Err(e),
    };
    let count = |v: Option<i64>| v.and_then(|n| u64::try_from(n).ok());
    Ok(found.iter().map(|r| (int(r, 0), RelationStats { rows: count(big(r, 1)), bytes: count(big(r, 2)) })).collect())
}

/// One column of a listed table or view, as the catalogue and the keys read it.
pub(crate) struct ListedColumn {
    pub object: i32,
    pub schema: String,
    pub table: String,
    pub view: bool,
    /// `None`: a table or view whose columns this user may not see.
    pub column: Option<(i16, String, String)>,
    pub generated: Generated,
    pub not_null: bool,
    /// Its collation's name; `None`: its type takes no collation.
    pub collation: Option<String>,
}

/// Every column of every listed table and view, in order.
async fn listed_columns(conn: &mut Conn) -> Result<Vec<ListedColumn>, DbError> {
    let sql = format!(
        "SELECT o.object_id, s.name, o.name, CAST(CASE o.type WHEN 'V' THEN 1 ELSE 0 END AS int), \
             CAST(c.column_id AS int), c.name, CAST(c.is_computed AS int), CAST(c.is_identity AS int), \
             CAST(c.generated_always_type AS int), {TYPE_COLUMNS}, CAST(c.is_nullable AS int), c.collation_name \
         FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             LEFT JOIN sys.columns c ON c.object_id = o.object_id \
             LEFT JOIN sys.types t ON t.user_type_id = c.user_type_id \
         WHERE {OWN_SCHEMAS} AND {LISTED} ORDER BY s.name, o.name, c.column_id"
    );
    let rows = rows(conn, &sql, &[]).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let column = text(r, 5).and_then(|n| Some((i16::try_from(int(r, 4)).ok()?, n, type_at(r, 9))));
            let generated = if flag(r, 6) || int(r, 8) != 0 || name(r, 10) == "timestamp" {
                // Computed, a period column of a temporal table, or a `rowversion`: the server
                // fills it, and takes no value for it.
                Generated::Expression
            } else if flag(r, 7) {
                // An identity takes a value only under `SET IDENTITY_INSERT … ON`.
                Generated::IdentityAlways
            } else {
                Generated::No
            };
            ListedColumn {
                object: int(r, 0),
                schema: name(r, 1),
                table: name(r, 2),
                view: flag(r, 3),
                column,
                generated,
                not_null: !flag(r, 16),
                collation: text(r, 17),
            }
        })
        .collect())
}

/// The listed tables and views with their columns in order, for completion.
pub(crate) async fn catalog(conn: &mut Conn) -> Result<Catalog, DbError> {
    let schemas = schemas(conn).await?;
    let mut relations: Vec<Relation> = Vec::new();
    for c in listed_columns(conn).await? {
        let same = relations.last().is_some_and(|r| r.schema == c.schema && r.name == c.table);
        if !same {
            relations.push(Relation { schema: c.schema, name: c.table, is_view: c.view, columns: Vec::new() });
        }
        if let (Some(r), Some((_, name, ty))) = (relations.last_mut(), c.column) {
            r.columns.push(ColumnInfo::new(name, ty));
        }
    }
    Ok(Catalog { schemas, relations })
}

/// The key metadata of every listed table and view ([`keys::catalog`]): primary keys, foreign
/// keys, unique keys (a unique constraint, or a unique index without a filter), the columns the
/// server fills, and the links between the tables. Three statements, each sent again while a
/// lock is in its way ([`rows`]); one that still gives up fails the whole read.
pub(crate) async fn keys(conn: &mut Conn) -> Result<KeyCatalog, DbError> {
    let columns = listed_columns(conn).await?;
    let sql = format!(
        "SELECT i.object_id, i.index_id, CAST(i.is_primary_key AS int), CAST(ic.column_id AS int), \
             CAST(i.is_disabled AS int) \
         FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
             JOIN sys.objects o ON o.object_id = i.object_id JOIN sys.schemas s ON s.schema_id = o.schema_id \
         WHERE {OWN_SCHEMAS} AND {LISTED} AND (i.is_primary_key = 1 OR (i.is_unique = 1 AND i.has_filter = 0)) \
             AND i.is_hypothetical = 0 AND ic.key_ordinal > 0 \
         ORDER BY i.object_id, i.index_id, ic.key_ordinal"
    );
    let mut indexes: Vec<(i32, keys::IndexRow)> = Vec::new();
    for r in rows(conn, &sql, &[]).await? {
        let (object, index) = (int(&r, 0), int(&r, 1));
        if indexes.last().is_none_or(|(i, k)| (k.table, *i) != (object, index)) {
            let row =
                keys::IndexRow { table: object, primary: flag(&r, 2), disabled: flag(&r, 4), columns: Vec::new() };
            indexes.push((index, row));
        }
        if let (Some((_, k)), Ok(n)) = (indexes.last_mut(), i16::try_from(int(&r, 3))) {
            k.columns.push(n);
        }
    }
    // A key the user can see is on a table the user can see; the table it references may be
    // one the user cannot see, of which only the id and column numbers show.
    let sql = "SELECT fk.object_id, fk.name, fk.parent_object_id, fk.referenced_object_id, \
             CAST(fk.is_disabled AS int), CAST(fk.is_not_trusted AS int), \
             CAST(fkc.parent_column_id AS int), CAST(fkc.referenced_column_id AS int) \
         FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
         ORDER BY fk.object_id, fkc.constraint_column_id";
    let mut foreign: Vec<(i32, keys::ForeignRow)> = Vec::new();
    for r in rows(conn, sql, &[]).await? {
        let constraint = int(&r, 0);
        if foreign.last().is_none_or(|(c, _)| *c != constraint) {
            let row = keys::ForeignRow {
                name: name(&r, 1),
                table: int(&r, 2),
                target: int(&r, 3),
                disabled: flag(&r, 4),
                not_trusted: flag(&r, 5),
                columns: Vec::new(),
                target_columns: Vec::new(),
            };
            foreign.push((constraint, row));
        }
        if let (Some((_, f)), Ok(n), Ok(m)) = (foreign.last_mut(), i16::try_from(int(&r, 6)), i16::try_from(int(&r, 7)))
        {
            f.columns.push(n);
            f.target_columns.push(m);
        }
    }
    Ok(keys::catalog(
        columns,
        indexes.into_iter().map(|(_, k)| k).collect(),
        foreign.into_iter().map(|(_, f)| f).collect(),
    ))
}

/// Whether the metadata session answers `cmd` ([`answer`]).
pub(crate) fn serves(cmd: &DbCommand) -> bool {
    matches!(
        cmd,
        DbCommand::LoadSchemas
            | DbCommand::LoadObjects { .. }
            | DbCommand::LoadRoutines { .. }
            | DbCommand::LoadCatalog
            | DbCommand::LoadKeys
            | DbCommand::LoadDatabases
            | DbCommand::LoadStructure { .. }
            | DbCommand::LoadTableKeys { .. }
            | DbCommand::LoadDdl { .. }
            | DbCommand::LoadChildren { .. }
    )
}

/// The answer to `cmd`, one the session [`serves`]; `home` is the database it is in.
pub(crate) async fn answer(conn: &mut Conn, home: &str, cmd: DbCommand) -> DbEvent {
    match cmd {
        DbCommand::LoadSchemas => DbEvent::Schemas(schemas(conn).await),
        DbCommand::LoadObjects { schema } => {
            let result = objects(conn, &schema).await;
            DbEvent::Objects { schema, result }
        }
        DbCommand::LoadRoutines { schema } => {
            let result = routines(conn, &schema).await;
            DbEvent::Routines { schema, result }
        }
        DbCommand::LoadCatalog => DbEvent::Catalog(catalog(conn).await),
        DbCommand::LoadKeys => DbEvent::Keys(keys(conn).await),
        DbCommand::LoadDatabases => DbEvent::Databases(databases(conn).await),
        DbCommand::LoadStructure { schema, table } => {
            let result = structure::structure(conn, &schema, &table).await.map(Box::new);
            DbEvent::Structure { schema, table, result }
        }
        DbCommand::LoadTableKeys { id, schema, table } => {
            DbEvent::TableKeys { id, result: structure::order_keys(conn, &schema, &table).await }
        }
        DbCommand::LoadDdl { id, object } => DbEvent::Ddl { id, result: ddl::ddl(conn, home, &object).await },
        // No table of SQL Server's reads another's rows: a partition is no table of its own.
        DbCommand::LoadChildren { id, .. } => DbEvent::Children { id, result: Ok(Default::default()) },
        cmd => cmd.not_supported(),
    }
}

/// What the metadata session says when it opens: the schemas, the completion catalogue, the
/// keys. The database it is in, as [`home`] names it.
pub(crate) async fn opened(conn: &mut Conn, profile_database: &str, send: impl Fn(DbEvent)) -> Result<String, DbError> {
    let home = home(conn, profile_database).await?;
    send(DbEvent::Schemas(schemas(conn).await));
    send(DbEvent::Catalog(catalog(conn).await));
    send(DbEvent::Keys(keys(conn).await));
    Ok(home)
}

#[cfg(test)]
mod tests;
