use super::*;

#[test]
fn a_statements_word_is_its_first_past_comments() {
    assert_eq!(keyword("-- c\n/* d */ create table t (i int)"), "CREATE");
    assert_eq!(keyword("  begin tran"), "BEGIN");
    assert_eq!(keyword(";"), "");
}

#[test]
fn what_the_server_said_beside_is_info_only_when_it_said_something() {
    assert!(info(Vec::new(), 0).is_none());
    let i = info(vec!["a".into(), "b".into()], 2).expect("info");
    assert_eq!((i.message.as_deref(), i.more_results), (Some("a\nb"), 2));
}

#[test]
fn only_a_plain_reads_rest_is_stopped() {
    assert!(stoppable("SELECT a FROM t"));
    assert!(stoppable("DECLARE @n int = 1 SELECT @n"));
    assert!(!stoppable("UPDATE t SET a = 1 OUTPUT inserted.a"));
    assert!(!stoppable("SELECT a INTO t2 FROM t"));
    assert!(!stoppable("EXEC p"));
    assert!(!stoppable("SELECT dbo.f(a) FROM t"));
}

/// The catalogue is asked about each name the write holds as a literal of its own, a quote
/// inside doubled: a name never becomes SQL.
#[test]
fn the_names_a_write_is_checked_by_are_literals() {
    let sql = plan::not_undone_sql(&["[dbo].[a'b]".to_string(), "[x]".to_string()]);
    assert!(sql.contains("(VALUES (N'[dbo].[a''b]'), (N'[x]')) AS v(n)"), "{sql}");
    assert!(sql.contains("OBJECT_ID(v.n)") && sql.ends_with("OPTION (MAXRECURSION 100)"), "{sql}");
}
