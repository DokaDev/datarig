//! Quitting with a transaction open on a SQLite file: the process ends after the library rolled
//! it back, so the file holds nothing of it and no journal is left. Proved with a process of its
//! own: this test runs itself again as a child, which quits as the binary does.
#![cfg(unix)]

use datarig_core::config::Config;
use datarig_core::fault::ErrorLog;
use datarig_core::profile::ConnectionConfig;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::{App, Startup};
use datarig_tui::drivers::wait_closed;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Set in the child: the file.
const CHILD: &str = "DATARIG_TEST_SQLITE_QUIT_CHILD";

/// Set in the child: how long it waits for the file to be closed, in milliseconds.
const WAIT: &str = "DATARIG_TEST_SQLITE_QUIT_WAIT";

/// Rows of 1000 bytes, more than the library keeps in memory (2 MB), so the transaction is in the
/// file and undoing it takes the library a moment.
const ROWS: u32 = 40_000;

fn journal(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}-journal", path.display()))
}

/// Runs the child on a new file; the file, and what the child wrote to its error log.
fn quit(dir: &Path, wait_ms: u64) -> (PathBuf, String) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("f.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(&format!(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a);
         WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < {ROWS})
         INSERT INTO t SELECT x, zeroblob(1000) FROM c;"
    ))
    .unwrap();
    drop(db);
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["quitting_waits_until_the_file_is_as_it_was", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, &path)
        .env(WAIT, wait_ms.to_string())
        .status()
        .unwrap();
    assert!(status.success(), "{status:?}");
    (path, std::fs::read_to_string(dir.join("errors.log")).unwrap_or_default())
}

#[test]
fn quitting_waits_until_the_file_is_as_it_was() {
    if let Some(path) = std::env::var_os(CHILD) {
        return child(Path::new(&path));
    }
    let dir = std::env::temp_dir().join(format!("datarig-sqlite-quit-{}", std::process::id()));
    let (path, log) = quit(&dir, 60_000);
    assert!(!journal(&path).exists(), "the library's journal is left: the transaction was not rolled back");
    let read = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let changed: u32 = read.query_row("SELECT count(*) FROM t WHERE a = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(changed, 0);
    assert_eq!(log, "", "nothing to report");
    // Without the time to close, the journal is left; the log says so, without the file's name.
    let (path, log) = quit(&dir, 0);
    assert!(journal(&path).exists(), "the transaction was too small to show the wait");
    assert!(log.contains("quit.sqlite_open") && log.lines().count() == 1, "{log:?}");
    assert!(!log.contains("f.db"), "{log:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app as the binary runs it: connects to the file, changes all of it in a transaction, and
/// ends as on a signal.
fn child(path: &Path) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let profile = ConnectionConfig {
        name: "quit".into(),
        driver: "sqlite".into(),
        path: Some(path.to_str().unwrap().to_string()),
        ..ConnectionConfig::default()
    };
    rt.block_on(async {
        let mut app = App::new(&Config { connections: vec![profile], ..Config::default() }, None, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.start(tx, Startup::Normal);
        let id = app.profiles[0].id;
        let deadline = Instant::now() + Duration::from_secs(60);
        app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        while !app.conns.is_connected(id) {
            app.on_app_event(tokio::time::timeout_at(deadline.into(), rx.recv()).await.unwrap().unwrap());
        }
        app.run(vec!["BEGIN".into(), "UPDATE t SET a = 1 WHERE id > 0".into()]);
        while app.tab().exec.running.is_some() || !app.tab().exec.user_tx() {
            app.on_app_event(tokio::time::timeout_at(deadline.into(), rx.recv()).await.unwrap().unwrap());
        }
        assert!(journal(path).exists(), "the transaction is in the file");
        app.quit_on_signal();
        assert!(app.quit);
    });
    rt.shutdown_background();
    let wait = Duration::from_millis(std::env::var(WAIT).unwrap().parse().unwrap());
    wait_closed(wait, &ErrorLog::new(Some(path.with_file_name("errors.log")), Default::default()), &[]);
    std::process::exit(0);
}

/// Asked to end from outside (SIGTERM, the terminal gone) while a commit waits for another
/// program that reads the file: nobody can be asked, so it is given up and not carried out once the
/// reader is gone. The error log says of which profile, and how many changes were not saved.
#[test]
fn a_commit_that_waits_is_given_up_at_a_signal_and_logged() {
    const FILE: &str = "DATARIG_TEST_SQLITE_COMMIT_CHILD";
    if let Some(path) = std::env::var_os(FILE) {
        return committing_child(Path::new(&path));
    }
    let dir = std::env::temp_dir().join(format!("datarig-sqlite-commit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("f.db");
    let reader = rusqlite::Connection::open(&path).unwrap();
    reader.execute_batch("CREATE TABLE t(a); INSERT INTO t VALUES (1); BEGIN;").unwrap();
    let count = || reader.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count(), 1);
    let started = Instant::now();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["a_commit_that_waits_is_given_up_at_a_signal_and_logged", "--exact", "--nocapture", "--test-threads=1"])
        .env(FILE, &path)
        .status()
        .unwrap();
    assert!(status.success(), "{status:?}");
    assert!(started.elapsed() < Duration::from_secs(25), "it did not wait for the reader");
    reader.execute_batch("COMMIT").unwrap();
    assert_eq!(count(), 1);
    let log = std::fs::read_to_string(dir.join("errors.log")).unwrap();
    assert!(log.contains("quit.not_committed") && log.contains("quit: ") && log.contains("2 change(s)"), "{log:?}");
    assert_eq!(log.lines().count(), 1, "{log:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

fn committing_child(path: &Path) {
    use datarig_core::policy::Policy;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let profile = ConnectionConfig {
        name: "quit".into(),
        driver: "sqlite".into(),
        policy: Some("slow".into()),
        path: Some(path.to_str().unwrap().to_string()),
        ..ConnectionConfig::default()
    };
    let mut cfg = Config { connections: vec![profile], ..Config::default() };
    cfg.policies.insert("slow", Policy { lock_wait: Some(Some(Duration::from_secs(60))), ..Policy::default() });
    let commits = rt.block_on(async {
        let mut app = App::new(&cfg, None, Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.start(tx, Startup::Normal);
        let id = app.profiles[0].id;
        let deadline = Instant::now() + Duration::from_secs(20);
        app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        while !app.conns.is_connected(id) {
            app.on_app_event(tokio::time::timeout_at(deadline.into(), rx.recv()).await.unwrap().unwrap());
        }
        // The time of a wait, only read, leaves the wait one that stops.
        let run = ["BEGIN", "PRAGMA busy_timeout", "INSERT INTO t VALUES (2)", "INSERT INTO t VALUES (3)"];
        app.run(run.map(String::from).to_vec());
        while app.tab().exec.running.is_some() || !app.tab().exec.user_tx() {
            app.on_app_event(tokio::time::timeout_at(deadline.into(), rx.recv()).await.unwrap().unwrap());
        }
        app.run(vec!["COMMIT".into()]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        app.quit_on_signal();
        std::mem::take(&mut app.waiting_commits)
    });
    rt.shutdown_background();
    let log = ErrorLog::new(Some(path.with_file_name("errors.log")), Default::default());
    wait_closed(datarig_tui::app::QUIT_GRACE, &log, &commits);
    std::process::exit(0);
}
