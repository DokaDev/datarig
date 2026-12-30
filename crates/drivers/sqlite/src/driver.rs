//! The driver as the app sees it ([`SqliteDriver`]): a session is a thread of its own with one
//! connection to the profile's file (`session`), and the test connection opens the file
//! read-only and closes it.

use crate::closing::Writer;
use crate::engine::{ENGINES, capabilities, identity, library_version};
use crate::errors::{db_error, path_refused};
use crate::open::{self, Access, DbFile};
use crate::session::{self, SqliteCanceller};
use datarig_core::driver::{
    Capabilities, ConnectOptions, DbError, DbEvent, Driver, Files, PingError, PingInfo, Session, SessionRole,
};
use datarig_core::engine::EngineId;
use datarig_core::fault::Fault;
use datarig_core::held;
use datarig_core::profile::ConnectionConfig;
use datarig_core::tls::Encryption;
use datarig_core::transport::DialerRef;
use futures::future::BoxFuture;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// The SQLite driver.
pub struct SqliteDriver;

/// The file a profile names (`path`), checked. No session and no test opens one beside which files
/// of another lie: even a read may play them into it.
fn file(cfg: &ConnectionConfig) -> Result<DbFile, DbError> {
    let path = cfg.path.as_deref().unwrap_or("");
    let file = open::file_of(Path::new(path)).map_err(|why| path_refused(path, &why))?;
    match held::left_beside(file.path()) {
        Ok(Some(astray)) => Err(DbError::OldFilesBeside(astray)),
        Ok(None) => Ok(file),
        // Whether some are there cannot be told.
        Err(e) => Err(path_refused(path, &open::lookup_refused(&e))),
    }
}

impl Driver for SqliteDriver {
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn engines(&self) -> &'static [EngineId] {
        ENGINES
    }

    /// A query or metadata session on the profile's file; a monitor session fails at once (the
    /// library has no other session to watch).
    fn connect(
        &self,
        cfg: &ConnectionConfig,
        role: SessionRole,
        opts: ConnectOptions,
        events: UnboundedSender<DbEvent>,
    ) -> Session {
        let (tx, rx) = unbounded_channel();
        let canceller = Arc::new(SqliteCanceller::new());
        // Counted from before the file is looked at. A connection that ended meanwhile opens none.
        let counted = opts.files.as_ref().map(Files::open);
        let file = match role {
            SessionRole::Monitor => Err(DbError::NotSupported),
            _ if matches!(counted, Some(None)) => Err(DbError::Closed),
            SessionRole::Query | SessionRole::Meta => file(cfg),
        };
        match file {
            Err(error) => {
                let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
            }
            Ok(file) => {
                let weak = Arc::downgrade(&canceller);
                let failing = events.clone();
                let writer = (role == SessionRole::Query && !opts.read_only).then(Writer::new);
                let spawned =
                    std::thread::Builder::new().name(format!("datarig-sqlite-{}", role.tag())).spawn(move || {
                        // Until the connection closed, however the session ends.
                        let (_writer, _counted) = (writer, counted);
                        session::run(file, role, opts, events, rx, weak);
                    });
                if let Err(e) = spawned {
                    let error = DbError::Connection(Fault::other(format!("the session's thread did not start: {e}")));
                    let _ = failing.send(DbEvent::ConnectFailed { error, auth: false });
                }
            }
        }
        session::session(role, tx, canceller)
    }

    /// Opens the file read-only (never creating it) and closes it. A file has no route a tunnel
    /// could carry: with a dialer, nothing is opened.
    fn ping(
        &self,
        cfg: &ConnectionConfig,
        timeout: Duration,
        dialer: Option<DialerRef>,
    ) -> BoxFuture<'static, Result<PingInfo, PingError>> {
        let file = file(cfg);
        Box::pin(async move {
            if dialer.is_some() {
                return Err(PingError::Failed(DbError::NotSupported));
            }
            let file = file.map_err(PingError::Failed)?;
            let start = Instant::now();
            let probe = tokio::task::spawn_blocking(move || {
                open::open(&file, Access::ReadOnly, Duration::ZERO).map(drop).map_err(db_error)
            });
            match tokio::time::timeout(timeout, probe).await {
                Err(_) => Err(PingError::Timeout(timeout)),
                Ok(Err(_)) => Err(PingError::Failed(DbError::Connection(Fault::other(
                    "internal error in the SQLite driver (it panicked)",
                )))),
                Ok(Ok(Err(error))) => Err(PingError::Failed(error)),
                Ok(Ok(Ok(()))) => Ok(PingInfo {
                    server_version: library_version().to_string(),
                    latency: start.elapsed(),
                    encryption: Encryption::Local,
                    identity: identity(),
                }),
            }
        })
    }
}

#[cfg(test)]
mod tests;
