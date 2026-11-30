//! The core's reading of SQLite text against the bundled library itself: where the splitter cuts
//! a text is where the library does, and what the classifier lets a read-only profile run leaves
//! a file's bytes as they were when the library runs it on a read-write connection.

use datarig_core::sql::dialect::{Dialect, Language};
use datarig_core::sql::risk::{Classifier, ReadOnlyContext};
use datarig_core::sql::split::split_in;
use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::{Batch, Connection};
use std::fs;
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-sqlite-diff-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Statements that are each one statement, as the core's lexer tests read them
/// (`crates/core/src/sql/lexer/sqlite/tests.rs`), on tables the library can prepare them for.
const CASES: &[&str] = &[
    "SELECT 1",
    "SELECT 'a;b', \"c;d\", `e;f`, [g;h], X'00ff' FROM t",
    "SELECT 'it''s' -- ; c\n, 2",
    "SELECT ?1, :a, @b, $c, $d::e(f;g)",
    "SELECT 1 /* ; */ + 2",
    "SELECT a->>'$.b' FROM t WHERE a != b",
    "CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO u VALUES (1); END",
    "CREATE TEMP TRIGGER tr AFTER INSERT ON t WHEN new.a > 0 BEGIN SELECT RAISE(ABORT, 'x;y'); DELETE FROM u; END",
    "PRAGMA table_info(\"t\")",
    "WITH RECURSIVE c(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM c WHERE n < 5) SELECT n FROM c",
    "SELECT 0x1F, .5, 1e-3, 1_000",
    "SELECT abc$def, \u{00e9}t\u{00e9} FROM t",
    "EXPLAIN CREATE TRIGGER tr2 AFTER DELETE ON t BEGIN SELECT CASE WHEN 1 THEN 2 END; END",
];

/// The tables the cases read.
const SCHEMA: &str =
    "CREATE TABLE t(a, b, \"a;b\", \"c;d\", \"e;f\", \"g;h\", abc$def, \u{00e9}t\u{00e9}); CREATE TABLE u(x);";

/// The statements the library prepares of `src`, one after the other, each as its text with no
/// parameter bound (each parameter written `NULL`).
fn library(conn: &Connection, src: &str) -> Vec<String> {
    let mut batch = Batch::new(conn, src);
    let mut out = Vec::new();
    while let Some(stmt) = batch.next().unwrap_or_else(|e| panic!("{src:?}: {e}")) {
        out.push(stmt.expanded_sql().unwrap_or_else(|| panic!("{src:?}: no text")));
    }
    out
}

/// The statements the core cuts `src` into, each with its parameters written `NULL`, as the
/// library writes a statement with none bound.
fn core(src: &str) -> Vec<String> {
    use datarig_core::sql::lexer::{Tok, lex_in};
    split_in(src, Dialect::Sqlite)
        .iter()
        .map(|s| {
            let body = s.body(src);
            let mut out = String::new();
            let mut at = 0;
            for t in lex_in(body, Dialect::Sqlite).into_iter().filter(|t| t.kind == Tok::Param) {
                out.push_str(&body[at..t.start]);
                out.push_str("NULL");
                at = t.end;
            }
            out.push_str(&body[at..]);
            out
        })
        .collect()
}

/// What the library keeps of a statement's text: from its first token to its end, without the
/// `;` that ends it and the blanks and comments around it.
fn trimmed(text: &str) -> String {
    use datarig_core::sql::lexer::{Tok, lex_in};
    let toks: Vec<_> =
        lex_in(text, Dialect::Sqlite).into_iter().filter(|t| !t.is_trivia() && t.kind != Tok::Semi).collect();
    match (toks.first(), toks.last()) {
        (Some(a), Some(b)) => text[a.start..b.end].to_string(),
        _ => String::new(),
    }
}

#[test]
fn split_matches_the_library() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let mut texts: Vec<String> = CASES.iter().map(|c| c.to_string()).collect();
    for a in CASES {
        for b in CASES {
            for sep in [";", ";\n", " ; -- c\n", ";/* c */"] {
                texts.push(format!("{a}{sep}{b}"));
            }
        }
    }
    for src in &texts {
        let ours: Vec<String> = core(src);
        let theirs: Vec<String> = library(&conn, src).iter().map(|s| trimmed(s)).collect();
        assert_eq!(ours, theirs, "{src:?}");
    }
}

/// Statements of every kind the classifier tells apart, on the fixture's tables.
const STATEMENTS: &[&str] = &[
    "SELECT * FROM t",
    "SELECT count(*) FROM t WHERE a > 1",
    "VALUES (1), (2)",
    "WITH c AS (SELECT a FROM t) SELECT * FROM c",
    "SELECT * FROM t ORDER BY b LIMIT 1",
    "SELECT sqlite_version(), typeof(a) FROM t",
    "SELECT * FROM sqlite_schema",
    "SELECT * FROM pragma_table_info('t')",
    "SELECT json_extract('{\"a\":1}', '$.a')",
    "EXPLAIN SELECT * FROM t",
    "EXPLAIN QUERY PLAN SELECT * FROM t",
    "EXPLAIN DELETE FROM t",
    "EXPLAIN UPDATE t SET b = 'x'",
    "EXPLAIN INSERT INTO t VALUES (5, 'e')",
    "PRAGMA table_info(t)",
    "PRAGMA index_list(t)",
    "PRAGMA foreign_key_list(t)",
    "PRAGMA user_version",
    "PRAGMA schema_version",
    "PRAGMA application_id",
    "PRAGMA journal_mode",
    "PRAGMA page_size",
    "PRAGMA integrity_check",
    "PRAGMA quick_check",
    "PRAGMA foreign_keys",
    "PRAGMA foreign_keys = 0",
    "PRAGMA cache_size = 100",
    "PRAGMA recursive_triggers = 1",
    "PRAGMA temp_store = 2",
    "PRAGMA query_only = 1",
    "PRAGMA user_version = 7",
    "PRAGMA main.user_version = 8",
    "PRAGMA user_version(9)",
    "PRAGMA application_id = 5",
    "PRAGMA journal_mode = WAL",
    "PRAGMA journal_mode = DELETE",
    "PRAGMA page_size = 8192",
    "PRAGMA auto_vacuum = 1",
    "PRAGMA wal_checkpoint",
    "PRAGMA optimize",
    "PRAGMA incremental_vacuum",
    "PRAGMA writable_schema = 1",
    "PRAGMA schema_version = 10",
    "INSERT INTO t VALUES (9, 'z')",
    "INSERT INTO t SELECT a + 10, b FROM t",
    "REPLACE INTO t VALUES (1, 'q')",
    "UPDATE t SET b = 'y'",
    "UPDATE t SET a = a + 10 WHERE a = 1",
    "DELETE FROM t",
    "DELETE FROM t WHERE a = 1",
    "WITH c AS (SELECT 1) INSERT INTO t SELECT 5, 'w' FROM c",
    "WITH c AS (SELECT 1) DELETE FROM t",
    "CREATE TABLE n(x)",
    "CREATE TEMP TABLE n(x)",
    "CREATE INDEX i ON t(b)",
    "CREATE VIEW v AS SELECT a FROM t",
    "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM t; END",
    "CREATE TABLE n AS SELECT * FROM t",
    "ALTER TABLE t ADD COLUMN c",
    "ALTER TABLE t RENAME TO t2",
    "ALTER TABLE t RENAME COLUMN b TO c",
    "DROP TABLE t",
    "DROP TABLE IF EXISTS nope",
    "VACUUM",
    "ANALYZE",
    "REINDEX",
    "BEGIN",
    "BEGIN IMMEDIATE",
    "BEGIN; INSERT INTO t VALUES (3, 'c'); COMMIT",
    "SAVEPOINT s; DELETE FROM t; RELEASE s",
    "BEGIN; DELETE FROM t; ROLLBACK",
    "COMMIT",
    "SELECT * FROM t; DELETE FROM t",
    "SELECT 1; PRAGMA user_version = 3",
];

#[test]
fn a_read_leaves_the_files_bytes_as_they_were() {
    let dir = temp_dir("bytes");
    let fixture = dir.join("fixture.sqlite");
    let conn = Connection::open(&fixture).unwrap();
    conn.execute_batch("CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT); INSERT INTO t VALUES (1, 'a'), (2, 'b');")
        .unwrap();
    drop(conn);
    let before = fs::read(&fixture).unwrap();
    let mut changed_some = false;
    for (i, sql) in STATEMENTS.iter().enumerate() {
        let path = dir.join(format!("{i}.sqlite"));
        fs::write(&path, &before).unwrap();
        let conn = Connection::open(&path).unwrap();
        // Every statement stepped to its end; one the library refuses stops the text, as it would
        // in a session.
        let mut batch = Batch::new(&conn, sql);
        while let Ok(Some(mut stmt)) = batch.next() {
            let mut rows = stmt.raw_query();
            let mut stepped = Ok(());
            loop {
                match rows.next() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(e) => {
                        stepped = Err(e);
                        break;
                    }
                }
            }
            if stepped.is_err() {
                break;
            }
        }
        drop(conn);
        let after = fs::read(&path).unwrap();
        let classifier = Classifier::new(Language::Sql(Dialect::Sqlite));
        let risk = Classifier::classify_once(Language::Sql(Dialect::Sqlite), sql);
        let read = classifier.read_only_in(&risk, &ReadOnlyContext::default()).is_ok();
        let changed = after != before;
        changed_some |= changed;
        assert!(!(read && changed), "{sql:?}: allowed as a read, and the file changed");
        for side in ["-wal", "-journal", "-shm"] {
            let mut name = path.clone().into_os_string();
            name.push(side);
            if read {
                assert!(!PathBuf::from(name).exists(), "{sql:?}: allowed as a read, and left {side}");
            }
        }
    }
    assert!(changed_some, "no statement changed the file: the check reads nothing");
    let _ = fs::remove_dir_all(&dir);
}
