//! Per-profile password sources in the app: resolving a
//! profile's password for connecting and testing, the prompt, the keychain probe, saving the
//! profile form (moving a stored password when its source changes, after a confirmation) and
//! the `secrets.default_source` setting.
//!
//! The secrets file and the environment answer at once and are read on the UI thread. A
//! password command may run for seconds, so with an event loop it runs on a blocking task and
//! reports back as [`AppEvent::Resolved`] (connect) or inside the test-connection task. The OS
//! keychain is never called on the UI thread ([`super::keychain`]). Headless tests
//! (no event sender) run both inline.

use super::keychain::AfterSave;
use super::persist::fault_reason;
use super::*;
use crate::app::profiles::source_name;
use datarig_core::fault::{Fault, FaultKind, KeychainFault};
use datarig_core::secret::command::{self, CommandError};
use datarig_core::secret::file::FileError;
use datarig_core::secret::source::{self, Switched};
use datarig_core::secret::{Lookup, PasswordSource, Unavailable};

/// A profile's stored password as the UI thread knows it ([`App::stored_password`]).
pub(super) enum Stored {
    Known(String),
    /// In the keychain: to read on a worker.
    Keychain,
    /// The store could not be read (e.g. an insecure secrets file).
    Unreadable,
}

/// Environment variable lookup of the `env` source.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The process environment.
pub(super) fn process_env() -> EnvLookup {
    Arc::new(|k| std::env::var(k).ok())
}

/// A password in flight between tasks. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// What the password prompt's `Enter` does.
#[derive(Debug)]
pub enum PromptPurpose {
    /// Connect to the profile.
    Connect,
    /// Test this profile (the form's or the selected one) with the typed password.
    Test(Box<ConnectionConfig>),
    /// A secret an SSH tunnel waits for: the first of `App::secret_waits`.
    Tunnel,
}

/// How a profile's password is obtained for this attempt.
pub(super) enum Plan {
    Ready(String),
    /// Run this password command (off the UI thread when there is an event loop).
    Command(String),
    /// Read the keychain entry of `account` (then `legacy`, the profile's name in a version 1
    /// config) off the UI thread.
    Keychain {
        account: String,
        legacy: Option<String>,
    },
    /// Ask for it (`prompt` source).
    Prompt,
    Failed(SourceError),
}

/// The message of a failed source; every message names the source. A fault inside is said
/// as a short reason in `i18n`'s language ([`fault_reason`]).
pub fn source_error_msg(i18n: &I18n, e: &SourceError) -> Msg {
    let reason = |f: &Fault| i18n.msg(&fault_reason(f)).to_string();
    match e {
        // Not the store's failure: it was not asked ([`datarig_core::secret::Kept`]).
        SourceError::Keychain(f) | SourceError::File(FileError::Io(f))
            if matches!(f.kind, FaultKind::NotStored { .. }) =>
        {
            fault_reason(f)
        }
        SourceError::Keychain(f) => Msg::SecretErrorKeychain { error: reason(f) },
        SourceError::File(FileError::Insecure { path, mode }) => {
            Msg::SecretErrorFileInsecure { path: path.display().to_string(), mode: format!("{mode:03o}") }
        }
        SourceError::File(FileError::Io(f)) => Msg::SecretErrorFile { error: reason(f) },
        SourceError::Command(c) => match c {
            CommandError::Empty => Label::SecretErrorCommandEmpty.into(),
            CommandError::Parse => Label::SecretErrorCommandParse.into(),
            CommandError::Start { program, error } => {
                Msg::SecretErrorCommandStart { program: program.clone(), error: reason(error) }
            }
            CommandError::Timeout(elapsed) => Msg::SecretErrorCommandTimeout { elapsed: *elapsed },
            CommandError::Failed { status, stderr } if stderr.is_empty() => {
                Msg::SecretErrorCommandFailedQuiet { status: status.clone() }
            }
            CommandError::Failed { status, stderr } => {
                Msg::SecretErrorCommandFailed { status: status.clone(), stderr: stderr.clone() }
            }
            CommandError::NoOutput => Label::SecretErrorCommandNoOutput.into(),
            CommandError::NotUtf8 => Label::SecretErrorCommandNotUtf8.into(),
        },
        // A word that is not written as variables are may be the password itself.
        SourceError::EnvMissing(name) if name.contains(|c: char| c.is_lowercase()) => {
            Msg::SecretErrorEnvMissing { name: datarig_core::profile::UNSHOWN.to_string() }
        }
        SourceError::EnvMissing(name) => Msg::SecretErrorEnvMissing { name: name.clone() },
    }
}

/// Whether a change in a store may have been made although it ended with `e`: the keychain failed on the
/// way, or did not answer in time and may still do it.
fn outcome_unknown(e: &SourceError) -> bool {
    let SourceError::Keychain(f) = e else { return false };
    matches!(f.kind, FaultKind::Keychain(KeychainFault::Failure | KeychainFault::NoAnswer))
}

impl App {
    /// [`source_error_msg`] in the UI language; the raw detail of a fault inside goes to the
    /// error log.
    pub(super) fn source_error(&self, e: &SourceError) -> Msg {
        let log = self.error_log();
        match e {
            SourceError::Keychain(f) | SourceError::File(FileError::Io(f)) => log.record("secret.error", f),
            SourceError::Command(CommandError::Start { error, .. }) => log.record("secret.error.command_start", error),
            _ => {}
        }
        source_error_msg(&self.i18n, e)
    }

    /// Remove `account`'s secret from the store of `kind`, and say so when it could not be.
    pub(super) fn remove_secret(&mut self, kind: SourceKind, account: &str) {
        if let Err(e) = self.secrets.remove_in(kind, account) {
            self.secret_not_removed(kind, account, &e);
        }
    }

    /// A saved secret goes for good as the form says it is not kept any more: removed from the store of
    /// `kind`, and `said` when there was one.
    pub(super) fn drop_stored(&mut self, kind: SourceKind, account: &str, said: Msg) {
        self.secrets.forget(account);
        if kind == SourceKind::Keychain {
            return self.remove_from_keychain_saying(vec![account.to_string()], Some(said));
        }
        match self.secrets.stores().of(kind).map(|s| s.delete(account)) {
            Some(Ok(true)) => self.secret_removed(said),
            Some(Err(Unavailable(e))) => self.secret_not_removed(kind, account, &SourceError::File(FileError::Io(e))),
            _ => {}
        }
    }

    /// Kept in Messages, and in the status bar in place of "Saved ...".
    pub(super) fn secret_removed(&mut self, said: Msg) {
        let notice = Notice::new(said, Level::Info);
        self.notices.push(notice.clone());
        self.flash(notice);
    }

    /// A source change copied a password to the store of `to` and was not saved: that store is as it was
    /// before (or it is said that the copy is still there).
    pub(super) fn undo_copy(&mut self, to: SourceKind, account: String, copied: source::Copied) {
        if !copied.copied {
            return;
        }
        let (key, replaced) = (account.clone(), copied.replaced());
        let work = move |s: &Stores| source::switch_undo(s, to, &key, copied);
        match to {
            SourceKind::Keychain => self.keychain_job(vec![account.clone()], work, move |result| {
                let result = match result {
                    Err(SourceError::Keychain(f)) => Err(f),
                    _ => Ok(()),
                };
                keychain::KeychainDone::Undone { account, replaced, result }
            }),
            to => {
                if let Err(e) = work(self.secrets.stores()) {
                    self.undo_failed(to, &account, replaced, &e);
                }
            }
        }
    }

    /// The store of `to` keeps what a change that was not saved wrote there: a copy to remove, or
    /// (`replaced`) in place of another secret, which is gone. It is not removed later by itself: what was
    /// there may have come back late.
    pub(super) fn undo_failed(&mut self, to: SourceKind, account: &str, replaced: bool, e: &SourceError) {
        // Why the change was not saved goes to Messages, as this takes its place in the status bar.
        if let Some((n, _)) = self.transient.as_ref().filter(|(n, _)| n.level == Level::Error) {
            self.notices.push(n.clone());
        }
        if !replaced {
            return self.secret_not_removed(to, account, e);
        }
        let error = self.source_error(e);
        let (from, error, account) = (self.source_text(to), self.i18n.msg(&error).to_string(), account.to_string());
        let msg = match outcome_unknown(e) {
            true => Msg::SecretMaybeReplaced { from, account, error },
            false => Msg::SecretReplaced { from, account, error },
        };
        let notice = Notice::new(msg, Level::Error);
        self.notices.push(notice.clone());
        self.flash(notice);
    }

    /// A password (`ssh`: a tunnel's secret) of `name` that could not be saved, or may not be
    /// ([`outcome_unknown`]): it is remembered until datarig quits.
    pub(super) fn not_stored(&self, name: &str, ssh: bool, e: &SourceError) -> Notice {
        let (name, error) = (name.to_string(), self.i18n.msg(&self.source_error(e)).to_string());
        let msg = match (ssh, outcome_unknown(e)) {
            (false, false) => Msg::SecretNotStored { name, error },
            (false, true) => Msg::SecretMaybeNotStored { name, error },
            (true, false) => Msg::SshSecretNotStored { name, error },
            (true, true) => Msg::SshSecretMaybeNotStored { name, error },
        };
        Notice::new(msg, Level::Warning)
    }

    /// [`App::not_stored`] for a password that was plaintext in the config file: it stays there.
    pub(super) fn left_in_config(&self, name: &str, e: &SourceError) -> Notice {
        let (name, error) = (name.to_string(), self.i18n.msg(&self.source_error(e)).to_string());
        Notice::new(Msg::SecretLeftInConfig { name, error }, Level::Warning)
    }

    /// The password of `name` that was plaintext in the config file is to change to `pw`, which store
    /// `kind` was asked to keep (`stored`: how that went). In the file it goes, or without a store that
    /// took it `pw` takes its place, rather than being lost. What is to be said: where `pw` is now, and
    /// which one the next start uses. Where the file could not be saved, `pw` is used until datarig quits.
    pub(super) fn plaintext_replaced(
        &mut self,
        id: ProfileId,
        name: &str,
        pw: &str,
        kind: SourceKind,
        stored: Result<(), SourceError>,
    ) -> Option<Notice> {
        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
            p.password = if stored.is_ok() { String::new() } else { pw.to_string() };
        }
        let saved = self.persist_or_why();
        // One typed to connect meanwhile is newer.
        if saved.is_err() && self.secrets.session(&id.account()).is_none() {
            self.secrets.remember(&id.account(), pw);
        }
        match (stored, saved) {
            (Ok(()), Ok(notice)) => notice,
            (Ok(()), Err(error)) => {
                let (name, to) = (name.to_string(), self.source_text(kind));
                Some(Notice::new(Msg::SecretOldInConfig { name, to, error }, Level::Warning))
            }
            (Err(e), Ok(_)) => Some(self.left_in_config(name, &e)),
            (Err(e), Err(_)) => Some(self.not_stored(name, false, &e)),
        }
    }

    /// A secret that has to go is still in its store, or may be ([`outcome_unknown`]).
    pub(super) fn secret_not_removed(&mut self, kind: SourceKind, account: &str, e: &SourceError) {
        let error = self.source_error(e);
        let (from, error, account) = (self.source_text(kind), self.i18n.msg(&error).to_string(), account.to_string());
        let msg = match outcome_unknown(e) {
            true => Msg::SecretMaybeNotRemoved { from, account, error },
            false => Msg::SecretNotRemoved { from, account, error },
        };
        let notice = Notice::new(msg, Level::Warning);
        self.notices.push(notice.clone());
        self.flash(notice);
    }

    /// The source name in the current language ("OS keychain", …) for messages.
    pub(super) fn source_text(&self, kind: SourceKind) -> String {
        self.i18n.label(source_name(kind)).to_string()
    }

    /// The keychain works (as far as known: the launch probe or a failed call says otherwise).
    pub fn keychain_ok(&self) -> bool {
        self.secrets.unavailable.is_none()
    }

    /// Check once at launch whether the keychain works, so a new profile does not start on a
    /// keychain that is not there (`secrets.default_source = auto`). Off the UI thread when
    /// there is an event loop (the OS may take its time).
    pub(super) fn probe_keychain(&mut self) {
        let store = self.secrets.store();
        let probe = move || store.get("profile:probe").err().map(|Unavailable(e)| e);
        match self.tx.clone() {
            Some(tx) => {
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(AppEvent::KeychainProbed(probe()));
                });
            }
            None => self.on_keychain_probed(probe()),
        }
    }

    pub(super) fn on_keychain_probed(&mut self, r: Option<Fault>) {
        let Some(reason) = r else { return };
        self.error_log().record("secret.unavailable", &reason);
        self.secrets.unavailable = Some(reason);
        self.forms_follow_keychain();
    }

    /// The open form, and the profile form waiting under it, follow what is known about the
    /// keychain now (it may stop or start working while they are open: the launch probe, or any
    /// keychain call that fails or answers). Called after every event.
    pub(super) fn forms_follow_keychain(&mut self) {
        let ok = self.keychain_ok();
        let default = self.default_source.resolve(false);
        if let Some(f) = self.overlays.form_mut() {
            f.follow_keychain(ok, default);
            if let Some(under) = f.back_to.as_deref_mut() {
                under.follow_keychain(ok, default);
            }
        }
    }

    /// The new-profile form, its storage preselected by `secrets.default_source`.
    pub(super) fn new_profile_form(&self) -> ProfileForm {
        let ok = self.keychain_ok();
        ProfileForm::new_with_source(self.default_source.resolve(ok), ok)
    }

    /// The password stored for `c` to fill the form or connect: typed at the prompt this
    /// session > legacy plaintext > the store. The keychain is never read here (it may not
    /// answer): [`Stored::Keychain`] says to read it on a worker.
    pub(super) fn stored_password(&mut self, c: &ConnectionConfig) -> Stored {
        let account = c.id.account();
        if let Some(p) = self.secrets.session(&account) {
            return Stored::Known(p.to_string());
        }
        if !c.password.is_empty() {
            return Stored::Known(c.password.clone());
        }
        match c.source().kind() {
            SourceKind::Keychain => Stored::Keychain,
            SourceKind::File => {
                let stores = self.secrets.stores();
                if stores.check_file().is_err() {
                    return Stored::Unreadable;
                }
                stores.file.get(&account).map_or(Stored::Unreadable, |p| Stored::Known(p.unwrap_or_default()))
            }
            _ => Stored::Known(String::new()),
        }
    }

    /// How to get `c`'s password for connecting or testing. A missing stored password is an
    /// empty one: the server then says whether it needs one, and the prompt opens.
    pub(super) fn plan_password(&mut self, c: &ConnectionConfig) -> Plan {
        // A database file has no password: no store is read and nothing is asked.
        if c.opens_file() {
            return Plan::Ready(String::new());
        }
        // Typed at the prompt of a `prompt` profile: for this one attempt only.
        if self.prompted.as_ref().is_some_and(|(id, _)| *id == c.id)
            && let Some((_, Secret(pw))) = self.prompted.take()
        {
            return Plan::Ready(pw);
        }
        let source = c.source();
        match source {
            PasswordSource::Keychain => match self.stored_password(c) {
                Stored::Known(pw) => Plan::Ready(pw),
                _ => Plan::keychain(c, self.config_version < config::CONFIG_VERSION),
            },
            PasswordSource::File => {
                if let Some(p) = self.secrets.session(&c.id.account()) {
                    return Plan::Ready(p.to_string());
                }
                if !c.password.is_empty() {
                    return Plan::Ready(c.password.clone());
                }
                let env = self.env.clone();
                match source::lookup(&source, &c.id.account(), self.secrets.stores(), &*env, command::TIMEOUT) {
                    Ok(Lookup::Found(p)) => Plan::Ready(p),
                    Ok(_) => Plan::Ready(String::new()),
                    Err(e) => Plan::Failed(e),
                }
            }
            PasswordSource::Command(cmd) => Plan::Command(cmd),
            PasswordSource::Env(_) => {
                let env = self.env.clone();
                match source::lookup(&source, &c.id.account(), self.secrets.stores(), &*env, command::TIMEOUT) {
                    Ok(Lookup::Found(p)) => Plan::Ready(p),
                    Ok(_) => Plan::Ready(String::new()),
                    Err(e) => Plan::Failed(e),
                }
            }
            PasswordSource::Prompt => Plan::Prompt,
        }
    }

    /// Open the password prompt for `c`. `purpose` says what `Enter` does; the checkbox saves
    /// to the profile's store (keychain when it works, secrets file), never for `prompt`. While
    /// another profile's prompt is open, a connect prompt waits for it (one at a time). One that
    /// opens by itself (a background event asked for it) waits while anything else is open too,
    /// and a test's may open over the profile form that runs the test ([`App::by_itself`]).
    pub(super) fn open_prompt(&mut self, c: &ConnectionConfig, error: Notice, purpose: PromptPurpose) {
        let own = self.overlays.in_background();
        if matches!(purpose, PromptPurpose::Connect)
            && ((own && !self.may_open_by_itself(false))
                || self.overlays.prompt().is_some_and(|p| {
                    (p.id != c.id && matches!(p.purpose, PromptPurpose::Connect))
                        || matches!(p.purpose, PromptPurpose::Tunnel)
                }))
        {
            self.prompt_queue.retain(|(id, _)| *id != c.id);
            self.prompt_queue.push_back((c.id, error));
            return;
        }
        let kind = c.source().kind();
        let testing = matches!(purpose, PromptPurpose::Test(_));
        // A keychain that did not answer or is locked may work later: saving there is offered,
        // never checked for the user.
        let (save_to, note, save) = match kind {
            SourceKind::Keychain | SourceKind::File if testing => (None, Label::PromptPasswordTestNotSaved, false),
            _ if testing => (None, Label::PromptPasswordNotSaved, false),
            SourceKind::Keychain if self.keychain_ok() => (Some(SourceKind::Keychain), Label::PromptPasswordSave, true),
            SourceKind::Keychain if self.keychain_unsure() => {
                (Some(SourceKind::Keychain), Label::PromptPasswordSaveUnsure, false)
            }
            SourceKind::Keychain => (None, Label::PromptPasswordSaveUnavailable, false),
            SourceKind::File => (Some(SourceKind::File), Label::PromptPasswordSaveFile, true),
            _ => (None, Label::PromptPasswordNotSaved, false),
        };
        let prompt = Overlay::Password(PasswordPrompt {
            id: c.id,
            profile: c.name.clone(),
            input: TextInput::default(),
            error,
            save,
            save_focus: false,
            save_to,
            note,
            purpose,
            title: None,
            field: Label::FormFieldPassword.into(),
            echo: false,
            checkbox: Default::default(),
            buttons: Default::default(),
        });
        match own {
            true => self.overlays.push_own(prompt, testing),
            false => self.overlays.push(prompt),
        }
    }

    /// Why the password prompt opens when the server asked for a password and none was given:
    /// the keychain is unavailable, or nothing is saved for the profile.
    pub(super) fn password_missing_notice(&self) -> Notice {
        match self.secrets.unavailable.is_some() {
            true => Notice::new(Label::PromptPasswordNoKeychain, Level::Warning),
            false => Notice::new(Label::PromptPasswordMissing, Level::Warning),
        }
    }

    /// The next waiting password prompt, if its profile still needs it; else a secret an SSH
    /// tunnel waits for.
    fn next_prompt(&mut self) {
        self.next_db_prompt();
        if self.overlays.prompt().is_none() {
            self.next_secret_wait();
        }
    }

    /// The password of profile `id` is asked for to connect it, or waits to be.
    pub(super) fn asks_password(&self, id: ProfileId) -> bool {
        self.prompt_queue.iter().any(|(of, _)| *of == id)
            || self.overlays.prompt().is_some_and(|p| p.id == id && matches!(p.purpose, PromptPurpose::Connect))
    }

    /// The first password prompt waiting its turn, once nothing stands in its way: it opens by
    /// itself.
    pub(super) fn next_db_prompt(&mut self) {
        if self.prompt_queue.is_empty() || !self.may_open_by_itself(false) {
            return;
        }
        while let Some((id, error)) = self.prompt_queue.pop_front() {
            if let Some(c) = self.profile(id).cloned()
                && !self.conns.is_connected(id)
            {
                return self.by_itself(|app| app.open_prompt(&c, error, PromptPurpose::Connect));
            }
        }
    }

    /// `Esc` in the password prompt: nothing connects; what waited for that attempt is
    /// dropped, the profile's node is back to "not connected" and the status bar says the
    /// connection was cancelled.
    pub(super) fn prompt_closed(&mut self) {
        let Some(p) = self.overlays.take_prompt() else { return };
        if matches!(p.purpose, PromptPurpose::Tunnel) {
            self.tunnel_prompt_answered(None);
            return self.next_prompt();
        }
        if matches!(p.purpose, PromptPurpose::Connect) {
            // Late events of the attempt that asked (an auth failure) are dropped.
            self.conns.next_generation(p.id);
            let c = self.conns.entry(p.id);
            c.console = None;
            c.expand_on_connect = false;
            c.connecting = None;
            self.drop_pending(p.id);
            self.close_tunnel_for_attempt(p.id);
            self.save_on_connect = self.save_on_connect.take().filter(|(id, _)| *id != p.id);
            let m = Notice::new(Msg::ConnCancelled { name: p.profile.clone() }, Level::Warning);
            self.back_to_not_connected(p.id, m.clone());
            self.status = Some(m);
        }
        self.next_prompt();
    }

    /// `Enter` in the password prompt.
    pub(super) fn prompt_entered(&mut self) {
        let Some(p) = self.overlays.take_prompt() else { return };
        let (id, pw, save, save_to) = (p.id, p.input.text().to_string(), p.save, p.save_to);
        match p.purpose {
            PromptPurpose::Tunnel => self.tunnel_prompt_answered(Some((pw, save, save_to))),
            PromptPurpose::Test(mut cfg) => {
                cfg.password = pw;
                self.start_test(*cfg);
            }
            PromptPurpose::Connect => {
                match save_to {
                    // A profile that stores its password: kept for this session, written to
                    // its store only once it connects.
                    Some(kind) => {
                        self.secrets.remember(&id.account(), &pw);
                        self.save_on_connect = save.then_some((id, kind));
                    }
                    None if self.profiles.iter().any(|c| c.id == id && c.source().kind() == SourceKind::Prompt) => {
                        self.prompted = Some((id, Secret(pw)));
                    }
                    // Keychain unavailable: this session only.
                    None => self.secrets.remember(&id.account(), &pw),
                }
                self.connect(id);
                self.conns.entry(id).prompted = true;
            }
        }
        self.next_prompt();
    }

    /// A password command finished for profile `id`'s attempt in progress.
    pub(super) fn on_resolved(&mut self, id: ProfileId, result: Result<Secret, SourceError>) {
        if self.conns.get(id).is_none_or(|c| c.connecting.is_none()) {
            return;
        }
        let Some(conn) = self.profile(id).cloned() else { return };
        match result {
            Ok(Secret(pw)) => self.start_connect(conn, pw),
            Err(e) => self.source_failed(id, e),
        }
    }

    /// The password source of profile `id` failed: nothing was sent to the server. The
    /// profile's node and the status bar say which source failed and why.
    pub(super) fn source_failed(&mut self, id: ProfileId, e: SourceError) {
        self.clear_for_attempt(id);
        let m = Notice::new(self.source_error(&e), Level::Error);
        self.attempt_failed(id, m.clone());
        self.status = Some(m);
    }

    pub(super) fn on_test_source(&mut self, seq: u64, error: SourceError) {
        let Some(t) = self.conn_test.as_mut() else { return };
        if t.seq != seq || t.state != TestState::Running {
            return;
        }
        t.abort = None;
        t.state = TestState::Source(error);
        self.report_test();
    }

    /// Test `c` with its source's password: stored and environment passwords at once, a command
    /// inside the test task, `prompt` after asking.
    pub(super) fn test_with_source(&mut self, mut c: ConnectionConfig) {
        match self.plan_password(&c) {
            Plan::Ready(pw) => {
                c.password = pw;
                self.start_test(c);
            }
            Plan::Command(cmd) => self.start_test_with_command(c, cmd),
            Plan::Keychain { account, legacy } => self.test_with_keychain(c, account, legacy),
            Plan::Prompt => {
                let every = Notice::new(Label::PromptPasswordEveryTime, Level::Info);
                self.open_prompt(&c.clone(), every, PromptPurpose::Test(Box::new(c)));
            }
            Plan::Failed(e) => {
                self.start_test(c);
                if let Some(t) = self.conn_test.as_mut() {
                    t.state = TestState::Source(e);
                }
                self.report_test();
            }
        }
    }

    // ── saving the form ─────────────────────────────────────────────────────

    /// `Ctrl+S` in the form. A profile whose stored password would move or be removed (its
    /// source changes from the keychain or the secrets file) asks first.
    pub(super) fn save_form(&mut self) {
        if self.overlays.form().is_some_and(ProfileForm::is_tunnel) {
            return self.save_tunnel_form();
        }
        if self.overlays.form().is_some_and(ProfileForm::is_environment) {
            return self.save_environment_form();
        }
        if self.overlays.form().is_some_and(ProfileForm::is_session) {
            return self.save_session_form();
        }
        let adopt_confirmed = std::mem::take(&mut self.env_adopt_confirmed);
        let Some(form) = self.overlays.form_mut().filter(|f| !f.saving) else { return };
        form.attempted = true;
        let editing = form.editing;
        let profiles = &self.profiles;
        let taken = |n: &str| profiles.iter().enumerate().any(|(i, p)| p.name == n && Some(i) != editing);
        let errors = form.errors(taken);
        if !errors.is_empty() || form.dsn_problem.is_some() {
            if errors.iter().any(|(f, _)| *f == super::profiles::Field::SessionSql) {
                self.flash(Notice::new(Label::FormStatementsNotSaved, Level::Warning));
            }
            return;
        }
        // A change of where the profile connects disconnects it: refused while that would end
        // something of a tab's (the form stays open, with its edits).
        let p = form.to_profile();
        if let Some(m) = self.closed_save_notice(&p) {
            return self.flash(m);
        }
        if self.connect_change_refused(editing, &p) {
            return;
        }
        let Some(form) = self.overlays.form() else { return };
        // A preset environment picked here is written with the profile: other profiles that
        // already name it (while no environment has that name) would take its rules. Asked first.
        let (made_env, id) = (form.made_environment().cloned(), form.profile_id());
        if !adopt_confirmed && let Some(e) = made_env {
            let users = self.environment_adopters(&e.name, Some(id));
            if !users.is_empty() {
                return self.ask_adopt_environment(&e, users);
            }
        }
        let Some(form) = self.overlays.form() else { return };
        // One move at a time: the database password's (a change of its storage), then (another
        // save) the tunnel secret's into a preset made of the profile's own tunnel.
        if form.made_preset().is_some() && form.original_source().is_some_and(|from| from != form.source) {
            return self.flash(Notice::new(Label::TunnelSaveAsWithSourceChange, Level::Warning));
        }
        // The same for an environment preset picked here, which is written with the profile.
        if form.made_environment().is_some() && form.original_source().is_some_and(|from| from != form.source) {
            return self.flash(Notice::new(Label::EnvPresetWithSourceChange, Level::Warning));
        }
        // A preset of the same name made since the form opened ("save as tunnel preset").
        if let Some(name) = form.made_preset().map(|p| p.name)
            && self.presets.iter().any(|p| datarig_core::profile::tunnel::same_name(&p.name, &name))
        {
            return self.flash(Notice::new(Msg::TunnelNameTaken { name }, Level::Warning));
        }
        // The tunnel's secret is written (or moved out of a store it left) once the profile is
        // saved; made into a preset, it moves to the preset (`apply_form`).
        let (id, typed, new) = (form.profile_id(), form.ssh_typed_secret(), form.to_profile().ssh);
        let old = editing.and_then(|i| self.profiles.get(i)).and_then(|p| p.ssh.clone());
        // Made into a preset, the tunnel would leave its secret behind while none can be stored.
        if form.made_preset().is_some_and(|t| super::tunnel::secret_store(Some(&t.settings)).is_some())
            && super::tunnel::secret_store(old.as_ref()).is_some()
            && let Some(m) = self.secret_move_refused()
        {
            return self.flash(m);
        }
        self.pending_tunnel_secret =
            (!form.new_preset_picked()).then_some(super::tunnel::FormSecret { id, old, new, typed });
        let Some(form) = self.overlays.form() else { return };
        let (from, to) = (form.original_source(), form.source);
        match from {
            Some(from) if from != to && from.stores_secret() => {
                let name = form.to_profile().name;
                let (from_t, to_t) = (self.source_text(from), self.source_text(to));
                let text = if to.stores_secret() {
                    Msg::SourceChangeMove { name, from: from_t, to: to_t }
                } else {
                    Msg::SourceChangeRemove { name, from: from_t, to: to_t }
                };
                self.pending_save = true;
                self.overlays.push(Overlay::Confirm(Confirm {
                    title: Label::SourceChangeTitle,
                    text,
                    details: Vec::new(),
                    keys: Label::SourceChangeKeys,
                    action: ConfirmAction::ChangeSource,
                    folder: None,
                    path: None,
                    tx: None,
                    statement: None,
                    buttons: Default::default(),
                }));
            }
            _ => self.apply_form(),
        }
    }

    /// The source change was confirmed (`yes`) or not.
    pub(super) fn source_change_answered(&mut self, yes: bool) {
        if std::mem::take(&mut self.pending_save) && yes {
            self.apply_form();
        } else {
            self.pending_tunnel_secret = None;
        }
    }

    /// Save the form: the profile, and its password in its store. A changed source goes through
    /// [`source::switch_copy`] (new copy written and checked, config saved, then the old copy
    /// removed); on failure the form stays open and nothing is removed.
    pub(super) fn apply_form(&mut self) {
        let Some(form) = self.overlays.form() else { return };
        let editing = form.editing;
        let mut p = form.to_profile();
        // Checked again where it is applied: a run that waited may have started meanwhile.
        if self.connect_change_refused(editing, &p) {
            self.pending_tunnel_secret = None;
            return;
        }
        // The tunnel's secret changes its store: written there first.
        if let (None, Some(s)) = (&self.tunnel_copy, &self.pending_tunnel_secret)
            && let (Some(from), Some(to)) =
                (super::tunnel::secret_store(s.old.as_ref()), super::tunnel::secret_store(s.new.as_ref()))
            && from != to
        {
            let (account, typed) = (datarig_core::profile::ssh::SshSettings::account(s.id), s.typed.clone());
            return self.copy_tunnel_secret(account, from, to, typed);
        }
        let Some(form) = self.overlays.form() else { return };
        // "Save as tunnel preset": the preset is saved with the profile (one write), then the
        // profile's tunnel secret moves to it, from the store it is in as saved (the form may
        // have changed it) to the one the preset keeps it in.
        let made = form.made_preset();
        // An environment preset picked in the form is written with the profile, the same way.
        let made_env = form.made_environment().cloned();
        let store = |s: &datarig_core::profile::ssh::SshSettings| {
            Some(s.source().kind()).filter(|k| s.auth.has_secret() && k.stores_secret())
        };
        let secret_move = made.as_ref().map(|t| super::presets::SecretMove {
            name: t.name.clone(),
            from_kind: editing.and_then(|i| self.profiles[i].ssh.as_ref()).and_then(store),
            to_kind: store(&t.settings),
            from: datarig_core::profile::ssh::SshSettings::account(p.id),
            to: t.id.account(),
            typed: form.typed_bastion_secret(),
        });
        let pw = form.password.text().to_string();
        let keep_unread = pw.is_empty() && form.password_unread;
        let from = form.original_source().unwrap_or(form.source);
        let to = form.source;
        let account = p.id.account();
        if editing.is_some() && from != to {
            // Refused with a preset to make (`save_form`): never both in one save.
            if made.is_some() || made_env.is_some() {
                return;
            }
            return self.apply_source_change(editing, p, from, to, &pw);
        }
        // The passwords are written once the profile is saved, the keychain's on a worker.
        let mut in_file = false;
        let mut keychain: Option<Option<(String, bool)>> = None;
        if to == SourceKind::Keychain && !keep_unread {
            let plaintext = editing.map(|i| self.profiles[i].password.clone()).filter(|p| !p.is_empty());
            if pw.is_empty() {
                keychain = self.keychain_ok().then_some(None);
            } else {
                // A plaintext password in the file stays there until the keychain has this one.
                if let Some(old) = &plaintext {
                    p.password = old.clone();
                }
                keychain = Some(Some((pw.clone(), plaintext.is_some())));
            }
        } else if to.stores_secret() && !keep_unread {
            in_file = true;
            // A plaintext password in the file stays there until the store has this one.
            if !pw.is_empty() {
                p.password = editing.map(|i| self.profiles[i].password.clone()).unwrap_or_default();
            }
        } else if keep_unread && editing.is_some_and(|i| !self.profiles[i].password.is_empty()) {
            p.password = editing.map(|i| self.profiles[i].password.clone()).unwrap_or_default();
        }
        // A password alone is saved for the connection as this window shows it, or not at all.
        let bastion = self.pending_tunnel_secret.as_ref().is_some_and(|s| s.typed.is_some());
        if editing.is_some() && (in_file || keychain.is_some() || bastion) {
            self.config_base.secret_of(p.id.to_string());
        }
        // The list first, and what follows from the change (its sessions end) once it is saved.
        let before = (self.presets.clone(), self.policies.clone(), self.folders.clone());
        if let Some(t) = made.clone() {
            self.presets.push(t);
            self.presets.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        }
        if let Some(e) = made_env.clone() {
            self.policies.environments_mut().push(e);
        }
        let old = editing.map(|i| std::mem::replace(&mut self.profiles[i], p.clone()));
        if old.is_none() {
            self.profiles.push(p.clone());
        }
        if let Some(f) = p.folder_path() {
            self.folders.insert(&f);
        }
        let saved = self.try_persist();
        let p = match (editing, old) {
            (Some(i), Some(old)) => std::mem::replace(&mut self.profiles[i], old),
            _ => self.profiles.pop().unwrap_or(p),
        };
        let mut not_written = None;
        let mut saved = match saved {
            Ok(n) => n,
            // A config file that is not to be written (its folder read-only): for this run. Not when a
            // secret changes its store with it: the next start looks for it where the file says, and this
            // run where it would not be.
            Err(fault)
                if fault.never_writable() && made.is_none() && made_env.is_none() && self.tunnel_copy.is_none() =>
            {
                not_written = Some(self.fault_text("config.save_failed", &fault));
                None
            }
            Err(fault) => {
                // Nothing changed, and the form stays open with what was typed. (The preset or the
                // environment and the profile naming it go together, or not at all.)
                (self.presets, self.policies, self.folders) = before;
                self.pending_tunnel_secret = None;
                let error = self.fault_text("config.save_failed", &fault);
                return self.flash(Notice::new(Msg::ConfigSaveFailed { error }, Level::Error));
            }
        };
        let idx = self.put_profile(editing, p.clone());
        self.keep();
        // Its passwords are not left in a store for a new one that is gone after quitting, nor for the
        // server that the file still has. (If the file has it as it is here, it was another change that
        // could not be written.)
        if let Some(error) = not_written
            && self.config_shows(&p.id.to_string()).is_err()
        {
            let notice = Notice::new(Msg::ConfigForThisRun { name: p.name.clone(), error }, Level::Warning);
            self.notices.push(notice.clone());
            saved = Some(notice);
            if !pw.is_empty() {
                self.secrets.remember(&account, &pw);
            }
            if let Some(typed) = self.pending_tunnel_secret.take().and_then(|s| s.typed) {
                self.secrets.remember(&datarig_core::profile::ssh::SshSettings::account(p.id), &typed);
            }
            (in_file, keychain) = (false, None);
        }
        let mut warn = None;
        let told = self.notices.len();
        let cleared = Msg::SecretRemoved { name: p.name.clone(), from: self.source_text(to) };
        if in_file && pw.is_empty() {
            self.drop_stored(to, &account, cleared.clone());
        } else if in_file {
            let stored = self.secrets.save_in(to, &account, &pw);
            // Not stored: remembered for this session only.
            warn = match p.password.is_empty() {
                true => stored.err().map(|e| self.not_stored(&p.name, false, &e)),
                false => self.plaintext_replaced(p.id, &p.name, &pw, to, stored),
            };
        }
        self.form_saved(idx);
        let msg = match (warn, saved) {
            (Some(m), _) => Some(m),
            (None, Some(m)) => Some(m),
            // What happened to a secret (removed, not stored, an old one that is still there) stays on the
            // screen.
            (None, None) if self.notices.len() > told => None,
            (None, None) => Some(Notice::new(Msg::ProfilesSaved { name: p.name.clone() }, Level::Success)),
        };
        if let Some(m) = msg {
            self.flash(m);
        }
        if let Some(m) = secret_move {
            self.move_secret_to_preset(m);
        }
        match keychain {
            Some(Some((pw, plaintext))) => self.save_to_keychain(&p, pw, AfterSave::Form { plaintext }),
            Some(None) => self.drop_stored(SourceKind::Keychain, &account, cleared),
            None => {}
        }
    }

    fn apply_source_change(
        &mut self,
        editing: Option<usize>,
        p: ConnectionConfig,
        from: SourceKind,
        to: SourceKind,
        pw: &str,
    ) {
        let Some(i) = editing else { return };
        // A conflict shows before the password is copied to its new place, not after.
        let old = std::mem::replace(&mut self.profiles[i], p.clone());
        let checked = self.check_config();
        self.profiles[i] = old;
        if let Err(fault) = checked {
            self.pending_tunnel_secret = None;
            let fault = if fault.is_config_conflict() { self.or_earlier(fault) } else { fault };
            let error = self.fault_text("source.change.failed", &fault);
            return self.flash(Notice::new(Msg::SourceChangeFailed { error }, Level::Error));
        }
        if from == SourceKind::Keychain || to == SourceKind::Keychain {
            return self.switch_with_keychain(p, from, to, pw.to_string());
        }
        let typed = Some(pw).filter(|t| !t.is_empty());
        let result = source::switch_copy(self.secrets.stores(), from, to, &p.id.account(), typed);
        self.on_switch_copied(p, from, to, result);
    }

    /// What a finished source change of profile `name` says.
    pub(super) fn switched_msg(&self, name: String, from: SourceKind, to: SourceKind, done: Switched) -> Notice {
        let (from_t, to_t) = (self.source_text(from), self.source_text(to));
        match done {
            Switched { remove_failed: Some(e), .. } => {
                let error = self.source_error(&e);
                let error = self.i18n.msg(&error).to_string();
                Notice::new(Msg::SourceChangeRemoveFailed { name, from: from_t, error }, Level::Warning)
            }
            Switched { copied: true, .. } => Notice::new(Msg::SourceChangeMoved { name, to: to_t }, Level::Success),
            Switched { removed: true, .. } => {
                Notice::new(Msg::SourceChangeRemoved { name, from: from_t }, Level::Success)
            }
            _ => Notice::new(Msg::ProfilesSaved { name }, Level::Success),
        }
    }

    /// Put the saved profile in the list (and in the active connection); its index. A profile
    /// whose driver or server changed is disconnected (its sessions are for the old one).
    pub(super) fn put_profile(&mut self, editing: Option<usize>, p: ConnectionConfig) -> usize {
        let moved = editing.and_then(|i| self.profiles.get(i)).is_some_and(|o| moves(o, &p));
        let idx = match editing {
            Some(i) => {
                self.profiles[i] = p.clone();
                i
            }
            None => {
                self.profiles.push(p.clone());
                self.profiles.len() - 1
            }
        };
        if let Some(f) = p.folder_path() {
            self.folders.insert(&f);
        }
        self.sync_profile_tabs(p.id);
        if moved {
            self.disconnect(p.id, false);
        }
        idx
    }

    /// A save of profile `p` (editing profile `editing`) that changes where it connects, while a
    /// tab on it has what the disconnect would end: refused, and said so (the form stays open).
    pub(super) fn connect_change_refused(&mut self, editing: Option<usize>, p: &ConnectionConfig) -> bool {
        let moved = editing.and_then(|i| self.profiles.get(i)).is_some_and(|o| moves(o, p));
        if !moved || !self.profile_busy(p.id) {
            return false;
        }
        self.flash(Notice::new(Label::ProfilesConnectionInUse, Level::Warning));
        true
    }

    /// A tab on profile `id` has what a disconnect would end: an open transaction, pending
    /// changes or a running statement.
    fn profile_busy(&self, id: ProfileId) -> bool {
        let mine: Vec<&Tab> = self.tabs.iter().filter(|t| t.profile == Some(id)).collect();
        mine.iter().any(|t| t.exec.tx_at_risk() || t.exec.running.is_some() || self.pending_in(Some(t.id)) > 0)
    }

    /// The tabs on profile `id` follow its driver's language (its driver may have changed).
    pub(super) fn sync_profile_tabs(&mut self, id: ProfileId) {
        let tabs: Vec<TabId> = self.tabs.iter().filter(|t| t.profile == Some(id)).map(|t| t.id).collect();
        for t in tabs {
            self.sync_tab_language(t);
        }
    }

    /// Close the form; the explorer's cursor goes to the saved profile.
    pub(super) fn form_saved(&mut self, idx: usize) {
        if let Some(s) = self.pending_tunnel_secret.take() {
            self.apply_tunnel_secret(s);
        }
        self.clear_test();
        self.overlays.close(OverlayKind::ProfileForm);
        if let Some(id) = self.profiles.get(idx).map(|p| p.id) {
            self.reveal_profile(id);
        }
    }

    // ── settings ────────────────────────────────────────────────────────────

    pub(super) fn set_default_source(&mut self, d: DefaultSource) {
        self.default_source = d;
        let saved = self.persist();
        let source = match d {
            DefaultSource::Auto => self.i18n.label(Label::ActionSecretsDefaultAuto).to_string(),
            DefaultSource::Kind(k) => self.source_text(k),
        };
        self.flash(saved.unwrap_or(Notice::new(Msg::SecretsDefaultSet { source }, Level::Info)));
    }

    /// `[secrets] macos_keychain_access`. Turning on the `security` tool asks first (any program
    /// running as the user can then read the passwords through it); `Enter` cancels.
    pub(super) fn set_keychain_access(&mut self, a: KeychainAccess) {
        if a == KeychainAccess::SecurityTool && self.prefs.keychain_access != a {
            self.confirm(
                Label::KeychainAccessTitle,
                Label::KeychainAccessWarning,
                Label::KeychainAccessKeys,
                ConfirmAction::KeychainSecurityTool,
            );
            return;
        }
        self.keychain_access_changed(a);
    }

    /// Use `a` from the next keychain call on (no restart), save it and say what it means.
    pub(super) fn keychain_access_changed(&mut self, a: KeychainAccess) {
        let before = self.prefs.keychain_access;
        let saved = self.apply_keychain_access(a);
        let said = match (before, a) {
            (KeychainAccess::Direct, KeychainAccess::SecurityTool) => {
                Notice::new(Label::KeychainAccessOn, Level::Warning)
            }
            (KeychainAccess::SecurityTool, KeychainAccess::Direct) => {
                Notice::new(Label::KeychainAccessOff, Level::Info)
            }
            _ => Notice::new(
                Msg::SettingChanged {
                    name: self.i18n.label(Label::SettingKeychainAccess).to_string(),
                    value: self.i18n.label(keychain_access_label(a)).to_string(),
                },
                Level::Info,
            ),
        };
        self.flash(saved.unwrap_or(said));
    }

    /// Use `a` from the next keychain call on and save it: what went wrong saving it, if
    /// anything.
    pub(super) fn apply_keychain_access(&mut self, a: KeychainAccess) -> Option<Notice> {
        self.prefs.keychain_access = a;
        self.secrets.stores().access.set(a);
        self.persist()
    }
}

/// The settings label of a keychain access mode.
fn keychain_access_label(a: KeychainAccess) -> Label {
    match a {
        KeychainAccess::Direct => Label::SettingKeychainAccessDirect,
        KeychainAccess::SecurityTool => Label::SettingKeychainAccessSecurityTool,
    }
}

/// Password asked at connect time: a `prompt` profile (every time), or no/wrong stored
/// password (keychain unavailable, nothing saved yet).
/// What the prompt's field is called: a label, or text a server gave (a keyboard-interactive
/// question, shown as it is).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptField {
    Label(Label),
    Text(String),
}

impl From<Label> for PromptField {
    fn from(l: Label) -> Self {
        PromptField::Label(l)
    }
}

pub struct PasswordPrompt {
    pub id: ProfileId,
    /// The profile's name (the title).
    pub profile: String,
    pub input: TextInput,
    pub error: Notice,
    /// The "save" checkbox (saved only after the connection succeeds).
    pub save: bool,
    /// The checkbox has the focus (`Tab` toggles focus, `Space` toggles the box).
    pub save_focus: bool,
    /// Where the checkbox saves to (the profile's store); `None` hides the checkbox.
    pub save_to: Option<SourceKind>,
    /// Shown instead of the checkbox when there is none.
    pub note: Label,
    /// What `Enter` does with the password.
    pub purpose: PromptPurpose,
    /// The title when it is not the profile's database password (an SSH tunnel's secret).
    pub title: Option<Msg>,
    /// The field's name.
    pub field: PromptField,
    /// Show what is typed (a keyboard-interactive question that says so).
    pub echo: bool,
    /// Where the checkbox was drawn, and the buttons (kept by the renderer, for the mouse).
    pub checkbox: ratatui::layout::Rect,
    pub buttons: overlay::Buttons,
}

/// Whether profile `o` saved as `p` connects elsewhere: another driver, server or database file.
fn moves(o: &ConnectionConfig, p: &ConnectionConfig) -> bool {
    (&o.driver, &o.host, o.port, &o.dsn, &o.path) != (&p.driver, &p.host, p.port, &p.dsn, &p.path)
}
