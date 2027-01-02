//! A connection whose password in the config file is another one than its store has (the keychain, or the
//! secrets file). At launch nothing says which of them is right, so both are kept ([`datarig_core::migrate`]).
//! Once a login went through with the one in the file, which the server asked for
//! ([`DbEvent::PasswordAsked`]), that one is: the user is asked whether it takes the place of the other.
//!
//! `y`: the store gets it and is read again, and only when it gives the same back is the password taken out of
//! the file. Anything else leaves it there, and what is said tells what is in which place, never a password.
//! Any other answer changes nothing. Asked once for a connection while datarig runs.

use super::overlay::{Confirm, ConfirmAction, Overlay};
use super::password::Secret;
use super::*;
use datarig_core::fault::Fault;
use datarig_core::profile::ssh::SshSettings;
use datarig_core::secret::Unavailable;
use datarig_core::secret::file::FileError;
use std::collections::BTreeSet;

/// What a login went by: the server, the way to it, the account, and where its password comes from.
#[derive(Debug)]
struct Login {
    profile: ConnectionConfig,
    /// The settings of the tunnel preset that it names.
    tunnel: Option<SshSettings>,
}

impl Login {
    fn same(&self, other: &Login) -> bool {
        let server = |l: &Login| {
            let p = l.profile.clone();
            (p.driver, p.host, p.port, p.dsn, p.path, p.user, p.database)
        };
        let way = |l: &Login| {
            let p = l.profile.clone();
            let keys = (p.sslrootcert, p.sslcert, p.sslkey, p.server_public_key_file);
            (p.sslmode, keys, p.allow_public_key_retrieval, p.ssh, p.tunnel, l.tunnel.clone())
        };
        let password = |l: &Login| {
            let kind = l.profile.source().kind();
            let p = l.profile.clone();
            (kind, p.password, p.password_command, p.password_env)
        };
        server(self) == server(other) && way(self) == way(other) && password(self) == password(other)
    }
}

/// The password of the config file that a login went through with, and the other one that the store has.
#[derive(Debug)]
pub struct Beside {
    profile: ProfileId,
    /// What that login went by. The question, and its answer, are about no other: the connection may have taken
    /// other settings over meanwhile, which nothing proved.
    login: Box<Login>,
    kind: SourceKind,
    file: Secret,
    store: Secret,
}

/// How the password of the config file got into the store.
#[derive(Debug)]
pub enum Put {
    Done,
    /// The store has another one by now than the user was asked about: nothing was written.
    Changed,
    /// It could not be looked at: nothing was written.
    Unread(SourceError),
    /// It did not take it.
    Refused(SourceError),
    /// It took it, and then could not be read again.
    Unconfirmed(SourceError),
    /// It took it, and gave something else back.
    Mismatch,
}

#[derive(Default)]
pub(super) struct Choices {
    /// The connections that were asked about, or looked at, while datarig runs.
    asked: BTreeSet<ProfileId>,
    /// To be asked about, once nothing is in the way.
    waiting: VecDeque<Beside>,
    /// What the open question is about.
    open: Option<Beside>,
}

impl App {
    /// What profile `id` would log in by now.
    fn login(&self, id: ProfileId) -> Option<Login> {
        let profile = self.profile(id)?.clone();
        let preset = profile.tunnel.as_ref().and_then(|n| self.presets.iter().find(|t| t.name == *n));
        Some(Login { tunnel: preset.map(|t| t.settings.clone()), profile })
    }

    /// Whether the connection of `b` is still the one that was proved. If not, its next login is looked at again.
    fn still_proved(&mut self, b: &Beside) -> bool {
        let same = self.login(b.profile).is_some_and(|l| l.same(&b.login));
        if !same {
            self.choices.asked.remove(&b.profile);
        }
        same
    }

    /// Profile `id` has connected. With the password of the config file, when the server asked for it: whether
    /// its store has another one is looked up on a worker.
    pub(super) fn password_proved(&mut self, id: ProfileId) {
        let Some(p) = self.profile(id).filter(|p| config::has_movable_plaintext(p)).cloned() else { return };
        let (account, kind) = (p.id.account(), p.source().kind());
        let Some(c) = self.conns.get(id).filter(|c| c.password_asked) else { return };
        let Some(login) = self.login(id).map(Box::new) else { return };
        // What logged in is what the attempt began with. Other settings taken over meanwhile were not proved.
        let began = |r: &ConnectionConfig| Login { profile: r.clone(), tunnel: login.tunnel.clone() };
        let way = c.tunnel.as_ref().is_none_or(|t| login.tunnel.as_ref().is_none_or(|s| *s == t.settings));
        if !way || !c.resolved().is_some_and(|r| login.same(&began(r))) {
            return;
        }
        // One typed at the prompt is no word on what the file has.
        let with_the_files = c.resolved().is_some_and(|r| r.password == p.password)
            && self.secrets.session(&account).is_none_or(|s| s == p.password);
        let in_reach = kind != SourceKind::Keychain || self.keychain_ok();
        // Nothing is taken out of a file that says something not known here, or that has the connection
        // otherwise by now.
        let may = self.unread.is_empty() && !self.migrating && self.config_path.is_some() && !self.config_broken;
        if !with_the_files || !in_reach || !may || self.choices.asked.contains(&id) {
            return;
        }
        if self.config_shows(&id.to_string()).is_err() {
            return;
        }
        self.choices.asked.insert(id);
        let file = Secret(p.password);
        self.keychain_job(
            vec![account.clone()],
            move |s| match (kind, s.of(kind)) {
                // Not to be used as it is: as if it had none.
                (SourceKind::File, _) if s.check_file().is_err() => Ok(None),
                (_, Some(store)) => store.get(&account).map_err(|Unavailable(f)| f),
                (_, None) => Ok(None),
            },
            move |found| {
                let beside = found
                    .map(|other| other.map(|store| Beside { profile: id, login, kind, file, store: Secret(store) }));
                keychain::KeychainDone::Beside(beside)
            },
        );
    }

    /// What the store has beside the password of the config file. One that could not be read is no answer: nothing
    /// is asked, as it is not known that there is another one.
    pub(super) fn on_beside(&mut self, found: Result<Option<Beside>, Fault>) {
        match found {
            Ok(Some(b)) if b.file != b.store => self.choices.waiting.push_back(b),
            Ok(_) => {}
            Err(fault) => self.error_log().record("secret.beside", &fault),
        }
    }

    /// After every event: the next question, once nothing is in its way. It opens by itself.
    pub(super) fn next_password_choice(&mut self) {
        if self.choices.waiting.is_empty() || !self.may_open_by_itself(false) {
            return;
        }
        while let Some(b) = self.choices.waiting.pop_front() {
            if !self.still_proved(&b) {
                continue;
            }
            let Some(p) = self.profile(b.profile) else { continue };
            let (name, to) = (p.name.clone(), self.source_text(b.kind));
            self.choices.open = Some(b);
            return self.by_itself(|app| {
                app.key_state.clear();
                app.idle_event = false;
                app.overlays.push(Overlay::Confirm(Confirm {
                    title: Label::PasswordChoiceTitle,
                    text: Msg::PasswordChoiceText { name, to: to.clone() },
                    details: vec![
                        Msg::PasswordChoiceStore { to },
                        Label::PasswordChoiceFile.into(),
                        Label::PasswordChoiceNo.into(),
                    ],
                    keys: Label::PasswordChoiceKeys,
                    action: ConfirmAction::PasswordChoice,
                    folder: None,
                    path: None,
                    tx: None,
                    statement: None,
                    buttons: Default::default(),
                }));
            });
        }
    }

    /// The question was answered (`yes`), or closed.
    pub(super) fn password_chosen(&mut self, yes: bool) {
        let Some(b) = self.choices.open.take().filter(|_| yes) else { return };
        if !self.still_proved(&b) {
            return self.flash(Notice::new(Label::PasswordChoiceMoved, Level::Warning));
        }
        let Beside { profile, kind, file, store, .. } = b;
        let Some(name) = self.profile(profile).map(|p| p.name.clone()) else { return };
        // Another server, or another password, may stand in the file by now.
        if let Err(f) = self.config_shows(&profile.to_string()) {
            let error = self.fault_text("secret.choice", &f);
            return self.choice_said(Msg::PasswordChoiceNothing { name, error }, Level::Warning);
        }
        let account = profile.account();
        let new = file.clone();
        self.keychain_job(
            vec![account.clone()],
            move |s| {
                let Some(to) = s.of(kind) else { return Put::Changed };
                let failed = |Unavailable(f)| match kind {
                    SourceKind::File => SourceError::File(FileError::Io(f)),
                    _ => SourceError::Keychain(f),
                };
                if kind == SourceKind::File
                    && let Err(e) = s.check_file()
                {
                    return Put::Unread(SourceError::File(e));
                }
                match to.get(&account) {
                    Ok(Some(there)) if there == store.0 => {}
                    Ok(_) => return Put::Changed,
                    Err(e) => return Put::Unread(failed(e)),
                }
                if let Err(e) = to.set(&account, &new.0) {
                    return Put::Refused(failed(e));
                }
                match to.get(&account) {
                    Ok(Some(back)) if back == new.0 => Put::Done,
                    Ok(_) => Put::Mismatch,
                    Err(e) => Put::Unconfirmed(failed(e)),
                }
            },
            move |put| keychain::KeychainDone::Put { profile, kind, file, put },
        );
    }

    /// The store has the password of the config file now, or not.
    pub(super) fn on_put(&mut self, id: ProfileId, kind: SourceKind, file: Secret, put: Put) {
        let Some(p) = self.profile(id).cloned() else {
            // Deleted meanwhile: what was written for it does not stay behind.
            if matches!(put, Put::Done) {
                self.remove_secret(kind, &id.account());
            }
            return;
        };
        let (name, to) = (p.name, self.source_text(kind));
        let why = |app: &mut Self, e: &SourceError| {
            if let SourceError::Keychain(f) = e {
                app.keychain_failed(f);
            }
            app.i18n.msg(&app.source_error(e)).to_string()
        };
        let msg = match put {
            Put::Done if p.password != file.0 => Msg::PasswordChoiceFileMoved { name, to },
            Put::Done => {
                return match self.plaintext_replaced(id, &name, &file.0, kind, Ok(())) {
                    Some(notice) => self.choice_notice(notice),
                    None => self.choice_said(Msg::PasswordChoiceDone { name, to }, Level::Success),
                };
            }
            Put::Changed => Msg::PasswordChoiceStoreMoved { name, to },
            Put::Unread(e) => Msg::PasswordChoiceNothing { name, error: why(self, &e) },
            Put::Refused(e) if !password::outcome_unknown(&e) => {
                Msg::PasswordChoiceNothing { name, error: why(self, &e) }
            }
            Put::Refused(e) | Put::Unconfirmed(e) => {
                let error = why(self, &e);
                Msg::PasswordChoiceFailed { name, to, error }
            }
            Put::Mismatch => Msg::PasswordChoiceMismatch { name, to },
        };
        self.choice_said(msg, Level::Warning);
    }

    fn choice_said(&mut self, msg: Msg, level: Level) {
        self.choice_notice(Notice::new(msg, level));
    }

    /// Where a password is now is no matter of three seconds: it stays in Messages.
    fn choice_notice(&mut self, notice: Notice) {
        self.notices.push(notice.clone());
        self.flash(notice);
    }
}
