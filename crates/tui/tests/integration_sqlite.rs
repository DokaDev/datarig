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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

#[path = "follow_live/mod.rs"]
mod follow_live;
#[path = "import_live/mod.rs"]
mod import_live;
#[path = "order_live/mod.rs"]
mod order_live;
#[path = "stored_live/mod.rs"]
mod stored_live;

/// A scratch folder, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    /// A folder of its own for each call, also for the same `tag`: tests run side by side.
    fn new(tag: &str) -> Self {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let n = MADE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("datarig-tui-sqlite-{}-{n}-{tag}", std::process::id()));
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

/// An app whose environment commits by hand, with a state folder of its own, and profiles
/// `paths` in it.
fn manual_app(state: &std::path::Path, paths: &[&std::path::Path]) -> (App, UnboundedReceiver<AppEvent>) {
    use datarig_core::policy::{CommitRule, Policy};
    let one = |p: &&std::path::Path| ConnectionConfig { policy: Some("it-manual".into()), ..profile(p) };
    let mut cfg = Config { connections: paths.iter().map(one).collect(), ..Config::default() };
    cfg.policies.insert("it-manual", Policy { commit: CommitRule::Manual, ..Policy::default() });
    // Nothing opens over the explorer at launch.
    cfg.prefs.whats_new = datarig_core::config::WhatsNewSetting::Off;
    cfg.prefs.update_check = datarig_core::config::UpdateCheck::Off;
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    app.set_paths(datarig_core::paths::Paths { data: None, state: Some(state.to_path_buf()) });
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    (app, rx)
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

/// A statement about another file or folder is refused before it is asked about or sent, on a
/// profile that may write; what the pragma is set to can still be read.
#[tokio::test]
async fn a_statement_about_another_file_is_never_sent() {
    let dir = Scratch::new("otherfile");
    let (mut app, mut rx) = app_with(profile(&dir.db("CREATE TABLE t(a);")));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    for sql in [
        "PRAGMA temp_store_directory = '/tmp'",
        "PRAGMA data_store_directory('/tmp')",
        "PRAGMA lock_proxy_file = ':auto:'",
        "EXPLAIN PRAGMA temp_store_directory = '/tmp'",
        "ATTACH ':memory:' AS m",
        "DETACH m",
        "VACUUM INTO 'x.db'",
    ] {
        app.status = None;
        app.run(vec!["SELECT 1".into(), sql.into()]);
        let said = format!("{:?}", app.status) + &format!("{:?}", app.transient);
        assert!(said.contains("SafetyOtherFile") && said.contains(&format!("{sql:?}")), "{sql}: {said}");
        assert!(!app.modal_open(), "{sql}: nothing is asked");
        assert!(!app.tab_busy(app.tab().id), "{sql}: nothing was sent");
    }
    app.run(vec!["PRAGMA temp_store_directory".into()]);
    pump(&mut app, &mut rx, 10, idle).await;
    assert!(!format!("{:?}", app.status).contains("Error"), "{:?}", app.status);
}

/// A pragma that would hold for every session of the program, or make Apply fail, is refused with the
/// reason before it is asked about or sent, and can still be read (#1223).
#[tokio::test]
async fn a_pragma_no_session_may_set_is_never_sent() {
    let dir = Scratch::new("limits");
    let (mut app, mut rx) = app_with(profile(&dir.db("CREATE TABLE t(a);")));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    for (sql, why) in [
        ("PRAGMA count_changes = 1", "count_changes: each change would return a row"),
        ("PRAGMA hard_heap_limit = 1000", "hard_heap_limit: SQLite keeps it for the whole program"),
        ("PRAGMA soft_heap_limit(1000)", "soft_heap_limit: SQLite keeps it for the whole program"),
    ] {
        app.status = None;
        app.transient = None;
        app.run(vec!["SELECT 1".into(), sql.into()]);
        let app_says = app.status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
        let said = format!("{app_says} {}", said(&app));
        assert!(said.contains(&format!("Not run: {why}")), "{sql}: {said}");
        assert!(!app.modal_open(), "{sql}: nothing is asked");
        assert!(!app.tab_busy(app.tab().id), "{sql}: nothing was sent");
    }
    app.run(vec!["PRAGMA hard_heap_limit".into()]);
    pump(&mut app, &mut rx, 10, idle).await;
    assert!(matches!(app.tab().results, datarig_tui::app::Results::Rows(_)), "{}", said(&app));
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

/// Another file takes the place of the open one (#1173): a write is refused with the path, and what
/// SQLite left beside it is named in Messages, as the profile disconnects and as datarig quits.
#[cfg(unix)]
#[tokio::test]
async fn a_replaced_file_is_said_with_what_stays_beside_it() {
    for quits in [false, true] {
        let dir = Scratch::new("replaced");
        let path = dir.db("PRAGMA journal_mode = WAL; CREATE TABLE t(a);");
        let (mut app, mut rx) = app_with(profile(&path));
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
        app.run(vec!["INSERT INTO t VALUES (1)".into()]);
        pump(&mut app, &mut rx, 10, |a| a.tab().exec.session.is_some() && idle(a)).await;
        let new = dir.0.join("new.db");
        rusqlite::Connection::open(&new).unwrap().execute_batch("CREATE TABLE t(a)").unwrap();
        std::fs::rename(&new, &path).unwrap();
        app.run(vec!["INSERT INTO t VALUES (2)".into()]);
        // What is left is said after the answer.
        let left = |a: &App| {
            a.tab().exec.run.notes.iter().any(|n| matches!(&n.msg, datarig_i18n::Msg::DbFileLeftReplaced { .. }))
        };
        pump(&mut app, &mut rx, 10, |a| idle(a) && left(a)).await;
        assert!(said(&app).contains(&format!("another file is at {} now", path.display())), "{}", said(&app));
        let name = path.file_name().unwrap().to_str().unwrap();
        let named = format!("Open the new file with no program yet: {name}-wal, {name}-shm beside");
        if quits {
            app.quit_on_signal();
            let deadline = Instant::now() + Duration::from_secs(5);
            while datarig_core::held::is_open(&path) {
                assert!(Instant::now() < deadline, "the sessions close");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let words = datarig_tui::app::file_gone::parting_words(&app.i18n);
            assert!(words.iter().filter(|w| w.contains(&named)).count() == 1, "{words:?}");
        } else {
            command(&mut app, "disconnect");
            assert!(said(&app).contains(&named), "{}", said(&app));
            let notes = &app.tab().exec.run.notes;
            let left = notes.iter().filter(|n| matches!(n.msg, datarig_i18n::Msg::DbFileLeftReplaced { .. }));
            assert_eq!(left.count(), 1, "said once");
            // It is not opened again beside them, by a reconnect or a new tab.
            app.run(vec!["SELECT a FROM t".into()]);
            let refused = |a: &App| format!("{:?}", a.status).contains("not opened, to protect the file");
            pump(&mut app, &mut rx, 10, refused).await;
            assert!(!app.conns.is_connected(id));
        }
    }
}

/// Rows that have to stay in the `-wal` file, as another program reads it, are said once the
/// sessions closed: after a disconnect, and as datarig quits. Without that nothing is said, and
/// the rows are in the file (#1220).
#[tokio::test]
async fn rows_left_in_the_wal_file_are_said() {
    for (reads, quits) in [(true, false), (true, true), (false, false), (false, true)] {
        let dir = Scratch::new("wal-stays");
        let path = dir.db("PRAGMA journal_mode = WAL; CREATE TABLE t(a);");
        let (mut app, mut rx) = app_with(profile(&path));
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
        let other = rusqlite::Connection::open(&path).unwrap();
        if reads {
            other.execute_batch("BEGIN; SELECT count(*) FROM t;").unwrap();
        }
        app.run(vec!["INSERT INTO t VALUES (1)".into()]);
        pump(&mut app, &mut rx, 10, |a| a.tab().exec.session.is_some() && idle(a)).await;
        if quits {
            app.quit_on_signal();
        } else {
            command(&mut app, "disconnect");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while datarig_core::held::is_open(&path) || app.files_open(id) {
            assert!(Instant::now() < deadline, "the sessions close");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let words = "Rows are still in";
        if quits {
            let parting = datarig_tui::app::file_gone::parting_words(&app.i18n);
            assert_eq!(parting.iter().any(|w| w.contains(words) && w.contains(path.to_str().unwrap())), reads);
        } else {
            assert!(app.next_tick(Instant::now()).is_some(), "it looks again by itself");
            app.on_tick(Instant::now());
            assert_eq!(said(&app).contains(words), reads, "{}", said(&app));
            let noted = app.tab().exec.run.notes.iter().any(|n| matches!(n.msg, datarig_i18n::Msg::DbWalStays { .. }));
            assert_eq!(noted, reads);
        }
        let wal = PathBuf::from(format!("{}-wal", path.display()));
        assert_eq!(std::fs::metadata(wal).map_or(0, |m| m.len()) > 0, reads);
    }
}

/// A profile is said to be disconnected, closed or deleted once its file is closed, and not before:
/// another program that reads the file makes a session that wrote wait as it closes. A tab closed
/// just before counts as well (#1278).
#[tokio::test]
async fn a_file_is_said_closed_once_it_is() {
    for (how, words) in
        [("disconnect", "Disconnected from it-sqlite"), ("tab", "Disconnected from"), ("delete", "Deleted")]
    {
        let dir = Scratch::new("closed");
        let path = dir.db("PRAGMA journal_mode = WAL; CREATE TABLE t(a);");
        let (mut app, mut rx) = app_with(profile(&path));
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN; SELECT count(*) FROM t;").unwrap();
        app.run(vec!["INSERT INTO t VALUES (1)".into()]);
        pump(&mut app, &mut rx, 10, |a| a.tab().exec.session.is_some() && idle(a)).await;
        match how {
            "delete" => {
                app.focus = datarig_tui::app::Focus::Tree;
                key(&mut app, KeyCode::Char('d'));
                key(&mut app, KeyCode::Char('y'));
                assert!(app.profiles.is_empty(), "{}", said(&app));
            }
            _ => {
                if how == "tab" {
                    command(&mut app, "tabclose");
                }
                command(&mut app, "disconnect");
            }
        }
        assert!(datarig_core::held::is_open(&path), "{how}: the session waits for the reader");
        assert!(!said(&app).contains(words), "{how}: {}", said(&app));
        pump(&mut app, &mut rx, 10, |a| said(a).contains(words)).await;
        assert!(!datarig_core::held::is_open(&path), "{how}: said while it is open");
    }
}

/// An import whose file is replaced while its rows go in commits nothing (#1173).
#[cfg(unix)]
#[tokio::test]
async fn an_import_is_not_committed_into_a_file_that_was_replaced() {
    use datarig_core::driver::{DbError, ImportError, Left};
    use import_live::run::rows;
    let dir = Scratch::new("import-replaced");
    let path = dir.db("CREATE TABLE start (id int)");
    let im = imports(&path);
    im.new_table("gone").await;
    let (plan, statements) = im.ready("gone", &rows(10)).await;
    let mut going = im.start(plan).await;
    going.send(&statements[0]).await;
    let old = dir.0.join("old.db");
    std::fs::rename(&path, &old).unwrap();
    rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE other (id int)").unwrap();
    going.end(10).await;
    let failure = going.answer().await.unwrap_err();
    assert!(matches!(failure.why, ImportError::Db(DbError::FileAstray { committed: false, .. })), "{failure:?}");
    assert_eq!(failure.left, Left::Nothing);
    std::fs::rename(&old, &path).unwrap();
    assert_eq!(im.rows_in("gone").await, 1, "the row the table was made with");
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
            &format!("cannot open the database file {}: no file there (connecting never creates one)", path.display())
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
    // Wait for the explorer's catalogue before taking the plan snapshot, so it shows the tree
    // instead of the loading row.
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id) && shows(a, "main")).await;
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

/// Every value of `sql`'s rows on the file at `path`, each with its storage class and exact value
/// (`ValueRef`: an integer, a real to the last bit, text or a blob as its bytes), a row a line.
fn held(path: &std::path::Path, sql: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut stmt = conn.prepare(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let width = stmt.column_count();
    stmt.query_map([], |r| {
        Ok((0..width).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join(" | "))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// Run each line of `sql` (one statement a line) on the file at `path`, table `k` named `into`.
fn run_back(path: &std::path::Path, sql: &str, into: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    for line in sql.lines() {
        let line = line.replace("\"main\".\"k\"", &format!("\"main\".\"{into}\""));
        conn.execute_batch(&line).unwrap_or_else(|e| panic!("{line}: {e}"));
    }
}

/// The table every SQLite test of kinds reads: a table that is not `STRICT`, each column holding
/// values of several storage classes, some shown alike (`0xABCD` of a blob and of text, `Inf` of
/// a float and of text, `1` of an integer and of text), and text that is not UTF-8 (row 6).
const KINDS: &str = "CREATE TABLE k(id INTEGER PRIMARY KEY, b BLOB, r REAL, n, t TEXT);
    INSERT INTO k VALUES
      (1, X'ABCD', 9e999, 1, 'x'),
      (2, '0xABCD', 'Inf', '1', '0xAB'),
      (3, X'0001', -9e999, 1.5, 'Inf'),
      (4, 'abc', 2.5, 'abc', '7'),
      (5, NULL, 'NaN', X'01', NULL),
      (6, CAST(X'61FF' AS TEXT), 0.1, 2, 'y');";

/// Copy as SQL (`INSERT`, `UPDATE`, `IN`) and the SQL export (the rows held, and every row read
/// again) write each value of a table that is not `STRICT` as what it holds, whatever its
/// column's type: a blob `X'…'`, a float's infinity `9e999`, a number bare, text as text, also
/// where a value of another kind is shown alike. Run back on the file, every value is the same,
/// to the last bit. Text that is not UTF-8 is still refused, naming its column. Nothing reaches
/// the system clipboard.
#[tokio::test(flavor = "multi_thread")]
async fn copy_and_export_as_sql_write_each_value_as_what_it_holds() {
    use datarig_tui::app::Results;
    let dir = Scratch::new("kinds");
    let twins: String = ["ins", "upd", "fet", "every"]
        .iter()
        .map(|t| format!("CREATE TABLE {t}(id INTEGER PRIMARY KEY, b BLOB, r REAL, n, t TEXT);"))
        .collect();
    let path = dir.db(&format!("{KINDS} {twins} INSERT INTO upd SELECT id, 'old', 0, 0, 'old' FROM k WHERE id < 6;"));
    let (mut app, mut rx) = app_with(profile(&path));
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    // What `command` copies, or what it said.
    async fn copy(
        app: &mut App,
        rx: &mut UnboundedReceiver<AppEvent>,
        kept: &KeptClipboard,
        select: &str,
        command_text: &str,
    ) -> Result<String, String> {
        app.run(vec![select.into()]);
        pump(app, rx, 10, |a| idle(a) && matches!(a.tab().results, Results::Rows(_))).await;
        app.focus = datarig_tui::app::Focus::Results;
        let before = kept.0.lock().unwrap().len();
        app.transient = None;
        app.tab_mut().status = None;
        command(app, command_text);
        let copied = kept.0.lock().unwrap()[before..].to_vec();
        match copied.as_slice() {
            [text] => Ok(text.clone()),
            _ => Err(said(app)),
        }
    }
    // What `:export insert <scope>` writes, or what it said.
    async fn export(
        app: &mut App,
        rx: &mut UnboundedReceiver<AppEvent>,
        file: &std::path::Path,
        scope: &str,
    ) -> Result<String, String> {
        app.transient = None;
        app.tab_mut().status = None;
        command(app, &format!("export insert {scope} {}", file.display()));
        pump(app, rx, 10, |a| !a.exporting(a.tab().id)).await;
        std::fs::read_to_string(file).map(|t| t.trim_end().to_string()).map_err(|_| said(app))
    }
    let rows = "SELECT * FROM k WHERE id < 6 ORDER BY id";
    let insert = copy(&mut app, &mut rx, &kept, rows, "copy insert all").await;
    let row =
        |values: &str| format!("INSERT INTO \"main\".\"k\" (\"id\", \"b\", \"r\", \"n\", \"t\") VALUES ({values});");
    let want = [
        row("1, X'ABCD', 9e999, 1, 'x'"),
        row("2, '0xABCD', 'Inf', '1', '0xAB'"),
        row("3, X'0001', -9e999, 1.5, 'Inf'"),
        row("4, 'abc', 2.5, 'abc', '7'"),
        row("5, NULL, 'NaN', X'01', NULL"),
    ]
    .join("\n");
    assert_eq!(insert.as_deref(), Ok(want.as_str()));
    let update = copy(&mut app, &mut rx, &kept, rows, "copy update all").await;
    let set = |id: u32, values: &str| format!("UPDATE \"main\".\"k\" SET {values} WHERE \"id\" = {id};");
    let want_update = [
        set(1, "\"b\" = X'ABCD', \"r\" = 9e999, \"n\" = 1, \"t\" = 'x'"),
        set(2, "\"b\" = '0xABCD', \"r\" = 'Inf', \"n\" = '1', \"t\" = '0xAB'"),
        set(3, "\"b\" = X'0001', \"r\" = -9e999, \"n\" = 1.5, \"t\" = 'Inf'"),
        set(4, "\"b\" = 'abc', \"r\" = 2.5, \"n\" = 'abc', \"t\" = '7'"),
        set(5, "\"b\" = NULL, \"r\" = 'NaN', \"n\" = X'01', \"t\" = NULL"),
    ]
    .join("\n");
    assert_eq!(update.as_deref(), Ok(want_update.as_str()));
    let fetched = export(&mut app, &mut rx, &dir.0.join("fetched.sql"), "fetched").await;
    assert_eq!(fetched.as_deref(), Ok(want.as_str()), "the rows held");
    let every = export(&mut app, &mut rx, &dir.0.join("every.sql"), "all").await;
    assert_eq!(every.as_deref(), Ok(want.as_str()), "every row, read again");
    // Run back on the file: each table holds what `k` holds, kind for kind, bit for bit.
    for (sql, into) in [(&want, "ins"), (&want_update, "upd"), (&want, "fet"), (&want, "every")] {
        run_back(&path, sql, into);
        assert_eq!(held(&path, &format!("SELECT * FROM {into} ORDER BY id")), held(&path, rows), "{into}");
    }
    // An `IN` list of one column's values: they find their own rows, and only those.
    let list = copy(&mut app, &mut rx, &kept, "SELECT b FROM k WHERE id < 6 ORDER BY id", "copy in all").await;
    assert_eq!(list.as_deref(), Ok("(X'ABCD', '0xABCD', X'0001', 'abc')"));
    let found = held(&path, &format!("SELECT id FROM k WHERE b IN {} ORDER BY id", list.unwrap()));
    assert_eq!(found, ["Integer(1)", "Integer(2)", "Integer(3)", "Integer(4)"]);
    // Text that is not UTF-8: refused, by its column, in the copy and the export.
    let alike = "column “b” has a value shown the same as a value of another kind";
    let refused = copy(&mut app, &mut rx, &kept, "SELECT * FROM k WHERE id = 6", "copy insert all").await;
    assert!(refused.as_ref().is_err_and(|s| s.contains(&format!("Not copied as SQL: {alike}"))), "{refused:?}");
    let refused = export(&mut app, &mut rx, &dir.0.join("not-utf8.sql"), "all").await;
    assert!(refused.as_ref().is_err_and(|s| s.contains(alike)), "{refused:?}");
}

/// JSON, copied and exported (the rows held, every row read again, a table from the explorer; the
/// array, the indented one and JSON Lines), has a number for each integer and each real, whatever
/// the column's type, and a string for each text, one that spells a number too. Read back by
/// SQLite's own JSON functions, each value but a blob and an infinity is the same, kind for kind,
/// to the last bit.
#[tokio::test(flavor = "multi_thread")]
async fn copy_and_export_as_json_write_each_value_as_what_it_holds() {
    use datarig_core::export::tables::Kind;
    use datarig_tui::app::Results;
    use datarig_tui::app::export::ExportFormat;
    let dir = Scratch::new("json-kinds");
    let columns = "id INTEGER PRIMARY KEY, u, b BLOB, n NUMERIC, ok BOOLEAN, t TEXT, r REAL, i INTEGER";
    // An untyped, a BLOB and an ANY column of a STRICT table keep the text '5' as it is; NUMERIC and
    // BOOLEAN ones make it a number, so their text is one that reads as none.
    let path = dir.db(&format!(
        "CREATE TABLE j({columns}); CREATE TABLE back({columns});
         INSERT INTO j VALUES
           (1, 5, 5, 5, 1, 5, 5, 5),
           (2, '5', '5', 'five', 0, '05', 'x', 'x'),
           (3, 1.5, 0.1, 0.1, 'true', 1.5, 0.1, 1.5),
           (4, 9007199254740993, 1.7976931348623157e308, 1e300, NULL, '', 5e-324, 9223372036854775807),
           (5, -0.0, 3.0, 12345678901234567890, 2, NULL, 0.30000000000000004, -1),
           (6, NULL, 1e15, '1e999x', 'false', 'NaN', 1e15, NULL);
         CREATE TABLE s(id INTEGER PRIMARY KEY, a ANY) STRICT; CREATE TABLE sback(id INTEGER PRIMARY KEY, a ANY) STRICT;
         INSERT INTO s VALUES (1, 5), (2, '5'), (3, 0.1), (4, 'x'), (5, 2.0);
         CREATE TABLE f(id INTEGER PRIMARY KEY, u, r REAL, b BLOB);
         INSERT INTO f VALUES (1, 9e999, -9e999, X'41'), (2, 'Inf', 'Inf', '0x41');"
    ));
    let (mut app, mut rx) = app_with(profile(&path));
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    for (table, back, columns) in [("j", "back", 8), ("s", "sback", 2), ("f", "", 4)] {
        let mut files = Vec::new();
        for format in ["json", "json_pretty", "jsonl"] {
            let every = dir.0.join(format!("every-{table}.{format}"));
            let every = tab_file(&mut app, &mut rx, "main", table, format, &every).await;
            let held = dir.0.join(format!("held-{table}.{format}"));
            command(&mut app, &format!("export {format} fetched {}", held.display()));
            pump(&mut app, &mut rx, 10, |a| !a.exporting(a.tab().id)).await;
            assert_eq!(std::fs::read_to_string(held).unwrap(), String::from_utf8(every.clone()).unwrap(), "{format}");
            let every = String::from_utf8(every).unwrap();
            if format != "jsonl" {
                assert!(matches!(app.tab().results, Results::Rows(_)));
                app.focus = datarig_tui::app::Focus::Results;
                command(&mut app, &format!("copy {format} all"));
                let copied = kept.0.lock().unwrap().last().cloned().unwrap_or_default();
                assert_eq!(copied.trim_end(), every.trim_end(), "copied as {format}");
            }
            files.push((format, every));
        }
        let out = dir.0.join(format!("job-{table}"));
        std::fs::create_dir(&out).unwrap();
        export_tables(&mut app, &mut rx, "main", &[(table, Kind::Table)], ExportFormat::JsonLines, &out).await;
        let job = std::fs::read_to_string(out.join(format!("{table}.jsonl"))).unwrap();
        assert_eq!(job, files[2].1, "from the explorer");
        if table == "f" {
            // JSON has no infinity and no bytes: a string of what the grid shows.
            let lines: Vec<&str> = job.lines().collect();
            assert_eq!(
                lines,
                [r#"{"id":1,"u":"Inf","r":"-Inf","b":"0x41"}"#, r#"{"id":2,"u":"Inf","r":"Inf","b":"0x41"}"#]
            );
            continue;
        }
        for (format, text) in &files {
            let array = match *format {
                "jsonl" => format!("[{}]", text.lines().collect::<Vec<_>>().join(",")),
                // One line: `run_back` runs each line as a statement.
                _ => text.replace('\n', " "),
            };
            let values: Vec<String> =
                (0..columns).map(|c| format!("(SELECT atom FROM json_each(o.value) LIMIT 1 OFFSET {c})")).collect();
            let sql = format!(
                "DELETE FROM {back}; INSERT INTO {back} SELECT {} FROM json_each('{}') o;",
                values.join(", "),
                array.replace('\'', "''")
            );
            run_back(&path, &sql, back);
            let rows = |t: &str| held(&path, &format!("SELECT * FROM {t} ORDER BY id"));
            assert_eq!(rows(back), rows(table), "{table} as {format}");
        }
    }
    let json = std::fs::read_to_string(dir.0.join("every-j.jsonl")).unwrap();
    let lines: Vec<&str> = json.lines().collect();
    assert_eq!(lines[0], r#"{"id":1,"u":5,"b":5,"n":5,"ok":1,"t":"5","r":5.0,"i":5}"#);
    assert_eq!(lines[1], r#"{"id":2,"u":"5","b":"5","n":"five","ok":0,"t":"05","r":"x","i":"x"}"#);
}

/// Excel (the rows held, every row read again, a table from the explorer) has a number cell for each
/// integer and each real that it holds exactly, whatever the column's type, and a text cell for
/// everything else: text that spells a number, a number with more digits than Excel keeps, an
/// infinity, bytes.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_to_excel_writes_each_value_as_what_it_holds() {
    use datarig_core::export::tables::Kind;
    use datarig_export_formats::xlsx::read::{self, Cell};
    use datarig_tui::app::export::ExportFormat;
    let dir = Scratch::new("xlsx-kinds");
    let path = dir.db(
        "CREATE TABLE x(id INTEGER PRIMARY KEY, u, b BLOB, n NUMERIC, d DECIMAL(10,2), ok BOOLEAN, t TEXT, r REAL, i INTEGER);
         INSERT INTO x VALUES
           (1, 5, 5, 5, 12.5, 1, 5, 1.5, 5),
           (2, '5', '5', 'five', 'x', 'true', '05', 'x', 'x'),
           (3, 9007199254740993, 0.30000000000000004, 1234567890123456, -0.5, 0, '1.5', 0.30000000000000004, 9007199254740993),
           (4, 123456789012345, X'41', 9e999, NULL, NULL, NULL, -9e999, -1);
         CREATE TABLE s(id INTEGER PRIMARY KEY, a ANY) STRICT;
         INSERT INTO s VALUES (1, 5), (2, '5'), (3, 2.0);",
    );
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let (n, t) = (Cell::Number, |s: &str| Cell::Text(s.into()));
    let x = vec![
        vec![n(1.0), n(5.0), n(5.0), n(5.0), n(12.5), n(1.0), t("5"), n(1.5), n(5.0)],
        vec![n(2.0), t("5"), t("5"), t("five"), t("x"), t("true"), t("05"), t("x"), t("x")],
        vec![
            n(3.0),
            t("9007199254740993"),
            t("0.30000000000000004"),
            t("1234567890123456"),
            n(-0.5),
            n(0.0),
            t("1.5"),
            t("0.30000000000000004"),
            t("9007199254740993"),
        ],
        vec![
            n(4.0),
            n(123456789012345.0),
            t("0x41"),
            t("Inf"),
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            t("-Inf"),
            n(-1.0),
        ],
    ];
    let s = vec![vec![n(1.0), n(5.0)], vec![n(2.0), t("5")], vec![n(3.0), n(2.0)]];
    for (table, want) in [("x", x), ("s", s)] {
        let cells = |bytes: &[u8]| read::sheets(bytes).unwrap().remove(0).1.split_off(1);
        let every =
            tab_file(&mut app, &mut rx, "main", table, "xlsx", &dir.0.join(format!("every-{table}.xlsx"))).await;
        assert_eq!(cells(&every), want, "{table}: every row, read again");
        let held = dir.0.join(format!("held-{table}.xlsx"));
        command(&mut app, &format!("export xlsx fetched {}", held.display()));
        pump(&mut app, &mut rx, 10, |a| !a.exporting(a.tab().id)).await;
        assert_eq!(cells(&std::fs::read(held).unwrap()), want, "{table}: the rows held");
        let out = dir.0.join(format!("job-{table}"));
        std::fs::create_dir(&out).unwrap();
        export_tables(&mut app, &mut rx, "main", &[(table, Kind::Table)], ExportFormat::Xlsx, &out).await;
        let job = std::fs::read(out.join(format!("{table}.xlsx"))).unwrap();
        assert_eq!(cells(&job), want, "{table}: from the explorer");
    }
}

/// A key as the grid takes it (upper case with Shift).
fn press(app: &mut App, c: char) {
    let m = if c.is_ascii_uppercase() { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(c), m)));
}

/// Whether the active tab's result has changes pending.
fn pending(app: &App) -> bool {
    matches!(&app.tab().results, datarig_tui::app::Results::Rows(rs) if !rs.edit.batch.is_empty())
}

/// A row cloned (`O`) and a row pasted from the grid's copy (`Y`, then `p`) hold, once applied,
/// the very values of the row they came from: a blob as the blob (refused before, as a cell
/// carries text only), a float and text as they are. A value an edit would store as another
/// kind is still refused: the text `0xABCD` of a `BLOB` column, which an edit writes `X'ABCD'`.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloned_or_pasted_row_holds_the_blob_it_came_from() {
    use datarig_tui::app::Results;
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let dir = Scratch::new("clone");
    let path = dir.db("CREATE TABLE c(id INTEGER PRIMARY KEY, b BLOB, r REAL, t TEXT);
         INSERT INTO c VALUES (1, X'ABCD', 2.5, 'x'), (2, '0xABCD', 1.5, 'y');");
    let (mut app, mut rx) = app_with(profile(&path));
    let kept = KeptClipboard::default();
    let open = kept.clone();
    app.set_clipboard(Arc::new(move || Ok(Box::new(open.clone()) as Box<dyn datarig_tui::clipboard::SystemClipboard>)));
    app.set_env_lookup(Arc::new(|_: &str| None));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let select = "SELECT * FROM c ORDER BY id";
    // On row `row`, from column `col` to `last` (one cell: the same), `keys` pressed (the table's
    // structure read first), `then` too with nothing selected; then the changes applied, or what
    // was said.
    async fn edit(
        app: &mut App,
        rx: &mut UnboundedReceiver<AppEvent>,
        select: &str,
        (row, col, last): (usize, usize, usize),
        keys: &str,
        then: &str,
    ) -> Result<(), String> {
        app.run(vec![select.into()]);
        pump(app, rx, 10, |a| idle(a) && matches!(a.tab().results, Results::Rows(_))).await;
        app.focus = datarig_tui::app::Focus::Results;
        let g = &mut app.tab_mut().grid;
        (g.row, g.col, g.anchor) = (row, last, (last > col).then_some((row, col)));
        app.transient = None;
        for c in keys.chars() {
            press(app, c);
        }
        app.tab_mut().grid.anchor = None;
        for c in then.chars() {
            press(app, c);
        }
        let refused = |a: &App| {
            a.transient.as_ref().is_some_and(|(n, _)| {
                let said = n.render(&a.i18n).to_string();
                ["Can't", "Not", "Nothing"].iter().any(|w| said.starts_with(w))
            })
        };
        pump(app, rx, 10, |a| pending(a) || refused(a)).await;
        if !pending(app) {
            return Err(said(app));
        }
        app.dispatch(Action::Edit(EditAction::Apply));
        press(app, 'y');
        pump(app, rx, 10, |a| idle(a) && !pending(a)).await;
        Ok(())
    }
    let row = |id: u32| held(&path, &format!("SELECT b, r, t FROM c WHERE id = {id}"));
    assert_eq!(edit(&mut app, &mut rx, select, (0, 0, 0), "O", "").await, Ok(()), "cloned");
    assert_eq!(row(3), row(1), "the clone holds the blob");
    // Its cells but the key (the table numbers a new row itself) copied, then pasted as a row.
    assert_eq!(edit(&mut app, &mut rx, select, (0, 1, 3), "y", "p").await, Ok(()), "pasted as a new row");
    assert_eq!(row(4), row(1), "the pasted row holds the blob");
    // The text '0xABCD': an edit would write it as the blob X'ABCD'.
    let refused = edit(&mut app, &mut rx, select, (1, 0, 0), "O", "").await;
    assert!(refused.as_ref().is_err_and(|s| s.contains("Can't edit: b ")), "{refused:?}");
    assert_eq!(held(&path, "SELECT count(*) FROM c"), ["Integer(4)"], "nothing more written");
}

/// Bytes in a `TEXT` column are shown as `0x…`, which there is six characters of text: the cell editor
/// never starts with it, nor other cells selected with it take it, so an edit cannot store it in
/// place of the bytes. The same of text in a `BLOB` column that spells bytes. A blob in a `BLOB`
/// column is edited as before.
#[tokio::test(flavor = "multi_thread")]
async fn the_editor_never_writes_shown_bytes_as_text() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let dir = Scratch::new("shown-bytes");
    let path = dir.db("CREATE TABLE s(id INTEGER PRIMARY KEY, t TEXT, b BLOB);
         INSERT INTO s VALUES (1, 'x', X'01'), (2, X'C9A1', '0xABCD'), (3, CAST(X'61FF' AS TEXT), X'ABCD');");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let before = held(&path, "SELECT t, b FROM s ORDER BY id");
    let open = |a: &App| a.cell_edit_open();
    let text = |a: &App| a.tab().cell_edit.as_ref().map(|e| e.input.text().to_string());
    // The cell, the row selected with it, and what the editor starts with.
    for (row, col, with, starts) in
        [(1, 1, None, ""), (1, 1, Some(0), ""), (2, 1, Some(0), ""), (1, 2, Some(0), ""), (2, 2, None, "0xABCD")]
    {
        app.run(vec!["SELECT * FROM s ORDER BY id".into()]);
        pump(&mut app, &mut rx, 10, |a| idle(a) && matches!(a.tab().results, datarig_tui::app::Results::Rows(_))).await;
        app.focus = datarig_tui::app::Focus::Results;
        let g = &mut app.tab_mut().grid;
        (g.row, g.col, g.anchor) = (row, col, with.map(|r| (r, col)));
        press(&mut app, 'e');
        pump(&mut app, &mut rx, 10, open).await;
        assert_eq!(text(&app).as_deref(), Some(starts), "{row} {col} {with:?}");
        key(&mut app, KeyCode::Enter);
        assert!(!open(&app) && !pending(&app), "{row} {col} {with:?}: nothing typed, nothing changed");
    }
    assert_eq!(held(&path, "SELECT t, b FROM s ORDER BY id"), before);
    // The very text shown for the bytes changes nothing, and that is said.
    app.tab_mut().grid.anchor = None;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (1, 1);
    press(&mut app, 'e');
    "0xC9A1".chars().for_each(|c| press(&mut app, c));
    key(&mut app, KeyCode::Enter);
    assert!(!pending(&app) && said(&app).contains("holds another kind of value"), "{}", said(&app));
    // Typed text replaces the bytes.
    app.tab_mut().grid.anchor = None;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (1, 1);
    press(&mut app, 'e');
    press(&mut app, 'n');
    key(&mut app, KeyCode::Enter);
    // That text over the change not applied: the bytes are back, which is said, and undo has the change.
    press(&mut app, 'e');
    assert_eq!(text(&app).as_deref(), Some("n"));
    key(&mut app, KeyCode::Backspace);
    "0xC9A1".chars().for_each(|c| press(&mut app, c));
    key(&mut app, KeyCode::Enter);
    assert!(!pending(&app) && said(&app).contains("The change is gone"), "{}", said(&app));
    app.dispatch(Action::Edit(EditAction::Undo));
    assert!(pending(&app));
    app.dispatch(Action::Edit(EditAction::Apply));
    press(&mut app, 'y');
    pump(&mut app, &mut rx, 10, |a| idle(a) && !pending(a)).await;
    assert_eq!(held(&path, "SELECT typeof(t) = 'text' AND t = 'n' FROM s WHERE id = 2"), ["Integer(1)"]);
}

/// Values typed, pasted, set to NULL and filled in a grid whose columns were moved (#365), one of
/// them hidden, a new row and a row deleted, applied: each value is in the column it was put in on
/// screen.
#[tokio::test(flavor = "multi_thread")]
async fn changes_in_moved_columns_go_where_they_show() {
    let dir = Scratch::new("order");
    let path = dir.db(&format!("CREATE TABLE t ({}); {};", order_live::columns("text"), order_live::insert("t")));
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    order_live::changes_go_where_they_show(&mut app, &mut rx, "t").await;
}

/// A table tab of `table` on the SQLite file at `path`, opened as a saved workspace has it (its
/// state in `dir`, written there and nowhere else).
fn table_tab(path: &std::path::Path, table: &str, dir: &std::path::Path) -> (App, UnboundedReceiver<AppEvent>) {
    use datarig_core::workspace::{self, ExplorerState, TabState, WorkspaceState};
    let paths = datarig_core::paths::Paths { data: Some(dir.join("data")), state: Some(dir.join("state")) };
    let p = profile(path);
    let tab = TabState {
        id: workspace::new_id(),
        kind: workspace::TabKind::Table,
        script: None,
        profile: Some(p.id),
        cursor: (0, 0),
        top: 0,
        console: 0,
        table: Some(("main".into(), table.into())),
        ddl: None,
        results: None,
        database: None,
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
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    assert!(app.tab().is_table());
    (app, rx)
}

/// The values of column `col` of the rows the active tab holds.
fn held_column(app: &App, col: usize) -> Vec<Option<String>> {
    let datarig_tui::app::Results::Rows(rs) = &app.tab().results else { return Vec::new() };
    let mut out = Vec::new();
    rs.rows.for_each_chunk(0..rs.rows.len(), 64, |rows| out.extend(rows.iter().map(|r| r[col].clone()))).unwrap();
    out
}

/// Filter by a cell's value (`=`) on a table that is not `STRICT`: a blob and the text that
/// spells it, a float's infinity and the text `Inf`, each finds its own row and only it, the
/// condition written as what the value holds (refused before: the cells carry text only).
#[tokio::test(flavor = "multi_thread")]
async fn a_filter_by_value_finds_the_kind_of_value_it_was_taken_from() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_filter::TableAction;
    let dir = Scratch::new("by-value");
    let path = dir.db("CREATE TABLE f(id INTEGER PRIMARY KEY, b BLOB, r REAL);
         INSERT INTO f VALUES (1, X'ABCD', 9e999), (2, '0xABCD', 'Inf'), (3, 'abc', 2.5);");
    let (mut app, mut rx) = table_tab(&path, "f", &dir.0.join("app"));
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 10, |a| idle(a) && held_column(a, 0).len() == 3).await;
    let (mut got, mut notes) = (Vec::new(), Vec::new());
    for (id, col, name) in [(1, 1, "b"), (2, 1, "b"), (3, 1, "b"), (1, 2, "r"), (2, 2, "r")] {
        let row = held_column(&app, 0).iter().position(|v| v.as_deref() == Some(&id.to_string())).unwrap();
        (app.tab_mut().grid.row, app.tab_mut().grid.col) = (row, col);
        app.focus = datarig_tui::app::Focus::Results;
        app.transient = None;
        app.dispatch(Action::Table(TableAction::Only));
        pump(&mut app, &mut rx, 10, |a| {
            idle(a)
                && a.tab()
                    .doc
                    .table_query
                    .as_ref()
                    .is_some_and(|q| q.requested.is_none() || q.shown == q.requested.as_ref().map(|(_, q)| q.clone()))
        })
        .await;
        let tq = app.tab().doc.table_query.as_ref().unwrap();
        let text = tq.shown.as_ref().and_then(|q| q.filter.as_ref()).map(|f| f.text.clone()).unwrap_or_default();
        let ids: Vec<String> = held_column(&app, 0).into_iter().flatten().collect();
        got.push(format!("{name} of row {id}: {text} -> {ids:?}"));
        notes.push(said(&app));
        app.dispatch(Action::Table(TableAction::Clear));
        pump(&mut app, &mut rx, 10, |a| idle(a) && held_column(a, 0).len() == 3).await;
    }
    assert_eq!(
        got,
        [
            "b of row 1: \"b\" = X'ABCD' -> [\"1\"]",
            "b of row 2: \"b\" = '0xABCD' -> [\"2\"]",
            "b of row 3: \"b\" = 'abc' -> [\"3\"]",
            "r of row 1: \"r\" = 9e999 -> [\"1\"]",
            "r of row 2: \"r\" = 'Inf' -> [\"2\"]",
        ],
        "{notes:?}"
    );
}

/// `g d` and `g r` (#324) on SQLite: a key of two columns (a real number and text with a quote),
/// a key to a unique blob, each opening the table filtered to the row it joins, compared by the
/// value's storage class; a NULL key refused; a row written with `foreign_keys` off that points
/// to nothing opens with no row and says so; keys to a table that does not exist or naming a
/// column the target has not are refused, in words. `K` (#895) peeks at the same rows below the
/// cell.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_opens_the_rows_it_joins() {
    use follow_live::{follow, grid_rows, on_key, peek, rows_of, tab_with};
    let dir = Scratch::new("follow");
    let path = dir.db("PRAGMA foreign_keys = OFF;
         CREATE TABLE p (a REAL, b TEXT, bin BLOB UNIQUE, note TEXT, PRIMARY KEY (a, b));
         CREATE TABLE c (id INTEGER PRIMARY KEY, a REAL, b TEXT, bin BLOB REFERENCES p (bin),
           FOREIGN KEY (a, b) REFERENCES p (a, b));
         CREATE TABLE bad (id INTEGER PRIMARY KEY, x INTEGER REFERENCES p (nope), y INTEGER REFERENCES gone (id));
         INSERT INTO p VALUES (1.5, 'it''s', X'01AB', 'plain');
         INSERT INTO c VALUES (1, 1.5, 'it''s', X'01AB'), (2, NULL, NULL, NULL), (3, 9.5, 'gone', NULL);
         INSERT INTO bad VALUES (1, 7, 8);");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    assert_eq!(rows_of(&mut app, &mut rx, "SELECT * FROM c ORDER BY id").await, 3);
    let console = app.tabs.active_index();
    let two = r#""a" = 1.5 AND "b" = 'it''s'"#;
    let (table, filter, rows, _) = follow(&mut app, &mut rx, console, 0, "b", 'd', None).await.opened();
    assert_eq!((table.as_str(), filter.as_str(), rows), ("main.p", two, 1));
    let (table, filter, rows, _) = follow(&mut app, &mut rx, console, 0, "bin", 'd', None).await.opened();
    assert_eq!((table.as_str(), filter.as_str(), rows), ("main.p", r#""bin" = X'01AB'"#, 1));
    let said = follow(&mut app, &mut rx, console, 1, "a", 'd', None).await.refused();
    assert_eq!(said, "The row references nothing: a is NULL");
    let (_, filter, rows, said) = follow(&mut app, &mut rx, console, 2, "a", 'd', None).await.opened();
    assert_eq!((filter.as_str(), rows), (r#""a" = 9.5 AND "b" = 'gone'"#, 0));
    assert_eq!(said, "No row matches: the row the key points to was not found");
    // `g r` from the referenced row: two keys (SQLite's have no names), by their columns.
    let parent = tab_with(&app, two);
    let (table, filter, rows, _) = follow(&mut app, &mut rx, parent, 0, "a", 'r', Some("(a, b)")).await.opened();
    assert_eq!((table.as_str(), filter.as_str(), rows), ("main.c", two, 1));
    // `K` (#895): below the cell, the same rows the tabs of `g d` and `g r` opened.
    let child = grid_rows(&app);
    assert!(app.tabs.activate(parent));
    let referenced = grid_rows(&app);
    // The underline (#963): a foreign key's value and each column of a key other rows reference;
    // not a plain column of the referenced row, where `K` still acts.
    assert_eq!(on_key(&mut app, console, 0, "a"), (true, true), "a foreign key's value");
    for (col, key) in [("a", true), ("b", true), ("bin", true), ("note", false)] {
        assert_eq!(on_key(&mut app, parent, 0, col), (true, key), "{col}");
    }
    assert_eq!(peek(&mut app, &mut rx, console, 0, "b", None).await.rows(), referenced);
    assert_eq!(peek(&mut app, &mut rx, parent, 0, "a", Some("(a, b)")).await.rows(), child);
    assert_eq!(peek(&mut app, &mut rx, console, 1, "a", None).await.refused(), "The row references nothing: a is NULL");
    let said = peek(&mut app, &mut rx, console, 2, "a", None).await.text();
    assert_eq!(said, "No row matches: the row the key points to was not found");
    // Keys this file declares but cannot keep: said, no tab.
    assert!(app.tabs.activate(console));
    assert_eq!(rows_of(&mut app, &mut rx, "SELECT * FROM bad").await, 1);
    let console = app.tabs.active_index();
    let said = follow(&mut app, &mut rx, console, 0, "x", 'd', None).await.refused();
    assert_eq!(said, "The key names columns main.p does not have");
    let said = follow(&mut app, &mut rx, console, 0, "y", 'd', None).await.refused();
    assert_eq!(said, "The key references main.gone, which does not exist");
}

/// `g r` (#324) on SQLite where the key's columns compare otherwise than the columns they
/// reference: SQLite checks a key with the parent's collation and affinity, a filter on the child
/// compares with the child's. A `NOCASE` parent's `'A'` is referenced by the child's `'a'`, an
/// `INTEGER` parent's `1` by the text `'01'`: `pid = 'A'` and `pid = 1` find neither row, so
/// following such a key back is refused, in words. `g d` filters the parent's own column, which
/// compares as the key does: it finds the row.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_back_needs_the_child_to_compare_as_the_parent() {
    use follow_live::{follow, rows_of};
    let dir = Scratch::new("follow_compare");
    let path = dir.db("PRAGMA foreign_keys = ON;
         CREATE TABLE np (id TEXT COLLATE NOCASE PRIMARY KEY);
         CREATE TABLE nc (cid INTEGER PRIMARY KEY, pid TEXT REFERENCES np (id));
         CREATE TABLE ip (id INTEGER PRIMARY KEY);
         CREATE TABLE ic (cid INTEGER PRIMARY KEY, pid TEXT REFERENCES ip (id));
         INSERT INTO np VALUES ('A');
         INSERT INTO nc VALUES (1, 'a');
         INSERT INTO ip VALUES (1);
         INSERT INTO ic VALUES (1, '01');");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let refused = "The rows that reference this one cannot be found exactly: the key's columns compare \
                   otherwise than the columns they reference (another collation or type)";
    for (parent, child, value) in [("np", "nc", "'a'"), ("ip", "ic", "'01'")] {
        assert_eq!(rows_of(&mut app, &mut rx, &format!("SELECT * FROM {parent}")).await, 1);
        let console = app.tabs.active_index();
        let said = follow(&mut app, &mut rx, console, 0, "id", 'r', None).await.refused();
        assert_eq!(said, refused, "{parent}");
        assert!(app.tabs.activate(console));
        assert_eq!(rows_of(&mut app, &mut rx, &format!("SELECT * FROM {child}")).await, 1);
        let (table, filter, rows, _) = follow(&mut app, &mut rx, console, 0, "pid", 'd', None).await.opened();
        assert_eq!((table, filter, rows), (format!("main.{parent}"), format!(r#""id" = {value}"#), 1));
        assert!(app.tabs.activate(console));
    }
}

/// Following a key between two declared types on SQLite (#922): the library checks a key with the
/// referenced column's affinity and collation, a filter with the filtered column's. `g d`, `g r`
/// and `K` show exactly the rows the key joins, or are refused; keys whose types compare alike are
/// followed both ways.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_between_types_shows_the_rows_it_joins() {
    use follow_live::{Pair, wrong};
    let dir = Scratch::new("follow_types");
    let pair = |name, parent, child, parents, children, open| Pair { name, parent, child, parents, children, open };
    let pairs = [
        pair("text_vc", "TEXT", "VARCHAR(50)", "(1, 'ab'), (2, 'ab ')", "(1, 'ab', 1), (2, 'ab ', 2)", "dr"),
        pair("char_text", "CHAR(5)", "TEXT", "(1, 'ab'), (2, 'ab ')", "(1, 'ab', 1), (2, 'ab ', 2)", "dr"),
        pair("int_big", "INTEGER", "BIGINT", "(1, 7)", "(1, 7, 1)", "dr"),
        pair("rtrim", "TEXT COLLATE RTRIM", "TEXT", "(1, 'ab')", "(1, 'ab', 1), (2, 'ab ', 1)", "d"),
        pair("text_int", "TEXT", "INTEGER", "(1, '1'), (2, '01')", "(1, 1, 1)", "d"),
        pair("int_text", "INTEGER", "TEXT", "(1, 1)", "(1, '1', 1), (2, '01', 1)", "d"),
        pair("real_int", "REAL", "INTEGER", "(1, 1.0), (2, 1.5)", "(1, 1, 1)", "d"),
        pair("blob_text", "BLOB", "TEXT", "(1, '1'), (2, 1)", "(1, '1', 1)", ""),
        pair("any_any", "ANY", "ANY", "(1, '01'), (2, 1)", "(1, '01', 2)", ""),
        pair("date_dt", "DATE", "DATE", "(1, '2024-01-01')", "(1, '2024-01-01', 1)", "dr"),
    ];
    let mut sql = "PRAGMA foreign_keys = ON;".to_string();
    for p in &pairs {
        // `ANY` keeps its values as they come in a STRICT table only.
        let strict = if p.name == "any_any" { " STRICT" } else { "" };
        sql += &format!(
            "CREATE TABLE p_{0} (n INTEGER PRIMARY KEY, v {1} UNIQUE){strict}; INSERT INTO p_{0} VALUES {2};
             CREATE TABLE c_{0} (id INTEGER PRIMARY KEY, v {3} UNIQUE REFERENCES p_{0} (v), pn INTEGER);
             INSERT INTO c_{0} VALUES {4};",
            p.name, p.parent, p.parents, p.child, p.children
        );
    }
    let path = dir.db(&sql);
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let mut all = Vec::new();
    for p in &pairs {
        all.extend(wrong(&mut app, &mut rx, "main", p).await);
    }
    assert!(all.is_empty(), "{} wrong:\n{}", all.len(), all.join("\n"));
}

/// The explorer's export of `tables` of `schema` as `format` into folder `out`, to its end.
async fn export_tables(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    schema: &str,
    tables: &[(&str, datarig_core::export::tables::Kind)],
    format: datarig_tui::app::export::ExportFormat,
    out: &std::path::Path,
) {
    use datarig_tui::app::export::{TablesRequest, TablesTarget};
    let req = TablesRequest {
        profile: first(app),
        database: None,
        schema: schema.into(),
        tables: tables.iter().map(|(n, k)| (n.to_string(), k.clone())).collect(),
        format,
        csv: Default::default(),
        target: TablesTarget::Folder(out.to_path_buf()),
        replace: Default::default(),
        // The views are agreed to (the question the explorer asks).
        confirmed: true,
    };
    app.start_tables_export(req).unwrap();
    pump(app, rx, 60, |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
}

/// What a table tab of `schema.name` writes when it exports every row as `format` to `path`.
async fn tab_file(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    schema: &str,
    name: &str,
    format: &str,
    path: &std::path::Path,
) -> Vec<u8> {
    let table = datarig_tui::app::tabs::TableRef { schema: schema.into(), name: name.into() };
    let sql = table.query(datarig_core::sql::dialect::Dialect::Sqlite);
    app.tab_mut().doc.table = Some(table);
    app.run(vec![sql]);
    pump(app, rx, 20, idle).await;
    let req = app.export_request(&format!("{format} all {}", path.display())).unwrap();
    app.start_export(req);
    let id = app.tab().id;
    pump(app, rx, 60, |a| !a.exporting(id)).await;
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e} ({:?})", path.display(), app.tab().status))
}

/// A table with a key, one without, and a view, exported from the explorer as CSV and as
/// Parquet: each file is byte for byte the file a table tab's export of every row writes.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_exports_tables_as_a_table_tab_does() {
    use datarig_core::export::tables::Kind;
    use datarig_tui::app::export::{ExportFormat, TableState};
    let dir = Scratch::new("tables");
    let rows = "WITH RECURSIVE g(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM g WHERE i < 1200) \
                SELECT 1201 - i, CASE WHEN i % 7 = 0 THEN NULL ELSE char(54620) || ', \"' || i END, i * 1.25, i % 2 FROM g";
    let path = dir.db(&format!(
        "CREATE TABLE zz_k (id INTEGER PRIMARY KEY, v TEXT, n REAL, ok INTEGER); INSERT INTO zz_k {rows}; \
         CREATE TABLE zz_n (id INTEGER, v TEXT, n REAL, ok INTEGER); INSERT INTO zz_n {rows}; \
         CREATE VIEW zz_v AS SELECT * FROM zz_k WHERE id % 3 = 0;"
    ));
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let tables = [("zz_k", Kind::Table), ("zz_n", Kind::Table), ("zz_v", Kind::View)];
    for (format, name) in [(ExportFormat::Csv, "csv"), (ExportFormat::Parquet, "parquet")] {
        let out = dir.0.join(format!("job-{name}"));
        export_tables(&mut app, &mut rx, "main", &tables, format, &out).await;
        let job = app.tables_export().unwrap();
        let states: Vec<&TableState> = job.tables.iter().map(|t| &t.state).collect();
        assert!(states.iter().all(|t| matches!(t, TableState::Done { .. })), "{states:?}");
        assert_eq!(job.tables.iter().map(|t| t.keyset).collect::<Vec<_>>(), [Some(true), Some(false), Some(false)]);
        for (table, _) in &tables {
            let job_file = std::fs::read(out.join(format!("{table}.{name}"))).unwrap();
            let tab =
                tab_file(&mut app, &mut rx, "main", table, name, &dir.0.join(format!("tab-{table}.{name}"))).await;
            assert!(job_file == tab, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    // As SQL the explorer writes what the tab does, too.
    for (format, name, tables) in
        [(ExportFormat::SqlInsert, "insert", &tables[..2]), (ExportFormat::SqlUpdate, "update", &tables[..1])]
    {
        let out = dir.0.join(format!("job-{name}"));
        export_tables(&mut app, &mut rx, "main", tables, format, &out).await;
        let job = app.tables_export().unwrap();
        assert!(job.tables.iter().all(|t| matches!(t.state, TableState::Done { .. })), "{:?}", job.tables[0].state);
        for (table, _) in tables {
            let job_file = std::fs::read(out.join(format!("{table}.sql"))).unwrap();
            let path = dir.0.join(format!("tab-{table}-{name}.sql"));
            let tab = tab_file(&mut app, &mut rx, "main", table, name, &path).await;
            assert!(!tab.is_empty() && job_file == tab, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    let csv = std::fs::read_to_string(dir.0.join("job-csv").join("zz_k.csv")).unwrap();
    assert_eq!(csv.lines().count(), 1_201);
}

/// A value SQLite would store as another one is said at the cell, and one it stores as typed is taken,
/// in a row and in a new one: a `NUMERIC` or `DECIMAL` column keeps a number as a 64-bit whole
/// number or a double, a text column as typed.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_the_library_would_change_is_said_at_the_cell() {
    use stored_live::case;
    let dir = Scratch::new("kept");
    let cases = [
        case("NUMERIC", "12345678901234567.89", None),
        case("DECIMAL(20,2)", "12345678901234567.89", None),
        case("NUMERIC", "12345678901234567890", None),
        case("NUMERIC", "0.1000000000000000055", None),
        case("NUMERIC", "9223372036854775807", Some("9223372036854775807")),
        // A whole number that a double holds is kept as one, with the digits of the double.
        case("NUMERIC", "6.811786198285142e16", None),
        case("NUMERIC", "1e18", Some("1000000000000000000")),
        case("NUMERIC", "1.5", Some("1.5")),
        case("DECIMAL(20,2)", "1234567890.12", Some("1234567890.12")),
        case("TEXT", "12345678901234567.89", Some("12345678901234567.89")),
        // A type SQLite does not know keeps text that reads as a number as one, `STRING` too.
        case("STRING", "00123", None),
        case("DATETIME", "0830", None),
        case("STRING", "123", Some("123")),
        case("STRING", "a0123", Some("a0123")),
        case("VARCHAR(9)", "00123", Some("00123")),
        // The text counts in a column that is not one of numbers by its name: a phone number, a
        // version, a space.
        case("STRING", "+821012345678", None),
        case("STRING", "1.50", None),
        case("STRING", " 5", None),
        case("DATETIME", "5 ", None),
        case("STRING", "1e5", None),
        case("TEXT", "+821012345678", Some("+821012345678")),
        case("NUMERIC", "1.50", Some("1.5")),
        // What the grid shows of a number goes back in.
        case("STRING", "1.5", Some("1.5")),
        case("STRING", "-7", Some("-7")),
        case("STRING", "1e300", Some("1e300")),
        case("STRING", "1.5e-7", Some("1.5e-7")),
        case("STRING", "1.2345678901234567e19", Some("1.2345678901234567e19")),
        case("NUMERIC", "1.2345678901234567e19", Some("1.2345678901234567e19")),
        stored_live::long("TEXT"),
        stored_live::long_without_key("TEXT"),
    ];
    let path = dir.db(&format!("{};", stored_live::create("zz_kept_", &cases, |_| "NULL").join("; ")));
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let wrong = stored_live::wrong(&mut app, &mut rx, "zz_kept_", &cases).await;
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Which texts the check takes for a column of an unknown type is what the library itself keeps:
/// 40,000 texts that are numbers, or nearly, are put into a `STRING` column by the library, and a text
/// is taken when the driver then shows it as it was.
#[test]
fn a_text_column_by_another_name_is_judged_as_the_library_stores_it() {
    use datarig_core::driver::ValueKind;
    use datarig_core::driver::structure::{ColumnFill, StructureColumn};
    use datarig_core::edit::{Exactness, TableColumn, check_input};
    let column = StructureColumn {
        name: "v".into(),
        type_name: "STRING".into(),
        not_null: false,
        default: None,
        fill: ColumnFill::Default,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    };
    let column = TableColumn { column, kind: ValueKind::Other, exact: Exactness::Exact, repeated: false };
    let mut state = 1080u64;
    let mut dice = move |below: u64| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % below
    };
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t (v STRING)").unwrap();
    let (mut taken, mut wrong) = (0, Vec::new());
    for _ in 0..40_000 {
        let mut text = String::new();
        text.push_str(["", "", "", "", " ", "\t", "\n"][dice(7) as usize]);
        text.push_str(["", "", "-", "+"][dice(4) as usize]);
        (0..dice(21)).for_each(|_| text.push(char::from(b'0' + dice(10) as u8)));
        if dice(2) == 0 {
            text.push('.');
            (0..dice(5)).for_each(|_| text.push(char::from(b'0' + dice(10) as u8)));
        }
        if dice(4) == 0 {
            text.push_str(["e", "E", "e-", "e+"][dice(4) as usize]);
            text.push_str(&dice(25).to_string());
        }
        text.push_str(["", "", "", "", "", " ", "x"][dice(7) as usize]);
        conn.execute("DELETE FROM t", []).unwrap();
        conn.execute("INSERT INTO t VALUES (?1)", [&text]).unwrap();
        let shown = conn
            .query_row("SELECT v FROM t", [], |r| {
                Ok(match r.get_ref(0)? {
                    rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                    rusqlite::types::ValueRef::Real(f) => format!("{f:?}"),
                    other => other.as_str().unwrap().to_string(),
                })
            })
            .unwrap();
        let takes = |s: &str| check_input(datarig_core::sql::dialect::Dialect::Sqlite, &column, s).is_ok();
        if takes(&text) != (shown == text) {
            wrong.push(format!("{text:?} is kept as {shown:?}, taken: {}", takes(&text)));
        }
        // What is shown always goes back in.
        if !takes(&shown) {
            wrong.push(format!("{shown:?}, as shown, is not taken"));
        }
        taken += usize::from(takes(&text));
    }
    assert!(wrong.is_empty(), "{} wrong: {:#?}", wrong.len(), &wrong[..wrong.len().min(20)]);
    assert!((5_000..35_000).contains(&taken), "both ways: {taken}");
}

/// A row cloned from one the grid shows is taken as it is: numbers the library made of text in a
/// column of an unknown type, with an exponent too, are the same in the new row.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloned_row_holds_what_the_grid_shows() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    use datarig_tui::app::{Focus, Results};
    let dir = Scratch::new("clone-shown");
    let path = dir.db(
        "CREATE TABLE t (id int NOT NULL PRIMARY KEY, a STRING, b DATETIME, c NUMERIC);
         INSERT INTO t VALUES (1, 1e300, 1.5e-7, 12345678901234567890), (2, '+82', ' 1.50 ', '007'), (3, 'x', -0.0, NULL);",
    );
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    follow_live::rows_of(&mut app, &mut rx, "SELECT * FROM t ORDER BY id").await;
    app.focus = Focus::Results;
    for row in 0..3 {
        let g = &mut app.tab_mut().grid;
        (g.row, g.col, g.anchor) = (row, 1, None);
        app.dispatch(Action::Edit(EditAction::CloneRow));
        pump(&mut app, &mut rx, 10, |a| match &a.tab().results {
            Results::Rows(rs) => rs.edit.batch.counts().total() > row,
            _ => false,
        })
        .await;
    }
    let invalid = app.shown_invalid().map(|i| i.cells.clone()).unwrap_or_default();
    assert!(invalid.is_empty(), "{invalid:?}");
}

/// A statement of a run of several that fails after it showed rows is the one said to have failed,
/// not the one after it, which does not run.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_that_fails_after_its_first_rows_is_the_one_named() {
    use datarig_tui::app::runlog::StatementOutcome;
    let dir = Scratch::new("fails");
    let path = dir.db("CREATE TABLE t(id INTEGER PRIMARY KEY);");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    // `abs` of the smallest whole number has no answer: an error at row 5000.
    let fails = "WITH RECURSIVE d(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM d WHERE n < 9000) \
                 SELECT abs(CASE n WHEN 5000 THEN -9223372036854775807 - 1 ELSE n END) FROM d";
    app.run(vec![fails.into(), "SELECT 2".into()]);
    pump(&mut app, &mut rx, 30, idle).await;
    let run: Vec<_> = app.tab().exec.run.statements.iter().map(|s| s.outcome.clone()).collect();
    let status = said(&app);
    assert!(matches!(&run[0], StatementOutcome::Failed(_)), "{run:?} / {status}");
    assert_eq!(run[1], StatementOutcome::NotRun, "{status}");
    assert!(status.contains("WITH RECURSIVE d(n)"), "{status}");
    assert_eq!(app.tab().result_tabs(), [datarig_tui::app::tabs::ResultKey::first(0)], "its rows stay");
}

/// What a file holds is in the table afterwards as it is (#362): every value the import's checks take
/// for a column of each type, put in alone and among others, and what an export wrote.
#[tokio::test(flavor = "multi_thread")]
async fn the_values_an_import_takes_are_stored_as_they_are() {
    let dir = Scratch::new("import");
    let path = dir.db("CREATE TABLE start (id int)");
    let mut live = import_live::Live::open(import_live::Server {
        driver: &datarig_driver_sqlite::SqliteDriver,
        cfg: profile(&path),
        format: datarig_core::driver::EditFormat::Sqlite,
        d: datarig_core::sql::dialect::Dialect::Sqlite,
        schema: "main",
        single_is_shown_short: false,
        start: &[],
    })
    .await;
    let types = [
        "INTEGER",
        "BIGINT",
        "REAL",
        "DOUBLE",
        "TEXT",
        "VARCHAR(3)",
        "BLOB",
        "",
        "ANY",
        "NUMERIC",
        "DECIMAL(10,2)",
        "DATETIME",
        "BOOLEAN",
        "STRING",
        "JSON",
        "UUID",
        "UNIQUEIDENTIFIER",
    ];
    let mut wrong = live.taken_values_are_kept("t", &types, &|_, _| false).await;
    wrong.extend(live.kept_beside_any_other("b", &types).await);
    for ty in ["TEXT", "TEXT COLLATE NOCASE", "VARCHAR(20)", ""] {
        wrong.extend(live.a_key_finds_what_its_index_does("alike", ty, import_live::ALIKE).await);
    }
    let cases: [(&str, &[&str]); 7] = [
        ("INTEGER", &["9223372036854775807", "-1", "NULL"]),
        ("REAL", &["0.1", "1e300", "-0.0", "5"]),
        ("TEXT", &["'5'", "''", "'a''b'", "char(0)", "'0x41'"]),
        ("BLOB", &["x'00ff'", "x''"]),
        ("NUMERIC", &["1.5", "9223372036854775807", "'abc'"]),
        ("DATETIME", &["'2026-01-02 03:04:05'", "20260102"]),
        ("", &["'abc'", "'1.50'"]),
    ];
    wrong.extend(live.exported_values_come_back("x", &cases, None).await);
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The imports of the database file at `path`.
fn imports(path: &std::path::Path) -> import_live::run::Imports<'static> {
    let server = import_live::Server {
        driver: &datarig_driver_sqlite::SqliteDriver,
        cfg: profile(path),
        format: datarig_core::driver::EditFormat::Sqlite,
        d: datarig_core::sql::dialect::Dialect::Sqlite,
        schema: "main",
        single_is_shown_short: false,
        start: &[],
    };
    import_live::run::Imports { server, startup: Vec::new() }
}

/// An import puts every row into the table or none (#362), whatever stops it.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_puts_in_every_row_or_none() {
    let dir = Scratch::new("import-all");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    let words = import_live::run::Words {
        begin: "BEGIN IMMEDIATE",
        wait_briefly: "",
        hold: &|_| vec!["BEGIN EXCLUSIVE".into()],
        let_go: "ROLLBACK",
        trigger: &|t, g, word| {
            format!(
                "CREATE TRIGGER {g} AFTER INSERT ON {0} BEGIN UPDATE {0} SET v = '{word}' WHERE n = NEW.n; END",
                t.rsplit('.').next().unwrap()
            )
        },
        no_trigger: &|_, g| format!("DROP TRIGGER {g}"),
        reads: None,
        read_only: true,
        server: false,
    };
    import_live::run::all_or_none(&im, &words, "t_").await;
    let drop_index = |_: &str, i: &str| format!("DROP INDEX {i}");
    import_live::skip::leaves_out_what_is_there(&im, &words, &drop_index, "s_").await;
}

/// The values of a JSON file (#1109).
#[tokio::test(flavor = "multi_thread")]
async fn the_values_of_a_json_file_are_stored_as_they_are() {
    use import_live::json::Want::{Is, Nested, No, Null};
    let dir = Scratch::new("import-json");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    let cases: &[(&str, &[_])] = &[
        (
            "INTEGER",
            &[
                ("9007199254740993", Is("9007199254740993")),
                ("1.0", Is("1")),
                ("2e3", Is("2000")),
                ("null", Null),
                ("1.5", No),
                ("[1]", Nested),
            ],
        ),
        ("BOOLEAN", &[("true", Is("1")), ("false", Is("0"))]),
        ("REAL", &[("0.5", Is("0.5")), ("1e3", Is("1000.0"))]),
        ("DECIMAL(10,2)", &[("1.5", Is("1.5")), ("12345678901234567.89", No)]),
        (
            "TEXT",
            &[("1.50", Is("1.50")), ("true", Is("true")), ("\"\\ud55c\\n\\\"\"", Is("\u{d55c}\n\"")), ("{}", Nested)],
        ),
        ("JSON", &[("\"{}\"", Is("{}")), ("{}", Nested)]),
        ("BLOB", &[("\"0x41\"", Is("0x41"))]),
    ];
    import_live::json::values_are_kept(&im, "a", cases).await;
    // Where SQLite keeps the kind of a value, a number of the file stays a number and a text a text.
    for (name, column, options) in [("bare", "v", ""), ("blobs", "v BLOB", ""), ("anys", "v ANY", " STRICT")] {
        im.sql(&format!("CREATE TABLE {name} (n INTEGER PRIMARY KEY, v0){options}").replace("v0", column)).await;
        let mut values = vec![("5", "integer 5"), ("1.50", "real 1.5"), ("1e3", "real 1000.0"), ("null", "null -")];
        // Text for a `BLOB` column is bytes, or none it takes.
        if name != "blobs" {
            values.extend([("\"5\"", "text 5"), ("\"1.50\"", "text 1.50")]);
        }
        let file: String = (1..).zip(&values).map(|(n, (raw, _))| format!("{{\"n\":{n},\"v\":{raw}}}\n")).collect();
        assert_eq!(import_live::json::import(&im, name, &file).await, Ok(values.len() as u64));
        let held = im.sql(&format!("SELECT typeof(v) || ' ' || coalesce(v, '-') FROM {name} ORDER BY n")).await;
        assert_eq!(
            held,
            values.iter().map(|(_, held)| vec![import_live::run::text(held)]).collect::<Vec<_>>(),
            "{name}"
        );
    }
    import_live::json::missing_keys_are_defaults(&im, "a", "text DEFAULT CURRENT_TIMESTAMP").await;
    // A default is what the library gives a row that leaves the column out, however it is written.
    // `v` and `n` are columns, too, whose values are not meant.
    let defaults = [
        "bare",
        "random",
        "n",
        "\"n\"",
        "[a b]",
        "`b``t`",
        "\"d q\"",
        "'it''s'",
        "(5 -- c\n)",
        "(5 /* c */)",
        "-5",
        "TRUE",
        "x'41'",
        "(1 + 2)",
        "1e3",
        "NULL",
    ];
    for (i, default) in defaults.iter().enumerate() {
        let name = format!("d{i}");
        im.sql(&format!("CREATE TABLE {name} (n INTEGER PRIMARY KEY, v DEFAULT {default})")).await;
        let file = "{\"n\":1}\n{\"n\":2,\"v\":\"x\"}";
        assert_eq!(import_live::json::import(&im, &name, file).await, Ok(2), "{default}");
        im.sql(&format!("INSERT INTO {name} (n) VALUES (3)")).await;
        // A cell that is set to it in the grid.
        let read = im.facts(&name).await.unwrap().structure.columns[1].clone();
        let c = datarig_core::edit::TableColumn {
            column: read,
            kind: datarig_core::driver::ValueKind::Other,
            exact: datarig_core::edit::Exactness::Exact,
            repeated: false,
        };
        let sql = datarig_core::edit::format(datarig_core::driver::EditFormat::Sqlite);
        let set = sql.value(&c, &datarig_core::edit::Value::Default);
        im.sql(&format!("INSERT INTO {name} (n, v) VALUES (4, 'x')")).await;
        im.sql(&format!("UPDATE {name} SET v = {set} WHERE n = 4")).await;
        let held = im.sql(&format!("SELECT typeof(v), quote(v) FROM {name} WHERE n <> 2 ORDER BY n")).await;
        assert_eq!((&held[0], &held[2]), (&held[1], &held[1]), "{default}");
    }
    import_live::json::an_export_comes_back(
        &im,
        "a",
        &[
            ("INTEGER", &["1", "-9223372036854775808"]),
            ("REAL", &["0.1", "1e300"]),
            ("TEXT", &["'{\"a\":1}'", "'null'", "''", "'1.50'"]),
            ("BLOB", &["x'00FF'"]),
            ("NUMERIC", &["1.5", "7"]),
        ],
    )
    .await;
}

/// What a table of SQLite's may do to the rows of an import: a trigger that leaves one out or rolls
/// back, a key that would replace the row that has it, a foreign key looked at by the commit.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_into_a_table_with_rules_of_its_own_puts_in_every_row_or_none() {
    use datarig_core::driver::{DbError, ImportError};
    use import_live::run::{ROWS, rows, text};
    let dir = Scratch::new("import-rules");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    let file = rows(ROWS);

    im.new_table("skips").await;
    im.sql(
        "CREATE TRIGGER skip BEFORE INSERT ON skips WHEN NEW.n = 7 \
         BEGIN SELECT RAISE(IGNORE); END",
    )
    .await;
    let failure = im.nothing_in("skips", im.import("skips", &file).await).await;
    assert_eq!(failure.why, ImportError::Rows { sent: 1000, answered: 999 });

    im.new_table("rolls").await;
    im.sql(
        "CREATE TRIGGER roll BEFORE INSERT ON rolls WHEN NEW.n = 1500 \
         BEGIN SELECT RAISE(ROLLBACK, 'no'); END",
    )
    .await;
    let failure = im.nothing_in("rolls", im.import("rolls", &file).await).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    assert_eq!(failure.at, Some((1001, 2000)));

    im.sql("CREATE TABLE replaces (n int NOT NULL UNIQUE ON CONFLICT REPLACE, v text)").await;
    im.sql("INSERT INTO replaces VALUES (5, 'before')").await;
    let failure = im.nothing_in("replaces", im.import("replaces", &file).await).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    assert_eq!(im.sql("SELECT v FROM replaces").await, [[text("before")]]);

    im.sql("CREATE TABLE parent (id int PRIMARY KEY)").await;
    im.sql("INSERT INTO parent VALUES (0)").await;
    im.sql("CREATE TABLE child (n int PRIMARY KEY, p int REFERENCES parent DEFERRABLE INITIALLY DEFERRED)").await;
    im.sql("INSERT INTO child VALUES (0, 0)").await;
    let failure = im.nothing_in("child", im.import("child", &[vec![text(1), text(9)]]).await).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    assert_eq!(failure.at, None, "the commit was refused, not a statement");
}

/// Rows that take the library long are not tried past the time a search has.
#[tokio::test(flavor = "multi_thread")]
async fn the_search_for_a_refused_row_ends_in_time() {
    use import_live::run::text;
    use std::time::Instant;
    let dir = Scratch::new("import-slow");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    // Of the row's own, as the library works out what is the same for each row once.
    let slow = |bytes: u64, n: &str| format!("length(replace(hex(zeroblob({bytes} + {n})), '0', '11')) > 0");
    // A check that takes about a fifth of a second for each row on this machine, which is how long the library
    // may take to see that the time is over. The tries are of 20, 30, 35 rows and more.
    let mut bytes = 1_000_000;
    for _ in 0..4 {
        let mut session = im.session().await;
        let start = Instant::now();
        session.must(&format!("SELECT {}", slow(bytes, "1"))).await;
        bytes = (bytes as f64 * 0.2 / start.elapsed().as_secs_f64()) as u64;
    }
    im.sql(&format!("CREATE TABLE slow (n int PRIMARY KEY, v text, CHECK ({}))", slow(bytes, "n"))).await;
    im.sql("INSERT INTO slow VALUES (0, 'before')").await;
    let file: Vec<_> = (1..40).chain([0]).map(|n| vec![text(n), text("v")]).collect();
    let (plan, statements) = im.ready("slow", &file).await;
    let mut going = im.start(plan).await;
    going.send(&statements[0]).await;
    going.searching().await;
    let start = Instant::now();
    let failure = im.nothing_in("slow", going.answer().await).await;
    let took = start.elapsed();
    assert_eq!((failure.at, failure.row), (Some((1, 40)), None), "{took:?}");
    assert!((9.5..11.5).contains(&took.as_secs_f64()), "{took:?}");
}

/// A `STRICT` table's `ANY` column keeps the text of the file, which another table's makes a number
/// of (the checks refuse it there).
#[tokio::test(flavor = "multi_thread")]
async fn an_import_keeps_text_that_reads_as_a_number_in_a_strict_table() {
    use import_live::run::text;
    let dir = Scratch::new("import-any");
    let im = imports(&dir.db("CREATE TABLE s (n int PRIMARY KEY, v ANY) STRICT"));
    assert_eq!(im.import("s", &[vec![text(1), text("001")]]).await, Ok(1));
    assert_eq!(im.sql("SELECT v, typeof(v) FROM s").await, [[text("001"), text("text")]]);
}

/// Not a test of its own: the process [`an_import_waits_for_a_file_another_process_holds`] starts,
/// which holds the write lock of the file it is given until its input ends.
#[test]
fn a_process_that_holds_a_file() {
    let Ok(path) = std::env::var("DATARIG_TEST_HOLD_FILE") else { return };
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE; INSERT INTO held VALUES (1, 'other')").unwrap();
    std::fs::write(std::env::var("DATARIG_TEST_HELD_FILE").unwrap(), "").unwrap();
    let _ = std::io::stdin().read_line(&mut String::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_waits_for_a_file_another_process_holds() {
    use datarig_core::driver::{DbError, ImportError};
    use import_live::run::rows;
    let dir = Scratch::new("import-held");
    let path = dir.db("CREATE TABLE start (id int)");
    let im = imports(&path);
    im.new_table("held").await;
    let (plan, statements) = im.ready("held", &rows(10)).await;
    let held = dir.0.join("held");
    let mut other = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_process_that_holds_a_file"])
        .env("DATARIG_TEST_HOLD_FILE", &path)
        .env("DATARIG_TEST_HELD_FILE", &held)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !held.exists() {
        assert!(start.elapsed().as_secs() < 30, "the other process holds the file");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let got = im.run(plan.clone(), &statements).await;
    let failure = im.nothing_in("held", got).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::LockTimeout(_))), "{failure:?}");
    // The other process ends without a commit while the import waits: its rows go in.
    let mut going = im.start(plan).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(other.stdin.take());
    other.wait().unwrap();
    going.send(&statements[0]).await;
    going.end(10).await;
    assert_eq!(going.answer().await, Ok(10));
    assert_eq!(im.rows_in("held").await, 11);
}

/// A file goes through the import's dialog into a table, and the export of the table writes the file
/// again, byte for byte (#362). A `decimal` column of SQLite would keep `1.50` as 1.5: text here.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_comes_back_from_a_table_as_it_was() {
    let dir = Scratch::new("import-round");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    import_live::round::a_file_comes_back(&im, "t", "text", "text").await;
}

/// Through the whole app (#1109): the rows of a table, exported as JSON Lines and imported into another table
/// of the same columns, are the same there, value for value and kind for kind; its export is the same file.
#[tokio::test(flavor = "multi_thread")]
async fn a_json_file_brings_each_value_back_as_the_kind_it_was() {
    let dir = Scratch::new("import-round-kinds");
    let columns = "id INTEGER PRIMARY KEY, u, b BLOB, n NUMERIC, d DECIMAL(10,2), ok BOOLEAN, t TEXT, r REAL";
    let path = dir.db(&format!(
        "CREATE TABLE a({columns}); CREATE TABLE b({columns});
         INSERT INTO a VALUES
           (1, 5, 5, 5, 1.5, 1, 5, 5),
           (2, '5', X'35FF', 0.1, 12.25, 0, '05', 0.1),
           (3, 1.5, 0.1, 1e300, NULL, NULL, 'x', 5e-324),
           (4, 9007199254740993, -1, 9223372036854775807, -3, 1, '', 1.7976931348623157e308),
           (5, 'two' || char(10) || 'lines', X'', NULL, 0, 0, NULL, 0.30000000000000004),
           (6, NULL, NULL, -7, 100, 1, '\u{d55c}\u{ae00} \"q\"', -2.0);
         CREATE TABLE sa(id INTEGER PRIMARY KEY, v ANY) STRICT; CREATE TABLE sb(id INTEGER PRIMARY KEY, v ANY) STRICT;
         INSERT INTO sa VALUES (1, 5), (2, '5'), (3, 0.1), (4, 'x'), (5, 2.0), (6, NULL);"
    ));
    let im = imports(&path);
    for (from, to) in [("a", "b"), ("sa", "sb")] {
        import_live::round::a_table_goes_into_another(&im, &dir.0, (from, to), 6).await;
        let rows = |t: &str| held(&path, &format!("SELECT * FROM {t} ORDER BY id"));
        assert_eq!(rows(to), rows(from));
    }
}

/// Which keys of a table the check of a file looks at: what goes in is not refused before.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_compares_the_keys_that_hold_for_every_row() {
    let dir = Scratch::new("import-twice");
    let im = imports(&dir.db("CREATE TABLE k (a INTEGER PRIMARY KEY, b int UNIQUE, c int, d text, UNIQUE (c, d));
         CREATE UNIQUE INDEX part ON k (c) WHERE c > 0;
         CREATE UNIQUE INDEX low ON k (lower(d));
         CREATE TABLE w (a text, b int, PRIMARY KEY (b, a)) WITHOUT ROWID;
         CREATE TABLE g (n int PRIMARY KEY, v text);
         CREATE TRIGGER t AFTER INSERT ON g BEGIN DELETE FROM g WHERE n = NEW.n; END;"));
    assert_eq!(im.keys_of("k").await, ["a", "b", "c,d"]);
    assert_eq!(im.keys_of("w").await, ["b,a"]);
    // The first row is gone when the second comes.
    assert!(im.keys_of("g").await.is_empty());
}

/// A key whose own conflict clause would put a row in the place of another, or leave it out, is looked at as every
/// other. No row is lost without the check either: the import's statements do not follow such a clause.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_loses_no_row_to_a_conflict_clause() {
    use import_live::run::{rows, text};
    let dir = Scratch::new("import-conflict");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    for (name, columns) in [
        ("a", "n INTEGER PRIMARY KEY ON CONFLICT REPLACE, v text"),
        ("b", "n INTEGER PRIMARY KEY ON CONFLICT IGNORE, v text"),
        ("c", "n text PRIMARY KEY ON CONFLICT REPLACE, v text"),
        ("d", "n text PRIMARY KEY ON CONFLICT IGNORE, v text"),
        ("e", "n int UNIQUE ON CONFLICT REPLACE, v text"),
        ("f", "n int UNIQUE ON CONFLICT IGNORE, v text"),
    ] {
        im.sql(&format!("CREATE TABLE {name} ({columns})")).await;
        im.sql(&format!("INSERT INTO {name} VALUES (0, 'before')")).await;
        assert_eq!(im.keys_of(name).await, ["n"], "{columns}");
        let mut twice = rows(9);
        twice.push(vec![text(9), text("again")]);
        im.nothing_in(name, im.import(name, &twice).await).await;
        assert_eq!(im.import(name, &rows(9)).await, Ok(9), "{columns}");
    }
}

/// Most types of SQLite are only names: what a column keeps follows from its affinity, or from the table being
/// `STRICT`. Two values the check calls the same key are refused by the library, and two ways to write a UUID are two
/// keys in a column that is only named so.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_does_not_take_a_type_that_is_only_a_name_at_its_word() {
    use datarig_core::driver::ImportError;
    use import_live::run::text;
    let dir = Scratch::new("import-names");
    let im = imports(&dir.db("CREATE TABLE start (id int)"));
    let uuid = ["a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11"];
    let names = [
        "UUID",
        "GUID",
        "UNIQUEIDENTIFIER",
        "DECIMAL(10,2)",
        "NUMERIC",
        "BOOLEAN",
        "DATE",
        "STRING",
        "",
        "INTEGER",
        "BIGINT",
        "REAL",
        "TEXT",
        "BLOB",
    ];
    let strict = ["ANY", "TEXT", "INT", "INTEGER", "REAL"];
    let types = names.iter().map(|t| (*t, "")).chain(strict.iter().map(|t| (*t, " STRICT")));
    let mut called_the_same = 0;
    for (k, (ty, strict)) in types.enumerate() {
        for (j, pair) in [
            uuid,
            ["1.0", "1"],
            ["1.50", "1.5"],
            ["1e2", "100"],
            ["-0", "0"],
            ["007", "7"],
            ["+7", "7"],
            ["9007199254740993.0", "9007199254740993"],
            ["a", "A"],
            ["1.001", "1.002"],
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("t{k}_{j}");
            im.sql(&format!("CREATE TABLE {name} (n INTEGER PRIMARY KEY, v {ty} UNIQUE){strict}")).await;
            assert_eq!(im.keys_of(&name).await, ["n", "v"], "{ty}{strict}");
            let two = [vec![text(1), text(pair[0])], vec![text(2), text(pair[1])]];
            // `None`: the checks refuse a value of them.
            let Some(same) = im.same_key(&name, &two, 1).await else { continue };
            let got = im.import(&name, &two).await;
            if same {
                called_the_same += 1;
                let failure = got.expect_err(&format!("{ty}{strict} takes {pair:?}"));
                assert!(matches!(failure.why, ImportError::Db(_)), "{failure:?}");
            } else if pair == uuid {
                assert_eq!(got, Ok(2), "{ty}{strict}");
            }
        }
    }
    assert!(called_the_same > 0);
}

/// Whether a row's key is there is said as the key's index says it, for every type that is asked for; and which keys are
/// not asked for.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_asks_for_a_key_as_its_index_does() {
    use import_live::run::text;
    let dir = Scratch::new("import-ask");
    let path = dir.db("CREATE TABLE start (id int)");
    let im = imports(&path);
    let types = [
        "INTEGER",
        "BIGINT",
        "TEXT",
        "TEXT COLLATE NOCASE",
        "TEXT COLLATE RTRIM",
        "VARCHAR(20)",
        "BLOB",
        "",
        "ANY",
        "NUMERIC",
        "DECIMAL(10,2)",
        "DATETIME",
        "BOOLEAN",
        "UUID",
        "REAL",
    ];
    let mut live = import_live::Live::open(imports(&path).server).await;
    let (wrong, not_asked) = live.asking_says_what_the_index_does("t", &types).await;
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    assert_eq!(not_asked, ["REAL"]);
    let asked: Vec<&str> = types.iter().copied().filter(|t| !not_asked.iter().any(|n| n == t)).collect();
    import_live::skip::every_key_is_answered(&im, "e", &asked).await;

    im.sql("CREATE TABLE m (a int, b text, c text, UNIQUE (c, a, b))").await;
    im.sql("INSERT INTO m VALUES (0, 'x', 'z'), (999, 'x', 'z')").await;
    let many: Vec<_> = (0..1000).map(|i| vec![text(i), text("x"), text("z")]).collect();
    let want: Vec<bool> = (0..1000).map(|i| i == 0 || i == 999).collect();
    assert_eq!(im.there("m", &[2, 0, 1], &many).await, want);

    // An index of another collation than the column's: it takes `a` beside `A`, which are the same in the column.
    im.sql("CREATE TABLE k (a INTEGER PRIMARY KEY, b TEXT COLLATE NOCASE UNIQUE, c TEXT, d TEXT COLLATE NOCASE)").await;
    im.sql("CREATE UNIQUE INDEX k1 ON k (d COLLATE BINARY)").await;
    im.sql("CREATE UNIQUE INDEX k2 ON k (c COLLATE NOCASE)").await;
    im.sql("CREATE UNIQUE INDEX k3 ON k (d DESC)").await;
    im.sql("CREATE UNIQUE INDEX k4 ON k (c) WHERE c > 'a'").await;
    im.sql("CREATE UNIQUE INDEX k5 ON k (lower(c))").await;
    let want = ["Expression", "OtherRules", "OtherRules", "Partial", "a", "b", "d"];
    assert_eq!(im.asked_keys("k", &[0, 1, 2, 3]).await, want);
    im.sql("CREATE TRIGGER g AFTER INSERT ON k BEGIN SELECT 1; END").await;
    let want = ["OtherRules", "OtherRules", "Partial", "Trigger", "Trigger", "Trigger", "Trigger"];
    assert_eq!(im.asked_keys("k", &[0, 1, 2, 3]).await, want);
}

/// A file another program left with an unfinished transaction: it connects, and the status line
/// and the Messages of the next run say, once, that the transaction was rolled back.
#[tokio::test]
async fn a_transaction_another_program_left_is_undone_and_said_once() {
    let dir = Scratch::new("left");
    let live = dir.db("CREATE TABLE t(a); INSERT INTO t VALUES ('kept');");
    // The file and its journal as a program killed in the transaction leaves them.
    let other = rusqlite::Connection::open(&live).unwrap();
    other
        .execute_batch(
            "PRAGMA cache_size = 10; BEGIN; UPDATE t SET a = 'lost';
             WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 3000)
             INSERT INTO t SELECT randomblob(500) FROM c;",
        )
        .unwrap();
    let journal = |p: &std::path::Path| std::path::PathBuf::from(format!("{}-journal", p.display()));
    let left = live.with_file_name("left.db");
    std::fs::copy(&live, &left).unwrap();
    std::fs::copy(journal(&live), journal(&left)).unwrap();
    let (mut app, mut rx) = app_with(profile(&left));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let undone = |m: &datarig_i18n::Msg| matches!(m, datarig_i18n::Msg::DbUnfinishedRolledBack { .. });
    pump(&mut app, &mut rx, 10, |a| a.status.as_ref().is_some_and(|n| undone(&n.msg))).await;
    for (sql, said) in [("SELECT group_concat(a) FROM t", 1), ("SELECT 1", 0)] {
        app.run(vec![sql.into()]);
        pump(&mut app, &mut rx, 10, |a| idle(a) && cell(a).is_some()).await;
        let notes = app.tab().exec.run.notes.iter().filter(|n| undone(&n.msg)).count();
        assert_eq!(notes, said, "{sql}: {:?}", app.tab().exec.run.notes);
        if said == 1 {
            assert_eq!(cell(&app).as_deref(), Some("kept"));
        }
    }
}

/// In a transaction the user began, a statement the library would ignore there without a word is
/// refused before it runs, naming what ends the transaction; it runs once that ended.
#[tokio::test]
async fn a_pragma_a_transaction_would_ignore_is_refused_there() {
    let dir = Scratch::new("ignored");
    let (mut app, mut rx) = app_with(profile(&dir.db("CREATE TABLE t(a);")));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    app.run(vec!["BEGIN".into(), "PRAGMA foreign_keys = OFF".into()]);
    // The run itself would open the transaction: there is none to end first.
    let refused = |app: &App| format!("{:?}", app.status) + &format!("{:?}", app.transient);
    assert!(refused(&app).contains("TxNoTxBlockInRun"), "{}", refused(&app));
    app.run(vec!["BEGIN".into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && a.tab().exec.user_tx()).await;
    app.run(vec!["PRAGMA foreign_keys = OFF".into()]);
    assert!(!app.tab_busy(app.tab().id), "nothing was sent");
    let said = refused(&app);
    assert!(said.contains("TxNoTxBlockRefused") && said.contains("Space x c"), "{said}");
    app.run(vec!["COMMIT".into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && !a.tab().exec.user_tx()).await;
    app.run(vec!["PRAGMA foreign_keys = OFF".into()]);
    pump(&mut app, &mut rx, 10, idle).await;
    app.run(vec!["PRAGMA foreign_keys".into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("0"));
}

/// Whether another process can write to the file at `path`: this test program, run again.
#[cfg(unix)]
fn other_process_writes(path: &std::path::Path) -> bool {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["a_process_that_writes_to_a_file", "--exact", "--test-threads=1"])
        .env("DATARIG_TEST_SQLITE_WRITES", path)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    match status.code() {
        Some(0) => true,
        Some(7) => false,
        other => panic!("{other:?}"),
    }
}

/// The other process, when it is one.
#[test]
fn a_process_that_writes_to_a_file() {
    let Some(path) = std::env::var_os("DATARIG_TEST_SQLITE_WRITES") else { return };
    let conn = rusqlite::Connection::open(PathBuf::from(path)).unwrap();
    conn.busy_timeout(Duration::ZERO).unwrap();
    let locked = conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_err();
    std::process::exit(if locked { 7 } else { 0 });
}

/// The database file opened as a text file, chosen for an import and named to save a console as,
/// while a transaction is open in it: each is refused, says which tab has it, and leaves the lock.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_open_database_is_no_file_to_open_import_or_replace() {
    let dir = Scratch::new("held");
    let path = dir.db("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    let link = dir.0.join("link.db");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    app.run(vec!["BEGIN".into(), "UPDATE t SET a = 2 WHERE a = 1".into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && a.tab().exec.user_tx()).await;
    assert!(!other_process_writes(&path));
    let tab = "a SQLite database that is open in tab 1";
    for file in [&path, &link] {
        command(&mut app, &format!("e {}", file.display()));
        assert!(said(&app).contains(tab), "{}", said(&app));
        assert!(!other_process_writes(&path), "opened as text, the lock is gone");
        command(&mut app, &format!("w {}", file.display()));
        assert!(said(&app).contains(tab), "refused before anything is asked: {}", said(&app));
        assert!(app.overlays.confirm().is_none());
        command(&mut app, &format!("w! {}", file.display()));
        assert!(!other_process_writes(&path), "saved over, the lock is gone");
    }
    key(&mut app, KeyCode::Esc);
    let table = datarig_core::edit::TableRef { schema: "main".into(), name: "t".into() };
    app.open_import(id, None, table);
    type_text(&mut app, &path.display().to_string());
    key(&mut app, KeyCode::Enter);
    let deadline = Instant::now() + Duration::from_secs(10);
    let shown = |a: &App| a.import()?.form.head.as_ref()?.as_ref().err().map(|e| a.import_file_error(e));
    while shown(&app).is_none() {
        assert!(Instant::now() < deadline, "the import does not answer");
        app.pump_import(Duration::from_millis(20));
        while let Ok(ev) = rx.try_recv() {
            app.on_app_event(ev);
        }
    }
    let why = shown(&app).unwrap();
    assert!(why.contains(tab), "{why}");
    assert!(!other_process_writes(&path), "chosen for an import, the lock is gone");
    // Still the same database, and the transaction commits.
    let n: i64 = rusqlite::Connection::open(&path).unwrap().query_row("SELECT a FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

/// Runs `sql` and waits for its answer and what the session says right after it; what its
/// Messages say, in words.
async fn told(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, sql: &[&str]) -> String {
    app.run(sql.iter().map(|s| s.to_string()).collect());
    pump(app, rx, 10, idle).await;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
        app.on_app_event(ev);
    }
    let run = &app.tab().exec.run;
    let errors = run.statements.iter().map(|s| format!("{:?}", s.outcome));
    let notes = run.notes.iter().map(|n| app.i18n.msg(&n.msg).to_string());
    errors.chain(notes).collect::<Vec<_>>().join("\n")
}

/// No server's words for what the library does in this process: a transaction it ended, a file
/// that changed after the transaction's first read, and a file another connection locks.
#[tokio::test]
async fn what_ends_or_stops_a_transaction_is_said_in_sqlites_words() {
    let dir = Scratch::new("words");
    let path = dir.db("PRAGMA journal_mode = WAL; CREATE TABLE t(a);
         CREATE TRIGGER no_nines BEFORE INSERT ON t WHEN new.a = 9 BEGIN SELECT RAISE(ROLLBACK, 'no nines'); END;");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    told(&mut app, &mut rx, &["BEGIN", "INSERT INTO t VALUES (1)"]).await;
    let ended = told(&mut app, &mut rx, &["INSERT INTO t VALUES (9)"]).await;
    assert!(ended.contains("SQLite rolled back the whole transaction: 1 change is gone"), "{ended}");
    assert!(!app.tab().exec.user_tx());

    told(&mut app, &mut rx, &["BEGIN", "SELECT count(*) FROM t"]).await;
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("INSERT INTO t VALUES (2)").unwrap();
    let changed = told(&mut app, &mut rx, &["INSERT INTO t VALUES (3)"]).await;
    assert!(changed.contains("the file changed after this transaction's first read"), "{changed}");
    assert!(app.tab().exec.user_tx(), "it is still open");
    told(&mut app, &mut rx, &["ROLLBACK"]).await;

    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let locked = told(&mut app, &mut rx, &["INSERT INTO t VALUES (3)"]).await;
    assert!(locked.contains("Another connection holds the file's lock"), "{locked}");
    for text in [&ended, &changed, &locked] {
        assert!(!text.contains("server") && !text.contains("deadlock"), "{text}");
    }
}

/// Stopping a write takes the whole transaction with it in SQLite: asked first when it holds
/// earlier changes. A second `Ctrl+C` is no answer, `Enter` lets the write run, and a write that
/// ends before the answer takes the question away.
#[tokio::test]
async fn a_cancel_that_loses_the_transaction_asks_first() {
    use datarig_tui::app::overlay::ConfirmAction;
    let dir = Scratch::new("cancel-asks");
    let path = dir.db("CREATE TABLE t(a);");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let asks = |a: &App| a.overlays.confirm().is_some_and(|c| matches!(c.action, ConfirmAction::CancelWrite { .. }));
    let stopping = |a: &App| a.tab().exec.running.is_some_and(|r| r.cancelling.is_some());
    let rows = |n: &str| {
        format!("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c {n}) INSERT INTO t SELECT x FROM c")
    };
    let endless = rows("");
    // The write is past the library's cache, so it has begun: a cancel that comes before the
    // session began it loses nothing, and the transaction stays (the driver's tests show that).
    let size = || std::fs::metadata(&path).unwrap().len();
    let writing = async |from: u64| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while size() <= from {
            assert!(Instant::now() < deadline, "the write did not begin");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };

    // With nothing before it in the transaction the write is stopped at once.
    told(&mut app, &mut rx, &["BEGIN"]).await;
    let before = size();
    app.run(vec![endless.clone()]);
    writing(before).await;
    ctrl(&mut app, 'c');
    assert!(!asks(&app) && stopping(&app));
    pump(&mut app, &mut rx, 10, |a| idle(a) && !a.tab().exec.user_tx()).await;

    told(&mut app, &mut rx, &["BEGIN", "INSERT INTO t VALUES (1)", "INSERT INTO t VALUES (2)"]).await;
    // A read loses nothing.
    app.run(vec!["WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c".into()]);
    ctrl(&mut app, 'c');
    assert!(!asks(&app) && stopping(&app));
    pump(&mut app, &mut rx, 10, idle).await;
    assert!(app.tab().exec.user_tx());

    let before = size();
    app.run(vec![endless]);
    for _ in 0..2 {
        ctrl(&mut app, 'c');
        assert!(asks(&app) && !stopping(&app), "a second Ctrl+C is no answer");
    }
    key(&mut app, KeyCode::Enter);
    assert!(!asks(&app) && !stopping(&app), "it runs on");
    writing(before).await;
    ctrl(&mut app, 'c');
    key(&mut app, KeyCode::Char('y'));
    assert!(stopping(&app));
    pump(&mut app, &mut rx, 10, |a| idle(a) && !a.tab().exec.user_tx()).await;
    let run = &app.tab().exec.run;
    let notes = run.notes.iter().map(|n| app.i18n.msg(&n.msg).to_string()).collect::<Vec<_>>();
    assert!(
        notes.iter().any(|n| n.contains("SQLite rolled back the whole transaction: 2 changes are gone")),
        "{notes:?}"
    );

    // One that ends first: nothing is stopped, and it stays in the transaction.
    told(&mut app, &mut rx, &["BEGIN", "INSERT INTO t VALUES (1)"]).await;
    app.run(vec![rows("WHERE x < 200000")]);
    ctrl(&mut app, 'c');
    assert!(asks(&app));
    pump(&mut app, &mut rx, 20, |a| !asks(a)).await;
    assert!(idle(&app) && app.tab().exec.user_tx());
    assert!(said(&app).contains("ended before you answered"), "{}", said(&app));
    let n = "SELECT count(*) FROM t";
    app.run(vec![n.into()]);
    pump(&mut app, &mut rx, 10, |a| idle(a) && cell(a).is_some()).await;
    assert_eq!(cell(&app).as_deref(), Some("200001"));
}

/// In a run of several statements the question is about the write that runs now: it counts the
/// run's own writes before it, and goes when that write ends, so no `y` stops a later one.
#[tokio::test]
async fn the_cancel_question_is_about_one_statement_of_the_run() {
    use datarig_tui::app::overlay::ConfirmAction;
    let dir = Scratch::new("cancel-one");
    let path = dir.db("CREATE TABLE t(a);");
    let (mut app, mut rx) = app_with(profile(&path));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let asked = |a: &App| {
        a.overlays.confirm().and_then(|c| match c.action {
            ConfirmAction::CancelWrite { statement, .. } => {
                Some((statement, a.i18n.msg(&c.text).to_string(), a.tab().exec.run.current()))
            }
            _ => None,
        })
    };
    let rows = |n: &str| {
        format!("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c {n}) INSERT INTO t SELECT x FROM c")
    };
    told(&mut app, &mut rx, &["BEGIN", "INSERT INTO t VALUES (1)"]).await;
    app.run(vec!["INSERT INTO t VALUES (2)".into(), rows("WHERE x < 300000"), rows("")]);
    pump(&mut app, &mut rx, 10, |a| a.tab().exec.run.current() == Some(1)).await;
    ctrl(&mut app, 'c');
    let (statement, text, _) = asked(&app).expect("it asks");
    assert_eq!(statement, Some(1));
    assert!(text.contains("2 earlier changes"), "{text}");
    // The write ended and the endless one runs: the question is gone, and `y` stops nothing.
    pump(&mut app, &mut rx, 30, |a| a.tab().exec.run.current() == Some(2)).await;
    assert_eq!(asked(&app), None);
    assert!(said(&app).contains("ended before you answered"), "{}", said(&app));
    key(&mut app, KeyCode::Char('y'));
    assert!(app.tab().exec.running.is_some_and(|r| r.cancelling.is_none()));
    // Asked again, about that one (`Esc`: the `y` is the editor's now, and waits for a motion).
    key(&mut app, KeyCode::Esc);
    ctrl(&mut app, 'c');
    let (statement, text, _) = asked(&app).expect("it asks");
    assert_eq!(statement, Some(2));
    assert!(text.contains("3 earlier changes"), "{text}");
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 30, idle).await;
}

/// The status bar says that the open transaction locks the file, and a write in another tab that
/// waited for that lock names the tab that holds it.
#[tokio::test]
async fn a_tab_that_holds_the_file_is_named() {
    let dir = Scratch::new("holder");
    let (mut app, mut rx) = app_with(profile(&dir.db("CREATE TABLE t(a);")));
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    told(&mut app, &mut rx, &["BEGIN", "SELECT 1"]).await;
    assert!(!app.tx_status().unwrap().contains("file locked"), "it only reads: {:?}", app.tx_status());
    told(&mut app, &mut rx, &["INSERT INTO t VALUES (1)"]).await;
    assert!(app.tx_status().unwrap().contains("file locked"), "{:?}", app.tx_status());
    app.dispatch(datarig_tui::app::action::Action::NewTab);
    app.tab_mut().profile = Some(id);
    let held = told(&mut app, &mut rx, &["INSERT INTO t VALUES (2)"]).await;
    assert!(held.contains("Tab 1's open transaction holds the file's lock"), "{held}");
    app.tabs.iter_mut().for_each(|t| t.exec.file_locked = false);
    let held = told(&mut app, &mut rx, &["INSERT INTO t VALUES (2)"]).await;
    assert!(held.contains("Another connection holds the file's lock"), "another program's: {held}");
}

/// A typed `COMMIT` that waits for a reader, and the tab is closed: waited for, the changes are in
/// the file; stopped, they are not, also after the reader is gone.
#[tokio::test]
async fn leaving_while_a_commit_waits_does_what_was_answered() {
    use datarig_core::policy::Policy;
    use datarig_tui::app::action::Action;
    let ways = [Action::CloseTab, Action::Quit, Action::DisconnectCurrent];
    // What is answered (`s`: to wait, then `Ctrl+C`), whether the commit was typed, the rows after.
    let answers = [('c', true, 2), ('r', true, 1), ('s', true, 1), ('c', false, 2), ('r', false, 1), ('s', false, 1)];
    // The same after the user looked at the time of the wait, or set it.
    let pragmas = ["SELECT 1", "PRAGMA busy_timeout", "PRAGMA busy_timeout = 19000"];
    let cases = ways.into_iter().flat_map(|w| answers.map(|a| (w, a)));
    for (n, (way, (answer, typed, rows))) in cases.enumerate().flat_map(|(n, c)| [(n, c), (n + 1, c)]) {
        let pragma = pragmas[n % 3];
        let dir = Scratch::new("commit-waits");
        let path = dir.db("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        let one = ConnectionConfig { policy: Some("slow".into()), ..profile(&path) };
        let mut cfg = Config { connections: vec![one], ..Config::default() };
        cfg.policies.insert("slow", Policy { lock_wait: Some(Some(Duration::from_secs(20))), ..Policy::default() });
        let mut app = App::new(&cfg, None, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
        let (tx, mut rx) = unbounded_channel();
        app.start(tx, Startup::Normal);
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
        told(&mut app, &mut rx, &["BEGIN", pragma, "INSERT INTO t VALUES (2)"]).await;
        let reader = rusqlite::Connection::open(&path).unwrap();
        let count = || reader.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        assert_eq!(count(), 1);
        match typed {
            true => app.run(vec!["COMMIT".into()]),
            false => app.dispatch(Action::TxCommit),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = Instant::now();
        let tab = app.tab().id;
        app.dispatch(way);
        let text = app.i18n.msg(&app.overlays.confirm().expect("it asks").text).to_string();
        assert!(text.contains("The commit in tab 1 is still on its way"), "{text}");
        key(&mut app, KeyCode::Char(if answer == 's' { 'c' } else { answer }));
        if answer == 'c' {
            reader.execute_batch("COMMIT").unwrap();
        }
        let gone = |a: &App| match way {
            Action::CloseTab => a.tabs.get(tab).is_none(),
            Action::Quit => a.quit,
            _ => !a.conns.is_connected(id),
        };
        if answer == 's' {
            // Stopped while it is waited for: nothing goes on, and the transaction is there.
            app.dispatch(Action::CancelQuery);
            pump(&mut app, &mut rx, 15, |a| !a.tab_busy(tab)).await;
            assert!(!gone(&app) && app.tx_status().is_some(), "{way:?} {typed}: {:?}", app.status);
            assert!(app.end_pending_status().is_none(), "{way:?} {typed}: nothing waits any more");
            // The commit that did not get through keeps new readers out until the transaction ends.
            reader.execute_batch("COMMIT").unwrap();
            reader.busy_timeout(Duration::ZERO).unwrap();
            assert!(reader.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).is_err());
            app.dispatch(Action::TxRollback);
            pump(&mut app, &mut rx, 10, |a| !a.tab_busy(tab) && a.tx_status().is_none()).await;
        } else {
            pump(&mut app, &mut rx, 15, gone).await;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{way:?} {answer} {typed}: {:?}", started.elapsed());
        if answer == 'r' {
            reader.execute_batch("COMMIT").unwrap();
        }
        assert_eq!(count(), rows, "{way:?} {answer} {typed}");
    }
}

/// Manual commit on a file, from the environment to the row another connection reads: a write
/// waits, a rollback drops it, a commit keeps it, one that a reader refuses stays open; and the
/// first one ever says that writes wait now.
#[tokio::test]
async fn writes_wait_for_the_commit_and_the_first_one_says_so_once() {
    use datarig_tui::app::action::Action;
    let dir = Scratch::new("manual");
    let path = dir.db("CREATE TABLE t(a);");
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    // An older version ran here.
    std::fs::write(state.join("update.toml"), "seen = \"0.64.0\"\n").unwrap();
    let count = || -> i64 {
        let other = rusqlite::Connection::open(&path).unwrap();
        other.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap()
    };
    for launch in 0..2 {
        let (mut app, mut rx) = manual_app(&state, &[&path]);
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
        // A run that opens it and fails leaves nothing that waits: not the time to say so.
        let failed = told(&mut app, &mut rx, &["INSERT INTO t VALUES (0)", "INSERT INTO nope VALUES (1)"]).await;
        assert!(app.tx_status().is_none() && !failed.contains("New in 0.65.0"), "{failed}");
        let read = told(&mut app, &mut rx, &["SELECT random() FROM t"]).await;
        assert!(app.tx_status().is_none(), "a query opens nothing: {read}");
        let wrote = told(&mut app, &mut rx, &["INSERT INTO t VALUES (1), (2)"]).await;
        assert!(wrote.contains("Statement 1 started a transaction, which holds the file's write lock"), "{wrote}");
        assert_eq!(wrote.contains("New in 0.65.0"), launch == 0, "{wrote}");
        let status = app.tx_status().unwrap();
        assert!(
            status.starts_with("TX open · 1 statement, 1 change · 2 rows") && status.ends_with("file locked"),
            "{status}"
        );
        assert_eq!(count(), launch, "not seen by another connection");
        app.dispatch(Action::TxRollback);
        pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id) && a.tx_status().is_none()).await;
        assert_eq!(count(), launch);
        let again = told(&mut app, &mut rx, &["INSERT INTO t VALUES (3)"]).await;
        assert!(!again.contains("New in 0.65.0"), "{again}");
        // Another program reads: the commit is refused and the transaction stays.
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN; SELECT * FROM t;").unwrap();
        app.dispatch(Action::TxCommit);
        pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id)).await;
        assert!(app.tx_status().is_some(), "still open");
        let status = app.status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
        assert!(status.starts_with("Still open, not committed: another program is reading the file"), "{status}");
        reader.execute_batch("COMMIT").unwrap();
        app.dispatch(Action::TxCommit);
        pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id) && a.tx_status().is_none()).await;
        assert_eq!(count(), launch + 1);
    }
}

/// The message that writes wait comes wherever an older version may have run, also where it cannot be
/// kept that it was said; not to somebody who began with a version whose writes wait.
#[cfg(unix)]
#[tokio::test]
async fn that_writes_wait_is_said_when_in_doubt() {
    use datarig_tui::app::action::Action;
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch::new("doubt");
    let path = dir.db("CREATE TABLE t(a);");
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let other = "[[installs]]\npath = \"/brew\"\nseen = \"0.66.0\"\n";
    // What `update.toml` says, whether it can be written, and what two starts say.
    for (kept, writable, want) in [
        ("seen = \"0.65.1\"\n", true, [true, false]),
        ("seen = \"0.64.1\"\n", false, [true, true]),
        ("seen = 64\n", true, [true, true]),
        (other, true, [false, false]),
    ] {
        std::fs::write(state.join("update.toml"), kept).unwrap();
        let folder = |mode| std::fs::set_permissions(&state, std::fs::Permissions::from_mode(mode)).unwrap();
        if !writable {
            folder(0o500);
            if std::fs::write(state.join("probe"), "").is_ok() {
                folder(0o700); // root
                continue;
            }
        }
        for want in want {
            let (mut app, mut rx) = manual_app(&state, &[&path]);
            let id = first(&app);
            key(&mut app, KeyCode::Enter);
            pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
            let wrote = told(&mut app, &mut rx, &["INSERT INTO t VALUES (1)"]).await;
            assert_eq!(wrote.contains("New in 0.65.0"), want, "{kept} {writable}: {wrote}");
            app.dispatch(Action::TxRollback);
            pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id) && a.tx_status().is_none()).await;
        }
        folder(0o700);
    }
}

/// The time a statement waited for a lock is named only while it is the one the profile set.
#[tokio::test]
async fn a_lock_wait_the_user_changed_is_not_said_as_the_profiles() {
    use datarig_core::policy::Policy;
    let dir = Scratch::new("changed-wait");
    let path = dir.db("CREATE TABLE t(a);");
    let one = ConnectionConfig { policy: Some("quick".into()), ..profile(&path) };
    let mut cfg = Config { connections: vec![one], ..Config::default() };
    cfg.policies.insert("quick", Policy { lock_wait: Some(Some(Duration::from_secs(1))), ..Policy::default() });
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let said = told(&mut app, &mut rx, &["INSERT INTO t VALUES (1)"]).await;
    assert!(said.contains("waited longer than 1s"), "{said}");
    told(&mut app, &mut rx, &["PRAGMA busy_timeout = 50"]).await;
    let said = told(&mut app, &mut rx, &["INSERT INTO t VALUES (1)"]).await;
    assert!(said.contains("waited too long") && !said.contains("1s"), "{said}");
}

/// After `PRAGMA locking_mode = EXCLUSIVE` a tab keeps the file locked though its transaction ended:
/// another tab that cannot open the file names it, and speaks of no server.
#[tokio::test]
async fn a_tab_that_keeps_the_file_for_itself_is_named() {
    use datarig_core::policy::Policy;
    use datarig_tui::app::action::Action;
    let dir = Scratch::new("exclusive");
    let path = dir.db("CREATE TABLE t(a);");
    let one = ConnectionConfig { policy: Some("quick".into()), ..profile(&path) };
    let mut cfg = Config { connections: vec![one], ..Config::default() };
    cfg.policies.insert("quick", Policy { lock_wait: Some(Some(Duration::from_millis(200))), ..Policy::default() });
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(id)).await;
    app.run(vec!["PRAGMA locking_mode = EXCLUSIVE".into()]);
    // It asks before it runs.
    key(&mut app, KeyCode::Char('y'));
    pump(&mut app, &mut rx, 10, idle).await;
    told(&mut app, &mut rx, &["INSERT INTO t VALUES (1)"]).await;
    assert!(app.tab().exec.file_read && app.tx_status().is_none(), "kept, with no transaction open");
    let holder = app.tabs.active_index() + 1;
    app.dispatch(Action::NewTab);
    app.run(vec!["SELECT * FROM t".into()]);
    pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id)).await;
    let mut said: Vec<String> = app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string()).collect();
    said.extend(app.tab().status.iter().chain(&app.status).map(|n| n.render(&app.i18n).to_string()));
    let said = said.join(" | ");
    assert!(said.contains(&format!("Tab {holder} keeps the file locked")), "{said}");
    assert!(!said.contains("server"), "{said}");
}

/// Two profiles that name one file by different paths: the tab that holds it is still named.
#[cfg(unix)]
#[tokio::test]
async fn a_file_held_through_another_path_names_its_tab() {
    let dir = Scratch::new("link");
    let path = dir.db("CREATE TABLE t(a);");
    let link = dir.0.join("link.db");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let (mut app, mut rx) = manual_app(&state, &[&path, &link]);
    let (one, two) = (app.profiles[0].id, app.profiles[1].id);
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 10, |a| a.conns.is_connected(one)).await;
    told(&mut app, &mut rx, &["INSERT INTO t VALUES (1)"]).await;
    app.dispatch(datarig_tui::app::action::Action::NewTab);
    app.tab_mut().profile = Some(two);
    // Its profile connects first: the run waits for that.
    app.run(vec!["INSERT INTO t VALUES (2)".into()]);
    let outcome = |a: &App| a.tab().exec.run.statements.first().map(|s| format!("{:?}", s.outcome)).unwrap_or_default();
    pump(&mut app, &mut rx, 10, |a| outcome(a).starts_with("Failed")).await;
    let held = outcome(&app);
    assert!(held.contains("Tab 1's open transaction holds the file's lock"), "{held}");
}

/// Many long values of a file are changed: their statements are written while the app goes on, and each row's
/// value as read is compared in full. One that another program changed meanwhile keeps every row as it was.
#[tokio::test(flavor = "multi_thread")]
async fn an_apply_of_long_values_is_prepared_beside_the_screen() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    use datarig_tui::app::{Focus, Results};
    for newer in [false, true] {
        let dir = Scratch::new("long-apply");
        let path = dir.db("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
             WITH RECURSIVE d(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM d WHERE n < 8)
             INSERT INTO t SELECT n, replace(hex(zeroblob(25000)), '00', 'é''' || char(10) || n) FROM d;");
        let (mut app, mut rx) = app_with(profile(&path));
        let id = first(&app);
        key(&mut app, KeyCode::Enter);
        pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
        follow_live::rows_of(&mut app, &mut rx, "SELECT * FROM t ORDER BY id").await;
        app.focus = Focus::Results;
        for c in ['l', 'v', 'G'] {
            press(&mut app, c);
        }
        app.dispatch(Action::Edit(EditAction::SetNull));
        let changed = |a: &App| matches!(&a.tab().results, Results::Rows(rs) if rs.edit.batch.counts().total() == 8);
        pump(&mut app, &mut rx, 10, changed).await;
        let db = rusqlite::Connection::open(&path).unwrap();
        if newer {
            db.execute("UPDATE t SET v = v || 'x' WHERE id = 8", []).unwrap();
        }
        app.dispatch(Action::Edit(EditAction::Apply));
        let line = app.status_line().map(|(l, ..)| l.to_string()).unwrap_or_default();
        assert!(line.contains("Preparing 8 changes"), "{line}");
        pump(&mut app, &mut rx, 60, |a| a.ask.is_some()).await;
        app.status_ask_drawn(Instant::now());
        tokio::time::sleep(Duration::from_secs(1)).await;
        press(&mut app, 'y');
        assert!(!idle(&app), "sent: {}", said(&app));
        pump(&mut app, &mut rx, 60, idle).await;
        let left: i64 = db.query_row("SELECT count(v) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(left, if newer { 8 } else { 0 }, "{}", said(&app));
    }
}
