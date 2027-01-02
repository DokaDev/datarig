//! Timers and frames: the event loop wakes only when something waits for
//! time ([`App::next_tick`]), a paging countdown wakes it once a second, a mouse move draws no
//! frame, and a large text is autosaved when typing pauses instead of every second.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbEvent, SessionRole};
use datarig_core::paths::Paths;
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::Lang;
use datarig_tui::app::{AUTOSAVE, AUTOSAVE_LARGE, AppEvent, CANCEL_GRACE, EventTarget, FINE_TICK, Paging, Results};
use datarig_tui::widgets::editor::Editor;
use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::time::Duration;

/// Run the statement under the cursor and answer with a first page with more rows to come.
fn open_portal(h: &mut Harness) {
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    let columns = Some(vec![meta("id", "int8", true, false)]);
    let rows = (0..500).map(|i| vec![Some(i.to_string())]).collect();
    h.tab_db(0, DbEvent::Page { id, columns, rows, more: true, elapsed: Duration::from_millis(1) });
    h.app.transient = None;
}

#[test]
fn nothing_waiting_means_no_timer() {
    let mut h = Harness::connected(Lang::En);
    h.app.transient = None;
    assert_eq!(h.app.next_tick(h.clock.now()), None);
    // A running statement counts its time in tenths.
    h.ctrl('e');
    h.app.transient = None;
    let now = h.clock.now();
    assert_eq!(h.app.next_tick(now), Some(now + FINE_TICK));
}

#[test]
fn a_countdown_wakes_the_loop_once_a_second_until_the_portal_closes() {
    let mut h = Harness::connected(Lang::En);
    open_portal(&mut h);
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { .. }));
    let mut wakes = 0;
    while matches!(h.app.tab().exec.paging, Paging::Open { .. }) {
        let now = h.clock.now();
        let next = h.app.next_tick(now).expect("the countdown needs a timer");
        let wait = next - now;
        assert!(wait > Duration::ZERO && wait <= Duration::from_secs(1), "{wait:?}");
        h.clock.advance(wait);
        h.app.on_tick(h.clock.now());
        wakes += 1;
        assert!(wakes < 40, "about one wake per second of the 30s countdown");
    }
    assert!((29..=32).contains(&wakes), "{wakes}");
    assert_eq!(h.app.tab().exec.paging, Paging::ClosedIdle);
    // A countdown that is already under way wakes at its next whole second.
    let mut h = Harness::connected(Lang::En);
    open_portal(&mut h);
    h.clock.advance(Duration::from_millis(400));
    let now = h.clock.now();
    assert_eq!(h.app.next_tick(now), Some(now + Duration::from_millis(600)));
}

#[test]
fn a_mouse_move_draws_no_frame() {
    let mut h = Harness::connected(Lang::En);
    let before = h.screen(160, 45);
    let at = |kind| Event::Mouse(MouseEvent { kind, column: 80, row: 20, modifiers: KeyModifiers::NONE });
    h.app.handle_event(at(MouseEventKind::Moved));
    assert!(h.app.take_idle_event(), "nothing to draw");
    assert_eq!(h.screen(160, 45), before);
    h.app.handle_event(at(MouseEventKind::Down(MouseButton::Left)));
    assert!(!h.app.take_idle_event(), "a click may change the screen");
}

#[test]
fn a_large_text_is_saved_when_typing_pauses_and_at_most_five_seconds_late() {
    let state = std::env::temp_dir().join(format!("datarig-flows-timers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut h = Harness::connected(Lang::En);
    h.app.set_paths(Paths { data: None, state: Some(state.clone()) });
    let big: String = (0..40_000).map(|i| format!("SELECT {i} FROM t WHERE x = 'a long enough line';\n")).collect();
    assert!(big.len() > datarig_tui::app::LARGE_TEXT);
    h.app.tab_mut().editor = Editor::new(&big);
    h.key(KeyCode::Char('i'));
    // Typing every 300 ms: the save waits for a pause, but not longer than AUTOSAVE_LARGE.
    let start = h.clock.now();
    let mut saved_at = None;
    for _ in 0..40 {
        h.key(KeyCode::Char('x'));
        h.advance(Duration::from_millis(300));
        if saved_at.is_none() && h.app.tab().doc.save_due.is_none() {
            saved_at = Some(h.clock.now() - start);
        }
    }
    let saved_at = saved_at.expect("saved while typing went on");
    assert!(saved_at > AUTOSAVE * 2 && saved_at <= AUTOSAVE_LARGE + Duration::from_millis(300), "{saved_at:?}");
    // A pause: saved within AUTOSAVE.
    h.key(KeyCode::Esc);
    h.advance(AUTOSAVE);
    assert!(h.app.tab().doc.save_due.is_none());
    assert!(!h.app.tab().dirty());
    // A small text keeps saving at most AUTOSAVE after an edit.
    h.app.tab_mut().editor = Editor::new("SELECT 1;");
    h.key(KeyCode::Char('i'));
    h.key(KeyCode::Char('x'));
    let due = h.app.tab().doc.save_due.expect("due");
    h.advance(Duration::from_millis(300));
    h.key(KeyCode::Char('y'));
    assert_eq!(h.app.tab().doc.save_due, Some(due), "later edits do not push it back");
    let _ = std::fs::remove_dir_all(&state);
}

/// Cancel always ends a running tab, even when its session never answers (a wedged driver or
/// connection): after `CANCEL_GRACE` the run is marked cancelled, the session is closed, its
/// late events are ignored, and the next run opens a new connection.
#[test]
fn a_cancel_nobody_answers_still_ends_the_run() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    let (id, qid, generation) = {
        let t = h.app.tab();
        (t.id, t.exec.query_id, t.exec.generation)
    };
    h.ctrl('c');
    assert!(h.session_cancelled(query));
    h.advance(CANCEL_GRACE - Duration::from_millis(100));
    assert!(h.app.tab().exec.running.is_some(), "still waiting for the session");
    assert!(!h.session_closed(query));
    h.advance(Duration::from_millis(100));
    assert!(h.app.tab().exec.running.is_none(), "the tab no longer runs");
    assert!(matches!(h.app.tab().results, Results::Cancelled));
    assert!(h.session_closed(query), "the unanswering session is closed");
    let said = "The connection did not answer the cancel, so it was closed. Whether the statement stopped could not";
    assert!(h.status(200, 30).contains(said), "{}", h.status(200, 30));
    // What the old session says late changes nothing.
    let late = DbEvent::Done {
        id: qid,
        outcome: datarig_core::driver::Outcome::Command("SELECT".into()),
        elapsed: Duration::ZERO,
    };
    h.app.on_app_event(AppEvent::Db { target: EventTarget::Tab(id), generation, ev: late });
    assert!(matches!(h.app.tab().results, Results::Cancelled));
    // The next run connects again.
    let before = h.roles().len();
    h.ctrl('e');
    assert!(h.app.tab().exec.running.is_some());
    assert_eq!(h.roles().len(), before + 1, "a new query session");
    // A cancel that is answered in time closes nothing.
    let query = h.roles().len() - 1;
    h.tab_db(0, DbEvent::Connected);
    h.ctrl('c');
    let qid = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Failed { id: qid, error: "canceling statement".into(), cancelled: true });
    h.advance(CANCEL_GRACE * 2);
    assert!(!h.session_closed(query));
    assert!(h.app.tab().exec.session.is_some());
}

/// With a transaction open, neither the statement's end nor the rollback is known then.
#[test]
fn a_cancel_nobody_answers_in_a_transaction_does_not_say_it_was_rolled_back() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    h.ctrl('c');
    h.advance(CANCEL_GRACE);
    let status = h.status(260, 30);
    let said = "Whether the statement stopped and the open transaction was rolled back could not be confirmed";
    assert!(status.contains(said), "{status}");
}

/// A cancel the server took whose statement then rolls back for long, saying nothing (a large
/// `UPDATE` undone row by row): the tab keeps waiting, says it is cancelling, and keeps its
/// session and the transaction; the cancelled answer ends the run.
#[test]
fn a_cancel_answered_late_keeps_the_session_and_its_transaction() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    let qid = h.app.tab().exec.query_id;
    h.ctrl('c');
    assert!(h.session_cancelled(query));
    for wait in [Duration::from_secs(6), Duration::from_secs(20)] {
        h.advance(wait);
        assert!(h.app.tab().exec.running.is_some(), "still waiting for the session");
        assert!(!h.session_closed(query));
        assert!(h.status(120, 30).contains("Cancelling…"), "{}", h.status(120, 30));
    }
    let failed = DbEvent::Failed { id: qid, error: datarig_core::driver::DbError::Cancelled, cancelled: true };
    h.tab_db(0, failed);
    assert!(h.app.tab().exec.running.is_none());
    assert!(matches!(h.app.tab().results, Results::Cancelled));
    assert!(!h.session_closed(query));
    assert!(h.app.tab().exec.session.is_some(), "the session stays");
    assert!(h.app.tab().exec.tx_open, "and so does the transaction");
}

/// While the server is still stopping the statement, the session says so every few seconds
/// (`Stopping`): the tab says it too, and waits as long as that lasts, past the last-resort
/// bound counted from the cancel; once the session says nothing at all for that long, the tab
/// gives up.
#[test]
fn a_session_that_says_the_server_still_stops_the_statement_is_waited_for() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    let qid = h.app.tab().exec.query_id;
    h.ctrl('c');
    for _ in 0..3 {
        h.advance(CANCEL_GRACE - Duration::from_secs(1));
        h.tab_db(0, DbEvent::Stopping { id: qid });
        assert!(h.app.tab().exec.running.is_some());
        assert!(!h.session_closed(query));
    }
    let status = h.status(160, 30);
    assert!(status.contains("Cancelling… the server is still stopping the statement"), "{status}");
    h.advance(CANCEL_GRACE);
    assert!(h.app.tab().exec.running.is_none(), "nothing for the whole bound: given up");
    assert!(h.session_closed(query));
}

/// A stopped statement whose rows are still on their way: said, with how much came, and the session kept as long
/// as more comes. Not cancelled by the user (a limit of rows), a first `Ctrl+C` closes nothing; a second one
/// closes the connection at once.
#[test]
fn a_second_cancel_closes_a_session_that_still_reads_what_was_sent() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.tab_db(0, DbEvent::Draining(Some(2_000_000)));
    let status = h.status(160, 30);
    assert!(status.contains("Reading what the server had already sent: 1.9 MB"), "{status}");
    h.ctrl('c');
    assert!(!h.session_closed(query) && h.app.tab().exec.running.is_some());
    let status = h.status(160, 30);
    assert!(status.contains("Cancelling… reading what the server had already sent: 1.9 MB"), "{status}");
    assert!(status.contains("Ctrl+C again closes the connection"), "{status}");
    for _ in 0..3 {
        h.advance(CANCEL_GRACE - Duration::from_secs(1));
        h.tab_db(0, DbEvent::Draining(Some(3_000_000)));
        assert!(!h.session_closed(query));
    }
    h.ctrl('c');
    assert!(h.session_closed(query) && h.app.tab().exec.running.is_none());
    let status = h.status(160, 30);
    assert!(status.contains("You closed this tab's connection"), "{status}");
}

/// Once the rest is read, a second `Ctrl+C` closes nothing, as before.
#[test]
fn a_second_cancel_closes_nothing_once_the_rest_is_read() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.ctrl('c');
    h.tab_db(0, DbEvent::Draining(Some(2_000_000)));
    h.tab_db(0, DbEvent::Draining(None));
    h.ctrl('c');
    assert!(!h.session_closed(query) && h.app.tab().exec.running.is_some());
}

/// With a transaction open, closing the connection loses it: asked first, and reading on is the default. The
/// question goes when the rest has come.
#[test]
fn closing_a_session_that_still_reads_asks_about_its_transaction() {
    let mut h = Harness::connected(Lang::En);
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Block(true));
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.ctrl('c');
    h.tab_db(0, DbEvent::Draining(Some(1)));
    h.ctrl('c');
    let asks = |h: &Harness| h.app.overlays.confirm().is_some();
    assert!(asks(&h) && !h.session_closed(query));
    h.key(KeyCode::Enter);
    assert!(!asks(&h) && !h.session_closed(query), "it reads on");
    h.ctrl('c');
    assert!(asks(&h));
    h.tab_db(0, DbEvent::Draining(None));
    h.advance(Duration::from_millis(100));
    assert!(!asks(&h) && !h.session_closed(query), "nothing to ask any more");

    let mut h = Harness::connected(Lang::En);
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Block(true));
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.ctrl('c');
    h.tab_db(0, DbEvent::Draining(Some(2)));
    h.ctrl('c');
    h.key(KeyCode::Char('y'));
    assert!(h.session_closed(query));
    let status = h.status(260, 30);
    assert!(status.contains("rolls back what was not committed"), "{status}");
}

/// A procedure or a text that is run may have committed the transaction before it was stopped: that it is rolled back
/// is not said, neither in the question nor after it, nor when datarig gives the session up.
#[test]
fn a_stopped_statement_that_may_have_committed_is_not_said_to_be_rolled_back() {
    use datarig_core::driver::DbError;
    let open = |sql: &str| {
        let p = ConnectionConfig { driver: "sqlserver".into(), ..ConnectionConfig::test_db() };
        let mut h = Harness::connected_with(&Config { connections: vec![p], ..Config::default() }, Lang::En);
        h.tab_db(0, DbEvent::TxOpen(true));
        h.tab_db(0, DbEvent::Block(true));
        h.app.run(vec![sql.to_string()]);
        if h.app.overlays.run_confirm().is_some() {
            h.keys("y");
        }
        assert!(h.app.tab().exec.running.is_some(), "{sql}: {}", h.screen(160, 30));
        h
    };
    for (sql, sure) in [
        ("SELECT * FROM dbo.t", true),
        ("INSERT INTO dbo.t OUTPUT inserted.id SELECT 1", true),
        ("EXEC('COMMIT; SELECT * FROM dbo.t')", false),
        ("EXEC dbo.p", false),
        ("COMMIT; SELECT * FROM dbo.t", false),
    ] {
        let mut h = open(sql);
        let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
        h.ctrl('c');
        h.tab_db(0, DbEvent::Draining(Some(2_000_000)));
        h.ctrl('c');
        let asked = h.screen(160, 30);
        assert_eq!(asked.contains("Enter wait · y close and roll back"), sure, "{sql}: {asked}");
        assert_eq!(asked.contains("may have committed"), !sure, "{sql}: {asked}");
        h.key(KeyCode::Char('y'));
        assert!(h.session_closed(query));
        let status = h.status(400, 30);
        assert_eq!(status.contains("rolls back what was not committed"), sure, "{sql}: {status}");
        assert_eq!(
            status.contains("Not known if the transaction was committed or rolled back"),
            !sure,
            "{sql}: {status}"
        );
        h.app.run(vec!["SELECT 1".to_string()]);
        h.tab_db(0, DbEvent::Connected);
        let status = h.status(400, 30);
        assert_eq!(status.contains("the transaction that was open is gone"), sure, "{sql}: {status}");

        // Given up by datarig after the cancel: the driver says the run cancelled, then why the session ended.
        for error in [DbError::StopNoAnswer(Duration::from_secs(30)), DbError::StopEndless(Duration::from_secs(900))] {
            let mut h = open(sql);
            let id = h.app.tab().exec.query_id;
            h.ctrl('c');
            h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true });
            h.tab_db(0, DbEvent::Lost { error });
            let status = h.status(400, 30);
            assert_eq!(status.contains("what was not committed is rolled back"), sure, "{sql}: {status}");
            assert_eq!(status.contains("Not known if it was committed"), !sure, "{sql}: {status}");
            let said = h.app.tab().exec.run.notes.iter().map(|n| h.app.i18n.msg(&n.msg).to_string());
            let said = said.collect::<Vec<_>>().join("\n");
            assert_eq!(said.contains("rolls back what was not committed"), sure, "{sql}: {said}");
        }
    }
}

/// In a narrow window the status bar still says how much came and which key closes the connection.
#[test]
fn a_narrow_bar_says_how_much_came_and_how_to_close() {
    let mut h = Harness::connected(Lang::En);
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Block(true));
    h.ctrl('e');
    h.ctrl('c');
    h.tab_db(0, DbEvent::Draining(Some(2_000_000)));
    let status = h.status(112, 30);
    assert!(status.contains("1.9 MB came · Ctrl+C closes"), "{status}");
}

/// A session that datarig itself gave up: said so, with the transaction that went with it.
#[test]
fn a_session_given_up_says_why_and_that_its_transaction_is_gone() {
    use datarig_core::driver::DbError;
    for (error, why) in [
        (DbError::StopNoAnswer(Duration::from_secs(30)), "the server sent nothing for 30.0s"),
        (DbError::StopEndless(Duration::from_secs(900)), "the server was still sending after 900.0s"),
    ] {
        for tx in [false, true] {
            let mut h = Harness::connected(Lang::En);
            h.tab_db(0, DbEvent::TxOpen(tx));
            h.tab_db(0, DbEvent::Block(tx));
            h.ctrl('e');
            let id = h.app.tab().exec.query_id;
            h.ctrl('c');
            h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true });
            h.tab_db(0, DbEvent::Lost { error: error.clone() });
            let status = h.status(260, 30);
            assert!(status.contains("datarig closed the session") && status.contains(why), "{status}");
            assert_eq!(status.contains("what was not committed is rolled back"), tx, "{status}");
        }
    }
}

/// A cancel the server refuses of a statement that sends nothing: the session waits (cutting
/// would not stop it) and says so every few seconds. The tab says plainly that the statement
/// runs on, keeps the session past the last-resort bound as long as the session speaks, and
/// takes the run's answer when it comes.
#[test]
fn a_refused_cancel_of_a_silent_statement_is_said_and_waited_for() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    let qid = h.app.tab().exec.query_id;
    h.ctrl('c');
    for _ in 0..3 {
        h.advance(CANCEL_GRACE - Duration::from_secs(1));
        h.tab_db(0, DbEvent::CancelRefused { id: qid });
        assert!(h.app.tab().exec.running.is_some());
        assert!(!h.session_closed(query));
    }
    let status = h.status(260, 30);
    assert!(
        status.contains(
            "The server refused the cancel: the statement runs as another account and will run to its end. \
             Closing the tab won't stop it. Ask a DBA or the routine's owner to KILL it."
        ),
        "{status}"
    );
    let failed = DbEvent::Failed { id: qid, error: datarig_core::driver::DbError::Cancelled, cancelled: true };
    h.tab_db(0, failed);
    assert!(h.app.tab().exec.running.is_none());
    assert!(matches!(h.app.tab().results, Results::Cancelled));
    assert!(h.app.tab().exec.session.is_some(), "the session stays");
    let notes =
        |h: &Harness| h.app.tab().exec.run.notes.iter().map(|n| n.render(&h.app.i18n).to_string()).collect::<Vec<_>>();
    assert!(notes(&h).is_empty(), "stopped after all (an administrator's KILL): nothing to note");

    // One that ends by itself: said in Messages.
    h.ctrl('e');
    let qid = h.app.tab().exec.query_id;
    h.ctrl('c');
    h.tab_db(0, DbEvent::CancelRefused { id: qid });
    let done = DbEvent::Done {
        id: qid,
        outcome: datarig_core::driver::Outcome::Affected(3),
        elapsed: Duration::from_secs(90),
    };
    h.tab_db(0, done);
    assert!(h.app.tab().exec.running.is_none());
    let notes = notes(&h);
    assert!(notes.iter().any(|n| n == "The statement ran to its end after the server refused the cancel"), "{notes:?}");
}

/// A cancel the driver could not send ends the run cancelled and loses the session, and the
/// status says so with the reason: the reason's own words, its detail in `errors.log` (where
/// the words point). Said so however long the driver took to give up on it (its own bound, 10 s
/// for PostgreSQL, is well within the tab's last resort).
#[test]
fn a_cancel_that_was_not_sent_says_why() {
    use datarig_core::driver::{CancelFailure, DbError};
    use datarig_core::fault::{Fault, FaultKind};
    for (n, after) in [Duration::ZERO, Duration::from_secs(12)].into_iter().enumerate() {
        let state = std::env::temp_dir().join(format!("datarig-cancel-unsent-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).unwrap();
        let mut h = Harness::connected(Lang::En);
        h.app.set_paths(Paths { data: None, state: Some(state.clone()) });
        h.ctrl('e');
        let qid = h.app.tab().exec.query_id;
        h.ctrl('c');
        h.advance(after);
        assert!(h.app.tab().exec.running.is_some(), "{after:?}: still waiting for the session");
        h.tab_db(0, DbEvent::Failed { id: qid, error: DbError::Cancelled, cancelled: true });
        let fault = Fault::new(FaultKind::Other, "ssh channel open refused by the bastion");
        let why = CancelFailure::NotSent(Box::new(DbError::Connection(fault)));
        h.tab_db(0, DbEvent::Lost { error: DbError::CancelNotTaken(why) });
        assert!(h.app.tab().exec.running.is_none());
        let status = h.status(400, 30);
        assert!(status.contains("the request to stop the statement could not reach the server"), "{status}");
        assert!(status.contains("(could not talk to the server"), "the reason: {status}");
        assert!(status.contains("may still run on the server"), "{status}");
        assert!(!status.contains("did not answer"), "{status}");
        let log = std::fs::read_to_string(state.join("errors.log")).expect("logged");
        assert!(log.contains("ssh channel open refused by the bastion"), "{log}");
        let _ = std::fs::remove_dir_all(&state);
    }
}

/// The tab's last resort on a cancel nobody answers outlasts the PostgreSQL driver's own bound
/// on a cancel that cannot be sent: the driver says why first, never the tab's "did not
/// answer".
#[test]
fn the_last_resort_outlasts_the_bound_on_a_cancel_not_sent() {
    assert!(datarig_driver_postgres::CANCEL_DIAL * 2 <= CANCEL_GRACE, "{:?}", datarig_driver_postgres::CANCEL_DIAL);
}

const UNDOES: &str = "the server may still be undoing changes";

/// A tab whose statement was cancelled, and whose server has said nothing since for `silent` seconds.
fn undoing(tx: bool, silent: u64) -> (Harness, usize) {
    let mut h = Harness::connected(Lang::En);
    if tx {
        h.tab_db(0, DbEvent::TxOpen(true));
        h.tab_db(0, DbEvent::Block(true));
    }
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.ctrl('c');
    h.tab_db(0, DbEvent::MayUndo(Some(Duration::from_secs(silent))));
    (h, query)
}

/// A server that may still be undoing changes is never given up (#1325): said, with how long it takes, and how to
/// leave. A second `Ctrl+C` closes the connection, and says that the server goes on.
#[test]
fn a_server_that_may_be_undoing_changes_is_waited_for_and_can_be_left() {
    let (mut h, query) = undoing(false, 42);
    let status = h.status(200, 30);
    assert!(status.contains(&format!("Cancelling… {UNDOES}: 42")), "{status}");
    assert!(status.contains("Ctrl+C again closes the connection"), "{status}");
    for _ in 0..30 {
        h.advance(CANCEL_GRACE - Duration::from_secs(1));
        h.tab_db(0, DbEvent::MayUndo(Some(Duration::from_secs(60))));
        assert!(!h.session_closed(query) && h.app.tab().exec.running.is_some());
    }
    h.ctrl('c');
    assert!(h.session_closed(query) && h.app.tab().exec.running.is_none());
    let status = h.status(300, 30);
    assert!(status.contains("The server may still be undoing changes: it goes on until they are undone"), "{status}");
    assert!(status.contains("rows may stay locked until then"), "{status}");

    // Answered: nothing is left to close.
    let (mut h, query) = undoing(false, 5);
    h.tab_db(0, DbEvent::MayUndo(None));
    assert!(!h.status(200, 30).contains(UNDOES));
    h.ctrl('c');
    assert!(!h.session_closed(query));
}

/// With a transaction open, leaving is asked about, and waiting is the default. The question goes with the answer.
#[test]
fn leaving_a_server_that_undoes_changes_asks_about_the_transaction() {
    let (mut h, query) = undoing(true, 5);
    h.ctrl('c');
    let screen = h.screen(160, 45);
    let text: String = screen.replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(h.app.overlays.confirm().is_some() && text.contains("Close the connection?"), "{screen}");
    assert!(screen.contains("undoing changes"), "{screen}");
    h.key(KeyCode::Enter);
    assert!(h.app.overlays.confirm().is_none() && !h.session_closed(query));
    h.ctrl('c');
    h.tab_db(0, DbEvent::MayUndo(None));
    h.advance(Duration::from_millis(100));
    assert!(h.app.overlays.confirm().is_none() && !h.session_closed(query), "answered");
    h.app.transient = None;
    h.tab_db(0, DbEvent::MayUndo(Some(Duration::from_secs(9))));
    h.ctrl('c');
    h.seen();
    h.key(KeyCode::Char('y'));
    assert!(h.session_closed(query));
    let status = h.status(300, 30);
    assert!(
        status.contains("rolls back what was not committed") && status.contains("rows may stay locked"),
        "{status}"
    );
}

/// The rollback after a measured statement: named, and the first `Ctrl+C` says that nothing stops it.
#[test]
fn the_rollback_of_a_measured_statement_is_named_and_not_cancelled() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let query = h.roles().iter().position(|r| *r == SessionRole::Query).expect("the tab's session");
    h.tab_db(0, DbEvent::MayUndo(Some(Duration::from_secs(42))));
    let status = h.status(200, 30);
    assert!(status.contains("Undoing the measured statement: 42"), "{status}");
    h.ctrl('c');
    assert!(!h.session_closed(query) && h.app.tab().exec.running.is_some_and(|r| r.cancelling.is_none()));
    let status = h.status(200, 30);
    assert!(status.contains("A rollback cannot be cancelled. Ctrl+C again closes the connection"), "{status}");
    h.ctrl('c');
    assert!(h.session_closed(query));
}

/// Closing the tab, disconnecting and quitting do not wait for the answer, and say that the server goes on.
#[test]
fn leaving_does_not_wait_for_a_server_that_undoes_changes() {
    let goes_on = "it goes on until they are undone, and rows may stay locked until then";
    let (mut h, query) = undoing(false, 5);
    let id = h.app.tab().id;
    h.app.dispatch(datarig_tui::app::action::Action::CloseTab);
    h.seen();
    h.key(KeyCode::Char('y'));
    assert!(h.session_closed(query) && h.app.tabs.get(id).is_none());
    assert!(h.status(300, 30).contains(goes_on), "{}", h.status(300, 30));

    let (mut h, query) = undoing(false, 5);
    h.app.dispatch(datarig_tui::app::action::Action::DisconnectCurrent);
    h.seen();
    h.key(KeyCode::Char('y'));
    assert!(h.session_closed(query));
    assert!(h.status(300, 30).contains(goes_on), "{}", h.status(300, 30));

    let (mut h, query) = undoing(false, 5);
    h.app.dispatch(datarig_tui::app::action::Action::Quit);
    h.seen();
    h.key(KeyCode::Char('y'));
    assert!(h.app.quit && h.session_closed(query), "at once");
    assert_eq!(
        h.app.parting,
        [
            "local-pg: the server may still be undoing changes. It goes on until they are undone, and rows may stay locked \
          until then"
        ]
    );
}
