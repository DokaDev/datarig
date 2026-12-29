use super::*;
use crate::sql::risk::{Class, Danger, Explain, NoWhere, Owner, ReadOnlyBlock, SetProblem, Why};

fn ro(sql: &str) -> Result<(), ReadOnlyBlock> {
    classify(sql).read_only()
}

#[test]
fn queries_are_reads_a_read_only_policy_allows() {
    for sql in [
        "SELECT a FROM t WHERE a > 1",
        "select * from \"t\" join [u] using (id)",
        "VALUES (1), (2)",
        "WITH RECURSIVE c(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM c WHERE n < 5) SELECT n FROM c",
        "WITH x AS MATERIALIZED (SELECT 1) SELECT * FROM x",
        "SELECT count(*), group_concat(a, ','), json_extract(b, '$.c') FROM t",
        "SELECT CAST(a AS DECIMAL(10, 2)), upper(\"b\") FROM t",
        "SELECT * FROM json_each('[1,2]')",
        "SELECT * FROM pragma_table_info('t')",
        "SELECT replace(a, 'x', 'y'), a LIKE 'b%' FROM t WHERE a IN (1, 2) AND EXISTS (SELECT 1)",
        "SELECT row_number() OVER (PARTITION BY a ORDER BY b) FROM t",
        "SELECT 'DELETE FROM t'",
        "-- DROP TABLE t\nSELECT 1",
        "SELECT 1; SELECT 2",
    ] {
        let risk = classify(sql);
        assert_eq!(risk.class, Class::Read, "{sql}");
        assert_eq!(risk.read_only(), Ok(()), "{sql}");
        assert_eq!(risk.confirm(true), None, "{sql}");
    }
}

#[test]
fn a_function_that_is_not_a_built_in_is_refused_on_read_only_and_not_asked() {
    let risk = classify("SELECT my_func(a) FROM t");
    assert_eq!(risk.class, Class::Read);
    assert_eq!(risk.unchecked_call.as_deref(), Some("my_func"));
    assert_eq!(risk.read_only(), Err(ReadOnlyBlock::UnknownFunction("my_func".into())));
    assert_eq!(risk.confirm(false), None);
    assert_eq!(ro("SELECT \"evil\"(1)"), Err(ReadOnlyBlock::UnknownFunction("\"evil\"".into())));
    assert_eq!(ro("SELECT * FROM pragma_journal_mode"), Ok(()), "a pragma's table read without a call");
    assert_eq!(ro("SELECT * FROM pragma_foo('t')"), Err(ReadOnlyBlock::UnknownFunction("pragma_foo".into())));
}

#[test]
fn load_extension_is_refused_and_asked_everywhere() {
    for sql in [
        "SELECT load_extension('x')",
        "SELECT LOAD_EXTENSION('x', 'init')",
        "INSERT INTO t VALUES (load_extension('x'))",
        "CREATE VIEW v AS SELECT load_extension('x')",
        "EXPLAIN SELECT 1; SELECT load_extension('x')",
    ] {
        let risk = classify(sql);
        assert_eq!(risk.danger, Some(Danger::FileAccess), "{sql}");
        assert!(risk.read_only().is_err(), "{sql}");
        assert_eq!(risk.confirm(false), Some(Why::Danger(Danger::FileAccess)), "{sql}");
    }
}

#[test]
fn writes_and_every_row() {
    let insert = classify("INSERT OR REPLACE INTO main.t (a) VALUES (1)");
    assert_eq!((insert.class, insert.writes, insert.danger), (Class::Write, true, None));
    assert_eq!(insert.target.as_deref(), Some("main.t"));
    assert_eq!(insert.read_only(), Err(ReadOnlyBlock::Class(Class::Write)));
    assert_eq!(insert.confirm(true), Some(Why::Class(Class::Write)));
    assert_eq!(classify("REPLACE INTO t VALUES (1)").class, Class::Write);
    let delete = classify("DELETE FROM t");
    assert_eq!((delete.danger, delete.no_where), (Some(Danger::DeleteAll), Some(NoWhere::Missing)));
    assert_eq!(delete.target.as_deref(), Some("t"));
    let update = classify("UPDATE OR IGNORE \"T\" SET a = (SELECT b FROM u WHERE u.id = 1)");
    assert_eq!((update.danger, update.no_where), (Some(Danger::UpdateAll), Some(NoWhere::Missing)));
    assert_eq!(update.target.as_deref(), Some("\"T\""));
    for sql in [
        "DELETE FROM t WHERE a = 1",
        "UPDATE t SET a = 1 WHERE b = 2 RETURNING a",
        "UPDATE t SET a = u.b FROM u WHERE u.id = t.id",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.writes, r.danger), (Class::Write, true, None), "{sql}");
    }
    // An upsert's `DO UPDATE` is the insert's, not an update of every row.
    assert_eq!(classify("INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE SET b = 2").danger, None);
    let with = classify("WITH x AS (SELECT 1) DELETE FROM t");
    assert_eq!((with.class, with.danger), (Class::Write, Some(Danger::DeleteAll)));
    assert_eq!(classify("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x").class, Class::Write);
}

#[test]
fn ddl() {
    for sql in [
        "CREATE TABLE t (a INTEGER PRIMARY KEY, b VARCHAR(10)) STRICT",
        "CREATE TEMP TABLE t (a)",
        "CREATE TEMPORARY VIEW v AS SELECT 1",
        "CREATE INDEX i ON t (lower(a))",
        "CREATE VIRTUAL TABLE f USING fts5(a)",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM u; END",
        "ALTER TABLE t ADD COLUMN c TEXT",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Ddl, None), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Class(Class::Ddl)), "{sql}");
    }
    assert!(classify("CREATE TABLE t AS SELECT 1").writes);
    assert_eq!(classify("DROP TABLE IF EXISTS t").danger, Some(Danger::Drop));
    assert_eq!(classify("DROP TABLE t").target.as_deref(), Some("t"));
    assert_eq!(classify("DROP TRIGGER tr").danger, Some(Danger::Drop));
    assert_eq!(classify("ALTER TABLE t DROP COLUMN a").danger, Some(Danger::DropColumn));
    assert_eq!(classify("ALTER TABLE t RENAME TO u").danger, Some(Danger::Rename));
    assert_eq!(classify("ALTER TABLE t RENAME COLUMN a TO b").danger, Some(Danger::Rename));
}

#[test]
fn maintenance_and_files() {
    for sql in [
        "VACUUM",
        "VACUUM main",
        "REINDEX",
        "ANALYZE t",
        "PRAGMA optimize",
        "PRAGMA wal_checkpoint(TRUNCATE)",
        "PRAGMA incremental_vacuum(10)",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Maintenance, None), "{sql}");
        assert!(r.read_only().is_err(), "{sql}");
    }
    for sql in [
        "VACUUM INTO '/tmp/copy.db'",
        "VACUUM main INTO 'x.db'",
        "ATTACH DATABASE 'other.db' AS o",
        "ATTACH 'x' AS y",
        "DETACH o",
        "DETACH DATABASE o",
    ] {
        let r = classify(sql);
        assert_eq!(r.danger, Some(Danger::FileAccess), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::FileAccess), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(Danger::FileAccess)), "{sql}");
    }
}

#[test]
fn statements_about_another_file_are_known_by_their_form() {
    for sql in [
        "ATTACH 'x' AS y",
        "attach database 'x' || '' as y",
        "DETACH o",
        "VACUUM INTO 'x.db'",
        "VACUUM main INTO 'x.db'",
        "PRAGMA temp_store_directory = '/tmp'",
        "PRAGMA main.data_store_directory('/tmp')",
        "PRAGMA lock_proxy_file = ':auto:'",
        "EXPLAIN PRAGMA temp_store_directory = '/tmp'",
        "EXPLAIN QUERY PLAN ATTACH 'x' AS y",
        "SELECT 1; ATTACH 'x' AS y",
    ] {
        assert!(other_file(sql), "{sql}");
    }
    for sql in [
        "VACUUM",
        "VACUUM main",
        "PRAGMA temp_store_directory",
        "PRAGMA temp_store = 2",
        "PRAGMA journal_mode = WAL",
        "SELECT 'ATTACH', \"attach\" FROM t",
        "SELECT load_extension('x')",
        "",
    ] {
        assert!(!other_file(sql), "{sql}");
    }
}

#[test]
fn transactions_are_tracked_and_opening_one_is_refused_on_read_only() {
    for sql in ["BEGIN", "BEGIN DEFERRED TRANSACTION", "BEGIN IMMEDIATE", "BEGIN EXCLUSIVE", "SAVEPOINT s"] {
        let r = classify(sql);
        assert_eq!(r.class, Class::Tx, "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::ReadWrite), "{sql}");
        assert_eq!(r.confirm(true), None, "{sql}");
    }
    for sql in ["COMMIT", "END TRANSACTION", "ROLLBACK", "ROLLBACK TO SAVEPOINT s", "RELEASE s", "RELEASE SAVEPOINT s"]
    {
        let r = classify(sql);
        assert_eq!(r.class, Class::Tx, "{sql}");
        assert_eq!(r.read_only(), Ok(()), "{sql}");
    }
}

#[test]
fn pragmas_read_set_or_write() {
    for sql in [
        "PRAGMA table_info(t)",
        "PRAGMA main.index_list(\"t\")",
        "PRAGMA table_info = t",
        "PRAGMA foreign_key_list('t')",
        "PRAGMA integrity_check",
        "PRAGMA quick_check(10)",
        "PRAGMA user_version",
        "pragma Journal_Mode",
        "PRAGMA query_only",
        "PRAGMA compile_options",
    ] {
        let r = classify(sql);
        assert_eq!(r.class, Class::Read, "{sql}");
        assert_eq!(r.read_only(), Ok(()), "{sql}");
    }
    // A setter is no read, with `=` or in parentheses.
    for sql in [
        "PRAGMA user_version = 3",
        "PRAGMA user_version(3)",
        "PRAGMA main.application_id = 1",
        "PRAGMA page_size = 8192",
    ] {
        let r = classify(sql);
        assert_eq!(r.class, Class::Write, "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Class(Class::Write)), "{sql}");
    }
    // A connection's own setting: some a read-only session may change, the others not.
    for sql in
        ["PRAGMA foreign_keys = ON", "PRAGMA cache_size(-2000)", "PRAGMA temp_store = MEMORY", "PRAGMA shrink_memory"]
    {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Session, None), "{sql}");
        assert_eq!(r.read_only(), Ok(()), "{sql}");
    }
    for sql in ["PRAGMA synchronous = OFF", "PRAGMA busy_timeout = 10", "PRAGMA defer_foreign_keys = 1"] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Session, None), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Setting), "{sql}");
    }
    for sql in [
        "PRAGMA schema_version = 1",
        "PRAGMA writable_schema = ON",
        "PRAGMA writable_schema(1)",
        "PRAGMA journal_mode = WAL",
        "PRAGMA journal_mode(DELETE)",
        "PRAGMA query_only = 0",
        "PRAGMA trusted_schema = 1",
    ] {
        let r = classify(sql);
        assert_eq!(r.danger, Some(Danger::Setting), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Setting), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(Danger::Setting)), "{sql}");
    }
    for sql in [
        "PRAGMA temp_store_directory = '/tmp/x'",
        "PRAGMA main.temp_store_directory('/tmp/x')",
        "PRAGMA data_store_directory = ''",
        "PRAGMA \"Lock_Proxy_File\" = ':auto:'",
        "EXPLAIN PRAGMA temp_store_directory = '/tmp/x'",
    ] {
        let r = classify(sql);
        assert_eq!(r.danger, Some(Danger::FileAccess), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::FileAccess), "{sql}");
    }
    assert_eq!(classify("PRAGMA temp_store_directory").class, Class::Read);
    assert_eq!(classify("PRAGMA locking_mode = EXCLUSIVE").danger, Some(Danger::Locks));
    for sql in [
        "PRAGMA no_such_pragma",
        "PRAGMA no_such_pragma = 1",
        "PRAGMA compile_options = 1",
        "PRAGMA table_info(t) x",
        "PRAGMA",
    ] {
        let r = classify(sql);
        assert_eq!(r.danger, Some(Danger::Unrecognized), "{sql}");
        assert!(r.read_only().is_err(), "{sql}");
    }
}

#[test]
fn explain_runs_nothing_of_a_query_or_a_write() {
    for sql in [
        "EXPLAIN SELECT 1",
        "EXPLAIN QUERY PLAN SELECT my_func(a) FROM t",
        "EXPLAIN QUERY PLAN DELETE FROM t",
        "explain insert into t values (1)",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.explain, r.danger), (Class::Read, Explain::Plan, None), "{sql}");
        assert_eq!(r.read_only(), Ok(()), "{sql}");
    }
    // A pragma acts while it is prepared: its explain is the pragma.
    assert_eq!(classify("EXPLAIN PRAGMA writable_schema = 1").danger, Some(Danger::Setting));
    assert_eq!(classify("EXPLAIN ATTACH 'x' AS y").danger, Some(Danger::FileAccess));
    assert_eq!(classify("EXPLAIN BEGIN").read_only(), Err(ReadOnlyBlock::ReadWrite));
}

#[test]
fn several_statements_count_as_their_worst() {
    let r = classify("SELECT 1; DELETE FROM t WHERE a = 1");
    assert_eq!(r.class, Class::Write);
    assert_eq!(classify("SELECT 1; DROP TABLE t").danger, Some(Danger::Drop));
    assert_eq!(classify("CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM u; END; SELECT 1").class, Class::Ddl);
}

#[test]
fn text_the_library_cannot_read_and_unknown_statements_are_refused() {
    for sql in ["SELECT 'open", "SELECT [a", "SELECT X'0'", "SELECT 1; SELECT $"] {
        let r = classify(sql);
        assert_eq!(r.danger, Some(Danger::Unparsed), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Unparsed), "{sql}");
    }
    for sql in ["", " -- c", ";", "SHOW TABLES", "TRUNCATE t", "LOAD_EXTENSION('x')", "\"SELECT\" 1"] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::Unrecognized)), "{sql:?}");
        assert!(r.read_only().is_err(), "{sql:?}");
    }
    let long = format!("SELECT {}", "1 + ".repeat(super::super::MAX_BYTES / 4) + "1");
    assert_eq!(classify(&long).danger, Some(Danger::TooComplex));
}

#[test]
fn quoted_names_are_names() {
    assert_eq!(classify("SELECT \"delete\" FROM [drop] WHERE `update` = 1").class, Class::Read);
    assert_eq!(classify("DELETE FROM \"select\" WHERE 1").danger, None);
}

#[test]
fn what_runs_again() {
    assert_eq!(repeatable("SELECT a FROM t ORDER BY a"), Ok(()));
    assert_eq!(repeatable("SELECT date(a) FROM t"), Ok(()));
    assert_eq!(repeatable("SELECT 1; SELECT 2"), Err(NotRepeatable::NotOne));
    assert_eq!(repeatable(""), Err(NotRepeatable::NotOne));
    assert_eq!(repeatable("PRAGMA table_info(t)"), Err(NotRepeatable::NotSelect));
    assert_eq!(repeatable("EXPLAIN SELECT 1"), Err(NotRepeatable::NotSelect));
    assert_eq!(repeatable("DELETE FROM t"), Err(NotRepeatable::NotSelect));
    assert_eq!(repeatable("SELECT my_func(1)"), Err(NotRepeatable::UserFunction));
    assert_eq!(repeatable("SELECT load_extension('x')"), Err(NotRepeatable::Writes));
    assert_eq!(repeatable("SELECT random()"), Err(NotRepeatable::Volatile("random".into())));
    assert_eq!(repeatable("SELECT date('now')"), Err(NotRepeatable::Volatile("date".into())));
    assert_eq!(repeatable("SELECT datetime()"), Err(NotRepeatable::Volatile("datetime".into())));
    assert_eq!(repeatable("SELECT CURRENT_TIMESTAMP"), Err(NotRepeatable::Volatile("CURRENT_TIMESTAMP".into())));
    assert_eq!(repeatable("SELECT 'open"), Err(NotRepeatable::Unreadable));
}

#[test]
fn ordered_and_counted() {
    assert!(ordered("SELECT a FROM t ORDER BY a"));
    assert!(ordered("WITH x AS (SELECT 1 ORDER BY 1) SELECT * FROM x ORDER BY 1"));
    assert!(!ordered("SELECT * FROM (SELECT a FROM t ORDER BY a)"));
    assert!(!ordered("SELECT row_number() OVER (ORDER BY a) FROM t"));
    assert_eq!(
        count_query("SELECT a FROM t;").as_deref(),
        Ok("SELECT COUNT(*) FROM (\nSELECT a FROM t\n) AS datarig_count")
    );
    assert_eq!(count_query("SELECT random()"), Err(NotRepeatable::Volatile("random".into())));
}

#[test]
fn startup_statements_set_a_connection_pragma_only() {
    for (sql, name, value) in [
        ("PRAGMA foreign_keys = ON", "foreign_keys", "ON"),
        ("pragma Recursive_Triggers(1)", "recursive_triggers", "1"),
        ("PRAGMA cache_size = -2000;", "cache_size", "-2000"),
        ("PRAGMA main.temp_store = 'memory'", "temp_store", "'memory'"),
    ] {
        let set = session_set(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(set.settings, vec![(name.to_string(), value.to_string())], "{sql}");
        assert_eq!(set.per_transaction, None);
        assert_eq!(set.read_only(), Ok(()), "{sql}");
    }
    assert_eq!(session_set("PRAGMA foreign_keys = ON; PRAGMA cache_size = 1"), Err(SetProblem::NotOne));
    assert_eq!(session_set(""), Err(SetProblem::NotOne));
    assert_eq!(session_set("PRAGMA foreign_keys = 'on"), Err(SetProblem::Unread));
    assert_eq!(session_set("PRAGMA writable_schema = 1"), Err(SetProblem::Asks));
    for (sql, name, owner) in [
        ("PRAGMA count_changes = 1", "count_changes", Owner::RowCounts),
        ("PRAGMA Hard_Heap_Limit(1000)", "hard_heap_limit", Owner::WholeProgram),
        ("PRAGMA soft_heap_limit = 0", "soft_heap_limit", Owner::WholeProgram),
    ] {
        assert_eq!(session_set(sql), Err(SetProblem::AppOwned { name: name.into(), owner }), "{sql}");
    }
    assert_eq!(session_set("ATTACH 'x' AS y"), Err(SetProblem::Danger(Danger::FileAccess)));
    assert_eq!(session_set("PRAGMA user_version = 1"), Err(SetProblem::Writes));
    for sql in [
        "PRAGMA foreign_keys",
        "PRAGMA synchronous = OFF",
        "PRAGMA busy_timeout = 1",
        "SELECT 1",
        "BEGIN",
        "PRAGMA foreign_keys = (1 + 1)",
    ] {
        assert_eq!(session_set(sql), Err(SetProblem::NotSet), "{sql}");
    }
}

#[test]
fn the_lists_are_sorted_and_whole() {
    let names: Vec<&str> = BUILTINS.lines().collect();
    assert!(names.windows(2).all(|w| w[0] < w[1]), "builtins sorted, each once");
    assert!(names.iter().all(|n| n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')));
    assert!(!names.contains(&"load_extension") && !names.contains(&"fts3_tokenizer"));
    let pragmas: Vec<&str> = PRAGMAS.lines().collect();
    assert!(pragmas.windows(2).all(|w| w[0] < w[1]), "pragmas sorted, each once");
    for line in pragmas {
        let cols: Vec<&str> = line.split(' ').collect();
        assert_eq!(cols.len(), 3, "{line}");
        for c in &cols[1..] {
            assert!(Act::parse(c).is_some(), "{line}");
        }
    }
}

#[test]
fn a_keyword_named_call_is_a_call() {
    for (sql, name) in [
        ("SELECT regexp('a', b) FROM t", "regexp"),
        ("SELECT match(a, 'b') FROM t", "match"),
        ("SELECT abort(1)", "abort"),
        ("SELECT left(a, 2) FROM t", "left"),
        ("SELECT a FROM t WHERE a = key(1)", "key"),
        ("SELECT over(1)", "over"),
        ("SELECT * FROM t ORDER BY offset(a)", "offset"),
    ] {
        assert_eq!(ro(sql), Err(ReadOnlyBlock::UnknownFunction(name.into())), "{sql}");
        assert_eq!(repeatable(sql), Err(NotRepeatable::UserFunction), "{sql}");
    }
    // Built-ins named by a keyword, and keywords that are syntax before a `(`.
    for sql in [
        "SELECT replace(a, 'x', 'y'), glob('a*', a), like('a%', a), if(a, 1, 2) FROM t",
        "SELECT CASE (a) WHEN (1) THEN (2) ELSE (3) END FROM t WHERE NOT (a) OR (b) AND a BETWEEN (1) AND (2)",
        "SELECT DISTINCT (a) FROM (SELECT a FROM t) JOIN (u) ON (a = b) GROUP BY (a) HAVING (1) ORDER BY (a) LIMIT (1)",
        "SELECT count(*) FILTER (WHERE a > 1) OVER (PARTITION BY (a)) FROM t",
        "WITH x AS NOT MATERIALIZED (SELECT 1) SELECT * FROM x WHERE 1 IN (1) AND EXISTS (SELECT 1) AND CAST(1 AS INT)",
    ] {
        assert_eq!(ro(sql), Ok(()), "{sql}");
    }
}

#[test]
fn the_columns_a_with_declares_are_no_calls_at_any_depth() {
    let sql = "WITH c(n) AS (VALUES (1)) SELECT n FROM c";
    assert_eq!(
        count_query(sql).as_deref(),
        Ok("SELECT COUNT(*) FROM (\nWITH c(n) AS (VALUES (1)) SELECT n FROM c\n) AS datarig_count")
    );
    for sql in [
        "SELECT * FROM (WITH c(n) AS (SELECT 1), d(m) AS (SELECT 2) SELECT n, m FROM c, d)",
        "SELECT (WITH RECURSIVE c(n) AS (VALUES (1)) SELECT n FROM c) FROM t",
        "WITH replace(n) AS (SELECT 1) SELECT n FROM replace",
    ] {
        assert_eq!(ro(sql), Ok(()), "{sql}");
        assert_eq!(repeatable(sql), Ok(()), "{sql}");
    }
    // A call in a table's query is still one.
    assert_eq!(
        ro("SELECT * FROM (WITH c(n) AS (SELECT f(1)) SELECT n FROM c)"),
        Err(ReadOnlyBlock::UnknownFunction("f".into()))
    );
}

#[test]
fn the_statement_of_a_with_comes_after_its_tables() {
    let plain = classify("DELETE FROM t");
    for sql in [
        "WITH replace AS (SELECT 1) DELETE FROM t",
        "WITH \"replace\" AS (SELECT 1) DELETE FROM t",
        "WITH RECURSIVE replace(n) AS (SELECT 1), insert_ AS MATERIALIZED (SELECT 2) DELETE FROM t",
    ] {
        let with = classify(sql);
        assert_eq!(with, plain, "{sql}");
        assert_eq!((with.danger, with.no_where), (Some(Danger::DeleteAll), Some(NoWhere::Missing)), "{sql}");
        assert_eq!(with.target.as_deref(), Some("t"), "{sql}");
    }
    let update = classify("WITH select_ AS (SELECT 1) UPDATE t SET a = 1");
    assert_eq!((update.danger, update.target.as_deref()), (Some(Danger::UpdateAll), Some("t")));
    // A `WITH` that cannot be read with confidence is unknown: asked, and refused on read-only.
    for sql in [
        "WITH x (SELECT 1) DELETE FROM t",
        "WITH x AS SELECT 1 DELETE FROM t",
        "WITH x AS (SELECT 1) x DELETE FROM t",
        "WITH x AS (SELECT 1)",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::Unrecognized)), "{sql}");
        assert!(r.read_only().is_err(), "{sql}");
    }
}

#[test]
fn only_a_vacuum_in_place_is_plain() {
    for sql in ["VACUUM", "vacuum;", "/* a */ VACUUM main -- b", "VACUUM \"main\";"] {
        assert!(plain_vacuum(sql), "{sql}");
        assert!(classify(sql).read_only().is_err(), "a read-only profile refuses it: {sql}");
    }
    for sql in [
        "VACUUM INTO 'x.db'",
        "VACUUM main INTO 'x.db'",
        "VACUUM INTO",
        "VACUUM 'x.db'",
        "VACUUM; ATTACH 'x.db' AS x",
        "EXPLAIN VACUUM",
        "ATTACH '' AS x",
        "",
    ] {
        assert!(!plain_vacuum(sql), "{sql}");
    }
}

/// A value for a pragma that the app does not let a session set is told with why, however it is
/// written, also among other statements and in an `EXPLAIN`, which prepares it. Read, it is not.
#[test]
fn the_pragmas_no_session_may_set_are_told_with_why() {
    for (sql, name, owner) in [
        ("PRAGMA count_changes = 1", "count_changes", Owner::RowCounts),
        ("pragma main.\"COUNT_CHANGES\"(on)", "count_changes", Owner::RowCounts),
        ("PRAGMA hard_heap_limit = 1000", "hard_heap_limit", Owner::WholeProgram),
        ("SELECT 1; EXPLAIN PRAGMA soft_heap_limit(1000)", "soft_heap_limit", Owner::WholeProgram),
        ("PRAGMA 'count_changes' = 1", "count_changes", Owner::RowCounts),
        ("PRAGMA main.'hard_heap_limit'(1000)", "hard_heap_limit", Owner::WholeProgram),
    ] {
        assert_eq!(refused_set(sql), Some((name.to_string(), owner)), "{sql}");
    }
    for sql in [
        "PRAGMA count_changes",
        "PRAGMA hard_heap_limit",
        "PRAGMA cache_size = 100",
        "SELECT 'PRAGMA count_changes = 1'",
        "SELECT hard_heap_limit FROM t",
    ] {
        assert_eq!(refused_set(sql), None, "{sql}");
    }
}

/// A pragma's name in single quotes is the name, as the library reads it: judged as without them. A
/// blob's literal is none.
#[test]
fn a_pragma_named_in_single_quotes_is_judged_as_without_them() {
    for (quoted, plain) in [
        ("PRAGMA 'cache_size'", "PRAGMA cache_size"),
        ("PRAGMA 'main'.'user_version' = 1", "PRAGMA main.user_version = 1"),
        ("PRAGMA 'Writable_Schema'(1)", "PRAGMA writable_schema(1)"),
        ("PRAGMA 'table_info'('t')", "PRAGMA table_info('t')"),
    ] {
        assert_eq!(classify(quoted), classify(plain), "{quoted}");
    }
    assert!(other_file("PRAGMA 'temp_store_directory' = '/tmp'"));
    assert_eq!(classify("PRAGMA x'01' = 1").danger, Some(Danger::Unrecognized));
}
