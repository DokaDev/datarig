//! What a value put into a grid becomes on the server, against a real database, shared by the
//! `integration_*` targets of each engine (each includes this file with `#[path]`): typed into a
//! cell of a row, and pasted into a new row, then applied and read again. A value the column would
//! hold as another one is said at the cell, never stored without a word; one it holds exactly is
//! taken.

use crate::follow_live::{pump_until, rows_of};
use datarig_tui::app::action::Action;
use datarig_tui::app::edit::EditAction;
use datarig_tui::app::{App, AppEvent, Focus, Results};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// What comes of a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Put {
    /// Said at the cell, nothing sent.
    Said,
    /// Stored, and read back as this.
    Stored(String),
    /// The server refused the Apply, with these words.
    Refused(String),
}

/// A column of type `ty` of a table of its own (`id`, then `v`), and what `typed` in it comes to in
/// a row the table has and in a new one: `Some`: stored and shown as this; `None`: said at the cell.
pub struct Case {
    pub ty: String,
    pub typed: &'static str,
    pub row: Option<&'static str>,
    pub new: Option<&'static str>,
    /// The table has a key. Without one the row is found by its values: the one put in, too.
    pub key: bool,
}

/// A value that comes to the same in a row and in a new one.
pub fn case(ty: &str, typed: &'static str, stored: Option<&'static str>) -> Case {
    Case { ty: ty.into(), typed, row: stored, new: stored, key: true }
}

/// A value of more than 256 KB, with what a literal of any engine has to spell out.
pub fn long(ty: &str) -> Case {
    let text: &'static str = Box::leak("it's \\ long \"é\"; -- /* ".repeat(13_000).into_boxed_str());
    assert!(text.len() > 256 * 1024);
    case(ty, text, Some(text))
}

/// [`long`], in a table without a key.
pub fn long_without_key(ty: &str) -> Case {
    Case { key: false, ..long(ty) }
}

/// The table of case `n`, its name starting with `prefix`.
pub fn table(prefix: &str, n: usize) -> String {
    format!("{prefix}{n}")
}

/// The statements that make the tables of `cases`, each with one row (`start` its value in SQL).
pub fn create(prefix: &str, cases: &[Case], start: impl Fn(&Case) -> &'static str) -> Vec<String> {
    let one = |(n, c): (usize, &Case)| {
        let t = table(prefix, n);
        [
            format!("CREATE TABLE {t} (id int{}, v {})", if c.key { " NOT NULL PRIMARY KEY" } else { "" }, c.ty),
            format!("INSERT INTO {t} VALUES (1, {})", start(c)),
        ]
    };
    cases.iter().enumerate().flat_map(one).collect()
}

fn press(app: &mut App, code: KeyCode) {
    let m = match code {
        KeyCode::Char(c) if c.is_ascii_uppercase() => KeyModifiers::SHIFT,
        _ => KeyModifiers::NONE,
    };
    app.handle_event(Event::Key(KeyEvent::new(code, m)));
}

fn pending(app: &App) -> usize {
    match &app.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    }
}

fn said(app: &App) -> String {
    let shown = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    let status = app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
    format!("{shown} / {status}")
}

fn held(app: &App) -> Vec<Vec<Option<String>>> {
    let Results::Rows(rs) = &app.tab().results else { return Vec::new() };
    let mut out = Vec::new();
    rs.rows.for_each_chunk(0..rs.rows.len(), 64, |rows| out.extend(rows.iter().cloned())).unwrap();
    out
}

/// Put `typed` into column `col` of the row of `table`, by the cell editor (`new`: into `v` of a new row 2, pasted),
/// apply it, and read what is there then.
async fn put(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    table: &str,
    col: usize,
    typed: &str,
    new: bool,
) -> Put {
    let select = format!("SELECT * FROM {table} ORDER BY id");
    rows_of(app, rx, &select).await;
    app.focus = Focus::Results;
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (0, col, None);
    // The cell editor, which also reads the table's structure first: of one line, or for JSON of
    // several.
    press(app, KeyCode::Char('e'));
    pump_until(app, rx, 30, |a| matches!(a.key_context(), Ctx::CellEdit | Ctx::CellEditor)).await;
    let lines = app.key_context() == Ctx::CellEditor;
    if new {
        press(app, KeyCode::Esc);
        press(app, KeyCode::Char('o'));
        app.handle_event(Event::Paste(format!("2\t{typed}")));
        if pending(app) == 0 {
            return Put::Refused(format!("not pasted: {}", said(app)));
        }
        if app.shown_invalid().is_some_and(|i| !i.cells.is_empty()) {
            app.dispatch(Action::Edit(EditAction::Discard));
            draw_and_wait(app).await;
            press(app, KeyCode::Char('y'));
            return Put::Said;
        }
    } else {
        if lines {
            for c in "ddi".chars() {
                press(app, KeyCode::Char(c));
            }
            app.handle_event(Event::Paste(typed.to_string()));
            press(app, KeyCode::Esc);
        } else {
            let n = app.tab().cell_edit.as_ref().map_or(0, |e| e.input.text().chars().count());
            for _ in 0..n {
                press(app, KeyCode::Backspace);
            }
            if typed.len() > 1000 {
                app.handle_event(Event::Paste(typed.to_string()));
            } else {
                for c in typed.chars() {
                    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
                }
            }
        }
        press(app, KeyCode::Enter);
        if app.tab().cell_edit.is_some() {
            press(app, KeyCode::Esc);
            return Put::Said;
        }
    }
    app.dispatch(Action::Edit(EditAction::Apply));
    pump_until(app, rx, 30, |a| {
        a.ask.is_some() || pending(a) == 0 || (a.tab().exec.running.is_none() && a.apply_wait.is_none())
    })
    .await;
    if app.ask.is_some() {
        draw_and_wait(app).await;
        press(app, KeyCode::Char('y'));
    }
    pump_until(app, rx, 30, |a| pending(a) == 0 || a.tab().exec.running.is_none()).await;
    if pending(app) > 0 {
        let why = said(app);
        app.dispatch(Action::Edit(EditAction::Discard));
        draw_and_wait(app).await;
        press(app, KeyCode::Char('y'));
        return Put::Refused(why);
    }
    rows_of(app, rx, &select).await;
    let rows = held(app);
    let at = usize::from(new);
    Put::Stored(rows.get(at).and_then(|r| r[col].clone()).unwrap_or_else(|| format!("(no row or NULL: {rows:?})")))
}

/// A question takes keys once it has been on screen a moment.
async fn draw_and_wait(app: &mut App) {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    term.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
}

/// Every case of `cases` whose value comes to something else than it should, in words.
pub async fn wrong(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, prefix: &str, cases: &[Case]) -> Vec<String> {
    let mut out = Vec::new();
    for (n, c) in cases.iter().enumerate() {
        // Without a key the row is then found by the value put in.
        let other = (!c.key).then_some((0, "0", false, Some("0")));
        for (col, typed, new, want) in
            [(1, c.typed, false, c.row)].into_iter().chain(other).chain([(1, c.typed, true, c.new)])
        {
            let got = put(app, rx, &table(prefix, n), col, typed, new).await;
            let want = want.map_or(Put::Said, |v| Put::Stored(v.to_string()));
            let place = if new { "a new row" } else { "a row" };
            if got != want {
                let short = |t: String| t.chars().take(150).collect::<String>();
                let (typed, got) = (short(typed.into()), short(format!("{got:?}")));
                out.push(short(format!("{} `{typed}` in {place}: {got}, not {want:?}", c.ty)));
            }
        }
    }
    out
}
