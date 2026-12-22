//! The SQL view of the filter dialog (`Q`, `SQL ▸`), in the right pane in place of the column's
//! conditions, one view at a time: `Q` shows the statement as it would be sent (read only), then
//! the draft's `WHERE` text and order, each in a field, then closes; the chips are hidden while
//! it is open. What is typed in the fields is read back into the chips and the keys when the
//! field is left, the view closes or the draft is applied: a text not typed in is sent byte for
//! byte, an order that is not one keeps the fields open. Completion in the fields is that of
//! `:where` and `:orderby`. `Open in editor` puts the draft's statement, checked as `Space r v`
//! checks it, in a new console.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbEvent};
use datarig_core::policy::Policy;
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::complete::Kind;
use datarig_i18n::Lang;
use datarig_tui::app::PopupOwner;
use datarig_tui::app::overlay::{ConfirmAction, OverlayKind};
use datarig_tui::app::table_query::Field;
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::style::Modifier;
use std::time::Duration;

const ALL: &str = r#"SELECT * FROM "shop"."users""#;

/// Open `table` of `shop` from the explorer (a table tab, which runs its query).
fn open_table(h: &mut Harness, table: &str) {
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    let tables = vec!["orders".to_string(), "users".to_string()];
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((tables, Vec::new()).into()) });
    h.goto(table);
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
}

/// The statements of the runs sent since the last look.
fn runs(h: &mut Harness) -> Vec<Vec<String>> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::Execute { statements, .. } => Some(statements),
            _ => None,
        })
        .collect()
}

/// Answer the active tab's current run with a first page of `shop.users` rows.
fn answer(h: &mut Harness) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let columns = Some(vec![meta("id", "int8", true, false), meta("name", "text", false, false)]);
    let rows = (0..3).map(|i| vec![Some(i.to_string()), Some(format!("n{i}"))]).collect();
    h.tab_db(index, DbEvent::Page { id, columns, rows, more: false, elapsed: Duration::from_millis(2) });
}

/// `shop.users` open and answered, the grid focused, nothing sent since.
fn users_with(cfg: &Config) -> Harness {
    let mut h = Harness::connected_with(cfg, Lang::En);
    open_table(&mut h, "users");
    answer(&mut h);
    h.sent();
    h.key(KeyCode::Tab);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    h
}

fn users() -> Harness {
    users_with(&test_db_config())
}

/// [`users`] on a read-only profile.
fn users_read_only() -> Harness {
    let mut cfg = Config {
        connections: vec![ConnectionConfig { policy: Some("prod".into()), ..ConnectionConfig::test_db() }],
        ..Config::default()
    };
    cfg.policies.insert("prod", Policy { read_only: true, ..Policy::default() });
    users_with(&cfg)
}

/// `:where text`, run and answered: what the tab shows.
fn applied(h: &mut Harness, text: &str) {
    h.command(&format!("where {text}"));
    runs(h);
    answer(h);
}

fn dialog_open(h: &Harness) -> bool {
    h.app.overlays.is_open(OverlayKind::FilterDialog)
}

/// The SQL view's `WHERE` and `ORDER BY` fields.
fn fields(h: &Harness) -> (String, String) {
    h.app.filter_dialog_sql_fields().expect("the SQL view shows its fields")
}

/// `Q` twice: past the statement, the SQL view's fields (the keys in the `WHERE` field).
fn to_fields(h: &mut Harness) {
    h.keys("Q");
    h.keys("Q");
    assert_eq!(h.app.key_context(), Ctx::FilterDialogText);
}

/// The draft's `WHERE` text and order, as they would be sent.
fn draft(h: &Harness) -> (String, String) {
    h.app.filter_dialog_draft().expect("the dialog is open")
}

fn labels(h: &Harness) -> Vec<String> {
    h.popup().map(|p| p.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default()
}

fn ctrl_space(h: &mut Harness) {
    h.key_mod(KeyCode::Char(' '), KeyModifiers::CONTROL);
}

/// Clears the SQL view's field with the keys.
fn clear_field(h: &mut Harness) {
    h.key(KeyCode::End);
    h.ctrl('u');
}

fn structure_asks(h: &mut Harness) -> usize {
    h.sent().into_iter().filter(|c| matches!(c, DbCommand::LoadStructure { .. })).count()
}

/// The cells of the screen line holding `text` that are underlined, as one string.
fn underlined(h: &mut Harness, w: u16, hh: u16, text: &str) -> String {
    let term = h.draw(w, hh);
    let buf = term.backend().buffer();
    let screen = h.screen(w, hh);
    let y = screen.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text:?} not on:\n{screen}"));
    (0..w)
        .filter(|&x| buf[(x, y as u16)].modifier.contains(Modifier::UNDERLINED))
        .map(|x| buf[(x, y as u16)].symbol().to_string())
        .collect()
}

/// A `WHERE` text the dialog did not write (its blanks, its case, an `OR` in parentheses) is
/// sent byte for byte after the SQL view was opened and closed, and after its field was left
/// without a change; `Enter` from either view sends it as written too.
#[test]
fn opening_and_closing_the_sql_sends_the_where_text_as_written() {
    let text = "id  >  1   and (name = 'a'  OR  name = 'b')";
    let mut h = users();
    applied(&mut h, text);
    h.keys("f");
    to_fields(&mut h);
    assert_eq!(fields(&h).0, text);
    assert_eq!(h.app.key_context(), Ctx::FilterDialogText, "the keys are in the WHERE field");
    // Left and back, then closed: nothing read back.
    h.key(KeyCode::Tab);
    h.key(KeyCode::BackTab);
    assert_eq!(h.app.key_context(), Ctx::FilterDialogText, "back in the WHERE field");
    h.key(KeyCode::Esc);
    assert!(dialog_open(&h) && h.app.filter_dialog_sql_fields().is_none(), "Esc closes the SQL view first");
    assert_eq!(draft(&h).0, text);
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE ({text})")]]);
    // `Enter` with the fields shown, then with the statement shown.
    answer(&mut h);
    h.keys("f");
    to_fields(&mut h);
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE ({text})")]]);
    answer(&mut h);
    h.keys("f");
    h.keys("Q");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE ({text})")]]);
}

/// A term typed in the `WHERE` field reads back as the text given anew: an `OR` at the top makes
/// the whole condition one expression chip, sent as typed; it is one step of undo.
#[test]
fn an_or_typed_in_the_where_field_makes_one_expression_chip() {
    let mut h = users();
    applied(&mut h, "id > 1");
    h.keys("f");
    to_fields(&mut h);
    h.key(KeyCode::End);
    h.type_text(" OR name = 'x'");
    assert_eq!(draft(&h).0, "id > 1", "not read back while typed");
    h.key(KeyCode::Esc);
    assert_eq!(draft(&h).0, "id > 1 OR name = 'x'");
    let screen = h.screen(120, 34);
    let row = screen.lines().find(|l| l.contains("Where ")).unwrap_or_else(|| panic!("{screen}"));
    assert_eq!(row.matches("expr").count(), 1, "{row}");
    assert!(row.contains("id > 1 OR name = 'x'"), "{row}");
    // One step back: the condition as it was, its chip a column's again.
    h.keys("u");
    assert_eq!(draft(&h).0, "id > 1");
    to_fields(&mut h);
    h.key(KeyCode::End);
    h.type_text(" OR name = 'x'");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE (id > 1 OR name = 'x')")]]);
}

/// The statement view shows what `Enter` sends with what the fields read back, the key the app
/// appends to the order dimmed.
#[test]
fn the_statement_shows_what_is_sent_and_dims_the_appended_key() {
    let (w, hh) = (160, 45);
    let mut h = users();
    keys_came(&mut h, "local-pg", &["id"]);
    h.keys("f");
    to_fields(&mut h);
    h.type_text("name <> 'x'");
    h.key(KeyCode::Down);
    h.type_text("name DESC");
    // Read back as the field is left.
    h.key(KeyCode::Tab);
    assert_eq!(draft(&h), ("name <> 'x'".into(), "name DESC".into()));
    // The fields close, then the statement.
    h.keys("Q");
    assert!(h.app.filter_dialog_sql_fields().is_none());
    h.keys("Q");
    let sql = format!(r#"{ALL} WHERE (name <> 'x') ORDER BY "name" DESC, "id" ASC"#);
    let screen = h.screen(w, hh);
    assert!(screen.contains(&sql), "{screen}");
    let term = h.draw(w, hh);
    let buf = term.backend().buffer();
    let y = screen.lines().position(|l| l.contains(&sql)).unwrap() as u16;
    let row = row_text(buf, y);
    let x = datarig_tui::text::width(&row[..row.find(r#""id" ASC"#).unwrap()]) as u16;
    let (tie, key) = (&buf[(x, y)], &buf[(x - 8, y)]);
    assert_ne!(tie.fg, key.fg, "the appended key is dimmed");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![sql]]);
}

/// An order that does not read keeps the section open: said, underlined where it is wrong, the
/// keys in its field, the order not read back and nothing sent; fixed, it reads back.
#[test]
fn an_order_refused_keeps_the_sql_open() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("id > 1");
    h.key(KeyCode::Down);
    h.type_text("name, nope DESC");
    h.key(KeyCode::Esc);
    if h.popup().is_some() {
        h.key(KeyCode::Esc);
    }
    assert!(h.app.filter_dialog_sql_fields().is_some(), "still open");
    let screen = h.screen(120, 34);
    assert!(screen.contains("Order refused: the table has no column nope"), "{screen}");
    assert_eq!(underlined(&mut h, 120, 34, "name, nope DESC"), "nope");
    assert_eq!(draft(&h), ("id > 1".into(), String::new()), "the WHERE field was read back as it was left");
    h.key(KeyCode::Enter);
    assert!(runs(&mut h).is_empty());
    assert!(dialog_open(&h));
    clear_field(&mut h);
    h.type_text("name DESC");
    h.key(KeyCode::Esc);
    assert!(h.app.filter_dialog_sql_fields().is_none());
    assert_eq!(draft(&h), ("id > 1".into(), "name DESC".into()));
}

/// A refusal of the filter applied from the section underlines its part in the `WHERE` field.
#[test]
fn a_refused_where_is_underlined_in_its_field() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("id > 1 FOR UPDATE");
    h.key(KeyCode::Enter);
    assert!(runs(&mut h).is_empty());
    assert!(dialog_open(&h) && h.app.filter_dialog_sql_fields().is_some());
    let screen = h.screen(120, 34);
    assert!(screen.contains("row locks"), "{screen}");
    let field = screen
        .lines()
        .find(|l| l.contains("WHERE ") && l.contains("FOR UPDATE"))
        .unwrap_or_else(|| panic!("{screen}"))
        .to_string();
    assert!(underlined(&mut h, 120, 34, &field).contains("FOR UPDATE"), "{field}");
}

/// `Ctrl+Z` in a field typed in takes the typing back first; then the draft's steps.
#[test]
fn undo_in_a_field_takes_its_typing_back_first() {
    let mut h = users();
    applied(&mut h, "id > 1");
    h.keys("f");
    to_fields(&mut h);
    h.type_text(" AND name = 'x'");
    h.key_mod(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(fields(&h).0, "id > 1");
    h.type_text(" AND name = 'y'");
    h.key(KeyCode::Down);
    assert_eq!(draft(&h).0, "id > 1 AND name = 'y'");
    h.key_mod(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(draft(&h).0, "id > 1");
    assert_eq!(fields(&h).0, "id > 1", "the field follows the draft");
}

/// `Open in editor`: the draft's statement (with its limit) in a new console, checked as
/// `Space r v` checks it; nothing runs, the dialog closes and the tab keeps what is applied.
#[test]
fn open_in_editor_opens_the_checked_draft_in_a_console() {
    let mut h = users();
    keys_came(&mut h, "local-pg", &["id"]);
    applied(&mut h, "id > 0");
    h.keys("f");
    to_fields(&mut h);
    clear_field(&mut h);
    h.type_text("name <> 'x'");
    h.key(KeyCode::Down);
    h.type_text("name");
    h.key(KeyCode::Down);
    assert!(h.screen(120, 34).contains("Open in editor"));
    let tabs = h.app.tabs.len();
    h.key(KeyCode::Char(' '));
    assert!(!dialog_open(&h));
    assert_eq!(h.app.tabs.len(), tabs + 1);
    assert!(!h.app.tab().is_table());
    assert_eq!(h.app.tab().editor.text(), format!(r#"{ALL} WHERE (name <> 'x') ORDER BY "name" ASC, "id" ASC"#));
    assert!(runs(&mut h).is_empty(), "opened, not run");
}

/// What a run refuses, `Open in editor` refuses: said in the dialog, which stays open; a
/// function to confirm is asked about above it, and `y` opens the draft's statement (not the
/// one of the rows held).
#[test]
fn open_in_editor_refuses_and_asks_as_a_run_does() {
    let mut h = users_read_only();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("lower2(name) = 'a'");
    h.key(KeyCode::Down);
    h.key(KeyCode::Down);
    let tabs = h.app.tabs.len();
    h.key(KeyCode::Char(' '));
    assert_eq!(h.app.tabs.len(), tabs, "nothing opened");
    assert!(dialog_open(&h));
    let screen = h.screen(120, 34);
    assert!(screen.contains("Filter refused: lower2"), "{screen}");
    let mut h = users();
    applied(&mut h, "id > 0");
    h.keys("f");
    to_fields(&mut h);
    clear_field(&mut h);
    h.type_text("lower2(name) = 'a'");
    h.key(KeyCode::Down);
    h.key(KeyCode::Down);
    h.key(KeyCode::Char(' '));
    assert!(matches!(h.app.overlays.top(), Some(o) if o.kind() == OverlayKind::Confirm), "the function is asked about");
    assert!(matches!(h.app.overlays.confirm().map(|c| c.action), Some(ConfirmAction::FilterCalls(_))));
    h.keys("y");
    assert!(!dialog_open(&h));
    assert_eq!(h.app.tab().editor.text(), format!("{ALL} WHERE (lower2(name) = 'a')"));
    assert!(runs(&mut h).is_empty());
}

/// On a read-only profile `Enter` with a call the app cannot check refuses the draft without
/// asking: nothing is sent, the dialog stays with the reason, and the draft fixed is sent.
#[test]
fn a_read_only_profile_refuses_an_unknown_call_and_keeps_the_dialog() {
    let mut h = users_read_only();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("lower2(name) = 'a'");
    h.key(KeyCode::Enter);
    assert!(runs(&mut h).is_empty(), "nothing sent");
    assert!(dialog_open(&h));
    assert!(!matches!(h.app.overlays.top(), Some(o) if o.kind() == OverlayKind::Confirm), "not asked");
    let screen = h.screen(120, 34);
    assert!(screen.contains("Filter refused: lower2"), "{screen}");
    assert_eq!(draft(&h).0, "lower2(name) = 'a'");
    clear_field(&mut h);
    h.type_text("name = 'a'");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE (name = 'a')")]]);
    assert!(!dialog_open(&h));
}

#[test]
fn the_sql_screens() {
    let mut h = users();
    keys_came(&mut h, "local-pg", &["id"]);
    applied(&mut h, "id > 1 AND (name = 'a' OR name = 'b')");
    h.command("orderby name desc");
    runs(&mut h);
    answer(&mut h);
    h.keys("f");
    h.keys("Q");
    assert_screen!("filter_sql_open_en_80x24", Lang::En, h.draw(80, 24));
    assert_screen!("filter_sql_open_en_120x34", Lang::En, h.draw(120, 34));
    h.keys("Q");
    assert_screen!("filter_sql_fields_en_80x24", Lang::En, h.draw(80, 24));
    assert_screen!("filter_sql_fields_en_120x34", Lang::En, h.draw(120, 34));
    h.key(KeyCode::End);
    h.type_text(" AND id < 1000 AND name IS NOT NULL AND name <> 'a long text to wrap the field'");
    h.key(KeyCode::Down);
    h.type_text(", nope");
    h.key(KeyCode::Esc);
    if h.popup().is_some() {
        h.key(KeyCode::Esc);
    }
    assert_screen!("filter_sql_refused_en_80x24", Lang::En, h.draw(80, 24));
    assert_screen!("filter_sql_refused_en_120x34", Lang::En, h.draw(120, 34));
}

#[test]
fn the_where_field_completes_the_tables_columns() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    // Asked for with nothing typed: the table's columns.
    ctrl_space(&mut h);
    let p = h.popup().expect("a popup");
    assert_eq!(p.owner, PopupOwner::Dialog(Field::Where));
    assert_eq!(labels(&h)[..3], ["id", "email", "name"]);
    h.key(KeyCode::Esc);
    assert!(h.popup().is_none());
    assert!(h.app.filter_dialog_sql_fields().is_some(), "Esc closes the popup, the section stays");
    assert_eq!(h.app.key_context(), Ctx::FilterDialogText);
    // Typed: after the completion delay, as in the editor.
    h.type_text("id > 1 AND na");
    assert!(h.popup().is_none(), "not at once");
    h.settle();
    assert_eq!(labels(&h)[0], "name");
    assert_eq!(h.popup().unwrap().items[0].kind, Kind::Column);
    // A list that opened by itself does not take Tab: it moves on (the field read back).
    h.key(KeyCode::Tab);
    assert!(h.popup().is_none());
    assert_eq!(draft(&h).0, "id > 1 AND na");
    h.key(KeyCode::BackTab);
    // Asked for, Tab takes the label (it does not apply), the cursor after it.
    ctrl_space(&mut h);
    assert_eq!(labels(&h)[0], "name");
    h.key(KeyCode::Tab);
    assert_eq!(fields(&h).0, "id > 1 AND name");
    assert!(runs(&mut h).is_empty());
    // Keywords of the engine too.
    h.type_text(" IS NO");
    ctrl_space(&mut h);
    assert!(labels(&h).iter().any(|l| l == "NOT"), "{:?}", labels(&h));
    h.key(KeyCode::Tab);
    assert_eq!(fields(&h).0, "id > 1 AND name IS NOT");
    // Moving the cursor closes it; applying runs the text.
    ctrl_space(&mut h);
    h.key(KeyCode::Left);
    assert!(h.popup().is_none());
    h.key(KeyCode::End);
    h.type_text(" NULL");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE (id > 1 AND name IS NOT NULL)")]]);
}

#[test]
fn the_order_field_completes_columns_then_directions() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.key(KeyCode::Down);
    h.type_text("na");
    ctrl_space(&mut h);
    assert_eq!(labels(&h), ["name"]);
    assert_eq!(h.popup().unwrap().owner, PopupOwner::Dialog(Field::Order));
    h.key(KeyCode::Tab);
    h.type_text(" ");
    ctrl_space(&mut h);
    assert_eq!(labels(&h), ["ASC", "DESC", "NULLS FIRST", "NULLS LAST"]);
    h.type_text("d");
    assert_eq!(labels(&h), ["DESC"], "an open popup follows the typing");
    h.key(KeyCode::Tab);
    h.type_text(", ");
    ctrl_space(&mut h);
    assert_eq!(labels(&h)[0], "id", "after a comma: the columns again");
    h.key(KeyCode::Esc);
    assert_eq!(fields(&h).1, "name DESC, ");
    // `↑` without a popup goes to the WHERE field: the popup belongs to its field only.
    h.key(KeyCode::Backspace);
    h.key(KeyCode::Backspace);
    h.key(KeyCode::Up);
    assert!(h.popup().is_none());
    assert_eq!(draft(&h).1, "name DESC");
}

/// A name typed in the order and not completed runs as typed, though a list that opened by itself
/// offers it in another case too: of two columns that differ only in case, the one typed is
/// sorted by, and the field keeps its text.
#[test]
fn a_name_typed_in_the_order_is_not_changed_by_what_is_offered() {
    for (typed, column) in [("\"off\"", "\"off\""), ("\"Off\"", "\"Off\""), ("off", "\"off\""), ("OFF", "\"off\"")] {
        let mut h = Harness::connected_with(&test_db_config(), Lang::En);
        open_table(&mut h, "users");
        let (id, index) = (h.app.tab().exec.query_id, h.app.tabs.active_index());
        let columns = ["id", "Off", "off"].map(|c| meta(c, "text", false, false)).to_vec();
        let rows = vec![vec![Some("1".into()), Some("a".into()), Some("b".into())]];
        let elapsed = Duration::from_millis(2);
        h.tab_db(index, DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed });
        h.sent();
        h.key(KeyCode::Tab);
        h.keys("f");
        to_fields(&mut h);
        h.key(KeyCode::Down);
        let mut offered = Vec::new();
        for c in typed.chars() {
            h.type_text(&c.to_string());
            // Past the delay after which the list opens by itself.
            h.advance(Duration::from_millis(500));
            offered.extend(labels(&h));
        }
        assert!(offered.iter().any(|l| l == "\"Off\""), "{typed}: both are offered on the way: {offered:?}");
        assert!(offered.iter().any(|l| l.trim_matches('"') == "off"), "{typed}: {offered:?}");
        assert_eq!(fields(&h).1, typed, "the field keeps what is typed");
        h.key(KeyCode::Enter);
        let runs = runs(&mut h);
        assert_eq!(runs.len(), 1, "{typed}: it runs: {}", h.screen(120, 34));
        assert!(runs[0][0].contains(&format!("ORDER BY {column} ASC")), "{typed}: {runs:?}");
    }
}

#[test]
fn a_late_values_answer_for_a_literal_the_cursor_left_is_dropped() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Catalog(Ok(values_catalog())));
    open_table(&mut h, "orders");
    answer(&mut h);
    h.sent();
    h.key(KeyCode::Tab);
    let structure = |values: &str| {
        let mut st = orders_structure();
        st.checks[0].expression = format!("status = ANY (ARRAY[{values}])");
        DbEvent::Structure { schema: "shop".into(), table: "orders".into(), result: Ok(Box::new(st)) }
    };
    // In a literal compared with an enumerated column: its values, and its checks asked for.
    h.keys("f");
    to_fields(&mut h);
    h.type_text("status = 're");
    ctrl_space(&mut h);
    assert!(h.popup().is_none(), "no value of the type starts with it");
    assert_eq!(structure_asks(&mut h), 1);
    // The cursor leaves the literal before the answer: it shows nothing.
    h.key(KeyCode::Home);
    h.db(structure("'refunded'::text"));
    assert!(h.popup().is_none(), "a late answer for a literal the cursor left");
    // Still in it when the answer comes: the check's value shows.
    h.key(KeyCode::End);
    h.type_text("x");
    h.key(KeyCode::Backspace);
    h.key(KeyCode::Backspace);
    // A catalog read again forgets the checks: asked again.
    h.db(DbEvent::Catalog(Ok(values_catalog())));
    ctrl_space(&mut h);
    assert_eq!(structure_asks(&mut h), 1);
    h.db(structure("'refunded'::text, 'returned'::text"));
    assert_eq!(labels(&h), ["refunded", "returned"]);
    h.key(KeyCode::Tab);
    assert_eq!(fields(&h).0, "status = 'refunded'");
}

#[test]
fn completion_in_the_where_field_screen() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("id > 1 AND n");
    ctrl_space(&mut h);
    assert_eq!(labels(&h)[..1], ["name"]);
    assert_screen!("filter_sql_completion_en_80x24", Lang::En, h.draw(80, 24));
    assert_screen!("filter_sql_completion_en_120x34", Lang::En, h.draw(120, 34));
}

/// In a field `Enter` applies what is typed while a popup opened by itself shows; it takes the
/// popup's entry only once the user turned to it (moved its selection, or asked for it).
#[test]
fn enter_applies_unless_the_popup_was_turned_to() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("name");
    h.settle();
    assert!(h.popup().is_some(), "opened by itself");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE (name)")]]);
    assert!(h.popup().is_none());
    answer(&mut h);
    // Moved through: Enter takes the entry selected.
    h.keys("f");
    to_fields(&mut h);
    clear_field(&mut h);
    h.type_text("na");
    h.settle();
    assert_eq!(labels(&h)[0], "name");
    h.key(KeyCode::Down);
    h.key(KeyCode::Up);
    h.key(KeyCode::Enter);
    assert_eq!(fields(&h).0, "name");
    assert!(runs(&mut h).is_empty());
    // Asked for: Enter takes it, also once more is typed.
    clear_field(&mut h);
    h.type_text("n");
    ctrl_space(&mut h);
    h.type_text("a");
    assert_eq!(labels(&h)[0], "name");
    h.key(KeyCode::Enter);
    assert_eq!(fields(&h).0, "name");
    assert!(runs(&mut h).is_empty());
    // The order too.
    h.type_text(" IS NOT NULL");
    h.key(KeyCode::Down);
    h.type_text("name");
    h.settle();
    assert!(h.popup().is_some());
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!(r#"{ALL} WHERE (name IS NOT NULL) ORDER BY "name" ASC"#)]]);
}

/// The `WHERE` field offers the words of a condition, not those of a statement.
#[test]
fn the_where_field_offers_only_condition_keywords() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.type_text("id > 1 a");
    ctrl_space(&mut h);
    let l = labels(&h);
    assert!(l.iter().any(|l| l == "and"), "{l:?}");
    assert!(!l.iter().any(|l| l == "alter" || l == "analyze"), "{l:?}");
    h.key(KeyCode::Esc);
    clear_field(&mut h);
    h.type_text("id IS NOT NULL ES");
    ctrl_space(&mut h);
    assert!(labels(&h).iter().any(|l| l == "ESCAPE"), "{:?}", labels(&h));
    h.key(KeyCode::Esc);
    clear_field(&mut h);
    h.type_text("name = 'al");
    ctrl_space(&mut h);
    assert!(!labels(&h).iter().any(|l| l.eq_ignore_ascii_case("alter")), "{:?}", labels(&h));
}

/// A paste into a field is one line, the field holding at most its cap.
#[test]
fn a_paste_into_a_field_is_one_line_and_has_a_cap() {
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    h.event(ratatui::crossterm::event::Event::Paste("id > 1\nAND\r\nname = 'x'".into()));
    assert_eq!(fields(&h).0, "id > 1 AND  name = 'x'");
    h.event(ratatui::crossterm::event::Event::Paste("x".repeat(20_000)));
    assert!(h.screen(120, 34).contains("Pasted text cut"), "{}", h.screen(120, 34));
}

/// A limit refused is said, and the part of the `Limit` field that is not a number of rows is
/// underlined (not the blanks around it).
#[test]
fn a_refused_limit_is_underlined_where_it_is() {
    let mut h = users();
    h.keys("f");
    h.key(KeyCode::Tab);
    h.key(KeyCode::Tab);
    h.type_text(" ten ");
    h.key(KeyCode::Enter);
    assert!(runs(&mut h).is_empty());
    assert!(h.screen(120, 34).contains("Limit refused"), "{}", h.screen(120, 34));
    assert_eq!(underlined(&mut h, 120, 34, "Limit "), "ten");
}

/// The `Where` row of the dialog's footer, as drawn at 120 x 34.
fn where_row(h: &mut Harness) -> String {
    let screen = h.screen(120, 34);
    screen.lines().find(|l| l.contains("Where ")).unwrap_or_else(|| panic!("{screen}")).to_string()
}

/// `Q` cycles the SQL view in the right pane: the statement, the fields, none. The statement is
/// read only (what is typed changes nothing); the chips are hidden, and out of reach of the keys,
/// while either view is open; the fields typed in read back once as they are left (an order
/// refused keeps them), and the view then closes without reading them again.
#[test]
fn q_cycles_the_statement_the_fields_and_none() {
    let mut h = users();
    keys_came(&mut h, "local-pg", &["id"]);
    applied(&mut h, "id > 1");
    h.keys("f");
    assert!(where_row(&mut h).contains("id > 1 \u{00d7}"), "the chip");
    // The statement.
    h.keys("Q");
    let screen = h.screen(120, 34);
    assert!(screen.contains("the statement as it is sent"), "{screen}");
    assert!(screen.contains(&format!("{ALL} WHERE (id > 1)")), "{screen}");
    assert!(!screen.contains("+ add condition"), "the pane holds the SQL: {screen}");
    assert!(!where_row(&mut h).contains("id > 1"), "no chips: {}", where_row(&mut h));
    assert_eq!(h.app.key_context(), Ctx::FilterDialog, "no field to type in");
    assert!(h.app.filter_dialog_sql_fields().is_none());
    h.type_text("zz");
    assert_eq!(draft(&h), ("id > 1".into(), String::new()), "typing changes nothing");
    // Every part `Tab` reaches, `Delete` there: a chip would go, none does.
    for _ in 0..8 {
        h.key(KeyCode::Tab);
        h.key(KeyCode::Delete);
        assert_eq!(draft(&h).0, "id > 1", "no chip reached: {}", h.screen(120, 34));
    }
    // The fields, dirty and refused: an order of no column.
    h.keys("Q");
    assert_eq!(fields(&h), ("id > 1".into(), String::new()));
    h.key(KeyCode::End);
    h.type_text(" AND name = 'x'");
    h.key(KeyCode::Down);
    h.type_text("nope");
    h.key(KeyCode::BackTab);
    assert!(h.screen(120, 34).contains("Order refused"), "{}", h.screen(120, 34));
    assert_eq!(h.app.key_context(), Ctx::FilterDialogText, "the keys stay in the field refused");
    assert_eq!(draft(&h), ("id > 1 AND name = 'x'".into(), String::new()), "the WHERE field was read back");
    assert!(!where_row(&mut h).contains("name = 'x'"), "still no chips");
    // Fixed, left: read back; `Q` then closes without reading again (one step of undo each).
    clear_field(&mut h);
    h.type_text("name DESC");
    h.key(KeyCode::BackTab);
    assert_eq!(h.app.key_context(), Ctx::FilterDialog);
    assert_eq!(draft(&h), ("id > 1 AND name = 'x'".into(), "name DESC".into()));
    assert!(h.app.filter_dialog_sql_fields().is_some(), "the fields stay shown");
    h.keys("Q");
    assert!(h.app.filter_dialog_sql_fields().is_none());
    assert!(!h.screen(120, 34).contains("the texts sent"), "closed");
    assert!(where_row(&mut h).contains("name = 'x' \u{00d7}"), "the chips again: {}", where_row(&mut h));
    assert!(h.screen(120, 34).contains("+ add condition"), "the column's lines again");
    h.keys("u");
    assert_eq!(draft(&h), ("id > 1 AND name = 'x'".into(), String::new()));
    h.keys("u");
    assert_eq!(draft(&h), ("id > 1".into(), String::new()));
    // A click where a chip was drawn, with the statement shown, does nothing.
    h.keys("Q");
    let screen = h.screen(120, 34);
    let y = screen.lines().position(|l| l.contains("Where ")).unwrap() as u16;
    h.advance(Duration::from_millis(500));
    for x in 10..60 {
        h.mouse(ratatui::crossterm::event::MouseEventKind::Down(ratatui::crossterm::event::MouseButton::Left), x, y);
        h.mouse(ratatui::crossterm::event::MouseEventKind::Up(ratatui::crossterm::event::MouseButton::Left), x, y);
    }
    assert_eq!(draft(&h).0, "id > 1");
    h.key(KeyCode::Enter);
    assert_eq!(runs(&mut h), vec![vec![format!("{ALL} WHERE (id > 1)")]]);
}

/// `Open in editor` is under the statement too, reached by `Tab`.
#[test]
fn open_in_editor_from_the_statement() {
    let mut h = users();
    applied(&mut h, "id > 0");
    h.keys("f");
    h.keys("Q");
    // From the column list to the right pane: the button.
    let at_button = |h: &mut Harness| h.screen(120, 34).contains("Space open in a new console");
    for _ in 0..6 {
        if at_button(&mut h) {
            break;
        }
        h.key(KeyCode::Tab);
    }
    assert!(at_button(&mut h), "{}", h.screen(120, 34));
    h.key(KeyCode::Char(' '));
    assert!(!dialog_open(&h));
    assert_eq!(h.app.tab().editor.text(), format!("{ALL} WHERE (id > 0)"));
    assert!(runs(&mut h).is_empty());
}

/// The completion popup of a SQL view field stays inside the centred dialog: on a screen a
/// little larger than the smallest the dialog has a margin, and a popup placed as if the dialog
/// began at the screen's corner would cover the tab line or the screen's left edge. Every
/// cell outside the dialog is the same with the popup open and after `Esc` closed it.
#[test]
fn the_fields_completion_stays_inside_the_centred_dialog() {
    let (w, hh) = (86, 26);
    let mut h = users();
    h.keys("f");
    to_fields(&mut h);
    let mut shown = 0;
    for n in (1..=48).step_by(3) {
        clear_field(&mut h);
        h.type_text(&"id > 1 AND ".repeat(n));
        ctrl_space(&mut h);
        if h.popup().is_none() {
            continue;
        }
        shown += 1;
        let with = h.draw(w, hh).backend().buffer().clone();
        h.key(KeyCode::Esc);
        assert!(h.popup().is_none(), "Esc closes the popup first");
        let without = h.draw(w, hh).backend().buffer().clone();
        // The dialog at 86x26: 80x24 (its smallest size), centred.
        let (x0, y0, x1, y1) = (3, 1, 82, 24);
        assert_eq!(without[(x0, y0)].symbol(), "\u{256d}", "the dialog's corner");
        assert_eq!(without[(x1, y1)].symbol(), "\u{256f}", "the dialog's other corner");
        for y in 0..hh {
            for x in 0..w {
                if (x0..=x1).contains(&x) && (y0..=y1).contains(&y) {
                    continue;
                }
                assert_eq!(
                    with[(x, y)].symbol(),
                    without[(x, y)].symbol(),
                    "{n} terms: the popup drew outside the dialog at ({x}, {y})"
                );
            }
        }
    }
    assert!(shown > 0, "no popup was shown");
}

/// A very wide screen draws the dialog: 92% of more than 712 cells, or 34% of its inner
/// width past 1927 cells, does not fit 16 bits.
#[test]
fn a_very_wide_screen_draws_the_dialog() {
    let mut h = users();
    h.keys("f");
    assert!(dialog_open(&h));
    let screen = h.screen(2100, 40);
    assert!(screen.contains("Filter and sort"), "{screen}");
}
