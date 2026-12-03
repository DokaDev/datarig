//! Text of `char`, `varchar` and `text` columns in code pages whose tables the app does not know
//! to agree with the server's, read from a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs): the server holds bytes the driver decodes as other
//! characters than the server's own (936's 0xA2E3 is private use U+E76C on the server, `€` in
//! the driver's table; 950's 0x8E69 is U+E33A, `箸` there). Such a column is read whole only
//! while its value is all ASCII: the grid still shows what was decoded, and a copy as SQL or an
//! SQL export (the app's writers, given the result as the driver read it) refuses a value with
//! another character as not shown whole, where it wrote the other character before. Columns in
//! code pages whose tables agree (1252, 932) and Unicode columns are copied as before.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, the test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only a temporary table (`#zz_…`) is made,
//! and it ends with its session.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbEvent, Driver, PagingMode, ReadIn, Session, SessionRole, TxRule,
};
use datarig_core::engine::Fact;
use datarig_core::export::{Column, Format, Kind, NotWhole, Refused, SqlColumn, Target, Writer, sql_cells};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write as _;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) {
        Some(url) => Some(url),
        None => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

fn profile(url: &str) -> ConnectionConfig {
    ConnectionConfig {
        name: "zz_mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    }
}

async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("an event in time").expect("an event")
}

async fn open(url: &str) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(100, SessionRole::Query, "zz-code-pages");
    let session = MssqlDriver.connect(&profile(url), SessionRole::Query, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// The columns and rows of the last result of `statements`, run as `id`.
async fn read(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    statements: &[&str],
) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
    s.send(DbCommand::Execute {
        id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    let mut columns = None;
    loop {
        match next(rx).await {
            DbEvent::Page { id: i, columns: c, rows, more, .. } if i == id => {
                columns = c.or(columns);
                if !more {
                    return (columns.expect("the result's columns"), rows);
                }
            }
            DbEvent::Failed { id: i, error, .. } if i == id => panic!("{statements:?}: {error:?}"),
            _ => {}
        }
    }
}

/// Row 1 holds bytes, written as the server's own (assigned from `varbinary` columns, which
/// keeps them in the column's code page; a literal would be converted from the database's).
const SET_UP: &str = "CREATE TABLE #zz_code_pages (id int PRIMARY KEY, \
     zh varchar(4) COLLATE Chinese_PRC_CI_AS, tw varchar(4) COLLATE Chinese_Taiwan_Stroke_CI_AS, \
     latin varchar(4) COLLATE Latin1_General_CI_AS, jp varchar(4) COLLATE Japanese_CI_AS, \
     n nvarchar(4) COLLATE Chinese_PRC_CI_AS, \
     b1 varbinary(4), b2 varbinary(4), b3 varbinary(4), b4 varbinary(4)); \
     INSERT INTO #zz_code_pages (id, b1, b2, b3, b4, n) VALUES \
     (1, 0xA2E3, 0x8E69, 0xE9, 0x93FA, NCHAR(0x20AC)), (2, 0x616263, 0x616263, 0x616263, 0x616263, N'abc'); \
     UPDATE #zz_code_pages SET zh = b1, tw = b2, latin = b3, jp = b4";

/// The server's own characters of row 1 and the bytes it holds (the bytes the test wrote).
const SERVER: &str = "SELECT CAST(zh AS nvarchar(4)), CAST(tw AS nvarchar(4)), \
     CONVERT(varchar(10), CAST(zh AS varbinary(4)), 2), CONVERT(varchar(10), CAST(tw AS varbinary(4)), 2) \
     FROM #zz_code_pages WHERE id = 1";

#[tokio::test]
async fn text_of_a_code_page_not_known_to_agree_is_not_copied_with_other_characters() {
    let test = "text_of_a_code_page_not_known_to_agree_is_not_copied_with_other_characters";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    let (_, server) = read(&s, &mut rx, 1, &[SET_UP, SERVER]).await;
    let server = &server[0];
    assert_eq!(server[2].as_deref(), Some("A2E3"), "the server holds the bytes written");
    assert_eq!(server[3].as_deref(), Some("8E69"), "the server holds the bytes written");
    assert_eq!(server[0].as_deref(), Some("\u{e76c}"), "the server's character");
    assert_eq!(server[1].as_deref(), Some("\u{e33a}"), "the server's character");
    let (columns, rows) = read(&s, &mut rx, 2, &["SELECT zh, tw, latin, jp, n FROM #zz_code_pages ORDER BY id"]).await;
    // The grid shows what was decoded, as before.
    let shown: Vec<Option<&str>> = rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(shown, [Some("\u{20ac}"), Some("\u{7bb8}"), Some("\u{e9}"), Some("\u{65e5}"), Some("\u{20ac}")]);
    // Copy as SQL and an SQL export judge each value as the app does before writing it.
    let sql: Vec<SqlColumn> = columns
        .iter()
        .map(|m| SqlColumn {
            name: &m.name,
            type_name: &m.type_name,
            kind: m.kind,
            auto_increment: false,
            ascii_whole_only: m.ascii_whole_only,
        })
        .collect();
    let cells = sql_cells(Dialect::Mssql, &sql, &ReadIn::Unknown, None).expect("judged per value");
    for (i, m) in columns.iter().enumerate() {
        let v = rows[0][i].as_deref().expect("a value");
        let written = cells.literal(i, v, &Fact::Known(())).map(|v| {
            let cols = [Column { name: &m.name, kind: Kind::of_column(m) }];
            let target =
                Target::Table { schema: "dbo", name: "zz_code_pages", columns: vec![&m.name], overriding: false };
            let mut w = Writer::new(Format::Sql(Dialect::Mssql, target), &cols);
            w.rows(&[vec![Some(v.as_ref())]]);
            w.finish()
        });
        // 936 and 950: refused; 1252, 932 and Unicode: written.
        match ["zh", "tw"].contains(&m.name.as_str()) {
            true => assert_eq!(
                written,
                Err(Refused { column: m.name.clone(), why: NotWhole::NotShownWhole }),
                "{}: the server holds {:?}",
                m.name,
                server[i]
            ),
            false => {
                assert!(written.as_deref().is_ok_and(|w| w.contains(&format!("N'{v}'"))), "{}: {written:?}", m.name)
            }
        }
        // An ASCII value of the same column is copied as before.
        assert_eq!(cells.cell(i, rows[1][i].as_deref().unwrap()).as_deref(), Ok("abc"), "{}", m.name);
    }
    // Read whole only in ASCII: the columns of 936 and 950.
    let marked: Vec<(&str, bool)> = columns.iter().map(|c| (c.name.as_str(), c.ascii_whole_only)).collect();
    assert_eq!(marked, [("zh", true), ("tw", true), ("latin", false), ("jp", false), ("n", false)]);
}
