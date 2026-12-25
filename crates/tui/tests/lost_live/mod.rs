//! A connection cut under a statement that writes (#1183), against a real database, shared by the
//! `integration_*` targets of each engine (each includes this file with `#[path]`).

use super::import_live::run::Proxy;
use datarig_tui::app::tabs::SessionThere;
use datarig_tui::app::{App, AppEvent};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

/// The server of `url` through `line`.
pub fn through(url: &str, line: &Proxy) -> String {
    let at = url.rfind('@').expect("a login") + 1;
    let end = url[at..].find('/').map_or(url.len(), |i| at + i);
    format!("{}127.0.0.1:{}{}", &url[..at], line.port, &url[end..])
}

/// The address of `url`'s server.
pub fn address(url: &str) -> String {
    let at = url.rfind('@').expect("a login") + 1;
    url[at..].split('/').next().unwrap_or_default().to_string()
}

async fn pump(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, most: Duration, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + most;
    while !done(app) {
        match tokio::time::timeout(end.saturating_duration_since(Instant::now()), rx.recv()).await {
            Ok(Some(ev)) => app.on_app_event(ev),
            _ => return,
        }
    }
}

/// Run `sql`, which takes over a second, in the active tab of `app`, whose sessions go through
/// `line`. The connection is cut while it runs, or (`answer`) after `written` found what it wrote:
/// then only its answer was lost. The app says that it is not known to be committed; what it gives
/// back is the query it shows with that, which says whether the lost session is still there.
pub async fn under_a_write<F: Future<Output = bool>>(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    line: &Proxy,
    sql: &str,
    (answer, asked): (bool, bool),
    written: impl Fn() -> F,
) -> Option<String> {
    if asked {
        // After its first run the session is asked for that query; others say it as they connect.
        app.run(vec!["SELECT 1".to_string()]);
        pump(app, rx, Duration::from_secs(15), |a| matches!(a.tab().exec.there, SessionThere::Known(_))).await;
        assert!(matches!(app.tab().exec.there, SessionThere::Known(_)), "{:?}", app.tab().exec.there);
    }
    app.run(vec![sql.to_string()]);
    if app.overlays.run_confirm().is_some() {
        app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    }
    pump(app, rx, Duration::from_millis(400), |_| false).await;
    assert!(app.tab().exec.running.is_some(), "{sql} still runs: {:?}", app.tab().status);
    if answer {
        line.to_client.store(false, Ordering::SeqCst);
        let start = Instant::now();
        while !written().await {
            assert!(start.elapsed() < Duration::from_secs(15), "{sql} is never committed");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    line.cut();
    let status = |a: &App| a.tab().status.as_ref().map(|n| n.render(&a.i18n).to_string()).unwrap_or_default();
    pump(app, rx, Duration::from_secs(15), |a| status(a).contains("Not known")).await;
    let said = status(app);
    assert!(said.starts_with("Not known if it was committed, check the data"), "{sql}: {said}");
    assert!(app.tab().exec.running.is_none());
    let notes = app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string()).collect::<Vec<_>>();
    notes.iter().find_map(|n| n.split_once("the table shows how. ")).map(|(_, sql)| sql.to_string())
}
