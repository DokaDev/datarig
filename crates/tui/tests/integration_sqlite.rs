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

fn key(app: &mut App, code: KeyCode) {
    app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn ctrl(app: &mut App, c: char) {
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        key(app, KeyCode::Char(c));
    }
}

fn form(app: &App) -> &datarig_tui::app::profiles::ProfileForm {
    app.overlays.form().expect("the profile form is open")
}

/// Tab to field `f` of the open form.
fn focus(app: &mut App, f: datarig_tui::app::profiles::Field) {
    for _ in 0..40 {
        if form(app).focus == f {
            return;
        }
        key(app, KeyCode::Tab);
    }
    panic!("no field {f:?} in {:?}", form(app).fields());
}

/// The test result of the open form, once it is no longer running.
fn tested(app: &App) -> bool {
    app.conn_test.as_ref().is_some_and(|t| !matches!(t.state, datarig_tui::app::TestState::Running))
}

/// A new SQLite profile made in the form: the driver row, its name and its file; the test
/// connection reaches the file (in-process, no network), the save keeps the path, and the
/// profile connects. Its file changed while connected is another database: it disconnects.
#[tokio::test(flavor = "multi_thread")]
async fn a_sqlite_profile_is_made_tested_saved_and_connected_from_the_form() {
    use datarig_tui::app::TestState;
    use datarig_tui::app::profiles::{DRIVERS, Field};
    let dir = Scratch::new("form");
    let path = dir.db("CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);");
    let mut app = App::new(&Config::default(), None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Char('n'));
    focus(&mut app, Field::Driver);
    while DRIVERS[form(&app).driver].0 != "sqlite" {
        key(&mut app, KeyCode::Right);
    }
    assert_eq!(form(&app).fields()[..3], [Field::Driver, Field::Name, Field::Path]);
    focus(&mut app, Field::Name);
    type_text(&mut app, "shop");
    focus(&mut app, Field::Path);
    type_text(&mut app, path.to_str().unwrap());
    ctrl(&mut app, 't');
    pump(&mut app, &mut rx, 10, tested).await;
    match &app.conn_test.as_ref().unwrap().state {
        TestState::Ok(info) => assert_eq!(info.encryption, datarig_core::tls::Encryption::Local),
        other => panic!("the test connection failed: {other:?}"),
    }
    ctrl(&mut app, 's');
    assert!(app.overlays.form().is_none(), "saved and closed (status {:?})", app.status);
    let saved = app.profiles.iter().find(|p| p.name == "shop").expect("saved").clone();
    assert_eq!((saved.driver.as_str(), saved.path.as_deref()), ("sqlite", path.to_str()));
    assert_eq!(saved.endpoint().0, path.to_str().unwrap());

    let id = saved.id;
    app.focus = datarig_tui::app::Focus::Tree;
    let rows = app.explorer_rows();
    let at =
        rows.iter().position(|r| matches!(r.kind, datarig_tui::app::explorer::RowKind::Profile(p) if p == id)).unwrap();
    app.explorer.select(&rows, at);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;

    // Another file: the session on the first one ends.
    let other = dir.0.join("other.db");
    std::fs::copy(&path, &other).unwrap();
    key(&mut app, KeyCode::Char('e'));
    focus(&mut app, Field::Path);
    key(&mut app, KeyCode::End);
    for _ in 0..path.to_str().unwrap().chars().count() {
        key(&mut app, KeyCode::Backspace);
    }
    type_text(&mut app, other.to_str().unwrap());
    ctrl(&mut app, 's');
    assert!(app.overlays.form().is_none(), "saved and closed (status {:?})", app.status);
    assert_eq!(app.profiles.iter().find(|p| p.id == id).unwrap().path.as_deref(), other.to_str());
    assert!(!app.conns.is_connected(id), "its file changed: disconnected");
}

/// A file that is not there fails the form's test with the driver's reason, and is not created.
#[tokio::test(flavor = "multi_thread")]
async fn the_form_test_of_a_missing_file_fails_and_creates_nothing() {
    use datarig_tui::app::TestState;
    use datarig_tui::app::profiles::{DRIVERS, Field};
    let dir = Scratch::new("form-missing");
    let path = dir.0.join("absent.db");
    let mut app = App::new(&Config::default(), None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Char('n'));
    focus(&mut app, Field::Driver);
    while DRIVERS[form(&app).driver].0 != "sqlite" {
        key(&mut app, KeyCode::Right);
    }
    focus(&mut app, Field::Path);
    type_text(&mut app, path.to_str().unwrap());
    ctrl(&mut app, 't');
    pump(&mut app, &mut rx, 10, tested).await;
    match &app.conn_test.as_ref().unwrap().state {
        TestState::Failed(e) => assert_eq!(
            e,
            &format!("cannot open the database file {}: no file there (datarig never creates one)", path.display())
        ),
        other => panic!("expected a failure: {other:?}"),
    }
    assert!(!path.exists());
}

/// A keychain that fails every call: as a locked or denied OS keychain does.
struct BrokenKeychain;

impl SecretStore for BrokenKeychain {
    fn get(&self, _: &str) -> Result<Option<String>, datarig_core::secret::Unavailable> {
        Err(datarig_core::secret::Unavailable(datarig_core::fault::Fault::other("denied")))
    }
    fn set(&self, _: &str, _: &str) -> Result<(), datarig_core::secret::Unavailable> {
        Err(datarig_core::secret::Unavailable(datarig_core::fault::Fault::other("denied")))
    }
    fn delete(&self, _: &str) -> Result<bool, datarig_core::secret::Unavailable> {
        Err(datarig_core::secret::Unavailable(datarig_core::fault::Fault::other("denied")))
    }
}

/// A file needs no password: a profile connects without the keychain being read, even one whose
/// keychain fails or that says to ask for a password (no prompt opens).
#[tokio::test(flavor = "multi_thread")]
async fn a_file_connects_without_any_password_lookup() {
    use datarig_core::secret::SourceKind;
    let dir = Scratch::new("no-password");
    let path = dir.db("CREATE TABLE t(a);");
    for source in [None, Some(SourceKind::Prompt)] {
        let cfg = Config {
            connections: vec![ConnectionConfig { password_source: source, ..profile(&path) }],
            ..Config::default()
        };
        let mut app = App::new(&cfg, None, Lang::En);
        app.set_secret_store(Arc::new(BrokenKeychain) as Arc<dyn SecretStore>);
        let (tx, mut rx) = unbounded_channel();
        app.start(tx, Startup::Normal);
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
        assert!(app.overlays.prompt().is_none(), "{source:?}: no password prompt");
    }
}

/// The screen as text, the same on every machine: the file's folder written `<dir>`, and the
/// workspace's header cut after the profile's name (it shows the file's path when the width
/// leaves room, which depends on the machine's temporary folder).
fn screen(app: &mut App, dir: &std::path::Path, w: u16, h: u16) -> String {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    t.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
    let buf = t.backend().buffer();
    let dir = dir.to_str().unwrap();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().replace(dir, "<dir>"))
        .map(|line| match line.find("││ it-sqlite") {
            Some(at) => line[..at + "││ it-sqlite".len()].to_string(),
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Put the explorer's cursor on the first line that shows `text`.
fn select(app: &mut App, text: &str) {
    app.focus = datarig_tui::app::Focus::Tree;
    let rows = app.explorer_rows();
    let at = rows.iter().position(|r| app.explorer_line_text(r).contains(text)).unwrap_or_else(|| {
        panic!("no line {text:?}: {:?}", rows.iter().map(|r| app.explorer_line_text(r)).collect::<Vec<_>>())
    });
    app.explorer.select(&rows, at);
}

fn shows(app: &App, text: &str) -> bool {
    app.explorer_rows().iter().any(|r| app.explorer_line_text(r).contains(text))
}

const SHOP: &str = "CREATE TABLE users(id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE);
    CREATE TABLE orders(id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id),
        total REAL CHECK (total >= 0), half REAL GENERATED ALWAYS AS (total / 2) VIRTUAL);
    CREATE INDEX orders_user ON orders(user_id);
    CREATE VIEW big AS SELECT * FROM orders WHERE total > 100;
    CREATE TRIGGER orders_audit AFTER UPDATE OF total ON orders BEGIN SELECT 1; END;
    CREATE TABLE seq(id INTEGER PRIMARY KEY AUTOINCREMENT);
    INSERT INTO seq DEFAULT VALUES;";

/// A SQLite file's schema tree in the explorer: `main`, its tables and views (SQLite's own
/// `sqlite_sequence` left out), a table's structure, and its DDL in a tab of its own.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_shows_a_files_tree_structure_and_ddl() {
    use datarig_tui::app::tabs::DdlState;
    let dir = Scratch::new("tree");
    let path = dir.db(SHOP);
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    select(&mut app, "it-sqlite");
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 10, |a| shows(a, "main")).await;
    select(&mut app, "main");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 10, |a| shows(a, "orders")).await;
    assert!(!shows(&app, "sqlite_sequence"), "SQLite's own tables are not listed");
    select(&mut app, "orders");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 10, |a| shows(a, "Columns (4)")).await;
    // Its indexes and triggers open too.
    for group in ["Indexes", "Triggers", "Foreign Keys", "Check"] {
        if shows(&app, group) {
            select(&mut app, group);
            key(&mut app, KeyCode::Right);
        }
    }
    insta::assert_snapshot!("sqlite_tree_120x40", screen(&mut app, &dir.0, 120, 40));
    insta::assert_snapshot!("sqlite_tree_80x24", screen(&mut app, &dir.0, 80, 24));

    select(&mut app, "orders");
    key(&mut app, KeyCode::Char('D'));
    pump(&mut app, &mut rx, 10, |a| {
        a.tab()
            .doc
            .ddl
            .as_ref()
            .is_some_and(|d| !matches!(d.state, DdlState::NotLoaded | DdlState::Connecting | DdlState::Loading))
    })
    .await;
    assert!(matches!(app.tab().doc.ddl.as_ref().unwrap().state, DdlState::Loaded));
    insta::assert_snapshot!("sqlite_ddl_120x40", screen(&mut app, &dir.0, 120, 40));
    insta::assert_snapshot!("sqlite_ddl_80x24", screen(&mut app, &dir.0, 80, 24));
}

/// The plan action on a SQLite file: the statement under the cursor asked as `EXPLAIN QUERY
/// PLAN`, its rows shown as the plan's tree (one tree under `QUERY PLAN`, as the shell draws
/// it); the plan of a write never runs it. The plan with `ANALYZE` is refused with why (the
/// library measures nothing): nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_is_asked_as_explain_query_plan_and_shown_as_a_tree() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::tabs::ResultView;
    let dir = Scratch::new("plan");
    let path = dir.db(SHOP);
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    select(&mut app, "it-sqlite");
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let before = std::fs::read(&path).unwrap();
    let edit = |app: &mut App, sql: &str| {
        let mut editor = datarig_tui::widgets::editor::Editor::new(sql);
        editor.set_language(app.tab_language(app.tab().id));
        app.tab_mut().editor = editor;
    };

    edit(&mut app, "SELECT u.email, o.total FROM users u JOIN orders o ON o.user_id = u.id ORDER BY o.total");
    app.dispatch(Action::Explain(false));
    pump(&mut app, &mut rx, 10, |a| idle(a) && a.tab().exec.plan.is_some()).await;
    assert_eq!(
        app.tab().shown_sql(),
        "EXPLAIN QUERY PLAN SELECT u.email, o.total FROM users u JOIN orders o ON o.user_id = u.id ORDER BY o.total"
    );
    assert_eq!(app.tab().exec.view, ResultView::Plan, "shown as a plan");
    let plan = &app.tab().exec.plan.as_ref().unwrap().plan;
    let ops: Vec<(usize, &str)> = plan.nodes.iter().map(|n| (n.depth, n.op.as_str())).collect();
    assert_eq!(ops[0], (0, "QUERY PLAN"));
    assert!(ops[1..].iter().all(|(d, _)| *d == 1), "{ops:?}");
    assert!(ops.iter().any(|(_, op)| op.starts_with("SCAN o")), "{ops:?}");
    assert!(ops.iter().any(|(_, op)| op.starts_with("SEARCH u USING INTEGER PRIMARY KEY")), "{ops:?}");
    assert!(ops.iter().any(|(_, op)| *op == "USE TEMP B-TREE FOR ORDER BY"), "{ops:?}");
    // The status bar's last line (the run's time differs between runs) is left out.
    let plan_screen = |app: &mut App, w, h| screen(app, &dir.0, w, h).rsplit_once('\n').unwrap().0.to_string();
    insta::assert_snapshot!("sqlite_plan_120x40", plan_screen(&mut app, 120, 40));
    insta::assert_snapshot!("sqlite_plan_80x24", plan_screen(&mut app, 80, 24));
    // No cost and no time: only the views that weigh nothing are offered, the others said why.
    {
        use datarig_tui::app::plan::{PlanAction, PlanView};
        let view = |app: &App| app.tab().exec.plan.as_ref().unwrap().view;
        let mut seen = vec![view(&app)];
        for _ in 0..3 {
            app.dispatch(Action::Plan(PlanAction::NextView(true)));
            seen.push(view(&app));
        }
        assert_eq!(seen, [PlanView::Tree, PlanView::Boxes, PlanView::Raw, PlanView::Tree]);
        app.dispatch(Action::Plan(PlanAction::View(PlanView::Icicle)));
        assert_eq!(view(&app), PlanView::Tree);
        let said = app.transient.as_ref().map(|(n, _)| app.i18n.msg(&n.msg).to_string()).unwrap_or_default();
        assert!(said.starts_with("This plan lists its steps only"), "{said}");
        // The raw view: the rows as the shell draws them, a node on each line.
        let raw = app.tab_mut().exec.plan.as_mut().unwrap().raw();
        let lines: Vec<&str> = raw.lines.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(lines[0], "QUERY PLAN");
        assert!(lines[1..].iter().all(|l| l.starts_with("|--") || l.starts_with("`--")), "{lines:?}");
        assert_eq!(
            raw.lines.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
            (0..lines.len()).map(Some).collect::<Vec<_>>()
        );
    }

    // A write's plan: planned, never run.
    edit(&mut app, "DELETE FROM orders WHERE user_id = 1");
    app.dispatch(Action::Explain(false));
    pump(&mut app, &mut rx, 10, |a| idle(a) && a.tab().shown_sql().starts_with("EXPLAIN QUERY PLAN DELETE")).await;
    assert!(app.tab().exec.plan.is_some());

    // With `ANALYZE`: refused with why, nothing sent.
    let query = app.tab().exec.query_id;
    app.dispatch(Action::Explain(true));
    let said = app.transient.as_ref().map(|(n, _)| app.i18n.msg(&n.msg).to_string());
    assert_eq!(said.as_deref(), Some("the engine has no such thing"));
    assert_eq!(app.tab().exec.query_id, query, "nothing is run");
    assert!(idle(&app));
    assert_eq!(std::fs::read(&path).unwrap(), before, "the file is unchanged");
}

/// A plan with more steps than a page holds is read once its last page is here: shown as a
/// plan, not left as rows.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_longer_than_a_page_is_shown_as_a_plan() {
    let dir = Scratch::new("plan-pages");
    let path = dir.db(SHOP);
    let cfg = Config { connections: vec![profile(&path)], page_size: 1, ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    select(&mut app, "it-sqlite");
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let mut editor = datarig_tui::widgets::editor::Editor::new(
        "SELECT u.email, o.total FROM users u JOIN orders o ON o.user_id = u.id ORDER BY o.total",
    );
    editor.set_language(app.tab_language(app.tab().id));
    app.tab_mut().editor = editor;
    app.dispatch(datarig_tui::app::action::Action::Explain(false));
    pump(&mut app, &mut rx, 10, |a| a.tab().exec.plan.is_some()).await;
    let plan = &app.tab().exec.plan.as_ref().unwrap().plan;
    assert_eq!(plan.nodes.len(), 4, "QUERY PLAN and its three steps: {:?}", plan.nodes);
}

/// A system clipboard that keeps what the app copied, so the tests can read it: the real
/// clipboard is never touched.
#[derive(Clone, Default)]
struct KeptClipboard(Arc<std::sync::Mutex<Vec<String>>>);

impl datarig_tui::clipboard::SystemClipboard for KeptClipboard {
    fn set_text(&mut self, text: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(text.to_string());
        Ok(())
    }
    fn get_text(&mut self) -> Result<String, String> {
        self.0.lock().unwrap().last().cloned().ok_or_else(|| "empty".to_string())
    }
}

/// The command `text`, typed in the command line.
fn command(app: &mut App, text: &str) {
    ctrl(app, 'k');
    type_text(app, text);
    key(app, KeyCode::Enter);
}

/// What the active tab's status line and the last flash say.
fn said(app: &App) -> String {
    let status = app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
    let flashed = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    format!("{status} / {flashed}")
}

/// A table that is not `STRICT` holds a value of any kind, and the grid shows its text: the text
/// `0xABCD` of a `BLOB` column as its blob is shown, the text `Inf` of a `REAL` column as its
/// infinity is. Copy as SQL and the SQL export write each value only as what it holds: such a
/// value is refused, naming its column, and the export keeps only the rows before it; the rows
/// of values no other kind is shown as are written. Nothing reaches the system clipboard.
#[tokio::test(flavor = "multi_thread")]
async fn copy_and_export_as_sql_never_write_a_value_as_another_kind() {
    use datarig_tui::app::Results;
    let dir = Scratch::new("kinds");
    let path = dir.db("CREATE TABLE k(id INTEGER PRIMARY KEY, b BLOB, r REAL);
         INSERT INTO k VALUES (1, 'abc', 2.5), (2, '0xABCD', 'NaN'), (3, X'ABCD', 9e999), (4, NULL, 'Inf');");
    let (mut app, mut rx) = app_with(profile(&path));
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    // The column a refusal names, as the status line or the flash says it.
    let alike = |app: &App| {
        let said = said(app);
        ["id", "b", "r"]
            .into_iter()
            .find(|c| said.contains(&format!("column “{c}” has a value shown the same as a value of another kind")))
    };
    let selects = [
        // The text '0xABCD': copied and exported as the blob X'ABCD' before.
        "SELECT id, b FROM k WHERE id = 2",
        // The text 'abc' of a BLOB column: refused before, though only text is shown so.
        "SELECT id, b, r FROM k WHERE id = 1",
        "SELECT id, b, r FROM k ORDER BY id",
        // A float's infinity (row 3) and the text 'Inf' (row 4); the text 'NaN' is no float's.
        "SELECT id, r FROM k ORDER BY id",
    ];
    let mut got = Vec::new();
    for (n, select) in selects.into_iter().enumerate() {
        app.run(vec![select.into()]);
        pump(&mut app, &mut rx, 10, |a| idle(a) && matches!(a.tab().results, Results::Rows(_))).await;
        app.focus = datarig_tui::app::Focus::Results;
        let before = kept.0.lock().unwrap().len();
        app.transient = None;
        app.tab_mut().status = None;
        command(&mut app, "copy insert all");
        let copied = kept.0.lock().unwrap()[before..].to_vec();
        got.push(match (copied.as_slice(), alike(&app)) {
            ([text], None) => format!("{select}: copied {text}"),
            ([], Some(column)) => format!("{select}: copy refused, {column}"),
            _ => format!("{select}: copied {copied:?}, said {}", said(&app)),
        });
        let file = dir.0.join(format!("k{n}.sql"));
        let partial = dir.0.join(format!("k{n}.sql.partial"));
        app.transient = None;
        app.tab_mut().status = None;
        command(&mut app, &format!("export insert all {}", file.display()));
        pump(&mut app, &mut rx, 10, |a| !a.exporting(a.tab().id)).await;
        let read = |p: &std::path::Path| std::fs::read_to_string(p).ok().map(|t| t.trim_end().to_string());
        got.push(match (read(&file), alike(&app)) {
            (Some(text), None) => format!("{select}: exported {text}"),
            (None, Some(column)) => format!("{select}: export refused, {column}, kept {:?}", read(&partial)),
            (text, _) => format!("{select}: exported {text:?}, said {}", said(&app)),
        });
    }
    let insert = |values: &str| format!("INSERT INTO \"main\".\"k\" {values};");
    let first_row = insert("(\"id\", \"b\", \"r\") VALUES (1, 'abc', 2.5)");
    let before_inf =
        format!("{}\n{}", insert("(\"id\", \"r\") VALUES (1, 2.5)"), insert("(\"id\", \"r\") VALUES (2, 'NaN')"));
    assert_eq!(
        got,
        [
            format!("{}: copy refused, b", selects[0]),
            format!("{}: export refused, b, kept None", selects[0]),
            format!("{}: copied {first_row}", selects[1]),
            format!("{}: exported {first_row}", selects[1]),
            format!("{}: copy refused, b", selects[2]),
            format!("{}: export refused, b, kept {:?}", selects[2], Some(&first_row)),
            format!("{}: copy refused, r", selects[3]),
            format!("{}: export refused, r, kept {:?}", selects[3], Some(&before_inf)),
        ]
    );
}
