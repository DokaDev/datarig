//! The status line and the flashes and texts it shows.

use super::*;

/// A notice that waits for the one shown ([`App::flash_lost`]) to have its time.
#[derive(Clone, PartialEq)]
pub(super) struct Waiting {
    notice: Notice,
    /// Its shorter forms, longest first.
    shorter: Vec<Msg>,
    /// It is a loss too: it stays its time.
    stays: bool,
}

impl App {
    /// `:message`: the last message the status bar showed ([`App::last_status`]), whole, in a
    /// view that wraps it by words (`j`/`k` scroll, `Esc` closes); without one, a line says so.
    pub(super) fn open_status_message(&mut self) {
        use super::overlay::{SessionLine, SessionView, Tone};
        let Some(text) = self.last_status.clone() else {
            return self.flash(Notice::new(Label::StatusNoMessage, Level::Info));
        };
        let v = SessionView {
            title: self.i18n.label(Label::StatusMessageTitle),
            head: Vec::new(),
            lines: vec![SessionLine::Text(text, Tone::Strong)],
            foot: SessionLine::Text(String::new(), Tone::Muted),
            scroll: 0,
            max_scroll: 0,
            buttons: Default::default(),
        };
        self.overlays.close(OverlayKind::Commands);
        self.overlays.push(Overlay::SessionView(v));
    }

    /// Message for the status bar: transient > running > last status.
    /// The shorter forms of the notice the status line shows, longest first (none while it
    /// shows something else, or a notice flashed without them).
    pub fn status_shorter(&self) -> Vec<String> {
        match (&self.transient, &self.transient_shorter) {
            (Some((n, _)), Some((of, forms))) if !self.tab_grabbed() && n.msg == *of => {
                forms.iter().map(|m| self.i18n.msg(m).to_string()).collect()
            }
            // The explorer's export's line, in short.
            (None, _) if self.tab().exec.running.is_none() => {
                let line = self.import_status_line().or_else(|| self.tables_status_line());
                line.map(|(_, short)| vec![short]).unwrap_or_default()
            }
            // How much came of a stopped result, and the key that closes the connection.
            (None, _) => match self.tab().exec.running {
                Some(r) if r.cancelling.is_some() && !r.refused && !r.stopping => {
                    if let Some(since) = r.undoing {
                        let elapsed = self.now().saturating_duration_since(since);
                        let key = self.key_for(Action::CancelQuery, Ctx::Nav);
                        return vec![self.i18n.msg(&Msg::QueryCancellingUndoesShort { elapsed, key }).to_string()];
                    }
                    let Some(bytes) = r.draining else { return Vec::new() };
                    let size = crate::text::human_bytes(bytes);
                    let key = self.key_for(Action::CancelQuery, Ctx::Nav);
                    let short = self.i18n.msg(&Msg::QueryCancellingDrainsShort { size: size.clone(), key });
                    vec![short.to_string(), self.i18n.msg(&Msg::QueryCancellingDrainsSize { size }).to_string()]
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    pub fn status_line(&mut self) -> Option<(Localized, Level, bool)> {
        // A tab moved by keys: how (no timer: it stays while the move does).
        if self.tab_grabbed() {
            return Some((self.i18n.label(Label::StatusTabMove), Level::Info, false));
        }
        if let Some((_, at)) = &self.transient
            && at.elapsed() >= TRANSIENT
        {
            self.transient = None;
        }
        // What a copied status said is over.
        if let (Some((n, _)), Some(query)) = (&self.transient, self.transient_copy)
            && (self.status.as_ref() != Some(n) || self.query_seq != query)
        {
            self.transient = None;
        }
        // The status got something that matters more than the notice over it: that is shown now.
        if let (Some((n, _)), Some(s)) = (&self.transient, &self.status)
            && s.level.outranks(n.level)
            && self.transient_over.as_ref() != Some(s)
        {
            let s = s.clone();
            self.drop_waiting_answers();
            self.show_notice(s, Vec::new());
            self.transient_copy = Some(self.query_seq);
        }
        if self.transient.is_none()
            && let Some(w) = self.transient_next.pop_front()
        {
            self.show_notice(w.notice, w.shorter);
            self.transient_stays = w.stays;
        }
        if let Some((m, _)) = &self.transient {
            let shown = m.render(&self.i18n);
            // A notice fades: `:message` shows it whole after.
            self.last_status = Some(shown.to_string());
            return Some((shown, m.level, false));
        }
        // An Apply waits for the counts of its rows.
        if let Some(text) = self.apply_wait_text() {
            return Some((Localized::verbatim(text), Level::Info, true));
        }
        // Why the cell editor did not take its text, or why the value it opened with is not
        // valid, while it is open.
        let refused = (!self.tabs.is_empty()).then(|| self.tab().cell_edit.as_ref()).flatten();
        if let Some(e) = refused
            && let Some(reason) = e.error.clone()
        {
            let msg = if e.invalid { Msg::EditNotValid { reason } } else { Msg::EditRefused { reason } };
            return Some((self.i18n.msg(&msg), Level::Info, false));
        }
        // An answer waits for transactions to end (whichever tab is shown).
        if let Some(m) = self.end_pending_status() {
            return Some((m, Level::Info, true));
        }
        if let Some(r) = &self.tab().exec.running {
            let log = &self.tab().exec.run;
            let step = log.running().filter(|_| log.several() && !r.fetch);
            let text = if r.refused {
                self.i18n.label(Label::QueryCancelRefusedRunsOn)
            } else if r.stopping {
                self.i18n.label(Label::QueryCancellingServer)
            } else if let Some(since) = r.undoing {
                let elapsed = self.now().saturating_duration_since(since);
                match r.cancelling {
                    Some(_) => {
                        let key = self.key_for(Action::CancelQuery, Ctx::Nav);
                        self.i18n.msg(&Msg::QueryCancellingUndoes { elapsed, key })
                    }
                    None => self.i18n.msg(&Msg::QueryUndoesMeasured { elapsed }),
                }
            } else if let Some(bytes) = r.draining {
                let size = crate::text::human_bytes(bytes);
                match r.cancelling {
                    Some(_) => {
                        let key = self.key_for(Action::CancelQuery, Ctx::Nav);
                        self.i18n.msg(&Msg::QueryCancellingDrains { size, key })
                    }
                    None => self.i18n.msg(&Msg::QueryDrains { size }),
                }
            } else if r.cancelling.is_some() {
                self.i18n.label(Label::QueryCancelling)
            } else if r.apply {
                self.i18n.label(Label::EditApplying)
            } else if r.export {
                let id = self.tab().id;
                self.export_progress(id).map_or_else(|| self.i18n.label(Label::ExportRunning), |m| self.i18n.msg(&m))
            } else if r.peek {
                self.i18n.label(Label::PeekReading)
            } else if r.estimate {
                self.i18n.label(Label::ResultsTitleEstimating)
            } else if r.count {
                self.i18n.label(Label::ResultsTitleCounting)
            } else if r.fetch {
                self.i18n.label(Label::QueryFetching)
            } else if let Some(count) = log
                .statements
                .last()
                .filter(|_| self.tab().exec.uncommitted == Some(crate::app::tabs::Uncommitted::Write))
                .map(|s| s.read)
            {
                let elapsed = self.now().saturating_duration_since(r.started);
                self.i18n.msg(&Msg::QueryRunningWrite { count, elapsed })
            } else if let Some(i) = step {
                let (step, total) = ((i + 1).to_string(), log.len().to_string());
                let elapsed = self.now().saturating_duration_since(r.started);
                self.i18n.msg(&Msg::QueryRunningStep { step, total, elapsed })
            } else {
                self.i18n.msg(&Msg::QueryRunning { elapsed: self.now().saturating_duration_since(r.started) })
            };
            return Some((text, if r.cancelling.is_some() { Level::Warning } else { Level::Info }, true));
        }
        // The monitor sent a cancel or an end the server has not answered yet.
        if let Some(m) = self.monitor_action_waits() {
            return Some((self.i18n.msg(&m), Level::Info, true));
        }
        // An import, or the explorer's export, runs: which table, how far.
        if let Some((text, _)) = self.import_status_line().or_else(|| self.tables_status_line()) {
            return Some((text, Level::Info, true));
        }
        // A file tab whose text is not in its file says so, over an outcome that is only
        // information (a warning or an error keeps its place).
        let pressing = self.status.as_ref().is_some_and(|m| matches!(m.level, Level::Warning | Level::Error));
        if !pressing && self.tab().file_unsaved() {
            return Some((self.i18n.label(Label::FilesUnsaved), Level::Warning, false));
        }
        self.status.as_ref().map(|m| (m.render(&self.i18n), m.level, false))
    }

    /// Text of the test-connection state (the profile form's footer).
    pub fn test_status(&self) -> Option<(Localized, Level)> {
        // The form's line says that its save waits for the keychain.
        if self.overlays.form().is_some_and(|f| f.saving) {
            return Some((self.i18n.label(Label::FormSavingKeychain), Level::Info));
        }
        let t = self.conn_test.as_ref()?;
        let m = test_msg(&self.i18n, t);
        Some((m.render(&self.i18n), m.level))
    }

    /// The profile form's test lines through a tunnel: one line per stage,
    /// the SSH hop (its host key, the login and its time) then the database (its result and
    /// time); the stage that failed says why, and one that did not run says so. `None` without a
    /// tunnel (the one line of [`App::test_status`]) or while a save waits.
    pub fn test_lines(&self) -> Option<Vec<(Localized, Level)>> {
        if self.overlays.form().is_some_and(|f| f.saving) {
            return None;
        }
        let t = self.conn_test.as_ref()?;
        let tt = t.tunnel.as_ref()?;
        let host = tt.host.clone();
        let line = |m: Msg, level: Level| (self.i18n.msg(&m), level);
        let whole = || {
            let m = test_msg(&self.i18n, t);
            (m.render(&self.i18n), m.level)
        };
        let ssh = match (&t.state, tt.opened, &tt.failure) {
            (_, Some(elapsed), _) => match &tt.how {
                Some(how) => {
                    let (host_key, login) = self.opened_texts(how, &tt.settings);
                    line(Msg::TestLineSshOpened { host, host_key, login, elapsed }, Level::Success)
                }
                None => line(Msg::TestLineSshOk { host, elapsed }, Level::Success),
            },
            (TestState::Running, None, _) => {
                let stage = self
                    .i18n
                    .label(tunnel::stage_label(tt.stage.unwrap_or(datarig_ssh::tunnel::Stage::Connecting)))
                    .to_string();
                line(Msg::TestLineSshRunning { host, stage, elapsed: t.started.elapsed() }, Level::Info)
            }
            (_, None, Some(failure)) => (Localized::verbatim(failure.clone()), Level::Error),
            // Timed out, cancelled, or a source failed before the tunnel opened.
            (_, None, None) => whole(),
        };
        if t.probe {
            let probe = match (&t.state, tt.opened) {
                (TestState::Running, None) => line(Label::TestLineProbeWaiting.into(), Level::Info),
                (_, None) => line(Label::TestLineProbeNotRun.into(), Level::Warning),
                (TestState::Running, Some(_)) => line(Label::TestLineProbeRunning.into(), Level::Info),
                (TestState::Reached(v), Some(_)) if v.is_empty() => {
                    line(Label::TestLineProbeNone.into(), Level::Success)
                }
                (TestState::Reached(v), Some(_)) => match reached_failures(v) {
                    None => line(Msg::TestLineProbeOk { targets: reached_targets(v) }, Level::Success),
                    Some(error) => line(Msg::TestLineProbeFailed { error }, Level::Error),
                },
                (_, Some(_)) => whole(),
            };
            return Some(vec![ssh, probe]);
        }
        let db = match (&t.state, tt.opened) {
            (TestState::Running, None) => line(Label::TestLineDbWaiting.into(), Level::Info),
            (_, None) => line(Label::TestLineDbNotRun.into(), Level::Warning),
            (TestState::Running, Some(_)) => line(Label::TestLineDbRunning.into(), Level::Info),
            (TestState::Ok(info), Some(_)) => {
                line(Msg::TestLineDbOk { version: info.server_version.clone(), latency: info.latency }, Level::Success)
            }
            (TestState::Failed(error), Some(_)) => line(Msg::TestLineDbFailed { error: error.clone() }, Level::Error),
            (_, Some(_)) => whole(),
        };
        Some(vec![ssh, db])
    }

    /// The host key and login parts of a test's SSH line.
    fn opened_texts(
        &self,
        how: &datarig_ssh::tunnel::Opened,
        settings: &datarig_core::profile::ssh::SshSettings,
    ) -> (String, String) {
        use datarig_ssh::tunnel::Method;
        // The key's type as `ssh-keygen -l` names it (the line has little room).
        let algorithm = match how.host_key.as_str() {
            "ssh-ed25519" => "ED25519".to_string(),
            a if a.starts_with("ecdsa-sha2-") => "ECDSA".to_string(),
            "ssh-rsa" | "rsa-sha2-256" | "rsa-sha2-512" => "RSA".to_string(),
            a => a.to_string(),
        };
        let host_key = match how.trusted_now {
            true => Msg::TestHostKeyTrusted { algorithm },
            false => Msg::TestHostKeyKnown { algorithm },
        };
        let key = how.key.clone().unwrap_or_default();
        let login = match how.method {
            Method::Key => {
                // The file's name: the SSH section shows its path.
                let file = settings.key_file.as_deref().unwrap_or_default();
                let name = Path::new(file).file_name().map_or(file.into(), |n| n.to_string_lossy());
                self.i18n.msg(&Msg::TestLoginKey { file: name.into_owned(), key }).to_string()
            }
            Method::Agent => self.i18n.msg(&Msg::TestLoginAgent { key }).to_string(),
            Method::Password => self.i18n.label(Label::TestLoginPassword).to_string(),
            Method::KeyboardInteractive => self.i18n.label(Label::TestLoginAnswers).to_string(),
        };
        (self.i18n.msg(&host_key).to_string(), login)
    }

    /// Say `m` in the status bar for a moment: the answer to a key takes the place of the one before.
    pub(super) fn flash(&mut self, m: Notice) {
        self.flash_shorter(m, Vec::new());
    }

    /// [`App::flash`] `m`, with forms of it for a status bar too narrow for it, longest first.
    pub(super) fn flash_shorter(&mut self, m: Notice, shorter: Vec<Msg>) {
        self.drop_waiting_answers();
        if self.loss_shown().is_some_and(|n| *n != m) || !self.transient_next.is_empty() {
            self.say_after(Waiting { notice: m, shorter, stays: false });
        } else {
            self.show_notice(m, shorter);
        }
    }

    /// [`App::flash`] `m`, that something of the user's is gone: it stays its time, and the answer to a
    /// key comes after it.
    pub(super) fn flash_lost(&mut self, m: Notice) {
        self.drop_waiting_answers();
        if self.loss_shown().is_some_and(|n| *n != m) {
            return self.say_after(Waiting { notice: m, shorter: Vec::new(), stays: true });
        }
        self.show_notice(m, Vec::new());
        self.transient_stays = true;
    }

    /// The notice of [`App::flash_lost`] that is shown and has not had its time.
    fn loss_shown(&self) -> Option<&Notice> {
        let (n, at) = self.transient.as_ref().filter(|_| self.transient_stays)?;
        (at.elapsed() < TRANSIENT).then_some(n)
    }

    /// `w` comes after all that waits; the same said before is not shown twice.
    fn say_after(&mut self, w: Waiting) {
        self.transient_next.retain(|o| o.notice != w.notice);
        self.transient_next.push_back(w);
    }

    /// Something newer was said: what waits goes, but never a warning or an error, which nobody has
    /// seen yet.
    fn drop_waiting_answers(&mut self) {
        self.transient_next.retain(|w| w.notice.level.outranks(Level::Info));
    }

    /// What was said before is over, as something else is to be read now. A loss that has not had its
    /// time, and the warnings and errors that wait, are still shown.
    pub(super) fn unflash_said(&mut self) {
        if self.loss_shown().is_none() {
            self.transient = None;
        }
        self.drop_waiting_answers();
    }

    /// As [`App::unflash_said`], and what is still to be shown is taken out, so that
    /// [`App::last_said`] is only what is said from now on: [`App::put_back`] it after.
    pub(super) fn set_aside(&mut self) -> VecDeque<Waiting> {
        self.unflash_said();
        let mut kept = std::mem::take(&mut self.transient_next);
        if let Some((notice, _)) = self.transient.take() {
            kept.push_front(Waiting { notice, shorter: Vec::new(), stays: true });
        }
        kept
    }

    /// What [`App::set_aside`] took comes next, before what was said since and waits.
    pub(super) fn put_back(&mut self, mut kept: VecDeque<Waiting>) {
        kept.append(&mut self.transient_next);
        self.transient_next = kept;
    }

    /// The notice said last, shown or still to come.
    pub(super) fn last_said(&self) -> Option<&Notice> {
        self.transient_next.back().map(|w| &w.notice).or_else(|| self.transient.as_ref().map(|(n, _)| n))
    }

    fn show_notice(&mut self, m: Notice, mut shorter: Vec<Msg>) {
        // Said from many places, and it names keys that a narrow bar would cut.
        if let Msg::EditConnectionChangedPending { key, copy } | Msg::EditConnectionLostPending { key, copy } = &m.msg {
            shorter = vec![Msg::EditConnectionChangedPendingShort { key: key.clone(), copy: copy.clone() }];
        }
        if let Msg::EditConnectionLostNotCounted { .. } | Msg::EditConnectionLostNotFinal { .. } = &m.msg {
            shorter = vec![Label::EditAskLost.into()];
        }
        if m.msg == Label::EditConnectionLostUnknown.into() {
            shorter = vec![Label::EditAskLostUnknown.into()];
        }
        self.transient_shorter = (!shorter.is_empty()).then(|| (m.msg.clone(), shorter));
        self.transient_over = self.status.clone();
        self.transient_stays = false;
        self.transient_copy = None;
        self.transient = Some((m, Instant::now()));
    }

    /// What a notice said is over: one that `over` names is taken back, shown or still to come.
    pub(super) fn unflash(&mut self, over: impl Fn(&Notice) -> bool) {
        self.transient.take_if(|(n, _)| over(n));
        self.transient_next.retain(|w| !over(&w.notice));
    }

    /// Show `m` in the status bar, unless the active tab's own warning is there and `m` is less
    /// severe: then the warning stays (it says what happened to that tab's work, e.g. a queued
    /// statement that was dropped) and `m` only flashes for a moment.
    pub(super) fn show_status(&mut self, m: Notice) {
        let held = |n: &Notice| n.level as u8 >= Level::Warning as u8 && n.level as u8 > m.level as u8;
        let tab_warning = self.tab().status.as_ref().filter(|t| held(t));
        let keep = match (tab_warning, &self.status) {
            (Some(t), Some(s)) => t.msg == s.msg,
            _ => false,
        };
        if keep {
            self.flash(m);
        } else {
            self.status = Some(m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(text: &str, level: Level) -> Notice {
        Notice::new(Msg::EditPasteRefused { reason: text.into() }, level)
    }

    /// The bar at each turn until nothing is said any more.
    fn turns(app: &mut App) -> Vec<String> {
        let mut all = Vec::new();
        while let Some((text, ..)) = app.status_line() {
            if app.transient.is_none() {
                break;
            }
            assert_eq!(app.last_status.as_deref(), Some(&*text));
            let Some((Notice { msg: Msg::EditPasteRefused { reason }, .. }, _)) = &app.transient else {
                panic!("{text}")
            };
            all.push(reason.clone());
            app.transient.as_mut().unwrap().1 -= TRANSIENT;
        }
        all
    }

    /// Only an answer that says nothing went wrong gives way to the next one.
    #[test]
    fn what_waits_is_shown_in_order_and_no_failure_is_dropped() {
        let mut app = App::new(&Config::default(), None, Lang::En);
        app.flash_lost(notice("lost", Level::Error));
        app.flash(notice("hint", Level::Info));
        app.flash(notice("failed", Level::Error));
        app.flash(notice("saved", Level::Success));
        app.flash(notice("careful", Level::Warning));
        app.flash_lost(notice("lost too", Level::Error));
        app.flash(notice("failed", Level::Error));
        app.flash(notice("last", Level::Info));
        assert_eq!(turns(&mut app), ["lost", "careful", "lost too", "failed", "last"]);
    }

    /// The time of the loss is over, and the bar was not drawn since: what waits still comes first.
    #[test]
    fn a_failure_that_waits_comes_before_the_answer_to_the_next_key() {
        let mut app = App::new(&Config::default(), None, Lang::En);
        app.flash_lost(notice("lost", Level::Error));
        app.flash(notice("failed", Level::Error));
        app.transient.as_mut().unwrap().1 -= TRANSIENT;
        app.flash(notice("hint", Level::Info));
        assert_eq!(turns(&mut app), ["failed", "hint"]);
    }

    /// Something else is to be read now: the answers go, a loss and the failures stay.
    #[test]
    fn what_is_over_is_never_a_loss_or_a_failure_that_waits() {
        let mut app = App::new(&Config::default(), None, Lang::En);
        app.flash(notice("hint", Level::Info));
        app.unflash_said();
        assert!(turns(&mut app).is_empty());
        app.flash_lost(notice("lost", Level::Error));
        app.flash(notice("failed", Level::Error));
        app.flash(notice("hint", Level::Info));
        app.unflash_said();
        let kept = app.set_aside();
        assert!(app.last_said().is_none());
        app.flash(notice("run", Level::Info));
        assert_eq!(app.last_said(), Some(&notice("run", Level::Info)));
        app.put_back(kept);
        assert_eq!(turns(&mut app), ["run", "lost", "failed"]);
    }
}
