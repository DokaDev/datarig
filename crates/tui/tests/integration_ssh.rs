//! A profile through the real SSH bastion of the tests, driven through `App`
//! like the binary does: the explorer connects, the host key is asked about and trusted in
//! datarig's own file, the database behind the bastion answers, a lost tunnel shows on the
//! node and the next use connects again. Two profiles naming one tunnel preset share one SSH
//! connection. A MySQL profile connects through it too.
//!
//! Needs the bastion of `dev/docker-compose.yml` (profile `ssh`) and its fixture:
//! `DATARIG_SSH_FIXTURE` and `DATARIG_TEST_SSH_BASTION` (see `crates/ssh/tests/bastion.rs`).
//! Unset locally: a visible `SKIPPED` line; with `DATARIG_REQUIRE_SSH=1` (CI) the test fails.
//! Home, data and state directories are scratch ones: the user's `~/.ssh` is never read.

use datarig_core::config::Config;
use datarig_core::paths::Paths;
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::ssh::{SshAuth, SshSettings};
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::overlay::ConfirmAction;
use datarig_tui::app::tunnel::SshTunnels;
use datarig_tui::app::{App, AppEvent, Startup};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

struct Bastion {
    fixture: PathBuf,
    host: String,
    port: u16,
}

fn bastion(test: &str) -> Option<Bastion> {
    let fixture = std::env::var("DATARIG_SSH_FIXTURE").ok().filter(|v| !v.is_empty());
    let addr = std::env::var("DATARIG_TEST_SSH_BASTION").ok().filter(|v| !v.is_empty());
    match (fixture, addr) {
        (Some(f), Some(a)) => {
            let (host, port) = a.rsplit_once(':').expect("host:port");
            Some(Bastion { fixture: PathBuf::from(f), host: host.into(), port: port.parse().unwrap() })
        }
        _ => {
            if std::env::var("DATARIG_REQUIRE_SSH").is_ok_and(|v| v == "1") {
                panic!("DATARIG_SSH_FIXTURE and DATARIG_TEST_SSH_BASTION must be set when DATARIG_REQUIRE_SSH=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: no SSH bastion (see crates/ssh/tests/bastion.rs)");
            None
        }
    }
}

/// A scratch directory of the test, removed with everything in it when it goes out of scope
/// (also when the test fails).
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let d = std::env::temp_dir().join(format!("datarig-tui-ssh-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

async fn pump(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, secs: u64, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(app) {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(ev)) => app.on_app_event(ev),
            Ok(None) => panic!("event channel closed"),
            Err(_) => panic!("timed out after {secs}s (status {:?}, notices {:?})", app.status, app.notices),
        }
    }
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

/// The question that opened by itself has been on screen a moment (drawn, then as long as such a
/// question waits before it takes a key).
async fn seen(app: &mut App) {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    t.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
    tokio::time::sleep(datarig_tui::app::overlay::ARM_DELAY + Duration::from_millis(50)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_connects_through_the_bastion() {
    let Some(b) = bastion("a_profile_connects_through_the_bastion") else { return };
    let home = scratch("home");
    let data = scratch("data");
    let profile = ConnectionConfig {
        name: "behind-bastion".into(),
        host: "postgres".into(),
        port: 5432,
        ssh: Some(SshSettings {
            enabled: true,
            host: b.host.clone(),
            port: b.port,
            user: "tunnel".into(),
            auth: SshAuth::Key,
            key_file: Some(b.fixture.join("id_rsa.pem").display().to_string()),
            ..SshSettings::default()
        }),
        ..ConnectionConfig::test_db()
    };
    let store = Arc::new(MemoryStore::new());
    store.set(&profile.id.account(), "datarig").unwrap();
    let id = profile.id;
    let cfg = Config { connections: vec![profile], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    let state = scratch("state");
    app.set_paths(Paths { data: Some(data.to_path_buf()), state: Some(state.to_path_buf()) });
    // What's new would open over the screen at launch.
    app.whats_new_paused = true;
    let h = home.to_path_buf();
    app.set_env_lookup(Arc::new(move |k: &str| (k == "HOME").then(|| h.display().to_string())));
    app.set_tunnels(Arc::new(SshTunnels));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Enter);
    // The bastion is new: asked about, and trusted.
    pump(&mut app, &mut rx, 20, |a| a.overlays.confirm().is_some_and(|c| c.action == ConfirmAction::TrustHostKey))
        .await;
    seen(&mut app).await;
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 20, |a| a.conns.is_connected(id)).await;
    let known = std::fs::read_to_string(data.join("known_hosts")).expect("trusted in datarig's file");
    assert!(known.contains(&format!("[{}]:{}", b.host, b.port)), "{known}");
    assert!(!home.join(".ssh").exists(), "the user's ~/.ssh is never written");
    pump(&mut app, &mut rx, 20, |a| a.conns.catalog(Some(id)).schemas.iter().any(|s| s == "shop")).await;
    // Connecting again later (after `x`) asks nothing: the key is known now.
    key(&mut app, KeyCode::Char('x'));
    assert!(!app.conns.is_connected(id));
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 20, |a| a.conns.is_connected(id) || a.overlays.confirm().is_some()).await;
    assert!(app.overlays.confirm().is_none(), "not asked again");
}

/// The MySQL server of the tests behind the bastion, when there is one
/// (`DATARIG_TEST_MYSQL_URL`, see `crates/drivers/mysql/tests/integration_mysql.rs`): its user
/// and password; the bastion reaches it as `mysql:3306`.
fn mysql_behind(test: &str) -> Option<(String, String)> {
    match std::env::var("DATARIG_TEST_MYSQL_URL").ok().filter(|v| !v.is_empty()) {
        Some(url) => {
            let d = datarig_core::profile::dsn::parse(&url).expect("a mysql:// URL");
            Some((d.user, d.password.unwrap_or_default()))
        }
        None => {
            if std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MYSQL_URL must be set when DATARIG_REQUIRE_MYSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: no MySQL (set DATARIG_TEST_MYSQL_URL)");
            None
        }
    }
}

/// A MySQL profile connects through the bastion: the driver speaks MySQL over the tunnel's
/// channel, as the PostgreSQL driver does.
#[tokio::test(flavor = "multi_thread")]
async fn a_mysql_profile_connects_through_the_bastion() {
    let Some(b) = bastion("a_mysql_profile_connects_through_the_bastion") else { return };
    let Some((user, password)) = mysql_behind("a_mysql_profile_connects_through_the_bastion") else { return };
    let home = scratch("my-home");
    let data = scratch("my-data");
    let profile = ConnectionConfig {
        name: "mysql-behind-bastion".into(),
        driver: "mysql".into(),
        host: "mysql".into(),
        port: 3306,
        user,
        database: "shop".into(),
        ssh: Some(SshSettings {
            enabled: true,
            host: b.host.clone(),
            port: b.port,
            user: "tunnel".into(),
            auth: SshAuth::Key,
            key_file: Some(b.fixture.join("id_ed25519").display().to_string()),
            ..SshSettings::default()
        }),
        ..ConnectionConfig::default()
    };
    let store = Arc::new(MemoryStore::new());
    store.set(&profile.id.account(), &password).unwrap();
    let id = profile.id;
    let cfg = Config { connections: vec![profile], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    let state = scratch("my-state");
    app.set_paths(Paths { data: Some(data.to_path_buf()), state: Some(state.to_path_buf()) });
    // What's new would open over the screen at launch.
    app.whats_new_paused = true;
    let h = home.to_path_buf();
    app.set_env_lookup(Arc::new(move |k: &str| (k == "HOME").then(|| h.display().to_string())));
    app.set_tunnels(Arc::new(SshTunnels));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 20, |a| a.overlays.confirm().is_some_and(|c| c.action == ConfirmAction::TrustHostKey))
        .await;
    seen(&mut app).await;
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 20, |a| a.conns.is_connected(id)).await;
}

/// A TCP proxy to the bastion that can cut every connection through it (the test's own
/// connections only; the bastion and other clients are left alone).
struct Cutter {
    port: u16,
    conns: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
    /// Connections it took so far.
    accepted: Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Cutter {
    async fn start(to: (String, u16)) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let conns: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>> = Default::default();
        let accepted: Arc<std::sync::atomic::AtomicUsize> = Default::default();
        let (c, n) = (conns.clone(), accepted.clone());
        let task = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let to = to.clone();
                let h = tokio::spawn(async move {
                    if let Ok(mut out) = tokio::net::TcpStream::connect((to.0.as_str(), to.1)).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut out).await;
                    }
                });
                c.lock().unwrap().push(h.abort_handle());
            }
        });
        Cutter { port, conns, accepted, task }
    }

    /// Connections it took so far.
    fn accepted(&self) -> usize {
        self.accepted.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// End every connection through it (the proxy keeps listening).
    fn cut(&self) {
        for h in self.conns.lock().unwrap().drain(..) {
            h.abort();
        }
    }
}

impl Drop for Cutter {
    fn drop(&mut self) {
        self.cut();
        self.task.abort();
    }
}

/// The tunnel is lost while the user's transaction is open: the next statement connects the
/// profile again (a new tunnel), runs once, and says the transaction is gone.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_statement_after_a_lost_tunnel_connects_again() {
    let Some(b) = bastion("the_next_statement_after_a_lost_tunnel_connects_again") else { return };
    let cutter = Cutter::start((b.host.clone(), b.port)).await;
    let home = scratch("lost-home");
    let data = scratch("lost-data");
    let profile = ConnectionConfig {
        name: "behind-bastion".into(),
        host: "postgres".into(),
        port: 5432,
        ssh: Some(SshSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: cutter.port,
            user: "tunnel".into(),
            auth: SshAuth::Key,
            key_file: Some(b.fixture.join("id_rsa.pem").display().to_string()),
            keepalive: Some(1),
            ..SshSettings::default()
        }),
        ..ConnectionConfig::test_db()
    };
    let store = Arc::new(MemoryStore::new());
    store.set(&profile.id.account(), "datarig").unwrap();
    let id = profile.id;
    let cfg = Config { connections: vec![profile], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    let state = scratch("lost-state");
    app.set_paths(Paths { data: Some(data.to_path_buf()), state: Some(state.to_path_buf()) });
    // What's new would open over the screen at launch.
    app.whats_new_paused = true;
    let h = home.to_path_buf();
    app.set_env_lookup(Arc::new(move |k: &str| (k == "HOME").then(|| h.display().to_string())));
    app.set_tunnels(Arc::new(SshTunnels));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 20, |a| a.overlays.confirm().is_some_and(|c| c.action == ConfirmAction::TrustHostKey))
        .await;
    seen(&mut app).await;
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 20, |a| a.conns.is_connected(id) && !a.tabs.is_empty()).await;
    let run = |app: &mut App, sql: &str| {
        app.tab_mut().editor = datarig_tui::widgets::editor::Editor::new(sql);
        app.execute_current();
    };
    run(&mut app, "BEGIN");
    pump(&mut app, &mut rx, 20, |a| a.tab().exec.in_block && a.tab().exec.running.is_none()).await;
    run(&mut app, "SELECT 'before'");
    pump(&mut app, &mut rx, 20, |a| {
        a.tab().exec.running.is_none() && matches!(a.tab().results, datarig_tui::app::Results::Rows(_))
    })
    .await;
    // The tunnel's TCP connection ends. The sessions through it may see their end before the
    // tunnel's own loss arrives (then they say the server closed); the tunnel's words follow.
    cutter.cut();
    let error = |a: &App| a.conns.get(id).and_then(|c| c.error.as_ref()).map(|e| e.render(&a.i18n).to_string());
    pump(&mut app, &mut rx, 30, |a| {
        !a.conns.is_connected(id) && a.tab().exec.session.is_none() && error(a).is_some_and(|e| e.starts_with("SSH:"))
    })
    .await;
    let lost = error(&app);
    assert!(lost.as_deref().is_some_and(|e| e.starts_with("SSH:")), "{lost:?}");
    // The next statement connects again and runs once.
    run(&mut app, "SELECT 40 + 2");
    pump(&mut app, &mut rx, 30, |a| {
        a.tab().exec.running.is_none()
            && match &a.tab().results {
                datarig_tui::app::Results::Rows(rs) => matches!(
                    rs.cell(0, 0),
                    datarig_tui::widgets::grid::CellRef::Here(Some(v)) if v == "42"
                ),
                _ => false,
            }
    })
    .await;
    assert!(app.conns.is_connected(id));
    assert!(!app.tab().exec.in_block, "the user's transaction did not come back");
    let notices: Vec<String> = app.notices.iter().map(|n| n.render(&app.i18n).to_string()).collect();
    let status = app.status.as_ref().map(|s| s.render(&app.i18n).to_string()).unwrap_or_default();
    let said =
        notices.iter().chain(std::iter::once(&status)).any(|n| n.contains("the transaction that was open is gone"))
            || app
                .transient
                .as_ref()
                .is_some_and(|(f, _)| f.render(&app.i18n).contains("the transaction that was open is gone"));
    assert!(said, "said: {notices:?} {status:?}");
    let run_log: Vec<&str> = app.tab().exec.run.statements.iter().map(|s| s.sql.as_str()).collect();
    assert_eq!(run_log, ["SELECT 40 + 2"], "only the new statement ran");
}

/// The explorer's session is gone and the last tab is closed: the tunnel closes with it. A statement in the next tab
/// opens the tunnel again, and is answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_after_the_last_session_opens_the_tunnel_again() {
    let Some(b) = bastion("a_statement_after_the_last_session_opens_the_tunnel_again") else { return };
    let cutter = Cutter::start((b.host.clone(), b.port)).await;
    let home = scratch("last-home");
    let data = scratch("last-data");
    let profile = ConnectionConfig {
        name: "behind-bastion".into(),
        host: "postgres".into(),
        port: 5432,
        ssh: Some(SshSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: cutter.port,
            user: "tunnel".into(),
            auth: SshAuth::Key,
            key_file: Some(b.fixture.join("id_rsa.pem").display().to_string()),
            keepalive: Some(1),
            ..SshSettings::default()
        }),
        ..ConnectionConfig::test_db()
    };
    let store = Arc::new(MemoryStore::new());
    store.set(&profile.id.account(), "datarig").unwrap();
    let id = profile.id;
    let cfg = Config { connections: vec![profile], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    let state = scratch("last-state");
    app.set_paths(Paths { data: Some(data.to_path_buf()), state: Some(state.to_path_buf()) });
    // What's new would open over the screen at launch.
    app.whats_new_paused = true;
    let h = home.to_path_buf();
    app.set_env_lookup(Arc::new(move |k: &str| (k == "HOME").then(|| h.display().to_string())));
    app.set_tunnels(Arc::new(SshTunnels));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 20, |a| a.overlays.confirm().is_some_and(|c| c.action == ConfirmAction::TrustHostKey))
        .await;
    seen(&mut app).await;
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 20, |a| a.conns.is_connected(id) && !a.tabs.is_empty()).await;
    let run = |app: &mut App, sql: &str| {
        app.tab_mut().editor = datarig_tui::widgets::editor::Editor::new(sql);
        app.execute_current();
    };
    let answered = |a: &App, want: &str| {
        a.tab().exec.running.is_none()
            && matches!(&a.tab().results, datarig_tui::app::Results::Rows(rs)
                if matches!(rs.cell(0, 0), datarig_tui::widgets::grid::CellRef::Here(Some(v)) if v == want))
    };
    run(&mut app, "SELECT 1");
    pump(&mut app, &mut rx, 20, |a| answered(a, "1")).await;
    let (target, generation) = (datarig_tui::app::EventTarget::Meta(id), app.conns.get(id).expect("open").generation);
    let ev = datarig_core::driver::DbEvent::Lost { error: "terminated".into() };
    app.on_app_event(AppEvent::Db { target, generation, ev });
    assert!(app.conns.get(id).is_some_and(|c| c.tunnel.is_some()), "the tab works through it");
    app.dispatch(datarig_tui::app::action::Action::CloseTab);
    app.on_tick(Instant::now());
    assert!(app.conns.get(id).is_some_and(|c| c.tunnel.is_none()), "closed with the last session");
    app.dispatch(datarig_tui::app::action::Action::NewTab);
    run(&mut app, "SELECT 40 + 2");
    pump(&mut app, &mut rx, 30, |a| answered(a, "42")).await;
    assert!(app.conns.get(id).is_some_and(|c| c.tunnel.is_some()));
}

/// Two profiles that name the same tunnel preset reach the database behind the bastion through
/// ONE SSH connection: the proxy in front of the bastion sees one TCP connection for both (and
/// one host key question was asked). Its loss ends both, each saying why.
#[tokio::test(flavor = "multi_thread")]
async fn two_profiles_on_one_preset_share_one_ssh_connection() {
    use datarig_core::profile::tunnel::TunnelPreset;
    use datarig_tui::app::explorer::RowKind;
    use datarig_tui::app::tunnel::PresetState;
    let Some(b) = bastion("two_profiles_on_one_preset_share_one_ssh_connection") else { return };
    let cutter = Cutter::start((b.host.clone(), b.port)).await;
    let home = scratch("shared-home");
    let data = scratch("shared-data");
    let preset = TunnelPreset::new(
        "office",
        SshSettings {
            host: "127.0.0.1".into(),
            port: cutter.port,
            user: "tunnel".into(),
            auth: SshAuth::Key,
            key_file: Some(b.fixture.join("id_ed25519").display().to_string()),
            keepalive: Some(1),
            ..SshSettings::default()
        },
    );
    let profile = |name: &str| ConnectionConfig {
        name: name.into(),
        host: "postgres".into(),
        port: 5432,
        tunnel: Some("office".into()),
        ..ConnectionConfig::test_db()
    };
    let (orders, billing) = (profile("a-orders"), profile("b-billing"));
    let store = Arc::new(MemoryStore::new());
    for p in [&orders, &billing] {
        store.set(&p.id.account(), "datarig").unwrap();
    }
    let (a, bid, tid) = (orders.id, billing.id, preset.id);
    let cfg = Config { connections: vec![orders, billing], tunnels: vec![preset], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    let state = scratch("shared-state");
    app.set_paths(Paths { data: Some(data.to_path_buf()), state: Some(state.to_path_buf()) });
    // What's new would open over the screen at launch.
    app.whats_new_paused = true;
    let h = home.to_path_buf();
    app.set_env_lookup(Arc::new(move |k: &str| (k == "HOME").then(|| h.display().to_string())));
    app.set_tunnels(Arc::new(SshTunnels));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    // Both connect at once: one host key question for the two.
    app.explorer.select_kind(RowKind::Profile(a));
    key(&mut app, KeyCode::Enter);
    app.explorer.select_kind(RowKind::Profile(bid));
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 20, |a| a.overlays.confirm().is_some_and(|c| c.action == ConfirmAction::TrustHostKey))
        .await;
    seen(&mut app).await;
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 30, |app| app.conns.is_connected(a) && app.conns.is_connected(bid)).await;
    // Both read their catalogs through it.
    pump(&mut app, &mut rx, 20, |app| {
        [a, bid].iter().all(|p| app.conns.catalog(Some(*p)).schemas.iter().any(|s| s == "shop"))
    })
    .await;
    assert_eq!(cutter.accepted(), 1, "one SSH connection for both profiles");
    assert_eq!(app.preset_state(tid), PresetState::Open(2));
    assert!(app.overlays.confirm().is_none(), "one question");
    // Its loss ends both.
    cutter.cut();
    let error = |app: &App, p| app.conns.get(p).and_then(|c| c.error.as_ref()).map(|e| e.render(&app.i18n).to_string());
    pump(&mut app, &mut rx, 30, |app| {
        [a, bid].iter().all(|p| !app.conns.is_connected(*p) && error(app, *p).is_some_and(|e| e.starts_with("SSH:")))
    })
    .await;
    assert_eq!(app.preset_state(tid), PresetState::Dead);
    // One of them again: a new connection (and still one at a time).
    app.explorer.select_kind(RowKind::Profile(a));
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |app| app.conns.is_connected(a)).await;
    assert_eq!(cutter.accepted(), 2);
}
