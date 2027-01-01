//! The config file is looked at right before anything is asked, run or sent for a connection: another
//! program may have made a rule stricter since this window read it ([`datarig_core::config::look`]).
//!
//! Every session waits for that at the last door ([`App::open_session_as`]). A connect looks before too,
//! as it may ask for a password or run a command first, and once more before its tunnel opens, as the
//! user may have taken long to answer. So do the tests. A cancel is never held up.
//!
//! Without a file of its own (a config that cannot be saved) there is nothing to look at.

use super::*;
use datarig_core::config::look::{Ask, Known, Looker, Reader, Refused, Reply};
use datarig_core::config::now::{Change, Password, PasswordNow};
use datarig_core::config::take::Offer;
use datarig_core::fault::FaultKind;
use datarig_core::profile::tunnel::TunnelPreset;
use futures::future::BoxFuture;

/// What an attempt goes on with after the look.
#[derive(Clone)]
pub(super) enum Step {
    /// The password, by its source; the one that the connection had before it was idle.
    Password(Option<String>),
    /// The tunnel, for the profile with its password.
    Tunnel(Box<ConnectionConfig>),
    /// The settings of the file, which the user was shown and said yes to: taken over if it still says
    /// the same.
    Take(Box<Offer>),
}

pub(super) type Looking = BoxFuture<'static, Reply>;

/// The app's look at the file.
pub(super) enum Look {
    /// Nothing to look at.
    None,
    /// Headless: answered.
    Done(Reply),
    /// To be waited for on a task.
    Wait(Looking),
}

/// The file has a password that is surely not the one of this window.
fn another(p: &Password) -> bool {
    p.clear && matches!(p.is, PasswordNow::Another | PasswordNow::New)
}

pub(super) fn known(base: &config::Base) -> Known {
    let known = Known::default();
    keep(&mut known.hold(), base);
    known
}

/// `held` has what `base` knows from now on.
pub(super) fn keep(held: &mut Arc<Option<String>>, base: &config::Base) {
    if held.as_deref() != base.known() {
        *held = Arc::new(base.known().map(str::to_string));
    }
}

impl App {
    /// The thread that looks starts with the event loop.
    pub(super) fn start_looking(&mut self) {
        let Some(path) = self.config_path.clone() else { return };
        match Looker::start(path, self.config_known.clone()) {
            Ok(l) => self.config_looker = Some(l),
            // Every look is then refused: said there, and here in the log.
            Err(e) => {
                self.fault_text(
                    "config.look",
                    &datarig_core::fault::Fault::new(FaultKind::Io(e.kind()), e.to_string()),
                );
            }
        }
    }

    /// A look at the file for connection `c`, which opens by the rules of this window. `form`: it is one
    /// of a form, so only what it names elsewhere in the file counts.
    /// `offer`: when the file says something else, whether it can be taken over is asked for as well.
    pub(super) fn look(&self, c: &ConnectionConfig, form: bool, offer: bool) -> Look {
        let Some(path) = self.config_path.as_ref() else { return Look::None };
        let ask = Ask {
            connection: c.clone(),
            policies: self.policies.clone(),
            tunnels: self.presets.clone(),
            sessions: self.session_presets.clone(),
            lock_wait: self.prefs.lock_wait,
            idle_disconnect: self.prefs.idle_disconnect,
            form,
            offer,
        };
        match (&self.tx, self.config_looker.clone()) {
            (None, _) => {
                let mut answers = Reader::new(path.clone(), self.config_known.clone()).answer(&[&ask]);
                Look::Done(answers.pop().unwrap_or(Refused::NoAnswer.into()))
            }
            (Some(_), Some(looker)) => Look::Wait(Box::pin(async move { looker.look(ask).await })),
            (Some(_), None) => Look::Done(Refused::NoAnswer.into()),
        }
    }

    /// The look right before a login with connection `c`, for every session and test: the one place that lets
    /// a password out. With another one in the file, the one that is here opens nothing more, but while the
    /// connection stands, or where a connect found that it cannot ask ([`Self::on_looked`]). A session of a tab
    /// that is left, a dialog or a job that wants one is no connection that stands.
    pub(super) fn look_at_the_door(&self, c: &ConnectionConfig, form: bool) -> Look {
        let conn = self.conns.get(c.id);
        let connected = conn.is_some_and(|c| c.connected);
        let goes_on = conn.and_then(|c| c.goes_on.clone());
        let judge = move |mut reply: Reply| {
            let refuse = |p: &Password| another(p) && !connected && goes_on.as_ref() != Some(p);
            if reply.answer.is_ok() && reply.password.as_ref().is_some_and(refuse) {
                reply = Refused::Password.into();
            }
            reply
        };
        match self.look(c, form, false) {
            Look::None => Look::None,
            Look::Done(reply) => Look::Done(judge(reply)),
            Look::Wait(answer) => {
                let (tx, profile) = (self.tx.clone(), c.id);
                Look::Wait(Box::pin(async move {
                    let mut reply = judge(answer.await);
                    if let (Ok(_), Some(password), Some(tx)) = (&reply.answer, reply.password.take(), tx) {
                        let _ = tx.send(AppEvent::ConfigPassword { profile, password });
                    }
                    reply
                }))
            }
        }
    }

    /// The attempt of profile `id` goes on with `step` when the file allows it.
    pub(super) fn look_then(&mut self, conn: &ConnectionConfig, step: Step) {
        let id = conn.id;
        let started = self.now();
        // Asked for by the user, and not by an event.
        let user = !self.overlays.in_background();
        match self.look(conn, false, true) {
            Look::None => self.go_on(id, step),
            Look::Done(answer) => {
                self.conns.entry(id).looking = Some((step, user));
                self.on_looked(id, answer);
            }
            Look::Wait(answer) => {
                let c = self.conns.entry(id);
                c.looking = Some((step, user));
                c.connecting.get_or_insert_with(|| Connecting {
                    name: conn.name.clone(),
                    started,
                    had_password: true,
                    keychain: false,
                    tunnel: None,
                });
                let (generation, Some(tx)) = (c.generation, self.tx.clone()) else { return };
                tokio::spawn(async move {
                    let reply = answer.await;
                    let _ = tx.send(AppEvent::Looked { profile: id, generation, reply });
                });
            }
        }
    }

    /// The look for the current attempt of profile `id` answered.
    pub(super) fn on_looked(&mut self, id: ProfileId, Reply { answer, password, offer }: Reply) {
        let Some((step, user)) = self.conns.get_mut(id).and_then(|c| c.looking.take()) else { return };
        if let (Step::Take(shown), Some(now)) = (&step, &offer)
            && shown == now
        {
            return self.as_the_user(user, |app| app.take_over(id, now));
        }
        // Another password alone is asked about where it can be taken over. Else it opens with the one that is
        // here: the server and the rules are the same.
        let asks = offer.as_ref().is_some_and(|o| self.could_take(id, o));
        let name = self.profile(id).map(|p| p.name.clone()).unwrap_or_default();
        let m = match answer {
            Err(refused) => self.not_opened_notice(&name, &refused),
            Ok(_) if asks => {
                let reason = self.i18n.label(Label::ConfigNowPassword).to_string();
                Notice::new(Msg::ConfigNowRefused { name, reason }, Level::Error)
            }
            // The yes was to another password than the one that is here.
            Ok(_) if matches!(step, Step::Take(_)) && password.is_some() => {
                Notice::new(Label::ConfigTakeMoved, Level::Warning)
            }
            // Sessions of it are still there: only the user's own disconnect makes room for the question.
            Ok(_) if self.open_on(id) && password.as_ref().is_some_and(another) => {
                self.not_opened_notice(&name, &Refused::Password)
            }
            Ok(change) => {
                if let Some(change) = change {
                    self.say_looser(id, &change);
                }
                if let Some(password) = password {
                    self.conns.entry(id).goes_on = Some(password.clone());
                    self.say_password(id, password);
                }
                return self.as_the_user(user, |app| app.go_on(id, step));
            }
        };
        let c = self.conns.entry(id);
        let wanted = (c.console, c.expand_on_connect);
        self.close_tunnel_for_attempt(id);
        self.attempt_failed(id, m.clone());
        self.status = Some(m.clone());
        // Over what a reconnect just said of the disconnect.
        self.flash(m.clone());
        if let Some(offer) = offer {
            self.offer_file(id, offer, wanted, &m);
        }
    }

    /// `f` for an attempt that the `user` began: what it opens, such as the prompt for the password, opens
    /// as if there had been no look, so the user may type at once. Not over what was opened meanwhile.
    fn as_the_user(&mut self, user: bool, f: impl FnOnce(&mut Self)) {
        let user = user && self.may_open_by_itself(false);
        let was = self.overlays.set_background(!user && self.overlays.in_background());
        f(self);
        self.overlays.set_background(was);
    }

    fn go_on(&mut self, id: ProfileId, step: Step) {
        let Some(conn) = self.profile(id).cloned() else { return };
        match step {
            Step::Password(known) => {
                // What it waits for now says so itself.
                self.conns.entry(id).connecting = None;
                self.connect_with_source(conn, known);
            }
            Step::Tunnel(cfg) => self.open_tunnel(&conn, *cfg),
            // The file is as this window has it again: nothing is taken.
            Step::Take(_) => {
                self.conns.entry(id).connecting = None;
                self.connect_with_source(conn, None);
            }
        }
    }

    /// Asks whether connection `id` shall open with the settings of the file (`why` it was refused). Only
    /// where nothing of this window is lost or left on the old ones: no change that is not saved, no cell
    /// edits (for more than a password), and nothing open on what changes with it. A connection that is in the way is named.
    fn offer_file(&mut self, id: ProfileId, offer: Box<Offer>, wanted: (Option<bool>, bool), why: &Notice) {
        self.offered.retain(|(of, ..)| *of != id);
        if !self.may_take(id, &offer) {
            return;
        }
        let open: Vec<String> = offer
            .others
            .iter()
            .filter(|o| self.in_use(**o))
            .filter_map(|o| self.profile(*o))
            .map(|p| p.name.clone())
            .collect();
        if !open.is_empty() {
            let why = why.render(&self.i18n).to_string();
            let m = Notice::new(Msg::ConfigTakeBlocked { why, names: open.join(", ") }, Level::Error);
            if let Some(c) = self.conns.get_mut(id) {
                c.error = Some(m.clone());
            }
            self.status = Some(m.clone());
            return self.flash(m);
        }
        let Some(name) = self.profile(id).map(|p| p.name.clone()) else { return };
        let changes = self.offer_text(&offer);
        self.offered.push((id, offer, wanted));
        // By itself, whoever began the attempt: a key that was pressed before it was there to be read,
        // such as a second `y` as it shows something else, must not answer it.
        self.by_itself(|app| app.make_way_for_question());
        self.overlays.set_held(self.status_holds());
        let ask = Overlay::Confirm(Confirm {
            title: Label::ConfigTakeTitle,
            text: Msg::ConfigTakeText { name },
            details: Vec::new(),
            keys: Label::ConfigTakeKeys,
            action: ConfirmAction::TakeFile(id),
            folder: None,
            path: None,
            tx: None,
            // Shown whole, and scrolled when it does not fit: no line of it is left out.
            statement: Some(super::overlay::ConfirmStatement::new(changes)),
            buttons: Default::default(),
        });
        self.overlays.push_own(ask, false);
    }

    /// Nothing that was changed here is lost by it.
    fn may_take(&mut self, id: ProfileId, offer: &Offer) -> bool {
        !self.in_use(id) && self.all_saved_for(id, offer)
    }

    /// [`Self::offer_file`] would ask, once the attempt that is on its way is given up.
    fn could_take(&mut self, id: ProfileId, offer: &Offer) -> bool {
        !self.open_on(id) && !offer.others.iter().any(|o| self.in_use(*o)) && self.all_saved_for(id, offer)
    }

    fn all_saved_for(&mut self, id: ProfileId, offer: &Offer) -> bool {
        let with = |p: Option<ProfileId>| p.is_some_and(|p| p == id || offer.others.contains(&p));
        let edits: u64 = self.tabs.iter().filter(|t| with(t.profile)).map(|t| self.pending_in(Some(t.id))).sum();
        if self.migrating {
            return false;
        }
        // Another password changes nothing that an edit or another change stands on. One of the connection itself is
        // different: the password in the file may be for a server that this window has changed.
        let (only, key) = (offer.password_only(), id.to_string());
        (edits == 0 || only)
            && self.on_config(|base, settings, profiles| match only && offer.alone() {
                true => base.saved(&key, settings, profiles),
                false => base.all_saved(settings, profiles),
            })
    }

    /// Something of profile `id` is open, or on its way.
    fn in_use(&self, id: ProfileId) -> bool {
        !matches!(self.conns.state(id), NodeState::Disconnected | NodeState::Failed) || self.open_on(id)
    }

    /// A tab, an import or an export has something open on profile `id`.
    fn open_on(&self, id: ProfileId) -> bool {
        self.tabs.iter().any(|t| t.profile == Some(id) && t.exec.session.is_some())
            || self.import().is_some_and(|i| i.profile == id)
            || self.tables_exporting_on(id)
    }

    /// The changes of `offer`, a line for each, and who changes along.
    fn offer_text(&self, offer: &Offer) -> String {
        use datarig_core::config::take::Values;
        let clean = |s: &str| match crate::text::sanitize_cell(s) {
            s if s.is_empty() => self.i18n.label(Label::ConfigTakeNotSet).to_string(),
            s => s.to_string(),
        };
        let line = |r: &datarig_core::config::take::Row| {
            let key = clean(&r.key);
            let m = match (&r.values, r.looser) {
                (Values::Shown(a, b), false) => Msg::ConfigTakeRow { key, here: clean(a), there: clean(b) },
                (Values::Shown(a, b), true) => Msg::ConfigTakeRowLooser { key, here: clean(a), there: clean(b) },
                (Values::Hidden, _) => Msg::ConfigTakeRowHidden { key },
                (Values::New, _) => Msg::ConfigTakeRowNew { key },
                (Values::Gone, _) => Msg::ConfigTakeRowGone { key },
            };
            self.i18n.msg(&m).to_string()
        };
        let mut lines: Vec<String> = offer.rows.iter().map(line).collect();
        let others: Vec<String> =
            offer.others.iter().filter_map(|o| self.profile(*o)).map(|p| p.name.clone()).collect();
        if !others.is_empty() {
            lines.push(String::new());
            lines.push(self.i18n.msg(&Msg::ConfigTakeOthers { names: others.join(", ") }).to_string());
        }
        lines.join("\n")
    }

    /// `y`: the file is looked at once more, and taken over only if it says what was shown. Until then
    /// nothing of the new settings is asked, run or sent.
    pub(super) fn take_confirmed(&mut self, id: ProfileId) {
        let Some(at) = self.offered.iter().position(|(of, ..)| *of == id) else { return };
        let (_, offer, (console, expand)) = self.offered.remove(at);
        if !self.may_take(id, &offer) || offer.others.iter().any(|o| self.in_use(*o)) {
            return self.flash(Notice::new(Label::ConfigTakeMoved, Level::Warning));
        }
        let c = self.conns.entry(id);
        (c.console, c.expand_on_connect) = (console, expand);
        self.connect_or_take(id, Some(offer));
    }

    /// This window goes by the settings of `offer` from now on, and connection `id` opens.
    fn take_over(&mut self, id: ProfileId, offer: &Offer) {
        let known = self.config_known.clone();
        let taken = {
            let mut held = known.hold();
            let taken = self.config_base.taken(offer).and_then(Result::ok);
            if let Some(cfg) = &taken {
                self.config_base = cfg.base.clone();
                keep(&mut held, &self.config_base);
            }
            taken
        };
        let at = self.profiles.iter().position(|p| p.id == id);
        let new = taken.as_ref().and_then(|c| c.connections.iter().find(|c| c.id == id)).cloned();
        let (Some(cfg), Some(at), Some(new)) = (taken, at, new) else {
            let m = Notice::new(Label::ConfigTakeMoved, Level::Warning);
            self.attempt_failed(id, m.clone());
            return self.flash(m);
        };
        for p in offer.others.iter().chain([&id]) {
            self.forget_for_file(*p);
        }
        let name = new.name.clone();
        let folder = new.folder_path();
        self.profiles[at] = new;
        if offer.alone() {
            // What else was changed here, and may not be saved yet, stays.
            if let Some(f) = folder {
                self.folders.insert(&f);
            }
        } else {
            self.take_items(&cfg, offer);
        }
        self.keep();
        self.set_unread(self.config_base.unread().to_vec());
        for p in offer.others.iter().chain([&id]) {
            self.sync_profile_tabs(*p);
        }
        // In place of why it was refused.
        self.show_status(Notice::new(Msg::ConnConnecting { name: name.clone() }, Level::Info));
        let done = Notice::new(Msg::ConfigTakeDone { name }, Level::Info);
        self.notices.push(done.clone());
        self.flash(done);
        self.go_on(id, Step::Password(None));
    }

    /// The folders, the environments, the tunnels and the Startup SQL of `cfg`, as `offer` has them.
    fn take_items(&mut self, cfg: &config::Config, offer: &Offer) {
        self.take_folders(&cfg.folders);
        for e in cfg.policies.environments() {
            match self.policies.environments_mut().iter_mut().find(|x| x.name == e.name) {
                // The same one: what is open on it by its id stays.
                Some(x) => *x = datarig_core::policy::Environment { id: x.id, ..e.clone() },
                None => self.policies.environments_mut().push(e.clone()),
            }
        }
        let mine = std::mem::take(&mut self.presets);
        for t in &cfg.tunnels {
            // One without an id in the file has another one at each reading, and is not a new one.
            let same = |x: &&TunnelPreset| x.id != t.id && x.name == t.name && offer.tunnel != Some(t.id);
            self.presets.push(mine.iter().find(same).unwrap_or(t).clone());
        }
        // What this run remembers for a tunnel was typed for the server that it had, whatever connection
        // used it, or uses it now.
        for t in mine.iter().chain(&self.presets) {
            let stays = |all: &[TunnelPreset]| all.iter().any(|x| x.id == t.id && x.settings == t.settings);
            if !stays(&mine) || !stays(&self.presets) {
                self.secrets.forget(&t.id.account());
            }
        }
        self.presets.sort_by_key(|t| t.name.to_lowercase());
        for s in &cfg.sessions {
            match self.session_presets.iter_mut().find(|x| x.name == s.name) {
                Some(x) => *x = datarig_core::profile::session::SessionPreset { id: x.id, ..s.clone() },
                None => self.session_presets.push(s.clone()),
            }
        }
        self.session_checks = super::sessions::Checks::of(&self.session_presets);
    }

    /// The folders of the file, each open or closed as it was here.
    fn take_folders(&mut self, folders: &datarig_core::profile::folder::Folders) {
        let mut folders = folders.clone();
        for f in folders.iter().cloned().collect::<Vec<_>>() {
            let known = self.folders.iter().any(|x| *x == f);
            if known && folders.is_expanded(&f) != self.folders.is_expanded(&f) {
                folders.toggle(&f);
            }
        }
        self.folders = folders;
    }

    /// What this run remembers of profile `id` for the server that it had: its passwords, the tunnel's
    /// too, are read or asked for again, by the settings of the file.
    fn forget_for_file(&mut self, id: ProfileId) {
        use datarig_core::profile::ssh::SshSettings;
        self.close_tunnel(id);
        self.secrets.forget(&id.account());
        self.secrets.forget(&SshSettings::account(id));
        let tunnel = self.profile(id).and_then(|p| p.tunnel.clone());
        if let Some(t) = tunnel.and_then(|n| self.presets.iter().find(|t| t.name == n)).map(|t| t.id.account()) {
            self.secrets.forget(&t);
        }
        self.prompted = self.prompted.take().filter(|(of, _)| *of != id);
        self.save_on_connect = self.save_on_connect.take().filter(|(of, _)| *of != id);
        self.tunnel_saves.remove(&id);
        self.config_looser.retain(|(of, _)| *of != id);
        self.config_passwords.remove(&id);
        if let Some(c) = self.conns.get_mut(id) {
            c.connects_with(None);
            c.idle_closed = None;
            c.tunnel_wait = None;
        }
    }

    /// Why something does not open, in words, without its name.
    pub(super) fn refused_reason(&self, r: &Refused) -> Msg {
        let place = |c: &Change| (crate::text::sanitize_cell(&c.key), c.line);
        match r {
            Refused::Changed(c) => match place(c) {
                (key, Some(line)) => Msg::ConfigNowChanged { key, line: line.to_string() },
                (key, None) => Msg::ConfigNowTakenOut { key },
            },
            Refused::Unknown(c) => {
                let (key, line) = place(c);
                Msg::ConfigNowUnknown { key, line: line.map_or_else(|| "?".to_string(), |l| l.to_string()) }
            }
            Refused::Gone => Label::ConfigNowDeleted.into(),
            Refused::Missing => Label::ConfigNowMissing.into(),
            Refused::Emptied => Label::ConfigNowEmptied.into(),
            Refused::NoAnswer => Label::ConfigNowNoAnswer.into(),
            Refused::Password => Label::ConfigNowPasswordRefused.into(),
            Refused::Unreadable(f) => {
                Msg::ConfigNowUnreadable { error: self.reason_text(&super::persist::fault_reason(f)) }
            }
            Refused::Broken(e) => {
                Msg::ConfigNowBroken { error: self.i18n.msg(&config_error_msg(&self.i18n, e)).to_string() }
            }
        }
    }

    pub(super) fn not_opened_notice(&self, name: &str, r: &Refused) -> Notice {
        let reason = self.i18n.msg(&self.refused_reason(r)).to_string();
        Notice::new(Msg::ConfigNowRefused { name: name.to_string(), reason }, Level::Error)
    }

    /// The file allows more for profile `id` than this window does: in Messages, once for each place.
    pub(super) fn say_looser(&mut self, id: ProfileId, change: &Change) {
        let Some(name) = self.profile(id).map(|p| p.name.clone()) else { return };
        let key = crate::text::sanitize_cell(&change.key);
        if self.config_looser.insert((id, key.clone())) {
            self.notices.push(Notice::new(Msg::ConfigNowLooser { name, key }, Level::Warning));
        }
    }

    /// The file has another password for profile `id`, and the one that is here is used: in Messages, once for
    /// each change.
    pub(super) fn say_password(&mut self, id: ProfileId, password: Password) {
        let Some(name) = self.profile(id).map(|p| p.name.clone()) else { return };
        let m = match password.is {
            // It is in a store now.
            PasswordNow::Moved => return,
            PasswordNow::Gone => Msg::ConfigNowPasswordGone { name },
            // Connected again, it is asked about. Where it is not, only a restart takes the new one.
            _ if password.clear && self.conns.is_connected(id) => Msg::ConfigNowPasswordKept { name },
            _ => Msg::ConfigNowPasswordRestart { name },
        };
        // Once for a change, and again when it is something else that helps.
        let said = (password, m.clone());
        if self.config_passwords.insert(id, said.clone()).as_ref() != Some(&said) {
            self.notices.push(Notice::new(m, Level::Warning));
        }
    }

    /// The look before a test of `cfg`: `Err` when it was refused at once and said, else what its task
    /// waits for first.
    pub(super) fn look_before_test(&mut self, cfg: &ConnectionConfig) -> Result<Option<Looking>, ()> {
        let form = self.overlays.form().is_some();
        match self.look_at_the_door(cfg, form) {
            Look::None => Ok(None),
            Look::Done(Reply { answer: Ok(_), password, .. }) => {
                if let Some(password) = password {
                    self.say_password(cfg.id, password);
                }
                Ok(None)
            }
            Look::Done(Reply { answer: Err(refused), .. }) => {
                let text = self.not_opened_notice(&cfg.name, &refused).render(&self.i18n).to_string();
                self.test_refused(text);
                Err(())
            }
            Look::Wait(answer) => Ok(Some(answer)),
        }
    }

    pub(super) fn on_test_refused(&mut self, seq: u64, name: String, refused: &Refused) {
        let text = self.not_opened_notice(&name, refused).render(&self.i18n).to_string();
        let Some(t) = self.conn_test.as_mut().filter(|t| t.seq == seq && t.state == TestState::Running) else { return };
        t.abort = None;
        t.tunnel = None;
        t.state = TestState::Failed(text);
        self.report_test();
    }
}

/// Whether test `seq` of `name` may go on; else the app is told.
pub(super) async fn test_may(look: Option<Looking>, seq: u64, name: &str, tx: &UnboundedSender<AppEvent>) -> bool {
    let Some(look) = look else { return true };
    let Err(refused) = look.await.answer else { return true };
    let _ = tx.send(AppEvent::TestRefused { seq, name: name.to_string(), refused });
    false
}
