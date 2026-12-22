//! The columns of a result moved on screen: `<` and `>` a step, `g <` and `g >` to an end,
//! `Space r R` back to the query's order. A view only: nothing runs, and every edit, copy and
//! paste goes to the columns as they are on screen, by the column they are of the result.

use crate::common;

use common::*;
use datarig_core::driver::keys::OrderKeys;
use datarig_core::driver::{ColumnMeta, DbCommand, DbEvent, ValueKind};
use datarig_core::edit::Value;
use datarig_i18n::{Label, Lang};
use datarig_tui::app::overlay::{ARM_DELAY, OverlayKind};
use datarig_tui::app::{Focus, Results};
use datarig_tui::keymap::Ctx;
use datarig_tui::widgets::grid::{ColMove, ColOrder, GridState, Shape};
use ratatui::crossterm::event::{Event, KeyCode, MouseButton, MouseEventKind};
use std::time::Duration;

const ID: usize = 0;
const EMAIL: usize = 1;
const NAME: usize = 2;
const NICK: usize = 3;

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

fn columns() -> Vec<ColumnMeta> {
    vec![
        meta_from("id", "int8", true, USERS, 1),
        meta_from("email", "text", false, USERS, 2),
        meta_from("name", "text", false, USERS, 3),
        meta_from("nickname", "text", false, USERS, 4),
    ]
}

fn rows() -> Vec<Vec<Option<String>>> {
    vec![
        vec![s("1"), s("a@x"), s("Ann"), s("ann")],
        vec![s("2"), s("b@x"), s("Bob"), None],
        vec![s("3"), s("c@x"), s("Cy"), s("cy")],
    ]
}

/// Answer the active tab's run with the rows.
fn page(h: &mut Harness, columns: Vec<ColumnMeta>, rows: Vec<Vec<Option<String>>>) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
}

/// The table tab of `shop.users`, its rows read, the grid focused, nothing sent since.
fn table() -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((vec!["users".into()], Vec::new()).into()) });
    h.goto("users");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    keys_came_with(&mut h, "local-pg", OrderKeys { primary_key: vec!["id".into()], ..Default::default() });
    page(&mut h, columns(), rows());
    h.sent();
    h.key(KeyCode::Tab);
    assert_eq!(h.app.key_context(), Ctx::Grid);
    h
}

/// The structure of `shop.users` answered (`name`, NOT NULL, has a default: new rows can be
/// added).
fn structure_came(h: &mut Harness) {
    let name = h.app.profiles[0].name.clone();
    let mut st = users_structure();
    st.columns[2].default = Some("''::text".into());
    h.meta_db(&name, DbEvent::Structure { schema: "shop".into(), table: "users".into(), result: Ok(Box::new(st)) });
}

/// [`table`], resolved for edits.
fn editable() -> Harness {
    let mut h = table();
    at(&mut h, 0, EMAIL);
    h.keys("e");
    structure_came(&mut h);
    assert_eq!(h.app.key_context(), Ctx::CellEdit);
    h.key(KeyCode::Esc);
    h.app.transient = None;
    h.sent();
    at(&mut h, 0, ID);
    h
}

/// A console's result of `columns` and `rows`, the grid focused, nothing sent since.
fn console(columns: Vec<ColumnMeta>, rows: Vec<Vec<Option<String>>>) -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_keys())));
    h.app.run(vec!["SELECT * FROM shop.users".into()]);
    page(&mut h, columns, rows);
    h.app.focus = Focus::Results;
    h.sent();
    h
}

fn grid(h: &Harness) -> &GridState {
    &h.app.tab().grid
}

fn at(h: &mut Harness, row: usize, col: usize) {
    let g = &mut h.app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (row, col, None);
}

/// The columns as the grid shows them.
fn order(h: &Harness) -> Vec<usize> {
    grid(h).shown_cols(4)
}

/// `name` in front of `email`: id, name, email, nickname, moved by its key.
fn name_first(h: &mut Harness) {
    at(h, 0, NAME);
    h.keys("<");
    assert_eq!(order(h), [ID, NAME, EMAIL, NICK]);
    assert!(h.sent().is_empty(), "a view only: nothing runs");
}

fn pending(h: &Harness, r: usize, c: usize) -> Option<Value> {
    match &h.app.tab().results {
        Results::Rows(rs) => rs.edit.batch.value(r, c).cloned(),
        _ => None,
    }
}

/// The cells of the new rows, in order.
fn drafts(h: &Harness) -> Vec<Vec<Value>> {
    match &h.app.tab().results {
        Results::Rows(rs) => rs.edit.batch.drafts().iter().map(|d| d.cells.clone()).collect(),
        _ => Vec::new(),
    }
}

/// How many changes are pending.
fn changes(h: &Harness) -> usize {
    match &h.app.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    }
}

fn text(v: &str) -> Value {
    Value::Text(v.to_string())
}

fn flashed(h: &Harness) -> String {
    h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default()
}

/// Type `v` into the cursor's cell.
fn type_cell(h: &mut Harness, v: &str) {
    h.keys("e");
    clear_cell(h);
    h.type_text(v);
    h.key(KeyCode::Enter);
}

fn clear_cell(h: &mut Harness) {
    let n = h.app.tab().cell_edit.as_ref().map_or(0, |e| e.input.text().chars().count());
    for _ in 0..n {
        h.key(KeyCode::Backspace);
    }
}

/// The header line of the grid as drawn.
fn header(h: &mut Harness) -> String {
    let screen = h.screen(160, 40);
    let line = screen.lines().find(|l| l.contains("email") && l.contains("nickname")).unwrap_or_default();
    line.to_string()
}

/// The keys: the cursor stays on its column, the header follows, nothing is sent; the query's
/// order comes back, and asked for again it says it is there.
#[test]
fn the_keys_move_the_cursors_column_and_nothing_runs() {
    let mut h = table();
    at(&mut h, 1, EMAIL);
    h.keys(">");
    assert_eq!((order(&h), grid(&h).col, grid(&h).row), (vec![ID, NAME, EMAIL, NICK], EMAIL, 1));
    let line = header(&mut h);
    let x = |name: &str| line.find(name).unwrap_or_else(|| panic!("{name}: {line}"));
    assert!(x("id") < x(" name") && x(" name") < x("email") && x("email") < x("nickname"), "{line}");
    h.keys("g>");
    assert_eq!(order(&h), [ID, NAME, NICK, EMAIL]);
    h.keys(">");
    assert_eq!(order(&h), [ID, NAME, NICK, EMAIL], "at the end");
    h.keys("g<");
    assert_eq!(order(&h), [EMAIL, ID, NAME, NICK]);
    h.keys("l");
    assert_eq!(grid(&h).col, ID, "l goes to the next one on screen");
    h.keys("$");
    assert_eq!(grid(&h).col, NICK);
    h.keys("0");
    assert_eq!(grid(&h).col, EMAIL);
    // From the leader too, and back.
    h.keys(" r>");
    assert_eq!(order(&h), [ID, EMAIL, NAME, NICK]);
    h.keys(" r<");
    assert_eq!(order(&h), [EMAIL, ID, NAME, NICK]);
    h.keys(" rR");
    assert!(grid(&h).order().is_query());
    assert_eq!((grid(&h).col, flashed(&h)), (EMAIL, String::new()));
    h.keys(" rR");
    assert_eq!(flashed(&h), Label::ResultsQueryOrder.text(Lang::En));
    assert!(h.sent().is_empty(), "nothing ran");
}

/// Copies are of the grid as it is on screen: a range, a row, every row, every cell selected.
#[test]
fn a_copy_is_in_the_order_shown() {
    let mut h = table();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    name_first(&mut h);
    // Between two columns on screen: the ones there, not the ones between them in the query.
    at(&mut h, 0, NAME);
    h.keys("vjly");
    assert_eq!(clip.last().as_deref(), Some("name\temail\nAnn\ta@x\nBob\tb@x"));
    at(&mut h, 0, ID);
    h.keys("vly");
    assert_eq!(clip.last().as_deref(), Some("1\tAnn"), "email is not between them on screen");
    at(&mut h, 2, NICK);
    h.keys("Y");
    assert_eq!(clip.last().as_deref(), Some("3\tCy\tc@x\tcy"));
    h.command("copy csv all");
    assert_eq!(
        clip.last().as_deref(),
        Some("id,name,email,nickname\n1,Ann,a@x,ann\n2,Bob,b@x,\n3,Cy,c@x,cy"),
        "every row"
    );
    h.key(KeyCode::Char('a'));
    h.ctrl('a');
    h.keys("y");
    let all = clip.last().unwrap_or_default();
    assert!(all.starts_with("id\tname\temail\tnickname\n1\tAnn\ta@x\tann"), "{all}");
}

/// A copy as SQL names its columns as they stand on screen, the hidden key it needs in its place.
#[test]
fn a_copy_as_sql_names_the_columns_in_the_order_shown() {
    let mut h = editable();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    name_first(&mut h);
    at(&mut h, 0, ID);
    h.keys("g>C");
    h.command("set copy_format=insert");
    at(&mut h, 0, NAME);
    h.keys("vly");
    let sql = clip.last().unwrap_or_default();
    assert!(sql.contains(r#"("name", "email", "id") VALUES ('Ann', 'a@x', 1)"#), "{sql}");
}

/// The columns selected whole move together and stay selected, and are copied as they stand.
#[test]
fn columns_selected_whole_move_together() {
    let mut h = table();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.app.tab_mut().grid.select_whole(Shape::Cols, (0, EMAIL), false);
    h.app.tab_mut().grid.go_to(0, NAME);
    h.keys("g<");
    assert_eq!(order(&h), [EMAIL, NAME, ID, NICK]);
    assert_eq!(selected(grid(&h), 3, 4), Some((0..3, vec![EMAIL, NAME])));
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("email\tname\na@x\tAnn\nb@x\tBob\nc@x\tCy"));
}

/// The cell under the cursor is the one an edit changes, before and after a move; the changes
/// follow their columns, undo and redo them there.
#[test]
fn an_edit_goes_to_the_column_under_the_cursor() {
    let mut h = editable();
    at(&mut h, 0, EMAIL);
    type_cell(&mut h, "new@x");
    assert_eq!(pending(&h, 0, EMAIL), Some(text("new@x")));
    name_first(&mut h);
    assert_eq!(pending(&h, 0, EMAIL), Some(text("new@x")), "the change is of its column");
    // On screen the changed value is under its own header.
    h.draw(160, 40);
    let g = grid(&h).clone();
    let rect = g.cell_rect(0, EMAIL, 3).unwrap();
    let line = h.screen(160, 40).lines().nth(rect.y as usize).unwrap_or_default().to_string();
    let shown: String = line.chars().skip(rect.x as usize).take(rect.width as usize).collect();
    assert_eq!(shown.trim(), "new@x", "{line}");
    // The second column on screen is `name` now.
    at(&mut h, 1, ID);
    h.keys("l");
    type_cell(&mut h, "Zed");
    assert_eq!((pending(&h, 1, NAME), pending(&h, 1, EMAIL)), (Some(text("Zed")), None));
    h.keys("u");
    assert_eq!((pending(&h, 1, NAME), pending(&h, 0, EMAIL)), (None, Some(text("new@x"))));
    h.keys("g>u");
    assert_eq!(changes(&h), 0);
    h.ctrl('r');
    h.ctrl('r');
    assert_eq!((pending(&h, 0, EMAIL), pending(&h, 1, NAME)), (Some(text("new@x")), Some(text("Zed"))));
    // Dropped again only in the columns selected on screen.
    assert_eq!(order(&h), [ID, EMAIL, NICK, NAME]);
    at(&mut h, 0, NICK);
    h.keys("vjl dr");
    assert_eq!((pending(&h, 0, EMAIL), pending(&h, 1, NAME)), (Some(text("new@x")), None));
}

/// The cell editor open while its column moves (no key does that; the grid's order may change
/// under it): it is drawn on its column, and what it holds goes there.
#[test]
fn an_open_cell_editor_keeps_its_column() {
    let mut h = editable();
    at(&mut h, 1, EMAIL);
    h.keys("e");
    clear_cell(&mut h);
    h.type_text("typed@x");
    assert!(h.app.tab_mut().grid.move_cols(ColMove::Last, 4));
    h.draw(160, 40);
    let rect = grid(&h).cell_rect(1, EMAIL, 3).unwrap();
    let line = h.screen(160, 40).lines().nth(rect.y as usize).unwrap_or_default().to_string();
    let shown: String = line.chars().skip(rect.x as usize).take(rect.width as usize).collect();
    assert!(shown.contains("typed@x"), "{line}");
    h.key(KeyCode::Enter);
    assert_eq!(pending(&h, 1, EMAIL), Some(text("typed@x")));
    assert_eq!(changes(&h), 1, "nothing else changed");
}

/// What an Apply sends does not know of the order: the same steps for the same changes.
#[test]
fn an_apply_sends_the_same_statements_in_any_order() {
    let steps = |moved: bool| {
        let mut h = editable();
        if moved {
            h.app.tab_mut().grid.set_order(ColOrder::new(vec![NICK, NAME, ID, EMAIL]).unwrap());
        }
        for (row, col, v) in [(0, EMAIL, "e@x"), (0, NICK, "nn"), (2, NAME, "Cyd")] {
            at(&mut h, row, col);
            type_cell(&mut h, v);
        }
        at(&mut h, 1, ID);
        h.keys("D");
        at(&mut h, 2, NAME);
        h.keys("O");
        h.app.transient = None;
        h.sent();
        h.keys(" da");
        if h.app.ask.is_some() || h.app.overlays.top().is_some() {
            h.key(KeyCode::Char('y'));
        }
        let sent: Vec<String> = h
            .sent()
            .into_iter()
            .filter_map(|c| match c {
                DbCommand::ApplyEdits { steps, .. } => Some(format!("{steps:?}")),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), 1, "{}", flashed(&h));
        sent
    };
    let plain = steps(false);
    assert!(plain[0].contains("e@x") && plain[0].contains("Cyd") && plain[0].contains("DELETE"), "{plain:?}");
    assert_eq!(steps(true), plain);
}

/// A paste goes right from the cursor as the columns are on screen: a block, its header, one
/// value over a range; there is room for the columns right of it on screen only.
#[test]
fn a_paste_fills_the_columns_on_screen() {
    let mut h = editable();
    name_first(&mut h);
    at(&mut h, 0, NAME);
    h.event(Event::Paste("N1\tE1\nN2\tE2".into()));
    assert_eq!((pending(&h, 0, NAME), pending(&h, 0, EMAIL)), (Some(text("N1")), Some(text("E1"))));
    assert_eq!((pending(&h, 1, NAME), pending(&h, 1, EMAIL)), (Some(text("N2")), Some(text("E2"))));
    assert_eq!((pending(&h, 0, ID), pending(&h, 0, NICK)), (None, None));
    h.keys("u");
    // A first line that names the columns as they are on screen is a header.
    h.event(Event::Paste("name\temail\nN3\tE3".into()));
    assert_eq!((pending(&h, 0, NAME), pending(&h, 0, EMAIL)), (Some(text("N3")), Some(text("E3"))));
    h.keys("u");
    assert_eq!(changes(&h), 0);
    // One value fills the range as it is on screen.
    at(&mut h, 0, NAME);
    h.keys("vjl");
    h.event(Event::Paste("same".into()));
    for r in 0..2 {
        assert_eq!((pending(&h, r, NAME), pending(&h, r, EMAIL)), (Some(text("same")), Some(text("same"))));
        assert_eq!((pending(&h, r, ID), pending(&h, r, NICK)), (None, None));
    }
    h.keys("u");
    // From `email`, two columns are left on screen (three in the query).
    at(&mut h, 0, EMAIL);
    h.event(Event::Paste("1\t2\t3".into()));
    assert_eq!(changes(&h), 0, "no room for three: {}", flashed(&h));
    // With a selection made leftwards the paste starts at its left end on screen.
    at(&mut h, 0, EMAIL);
    h.keys("vh");
    h.event(Event::Paste("N5\tE5".into()));
    assert_eq!((pending(&h, 0, NAME), pending(&h, 0, EMAIL)), (Some(text("N5")), Some(text("E5"))));
}

/// Rows under a header of the result's columns go in only where that header stands: a file in the
/// query's order (an export of the result) pasted on moved columns is refused with the way out,
/// and goes in once the order is back. So is one that names a hidden column, or starts elsewhere.
#[test]
fn a_header_of_other_columns_is_refused_with_why() {
    let file = "id\temail\tname\tnickname\n7\tz@x\tZoe\tzz";
    let mut h = editable();
    let refused = |h: &mut Harness, clip: &str| {
        h.app.transient = None;
        h.event(Event::Paste(clip.into()));
        assert_eq!((changes(h), drafts(h).len()), (0, 0), "nothing pasted of {clip:?}");
        flashed(h)
    };
    name_first(&mut h);
    at(&mut h, 0, ID);
    let why = refused(&mut h, file);
    assert!(why.starts_with("Not pasted: the first line has the columns in the query's order"), "{why}");
    assert!(why.contains("Space r R"), "{why}");
    h.keys(" rR");
    h.event(Event::Paste(file.into()));
    assert_eq!(pending(&h, 0, EMAIL), Some(text("z@x")), "back in the query's order: {}", flashed(&h));
    assert_eq!((pending(&h, 0, NAME), pending(&h, 0, NICK)), (Some(text("Zoe")), Some(text("zz"))));
    h.keys("u");
    // Pasted from another column than its first.
    at(&mut h, 0, EMAIL);
    let why = refused(&mut h, "id\temail\n7\tz@x");
    assert!(why.contains("starts with id"), "{why}");
    // A column of it hidden: the columns after it would shift by one.
    at(&mut h, 0, EMAIL);
    h.keys("C");
    at(&mut h, 0, ID);
    let why = refused(&mut h, file);
    assert!(why.contains("names email, which is hidden here") && why.contains("Space r c"), "{why}");
    // In no order the grid ever had, moved or not.
    h.app.tab_mut().grid.set_hidden(Vec::new(), 4);
    at(&mut h, 0, EMAIL);
    let why = refused(&mut h, "email\tid\nz@x\t7");
    assert_eq!(why, "Not pasted: the first line names the columns in another order than the grid");
    // As CSV after its question, the same.
    name_first(&mut h);
    at(&mut h, 0, ID);
    h.app.transient = None;
    h.event(Event::Paste("id,email\n7,z@x".into()));
    h.advance(ARM_DELAY);
    h.draw(160, 40);
    h.keys("c");
    assert_eq!(changes(&h), 0);
    assert!(flashed(&h).contains("Space r R"), "{}", flashed(&h));
}

/// What is no such header is pasted as before: one value or one line that spells a column's name,
/// a line with anything else in it. A refused line that is data goes in with `space d V`.
#[test]
fn values_that_spell_column_names_are_still_pasted() {
    let mut h = editable();
    name_first(&mut h);
    at(&mut h, 0, NAME);
    for (clip, name, email) in [
        ("email", Some("email"), None),
        ("email\nname", Some("email"), None),
        ("email\tname", Some("email"), Some("name")),
        ("email\tother\nx\ty", Some("email"), Some("other")),
    ] {
        h.app.transient = None;
        h.event(Event::Paste(clip.into()));
        assert_eq!((pending(&h, 0, NAME), pending(&h, 0, EMAIL)), (name.map(text), email.map(text)), "{clip:?}");
        h.keys("u");
        assert_eq!(changes(&h), 0);
    }
    h.event(Event::Paste("email\tname\nx\ty".into()));
    assert_eq!(changes(&h), 0, "refused: {}", flashed(&h));
    h.keys(" dV");
    assert_eq!((pending(&h, 0, NAME), pending(&h, 0, EMAIL)), (Some(text("email")), Some(text("name"))));
    assert_eq!((pending(&h, 1, NAME), pending(&h, 1, EMAIL)), (Some(text("x")), Some(text("y"))));
}

/// The grid's own copy pasted over cells (`g p`) as it was on screen, and as new rows (`p`) by
/// the column each value is of.
#[test]
fn the_grids_copy_is_pasted_in_the_order_shown() {
    let mut h = editable();
    let _clip = FakeClipboard::attach(&mut h, false, &[]);
    name_first(&mut h);
    at(&mut h, 0, NAME);
    h.keys("vly");
    at(&mut h, 2, NAME);
    h.keys("gp");
    assert_eq!((pending(&h, 2, NAME), pending(&h, 2, EMAIL)), (Some(text("Ann")), Some(text("a@x"))));
    h.keys("u");
    // `Y`, the columns moved, `p`: each value under its own column.
    at(&mut h, 0, NICK);
    h.keys("Yg<p");
    let new = drafts(&h);
    assert_eq!(new.len(), 1, "{}", flashed(&h));
    assert_eq!(new[0][1..], [text("a@x"), text("Ann"), text("ann")]);
}

/// Rows copied from another result, pasted as new rows: by position, on the columns as they stand
/// on screen.
#[test]
fn rows_of_another_result_are_pasted_in_the_order_shown() {
    let mut h = editable();
    let _clip = FakeClipboard::attach(&mut h, false, &[]);
    let table = h.app.tabs.active_index();
    assert!(h.app.tabs.activate(0));
    h.app.run(vec!["SELECT 'Zoe', 'z@x'".into()]);
    let col = |n: &str| ColumnMeta::new(n.into(), "text".into(), ValueKind::Text, None);
    page(&mut h, vec![col("one"), col("two")], vec![vec![s("Zoe"), s("z@x")]]);
    h.app.focus = Focus::Results;
    h.keys("Y");
    assert!(h.app.tabs.activate(table));
    h.app.focus = Focus::Results;
    h.app.transient = None;
    // The key hidden, `name` before `email`: the two values go there.
    h.app.tab_mut().grid.set_order(ColOrder::new(vec![ID, NAME, EMAIL, NICK]).unwrap());
    h.app.tab_mut().grid.set_hidden(vec![true, false, false, false], 4);
    h.keys("p");
    assert_eq!(drafts(&h), [vec![Value::Default, text("z@x"), text("Zoe"), Value::Default]], "{}", flashed(&h));
    assert_eq!(grid(&h).col, NAME, "the cursor on the leftmost one on screen");
}

/// The mouse selects what it is dragged over, as the columns are on screen.
#[test]
fn a_drag_selects_the_columns_under_it() {
    let mut h = table();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    name_first(&mut h);
    h.draw(160, 40);
    let g = grid(&h).clone();
    let x = |c: usize| g.hit_cols.iter().find(|hit| hit.2 == c).map(|hit| hit.0 + 2).unwrap();
    h.drag((x(ID), g.data_y), &[(x(NAME), g.data_y), (x(NAME), g.data_y + 1)]);
    assert_eq!(selected(grid(&h), 3, 4), Some((0..2, vec![ID, NAME])));
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("id\tname\n1\tAnn\n2\tBob"));
}

/// `o`: the cursor on the first column on screen that takes a value; typed there, the value is
/// that column's.
#[test]
fn a_new_row_starts_at_the_first_column_on_screen() {
    let mut h = editable();
    at(&mut h, 0, NICK);
    h.keys("g<o");
    assert_eq!((grid(&h).row, grid(&h).col), (3, NICK));
    type_cell(&mut h, "nn");
    assert_eq!(drafts(&h), [vec![Value::Default, Value::Default, Value::Default, text("nn")]]);
    h.keys("u");
    h.keys("u");
    // Never on a hidden one.
    at(&mut h, 0, NICK);
    h.keys("Co");
    assert!(grid(&h).shown(grid(&h).col), "{}", grid(&h).col);
}

/// A paste waiting for the table is dropped when the columns move meanwhile: it was worked out
/// for the columns as they were.
#[test]
fn a_waiting_paste_is_dropped_when_the_columns_move() {
    let mut h = table();
    at(&mut h, 1, EMAIL);
    h.event(Event::Paste("x@x\tXx".into()));
    assert!(flashed(&h).contains("Loading"), "waits for the table: {}", flashed(&h));
    h.keys(">");
    structure_came(&mut h);
    assert_eq!(changes(&h), 0);
    assert_eq!(flashed(&h), "Paste cancelled: the columns shown changed");
}

/// A large paste asked about is dropped with its question when the columns move under it.
#[test]
fn a_paste_asked_about_is_dropped_when_the_columns_move() {
    let mut h = editable();
    at(&mut h, 0, EMAIL);
    let many: String = (0..2_000).map(|i| format!("m{i}@x\n")).collect();
    h.event(Event::Paste(many));
    assert!(h.app.ask.is_some() || h.app.overlays.top().is_some(), "asks first: {}", flashed(&h));
    assert!(h.app.tab_mut().grid.move_cols(ColMove::Right, 4));
    h.key(KeyCode::Char('y'));
    assert_eq!(changes(&h), 0, "{}", flashed(&h));
}

/// A search goes through a row's cells as they are on screen, and is looked for again when the
/// columns move.
#[test]
fn a_search_goes_as_the_columns_are_on_screen() {
    let mut h = table();
    at(&mut h, 0, ID);
    h.keys("/");
    h.type_text("^[aA]|^[bB]");
    h.key(KeyCode::Enter);
    h.app.pump_grid_search(Duration::from_secs(5));
    let step = |h: &mut Harness| {
        h.keys("n");
        h.app.pump_grid_search(Duration::from_secs(5));
        (grid(h).row, grid(h).col)
    };
    // a@x, Ann, ann, b@x, Bob.
    assert_eq!((grid(&h).row, grid(&h).col), (0, EMAIL));
    assert_eq!([step(&mut h), step(&mut h), step(&mut h)], [(0, NAME), (0, NICK), (1, EMAIL)]);
    at(&mut h, 0, NICK);
    h.keys("g<");
    h.app.pump_grid_search(Duration::from_secs(5));
    assert_eq!((grid(&h).row, grid(&h).col), (0, NICK), "the cursor stays");
    let count = h.app.grid_search_strip().map(|s| s.count).unwrap_or_default();
    assert_eq!(count, "1/5", "the first match of the row on screen now");
    assert_eq!([step(&mut h), step(&mut h), step(&mut h)], [(0, EMAIL), (0, NAME), (1, EMAIL)]);
    h.keys("N");
    h.app.pump_grid_search(Duration::from_secs(5));
    assert_eq!((grid(&h).row, grid(&h).col), (0, NAME));
}

/// The inspector lists the row as the grid shows it, a hidden column in its place; a click and
/// `j` pick the column of the line.
#[test]
fn the_inspector_lists_the_row_in_the_order_shown() {
    let mut h = table();
    name_first(&mut h);
    at(&mut h, 0, EMAIL);
    h.keys("C");
    at(&mut h, 0, ID);
    h.draw(160, 40);
    h.advance(ARM_DELAY);
    h.draw(160, 40);
    let l = h.app.layout.detail_list;
    let screen = h.screen(160, 40);
    let lines: Vec<String> = (l.y..l.y + 4)
        .map(|y| screen.lines().nth(y as usize).unwrap_or_default().chars().skip(l.x as usize).collect::<String>())
        .collect();
    for (line, name) in lines.iter().zip(["id", "name", "email", "nickname"]) {
        assert!(line.contains(name), "{name}: {lines:?}");
    }
    let click = |h: &mut Harness, line: u16| {
        h.mouse(MouseEventKind::Down(MouseButton::Left), l.x + 2, l.y + line);
        h.mouse(MouseEventKind::Up(MouseButton::Left), l.x + 2, l.y + line);
        h.draw(160, 40);
        grid(h).inspected()
    };
    assert_eq!([click(&mut h, 1), click(&mut h, 2), click(&mut h, 3)], [NAME, EMAIL, NICK]);
    assert_eq!([click(&mut h, 0), click(&mut h, 1)], [ID, NAME]);
    h.app.focus = Focus::Inspector;
    h.keys("j");
    assert_eq!(grid(&h).inspected(), EMAIL, "the hidden one, next on the list");
    h.keys("j");
    assert_eq!(grid(&h).inspected(), NICK);
    h.keys("kkk");
    assert_eq!(grid(&h).inspected(), ID);
}

/// The whole result is written in the query's order, which the dialog says once the columns were
/// moved; a selection as it was selected.
#[test]
fn an_export_of_the_result_keeps_the_querys_order() {
    let dir = std::env::temp_dir().join(format!("datarig-order-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = table();
    let note = Label::ExportNoteQueryOrder.text(Lang::En);
    // The dialog's text, its lines joined (a note may be wrapped).
    let dialog = |h: &mut Harness| {
        h.keys(" re");
        let screen = h.screen(160, 40);
        assert!(screen.contains("Export"), "{}", flashed(h));
        h.key(KeyCode::Esc);
        screen
    };
    assert!(!dialog(&mut h).contains(note), "nothing moved: nothing said");
    name_first(&mut h);
    let screen = dialog(&mut h);
    assert!(screen.contains(note), "{screen}");
    let export = |h: &mut Harness, scope: &str| {
        let file = dir.join(format!("{scope}.csv"));
        h.command(&format!("export csv {scope} {}", file.display()));
        let start = std::time::Instant::now();
        while h.app.exporting(h.app.tab().id) {
            assert!(start.elapsed() < Duration::from_secs(20), "the export never ended");
            h.app.pump_exports(Duration::from_millis(50));
        }
        std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{scope}: {e}: {}", flashed(h)))
    };
    let whole = export(&mut h, "fetched");
    assert!(whole.starts_with("id,email,name,nickname\n1,a@x,Ann,ann\n"), "{whole}");
    at(&mut h, 0, NAME);
    h.keys("vl");
    let some = export(&mut h, "selection");
    assert_eq!(some, "name,email\nAnn,a@x\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `=` filters by the column under the cursor, wherever it is on screen; the rows read again
/// come in the columns as the user moved them, on a table tab.
#[test]
fn a_filter_and_a_sort_keep_the_order_of_a_table_tab() {
    let mut h = table();
    name_first(&mut h);
    at(&mut h, 1, ID);
    h.keys("l=");
    let sent = h.sent();
    let sql = sent.iter().find_map(|c| match c {
        DbCommand::Execute { statements, .. } => statements.first().cloned(),
        _ => None,
    });
    assert!(sql.as_ref().is_some_and(|s| s.contains("name = 'Bob'")), "{sql:?}");
    page(&mut h, columns(), vec![rows()[1].clone()]);
    assert_eq!((order(&h), grid(&h).col), (vec![ID, NAME, EMAIL, NICK], NAME));
    h.keys("s");
    assert!(h.sent().iter().any(|c| matches!(c, DbCommand::Execute { .. })), "sorted: runs again");
    page(&mut h, columns(), rows());
    assert_eq!(order(&h), [ID, NAME, EMAIL, NICK]);
}

/// A console's order lasts as long as its result: the statement run again shows the query's.
/// Two columns of one name are told apart by their place in the result, not by their name.
#[test]
fn a_console_tells_columns_of_one_name_apart() {
    let col = |n: &str, ty: &str, kind| ColumnMeta::new(n.into(), ty.into(), kind, None);
    let cols = || {
        vec![
            col("id", "int4", ValueKind::Integer),
            col("name", "text", ValueKind::Text),
            col("id", "int4", ValueKind::Integer),
        ]
    };
    let data = || vec![vec![s("1"), s("Ann"), s("70")], vec![s("2"), s("Bob"), s("80")]];
    let mut h = console(cols(), data());
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    at(&mut h, 0, 2);
    h.keys("g<");
    assert_eq!((grid(&h).shown_cols(3), grid(&h).col), (vec![2, 0, 1], 2));
    h.keys("Y");
    assert_eq!(clip.last().as_deref(), Some("70\t1\tAnn"));
    h.keys("vjly");
    assert_eq!(clip.last().as_deref(), Some("id\tid\n70\t1\n80\t2"));
    at(&mut h, 1, 2);
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("80"), "the second id's");
    h.app.run(vec!["SELECT 1".into()]);
    page(&mut h, cols(), data());
    assert!(grid(&h).order().is_query());
}

/// Two columns of one name of a joined table, each edited: the change is of the one under the
/// cursor, as without a move.
#[test]
fn an_edit_of_one_of_two_columns_of_a_name_is_its_own() {
    let cols = || {
        vec![
            meta_from("id", "int8", true, USERS, 1),
            meta_from("label", "text", false, USERS, 2),
            meta_from("label", "text", false, USERS, 4),
        ]
    };
    let data = vec![vec![s("1"), s("a@x"), s("ann")], vec![s("2"), s("b@x"), s("bob")]];
    for moved in [false, true] {
        let mut h = console(cols(), data.clone());
        if moved {
            at(&mut h, 0, 2);
            h.keys("g<");
        }
        at(&mut h, 0, 2);
        h.keys("e");
        structure_came(&mut h);
        assert_eq!(h.app.key_context(), Ctx::CellEdit, "{}", flashed(&h));
        clear_cell(&mut h);
        h.type_text("new");
        h.key(KeyCode::Enter);
        assert_eq!((pending(&h, 0, 2), pending(&h, 0, 1)), (Some(text("new")), None), "moved: {moved}");
        h.app.transient = None;
        h.sent();
        h.keys(" da");
        if h.app.ask.is_some() || h.app.overlays.top().is_some() {
            h.key(KeyCode::Char('y'));
        }
        let sent = h.sent();
        let steps = sent.iter().find_map(|c| match c {
            DbCommand::ApplyEdits { steps, .. } => Some(format!("{steps:?}")),
            _ => None,
        });
        let steps = steps.unwrap_or_else(|| panic!("nothing applied: {}", flashed(&h)));
        assert!(steps.contains("nickname") && !steps.contains("email"), "moved: {moved}: {steps}");
    }
}

/// With every column hidden no key moves one.
#[test]
fn with_every_column_hidden_nothing_moves() {
    let mut h = table();
    h.app.tab_mut().grid.set_hidden(vec![true; 4], 4);
    h.keys(">");
    assert!(grid(&h).order().is_query());
    assert!(!flashed(&h).is_empty(), "says that no column is shown");
}

/// The grid with its columns moved: the order, a range over the columns as they stand.
#[test]
fn the_moved_columns_screens() {
    let mut h = table();
    at(&mut h, 0, NICK);
    h.keys("g<");
    at(&mut h, 0, NICK);
    h.keys("vjl");
    assert_screen!("column_order_range_en_120x34", Lang::En, h.draw(120, 34));
}

// ── the mouse and the menus ─────────────────────────────────────

/// The middle of column `col`'s header name, as drawn last.
fn head(h: &Harness, col: usize) -> (u16, u16) {
    let g = grid(h);
    let hit = g.hit_cols.iter().find(|hit| hit.2 == col).unwrap_or_else(|| panic!("column {col} is not on screen"));
    (hit.0 + 2, g.header_y)
}

/// A place in the left (`false`) or right half of column `col`, on a row of values.
fn half(h: &Harness, col: usize, right: bool) -> (u16, u16) {
    let g = grid(h);
    let hit = g.hit_cols.iter().find(|hit| hit.2 == col).unwrap_or_else(|| panic!("column {col} is not on screen"));
    (if right { hit.1 - 2 } else { hit.0 + 1 }, g.data_y + 1)
}

fn down(h: &mut Harness, at: (u16, u16)) {
    h.mouse(MouseEventKind::Down(MouseButton::Left), at.0, at.1);
}

fn held(h: &mut Harness, at: (u16, u16)) {
    h.mouse(MouseEventKind::Drag(MouseButton::Left), at.0, at.1);
    h.draw(160, 40);
}

fn up(h: &mut Harness, at: (u16, u16)) {
    h.mouse(MouseEventKind::Up(MouseButton::Left), at.0, at.1);
    h.draw(160, 40);
}

/// Columns `from` to `to` selected by a drag over their headers.
fn select(h: &mut Harness, from: usize, to: usize) {
    h.draw(160, 40);
    let (a, b) = (head(h, from), head(h, to));
    down(h, a);
    held(h, (a.0 + 1, a.1));
    held(h, b);
    up(h, b);
    assert_eq!(grid(h).shape, Shape::Cols);
}

/// Where the line that shows where the columns would go in is drawn, if it is.
fn line(h: &mut Harness) -> Option<u16> {
    let (y, buf) = (grid(h).data_y, h.draw(160, 40).backend().buffer().clone());
    (0..buf.area.width).find(|&x| buf[(x, y)].symbol() == "┃")
}

/// Whole columns selected, one of their headers dragged: they go in where the line shows, still
/// selected, and nothing runs. A drag from a header not selected selects, as before.
#[test]
fn a_selected_header_dragged_moves_the_columns() {
    let mut h = table();
    select(&mut h, EMAIL, NAME);
    assert_eq!(selected(grid(&h), 3, 4), Some((0..3, vec![EMAIL, NAME])), "a plain drag selects");
    assert_eq!(order(&h), [ID, EMAIL, NAME, NICK]);
    // Over themselves they would stay: no line.
    let (at, to) = (head(&h, NAME), half(&h, EMAIL, false));
    down(&mut h, at);
    assert_eq!(line(&mut h), None, "not moving yet");
    held(&mut h, to);
    assert_eq!(line(&mut h), None);
    // Over the left half of the next one they would stay too; over its right half they go past it.
    let to = half(&h, NICK, false);
    held(&mut h, to);
    assert_eq!(line(&mut h), None);
    let to = half(&h, NICK, true);
    held(&mut h, to);
    let end = grid(&h).hit_cols.iter().find(|hit| hit.2 == NICK).unwrap().1;
    assert_eq!(line(&mut h), Some(end));
    let to = half(&h, ID, false);
    held(&mut h, to);
    let start = grid(&h).hit_cols.iter().find(|hit| hit.2 == ID).unwrap().0;
    assert_eq!(line(&mut h), Some(start));
    assert_eq!(order(&h), [ID, EMAIL, NAME, NICK], "nothing moves before the button is let go");
    up(&mut h, to);
    assert_eq!(order(&h), [EMAIL, NAME, ID, NICK]);
    assert_eq!(selected(grid(&h), 3, 4), Some((0..3, vec![EMAIL, NAME])), "still selected");
    assert_eq!(line(&mut h), None);
    assert!(h.sent().is_empty(), "nothing runs");
}

/// `Esc`, a release off the results, or a grid that changed meanwhile: the columns stay.
#[test]
fn a_header_drag_is_cancelled() {
    let mut h = table();
    select(&mut h, NAME, NAME);
    let (at, to) = (head(&h, NAME), half(&h, ID, false));
    down(&mut h, at);
    held(&mut h, to);
    assert!(line(&mut h).is_some());
    h.key(KeyCode::Esc);
    assert_eq!(line(&mut h), None);
    assert_eq!(h.app.focus, Focus::Results, "the Esc only lets go");
    held(&mut h, to);
    up(&mut h, to);
    assert_eq!(order(&h), [ID, EMAIL, NAME, NICK]);
    assert!(grid(&h).anchor.is_some(), "still selected");
    // Off the results.
    down(&mut h, at);
    held(&mut h, to);
    held(&mut h, (2, 10));
    assert_eq!(line(&mut h), None);
    up(&mut h, (2, 10));
    assert_eq!(order(&h), [ID, EMAIL, NAME, NICK]);
    // A column hidden under it.
    down(&mut h, at);
    held(&mut h, to);
    h.app.tab_mut().grid.set_hidden(vec![false, true, false, false], 4);
    h.draw(160, 40);
    up(&mut h, to);
    assert_eq!(order(&h), [ID, NAME, NICK]);
}

/// A selected header let go where it was pressed is a click on it: the column's popup on a table
/// tab, that column alone on a console.
#[test]
fn a_click_on_a_selected_header_is_a_click() {
    let mut h = table();
    select(&mut h, EMAIL, NAME);
    let at = head(&h, EMAIL);
    down(&mut h, at);
    held(&mut h, (at.0 + 1, at.1));
    up(&mut h, (at.0 + 1, at.1));
    assert!(h.app.overlays.is_open(OverlayKind::FilterDialog), "the popup, as without a selection");
    let mut h = console(columns(), rows());
    select(&mut h, EMAIL, NAME);
    let at = head(&h, NAME);
    down(&mut h, at);
    up(&mut h, at);
    assert_eq!(selected(grid(&h), 3, 4), Some((0..3, vec![NAME])));
    // Pressed again and dragged: a console's columns move too.
    down(&mut h, at);
    let to = half(&h, NICK, true);
    held(&mut h, to);
    up(&mut h, to);
    assert_eq!(order(&h), [ID, EMAIL, NICK, NAME]);
}

/// Past the view's edge the view scrolls that way, so a column can go to one off screen.
#[test]
fn a_header_drag_scrolls_past_the_edge() {
    let many: Vec<ColumnMeta> =
        (0..20).map(|i| ColumnMeta::new(format!("column_{i:02}"), "text".into(), ValueKind::Text, None)).collect();
    let mut h = console(many, vec![(0..20).map(|i| s(&format!("value {i}"))).collect()]);
    h.draw(160, 40);
    let at = head(&h, 1);
    down(&mut h, at);
    up(&mut h, at);
    down(&mut h, at);
    // On the pane's right border, and further right, over the inspector.
    let edge = (grid(&h).gutter_x.1 + grid(&h).view_w, grid(&h).data_y);
    let off = (edge.0 + 5, edge.1);
    held(&mut h, edge);
    assert_eq!(grid(&h).x_off, 4);
    held(&mut h, off);
    assert_eq!((grid(&h).x_off, line(&mut h)), (8, None), "it scrolls on, and nothing would move from there");
    for _ in 0..80 {
        held(&mut h, off);
    }
    assert_eq!(grid(&h).x_off, grid(&h).x_max(), "at the right end");
    held(&mut h, edge);
    assert!(line(&mut h).is_some());
    up(&mut h, edge);
    let order = grid(&h).shown_cols(20);
    assert_eq!((order[0], order[1], order[19]), (0, 2, 1), "{order:?}");
    assert_eq!(grid(&h).col, 1);
}

/// While the view scrolls under the pointer, the line shows where the columns go in as the grid is
/// laid out then: let go without moving on, they go in there.
#[test]
fn a_header_drag_goes_in_where_the_line_shows_after_a_scroll() {
    let many: Vec<ColumnMeta> =
        (0..20).map(|i| ColumnMeta::new(format!("column_{i:02}"), "text".into(), ValueKind::Text, None)).collect();
    let mut h = console(many, vec![(0..20).map(|i| s(&format!("value {i}"))).collect()]);
    h.draw(160, 40);
    let at = head(&h, 1);
    down(&mut h, at);
    up(&mut h, at);
    down(&mut h, at);
    let edge = (grid(&h).gutter_x.1 + grid(&h).view_w, grid(&h).data_y);
    let last = |h: &Harness| *grid(h).hit_cols.last().unwrap();
    let before = last(&h).2;
    // Until a scroll brings in a column that was not on screen.
    for _ in 0..80 {
        held(&mut h, edge);
        if last(&h).2 != before {
            break;
        }
    }
    let (_, end, col) = last(&h);
    assert_eq!(col, before + 1, "a column came into view");
    assert_eq!(line(&mut h), Some(end.min(edge.0 - 1)), "after the one that came into view");
    up(&mut h, edge);
    let order = grid(&h).shown_cols(20);
    let place = order.iter().position(|&c| c == 1).unwrap();
    assert_eq!(order[place - 1], col, "{order:?}");
}

/// The grid's menu moves the column too, also from a console's header, and a table tab's header
/// popup brings the query's order back once a column was moved.
#[test]
fn the_menus_move_the_column_and_bring_the_order_back() {
    let mut h = console(columns(), rows());
    h.draw(160, 40);
    let at = head(&h, NAME);
    h.mouse(MouseEventKind::Down(MouseButton::Right), at.0, at.1);
    assert!(h.app.overlays.is_open(OverlayKind::ContextMenu));
    assert_eq!(grid(&h).col, NAME, "the menu is about the header's column");
    let screen = h.screen(160, 40);
    assert!(screen.contains("Move column ▸"), "{screen}");
    h.type_text("move column");
    h.key(KeyCode::Enter);
    assert_screen!("column_order_menu_en_120x34", Lang::En, h.draw(120, 34));
    h.key(KeyCode::Down);
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    assert_eq!(order(&h), [NAME, ID, EMAIL, NICK], "to the front");
    // A table tab's header: no line for it until a column was moved.
    let mut h = table();
    h.draw(160, 40);
    let line = "Columns back in the query's order";
    let popup = |h: &mut Harness| {
        let at = head(h, ID);
        h.mouse(MouseEventKind::Down(MouseButton::Right), at.0, at.1);
        h.app.column_popup_lines()
    };
    assert!(!popup(&mut h).iter().any(|l| l.0 == line));
    h.key(KeyCode::Esc);
    h.app.focus = Focus::Results;
    name_first(&mut h);
    h.draw(160, 40);
    let lines = popup(&mut h);
    assert!(lines.iter().any(|l| l.0 == line && l.1 == "Space r R"), "{lines:?}");
    // The last line above the popup's fields.
    h.key(KeyCode::Up);
    assert_eq!(h.app.column_popup_focus().as_deref(), Some(line));
    h.key(KeyCode::Enter);
    assert!(grid(&h).order().is_query() && !h.app.overlays.is_open(OverlayKind::FilterDialog));
}

/// The line that shows where the columns go in.
#[test]
fn a_header_drag_screen() {
    let mut h = table();
    select(&mut h, NICK, NICK);
    h.draw(120, 34);
    let at = head(&h, NICK);
    down(&mut h, at);
    let to = half(&h, ID, true);
    h.mouse(MouseEventKind::Drag(MouseButton::Left), to.0, to.1);
    assert_screen!("column_order_drag_en_120x34", Lang::En, h.draw(120, 34));
}
