//! A table's Referenced By group in the explorer: after its Foreign Keys, every table that
//! references it, read from the keys the connection already read (nothing is sent); `Enter` on
//! one goes to that table, as `Enter` on a foreign key goes to the table it references, and `E`
//! opens the Relations tab from it. While the keys are not known the group says so, never none.

use crate::common;

use common::*;
use datarig_core::driver::keys::{KeyCatalog, Link, LinkState, LinkTarget, Links, TypesAlike};
use datarig_core::driver::structure::{RelationKind, TableStructure};
use datarig_core::driver::{DbCommand, DbEvent, SchemaObjects};
use datarig_i18n::Lang;
use ratatui::crossterm::event::KeyCode;

const EVENTS: u32 = 16_501;

/// A link of `table`'s `columns` to `orders.id`, by constraint `name`.
fn to_orders(name: &str, table: u32, columns: Vec<i16>) -> Link {
    let target = LinkTarget::Id { table: ORDERS, columns: vec![1] };
    Link { name: Some(name.into()), table, columns, target, state: LinkState::Enforced, types: TypesAlike::BOTH }
}

/// [`shop_keys`] with `analytics.events`: `order_items.order_id` and `analytics.events.order_id`
/// reference `shop.orders`; every table of the database (`every`) or only those the user sees.
fn keys(every: bool) -> KeyCatalog {
    let mut k = shop_keys();
    k.add_table(EVENTS, "analytics", "events", [(1, "id".to_string()), (2, "order_id".to_string())]);
    k.set_links(Links::Read(vec![
        to_orders("order_items_order_id_fkey", ORDER_ITEMS, vec![1]),
        to_orders("events_order_id_fkey", EVENTS, vec![2]),
    ]));
    if every {
        k.set_every_table();
    }
    k
}

/// Connected (with `keys` read, if any), the explorer focused, `shop` listed and `orders` open
/// with its structure; nothing sent left over.
fn orders_open(keys: Option<KeyCatalog>) -> Harness {
    let mut h = Harness::connected(Lang::En);
    if let Some(k) = keys {
        h.db(DbEvent::Keys(Ok(k)));
    }
    h.key(KeyCode::BackTab); // editor -> explorer
    h.keys("jjjj"); // profile -> its database -> analytics -> public -> shop
    h.key(KeyCode::Char('l'));
    let objects = SchemaObjects {
        tables: vec!["order_items".into(), "orders".into(), "users".into()],
        views: vec!["order_summary".into()],
        ..Default::default()
    };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.goto("orders");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Structure {
        schema: "shop".into(),
        table: "orders".into(),
        result: Ok(Box::new(orders_structure())),
    });
    h.sent();
    h
}

/// The explorer's lines, whole and trimmed.
fn lines(h: &mut Harness) -> Vec<String> {
    let rows = h.app.explorer_rows();
    rows.iter().map(|r| h.app.explorer_line_text(r).trim().to_string()).collect()
}

/// The lines from the one that shows `from` on, `n` of them.
fn lines_from(h: &mut Harness, from: &str, n: usize) -> Vec<String> {
    let all = lines(h);
    let at = all.iter().position(|l| l.contains(from)).unwrap_or_else(|| panic!("no {from:?} in {all:?}"));
    all[at..(at + n).min(all.len())].to_vec()
}

/// The group comes right after Foreign Keys, closed, with how many tables reference the table;
/// open, each by its table (the schema named when it is not the table's), then its columns,
/// with its constraint's name. `Enter` on one of the same schema puts the cursor on its table
/// at once; on one of a schema not read yet once its objects come; one the explorer does not
/// have is said. Nothing is read to list them.
#[test]
fn enter_on_a_referencing_table_goes_to_it() {
    let mut h = orders_open(Some(keys(true)));
    let groups = lines_from(&mut h, "Foreign Keys", 3);
    assert_eq!(groups, ["▸ Foreign Keys (2)", "▸ Referenced By (2)", "Indexes"], "closed, after Foreign Keys");
    h.goto("Referenced By");
    h.key(KeyCode::Char('l'));
    assert!(h.sent().is_empty(), "the keys were read: nothing is sent");
    assert_eq!(
        lines_from(&mut h, "Referenced By", 4),
        [
            "▾ Referenced By (2)",
            "analytics.events.order_id  events_order_id_fkey",
            "order_items.order_id  order_items_order_id_fkey",
            "Indexes",
        ]
    );
    h.goto("order_items.order_id");
    h.key(KeyCode::Enter);
    assert_eq!(h.rows()[h.selected()].trim(), "order_items");
    assert!(h.sent().is_empty(), "nothing to read");
    // In a schema whose objects were not read: asked for, the cursor goes there once they come.
    h.goto("analytics.events.order_id");
    h.key(KeyCode::Enter);
    let sent = h.sent();
    assert!(sent.iter().any(|c| matches!(c, DbCommand::LoadObjects { schema } if schema == "analytics")), "{sent:?}");
    h.db(DbEvent::Objects { schema: "analytics".into(), result: Ok((vec!["events".into()], vec![]).into()) });
    assert_eq!(h.rows()[h.selected()].trim(), "events");
    // Dropped since the keys were read: said, the cursor stays.
    h.db(DbEvent::Objects { schema: "analytics".into(), result: Ok((vec![], vec![]).into()) });
    h.explore("local-pg");
    h.goto("analytics.events.order_id");
    let at = h.selected();
    h.key(KeyCode::Enter);
    assert_eq!(h.selected(), at, "the cursor stays");
    assert!(h.status(160, 45).contains("analytics.events is not in the explorer"), "{}", h.status(160, 45));
}

/// `E` on a line of Referenced By opens the Relations tab from the table that references.
#[test]
fn e_on_a_referencing_table_starts_the_relations_from_it() {
    let mut h = orders_open(Some(keys(true)));
    h.goto("Referenced By");
    h.key(KeyCode::Char('l'));
    h.goto("order_items.order_id");
    h.keys("E");
    let start = h.app.tab().doc.relations.as_ref().map(|r| r.start.label());
    assert_eq!(start.as_deref(), Some("shop.order_items"));
    assert!(h.sent().is_empty());
}

/// The action menu of a schema-tree node offers Relations, which does what `E` does there; a
/// profile's menu does not.
#[test]
fn the_menu_offers_the_relations() {
    let mut h = orders_open(Some(keys(true)));
    h.goto("Referenced By");
    h.key(KeyCode::Char('l'));
    h.goto("order_items.order_id");
    h.keys("  ");
    assert!(h.menu_labels().contains(&"Relations".to_string()), "{:?}", h.menu_labels());
    h.menu_pick("Relations");
    let start = h.app.tab().doc.relations.as_ref().map(|r| r.start.label());
    assert_eq!(start.as_deref(), Some("shop.order_items"));
    h.explore("local-pg");
    h.keys("  ");
    assert!(!h.menu_labels().contains(&"Relations".to_string()), "{:?}", h.menu_labels());
}

/// Before the keys come the group says they are not read yet (`…`, never none), and `Enter` on
/// that line does nothing; once they come it lists the tables. A catalogue of only the tables
/// the user can see (MySQL, MariaDB, SQL Server) says that links from the others are not known.
/// A view has no such group.
#[test]
fn the_group_says_what_the_keys_cannot_tell() {
    let mut h = orders_open(None);
    assert_eq!(lines_from(&mut h, "Referenced By", 1), ["▸ Referenced By (…)"]);
    h.goto("Referenced By");
    h.key(KeyCode::Char('l'));
    assert_eq!(lines_from(&mut h, "Referenced By", 2), ["▾ Referenced By (…)", "not known yet: the keys are not read"]);
    h.goto("not known yet");
    let at = h.selected();
    h.key(KeyCode::Enter);
    assert_eq!(h.selected(), at, "nothing to go to");
    assert!(h.sent().is_empty());
    h.db(DbEvent::Keys(Ok(keys(false))));
    assert_eq!(
        lines_from(&mut h, "Referenced By", 4),
        [
            "▾ Referenced By (2)",
            "analytics.events.order_id  events_order_id_fkey",
            "order_items.order_id  order_items_order_id_fkey",
            "links from tables you cannot see are not known",
        ]
    );
    // A view: its columns and triggers only.
    h.explore("local-pg");
    h.goto("order_summary");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Structure {
        schema: "shop".into(),
        table: "order_summary".into(),
        result: Ok(Box::new(TableStructure::new(RelationKind::View))),
    });
    let view = lines_from(&mut h, "order_summary", 3);
    assert_eq!(view, ["▾ order_summary", "Columns", "Triggers"], "{view:?}");
}

/// The group open under `orders`, the keys of only the tables the user can see, the cursor on a
/// line (the status bar shows it whole), English, at 80x24 and 120x40.
#[test]
fn explorer_referenced_by_snapshots() {
    for (w, hh) in [(80, 24), (120, 40)] {
        let mut h = orders_open(Some(keys(false)));
        h.goto("Referenced By");
        h.key(KeyCode::Char('l'));
        h.goto("analytics.events.order_id");
        insta::assert_snapshot!(format!("explorer_referenced_by_en_{w}x{hh}"), h.draw(w, hh).backend());
    }
}

/// `r` on the group (or on its table) reads the table's structure and the keys again, once
/// each: the group says the keys are not known (`…`) until they come, then lists what they say.
#[test]
fn r_on_the_group_reads_the_keys_again() {
    let mut h = orders_open(Some(keys(true)));
    h.goto("Referenced By");
    h.key(KeyCode::Char('l'));
    h.keys("r");
    let sent = h.sent();
    let loads = |sent: &[DbCommand]| {
        let keys = sent.iter().filter(|c| matches!(c, DbCommand::LoadKeys)).count();
        let structure = sent.iter().filter(|c| matches!(c, DbCommand::LoadStructure { .. })).count();
        (keys, structure)
    };
    assert_eq!(loads(&sent), (1, 1), "{sent:?}");
    // The structure first: the group waits for the keys.
    h.db(DbEvent::Structure {
        schema: "shop".into(),
        table: "orders".into(),
        result: Ok(Box::new(orders_structure())),
    });
    assert_eq!(lines_from(&mut h, "Referenced By", 2), ["▾ Referenced By (…)", "not known yet: the keys are not read"]);
    // One table no longer references `orders`.
    let mut k = keys(true);
    k.set_links(Links::Read(vec![to_orders("order_items_order_id_fkey", ORDER_ITEMS, vec![1])]));
    h.db(DbEvent::Keys(Ok(k)));
    assert_eq!(
        lines_from(&mut h, "Referenced By", 3),
        ["▾ Referenced By (1)", "order_items.order_id  order_items_order_id_fkey", "Indexes"]
    );
    // On the table itself: the same.
    h.explore("local-pg");
    h.goto("orders");
    h.keys("r");
    assert_eq!(loads(&h.sent()), (1, 1));
}
