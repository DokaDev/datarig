//! The update check and its notice. `datarig_core::update` decides; this module asks at the
//! right moment, keeps what the answer says, and tells the user.
//!
//! * At launch, from what `update.toml` already knows: the notice of a newer release (drawn
//!   with the first frame, so it never catches keys meant for the workspace; after What's new
//!   when both are due), and whether a check is due.
//! * After the first frame, a due check: the attempt is written first (a crash or a hang still
//!   counts as the day's), then the request runs on a thread of its own, never joined: quitting
//!   never waits for it, whatever it is stuck on (a name lookup that never returns).
//! * Its answer is kept; a newer release found now is said on the status line only (the notice
//!   comes at the next launch).
//! * `:update` says what is known, and never "up to date" after a check that failed. It also names
//!   this install and the others on the `PATH`, which are looked for only then, on a thread of their
//!   own: a folder there may be on a network that does not answer.
//!
//! Nothing checks with `[updates] check = "off"`, `DATARIG_NO_UPDATE_CHECK`, `CI`, in a debug
//! build (unless a test gave its own fetcher), without a state directory, with an
//! `update.toml` that cannot be read, or in a second instance.
//!
//! What this install showed and what the user answered is kept for it alone ([`update::Own`]), also
//! by a second instance, which may be another install. What's new and the notice are taken in the
//! file, so two windows of one install do not both show them: the notice right before it is drawn for
//! the first time ([`App::notice_shows`]), so one that nobody saw is not taken.

use super::overlay::{Buttons, Overlay, OverlayKind};
use super::{App, AppEvent, Level, Notice};
use datarig_core::config::part::Careful;
use datarig_core::config::{UpdateCheck, WhatsNewSetting};
use datarig_core::update::install::on_path::{OnPath, on_path, path_var};
use datarig_core::update::install::{Found, Install, cargo_home};
use datarig_core::update::proxy::{self, Proxy, Vars};
use datarig_core::update::{self, Answer, Cache, Decision, Off, Outcome, Start, State, Switches, Version};
use datarig_i18n::{Label, Msg};
use datarig_update::{Fetch, Https};
use jiff::Timestamp;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the app knows of the update check this run.
#[derive(Default)]
pub struct Updates {
    /// No check and no notice this run (what measures the app in-process sets it).
    pub paused: bool,
    /// The request; tests give a fake. `None`: the real one, made when a check is due (never in
    /// a debug build).
    pub fetch: Option<Arc<dyn Fetch>>,
    /// The switches of this run (`None` before launch).
    pub switches: Option<Switches>,
    /// What launch decided.
    pub decision: Option<Decision>,
    /// A check of this run is on its way.
    pub running: bool,
    /// The notice waits for What's new to close.
    pub pending: bool,
    /// The installs on the `PATH` are looked for.
    pub looking: bool,
    /// This install, looked for once (tests set it).
    pub installed: OnceCell<Option<Found>>,
}

/// The update notice, or what `:update` says without a newer version.
#[derive(Clone, Debug)]
pub struct UpdateNotice {
    /// The newer version; the running one when none is known.
    pub version: Version,
    /// What is known of the check, when no newer version is.
    pub status: Option<Msg>,
    /// This install and the others on the `PATH` (`:update`).
    pub installs: Option<Installs>,
    pub running: Version,
    /// The release's one line, when known.
    pub summary: Option<String>,
    pub install: Install,
    /// It opened by itself and was not drawn yet: it is still to be taken.
    pub untaken: bool,
    /// The button `Enter` presses, of [`UpdateNotice::answers`].
    pub focus: usize,
    pub buttons: Buttons,
}

impl UpdateNotice {
    /// The buttons. Without a newer version there is nothing to skip.
    pub fn answers(&self) -> &'static [NoticeAnswer] {
        if self.status.is_some() { &NoticeAnswer::ALL[..1] } else { &NoticeAnswer::ALL }
    }
}

/// The installs that `:update` names.
#[derive(Clone, Debug)]
pub struct Installs {
    pub this: Found,
    /// The program that runs.
    pub program: PathBuf,
    /// `None`: still looked for.
    pub on_path: Option<OnPath>,
    /// The user's home folder, for `~`.
    pub home: Option<PathBuf>,
}

/// What a press on the notice does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeAnswer {
    /// Close: told again after a week.
    Close,
    /// Not told about this version again.
    Skip,
    /// No more checks.
    TurnOff,
}

impl NoticeAnswer {
    pub const ALL: [NoticeAnswer; 3] = [NoticeAnswer::Close, NoticeAnswer::Skip, NoticeAnswer::TurnOff];
}

impl App {
    /// Now, as the wall clock says.
    fn utc_now(&self) -> Timestamp {
        datarig_core::local_time::timestamp((self.wall)())
    }

    /// The process's proxy variables (upper case first).
    fn proxy_vars(&self) -> Vars {
        let get = |upper: Option<String>, lower: Option<String>| upper.filter(|v| !v.is_empty()).or(lower);
        Vars {
            https_proxy: get((self.env)("HTTPS_PROXY"), (self.env)("https_proxy")),
            all_proxy: get((self.env)("ALL_PROXY"), (self.env)("all_proxy")),
            no_proxy: get((self.env)("NO_PROXY"), (self.env)("no_proxy")),
        }
    }

    /// This install.
    fn installed(&self) -> Option<&Found> {
        self.updates.installed.get_or_init(|| Found::current(self.cargo_home().as_deref())).as_ref()
    }

    fn cargo_home(&self) -> Option<PathBuf> {
        let home = (self.env)("HOME").or_else(|| (self.env)("USERPROFILE")).map(PathBuf::from);
        cargo_home((self.env)("CARGO_HOME").map(PathBuf::from), home)
    }

    /// This install, and a search for the others on the `PATH`, unless one is going on: its answer comes
    /// as [`AppEvent::InstallsFound`].
    fn installs(&mut self) -> Option<Installs> {
        let this = self.installed()?.clone();
        let program = std::env::current_exe().unwrap_or_else(|_| this.home.clone());
        let mut installs = Installs { this: this.clone(), program: program.clone(), on_path: None, home: self.home() };
        let path = path_var((self.env)("PATH"), std::env::var_os("PATH"));
        let cargo = self.cargo_home();
        let look = move || on_path(&path, &this, &program, cargo);
        let Some(tx) = self.tx.clone() else {
            installs.on_path = Some(look());
            return Some(installs);
        };
        if !self.updates.looking {
            // Detached, as the check: quitting does not wait for it.
            let looks = std::thread::Builder::new().name("installs".into()).spawn(move || {
                let _ = tx.send(AppEvent::InstallsFound(look()));
            });
            self.updates.looking = looks.is_ok();
        }
        Some(installs)
    }

    /// The installs on the `PATH` were found.
    pub(super) fn installs_found(&mut self, found: OnPath) {
        self.updates.looking = false;
        if let Some(i) = self.overlays.update_notice_mut().and_then(|n| n.installs.as_mut()) {
            i.on_path = Some(found);
        }
    }

    /// The folder that what is kept for this install is kept by.
    fn install_home(&self) -> Option<&Path> {
        self.installed().map(|f| f.home.as_path())
    }

    /// Today in UTC, `YYYY-MM-DD`.
    pub(super) fn today(&self) -> String {
        self.utc_now().strftime("%Y-%m-%d").to_string()
    }

    /// This start of this install, on the day `today`.
    pub(super) fn this_start<'a>(&self, today: &'a str) -> Start<'a> {
        Start {
            running: Version::running(),
            existing: self.tips.existed || self.tips.usage.onboarding_done,
            on: self.prefs.whats_new == WhatsNewSetting::On,
            later: self.onboarding_shown(),
            today,
        }
    }

    /// `update.toml`, as this install sees it.
    pub(super) fn update_cache(&self) -> Cache {
        Cache::load(&self.paths, self.install_home())
    }

    /// Whether the config file lets a server be asked: not either while `[updates]` has something that is
    /// not known here.
    fn update_check_on(&self) -> bool {
        self.prefs.update_check == UpdateCheck::On && self.careful(Careful::Updates).is_none()
    }

    /// Launch (after What's new): the notice from what is known, and whether to check.
    pub(super) fn updates_at_launch(&mut self) {
        // With a config that has errors, the setting is not known: no check, no notice.
        if self.config_broken || self.updates.paused {
            return;
        }
        let set = |v: Option<String>| v.is_some_and(|v| !v.is_empty());
        let mut sw = Switches::new(
            self.update_check_on(),
            set((self.env)("DATARIG_NO_UPDATE_CHECK")),
            set((self.env)("CI")),
            !self.read_only,
        );
        // A fetcher a test gave never reaches the network: the debug build's switch is its.
        sw.debug_build &= self.updates.fetch.is_none();
        let cache = self.update_cache();
        let now = self.utc_now();
        self.updates.switches = Some(sw);
        self.updates.decision = Some(update::decide(now, &cache, &sw));
        // Not over the welcome panel's first steps: the next launch tells.
        if self.onboarding_shown() {
            return;
        }
        if update::tells(now, &cache, &sw)
            && cache.state().is_some_and(|s| s.to_tell(now, &Version::running()).is_some())
        {
            if self.overlays.is_open(OverlayKind::WhatsNew) {
                self.updates.pending = true;
            } else {
                self.open_notice_by_itself();
            }
        }
    }

    /// The notice opens by itself, if it is still to be told.
    fn open_notice_by_itself(&mut self) {
        let (now, cache) = (self.utc_now(), self.update_cache());
        if let Some(v) = cache.state().and_then(|s| s.to_tell(now, &Version::running())) {
            self.open_update_notice(v, &cache, true, None, None);
        }
    }

    /// The notice is about to be drawn, on a screen that is large enough: whether it shows. Before the
    /// first time it is taken in the file; if another window of this install has taken it since it
    /// opened here, it closes. Where the file cannot be written it shows all the same.
    pub fn notice_shows(&mut self) -> bool {
        let Some(n) = self.overlays.update_notice_mut() else { return false };
        if !std::mem::take(&mut n.untaken) {
            return true;
        }
        let (now, running) = (self.utc_now(), Version::running());
        let shows = self.change_update_state(|s| s.take_notice(now, &running)).is_none_or(|(_, taken)| taken.is_some());
        if !shows {
            self.overlays.close(OverlayKind::UpdateNotice);
        }
        shows
    }

    /// The first frame is drawn: a due check starts.
    pub(super) fn updates_after_first_frame(&mut self) {
        if self.updates.decision != Some(Decision::Due) || self.updates.running {
            return;
        }
        self.updates.decision = Some(Decision::NotDue);
        let Some(tx) = self.tx.clone() else { return };
        let now = self.utc_now();
        // The attempt is kept before anything is sent; if it cannot be, nothing is sent (the
        // interval could not be kept).
        let Some((state, ())) = self.change_update_state(|s| s.claim(now)) else { return };
        // A proxy that cannot be used: no request at all, never a direct one.
        let proxy = proxy::for_host(&self.proxy_vars(), update::HOST);
        if proxy == Proxy::Unsupported {
            return self.update_answered(Answer::Failed(Outcome::Proxy));
        }
        let fetch = match self.updates.fetch.clone() {
            Some(f) => f,
            None => match Https::new(&proxy) {
                Some(h) => Arc::new(h) as Arc<dyn Fetch>,
                None => return self.update_answered(Answer::Failed(Outcome::Proxy)),
            },
        };
        self.updates.running = true;
        let etag = state.etag;
        // Detached: never joined, so quitting does not wait for it.
        let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
            let answer = fetch.fetch(etag.as_deref());
            let _ = tx.send(AppEvent::UpdateChecked(answer));
        });
        if spawned.is_err() {
            self.updates.running = false;
        }
    }

    /// The check answered.
    pub(super) fn update_answered(&mut self, answer: Answer) {
        self.updates.running = false;
        let found = match &answer {
            Answer::Release(r, _) => Some(r.version),
            _ => None,
        };
        let Some((state, ())) = self.change_update_state(|s| s.record(answer.clone())) else { return };
        if let Some(v) = found
            && v > Version::running()
            && !v.is_rc()
            && state.own.is_none_or(|o| o.skipped != Some(v))
        {
            self.flash(Notice::new(Msg::UpdateFound { version: v.to_string() }, Level::Info));
        }
    }

    /// Change `update.toml` with `change`, as it is at that moment ([`update::change`]): what it says
    /// then, and what `change` answered. `None`, nothing written, when it cannot be read or written.
    /// A second instance may change it too, but for what only the one that checks writes.
    pub(super) fn change_update_state<T>(&mut self, change: impl FnMut(&mut State) -> T) -> Option<(State, T)> {
        let Cache::Known(path, _) = self.update_cache() else { return None };
        match update::change(&path, self.install_home(), change) {
            Ok(changed) => Some(changed),
            Err(e) => {
                datarig_core::fault::ErrorLog::new(self.paths.errors_log())
                    .record("update.save", &datarig_core::fault::Fault::io(&e));
                None
            }
        }
    }

    /// Whether the user is still to be told that writes to SQLite files wait for a commit: once in
    /// each install, where an older version may have run ([`State::sqlite_waits_to_tell`]; once per run
    /// where `update.toml` cannot be written).
    fn sqlite_waits_to_tell(&mut self) -> bool {
        if std::mem::replace(&mut self.sqlite_waits_told, true) {
            return false;
        }
        let today = self.today();
        let start = self.this_start(&today);
        let tell = match self.update_cache() {
            Cache::Known(_, s) => s.sqlite_waits_to_tell(&start),
            // Nothing says that no older version ran.
            Cache::Unreadable(_) => true,
            Cache::NoStateDir => start.existing,
        };
        if !tell {
            return false;
        }
        // Another window of this install may have said it just now.
        self.change_update_state(|s| s.take_sqlite_waits(&start)).is_none_or(|(_, told)| told)
    }

    /// Says in tab `id`'s Messages, once, that writes to SQLite files wait for a commit: when what
    /// ran in it is over and a transaction opened for manual commit is there to end.
    pub(super) fn tell_sqlite_waits(&mut self, id: super::TabId) {
        let waits = self.tabs.get(id).is_some_and(|t| {
            let e = &t.exec;
            let manual = e.tx.as_ref().is_some_and(|x| x.manual);
            // A run that failed takes the transaction it opened with it, which is said after.
            let stands = e.run.statements.iter().all(|s| s.outcome.succeeded());
            e.running.is_none() && e.ending.is_none() && e.user_tx() && manual && stands && self.on_file(t)
        });
        if waits
            && self.sqlite_waits_to_tell()
            && let Some(t) = self.tabs.get_mut(id)
        {
            t.exec.run.notes.push(Notice::new(Label::TxFileWaits, Level::Warning));
        }
    }

    fn open_update_notice(
        &mut self,
        version: Version,
        cache: &Cache,
        untaken: bool,
        status: Option<Msg>,
        installs: Option<Installs>,
    ) {
        let summary = cache.state().filter(|s| s.latest == Some(version)).and_then(|s| s.summary.clone());
        let notice = UpdateNotice {
            version,
            status,
            installs,
            running: Version::running(),
            summary,
            install: self.installed().map_or(Install::Other, |f| f.install.clone()),
            untaken,
            focus: 0,
            buttons: Buttons::default(),
        };
        self.overlays.close(OverlayKind::UpdateNotice);
        // At launch, or once What's new closed, it opens by itself, over the new-profile form
        // the launch opens; `:update` opens it at once.
        match self.overlays.in_background() {
            true => self.overlays.push_own(Overlay::UpdateNotice(notice), true),
            false => self.overlays.push(Overlay::UpdateNotice(notice)),
        }
    }

    /// What's new closed: the notice that waited for it, which opens by itself.
    pub(super) fn whats_new_closed(&mut self) {
        if std::mem::take(&mut self.updates.pending) {
            self.by_itself(Self::open_notice_by_itself);
        }
    }

    /// Keys of the notice: `Enter` presses the focused button (Close at first), `Esc` and `q`
    /// close, `s` skips this version, `o` turns the checks off; `Tab`, the arrows and `h`/`l`
    /// move the focus.
    pub(super) fn update_notice_key(&mut self, key: KeyEvent, repeat: bool) {
        let Some(n) = self.overlays.update_notice_mut() else { return };
        let count = n.answers().len();
        match key.code {
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => n.focus = (n.focus + 1) % count,
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => n.focus = (n.focus + count - 1) % count,
            _ if repeat => {}
            KeyCode::Enter => {
                let a = n.answers()[n.focus];
                self.update_notice_answer(a);
            }
            KeyCode::Esc | KeyCode::Char('q') => self.update_notice_answer(NoticeAnswer::Close),
            KeyCode::Char('s' | 'o') if count == 1 => {}
            KeyCode::Char('s') => self.update_notice_answer(NoticeAnswer::Skip),
            KeyCode::Char('o') => self.update_notice_answer(NoticeAnswer::TurnOff),
            _ => {}
        }
    }

    /// The notice was answered with `a`.
    pub(super) fn update_notice_answer(&mut self, a: NoticeAnswer) {
        let Some(n) = self.overlays.update_notice() else { return };
        let (version, newer) = (n.version, n.status.is_none());
        self.overlays.close(OverlayKind::UpdateNotice);
        if !newer {
            return;
        }
        let now = self.utc_now();
        match a {
            NoticeAnswer::Close => {
                self.change_update_state(|s| s.remind(version, now));
            }
            NoticeAnswer::Skip => {
                // Said only once kept; else why it was not (it would come back at the next launch).
                let kept = self.change_update_state(|s| s.skip(version)).is_some_and(|(s, ())| s.own.is_some());
                let msg = match kept {
                    true => Notice::new(Msg::UpdateSkipped { version: version.to_string() }, Level::Info),
                    false => {
                        let path = self.paths.update_file().map(|p| p.display().to_string()).unwrap_or_default();
                        let read = self.update_cache().state().is_some_and(|s| s.own.is_some());
                        let why =
                            if read { Msg::UpdateNotSkipped { path } } else { Msg::UpdateNotSkippedUnread { path } };
                        Notice::new(why, Level::Warning)
                    }
                };
                self.flash(msg);
            }
            NoticeAnswer::TurnOff => {
                self.prefs.update_check = UpdateCheck::Off;
                // What saving said (it could not be saved, say) is shown in place of the
                // confirmation: off only for this run must not read as off for good.
                let saved = self.persist();
                self.flash(saved.unwrap_or_else(|| Notice::new(Label::UpdateChecksOff, Level::Info)));
            }
        }
    }

    /// `:update`: the notice when a newer release is known, else what is known, in words; and the
    /// installs.
    pub(super) fn show_update_status(&mut self) {
        let cache = self.update_cache();
        let running = Version::running();
        if let Some(latest) = cache.state().and_then(|s| s.latest).filter(|l| *l > running && !l.is_rc()) {
            let installs = self.installs();
            return self.open_update_notice(latest, &cache, false, None, installs);
        }
        let (msg, installs) = (self.update_status(&cache, &running), self.installs());
        self.open_update_notice(running, &cache, false, Some(msg), installs);
    }

    /// What is known of the update check, in words.
    pub fn update_status(&self, cache: &Cache, running: &Version) -> Msg {
        let mut sw = self.updates.switches.unwrap_or_else(|| Switches::new(true, false, false, !self.read_only));
        // The setting as it is now (`:set` or the settings screen may have changed it).
        sw.config_on = self.update_check_on();
        let off = match update::decide(self.utc_now(), cache, &sw) {
            Decision::Off(o) => Some(o),
            _ => None,
        };
        let label = |l: Label| Msg::Label(l);
        match off {
            Some(Off::Env) => return label(Label::UpdateStatusOffEnv),
            Some(Off::Config) => {
                return match self.careful(Careful::Updates) {
                    Some((key, line)) => Msg::UpdateStatusOffUnread { key, line },
                    None => label(Label::UpdateStatusOffConfig),
                };
            }
            Some(Off::Ci) => return label(Label::UpdateStatusOffCi),
            Some(Off::DebugBuild) => return label(Label::UpdateStatusOffDebug),
            Some(Off::NoStateDir) => return label(Label::UpdateStatusNoStateDir),
            Some(Off::Unreadable) => {
                let path = self.paths.update_file().map(|p| p.display().to_string()).unwrap_or_default();
                return Msg::UpdateStatusUnreadable { path };
            }
            // A second instance reads what the other one learnt.
            Some(Off::SecondInstance) | None => {}
        }
        let Some(s) = cache.state() else { return label(Label::UpdateStatusNotYet) };
        let Some(at) = s.last_attempt else { return label(Label::UpdateStatusNotYet) };
        let age = self.update_age(at);
        let why = match s.result {
            Some(Outcome::Ok | Outcome::NotModified) => {
                return Msg::UpdateStatusUpToDate { version: running.to_string(), age };
            }
            None if self.updates.running => return label(Label::UpdateStatusChecking),
            None => Label::UpdateWhyUnfinished,
            Some(Outcome::Unreachable) => Label::UpdateWhyUnreachable,
            Some(Outcome::TimedOut) => Label::UpdateWhyTimedOut,
            Some(Outcome::Tls) => Label::UpdateWhyTls,
            Some(Outcome::Proxy) => Label::UpdateWhyProxy,
            Some(Outcome::RateLimited) => Label::UpdateWhyRateLimited,
            Some(Outcome::BadAnswer) => Label::UpdateWhyBadAnswer,
            Some(Outcome::Other) => Label::UpdateWhyOther,
        };
        Msg::UpdateStatusNotChecked { why: self.i18n.label(why).to_string(), age }
    }

    /// How long ago `at` was, in words.
    fn update_age(&self, at: Timestamp) -> String {
        let millis = self.utc_now().duration_since(at).as_millis().max(0) as u128;
        self.age_text(millis)
    }
}
