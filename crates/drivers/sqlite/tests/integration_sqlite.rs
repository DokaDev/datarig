//! The driver on real files: each test makes its own in a scratch folder (`common`), so the
//! suite needs no server and runs on every OS.

mod common;

use common::*;
use datarig_core::driver::{DbCommand, DbError, DbEvent, Driver, Outcome, PingError, SessionRole, SessionStatement};
use datarig_core::engine::{EngineFacts, EngineId, Fact, Topology};
use datarig_core::profile::file::Refused as PathRefused;
use datarig_driver_sqlite::SqliteDriver;
use std::time::Duration;

const TABLE: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, score REAL);
     INSERT INTO t(name, score) VALUES ('a', 1.5), ('b', NULL);";

/// A table of `n` rows, `n` from 1.
fn numbers(n: u32) -> String {
    format!(
        "CREATE TABLE n(i INTEGER);
         WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {n}) INSERT INTO n SELECT i FROM c;"
    )
}

/// A statement that runs until it is stopped, holding the file's shared lock as it reads `t`.
const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c, t";

#[tokio::test]
async fn a_session_says_what_the_library_is_then_connects() {
    let dir = Scratch::new("facts");
    let cfg = profile(&dir.db("f.db", TABLE));
    let (_session, mut rx) = connect(&cfg, SessionRole::Query, options(100));
    let DbEvent::Server(facts) = next(&mut rx).await else { panic!("the server's facts first") };
    assert_eq!(facts.engine(), EngineId::Sqlite);
    assert!(matches!(facts.detail, EngineFacts::Sqlite(_)));
    assert_eq!(facts.topology, Fact::Known(Topology::InProcess));
    let Fact::Known(v) = facts.version else { panic!("{:?}", facts.version) };
    assert_eq!(facts.version_text.as_deref(), Some(rusqlite::version()));
    assert!(v.major == 3, "{v:?}");
    assert!(matches!(next(&mut rx).await, DbEvent::Encryption(_)));
    assert!(matches!(next(&mut rx).await, DbEvent::Connected));
}

#[tokio::test]
async fn a_run_reports_each_statement_and_answers_with_the_last() {
    let dir = Scratch::new("run");
    let cfg = profile(&dir.db("f.db", TABLE));
    let (session, mut rx) = query(&cfg, options(100)).await;
    execute(
        &session,
        1,
        &[
            "CREATE TABLE u(x)",
            "INSERT INTO u VALUES (1), (2)",
            "SELECT x FROM u",
            "SELECT id, name, score FROM t ORDER BY id",
        ],
    );
    let events = answer(&mut rx, 1).await;
    let mut said = Vec::new();
    for ev in &events {
        match ev {
            DbEvent::Started { index, .. } => said.push(format!("start {index}")),
            DbEvent::Finished { index, outcome: Outcome::Command(c), .. } => said.push(format!("end {index} {c}")),
            DbEvent::Finished { index, outcome: Outcome::Affected(n), .. } => {
                said.push(format!("end {index} {n} rows"))
            }
            DbEvent::StepRows { index, rows, more, .. } => said.push(format!("rows {index} {} {more}", rows.len())),
            DbEvent::Page { columns, rows, more, .. } => {
                let columns = columns.as_ref().unwrap();
                let names: Vec<_> = columns.iter().map(|c| format!("{}:{}", c.name, c.type_name)).collect();
                said.push(format!("page {} {rows:?} {more}", names.join(",")));
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(
        said,
        [
            "start 0",
            "end 0 CREATE",
            "start 1",
            "end 1 2 rows",
            "start 2",
            "rows 2 2 false",
            "end 2 SELECT",
            "start 3",
            r#"page id:INTEGER,name:TEXT,score:REAL [[Some("1"), Some("a"), Some("1.5")], [Some("2"), Some("b"), None]] false"#,
        ]
    );
    execute(&session, 2, &["UPDATE t SET score = 2 WHERE score IS NULL"]);
    assert!(matches!(answer(&mut rx, 2).await.as_slice(), [DbEvent::Done { outcome: Outcome::Affected(1), .. }]));
    // A failed statement stops the run with the library's message.
    execute(&session, 3, &["SELECT 1", "SELECT * FROM missing", "SELECT 2"]);
    let events = answer(&mut rx, 3).await;
    let Some(DbEvent::Failed { error: DbError::Server(m), cancelled: false, .. }) = events.last() else {
        panic!("{events:?}")
    };
    assert_eq!(m.to_string(), "no such table: missing");
}

#[tokio::test]
async fn a_result_comes_page_by_page_and_stops_at_its_cap() {
    let dir = Scratch::new("pages");
    let cfg = profile(&dir.db("f.db", &numbers(25)));
    let (session, mut rx) = query(&cfg, options(10)).await;
    execute(&session, 1, &["SELECT i FROM n ORDER BY i"]);
    let first = |rows: &[Vec<Option<String>>]| rows.first().and_then(|r| r[0].clone());
    let mut pages = Vec::new();
    let DbEvent::Page { columns: Some(_), rows, more: true, .. } = next(&mut rx).await else { panic!() };
    pages.push((rows.len(), first(&rows), true));
    loop {
        session.send(DbCommand::FetchMore { id: 1 });
        let DbEvent::Page { columns: None, rows, more, .. } = next(&mut rx).await else { panic!() };
        pages.push((rows.len(), first(&rows), more));
        if !more {
            break;
        }
    }
    let one = |n: &str| Some(n.to_string());
    assert_eq!(pages, [(10, one("1"), true), (10, one("11"), true), (5, one("21"), false)]);

    // A cap of 15: the second page ends the result.
    execute_max(&session, 2, &["SELECT i FROM n ORDER BY i"], Some(15));
    let DbEvent::Page { rows, more: true, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows.len(), 10);
    session.send(DbCommand::FetchMore { id: 2 });
    let DbEvent::Page { rows, more: false, .. } = next(&mut rx).await else { panic!() };
    assert_eq!((rows.len(), first(&rows)), (5, one("11")));
    // A cap that fits in the page: one page, and no row past it read.
    execute_max(&session, 3, &["SELECT i FROM n ORDER BY i"], Some(10));
    let DbEvent::Page { rows, more: false, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows.len(), 10);
    // Nothing is held now: a fetch gets an empty last page.
    session.send(DbCommand::FetchMore { id: 3 });
    assert!(matches!(next(&mut rx).await, DbEvent::Page { id: 3, rows, more: false, .. } if rows.is_empty()));
}

#[tokio::test]
async fn a_held_result_ends_when_another_command_comes() {
    let dir = Scratch::new("held");
    let path = dir.db("f.db", &numbers(25));
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(10)).await;
    execute(&session, 1, &["SELECT i FROM n"]);
    assert!(matches!(next(&mut rx).await, DbEvent::Page { more: true, .. }));
    execute(&session, 2, &["SELECT 1"]);
    assert!(matches!(next(&mut rx).await, DbEvent::Page { id: 2, more: false, .. }));
    // The statement ended, and with it the file's lock: another connection writes at once.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute("INSERT INTO n VALUES (0)", []).expect("not locked");
}

#[tokio::test]
async fn values_are_shown_by_their_storage_class_never_lossily() {
    let dir = Scratch::new("values");
    let cfg = profile(&dir.db("f.db", TABLE));
    let (session, mut rx) = query(&cfg, options(100)).await;
    execute(&session, 1, &["SELECT CAST(X'61FF' AS TEXT), X'00AB', 0.1, 1.0, 1e300, 9223372036854775807, NULL, 'é'"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    let cells: Vec<_> = rows[0].iter().map(|c| c.as_deref()).collect();
    assert_eq!(
        cells,
        [
            Some("0x61FF"),
            Some("0x00AB"),
            Some("0.1"),
            Some("1.0"),
            Some("1e300"),
            Some("9223372036854775807"),
            None,
            Some("é")
        ]
    );
}

/// Text that holds a NUL, in a file whose text is UTF-16: the copy as SQL of the row, run back
/// on the file, writes the text itself, byte for byte, never its UTF-8 bytes read as UTF-16.
#[tokio::test]
async fn copy_as_sql_writes_text_with_a_nul_whole_in_a_utf16_file() {
    use datarig_core::export::{Column, Kind, Target, sql_insert};
    use datarig_core::sql::dialect::Dialect;
    let dir = Scratch::new("copy-utf16");
    let path = dir.db(
        "f.db",
        "PRAGMA encoding = 'UTF-16le';
         CREATE TABLE n(body TEXT, k INTEGER); CREATE TABLE copy(body TEXT, k INTEGER);
         INSERT INTO n VALUES ('a' || char(0) || 'b', 1);",
    );
    let hex = |table: &str| {
        let sql = format!("SELECT hex(CAST(body AS BLOB)) FROM {table}");
        rusqlite::Connection::open(&path).unwrap().query_row(&sql, [], |r| r.get::<_, String>(0)).unwrap()
    };
    assert_eq!(hex("n"), "610000006200", "a, NUL, b in UTF-16LE");
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    execute(&session, 1, &["SELECT * FROM n"]);
    let DbEvent::Page { columns: Some(columns), rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("a\0b"));
    let cols: Vec<Column> = columns.iter().map(|c| Column { name: &c.name, kind: Kind::of_column(c) }).collect();
    let row: Vec<Option<&str>> = rows[0].iter().map(|v| v.as_deref()).collect();
    let target = Target::Table { schema: "main", name: "copy", columns: vec!["body", "k"], overriding: false };
    let insert = sql_insert(Dialect::Sqlite, &target, &cols, &[row]);
    execute(&session, 2, &[&insert]);
    let events = answer(&mut rx, 2).await;
    assert!(!matches!(events.last(), Some(DbEvent::Failed { .. })), "{insert}: {events:?}");
    assert_eq!(hex("copy"), "610000006200", "{insert}");
}

/// Every value of `sql`'s rows on the file at `path`, each with its storage class and exact value
/// (`ValueRef`: an integer, a real to the last bit, text or a blob as its bytes), a row a line.
fn held(path: &std::path::Path, sql: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut stmt = conn.prepare(sql).unwrap();
    let width = stmt.column_count();
    stmt.query_map([], |r| {
        Ok((0..width).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join(" | "))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// A table that is not `STRICT` holds a value of any kind, and a cell carries its text only:
/// right before each page the driver says the storage class of each value its shown form does
/// not say (`DbEvent::Classes`): text spelling a blob, a number or an infinity, and text that is
/// not UTF-8. Written by those classes (`SqlCells::class_literal`), every value is the literal of
/// what it holds; run back on the file, the rows hold the same kinds and values as the table, to
/// the last bit. Text that is not UTF-8 is refused. Read again for an export, each batch says the
/// same classes (`ExportBatch::Classes`).
#[tokio::test]
async fn each_value_is_written_as_the_class_the_driver_says() {
    use datarig_core::driver::StorageClass::{Text, TextNotUtf8};
    use datarig_core::driver::{ExportBatch, ExportGuard, ReadIn, StorageClasses};
    use datarig_core::export::{Column, Kind, SqlColumn, Target, sql_cells, sql_insert};
    use datarig_core::results::Classes;
    use datarig_core::sql::dialect::Dialect;
    let d = Dialect::Sqlite;
    let dir = Scratch::new("copy-kinds");
    let path = dir.db(
        "f.db",
        "CREATE TABLE k(id INTEGER PRIMARY KEY, b BLOB, r REAL, n, t TEXT);
         CREATE TABLE back(id INTEGER PRIMARY KEY, b BLOB, r REAL, n, t TEXT);
         INSERT INTO k VALUES
           (1, X'ABCD', 9e999, 1, 'x'),
           (2, '0xABCD', 'Inf', '1', '0xAB'),
           (3, X'0001', -9e999, 1.5, 'Inf'),
           (4, 'abc', 2.5, 'abc', '7'),
           (5, NULL, 'NaN', X'01', NULL),
           (6, CAST(X'61FF' AS TEXT), 0.1, 1e300, '-Inf');",
    );
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    let select = "SELECT * FROM k ORDER BY id";
    execute(&session, 1, &[select]);
    let DbEvent::Classes { id: 1, classes } = next_any(&mut rx).await else { panic!("the classes come first") };
    let DbEvent::Page { columns: Some(columns), rows, .. } = next_any(&mut rx).await else { panic!("then the page") };
    let unsaid = vec![(1, 1, Text), (1, 2, Text), (1, 3, Text), (1, 4, Text), (2, 4, Text), (3, 4, Text)];
    let unsaid = [unsaid, vec![(5, 1, TextNotUtf8), (5, 4, Text)]].concat();
    assert_eq!(classes, StorageClasses(unsaid));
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
    let cells = sql_cells(d, &sql, &ReadIn::Unknown, None).expect("judged per value");
    // Each value as the literal of its class, or why not.
    let literals =
        |rows: &[Vec<Option<String>>], classes: &StorageClasses| -> Vec<Vec<Result<Option<String>, String>>> {
            let held = Classes::new(classes);
            let literal = |r: usize, c: usize, v: &str| cells.class_literal(d, c, v, held.of(r, c, v));
            (rows.iter().enumerate())
                .map(|(r, row)| {
                    (row.iter().enumerate())
                        .map(|(c, v)| match v.as_deref().map(|v| literal(r, c, v)) {
                            None => Ok(None),
                            Some(Ok(l)) => Ok(Some(l)),
                            Some(Err(refused)) => Err(format!("refused {} {:?}", refused.column, refused.why)),
                        })
                        .collect()
                })
                .collect()
        };
    let shown = |rows: &[Vec<Result<Option<String>, String>>]| -> Vec<String> {
        let one = |v: &Result<Option<String>, String>| match v {
            Ok(l) => l.clone().unwrap_or_else(|| "NULL".to_string()),
            Err(why) => why.clone(),
        };
        rows.iter().map(|r| r.iter().map(one).collect::<Vec<_>>().join(" | ")).collect()
    };
    let written = literals(&rows, &classes);
    assert_eq!(
        shown(&written),
        [
            // A blob, a float's infinity, an integer, text.
            "1 | X'ABCD' | 9e999 | 1 | 'x'",
            // Text spelling each of them.
            "2 | '0xABCD' | 'Inf' | '1' | '0xAB'",
            "3 | X'0001' | -9e999 | 1.5 | 'Inf'",
            "4 | 'abc' | 2.5 | 'abc' | '7'",
            "5 | NULL | 'NaN' | X'01' | NULL",
            // Text that is not UTF-8 (shown as its bytes): no literal holds it.
            "6 | refused b ShownAlike | 0.1 | 1e300 | '-Inf'",
        ]
    );
    // Run back on the file, the rows written whole: the same kinds and values, bit for bit.
    let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    let cols: Vec<Column> = names.iter().map(|name| Column { name, kind: Kind::Literal }).collect();
    let whole: Vec<Vec<Option<&str>>> =
        written[..5].iter().map(|r| r.iter().map(|v| v.as_ref().unwrap().as_deref()).collect()).collect();
    let back = Target::Table { schema: "main", name: "back", columns: names.clone(), overriding: false };
    let insert = sql_insert(d, &back, &cols, &whole);
    execute(&session, 2, &insert.lines().collect::<Vec<_>>());
    let events = answer(&mut rx, 2).await;
    assert!(!matches!(events.last(), Some(DbEvent::Failed { .. })), "{insert}: {events:?}");
    assert_eq!(held(&path, "SELECT * FROM back ORDER BY id"), held(&path, "SELECT * FROM k WHERE id < 6 ORDER BY id"));
    // Read again for an export: the classes come with each batch, before its rows.
    let (sink, mut batches) = tokio::sync::mpsc::channel(4);
    let sql = select.to_string();
    session.send(DbCommand::Export { id: 3, sql, guard: ExportGuard::Confirmed, sink, batch: 4 });
    let mut got: Vec<(Vec<Vec<Option<String>>>, StorageClasses)> = Vec::new();
    let mut said = None;
    while let Some(b) = batches.recv().await {
        match b {
            ExportBatch::Columns(_) => {}
            ExportBatch::Classes(c) => said = Some(c),
            ExportBatch::Rows(r) => got.push((r, said.take().expect("the classes before the rows"))),
        }
    }
    let exported: Vec<String> = got.iter().flat_map(|(r, c)| shown(&literals(r, c))).collect();
    assert_eq!(exported, shown(&written), "in batches of 4 rows");
    let DbEvent::Exported { id: 3, result: Ok(_), .. } = next(&mut rx).await else { panic!("the export's answer") };
}

/// Every page and every statement's rows of a run are said with their values' classes right
/// before them: the first page, the next ones a held result reads, a statement before the last.
#[tokio::test]
async fn every_page_comes_with_its_classes() {
    use datarig_core::driver::StorageClass::Text;
    use datarig_core::driver::StorageClasses;
    let dir = Scratch::new("classes-pages");
    let path = dir.db(
        "f.db",
        "CREATE TABLE p(id INTEGER PRIMARY KEY, v);
         INSERT INTO p VALUES (1, 1), (2, '2'), (3, X'03'), (4, '0x04'), (5, 5.0);",
    );
    let (session, mut rx) = query(&profile(&path), options(2)).await;
    execute(&session, 1, &["SELECT v FROM p ORDER BY id", "SELECT v FROM p ORDER BY id"]);
    let mut got = Vec::new();
    loop {
        match next_any(&mut rx).await {
            DbEvent::Classes { classes, .. } => got.push(format!("classes {:?}", classes.0)),
            DbEvent::StepRows { rows, .. } => got.push(format!("step rows {}", rows.len())),
            DbEvent::Page { rows, more, .. } => {
                got.push(format!("page {}", rows.len()));
                if !more {
                    break;
                }
                session.send(DbCommand::FetchMore { id: 1 });
            }
            _ => {}
        }
    }
    let text = |row: usize| format!("classes {:?}", [(row, 0, Text)]);
    assert_eq!(
        got,
        [
            // The first statement's rows, page by page: `'2'` and `'0x04'` are text.
            text(1),
            "step rows 2".to_string(),
            text(1),
            "step rows 2".to_string(),
            format!("classes {:?}", StorageClasses::default().0),
            "step rows 1".to_string(),
            // The last one's: its first page, then the pages it reads on.
            text(1),
            "page 2".to_string(),
            text(1),
            "page 2".to_string(),
            format!("classes {:?}", StorageClasses::default().0),
            "page 1".to_string(),
        ]
    );
}

#[tokio::test]
async fn transactions_are_tracked_from_the_library() {
    let dir = Scratch::new("tx");
    let cfg = profile(&dir.db("f.db", TABLE));
    let (session, mut rx) = query(&cfg, options(100)).await;
    execute(&session, 1, &["BEGIN"]);
    let events = answer(&mut rx, 1).await;
    assert!(
        matches!(events.as_slice(), [DbEvent::Block(true), DbEvent::TxOpen(true), DbEvent::Done { .. }]),
        "{events:?}"
    );
    execute(&session, 2, &["INSERT INTO t(name) VALUES ('c')", "COMMIT"]);
    let events = answer(&mut rx, 2).await;
    assert!(
        matches!(events.as_slice(), [.., DbEvent::Block(false), DbEvent::TxOpen(false), DbEvent::Done { .. }]),
        "{events:?}"
    );
    // Manual commit is not offered: nothing runs.
    session.send(DbCommand::Execute {
        id: 3,
        statements: vec!["DELETE FROM t".into()],
        paging: Default::default(),
        tx: datarig_core::driver::TxRule::Manual { steps: vec![], idle_timeout: None },
        max_rows: None,
    });
    assert!(matches!(next(&mut rx).await, DbEvent::Failed { id: 3, error: DbError::NotSupported, .. }));
    execute(&session, 4, &["SELECT count(*) FROM t"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("3"));
}

#[tokio::test]
async fn a_read_only_session_refuses_writes_and_transactions() {
    let dir = Scratch::new("ro");
    let path = dir.db("f.db", TABLE);
    let before = bytes(&path);
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(100).read_only(true)).await;
    for (id, sql) in [
        (1, "INSERT INTO t(name) VALUES ('x')"),
        (2, "PRAGMA user_version = 7"),
        (3, "PRAGMA query_only = 0"),
        (4, "CREATE TABLE z(a)"),
    ] {
        execute(&session, id, &[sql]);
        let events = answer(&mut rx, id).await;
        assert!(matches!(events.as_slice(), [DbEvent::Failed { error: DbError::Server(_), .. }]), "{sql}: {events:?}");
    }
    // A transaction would hold the file's lock: refused before it is sent.
    for (id, sql) in [(5, "BEGIN"), (6, "/* x */ savepoint s")] {
        execute(&session, id, &[sql]);
        assert!(matches!(next(&mut rx).await, DbEvent::Failed { error: DbError::ReadWriteRefused, .. }), "{sql}");
    }
    execute(&session, 7, &["SELECT count(*) FROM t"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("2"));
    drop(session);
    assert_eq!(bytes(&path), before, "the file's bytes did not change");
}

#[tokio::test]
async fn a_metadata_session_opens_read_only_and_runs_no_statement() {
    let dir = Scratch::new("meta");
    let path = dir.db("f.db", TABLE);
    let cfg = profile(&path);
    let (session, mut rx) =
        connect(&cfg, SessionRole::Meta, datarig_core::driver::ConnectOptions::new(100, SessionRole::Meta, "it"));
    connected(&mut rx).await;
    assert!(matches!(next(&mut rx).await, DbEvent::Schemas(Ok(_))));
    assert!(matches!(next(&mut rx).await, DbEvent::Catalog(Ok(_))));
    assert!(matches!(next(&mut rx).await, DbEvent::Keys(Ok(_))));
    // It never runs statements.
    execute(&session, 1, &["DELETE FROM t"]);
    assert!(matches!(next(&mut rx).await, DbEvent::Failed { id: 1, error: DbError::NotSupported, .. }));
}

#[tokio::test]
async fn startup_sql_runs_when_allowed_and_fails_the_connect_otherwise() {
    let dir = Scratch::new("startup");
    let path = dir.db("f.db", TABLE);
    let cfg = profile(&path);
    let statement = |sql: &str| SessionStatement { sql: sql.into(), per_transaction: None, identity: false };
    let (session, mut rx) = query(&cfg, options(100).session_sql(vec![statement("PRAGMA foreign_keys = OFF")])).await;
    execute(&session, 1, &["PRAGMA foreign_keys"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("0"));

    let before = bytes(&path);
    for sql in ["PRAGMA user_version = 3", "DELETE FROM t", "PRAGMA query_only = 0"] {
        let (_s, mut rx) = connect(&cfg, SessionRole::Query, options(100).session_sql(vec![statement(sql)]));
        match next(&mut rx).await {
            DbEvent::ConnectFailed { error: DbError::SessionSql { index: 0, error, .. }, .. } => {
                assert_eq!(*error, DbError::NotSupported, "{sql}");
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
    assert_eq!(bytes(&path), before);
}

#[tokio::test]
async fn a_cancel_stops_its_run_before_it_starts_and_while_it_runs() {
    let dir = Scratch::new("cancel");
    let path = dir.db("f.db", TABLE);
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(100).lock_wait(Some(Duration::from_secs(30)))).await;
    // Another connection holds the file: run 1 waits for it, and run 2 waits behind run 1.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    execute(&session, 1, &["INSERT INTO t(name) VALUES ('w')"]);
    execute(&session, 2, &["DELETE FROM t"]);
    session.cancel();
    other.execute_batch("COMMIT").unwrap();
    assert!(matches!(next(&mut rx).await, DbEvent::Done { id: 1, outcome: Outcome::Affected(1), .. }));
    assert!(matches!(next(&mut rx).await, DbEvent::Failed { id: 2, error: DbError::Cancelled, cancelled: true }));

    execute(&session, 3, &["SELECT 1", ENDLESS]);
    until(&mut rx, |ev| matches!(ev, DbEvent::Started { index: 1, .. })).await;
    session.cancel();
    let events = answer(&mut rx, 3).await;
    assert!(
        matches!(events.last(), Some(DbEvent::Failed { error: DbError::Cancelled, cancelled: true, .. })),
        "{events:?}"
    );
    // The cancel was that run's: the next one runs.
    execute(&session, 4, &["SELECT count(*) FROM t"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("3"));
}

#[tokio::test]
async fn a_dropped_session_stops_its_statement_and_lets_the_file_go() {
    let dir = Scratch::new("dropped");
    let path = dir.db("f.db", TABLE);
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(100)).await;
    execute(&session, 1, &["SELECT 1", ENDLESS]);
    until(&mut rx, |ev| matches!(ev, DbEvent::Started { index: 1, .. })).await;
    drop(session);
    // The endless read held the file's shared lock: a writer gets the file once it stopped.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.busy_timeout(Duration::from_secs(10)).unwrap();
    other.execute("INSERT INTO t(name) VALUES ('after')", []).expect("the file was let go");
}

#[tokio::test]
async fn the_test_connection_opens_the_file_and_never_creates_one() {
    let dir = Scratch::new("ping");
    let cfg = profile(&dir.db("f.db", TABLE));
    let info = SqliteDriver.ping(&cfg, Duration::from_secs(5), None).await.unwrap();
    assert_eq!(info.server_version, rusqlite::version());
    assert_eq!(info.identity.engine, Fact::Known(EngineId::Sqlite));

    let missing = dir.path().join("missing.db");
    let r = SqliteDriver.ping(&profile(&missing), Duration::from_secs(5), None).await;
    let refused = DbError::DatabaseFile { path: missing.to_str().unwrap().into(), refused: PathRefused::NotFound };
    assert_eq!(r.err(), Some(PingError::Failed(refused.clone())));
    let (_s, mut rx) = connect(&profile(&missing), SessionRole::Query, options(100));
    assert!(matches!(next(&mut rx).await, DbEvent::ConnectFailed { error, .. } if error == refused));
    // Also with the profile's info: the test connection info carries the local file's words.
    assert_eq!(info.encryption, datarig_core::tls::Encryption::Local);
    assert!(!missing.exists(), "no file was created");

    let not_a_db = dir.path().join("text.db");
    std::fs::write(&not_a_db, "not a database, just text that is long enough to be read as a header").unwrap();
    let (_s, mut rx) = connect(&profile(&not_a_db), SessionRole::Query, options(100));
    match next(&mut rx).await {
        DbEvent::ConnectFailed { error: DbError::Server(m), .. } => assert_eq!(m.to_string(), "file is not a database"),
        other => panic!("{other:?}"),
    }
}

/// A new, empty file (as the profile form's browser makes one, `fsutil::create_new` with no
/// bytes) is an empty database: Test answers, a read-only session opens it and finds no table,
/// and a read-write one makes a table in it. Connecting still makes no file.
#[tokio::test]
async fn an_empty_file_is_an_empty_database_read_write_and_read_only() {
    let dir = Scratch::new("empty");
    let path = dir.path().join("new.db");
    datarig_core::fsutil::create_new(&path, b"").unwrap();
    assert_eq!(bytes(&path), b"", "0 bytes");
    let cfg = profile(&path);
    let info = SqliteDriver.ping(&cfg, Duration::from_secs(5), None).await.unwrap();
    assert_eq!(info.identity.engine, Fact::Known(EngineId::Sqlite));
    let (ro, mut rx) = query(&cfg, options(100).read_only(true)).await;
    execute(&ro, 1, &["SELECT count(*) FROM sqlite_schema"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!("no page") };
    assert_eq!(rows[0][0].as_deref(), Some("0"), "no table");
    drop(ro);
    assert_eq!(bytes(&path), b"", "read-only: still 0 bytes");
    let (rw, mut rx) = query(&cfg, options(100)).await;
    for (id, sql) in [(2, "CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)"), (3, "INSERT INTO t(name) VALUES ('a')")]
    {
        execute(&rw, id, &[sql]);
        let events = answer(&mut rx, id).await;
        assert!(matches!(events.last(), Some(DbEvent::Done { .. })), "{sql}: {events:?}");
    }
    execute(&rw, 4, &["SELECT name FROM t"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!("no page") };
    assert_eq!(rows[0][0].as_deref(), Some("a"));
    drop(rw);
    assert!(bytes(&path).starts_with(b"SQLite format 3\0"), "a database now");
    // Connecting to a name next to it still makes nothing.
    let missing = dir.path().join("new-2.db");
    assert!(SqliteDriver.ping(&profile(&missing), Duration::from_secs(5), None).await.is_err());
    assert!(!missing.exists(), "no file was created");
}

#[tokio::test]
async fn a_write_that_returns_rows_is_finished_before_it_is_reported() {
    let dir = Scratch::new("returning");
    let path = dir.db("f.db", &numbers(25));
    let cfg = profile(&path);
    let (session, mut rx) = query(&cfg, options(10)).await;
    // Another connection reads in a transaction: the write cannot commit while it does.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN").unwrap();
    other.query_row("SELECT count(*) FROM n", [], |_| Ok(())).unwrap();
    for (id, cap) in [(1, Some(5)), (2, None)] {
        execute_max(&session, id, &["DELETE FROM n RETURNING i"], cap);
        let events = answer(&mut rx, id).await;
        assert!(
            matches!(events.last(), Some(DbEvent::Failed { error: DbError::LockTimeout(_), .. })),
            "cap {cap:?}: {events:?}"
        );
    }
    other.execute_batch("COMMIT").unwrap();
    // Once it can commit, every row it changed comes in one page, the cap's first.
    execute_max(&session, 3, &["DELETE FROM n WHERE i > 3 RETURNING i"], Some(5));
    let DbEvent::Page { rows, more: false, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows.len(), 5);
    execute(&session, 4, &["SELECT count(*) FROM n"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("3"), "the whole write committed");
}

/// The answers of a run, statement by statement: `ok`, or the error that ended it.
async fn outcomes(session: &datarig_core::driver::Session, rx: &mut Events, id: u64, sql: &[&str]) -> Vec<String> {
    execute(session, id, sql);
    let said = |ev: &DbEvent| match ev {
        DbEvent::Finished { .. } | DbEvent::Done { .. } | DbEvent::Page { .. } => Some("ok".to_string()),
        DbEvent::Failed { error, .. } => Some(error.raw().into_owned()),
        _ => None,
    };
    answer(rx, id).await.iter().filter_map(said).collect()
}

type Events = tokio::sync::mpsc::UnboundedReceiver<DbEvent>;

/// `VACUUM` rebuilds the file in place, and applies the page size set before it; no other
/// database can be attached before, after or by it.
#[tokio::test]
async fn vacuum_runs_and_nothing_can_be_attached_around_it() {
    for mode in ["DELETE", "WAL"] {
        let dir = Scratch::new(&format!("vacuum-{mode}"));
        let path =
            dir.db("f.db", &format!("PRAGMA journal_mode = {mode}; {} DELETE FROM n WHERE i > 10;", numbers(20_000)));
        let other = dir.db("other.db", TABLE);
        let copy = dir.path().join("copy.db");
        let (session, mut rx) = query(&profile(&path), options(100)).await;
        let attach = format!("ATTACH '{}' AS o", other.display());
        let expression = format!("ATTACH '{}' || '' AS o", other.display());
        let into = format!("VACUUM INTO '{}'", copy.display());
        let into_main = format!("VACUUM main INTO '{}'", copy.display());
        let pages = async |session: &_, rx: &mut Events, id| {
            execute(session, id, &["PRAGMA page_count"]);
            let DbEvent::Page { rows, .. } = next(rx).await else { panic!() };
            rows[0][0].as_deref().unwrap().parse::<u64>().unwrap()
        };
        let before = pages(&session, &mut rx, 1).await;
        assert_eq!(outcomes(&session, &mut rx, 2, &["VACUUM"]).await, ["ok"], "{mode}");
        let after = pages(&session, &mut rx, 3).await;
        assert!(after < before / 4, "{mode}: {before} pages, then {after}");
        assert_eq!(outcomes(&session, &mut rx, 4, &["VACUUM main"]).await, ["ok"], "{mode}");
        let mut id = 10;
        for refused in [attach.as_str(), &expression, "ATTACH '' AS e", "ATTACH ':memory:' AS m", &into, &into_main] {
            for run in [&[refused][..], &["VACUUM", refused], &[refused, "VACUUM"]] {
                id += 1;
                let said = outcomes(&session, &mut rx, id, run).await;
                let vacuumed = usize::from(run[0] == "VACUUM");
                assert_eq!(said.len(), vacuumed + 1, "{mode} {run:?}: {said:?}");
                assert!(said[vacuumed].contains("authoriz"), "{mode} {run:?}: {said:?}");
            }
        }
        // One that fails leaves the barrier up, too.
        let said = outcomes(&session, &mut rx, 100, &["BEGIN", "VACUUM"]).await;
        assert!(said[1].contains("cannot VACUUM from within a transaction"), "{mode}: {said:?}");
        assert_eq!(outcomes(&session, &mut rx, 101, &["ROLLBACK"]).await, ["ok"]);
        assert!(outcomes(&session, &mut rx, 102, &["ATTACH '' AS e"]).await[0].contains("authoriz"), "{mode}");
        execute(&session, 103, &["SELECT count(*) FROM pragma_database_list"]);
        let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
        assert_eq!(rows[0][0].as_deref(), Some("1"), "{mode}: main alone");
        assert!(!copy.exists());
        if mode == "DELETE" {
            let set = ["PRAGMA page_size = 8192", "VACUUM"];
            assert_eq!(outcomes(&session, &mut rx, 104, &set).await, ["ok", "ok"]);
            execute(&session, 105, &["PRAGMA page_size"]);
            let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
            assert_eq!(rows[0][0].as_deref(), Some("8192"));
        }
        execute(&session, 106, &["SELECT count(*) FROM n"]);
        let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
        assert_eq!(rows[0][0].as_deref(), Some("10"), "{mode}: the rows are there");
    }
}

/// A `VACUUM` stopped by a cancel changes nothing, and the barrier is up again after it.
#[tokio::test]
async fn a_cancelled_vacuum_leaves_the_file_and_the_barrier() {
    let dir = Scratch::new("vacuum-cancel");
    let path = dir.db("f.db", &numbers(3_000_000));
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    execute(&session, 1, &["SELECT 1", "VACUUM"]);
    until(&mut rx, |ev| matches!(ev, DbEvent::Started { index: 1, .. })).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    session.cancel();
    let events = answer(&mut rx, 1).await;
    let last = events.last();
    assert!(matches!(last, Some(DbEvent::Failed { error: DbError::Cancelled, cancelled: true, .. })), "{events:?}");
    assert!(outcomes(&session, &mut rx, 2, &["ATTACH '' AS e"]).await[0].contains("authoriz"));
    execute(&session, 3, &["SELECT count(*) FROM n"]);
    let DbEvent::Page { rows, .. } = next(&mut rx).await else { panic!() };
    assert_eq!(rows[0][0].as_deref(), Some("3000000"));
    assert_eq!(outcomes(&session, &mut rx, 4, &["VACUUM"]).await, ["ok"], "the next one runs");
}

/// A read-only session refuses `VACUUM`, and the file keeps its bytes.
#[tokio::test]
async fn a_read_only_session_refuses_vacuum() {
    let dir = Scratch::new("vacuum-ro");
    let path = dir.db("f.db", TABLE);
    let before = bytes(&path);
    let (session, mut rx) = query(&profile(&path), options(100).read_only(true)).await;
    for (id, sql) in [(1, "VACUUM"), (2, "VACUUM main")] {
        let said = outcomes(&session, &mut rx, id, &[sql]).await;
        assert!(said.len() == 1 && said[0] != "ok", "{sql}: {said:?}");
    }
    drop(session);
    assert_eq!(bytes(&path), before);
}

/// What `SqliteTx` refuses in a transaction does fail there, or changes nothing without a word,
/// in both kinds of journal; the settings and the checkpoint work outside one.
#[tokio::test]
async fn what_the_rules_keep_out_of_a_transaction_does_not_work_there() {
    for mode in ["DELETE", "WAL"] {
        let dir = Scratch::new("notx");
        let cfg = profile(&dir.db("f.db", &format!("PRAGMA journal_mode = {mode}; {TABLE}")));
        let (session, mut rx) = query(&cfg, options(100)).await;
        let other = if mode == "WAL" { "DELETE" } else { "WAL" };
        let journal = format!("PRAGMA journal_mode = {other}");
        let mut id = 0;
        for (sql, ask) in [
            ("VACUUM", ""),
            ("PRAGMA wal_checkpoint", ""),
            ("PRAGMA foreign_keys = OFF", "PRAGMA foreign_keys"),
            ("PRAGMA synchronous = OFF", "PRAGMA synchronous"),
            (journal.as_str(), "PRAGMA journal_mode"),
        ] {
            let mut run = async |sql: &str| {
                id += 1;
                execute(&session, id, &[sql]);
                match answer(&mut rx, id).await.pop() {
                    Some(DbEvent::Page { rows, .. }) => Ok(rows.first().and_then(|r| r[0].clone())),
                    Some(DbEvent::Done { .. }) => Ok(None),
                    Some(DbEvent::Failed { error, .. }) => Err(error),
                    other => panic!("{sql}: {other:?}"),
                }
            };
            let before = if ask.is_empty() { Ok(None) } else { run(ask).await };
            run("BEGIN IMMEDIATE").await.unwrap();
            run("UPDATE t SET score = 3 WHERE id = 1").await.unwrap();
            let ran = run(sql).await;
            let ignored = !ask.is_empty() && run(ask).await.unwrap() == *before.as_ref().unwrap();
            assert!(ran.is_err() || ignored, "{mode}: {sql} works in a transaction: {ran:?}");
            run("ROLLBACK").await.unwrap();
            run(sql).await.unwrap();
            if !ask.is_empty() {
                assert_ne!(run(ask).await.unwrap(), before.unwrap(), "{mode}: {sql} does nothing outside one either");
            }
        }
    }
}
