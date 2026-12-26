//! What stays in the `-wal` file once datarig's sessions closed (#1220). The library moves its
//! rows into the database as the last connection closes, but not when that one may only read, as
//! the explorer's session does. What another program does is done by **another process**: this
//! test program runs itself again for that.
#![cfg(unix)]

mod common;

use common::*;
use datarig_core::driver::{ConnectOptions, DbError, DbEvent, Session, SessionRole};
use datarig_core::held::{self, At};
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use tokio::sync::mpsc::UnboundedReceiver;

const FILE: &str = "DATARIG_TEST_SQLITE_WAL_FILE";
const SQL: &str = "DATARIG_TEST_SQLITE_WAL_SQL";

/// The other process, when it is one: runs its statements, says so, and keeps the file open until
/// its input ends.
#[test]
fn another_process() {
    let Some(path) = std::env::var_os(FILE) else { return };
    let conn = Connection::open(PathBuf::from(path)).unwrap();
    conn.execute_batch(&std::env::var(SQL).unwrap()).unwrap();
    println!("\nREADY");
    let _ = std::io::stdin().read_line(&mut String::new());
}

struct Other(Child, BufReader<ChildStdout>);

impl Other {
    fn at(path: &Path, sql: &str) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["another_process", "--exact", "--nocapture", "--test-threads=1"])
            .env(FILE, path)
            .env(SQL, sql)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let ready = out.by_ref().lines().map_while(Result::ok).any(|l| l == "READY");
        assert!(ready, "the other process did its statements");
        Self(child, out)
    }

    fn ends(mut self) {
        drop(self.0.stdin.take());
        let _ = self.1.read_to_string(&mut String::new());
        self.0.wait().unwrap();
    }
}

fn wal(path: &Path) -> u64 {
    fs::metadata(path.with_file_name("f.db-wal")).map_or(0, |m| m.len())
}

/// The rows of a copy of the database file alone.
fn alone(dir: &Scratch, path: &Path) -> String {
    let copy = dir.path().join("copy.db");
    fs::copy(path, &copy).unwrap();
    rows(&copy)
}

fn rows(path: &Path) -> String {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    conn.query_row("SELECT coalesce(group_concat(a), '') FROM t", [], |r| r.get(0)).unwrap()
}

type Conn = (Session, UnboundedReceiver<DbEvent>);

fn file(tag: &str) -> (Scratch, PathBuf) {
    let dir = Scratch::new(&format!("wal-{tag}"));
    let path = dir.db("f.db", "PRAGMA journal_mode = WAL; CREATE TABLE t(a);");
    (dir, path)
}

async fn explorer(path: &Path) -> Conn {
    let (meta, mut rx) = connect(&profile(path), SessionRole::Meta, ConnectOptions::new(10, SessionRole::Meta, "it"));
    until(&mut rx, |ev| matches!(ev, DbEvent::Keys(_))).await;
    (meta, rx)
}

async fn run(conn: &mut Conn, id: u64, statements: &[&str]) -> Vec<DbEvent> {
    execute(&conn.0, id, statements);
    answer(&mut conn.1, id).await
}

async fn closed(conn: Conn) {
    let (session, mut rx) = conn;
    session.close();
    while rx.recv().await.is_some() {}
}

/// Whichever session closes last, every committed row is in the database file, and one of a
/// transaction that was open is not.
#[tokio::test]
async fn every_row_is_in_the_file_once_the_sessions_closed() {
    for order in ["query first", "explorer first", "at once"] {
        let (dir, path) = file("order");
        let mut query = query(&profile(&path), options(10)).await;
        let meta = explorer(&path).await;
        run(&mut query, 1, &["INSERT INTO t VALUES (1)", "INSERT INTO t VALUES (2)"]).await;
        run(&mut query, 2, &["BEGIN", "INSERT INTO t VALUES (3)"]).await;
        assert!(wal(&path) > 0);
        match order {
            "query first" => {
                closed(query).await;
                closed(meta).await;
            }
            "explorer first" => {
                closed(meta).await;
                closed(query).await;
            }
            _ => {
                query.0.close();
                meta.0.close();
                let (mut one, mut two) = (query.1, meta.1);
                while one.recv().await.is_some() {}
                while two.recv().await.is_some() {}
            }
        }
        assert_eq!((wal(&path), alone(&dir, &path).as_str()), (0, "1,2"), "{order}");
        assert_eq!(held::left(Some(&path)), [], "{order}");
    }
}

/// One tab of several closes: the last that may write moves the rows, and only it.
#[tokio::test]
async fn the_last_session_that_may_write_moves_the_rows() {
    let (dir, path) = file("tabs");
    let mut one = query(&profile(&path), options(10)).await;
    let mut two = query(&profile(&path), options(10)).await;
    let meta = explorer(&path).await;
    run(&mut one, 1, &["INSERT INTO t VALUES (1)"]).await;
    closed(one).await;
    assert!(wal(&path) > 0, "another tab is still there");
    run(&mut two, 1, &["INSERT INTO t VALUES (2)"]).await;
    closed(two).await;
    assert_eq!((wal(&path), alone(&dir, &path).as_str()), (0, "1,2"));
    closed(meta).await;
}

/// Another program reads: the rows have to stay. That is known afterwards, the file itself opens
/// as ever, and one that takes its place does not.
#[tokio::test]
async fn rows_that_have_to_stay_are_known_and_guard_the_path() {
    let (dir, path) = file("stays");
    let mut query_one = query(&profile(&path), options(10)).await;
    run(&mut query_one, 1, &["INSERT INTO t VALUES (1)"]).await;
    let other = Other::at(&path, "BEGIN; SELECT count(*) FROM t;");
    run(&mut query_one, 2, &["INSERT INTO t VALUES (2)"]).await;
    let start = std::time::Instant::now();
    closed(query_one).await;
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "it waits briefly");
    let left = held::left(Some(&path));
    assert_eq!(left.iter().map(|a| a.at).collect::<Vec<_>>(), [At::Here]);
    assert_eq!(left[0].beside, ["f.db-wal", "f.db-shm"]);
    // In its place it is no danger.
    let mut again = query(&profile(&path), options(10)).await;
    run(&mut again, 1, &["INSERT INTO t VALUES (3)"]).await;
    closed(again).await;
    // Another file comes there.
    let new = Connection::open(dir.path().join("new.db")).unwrap();
    new.execute_batch("CREATE TABLE t(a); INSERT INTO t VALUES ('new');").unwrap();
    new.close().unwrap();
    fs::rename(&path, dir.path().join("old.db")).unwrap();
    fs::rename(dir.path().join("new.db"), &path).unwrap();
    let (_session, mut rx) = connect(&profile(&path), SessionRole::Query, options(10));
    let ev = next(&mut rx).await;
    assert!(matches!(ev, DbEvent::ConnectFailed { error: DbError::OldFilesBeside(_), .. }), "{ev:?}");
    other.ends();
}

/// The command the guide gives, once the other program is closed.
#[tokio::test]
async fn the_command_of_the_guide_leaves_every_row_in_the_file() {
    let (dir, path) = file("guide");
    let mut query = query(&profile(&path), options(10)).await;
    run(&mut query, 1, &["INSERT INTO t VALUES (1)"]).await;
    let other = Other::at(&path, "BEGIN; SELECT count(*) FROM t;");
    run(&mut query, 2, &["INSERT INTO t VALUES (2)"]).await;
    closed(query).await;
    assert!(wal(&path) > 0);
    other.ends();
    Other::at(&path, "PRAGMA wal_checkpoint(TRUNCATE);").ends();
    assert_eq!((wal(&path), alone(&dir, &path).as_str()), (0, "1,2"));
    assert_eq!(held::left(Some(&path)), []);
}

/// A read-only profile writes nothing as it closes either, and says nothing of what is another
/// program's.
#[tokio::test]
async fn a_read_only_profile_leaves_everything_as_it_is() {
    let (_dir, path) = file("read-only");
    let other = Other::at(&path, "INSERT INTO t VALUES (1);");
    let (size, before) = (wal(&path), fs::metadata(&path).unwrap().modified().unwrap());
    let mut opts = options(10);
    opts.read_only = true;
    let mut query = query(&profile(&path), opts).await;
    let meta = explorer(&path).await;
    run(&mut query, 1, &["SELECT a FROM t"]).await;
    closed(query).await;
    closed(meta).await;
    assert!(size > 0 && wal(&path) == size);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    assert_eq!(held::left(Some(&path)), []);
    other.ends();
}

/// The path leads to another file as the session closes: nothing is moved anywhere.
#[tokio::test]
async fn nothing_is_moved_for_a_path_that_leads_elsewhere() {
    let (dir, path) = file("elsewhere");
    let mut query = query(&profile(&path), options(10)).await;
    run(&mut query, 1, &["INSERT INTO t VALUES (1)"]).await;
    let size = wal(&path);
    fs::rename(&path, dir.path().join("old.db")).unwrap();
    fs::write(&path, "another file").unwrap();
    closed(query).await;
    assert!(size > 0 && wal(&path) == size);
    assert_eq!(fs::read(&path).unwrap(), b"another file");
    assert_eq!(held::left(Some(&path))[0].at, At::Another);
}

/// The file was away, another program wrote to it there and moved its rows into it: back beside
/// the old `-wal` file those rows would be lost. Seen, and refused until the files are put right.
#[tokio::test]
async fn a_file_that_was_changed_while_it_was_away_is_not_gone_on_with() {
    let (dir, path) = file("changed");
    let mut query = query(&profile(&path), options(10)).await;
    run(&mut query, 1, &["INSERT INTO t VALUES (1)"]).await;
    run(&mut query, 2, &["BEGIN", "INSERT INTO t VALUES (2)"]).await;
    let moved = dir.path().join("moved.db");
    fs::rename(&path, &moved).unwrap();
    let refused = |events: &[DbEvent]| {
        events.iter().find_map(|ev| match ev {
            DbEvent::Failed { error: DbError::FileAstray { astray, .. }, .. } => Some(astray.at),
            _ => None,
        })
    };
    assert_eq!(refused(&run(&mut query, 3, &["COMMIT"]).await), Some(At::Nothing));
    let sql = "CREATE TABLE theirs(b); INSERT INTO theirs VALUES (1); PRAGMA wal_checkpoint(PASSIVE);";
    Other::at(&moved, sql).ends();
    fs::rename(&moved, &path).unwrap();
    for id in [4, 5] {
        assert_eq!(refused(&run(&mut query, id, &["COMMIT"]).await), Some(At::Changed));
    }
    let size = wal(&path);
    closed(query).await;
    assert_eq!(wal(&path), size, "left as it is");
    let (_session, mut rx) = connect(&profile(&path), SessionRole::Query, options(10));
    let ev = next(&mut rx).await;
    assert!(
        matches!(&ev, DbEvent::ConnectFailed { error: DbError::OldFilesBeside(a), .. } if a.at == At::Changed),
        "{ev:?}"
    );
}
