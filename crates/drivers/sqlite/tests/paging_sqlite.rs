//! Paging without holding the file (`PagingMode::NoHold`): the first page comes, the statement
//! ends before it (`Released`), and the next pages come from running it again (`Resume`), so
//! another connection may write the file between two pages.

mod common;

use common::*;
use datarig_core::driver::{DbCommand, DbError, DbEvent, PagingMode};

/// A table of `n` rows, `n` from 1, in the file's journal `mode`.
fn numbers(mode: &str, n: u32) -> String {
    format!(
        "PRAGMA journal_mode = {mode};
         CREATE TABLE n(i INTEGER PRIMARY KEY);
         WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {n}) INSERT INTO n SELECT i FROM c;"
    )
}

const ALL: &str = "SELECT i FROM n ORDER BY i";

fn resume(session: &datarig_core::driver::Session, id: u64, skip: u64, max_rows: Option<u64>) {
    session.send(DbCommand::Resume { id, sql: ALL.into(), skip, paging: PagingMode::NoHold, max_rows });
}

/// The first and last values of a page's rows.
fn ends(rows: &[Vec<Option<String>>]) -> (Option<String>, Option<String>) {
    (rows.first().and_then(|r| r[0].clone()), rows.last().and_then(|r| r[0].clone()))
}

fn some(a: &str, b: &str) -> (Option<String>, Option<String>) {
    (Some(a.into()), Some(b.into()))
}

#[tokio::test]
async fn the_file_is_let_go_between_pages_in_either_journal_mode() {
    for mode in ["DELETE", "WAL"] {
        let dir = Scratch::new(&format!("nohold-{mode}"));
        let path = dir.db("f.db", &numbers(mode, 25));
        let cfg = profile(&path);
        let (session, mut rx) = query(&cfg, options(10)).await;
        execute_in(&session, 1, &[ALL], None, PagingMode::NoHold);
        assert!(matches!(next(&mut rx).await, DbEvent::Released { id: 1 }), "{mode}");
        let DbEvent::Page { id: 1, columns: Some(_), rows, more: true, .. } = next(&mut rx).await else {
            panic!("{mode}")
        };
        assert_eq!(ends(&rows), some("1", "10"), "{mode}");
        // Nothing is held: another connection writes at once, with no wait for a lock.
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute("DELETE FROM n WHERE i = 5", []).unwrap_or_else(|e| panic!("{mode}: {e}"));
        // A fetch gets an empty last page; the next page comes from running it again.
        session.send(DbCommand::FetchMore { id: 1 });
        assert!(matches!(next(&mut rx).await, DbEvent::Page { id: 1, rows, more: false, .. } if rows.is_empty()));
        resume(&session, 2, 10, None);
        assert!(matches!(next(&mut rx).await, DbEvent::Released { id: 2 }), "{mode}");
        let DbEvent::Page { id: 2, columns: Some(_), rows, more: true, .. } = next(&mut rx).await else { panic!() };
        assert_eq!(ends(&rows), some("12", "21"), "{mode}: the row deleted between the pages is gone");
        other.execute("INSERT INTO n VALUES (100)", []).unwrap();
        resume(&session, 3, 20, None);
        let DbEvent::Page { id: 3, rows, more: false, .. } = next(&mut rx).await else { panic!() };
        assert_eq!(ends(&rows), some("22", "100"), "{mode}");
    }
}

#[tokio::test]
async fn page_boundaries_and_the_cap_hold_across_runs() {
    let dir = Scratch::new("bounds");
    let cfg = profile(&dir.db("f.db", &numbers("DELETE", 20)));
    let (session, mut rx) = query(&cfg, options(10)).await;
    // Exactly a page: no more, nothing released.
    execute_in(&session, 1, &["SELECT i FROM n WHERE i <= 10"], None, PagingMode::NoHold);
    let DbEvent::Page { rows, more: false, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows.len(), 10);
    // Skipping past the end: an empty last page with its columns.
    resume(&session, 2, 20, None);
    assert!(
        matches!(next(&mut rx).await, DbEvent::Page { id: 2, columns: Some(_), rows, more: false, .. } if rows.is_empty())
    );
    // A cap of 15: 10, then the 5 left after the 10 skipped.
    execute_in(&session, 3, &[ALL], Some(15), PagingMode::NoHold);
    assert!(matches!(next(&mut rx).await, DbEvent::Released { id: 3 }));
    let DbEvent::Page { rows, more: true, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows.len(), 10);
    resume(&session, 4, 10, Some(5));
    let DbEvent::Page { id: 4, rows, more: false, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(ends(&rows), some("11", "15"));
}

#[tokio::test]
async fn a_result_in_the_users_transaction_or_held_is_kept() {
    let dir = Scratch::new("kept");
    let cfg = profile(&dir.db("f.db", &numbers("DELETE", 25)));
    let (session, mut rx) = query(&cfg, options(10)).await;
    execute_in(&session, 1, &["BEGIN"], None, PagingMode::NoHold);
    answer(&mut rx, 1).await;
    execute_in(&session, 2, &[ALL], None, PagingMode::NoHold);
    let DbEvent::Page { rows, more: true, .. } = next(&mut rx).await else { panic!("kept in the block, no Released") };
    assert_eq!(rows.len(), 10);
    session.send(DbCommand::FetchMore { id: 2 });
    let DbEvent::Page { rows, more: true, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(ends(&rows), some("11", "20"));
    execute_in(&session, 3, &["ROLLBACK"], None, PagingMode::NoHold);
    answer(&mut rx, 3).await;
    execute_in(&session, 4, &[ALL], None, PagingMode::Hold);
    assert!(matches!(next(&mut rx).await, DbEvent::Page { id: 4, more: true, .. }), "held: no Released");
}

#[tokio::test]
async fn only_a_statement_that_may_run_again_is_resumed() {
    let dir = Scratch::new("repeat");
    let path = dir.db("f.db", &numbers("DELETE", 5));
    let before = bytes(&path);
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(10)).await;
    for sql in ["DELETE FROM n RETURNING i", "INSERT INTO n VALUES (9) RETURNING i", "SELECT random()"] {
        session.send(DbCommand::Resume { id: 1, sql: sql.into(), skip: 0, paging: PagingMode::NoHold, max_rows: None });
        assert!(
            matches!(next(&mut rx).await, DbEvent::Failed { id: 1, error: DbError::NotRepeatable(_), .. }),
            "{sql}"
        );
    }
    drop(session);
    assert_eq!(bytes(&path), before);
}

#[tokio::test]
async fn a_write_that_returns_rows_is_never_released_before_it_committed() {
    let dir = Scratch::new("returning");
    let path = dir.db("f.db", &numbers("DELETE", 25));
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(10)).await;
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN").unwrap();
    other.query_row("SELECT count(*) FROM n", [], |_| Ok(())).unwrap();
    execute_in(&session, 1, &["DELETE FROM n RETURNING i"], None, PagingMode::NoHold);
    let events = answer(&mut rx, 1).await;
    assert!(matches!(events.as_slice(), [DbEvent::Failed { error: DbError::LockTimeout(_), .. }]), "{events:?}");
    other.execute_batch("COMMIT").unwrap();
    execute_in(&session, 2, &["DELETE FROM n RETURNING i"], None, PagingMode::NoHold);
    let DbEvent::Page { rows, more: false, .. } = next(&mut rx).await else { panic!("one page, nothing released") };
    assert_eq!(rows.len(), 25);
}
