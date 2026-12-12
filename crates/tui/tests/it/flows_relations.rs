//! The Relations tab: `E` in the explorer (a table, or a schema's list of tables), `E` in the
//! grid, `:relations` and `:erd` open a starting table's links, read from the keys the
//! connection already read (nothing is sent to open one). `Enter` starts again from a link's
//! table, `Backspace`, `[` and `]` walk the earlier starts, `r` reads the keys again. The tab
//! follows its own profile and database, waits for its profile to connect, and comes back with
//! the workspace.

use crate::common;

use common::*;
use datarig_core::driver::keys::{KeyCatalog, Link, LinkState, LinkTarget, Links, TypesAlike};
use datarig_core::driver::{DbCommand, DbError, DbEvent, SchemaObjects, SessionContext, SessionRole};
use datarig_core::workspace::{TabKind as SavedKind, Walk};
use datarig_i18n::Lang;
use datarig_tui::app::relations::{RelationsState, take_graph_builds};
use datarig_tui::app::{AppEvent, EventTarget, Focus};
use datarig_tui::keymap::Ctx;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

const PRODUCTS: u32 = 16_404;

/// A link of `table`'s `columns` to `target`'s first column (its `id`).
fn link(table: u32, columns: Vec<i16>, target: u32, state: LinkState) -> Link {
    Link {
        name: None,
        table,
        columns,
        target: LinkTarget::Id { table: target, columns: vec![1] },
        state,
        types: TypesAlike::BOTH,
    }
}

/// [`shop_keys`] with `products` and the links between them, as PostgreSQL's catalogue reads
/// them: orders → users, order_items → orders and → products.
fn shop_links() -> KeyCatalog {
    let mut k = shop_keys();
    k.add_table(PRODUCTS, "shop", "products", [(1, "id".to_string()), (2, "name".to_string())]);
    k.set_links(Links::Read(vec![
        link(ORDERS, vec![2], USERS, LinkState::Enforced),
        link(ORDER_ITEMS, vec![1], ORDERS, LinkState::Enforced),
        link(ORDER_ITEMS, vec![3], PRODUCTS, LinkState::Enforced),
    ]));
    k.set_every_table();
    k
}

/// Connected with [`shop_links`] read, the explorer focused on `shop`, its tables listed;
/// nothing sent left over.
fn shop_open() -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_links())));
    h.key(KeyCode::BackTab); // editor -> explorer
    h.keys("jjjj"); // profile -> its database -> analytics -> public -> shop
    h.key(KeyCode::Char('l'));
    let objects = SchemaObjects {
        tables: vec!["order_items".into(), "orders".into(), "products".into(), "users".into()],
        views: vec!["order_summary".into()],
        ..Default::default()
    };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.sent();
    h
}

/// `shop.orders` open in its Relations tab from the explorer.
fn orders_open() -> Harness {
    let mut h = shop_open();
    h.goto("orders");
    h.keys("E");
    h
}

fn start(h: &Harness) -> String {
    h.app.tab().doc.relations.as_ref().expect("a Relations tab").start.label()
}

fn state(h: &Harness) -> RelationsState {
    h.app.relations_state(h.app.tab())
}

/// `E` on a table opens its Relations tab with the focus, sending nothing: the start, when the
/// keys were read, its card with the tables it references and those that reference it.
/// `Esc` goes back to the explorer, and `E` again goes to the same tab.
#[test]
fn e_on_a_table_opens_its_links_and_sends_nothing() {
    let mut h = orders_open();
    assert!(h.sent().is_empty(), "the keys were read: nothing is sent");
    assert!(h.app.tab().is_relations());
    assert_eq!(start(&h), "shop.orders");
    assert_eq!(h.app.focus, Focus::Results);
    assert_eq!(h.app.key_context(), Ctx::Relations);
    assert_eq!(state(&h), RelationsState::Shown);
    let screen = h.screen(120, 40);
    for want in [
        "relations · orders ×",
        "Start: shop.orders    Columns: keys only (c)    Read: 14:03 (r)",
        "╭ users ",
        "╔ orders ",
        "╭ order_items ",
        "orders: the starting table · its 2 links lit",
    ] {
        assert!(screen.contains(want), "{want:?} in\n{screen}");
    }
    assert!(!screen.contains("Links from tables you cannot see"), "every table is in the keys: {screen}");
    assert!(h.status(120, 40).contains(" │ shop.orders "), "the start in the status bar: {}", h.status(120, 40));
    let tabs = h.app.tabs.len();
    h.key(KeyCode::Esc);
    assert_eq!(h.app.focus, Focus::Tree);
    h.keys("E");
    assert_eq!(h.app.tabs.len(), tabs, "the same tab");
    assert!(h.sent().is_empty());
}

/// `E` on a schema lists its tables, the most linked first; the one picked is the start.
#[test]
fn e_on_a_schema_asks_for_the_starting_table() {
    let mut h = shop_open();
    h.keys("E");
    let items: Vec<String> =
        h.app.overlays.chooser().expect("the list of tables").items.iter().map(|i| i.1.clone()).collect();
    assert_eq!(items, ["order_items · 2 links", "orders · 2 links", "products · 1 link", "users · 1 link"]);
    assert!(h.screen(120, 40).contains("Start from which table?"));
    h.keys("jj");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_relations());
    assert_eq!(start(&h), "shop.products");
    let screen = h.screen(120, 40);
    assert!(screen.contains("╔ products ") && screen.contains("╭ order_items "), "{screen}");
    assert!(h.sent().is_empty());
}

/// `E` in a table tab's grid: its table.
#[test]
fn e_in_a_table_tabs_grid_starts_from_its_table() {
    let mut h = shop_open();
    h.goto("users");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    h.app.focus = Focus::Results;
    h.sent();
    h.keys("E");
    assert!(h.app.tab().is_relations());
    assert_eq!(start(&h), "shop.users");
    assert!(h.sent().is_empty());
}

/// `E` in a result's grid: the table the cursor's column comes from; a column of no table is
/// said.
#[test]
fn e_in_a_results_grid_starts_from_the_columns_table() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(shop_links())));
    h.app.run(vec!["SELECT o.user_id, 1 AS one FROM shop.orders o".into()]);
    let columns = Some(vec![meta_from("user_id", "int8", true, ORDERS, 2), meta("one", "int4", true, false)]);
    let rows = vec![vec![Some("7".into()), Some("1".into())]];
    h.db(DbEvent::Page { id: 1, columns, rows, more: false, elapsed: std::time::Duration::ZERO });
    h.app.focus = Focus::Results;
    h.sent();
    h.keys("lE");
    assert!(!h.app.tab().is_relations(), "a column of no table");
    assert!(h.status(120, 40).contains("This column does not come from a table the keys know"));
    h.keys("hE");
    assert!(h.app.tab().is_relations());
    assert_eq!(start(&h), "shop.orders");
    assert!(h.sent().is_empty());
}

/// `:relations schema.table` and its alias `:erd`; a name the keys do not have is said on the
/// command line; without a name, the table tab's table.
#[test]
fn the_relations_command_and_its_alias() {
    let mut h = shop_open();
    h.goto("users");
    h.key(KeyCode::Enter);
    h.app.focus = Focus::Results;
    h.sent();
    h.command("relations");
    assert_eq!(start(&h), "shop.users", "the table tab's table");
    h.command("relations shop.orders");
    assert_eq!(start(&h), "shop.orders");
    h.command("erd SHOP.users");
    assert!(h.cmdline().is_some_and(|c| c.error.is_some()), "names compare exactly on PostgreSQL");
    h.key(KeyCode::Esc);
    let tabs = h.app.tabs.len();
    h.command("erd shop.users");
    assert_eq!(start(&h), "shop.users");
    assert_eq!(h.app.tabs.len(), tabs, "the open tab of the same start");
    h.command("relations shop.nope");
    let screen = h.screen(120, 40);
    assert!(screen.contains("No table shop.nope among the keys read"), "{screen}");
    h.key(KeyCode::Esc);
    assert!(h.sent().is_empty());
}

/// `Enter` starts again from the focused card's table; `Backspace` and `[` go back, `]`
/// forward; a new start drops the starts gone back from; nothing to go to is said.
#[test]
fn enter_backspace_and_brackets_walk_the_starts() {
    let mut h = orders_open();
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.orders", "the starting card: nothing to do");
    h.keys("l");
    assert!(h.screen(120, 40).contains("order_items.order_id → orders.id"), "{}", h.screen(120, 40));
    h.keys("hh");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.users");
    assert!(h.screen(120, 40).contains("╔ users "), "{}", h.screen(120, 40));
    h.keys("l");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.orders");
    h.key(KeyCode::Backspace);
    assert_eq!(start(&h), "shop.users");
    h.keys("[");
    assert_eq!(start(&h), "shop.orders");
    h.keys("[");
    assert_eq!(start(&h), "shop.orders");
    assert!(h.status(120, 40).contains("No earlier start"));
    h.keys("]");
    assert_eq!(start(&h), "shop.users");
    h.keys("]");
    assert_eq!(start(&h), "shop.orders");
    h.keys("]");
    assert!(h.status(120, 40).contains("No later start"));
    // A new start from an earlier one: nothing left to go forward to.
    h.keys("[");
    h.keys("l");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.orders");
    let r = h.app.tab().doc.relations.clone().unwrap();
    assert_eq!(r.back.iter().map(|t| t.label()).collect::<Vec<_>>(), ["shop.orders", "shop.users"]);
    assert!(r.forward.is_empty());
    assert!(h.sent().is_empty(), "walking sends nothing");
}

/// `r` reads the keys again (the explorer's refresh reads the same); a lock and a failure are
/// said with `r`; a start that is gone after a read is said, not a panic.
#[test]
fn r_reads_again_and_says_what_came() {
    let mut h = orders_open();
    h.keys("r");
    assert!(matches!(h.sent().as_slice(), [DbCommand::LoadKeys]));
    assert_eq!(state(&h), RelationsState::Reading);
    assert!(h.screen(120, 40).contains("Reading the keys…"));
    h.db(DbEvent::Keys(Err(DbError::Locked)));
    assert_eq!(state(&h), RelationsState::Locked);
    assert!(h.screen(160, 40).contains("nothing was read. r tries again"), "{}", h.screen(160, 40));
    h.keys("r");
    h.db(DbEvent::Keys(Err(DbError::Server("ERROR: permission denied for schema shop".into()))));
    let screen = h.screen(160, 40);
    assert!(screen.contains("The relations could not be read: ERROR: permission denied for schema shop"), "{screen}");
    h.keys("r");
    let mut k = shop_links();
    k.set_links(Links::Read(Vec::new()));
    let mut gone = KeyCatalog::default();
    gone.add_table(USERS, "shop", "users", [(1, "id".to_string())]);
    gone.set_links(Links::Read(Vec::new()));
    h.db(DbEvent::Keys(Ok(gone)));
    let screen = h.screen(120, 40);
    assert!(screen.contains("shop.orders is not among the tables read"), "{screen}");
    h.key(KeyCode::Enter);
    h.keys("jk");
    assert_eq!(start(&h), "shop.orders");
    h.keys("r");
    h.db(DbEvent::Keys(Ok(k)));
    assert!(h.screen(120, 40).contains("No table references it, and it references none"));
}

/// Answers that are not the tab's never reach it: one of an earlier connection, and one of
/// another database than the tab's (each database has its own metadata session).
#[test]
fn answers_of_another_connection_or_database_are_not_the_tabs() {
    let mut h = orders_open();
    let p = h.app.profiles[0].id;
    let generation = h.app.conns.get(p).unwrap().generation;
    h.keys("r");
    h.sent();
    let ev = DbEvent::Keys(Ok(KeyCatalog::default()));
    let old = AppEvent::Db { target: EventTarget::Meta(p), generation: generation.wrapping_sub(1), ev };
    h.app.on_app_event(old);
    assert_eq!(state(&h), RelationsState::Reading, "an earlier connection's answer is dropped");
    h.db(DbEvent::Keys(Ok(shop_links())));
    assert_eq!(state(&h), RelationsState::Shown);

    // A tab in database `sales`: its own session reads its keys.
    h.app.dispatch(datarig_tui::app::action::Action::NewTab);
    h.app.tab_mut().context = SessionContext { database: Some("sales".into()), schema: None };
    h.sent();
    h.command("relations shop.orders");
    let aux = h.roles().iter().rposition(|r| *r == SessionRole::Meta).unwrap();
    assert_ne!(aux, 0, "a metadata session of its own");
    assert!(h.sent().is_empty(), "the new session reads the keys by itself");
    assert_eq!(state(&h), RelationsState::Reading);
    let screen = h.screen(120, 40);
    assert!(screen.contains("Start: sales.shop.orders"), "{screen}");
    h.db(DbEvent::Keys(Ok(KeyCatalog::default())));
    assert_eq!(state(&h), RelationsState::Reading, "the profile's own database is not the tab's");
    let a = h.app.conns.aux(p, "sales").expect("an aux session").id;
    h.app.on_app_event(AppEvent::Db {
        target: EventTarget::Aux(a),
        generation: a,
        ev: DbEvent::Keys(Ok(shop_links())),
    });
    assert_eq!(state(&h), RelationsState::Shown);
    assert!(h.screen(120, 40).contains("Start: sales.shop.orders    Columns: keys only (c)    Read: 14:03"));
}

/// A catalogue without links says the connection does not read them; one of only the tables
/// the user may see, with links checked on the writes of sessions with checks on (as MySQL's
/// reads), says each note once.
#[test]
fn what_the_keys_cannot_tell_is_said_once() {
    let mut h = Harness::connected(Lang::En);
    let mut k = shop_links();
    k.set_links(Links::NotRead);
    h.db(DbEvent::Keys(Ok(k)));
    h.command("relations shop.orders");
    assert_eq!(state(&h), RelationsState::Unsupported);
    assert!(h.screen(120, 40).contains("This connection does not read the links between tables"));
    let mut k = KeyCatalog::default();
    k.add_table(USERS, "shop", "users", [(1, "id".to_string())]);
    k.add_table(ORDERS, "shop", "orders", [(1, "id".to_string()), (2, "user_id".to_string())]);
    k.set_links(Links::Read(vec![
        link(ORDERS, vec![2], USERS, LinkState::CheckedOnWrite),
        Link {
            name: None,
            table: ORDERS,
            columns: vec![2],
            target: LinkTarget::Named { schema: "shop".into(), table: "gone".into(), columns: vec!["id".into()] },
            state: LinkState::CheckedOnWrite,
            types: TypesAlike::BOTH,
        },
    ]));
    h.keys("r");
    h.db(DbEvent::Keys(Ok(k)));
    let screen = h.screen(120, 40);
    for want in ["3 notes: Links from tables you cannot see are not known", "╰ cannot see or missing "] {
        assert_eq!(screen.matches(want).count(), 1, "{want:?} once in\n{screen}");
    }
    let notes = h.app.relations_boxes().expect("cards and lines").notes;
    for want in [
        "Links from tables you cannot see are not known",
        "Rows written while foreign key checks were off are not checked again",
    ] {
        assert_eq!(notes.iter().filter(|n| *n == want).count(), 1, "{want:?} once in {notes:?}");
    }
    h.keys("hj");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.orders", "not a table to start from");
    assert!(h.status(120, 40).contains("not a table among the keys read"));
}

/// A tab whose profile is not connected says so and how to connect it; `r` connects it, and the
/// tab says it is connecting until it is; the keys come with the connection.
#[test]
fn the_tab_waits_for_its_profile() {
    let mut h = orders_open();
    let p = h.app.profiles[0].id;
    h.app.dispatch(datarig_tui::app::action::Action::DisconnectCurrent);
    if h.overlay_kind().is_some() {
        h.keys("y");
    }
    assert!(!h.app.conns.is_connected(p));
    assert_eq!(state(&h), RelationsState::NotConnected);
    assert!(h.screen(120, 40).contains("local-pg is not connected: r connects it and reads the relations"));
    h.sent();
    h.app.focus = Focus::Results;
    h.keys("r");
    assert_eq!(state(&h), RelationsState::Connecting);
    assert!(h.screen(120, 40).contains("Connecting…"));
    h.db(DbEvent::Connected);
    assert_eq!(state(&h), RelationsState::Reading);
    assert!(h.sent().iter().all(|c| !matches!(c, DbCommand::LoadKeys)), "the keys come with the connection");
    h.db(DbEvent::Keys(Ok(shop_links())));
    assert_eq!(state(&h), RelationsState::Shown);
}

/// The tab comes back with the workspace (its profile, database, start and walk) and after a
/// close (`Space t u`); after a restart it says its profile is not connected and connects
/// nothing until `r`.
#[test]
fn the_tab_comes_back_with_the_workspace() {
    use datarig_core::paths::Paths;
    use datarig_core::secret::{MemoryStore, SecretStore};
    use datarig_tui::app::Startup;
    use std::sync::Arc;
    let mut h = orders_open();
    h.keys("h");
    h.key(KeyCode::Enter);
    let saved = h.app.workspace_state();
    let tab = saved.tabs.iter().find(|t| t.kind == SavedKind::Relations).expect("saved");
    assert_eq!(tab.table, Some(("shop".into(), "users".into())));
    assert_eq!(tab.walk, Some(Walk { back: vec![("shop".into(), "orders".into())], forward: Vec::new() }));
    h.ctrl('w');
    h.key_mod(KeyCode::Char(' '), KeyModifiers::NONE);
    h.keys("tu");
    assert_eq!(start(&h), "shop.users");
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().back.len(), 1);

    let dir = std::env::temp_dir().join(format!("datarig-relations-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = test_db_config();
    let launch = || {
        let (mut app, clock) = new_app_with_clock(&cfg, Lang::En);
        let store = Arc::new(MemoryStore::new());
        app.set_secret_store(store.clone() as Arc<dyn SecretStore>);
        app.set_paths(Paths { data: None, state: Some(dir.clone()) });
        let mut h = Harness { app, cancelled: Default::default(), driver: FakeDriver::default(), store, clock }
            .with_fake_driver();
        h.app.launch(Startup::Normal);
        h
    };
    let mut h = launch();
    h.explore("local-pg");
    h.key(KeyCode::Enter);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Keys(Ok(shop_links())));
    h.command("relations shop.orders");
    h.keys("h");
    h.key(KeyCode::Enter);
    h.app.dispatch(datarig_tui::app::action::Action::Quit);
    drop(h);

    let mut h = relaunch(&dir, launch);
    let i = h.app.tabs.iter().position(|t| t.is_relations()).expect("the Relations tab is back");
    h.app.tabs.activate(i);
    assert_eq!(start(&h), "shop.users");
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().back[0].label(), "shop.orders");
    h.app.focus = Focus::Results;
    h.keys("j");
    assert_eq!(state(&h), RelationsState::NotConnected, "shown, it connects nothing by itself");
    assert!(h.screen(120, 40).contains("local-pg is not connected: r connects it"));
    assert!(h.roles().is_empty(), "no session opened by itself");
    h.keys("r");
    assert_eq!(state(&h), RelationsState::Connecting);
    assert!(h.screen(120, 40).contains("Connecting…"));
    h.db(DbEvent::Connected);
    h.db(DbEvent::Keys(Ok(shop_links())));
    assert_eq!(state(&h), RelationsState::Shown);
    assert!(h.screen(120, 40).contains("╭ orders "), "{}", h.screen(120, 40));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The tab in each of its states, at 120x40 and 80x24.
#[test]
fn snapshots_of_each_state() {
    let shot = |h: &mut Harness, name: &str| {
        assert_screen!(format!("relations_{name}_en_120x40"), Lang::En, h.draw(120, 40));
        assert_screen!(format!("relations_{name}_en_80x24"), Lang::En, h.draw(80, 24));
    };
    let mut h = orders_open();
    shot(&mut h, "shown");
    h.keys("r");
    shot(&mut h, "reading");
    h.db(DbEvent::Keys(Err(DbError::Locked)));
    shot(&mut h, "locked");
    h.keys("r");
    h.db(DbEvent::Keys(Err(DbError::Server("ERROR: permission denied for schema shop".into()))));
    shot(&mut h, "failed");
    h.keys("r");
    let mut k = shop_links();
    k.set_links(Links::NotRead);
    h.db(DbEvent::Keys(Ok(k)));
    shot(&mut h, "unsupported");
    h.keys("r");
    let mut k = KeyCatalog::default();
    k.add_table(USERS, "shop", "users", [(1, "id".to_string())]);
    k.add_table(ORDERS, "shop", "orders", [(1, "id".to_string()), (2, "user_id".to_string())]);
    k.set_links(Links::Read(vec![link(ORDERS, vec![2], USERS, LinkState::CheckedOnWrite)]));
    h.db(DbEvent::Keys(Ok(k)));
    shot(&mut h, "notes");
    let mut k = KeyCatalog::default();
    k.set_links(Links::Read(Vec::new()));
    h.keys("r");
    h.db(DbEvent::Keys(Ok(k)));
    shot(&mut h, "missing");
    h.app.dispatch(datarig_tui::app::action::Action::DisconnectCurrent);
    if h.overlay_kind().is_some() {
        h.keys("y");
    }
    shot(&mut h, "not_connected");
    h.app.focus = Focus::Results;
    h.keys("r");
    shot(&mut h, "connecting");
}

/// A tab of another database whose profile is not connected: one `r` connects the profile,
/// then opens that database's own session, which reads its keys; the tab shows them.
#[test]
fn r_on_another_database_reads_its_keys_once_the_profile_connects() {
    let mut h = Harness::connected(Lang::En);
    let p = h.app.profiles[0].id;
    h.app.tab_mut().context = SessionContext { database: Some("sales".into()), schema: None };
    h.command("relations shop.orders");
    let a = h.app.conns.aux(p, "sales").expect("an aux session").id;
    h.app.on_app_event(AppEvent::Db {
        target: EventTarget::Aux(a),
        generation: a,
        ev: DbEvent::Keys(Ok(shop_links())),
    });
    assert_eq!(state(&h), RelationsState::Shown);
    h.app.dispatch(datarig_tui::app::action::Action::DisconnectCurrent);
    if h.overlay_kind().is_some() {
        h.keys("y");
    }
    assert_eq!(state(&h), RelationsState::NotConnected);
    h.app.focus = Focus::Results;
    let sessions = h.roles().len();
    h.keys("r");
    assert_eq!(state(&h), RelationsState::Connecting);
    h.db(DbEvent::Connected);
    let roles = h.roles();
    assert!(roles[sessions..].contains(&SessionRole::Meta), "the database's own session opens: {roles:?}");
    let a = h.app.conns.aux(p, "sales").expect("an aux session").id;
    assert!(h.app.conns.aux(p, "sales").is_some_and(|x| x.session.is_some()));
    h.app.on_app_event(AppEvent::Db {
        target: EventTarget::Aux(a),
        generation: a,
        ev: DbEvent::Keys(Ok(shop_links())),
    });
    assert_eq!(state(&h), RelationsState::Shown, "after one r");
    assert!(h.screen(120, 40).contains("╭ users "));
}

/// `:relations` reads the name as SQL writes it in the tab's dialect: quoted parts are
/// unquoted (a dot inside quotes belongs to the name), bare ones compare by the keys' rule.
#[test]
fn the_command_reads_quoted_names() {
    let mut h = Harness::connected(Lang::En);
    let mut k = KeyCatalog::default();
    k.add_table(1, "public", "Orders", [(1, "id".to_string())]);
    k.add_table(2, "shop.archive", "orders", [(1, "id".to_string())]);
    k.set_links(Links::Read(Vec::new()));
    h.db(DbEvent::Keys(Ok(k)));
    h.command("relations public.\"Orders\"");
    assert_eq!(start(&h), "public.Orders");
    h.command("relations \"shop.archive\".orders");
    assert_eq!(start(&h), "shop.archive.orders");
    h.command("relations public.Orders");
    assert_eq!(start(&h), "public.Orders", "bare: as written, compared exactly on PostgreSQL");
    h.command("relations public.orders");
    assert!(h.screen(120, 40).contains("No table public.orders among the keys read"));
    h.key(KeyCode::Esc);
    h.command("relations \"shop.archive");
    assert!(h.cmdline().is_some_and(|c| c.error.is_some()), "a quote not closed");
}

/// On MySQL the names are quoted with backticks.
#[test]
fn the_command_reads_mysql_backticks() {
    use datarig_core::config::Config;
    use datarig_core::driver::keys::NameRule;
    use datarig_core::profile::ConnectionConfig;
    let driver = FakeDriver::default();
    driver.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut p = ConnectionConfig::test_db();
    (p.name, p.driver) = ("local-maria".into(), "mariadb".into());
    let cfg = Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, Lang::En, driver);
    h.db(DbEvent::Connected);
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::MySql { tables_ignore_case: false });
    k.add_table(1, "shop", "order items", [(1, "id".to_string())]);
    k.set_links(Links::Read(Vec::new()));
    h.meta_db("local-maria", DbEvent::Keys(Ok(k)));
    h.command("relations `shop`.`order items`");
    assert_eq!(start(&h), "shop.order items");
}

/// The graph of the links is built once per read of the keys: the frames and keys after it
/// use the same one, and the next read builds it again, once.
#[test]
fn the_graph_is_built_once_per_read() {
    let mut h = orders_open();
    h.db(DbEvent::Keys(Ok(shop_links())));
    take_graph_builds();
    for keys in ["j", "k", "j"] {
        h.draw(120, 40);
        h.keys(keys);
    }
    h.draw(120, 40);
    assert_eq!(take_graph_builds(), 1);
    h.db(DbEvent::Keys(Ok(shop_links())));
    h.draw(120, 40);
    h.draw(120, 40);
    assert_eq!(take_graph_builds(), 1, "a new read builds it again");
}
