//! What the driver knows of the engine it serves, SQL Server: the engines it serves
//! ([`ENGINES`]), what it offers ([`capabilities`]) and what a server is, as it answers at
//! connect ([`FACTS_SQL`], [`facts_of`]).

use datarig_core::driver::{Capabilities, DbError, EditFormat, ExplainFormat};
use datarig_core::engine::{
    EngineFacts, EngineId, EngineSpec, Fact, MSSQL_MONITOR, MonitorRules, MssqlFacts, PingIdentity, Provider,
    ServerFacts, Topology, Version, Why,
};
use datarig_core::monitor::MonitorFormat;
use datarig_core::monitor::format::MssqlMonitor;
use datarig_core::sql::dialect::Dialect;

/// The dialect its text is read and written in.
pub(crate) const DIALECT: Dialect = Dialect::Mssql;

/// The format its rows are edited and imported in.
pub(crate) const EDIT: EditFormat = EditFormat::Mssql;

/// The engines the driver serves.
pub(crate) const ENGINES: &[EngineId] = &[EngineId::SqlServer];

/// The engine's row of the registry.
pub(crate) fn spec() -> &'static EngineSpec {
    EngineId::SqlServer.spec()
}

/// What the driver offers: statements run on a query session, a held result read to its end at
/// once (it keeps its request, and the locks its statement took, open on the server); the
/// schema tree, the key metadata, a table's structure and an object's DDL read on the metadata
/// session (`meta`), in the database a session opened in; plans in the XML showplan (`query::plan`);
/// a result's rows edited in SQL Server's format (`apply`). Manual commit follows the engine's
/// rules.
pub(crate) fn capabilities() -> Capabilities {
    let manual_commit = match EngineId::SqlServer.spec().tx.manual_commit() {
        Fact::Known(()) => true,
        Fact::No(_) | Fact::Unknown(_) => false,
    };
    Capabilities {
        server_paging: false,
        introspection: true,
        key_metadata: true,
        // A session opens in the database the caller chose (the login's), and says where it is.
        contexts: true,
        structure: true,
        structure_at_once: false,
        routines: true,
        ddl: true,
        explain: Some(ExplainFormat::MssqlShowplanXml),
        reads_held_to_end: true,
        export: true,
        manual_commit,
        edit: Some(EDIT),
        monitor: false,
    }
}

/// What the server says it is, in one row: its version number (`16.0.4135.4`), which engine runs
/// the database (`SERVERPROPERTY('EngineEdition')`), the edition's name and its version line.
pub(crate) const FACTS_SQL: &str = "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), \
     CAST(SERVERPROPERTY('EngineEdition') AS int), CAST(SERVERPROPERTY('Edition') AS nvarchar(128)), @@VERSION";

/// Whether the catalogue of the session's database compares names without the case of ASCII
/// letters: the server's own answer, every letter compared (a Turkish collation, where `i` and
/// `I` are two letters, says no). `CATALOG_DEFAULT` is the collation of the database's names: the
/// database's own, or the fixed one of a contained database. No object is read, so it takes no
/// permission and waits for no lock.
pub(crate) const NAMES_SQL: &str = "SELECT CASE WHEN N'abcdefghijklmnopqrstuvwxyz' COLLATE CATALOG_DEFAULT \
     = N'ABCDEFGHIJKLMNOPQRSTUVWXYZ' THEN 1 ELSE 0 END";

/// Which session the connection is: its number, when it logged in, and whether its login may see
/// the other sessions of the server (without that permission it sees its own only, and one that
/// is not listed says nothing): `VIEW SERVER STATE` shows them, and so does SQL Server 2022's `VIEW
/// SERVER PERFORMANCE STATE` alone. Read in one batch with [`NAMES_SQL`].
pub(crate) const SESSION_SQL: &str = "SELECT CAST(@@SPID AS int), CONVERT(varchar(23), s.login_time, 126), \
     CASE WHEN HAS_PERMS_BY_NAME(NULL, NULL, 'VIEW SERVER STATE') = 1 \
     OR HAS_PERMS_BY_NAME(NULL, NULL, 'VIEW SERVER PERFORMANCE STATE') = 1 THEN 1 ELSE 0 END FROM sys.dm_exec_sessions s WHERE s.session_id = @@SPID";

/// The monitor's rules. The engine's row does not name them while the app does not offer the
/// monitor.
pub(crate) fn monitor_rules() -> Result<&'static dyn MonitorRules, Why> {
    Ok(MSSQL_MONITOR)
}

/// What the monitor reads the server with, from what its probe found.
pub(crate) fn monitor_format(m: MssqlMonitor) -> MonitorFormat {
    MonitorFormat::SqlServer(m)
}

/// The query that says whether session `id`, logged in at `login`, is still on its server: the
/// server gives a number again, not with the same login. `None` when the login does not see it
/// (`sees`: [`SESSION_SQL`]).
pub(crate) fn session_there(id: Option<i32>, login: Option<&str>, sees: Option<i32>) -> Option<String> {
    let (id, login) = (id?, login?);
    (sees == Some(1)).then(|| {
        format!("SELECT COUNT(*) FROM sys.dm_exec_sessions WHERE session_id = {id} AND login_time = '{login}'")
    })
}

/// The oldest version the driver works with: SQL Server 2017.
pub(crate) const OLDEST: Version = Version::new(14, 0, 0);

/// `SERVERPROPERTY('EngineEdition')` of Azure SQL Database.
const AZURE_SQL_DATABASE: i32 = 5;

/// `SERVERPROPERTY('EngineEdition')` of Azure SQL Managed Instance.
const AZURE_SQL_MANAGED_INSTANCE: i32 = 8;

/// The version `ProductVersion` names: its first three numbers (`16.0.4135.4` is 16.0.4135);
/// `None` for anything else.
pub(crate) fn product_version(text: &str) -> Option<Version> {
    let mut parts = text.split('.');
    let mut number = || -> Option<u16> {
        let p = parts.next()?;
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse().ok()).flatten()
    };
    let (major, minor, patch) = (number()?, number()?, number()?);
    // A fourth number at most (the revision), and nothing after it.
    match parts.next() {
        None => {}
        Some(revision) if !revision.is_empty() && revision.bytes().all(|b| b.is_ascii_digit()) => {}
        Some(_) => return None,
    }
    parts.next().is_none().then_some(Version::new(major, minor, patch))
}

/// The facts of a server that answered [`FACTS_SQL`] with `product` (its version number),
/// `engine_edition` and `edition`, and [`NAMES_SQL`] with `names_ignore_case`: reached directly
/// (TDS has no pooler between that keeps no session), Azure SQL Database and Managed Instance as
/// Azure's.
pub(crate) fn facts_of(
    product: Option<&str>,
    engine_edition: Option<i32>,
    edition: Option<String>,
    names_ignore_case: Option<bool>,
) -> ServerFacts {
    let version = product.and_then(product_version).map_or(Fact::Unknown(Why::VersionUnknown), Fact::Known);
    let provider = match engine_edition {
        Some(AZURE_SQL_DATABASE | AZURE_SQL_MANAGED_INSTANCE) => Fact::Known(Provider::AzureDatabase),
        Some(_) => Fact::Known(Provider::Standard),
        None => Fact::Unknown(Why::NotChecked),
    };
    ServerFacts {
        version,
        version_text: product.map(str::to_string),
        provider,
        topology: Fact::Known(Topology::Direct),
        detail: EngineFacts::SqlServer(MssqlFacts { edition, engine_edition, names_ignore_case }),
    }
}

/// Whether the driver works with the server of `facts`: SQL Server 2017 (14.0) or newer. A
/// version that is not known is let through, as the rules of a version not known answer, and so
/// is Azure SQL Database and Managed Instance, which always run the current engine and report
/// `12.0` whatever it is.
pub(crate) fn supported(facts: &ServerFacts) -> Result<(), DbError> {
    if facts.provider == Fact::Known(Provider::AzureDatabase) {
        return Ok(());
    }
    match &facts.version {
        Fact::Known(v) if *v < OLDEST => Err(DbError::VersionUnsupported {
            server: format!("SQL Server {}", facts.version_text.as_deref().unwrap_or_default()),
            needed: "SQL Server 2017 (14.0)".to_string(),
        }),
        Fact::Known(_) | Fact::No(_) | Fact::Unknown(_) => Ok(()),
    }
}

/// The first line of the server's version line (`@@VERSION` runs over several), blanks around it
/// trimmed.
pub(crate) fn first_line(line: &str) -> String {
    line.lines().next().unwrap_or_default().trim().to_string()
}

/// What a test connection learns of the server of `facts`.
pub(crate) fn identity(facts: &ServerFacts) -> PingIdentity {
    PingIdentity { engine: Fact::Known(EngineId::SqlServer), version: facts.version.clone() }
}

#[cfg(test)]
mod tests;
