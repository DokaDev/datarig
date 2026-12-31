//! The explorer's texts of a table: its name, its name with its schema and its columns copied, and
//! a `SELECT`, `INSERT`, `UPDATE` or `DELETE` to fill in put into an editor, never run: which
//! editor, what it does to the text there, the wait for the table's structure, the menu.

use crate::common;

use common::*;
use datarig_core::driver::structure::{ColumnFill, RelationKind, TableStructure};
use datarig_core::driver::{DbCommand, DbError, DbEvent, SchemaObjects};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::{Label, Lang, Msg};
use datarig_tui::app::action::Action;
use datarig_tui::app::tabs::TabKind;
use datarig_tui::app::{Focus, menu::MenuItem};
use datarig_tui::widgets::editor::Editor;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

/// Connected, `shop` open in the explorer with three tables and a view, its cursor on `orders`, one
/// empty console on the profile behind it.
fn shop(lang: Lang) -> (Harness, FakeClipboard) {
    let mut h = Harness::connected(lang);
    h.app.tab_mut().editor = Editor::new("");
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    let objects = SchemaObjects {
        tables: vec!["Order Items".into(), "orders".into(), "users".into()],
        views: vec!["order_summary".into()],
        ..Default::default()
    };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.goto("orders");
    h.sent();
    (h, clip)
}

/// Put the explorer's cursor on the row with `text`, above the cursor too.
fn on(h: &mut Harness, text: &str) {
    h.keys(&"k".repeat(20));
    h.goto(text);
}

/// The tables whose structure was asked for since the last look; anything that would run fails.
fn asked(h: &mut Harness) -> Vec<String> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::LoadStructure { schema, table } => Some(format!("{schema}.{table}")),
            DbCommand::Execute { statements, .. } => panic!("nothing may run: {statements:?}"),
            _ => None,
        })
        .collect()
}

fn structure(table: &str, s: TableStructure) -> DbEvent {
    DbEvent::Structure { schema: "shop".into(), table: table.into(), result: Ok(Box::new(s)) }
}

/// [`shop`] with the structure of `orders` read.
fn orders(lang: Lang) -> (Harness, FakeClipboard) {
    let (mut h, clip) = shop(lang);
    h.db(structure("orders", orders_structure()));
    h.sent();
    (h, clip)
}

fn said(h: &Harness) -> Option<Msg> {
    h.app.transient.as_ref().map(|(n, _)| n.msg.clone())
}

const UPDATE: &str = "UPDATE shop.orders\nSET user_id = <bigint>,\n    status = <text>\nWHERE id = <bigint>;";

/// The console's text and cursor (a line and a column).
fn editor(h: &Harness) -> (String, (usize, usize)) {
    let e = &h.app.tab().editor;
    (e.text(), (e.row, e.col))
}

#[test]
fn names_are_copied_without_asking_the_server() {
    let (mut h, clip) = shop(Lang::En);
    h.keys("yy");
    assert_eq!(clip.last().as_deref(), Some("orders"));
    assert!(matches!(said(&h), Some(Msg::ExplorerTextCopied { text, .. }) if text == "orders"));
    h.keys("yq");
    assert_eq!(clip.last().as_deref(), Some("shop.orders"));
    on(&mut h, "Order Items");
    h.keys("yy");
    assert_eq!(clip.last().as_deref(), Some("Order Items"), "the name as it is");
    h.keys("yq");
    assert_eq!(clip.last().as_deref(), Some("shop.\"Order Items\""), "as SQL reads it");
    on(&mut h, "order_summary");
    h.keys("yq");
    assert_eq!(clip.last().as_deref(), Some("shop.order_summary"), "a view too");
    assert!(asked(&mut h).is_empty());
    assert_eq!(h.app.focus, Focus::Tree);
    // On a row that is no table: said, nothing copied.
    let before = clip.all().len();
    on(&mut h, "shop");
    h.keys("yy");
    assert_eq!(said(&h), Some(Msg::Label(Label::ExplorerTextNoTable)));
    assert_eq!(clip.all().len(), before);
}

#[test]
fn the_columns_are_read_once_then_copied() {
    let (mut h, clip) = shop(Lang::En);
    h.keys("yc");
    assert_eq!(asked(&mut h), ["shop.orders"]);
    assert!(matches!(said(&h), Some(Msg::ExplorerColumnsReading { .. })));
    // Asked again before the answer: one read, one copy.
    h.keys("yc");
    assert!(asked(&mut h).is_empty(), "it is on its way");
    // Another table's answer is not this one's.
    h.db(structure("users", orders_structure()));
    assert_eq!(clip.last(), None);
    h.db(structure("orders", orders_structure()));
    assert_eq!(clip.all(), ["id, user_id, status"]);
    assert!(matches!(said(&h), Some(Msg::ExplorerColumnsCopied { count: 3, .. })), "{:?}", said(&h));
    // Held now.
    h.keys("yc");
    assert!(asked(&mut h).is_empty());
    assert_eq!(clip.all().len(), 2);
}

#[test]
fn a_template_goes_below_the_statement_of_a_console_on_the_same_connection() {
    let (mut h, _) = orders(Lang::En);
    // Two statements, the cursor on the first.
    h.app.tab_mut().editor = Editor::new("SELECT 1;\nSELECT 2");
    h.keys("su");
    assert_eq!(h.app.tabs.len(), 1, "no other tab");
    assert_eq!(h.app.focus, Focus::Editor);
    // The cursor on the first place: `SET user_id = |<bigint>`.
    assert_eq!(editor(&h).1, (3, 14));
    assert_eq!(editor(&h).0, format!("SELECT 1;\n\n{UPDATE}\n\nSELECT 2"));
    assert!(
        matches!(said(&h), Some(Msg::ExplorerTemplatePut { statement, table }) if statement == "UPDATE" && table == "orders")
    );
    assert!(asked(&mut h).is_empty(), "never run");
    // One undo takes it out.
    h.keys("u");
    assert_eq!(editor(&h).0, "SELECT 1;\nSELECT 2");
    // Below one without its `;`, which it gets, and one undo takes both out.
    h.keys("G");
    h.app.focus = Focus::Tree;
    h.keys("sd");
    assert_eq!(editor(&h).0, "SELECT 1;\nSELECT 2;\n\nDELETE FROM shop.orders WHERE id = <bigint>;");
    h.keys("u");
    assert_eq!(editor(&h).0, "SELECT 1;\nSELECT 2");
    // vim's `ci<` fills a place in.
    h.app.focus = Focus::Tree;
    h.keys("sd");
    h.keys("ci<");
    h.type_text("5");
    assert!(editor(&h).0.contains("DELETE FROM shop.orders WHERE id = <5>;"), "{}", editor(&h).0);
}

#[test]
fn each_statement_is_put_and_none_is_run() {
    for (keys, want) in [
        ("ss", "SELECT id,\n       user_id,\n       status\nFROM shop.orders;"),
        ("si", "INSERT INTO shop.orders\n       (user_id,\n        status)\nVALUES (<bigint>,\n        <text>);"),
        ("su", UPDATE),
        ("sd", "DELETE FROM shop.orders WHERE id = <bigint>;"),
    ] {
        let (mut h, _) = orders(Lang::En);
        h.keys(keys);
        assert_eq!(editor(&h).0, want, "{keys}: into an empty console as it is");
        assert!(asked(&mut h).is_empty(), "{keys}");
    }
}

/// Where it does not belong it goes into a new console, on the table's connection and in its schema:
/// the tab that was open keeps its text.
#[test]
fn a_template_never_goes_into_another_connections_text_or_a_saved_query() {
    type Setup = (&'static str, fn(&mut Harness));
    let setups: [Setup; 5] = [
        ("a console of another connection", |h| {
            let other = ConnectionConfig { name: "other".into(), port: 6543, ..ConnectionConfig::test_db() };
            let id = other.id;
            h.app.profiles.push(other);
            let tab = h.app.tab().id;
            h.app.tabs.bind(tab, Some(id));
        }),
        ("a console in another database", |h| h.app.tab_mut().context.database = Some("elsewhere".into())),
        ("a saved query", |h| h.app.tab_mut().kind = TabKind::Script),
        ("an unclosed string", |h| {
            h.app.tab_mut().editor = Editor::new("SELECT 'a");
        }),
        ("a table tab", |h| {
            h.key(KeyCode::Enter);
            h.app.focus = Focus::Tree;
            h.sent();
        }),
    ];
    for (what, setup) in setups {
        let (mut h, _) = orders(Lang::En);
        let pid = h.app.profiles.iter().find(|p| p.name == "local-pg").unwrap().id;
        setup(&mut h);
        on(&mut h, "orders");
        let (tabs, before, old) = (h.app.tabs.len(), editor(&h).0, h.app.tab().id);
        h.keys("su");
        assert_eq!(h.app.tabs.len(), tabs + 1, "{what}: a new console");
        assert_eq!(h.app.tab().kind, TabKind::Console, "{what}");
        assert_eq!(h.app.tab().profile, Some(pid), "{what}: on the table's connection");
        assert_eq!(h.app.tab().context.schema.as_deref(), Some("shop"), "{what}: in its schema");
        assert_eq!((editor(&h).0.as_str(), h.app.focus), (UPDATE, Focus::Editor), "{what}");
        assert_eq!(h.app.tabs.get(old).unwrap().editor.text(), before, "{what}: the tab keeps its text");
        assert!(asked(&mut h).is_empty(), "{what}: nothing runs");
    }
    // A file from disk is saved only when asked: its text takes it.
    let (mut h, _) = orders(Lang::En);
    h.app.tab_mut().kind = TabKind::File;
    h.keys("sd");
    assert_eq!((h.app.tabs.len(), editor(&h).0.as_str()), (1, "DELETE FROM shop.orders WHERE id = <bigint>;"));
    // No tab at all.
    let (mut h, _) = orders(Lang::En);
    h.app.dispatch(Action::CloseTab);
    h.app.focus = Focus::Tree;
    on(&mut h, "orders");
    h.sent();
    h.keys("si");
    assert_eq!(h.app.tab().kind, TabKind::Console);
    assert!(editor(&h).0.starts_with("INSERT INTO shop.orders"), "{}", editor(&h).0);
}

/// The answer that comes late never types into what the user went on to, and one for an attempt that
/// ended, or that failed, puts nothing.
#[test]
fn a_late_structure_puts_nothing_under_the_users_typing() {
    let (mut h, _) = shop(Lang::En);
    h.keys("su");
    assert_eq!(asked(&mut h), ["shop.orders"]);
    h.app.focus = Focus::Editor;
    h.keys("i");
    h.type_text("SELECT 7");
    h.db(structure("orders", orders_structure()));
    assert_eq!(editor(&h).0, "SELECT 7");
    assert!(matches!(said(&h), Some(Msg::ExplorerColumnsReady { key, .. }) if key == "s u"), "{:?}", said(&h));
    // Pressed again in the explorer, it is there at once.
    h.key(KeyCode::Esc);
    h.app.focus = Focus::Tree;
    h.keys("su");
    assert!(asked(&mut h).is_empty());
    assert!(editor(&h).0.ends_with(UPDATE), "{}", editor(&h).0);

    // The last request is the one that counts.
    let (mut h, clip) = shop(Lang::En);
    h.keys("su");
    on(&mut h, "users");
    h.keys("yc");
    assert_eq!(asked(&mut h), ["shop.orders", "shop.users"]);
    h.db(structure("orders", orders_structure()));
    assert_eq!((editor(&h).0.as_str(), clip.last()), ("", None), "the first one was given up");
    h.db(structure("users", orders_structure()));
    assert_eq!(clip.all().len(), 1);

    // It could not be read.
    let (mut h, _) = shop(Lang::En);
    h.keys("sd");
    h.db(DbEvent::Structure { schema: "shop".into(), table: "orders".into(), result: Err(DbError::Locked) });
    assert!(matches!(said(&h), Some(Msg::ExplorerColumnsFailed { .. })), "{:?}", said(&h));
    assert_eq!(editor(&h).0, "");

    // The connection ended meanwhile: an answer of the new one is not for the old request.
    let (mut h, _) = shop(Lang::En);
    h.keys("sd");
    h.app.dispatch(Action::ReconnectCurrent);
    if h.overlay_kind().is_some() {
        h.keys("y");
    }
    h.app.focus = Focus::Tree;
    h.db(structure("orders", orders_structure()));
    assert_eq!(editor(&h).0, "");
}

#[test]
fn what_cannot_be_written_says_why() {
    let (mut h, _) = shop(Lang::En);
    on(&mut h, "order_summary");
    for keys in ["si", "su", "sd"] {
        h.keys(keys);
        assert_eq!(said(&h), Some(Msg::Label(Label::ExplorerNoTemplateView)), "{keys}");
    }
    assert!(asked(&mut h).is_empty(), "known without its columns");
    h.keys("ss");
    let view = TableStructure { kind: RelationKind::View, primary_key: None, ..orders_structure() };
    h.db(structure("order_summary", view));
    assert_eq!(editor(&h).0, "SELECT id,\n       user_id,\n       status\nFROM shop.order_summary;");
    // Every column the server's own.
    let (mut h, _) = shop(Lang::En);
    let mut only_id = orders_structure();
    only_id.columns.truncate(1);
    assert_eq!(only_id.columns[0].fill, ColumnFill::IdentityAlways);
    h.db(structure("orders", only_id));
    h.keys("si");
    assert!(matches!(said(&h), Some(Msg::ExplorerNoTemplateNothing { .. })), "{:?}", said(&h));
    assert_eq!(editor(&h).0, "");
}

/// The menu of a table has the two entries, each with its submenu; a view's statements are the
/// `SELECT` only; a submenu's letters pick, and typing finds an entry by what it holds.
#[test]
fn the_menu_offers_the_texts_in_two_submenus() {
    let open = |h: &mut Harness| h.key_mod(KeyCode::F(10), KeyModifiers::SHIFT);
    let sub = |h: &Harness| -> Vec<(String, String)> {
        h.app.sub_menu_rows().into_iter().map(|(l, k)| (l.to_string(), k)).collect()
    };
    let row = |a: &str, b: &str| (a.to_string(), b.to_string());
    let (mut h, clip) = orders(Lang::En);
    open(&mut h);
    let labels = h.menu_labels();
    let at = |l: &str| labels.iter().position(|x| x == l).unwrap_or_else(|| panic!("{l} in {labels:?}"));
    assert_eq!(at("SQL template \u{25b8}"), at("Copy \u{25b8}") + 1);
    assert!(!labels.iter().any(|l| l == "Name" || l == "INSERT"), "only in the submenus: {labels:?}");
    h.type_text("insert");
    assert_eq!(h.menu_labels().first().map(String::as_str), Some("SQL template \u{25b8}"));
    h.key(KeyCode::Right);
    assert_eq!(sub(&h), [row("SELECT", "s s"), row("INSERT", "s i"), row("UPDATE", "s u"), row("DELETE", "s d")]);
    insta::assert_snapshot!("explorer_templates_menu_en_120x40", h.draw(120, 40).backend());
    insta::assert_snapshot!("explorer_templates_menu_en_80x24", h.draw(80, 24).backend());
    h.key(KeyCode::Char('d'));
    assert_eq!(editor(&h).0, "DELETE FROM shop.orders WHERE id = <bigint>;");
    h.app.focus = Focus::Tree;
    open(&mut h);
    h.type_text("copy");
    h.key(KeyCode::Enter);
    assert_eq!(sub(&h), [row("Name", "y y"), row("Name with schema", "y q"), row("Columns", "y c")]);
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    assert_eq!(clip.last().as_deref(), Some("shop.orders"));
    // A view.
    on(&mut h, "order_summary");
    open(&mut h);
    h.type_text("sql template");
    h.key(KeyCode::Right);
    assert_eq!(sub(&h), [row("SELECT", "s s")]);
    h.key(KeyCode::Esc);
    h.key(KeyCode::Esc);
    // Not on another row.
    on(&mut h, "shop");
    open(&mut h);
    let scopes = |h: &Harness| h.app.overlays.menu().unwrap().own.iter().any(|i| matches!(i, MenuItem::Scope(_)));
    assert!(!scopes(&h));
}

/// The words after a template was put in, in Korean and Japanese.
#[test]
fn the_texts_are_worded_in_korean() {
    for lang in [Lang::Ko, Lang::Ja] {
        let (mut h, _) = orders(lang);
        h.keys("su");
        let i18n = datarig_i18n::I18n::new(lang);
        let want =
            i18n.msg(&Msg::ExplorerTemplatePut { statement: "UPDATE".into(), table: "orders".into() }).to_string();
        let start: String = want.chars().take(12).collect();
        assert!(
            h.screen(120, 40).replace(' ', "").contains(&start.replace(' ', "")),
            "{lang:?}: {want}\n{}",
            h.screen(120, 40)
        );
    }
}
