//! The session task's view of its command channel and of its connection: queued commands,
//! "the UI closed the session" and "the connection ended".

use crate::route::{Cancel, Unsent};
use datarig_core::driver::{DbCommand, DbError};
use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tokio_postgres::Settled;

/// The longest closing a session takes: the server is given this long to take the cancel request
/// of a running statement in, to answer what it still owes, and to be told goodbye. The connection
/// is closed then, whatever it waits for: on a line that hangs none of it ever comes.
pub(crate) const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// What the session task does next.
pub(crate) enum Next {
    Command(DbCommand),
    /// The UI closed the session (the command channel closed): stop without another event.
    Closed,
    /// The connection ended by itself; the reason.
    Lost(DbError),
}

/// Why a request in flight was left without its answer.
pub(crate) enum Closed {
    /// The UI closed the session.
    Ui,
    /// A cancel of the running statement could not reach the server (the reason): the
    /// connection was closed.
    CancelNotSent(DbError),
    /// The user's cancel was sent, and within this time neither did the server take it in nor did
    /// the statement answer: the connection was closed.
    CancelNotAnswered(Duration),
}

impl Closed {
    /// The session closed its connection because a cancel did not get through.
    pub(crate) fn by_cancel(&self) -> bool {
        matches!(self, Closed::CancelNotSent(_) | Closed::CancelNotAnswered(_))
    }
}

pub(crate) struct Link {
    rx: UnboundedReceiver<DbCommand>,
    /// Commands that arrived while a request was in flight.
    queued: VecDeque<DbCommand>,
    /// Resolves when the connection ends.
    ended: Option<oneshot::Receiver<DbError>>,
    /// The task that drives the connection: aborting it closes the connection at once.
    conn: AbortHandle,
    /// The user's cancels that could not be sent (a session that cancels its statements).
    unsent: Option<Unsent>,
    /// When the session began to close.
    closing: Option<Instant>,
    /// The cancel of a statement that had not answered when its connection was closed, and that
    /// the server was not seen to take in: sent again for a while ([`Cancel::send_again`]).
    again: Option<Cancel>,
}

/// The session is over: its connection ends by itself once everything asked on it was answered,
/// or is closed after [`CLOSE_WAIT`]. Nothing waits for this.
impl Drop for Link {
    fn drop(&mut self) {
        let (conn, ended, again) = (self.conn.clone(), self.ended.take(), self.again.take());
        let until = self.closing.unwrap_or_else(Instant::now) + CLOSE_WAIT;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return conn.abort() };
        runtime.spawn(async move {
            let answered = match ended {
                Some(ended) => matches!(tokio::time::timeout_at(until, ended).await, Ok(Ok(DbError::Closed))),
                None => false,
            };
            conn.abort();
            if let Some(cancel) = again.filter(|_| !answered) {
                cancel.send_again().await;
            }
        });
    }
}

impl Link {
    pub(crate) fn new(
        rx: UnboundedReceiver<DbCommand>,
        ended: oneshot::Receiver<DbError>,
        conn: AbortHandle,
        unsent: Option<Unsent>,
    ) -> Self {
        Self { rx, queued: VecDeque::new(), ended: Some(ended), conn, unsent, closing: None, again: None }
    }

    /// Close the connection at once (a read that cannot be trusted to end).
    pub(crate) fn close(&self) {
        self.conn.abort();
    }

    /// Close the connection under a statement `cancel` did not stop.
    fn give_up(&mut self, cancel: &Cancel) {
        self.conn.abort();
        self.again = Some(cancel.clone());
    }

    /// Put `cmd` first in line (it ended an open portal and is processed next).
    pub(crate) fn requeue(&mut self, cmd: DbCommand) {
        self.queued.push_front(cmd);
    }

    /// The next command, or why there is none. A lost connection is reported before queued
    /// commands are tried on it. A command begins a new request ([`Unsent::next_request`]).
    pub(crate) async fn next(&mut self) -> Next {
        // PostgreSQL has no other engine: a command judged on its rules is taken as it is.
        let next = match self.take().await {
            Next::Command(cmd) => Next::Command(cmd.unwrap_judged().1),
            next => next,
        };
        if let (Next::Command(_), Some(unsent)) = (&next, &self.unsent) {
            unsent.next_request();
        }
        next
    }

    async fn take(&mut self) -> Next {
        if let Some(reason) = self.ended.as_mut().and_then(|e| e.try_recv().ok()) {
            self.ended = None;
            return Next::Lost(reason);
        }
        if let Some(c) = self.queued.pop_front() {
            return Next::Command(c);
        }
        match self.ended.as_mut() {
            Some(ended) => tokio::select! {
                biased;
                reason = ended => {
                    self.ended = None;
                    Next::Lost(reason.unwrap_or(DbError::Closed))
                }
                cmd = self.rx.recv() => cmd.map_or(Next::Closed, Next::Command),
            },
            None => self.rx.recv().await.map_or(Next::Closed, Next::Command),
        }
    }

    /// Wait for `request` while watching the command channel: commands that arrive meanwhile
    /// are queued; if the UI closes the session, the running statement is cancelled (`cancel`)
    /// and `Closed::Ui` comes back at once. A lost connection makes `request` itself fail.
    ///
    /// A cancel that cannot reach the server leaves the statement running: the connection is
    /// closed rather than waited on or read on in the background. The statement may still run
    /// to its end (and commit outside a transaction block); the server rolls an open block back
    /// once it notices the closed connection. Closing the session does so when its own cancel
    /// is not taken in; a request of the statement `cancel` stops comes back with
    /// `Closed::CancelNotSent` when the user's cancel could not be sent, and with
    /// `Closed::CancelNotAnswered` when the server was not seen to take it in either.
    pub(crate) async fn guard<T>(
        &mut self,
        cancel: Option<&Cancel>,
        request: impl Future<Output = T>,
    ) -> Result<T, Closed> {
        tokio::pin!(request);
        let unsent = cancel.and(self.unsent.clone());
        let not_sent = async {
            match &unsent {
                Some(unsent) => unsent.current().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(not_sent);
        let waiting = unsent.as_ref().map(Unsent::wait);
        let not_answered = async {
            match &waiting {
                Some(waiting) => waiting.not_answered().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(not_answered);
        loop {
            // What is watched beside the request is polled first: a request may be ready poll
            // after poll while its answer streams in, and the close or the failed cancel must
            // not wait for it.
            tokio::select! {
                biased;
                cmd = self.rx.recv() => match cmd {
                    Some(c) => self.queued.push_back(c),
                    None => {
                        self.closing = Some(Instant::now());
                        if let Some(c) = cancel
                            && !matches!(tokio::time::timeout(CLOSE_WAIT, c.send()).await, Ok(Ok(Settled::Closed)))
                        {
                            self.give_up(c);
                        }
                        return Err(Closed::Ui);
                    }
                },
                why = &mut not_sent => {
                    self.give_up(cancel.expect("only a cancel can fail"));
                    return Err(Closed::CancelNotSent(why));
                }
                waited = &mut not_answered => {
                    self.give_up(cancel.expect("only a cancel can go unanswered"));
                    return Err(Closed::CancelNotAnswered(waited));
                }
                out = &mut request => return Ok(out),
            }
        }
    }
}
