//! Changes that wait while their tab's session ends: where it stood is asked as soon as something waits, and an
//! Apply opens a session, compares the two first and then applies them, or says why not and how to keep them.

use crate::common;

use common::*;
use datarig_core::driver::{AppliedStep, ApplyError, ApplyFailure, ApplyTx, DbCommand, DbError, DbEvent, TxOutcome};
use datarig_core::edit::{Expect, Hidden, Moved, Place, Step};
use datarig_i18n::{Label, Lang, Msg};
use datarig_tui::app::edit::EditState;
use datarig_tui::app::{Focus, Results};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use std::sync::Arc;
use std::time::Duration;

const SQL: &str = "SELECT id, email FROM shop.users";

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

fn edits(h: &Harness) -> &EditState {
    match &h.app.tab().results {
        Results::Rows(rs) => &rs.edit,
        _ => panic!("no row result"),
    }
}

/// The users' rows read on the tab's session, with one cell changed; the questions where the session stands.
fn waiting(lang: Lang) -> (Harness, Vec<(u64, Arc<str>)>) {
    waiting_beside(lang, "b@x")
}

/// [`waiting`], the other row's e-mail being `second`.
fn waiting_beside(lang: Lang, second: &str) -> (Harness, Vec<(u64, Arc<str>)>) {
    let mut h = Harness::connected(lang);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.run(vec![SQL.to_string()]);
    h.tab_db(0, DbEvent::Connected);
    let id = h.app.tab().exec.query_id;
    let columns = vec![meta_from("id", "int8", true, USERS, 1), meta_from("email", "text", false, USERS, 2)];
    let rows = vec![vec![s("1"), s("a@x")], vec![s("2"), s(second)]];
    h.tab_db(0, DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
    h.keys("le");
    let name = h.app.profiles[0].name.clone();
    let result = Ok(Box::new(users_structure()));
    h.meta_db(&name, DbEvent::Structure { schema: "shop".into(), table: "users".into(), result });
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    assert!(places(&mut h).is_empty(), "nothing waits yet");
    for _ in 0..3 {
        h.key(KeyCode::Backspace);
    }
    h.type_text("z@x");
    h.key(KeyCode::Enter);
    let asked = places(&mut h);
    (h, asked)
}

/// The questions sent since the last call, each with its first statement.
fn places(h: &mut Harness) -> Vec<(u64, Arc<str>)> {
    let place = |c: DbCommand| match c {
        DbCommand::LoadPlace { id, asks } => Some((id, asks[0].clone())),
        _ => None,
    };
    h.sent().into_iter().filter_map(place).collect()
}

fn place(ask: &Arc<str>) -> Place {
    Place::new(ask.clone(), [("table".to_string(), s("7")), ("TimeZone".to_string(), s("UTC"))])
}

/// [`waiting`], the session's answer there and the session gone since.
fn lost(lang: Lang) -> Harness {
    let (mut h, asked) = waiting(lang);
    let [(id, ask)] = &asked[..] else { panic!("{asked:?}") };
    h.tab_db(0, DbEvent::Placed { id: *id, result: Ok(place(ask)) });
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    h.app.transient = None;
    h
}

fn said(h: &mut Harness) -> Option<Msg> {
    h.app.transient.take().map(|(n, _)| n.msg)
}

/// What a session answers when each step of `steps` stood.
fn stood(steps: &[Step]) -> Vec<AppliedStep> {
    steps.iter().map(|s| AppliedStep { count: s.expect.count(), ..AppliedStep::default() }).collect()
}

/// The Apply sent since the last call.
fn applies(h: &mut Harness) -> Option<(u64, Vec<Step>, ApplyTx)> {
    h.sent().into_iter().find_map(|c| match c {
        DbCommand::ApplyEdits { id, steps, tx } => Some((id, steps, tx)),
        _ => None,
    })
}

/// `space d a` opens a session, and the question comes once it is there; `y` answers it.
fn applied_again(h: &mut Harness) -> (u64, Vec<Step>, ApplyTx) {
    let before = h.roles().len();
    h.command("apply");
    assert_eq!(h.roles().len(), before + 1, "a session opens: {:?}", h.app.transient);
    assert_eq!(said(h), Some(Label::EditAskConnecting.into()));
    h.tab_db(0, DbEvent::Connected);
    let screen = buffer_text(h.draw(160, 40).backend().buffer());
    assert!(screen.contains("Read on an earlier session") && screen.contains("y apply"), "{screen}");
    h.seen();
    h.key(KeyCode::Char('y'));
    applies(h).expect("an Apply")
}

#[test]
fn where_the_session_stands_is_asked_once_for_changes_that_wait() {
    let (mut h, asked) = waiting(Lang::En);
    let [(id, ask)] = &asked[..] else { panic!("{asked:?}") };
    assert!(ask.contains("pg_control_system"), "{ask}");
    h.tab_db(0, DbEvent::Placed { id: *id, result: Ok(place(ask)) });
    h.keys("jD");
    assert!(places(&mut h).is_empty(), "known");
    // Not told: asked again for other changes.
    let (mut h, asked) = waiting(Lang::En);
    h.tab_db(0, DbEvent::Placed { id: asked[0].0, result: Err(DbError::NotSupported) });
    assert!(places(&mut h).is_empty());
    h.keys("jD");
    h.tab_db(0, DbEvent::SessionPerTransaction { refused: Vec::new() });
    assert_eq!(places(&mut h).len(), 1);
}

#[test]
fn an_apply_after_the_session_ended_compares_the_new_one_first() {
    let mut h = lost(Lang::En);
    let (id, steps, _) = applied_again(&mut h);
    assert!(matches!(steps[0].expect, Expect::Place(_)), "{steps:#?}");
    assert!(steps.iter().skip(1).all(|s| !matches!(s.expect, Expect::Place(_))));
    h.tab_db(0, DbEvent::Applied { id, result: Ok(stood(&steps)) });
    assert!(edits(&h).applied.is_some() && edits(&h).batch.is_empty() && !edits(&h).moved());

    // On the session that read the rows nothing is compared.
    let (mut h, _) = waiting(Lang::En);
    h.command("apply");
    h.key(KeyCode::Char('y'));
    let (_, steps, _) = applies(&mut h).expect("an Apply");
    assert!(steps.iter().all(|s| !matches!(s.expect, Expect::Place(_))));
}

/// Statements of long values are written once the session is there, and the question comes after them.
#[test]
fn long_values_are_prepared_for_the_session_that_came_after() {
    let (mut h, asked) = waiting_beside(Lang::En, &"x'y".repeat(100_000));
    h.tab_db(0, DbEvent::Placed { id: asked[0].0, result: Ok(place(&asked[0].1)) });
    h.keys("jD");
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    h.command("apply");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    h.app.set_events(tx);
    h.tab_db(0, DbEvent::Connected);
    assert!(h.app.ask.is_none());
    assert!(h.status(120, 40).contains("Preparing 2 changes"), "{}", h.status(120, 40));
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while h.app.ask.is_none() {
        assert!(std::time::Instant::now() < until, "no statements came");
        match rx.try_recv() {
            Ok(ev) => h.app.on_app_event(ev),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    h.draw(160, 40);
    h.seen();
    h.key(KeyCode::Char('y'));
    let (_, steps, _) = applies(&mut h).expect("an Apply");
    assert!(matches!(steps[0].expect, Expect::Place(_)));
    assert!(steps.iter().any(|s| s.sql.starts_with("DELETE ")));
}

#[test]
fn a_session_that_stands_elsewhere_says_what_is_another_one_and_keeps_the_changes() {
    let other = |name: &str| Moved::Other { name: name.into(), was: s("UTC"), now: s("Asia/Seoul") };
    for (why, want) in [
        (other("TimeZone"), "TimeZone is Asia/Seoul now, not UTC"),
        (other("table"), "the table is another one now"),
        (other("schema_version"), "the structure of the file is another one now"),
        (other("server"), "the server is another one now"),
        (Moved::NoTable, "the table is another one now"),
        (Moved::Hidden(Hidden::Trigger), "a trigger or a rule may use settings"),
    ] {
        let mut h = lost(Lang::En);
        let (id, ..) = applied_again(&mut h);
        let why = ApplyError::Moved(why);
        h.tab_db(0, DbEvent::Applied { id, result: Err(ApplyFailure { step: Some(0), why }) });
        let msg = said(&mut h).expect("said");
        let text = h.app.i18n.msg(&msg).to_string();
        assert!(text.starts_with("Nothing was applied") && text.contains(want), "{text}");
        assert!(text.contains("Space d p, then c"), "{text}");
        assert_eq!(edits(&h).batch.counts().total(), 1);
    }
    // Set as it was, without losing them, they are applied.
    let mut h = lost(Lang::En);
    let (id, ..) = applied_again(&mut h);
    let why = ApplyError::Moved(other("TimeZone"));
    h.tab_db(0, DbEvent::Applied { id, result: Err(ApplyFailure { step: Some(0), why }) });
    h.app.run(vec!["SET TimeZone = 'UTC'".to_string()]);
    let sent = h.sent().into_iter().find_map(|c| match c {
        DbCommand::Execute { id, .. } => Some(id),
        _ => None,
    });
    assert_eq!(edits(&h).batch.counts().total(), 1);
    let outcome = datarig_core::driver::Outcome::Command("SET".into());
    h.tab_db(0, DbEvent::Done { id: sent.expect("sent, nothing asked"), outcome, elapsed: Duration::ZERO });
    assert_eq!(edits(&h).batch.counts().total(), 1, "still there");
}

/// Not told, or with changes of its own not committed: nothing is opened or sent, and it says how to keep them.
#[test]
fn what_is_not_known_of_the_session_keeps_the_changes_from_another_one() {
    for how in ["not told", "open transaction"] {
        let (mut h, asked) = waiting(Lang::En);
        if how == "open transaction" {
            h.tab_db(0, DbEvent::Placed { id: asked[0].0, result: Ok(place(&asked[0].1)) });
            h.tab_db(0, DbEvent::Block(true));
            h.app.tab_mut().exec.tx.as_mut().expect("open").changes = 1;
            h.tab_db(0, DbEvent::TxOpen(true));
        }
        h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
        h.app.transient = None;
        let before = h.roles().len();
        h.command("apply");
        assert!(matches!(said(&mut h), Some(Msg::EditConnectionLostPending { .. })), "{how}");
        assert_eq!((h.roles().len(), applies(&mut h).is_none()), (before, true), "{how}");
        assert_eq!(edits(&h).batch.counts().total(), 1, "{how}");
    }
    // One that ended before the session did stands in the way of nothing.
    let (mut h, asked) = waiting(Lang::En);
    h.tab_db(0, DbEvent::Placed { id: asked[0].0, result: Ok(place(&asked[0].1)) });
    h.tab_db(0, DbEvent::Block(true));
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::TxEnded { id: 0, outcome: TxOutcome::Committed });
    h.tab_db(0, DbEvent::Block(false));
    h.tab_db(0, DbEvent::TxOpen(false));
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    h.app.transient = None;
    applied_again(&mut h);
}

/// Another tab shown while the session opens, or none opened: nothing is asked later.
#[test]
fn an_apply_that_waits_for_its_session_ends_with_its_tab_or_the_session() {
    for how in ["tab", "failed"] {
        let mut h = lost(Lang::En);
        h.command("apply");
        match how {
            "tab" => h.key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL),
            _ => h.tab_db(0, DbEvent::ConnectFailed { error: DbError::Closed, auth: false }),
        }
        if how == "tab" {
            h.tab_db(0, DbEvent::Connected);
        }
        assert!(h.app.ask.is_none() && h.app.apply_opens.is_none(), "{how}");
        assert!(applies(&mut h).is_none(), "{how}");
    }
}
