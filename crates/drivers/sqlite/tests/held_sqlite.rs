//! Nothing the program does with a file the user names may drop the locks of a session on it. On
//! Unix closing any descriptor of a file drops all the locks its process has there, SQLite's too,
//! so whether the lock still stands is asked from **another process**: this test program runs
//! itself again for that. From inside this one the answer would say nothing.

mod common;

use common::*;
use datarig_core::driver::{DbEvent, Driver, Session, SessionRole};
use datarig_core::held;
use datarig_core::textfile::{self, Expect, Problem, Rules};
use datarig_driver_sqlite::SqliteDriver;
use rusqlite::Connection;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// Set in the other process: the file, and the statement it runs there.
const FILE: &str = "DATARIG_TEST_SQLITE_HELD_FILE";
const SQL: &str = "DATARIG_TEST_SQLITE_HELD_SQL";

const LOCKED: i32 = 7;

/// The other process, when it is one: runs its statement without waiting, and ends.
#[test]
fn another_process() {
    let Some(path) = std::env::var_os(FILE) else { return };
    let conn = Connection::open(PathBuf::from(path)).unwrap();
    conn.busy_timeout(Duration::ZERO).unwrap();
    std::process::exit(match conn.execute_batch(&std::env::var(SQL).unwrap()) {
        Ok(()) => 0,
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => LOCKED,
        Err(e) => panic!("{e}"),
    })
}

/// Whether another process can write to the file at `path`: what it did when it could.
fn other_writes(path: &Path, sql: &str) -> bool {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["another_process", "--exact", "--test-threads=1"])
        .env(FILE, path)
        .env(SQL, sql)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    match status.code() {
        Some(0) => true,
        Some(LOCKED) => false,
        other => panic!("the other process ended with {other:?}"),
    }
}

const WRITE: &str = "BEGIN IMMEDIATE; ROLLBACK";

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut p: OsString = path.into();
    p.push(end);
    p.into()
}

/// A session with a transaction open that wrote to the file, in journal mode `mode`.
async fn writing(dir: &Scratch, mode: &str) -> (PathBuf, Session, UnboundedReceiver<DbEvent>) {
    let path = dir.db("f.db", &format!("PRAGMA journal_mode = {mode}; CREATE TABLE t(a); INSERT INTO t VALUES (1);"));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    begin(&session, &mut rx, 1).await;
    assert!(!other_writes(&path, WRITE), "{mode}: the session's lock keeps another process out");
    (path, session, rx)
}

/// Ends the session and waits until it let its file go. A round after this one makes a file anew: Linux
/// gives it the number of the one just deleted, by which a file is told to be open, and the session's
/// thread lets go a moment after the library closed the file.
async fn let_go(session: Session, mut rx: UnboundedReceiver<DbEvent>) {
    session.close();
    while rx.recv().await.is_some() {}
}

async fn begin(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64) {
    execute(session, id, &["BEGIN", "UPDATE t SET a = 2"]);
    until(rx, |ev| matches!(ev, DbEvent::Done { .. })).await;
}

/// What the program does with a path the user names, as far as the core does it: each leaves the
/// lock, and says that the file is an open database.
#[tokio::test]
async fn what_the_user_names_never_drops_a_sessions_lock() {
    for mode in ["DELETE", "WAL"] {
        let dir = Scratch::new(&format!("held-{mode}"));
        // The version a file tab saw before the session came.
        let path = dir.path().join("f.db");
        std::fs::write(&path, "").unwrap();
        let seen = textfile::read(&path, Rules::DISK).unwrap();
        let (path, session, rx) = writing(&dir, mode).await;
        let shm = beside(&path, "-shm");
        assert_eq!(shm.exists(), mode == "WAL");
        let kept = |what: &str| assert!(!other_writes(&path, WRITE), "{mode}: {what} dropped the lock");
        for file in [&path, &shm] {
            if !file.exists() {
                continue;
            }
            let read = textfile::read(file, Rules::DISK).unwrap_err();
            assert_eq!(read.problem, Problem::OpenDatabase, "{mode}");
            kept("reading it as text");
            assert!(held::is_held(&held::open(file).unwrap_err()));
            assert!(held::is_held(&held::read(file).unwrap_err()));
            kept("opening it");
            let new = Expect::New { replace: true };
            let e = textfile::write(file, "text", seen.format, new).unwrap_err();
            assert_eq!(e.problem, Problem::OpenDatabase, "{mode}");
            kept("replacing it");
        }
        let _ = textfile::check(&path, &seen.seen);
        kept("looking whether it changed");
        for name in ["-journal", "-wal"] {
            let _ = textfile::read(&beside(&path, name), Rules::DISK);
            kept(name);
            // Read it may be; replaced, saved rows or the way back would be lost.
            if beside(&path, name).exists() {
                let new = Expect::New { replace: true };
                let e = textfile::write(&beside(&path, name), "text", seen.format, new).unwrap_err();
                assert_eq!(e.problem, Problem::OpenDatabase, "{mode} {name}");
            }
        }
        // More sessions on the same file, and a connection test.
        let (meta, mut events) = connect(
            &profile(&path),
            SessionRole::Meta,
            datarig_core::driver::ConnectOptions::new(10, SessionRole::Meta, "it"),
        );
        connected(&mut events).await;
        meta.close();
        while events.recv().await.is_some() {}
        kept("an explorer session that ended");
        SqliteDriver.ping(&profile(&path), Duration::from_secs(5), None).await.unwrap();
        kept("a connection test");
        // The question itself: a file no session holds is free.
        assert!(other_writes(&dir.db("other.db", "CREATE TABLE t(a)"), WRITE), "another file is free");
        let_go(session, rx).await;
        assert!(!held::is_open(&path));
    }
}

/// A session that connects while the file is being read: the reader's end leaves its lock.
#[tokio::test]
async fn a_read_that_began_before_the_session_leaves_its_lock() {
    for mode in ["DELETE", "WAL"] {
        let dir = Scratch::new(&format!("held-before-{mode}"));
        let path =
            dir.db("f.db", &format!("PRAGMA journal_mode = {mode}; CREATE TABLE t(a); INSERT INTO t VALUES (1);"));
        let reading = held::open(&path).unwrap();
        let (session, mut rx) = query(&profile(&path), options(10)).await;
        begin(&session, &mut rx, 1).await;
        assert!(!other_writes(&path, WRITE), "{mode}");
        drop(reading);
        assert!(!other_writes(&path, WRITE), "{mode}: the reader's end dropped the lock");
        execute(&session, 2, &["COMMIT"]);
        until(&mut rx, |ev| matches!(ev, DbEvent::Done { .. })).await;
        assert!(other_writes(&path, WRITE), "{mode}: free after the commit");
        let_go(session, rx).await;
    }
}

/// The danger itself, and that the question to the other process sees it: a direct open and close
/// drops the lock, the other process writes, and the commit says that nothing is known, while the
/// library says that no transaction is open.
#[cfg(unix)]
#[tokio::test]
async fn a_commit_that_fails_in_the_file_is_not_said_undone() {
    for (begin, commit) in [("BEGIN", "COMMIT"), ("SAVEPOINT s", "RELEASE s")] {
        let dir = Scratch::new("held-commit");
        let path = dir.db("f.db", "CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        let (session, mut rx) = query(&profile(&path), options(10)).await;
        execute(&session, 1, &[begin, "UPDATE t SET a = 2"]);
        until(&mut rx, |ev| matches!(ev, DbEvent::Done { .. })).await;
        assert!(!other_writes(&path, WRITE));
        drop(std::fs::File::open(&path).unwrap());
        assert!(other_writes(&path, "INSERT INTO t VALUES (50)"), "the lock is gone");
        execute(&session, 2, &[commit]);
        let events = until(&mut rx, |ev| matches!(ev, DbEvent::TxOpen(false))).await;
        let failed = events
            .iter()
            .any(|ev| matches!(ev, DbEvent::Failed { error: datarig_core::driver::DbError::WriteUnknown(_), .. }));
        let ended = events
            .iter()
            .any(|ev| matches!(ev, DbEvent::TxClosedBy { how: datarig_core::driver::ServerEnd::Unknown, .. }));
        assert!(failed && ended, "{commit}: {events:?}");
        let n: i64 = Connection::open(&path).unwrap().query_row("SELECT a FROM t LIMIT 1", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2, "it was kept: \"rolled back\" would have been false");
        // The session goes on, and is asked again by the next statement.
        execute(&session, 3, &["SELECT 1"]);
        assert!(matches!(answer(&mut rx, 3).await.last(), Some(DbEvent::Page { .. })));
        let_go(session, rx).await;
    }
}
