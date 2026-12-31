//! Editing a result's cells: the first edit key reads the table's structure (once), and the
//! press is done when it comes; the cell editor, NULL and DEFAULT, undo and redo, a column's
//! selected cells as one change, the values of an enum or a boolean in a list; and the reasons
//! a result stays read-only, each said once per press with nothing changed.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::structure::{ColumnFill, TableStructure};
use datarig_core::driver::{ColumnMeta, DbCommand, DbError, DbEvent, ValueKind};
use datarig_core::edit::Value;
use datarig_core::policy::Policy;
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::risk::repeat::NotRepeatable;
use datarig_i18n::{Label, Lang, Msg};
use datarig_tui::app::edit::{EditState, Target};
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{Focus, Results};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{Event, KeyCode};
use std::time::Duration;

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

/// `shop.users`' id, email and nickname, three rows (the second without a nickname).
fn users_columns() -> Vec<ColumnMeta> {
    vec![
        meta_from("id", "int8", true, USERS, 1),
        meta_from("email", "text", false, USERS, 2),
        meta_from("nickname", "text", false, USERS, 4),
    ]
}

fn users_rows() -> Vec<Vec<Option<String>>> {
    vec![vec![s("1"), s("a@x"), s("ann")], vec![s("2"), s("b@x"), None], vec![s("3"), s("c@x"), s("cy")]]
}

/// Run `sql` and let `columns` and `rows` come back as its result, the grid focused.
fn answer(h: &mut Harness, sql: &str, columns: Vec<ColumnMeta>, rows: Vec<Vec<Option<String>>>) {
    h.app.run(vec![sql.to_string()]);
    let id = h.app.tab().exec.query_id;
    h.db(DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
}

/// Connected (the keys of `shop` read), the users' rows in the grid; nothing sent yet.
fn users(lang: Lang) -> Harness {
    let mut h = Harness::connected(lang);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    h.sent();
    h
}

/// The structures asked for since the last call.
fn asked(h: &mut Harness) -> Vec<(String, String)> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::LoadStructure { schema, table } => Some((schema, table)),
            _ => None,
        })
        .collect()
}

/// The metadata session answers with `shop.users`' structure (or why it could not be read).
fn structure(h: &mut Harness, result: Result<TableStructure, DbError>) {
    let name = h.app.profiles[0].name.clone();
    let result = result.map(Box::new);
    h.meta_db(&name, DbEvent::Structure { schema: "shop".into(), table: "users".into(), result });
}

/// The shown result's edits.
fn edits(h: &Harness) -> &EditState {
    match &h.app.tab().results {
        Results::Rows(rs) => &rs.edit,
        _ => panic!("no row result"),
    }
}

fn value(h: &Harness, row: usize, col: usize) -> Option<Value> {
    edits(h).batch.value(row, col).cloned()
}

/// What the status line said last (and forget it).
fn said(h: &mut Harness) -> Option<Msg> {
    h.app.transient.take().map(|(n, _)| n.msg)
}

/// Resolved: `e` on the first row's email, the structure answered, the editor closed again.
fn ready(lang: Lang) -> Harness {
    let mut h = users(lang);
    h.keys("le");
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    h.key(KeyCode::Esc);
    h.app.transient = None;
    h.sent();
    h
}

fn editor_text(h: &Harness) -> String {
    h.app.tab().cell_edit.as_ref().expect("the cell editor is open").input.text().to_string()
}

/// Clear the editor's text.
fn clear(h: &mut Harness) {
    for _ in 0..editor_text(h).chars().count() {
        h.key(KeyCode::Backspace);
    }
}

fn read_only(reason: &str) -> Option<Msg> {
    Some(Msg::EditReadOnly { reason: reason.into() })
}

fn refused(reason: &str) -> Option<Msg> {
    Some(Msg::EditRefused { reason: reason.into() })
}

#[test]
fn the_first_edit_key_reads_the_structure_once_and_opens_the_editor_when_it_comes() {
    let mut h = users(Lang::En);
    h.keys("le");
    assert_eq!(asked(&mut h), [("shop".to_string(), "users".to_string())]);
    assert_eq!(said(&mut h), Some(Label::EditLoading.into()));
    // Pressed again while it loads: said again, nothing sent.
    h.keys("e");
    assert_eq!(asked(&mut h), Vec::<(String, String)>::new());
    assert_eq!(said(&mut h), Some(Label::EditLoading.into()));
    assert_eq!(h.app.key_context(), Ctx::Grid);
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "the press is done once the structure came");
    assert_eq!(editor_text(&h), "a@x", "the value as read");
    h.type_text("y");
    h.key(KeyCode::Enter);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert_eq!(value(&h, 0, 1), Some(Value::Text("a@xy".into())));
    assert_eq!(edits(&h).batch.counts().total(), 1);
    let screen = h.screen(120, 40);
    assert!(screen.contains(" 1~│") && screen.contains("a@xy"), "{screen}");
    assert!(!screen.contains(" 2~│"), "{screen}");
    // Resolved: the next key opens the editor at once, on the pending value.
    h.keys("e");
    assert_eq!(asked(&mut h), Vec::<(String, String)>::new());
    assert_eq!(editor_text(&h), "a@xy");
}

#[test]
fn u_undoes_and_ctrl_r_redoes() {
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("1");
    h.key(KeyCode::Enter);
    h.keys("je");
    h.type_text("2");
    h.key(KeyCode::Enter);
    assert_eq!(edits(&h).batch.counts().total(), 2);
    h.keys("u");
    assert_eq!((value(&h, 0, 1), value(&h, 1, 1)), (Some(Value::Text("a@x1".into())), None));
    h.keys("u");
    assert_eq!(value(&h, 0, 1), None);
    h.keys("u");
    assert_eq!(said(&mut h), Some(Label::EditNothingToUndo.into()));
    h.ctrl('r');
    h.ctrl('r');
    assert_eq!(value(&h, 1, 1), Some(Value::Text("b@x2".into())));
    h.ctrl('r');
    assert_eq!(said(&mut h), Some(Label::EditNothingToRedo.into()));
    // The chords of `Space d` too, and revert drops the cursor's cell's change.
    h.keys(" du");
    assert_eq!(value(&h, 1, 1), None);
    h.keys(" dU");
    assert_eq!(value(&h, 1, 1), Some(Value::Text("b@x2".into())));
    h.keys(" dr");
    assert_eq!(value(&h, 1, 1), None);
    h.keys(" dr");
    assert_eq!(said(&mut h), Some(Label::EditNothingToRevert.into()));
}

#[test]
fn an_empty_text_is_the_empty_string_and_ctrl_n_ctrl_d_set_null_and_default() {
    let mut h = ready(Lang::En);
    // The nickname: nullable, no default.
    h.keys("le");
    clear(&mut h);
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 2), Some(Value::Text(String::new())), "never NULL");
    h.keys("e");
    assert_eq!(editor_text(&h), "");
    h.ctrl('n');
    assert_eq!(value(&h, 0, 2), Some(Value::Null));
    h.keys("e");
    h.ctrl('d');
    assert_eq!(said(&mut h), refused("nickname has no default"));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "refused: the editor stays");
    h.key(KeyCode::Esc);
    assert_eq!(value(&h, 0, 2), Some(Value::Null), "Esc changes nothing");
    // The email is NOT NULL.
    h.keys("he");
    h.ctrl('n');
    assert_eq!(said(&mut h), refused("email is NOT NULL"));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    h.key(KeyCode::Esc);
    assert_eq!(value(&h, 0, 1), None);
    // The actions without the editor.
    h.keys("l");
    h.keys(" dn");
    assert_eq!(value(&h, 0, 2), Some(Value::Null));
    h.keys("h");
    h.keys(" dn");
    assert_eq!(said(&mut h), refused("email is NOT NULL"));
    h.keys(" dD");
    assert_eq!(said(&mut h), refused("email has no default"));
}

/// The first two nicknames could not be read as text: one is not valid UTF-16, one not decoded.
fn unread_nicknames() -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    let mut columns = users_columns();
    columns[2].undecodable = true;
    let mut rows = users_rows();
    rows[0][2] = s("\u{FFFD}UTF-16:a\u{FFFD}b");
    rows[1][2] = s("\u{FFFD}0xC9A1");
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, rows);
    h.sent();
    h.keys("lle");
    structure(&mut h, Ok(users_structure()));
    h
}

/// What is shown for a value that could not be read is never the text the editor starts with: it
/// starts empty, says so, and with nothing typed changes no cell, of several selected none either.
#[test]
fn the_editor_never_starts_with_what_is_shown_for_a_value_not_read() {
    let mut h = unread_nicknames();
    for row in [0, 1] {
        assert_eq!((editor_text(&h), h.app.key_context()), (String::new(), Ctx::CellEdit), "row {row}");
        assert!(h.screen(120, 30).contains("the value could not be read as text"), "{}", h.screen(120, 30));
        h.key(KeyCode::Enter);
        assert_eq!(said(&mut h), Some(Label::EditUnreadStays.into()));
        assert!(edits(&h).batch.is_empty());
        h.keys("je");
    }
    assert_eq!(editor_text(&h), "cy", "a value read as text is edited as before");
    h.key(KeyCode::Esc);
    // The cursor on one, others selected with it.
    h.keys("vkke");
    assert_eq!(editor_text(&h), "");
    h.key(KeyCode::Enter);
    assert!(edits(&h).batch.is_empty(), "{:?}", value(&h, 2, 2));
    // What is typed replaces the value, and is then edited as any other.
    h.key(KeyCode::Esc);
    h.keys("gglle");
    h.type_text("x");
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 2), Some(Value::Text("x".into())));
    h.keys("e");
    assert_eq!(editor_text(&h), "x");
    clear(&mut h);
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 2), Some(Value::Text(String::new())));
}

#[test]
fn esc_cancels_and_a_paste_of_several_lines_is_refused() {
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("zz");
    h.event(Event::Paste("one\ntwo".into()));
    assert_eq!(said(&mut h), Some(Label::EditPasteLines.into()));
    assert_eq!(editor_text(&h), "a@xzz");
    h.event(Event::Paste("!".into()));
    assert_eq!(editor_text(&h), "a@xzz!");
    h.key(KeyCode::Esc);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn cells_selected_in_one_column_take_the_value_as_one_change() {
    let mut h = ready(Lang::En);
    h.keys("vjj");
    h.keys("e");
    assert_eq!(editor_text(&h), "c@x", "the cursor's value");
    clear(&mut h);
    h.type_text("same");
    h.key(KeyCode::Enter);
    for r in 0..3 {
        assert_eq!(value(&h, r, 1), Some(Value::Text("same".into())), "row {r}");
    }
    h.keys("u");
    assert!(edits(&h).batch.is_empty(), "one undo step");
    // Cells of two columns, or whole rows: refused (`v` first drops the selection there is).
    h.keys("v");
    h.keys("vl");
    h.keys("e");
    assert_eq!(said(&mut h), Some(Label::EditSeveralColumns.into()));
    h.keys("v");
    h.keys("V");
    h.keys(" dn");
    assert_eq!(said(&mut h), Some(Label::EditSeveralColumns.into()));
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn a_read_only_environment_refuses_before_anything_is_asked() {
    let mut cfg = Config {
        connections: vec![ConnectionConfig { policy: Some("prod".into()), ..ConnectionConfig::test_db() }],
        ..Config::default()
    };
    cfg.policies.insert("prod", Policy { read_only: true, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    h.sent();
    h.keys("e");
    assert_eq!(said(&mut h), read_only("the connection's environment is read-only"));
    assert!(asked(&mut h).is_empty());
}

#[test]
fn an_environment_that_is_not_defined_refuses() {
    let mut h = users(Lang::En);
    h.app.profiles[0].policy = Some("nowhere".into());
    h.keys("e");
    assert!(matches!(said(&mut h), Some(Msg::EnvironmentNotFound { .. })));
    assert!(asked(&mut h).is_empty());
}

#[test]
fn a_server_that_takes_no_edits_refuses() {
    let mut h = users(Lang::En);
    h.db(mysql_facts_saying(false, None, None));
    h.keys("e");
    assert_eq!(said(&mut h), read_only("this connection type can't edit data"));
    assert!(asked(&mut h).is_empty());
}

#[test]
fn a_join_is_read_only() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    let columns = vec![meta_from("id", "int8", true, ORDERS, 1), meta_from("id", "int8", true, USERS, 1)];
    let sql = "SELECT o.id, u.id FROM shop.orders o JOIN shop.users u ON u.id = o.user_id";
    answer(&mut h, sql, columns, vec![vec![s("1"), s("1")]]);
    h.sent();
    h.keys("e");
    let Some(Msg::EditReadOnly { reason }) = said(&mut h) else { panic!("read-only") };
    assert!(reason.starts_with("it reads more than one table"), "{reason}");
    assert!(asked(&mut h).is_empty());
}

#[test]
fn computed_and_generated_columns_are_refused() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    let columns = vec![
        meta_from("id", "int8", true, USERS, 1),
        meta("shout", "text", false, false),
        meta_from("name", "text", false, USERS, 3),
    ];
    answer(
        &mut h,
        "SELECT id, upper(email) AS shout, name FROM shop.users",
        columns,
        vec![vec![s("1"), s("A@X"), s("Ann")]],
    );
    let mut s = users_structure();
    s.columns[2].fill = ColumnFill::Stored("upper(email)".into());
    h.keys("le");
    structure(&mut h, Ok(s));
    assert_eq!(said(&mut h), refused("shout is computed in the query, not a column of the table"));
    h.keys("le");
    assert_eq!(said(&mut h), refused("name is generated by the database"));
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn a_structure_that_could_not_be_read_is_asked_again() {
    let mut h = users(Lang::En);
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1);
    structure(&mut h, Err(DbError::Server("permission denied".into())));
    let Some(Msg::EditReadOnly { reason }) = said(&mut h) else { panic!("read-only") };
    assert!(reason.starts_with("the table's details could not be read"), "{reason}");
    assert!(matches!(edits(&h).target, Target::ReadOnly { retry: true, .. }));
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1, "unknown is not absent: asked again");
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
}

/// How long after a lock was in the way the structure is read once more.
const AGAIN: Duration = Duration::from_millis(500);

#[test]
fn a_table_locked_for_a_moment_is_read_once_more_and_the_press_is_done() {
    let mut h = users(Lang::En);
    h.keys("le");
    assert_eq!(asked(&mut h).len(), 1);
    structure(&mut h, Err(DbError::Locked));
    // Not refused: it still reads, and says so, also when the key is pressed again.
    assert_eq!(said(&mut h), Some(Label::EditLoading.into()));
    h.keys("e");
    assert_eq!(said(&mut h), Some(Label::EditLoading.into()));
    h.advance(AGAIN - Duration::from_millis(1));
    assert!(asked(&mut h).is_empty(), "not before its time");
    h.advance(Duration::from_millis(1));
    assert_eq!(asked(&mut h), [("shop".to_string(), "users".to_string())]);
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    assert_eq!(editor_text(&h), "a@x");
    h.advance(AGAIN * 4);
    assert!(asked(&mut h).is_empty());
}

#[test]
fn a_table_still_locked_after_the_second_read_is_said_to_be_locked() {
    let mut h = users(Lang::En);
    h.keys("e");
    structure(&mut h, Err(DbError::Locked));
    h.advance(AGAIN);
    assert_eq!(asked(&mut h).len(), 2);
    said(&mut h);
    structure(&mut h, Err(DbError::Locked));
    let Some(Msg::EditReadOnly { reason }) = said(&mut h) else { panic!("read-only") };
    assert!(reason.contains("locked by another session"), "{reason}");
    h.advance(AGAIN * 4);
    assert!(asked(&mut h).is_empty(), "once more, not again and again");
    // The next press starts over.
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1);
    structure(&mut h, Err(DbError::Locked));
    assert_eq!(said(&mut h), Some(Label::EditLoading.into()));
}

#[test]
fn edits_of_two_tabs_wait_for_one_second_read() {
    let mut h = users(Lang::En);
    h.keys("e");
    structure(&mut h, Err(DbError::Locked));
    h.ctrl('t');
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    h.sent();
    h.keys("le");
    assert_eq!(asked(&mut h).len(), 1);
    // Its own first answer comes while the other's second read is not sent yet.
    structure(&mut h, Err(DbError::Locked));
    h.advance(AGAIN);
    assert_eq!(asked(&mut h).len(), 1);
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    h.key(KeyCode::Esc);
    let ready = |h: &Harness| {
        let targets = h.app.tabs.iter().map(|t| match &t.results {
            Results::Rows(rs) => matches!(rs.edit.target, Target::Ready(_)),
            _ => false,
        });
        targets.collect::<Vec<_>>()
    };
    assert_eq!(ready(&h), [true, true]);
}

#[test]
fn a_session_that_answers_after_its_own_wait_is_not_asked_again() {
    let mut h = mysql_users("+00:00", "utf8mb4");
    h.sent();
    h.keys("le");
    assert_eq!(asked(&mut h).len(), 1);
    said(&mut h);
    structure(&mut h, Err(DbError::Locked));
    assert!(matches!(said(&mut h), Some(Msg::EditReadOnly { .. })));
    h.advance(AGAIN * 4);
    assert!(asked(&mut h).is_empty());
}

#[test]
fn a_second_read_is_not_sent_to_another_attempts_session() {
    let mut h = users(Lang::En);
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1);
    structure(&mut h, Err(DbError::Locked));
    let id = h.app.profiles[0].id;
    h.app.conns.next_generation(id);
    h.advance(AGAIN);
    assert!(asked(&mut h).is_empty());
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1, "the next press asks the session of now");
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
}

#[test]
fn a_structure_for_another_attempt_or_result_makes_nothing() {
    let mut h = users(Lang::En);
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1);
    // The profile connected again meanwhile: the answer is not the waiting press's.
    let id = h.app.profiles[0].id;
    h.app.conns.next_generation(id);
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(matches!(edits(&h).target, Target::Unresolved), "it waits no more");
    h.keys("e");
    assert_eq!(asked(&mut h).len(), 1);
    // The query ran again: a new result, which waits for nothing.
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(h.app.tab().cell_edit.is_none());
    assert!(matches!(edits(&h).target, Target::Unresolved));
}

#[test]
fn a_parked_result_keeps_its_own_changes() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".into(), "SELECT 2 AS b".into()]);
    let id = h.app.tab().exec.query_id;
    h.db(DbEvent::StepRows { id, index: 0, columns: Some(users_columns()), rows: users_rows(), more: false });
    let columns = Some(vec![meta("b", "int4", true, false)]);
    h.db(DbEvent::Page { id, columns, rows: vec![vec![s("2")]], more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
    // The first statement's result.
    h.keys("H");
    assert_eq!(h.app.tab().exec.shown, Some(datarig_tui::app::tabs::ResultKey::first(0)));
    h.keys("le");
    structure(&mut h, Ok(users_structure()));
    h.type_text("!");
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 1), Some(Value::Text("a@x!".into())));
    // The second one has none; back on the first, its change is there.
    h.keys("L");
    assert_eq!(h.app.tab().exec.shown, Some(datarig_tui::app::tabs::ResultKey::first(1)));
    assert!(edits(&h).batch.is_empty());
    h.keys("H");
    assert_eq!(value(&h, 0, 1), Some(Value::Text("a@x!".into())));
}

/// `shop.users` with the nickname an enum and the profile a boolean that defaults to `true`.
fn enum_and_bool(lang: Lang) -> (Harness, TableStructure) {
    let mut h = Harness::connected(lang);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    let mut active = meta_from("profile", "bool", false, USERS, 5);
    active.kind = ValueKind::Bool;
    let columns = vec![meta_from("id", "int8", true, USERS, 1), meta_from("nickname", "mood", false, USERS, 4), active];
    answer(&mut h, "SELECT id, nickname, profile FROM shop.users", columns, vec![vec![s("1"), s("ok"), s("true")]]);
    h.sent();
    let mut st = users_structure();
    st.columns[3].type_name = "mood".into();
    st.columns[3].enum_labels = vec!["sad".into(), "ok".into(), "happy".into()];
    st.columns[4].type_name = "boolean".into();
    st.columns[4].default = Some("true".into());
    (h, st)
}

fn picker_labels(h: &Harness) -> Vec<String> {
    use datarig_tui::app::picker::Picker;
    match h.app.overlays.picker() {
        Some(Picker::CellValue { list, .. }) => list.entries().iter().map(|e| e.label.clone()).collect(),
        _ => panic!("the list of the cell's values"),
    }
}

#[test]
fn an_enum_and_a_boolean_are_picked_from_their_values() {
    let (mut h, st) = enum_and_bool(Lang::En);
    h.keys("le");
    structure(&mut h, Ok(st));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Picker));
    assert_eq!(picker_labels(&h), ["sad", "ok", "happy", "NULL"], "in the server's order; nullable, no default");
    // The value as read is selected: the next one down is `happy`.
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(value(&h, 0, 1), Some(Value::Text("happy".into())));
    h.keys("le");
    assert_eq!(picker_labels(&h), ["true", "false", "NULL", "DEFAULT"]);
    for _ in 0..3 {
        h.key(KeyCode::Down);
    }
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 2), Some(Value::Default));
    h.keys("e");
    h.key(KeyCode::Esc);
    assert_eq!(value(&h, 0, 2), Some(Value::Default), "Esc picks nothing");
    let screen = h.screen(120, 40);
    assert!(screen.contains("default"), "{screen}");
}

#[test]
fn the_list_of_values_closes_when_its_result_goes() {
    let (mut h, st) = enum_and_bool(Lang::En);
    h.keys("le");
    structure(&mut h, Ok(st));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Picker));
    answer(&mut h, "SELECT 1 AS a", vec![meta("a", "int4", true, false)], vec![vec![s("1")]]);
    assert_eq!(h.overlay_kind(), None);
}

#[test]
fn the_editor_closes_when_its_result_goes() {
    let mut h = ready(Lang::En);
    h.keys("e");
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    assert!(h.app.tab().cell_edit.is_none());
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

/// `Ctrl+W` in the cell editor deletes the word before the cursor. It closed the tab instead
/// (with nothing pending, without a question), and the text typed was lost; in the grid it still
/// closes the tab.
#[test]
fn ctrl_w_in_the_cell_editor_deletes_a_word_and_keeps_the_tab() {
    let mut h = ready(Lang::En);
    let tabs = h.app.tabs.len();
    h.keys("e");
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    clear(&mut h);
    h.type_text("new mail");
    h.ctrl('w');
    assert_eq!(h.app.tabs.len(), tabs, "the tab stays open");
    assert!(h.overlay_kind().is_none(), "nothing is asked");
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    assert_eq!(editor_text(&h), "new ");
    assert!(edits(&h).batch.is_empty(), "nothing kept yet");
    h.key(KeyCode::Esc);
    h.ctrl('w');
    assert_eq!(h.app.tabs.len(), tabs - 1, "in the grid the tab closes");
}

#[test]
fn a_value_not_of_the_columns_type_keeps_the_editor_open() {
    let mut h = ready(Lang::En);
    // The id is a bigint.
    h.keys("he");
    clear(&mut h);
    h.type_text("12a");
    h.key(KeyCode::Enter);
    assert_eq!(said(&mut h), refused("not a whole number"));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "the text stays to be fixed");
    assert_eq!(editor_text(&h), "12a");
    assert_eq!(h.app.tab().cell_edit.as_ref().and_then(|e| e.error.clone()).as_deref(), Some("not a whole number"));
    assert!(edits(&h).batch.is_empty());
    h.key(KeyCode::Backspace);
    h.key(KeyCode::Enter);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert_eq!(value(&h, 0, 0), Some(Value::Text("12".into())));
}

/// The screens of `setup` (built in each language) at 120x40 and 80x24, as `<name>_<lang>_<size>`:
/// English ones pinned, Korean ones checked to show their catalog's texts.
fn screens(name: &str, setup: impl Fn(Lang) -> Harness) {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = setup(lang);
        let tag = format!("{lang:?}").to_lowercase();
        for (w, hh) in [(120, 40), (80, 24)] {
            assert_screen!(format!("{name}_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
        }
    }
}

/// The badge of a join (after an edit key said why), the status line's notice gone.
#[test]
fn the_badge_says_why_a_result_is_read_only() {
    screens("edit_badge_read_only", |lang| {
        let mut h = Harness::connected(lang);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        let columns = vec![meta_from("id", "int8", true, ORDERS, 1), meta_from("id", "int8", true, USERS, 1)];
        let sql = "SELECT o.id, u.id FROM shop.orders o JOIN shop.users u ON u.id = o.user_id";
        answer(&mut h, sql, columns, vec![vec![s("1"), s("1")]]);
        h.keys("e");
        h.app.transient = None;
        h
    });
}

#[test]
fn the_badge_names_the_table_and_how_its_rows_are_found() {
    screens("edit_badge_keyed", ready);
    // Wide enough for the key.
    insta::assert_snapshot!("edit_badge_keyed_en_160x45", ready(Lang::En).draw(160, 45).backend());
    screens("edit_badge_by_values", |lang| {
        let mut h = Harness::connected(lang);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        let columns = vec![meta_from("nickname", "text", false, USERS, 4)];
        answer(&mut h, "SELECT nickname FROM shop.users", columns, vec![vec![s("ann")], vec![s("cy")]]);
        h.keys("e");
        structure(&mut h, Ok(users_structure()));
        h.key(KeyCode::Esc);
        h.app.transient = None;
        h
    });
}

/// A change pending: the badge counts it, the row has `~`, the cell shows the new value, the
/// hint line says how many and the undo key.
#[test]
fn a_pending_change_shows_in_the_badge_the_gutter_the_cell_and_the_hints() {
    screens("edit_pending", |lang| {
        let mut h = ready(lang);
        h.keys("e");
        h.type_text("y");
        h.key(KeyCode::Enter);
        h.keys("j");
        h.app.transient = None;
        h
    });
}

#[test]
fn the_editor_and_its_error_show_over_the_cell() {
    screens("edit_editor", |lang| {
        let mut h = ready(lang);
        h.keys("e");
        h.type_text("z");
        h
    });
    // The reason stays on the status line while the editor is open.
    screens("edit_editor_error", |lang| {
        let mut h = ready(lang);
        h.keys("he");
        clear(&mut h);
        h.type_text("12a");
        h.key(KeyCode::Enter);
        h.app.transient = None;
        h
    });
}

#[test]
fn the_list_of_an_enums_values_shows_over_the_grid() {
    screens("edit_enum_picker", |lang| {
        let (mut h, st) = enum_and_bool(lang);
        h.keys("le");
        structure(&mut h, Ok(st));
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Picker));
        h.app.transient = None;
        h
    });
}

/// In a dark and a light theme: a changed cell's text in `edit_changed` on its row's background
/// (on the cursor's background where the cursor is), the pending count in `edit_pending`.
#[test]
fn a_changed_cell_and_the_pending_count_take_their_tokens() {
    use datarig_tui::theme;
    use ratatui::style::Modifier;
    for th in [theme::DARK, theme::LIGHT] {
        let mut h = ready(Lang::En);
        h.app.theme = std::sync::Arc::new(th.clone());
        h.keys("e");
        h.type_text("y");
        h.key(KeyCode::Enter);
        h.app.transient = None;
        let t = h.draw(120, 40);
        let buf = t.backend().buffer();
        let g = &h.app.tab().grid;
        let cell = g.cell_rect(0, 1, 3).expect("on screen");
        let at = buf[(cell.x + 1, cell.y)].clone();
        assert_eq!((at.fg, at.bg), (th.edit_changed.fg.unwrap(), th.selection.bg.unwrap()), "under the cursor");
        assert!(at.modifier.contains(Modifier::BOLD));
        let other = g.cell_rect(0, 2, 3).expect("on screen");
        assert_eq!(buf[(other.x + 1, other.y)].fg, th.fg, "a cell not changed");
        // Off the cursor: the row's own background.
        h.keys("j");
        let t = h.draw(120, 40);
        let buf = t.backend().buffer();
        let at = buf[(cell.x + 1, cell.y)].clone();
        assert_eq!((at.fg, at.bg), (th.edit_changed.fg.unwrap(), th.bg));
        let screen = buffer_text(buf);
        let (y, line) = screen.lines().enumerate().find(|(_, l)| l.contains("1 pending")).expect("the badge");
        let x = line[..line.find("1 pending").unwrap()].chars().count() as u16;
        assert_eq!(buf[(x, y as u16)].fg, th.edit_pending.fg.unwrap(), "{line}");
    }
}

/// A MySQL profile, connected, the keys of `shop.users` read, its session reading in time zone
/// `zone` and character set `charset`; `shop.users`' id, email and a `TIMESTAMP` nickname in the
/// grid, one row.
fn mysql_users(zone: &str, charset: &str) -> Harness {
    mysql_users_with(zone, charset, ("timestamp", ValueKind::TimestampTz, "2024-10-27 02:30:00"))
}

/// The time zone that the rows were read in goes with the Apply, whatever the session's is by then, is shown with the
/// statements, and the reason is said when the server has another one.
#[test]
fn a_mysql_timestamp_is_applied_only_in_the_time_zone_it_was_read_in() {
    use datarig_core::driver::{ApplyError, ApplyFailure, SessionValues};
    use datarig_core::edit::Expect;
    let mut h = mysql_users("+00:00", "utf8mb4");
    h.db(DbEvent::SessionValues(SessionValues { time_zone: "+09:00".into(), charset: "utf8mb4".into() }));
    let mut st = users_structure();
    st.columns[2].default = Some("''".into());
    st.columns[3].type_name = "timestamp".into();
    h.keys("D");
    structure(&mut h, Ok(st));
    if edits(&h).batch.is_empty() {
        h.keys("D");
    }
    h.app.transient = None;
    let shown = format!("{:?}", h.app.shown_changes().expect("a model").sql);
    assert!(shown.contains("@@SESSION.time_zone") && shown.contains("expect +00:00"), "{shown}");
    h.command("apply");
    h.key(KeyCode::Char('y'));
    let sent = h.sent().into_iter().find_map(|c| match c {
        DbCommand::ApplyEdits { id, steps, .. } => Some((id, steps)),
        _ => None,
    });
    let Some((id, steps)) = sent else { panic!("no Apply: {}", h.screen(160, 45)) };
    assert_eq!(steps[0].expect, Expect::Zone("+00:00".into()), "{steps:?}");
    let why = ApplyError::Zone { got: "+09:00".into() };
    h.db(DbEvent::Applied { id, result: Err(ApplyFailure { step: Some(0), why }) });
    let screen = h.screen(240, 45);
    let said = "The session's time zone is +09:00, but these rows were read in +00:00";
    assert!(screen.contains(said), "{screen}");
    assert!(!edits(&h).batch.is_empty(), "the change stays pending");
}

/// As [`mysql_users`], the nickname of type `nickname` (its name, kind and the row's value).
fn mysql_users_with(zone: &str, charset: &str, nickname: (&str, ValueKind, &str)) -> Harness {
    let rows = vec![vec![s("1"), s("a@x"), s(nickname.2)]];
    mysql_users_rows(zone, charset, (nickname.0, nickname.1), rows)
}

/// As [`mysql_users_with`], the grid's rows `rows`.
fn mysql_users_rows(zone: &str, charset: &str, nickname: (&str, ValueKind), rows: Vec<Vec<Option<String>>>) -> Harness {
    use datarig_core::driver::{ColumnOrigin, SessionValues};
    let mut h = mysql_profile();
    h.db(DbEvent::SessionValues(SessionValues { time_zone: zone.into(), charset: charset.into() }));
    let col = |name: &str, ty: &str, kind: ValueKind| {
        let origin = ColumnOrigin::Named { schema: "shop".into(), table: "users".into(), column: name.into() };
        ColumnMeta::new(name.into(), ty.into(), kind, Some(origin))
    };
    let columns = vec![
        col("id", "bigint", ValueKind::Integer),
        col("email", "varchar", ValueKind::Text),
        col("nickname", nickname.0, nickname.1),
    ];
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, rows);
    h.sent();
    h
}

/// A MySQL profile, connected, the keys of `shop.users` read; its session said nothing yet.
fn mysql_profile() -> Harness {
    use datarig_core::driver::keys::{KeyCatalog, KeyKind, NameRule};
    let driver = FakeDriver::default();
    driver.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let cfg = Config {
        connections: vec![ConnectionConfig { driver: "mysql".into(), ..ConnectionConfig::test_db() }],
        ..Config::default()
    };
    let mut h = Harness::with_driver(&cfg, Lang::En, driver);
    h.db(DbEvent::Connected);
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::MySql { tables_ignore_case: false });
    k.set_server_zone("UTC");
    let names = ["id", "email", "name", "nickname", "profile"];
    k.add_table(1, "shop", "users", names.iter().enumerate().map(|(i, n)| (i as i16 + 1, n.to_string())));
    k.mark(1, &[1], KeyKind::Primary);
    h.db(DbEvent::Keys(Ok(k)));
    h
}

/// `shop.users` as MySQL has it: the nickname a `TIMESTAMP`.
fn mysql_users_structure() -> TableStructure {
    let mut st = users_structure();
    st.columns[0].type_name = "bigint".into();
    st.columns[0].default = None;
    st.columns[0].fill = ColumnFill::AutoIncrement;
    st.columns[1].type_name = "varchar(100)".into();
    st.columns[3].type_name = "timestamp".into();
    st
}

#[test]
fn a_value_not_shown_whole_is_not_edited() {
    // A TIMESTAMP shown in a zone with daylight saving: none of the column's values.
    let mut h = mysql_users("Europe/Berlin", "utf8mb4");
    h.keys("lle");
    structure(&mut h, Ok(mysql_users_structure()));
    let Some(Msg::EditRefused { reason }) = said(&mut h) else { panic!("refused") };
    assert!(reason.contains("nickname") && reason.contains("Europe/Berlin"), "{reason}");
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(edits(&h).batch.is_empty());
    // The id is shown whole.
    h.keys("hhe");
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    // Text read in latin1: not the text.
    let mut h = mysql_users("+00:00", "latin1");
    h.keys("le");
    structure(&mut h, Ok(mysql_users_structure()));
    let Some(Msg::EditRefused { reason }) = said(&mut h) else { panic!("refused") };
    assert!(reason.contains("row 1") && reason.contains("email") && reason.contains("latin1"), "{reason}");
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn a_result_read_in_a_session_that_said_its_values_as_it_connected_is_edited() {
    use datarig_core::driver::{ColumnOrigin, SessionValues};
    use datarig_tui::app::action::Action;
    use datarig_tui::app::copy::{CopyFormat, CopyScope};
    let col = |name: &str, kind: ValueKind| {
        let origin = ColumnOrigin::Named { schema: "shop".into(), table: "users".into(), column: name.into() };
        ColumnMeta::new(name.into(), "varchar".into(), kind, Some(origin))
    };
    let columns =
        || vec![col("id", ValueKind::Integer), col("email", ValueKind::Text), col("nickname", ValueKind::Text)];
    let values = |zone: &str| SessionValues { time_zone: zone.into(), charset: "utf8mb4".into() };
    let mut h = mysql_profile();
    // The tab's first run opens its session, which says its values as it connects, before the
    // statement runs.
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".to_string()]);
    h.db(DbEvent::SessionValues(values("SYSTEM")));
    let id = h.app.tab().exec.query_id;
    let rows = vec![vec![s("1"), s("a@x"), s("one")]];
    h.db(DbEvent::Page { id, columns: Some(columns()), rows: rows.clone(), more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
    h.sent();
    // Copied as SQL too: its text is not refused.
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.app.transient = None;
    h.app.dispatch(Action::Copy(CopyScope::Fetched, CopyFormat::SqlInsert));
    let sql = clip.texts.lock().unwrap().last().cloned();
    assert!(sql.as_deref().is_some_and(|s| s.contains("'a@x'")), "{sql:?} {:?}", said(&mut h));
    h.keys("le");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "{:?}", said(&mut h));
    h.key(KeyCode::Esc);
    // Values that change while a statement runs: its result is still refused.
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".to_string()]);
    h.db(DbEvent::SessionValues(values("+02:00")));
    let id = h.app.tab().exec.query_id;
    h.db(DbEvent::Page { id, columns: Some(columns()), rows, more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
    h.app.transient = None;
    assert_eq!((h.app.tab().grid.row, h.app.tab().grid.col), (0, 0));
    h.keys("le");
    structure(&mut h, Ok(mysql_users_structure()));
    let Some(Msg::EditRefused { reason }) = said(&mut h) else { panic!("refused") };
    assert!(reason.contains("across a change"), "{reason}");
}

#[test]
fn only_the_answer_to_the_presss_own_request_resolves_it() {
    let mut h = users(Lang::En);
    // Asked for before the press (by the explorer, say): its answer may be of the table as it
    // was before an ALTER.
    let id = h.app.profiles[0].id;
    let cmd = DbCommand::LoadStructure { schema: "shop".into(), table: "users".into() };
    h.app.conns.get(id).and_then(|c| c.meta.as_ref()).expect("the metadata session").send(cmd);
    h.sent();
    h.keys("le");
    assert_eq!(asked(&mut h).len(), 1);
    let mut before = users_structure();
    before.columns[1].fill = ColumnFill::Stored("lower(name)".into());
    structure(&mut h, Ok(before));
    assert_eq!(h.app.key_context(), Ctx::Grid, "the older answer is not the press's");
    assert!(matches!(edits(&h).target, Target::Loading(_)), "it still waits");
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
}

#[test]
fn enter_writes_nothing_once_the_environment_no_longer_lets_it() {
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("y");
    h.app.profiles[0].policy = Some("nowhere".into());
    h.key(KeyCode::Enter);
    assert!(matches!(said(&mut h), Some(Msg::EnvironmentNotFound { .. })));
    assert!(edits(&h).batch.is_empty());
    let mut h = ready(Lang::En);
    h.keys("le");
    h.app.profiles[0].policy = Some("nowhere".into());
    h.ctrl('n');
    assert!(matches!(said(&mut h), Some(Msg::EnvironmentNotFound { .. })));
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn a_pick_writes_nothing_once_the_connection_changed() {
    let (mut h, st) = enum_and_bool(Lang::En);
    h.keys("le");
    structure(&mut h, Ok(st));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Picker));
    // The tab's session opened again meanwhile.
    h.app.tab_mut().exec.generation += 1;
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    assert_eq!(said(&mut h), Some(Label::EditConnectionChanged.into()));
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn rows_read_under_another_connection_are_not_edited() {
    let mut h = users(Lang::En);
    // The tab's session opened again after the rows were read.
    h.app.tab_mut().exec.generation += 1;
    h.keys("e");
    assert_eq!(said(&mut h), Some(Label::EditConnectionChanged.into()));
    assert!(asked(&mut h).is_empty());
}

#[test]
fn a_row_shorter_than_its_columns_is_not_edited() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), vec![vec![s("1")]]);
    h.keys("le");
    structure(&mut h, Ok(users_structure()));
    assert_eq!(said(&mut h), refused("row 1 could not be read"));
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

#[test]
fn changes_pending_on_a_result_no_longer_resolved_say_why() {
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("y");
    h.key(KeyCode::Enter);
    h.app.transient = None;
    if let Results::Rows(rs) = &mut h.app.tab_mut().results {
        rs.edit.target = Target::Unresolved;
    }
    h.keys("e");
    assert!(matches!(said(&mut h), Some(Msg::EditReadOnly { .. })));
    assert!(asked(&mut h).is_empty());
}

#[test]
fn a_structure_asked_of_another_databases_lost_session_is_asked_again() {
    use datarig_core::driver::{SessionContext, SessionRole};
    use datarig_tui::app::{AppEvent, EventTarget};
    let aux = |h: &mut Harness, ev: DbEvent| {
        let p = h.app.profiles[0].id;
        let a = h.app.conns.aux(p, "sales").expect("an aux session").id;
        h.app.on_app_event(AppEvent::Db { target: EventTarget::Aux(a), generation: a, ev });
    };
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.tab_mut().context = SessionContext { database: Some("sales".into()), schema: None };
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    aux(&mut h, DbEvent::Connected);
    aux(&mut h, DbEvent::Keys(Ok(shop_keys())));
    h.sent();
    h.keys("le");
    assert_eq!(asked(&mut h).len(), 1);
    // Its session is lost before it answers: the answer never comes.
    aux(&mut h, DbEvent::Lost { error: DbError::Closed });
    h.app.transient = None;
    // Not waiting for an answer that never comes: asked again, on its session opened again.
    h.keys("e");
    let metas = h.roles().iter().filter(|r| **r == SessionRole::Meta).count();
    assert_eq!(metas, 3, "the database's session opened again");
    assert_eq!(asked(&mut h).len(), 1, "asked again");
    aux(
        &mut h,
        DbEvent::Structure { schema: "shop".into(), table: "users".into(), result: Ok(Box::new(users_structure())) },
    );
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
}

#[test]
fn only_what_changes_how_typed_text_is_stored_refuses_an_edited_column() {
    // A MySQL FLOAT is shown rounded, but a value it holds as typed is stored as typed.
    let mut h = mysql_users_with("+00:00", "utf8mb4", ("float", ValueKind::Float, "3.14159"));
    let mut st = mysql_users_structure();
    st.columns[3].type_name = "float".into();
    h.keys("lle");
    structure(&mut h, Ok(st));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "{:?}", said(&mut h));
    clear(&mut h);
    h.type_text("0.123456789012");
    h.key(KeyCode::Enter);
    assert!(matches!(said(&mut h), Some(Msg::EditRefused { .. })));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    clear(&mut h);
    h.type_text("1.5");
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 2), Some(Value::Text("1.5".into())));
    h.keys(" dn");
    assert_eq!(value(&h, 0, 2), Some(Value::Null));
    // A TIMESTAMP shown in a zone with daylight saving: NULL reads no value, a typed one is
    // refused.
    let mut h = mysql_users("Europe/Berlin", "utf8mb4");
    h.keys("ll dn");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(value(&h, 0, 2), Some(Value::Null), "{:?}", said(&mut h));
    h.keys("e");
    let Some(Msg::EditRefused { reason }) = said(&mut h) else { panic!("refused") };
    assert!(reason.contains("Europe/Berlin"), "{reason}");
    assert_eq!(h.app.key_context(), Ctx::Grid);
}

#[test]
fn a_click_outside_the_editor_closes_it_and_does_what_it_does() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("z");
    h.draw(120, 40);
    let cell = h.app.tab().grid.cell_rect(2, 2, 3).expect("on screen");
    h.mouse(MouseEventKind::Down(MouseButton::Left), cell.x + 1, cell.y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), cell.x + 1, cell.y);
    assert!(h.app.tab().cell_edit.is_none(), "the editor closed");
    assert_eq!((h.app.tab().grid.row, h.app.tab().grid.col), (2, 2), "the click moved the cursor");
    assert!(edits(&h).batch.is_empty(), "nothing changed");
}

#[test]
fn the_pending_count_shows_in_korean_at_80x24() {
    let mut h = ready(Lang::Ko);
    h.keys("e");
    h.type_text("y");
    h.key(KeyCode::Enter);
    h.app.transient = None;
    let badge = h.app.i18n.msg(&Msg::EditBadgePending { count: 1 }).to_string();
    let tab = h.app.i18n.msg(&Msg::ResultsTabChangesShort { count: 1 }).to_string();
    let screen = h.screen(80, 24);
    let lines: Vec<&str> = screen.lines().collect();
    // In the badge, or (where the strip has no room for it) in the Changes tab's label.
    let strip = lines[..lines.len() - 1].iter().any(|l| l.contains(&badge) || l.contains(&tab));
    assert!(strip, "{screen}");
}

#[test]
fn the_editor_has_the_cells_pad_and_the_prompts_look() {
    use datarig_tui::theme;
    let mut h = ready(Lang::En);
    let th = theme::DARK;
    h.app.theme = std::sync::Arc::new(th.clone());
    h.keys("e");
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    let cell = h.app.tab().grid.cell_rect(0, 1, 3).expect("on screen");
    assert_eq!(buf[(cell.x, cell.y)].symbol(), " ", "a column of pad");
    assert_eq!(buf[(cell.x + 1, cell.y)].symbol(), "a");
    assert_eq!(buf[(cell.x + 1, cell.y)].bg, th.surface);
    assert_ne!(Some(buf[(cell.x + 1, cell.y)].bg), th.selection.bg, "not a selected cell's look");
}

#[test]
fn the_editors_keys_show_on_the_hint_line_and_the_loading_notice_goes() {
    let mut h = users(Lang::En);
    h.keys("le");
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    assert_eq!(said(&mut h), None, "the details came: no longer loading");
    let line = h.status(120, 40);
    for hint in ["Enter keep", "Esc cancel", "Ctrl+N NULL", "Ctrl+D DEFAULT"] {
        assert!(line.contains(hint), "{hint}: {line}");
    }
}

#[test]
fn a_refusal_names_the_columns_own_type() {
    let mut h = mysql_users_with("+00:00", "utf8mb4", ("decimal", ValueKind::Decimal, "1.50"));
    let mut st = mysql_users_structure();
    st.columns[3].type_name = "decimal(14,2)".into();
    h.keys("lle");
    structure(&mut h, Ok(st));
    clear(&mut h);
    h.type_text("1.234");
    h.key(KeyCode::Enter);
    let Some(Msg::EditRefused { reason }) = said(&mut h) else { panic!("refused") };
    assert!(reason.contains("decimal(14,2)") && !reason.contains("numeric"), "{reason}");
}

#[test]
fn a_default_that_takes_a_new_number_is_refused_on_a_row() {
    // The id's default calls its sequence.
    let mut h = ready(Lang::En);
    h.keys("h dD");
    assert_eq!(said(&mut h), refused("id would take a new number; type a value instead"));
    h.keys("e");
    h.ctrl('d');
    assert_eq!(said(&mut h), refused("id would take a new number; type a value instead"));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "refused: the editor stays");
    h.key(KeyCode::Esc);
    assert!(edits(&h).batch.is_empty());
    // MySQL's AUTO_INCREMENT.
    let mut h = mysql_users("+00:00", "utf8mb4");
    h.keys(" dD");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(said(&mut h), refused("id would take a new number; type a value instead"));
    assert!(edits(&h).batch.is_empty());
    // An identity, in the list of a boolean's values: no DEFAULT.
    let (mut h, mut st) = enum_and_bool(Lang::En);
    st.columns[4].fill = ColumnFill::IdentityByDefault;
    h.keys("lle");
    structure(&mut h, Ok(st));
    assert_eq!(picker_labels(&h), ["true", "false", "NULL"]);
}

#[test]
fn a_value_typed_for_several_cells_shown_rounded_is_refused() {
    let rows = vec![vec![s("1"), s("a@x"), s("3.14159")], vec![s("2"), s("b@x"), s("2.5")]];
    let mut h = mysql_users_rows("+00:00", "utf8mb4", ("float", ValueKind::Float), rows);
    let mut st = mysql_users_structure();
    st.columns[3].type_name = "float".into();
    h.keys("lle");
    structure(&mut h, Ok(st));
    assert_eq!(h.app.key_context(), Ctx::CellEdit, "one cell: the editor opens");
    h.key(KeyCode::Esc);
    h.app.transient = None;
    // Two cells: one shown 3.14159 may hold 3.1415927, so the same text would not reach it.
    h.keys("vje");
    assert_eq!(said(&mut h), refused("nickname is shown rounded; edit its cells one at a time"));
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(edits(&h).batch.is_empty());
    // NULL reads no value: taken for both.
    h.keys(" dn");
    assert_eq!((value(&h, 0, 2), value(&h, 1, 2)), (Some(Value::Null), Some(Value::Null)));
}

#[test]
fn a_null_text_read_in_another_charset_takes_no_typed_text() {
    let rows = vec![vec![s("1"), None, s("2024-01-01 00:00:00")]];
    let mut h = mysql_users_rows("+00:00", "latin1", ("timestamp", ValueKind::TimestampTz), rows);
    h.keys("le");
    structure(&mut h, Ok(mysql_users_structure()));
    let Some(Msg::EditRefused { reason }) = said(&mut h) else { panic!("refused") };
    assert!(reason.contains("email") && reason.contains("latin1"), "{reason}");
    assert_eq!(h.app.key_context(), Ctx::Grid);
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn a_press_inside_the_editor_stays_in_the_editor() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("z");
    h.draw(120, 40);
    let cell = h.app.tab().grid.cell_rect(0, 1, 3).expect("on screen");
    let below = h.app.tab().grid.cell_rect(2, 1, 3).expect("on screen");
    h.mouse(MouseEventKind::Down(MouseButton::Left), cell.x + 1, cell.y);
    assert_eq!(h.app.tab().cell_edit.as_ref().map(|e| e.input.cursor()), Some(0), "the text cursor moved");
    h.mouse(MouseEventKind::Drag(MouseButton::Left), below.x + 1, below.y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), below.x + 1, below.y);
    let g = &h.app.tab().grid;
    assert_eq!((g.row, g.col, g.anchor), (0, 1, None), "the grid did not move");
    h.mouse(MouseEventKind::Down(MouseButton::Left), cell.x + 2, cell.y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), cell.x + 2, cell.y);
    h.mouse(MouseEventKind::Down(MouseButton::Left), cell.x + 2, cell.y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), cell.x + 2, cell.y);
    assert_eq!(h.overlay_kind(), None, "no cell viewer over the editor");
    assert_eq!(editor_text(&h), "a@xz");
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
}

#[test]
fn the_wheel_closes_the_editor_and_scrolls() {
    use ratatui::crossterm::event::MouseEventKind;
    let mut h = ready(Lang::En);
    h.keys("e");
    h.type_text("z");
    h.draw(120, 40);
    let cell = h.app.tab().grid.cell_rect(0, 1, 3).expect("on screen");
    h.mouse(MouseEventKind::ScrollDown, cell.x + 1, cell.y);
    assert!(h.app.tab().cell_edit.is_none(), "the editor closed");
    assert!(edits(&h).batch.is_empty(), "nothing changed");
}

/// The edits the action menu of a cell can offer, as it labels them.
const EDIT_CELL: &str = "Edit";
const SET_NULL: &str = "Set NULL";
const UNDO: &str = "Undo change";
const PREVIEW: &str = "Show changes";
const DISCARD: &str = "Discard changes";
const SET_DEFAULT: &str = "Set DEFAULT";
const ADD_ROW: &str = "New row";
const CLONE_ROW: &str = "Duplicate row";
const DELETE_ROW: &str = "Delete row";
const EDITS: [&str; 9] = [EDIT_CELL, SET_NULL, SET_DEFAULT, ADD_ROW, CLONE_ROW, DELETE_ROW, UNDO, PREVIEW, DISCARD];

/// The open menu's lines as shown: headings as `# text`, items as `label | keys`.
fn menu_lines(h: &Harness) -> Vec<String> {
    h.app
        .menu_lines()
        .into_iter()
        .map(|(heading, label, keys)| if heading { format!("# {label}") } else { format!("{label} | {keys}") })
        .collect()
}

/// The edits the open menu offers.
fn menu_edits(h: &Harness) -> Vec<String> {
    h.menu_labels().into_iter().filter(|l| EDITS.contains(&l.as_str())).collect()
}

/// The edits the open menu shows dimmed, with the few words that say why.
fn menu_dimmed_edits(h: &Harness) -> Vec<(String, String)> {
    h.app
        .menu_dimmed_rows()
        .into_iter()
        .map(|(l, why)| (l.to_string(), why))
        .filter(|(l, _)| EDITS.contains(&l.as_str()))
        .collect()
}

/// What picking the open menu's dimmed item `label` says, in full.
fn dimmed_notice(h: &Harness, label: &str) -> String {
    let n = h.app.menu_dimmed_notice(label).unwrap_or_else(|| panic!("{label} is not dimmed"));
    h.app.i18n.msg(&n.msg).to_string()
}

fn dimmed(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(l, w)| (l.to_string(), w.to_string())).collect()
}

/// Right click on the grid's cell at `row`, `col` (of the 3 rows), drawn at 120x40.
fn right_click_cell(h: &mut Harness, row: usize, col: usize) {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    h.draw(120, 40);
    let cell = h.app.tab().grid.cell_rect(row, col, 3).expect("on screen");
    h.mouse(MouseEventKind::Down(MouseButton::Right), cell.x + 1, cell.y);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu));
}

#[test]
fn the_menu_of_a_cell_offers_its_edits_and_edit_cell_edits_the_cell_clicked() {
    use datarig_tui::app::edit::RowAt;
    let mut h = users(Lang::En);
    right_click_cell(&mut h, 1, 1);
    let g = &h.app.tab().grid;
    assert_eq!((g.row, g.col), (1, 1), "the clicked cell is selected first");
    let shown = menu_lines(&h);
    assert_eq!(shown[0], "# Cell email, row 2", "{shown:?}");
    for item in ["Edit | e", "Set NULL | Space d n", "New row | o", "Duplicate row | O", "Delete row | D"] {
        assert!(shown.iter().any(|l| l == item), "{item}: {shown:?}");
    }
    // Nothing pending: nothing to undo, preview or drop.
    let offered = menu_edits(&h);
    assert!(![UNDO, PREVIEW, DISCARD].iter().any(|l| offered.iter().any(|o| o == l)), "{offered:?}");
    insta::assert_snapshot!("edit_menu_editable_en_120x40", h.draw(120, 40).backend());
    insta::assert_snapshot!("edit_menu_editable_en_80x24", h.draw(80, 24).backend());
    // Space Space next to the selection: the same menu.
    h.key(KeyCode::Esc);
    h.keys("  ");
    assert_eq!(menu_lines(&h), shown, "one menu for the mouse and the keyboard");
    h.key(KeyCode::Esc);
    // Edit cell runs as `e` does: the structure is read first, then that cell is edited.
    right_click_cell(&mut h, 1, 1);
    h.menu_pick(EDIT_CELL);
    assert_eq!(asked(&mut h), vec![("shop".to_string(), "users".to_string())]);
    structure(&mut h, Ok(users_structure()));
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    assert_eq!(h.app.tab().cell_edit.as_ref().map(|e| e.at), Some((RowAt::Read(1), 1)));
    assert_eq!(editor_text(&h), "b@x");
    insta::assert_snapshot!("edit_menu_cell_edit_en_120x40", h.draw(120, 40).backend());
}

#[test]
fn set_null_and_the_preview_from_the_menu() {
    let mut h = ready(Lang::En);
    right_click_cell(&mut h, 2, 2);
    h.menu_pick(SET_NULL);
    assert_eq!(value(&h, 2, 2), Some(Value::Null), "pending on the cell clicked");
    assert_eq!(h.overlay_kind(), None);
    // The table known: email takes no NULL; the changes pending can be undone, previewed, dropped.
    right_click_cell(&mut h, 0, 1);
    let offered = menu_edits(&h);
    assert!(!offered.iter().any(|l| l == SET_NULL), "a NOT NULL column: {offered:?}");
    for item in [EDIT_CELL, UNDO, PREVIEW, DISCARD] {
        assert!(offered.iter().any(|l| l == item), "{item}: {offered:?}");
    }
    // Shown dimmed, with why: email is NOT NULL and has no default.
    assert_eq!(menu_dimmed_edits(&h), dimmed(&[(SET_NULL, "not here"), (SET_DEFAULT, "not here")]));
    assert_eq!(dimmed_notice(&h, SET_NULL), "Can't edit: email is NOT NULL");
    assert_eq!(dimmed_notice(&h, SET_DEFAULT), "Can't edit: email has no default");
    insta::assert_snapshot!("edit_menu_pending_en_120x40", h.draw(120, 40).backend());
    h.menu_pick(PREVIEW);
    assert_eq!(h.app.key_context(), Ctx::Changes, "the Changes tab, as Space d p shows it");
    h.keys("H");
    assert_eq!(h.app.key_context(), Ctx::Grid);
    // Undo from the menu: as `u`.
    right_click_cell(&mut h, 0, 1);
    h.menu_pick(UNDO);
    assert!(edits(&h).batch.is_empty());
    right_click_cell(&mut h, 0, 1);
    assert!(!h.menu_labels().iter().any(|l| l == UNDO || l == PREVIEW), "nothing pending again");
}

#[test]
fn a_result_that_cannot_be_edited_offers_no_edits() {
    // A join.
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    let columns = vec![meta_from("id", "int8", true, ORDERS, 1), meta_from("id", "int8", true, USERS, 1)];
    let sql = "SELECT o.id, u.id FROM shop.orders o JOIN shop.users u ON u.id = o.user_id";
    answer(&mut h, sql, columns, vec![vec![s("1"), s("1")]]);
    h.draw(120, 40);
    h.keys("  ");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu));
    assert_eq!(menu_edits(&h), Vec::<String>::new());
    // Why, once: on the first edit, dimmed.
    assert_eq!(menu_dimmed_edits(&h), dimmed(&[(EDIT_CELL, "not editable")]));
    assert!(dimmed_notice(&h, EDIT_CELL).starts_with("Read-only: "), "{}", dimmed_notice(&h, EDIT_CELL));
    assert!(h.menu_labels().iter().any(|l| l == "Copy cell"), "the rest stays");
    insta::assert_snapshot!("edit_menu_read_only_en_120x40", h.draw(120, 40).backend());
    // A read-only environment.
    let mut cfg = Config {
        connections: vec![ConnectionConfig { policy: Some("prod".into()), ..ConnectionConfig::test_db() }],
        ..Config::default()
    };
    cfg.policies.insert("prod", Policy { read_only: true, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", users_columns(), users_rows());
    right_click_cell(&mut h, 0, 1);
    assert_eq!(menu_edits(&h), Vec::<String>::new(), "read-only environment");
    assert_eq!(menu_dimmed_edits(&h), dimmed(&[(EDIT_CELL, "read-only")]));
    assert_eq!(dimmed_notice(&h, EDIT_CELL), "Read-only: the connection's environment is read-only");
    // The keys and the wheel step over it, the pointer does not select it; a click (or a filter
    // that finds only it, then Enter) does nothing but say why, the menu left open.
    let line = h.app.menu_lines().iter().position(|(_, l, _)| *l == EDIT_CELL).expect("shown");
    for _ in 0..h.app.menu_lines().len() {
        h.key(KeyCode::Down);
        assert_ne!(h.app.overlays.menu().unwrap().selected, line, "never selected");
    }
    h.draw(120, 40);
    let m = h.app.overlays.menu().unwrap();
    let (x, y, before) = (m.list.x + 3, m.list.y + (line - m.scroll) as u16, m.selected);
    {
        use ratatui::crossterm::event::{MouseButton, MouseEventKind};
        h.mouse(MouseEventKind::Moved, x, y);
        assert_eq!(h.app.overlays.menu().unwrap().selected, before, "hover leaves it");
        h.mouse(MouseEventKind::ScrollDown, x, y);
        assert_ne!(h.app.overlays.menu().unwrap().selected, line, "the wheel steps over it");
        h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    }
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu), "still open");
    assert_eq!(said_text(&mut h), "Read-only: the connection's environment is read-only");
    assert!(edits(&h).batch.is_empty(), "nothing edited");
    h.type_text("edit the cell");
    assert_eq!(h.app.overlays.menu().unwrap().selected_item(), None, "only a dimmed item matches");
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ContextMenu), "Enter runs nothing");
    assert!(edits(&h).batch.is_empty());
    // A server that takes no edits.
    let mut h = users(Lang::En);
    h.db(mysql_facts_saying(false, None, None));
    right_click_cell(&mut h, 0, 1);
    assert_eq!(menu_edits(&h), Vec::<String>::new(), "no edits on this server");
    assert_eq!(menu_dimmed_edits(&h), dimmed(&[(EDIT_CELL, "not editable")]));
    assert_eq!(dimmed_notice(&h, EDIT_CELL), "Read-only: this connection type can't edit data");
    // The connection lost.
    let mut h = users(Lang::En);
    h.db(DbEvent::Lost { error: DbError::Closed });
    right_click_cell(&mut h, 0, 1);
    assert_eq!(menu_edits(&h), Vec::<String>::new(), "not connected");
    assert_eq!(menu_dimmed_edits(&h), dimmed(&[(EDIT_CELL, "not connected")]));
    assert_eq!(dimmed_notice(&h, EDIT_CELL), "Read-only: the tab's connection is not open");
}

#[test]
fn a_selection_offers_only_the_edits_it_takes() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let mut h = ready(Lang::En);
    // Space Space on cells of two columns: the selection's menu, no edit of cells.
    h.keys("ggvjl");
    h.draw(120, 40);
    h.keys("  ");
    assert_eq!(menu_lines(&h)[0], "# Selection");
    let offered = menu_edits(&h);
    assert_eq!(offered, vec![ADD_ROW, CLONE_ROW, DELETE_ROW], "several columns: {offered:?}");
    let not_here = [(EDIT_CELL, "not here"), (SET_NULL, "not here"), (SET_DEFAULT, "not here")];
    assert_eq!(menu_dimmed_edits(&h), dimmed(&not_here), "said why");
    assert_eq!(dimmed_notice(&h, EDIT_CELL), "Select cells of one column to edit them together", "as the key says");
    h.key(KeyCode::Esc);
    h.keys("e");
    assert_eq!(said(&mut h), Some(Label::EditSeveralColumns.into()), "as the key says");
    // A right click inside the range keeps it: the same menu.
    let cell = h.app.tab().grid.cell_rect(1, 1, 3).expect("on screen");
    h.mouse(MouseEventKind::Down(MouseButton::Right), cell.x + 1, cell.y);
    assert_eq!(menu_lines(&h)[0], "# Selection");
    assert_eq!(menu_edits(&h), offered);
    h.key(KeyCode::Esc);
    // Cells of one column, nickname: what it takes (NULL, no default).
    h.key(KeyCode::Esc);
    h.keys("ggvj");
    assert_eq!(h.app.tab().grid.col, 2);
    h.keys("  ");
    assert_eq!(menu_edits(&h), vec![EDIT_CELL, SET_NULL, ADD_ROW, CLONE_ROW, DELETE_ROW]);
    h.key(KeyCode::Esc);
    h.key(KeyCode::Esc);
    // A whole column: no row to delete.
    h.draw(120, 40);
    let g = h.app.tab().grid.clone();
    let (x, y) = (g.hit_cols[1].0 + 1, g.header_y);
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
    h.keys("  ");
    assert!(!menu_edits(&h).iter().any(|l| l == DELETE_ROW), "{:?}", menu_edits(&h));
    h.key(KeyCode::Esc);
    h.keys("D");
    assert_eq!(said(&mut h), Some(Label::EditDeleteColumns.into()));
}

#[test]
fn a_row_marked_to_be_deleted_offers_no_change_of_its_cells() {
    let mut h = ready(Lang::En);
    h.keys("D");
    assert!(edits(&h).batch.deleted(0));
    right_click_cell(&mut h, 0, 2);
    let offered = menu_edits(&h);
    for item in [EDIT_CELL, SET_NULL, SET_DEFAULT] {
        assert!(!offered.iter().any(|l| l == item), "{item}: {offered:?}");
    }
    for item in [DELETE_ROW, CLONE_ROW, UNDO, PREVIEW, DISCARD] {
        assert!(offered.iter().any(|l| l == item), "{item}: {offered:?}");
    }
    // Unmarked from the menu, as `D` does.
    h.menu_pick(DELETE_ROW);
    assert!(!edits(&h).batch.deleted(0));
}

#[test]
fn a_new_row_offers_its_edits_and_nothing_that_reads_a_row() {
    use datarig_tui::app::edit::RowAt;
    let mut h = ready(Lang::En);
    h.keys("Go");
    assert_eq!(edits(&h).batch.drafts().len(), 1);
    let id = edits(&h).batch.drafts()[0].id;
    // The new row is the grid's 4th: its nickname.
    right_click_cell(&mut h, 3, 2);
    let g = &h.app.tab().grid;
    assert_eq!((g.row, g.col), (3, 2), "the new row's cell is selected");
    let shown = menu_lines(&h);
    assert_eq!(shown[0], "# Cell nickname, new row", "{shown:?}");
    assert_eq!(
        menu_edits(&h),
        vec![EDIT_CELL, SET_NULL, SET_DEFAULT, ADD_ROW, CLONE_ROW, DELETE_ROW, UNDO, PREVIEW, DISCARD]
    );
    let labels = h.menu_labels();
    for item in [
        "View value",
        "Detail panel",
        "Copy cell",
        "Copy the row (the selected rows) as TSV",
        "Copy selection ▸",
        "Copy all fetched rows ▸",
    ] {
        assert!(!labels.iter().any(|l| l == item), "{item}: {labels:?}");
    }
    insta::assert_snapshot!("edit_menu_new_row_en_120x40", h.draw(120, 40).backend());
    insta::assert_snapshot!("edit_menu_new_row_en_80x24", h.draw(80, 24).backend());
    h.key(KeyCode::Esc);
    // email takes no NULL, in a new row too.
    right_click_cell(&mut h, 3, 1);
    assert!(!menu_edits(&h).iter().any(|l| l == SET_NULL));
    h.key(KeyCode::Esc);
    // Set NULL, then Edit cell on that new row's cell, as the keys.
    right_click_cell(&mut h, 3, 2);
    h.menu_pick(SET_NULL);
    assert_eq!(edits(&h).batch.drafts()[0].cells[2], Value::Null);
    right_click_cell(&mut h, 3, 2);
    h.menu_pick(EDIT_CELL);
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    assert_eq!(h.app.tab().cell_edit.as_ref().map(|e| e.at), Some((RowAt::New(id), 2)));
    h.key(KeyCode::Esc);
    // Mark delete removes the new row.
    right_click_cell(&mut h, 3, 2);
    h.menu_pick(DELETE_ROW);
    assert!(edits(&h).batch.drafts().is_empty());
}

#[test]
fn a_mysql_value_not_shown_as_stored_is_not_kept_for_g_p() {
    for (zone, charset, nickname, column, keys) in [
        ("+00:00", "utf8mb4", ("float", ValueKind::Float, "1.5"), "nickname", "ll"),
        ("+00:00", "latin1", ("varchar", ValueKind::Text, "one"), "email", "l"),
    ] {
        let mut h = mysql_users_with(zone, charset, nickname);
        h.keys(keys);
        h.keys("y");
        let text = said_text(&mut h);
        let kept = format!("Not kept for p: column \u{201C}{column}\u{201D} ");
        assert!(text.starts_with(&kept), "{text}");
        h.keys("gp");
        assert!(said_text(&mut h).starts_with("Nothing copied to paste"));
    }
}

#[test]
fn a_mysql_timestamp_copied_is_pasted_only_into_a_result_read_in_the_same_zone() {
    use datarig_core::driver::{ColumnOrigin, SessionValues};
    let mut h = mysql_users("+09:00", "utf8mb4");
    h.keys("lly");
    assert!(!said_text(&mut h).starts_with("Not kept"));
    // The same rows read again in the session's zone `zone`.
    let again = |h: &mut Harness, zone: &str| {
        h.db(DbEvent::SessionValues(SessionValues { time_zone: zone.into(), charset: "utf8mb4".into() }));
        let col = |name: &str, ty: &str, kind: ValueKind| {
            let origin = ColumnOrigin::Named { schema: "shop".into(), table: "users".into(), column: name.into() };
            ColumnMeta::new(name.into(), ty.into(), kind, Some(origin))
        };
        let columns = vec![
            col("id", "bigint", ValueKind::Integer),
            col("email", "varchar", ValueKind::Text),
            col("nickname", "timestamp", ValueKind::TimestampTz),
        ];
        let rows = vec![vec![s("1"), s("a@x"), s("2024-01-01 00:00:00")]];
        answer(h, "SELECT id, email, nickname FROM shop.users", columns, rows);
        h.sent();
        h.app.transient = None;
    };
    // In UTC the same text is another instant: refused.
    again(&mut h, "+00:00");
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(
        said_text(&mut h),
        "Not pasted: column \u{201C}nickname\u{201D} was copied in time zone +09:00; this result was read in +00:00"
    );
    assert!(edits(&h).batch.is_empty());
    // A zone not known: refused too.
    again(&mut h, "Europe/Berlin");
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    let text = said_text(&mut h);
    assert!(text.ends_with("this result was read in Europe/Berlin"), "{text}");
    // In the same zone it is pasted as it was shown.
    again(&mut h, "+09:00");
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(edits(&h).batch.value(0, 2), Some(&Value::Text("2024-10-27 02:30:00".into())));
}

/// A `TIMESTAMP` copied with `y` is pasted with `g p` into a result read in the same zone as
/// before on every server of the family, whether it reads an offset after a time or not:
/// MariaDB, MySQL 8.0.18 and a MySQL whose version is not known give what a session that said
/// nothing of its server gives.
#[test]
fn a_copied_timestamp_still_pastes_into_a_result_of_the_same_zone_on_every_family_server() {
    use datarig_core::driver::{ColumnOrigin, SessionValues};
    // `y` on the TIMESTAMP and `g p` into the same rows read again, the session saying `said`
    // before the rows: what was said, and the value pasted.
    let flow = |said: fn() -> Vec<DbEvent>| {
        let mut h = mysql_profile();
        h.db(DbEvent::SessionValues(SessionValues { time_zone: "+09:00".into(), charset: "utf8mb4".into() }));
        let col = |name: &str, ty: &str, kind: ValueKind| {
            let origin = ColumnOrigin::Named { schema: "shop".into(), table: "users".into(), column: name.into() };
            ColumnMeta::new(name.into(), ty.into(), kind, Some(origin))
        };
        let read = |h: &mut Harness, value: &str| {
            h.app.run(vec!["SELECT id, email, nickname FROM shop.users".to_string()]);
            for ev in said() {
                h.db(ev);
            }
            // The profile's edits MySQL's, as a MySQL session of it said last: a MariaDB
            // session's facts say none.
            let p = h.app.profiles[0].id;
            h.app.conns.entry(p).edit = Some(Some(MYSQL_EDITS));
            let columns = vec![
                col("id", "bigint", ValueKind::Integer),
                col("email", "varchar", ValueKind::Text),
                col("nickname", "timestamp", ValueKind::TimestampTz),
            ];
            let id = h.app.tab().exec.query_id;
            let rows = vec![vec![s("1"), s("a@x"), s(value)]];
            h.db(DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
            h.app.focus = Focus::Results;
            h.sent();
            h.app.transient = None;
        };
        read(&mut h, "2024-10-27 02:30:00");
        h.keys("lly");
        let copied = said_text(&mut h);
        read(&mut h, "2024-01-01 00:00:00");
        h.keys("llgp");
        structure(&mut h, Ok(mysql_users_structure()));
        (copied, said_text(&mut h), edits(&h).batch.value(0, 2).cloned())
    };
    let pasted = Some(Value::Text("2024-10-27 02:30:00".into()));
    let mysql_said_nothing = flow(Vec::new);
    assert_eq!(mysql_said_nothing.2, pasted);
    assert!(!mysql_said_nothing.0.starts_with("Not kept"), "{mysql_said_nothing:?}");
    for (server, said) in [
        ("MySQL 8.0.18", (|| server_said(false, Some((8, 0, 18)))) as fn() -> Vec<DbEvent>),
        ("MySQL of a version not known", || server_said(false, None)),
    ] {
        assert_eq!(flow(said), mysql_said_nothing, "{server}");
    }
    // MariaDB as a MariaDB session that said nothing of its server.
    let maria = || server_said(true, Some((11, 4, 13)));
    let language_only =
        || server_said(true, Some((11, 4, 13))).into_iter().filter(|ev| matches!(ev, DbEvent::Language(_))).collect();
    assert_eq!(flow(maria), flow(language_only), "MariaDB 11.4");
}

/// What the app said last, in words.
fn said_text(h: &mut Harness) -> String {
    said(h).map(|m| h.app.i18n.msg(&m).to_string()).unwrap_or_default()
}

/// The MySQL users' rows read again in the session's zone `zone` (the nickname of type `ty`,
/// kind `kind`), a value in the nickname; nothing said.
fn mysql_again(h: &mut Harness, zone: &str, ty: &str, kind: ValueKind) {
    use datarig_core::driver::{ColumnOrigin, SessionValues};
    h.db(DbEvent::SessionValues(SessionValues { time_zone: zone.into(), charset: "utf8mb4".into() }));
    let col = |name: &str, ty: &str, kind: ValueKind| {
        let origin = ColumnOrigin::Named { schema: "shop".into(), table: "users".into(), column: name.into() };
        ColumnMeta::new(name.into(), ty.into(), kind, Some(origin))
    };
    let columns = vec![
        col("id", "bigint", ValueKind::Integer),
        col("email", "varchar", ValueKind::Text),
        col("nickname", ty, kind),
    ];
    let rows = vec![vec![s("1"), s("a@x"), s("2024-01-01 00:00:00")]];
    answer(h, "SELECT id, email, nickname FROM shop.users", columns, rows);
    h.sent();
    h.app.transient = None;
}

#[test]
fn a_mysql_timestamp_copied_is_not_pasted_into_a_time_with_a_zone_of_another_server() {
    use datarig_core::sql::dialect::{Dialect, Language};
    let mut h = mysql_users("+09:00", "utf8mb4");
    h.keys("lly");
    // The server is a PostgreSQL one now (a new tab reads its profile's driver again), its
    // nickname a `timestamptz`.
    h.driver.mysql.store(false, std::sync::atomic::Ordering::SeqCst);
    h.app.profiles[0].driver = "postgres".into();
    h.ctrl('t');
    mysql_again(&mut h, "+00:00", "timestamptz", ValueKind::TimestampTz);
    assert_eq!(h.app.tab_language(h.app.tab().id), Language::Sql(Dialect::Postgres));
    h.keys("llgp");
    let mut st = users_structure();
    st.columns[3].type_name = "timestamp with time zone".into();
    structure(&mut h, Ok(st));
    assert_eq!(
        said_text(&mut h),
        "Not pasted: column \u{201C}nickname\u{201D} was copied as times in time zone +09:00, without an offset; this \
         column reads them in its session's zone"
    );
    assert!(edits(&h).batch.is_empty());
}

#[test]
fn a_mysql_timestamp_copied_in_system_compares_by_the_servers_zone_and_says_how_the_target_was_read() {
    // `SYSTEM` is the server's zone, UTC here: +00:00.
    let mut h = mysql_users("+09:00", "utf8mb4");
    h.keys("lly");
    mysql_again(&mut h, "SYSTEM", "timestamp", ValueKind::TimestampTz);
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(
        said_text(&mut h),
        "Not pasted: column \u{201C}nickname\u{201D} was copied in time zone +09:00; this result was read in +00:00"
    );
    // Copied in `SYSTEM`, pasted into +00:00: the same offset.
    h.keys("y");
    mysql_again(&mut h, "+00:00", "timestamp", ValueKind::TimestampTz);
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(edits(&h).batch.value(0, 2), None, "the same value: nothing to change");
    assert!(said_text(&mut h).starts_with("Pasted the copied cells"));
    // Into a result read while the session's zone changed: said so.
    h.keys("y");
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".to_string()]);
    h.db(DbEvent::SessionValues(datarig_core::driver::SessionValues {
        time_zone: "+03:00".into(),
        charset: "utf8mb4".into(),
    }));
    let id = h.app.tab().exec.query_id;
    let columns = edits_columns(&h);
    h.db(DbEvent::Page {
        id,
        columns: Some(columns),
        rows: vec![vec![s("1"), s("a@x"), s("2024-01-01 00:00:00")]],
        more: false,
        elapsed: Duration::ZERO,
    });
    h.app.focus = Focus::Results;
    h.app.transient = None;
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    let text = said_text(&mut h);
    assert!(
        text.ends_with("this result was read in a session whose time zone changed while its rows were read"),
        "{text}"
    );
}

/// The columns of the active tab's result.
fn edits_columns(h: &Harness) -> Vec<ColumnMeta> {
    match &h.app.tab().results {
        Results::Rows(rs) => rs.columns.iter().map(|c| c.meta.clone()).collect(),
        _ => panic!("no row result"),
    }
}

#[test]
fn a_pending_mysql_timestamp_of_a_zone_without_a_fixed_offset_is_not_kept() {
    let mut h = mysql_users("Europe/Berlin", "utf8mb4");
    if let Results::Rows(rs) = &mut h.app.tab_mut().results {
        let row = vec![s("1"), s("a@x"), s("2024-10-27 02:30:00")];
        rs.edit.batch.set(&[(0, 2)], &Value::Text("2024-01-01 00:00:00".into()), |_| row.clone());
    }
    h.keys("lly");
    let text = said_text(&mut h);
    assert!(text.starts_with("Not kept for p: column \u{201C}nickname\u{201D} "), "{text}");
}

#[test]
fn a_mysql_timestamp_is_not_pasted_into_a_result_read_in_system_when_the_servers_zone_is_not_known() {
    use datarig_core::driver::keys::{KeyCatalog, KeyKind, NameRule};
    let mut h = mysql_users("+00:00", "utf8mb4");
    h.keys("lly");
    // The keys read again without the server's own zone.
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::MySql { tables_ignore_case: false });
    let names = ["id", "email", "name", "nickname", "profile"];
    k.add_table(1, "shop", "users", names.iter().enumerate().map(|(i, n)| (i as i16 + 1, n.to_string())));
    k.mark(1, &[1], KeyKind::Primary);
    h.db(DbEvent::Keys(Ok(k)));
    mysql_again(&mut h, "SYSTEM", "timestamp", ValueKind::TimestampTz);
    h.keys("llgp");
    structure(&mut h, Ok(mysql_users_structure()));
    assert_eq!(
        said_text(&mut h),
        "Not pasted: column \u{201C}nickname\u{201D} was copied in time zone +00:00; this result was read in the \
         server's time zone, which is not known"
    );
    assert!(edits(&h).batch.is_empty());
}

/// Settings a PostgreSQL session writes dates in: `DateStyle` `date`, `IntervalStyle`
/// postgres, UTC.
fn pg_style(date: &str) -> datarig_core::driver::TextStyle {
    datarig_core::driver::TextStyle {
        date_style: date.into(),
        interval_style: "postgres".into(),
        time_zone: "UTC".into(),
    }
}

/// The PostgreSQL users' rows read again in a session that writes text in `style` (`None`: not
/// known), the nickname of type `ty` (kind `kind`, read in the session's settings when
/// `styled`) holding `value`; the server's half of the allowlist answered for them (a result
/// with a `styled` column asks it); nothing said.
fn pg_again(h: &mut Harness, style: Option<&str>, (ty, kind, styled): (&str, ValueKind, bool), value: &str) {
    pg_read(h, style, (ty, kind, styled), value, "SELECT id, email, nickname FROM shop.users", true);
}

/// [`pg_again`] with statement `sql`; `ok`: what the server answers to the allowlist's
/// question, if it is asked. Whether it was asked.
fn pg_read(
    h: &mut Harness,
    style: Option<&str>,
    (ty, kind, styled): (&str, ValueKind, bool),
    value: &str,
    sql: &str,
    ok: bool,
) -> bool {
    h.db(DbEvent::TextStyle(style.map(pg_style)));
    let mut columns = users_columns();
    columns[2] = ColumnMeta { kind, styled, ..meta_from("nickname", ty, false, USERS, 4) };
    answer(h, sql, columns, vec![vec![s("1"), s("a@x"), s(value)]]);
    let asked = h.sent().into_iter().find_map(|c| match c {
        DbCommand::CheckRepeat { id, sql: asked } => Some((id, asked)),
        _ => None,
    });
    if let Some((id, asked)) = &asked {
        assert_eq!(asked, sql);
        let result = if ok { Ok(()) } else { Err(DbError::NotRepeatable(NotRepeatable::NotATable("v".into()))) };
        h.db(DbEvent::RepeatChecked { id: *id, result });
    }
    h.app.transient = None;
    asked.is_some()
}

const DATERANGE: (&str, ValueKind, bool) = ("daterange", ValueKind::Other, true);

/// A copy of the nickname as `from` (`style`, value) pasted with `g p` into one read as `to`:
/// what the app said and the value pending in the nickname after it.
fn pg_paste(
    from: (Option<&str>, (&str, ValueKind, bool), &str),
    to: (Option<&str>, (&str, ValueKind, bool), &str),
) -> (String, Option<Value>) {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    pg_again(&mut h, from.0, from.1, from.2);
    h.keys("lly");
    let kept = said_text(&mut h);
    assert!(!kept.starts_with("Not kept"), "{kept}");
    pg_again(&mut h, to.0, to.1, to.2);
    h.keys("llgp");
    let mut st = users_structure();
    st.columns[3].type_name = to.1.0.into();
    structure(&mut h, Ok(st));
    (said_text(&mut h), value(&h, 0, 2))
}

/// A PostgreSQL range of dates (read as the server's text, in the session's `DateStyle`) copied
/// in `SQL, DMY` is the same dates only where it is read in the same settings: `g p` into a
/// session that reads text in others, or whose settings or the copy's are not known, says why
/// and pastes nothing. Text written in ISO reads the same anywhere.
#[test]
fn a_pg_range_copied_in_one_date_style_is_pasted_only_where_it_reads_the_same() {
    let copied = "[02/01/2026,05/01/2026)";
    let other = "[2026-03-01,2026-03-02)";
    let (said, pending) = pg_paste((Some("SQL, DMY"), DATERANGE, copied), (Some("ISO, MDY"), DATERANGE, other));
    assert_eq!(
        said,
        "Not pasted: column \u{201C}nickname\u{201D} was copied as text whose dates and times are written in DateStyle \
         SQL, DMY, IntervalStyle postgres, TimeZone UTC; this session reads such text in DateStyle ISO, MDY, \
         IntervalStyle postgres, TimeZone UTC, maybe as other values"
    );
    assert_eq!(pending, None);
    // The same settings: pasted as shown.
    let (said, pending) = pg_paste((Some("SQL, DMY"), DATERANGE, copied), (Some("SQL, DMY"), DATERANGE, other));
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
    assert_eq!(pending, Some(Value::Text(copied.into())));
    // Settings not known, of the copy or of the session: refused unless the copy is ISO.
    let (said, pending) = pg_paste((None, DATERANGE, copied), (Some("ISO, MDY"), DATERANGE, other));
    assert!(said.contains("written in settings not known; this session reads"), "{said}");
    assert_eq!(pending, None);
    // A result read in settings not known takes no paste of a range (its text may be the same
    // bytes for another value), even one written in ISO.
    let (said, pending) = pg_paste((Some("SQL, DMY"), DATERANGE, copied), (None, DATERANGE, other));
    assert!(
        said.ends_with("the session now reads such text in settings not known: run the query again first"),
        "{said}"
    );
    assert_eq!(pending, None);
    let iso = "[2026-01-02,2026-01-05)";
    let (said, pending) = pg_paste((Some("ISO, DMY"), DATERANGE, iso), (None, DATERANGE, other));
    assert!(said.contains("of this result was read in settings not known"), "{said}");
    assert_eq!(pending, None);
    let (said, _) = pg_paste((Some("ISO, DMY"), DATERANGE, iso), (Some("SQL, MDY"), DATERANGE, other));
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
}

/// What no setting writes is pasted as before: a plain `date` (read in binary, shown in ISO
/// whatever the session's settings), a text, and a range's text pasted into a text column.
#[test]
fn a_pg_date_a_text_and_a_range_into_text_are_pasted_whatever_the_date_style() {
    let date = ("date", ValueKind::Date, false);
    let (said, pending) = pg_paste((Some("SQL, DMY"), date, "2026-01-02"), (Some("ISO, MDY"), date, "2026-03-01"));
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
    assert_eq!(pending, Some(Value::Text("2026-01-02".into())));
    let text = ("text", ValueKind::Text, false);
    let (said, pending) = pg_paste((None, text, "02/01/2026"), (Some("ISO, MDY"), text, "x"));
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
    assert_eq!(pending, Some(Value::Text("02/01/2026".into())));
    let copied = "[02/01/2026,05/01/2026)";
    let (said, pending) = pg_paste((Some("SQL, DMY"), DATERANGE, copied), (Some("ISO, MDY"), text, "x"));
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
    assert_eq!(pending, Some(Value::Text(copied.into())));
}

/// A result keeps the settings its first page was read in, once the server says its statement
/// runs no code that could change them; a later page read under others (or while they changed,
/// which the session says as settings not known) before that answer leaves them not known,
/// whatever the answer.
#[test]
fn a_pg_result_read_across_a_change_of_its_date_settings_is_read_in_settings_not_known() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, DMY"))));
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".to_string()]);
    let id = h.app.tab().exec.query_id;
    let mut columns = users_columns();
    columns[2] =
        ColumnMeta { kind: ValueKind::Other, styled: true, ..meta_from("nickname", "daterange", false, USERS, 4) };
    let page = |rows| DbEvent::Page { id, columns: None, rows, more: true, elapsed: Duration::ZERO };
    h.db(DbEvent::Page { id, columns: Some(columns), rows: users_rows(), more: true, elapsed: Duration::ZERO });
    let check = h.sent().into_iter().find_map(|c| match c {
        DbCommand::CheckRepeat { id, .. } => Some(id),
        _ => None,
    });
    let check = check.expect("the allowlist's question is asked");
    let text_in = |h: &Harness| match &h.app.tab().results {
        Results::Rows(rs) => rs.text_in.clone(),
        _ => panic!("no row result"),
    };
    assert_eq!(text_in(&h), None, "not known before the server says");
    h.db(page(vec![vec![s("4"), s("d@x"), None]]));
    h.db(DbEvent::TextStyle(None));
    h.db(page(vec![vec![s("5"), s("e@x"), None]]));
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, DMY"))));
    h.db(DbEvent::RepeatChecked { id: check, result: Ok(()) });
    assert_eq!(text_in(&h), None, "a page came in settings not known before the answer");
    assert_eq!(h.app.tab().exec.text, Some(pg_style("SQL, DMY")));
}

/// Copy the nickname of a result read with `sql` in `SQL, DMY` (`ok`: the server's answer to
/// the allowlist's question, if asked) and `g p` it into the same table read again in the same
/// settings: what the app said, and whether the question was asked.
fn pg_paste_read_by(sql: &str, ok: bool) -> (String, bool) {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    let asked = pg_read(&mut h, Some("SQL, DMY"), DATERANGE, "[02/01/2026,05/01/2026)", sql, ok);
    h.keys("lly");
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-03-01,2026-03-02)");
    h.keys("llgp");
    let mut st = users_structure();
    st.columns[3].type_name = "daterange".into();
    structure(&mut h, Ok(st));
    (said_text(&mut h), asked)
}

/// A statement may change the date settings and change them back within itself (a
/// `set_config(…, true)` committed with it, a function of the user's), which the server never
/// reports: its result's text is read in settings known only for a statement on the plain-read
/// allowlist, as far as its text tells and as the server says.
#[test]
fn a_pg_range_read_by_a_statement_that_may_change_the_settings_is_read_in_settings_not_known() {
    let plain = "SELECT id, email, nickname FROM shop.users";
    let (said, asked) = pg_paste_read_by(plain, true);
    assert!(asked);
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
    // `set_config` is volatile: off the allowlist, not even asked.
    let sets = "SELECT id, email, nickname FROM shop.users WHERE set_config('DateStyle', 'SQL, DMY', true) <> ''";
    let (said, asked) = pg_paste_read_by(sets, true);
    assert!(!asked);
    assert!(said.contains("written in settings not known; this session reads"), "{said}");
    // The server says no (a view, a function of the user's that shadows a built-in).
    let (said, asked) = pg_paste_read_by(plain, false);
    assert!(asked);
    assert!(said.contains("written in settings not known; this session reads"), "{said}");
}

/// A range pasted from a copy written in `SQL, DMY` is not applied, even while the session
/// reads it the same: a trigger of the Apply's own transaction may set `DateStyle` between two
/// of its statements, which nothing reports. Written in ISO, which reads the same whatever the
/// settings, it is applied.
#[test]
fn a_pg_range_pasted_not_in_iso_is_not_applied_even_in_the_same_settings() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::{EditAction, RowAt};
    let st = || {
        let mut st = users_structure();
        st.columns[3].type_name = "daterange".into();
        st
    };
    for (style, copied, applied) in
        [("SQL, DMY", "[02/01/2026,05/01/2026)", false), ("ISO, MDY", "[2026-01-02,2026-01-05)", true)]
    {
        let mut h = Harness::connected(Lang::En);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        pg_again(&mut h, Some(style), DATERANGE, copied);
        h.keys("lly");
        pg_again(&mut h, Some(style), DATERANGE, "[2026-03-01,2026-03-02)");
        h.keys("llgp");
        structure(&mut h, Ok(st()));
        assert!(said_text(&mut h).starts_with("Pasted the copied cells"), "{style}");
        let why = h.app.shown_invalid().and_then(|i| i.cells.get(&(RowAt::Read(0), 2)).cloned());
        if applied {
            assert_eq!(why, None, "{style}");
        } else {
            assert_eq!(
                why.as_deref(),
                Some(
                    "nickname was pasted as text whose dates and times are written in DateStyle SQL, DMY, \
                     IntervalStyle postgres, TimeZone UTC, not ISO, which the server may read otherwise when the \
                     changes are applied: set DateStyle to ISO, read the source again and paste again"
                )
            );
        }
        h.sent();
        h.app.dispatch(Action::Edit(EditAction::Apply));
        h.key(KeyCode::Char('y'));
        let sent = h.sent().iter().any(|c| matches!(c, DbCommand::ApplyEdits { .. }));
        assert_eq!(sent, applied, "{style}");
    }
}

/// A copy of values the result did not read (a value typed, pending) is of settings not known;
/// one of a value pasted keeps the settings it was written in.
#[test]
fn a_pg_copy_of_pending_values_says_the_settings_they_were_written_in() {
    let st = || {
        let mut st = users_structure();
        st.columns[3].type_name = "daterange".into();
        st
    };
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-03-01,2026-03-02)");
    // Typed: not known, even in the same settings.
    h.keys("lle");
    structure(&mut h, Ok(st()));
    h.key(KeyCode::Esc);
    h.app.transient = None;
    h.keys("e");
    for _ in 0.."[2026-03-01,2026-03-02)".len() {
        h.key(KeyCode::Backspace);
    }
    h.type_text("[02/01/2026,05/01/2026)");
    h.key(KeyCode::Enter);
    h.keys("y");
    assert!(!said_text(&mut h).starts_with("Not kept"));
    // Into another tab's result read in the same settings.
    h.ctrl('t');
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-04-01,2026-04-02)");
    h.keys("llgp");
    structure(&mut h, Ok(st()));
    let said = said_text(&mut h);
    assert!(said.contains("written in settings not known"), "{said}");
}

const TSTZRANGE: (&str, ValueKind, bool) = ("tstzrange", ValueKind::Other, true);

/// The nickname read again as a `tstzrange` (written with zone abbreviations outside ISO).
fn pg_zoned(h: &mut Harness, style: Option<&str>, value: &str) {
    h.db(DbEvent::TextStyle(style.map(pg_style)));
    let mut columns = users_columns();
    columns[2] = ColumnMeta {
        kind: ValueKind::Other,
        styled: true,
        zoned: true,
        ..meta_from("nickname", "tstzrange", false, USERS, 4)
    };
    answer(h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s("a@x"), s(value)]]);
    if let Some(id) = h.sent().into_iter().find_map(|c| match c {
        DbCommand::CheckRepeat { id, .. } => Some(id),
        _ => None,
    }) {
        h.db(DbEvent::RepeatChecked { id, result: Ok(()) });
    }
    h.app.transient = None;
}

/// A time with a zone written outside ISO carries the zone's abbreviation (`CST`), which the
/// reading session reads in its own `timezone_abbreviations`, never reported: in the very same
/// reported settings it is not taken to read the same. Written in ISO (a numeric offset) it is.
#[test]
fn a_pg_time_with_a_zone_written_outside_iso_is_never_pasted_by_equal_settings() {
    let st = || {
        let mut st = users_structure();
        st.columns[3].type_name = "tstzrange".into();
        st
    };
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    pg_zoned(&mut h, Some("SQL, DMY"), "[\"02/01/2026 00:00:00 CST\",)");
    h.keys("lly");
    pg_zoned(&mut h, Some("SQL, DMY"), "[\"03/01/2026 00:00:00 CST\",)");
    h.keys("llgp");
    structure(&mut h, Ok(st()));
    let said = said_text(&mut h);
    assert!(said.starts_with("Not pasted: column \u{201C}nickname\u{201D}"), "{said}");
    let _ = TSTZRANGE;
    // In ISO: pasted (into a result read, and a session reading, in ISO too: its own text,
    // compared with what is pasted, has numeric offsets).
    pg_zoned(&mut h, Some("ISO, MDY"), "[\"2026-01-02 00:00:00-06\",)");
    h.keys("lly");
    pg_zoned(&mut h, Some("ISO, DMY"), "[\"2026-01-03 00:00:00-06\",)");
    h.keys("llgp");
    structure(&mut h, Ok(st()));
    let said = said_text(&mut h);
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
}

/// A value pasted in `SQL, DMY` stays invalid once the session reads `SQL, MDY`; pasting the
/// same text again, copied where the session reads it the same, is refused into the result read
/// in `SQL, DMY` (its text may be the same bytes for another value), so the first paste is not
/// taken for the second's.
#[test]
fn a_pg_value_pasted_again_into_a_result_read_in_other_settings_is_refused() {
    use datarig_tui::app::edit::RowAt;
    let st = || {
        let mut st = users_structure();
        st.columns[3].type_name = "daterange".into();
        st
    };
    let copied = "[02/01/2026,05/01/2026)";
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    // Copied and pasted in `SQL, DMY`.
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, copied);
    h.keys("lly");
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-03-01,2026-03-02)");
    h.keys("llgp");
    structure(&mut h, Ok(st()));
    assert!(said_text(&mut h).starts_with("Pasted the copied cells"));
    let invalid = |h: &Harness| h.app.shown_invalid().is_some_and(|i| i.cells.contains_key(&(RowAt::Read(0), 2)));
    // The session now reads `SQL, MDY` (a rollback of a `SET LOCAL`): invalid.
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
    assert!(invalid(&h));
    // The same text copied from another tab read in `SQL, MDY`, pasted over it: valid.
    h.ctrl('t');
    pg_again(&mut h, Some("SQL, MDY"), DATERANGE, copied);
    h.keys("lly");
    h.app.tabs.activate(0);
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
    h.app.focus = Focus::Results;
    h.app.tab_mut().grid.row = 0;
    h.app.tab_mut().grid.col = 2;
    h.keys("gp");
    let said = said_text(&mut h);
    assert!(
        said.contains("of this result was read in DateStyle SQL, DMY"),
        "refused: the result was read in other settings: {said}"
    );
    assert!(invalid(&h), "the first paste stays, and is not applied");
}

/// The same text again, as part of a row pasted over a row of a result read in other settings
/// than the session's: refused whole, the first paste stays invalid, and `u` takes it back.
#[test]
fn a_pg_row_pasted_over_a_result_read_in_other_settings_is_refused() {
    use datarig_tui::app::edit::RowAt;
    let st = || {
        let mut st = users_structure();
        st.columns[3].type_name = "daterange".into();
        st
    };
    let copied = "[02/01/2026,05/01/2026)";
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    // Copied and pasted in `SQL, DMY` (a `SET LOCAL` of the user's block).
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, copied);
    h.keys("lly");
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-03-01,2026-03-02)");
    h.keys("llgp");
    structure(&mut h, Ok(st()));
    assert!(said_text(&mut h).starts_with("Pasted the copied cells"));
    let invalid = |h: &Harness| h.app.shown_invalid().is_some_and(|i| i.cells.contains_key(&(RowAt::Read(0), 2)));
    // The block committed: the session reads `SQL, MDY` again.
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
    assert!(invalid(&h));
    // The same text, with another email, copied as a row in a tab that reads `SQL, MDY`.
    h.ctrl('t');
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
    let mut columns = users_columns();
    columns[2] =
        ColumnMeta { kind: ValueKind::Other, styled: true, ..meta_from("nickname", "daterange", false, USERS, 4) };
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s("z@x"), s(copied)]]);
    if let Some(id) = h.sent().into_iter().find_map(|c| match c {
        DbCommand::CheckRepeat { id, .. } => Some(id),
        _ => None,
    }) {
        h.db(DbEvent::RepeatChecked { id, result: Ok(()) });
    }
    h.keys("Y");
    h.app.transient = None;
    // Pasted over the first tab's row: the email changes, the range is the same text.
    h.app.tabs.activate(0);
    h.app.focus = Focus::Results;
    h.app.tab_mut().grid.row = 0;
    h.app.tab_mut().grid.col = 0;
    h.keys("gp");
    let said = said_text(&mut h);
    assert!(
        said.contains("of this result was read in DateStyle SQL, DMY"),
        "refused: the result was read in other settings: {said}"
    );
    assert!(invalid(&h), "the first paste stays, and is not applied");
    // Undone: nothing pasted, the first paste's value gone too.
    h.keys("u");
    assert_eq!(value(&h, 0, 2), None);
}

/// A row cloned with `O` copies its values with the settings each was written in: a range
/// pasted from a copy made in `SQL, DMY`, cloned, keeps them in the new row, also once the
/// row it came from is reverted. The session back in `SQL, MDY`, the new row's range is not
/// applied, saying why.
#[test]
fn a_pg_row_cloned_keeps_the_settings_its_values_were_written_in() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::{EditAction, RowAt};
    let st = || {
        let mut st = users_structure();
        st.columns[2].default = Some("''::text".into());
        st.columns[3].type_name = "daterange".into();
        st
    };
    let copied = "[02/01/2026,05/01/2026)";
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, copied);
    h.keys("lly");
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-03-01,2026-03-02)");
    h.keys("llgp");
    structure(&mut h, Ok(st()));
    assert!(said_text(&mut h).starts_with("Pasted the copied cells"));
    // Cloned: the new row has the pasted range.
    h.keys("O");
    h.app.transient = None;
    let id = edits(&h).batch.drafts().first().map(|d| d.id).expect("a new row");
    assert_eq!(edits(&h).batch.drafts()[0].cells[2], Value::Text(copied.into()));
    // The row it came from reverted; the session back in `SQL, MDY`.
    h.app.tab_mut().grid.row = 0;
    h.app.tab_mut().grid.col = 2;
    h.app.dispatch(Action::Edit(EditAction::Revert));
    assert_eq!(value(&h, 0, 2), None, "reverted");
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
    let why = h.app.shown_invalid().and_then(|i| i.cells.get(&(RowAt::New(id), 2)).cloned());
    assert!(why.as_deref().is_some_and(|w| w.contains("written in DateStyle SQL, DMY")), "{why:?}");
}

/// A row as read, cloned with `O`: its range keeps the settings the result was read in, and is
/// applied only when they are known to be ISO.
#[test]
fn a_pg_row_cloned_as_read_keeps_the_settings_of_its_result() {
    use datarig_tui::app::edit::RowAt;
    let st = || {
        let mut st = users_structure();
        st.columns[2].default = Some("''::text".into());
        st.columns[3].type_name = "daterange".into();
        st
    };
    for (read, value, valid) in [
        (Some("ISO, MDY"), "[2026-01-02,2026-01-05)", true),
        (Some("SQL, DMY"), "[02/01/2026,05/01/2026)", false),
        (None, "[02/01/2026,05/01/2026)", false),
    ] {
        let mut h = Harness::connected(Lang::En);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        pg_again(&mut h, read, DATERANGE, value);
        h.db(DbEvent::TextStyle(read.map(pg_style)));
        h.keys("le");
        structure(&mut h, Ok(st()));
        h.key(KeyCode::Esc);
        h.keys("O");
        h.app.transient = None;
        let Some(id) = edits(&h).batch.drafts().first().map(|d| d.id) else {
            // Read in settings not known: the clone itself is refused.
            assert!(!valid && read.is_none(), "{read:?}");
            continue;
        };
        let invalid = |h: &Harness| h.app.shown_invalid().is_some_and(|i| i.cells.contains_key(&(RowAt::New(id), 2)));
        assert_eq!(!invalid(&h), valid, "{read:?}");
        h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
        assert_eq!(!invalid(&h), valid, "{read:?}: whatever the session reads now");
    }
}

/// A pending value copied in a grid is of settings not known, whatever its column: a range
/// pasted into a text column, copied again from there while pending, is not pasted into a
/// column that reads dates from text.
#[test]
fn a_pg_pending_value_copied_from_a_text_column_is_of_settings_not_known() {
    let mut st = users_structure();
    st.columns[3].type_name = "daterange".into();
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[02/01/2026,05/01/2026)");
    h.keys("lly");
    // Into the email (text): pasted, pending.
    h.keys("hgp");
    structure(&mut h, Ok(st.clone()));
    assert!(said_text(&mut h).starts_with("Pasted the copied cells"));
    assert_eq!(value(&h, 0, 1), Some(Value::Text("[02/01/2026,05/01/2026)".into())));
    // Copied again from the email while pending, into a range of a result read in `SQL, MDY`.
    h.keys("y");
    h.ctrl('t');
    pg_again(&mut h, Some("SQL, MDY"), DATERANGE, "[2026-03-01,2026-03-02)");
    h.keys("llgp");
    structure(&mut h, Ok(st));
    let said = said_text(&mut h);
    assert!(said.starts_with("Not pasted: column \u{201C}email\u{201D}"), "{said}");
    assert!(said.contains("settings not known"), "{said}");
    assert_eq!(value(&h, 0, 2), None);
}

/// A result read in other settings than the session's now: its range's text, compared with
/// what is pasted to tell what changes, may be the same bytes for another value, so `g p` into
/// it is refused (else the same text copied in the session's settings would be taken for no
/// change and the old value kept).
#[test]
fn a_pg_paste_into_a_result_read_in_other_settings_is_refused() {
    let mut st = users_structure();
    st.columns[3].type_name = "daterange".into();
    let same = "[02/01/2026,05/01/2026)";
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    // Read under a `SET LOCAL` of `SQL, MDY` (1 February to 1 May).
    pg_again(&mut h, Some("SQL, MDY"), DATERANGE, same);
    // The same text read in `SQL, DMY` in another tab (2 January to 5 January), copied.
    h.ctrl('t');
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, same);
    h.keys("lly");
    // Back in the first tab, its session reads `SQL, DMY` again.
    h.app.tabs.activate(0);
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, DMY"))));
    h.app.focus = Focus::Results;
    h.app.tab_mut().grid.row = 0;
    h.app.tab_mut().grid.col = 2;
    h.keys("gp");
    structure(&mut h, Ok(st));
    let said = said_text(&mut h);
    assert_eq!(
        said,
        "Not pasted: column \u{201C}nickname\u{201D} of this result was read in DateStyle SQL, MDY, IntervalStyle \
         postgres, TimeZone UTC, and the session now reads such text in DateStyle SQL, DMY, IntervalStyle postgres, \
         TimeZone UTC: run the query again first"
    );
}

/// How a value gets into a cell for [`pg_applies`].
#[derive(Clone, Copy, Debug)]
enum Into {
    /// Typed in the cell editor.
    Typed,
    /// The terminal's paste (the system clipboard's text, as `space d v` reads it).
    Pasted,
    /// `g p` of the email (text, as read) copied in the grid.
    FromText,
}

/// In a session reading `ISO, MDY`, `value` put `into` the nickname, a column of type `ty`
/// (kind `kind`) that holds `dated`: why its cell is invalid, if it is, and whether an Apply
/// sends it.
fn pg_applies(
    ty: &str,
    kind: ValueKind,
    dated: datarig_core::driver::Dated,
    value: &str,
    into: Into,
) -> (Option<String>, bool) {
    pg_applies_with(ty, kind, dated, value, into, Look::Not)
}

/// What the metadata session answers when it is asked the kind of a type ([`pg_applies_with`]).
#[derive(Clone, Copy, Debug)]
enum Look {
    /// Nothing (the answer has not come).
    Not,
    /// The kind (`typtype`), or `None`: the type no longer exists.
    Kind(Option<char>),
    /// The read failed.
    Failed,
}

/// [`pg_applies`], the metadata session answering `look` when it is asked the kind of the
/// nickname's type.
fn pg_applies_with(
    ty: &str,
    kind: ValueKind,
    dated: datarig_core::driver::Dated,
    value: &str,
    into: Into,
    look: Look,
) -> (Option<String>, bool) {
    use datarig_core::driver::Dated;
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::{EditAction, RowAt};
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.db(DbEvent::TextStyle(Some(pg_style("ISO, MDY"))));
    let styled = dated != Dated::No && kind == ValueKind::Other;
    let mut columns = users_columns();
    columns[2] = ColumnMeta { kind, styled, dated, ..meta_from("nickname", ty, false, USERS, 4) };
    let email = if matches!(into, Into::FromText) { value } else { "a@x" };
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s(email), s("x")]]);
    let sent = h.sent();
    if let Some(id) = sent.iter().find_map(|c| match c {
        DbCommand::CheckRepeat { id, .. } => Some(*id),
        _ => None,
    }) {
        h.db(DbEvent::RepeatChecked { id, result: Ok(()) });
    }
    let asked = sent.iter().find_map(|c| match c {
        DbCommand::LoadTypeKinds { oids } => Some(oids.clone()),
        _ => None,
    });
    let name = h.app.profiles[0].name.clone();
    match (look, asked) {
        (Look::Kind(k), Some(oids)) => {
            let found = oids.iter().filter_map(|&o| k.map(|k| (o, k))).collect();
            h.meta_db(&name, DbEvent::TypeKinds { oids, result: Ok(found) });
        }
        (Look::Failed, Some(oids)) => {
            h.meta_db(&name, DbEvent::TypeKinds { oids, result: Err(DbError::Closed) });
        }
        (Look::Kind(_) | Look::Failed, None) => panic!("{ty}: the kind was not asked"),
        (Look::Not, _) => {}
    }
    let mut st = users_structure();
    st.columns[3].type_name = ty.into();
    h.keys("lle");
    structure(&mut h, Ok(st));
    h.key(KeyCode::Esc);
    h.app.transient = None;
    match into {
        Into::Typed => {
            h.keys("e");
            h.key(KeyCode::Backspace);
            h.type_text(value);
            h.key(KeyCode::Enter);
        }
        Into::Pasted => h.event(Event::Paste(value.to_string())),
        Into::FromText => {
            h.keys("hyl");
            h.keys("gp");
        }
    }
    h.app.transient = None;
    assert_eq!(value_at(&h), Some(Value::Text(value.into())), "{ty} {value} {into:?}: pending");
    let why = h.app.shown_invalid().and_then(|i| i.cells.get(&(RowAt::Read(0), 2)).cloned());
    h.sent();
    h.app.dispatch(Action::Edit(EditAction::Apply));
    h.key(KeyCode::Char('y'));
    let sent = h.sent().iter().any(|c| matches!(c, DbCommand::ApplyEdits { .. }));
    (why, sent)
}

fn value_at(h: &Harness) -> Option<Value> {
    value(h, 0, 2)
}

/// Any text going into a column that holds dates, times or intervals, however it got there
/// (typed, the clipboard, `g p` of a text column), is applied only in a form the server reads
/// the same whatever its `DateStyle`, `TimeZone` and `IntervalStyle` when the statement runs
/// (a trigger may set them): ISO dates, times with a zone with their offset, ISO 8601
/// intervals. A type whose dates the driver cannot tell takes none from here.
#[test]
fn a_pg_value_of_a_column_holding_dates_is_applied_only_in_a_form_read_the_same_anywhere() {
    use datarig_core::driver::{DatePart, Dated};
    let form = "nickname holds dates, times or intervals, and this text may be read as other values in the session's \
                settings when the changes are applied: write dates as 2026-01-02, times with a time zone with their \
                offset (2026-01-02 10:00:00+09) and intervals as P1DT2H";
    let date = Dated::Of(DatePart::Date);
    let cases: &[(&str, ValueKind, Dated, &str, Into, bool)] = &[
        ("daterange", ValueKind::Other, date, "[2026-01-02,2026-01-05)", Into::Typed, true),
        ("daterange", ValueKind::Other, date, "[02/01/2026,05/01/2026)", Into::Typed, false),
        ("date", ValueKind::Date, date, "2026-01-02", Into::Pasted, true),
        ("zz_d", ValueKind::Other, date, "02/01/2026", Into::Pasted, false),
        ("daterange", ValueKind::Other, date, "[02/01/2026,05/01/2026)", Into::FromText, false),
        ("daterange", ValueKind::Other, date, "[2026-01-02,2026-01-05)", Into::FromText, true),
        (
            "tstzrange",
            ValueKind::Other,
            Dated::Of(DatePart::TimestampTz),
            "[\"2026-01-02 10:00:00+09\",)",
            Into::Typed,
            true,
        ),
        (
            "tstzrange",
            ValueKind::Other,
            Dated::Of(DatePart::TimestampTz),
            "[\"2026-01-02 10:00:00\",)",
            Into::Typed,
            false,
        ),
        ("interval", ValueKind::Interval, Dated::Of(DatePart::Interval), "P1DT2H", Into::Typed, true),
        ("interval", ValueKind::Interval, Dated::Of(DatePart::Interval), "-1 2:00:00", Into::Typed, false),
        ("interval", ValueKind::Interval, Dated::Of(DatePart::Interval), "1 day", Into::Pasted, false),
        // A domain over `date`, and an array of it, hold its dates.
        ("zz_d", ValueKind::Other, date, "02/01/2026", Into::Typed, false),
        ("zz_d", ValueKind::Other, date, "2026-01-02", Into::Typed, true),
        ("zz_d[]", ValueKind::Other, date, "{02/01/2026}", Into::Typed, false),
        ("zz_d[]", ValueKind::Other, date, "{2026-01-02}", Into::Typed, true),
    ];
    let mut wrong = Vec::new();
    for &(ty, kind, dated, value, into, applies) in cases {
        let (why, sent) = pg_applies(ty, kind, dated, value, into);
        let want = if applies { None } else { Some(form) };
        if sent != applies || why.as_deref() != want {
            wrong.push(format!("{ty} {value} {into:?}: sent {sent}, {why:?}"));
        }
    }
    // A type whose dates the driver cannot tell (a composite with a date field): none applied
    // from here.
    let (why, sent) = pg_applies("zz_stay", ValueKind::Other, Dated::Unknown, "(2026-01-02)", Into::Typed);
    if sent
        || !why.as_ref().is_some_and(|w| w.contains("a type whose text may hold dates or times the app cannot check"))
    {
        wrong.push(format!("zz_stay (2026-01-02): sent {sent}, {why:?}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Columns of an extension's base types (`citext`, `hstore`), which the connection reports as
/// base types: their kind is asked of the metadata session, and once it says a base type
/// (`b`), they take any text, typed or pasted, as before.
#[test]
fn a_pg_extension_type_holding_no_dates_stays_editable() {
    use datarig_core::driver::Dated;
    for (ty, oid, value, into) in [
        ("citext", 70_001, "Ann Lee", Into::Typed),
        ("citext", 70_001, "02/01/2026", Into::Pasted),
        ("hstore", 70_002, "a=>1", Into::Typed),
        ("hstore", 70_002, "b=>2", Into::Pasted),
    ] {
        let looked = pg_applies_with(ty, ValueKind::Other, Dated::Lookup(oid), value, into, Look::Kind(Some('b')));
        assert_eq!(looked, (None, true), "{ty} {value} {into:?}");
    }
}

/// Until its kind is known, a type to look up takes no text: while the answer has not come
/// (try again), or when the read failed; a multirange of the database's own (`m`) and a type
/// that no longer exists are not known.
#[test]
fn a_pg_type_whose_kind_is_not_known_takes_no_text() {
    use datarig_core::driver::Dated;
    let wait = "nickname is of a type the app is still asking the server about: try again in a moment";
    let unknown = "a type whose text may hold dates or times the app cannot check";
    let typed = |look| {
        pg_applies_with(
            "zz_dr_multirange",
            ValueKind::Other,
            Dated::Lookup(70_003),
            "{[2026-01-02,2026-01-05)}",
            Into::Typed,
            look,
        )
    };
    for (look, said) in
        [(Look::Not, wait), (Look::Failed, wait), (Look::Kind(Some('m')), unknown), (Look::Kind(None), unknown)]
    {
        let (why, sent) = typed(look);
        assert!(!sent, "{look:?}");
        assert!(why.as_deref().is_some_and(|w| w.contains(said)), "{look:?}: {why:?}");
    }
}

/// A statement that calls a function may have changed the settings that dates are written in. Then the text of a range
/// may stand for other dates in a check: said to be not fully checked, unless the session writes dates in a form that
/// is read the same everywhere.
#[test]
fn a_range_read_in_settings_not_known_is_said_to_be_checked_in_part() {
    for (style, sql, said) in [
        ("SQL, DMY", "SELECT id, email, nickname FROM shop.users WHERE f(id)", true),
        ("ISO, MDY", "SELECT id, email, nickname FROM shop.users WHERE f(id)", false),
        ("SQL, DMY", "SELECT id, email, nickname FROM shop.users", false),
    ] {
        let mut h = Harness::connected(Lang::En);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        h.db(DbEvent::TextStyle(Some(pg_style(style))));
        let mut columns = users_columns();
        columns[2] =
            ColumnMeta { kind: ValueKind::Other, styled: true, ..meta_from("nickname", "daterange", false, USERS, 4) };
        answer(&mut h, sql, columns, vec![vec![s("1"), s("a@x"), s("[02/01/2026,05/01/2026)")]]);
        h.sent();
        let mut st = users_structure();
        st.columns[2].default = Some("''::text".into());
        st.columns[3].type_name = "daterange".into();
        h.keys("D");
        structure(&mut h, Ok(st));
        if edits(&h).batch.is_empty() {
            h.keys("D");
        }
        h.app.transient = None;
        h.keys(" da");
        let question = h.app.status_ask_line().and_then(|(forms, _)| forms.first().cloned()).expect("asked");
        assert_eq!(question.starts_with("Not fully checked: 1 column"), said, "{style} {sql}: {question}");
    }
}

/// A check reads a value again in the settings that the page came in. Also when the server runs code of an extension
/// for a value, so that it does not vouch for them; not once a page came under others.
#[test]
fn a_check_reads_values_again_in_the_settings_they_came_in() {
    use datarig_core::edit::Expect;
    for other_page in [false, true] {
        let mut h = Harness::connected(Lang::En);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        h.db(DbEvent::TextStyle(Some(pg_style("ISO, MDY"))));
        let mut columns = users_columns();
        columns[2] =
            ColumnMeta { kind: ValueKind::Other, styled: true, ..meta_from("nickname", "hstore", false, USERS, 4) };
        h.app.run(vec!["SELECT id, email, nickname FROM shop.users".to_string()]);
        let id = h.app.tab().exec.query_id;
        let page = |columns, n: &str| DbEvent::Page {
            id,
            columns,
            rows: vec![vec![s(n), s("a@x"), s("a")]],
            more: n == "1",
            elapsed: std::time::Duration::ZERO,
        };
        h.db(page(Some(columns), "1"));
        let check = h.sent().into_iter().find_map(|c| match c {
            DbCommand::CheckRepeat { id, .. } => Some(id),
            _ => None,
        });
        h.db(DbEvent::RepeatChecked {
            id: check.expect("asked"),
            result: Err(DbError::NotRepeatable(NotRepeatable::NotATable("v".into()))),
        });
        if other_page {
            h.db(DbEvent::TextStyle(Some(pg_style("SQL, DMY"))));
        }
        h.db(page(None, "2"));
        h.app.focus = Focus::Results;
        let mut st = users_structure();
        st.columns[2].default = Some("''::text".into());
        st.columns[3].type_name = "hstore".into();
        h.keys("D");
        structure(&mut h, Ok(st));
        if edits(&h).batch.is_empty() {
            h.keys("D");
        }
        h.app.transient = None;
        h.keys(" da");
        h.key(KeyCode::Char('y'));
        let steps = h.sent().into_iter().find_map(|c| match c {
            DbCommand::ApplyEdits { steps, .. } => Some(steps),
            _ => None,
        });
        let steps = steps.expect("an Apply");
        let Expect::Same(same) = &steps[0].expect else { panic!("{steps:?}") };
        assert_eq!(same.columns, ["nickname"]);
        let read = (!other_page).then(|| datarig_core::edit::WrittenIn::Style(pg_style("ISO, MDY")));
        assert_eq!(same.text_in, read, "another page: {other_page}");
    }
}

/// A result read in `SQL, MDY`, its range pending as an ISO value typed then; the session reads
/// `SQL, DMY` now. Text put into the cell by any path is compared with the cell's text as read
/// to tell whether it changes anything, so the same bytes meant as other dates are refused.
fn pg_read_in_mdy_with_an_iso_edit() -> Harness {
    use datarig_core::driver::{DatePart, Dated};
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, MDY"))));
    let mut columns = users_columns();
    columns[2] = ColumnMeta {
        kind: ValueKind::Other,
        styled: true,
        dated: Dated::Of(DatePart::Date),
        ..meta_from("nickname", "daterange", false, USERS, 4)
    };
    let rows = vec![vec![s("1"), s("a@x"), s("[02/01/2026,05/01/2026)")]];
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, rows);
    if let Some(id) = h.sent().into_iter().find_map(|c| match c {
        DbCommand::CheckRepeat { id, .. } => Some(id),
        _ => None,
    }) {
        h.db(DbEvent::RepeatChecked { id, result: Ok(()) });
    }
    let mut st = users_structure();
    st.columns[3].type_name = "daterange".into();
    h.keys("lle");
    structure(&mut h, Ok(st));
    for _ in 0.."[02/01/2026,05/01/2026)".len() {
        h.key(KeyCode::Backspace);
    }
    h.type_text("[2026-03-01,2026-03-02)");
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 2), Some(Value::Text("[2026-03-01,2026-03-02)".into())));
    h.db(DbEvent::TextStyle(Some(pg_style("SQL, DMY"))));
    h.app.transient = None;
    h
}

const READ_ELSEWHERE: &str = "column \u{201C}nickname\u{201D} of this result was read in DateStyle SQL, MDY, IntervalStyle \
                              postgres, TimeZone UTC, and the session now reads such text in DateStyle SQL, DMY, \
                              IntervalStyle postgres, TimeZone UTC: run the query again first";

#[test]
fn a_pg_clipboard_paste_into_a_result_read_in_other_settings_is_refused() {
    let mut h = pg_read_in_mdy_with_an_iso_edit();
    h.event(Event::Paste("[02/01/2026,05/01/2026)".to_string()));
    h.keys("1");
    let said = said_text(&mut h);
    assert!(said.contains(READ_ELSEWHERE), "{said}");
    assert_eq!(value(&h, 0, 2), Some(Value::Text("[2026-03-01,2026-03-02)".into())), "the edit stays");
}

#[test]
fn a_pg_value_typed_into_a_result_read_in_other_settings_is_refused() {
    let mut h = pg_read_in_mdy_with_an_iso_edit();
    h.keys("e");
    for _ in 0.."[2026-03-01,2026-03-02)".len() {
        h.key(KeyCode::Backspace);
    }
    h.type_text("[02/01/2026,05/01/2026)");
    h.key(KeyCode::Enter);
    let said = said_text(&mut h);
    assert!(said.contains(READ_ELSEWHERE), "{said}");
    assert_eq!(value(&h, 0, 2), Some(Value::Text("[2026-03-01,2026-03-02)".into())), "the edit stays");
}

/// The metadata session's answer is of its own database's types: a tab working in another
/// database does not ask it, and an answer for the oid does not count there (oids are per
/// database).
#[test]
fn a_pg_kind_answered_for_another_database_does_not_count() {
    use datarig_core::driver::Dated;
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.db(DbEvent::TextStyle(Some(pg_style("ISO, MDY"))));
    h.app.tab_mut().context.database = Some("elsewhere".into());
    let mut columns = users_columns();
    columns[2] = ColumnMeta {
        kind: ValueKind::Other,
        styled: true,
        dated: Dated::Lookup(70_001),
        ..meta_from("nickname", "citext", false, USERS, 4)
    };
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s("a@x"), s("x")]]);
    assert!(!h.sent().iter().any(|c| matches!(c, DbCommand::LoadTypeKinds { .. })), "not asked");
    let name = h.app.profiles[0].name.clone();
    h.meta_db(&name, DbEvent::TypeKinds { oids: vec![70_001], result: Ok(vec![(70_001, 'b')]) });
    let dated = match &h.app.tab().results {
        Results::Rows(rs) => rs.columns[2].meta.dated,
        _ => panic!("no row result"),
    };
    assert_eq!(dated, Dated::Lookup(70_001), "still not known in another database");
}

/// The kinds the metadata session said are of the connection that said them: once the profile
/// connects again (another generation, maybe another server where the same oid is another
/// type), a new result's type is not known until it is asked again.
#[test]
fn a_pg_kind_answered_on_an_earlier_connection_is_asked_again() {
    use datarig_core::driver::Dated;
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.db(DbEvent::TextStyle(Some(pg_style("ISO, MDY"))));
    let read = |h: &mut Harness| {
        let mut columns = users_columns();
        columns[2] = ColumnMeta {
            kind: ValueKind::Other,
            styled: true,
            dated: Dated::Lookup(70_001),
            ..meta_from("nickname", "citext", false, USERS, 4)
        };
        answer(h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s("a@x"), s("x")]]);
        let asked = h.sent().iter().any(|c| matches!(c, DbCommand::LoadTypeKinds { oids } if oids == &[70_001]));
        let dated = match &h.app.tab().results {
            Results::Rows(rs) => rs.columns[2].meta.dated,
            _ => panic!("no row result"),
        };
        (asked, dated)
    };
    assert_eq!(read(&mut h), (true, Dated::Lookup(70_001)));
    let name = h.app.profiles[0].name.clone();
    h.meta_db(&name, DbEvent::TypeKinds { oids: vec![70_001], result: Ok(vec![(70_001, 'b')]) });
    assert_eq!(read(&mut h), (false, Dated::No), "known on this connection");
    // Connected again: another generation of the profile's connection.
    let p = h.app.profiles[0].id;
    h.app.conns.get_mut(p).expect("profile").generation += 1;
    assert_eq!(read(&mut h), (true, Dated::Lookup(70_001)), "asked again, not known until then");
}

/// The kinds the metadata session said count for results of the query session of the tab that
/// asked: once the tab's own session connects again (the profile's metadata session the same),
/// a new result's type is not known until it is asked again.
#[test]
fn a_pg_kind_answered_before_the_tabs_session_reconnected_is_asked_again() {
    use datarig_core::driver::Dated;
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.db(DbEvent::TextStyle(Some(pg_style("ISO, MDY"))));
    let read = |h: &mut Harness| {
        let mut columns = users_columns();
        columns[2] = ColumnMeta {
            kind: ValueKind::Other,
            styled: true,
            dated: Dated::Lookup(70_001),
            ..meta_from("nickname", "citext", false, USERS, 4)
        };
        answer(h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s("a@x"), s("x")]]);
        let asked = h.sent().iter().any(|c| matches!(c, DbCommand::LoadTypeKinds { oids } if oids == &[70_001]));
        let dated = match &h.app.tab().results {
            Results::Rows(rs) => rs.columns[2].meta.dated,
            _ => panic!("no row result"),
        };
        (asked, dated)
    };
    assert_eq!(read(&mut h), (true, Dated::Lookup(70_001)));
    let name = h.app.profiles[0].name.clone();
    h.meta_db(&name, DbEvent::TypeKinds { oids: vec![70_001], result: Ok(vec![(70_001, 'b')]) });
    assert_eq!(read(&mut h), (false, Dated::No), "known for this session");
    // The tab's query session connected again; the metadata session did not.
    h.app.tab_mut().exec.generation += 1;
    assert_eq!(read(&mut h), (true, Dated::Lookup(70_001)), "asked again, not known until then");
}

/// An interval read in binary, cloned with `O` or copied with `g p`, is written in ISO 8601
/// (its exact value, read the same whatever the session's `IntervalStyle`) and applied; typed,
/// the shown form stays under the rule.
#[test]
fn a_pg_interval_read_in_binary_is_cloned_and_pasted_exactly() {
    use datarig_core::driver::{DatePart, Dated};
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::{EditAction, RowAt};
    let shown = "-1 years -2 mons +3 days -04:05:06";
    let iso = "P-1Y-2M3DT-4H-5M-6S";
    let ready = |rows: Vec<Vec<Option<String>>>| {
        let mut h = Harness::connected(Lang::En);
        h.db(DbEvent::Keys(Ok(shop_keys())));
        h.db(DbEvent::TextStyle(Some(pg_style("ISO, MDY"))));
        let mut columns = users_columns();
        columns[2] = ColumnMeta {
            kind: ValueKind::Interval,
            dated: Dated::Of(DatePart::Interval),
            ..meta_from("nickname", "interval", false, USERS, 4)
        };
        answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, rows);
        h.sent();
        let mut st = users_structure();
        st.columns[2].default = Some("''::text".into());
        st.columns[3].type_name = "interval".into();
        h.keys("lle");
        structure(&mut h, Ok(st));
        h.key(KeyCode::Esc);
        h.app.transient = None;
        h
    };
    let applies = |h: &mut Harness| {
        h.sent();
        h.app.dispatch(Action::Edit(EditAction::Apply));
        h.key(KeyCode::Char('y'));
        h.sent().iter().any(|c| matches!(c, DbCommand::ApplyEdits { .. }))
    };
    // Cloned.
    let mut h = ready(vec![vec![s("1"), s("a@x"), s(shown)]]);
    h.keys("O");
    h.app.transient = None;
    let id = edits(&h).batch.drafts().first().map(|d| d.id).expect("a new row");
    assert_eq!(edits(&h).batch.drafts()[0].cells[2], Value::Text(iso.into()));
    assert!(h.app.shown_invalid().is_some_and(|i| !i.cells.contains_key(&(RowAt::New(id), 2))));
    assert!(applies(&mut h), "the clone is applied");
    // Copied with `y`, pasted with `g p` over another row's interval.
    let mut h = ready(vec![vec![s("1"), s("a@x"), s(shown)], vec![s("2"), s("b@x"), s("00:00:00")]]);
    h.keys("y");
    h.keys("jgp");
    assert_eq!(value(&h, 1, 2), Some(Value::Text(iso.into())));
    assert!(h.app.shown_invalid().is_some_and(|i| i.cells.is_empty()));
    assert!(applies(&mut h), "the paste is applied");
}

/// NULL is read the same whatever the session's settings: pasted into a range of a result read
/// in other settings than the session's now, it is pasted and applied.
#[test]
fn a_pg_null_pasted_into_a_result_read_in_other_settings_is_pasted() {
    let mut h = pg_read_in_mdy_with_an_iso_edit();
    // A NULL range, copied in a tab whose session reads `SQL, DMY`.
    h.ctrl('t');
    pg_again(&mut h, Some("SQL, DMY"), DATERANGE, "[2026-03-01,2026-03-02)");
    let mut columns = users_columns();
    columns[2] =
        ColumnMeta { kind: ValueKind::Other, styled: true, ..meta_from("nickname", "daterange", false, USERS, 4) };
    answer(&mut h, "SELECT id, email, nickname FROM shop.users", columns, vec![vec![s("1"), s("a@x"), None]]);
    h.sent();
    h.keys("lly");
    h.app.tabs.activate(0);
    h.app.focus = Focus::Results;
    h.app.tab_mut().grid.row = 0;
    h.app.tab_mut().grid.col = 2;
    h.app.transient = None;
    h.keys("gp");
    let said = said_text(&mut h);
    assert!(said.starts_with("Pasted the copied cells"), "{said}");
    assert_eq!(value(&h, 0, 2), Some(Value::Null));
}

/// A later result set of a batch (`SetRows`) is only read: an edit key on it asks for nothing
/// and says why, even when its batch reads one table; the batch's first set stays editable.
#[test]
fn a_later_result_set_of_a_batch_is_read_only() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".into()]);
    let id = h.app.tab().exec.query_id;
    h.db(DbEvent::SetRows { id, index: 0, set: 1, columns: Some(users_columns()), rows: users_rows(), more: false });
    h.db(DbEvent::Page {
        id,
        columns: Some(users_columns()),
        rows: users_rows(),
        more: false,
        elapsed: Duration::ZERO,
    });
    h.app.focus = Focus::Results;
    h.sent();
    h.keys("L");
    assert_eq!(h.app.tab().exec.shown, Some(datarig_tui::app::tabs::ResultKey { statement: 0, set: 1 }));
    h.keys("le");
    assert!(asked(&mut h).is_empty(), "nothing is asked for a later set");
    assert!(matches!(edits(&h).target, Target::ReadOnly { .. }), "{:?}", edits(&h).target);
    assert!(h.app.tab().cell_edit.is_none());
    // The first set: its table's structure is asked for, as for any result.
    h.keys("H");
    h.keys("e");
    assert_eq!(asked(&mut h), [("shop".to_string(), "users".to_string())]);
}

/// The first set of a batch that failed after it (it came as set 0 of `SetRows`) is only read:
/// whatever its statement, an edit key on it asks for nothing.
#[test]
fn the_first_set_of_a_failed_batch_is_read_only() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.run(vec!["SELECT id, email, nickname FROM shop.users".into()]);
    let id = h.app.tab().exec.query_id;
    h.db(DbEvent::SetRows { id, index: 0, set: 0, columns: Some(users_columns()), rows: users_rows(), more: false });
    h.db(DbEvent::Failed { id, error: DbError::from("Msg 8134: Divide by zero"), cancelled: false });
    h.app.tab_mut().show_result(datarig_tui::app::tabs::ResultKey::first(0));
    h.app.focus = Focus::Results;
    h.sent();
    h.keys("le");
    assert!(asked(&mut h).is_empty(), "nothing is asked for");
    assert!(matches!(edits(&h).target, Target::ReadOnly { .. }), "{:?}", edits(&h).target);
}

/// `shop.users` on MySQL, the nickname a `json` column, its structure read: two rows, the second's
/// value one MySQL shows for a number it keeps as a double.
fn mysql_json() -> Harness {
    let rows =
        vec![vec![s("1"), s("a@x"), s("{\"a\": 1}")], vec![s("2"), s("b@x"), s("{\"a\": 1.2345678901234566e29}")]];
    let mut h = mysql_users_rows("UTC", "utf8mb4", ("json", ValueKind::Json), rows);
    h.keys("le");
    let mut st = mysql_users_structure();
    st.columns[3].type_name = "json".into();
    structure(&mut h, Ok(st));
    h.key(KeyCode::Esc);
    h.app.transient = None;
    h.sent();
    h
}

/// A value MySQL would keep as another one is told by every way one gets into the grid, with what
/// would be stored: the cell editor, a paste over a cell, one value over a selection, and a new row.
/// A row cloned with the values as read is taken as it is.
#[test]
fn a_value_the_server_would_change_is_told_whichever_way_it_comes_in() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::{EditAction, RowAt};
    const LONG: &str = "{\"a\":123456789012345678901234567890}";
    let why = "MySQL keeps the JSON number 123456789012345678901234567890 as a double, about \
               1.23456789012346e29; in quotes it keeps every digit";
    let told = |h: &Harness| -> Vec<(RowAt, usize)> {
        let invalid = h.app.shown_invalid().expect("the changes are judged");
        assert!(invalid.cells.values().all(|w| w.contains(why)), "{:?}", invalid.cells);
        let mut cells: Vec<_> = invalid.cells.keys().copied().collect();
        cells.sort();
        cells
    };
    // The cell editor stays open, and says why.
    let mut h = mysql_json();
    h.keys("leddi");
    h.app.handle_event(ratatui::crossterm::event::Event::Paste(LONG.into()));
    h.key(KeyCode::Esc);
    h.key(KeyCode::Enter);
    assert_eq!(h.app.tab().cell_edit.as_ref().and_then(|e| e.error.clone()).as_deref(), Some(why));
    assert!(edits(&h).batch.is_empty(), "not taken");
    // Pasted over a cell, and one value over two rows.
    for (keys, cells) in [("l", vec![RowAt::Read(0)]), ("lvj", vec![RowAt::Read(0), RowAt::Read(1)])] {
        let mut h = mysql_json();
        h.keys(keys);
        h.app.handle_event(ratatui::crossterm::event::Event::Paste(LONG.into()));
        assert_eq!(told(&h), cells.into_iter().map(|r| (r, 2)).collect::<Vec<_>>(), "{keys}");
        // Not applied while it is there.
        h.app.dispatch(Action::Edit(EditAction::Apply));
        assert!(h.sent().is_empty() && h.app.ask.is_none(), "{keys}: nothing sent or asked");
    }
    // In a new row.
    let mut h = mysql_json();
    h.keys("o");
    h.app.handle_event(ratatui::crossterm::event::Event::Paste(format!("9\tn@x\t{LONG}")));
    assert!(matches!(told(&h)[..], [(RowAt::New(_), 2)]), "{:?}", told(&h));
    // Cloned: the value as MySQL shows it, which it keeps.
    let mut h = mysql_json();
    h.keys("j");
    h.app.dispatch(Action::Edit(EditAction::CloneRow));
    assert_eq!(edits(&h).batch.drafts().len(), 1, "{:?}", said(&mut h));
    assert_eq!(told(&h), [], "as read");
}

/// `0` in MySQL's `AUTO_INCREMENT` column: told in a new row, where the server stores the next number,
/// unless the session's mode keeps it; taken in a row the table has.
#[test]
fn zero_in_an_auto_increment_column_is_told_in_a_new_row() {
    use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
    let new_row = |kept: bool| {
        let mut h = mysql_json();
        let mode = MySqlMode { no_auto_value_on_zero: kept, ..MySqlMode::default() };
        h.db(DbEvent::Language(Language::Sql(Dialect::MySql(mode))));
        h.keys("o");
        h.app.handle_event(ratatui::crossterm::event::Event::Paste("0\tn@x\t[]".into()));
        let cells = h.app.shown_invalid().expect("the changes are judged").cells.clone();
        assert_eq!(edits(&h).batch.drafts().len(), 1);
        cells.into_values().collect::<Vec<_>>()
    };
    let told = new_row(false);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("an AUTO_INCREMENT column stores the next number for 0 in a new row"), "{told:?}");
    assert_eq!(new_row(true), Vec::<String>::new(), "NO_AUTO_VALUE_ON_ZERO");
    let mut h = mysql_json();
    h.keys("he");
    clear(&mut h);
    h.keys("0");
    h.key(KeyCode::Enter);
    assert_eq!(value(&h, 0, 0), Some(Value::Text("0".into())), "{:?}", said(&mut h));
}
