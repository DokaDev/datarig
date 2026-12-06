//! Text of `char`, `varchar` and `text` columns read from a real SQL Server (2022 and 2025 in
//! CI's `integration (SQL Server)` jobs), as the server holds it: code pages 936, 950, 437 and
//! 850 are decoded with the tables read from the server, so 936's 0xA2E3 reads as the server's
//! private-use U+E76C (not `€`), 950's 0x8E69 as U+E33A, 437's 0x80 as `Ç`; and a copy as SQL or
//! an SQL export (the app's writers, given the result as the driver read it) writes them, as for
//! code pages whose tables agree (1252, 932) and Unicode columns. Every collation of the four
//! code pages is read so ([`every_collation_of_the_server_tables_code_pages_reads_whole`]).
//!
//! A value the table does not decode at all (949's user-defined area, bytes 950 does not
//! define) is read as its bytes marked not decoded, and the other rows and columns of its result
//! read as usual (the whole result failed before); every copy and export refuses that value.
//!
//! Text held in a `sql_variant` is read per value with the value's own collation, as a column of
//! it is: decoded exactly, or its bytes marked not decoded, next to values of other code pages
//! and types in one result (such a result failed before).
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

/// Value `v` of column `m` as Copy as SQL takes it for its literal, an SQL export of it, and the
/// value as a text copy takes it.
fn copied_and_exported(
    m: &ColumnMeta,
    v: &str,
) -> (Result<String, Refused>, Result<String, Refused>, Result<String, Refused>) {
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
    let copied = cells.literal(0, v, &Fact::Known(())).map(|c| c.into_owned());
    let text = cells.cell(0, v).map(|c| c.into_owned());
    let exported = cells.literal(0, v, &Fact::Known(())).map(|v| {
        let cols = [Column { name: &m.name, kind: Kind::of_column(m) }];
        let target = Target::Table { schema: "dbo", name: "zz_code_pages", columns: vec![&m.name], overriding: false };
        let mut w = Writer::new(Format::Sql(Dialect::Mssql, target), &cols);
        w.rows(&[vec![Some(v.as_ref())]]);
        w.finish()
    });
    (copied, exported, text)
}

/// 936's 0xA2E3 and 950's 0x8E69 read as the server's own characters (the private-use U+E76C and
/// U+E33A; the driver showed `€` and `箸` before, its library's tables), next to columns of
/// 1252, 932 and Unicode, and every one is copied as SQL and exported as it reads (936 and 950
/// were refused as not shown whole). No column is marked read whole only in ASCII.
#[tokio::test]
async fn text_of_936_and_950_reads_as_the_server_holds_it_and_is_copied() {
    let test = "text_of_936_and_950_reads_as_the_server_holds_it_and_is_copied";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    let (_, server) = read(&s, &mut rx, 1, &[SET_UP, SERVER]).await;
    let server = &server[0];
    assert_eq!(server[2].as_deref(), Some("A2E3"), "the server holds the bytes written");
    assert_eq!(server[3].as_deref(), Some("8E69"), "the server holds the bytes written");
    assert_eq!(server[0].as_deref(), Some("\u{e76c}"), "the server's character");
    assert_eq!(server[1].as_deref(), Some("\u{e33a}"), "the server's character");
    let (columns, rows) = read(&s, &mut rx, 2, &["SELECT zh, tw, latin, jp, n FROM #zz_code_pages ORDER BY id"]).await;
    // Read as the server holds them.
    let shown: Vec<Option<&str>> = rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(shown, [Some("\u{e76c}"), Some("\u{e33a}"), Some("\u{e9}"), Some("\u{65e5}"), Some("\u{20ac}")]);
    assert_eq!(shown[..2], server[..2].iter().map(|v| v.as_deref()).collect::<Vec<_>>()[..]);
    for (i, m) in columns.iter().enumerate() {
        let v = rows[0][i].as_deref().expect("a value");
        let (copied, exported, text) = copied_and_exported(m, v);
        assert_eq!(copied.as_deref(), Ok(v), "{}: taken for Copy as SQL", m.name);
        assert!(exported.as_deref().is_ok_and(|w| w.contains(&format!("N'{v}'"))), "{}: {exported:?}", m.name);
        assert_eq!(text.as_deref(), Ok(v), "{}: copied as text", m.name);
        // An ASCII value of the same column is copied as before.
        let (_, _, text) = copied_and_exported(m, rows[1][i].as_deref().expect("a value"));
        assert_eq!(text.as_deref(), Ok("abc"), "{}", m.name);
    }
    // None is read whole only in ASCII.
    let marked: Vec<(&str, bool)> = columns.iter().map(|c| (c.name.as_str(), c.ascii_whole_only)).collect();
    assert_eq!(marked, [("zh", false), ("tw", false), ("latin", false), ("jp", false), ("n", false)]);
}

/// One column per case, each value written as the server's own bytes (assigned from `varbinary`
/// columns): row 1 a character the driver decodes (949's `\u{ac00}`, 437's `\u{e9}`, 950's
/// `\u{4e2d}`), row 2 949's 0xC9A1 in the user-defined area (the server's U+E000, which the
/// library's table does not define), 437's 0x80 (`\u{c7}`) and 950's 0xA3C0, which the server
/// does not define (it reads `?`), row 3 ASCII. `kt` is a `text` column holding `ko`'s bytes.
const UNDECODED_SET_UP: &str = "CREATE TABLE #zz_undecoded (id int PRIMARY KEY, \
     ko varchar(4) COLLATE Korean_Wansung_CI_AS, kt text COLLATE Korean_Wansung_CI_AS, \
     dos varchar(4) COLLATE SQL_Latin1_General_CP437_CI_AS, tw varchar(4) COLLATE Chinese_Taiwan_Stroke_CI_AS, \
     b1 varbinary(4), b2 varbinary(4), b3 varbinary(4)); \
     INSERT INTO #zz_undecoded (id, b1, b2, b3) VALUES \
     (1, 0xB0A1, 0x82, 0xA4A4), (2, 0xC9A1, 0x80, 0xA3C0), (3, 0x6B6F, 0x646F73, 0x7477); \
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
    // The server holds the bytes written, as characters of its own (`?` where it defines none).
    assert_eq!(server, [Some("C9A1"), Some("80"), Some("A3C0"), Some("57344"), Some("199"), Some("63")]);
    // Each case alone: the whole statement failed before. Row 2 is decoded only under 437.
    let cases: [(&str, [&str; 3], bool); 4] = [
        ("ko", ["\u{ac00}", "\u{FFFD}0xC9A1", "ko"], false),
        ("kt", ["\u{ac00}", "\u{FFFD}0xC9A1", "ko"], false),
        ("dos", ["\u{e9}", "\u{c7}", "dos"], true),
        ("tw", ["\u{4e2d}", "\u{FFFD}0xA3C0", "tw"], false),
    ];
    for (i, (name, shown, decoded)) in cases.into_iter().enumerate() {
        let sql = format!("SELECT id, {name} FROM #zz_undecoded ORDER BY id");
        let (columns, rows) = read(&s, &mut rx, 2 + i as u64, &[&sql]).await;
        let got: Vec<(Option<&str>, Option<&str>)> = rows.iter().map(|r| (r[0].as_deref(), r[1].as_deref())).collect();
        let want = [(Some("1"), Some(shown[0])), (Some("2"), Some(shown[1])), (Some("3"), Some(shown[2]))];
        assert_eq!(got, want, "{name}");
        let m = &columns[1];
        assert!(m.undecodable, "{name}: may hold a value not decoded");
        assert!(!m.ascii_whole_only, "{name}: read whole");
        assert!(!columns[0].undecodable, "{name}: an int is always decoded");
        // Copy as SQL and an SQL export judge each value as the app does before writing it; the
        // text formats (a CSV copy or export) too.
        let refused = Refused { column: m.name.clone(), why: NotWhole::NotDecoded };
        for v in shown {
            let (copied, exported, _) = copied_and_exported(m, v);
            let not_decoded = v.starts_with('\u{FFFD}');
            assert_eq!(not_decoded, !decoded && v == shown[1], "{name}: {v:?}");
            match not_decoded {
                true => {
                    assert_eq!(copied, Err(refused.clone()), "{name}: the server holds {server:?}");
                    assert_eq!(exported, Err(refused.clone()), "{name}");
                    let marked = code_page_refused(&m.name, m.ascii_whole_only, m.undecodable, v);
                    assert_eq!(marked, Some(refused.clone()), "{name}");
                }
                false => {
                    assert!(exported.as_deref().is_ok_and(|w| w.contains(&format!("'{v}'"))), "{name}: {exported:?}");
                    assert_eq!(code_page_refused(&m.name, m.ascii_whole_only, m.undecodable, v), None, "{name}");
                }
            }
        }
    }
}

/// Every collation of code pages 936, 950, 437 and 850 the server has (`_UTF8` ones are of
/// 65001), in one statement that makes no object: a column per collation holding a character of
/// its code page outside ASCII as the server converts it (936's private-use U+E76C, 950's
/// `\u{2593}`, 437's `\u{c7}`, 850's `\u{d8}`). The driver reads each one whole as that character:
/// the collation comes as the code page whose table the driver decodes it with.
#[tokio::test]
async fn every_collation_of_the_server_tables_code_pages_reads_whole() {
    let test = "every_collation_of_the_server_tables_code_pages_reads_whole";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    // One value (a result's rows past the session's page size come a page at a time).
    let list = "SELECT STRING_AGG(CONVERT(nvarchar(max), CONCAT(name, N' ', \
         CAST(COLLATIONPROPERTY(name, 'CodePage') AS int))), N',') WITHIN GROUP (ORDER BY name) \
         FROM sys.fn_helpcollations() WHERE COLLATIONPROPERTY(name, 'CodePage') IN (936, 950, 437, 850)";
    let (_, list) = read(&s, &mut rx, 1, &[list]).await;
    let list = list[0][0].clone().expect("the collations");
    let character = |page: &str| match page {
        "936" => '\u{e76c}',
        "950" => '\u{2593}',
        "437" => '\u{c7}',
        "850" => '\u{d8}',
        other => panic!("code page {other}"),
    };
    let collations: Vec<(String, char)> = list
        .split(',')
        .map(|c| c.split_once(' ').expect("a name and its code page"))
        .map(|(name, page)| (name.to_string(), character(page)))
        .collect();
    let count = |page: char| collations.iter().filter(|(_, c)| *c == page).count();
    let counts = ['\u{e76c}', '\u{2593}', '\u{c7}', '\u{d8}'].map(count);
    assert_eq!(counts, [172, 274, 6, 14], "collations per code page: 936, 950, 437, 850");
    let select: Vec<String> = collations
        .iter()
        .map(|(name, c)| format!("CAST(NCHAR({}) COLLATE {name} AS varchar(2)) AS [{name}]", u32::from(*c)))
        .collect();
    let sql = format!("SELECT {}", select.join(", "));
    let (columns, rows) = read(&s, &mut rx, 2, &[&sql]).await;
    assert_eq!(columns.len(), collations.len());
    for ((column, value), (name, c)) in columns.iter().zip(&rows[0]).zip(&collations) {
        assert_eq!(&column.name, name);
        assert_eq!(value.as_deref(), Some(c.to_string().as_str()), "{name}");
        assert!(!column.ascii_whole_only, "{name}: read whole");
    }
}

/// Text held in a `sql_variant` (assigned from a column, which keeps its collation and bytes),
/// one row per case, each written as the server's own bytes: 936's 0xA2E3 (private use), 950's
/// 0xF9FE, 437's 0x80, 850's 0x9D, 949's 0xB0A1, 932's 0x93FA, Latin1's 0xE9, a `_UTF8`
/// collation's 0xED959C; 950's 0xA3C0 (the server does not define it) and 949's 0xC9A1 (its
/// user-defined area, which the library's table does not define); ASCII under 936; then an
/// `nvarchar`, an `int` and NULL.
const VARIANT_SET_UP: &str = "CREATE TABLE #zz_variant (id int PRIMARY KEY, \
     zh varchar(4) COLLATE Chinese_PRC_CI_AS, tw varchar(4) COLLATE Chinese_Taiwan_Stroke_CI_AS, \
     dos varchar(4) COLLATE SQL_Latin1_General_CP437_CI_AS, west varchar(4) COLLATE SQL_Latin1_General_CP850_CI_AS, \
     ko varchar(4) COLLATE Korean_Wansung_CI_AS, jp varchar(4) COLLATE Japanese_CI_AS, \
     latin varchar(4) COLLATE Latin1_General_CI_AS, u8 varchar(8) COLLATE Latin1_General_100_CI_AS_SC_UTF8, \
     b varbinary(8), v sql_variant); \
     INSERT INTO #zz_variant (id, b) VALUES (1, 0xA2E3), (2, 0xF9FE), (3, 0x80), (4, 0x9D), (5, 0xB0A1), \
     (6, 0x93FA), (7, 0xE9), (8, 0xED959C), (9, 0xA3C0), (10, 0xC9A1), (11, 0x6162), (12, NULL), (13, NULL), \
     (14, NULL); \
     UPDATE #zz_variant SET zh = b WHERE id IN (1, 11); UPDATE #zz_variant SET tw = b WHERE id IN (2, 9); \
     UPDATE #zz_variant SET dos = b WHERE id = 3; UPDATE #zz_variant SET west = b WHERE id = 4; \
     UPDATE #zz_variant SET ko = b WHERE id IN (5, 10); UPDATE #zz_variant SET jp = b WHERE id = 6; \
     UPDATE #zz_variant SET latin = b WHERE id = 7; UPDATE #zz_variant SET u8 = b WHERE id = 8; \
     UPDATE #zz_variant SET v = COALESCE(CAST(zh AS sql_variant), CAST(tw AS sql_variant), \
         CAST(dos AS sql_variant), CAST(west AS sql_variant), CAST(ko AS sql_variant), CAST(jp AS sql_variant), \
         CAST(latin AS sql_variant), CAST(u8 AS sql_variant)); \
     UPDATE #zz_variant SET v = CAST(NCHAR(0x4E2D) AS sql_variant) WHERE id = 12; \
     UPDATE #zz_variant SET v = CAST(7 AS sql_variant) WHERE id = 13";

/// Text held in a `sql_variant` reads per value with the value's own collation, in one result
/// with values of other code pages and types: 936's 0xA2E3 as the server's private-use U+E76C
/// (the library's table gave `\u{20ac}`, then the result failed), 950's 0xF9FE as `\u{2593}`,
/// 437's 0x80 as `\u{c7}` and 850's 0x9D as `\u{d8}` (the result failed: no table), and 949, 932,
/// Latin1 and UTF-8 text as before. Bytes the code page does not define (950's 0xA3C0, 949's
/// user-defined area) are their bytes marked not decoded, which every copy refuses, and the rest
/// of the result reads (it failed whole).
#[tokio::test]
async fn text_held_in_a_sql_variant_reads_per_value_with_its_own_collation() {
    let test = "text_held_in_a_sql_variant_reads_per_value_with_its_own_collation";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    let held = "SELECT id, CAST(SQL_VARIANT_PROPERTY(v, 'Collation') AS nvarchar(128)), \
         UNICODE(CAST(v AS nvarchar(4))), CONVERT(varchar(10), CAST(v AS varbinary(4)), 2) \
         FROM #zz_variant WHERE id <= 11 ORDER BY id";
    let (_, server) = read(&s, &mut rx, 1, &[VARIANT_SET_UP, held]).await;
    let server: Vec<Vec<Option<&str>>> = server.iter().map(|r| r.iter().map(|v| v.as_deref()).collect()).collect();
    // The server holds the bytes written, as characters of its own (`?`, 63, where it defines none).
    let row = |id, collation, unicode, bytes| vec![Some(id), Some(collation), Some(unicode), Some(bytes)];
    assert_eq!(
        server,
        [
            row("1", "Chinese_PRC_CI_AS", "59244", "A2E3"),
            row("2", "Chinese_Taiwan_Stroke_CI_AS", "9619", "F9FE"),
            row("3", "SQL_Latin1_General_CP437_CI_AS", "199", "80"),
            row("4", "SQL_Latin1_General_CP850_CI_AS", "216", "9D"),
            row("5", "Korean_Wansung_CI_AS", "44032", "B0A1"),
            row("6", "Japanese_CI_AS", "26085", "93FA"),
            row("7", "Latin1_General_CI_AS", "233", "E9"),
            row("8", "Latin1_General_100_CI_AS_SC_UTF8", "54620", "ED959C"),
            row("9", "Chinese_Taiwan_Stroke_CI_AS", "63", "A3C0"),
            row("10", "Korean_Wansung_CI_AS", "57344", "C9A1"),
            row("11", "Chinese_PRC_CI_AS", "97", "6162"),
        ]
    );
    let want: [(&str, Option<&str>); 14] = [
        ("1", Some("\u{e76c}")),
        ("2", Some("\u{2593}")),
        ("3", Some("\u{c7}")),
        ("4", Some("\u{d8}")),
        ("5", Some("\u{ac00}")),
        ("6", Some("\u{65e5}")),
        ("7", Some("\u{e9}")),
        ("8", Some("\u{d55c}")),
        ("9", Some("\u{FFFD}0xA3C0")),
        ("10", Some("\u{FFFD}0xC9A1")),
        ("11", Some("ab")),
        ("12", Some("\u{4e2d}")),
        ("13", Some("7")),
        ("14", None),
    ];
    // One result with every row: it failed whole before.
    let (columns, rows) = read(&s, &mut rx, 2, &["SELECT id, v FROM #zz_variant ORDER BY id"]).await;
    let got: Vec<(&str, Option<&str>)> =
        rows.iter().map(|r| (r[0].as_deref().expect("an id"), r[1].as_deref())).collect();
    assert_eq!(got, want);
    // A `_UTF8` column itself comes as `nvarchar` (the server converts it for this client); only
    // a `sql_variant` brings the collation's UTF-8 flag with the bytes.
    let (utf8, rows) = read(&s, &mut rx, 20, &["SELECT u8 FROM #zz_variant WHERE id = 8"]).await;
    assert_eq!((utf8[0].type_name.as_str(), rows), ("nvarchar", vec![vec![Some("\u{d55c}".to_string())]]));
    // Each value alone reads the same.
    for (i, (id, shown)) in want.iter().enumerate() {
        let sql = format!("SELECT v FROM #zz_variant WHERE id = {id}");
        let (_, rows) = read(&s, &mut rx, 3 + i as u64, &[&sql]).await;
        assert_eq!(rows, [vec![shown.map(str::to_string)]], "row {id}");
    }
    // The column may hold a value not decoded: every copy and export refuses only such a value,
    // as for a column of text (Copy as SQL refuses every `sql_variant` value, as before).
    let m = &columns[1];
    assert!(m.undecodable && !m.ascii_whole_only, "{m:?}");
    let refused = Refused { column: "v".into(), why: NotWhole::NotDecoded };
    for (id, shown) in want {
        let Some(v) = shown else { continue };
        let marked = code_page_refused(&m.name, m.ascii_whole_only, m.undecodable, v);
        let not_decoded = id == "9" || id == "10";
        assert_eq!(marked, not_decoded.then(|| refused.clone()), "row {id}");
        let (copied, _, _) = copied_and_exported(m, v);
        assert_eq!(copied.map_err(|r| r.why), Err(NotWhole::Variant), "row {id}");
    }
}
