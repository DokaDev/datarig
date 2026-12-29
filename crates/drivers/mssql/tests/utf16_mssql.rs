//! Text that is not valid UTF-16 against a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs): the server stores any 16-bit units in an `nvarchar`, half of
//! a surrogate pair among them, and sends one wherever it cuts a long `FOR JSON` result into rows.
//! Such a value is read marked ([`undecoded`]), and the session and its transaction stay; so they
//! do where it is in a name or a message.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only temporary tables are made.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule,
    Undecoded, undecoded,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// What stands where a text is not valid UTF-16.
const BROKEN: char = '\u{FFFD}';

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    next: u64,
    tx_open: bool,
    /// What the server said beside its results (`PRINT`).
    said: String,
}

type Answer = (Vec<ColumnMeta>, Vec<Vec<Cell>>);

impl Conn {
    async fn open(test: &str) -> Option<Conn> {
        let Some(url) = std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) else {
            assert!(
                !std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1"),
                "DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1"
            );
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            return None;
        };
        let cfg = ConnectionConfig {
            name: "zz_mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        };
        let (events, rx) = unbounded_channel();
        let opts = ConnectOptions::new(500, SessionRole::Query, "zz-utf16");
        let session = MssqlDriver.connect(&cfg, SessionRole::Query, opts, events);
        let mut c = Conn { session, rx, next: 0, tx_open: false, said: String::new() };
        while !matches!(c.event().await, DbEvent::Connected) {}
        Some(c)
    }

    async fn event(&mut self) -> DbEvent {
        let ev =
            tokio::time::timeout(Duration::from_secs(30), self.rx.recv()).await.expect("in time").expect("an event");
        match &ev {
            DbEvent::TxOpen(open) => self.tx_open = *open,
            DbEvent::Info { .. } => self.said.push_str(&format!("{ev:?}")),
            DbEvent::Lost { error } => panic!("the session was lost: {error:?}"),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
        ev
    }

    /// The last result of `sql`: its columns and rows.
    async fn try_run(&mut self, sql: &str) -> Result<Answer, DbError> {
        self.next += 1;
        let run = self.next;
        self.session.send(DbCommand::Execute {
            id: run,
            statements: vec![sql.to_string()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        let mut answer: Answer = Default::default();
        loop {
            match self.event().await {
                DbEvent::Page { id, columns, rows, more, .. } if id == run => {
                    answer.0 = columns.unwrap_or(answer.0);
                    answer.1.extend(rows);
                    if !more {
                        return Ok(answer);
                    }
                }
                DbEvent::Done { id, .. } if id == run => return Ok(answer),
                DbEvent::Failed { id, error, .. } if id == run => return Err(error),
                _ => {}
            }
        }
    }

    async fn run(&mut self, sql: &str) -> Answer {
        self.try_run(sql).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
    }
}

fn shown(cell: &Cell) -> Option<Undecoded<'_>> {
    undecoded(cell.as_deref().expect("a value"))
}

#[tokio::test]
async fn half_of_a_pair_is_marked_in_every_type_and_the_transaction_stays() {
    let Some(mut c) = Conn::open("half_of_a_pair_is_marked_in_every_type_and_the_transaction_stays").await else {
        return;
    };
    c.run("CREATE TABLE #zz_t (id int, a nchar(4), b nvarchar(10), c nvarchar(max), d ntext, e sql_variant)").await;
    c.run("BEGIN TRAN; INSERT #zz_t (id, b) VALUES (0, N'kept')").await;
    let half = "N'x' + NCHAR(55357) + N'y'";
    c.run(&format!("INSERT #zz_t VALUES (1, {half}, {half}, {half}, {half}, CAST({half} AS nvarchar(9)))")).await;
    // Whole pairs, and a U+FFFD the server holds: text as any other.
    let whole = "N'\u{1F600}\u{FFFD}'";
    c.run(&format!("INSERT #zz_t VALUES (2, {whole}, {whole}, {whole}, {whole}, CAST({whole} AS nvarchar(9)))")).await;
    let (columns, rows) = c.run("SELECT a, b, c, d, e FROM #zz_t WHERE id > 0 ORDER BY id").await;
    assert!(columns.iter().all(|c| c.undecodable), "{columns:?}");
    assert_eq!(rows.len(), 2, "the rows after it are read too");
    for (i, column) in columns.iter().enumerate() {
        let Some(Undecoded::Utf16(text)) = shown(&rows[0][i]) else { panic!("{}: {:?}", column.name, rows[0][i]) };
        assert_eq!(text.trim_end(), "x\u{FFFD}y", "{}", column.name);
        assert_eq!(rows[1][i].as_deref().map(str::trim_end), Some("\u{1F600}\u{FFFD}"), "{}", column.name);
        assert_eq!(shown(&rows[1][i]), None);
    }
    assert!(c.tx_open);
    assert_eq!(c.run("SELECT b FROM #zz_t WHERE id = 0").await.1, [[Some("kept".to_string())]]);
    assert_eq!(c.run("SELECT @@TRANCOUNT").await.1, [[Some("1".to_string())]]);
    c.run("ROLLBACK").await;
}

/// The server sends a long `FOR JSON` or `FOR XML` result in rows of about 2,000 characters each,
/// and cuts a pair where it stands across one: of valid data.
#[tokio::test]
async fn a_long_for_json_result_of_valid_text_never_ends_the_session() {
    let Some(mut c) = Conn::open("a_long_for_json_result_of_valid_text_never_ends_the_session").await else { return };
    let mut cut = 0;
    for format in ["FOR JSON PATH", "FOR XML PATH"] {
        // One more character before the pairs moves the cut from between two to inside one.
        for pad in ["", "a"] {
            let sql = format!("SELECT N'{pad}' + REPLICATE(CAST(N'\u{1F600}' AS nvarchar(max)), 4000) AS v {format}");
            let (_, rows) = c.run(&sql).await;
            assert!(rows.len() > 1, "{format}: {} rows", rows.len());
            cut += rows.iter().filter(|r| shown(&r[0]).is_some()).count();
            let pairs: usize = rows.iter().map(|r| r[0].as_ref().unwrap().matches('\u{1F600}').count()).sum();
            assert!(pairs > 3990, "{format}: only what the cuts broke is missing: {pairs}");
        }
    }
    assert!(cut > 0, "a cut fell inside a pair");
    assert_eq!(c.run("SELECT 1").await.1, [[Some("1".to_string())]]);
}

#[tokio::test]
async fn a_name_or_a_message_with_half_of_a_pair_is_shown_with_a_mark() {
    let Some(mut c) = Conn::open("a_name_or_a_message_with_half_of_a_pair_is_shown_with_a_mark").await else { return };
    c.run("BEGIN TRAN").await;
    let (columns, rows) = c.run("DECLARE @s nvarchar(99) = N'SELECT 1 AS [a' + NCHAR(55357) + N'b]'; EXEC (@s)").await;
    assert_eq!((columns[0].name.as_str(), rows.len()), ("a\u{FFFD}b", 1));
    // The server says a read's tables and base columns by name when it is asked to.
    c.run("CREATE TABLE #zz_named (id int)").await;
    c.run("DECLARE @s nvarchar(99) = N'ALTER TABLE #zz_named ADD [q' + NCHAR(55357) + N'] int'; EXEC (@s)").await;
    c.run("SET NO_BROWSETABLE ON").await;
    let renamed = "DECLARE @s nvarchar(99) = N'SELECT [q' + NCHAR(55357) + N'] AS z FROM #zz_named'; EXEC (@s)";
    assert_eq!(c.run(renamed).await.0[0].name, "z");
    c.run("SET NO_BROWSETABLE OFF").await;
    c.run("DECLARE @m nvarchar(9) = N'p' + NCHAR(55357); PRINT @m").await;
    let failed = c.try_run("DECLARE @m nvarchar(9) = N'e' + NCHAR(56832); RAISERROR(@m, 16, 1)").await;
    match failed {
        Err(DbError::Server(m)) => assert!(m.text.contains("e\u{FFFD}"), "{m:?}"),
        other => panic!("{other:?}"),
    }
    assert!(c.tx_open);
    assert_eq!(c.run("SELECT @@TRANCOUNT").await.1, [[Some("1".to_string())]]);
    c.run("ROLLBACK").await;
}

/// The server cuts the text of a long message, inside a pair too: a `PRINT`, a `RAISERROR`, and the
/// value that a failed conversion names. All of whole text.
#[tokio::test]
async fn a_long_message_of_valid_text_never_ends_the_session() {
    let Some(mut c) = Conn::open("a_long_message_of_valid_text_never_ends_the_session").await else { return };
    let mut cut = [0; 3];
    // One more character before the pairs moves the cut from between two to inside one.
    for pad in ["", "a"] {
        let long =
            format!("DECLARE @m nvarchar(max) = N'{pad}' + REPLICATE(CAST(N'\u{1F600}' AS nvarchar(max)), 5000); ");
        c.said.clear();
        c.run(&format!("{long}PRINT @m")).await;
        assert!(c.said.contains('\u{1F600}'), "{}", c.said);
        cut[0] += c.said.matches(BROKEN).count();
        for (i, sql) in [(1, "RAISERROR(@m, 16, 1)"), (2, "SELECT CAST(CAST(@m AS nvarchar(4000)) AS int)")] {
            match c.try_run(&format!("{long}{sql}")).await {
                Err(DbError::Server(m)) if m.text.contains('\u{1F600}') => cut[i] += m.text.matches(BROKEN).count(),
                other => panic!("{sql}: {other:?}"),
            }
        }
        assert_eq!(c.run("SELECT 1").await.1, [[Some("1".to_string())]]);
    }
    assert!(cut.iter().all(|n| *n > 0), "a cut fell inside a pair of each: {cut:?}");
}
