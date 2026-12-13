//! `g d` and `g r` in the grid: from a cell, a new table tab of the table a foreign key of the
//! cell's row references (`g d`, the key through the cell's column), or of a table whose rows
//! reference the row (`g r`), its filter line set to the key's columns and this row's values.
//! A chooser when several keys qualify; a reason in words, and no tab, when the row cannot be
//! followed. An open table tab is used again only when it is of the same table with exactly that
//! filter.

use crate::common;

use common::*;
use datarig_core::driver::keys::{Collation, KeyCatalog, Link, LinkState, LinkTarget, Links, TypesAlike};
use datarig_core::driver::{ColumnMeta, DbCommand, DbError, DbEvent};
use datarig_i18n::Lang;
use datarig_tui::app::Focus;
use ratatui::crossterm::event::KeyCode;
use std::time::Duration;

pub(crate) const PRODUCTS: u32 = 16_404;
pub(crate) const SHIPMENTS: u32 = 16_405;
const INVITES: u32 = 16_406;
const AUDIT: u32 = 16_407;
const ORDERS_2026: u32 = 16_408;

pub(crate) fn named(name: &str, table: u32, columns: Vec<i16>, target: u32, target_columns: Vec<i16>) -> Link {
    Link {
        name: Some(name.to_string()),
        table,
        columns,
        target: LinkTarget::Id { table: target, columns: target_columns },
        state: LinkState::Enforced,
        types: TypesAlike::BOTH,
    }
}

/// [`shop_keys`] with `products`, `shipments` (a key of two columns to `order_items`, and one
/// to `orders`), `invites` (a key to `users.email`, a unique key), `audit` (a key to a table
/// the user cannot see) and `orders_2026` (a partition of `orders`).
pub(crate) fn keys() -> KeyCatalog {
    let mut k = shop_keys();
    let cols =
        |names: &[&str]| names.iter().enumerate().map(|(i, n)| (i as i16 + 1, n.to_string())).collect::<Vec<_>>();
    k.add_table(PRODUCTS, "shop", "products", cols(&["id", "name"]));
    k.add_table(SHIPMENTS, "shop", "shipments", cols(&["id", "order_id", "line_no", "note"]));
    k.add_table(INVITES, "shop", "invites", cols(&["id", "email"]));
    k.add_table(AUDIT, "shop", "audit", cols(&["id", "secret_id"]));
    k.add_table(ORDERS_2026, "shop", "orders_2026", cols(&["id", "user_id", "status", "total_amount"]));
    k.set_partition_of(ORDERS_2026, ORDERS);
    let links = vec![
        named("orders_user_fk", ORDERS, vec![2], USERS, vec![1]),
        named("order_items_order_fk", ORDER_ITEMS, vec![1], ORDERS, vec![1]),
        named("order_items_product_fk", ORDER_ITEMS, vec![3], PRODUCTS, vec![1]),
        named("shipments_item_fk", SHIPMENTS, vec![2, 3], ORDER_ITEMS, vec![1, 2]),
        named("shipments_order_fk", SHIPMENTS, vec![2], ORDERS, vec![1]),
        named("invites_email_fk", INVITES, vec![2], USERS, vec![2]),
        named("audit_secret_fk", AUDIT, vec![2], 99_999, vec![1]),
    ];
    // Each key's columns compare as the columns they reference (here as no collation: as the
    // type compares).
    for l in &links {
        let LinkTarget::Id { table, columns } = &l.target else { continue };
        for (c, t) in l.columns.iter().zip(columns) {
            k.set_collation(l.table, *c, Collation::None);
            k.set_collation(*table, *t, Collation::None);
        }
    }
    k.set_links(Links::Read(links));
    k.set_every_table();
    k
}

/// Connected with `k` read, `sql` run in the console and answered with `rows` of `columns`, the
/// grid focused on (0, `col`), nothing sent left over.
pub(crate) fn result_with(
    k: Option<KeyCatalog>,
    sql: &str,
    columns: Vec<ColumnMeta>,
    rows: Vec<Vec<Option<String>>>,
    col: usize,
) -> Harness {
    let mut h = Harness::connected(Lang::En);
    if let Some(k) = k {
        h.db(DbEvent::Keys(Ok(k)));
    }
    h.app.run(vec![sql.into()]);
    let id = h.app.tab().exec.query_id;
    h.db(DbEvent::Page { id, columns: Some(columns), rows, more: false, elapsed: Duration::ZERO });
    h.app.focus = Focus::Results;
    for _ in 0..col {
        h.keys("l");
    }
    h.sent();
    h
}

pub(crate) fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

pub(crate) fn text_from(name: &str, table: u32, column: i16) -> ColumnMeta {
    meta_from(name, "text", false, table, column)
}

pub(crate) fn int_from(name: &str, table: u32, column: i16) -> ColumnMeta {
    meta_from(name, "int8", true, table, column)
}

/// `SELECT id, user_id, status FROM shop.orders`: order 5 of user 7 (`user_id` NULL when
/// `user` is `None`).
pub(crate) fn orders(user: Option<&str>, col: usize) -> Harness {
    let columns = vec![int_from("id", ORDERS, 1), int_from("user_id", ORDERS, 2), text_from("status", ORDERS, 3)];
    let rows = vec![vec![s("5"), user.map(str::to_string), s("paid")], vec![s("6"), s("8"), s("paid")]];
    result_with(Some(keys()), "SELECT id, user_id, status FROM shop.orders", columns, rows, col)
}

/// The statements of the runs sent since the last look.
pub(crate) fn runs(h: &mut Harness) -> Vec<Vec<String>> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::Execute { statements, .. } => Some(statements),
            _ => None,
        })
        .collect()
}

/// The active tab's run answered with no row of `columns`.
pub(crate) fn no_rows(h: &mut Harness, columns: Vec<ColumnMeta>) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    h.tab_db(
        index,
        DbEvent::Page { id, columns: Some(columns), rows: Vec::new(), more: false, elapsed: Duration::ZERO },
    );
}

pub(crate) fn table_label(h: &Harness) -> String {
    h.app.tab().doc.table.as_ref().expect("a table tab").label()
}

pub(crate) fn chooser_items(h: &Harness) -> Vec<String> {
    h.app.overlays.chooser().expect("a chooser").items.iter().map(|i| i.1.clone()).collect()
}

/// `g d` on a foreign key cell of a query's result: a new table tab of the referenced table,
/// filtered to the key's column and the row's value, with the focus on its grid and its filter
/// line set; no row there says the row the key points to was not found.
#[test]
fn g_d_opens_the_referenced_table_filtered() {
    let mut h = orders(Some("7"), 1);
    let tabs = h.app.tabs.len();
    h.keys("gd");
    assert_eq!(h.app.tabs.len(), tabs + 1, "a new tab");
    assert!(h.app.tab().is_table());
    assert_eq!(table_label(&h), "shop.users");
    assert_eq!(h.app.focus, Focus::Results);
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string()]]);
    let screen = h.screen(120, 40);
    assert!(screen.contains("id = 7"), "the filter line shows it:\n{screen}");
    no_rows(&mut h, vec![int_from("id", USERS, 1), text_from("email", USERS, 2)]);
    let status = h.status(120, 40);
    assert!(status.contains("No row matches: the row the key points to was not found"), "{status}");
}

/// A key of two columns: both columns of the row, in the key's order, whichever of them the
/// cursor is on.
#[test]
fn g_d_on_a_key_of_two_columns_takes_both() {
    let columns =
        vec![int_from("id", SHIPMENTS, 1), int_from("line_no", SHIPMENTS, 3), int_from("order_id", SHIPMENTS, 2)];
    let rows = vec![vec![s("1"), s("2"), s("10")]];
    let mut h = result_with(Some(keys()), "SELECT id, line_no, order_id FROM shop.shipments", columns, rows, 1);
    h.keys("gd");
    assert_eq!(table_label(&h), "shop.order_items");
    assert_eq!(
        runs(&mut h),
        vec![vec![r#"SELECT * FROM "shop"."order_items" WHERE (order_id = 10 AND line_no = 2)"#.to_string()]]
    );
}

/// A key's column the result does not read: said, and no tab opens.
#[test]
fn g_d_refuses_a_key_whose_column_is_not_in_the_result() {
    let columns = vec![int_from("id", SHIPMENTS, 1), int_from("line_no", SHIPMENTS, 3)];
    let rows = vec![vec![s("1"), s("2")]];
    let mut h = result_with(Some(keys()), "SELECT id, line_no FROM shop.shipments", columns, rows, 1);
    let tabs = h.app.tabs.len();
    h.keys("gd");
    assert_eq!(h.app.tabs.len(), tabs);
    let status = h.status(120, 40);
    assert!(status.contains("The key's column order_id is not in this result"), "{status}");
    assert!(h.sent().is_empty());
}

/// Several keys through the cell: a chooser of the keys and their tables; the one picked opens.
#[test]
fn g_d_asks_which_key_when_several_go_through_the_cell() {
    let columns = vec![int_from("order_id", SHIPMENTS, 2), int_from("line_no", SHIPMENTS, 3)];
    let rows = vec![vec![s("10"), s("2")]];
    let mut h = result_with(Some(keys()), "SELECT order_id, line_no FROM shop.shipments", columns, rows, 0);
    h.keys("gd");
    assert_eq!(
        chooser_items(&h),
        ["shipments_item_fk (order_id, line_no) → shop.order_items", "shipments_order_fk (order_id) → shop.orders"]
    );
    assert!(h.screen(120, 40).contains("Go to the row of which key?"));
    assert!(h.sent().is_empty(), "nothing runs before a key is picked");
    h.keys("j");
    h.key(KeyCode::Enter);
    assert_eq!(table_label(&h), "shop.orders");
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."orders" WHERE (id = 10)"#.to_string()]]);
}

/// `g r`: the keys that reference the row's table; the one picked opens its table filtered to
/// this row's values of the columns it references. No row there is said, as information.
#[test]
fn g_r_opens_the_referencing_rows() {
    let mut h = orders(Some("7"), 2);
    h.keys("gr");
    assert_eq!(
        chooser_items(&h),
        ["shop.order_items · order_items_order_fk (order_id)", "shop.shipments · shipments_order_fk (order_id)"]
    );
    assert!(h.screen(120, 40).contains("Which rows that reference this row?"));
    h.key(KeyCode::Enter);
    assert_eq!(table_label(&h), "shop.order_items");
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."order_items" WHERE (order_id = 5)"#.to_string()]]);
    no_rows(&mut h, vec![int_from("order_id", ORDER_ITEMS, 1)]);
    let status = h.status(120, 40);
    assert!(status.contains("No row references this one"), "{status}");
}

/// `g r` on a table referenced by one key opens it without asking.
#[test]
fn g_r_with_one_key_asks_nothing() {
    let columns = vec![int_from("id", PRODUCTS, 1), text_from("name", PRODUCTS, 2)];
    let rows = vec![vec![s("3"), s("lamp")]];
    let mut h = result_with(Some(keys()), "SELECT * FROM shop.products", columns, rows, 1);
    h.keys("gr");
    assert!(h.app.overlays.chooser().is_none());
    assert_eq!(table_label(&h), "shop.order_items");
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."order_items" WHERE (product_id = 3)"#.to_string()]]);
}

/// A key to a unique key that is not the primary key: `g d` filters the target by it, and `g r`
/// takes this row's value of it; text is written as a literal (a quote doubled).
#[test]
fn a_key_to_a_unique_key_and_text_with_a_quote() {
    let columns = vec![int_from("id", INVITES, 1), text_from("email", INVITES, 2)];
    let rows = vec![vec![s("1"), s("o'neil@example.com")]];
    let mut h = result_with(Some(keys()), "SELECT * FROM shop.invites", columns, rows, 1);
    h.keys("gd");
    assert_eq!(table_label(&h), "shop.users");
    assert_eq!(
        runs(&mut h),
        vec![vec![r#"SELECT * FROM "shop"."users" WHERE (email = 'o''neil@example.com')"#.to_string()]]
    );
    let columns = vec![int_from("id", USERS, 1), text_from("email", USERS, 2)];
    let rows = vec![vec![s("7"), s("o'neil@example.com")]];
    let mut h = result_with(Some(keys()), "SELECT id, email FROM shop.users", columns, rows, 0);
    h.keys("gr");
    assert_eq!(
        chooser_items(&h),
        ["shop.invites · invites_email_fk (email)", "shop.orders · orders_user_fk (user_id)"]
    );
    h.key(KeyCode::Enter);
    assert_eq!(
        runs(&mut h),
        vec![vec![r#"SELECT * FROM "shop"."invites" WHERE (email = 'o''neil@example.com')"#.to_string()]]
    );
}

/// A row of a partition: its keys are its partitioned table's, and `g r` opens the rows that
/// reference the partitioned table.
#[test]
fn a_partitions_row_follows_its_partitioned_tables_keys() {
    let columns = vec![int_from("id", ORDERS_2026, 1), int_from("user_id", ORDERS_2026, 2)];
    let rows = vec![vec![s("5"), s("7")]];
    let mut h = result_with(Some(keys()), "SELECT id, user_id FROM shop.orders_2026", columns.clone(), rows.clone(), 1);
    h.keys("gd");
    assert_eq!(table_label(&h), "shop.users");
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string()]]);
    let mut h = result_with(Some(keys()), "SELECT id, user_id FROM shop.orders_2026", columns, rows, 0);
    h.keys("gr");
    assert_eq!(chooser_items(&h).len(), 2, "the keys to orders");
}

/// The reasons a row is not followed, each said, and no tab opens: a NULL key, a column of no
/// key, a column of no table, a table no key references, a target the user cannot see.
#[test]
fn the_reasons_a_row_is_not_followed() {
    let cases: Vec<(Harness, &str, &str)> = vec![
        (orders(None, 1), "gd", "The row references nothing: user_id is NULL"),
        (orders(Some("7"), 2), "gd", "No foreign key goes through this column"),
        (
            result_with(Some(keys()), "SELECT 1 AS one", vec![meta("one", "int4", true, false)], vec![vec![s("1")]], 0),
            "gd",
            "This column does not come from a table the keys know",
        ),
        (
            result_with(
                Some(keys()),
                "SELECT id FROM shop.shipments",
                vec![int_from("id", SHIPMENTS, 1)],
                vec![vec![s("1")]],
                0,
            ),
            "gr",
            "No foreign key references this row's table",
        ),
        (
            result_with(
                Some(keys()),
                "SELECT * FROM shop.audit",
                vec![int_from("id", AUDIT, 1), int_from("secret_id", AUDIT, 2)],
                vec![vec![s("1"), s("2")]],
                1,
            ),
            "gd",
            "The key references a table you cannot see",
        ),
    ];
    for (mut h, keys, want) in cases {
        let tabs = h.app.tabs.len();
        h.keys(keys);
        assert_eq!(h.app.tabs.len(), tabs, "{want}");
        let status = h.status(160, 40);
        assert!(status.contains(want), "{want:?} in {status}");
        assert!(h.sent().is_empty(), "{want}");
    }
}

/// The keys not read yet, their read failed, or links not read: said.
#[test]
fn the_keys_must_be_read() {
    let columns = || vec![int_from("id", ORDERS, 1), int_from("user_id", ORDERS, 2)];
    let rows = || vec![vec![s("5"), s("7")]];
    let mut h = result_with(None, "SELECT id, user_id FROM shop.orders", columns(), rows(), 1);
    h.keys("gd");
    assert!(h.status(160, 40).contains("The keys of this database are not read yet"), "{}", h.status(160, 40));
    h.db(DbEvent::Keys(Err(DbError::Server("ERROR: permission denied for schema shop".into()))));
    h.keys("gd");
    assert!(h.status(160, 40).contains("permission denied for schema shop"), "{}", h.status(160, 40));
    h.db(DbEvent::Keys(Err(DbError::Locked)));
    h.keys("gd");
    assert!(h.status(160, 40).contains("another session holds a lock"), "{}", h.status(160, 40));
    let mut no_links = keys();
    no_links.set_links(Links::NotRead);
    let mut h = result_with(Some(no_links), "SELECT id, user_id FROM shop.orders", columns(), rows(), 1);
    h.keys("gd");
    assert!(h.status(160, 40).contains("This connection does not read the links between tables"));
}

/// A key to a table of a name that does not exist (a catalogue of every table), or that does
/// not exist or the user cannot see (one of only the tables the user may see): said so.
#[test]
fn a_key_to_a_table_not_found() {
    for (every, want) in [
        (true, "The key references shop.gone, which does not exist"),
        (false, "The key references shop.gone, which does not exist or which you cannot see"),
    ] {
        let mut k = shop_keys();
        k.set_links(Links::Read(vec![Link {
            name: Some("orders_gone_fk".into()),
            table: ORDERS,
            columns: vec![2],
            target: LinkTarget::Named { schema: "shop".into(), table: "gone".into(), columns: vec!["id".into()] },
            state: LinkState::Enforced,
            types: TypesAlike::BOTH,
        }]));
        if every {
            k.set_every_table();
        }
        let columns = vec![int_from("id", ORDERS, 1), int_from("user_id", ORDERS, 2)];
        let mut h = result_with(Some(k), "SELECT id, user_id FROM shop.orders", columns, vec![vec![s("5"), s("7")]], 1);
        h.keys("gd");
        assert!(h.status(160, 40).contains(want), "{want:?} in {}", h.status(160, 40));
    }
}

/// The same table with exactly that filter open already: that tab, run again. Another value, or
/// the table open without that filter: a new tab, and the other tab keeps its own.
#[test]
fn an_open_tab_is_used_again_only_with_exactly_that_filter() {
    let mut h = orders(Some("7"), 1);
    h.keys("gd");
    let first = h.app.tab().id;
    runs(&mut h);
    no_rows(&mut h, vec![int_from("id", USERS, 1)]);
    let tabs = h.app.tabs.len();
    // Back to the result, and the same key again.
    h.keys("gT");
    h.app.focus = Focus::Results;
    h.keys("gd");
    assert_eq!(h.app.tabs.len(), tabs, "the same tab");
    assert_eq!(h.app.tab().id, first);
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string()]]);
    // Another row: another filter, a new tab.
    h.keys("gT");
    h.app.focus = Focus::Results;
    h.keys("jgd");
    assert_eq!(h.app.tabs.len(), tabs + 1);
    assert_ne!(h.app.tab().id, first);
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."users" WHERE (id = 8)"#.to_string()]]);
}

/// From a table tab: its own table, its columns by name; a new row is not followed.
#[test]
fn from_a_table_tab_and_not_from_a_new_row() {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(keys())));
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((vec!["orders".into()], Vec::new()).into()) });
    h.goto("orders");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let columns = vec![meta("id", "int8", true, false), meta("user_id", "int8", true, false)];
    h.tab_db(
        index,
        DbEvent::Page {
            id,
            columns: Some(columns),
            rows: vec![vec![s("5"), s("7")]],
            more: false,
            elapsed: Duration::ZERO,
        },
    );
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("l");
    let tabs = h.app.tabs.len();
    h.keys("gd");
    assert_eq!(h.app.tabs.len(), tabs + 1);
    assert_eq!(table_label(&h), "shop.users");
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."users" WHERE (id = 7)"#.to_string()]]);
}

/// The chooser and the new tab, as drawn.
#[test]
fn the_chooser_and_the_new_tab_as_drawn() {
    let mut h = orders(Some("7"), 0);
    h.keys("gr");
    assert_screen!("follow_key_chooser_en_120x40", Lang::En, h.draw(120, 40));
    assert_screen!("follow_key_chooser_en_80x24", Lang::En, h.draw(80, 24));
    h.key(KeyCode::Esc);
    h.keys("lgd");
    no_rows(&mut h, vec![int_from("id", USERS, 1), text_from("email", USERS, 2), text_from("name", USERS, 3)]);
    assert_screen!("follow_key_new_tab_en_120x40", Lang::En, h.draw(120, 40));
    assert_screen!("follow_key_new_tab_en_80x24", Lang::En, h.draw(80, 24));
}

/// A key column with a change not saved: that key is refused, in the chooser too (its reason
/// next to it), the other key of the row still opens; a key column in the result twice is
/// refused; a new row is not followed.
#[test]
fn changes_not_saved_a_column_twice_and_a_new_row() {
    let columns = vec![int_from("id", USERS, 1), text_from("email", USERS, 2), text_from("nickname", USERS, 4)];
    let rows = vec![vec![s("1"), s("a@x"), s("ann")]];
    let mut h = result_with(Some(keys()), "SELECT id, email, nickname FROM shop.users", columns, rows, 1);
    h.keys("e");
    let name = h.app.profiles[0].name.clone();
    let result = Ok(Box::new(users_structure()));
    h.meta_db(&name, DbEvent::Structure { schema: "shop".into(), table: "users".into(), result });
    h.type_text("y");
    h.key(KeyCode::Enter);
    h.sent();
    h.keys("gr");
    assert_eq!(
        chooser_items(&h),
        ["shop.invites · invites_email_fk (email) · unsaved change", "shop.orders · orders_user_fk (user_id)"]
    );
    h.key(KeyCode::Enter);
    let status = h.status(160, 40);
    assert!(status.contains("A column of the key has a change not saved in this row"), "{status}");
    assert!(h.sent().is_empty());
    let tabs = h.app.tabs.len();
    h.keys("gr");
    h.keys("j");
    h.key(KeyCode::Enter);
    assert_eq!(h.app.tabs.len(), tabs + 1);
    assert_eq!(runs(&mut h), vec![vec![r#"SELECT * FROM "shop"."orders" WHERE (user_id = 1)"#.to_string()]]);
    // A new row.
    h.keys("gT");
    h.app.focus = Focus::Results;
    h.keys("o");
    h.app.transient = None;
    h.keys("gd");
    assert!(h.status(160, 40).contains("A new row is not saved yet"), "{}", h.status(160, 40));
    // The key's other column twice in the result.
    let columns =
        vec![int_from("line_no", SHIPMENTS, 3), int_from("order_id", SHIPMENTS, 2), int_from("order_id", SHIPMENTS, 2)];
    let mut h = result_with(
        Some(keys()),
        "SELECT line_no, order_id, order_id FROM shop.shipments",
        columns,
        vec![vec![s("2"), s("10"), s("10")]],
        0,
    );
    h.keys("gd");
    let status = h.status(160, 40);
    assert!(status.contains("The key's column order_id is in this result more than once"), "{status}");
}
