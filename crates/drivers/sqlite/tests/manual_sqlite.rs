//! Manual commit (`TxRule::Manual`, `DbCommand::EndTx`, `ApplyTx::Keep`) on real files, in the
//! rollback journal's mode and in WAL: what opens the transaction, what a failed run leaves of
//! it, how it ends, and what another connection to the file sees and waits for meanwhile.

mod common;

use common::*;
use datarig_core::driver::{
    ApplyTx, DbCommand, DbError, DbEvent, Outcome, PagingMode, ServerEnd, Session, TxOutcome, TxRule, TxStep,
};
use datarig_core::edit::{Expect, Origin, Step};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

const TABLES: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT UNIQUE);
    INSERT INTO t VALUES (1, 'a'), (2, 'b'), (3, 'c');
    CREATE TABLE p(id INTEGER PRIMARY KEY);
    CREATE TABLE ch(id INTEGER, pid REFERENCES p(id) DEFERRABLE INITIALLY DEFERRED);
    CREATE TABLE g(x);
    CREATE TRIGGER no_nines BEFORE INSERT ON g WHEN new.x = 9 BEGIN SELECT RAISE(ROLLBACK, 'no nines'); END;";

const OPEN: TxStep = TxStep::Open;
const READ: TxStep = TxStep::ReadOnly;
const AS_IS: TxStep = TxStep::AsIs;

/// A write that runs until it is stopped.
const ENDLESS_WRITE: &str =
    "INSERT INTO g WITH RECURSIVE c(x) AS (SELECT 10 UNION ALL SELECT x + 1 FROM c) SELECT x FROM c";

struct Db {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    path: PathBuf,
    id: u64,
    _dir: Scratch,
}

impl Db {
    async fn new(tag: &str, mode: &str) -> Self {
        let dir = Scratch::new(&format!("manual-{tag}-{mode}"));
        let path = dir.db("f.db", &format!("PRAGMA journal_mode = {mode}; {TABLES}"));
        let (session, rx) = query(&profile(&path), options(10)).await;
        Self { session, rx, path, id: 0, _dir: dir }
    }

    /// Run `statements`, each with its step; every event up to the session's answer to a peek
    /// after it, in words.
    async fn run(&mut self, statements: &[(&str, TxStep)]) -> Vec<String> {
        self.send(statements);
        self.settled().await
    }

    fn send(&mut self, statements: &[(&str, TxStep)]) {
        self.id += 1;
        self.session.send(DbCommand::Execute {
            id: self.id,
            statements: statements.iter().map(|s| s.0.to_string()).collect(),
            paging: PagingMode::NoHold,
            tx: TxRule::Manual { steps: statements.iter().map(|s| s.1).collect(), idle_timeout: None },
            max_rows: None,
        });
    }

    async fn end(&mut self, commit: bool) -> Vec<String> {
        self.id += 1;
        self.session.send(DbCommand::EndTx { id: self.id, commit });
        self.settled().await
    }

    /// The events up to the answer of a command the session does not serve, which comes last.
    async fn settled(&mut self) -> Vec<String> {
        self.session.send(DbCommand::FetchMore { id: u64::MAX });
        let last = |ev: &DbEvent| matches!(ev, DbEvent::Page { id: u64::MAX, .. });
        let mut events = until(&mut self.rx, last).await;
        events.pop();
        events.iter().filter_map(words).collect()
    }
}

/// What a test compares of an event.
fn words(ev: &DbEvent) -> Option<String> {
    Some(match ev {
        DbEvent::Started { .. } | DbEvent::Finished { .. } | DbEvent::StepRows { .. } | DbEvent::Released { .. } => {
            return None;
        }
        DbEvent::FileLocked(_) | DbEvent::FileRead(_) => return None,
        DbEvent::ReadersWait => "readers wait".into(),
        DbEvent::Done { outcome: Outcome::Affected(n), .. } => format!("{n} rows"),
        DbEvent::Done { .. } => "done".into(),
        DbEvent::Page { rows, .. } => format!("page {}", rows.len()),
        DbEvent::ManualBegun { index, .. } => format!("begun {index}"),
        DbEvent::ManualRolledBack { index, .. } => format!("rolled back {index}"),
        DbEvent::RunRolledBack { .. } => "run undone".into(),
        DbEvent::RunKept { .. } => "run kept".into(),
        DbEvent::Block(open) => format!("block {open}"),
        DbEvent::TxOpen(open) => format!("open {open}"),
        DbEvent::TxClosedBy { how: ServerEnd::RolledBack, .. } => "ended by the library".into(),
        DbEvent::TxEnded { outcome: TxOutcome::Committed, .. } => "committed".into(),
        DbEvent::TxEnded { outcome: TxOutcome::RolledBack, .. } => "rolled back".into(),
        DbEvent::Failed { cancelled: true, .. } => "cancelled".into(),
        DbEvent::Failed { error: DbError::Server(m), .. } => format!("error {m}"),
        DbEvent::Failed { error: DbError::LockTimeout(_), .. } => "locked".into(),
        DbEvent::Failed { error: DbError::TxStillOpen(e), .. } => match &**e {
            DbError::LockTimeout(_) => "still open: locked".into(),
            e => format!("still open: {}", e.raw()),
        },
        DbEvent::Failed { error, .. } => format!("{error:?}"),
        other => format!("{other:?}"),
    })
}

/// What another connection reads of the file (it never waits).
fn seen(path: &Path, sql: &str) -> String {
    let other = Connection::open(path).unwrap();
    other.busy_timeout(Duration::ZERO).unwrap();
    match other.query_row(sql, [], |r| r.get::<_, String>(0)) {
        Ok(v) => v,
        Err(e) => e.to_string(),
    }
}

const ALL: &str = "SELECT group_concat(v, ',') FROM (SELECT v FROM t ORDER BY id)";
const BEGUN: [&str; 4] = ["begun 0", "block true", "open true", "1 rows"];

/// Another connection takes the file's write lock, or finds it taken.
fn write_lock(path: &Path) -> bool {
    let other = Connection::open(path).unwrap();
    other.busy_timeout(Duration::ZERO).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_ok()
}

#[tokio::test]
async fn the_first_write_opens_it_and_it_ends_when_asked() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("ends", mode).await;
        // Reads take no lock and open nothing.
        assert_eq!(db.run(&[("SELECT random() FROM t", READ)]).await, ["page 3"]);
        assert!(write_lock(&db.path));
        // Before the write that opens it a read runs outside; the read after it runs inside.
        let events = db.run(&[("SELECT 1", READ), ("INSERT INTO t VALUES (4, 'd')", OPEN), (ALL, READ)]).await;
        assert_eq!(events, ["begun 1", "block true", "open true", "page 1"], "{mode}");
        assert!(!write_lock(&db.path), "{mode}: the file's write lock is held");
        assert_eq!(seen(&db.path, ALL), "a,b,c", "{mode}: another connection reads what was there");
        assert_eq!(db.run(&[("DELETE FROM t WHERE id = 1", OPEN)]).await, ["1 rows"], "it joins the open one");
        assert_eq!(db.end(true).await, ["committed", "block false", "open false"], "{mode}");
        assert_eq!(seen(&db.path, ALL), "b,c,d", "{mode}");
        assert!(write_lock(&db.path));
        // DDL is rolled back with the rest.
        assert_eq!(db.run(&[("CREATE TABLE n(a)", OPEN), ("DELETE FROM t", OPEN)]).await.last().unwrap(), "3 rows");
        assert_eq!(db.end(false).await, ["rolled back", "block false", "open false"], "{mode}");
        assert_eq!(seen(&db.path, ALL), "b,c,d", "{mode}");
        assert_eq!(seen(&db.path, "SELECT count(*) || '' FROM sqlite_schema WHERE name = 'n'"), "0", "{mode}");
        assert_eq!(db.end(true).await, ["NoTransaction"]);
    }
}

#[tokio::test]
async fn a_first_run_that_fails_leaves_no_transaction() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("first", mode).await;
        let unique = "error UNIQUE constraint failed: t.v";
        let events = db.run(&[("INSERT INTO t VALUES (4, 'a')", OPEN)]).await;
        assert_eq!(events, [unique, "rolled back 0"], "{mode}: never said open");
        // The run's own earlier statements go with it.
        let events = db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN), ("INSERT INTO t VALUES (5, 'a')", OPEN)]).await;
        let said = ["begun 0", "block true", "open true", unique, "rolled back 0", "block false", "open false"];
        assert_eq!(events, said, "{mode}");
        assert!(write_lock(&db.path));
        assert_eq!(seen(&db.path, ALL), "a,b,c", "{mode}");
        // A text the library cannot read takes no lock: nothing was opened.
        let events = db.run(&[("INSERT INTO nope VALUES (1)", OPEN)]).await;
        assert_eq!(events, ["error no such table: nope"], "{mode}");
    }
}

#[tokio::test]
async fn a_run_that_fails_in_the_open_transaction_is_undone_alone() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("later", mode).await;
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN);
        // `OR FAIL` keeps the rows before the one that failed: the savepoint takes them back,
        // and the statement before it.
        let events = db
            .run(&[("DELETE FROM t WHERE id = 1", OPEN), ("INSERT OR FAIL INTO t VALUES (5, 'e'), (6, 'b')", OPEN)])
            .await;
        assert_eq!(events, ["error UNIQUE constraint failed: t.v", "run undone"], "{mode}");
        assert_eq!(db.run(&[("SELECT * FROM t WHERE v IN ('a', 'd', 'e')", READ)]).await, ["page 2"], "{mode}");
        // A cancelled read undoes nothing of the transaction.
        db.send(&[("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c", READ)]);
        tokio::time::sleep(Duration::from_millis(100)).await;
        db.session.cancel();
        assert_eq!(db.settled().await, ["cancelled", "run undone"], "{mode}");
        assert_eq!(db.end(true).await[0], "committed");
        assert_eq!(seen(&db.path, ALL), "a,b,c,d", "{mode}");
    }
}

#[tokio::test]
async fn what_ends_the_whole_transaction_in_the_library_is_said() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("whole", mode).await;
        let ended = ["ended by the library", "block false", "open false"];
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN);
        let events = db.run(&[("INSERT INTO g VALUES (9)", OPEN)]).await;
        assert_eq!(events[0], "error no nines", "{mode}");
        assert_eq!(events[1..], ended, "{mode}");
        assert_eq!(seen(&db.path, ALL), "a,b,c", "{mode}");
        // A write stopped by a cancel, under the run's savepoint.
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN);
        db.send(&[(ENDLESS_WRITE, OPEN)]);
        tokio::time::sleep(Duration::from_millis(100)).await;
        db.session.cancel();
        let events = db.settled().await;
        assert_eq!(events[0], "cancelled", "{mode}");
        assert_eq!(events[1..], ended, "{mode}");
        assert_eq!(seen(&db.path, ALL), "a,b,c", "{mode}");
        assert_eq!(db.end(true).await, ["NoTransaction"], "{mode}");
        // The next write opens another.
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN, "{mode}");
    }
}

#[tokio::test]
async fn a_refused_commit_leaves_it_open_and_a_second_one_commits() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("refused", mode).await;
        // A deferred foreign key, broken and then mended.
        assert_eq!(db.run(&[("INSERT INTO ch VALUES (1, 99)", OPEN)]).await, BEGUN);
        assert_eq!(db.end(true).await, ["still open: FOREIGN KEY constraint failed"], "{mode}");
        assert_eq!(db.run(&[("INSERT INTO p VALUES (99)", OPEN)]).await, ["1 rows"], "{mode}");
        assert_eq!(db.end(true).await, ["committed", "block false", "open false"], "{mode}");
        // Another connection reads: only the rollback journal's commit waits for it.
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN);
        {
            let other = Connection::open(&db.path).unwrap();
            let mut stmt = other.prepare("SELECT * FROM t").unwrap();
            let mut rows = stmt.query([]).unwrap();
            assert!(rows.next().unwrap().is_some());
            let said = db.end(true).await;
            match mode {
                "WAL" => assert_eq!(said[0], "committed"),
                _ => assert_eq!(said, ["readers wait", "still open: locked"]),
            }
        }
        if mode != "WAL" {
            assert_eq!(db.end(true).await[0], "committed", "{mode}: the reader is done");
        }
        assert_eq!(seen(&db.path, ALL), "a,b,c,d", "{mode}");
    }
}

#[tokio::test]
async fn another_programs_lock_is_waited_for_and_then_nothing_is_begun() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("busy", mode).await;
        let other = Connection::open(&db.path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let start = Instant::now();
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, ["locked"], "{mode}");
        assert!(start.elapsed() >= Duration::from_millis(200), "it waited: {:?}", start.elapsed());
        other.execute_batch("COMMIT").unwrap();
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN, "{mode}");
    }
}

#[tokio::test]
async fn the_users_transaction_control_and_the_drivers_savepoints() {
    let mut db = Db::new("control", "DELETE").await;
    // A `COMMIT` in the run ends what the run opened; what fails after it undoes only its own.
    let events = db
        .run(&[
            ("INSERT INTO t VALUES (4, 'd')", OPEN),
            ("COMMIT", AS_IS),
            ("INSERT INTO t VALUES (5, 'e')", OPEN),
            ("INSERT INTO t VALUES (6, 'a')", OPEN),
        ])
        .await;
    let last = ["error UNIQUE constraint failed: t.v", "rolled back 2", "block false", "open false"];
    assert_eq!(events[events.len() - 4..], last, "{events:?}");
    assert_eq!(seen(&db.path, ALL), "a,b,c,d");
    // Names of the driver's are refused; the user's own savepoint works.
    assert_eq!(db.run(&[("INSERT INTO t VALUES (5, 'e')", OPEN)]).await, BEGUN);
    for sql in ["SAVEPOINT datarig_run", "ROLLBACK TO \"Datarig_x\"", "RELEASE [datarig_apply]"] {
        assert_eq!(db.run(&[(sql, AS_IS)]).await, ["ReservedSavepoint"], "{sql}");
    }
    assert_eq!(db.run(&[("SAVEPOINT mine", AS_IS)]).await, ["done"]);
    assert_eq!(db.run(&[("DELETE FROM t", OPEN)]).await, ["5 rows"]);
    assert_eq!(db.run(&[("ROLLBACK TO mine", AS_IS)]).await, ["done"]);
    assert_eq!(db.end(true).await[0], "committed");
    assert_eq!(seen(&db.path, ALL), "a,b,c,d,e");
    // A `BEGIN` of the user's: ended on request too, and a failure in it undoes no run.
    assert_eq!(db.run(&[("BEGIN", AS_IS)]).await, ["block true", "open true", "done"]);
    assert_eq!(db.run(&[("DELETE FROM t WHERE id = 5", OPEN)]).await, ["1 rows"]);
    assert_eq!(db.run(&[("SELEC 1", OPEN)]).await.len(), 1);
    assert_eq!(db.end(false).await, ["rolled back", "block false", "open false"]);
    assert_eq!(seen(&db.path, ALL), "a,b,c,d,e");
}

/// A write whose cancel comes before it started never reaches the library: the transaction
/// stays with all it held, and nothing is said of its end.
#[tokio::test]
async fn a_write_cancelled_before_it_started_loses_nothing() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("before", mode).await;
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN, "{mode}");
        // The session is at this read when the cancel of the write behind it comes.
        let read =
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000) SELECT max(x) FROM c";
        db.send(&[(read, READ)]);
        db.send(&[(ENDLESS_WRITE, OPEN)]);
        db.session.cancel();
        assert_eq!(db.settled().await, ["page 1", "cancelled"], "{mode}");
        assert_eq!(db.end(true).await[0], "committed", "{mode}");
        assert_eq!(seen(&db.path, ALL), "a,b,c,d", "{mode}");
    }
}

/// Who holds the file's write lock is the library's word: a transaction of the user's holds none
/// until its first write, one opened for manual commit from its start, and its end lets it go.
#[tokio::test]
async fn the_files_write_lock_is_said_as_it_is_taken_and_let_go() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("lock", mode).await;
        let mut lock = async |statements: &[(&str, TxStep)], end: Option<bool>| {
            db.id += 1;
            match end {
                Some(commit) => db.session.send(DbCommand::EndTx { id: db.id, commit }),
                None => db.send(statements),
            };
            db.session.send(DbCommand::FetchMore { id: u64::MAX });
            let events = until(&mut db.rx, |ev| matches!(ev, DbEvent::Page { id: u64::MAX, .. })).await;
            let said = |ev: &DbEvent| if let DbEvent::FileLocked(l) = ev { Some(*l) } else { None };
            events.iter().filter_map(said).collect::<Vec<_>>()
        };
        assert_eq!(lock(&[("INSERT INTO t VALUES (4, 'd')", OPEN)], None).await, [true], "{mode}");
        assert_eq!(
            lock(&[("INSERT INTO t VALUES (5, 'a')", OPEN)], None).await,
            [false; 0],
            "{mode}: a failed run keeps it"
        );
        assert_eq!(lock(&[], Some(true)).await, [false], "{mode}");
        assert_eq!(lock(&[("INSERT INTO t VALUES (5, 'a')", OPEN)], None).await, [false; 0], "{mode}: never said open");
        assert_eq!(
            lock(&[("BEGIN", AS_IS), ("SELECT * FROM t", READ)], None).await,
            [false; 0],
            "{mode}: it only reads"
        );
        let temporary = [("CREATE TEMP TABLE s(a)", AS_IS), ("INSERT INTO s VALUES (1)", AS_IS)];
        assert_eq!(lock(&temporary, None).await, [false; 0], "{mode}: a temporary table is not in the file");
        assert_eq!(lock(&[("DELETE FROM t WHERE id = 1", OPEN)], None).await, [true], "{mode}");
        assert_eq!(lock(&[("ROLLBACK", AS_IS)], None).await, [false], "{mode}");
    }
}

/// `VACUUM` opens nothing: it runs outside, by itself, and the barrier against attaching a
/// database is up again after it. In the open transaction it fails and takes nothing with it.
#[tokio::test]
async fn vacuum_runs_outside_and_leaves_an_open_transaction_alone() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("vacuum", mode).await;
        assert_eq!(db.run(&[("VACUUM", AS_IS)]).await, ["done"], "{mode}");
        assert!(write_lock(&db.path), "{mode}: no transaction is left open");
        let refused = db.run(&[("ATTACH '' AS e", AS_IS)]).await;
        assert!(refused[0].contains("authoriz"), "{mode}: {refused:?}");
        assert_eq!(db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await, BEGUN, "{mode}");
        let events = db.run(&[("VACUUM", AS_IS)]).await;
        assert_eq!(events, ["error cannot VACUUM from within a transaction", "run undone"], "{mode}");
        assert_eq!(db.end(true).await[0], "committed", "{mode}");
        assert_eq!(seen(&db.path, ALL), "a,b,c,d", "{mode}");
        assert_eq!(db.run(&[("VACUUM", AS_IS)]).await, ["done"], "{mode}: once it ended");
    }
}

#[tokio::test]
async fn a_read_the_library_says_writes_never_commits_by_itself() {
    let mut db = Db::new("misread", "DELETE").await;
    // Taken for a read by whoever sent it: the library's word opens the transaction.
    let events = db.run(&[("WITH x AS (SELECT 1) DELETE FROM t WHERE id = 1", READ)]).await;
    assert_eq!(events, BEGUN);
    assert_eq!(db.end(false).await[0], "rolled back");
    assert_eq!(seen(&db.path, ALL), "a,b,c");
}

#[tokio::test]
async fn a_result_held_in_it_ends_with_it() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("held", mode).await;
        let numbers = "WITH RECURSIVE c(x) AS (SELECT 10 UNION ALL SELECT x + 1 FROM c WHERE x < 40)";
        let insert = format!("INSERT INTO g {numbers} SELECT x FROM c");
        assert_eq!(db.run(&[(&insert, OPEN)]).await.last().unwrap(), "31 rows");
        // More than a page: held in the transaction, its savepoint gone, read on, then committed.
        db.send(&[("DELETE FROM g WHERE x = 10", OPEN), ("SELECT x FROM g", READ)]);
        let first = until(&mut db.rx, |e| matches!(e, DbEvent::Page { .. })).await;
        assert!(matches!(first.last(), Some(DbEvent::Page { more: true, .. })), "{first:?}");
        db.session.send(DbCommand::FetchMore { id: db.id });
        assert!(matches!(next(&mut db.rx).await, DbEvent::Page { more: true, .. }));
        assert_eq!(db.end(true).await, ["committed", "block false", "open false"], "{mode}");
        assert_eq!(seen(&db.path, "SELECT count(*) || '' FROM g"), "30", "{mode}");
    }
}

#[tokio::test]
async fn an_apply_opens_it_and_leaves_it_open() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("apply", mode).await;
        let step = |sql: &str, n| Step {
            sql: sql.into(),
            expect: Expect::Affected(n),
            origin: Origin::Row(0),
            one: false,
            alone: false,
            joins: None,
        };
        let keep = ApplyTx::Keep { idle_timeout: None };
        let apply = |id, steps| DbCommand::ApplyEdits { id, steps, tx: keep };
        db.session.send(apply(1001, vec![step("UPDATE t SET v = 'z' WHERE id = 1", 1)]));
        let said: Vec<_> = db.settled().await.into_iter().skip(1).collect();
        assert_eq!(said, ["begun 0", "block true", "open true"], "{mode}");
        assert_eq!(seen(&db.path, ALL), "a,b,c", "{mode}: nothing is committed");
        // One that fails inside keeps what was there; a run after it goes under its savepoint.
        db.session
            .send(apply(1002, vec![step("DELETE FROM t WHERE id = 2", 1), step("DELETE FROM t WHERE id = 9", 1)]));
        assert_eq!(db.settled().await.len(), 1, "{mode}: the answer alone");
        let events = db.run(&[("DELETE FROM t WHERE id = 3", OPEN), ("INSERT INTO t VALUES (7, 'b')", OPEN)]).await;
        assert_eq!(events.last().unwrap(), "run undone", "{mode}");
        assert_eq!(db.end(true).await[0], "committed");
        assert_eq!(seen(&db.path, ALL), "z,b,c", "{mode}");
        // One that fails on its own opens nothing.
        db.session.send(apply(1003, vec![step("DELETE FROM t WHERE id = 9", 1)]));
        assert_eq!(db.settled().await.len(), 1, "{mode}");
        assert!(write_lock(&db.path));
    }
}

#[tokio::test]
async fn closing_the_session_rolls_it_back() {
    for mode in ["DELETE", "WAL"] {
        let mut db = Db::new("close", mode).await;
        assert_eq!(db.run(&[("DELETE FROM t", OPEN)]).await.last().unwrap(), "3 rows");
        let Db { session, rx, path, _dir, .. } = db;
        session.close();
        drop(rx);
        let start = Instant::now();
        while !write_lock(&path) {
            assert!(start.elapsed() < Duration::from_secs(5), "{mode}: the lock is still held");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Rolled back, it still empties the `-wal` file and closes: the file is locked for a moment.
        let mut rows = seen(&path, ALL);
        while rows == "database is locked" && start.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(10)).await;
            rows = seen(&path, ALL);
        }
        assert_eq!(rows, "a,b,c", "{mode}");
    }
}

/// A commit that failed as the file was written, and that the library says is over: whether it
/// was kept is not known, and nothing says that it was rolled back.
#[cfg(unix)]
#[tokio::test]
async fn a_commit_the_file_failed_is_not_said_rolled_back() {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;
    let mut db = Db::new("io", "TRUNCATE").await;
    let folder = db.path.parent().unwrap().to_path_buf();
    set_permissions(&folder, Permissions::from_mode(0o555)).unwrap();
    // A user the permissions do not hold (root): nothing fails.
    let holds = std::fs::write(folder.join("probe"), "").is_err();
    let began = db.run(&[("INSERT INTO t VALUES (4, 'd')", OPEN)]).await;
    let said = db.end(true).await;
    set_permissions(&folder, Permissions::from_mode(0o755)).unwrap();
    if holds {
        assert_eq!(began, BEGUN);
        assert_eq!(said, ["CommitUnknown", "block false", "open false"]);
    }
}

/// A failed run with savepoints of its own is undone whole when they begin and end in it. One that
/// leaves a savepoint open, or goes back to one of an earlier run, cannot be: it is said to stay.
#[tokio::test]
async fn a_failed_run_with_savepoints_of_its_own_is_undone_or_said_to_stay() {
    const TWICE: &str = "INSERT INTO t VALUES (7, 'a')";
    const TEN: &str = "INSERT INTO t VALUES (10, 'x')";
    let unique = "error UNIQUE constraint failed: t.v";
    for (run, undone) in [
        (&["SAVEPOINT z", TEN, "RELEASE z", TWICE][..], true),
        (&["savepoint \"Z\"", TEN, "ROLLBACK TO z", "RELEASE SAVEPOINT z", TEN, TWICE], true),
        (&["SAVEPOINT z", TEN, TWICE], false),
        (&["SAVEPOINT z", TEN, "RELEASE y", TWICE], false),
    ] {
        let mut db = Db::new("own-savepoint", "DELETE").await;
        assert_eq!(db.run(&[("INSERT INTO t VALUES (9, 'i')", OPEN)]).await, BEGUN);
        let steps: Vec<_> = run.iter().map(|s| (*s, if s.starts_with("INSERT") { OPEN } else { AS_IS })).collect();
        let said = db.run(&steps).await;
        let last = if undone { "run undone" } else { "run kept" };
        assert_eq!(said.last().unwrap(), last, "{run:?}: {said:?}");
        assert!(said[0] == unique || said[0].contains("no such savepoint"), "{said:?}");
        assert_eq!(db.end(true).await[0], "committed", "{run:?}");
        let want = if undone { "a,b,c,i" } else { "a,b,c,i,x" };
        assert_eq!(seen(&db.path, ALL), want, "{run:?}");
    }
    // An earlier run's `[x]` is not this run's `x`: releasing it would end ours too, and with it the
    // way to undo the run alone.
    for (earlier, named) in [("\"[x]\"", "\"[x]\""), ("\"a\"\"b\"", "[a\"b]"), ("`'x'`", "\"'x'\""), ("[[x]", "\"[x\"")]
    {
        let mut db = Db::new("own-savepoint-names", "DELETE").await;
        assert_eq!(db.run(&[("INSERT INTO t VALUES (9, 'i')", OPEN)]).await, BEGUN);
        assert_eq!(db.run(&[(&format!("SAVEPOINT {earlier}"), AS_IS)]).await, ["done"]);
        let release = format!("RELEASE {named}");
        let said = db.run(&[("SAVEPOINT x", AS_IS), (TEN, OPEN), (&release, AS_IS), (TWICE, OPEN)]).await;
        assert_eq!(said.last().unwrap(), "run kept", "{earlier}: {said:?}");
        assert_eq!(db.end(true).await[0], "committed", "{earlier}: the earlier changes are there");
        assert_eq!(seen(&db.path, ALL), "a,b,c,i,x", "{earlier}");
    }
    // One left open on purpose is there for the next run, which may go back to it.
    let mut db = Db::new("own-savepoint-kept", "DELETE").await;
    db.run(&[("INSERT INTO t VALUES (9, 'i')", OPEN)]).await;
    db.run(&[("SAVEPOINT z", AS_IS), (TEN, OPEN)]).await;
    assert_eq!(db.run(&[("ROLLBACK TO z", AS_IS)]).await, ["done"]);
    db.end(true).await;
    assert_eq!(seen(&db.path, ALL), "a,b,c,i");
}

/// That a session reads the file is said while its transaction, or a result not read to its end,
/// keeps another one's commit waiting: not after a read that is over, and not with the write lock.
#[tokio::test]
async fn a_session_that_reads_the_file_says_so() {
    let dir = Scratch::new("reads");
    let path = dir.db("r.db", "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3);");
    let (session, mut rx) = query(&profile(&path), options(2)).await;
    let mut said = async |id, sql: &[&str], paging| {
        execute_in(&session, id, sql, None, paging);
        // The next command ends a held result.
        execute(&session, id + 1, &["PRAGMA user_version"]);
        let mut reads = Vec::new();
        loop {
            match next_any(&mut rx).await {
                DbEvent::FileRead(r) => reads.push(r),
                DbEvent::Page { id: i, .. } if i == id + 1 => return reads,
                _ => {}
            }
        }
    };
    assert_eq!(said(1, &["SELECT count(*) FROM t"], PagingMode::Hold).await, [false; 0], "over at once");
    assert_eq!(said(3, &["SELECT * FROM t"], PagingMode::Hold).await, [true, false], "held, then ended");
    assert_eq!(said(5, &["BEGIN", "SELECT count(*) FROM t"], PagingMode::Hold).await, [true], "in a transaction");
    assert_eq!(said(7, &["INSERT INTO t VALUES (4)"], PagingMode::Hold).await, [false], "it writes now");
    assert_eq!(said(9, &["ROLLBACK"], PagingMode::Hold).await, [false; 0]);
}
