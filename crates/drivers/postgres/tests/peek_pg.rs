//! A peek beside a result on a real PostgreSQL (`DbCommand::Peek`, `DATARIG_TEST_PG_URL`, see
//! `integration_pg.rs`): a few rows of a plain read and whether more follow, in a transaction of
//! its own; inside the user's block it sees the block's changes and leaves the block as it was
//! (open, its changes and its lock wait kept); while a result's portal is held it reads in the
//! portal's transaction and the result goes on paging; anything but a plain read is refused
//! unsent. The tables are `TEMP` tables of the session, gone with it.

#[allow(dead_code)]
mod pg_clean;

use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, PeekedRows, Session, SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_postgres::PgDriver;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn pg_url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_PG_URL") {
        Ok(u) if !u.is_empty() => {
            pg_clean::hold_slot();
            Some(u)
        }
        _ => {
            if std::env::var("DATARIG_REQUIRE_PG").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_PG_URL must be set when DATARIG_REQUIRE_PG=1");
            }
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {test}: set DATARIG_TEST_PG_URL=postgres://datarig:datarig@127.0.0.1:55432/datarig"
            );
            None
        }
    }
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
}

impl Conn {
    /// A query session with pages of `page` rows.
    async fn open(url: &str, page: usize) -> Conn {
        let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
        let (tx, rx) = unbounded_channel();
        let opts = ConnectOptions::new(page, SessionRole::Query, &format!("it{}", std::process::id()));
        let mut c = Conn { session: PgDriver.connect(&cfg, SessionRole::Query, opts, tx), rx };
        c.wait(|e| matches!(e, DbEvent::Connected)).await;
        c
    }

    /// The first event `pred` matches (other events are dropped), within 30 s.
    async fn wait(&mut self, pred: impl Fn(&DbEvent) -> bool) -> DbEvent {
        loop {
            match tokio::time::timeout(Duration::from_secs(30), self.rx.recv()).await {
                Ok(Some(DbEvent::ConnectFailed { error, .. })) => panic!("connect failed: {error:?}"),
                Ok(Some(ev)) if pred(&ev) => return ev,
                Ok(Some(_)) => {}
                Ok(None) => panic!("event channel closed"),
                Err(_) => panic!("no event in time"),
            }
        }
    }

    /// Run `sql` as run `id`, its result held: the answer (first `Page`, `Done` or `Failed`).
    async fn run(&mut self, id: u64, sql: &str) -> DbEvent {
        self.session.send(DbCommand::Execute {
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        self.wait(|e| {
            matches!(e, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id)
        })
        .await
    }

    /// The rows of `sql`'s one page.
    async fn rows(&mut self, id: u64, sql: &str) -> Vec<Vec<Cell>> {
        match self.run(id, sql).await {
            DbEvent::Page { rows, more: false, .. } => rows,
            other => panic!("{sql}: {other:?}"),
        }
    }

    async fn peek(&mut self, id: u64, sql: &str, max_rows: usize) -> Result<PeekedRows, DbError> {
        self.session.send(DbCommand::Peek { id, sql: sql.to_string(), max_rows });
        match self.wait(|e| matches!(e, DbEvent::Peeked { id: i, .. } if *i == id)).await {
            DbEvent::Peeked { result, .. } => result,
            _ => unreachable!(),
        }
    }
}

fn text(v: &str) -> Cell {
    Some(v.to_string())
}

fn firsts(p: &PeekedRows) -> Vec<Cell> {
    p.rows.iter().map(|r| r[0].clone()).collect()
}

/// Up to the cap and whether more follow, none, and only a plain read.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_reads_up_to_its_rows_and_only_a_plain_read() {
    let Some(url) = pg_url("a_peek_reads_up_to_its_rows_and_only_a_plain_read") else { return };
    let mut c = Conn::open(&url, 100).await;
    c.run(1, "CREATE TEMP TABLE zz_peek_rows AS SELECT i AS id, 'v' || i AS name FROM generate_series(1, 5) i").await;
    let sql = "SELECT * FROM zz_peek_rows WHERE id >= 2 ORDER BY id";
    let p = c.peek(2, sql, 3).await.expect("rows");
    assert_eq!(p.columns.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["id", "name"]);
    assert_eq!(firsts(&p), [text("2"), text("3"), text("4")]);
    assert_eq!(p.rows[0][1], text("v2"));
    assert!(p.more, "a fourth row follows");
    let p = c.peek(3, sql, 4).await.expect("rows");
    assert_eq!(firsts(&p), [text("2"), text("3"), text("4"), text("5")]);
    assert!(!p.more, "exactly at the cap: nothing follows");
    let p = c.peek(4, "SELECT * FROM zz_peek_rows WHERE id > 99", 100).await.expect("no rows");
    assert!(p.rows.is_empty() && !p.more && p.columns.len() == 2);
    for (id, sql) in [
        (5, "DELETE FROM zz_peek_rows"),
        (6, "SELECT * FROM zz_peek_rows; DELETE FROM zz_peek_rows"),
        (7, "UPDATE zz_peek_rows SET name = 'x' RETURNING *"),
        (8, "SELECT * FROM zz_peek_rows FOR UPDATE"),
    ] {
        let got = c.peek(id, sql, 10).await;
        assert!(matches!(got, Err(DbError::NotSupported | DbError::NotRepeatable(_))), "{sql}: {got:?}");
    }
    assert_eq!(c.rows(9, "SELECT count(*) FROM zz_peek_rows WHERE name <> 'x'").await, [vec![text("5")]]);
}

/// Inside the user's block: the block's own insert, not committed, is seen; the block stays open
/// with it, and the peek's lock wait does not outlive it.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_in_the_users_block_sees_its_changes_and_leaves_it_as_it_was() {
    let Some(url) = pg_url("a_peek_in_the_users_block_sees_its_changes_and_leaves_it_as_it_was") else { return };
    let mut c = Conn::open(&url, 100).await;
    c.run(1, "CREATE TEMP TABLE zz_peek_block (id int PRIMARY KEY, name text)").await;
    c.run(2, "BEGIN").await;
    c.run(3, "SET LOCAL lock_timeout = '7s'").await;
    c.run(4, "INSERT INTO zz_peek_block VALUES (7, 'new')").await;
    let p = c.peek(5, "SELECT * FROM zz_peek_block WHERE id = 7", 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("7"), text("new")]]);
    // A refused one leaves it as it was too.
    assert!(c.peek(6, "DELETE FROM zz_peek_block", 100).await.is_err());
    assert_eq!(
        c.rows(7, "SELECT count(*), pg_catalog.current_setting('lock_timeout') FROM zz_peek_block").await,
        [vec![text("1"), text("7s")]]
    );
    c.run(8, "ROLLBACK").await;
    let p = c.peek(9, "SELECT * FROM zz_peek_block", 100).await.expect("rows");
    assert!(p.rows.is_empty(), "rolled back with the block");
}

/// While a result's portal is held (in a transaction of its own, then in the user's block), a
/// peek reads in the portal's transaction and the result goes on paging to its end.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_while_a_portal_is_held_keeps_the_result_paging() {
    let Some(url) = pg_url("a_peek_while_a_portal_is_held_keeps_the_result_paging") else { return };
    let mut c = Conn::open(&url, 2).await;
    c.run(1, "CREATE TEMP TABLE zz_peek_paged AS SELECT i AS id FROM generate_series(1, 5) i").await;
    c.run(2, "CREATE TEMP TABLE zz_peek_linked AS SELECT i AS id, 'k' || i AS name FROM generate_series(1, 3) i").await;
    for (base, block) in [(10, false), (20, true)] {
        if block {
            c.run(base, "BEGIN").await;
        }
        let first = c.run(base + 1, "SELECT id FROM zz_peek_paged ORDER BY id").await;
        let DbEvent::Page { rows, more: true, .. } = first else { panic!("a first page, more held: {first:?}") };
        let mut seen: Vec<Cell> = rows.into_iter().map(|r| r[0].clone()).collect();
        let p = c.peek(base + 2, "SELECT * FROM zz_peek_linked WHERE id >= 2 ORDER BY id", 1).await.expect("rows");
        assert_eq!(p.rows, [vec![text("2"), text("k2")]]);
        assert!(p.more);
        // Refused in the portal's transaction: the result still pages.
        assert!(c.peek(base + 3, "DELETE FROM zz_peek_linked", 1).await.is_err());
        loop {
            c.session.send(DbCommand::FetchMore { id: base + 1 });
            let page =
                c.wait(|e| matches!(e, DbEvent::Page { id, .. } | DbEvent::Failed { id, .. } if *id == base + 1)).await;
            let DbEvent::Page { rows, more, .. } = page else { panic!("a next page: {page:?}") };
            seen.extend(rows.into_iter().map(|r| r[0].clone()));
            if !more {
                break;
            }
        }
        assert_eq!(seen, ["1", "2", "3", "4", "5"].map(text), "every row, in order");
        if block {
            assert_eq!(c.rows(base + 4, "SELECT count(*) FROM zz_peek_linked").await, [vec![text("3")]]);
            c.run(base + 5, "ROLLBACK").await;
        }
    }
}
