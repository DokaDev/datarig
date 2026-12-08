//! `g d` and `g r` (#324) against a real database, shared by the `integration_*` targets of
//! each engine (each includes this file with `#[path]`): from a row of a result, the table tab a
//! key opens, as the user sees it.

use datarig_tui::app::{App, AppEvent, Focus, Results};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

/// What `g d` or `g r` did from a row: the table tab it opened (its table, its filter, its rows,
/// what its status line says), or why it did not (the status line).
#[derive(Debug)]
pub enum Followed {
    Opened { table: String, filter: String, rows: usize, said: String },
    Refused(String),
}

impl Followed {
    /// The tab opened: its table, filter, rows and status line. Panics when refused.
    pub fn opened(self) -> (String, String, usize, String) {
        match self {
            Followed::Opened { table, filter, rows, said } => (table, filter, rows, said),
            Followed::Refused(said) => panic!("refused: {said}"),
        }
    }

    /// Why it was refused. Panics when a tab opened.
    pub fn refused(self) -> String {
        match self {
            Followed::Refused(said) => said,
            other => panic!("opened: {other:?}"),
        }
    }
}

fn press(app: &mut App, code: KeyCode) {
    let m = match code {
        KeyCode::Char(c) if c.is_ascii_uppercase() => KeyModifiers::SHIFT,
        _ => KeyModifiers::NONE,
    };
    app.handle_event(Event::Key(KeyEvent::new(code, m)));
}

/// Feed background events into the app until `done` (or fail after `secs`).
pub async fn pump_until(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, secs: u64, done: impl Fn(&App) -> bool) {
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

/// Run `sql` in the active tab and wait for its rows.
pub async fn rows_of(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, sql: &str) -> usize {
    app.run(vec![sql.to_string()]);
    let done = |a: &App| {
        a.tab().exec.running.is_none()
            && !a.tab_busy(a.tab().id)
            && matches!(&a.tab().results, Results::Rows(_) | Results::Error(_))
    };
    pump_until(app, rx, 30, done).await;
    match &app.tab().results {
        Results::Rows(rs) => rs.rows.len(),
        Results::Error(e) => panic!("{sql}: {e}"),
        _ => panic!("{sql}: no rows"),
    }
}

/// From tab `from`'s result (by position): the cursor on row `row` of column `col`, `g` and
/// `way` (`d` or `r`) pressed, the chooser's item with `pick` in its text picked when it asks;
/// the new tab's run waited for.
pub async fn follow(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    from: usize,
    row: usize,
    col: &str,
    way: char,
    pick: Option<&str>,
) -> Followed {
    assert!(app.tabs.activate(from));
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    let c = rs.columns.iter().position(|c| c.meta.name == col).unwrap_or_else(|| panic!("no column {col}"));
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (row, c, None);
    app.focus = Focus::Results;
    app.transient = None;
    let before = app.tab().id;
    press(app, KeyCode::Char('g'));
    press(app, KeyCode::Char(way));
    if let Some(text) = pick {
        let items: Vec<String> = app.overlays.chooser().expect("a chooser").items.iter().map(|i| i.1.clone()).collect();
        let i = items.iter().position(|i| i.contains(text)).unwrap_or_else(|| panic!("{text:?} in {items:?}"));
        for _ in 0..i {
            press(app, KeyCode::Char('j'));
        }
        press(app, KeyCode::Enter);
    }
    if app.tab().id == before {
        let said = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
        return Followed::Refused(said);
    }
    let landed = |a: &App| {
        a.tab().exec.running.is_none()
            && !a.tab_busy(a.tab().id)
            && a.tab().doc.table_query.as_ref().is_some_and(|q| {
                q.failure().is_some() || q.requested.as_ref().is_some_and(|(_, r)| q.shown.as_ref() == Some(r))
            })
    };
    pump_until(app, rx, 30, landed).await;
    let t = app.tab();
    let tq = t.doc.table_query.as_ref().unwrap();
    let filter = tq.applied().filter.as_ref().map(|f| f.text.clone()).unwrap_or_default();
    let rows = match &t.results {
        Results::Rows(rs) => rs.rows.len(),
        _ => 0,
    };
    let said = t.status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
    Followed::Opened { table: t.doc.table.as_ref().unwrap().label(), filter, rows, said }
}

/// The position of the tab whose applied filter is `filter`.
pub fn tab_with(app: &App, filter: &str) -> usize {
    app.tabs.iter().position(|t| datarig_tui::app::table_query::applied_filter(t) == Some(filter)).expect("the tab")
}
