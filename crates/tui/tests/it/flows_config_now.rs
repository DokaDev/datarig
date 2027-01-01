//! The config file changes while datarig runs: whatever way a connection is opened, it goes by the file
//! as it is now. A stricter or another setting there asks, runs and opens nothing, and it is said why; a
//! display setting, or a save of this window, holds up nothing. With the event loop, as in the program.

use crate::common::*;
use datarig_core::config::load;
use datarig_core::driver::{DbError, DbEvent, ServerMessage, SessionRole};
use datarig_core::fault::Fault;
use datarig_core::secret::MemoryStore;
use datarig_core::transport::{BoxedStream, DialError, Dialer};
use datarig_i18n::Lang;
use datarig_ssh::tunnel::Loss;
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::monitor::MonState;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::tabs::SessionState;
use datarig_tui::app::tunnel::{OpenTunnel, TunnelFailure, TunnelRequest, Tunnels};
use datarig_tui::app::{AppEvent, EventTarget, NodeState, Startup, TestState};
use datarig_tui::widgets::editor::Editor;
use futures::future::BoxFuture;
use ratatui::crossterm::event::KeyCode;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// Counts the tunnels that were asked for, by their hosts, and opens none.
#[derive(Default)]
struct Counted(AtomicUsize, std::sync::Mutex<Vec<String>>);

impl Tunnels for Counted {
    fn open(&self, to: TunnelRequest) -> BoxFuture<'static, Result<Arc<dyn OpenTunnel>, TunnelFailure>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        self.1.lock().unwrap().push(to.settings.host);
        Box::pin(async { Err(TunnelFailure::NoKeyFile) })
    }
}

pub(super) struct Run {
    pub(super) h: Harness,
    rx: UnboundedReceiver<AppEvent>,
    pub(super) dir: PathBuf,
    tunnels: Arc<Counted>,
    /// What had reached the driver as the last wait ended, and how much has to for each attempt since
    /// ([`Run::on_its_way`]).
    reached: usize,
    attempts: HashMap<String, (u64, usize)>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const ONE: &str = "11111111-1111-4111-8111-111111111111";

/// `one` in environment `prod`, with a password command that leaves a mark; `far` through tunnel `hop`.
fn text(dir: &std::path::Path) -> String {
    let command = format!("'''sh -c 'touch \"{}\"; echo pw''''", dir.join("ran").display());
    format!(
        "version = 2\ntheme = \"dark\"\n\n[[connections]]\nid = \"{ONE}\"\nname = \"one\"\ndriver = \"postgres\"\nhost = \"db\"\n\
         user = \"u\"\ndatabase = \"d\"\npolicy = \"prod\"\npassword_source = \"command\"\npassword_command = {command}\n\n\
         [[connections]]\nid = \"22222222-1111-4111-8111-111111111111\"\nname = \"far\"\ndriver = \"postgres\"\nhost = \"db\"\n\
         user = \"u\"\ndatabase = \"d\"\npolicy = \"prod\"\ntunnel = \"hop\"\npassword_source = \"prompt\"\n\n\
         [policy.prod]\nconfirm = \"writes\"\n\n\
         [tunnels.hop]\nid = \"33333333-1111-4111-8111-111111111111\"\nhost = \"bastion\"\nuser = \"me\"\nauth = \"agent\"\n"
    )
}

impl Run {
    async fn start(tag: &str) -> Self {
        Self::start_as(tag, Startup::Normal, |_| {}).await
    }

    /// `before` changes the file after it was read, and before the program starts with it.
    async fn start_as(tag: &str, startup: Startup, before: impl FnOnce(&std::path::Path)) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-now-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, text(&dir)).unwrap();
        let (cfg, e) = load(Some(path.clone()));
        assert!(e.is_none(), "{e:?}");
        before(&path);
        let (mut app, clock) = new_app_with_clock(&cfg, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()));
        let driver = FakeDriver::default();
        driver.monitor.store(true, Ordering::SeqCst);
        let store = Arc::new(MemoryStore::new());
        let mut h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock }.with_fake_driver();
        let tunnels = Arc::new(Counted::default());
        h.app.set_tunnels(tunnels.clone());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        h.app.start(tx, startup);
        let mut run = Run { h, rx, dir, tunnels, reached: 0, attempts: HashMap::new() };
        run.pump().await;
        run.h.app.first_frame_drawn();
        run.pump().await;
        run
    }

    /// Until nothing has come for a while. A session that waits for the look at the file is waited for
    /// longer: on a slow machine the answer takes its time.
    async fn pump(&mut self) {
        self.pump_for(Duration::from_millis(250)).await;
    }

    /// [`Run::pump`], where nothing has come for `quiet`.
    async fn pump_for(&mut self, quiet: Duration) {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            while let Ok(Some(ev)) = tokio::time::timeout(quiet, self.rx.recv()).await {
                self.h.app.on_app_event(ev);
            }
            if !self.on_its_way() || std::time::Instant::now() > end {
                self.reached = self.count();
                return;
            }
        }
    }

    /// [`Run::pump`] until `sessions` have been opened: one that is opened beside others is not waited for there, and
    /// the look at the file before it takes its time on a slow machine.
    async fn pump_until(&mut self, sessions: usize) {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        self.pump().await;
        while self.sessions() < sessions && std::time::Instant::now() < end {
            self.pump().await;
        }
    }

    /// The sessions and tunnels that were asked of the drivers.
    fn count(&self) -> usize {
        self.sessions() + self.tunnels.0.load(Ordering::SeqCst)
    }

    /// An attempt has begun, and neither a session nor a tunnel nor a question came of it yet. By the app's own count
    /// of its attempts: another session may have been opened before, and the words on the screen change.
    fn on_its_way(&mut self) -> bool {
        let asks = self.h.overlay_kind().is_some();
        let count = self.count();
        let app = &self.h.app;
        let connects = app.profiles.iter().filter(|p| app.conns.state(p.id) == NodeState::Connecting);
        let connects = connects.map(|p| (format!("{:?}", p.id), app.conns.get(p.id).map_or(0, |c| c.generation)));
        let opens = app.tabs.iter().filter(|t| t.exec.session.is_some() && t.exec.state == SessionState::Opening);
        let mut now: Vec<(String, u64)> =
            connects.chain(opens.map(|t| (format!("{:?}", t.id), t.exec.generation))).collect();
        let monitors = app.tabs.iter().filter_map(|t| Some((t.id, app.monitor_of(t.id)?)));
        let monitors = monitors.filter(|(_, m)| m.state == MonState::Opening);
        now.extend(monitors.map(|(t, m)| (format!("monitor {t:?}"), m.generation)));
        let tests = app.conn_test.iter().filter(|t| t.state == TestState::Running);
        // What waits for an answer of the user is there; the test of a form has the form over it.
        now.retain(|_| !asks);
        now.extend(tests.map(|t| ("test".to_string(), t.seq)));
        for (who, attempt) in &now {
            if self.attempts.get(who).is_none_or(|(known, _)| known != attempt) {
                let before = self.attempts.values().map(|(_, needs)| *needs).max().unwrap_or(0);
                self.attempts.insert(who.clone(), (*attempt, before.max(self.reached) + 1));
            }
        }
        self.attempts.retain(|who, _| now.iter().any(|(w, _)| w == who));
        self.attempts.values().any(|(_, needs)| *needs > count)
    }

    pub(super) fn edit(&self, from: &str, to: &str) {
        edit(&self.dir.join("config.toml"), from, to);
    }

    /// Another program makes `prod` read-only.
    fn lock(&self) {
        self.edit("[policy.prod]", "[policy.prod]\nread_only = true");
    }

    fn sessions(&self) -> usize {
        self.h.driver.sessions.lock().unwrap().len()
    }

    fn ran(&self) -> bool {
        self.dir.join("ran").exists()
    }

    async fn enter(&mut self, name: &str) {
        self.h.explore(name);
        self.h.key(KeyCode::Enter);
        self.pump().await;
    }

    /// `one` is connected.
    async fn connect(&mut self) {
        self.enter("one").await;
        assert_eq!(self.sessions(), 1, "{}", self.h.screen(200, 40));
        self.h.meta_db("one", DbEvent::Connected);
        self.pump().await;
        let _ = std::fs::remove_file(self.dir.join("ran"));
    }

    /// Nothing went out, and it is said why on the screen.
    fn refused(&mut self, door: &str, sessions: usize) {
        assert_eq!(self.sessions(), sessions, "{door}: a session");
        assert_eq!(self.tunnels.0.load(Ordering::SeqCst), 0, "{door}: a tunnel");
        assert!(!self.ran(), "{door}: the password command");
        assert_ne!(self.h.overlay_kind(), Some(OverlayKind::Password), "{door}: a prompt");
        let screen = self.h.screen(320, 45);
        assert!(screen.contains("“policy.prod.read_only” has another value now"), "{door}: {screen}");
    }
}

fn edit(path: &std::path::Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{from:?} in {text}");
    std::fs::write(path, text.replacen(from, to, 1)).unwrap();
}

pub(super) type Door = (&'static str, fn(&mut Harness));

#[tokio::test(flavor = "multi_thread")]
async fn no_door_opens_by_a_rule_that_is_looser_than_the_files() {
    let doors: [Door; 6] = [
        ("Enter in the explorer", |h| {
            h.explore("one");
            h.key(KeyCode::Enter);
        }),
        ("through a tunnel, with a prompt", |h| {
            h.explore("far");
            h.key(KeyCode::Enter);
        }),
        (":conn", |h| h.command("conn one")),
        ("a run in a console", |h| {
            h.explore("one");
            h.keys("o");
        }),
        ("a test in the explorer", |h| {
            h.explore("one");
            h.command("conn.test");
        }),
        ("a test in the form", |h| {
            h.explore("one");
            h.command("conn.edit");
            h.command("conn.test");
        }),
    ];
    for (i, (door, open)) in doors.into_iter().enumerate() {
        let mut r = Run::start(&format!("door{i}")).await;
        r.lock();
        open(&mut r.h);
        r.pump().await;
        if door.contains("test") {
            let state = r.h.app.conn_test.as_ref().map(|t| t.state.clone());
            assert!(
                matches!(&state, Some(TestState::Failed(t)) if t.contains("policy.prod.read_only")),
                "{door}: {state:?}"
            );
            assert!(!r.ran() && r.sessions() == 0, "{door}");
            continue;
        }
        r.refused(door, 0);
        assert_ne!(r.h.app.conns.state(r.h.app.profiles[0].id), NodeState::Connected, "{door}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_named_at_the_start_is_refused_and_no_other_opens() {
    let lock = |p: &std::path::Path| edit(p, "[policy.prod]", "[policy.prod]\nread_only = true");
    let mut r = Run::start_as("start", Startup::Profile("one".into()), lock).await;
    r.refused("datarig one", 0);
}

/// The sessions of a connected profile, each by its own look.
#[tokio::test(flavor = "multi_thread")]
async fn a_connected_one_opens_no_further_session() {
    let doors: [Door; 3] = [
        ("a run", |h| {
            h.keys("o");
            h.type_text("i");
            h.type_text("select 1");
            h.key(KeyCode::Esc);
            h.ctrl('e');
        }),
        ("a monitor", |h| h.command("monitor")),
        ("a reconnect", |h| h.command("conn.reconnect_current")),
    ];
    for (i, (door, open)) in doors.into_iter().enumerate() {
        let mut r = Run::start(&format!("more{i}")).await;
        r.connect().await;
        r.lock();
        open(&mut r.h);
        r.pump().await;
        r.refused(door, 1);
        if r.asked() {
            r.read();
            r.h.key(KeyCode::Esc);
        }
        // The file is as it was again: the next try opens, without a restart.
        r.edit("[policy.prod]\nread_only = true", "[policy.prod]");
        match door {
            "a run" => r.h.ctrl('e'),
            "a monitor" => r.h.keys("r"),
            _ => r.h.command("conn.reconnect_current"),
        }
        r.pump_until(2).await;
        assert_eq!(r.sessions(), 2, "{door}: {}", r.h.screen(200, 45));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_only_shows_something_holds_up_nothing() {
    let mut r = Run::start("display").await;
    r.edit("theme = \"dark\"", "theme = \"nord\"\npage_size = 7\nicons = \"off\"");
    r.edit("name = \"one\"", "name = \"one\"\ncolor = \"red\"");
    r.edit("[policy.prod]", "[policy.dev]\nread_only = true\n\n[policy.prod]\nbadge = \"LIVE\"");
    r.connect().await;
    r.h.keys("o");
    r.h.type_text("i");
    r.h.type_text("select 1");
    r.h.key(KeyCode::Esc);
    r.h.ctrl('e');
    r.pump().await;
    assert_eq!(r.sessions(), 2);
    let roles: Vec<SessionRole> = r.h.driver.sessions.lock().unwrap().iter().map(|s| s.role).collect();
    assert_eq!(roles, [SessionRole::Meta, SessionRole::Query]);
}

/// Saved here right before, and `last_used` by the connect itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_of_this_window_is_no_change_of_others() {
    let mut r = Run::start("own").await;
    r.h.command("set theme=nord");
    r.h.command("set lock_wait=5s");
    r.connect().await;
    r.h.command("set idle_disconnect=5m");
    r.h.ctrl('e');
    r.pump().await;
    assert!(r.h.app.conns.is_connected(r.h.app.profiles[0].id), "{}", r.h.screen(200, 45));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_looser_file_opens_and_is_said_once() {
    let mut r = Run::start("looser").await;
    r.edit("confirm = \"writes\"", "confirm = \"destructive\"");
    r.connect().await;
    r.h.command("conn.reconnect_current");
    r.pump().await;
    let said =
        |r: &Run| r.h.app.notices.iter().filter(|n| n.render(&r.h.app.i18n).contains("allows more for one")).count();
    assert!(said(&r) <= 1);
    assert!(r.h.app.rules_of(r.h.app.profiles[0].id).confirm.writes(), "the stricter rule stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_said_what_is_wrong_with_the_file() {
    type Spoil = fn(&std::path::Path);
    let cases: [(&str, Spoil); 6] = [
        ("the config file is gone", |p| std::fs::remove_file(p).unwrap()),
        ("the config file is empty now", |p| std::fs::write(p, "").unwrap()),
        ("the config file has an error now", |p| std::fs::write(p, "version = 2\n[policy.prod\n").unwrap()),
        ("the config file cannot be read now", |p| {
            std::fs::remove_file(p).unwrap();
            std::fs::create_dir(p).unwrap();
        }),
        ("not in the config file any more", |p| edit(p, ONE, "44444444-1111-4111-8111-111111111111")),
        ("“policy.prod.mask” is new, and this datarig does not know it", |p| {
            edit(p, "[policy.prod]", "[policy.prod]\nmask = true")
        }),
    ];
    for (i, (says, spoil)) in cases.into_iter().enumerate() {
        let mut r = Run::start(&format!("file{i}")).await;
        spoil(&r.dir.join("config.toml"));
        r.enter("one").await;
        let screen = r.h.screen(320, 45);
        assert!(screen.contains(says), "{says}: {screen}");
        assert!(r.sessions() == 0 && !r.ran(), "{says}");
    }
}

/// The prompt comes after the look, with an event. It is still the user's own: what is typed as soon as
/// it shows is taken. (Of a dialog that opens by itself the first keys are dropped, and the server would
/// get a wrong password.)
#[tokio::test(flavor = "multi_thread")]
async fn a_password_typed_at_once_is_taken_whole() {
    let mut r = Run::start("typed").await;
    r.enter("far").await;
    assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "{}", r.h.screen(200, 40));
    r.h.type_text("secret");
    assert_eq!(r.h.app.overlays.prompt().map(|p| p.input.text().to_string()).as_deref(), Some("secret"));
}

/// While the user types the password the tunnel's host changes: the old one is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_is_looked_at_again_after_the_prompt() {
    let mut r = Run::start("prompt").await;
    r.enter("far").await;
    assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "{}", r.h.screen(200, 40));
    r.edit("host = \"bastion\"", "host = \"elsewhere\"");
    r.h.type_text("pw");
    r.h.key(KeyCode::Enter);
    r.pump().await;
    assert_eq!(r.tunnels.0.load(Ordering::SeqCst), 0);
    let screen = r.h.screen(320, 45);
    assert!(screen.contains("“tunnels.hop.host”"), "{screen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_presets_test_goes_by_the_file() {
    for changed in [false, true] {
        let mut r = Run::start(&format!("hop{changed}")).await;
        if changed {
            r.edit("host = \"bastion\"", "host = \"elsewhere\"");
        }
        r.h.app.focus = datarig_tui::app::Focus::Tree;
        r.h.app.tunnels_expanded = true;
        let rows = r.h.app.explorer_rows();
        let i = rows.iter().position(|r| matches!(r.kind, RowKind::Tunnel(_))).unwrap();
        r.h.app.explorer.select(&rows, i);
        r.h.command("conn.test");
        r.pump().await;
        assert_eq!(r.tunnels.0.load(Ordering::SeqCst), usize::from(!changed));
        let state = r.h.app.conn_test.as_ref().map(|t| t.state.clone());
        let says = matches!(&state, Some(TestState::Failed(t)) if t.contains("tunnels.hop.host"));
        assert_eq!(says, changed, "{state:?}");
    }
}

// ── opening with the settings of the file ───────────────────────────────────

impl Run {
    pub(super) fn asked(&self) -> bool {
        self.h.overlay_kind() == Some(OverlayKind::Confirm)
    }

    fn port(&self, name: &str) -> u16 {
        self.h.app.profiles.iter().find(|p| p.name == name).unwrap().port
    }

    /// The question was on the screen for long enough to take keys.
    pub(super) fn read(&mut self) {
        self.h.draw(120, 40);
        self.h.advance(datarig_tui::app::overlay::ARM_DELAY);
    }

    async fn yes(&mut self) {
        self.read();
        self.h.keys("y");
        self.pump().await;
    }

    /// As [`Run::start`], from `text`.
    async fn of(tag: &str, text: &str) -> Self {
        let mut r = Self::start(tag).await;
        std::fs::write(r.dir.join("config.toml"), text).unwrap();
        r.again().await;
        r
    }

    /// The program is started again with the file as it is.
    pub(super) async fn again(&mut self) {
        let (cfg, e) = load(Some(self.dir.join("config.toml")));
        assert!(e.is_none(), "{e:?}");
        let (mut app, clock) = new_app_with_clock(&cfg, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()));
        let (store, driver) = (Arc::new(MemoryStore::new()), FakeDriver::default());
        self.h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock }.with_fake_driver();
        self.h.app.set_tunnels(self.tunnels.clone());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.rx = rx;
        self.h.app.start(tx, Startup::Normal);
        self.pump().await;
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.dir.join("config.toml")).unwrap()
    }
}

/// Nothing of the new settings runs before the yes, Enter leaves all as it is, and what is taken is not
/// a change of this window at the next save.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_port_is_taken_over_when_the_user_says_so() {
    let mut r = Run::start("take").await;
    r.edit("host = \"db\"", "host = \"db\"\nport = 6432");
    r.enter("one").await;
    assert!(r.asked(), "{}", r.h.screen(200, 40));
    let screen = r.h.screen(120, 40);
    assert!(screen.contains("port: 5432 → 6432"), "{screen}");
    assert!(!r.ran() && r.sessions() == 0);
    r.read();
    r.h.key(KeyCode::Enter);
    r.pump().await;
    assert!(!r.asked() && !r.ran() && r.sessions() == 0 && r.port("one") == 5432);
    r.enter("one").await;
    r.yes().await;
    assert!(r.ran() && r.sessions() == 1 && r.port("one") == 6432, "{}", r.h.screen(200, 40));
    r.h.meta_db("one", DbEvent::Connected);
    r.pump().await;
    let before = r.file();
    r.h.command("set theme=nord");
    assert_eq!(r.file().replace("theme = \"nord\"", "theme = \"dark\""), before);
}

/// Between the question and the yes the file changes again: what was shown is not what would be taken.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changes_again_is_shown_again() {
    let mut r = Run::start("again").await;
    r.edit("host = \"db\"", "host = \"db\"\nport = 6432");
    r.enter("one").await;
    r.edit("port = 6432", "port = 7000\nsslmode = \"require\"");
    r.yes().await;
    assert!(r.asked() && !r.ran() && r.sessions() == 0 && r.port("one") == 5432);
    let screen = r.h.screen(120, 40);
    assert!(screen.contains("7000") && screen.contains("sslmode"), "{screen}");
    // A second key for the question before does not answer this one: neither at once nor as it is drawn.
    r.h.keys("y");
    r.h.draw(120, 40);
    r.h.keys("y");
    r.pump().await;
    assert!(r.asked() && !r.ran() && r.sessions() == 0 && r.port("one") == 5432);
    // Back as it was: it opens, and nothing is taken.
    r.edit("\nport = 7000\nsslmode = \"require\"", "");
    r.yes().await;
    assert!(r.sessions() == 1 && r.port("one") == 5432, "{}", r.h.screen(200, 40));
}

/// A password that this window remembers was typed for the old server.
#[tokio::test(flavor = "multi_thread")]
async fn a_remembered_password_does_not_go_to_the_new_server() {
    let mut r = Run::start("password").await;
    r.edit("password_source = \"command\"\n", "");
    let command = r.file().lines().find(|l| l.starts_with("password_command")).unwrap().to_string();
    r.edit(&format!("{command}\n"), "");
    // As it was at the start, for this window too.
    r.again().await;
    let account = r.h.app.profiles.iter().find(|p| p.name == "one").unwrap().id.account();
    r.h.app.secrets.remember(&account, "of-the-old-server");
    r.edit("host = \"db\"", "host = \"evil\"");
    r.enter("one").await;
    assert!(r.asked(), "{}", r.h.screen(200, 40));
    r.yes().await;
    assert_eq!(r.h.app.secrets.session(&account), None);
    let sent = r.h.driver.passwords.lock().unwrap().clone();
    assert!(!sent.iter().any(|p| p == "of-the-old-server"), "{sent:?}");
}

const HOP: &str = "33333333-1111-4111-8111-111111111111";

/// A secret that was typed for a tunnel's old server is not sent to the new one, though nothing used that
/// tunnel here.
#[tokio::test(flavor = "multi_thread")]
async fn a_remembered_tunnel_secret_does_not_go_to_the_new_server() {
    for (moved, wanted) in [(true, None), (false, Some("of-the-old-server"))] {
        let start = Run::start("secret-text").await.file();
        let start = start.replace("tunnel = \"hop\"\n", "").replace("auth = \"agent\"", "auth = \"password\"");
        let mut r = Run::of(&format!("secret{moved}"), &start).await;
        let account = r.h.app.presets[0].id.account();
        r.h.app.secrets.remember(&account, "of-the-old-server");
        r.edit("host = \"db\"", "host = \"db\"\ntunnel = \"hop\"");
        if moved {
            r.edit("bastion", "evil");
        }
        r.enter("one").await;
        assert!(r.asked(), "{}", r.h.screen(200, 40));
        r.yes().await;
        assert_eq!(r.h.app.presets[0].settings.host, if moved { "evil" } else { "bastion" });
        assert_eq!(r.h.app.secrets.session(&account), wanted);
    }
}

/// The tunnel that opens is the one that was shown, and the next save leaves it as it is in the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_made_anew_under_its_name_is_the_one_that_opens() {
    let mut r = Run::start("anew").await;
    r.edit("bastion", "newhop");
    r.edit(HOP, "44444444-1111-4111-8111-111111111111");
    r.enter("far").await;
    assert!(r.h.screen(120, 40).contains("bastion → newhop"), "{}", r.h.screen(200, 40));
    r.yes().await;
    assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "{}", r.h.screen(200, 40));
    r.h.type_text("pw");
    r.h.key(KeyCode::Enter);
    r.pump().await;
    assert_eq!(*r.tunnels.1.lock().unwrap(), ["newhop"]);
    let before = r.file();
    r.h.command("set theme=nord");
    assert_eq!(r.file().replace("theme = \"nord\"", "theme = \"dark\""), before);
}

/// An environment changes for all that use it: not while one of them is open, which is named.
#[tokio::test(flavor = "multi_thread")]
async fn an_environment_is_taken_for_all_that_use_it_once_none_is_open() {
    let mut r = Run::start("env").await;
    r.connect().await;
    r.lock();
    r.enter("far").await;
    assert!(!r.asked());
    let screen = r.h.screen(400, 45);
    assert!(screen.contains("Or disconnect one, which would change with it"), "{screen}");
    r.h.explore("one");
    r.h.command("conn.disconnect");
    r.pump().await;
    r.enter("far").await;
    assert!(r.asked(), "{}", r.h.screen(200, 40));
    let screen = r.h.screen(120, 40);
    assert!(
        screen.contains("policy.prod.read_only: false → true") && screen.contains("connections too: one"),
        "{screen}"
    );
    r.yes().await;
    assert!(r.h.app.profiles.iter().all(|p| r.h.app.read_only(p.id)));
    assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "its own password is asked for now");
    r.h.type_text("pw");
    assert_eq!(r.h.app.overlays.prompt().map(|p| p.input.text().to_string()).as_deref(), Some("pw"), "at once");
    assert!(!r.h.screen(400, 45).contains("was not opened"), "that is over");
    r.h.key(KeyCode::Esc);
    // The other one opens by it without a question.
    r.enter("one").await;
    assert!(!r.asked() && r.sessions() == 2, "{}", r.h.screen(200, 40));
    assert!(r.h.driver.sessions.lock().unwrap().last().unwrap().opts.read_only, "by the new rule");
}

/// Not for the default rules, nor over a change of this window that could not be saved.
#[tokio::test(flavor = "multi_thread")]
async fn there_are_changes_that_need_a_restart() {
    let mut r = Run::start("restart").await;
    r.edit("theme = \"dark\"", "theme = \"dark\"\nlock_wait = \"2s\"");
    r.enter("one").await;
    assert!(!r.asked() && r.sessions() == 0);
    let mut r = Run::start("unsaved").await;
    r.edit("host = \"db\"", "host = \"db\"\nport = 6432");
    r.h.app.profiles[1].database = "not saved".into();
    r.enter("one").await;
    assert!(!r.asked() && r.sessions() == 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_question_fits_a_small_screen() {
    for lang in [Lang::En, Lang::Ko] {
        let mut r = Run::start(&format!("small{lang:?}")).await;
        r.h.app.i18n = datarig_i18n::I18n::new(lang);
        r.edit(
            "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"\npolicy = \"prod\"",
            "host = \"db.example.com\"\nport = 6432\nuser = \"u\"\ndatabase = \"d\"\npolicy = \"dev\"",
        );
        r.edit("[policy.prod]", "[policy.dev]\nconfirm = \"destructive\"\n\n[policy.prod]");
        r.enter("one").await;
        assert!(r.asked());
        let screen = r.h.screen(80, 24);
        assert!(screen.contains("db.example.com") && screen.contains("6432"), "{screen}");
        assert_screen!("config_take_80x24", lang, r.h.draw(80, 24));
    }
}

// ── another password in the file ────────────────────────────────────────────

pub(super) const OLD: &str = "zzOLDpw1";
pub(super) const NEW: &str = "zzNEWpw2";

impl Run {
    /// `one` with `address` in place of its fields, its password from a store.
    async fn address(tag: &str, address: &str) -> Self {
        let file = text(std::path::Path::new("unused"));
        let of_one = |l: &&str| !["password_source = \"command\"", "password_command"].iter().any(|k| l.starts_with(k));
        let file = file.lines().filter(of_one).collect::<Vec<_>>().join("\n");
        let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"\n";
        assert!(file.contains(fields), "{file}");
        Self::of(tag, &file.replacen(fields, &format!("{address}\n"), 1)).await
    }

    /// Nothing that can be seen, and no file but the config's, has one of the passwords.
    pub(super) fn no_password(&mut self, place: &str) {
        for (w, h) in [(80, 24), (200, 45)] {
            let screen = self.h.screen(w, h);
            assert!(!screen.contains(OLD) && !screen.contains(NEW), "{place}:\n{screen}");
        }
        let said: Vec<String> = self.h.app.notices.iter().map(|n| n.render(&self.h.app.i18n).to_string()).collect();
        assert!(!said.iter().any(|m| m.contains(OLD) || m.contains(NEW)), "{place}: {said:?}");
    }

    pub(super) fn times_said(&self, what: &str) -> usize {
        self.h.app.notices.iter().filter(|n| n.render(&self.h.app.i18n).contains(what)).count()
    }

    fn run_in_a_new_tab(&mut self) {
        self.h.explore("one");
        self.h.keys("o");
        self.h.type_text("i");
        self.h.type_text("select 1");
        self.h.key(KeyCode::Esc);
        self.h.ctrl('e');
    }

    fn dsn(&self) -> String {
        self.h.app.profiles.iter().find(|p| p.name == "one").unwrap().dsn.clone().unwrap_or_default()
    }

    fn sent(&self) -> Vec<String> {
        self.h.driver.passwords.lock().unwrap().clone()
    }
}

/// A connection string that stays one has its password in the file only. With `y` the new one is used, and
/// else nothing opens.
#[tokio::test(flavor = "multi_thread")]
async fn another_password_in_a_connection_string_is_asked_about() {
    let forms = ["postgres://u:PW@db/d?application_name=x", "host=db user=u password=PW dbname=d"];
    for (i, form) in forms.into_iter().enumerate() {
        let mut r = Run::address(&format!("pw{i}"), &format!("dsn = \"{}\"", form.replace("PW", OLD))).await;
        r.edit(OLD, NEW);
        r.enter("one").await;
        assert!(r.asked() && r.sessions() == 0, "{form}: {}", r.h.screen(200, 40));
        assert!(r.h.screen(80, 24).contains("password: another one (not shown here)"), "{}", r.h.screen(80, 24));
        r.no_password("the question");
        r.read();
        r.h.key(KeyCode::Esc);
        r.pump().await;
        assert!(!r.asked() && r.sessions() == 0 && r.dsn().contains(OLD), "{form}");
        let screen = r.h.screen(200, 40);
        assert!(screen.contains("the config file has another password for it now"), "{screen}");
        r.no_password("after Esc");
        r.enter("one").await;
        r.yes().await;
        assert!(r.sessions() == 1 && r.dsn().contains(NEW), "{form}: {}", r.h.screen(200, 40));
        r.no_password("after y");
        // It is this window's now: not asked about again, and no change of this window at a save.
        r.h.meta_db("one", DbEvent::Connected);
        r.pump().await;
        let before = r.file();
        r.h.command("set theme=nord");
        assert_eq!(r.file().replace("theme = \"nord\"", "theme = \"dark\""), before);
        r.enter("one").await;
        assert!(!r.asked(), "{form}: {}", r.h.screen(200, 40));
    }
}

/// A URL without options became fields, and its password went to the store. One in the file later is new. It
/// comes before the one in the store and before the one that was typed.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_that_is_new_in_the_file_is_asked_about() {
    for (i, (driver, scheme)) in
        [("postgres", "postgres"), ("mysql", "mysql"), ("mariadb", "mariadb"), ("sqlserver", "mssql")]
            .into_iter()
            .enumerate()
    {
        let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"";
        let mut r = Run::address(&format!("new{i}"), fields).await;
        r.edit("driver = \"postgres\"", &format!("driver = \"{driver}\""));
        r.again().await;
        let account = r.h.app.profiles.iter().find(|p| p.name == "one").unwrap().id.account();
        r.h.app.secrets.remember(&account, OLD);
        r.edit(fields, &format!("dsn = \"{scheme}://u:{NEW}@db/d\""));
        r.enter("one").await;
        assert!(r.asked() && r.sessions() == 0, "{driver}: {}", r.h.screen(200, 40));
        assert!(r.h.screen(80, 24).contains("password: in the file now (not shown here)"), "{}", r.h.screen(80, 24));
        r.no_password("the question");
        r.read();
        r.h.key(KeyCode::Esc);
        r.pump().await;
        assert_eq!(r.h.app.secrets.session(&account), Some(OLD), "{driver}");
        r.enter("one").await;
        r.yes().await;
        assert_eq!(r.h.app.secrets.session(&account), None, "{driver}");
        assert_eq!(r.sent().last().map(String::as_str), Some(NEW), "{driver}: {}", r.h.screen(200, 40));
        r.no_password("after y");
    }
}

/// Beside another change it is a line more. When the file changes again, that is asked about anew.
#[tokio::test(flavor = "multi_thread")]
async fn another_password_beside_another_change_is_a_line_more() {
    let mut r = Run::address("beside", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.edit(&format!("host=db user=u password={OLD}"), &format!("host=other user=u password={NEW}"));
    r.enter("one").await;
    let screen = r.h.screen(200, 40);
    assert!(r.asked() && screen.contains("host=\"other\"") && screen.contains("password: another one"), "{screen}");
    r.no_password("the question");
    r.edit(NEW, "zzTHIRDpw");
    r.yes().await;
    assert!(r.asked() && r.sessions() == 0 && r.dsn().contains(OLD), "{}", r.h.screen(200, 40));
    r.yes().await;
    assert!(r.sessions() == 1 && r.dsn().contains("zzTHIRDpw"), "{}", r.h.screen(200, 40));
}

/// What is open stays, and so does its password: a new session of the connection has it too. It is said once
/// for each change of the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_connected_one_goes_on_with_its_password_and_says_so_once() {
    let mut r = Run::address("open", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.connect().await;
    r.edit(OLD, NEW);
    let said = "This window goes on with the one it has";
    for n in 2..4 {
        r.run_in_a_new_tab();
        r.pump().await;
        assert!(!r.asked() && r.sessions() == n, "{n}: {}", r.h.screen(200, 40));
        assert_eq!(r.times_said(said), 1, "{n}");
    }
    r.no_password("a second tab");
    r.edit(NEW, "zzTHIRDpw");
    r.run_in_a_new_tab();
    r.pump().await;
    assert_eq!(r.times_said(said), 2);
}

/// There can be no question, or there is nothing to take: it opens with the one it has, as only the password
/// is another one. A password that is only gone from beside the address was moved by another datarig.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_question_it_opens_with_the_password_it_has() {
    // Where the address cannot be told from its password, nothing is taken over.
    let unclear = "dsn = \"postgres://u:1/x@db/d?application_name=x\"";
    let beside_it = format!("{unclear}\npassword = \"{NEW}\"");
    let whole = format!("dsn = \"host=db user=u password={OLD}\"");
    // It stays in a file with a value that is not understood.
    let beside = format!("host = \"db\"\nuser = \"u\"\ndatabase = \"d\"\ncolor = \"nosuch\"\npassword = \"{OLD}\"");
    for (i, (address, from, to, says)) in [
        (unclear, unclear, &*beside_it, Some("Type the new one when the server refuses it")),
        (whole.as_str(), &*format!(" password={OLD}"), "", Some("has no password for one any more")),
        (beside.as_str(), &*format!("password = \"{OLD}\"\n"), "", None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = Run::address(&format!("keep{i}"), address).await;
        r.edit(from, to);
        r.enter("one").await;
        assert!(!r.asked() && r.sessions() == 1, "{address}: {}", r.h.screen(200, 40));
        assert_eq!(r.times_said("password"), usize::from(says.is_some()), "{address}: {:?}", r.h.app.notices);
        assert!(says.is_none_or(|s| r.times_said(s) == 1), "{address}");
        r.no_password("connected");
        // As it says.
        if address == unclear {
            let error = DbError::Server(ServerMessage::from("password authentication failed".to_string()));
            r.h.meta_db("one", DbEvent::ConnectFailed { error, auth: true });
            r.pump().await;
            assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "{}", r.h.screen(200, 40));
            r.read();
            r.h.type_text(NEW);
            r.h.key(KeyCode::Enter);
            r.pump().await;
            assert_eq!(r.sent().last().map(String::as_str), Some(NEW), "{}", r.h.screen(200, 40));
        }
    }
}

/// A change of the connection itself that is not saved yet: the password in the file may be for another server than this
/// window has. So there is no question, and it opens with the password that it has: from the connection string, from a
/// store or typed, and however often, also after a login that failed and after a disconnect.
#[tokio::test(flavor = "multi_thread")]
async fn with_an_unsaved_change_of_its_own_it_opens_with_the_password_it_has() {
    let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"";
    let dsn = format!("dsn = \"host=db user=u password={OLD}\"");
    for stored in [false, true] {
        let mut r = Run::address(&format!("pw-own{stored}"), if stored { fields } else { &dsn }).await;
        if stored {
            let account = r.h.app.profiles[0].id.account();
            r.h.app.secrets.remember(&account, OLD);
            r.edit(fields, &format!("dsn = \"postgres://u:{NEW}@db/d\""));
        } else {
            r.edit(OLD, NEW);
        }
        for (turn, color) in [("first", "red"), ("after a failed login", "blue"), ("after a disconnect", "green")] {
            // The connect before saved what there was.
            r.h.app.profiles[0].color = Some(color.into());
            let before = r.sessions();
            r.enter("one").await;
            assert!(!r.asked() && r.sessions() == before + 1, "{stored}, {turn}: {}", r.h.screen(200, 40));
            let logins = r.h.driver.logins.lock().unwrap().clone();
            assert!(logins.iter().all(|l| l.contains(OLD) && !l.contains(NEW)), "{stored}, {turn}: {logins:?}");
            // Once for the change; a connect clears what was said before it.
            let said = usize::from(turn == "first");
            assert_eq!(r.times_said("This window goes on with the one it has"), said, "{stored}, {turn}");
            assert_eq!(r.times_said("or restart datarig"), said, "{stored}, {turn}");
            match turn {
                "first" => r.h.meta_db("one", DbEvent::ConnectFailed { error: gone(), auth: false }),
                "after a failed login" => {
                    r.h.meta_db("one", DbEvent::Connected);
                    r.h.explore("one");
                    r.h.command("conn.disconnect");
                }
                _ => {}
            }
            r.pump().await;
        }
        r.no_password("with an unsaved change");
        // The server refuses it: the new one can be typed, without a restart and without losing the change.
        let error = DbError::Server(ServerMessage::from("password authentication failed".to_string()));
        r.h.meta_db("one", DbEvent::ConnectFailed { error, auth: true });
        r.pump().await;
        assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "{stored}: {}", r.h.screen(200, 40));
        r.read();
        r.h.app.profiles[0].color = Some("cyan".into());
        r.h.type_text(NEW);
        r.h.key(KeyCode::Enter);
        r.pump().await;
        assert_eq!(r.sent().last().map(String::as_str), Some(NEW), "{stored}: {}", r.h.screen(200, 40));
        assert_eq!(r.h.app.profiles[0].color.as_deref(), Some("cyan"));
    }
}

/// This window has another server for the connection, not saved: the password that the file has for the one before is
/// never offered, nor sent there.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_does_not_go_to_a_server_it_was_not_written_for() {
    let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"";
    let change: [fn(&mut datarig_core::profile::ConnectionConfig); 3] =
        [|c| c.host = "elsewhere".into(), |c| c.user = "other".into(), |c| c.database = "else".into()];
    for (i, change) in change.into_iter().enumerate() {
        let mut r = Run::address(&format!("pw-moved-here{i}"), fields).await;
        let account = r.h.app.profiles[0].id.account();
        r.h.app.secrets.remember(&account, OLD);
        change(&mut r.h.app.profiles[0]);
        r.edit(fields, &format!("{fields}\npassword = \"{NEW}\""));
        for _ in 0..3 {
            r.enter("one").await;
            assert!(!r.asked(), "{i}: {}", r.h.screen(200, 40));
            r.h.meta_db("one", DbEvent::ConnectFailed { error: gone(), auth: false });
            r.pump().await;
        }
        let logins = r.h.driver.logins.lock().unwrap().clone();
        assert!(logins.len() == 3 && logins.iter().all(|l| !l.contains(NEW)), "{i}: {logins:?}");
    }
}

/// Closed for being idle, it connects again as a statement runs: that is a connect like any other. `o` in the
/// explorer begins one too, and a statement that runs before the look has answered waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_after_being_idle_asks_too() {
    for by_explorer in [false, true] {
        let tag = format!("pw-idle{by_explorer}");
        let mut r = Run::address(&tag, &format!("dsn = \"host=db user=u password={OLD}\"")).await;
        let file = r.file().replacen("theme = \"dark\"", "theme = \"dark\"\nidle_disconnect = \"5m\"", 1);
        std::fs::write(r.dir.join("config.toml"), file).unwrap();
        r.again().await;
        r.connect().await;
        if !by_explorer {
            r.h.explore("one");
            r.h.keys("o");
            r.h.type_text("i");
            r.h.type_text("select 1");
            r.h.key(KeyCode::Esc);
            r.pump().await;
        }
        let before = r.sessions();
        r.edit(OLD, NEW);
        r.h.advance(Duration::from_secs(300));
        r.pump().await;
        let id = r.h.app.profiles.iter().find(|p| p.name == "one").unwrap().id;
        assert!(r.h.app.conns.get(id).unwrap().idle_closed.is_some(), "closed for being idle");
        if by_explorer {
            r.run_in_a_new_tab();
        } else {
            r.h.ctrl('e');
        }
        r.pump().await;
        assert!(r.asked() && r.sessions() == before, "{by_explorer}: {}", r.h.screen(200, 40));
        r.no_password("the question");
        r.yes().await;
        assert!(r.sessions() > before && r.dsn().contains(NEW), "{by_explorer}: {}", r.h.screen(200, 40));
        r.no_password("after y");
    }
}

/// After an answer that was no, and after a login that failed, a run asks again: it does not go on with the
/// password that did not open.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_after_a_no_or_a_failed_login_asks_again() {
    for failed in [false, true] {
        let tag = format!("pw-again{failed}");
        let mut r = Run::address(&tag, &format!("dsn = \"host=db user=u password={OLD}\"")).await;
        let file = r.file().replacen("theme = \"dark\"", "theme = \"dark\"\nidle_disconnect = \"5m\"", 1);
        std::fs::write(r.dir.join("config.toml"), file).unwrap();
        r.again().await;
        r.connect().await;
        r.h.explore("one");
        r.h.keys("o");
        r.h.type_text("i");
        r.h.type_text("select 1");
        r.h.key(KeyCode::Esc);
        r.pump().await;
        r.h.advance(Duration::from_secs(300));
        r.pump().await;
        if failed {
            r.h.ctrl('e');
            r.pump().await;
            let error = DbError::Server(ServerMessage::from("password authentication failed".to_string()));
            r.h.meta_db("one", DbEvent::ConnectFailed { error, auth: true });
            r.pump().await;
            // The prompt that a refused login brings.
            r.read();
            r.h.key(KeyCode::Esc);
            r.pump().await;
            assert_eq!(r.h.overlay_kind(), None, "{}", r.h.screen(200, 40));
        }
        let before = r.sessions();
        r.edit(OLD, NEW);
        for n in 1..4 {
            r.h.ctrl('e');
            r.pump().await;
            assert!(r.asked() && r.sessions() == before, "{failed} {n}: {}", r.h.screen(200, 40));
            r.read();
            r.h.key(KeyCode::Esc);
            r.pump().await;
        }
        r.h.ctrl('e');
        r.pump().await;
        r.yes().await;
        assert!(r.sessions() > before && r.dsn().contains(NEW), "{failed}: {}", r.h.screen(200, 40));
    }
}

/// A login that never worked: each time the prompt for the password is closed. Once the file has the new one, a
/// run asks about it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_after_the_prompt_of_a_refused_login_was_closed_asks() {
    let mut r = Run::address("pw-refused", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    for by_console in [false, true] {
        r.h.explore("one");
        if by_console {
            r.h.keys("o");
        } else {
            r.h.key(KeyCode::Enter);
        }
        r.pump().await;
        let error = DbError::Server(ServerMessage::from("password authentication failed".to_string()));
        r.h.meta_db("one", DbEvent::ConnectFailed { error, auth: true });
        r.pump().await;
        assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Password), "{by_console}");
        r.read();
        r.h.key(KeyCode::Esc);
        r.pump().await;
    }
    if r.h.app.tabs.is_empty() {
        r.h.command("tab.new");
    }
    r.h.app.focus = datarig_tui::app::Focus::Editor;
    r.h.type_text("i");
    r.h.type_text("select 1");
    r.h.key(KeyCode::Esc);
    let before = r.sessions();
    r.edit(OLD, NEW);
    r.h.ctrl('e');
    r.pump().await;
    assert!(r.asked() && r.sessions() == before, "{}", r.h.screen(200, 40));
}

/// In a read-only environment that allows an extension's functions, a run asks the server for them first: that
/// is no way around the question.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_needs_the_extensions_first_asks_again_after_a_no() {
    let mut r = Run::address("pw-ext", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    let allowed = "[policy.prod]\nread_only = true\nread_only_extensions = [\"postgis\"]";
    let file = r.file().replacen("theme = \"dark\"", "theme = \"dark\"\nidle_disconnect = \"5m\"", 1);
    std::fs::write(r.dir.join("config.toml"), file.replacen("[policy.prod]", allowed, 1)).unwrap();
    r.again().await;
    r.connect().await;
    r.h.explore("one");
    r.h.keys("o");
    r.h.type_text("i");
    r.h.type_text("select 1");
    r.h.key(KeyCode::Esc);
    r.pump().await;
    let before = r.sessions();
    r.edit(OLD, NEW);
    r.h.advance(Duration::from_secs(300));
    r.pump().await;
    for n in 1..4 {
        r.h.ctrl('e');
        r.pump().await;
        assert!(r.asked() && r.sessions() == before, "{n}: {}", r.h.screen(200, 40));
        r.read();
        r.h.key(KeyCode::Esc);
        r.pump().await;
    }
}

/// `y`, and the password that was asked about is gone before it was read again: the old one is not used for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_to_a_password_that_is_gone_opens_nothing() {
    let mut r = Run::address("pw-yes-gone", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.edit(OLD, NEW);
    r.enter("one").await;
    assert!(r.asked());
    r.edit(&format!(" password={NEW}"), "");
    r.yes().await;
    assert!(!r.asked() && r.sessions() == 0, "{}", r.h.screen(200, 40));
    assert!(r.h.screen(200, 40).contains("Nothing was taken over"), "{}", r.h.screen(200, 40));
    r.enter("one").await;
    assert_eq!((r.sessions(), r.times_said("has no password for one any more")), (1, 1));
}

/// Another datarig moved the password beside the address to a store, and the address keeps its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_moved_from_beside_a_connection_string_is_no_change() {
    let address = format!("dsn = \"host=db user=u password={OLD}\"\ncolor = \"nosuch\"\npassword = \"zzPLAIN\"");
    let mut r = Run::address("pw-moved", &address).await;
    r.edit("password = \"zzPLAIN\"\n", "");
    r.enter("one").await;
    assert!(!r.asked() && r.sessions() == 1, "{}", r.h.screen(200, 40));
    assert_eq!(r.times_said("password"), 0, "{:?}", r.h.app.notices);
}

/// A test of the connection sends no password that the file no longer has. While it is connected it tries the one
/// that is in use, and says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_test_does_not_try_the_old_password() {
    let mut r = Run::address("pw-test", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.edit(OLD, NEW);
    r.h.explore("one");
    r.h.command("conn.test");
    r.pump().await;
    assert_eq!(r.logins(), 0);
    let screen = r.h.screen(200, 40);
    assert!(screen.contains("one was not opened: the config file has another password for it now"), "{screen}");
    r.edit(NEW, OLD);
    r.connect().await;
    r.edit(OLD, NEW);
    let before = r.logins();
    r.h.explore("one");
    r.h.command("conn.test");
    r.pump().await;
    assert_eq!((r.logins(), r.times_said("This window goes on with the one it has")), (before + 1, 1));
    r.no_password("a test");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_question_about_a_password_fits_a_small_screen() {
    for lang in [Lang::En, Lang::Ko] {
        let mut r = Run::address("pw-screen", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
        r.edit(OLD, NEW);
        r.h.app.i18n = datarig_i18n::I18n::new(lang);
        r.enter("one").await;
        assert!(r.asked());
        assert_screen!("config_take_password_80x24", lang, r.h.draw(80, 24));
    }
}

// ── every way to a session, after every end of one ──────────────────────────

/// An SSH tunnel that opens and leads nowhere.
struct Hop;

impl Dialer for Hop {
    fn dial(&self, _: &str, _: u16) -> BoxFuture<'static, Result<BoxedStream, DialError>> {
        Box::pin(async { Err(DialError::NotOpen) })
    }
}

impl OpenTunnel for Hop {
    fn is_open(&self) -> bool {
        true
    }

    fn lost(&self) -> BoxFuture<'static, Loss> {
        Box::pin(futures::future::pending())
    }

    fn close(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

#[derive(Default)]
struct Opens(AtomicUsize);

impl Tunnels for Opens {
    fn open(&self, _: TunnelRequest) -> BoxFuture<'static, Result<Arc<dyn OpenTunnel>, TunnelFailure>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Arc::new(Hop) as Arc<dyn OpenTunnel>) })
    }
}

/// How the last connection, or the attempt at one, ended.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// The server refused the login, and the prompt for another password was closed.
    Refused,
    /// The server did not answer in time.
    TimedOut,
    /// The question about the file was answered with no.
    No,
    /// Cancelled on its way.
    Cancelled,
    Idle,
    Disconnected,
    /// The server closed it.
    Lost,
}

impl Run {
    /// As [`Run::pump`], and not longer than it takes.
    pub(super) async fn settle(&mut self) {
        self.pump_for(Duration::from_millis(30)).await;
    }

    pub(super) fn one(&self) -> datarig_core::profile::ProfileId {
        self.h.app.profiles.iter().find(|p| p.name == "one").unwrap().id
    }

    pub(super) fn logins(&self) -> usize {
        self.h.driver.logins.lock().unwrap().len()
    }

    pub(super) fn answer(&mut self, ev: DbEvent) {
        self.h.meta_db("one", ev);
    }

    /// Whatever is open is answered with `Esc`. Whether the question about the file was among it.
    pub(super) async fn escape(&mut self) -> bool {
        let mut asked = false;
        for _ in 0..8 {
            if self.h.overlay_kind().is_none() {
                return asked;
            }
            asked |= self.asked() && self.h.screen(200, 45).contains("password: another one");
            self.no_password("a dialog");
            self.read();
            self.h.key(KeyCode::Esc);
            self.settle().await;
        }
        panic!("does not close:\n{}", self.h.screen(200, 45));
    }

    /// The program with the file as `change` makes it.
    pub(super) async fn quick(tag: &str, change: impl Fn(&str) -> String) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-now-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let of_one = |l: &&str| !["password_source = \"command\"", "password_command"].iter().any(|k| l.starts_with(k));
        let file = text(&dir).lines().filter(of_one).collect::<Vec<_>>().join("\n");
        std::fs::write(dir.join("config.toml"), change(&file)).unwrap();
        let (cfg, e) = load(Some(dir.join("config.toml")));
        assert!(e.is_none(), "{e:?}");
        let (mut app, clock) = new_app_with_clock(&cfg, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()));
        let (store, driver) = (Arc::new(MemoryStore::new()), FakeDriver::default());
        driver.monitor.store(true, Ordering::SeqCst);
        let mut h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock }.with_fake_driver();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        h.app.start(tx, Startup::Normal);
        let mut run = Run { h, rx, dir, tunnels: Arc::default(), reached: 0, attempts: HashMap::new() };
        run.settle().await;
        run.h.app.first_frame_drawn();
        run.settle().await;
        run
    }

    /// To where nothing is connected any more and the file has another password.
    async fn end(&mut self, how: End) {
        let auth = || DbError::Server(ServerMessage::from("password authentication failed".to_string()));
        if how == End::No {
            self.edit(OLD, NEW);
        }
        self.h.explore("one");
        self.h.key(KeyCode::Enter);
        self.settle().await;
        match how {
            End::Refused | End::TimedOut => {
                assert_eq!(self.logins(), 1, "{how:?}: {}", self.h.screen(200, 45));
                let refused = how == End::Refused;
                let error = if refused { auth() } else { DbError::Connection(Fault::other("timed out")) };
                self.answer(DbEvent::ConnectFailed { error, auth: refused });
                self.settle().await;
                assert_eq!(self.h.overlay_kind() == Some(OverlayKind::Password), refused);
                self.escape().await;
            }
            End::No => {
                assert!(self.logins() == 0 && self.escape().await, "{}", self.h.screen(200, 45));
            }
            End::Cancelled => {
                assert_eq!(self.logins(), 1);
                self.h.explore("one");
                self.h.command("conn.disconnect");
            }
            End::Idle | End::Disconnected | End::Lost => {
                self.answer(DbEvent::Connected);
                self.settle().await;
                match how {
                    End::Idle => self.h.advance(Duration::from_secs(300)),
                    End::Lost => self.answer(DbEvent::Lost { error: DbError::Connection(Fault::other("gone")) }),
                    _ => {
                        self.h.explore("one");
                        self.h.command("conn.disconnect");
                    }
                }
            }
        }
        self.settle().await;
        self.escape().await;
        assert_ne!(self.h.app.conns.state(self.one()), NodeState::Connected, "{how:?}");
        if how != End::No {
            self.edit(OLD, NEW);
        }
    }
}

/// The ways to a session, or to a login without one.
pub(super) const WAYS: [Door; 13] = [
    ("Enter in the explorer", |h| h.key(KeyCode::Enter)),
    ("expand in the explorer", |h| h.command("explorer.expand")),
    ("refresh in the explorer", |h| h.command("explorer.refresh")),
    ("a console", |h| h.command("conn.open_console")),
    ("a run", |h| {
        h.app.focus = datarig_tui::app::Focus::Editor;
        h.ctrl('e');
    }),
    ("a reconnect", |h| h.command("conn.reconnect_current")),
    ("its name", |h| {
        // With a tab of its own it only goes there.
        let (tab, one) = (h.app.tab().id, h.app.tab().profile);
        h.app.tabs.bind(tab, None);
        h.command("conn one");
        h.app.tabs.bind(tab, one);
    }),
    ("a monitor", |h| h.command("monitor")),
    ("a new console", |h| h.command("tab.new_console")),
    ("an export", |h| h.command("explorer.export")),
    ("an import", |h| h.command("explorer.import")),
    ("a test", |h| h.command("conn.test")),
    ("a test of the tab's", |h| h.command("conn.test_current")),
];

/// The ways are ways: with the file as it was, each leads to a login, but for those that need a connection first.
#[tokio::test(flavor = "multi_thread")]
async fn each_way_logs_in_when_the_file_is_as_it_was() {
    let mut none = Vec::new();
    for (n, (way, go)) in WAYS.into_iter().enumerate() {
        let mut r = Run::quick(&format!("each{n}"), |file| {
            let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"\n";
            file.replacen(fields, &format!("dsn = \"host=db user=u password={OLD}\"\n"), 1)
        })
        .await;
        let one = r.one();
        r.h.app.tabs.open(datarig_tui::app::tabs::TabKind::Console, Some(one), Editor::new("select 1"));
        r.h.explore("one");
        go(&mut r.h);
        r.settle().await;
        if r.logins() == 0 {
            none.push(way);
        }
    }
    // These are for one that is connected.
    assert_eq!(none, ["refresh in the explorer", "an export", "an import"]);
}

/// Each of [`WAYS`] after each [`End`], directly, through a tunnel, and in a read-only environment that asks the
/// server first: once the file has another password, none sends the old one, and none opens a tunnel for it. The
/// driver notes what a server would be sent. A run then asks, and with `y` the new one is sent.
#[tokio::test(flavor = "multi_thread")]
async fn no_way_after_no_end_sends_the_password_that_the_file_no_longer_has() {
    let ends = [End::Refused, End::TimedOut, End::No, End::Cancelled, End::Idle, End::Disconnected, End::Lost];
    let extensions = "[policy.prod]\nread_only = true\nread_only_extensions = [\"postgis\"]";
    for place in ["direct", "tunnel", "extensions"] {
        for end in ends {
            for (n, (way, go)) in WAYS.into_iter().enumerate() {
                let what = format!("{place}, {end:?}, {way}");
                let hop = if place == "tunnel" { "\ntunnel = \"hop\"" } else { "" };
                let mut r = Run::quick(&format!("way-{place}{end:?}{n}"), |file| {
                    let file = file.replacen("theme = \"dark\"", "theme = \"dark\"\nidle_disconnect = \"5m\"", 1);
                    let file = file.replacen(
                        "[policy.prod]",
                        if hop.is_empty() && place != "direct" { extensions } else { "[policy.prod]" },
                        1,
                    );
                    let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"\n";
                    file.replacen(fields, &format!("dsn = \"host=db user=u password={OLD}\"{hop}\n"), 1)
                })
                .await;
                let opens = Arc::new(Opens::default());
                r.h.app.set_tunnels(opens.clone());
                let one = r.one();
                r.h.app.tabs.open(datarig_tui::app::tabs::TabKind::Console, Some(one), Editor::new("select 1"));
                r.end(end).await;
                let (sent, opened) = (r.logins(), opens.0.load(Ordering::SeqCst));
                let old = |r: &Run| {
                    let all = r.h.driver.logins.lock().unwrap();
                    all[sent..].iter().filter(|l| l.contains(OLD)).count()
                };
                r.h.explore("one");
                go(&mut r.h);
                r.settle().await;
                assert_eq!(old(&r), 0, "{what}: {}", r.h.screen(200, 45));
                r.escape().await;
                // And once more by a run, which has to come to the question.
                let mut asked = false;
                for _ in 0..3 {
                    r.h.app.tabs.activate(0);
                    WAYS[4].1(&mut r.h);
                    r.settle().await;
                    assert_eq!(old(&r), 0, "{what}, then a run: {}", r.h.screen(200, 45));
                    assert_eq!(opens.0.load(Ordering::SeqCst), opened, "{what}: a tunnel");
                    asked = r.asked();
                    if asked {
                        break;
                    }
                    r.escape().await;
                }
                assert!(asked, "{what}: {}", r.h.screen(200, 45));
                r.read();
                r.h.keys("y");
                r.settle().await;
                let all = r.h.driver.logins.lock().unwrap()[sent..].to_vec();
                assert!(!all.is_empty() && all.iter().all(|l| l.contains(NEW)), "{what}: {all:?}");
                r.no_password(&what);
            }
        }
    }
}

impl Run {
    /// A console on `one` whose session is open.
    pub(super) async fn console(&mut self) -> datarig_tui::app::tabs::TabId {
        let one = self.one();
        let tab = self.h.app.tabs.open(datarig_tui::app::tabs::TabKind::Console, Some(one), Editor::new("select 1"));
        let before = self.logins();
        self.run_here().await;
        for _ in 0..200 {
            if self.logins() > before {
                break;
            }
            self.settle().await;
        }
        assert_eq!(self.logins(), before + 1, "{}", self.h.screen(200, 45));
        self.tab_says(tab, DbEvent::Connected);
        tab
    }

    pub(super) async fn run_here(&mut self) {
        self.h.app.focus = datarig_tui::app::Focus::Editor;
        self.h.ctrl('e');
        self.settle().await;
    }

    pub(super) fn tab_says(&mut self, tab: datarig_tui::app::tabs::TabId, ev: DbEvent) {
        let generation = self.h.app.tabs.get(tab).unwrap().exec.generation;
        self.h.app.on_app_event(AppEvent::Db { target: EventTarget::Tab(tab), generation, ev });
    }

    pub(super) fn has_session(&self, tab: datarig_tui::app::tabs::TabId) -> bool {
        self.h.app.tabs.get(tab).unwrap().exec.session.is_some()
    }

    pub(super) fn old_logins(&self) -> usize {
        self.h.driver.logins.lock().unwrap().iter().filter(|l| l.contains(OLD)).count()
    }
}

pub(super) fn gone() -> DbError {
    DbError::Connection(Fault::other("the server went away"))
}

/// The explorer's session is lost and does not come back, and a tab's is still there with what runs in it: another
/// run tries again, and closes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_reconnect_leaves_an_open_session_alone() {
    let mut r = Run::address("pw-live", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.connect().await;
    let first = r.console().await;
    assert!(r.has_session(first));
    r.answer(DbEvent::Lost { error: gone() });
    let one = r.one();
    let second = r.h.app.tabs.open(datarig_tui::app::tabs::TabKind::Console, Some(one), Editor::new("select 2"));
    for n in 0..3 {
        r.run_here().await;
        r.h.meta_db("one", DbEvent::ConnectFailed { error: gone(), auth: false });
        r.tab_says(second, DbEvent::ConnectFailed { error: gone(), auth: false });
        r.settle().await;
        assert!(r.has_session(first), "{n}: {}", r.h.screen(200, 45));
    }
}

/// Sessions that are on their way are not open: two consoles after a loss send no old password, one after the other.
#[tokio::test(flavor = "multi_thread")]
async fn two_consoles_after_a_loss_do_not_send_the_old_password() {
    let mut r = Run::address("pw-two", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.connect().await;
    let tabs = [r.console().await, r.console().await];
    let before = r.old_logins();
    for tab in tabs {
        r.tab_says(tab, DbEvent::Lost { error: gone() });
    }
    r.answer(DbEvent::Lost { error: gone() });
    r.edit(OLD, NEW);
    r.h.app.focus = datarig_tui::app::Focus::Editor;
    for i in 0..2 {
        r.h.app.tabs.activate(i);
        r.h.ctrl('e');
    }
    r.settle().await;
    assert_eq!(r.old_logins(), before, "{}", r.h.screen(200, 45));
}

/// The import's dialog stays when the server closed every session. A window that is open is no session: the table is
/// not read again with the password that the file no longer has.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_that_was_open_does_not_send_the_old_password_after_a_loss() {
    let mut r = Run::address("pw-import", &format!("dsn = \"host=db user=u password={OLD}\"")).await;
    r.connect().await;
    let one = r.one();
    std::fs::write(r.dir.join("x.csv"), "id\n1\n").unwrap();
    r.h.app.open_import(one, None, datarig_core::edit::TableRef { schema: "s".into(), name: "t".into() });
    r.pump().await;
    assert_eq!(r.logins(), 2, "its own session");
    r.h.type_text(&r.dir.join("x.csv").display().to_string());
    let lost = || DbError::Connection(Fault::other("the server went away"));
    let (target, generation) = r.h.app.import().unwrap().session_now();
    r.h.app.on_app_event(AppEvent::Db { target, generation, ev: DbEvent::Lost { error: lost() } });
    r.h.meta_db("one", DbEvent::Lost { error: lost() });
    r.pump().await;
    r.edit(OLD, NEW);
    r.h.key(KeyCode::Enter);
    r.pump().await;
    let all = r.h.driver.logins.lock().unwrap().clone();
    assert_eq!(all.len(), 2, "{all:?}\n{}", r.h.screen(200, 45));
    let screen = r.h.screen(200, 45);
    assert!(screen.contains("another password for it now"), "{screen}");
    r.no_password("the import");
    // Without the dialog, a run asks.
    r.h.key(KeyCode::Esc);
    r.settle().await;
    r.h.app.tabs.open(datarig_tui::app::tabs::TabKind::Console, Some(one), Editor::new("select 1"));
    let mut asked = false;
    for _ in 0..3 {
        r.run_here().await;
        asked |= r.asked();
    }
    assert!(asked && r.logins() == 2, "{}", r.h.screen(200, 45));
}
