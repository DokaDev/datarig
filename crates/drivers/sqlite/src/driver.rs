//! The driver as the app sees it ([`SqliteDriver`]): until it opens files, every session and
//! every test connection fails with [`DbError::NotBuilt`] before anything is opened.

use crate::engine::{ENGINES, capabilities};
use datarig_core::driver::{
    Canceller, Capabilities, ConnectOptions, DbError, DbEvent, Driver, PingError, PingInfo, Session, SessionRole,
};
use datarig_core::engine::EngineId;
use datarig_core::profile::ConnectionConfig;
use datarig_core::transport::DialerRef;
use futures::future::BoxFuture;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// The SQLite driver.
pub struct SqliteDriver;

/// A session that never ran anything has nothing to cancel.
struct NoCancel;

impl Canceller for NoCancel {
    fn cancel(&self, _: u64) {}
}

impl Driver for SqliteDriver {
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn engines(&self) -> &'static [EngineId] {
        ENGINES
    }

    /// Fails at once: no file is opened, and the commands sent go nowhere.
    fn connect(
        &self,
        _: &ConnectionConfig,
        role: SessionRole,
        _: ConnectOptions,
        events: UnboundedSender<DbEvent>,
    ) -> Session {
        let (tx, _rx) = unbounded_channel();
        let _ = events.send(DbEvent::ConnectFailed { error: DbError::NotBuilt, auth: false });
        Session::new(capabilities(), role, tx, Arc::new(NoCancel))
    }

    /// Fails at once: no file is opened.
    fn ping(
        &self,
        _: &ConnectionConfig,
        _: Duration,
        _: Option<DialerRef>,
    ) -> BoxFuture<'static, Result<PingInfo, PingError>> {
        Box::pin(async { Err(PingError::Failed(DbError::NotBuilt)) })
    }
}

#[cfg(test)]
mod tests;
