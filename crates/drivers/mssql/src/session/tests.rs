use super::*;
use tiberius::error::Error;

#[test]
fn severe_errors_and_broken_connections_end_the_session() {
    assert!(!fatal(16) && !fatal(19));
    assert!(fatal(20) && fatal(25));
    assert!(ends_session(&Error::Io { kind: std::io::ErrorKind::ConnectionReset, message: "reset".into() }));
    assert!(!ends_session(&Error::Conversion("not a number".into())));
}

#[test]
fn a_cancel_marks_its_run_and_a_dropped_canceller_wakes_the_session() {
    let c = Arc::new(MssqlCanceller::new());
    let (mark, wake) = (c.mark.clone(), c.wake.clone());
    assert!(!mark.begin());
    c.cancel(1);
    assert!(mark.asked());
    let alive = Arc::downgrade(&c);
    drop(c);
    assert_eq!(alive.strong_count(), 0);
    // The permit the drop left wakes the next wait at once.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), wake.notified()).await.expect("woken") });
}

/// A statement that names `TEXTSIZE` anywhere, in any case, may change it (a comment, a string
/// run as dynamic SQL too), unless it is a plain read; one that does not name it never does.
#[test]
fn a_statement_that_names_textsize_and_is_not_a_read_may_change_it() {
    for sql in [
        "SET TEXTSIZE 10",
        "set textsize -1",
        "EXEC (N'SET TextSize 10; SELECT v FROM t')",
        "UPDATE t SET v = 1 -- textsize",
        "EXEC dbo.set_textsize",
    ] {
        assert!(may_set_textsize(sql), "{sql}");
    }
    for sql in ["SELECT @@TEXTSIZE", "SELECT textsize FROM t -- TEXTSIZE", "SELECT v FROM t", "SET NOCOUNT ON", ""] {
        assert!(!may_set_textsize(sql), "{sql}");
    }
}

/// Only `SET TEXTSIZE n` alone says what the session's `TEXTSIZE` is: -1 and 2147483647 lift the
/// limit, any other number sets one (0 and other negatives the server's default); a comment,
/// another statement with it or another form say nothing.
#[test]
fn only_set_textsize_alone_says_what_it_is() {
    for (sql, set) in [
        ("SET TEXTSIZE -1", TextSize::Whole),
        ("set textsize 2147483647;", TextSize::Whole),
        ("  SET\nTEXTSIZE   -1 ; ", TextSize::Whole),
        ("SET TEXTSIZE 10", TextSize::Limited),
        ("SET TEXTSIZE 0", TextSize::Limited),
        ("SET TEXTSIZE -5", TextSize::Limited),
        ("SET TEXTSIZE 2147483646", TextSize::Limited),
    ] {
        assert_eq!(textsize_set(sql), Some(set), "{sql:?}");
    }
    for sql in [
        "SET TEXTSIZE 10; SELECT 1",
        "SET TEXTSIZE -1 SELECT v FROM t",
        "SET TEXTSIZE 10 -- or more",
        "/* x */ SET TEXTSIZE -1",
        "SET TEXTSIZE @n",
        "SET TEXTSIZE 0x10",
        "SET TEXTSIZE",
        "SET NOCOUNT ON",
        "SELECT @@TEXTSIZE",
    ] {
        assert_eq!(textsize_set(sql), None, "{sql:?}");
    }
}

#[test]
fn a_lock_stop_is_a_wait_only_when_the_statement_cannot_have_skipped_it() {
    for sql in [
        "SELECT * FROM t WITH (NOWAIT)",
        "select * from t with (updlock, nowait)",
        "SET LOCK_TIMEOUT 0; SELECT * FROM t",
        "UPDATE t SET v = 1 -- lock_timeout",
        "EXEC dbo.p",
        "EXECUTE sp_executesql N'SELECT 1'",
        "dbo.p 1",
        "SELECT dbo.f(v) FROM t",
    ] {
        assert!(may_skip_lock_wait(sql), "{sql}");
    }
    for sql in ["SELECT * FROM t", "UPDATE t SET v = 1 WHERE id = 2", "DELETE FROM t", "SELECT COUNT(*) FROM ##zz_t"] {
        assert!(!may_skip_lock_wait(sql), "{sql}");
    }
}
