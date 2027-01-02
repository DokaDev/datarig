//! The driver as the app sees it ([`MssqlDriver`]): a session is a task of its own with one
//! connection, which says what the server is and that it connected, then serves its commands
//! ([`crate::session`]); the test connection logs in, reads what the server is and closes.
//!
//! A session of a read-only profile opens only when the server's facts prove its login can
//! write nothing ([`crate::read_only`]), read right after the login and before anything else of
//! the session's; otherwise it closes and says why (`SessionRules::read_only_open`).

use crate::connect::{self, CONNECT_GUARD, LoggedIn};
use crate::engine::{ENGINES, capabilities, identity};
use crate::session::{self, MssqlCanceller, Served};
use crate::target::Target;
use datarig_core::driver::{
    Capabilities, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PingError, PingInfo, Session, SessionRole,
};
use datarig_core::engine::{EngineId, OpenVerdict, ReadOnlyProof};
use datarig_core::fault::Fault;
use datarig_core::panics::caught;
use datarig_core::profile::ConnectionConfig;
use datarig_core::transport::DialerRef;
use futures::FutureExt;
use futures::future::BoxFuture;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The SQL Server driver.
pub struct MssqlDriver;

impl Driver for MssqlDriver {
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    fn engines(&self) -> &'static [EngineId] {
        ENGINES
    }

    /// A query, metadata or monitor session; one of a read-only profile opens only when its login
    /// is proved to write nothing.
    fn connect(
        &self,
        cfg: &ConnectionConfig,
        role: SessionRole,
        opts: ConnectOptions,
        events: UnboundedSender<DbEvent>,
    ) -> Session {
        let (tx, rx) = unbounded_channel();
        let cfg = cfg.clone();
        let canceller = Arc::new(MssqlCanceller::new());
        let held = Arc::downgrade(&canceller);
        tokio::spawn(async move {
            let connected = AtomicBool::new(false);
            let session = run_session(&cfg, role, opts, events.clone(), rx, held, &connected);
            if AssertUnwindSafe(caught(session)).catch_unwind().await.is_err() {
                let error = internal_error();
                let _ = events.send(match connected.load(Ordering::SeqCst) {
                    true => DbEvent::Lost { error },
                    false => DbEvent::ConnectFailed { error, auth: false },
                });
            }
        });
        session::session(role, tx, canceller)
    }

    /// Logs in, reads what the server is (refused when it is too old) and closes.
    fn ping(
        &self,
        cfg: &ConnectionConfig,
        timeout: Duration,
        dialer: Option<DialerRef>,
    ) -> BoxFuture<'static, Result<PingInfo, PingError>> {
        let cfg = cfg.clone();
        Box::pin(async move {
            let target = Target::of(&cfg).map_err(PingError::Failed)?;
            let start = Instant::now();
            let attempt = async {
                let LoggedIn { mut conn, encryption, .. } =
                    connect::login(&target, dialer.as_ref(), "datarig-test").await.map_err(|(e, _)| e)?;
                let read = connect::facts(&mut conn).await;
                let _ = conn.close().await;
                let (facts, line, _) = read?;
                Ok::<_, DbError>((line, encryption, identity(&facts)))
            };
            // A panic in the attempt fails the test like any other error.
            match AssertUnwindSafe(caught(tokio::time::timeout(timeout, attempt))).catch_unwind().await {
                Ok(Ok(Ok((server_version, encryption, identity)))) => {
                    Ok(PingInfo { server_version, latency: start.elapsed(), encryption, identity })
                }
                Ok(Ok(Err(e))) => Err(PingError::Failed(e)),
                Ok(Err(_)) => Err(PingError::Timeout(timeout)),
                Err(_) => Err(PingError::Failed(internal_error())),
            }
        })
    }
}

/// What a panic in the driver reads as. Its message is left out: it could quote anything the
/// task held, a password among it.
fn internal_error() -> DbError {
    DbError::Connection(Fault::other("internal error in the SQL Server driver (it panicked)"))
}

async fn run_session(
    cfg: &ConnectionConfig,
    role: SessionRole,
    opts: ConnectOptions,
    events: UnboundedSender<DbEvent>,
    rx: UnboundedReceiver<DbCommand>,
    canceller: Weak<MssqlCanceller>,
    connected: &AtomicBool,
) {
    let failed = |error: DbError, auth: bool| {
        let _ = events.send(DbEvent::ConnectFailed { error, auth });
    };
    let mut target = match Target::of(cfg) {
        Ok(target) => target,
        Err(error) => return failed(error, false),
    };
    // Where the session works, said once it connected: a database of the caller's choice, or the
    // login's default one when the profile names none (the app learns its name so).
    let say_context = !opts.context.is_default() || target.database.is_empty();
    // The database the caller chose: the login opens it, so a database the login may not open
    // fails the connect with the server's words (the schema is no setting of a SQL Server
    // session: see `connect::context`).
    if let Some(db) = opts.context.database.clone() {
        target.database = db;
    }
    let open = async {
        let LoggedIn { mut conn, wire, encryption } =
            connect::login(&target, opts.dialer.as_ref(), &opts.application_name).await?;
        let settled = async {
            let (facts, _, own) = connect::facts(&mut conn).await?;
            // A read-only profile's session: proved before anything of its own runs.
            if opts.read_only {
                let proved = crate::read_only::prove(&mut conn, &facts).await;
                let proof = match &proved {
                    Ok(()) => ReadOnlyProof::Confirmed,
                    Err(e) => ReadOnlyProof::Unconfirmed(e.raw().into_owned()),
                };
                if let OpenVerdict::Refused(why) = crate::engine::spec().session.read_only_open(role, proof) {
                    return Err(proved.err().unwrap_or(DbError::ReadOnlyUnchecked(why)));
                }
            }
            connect::settle(&mut conn, role, opts.lock_wait, &opts.session_sql).await?;
            let context = match say_context {
                true => Some(connect::context(&mut conn).await?),
                false => None,
            };
            Ok::<_, DbError>((facts, context, own))
        };
        match settled.await {
            Ok((facts, context, own)) => Ok((conn, wire, encryption, facts, context, own)),
            Err(error) => {
                let _ = conn.close().await;
                Err((error, false))
            }
        }
    };
    let (conn, wire, encryption, facts, context, own) = match tokio::time::timeout(CONNECT_GUARD, open).await {
        Ok(Ok(opened)) => opened,
        Ok(Err((error, auth))) => return failed(error, auth),
        Err(_) => return failed(DbError::NoAnswer(CONNECT_GUARD), false),
    };
    let Some(canceller) = canceller.upgrade() else {
        // The app dropped the session while it opened.
        let _ = conn.close().await;
        return;
    };
    connected.store(true, Ordering::SeqCst);
    // What the server is, first: every step of opening the session that can fail is behind it.
    let _ = events.send(DbEvent::Server(Arc::new(facts)));
    let _ = events.send(DbEvent::Encryption(encryption));
    // A SQL Server login is always checked.
    if role == SessionRole::Meta && !target.password.is_empty() {
        let _ = events.send(DbEvent::PasswordAsked);
    }
    let _ = events.send(DbEvent::Connected);
    if let Some((database, schemas)) = context {
        let _ = events.send(DbEvent::Context { database, schemas });
    }
    if role == SessionRole::Query {
        // Opened with `SESSION_OPTIONS`, whose `TEXTSIZE` cuts nothing.
        let _ = events.send(DbEvent::ValuesAsOpened(true));
        let _ = events.send(DbEvent::SessionQuery { request: None, sql: own.there });
    }
    let mut served = Served::new(conn, wire, events, rx, opts.page_size, &canceller, target.database.clone());
    served.read_only = opts.read_only;
    served.own = own.session;
    drop(canceller);
    match role {
        SessionRole::Monitor => crate::monitor::serve(served).await,
        SessionRole::Query | SessionRole::Meta => session::serve(served, role).await,
    }
}

#[cfg(test)]
mod tests;
