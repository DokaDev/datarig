//! Opening sessions and test connections: profile -> the server, its credentials and the
//! session's settings, through the session's route (directly or a tunnel's dialer), and the
//! canceller (`KILL QUERY` on a connection of its own).

use crate::link::Link;
use crate::session::{self, CONNECT_GUARD, Killer, Opened, Settings, Target, connect_error};
use datarig_core::driver::{
    CancelMark, Canceller, Capabilities, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PingError, PingInfo,
    Session, SessionRole,
};
use datarig_core::engine::EngineId;
use datarig_core::fault::Fault;
use datarig_core::panics::caught;
use datarig_core::profile::ConnectionConfig;
use datarig_core::transport::DialerRef;
use futures::FutureExt;
use futures::future::BoxFuture;
use mysql_async::prelude::Queryable;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub struct MyDriver;

/// Cancels the query session's statement: flags the request for the session (a run of several
/// statements stops before its next one) and, while a statement runs, has the server stop it
/// (`KILL QUERY` of the session's connection, from a connection of its own).
#[derive(Default)]
pub(crate) struct MyCanceller {
    killer: Mutex<Option<Killer>>,
    /// Which run the UI asked to cancel.
    pub(crate) asked: Arc<CancelMark>,
    /// A statement is on its way to the server or running there: only then is there anything
    /// to stop (a `KILL QUERY` that arrives between statements stops nothing).
    pub(crate) busy: Arc<AtomicBool>,
}

impl Canceller for MyCanceller {
    fn cancel(&self, run: u64) {
        // Not started yet: the session answers it cancelled when its turn comes.
        if !self.asked.ask(run) || !self.busy.load(Ordering::SeqCst) {
            return;
        }
        let killer = self.killer.lock().ok().and_then(|g| g.clone());
        if let Some(killer) = killer {
            // Still this run's statement: a run that begins since is another run.
            let (asked, busy) = (self.asked.clone(), self.busy.clone());
            let still = move || asked.stands(run) && busy.load(Ordering::SeqCst);
            // Unreported either way: a panic in it is only kept off the screen.
            tokio::spawn(AssertUnwindSafe(caught(async move { killer.kill_query_if(still).await })).catch_unwind());
        }
    }
}

impl Driver for MyDriver {
    fn capabilities(&self) -> Capabilities {
        crate::engine::CAPABILITIES
    }

    fn engines(&self) -> &'static [EngineId] {
        crate::engine::ENGINES
    }

    fn connect(
        &self,
        cfg: &ConnectionConfig,
        role: SessionRole,
        opts: ConnectOptions,
        events: UnboundedSender<DbEvent>,
    ) -> Session {
        let (tx, rx) = unbounded_channel();
        let canceller = Arc::new(MyCanceller::default());
        // Read on the session's task: the profile's key file is a file.
        let cfg = cfg.clone();
        let c2 = canceller.clone();
        tokio::spawn(async move {
            let connected = AtomicBool::new(false);
            let session = async {
                match Target::of(&cfg) {
                    Err(error) => {
                        let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
                    }
                    Ok(target) => run_session(target, role, opts, events.clone(), rx, c2, &connected).await,
                }
            };
            guarded(&events, &connected, session).await;
        });
        Session::new(self.capabilities(), role, tx, canceller)
    }

    fn ping(
        &self,
        cfg: &ConnectionConfig,
        timeout: Duration,
        dialer: Option<DialerRef>,
    ) -> BoxFuture<'static, Result<PingInfo, PingError>> {
        let cfg = cfg.clone();
        Box::pin(async move {
            let target = Target::of(&cfg).map_err(PingError::Failed)?;
            let route = target.route(dialer).map_err(PingError::Failed)?;
            let opts = target.opts(target.database.as_deref(), "datarig-test", &route);
            let start = Instant::now();
            let attempt = async {
                let stream = route.dial(timeout).await?;
                let (_wire, conn, encryption) = session::login(&route, stream, opts).await;
                let mut conn = conn.map_err(|e| connect_error(&e).0)?;
                let greeting = crate::engine::greeting(&conn);
                let report = match greeting.check() {
                    Ok(()) => crate::engine::confirm(&mut conn, &greeting).await,
                    Err(e) => Err(e),
                };
                session::quit(conn).await;
                let report = report?;
                let identity = crate::engine::identity(&greeting, &report);
                Ok::<_, DbError>((report.line, encryption, identity))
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

/// Run a session's task, `session` (`connected` is set before it sends `Connected`). A panic
/// in it (a bug, here or in a crate under the driver) still ends the session with one reported
/// failure, [`internal_error`]: `ConnectFailed` before it connected, `Lost` after. It runs
/// [`caught`], so the binary's panic hook leaves the terminal alone and prints nothing.
pub(crate) async fn guarded(
    events: &UnboundedSender<DbEvent>,
    connected: &AtomicBool,
    session: impl Future<Output = ()>,
) {
    if AssertUnwindSafe(caught(session)).catch_unwind().await.is_ok() {
        return;
    }
    let error = internal_error();
    let _ = events.send(match connected.load(Ordering::SeqCst) {
        true => DbEvent::Lost { error },
        false => DbEvent::ConnectFailed { error, auth: false },
    });
}

/// What a panic in the driver reads as. Its message is left out: it could quote anything the
/// task held, a password among it.
fn internal_error() -> DbError {
    DbError::Connection(Fault::other("internal error in the MySQL driver (it panicked)"))
}

/// The database a session starts in: the one its context names, else the profile's.
fn start_database(target: &Target, opts: &ConnectOptions) -> Option<String> {
    opts.context.schema.clone().or_else(|| opts.context.database.clone()).or_else(|| target.database.clone())
}

async fn run_session(
    target: Target,
    role: SessionRole,
    opts: ConnectOptions,
    events: UnboundedSender<DbEvent>,
    rx: UnboundedReceiver<DbCommand>,
    canceller: Arc<MyCanceller>,
    connected: &AtomicBool,
) {
    // A monitor session reads the whole server from the profile's own database and sends
    // nothing but its own reads: no context, limits or start-up statements.
    let opts = match role {
        SessionRole::Monitor => ConnectOptions {
            context: Default::default(),
            lock_wait: None,
            server_idle: None,
            session_sql: Vec::new(),
            ..opts
        },
        SessionRole::Meta | SessionRole::Query => opts,
    };
    let route = match target.route(opts.dialer.clone()) {
        Ok(route) => route,
        Err(error) => {
            let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
            return;
        }
    };
    let database = start_database(&target, &opts);
    let my_opts = target.opts(database.as_deref(), &opts.application_name, &route);
    let select_limit = (role == SessionRole::Query).then(|| opts.page_size as u64 + 1);
    let settings = Settings {
        role,
        read_only: opts.read_only,
        select_limit,
        lock_wait: opts.lock_wait.map(session::whole_secs),
        wait_timeout: opts.server_idle.map(session::whole_secs),
    };
    // A server that accepts TCP but never answers would otherwise keep this task alive forever
    // (the UI gives up earlier).
    // What a query session starts with (a metadata session never gets it).
    let session_sql: Vec<String> = match role {
        SessionRole::Query => opts.session_sql.iter().map(|s| s.sql.clone()).collect(),
        SessionRole::Meta | SessionRole::Monitor => Vec::new(),
    };
    let open = async {
        let mut opened = session::open(&route, my_opts.clone(), settings, &session_sql).await?;
        // Not for a read-only session, which writes nothing. Not read, they are not known.
        let grants = match role == SessionRole::Query && !opts.read_only {
            true => {
                let ask = crate::query::grants_sql(opened.greeting.family());
                opened.conn.query_first::<Option<String>, _>(ask).await.ok().flatten().flatten()
            }
            false => None,
        };
        Ok::<_, (DbError, bool)>((opened, grants))
    };
    let (opened, grants) = match tokio::time::timeout(CONNECT_GUARD, open).await {
        Ok(Ok(opened)) => opened,
        Ok(Err((error, auth))) => {
            let _ = events.send(DbEvent::ConnectFailed { error, auth });
            return;
        }
        Err(_) => {
            let _ = events.send(DbEvent::ConnectFailed { error: DbError::NoAnswer(CONNECT_GUARD), auth: false });
            return;
        }
    };
    let Opened {
        conn,
        wire,
        encryption,
        greeting,
        facts,
        tracked,
        id,
        read_only_unconfirmed,
        token,
        own,
        shown,
        there,
    } = opened;
    // The cancel logs in as the session does, without a database (one could be dropped since).
    let kill_opts = target.opts(None, &opts.application_name, &route);
    let killer = Killer::new(route, kill_opts, id, token.clone());
    if let Ok(mut g) = canceller.killer.lock() {
        *g = Some(killer);
    }
    connected.store(true, Ordering::SeqCst);
    // What the server is, first: every step of opening the session that can fail is behind it.
    let _ = events.send(DbEvent::Server(facts.clone()));
    let _ = events.send(DbEvent::Encryption(encryption));
    // A metadata or monitor session whose read-only the server did not keep, with its values.
    if let Some(detail) = read_only_unconfirmed {
        let _ = events.send(DbEvent::ReadOnlyUnconfirmed(detail));
    }
    // What decides whether a query session's reads lock rows, as its start-up statements left
    // it, before it says it is connected: the app checks a statement against it before sending
    // it, and takes `Connected` as the session's state being known. The level its transactions
    // run in (`None`: not known, as the server did not report it, or a start-up statement set
    // the next transaction's), and autocommit when they turned it off.
    if role == SessionRole::Query {
        let _ = events.send(DbEvent::Isolation(tracked.isolation()));
        if tracked.autocommit == Some(false) {
            let _ = events.send(DbEvent::Autocommit(false));
        }
    }
    // The mode the session starts in; the metadata session's is what a new session of this
    // account starts in, which the app checks a tab's first run in. The plan format and the
    // edits the server takes are what its facts say (`engine::said_words`), sent first.
    let derived = crate::engine::derive(&facts, &tracked);
    let _ = events.send(DbEvent::Language(derived.language));
    let _ = events.send(DbEvent::Connected);
    // What a query session's values are read in (copying them as SQL needs it).
    if let Some(values) = tracked.values().filter(|_| role == SessionRole::Query) {
        let _ = events.send(DbEvent::SessionValues(values));
    }
    // A session in a database of its own says where it works (it opened there: the server
    // refuses a database that does not exist or the user may not use).
    if let Some(db) = database.filter(|_| !opts.context.is_default()) {
        let _ = events.send(DbEvent::Context { database: db.clone(), schemas: vec![db] });
    }
    if role == SessionRole::Query {
        let _ = events.send(DbEvent::SessionQuery { request: None, sql: there });
    }
    let link = Link::new(rx, wire);
    match role {
        SessionRole::Meta => {
            // The catalogue reads are the server's, as its version line names it.
            let catalogue = crate::engine::SessionNames::of(&facts).family();
            let version = crate::engine::structure_version(&facts);
            let unsure = crate::engine::structure_version_unsure(&facts);
            let dollar_quotes = crate::engine::dollar_quotes(&facts);
            let at = crate::meta::StructureAt { catalogue, version, unsure };
            crate::meta::meta_loop(conn, link, events, tracked, greeting, at, dollar_quotes).await
        }
        SessionRole::Monitor => {
            let handshake = conn.id();
            let marker = token.map(|token| crate::monitor::Marker { token, handshake });
            crate::monitor::monitor_loop(conn, link, events, opts.read_only, marker, handshake, &facts).await
        }
        SessionRole::Query => {
            let killer = canceller.killer.lock().ok().and_then(|g| g.clone());
            let Some(killer) = killer else { return };
            let settings = crate::query::Settings {
                page_size: opts.page_size,
                read_only: opts.read_only,
                read_only_functions: opts.read_only_functions.clone(),
            };
            let (asked, busy) = (canceller.asked.clone(), canceller.busy.clone());
            crate::query::query_loop(
                conn,
                link,
                killer,
                asked,
                busy,
                events,
                settings,
                facts,
                tracked,
                select_limit,
                own,
                shown,
                grants,
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests;
