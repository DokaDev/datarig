//! Tab actions: open, switch, close with confirmation and
//! teardown, reopen, and the tab's connection. Each tab runs on one profile's connection; its
//! query session opens on its first statement.

use super::*;
use datarig_core::workspace::{self, UntrashError};

/// What a running statement, a statement waiting for its connection or an open transaction
/// would lose: the confirmation text, if any. `texts`: running, transaction, both, waiting.
/// A waiting statement next to other work (other tabs) is counted as running.
pub(super) fn at_risk(running: bool, queued: bool, tx: bool, texts: [Label; 4]) -> Option<Label> {
    match (running || queued, tx) {
        (false, false) => None,
        (true, false) if !running => Some(texts[3]),
        (true, false) => Some(texts[0]),
        (false, true) => Some(texts[1]),
        (true, true) => Some(texts[2]),
    }
}

impl App {
    /// `Ctrl+T` (also `:new` and the tab bar's `+`): a new, empty console tab. In the explorer,
    /// where its selected row is, as the row's menu opens it (its profile, database and schema:
    /// [`App::console_here`]); elsewhere (or on a row without a profile) on the active tab's
    /// profile, else (no profile there, or no tab) without a connection: a run there asks for
    /// one. With no profile at all this is how the welcome panel opens a console.
    pub(super) fn new_tab(&mut self) {
        if self.focus == Focus::Tree
            && let Some(row) = self.explorer_row()
            && self.console_here(&row)
        {
            return;
        }
        self.open_console_on(self.tab().profile, true);
    }

    /// A new, empty console tab on profile `id` after the active one, made active; `focus`:
    /// the editor gets the focus (otherwise it stays where it is).
    pub(super) fn open_console(&mut self, id: ProfileId, focus: bool) -> TabId {
        self.open_console_on(Some(id), focus)
    }

    /// [`App::open_console`] on `profile`, or without a connection (`None`).
    fn open_console_on(&mut self, profile: Option<ProfileId>, focus: bool) -> TabId {
        self.leave_tab();
        let tab = self.tabs.open(TabKind::Console, profile, Editor::new(""));
        self.sync_tab_language(tab);
        self.entered_tab();
        if focus {
            self.focus = Focus::Editor;
        }
        tab
    }

    /// Tab `tab` runs on profile `id` in `context`, a database and schema of the profile's server
    /// (the profile's defaults: `Default`), from now on: its session, running
    /// statement and transaction end (the server rolls it back), a statement waiting for the old
    /// connection is dropped; its text and results stay. Work bound to the old binding
    /// is refused.
    pub(super) fn bind_tab_in(&mut self, tab: TabId, id: ProfileId, context: datarig_core::driver::SessionContext) {
        let commit = self.leaves_commit(&[tab]);
        if self.tabs.get(tab).is_some_and(|t| t.exec.running.is_some()) {
            self.cancel_in(tab);
        }
        self.drop_queued(tab, |name| Msg::QueryQueuedDropped { name });
        // The same connection again keeps what the tab's bar shows.
        if self.tabs.get(tab).is_none_or(|t| t.profile != Some(id) || t.context != context) {
            self.filter_popup_leave(tab);
        }
        // A table tab's query waiting for its keys ends with the binding it waited in.
        if self.table_keys_cancel(tab) {
            self.tab_status(tab, Notice::new(Label::QueryCancelledRebound, Level::Warning));
        }
        let generation = self.tabs.next_generation();
        let Some(t) = self.tabs.get_mut(tab) else { return };
        if let Some(s) = t.exec.session.take() {
            s.close();
        }
        t.exec.generation = generation;
        t.exec.state = SessionState::Idle;
        // A run, a count or a fetch of more rows that ran ends here (its answer is never
        // read): said, so its announcement (or "waiting") is not the last word (one terminal
        // note per request, and per run).
        let stopped = match t.exec.running.take() {
            // An export says how it ended itself.
            // A peek's read stops: the peek says so (`App::sweep_peek`).
            Some(r) if r.export || r.apply || r.peek => None,
            Some(r) if r.estimate => Some(Label::ResultsEstimateRebound),
            Some(r) if r.count => Some(Label::ResultsCountRebound),
            Some(r) if r.fetch => Some(Label::ResultsFetchRebound),
            Some(_) => {
                t.exec.run.answered(super::runlog::StatementOutcome::Cancelled, None);
                if !matches!(t.results, Results::Rows(_)) {
                    t.results = Results::Cancelled;
                }
                t.run_ended(true);
                Some(Label::QueryCancelledRebound)
            }
            None => None,
        };
        t.exec.resuming = None;
        t.exec.want_page = None;
        t.tx_reset();
        t.exec.lost_tx = false;
        t.exec.reconnects = None;
        t.exec.tx_gone = false;
        t.exec.paging = Paging::None;
        t.exec.context = None;
        t.exec.path_per_transaction = false;
        if let Some(label) = if commit { Some(Label::TxCommitLeft) } else { stopped } {
            let note = Notice::new(label, Level::Warning);
            t.exec.run.notes.push(note.clone());
            t.status = Some(note);
        }
        // The result's session is gone, so `n` is refused from now on: its hint goes too.
        if let Some(Notice { msg: Msg::ResultsPagingClosedRerun { count, .. }, level }) = t.status.clone() {
            t.status = Some(Notice::new(Msg::ResultsPagingClosed { count }, level));
        }
        self.tabs.bind_in(tab, Some(id), context);
        self.sync_tab_language(tab);
        // A run it stopped says so on its statements now.
        self.settle_run_hints(tab);
        if self.tab().id == tab {
            self.entered_tab();
        }
    }

    /// `Space c s`: pick another connection for the active tab; with a query running or a
    /// transaction open ask first.
    pub(super) fn request_set_connection(&mut self) {
        let t = self.tab();
        let id = t.id;
        let texts = [Label::TabRebindRunning, Label::TabRebindTx, Label::TabRebindRunningTx, Label::TabRebindQueued];
        match at_risk(t.exec.running.is_some(), self.is_queued(id), t.exec.tx_at_risk(), texts) {
            None => self.open_quick(QuickPurpose::Bind { tab: id, run: None }),
            Some(text) => {
                self.pending_context = None;
                self.confirm(Label::TabRebindTitle, text, Label::TabRebindKeys, ConfirmAction::SetConnection(id));
                self.offer_tx_choices();
            }
        }
    }

    /// `Space c d`, `:use`: move the active tab to database and schema `to`
    /// (`None`: pick them). A running query, a statement waiting or an open transaction asks
    /// first (Cancel focused): the switch is a rebind, which ends them. Where the tab works
    /// already nothing happens, and nothing is asked.
    pub(super) fn request_set_context(&mut self, to: Option<datarig_core::driver::SessionContext>) {
        let t = self.tab();
        let id = t.id;
        if to.as_ref() == Some(&t.context) {
            return;
        }
        let texts = [Label::TabRebindRunning, Label::TabRebindTx, Label::TabRebindRunningTx, Label::TabRebindQueued];
        match at_risk(t.exec.running.is_some(), self.is_queued(id), t.exec.tx_at_risk(), texts) {
            None => match to {
                Some(ctx) => self.set_context(id, ctx),
                None => self.open_context_picker(id),
            },
            Some(text) => {
                self.pending_context = to.map(|c| (id, c));
                self.confirm(Label::TabContextTitle, text, Label::TabRebindKeys, ConfirmAction::SetContext(id));
                self.offer_tx_choices();
            }
        }
    }

    /// Tab `id` works in `context` of its profile from now on (a rebind); the profile connects
    /// when it is not. Nothing happens when it is there already.
    pub(super) fn set_context(&mut self, id: TabId, context: datarig_core::driver::SessionContext) {
        let Some(p) = self.tabs.get(id).and_then(|t| t.profile) else { return };
        if self.tabs.get(id).is_some_and(|t| t.context == context) {
            return;
        }
        self.bind_tab_in(id, p, context);
        if matches!(self.conns.state(p), NodeState::Disconnected | NodeState::Failed) {
            self.connect(p);
        }
    }

    /// Switch tabs with `f` (it returns whether the active tab changed).
    pub(super) fn switch_tab(&mut self, f: impl FnOnce(&mut TabManager) -> bool) {
        let before = self.tab().id;
        self.leave_tab_but_popup();
        if f(&mut self.tabs) && self.tab().id != before {
            self.filter_popup_leave(before);
            self.entered_tab();
        }
    }

    /// The active tab is about to change: close what belongs to it on screen.
    pub(super) fn leave_tab(&mut self) {
        self.filter_popup_leave(self.tab().id);
        self.leave_tab_but_popup();
    }

    /// [`App::leave_tab`] but for a popup of the tab's filter dialog, which closes only once
    /// another tab is active.
    fn leave_tab_but_popup(&mut self) {
        let t = self.tab_mut();
        t.popup = None;
        t.completion_due = None;
        let (id, save) = (t.id, t.dirty() && !t.doc.conflict && t.doc.save_due.is_some());
        self.overlays.close(OverlayKind::CellViewer);
        if save {
            self.save_tab(id);
        }
    }

    /// A tab became active: the status bar shows its last outcome (and a table tab's invisible
    /// columns not said yet), and the workspace state is written (which tabs are open, which
    /// one is active).
    pub(super) fn entered_tab(&mut self) {
        // A file tab's file is looked at: changed on disk, gone.
        if self.tab().is_file() {
            self.check_file(self.tab().id);
        }
        self.status = self.tab().status.clone();
        self.say_invisible_columns();
        self.save_workspace();
    }

    /// `:q` and `:wq`: close the active tab, or quit on the last one (vim); both ask first
    /// when something would be lost.
    pub(super) fn close_or_quit(&mut self) {
        if self.tabs.len() > 1 { self.request_close_tab() } else { self.request_quit() }
    }

    /// `Ctrl+W`: close the active tab; with a running query, an open transaction or edits
    /// that could not be written (a saved query's or a console's) ask first. A
    /// console that closes goes to the trash, where `Space t u` finds it.
    pub(super) fn request_close_tab(&mut self) {
        let id = self.tab().id;
        self.request_close(id);
    }

    /// Close tab `id` (the active one or another, from the tab list) as `Ctrl+W` closes the
    /// active one: written first, and asked first when something would be lost.
    pub(super) fn request_close(&mut self, id: TabId) {
        let Some(t) = self.tabs.get(id) else { return };
        // The tab is written first; a saved query that changed on disk asks what to do.
        if t.dirty() && !t.doc.conflict {
            self.save_tab(id);
            if self.tabs.get(id).is_some_and(|t| t.doc.conflict) {
                return;
            }
        }
        // Its results' pending changes go with it: asked about first.
        if self.ask_leave(super::edit::Leave::Close(id)) {
            return;
        }
        if self.conflicted(Some(id)) > 0 {
            let keys = Label::TabCloseKeys;
            return self.confirm(
                Label::TabCloseTitle,
                Label::TabCloseScriptConflict,
                keys,
                ConfirmAction::CloseTab(id),
            );
        }
        let Some(t) = self.tabs.get(id) else { return };
        // A file tab whose text is not in its file: save, drop or keep.
        if t.file_unsaved() {
            return self.ask_close_file(id);
        }
        if self.unsaved(Some(id)) > 0 {
            let details = self.unsaved_error(Some(id)).into_iter().collect();
            let text = if t.script().is_some() { Label::TabCloseUnsaved } else { Label::TabCloseConsoleUnsaved };
            self.confirm(Label::TabCloseTitle, text, Label::TabCloseKeys, ConfirmAction::CloseTab(id));
            if let Some(c) = self.overlays.pushed_confirm_mut() {
                c.details = details;
            }
            return;
        }
        let texts = [Label::TabCloseRunning, Label::TabCloseTx, Label::TabCloseRunningTx, Label::TabCloseQueued];
        match at_risk(t.exec.running.is_some(), self.is_queued(id), t.exec.tx_at_risk(), texts) {
            None => self.close_tab(id),
            Some(text) => {
                self.confirm(Label::TabCloseTitle, text, Label::TabCloseKeys, ConfirmAction::CloseTab(id));
                self.offer_tx_choices();
            }
        }
    }

    /// Close tab `id`: drop a statement waiting for its connection, cancel its running
    /// statement, then close its session (the server rolls back an open transaction), and keep
    /// it for `Space t u`. A console's text goes to the trash (its file leaves `consoles/`), so
    /// `Space t u` finds it after a restart too. Closing the last tab leaves the workspace
    /// empty (its empty state says how to open one).
    pub(super) fn close_tab(&mut self, id: TabId) {
        if self.tabs.get(id).is_some_and(|t| t.script().is_some() && t.dirty() && !t.doc.conflict) {
            self.save_tab(id);
        }
        let Some(t) = self.tabs.get(id) else { return };
        let (running, tx) = (t.exec.running.is_some(), t.exec.tx_at_risk());
        let undoing = self.undoing(id);
        let (file, commit) = (self.on_file(t), self.end_unknown(id));
        let console =
            (t.script().is_none() && t.is_query() && !t.is_file()).then(|| (t.doc.console_id.clone(), t.editor.text()));
        // A file tab's copy of its text not saved goes with it (its file stays as it is).
        let copy = t.is_file().then(|| t.doc.console_id.clone());
        let queued = self.take_queued(id).is_some();
        if running {
            self.cancel_in(id);
        }
        let was_active = self.tab().id == id;
        if was_active {
            self.leave_tab();
        }
        if let Some(mut closed) = self.tabs.close(id) {
            if let Some(s) = closed.exec.session.take() {
                s.close();
            }
            // A Monitor tab's connection goes with it.
            if let Some(m) = closed.doc.monitor.as_mut() {
                m.drop_connection();
            }
        }
        if let (Some(c), Some(state)) = (copy, self.state_dir()) {
            let _ = workspace::remove_unsaved(&state, &c);
        }
        // A file another open tab shows stays where it is (never made, but never trusted).
        if let (Some((c, text)), Some(state)) = (console, self.state_dir())
            && !self.tabs.iter().any(|o| o.doc.console_id == c)
        {
            self.trash_closed(&state, &c, &text);
        }
        // Another tab than the active one (the tab list's `Ctrl+D`): the active tab and the
        // status line stay; only the workspace state is written.
        if was_active {
            self.entered_tab();
        } else {
            self.save_workspace();
        }
        if self.tabs.is_empty() {
            self.focus = Focus::Tree;
        }
        if undoing && !commit {
            self.flash(Notice::new(Label::TabClosedUndoing, Level::Warning));
        } else if tx {
            let l = match (commit, file) {
                (true, _) => Label::TabClosedCommit,
                (false, true) => Label::TabClosedFileTx,
                (false, false) => Label::TabClosedTx,
            };
            self.flash(Notice::new(l, Level::Warning));
        } else if running {
            self.flash(Notice::new(Label::TabClosedQuery, Level::Warning));
        } else if queued {
            self.flash(Notice::new(Label::TabClosedQueued, Level::Warning));
        }
        if self.quitting.is_some() && !self.any_to_stop() {
            self.finish_quit();
        }
        self.refresh_tab_list();
        // An answer waiting for its transaction to end stops (said last: it matters most).
        self.end_tab_gone(id);
    }

    /// The console `id` of a tab just closed, with `text`, goes to the trash. Text nobody
    /// wrote (an empty console) is not kept; its file just goes. When the
    /// trash cannot take it the file stays (the next launch recovers it) and the user is told.
    pub(super) fn trash_closed(&mut self, state: &Path, id: &str, text: &str) {
        let result = if persist::unwritten(text) {
            workspace::remove_console(state, id).map(|()| None)
        } else {
            workspace::trash_console(state, id, text).map(|t| Some(t.name))
        };
        match result {
            Ok(trashed) => {
                if let Some(c) = self.tabs.last_closed_mut().filter(|c| c.console_id == id) {
                    c.trashed = trashed;
                }
            }
            Err(e) => {
                let error = self.io_text(&e);
                self.flash(Notice::new(Msg::TabTrashFailed { error }, Level::Warning));
            }
        }
    }

    /// `Space t u`: bring the most recently closed tab back (no session until it runs).
    /// A saved query comes back with its file's text (the tab it is open in, if it was opened
    /// again meanwhile); one whose file is gone comes back as a console with the closed text.
    /// Once the tabs closed in this run are used up, the newest console in the trash comes
    /// back (from earlier runs too); a trashed file that cannot be read is skipped (and said
    /// so) for the next one, and stays in the trash.
    pub(super) fn reopen_tab(&mut self) {
        let Some(c) = self.tabs.take_closed() else {
            let newest = self.state_dir().map(|s| workspace::list_trash(&s));
            return match newest {
                Some(Ok(list)) if !list.is_empty() => self.untrash_newest(&list),
                Some(Err(e)) => {
                    let error = self.io_text(&e);
                    self.flash(Notice::new(Msg::TabTrashUnreadable { error }, Level::Error));
                }
                _ => self.flash(Notice::new(Label::TabReopenNone, Level::Info)),
            };
        };
        self.bring_back(c);
    }

    /// Closed tab `serial` (the tab list's pick) comes back as `Space t u` brings the newest.
    pub(super) fn reopen_closed(&mut self, serial: u64) {
        if let Some(c) = self.tabs.take_closed_serial(serial) {
            self.bring_back(c);
        }
    }

    /// Closed tab `c`, taken off the list, comes back and becomes active.
    fn bring_back(&mut self, mut c: tabs::ClosedTab) {
        // A file tab: its file, read again (its tab, if open).
        if let Some(path) = c.file.take() {
            return self.open_file(path);
        }
        let mut written = false;
        if let (Some(name), Some(state)) = (c.trashed.clone(), self.state_dir()) {
            // Its file comes back out of the trash (under a new id); the text is the same.
            match workspace::untrash(&state, &name) {
                Ok((id, text)) => {
                    c.console_id = id;
                    c.text = text;
                    written = true;
                }
                Err(UntrashError::Unreadable(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    let msg = self.untrash_error(&e);
                    self.flash(Notice::new(msg, Level::Warning));
                }
            }
        }
        if let Some(path) = c.script.clone() {
            if let Some(t) = self.tabs.find_script(&path) {
                self.switch_tab(|m| m.position(t).is_some_and(|i| m.activate(i)));
                self.focus = Focus::Editor;
                return;
            }
            // Another datarig may have given it another connection: that is said below.
            if let Some(store) = self.scripts.as_mut() {
                store.reload();
            }
            match self.scripts.as_ref().map(|s| s.read(&path)) {
                Some(Ok(f)) => {
                    let text = f.text;
                    c.text = text.clone();
                    self.leave_tab();
                    let id = self.tabs.reopen_closed(c);
                    self.sync_tab_language(id);
                    if let Some(t) = self.tabs.get_mut(id) {
                        t.kind = TabKind::Script;
                        t.doc.saved = text;
                        t.doc.written = true;
                        t.doc.seen = Some(f.seen);
                        t.doc.format = f.format;
                    }
                    self.sync_restored(id);
                    self.entered_tab();
                    self.focus = Focus::Editor;
                    return;
                }
                _ => {
                    c.script = None;
                    c.kind = TabKind::Console;
                    let name = path.clone();
                    self.flash(Notice::new(Msg::ScriptsReopenedAsConsole { name }, Level::Warning));
                }
            }
        }
        self.leave_tab();
        let id = self.tabs.reopen_closed(c);
        self.sync_tab_language(id);
        if let Some(t) = self.tabs.get_mut(id).filter(|_| written) {
            t.doc.saved = t.editor.text();
            t.doc.written = true;
        }
        self.entered_tab();
        self.focus = Focus::Editor;
    }

    /// `Space t u` past this run's closed tabs: the newest file of the trash (`list`, newest
    /// first) that can be read comes back; the ones before it that cannot be read are
    /// skipped, and said so.
    fn untrash_newest(&mut self, list: &[workspace::Trashed]) {
        let mut skipped: Option<(u64, std::io::Error)> = None;
        for t in list {
            match self.take_from_trash(&t.name) {
                Ok(()) => break,
                Err(UntrashError::Unreadable(e)) => {
                    skipped = Some(skipped.map_or((1, e), |(n, first)| (n + 1, first)));
                }
                Err(e) => {
                    let msg = self.untrash_error(&e);
                    return self.flash(Notice::new(msg, Level::Error));
                }
            }
        }
        if let Some((count, e)) = skipped {
            let error = self.io_text(&e);
            self.flash(Notice::new(Msg::TabTrashFilesSkipped { count, error }, Level::Warning));
        }
    }

    /// Bring trashed console `name` back as a new tab (`:recover`).
    pub(super) fn untrash(&mut self, name: &str) {
        if let Err(e) = self.take_from_trash(name) {
            let msg = self.untrash_error(&e);
            self.flash(Notice::new(msg, Level::Error));
        }
    }

    /// Trashed console `name` as a new tab.
    fn take_from_trash(&mut self, name: &str) -> Result<(), UntrashError> {
        let Some(state) = self.state_dir() else { return Ok(()) };
        let (id, text) = workspace::untrash(&state, name)?;
        // Closed in this run: it comes back under its own number when that is free, as
        // `Space t u` brings it.
        let no = self.tabs.closed().find(|c| c.trashed.as_deref() == Some(name)).map(|c| c.console_no);
        self.tabs.forget_trashed(name);
        self.leave_tab();
        let tab = self.tabs.open(TabKind::Console, None, Editor::new(&text));
        self.sync_tab_language(tab);
        let taken = |n: u32| self.tabs.iter().any(|t| t.id != tab && t.doc.console_no == n);
        if let Some(n) = no.filter(|n| *n != 0 && !taken(*n))
            && let Some(t) = self.tabs.get_mut(tab)
        {
            t.doc.console_no = n;
        }
        if let Some(t) = self.tabs.get_mut(tab) {
            t.doc.console_id = id;
            t.doc.saved = text;
            t.doc.written = true;
        }
        self.entered_tab();
        self.focus = Focus::Editor;
        Ok(())
    }

    /// Why a trashed console did not come back, in words.
    fn untrash_error(&self, e: &UntrashError) -> Msg {
        match e {
            UntrashError::Unreadable(e) => Msg::TabUntrashUnreadable { error: self.io_text(e) },
            UntrashError::Io(e) => Msg::TabUntrashFailed { error: self.io_text(e) },
        }
    }

    /// A question is about to open: the completion popup, the command line and the which-key
    /// popup close, and a key sequence half typed is dropped (the question takes the keys). Not
    /// for one that opens by itself ([`App::by_itself`]) and has to wait: it waits behind what
    /// the user types.
    pub(super) fn make_way_for_question(&mut self) {
        if self.overlays.in_background() && !self.may_open_by_itself(false) {
            return;
        }
        self.tab_mut().popup = None;
        self.overlays.close(OverlayKind::Commands);
        self.overlays.close(OverlayKind::WhichKey);
        self.key_state.clear();
    }

    /// Ask a yes/no question.
    pub(super) fn confirm(&mut self, title: Label, text: Label, keys: Label, action: ConfirmAction) {
        self.make_way_for_question();
        self.overlays.push(Overlay::Confirm(Confirm {
            title,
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
}
