//! Procedures and functions in the explorer (#765): groups of their own under a schema, closed at
//! first, with a count. A routine only shows its definition: nothing opens a table tab, reads a
//! structure or runs it. Its schema's tables never wait for it, nor fail with it.

use crate::common;

use common::*;
use datarig_core::driver::ddl::{DdlObject, DdlSource, RoutineKind};
use datarig_core::driver::{ChangingRoutines, DbCommand, DbError, DbEvent, Routine, SchemaObjects, SchemaRoutines};
use datarig_i18n::Lang;
use datarig_tui::app::{AppEvent, EventTarget, Focus, TabKind};
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::sync::atomic::Ordering;

fn routines(procedures: &[&str], functions: &[&str]) -> SchemaRoutines {
    let list = |names: &[&str]| names.iter().map(|n| Routine { name: n.to_string() }).collect();
    SchemaRoutines { procedures: list(procedures), functions: list(functions), ..Default::default() }
}

fn objects() -> SchemaObjects {
    (vec!["orders".to_string(), "users".to_string()], vec!["order_summary".to_string()]).into()
}

/// Connected with a driver that lists routines, the cursor on schema `shop`.
fn on_shop(lang: Lang) -> Harness {
    let driver = FakeDriver::default();
    driver.routines.store(true, Ordering::SeqCst);
    let mut h = Harness::with_driver(&test_db_config(), lang, driver);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["hr".into(), "shop".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    h.db(DbEvent::Databases(Ok(vec!["datarig".into()])));
    h.app.focus = Focus::Tree;
    h.goto("shop");
    h.sent();
    h
}

/// `shop` open with its tables and routines.
fn shop(lang: Lang) -> Harness {
    let mut h = on_shop(lang);
    h.keys("l");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects()) });
    let r = routines(&["archive_orders", "close_month"], &["order_total"]);
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(r) });
    h.sent();
    h
}

/// The rows under the schemas, as the explorer shows them.
fn tree(h: &Harness) -> Vec<String> {
    h.rows().into_iter().filter(|r| r.starts_with("    ")).map(|r| r[4..].to_string()).collect()
}

fn procedure(name: &str) -> DdlObject {
    DdlObject::Routine { schema: "shop".into(), name: name.into(), kind: RoutineKind::Procedure }
}

/// Nothing was asked of the server but DDL reads of `object` (one each time).
fn only_ddl(sent: &[DbCommand], object: &DdlObject) {
    assert!(matches!(sent, [DbCommand::LoadDdl { object: o, .. }] if o == object), "{sent:?}");
}

/// A schema asks for its tables and, apart, its routines; each shows as it comes. The groups
/// start closed with their counts; `l` opens one, and a routine has nothing to open.
#[test]
fn a_schema_lists_its_routines_in_closed_groups() {
    let mut h = on_shop(Lang::En);
    h.keys("l");
    let sent = h.sent();
    assert!(
        matches!(&sent[..], [DbCommand::LoadObjects { schema: a }, DbCommand::LoadRoutines { schema: b }] if a == "shop" && b == "shop"),
        "{sent:?}"
    );
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects()) });
    assert_eq!(
        tree(&h),
        ["hr", "shop", "  Tables", "    orders", "    users", "  Views", "    order_summary", "  Loading…"]
    );
    let r = routines(&["archive_orders", "close_month"], &["order_total"]);
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(r) });
    assert_eq!(tree(&h)[6..], ["    order_summary", "  Procedures (2)", "  Functions (1)"]);
    h.goto("Procedures (2)");
    h.keys("l");
    assert_eq!(tree(&h)[7..], ["  Procedures (2)", "    archive_orders", "    close_month", "  Functions (1)"]);
    assert_screen!("explorer_routines_en_80x24", Lang::En, h.draw(80, 24));
    h.goto("close_month");
    let before = h.rows();
    h.keys("l");
    assert_eq!(h.rows(), before, "nothing under a routine");
    assert!(h.sent().is_empty(), "nor anything asked");
    // `h` goes to its group, then closes it.
    h.keys("h");
    assert!(h.explorer_line().contains("Procedures (2)"), "{}", h.explorer_line());
    h.keys("h");
    assert_eq!(tree(&h)[7..], ["  Procedures (2)", "  Functions (1)"]);
}

/// `Enter`, `D` and a double click on a routine show its definition in a read-only tab, the focus
/// staying in the explorer: never a table tab, a structure or a run.
#[test]
fn a_routine_only_shows_its_definition() {
    for way in ["enter", "D", "click", "menu"] {
        let mut h = shop(Lang::En);
        h.goto("Procedures");
        h.keys("l");
        h.goto("close_month");
        h.draw(120, 40);
        let at = h.app.explorer.area;
        let y =
            (0..40).find(|y| row_text(h.draw(120, 40).backend().buffer(), *y).contains("close_month")).expect("shown");
        match way {
            "enter" => h.key(KeyCode::Enter),
            "D" => h.keys("D"),
            "click" => {
                for _ in 0..2 {
                    h.mouse(MouseEventKind::Down(MouseButton::Left), at.x + 16, y);
                    h.mouse(MouseEventKind::Up(MouseButton::Left), at.x + 16, y);
                }
            }
            _ => {
                h.mouse(MouseEventKind::Down(MouseButton::Right), at.x + 16, y);
                let rows: Vec<(String, String)> =
                    h.app.menu_rows().into_iter().map(|(l, k)| (l.to_string(), k)).collect();
                assert_eq!(rows[0], ("Show DDL".into(), "Enter".into()), "{rows:?}");
                assert_eq!(rows.iter().filter(|(l, _)| l == "Show DDL").count(), 1, "once: {rows:?}");
                assert!(rows.iter().all(|(l, _)| l != "Open" && l != "Relations"), "{rows:?}");
                h.draw(120, 40);
                h.key(KeyCode::Enter);
            }
        }
        only_ddl(&h.sent(), &procedure("close_month"));
        assert_eq!(h.app.tab().kind, TabKind::Ddl, "{way}");
        assert_eq!(h.app.focus, Focus::Tree, "{way}");
        let id = h.app.tab().doc.ddl.as_ref().and_then(|d| d.request).expect("asked");
        let source = DdlSource::Verbatim {
            name: "shop.close_month".into(),
            text: "CREATE PROCEDURE shop.close_month AS SELECT 1\nGO\n".into(),
            database: None,
            written_in: None,
        };
        h.db(DbEvent::Ddl { id, result: Ok(source) });
        assert!(h.screen(120, 40).contains("CREATE PROCEDURE shop.close_month"), "{way}");
        // Again: the same tab.
        let tabs = h.app.tabs.len();
        h.goto("close_month");
        h.key(KeyCode::Enter);
        assert_eq!((h.app.tabs.len(), h.sent().len()), (tabs, 0), "{way}");
    }
}

/// In another database of the server: asked of its own session, and the definition opens bound to
/// that database.
#[test]
fn routines_of_another_database() {
    let mut h = on_shop(Lang::En);
    let p = h.app.profiles[0].id;
    h.meta_db("local-pg", DbEvent::Databases(Ok(vec!["datarig".into(), "sales".into()])));
    let sales = |h: &mut Harness, ev: DbEvent| {
        let id = h.app.conns.aux(p, "sales").expect("its session").id;
        h.app.on_app_event(AppEvent::Db { target: EventTarget::Aux(id), generation: id, ev });
    };
    h.goto("sales");
    h.keys("l");
    sales(&mut h, DbEvent::Connected);
    sales(&mut h, DbEvent::Schemas(Ok(vec!["depot".into()])));
    h.goto("depot");
    h.sent();
    h.keys("l");
    let sent = h.sent();
    assert!(
        matches!(&sent[..], [DbCommand::LoadObjects { .. }, DbCommand::LoadRoutines { schema }] if schema == "depot"),
        "{sent:?}"
    );
    sales(&mut h, DbEvent::Objects { schema: "depot".into(), result: Ok(SchemaObjects::default()) });
    sales(&mut h, DbEvent::Routines { schema: "depot".into(), result: Ok(routines(&["restock"], &[])) });
    h.goto("Procedures (1)");
    h.keys("l");
    h.goto("restock");
    h.sent();
    h.key(KeyCode::Enter);
    let object = DdlObject::Routine { schema: "depot".into(), name: "restock".into(), kind: RoutineKind::Procedure };
    only_ddl(&h.sent(), &object);
    assert_eq!(h.app.tab().kind, TabKind::Ddl);
    assert_eq!(h.app.tab().context.database.as_deref(), Some("sales"));
}

/// What acts on tables says it has nothing on a routine or a group of them, and sends nothing;
/// a console opens in its schema.
#[test]
fn table_actions_do_not_take_a_routine_for_one() {
    for row in ["Procedures", "close_month"] {
        let mut h = shop(Lang::En);
        h.goto("Procedures");
        h.keys("l");
        h.goto(row);
        let tabs = h.app.tabs.len();
        for key in ["E", "F"] {
            h.app.transient = None;
            h.keys(key);
            assert!(h.app.transient.is_some(), "{row}, {key}: said");
            assert!(h.sent().is_empty(), "{row}, {key}");
            assert_eq!(h.app.tabs.len(), tabs, "{row}, {key}");
        }
        h.keys("O");
        assert_eq!(h.app.tab().context.schema.as_deref(), Some("shop"), "{row}: a console there");
    }
}

/// The server does not give the definition: said in the tab, never an empty text.
#[test]
fn a_definition_not_given_is_said() {
    let mut h = shop(Lang::En);
    h.goto("Functions");
    h.keys("l");
    h.goto("order_total");
    h.key(KeyCode::Enter);
    let id = h.app.tab().doc.ddl.as_ref().and_then(|d| d.request).expect("asked");
    h.db(DbEvent::Ddl { id, result: Err(DbError::DefinitionNotGiven) });
    assert!(h.screen(120, 40).contains("the server gives no text of its definition"), "{}", h.screen(120, 40));
}

/// Routines that cannot be read leave the tables as they are and say why; `r` there asks for
/// both again. A schema is empty only once both answers say so.
#[test]
fn routines_fail_apart_from_the_tables() {
    let mut h = on_shop(Lang::En);
    h.keys("l");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects()) });
    h.db(DbEvent::Routines { schema: "shop".into(), result: Err(DbError::Locked) });
    let rows = tree(&h);
    assert_eq!(rows[6], "    order_summary");
    assert!(rows[7].starts_with("  (procedures and functions can't be read: "), "{rows:?}");
    h.goto("(procedures");
    assert!(h.status(200, 40).contains("another session"), "the reason whole: {}", h.status(200, 40));
    h.sent();
    h.keys("r");
    let sent = h.sent();
    assert!(matches!(&sent[..], [DbCommand::LoadObjects { .. }, DbCommand::LoadRoutines { .. }]), "{sent:?}");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(SchemaObjects::default()) });
    assert_eq!(tree(&h), ["hr", "shop", "  Loading…"], "not empty yet");
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(SchemaRoutines::default()) });
    assert_eq!(tree(&h), ["hr", "shop", "  (empty)"]);
}

/// Tables that cannot be read leave the routines as they are: listed, opened and found by `/`.
#[test]
fn the_tables_fail_apart_from_the_routines() {
    let mut h = on_shop(Lang::En);
    h.keys("l");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Err(DbError::Locked) });
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(routines(&["close_month"], &[])) });
    let rows = tree(&h);
    assert_eq!((rows.len(), rows[3].as_str()), (4, "  Procedures (1)"), "{rows:?}");
    h.keys("/");
    h.type_text("close");
    assert_eq!(tree(&h), ["shop", "  Procedures (1)", "    close_month"]);
    h.key(KeyCode::Enter);
    h.goto("close_month");
    h.sent();
    h.key(KeyCode::Enter);
    only_ddl(&h.sent(), &procedure("close_month"));
}

/// Routines another session's schema change holds are counted, on the closed group too.
#[test]
fn routines_being_changed_are_counted() {
    let mut h = shop(Lang::En);
    let r = SchemaRoutines {
        changing: ChangingRoutines { procedures: 0, functions: 2 },
        ..routines(&["close_month"], &["order_total"])
    };
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(r) });
    assert_eq!(tree(&h)[7..], ["  Procedures (1)", "  Functions (1) ⟳ 2"]);
    h.goto("Functions");
    h.keys("l");
    assert_eq!(tree(&h)[9..], ["    order_total", "    ⟳ 2 changing"]);
    h.goto("2 changing");
    assert!(h.status(200, 40).contains("2 objects being changed by another session"), "{}", h.status(200, 40));
}

/// `/` finds a routine by a part of its name, its closed group shown open; nothing is asked.
#[test]
fn the_filter_finds_routines() {
    let mut h = shop(Lang::En);
    h.keys("/");
    h.type_text("order");
    assert_eq!(
        tree(&h),
        [
            "shop",
            "  Tables",
            "    orders",
            "  Views",
            "    order_summary",
            "  Procedures (2)",
            "    archive_orders",
            "  Functions (1)",
            "    order_total"
        ]
    );
    h.key(KeyCode::Enter);
    h.goto("archive_orders");
    h.sent();
    h.key(KeyCode::Enter);
    only_ddl(&h.sent(), &procedure("archive_orders"));
}

/// A driver without routines is asked for none, and no group shows.
#[test]
fn a_driver_without_routines_shows_no_group() {
    let mut h = Harness::connected(Lang::En);
    h.app.focus = Focus::Tree;
    h.goto("shop");
    h.sent();
    h.keys("l");
    let sent = h.sent();
    assert!(matches!(&sent[..], [DbCommand::LoadObjects { .. }]), "{sent:?}");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects()) });
    assert!(h.rows().iter().all(|r| !r.contains("Procedures") && !r.contains("Loading")), "{:?}", h.rows());
}

/// In both languages.
#[test]
fn the_groups_in_both_languages() {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = shop(lang);
        h.goto("(2)");
        h.keys("l");
        assert_screen!(
            format!("explorer_routines_langs_{}_120x40", if lang == Lang::En { "en" } else { "ko" }),
            lang,
            h.draw(120, 40)
        );
    }
}
