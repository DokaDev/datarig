//! Changes made in a grid whose columns the user moved (#365), against a real database, shared by
//! the `integration_*` targets of each engine (each includes this file with `#[path]`): every way
//! a value gets into the grid (typed, NULL, one value over a range, a block, a new row) and a row
//! deleted, applied, then read again. Each value is of the column it was put in on screen.

use crate::follow_live::{pump_until, rows_of};
use datarig_tui::app::action::Action;
use datarig_tui::app::edit::EditAction;
use datarig_tui::app::{App, AppEvent, Focus, Results};
use datarig_tui::keymap::Ctx;
use datarig_tui::widgets::grid::GridState;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// The columns of the table the changes are made in, for its `CREATE TABLE` (`id` its key; a text
/// `a`, a number `n`, a date `d`, a text `b`).
pub fn columns(text: &str) -> String {
    format!("id int NOT NULL PRIMARY KEY, a {text}, n int, d date, b {text}")
}

/// The rows [`changes_go_where_they_show`] starts from.
pub fn insert(table: &str) -> String {
    let rows: Vec<String> = (1..=4).map(|i| format!("({i}, 'a{i}', {i}{i}, '2026-01-0{i}', 'b{i}')")).collect();
    format!("INSERT INTO {table} VALUES {}", rows.join(", "))
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let m = if c.is_ascii_uppercase() { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
        app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(c), m)));
    }
}

fn grid(app: &mut App) -> &mut GridState {
    &mut app.tab_mut().grid
}

/// The columns of the result as the grid shows them, by name.
fn on_screen(app: &App) -> Vec<String> {
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    let shown = app.tab().grid.shown_cols(rs.columns.len());
    shown.into_iter().map(|c| rs.columns[c].meta.name.clone()).collect()
}

/// The cursor on row `row` of the column shown as `name`, by the keys that go there on screen.
fn go(app: &mut App, row: usize, name: &str) {
    let at = on_screen(app).iter().position(|n| n == name).unwrap_or_else(|| panic!("no column {name} on screen"));
    let g = grid(app);
    (g.row, g.anchor) = (row, None);
    press(app, "0");
    press(app, &"l".repeat(at));
}

fn said(app: &App) -> String {
    let shown = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    let status = app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
    format!("{shown} / {status}")
}

fn pending(app: &App) -> usize {
    match &app.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    }
}

/// Type `v` into the cursor's cell (the table's structure read first, the first time).
async fn type_cell(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, v: &str) {
    press(app, "e");
    pump_until(app, rx, 30, |a| a.key_context() == Ctx::CellEdit).await;
    let n = app.tab().cell_edit.as_ref().map_or(0, |e| e.input.text().chars().count());
    for _ in 0..n {
        app.handle_event(Event::Key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)));
    }
    press(app, v);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
}

/// In a console of `app`, change the rows of `table` ([`columns`], [`insert`]) with its columns
/// moved, and one hidden, apply, and check what the table holds then.
pub async fn changes_go_where_they_show(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, table: &str) {
    let select = format!("SELECT * FROM {table} ORDER BY id");
    assert_eq!(rows_of(app, rx, &select).await, 4);
    app.focus = Focus::Results;
    go(app, 0, "b");
    press(app, "g<");
    assert_eq!(on_screen(app), ["b", "id", "a", "n", "d"]);
    // `n` hidden between `a` and `d`: a block goes over the two shown ones.
    grid(app).set_hidden(vec![false, false, true, false, false], 5);
    go(app, 0, "a");
    type_cell(app, rx, "A1").await;
    assert_eq!(pending(app), 1, "{}", said(app));
    go(app, 3, "a");
    app.handle_event(Event::Paste("a4x\t2026-04-04".into()));
    grid(app).set_hidden(Vec::new(), 5);
    go(app, 1, "n");
    press(app, ">");
    assert_eq!(on_screen(app), ["b", "id", "a", "d", "n"]);
    type_cell(app, rx, "222").await;
    go(app, 1, "d");
    press(app, " dn");
    // One value over a range.
    go(app, 0, "b");
    press(app, "vj");
    app.handle_event(Event::Paste("BB".into()));
    go(app, 2, "n");
    press(app, "D");
    // A new row: a value for each column, as they stand on screen, from where the cursor lands.
    go(app, 3, "d");
    press(app, "o");
    assert_eq!((grid(app).row, grid(app).col), (4, 4), "on `b`, the first on screen: {}", said(app));
    app.handle_event(Event::Paste("b5\t5\ta5\t2026-05-05\t55".into()));
    // Moved once more with the changes pending: they stay with their columns.
    go(app, 0, "id");
    press(app, "g>");
    app.dispatch(Action::Edit(EditAction::Apply));
    pump_until(app, rx, 30, |a| a.ask.is_some() || pending(a) == 0).await;
    if app.ask.is_some() {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        term.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        press(app, "y");
    }
    pump_until(app, rx, 30, |a| pending(a) == 0).await;
    assert_eq!(rows_of(app, rx, &select).await, 4, "{}", said(app));
    assert_eq!(on_screen(app), ["id", "a", "n", "d", "b"], "a console's rows read again: the query's order");
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    let mut held = Vec::new();
    rs.rows.for_each_chunk(0..rs.rows.len(), 64, |rows| held.extend(rows.iter().cloned())).unwrap();
    let row = |v: [&str; 5]| v.map(|v| (v != "NULL").then(|| v.to_string())).to_vec();
    assert_eq!(
        held,
        [
            row(["1", "A1", "11", "2026-01-01", "BB"]),
            row(["2", "a2", "222", "NULL", "BB"]),
            row(["4", "a4x", "44", "2026-04-04", "b4"]),
            row(["5", "a5", "55", "2026-05-05", "b5"]),
        ]
    );
}
