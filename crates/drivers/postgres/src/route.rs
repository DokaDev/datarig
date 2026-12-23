//! How a session reaches its server: directly, or through a dialer (a tunnel).
//! A session with a [`Route`] opens its connection with `Config::connect_raw` over a stream the
//! dialer opens, and every cancel request it sends ([`Cancel`]) dials a stream of its own the
//! same way (a cancel request is a connection of its own; a direct one connects to the host the
//! session's config names).

use crate::connect::db_error;
use crate::tls::PgTls;
use datarig_core::driver::{DbError, DbEvent, Kept};
use datarig_core::fault::Fault;
use datarig_core::transport::{BoxedStream, DialError, DialerRef};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::WeakUnboundedSender;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_postgres::config::Host;
use tokio_postgres::{CancelToken, Config, Settled};

/// Where a session reaches its server through a dialer: the dialer and the server's host and
/// port (as the far end of the transport sees them).
#[derive(Clone)]
pub(crate) struct Route {
    dialer: DialerRef,
    host: String,
    port: u16,
    /// The name the server's certificate is checked against: the profile's host (the
    /// `hostaddr` only when there is no host name).
    name: String,
}

impl Route {
    /// The name the server's certificate is checked against.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// A new stream to the server, within `timeout`.
    pub(crate) async fn dial(&self, timeout: Duration) -> Result<BoxedStream, DbError> {
        match tokio::time::timeout(timeout, self.dialer.dial(&self.host, self.port)).await {
            Ok(Ok(stream)) => Ok(stream),
            Ok(Err(e)) => Err(DbError::Transport(e)),
            Err(_) => Err(DbError::Transport(DialError::Timeout(timeout))),
        }
    }
}

/// The route to the server of `cfg` through `dialer`: its one TCP host (the `hostaddr` when
/// the DSN gives one) and port. A tunnel reaches one host: several, or a Unix socket, cannot
/// be used.
pub(crate) fn route(cfg: &Config, dialer: DialerRef) -> Result<Route, DbError> {
    let unusable = |why: &str| DbError::Settings(Fault::other(format!("a tunnel reaches one TCP host: {why}")));
    let host = match (cfg.get_hosts(), cfg.get_hostaddrs()) {
        (_, [addr]) => addr.to_string(),
        (_, [_, _, ..]) => return Err(unusable("several host addresses")),
        ([Host::Tcp(h)], []) => h.clone(),
        ([], []) => "localhost".to_string(),
        #[cfg(unix)]
        ([Host::Unix(_)], []) => return Err(unusable("a Unix socket")),
        _ => return Err(unusable("several hosts")),
    };
    let port = match cfg.get_ports() {
        [] => 5432,
        [p] => *p,
        _ => return Err(unusable("several ports")),
    };
    let name = match cfg.get_hosts() {
        [Host::Tcp(h)] => h.clone(),
        _ => host.clone(),
    };
    Ok(Route { dialer, host, port, name })
}

/// How long a cancel request may take to reach the server (its stream through a dialer
/// included).
pub const CANCEL_DIAL: Duration = Duration::from_secs(10);

/// How long the server is given to close a user's cancel's connection once the request is sent
/// (it does so once it has passed the cancel on to the session): until then [`Hold::hold`]
/// waits, so a cancel on its way does not land on what the session runs next. Past it, a statement
/// that has not answered either is given up with its connection ([`Unsent::hand_over`]). One that
/// has: the session goes on, and says the cancel was not confirmed ([`DbEvent::CancelUnconfirmed`]):
/// it may still stop what runs next, which then fails as the server says (an undo of a savepoint
/// of the session's own is sent again).
pub(crate) const CANCEL_SETTLE: Duration = Duration::from_secs(10);

/// How often, and for how long, a cancel is sent again once its connection was closed under a
/// statement that had not answered ([`Cancel::send_again`]). A try takes no longer than the time
/// to the next one.
const AGAIN_EVERY: Duration = Duration::from_secs(5);
const AGAIN_FOR: Duration = Duration::from_secs(60);

/// What a session needs to ask the server to cancel its running statement.
#[derive(Clone)]
pub(crate) struct Cancel {
    pub(crate) token: CancelToken,
    pub(crate) route: Option<Route>,
    /// The session's TLS: a cancel request is a connection of its own, made as the session's.
    pub(crate) tls: PgTls,
    /// The user's cancels that could not be sent, for the session task to see.
    pub(crate) unsent: Unsent,
    /// While the session runs what a cancel must not land on, the user's cancels wait.
    pub(crate) hold: Arc<Hold>,
    /// How long the server is given to take a user's cancel in ([`CANCEL_SETTLE`]).
    pub(crate) settle: Duration,
    /// Where the session's events go: told when a user's cancel was not confirmed. Weak: the
    /// canceller outlives the session, whose channel must close with it.
    pub(crate) events: Option<WeakUnboundedSender<DbEvent>>,
    /// Whether the session's profile is still there.
    pub(crate) kept: Kept,
}

/// Holds the user's cancels back while the session runs statements a cancel must not land on:
/// inside the user's block an Apply's start, a `Resume`'s, a count's, a count of a column's
/// values', an export's and an `EXPLAIN ANALYZE`'s set their savepoint, and a cancel landing
/// before the savepoint exists would abort the block, the user's earlier work with it. A cancel
/// asked meanwhile is not sent; the run sees it asked and stops itself before its next step.
#[derive(Default)]
pub(crate) struct Hold {
    held: AtomicBool,
    /// Taken by a cancel on its way to the server, until the server took it in
    /// ([`CANCEL_SETTLE`]), so [`Hold::hold`] returns only once none is.
    sending: tokio::sync::RwLock<()>,
}

impl Hold {
    /// Hold the cancels from now on; returns once no cancel is on its way.
    pub(crate) async fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
        self.settled().await;
    }

    /// Returns once no cancel is on its way: each one sent waits until the server took it in,
    /// [`CANCEL_SETTLE`] at most.
    pub(crate) async fn settled(&self) {
        drop(self.sending.write().await);
    }

    /// Let the cancels through again.
    pub(crate) fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
    }

    pub(crate) fn held(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }
}

/// The user's cancels held back ([`Hold`]) while it lives, unless released for a while or
/// ended.
pub(crate) struct Held<'a> {
    hold: &'a Hold,
    /// Held at all: not once ended, nor when made off ([`Held::when`]).
    on: bool,
}

impl<'a> Held<'a> {
    /// Held from now on; returns once no cancel is on its way.
    pub(crate) async fn new(hold: &'a Hold) -> Held<'a> {
        Held::when(hold, true).await
    }

    /// Held only when `on`; otherwise it never holds anything.
    pub(crate) async fn when(hold: &'a Hold, on: bool) -> Held<'a> {
        if on {
            hold.hold().await;
        }
        Held { hold, on }
    }

    /// Whether it holds at all (released for a while counts).
    pub(crate) fn on(&self) -> bool {
        self.on
    }

    /// Held again after [`Held::release`]; returns once no cancel is on its way.
    pub(crate) async fn hold(&mut self) {
        if self.on {
            self.hold.hold().await;
        }
    }

    /// Let the cancels through for a while.
    pub(crate) fn release(&mut self) {
        if self.on {
            self.hold.release();
        }
    }

    /// No longer held, for good.
    pub(crate) fn end(&mut self) {
        self.release();
        self.on = false;
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

impl Cancel {
    pub(crate) fn new(token: CancelToken, route: Option<Route>, tls: PgTls) -> Self {
        Self {
            token,
            route,
            tls,
            unsent: Unsent::default(),
            hold: Arc::default(),
            settle: CANCEL_SETTLE,
            events: None,
            kept: Kept::default(),
        }
    }

    /// Send a cancel request (directly, or through the route), within [`CANCEL_DIAL`]: whether
    /// the server was seen to take it in, or why it could not be sent.
    pub(crate) async fn send(&self) -> Result<Settled, DbError> {
        self.send_if(|| true).await
    }

    /// Send it again every [`AGAIN_EVERY`], [`AGAIN_FOR`] at most, until the server takes it in:
    /// PostgreSQL does not look whether the client of a running statement is still there, so the
    /// statement keeps its locks until it ends, and only a cancel ends it sooner. For a statement
    /// that had not answered when its connection was closed. The connection asks nothing any more,
    /// so there is nothing else a late cancel could stop: the key in it is that session's alone (of
    /// a pooler's client: gone with the client). A try that fails says nothing. It ends with the
    /// profile, and with the app.
    pub(crate) async fn send_again(self) {
        let tries = async {
            let began = Instant::now();
            let mut beat = tokio::time::interval_at(began + AGAIN_EVERY, AGAIN_EVERY);
            beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                beat.tick().await;
                if began.elapsed() > AGAIN_FOR
                    || matches!(tokio::time::timeout(AGAIN_EVERY, self.send()).await, Ok(Ok(Settled::Closed)))
                {
                    return;
                }
            }
        };
        tokio::select! {
            () = self.kept.clone().gone() => {}
            () = tries => {}
        }
    }

    /// [`Cancel::send`], unless `still` no longer holds once its stream is open. A cancel
    /// request names no statement, and a tunnel may take its time: by then another run may be
    /// at the server. Once sent, it returns only when the server closed the cancel's
    /// connection, or after [`Cancel::settle`]: until then the server may not have passed it on,
    /// and it may still land on what the session sends next. Whether the server was seen to take
    /// it in.
    async fn send_if(&self, still: impl Fn() -> bool) -> Result<Settled, DbError> {
        let (told, sent) = futures::channel::oneshot::channel();
        let settle = tokio_postgres::Settle { sent: told, within: self.settle };
        let sending = async {
            let sent = match &self.route {
                None if !still() => return Ok(Settled::Closed),
                None => self.token.cancel_query_settled(self.tls.clone(), settle).await,
                Some(route) => {
                    let handshake = self.tls.to(route.name()).map_err(|e| DbError::Tls(e.0))?;
                    let stream = route.dial(CANCEL_DIAL).await?;
                    if !still() {
                        return Ok(Settled::Closed);
                    }
                    self.token.cancel_query_raw_settled(stream, handshake, settle).await
                }
            };
            sent.map_err(|e| db_error(&e))
        };
        tokio::pin!(sending);
        // Within the bound until it is sent (or it failed); then, while the server takes it in,
        // within the settle bound of its own.
        let first = async {
            tokio::select! {
                biased;
                done = &mut sending => Some(done),
                _ = sent => None,
            }
        };
        match tokio::time::timeout(CANCEL_DIAL, first).await {
            Err(_) => Err(DbError::NoAnswer(CANCEL_DIAL)),
            Ok(Some(done)) => done,
            Ok(None) => sending.await,
        }
    }

    /// The user's cancel ([`Cancel::send`]), asked during the session's request `request`
    /// ([`Unsent::request`], taken when the user asked). One that could not be sent is noted for
    /// that request ([`Unsent`]): the session must not wait for a statement it cannot stop. One
    /// the server was not seen to take in ([`Cancel::settle`]) goes to the statement that still waits
    /// for its answer ([`Unsent::hand_over`]); with none, it is said
    /// ([`DbEvent::CancelUnconfirmed`]): it may still stop what the session runs next.
    /// `still`: whether the run it is for is still the one at the server.
    /// While cancels are held ([`Hold`]) it is not sent.
    pub(crate) async fn ask(&self, request: u64, still: impl Fn() -> bool) {
        let _sending = self.hold.sending.read().await;
        if self.hold.held() {
            return;
        }
        let hold = self.hold.clone();
        let asked = Instant::now();
        match self.send_if(|| still() && !hold.held()).await {
            Ok(Settled::Closed) => {}
            // The statement does not answer either: the session closes its connection and says so.
            Ok(Settled::Unknown) if self.unsent.hand_over(request, asked + self.settle, self.settle).await => {}
            // It may still stop what runs next: said, and the session goes on.
            Ok(Settled::Unknown) => {
                if let Some(events) = self.events.as_ref().and_then(WeakUnboundedSender::upgrade) {
                    let _ = events.send(DbEvent::CancelUnconfirmed { waited: self.settle });
                }
            }
            Err(why) => self.unsent.note(request, why),
        }
    }
}

/// The user's cancels that could not be sent, shared by the session's canceller and its task.
/// Each is noted with the number of the session's request it was asked during (the task counts
/// its requests, [`Unsent::next_request`]), so one that fails after its request ended is never
/// taken for a later request's.
#[derive(Clone)]
pub(crate) struct Unsent {
    request: Arc<AtomicU64>,
    noted: Arc<watch::Sender<Option<(u64, DbError)>>>,
    /// The wait for a statement's answer the session is in ([`Waiting`]; 0: none), and how many
    /// there were.
    waiting: Arc<watch::Sender<u64>>,
    waits: Arc<AtomicU64>,
    /// The wait a cancel was not taken in during, and for how long ([`Unsent::hand_over`]).
    unanswered: Arc<watch::Sender<Option<(u64, Duration)>>>,
}

/// The session waits for the answer of a statement a cancel stops, while this lives.
pub(crate) struct Waiting {
    unsent: Unsent,
    number: u64,
}

impl Waiting {
    /// Resolves once a cancel asked during this wait was not taken in by the server within the
    /// time it returns.
    pub(crate) async fn not_answered(&self) -> Duration {
        let mut unanswered = self.unsent.unanswered.subscribe();
        loop {
            let now = *unanswered.borrow_and_update();
            if let Some((_, waited)) = now.filter(|(wait, _)| *wait == self.number) {
                self.unsent.unanswered.send_replace(None);
                return waited;
            }
            // The sender lives as long as `self`: this does not end.
            if unanswered.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.unsent.waiting.send_replace(0);
    }
}

impl Default for Unsent {
    fn default() -> Self {
        Self {
            request: Arc::default(),
            noted: Arc::new(watch::channel(None).0),
            waiting: Arc::new(watch::channel(0).0),
            waits: Arc::default(),
            unanswered: Arc::new(watch::channel(None).0),
        }
    }
}

impl Unsent {
    /// The session begins its next request: cancels asked before belong to an earlier one.
    pub(crate) fn next_request(&self) {
        self.request.fetch_add(1, Ordering::SeqCst);
    }

    /// The number of the session's current request.
    pub(crate) fn request(&self) -> u64 {
        self.request.load(Ordering::SeqCst)
    }

    /// A cancel asked during request `request` could not be sent (`why`).
    fn note(&self, request: u64, why: DbError) {
        self.noted.send_replace(Some((request, why)));
    }

    /// The session waits for a statement's answer from now on.
    pub(crate) fn wait(&self) -> Waiting {
        let number = self.waits.fetch_add(1, Ordering::SeqCst) + 1;
        self.waiting.send_replace(number);
        Waiting { unsent: self.clone(), number }
    }

    /// A cancel asked during request `request` was not seen to be taken in by the server. Whether the
    /// session, still waiting for the statement's answer at `until` (`waited` after it was asked),
    /// took that over: `false` when it waits for none, or the answer came first. Until then the
    /// answer may come: a cancel whose own connection broke may have arrived all the same.
    async fn hand_over(&self, request: u64, until: Instant, waited: Duration) -> bool {
        let mut waiting = self.waiting.subscribe();
        let wait = *waiting.borrow_and_update();
        if wait == 0 || request != self.request() {
            return false;
        }
        if tokio::time::timeout_at(until, waiting.wait_for(|now| *now != wait)).await.is_ok() {
            return false;
        }
        self.unanswered.send_replace(Some((wait, waited)));
        // The sender lives as long as `self`: this fails never.
        let _ = waiting.wait_for(|now| *now != wait).await;
        // Taken by the wait it was for, or still there.
        !self.unanswered.send_if_modified(|u| u.take_if(|(w, _)| *w == wait).is_some())
    }

    /// Resolves, with the reason, once a cancel asked during the current request could not be
    /// sent.
    pub(crate) async fn current(&self) -> DbError {
        let mut noted = self.noted.subscribe();
        loop {
            if let Some((request, why)) = &*noted.borrow_and_update()
                && *request == self.request.load(Ordering::SeqCst)
            {
                return why.clone();
            }
            // The sender lives as long as `self`: this does not end.
            if noted.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
