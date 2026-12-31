//! The tables of code pages 936 and 950 (Chinese) and 437 and 850 (DOS) that the app reads and
//! checks typed text with (`crates/core/src/engine/sqlserver/code_page/cp*.rs`), against a real
//! SQL Server (2022 and 2025 in CI's `integration (SQL Server)` jobs):
//!
//! - every byte sequence: each byte, and each pair of a byte from 0x80 up and any byte, written
//!   as the server's own bytes (a `#zz_` temporary table in the code page's collation, filled
//!   from `varbinary`), reads as the server reads it (`CAST(v AS nvarchar)`), or as nothing
//!   where the server reads `?`;
//! - every character of the Basic Multilingual Plane outside ASCII (and a few beyond it) is
//!   taken where the server gives it back unchanged, in as many bytes as the server stores it
//!   in, and refused elsewhere (no object: `CAST(NCHAR(n) COLLATE … AS varchar)`);
//! - values mixing ASCII, single bytes and pairs read as the server reads them, which proves
//!   where a pair starts.
//!
//! The tables are written by `write_the_code_page_tables` (ignored unless asked for), from one
//! server or more: an entry the servers read differently is left out (read as nothing, not
//! taken), and listed in the file's head, where the tests here find it.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, the tests print `SKIPPED`
//! (with `DATARIG_REQUIRE_MSSQL=1` they fail instead). Only temporary tables (`#zz_…`) are made,
//! and they end with their session.

use datarig_core::driver::ValueKind;
use datarig_core::driver::structure::{Collation, ColumnFill, StructureColumn};
use datarig_core::driver::{
    Cell, ConnectOptions, DbCommand, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule,
};
use datarig_core::edit::{Exactness, Invalid, TableColumn, check_input};
use datarig_core::engine::mssql_decode;
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_mssql::MssqlDriver;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// The code pages, each with a collation of it.
const PAGES: [(u32, &str); 4] = [
    (936, "Chinese_PRC_CI_AS"),
    (950, "Chinese_Taiwan_Stroke_CI_AS"),
    (437, "SQL_Latin1_General_CP437_CI_AS"),
    (850, "SQL_Latin1_General_CP850_CI_AS"),
];

/// The trail bytes of a pair in the tables: 0x40 to 0xFE.
const TRAILS: std::ops::RangeInclusive<u8> = 0x40..=0xFE;

/// The lead bytes of a pair in the tables: 0x81 to 0xFE.
const LEADS: std::ops::RangeInclusive<u8> = 0x81..=0xFE;

/// Where the generated tables are.
fn table_file(page: u32) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../core/src/engine/sqlserver/code_page");
    dir.join(format!("cp{page}.rs"))
}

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
    tokio::time::timeout(Duration::from_secs(120), rx.recv()).await.expect("an event in time").expect("an event")
}

/// A session whose pages hold every row of a sweep.
async fn open(url: &str) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, mut rx) = unbounded_channel();
    let opts = ConnectOptions::new(200_000, SessionRole::Query, "zz-code-page-tables");
    let session = MssqlDriver.connect(&profile(url), SessionRole::Query, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return (session, rx),
            DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
            _ => {}
        }
    }
}

/// The rows of the last result of `statements`, run as `id`: all of them, on one page.
async fn read(s: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, statements: &[&str]) -> Vec<Vec<Cell>> {
    s.send(DbCommand::Execute {
        id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    loop {
        match next(rx).await {
            DbEvent::Page { id: i, rows, more, .. } if i == id => {
                assert!(!more, "{statements:?}: more rows than a page");
                return rows;
            }
            DbEvent::Failed { id: i, error, .. } if i == id => panic!("{statements:?}: {error:?}"),
            _ => {}
        }
    }
}

fn cell(row: &[Cell], i: usize) -> &str {
    row[i].as_deref().unwrap_or_else(|| panic!("a value in column {i}: {row:?}"))
}

fn hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "{text:?}");
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hexadecimal")).collect()
}

fn bytes_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// The numbers 0 to 255, as a table expression named `x(n)`.
const BYTES: &str = "h AS (SELECT n FROM (VALUES (0), (1), (2), (3), (4), (5), (6), (7), (8), (9), (10), (11), \
     (12), (13), (14), (15)) AS h(n)), x AS (SELECT a.n * 16 + b.n AS n FROM h AS a CROSS JOIN h AS b)";

/// What the server reads `bytes` of code page column `v` as: `text`, the UTF-16 of
/// `CAST(v AS nvarchar)`; `back`, whether that text written in the code page again gives the
/// same bytes; `as_long`, whether it gives as many. The server reads a byte or a pair it defines
/// no character for as `?`, and drops a lead byte that ends the value: no character then. A `?`
/// is the server's own only where the bytes hold 0x3F and the text gives them back.
fn server_text(bytes: &[u8], text: &[u8], back: bool, as_long: bool) -> Option<String> {
    let units: Vec<u16> = text.chunks(2).map(|u| u16::from_le_bytes([u[0], u[1]])).collect();
    let text = String::from_utf16(&units).unwrap_or_else(|_| panic!("{}: not text: {units:X?}", bytes_hex(bytes)));
    let lost = text.is_empty() || !as_long || (text.contains('?') && !(bytes.contains(&b'?') && back));
    (!lost).then_some(text)
}

/// The server's reading of `values`, each as the bytes of a column in `collation`, in order.
async fn server_reads(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    collation: &str,
    values: &str,
) -> Vec<(Vec<u8>, Option<String>)> {
    let set_up = format!(
        "IF OBJECT_ID('tempdb..#zz_cp') IS NOT NULL DROP TABLE #zz_cp; \
         CREATE TABLE #zz_cp (k int NOT NULL PRIMARY KEY, b varbinary(64) NOT NULL, \
         v varchar(64) COLLATE {collation} NULL); \
         {values}; UPDATE #zz_cp SET v = b"
    );
    let select = "SELECT CONVERT(varchar(130), b, 2), \
         CONVERT(varchar(260), CAST(CAST(v AS nvarchar(64)) AS varbinary(128)), 2), \
         CASE WHEN CAST(CAST(CAST(v AS nvarchar(64)) AS varchar(128)) AS varbinary(128)) = b \
             AND DATALENGTH(CAST(CAST(v AS nvarchar(64)) AS varchar(128))) = DATALENGTH(b) THEN 1 ELSE 0 END, \
         CASE WHEN DATALENGTH(CAST(CAST(v AS nvarchar(64)) AS varchar(128))) = DATALENGTH(b) THEN 1 ELSE 0 END \
         FROM #zz_cp ORDER BY k";
    let rows = read(s, rx, id, &[&set_up, select]).await;
    rows.iter()
        .map(|r| {
            let bytes = hex(cell(r, 0));
            let text = server_text(&bytes, &hex(cell(r, 1)), cell(r, 2) == "1", cell(r, 3) == "1");
            (bytes, text)
        })
        .collect()
}

/// Every byte, and every pair of a byte from 0x80 up and any byte, as the server reads them in
/// `collation`.
async fn sweep(
    s: &Session,
    rx: &mut UnboundedReceiver<DbEvent>,
    id: u64,
    collation: &str,
) -> Vec<(Vec<u8>, Option<String>)> {
    let values = format!(
        "WITH {BYTES} INSERT INTO #zz_cp (k, b) SELECT n, CAST(CAST(n AS binary(1)) AS varbinary(2)) FROM x \
         UNION ALL SELECT 256 + l.n * 256 + t.n, CAST(CAST(l.n * 256 + t.n AS binary(2)) AS varbinary(2)) \
         FROM x AS l CROSS JOIN x AS t WHERE l.n >= 128"
    );
    let read = server_reads(s, rx, id, collation, &values).await;
    assert_eq!(read.len(), 256 + 128 * 256, "{collation}");
    let singles = read.iter().filter(|(b, _)| b.len() == 1).count();
    assert_eq!(singles, 256, "{collation}: each byte alone, as one byte");
    read
}

/// A code page's table as one server reads it: the character of each byte from 0x80 up and of
/// each pair, 0 for none.
#[derive(Clone, PartialEq)]
struct Read {
    singles: [u16; 0x80],
    /// One row per lead byte from 0x81, each of the trail bytes from 0x40; empty without pairs.
    pairs: Vec<[u16; 191]>,
}

/// The table `swept` makes, checked against what the tables can hold: ASCII is itself, a pair
/// has a lead byte from 0x81 to 0xFE and a trail byte from 0x40 to 0xFE, a character is one of
/// the plane, and a byte is either a character or a lead byte.
fn table_of(page: u32, swept: &[(Vec<u8>, Option<String>)]) -> Read {
    let one = |bytes: &[u8], text: &str| -> Option<u16> {
        let units: Vec<u16> = text.encode_utf16().collect();
        match (text.chars().count(), &units[..]) {
            (1, [unit]) => Some(*unit),
            (1, _) => panic!("{page}: {} reads as {text:?}, outside the plane", bytes_hex(bytes)),
            _ => None,
        }
    };
    let mut read = Read { singles: [0; 0x80], pairs: vec![[0; 191]; 126] };
    for (bytes, text) in swept {
        let Some(text) = text else { continue };
        match bytes[..] {
            [b] if b < 0x80 => assert_eq!(*text, char::from(b).to_string(), "{page}: 0x{b:02X} is not ASCII"),
            [b] => {
                let unit = one(bytes, text).unwrap_or_else(|| panic!("{page}: 0x{b:02X} reads as {text:?}"));
                read.singles[usize::from(b - 0x80)] = unit;
            }
            [lead, trail] => {
                let Some(unit) = one(bytes, text) else { continue };
                assert!(
                    LEADS.contains(&lead) && TRAILS.contains(&trail),
                    "{page}: the pair 0x{lead:02X}{trail:02X} reads as {text:?}, outside the tables' pairs"
                );
                read.pairs[usize::from(lead - 0x81)][usize::from(trail - 0x40)] = unit;
            }
            _ => unreachable!("one or two bytes"),
        }
    }
    let leads: Vec<u8> = LEADS.filter(|&b| read.pairs[usize::from(b - 0x81)].iter().any(|&u| u != 0)).collect();
    for &lead in &leads {
        assert_eq!(read.singles[usize::from(lead - 0x80)], 0, "{page}: 0x{lead:02X} is a character and a lead byte");
        // A lead byte with any other byte reads as one character or none.
        for (bytes, text) in swept.iter().filter(|(b, _)| b.len() == 2 && b[0] == lead) {
            assert!(
                text.as_ref().is_none_or(|t| t.chars().count() == 1),
                "{page}: the lead byte in {} reads as {text:?}",
                bytes_hex(bytes)
            );
        }
    }
    if leads.is_empty() {
        read.pairs.clear();
    }
    read
}

/// Entries left out of the tables whatever the servers at hand read: one a server not at hand
/// reads differently (CI's proof on another version names it). Each with its code page, the
/// character that server reads (none: `'\0'`) and why.
const LEAVE_OUT: &[(u32, &[u8], char, &str)] = &[];

/// An entry left out: its bytes, each server's character, and why, when it is one of
/// [`LEAVE_OUT`].
struct LeftOut {
    bytes: Vec<u8>,
    read: Vec<u16>,
    given: Option<&'static str>,
}

/// The table of code page `page` all of `reads` agree on, and the entries left out: the ones
/// they read differently and those of [`LEAVE_OUT`].
fn agreed(page: u32, reads: &[Read]) -> (Read, Vec<LeftOut>) {
    let mut table = reads[0].clone();
    let mut left_out = Vec::new();
    let mut keep = |bytes: Vec<u8>, slot: &mut u16, each: Vec<u16>| {
        let given = LEAVE_OUT.iter().find(|(p, b, _, _)| *p == page && *b == bytes.as_slice());
        if given.is_some() || each.iter().any(|u| *u != each[0]) {
            let mut read = each;
            // The other server's character, as a unit of the plane (the tables hold no others).
            read.extend(given.map(|(_, _, c, _)| u16::try_from(u32::from(*c)).expect("a character of the plane")));
            *slot = 0;
            left_out.push(LeftOut { bytes, read, given: given.map(|(_, _, _, why)| *why) });
        }
    };
    for b in 0..0x80 {
        let each = reads.iter().map(|r| r.singles[b]).collect();
        keep(vec![0x80 + b as u8], &mut table.singles[b], each);
    }
    assert!(reads.iter().all(|r| r.pairs.is_empty() == table.pairs.is_empty()), "the servers' lead bytes differ");
    for (row, lead) in table.pairs.iter_mut().zip(LEADS) {
        for (slot, trail) in row.iter_mut().zip(TRAILS) {
            let each = reads.iter().map(|r| r.pairs[usize::from(lead - 0x81)][usize::from(trail - 0x40)]).collect();
            keep(vec![lead, trail], slot, each);
        }
    }
    (table, left_out)
}

/// The head line naming an entry left out.
const LEFT_OUT: &str = "// Left out: 0x";

/// The byte sequences left out of code page `page`'s table, and each server's character of
/// them, as its file's head lists them.
fn left_out(page: u32) -> BTreeMap<Vec<u8>, Vec<Option<char>>> {
    let file = table_file(page);
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let mut left = BTreeMap::new();
    for line in text.lines().filter_map(|l| l.strip_prefix(LEFT_OUT)) {
        let (bytes, read) = line.split_once(' ').unwrap_or_else(|| panic!("{page}: {line:?}"));
        let read = read.strip_prefix('(').and_then(|r| r.split_once(')')).map_or("", |(r, _)| r);
        let read = read.split(" / ").map(|c| {
            c.strip_prefix("U+")
                .map(|u| char::from_u32(u32::from_str_radix(u, 16).expect("a code point")).expect("one"))
        });
        left.insert(hex(bytes), read.collect());
    }
    left
}

/// Text that names character `unit` (0: none).
fn named(unit: u16) -> String {
    if unit == 0 { "none".into() } else { format!("U+{unit:04X}") }
}

/// One row of a table, sixteen values to a line.
fn row(out: &mut String, units: &[u16], indent: &str) {
    for line in units.chunks(16) {
        let line: Vec<String> = line.iter().map(|u| format!("0x{u:04X},")).collect();
        let _ = writeln!(out, "{indent}{}", line.join(" "));
    }
}

/// The file of code page `page`'s table, read from the servers named in `versions`.
fn table_text(page: u32, versions: &[String], table: &Read, left_out: &[LeftOut]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "// Code page {page} as SQL Server reads it. Generated: do not edit.");
    let _ = writeln!(out, "//");
    for v in versions {
        let _ = writeln!(out, "// Read from: {v}");
    }
    let _ = writeln!(out, "// Written by: DATARIG_WRITE_CODE_PAGE_TABLES='<url> [<url> ...]' cargo test");
    let _ = writeln!(out, "//     -p datarig-driver-mssql --test code_page_tables_mssql -- --ignored --exact");
    let _ = writeln!(out, "//     write_the_code_page_tables");
    let _ = writeln!(out, "// Proved by: cargo test -p datarig-driver-mssql --test code_page_tables_mssql, which");
    let _ = writeln!(out, "//     reads every byte sequence and writes every character of the plane on a server.");
    let _ = writeln!(out, "//");
    let _ = writeln!(out, "// Singles: the character of each byte from 0x80; pairs: one row per lead byte from 0x81,");
    let _ = writeln!(out, "// the character of each trail byte from 0x40 to 0xFE. 0: none (the server reads `?`).");
    let mut sequences: BTreeMap<u16, Vec<String>> = BTreeMap::new();
    for (b, &unit) in (0x80..=0xFF_u8).zip(&table.singles) {
        sequences.entry(unit).or_default().push(format!("0x{b:02X}"));
    }
    for (row, lead) in table.pairs.iter().zip(LEADS) {
        for (&unit, trail) in row.iter().zip(TRAILS) {
            sequences.entry(unit).or_default().push(format!("0x{lead:02X}{trail:02X}"));
        }
    }
    let twice: Vec<(&u16, &Vec<String>)> =
        sequences.iter().filter(|(unit, seqs)| **unit >= 0x80 && seqs.len() > 1).collect();
    if !twice.is_empty() {
        let _ = writeln!(out, "//");
        let _ = writeln!(out, "// Read from more than one sequence (taken back in the fewest bytes):");
        for (unit, seqs) in twice {
            let _ = writeln!(out, "//   {}: {}", named(*unit), seqs.join(" "));
        }
    }
    if !left_out.is_empty() {
        let _ = writeln!(out, "//");
        let _ = writeln!(out, "// Left out: read differently by the servers above (each in its order), or given");
        let _ = writeln!(out, "// in the generator with the reason.");
        for e in left_out {
            let read: Vec<String> = e.read.iter().map(|u| named(*u)).collect();
            let why = e.given.map(|why| format!(" given: {why}")).unwrap_or_default();
            let _ = writeln!(out, "{LEFT_OUT}{} ({}){why}", bytes_hex(&e.bytes), read.join(" / "));
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "use super::ServerTable;");
    let _ = writeln!(out);
    let pairs = if table.pairs.is_empty() { "&[]" } else { "&PAIRS" };
    let _ = writeln!(out, "pub(super) static TABLE: ServerTable = ServerTable::new(SINGLES, {pairs});");
    let _ = writeln!(out);
    let _ = writeln!(out, "const SINGLES: [u16; 0x80] = [");
    row(&mut out, &table.singles, "    ");
    let _ = writeln!(out, "];");
    if !table.pairs.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "static PAIRS: [[u16; 191]; {}] = [", table.pairs.len());
        for (units, lead) in table.pairs.iter().zip(LEADS) {
            let _ = writeln!(out, "    // 0x{lead:02X}");
            let _ = writeln!(out, "    [");
            row(&mut out, units, "        ");
            let _ = writeln!(out, "    ],");
        }
        let _ = writeln!(out, "];");
    }
    out
}

/// Writes the four tables from the servers named in `DATARIG_WRITE_CODE_PAGE_TABLES` (one URL
/// or more, apart by spaces): an entry they read differently is left out and listed. The
/// tests here then prove the tables against a server.
#[tokio::test]
#[ignore = "writes the tables; set DATARIG_WRITE_CODE_PAGE_TABLES"]
async fn write_the_code_page_tables() {
    let urls = std::env::var("DATARIG_WRITE_CODE_PAGE_TABLES").expect("DATARIG_WRITE_CODE_PAGE_TABLES: the servers");
    let urls: Vec<&str> = urls.split_whitespace().collect();
    assert!(!urls.is_empty(), "DATARIG_WRITE_CODE_PAGE_TABLES names no server");
    let mut versions = Vec::new();
    let mut reads: Vec<Vec<Read>> = vec![Vec::new(); PAGES.len()];
    for url in urls {
        let (s, mut rx) = open(url).await;
        let version = "SELECT CONCAT(CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), N' ', \
             CAST(SERVERPROPERTY('ProductLevel') AS nvarchar(128)), N' ', \
             CAST(SERVERPROPERTY('ProductUpdateLevel') AS nvarchar(128)), N', ', \
             CAST(SERVERPROPERTY('Edition') AS nvarchar(128)), N', ', \
             LEFT(@@VERSION, CHARINDEX(CHAR(10), @@VERSION + CHAR(10)) - 1))";
        let version = read(&s, &mut rx, 1, &[version]).await;
        versions.push(cell(&version[0], 0).trim().to_string());
        for (i, (page, collation)) in PAGES.into_iter().enumerate() {
            let swept = sweep(&s, &mut rx, 10 + 2 * i as u64, collation).await;
            reads[i].push(table_of(page, &swept));
        }
    }
    for (i, (page, _)) in PAGES.into_iter().enumerate() {
        let (table, left) = agreed(page, &reads[i]);
        let file = table_file(page);
        std::fs::write(&file, table_text(page, &versions, &table, &left))
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let _ = writeln!(std::io::stderr(), "WROTE {} ({} left out)", file.display(), left.len());
    }
}

/// Every byte, and every pair of a byte from 0x80 up and any byte, reads as the server reads it
/// in a column of the code page: the same text, or none where the server reads `?`. An entry
/// the servers that wrote the table read differently reads as none.
#[tokio::test]
async fn every_byte_sequence_reads_as_the_server_reads_it() {
    let test = "every_byte_sequence_reads_as_the_server_reads_it";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    for (i, (page, collation)) in PAGES.into_iter().enumerate() {
        let left = left_out(page);
        let swept = sweep(&s, &mut rx, 10 + 2 * i as u64, collation).await;
        let wrong: Vec<String> = swept
            .iter()
            .filter(|(bytes, server)| {
                let ours = mssql_decode(page, bytes);
                ours != *server && !(ours.is_none() && left.contains_key(bytes))
            })
            .map(|(bytes, server)| {
                format!("0x{}: {:?} here, {server:?} there", bytes_hex(bytes), mssql_decode(page, bytes))
            })
            .collect();
        assert!(wrong.is_empty(), "{page}: {} read otherwise: {wrong:#?}", wrong.len());
    }
}

/// A text column of `type_name` in code page `page`, as the structure reads it.
fn column(type_name: &str, page: u32, collation: &str) -> TableColumn {
    TableColumn {
        column: StructureColumn {
            name: "v".into(),
            type_name: type_name.into(),
            not_null: false,
            default: None,
            fill: ColumnFill::Default,
            enum_labels: Vec::new(),
            collation: Some(Collation { name: collation.into(), charset: Some(page.to_string()), deterministic: true }),
            invisible: false,
            base_type: None,
            money: None,
            unpadded: false,
            inherited_default: None,
            reads: Default::default(),
        },
        kind: ValueKind::Text,
        exact: Exactness::Exact,
        repeated: false,
    }
}

/// The bytes the app takes `text` in, in a column of code page `page`: `None` where it refuses
/// it as a character the code page does not keep.
fn taken(page: u32, collation: &str, text: &str) -> Option<usize> {
    let fits = |n: usize| check_input(Dialect::Mssql, &column(&format!("varchar({n})"), page, collation), text);
    for n in 1..=64 {
        match fits(n) {
            Ok(()) => return Some(n),
            Err(Invalid::TooManyBytes { .. } | Invalid::TooLong { .. }) => {}
            Err(Invalid::NotInCodePage { character, code_page }) if code_page == page => {
                assert!(text.contains(character), "{page}: {text:?} refused for {character:?}");
                return None;
            }
            Err(e) => panic!("{page}: {text:?}: {e:?}"),
        }
    }
    panic!("{page}: {text:?} longer than 64 bytes")
}

/// Every character of the Basic Multilingual Plane outside ASCII is taken where the server gives
/// it back unchanged from the code page, in as many bytes as the server stores it in, and
/// refused where the server stores `?` or another character; characters beyond the plane are
/// refused as the server changes them. A character the servers that wrote the table read
/// differently may be refused where this server keeps it, never taken where it does not.
#[tokio::test]
async fn every_character_of_the_plane_is_taken_as_the_server_keeps_it() {
    let test = "every_character_of_the_plane_is_taken_as_the_server_keeps_it";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    for (i, (page, collation)) in PAGES.into_iter().enumerate() {
        let left: BTreeSet<char> = left_out(page).into_values().flatten().flatten().collect();
        let kept = format!(
            "WITH {BYTES}, c AS (SELECT hi.n * 256 + lo.n AS n FROM x AS hi CROSS JOIN x AS lo \
                 WHERE hi.n * 256 + lo.n >= 128 AND hi.n NOT BETWEEN 216 AND 223) \
             SELECT n, DATALENGTH(CAST(NCHAR(n) COLLATE {collation} AS varchar(4))) FROM c \
             WHERE CAST(CAST(CAST(NCHAR(n) COLLATE {collation} AS varchar(4)) AS nvarchar(2)) AS varbinary(4)) \
                 = CAST(NCHAR(n) AS varbinary(4)) \
             ORDER BY n"
        );
        let rows = read(&s, &mut rx, 100 + i as u64, &[&kept]).await;
        let server: BTreeMap<u32, usize> = rows
            .iter()
            .map(|r| (cell(r, 0).parse().expect("a number"), cell(r, 1).parse().expect("a length")))
            .collect();
        let mut wrong = Vec::new();
        for c in (0x80..=0xFFFF_u32).filter_map(char::from_u32) {
            let (ours, theirs) = (taken(page, collation, &c.to_string()), server.get(&u32::from(c)).copied());
            if ours != theirs && !(ours.is_none() && left.contains(&c)) {
                wrong.push(format!("U+{:04X}: {ours:?} bytes here, {theirs:?} there", u32::from(c)));
            }
        }
        assert!(wrong.is_empty(), "{page}: {} taken otherwise: {wrong:#?}", wrong.len());
        // Beyond the plane: changed by the server, refused here.
        for c in ['\u{1f600}', '\u{20000}', '\u{10ffff}'] {
            let sql = format!(
                "SELECT CASE WHEN CAST(CAST(CAST(N'{c}' COLLATE {collation} AS varchar(8)) AS nvarchar(4)) \
                 AS varbinary(8)) = CAST(N'{c}' AS varbinary(8)) THEN 1 ELSE 0 END"
            );
            let rows = read(&s, &mut rx, 200 + i as u64, &[&sql]).await;
            assert_eq!(cell(&rows[0], 0), "0", "{page}: the server keeps {c:?}");
            assert_eq!(taken(page, collation, &c.to_string()), None, "{page}: {c:?}");
        }
    }
}

/// Values made of ASCII, bytes from 0x80 up and pairs, one after the other (none holds 0x3F, so
/// a `?` is always the server's mark of bytes it does not read): each reads as the server reads
/// it, which proves where a pair starts and that a byte after a pair is read alone. The text
/// the app takes each in is the server's too.
#[tokio::test]
async fn mixed_values_read_and_are_taken_as_the_server_reads_them() {
    let test = "mixed_values_read_and_are_taken_as_the_server_reads_them";
    let Some(url) = url(test) else { return };
    let (s, mut rx) = open(&url).await;
    // A fixed sequence of pseudo-random numbers (a linear congruential generator).
    let mut seed = 0x2545_f491_u64;
    let mut random = move |below: u32| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((seed >> 33) % u64::from(below)) as u8
    };
    for (i, (page, collation)) in PAGES.into_iter().enumerate() {
        let mut values: BTreeSet<Vec<u8>> = BTreeSet::new();
        let fixed: &[&[u8]] = match page {
            936 => &[&[0x61, 0xD6, 0xD0, 0x80, 0xA2, 0xE3, 0x62], &[0xD6, 0xD0, 0xD6], &[0x80, 0x80, 0xFF, 0xD6, 0xD0]],
            950 => &[&[0xA4, 0xA4, 0x8E, 0x69, 0x41, 0xF9, 0xFE], &[0xA4, 0xA4, 0xA3, 0xC0], &[0x41, 0xA4]],
            _ => &[&[0x80, 0x41, 0xAB, 0xFF, 0x01, 0x7F], &[0x9D, 0x9B, 0x9F, 0x41]],
        };
        values.extend(fixed.iter().map(|v| v.to_vec()));
        while values.len() < 600 {
            let mut v = Vec::new();
            for _ in 0..=random(8) {
                match random(3) {
                    0 => v.push([0x20 + random(0x1F), 0x40 + random(0x3F)][usize::from(random(2))]),
                    1 => v.push(0x80 + random(0x80)),
                    _ => v.extend([0x81 + random(0x7E), 0x40 + random(0xBF)]),
                }
            }
            values.insert(v);
        }
        let rows: Vec<String> = values.iter().enumerate().map(|(k, v)| format!("({k}, 0x{})", bytes_hex(v))).collect();
        let insert = format!("INSERT INTO #zz_cp (k, b) VALUES {}", rows.join(", "));
        let read = server_reads(&s, &mut rx, 300 + 2 * i as u64, collation, &insert).await;
        assert_eq!(read.len(), values.len(), "{page}");
        let mut wrong = Vec::new();
        for (bytes, server) in &read {
            let ours = mssql_decode(page, bytes);
            if ours != *server {
                wrong.push(format!("0x{}: {ours:?} here, {server:?} there", bytes_hex(bytes)));
            }
            // What reads is taken back, in no more bytes than the server holds.
            if let Some(text) = &ours {
                let n = taken(page, collation, text);
                assert!(n.is_some_and(|n| n <= bytes.len()), "{page}: {text:?} taken in {n:?} bytes");
            }
        }
        assert!(wrong.is_empty(), "{page}: {} read otherwise: {wrong:#?}", wrong.len());
    }
}
