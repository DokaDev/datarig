//! A session that is handed out before it is known whether it may open ([`Session::later`]).

use super::{Canceller, Capabilities, DbCommand, DbError, DbEvent, Session, SessionRole};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// What was asked to stop before there was a session, and who stops it then.
#[derive(Default)]
struct Waiting {
    runs: Vec<u64>,
    commits: Vec<u64>,
    open: Option<Arc<dyn Canceller>>,
}

#[derive(Default)]
struct LaterCanceller(Mutex<Waiting>);

impl LaterCanceller {
    fn hold(&self) -> MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn opened(&self, by: Arc<dyn Canceller>) {
        let mut w = self.hold();
        // A session takes a cancel before the run that it is for.
        w.runs.drain(..).for_each(|run| by.cancel(run));
        w.commits.drain(..).for_each(|id| by.stop_commit(id));
        w.open = Some(by);
    }
}

impl Canceller for LaterCanceller {
    fn cancel(&self, run: u64) {
        let mut w = self.hold();
        match w.open.clone() {
            Some(by) => {
                drop(w);
                by.cancel(run);
            }
            None => w.runs.push(run),
        }
    }

    fn stop_commit(&self, id: u64) {
        let mut w = self.hold();
        match w.open.clone() {
            Some(by) => {
                drop(w);
                by.stop_commit(id);
            }
            None => w.commits.push(id),
        }
    }
}

impl Session {
    /// A session that opens by `open` once `may` said so; until then its commands wait, as they do until
    /// it is connected. Refused, it ends with [`DbEvent::ConnectFailed`], and `open` is never called:
    /// nor is it when the session was closed meanwhile. The future is the session's life: to be spawned.
    pub fn later(
        caps: Capabilities,
        role: SessionRole,
        may: impl Future<Output = Result<(), DbError>> + Send,
        open: impl FnOnce() -> Session + Send,
        events: UnboundedSender<DbEvent>,
    ) -> (Self, impl Future<Output = ()> + Send) {
        let (tx, commands) = unbounded_channel();
        let canceller = Arc::new(LaterCanceller::default());
        // Not kept by the future: a session that is closed takes it along.
        let by = Arc::downgrade(&canceller);
        let life = async move {
            let allowed = may.await;
            let Some(by) = by.upgrade() else { return };
            match allowed {
                Err(error) => {
                    let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
                }
                Ok(()) => {
                    drop(events);
                    let session = open();
                    by.opened(session.canceller.clone());
                    drop(by);
                    pass_on(commands, session).await;
                }
            }
        };
        (Session::new(caps, role, tx, canceller), life)
    }
}

/// Until the session that was handed out is closed: then `to` is closed as well.
async fn pass_on(mut commands: UnboundedReceiver<DbCommand>, to: Session) {
    while let Some(c) = commands.recv().await {
        if to.tx.send(c).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fault::Fault;

    #[derive(Default)]
    struct Asked(Mutex<Vec<String>>);

    impl Canceller for Asked {
        fn cancel(&self, run: u64) {
            self.0.lock().unwrap().push(format!("run {run}"));
        }
        fn stop_commit(&self, id: u64) {
            self.0.lock().unwrap().push(format!("commit {id}"));
        }
    }

    fn caps() -> Capabilities {
        Capabilities {
            server_paging: false,
            introspection: false,
            key_metadata: false,
            contexts: false,
            structure: false,
            structure_at_once: false,
            routines: false,
            ddl: false,
            explain: None,
            reads_held_to_end: false,
            export: false,
            manual_commit: false,
            edit: None,
            monitor: false,
        }
    }

    fn end(id: u64) -> DbCommand {
        DbCommand::EndTx { id, commit: true }
    }

    #[tokio::test]
    async fn what_was_sent_and_cancelled_meanwhile_arrives_in_order() {
        let (go, may) = tokio::sync::oneshot::channel::<()>();
        let (events, _heard) = unbounded_channel();
        let (inner, mut got) = unbounded_channel();
        let asked = Arc::new(Asked::default());
        let by = asked.clone();
        let (s, life) = Session::later(
            caps(),
            SessionRole::Query,
            async move { may.await.map_err(|_| DbError::Closed) },
            move || Session::new(caps(), SessionRole::Query, inner, by),
            events,
        );
        let life = tokio::spawn(life);
        s.send(end(1));
        s.send(DbCommand::Execute {
            id: 2,
            statements: vec![],
            paging: Default::default(),
            tx: Default::default(),
            max_rows: None,
        });
        s.cancel();
        s.stop_commit(1);
        tokio::task::yield_now().await;
        assert!(got.try_recv().is_err() && asked.0.lock().unwrap().is_empty());
        go.send(()).unwrap();
        assert!(matches!(got.recv().await, Some(DbCommand::EndTx { id: 1, .. })));
        assert!(matches!(got.recv().await, Some(DbCommand::Execute { id: 2, .. })));
        assert_eq!(*asked.0.lock().unwrap(), ["run 1", "commit 1"]);
        s.cancel();
        assert_eq!(asked.0.lock().unwrap().len(), 3);
        s.close();
        assert!(got.recv().await.is_none(), "closed with it");
        life.await.unwrap();
    }

    #[tokio::test]
    async fn refused_or_closed_it_never_opens() {
        for closed in [false, true] {
            let (events, mut heard) = unbounded_channel();
            let (s, life) = Session::later(
                caps(),
                SessionRole::Meta,
                async move {
                    match closed {
                        true => Ok(()),
                        false => Err(DbError::Settings(Fault::other("no"))),
                    }
                },
                || unreachable!("it opens"),
                events,
            );
            if closed {
                s.close();
                life.await;
                assert!(heard.recv().await.is_none());
            } else {
                life.await;
                assert!(matches!(heard.recv().await, Some(DbEvent::ConnectFailed { auth: false, .. })));
                assert!(heard.recv().await.is_none(), "once");
            }
        }
    }
}
