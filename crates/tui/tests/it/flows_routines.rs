//! Procedures and functions in the explorer (#765): groups of their own under a schema, closed at
//! first, with a count. A routine only shows its definition: nothing opens a table tab, reads a
//! structure or runs it. Its schema's tables never wait for it, nor fail with it.

use crate::common;

use common::*;
use datarig_core::driver::ddl::{DdlObject, DdlSource, RoutineKind};
use datarig_core::driver::{
    ChangingRoutines, DbCommand, DbError, DbEvent, Routine, SchemaObjects, SchemaRoutines, Signature,
};
use datarig_i18n::Lang;
use datarig_tui::app::{AppEvent, EventTarget, Focus, TabKind};
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::sync::atomic::Ordering;

fn routines(procedures: &[&str], functions: &[&str]) -> SchemaRoutines {
    let list = |names: &[&str]| names.iter().map(|n| Routine { name: n.to_string(), ..Default::default() }).collect();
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
    DdlObject::Routine { schema: "shop".into(), name: name.into(), kind: RoutineKind::Procedure, args: None }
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
    let object =
        DdlObject::Routine { schema: "depot".into(), name: "restock".into(), kind: RoutineKind::Procedure, args: None };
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

/// A function as PostgreSQL's driver reads it: its argument types as the path writes them, its
/// arguments with their names, its result, and the extension it belongs to.
fn function(name: &str, types: &[&str], arguments: &str, result: &str, extension: Option<&str>) -> Routine {
    let args = types.iter().map(|t| if t.contains('.') { t.to_string() } else { format!("pg_catalog.{t}") }).collect();
    Routine {
        name: name.into(),
        signature: Some(Signature {
            types: types.iter().map(|t| t.to_string()).collect(),
            args,
            arguments: arguments.into(),
            result: Some(result.into()),
        }),
        extension: extension.map(str::to_string),
    }
}

/// `shop`'s functions open: three overloads of `area`, two with long names, one without an
/// overload, and two of an extension.
fn overloads() -> Harness {
    let mut h = shop(Lang::En);
    let window = "calculate_expected_arrival_window";
    let (two, three) = (["integer", "timestamp with time zone"], ["integer", "timestamp with time zone", "numeric"]);
    let functions = vec![
        function("area", &["double precision"], "r double precision", "double precision", None),
        function("area", &["integer", "integer"], "w integer, h integer", "integer", None),
        function("area", &["shop.box"], "b shop.box", "integer", None),
        function(window, &two, "ferry integer, leaves timestamp with time zone", "tstzrange", None),
        function(window, &three, "ferry integer, leaves timestamp with time zone, tide numeric", "tstzrange", None),
        function("price_of_lantern", &["bigint", "text[]"], "id bigint, tags text[]", "numeric", None),
        function("crypt", &["text", "text"], "text, text", "text", Some("pgcrypto")),
        function("ltree_in", &["cstring"], "cstring", "shop.ltree", Some("ltree")),
    ];
    let r = SchemaRoutines { functions, ..Default::default() };
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(r) });
    h.goto("Functions (6)");
    h.keys("l");
    h
}

/// The explorer's line of each routine shown at `w` columns, without its indentation.
fn lines(h: &mut Harness, w: u16) -> Vec<String> {
    let screen = h.draw(w, 40);
    let area = h.app.explorer.area;
    (area.y..area.y + area.height)
        .map(|y| row_text(screen.backend().buffer(), y).chars().skip(1).take(area.width as usize).collect::<String>())
        .skip_while(|l| !l.contains("Functions ("))
        .skip(1)
        .take_while(|l| l.starts_with("          "))
        .map(|l| l.trim().to_string())
        .take_while(|l| !l.is_empty())
        .collect()
}

/// Overloads are told apart by their argument types, short and without the schema where it is
/// theirs; in a narrow explorer the types of a function without an overload go whole, an
/// overload keeps a part of its name and of its types. The status bar has the whole.
#[test]
fn overloads_show_their_argument_types() {
    let mut h = overloads();
    h.draw(300, 40);
    for _ in 0..40 {
        h.keys(" >");
        h.draw(300, 40);
    }
    let wide = lines(&mut h, 300);
    let window = "calculate_expected_arrival_window";
    assert_eq!(
        wide,
        [
            "area(float8)".to_string(),
            "area(int, int)".to_string(),
            "area(box)".to_string(),
            format!("{window}(int, timestamptz)"),
            format!("{window}(int, timestamptz, numeric)"),
            "price_of_lantern(bigint, text[])".to_string(),
            "▸ Extensions (2)".to_string(),
        ]
    );
    let mut h = overloads();
    let narrow = lines(&mut h, 120);
    assert_eq!(narrow[..3], wide[..3]);
    assert!(narrow[3] != narrow[4] && narrow[3].contains('…') && narrow[3].contains("("), "{narrow:?}");
    assert_eq!(narrow[5], "price_of_lantern");
    h.goto("area(int, int)");
    let status = h.status(160, 40);
    assert!(status.contains("area(w integer, h integer) → integer"), "{status}");
    assert_screen!("explorer_overloads_en_120x40", Lang::En, h.draw(120, 40));
    assert_screen!("explorer_overloads_en_80x24", Lang::En, h.draw(80, 24));
}

/// `Enter` asks for the overload under the cursor, by its types: each opens a tab of its own.
#[test]
fn each_overload_opens_its_own_definition() {
    let mut h = overloads();
    for (line, args) in [("area(int, int)", vec!["pg_catalog.integer"; 2]), ("area(box)", vec!["shop.box"])] {
        let tabs = h.app.tabs.len();
        h.goto(line);
        h.sent();
        h.key(KeyCode::Enter);
        let object = DdlObject::Routine {
            schema: "shop".into(),
            name: "area".into(),
            kind: RoutineKind::Function,
            args: Some(args.iter().map(|a| a.to_string()).collect()),
        };
        only_ddl(&h.sent(), &object);
        assert_eq!(h.app.tabs.len(), tabs + 1, "{line}");
    }
}

/// Functions of extensions are in a group of their own at the end, closed at first and counted
/// apart; the status bar names the extensions, and `/` finds them with it open.
#[test]
fn functions_of_extensions_are_apart() {
    let mut h = overloads();
    let own = tree(&h).len();
    h.goto("Extensions (2)");
    assert!(h.status(160, 40).contains("Extensions (2): ltree, pgcrypto"), "{}", h.status(160, 40));
    h.sent();
    h.keys("l");
    assert!(h.sent().is_empty(), "read already");
    assert_eq!(tree(&h)[own..], ["      crypt", "      ltree_in"]);
    h.keys("jh");
    assert!(h.explorer_line().contains("Extensions (2)"), "{}", h.explorer_line());
    h.keys("h/");
    h.type_text("crypt");
    assert_eq!(tree(&h), ["shop", "  Functions (6)", "    Extensions (2)", "      crypt"]);
}

/// `shop` with functions of extensions alone, as PostgreSQL's `public` often is.
fn of_extensions_alone(lang: Lang) -> Harness {
    let mut h = shop(lang);
    let functions = (0..85).map(|n| function(&format!("f{n:02}"), &[], "", "text", Some("pgcrypto"))).collect();
    let r = SchemaRoutines { functions, ..Default::default() };
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(r) });
    h
}

/// A group without a function of the schema's own says how many come from extensions, never a
/// `0` that reads as nothing there; shorter as the explorer is narrower, whole in the status bar.
#[test]
fn a_group_of_extensions_alone_counts_them() {
    let mut h = of_extensions_alone(Lang::En);
    assert_eq!(tree(&h).last().unwrap(), "  Functions (85 from extensions)");
    h.goto("Functions");
    assert!(h.status(160, 40).contains("Functions (85 from extensions): pgcrypto"), "{}", h.status(160, 40));
    let shown = |h: &mut Harness, w, rows| {
        let screen = h.draw(w, rows);
        let area = h.app.explorer.area;
        (area.y..area.y + area.height)
            .map(|y| {
                row_text(screen.backend().buffer(), y).chars().skip(1).take(area.width as usize).collect::<String>()
            })
            .find(|l| l.contains("85"))
            .map(|l| l.trim().to_string())
            .expect("the group")
    };
    assert_eq!(shown(&mut h, 120, 40), "▸ Functio… (85 ext.)");
    assert_eq!(shown(&mut h, 80, 24), "▸ Funct… (+85)");
    assert_screen!("explorer_extensions_alone_en_120x40", Lang::En, h.draw(120, 40));
    assert_screen!("explorer_extensions_alone_en_80x24", Lang::En, h.draw(80, 24));
    h.keys("l");
    assert_eq!(tree(&h).last().unwrap(), "    Extensions (85)");
    let mut h = of_extensions_alone(Lang::Ko);
    h.goto("85");
    assert!(shown(&mut h, 120, 40).contains("85") && shown(&mut h, 80, 24).contains("85"), "whole at every width");
    assert_screen!("explorer_extensions_alone_ko_120x40", Lang::Ko, h.draw(120, 40));
    assert_screen!("explorer_extensions_alone_ko_80x24", Lang::Ko, h.draw(80, 24));
}
