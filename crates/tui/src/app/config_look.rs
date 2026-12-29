//! The config file is looked at right before anything is asked, run or sent for a connection: another
//! program may have made a rule stricter since this window read it ([`datarig_core::config::look`]).
//!
//! Every session waits for that at the last door ([`App::open_session_as`]). A connect looks before too,
//! as it may ask for a password or run a command first, and once more before its tunnel opens, as the
//! user may have taken long to answer. So do the tests. A cancel is never held up.
//!
//! Without a file of its own (a config that cannot be saved) there is nothing to look at.

use super::*;
use datarig_core::config::look::{Answer, Ask, Known, Looker, Reader, Refused};
use datarig_core::config::now::Change;
use datarig_core::fault::FaultKind;
use futures::future::BoxFuture;

/// What an attempt goes on with after the look.
#[derive(Clone)]
pub(super) enum Step {
    /// The password, by its source; the one that the connection had before it was idle.
    Password(Option<String>),
    /// The tunnel, for the profile with its password.
    Tunnel(Box<ConnectionConfig>),
}

pub(super) type Looking = BoxFuture<'static, Answer>;

/// The app's look at the file.
pub(super) enum Look {
    /// Nothing to look at.
    None,
    /// Headless: answered.
    Done(Answer),
    /// To be waited for on a task.
    Wait(Looking),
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
    pub(super) fn look(&self, c: &ConnectionConfig, form: bool) -> Look {
        let Some(path) = self.config_path.as_ref() else { return Look::None };
        let ask = Ask {
            connection: c.clone(),
            policies: self.policies.clone(),
            tunnels: self.presets.clone(),
            sessions: self.session_presets.clone(),
            lock_wait: self.prefs.lock_wait,
            idle_disconnect: self.prefs.idle_disconnect,
            form,
        };
        match (&self.tx, self.config_looker.clone()) {
            (None, _) => {
                let mut answers = Reader::new(path.clone(), self.config_known.clone()).answer(&[&ask]);
                Look::Done(answers.pop().unwrap_or(Err(Refused::NoAnswer)))
            }
            (Some(_), Some(looker)) => Look::Wait(Box::pin(async move { looker.look(ask).await })),
            (Some(_), None) => Look::Done(Err(Refused::NoAnswer)),
        }
    }

    /// The attempt of profile `id` goes on with `step` when the file allows it.
    pub(super) fn look_then(&mut self, conn: &ConnectionConfig, step: Step) {
        let id = conn.id;
        let started = self.now();
        // Asked for by the user, and not by an event.
        let user = !self.overlays.in_background();
        match self.look(conn, false) {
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
                    let answer = answer.await;
                    let _ = tx.send(AppEvent::Looked { profile: id, generation, answer });
                });
            }
        }
    }

    /// The look for the current attempt of profile `id` answered.
    pub(super) fn on_looked(&mut self, id: ProfileId, answer: Answer) {
        let Some((step, user)) = self.conns.get_mut(id).and_then(|c| c.looking.take()) else { return };
        match answer {
            Ok(change) => {
                if let Some(change) = change {
                    self.say_looser(id, &change);
                }
                // What it opens now, such as the prompt for the password, opens as if there had been no
                // look: the user may type at once. Not over what was opened meanwhile.
                let user = user && self.may_open_by_itself(false);
                let was = self.overlays.set_background(!user && self.overlays.in_background());
                self.go_on(id, step);
                self.overlays.set_background(was);
            }
            Err(refused) => {
                let name = self.profile(id).map(|p| p.name.clone()).unwrap_or_default();
                let m = self.not_opened_notice(&name, &refused);
                self.close_tunnel(id);
                self.attempt_failed(id, m.clone());
                self.status = Some(m.clone());
                // Over what a reconnect just said of the disconnect.
                self.flash(m);
            }
        }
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

    /// The look before a test of `cfg`: `Err` when it was refused at once and said, else what its task
    /// waits for first.
    pub(super) fn look_before_test(&mut self, cfg: &ConnectionConfig) -> Result<Option<Looking>, ()> {
        let form = self.overlays.form().is_some();
        match self.look(cfg, form) {
            Look::None | Look::Done(Ok(_)) => Ok(None),
            Look::Done(Err(refused)) => {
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
    let Err(refused) = look.await else { return true };
    let _ = tx.send(AppEvent::TestRefused { seq, name: name.to_string(), refused });
    false
}
