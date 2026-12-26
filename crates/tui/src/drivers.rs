//! Driver registry: maps a profile's `driver` name to an implementation. The core crate only
//! defines the [`Driver`] interface; this is where concrete driver crates are plugged in.
//! Tests replace the registry ([`crate::app::App::set_drivers`]) with fake drivers whose
//! sessions are plain channels.

use datarig_core::driver::Driver;
use datarig_core::engine::{self, EngineId, Expected};
use datarig_core::fault::{ErrorLog, Fault};
use datarig_driver_mssql::MssqlDriver;
use datarig_driver_mysql::MyDriver;
use datarig_driver_postgres::PgDriver;
use datarig_driver_sqlite::{Closed, SqliteDriver};
use std::sync::Arc;
use std::time::Duration;

/// The driver name of MariaDB's row in the profile form and of its icon
/// (`EngineSpec::form_key`).
pub const MARIADB_FORM_KEY: &str = "mariadb";

/// Looks a driver up by the profile's `driver` name.
pub type DriverLookup = Arc<dyn Fn(&str) -> Option<Arc<dyn Driver>> + Send + Sync>;

pub(crate) fn driver_for(name: &str) -> Option<Arc<dyn Driver>> {
    match engine::expected(name) {
        // A family's engines share one driver: the named engine's.
        Expected::One(id) | Expected::Family { named: id, .. } => Some(serving(id)),
        Expected::Unknown(_) => None,
    }
}

/// The driver that serves engine `id`.
fn serving(id: EngineId) -> Arc<dyn Driver> {
    match id {
        EngineId::Postgres => Arc::new(PgDriver),
        EngineId::MySql | EngineId::MariaDb => Arc::new(MyDriver),
        EngineId::Sqlite => Arc::new(SqliteDriver),
        EngineId::SqlServer => Arc::new(MssqlDriver),
    }
}

/// A commit on a SQLite file that was on its way when the app was ended from outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingCommit {
    /// Its number (`DbCommand::EndTx`, or the run of a typed `COMMIT`).
    pub id: u64,
    /// The profile's name.
    pub profile: String,
    /// The changes of its transaction.
    pub changes: u64,
}

/// The process ends: waits until the SQLite sessions that may write have closed their files, for
/// `limit` at most. The library runs in this process, so what it has not rolled back by then stays
/// in the file, with a journal to undo it (the next session that may write does); the log says so. It also has a
/// line for each of `commits` that was given up, as nobody could be asked.
/// The other engines' servers roll back by themselves.
pub fn wait_closed(limit: Duration, log: &ErrorLog, commits: &[WaitingCommit]) {
    let Closed { open, given_up } = datarig_driver_sqlite::wait_closed(limit);
    for c in commits.iter().filter(|c| given_up.contains(&c.id)) {
        let (profile, changes) = (&c.profile, c.changes);
        log.record(
            "quit.not_committed",
            &Fault::other(format!(
                "{profile}: datarig was ended while a commit waited for the file: it was given up, and {changes} change(s) were not saved"
            )),
        );
    }
    if open > 0 {
        log.record(
            "quit.sqlite_open",
            &Fault::other(format!(
                "{open} SQLite session(s) still closing after {limit:?}: a file may hold an unfinished transaction, which SQLite undoes when the file is next opened for writing"
            )),
        );
    }
}

#[cfg(test)]
mod tests;
