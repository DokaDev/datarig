use super::*;
use crate::sql::risk::MAX_BYTES;

fn class(sql: &str) -> Class {
    classify(sql).class
}

fn danger(sql: &str) -> Option<Danger> {
    classify(sql).danger
}

/// A read a read-only session runs: no danger, no rows changed, no unchecked call.
fn plain_read(sql: &str) -> bool {
    let r = classify(sql);
    r.class == Class::Read && r.danger.is_none() && !r.writes && r.unchecked_call.is_none()
}

#[test]
fn queries_are_reads() {
    for sql in [
        "SELECT 1",
        "select a, b from dbo.t where a = 1",
        "SELECT TOP (10) a FROM t WITH (NOLOCK) ORDER BY a",
        "SELECT TOP 10 PERCENT WITH TIES a FROM t ORDER BY a",
        "SELECT a FROM t ORDER BY a OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
        "SELECT a FROM t ORDER BY a OFFSET (@o) ROWS FETCH NEXT (@n) ROWS ONLY",
        "SELECT a FROM t WITH (READUNCOMMITTED, NOWAIT) WHERE b IN (SELECT b FROM u WITH (READPAST))",
        "WITH c (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5) SELECT n FROM c",
        "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT * FROM b",
        "SELECT CAST(a AS decimal(10, 2)), CONVERT(nvarchar(20), b, 120), LEFT(c, 2), ISNULL(d, 0) FROM t",
        "SELECT ROW_NUMBER() OVER (PARTITION BY a ORDER BY b), STRING_AGG(c, ',') WITHIN GROUP (ORDER BY c) FROM t GROUP BY a, b",
        "SELECT * FROM t CROSS APPLY (SELECT TOP 1 * FROM u WHERE u.a = t.a) AS x(a, b)",
        "SELECT * FROM OPENJSON(@j) WITH (a int '$.a', b nvarchar(max) '$.b')",
        "SELECT a FROM t FOR XML PATH('r'), ROOT('x')",
        "SELECT a FROM t FOR JSON PATH",
        "SELECT a FROM t WITH (INDEX(ix_a)) OPTION (MAXDOP 1, USE HINT ('DISABLE_OPTIMIZER_ROWGOAL'))",
        "SELECT CASE WHEN a = 1 THEN 'x' ELSE 'y' END AS c FROM t",
        "SELECT * FROM t PIVOT (SUM(v) FOR k IN ([a], [b])) AS p",
        "SELECT a FROM t GROUP BY GROUPING SETS ((a), ())",
        "SELECT [select], \"from\" FROM [db].[dbo].[t]",
        "SELECT @x = a FROM t",
        "SELECT 1; SELECT 2",
        "SELECT 1 SELECT 2",
        "\u{feff}SELECT 1",
    ] {
        assert!(plain_read(sql), "{sql:?}: {:?}", classify(sql));
    }
}

#[test]
fn batch_statements_are_reads() {
    for sql in [
        "DECLARE @x int = 1",
        "DECLARE @t TABLE (a int PRIMARY KEY, b varchar(10) DEFAULT ('x') CHECK (b <> ''))",
        "DECLARE @x int; SET @x = (SELECT COUNT(*) FROM t); SELECT @x",
        "PRINT 'x'",
        "THROW 50000, 'no', 1",
        "RAISERROR('no', 16, 1)",
        "DECLARE c CURSOR FOR SELECT a FROM t; OPEN c; FETCH NEXT FROM c INTO @a; CLOSE c; DEALLOCATE c",
    ] {
        assert!(plain_read(sql), "{sql:?}: {:?}", classify(sql));
    }
}

#[test]
fn select_into_makes_a_table() {
    for sql in [
        "SELECT * INTO #t FROM a",
        "SELECT a INTO dbo.copy FROM t WHERE 1 = 0",
        "WITH c AS (SELECT 1 AS a) SELECT a INTO t2 FROM c",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.writes), (Class::Ddl, true), "{sql:?}");
    }
    assert_eq!(classify("SELECT * INTO #t FROM a").target.as_deref(), Some("#t"));
}

#[test]
fn writes_and_their_rows() {
    for sql in [
        "INSERT INTO t (a) VALUES (1)",
        "INSERT t SELECT a FROM u UNION ALL SELECT b FROM v",
        "UPDATE t SET a = 1 WHERE id = 2",
        "UPDATE TOP (5) t SET a = 1 WHERE b = 2",
        "DELETE FROM t WHERE id = 1",
        "DELETE t OUTPUT deleted.* INTO @log WHERE id = 1",
        "WITH d AS (SELECT TOP 1 * FROM t) DELETE FROM d WHERE a = 1",
    ] {
        let r = classify(sql);
        assert_eq!(r.class, Class::Write, "{sql:?}");
        assert!(r.writes, "{sql:?}");
        assert_eq!(r.danger, None, "{sql:?}");
    }
    assert_eq!(classify("UPDATE dbo.t SET a = 1 WHERE b = 2").target.as_deref(), Some("dbo.t"));
    assert_eq!(classify("DELETE FROM [x].[y] WHERE b = 2").target.as_deref(), Some("[x].[y]"));
    assert_eq!(danger("UPDATE t SET a = 1"), Some(Danger::UpdateAll));
    assert_eq!(danger("DELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("DELETE TOP (10) FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("WITH d AS (SELECT 1 AS a) DELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("UPDATE t SET a = (SELECT b FROM u WHERE u.id = t.id)"), Some(Danger::UpdateAll));
}

#[test]
fn a_where_of_the_next_statement_is_not_the_writes() {
    // No `;` between: the `WHERE` belongs to the query after the write.
    assert_eq!(danger("UPDATE t SET a = 1 SELECT b FROM u WHERE c = 2"), Some(Danger::UpdateAll));
    assert_eq!(danger("DELETE FROM t SELECT 1 FROM u WHERE c = 2"), Some(Danger::DeleteAll));
    assert_eq!(danger("SELECT 1 FROM u WHERE c = 2 DELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("INSERT INTO log VALUES (1) DELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("UPDATE t SET a = 1 SET @x = 2 WHERE 1 = 1"), Some(Danger::UpdateAll));
    assert_eq!(danger("BEGIN TRAN UPDATE t SET a = 1 COMMIT"), Some(Danger::UpdateAll));
    let r = classify("GRANT SELECT ON t TO u DELETE FROM t");
    assert_eq!((r.writes, r.no_where), (true, Some(NoWhere::Missing)));
}

#[test]
fn merge_is_a_write_that_asks_when_it_updates_or_deletes() {
    let r = classify(
        "MERGE INTO t AS d USING s ON d.id = s.id WHEN MATCHED THEN UPDATE SET d.a = s.a OUTPUT $action, inserted.id;",
    );
    assert_eq!((r.class, r.danger, r.target.as_deref()), (Class::Write, Some(Danger::Merge), Some("t")));
    assert_eq!(danger("MERGE t USING s ON t.id = s.id WHEN NOT MATCHED BY SOURCE THEN DELETE;"), Some(Danger::Merge));
    assert_eq!(danger("MERGE t USING s ON t.id = s.id WHEN NOT MATCHED THEN INSERT (a) VALUES (s.a);"), None);
    assert_eq!(
        class("WITH s AS (SELECT 1 AS id) MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE;"),
        Class::Write
    );
}

#[test]
fn a_query_that_writes_or_locks_is_no_read() {
    for sql in [
        "SELECT a FROM t WITH (UPDLOCK) WHERE id = 1",
        "SELECT a FROM t WITH (XLOCK, ROWLOCK)",
        "SELECT a FROM t WITH (HOLDLOCK)",
        "SELECT a FROM t (TABLOCKX)",
        "SELECT a FROM t WITH (PAGLOCK)",
        "SELECT a FROM t WITH (SERIALIZABLE)",
        "SELECT a FROM t WITH (REPEATABLEREAD)",
        "SELECT a FROM t HOLDLOCK",
        "DECLARE c CURSOR FOR SELECT a FROM t FOR UPDATE OF a",
        "SELECT NEXT VALUE FOR dbo.seq",
        "SELECT a FROM t OUTPUT",
    ] {
        assert!(!plain_read(sql), "{sql:?}");
        assert!(matches!(class(sql), Class::Write | Class::Unknown), "{sql:?}: {:?}", class(sql));
    }
}

#[test]
fn another_server_is_unknown() {
    for sql in [
        "SELECT * FROM OPENQUERY(srv, 'SELECT 1')",
        "SELECT * FROM OPENROWSET('SQLNCLI', 'Server=x;', 'SELECT 1')",
        "SELECT * FROM OPENDATASOURCE('SQLNCLI', 'Data Source=x').db.dbo.t",
        "SELECT * FROM srv.db.dbo.t",
        "SELECT * FROM [srv].[db].[dbo].[t]",
        "SELECT * FROM srv.db..t",
        "SELECT * FROM srv...t",
        "EXEC ('SELECT 1') AT srv",
        "EXEC sp_who AT [srv]",
        "INSERT INTO t SELECT * FROM srv.db.dbo.u",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::ServerCommand)), "{sql:?}");
    }
    // Three parts and a column of a three-part name are this server's.
    assert!(plain_read("SELECT t.a, dbo.t.b FROM db.dbo.t"));
}

#[test]
fn calls_that_are_not_built_ins_are_unchecked() {
    for (sql, call) in [
        ("SELECT dbo.f(1)", "f"),
        ("SELECT * FROM dbo.tvf(1)", "tvf"),
        ("SELECT * FROM tvf(1)", "tvf"),
        ("SELECT col.value('x', 'int') FROM t", "value"),
        ("SELECT geography::Point(1, 2, 4326)", "Point"),
        ("SELECT [left](a, 1) FROM t", "[left]"),
        ("SELECT openxml(1)", "openxml"),
        ("SELECT a FROM t x (NOLOCK)", "x"),
        ("DECLARE @x int = dbo.f()", "f"),
        ("SET @x = dbo.f()", "f"),
    ] {
        let r = classify(sql);
        assert_eq!(r.class, Class::Read, "{sql:?}");
        assert_eq!(r.unchecked_call.as_deref(), Some(call), "{sql:?}");
    }
    for sql in
        ["SELECT COUNT(*), SUM(a), IIF(a > 1, 1, 0), JSON_VALUE(j, '$.a') FROM t", "SELECT left(a, 1), coalesce(a, b)"]
    {
        assert!(plain_read(sql), "{sql:?}");
    }
}

#[test]
fn procedures_run_code() {
    for sql in [
        "EXEC dbo.p 1",
        "EXECUTE p @a = 1, @b = @c OUTPUT",
        "EXEC sp_executesql N'SELECT 1'",
        "EXEC ('SELECT 1')",
        "EXEC @rc = p",
        "sp_who",
    ] {
        let r = classify(sql);
        if sql == "sp_who" {
            assert_eq!(r.danger, Some(Danger::Unrecognized));
            continue;
        }
        assert_eq!((r.class, r.danger), (Class::Procedural, Some(Danger::Procedural)), "{sql:?}");
    }
    assert_eq!(danger("INSERT INTO t EXEC p"), Some(Danger::Procedural));
    assert_eq!(danger("EXECUTE AS LOGIN = 'sa'"), Some(Danger::Unrecognized));
}

#[test]
fn transactions() {
    for sql in [
        "BEGIN TRAN",
        "BEGIN TRANSACTION t1",
        "BEGIN TRAN t WITH MARK 'm'",
        "SAVE TRAN s1",
        "SAVE TRANSACTION s1",
        "COMMIT",
        "COMMIT TRAN",
        "COMMIT TRANSACTION t1",
        "ROLLBACK",
        "ROLLBACK TRAN s1",
    ] {
        assert_eq!(classify(sql), Risk::of(Class::Tx), "{sql:?}");
    }
    assert_eq!(danger("BEGIN DISTRIBUTED TRANSACTION"), Some(Danger::ServerCommand));
    assert_eq!(class("BEGIN DISTRIBUTED TRAN"), Class::Unknown);
}

#[test]
fn ddl_and_server_commands() {
    assert_eq!(classify("CREATE TABLE t (a int)").class, Class::Ddl);
    assert_eq!(classify("CREATE TABLE t (a int)").target.as_deref(), Some("t"));
    assert_eq!(danger("DROP TABLE IF EXISTS dbo.t"), Some(Danger::Drop));
    assert_eq!(classify("DROP TABLE IF EXISTS dbo.t").target.as_deref(), Some("dbo.t"));
    let r = classify("TRUNCATE TABLE t");
    assert_eq!((r.class, r.danger, r.writes), (Class::Ddl, Some(Danger::Truncate), true));
    assert_eq!(danger("ALTER TABLE t DROP COLUMN a"), Some(Danger::DropColumn));
    assert_eq!(danger("ALTER TABLE t DROP CONSTRAINT c"), Some(Danger::Drop));
    assert_eq!(danger("ALTER TABLE t ADD b int"), None);
    assert_eq!(danger("ALTER TABLE t ALTER COLUMN amount decimal(10, 0)"), Some(Danger::AlterColumnType));
    assert_eq!(
        class("ALTER TABLE t ADD CONSTRAINT f FOREIGN KEY (a) REFERENCES u (a) ON DELETE CASCADE ON UPDATE NO ACTION"),
        Class::Ddl
    );
    assert_eq!(danger("GRANT SELECT, INSERT, DELETE ON t TO u"), Some(Danger::Privileges));
    assert_eq!(danger("REVOKE EXECUTE ON p FROM u"), Some(Danger::Privileges));
    assert_eq!(danger("DENY UPDATE ON t TO u"), Some(Danger::Privileges));
    for sql in [
        "BACKUP DATABASE d TO DISK = 'x'",
        "RESTORE DATABASE d FROM DISK = 'x'",
        "DBCC CHECKDB",
        "KILL 52",
        "SHUTDOWN",
        "RECONFIGURE",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Unknown, Some(Danger::ServerCommand)), "{sql:?}");
    }
    assert_eq!(class("CHECKPOINT"), Class::Maintenance);
    assert_eq!(class("UPDATE STATISTICS t"), Class::Maintenance);
    assert_eq!(classify("USE shop"), Risk::session(false));
}

#[test]
fn a_module_is_its_whole_batch() {
    let src = "CREATE PROCEDURE p AS\nBEGIN\n  DELETE FROM t;\n  UPDATE u SET a = 1;\nEND\nGO\nSELECT 1";
    let r = classify(src);
    assert_eq!((r.class, r.danger, r.writes), (Class::Ddl, None, false));
    assert_eq!(r.target.as_deref(), Some("p"));
    for sql in [
        "CREATE OR ALTER VIEW v AS SELECT 1 AS a",
        "ALTER FUNCTION f() RETURNS int AS BEGIN RETURN 1; END",
        "CREATE TRIGGER tr ON t AFTER INSERT, UPDATE, DELETE AS BEGIN DELETE FROM u; END",
        "CREATE PROC p AS DELETE FROM t",
    ] {
        let r = classify(sql);
        assert_eq!((r.class, r.danger), (Class::Ddl, None), "{sql:?}");
    }
    // Not at the batch's start: the batch is cut as any other.
    assert_eq!(danger("DELETE FROM t\nGO\nCREATE PROC p AS SELECT 1"), Some(Danger::DeleteAll));
}

#[test]
fn set_options() {
    for sql in [
        "SET NOCOUNT ON",
        "SET NOCOUNT OFF",
        "SET XACT_ABORT ON",
        "SET LOCK_TIMEOUT 5000",
        "SET LOCK_TIMEOUT -1",
        "SET DEADLOCK_PRIORITY LOW",
        "SET DEADLOCK_PRIORITY -5",
        "SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
        "SET TRANSACTION ISOLATION LEVEL SNAPSHOT",
        "SET STATISTICS IO ON",
        "SET IMPLICIT_TRANSACTIONS OFF",
        "SET QUOTED_IDENTIFIER ON",
    ] {
        assert_eq!(classify(sql), Risk::session(true), "{sql:?}");
    }
    for sql in [
        "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "SET ANSI_NULLS, ANSI_PADDING ON",
        "SET IDENTITY_INSERT dbo.t ON",
    ] {
        assert_eq!(classify(sql), Risk::session(false), "{sql:?}");
    }
    for sql in [
        "SET IMPLICIT_TRANSACTIONS ON",
        "SET QUOTED_IDENTIFIER OFF",
        "SET NOEXEC ON",
        "SET PARSEONLY ON",
        "SET FMTONLY ON",
        "SET SHOWPLAN_XML ON",
        "SET SHOWPLAN_ALL ON",
        "SET SHOWPLAN_TEXT ON",
        "SET STATISTICS XML ON",
        "SET STATISTICS PROFILE ON",
        "SET ROWCOUNT 10",
        "SET DATEFORMAT dmy",
        "SET LANGUAGE us_english",
        "SET NOCOUNT, NOEXEC ON",
    ] {
        assert_eq!(danger(sql), Some(Danger::Setting), "{sql:?}");
    }
    for sql in
        ["SET NOTHING ON", "SET NOCOUNT 1", "SET LOCK_TIMEOUT ON", "SET TRANSACTION ISOLATION LEVEL CHAOS", "SET"]
    {
        assert_eq!(danger(sql), Some(Danger::Unrecognized), "{sql:?}");
    }
}

#[test]
fn startup_statements_are_a_few_settings() {
    for (sql, settings) in [
        ("SET NOCOUNT ON", vec![("nocount", "ON")]),
        ("SET LOCK_TIMEOUT 5000", vec![("lock_timeout", "5000")]),
        ("SET XACT_ABORT, NOCOUNT ON", vec![("xact_abort", "ON"), ("nocount", "ON")]),
        ("SET DEADLOCK_PRIORITY -5", vec![("deadlock_priority", "-5")]),
        ("SET TRANSACTION ISOLATION LEVEL READ COMMITTED", vec![("transaction_isolation_level", "READ COMMITTED")]),
    ] {
        let set = session_set(sql).unwrap_or_else(|e| panic!("{sql:?}: {e:?}"));
        let got: Vec<(&str, &str)> = set.settings.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(got, settings, "{sql:?}");
    }
    for (sql, problem) in [
        ("SET IMPLICIT_TRANSACTIONS ON", SetProblem::Asks),
        ("SET ANSI_NULLS OFF", SetProblem::NotSet),
        ("SET NOCOUNT ON; SET XACT_ABORT ON", SetProblem::NotOne),
        ("SELECT 1", SetProblem::NotSet),
        ("SET @x = 1", SetProblem::NotSet),
        ("DELETE FROM t", SetProblem::Writes),
        ("SET NOCOUNT ON\nGO 2", SetProblem::Unread),
        ("SET 'open", SetProblem::Unread),
    ] {
        assert_eq!(session_set(sql).err(), Some(problem), "{sql:?}");
    }
}

#[test]
fn control_of_flow_and_unknown_forms_ask() {
    for sql in [
        "IF @x = 1 SELECT 1",
        "WHILE 1 = 1 BREAK",
        "BEGIN SELECT 1 END",
        "BEGIN TRY SELECT 1 END TRY BEGIN CATCH SELECT 2 END CATCH",
        "WAITFOR DELAY '00:00:01'",
        "GOTO x",
        "RETURN",
        "OPEN SYMMETRIC KEY k DECRYPTION BY PASSWORD = 'x'",
        "RECEIVE * FROM q",
        "SELECT 1 RECEIVE * FROM q",
        "WITH XMLNAMESPACES ('u' AS x) SELECT 1",
        "(SELECT 1)",
        "",
        ";",
        "-- only a comment",
    ] {
        assert_eq!(danger(sql), Some(Danger::Unrecognized), "{sql:?}");
    }
    // The write inside still counts.
    assert_eq!(danger("IF @x = 1 DELETE FROM t"), Some(Danger::Unrecognized));
    assert_eq!(class("IF @x = 1 DELETE FROM t"), Class::Unknown);
    assert!(classify("IF @x = 1 UPDATE t SET a = 1").writes);
}

#[test]
fn text_the_app_does_not_send_is_refused() {
    for sql in ["SELECT 'open", "SELECT [open", "SELECT 1 /* open", "SELECT '\0'", "SELECT 1 -- \0"] {
        assert_eq!(danger(sql), Some(Danger::Unparsed), "{sql:?}");
    }
    for sql in ["SELECT 1\nGO 2", "SELECT 1\nGO;\nSELECT 2", "SELECT 'a\nGO\nb'", "/* a\nGO\n*/ SELECT 1"] {
        assert_eq!(danger(sql), Some(Danger::Unrecognized), "{sql:?}");
    }
    assert_eq!(danger(&format!("SELECT '{}'", "x".repeat(MAX_BYTES))), Some(Danger::TooComplex));
    // Each batch is judged: the worst counts.
    assert_eq!(danger("SELECT 1\nGO\nDELETE FROM t\nGO\nSELECT 2"), Some(Danger::DeleteAll));
    assert!(plain_read("SELECT 1\nGO\nSELECT 2\ngo -- c\n"));
}

#[test]
fn a_cte_named_like_a_keyword_is_no_statement() {
    assert_eq!(danger("WITH [delete] AS (SELECT 1 AS a) DELETE FROM t"), Some(Danger::DeleteAll));
    assert_eq!(danger("WITH \"select\" AS (SELECT 1 AS a) DELETE FROM t"), Some(Danger::DeleteAll));
    assert!(plain_read("WITH [update] AS (SELECT 1 AS a) SELECT a FROM [update]"));
    // The statement is found after the whole clause, not inside a table's query.
    assert_eq!(danger("WITH a AS (SELECT 1 AS x) UPDATE t SET b = 1"), Some(Danger::UpdateAll));
    assert_eq!(class("WITH a AS (SELECT 1 AS x) UPDATE t SET b = 1"), Class::Write);
    // Not read whole: unknown, whatever it leads to.
    assert_eq!(danger("WITH a AS SELECT 1 DELETE FROM t"), Some(Danger::Unrecognized));
}

#[test]
fn repeatable_queries() {
    assert_eq!(repeatable("SELECT a FROM t WHERE b = 1"), Ok(()));
    assert_eq!(repeatable("WITH c AS (SELECT 1 AS a) SELECT a FROM c"), Ok(()));
    assert_eq!(repeatable("SELECT 1; SELECT 2"), Err(NotRepeatable::NotOne));
    assert_eq!(repeatable("SELECT 1 SELECT 2"), Err(NotRepeatable::NotOne));
    assert_eq!(repeatable("DELETE FROM t WHERE a = 1"), Err(NotRepeatable::NotSelect));
    assert_eq!(repeatable("SELECT * INTO #t FROM a"), Err(NotRepeatable::Writes));
    assert_eq!(repeatable("SELECT a FROM t WITH (UPDLOCK)"), Err(NotRepeatable::Writes));
    assert_eq!(repeatable("SELECT dbo.f(a) FROM t"), Err(NotRepeatable::UserFunction));
    assert_eq!(repeatable("SELECT NEWID()"), Err(NotRepeatable::Volatile("NEWID".into())));
    assert_eq!(repeatable("SELECT getdate()"), Err(NotRepeatable::Volatile("getdate".into())));
    assert_eq!(repeatable("SELECT CURRENT_TIMESTAMP"), Err(NotRepeatable::Volatile("CURRENT_TIMESTAMP".into())));
    assert_eq!(repeatable("SELECT @@ROWCOUNT"), Err(NotRepeatable::Volatile("@@ROWCOUNT".into())));
    assert_eq!(
        repeatable("SELECT a FROM t TABLESAMPLE (10 PERCENT)"),
        Err(NotRepeatable::Volatile("TABLESAMPLE".into()))
    );
    assert_eq!(repeatable("SELECT 'open"), Err(NotRepeatable::Unreadable));
}

#[test]
fn counts_and_order() {
    assert_eq!(
        count_query("SELECT a FROM t;").as_deref(),
        Ok("SELECT COUNT_BIG(*) FROM (\nSELECT a FROM t\n) AS datarig_count")
    );
    assert_eq!(count_query("WITH c AS (SELECT 1 AS a) SELECT a FROM c"), Err(NotRepeatable::NotSelect));
    // An order chooses no rows: left out, as a `FROM` takes none.
    assert_eq!(
        count_query("SELECT a FROM t ORDER BY a /* c */;").as_deref(),
        Ok("SELECT COUNT_BIG(*) FROM (\nSELECT a FROM t\n) AS datarig_count")
    );
    assert_eq!(
        count_query("SELECT TOP 5 a FROM t ORDER BY a").as_deref(),
        Ok("SELECT COUNT_BIG(*) FROM (\nSELECT TOP 5 a FROM t ORDER BY a\n) AS datarig_count")
    );
    assert_eq!(
        count_query("SELECT a FROM t ORDER BY a OFFSET 5 ROWS").as_deref(),
        Ok("SELECT COUNT_BIG(*) FROM (\nSELECT a FROM t ORDER BY a OFFSET 5 ROWS\n) AS datarig_count")
    );
    assert_eq!(
        count_query("SELECT a FROM (SELECT TOP 5 a FROM t ORDER BY a) AS x").as_deref(),
        Ok("SELECT COUNT_BIG(*) FROM (\nSELECT a FROM (SELECT TOP 5 a FROM t ORDER BY a) AS x\n) AS datarig_count")
    );
    for sql in ["SELECT a FROM t FOR XML PATH", "SELECT a FROM t FOR JSON AUTO", "SELECT a FROM t OPTION (MAXDOP 1)"] {
        assert_eq!(count_query(sql), Err(NotRepeatable::NotSelect), "{sql:?}");
    }
    assert!(ordered("SELECT a FROM t ORDER BY a"));
    assert!(!ordered("SELECT a FROM (SELECT TOP 5 a FROM t ORDER BY a) AS x"));
}

#[test]
fn the_lists_are_sorted_and_whole() {
    for list in [BUILTINS, SET_OPTIONS] {
        let lines: Vec<&str> = list.lines().collect();
        assert!(lines.windows(2).all(|w| w[0] < w[1]), "sorted");
        assert!(lines.iter().all(|l| !l.is_empty()
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b' ')));
    }
    for line in SET_OPTIONS.lines() {
        let name = line.split(' ').next().unwrap_or_default();
        assert!(option(name).is_some(), "{line}");
    }
    assert!(BUILTINS.lines().all(|b| !["openquery", "openrowset", "opendatasource", "openxml"].contains(&b)));
    assert!(STARTUP_OPTIONS.iter().all(|o| option(o).is_some()));
}

#[test]
fn a_use_anywhere_but_in_text_comments_names_and_hints_moves_the_database() {
    for sql in [
        "USE shop",
        "use [shop];",
        "SELECT 1; USE shop",
        "SELECT 1\nUSE shop",
        "IF 1 = 1 USE shop",
        "BEGIN USE shop END",
        "/* c */ USE\n  shop",
        "SELECT 1\nGO 2\nUSE shop",
        // Databases named as the hints' words.
        "USE hint",
        "use Plan;",
        "SELECT 1; USE hint",
    ] {
        assert!(moves_database(sql), "{sql}");
    }
    for sql in [
        "SELECT 1",
        "EXEC ('USE shop; SELECT 1')",
        "SELECT N'USE shop'",
        "SELECT [use] FROM t",
        "SELECT \"use\" FROM t",
        "SELECT 1 -- USE shop",
        "SELECT 1 /* USE shop */",
        "SELECT a FROM t OPTION (USE HINT ('DISABLE_OPTIMIZER_ROWGOAL'))",
        "SELECT a FROM t OPTION (USE PLAN N'<ShowPlanXML/>')",
    ] {
        assert!(!moves_database(sql), "{sql}");
    }
}

#[test]
fn a_text_that_begins_a_transaction_first_is_told_from_a_block() {
    for sql in ["BEGIN TRANSACTION", "begin tran x", "/* a */ BEGIN TRAN; INSERT t VALUES (1)"] {
        assert!(begins_tx(sql), "{sql}");
    }
    for sql in [
        "BEGIN TRY INSERT t VALUES (1); BEGIN TRAN END TRY BEGIN CATCH END CATCH",
        "BEGIN INSERT t VALUES (1); BEGIN TRAN END",
        "INSERT t VALUES (1); BEGIN TRAN",
        "EXEC('BEGIN TRAN')",
        "COMMIT",
        "",
    ] {
        assert!(!begins_tx(sql), "{sql}");
    }
}
