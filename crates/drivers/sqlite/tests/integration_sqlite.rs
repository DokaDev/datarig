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

/// A table that is not `STRICT` holds a value of any kind, and a cell carries its text only: a
/// blob and text spelling it are both shown `0x…`, a float's infinity and the text `Inf` both
/// `Inf`, and in a column without a type the integer `1` and the text `'1'` both `1`. A copy as
/// SQL (`export::sql_cells`, then each value in its column's kind) never writes such a value as
/// another kind: it refuses it at its row and column. What it writes, run back on the file, holds
/// the same kinds and values as the table.
#[tokio::test]
async fn copy_as_sql_never_writes_a_value_as_another_kind() {
    use datarig_core::driver::ReadIn;
    use datarig_core::export::{Column, Kind, SqlColumn, Target, sql_cells, sql_insert, sql_value};
    use datarig_core::sql::dialect::Dialect;
    let d = Dialect::Sqlite;
    let dir = Scratch::new("copy-kinds");
    let path = dir.db(
        "f.db",
        "CREATE TABLE k(id INTEGER PRIMARY KEY, b BLOB, r REAL, n, f boolean);
         CREATE TABLE back(id INTEGER PRIMARY KEY, b BLOB, r REAL, n, f boolean);
         CREATE TABLE flags(id INTEGER PRIMARY KEY, f boolean);
         INSERT INTO k VALUES
           (1, X'ABCD', 9e999, 1, 1),
           (2, '0xABCD', 'Inf', '1', 'true'),
           (3, CAST(X'61FF' AS TEXT), -9e999, 1.5, 0),
           (4, NULL, '-Inf', '1.5', 'false'),
           (5, 'abc', 'NaN', 'abc', NULL),
           (6, NULL, 2.5, NULL, 'yes');",
    );
    let (session, mut rx) = query(&profile(&path), options(100)).await;
    execute(&session, 1, &["SELECT * FROM k ORDER BY id"]);
    let DbEvent::Page { columns: Some(columns), rows, .. } = next(&mut rx).await else { panic!() };
    let line = |r: Vec<String>| r.join(" | ");
    let shown: Vec<String> =
        rows.iter().map(|r| line(r.iter().map(|v| v.as_deref().unwrap_or("NULL").to_string()).collect())).collect();
    assert_eq!(
        shown,
        [
            "1 | 0xABCD | Inf | 1 | 1",
            "2 | 0xABCD | Inf | 1 | true",
            "3 | 0x61FF | -Inf | 1.5 | 0",
            "4 | NULL | -Inf | 1.5 | false",
            "5 | abc | NaN | abc | NULL",
            "6 | NULL | 2.5 | NULL | yes",
        ]
    );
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
    let kinds: Vec<Kind> = columns.iter().map(Kind::of_column).collect();
    let written: Vec<String> = rows
        .iter()
        .map(|r| {
            line(
                r.iter()
                    .enumerate()
                    .map(|(i, v)| match v.as_deref().map(|v| cells.cell(i, v)) {
                        None => sql_value(d, kinds[i], None),
                        Some(Ok(taken)) => sql_value(d, kinds[i], Some(&taken)),
                        Some(Err(refused)) => format!("refused {} {:?}", refused.column, refused.why),
                    })
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        written,
        [
            // A blob, a float's infinity, the integer 1; the integer 1 of a numeric affinity.
            "1 | refused b ShownAlike | refused r ShownAlike | refused n ShownAlike | '1'",
            // Text spelling each of them; the text 'true' (`true` is the integer 1).
            "2 | refused b ShownAlike | refused r ShownAlike | refused n ShownAlike | 'true'",
            // Text that is not UTF-8 (shown as its bytes), minus infinity, a float.
            "3 | refused b ShownAlike | refused r ShownAlike | refused n ShownAlike | '0'",
            "4 | NULL | refused r ShownAlike | refused n ShownAlike | 'false'",
            // Text no other kind is shown as.
            "5 | 'abc' | 'NaN' | 'abc' | NULL",
            "6 | NULL | 2.5 | NULL | 'yes'",
        ]
    );
    // Run back on the file: the rows written whole, and every row's `f`.
    let cols: Vec<Column> = columns.iter().zip(&kinds).map(|(c, k)| Column { name: &c.name, kind: *k }).collect();
    let whole: Vec<Vec<Option<&str>>> = rows[4..].iter().map(|r| r.iter().map(|v| v.as_deref()).collect()).collect();
    let back =
        Target::Table { schema: "main", name: "back", columns: vec!["id", "b", "r", "n", "f"], overriding: false };
    let flags = Target::Table { schema: "main", name: "flags", columns: vec!["id", "f"], overriding: false };
    let f: Vec<Vec<Option<&str>>> = rows.iter().map(|r| vec![r[0].as_deref(), r[4].as_deref()]).collect();
    for (n, insert) in
        [sql_insert(d, &back, &cols, &whole), sql_insert(d, &flags, &[cols[0], cols[4]], &f)].iter().enumerate()
    {
        let id = 2 + n as u64;
        // One statement a row, each run on its own.
        execute(&session, id, &insert.lines().collect::<Vec<_>>());
        let events = answer(&mut rx, id).await;
        assert!(!matches!(events.last(), Some(DbEvent::Failed { .. })), "{insert}: {events:?}");
    }
    let held = |sql: &str| -> Vec<String> {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
    };
    let all = "typeof(b) || quote(b) || typeof(r) || quote(r) || typeof(n) || quote(n) || typeof(f) || quote(f)";
    assert_eq!(
        held(&format!("SELECT {all} FROM back ORDER BY id")),
        held(&format!("SELECT {all} FROM k WHERE id >= 5 ORDER BY id"))
    );
    let f = "typeof(f) || quote(f)";
    assert_eq!(held(&format!("SELECT {f} FROM flags ORDER BY id")), held(&format!("SELECT {f} FROM k ORDER BY id")));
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
