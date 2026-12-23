//! Timers and frames: the event loop wakes only when something waits for
//! time ([`App::next_tick`]), a paging countdown wakes it once a second, a mouse move draws no
//! frame, and a large text is autosaved when typing pauses instead of every second.

use crate::common;

use common::*;
use datarig_core::driver::{DbEvent, SessionRole};
use datarig_core::paths::Paths;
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
