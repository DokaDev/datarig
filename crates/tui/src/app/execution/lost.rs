//! What became of the statement that ran when its tab's connection was lost.
//!
//! A server may run a statement to its end and commit it though nobody reads its answer any more
//! (PostgreSQL, MySQL and MariaDB do), or have committed it before the answer was lost. So a
//! statement that may write, outside a transaction of the user's, is not known to be committed
//! or not. Inside one the server rolls it back with the transaction, unless the statement
//! commits by itself, or runs a procedure that may.

use crate::app::tabs::SessionThere;
use crate::app::*;
use datarig_core::driver::{DbError, TxRule, TxStep};
use datarig_core::sql::risk::{Class, Explain, Risk};

/// What the app knows of the statement whose connection was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LostRun {
    /// Statement `.0` of the run may be committed, or may be yet.
    NotKnown(usize),
    /// It was in the transaction opened for manual commit right before it: rolled back.
    RolledBack,
}

/// How soon after the failure of its statement the end of a connection is taken for its cause: the
/// driver reports the one right after the other.
pub(super) const JUST_FAILED: Duration = Duration::from_secs(5);

/// Whether a statement's failure `error` ended its connection too ([`DbEvent::Lost`] follows): the
/// server says so by the severity it starts its message with, anything else is not the server's.
pub(super) fn ends_session(error: &DbError) -> bool {
    match error {
        DbError::Server(m) => m.starts_with("FATAL:") || m.starts_with("PANIC:"),
        DbError::Cancelled
        | DbError::LockTimeout(_)
        | DbError::LockBusy(_)
        | DbError::NeedsNoTransaction(_)
        | DbError::NotSupported => false,
        _ => true,
    }
}

impl App {
    /// What became of the statement tab `id` runs, when its connection is lost now; `None` when
    /// nothing runs, or nothing of it can be in the database: it only reads, or the server rolls
    /// it back with the user's transaction (said on its own).
    pub(super) fn lost_run(&self, id: TabId) -> Option<LostRun> {
        let t = self.tabs.get(id)?;
        if t.exec.user_tx() {
            return self.may_have_committed(id).map(LostRun::NotKnown);
        }
        let r = t.exec.running?;
        // Rows still come: of a statement that the server runs to its end meanwhile. (Of one it holds open, what is
        // not committed is known: `Uncommitted`.)
        let held = r.fetch && !t.exec.session.as_ref().is_some_and(|s| s.caps.reads_held_to_end);
        if held || r.count || r.estimate || r.export || r.apply || r.peek {
            return None;
        }
        let i = t.exec.run.current().or_else(|| t.exec.run.len().checked_sub(1))?;
        let risk = t.exec.prepared.clone().classify(&t.exec.run.statements.get(i)?.sql);
        if risk.explain != Explain::No {
            return None;
        }
        if !self.may_write(t, &risk) {
            return None;
        }
        // Manual commit opened its transaction right before the statement, unless it was sent to run
        // as it is (one that cannot run in a transaction, a procedure the user chose to run outside
        // one).
        let opened = match &t.exec.sent_tx {
            TxRule::Manual { steps, .. } => steps.get(i) == Some(&TxStep::Open) && !risk.implicit_commit,
            TxRule::Auto => false,
        };
        let proven = t.exec.run.statements.get(i).is_some_and(|s| !s.may_commit);
        Some(if opened && proven { LostRun::RolledBack } else { LostRun::NotKnown(i) })
    }

    /// The statement of tab `id`'s run that may have committed the open transaction, if its session ends now. That it
    /// did not is never taken for granted: only a statement that was proven unable to as the run started
    /// ([`RunLog::judged`](crate::app::runlog::RunLog::judged)), or the server's last answer to the run, rules it out.
    /// It does not depend on what the run is doing (it waits, its rows come, it was cancelled, it failed).
    pub(in crate::app) fn may_have_committed(&self, id: TabId) -> Option<usize> {
        let e = &self.tabs.get(id)?.exec;
        let i = e.run.current().or_else(|| e.run.len().checked_sub(1))?;
        (e.unanswered && e.run.statements[i].may_commit).then_some(i)
    }

    /// A run of tab `id` ended: its session, unless it said so as it connected, is asked, once, for
    /// the query that says whether it is still on its server. After a run, so nothing waits for the answer; not while a result or a
    /// transaction is open, nor on a session that writes nothing.
    pub(super) fn ask_session_query(&mut self, id: TabId) {
        let Some(t) = self.tabs.get(id) else { return };
        let e = &t.exec;
        let busy = e.running.is_some() || e.in_block || matches!(e.paging, Paging::Open { .. });
        if e.there != SessionThere::NotAsked || e.session.is_none() || busy || e.read_only {
            return;
        }
        let request = self.tabs.next_generation();
        self.send_tab(id, DbCommand::SessionQuery { request });
        if let Some(t) = self.tabs.get_mut(id) {
            t.exec.there = SessionThere::Asked(request);
        }
    }

    /// Whether a statement of `risk` may change what the database holds, as far as the app knows:
    /// not one that only locks rows, or calls functions known only to read.
    fn may_write(&self, t: &Tab, risk: &Risk) -> bool {
        match risk.class {
            Class::Ddl | Class::Procedural | Class::Unknown => true,
            Class::Maintenance => false,
            Class::Read | Class::Session | Class::Tx | Class::Write => {
                risk.writes || self.unsure_call(t, risk).is_some()
            }
        }
    }

    /// The first function a statement of `risk` calls that may change rows: a built-in never
    /// counts, nor does a function known only to read
    /// ([`KeyCatalog::only_reads`](datarig_core::driver::KeyCatalog::only_reads), read with the
    /// keys: nothing is asked here).
    pub(super) fn unsure_call(&self, t: &Tab, risk: &Risk) -> Option<String> {
        let keys = self.tab_keys(t).catalog();
        let unsure = |name: &Vec<String>| !keys.is_some_and(|k| k.only_reads(name));
        match risk.unchecked_calls.as_slice() {
            [] => risk.unchecked_call.clone(),
            calls => calls.iter().find(|n| unsure(n)).map(|n| n.join(".")),
        }
    }
}
