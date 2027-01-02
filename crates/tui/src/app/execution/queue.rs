//! Cancelling runs and the queue of statements waiting for a tab's session.

use crate::app::overlay::CommitWay;
use crate::app::runlog::StatementOutcome;
use crate::app::*;
use datarig_core::engine::Fact;

impl App {
    /// Cancel the statement running in the active tab (only there); asked first when that takes
    /// the open transaction's earlier changes with it ([`App::cancel_loses`]).
    pub fn cancel(&mut self) {
        let id = self.tab().id;
        // A commit that waits for the file is no run: it is stopped by its number.
        if let Some(CommitWay::Asked(commit)) = self.tabs.get(id).and_then(Self::commit_way)
            && self.tabs.get(id).is_some_and(|t| self.on_file(t))
        {
            if let Some(s) = self.tabs.get(id).and_then(|t| t.exec.session.as_ref()) {
                s.stop_commit(commit);
            }
            return self.tab_status(id, Notice::new(Label::QueryCancelling, Level::Info));
        }
        if self.end_waits(id) {
            return self.flash(Notice::new(Label::TxEndWaits, Level::Warning));
        }
        // The rollback after a measured statement: nothing stops it, which is said first.
        if let Some(r) = self.tabs.get_mut(id).and_then(|t| t.exec.running.as_mut())
            && r.undoing.is_some()
            && r.cancelling.is_none()
            && !r.undo_told
        {
            r.undo_told = true;
            let key = self.key_for(Action::CancelQuery, Ctx::Nav);
            return self.flash(Notice::new(Msg::QueryUndoNotCancelled { key }, Level::Warning));
        }
        // Cancelled already, and what the server had sent before is still being read, or it may still be
        // undoing changes: the session is closed instead, asked first when that loses a transaction.
        if let Some((t, r)) = self.tabs.get(id).and_then(|t| Some((t, t.exec.running?)))
            && (r.cancelling.is_some() && (r.draining.is_some() || r.undoing.is_some()) || r.undo_told)
        {
            if !t.exec.user_tx() {
                return self.close_draining(id);
            }
            let action = ConfirmAction::CloseDraining { tab: id, query: r.id };
            let (text, keys) = match (r.undoing.is_some(), self.end_unknown(id)) {
                (true, true) => (Label::QueryCloseUndoingTextUnsure, Label::QueryCloseDrainingKeysUnsure),
                (true, false) => (Label::QueryCloseUndoingText, Label::QueryCloseDrainingKeys),
                (false, true) => (Label::QueryCloseDrainingTextUnsure, Label::QueryCloseDrainingKeysUnsure),
                (false, false) => (Label::QueryCloseDrainingText, Label::QueryCloseDrainingKeys),
            };
            self.make_way_for_question();
            return self.overlays.push(Overlay::Confirm(Confirm {
                title: Label::QueryCloseDrainingTitle,
                text: text.into(),
                details: Vec::new(),
                keys,
                action,
                folder: None,
                path: None,
                tx: None,
                statement: None,
                buttons: Default::default(),
            }));
        }
        // The writes of this run that ended already are in the transaction too.
        if let Some(t) = self.tabs.get_mut(id) {
            t.book_tx();
        }
        match self.cancel_loses(id) {
            Some((query, statement, count)) => {
                self.make_way_for_question();
                self.overlays.push(Overlay::Confirm(Confirm {
                    title: Label::TxCancelWriteTitle,
                    text: count.map_or(Label::TxCancelWriteTextSome.into(), |count| Msg::TxCancelWriteText { count }),
                    details: Vec::new(),
                    keys: Label::TxCancelWriteKeys,
                    action: ConfirmAction::CancelWrite { tab: id, query, statement },
                    folder: None,
                    path: None,
                    tx: None,
                    statement: None,
                    buttons: Default::default(),
                }));
            }
            None => self.cancel_in(id),
        }
    }

    /// The write tab `id` runs (its query, and which statement of the run, `None` for an Apply)
    /// and how many changes a cancel of it loses besides its own: SQLite rolls back the whole
    /// transaction, savepoints too, when it stops a write. `None` when it loses none, or a cancel
    /// was asked for already.
    /// The number is not known (`None`) once a `ROLLBACK TO` undid some.
    fn cancel_loses(&self, id: TabId) -> Option<(u64, Option<usize>, Option<u64>)> {
        let t = self.tabs.get(id)?;
        if !t.profile.and_then(|p| self.profile(p))?.expected().opens_file() {
            return None;
        }
        let r = t.exec.running.filter(|r| r.cancelling.is_none() && !r.fetch && !r.count && !r.export && !r.peek)?;
        let statement = if r.apply { None } else { Some(t.exec.run.current()?) };
        let writes = statement.is_none_or(|i| {
            let step = |sql: &str| t.exec.prepared.clone().tx_step(sql);
            t.exec.run.statements.get(i).is_some_and(|s| step(&s.sql) == datarig_core::sql::risk::TxStep::Opens)
        });
        let (changes, undone) = t.exec.tx.as_ref().map_or((0, false), |x| (x.changes, x.undone));
        (writes && changes > 0).then_some((t.exec.query_id, statement, (!undone).then_some(changes)))
    }

    /// Whether tab `id` still runs the write a question before a cancel was about.
    fn still_writes(&self, id: TabId, query: u64, statement: Option<usize>) -> bool {
        self.tabs.get(id).is_some_and(|t| {
            let e = &t.exec;
            e.running.is_some() && e.query_id == query && statement.is_none_or(|i| e.run.current() == Some(i))
        })
    }

    /// `y` to the question before a cancel: the write asked about is stopped, if it still runs.
    pub(in crate::app) fn cancel_write_confirmed(&mut self, id: TabId, query: u64, statement: Option<usize>) {
        if self.still_writes(id, query, statement) {
            self.cancel_in(id);
        }
    }

    /// Whether tab `id` still reads the rest of the stopped run `query`, or waits for its changes to be undone.
    fn still_drains(&self, id: TabId, query: u64) -> bool {
        self.tabs
            .get(id)
            .and_then(|t| t.exec.running)
            .is_some_and(|r| r.id == query && (r.draining.is_some() || r.undoing.is_some()))
    }

    /// `y` to the question before a session that still reads the rest of a stopped run is closed.
    pub(in crate::app) fn close_draining_confirmed(&mut self, id: TabId, query: u64) {
        if self.still_drains(id, query) {
            self.close_draining(id);
        }
    }

    /// Closes tab `id`'s session, which still reads the rest of a run that was cancelled, or waits for its changes
    /// to be undone.
    fn close_draining(&mut self, id: TabId) {
        let (alone, with_tx) = match (self.undoing(id), self.end_unknown(id)) {
            (true, false) => (Label::QueryClosedUndoing, Label::QueryClosedUndoingTx),
            (true, true) => (Label::QueryClosedUndoing, Label::QueryClosedUndoingUnsure),
            (false, false) => (Label::QueryClosedDraining, Label::QueryClosedDrainingTx),
            (false, true) => (Label::QueryClosedDraining, Label::QueryClosedDrainingUnsure),
        };
        self.give_up_cancel(id, alone, with_tx);
    }

    /// Whether the server may still be undoing changes of tab `id`'s run.
    pub(in crate::app) fn undoing(&self, id: TabId) -> bool {
        self.tabs.get(id).and_then(|t| t.exec.running).is_some_and(|r| r.undoing.is_some())
    }

    /// A statement runs that quitting waits for a moment to stop: one whose changes the server may still be undoing
    /// is not waited for.
    pub(in crate::app) fn any_to_stop(&self) -> bool {
        let to_stop = |t: &Tab| self.tab_busy(t.id) && t.exec.running.is_none_or(|r| r.undoing.is_none());
        self.importing() || self.tabs.iter().any(to_stop)
    }

    /// What is printed at quitting of servers that may still be undoing changes.
    pub(in crate::app) fn undoing_left(&self) -> Vec<String> {
        let left = self.tabs.iter().filter(|t| t.exec.running.is_some_and(|r| r.undoing.is_some()));
        left.filter_map(|t| t.profile.and_then(|p| self.profile(p)))
            .map(|p| self.i18n.msg(&Msg::QueryUndoingQuit { name: p.name.clone() }).to_string())
            .collect()
    }

    /// The question before a session that reads the rest of a run is closed goes once that is read.
    pub(in crate::app) fn follow_close_draining(&mut self) {
        if let Some(ConfirmAction::CloseDraining { tab, query }) = self.overlays.confirm().map(|c| c.action)
            && !self.still_drains(tab, query)
        {
            self.overlays.close(OverlayKind::Confirm);
            // It matters as much as how the run ended, which is said at the same moment.
            self.flash(Notice::new(Label::QueryCloseStoppedEnded, Level::Warning));
        }
    }

    /// The question before a cancel goes once the write asked about ended by itself, also when
    /// the run goes on with its next statement: nothing was stopped, and the tab says how the
    /// write ended.
    pub(in crate::app) fn follow_cancel_write(&mut self) {
        let Some(ConfirmAction::CancelWrite { tab, query, statement }) = self.overlays.confirm().map(|c| c.action)
        else {
            return;
        };
        if self.still_writes(tab, query, statement) {
            return;
        }
        self.overlays.close(OverlayKind::Confirm);
        self.flash(Notice::new(Label::TxCancelWriteEnded, Level::Info));
    }

    /// Cancel what runs in tab `id`: its running statement, or the statement that waits for
    /// its connection (dropped, never run).
    pub(in crate::app) fn cancel_in(&mut self, id: TabId) {
        // A wait for the server's answer to view a text plan as a plan ends (said once).
        if self.waiting_as_plan(id) {
            self.end_as_plan_wait();
        }
        // Its profile's password is being read from the keychain (it may not answer): the
        // attempt ends, and what waited for it with it.
        if let Some(p) = self.tabs.get(id).and_then(|t| t.profile)
            && self.conns.get(p).and_then(|c| c.connecting.as_ref()).is_some_and(|c| c.keychain)
        {
            return self.cancel_connect(p);
        }
        // A table tab's query waiting for its table's keys never runs (a late answer finds it
        // gone).
        if self.table_keys_cancel(id) {
            return self.tab_status(id, Notice::new(Label::QueryCancelled, Level::Warning));
        }
        // So does one held for its session to say its state.
        if self.table_session_cancel(id) {
            return self.tab_status(id, Notice::new(Label::QueryCancelled, Level::Warning));
        }
        if self.take_queued(id).is_some() {
            self.unstage_run(id);
            return self.tab_status(id, Notice::new(Label::QueryCancelled, Level::Warning));
        }
        // A copy that fetches every row first stops now: a page that lands after this asks
        // for nothing more, and nothing is copied.
        let copy = self.stop_fetch_copy(id);
        // So does an export: the one whose statement runs, or one writing fetched rows while
        // nothing else runs (a statement the user runs meanwhile is not its).
        if self.tabs.get(id).is_some_and(|t| t.exec.running.is_none_or(|r| r.export)) {
            self.stop_export(id);
        }
        // A server that cannot stop a running statement is said before the cancel goes on, by
        // the facts of the tab's own session (none yet while it opens): the run's Messages keep
        // it, whatever the status line says next. The cancel goes to the session all the same.
        let closes = self
            .tabs
            .get(id)
            .filter(|t| t.exec.running.as_ref().is_some_and(|r| r.cancelling.is_none()))
            .and_then(|t| t.exec.current_facts())
            .and_then(|f| match f.engine().spec().cancel.server_cancel(f) {
                Fact::No(why) => Some(why),
                Fact::Known(()) | Fact::Unknown(_) => None,
            })
            .map(|why| {
                let why = self.i18n.msg(&crate::app::engine_why::why_text(&why)).to_string();
                Notice::new(Msg::QueryCancelClosesConnection { why }, Level::Warning)
            });
        let now = self.now();
        let Some(t) = self.tabs.get_mut(id) else { return };
        let Some(r) = t.exec.running.as_mut() else { return };
        if r.cancelling.is_some() {
            return;
        }
        r.cancelling = Some(now);
        if let Some(notice) = closes {
            t.exec.run.notes.push(notice);
        }
        if let Some(s) = &t.exec.session {
            s.cancel();
        }
        if copy {
            self.tab_status(id, Notice::new(Label::CopyFetchCancelled, Level::Warning));
        }
    }

    /// Tab `id`'s session did not answer a cancel within [`CANCEL_GRACE`] (a wedged driver or
    /// connection): the run is marked cancelled all the same, so the tab is never stuck
    /// running, and the session is closed (the driver cancels what runs and closes the
    /// connection; the server rolls an open transaction back). Its late events are ignored;
    /// the next run connects again and says the transaction is gone if one was open.
    pub(in crate::app) fn cancel_unanswered(&mut self, id: TabId) {
        self.give_up_cancel(id, Label::QueryCancelUnanswered, Label::QueryCancelUnansweredTx);
    }

    /// Ends the cancelled run of tab `id` without its answer and closes the session, which is said with
    /// `alone`, or with `with_tx` when a transaction was open.
    fn give_up_cancel(&mut self, id: TabId, alone: Label, with_tx: Label) {
        let commit = self.leaves_commit(&[id]);
        let generation = self.tabs.next_generation();
        let Some(t) = self.tabs.get_mut(id) else { return };
        let Some(r) = t.exec.running.take() else { return };
        if let Some(s) = t.exec.session.take() {
            s.close();
        }
        t.exec.generation = generation;
        t.exec.unsure();
        t.exec.state = SessionState::Lost;
        let tx = t.exec.tx_at_risk();
        // The next run says that it was rolled back: not known of a commit.
        t.exec.lost_tx = tx && !commit;
        t.tx_reset();
        t.exec.paging = Paging::None;
        t.exec.resuming = None;
        t.exec.want_page = None;
        // A count or a fetch of more rows leaves the rows as they are: whether the server has
        // more is still unknown (never "complete"); row results stay (an earlier run's, or this
        // run's shown one).
        if !matches!(t.results, Results::Rows(_)) {
            t.results = Results::Cancelled;
        }
        if !r.fetch && !r.count && !r.export && !r.apply && !r.peek {
            // The statement it was at is cancelled (its hint says so).
            t.exec.run.answered(StatementOutcome::Cancelled, None);
            t.run_ended(true);
        }
        self.settle_run_hints(id);
        let said = if tx { with_tx } else { alone };
        self.tab_status(id, Notice::new(said, Level::Warning));
    }

    /// Cancel whatever runs or waits for its connection in any tab.
    pub(in crate::app) fn cancel_all(&mut self) {
        let ids: Vec<TabId> = self.tabs.iter().map(|t| t.id).filter(|id| self.tab_busy(*id)).collect();
        for id in ids {
            self.cancel_in(id);
        }
    }

    /// Tab `id` has a statement waiting for its profile or its session to connect, or a table tab's query
    /// waiting for its table's keys or for its session to say its state.
    pub fn is_queued(&self, id: TabId) -> bool {
        self.conns.iter().any(|(_, c)| c.pending.iter().any(|q| q.tab == id))
            || self.table_keys_waiting(id)
            || self.table_session_waiting(id)
            || self.tabs.get(id).is_some_and(|t| t.exec.held.is_some())
    }

    /// Tab `id` runs a statement, has one waiting for its connection, or waits for the answer
    /// to a commit or rollback (each counts as work in progress wherever the app asks before
    /// ending it).
    pub fn tab_busy(&self, id: TabId) -> bool {
        self.tabs.get(id).is_some_and(|t| t.exec.running.is_some() || t.exec.ending.is_some()) || self.is_queued(id)
    }

    /// Remove the statement waiting in tab `id`, if any.
    pub(in crate::app) fn take_queued(&mut self, id: TabId) -> Option<Queued> {
        let queued = self.conns.iter_mut().find_map(|(_, c)| {
            let i = c.pending.iter().position(|q| q.tab == id)?;
            Some(c.pending.remove(i))
        });
        queued.or_else(|| self.tabs.get_mut(id)?.exec.held.take())
    }

    /// Whether `statements`, run in tab `id` now, wait for the tab's own session to connect: the
    /// profile's sessions may judge one of them differently
    /// ([`datarig_core::engine::sessions_may_differ`]), or a read-only profile's call only its
    /// session's word may let run ([`App::newer_builtins_decide`]), and the tab's has not said
    /// what it reached and how it reads its text. So does a plan asked for where only the tab's
    /// session can say how its server is asked for one ([`App::plan_asked`]). Any other run is
    /// judged as soon as it is asked for.
    pub(in crate::app) fn waits_for_session(&self, id: TabId, statements: &[String]) -> bool {
        let Some(t) = self.tabs.get(id) else { return false };
        let Some(profile) = t.profile.and_then(|p| self.profile(p)) else { return false };
        if self.session_said(id) {
            return false;
        }
        if self.plan_asked(id, statements) {
            return true;
        }
        // A read-only profile's call that the session's word may let run (a newer server's
        // built-in without its schema): judged once the session has said what its server is.
        if let Some(pid) = t.profile
            && self.read_only(pid)
            && self.newer_builtins_decide(id, pid, statements)
        {
            return true;
        }
        let (expected, judged) = (profile.expected(), self.rules_classifier(id).judged());
        statements.iter().any(|sql| datarig_core::engine::sessions_may_differ(&expected, judged, sql))
    }

    /// Tab `id`'s own session connected, or said what its server is and how it reads its text.
    pub(in crate::app) fn session_said(&self, id: TabId) -> bool {
        self.tabs.get(id).is_some_and(|t| {
            t.exec.state == SessionState::Ready || (t.exec.current_facts().is_some() && t.exec.language.is_some())
        })
    }

    /// Run `q` waits for its tab's session, which is opening: nothing of it is sent, and the tab
    /// says what it waits for and how to cancel it.
    pub(in crate::app) fn hold_for_session(&mut self, q: Queued) {
        let id = q.tab;
        let Some(t) = self.tabs.get_mut(id) else { return };
        t.exec.held = Some(q);
        let key = self.key_for(Action::CancelQuery, Ctx::Nav);
        self.tab_status(id, Notice::new(Msg::QueryHeldForSession { key }, Level::Info));
    }

    /// Tab `id`'s session connected: the run held for it is judged on what that session said,
    /// then refused, asked about or sent ([`App::run_approved_as`]). While another run's question
    /// is open it waits on, and goes once that one is answered.
    pub(in crate::app) fn send_held(&mut self, id: TabId) {
        if self.overlays.asked(OverlayKind::RunConfirm) {
            return;
        }
        let Some(t) = self.tabs.get_mut(id).filter(|t| t.exec.state == SessionState::Ready) else { return };
        let Some(q) = t.exec.held.take() else { return };
        // It waits no longer: the status line does not say so behind the question.
        let waits = |n: &Notice| matches!(n.msg, Msg::QueryHeldForSession { .. });
        t.status.take_if(|n| waits(n));
        if self.tab().id == id {
            self.status.take_if(|n| waits(n));
        }
        let Some(t) = self.tabs.get(id) else { return };
        if t.profile == Some(q.profile) && t.binding == q.binding {
            return self.run_approved_as(id, q.statements, false, q.confirmed, q.read_in);
        }
        self.unstage_run(id);
        let name = self.profile(q.profile).map(|p| p.name.clone()).unwrap_or_default();
        self.tab_status(id, Notice::new(Msg::QueryQueuedDropped { name }, Level::Warning));
    }

    /// Every run held for a session that has connected since, one question at a time.
    pub(in crate::app) fn send_all_held(&mut self) {
        let held: Vec<TabId> = self.tabs.iter().filter(|t| t.exec.held.is_some()).map(|t| t.id).collect();
        for id in held {
            self.send_held(id);
        }
    }

    /// Tab `id`'s session did not open: the run held for it never runs. The tab shows why the
    /// session did not open, or with `say` (the profile did not connect, which its own node
    /// tells) that the run waited for it. The session is closed, so that the next run opens
    /// another.
    pub(in crate::app) fn held_failed(&mut self, id: TabId, say: bool) {
        let Some(t) = self.tabs.get_mut(id) else { return };
        let Some(q) = t.exec.held.take() else { return };
        if t.exec.state == SessionState::Opening {
            if let Some(s) = t.exec.session.take() {
                s.close();
            }
            t.exec.state = SessionState::Idle;
        }
        self.unstage_run(id);
        if say {
            let name = self.profile(q.profile).map(|p| p.name.clone()).unwrap_or_default();
            self.tab_status(id, Notice::new(Msg::QueryQueuedFailed { name }, Level::Warning));
        }
    }

    /// Drop the statement waiting in tab `id`; the tab says why (`why` gets the name of the
    /// profile it waited for).
    pub(in crate::app) fn drop_queued(&mut self, id: TabId, why: impl FnOnce(String) -> Msg) {
        if let Some(q) = self.take_queued(id) {
            self.unstage_run(id);
            let name = self.profile(q.profile).map(|p| p.name.clone()).unwrap_or_default();
            self.tab_status(id, Notice::new(why(name), Level::Warning));
        }
    }

    /// Drop every statement waiting for profile `id` (its attempt ended); each tab says so.
    pub(in crate::app) fn drop_pending(&mut self, id: ProfileId) {
        // A DDL tab that waited reads on `r`.
        self.ddl_stop(id, None, crate::app::tabs::DdlState::NotLoaded, true);
        let pending = self.conns.get_mut(id).map(|c| std::mem::take(&mut c.pending)).unwrap_or_default();
        let name = self.profile(id).map(|p| p.name.clone()).unwrap_or_default();
        // So do the table tabs' queries waiting for their keys, in any database of it.
        self.table_keys_dropped(id, &name);
        let held: Vec<TabId> =
            self.tabs.iter().filter(|t| t.profile == Some(id) && t.exec.held.is_some()).map(|t| t.id).collect();
        for t in held {
            self.held_failed(t, true);
        }
        for q in pending {
            self.unstage_run(q.tab);
            self.tab_status(q.tab, Notice::new(Msg::QueryQueuedFailed { name: name.clone() }, Level::Warning));
        }
    }
}
