//! How long a query session waits for a file another connection locks: briefly without a lock
//! wait limit (the app's own metadata reads must not fail a write), as long as the profile's
//! limit with one; and a session that never waits says so. A binary of its own: the hold of the
//! metadata session's first read is the driver's for every session it opens.

mod common;

use common::*;
use datarig_core::driver::{ConnectOptions, DbError, DbEvent, SessionRole};
use datarig_driver_sqlite::{OWN_READS_WAIT, hold_first_meta_read};
use std::time::{Duration, Instant};

/// The answer of run `id`: whether it was done, or its error.
async fn outcome(rx: &mut tokio::sync::mpsc::UnboundedReceiver<DbEvent>, id: u64) -> Result<(), DbError> {
    match answer(rx, id).await.pop() {
        Some(DbEvent::Done { .. }) => Ok(()),
        Some(DbEvent::Failed { error, .. }) => Err(error),
        other => panic!("{other:?}"),
    }
}

/// The metadata session reads the file right after it connected (the catalogue, the keys): a
/// write of a query session opened then waits for that read instead of failing "locked".
#[tokio::test]
async fn a_write_right_after_connect_waits_for_the_apps_own_first_read() {
    let dir = Scratch::new("own-read");
    let path = dir.db("o.db", "CREATE TABLE t(a);");
    let cfg = profile(&path);
    hold_first_meta_read(Duration::from_millis(150));
    let (_meta, mut meta_rx) = connect(&cfg, SessionRole::Meta, ConnectOptions::new(100, SessionRole::Meta, "it"));
    connected(&mut meta_rx).await;
    let (session, mut rx) = query(&cfg, options(100)).await;
    execute(&session, 1, &["INSERT INTO t VALUES (1)"]);
    let result = outcome(&mut rx, 1).await;
    hold_first_meta_read(Duration::ZERO);
    assert_eq!(result, Ok(()));
    let n: i64 =
        rusqlite::Connection::open(&path).unwrap().query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

/// Another program's lock held longer than that brief wait still fails the write, after it.
#[tokio::test]
async fn a_lock_held_longer_than_the_brief_wait_fails_after_it() {
    let dir = Scratch::new("long-lock");
    let path = dir.db("l.db", "CREATE TABLE t(a);");
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN").unwrap();
    other.query_row("SELECT count(*) FROM t", [], |_| Ok(())).unwrap();
    let started = Instant::now();
    execute(&session, 1, &["INSERT INTO t VALUES (1)"]);
    let result = outcome(&mut rx, 1).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(waited >= OWN_READS_WAIT - Duration::from_millis(20), "{waited:?}");
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    other.execute_batch("COMMIT").unwrap();
}

/// A profile's lock wait limit still decides: a lock let go within it lets the write run, one
/// held past it fails the write after about the limit.
#[tokio::test]
async fn a_profiles_lock_wait_still_decides() {
    let dir = Scratch::new("own-limit");
    let path = dir.db("w.db", "CREATE TABLE t(a);");
    let limit = Duration::from_secs(1);
    let (session, mut rx) = query(&profile(&path), options(100).lock_wait(Some(limit))).await;
    // Held 500 ms: past the brief wait, within the limit.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN").unwrap();
    other.query_row("SELECT count(*) FROM t", [], |_| Ok(())).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        other.execute_batch("COMMIT").unwrap();
        other
    });
    execute(&session, 1, &["INSERT INTO t VALUES (1)"]);
    assert_eq!(outcome(&mut rx, 1).await, Ok(()));
    let other = release.join().unwrap();
    // Held past the limit.
    other.execute_batch("BEGIN").unwrap();
    other.query_row("SELECT count(*) FROM t", [], |_| Ok(())).unwrap();
    let started = Instant::now();
    execute(&session, 2, &["INSERT INTO t VALUES (2)"]);
    let result = outcome(&mut rx, 2).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(DbError::LockTimeout(_))), "{result:?}");
    assert!(waited >= limit - Duration::from_millis(20), "{waited:?}");
    other.execute_batch("COMMIT").unwrap();
}

/// The metadata session never waits, also while it opens: a file another connection locks
/// fails it as "locked" (it did not wait), never as a lock wait that took too long.
#[tokio::test]
async fn a_metadata_session_opening_on_a_locked_file_says_it_did_not_wait() {
    let dir = Scratch::new("meta-open-locked");
    let path = dir.db("m.db", "CREATE TABLE t(a);");
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE; INSERT INTO t VALUES (1);").unwrap();
    let (_meta, mut rx) =
        connect(&profile(&path), SessionRole::Meta, ConnectOptions::new(100, SessionRole::Meta, "it"));
    let ev = next(&mut rx).await;
    assert!(matches!(ev, DbEvent::ConnectFailed { error: DbError::Locked, .. }), "{ev:?}");
    other.execute_batch("COMMIT").unwrap();
}
