//! The app's own reads of a table on a query session: a count of a result's rows, the rows of
//! each value of a column, and an export, whole or in chunks by the table's key.

mod common;

use common::*;
use datarig_core::driver::{DbCommand, DbError, DbEvent, ExportBatch, ExportGuard, ExportRead, PagingMode, Session};
use datarig_core::export::keyset::Keyset;
use datarig_core::sql::dialect::Dialect;
use datarig_core::sql::risk::sqlite::count_query;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, channel};

/// A table of `n` rows, `i` from 1, with a composite key (`g`, `i`) and text.
fn table(n: u32) -> String {
    format!(
        "CREATE TABLE t(g INTEGER NOT NULL, i INTEGER NOT NULL, s TEXT, PRIMARY KEY (g, i)) WITHOUT ROWID;
         WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {n})
         INSERT INTO t SELECT i % 3, i, 'v' || (i % 4) FROM c;"
    )
}

async fn counted(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> DbEvent {
    session.send(DbCommand::Count { id, sql: sql.into(), limit: None });
    next(rx).await
}

#[tokio::test]
async fn a_count_reads_the_rows_and_says_when_it_counted_in_the_users_block() {
    let dir = Scratch::new("count");
    let path = dir.db("f.db", &table(25));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    let all = count_query("SELECT * FROM t WHERE s = 'v1'").unwrap();
    let DbEvent::Counted { id: 1, result: Ok(7), snapshot: false } = counted(&session, &mut rx, 1, &all).await else {
        panic!("seven rows, outside a block")
    };
    execute_in(&session, 2, &["BEGIN"], None, PagingMode::NoHold);
    answer(&mut rx, 2).await;
    execute_in(&session, 3, &["DELETE FROM t WHERE i = 1"], None, PagingMode::NoHold);
    answer(&mut rx, 3).await;
    // In the block: what it changed, in one state of the file.
    let DbEvent::Counted { id: 4, result: Ok(6), snapshot: true } = counted(&session, &mut rx, 4, &all).await else {
        panic!("six rows in the block")
    };
    execute_in(&session, 5, &["ROLLBACK"], None, PagingMode::NoHold);
    answer(&mut rx, 5).await;
    let DbEvent::Counted { result: Ok(7), .. } = counted(&session, &mut rx, 6, &all).await else { panic!() };
}

#[tokio::test]
async fn only_a_read_that_may_run_again_is_counted_and_the_file_is_unchanged() {
    let dir = Scratch::new("count-refused");
    let path = dir.db("f.db", &table(5));
    let before = bytes(&path);
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    for (id, sql) in [
        "SELECT COUNT(*) FROM (\nSELECT * FROM t\n) AS datarig_count; DELETE FROM t",
        "SELECT COUNT(*) FROM (\nSELECT random()\n) AS datarig_count",
        "DELETE FROM t",
    ]
    .into_iter()
    .enumerate()
    {
        let id = id as u64 + 1;
        let ev = counted(&session, &mut rx, id, sql).await;
        assert!(matches!(ev, DbEvent::Counted { result: Err(DbError::NotRepeatable(_)), .. }), "{sql}: {ev:?}");
    }
    session.send(DbCommand::CheckRepeat { id: 9, sql: "SELECT * FROM t".into() });
    assert!(matches!(next(&mut rx).await, DbEvent::RepeatChecked { id: 9, result: Ok(()) }));
    session.send(DbCommand::CheckRepeat { id: 10, sql: "SELECT random()".into() });
    assert!(matches!(next(&mut rx).await, DbEvent::RepeatChecked { id: 10, result: Err(DbError::NotRepeatable(_)) }));
    drop(session);
    assert_eq!(bytes(&path), before);
}

#[tokio::test]
async fn a_count_stops_at_its_limit() {
    let dir = Scratch::new("count-limit");
    let path = dir.db("f.db", &table(1));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    let endless =
        count_query("WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c) SELECT i FROM c").unwrap();
    let limit = Duration::from_millis(200);
    session.send(DbCommand::Count { id: 1, sql: endless, limit: Some(limit) });
    let ev = next(&mut rx).await;
    assert!(matches!(ev, DbEvent::Counted { id: 1, result: Err(DbError::TimedOut(l)), .. } if l == limit), "{ev:?}");
    // The limit was the count's alone.
    let all = count_query("SELECT * FROM t").unwrap();
    let DbEvent::Counted { result: Ok(1), .. } = counted(&session, &mut rx, 2, &all).await else { panic!() };
}

#[tokio::test]
async fn group_counts_list_each_value_with_its_rows() {
    let dir = Scratch::new("group");
    let path = dir.db("f.db", &format!("{} INSERT INTO t VALUES (9, 100, NULL);", table(12)));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    let sql = "SELECT CASE WHEN length(CAST(\"s\" AS BLOB)) <= 4096 THEN \"s\" END, length(CAST(\"s\" AS BLOB)), \
               count(*) FROM \"main\".\"t\" GROUP BY \"s\" ORDER BY count(*) DESC LIMIT 201";
    session.send(DbCommand::GroupCount { id: 1, sql: sql.into(), limit: None });
    let DbEvent::GroupCounted { id: 1, result: Ok(counts), snapshot: false } = next(&mut rx).await else { panic!() };
    let mut got: Vec<(Option<String>, u64)> = counts.values.iter().map(|v| (v.value.clone(), v.rows)).collect();
    // Most rows first; values of as many rows in any order.
    got[..4].sort();
    let v = |s: &str, n: u64| (Some(s.to_string()), n);
    assert_eq!(got[..4], [v("v0", 3), v("v1", 3), v("v2", 3), v("v3", 3)]);
    assert_eq!(got[4], (None, 1));
    assert!(!counts.more);
}

/// A value shown as a value of another kind is shown too (a blob and text spelling it, a float's
/// infinity and the text `Inf`) is counted, but never one to pick: a filter writes the value as
/// its column's kind takes it.
#[tokio::test]
async fn a_value_shown_alike_as_another_kinds_is_counted_but_never_picked() {
    let dir = Scratch::new("group-alike");
    let path =
        dir.db("f.db", "CREATE TABLE f(s TEXT); INSERT INTO f VALUES (X'41'), ('0x41'), (9e999), ('Inf'), ('a');");
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    let sql = "SELECT CASE WHEN length(CAST(\"s\" AS BLOB)) <= 4096 THEN \"s\" END, length(CAST(\"s\" AS BLOB)), \
               count(*) FROM \"main\".\"f\" GROUP BY \"s\" ORDER BY count(*) DESC LIMIT 201";
    session.send(DbCommand::GroupCount { id: 1, sql: sql.into(), limit: None });
    let DbEvent::GroupCounted { result: Ok(counts), .. } = next(&mut rx).await else { panic!() };
    let picked: Vec<Option<String>> = counts.values.iter().filter(|v| !v.inexact).map(|v| v.value.clone()).collect();
    assert_eq!(picked, [Some("a".to_string())]);
    // The blob, the text `0x41`, and `Inf` (the column's affinity stored the float as its text).
    let alike: Vec<u64> = counts.values.iter().filter(|v| v.inexact && v.value.is_none()).map(|v| v.rows).collect();
    assert_eq!((alike.len(), alike.iter().sum::<u64>()), (3, 4));
}

/// Export `sql` on `session` as run `id`: its columns, its rows, and the answer.
async fn export(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    guard: ExportGuard,
) -> (Vec<Vec<Option<String>>>, Result<ExportRead, DbError>) {
    let (sink, mut batches) = channel(4);
    session.send(DbCommand::Export { id, sql: sql.into(), guard, sink, batch: 7 });
    let mut rows = Vec::new();
    while let Some(b) = batches.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows.extend(r);
        }
    }
    let DbEvent::Exported { id: got, result, .. } = next(rx).await else { panic!("the export's answer") };
    assert_eq!(got, id);
    (rows, result)
}

#[tokio::test]
async fn an_export_by_the_key_lets_the_file_go_between_chunks() {
    let dir = Scratch::new("keyset");
    let path = dir.db("f.db", &table(25));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    // The table's columns, as a result of `SELECT *` describes them.
    execute_in(&session, 1, &["SELECT * FROM t"], None, PagingMode::Hold);
    let DbEvent::Page { columns: Some(columns), .. } = next(&mut rx).await else { panic!() };
    session.send(DbCommand::ClosePortal { id: 1 });
    let names = ["g".to_string(), "i".to_string(), "s".to_string()];
    let mut k = Keyset::new(Dialect::Sqlite, "main", "t", &names[..2], &columns, &names, true).unwrap();
    k.chunk = 10;
    let other = rusqlite::Connection::open(&path).unwrap();
    let (mut all, mut sql, mut id) = (Vec::new(), k.first(), 2);
    loop {
        let (rows, read) = export(&session, &mut rx, id, &sql, ExportGuard::Keyset).await;
        let read = read.unwrap();
        assert!(read.complete);
        all.extend(rows);
        // Nothing of the file is held between chunks: another connection writes at once.
        other.execute("UPDATE t SET s = 'w' WHERE i = ?1", [id as i64]).unwrap();
        if read.rows < k.chunk {
            break;
        }
        sql = k.after(read.last.as_deref().unwrap()).expect("the next chunk");
        id += 1;
    }
    assert_eq!(all.len(), 25, "every row once");
    let keys: Vec<(String, String)> = all.iter().map(|r| (r[0].clone().unwrap(), r[1].clone().unwrap())).collect();
    let mut sorted = keys.clone();
    sorted.sort_by_key(|(g, i)| (g.parse::<i64>().unwrap(), i.parse::<i64>().unwrap()));
    assert_eq!(keys, sorted, "in the key's order");

    // A bytes key is not read by its key: it may hold text spelled as bytes are shown, which
    // sorts before every blob.
    let path =
        dir.db("b.db", "CREATE TABLE b(k BLOB PRIMARY KEY, n INTEGER); INSERT INTO b VALUES ('0x01', 1), (X'03', 3);");
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    execute_in(&session, 1, &["SELECT * FROM b"], None, PagingMode::Hold);
    let DbEvent::Page { columns: Some(columns), .. } = next(&mut rx).await else { panic!() };
    let names = ["k".to_string(), "n".to_string()];
    let keyset = Keyset::new(Dialect::Sqlite, "main", "b", &names[..1], &columns, &names, true);
    assert_eq!(keyset, Err(datarig_core::export::keyset::NotKeyset::Kind("k".into())));
}

#[tokio::test]
async fn an_export_reads_only_and_stops_when_the_file_fails() {
    let dir = Scratch::new("export");
    let path = dir.db("f.db", &table(25));
    let before = bytes(&path);
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    let (rows, read) = export(&session, &mut rx, 1, "SELECT * FROM t", ExportGuard::Repeatable).await;
    assert_eq!((rows.len(), read.unwrap().rows), (25, 25));
    for (id, sql, guard) in
        [(2, "DELETE FROM t RETURNING i", ExportGuard::Confirmed), (3, "SELECT random()", ExportGuard::Repeatable)]
    {
        let (rows, read) = export(&session, &mut rx, id, sql, guard).await;
        assert!(rows.is_empty() && read.is_err(), "{sql}: {read:?}");
    }
    // Nobody reads the rows: the statement ends, not read to its end.
    let (sink, batches) = channel(1);
    drop(batches);
    session.send(DbCommand::Export {
        id: 4,
        sql: "SELECT * FROM t".into(),
        guard: ExportGuard::Confirmed,
        sink,
        batch: 5,
    });
    let DbEvent::Exported { id: 4, result: Ok(read), cancelled: false } = next(&mut rx).await else { panic!() };
    assert!(!read.complete);
    drop(session);
    assert_eq!(bytes(&path), before);
}

/// An export bounded so (`RepeatableBounded`) waits at most 5 s for a file another connection
/// locks, whatever longer wait the profile gives the session, which is the session's again after
/// it; unbounded it waits as the session does (asked only to be still waiting, then let go).
#[tokio::test]
async fn a_bounded_export_gives_up_behind_a_lock_after_the_bound() {
    let dir = Scratch::new("bounded");
    let path = dir.db("f.db", &table(5));
    let (session, mut rx) = query(&profile(&path), options(10).lock_wait(Some(Duration::from_secs(30)))).await;
    // A writer's exclusive lock (the file in its rollback journal mode): no reader gets in.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let started = Instant::now();
    let (rows, read) = export(&session, &mut rx, 1, "SELECT * FROM t", ExportGuard::RepeatableBounded).await;
    let waited = started.elapsed();
    assert!(matches!(read, Err(DbError::LockTimeout(_))), "{read:?}");
    assert!(rows.is_empty());
    // Well under the session's 30 s; a loaded CI machine overshoots SQLite's busy sleeps (10.3 s
    // seen on macOS), so the upper limit only tells the bound from the session's wait.
    assert!(waited >= Duration::from_secs(4) && waited < Duration::from_secs(20), "{waited:?}");
    execute_in(&session, 2, &["PRAGMA busy_timeout"], None, PagingMode::NoHold);
    let Some(DbEvent::Page { rows, .. }) = answer(&mut rx, 2).await.pop() else { panic!("the session's wait") };
    assert_eq!(rows, [[Some("30000".to_string())]]);
    // Unbounded: still waiting past the bound, and reads once the lock is let go.
    let (sink, mut batches) = channel(4);
    session.send(DbCommand::Export {
        id: 3,
        sql: "SELECT * FROM t".into(),
        guard: ExportGuard::Repeatable,
        sink,
        batch: 7,
    });
    let waiting = tokio::time::timeout(Duration::from_secs(6), rx.recv()).await;
    assert!(waiting.is_err(), "the unbounded read waits as the session does: {waiting:?}");
    other.execute_batch("ROLLBACK").unwrap();
    let mut rows = Vec::new();
    while let Some(b) = batches.recv().await {
        if let ExportBatch::Rows(r) = b {
            rows.extend(r);
        }
    }
    assert_eq!(rows.len(), 5);
    let DbEvent::Exported { id: 3, result: Ok(read), .. } = next(&mut rx).await else { panic!("the export's answer") };
    assert!(read.complete && read.rows == 5);
}
