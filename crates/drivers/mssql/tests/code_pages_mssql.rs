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
//! A value the driver's table does not decode at all (949's user-defined area, 950's first
//! lead byte, a code page without a table: 437) is read as its bytes marked not decoded, and the
//! other rows and columns of its result read as usual (the whole result failed before); every
//! copy and export refuses that value.
//!
//! Text held in a `sql_variant` cannot be marked: a result holding such text that is not read
//! exactly (outside ASCII under 936, 950, 437 or 850, or bytes its table does not define) fails,
//! naming the code page, and the session reads on.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, the test prints `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only a temporary table (`#zz_…`) is made,
//! and it ends with its session.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, ReadIn, Session, SessionRole,
    TxRule,
};
use datarig_core::engine::Fact;
use datarig_core::export::{
    Column, Format, Kind, NotWhole, Refused, SqlColumn, Target, Writer, code_page_refused, sql_cells,
};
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
    try_read(s, rx, id, statements).await.unwrap_or_else(|error| panic!("{statements:?}: {error:?}"))
}

/// [`read`], or why the run failed.
async fn try_read(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    statements: &[&str],
) -> Result<(Vec<ColumnMeta>, Vec<Vec<Cell>>), DbError> {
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
                    return Ok((columns.expect("the result's columns"), rows));
                }
            }
            DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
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
            undecodable: m.undecodable,
            may_be_cut: m.may_be_cut,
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

/// One column per case, each value written as the server's own bytes (assigned from `varbinary`
/// columns): row 1 a character the driver decodes (949's `\u{ac00}`, 950's `\u{4e2d}`; ASCII in
/// 437, which has no table here), row 2 one it does not (949's 0xC9A1 in the user-defined area,
/// the server's U+E000; 437's 0x82, `\u{e9}` on the server; 950's 0x8140, the server's U+EEB8),
/// row 3 ASCII. `kt` is a `text` column holding `ko`'s bytes.
const UNDECODED_SET_UP: &str = "CREATE TABLE #zz_undecoded (id int PRIMARY KEY, \
     ko varchar(4) COLLATE Korean_Wansung_CI_AS, kt text COLLATE Korean_Wansung_CI_AS, \
     dos varchar(4) COLLATE SQL_Latin1_General_CP437_CI_AS, tw varchar(4) COLLATE Chinese_Taiwan_Stroke_CI_AS, \
     b1 varbinary(4), b2 varbinary(4), b3 varbinary(4)); \
     INSERT INTO #zz_undecoded (id, b1, b2, b3) VALUES \
     (1, 0xB0A1, 0x616263, 0xA4A4), (2, 0xC9A1, 0x82, 0x8140), (3, 0x6B6F, 0x646F73, 0x7477); \
     UPDATE #zz_undecoded SET ko = b1, dos = b2, tw = b3; UPDATE #zz_undecoded SET kt = ko";

#[tokio::test]
async fn a_value_its_code_page_does_not_decode_is_marked_and_the_rest_of_the_result_reads() {
    let test = "a_value_its_code_page_does_not_decode_is_marked_and_the_rest_of_the_result_reads";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    let held = "SELECT CONVERT(varchar(10), CAST(ko AS varbinary(4)), 2), \
         CONVERT(varchar(10), CAST(dos AS varbinary(4)), 2), CONVERT(varchar(10), CAST(tw AS varbinary(4)), 2), \
         UNICODE(CAST(ko AS nvarchar(4))), UNICODE(CAST(dos AS nvarchar(4))), UNICODE(CAST(tw AS nvarchar(4))) \
         FROM #zz_undecoded WHERE id = 2";
    let (_, server) = read(&s, &mut rx, 1, &[UNDECODED_SET_UP, held]).await;
    let server: Vec<Option<&str>> = server[0].iter().map(|v| v.as_deref()).collect();
    // The server holds the bytes written, as characters of its own.
    assert_eq!(server, [Some("C9A1"), Some("82"), Some("8140"), Some("57344"), Some("233"), Some("61112")]);
    // Each case alone: the whole statement failed before.
    let cases: [(&str, &str, [&str; 3], bool); 4] = [
        ("ko", "\u{FFFD}0xC9A1", ["\u{ac00}", "\u{FFFD}0xC9A1", "ko"], false),
        ("kt", "\u{FFFD}0xC9A1", ["\u{ac00}", "\u{FFFD}0xC9A1", "ko"], false),
        ("dos", "\u{FFFD}0x82", ["abc", "\u{FFFD}0x82", "dos"], true),
        ("tw", "\u{FFFD}0x8140", ["\u{4e2d}", "\u{FFFD}0x8140", "tw"], true),
    ];
    for (i, (name, bad, shown, ascii_only)) in cases.into_iter().enumerate() {
        let sql = format!("SELECT id, {name} FROM #zz_undecoded ORDER BY id");
        let (columns, rows) = read(&s, &mut rx, 2 + i as u64, &[&sql]).await;
        let got: Vec<(Option<&str>, Option<&str>)> = rows.iter().map(|r| (r[0].as_deref(), r[1].as_deref())).collect();
        assert_eq!(got, [(Some("1"), Some(shown[0])), (Some("2"), Some(bad)), (Some("3"), Some(shown[2]))], "{name}");
        let m = &columns[1];
        assert!(m.undecodable, "{name}: may hold a value not decoded");
        assert_eq!(m.ascii_whole_only, ascii_only, "{name}");
        assert!(!columns[0].undecodable, "{name}: an int is always decoded");
        // Copy as SQL and an SQL export judge each value as the app does before writing it.
        let sql = [SqlColumn {
            name: &m.name,
            type_name: &m.type_name,
            kind: m.kind,
            auto_increment: false,
            ascii_whole_only: m.ascii_whole_only,
            undecodable: m.undecodable,
            may_be_cut: m.may_be_cut,
        }];
        let cells = sql_cells(Dialect::Mssql, &sql, &ReadIn::Unknown, None).expect("judged per value");
        let written = |v: &str| {
            cells.literal(0, v, &Fact::Known(())).map(|v| {
                let cols = [Column { name: &m.name, kind: Kind::of_column(m) }];
                let target =
                    Target::Table { schema: "dbo", name: "zz_undecoded", columns: vec![&m.name], overriding: false };
                let mut w = Writer::new(Format::Sql(Dialect::Mssql, target), &cols);
                w.rows(&[vec![Some(v.as_ref())]]);
                w.finish()
            })
        };
        let refused = Refused { column: m.name.clone(), why: NotWhole::NotDecoded };
        assert_eq!(written(bad), Err(refused.clone()), "{name}: the server holds {:?}", server);
        // The text formats (a CSV copy or export) refuse it too.
        assert_eq!(code_page_refused(&m.name, m.ascii_whole_only, m.undecodable, bad), Some(refused), "{name}");
        // The other values: as before (outside ASCII, 437 and 950 copy none).
        assert!(written(shown[2]).is_ok_and(|w| w.contains(&format!("'{}'", shown[2]))), "{name}");
        assert_eq!(code_page_refused(&m.name, m.ascii_whole_only, m.undecodable, shown[2]), None, "{name}");
        let first = written(shown[0]);
        match (ascii_only, shown[0].is_ascii()) {
            (true, false) => {
                assert_eq!(first, Err(Refused { column: m.name.clone(), why: NotWhole::NotShownWhole }), "{name}")
            }
            _ => assert!(first.is_ok_and(|w| w.contains(&format!("N'{}'", shown[0]))), "{name}"),
        }
    }
}

/// Text held in a `sql_variant` (assigned from a column, which keeps its collation and bytes),
/// one row per case: 936's 0xA2E3, 950's 0x8E69, 437's 0x82 and 949's 0xC9A1 (in its
/// user-defined area, which the table does not define); ASCII under 936, 950 and 437; Latin1's
/// 0xE9.
const VARIANT_SET_UP: &str = "CREATE TABLE #zz_variant (id int PRIMARY KEY, \
     zh varchar(4) COLLATE Chinese_PRC_CI_AS, tw varchar(4) COLLATE Chinese_Taiwan_Stroke_CI_AS, \
     dos varchar(4) COLLATE SQL_Latin1_General_CP437_CI_AS, ko varchar(4) COLLATE Korean_Wansung_CI_AS, \
     latin varchar(4) COLLATE Latin1_General_CI_AS, b varbinary(4), v sql_variant); \
     INSERT INTO #zz_variant (id, b) VALUES \
     (1, 0xA2E3), (2, 0x8E69), (3, 0x82), (4, 0xC9A1), (5, 0x6162), (6, 0x6364), (7, 0x6566), (8, 0xE9); \
     UPDATE #zz_variant SET zh = b WHERE id IN (1, 5); UPDATE #zz_variant SET tw = b WHERE id IN (2, 6); \
     UPDATE #zz_variant SET dos = b WHERE id IN (3, 7); UPDATE #zz_variant SET ko = b WHERE id = 4; \
     UPDATE #zz_variant SET latin = b WHERE id = 8; \
     UPDATE #zz_variant SET v = COALESCE(CAST(zh AS sql_variant), CAST(tw AS sql_variant), \
         CAST(dos AS sql_variant), CAST(ko AS sql_variant), CAST(latin AS sql_variant))";

/// Text held in a `sql_variant` is decoded inside the driver's library, where a value cannot be
/// marked. Text of 936 and 950 outside ASCII (their tables there give other characters than
/// the server's for some bytes: 936's 0xA2E3 is the server's private-use U+E76C and
/// `\u{20ac}` there, 950's 0x8E69 is U+E33A and `\u{7bb8}` there; both were shown so) fails
/// its result, as text of 437 does (no table) and bytes a table does not define (949's
/// user-defined area); the error names the code page, not the connection. ASCII under those
/// code pages reads (437's failed before), and so does text of a code page whose table agrees;
/// the session reads on after each failure.
#[tokio::test]
async fn a_sql_variant_holding_text_not_read_exactly_fails_its_result_naming_the_code_page() {
    let test = "a_sql_variant_holding_text_not_read_exactly_fails_its_result_naming_the_code_page";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    let held = "SELECT id, CAST(SQL_VARIANT_PROPERTY(v, 'Collation') AS nvarchar(128)), \
         UNICODE(CAST(v AS nvarchar(4))), CONVERT(varchar(10), CAST(v AS varbinary(4)), 2) \
         FROM #zz_variant ORDER BY id";
    let (_, server) = read(&s, &mut rx, 1, &[VARIANT_SET_UP, held]).await;
    let server: Vec<Vec<Option<&str>>> = server.iter().map(|r| r.iter().map(|v| v.as_deref()).collect()).collect();
    // The server holds the bytes written, as characters of its own.
    let row = |id, collation, unicode, bytes| [Some(id), Some(collation), Some(unicode), Some(bytes)];
    assert_eq!(
        server,
        [
            row("1", "Chinese_PRC_CI_AS", "59244", "A2E3"),
            row("2", "Chinese_Taiwan_Stroke_CI_AS", "58170", "8E69"),
            row("3", "SQL_Latin1_General_CP437_CI_AS", "233", "82"),
            row("4", "Korean_Wansung_CI_AS", "57344", "C9A1"),
            row("5", "Chinese_PRC_CI_AS", "97", "6162"),
            row("6", "Chinese_Taiwan_Stroke_CI_AS", "99", "6364"),
            row("7", "SQL_Latin1_General_CP437_CI_AS", "101", "6566"),
            row("8", "Latin1_General_CI_AS", "233", "E9"),
        ]
    );
    for (id, page) in [(1, 936), (2, 950), (3, 437), (4, 949)] {
        let sql = format!("SELECT v FROM #zz_variant WHERE id = {id}");
        let got = try_read(&s, &mut rx, 1 + id, &[&sql]).await.map(|(_, rows)| rows);
        assert_eq!(got, Err(DbError::TextNotRead(Some(page))), "row {id}");
    }
    // Next to rows that read: the whole result fails.
    let got = try_read(&s, &mut rx, 6, &["SELECT id, v FROM #zz_variant ORDER BY id"]).await.map(|(_, rows)| rows);
    assert_eq!(got, Err(DbError::TextNotRead(Some(936))));
    // ASCII under those code pages, and Latin1's text, read, on the same session.
    let (_, rows) = read(&s, &mut rx, 7, &["SELECT v FROM #zz_variant WHERE id > 4 ORDER BY id"]).await;
    let text = |v: &str| vec![Some(v.to_string())];
    assert_eq!(rows, [text("ab"), text("cd"), text("ef"), text("\u{e9}")]);
}
