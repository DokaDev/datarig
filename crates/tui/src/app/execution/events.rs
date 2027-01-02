//! Routing driver events to the tab, the auxiliary session or the meta session they belong to.

use crate::app::*;

impl App {
    /// A driver event of the active tab's profile, as the headless tests feed them:
    /// connection, tree and catalog events belong to the profile's metadata session, statement
    /// events to the active tab's query session.
    /// What it opens opens by itself ([`App::by_itself`]).
    pub fn on_db_event(&mut self, ev: DbEvent) {
        self.by_itself(|app| {
            app.on_db_event_here(ev);
            app.tips_follow();
            // Rows that came in (a page while every row is fetched) grow a whole-column selection.
            app.sync_grid_summary();
            app.sweep_cell_edit();
            app.sweep_as_plan();
            app.sweep_exports();
            app.sweep_tunnels();
            app.keychain_offer_check();
        });
        self.show_waiting();
    }

    pub(super) fn on_db_event_here(&mut self, ev: DbEvent) {
        let target = match &ev {
            DbEvent::Page { .. }
            | DbEvent::Classes { .. }
            | DbEvent::Language(_)
            | DbEvent::Server(_)
            | DbEvent::SessionValues(_)
            | DbEvent::ValuesAsOpened(_)
            | DbEvent::TextStyle(_)
            | DbEvent::ValuesNotKnown { .. }
            | DbEvent::Info { .. }
            | DbEvent::Released { .. }
            | DbEvent::Stopping { .. }
            | DbEvent::Draining(_)
            | DbEvent::MayUndo(_)
            | DbEvent::CancelRefused { .. }
            | DbEvent::CancelUnconfirmed { .. }
            | DbEvent::Done { .. }
            | DbEvent::Failed { .. }
            | DbEvent::TxOpen(_)
            | DbEvent::FileLocked(_)
            | DbEvent::FileRead(_)
            | DbEvent::ReadersWait
            | DbEvent::UnfinishedRolledBack
            | DbEvent::FileAstray { .. }
            | DbEvent::TxAborted(_)
            | DbEvent::TxLevels(_)
            | DbEvent::Block(_)
            | DbEvent::Counted { .. }
            | DbEvent::GroupCounted { .. }
            | DbEvent::Peeked { .. }
            | DbEvent::Estimated { .. }
            | DbEvent::RepeatChecked { .. }
            | DbEvent::Started { .. }
            | DbEvent::StepRows { .. }
            | DbEvent::SetRows { .. }
            | DbEvent::Finished { .. }
            | DbEvent::Exported { .. }
            | DbEvent::ImportPrepared { .. }
            | DbEvent::KeysAsked { .. }
            | DbEvent::ImportSearching { .. }
            | DbEvent::ImportCommitting { .. }
            | DbEvent::Imported { .. }
            | DbEvent::Applied { .. } => EventTarget::Tab(self.tab().id),
            // The attempt in progress, else the active tab's profile.
            _ => match self.latest_attempt().or(self.tab().profile) {
                Some(id) => EventTarget::Meta(id),
                None => return,
            },
        };
        self.on_target_event(target, ev);
    }

    /// A driver event of the session `target` names (its generation already checked).
    pub(in crate::app) fn on_target_event(&mut self, target: EventTarget, ev: DbEvent) {
        let lost = matches!(ev, DbEvent::Lost { .. }).then(|| self.profile_of_target(target)).flatten();
        self.target_event(target, ev);
        if let Some(p) = lost {
            self.keep_tunnel(p);
        }
    }

    fn target_event(&mut self, target: EventTarget, ev: DbEvent) {
        // An answer is a use of the session (a lost one is not).
        if !matches!(ev, DbEvent::Lost { .. }) {
            match target {
                EventTarget::Meta(id) => self.touch_profile(id),
                EventTarget::Tab(id) => self.touch_tab(id),
                EventTarget::Aux(id) => {
                    if let Some(p) = self.conns.aux_by_id_ref(id).map(|a| a.profile) {
                        self.touch_profile(p);
                    }
                }
                // Its own: only while it is shown.
                EventTarget::SessionTest(_) | EventTarget::Monitor(_) => {}
                EventTarget::Import(_) => {
                    if let Some(p) = self.import().map(|i| i.profile) {
                        self.touch_profile(p);
                    }
                }
                EventTarget::Export(_) => {
                    if let Some(p) = self.tables_export_profile() {
                        self.touch_profile(p);
                    }
                }
                // Its own, for one read.
                EventTarget::Peek(_) => {}
            }
        }
        // What a server is, said by any session of a profile (a tab's, the metadata session, one
        // in another database, a monitor connection, a Startup SQL test), feeds what the
        // profile's statements are judged on, all through one path.
        if let DbEvent::Server(facts) = &ev
            && let Some(p) = self.profile_of_target(target)
        {
            self.server_said(p, facts);
        }
        match target {
            EventTarget::Meta(id) => self.meta_event(id, ev),
            EventTarget::Tab(id) => {
                // What decides whether the tab's reads lock rows, before and after the event.
                let safety = |t: &crate::app::Tab| {
                    let e = &t.exec;
                    (e.generation, e.isolation, e.autocommit_off, e.tx_open, e.in_block, e.tx_epoch)
                };
                let before = self.tabs.get(id).map(safety);
                let covering = self.table_locks_covering(id);
                self.tab_event(id, ev);
                let after = self.tabs.get(id).map(safety);
                if after != before {
                    // Only a transaction starting (none ended, nor replaced by another) can be
                    // the one the covered run opened.
                    let opened = match (before, after) {
                        (Some(b), Some(a)) => {
                            let ((was_tx, was_block), (tx, block)) = ((b.3, b.4), (a.3, a.4));
                            (!was_tx || tx) && (!was_block || block) && (tx || block) && (a.5 == b.5 || !was_block)
                        }
                        _ => false,
                    };
                    self.table_safety_changed(id, covering.filter(|_| opened));
                }
                self.settle_run_hints(id);
            }
            EventTarget::Aux(id) => self.aux_event(id, ev),
            EventTarget::SessionTest(seq) => self.session_test_event(seq, ev),
            EventTarget::Monitor(id) => {
                self.monitor_event(id, ev);
                self.monitor_sync();
            }
            EventTarget::Export(_) => self.tables_session_event(ev),
            EventTarget::Import(_) => self.import_session_event(ev),
            EventTarget::Peek(id) => self.peek_own_event(id, ev),
        }
        // A run that started or ended may show or hide a pane (a results zoom waiting for them).
        if !self.tabs.is_empty() {
            let before = self.focus;
            self.settle_panes(false);
            // Not a move of the user's: the next input compares against where it is now.
            if self.focus != before {
                self.last_focus = self.focus;
            }
        }
        // "Quit anyway" waits for the running queries to stop.
        if self.quitting.is_some() && !self.any_to_stop() {
            self.finish_quit();
        }
    }

    /// The profile whose session `target` names.
    fn profile_of_target(&self, target: EventTarget) -> Option<ProfileId> {
        match target {
            EventTarget::Meta(id) => Some(id),
            EventTarget::Tab(id) | EventTarget::Monitor(id) | EventTarget::Peek(id) => {
                self.tabs.get(id).and_then(|t| t.profile)
            }
            EventTarget::Aux(id) => self.conns.aux_by_id_ref(id).map(|a| a.profile),
            EventTarget::SessionTest(seq) => {
                let test = self.session_test.as_ref().filter(|t| t.seq == seq)?;
                self.profiles.iter().find(|p| p.name == test.profile).map(|p| p.id)
            }
            EventTarget::Export(_) => self.tables_export_profile(),
            EventTarget::Import(_) => self.import().map(|i| i.profile),
        }
    }

    /// Whether an event of `target` with `generation` belongs to a current session.
    pub(in crate::app) fn is_current(&self, target: EventTarget, generation: u64) -> bool {
        match target {
            EventTarget::Meta(pid) => self.conns.is_current(pid, generation),
            EventTarget::Tab(id) => self.tabs.get(id).is_some_and(|t| t.exec.generation == generation),
            // An aux session's id is its generation; a closed one is gone.
            EventTarget::Aux(id) => id == generation && self.conns.aux_by_id_ref(id).is_some(),
            EventTarget::SessionTest(seq) => {
                seq == generation && self.session_test.as_ref().is_some_and(|t| t.seq == seq)
            }
            EventTarget::Monitor(id) => self.monitor_of(id).is_some_and(|m| m.generation == generation),
            EventTarget::Import(id) => self.import().is_some_and(|i| i.is(id, generation)),
            EventTarget::Export(job) => {
                self.tables_export().is_some_and(|j| j.id == job && j.generation() == generation && j.ended.is_none())
            }
            EventTarget::Peek(id) => self.peek_own_generation(id) == Some(generation),
        }
    }

    /// The outcome of a statement in tab `id`: kept with the tab, shown now if it is active.
    pub(in crate::app) fn tab_status(&mut self, id: TabId, m: Notice) {
        if self.tab().id == id {
            self.status = Some(m.clone());
        }
        if let Some(t) = self.tabs.get_mut(id) {
            t.status = Some(m);
        }
    }
}
