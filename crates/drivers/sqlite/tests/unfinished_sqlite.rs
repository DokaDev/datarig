//! A file that a program left with an unfinished transaction: it ended before it could undo
//! what it had written to the file (its rollback journal is still there).

mod common;

use common::*;
use datarig_core::driver::{ConnectOptions, DbError, DbEvent, Driver, PingError, SessionRole};
use datarig_driver_sqlite::SqliteDriver;
use rusqlite::Connection;
use std::path::PathBuf;

/// A file as a program that was killed in a transaction past its page cache leaves it: the file
/// and its journal, copied while the transaction is open.
fn unfinished(dir: &Scratch) -> PathBuf {
    let live = dir.db("live.db", "CREATE TABLE t(id INTEGER PRIMARY KEY, b); INSERT INTO t VALUES (1, 'kept');");
    let conn = Connection::open(&live).unwrap();
    conn.execute_batch(
        "PRAGMA cache_size = 10; BEGIN; UPDATE t SET b = 'lost';
         WITH RECURSIVE c(x) AS (SELECT 2 UNION ALL SELECT x + 1 FROM c WHERE x < 3000)
         INSERT INTO t SELECT x, randomblob(500) FROM c;",
    )
    .unwrap();
    let path = dir.path().join("f.db");
    std::fs::copy(&live, &path).unwrap();
    std::fs::copy(dir.path().join("live.db-journal"), dir.path().join("f.db-journal")).unwrap();
    path
}

#[tokio::test]
async fn a_profile_that_may_write_connects_and_the_file_is_repaired() {
    let dir = Scratch::new("unfinished-rw");
    let path = unfinished(&dir);
    // The explorer's session comes first, and reads only.
    let opts = ConnectOptions::new(100, SessionRole::Meta, "it");
    let (_meta, mut rx) = connect(&profile(&path), SessionRole::Meta, opts);
    connected(&mut rx).await;
    assert!(matches!(next(&mut rx).await, DbEvent::UnfinishedRolledBack), "said right after it connected");
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    execute(&session, 1, &["SELECT count(*) || ' ' || max(b) FROM t"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!("nothing more is said of it") };
    assert_eq!(rows[0][0].as_deref(), Some("1 kept"), "nothing of the unfinished transaction");
}

/// A read-only profile never opens the file for writing, and a connection test never does: both
/// say what the file holds, and leave it and its journal as they are.
#[tokio::test]
async fn a_read_only_profile_and_a_test_say_what_the_file_holds() {
    let dir = Scratch::new("unfinished-ro");
    let path = unfinished(&dir);
    let journal = dir.path().join("f.db-journal");
    let before = (bytes(&path), bytes(&journal));
    for role in [SessionRole::Meta, SessionRole::Query] {
        let opts = ConnectOptions::new(100, role, "it").read_only(true);
        let (_session, mut rx) = connect(&profile(&path), role, opts);
        let said = next(&mut rx).await;
        assert!(
            matches!(said, DbEvent::ConnectFailed { error: DbError::UnfinishedTransaction, .. }),
            "{role:?}: {said:?}"
        );
    }
    let ping = SqliteDriver.ping(&profile(&path), std::time::Duration::from_secs(5), None).await;
    assert!(matches!(ping, Err(PingError::Failed(DbError::UnfinishedTransaction))), "{ping:?}");
    assert_eq!((bytes(&path), bytes(&journal)), before);
}

/// A tab's session that finds one (its program ended after the profile connected) says it too.
#[tokio::test]
async fn a_tab_that_finds_one_says_so() {
    let dir = Scratch::new("unfinished-tab");
    let (_session, mut rx) = query(&profile(&unfinished(&dir)), options(100)).await;
    assert!(matches!(next(&mut rx).await, DbEvent::UnfinishedRolledBack));
    // A journal that is only kept beside the file (`journal_mode = PERSIST`) is no leftover.
    let kept = dir.db("kept.db", "PRAGMA journal_mode = PERSIST; CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    assert!(bytes(&dir.path().join("kept.db-journal")).len() > 1);
    let (session, mut rx) = query(&profile(&kept), options(100)).await;
    execute(&session, 1, &["SELECT a FROM t"]);
    assert!(matches!(next(&mut rx).await, DbEvent::Page { .. }));
}

/// Set in the process that plays the other program: the file it works on.
const OTHER: &str = "DATARIG_TEST_SQLITE_OTHER";

/// While the other program (a process of its own) still works, with a part of its transaction in
/// the file, nothing is undone, whichever session comes: also one that opens the file for writing,
/// as after a look that found a leftover. The program's commit then holds all of it.
#[tokio::test]
async fn a_transaction_still_going_on_is_left_alone() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};
    if let Some(path) = std::env::var_os(OTHER) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "PRAGMA cache_size = 10; BEGIN;
             WITH RECURSIVE c(x) AS (SELECT 2 UNION ALL SELECT x + 1 FROM c WHERE x < 3000)
             INSERT INTO t SELECT x, randomblob(500) FROM c;",
        )
        .unwrap();
        println!("OTHER holds it");
        let _ = std::io::stdin().read(&mut [0]);
        conn.execute_batch("COMMIT").unwrap();
        println!("OTHER committed");
        return;
    }
    let dir = Scratch::new("unfinished-live");
    let path = dir.db("f.db", "CREATE TABLE t(id INTEGER PRIMARY KEY, b); INSERT INTO t VALUES (1, 'kept');");
    let mut other = Command::new(std::env::current_exe().unwrap())
        .args(["a_transaction_still_going_on_is_left_alone", "--exact", "--nocapture", "--test-threads=1"])
        .env(OTHER, &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(other.stdout.take().unwrap()).lines().map(Result::unwrap);
    assert!(lines.any(|l| l.contains("OTHER holds it")));
    assert!(bytes(&dir.path().join("f.db-journal")).len() > 1, "its journal is there");
    for (role, read_only) in [(SessionRole::Meta, false), (SessionRole::Query, false), (SessionRole::Query, true)] {
        let opts = ConnectOptions::new(100, role, "it").read_only(read_only);
        let (_session, mut rx) = connect(&profile(&path), role, opts);
        let said = next(&mut rx).await;
        let locked = DbError::Locked;
        assert!(
            matches!(&said, DbEvent::ConnectFailed { error: DbError::LockTimeout(_), .. })
                || matches!(&said, DbEvent::ConnectFailed { error, .. } if *error == locked),
            "{role:?} read-only {read_only}: {said:?}"
        );
    }
    other.stdin.take().unwrap().write_all(b"x").unwrap();
    assert!(lines.any(|l| l.contains("OTHER committed")));
    assert!(other.wait().unwrap().success());
    let conn = Connection::open(&path).unwrap();
    let kept: i64 = conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, 3000, "all of the other program's transaction");
}

/// A leftover in a file or a folder that may not be written: said in words, for a
/// profile that may write too.
#[cfg(unix)]
#[tokio::test]
async fn a_leftover_that_cannot_be_undone_is_said_in_words() {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;
    for (what, file, folder) in [("folder", 0o644, 0o555), ("file", 0o444, 0o755), ("both", 0o444, 0o555)] {
        let dir = Scratch::new(&format!("unfinished-{what}"));
        let path = unfinished(&dir);
        set_permissions(&path, Permissions::from_mode(file)).unwrap();
        set_permissions(dir.path(), Permissions::from_mode(folder)).unwrap();
        // A user the permissions do not hold (root): it is undone.
        let holds = std::fs::OpenOptions::new().write(true).open(&path).is_err()
            || std::fs::write(dir.path().join("probe"), "").is_err();
        let mut all = Vec::new();
        for role in [SessionRole::Meta, SessionRole::Query] {
            let (_session, mut rx) = connect(&profile(&path), role, ConnectOptions::new(100, role, "it"));
            all.push(next(&mut rx).await);
        }
        set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
        for said in all.iter().filter(|_| holds) {
            assert!(
                matches!(said, DbEvent::ConnectFailed { error: DbError::UnfinishedTransaction, .. }),
                "{what}: {said:?}"
            );
        }
    }
}
