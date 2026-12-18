//! The Relations tab of the table under the editor's cursor: the editor menu's "Relations of
//! <table>" entry, `Space e r` and `:relations` without a name. The name is read in the tab's
//! engine (an alias or a qualified column leads to its table, a WITH query or a keyword to
//! nothing), looked up among the keys already read (nothing is sent), and greyed with the
//! reason when it leads to no table the tab can show. `q` in the tab goes back to the editor.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::keys::{KeyCatalog, Links, NameRule};
use datarig_core::driver::{DbEvent, SessionContext};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::Lang;
use datarig_tui::app::relations::RelationsState;
use datarig_tui::app::{AppEvent, EventTarget, Focus};
use datarig_tui::widgets::editor::Editor;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};

/// Keys of `tables` (schema, name), no links.
fn keys(rule: NameRule, tables: &[(&str, &str)]) -> KeyCatalog {
    let mut k = KeyCatalog::default();
    k.set_names(rule);
    for (i, (schema, name)) in tables.iter().enumerate() {
        k.add_table(i as u32 + 1, schema, name, [(1, "id".to_string())]);
    }
    k.set_links(Links::Read(Vec::new()));
    k.set_every_table();
    k
}

/// A PostgreSQL console on `public` with `public.orders`, `public.customers`, `public."Orders"`
/// and `shop.archive` read; nothing sent left over.
fn pg() -> Harness {
    let mut h = Harness::connected(Lang::En);
    let k = keys(
        NameRule::Exact,
        &[("public", "orders"), ("public", "customers"), ("public", "Orders"), ("shop", "archive")],
    );
    h.db(DbEvent::Keys(Ok(k)));
    h.sent();
    h
}

/// A console of a profile of driver `driver` (database `datarig`), connected, with `keys` read
/// on its metadata session.
fn engine(driver: &str, keys: KeyCatalog) -> Harness {
    let fake = FakeDriver::default();
    fake.mysql.store(matches!(driver, "mysql" | "mariadb"), std::sync::atomic::Ordering::SeqCst);
    let mut p = ConnectionConfig::test_db();
    (p.name, p.driver) = ("local-x".into(), driver.into());
    let cfg = Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, Lang::En, fake);
    h.db(DbEvent::Connected);
    h.meta_db("local-x", DbEvent::Keys(Ok(keys)));
    h.sent();
    h
}

/// The editor holds `text` with its cursor where `|` is (removed), in Normal mode, focused.
fn put(h: &mut Harness, text: &str) {
    let at = text.find('|').expect("a cursor marker");
    let before = &text[..at];
    let row = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap_or_default().chars().count();
    let mut e = Editor::new(&text.replacen('|', "", 1));
    (e.row, e.col) = (row, col);
    h.app.tab_mut().editor = e;
    h.app.focus = Focus::Editor;
    h.draw(120, 30);
}

/// The editor menu's Relations entry for `text`: its label and keys when it can run, else
/// `Err` with the label and the few words that say why.
fn entry(h: &mut Harness, text: &str) -> Result<(String, String), (String, String)> {
    put(h, text);
    h.keys("  ");
    let found = |rows: Vec<(datarig_i18n::Localized, String)>| {
        rows.into_iter().map(|(l, k)| (l.to_string(), k)).find(|(l, _)| l.starts_with("Relations"))
    };
    let on = found(h.app.menu_rows());
    let off = found(h.app.menu_dimmed_rows());
    h.key(KeyCode::Esc);
    match (on, off) {
        (Some(on), None) => Ok(on),
        (None, Some(off)) => Err(off),
        other => panic!("{text}: {other:?}"),
    }
}

/// The label of the entry for `text`, which can run.
fn label(h: &mut Harness, text: &str) -> String {
    entry(h, text).unwrap_or_else(|e| panic!("{text}: greyed {e:?}")).0
}

/// The few words of the greyed entry for `text`.
fn greyed(h: &mut Harness, text: &str) -> String {
    let (l, why) = entry(h, text).expect_err(text);
    assert_eq!(l, "Relations", "{text}");
    why
}

/// What the greyed entry for `text` says when chosen (the menu stays open).
fn chosen(h: &mut Harness, text: &str) -> String {
    put(h, text);
    h.keys("  ");
    let notice = h.app.menu_dimmed_notice("Relations").expect("greyed");
    notice.render(&h.app.i18n).to_string()
}

fn start(h: &Harness) -> String {
    h.app.tab().doc.relations.as_ref().expect("a Relations tab").start.label()
}

/// The entry names the table under the cursor with its key; choosing it opens that table's
/// Relations tab from the keys read, sending nothing. `q` goes back to the console's editor.
#[test]
fn the_menu_names_the_table_and_opens_it_sending_nothing() {
    let mut h = pg();
    assert_eq!(entry(&mut h, "select * from ord|ers o"), Ok(("Relations of orders".into(), "Space e r".into())));
    let console = h.app.tab().id;
    put(&mut h, "select * from ord|ers o");
    h.keys("  ");
    h.menu_pick("Relations of orders");
    assert!(h.app.tab().is_relations());
    assert_eq!(start(&h), "public.orders");
    assert_eq!(h.app.relations_state(h.app.tab()), RelationsState::Shown);
    assert!(h.sent().is_empty(), "nothing sent");
    h.keys("q");
    assert_eq!((h.app.tab().id, h.app.focus), (console, Focus::Editor), "back to the editor");
}

/// `Space e r` opens the same tab; an alias and a column qualified by it lead to the table.
/// Opened again from the explorer's side, the same tab goes back to the explorer.
#[test]
fn space_e_r_follows_an_alias_and_q_goes_back() {
    let mut h = pg();
    let console = h.app.tab().id;
    put(&mut h, "select o.i|d from orders o join customers c on c.id = o.id");
    h.keys(" er");
    assert_eq!(start(&h), "public.orders");
    assert!(h.sent().is_empty());
    h.key(KeyCode::Esc);
    assert_eq!((h.app.tab().id, h.app.focus), (console, Focus::Editor));
    assert_eq!(label(&mut h, "select * from orders o join customers |c on c.id = o.id"), "Relations of customers");
    // `:relations` with a name: the tab is the same, and `q` goes to the explorer then.
    h.keys(" er");
    h.command("relations public.orders");
    h.keys("q");
    assert_eq!(h.app.focus, Focus::Tree, "opened by name: back to the explorer");
}

/// What the entry says where the cursor leads to no table: greyed with the reason, choosing it
/// says the sentence and leaves the menu open.
#[test]
fn no_table_under_the_cursor_is_greyed_with_why() {
    let mut h = pg();
    assert_eq!(greyed(&mut h, "with recent as (select 1) select * from rec|ent"), "WITH query");
    assert_eq!(greyed(&mut h, "sel|ect 1"), "no table here");
    assert_eq!(greyed(&mut h, "select na|me from orders"), "no table here");
    assert_eq!(greyed(&mut h, "select * from zz_arch|ive"), "not a known table");
    assert_eq!(greyed(&mut h, "select * from other.public.ord|ers"), "another database");
    assert_eq!(greyed(&mut h, "select * from s.other.public.ord|ers"), "no table here", "no server part");
    let said = chosen(&mut h, "with recent as (select 1) select * from rec|ent");
    assert_eq!(said, "recent is a WITH query of this statement, not a table: it has no keys");
    h.draw(120, 30);
    let i = h.app.menu_lines().iter().position(|(_, l, _)| *l == "Relations").expect("the entry");
    let m = h.app.overlays.menu().expect("a menu");
    let (x, y) = (m.list.x + 2, m.list.y + (i - m.scroll) as u16);
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    assert!(h.app.overlays.menu().is_some(), "the menu stays");
    assert!(h.status(120, 30).contains("recent is a WITH query"), "{}", h.status(120, 30));
    h.key(KeyCode::Esc);
    assert!(chosen(&mut h, "sel|ect 1").starts_with("The cursor is not on a table: put it on a name after FROM"));
    h.key(KeyCode::Esc);
    assert_eq!(chosen(&mut h, "select * from zz_arch|ive"), "No table zz_archive among the keys read");
    h.key(KeyCode::Esc);
    // The key says the same, and opens nothing.
    put(&mut h, "select * from zz_arch|ive");
    h.keys(" er");
    assert!(h.app.tab().is_query());
    assert!(h.status(120, 30).contains("No table zz_archive among the keys read"), "{}", h.status(120, 30));
}

/// Quoted names are exact, bare ones folded; a table of another schema is named with it, the
/// tab's own database is the tab's.
#[test]
fn quoted_folded_and_qualified_names() {
    let mut h = pg();
    assert_eq!(label(&mut h, "select * from \"Ord|ers\""), "Relations of Orders");
    assert_eq!(label(&mut h, "select * from Ord|ers"), "Relations of orders");
    assert_eq!(label(&mut h, "select * from shop.arch|ive"), "Relations of shop.archive");
    assert_eq!(label(&mut h, "select * from datarig.public.ord|ers"), "Relations of orders");
    assert_eq!(greyed(&mut h, "select * from arch|ive"), "not a known table", "not on the path");
}

/// Keys not read yet: the entry opens the tab as written, and the tab says why it shows
/// nothing (never "not a known table").
#[test]
fn keys_not_read_open_the_tab_as_written() {
    let mut h = Harness::connected(Lang::En);
    h.sent();
    assert_eq!(label(&mut h, "select * from zz_arch|ive"), "Relations of zz_archive");
    h.keys(" er");
    assert_eq!(start(&h), "public.zz_archive");
    assert_ne!(h.app.relations_state(h.app.tab()), RelationsState::Shown);
}

/// `:relations` without a name in the editor: the table under the cursor; on no table, as
/// before (a list of the tab's schema's tables).
#[test]
fn the_command_takes_the_table_under_the_cursor() {
    let mut h = pg();
    let console = h.app.tab().id;
    put(&mut h, "update cust|omers set id = 1");
    h.command("relations");
    assert_eq!(start(&h), "public.customers");
    h.keys("q");
    assert_eq!((h.app.tab().id, h.app.focus), (console, Focus::Editor));
    put(&mut h, "sel|ect 1");
    h.command("relations");
    assert!(h.app.tab().is_query(), "no table: the list of the schema's tables instead");
}

/// The menu at 80 columns: the entry and its key fit on its row.
#[test]
fn the_entry_fits_at_80_columns() {
    let mut h = pg();
    put(&mut h, "select * from ord|ers o");
    h.keys("  ");
    let screen = h.screen(80, 24);
    let row = screen.lines().find(|l| l.contains("Relations of orders")).unwrap_or_else(|| panic!("{screen}"));
    assert!(row.contains("Space e r"), "{screen}");
    h.key(KeyCode::Esc);
    put(&mut h, "select * from zz_arch|ive");
    h.keys("  ");
    let screen = h.screen(80, 24);
    assert!(screen.lines().any(|l| l.contains("Relations") && l.contains("not a known table")), "{screen}");
}

/// MySQL: `db.table` (a database is the schema), tables matched as `lower_case_table_names`
/// says; three parts are no table.
#[test]
fn mysql_names() {
    let tables = [("datarig", "Orders"), ("shop", "items")];
    let mut h = engine("mysql", keys(NameRule::MySql { tables_ignore_case: true }, &tables));
    assert_eq!(label(&mut h, "select * from ord|ers"), "Relations of Orders");
    assert_eq!(label(&mut h, "select * from `shop`.it|ems"), "Relations of shop.items");
    assert_eq!(greyed(&mut h, "select * from a.shop.it|ems"), "no table here");
    let mut h = engine("mysql", keys(NameRule::MySql { tables_ignore_case: false }, &tables));
    assert_eq!(greyed(&mut h, "select * from ord|ers"), "not a known table", "case kept");
    assert_eq!(label(&mut h, "select * from Ord|ers"), "Relations of Orders");
    h.keys(" er");
    assert_eq!(start(&h), "datarig.Orders");
}

/// SQLite: the file's `main`, any quotes, case ignored; `temp` is a temporary table.
#[test]
fn sqlite_names() {
    let mut h = engine("sqlite", keys(NameRule::Sqlite, &[("main", "orders")]));
    assert_eq!(label(&mut h, "select * from [Ord|ers]"), "Relations of orders");
    assert_eq!(label(&mut h, "select * from main.ord|ers"), "Relations of orders");
    assert_eq!(greyed(&mut h, "select * from temp.|t"), "temporary table");
    assert_eq!(
        chosen(&mut h, "select * from temp.|t"),
        "temp.t is a temporary table: the keys hold only the file's own tables"
    );
    h.key(KeyCode::Esc);
    put(&mut h, "select * from ord|ers");
    h.keys(" er");
    assert_eq!(start(&h), "main.orders");
}

/// SQL Server: names matched ignoring case when one table matches; a tab with no schema looks
/// in every schema; `#t` is temporary; another database opens there; four parts are another
/// server.
#[test]
fn sql_server_names() {
    let tables = [("dbo", "Orders"), ("dbo", "items"), ("sales", "items"), ("dbo", "Case"), ("dbo", "CASE")];
    let mut h = engine("sqlserver", keys(NameRule::Exact, &tables));
    assert_eq!(label(&mut h, "select * from [dbo].[ord|ers]"), "Relations of dbo.Orders");
    assert_eq!(label(&mut h, "select * from ord|ers"), "Relations of dbo.Orders");
    assert_eq!(label(&mut h, "select * from datarig.dbo.ord|ers"), "Relations of dbo.Orders");
    assert_eq!(greyed(&mut h, "select * from it|ems"), "several tables");
    assert_eq!(chosen(&mut h, "select * from it|ems"), "items is in several schemas: write it with its schema");
    h.key(KeyCode::Esc);
    assert_eq!(label(&mut h, "select * from sales.it|ems"), "Relations of sales.items");
    assert_eq!(greyed(&mut h, "select * from dbo.ca|se"), "several tables");
    assert_eq!(greyed(&mut h, "select * from #t|mp"), "temporary table");
    assert_eq!(greyed(&mut h, "select * from srv.db.dbo.ord|ers"), "another server");
    assert_eq!(label(&mut h, "select * from otherdb.dbo.ord|ers"), "Relations of otherdb.dbo.orders");
    h.keys(" er");
    assert_eq!(start(&h), "dbo.orders");
    assert_eq!(h.app.tab().context.database.as_deref(), Some("otherdb"), "opened in that database");
    // That database's keys spell it `Orders`: its default collation ignores case, so the tab
    // shows that table rather than saying it is missing.
    let p = h.app.profiles[0].id;
    let a = h.app.conns.aux(p, "otherdb").expect("a session of that database").id;
    let other = keys(NameRule::Exact, &[("dbo", "Orders")]);
    h.app.on_app_event(AppEvent::Db { target: EventTarget::Aux(a), generation: a, ev: DbEvent::Keys(Ok(other)) });
    let view = h.app.relations_view(h.app.tab()).expect("the keys are read");
    assert!(!view.missing, "dbo.orders is dbo.Orders there");
    // Two tables that differ only in case: none is taken.
    h.keys("q");
    assert_eq!(label(&mut h, "select * from twin.dbo.ord|ers"), "Relations of twin.dbo.orders");
    h.keys(" er");
    let b = h.app.conns.aux(p, "twin").expect("a session of that database").id;
    let twins = keys(NameRule::Exact, &[("dbo", "Orders"), ("dbo", "ORDERS")]);
    h.app.on_app_event(AppEvent::Db { target: EventTarget::Aux(b), generation: b, ev: DbEvent::Keys(Ok(twins)) });
    assert!(h.app.relations_view(h.app.tab()).expect("the keys are read").missing, "no guess between twins");
}

/// A DDL tab has the same entry: a name after REFERENCES leads to its table.
#[test]
fn a_ddl_tab_has_the_entry() {
    use datarig_core::driver::SchemaObjects;
    use datarig_core::driver::ddl::DdlSource;
    let mut h = pg();
    h.key(KeyCode::BackTab);
    h.keys("jjjj"); // profile -> its database -> analytics -> public -> shop
    h.key(KeyCode::Char('l'));
    let objects = SchemaObjects { tables: vec!["archive".into()], ..Default::default() };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.goto("archive");
    h.keys("D");
    let id = h
        .sent()
        .into_iter()
        .find_map(|c| match c {
            datarig_core::driver::DbCommand::LoadDdl { id, .. } => Some(id),
            _ => None,
        })
        .expect("the DDL asked");
    let text = "CREATE TABLE shop.archive (id int REFERENCES public.customers (id));";
    let source =
        DdlSource::Verbatim { name: "shop.archive".into(), text: text.into(), database: None, written_in: None };
    h.db(DbEvent::Ddl { id, result: Ok(source) });
    assert!(h.app.tab().is_ddl());
    let ddl = h.app.tab().id;
    let shown = h.app.tab().editor.text();
    let (row, line) = shown.lines().enumerate().find(|(_, l)| l.contains("customers")).expect("the text");
    let e = &mut h.app.tab_mut().editor;
    (e.row, e.col) = (row, line.find("customers").unwrap() + 2);
    h.app.focus = Focus::Editor;
    h.draw(120, 30);
    h.keys("  ");
    // The DDL is of `shop.archive`: a table of another schema is named with it.
    assert!(h.menu_labels().contains(&"Relations of public.customers".to_string()), "{:?}", h.menu_labels());
    h.menu_pick("Relations of public.customers");
    assert_eq!(start(&h), "public.customers");
    h.keys("q");
    assert_eq!((h.app.tab().id, h.app.focus), (ddl, Focus::Editor));
}

/// The name is read in its own statement: an alias of another statement leads nowhere.
#[test]
fn an_alias_counts_in_its_own_statement_only() {
    let mut h = pg();
    let text = "select * from orders o;\nselect |o.id from customers p;";
    assert_eq!(greyed(&mut h, text), "no table here");
    assert_eq!(label(&mut h, "select * from orders o;\nselect p.id from custo|mers p;"), "Relations of customers");
}

/// Normal mode: the cursor on the blank after a name is on no name. Insert mode: the name just
/// typed, ending at the cursor, counts (the menu by a right click there).
#[test]
fn after_a_name_counts_only_while_typing() {
    let mut h = pg();
    assert_eq!(greyed(&mut h, "select * from orders| where id = 1"), "no table here");
    put(&mut h, "select * from orders| where id = 1");
    let (x, y) = h.app.layout.editor_cursor;
    h.keys("i");
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!(h.app.tab().editor.col, 20);
    assert!(h.menu_labels().contains(&"Relations of orders".to_string()), "{:?}", h.menu_labels());
}

/// A tab in `shop`: a table found only further along the path (`public`) is named with its
/// schema, so a wrong guess shows before it opens.
#[test]
fn a_table_off_the_tabs_schema_is_named_with_its_schema() {
    let mut h = pg();
    h.app.tab_mut().context = SessionContext { database: None, schema: Some("shop".into()) };
    assert_eq!(label(&mut h, "select * from cust|omers"), "Relations of public.customers");
    assert_eq!(label(&mut h, "select * from arch|ive"), "Relations of archive");
}

/// SQL Server in `dbo`: a name matched only ignoring case opens; names differing only in case
/// are several tables.
#[test]
fn sql_server_in_a_schema_matches_ignoring_case() {
    let tables = [("dbo", "Orders"), ("dbo", "Item"), ("dbo", "ITEM")];
    let mut h = engine("sqlserver", keys(NameRule::Exact, &tables));
    h.app.tab_mut().context = SessionContext { database: None, schema: Some("dbo".into()) };
    assert_eq!(label(&mut h, "select * from ord|ers"), "Relations of Orders");
    assert_eq!(greyed(&mut h, "select * from it|em"), "several tables");
    let said = chosen(&mut h, "select * from it|em");
    assert_eq!(said, "item matches several tables whose names differ only in case: write it as the table is spelt");
    h.key(KeyCode::Esc);
    put(&mut h, "select * from ord|ers");
    h.keys(" er");
    assert_eq!(start(&h), "dbo.Orders");
}

/// SQL Server batches split by GO with no `;`: an alias of another batch leads nowhere.
#[test]
fn sql_server_reads_the_batch_around_the_cursor() {
    let tables = [("dbo", "orders"), ("dbo", "items")];
    let mut h = engine("sqlserver", keys(NameRule::Exact, &tables));
    let text = "select * from orders o\nGO\nselect |o.id from items p\nGO";
    assert_eq!(greyed(&mut h, text), "no table here");
    assert_eq!(label(&mut h, "select * from orders o\nGO\nselect |p.id from items p\nGO"), "Relations of dbo.items");
    assert_eq!(label(&mut h, "select * from or|ders o\nGO\nselect o.id from items p\nGO"), "Relations of dbo.orders");
}
