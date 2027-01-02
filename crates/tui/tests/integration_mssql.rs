//! The explorer -> a real SQL Server, driven through `App` like the binary does (2022 and 2025
//! in CI's `integration (SQL Server)` jobs): a profile connects and runs statements, a batch of
//! several among them; the plan action shows a statement's plan.
//!
//! `DATARIG_TEST_MSSQL_URL` as for the driver's tests; unset, each test prints `SKIPPED` (with
//! `DATARIG_REQUIRE_MSSQL=1` it fails instead). The tests that make tables of the database
//! (`zz_` named) run alone, the others side by side ([`SCHEMA`]). The explorer's tree is read in
//! the dev server's second database, `datarig`, which no other test uses: its snapshots list
//! every schema of the database, and the other tests (and test runs) make `zz_` ones in `shop`.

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

#[path = "follow_live/mod.rs"]
mod follow_live;
#[path = "import_live/mod.rs"]
mod import_live;
#[path = "lost_live/mod.rs"]
mod lost_live;
#[path = "order_live/mod.rs"]
mod order_live;
#[path = "stored_live/mod.rs"]
mod stored_live;

/// The tests of this file run side by side (in CI). A read of the database's catalogue (the
/// keys an app reads as it connects, the tree, a table's structure) gives up, after pauses of
/// under a second in all, behind another session's schema change that is not committed yet,
/// whichever table it is of: the metadata session never waits for a lock. So a test that makes
/// or drops tables of the database holds this alone, from its first change to its last; every
/// other test holds it beside the others, for as long as its app runs.
static SCHEMA: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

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
    let _schema = SCHEMA.read().await;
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

fn key(app: &mut App, code: KeyCode) {
    app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn ctrl(app: &mut App, c: char) {
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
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

/// A new SQL Server profile made in the form from its URL: the driver row, the test connection
/// (what the server is, the login encrypted), the save, and the profile connects and runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_sql_server_profile_is_made_tested_saved_and_connected_from_the_form() {
    use datarig_tui::app::TestState;
    use datarig_tui::app::profiles::{DRIVERS, Field};
    let Some(url) = url("a_sql_server_profile_is_made_tested_saved_and_connected_from_the_form") else { return };
    let _schema = SCHEMA.read().await;
    let mut app = App::new(&Config::default(), None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    key(&mut app, KeyCode::Char('n'));
    focus(&mut app, Field::Driver);
    for _ in 0..DRIVERS.len() {
        if DRIVERS[form(&app).driver].0 == "sqlserver" {
            break;
        }
        key(&mut app, KeyCode::Right);
    }
    assert_eq!(DRIVERS[form(&app).driver].0, "sqlserver", "the form lists SQL Server");
    focus(&mut app, Field::Dsn);
    // The form's URL cleared, then the server's pasted, as a URL is.
    key(&mut app, KeyCode::End);
    ctrl(&mut app, 'u');
    app.handle_event(Event::Paste(url.clone()));
    let password = datarig_core::profile::dsn::parse(&url).expect("a URL").password.unwrap_or_default();
    assert!(password.is_empty() || !form(&app).dsn.text().contains(&password), "the password leaves the URL");
    focus(&mut app, Field::Name);
    for c in "zz-mssql".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    ctrl(&mut app, 't');
    pump(&mut app, &mut rx, 30, |a| a.conn_test.as_ref().is_some_and(|t| !matches!(t.state, TestState::Running))).await;
    match &app.conn_test.as_ref().unwrap().state {
        TestState::Ok(info) => assert!(info.server_version.contains("SQL Server"), "{}", info.server_version),
        other => panic!("the test connection failed: {other:?}"),
    }
    ctrl(&mut app, 's');
    assert!(
        app.overlays.form().is_none(),
        "saved and closed (status {:?}, notices {:?}, errors {:?})",
        app.status,
        app.notices,
        app.overlays.form().map(|f| f.errors(|_| false))
    );
    let saved = app.profiles.iter().find(|p| p.driver == "sqlserver").expect("saved").clone();
    assert_eq!(saved.database, "shop");
    let id = saved.id;
    app.focus = datarig_tui::app::Focus::Tree;
    let rows = app.explorer_rows();
    let at =
        rows.iter().position(|r| matches!(r.kind, datarig_tui::app::explorer::RowKind::Profile(p) if p == id)).unwrap();
    app.explorer.select(&rows, at);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    app.run(vec!["SELECT DB_NAME()".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("shop"));
}

/// The active tab's status as the status bar says it.
fn tab_status(app: &App) -> String {
    app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default()
}

/// `text` in the active tab's editor, the cursor at `row`, `col`.
fn edit(app: &mut App, text: &str, row: usize, col: usize) {
    let mut e = datarig_tui::widgets::editor::Editor::new(text);
    e.set_language(app.tab_language(app.tab().id));
    e.row = row;
    e.col = col;
    app.tab_mut().editor = e;
}

/// The rows of `#zz_go`.
async fn count(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) -> Option<String> {
    app.run(vec!["SELECT COUNT(*) FROM #zz_go".into()]);
    pump(app, rx, 30, |a| idle(a) && cell(a).is_some()).await;
    cell(app)
}

/// The editor's text runs one `GO` batch at a time: the batch under the cursor keeps the
/// variable it declares; a `GO` line with a count is refused before anything is sent; an error
/// inside a batch is the server's to handle (the statements after it in the batch still run,
/// unless `XACT_ABORT` is on, which ends the batch and its transaction); a transaction spans
/// batches. Only a temporary table is made.
#[tokio::test(flavor = "multi_thread")]
async fn the_editor_runs_one_go_batch_at_a_time() {
    let Some(url) = url("the_editor_runs_one_go_batch_at_a_time") else { return };
    let _schema = SCHEMA.read().await;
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

    // The cursor at the end of the second batch: the whole batch runs, its variable with it.
    edit(&mut app, "SELECT 0\nGO\nDECLARE @x int = 1; SELECT @x + 1", 2, 30);
    app.execute_current();
    pump(&mut app, &mut rx, 30, idle).await;
    assert_eq!(cell(&app).as_deref(), Some("2"), "status {}", tab_status(&app));

    app.run(vec!["CREATE TABLE #zz_go (id int)".into()]);
    pump(&mut app, &mut rx, 30, idle).await;

    // `GO 2`: refused, nothing sent (the batch is not run once, nor twice).
    edit(&mut app, "INSERT INTO #zz_go VALUES (1)\nGO 2", 0, 0);
    app.execute_current();
    pump(&mut app, &mut rx, 30, idle).await;
    let refused = tab_status(&app);
    assert_eq!(count(&mut app, &mut rx).await.as_deref(), Some("0"), "after the GO 2 run, status: {refused:?}");
    assert!(refused.contains("GO 2"), "{refused}");

    // An error inside a batch: the server goes on with the statements after it.
    app.run(vec!["INSERT INTO #zz_go VALUES (10); SELECT 1/0; INSERT INTO #zz_go VALUES (11)".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    assert!(tab_status(&app).contains("Divide by zero"), "{}", tab_status(&app));
    assert_eq!(count(&mut app, &mut rx).await.as_deref(), Some("2"));
    // With XACT_ABORT on, the error ends the batch and rolls its transaction back.
    app.run(vec![
        "SET XACT_ABORT ON; BEGIN TRAN; INSERT INTO #zz_go VALUES (20); SELECT 1/0; INSERT INTO #zz_go VALUES (21); COMMIT"
            .into(),
    ]);
    pump(&mut app, &mut rx, 30, idle).await;
    assert!(tab_status(&app).contains("Divide by zero"), "{}", tab_status(&app));
    assert_eq!(count(&mut app, &mut rx).await.as_deref(), Some("2"));
    app.run(vec!["SET XACT_ABORT OFF".into()]);
    pump(&mut app, &mut rx, 30, idle).await;

    // A transaction spans batches: opened in one, written in the next, rolled back by a later run.
    app.focus = datarig_tui::app::Focus::Editor;
    edit(&mut app, "BEGIN TRAN\nGO\nINSERT INTO #zz_go VALUES (30)", 0, 0);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)));
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT)));
    app.execute_current();
    pump(&mut app, &mut rx, 30, idle).await;
    assert_eq!(count(&mut app, &mut rx).await.as_deref(), Some("3"), "status {}", tab_status(&app));
    app.run(vec!["ROLLBACK".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    assert_eq!(count(&mut app, &mut rx).await.as_deref(), Some("2"), "status {}", tab_status(&app));
}

/// A query session of the driver's own, opened.
async fn query_session(url: &str) -> (datarig_core::driver::Session, UnboundedReceiver<datarig_core::driver::DbEvent>) {
    use datarig_core::driver::{ConnectOptions, DbEvent, Driver, SessionRole};
    let (events, mut rx) = unbounded_channel();
    let cfg = ConnectionConfig {
        name: "zz-setup".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let opts = ConnectOptions::new(100, SessionRole::Query, "zz-setup");
    let session = datarig_driver_mssql::MssqlDriver.connect(&cfg, SessionRole::Query, opts, events);
    loop {
        match next_event(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the setup session opens: {error:?}"),
            _ => {}
        }
    }
}

async fn next_event(rx: &mut UnboundedReceiver<datarig_core::driver::DbEvent>) -> datarig_core::driver::DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("in time").expect("an event")
}

/// Runs `sql` (one batch) on `session`; it must succeed.
async fn execute(
    session: &datarig_core::driver::Session,
    rx: &mut UnboundedReceiver<datarig_core::driver::DbEvent>,
    id: u64,
    sql: &str,
) {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let statements = vec![sql.to_string()];
    session.send(DbCommand::Execute { id, statements, paging: PagingMode::Hold, tx: TxRule::Auto, max_rows: None });
    loop {
        match next_event(rx).await {
            DbEvent::Done { id: i, .. } | DbEvent::Page { id: i, .. } if i == id => return,
            DbEvent::Failed { id: i, error, .. } if i == id => panic!("{sql}: {error:?}"),
            _ => {}
        }
    }
}

/// Runs `batches` in order on a query session of the driver's own, each of which must succeed.
async fn setup(url: &str, batches: &[&str]) {
    let (session, mut rx) = query_session(url).await;
    for (id, sql) in (1u64..).zip(batches) {
        execute(&session, &mut rx, id, sql).await;
    }
    session.close();
}

/// `url` (of database `shop`) for database `db` of the same server.
fn in_database(url: &str, db: &str) -> String {
    let (server, _) = url.rsplit_once('/').expect("a URL with a database");
    format!("{server}/{db}")
}

/// Drops the tree test's objects, when there.
const DROP_TREE: &str = "DROP VIEW IF EXISTS zz_tui.zz_big; DROP TABLE IF EXISTS zz_tui.zz_orders, zz_tui.zz_users; \
     IF SCHEMA_ID(N'zz_tui') IS NOT NULL EXEC (N'DROP SCHEMA zz_tui')";

/// The screen as text, the same on every machine: the workspace's header cut after the
/// profile's name and database (it shows the server's address, whose port differs).
fn screen(app: &mut App, w: u16, h: u16) -> String {
    const HEADER: &str = "││ it-mssql / datarig";
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    t.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
    let buf = t.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_string())
        .map(|line| match line.find(HEADER) {
            Some(at) => line[..at + HEADER.len()].to_string(),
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

/// An open schema lists `text`, its routines read too (they come after its tables).
fn listed(app: &App, text: &str) -> bool {
    shows(app, text) && !shows(app, "Loading")
}

/// The explorer shows the profile's database alone, its schemas (not the server's own), a
/// schema's tables and views, and a table's structure; a table's DDL opens in a tab. In database
/// `datarig`, whose schemas no other test changes.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_shows_the_databases_tree_and_a_tables_structure() {
    let Some(url) = url("the_explorer_shows_the_databases_tree_and_a_tables_structure") else { return };
    let url = in_database(&url, "datarig");
    let _schema = SCHEMA.write().await;
    setup(
        &url,
        &[
            DROP_TREE,
            "CREATE SCHEMA zz_tui",
            "CREATE TABLE zz_tui.zz_users (id int IDENTITY NOT NULL CONSTRAINT zz_users_pk PRIMARY KEY, \
                 email nvarchar(100) NOT NULL CONSTRAINT zz_users_email UNIQUE)",
            "CREATE TABLE zz_tui.zz_orders (id int NOT NULL CONSTRAINT zz_orders_pk PRIMARY KEY, \
                 user_id int NOT NULL CONSTRAINT zz_orders_user REFERENCES zz_tui.zz_users (id), \
                 total decimal(10, 2) NOT NULL CONSTRAINT zz_orders_total CHECK (total >= 0), \
                 half AS (total / 2))",
            "CREATE INDEX zz_orders_user_ix ON zz_tui.zz_orders (user_id)",
            "CREATE VIEW zz_tui.zz_big AS SELECT id, total FROM zz_tui.zz_orders WHERE total > 100",
            "CREATE TRIGGER zz_tui.zz_orders_audit ON zz_tui.zz_orders AFTER UPDATE AS SET NOCOUNT ON;",
        ],
    )
    .await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    select(&mut app, "it-mssql");
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| shows(a, "datarig")).await;
    select(&mut app, "datarig default");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 30, |a| shows(a, "zz_tui")).await;
    for system in ["INFORMATION_SCHEMA", "db_owner"] {
        assert!(!shows(&app, system), "{system} is the server's");
    }
    select(&mut app, "zz_tui");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 30, |a| listed(a, "zz_orders")).await;
    select(&mut app, "zz_orders");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 30, |a| shows(a, "Columns (4)")).await;
    for group in ["Indexes", "Triggers", "Foreign Keys", "Check"] {
        if shows(&app, group) {
            select(&mut app, group);
            key(&mut app, KeyCode::Right);
        }
    }
    select(&mut app, "zz_orders");
    insta::assert_snapshot!("mssql_tree_120x40", screen(&mut app, 120, 40));
    insta::assert_snapshot!("mssql_tree_80x24", screen(&mut app, 80, 24));

    // The table's DDL in a tab of its own.
    use datarig_tui::app::tabs::DdlState;
    key(&mut app, KeyCode::Char('D'));
    pump(&mut app, &mut rx, 30, |a| {
        a.tab()
            .doc
            .ddl
            .as_ref()
            .is_some_and(|d| !matches!(d.state, DdlState::NotLoaded | DdlState::Connecting | DdlState::Loading))
    })
    .await;
    assert!(matches!(app.tab().doc.ddl.as_ref().unwrap().state, DdlState::Loaded));
    insta::assert_snapshot!("mssql_ddl_120x40", screen(&mut app, 120, 40));
    insta::assert_snapshot!("mssql_ddl_80x24", screen(&mut app, 80, 24));
    drop(app);
    setup(&url, &[DROP_TREE]).await;
}

/// Drops the changing tree test's objects, when there.
const DROP_CHANGING: &str = "DROP TABLE IF EXISTS zz_tui_chg.zz_kept, zz_tui_chg.zz_new; \
     IF SCHEMA_ID(N'zz_tui_chg') IS NOT NULL EXEC (N'DROP SCHEMA zz_tui_chg')";

/// While another session holds a table made in a schema, not committed yet, the explorer lists
/// the schema's committed tables and counts the one being made on a dim line of its own, never
/// by name; selected, the status line says why, and `r` once the change ends lists it whole. In
/// database `datarig`, as the tree's other test.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_counts_the_tables_another_session_is_changing() {
    use datarig_tui::app::Keys;
    let Some(url) = url("the_explorer_counts_the_tables_another_session_is_changing") else { return };
    let url = in_database(&url, "datarig");
    let _schema = SCHEMA.write().await;
    setup(&url, &[DROP_CHANGING, "CREATE SCHEMA zz_tui_chg", "CREATE TABLE zz_tui_chg.zz_kept (a int NULL)"]).await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    select(&mut app, "it-mssql");
    key(&mut app, KeyCode::Enter);
    // The keys and the completion's list, read as the profile connects, before the change.
    pump(&mut app, &mut rx, 30, |a| {
        a.conns.get(id).is_some_and(|c| {
            matches!(c.keys, Keys::Loaded(..)) && c.catalog.relations.iter().any(|r| r.name == "zz_kept")
        })
    })
    .await;
    pump(&mut app, &mut rx, 30, |a| shows(a, "datarig")).await;
    select(&mut app, "datarig default");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 30, |a| shows(a, "zz_tui_chg")).await;
    // Another session makes a table and does not commit.
    let (held, mut held_rx) = query_session(&url).await;
    execute(&held, &mut held_rx, 1, "BEGIN TRAN; CREATE TABLE zz_tui_chg.zz_new (a int NULL)").await;
    select(&mut app, "zz_tui_chg");
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 30, |a| listed(a, "zz_kept")).await;
    assert!(shows(&app, "\u{27f3} 1 changing"));
    assert!(!shows(&app, "zz_new"), "never a name the change may undo");
    select(&mut app, "changing");
    key(&mut app, KeyCode::Enter);
    assert!(shows(&app, "\u{27f3} 1 changing"), "Enter opens nothing");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("1 object being changed by another session; r after it ends"), "{text}");
    insta::assert_snapshot!("mssql_tree_changing_120x40", text);
    insta::assert_snapshot!("mssql_tree_changing_80x24", screen(&mut app, 80, 24));
    execute(&held, &mut held_rx, 2, "ROLLBACK").await;
    held.close();
    key(&mut app, KeyCode::Char('r'));
    pump(&mut app, &mut rx, 30, |a| listed(a, "zz_kept")).await;
    assert!(!shows(&app, "changing"), "the change ended");
    drop(app);
    setup(&url, &[DROP_CHANGING]).await;
}

/// The plan action on SQL Server: the statement under the cursor planned (never run) and shown
/// as a tree; with `ANALYZE` a read measured and a write measured and rolled back; `ANALYZE` of
/// DDL refused with why, nothing sent. Only temporary tables are made (a table of the database
/// would take schema locks the explorer's test, running beside it, does not wait for).
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_is_asked_as_a_showplan_and_shown_as_a_tree() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::tabs::ResultView;
    let Some(url) = url("a_plan_is_asked_as_a_showplan_and_shown_as_a_tree") else { return };
    let _schema = SCHEMA.read().await;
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
    app.run(vec!["CREATE TABLE #zz_plan (id int PRIMARY KEY, v int)".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    app.run(vec![
        "INSERT INTO #zz_plan SELECT TOP (40) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), 1 FROM sys.all_objects"
            .into(),
    ]);
    pump(&mut app, &mut rx, 30, idle).await;
    let total = async |app: &mut App, rx: &mut UnboundedReceiver<AppEvent>| {
        app.run(vec!["SELECT SUM(v) FROM #zz_plan".into()]);
        pump(app, rx, 30, |a| idle(a) && cell(a).is_some()).await;
        cell(app)
    };
    let before = total(&mut app, &mut rx).await;
    assert_eq!(before.as_deref(), Some("40"));

    edit(&mut app, "SELECT id, v FROM #zz_plan WHERE id < 10 ORDER BY v", 0, 0);
    app.dispatch(Action::Explain(false));
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.plan.is_some()).await;
    assert_eq!(
        app.tab().shown_sql(),
        "SET SHOWPLAN_XML ON\nGO\nSELECT id, v FROM #zz_plan WHERE id < 10 ORDER BY v\nGO\nSET SHOWPLAN_XML OFF"
    );
    assert_eq!(app.tab().exec.view, ResultView::Plan, "shown as a plan");
    let plan = &app.tab().exec.plan.as_ref().unwrap().plan;
    assert!(!plan.analyzed);
    let ops: Vec<&str> = plan.nodes.iter().map(|n| n.op.as_str()).collect();
    assert!(ops.iter().any(|op| op.starts_with("Clustered Index Seek")), "{ops:?}");

    // A write's plan: planned, never run.
    edit(&mut app, "UPDATE #zz_plan SET v = v + 1 WHERE id < 5", 0, 0);
    app.dispatch(Action::Explain(false));
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().shown_sql().contains("UPDATE")).await;
    assert!(app.tab().exec.plan.as_ref().is_some_and(|p| !p.plan.analyzed));
    assert_eq!(total(&mut app, &mut rx).await, before, "never run");

    // With ANALYZE: measured, and the write rolled back.
    edit(&mut app, "UPDATE #zz_plan SET v = v + 1 WHERE id < 5", 0, 0);
    app.dispatch(Action::Explain(true));
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().shown_sql().starts_with("SET STATISTICS XML ON")).await;
    let plan = &app.tab().exec.plan.as_ref().expect("a measured plan").plan;
    assert!(plan.analyzed && plan.nodes.iter().any(|n| n.actual.is_some_and(|a| a.rows * a.loops == 4.0)));
    assert_eq!(total(&mut app, &mut rx).await, before, "rolled back");

    // ANALYZE of DDL: refused with why, nothing made.
    edit(&mut app, "SELECT * INTO #zz_plan_made FROM #zz_plan", 0, 0);
    app.dispatch(Action::Explain(true));
    pump(&mut app, &mut rx, 30, |a| idle(a) && tab_status(a).contains("not sent")).await;
    assert!(tab_status(&app).contains("measures one SELECT, INSERT, UPDATE, DELETE or MERGE"), "{}", tab_status(&app));
    app.run(vec!["SELECT CASE WHEN OBJECT_ID(N'tempdb..#zz_plan_made') IS NULL THEN 0 ELSE 1 END".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("0"));
}

/// Type `text` on the command line and run it.
fn command(app: &mut App, text: &str) {
    ctrl(app, 'k');
    for c in text.chars() {
        key(app, KeyCode::Char(c));
    }
    key(app, KeyCode::Enter);
}

/// A system clipboard that keeps what it was given, so that a copy is seen and the user's own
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

/// Drops the code page 936 test's table, when there.
const DROP_PAGES: &str = "DROP TABLE IF EXISTS dbo.zz_pages_936";

/// The rows of column `col` of the active tab's result, as held.
fn held_column(app: &App, col: usize) -> Vec<Option<String>> {
    let datarig_tui::app::Results::Rows(rs) = &app.tab().results else { return Vec::new() };
    let mut out = Vec::new();
    rs.rows.for_each_chunk(0..rs.rows.len(), 64, |rows| out.extend(rows.iter().map(|r| r[col].clone()))).unwrap();
    out
}

/// An app whose one tab is the table tab of `dbo.table`, its state kept under `dir`.
fn table_app(url: &str, table: &str, dir: &std::path::Path) -> (App, UnboundedReceiver<AppEvent>) {
    table_app_in(url, None, table, dir)
}

/// [`table_app`] with the tab in database `database` (`None`: the profile's own).
fn table_app_in(
    url: &str,
    database: Option<&str>,
    table: &str,
    dir: &std::path::Path,
) -> (App, UnboundedReceiver<AppEvent>) {
    use datarig_core::workspace::{self, ExplorerState, TabState, WorkspaceState};
    let _ = std::fs::remove_dir_all(dir);
    let paths = datarig_core::paths::Paths { data: Some(dir.join("data")), state: Some(dir.join("state")) };
    let p = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let tab = TabState {
        id: workspace::new_id(),
        kind: workspace::TabKind::Table,
        script: None,
        profile: Some(p.id),
        cursor: (0, 0),
        top: 0,
        console: 0,
        table: Some(("dbo".into(), table.into())),
        ddl: None,
        results: None,
        database: database.map(str::to_string),
        schema: None,
        filter: None,
        order: Vec::new(),
        limit: None,
        file: None,
        walk: None,
        hidden: None,
        invisible: None,
        columns: None,
    };
    let ws =
        WorkspaceState { active: 0, explorer: ExplorerState::default(), tabs: vec![tab], unknown_tabs: Vec::new() };
    workspace::save(&dir.join("state"), &ws).unwrap();
    let cfg = Config { connections: vec![p], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    app.set_paths(paths);
    app.whats_new_paused = true;
    app.set_instance_tag(&format!("mssqlpages{}", std::process::id()));
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    assert!(app.tab().is_table());
    (app, rx)
}

/// Text of a `varchar` column in code page 936 read as the server holds it: the bytes 0xA2E3
/// are the server's private-use U+E76C (shown as `€` before, which a CSV export, a copy and a
/// filter by value refused as not shown whole). On a table tab, a filter by that value reads
/// back its row, Copy as SQL and a CSV copy take it, and a CSV export writes it. Makes table
/// `dbo.zz_pages_936` and drops it (in `dbo`, which the tree test keeps folded: the tests of
/// this file run side by side in CI).
#[tokio::test(flavor = "multi_thread")]
async fn text_of_code_page_936_is_filtered_copied_and_exported_as_the_server_holds_it() {
    use datarig_tui::app::Focus;
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_filter::TableAction;
    let Some(url) = url("text_of_code_page_936_is_filtered_copied_and_exported_as_the_server_holds_it") else {
        return;
    };
    let _schema = SCHEMA.write().await;
    // The server's own bytes, assigned from a `varbinary` column (a literal would be converted).
    setup(
        &url,
        &[
            DROP_PAGES,
            "CREATE TABLE dbo.zz_pages_936 (id int NOT NULL PRIMARY KEY, \
             zh varchar(8) COLLATE Chinese_PRC_CI_AS NULL, b varbinary(8) NULL)",
            "INSERT INTO dbo.zz_pages_936 (id, b) VALUES (1, 0xA2E3), (2, 0x80), (3, 0x616263)",
            "UPDATE dbo.zz_pages_936 SET zh = b",
            "ALTER TABLE dbo.zz_pages_936 DROP COLUMN b",
        ],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-mssql-pages-{}", std::process::id()));
    let (mut app, mut rx) = table_app(&url, "zz_pages_936", &dir);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let all = |a: &App| idle(a) && held_column(a, 0).len() == 3;
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, all).await;
    // Copy as SQL names the table from the keys the app reads as it connects.
    let id = first(&app);
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let zh: Vec<Option<String>> = held_column(&app, 1);
    let zh: Vec<Option<&str>> = zh.iter().map(|v| v.as_deref()).collect();
    assert_eq!(zh, [Some("\u{e76c}"), Some("\u{20ac}"), Some("abc")], "{}", tab_status(&app));

    // A filter by the value of row 1's cell reads back that row alone.
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (0, 1, None);
    app.focus = Focus::Results;
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char('='), KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| {
        idle(a)
            && a.tab()
                .doc
                .table_query
                .as_ref()
                .is_some_and(|q| q.requested.is_none() || q.shown == q.requested.as_ref().map(|(_, q)| q.clone()))
    })
    .await;
    let tq = app.tab().doc.table_query.as_ref().unwrap();
    let flashed = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    assert!(tq.failure().is_none(), "{} / {flashed}", tab_status(&app));
    let filter = tq.shown.as_ref().and_then(|q| q.filter.as_ref()).map(|f| f.text.clone()).unwrap_or_default();
    assert_eq!(filter, "[zh] = N'\u{e76c}'", "{} / {flashed}", tab_status(&app));
    assert_eq!(held_column(&app, 0), [Some("1".to_string())], "{filter}");
    app.dispatch(Action::Table(TableAction::Clear));
    pump(&mut app, &mut rx, 30, all).await;

    // Copy as SQL (INSERT statements) and a CSV copy take every value.
    command(&mut app, "copy insert all");
    let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
    let flashed = |a: &App| a.transient.as_ref().map(|(n, _)| n.render(&a.i18n).to_string()).unwrap_or_default();
    let told = format!("{} / {}", tab_status(&app), flashed(&app));
    assert!(copied.contains("N'\u{e76c}'") && copied.contains("N'\u{20ac}'"), "{copied} ({told})");
    command(&mut app, "copy csv all");
    let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
    assert!(copied.contains("1,\u{e76c}\n") || copied.contains("1,\u{e76c}\r\n"), "{copied:?} ({})", tab_status(&app));

    // A CSV export writes them.
    let path = dir.join("zh.csv");
    command(&mut app, &format!("export fetched {}", path.display()));
    pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
    assert_eq!(
        std::fs::read_to_string(&path).ok().as_deref(),
        Some("id,zh\n1,\u{e76c}\n2,\u{20ac}\n3,abc\n"),
        "{}",
        tab_status(&app)
    );
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
    setup(&url, &[DROP_PAGES]).await;
}

/// A `varchar` value in code page 949 that the driver's table does not decode (0xC9A1, in the
/// user-defined area: the server's U+E000) next to rows it does: the result reads (the whole
/// statement failed before), the value is shown as its bytes marked not decoded, and Copy as
/// SQL (an `IN` list), a CSV copy and a CSV export refuse it, leaving no file. The other rows
/// copy and export as before. Only a temporary table is made.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_its_code_page_does_not_decode_is_marked_and_never_copied_or_exported() {
    let Some(url) = url("a_value_its_code_page_does_not_decode_is_marked_and_never_copied_or_exported") else {
        return;
    };
    let _schema = SCHEMA.read().await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    // The server's own bytes, assigned from a `varbinary` column (a literal would be converted).
    for sql in [
        "CREATE TABLE #zz_undecoded (id int, ko varchar(4) COLLATE Korean_Wansung_CI_AS, b varbinary(4))",
        "INSERT INTO #zz_undecoded (id, b) VALUES (1, 0xB0A1), (2, 0xC9A1), (3, 0x6B6F)",
        "UPDATE #zz_undecoded SET ko = b WHERE id > 0",
    ] {
        app.run(vec![sql.into()]);
        pump(&mut app, &mut rx, 30, idle).await;
    }
    app.run(vec!["SELECT ko FROM #zz_undecoded ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    let shown: Vec<Option<String>> = match &app.tab().results {
        datarig_tui::app::Results::Rows(rs) => (0..rs.rows.len())
            .map(|r| match rs.cell(r, 0) {
                datarig_tui::widgets::grid::CellRef::Here(c) => c.clone(),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let shown: Vec<Option<&str>> = shown.iter().map(|v| v.as_deref()).collect();
    assert_eq!(shown, [Some("\u{ac00}"), Some("\u{FFFD}0xC9A1"), Some("ko")], "{}", tab_status(&app));
    let reason = "column “ko” has a value its code page could not decode (shown as its bytes)";
    for (command_text, said) in [("copy in all", "Not copied as SQL"), ("copy csv all", "Not copied")] {
        command(&mut app, command_text);
        let status = tab_status(&app);
        let flashed = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
        assert!(
            status.contains(&format!("{said}: {reason}")) || flashed.contains(&format!("{said}: {reason}")),
            "{command_text}: {status} / {flashed}"
        );
        assert!(kept.0.lock().unwrap().is_empty(), "{command_text}: nothing copied");
    }
    let dir = std::env::temp_dir().join(format!("datarig-undecoded-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ko.csv");
    command(&mut app, &format!("export fetched {}", path.display()));
    pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
    let status = tab_status(&app);
    let written: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|f| (f.path().display().to_string(), std::fs::read_to_string(f.path()).unwrap_or_default()))
        .collect();
    assert!(!path.exists(), "refused, not written: {written:?} ({status})");
    assert!(written.iter().all(|(_, text)| !text.contains("C9A1")), "{written:?}");
    assert!(status.contains(reason), "{status}");
    // The rows it decodes: copied and exported as before.
    app.run(vec!["SELECT ko FROM #zz_undecoded WHERE id <> 2 ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, |a| {
        idle(a) && matches!(&a.tab().results, datarig_tui::app::Results::Rows(rs) if rs.rows.len() == 2)
    })
    .await;
    command(&mut app, "copy in all");
    let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
    assert!(copied.contains("N'\u{ac00}'") && copied.contains("'ko'"), "{copied} ({})", tab_status(&app));
    let path = dir.join("decoded.csv");
    command(&mut app, &format!("export fetched {}", path.display()));
    pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
    assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), Some("ko\n\u{ac00}\nko\n"), "{}", tab_status(&app));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Text held in a `sql_variant` reads per value with its own collation (the result failed
/// before): 936's 0xA2E3 as the server's private-use U+E76C, 437's 0x80 as `\u{c7}`, and 950's
/// 0xA3C0, which the server does not define, as its bytes marked not decoded. A CSV copy and a
/// CSV export refuse the result with that value, leaving no file, as for a column; without it
/// they take the decoded values. Only a temporary table is made.
#[tokio::test(flavor = "multi_thread")]
async fn text_held_in_a_sql_variant_reads_per_value_and_a_value_not_decoded_is_never_copied() {
    let Some(url) = url("text_held_in_a_sql_variant_reads_per_value_and_a_value_not_decoded_is_never_copied") else {
        return;
    };
    let _schema = SCHEMA.read().await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    // The server's own bytes, assigned from columns of each collation (a literal would be
    // converted from the database's code page).
    for sql in [
        "CREATE TABLE #zz_variant (id int, zh varchar(4) COLLATE Chinese_PRC_CI_AS, \
         tw varchar(4) COLLATE Chinese_Taiwan_Stroke_CI_AS, dos varchar(4) COLLATE SQL_Latin1_General_CP437_CI_AS, \
         b varbinary(4), v sql_variant)",
        "INSERT INTO #zz_variant (id, b) VALUES (1, 0xA2E3), (2, 0x80), (3, 0xA3C0)",
        "UPDATE #zz_variant SET zh = b WHERE id = 1",
        "UPDATE #zz_variant SET dos = b WHERE id = 2",
        "UPDATE #zz_variant SET tw = b WHERE id = 3",
        "UPDATE #zz_variant SET v = COALESCE(CAST(zh AS sql_variant), CAST(dos AS sql_variant), \
         CAST(tw AS sql_variant)) WHERE id > 0",
    ] {
        app.run(vec![sql.into()]);
        pump(&mut app, &mut rx, 30, idle).await;
    }
    app.run(vec!["SELECT v FROM #zz_variant ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && shown_rows(a).len() == 3).await;
    assert_eq!(
        shown_rows(&app),
        [
            vec![Some("\u{e76c}".to_string())],
            vec![Some("\u{c7}".to_string())],
            vec![Some("\u{FFFD}0xA3C0".to_string())]
        ],
        "{}",
        tab_status(&app)
    );
    assert!(app.conns.is_connected(id));
    let reason = "column \u{201c}v\u{201d} has a value its code page could not decode (shown as its bytes)";
    command(&mut app, "copy csv all");
    let status = tab_status(&app);
    let flashed = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    let said = format!("Not copied: {reason}");
    assert!(status.contains(&said) || flashed.contains(&said), "{status} / {flashed}");
    assert!(kept.0.lock().unwrap().is_empty(), "nothing copied");
    let dir = std::env::temp_dir().join(format!("datarig-variant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.csv");
    command(&mut app, &format!("export fetched {}", path.display()));
    pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
    let status = tab_status(&app);
    let written: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|f| (f.path().display().to_string(), std::fs::read_to_string(f.path()).unwrap_or_default()))
        .collect();
    assert!(!path.exists(), "refused, not written: {written:?} ({status})");
    assert!(written.iter().all(|(_, text)| !text.contains("A3C0")), "{written:?}");
    assert!(status.contains(reason), "{status}");
    // The values it decodes: copied and exported as the server holds them.
    app.run(vec!["SELECT v FROM #zz_variant WHERE id < 3 ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && shown_rows(a).len() == 2).await;
    command(&mut app, "copy csv all");
    let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
    assert!(copied.contains("\u{e76c}") && copied.contains("\u{c7}"), "{copied:?} ({})", tab_status(&app));
    let path = dir.join("decoded.csv");
    command(&mut app, &format!("export fetched {}", path.display()));
    pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
    assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), Some("v\n\u{e76c}\n\u{c7}\n"), "{}", tab_status(&app));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The first value of `sql`, run on a query session of the driver's own; the server's error as
/// text when it fails.
async fn first_value(url: &str, sql: &str) -> Result<Option<String>, String> {
    use datarig_core::driver::{ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, SessionRole, TxRule};
    let (events, mut rx) = unbounded_channel();
    let cfg = ConnectionConfig {
        name: "zz-read".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let opts = ConnectOptions::new(100, SessionRole::Query, "zz-read");
    let session = datarig_driver_mssql::MssqlDriver.connect(&cfg, SessionRole::Query, opts, events);
    let next = async |rx: &mut UnboundedReceiver<DbEvent>| {
        tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("in time").expect("an event")
    };
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => break,
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
    session.send(DbCommand::Execute {
        id: 1,
        statements: vec![sql.to_string()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    let got = loop {
        match next(&mut rx).await {
            DbEvent::Page { id: 1, rows, .. } => break Ok(rows.first().and_then(|r| r.first().cloned().flatten())),
            DbEvent::Done { id: 1, .. } => break Ok(None),
            DbEvent::Failed { id: 1, error: DbError::Server(m), .. } => break Err(m.text.clone()),
            DbEvent::Failed { id: 1, error, .. } => break Err(format!("{error:?}")),
            _ => {}
        }
    };
    session.close();
    got
}

/// Copy as SQL through the app from a real SQL Server (the clipboard a test double): an `IN` list
/// of `datetime` and of `smalldatetime` values is written with a `T`, which the server reads alike
/// in every language, so under `SET LANGUAGE British` it matches each value it was copied from
/// (written with a space, the 2nd of January was read as 1 February there, and the 13th failed).
/// A list of `date` values is written as typed literals (`CAST(N'2026-01-02' AS date)`), so under
/// British it matches the same days in a `datetime`, as in another table's column (written as
/// text, `N'2026-01-02'` was read there as 1 February, and the 13th failed). A `sql_variant`
/// column is refused, naming it, and nothing is copied. Only a temporary table is made.
#[tokio::test(flavor = "multi_thread")]
async fn copy_as_sql_writes_dates_every_language_reads_and_refuses_a_sql_variant() {
    let Some(url) = url("copy_as_sql_writes_dates_every_language_reads_and_refuses_a_sql_variant") else { return };
    let _schema = SCHEMA.read().await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    for sql in [
        "CREATE TABLE #zz_copied (id int PRIMARY KEY, dt datetime, sdt smalldatetime, v sql_variant, d date)",
        "INSERT INTO #zz_copied VALUES (1, '2026-01-02T10:00:00.000', '2026-01-02T10:00:00', CAST(5 AS int), \
             '2026-01-02')",
        "INSERT INTO #zz_copied VALUES (2, '2026-01-13T23:59:59.997', '2026-01-13T23:59:00', NULL, '2026-01-13')",
    ] {
        app.run(vec![sql.into()]);
        pump(&mut app, &mut rx, 30, idle).await;
    }
    // Each column's values, as the server holds them (written with a `T`), against its copy; the
    // dates as the same days in a `datetime`.
    let cases = [
        ("dt", "datetime", ["2026-01-02T10:00:00.000", "2026-01-13T23:59:59.997"]),
        ("sdt", "smalldatetime", ["2026-01-02T10:00:00", "2026-01-13T23:59:00"]),
        ("d", "datetime", ["2026-01-02T00:00:00", "2026-01-13T00:00:00"]),
    ];
    let mut got = Vec::new();
    for (column, ty, held) in cases {
        let select = format!("SELECT {column} FROM #zz_copied ORDER BY id");
        app.run(vec![select.clone()]);
        pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().shown_sql().contains(&select) && cell(a).is_some()).await;
        let before = kept.0.lock().unwrap().len();
        command(&mut app, "copy in all");
        let copied = kept.0.lock().unwrap()[before..].to_vec();
        let [list] = copied.as_slice() else {
            got.push(format!("{column}: copied {copied:?} ({})", tab_status(&app)));
            continue;
        };
        let values: Vec<String> = held.iter().map(|v| format!("(CAST(N'{v}' AS {ty}))")).collect();
        let sql = format!(
            "SET LANGUAGE British; SELECT COUNT(*) FROM (VALUES {}) AS v(x) WHERE x IN {list}",
            values.join(", ")
        );
        got.push(format!("{column}: {list} matches {:?} under British", first_value(&url, &sql).await));
    }
    assert_eq!(
        got,
        [
            "dt: (N'2026-01-02T10:00:00.000', N'2026-01-13T23:59:59.997') matches Ok(Some(\"2\")) under British",
            "sdt: (N'2026-01-02T10:00:00', N'2026-01-13T23:59:00') matches Ok(Some(\"2\")) under British",
            "d: (CAST(N'2026-01-02' AS date), CAST(N'2026-01-13' AS date)) matches Ok(Some(\"2\")) under British",
        ]
    );
    app.run(vec!["SELECT v FROM #zz_copied ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().shown_sql().contains(" v ") && cell(a).is_some()).await;
    let before = kept.0.lock().unwrap().len();
    command(&mut app, "copy in all");
    let flashed = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    let said = format!("{} / {flashed}", tab_status(&app));
    let reason = "Not copied as SQL: column “v” is a sql_variant, whose values would be written as text, not as the \
                  types they hold";
    assert!(said.contains(reason), "{said}; copied {:?}", &kept.0.lock().unwrap()[before..]);
    assert_eq!(kept.0.lock().unwrap().len(), before, "nothing copied");
}

/// The rows of the active tab's shown result, as read.
fn shown_rows(app: &App) -> Vec<Vec<Option<String>>> {
    match &app.tab().results {
        datarig_tui::app::Results::Rows(rs) => (0..rs.rows.len())
            .map(|r| {
                (0..rs.columns.len())
                    .map(|c| match rs.cell(r, c) {
                        datarig_tui::widgets::grid::CellRef::Here(v) => v.clone(),
                        _ => None,
                    })
                    .collect()
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Feed background events into the app until `done`, for at most `secs` (not a failure).
async fn settle(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, secs: u64, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline && !done(app) {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            app.on_app_event(ev);
        }
    }
}

/// Drops the TEXTSIZE test's objects, when there.
const DROP_TEXTSIZE: &str = "DROP TABLE IF EXISTS dbo.zz_lobs";

/// `SET TEXTSIZE 10` run in a tab: the server then sends at most 10 bytes of each `(max)`,
/// `text`, `ntext` and `image` value. Such a value is shown as it came, but never used as the
/// value: a delete of a row found by its values is refused (it deleted another row before, the
/// one whose whole values are the cut ones), and Copy as SQL, a CSV copy and a CSV export refuse
/// it. The session's TEXTSIZE stays as the user set it; set back to unlimited, a new read is
/// copied whole. Makes table `dbo.zz_lobs` and drops it (in `dbo`, which the tree test keeps
/// folded: the tests of this file run side by side in CI).
#[tokio::test(flavor = "multi_thread")]
async fn values_the_sessions_textsize_may_cut_are_never_used_as_whole() {
    use datarig_tui::app::Results;
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let Some(url) = url("values_the_sessions_textsize_may_cut_are_never_used_as_whole") else { return };
    let _schema = SCHEMA.write().await;
    // No key: a row is found by its values (`tag`, a float, is not among them). Row 2's values
    // are row 1's as `TEXTSIZE 10` cuts them.
    setup(
        &url,
        &[
            DROP_TEXTSIZE,
            "CREATE TABLE dbo.zz_lobs (tag float NOT NULL, a int NOT NULL, nv nvarchar(max), \
             v varchar(max), vb varbinary(max), t text, nt ntext, im image)",
            "INSERT INTO dbo.zz_lobs VALUES \
             (1.5, 1, N'0123456789ABCDEFGHIJ', '0123456789ABCDEFGHIJ', 0x000102030405060708090A0B0C, \
              '0123456789ABCDEFGHIJ', N'0123456789ABCDEFGHIJ', 0x000102030405060708090A0B0C), \
             (2.5, 1, N'01234', '0123456789', 0x00010203040506070809, 'x', N'x', 0x00)",
        ],
    )
    .await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let flashed = |a: &App| a.transient.as_ref().map(|(n, _)| n.render(&a.i18n).to_string()).unwrap_or_default();
    let pending = |a: &App| match &a.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    };
    let select = "SELECT tag, a, nv, v, vb, t, nt, im FROM dbo.zz_lobs ORDER BY tag";
    app.run(vec!["SET TEXTSIZE 10".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    app.run(vec![select.into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && shown_rows(a).len() == 2).await;
    // Shown as the server sent them.
    let cut = ["01234", "0123456789", "0x00010203040506070809", "0123456789", "01234", "0x00010203040506070809"];
    let rows = shown_rows(&app);
    let shown: Vec<Option<&str>> = rows[0][2..].iter().map(|v| v.as_deref()).collect();
    assert_eq!(shown, cut.map(Some), "{}", tab_status(&app));
    let reason = "column \u{201C}nv\u{201D} may have values cut short by this session's TEXTSIZE";

    // Delete the row tagged 1.5: refused at the key. Were it marked, it is applied as the user
    // would, so the row that goes shows.
    app.focus = datarig_tui::app::Focus::Results;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (0, 0);
    app.transient = None;
    app.dispatch(Action::Edit(EditAction::DeleteRow));
    let said =
        |a: &App| a.transient.as_ref().is_some_and(|(n, _)| !n.render(&a.i18n).to_string().starts_with("Loading"));
    settle(&mut app, &mut rx, 15, |a| pending(a) > 0 || said(a)).await;
    let refused = flashed(&app);
    if pending(&app) > 0 {
        app.dispatch(Action::Edit(EditAction::Apply));
        settle(&mut app, &mut rx, 10, |a| a.ask.is_some() || said(a)).await;
        let _ = screen(&mut app, 120, 30);
        tokio::time::sleep(Duration::from_millis(600)).await;
        key(&mut app, KeyCode::Char('y'));
        settle(&mut app, &mut rx, 15, |a| pending(a) == 0).await;
    }
    // Not a `(max)` type: read whole whatever the TEXTSIZE.
    app.run(vec![
        "SELECT CAST(STRING_AGG(CONCAT(tag, ':', LEN(nv)), ',') WITHIN GROUP (ORDER BY tag) AS nvarchar(100)) \
         FROM dbo.zz_lobs"
            .into(),
    ]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("1.5:20,2.5:5"), "no row deleted (said: {refused})");
    assert!(refused.contains("may have values cut short by this session's TEXTSIZE"), "{refused}");

    app.run(vec![select.into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && shown_rows(a).len() == 2).await;
    for (command_text, said) in [("copy insert all", "Not copied as SQL"), ("copy csv all", "Not copied")] {
        app.transient = None;
        command(&mut app, command_text);
        let status = tab_status(&app);
        let flashed = flashed(&app);
        assert!(
            status.contains(&format!("{said}: {reason}")) || flashed.contains(&format!("{said}: {reason}")),
            "{command_text}: {status} / {flashed}"
        );
        assert!(kept.0.lock().unwrap().is_empty(), "{command_text}: nothing copied: {:?}", kept.0.lock().unwrap());
    }
    let dir = std::env::temp_dir().join(format!("datarig-textsize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cut.csv");
    command(&mut app, &format!("export fetched {}", path.display()));
    pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
    let status = tab_status(&app);
    assert!(!path.exists(), "refused, not written: {:?} ({status})", std::fs::read_to_string(&path).ok());
    assert!(status.contains(reason), "{status}");

    // The session's setting is the user's: still 10. Set back to unlimited, a new read is whole.
    app.run(vec!["SELECT @@TEXTSIZE".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("10"));
    app.run(vec!["SET TEXTSIZE 2147483647".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    app.run(vec!["SELECT nv FROM dbo.zz_lobs WHERE tag = 1.5".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    command(&mut app, "copy insert all");
    let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
    assert!(copied.contains("N'0123456789ABCDEFGHIJ'"), "{copied} ({} / {})", tab_status(&app), flashed(&app));
    let _ = std::fs::remove_dir_all(&dir);
    drop(app);
    setup(&url, &[DROP_TEXTSIZE]).await;
}

/// Drops the moved columns test's objects, when there.
const DROP_ORDER: &str = "DROP TABLE IF EXISTS dbo.zz_order";

/// Values typed, pasted, set to NULL and filled in a grid whose columns were moved (#365), one of
/// them hidden, a new row and a row deleted, applied: each value is in the column it was put in on
/// screen. Makes table `dbo.zz_order` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn changes_in_moved_columns_go_where_they_show() {
    let Some(url) = url("changes_in_moved_columns_go_where_they_show") else { return };
    let _schema = SCHEMA.write().await;
    let create = format!("CREATE TABLE dbo.zz_order ({})", order_live::columns("nvarchar(20)"));
    setup(&url, &[DROP_ORDER, &create, &order_live::insert("dbo.zz_order")]).await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    order_live::changes_go_where_they_show(&mut app, &mut rx, "dbo.zz_order").await;
    drop(app);
    setup(&url, &[DROP_ORDER]).await;
}

/// Drops the Apply advice test's objects, when there.
const DROP_ADVICE: &str = "DROP TABLE IF EXISTS dbo.zz_advice";

/// An Apply refused because the session's `ANSI_WARNINGS` is off says to run `SET ANSI_WARNINGS
/// ON` in the tab. That statement runs without asking to drop the pending change (it asked, and
/// following the advice lost the change); any other statement still asks. The change stays and
/// the next Apply sends it. Makes table `dbo.zz_advice` and drops it (in `dbo`, which the tree
/// test keeps folded: the tests of this file run side by side in CI).
#[tokio::test(flavor = "multi_thread")]
async fn the_setting_an_apply_refusal_advises_keeps_the_pending_change() {
    use datarig_tui::app::Results;
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let Some(url) = url("the_setting_an_apply_refusal_advises_keeps_the_pending_change") else { return };
    let _schema = SCHEMA.write().await;
    setup(
        &url,
        &[
            DROP_ADVICE,
            "CREATE TABLE dbo.zz_advice (id int NOT NULL PRIMARY KEY, v nvarchar(10))",
            "INSERT INTO dbo.zz_advice VALUES (1, N'a')",
        ],
    )
    .await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let pending = |a: &App| match &a.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    };
    let told = |a: &App| {
        let flashed = a.transient.as_ref().map(|(n, _)| n.render(&a.i18n).to_string()).unwrap_or_default();
        format!("{} / {flashed}", tab_status(a))
    };
    app.run(vec!["SET ANSI_WARNINGS OFF".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    app.run(vec!["SELECT id, v FROM dbo.zz_advice".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    app.focus = datarig_tui::app::Focus::Results;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (0, 1);
    app.dispatch(Action::Edit(EditAction::SetNull));
    pump(&mut app, &mut rx, 15, |a| pending(a) == 1).await;
    // Applied: asked on the status line, `y` sends it.
    async fn apply(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) {
        app.dispatch(Action::Edit(EditAction::Apply));
        pump(app, rx, 15, |a| a.ask.is_some()).await;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        term.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        key(app, KeyCode::Char('y'));
    }
    apply(&mut app, &mut rx).await;
    pump(&mut app, &mut rx, 15, |a| told(a).contains("ANSI_WARNINGS is off")).await;
    assert_eq!(pending(&app), 1, "{}", told(&app));
    // Any other statement asks first; Enter keeps the change.
    app.run(vec!["SELECT 1".into()]);
    assert!(app.overlays.confirm().is_some(), "asked: {}", told(&app));
    key(&mut app, KeyCode::Enter);
    assert_eq!(pending(&app), 1, "kept: {}", told(&app));
    // The advice: run at once, the change kept.
    app.run(vec!["SET ANSI_WARNINGS ON".into()]);
    assert!(app.overlays.confirm().is_none(), "not asked: {}", told(&app));
    pump(&mut app, &mut rx, 30, idle).await;
    assert_eq!(pending(&app), 1, "kept: {}", told(&app));
    // The run's Messages show; the changes are in their tab (`Space d p`).
    app.dispatch(Action::Edit(EditAction::Preview));
    apply(&mut app, &mut rx).await;
    pump(&mut app, &mut rx, 15, |a| pending(a) == 0).await;
    assert!(told(&app).contains("Applied 1 change"), "{}", told(&app));
    app.run(vec!["SELECT COALESCE(v, N'null') FROM dbo.zz_advice WHERE id = 1".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().shown_sql().contains("COALESCE") && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("null"), "set to NULL: {}", told(&app));
    drop(app);
    setup(&url, &[DROP_ADVICE]).await;
}

/// Batches run on a fresh session of `url` when it drops (each may fail: what is gone is gone),
/// also when the test fails.
struct Undo(String, Vec<String>);

impl Drop for Undo {
    fn drop(&mut self) {
        let (url, batches) = (self.0.clone(), self.1.clone());
        let ended = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
                let (session, mut rx) = query_session(&url).await;
                for (id, sql) in (1u64..).zip(&batches) {
                    let statements = vec![sql.clone()];
                    session.send(DbCommand::Execute {
                        id,
                        statements,
                        paging: PagingMode::Hold,
                        tx: TxRule::Auto,
                        max_rows: None,
                    });
                    loop {
                        match next_event(&mut rx).await {
                            DbEvent::Done { id: i, .. } | DbEvent::Page { id: i, .. } if i == id => break,
                            DbEvent::Failed { id: i, error, .. } if i == id => {
                                let _ = writeln!(std::io::stderr(), "warning: {sql}: {error:?}");
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                session.close();
            });
        })
        .join();
        if ended.is_err() {
            let _ = writeln!(std::io::stderr(), "warning: the cleanup session failed");
        }
    }
}

/// `g d` and `g r` (#324) on SQL Server: a key of three columns (decimal, text with a quote and
/// bit), keys to unique keys of uniqueidentifier, datetime2 and varbinary, each opening the
/// table filtered to the row it joins; a NULL key refused; a row written while the key was
/// `NOCHECK` that points to nothing opens with no row and says so; a statement that joins two
/// tables names no column's table, and is refused in words; `K` (#895) peeks at the same rows
/// below the cell. With the administrator's URL
/// (`DATARIG_TEST_MSSQL_ADMIN_URL`): a login that may read the referencing table only does not
/// see the referenced one, and is refused in words. Makes schema `zz_follow_<pid>` in `shop`
/// (and that login and its user), and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_opens_the_rows_it_joins() {
    use follow_live::{follow, grid_rows, on_key, peek, rows_of, tab_with};
    let Some(url) = url("following_a_key_opens_the_rows_it_joins") else { return };
    let admin = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty());
    let _schema = SCHEMA.write().await;
    let s = format!("zz_follow_{}", std::process::id());
    let drop_tables = format!(
        "DROP TABLE IF EXISTS {s}.c; DROP TABLE IF EXISTS {s}.p; IF SCHEMA_ID(N'{s}') IS NOT NULL EXEC (N'DROP SCHEMA {s}')"
    );
    let _undo = Undo(url.clone(), vec![drop_tables.clone()]);
    let uuid = "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11";
    setup(
        &url,
        &[
            &drop_tables,
            &format!("EXEC (N'CREATE SCHEMA {s}')"),
            &format!(
                "CREATE TABLE {s}.p (a decimal(10,2) NOT NULL, b nvarchar(40) NOT NULL, flag bit NOT NULL, \
                 u uniqueidentifier UNIQUE, at datetime2(0) UNIQUE, bin varbinary(8) UNIQUE, note nvarchar(20), PRIMARY KEY (a, b, flag))"
            ),
            &format!(
                "CREATE TABLE {s}.c (id int PRIMARY KEY, a decimal(10,2), b nvarchar(40), flag bit, \
                 u uniqueidentifier REFERENCES {s}.p (u), at datetime2(0) REFERENCES {s}.p (at), \
                 bin varbinary(8) REFERENCES {s}.p (bin), \
                 CONSTRAINT c_p_fk FOREIGN KEY (a, b, flag) REFERENCES {s}.p (a, b, flag))"
            ),
            &format!("INSERT INTO {s}.p VALUES (1.50, N'it''s', 1, '{uuid}', '2026-11-10 09:30:00', 0x01AB, N'plain')"),
            &format!(
                "INSERT INTO {s}.c VALUES (1, 1.50, N'it''s', 1, '{uuid}', '2026-11-10 09:30:00', 0x01AB), \
                 (2, NULL, NULL, NULL, NULL, NULL, NULL)"
            ),
            // Written while the key is not checked: row 3 points to nothing.
            &format!("ALTER TABLE {s}.c NOCHECK CONSTRAINT c_p_fk"),
            &format!("INSERT INTO {s}.c VALUES (3, 9.99, N'gone', 0, NULL, NULL, NULL)"),
        ],
    )
    .await;
    let profile = |dsn: &str| ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(dsn.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile(&url));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    assert_eq!(rows_of(&mut app, &mut rx, &format!("SELECT * FROM {s}.c ORDER BY id")).await, 3);
    let console = app.tabs.active_index();
    let p = format!("{s}.p");
    // A bit as read (`true`), which the server converts as it compares, as `=` writes it.
    let three = "[a] = 1.50 AND [b] = N'it''s' AND [flag] = N'true'";
    let (table, filter, rows, _) = follow(&mut app, &mut rx, console, 0, "b", 'd', None).await.opened();
    assert_eq!((table.as_str(), filter.as_str(), rows), (p.as_str(), three, 1));
    for (col, want) in [
        ("u", format!("[u] = N'{uuid}'")),
        ("at", "[at] = N'2026-11-10T09:30:00'".to_string()),
        ("bin", "[bin] = 0x01AB".to_string()),
    ] {
        let (table, filter, rows, said) = follow(&mut app, &mut rx, console, 0, col, 'd', None).await.opened();
        assert_eq!((table.as_str(), rows), (p.as_str(), 1), "{col}: {filter} {said}");
        assert_eq!(filter, want, "{col}");
    }
    let said = follow(&mut app, &mut rx, console, 1, "a", 'd', None).await.refused();
    assert_eq!(said, "The row references nothing: a is NULL");
    let (_, filter, rows, said) = follow(&mut app, &mut rx, console, 2, "a", 'd', None).await.opened();
    assert_eq!((filter.as_str(), rows), ("[a] = 9.99 AND [b] = N'gone' AND [flag] = N'false'", 0));
    assert_eq!(said, "No row matches: the row the key points to was not found");
    let parent = tab_with(&app, three);
    let (table, filter, rows, _) = follow(&mut app, &mut rx, parent, 0, "a", 'r', Some("c_p_fk")).await.opened();
    assert_eq!((table, filter.as_str(), rows), (format!("{s}.c"), three, 1));
    // `K` (#895): below the cell, the same rows the tabs of `g d` and `g r` opened.
    let child = grid_rows(&app);
    assert!(app.tabs.activate(parent));
    let referenced = grid_rows(&app);
    // The underline (#963): a foreign key's value and each column of a key other rows reference;
    // not a plain column of the referenced row, where `K` still acts.
    assert_eq!(on_key(&mut app, console, 0, "a"), (true, true), "a foreign key's value");
    for (col, key) in
        [("a", true), ("b", true), ("flag", true), ("u", true), ("at", true), ("bin", true), ("note", false)]
    {
        assert_eq!(on_key(&mut app, parent, 0, col), (true, key), "{col}");
    }
    assert_eq!(peek(&mut app, &mut rx, console, 0, "b", None).await.rows(), referenced);
    assert_eq!(peek(&mut app, &mut rx, parent, 0, "a", Some("c_p_fk")).await.rows(), child);
    assert_eq!(peek(&mut app, &mut rx, console, 1, "a", None).await.refused(), "The row references nothing: a is NULL");
    let said = peek(&mut app, &mut rx, console, 2, "a", None).await.text();
    assert_eq!(said, "No row matches: the row the key points to was not found");
    // A statement of two tables: SQL Server names no column's table.
    assert!(app.tabs.activate(console));
    let join = format!("SELECT c.id, c.u, p.at FROM {s}.c c JOIN {s}.p p ON p.u = c.u");
    assert_eq!(rows_of(&mut app, &mut rx, &join).await, 1);
    let said = follow(&mut app, &mut rx, console, 0, "u", 'd', None).await.refused();
    assert!(
        said.contains("SQL Server names a result column's table only for a statement that reads one table"),
        "{said}"
    );
    app.dispatch(datarig_tui::app::action::Action::Quit);
    drop(app);

    // A login that may read only the referencing table: the referenced one is not seen.
    let Some(admin) = admin else {
        let _ = writeln!(std::io::stderr(), "SKIPPED the hidden target: set DATARIG_TEST_MSSQL_ADMIN_URL");
        return;
    };
    let shop_admin = in_database(&admin, "shop");
    let _login = Undo(
        admin.clone(),
        // Once the app's sessions of that login are gone.
        vec![format!(
            "DECLARE @i int = 0; \
             WHILE EXISTS (SELECT 1 FROM sys.dm_exec_sessions WHERE login_name = N'{s}') AND @i < 100 \
             BEGIN WAITFOR DELAY '00:00:00.200'; SET @i += 1; END; \
             IF SUSER_ID(N'{s}') IS NOT NULL DROP LOGIN {s}"
        )],
    );
    let _user = Undo(shop_admin.clone(), vec![format!("DROP USER IF EXISTS {s}")]);
    setup(&admin, &[&format!("CREATE LOGIN {s} WITH PASSWORD = N'Zz-follow-1x', CHECK_POLICY = OFF")]).await;
    setup(&shop_admin, &[&format!("CREATE USER {s} FOR LOGIN {s}"), &format!("GRANT SELECT ON {s}.c TO {s}")]).await;
    let (server, _) = url.rsplit_once('@').expect("a URL with a login");
    let (scheme, _) = server.split_once("//").expect("a scheme");
    let login = format!("{scheme}//{s}:Zz-follow-1x@{}", url.rsplit_once('@').unwrap().1);
    let (mut app, mut rx) = app_with(profile(&login));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    assert_eq!(rows_of(&mut app, &mut rx, &format!("SELECT * FROM {s}.c ORDER BY id")).await, 3);
    let console = app.tabs.active_index();
    let said = follow(&mut app, &mut rx, console, 0, "u", 'd', None).await.refused();
    assert_eq!(said, "The key references a table you cannot see");
    app.dispatch(datarig_tui::app::action::Action::Quit);
    drop(app);
    // The user and the login go before the tables do (`_user`, `_login`, then `_undo`).
}

/// `K` (#895) on SQL Server behind a row another session's change not committed yet locks: the
/// peek gives up after its short lock wait and says Locked (in seconds, not the session's own
/// wait), and `r` reads it again once the change is rolled back. Makes schema `zz_peeklock_<pid>`
/// in `shop`, and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_behind_a_locked_row_says_locked_and_reads_again() {
    use follow_live::{draw, peek, peek_read, rows_of};
    let Some(url) = url("a_peek_behind_a_locked_row_says_locked_and_reads_again") else { return };
    let _schema = SCHEMA.write().await;
    let s = format!("zz_peeklock_{}", std::process::id());
    let drop_tables = format!(
        "DROP TABLE IF EXISTS {s}.c; DROP TABLE IF EXISTS {s}.p; IF SCHEMA_ID(N'{s}') IS NOT NULL EXEC (N'DROP SCHEMA {s}')"
    );
    let _undo = Undo(url.clone(), vec![drop_tables.clone()]);
    setup(
        &url,
        &[
            &drop_tables,
            &format!("EXEC (N'CREATE SCHEMA {s}')"),
            &format!("CREATE TABLE {s}.p (id int PRIMARY KEY, name nvarchar(20) NOT NULL)"),
            &format!("CREATE TABLE {s}.c (id int PRIMARY KEY, pid int REFERENCES {s}.p (id))"),
            &format!("INSERT INTO {s}.p VALUES (1, N'one')"),
            &format!("INSERT INTO {s}.c VALUES (1, 1)"),
        ],
    )
    .await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    assert_eq!(rows_of(&mut app, &mut rx, &format!("SELECT * FROM {s}.c ORDER BY id")).await, 1);
    let console = app.tabs.active_index();
    // Another session changes the referenced row and does not commit.
    let (held, mut held_rx) = query_session(&url).await;
    execute(&held, &mut held_rx, 1, &format!("BEGIN TRAN; UPDATE {s}.p SET name = N'two' WHERE id = 1")).await;
    let asked = Instant::now();
    let said = peek(&mut app, &mut rx, console, 0, "pid", None).await.text();
    assert_eq!(said, "Locked: another session is changing the table. Read again once it is done");
    assert!(asked.elapsed() < Duration::from_secs(5), "{:?}", asked.elapsed());
    execute(&held, &mut held_rx, 2, "ROLLBACK").await;
    held.close();
    // `r` in the peek reads it again: the row as it is now.
    draw(&mut app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)));
    let (columns, rows) = peek_read(&mut app, &mut rx).await.rows();
    assert_eq!(columns, ["id", "name"]);
    assert_eq!(rows, [vec![Some("1".to_string()), Some("one".to_string())]]);
    app.dispatch(datarig_tui::app::action::Action::Quit);
    drop(app);
}

/// Following a key between two types on SQL Server (#922): the server takes a key only between
/// columns of one type, length, scale and collation, so only an alias type differs by name. `g d`,
/// `g r` and `K` show exactly the rows the key joins, trailing spaces included. Makes schema
/// `zz_follow_types_<pid>` in `shop`, with an alias type, and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_between_types_shows_the_rows_it_joins() {
    use follow_live::{Pair, wrong};
    let Some(url) = url("following_a_key_between_types_shows_the_rows_it_joins") else { return };
    let _schema = SCHEMA.write().await;
    let s = format!("zz_follow_types_{}", std::process::id());
    let pair = |name, parent, child, parents, children| Pair { name, parent, child, parents, children, open: "dr" };
    let pairs = [
        pair("alias", "varchar(20)", "alias", "(1, 'ab ')", "(1, 'ab', 1)"),
        pair("char_char", "char(5)", "char(5)", "(1, 'ab')", "(1, 'ab ', 1)"),
        pair("varbin", "varbinary(8)", "varbinary(8)", "(1, 0x61)", "(1, 0x6100, 1)"),
        pair("real_real", "real", "real", "(1, 0.1)", "(1, 0.1, 1)"),
    ];
    let mut drop_all = String::new();
    for p in &pairs {
        drop_all += &format!("DROP TABLE IF EXISTS {s}.c_{0}; DROP TABLE IF EXISTS {s}.p_{0}; ", p.name);
    }
    drop_all += &format!("DROP TYPE IF EXISTS {s}.alias; IF SCHEMA_ID(N'{s}') IS NOT NULL EXEC (N'DROP SCHEMA {s}')");
    let _undo = Undo(url.clone(), vec![drop_all.clone()]);
    let mut batches =
        vec![drop_all, format!("EXEC (N'CREATE SCHEMA {s}')"), format!("CREATE TYPE {s}.alias FROM varchar(20)")];
    for p in &pairs {
        let child = if p.child == "alias" { format!("{s}.alias") } else { p.child.to_string() };
        batches.push(format!("CREATE TABLE {s}.p_{} (n int PRIMARY KEY, v {} UNIQUE)", p.name, p.parent));
        batches.push(format!(
            "CREATE TABLE {s}.c_{0} (id int PRIMARY KEY, v {child} UNIQUE REFERENCES {s}.p_{0} (v), pn int)",
            p.name
        ));
        batches.push(format!("INSERT INTO {s}.p_{} VALUES {}", p.name, p.parents));
        batches.push(format!("INSERT INTO {s}.c_{} VALUES {}", p.name, p.children));
    }
    setup(&url, &batches.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let (mut app, mut rx) = app_with(ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    });
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let mut all = Vec::new();
    for p in &pairs {
        all.extend(wrong(&mut app, &mut rx, &s, p).await);
    }
    app.dispatch(datarig_tui::app::action::Action::Quit);
    assert!(all.is_empty(), "{} wrong:\n{}", all.len(), all.join("\n"));
}

/// Drops the explorer export test's objects, when there.
const DROP_TABLES_EXPORT: &str = "DROP VIEW IF EXISTS zz_exptab.zz_v; DROP TABLE IF EXISTS zz_exptab.zz_k, zz_exptab.zz_n, zz_exptab.zz_i, zz_exptab.zz_was; \
     IF SCHEMA_ID(N'zz_exptab') IS NOT NULL EXEC (N'DROP SCHEMA zz_exptab')";

/// Runs [`DROP_TABLES_EXPORT`] when the test ends, also when it fails.
struct DropTablesExport(String);

impl Drop for DropTablesExport {
    fn drop(&mut self) {
        let url = self.0.clone();
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(setup(&url, &[DROP_TABLES_EXPORT]));
        })
        .join();
    }
}

/// A table with a key, one without, and a view, exported from the explorer as CSV and as
/// Parquet: each file is byte for byte the file a table tab's export of every row writes. So is a table's as SQL
/// `INSERT` and `UPDATE`, and running it brings the rows back. In a
/// schema `zz_exptab` of `shop`, dropped when the test ends.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_exports_tables_as_a_table_tab_does() {
    use datarig_core::export::tables::Kind;
    use datarig_tui::app::export::{ExportFormat, TableState, TablesRequest, TablesTarget};
    let Some(url) = url("the_explorer_exports_tables_as_a_table_tab_does") else { return };
    let _schema = SCHEMA.write().await;
    let rows = "SELECT n, CASE WHEN n % 7 = 0 THEN NULL ELSE NCHAR(54620) + N', \"' + CAST(n AS nvarchar(10)) END, \
                n * 1.25, DATEADD(minute, n, CAST('2026-01-01 00:00:00.1234567' AS datetime2(7))), CAST(n % 2 AS bit), \
                CAST('23:59:59.9999999' AS time(7)), CAST('9999-12-31 23:59:59.9999999+14:00' AS datetimeoffset(7)) \
                FROM (SELECT TOP 1200 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n \
                FROM sys.all_objects a CROSS JOIN sys.all_objects b) g";
    setup(&url, &[DROP_TABLES_EXPORT]).await;
    let _drop = DropTablesExport(url.clone());
    // 100 ns steps (the types' default): every digit is kept, as nanoseconds or as text.
    let cols = "(id int{key}, v nvarchar(40) NULL, n decimal(10, 2), at datetime2, ok bit, t time, o datetimeoffset)";
    setup(
        &url,
        &[
            "CREATE SCHEMA zz_exptab",
            &format!("CREATE TABLE zz_exptab.zz_k {}", cols.replace("{key}", " NOT NULL PRIMARY KEY")),
            &format!("INSERT INTO zz_exptab.zz_k {rows}"),
            &format!("CREATE TABLE zz_exptab.zz_n {}", cols.replace("{key}", " NULL")),
            &format!("INSERT INTO zz_exptab.zz_n {rows}"),
            "CREATE VIEW zz_exptab.zz_v AS SELECT * FROM zz_exptab.zz_k WHERE id % 3 = 0",
            // Numbered by the table, with a column the server computes and texts with line breaks.
            "CREATE TABLE zz_exptab.zz_i (id int IDENTITY(5, 5) PRIMARY KEY, v nvarchar(max), n AS (id * 2))",
            "INSERT INTO zz_exptab.zz_i (v) VALUES (N'it''s'), (N'a\\' + CHAR(13) + CHAR(10) + N'b'), (NULL), (N'')",
        ],
    )
    .await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let dir = std::env::temp_dir().join(format!("datarig-tui-mssql-tables-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tables = [("zz_k", Kind::Table), ("zz_n", Kind::Table), ("zz_v", Kind::View)];
    for (format, name) in [(ExportFormat::Csv, "csv"), (ExportFormat::Parquet, "parquet")] {
        let out = dir.join(format!("job-{name}"));
        let req = TablesRequest {
            profile: id,
            database: None,
            schema: "zz_exptab".into(),
            tables: tables.iter().map(|(n, k)| (n.to_string(), k.clone())).collect(),
            format,
            csv: Default::default(),
            target: TablesTarget::Folder(out.clone()),
            replace: Default::default(),
            // The view is agreed to (the question the explorer asks).
            confirmed: true,
        };
        app.start_tables_export(req).unwrap();
        pump(&mut app, &mut rx, 90, |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
        let job = app.tables_export().unwrap();
        let states: Vec<&TableState> = job.tables.iter().map(|t| &t.state).collect();
        assert!(states.iter().all(|t| matches!(t, TableState::Done { .. })), "{states:?}");
        assert_eq!(job.tables.iter().map(|t| t.keyset).collect::<Vec<_>>(), [Some(true), Some(false), Some(false)]);
        for (table, _) in &tables {
            let job_file = std::fs::read(out.join(format!("{table}.{name}"))).unwrap();
            let t = datarig_tui::app::tabs::TableRef { schema: "zz_exptab".into(), name: table.to_string() };
            app.tab_mut().doc.table = Some(t.clone());
            app.run(vec![t.query(datarig_core::sql::dialect::Dialect::Mssql)]);
            pump(&mut app, &mut rx, 30, idle).await;
            let path = dir.join(format!("tab-{table}.{name}"));
            let req = app.export_request(&format!("{name} all {}", path.display())).unwrap();
            app.start_export(req);
            let tab = app.tab().id;
            pump(&mut app, &mut rx, 60, |a| !a.exporting(tab)).await;
            let tab_file = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}: {:?}", app.tab().status));
            assert!(job_file == tab_file, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    let csv = std::fs::read_to_string(dir.join("job-csv").join("zz_k.csv")).unwrap();
    assert_eq!(csv.lines().count(), 1_201);
    let parquet = std::fs::read(dir.join("job-parquet").join("zz_k.parquet")).unwrap();
    let f = datarig_export_formats::parquet::read::file(&parquet).unwrap();
    use datarig_export_formats::parquet::read::Field;
    let first = &f.rows[0];
    assert_eq!(f.rows.len(), 1_200);
    assert_eq!(first[3], Field::Str("2026-01-01 00:01:00.1234567".into()));
    assert_eq!(first[5], Field::Long(86_399_999_999_900));
    assert_eq!(first[6], Field::Str("9999-12-31 23:59:59.9999999+14:00".into()));
    // As SQL: the file of the explorer is the tab's, and once it ran the table has its rows again.
    let sql = datarig_core::sql::dialect::Dialect::Mssql;
    let own = [("zz_k", Kind::Table), ("zz_i", Kind::Table)];
    let keyless = [("zz_k", Kind::Table), ("zz_i", Kind::Table), ("zz_n", Kind::Table)];
    for (format, name, tables) in
        [(ExportFormat::SqlInsert, "insert", &keyless[..]), (ExportFormat::SqlUpdate, "update", &own[..])]
    {
        let out = dir.join(format!("job-{name}"));
        let req = TablesRequest {
            profile: id,
            database: None,
            schema: "zz_exptab".into(),
            tables: tables.iter().map(|(n, k)| (n.to_string(), k.clone())).collect(),
            format,
            csv: Default::default(),
            target: TablesTarget::Folder(out.clone()),
            replace: Default::default(),
            confirmed: false,
        };
        app.start_tables_export(req).unwrap();
        pump(&mut app, &mut rx, 90, |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
        let job = app.tables_export().unwrap();
        let states: Vec<&TableState> = job.tables.iter().map(|t| &t.state).collect();
        assert!(states.iter().all(|t| matches!(t, TableState::Done { .. })), "{states:?}");
        for (table, _) in tables {
            let job_file = std::fs::read_to_string(out.join(format!("{table}.sql"))).unwrap();
            let t = datarig_tui::app::tabs::TableRef { schema: "zz_exptab".into(), name: table.to_string() };
            app.tab_mut().doc.table = Some(t.clone());
            app.run(vec![t.query(sql)]);
            pump(&mut app, &mut rx, 30, idle).await;
            let path = dir.join(format!("tab-{table}-{name}.sql"));
            let req = app.export_request(&format!("{name} all {}", path.display())).unwrap();
            app.start_export(req);
            let tab = app.tab().id;
            pump(&mut app, &mut rx, 60, |a| !a.exporting(tab)).await;
            assert_eq!(std::fs::read_to_string(&path).unwrap(), job_file, "{table} as {name}");
            // The rows it had, and then none of them, or every one with another text.
            let change = match format {
                ExportFormat::SqlInsert => format!("DELETE FROM zz_exptab.{table}"),
                _ => format!("UPDATE zz_exptab.{table} SET v = N'other'"),
            };
            let differ = format!(
                "IF EXISTS (SELECT * FROM zz_exptab.{table} EXCEPT SELECT * FROM zz_exptab.zz_was) \
                 OR (SELECT COUNT(*) FROM zz_exptab.{table}) <> (SELECT COUNT(*) FROM zz_exptab.zz_was) \
                 THROW 50000, 'other rows', 1"
            );
            // The server takes the numbers of an identity column only when it is told to, for one table at a time.
            let switch = |on: &str| job_file.contains(&format!("SET IDENTITY_INSERT [zz_exptab].[zz_i] {on};\n"));
            let numbered = format == ExportFormat::SqlInsert && *table == "zz_i";
            assert_eq!([switch("ON"), switch("OFF")], [numbered; 2], "{table} as {name}");
            // A copy goes among other statements: it has neither, and says what the server needs.
            if format == ExportFormat::SqlInsert {
                command(&mut app, "copy insert all");
                let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
                assert!(copied.starts_with("INSERT INTO ") && !copied.contains("IDENTITY_INSERT"), "{copied}");
                let said = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
                assert_eq!(
                    said.contains("run SET IDENTITY_INSERT [zz_exptab].[zz_i] ON;"),
                    numbered,
                    "{table}: {said}"
                );
            }
            setup(
                &url,
                &[
                    "DROP TABLE IF EXISTS zz_exptab.zz_was",
                    &format!("SELECT * INTO zz_exptab.zz_was FROM zz_exptab.{table}"),
                    &change,
                    &job_file,
                    &differ,
                ],
            )
            .await;
        }
    }
    app.dispatch(datarig_tui::app::action::Action::Quit);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Parquet column's type comes from the precision its column declares, not from its first
/// values: `time`, `datetime2` and `datetimeoffset` columns that hold only NULL in their first
/// 3,000 rows export the 7-digit values after them whole, and those of fewer digits are the
/// types they always were. In a schema `zz_expnull` of `shop`, dropped when the test ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_time_after_leading_nulls_exports_to_parquet_by_its_declared_precision() {
    use datarig_export_formats::parquet::read::{self, Field};
    let Some(url) = url("a_time_after_leading_nulls_exports_to_parquet_by_its_declared_precision") else { return };
    let _schema = SCHEMA.write().await;
    let drop_all = "DROP TABLE IF EXISTS zz_expnull.t; \
                    IF SCHEMA_ID(N'zz_expnull') IS NOT NULL EXEC (N'DROP SCHEMA zz_expnull')";
    let _undo = Undo(url.clone(), vec![drop_all.to_string()]);
    setup(
        &url,
        &[
            drop_all,
            "CREATE SCHEMA zz_expnull",
            "CREATE TABLE zz_expnull.t (id int PRIMARY KEY, t7 time, d7 datetime2, o7 datetimeoffset, \
             t3 time(3), d6 datetime2(6), o0 datetimeoffset(0), never datetime2)",
            "INSERT INTO zz_expnull.t (id) SELECT TOP 3000 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) \
             FROM sys.all_objects a CROSS JOIN sys.all_objects b",
            "INSERT INTO zz_expnull.t VALUES (3001, '23:59:59.9999999', '9999-12-31 23:59:59.9999999', \
             '2026-01-02 03:04:05.1234567+09:00', '12:00:00.500', '2026-01-02 03:04:05.123456', \
             '2026-01-02 03:04:05+09:00', NULL)",
        ],
    )
    .await;
    let (mut app, mut rx) = app_with(ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    });
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    app.run(vec!["SELECT * FROM zz_expnull.t ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    let path = std::env::temp_dir().join(format!("datarig-tui-mssql-nulls-{}.parquet", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let req = app.export_request(&format!("parquet all {}", path.display())).unwrap();
    app.start_export(req);
    let tab = app.tab().id;
    pump(&mut app, &mut rx, 60, |a| !a.exporting(tab)).await;
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}: {}", tab_status(&app)));
    let _ = std::fs::remove_file(&path);
    let f = read::file(&bytes).unwrap();
    assert_eq!(f.rows.len(), 3_001, "{}", tab_status(&app));
    assert!(f.rows[2_999][1..].iter().all(|v| *v == Field::Null));
    // Microseconds since 1970 of 2026-01-02 03:04:05.
    let at = 1_767_323_045_000_000;
    let hours = 3_600_000_000;
    assert_eq!(
        f.rows[3_000][1..],
        [
            Field::Long(86_399_999_999_900),
            Field::Str("9999-12-31 23:59:59.9999999".into()),
            Field::Str("2026-01-02 03:04:05.1234567+09:00".into()),
            Field::TimeMicros(43_200_500_000),
            Field::TimestampMicros(at + 123_456),
            Field::TimestampMicros(at - 9 * hours),
            Field::Null,
        ]
    );
    let types: Vec<String> = f.columns.iter().map(|c| format!("{:?} {:?}", c.physical, c.logical)).collect();
    assert_eq!(types[7], types[2], "a column that is all NULL has the type its precision gives");
    app.dispatch(datarig_tui::app::action::Action::Quit);
}

/// A console moves to another database of the server: the picker lists the databases the login
/// may open, the other database's schemas come from a metadata session of its own, the tab's
/// statements run there, and a `USE` typed in the editor is refused without moving the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_console_works_in_the_database_picked_and_a_typed_use_is_refused() {
    use datarig_tui::app::quick::QuickRow;
    let Some(url) = url("a_console_works_in_the_database_picked_and_a_typed_use_is_refused") else { return };
    let _schema = SCHEMA.read().await;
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
    let pick = |app: &mut App, row: &QuickRow| {
        let q = app.overlays.quick_mut().expect("the picker");
        q.selected = q.items.iter().position(|r| r == row).unwrap_or_else(|| panic!("{row:?} in {:?}", q.items));
    };
    let row = |a: &App, r: &QuickRow| a.overlays.quick().is_some_and(|q| q.items.contains(r));
    for c in [' ', 'c', 'd'] {
        key(&mut app, KeyCode::Char(c));
    }
    let theirs = QuickRow::Database(id, "datarig".into());
    pump(&mut app, &mut rx, 30, |a| row(a, &theirs)).await;
    assert!(!row(&app, &QuickRow::Database(id, "model".into())), "a database the login may not open is not listed");
    // Its schemas, from a session of its own.
    pick(&mut app, &theirs);
    key(&mut app, KeyCode::Right);
    pump(&mut app, &mut rx, 30, |a| row(a, &QuickRow::Schema(id, "datarig".into(), "dbo".into()))).await;
    pick(&mut app, &theirs);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.tab().context.database.as_deref(), Some("datarig"));
    app.run(vec!["SELECT DB_NAME()".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("datarig"));
    let (database, schemas) = app.tab().exec.context.clone().expect("the session said where it works");
    assert_eq!((database.as_str(), schemas), ("datarig", vec!["dbo".to_string()]));

    // A typed `USE`: refused, nothing sent, the session still in its database.
    app.run(vec!["USE master".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    let status = tab_status(&app);
    assert!(status.contains("USE would move this session"), "{status}");
    app.run(vec!["SELECT DB_NAME()".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("datarig"));
    // The explorer's metadata session still works in the profile's own database.
    assert_eq!(app.own_database(id), "shop");
}

/// The one value `sql` answers on a setup session (run `id`).
async fn value_of(
    session: &datarig_core::driver::Session,
    rx: &mut UnboundedReceiver<datarig_core::driver::DbEvent>,
    id: u64,
    sql: &str,
) -> Option<String> {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let statements = vec![sql.to_string()];
    session.send(DbCommand::Execute { id, statements, paging: PagingMode::Hold, tx: TxRule::Auto, max_rows: None });
    loop {
        match next_event(rx).await {
            DbEvent::Page { id: i, rows, .. } if i == id => return rows[0][0].clone(),
            DbEvent::Failed { id: i, error, .. } if i == id => panic!("{sql}: {error:?}"),
            _ => {}
        }
    }
}

/// Manual commit through the app on a real server: a plain read opens nothing, a write opens
/// the transaction and keeps it to itself (another session does not see it), the commit key
/// commits it, and the rollback key rolls back the next one.
#[tokio::test(flavor = "multi_thread")]
async fn manual_commit_keeps_a_write_to_itself_until_it_is_committed() {
    use datarig_core::policy::{CommitRule, Policy};
    use datarig_i18n::Msg;
    use datarig_tui::app::action::Action;
    let Some(url) = url("manual_commit_keeps_a_write_to_itself_until_it_is_committed") else { return };
    let _schema = SCHEMA.read().await;
    // A global temporary table: the app's session sees it, and it ends with the setup session.
    let t = format!("##zz_tuimanual_{}", std::process::id());
    let (other, mut orx) = query_session(&url).await;
    execute(
        &other,
        &mut orx,
        1,
        &format!("CREATE TABLE {t} (id int PRIMARY KEY) INSERT INTO {t} VALUES (1), (2), (3)"),
    )
    .await;
    let committed = format!("SELECT COUNT(*) FROM {t} WITH (READPAST, REPEATABLEREAD)");
    let profile = ConnectionConfig {
        name: "it-mssql-manual".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        policy: Some("it-manual".into()),
        ..ConnectionConfig::default()
    };
    let mut cfg = Config { connections: vec![profile], ..Config::default() };
    cfg.policies.insert("it-manual", Policy { commit: CommitRule::Manual, ..Policy::default() });
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;

    app.run(vec![format!("SELECT * FROM {t}")]);
    pump(&mut app, &mut rx, 30, idle).await;
    assert!(!app.tab().exec.user_tx(), "a plain read opens nothing");
    app.run(vec![format!("INSERT INTO {t} VALUES (10), (11)")]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.user_tx()).await;
    let open = app.tab().exec.tx.clone().expect("the open transaction");
    assert_eq!((open.manual, open.changes, open.rows), (true, 1, 2));
    assert_eq!(value_of(&other, &mut orx, 2, &committed).await.as_deref(), Some("3"), "not seen by another session");
    // A `BEGIN TRANSACTION` of the user's inside it: the status bar says the levels.
    app.run(vec!["BEGIN TRANSACTION".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tx_status().is_some_and(|s| s.contains("2 levels (@@TRANCOUNT)")))
        .await;
    app.dispatch(Action::TxCommit);
    pump(&mut app, &mut rx, 30, |a| !a.tab_busy(a.tab().id) && !a.tab().exec.user_tx()).await;
    assert!(matches!(app.status.as_ref().map(|n| &n.msg), Some(Msg::TxCommitted { count: 1, .. })), "{:?}", app.status);
    assert_eq!(value_of(&other, &mut orx, 3, &committed).await.as_deref(), Some("5"));

    app.run(vec![format!("DELETE FROM {t} WHERE id > 1")]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.user_tx()).await;
    app.dispatch(Action::TxRollback);
    pump(&mut app, &mut rx, 30, |a| !a.tab_busy(a.tab().id) && !a.tab().exec.user_tx()).await;
    assert_eq!(value_of(&other, &mut orx, 4, &committed).await.as_deref(), Some("5"), "rolled back");
    other.close();
}

/// A statement that ends the open transaction and begins another, and returns rows: its first page may come before the
/// news of it. Neither number counts the statement itself among the changes before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_with_rows_that_begins_again_is_no_change_before_it() {
    let Some(url) = url("a_batch_with_rows_that_begins_again_is_no_change_before_it") else { return };
    let _schema = SCHEMA.read().await;
    let t = format!("##zz_tuiagain_{}", std::process::id());
    let (other, mut orx) = query_session(&url).await;
    execute(&other, &mut orx, 1, &format!("CREATE TABLE {t} (id int)")).await;
    let profile = ConnectionConfig {
        name: "it-mssql-again".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let cfg = Config { connections: vec![profile], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    let again = format!("COMMIT; BEGIN TRANSACTION; INSERT INTO {t} VALUES (3);");
    for body in [
        again.clone(),
        format!("{again} SELECT 1 AS a"),
        format!("SELECT 1 AS a; {again}"),
        format!("SELECT 1 AS a; {again} SELECT 2 AS b"),
    ] {
        let sql = format!("EXEC('{body}')");
        for sql in
            ["BEGIN TRANSACTION", &format!("INSERT INTO {t} VALUES (1)"), &format!("INSERT INTO {t} VALUES (2)"), &sql]
        {
            app.run(vec![sql.to_string()]);
            // Asked about first, as any code the text does not show.
            if app.overlays.run_confirm().is_some() {
                key(&mut app, KeyCode::Char('y'));
            }
            pump(&mut app, &mut rx, 30, idle).await;
        }
        pump(&mut app, &mut rx, 30, |a| a.tab().exec.user_tx() && a.tab().exec.tx.as_ref().is_some_and(|x| x.part))
            .await;
        let said: Vec<String> = app.tab().exec.run.notes.iter().map(|n| app.i18n.msg(&n.msg).to_string()).collect();
        assert!(said.iter().any(|s| s.contains("committed the 2 changes before it")), "{body}: {said:?}");
        let bar = app.tx_status().unwrap_or_default();
        assert!(bar.contains("1 statement") && bar.contains("changes not counted"), "{body}: {bar}");
        app.run(vec!["ROLLBACK TRANSACTION".into()]);
        pump(&mut app, &mut rx, 30, |a| idle(a) && !a.tab().exec.user_tx()).await;
    }
    other.close();
}

/// A column made under `ANSI_PADDING OFF` drops the spaces and the zero bytes at the end of a value: what
/// it would store is said at the cell. One that is `NOT NULL`, or of a type the setting does nothing to,
/// takes the value (#1097). Makes tables `dbo.zz_unpadded_<n>` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_a_column_without_padding_would_cut_is_said_at_the_cell() {
    use stored_live::case;
    let Some(url) = url("a_value_a_column_without_padding_would_cut_is_said_at_the_cell") else { return };
    let _schema = SCHEMA.write().await;
    let cases = [
        case("varchar(5)", "ab  ", None),
        case("varchar(5)", "  ", None),
        case("varchar(5)", " ab", Some(" ab")),
        case("varchar(5)", " ", Some(" ")),
        case("char(5)", "ab   ", None),
        case("char(5)", "ab", Some("ab")),
        case("char(5) NOT NULL", "ab   ", Some("ab   ")),
        case("char(5) NOT NULL", "ab", Some("ab   ")),
        case("varchar(max)", "ab  ", Some("ab  ")),
        case("text", "ab  ", Some("ab  ")),
        case("nvarchar(5)", "ab  ", Some("ab  ")),
        case("nchar(5)", "ab   ", Some("ab   ")),
        case("varbinary(4)", "0x41000000", None),
        case("varbinary(4)", "0x0000", None),
        case("varbinary(4)", "0x0041", Some("0x0041")),
        case("varbinary(4)", "0x00", Some("0x00")),
        case("binary(4)", "0x42000000", None),
        case("binary(4)", "0x42", Some("0x42")),
        case("binary(4) NOT NULL", "0x42000000", Some("0x42000000")),
        case("binary(4) NOT NULL", "0x42", None),
        case("varbinary(max)", "0x4100", Some("0x4100")),
        case("image", "0x4100", Some("0x4100")),
        stored_live::long("nvarchar(max)"),
        stored_live::long_without_key("nvarchar(max)"),
    ];
    let prefix = "dbo.zz_unpadded_";
    let drops: Vec<String> =
        (0..cases.len()).map(|n| format!("DROP TABLE IF EXISTS {}", stored_live::table(prefix, n))).collect();
    let start = |c: &stored_live::Case| match c.ty.as_str() {
        "char(5) NOT NULL" => "'x'",
        "binary(4) NOT NULL" => "0x01",
        _ => "NULL",
    };
    let create =
        stored_live::create(prefix, &cases, start).into_iter().map(|sql| format!("SET ANSI_PADDING OFF; {sql}"));
    let create: Vec<String> = create.collect();
    let all: Vec<&str> = drops.iter().chain(&create).map(String::as_str).collect();
    setup(&url, &all).await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let wrong = stored_live::wrong(&mut app, &mut rx, prefix, &cases).await;
    drop(app);
    setup(&url, &drops.iter().map(String::as_str).collect::<Vec<_>>()).await;
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// A value SQL Server would store as another one is said at the cell, and one it stores as typed is
/// taken, in a row and in a new one: `money` keeps four digits after the point, `datetime` steps
/// of 1/300 s, `smalldatetime` minutes, a `char(n)` text padded to its length, a `binary(n)` bytes
/// filled up to it, a `uniqueidentifier` nothing after its digits, and a type of the
/// user's what the type it is over does (#791). Makes tables `dbo.zz_kept_<n>` and types
/// `dbo.zz_kept_…` and drops them (in `dbo`, which the tree test keeps folded).
#[tokio::test(flavor = "multi_thread")]
async fn a_value_the_server_would_change_is_said_at_the_cell() {
    use stored_live::case;
    let Some(url) = url("a_value_the_server_would_change_is_said_at_the_cell") else { return };
    let _schema = SCHEMA.write().await;
    let cases = [
        case("money", "1.23456", None),
        case("money", "-1.23456", None),
        case("money", "1.2345", Some("1.2345")),
        case("money", "1.23450", Some("1.2345")),
        case("money", "922337203685477.5807", Some("922337203685477.5807")),
        case("smallmoney", "1.23456", None),
        case("smallmoney", "214748.3647", Some("214748.3647")),
        case("datetime", "2026-01-02 03:04:05.001", None),
        case("datetime", "2026-01-02 03:04:05.1234567", None),
        case("datetime", "2026-01-02 03:04:05.999", None),
        case("datetime", "2026-01-02 03:04:05.003", Some("2026-01-02 03:04:05.003")),
        case("datetime", "2026-01-02 03:04:05.997", Some("2026-01-02 03:04:05.997")),
        case("datetime", "2026-01-02 03:04:05.12", Some("2026-01-02 03:04:05.120")),
        case("datetime", "2026-01-02 03:04:05", Some("2026-01-02 03:04:05.000")),
        case("smalldatetime", "2026-01-02 03:04:05", None),
        case("smalldatetime", "2026-01-02 03:04:45", None),
        case("smalldatetime", "2026-01-02 03:04:00", Some("2026-01-02 03:04:00")),
        case("char(5)", "ab   ", Some("ab   ")),
        case("char(5)", "ab", Some("ab   ")),
        case("nchar(5)", "ab   ", Some("ab   ")),
        case("nchar(5)", "ab ", None),
        // Filled up with zeros, and cut after the last digit.
        case("binary(4)", "0x01", None),
        case("binary(4)", "0x01000000", Some("0x01000000")),
        case("varbinary(4)", "0x01", Some("0x01")),
        // Too small for a `float`: it was 0.
        case("float", "5e-324", None),
        case("float", "-2.2250738585072e-308", None),
        case("float", "2.2250738585072014e-308", Some("2.2250738585072014e-308")),
        case("float", "0", Some("0")),
        // Read with its exponent it was the double next to it.
        case("float", "6.811786198285142e16", Some("6.811786198285142e16")),
        case("float", "-6.811786198285142e+16", Some("-6.811786198285142e16")),
        // What the grid shows of a `real` goes back in.
        case("real", "1e-7", Some("1.0000000116860974e-7")),
        case("real", "1.0000000116860974e-7", Some("1.0000000116860974e-7")),
        case("real", "3.4028234663852886e38", Some("3.4028234663852886e38")),
        case("real", "0.1", Some("0.1")),
        // The server takes an offset only with its minutes.
        case("datetimeoffset(0)", "2026-01-02 03:04:05+09", Some("2026-01-02 03:04:05+09:00")),
        case("datetimeoffset(0)", "2026-01-02 03:04:05-03:30", Some("2026-01-02 03:04:05-03:30")),
        case("uniqueidentifier", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11x", None),
        case("uniqueidentifier", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11", Some("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11")),
        // Braces around it are another spelling of the same value.
        case(
            "uniqueidentifier",
            "{A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11}",
            Some("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11"),
        ),
        case("uniqueidentifier", "{A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11}x", None),
        case("dbo.zz_kept_fixed", "0x01", None),
        case("dbo.zz_kept_fixed", "0x01000000", Some("0x01000000")),
        case("dbo.zz_kept_guid", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11x", None),
        // A type of the user's is checked as the type it is over.
        case("dbo.zz_kept_whole", "32768", None),
        case("dbo.zz_kept_whole", "32767", Some("32767")),
        case("dbo.zz_kept_price", "1.239", None),
        case("dbo.zz_kept_price", "123456.12", None),
        case("dbo.zz_kept_price", "1234.50", Some("1234.50")),
        case("dbo.zz_kept_moment", "2026-01-02 03:04:05.1234", None),
        case("dbo.zz_kept_moment", "2026-01-02 03:04:05.123", Some("2026-01-02 03:04:05.123")),
        case("dbo.zz_kept_money", "1.23456", None),
        case("dbo.zz_kept_money", "1.2345", Some("1.2345")),
        case("dbo.zz_kept_single", "0.123456789", None),
    ];
    let types = [
        ("zz_kept_whole", "smallint"),
        ("zz_kept_price", "decimal(6,2)"),
        ("zz_kept_moment", "datetime2(3)"),
        ("zz_kept_money", "money"),
        ("zz_kept_single", "real"),
        ("zz_kept_fixed", "binary(4)"),
        ("zz_kept_guid", "uniqueidentifier"),
    ];
    let prefix = "dbo.zz_kept_";
    let mut drops: Vec<String> =
        (0..cases.len()).map(|n| format!("DROP TABLE IF EXISTS {}", stored_live::table(prefix, n))).collect();
    drops.extend(types.map(|(name, _)| format!("DROP TYPE IF EXISTS dbo.{name}")));
    let mut create: Vec<String> = types.map(|(name, over)| format!("CREATE TYPE dbo.{name} FROM {over}")).into();
    create.extend(stored_live::create(prefix, &cases, |_| "NULL"));
    let all: Vec<&str> = drops.iter().chain(&create).map(String::as_str).collect();
    setup(&url, &all).await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let wrong = stored_live::wrong(&mut app, &mut rx, prefix, &cases).await;
    drop(app);
    setup(&url, &drops.iter().map(String::as_str).collect::<Vec<_>>()).await;
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Drops databases `.1` through admin URL `.0` when it goes out of scope, on a thread and a
/// runtime of its own (the test's may be unwinding), warning on stderr when it cannot.
struct DropDatabases(String, Vec<String>);

impl Drop for DropDatabases {
    fn drop(&mut self) {
        let (admin, dbs) = (self.0.clone(), self.1.clone());
        let done = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
            let drops: Vec<String> = dbs
                .iter()
                .map(|db| {
                    format!(
                        "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK \
                         IMMEDIATE; DROP DATABASE [{db}] END"
                    )
                })
                .collect();
            rt.block_on(setup(&admin, &drops.iter().map(String::as_str).collect::<Vec<_>>()));
        })
        .join();
        if done.is_err() {
            let _ = writeln!(std::io::stderr(), "warning: {:?} were not dropped", self.1);
        }
    }
}

/// A column name typed in another case than the table's, in the order (`:orderby`) and in a
/// condition: taken for the column in a database that ignores case, as its server does, and
/// refused as unknown in one that does not, nothing sent. The profile works in a third database, so
/// each tab follows its own. Makes databases `zz_it_ci_<pid>` and `zz_it_bin_<pid>`
/// (`DATARIG_TEST_MSSQL_ADMIN_URL`) and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_typed_column_name_follows_the_case_rule_of_the_tabs_database() {
    let test = "a_typed_column_name_follows_the_case_rule_of_the_tabs_database";
    if url(test).is_none() {
        return;
    }
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED {test}: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    let pid = std::process::id();
    let (ci, bin) = (format!("zz_it_ci_{pid}"), format!("zz_it_bin_{pid}"));
    let _drop = DropDatabases(admin.clone(), vec![ci.clone(), bin.clone()]);
    for (db, collation) in [(&ci, "Latin1_General_CI_AS"), (&bin, "Latin1_General_BIN2")] {
        setup(&admin, &[&format!("CREATE DATABASE [{db}] COLLATE {collation}")]).await;
        let table = "CREATE TABLE dbo.zz_case ([Id] int NOT NULL PRIMARY KEY, [Offset] int NOT NULL)";
        setup(&in_database(&admin, db), &[table, "INSERT INTO dbo.zz_case VALUES (1, 30), (2, 10), (3, 20)"]).await;
    }
    let dir = std::env::temp_dir().join(format!("datarig-it-case-{pid}"));
    let ids = |app: &App| held_column(app, 0).into_iter().flatten().collect::<Vec<_>>().join(" ");
    for (db, ignores) in [(&ci, true), (&bin, false)] {
        let (mut app, mut rx) = table_app_in(&admin, Some(db), "zz_case", &dir);
        app.dispatch(datarig_tui::app::action::Action::RunStatement);
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_column(a, 0).len() == 3).await;
        for typed in ["offset", "[OFFSET]"] {
            let ran = app.tab().exec.query_id;
            command(&mut app, &format!("orderby {typed}"));
            if ignores {
                pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.query_id != ran).await;
                assert_eq!(ids(&app), "2 3 1", "{db}: {typed}: {}", tab_status(&app));
                let sent = app.tab().exec.run.statements.last().map(|s| s.sql.clone()).unwrap_or_default();
                assert!(sent.contains("ORDER BY [Offset] ASC"), "{db}: as the table names it: {sent}");
                command(&mut app, "orderby");
                pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.query_id > ran + 1).await;
            } else {
                assert_eq!(app.tab().exec.query_id, ran, "{db}: {typed}: nothing sent");
                let said = screen(&mut app, 200, 30);
                assert!(said.contains("no column"), "{db}: {typed}: {said}");
            }
        }
        // A condition the server took is read back as one on the column: its value is ticked.
        if ignores {
            let ran = app.tab().exec.query_id;
            command(&mut app, "where offset = 10");
            pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.query_id != ran).await;
            assert_eq!(ids(&app), "2", "{db}: {}", tab_status(&app));
            let g = &mut app.tab_mut().grid;
            (g.row, g.col, g.anchor) = (0, 1, None);
            app.focus = datarig_tui::app::Focus::Results;
            key(&mut app, KeyCode::Char('f'));
            let dialog = screen(&mut app, 160, 40);
            assert!(dialog.contains("[x] 10"), "{db}: the value is ticked at its column: {dialog}");
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A batch of a run of several that fails after it showed rows is the one said to have failed, not
/// the one after it, which does not run.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_that_fails_after_its_first_rows_is_the_one_named() {
    use datarig_tui::app::runlog::StatementOutcome;
    let Some(url) = url("a_batch_that_fails_after_its_first_rows_is_the_one_named") else { return };
    let _schema = SCHEMA.read().await;
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    let fails = "SELECT 1 / (5000 - n) AS q FROM (SELECT TOP (9000) ROW_NUMBER() OVER (ORDER BY (SELECT 1)) AS n \
                 FROM sys.all_columns a CROSS JOIN sys.all_columns b) t";
    app.run(vec![fails.into(), "SELECT 2".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    let run: Vec<_> = app.tab().exec.run.statements.iter().map(|s| s.outcome.clone()).collect();
    let said = tab_status(&app);
    assert!(matches!(&run[0], StatementOutcome::Failed(_)), "{run:?} / {said}");
    assert_eq!(run[1], StatementOutcome::NotRun, "{said}");
    assert!(said.contains("SELECT 1 / (5000 - n)"), "{said}");
    assert_eq!(app.tab().result_tabs(), [datarig_tui::app::tabs::ResultKey::first(0)], "its rows stay");
}

/// A statement whose result is more than the result keeps runs to its end all the same: what a
/// procedure, or a batch, does after its rows is done, and the result says that it was cut. Makes
/// `dbo.zz_past_done` and `dbo.zz_past` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_past_the_store_limit_runs_to_its_end() {
    use datarig_tui::app::paging::Paging;
    let Some(url) = url("a_statement_past_the_store_limit_runs_to_its_end") else { return };
    let _schema = SCHEMA.write().await;
    let drops = ["DROP PROCEDURE IF EXISTS dbo.zz_past", "DROP TABLE IF EXISTS dbo.zz_past_done"];
    let body = "SELECT TOP (30000) REPLICATE('x', 2000) AS pad \
                FROM sys.all_columns a CROSS JOIN sys.all_columns b; INSERT INTO dbo.zz_past_done VALUES (1); \
                SELECT TOP (3000) REPLICATE('y', 2000) AS pad FROM sys.all_columns a CROSS JOIN sys.all_columns b";
    let make = ["CREATE TABLE dbo.zz_past_done (n int)", &format!("CREATE PROCEDURE dbo.zz_past AS {body}")];
    setup(&url, &[&drops[..], &make[..]].concat()).await;
    let state = std::env::temp_dir().join(format!("datarig-it-past-{}", std::process::id()));
    let mut wrong = Vec::new();
    for sql in ["EXEC dbo.zz_past", body] {
        let profile = ConnectionConfig {
            name: "it-mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url.clone()),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        };
        // A result keeps some 100 KB, in a file past 1,000 rows.
        let spill_limit = datarig_core::policy::SpillLimit(Some(100_000));
        let cfg = Config { connections: vec![profile], result_window_rows: 1_000, spill_limit, ..Config::default() };
        let mut app = App::new(&cfg, None, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
        app.set_paths(datarig_core::paths::Paths { data: None, state: Some(state.clone()) });
        app.whats_new_paused = true;
        let (tx, mut rx) = unbounded_channel();
        app.start(tx, Startup::Normal);
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
        app.run(vec![sql.into()]);
        if app.overlays.run_confirm().is_some() {
            key(&mut app, KeyCode::Char('y'));
        }
        pump(&mut app, &mut rx, 60, |a| idle(a) && !matches!(a.tab().results, datarig_tui::app::Results::Empty)).await;
        let (paging, kept) = (app.tab().exec.paging, held_column(&app, 0).len());
        // Its second result set is cut too, and Messages says so.
        let said: Vec<String> = app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string()).collect();
        if said.iter().filter(|s| s.starts_with("Result 1.2: only its first")).count() != 1 {
            wrong.push(format!("{sql}: Messages says {said:?}"));
        }
        app.run(vec!["SELECT COUNT(*) FROM dbo.zz_past_done".into()]);
        pump(&mut app, &mut rx, 60, |a| idle(a) && held_column(a, 0).len() == 1).await;
        let done = held_column(&app, 0);
        setup(&url, &["DELETE FROM dbo.zz_past_done"]).await;
        if done != [Some("1".to_string())] || paging != Paging::Stopped || !(500..30_000).contains(&kept) {
            wrong.push(format!("{sql}: the INSERT ran {done:?} times, {paging:?}, {kept} rows kept"));
        }
    }
    setup(&url, &drops).await;
    let _ = std::fs::remove_dir_all(&state);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a file holds is in the table afterwards as it is (#362): every value the import's checks take
/// for a column of each type, put in alone and among others, and what an export wrote. Makes tables
/// and types `dbo.zz_import_<pid>_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn the_values_an_import_takes_are_stored_as_they_are() {
    let Some(url) = url("the_values_an_import_takes_are_stored_as_they_are") else { return };
    let _schema = SCHEMA.write().await;
    let cfg = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    // Another run of the tests on the same server has tables of its own.
    let p = format!("zz_import_{}_", std::process::id());
    let tables = format!(
        "DECLARE @sql nvarchar(max) = N''; SELECT @sql += N'DROP TABLE dbo.' + QUOTENAME(name) + N';' \
         FROM sys.tables WHERE schema_id = SCHEMA_ID(N'dbo') AND name LIKE N'{}%'; EXEC (@sql)",
        p.replace('_', "[_]")
    );
    let (code, price) = (format!("dbo.{p}code"), format!("dbo.{p}price"));
    let _undo =
        Undo(url.clone(), vec![tables, format!("DROP TYPE IF EXISTS {code}"), format!("DROP TYPE IF EXISTS {price}")]);
    let made = [format!("CREATE TYPE {code} FROM nvarchar(3)"), format!("CREATE TYPE {price} FROM decimal(6,2)")];
    setup(&url, &made.each_ref().map(String::as_str)).await;
    let server = || import_live::Server {
        driver: &datarig_driver_mssql::MssqlDriver,
        cfg: cfg.clone(),
        format: datarig_core::driver::EditFormat::Mssql,
        d: datarig_core::sql::dialect::Dialect::Mssql,
        schema: "dbo",
        single_is_shown_short: false,
        start: &[],
    };
    let mut live = import_live::Live::open(server()).await;
    let types = [
        "tinyint",
        "smallint",
        "int",
        "bigint",
        "bit",
        "decimal(5,2)",
        "decimal(38,10)",
        "numeric(38,0)",
        "money",
        "smallmoney",
        "real",
        "float",
        "float(24)",
        "date",
        "time",
        "time(0)",
        "datetime",
        "smalldatetime",
        "datetime2",
        "datetime2(3)",
        "datetimeoffset",
        "datetimeoffset(0)",
        "char(3)",
        "varchar(3)",
        "varchar(max)",
        "nchar(3)",
        "nvarchar(3)",
        "nvarchar(max)",
        "text",
        "ntext",
        "sysname NULL",
        "binary(3)",
        "varbinary(3)",
        "varbinary(max)",
        "image",
        "uniqueidentifier",
        code.as_str(),
        price.as_str(),
    ];
    let mut wrong = live.taken_values_are_kept(&format!("{p}t"), &types, &|_, _| false).await;
    wrong.extend(live.kept_beside_any_other(&format!("{p}b"), &types).await);
    for ty in [
        "varchar(20) COLLATE SQL_Latin1_General_CP1_CI_AS",
        "varchar(20) COLLATE SQL_Latin1_General_CP1_CS_AS",
        "varchar(20) COLLATE Latin1_General_CI_AI",
        "varchar(20) COLLATE Korean_Wansung_CI_AS",
        "varchar(20) COLLATE Latin1_General_100_CI_AS_SC_UTF8",
        "varchar(20) COLLATE Latin1_General_100_BIN2",
        "varchar(20)",
        "nvarchar(20) COLLATE SQL_Latin1_General_CP1_CI_AS",
        "nvarchar(20) COLLATE Japanese_CI_AS",
    ] {
        wrong.extend(live.a_key_finds_what_its_index_does(&format!("{p}alike"), ty, import_live::ALIKE).await);
    }
    let cases: [(&str, &[&str]); 12] = [
        ("decimal(38,10)", &["1234567890123456789012345678", "0.0000000001", "-1.5", "NULL"]),
        ("money", &["922337203685477.5807", "-922337203685477.5808", "1.5"]),
        ("real", &["0.1", "3.4028235e38", "1e-45", "16777216"]),
        ("float", &["0.1", "1.7976931348623157e308", "5e-324", "0.30000000000000004", "123456789.123456789"]),
        ("bit", &["1", "0", "NULL"]),
        ("datetime", &["'2026-01-02T03:04:05.997'", "'1753-01-01T00:00:00'"]),
        ("datetime2", &["'2026-01-02T03:04:05.1234567'"]),
        ("datetimeoffset", &["'2026-01-02T03:04:05.1234567+09:00'", "'0001-01-01T00:00:00-14:00'"]),
        ("char(5)", &["'ab'", "''", "'abcde'"]),
        ("nvarchar(max)", &["REPLICATE(CAST(N'\u{d55c}' AS nvarchar(max)), 9000)", "N''"]),
        ("varbinary(max)", &["0x", "CAST(REPLICATE(CAST('x' AS varchar(max)), 9000) AS varbinary(max))"]),
        ("uniqueidentifier", &["NEWID()"]),
    ];
    wrong.extend(live.exported_values_come_back(&p, &cases, None).await);
    drop(live);
    // Columns that are not padded: made in a session with the setting off.
    let mut live = import_live::Live::open(import_live::Server { start: &["SET ANSI_PADDING OFF"], ..server() }).await;
    let types = [
        "varchar(3)",
        "char(3)",
        "char(3) NOT NULL",
        "varchar(max)",
        "text",
        "nchar(3)",
        "varbinary(3)",
        "binary(3)",
        "image",
    ];
    wrong.extend(live.taken_values_are_kept(&format!("{p}u"), &types, &|_, _| false).await);
    drop(live);
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Every double an edit, a copy, a filter or an import writes is the one the server reads: random ones of
/// the whole range, and of the part where the server misreads one with an exponent. Nothing is stored.
#[tokio::test(flavor = "multi_thread")]
async fn a_number_is_read_as_the_double_it_is() {
    let Some(url) = url("a_number_is_read_as_the_double_it_is") else { return };
    let im = imports(&url);
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut wrong = Vec::new();
    for round in 0..12 {
        let mut rows = Vec::new();
        while rows.len() < 1000 {
            // Its exponent, from 2^52 to 2^90 in every other round.
            let exponent = if round % 2 == 0 { 1 + next() % 2046 } else { 1023 + 52 + next() % 38 };
            let n = f64::from_bits((next() & 0x800f_ffff_ffff_ffff) | (exponent << 52));
            let value = datarig_core::export::sql_value(
                datarig_core::sql::dialect::Dialect::Mssql,
                datarig_core::export::Kind::Number,
                Some(&format!("{n:e}")),
            );
            rows.push(format!("('{n:e}', CAST({value} AS float), 0x{:016X})", n.to_bits()));
        }
        let sql = format!("SELECT v FROM (VALUES {}) t (v, n, b) WHERE CONVERT(binary(8), n) <> b", rows.join(", "));
        wrong.extend(im.sql(&sql).await);
    }
    assert!(wrong.is_empty(), "{} wrong: {:?}", wrong.len(), &wrong[..wrong.len().min(5)]);
}

/// The imports of the tests, in schema `dbo` of `shop`.
fn imports(url: &str) -> import_live::run::Imports<'static> {
    let server = import_live::Server {
        driver: &datarig_driver_mssql::MssqlDriver,
        cfg: ConnectionConfig {
            name: "it-mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url.into()),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        },
        format: datarig_core::driver::EditFormat::Mssql,
        d: datarig_core::sql::dialect::Dialect::Mssql,
        schema: "dbo",
        single_is_shown_short: false,
        start: &[],
    };
    import_live::run::Imports { server, startup: Vec::new() }
}

/// Runs `test`, and drops the tables `dbo.<p>…` it made and what their partitions need, also when it
/// fails.
async fn dropped_after(url: &str, p: &str, test: impl Future<Output = ()>) {
    use futures::FutureExt;
    let ended = std::panic::AssertUnwindSafe(test).catch_unwind().await;
    let like = p.replace('_', "[_]");
    let tables = format!(
        "DECLARE @sql nvarchar(max) = N''; SELECT @sql += N'DROP TABLE dbo.' + QUOTENAME(name) + N';' \
         FROM sys.tables WHERE schema_id = SCHEMA_ID(N'dbo') AND name LIKE N'{like}%'; EXEC (@sql)"
    );
    // A table is not dropped while a foreign key refers to it.
    let keys = format!(
        "DECLARE @sql nvarchar(max) = N''; SELECT @sql += N'ALTER TABLE dbo.' + QUOTENAME(OBJECT_NAME(parent_object_id)) \
         + N' DROP CONSTRAINT ' + QUOTENAME(name) + N';' FROM sys.foreign_keys \
         WHERE schema_id = SCHEMA_ID(N'dbo') AND OBJECT_NAME(parent_object_id) LIKE N'{like}%'; EXEC (@sql)"
    );
    let part = |view: &str, what: &str, name: &str| {
        format!("IF EXISTS (SELECT 1 FROM sys.{view} WHERE name = N'{p}{name}') DROP PARTITION {what} {p}{name}")
    };
    let (scheme, function) = (part("partition_schemes", "SCHEME", "ps"), part("partition_functions", "FUNCTION", "pf"));
    let own = format!("DROP FUNCTION IF EXISTS dbo.{p}own, dbo.{p}reads; DROP SEQUENCE IF EXISTS dbo.{p}seq");
    setup(url, &[&keys, &tables, &scheme, &function, &format!("DROP DEFAULT IF EXISTS dbo.{p}df"), &own]).await;
    if let Err(why) = ended {
        std::panic::resume_unwind(why);
    }
}

/// The connection cut under a statement that writes, once the server committed it and before its
/// answer came: the row is there, and the app says that it is not known. With the administrator's
/// login (`DATARIG_TEST_MSSQL_ADMIN_URL`), which may see the server's sessions, it also shows the
/// query that says whether the lost one is still there. Makes tables `dbo.zz_lost_<pid>_…`.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_whose_answer_is_lost_is_not_known() {
    let Some(url) = url("a_write_whose_answer_is_lost_is_not_known") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_lost_{}_", std::process::id());
    let admin = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty());
    let test = async {
        for (t, login, sees) in [("t", Some(url.clone()), false), ("a", admin.map(|a| in_database(&a, "shop")), true)] {
            let Some(login) = login else { continue };
            setup(&url, &[&format!("CREATE TABLE dbo.{p}{t} (x int)")]).await;
            let line = import_live::run::Proxy::to(lost_live::address(&login)).await;
            let (mut app, mut rx) = app_with(ConnectionConfig {
                name: "it-mssql".into(),
                driver: "sqlserver".into(),
                dsn: Some(lost_live::through(&login, &line)),
                sslmode: "require".into(),
                ..ConnectionConfig::default()
            });
            let id = first(&app);
            key(&mut app, KeyCode::Enter);
            pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
            let written = async || {
                let rows =
                    format!("SELECT CAST(COUNT(*) AS varchar(9)) FROM dbo.{p}{t} WITH (READPAST, REPEATABLEREAD)");
                first_value(&url, &rows).await == Ok(Some("1".into()))
            };
            let sql = format!("WAITFOR DELAY '00:00:01.500'; INSERT INTO dbo.{p}{t} VALUES (1)");
            let there = lost_live::under_a_write(&mut app, &mut rx, &line, &sql, (true, false), written).await;
            assert_eq!(there.is_some(), sees, "{there:?}");
            let Some(there) = there else { continue };
            let start = Instant::now();
            while first_value(&login, &there).await != Ok(Some("0".into())) {
                assert!(start.elapsed() < Duration::from_secs(20), "it is still there: {there}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    dropped_after(&url, &p, test).await;
}

/// A run that committed the open transaction is stopped, and the line says nothing any more: the server may be undoing
/// changes, and the user does not wait for it. What is said then goes by the events the driver really sends, and the row
/// is there. Makes table `dbo.zz_given_<pid>_t` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_that_had_committed_is_not_said_to_be_rolled_back() {
    let Some(url) = url("a_stopped_run_that_had_committed_is_not_said_to_be_rolled_back") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_given_{}_", std::process::id());
    let test = async {
        setup(&url, &[&format!("CREATE TABLE dbo.{p}t (x int)")]).await;
        let line = import_live::run::Proxy::to(lost_live::address(&url)).await;
        let (mut app, mut rx) = app_with(ConnectionConfig {
            name: "it-mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(lost_live::through(&url, &line)),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        });
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
        app.run(vec![format!("BEGIN TRANSACTION; INSERT INTO dbo.{p}t VALUES (1)")]);
        pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.user_tx()).await;
        app.run(vec!["EXEC('COMMIT; WAITFOR DELAY \'\'00:03:00\'\'')".to_string()]);
        if app.overlays.run_confirm().is_some() {
            key(&mut app, KeyCode::Char('y'));
        }
        let rows = format!("SELECT CAST(COUNT(*) AS varchar(9)) FROM dbo.{p}t WITH (READPAST)");
        let start = Instant::now();
        while first_value(&url, &rows).await != Ok(Some("1".into())) {
            assert!(start.elapsed() < Duration::from_secs(20), "never committed");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(app.tab().exec.running.is_some() && app.tab().exec.user_tx());
        line.hang(true);
        ctrl(&mut app, 'c');
        pump(&mut app, &mut rx, 20, |a| a.tab().exec.running.is_some_and(|r| r.undoing.is_some())).await;
        ctrl(&mut app, 'c');
        let asked = app.overlays.confirm().map(|c| app.i18n.msg(&c.text).to_string()).expect("it asks");
        assert!(asked.contains("may have committed") && !asked.contains("rolls the open"), "{asked}");
        key(&mut app, KeyCode::Char('y'));
        assert!(app.tab().exec.running.is_none() && app.tab().exec.session.is_none());
        let notes = app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string());
        let said = notes.chain([tab_status(&app)]).collect::<Vec<_>>().join("\n");
        assert!(tab_status(&app).starts_with("Not known if the transaction was committed or rolled back"), "{said}");
        assert!(!said.contains("what was not committed"), "{said}");
        // Nor by the run that connects again.
        line.cut();
        line.new_ones_pass();
    };
    dropped_after(&url, &p, test).await;
}

/// An import puts every row into the table or none (#362), whatever stops it. Makes tables
/// `dbo.zz_all_<pid>_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_puts_in_every_row_or_none() {
    let Some(url) = url("an_import_puts_in_every_row_or_none") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_all_{}_", std::process::id());
    let im = imports(&url);
    let test = async {
        let words = import_live::run::Words {
            begin: "BEGIN TRANSACTION",
            wait_briefly: "SET LOCK_TIMEOUT 300",
            hold: &|t| vec!["BEGIN TRANSACTION".into(), format!("SELECT COUNT(*) FROM {t} WITH (TABLOCKX, HOLDLOCK)")],
            let_go: "ROLLBACK",
            trigger: &|t, g, word| {
                format!(
                    "CREATE TRIGGER dbo.{g} ON {t} AFTER INSERT AS SET NOCOUNT ON; UPDATE {t} SET v = '{word}' WHERE n IN (SELECT n FROM inserted)"
                )
            },
            no_trigger: &|_, g| format!("DROP TRIGGER dbo.{g}"),
            reads: Some((
                |t, f| {
                    format!(
                        "CREATE FUNCTION {f} (@p int) RETURNS int AS BEGIN RETURN (SELECT COUNT(*) FROM {t} WHERE n = @p) END"
                    )
                },
                |f| format!("up IS NULL OR {f}(up) = 1"),
                |f| format!("DROP FUNCTION {f}"),
            )),
            read_only: false,
            server: true,
        };
        import_live::run::all_or_none(&im, &words, &p).await;
        let drop_index = |t: &str, i: &str| format!("DROP INDEX {i} ON {t}");
        import_live::skip::leaves_out_what_is_there(&im, &words, &drop_index, &format!("{p}s_")).await;
        // A row that is not committed is waited for, whatever the session's level.
        let level = datarig_core::driver::SessionStatement {
            sql: "SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED".into(),
            per_transaction: None,
            identity: false,
        };
        let dirty = import_live::run::Imports { startup: vec![level], ..imports(&url) };
        import_live::skip::leaves_out_what_is_there(&dirty, &words, &drop_index, &format!("{p}u_")).await;
        // A function of the user's own may read other rows, whatever calls it.
        let own = format!("dbo.{p}own");
        im.sql(&format!("CREATE FUNCTION {own} (@p int) RETURNS int WITH SCHEMABINDING AS BEGIN RETURN @p END")).await;
        im.sql(&format!("CREATE SEQUENCE dbo.{p}seq AS int")).await;
        for (i, (column, calls)) in [
            ("int CHECK (v > 0 AND LEN(v) < 9)".to_string(), false),
            ("AS (n + 1)".to_string(), false),
            (format!("int DEFAULT NEXT VALUE FOR dbo.{p}seq"), false),
            (format!("int CHECK ({own}(v) > 0)"), true),
            (format!("AS {own}(n) PERSISTED, CHECK (v > 0)"), true),
            (format!("int DEFAULT {own}(1)"), true),
        ]
        .into_iter()
        .enumerate()
        {
            let t = format!("{p}calls{i}");
            im.sql(&format!("CREATE TABLE dbo.{t} (n int NOT NULL PRIMARY KEY, v {column})")).await;
            assert_eq!(im.facts(&t).await.unwrap().beside.checks_call, calls, "{column}");
            im.sql(&format!("DROP TABLE dbo.{t}")).await;
        }
        im.sql(&format!("DROP SEQUENCE dbo.{p}seq")).await;
        im.sql(&format!("DROP FUNCTION {own}")).await;
    };
    dropped_after(&url, &p, test).await;
}

/// The values of a JSON file (#1109). Makes tables `dbo.zz_json_<pid>_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn the_values_of_a_json_file_are_stored_as_they_are() {
    use import_live::json::Want::{Is, Nested, No, Null};
    let Some(url) = url("the_values_of_a_json_file_are_stored_as_they_are") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_json_{}_", std::process::id());
    let im = imports(&url);
    let cases: &[(&str, &[_])] = &[
        (
            "bigint",
            &[
                ("9007199254740993", Is("9007199254740993")),
                ("1.0", Is("1")),
                ("2e3", Is("2000")),
                ("null", Null),
                ("1.5", No),
                ("true", No),
                ("[1]", Nested),
            ],
        ),
        ("bit", &[("true", Is("true")), ("0", Is("false")), ("2", No)]),
        (
            "decimal(30,10)",
            &[
                ("12345678901234567890.0123456789", Is("12345678901234567890.0123456789")),
                ("1.5e3", Is("1500.0000000000")),
                ("1e-11", No),
            ],
        ),
        ("float", &[("0.1", Is("0.1")), ("1e3", Is("1000"))]),
        (
            "nvarchar(20)",
            &[("1.50", Is("1.50")), ("true", Is("true")), ("\"\\ud55c\\n\\\"\"", Is("\u{d55c}\n\"")), ("{}", Nested)],
        ),
        ("varchar(20)", &[("\"caf\\u00e9\"", Is("caf\u{e9}")), ("\"\\ud55c\"", No)]),
        ("datetime2(3)", &[("\"2026-01-02T03:04:05.5\"", Is("2026-01-02 03:04:05.500")), ("20260102", No)]),
        ("varbinary(9)", &[("\"0x41\"", Is("0x41"))]),
    ];
    let test = async {
        import_live::json::values_are_kept(&im, &p, cases).await;
        import_live::json::missing_keys_are_defaults(&im, &p, "datetime2 DEFAULT SYSDATETIME()").await;
        import_live::json::an_export_comes_back(
            &im,
            &p,
            &[
                ("decimal(20,5)", &["1.5", "-12345678901234.5"]),
                ("float", &["0.1", "1e300"]),
                ("bit", &["1", "0"]),
                ("nvarchar(max)", &["N'{\"a\":1}'", "N'null'", "N''"]),
                ("varbinary(9)", &["0x00FF"]),
                ("datetimeoffset", &["'2026-01-02 03:04:05.678 +09:00'"]),
                ("uniqueidentifier", &["'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'"]),
                ("money", &["1.5"]),
            ],
        )
        .await;
    };
    dropped_after(&url, &p, test).await;
}

/// A line that hangs (#1106). Makes tables `dbo.zz_hung_<pid>_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_on_a_line_that_hangs_is_closed() {
    let Some(url) = url("a_connection_on_a_line_that_hangs_is_closed") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_hung_{}_", std::process::id());
    let im = imports(&url);
    let words = import_live::hung::Words {
        begin: "BEGIN TRANSACTION",
        wait_briefly: "SET LOCK_TIMEOUT 1000",
        minute: "WAITFOR DELAY '00:01:00'",
        gives_up: Duration::from_secs(35),
    };
    dropped_after(&url, &p, import_live::hung::is_closed(&im, &words, &p)).await;
}

/// What a table of SQL Server's may do to the rows of an import: a key that leaves some out, a
/// trigger made after the check, identity numbers, partitions. Makes tables `dbo.zz_all_<pid>_…`, a
/// partition function and a scheme, and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_into_a_table_with_rules_of_its_own_puts_in_every_row_or_none() {
    use datarig_core::driver::{DbError, ImportError};
    use import_live::run::{ROWS, rows, text};
    let Some(url) = url("an_import_into_a_table_with_rules_of_its_own_puts_in_every_row_or_none") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_all_{}_", std::process::id());
    let im = imports(&url);
    let test = async {
        let file = rows(ROWS);

        im.new_table(&format!("{p}skips")).await;
        im.sql(&format!("CREATE UNIQUE INDEX u ON dbo.{p}skips (v) WITH (IGNORE_DUP_KEY = ON)")).await;
        // The server leaves the second row out: the check names it before anything is sent.
        assert_eq!(im.keys_of(&format!("{p}skips")).await, ["n", "v"]);
        let mut twice = rows(9);
        twice.push(vec![text(10), text("row 9")]);
        let failure = im.nothing_in(&format!("{p}skips"), im.import(&format!("{p}skips"), &twice).await).await;
        assert_eq!(failure.why, ImportError::Rows { sent: 10, answered: 9 });

        im.new_table(&format!("{p}fires")).await;
        let (plan, statements) = im.ready(&format!("{p}fires"), &file).await;
        im.sql(&format!("CREATE TRIGGER dbo.{p}g ON dbo.{p}fires AFTER INSERT AS ROLLBACK")).await;
        let failure = im.nothing_in(&format!("{p}fires"), im.run(plan, &statements).await).await;
        assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
        im.sql(&format!("DROP TRIGGER dbo.{p}g")).await;
        let (plan, statements) = im.ready(&format!("{p}fires"), &file).await;
        im.sql(&format!("CREATE TRIGGER dbo.{p}g ON dbo.{p}fires AFTER DELETE AS SET NOCOUNT ON")).await;
        let failure = im.nothing_in(&format!("{p}fires"), im.run(plan, &statements).await).await;
        assert_eq!(failure.why, ImportError::TableChanged);

        // A default of the old kind, bound to the column: what the column takes when it is left out.
        im.new_table(&format!("{p}bound")).await;
        im.sql(&format!("CREATE DEFAULT dbo.{p}df AS 'bound'")).await;
        im.sql(&format!("ALTER TABLE dbo.{p}bound ADD w varchar(10) NULL")).await;
        im.sql(&format!("EXEC sp_bindefault 'dbo.{p}df', 'dbo.{p}bound.w'")).await;
        let (plan, statements) = im.ready(&format!("{p}bound"), &file).await;
        let w = im.facts(&format!("{p}bound")).await.unwrap().structure.columns[2].clone();
        assert_eq!((w.default.as_deref(), w.left_out()), (None, Some("'bound'")));
        assert_eq!(im.run(plan.clone(), &statements).await, Ok(ROWS));
        let taken = im.sql(&format!("SELECT DISTINCT w FROM dbo.{p}bound WHERE n > 0")).await;
        assert_eq!(taken, [[text("bound")]]);
        im.sql(&format!("DELETE FROM dbo.{p}bound WHERE n > 0")).await;
        im.sql(&format!("EXEC sp_unbindefault 'dbo.{p}bound.w'")).await;
        im.sql(&format!("DROP DEFAULT dbo.{p}df")).await;
        let failure = im.nothing_in(&format!("{p}bound"), im.run(plan, &statements).await).await;
        assert_eq!(failure.why, ImportError::TableChanged);

        // A statement goes in only while the transaction is there: alone, it does nothing.
        im.new_table(&format!("{p}guard")).await;
        im.sql(&format!("IF @@TRANCOUNT = 1 INSERT INTO dbo.{p}guard (n, v) VALUES (1, 'alone')")).await;
        assert_eq!(im.rows_in(&format!("{p}guard")).await, 1);

        // The numbers of the file go into an identity column. After an import that failed, and after
        // one that went well, the table numbers its rows itself again: after the highest number either
        // had sent, which a rollback does not take back.
        im.sql(&format!("CREATE TABLE dbo.{p}ids (n int IDENTITY PRIMARY KEY, v varchar(40))")).await;
        im.sql(&format!("INSERT INTO dbo.{p}ids (v) VALUES ('before')")).await;
        let failure = im.nothing_in(&format!("{p}ids"), im.import(&format!("{p}ids"), &file).await).await;
        assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "the key 1 is there: {failure:?}");
        assert_eq!(im.import(&format!("{p}ids"), &[vec![text(70), text("a")]]).await, Ok(1));
        im.sql(&format!("INSERT INTO dbo.{p}ids (v) VALUES ('after')")).await;
        let ids = im.sql(&format!("SELECT n FROM dbo.{p}ids ORDER BY n")).await;
        assert_eq!(ids, [[text(1)], [text(70)], [text(101)]]);

        im.sql(&format!("CREATE PARTITION FUNCTION {p}pf (int) AS RANGE RIGHT FOR VALUES (2000)")).await;
        im.sql(&format!("CREATE PARTITION SCHEME {p}ps AS PARTITION {p}pf ALL TO ([PRIMARY])")).await;
        im.sql(&format!("CREATE TABLE dbo.{p}parts (n int PRIMARY KEY, v varchar(40)) ON {p}ps (n)")).await;
        im.sql(&format!("INSERT INTO dbo.{p}parts VALUES (2400, 'before')")).await;
        let failure = im.nothing_in(&format!("{p}parts"), im.import(&format!("{p}parts"), &file).await).await;
        assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "the key 2,400 is there: {failure:?}");
        assert_eq!(im.import(&format!("{p}parts"), &rows(2_399)).await, Ok(2_399));
        assert_eq!(im.rows_in(&format!("{p}parts")).await, 2_400);
    };
    dropped_after(&url, &p, test).await;
}

/// A file goes through the import's dialog into a table, and the export of the table writes the file
/// again, byte for byte (#362). Makes table `dbo.zz_all_<pid>_round`.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_comes_back_from_a_table_as_it_was() {
    let Some(url) = url("a_file_comes_back_from_a_table_as_it_was") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_all_{}_", std::process::id());
    let (im, name) = (imports(&url), format!("{p}round"));
    dropped_after(&url, &p, import_live::round::a_file_comes_back(&im, &name, "nvarchar(60)", "decimal(12,2)")).await;
    let json = format!("{name}j");
    dropped_after(&url, &p, import_live::round::a_json_file_comes_back(&im, &json, "nvarchar(60)", "decimal(12,2)"))
        .await;
}

/// A backslash right before a line end is stored as it is, wherever the app writes a text into SQL: an
/// import, Copy as SQL (`INSERT`, `UPDATE`, `IN`), the SQL export, a change in the grid and the key that finds
/// its row. The server reads the two in a string as a line that goes on, and dropped them. The texts are made
/// of bytes and compared by them. Makes tables `dbo.zz_ends_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_backslash_before_a_line_end_is_stored_as_it_is() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    use datarig_tui::app::{Focus, Results};
    let Some(url) = url("a_backslash_before_a_line_end_is_stored_as_it_is") else { return };
    let _schema = SCHEMA.write().await;
    let mut texts: Vec<String> =
        ["a\\\nb", "a\\\r\nb", "a\\\rb", "\\\n", "\\\r\n", "\\\r", "\\\\\n\\\n", "\\'\\\n'", "\\"]
            .map(String::from)
            .into();
    // The same on every run.
    let mut seed = 7u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) as usize % n
    };
    for _ in 0..300 {
        let n = 1 + next(12);
        texts.push((0..n).map(|_| ["\\", "\\", "\n", "\r", "\r\n", "'", "a", " ", "\u{e9}"][next(9)]).collect());
    }
    let hex = |t: &str| t.encode_utf16().flat_map(u16::to_le_bytes).map(|b| format!("{b:02X}")).collect::<String>();
    const TABLES: [&str; 6] =
        ["zz_ends_from", "zz_ends_insert", "zz_ends_update", "zz_ends_file", "zz_ends_import", "zz_ends_grid"];
    let drops: Vec<String> = TABLES.iter().map(|t| format!("DROP TABLE IF EXISTS dbo.{t}")).collect();
    let _undo = Undo(url.clone(), drops.clone());
    let columns = "id int NOT NULL PRIMARY KEY, n nvarchar(100), c varchar(100), m nvarchar(max)";
    let mut batches = drops;
    batches.extend(TABLES[..5].iter().map(|t| format!("CREATE TABLE dbo.{t} ({columns})")));
    let row = |(i, t): (usize, &String)| {
        let text = format!("CAST(0x{} AS nvarchar(100))", hex(t));
        format!("({i}, {text}, {text}, {text})")
    };
    let rows: Vec<String> = texts.iter().enumerate().map(row).collect();
    batches.push(format!("INSERT INTO dbo.zz_ends_from VALUES {}", rows.join(", ")));
    batches.push("INSERT INTO dbo.zz_ends_update SELECT id, N'', '', N'' FROM dbo.zz_ends_from".into());
    batches.push("CREATE TABLE dbo.zz_ends_grid (k nvarchar(100) NOT NULL PRIMARY KEY, v nvarchar(100))".into());
    let row_key = "\\\nkey\\\r\n";
    batches.push(format!("INSERT INTO dbo.zz_ends_grid VALUES (CAST(0x{} AS nvarchar(100)), N'')", hex(row_key)));
    setup(&url, &batches.iter().map(String::as_str).collect::<Vec<_>>()).await;
    // How many rows of `table` are not those of `zz_ends_from`, byte for byte.
    let other = |table: &str| {
        let same = ["n", "c", "m"].map(|c| format!("CAST(t.{c} AS varbinary(max)) = CAST(f.{c} AS varbinary(max))"));
        format!(
            "SELECT COUNT(*) FROM dbo.zz_ends_from f LEFT JOIN dbo.{table} t ON t.id = f.id AND {} WHERE t.id IS NULL",
            same.join(" AND ")
        )
    };

    let im = imports(&url);
    let file: Vec<Vec<Option<String>>> = (0..)
        .zip(&texts)
        .map(|(i, t): (usize, &String)| vec![Some(i.to_string()), Some(t.clone()), Some(t.clone()), Some(t.clone())])
        .collect();
    assert_eq!(im.import("zz_ends_import", &file).await.map_err(|e| format!("{e:?}")), Ok(texts.len() as u64));

    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    self::key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let shows = |a: &App, table: &str| {
        idle(a) && matches!(a.tab().results, Results::Rows(_)) && a.tab().shown_sql().contains(table)
    };
    app.run(vec!["SELECT * FROM dbo.zz_ends_from ORDER BY id".into()]);
    pump(&mut app, &mut rx, 30, |a| shows(a, "zz_ends_from")).await;
    let path = std::env::temp_dir().join(format!("datarig-it-ends-{}.sql", std::process::id()));
    let _ = std::fs::remove_file(&path);
    command(&mut app, &format!("export insert all {}", path.display()));
    pump(&mut app, &mut rx, 30, |a| !a.exporting(a.tab().id)).await;
    let mut written =
        vec![("zz_ends_file", std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}: {}", tab_status(&app))))];
    let _ = std::fs::remove_file(&path);
    for (table, what) in [("zz_ends_insert", "copy insert all"), ("zz_ends_update", "copy update all")] {
        command(&mut app, what);
        written.push((table, kept.0.lock().unwrap().last().cloned().unwrap_or_default()));
    }
    for (table, sql) in &written {
        setup(&url, &[&sql.replace("[zz_ends_from]", &format!("[{table}]"))]).await;
    }
    for table in &TABLES[1..5] {
        assert_eq!(
            first_value(&url, &other(table)).await,
            Ok(Some("0".into())),
            "rows of {table} that are not the same"
        );
    }
    app.run(vec!["SELECT n FROM dbo.zz_ends_from".into()]);
    pump(&mut app, &mut rx, 30, |a| shows(a, "SELECT n")).await;
    command(&mut app, "copy in all");
    let list = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
    let found = first_value(&url, &format!("SELECT COUNT(*) FROM dbo.zz_ends_from WHERE n IN {list}")).await;
    assert_eq!(found, Ok(Some(texts.len().to_string())), "found by the IN list");

    // In the grid: a cell of the row whose key has them too.
    app.run(vec!["SELECT * FROM dbo.zz_ends_grid".into()]);
    pump(&mut app, &mut rx, 30, |a| shows(a, "zz_ends_grid")).await;
    app.focus = Focus::Results;
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (0, 1, None);
    let pending = |a: &App| matches!(&a.tab().results, Results::Rows(rs) if !rs.edit.batch.is_empty());
    let value = "one\\\ntwo\\\r\nthree\\";
    app.handle_event(Event::Paste(format!("\"{value}\"")));
    pump(&mut app, &mut rx, 15, pending).await;
    app.dispatch(Action::Edit(EditAction::Apply));
    pump(&mut app, &mut rx, 15, |a| a.ask.is_some()).await;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    term.draw(|f| datarig_tui::screens::draw(f, &mut app)).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    self::key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 15, |a| idle(a) && !pending(a)).await;
    let stored =
        first_value(&url, "SELECT CONVERT(varchar(max), CAST(v AS varbinary(max)), 2) FROM dbo.zz_ends_grid").await;
    assert_eq!(stored, Ok(Some(hex(value))), "{}", tab_status(&app));
}

/// The same in long texts: above 4,000 characters the server reads a backslash and a carriage return alone in
/// another way than below. Makes tables `dbo.zz_long_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_backslash_before_a_line_end_is_stored_as_it_is_in_a_long_text() {
    let Some(url) = url("a_backslash_before_a_line_end_is_stored_as_it_is_in_a_long_text") else { return };
    let _schema = SCHEMA.write().await;
    let mut texts = Vec::new();
    for end in ["\\\n", "\\\r\n", "\\\r", "\\\\\r\\\n"] {
        for n in [3_996, 3_997, 3_998, 3_999, 4_000, 4_001, 4_010, 8_001] {
            let pad = "x".repeat(n);
            texts.extend([
                format!("{pad}{end}"),
                format!("{end}{pad}"),
                format!("{}{end}y", "\u{1f600}".repeat(n / 2)),
            ]);
        }
        texts.push(format!("{end}line ").repeat(10_000));
    }
    let drops = ["DROP TABLE IF EXISTS dbo.zz_long_want, dbo.zz_long_import".to_string()];
    let _undo = Undo(url.clone(), drops.to_vec());
    let mut batches = drops.to_vec();
    batches.extend(
        ["want", "import"].map(|t| format!("CREATE TABLE dbo.zz_long_{t} (id int PRIMARY KEY, m nvarchar(max))")),
    );
    let bytes = |t: &str| t.encode_utf16().flat_map(u16::to_le_bytes).map(|b| format!("{b:02X}")).collect::<String>();
    let insert = |(i, t): (usize, &String)| {
        format!("INSERT INTO dbo.zz_long_want VALUES ({i}, CAST(0x{} AS nvarchar(max)))", bytes(t))
    };
    batches.extend(texts.iter().enumerate().map(insert));
    setup(&url, &batches.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let file: Vec<_> = texts.iter().enumerate().map(|(i, t)| vec![Some(i.to_string()), Some(t.clone())]).collect();
    let done = imports(&url).import("zz_long_import", &file).await;
    assert_eq!(done.map_err(|e| format!("{e:?}")), Ok(texts.len() as u64));
    let same = "SELECT COUNT(*) FROM dbo.zz_long_want w JOIN dbo.zz_long_import i ON i.id = w.id \
                AND CAST(i.m AS varbinary(max)) = CAST(w.m AS varbinary(max))";
    assert_eq!(first_value(&url, same).await, Ok(Some(texts.len().to_string())));
}

/// A change in the grid reaches the row with a backslash before a line end, and not the row that is the same
/// without the two: found by its values, and by a primary key that is the text. Before, the other row was
/// changed or deleted, and the app said that all was applied. Makes tables `dbo.zz_twin_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_reaches_the_row_with_a_backslash_before_a_line_end_and_no_other() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    use datarig_tui::app::{Focus, Results};
    let Some(url) = url("a_change_reaches_the_row_with_a_backslash_before_a_line_end_and_no_other") else { return };
    let _schema = SCHEMA.write().await;
    let drop_all = "DROP TABLE IF EXISTS dbo.zz_twin_values, dbo.zz_twin_key, dbo.zz_twin_long";
    let _undo = Undo(url.clone(), vec![drop_all.into()]);
    setup(
        &url,
        &[
            drop_all,
            "CREATE TABLE dbo.zz_twin_values (k nvarchar(100), w int)",
            "CREATE TABLE dbo.zz_twin_key (k nvarchar(100) NOT NULL PRIMARY KEY, w int)",
            "CREATE TABLE dbo.zz_twin_long (k nvarchar(max), w int)",
        ],
    )
    .await;
    let short = ["a\\\nb", "a\\\r\nb", "a\\\rb", "\\\\\nb\\\n"].map(String::from);
    let long: Vec<String> = [3_999, 4_001, 4_010]
        .iter()
        .flat_map(|n| ["\\\nb", "\\\rb"].map(|end| format!("{}{end}", "x".repeat(n - 3))))
        .collect();
    let hex = |t: &str| t.encode_utf16().flat_map(u16::to_le_bytes).map(|b| format!("{b:02X}")).collect::<String>();
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let pending = |a: &App| matches!(&a.tab().results, Results::Rows(rs) if !rs.edit.batch.is_empty());
    let mut wrong = Vec::new();
    for (table, texts) in [("zz_twin_values", &short[..]), ("zz_twin_key", &short), ("zz_twin_long", &long)] {
        for (text, what) in texts.iter().flat_map(|t| ["a number", "the text", "deleted"].map(|w| (t, w))) {
            // What the server made of it, and with one backslash more.
            let cut = text.replace("\\\r\n", "").replace("\\\n", "").replace("\\\r", "\r");
            let twins = [cut, text.replace("\\\r", "\r"), text.replace('\\', "\\\\")];
            let twins: std::collections::BTreeSet<&String> = twins.iter().filter(|t| *t != text).collect();
            let row = |t: &str| format!("(CAST(0x{} AS nvarchar(max)), 1)", hex(t));
            let rows: Vec<String> = twins.iter().map(|t| row(t)).chain([row(text)]).collect();
            let fill = format!("INSERT INTO dbo.{table} VALUES {}", rows.join(", "));
            setup(&url, &[&format!("DELETE FROM dbo.{table}"), &fill]).await;
            // That row alone is in the result.
            let sql = format!("SELECT k, w FROM dbo.{table} WHERE CAST(k AS varbinary(max)) = 0x{}", hex(text));
            app.run(vec![sql.clone()]);
            pump(&mut app, &mut rx, 30, |a| {
                idle(a)
                    && a.tab().shown_sql() == sql
                    && matches!(&a.tab().results, Results::Rows(rs) if rs.rows.len() == 1)
            })
            .await;
            app.focus = Focus::Results;
            let g = &mut app.tab_mut().grid;
            (g.row, g.col, g.anchor) = (0, usize::from(what == "a number"), None);
            match what {
                "a number" => app.handle_event(Event::Paste("7".into())),
                "the text" => app.handle_event(Event::Paste("new".into())),
                _ => app.dispatch(Action::Edit(EditAction::DeleteRow)),
            }
            pump(&mut app, &mut rx, 15, pending).await;
            app.dispatch(Action::Edit(EditAction::Apply));
            pump(&mut app, &mut rx, 15, |a| a.ask.is_some()).await;
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
            term.draw(|f| datarig_tui::screens::draw(f, &mut app)).unwrap();
            tokio::time::sleep(Duration::from_millis(600)).await;
            key(&mut app, KeyCode::Char('y'));
            pump(&mut app, &mut rx, 15, idle).await;
            // Every row as its bytes and its number, by the bytes.
            let read = format!(
                "SELECT STRING_AGG(r, ' ') WITHIN GROUP (ORDER BY r) FROM (SELECT CONVERT(varchar(max), \
                 CAST(k AS varbinary(max)), 2) + '=' + CAST(w AS varchar(10)) AS r FROM dbo.{table}) t"
            );
            let mut want: Vec<String> = twins.iter().map(|t| format!("{}=1", hex(t))).collect();
            want.extend(match what {
                "a number" => Some(format!("{}=7", hex(text))),
                "the text" => Some(format!("{}=1", hex("new"))),
                _ => None,
            });
            want.sort();
            let got = first_value(&url, &read).await.unwrap_or_default().unwrap_or_default();
            if got.split(' ').collect::<std::collections::BTreeSet<_>>() != want.iter().map(String::as_str).collect() {
                let end = &text[text.len() - 4..];
                wrong.push(format!(
                    "{table}, {what} of a text of {} that ends in {end:?}: {}",
                    text.len(),
                    tab_status(&app)
                ));
            }
            if pending(&app) {
                app.dispatch(Action::Edit(EditAction::Discard));
                term.draw(|f| datarig_tui::screens::draw(f, &mut app)).unwrap();
                tokio::time::sleep(Duration::from_millis(600)).await;
                key(&mut app, KeyCode::Char('y'));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Which keys of a table the check of a file looks at: what goes in is not refused before.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_compares_the_keys_that_hold_for_every_row() {
    let Some(url) = url("an_import_compares_the_keys_that_hold_for_every_row") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_all_{}_", std::process::id());
    let im = imports(&url);
    let test = async {
        let t = format!("dbo.{p}twice");
        im.sql(&format!(
            "CREATE TABLE {t} (a int PRIMARY KEY, b int UNIQUE, c int, d nvarchar(20), e int, UNIQUE (c, d))"
        ))
        .await;
        im.sql(&format!("CREATE UNIQUE INDEX part ON {t} (c) WHERE c > 0")).await;
        im.sql(&format!("CREATE UNIQUE INDEX idle ON {t} (e)")).await;
        assert_eq!(im.keys_of(&format!("{p}twice")).await, ["a", "b", "c,d", "e"]);
        im.sql(&format!("ALTER INDEX idle ON {t} DISABLE")).await;
        assert_eq!(im.keys_of(&format!("{p}twice")).await, ["a", "b", "c,d"]);
    };
    dropped_after(&url, &p, test).await;
}

/// The values of one statement are each stored as the file has them, however each is written: the server gives a column
/// of a list of rows one type, that of a number of fewer digits too. Makes tables `dbo.zz_mix_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_keeps_numbers_that_are_written_in_several_ways() {
    use import_live::run::text;
    let Some(url) = url("an_import_keeps_numbers_that_are_written_in_several_ways") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_mix_{}_", std::process::id());
    let test = async {
        let im = imports(&url);
        let mut wrong = Vec::new();
        for (i, (ty, values)) in [
            ("decimal(10,2)", vec!["1.5", ".55", "+0.25", "5.", "-.75", "-0", "100"]),
            ("decimal(10,2)", vec!["1.5", "+0.25"]),
            ("decimal(10,2)", vec!["7", "+0.75", "+12.34"]),
            ("money", vec!["2.5", "+0.1234"]),
            ("decimal(38,20)", vec!["123456789012345678.12345678901234567891", "1e2", "1.5e3"]),
            ("decimal(38,20)", vec!["123456789012345678", "0.1234567890123456789100000000", "0000001.5"]),
            ("money", vec!["922337203685477.5807", "1e2", "0.12340000000000000000000000000000000000"]),
            ("decimal(38,20)", vec!["1.5", "+123456789012345678"]),
            ("decimal(38,20)", vec!["0.33333333333333333333", "1.5", "+.12345678901234567891", "123456789012345678"]),
            ("money", vec!["1.5", ".5555", "+0.1234", "922337203685477.5807"]),
            ("float", vec!["0.1", "1.7976931348623157e308", ".30000000000000004", "123456789.12345678", "1"]),
            ("real", vec!["0.1", ".3", "16777216", "1e-45"]),
            ("bigint", vec!["9223372036854775807", "+1", "-0", "007"]),
            ("bigint", vec!["7", "+9223372036854775807"]),
            ("float", vec!["0.1234567890123457", "10000000000000000000000000"]),
            ("float", vec!["1", "+0.5"]),
            ("float", vec!["-0", "0.5"]),
            ("real", vec!["1", "+0.5"]),
            ("smallmoney", vec!["2.5", "+0.1234"]),
            ("datetime2", vec!["2026-01-02", "2026-01-02 03:04:05.1234567", "2026-01-02T03:04:05"]),
            ("datetime", vec!["2026-01-02", "2026-01-02 03:04:05.123"]),
            ("smalldatetime", vec!["2026-01-02", "2026-01-02 03:04:00"]),
            ("datetimeoffset", vec!["2026-01-02 03:04:05+09:00", "2026-01-02T03:04:05.1234567Z"]),
            ("time", vec!["03:04", "03:04:05.1234567"]),
            ("bit", vec!["1", "false", "t"]),
            ("varbinary(9)", vec!["0x41", "0x", "0x414243"]),
            ("varchar(20)", vec!["1.5", "+0.25", "a", "\u{e9}"]),
        ]
        .into_iter()
        .enumerate()
        {
            let of = |v: &str| vec![vec![text(1), text(v)]];
            let name = format!("{p}{i}");
            im.sql(&format!("CREATE TABLE dbo.{name} (n int, v {ty})")).await;
            // What each is alone, and which the checks take.
            let (mut alone, mut rows) = (Vec::new(), Vec::new());
            for v in &values {
                if im.same_key(&name, &[of(v).remove(0), of(v).remove(0)], 1).await.is_none() {
                    println!("{ty} {v:?}: not taken");
                    continue;
                }
                im.sql(&format!("DELETE FROM dbo.{name}")).await;
                assert_eq!(im.import(&name, &of(v)).await, Ok(1), "{ty} {v:?}");
                alone.push(im.sql(&format!("SELECT v FROM dbo.{name}")).await[0][0].clone());
                rows.push(vec![text(rows.len() + 1), text(v)]);
            }
            im.sql(&format!("DELETE FROM dbo.{name}")).await;
            let got = im.import(&name, &rows).await;
            let together = im.sql(&format!("SELECT v FROM dbo.{name} ORDER BY n")).await;
            let together: Vec<_> = together.into_iter().map(|mut r| r.remove(0)).collect();
            if got != Ok(rows.len() as u64) || together != alone {
                wrong.push(format!("{ty} {values:?}: {got:?}\n  alone {alone:?}\n  together {together:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    };
    dropped_after(&url, &p, test).await;
}

/// A user who may not read the table any more after the check cannot have its keys asked for (#1109). Makes database
/// `zz_it_noread_<pid>` and a login (`DATARIG_TEST_MSSQL_ADMIN_URL`) and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_asks_for_keys_with_the_right_to_read_only() {
    let test = "an_import_asks_for_keys_with_the_right_to_read_only";
    if url(test).is_none() {
        return;
    }
    let Some(admin) = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").ok().filter(|v| !v.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED {test}: DATARIG_TEST_MSSQL_ADMIN_URL is unset");
        return;
    };
    let s = format!("zz_it_noread_{}", std::process::id());
    // The database goes first, and with it the sessions of that login.
    let _login = Undo(admin.clone(), vec![format!("IF SUSER_ID(N'{s}') IS NOT NULL DROP LOGIN {s}")]);
    let _drop = DropDatabases(admin.clone(), vec![s.clone()]);
    let login = format!("CREATE LOGIN {s} WITH PASSWORD = N'Zz-noread-1x', CHECK_POLICY = OFF");
    setup(&admin, &[&format!("CREATE DATABASE [{s}]"), &login]).await;
    let of_admin = in_database(&admin, &s);
    let grant = format!("GRANT SELECT, INSERT ON SCHEMA::dbo TO {s}");
    setup(&of_admin, &[&format!("CREATE USER {s} FOR LOGIN {s}"), &grant]).await;
    let (scheme, _) = of_admin.split_once("//").expect("a scheme");
    let theirs = format!("{scheme}//{s}:Zz-noread-1x@{}", of_admin.rsplit_once('@').unwrap().1);
    let (im, owner) = (imports(&theirs), imports(&of_admin));
    let revoke = format!("REVOKE SELECT ON SCHEMA::dbo FROM {s}");
    import_live::skip::asks_with_the_right_to_read_only(&im, &owner, "t", &revoke).await;
}

/// Whether a row's key is there is said as the key's index says it, for every type that is asked for; and which keys are
/// not asked for. Makes tables `dbo.zz_ask_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_asks_for_a_key_as_its_index_does() {
    use import_live::run::text;
    let Some(url) = url("an_import_asks_for_a_key_as_its_index_does") else { return };
    let _schema = SCHEMA.write().await;
    let p = format!("zz_ask_{}_", std::process::id());
    let test = async {
        let im = imports(&url);
        let types = [
            "tinyint",
            "smallint",
            "int",
            "bigint",
            "bit",
            "decimal(10,2)",
            "numeric(38,20)",
            "money",
            "smallmoney",
            "date",
            "time(3)",
            "datetime2",
            "datetime",
            "smalldatetime",
            "uniqueidentifier",
            "binary(3)",
            "varbinary(20)",
            "varchar(20) COLLATE SQL_Latin1_General_CP1_CI_AS",
            "varchar(20) COLLATE Latin1_General_CI_AI",
            "varchar(20) COLLATE Korean_Wansung_CI_AS",
            "varchar(20) COLLATE Latin1_General_100_CI_AS_SC_UTF8",
            "varchar(20) COLLATE Latin1_General_100_BIN2",
            "char(20) COLLATE SQL_Latin1_General_CP1_CI_AS",
            "nvarchar(20)",
            "nvarchar(20) COLLATE Japanese_CI_AS",
            "nchar(20) COLLATE Turkish_CI_AS",
            "real",
            "float",
            "datetimeoffset",
            "sql_variant",
        ];
        let mut live = import_live::Live::open(imports(&url).server).await;
        let (wrong, not_asked) = live.asking_says_what_the_index_does(&format!("{p}t"), &types).await;
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
        assert_eq!(not_asked, ["real", "float", "datetimeoffset", "sql_variant"]);
        let asked: Vec<&str> = types.iter().copied().filter(|t| !not_asked.iter().any(|n| n == t)).collect();
        import_live::skip::every_key_is_answered(&im, &format!("{p}e"), &asked).await;
        import_live::skip::an_index_that_ignores_duplicates(&im, &format!("{p}dup")).await;

        // Values of one list: none is rounded for the others.
        let d = format!("{p}d");
        im.sql(&format!("CREATE TABLE dbo.{d} (n int, v decimal(38,20) PRIMARY KEY)")).await;
        im.sql(&format!("INSERT INTO dbo.{d} VALUES (1, 0.33333333333333333333), (1, 0.1)")).await;
        let row = |v: &str| vec![text(1), text(v)];
        let three = [row("0.33333333333333333333"), row("123456789012345678"), row("0.10000000000000000001")];
        assert_eq!(im.there(&d, &[1], &three).await, [true, false, false]);
        // `+0.25` is text in the statement: beside `1.5` it would be read as 0.3, which is there.
        let r = format!("{p}r");
        im.sql(&format!("CREATE TABLE dbo.{r} (n int, v decimal(10,2) PRIMARY KEY)")).await;
        im.sql(&format!("INSERT INTO dbo.{r} VALUES (1, 0.30)")).await;
        assert_eq!(im.there(&r, &[1], &[row("+0.25"), row("1.5"), row("+0.3")]).await, [false, false, true]);

        let k = format!("{p}k");
        im.sql(&format!("CREATE TABLE dbo.{k} (a int PRIMARY KEY, b nvarchar(9), c float UNIQUE, UNIQUE (b DESC, a))"))
            .await;
        im.sql(&format!("CREATE UNIQUE INDEX i ON dbo.{k} (b) WHERE a > 0")).await;
        assert_eq!(im.asked_keys(&k, &[0, 1, 2]).await, ["Partial", "Type(2)", "a", "b,a"]);
    };
    dropped_after(&url, &p, test).await;
}

/// Drops what [`text_that_is_not_utf16_is_never_written_as_if_it_were_the_value`] makes.
const DROP_UTF16: &str = "DROP TABLE IF EXISTS dbo.zz_utf16";

/// A value with half of a surrogate pair is shown marked. It is in no copy and no export, and a row it is the
/// key of is not edited by it; a row found otherwise is, and a U+FFFD the server holds is a character
/// as any other. Makes table `dbo.zz_utf16` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn text_that_is_not_utf16_is_never_written_as_if_it_were_the_value() {
    use datarig_tui::app::Results;
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let Some(url) = url("text_that_is_not_utf16_is_never_written_as_if_it_were_the_value") else { return };
    let _schema = SCHEMA.write().await;
    setup(
        &url,
        &[
            DROP_UTF16,
            "CREATE TABLE dbo.zz_utf16 (k nvarchar(10) COLLATE Latin1_General_BIN2 NOT NULL PRIMARY KEY, v nvarchar(10))",
            "INSERT dbo.zz_utf16 VALUES (N'a' + NCHAR(55357), N'broken'), (N'a' + NCHAR(65533), N'held'), (N'z', N'last')",
        ],
    )
    .await;
    let _undo = Undo(url.clone(), vec![DROP_UTF16.into()]);
    let profile = ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.clone()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let (mut app, mut rx) = app_with(profile);
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let told = |a: &App| {
        let flashed = a.transient.as_ref().map(|(n, _)| n.render(&a.i18n).to_string()).unwrap_or_default();
        format!("{} / {flashed}", tab_status(a))
    };
    let pending = |a: &App| match &a.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    };
    const ROWS: &str = "SELECT k, v FROM dbo.zz_utf16 ORDER BY k";
    app.run(vec![ROWS.into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("\u{FFFD}UTF-16:a\u{FFFD}"), "{}", told(&app));
    let reason = "column \u{201c}k\u{201d} has a value that is not valid UTF-16";
    for text in ["copy insert all", "copy csv all", "copy json all"] {
        command(&mut app, text);
        assert!(told(&app).contains(reason), "{text}: {}", told(&app));
        assert!(kept.0.lock().unwrap().is_empty(), "{text}: nothing copied");
    }
    let dir = std::env::temp_dir().join(format!("datarig-utf16-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (text, ext) in [("export fetched", "csv"), ("export fetched", "sql"), ("export", "json")] {
        let path = dir.join(format!("k.{ext}"));
        command(&mut app, &format!("{text} {}", path.display()));
        pump(&mut app, &mut rx, 20, |a| !a.exporting(a.tab().id)).await;
        assert!(told(&app).contains(reason), "{text} {ext}: {}", told(&app));
        assert!(!path.exists(), "{text} {ext}: nothing written");
    }
    let _ = std::fs::remove_dir_all(&dir);
    // Each row's `v` set to NULL and applied: only the row whose key is text is changed.
    app.focus = datarig_tui::app::Focus::Results;
    for (row, changed) in [(0, false), (1, true)] {
        app.run(vec![ROWS.into()]);
        pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
        app.focus = datarig_tui::app::Focus::Results;
        (app.tab_mut().grid.row, app.tab_mut().grid.col) = (row, 1);
        app.dispatch(Action::Edit(EditAction::SetNull));
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while pending(&app) == 0 {
                let ev = rx.recv().await.expect("an event");
                app.on_app_event(ev);
            }
        })
        .await;
        if pending(&app) == 1 {
            app.dispatch(Action::Edit(EditAction::Apply));
            pump(&mut app, &mut rx, 15, |a| a.ask.is_some()).await;
            let _ = screen(&mut app, 120, 30);
            tokio::time::sleep(Duration::from_millis(600)).await;
            key(&mut app, KeyCode::Char('y'));
            let done = |a: &App| pending(a) == 0 || !told(a).contains("Applying") && idle(a) && a.ask.is_none();
            pump(&mut app, &mut rx, 15, done).await;
        }
        assert_eq!(told(&app).contains("Applied 1 change"), changed, "row {row}: {}", told(&app));
        if pending(&app) > 0 {
            app.dispatch(Action::Edit(EditAction::Discard));
            key(&mut app, KeyCode::Char('y'));
        }
    }
    drop(app);
    let (session, mut events) = query_session(&url).await;
    let held = "IF (SELECT COUNT(*) FROM dbo.zz_utf16 WHERE v IS NULL) <> 1 OR NOT EXISTS (SELECT 1 FROM dbo.zz_utf16 \
                WHERE v IS NULL AND UNICODE(SUBSTRING(k, 2, 1)) = 65533) THROW 50000, N'another row was changed', 1";
    execute(&session, &mut events, 1, held).await;
    session.close();
}

/// The Monitor tab on a real server: a tab of this window that holds a transaction open is named
/// with what it ran last, and a login that sees only itself is told the permission it needs.
#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_names_this_windows_own_tab_and_the_permission_a_login_needs() {
    let Some(url) = url("the_monitor_names_this_windows_own_tab_and_the_permission_a_login_needs") else { return };
    let admin = std::env::var("DATARIG_TEST_MSSQL_ADMIN_URL").expect("DATARIG_TEST_MSSQL_ADMIN_URL beside the other");
    let _schema = SCHEMA.read().await;
    let profile = |dsn: String| ConnectionConfig {
        name: "it-mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(dsn),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    };
    let monitor = |a: &App| a.monitor_of(a.tab().id).is_some_and(|m| m.snapshot.is_some());
    let (mut app, mut rx) = app_with(profile(admin));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    app.run(vec!["BEGIN TRAN; SELECT 1 AS zz_last_ran".into()]);
    pump(&mut app, &mut rx, 30, |a| idle(a) && cell(a).is_some()).await;
    command(&mut app, "monitor");
    pump(&mut app, &mut rx, 30, monitor).await;
    key(&mut app, KeyCode::Char('2'));
    let said = "last run in your tab 'console 1': BEGIN TRAN; SELECT 1 AS zz_last_ran";
    let start = Instant::now();
    while !screen(&mut app, 260, 50).contains(said) {
        assert!(start.elapsed() < Duration::from_secs(20), "{}", screen(&mut app, 200, 50));
        // The tab's session is asked which one it is once the monitor reads.
        let _ = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await.map(|ev| {
            app.on_app_event(ev.expect("an event"));
        });
        app.on_tick(Instant::now());
    }
    drop(app);

    let (mut app, mut rx) = app_with(profile(url));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 30, |a| a.conns.is_connected(id)).await;
    command(&mut app, "monitor");
    let refused = |a: &App| {
        use datarig_tui::app::monitor::MonState;
        a.monitor_of(a.tab().id).is_some_and(|m| matches!(&m.state, MonState::Unavailable(_)))
    };
    pump(&mut app, &mut rx, 30, refused).await;
    let text = screen(&mut app, 300, 40);
    assert!(text.contains("it needs VIEW SERVER PERFORMANCE STATE"), "{text}");
}
