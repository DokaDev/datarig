//! The file of a session is moved, deleted or replaced by another program (#1173): nothing is
//! written or committed for a path that does not lead to it, what was committed just before is
//! said, and neither the new file nor what SQLite left beside it is touched.
//!
//! Unix only: elsewhere an open file can usually not be moved, and the path alone tells.
#![cfg(unix)]

mod common;

use common::*;
use datarig_core::driver::{ApplyError, ApplyTx, DbCommand, DbError, DbEvent, Outcome, Session, TxOutcome};
use datarig_core::edit::{Expect, Origin, Step};
use datarig_core::held::Astray;
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc::UnboundedReceiver;

const MODES: [&str; 2] = ["DELETE", "WAL"];

/// What another program does with the file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Moved,
    Deleted,
    Replaced,
}

const FATES: [Fate; 3] = [Fate::Moved, Fate::Deleted, Fate::Replaced];

fn meet(fate: Fate, path: &Path) {
    let dir = path.parent().unwrap();
    match fate {
        Fate::Moved => fs::rename(path, dir.join("moved.db")).unwrap(),
        Fate::Deleted => fs::remove_file(path).unwrap(),
        Fate::Replaced => {
            // Kept, as an editor's backup is, so that it can come back.
            fs::rename(path, dir.join("moved.db")).unwrap();
            let new = Connection::open(dir.join("new.db")).unwrap();
            new.execute_batch("CREATE TABLE t(a); INSERT INTO t VALUES ('new');").unwrap();
            new.close().unwrap();
            fs::rename(dir.join("new.db"), path).unwrap();
        }
    }
}

async fn opened(tag: &str, mode: &str) -> (Scratch, PathBuf, Session, UnboundedReceiver<DbEvent>) {
    let dir = Scratch::new(&format!("astray-{tag}-{mode}"));
    let path = dir.db("f.db", &format!("PRAGMA journal_mode = {mode}; CREATE TABLE t(a); INSERT INTO t VALUES (1);"));
    let (session, rx) = query(&profile(&path), options(10)).await;
    (dir, path, session, rx)
}

/// Runs `statements` and gives every event of the run: what comes before the answer to a
/// `SELECT` sent after it.
async fn run(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statements: &[&str]) -> Vec<DbEvent> {
    execute(session, id, statements);
    settled(session, rx, id).await
}

async fn settled(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64) -> Vec<DbEvent> {
    execute(session, id + 1000, &["SELECT 1"]);
    until(rx, |ev| matches!(ev, DbEvent::Page { id: i, .. } if *i == id + 1000)).await
}

fn refused(events: &[DbEvent]) -> Option<&Astray> {
    events.iter().find_map(|ev| match ev {
        DbEvent::Failed { error: DbError::FileAstray { astray, committed: false }, .. } => Some(astray),
        DbEvent::Failed { error: DbError::TxStillOpen(e), .. } => match &**e {
            DbError::FileAstray { astray, committed: false } => Some(astray),
            _ => None,
        },
        _ => None,
    })
}

fn rows(path: &Path) -> String {
    Connection::open(path).unwrap().query_row("SELECT group_concat(a) FROM t", [], |r| r.get(0)).unwrap()
}

/// The names in the folder with their sizes and times. Never their bytes: closing a file of the
/// session's here would drop its locks (#1212).
fn listed(path: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut all: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name().into_string().unwrap(), e.metadata().unwrap()))
        .map(|(name, m)| (name, m.len(), m.modified().unwrap()))
        .collect();
    all.sort();
    all
}

/// Outside a transaction: every kind of write is refused, reads go on, and nothing in the folder
/// changes.
#[tokio::test]
async fn nothing_is_written_once_the_file_is_not_at_its_path() {
    for (mode, fate) in MODES.iter().flat_map(|m| FATES.map(|f| (*m, f))) {
        let (_dir, path, session, mut rx) = opened("write", mode).await;
        run(&session, &mut rx, 1, &["INSERT INTO t VALUES (2)"]).await;
        meet(fate, &path);
        let before = listed(&path);
        for (i, sql) in [
            "INSERT INTO t VALUES (3)",
            "DELETE FROM t RETURNING a",
            "CREATE TABLE u(b)",
            "BEGIN IMMEDIATE",
            "PRAGMA user_version = 7",
            "VACUUM",
        ]
        .iter()
        .enumerate()
        {
            let events = run(&session, &mut rx, 2 + i as u64, &[sql]).await;
            let why = refused(&events).unwrap_or_else(|| panic!("{mode} {fate:?} {sql}: {events:?}"));
            assert_eq!((why.path.as_str(), why.replaced), (path.to_str().unwrap(), fate == Fate::Replaced));
        }
        assert_eq!(listed(&path), before, "{mode} {fate:?}: nothing was touched");
        execute(&session, 50, &["SELECT a FROM t"]);
        match until(&mut rx, |ev| matches!(ev, DbEvent::Page { id: 50, .. })).await.pop() {
            Some(DbEvent::Page { rows, .. }) => assert_eq!(rows.len(), 2, "{mode} {fate:?}: the old rows are read"),
            other => panic!("{other:?}"),
        }
    }
}

/// In a transaction, the user's own or one of manual commit: the commit is refused in every form,
/// the transaction stays with its rows, and it commits once the file is back.
#[tokio::test]
async fn a_commit_waits_until_the_file_is_back() {
    for (mode, fate) in MODES.iter().flat_map(|m| [Fate::Moved, Fate::Replaced].map(|f| (*m, f))) {
        let (dir, path, session, mut rx) = opened("commit", mode).await;
        run(&session, &mut rx, 1, &["BEGIN", "INSERT INTO t VALUES (2)"]).await;
        meet(fate, &path);
        let before = listed(&path);
        for (id, sql) in [(2, "COMMIT"), (3, "END"), (4, "INSERT INTO t VALUES (3)")] {
            let events = run(&session, &mut rx, id, &[sql]).await;
            assert!(refused(&events).is_some(), "{mode} {fate:?} {sql}: {events:?}");
            assert!(!events.iter().any(|ev| matches!(ev, DbEvent::TxOpen(false))), "{sql}: it stays open");
        }
        session.send(DbCommand::EndTx { id: 5, commit: true });
        let events = settled(&session, &mut rx, 5).await;
        assert!(refused(&events).is_some(), "{mode} {fate:?}: {events:?}");
        assert_eq!(listed(&path), before, "{mode} {fate:?}: nothing was touched");
        // Back in its place.
        if fate == Fate::Replaced {
            fs::rename(&path, dir.path().join("new.db")).unwrap();
        }
        fs::rename(dir.path().join("moved.db"), &path).unwrap();
        session.send(DbCommand::EndTx { id: 6, commit: true });
        let events = settled(&session, &mut rx, 6).await;
        assert!(events.iter().any(|ev| matches!(ev, DbEvent::TxEnded { outcome: TxOutcome::Committed, .. })));
        assert!(!events.iter().any(|ev| matches!(ev, DbEvent::FileAstray { .. })), "{events:?}");
        assert_eq!(rows(&path), "1,2", "{mode} {fate:?}");
    }
}

/// An Apply of edits is refused whole, before its first step.
#[tokio::test]
async fn an_apply_is_refused() {
    for (mode, fate) in MODES.iter().flat_map(|m| FATES.map(|f| (*m, f))) {
        let (_dir, path, session, mut rx) = opened("apply", mode).await;
        run(&session, &mut rx, 1, &["SELECT 1"]).await;
        meet(fate, &path);
        let before = listed(&path);
        let step =
            Step { sql: "UPDATE t SET a = 5".into(), expect: Expect::Affected(1), origin: Origin::Row(0), one: false };
        session.send(DbCommand::ApplyEdits { id: 2, steps: vec![step], tx: ApplyTx::Commit });
        let events = settled(&session, &mut rx, 2).await;
        let why = events.iter().find_map(|ev| match ev {
            DbEvent::Applied { result: Err(f), .. } => Some(&f.why),
            _ => None,
        });
        assert!(
            matches!(why, Some(ApplyError::Db(DbError::FileAstray { committed: false, .. }))),
            "{mode} {fate:?}: {events:?}"
        );
        assert_eq!(listed(&path), before, "{mode} {fate:?}");
    }
}

/// A rollback needs no file.
#[tokio::test]
async fn a_rollback_is_never_refused() {
    for (mode, fate) in MODES.iter().flat_map(|m| FATES.map(|f| (*m, f))) {
        let (_dir, path, session, mut rx) = opened("rollback", mode).await;
        run(&session, &mut rx, 1, &["BEGIN", "INSERT INTO t VALUES (2)"]).await;
        meet(fate, &path);
        session.send(DbCommand::EndTx { id: 2, commit: false });
        let events = settled(&session, &mut rx, 2).await;
        assert!(
            events.iter().any(|ev| matches!(ev, DbEvent::TxEnded { outcome: TxOutcome::RolledBack, .. })),
            "{mode} {fate:?}: {events:?}"
        );
        if fate == Fate::Replaced {
            assert_eq!(rows(&path), "new", "{mode}");
        }
    }
}

/// The file goes after the look before a write and before the write itself. With a rollback journal
/// the library sees that and refuses, in the words it has for a file that may not be written: the
/// answer says what it is.
#[tokio::test]
async fn a_write_the_library_refuses_for_it_says_so() {
    for fate in FATES {
        let dir = Scratch::new(&format!("astray-library-{fate:?}"));
        let path = dir.db("f.db", "CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        let mut opts = options(10);
        opts.lock_wait = Some(std::time::Duration::from_secs(8));
        let (session, mut rx) = query(&profile(&path), opts).await;
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        execute(&session, 1, &["SELECT 1", "INSERT INTO t VALUES (2)"]);
        until(&mut rx, |ev| matches!(ev, DbEvent::Started { index: 1, .. })).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        meet(fate, &path);
        other.execute_batch("ROLLBACK").unwrap();
        let events = settled(&session, &mut rx, 1).await;
        assert_eq!(refused(&events).map(|a| a.replaced), Some(fate == Fate::Replaced), "{fate:?}: {events:?}");
    }
}

/// The file goes while the statement that commits runs, after the look before it: a write that
/// waits for another connection's lock gives the time for that. It is done, and said not to be
/// in the file at the path.
#[tokio::test]
async fn a_commit_into_a_file_that_went_meanwhile_is_said() {
    for fate in FATES {
        let dir = Scratch::new(&format!("astray-meanwhile-{fate:?}"));
        let path = dir.db("f.db", "PRAGMA journal_mode = WAL; CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        let mut opts = options(10);
        opts.lock_wait = Some(std::time::Duration::from_secs(8));
        let (session, mut rx) = query(&profile(&path), opts).await;
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        // The first statement's end says that the second one began, and has been looked at once
        // the lock is asked for.
        execute(&session, 1, &["SELECT 1", "INSERT INTO t VALUES (2)"]);
        until(&mut rx, |ev| matches!(ev, DbEvent::Started { index: 1, .. })).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        meet(fate, &path);
        other.execute_batch("ROLLBACK").unwrap();
        let events = settled(&session, &mut rx, 1).await;
        let done = events.iter().position(|ev| matches!(ev, DbEvent::Done { outcome: Outcome::Affected(1), .. }));
        let said = events.iter().position(
            |ev| matches!(ev, DbEvent::FileAstray { astray, committed: true } if astray.replaced == (fate == Fate::Replaced)),
        );
        assert!(done.is_some() && done < said, "{fate:?}: {events:?}");
        // What SQLite left is named, and is still there.
        let Some(DbEvent::FileAstray { astray, .. }) = said.map(|i| &events[i]) else { unreachable!() };
        assert_eq!(astray.beside, ["f.db-wal", "f.db-shm"], "{fate:?}");
        assert!(astray.beside.iter().all(|n| dir.path().join(n).exists()));
    }
}

/// What stays beside the path is named by what is there: the write-ahead log with committed rows,
/// the journal of a transaction only where another file could take it, and nothing for a file
/// that has none.
#[tokio::test]
async fn the_files_left_beside_the_path_are_named() {
    for fate in FATES {
        let (_dir, path, session, mut rx) = opened("beside", "WAL").await;
        run(&session, &mut rx, 1, &["INSERT INTO t VALUES (2)"]).await;
        meet(fate, &path);
        let events = run(&session, &mut rx, 2, &["INSERT INTO t VALUES (3)"]).await;
        assert_eq!(refused(&events).unwrap().beside, ["f.db-wal", "f.db-shm"], "{fate:?}");
        assert!(events.iter().any(|ev| matches!(ev, DbEvent::FileAstray { committed: false, .. })), "{events:?}");
        assert_eq!(datarig_core::held::astray(&path).unwrap().beside, ["f.db-wal", "f.db-shm"]);

        let (_dir, path, session, mut rx) = opened("beside", "DELETE").await;
        // Past the library's cache, so that the journal is on the disk.
        let big = "INSERT INTO t WITH n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 9) \
                   SELECT hex(zeroblob(600)) FROM n";
        let update = "UPDATE t SET a = 2";
        run(&session, &mut rx, 1, &["PRAGMA cache_size = 1", big, "BEGIN", update]).await;
        meet(fate, &path);
        let events = run(&session, &mut rx, 2, &["COMMIT"]).await;
        let beside = &refused(&events).unwrap().beside;
        match fate {
            Fate::Replaced => assert_eq!(beside, &["f.db-journal"]),
            Fate::Moved | Fate::Deleted => assert!(beside.is_empty(), "{beside:?}"),
        }
    }
}

/// A link of the path that leads to another file now: the profile's path is what the user opens.
#[tokio::test]
async fn a_link_that_leads_elsewhere_is_another_file() {
    let dir = Scratch::new("astray-link");
    let one = dir.db("one.db", "CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    let two = dir.db("two.db", "CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    let link = dir.path().join("link.db");
    std::os::unix::fs::symlink(&one, &link).unwrap();
    let (session, mut rx) = query(&profile(&link), options(10)).await;
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&two, &link).unwrap();
    let events = run(&session, &mut rx, 1, &["INSERT INTO t VALUES (2)"]).await;
    let why = refused(&events).unwrap();
    assert!(why.replaced && why.beside.is_empty(), "{why:?}");
    assert_eq!((rows(&one), rows(&two)), ("1".to_string(), "1".to_string()));
}
