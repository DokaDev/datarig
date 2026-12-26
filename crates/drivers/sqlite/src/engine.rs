//! What the driver knows of the engine it serves, SQLite: the engines it serves ([`ENGINES`]),
//! what it offers ([`capabilities`]) and the facts of a session's connection ([`facts`]).

use datarig_core::driver::{Capabilities, EditFormat, ExplainFormat};
use datarig_core::engine::{
    EngineFacts, EngineId, EngineSpec, Fact, PingIdentity, Provider, ServerFacts, SqliteFacts, Topology, Version, Why,
};
use datarig_core::sql::dialect::Dialect;
use std::sync::Arc;

/// The engines the driver serves.
pub(crate) const ENGINES: &[EngineId] = &[EngineId::Sqlite];

/// The dialect SQLite's text is read and written in (names quoted, the lexer's rules).
pub(crate) const DIALECT: Dialect = Dialect::Sqlite;

/// The format its rows are edited and imported in.
pub(crate) const EDIT: EditFormat = EditFormat::Sqlite;

/// What the driver offers: statements run on a query session, their results read page by page
/// and held until read to their end, which the app does at once; the schema tree, the key
/// metadata, a table's structure and DDL read on the metadata session (`meta`); a table's rows
/// counted and exported (`own`), a result's rows edited in SQLite's format (`apply`), and a
/// statement's plan asked with `EXPLAIN QUERY PLAN`, run like any statement. Manual commit
/// follows the engine's rules.
pub(crate) fn capabilities() -> Capabilities {
    let manual_commit = match EngineId::Sqlite.spec().tx.manual_commit() {
        Fact::Known(()) => true,
        Fact::No(_) | Fact::Unknown(_) => false,
    };
    Capabilities {
        server_paging: true,
        introspection: true,
        key_metadata: true,
        // One file is one database: no other to switch to.
        contexts: false,
        structure: true,
        structure_at_once: false,
        // SQLite has no stored routines.
        routines: false,
        ddl: true,
        explain: Some(ExplainFormat::SqliteQueryPlan),
        // A result held open keeps its statement, and with it the file's shared lock, until it
        // is read to its end: a writer of another connection waits for it.
        reads_held_to_end: true,
        export: true,
        manual_commit,
        edit: Some(EDIT),
        monitor: false,
    }
}

/// The engine's rules.
pub(crate) fn spec() -> &'static EngineSpec {
    EngineId::Sqlite.spec()
}

/// The library's version (compiled in: the same for every session and every file).
pub(crate) fn library_version() -> &'static str {
    rusqlite::version()
}

/// The facts of a session's connection: the library's version, in datarig's own process, run
/// by no provider.
pub(crate) fn facts() -> Arc<ServerFacts> {
    let text = library_version();
    Arc::new(ServerFacts {
        version: version(text),
        version_text: Some(text.to_string()),
        provider: Fact::Known(Provider::Standard),
        topology: Fact::Known(Topology::InProcess),
        detail: EngineFacts::Sqlite(SqliteFacts::default()),
    })
}

/// What a test connection says of the library.
pub(crate) fn identity() -> PingIdentity {
    PingIdentity { engine: Fact::Known(EngineId::Sqlite), version: version(library_version()) }
}

/// A version, parsed; unknown when it does not parse.
fn version(text: &str) -> Fact<Version> {
    match Version::parse(text) {
        Some(v) => Fact::Known(v),
        None => Fact::Unknown(Why::VersionUnknown),
    }
}
