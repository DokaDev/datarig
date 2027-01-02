use super::*;

fn class(sql: &str) -> Class {
    classify(sql).class
}

fn danger(sql: &str) -> Option<Danger> {
    classify(sql).danger
}

fn target(sql: &str) -> Option<String> {
    classify(sql).target
}

#[track_caller]
fn all(expected: Class, sqls: &[&str]) {
    for sql in sqls {
        assert_eq!(class(sql), expected, "{sql}");
    }
}

#[test]
fn reads() {
    all(
        Class::Read,
        &[
            "SELECT 1",
            "select * from shop.users where id = 1",
            "  -- a comment\n  SeLeCt now()",
            "/* block /* nested */ still */ SELECT 1",
            "VALUES (1), (2)",
            "TABLE shop.users",
            "SHOW search_path",
            "FETCH 10 FROM c",
            "MOVE NEXT IN c",
            "CLOSE c",
            "(SELECT 1) UNION (SELECT 2)",
            "WITH a AS (SELECT 1) SELECT * FROM a",
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 5) SELECT * FROM r",
            "WITH update AS (SELECT 1) SELECT * FROM update",
            "WITH a AS (SELECT 1), delete AS (SELECT 2) SELECT * FROM delete",
            "COPY shop.users TO STDOUT",
            "COPY (SELECT 1) TO STDOUT WITH (FORMAT csv)",
            "DECLARE c CURSOR WITH HOLD FOR SELECT * FROM t",
            "SELECT 'DROP TABLE t; DELETE FROM t'",
            "SELECT $$DELETE FROM t$$, $x$DROP TABLE t$x$",
            "SELECT \"delete\", \"drop\" FROM t",
            "SELECT substring('abc' FROM 1 FOR 2)",
            "SELECT * FROM t WHERE x IN (SELECT y FROM u)",
        ],
    );
}

#[test]
fn writes() {
    all(
        Class::Write,
        &[
            "INSERT INTO t VALUES (1)",
            "insert into t (update, delete) values (1, 2)",
            "INSERT INTO t SELECT * FROM u ON CONFLICT (id) DO UPDATE SET x = excluded.x",
            "UPDATE t SET x = 1 WHERE id = 2",
            "DELETE FROM t WHERE id = 1",
            "MERGE INTO t USING u ON t.id = u.id WHEN MATCHED THEN DELETE",
            "COPY t FROM STDIN",
            "COPY t TO '/tmp/out.csv'",
            "COPY t TO PROGRAM 'rm -rf /'",
            "SELECT * FROM t FOR UPDATE",
            "SELECT * FROM t FOR NO KEY UPDATE SKIP LOCKED",
            "SELECT * FROM t FOR SHARE",
            "SELECT * FROM t FOR KEY SHARE",
            "DECLARE c CURSOR FOR SELECT * FROM t FOR UPDATE",
            "LOCK TABLE t IN ACCESS EXCLUSIVE MODE",
            "NOTIFY chan",
            "REFRESH MATERIALIZED VIEW CONCURRENTLY s.mv",
            "WITH d AS (DELETE FROM t WHERE id = 1 RETURNING *) SELECT * FROM d",
            "WITH i AS (INSERT INTO t VALUES (1) RETURNING id) SELECT id FROM i",
            "WITH u AS (UPDATE t SET x = 1 WHERE id = 2 RETURNING *) SELECT 1",
            "WITH a AS (SELECT 1) INSERT INTO t SELECT * FROM a",
            "WITH a AS (SELECT 1) DELETE FROM t WHERE id IN (SELECT * FROM a)",
        ],
    );
}

#[test]
fn ddl() {
    all(
        Class::Ddl,
        &[
            "CREATE TABLE t (id int)",
            "create or replace view v as select 1",
            "CREATE FUNCTION f() RETURNS int AS $$ DELETE FROM t; SELECT 1 $$ LANGUAGE sql",
            "ALTER TABLE t ADD COLUMN c int",
            "DROP TABLE t",
            "TRUNCATE t",
            "COMMENT ON TABLE t IS 'x'",
            "GRANT SELECT ON t TO r",
            "REVOKE ALL ON t FROM r",
            "SECURITY LABEL ON TABLE t IS 'x'",
            "IMPORT FOREIGN SCHEMA s FROM SERVER srv INTO l",
            "REASSIGN OWNED BY a TO b",
            "SELECT * INTO new_t FROM t",
            "SELECT a, b INTO TEMP TABLE new_t FROM t",
            "CREATE TABLE t2 AS SELECT * FROM t",
            "CREATE MATERIALIZED VIEW mv AS SELECT 1",
            "ALTER SYSTEM SET work_mem = '1GB'",
        ],
    );
    assert!(classify("SELECT * INTO new_t FROM t").writes);
    assert!(classify("CREATE TABLE t2 AS SELECT * FROM t").writes);
    assert!(classify("CREATE UNLOGGED TABLE IF NOT EXISTS t2 AS TABLE t").writes);
    assert!(classify("CREATE MATERIALIZED VIEW mv AS SELECT 1").writes);
    assert!(!classify("CREATE TABLE t (id int GENERATED ALWAYS AS (1) STORED)").writes);
    assert_eq!(target("SELECT * INTO new_t FROM t").as_deref(), Some("new_t"));
    assert_eq!(target("CREATE TEMP TABLE s.t2 AS SELECT 1").as_deref(), Some("s.t2"));
}

#[test]
fn transaction_control_session_maintenance_procedural_unknown() {
    all(
        Class::Tx,
        &[
            "BEGIN",
            "begin isolation level serializable",
            "START TRANSACTION READ ONLY",
            "COMMIT",
            "END",
            "ROLLBACK",
            "ABORT",
            "ROLLBACK TO SAVEPOINT a",
            "SAVEPOINT a",
            "RELEASE SAVEPOINT a",
            "PREPARE TRANSACTION 'x'",
            "COMMIT PREPARED 'x'",
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "SET CONSTRAINTS ALL DEFERRED",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY",
        ],
    );
    all(
        Class::Session,
        &[
            "SET search_path TO shop",
            "SET LOCAL statement_timeout = '5s'",
            "RESET work_mem",
            "RESET ALL",
            "DISCARD ALL",
            "LISTEN chan",
            "UNLISTEN *",
            "DEALLOCATE ALL",
            "PREPARE p AS SELECT 1",
            "SET ROLE reader",
            "SET TIME ZONE 'UTC'",
        ],
    );
    all(
        Class::Maintenance,
        &["VACUUM t", "VACUUM (ANALYZE) t", "ANALYZE t", "ANALYSE", "REINDEX TABLE t", "CLUSTER t", "CHECKPOINT"],
    );
    all(Class::Procedural, &["DO $$ BEGIN DELETE FROM t; END $$", "CALL p(1)"]);
    all(Class::Unknown, &["EXECUTE p", "LOAD 'auto_explain'", "FROBNICATE t", "", "-- only a comment", "; ;", "42"]);
}

#[test]
fn no_where_and_always_true_conditions() {
    let nw = |sql: &str| classify(sql).no_where;
    assert_eq!(nw("DELETE FROM t"), Some(NoWhere::Missing));
    assert_eq!(nw("UPDATE t SET x = 1"), Some(NoWhere::Missing));
    assert_eq!(nw("delete from ONLY s.t"), Some(NoWhere::Missing));
    assert_eq!(nw("DELETE FROM t RETURNING *"), Some(NoWhere::Missing));
    assert_eq!(nw("DELETE FROM t USING u"), Some(NoWhere::Missing));
    // A WHERE only inside parentheses does not filter the statement.
    assert_eq!(nw("UPDATE t SET x = (SELECT y FROM u WHERE u.id = 1)"), Some(NoWhere::Missing));
    assert_eq!(nw("UPDATE t SET x = 1 FROM (SELECT * FROM u WHERE a) s"), Some(NoWhere::Missing));
    // Words inside strings, comments and quoted identifiers are not a WHERE.
    assert_eq!(nw("DELETE FROM t -- WHERE id = 1"), Some(NoWhere::Missing));
    assert_eq!(nw("DELETE FROM t /* WHERE id = 1 */"), Some(NoWhere::Missing));
    assert_eq!(nw("UPDATE t SET note = 'WHERE id = 1'"), Some(NoWhere::Missing));
    assert_eq!(nw("UPDATE t SET \"where\" = 1"), Some(NoWhere::Missing));
    for always in [
        "DELETE FROM t WHERE true",
        "DELETE FROM t WHERE TRUE RETURNING *",
        "delete from t where 1=1",
        "DELETE FROM t WHERE 1 = 1",
        "DELETE FROM t WHERE (1 = 1)",
        "DELETE FROM t WHERE ((true))",
        "DELETE FROM t WHERE 'a' = 'a'",
        "DELETE FROM t WHERE NOT false",
        "DELETE FROM t WHERE id = id",
        "DELETE FROM t WHERE t.id = t.id",
        "DELETE FROM t WHERE 't'",
        "UPDATE t SET x = 1 WHERE id = 5 OR 1 = 1",
        "UPDATE t SET x = 1 WHERE true OR id = 5",
    ] {
        assert_eq!(nw(always), Some(NoWhere::AlwaysTrue), "{always}");
        assert!(danger(always).is_some(), "{always}");
    }
    for filtered in [
        "DELETE FROM t WHERE id = 1",
        "DELETE FROM t WHERE 1 = 1 AND id = 5",
        "DELETE FROM t WHERE (id = 5 OR true) AND x = 1",
        "DELETE FROM t WHERE id <= id",
        "DELETE FROM t WHERE id >= id",
        "DELETE FROM t WHERE a != a",
        "DELETE FROM t WHERE CURRENT OF c",
        "UPDATE t SET x = 1 FROM u WHERE t.id = u.id",
        "DELETE FROM t USING u WHERE t.id = u.id",
    ] {
        assert_eq!(nw(filtered), None, "{filtered}");
        assert_eq!(danger(filtered), None, "{filtered}");
    }
    // A condition that reads no column matches every row or none.
    for no_column in [
        "DELETE FROM t WHERE 'f'",
        "DELETE FROM t WHERE 1 <> 0",
        "UPDATE t SET x = 1 WHERE 2 > 1",
        "DELETE FROM t WHERE random() < 2",
        "DELETE FROM t WHERE EXISTS (SELECT 1)",
        "DELETE FROM t WHERE false",
    ] {
        assert_eq!(nw(no_column), Some(NoWhere::NoColumn), "{no_column}");
        assert!(danger(no_column).is_some(), "{no_column}");
    }
    assert_eq!(nw("DELETE FROM t WHERE true AND 1 = 1"), Some(NoWhere::AlwaysTrue));
    assert_eq!(nw("UPDATE t SET x = 1 WHERE true AND true"), Some(NoWhere::AlwaysTrue));
    assert_eq!(nw("DELETE FROM t WHERE id = id AND true"), Some(NoWhere::AlwaysTrue));
    assert_eq!(nw("DELETE FROM t WHERE id IN (SELECT 1)"), None);
    assert_eq!(nw("INSERT INTO t VALUES (1)"), None);
    assert_eq!(nw("SELECT * FROM t"), None);
}

#[test]
fn destructive_statements() {
    for (sql, d) in [
        ("DROP TABLE t", Danger::Drop),
        ("drop table if exists s.t, u cascade", Danger::Drop),
        ("DROP SCHEMA s CASCADE", Danger::Drop),
        ("DROP DATABASE prod", Danger::Drop),
        ("DROP INDEX CONCURRENTLY IF EXISTS i", Danger::Drop),
        ("DROP MATERIALIZED VIEW mv", Danger::Drop),
        ("DROP OWNED BY r", Danger::Drop),
        ("DROP FUNCTION f(int)", Danger::Drop),
        ("TRUNCATE t", Danger::Truncate),
        ("TRUNCATE TABLE ONLY a, b RESTART IDENTITY", Danger::Truncate),
        ("DELETE FROM t", Danger::DeleteAll),
        ("UPDATE t SET x = 1", Danger::UpdateAll),
        ("ALTER TABLE t DROP COLUMN c", Danger::DropColumn),
        ("ALTER TABLE t DROP c", Danger::DropColumn),
        ("ALTER TABLE t DROP \"Col\"", Danger::DropColumn),
        ("ALTER TABLE IF EXISTS ONLY t DROP COLUMN IF EXISTS c CASCADE", Danger::DropColumn),
        ("ALTER TABLE t ADD COLUMN d int, DROP COLUMN c", Danger::DropColumn),
        ("ALTER FOREIGN TABLE f DROP COLUMN c", Danger::DropColumn),
        ("ALTER TYPE ty DROP ATTRIBUTE a", Danger::DropColumn),
        ("ALTER PUBLICATION p DROP TABLE t", Danger::Drop),
        ("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", Danger::DeleteAll),
        ("WITH a AS (SELECT 1) UPDATE t SET x = 1", Danger::UpdateAll),
        ("EXPLAIN ANALYZE DELETE FROM t", Danger::DeleteAll),
        ("SELECT 1; DROP TABLE t", Danger::Drop),
    ] {
        assert_eq!(danger(sql), Some(d), "{sql}");
    }
    for keeps in [
        "ALTER TABLE t DROP CONSTRAINT c",
        "ALTER TABLE t ALTER COLUMN c DROP DEFAULT",
        "ALTER TABLE t ALTER c DROP NOT NULL",
        "ALTER TABLE t ALTER COLUMN c DROP EXPRESSION",
        "ALTER TABLE t ALTER COLUMN c DROP IDENTITY IF EXISTS",
        "ALTER TABLE t ADD COLUMN c int",
        "ALTER TABLE t RENAME COLUMN \"drop\" TO x",
        "CREATE TABLE drop_log (id int)",
        "SELECT 'DROP TABLE t'",
        "SELECT * FROM t -- ; DROP TABLE t",
        "SELECT $$; DROP TABLE t; $$",
        "SELECT $a$ $b$ ; DROP TABLE t $b$ $a$",
        "EXPLAIN DELETE FROM t",
        "INSERT INTO t VALUES (1)",
    ] {
        assert_eq!(danger(keeps), None, "{keeps}");
    }
}

#[test]
fn targets() {
    assert_eq!(target("DELETE FROM shop.orders").as_deref(), Some("shop.orders"));
    assert_eq!(target("delete from only \"Shop\".\"Orders\" where true").as_deref(), Some("\"Shop\".\"Orders\""));
    assert_eq!(target("UPDATE ONLY t AS x SET a = 1").as_deref(), Some("t"));
    assert_eq!(target("INSERT INTO s.t VALUES (1)").as_deref(), Some("s.t"));
    assert_eq!(target("MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE").as_deref(), Some("t"));
    assert_eq!(target("DROP TABLE IF EXISTS a, s.b CASCADE").as_deref(), Some("a, s.b"));
    assert_eq!(target("DROP MATERIALIZED VIEW IF EXISTS mv").as_deref(), Some("mv"));
    assert_eq!(target("DROP FOREIGN DATA WRAPPER w").as_deref(), Some("w"));
    assert_eq!(target("DROP TEXT SEARCH CONFIGURATION c").as_deref(), Some("c"));
    assert_eq!(target("TRUNCATE TABLE ONLY a, b").as_deref(), Some("a, b"));
    assert_eq!(target("ALTER TABLE IF EXISTS s.t DROP COLUMN c").as_deref(), Some("s.t"));
    assert_eq!(target("ALTER SYSTEM SET work_mem = '1GB'"), None);
    assert_eq!(target("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d").as_deref(), Some("t"));
    assert_eq!(target("EXPLAIN ANALYZE UPDATE s.t SET x = 1").as_deref(), Some("s.t"));
    assert_eq!(target("COPY s.t FROM STDIN").as_deref(), Some("s.t"));
    assert_eq!(target("SELECT 1"), None);
}

#[test]
fn explain_plans_and_explain_analyze_runs() {
    for plan in [
        "EXPLAIN SELECT 1",
        "EXPLAIN DELETE FROM t",
        "explain verbose update t set x = 1",
        "EXPLAIN (VERBOSE, COSTS off) DELETE FROM t",
        "EXPLAIN (ANALYZE false) DELETE FROM t",
        "EXPLAIN (ANALYZE off, BUFFERS) DELETE FROM t",
        "EXPLAIN (ANALYZE 0) DELETE FROM t",
        "EXPLAIN (FORMAT json) DELETE FROM t",
    ] {
        let r = classify(plan);
        assert_eq!((r.class, r.explain), (Class::Read, Explain::Plan), "{plan}");
        assert!(!r.rolls_back() && r.danger.is_none() && r.read_only().is_ok(), "{plan}");
    }
    for (sql, class) in [
        ("EXPLAIN ANALYZE DELETE FROM t", Class::Write),
        ("explain analyse delete from t", Class::Write),
        ("EXPLAIN ANALYZE VERBOSE UPDATE t SET x = 1 WHERE id = 1", Class::Write),
        ("EXPLAIN (ANALYZE) DELETE FROM t WHERE id = 1", Class::Write),
        ("EXPLAIN (ANALYZE true, BUFFERS) INSERT INTO t VALUES (1)", Class::Write),
        ("EXPLAIN (ANALYSE on) INSERT INTO t VALUES (1)", Class::Write),
        ("EXPLAIN (BUFFERS, ANALYZE 1) INSERT INTO t VALUES (1)", Class::Write),
        ("EXPLAIN (ANALYZE 'yes') INSERT INTO t VALUES (1)", Class::Write),
        // A value it does not know counts as on.
        ("EXPLAIN (ANALYZE maybe) INSERT INTO t VALUES (1)", Class::Write),
        ("EXPLAIN ANALYZE CREATE TABLE t2 AS SELECT 1", Class::Ddl),
        ("EXPLAIN ANALYZE WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", Class::Write),
        ("EXPLAIN ANALYZE EXECUTE p", Class::Unknown),
        ("EXPLAIN ANALYZE SELECT * FROM t", Class::Read),
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.explain), (class, Explain::Analyze), "{sql}");
        assert!(r.rolls_back(), "{sql}");
        assert_eq!(r.rollback_matters(), class != Class::Read, "{sql}");
    }
    // Not a statement the parser accepts.
    let r = classify("EXPLAIN ANALYZE");
    assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::Unparsed)));
    let r = classify("EXPLAIN ANALYZE DELETE FROM t");
    assert_eq!(r.no_where, Some(NoWhere::Missing));
    assert!(r.read_only().is_err());
}

#[test]
fn read_only_verdicts() {
    let ok = |sql: &str| classify(sql).read_only();
    for allowed in [
        "SELECT 1",
        "EXPLAIN DELETE FROM t",
        "EXPLAIN ANALYZE SELECT 1",
        "BEGIN",
        "BEGIN READ ONLY",
        "START TRANSACTION ISOLATION LEVEL SERIALIZABLE, READ ONLY",
        "COMMIT",
        "SET TRANSACTION READ ONLY",
        "SET search_path TO shop, public",
        "SET LOCAL statement_timeout = '5s'",
        "set work_mem = '64MB'",
        "SET enable_seqscan = off",
        "SET \"search_path\" = shop",
        "SET TIME ZONE 'UTC'",
        "SET SCHEMA 'shop'",
        "SET ROLE reader",
        "RESET search_path",
        "DISCARD PLANS",
        "SET default_transaction_read_only = on",
        "SET transaction_read_only TO true",
        "SHOW default_transaction_read_only",
    ] {
        assert_eq!(ok(allowed), Ok(()), "{allowed}");
    }
    for (blocked, why) in [
        ("INSERT INTO t VALUES (1)", ReadOnlyBlock::Class(Class::Write)),
        ("SELECT * FROM t FOR UPDATE", ReadOnlyBlock::Class(Class::Write)),
        ("CREATE TABLE t (id int)", ReadOnlyBlock::Class(Class::Ddl)),
        ("SELECT 1 INTO t2", ReadOnlyBlock::Class(Class::Ddl)),
        ("VACUUM", ReadOnlyBlock::Class(Class::Maintenance)),
        ("DO $$ BEGIN END $$", ReadOnlyBlock::Class(Class::Procedural)),
        ("EXECUTE p", ReadOnlyBlock::Class(Class::Unknown)),
        ("EXPLAIN ANALYZE DELETE FROM t WHERE id = 1", ReadOnlyBlock::Class(Class::Write)),
        ("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", ReadOnlyBlock::Class(Class::Write)),
        ("SET default_transaction_read_only = off", ReadOnlyBlock::ReadWrite),
        ("set default_transaction_read_only to false", ReadOnlyBlock::ReadWrite),
        ("SET SESSION default_transaction_read_only = 0", ReadOnlyBlock::ReadWrite),
        ("SET default_transaction_read_only TO DEFAULT", ReadOnlyBlock::ReadWrite),
        ("SET transaction_read_only = off", ReadOnlyBlock::ReadWrite),
        ("RESET default_transaction_read_only", ReadOnlyBlock::ReadWrite),
        ("SET TRANSACTION READ WRITE", ReadOnlyBlock::ReadWrite),
        ("SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE", ReadOnlyBlock::ReadWrite),
        ("BEGIN READ WRITE", ReadOnlyBlock::ReadWrite),
        ("START TRANSACTION ISOLATION LEVEL SERIALIZABLE, READ WRITE", ReadOnlyBlock::ReadWrite),
        ("COMMIT PREPARED 'x'", ReadOnlyBlock::ReadWrite),
        ("ROLLBACK PREPARED 'x'", ReadOnlyBlock::ReadWrite),
        ("SET session_replication_role = replica", ReadOnlyBlock::Setting),
        ("SET SESSION AUTHORIZATION admin", ReadOnlyBlock::Setting),
        ("RESET session_replication_role", ReadOnlyBlock::Setting),
    ] {
        assert_eq!(ok(blocked), Err(why), "{blocked}");
    }
}

/// PostgreSQL's `session_replication_role` asks before it runs, set with `SET` or with
/// `set_config()`; a read-only policy refuses it.
#[test]
fn the_replication_role_asks() {
    for sql in [
        "SET session_replication_role = replica",
        "SET LOCAL session_replication_role TO replica",
        "SELECT set_config('session_replication_role', 'replica', true)",
        "SELECT pg_catalog.set_config('SESSION_REPLICATION_ROLE', 'replica', false)",
    ] {
        let r = classify(sql);
        assert_eq!(r.confirm(false), Some(Why::Danger(Danger::Setting)), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Setting), "{sql}");
    }
    assert_eq!(classify("SET work_mem = '1MB'").confirm(false), None);
}

/// A read-only policy refuses a typed setting of an extension or a custom one (a dotted name),
/// set with `SET` or with `set_config()`, naming it; `set_config()` follows the allowlist as `SET`
/// does, and one of a setting it does not name with a constant is refused.
#[test]
fn read_only_refuses_custom_settings_and_set_config_off_the_allowlist() {
    let ok = |sql: &str| classify(sql).read_only();
    for (sql, name) in [
        ("SET app.tenant = '1'", "app.tenant"),
        ("SET LOCAL pgaudit.log = 'none'", "pgaudit.log"),
        ("SET SESSION App.Tenant TO DEFAULT", "app.tenant"),
        ("SELECT set_config('pgaudit.log', 'none', true)", "pgaudit.log"),
    ] {
        assert_eq!(ok(sql), Err(ReadOnlyBlock::CustomSetting(name.into())), "{sql}");
        assert_eq!(classify(sql).confirm(false), None, "typed it does not ask: {sql}");
    }
    // Something else refused is said first.
    assert_eq!(ok("SET app.x = 1; SET synchronous_commit = off"), Err(ReadOnlyBlock::Setting));
    assert_eq!(ok("SELECT set_config('app.x', '1', true) FROM t FOR UPDATE"), Err(ReadOnlyBlock::Class(Class::Write)));
    assert_eq!(ok("SET enable_seqscan = off"), Ok(()));
    assert_eq!(ok("SELECT set_config('enable_seqscan', 'off', true)"), Ok(()));
    assert_eq!(ok("SELECT set_config('work_mem', '1MB', true)"), Ok(()));
    assert_eq!(ok("SELECT set_config('synchronous_commit', 'off', true)"), Err(ReadOnlyBlock::Setting));
    assert!(ok("SELECT set_config(current_user, 'x', false)").is_err());
    assert!(ok("SELECT set_config(name, 'x', false) FROM t").is_err());
    // Reset, set to its default or from the current value: what the profile's Startup SQL set
    // would not hold either.
    for (sql, name) in [
        ("RESET app.tenant", "app.tenant"),
        ("RESET pgaudit.log", "pgaudit.log"),
        ("SET app.x TO DEFAULT", "app.x"),
        ("SET LOCAL app.x = DEFAULT", "app.x"),
        ("SET app.x FROM CURRENT", "app.x"),
    ] {
        assert_eq!(ok(sql), Err(ReadOnlyBlock::CustomSetting(name.into())), "{sql}");
    }
    // As does a reset of every setting.
    for sql in ["RESET ALL", "DISCARD ALL"] {
        assert_eq!(ok(sql), Err(ReadOnlyBlock::ResetAll), "{sql}");
        assert_eq!(classify(sql).confirm(false), None, "typed it does not ask: {sql}");
    }
    assert_eq!(ok("RESET work_mem"), Ok(()));
}

/// `set_config()` of a setting it names through a cast to `pg_catalog.text` reads the name; one
/// whose name is not a constant may be any setting, so it asks. A bare `text` may be a type of
/// the user's whose cast turns the string into another name: not a constant either.
#[test]
fn set_config_names_through_casts_and_asks_when_unnamed() {
    for sql in [
        "SELECT set_config('session_replication_role'::text, 'replica', false)",
        "SELECT set_config('work_mem'::text, 'replica', false)",
        "SELECT set_config('session_replication_role'::pg_catalog.text, 'replica', false)",
        "SELECT set_config(CAST('session_replication_role' AS pg_catalog.text), 'replica', true)",
        "SELECT set_config(current_user, 'x', false)",
        "SELECT set_config(name, 'x', true) FROM t",
    ] {
        assert_eq!(classify(sql).confirm(false), Some(Why::Danger(Danger::Setting)), "{sql}");
        assert!(classify(sql).read_only().is_err(), "{sql}");
    }
    // A safe setting through a cast to `pg_catalog.text`: as before, it does not ask (read-only
    // refuses it, as the read-only settings' check does not read through casts).
    let r = classify("SELECT set_config('work_mem'::pg_catalog.text, '1MB', true)");
    assert_eq!((r.confirm(false), r.read_only()), (None, Err(ReadOnlyBlock::ReadWrite)));
}

#[test]
fn read_only_refuses_calls_of_functions_that_are_not_built_ins() {
    let ok = |sql: &str| classify(sql).read_only();
    for (blocked, function) in [
        ("SELECT f()", "f"),
        ("SELECT s.f(1)", "s.f"),
        ("SELECT * FROM s.f()", "s.f"),
        ("SELECT lower('a') WHERE g() > 0", "g"),
        ("SELECT \"Lower\"('a')", "Lower"),
        ("SELECT public.query_to_xml('SELECT 1', true, false, '')", "public.query_to_xml"),
        // The planner may run it.
        ("EXPLAIN SELECT f()", "f"),
    ] {
        assert_eq!(classify(blocked).unchecked_call.as_deref(), Some(function), "{blocked}");
        assert_eq!(ok(blocked), Err(ReadOnlyBlock::UnknownFunction(function.into())), "{blocked}");
    }
    for allowed in [
        "SELECT lower('a')",
        "SELECT pg_catalog.lower('a')",
        "SELECT now()",
        // Built-ins that run a query given as text: the text is classified instead.
        "SELECT query_to_xml('select 1', true, false, '')",
        "SELECT pg_input_is_valid('42', 'integer')",
    ] {
        assert_eq!(classify(allowed).unchecked_call, None, "{allowed}");
        assert_eq!(ok(allowed), Ok(()), "{allowed}");
    }
    // DDL only stores what it calls: refused for its class.
    let view = classify("CREATE VIEW v AS SELECT f()");
    assert_eq!((view.read_only(), view.unchecked_call), (Err(ReadOnlyBlock::Class(Class::Ddl)), None));
    // An `EXECUTE` carries the risk of the statement prepared.
    let mut prepared = Prepared::default();
    assert_eq!(prepared.classify("PREPARE p AS SELECT f()").read_only(), Ok(()), "preparing runs nothing");
    assert_eq!(prepared.classify("EXECUTE p").read_only(), Err(ReadOnlyBlock::UnknownFunction("f".into())));
    // Every replay of a prepared statement that calls one: the planner may run it too.
    let mut prepared = Prepared::default();
    prepared.classify("PREPARE p AS SELECT app.f()");
    for sql in ["EXPLAIN EXECUTE p", "EXPLAIN ANALYZE EXECUTE p", "CREATE TABLE t2 AS EXECUTE p", "EXECUTE p"] {
        let why = prepared.clone().classify(sql).read_only();
        assert!(matches!(&why, Err(ReadOnlyBlock::UnknownFunction(f)) if f == "app.f"), "{sql}: {why:?}");
    }
    // A built-in that may run code forgets the names: what the statement calls is unknown
    // then, so a plain `EXPLAIN` of its `EXECUTE` is refused as the `EXECUTE` is.
    let mut prepared = Prepared::default();
    assert_eq!(prepared.classify("PREPARE p AS SELECT my_func()").read_only(), Ok(()));
    assert_eq!(prepared.classify("SELECT pg_input_is_valid('1','int4')").read_only(), Ok(()));
    assert!(!prepared.knows("p"));
    assert_eq!(prepared.clone().classify("EXECUTE p").read_only(), Err(ReadOnlyBlock::Class(Class::Unknown)));
    let r = prepared.clone().classify("EXPLAIN EXECUTE p");
    assert_eq!((r.explain, r.read_only()), (Explain::Plan, Err(ReadOnlyBlock::Class(Class::Unknown))));
}

#[test]
fn confirmations() {
    let destructive = |sql: &str| classify(sql).confirm(false);
    let writes = |sql: &str| classify(sql).confirm(true);
    assert_eq!(destructive("DROP TABLE t"), Some(Why::Danger(Danger::Drop)));
    assert_eq!(writes("DROP TABLE t"), Some(Why::Danger(Danger::Drop)));
    assert_eq!(destructive("INSERT INTO t VALUES (1)"), None);
    assert_eq!(writes("INSERT INTO t VALUES (1)"), Some(Why::Class(Class::Write)));
    // Code the text does not show asks by default.
    assert_eq!(destructive("DO $$ $$"), Some(Why::Danger(Danger::Procedural)));
    assert_eq!(destructive("CALL p()"), Some(Why::Danger(Danger::Procedural)));
    assert_eq!(writes("DO $$ $$"), Some(Why::Danger(Danger::Procedural)));
    assert_eq!(writes("FROBNICATE"), Some(Why::Danger(Danger::Unparsed)));
    assert_eq!(writes("LOAD 'auto_explain'"), Some(Why::Class(Class::Unknown)));
    assert_eq!(writes("CREATE INDEX i ON t (c)"), Some(Why::Class(Class::Ddl)));
    assert_eq!(writes("EXPLAIN ANALYZE UPDATE t SET x = 1 WHERE id = 1"), Some(Why::Class(Class::Write)));
    for harmless in ["SELECT 1", "SET work_mem = '1GB'", "BEGIN", "COMMIT", "EXPLAIN DELETE FROM t", "SHOW all"] {
        assert_eq!(writes(harmless), None, "{harmless}");
    }
}

#[test]
fn adversarial_texts_do_not_hide_or_invent_statements() {
    // Case, comments, strings and dollar bodies.
    assert_eq!(danger("dRoP/**/TaBlE t"), Some(Danger::Drop));
    assert_eq!(danger("/* SELECT */ DELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("-- SELECT 1\nDELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(class("SELECT E'\\'; DROP TABLE t; --'"), Class::Read);
    assert_eq!(class("SELECT $tag$ $$ ; DROP TABLE t $$ $tag$"), Class::Read);
    // What the parser rejects asks and is not a read.
    for unparsed in ["SELECT 1 /* unterminated ; DROP TABLE t", "SELECT 'unterminated ; DROP TABLE t", "FROBNICATE"] {
        assert_eq!((class(unparsed), danger(unparsed)), (Class::Unknown, Some(Danger::Unparsed)), "{unparsed}");
        assert!(classify(unparsed).read_only().is_err(), "{unparsed}");
    }
    // A quoted identifier is never a keyword.
    assert_eq!(class("\"DROP\" TABLE t"), Class::Unknown);
    assert_eq!(danger("SELECT * FROM \"drop\""), None);
    // A plain string with a backslash: a server with standard_conforming_strings = off ends the
    // string early and runs the DROP, so the worse reading counts.
    let sneaky = "SELECT 'x\\''; DROP TABLE t; --'";
    assert_eq!(Prepared::default().read(sneaky).danger, None, "a standard server reads one string");
    let r = classify(sneaky);
    assert_eq!((r.class, r.danger), (Class::Ddl, Some(Danger::Drop)));
    assert_eq!(class("SELECT 'C:\\path'"), Class::Read);
    // A national string reads a backslash as a plain one does: with the setting off this is a
    // call, not two constants.
    let national = r"SELECT N'\', N' || pg_read_file($p$f$p$) --'";
    assert_eq!(Prepared::default().read(national).danger, None, "a standard server reads two strings");
    assert_eq!(classify(national).read_only(), Err(ReadOnlyBlock::ServerFile));
    // Several statements: the worst counts.
    assert_eq!(class("SELECT 1; INSERT INTO t VALUES (1)"), Class::Write);
    assert_eq!(danger("select 1;\n\ntruncate t;"), Some(Danger::Truncate));
    // Unicode and odd spacing.
    assert_eq!(target("DELETE FROM \"注文\"").as_deref(), Some("\"注文\""));
    assert_eq!(danger("DELETE FROM 注文 WHERE 番号 = 1"), None);
    // `update` and `delete` are not reserved: a column or a CTE may be named so.
    assert_eq!(danger("INSERT INTO t (update) VALUES (1)"), None);
    assert_eq!(danger("WITH delete AS (SELECT 1) SELECT * FROM delete"), None);
    // A rule's actions do not run when it is created.
    assert_eq!(danger("CREATE RULE r AS ON INSERT TO t DO INSTEAD (DELETE FROM u)"), None);
}

/// Telling a continuing piece looks at each byte of the text once, however many comments
/// follow a string; the reading is the same as before.
#[test]
fn telling_a_continued_string_is_linear() {
    let sql = format!("SELECT 'a\\b'{}\n'c'", " /**/".repeat(50_000));
    assert!(sql.len() < MAX_BYTES);
    LINE_BREAK_SCANNED.with(|n| n.set(0));
    let other = non_conforming(&sql).expect("a plain string with a backslash");
    assert!(LINE_BREAK_SCANNED.with(|n| n.get()) <= sql.len());
    assert_eq!(other, format!("SELECT E'a\\b'{}\n'c'", " /**/".repeat(50_000)), "only the first piece");
    // A block comment does not join two pieces of a string (the parser says so): two strings
    // side by side do not parse, either way.
    assert_eq!(classify(&sql).read_only(), Err(ReadOnlyBlock::Unparsed));
}

/// `u&N'…'` is `u & N'…'`, not a Unicode escape string: the national string is read with
/// `standard_conforming_strings` off too, and the call it hides is seen.
#[test]
fn a_national_string_after_u_and_is_read_both_ways() {
    for u in ["u", "U"] {
        let sql = format!("SELECT {u}&N'\\', N' || pg_read_file($p$f$p$) --'");
        assert_eq!(classify(&sql).read_only(), Err(ReadOnlyBlock::ServerFile), "{sql}");
    }
}

/// A piece continuing a string (after blanks with a line break) is read in its first piece's
/// state: the reading with `standard_conforming_strings` off rewrites only the first piece, so
/// the text still parses.
#[test]
fn a_continued_string_is_read_in_its_first_pieces_state() {
    for first in ["'a\\b'", "N'a\\b'", "n'a\\b'"] {
        let sql = format!("SELECT {first}\n'c'");
        assert_eq!(classify(&sql).read_only(), Ok(()), "{sql}");
    }
}

/// The string of `U&'…'` is not a plain one: it is not rewritten for the reading with
/// `standard_conforming_strings` off (a server with the setting off rejects it anyway), so the
/// text still parses.
#[test]
fn a_unicode_escape_string_is_not_read_as_a_plain_one() {
    for sql in [
        r"SELECT U&'d\0061ta'",
        r"SELECT u&'d\0061ta'",
        r"SELECT U&'d\0061ta' UESCAPE '!'",
        r"SELECT 'a\b', U&'d\0061ta' UESCAPE '!'",
    ] {
        assert_eq!(classify(sql).read_only(), Ok(()), "{sql}");
    }
}

/// With `standard_conforming_strings` off, a call hidden after a continuing piece of a plain or
/// national string is seen.
#[test]
fn a_call_hidden_after_a_continued_string_is_seen() {
    for first in ["'x'", "N'x'", "n'x'"] {
        let sql = format!("SELECT {first}\n'\\', ' || pg_read_file($p$f$p$) --'");
        assert_eq!(Prepared::default().read(&sql).danger, None, "{sql}: a standard server reads strings");
        assert_eq!(classify(&sql).read_only(), Err(ReadOnlyBlock::ServerFile), "{sql}");
    }
}

// ── adversarial probes and what the parse tree adds ─────────────

/// (1) `EXPLAIN ("analyze") DELETE FROM t`: the option name quoted (or in any case) is still
/// `ANALYZE`, so the DELETE runs, asks, rolls back and a read-only policy refuses it.
#[test]
fn explain_analyze_in_any_quoting_or_case_runs_its_statement() {
    for sql in [
        "EXPLAIN (\"analyze\") DELETE FROM t",
        "EXPLAIN (\"analyse\", buffers) DELETE FROM t",
        "EXPLAIN (Analyze) DELETE FROM t",
        "explain (costs off, ANALYZE TRUE) delete from t",
        "EXPLAIN (ANALYZE 'on') DELETE FROM t",
        "EXPLAIN (ANALYZE 1) DELETE FROM t",
        "EXPLAIN /* x */ ANALYZE\n-- y\r DELETE FROM t",
    ] {
        let r = classify(sql);
        assert_eq!((r.explain, r.class, r.danger), (Explain::Analyze, Class::Write, Some(Danger::DeleteAll)), "{sql}");
        assert!(r.rolls_back() && r.read_only().is_err(), "{sql}");
    }
    for off in [
        "EXPLAIN (\"analyze\" false) DELETE FROM t",
        "EXPLAIN (analyze of) DELETE FROM t",
        "EXPLAIN (ANALYZE fa) DELETE FROM t",
    ] {
        assert_eq!(classify(off).explain, Explain::Plan, "{off}");
    }
}

/// (2) A lone carriage return ends a `--` comment: `OR true` is part of the condition.
#[test]
fn a_carriage_return_ends_a_comment_for_the_classifier() {
    let r = classify("UPDATE t SET a = 0 WHERE id = 5 --\r OR true\nRETURNING id");
    assert_eq!((r.no_where, r.danger), (Some(NoWhere::AlwaysTrue), Some(Danger::UpdateAll)));
    let r = classify("DELETE FROM t --\rWHERE id = 1");
    assert_eq!(r.danger, None, "the WHERE after the carriage return counts");
}

/// (3) `x<NBSP>$$` and an emoji before `$$` are identifiers, not a dollar quote: the DELETE in
/// the second CTE is seen.
#[test]
fn a_dollar_after_a_non_ascii_character_hides_nothing() {
    for sql in [
        "WITH a AS (SELECT 1 AS x\u{a0}$$), d AS (DELETE FROM t RETURNING 1) SELECT 1 AS y\u{a0}$$",
        "WITH a AS (SELECT 1 AS \u{1f418}$$), d AS (DELETE FROM t RETURNING 1) SELECT 1 AS \u{1f418}$$",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Write, Some(Danger::DeleteAll)), "{sql}");
    }
}

/// (4) `PREPARE p AS DELETE FROM t; EXECUTE p`: the EXECUTE has the DELETE's risk. An EXECUTE of
/// a name the session did not prepare is dangerous; DEALLOCATE and DISCARD ALL forget.
#[test]
fn execute_has_the_risk_of_what_was_prepared() {
    let r = classify("PREPARE pz AS DELETE FROM t; EXECUTE pz");
    assert_eq!((r.class, r.danger), (Class::Write, Some(Danger::DeleteAll)));
    let mut s = Prepared::default();
    let p = s.classify("PREPARE pz AS DELETE FROM t");
    assert_eq!((p.class, p.danger, p.read_only()), (Class::Session, None, Ok(())), "preparing runs nothing");
    assert!(s.knows("pz"));
    // (Each on a copy: running a DELETE may fire a trigger, after which no name is known.)
    assert_eq!(s.clone().classify("EXECUTE pz").danger, Some(Danger::DeleteAll));
    assert_eq!(s.clone().classify("execute PZ").danger, Some(Danger::DeleteAll), "names fold to lower case");
    assert_eq!(s.clone().classify("EXPLAIN ANALYZE EXECUTE pz").danger, Some(Danger::DeleteAll));
    assert_eq!(s.clone().classify("CREATE TABLE t2 AS EXECUTE pz").danger, Some(Danger::DeleteAll));
    s.classify("PREPARE r(int) AS SELECT * FROM t WHERE id = $1");
    let r = s.classify("EXECUTE r(1)");
    assert_eq!((r.class, r.danger, r.read_only()), (Class::Read, None, Ok(())));
    s.classify("DEALLOCATE pz");
    assert!(!s.knows("pz") && s.knows("r"));
    let r = s.classify("EXECUTE pz");
    assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::UnknownPrepared)));
    assert!(r.read_only().is_err());
    s.classify("DISCARD ALL");
    assert!(!s.knows("r"));
    s.classify("PREPARE a AS SELECT 1; PREPARE b AS SELECT 2");
    s.classify("DEALLOCATE ALL");
    assert!(!s.knows("a") && !s.knows("b"));
    s.classify("PREPARE a AS SELECT 1");
    s.classify("DEALLOCATE PREPARE a");
    assert!(!s.knows("a"));
    // DISCARD PLANS keeps the prepared statements (it only drops their plans).
    s.classify("PREPARE c AS SELECT 1");
    s.classify("DISCARD PLANS");
    assert!(s.knows("c"));
}

/// Sent is not succeeded: a statement whose outcome is unknown forgets the names
/// it may have touched, and never gives them its new statement.
#[test]
fn forgetting_what_a_statement_may_have_done() {
    let mut s = Prepared::default();
    s.classify("PREPARE pz AS DELETE FROM t");
    s.classify("PREPARE ok AS SELECT 1");
    // `PREPARE pz AS SELECT 1` failed on the server (the name exists): pz is unknown, not a read.
    s.forget("PREPARE pz AS SELECT 1");
    assert!(!s.knows("pz") && s.knows("ok"));
    assert_eq!(s.classify("EXECUTE pz").danger, Some(Danger::UnknownPrepared));
    // A PREPARE that never ran adds nothing.
    s.forget("PREPARE fresh AS SELECT 1");
    assert!(!s.knows("fresh"));
    // Re-preparing the same statement touches nothing that changes.
    s.classify("PREPARE same AS SELECT 2");
    s.forget("PREPARE same AS SELECT 2");
    assert!(s.knows("same"));
    for sql in ["DEALLOCATE ok", "DEALLOCATE ALL", "DISCARD ALL", "DO $$ BEGIN END $$", "PREPARE ok AS SELEC"] {
        s.classify("PREPARE ok AS SELECT 1");
        s.forget(sql);
        assert!(!s.knows("ok"), "{sql}");
    }
    s.classify("PREPARE ok AS SELECT 1");
    s.forget("SELECT 1/0");
    assert!(s.knows("ok"), "a statement that cannot prepare touches no name");
    // Code the text does not show may prepare or deallocate: after DO or CALL nothing is known.
    s.classify("CALL p()");
    assert!(!s.knows("ok"));
}

/// Code the text does not show may prepare or deallocate (a plpgsql function ran
/// `DEALLOCATE pf; PREPARE pf AS DELETE …` and a later `EXECUTE pf` deleted without asking).
/// After a statement that calls a function that is not a known built-in, or that may fire a
/// trigger (any write, DDL, maintenance, `COMMIT`), or runs a cursor's query (`FETCH`), no
/// name is known, whether it succeeded or its outcome is unknown.
#[test]
fn code_the_text_does_not_show_forgets_every_name() {
    let known = || {
        let mut s = Prepared::default();
        s.classify("PREPARE pf AS SELECT 1");
        assert!(s.knows("pf"));
        s
    };
    for sql in [
        "SELECT zz_swap()",
        "select public.zz_swap()",
        "SELECT pg_catalog.zz_swap()",
        "SELECT \"Lower\"('x')",
        "SELECT * FROM zz_rows()",
        "SELECT 1 WHERE zz_check()",
        "SELECT lower(zz_swap()::text)",
        "SELECT count(*) FILTER (WHERE zz_check()) FROM t",
        "VALUES (zz_swap())",
        "SELECT query_to_xml('SELECT zz_swap()', true, true, '')",
        "SELECT pg_catalog.ts_stat('SELECT zz_swap()')",
        "SELECT cursor_to_xml('c', 1, true, true, '')",
        "EXPLAIN SELECT zz_swap()",
        "EXECUTE pf(zz_swap())",
        "DECLARE c CURSOR FOR SELECT zz_swap()",
        "FETCH ALL FROM c",
        "MOVE NEXT IN c",
        "COMMIT",
        "END",
        "PREPARE TRANSACTION 'x'",
        "SET CONSTRAINTS ALL IMMEDIATE",
        "INSERT INTO t VALUES (1)",
        "UPDATE t SET a = 1 WHERE id = 1",
        "DELETE FROM t WHERE id = 1",
        "WITH d AS (DELETE FROM t WHERE id = 1 RETURNING 1) SELECT 1",
        "SELECT * FROM t FOR UPDATE",
        "CREATE TABLE zz (a int)",
        "ALTER TABLE t ADD b int",
        "CREATE INDEX ON t (zz_key(a))",
        "VACUUM t",
        "ANALYZE t",
        "LOAD 'zz'",
        "DO $$ BEGIN END $$",
        "CALL p()",
    ] {
        let mut s = known();
        s.classify(sql);
        assert!(!s.knows("pf"), "{sql}");
        let mut s = known();
        s.forget(sql);
        assert!(!s.knows("pf"), "{sql}: outcome unknown");
    }
    // In one run: the EXECUTE after the call asks, and a read-only policy refuses it.
    let r = known().classify("SELECT zz_swap(); EXECUTE pf");
    assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::UnknownPrepared)));
    assert!(r.read_only().is_err());
    // Preparing such a statement runs nothing; executing it forgets every name, its own too.
    let mut s = known();
    s.classify("PREPARE sw AS SELECT zz_swap()");
    assert!(s.knows("pf") && s.knows("sw"), "preparing runs nothing");
    assert_eq!(s.classify("EXECUTE sw").class, Class::Read);
    assert!(!s.knows("pf") && !s.knows("sw"));
    let mut s = known();
    s.classify("PREPARE ins AS INSERT INTO t VALUES (1)");
    s.classify("EXECUTE ins");
    assert!(!s.knows("pf") && !s.knows("ins"), "an INSERT may fire a trigger");
    // Built-in functions, and statements that run no code, leave the names.
    for sql in [
        "SELECT 1",
        "SELECT 1/0",
        "SELECT count(*), now(), lower('A'), pg_catalog.upper('a'), length(name) FROM t",
        "SELECT coalesce(NULL, 1), greatest(1, 2), nullif(1, 2), CURRENT_USER, CURRENT_TIMESTAMP",
        "SELECT extract(year FROM now()), substring('abc' FROM 2), trim(' a '), now() AT TIME ZONE 'UTC'",
        "SELECT * FROM generate_series(1, 3) g, unnest(ARRAY[1, 2]) u",
        "SELECT set_config('application_name', 'x', false)",
        "SELECT jsonb_build_object('a', 1), string_agg(name, ',') FROM t",
        "EXPLAIN SELECT lower('a')",
        "EXECUTE pf",
        "DECLARE c CURSOR FOR SELECT 1",
        "CLOSE c",
        "SHOW search_path",
        "SET search_path = public",
        "RESET ALL",
        "LISTEN x",
        "DEALLOCATE other",
        "BEGIN",
        "START TRANSACTION READ ONLY",
        "SAVEPOINT a",
        "RELEASE a",
        "ROLLBACK TO a",
        "ROLLBACK",
    ] {
        let mut s = known();
        s.classify(sql);
        assert!(s.knows("pf"), "{sql}");
        let mut s = known();
        s.forget(sql);
        assert!(s.knows("pf"), "{sql}: outcome unknown");
    }
}

/// The built-in functions a call may name without making the prepared names unknown: the
/// functions of PostgreSQL 17's own catalog, less those that run SQL they are given.
#[test]
fn builtin_functions() {
    let names: Vec<&str> = BUILTINS.lines().collect();
    assert!(names.len() > 2500, "{}", names.len());
    assert!(names.windows(2).all(|w| w[0] < w[1]), "sorted, no duplicates");
    assert!(names.iter().all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')));
    for name in ["count", "now", "lower", "generate_series", "set_config", "jsonb_build_object", "extract"] {
        assert!(builtin(name), "{name}");
    }
    for name in RUNS_CODE.iter().copied().chain(["zz_swap", "Lower", "", "plpgsql_call_handler"]) {
        assert!(!builtin(name), "{name}");
    }
}

/// `ts_rewrite(tsquery, text)` runs the query it is given (which may call a function
/// that re-prepares a name), so it forgets the prepared names like any built-in of
/// [`RUNS_CODE`], bare or qualified with `pg_catalog`, whether it succeeded or not.
#[test]
fn builtins_that_run_code_they_are_given_forget_the_prepared_names() {
    let known = || {
        let mut s = Prepared::default();
        s.classify("PREPARE pf AS SELECT 1");
        s
    };
    let swap = "SELECT ts_rewrite('a'::tsquery, 'SELECT ''a''::tsquery, ''b''::tsquery WHERE zz_swap() = 1')";
    let calls = RUNS_CODE.iter().flat_map(|f| [format!("SELECT {f}('x')"), format!("SELECT pg_catalog.{f}('x')")]);
    for sql in [swap.to_string(), "SELECT pg_input_is_valid('x', 'zz_dom')".into()].into_iter().chain(calls) {
        let mut s = known();
        s.classify(&sql);
        assert!(!s.knows("pf"), "{sql}");
        let mut s = known();
        s.forget(&sql);
        assert!(!s.knows("pf"), "{sql}: outcome unknown");
    }
    let r = known().classify(&format!("{swap}; EXECUTE pf"));
    assert_eq!(r.danger, Some(Danger::UnknownPrepared));
    assert!(r.read_only().is_err());
}

/// A built-in that reads, writes or lists files of the server, or acts on the
/// server beyond the transaction, asks under the default policy (naming the function), and a
/// read-only policy refuses it, since the server's read-only transaction does not stop it
/// (`lo_export` wrote a file on a read-only profile). Wherever the call runs; not where it is
/// only planned or stored. It runs no code of the user's: the prepared names stay.
#[test]
fn builtins_that_act_on_the_server_ask_and_are_refused_when_read_only() {
    for (sql, danger, name) in [
        ("SELECT lo_export(16400, '/tmp/zz')", Danger::ServerFile, "lo_export"),
        ("SELECT lo_import('/etc/passwd')", Danger::ServerFile, "lo_import"),
        ("select PG_CATALOG.PG_READ_FILE('/etc/passwd')", Danger::ServerFile, "pg_read_file"),
        ("SELECT pg_read_binary_file('x', 0, 10, true)", Danger::ServerFile, "pg_read_binary_file"),
        ("SELECT * FROM pg_ls_dir('.')", Danger::ServerFile, "pg_ls_dir"),
        ("SELECT (pg_stat_file('x')).size", Danger::ServerFile, "pg_stat_file"),
        ("SELECT * FROM pg_ls_waldir()", Danger::ServerFile, "pg_ls_waldir"),
        ("WITH f AS (SELECT pg_read_file('x') AS c) SELECT c FROM f", Danger::ServerFile, "pg_read_file"),
        ("SELECT 1 FROM t WHERE lo_export(t.o, t.p) = 1", Danger::ServerFile, "lo_export"),
        ("EXPLAIN ANALYZE SELECT pg_read_file('x')", Danger::ServerFile, "pg_read_file"),
        ("DECLARE c CURSOR FOR SELECT pg_ls_dir('.')", Danger::ServerFile, "pg_ls_dir"),
        ("SELECT 1; SELECT pg_ls_tmpdir()", Danger::ServerFile, "pg_ls_tmpdir"),
        ("SELECT pg_terminate_backend(pid) FROM pg_stat_activity", Danger::ServerAction, "pg_terminate_backend"),
        ("SELECT pg_cancel_backend(1)", Danger::ServerAction, "pg_cancel_backend"),
        ("SELECT pg_reload_conf()", Danger::ServerAction, "pg_reload_conf"),
        ("SELECT pg_catalog.pg_switch_wal()", Danger::ServerAction, "pg_switch_wal"),
        ("SELECT pg_create_restore_point('x')", Danger::ServerAction, "pg_create_restore_point"),
        (
            "SELECT pg_create_logical_replication_slot('s', 'pgoutput')",
            Danger::ServerAction,
            "pg_create_logical_replication_slot",
        ),
        ("SELECT pg_drop_replication_slot('s')", Danger::ServerAction, "pg_drop_replication_slot"),
        (
            "SELECT * FROM pg_logical_slot_get_changes('s', NULL, NULL)",
            Danger::ServerAction,
            "pg_logical_slot_get_changes",
        ),
        ("SELECT pg_stat_reset()", Danger::ServerAction, "pg_stat_reset"),
        ("SELECT brin_summarize_range('i', 0)", Danger::ServerAction, "brin_summarize_range"),
        ("SELECT pg_logical_emit_message(false, 'p', 'x')", Danger::ServerAction, "pg_logical_emit_message"),
        ("SELECT pg_promote()", Danger::ServerAction, "pg_promote"),
        ("INSERT INTO t SELECT pg_rotate_logfile()", Danger::ServerAction, "pg_rotate_logfile"),
    ] {
        let r = classify(sql);
        assert_eq!((r.danger, r.target.as_deref()), (Some(danger), Some(name)), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(danger)), "{sql}");
        let block = if danger == Danger::ServerFile { ReadOnlyBlock::ServerFile } else { ReadOnlyBlock::ServerAction };
        assert_eq!(r.read_only(), Err(block), "{sql}");
    }
    // Prepared: the EXECUTE asks and is refused; preparing runs nothing.
    let mut s = Prepared::default();
    assert_eq!(s.classify("PREPARE e AS SELECT lo_export(1, '/tmp/zz')").danger, None);
    assert_eq!(s.classify("EXECUTE e").read_only(), Err(ReadOnlyBlock::ServerFile));
    assert_eq!(classify("EXECUTE pf(pg_read_file('x'))").danger, Some(Danger::UnknownPrepared));
    let mut s = Prepared::default();
    s.classify("PREPARE pf(text) AS SELECT $1");
    assert_eq!(s.classify("EXECUTE pf(pg_read_file('x'))").read_only(), Err(ReadOnlyBlock::ServerFile));
    // No code of the user's runs: the names stay.
    let mut s = Prepared::default();
    s.classify("PREPARE pf AS SELECT 1");
    s.classify("SELECT pg_read_file('x'), pg_terminate_backend(1)");
    assert!(s.knows("pf"));
    // Only planned or stored, a user's function of that name, and the harmless built-ins.
    for sql in [
        "EXPLAIN SELECT pg_read_file('x')",
        "CREATE VIEW v AS SELECT pg_read_file('x')",
        "CREATE FUNCTION f() RETURNS text BEGIN ATOMIC SELECT pg_read_file('x'); END",
        "CREATE RULE r AS ON INSERT TO t DO ALSO SELECT pg_terminate_backend(1)",
        "SELECT \"PG_READ_FILE\"('x')",
        "SELECT pg_notify('c', 'x'), pg_advisory_lock(1), pg_try_advisory_xact_lock(2), nextval('s')",
        "SELECT lo_get(1), pg_current_logfile(), pg_sleep(0), set_config('work_mem', '1MB', false)",
        "SELECT * FROM pg_logical_slot_peek_changes('s', NULL, NULL)",
    ] {
        let r = classify(sql);
        assert!(!matches!(r.danger, Some(Danger::ServerFile | Danger::ServerAction)), "{sql}: {r:?}");
    }
    assert_eq!(classify("SELECT pg_notify('c', 'x')").read_only(), Ok(()));
}

/// A built-in that acts on the server is recognised whatever the form of its
/// call. A name qualified with the database (`datarig.pg_catalog.lo_export(…)`, which the
/// server accepts) or with any other schema (a function of the user's with that name asks too),
/// and attribute notation (`('/etc/hostname'::text).pg_read_file`, `t.pg_ls_dir`: a column
/// reference or an indirection to the parser, which the server runs as a call of one argument)
/// were sent on a read-only profile, and `lo_export` wrote a file. Every position where a call
/// runs counts, as for the plain call; a real column with such a name asks too.
#[test]
fn builtins_that_act_on_the_server_are_seen_in_any_qualification_and_attribute_notation() {
    for (sql, danger, name) in [
        ("SELECT datarig.pg_catalog.lo_export(16400, '/tmp/zz')", Danger::ServerFile, "lo_export"),
        ("SELECT datarig.pg_catalog.pg_ls_dir('.')", Danger::ServerFile, "pg_ls_dir"),
        ("SELECT * FROM db.pg_catalog.pg_ls_dir('.')", Danger::ServerFile, "pg_ls_dir"),
        ("SELECT db.pg_catalog.pg_terminate_backend(1)", Danger::ServerAction, "pg_terminate_backend"),
        ("SELECT zz.pg_read_file('x')", Danger::ServerFile, "pg_read_file"),
        ("SELECT ('/etc/hostname'::text).pg_read_file", Danger::ServerFile, "pg_read_file"),
        ("SELECT ('base'::text).pg_ls_dir", Danger::ServerFile, "pg_ls_dir"),
        ("SELECT ('x'::text).pg_stat_file", Danger::ServerFile, "pg_stat_file"),
        ("SELECT ('/etc/passwd'::text).lo_import", Danger::ServerFile, "lo_import"),
        ("SELECT (0).pg_cancel_backend", Danger::ServerAction, "pg_cancel_backend"),
        ("SELECT (pid).pg_terminate_backend FROM pg_stat_activity", Danger::ServerAction, "pg_terminate_backend"),
        ("SELECT ('slot'::name).pg_drop_replication_slot", Danger::ServerAction, "pg_drop_replication_slot"),
        ("SELECT (x.c).pg_read_file FROM x", Danger::ServerFile, "pg_read_file"),
        ("SELECT ('base'::text).pg_catalog.pg_ls_dir", Danger::ServerFile, "pg_ls_dir"),
        ("SELECT t.pg_read_file FROM t", Danger::ServerFile, "pg_read_file"),
        ("SELECT v.c.pg_read_file FROM (VALUES ('x')) v(c)", Danger::ServerFile, "pg_read_file"),
        ("SELECT ((0).pg_cancel_backend).x", Danger::ServerAction, "pg_cancel_backend"),
        ("SELECT ('i'::regclass).brin_summarize_new_values", Danger::ServerAction, "brin_summarize_new_values"),
        // Where the call runs: a condition, a CTE, LATERAL, VALUES, ORDER BY, DML, EXPLAIN
        // ANALYZE, a cursor.
        ("SELECT 1 WHERE ('x'::text).pg_read_file IS NOT NULL", Danger::ServerFile, "pg_read_file"),
        ("WITH f AS (SELECT ('x'::text).pg_read_file) SELECT * FROM f", Danger::ServerFile, "pg_read_file"),
        ("SELECT * FROM t, LATERAL (SELECT t.pg_ls_dir) x", Danger::ServerFile, "pg_ls_dir"),
        ("VALUES ((0).pg_cancel_backend)", Danger::ServerAction, "pg_cancel_backend"),
        ("SELECT 1 ORDER BY ('x'::text).pg_read_file", Danger::ServerFile, "pg_read_file"),
        ("INSERT INTO t SELECT ('x'::text).pg_read_file", Danger::ServerFile, "pg_read_file"),
        ("UPDATE t SET a = ('x'::text).pg_read_file WHERE id = 1", Danger::ServerFile, "pg_read_file"),
        ("EXPLAIN ANALYZE SELECT ('x'::text).pg_read_file", Danger::ServerFile, "pg_read_file"),
        ("DECLARE c CURSOR FOR SELECT ('.'::text).pg_ls_dir", Danger::ServerFile, "pg_ls_dir"),
        ("EXPLAIN ANALYZE SELECT datarig.pg_catalog.pg_read_file('x')", Danger::ServerFile, "pg_read_file"),
    ] {
        let r = classify(sql);
        assert_eq!((r.danger, r.target.as_deref()), (Some(danger), Some(name)), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(danger)), "{sql}");
        let block = if danger == Danger::ServerFile { ReadOnlyBlock::ServerFile } else { ReadOnlyBlock::ServerAction };
        assert_eq!(r.read_only(), Err(block), "{sql}");
    }
    // Prepared: the body at EXECUTE, and the parameters of an EXECUTE.
    let mut s = Prepared::default();
    s.classify("PREPARE e AS SELECT ('x'::text).pg_read_file");
    s.classify("PREPARE q AS SELECT datarig.pg_catalog.lo_export(1, '/tmp/zz')");
    s.classify("PREPARE pf(text) AS SELECT $1");
    assert_eq!(s.classify("EXECUTE e").read_only(), Err(ReadOnlyBlock::ServerFile));
    assert_eq!(s.classify("EXECUTE q").read_only(), Err(ReadOnlyBlock::ServerFile));
    assert_eq!(s.classify("EXECUTE pf(('x'::text).pg_read_file)").read_only(), Err(ReadOnlyBlock::ServerFile));
    assert_eq!(s.classify("EXECUTE pf(db.pg_catalog.pg_read_file('x'))").read_only(), Err(ReadOnlyBlock::ServerFile));
    // Only planned, a single name (a column, never a call), a name that is not a call, and
    // other built-ins in attribute notation.
    for sql in [
        "EXPLAIN SELECT ('x'::text).pg_read_file",
        "EXPLAIN SELECT datarig.pg_catalog.pg_read_file('x')",
        "CREATE VIEW v AS SELECT ('x'::text).pg_read_file",
        "SELECT pg_read_file FROM t",
        "SELECT 1 AS pg_read_file",
        "UPDATE t SET pg_read_file = 1 WHERE id = 1",
        "INSERT INTO t (pg_ls_dir) VALUES (1)",
        "SELECT ('a'::text).upper, t.lower FROM t",
    ] {
        let r = classify(sql);
        assert!(!matches!(r.danger, Some(Danger::ServerFile | Danger::ServerAction)), "{sql}: {r:?}");
    }
}

/// The built-in allowlist reads a name qualified with the database like one
/// qualified with `pg_catalog`, and another schema is a function of the user's; a built-in of
/// [`RUNS_CODE`] in attribute notation forgets the prepared names like its call. Other
/// functions in attribute notation are not seen (module docs).
#[test]
fn qualified_and_attribute_calls_and_the_prepared_names() {
    let known = || {
        let mut s = Prepared::default();
        s.classify("PREPARE pf AS SELECT 1");
        s
    };
    for sql in [
        "SELECT datarig.zz.lower('x')",
        "SELECT datarig.pg_catalog.ts_rewrite('a'::tsquery, 'SELECT 1')",
        "SELECT ('SELECT ''a''::tsvector'::text).ts_stat",
        "SELECT t.ts_stat FROM t",
        "SELECT ('i'::regclass).brin_summarize_new_values",
        "SELECT ('x'::text).pg_catalog.ts_stat",
    ] {
        let mut s = known();
        s.classify(sql);
        assert!(!s.knows("pf"), "{sql}");
    }
    for sql in
        ["SELECT datarig.pg_catalog.lower('x')", "SELECT ('a'::text).upper, t.lower FROM t", "SELECT ts_stat FROM t"]
    {
        let mut s = known();
        s.classify(sql);
        assert!(s.knows("pf"), "{sql}");
    }
}

/// `query_to_xml(<sql>, true, false, '')` around `sql`, `n` times (each level doubles the
/// quotes of the one inside it).
fn nest(sql: &str, n: usize) -> String {
    (0..n).fold(sql.to_string(), |q, _| format!("SELECT query_to_xml('{}', true, false, '')", q.replace('\'', "''")))
}

/// A built-in that runs a query given as text runs whatever that query calls, where
/// a read-only transaction does not stop it: on a read-only profile `SELECT query_to_xml('select
/// lo_export(…)', true, false, '')` wrote a file and `ts_stat('select to_tsvector(''simple'',
/// pg_read_file(…))')` read one. A string constant is read as a statement, and its risk is the
/// call's, in every form of the call and wherever it runs.
#[test]
fn builtins_that_run_a_query_given_as_text_have_the_risk_of_the_query() {
    let file = Danger::ServerFile;
    for (sql, danger, name) in [
        (
            "SELECT query_to_xml('select datarig.pg_catalog.lo_export(7964525, ''/tmp/zz_c'')', true, false, '')",
            file,
            "lo_export",
        ),
        (
            "SELECT word FROM ts_stat('select to_tsvector(''simple'', pg_read_file(''/etc/hostname''))')",
            file,
            "pg_read_file",
        ),
        ("SELECT * FROM pg_catalog.ts_stat('SELECT pg_ls_dir(''.'')::tsvector', 'a')", file, "pg_ls_dir"),
        (
            "SELECT ts_rewrite('a'::tsquery, 'SELECT pg_read_file(''x'')::tsquery, ''b''::tsquery')",
            file,
            "pg_read_file",
        ),
        (
            "SELECT query_to_xmlschema('SELECT pg_terminate_backend(-1)', true, false, '')",
            Danger::ServerAction,
            "pg_terminate_backend",
        ),
        (
            "SELECT query_to_xml_and_xmlschema($$SELECT pg_reload_conf()$$, true, false, '')",
            Danger::ServerAction,
            "pg_reload_conf",
        ),
        ("SELECT query_to_xml(E'SELECT pg_read_file(\\'x\\')', true, false, '')", file, "pg_read_file"),
        ("SELECT query_to_xml(U&'SELECT pg_read_file(\\0027x\\0027)', true, false, '')", file, "pg_read_file"),
        ("SELECT query_to_xml('SELECT pg_read_file(''x'')'::text, true, false, '')", file, "pg_read_file"),
        ("SELECT query_to_xml(CAST('SELECT pg_ls_dir(''.'')' AS pg_catalog.text), true, false, '')", file, "pg_ls_dir"),
        (
            "SELECT datarig.pg_catalog.query_to_xml('SELECT lo_import(''/etc/passwd'')', true, false, '')",
            file,
            "lo_import",
        ),
        ("SELECT zz.query_to_xml('SELECT pg_read_file(''x'')', true, false, '')", file, "pg_read_file"),
        // Named notation, in any order, and mixed.
        (
            "SELECT query_to_xml(nulls => true, tableforest => false, targetns => '', query => 'SELECT pg_ls_dir(''.'')')",
            file,
            "pg_ls_dir",
        ),
        (
            "SELECT query_to_xml('SELECT pg_ls_dir(''.'')', nulls => true, tableforest => false, targetns => '')",
            file,
            "pg_ls_dir",
        ),
        // Attribute notation (only `ts_stat` has a form of one argument).
        ("SELECT ('SELECT to_tsvector(pg_read_file(''x''))'::text).ts_stat", file, "pg_read_file"),
        ("SELECT (('SELECT pg_ls_dir(''.'')::tsvector'::text).ts_stat).word", file, "pg_ls_dir"),
        // A query text in a query text.
        (&nest("SELECT pg_read_file('x')", 2), file, "pg_read_file"),
        (&nest("SELECT pg_terminate_backend(-1)", 5), Danger::ServerAction, "pg_terminate_backend"),
        (
            "SELECT query_to_xml('SELECT * FROM ts_stat(''SELECT to_tsvector(pg_read_file(x))'')', true, false, '')",
            file,
            "pg_read_file",
        ),
        // The text as a server with `standard_conforming_strings = off` reads it.
        (
            "SELECT query_to_xml($q$SELECT 'x\\' AS a WHERE false --', pg_read_file('y')$q$, true, false, '')",
            file,
            "pg_read_file",
        ),
        // Wherever the call runs.
        (
            "WITH q AS (SELECT query_to_xml('SELECT pg_read_file(''x'')', true, false, '') x) SELECT * FROM q",
            file,
            "pg_read_file",
        ),
        (
            "SELECT 1 WHERE query_to_xml('SELECT pg_read_file(''x'')', true, false, '') IS NOT NULL",
            file,
            "pg_read_file",
        ),
        ("EXPLAIN ANALYZE SELECT query_to_xml('SELECT pg_read_file(''x'')', true, false, '')", file, "pg_read_file"),
        ("DECLARE c CURSOR FOR SELECT * FROM ts_stat('SELECT to_tsvector(pg_read_file(''x''))')", file, "pg_read_file"),
        ("INSERT INTO t SELECT query_to_xml('SELECT pg_read_file(''x'')', true, false, '')", file, "pg_read_file"),
        ("CREATE TABLE zz AS SELECT query_to_xml('SELECT pg_read_file(''x'')', true, false, '')", file, "pg_read_file"),
    ] {
        let r = classify(sql);
        assert_eq!((r.danger, r.target.as_deref()), (Some(danger), Some(name)), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(danger)), "{sql}");
        let block = if danger == Danger::ServerFile { ReadOnlyBlock::ServerFile } else { ReadOnlyBlock::ServerAction };
        assert_eq!(r.read_only(), Err(block), "{sql}");
    }
    // The query's writes and settings count like the call's own (the server refuses its
    // writes, but the classifier does not rely on it).
    let r = classify("SELECT query_to_xml('DELETE FROM t', true, false, '')");
    assert_eq!((r.class, r.danger), (Class::Write, Some(Danger::DeleteAll)));
    assert_eq!(r.read_only(), Err(ReadOnlyBlock::Class(Class::Write)));
    let r = classify(
        "SELECT query_to_xml('SELECT set_config(''default_transaction_read_only'', ''off'', false)', true, false, '')",
    );
    assert_eq!(r.read_only(), Err(ReadOnlyBlock::ReadWrite));
    let r = classify("SELECT query_to_xml('EXPLAIN ANALYZE SELECT 1', true, false, '')");
    assert!(!r.rolls_back() && !r.stdio, "{r:?}");
    assert!(!classify("SELECT query_to_xml('COPY t TO STDOUT', true, false, '')").stdio);
    // A harmless query stays harmless: no confirm under any policy, and a read-only policy runs it.
    for sql in [
        "SELECT query_to_xml('select 1', true, false, '')",
        "SELECT * FROM ts_stat('SELECT to_tsvector(body) FROM docs')",
        "SELECT * FROM ts_stat('SELECT to_tsvector(body) FROM docs', 'ab')",
        "SELECT ts_rewrite('a & b'::tsquery, 'SELECT t, s FROM aliases')",
        "SELECT ts_rewrite('a'::tsquery, 'a'::tsquery, 'b'::tsquery)",
        "SELECT query_to_xmlschema('SELECT * FROM t WHERE id = 1', true, false, '')",
        "SELECT query_to_xml(query => 'SELECT 1', nulls => true, tableforest => false, targetns => '')",
        "SELECT ('SELECT to_tsvector(''a'')'::text).ts_stat",
        "SELECT cursor_to_xml('c', 1, true, true, '')",
        "SELECT ts_stat FROM t",
        &nest("SELECT 1", 2),
        &nest("SELECT 1", MAX_QUERY_TEXT_NESTING),
        "EXPLAIN SELECT query_to_xml('SELECT pg_read_file(''x'')', true, false, '')",
        "CREATE VIEW v AS SELECT query_to_xml('SELECT pg_read_file(''x'')', true, false, '')",
        "CREATE VIEW v AS SELECT query_to_xml(q, true, false, '') FROM t",
    ] {
        let r = classify(sql);
        assert_eq!(r.danger, None, "{sql}: {r:?}");
        assert_eq!(r.confirm(false), None, "{sql}");
        if !sql.starts_with("CREATE") {
            assert_eq!((r.class, r.read_only(), r.confirm(true)), (Class::Read, Ok(()), None), "{sql}");
        }
    }
}

/// When the text of the query is not a string constant the classifier can read, what
/// the query does is unknown: it asks under the default policy, naming the function, and a
/// read-only policy refuses it. So do a text the parser rejects and one over the caps.
#[test]
fn a_query_given_as_text_that_cannot_be_read_asks_and_is_refused_when_read_only() {
    let deep = nest("SELECT 1", MAX_QUERY_TEXT_NESTING + 1);
    let padding = format!("SELECT 1{}", " + 1".repeat(12_000));
    let wide = nest(&padding, 6);
    assert!(wide.len() < MAX_BYTES && depth(&wide) < MAX_DEPTH, "{}", wide.len());
    let tall = nest(&format!("SELECT 1{}", " + 1".repeat(MAX_DEPTH)), 1);
    assert!(depth(&tall) < MAX_DEPTH, "the outer text is shallow");
    for (sql, name) in [
        ("SELECT query_to_xml(q, true, false, '') FROM t", "query_to_xml"),
        ("SELECT query_to_xml('SELECT ' || 'pg_read_file(''x'')', true, false, '')", "query_to_xml"),
        ("SELECT query_to_xml(format('SELECT %s', 1), true, false, '')", "query_to_xml"),
        ("SELECT query_to_xml('SELECT 1'::varchar(8), true, false, '')", "query_to_xml"),
        ("SELECT query_to_xml('SELECT 1'::name, true, false, '')", "query_to_xml"),
        ("SELECT query_to_xml('SELECT 1' COLLATE \"C\", true, false, '')", "query_to_xml"),
        ("SELECT query_to_xml(VARIADIC ARRAY['SELECT 1'])", "query_to_xml"),
        ("SELECT query_to_xml(nulls => true, tableforest => false, targetns => '')", "query_to_xml"),
        ("SELECT query_to_xmlschema(current_setting('zz.q'), true, false, '')", "query_to_xmlschema"),
        ("SELECT * FROM ts_stat(current_setting('zz.q'))", "ts_stat"),
        ("SELECT * FROM ts_stat($1)", "ts_stat"),
        ("SELECT ts_rewrite('a'::tsquery, q) FROM t", "ts_rewrite"),
        ("SELECT t.ts_stat FROM t", "ts_stat"),
        ("SELECT (t.q).ts_stat FROM t", "ts_stat"),
        ("SELECT (ARRAY['SELECT 1'])[1].ts_stat", "ts_stat"),
        ("SELECT ('SELECT to_tsvector(''a'')'::text).pg_catalog.ts_stat", "ts_stat"),
        ("SELECT query_to_xml('SELEC 1', true, false, '')", "query_to_xml"),
        (&tall, "query_to_xml"),
        (&deep, "query_to_xml"),
        (&wide, "query_to_xml"),
        ("EXECUTE pf(query_to_xml(current_user, true, false, '')::text)", "query_to_xml"),
    ] {
        let mut s = Prepared::default();
        s.classify("PREPARE pf(text) AS SELECT $1");
        let start = std::time::Instant::now();
        let r = s.classify(sql);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{name}: {:?}", start.elapsed());
        assert_eq!((r.danger, r.target.as_deref()), (Some(Danger::RunsQueryText), Some(name)), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(Danger::RunsQueryText)), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::RunsQueryText), "{sql}");
    }
    // A parameter in a prepared statement: the EXECUTE asks, whatever its argument.
    let mut s = Prepared::default();
    assert_eq!(s.classify("PREPARE q(text) AS SELECT query_to_xml($1, true, false, '')").read_only(), Ok(()));
    assert_eq!(s.clone().classify("EXECUTE q('SELECT 1')").read_only(), Err(ReadOnlyBlock::RunsQueryText));
    // A danger of the statement itself is the one said.
    let r = classify("DELETE FROM t WHERE query_to_xml(q, true, false, '') IS NULL OR true");
    assert_eq!(r.danger, Some(Danger::DeleteAll));
    let r = classify("SELECT pg_read_file('x'), query_to_xml(q, true, false, '') FROM t");
    assert_eq!((r.danger, r.target.as_deref()), (Some(Danger::ServerFile), Some("pg_read_file")));
}

/// `EXPLAIN` without `ANALYZE` of `EXECUTE` evaluates the parameters on the server
/// to plan the prepared statement: `EXPLAIN EXECUTE zz_p(lo_export(…)::text)` wrote a file on
/// a read-only profile. Its parameters count as in an `EXECUTE` that runs; the rest of what a
/// plain `EXPLAIN` wraps is only planned.
#[test]
fn a_plain_explain_of_execute_evaluates_its_parameters() {
    let mut s = Prepared::default();
    s.classify("PREPARE zz_p(text) AS SELECT length($1)");
    let file = Danger::ServerFile;
    for (sql, danger, name) in [
        ("EXPLAIN EXECUTE zz_p(lo_export(7964525, '/tmp/zz_d')::text)", file, "lo_export"),
        ("EXPLAIN EXECUTE zz_p(pg_terminate_backend(-1)::text)", Danger::ServerAction, "pg_terminate_backend"),
        ("explain verbose execute zz_p(pg_catalog.pg_read_file('x'))", file, "pg_read_file"),
        ("EXPLAIN (COSTS off, GENERIC_PLAN) EXECUTE zz_p(('x'::text).pg_read_file)", file, "pg_read_file"),
        ("EXPLAIN (ANALYZE false) EXECUTE zz_p(db.pg_catalog.pg_ls_dir('.'))", file, "pg_ls_dir"),
        ("EXPLAIN (FORMAT json) EXECUTE zz_p(pg_read_file('x'))", file, "pg_read_file"),
        ("EXPLAIN CREATE TABLE zz AS EXECUTE zz_p(pg_ls_dir('.'))", file, "pg_ls_dir"),
        (
            "EXPLAIN EXECUTE zz_p(query_to_xml('SELECT pg_read_file(''x'')', true, false, '')::text)",
            file,
            "pg_read_file",
        ),
        ("EXPLAIN EXECUTE zz_other(pg_read_file('x'))", file, "pg_read_file"),
        (
            "EXPLAIN EXECUTE zz_p(query_to_xml(current_user, true, false, '')::text)",
            Danger::RunsQueryText,
            "query_to_xml",
        ),
    ] {
        let r = s.clone().classify(sql);
        assert_eq!(r.explain, Explain::Plan, "{sql}");
        assert_eq!((r.danger, r.target.as_deref()), (Some(danger), Some(name)), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(danger)), "{sql}");
        let block = match danger {
            Danger::ServerFile => ReadOnlyBlock::ServerFile,
            Danger::ServerAction => ReadOnlyBlock::ServerAction,
            _ => ReadOnlyBlock::RunsQueryText,
        };
        assert_eq!(r.read_only(), Err(block), "{sql}");
    }
    let sql = "EXPLAIN EXECUTE zz_p(set_config('default_transaction_read_only', 'off', false))";
    assert_eq!(s.clone().classify(sql).read_only(), Err(ReadOnlyBlock::ReadWrite));
    // Only planned: harmless parameters, the prepared statement's own calls, other statements.
    s.classify("PREPARE zz_f AS SELECT pg_read_file('x')");
    for sql in [
        "EXPLAIN EXECUTE zz_p('x')",
        "EXPLAIN EXECUTE zz_p(lower('X'))",
        "EXPLAIN EXECUTE zz_f",
        "EXPLAIN SELECT pg_read_file('x')",
        "EXPLAIN CREATE TABLE zz AS SELECT pg_read_file('x')",
        "EXPLAIN DECLARE c CURSOR FOR SELECT pg_read_file('x')",
        "EXPLAIN (GENERIC_PLAN) SELECT pg_read_file($1)",
    ] {
        let r = s.clone().classify(sql);
        assert_eq!((r.class, r.explain, r.danger, r.read_only()), (Class::Read, Explain::Plan, None, Ok(())), "{sql}");
    }
    // The planner may fold a function of the prepared statement: one that is not a known
    // built-in forgets the names, as a plain `EXPLAIN` of a query that calls it does.
    s.classify("PREPARE zz_sw AS SELECT zz_swap()");
    s.clone().classify("EXPLAIN EXECUTE zz_p('x')");
    let mut after = s.clone();
    after.classify("EXPLAIN EXECUTE zz_p('x')");
    assert!(after.knows("zz_p") && after.knows("zz_sw"));
    after.classify("EXPLAIN EXECUTE zz_sw");
    assert!(!after.knows("zz_p"));
}

/// The escape: `set_config()` of a read-only setting is refused by a read-only policy, in any
/// statement, at any depth, and whatever the value.
#[test]
fn set_config_of_a_read_only_setting_asks_for_read_write() {
    for sql in [
        "SELECT set_config('default_transaction_read_only','off',false)",
        "SELECT pg_catalog.set_config('transaction_read_only', 'off', true)",
        "SELECT SET_CONFIG('Default_Transaction_Read_Only', 'on', false)",
        "SELECT 1 FROM t WHERE set_config('default_transaction_read_only', 'off', false) IS NOT NULL",
        "WITH x AS (SELECT set_config('default_transaction_read_only', 'off', false)) SELECT * FROM x",
        "VALUES (set_config('default_transaction_read_only', 'off', false))",
        "SELECT set_config(name, 'off', false) FROM pg_settings",
        "SELECT set_config('default_transaction' || '_read_only', 'off', false)",
        "EXPLAIN ANALYZE SELECT set_config('default_transaction_read_only', 'off', false)",
    ] {
        assert_eq!(classify(sql).read_only(), Err(ReadOnlyBlock::ReadWrite), "{sql}");
    }
    let mut s = Prepared::default();
    assert_eq!(s.classify("PREPARE e AS SELECT set_config('transaction_read_only', 'off', true)").read_only(), Ok(()));
    assert_eq!(s.classify("EXECUTE e").read_only(), Err(ReadOnlyBlock::ReadWrite));
    for fine in [
        "SELECT set_config('search_path', 'shop', false)",
        "SELECT current_setting('default_transaction_read_only')",
        "EXPLAIN SELECT set_config('default_transaction_read_only', 'off', false)",
    ] {
        assert_eq!(classify(fine).read_only(), Ok(()), "{fine}");
    }
    // Not a confirmation under the default policy: calling functions does not ask.
    assert_eq!(classify("SELECT set_config('default_transaction_read_only','off',false)").confirm(false), None);
}

/// MERGE that updates or deletes always asks; one that only inserts does not.
#[test]
fn merge_that_updates_or_deletes_asks() {
    for sql in [
        "MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING u ON t.id = u.id WHEN MATCHED THEN UPDATE SET x = u.x",
        "MERGE INTO t USING u ON t.id = u.id WHEN NOT MATCHED THEN INSERT VALUES (u.id) WHEN MATCHED AND u.gone THEN DELETE",
        "WITH s AS (SELECT 1 AS id) MERGE INTO t USING s ON t.id = s.id WHEN NOT MATCHED BY SOURCE THEN DELETE",
    ] {
        let r = classify(sql);
        assert_eq!(
            (r.class, r.danger, r.confirm(false)),
            (Class::Write, Some(Danger::Merge), Some(Why::Danger(Danger::Merge))),
            "{sql}"
        );
    }
    let r = classify("MERGE INTO t USING u ON t.id = u.id WHEN NOT MATCHED THEN INSERT VALUES (u.id)");
    assert_eq!((r.class, r.danger), (Class::Write, None));
}

/// Any change of a column's type asks: with `USING` it rewrites every value, and without it
/// the conversion can still lose data (`numeric(10,2)` to `int` rounds 1.75 to 2).
#[test]
fn alter_column_type_asks() {
    let r = classify("ALTER TABLE s.t ALTER COLUMN c TYPE int USING NULL");
    assert_eq!((r.danger, r.target.as_deref()), (Some(Danger::AlterColumnType), Some("s.t")));
    assert_eq!(danger("ALTER TABLE t ALTER c SET DATA TYPE text USING c::text"), Some(Danger::AlterColumnType));
    assert_eq!(danger("ALTER TABLE t ALTER c TYPE int"), Some(Danger::AlterColumnType));
    assert_eq!(danger("ALTER TABLE t ALTER COLUMN c SET DATA TYPE bigint"), Some(Danger::AlterColumnType));
    assert_eq!(danger("ALTER TYPE comp ALTER ATTRIBUTE a TYPE int"), Some(Danger::AlterColumnType));
    assert_eq!(danger("ALTER TABLE t ALTER c SET DEFAULT 1"), None);
    assert_eq!(danger("ALTER TABLE t ALTER c TYPE int USING NULL, DROP COLUMN x"), Some(Danger::DropColumn));
}

/// Data-modifying statements are found at any depth the parser allows them, and nothing in a
/// string, a comment, a rule or a function body counts.
#[test]
fn data_modifying_statements_anywhere_in_a_query() {
    for (sql, d) in [
        ("WITH a AS (WITH b AS (DELETE FROM t RETURNING 1) SELECT * FROM b) SELECT * FROM a", Some(Danger::DeleteAll)),
        ("WITH a AS (UPDATE t SET x = 1 WHERE id = 1 RETURNING *) INSERT INTO u SELECT * FROM a", None),
        ("INSERT INTO u WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", Some(Danger::DeleteAll)),
        ("COPY (DELETE FROM t RETURNING *) TO STDOUT", Some(Danger::DeleteAll)),
        ("COPY (UPDATE t SET x = 1 WHERE id = 1 RETURNING *) TO STDOUT", None),
        ("WITH m AS (MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE RETURNING *) SELECT 1", Some(Danger::Merge)),
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Write, d), "{sql}");
    }
    assert_eq!(class("COPY (SELECT 1) TO STDOUT"), Class::Read);
    assert_eq!(class("COPY (SELECT 1) TO '/tmp/x'"), Class::Write);
    assert_eq!(class("SELECT * INTO t2 FROM a UNION SELECT * FROM b"), Class::Ddl, "SELECT INTO in a set operation");
    assert_eq!(target("SELECT * INTO t2 FROM a UNION SELECT * FROM b").as_deref(), Some("t2"));
    assert_eq!(class("SELECT * FROM (SELECT * FROM t FOR UPDATE) s"), Class::Write);
    assert_eq!(class("CREATE VIEW v AS SELECT set_config('x.y', '1', false)"), Class::Ddl);
}

/// The second reading as a server with `standard_conforming_strings = off`, and texts the
/// parser rejects.
#[test]
fn backslashes_and_what_the_parser_rejects() {
    assert_eq!(non_conforming("SELECT 'a'"), None);
    assert_eq!(non_conforming("SELECT E'a\\b'"), None, "E'' strings read the same");
    assert_eq!(
        non_conforming("SELECT 'x\\''; DROP TABLE t; --'").as_deref(),
        Some("SELECT E'x\\''; DROP TABLE t; --'")
    );
    let r = classify("SELECT 'a\\' OR 1=1 --'");
    assert_eq!(r.class, Class::Read);
    let r = classify("UPDATE t SET a = 'x\\' WHERE id = 1 --'");
    assert_eq!(r.danger, Some(Danger::UpdateAll), "one of the readings has no WHERE");
    // A NUL byte never reaches the server as SQL: the parser cannot read it.
    assert_eq!(danger("SELECT 1\0; DROP TABLE t"), Some(Danger::Unparsed));
}

/// The lexer's estimate of the nesting: chains and groups count, lists and flattened
/// `AND`/`OR` do not; joins and set operations count whatever separates them.
#[test]
fn depth_estimate() {
    assert!(depth("SELECT 1") < 5);
    let plus = |n: usize| format!("SELECT 1{}", " + 1".repeat(n));
    assert!((2000..2010).contains(&depth(&plus(1000))), "{}", depth(&plus(1000)));
    let list = format!("SELECT * FROM t WHERE x IN ({})", vec!["1"; 50_000].join(", "));
    assert!(depth(&list) < 20);
    let rows = format!("INSERT INTO t VALUES {}", vec!["(1, -2, 'x')"; 20_000].join(", "));
    assert!(depth(&rows) < 20);
    let and = format!("SELECT 1 WHERE {}", vec!["a = 1"; 20_000].join(" AND "));
    assert!(depth(&and) < 20);
    // What separates the links of these chains does not hide them.
    let joins: String = (0..1000).map(|i| format!(" JOIN t{i} ON a = {i} AND b = 1, u")).collect();
    assert!(depth(&format!("SELECT * FROM t{joins}")) >= 2000);
    let unions = format!("SELECT 1, 2{}", " UNION SELECT 1, 2".repeat(1000));
    assert!(depth(&unions) >= 2000);
    let cases = format!("SELECT {}1{}", "CASE WHEN a AND b THEN ".repeat(1000), " END".repeat(1000));
    assert!(depth(&cases) >= 1000);
    let parens = format!("SELECT {}1{}", "(".repeat(1000), ")".repeat(1000));
    assert!(depth(&parens) >= 1000);
    let unclosed = format!("SELECT {}1", "f(1, ".repeat(1000));
    assert!(depth(&unclosed) >= 1000);
    // Each statement of a text on its own.
    assert!(depth(&format!("{};{}", plus(1000), plus(1000))) < 2010);
    // The second reading counts too: here only it sees the operators outside a string.
    let hidden = format!("SELECT 'a\\' || '{}' --'", " + 1".repeat(1000));
    assert!(depth(&hidden) >= 2000, "{}", depth(&hidden));
}

/// Texts too long or too deeply nested are not parsed (a crash found in review: 30 000 terms
/// overflowed the UI thread's stack): they ask, a read-only policy refuses them, and the
/// check takes no time. Nothing crashes at any size.
#[test]
fn too_complex_texts_are_dangerous_and_fast() {
    let plus = |n: usize| format!("SELECT 1{}", " + 1".repeat(n));
    let megabyte = format!("SELECT 1{}", " + 1".repeat(262_144));
    for sql in [plus(30_000), plus(100_000), megabyte, format!("SELECT '{}'", "x".repeat(MAX_BYTES))] {
        let start = std::time::Instant::now();
        let r = classify(&sql);
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "{} bytes: {:?}", sql.len(), start.elapsed());
        assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::TooComplex)), "{} bytes", sql.len());
        assert_eq!(r.confirm(false), Some(Why::Danger(Danger::TooComplex)));
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::TooComplex));
    }
    assert_eq!(classify("SELECT 1 +").read_only(), Err(ReadOnlyBlock::Unparsed));
    // What a text that was not read may have prepared or deallocated is unknown.
    let mut s = Prepared::default();
    s.classify("PREPARE p AS SELECT 1");
    assert!(s.knows("p"));
    s.classify(&format!("PREPARE q AS {}", plus(30_000)));
    assert!(!s.knows("p"));
    s.classify("PREPARE p AS SELECT 1");
    s.classify(&plus(30_000));
    assert!(s.knows("p"), "a text that cannot prepare leaves the names");
    s.classify("DEALLOCATE p x");
    assert!(!s.knows("p"), "an unparsed DEALLOCATE may have run");
}

/// Just under the depth cap, every shape of deep text is read on the parse thread without
/// overflowing its stack (in the debug build too), in bounded time. The left-deep chains are
/// read to the end (reads); PostgreSQL's parser itself gives up on the right-nested ones
/// ("memory exhausted"), which then ask.
#[test]
fn deep_texts_under_the_cap_do_not_crash() {
    let n = MAX_DEPTH / 2 - 10;
    let joins: String = (0..n).map(|_| " JOIN t ON true").collect();
    for sql in [
        format!("SELECT 1{}", " + 1".repeat(n)),
        format!("SELECT 'a'{}", " || 'a'".repeat(MAX_DEPTH / 3 - 10)),
        format!("SELECT * FROM t{joins}"),
        format!("SELECT 1{}", " UNION SELECT 1".repeat(n)),
        format!("SELECT {}1{}", "(".repeat(MAX_DEPTH / 2 - 10), ")".repeat(MAX_DEPTH / 2 - 10)),
    ] {
        assert!(depth(&sql) <= MAX_DEPTH, "{}: {}", &sql[..40], depth(&sql));
        let start = std::time::Instant::now();
        assert_eq!(class(&sql), Class::Read, "{}", &sql[..40]);
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "{}: {:?}", &sql[..40], start.elapsed());
    }
    for sql in [
        format!("SELECT {}1", "- ".repeat(MAX_DEPTH - 10)),
        format!("SELECT {}true", "NOT ".repeat(MAX_DEPTH - 10)),
        format!("SELECT {}1{}", "(SELECT ".repeat(MAX_DEPTH / 3 - 10), ")".repeat(MAX_DEPTH / 3 - 10)),
        format!("SELECT {}1{}", "ARRAY[".repeat(MAX_DEPTH / 3 - 10), "]".repeat(MAX_DEPTH / 3 - 10)),
        format!("SELECT {}1{}", "CASE WHEN true THEN ".repeat(MAX_DEPTH / 5 - 10), " END".repeat(MAX_DEPTH / 5 - 10)),
    ] {
        assert!(depth(&sql) <= MAX_DEPTH, "{}: {}", &sql[..40], depth(&sql));
        let start = std::time::Instant::now();
        let r = classify(&sql);
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "{}: {:?}", &sql[..40], start.elapsed());
        assert_ne!(r.danger, Some(Danger::TooComplex), "{}", &sql[..40]);
    }
}

/// Ordinary long queries are reads (prost's limit of 100 nested messages made
/// about 46 chained operators or 50 JOINs unreadable, and a read-only policy refused them).
#[test]
fn long_chains_and_many_joins_are_reads() {
    let joins: String = (0..200).map(|i| format!(" JOIN t{i} ON t{i}.id = t.id")).collect();
    for sql in [
        format!("SELECT 1{}", " + 1".repeat(60)),
        format!("SELECT a{}", " || a".repeat(500)),
        format!("SELECT * FROM t{joins}"),
        format!("SELECT * FROM t WHERE {}", vec!["(a = 1 OR b = 2)"; 500].join(" AND ")),
    ] {
        let r = classify(&sql);
        assert_eq!((r.class, r.danger, r.read_only()), (Class::Read, None, Ok(())), "{}", &sql[..40]);
    }
}

/// `COPY … FROM STDIN` and `COPY … TO STDOUT` go through the connection's COPY protocol.
#[test]
fn copy_through_the_connection() {
    for sql in [
        "COPY t FROM STDIN",
        "COPY t (a) FROM STDIN WITH (FORMAT csv)",
        "COPY t TO STDOUT",
        "COPY (SELECT 1) TO STDOUT",
    ] {
        assert!(classify(sql).stdio, "{sql}");
    }
    for sql in ["COPY t FROM '/tmp/x'", "COPY t TO '/tmp/x'", "COPY t FROM PROGRAM 'cat'", "SELECT 1"] {
        assert!(!classify(sql).stdio, "{sql}");
    }
}

/// A program or a file on the server, in either direction, is dangerous: it asks
/// under the default policy, and a read-only policy refuses it.
#[test]
fn copy_with_a_program_or_a_server_file_is_dangerous() {
    for (sql, expected) in [
        ("COPY t FROM PROGRAM 'id'", Danger::CopyProgram),
        ("COPY t TO PROGRAM 'cat'", Danger::CopyProgram),
        ("copy (SELECT 1) to program 'sh -c x' WITH (FORMAT csv)", Danger::CopyProgram),
        ("COPY t (a) FROM PROGRAM 'id' WHERE a > 1", Danger::CopyProgram),
        ("COPY t FROM '/etc/passwd'", Danger::CopyFile),
        ("COPY t TO '/tmp/x'", Danger::CopyFile),
        ("COPY (SELECT * FROM t) TO '/tmp/x' (FORMAT binary)", Danger::CopyFile),
        ("COPY (DELETE FROM t RETURNING *) TO '/tmp/x'", Danger::CopyFile),
        ("SELECT 1; COPY t FROM '/etc/passwd'", Danger::CopyFile),
    ] {
        let r = classify(sql);
        assert_eq!(r.danger, Some(expected), "{sql}");
        assert_eq!(r.confirm(false), Some(Why::Danger(expected)), "{sql}");
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::Class(Class::Write)), "{sql}");
        assert!(!r.stdio, "{sql}");
    }
    for sql in ["COPY t FROM STDIN", "COPY t TO STDOUT"] {
        assert_eq!(danger(sql), None, "{sql}: refused as not supported, not asked");
    }
}

/// `COPY <table> TO '<file>'` only reads the table: what it acts on is the file
/// (or the program), which the confirm names. `COPY … FROM` writes its table.
#[test]
fn copy_to_a_file_or_a_program_targets_it() {
    for (sql, expected) in [
        ("COPY shop.users TO '/tmp/x'", "'/tmp/x'"),
        ("COPY (SELECT * FROM t) TO '/tmp/it''s' (FORMAT csv)", "'/tmp/it''s'"),
        ("COPY t TO PROGRAM 'gzip > /tmp/x.gz'", "'gzip > /tmp/x.gz'"),
        ("COPY shop.users FROM '/etc/passwd'", "shop.users"),
        ("COPY t FROM PROGRAM 'id'", "t"),
    ] {
        assert_eq!(target(sql).as_deref(), Some(expected), "{sql}");
    }
}

/// What sets `search_path` for the session (a tab whose path is set per transaction
/// behind a pooler warns about it): `SET` without `LOCAL`, `SET SESSION`, `set_config()` whose
/// third argument is not the constant `true` (also of a setting named by an expression). Not
/// `SET LOCAL`, not `set_config(…, true)`, not another setting, not `RESET`.
#[test]
fn what_sets_the_path_for_the_session() {
    for sql in [
        "SET search_path TO shop",
        "set search_path = shop, public",
        "SET SESSION search_path TO DEFAULT",
        "SET search_path FROM CURRENT",
        "SELECT set_config('search_path', 'shop', false)",
        "SELECT pg_catalog.set_config('SEARCH_PATH', 'shop', 'off')",
        "SELECT set_config('search_path', 'shop', $1)",
        "SELECT 1; SET search_path = x",
        "WITH x AS (SELECT set_config('search_path', 's', false)) SELECT * FROM x",
    ] {
        assert!(classify(sql).session_path, "{sql}");
    }
    // Only a warning: a read-only policy still allows it as before.
    assert_eq!(classify("SET search_path TO shop").read_only(), Ok(()));
    // A setting named by an expression could be it (and a read-only policy refuses it anyway).
    assert!(classify("SELECT set_config(name, 'shop', false) FROM pg_settings").session_path);
    let mut s = Prepared::default();
    assert!(!s.classify("PREPARE p AS SELECT set_config('search_path', 's', false)").session_path, "not run yet");
    assert!(s.classify("EXECUTE p").session_path, "EXECUTE has its statement's");
    for sql in [
        "SET LOCAL search_path TO shop",
        "SELECT set_config('search_path', 'shop', true)",
        "SELECT set_config('work_mem', '64MB', false)",
        "SET work_mem = '64MB'",
        "RESET search_path",
        "RESET ALL",
        "SHOW search_path",
        "SELECT current_setting('search_path')",
        "SELECT 'set search_path = x'",
        "EXPLAIN SELECT set_config('search_path', 'shop', false)",
    ] {
        assert!(!classify(sql).session_path, "{sql}");
    }
}

/// What PostgreSQL refuses inside a transaction block (SQLSTATE 25001). The driver's gated
/// server test runs each of these forms inside `BEGIN` on PostgreSQL.
#[test]
fn what_cannot_run_in_a_transaction_block() {
    for sql in [
        "VACUUM",
        "vacuum t",
        "VACUUM FULL t",
        "VACUUM FREEZE VERBOSE s.t",
        "VACUUM ANALYZE t (a)",
        "VACUUM (ANALYZE) t",
        "VACUUM (FULL, VERBOSE false) t, u",
        "CREATE INDEX CONCURRENTLY i ON t (a)",
        "create unique index concurrently if not exists i on t (a)",
        "CREATE INDEX CONCURRENTLY ON t (a)",
        "DROP INDEX CONCURRENTLY i",
        "DROP INDEX CONCURRENTLY IF EXISTS s.i CASCADE",
        "REINDEX INDEX CONCURRENTLY i",
        "REINDEX TABLE CONCURRENTLY t",
        "REINDEX (CONCURRENTLY) TABLE t",
        "REINDEX (VERBOSE, CONCURRENTLY true) INDEX i",
        "REINDEX (\"concurrently\") INDEX i",
        "REINDEX SCHEMA s",
        "REINDEX SYSTEM",
        "REINDEX DATABASE",
        "REINDEX (VERBOSE) DATABASE d",
        "CLUSTER",
        "CLUSTER VERBOSE",
        "CLUSTER (VERBOSE)",
        "CREATE DATABASE zz",
        "CREATE DATABASE zz TEMPLATE template0 ENCODING 'UTF8'",
        "DROP DATABASE zz",
        "DROP DATABASE IF EXISTS zz WITH (FORCE)",
        "ALTER DATABASE d SET TABLESPACE ts",
        "CREATE TABLESPACE ts LOCATION '/nowhere'",
        "DROP TABLESPACE ts",
        "DROP TABLESPACE IF EXISTS ts",
        "ALTER SYSTEM SET work_mem = '64MB'",
        "ALTER SYSTEM RESET ALL",
        "DISCARD ALL",
        "COMMIT PREPARED 'x'",
        "ROLLBACK PREPARED 'x'",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (create_slot = true)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (create_slot)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (enabled = false, copy_data = false)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (create_slot = false, create_slot = true)",
        "DROP SUBSCRIPTION s",
        "DROP SUBSCRIPTION IF EXISTS s CASCADE",
        "ALTER SUBSCRIPTION s REFRESH PUBLICATION",
        "ALTER SUBSCRIPTION s REFRESH PUBLICATION WITH (copy_data = false)",
        "ALTER SUBSCRIPTION s SET PUBLICATION p",
        "ALTER SUBSCRIPTION s ADD PUBLICATION p WITH (refresh = true)",
        "ALTER SUBSCRIPTION s DROP PUBLICATION p, q",
        "ALTER SUBSCRIPTION s SET (failover = true)",
        "ALTER SUBSCRIPTION s SET (two_phase = false)",
        "ALTER TABLE p DETACH PARTITION c CONCURRENTLY",
        "ALTER TABLE IF EXISTS s.p DETACH PARTITION s.c CONCURRENTLY",
        // Several statements: the worst counts.
        "SELECT 1; VACUUM",
    ] {
        let risk = classify(sql);
        assert!(risk.no_tx_block, "{sql}");
        assert!(!risk.adds_enum_value, "{sql}");
    }
    for sql in [
        "ANALYZE",
        "ANALYZE t",
        "ANALYSE VERBOSE t (a)",
        "CHECKPOINT",
        "REFRESH MATERIALIZED VIEW CONCURRENTLY mv",
        "REFRESH MATERIALIZED VIEW mv WITH NO DATA",
        "CREATE INDEX i ON t (a)",
        "CREATE INDEX \"concurrently\" ON t (a)",
        "DROP INDEX i",
        "DROP TABLE \"concurrently\"",
        "REINDEX TABLE t",
        "REINDEX INDEX i",
        "REINDEX (VERBOSE) TABLE t",
        "REINDEX (CONCURRENTLY false) TABLE t",
        "REINDEX (CONCURRENTLY off) INDEX i",
        "REINDEX (CONCURRENTLY no) INDEX i",
        "REINDEX (CONCURRENTLY 0) TABLE t",
        "CLUSTER t",
        "CLUSTER t USING i",
        "CLUSTER VERBOSE t",
        "CLUSTER (VERBOSE) t",
        "DISCARD PLANS",
        "DISCARD SEQUENCES",
        "DISCARD TEMP",
        "ALTER DATABASE d SET work_mem = '1MB'",
        "ALTER DATABASE d CONNECTION LIMIT 5",
        "ALTER DATABASE d RENAME TO e",
        "ALTER TABLESPACE ts SET (seq_page_cost = 1)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (connect = false)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (connect = off)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (create_slot = true, create_slot = 'false')",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (create_slot = false)",
        "CREATE SUBSCRIPTION s CONNECTION 'host=h' PUBLICATION p WITH (create_slot = off, enabled = false)",
        "ALTER SUBSCRIPTION s SET PUBLICATION p WITH (refresh = false)",
        "ALTER SUBSCRIPTION s ADD PUBLICATION p WITH (refresh = false, copy_data = true)",
        "ALTER SUBSCRIPTION s ENABLE",
        "ALTER SUBSCRIPTION s DISABLE",
        "ALTER SUBSCRIPTION s CONNECTION 'host=h'",
        "ALTER SUBSCRIPTION s SET (binary = true)",
        "ALTER SUBSCRIPTION s SKIP (lsn = '0/0')",
        "ALTER SUBSCRIPTION s OWNER TO r",
        "ALTER TABLE p DETACH PARTITION c",
        "ALTER TABLE p DETACH PARTITION c FINALIZE",
        "ALTER TABLE p ATTACH PARTITION c FOR VALUES IN (1)",
        "ALTER TYPE e ADD VALUE 'x'",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
        "PREPARE TRANSACTION 'x'",
        "SELECT 1",
        "DELETE FROM t",
        // The words in a comment, a string, a name or a body are not statements.
        "SELECT 'VACUUM'",
        "-- VACUUM\nSELECT 1",
        "/* VACUUM; CREATE INDEX CONCURRENTLY i ON t (a) */ SELECT 1",
        "SELECT $$VACUUM$$, $x$DROP DATABASE d$x$",
        "SELECT 1 AS \"vacuum\" FROM \"cluster\"",
        "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS $$VACUUM$$",
        "DO $$BEGIN EXECUTE 'VACUUM'; END$$",
        // Unreadable: unknown, not this.
        "VACUUM (",
    ] {
        assert!(!classify(sql).no_tx_block, "{sql}");
    }
    // Only the flag: the rest of the verdict is as before.
    assert_eq!(classify("VACUUM t").class, Class::Maintenance);
    assert_eq!(classify("DROP INDEX CONCURRENTLY i").danger, Some(Danger::Drop));
    assert_eq!(classify("DISCARD ALL").read_only(), Err(ReadOnlyBlock::ResetAll));
    assert_eq!(classify("COMMIT PREPARED 'x'").read_only(), Err(ReadOnlyBlock::ReadWrite));
}

/// `ALTER TYPE … ADD VALUE`: allowed in a block, but the value is not usable there until commit.
#[test]
fn what_adds_an_enum_value() {
    for sql in [
        "ALTER TYPE e ADD VALUE 'x'",
        "alter type s.e add value if not exists 'x' before 'y'",
        "SELECT 1; ALTER TYPE e ADD VALUE 'x' AFTER 'w'",
    ] {
        let risk = classify(sql);
        assert!(risk.adds_enum_value, "{sql}");
        assert!(!risk.no_tx_block, "{sql}");
        assert_eq!(risk.class, Class::Ddl, "{sql}");
    }
    for sql in [
        "ALTER TYPE e RENAME VALUE 'a' TO 'b'",
        "ALTER TYPE e RENAME TO f",
        "ALTER TYPE c ADD ATTRIBUTE a int",
        "CREATE TYPE e AS ENUM ('a')",
        "SELECT 'ALTER TYPE e ADD VALUE ''x'''",
        "VACUUM",
    ] {
        assert!(!classify(sql).adds_enum_value, "{sql}");
    }
}

/// The decision itself, from a risk: only what is known to be harmless outside a transaction
/// stays outside, and only a plain read runs outside as a read.
#[test]
fn where_a_statement_runs_by_risk() {
    use TxStep::{Opens, Outside, ReadOutside};
    let of = Risk::of;
    // (risk, plain read, must open): step.
    for (risk, plain, must, step) in [
        (of(Class::Tx), false, false, Outside),
        (Risk { read_write: true, ..of(Class::Tx) }, false, false, Outside),
        (of(Class::Session), false, false, Outside),
        (Risk::danger(Class::Session, Danger::Setting), false, false, Outside),
        (of(Class::Read), true, false, ReadOutside),
        (Risk { explain: Explain::Plan, ..of(Class::Read) }, true, false, ReadOutside),
        (Risk { explain: Explain::Analyze, ..Risk::writing(Class::Write, None) }, false, false, Outside),
        (Risk { no_tx_block: true, ..of(Class::Maintenance) }, false, false, Outside),
        (Risk { no_tx_block: true, ..of(Class::Session) }, false, true, Outside),
        (Risk { implicit_commit: true, ..of(Class::Ddl) }, false, false, Outside),
        (Risk { implicit_commit: true, ..of(Class::Ddl) }, false, true, Outside),
        (of(Class::Session), false, true, Opens),
        (of(Class::Read), true, true, Opens),
        (of(Class::Read), false, false, Opens),
        (Risk { runs_code: true, ..of(Class::Read) }, true, false, Opens),
        (Risk { unchecked_call: Some("f".into()), ..of(Class::Read) }, true, false, Opens),
        (Risk::danger(Class::Read, Danger::ServerAction), true, false, Opens),
        (Risk { read_write: true, ..of(Class::Read) }, true, false, Opens),
        (Risk { unchecked_call: Some("f".into()), ..of(Class::Session) }, false, false, Opens),
        (Risk { runs_code: true, ..of(Class::Session) }, false, false, Opens),
        (Risk::writing(Class::Write, None), true, false, Opens),
        (of(Class::Write), true, false, Opens),
        (of(Class::Ddl), true, false, Opens),
        (of(Class::Maintenance), true, false, Opens),
        (Risk::danger(Class::Procedural, Danger::Procedural), true, false, Opens),
        (of(Class::Unknown), true, false, Opens),
        (Risk::danger(Class::Unknown, Danger::Unparsed), true, false, Opens),
        (Risk { explain: Explain::Plan, ..Risk::writing(Class::Write, None) }, true, false, Opens),
    ] {
        assert_eq!(tx_step(&risk, plain, must), step, "{risk:?} {plain} {must}");
    }
}

/// A cast of a string constant to a built-in type written as a call (`uuid('…')`,
/// `pg_catalog.jsonb('{}')`) is a cast, as `'…'::uuid` is: a read-only policy lets it run.
/// Only in that form (one string constant of no type, nothing else), unqualified or in
/// `pg_catalog`, to a base, range or multirange type: with another argument a function of the
/// user's with that name may run instead (`uuid(1::smallint)` picks `public.uuid(integer)`),
/// and a row type's name is never a cast (`pg_class('x')` calls `public.pg_class(text)`).
#[test]
fn casts_to_built_in_types_written_as_calls_are_casts() {
    for sql in [
        "SELECT pg_catalog.uuid('0b8d5f4c-6f3c-4b54-9f6e-4c1f0a1d2e3f')",
        "SELECT uuid('0b8d5f4c-6f3c-4b54-9f6e-4c1f0a1d2e3f')",
        "SELECT pg_catalog.jsonb('{}')",
        "SELECT jsonb('{}'), json('[]'), inet('10.0.0.1'), regclass('pg_class'), tstzrange('[,]')",
        "SELECT PG_CATALOG.UUID($$0b8d5f4c-6f3c-4b54-9f6e-4c1f0a1d2e3f$$)",
        "SELECT datarig.pg_catalog.numeric(E'1.5')",
        "SELECT * FROM t WHERE id = uuid('0b8d5f4c-6f3c-4b54-9f6e-4c1f0a1d2e3f')",
        // An empty string constant (the parse tree leaves its empty value out): the server
        // then casts it or says it is not valid for the type.
        "SELECT tsvector('')",
        "SELECT pg_catalog.bytea('')",
        "SELECT uuid('')",
        "SELECT tsquery($$$$)",
    ] {
        let r = classify(sql);
        assert_eq!((r.unchecked_call.as_deref(), r.read_only()), (None, Ok(())), "{sql}");
        assert!(r.unchecked_calls.is_empty(), "{sql}");
        assert!(!r.runs_code, "{sql}: a cast runs no code of the user's");
    }
    for (sql, function) in [
        ("SELECT public.uuid('x')", "public.uuid"),
        ("SELECT \"UUID\"('x')", "UUID"),
        ("SELECT uuid(t.c) FROM t", "uuid"),
        ("SELECT pg_catalog.uuid(t.c) FROM t", "pg_catalog.uuid"),
        ("SELECT uuid(1::smallint)", "uuid"),
        ("SELECT uuid('x'::text)", "uuid"),
        ("SELECT uuid($1)", "uuid"),
        ("SELECT uuid(1)", "uuid"),
        ("SELECT uuid('x' || 'y')", "uuid"),
        ("SELECT uuid('x', 'y')", "uuid"),
        ("SELECT uuid()", "uuid"),
        ("SELECT uuid(VARIADIC ARRAY['x'])", "uuid"),
        ("SELECT uuid(a => 'x')", "uuid"),
        ("SELECT uuid(DISTINCT 'x') FROM t", "uuid"),
        ("SELECT uuid('x' ORDER BY c) FROM t", "uuid"),
        ("SELECT uuid('x') FILTER (WHERE true) FROM t", "uuid"),
        ("SELECT uuid('x') OVER () FROM t", "uuid"),
        ("SELECT uuid(*) FROM t", "uuid"),
        ("SELECT pg_class('x')", "pg_class"),
        ("SELECT _uuid('{}')", "_uuid"),
        ("SELECT record('x')", "record"),
        ("SELECT zz_type('x')", "zz_type"),
        ("SELECT geometry('POINT(0 0)')", "geometry"),
    ] {
        let r = classify(sql);
        assert_eq!(r.read_only(), Err(ReadOnlyBlock::UnknownFunction(function.into())), "{sql}");
    }
}

/// Every unchecked call is kept, in order and once, not only the first: an allowed one must
/// not let another through.
#[test]
fn every_unchecked_call_is_kept() {
    let r = classify("SELECT st_x(g), app.f(1), st_x(g) FROM t WHERE g(1) AND lower('a') = 'a'");
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(r.unchecked_calls, vec![names(&["st_x"]), names(&["app", "f"]), names(&["g"])]);
    assert_eq!(r.unchecked_call.as_deref(), Some("st_x"));
    let allow = |e: &[&str]| ReadOnlyContext {
        allowed: e.iter().map(|e| AllowedFunction::parse(e).unwrap()).collect(),
        ..Default::default()
    };
    assert_eq!(r.read_only_in(&allow(&["st_x"])), Err(ReadOnlyBlock::UnknownFunction("app.f".into())));
    assert_eq!(r.read_only_in(&allow(&["st_x", "f"])), Err(ReadOnlyBlock::UnknownFunction("g".into())));
    assert_eq!(r.read_only_in(&allow(&["st_x", "app.f", "g"])), Ok(()));
    // Two statements, and a prepared one replayed: every call of each.
    let r = classify("SELECT a(); SELECT b()");
    assert_eq!(r.read_only_in(&allow(&["a"])), Err(ReadOnlyBlock::UnknownFunction("b".into())));
    let mut prepared = Prepared::default();
    prepared.classify("PREPARE p AS SELECT a(), b()");
    let r = prepared.classify("EXECUTE p");
    assert_eq!(r.read_only_in(&allow(&["a"])), Err(ReadOnlyBlock::UnknownFunction("b".into())));
    assert_eq!(r.read_only_in(&allow(&["a", "b"])), Ok(()));
}

/// An allowed function lets only calls of itself run, and nothing else a read-only policy
/// refuses: a write, a built-in that acts on the server, DDL.
#[test]
fn allowed_functions_match_by_name_and_schema() {
    let cx = |e: &[&str]| ReadOnlyContext {
        allowed: e.iter().map(|e| AllowedFunction::parse(e).unwrap()).collect(),
        ..Default::default()
    };
    let ok = |sql: &str, e: &[&str]| classify(sql).read_only_in(&cx(e));
    // A bare entry: the name however the call is qualified.
    for sql in ["SELECT st_x(g) FROM t", "SELECT public.st_x(g) FROM t", "SELECT db.ext.ST_X(g) FROM t"] {
        assert_eq!(ok(sql, &["st_x"]), Ok(()), "{sql}");
        assert_eq!(ok(sql, &["ST_X"]), Ok(()), "{sql}: folded as in a statement");
    }
    // A qualified entry: only a call with that schema; a bare call resolves through the
    // search path, which the text does not show.
    assert_eq!(ok("SELECT public.crypt('a', 'b')", &["public.crypt"]), Ok(()));
    assert_eq!(ok("SELECT datarig.public.crypt('a', 'b')", &["public.crypt"]), Ok(()));
    for sql in ["SELECT crypt('a', 'b')", "SELECT other.crypt('a', 'b')"] {
        assert!(matches!(ok(sql, &["public.crypt"]), Err(ReadOnlyBlock::UnknownFunction(_))), "{sql}");
    }
    // Quoted entries keep their case.
    assert_eq!(ok("SELECT \"MyFn\"()", &["\"MyFn\""]), Ok(()));
    assert!(ok("SELECT myfn()", &["\"MyFn\""]).is_err());
    assert!(ok("SELECT \"MyFn\"()", &["myfn"]).is_err());
    assert_eq!(ok("SELECT app.\"Fn\"()", &["APP.\"Fn\""]), Ok(()));
    // Nothing else a read-only policy refuses runs.
    assert_eq!(ok("SELECT st_x(g) FROM t FOR UPDATE", &["st_x"]), Err(ReadOnlyBlock::Class(Class::Write)));
    assert_eq!(ok("SELECT pg_reload_conf()", &["pg_reload_conf"]), Err(ReadOnlyBlock::ServerAction));
    assert_eq!(ok("CREATE VIEW v AS SELECT st_x(1)", &["st_x"]), Err(ReadOnlyBlock::Class(Class::Ddl)));
    assert_eq!(ok("INSERT INTO t SELECT st_x(1)", &["st_x"]), Err(ReadOnlyBlock::Class(Class::Write)));
}

/// What is not one or two names is not an entry.
#[test]
fn allowed_function_entries() {
    let parsed = |e: &str| AllowedFunction::parse(e).and_then(|a| a.postgres).map(|p| (p.schema, p.name));
    assert_eq!(parsed("st_x"), Some((None, "st_x".into())));
    assert_eq!(parsed(" ST_X "), Some((None, "st_x".into())));
    assert_eq!(parsed("Public.Crypt"), Some((Some("public".into()), "crypt".into())));
    assert_eq!(parsed("\"My Fn\""), Some((None, "My Fn".into())));
    assert_eq!(parsed("s.\"F\""), Some((Some("s".into()), "F".into())));
    assert_eq!(parsed("\"a\"\"b\".f$1"), Some((Some("a\"b".into()), "f$1".into())));
    for bad in [
        "",
        " ",
        "a.b.c",
        "f()",
        "f(1)",
        "f; DROP TABLE t",
        "f, g",
        "1",
        "'f'",
        "f g",
        "f -- x",
        "f /* x */",
        "*",
        "s.*",
        "f AS g",
        "DISTINCT public.f",
        "ALL public.f",
        "DISTINCT f",
        "f.",
        ".f",
        "a..b",
        "\"\"",
        "\"f",
        "s.\"\"",
        "1f",
        "f\tg",
        "f::text",
        "select",
    ] {
        assert_eq!(AllowedFunction::parse(bad), None, "{bad:?}");
    }
}

/// The built-ins PostgreSQL 18 adds run on a read-only policy only called in `pg_catalog`
/// (also with a database): there it is the built-in on PostgreSQL 18, and on an older server
/// the call fails. Unqualified, the search path may find a function of another schema on an
/// older server: refused, with a hint, unless the environment allows it.
#[test]
fn newer_built_ins_run_qualified_with_pg_catalog() {
    let names: Vec<&str> = allow::BUILTINS_18.lines().collect();
    assert!(names.windows(2).all(|w| w[0] < w[1]), "sorted, no duplicates");
    assert!(names.iter().all(|n| !builtin(n)), "none of PostgreSQL 17's");
    for f in ["uuidv7", "uuidv4", "casefold", "array_sort", "crc32c"] {
        assert!(allow::builtin_18(f), "{f}");
    }
    let cx = ReadOnlyContext::default();
    for sql in [
        "SELECT pg_catalog.uuidv7()",
        "SELECT db.pg_catalog.uuidv7()",
        "SELECT pg_catalog.uuidv4()",
        "SELECT pg_catalog.uuidv7(interval '1 hour')",
        "SELECT pg_catalog.casefold('A'), pg_catalog.crc32('a'::bytea)",
    ] {
        assert_eq!(classify(sql).read_only(), Ok(()), "{sql}");
    }
    let check = |sql: &str, cx: &ReadOnlyContext| {
        let r = classify(sql);
        (r.read_only_in(cx), r.refused_call_name(cx).map(|n| cx.hint(n)))
    };
    for (sql, f) in [
        ("SELECT uuidv7()", "uuidv7"),
        ("SELECT uuidv7(interval '1 hour')", "uuidv7"),
        ("SELECT pg_catalog.casefold('A'), crc32('a'::bytea)", "crc32"),
    ] {
        assert_eq!(
            check(sql, &cx),
            (Err(ReadOnlyBlock::UnknownFunction(f.into())), Some(CallHint::NewerBuiltin)),
            "{sql}"
        );
    }
    // Only as a built-in: not in another schema.
    assert_eq!(
        check("SELECT public.uuidv7()", &cx),
        (Err(ReadOnlyBlock::UnknownFunction("public.uuidv7".into())), Some(CallHint::NotAllowed))
    );
    // Unqualified, when the environment allows it.
    let allowed = ReadOnlyContext { allowed: vec![AllowedFunction::parse("uuidv7").unwrap()], ..Default::default() };
    assert_eq!(check("SELECT uuidv7()", &allowed), (Ok(()), None));
    // Unqualified, where the session runs on PostgreSQL 18 directly; never in another schema,
    // and never one that acts on the server.
    let on_18 = ReadOnlyContext { unqualified_18: true, ..Default::default() };
    assert_eq!(check("SELECT uuidv7(), uuidv4(), crc32('a'::bytea)", &on_18), (Ok(()), None));
    assert_eq!(
        check("SELECT public.uuidv7()", &on_18),
        (Err(ReadOnlyBlock::UnknownFunction("public.uuidv7".into())), Some(CallHint::NotAllowed))
    );
    assert!(check("SELECT pg_ls_summariesdir()", &on_18).0.is_err());
    assert!(check("SELECT pg_stat_reset_backend_stats(1)", &on_18).0.is_err());
}

/// The rule for PostgreSQL 18's built-ins in `pg_catalog` never lets one run that acts on the
/// server: statistics written in place, a directory of the server. Bare, qualified, and also
/// with the names in `read_only_functions`.
#[test]
fn newer_built_ins_that_act_on_the_server_stay_refused() {
    let listed = ReadOnlyContext {
        allowed: [
            "pg_restore_relation_stats",
            "pg_clear_relation_stats",
            "pg_restore_attribute_stats",
            "pg_clear_attribute_stats",
            "pg_stat_reset_backend_stats",
            "pg_ls_summariesdir",
        ]
        .iter()
        .map(|e| AllowedFunction::parse(e).unwrap())
        .collect(),
        ..Default::default()
    };
    for cx in [ReadOnlyContext::default(), listed] {
        for (call, why) in [
            ("pg_restore_relation_stats('schemaname', 'public', 'relname', 't')", ReadOnlyBlock::ServerAction),
            ("pg_clear_relation_stats('public', 't')", ReadOnlyBlock::ServerAction),
            ("pg_restore_attribute_stats('schemaname', 'public')", ReadOnlyBlock::ServerAction),
            ("pg_clear_attribute_stats('public', 't', 'a', false)", ReadOnlyBlock::ServerAction),
            ("pg_stat_reset_backend_stats(1)", ReadOnlyBlock::ServerAction),
            ("* FROM pg_ls_summariesdir()", ReadOnlyBlock::ServerFile),
        ] {
            let qualified = call.replace("pg_", "pg_catalog.pg_");
            for sql in [format!("SELECT {call}"), format!("SELECT {qualified}")] {
                assert_eq!(classify(&sql).read_only_in(&cx), Err(why.clone()), "{sql} {cx:?}");
            }
        }
    }
    // Every such name, also one added later.
    let names = allow::BUILTINS_18.lines();
    let acting = names.filter(|n| SERVER_ACTIONS.contains(n) || SERVER_FILES.contains(n) || RUNS_CODE.contains(n));
    let acting: Vec<&str> = acting.collect();
    assert!(acting.len() >= 6, "{acting:?}");
    for f in acting {
        for sql in [format!("SELECT pg_catalog.{f}()"), format!("SELECT * FROM pg_catalog.{f}()")] {
            assert!(classify(&sql).read_only().is_err(), "{sql}");
        }
    }
}

/// An allowed extension's function runs when the catalog's answer lists it: called with its
/// schema, or unqualified only when no other function shares its name. While the answer is
/// pending, when it failed, or for an extension the database does not have, nothing of it runs,
/// and the refusal says why.
#[test]
fn allowed_extensions_follow_the_catalog() {
    let f = |schema: &str, name: &str, ext: Option<&str>| CatalogFunction {
        schema: schema.into(),
        name: name.into(),
        extension: ext.map(str::to_string),
    };
    let read = ExtensionFunctions {
        installed: vec!["postgis".into()],
        functions: vec![
            f("public", "st_x", Some("postgis")),
            f("public", "st_area", Some("postgis")),
            f("app", "st_area", None),
        ],
    };
    let cx = |lookup: ExtensionLookup, wanted: &[&str]| ReadOnlyContext {
        extensions: lookup,
        wanted_extensions: wanted.iter().map(|w| w.to_string()).collect(),
        ..Default::default()
    };
    let ready = cx(ExtensionLookup::Read(read.clone()), &["postgis"]);
    let check = |sql: &str, cx: &ReadOnlyContext| {
        let r = classify(sql);
        let hint = r.refused_call_name(cx).map(|n| cx.hint(n));
        (r.read_only_in(cx), hint)
    };
    for sql in ["SELECT st_x(g) FROM t", "SELECT public.st_x(g) FROM t", "SELECT db.public.ST_X(g) FROM t"] {
        assert_eq!(check(sql, &ready), (Ok(()), None), "{sql}");
    }
    assert_eq!(check("SELECT public.st_area(g) FROM t", &ready), (Ok(()), None));
    // Shared name: only with its schema.
    assert_eq!(
        check("SELECT st_area(g) FROM t", &ready),
        (Err(ReadOnlyBlock::UnknownFunction("st_area".into())), Some(CallHint::SharedName))
    );
    assert!(check("SELECT app.st_area(g) FROM t", &ready).0.is_err());
    // A schema the extension's function is not in.
    assert!(check("SELECT other.st_x(g) FROM t", &ready).0.is_err());
    // Not an extension's function at all.
    assert_eq!(
        check("SELECT zz_f()", &ready),
        (Err(ReadOnlyBlock::UnknownFunction("zz_f".into())), Some(CallHint::NotAllowed))
    );
    for (lookup, hint) in
        [(ExtensionLookup::Pending, CallHint::ExtensionsPending), (ExtensionLookup::Failed, CallHint::ExtensionsFailed)]
    {
        let cx = cx(lookup, &["postgis"]);
        assert_eq!(
            check("SELECT st_x(g) FROM t", &cx),
            (Err(ReadOnlyBlock::UnknownFunction("st_x".into())), Some(hint))
        );
    }
    let missing = cx(ExtensionLookup::Read(ExtensionFunctions::default()), &["postgis", "pgcrypto"]);
    assert_eq!(
        check("SELECT st_x(g) FROM t", &missing),
        (
            Err(ReadOnlyBlock::UnknownFunction("st_x".into())),
            Some(CallHint::NotInstalled(vec!["postgis".into(), "pgcrypto".into()]))
        )
    );
    // Nothing else a read-only policy refuses runs.
    assert_eq!(check("UPDATE t SET g = st_x(g)", &ready).0, Err(ReadOnlyBlock::Class(Class::Write)));
}

/// A qualified call of an allowed extension's function runs only when no function outside the
/// extensions shares its schema and name: an overload of the user's may be the one picked.
#[test]
fn an_overload_outside_the_extension_keeps_its_name_refused() {
    let f = |schema: &str, name: &str, ext: Option<&str>| CatalogFunction {
        schema: schema.into(),
        name: name.into(),
        extension: ext.map(str::to_string),
    };
    let cx = ReadOnlyContext {
        extensions: ExtensionLookup::Read(ExtensionFunctions {
            installed: vec!["pgcrypto".into()],
            functions: vec![
                f("public", "digest", Some("pgcrypto")),
                f("public", "digest", None),
                f("public", "crypt", Some("pgcrypto")),
                f("app", "crypt", None),
            ],
        }),
        wanted_extensions: vec!["pgcrypto".into()],
        ..Default::default()
    };
    for (sql, ok) in [
        ("SELECT public.digest('a', 'sha256')", false),
        ("SELECT digest('a', 'sha256')", false),
        ("SELECT public.crypt('a', 'b')", true),
        ("SELECT crypt('a', 'b')", false),
        ("SELECT app.crypt('a', 'b')", false),
    ] {
        let r = classify(sql);
        assert_eq!(r.read_only_in(&cx).is_ok(), ok, "{sql}");
        if !ok {
            assert_eq!(r.refused_call_name(&cx).map(|n| cx.hint(n)), Some(CallHint::SharedName), "{sql}");
        }
    }
}

/// What an `EXECUTE` runs, its parameters, the prepared statement a plain `EXPLAIN EXECUTE`
/// plans and the query a built-in runs from its text: every call of each counts, not only
/// the first one found, and none is dropped when the statement around them is read.
#[test]
fn every_call_of_executed_and_planned_statements_counts() {
    let allow_a = ReadOnlyContext { allowed: vec![AllowedFunction::parse("a").unwrap()], ..Default::default() };
    let refused = |r: &Risk| matches!(r.read_only_in(&allow_a), Err(ReadOnlyBlock::UnknownFunction(f)) if f.contains("zz_unsafe"));
    let mut p = Prepared::default();
    p.classify("PREPARE p(int) AS SELECT a(), $1");
    let r = p.classify("EXECUTE p(public.zz_unsafe())");
    assert!(refused(&r), "{r:?}");
    let mut p = Prepared::default();
    p.classify("PREPARE p(xml) AS SELECT public.zz_unsafe($1)");
    let r = p.classify("EXPLAIN EXECUTE p(query_to_xml('SELECT a()', true, false, ''))");
    assert!(refused(&r), "{r:?}");
    let mut p = Prepared::default();
    p.classify("PREPARE p AS SELECT a(), public.zz_unsafe()");
    for sql in ["EXECUTE p", "EXPLAIN EXECUTE p"] {
        assert!(refused(&p.clone().classify(sql)), "{sql}");
    }
    let r = classify("SELECT a(), query_to_xml('SELECT public.zz_unsafe()', true, false, '')");
    assert!(refused(&r), "{r:?}");
    let r = classify("SELECT query_to_xml('SELECT a()', true, false, ''), public.zz_unsafe()");
    assert!(refused(&r), "{r:?}");
    let r = classify("SELECT a(); SELECT public.zz_unsafe()");
    assert!(refused(&r), "{r:?}");
    // What `a` alone calls runs.
    assert_eq!(
        classify("SELECT a(); SELECT query_to_xml('SELECT a()', true, false, '')").read_only_in(&allow_a),
        Ok(())
    );
}

/// Reading statements does not use up the process's pthread keys. libpg_query takes one on each
/// thread it first parses on and never gives it back, and a process has 512 (macOS) or about
/// 1024 (Linux): so the readings run on a few threads, reused, never on a new one each.
#[test]
fn reading_statements_parses_on_a_few_threads_reused() {
    let threads = || PARSE_THREADS.lock().unwrap_or_else(|e| e.into_inner()).len();
    let before = threads();
    for i in 0..1_500 {
        let r = classify(&format!("SELECT {i}"));
        assert_eq!(r.class, Class::Read, "{i}");
    }
    // Other tests read statements at the same time and may start a few threads of their own.
    let new = threads() - before;
    assert!(new < 64, "{new} new threads parsed for 1500 readings: each takes a pthread key for good");
}

/// A statement of datarig's own may be longer, and is read as any other: what it is, and that it is not nested too
/// deep. The cap of every other text stays as it is.
#[test]
fn a_statement_that_datarig_wrote_may_hold_a_long_value() {
    use crate::sql::dialect::{Dialect, Language};
    let lang = Language::Sql(Dialect::Postgres);
    let long = format!("UPDATE t SET v = '{}' WHERE id = 1", "x".repeat(MAX_BYTES));
    let r = Classifier::classify_written(lang, &long);
    assert_eq!((r.class, r.danger), (Class::Write, None));
    assert_eq!(Classifier::classify_once(lang, &long).danger, Some(Danger::TooComplex));
    let two = format!("{long}; DROP TABLE t");
    assert_ne!(Classifier::classify_written(lang, &two), r);
    let nested = format!("SELECT 1{}", " + 1".repeat(100_000));
    assert_eq!(Classifier::classify_written(lang, &nested).danger, Some(Danger::TooComplex));
}

/// What is proven unable to commit the transaction it runs in. Whatever is not in the list may, as far as is known.
#[test]
fn only_what_is_proven_cannot_commit_the_open_transaction() {
    use crate::sql::dialect::{Dialect, Language};
    let on = |d: Dialect| Classifier::new(Language::Sql(d));
    let (pg, my, maria) =
        (on(Dialect::Postgres), on(Dialect::MySql(Default::default())), on(Dialect::MariaDb(Default::default())));
    let (lite, ms) = (on(Dialect::Sqlite), on(Dialect::Mssql));
    for c in [&pg, &my, &maria, &lite, &ms] {
        for sql in [
            "SELECT 1",
            "SELECT id FROM t WHERE id = 1",
            "INSERT INTO t (id) VALUES (1)",
            "UPDATE t SET id = 2 WHERE id = 1",
            "DELETE FROM t WHERE id = 1",
            "ROLLBACK",
        ] {
            assert!(c.cannot_commit(sql), "{:?}: {sql}", c.language());
        }
        for sql in ["COMMIT", "END", "", "nonsense here", "INSERT INTO t (id) VALUES (1); COMMIT"] {
            assert!(!c.cannot_commit(sql), "{:?}: {sql}", c.language());
        }
    }
    for c in [&pg, &ms] {
        assert!(c.cannot_commit("BEGIN TRANSACTION"), "{:?}", c.language());
    }
    assert!(ms.cannot_commit("MERGE t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET v = s.v;"));
    for sql in [
        "EXEC dbo.p",
        "dbo.p",
        "EXEC('COMMIT')",
        "EXEC sp_executesql N'COM' + N'MIT'",
        "INSERT INTO t EXEC dbo.p",
        "UPDATE t SET id = 2; EXEC dbo.p",
        "IF 1 = 1 EXEC dbo.p",
        "DECLARE @s nvarchar(9) = N'x'; EXEC (@s)",
        "BEGIN TRY COMMIT END TRY BEGIN CATCH END CATCH",
        "WAITFOR DELAY '00:00:01'",
        "SELECT * INTO u FROM t",
        "CREATE TABLE u (id int)",
    ] {
        assert!(!ms.cannot_commit(sql), "SQL Server: {sql}");
    }
    for c in [&my, &maria] {
        for sql in [
            "CALL p()",
            "CREATE TABLE u (id int)",
            "TRUNCATE t",
            "SET autocommit = 1",
            "START TRANSACTION",
            "LOCK TABLES t READ",
            "EXECUTE s",
        ] {
            assert!(!c.cannot_commit(sql), "{:?}: {sql}", c.language());
        }
    }
    // A transaction block holds whatever runs in it.
    for sql in ["CALL p()", "DO $$ BEGIN PERFORM 1; END $$", "CREATE TABLE u (id int)", "SET search_path = x"] {
        assert!(pg.cannot_commit(sql), "PostgreSQL: {sql}");
    }
    assert!(!pg.cannot_commit("PREPARE TRANSACTION 'x'"));
    assert!(lite.cannot_commit("CREATE TABLE u (id int)") && !lite.cannot_commit("RELEASE s"));
}
