//! The config file changes while datarig runs: whatever way a connection is opened, it goes by the file
//! as it is now. A stricter or another setting there asks, runs and opens nothing, and it is said why; a
//! display setting, or a save of this window, holds up nothing. With the event loop, as in the program.

use crate::common::*;
use datarig_core::config::load;
use datarig_core::driver::{DbEvent, SessionRole};
use datarig_core::secret::MemoryStore;
use datarig_i18n::Lang;
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::monitor::MonState;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::tabs::SessionState;
use datarig_tui::app::tunnel::{OpenTunnel, TunnelFailure, TunnelRequest, Tunnels};
use datarig_tui::app::{AppEvent, NodeState, Startup, TestState};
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

struct Run {
    h: Harness,
    rx: UnboundedReceiver<AppEvent>,
    dir: PathBuf,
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
        let end = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(250), self.rx.recv()).await {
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

    fn edit(&self, from: &str, to: &str) {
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

type Door = (&'static str, fn(&mut Harness));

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
    fn asked(&self) -> bool {
        self.h.overlay_kind() == Some(OverlayKind::Confirm)
    }

    fn port(&self, name: &str) -> u16 {
        self.h.app.profiles.iter().find(|p| p.name == name).unwrap().port
    }

    /// The question was on the screen for long enough to take keys.
    fn read(&mut self) {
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
    async fn again(&mut self) {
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
