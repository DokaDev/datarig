//! A peek beside a result on a query session (`DbCommand::Peek`): a few rows of a plain read and
//! whether more follow, inside the user's block when one is open; anything but a plain read
//! refused unsent.

mod common;

use common::*;
use datarig_core::driver::{DbCommand, DbError, DbEvent, PagingMode, PeekedRows, Session};
use tokio::sync::mpsc::UnboundedReceiver;

/// A table of `n` rows, `i` from 1.
fn table(n: u32) -> String {
    format!(
        "CREATE TABLE t(i INTEGER PRIMARY KEY, s TEXT);
         WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {n})
         INSERT INTO t SELECT i, 'v' || i FROM c;"
    )
}

async fn peek(
    session: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    sql: &str,
    max_rows: usize,
) -> Result<PeekedRows, DbError> {
    session.send(DbCommand::Peek { id, sql: sql.into(), max_rows });
    match next(rx).await {
        DbEvent::Peeked { id: got, result } if got == id => result,
        other => panic!("not the peek's answer: {other:?}"),
    }
}

fn firsts(p: &PeekedRows) -> Vec<String> {
    p.rows.iter().map(|r| r[0].clone().unwrap_or_default()).collect()
}

#[tokio::test]
async fn a_peek_reads_up_to_its_rows_and_says_whether_more_follow() {
    let dir = Scratch::new("peek-rows");
    let path = dir.db("f.db", &table(5));
    let (session, mut rx) = query(&profile(&path), options(2)).await;
    let sql = "SELECT * FROM t WHERE i >= 2 ORDER BY i";
    let p = peek(&session, &mut rx, 1, sql, 3).await.expect("rows");
    assert_eq!(p.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["i", "s"]);
    assert_eq!(firsts(&p), ["2", "3", "4"]);
    assert_eq!(p.rows[0][1].as_deref(), Some("v2"));
    assert!(p.more, "a fourth row follows");
    let p = peek(&session, &mut rx, 2, sql, 4).await.expect("rows");
    assert_eq!(firsts(&p), ["2", "3", "4", "5"]);
    assert!(!p.more, "exactly at the cap: nothing follows");
    let p = peek(&session, &mut rx, 3, "SELECT * FROM t WHERE i > 99", 100).await.expect("no rows");
    assert!(p.rows.is_empty() && !p.more);
    assert_eq!(p.columns.len(), 2, "the columns come without rows too");
}

#[tokio::test]
async fn only_a_plain_read_is_peeked_and_the_file_is_unchanged() {
    let dir = Scratch::new("peek-refused");
    let path = dir.db("f.db", &table(3));
    let before = bytes(&path);
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    for (id, sql) in
        [(1, "DELETE FROM t"), (2, "SELECT * FROM t; DELETE FROM t"), (3, "UPDATE t SET s = 'x' RETURNING *")]
    {
        let got = peek(&session, &mut rx, id, sql, 10).await;
        assert!(matches!(got, Err(DbError::NotRepeatable(_))), "{sql}: {got:?}");
    }
    drop(session);
    assert_eq!(bytes(&path), before);
}

#[tokio::test]
async fn a_peek_in_the_users_block_sees_what_the_block_wrote() {
    let dir = Scratch::new("peek-block");
    let path = dir.db("f.db", &table(2));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    execute_in(&session, 1, &["BEGIN"], None, PagingMode::NoHold);
    answer(&mut rx, 1).await;
    execute_in(&session, 2, &["INSERT INTO t VALUES (7, 'new')"], None, PagingMode::NoHold);
    answer(&mut rx, 2).await;
    let p = peek(&session, &mut rx, 3, "SELECT * FROM t WHERE i = 7", 100).await.expect("rows");
    assert_eq!(firsts(&p), ["7"], "the block's own insert, not committed");
    // The block is still open, and the insert in it.
    execute_in(&session, 4, &["ROLLBACK"], None, PagingMode::NoHold);
    answer(&mut rx, 4).await;
    let p = peek(&session, &mut rx, 5, "SELECT * FROM t WHERE i = 7", 100).await.expect("rows");
    assert!(p.rows.is_empty(), "rolled back with the block");
}

/// While a result is held (rows still to read): refused at once with `ResultHeld`, sent as the
/// app sends it (judged), and the result goes on paging to its end; a peek after it reads.
#[tokio::test]
async fn a_peek_while_a_result_is_held_is_refused_and_the_result_goes_on() {
    let dir = Scratch::new("peek-held");
    let path = dir.db("f.db", &table(25));
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    execute_in(&session, 1, &["SELECT i FROM t ORDER BY i"], None, PagingMode::Hold);
    let DbEvent::Page { id: 1, rows, more: true, .. } = next(&mut rx).await else { panic!("a first page") };
    assert_eq!(rows.len(), 10);
    let judged = datarig_core::sql::risk::mysql::Judged::Own;
    let refused = DbCommand::Peek { id: 2, sql: "SELECT * FROM t WHERE i = 1".into(), max_rows: 100 };
    session.send(DbCommand::Judged { judged, dialect: None, command: Box::new(refused) });
    let got = next(&mut rx).await;
    assert!(matches!(got, DbEvent::Peeked { id: 2, result: Err(DbError::ResultHeld) }), "{got:?}");
    session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { id: 1, rows, more: true, .. } = next(&mut rx).await else { panic!("a second page") };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (10, Some("11")));
    session.send(DbCommand::FetchMore { id: 1 });
    let DbEvent::Page { id: 1, rows, more: false, .. } = next(&mut rx).await else { panic!("the last page") };
    assert_eq!((rows.len(), rows[0][0].as_deref()), (5, Some("21")));
    let p = peek(&session, &mut rx, 3, "SELECT * FROM t WHERE i = 25", 100).await.expect("rows");
    assert_eq!(firsts(&p), ["25"]);
}

/// How each value is shown in the grid (`ColumnMeta::cell_kind`): by its own storage class
/// first, whatever its column is declared; the declaration tells only what text and a 0 or 1
/// stand for. A peek says the classes as a result's page does, so both show a value the same.
#[tokio::test]
async fn a_value_is_shown_by_its_own_class_in_a_result_and_in_a_peek() {
    use datarig_core::driver::CellKind::{self, *};
    use datarig_core::driver::{Cell, ColumnMeta, StorageClasses};
    use datarig_core::results::Classes;
    let dir = Scratch::new("peek-kinds");
    let path = dir.db(
        "f.db",
        "CREATE TABLE k(id INTEGER PRIMARY KEY, n INTEGER, d DATETIME, b BOOLEAN, j JSON, u UUID, t TEXT, x);
         INSERT INTO k VALUES
           (1, 7, '2026-12-22 07:00', 1, '{\"a\":1}', '123e4567-e89b-12d3-a456-426655440000', 'x', 1.5),
           (2, 'seven', 1782000000, 2, 5, X'01', '7', '0xAB'),
           (3, X'AB', 2461000.5, 'yes', X'01', 'x', CAST(X'61FF' AS TEXT), X'AB');",
    );
    let shown = |columns: &[ColumnMeta], rows: &[Vec<Cell>], classes: &StorageClasses| -> Vec<Vec<CellKind>> {
        let classes = Classes::new(classes);
        let one = |r: usize, c: usize, v: &str| columns[c].cell_kind(v, || Some(classes.of(r, c, v)));
        (rows.iter().enumerate())
            .map(|(r, row)| row.iter().enumerate().map(|(c, v)| one(r, c, v.as_deref().unwrap())).collect())
            .collect()
    };
    let want = [
        vec![Number, Number, Date, Boolean, Structured, Structured, Plain, Number],
        vec![Number, Plain, Number, Number, Number, Structured, Plain, Plain],
        vec![Number, Structured, Number, Plain, Structured, Structured, Structured, Structured],
    ];
    let (session, mut rx) = query(&profile(&path), options(10)).await;
    let sql = "SELECT * FROM k ORDER BY id";
    execute(&session, 1, &[sql]);
    let DbEvent::Classes { classes, .. } = next_any(&mut rx).await else { panic!("the classes come first") };
    let DbEvent::Page { columns: Some(columns), rows, .. } = next_any(&mut rx).await else { panic!("then the page") };
    assert_eq!(shown(&columns, &rows, &classes), want);
    let p = peek(&session, &mut rx, 2, sql, 2).await.expect("rows");
    assert!(p.more);
    let classes = p.classes.as_ref().expect("said with the rows");
    assert_eq!(shown(&p.columns, &p.rows, classes), want[..2], "the same in a peek");
}
