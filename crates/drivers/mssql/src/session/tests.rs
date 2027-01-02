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

/// How long [`given_up`] waits for a server that sends `rate` bytes every look for `sends`, and what was told.
async fn waited(rate: u64, sends: Duration, limit: Duration) -> (DbError, Duration, Vec<u64>) {
    let silence = Some(CANCEL_ACK_WAIT);
    let (begun, came) = (Instant::now(), std::cell::Cell::new(1000));
    let mut told = Vec::new();
    let why = given_up(
        || {
            if begun.elapsed() > Duration::ZERO && begun.elapsed() <= sends {
                came.set(came.get() + rate);
            }
            came.get()
        },
        Limits { silence, all: limit },
        |t| match t {
            Told::Came(bytes) => told.push(bytes),
            Told::Silent(time) => panic!("{time:?}: nothing is undone"),
        },
    )
    .await;
    (why, begun.elapsed(), told)
}

#[tokio::test(start_paused = true)]
async fn a_stopped_server_is_waited_for_while_it_sends_and_not_for_ever() {
    // It says nothing at all.
    let (why, took, told) = waited(0, Duration::ZERO, STOP_LIMIT).await;
    assert_eq!((why, told.len()), (DbError::StopNoAnswer(CANCEL_ACK_WAIT), 0));
    assert!(took < CANCEL_ACK_WAIT + Duration::from_secs(1), "{took:?}");
    // It sends for two minutes, then nothing: the silence counts from its last word.
    let (why, took, told) = waited(10, Duration::from_secs(120), STOP_LIMIT).await;
    assert_eq!(why, DbError::StopNoAnswer(CANCEL_ACK_WAIT));
    assert!(took >= Duration::from_secs(150) && took < Duration::from_secs(152), "{took:?}");
    // Told about every second, how much came since the cancel, never what came before it.
    assert!((100..=121).contains(&told.len()) && told[0] < 100 && told.is_sorted(), "{told:?}");
    // It never ends (the cancel did not reach it, or it does not heed it).
    for limit in [STOP_LIMIT, STOP_LIMIT_IN_TX] {
        let (why, took, _) = waited(10, Duration::from_secs(3600), limit).await;
        assert_eq!(why, DbError::StopEndless(limit));
        assert!(took < limit + Duration::from_secs(1), "{took:?}");
    }
}

/// Where the server may be undoing changes its silence has no end, and the app is told every second how long it
/// lasts. What comes after it does not end the wait either: only what goes on coming is limited.
#[tokio::test(start_paused = true)]
async fn a_server_that_may_undo_changes_is_waited_for_as_long_as_it_takes() {
    const SILENT: Duration = Duration::from_secs(40 * 60);
    let begun = Instant::now();
    let told = std::cell::RefCell::new(Vec::new());
    let sent = |time: Duration| (time.saturating_sub(SILENT).as_secs_f64() * 10.0) as u64;
    let wait = given_up(
        || sent(begun.elapsed()),
        Limits { silence: None, all: STOP_LIMIT },
        |t| told.borrow_mut().push((begun.elapsed(), t)),
    );
    // Its answer comes after forty minutes: nobody gave up before, nor in the seconds the answer takes.
    let early = tokio::time::timeout(SILENT + Duration::from_secs(60), wait).await;
    assert!(early.is_err(), "{early:?}");
    let told = told.into_inner();
    let silent: Vec<Duration> =
        told.iter().filter_map(|(_, t)| if let Told::Silent(d) = t { Some(*d) } else { None }).collect();
    assert!(silent[0] >= SAY_UNDOING && silent[0] < SAY_UNDOING + Duration::from_secs(2), "{:?}", silent[0]);
    assert!(silent.len() > 2_000 && silent.is_sorted(), "{}", silent.len());
    assert!(matches!(told.last(), Some((_, Told::Came(_)))), "{:?}", told.last());
    // One that goes on sending is given up as ever.
    let begun = Instant::now();
    let why = given_up(|| begun.elapsed().as_millis() as u64, Limits { silence: None, all: STOP_LIMIT }, |_| {}).await;
    assert_eq!(why, DbError::StopEndless(STOP_LIMIT));
}
