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

/// Change the first row's second cell of `select`'s result to `to`, cut `line` and apply the change: the app connects
/// again, and applies it on the new session. `meanwhile` happens between the two. What the app says at the end.
#[allow(dead_code)]
pub async fn an_edit_over_a_cut<F: Future<Output = ()>>(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    line: &Proxy,
    (select, to): (&str, &str),
    meanwhile: impl FnOnce() -> F,
) -> String {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    use datarig_tui::app::tabs::SessionState;
    use datarig_tui::app::{Focus, Results};
    const MOST: Duration = Duration::from_secs(20);
    let press = |app: &mut App, c| app.handle_event(Event::Key(KeyEvent::new(c, KeyModifiers::NONE)));
    let rows = |a: &App| matches!(a.tab().results, Results::Rows(_)) && a.tab().exec.running.is_none();
    let edit = |a: &App, f: fn(&datarig_tui::app::edit::EditState) -> bool| match &a.tab().results {
        Results::Rows(rs) => f(&rs.edit),
        _ => false,
    };
    pump(app, rx, MOST, |a| a.tab_keys(a.tab()).catalog().is_some()).await;
    app.run(vec![select.to_string()]);
    pump(app, rx, MOST, rows).await;
    app.focus = Focus::Results;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (0, 1);
    app.dispatch(Action::Edit(EditAction::Cell));
    pump(app, rx, MOST, |a| a.tab().cell_edit.is_some()).await;
    let old = app.tab().cell_edit.as_ref().expect("an editor").input.text().chars().count();
    (0..old).for_each(|_| press(app, KeyCode::Backspace));
    to.chars().for_each(|c| press(app, KeyCode::Char(c)));
    press(app, KeyCode::Enter);
    pump(app, rx, MOST, |a| edit(a, |e| e.place_known())).await;
    assert!(edit(app, |e| e.place_known()), "the session told where it stands");
    line.cut_these();
    // Noticed while the session waits, before anything is sent.
    pump(app, rx, MOST, |a| a.tab().exec.state == SessionState::Lost).await;
    assert_eq!(app.tab().exec.state, SessionState::Lost);
    meanwhile().await;
    app.dispatch(Action::Edit(EditAction::Apply));
    pump(app, rx, MOST, |a| a.ask.is_some()).await;
    let asked = app.ask.as_ref().map(|a| a.forms[0].clone()).unwrap_or_default();
    assert!(asked.contains("Read on an earlier session"), "{asked:?}, {:?}", app.transient);
    app.status_ask_drawn(Instant::now());
    tokio::time::sleep(Duration::from_millis(600)).await;
    press(app, KeyCode::Char('y'));
    pump(app, rx, MOST, |a| !edit(a, |e| e.applying.is_some())).await;
    app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default()
}
