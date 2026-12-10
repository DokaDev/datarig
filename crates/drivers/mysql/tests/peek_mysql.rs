//! A peek beside a result on a real MySQL or MariaDB (`DbCommand::Peek`): a few rows of a plain
//! read and whether more follow (the server stops the result one row past them), inside the
//! user's transaction it reads the transaction's own changes, anything but a plain read is
//! refused unsent, and while a result of the session is still being read it is refused at once
//! ([`DbError::ResultHeld`]) and the result goes on paging.
//!
//! `DATARIG_TEST_MYSQL_URL` (a MySQL or a MariaDB, see `integration_mysql.rs`); unset, each test
//! prints `SKIPPED` (with `DATARIG_REQUIRE_MYSQL=1` it fails instead). Each test makes a table
//! `shop.zz_peek_<what>_<pid>` and drops it when it ends, also when it fails.

use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, PeekedRows, Session, SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mysql::MyDriver;
use mysql_async::prelude::Queryable;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn my_url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MYSQL_URL") {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MYSQL_URL must be set when DATARIG_REQUIRE_MYSQL=1");
            }
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {test}: set DATARIG_TEST_MYSQL_URL=mysql://datarig:datarig@127.0.0.1:53306/shop"
            );
            None
        }
    }
}

async fn side(url: &str) -> mysql_async::Conn {
    let opts = mysql_async::Opts::from_url(url).expect("a mysql:// URL");
    let opts = mysql_async::OptsBuilder::from_opts(opts).prefer_socket(false);
    mysql_async::Conn::new(opts).await.expect("the side connection opens")
}

/// A table `shop.zz_peek_<what>_<pid>` made with `ddl` (`{t}`: its name), dropped with the guard.
struct Table {
    url: String,
    name: String,
}

impl Table {
    async fn make(url: &str, what: &str, ddl: &[&str]) -> Table {
        let t = Table { url: url.to_string(), name: format!("shop.zz_peek_{what}_{}", std::process::id()) };
        let mut c = side(url).await;
        c.query_drop(format!("DROP TABLE IF EXISTS {}", t.name)).await.unwrap();
        for sql in ddl {
            c.query_drop(sql.replace("{t}", &t.name)).await.unwrap();
        }
        c.disconnect().await.unwrap();
        t
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        let (url, sql) = (self.url.clone(), format!("DROP TABLE IF EXISTS {}", self.name));
        let done = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            rt.block_on(async move {
                let mut c = side(&url).await;
                c.query_drop(sql).await.map_err(|e| e.to_string())?;
                c.disconnect().await.map_err(|e| e.to_string())
            })
        })
        .join();
        if !matches!(done, Ok(Ok(()))) {
            let _ = writeln!(std::io::stderr(), "warning: drop of {}: {done:?}", self.name);
        }
    }
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
}

impl Conn {
    /// A query session with pages of `page` rows.
    async fn open(url: &str, page: usize, test: &str) -> Conn {
        let cfg = ConnectionConfig {
            name: "it".into(),
            driver: "mysql".into(),
            dsn: Some(url.to_string()),
            sslmode: "DISABLED".into(),
            ..ConnectionConfig::default()
        };
        let (tx, rx) = unbounded_channel();
        let opts = ConnectOptions::new(page, SessionRole::Query, &format!("it{}-{test}", std::process::id()));
        let mut c = Conn { session: MyDriver.connect(&cfg, SessionRole::Query, opts, tx), rx };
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

    /// Run `sql` as run `id`, paged in `paging`: the answer (first `Page`, `Done` or `Failed`).
    async fn run_in(&mut self, id: u64, sql: &str, paging: PagingMode) -> DbEvent {
        self.session.send(DbCommand::Execute {
            id,
            statements: vec![sql.to_string()],
            paging,
            tx: TxRule::Auto,
            max_rows: None,
        });
        self.wait(|e| {
            matches!(e, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id)
        })
        .await
    }

    async fn run(&mut self, id: u64, sql: &str) -> DbEvent {
        self.run_in(id, sql, PagingMode::NoHold).await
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

const ROWS: &[&str] = &[
    "CREATE TABLE {t} (id INT PRIMARY KEY, name VARCHAR(20))",
    "INSERT INTO {t} VALUES (1, 'v1'), (2, 'v2'), (3, 'v3'), (4, 'v4'), (5, 'v5')",
];

/// Up to the cap and whether more follow, none, and only a plain read.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_reads_up_to_its_rows_and_only_a_plain_read() {
    let test = "a_peek_reads_up_to_its_rows_and_only_a_plain_read";
    let Some(url) = my_url(test) else { return };
    let t = Table::make(&url, "rows", ROWS).await;
    let mut c = Conn::open(&url, 100, "peek-rows").await;
    let sql = format!("SELECT * FROM {} WHERE id >= 2 ORDER BY id", t.name);
    let p = c.peek(1, &sql, 3).await.expect("rows");
    assert_eq!(p.columns.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["id", "name"]);
    assert_eq!(firsts(&p), [text("2"), text("3"), text("4")]);
    assert_eq!(p.rows[0][1], text("v2"));
    assert!(p.more, "a fourth row follows");
    let p = c.peek(2, &sql, 4).await.expect("rows");
    assert_eq!(firsts(&p), [text("2"), text("3"), text("4"), text("5")]);
    assert!(!p.more, "exactly at the cap: nothing follows");
    let p = c.peek(3, &format!("SELECT * FROM {} WHERE id > 99", t.name), 100).await.expect("no rows");
    assert!(p.rows.is_empty() && !p.more && p.columns.len() == 2);
    for (id, sql) in [
        (4, format!("DELETE FROM {}", t.name)),
        (5, format!("SELECT * FROM {} FOR UPDATE", t.name)),
        (6, format!("SELECT * FROM {0}; DELETE FROM {0}", t.name)),
    ] {
        let got = c.peek(id, &sql, 10).await;
        assert!(matches!(got, Err(DbError::NotSupported | DbError::NotRepeatable(_))), "{sql}: {got:?}");
    }
    // The page limit the peek set is not the next run's.
    assert_eq!(c.rows(7, &format!("SELECT id FROM {} ORDER BY id", t.name)).await.len(), 5);
}

/// Inside the user's transaction it reads the transaction's own insert, which stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_in_the_users_transaction_sees_its_changes() {
    let test = "a_peek_in_the_users_transaction_sees_its_changes";
    let Some(url) = my_url(test) else { return };
    let t = Table::make(&url, "tx", ROWS).await;
    let mut c = Conn::open(&url, 100, "peek-tx").await;
    c.run(1, "START TRANSACTION").await;
    c.run(2, &format!("INSERT INTO {} VALUES (7, 'new')", t.name)).await;
    let p = c.peek(3, &format!("SELECT * FROM {} WHERE id = 7", t.name), 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("7"), text("new")]]);
    assert_eq!(c.rows(4, &format!("SELECT COUNT(*) FROM {}", t.name)).await, [vec![text("6")]]);
    // Still in the transaction: its rollback takes the insert back.
    c.run(5, "ROLLBACK").await;
    assert_eq!(c.rows(7, &format!("SELECT COUNT(*) FROM {}", t.name)).await, [vec![text("5")]]);
    assert!(c.peek(6, &format!("SELECT * FROM {} WHERE id = 7", t.name), 100).await.expect("rows").rows.is_empty());
}

/// While a result of the session is still being read (held), a peek is refused at once with its
/// own error, and the result goes on paging to its end.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_while_a_result_is_held_is_refused_and_paging_goes_on() {
    let test = "a_peek_while_a_result_is_held_is_refused_and_paging_goes_on";
    let Some(url) = my_url(test) else { return };
    let t = Table::make(&url, "held", ROWS).await;
    let mut c = Conn::open(&url, 2, "peek-held").await;
    let first = c.run_in(1, &format!("SELECT id FROM {} ORDER BY id", t.name), PagingMode::Hold).await;
    let DbEvent::Page { rows, more: true, .. } = first else { panic!("a first page, more held: {first:?}") };
    let mut seen: Vec<Cell> = rows.into_iter().map(|r| r[0].clone()).collect();
    let got = c.peek(2, &format!("SELECT * FROM {} WHERE id = 1", t.name), 100).await;
    assert!(matches!(got, Err(DbError::ResultHeld)), "{got:?}");
    loop {
        c.session.send(DbCommand::FetchMore { id: 1 });
        let page = c.wait(|e| matches!(e, DbEvent::Page { id: 1, .. } | DbEvent::Failed { id: 1, .. })).await;
        let DbEvent::Page { rows, more, .. } = page else { panic!("a next page: {page:?}") };
        seen.extend(rows.into_iter().map(|r| r[0].clone()));
        if !more {
            break;
        }
    }
    assert_eq!(seen, ["1", "2", "3", "4", "5"].map(text), "every row, in order");
    // Once the result ended, a peek reads.
    let p = c.peek(3, &format!("SELECT * FROM {} WHERE id = 1", t.name), 100).await.expect("rows");
    assert_eq!(p.rows, [vec![text("1"), text("v1")]]);
}
