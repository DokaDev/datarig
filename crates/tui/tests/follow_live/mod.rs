//! `g d` and `g r` (#324) against a real database, shared by the `integration_*` targets of
//! each engine (each includes this file with `#[path]`): from a row of a result, the table tab a
//! key opens, as the user sees it; and `K` (#895), the peek at those rows below the cell.

use datarig_tui::app::peek::PeekState;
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

/// What `K` did from a cell: the rows the peek shows (its columns' names and cells), the text it
/// shows in their place, or why it did not open (the status line).
#[derive(Debug)]
pub enum Peeked {
    Rows { columns: Vec<String>, rows: Vec<Vec<Option<String>>> },
    Text(String),
    Refused(String),
}

impl Peeked {
    /// Its columns and rows. Panics when it shows none.
    pub fn rows(self) -> (Vec<String>, Vec<Vec<Option<String>>>) {
        match self {
            Peeked::Rows { columns, rows } => (columns, rows),
            other => panic!("no rows: {other:?}"),
        }
    }

    /// What it shows in place of rows. Panics otherwise.
    pub fn text(self) -> String {
        match self {
            Peeked::Text(text) => text,
            other => panic!("no text: {other:?}"),
        }
    }

    /// Why it did not open. Panics when it did.
    pub fn refused(self) -> String {
        match self {
            Peeked::Refused(said) => said,
            other => panic!("opened: {other:?}"),
        }
    }
}

/// The columns' names and the cells of a result's rows.
fn cells(rs: &datarig_tui::widgets::grid::ResultSet) -> (Vec<String>, Vec<Vec<Option<String>>>) {
    use datarig_tui::widgets::grid::CellRef;
    let columns = rs.columns.iter().map(|c| c.meta.name.clone()).collect();
    let rows = (0..rs.rows.len())
        .map(|r| {
            (0..rs.columns.len())
                .map(|c| match rs.cell(r, c) {
                    CellRef::Here(v) => v.clone(),
                    other => panic!("row {r} not in memory: {other:?}"),
                })
                .collect()
        })
        .collect();
    (columns, rows)
}

/// The active tab's rows: its columns' names and cells.
pub fn grid_rows(app: &App) -> (Vec<String>, Vec<Vec<Option<String>>>) {
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    cells(rs)
}

/// The screen drawn once, 120 by 40 (the grid's lines decide whether a peek fits).
pub fn draw(app: &mut App) {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    t.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
}

/// The status line now: a message of the moment, else the tab's own.
pub fn said(app: &App) -> String {
    match &app.transient {
        Some((n, _)) => n.render(&app.i18n).to_string(),
        None => app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default(),
    }
}

/// From tab `from`'s result (by position): the cursor on row `row` of column `col`, the screen
/// drawn; whether `K` acts there, and whether the value is underlined as a key `K` peeks through
/// (#963: a foreign key's value or a column of a key other rows reference, not plain data).
pub fn on_key(app: &mut App, from: usize, row: usize, col: &str) -> (bool, bool) {
    assert!(app.tabs.activate(from));
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    let c = rs.columns.iter().position(|c| c.meta.name == col).unwrap_or_else(|| panic!("no column {col}"));
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (row, c, None);
    app.focus = Focus::Results;
    draw(app);
    (app.peek_acts(), app.peek_on_key())
}

/// Wait for the active tab's peek to be read; what it shows (or why it closed).
pub async fn peek_read(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) -> Peeked {
    let read = |a: &App| a.tab().peek.as_ref().is_none_or(|p| !matches!(p.state, PeekState::Reading));
    pump_until(app, rx, 30, read).await;
    let Some(p) = app.tab().peek.as_ref() else { return Peeked::Refused(said(app)) };
    match (&p.state, p.text(&app.i18n)) {
        (_, Some(text)) => Peeked::Text(text),
        (PeekState::Rows(rs), None) => {
            let (columns, rows) = cells(rs);
            Peeked::Rows { columns, rows }
        }
        (state, None) => panic!("a peek with nothing to show: {}", matches!(state, PeekState::Reading)),
    }
}

/// From tab `from`'s result (by position): the cursor on row `row` of column `col`, `K`
/// pressed, the chooser's item with `pick` in its text picked when it asks; the peek's read
/// waited for.
pub async fn peek(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    from: usize,
    row: usize,
    col: &str,
    pick: Option<&str>,
) -> Peeked {
    assert!(app.tabs.activate(from));
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    let c = rs.columns.iter().position(|c| c.meta.name == col).unwrap_or_else(|| panic!("no column {col}"));
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (row, c, None);
    app.focus = Focus::Results;
    app.transient = None;
    app.tab_mut().status = None;
    draw(app);
    press(app, KeyCode::Char('K'));
    if let Some(text) = pick {
        let items: Vec<String> = app.overlays.chooser().expect("a chooser").items.iter().map(|i| i.1.clone()).collect();
        let i = items.iter().position(|i| i.contains(text)).unwrap_or_else(|| panic!("{text:?} in {items:?}"));
        for _ in 0..i {
            press(app, KeyCode::Char('j'));
        }
        press(app, KeyCode::Enter);
    }
    if app.tab().peek.is_none() {
        return Peeked::Refused(said(app));
    }
    peek_read(app, rx).await
}

/// A key between two column types: table `p_<name>` (`n`, `v`) and `c_<name>` (`id`, `v`, which
/// references it, and `pn`: the `n` of the parent row the server's key joins the row to).
pub struct Pair {
    pub name: &'static str,
    /// The type of the referenced column.
    pub parent: &'static str,
    /// The type of the column that references it.
    pub child: &'static str,
    /// The rows of `p_<name>`, as `VALUES` lists them.
    pub parents: &'static str,
    /// The rows of `c_<name>`.
    pub children: &'static str,
    /// The ways that must open (`d`, `r`): the types compare alike so. The other way a refusal is
    /// as good as the rows.
    pub open: &'static str,
}

/// Why `g d` and `g r` refuse a key whose types may compare otherwise.
pub const OTHERWISE: [&str; 2] = [
    "The row this one references cannot be found exactly: the key's columns compare otherwise than the columns \
     they reference (another type)",
    "The rows that reference this one cannot be found exactly: the key's columns compare otherwise than the \
     columns they reference (another collation or type)",
];

/// The value of column `name` in each row of `rows`, sorted.
fn column((columns, rows): (Vec<String>, Vec<Vec<Option<String>>>), name: &str) -> Vec<String> {
    let c = columns.iter().position(|c| c == name).unwrap_or_else(|| panic!("no column {name} in {columns:?}"));
    let mut v: Vec<String> = rows.into_iter().map(|r| r[c].clone().unwrap_or_default()).collect();
    v.sort();
    v
}

/// What the app gets wrong of key `p` in schema `s`: for every row of either table, `g r` (or
/// `g d`) and `K` must show exactly the rows the key joins it to, or be refused; and the relation
/// must not say "at most one" at the referencing end where a parent row has several. Empty: all
/// right.
pub async fn wrong(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, s: &str, p: &Pair) -> Vec<String> {
    let mut out = Vec::new();
    let name = p.name;
    rows_of(app, rx, &format!("SELECT id, v, pn FROM {s}.c_{name} ORDER BY id")).await;
    let (_, children) = grid_rows(app);
    let cell = |r: &[Option<String>], i: usize| r[i].clone().unwrap_or_default();
    let links: Vec<(String, String)> = children.iter().map(|r| (cell(r, 0), cell(r, 2))).collect();
    for (way, table, key, other) in [('r', "p", "n", "id"), ('d', "c", "id", "n")] {
        let must_open = p.open.contains(way);
        rows_of(app, rx, &format!("SELECT {key}, v FROM {s}.{table}_{name} ORDER BY {key}")).await;
        let (_, rows) = grid_rows(app);
        let console = app.tabs.active_index();
        for (i, row) in rows.iter().enumerate() {
            let at = cell(row, 0);
            let mut want: Vec<String> = match way {
                'r' => links.iter().filter(|(_, n)| *n == at).map(|(id, _)| id.clone()).collect(),
                _ => links.iter().filter(|(id, _)| *id == at).map(|(_, n)| n.clone()).collect(),
            };
            want.sort();
            let what = format!("{name}: {} <- {}: {key} {at}", p.parent, p.child);
            match follow(app, rx, console, i, "v", way, None).await {
                Followed::Opened { filter, said, .. } => {
                    let got = match &app.tab().results {
                        Results::Rows(_) => column(grid_rows(app), other),
                        _ => vec![format!("error: {said}")],
                    };
                    if got != want {
                        out.push(format!("{what}: g {way}: {filter}: {got:?}, the key joins {want:?}"));
                    }
                }
                Followed::Refused(said) if must_open => out.push(format!("{what}: g {way} refused: {said}")),
                // For its types, or for a value no filter writes (SQLite's kinds shown alike).
                Followed::Refused(said) => assert!(
                    said == OTHERWISE[usize::from(way == 'r')] || said.starts_with("Not filtered: "),
                    "{what}: {said}"
                ),
            }
            // `K` on a column that is part of a key peeks at the referenced row, else at the
            // rows that reference this one.
            match peek(app, rx, console, i, "v", None).await {
                Peeked::Rows { columns, rows } => {
                    let got = column((columns, rows), other);
                    if got != want {
                        out.push(format!("{what}: K ({way}): {got:?}, the key joins {want:?}"));
                    }
                }
                Peeked::Text(_) if want.is_empty() => {}
                Peeked::Text(said) => out.push(format!("{what}: K ({way}): {said}, the key joins {want:?}")),
                Peeked::Refused(said) if must_open => out.push(format!("{what}: K ({way}) refused: {said}")),
                Peeked::Refused(_) => {}
            }
            app.tab_mut().peek = None;
        }
        assert!(app.tabs.activate(console));
    }
    let keys = app.conns.iter().find_map(|(_, c)| c.keys.catalog()).expect("the keys").clone();
    let graph = datarig_core::relations::build(&keys).expect("links read");
    let child = keys.table_id(s, &format!("c_{name}")).expect("the child");
    let edge = &graph.edges()[graph.outgoing(graph.node_of(child))[0]];
    let many = links.iter().any(|(id, n)| links.iter().any(|(i, m)| n == m && i != id));
    let end = edge.multiplicity.child;
    if many && end != datarig_core::relations::Card::Many {
        out.push(format!("{name}: {} <- {}: the count says {end:?}, a parent row has several", p.parent, p.child));
    }
    if p.open.contains('r') && !many && end != datarig_core::relations::Card::ZeroOrOne {
        out.push(format!("{name}: {} <- {}: the count says {end:?}, the key is unique", p.parent, p.child));
    }
    out
}
