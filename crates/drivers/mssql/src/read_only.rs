//! The proof that a read-only profile's login can write nothing, read from the server when each
//! of its sessions opens (a session opened again, or one in another database, proves it again).
//! No setting of a SQL Server session makes it read-only, so a read-only profile opens only when
//! the server's own facts show that the login holds nothing that writes, in every database it may
//! open (a statement may name another database's tables):
//!
//! * the server: its effective permissions ([`SERVER_SQL`], `fn_my_permissions`) only those that
//!   read, no server role but `public`, no grant on a login, a role or an endpoint but `CONNECT`
//!   on an endpoint, and no linked server (what a login may do through one is not shown to it);
//!   and `VIEW ANY DATABASE` held, as without it `sys.databases` leaves out databases the login
//!   may open but does not own, which then could not be checked;
//! * each database the login may open (`HAS_DBACCESS`): its effective permissions there
//!   ([`DATABASE_SQL`]) only those that read, no fixed role but those that read or deny, no grant
//!   to its user, one of its roles or `public` on anything (a schema, an object, a column, a
//!   type, a role, …) but `SELECT`, `VIEW DEFINITION` and `VIEW CHANGE TRACKING` (the server's
//!   own `EXECUTE` of its shipped procedures to `public` aside: they check their own
//!   permissions), and nothing it owns (an owner may do anything to what it owns, which no grant
//!   shows), the empty schemas every database gives `guest` and the fixed roles aside.
//!
//! Anything else (a fact that does not read so, an error, a value the server did not give) is no
//! proof: the session does not open, and the first fact that failed says why
//! ([`DbError::ReadOnlyWrites`]). Azure SQL Database
//! and Managed Instance are not checked, so they are refused.
//!
//! What it cannot prove: a grant, a role or an ownership given after the session opened; what a
//! procedure the server ships does inside; an application role, which switches a session's
//! permissions (`sp_setapprole`); a database that comes online, or that the login may open,
//! after the session opened. The statement classifier refuses every statement but a read on a
//! read-only session (an `EXEC` among them), which covers the procedures and application roles.

use crate::connect::{Conn, db_error};
use datarig_core::driver::{DbError, WriteFact};
use datarig_core::engine::{Fact, Provider, ServerFacts};
use tiberius::Row;

/// The facts of the server that do not read: one row each, its kind and what it is (none when
/// the login's server permissions prove it reads only).
pub(crate) const SERVER_SQL: &str = "\
SELECT N'server_permission', CAST(permission_name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.fn_my_permissions(NULL, N'SERVER') \
  WHERE permission_name NOT IN (N'CONNECT SQL', N'VIEW ANY DATABASE', N'VIEW ANY DEFINITION', N'VIEW SERVER STATE', \
    N'VIEW SERVER PERFORMANCE STATE', N'VIEW SERVER SECURITY STATE', N'VIEW ANY PERFORMANCE DEFINITION', \
    N'VIEW ANY SECURITY DEFINITION') \
UNION ALL SELECT N'server_role', CAST(name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.login_token \
  WHERE type = N'SERVER ROLE' AND name <> N'public' \
UNION ALL SELECT N'server_grant', CAST(p.permission_name + N' on ' + p.class_desc AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.server_permissions p \
  WHERE p.grantee_principal_id IN (SELECT principal_id FROM sys.login_token) AND p.state IN ('G', 'W') \
    AND p.class <> 100 AND NOT (p.class = 105 AND p.permission_name = N'CONNECT') \
UNION ALL SELECT N'linked_server', CAST(name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.servers \
  WHERE is_linked = 1 \
UNION ALL SELECT N'database_access_unknown', CAST(name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.databases WHERE state = 0 AND HAS_DBACCESS(name) IS NULL \
UNION ALL SELECT N'databases_hidden', CAST(N'VIEW ANY DATABASE' AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  WHERE ISNULL(HAS_PERMS_BY_NAME(NULL, NULL, N'VIEW ANY DATABASE'), 0) <> 1";

/// The databases to prove the login reads only in: those online it may open.
pub(crate) const DATABASES_SQL: &str =
    "SELECT name FROM sys.databases WHERE state = 0 AND HAS_DBACCESS(name) = 1 ORDER BY name";

/// The facts of the session's database that do not read, one row each as [`SERVER_SQL`].
pub(crate) const DATABASE_SQL: &str = "\
SELECT N'database_permission', CAST(permission_name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.fn_my_permissions(NULL, N'DATABASE') \
  WHERE permission_name NOT IN (N'CONNECT', N'SELECT', N'VIEW DEFINITION', N'SHOWPLAN', N'VIEW DATABASE STATE', \
    N'VIEW DATABASE PERFORMANCE STATE', N'VIEW DATABASE SECURITY STATE', N'VIEW SECURITY DEFINITION', \
    N'VIEW PERFORMANCE DEFINITION', N'VIEW CRYPTOGRAPHICALLY SECURED DEFINITION', \
    N'VIEW ANY COLUMN ENCRYPTION KEY DEFINITION', N'VIEW ANY COLUMN MASTER KEY DEFINITION') \
UNION ALL SELECT N'database_role', CAST(r.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.user_token t JOIN sys.database_principals r ON r.principal_id = t.principal_id \
  WHERE r.is_fixed_role = 1 AND r.name NOT IN (N'db_datareader', N'db_denydatareader', N'db_denydatawriter') \
UNION ALL SELECT N'grant', CAST(p.permission_name + N' on ' + p.class_desc + N' ' + ISNULL(CASE p.class \
      WHEN 1 THEN OBJECT_SCHEMA_NAME(p.major_id) + N'.' + OBJECT_NAME(p.major_id) \
      WHEN 3 THEN SCHEMA_NAME(p.major_id) \
      WHEN 4 THEN USER_NAME(p.major_id) END, CAST(p.major_id AS nvarchar(20))) AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.database_permissions p \
  WHERE p.grantee_principal_id IN (SELECT principal_id FROM sys.user_token) AND p.state IN ('G', 'W') \
    AND p.class <> 0 AND p.permission_name NOT IN (N'SELECT', N'VIEW DEFINITION', N'VIEW CHANGE TRACKING') \
    AND NOT (p.grantee_principal_id = 0 AND p.class = 1 AND p.permission_name = N'EXECUTE' \
      AND (p.major_id < 0 OR OBJECTPROPERTY(p.major_id, 'IsMSShipped') = 1)) \
UNION ALL SELECT N'owned', CAST(s.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.schemas s \
  WHERE s.principal_id IN (SELECT principal_id FROM sys.user_token) \
    AND NOT (s.name IN (N'guest', N'db_datareader', N'db_denydatareader', N'db_denydatawriter') \
      AND s.principal_id = DATABASE_PRINCIPAL_ID(s.name) \
      AND NOT EXISTS (SELECT 1 FROM sys.all_objects o WHERE o.schema_id = s.schema_id)) \
UNION ALL SELECT N'owned', CAST(SCHEMA_NAME(o.schema_id) + N'.' + o.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.objects o WHERE o.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(r.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.database_principals r \
  WHERE r.owning_principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(t.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.types t \
  WHERE t.is_user_defined = 1 AND t.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(x.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.xml_schema_collections x WHERE x.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(a.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.assemblies a \
  WHERE a.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(c.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT FROM sys.certificates c \
  WHERE c.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(k.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.asymmetric_keys k WHERE k.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(k.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.symmetric_keys k WHERE k.principal_id IN (SELECT principal_id FROM sys.user_token) \
UNION ALL SELECT N'owned', CAST(f.name AS nvarchar(400)) COLLATE DATABASE_DEFAULT \
  FROM sys.fulltext_catalogs f WHERE f.principal_id IN (SELECT principal_id FROM sys.user_token)";

/// [`DATABASE_SQL`] run in database `@P1`, on the session's connection (`sp_executesql` of that
/// database runs in it, and the session stays where it is).
const IN_DATABASE_SQL: &str = "DECLARE @run nvarchar(300) = QUOTENAME(@P1) + N'.sys.sp_executesql'; EXEC @run @P2";

/// What the server's facts prove of the login of a session on `conn` to a server of `facts`:
/// nothing that writes, or the first fact that does ([`DbError::ReadOnlyWrites`]), or why it
/// could not be told ([`DbError::ReadOnlyUnchecked`], [`DbError::ReadOnlyAzure`]).
pub(crate) async fn prove(conn: &mut Conn, facts: &ServerFacts) -> Result<(), DbError> {
    if matches!(facts.provider, Fact::Known(Provider::AzureDatabase)) {
        return Err(DbError::ReadOnlyAzure);
    }
    let unchecked = DbError::ReadOnlyUnchecked;
    let rows = conn.simple_query(SERVER_SQL).await.map_err(|e| unchecked(shown(&e)))?.into_first_result().await;
    if let Some((fact, what)) = first(rows.map_err(|e| unchecked(shown(&e)))?).map_err(unchecked)? {
        return Err(DbError::ReadOnlyWrites { fact, what, database: None });
    }
    let databases = conn.simple_query(DATABASES_SQL).await.map_err(|e| unchecked(shown(&e)))?.into_first_result().await;
    let databases: Vec<String> = databases
        .map_err(|e| unchecked(shown(&e)))?
        .iter()
        .map(|r| r.try_get::<&str, _>(0).ok().flatten().map(str::to_string).ok_or_else(not_given))
        .collect::<Result<_, _>>()
        .map_err(unchecked)?;
    for db in databases {
        let params: [&dyn tiberius::ToSql; 2] = [&db, &DATABASE_SQL];
        let rows = conn.query(IN_DATABASE_SQL, &params).await.map_err(|e| unchecked(shown(&e)))?;
        let rows = rows.into_first_result().await.map_err(|e| unchecked(shown(&e)))?;
        if let Some((fact, what)) = first(rows).map_err(unchecked)? {
            return Err(DbError::ReadOnlyWrites { fact, what, database: Some(db) });
        }
    }
    Ok(())
}

/// The fact and the name of the first row of a check; a value the server did not give, or a
/// fact the app does not know, is no proof.
fn first(rows: Vec<Row>) -> Result<Option<(WriteFact, String)>, String> {
    let Some(row) = rows.first() else { return Ok(None) };
    let text = |i: usize| row.try_get::<&str, _>(i).ok().flatten().map(str::to_string).ok_or_else(not_given);
    let fact = match text(0)?.as_str() {
        "server_permission" => WriteFact::ServerPermission,
        "server_role" => WriteFact::ServerRole,
        "server_grant" => WriteFact::ServerGrant,
        "linked_server" => WriteFact::LinkedServer,
        "database_access_unknown" => WriteFact::DatabaseAccessUnknown,
        "databases_hidden" => WriteFact::DatabasesHidden,
        "database_permission" => WriteFact::DatabasePermission,
        "database_role" => WriteFact::DatabaseRole,
        "grant" => WriteFact::Grant,
        "owned" => WriteFact::Owned,
        other => return Err(format!("a check answered a fact the app does not know: {other}")),
    };
    Ok(Some((fact, text(1)?)))
}

fn not_given() -> String {
    "the server did not give a value it was asked for".to_string()
}

/// The server's error, as the app says it.
fn shown(e: &tiberius::error::Error) -> String {
    let error: DbError = db_error(e);
    error.raw().into_owned()
}
