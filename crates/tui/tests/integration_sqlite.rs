//! The explorer -> a real SQLite file, driven through `App` like the binary does. Each test
//! makes its file in a scratch folder: no server, so the tests run everywhere.

use datarig_core::config::Config;
use datarig_core::profile::{ConnectionConfig, ProfileId};
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::{App, AppEvent, Startup};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// A scratch folder, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-tui-sqlite-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A database file made with `sql` run on it.
    fn db(&self, sql: &str) -> PathBuf {
        let path = self.0.join("it.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app_with(profile: ConnectionConfig) -> (App, UnboundedReceiver<AppEvent>) {
    let cfg = Config { connections: vec![profile], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    (app, rx)
}

fn profile(path: &std::path::Path) -> ConnectionConfig {
    ConnectionConfig {
        name: "it-sqlite".into(),
        driver: "sqlite".into(),
        path: Some(path.to_str().unwrap().to_string()),
        ..ConnectionConfig::default()
    }
}

fn first(app: &App) -> ProfileId {
    app.profiles[0].id
}

/// Feed background events into the app until `done` (or fail after `secs`).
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

/// The first cell of the current tab's result.
fn cell(app: &App) -> Option<String> {
    match &app.tab().results {
        datarig_tui::app::Results::Rows(rs) => match rs.cell(0, 0) {
            datarig_tui::widgets::grid::CellRef::Here(c) => c.clone(),
            _ => None,
        },
        _ => None,
    }
}

fn idle(app: &App) -> bool {
    app.tab().exec.running.is_none()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_connects_from_the_explorer_and_runs_statements() {
    let dir = Scratch::new("run");
    let path = dir.db("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO t(name) VALUES ('a'), ('b');");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    assert_eq!(app.tab().profile, Some(id), "the first connect opens its console");

    app.run(vec!["SELECT count(*) FROM t".into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("2"));

    app.run(vec!["INSERT INTO t(name) VALUES ('c')".into()]);
    pump(&mut app, &mut rx, 10, idle).await;
    app.run(vec!["SELECT name FROM t ORDER BY id DESC".into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("c"));
    // The write is in the file.
    let n: i64 =
        rusqlite::Connection::open(&path).unwrap().query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_file_fails_to_connect_and_is_never_created() {
    let dir = Scratch::new("missing");
    let path = dir.0.join("missing.db");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 10, |a| a.conns.attempt().is_none()).await;
    assert!(!app.conns.is_connected(id));
    assert!(app.conns.get(id).is_some_and(|c| c.error.is_some()), "the node shows why");
    assert!(!path.exists());
}
