//! The update check with a fake request that counts its calls: when it asks (after the first
//! frame, once a day), each switch that turns it off (zero calls), what is kept in
//! `update.toml`, the notice and its answers, `:update`'s words, and the notice's look.
use crate::common;
use common::*;
use datarig_core::config::{Config, UpdateCheck};
use datarig_core::paths::Paths;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_core::update::install::{CondaTool, Found, Install, Tap};
use datarig_core::update::{self, Answer, Outcome, Release, Version};
use datarig_i18n::{Label, Lang, Msg};
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{AppEvent, Startup};
use datarig_update::Fetch;
use ratatui::crossterm::event::KeyCode;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

/// A request that answers `answer` (after `delay`) and counts its calls and the tags it got.
struct FakeFetch {
    calls: AtomicUsize,
    etags: Mutex<Vec<Option<String>>>,
    answer: Answer,
    delay: Duration,
}

impl FakeFetch {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(FakeFetch { calls: AtomicUsize::new(0), etags: Mutex::default(), answer, delay: Duration::ZERO })
    }
    fn slow(answer: Answer, delay: Duration) -> Arc<Self> {
        Arc::new(FakeFetch { calls: AtomicUsize::new(0), etags: Mutex::default(), answer, delay })
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Fetch for FakeFetch {
    fn fetch(&self, etag: Option<&str>) -> Answer {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.etags.lock().unwrap().push(etag.map(str::to_string));
        std::thread::sleep(self.delay);
        self.answer.clone()
    }
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn newer() -> Answer {
    let r = Release { version: v("99.0.0"), date: Some("2099-01-01".into()), summary: Some("A summary.".into()) };
    Answer::Release(r, Some("W/\"t\"".into()))
}

/// A state directory (and a config file) of its own, removed at the end.
struct State(PathBuf);

impl State {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-update-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        State(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join(update::FILE)
    }
    fn state(&self) -> update::State {
        update::load(&self.file(), Some(&Found::current(None).unwrap().home)).unwrap()
    }
    fn own(&self) -> update::Own {
        self.state().own.unwrap()
    }
    fn config(&self) -> Config {
        // A profile, so launch does not open the new-connection form under the notice.
        Config { path: Some(self.0.join("config.toml")), connections: sample_profiles(), ..Default::default() }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The runtime the app's background work runs on, as the binary's.
static RT: std::sync::LazyLock<tokio::runtime::Runtime> =
    std::sync::LazyLock::new(|| tokio::runtime::Runtime::new().unwrap());

/// Launched at `state` (or without one) with `env` and `fetch`; the first frame not drawn yet.
fn launch(
    cfg: &Config,
    state: Option<&State>,
    env: &'static [(&'static str, &'static str)],
    fetch: Arc<FakeFetch>,
) -> (Harness, UnboundedReceiver<AppEvent>) {
    launch_as(None, cfg, state, env, fetch)
}

/// [`launch`] of the install in the folder `home` (`None`: the test's own).
fn launch_as(
    home: Option<&str>,
    cfg: &Config,
    state: Option<&State>,
    env: &'static [(&'static str, &'static str)],
    fetch: Arc<FakeFetch>,
) -> (Harness, UnboundedReceiver<AppEvent>) {
    let (mut app, clock) = new_app_with_clock(cfg, Lang::En);
    if let Some(home) = home {
        app.updates.installed.set(Some(Found { install: Install::Other, home: home.into(), version: None })).unwrap();
    }
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    app.set_env_lookup(Arc::new(move |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())));
    app.set_paths(Paths { data: None, state: state.map(|s| s.0.clone()) });
    app.updates.fetch = Some(fetch as Arc<dyn Fetch>);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let _rt = RT.enter();
    app.start(tx, Startup::Normal);
    let driver = FakeDriver::default();
    let h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store: Arc::new(MemoryStore::new()), clock };
    (h, rx)
}

/// The check's answer, fed to the app (at most 5 seconds).
fn answered(h: &mut Harness, rx: &mut UnboundedReceiver<AppEvent>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match rx.try_recv() {
            Ok(ev @ AppEvent::UpdateChecked(_)) => return h.app.on_app_event(ev),
            Ok(ev) => h.app.on_app_event(ev),
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => panic!("no answer: {e:?}"),
        }
    }
}

/// No answer comes (the request was not made).
fn quiet(rx: &mut UnboundedReceiver<AppEvent>) {
    std::thread::sleep(Duration::from_millis(100));
    while let Ok(ev) = rx.try_recv() {
        assert!(!matches!(ev, AppEvent::UpdateChecked(_)), "an answer came");
    }
}

#[test]
fn the_check_waits_for_the_first_frame_keeps_its_attempt_first_and_runs_once_a_day() {
    let s = State::new("once");
    let fetch = FakeFetch::slow(newer(), Duration::from_millis(300));
    let (mut h, mut rx) = launch(&s.config(), Some(&s), &[], fetch.clone());
    assert_eq!(fetch.calls(), 0, "nothing before the first frame");
    assert!(!s.file().exists() || s.state().last_attempt.is_none());
    h.app.first_frame_drawn();
    // The attempt is kept before the answer comes.
    let st = s.state();
    assert!(st.last_attempt.is_some() && st.result.is_none(), "{st:?}");
    answered(&mut h, &mut rx);
    assert_eq!(fetch.calls(), 1);
    assert_eq!(fetch.etags.lock().unwrap()[0], None);
    let st = s.state();
    assert_eq!((st.result, st.latest, st.etag.as_deref()), (Some(Outcome::Ok), Some(v("99.0.0")), Some("W/\"t\"")));
    // Found during the session: a status line, no dialog.
    assert_eq!(h.overlay_kind(), None);
    assert!(h.status(120, 24).contains("datarig 99.0.0 is out. :update for how to update"), "{}", h.status(120, 24));
    drop(h);
    // The next launch the same day: no request, and the notice from what is kept.
    let fetch2 = FakeFetch::new(newer());
    let (mut h, mut rx) = relaunch(&s.0, || launch(&s.config(), Some(&s), &[], fetch2.clone()));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::UpdateNotice));
    h.app.first_frame_drawn();
    quiet(&mut rx);
    assert_eq!(fetch2.calls(), 0);
}

#[test]
fn a_day_later_it_asks_again_with_the_tag() {
    let s = State::new("tag");
    std::fs::write(s.file(), "last_attempt = 2000-01-01T00:00:00Z\nresult = \"ok\"\netag = \"W/\\\"old\\\"\"\n")
        .unwrap();
    let fetch = FakeFetch::new(Answer::NotModified);
    let (mut h, mut rx) = launch(&s.config(), Some(&s), &[], fetch.clone());
    h.app.first_frame_drawn();
    answered(&mut h, &mut rx);
    assert_eq!(fetch.etags.lock().unwrap().as_slice(), [Some("W/\"old\"".to_string())]);
    assert_eq!(s.state().result, Some(Outcome::NotModified));
}

#[test]
fn each_switch_that_turns_it_off_makes_no_request() {
    let mut off_config = State::new("off-config").config();
    off_config.prefs.update_check = UpdateCheck::Off;
    /// What turns it off, the config, whether there is a state directory, the environment.
    type Case = (&'static str, Config, bool, &'static [(&'static str, &'static str)]);
    let cases: [Case; 5] = [
        ("config", off_config, true, &[]),
        ("env", Config::default(), true, &[("DATARIG_NO_UPDATE_CHECK", "1")]),
        ("ci", Config::default(), true, &[("CI", "true")]),
        ("no state dir", Config::default(), false, &[]),
        ("socks proxy", Config::default(), true, &[("HTTPS_PROXY", "socks5://proxy:1080")]),
    ];
    for (what, cfg, with_state, env) in cases {
        let s = State::new(&format!("off-{}", what.replace(' ', "-")));
        let fetch = FakeFetch::new(newer());
        let (mut h, mut rx) = launch(&cfg, with_state.then_some(&s), env, fetch.clone());
        h.app.first_frame_drawn();
        quiet(&mut rx);
        assert_eq!(fetch.calls(), 0, "{what}");
        if what == "socks proxy" {
            // Recorded as the proxy's, for `:update`; never a direct connection.
            assert_eq!(s.state().result, Some(Outcome::Proxy), "{what}");
        } else if with_state {
            assert!(s.state().last_attempt.is_none(), "{what}: nothing written");
        }
    }
    // `[updates]` has something that is not known here: it may be what forbids the request.
    for (tag, more, calls) in
        [("unknown", "channel = \"beta\"\n", 0), ("value", "check = \"weekly\"\n", 0), ("known", "", 1)]
    {
        let s = State::new(&format!("off-{tag}"));
        let path = s.0.join("config.toml");
        std::fs::write(&path, format!("version = 2\n\n[updates]\n{more}")).unwrap();
        let (cfg, error) = datarig_core::config::load(Some(path));
        assert!(error.is_none(), "{error:?}");
        let fetch = FakeFetch::new(newer());
        let (mut h, mut rx) = launch(&cfg, Some(&s), &[], fetch.clone());
        h.app.first_frame_drawn();
        match calls {
            0 => quiet(&mut rx),
            _ => answered(&mut h, &mut rx),
        }
        assert_eq!(fetch.calls(), calls, "{tag}");
        assert_eq!(s.state().last_attempt.is_some(), calls > 0, "{tag}");
    }
    // An update.toml that cannot be read: no request, and it is left as it is.
    let s = State::new("off-unreadable");
    std::fs::write(s.file(), "latest = 9\n").unwrap();
    let fetch = FakeFetch::new(newer());
    let (mut h, mut rx) = launch(&s.config(), Some(&s), &[], fetch.clone());
    h.app.first_frame_drawn();
    quiet(&mut rx);
    assert_eq!(fetch.calls(), 0);
    assert_eq!(std::fs::read_to_string(s.file()).unwrap(), "latest = 9\n");
    // A second instance tells and keeps the answer, and never asks.
    let s = State::new("off-second");
    std::fs::write(s.file(), "latest = \"99.0.0\"\n").unwrap();
    let _lock = datarig_core::workspace::acquire(&s.0).unwrap();
    let fetch = FakeFetch::new(newer());
    let (mut h, mut rx) = launch(&s.config(), Some(&s), &[], fetch.clone());
    assert!(h.app.read_only);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::UpdateNotice));
    h.seen();
    h.key(KeyCode::Char('s'));
    let t = h.status(200, 24);
    assert!(t.contains("Not told about datarig 99.0.0 again"), "{t}");
    assert_eq!(s.own().skipped, Some(v("99.0.0")));
    h.app.first_frame_drawn();
    quiet(&mut rx);
    assert_eq!(fetch.calls(), 0);
    assert!(s.state().last_attempt.is_none());
}

/// Two windows of one install: one of them shows the notice. Another install shows its own, and what
/// is answered there is its own.
#[test]
fn each_install_has_its_own_notice_and_shows_it_in_one_window() {
    let s = State::new("installs");
    std::fs::write(s.file(), "latest = \"99.0.0\"\n").unwrap();
    let start = |home: &str| launch_as(Some(home), &s.config(), Some(&s), &[], FakeFetch::new(newer())).0;
    let mut first = start("/brew");
    assert_eq!(first.overlay_kind(), Some(OverlayKind::UpdateNotice));
    let second = start("/brew");
    // It has opened, as nobody has seen the first one yet. The first to be drawn shows it.
    let (mut second, title) = (second, "Update available");
    assert!(second.app.read_only && second.overlay_kind() == Some(OverlayKind::UpdateNotice));
    assert!(first.screen(80, 24).contains(title));
    assert!(!second.screen(80, 24).contains(title) && second.overlay_kind().is_none());
    assert!(first.screen(80, 24).contains(title), "it stays");
    assert_eq!(start("/brew").overlay_kind(), None);
    let mut other = start("/envs/x");
    assert_eq!(other.overlay_kind(), Some(OverlayKind::UpdateNotice));
    other.seen();
    other.key(KeyCode::Char('s'));
    first.seen();
    first.key(KeyCode::Enter);
    let own = |home: &str| update::load(&s.file(), Some(std::path::Path::new(home))).unwrap().own.unwrap();
    let (brew, env) = (own("/brew"), own("/envs/x"));
    assert_eq!((brew.skipped, brew.reminded.map(|r| r.0)), (None, Some(v("99.0.0"))));
    assert_eq!(env.skipped, Some(v("99.0.0")));
    // `:update` shows it at any time, in any window.
    second.command("update");
    assert_eq!(second.overlay_kind(), Some(OverlayKind::UpdateNotice));
}

/// A window that is too small shows no notice, so it is not taken for shown.
#[test]
fn a_notice_that_nobody_saw_comes_again() {
    let s = State::new("small");
    std::fs::write(s.file(), "latest = \"99.0.0\"\n").unwrap();
    let start = || launch(&s.config(), Some(&s), &[], FakeFetch::new(newer())).0;
    let mut h = start();
    assert!(!h.screen(60, 20).contains("Update available"));
    assert_eq!(s.own().reminded, None);
    drop(h);
    // The same window made larger, and the next start.
    let mut h = relaunch(&s.0, start);
    h.screen(60, 20);
    assert!(h.screen(80, 24).contains("Update available"));
    assert_eq!(s.own().reminded.map(|r| r.0), Some(v("99.0.0")));
    drop(h);
    assert_eq!(relaunch(&s.0, start).overlay_kind(), None);
}

/// A folder that cannot be written: datarig starts as before, the notice shows, and skipping says that
/// it is not kept. What's new does not show, as it would at every start.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_written_shows_the_notice_and_says_what_is_not_kept() {
    use std::os::unix::fs::PermissionsExt;
    let s = State::new("read-only");
    let folder = |mode| std::fs::set_permissions(&s.0, std::fs::Permissions::from_mode(mode)).unwrap();
    let text = "latest = \"99.0.0\"\nseen = \"0.1.0\"\n";
    std::fs::write(s.file(), text).unwrap();
    folder(0o500);
    if std::fs::write(s.0.join("probe"), "").is_ok() {
        return folder(0o700); // root
    }
    for _ in 0..2 {
        let (mut h, _rx) = launch(&s.config(), Some(&s), &[], FakeFetch::new(newer()));
        assert_eq!(h.overlay_kind(), Some(OverlayKind::UpdateNotice));
        h.seen();
        h.key(KeyCode::Char('s'));
        let t = h.status(200, 24);
        assert!(t.contains("Not skipped: update.toml could not be") && !t.contains("Not told about"), "{t}");
    }
    folder(0o700);
    assert_eq!(std::fs::read_to_string(s.file()).unwrap(), text);
}

/// An entry that cannot be read: nothing by itself for this install, and it is not written over.
#[test]
fn an_entry_that_cannot_be_read_is_left_alone_and_said() {
    let s = State::new("damaged-entry");
    let text = "latest = \"99.0.0\"\n\n[[installs]]\npath = \"/brew\"\nseen = 1\n";
    std::fs::write(s.file(), text).unwrap();
    let (mut h, _rx) = launch_as(Some("/brew"), &s.config(), Some(&s), &[], FakeFetch::new(newer()));
    assert_eq!(h.overlay_kind(), None, "it could not be closed for good");
    h.command("update");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::UpdateNotice));
    h.key(KeyCode::Char('s'));
    let t = h.status(200, 24);
    assert!(t.contains("Not skipped: update.toml could not be read for this install"), "{t}");
    assert_eq!(std::fs::read_to_string(s.file()).unwrap(), text);
}

#[test]
fn a_debug_build_never_makes_the_real_request() {
    // Without a fetcher of a test's own, this (debug) build decides not to check at all.
    let s = State::new("debug");
    let (mut app, _clock) = new_app_with_clock(&s.config(), Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    app.set_paths(Paths { data: None, state: Some(s.0.clone()) });
    // Not the process's environment: CI services set `CI`.
    app.set_env_lookup(Arc::new(|_: &str| None));
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let _rt = RT.enter();
    app.start(tx, Startup::Normal);
    app.first_frame_drawn();
    if cfg!(debug_assertions) {
        assert_eq!(app.updates.decision, Some(update::Decision::Off(update::Off::DebugBuild)));
        assert!(!app.updates.running);
        assert!(!s.file().exists() || s.state().last_attempt.is_none());
    }
}

/// What `:update` says of the check when no newer release is known.
fn status(h: &Harness) -> String {
    let n = h.app.overlays.update_notice().expect("a dialog");
    h.app.i18n.msg(n.status.as_ref().expect("no newer release")).to_string()
}

/// Launched at `s` with `latest` already known: the notice is up.
fn with_notice(s: &State, latest: &str) -> Harness {
    std::fs::write(s.file(), format!("latest = \"{latest}\"\nsummary = \"The summary line.\"\n")).unwrap();
    let (mut h, _rx) = launch(&s.config(), Some(s), &[("DATARIG_NO_UPDATE_CHECK", "")], FakeFetch::new(newer()));
    assert_eq!(
        h.overlay_kind(),
        Some(OverlayKind::UpdateNotice),
        "{:?} {:?} {}",
        h.app.updates.decision,
        h.app.updates.switches,
        std::fs::read_to_string(s.file()).unwrap_or_default()
    );
    // It opened by itself: it takes keys once seen a moment.
    h.seen();
    h
}

#[test]
fn the_notice_closes_skips_or_turns_the_checks_off() {
    // Close: told again after a week.
    let s = State::new("close");
    let mut h = with_notice(&s, "99.0.0");
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(s.own().reminded.map(|r| r.0), Some(v("99.0.0")));
    drop(h);
    let (h, _rx) = relaunch(&s.0, || launch(&s.config(), Some(&s), &[], FakeFetch::new(newer())));
    assert_eq!(h.overlay_kind(), None, "not again within a week");
    // Skip this version.
    let s = State::new("skip");
    let mut h = with_notice(&s, "99.0.0");
    h.key(KeyCode::Char('s'));
    assert_eq!(s.own().skipped, Some(v("99.0.0")));
    assert!(h.status(120, 24).contains("Not told about datarig 99.0.0 again"), "{}", h.status(120, 24));
    // Turn the checks off: saved in the config file, and said.
    let s = State::new("turn-off");
    let mut h = with_notice(&s, "99.0.0");
    h.key(KeyCode::Char('o'));
    assert_eq!(h.app.prefs.update_check, UpdateCheck::Off);
    let text = std::fs::read_to_string(s.0.join("config.toml")).unwrap();
    assert!(text.contains("[updates]\ncheck = \"off\""), "{text}");
    assert!(h.status(120, 24).contains("Update checks are off. :set updates.check=on turns them on"));
    // The focus moves; Enter presses the focused button.
    let s = State::new("focus");
    let mut h = with_notice(&s, "99.0.0");
    h.key(KeyCode::Tab);
    h.key(KeyCode::Enter);
    assert_eq!(s.own().skipped, Some(v("99.0.0")));
}

#[test]
fn update_says_what_is_known_and_never_up_to_date_after_a_failure() {
    let say = |state: Option<&str>, env: &'static [(&'static str, &'static str)], off: bool| {
        let s = State::new("say");
        if let Some(t) = state {
            std::fs::write(s.file(), t).unwrap();
        }
        let mut cfg = s.config();
        if off {
            cfg.prefs.update_check = UpdateCheck::Off;
        }
        let (mut h, _rx) = launch(&cfg, Some(&s), env, FakeFetch::new(newer()));
        h.command("update");
        let newer = h.app.overlays.update_notice().unwrap().status.is_none();
        (newer, if newer { String::new() } else { status(&h) })
    };
    let skip = &[("DATARIG_NO_UPDATE_CHECK", "1")];
    let (_, t) = say(None, &[], true);
    assert!(t.contains("Update checks are off (updates.check)"), "{t}");
    let (_, t) = say(None, skip, false);
    assert!(t.contains("Update checks are off (DATARIG_NO_UPDATE_CHECK is set)"), "{t}");
    let (_, t) = say(None, &[("CI", "1")], false);
    assert!(t.contains("Update checks are off on CI"), "{t}");
    // The fake's clock: 2025-10-09. An answer from the day before.
    let at = "last_attempt = 2025-10-08T08:00:00Z\n";
    let (_, t) = say(Some(&format!("{at}result = \"ok\"\nlatest = \"0.1.0\"\n")), &[], false);
    assert!(t.contains(&format!("datarig {} is up to date (checked ", Version::running())), "{t}");
    assert!(t.contains("(checked 1 day ago)"), "24 hours and 53 minutes before the fake's clock: {t}");
    for (result, why) in [
        ("unreachable", "could not reach api.github.com"),
        ("timed_out", "did not answer in time"),
        ("tls", "was not trusted"),
        ("proxy", "the proxy could not be used"),
        ("rate_limited", "GitHub limits requests"),
        ("bad_answer", "could not be read"),
    ] {
        let (_, t) = say(Some(&format!("{at}result = \"{result}\"\nlatest = \"0.1.0\"\n")), &[], false);
        assert!(t.contains("Not checked: ") && t.contains(why) && !t.contains("up to date"), "{result}: {t}");
    }
    let (_, t) = say(Some(at), &[], false);
    assert!(t.contains("the last check did not finish (1 day ago)"), "{t}");
    let (_, t) = say(Some("latest = 9\n"), &[], false);
    assert!(t.contains("Not checked: update.toml could not be read"), "{t}");
    // A newer release known: the notice, even skipped or closed.
    let (shown, _) = say(Some("latest = \"99.0.0\"\nskipped = \"99.0.0\"\n"), skip, false);
    assert!(shown);
}

/// `:update` names this install and the others on the `PATH`. Nothing looks for them at the start.
#[cfg(unix)]
#[test]
fn update_names_the_installs_on_the_path() {
    use datarig_core::update::install::on_path::{Named, OnPath};
    let named = |path: &str, install: Install, version: Option<&str>| Named {
        path: path.into(),
        found: Found { install, home: path.into(), version: version.map(str::to_string) },
        script: path.contains("/w/"),
    };
    let brew = || named("/opt/homebrew/bin/datarig", Install::Homebrew(Tap::Own), Some("0.66.0"));
    let conda = || named("/home/u/envs/work/bin/datarig", Install::Conda(CondaTool::Any), Some("0.65.1"));
    let tool = || named("/home/u/a/very/long/way/to/a/folder/with/tools/of/mine/datarig", Install::Other, None);
    let script = || named("/home/u/w/datarig", Install::Other, None);
    let source = || named("/home/u/.cargo/bin/datarig", Install::Source, None);
    // Its name, what is on the PATH, whether this one is the first there, a newer release.
    let cases = [
        ("alone", vec![], true, true, false),
        ("others", vec![conda(), tool()], true, true, false),
        ("another_first", vec![conda()], true, false, true),
        ("many", vec![conda(), tool(), source(), named("/x/datarig", Install::Other, None)], true, true, true),
        ("nowhere", vec![], false, false, false),
        ("updated", vec![conda()], true, true, false),
        ("updated_brew", vec![conda()], true, true, false),
        ("looking", vec![], false, false, false),
        ("unanswered", vec![conda(), script(), tool(), source()], true, true, true),
    ];
    for (tag, others, here, first, newer) in cases {
        for lang in [Lang::En, Lang::Ko, Lang::Ja] {
            let s = State::new("look-installs");
            let mut h = with_notice(&s, "99.0.0");
            assert!(h.app.overlays.update_notice().unwrap().installs.is_none(), "not at the start");
            h.key(KeyCode::Esc);
            h.command("update");
            h.app.i18n = datarig_i18n::I18n::new(lang);
            let n = h.app.overlays.update_notice_mut().unwrap();
            (n.running, n.install) = (v("0.66.0"), Install::Conda(CondaTool::Any));
            n.summary = Some("A summary that is long. ".repeat(12));
            if !newer {
                n.status = Some(Msg::UpdateStatusUpToDate { version: "0.66.0".into(), age: "1 h".into() });
            }
            let i = n.installs.as_mut().unwrap();
            (i.this, i.program, i.home) = (brew().found, "/opt/homebrew/bin/datarig".into(), Some("/home/u".into()));
            i.on_path = Some(OnPath {
                this: here.then(brew),
                others: others.clone(),
                this_first: first,
                first_known: true,
                ..OnPath::default()
            });
            if tag.starts_with("updated") {
                let on = i.on_path.as_mut().unwrap();
                on.now = Some("0.67.0".into());
                // Another version of Homebrew's is in another folder: not by what this one was started by.
                on.start = (tag == "updated_brew").then(|| "/opt/homebrew/bin/datarig".into());
            }
            if tag == "unanswered" {
                let dead = ["/Volumes/share/bin", "/Volumes/other/bin"].map(std::path::PathBuf::from);
                let on = i.on_path.as_mut().unwrap();
                (on.unanswered, on.first_known, on.now) = (dead.to_vec(), false, Some("0.67.0".into()));
            }
            if tag == "looking" {
                i.on_path = None;
            }
            let name = format!("update_installs_{tag}_80x24");
            assert_screen!(name, lang, h.draw(80, 24));
            // Nothing is cut off at the bottom.
            let text = h.screen(80, 24);
            assert!(text.contains(&*h.app.i18n.label(Label::DialogButtonClose)), "{text}");
            if tag == "unanswered" {
                let restart = h.app.i18n.msg(&Msg::UpdateNoticeUpdated { version: "0.67.0".into() }).to_string();
                assert!(text.contains(&restart[..20.min(restart.floor_char_boundary(20))]), "{text}");
            }
        }
    }
}

/// The dialog opens at once; the installs on the `PATH` come later, or never.
#[test]
fn the_dialog_does_not_wait_for_the_path() {
    let s = State::new("looking");
    let (mut h, mut rx) = launch(&s.config(), Some(&s), &[], FakeFetch::new(newer()));
    let found = |h: &Harness| h.app.overlays.update_notice().unwrap().installs.as_ref().unwrap().on_path.is_some();
    h.command("update");
    assert!(!found(&h) && h.app.updates.looking);
    // Closed and opened again meanwhile: one search, whose answer goes to the dialog that is open.
    h.key(KeyCode::Esc);
    h.command("update");
    assert!(!found(&h));
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.app.updates.looking && Instant::now() < deadline {
        match rx.try_recv() {
            Ok(ev) => h.app.on_app_event(ev),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(found(&h) && !h.app.updates.looking);
    // One that comes when the dialog is closed goes nowhere.
    h.key(KeyCode::Esc);
    h.app.on_app_event(AppEvent::InstallsFound(Default::default()));
    assert_eq!(h.overlay_kind(), None);
}

/// Without a newer release there is nothing to skip: the dialog closes, and nothing is kept.
#[test]
fn the_dialog_without_a_newer_release_only_closes() {
    let s = State::new("status-keys");
    let (mut h, _rx) = launch(&s.config(), Some(&s), &[], FakeFetch::new(newer()));
    let before = s.own();
    for key in [KeyCode::Char('s'), KeyCode::Char('o'), KeyCode::Tab, KeyCode::Left] {
        h.command("update");
        h.key(key);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::UpdateNotice), "{key:?}");
        assert_eq!(h.app.prefs.update_check, UpdateCheck::On);
        h.key(KeyCode::Enter);
        assert_eq!(h.overlay_kind(), None);
    }
    assert_eq!(s.own(), before);
}

#[test]
fn the_notice_names_the_command_of_each_install() {
    for (install, tag) in
        [(Install::Homebrew(Tap::Own), "brew"), (Install::Source, "source"), (Install::Other, "archive")]
    {
        for (w, hh) in [(80, 24), (120, 40)] {
            for summary in [true, false] {
                if !summary && (w, hh) != (80, 24) {
                    continue;
                }
                let s = State::new("look");
                let mut h = with_notice(&s, "99.0.0");
                let n = h.app.overlays.update_notice_mut().unwrap();
                (n.install, n.running) = (install.clone(), v("0.39.0"));
                if !summary {
                    n.summary = None;
                }
                let name = format!("update_notice_{tag}{}_{w}x{hh}", if summary { "" } else { "_no_summary" });
                assert_screen!(name, Lang::En, h.draw(w, hh));
            }
        }
    }
    // Korean: the frame and words from the catalog.
    let s = State::new("look-ko");
    std::fs::write(s.file(), "latest = \"99.0.0\"\n").unwrap();
    let (mut app, _clock) = new_app_with_clock(&s.config(), Lang::Ko);
    app.set_paths(Paths { data: None, state: Some(s.0.clone()) });
    app.set_env_lookup(Arc::new(|_: &str| None));
    app.updates.fetch = Some(FakeFetch::new(newer()) as Arc<dyn Fetch>);
    app.launch(Startup::Normal);
    let text = buffer_text(&{
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| datarig_tui::screens::draw(f, &mut app)).unwrap();
        term.backend().buffer().clone()
    });
    assert!(text.contains(ko(Label::UpdateNoticeTitle)), "{text}");
    let out = ko_msg(&Msg::UpdateNoticeOut { version: "99.0.0".into(), running: Version::running().to_string() });
    assert!(text.contains(&out), "{text}");
}

/// The installs of a package manager in both languages at the smallest screen: all of the notice
/// shows, its buttons too.
#[test]
fn the_notice_of_a_package_fits_the_smallest_screen() {
    let pixi = Install::Conda(CondaTool::PixiGlobal("datarig".into()));
    let tap = Install::Homebrew(Tap::Other("some-one/tools".into()));
    for (install, tag) in [(Install::Conda(CondaTool::Any), "conda"), (pixi, "pixi_global"), (tap, "other_tap")] {
        for lang in [Lang::En, Lang::Ko, Lang::Ja] {
            let s = State::new("look-package");
            let mut h = with_notice(&s, "99.0.0");
            h.app.i18n = datarig_i18n::I18n::new(lang);
            let n = h.app.overlays.update_notice_mut().unwrap();
            (n.install, n.running) = (install.clone(), v("0.39.0"));
            assert_screen!(format!("update_notice_{tag}_80x24"), lang, h.draw(80, 24));
            let text = h.screen(80, 24);
            for l in [Label::UpdateNoticePackageLater, Label::UpdateNoticeTurnOff] {
                assert!(text.contains(&*h.app.i18n.label(l)), "{text}");
            }
        }
    }
}

/// What starts the real binary to record or measure it turns the check off, so no recording or
/// benchmark ever sends a request (a release build checks otherwise, `CI` aside).
#[test]
fn every_launcher_of_the_real_binary_turns_the_check_off() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in ["docs/demo/render.sh", "crates/bench/src/idle.rs", "crates/tui/tests/it/signals.rs"] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains("DATARIG_NO_UPDATE_CHECK"), "{file} starts datarig without DATARIG_NO_UPDATE_CHECK");
    }
    // The benchmark's app in its own process: a release build, started with an event channel.
    let apps = std::fs::read_to_string(root.join("crates/bench/src/apps.rs")).unwrap();
    assert_eq!(apps.matches(".start(tx").count(), apps.matches("updates.paused = true").count(), "apps.rs");
}

#[test]
fn update_follows_the_setting_as_it_is_now() {
    let s = State::new("follow");
    let mut cfg = s.config();
    cfg.prefs.update_check = UpdateCheck::Off;
    let (mut h, _rx) = launch(&cfg, Some(&s), &[], FakeFetch::new(newer()));
    h.command("update");
    assert!(status(&h).contains("Update checks are off (updates.check)"));
    h.key(KeyCode::Esc);
    h.command("set updates.check=on");
    h.command("update");
    let t = status(&h);
    h.key(KeyCode::Esc);
    assert!(!t.contains("are off") && t.contains("Not checked yet"), "{t}");
    h.command("set updates.check=off");
    h.command("update");
    assert!(status(&h).contains("Update checks are off (updates.check)"));
}

#[test]
fn turning_the_checks_off_says_when_the_config_could_not_be_saved() {
    let s = State::new("unsaved");
    // The config file's folder is a file: it cannot be written.
    std::fs::write(s.0.join("blocker"), "").unwrap();
    let mut cfg = s.config();
    cfg.path = Some(s.0.join("blocker").join("config.toml"));
    std::fs::write(s.file(), "latest = \"99.0.0\"\n").unwrap();
    let (mut h, _rx) = launch(&cfg, Some(&s), &[], FakeFetch::new(newer()));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::UpdateNotice));
    h.key(KeyCode::Char('o'));
    let t = h.status(200, 24);
    assert!(!t.contains("Update checks are off."), "the failure is not hidden: {t}");
}

#[test]
fn skipping_is_said_only_once_it_is_kept() {
    let s = State::new("skip-unwritable");
    let mut h = with_notice(&s, "99.0.0");
    // update.toml cannot be written now: a folder in its place.
    std::fs::remove_file(s.file()).unwrap();
    std::fs::create_dir_all(s.file()).unwrap();
    h.key(KeyCode::Char('s'));
    let t = h.status(200, 24);
    assert!(t.contains("Not skipped: update.toml could not be") && !t.contains("Not told about"), "{t}");
}

#[test]
fn a_paused_run_neither_asks_nor_tells() {
    let s = State::new("paused");
    std::fs::write(s.file(), "latest = \"99.0.0\"\n").unwrap();
    let fetch = FakeFetch::new(newer());
    let (mut app, _clock) = new_app_with_clock(&s.config(), Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    app.set_env_lookup(Arc::new(|_: &str| None));
    app.set_paths(Paths { data: None, state: Some(s.0.clone()) });
    app.updates.fetch = Some(fetch.clone() as Arc<dyn Fetch>);
    app.updates.paused = true;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    {
        let _rt = RT.enter();
        app.start(tx, Startup::Normal);
    }
    app.first_frame_drawn();
    quiet(&mut rx);
    assert_eq!(fetch.calls(), 0);
    assert!(app.overlays.update_notice().is_none());
}
