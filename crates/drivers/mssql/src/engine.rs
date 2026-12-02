//! What the driver knows of the engine it serves, SQL Server: the engines it serves
//! ([`ENGINES`]) and what it offers ([`capabilities`]).

use datarig_core::driver::Capabilities;
use datarig_core::engine::{EngineId, Fact};

/// The engines the driver serves.
pub(crate) const ENGINES: &[EngineId] = &[EngineId::SqlServer];

/// What the driver offers: nothing yet, as it opens no connection. Manual commit follows the
/// engine's rules.
pub(crate) fn capabilities() -> Capabilities {
    let manual_commit = match EngineId::SqlServer.spec().tx.manual_commit() {
        Fact::Known(()) => true,
        Fact::No(_) | Fact::Unknown(_) => false,
    };
    Capabilities {
        server_paging: false,
        introspection: false,
        key_metadata: false,
        contexts: false,
        structure: false,
        ddl: false,
        explain: None,
        reads_held_to_end: false,
        export: false,
        manual_commit,
        edit: None,
        monitor: false,
    }
}
