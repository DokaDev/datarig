//! The explorer -> a real SQL Server, driven through `App` like the binary does (2022 and 2025
//! in CI's `integration (SQL Server)` jobs): a profile connects and runs statements, a batch of
//! several among them.
//!
//! `DATARIG_TEST_MSSQL_URL` as for the driver's tests; unset, each test prints `SKIPPED` (with
//! `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only a temporary table is made.

use datarig_core::config::Config;
use datarig_core::profile::{ConnectionConfig, ProfileId};
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::{App, AppEvent, Startup};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) {
        Some(url) => Some(url),
        None => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set DATARIG_TEST_MSSQL_URL");
            None
        }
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
async fn a_profile_connects_from_the_explorer_and_runs_statements() {
    let Some(url) = url("a_profile_connects_from_the_explorer_and_runs_statements") else { return };
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    assert_eq!(app.tab().profile, Some(id), "the first connect opens its console");

    app.run(vec!["SELECT COUNT(*) FROM sys.schemas WHERE name = N'dbo'".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("1"));

    app.run(vec!["CREATE TABLE #zz_t (id int, name nvarchar(10))".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    app.run(vec!["INSERT INTO #zz_t VALUES (1, N'a'), (2, N'b')".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    // A batch whose variable the statement after it uses.
    app.run(vec!["DECLARE @n int = 2 SELECT name FROM #zz_t WHERE id = @n".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("b"));
}
