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

const LONG: Duration = Duration::from_secs(20);

/// A session that waits [`LONG`] for a lock, with a write in an open transaction, and another
/// connection that reads the file, so a commit waits for it.
async fn commit_that_waits(
    dir: &Scratch,
) -> (datarig_core::driver::Session, tokio::sync::mpsc::UnboundedReceiver<DbEvent>, rusqlite::Connection) {
    let path = dir.db("c.db", "CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    let (session, mut rx) = query(&profile(&path), options(100).lock_wait(Some(LONG))).await;
    execute(&session, 1, &["BEGIN", "INSERT INTO t VALUES (2)"]);
    assert_eq!(outcome(&mut rx, 1).await, Ok(()));
    let reader = rusqlite::Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(rows(&reader), 1);
    (session, rx, reader)
}

fn rows(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap()
}

async fn failed(rx: &mut tokio::sync::mpsc::UnboundedReceiver<DbEvent>) -> DbError {
    match until(rx, |ev| matches!(ev, DbEvent::Failed { .. })).await.pop() {
        Some(DbEvent::Failed { error, .. }) => error,
        other => panic!("{other:?}"),
    }
}

/// A commit that waits stops when asked, long before its wait is over, and the transaction is
/// open: it can be rolled back, or committed later. Stopped by its number, also before its turn.
#[tokio::test]
async fn a_waiting_commit_stops_and_leaves_the_transaction_open() {
    use datarig_core::driver::{DbCommand, TxOutcome};
    let dir = Scratch::new("stop-commit");
    let (session, mut rx, reader) = commit_that_waits(&dir).await;
    // A cancelled run before it is not a word about the commit.
    execute(&session, 2, &["WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c"]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    session.cancel();
    assert_eq!(outcome(&mut rx, 2).await, Err(DbError::Cancelled));
    let started = Instant::now();
    session.send(DbCommand::EndTx { id: 3, commit: true });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rx.try_recv().is_err(), "it waits");
    session.stop_commit(3);
    let stopped = DbError::TxStillOpen(Box::new(DbError::Cancelled));
    let said = until(&mut rx, |ev| matches!(ev, DbEvent::Failed { .. })).await;
    assert!(
        matches!(&said[..], [DbEvent::ReadersWait, DbEvent::Failed { error, .. }] if *error == stopped),
        "{said:?}"
    );
    // As it says: nobody begins to read until the transaction ends.
    let late = rusqlite::Connection::open(reader.path().unwrap()).unwrap();
    late.busy_timeout(Duration::ZERO).unwrap();
    assert!(late.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).is_err());
    assert!(started.elapsed() < LONG / 4, "{:?}", started.elapsed());
    session.stop_commit(4);
    session.send(DbCommand::EndTx { id: 4, commit: true });
    assert_eq!(failed(&mut rx).await, DbError::TxStillOpen(Box::new(DbError::Cancelled)));
    session.send(DbCommand::EndTx { id: 5, commit: false });
    let ended = until(&mut rx, |ev| matches!(ev, DbEvent::TxEnded { .. })).await;
    assert!(matches!(ended.last(), Some(DbEvent::TxEnded { outcome: TxOutcome::RolledBack, .. })));
    assert_eq!(rows(&late), 1);
    reader.execute_batch("COMMIT").unwrap();
    assert_eq!(rows(&reader), 1);
}

/// A typed `COMMIT` and a write that wait for a lock are cancelled as any statement.
#[tokio::test]
async fn a_cancel_reaches_a_statement_that_waits_for_a_lock() {
    let dir = Scratch::new("cancel-wait");
    let (session, mut rx, reader) = commit_that_waits(&dir).await;
    for (id, sql, open) in [(2, "COMMIT", true), (3, "ROLLBACK", false), (4, "INSERT INTO t VALUES (3)", false)] {
        let started = Instant::now();
        execute(&session, id, &[sql]);
        if sql != "ROLLBACK" {
            tokio::time::sleep(Duration::from_millis(150)).await;
            session.cancel();
            assert_eq!(failed(&mut rx).await, DbError::Cancelled, "{sql}");
        }
        assert!(started.elapsed() < LONG / 4, "{sql}: {:?}", started.elapsed());
        execute(&session, id + 10, &["SELECT 1"]);
        let events = until(&mut rx, |ev| matches!(ev, DbEvent::Page { .. })).await;
        let closed = events.iter().any(|ev| matches!(ev, DbEvent::TxOpen(false)));
        assert_eq!(closed, sql == "ROLLBACK", "{sql} left it open: {open}");
    }
    reader.execute_batch("COMMIT").unwrap();
    assert_eq!(rows(&reader), 1);
}

/// The app is gone while a commit waits: nobody would hear that it got through, so it does not,
/// also once the reader is gone.
#[tokio::test]
async fn a_dropped_session_does_not_commit_later() {
    use datarig_core::driver::DbCommand;
    for typed in [false, true] {
        let dir = Scratch::new(&format!("drop-commit-{typed}"));
        let (session, mut rx, reader) = commit_that_waits(&dir).await;
        match typed {
            true => execute(&session, 2, &["COMMIT"]),
            false => session.send(DbCommand::EndTx { id: 2, commit: true }),
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        session.close();
        let started = Instant::now();
        while rx.recv().await.is_some() {}
        assert!(started.elapsed() < LONG / 4, "it ends at once: {:?}", started.elapsed());
        reader.execute_batch("COMMIT").unwrap();
        assert_eq!(rows(&reader), 1, "typed: {typed}");
        reader.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
    }
}

/// A lock let go after a while is taken soon after, as the library takes it.
#[tokio::test]
async fn a_lock_let_go_is_taken_soon_after() {
    use datarig_core::driver::DbCommand;
    let dir = Scratch::new("let-go");
    let (session, mut rx, reader) = commit_that_waits(&dir).await;
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        reader.execute_batch("COMMIT").unwrap();
        (Instant::now(), reader)
    });
    session.send(DbCommand::EndTx { id: 2, commit: true });
    until(&mut rx, |ev| matches!(ev, DbEvent::TxEnded { .. })).await;
    let done = Instant::now();
    let (free, reader) = release.join().unwrap();
    // The library looks every 25 to 50 ms by then; the rest is for a machine that is busy.
    assert!(done.saturating_duration_since(free) < Duration::from_millis(500), "{:?}", done - free);
    assert_eq!(rows(&reader), 2);
}

/// `PRAGMA busy_timeout` says and sets the wait as before.
#[tokio::test]
async fn the_wait_is_read_and_set_by_its_pragma() {
    let dir = Scratch::new("pragma");
    let path = dir.db("p.db", "CREATE TABLE t(a);");
    let (session, mut rx) = query(&profile(&path), options(100).lock_wait(Some(LONG))).await;
    let mut says = async |id, sql: &str| {
        execute(&session, id, &[sql]);
        let Some(DbEvent::Page { rows, .. }) = answer(&mut rx, id).await.pop() else { panic!("{sql}") };
        rows[0][0].clone().unwrap()
    };
    assert_eq!(says(1, "PRAGMA busy_timeout").await, "20000");
    assert_eq!(says(2, "PRAGMA busy_timeout = 100").await, "100");
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    execute(&session, 3, &["INSERT INTO t VALUES (1)"]);
    assert!(matches!(outcome(&mut rx, 3).await, Err(DbError::LockTimeout(_))));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

/// The time of the user's `PRAGMA busy_timeout` counts, and the wait can still be stopped: however
/// it is written, set or only read, alone or in a run, a commit after it stops when asked, a cancel
/// reaches it, and it is not carried out once the session is gone.
#[tokio::test]
async fn a_wait_stops_also_after_its_pragma() {
    use datarig_core::driver::DbCommand;
    let runs: [(&[&str], &str); 8] = [
        (&["PRAGMA busy_timeout"], "20000"),
        (&["PRAGMA busy_timeout = 15000"], "15000"),
        (&["PRAGMA main.busy_timeout(15001)"], "15001"),
        (&["SELECT 1", "pragma /* a */ \"BUSY_TIMEOUT\" = '15002'", "SELECT 2"], "15002"),
        (&["EXPLAIN PRAGMA busy_timeout = 15003"], "15003"),
        (&["EXPLAIN QUERY PLAN PRAGMA busy_timeout = 15004"], "15004"),
        (&["PRAGMA nope.busy_timeout = 5"], "20000"),
        (&["SELECT * FROM pragma_busy_timeout"], "20000"),
    ];
    for (n, (run, time)) in runs.into_iter().enumerate() {
        for way in ["stop", "cancel", "drop"] {
            let dir = Scratch::new(&format!("pragma-{n}-{way}"));
            let (session, mut rx, reader) = commit_that_waits(&dir).await;
            execute(&session, 2, run);
            let ran = answer(&mut rx, 2).await.pop();
            assert_eq!(matches!(ran, Some(DbEvent::Failed { .. })), n >= 6, "{run:?}: {ran:?}");
            execute(&session, 3, &["PRAGMA busy_timeout"]);
            let Some(DbEvent::Page { rows: said, columns, .. }) = answer(&mut rx, 3).await.pop() else {
                panic!("{run:?}")
            };
            assert_eq!(said, [[Some(time.to_string())]], "{run:?}");
            assert_eq!(columns.unwrap()[0].name, "timeout");
            let started = Instant::now();
            match way {
                "cancel" => execute(&session, 4, &["COMMIT"]),
                _ => session.send(DbCommand::EndTx { id: 4, commit: true }),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            match way {
                "stop" => {
                    session.stop_commit(4);
                    assert_eq!(failed(&mut rx).await, DbError::TxStillOpen(Box::new(DbError::Cancelled)));
                }
                "cancel" => {
                    session.cancel();
                    assert_eq!(failed(&mut rx).await, DbError::Cancelled);
                }
                _ => {}
            }
            session.close();
            while rx.recv().await.is_some() {}
            assert!(started.elapsed() < Duration::from_secs(5), "{run:?} {way}: {:?}", started.elapsed());
            reader.execute_batch("COMMIT").unwrap();
            assert_eq!(rows(&reader), 1, "{run:?} {way}");
        }
    }
}

/// The table that says the time of the library's own wait would say 0: refused, in whatever way it is
/// read, and the pragma is named as the way.
#[tokio::test]
async fn the_table_of_the_wait_is_refused() {
    let dir = Scratch::new("pragma-table");
    let path = dir.db("w.db", "CREATE TABLE t(a); CREATE VIEW v AS SELECT timeout FROM pragma_busy_timeout;");
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    let reads = [
        "SELECT * FROM pragma_busy_timeout",
        "SELECT count(*) FROM PRAGMA_BUSY_TIMEOUT",
        "INSERT INTO t SELECT timeout FROM pragma_busy_timeout",
    ];
    for (id, sql) in (1..).zip(reads) {
        execute(&session, id, &[sql]);
        assert_eq!(failed(&mut rx).await, DbError::WaitTable, "{sql}");
    }
    // The library itself keeps views from it (`trusted_schema`).
    execute(&session, 9, &["SELECT * FROM v"]);
    failed(&mut rx).await;
}

/// `PRAGMA busy_timeout = 0`: no wait at all, and it says so.
#[tokio::test]
async fn a_time_of_0_waits_for_nothing() {
    use datarig_core::driver::DbCommand;
    let dir = Scratch::new("pragma-0");
    let (session, mut rx, _reader) = commit_that_waits(&dir).await;
    execute(&session, 2, &["PRAGMA busy_timeout = 0"]);
    let Some(DbEvent::Page { rows, .. }) = answer(&mut rx, 2).await.pop() else { panic!("its row") };
    assert_eq!(rows, [[Some("0".to_string())]]);
    let started = Instant::now();
    session.send(DbCommand::EndTx { id: 3, commit: true });
    let error = failed(&mut rx).await;
    assert!(matches!(&error, DbError::TxStillOpen(why) if matches!(**why, DbError::LockTimeout(_))), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}
