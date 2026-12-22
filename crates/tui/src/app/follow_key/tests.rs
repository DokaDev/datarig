use super::*;
use crate::app::table_query::TableQuery;
use crate::app::tabs::{TabKind, TabManager};
use crate::widgets::editor::Editor;
use datarig_core::driver::keys::{Collation, Link, LinkState, NameRule, TypesAlike};
use datarig_core::query::{ColumnKind, Filter, Query, TableName, Value};
use datarig_core::sql::dialect::{DollarQuotes, MySqlMode};

const USERS: u32 = 1;
const ORDERS: u32 = 2;
const ITEMS: u32 = 3;
const SHIPMENTS: u32 = 4;
const INVITES: u32 = 5;
const ORDERS_2026: u32 = 6;
const NOTES: u32 = 7;

fn cols(names: &[&str]) -> Vec<(i16, String)> {
    names.iter().enumerate().map(|(i, n)| (i as i16 + 1, n.to_string())).collect()
}

fn link(name: &str, table: u32, columns: Vec<i16>, target: u32, target_columns: Vec<i16>) -> Link {
    Link {
        name: Some(name.to_string()),
        table,
        columns,
        target: LinkTarget::Id { table: target, columns: target_columns },
        state: LinkState::Enforced,
        types: TypesAlike::BOTH,
    }
}

/// users (id, email UNIQUE); orders (id, user_id → users.id); order_items (order_id → orders,
/// line_no); shipments ((order_id, line_no) → order_items, order_id → orders); invites (email →
/// users.email, a unique key); orders_2026 a partition of orders; notes → order_items_2026 (a
/// partition referenced) and → a table not seen.
fn catalog() -> KeyCatalog {
    let mut k = KeyCatalog::default();
    k.add_table(USERS, "shop", "users", cols(&["id", "email"]));
    k.add_table(ORDERS, "shop", "orders", cols(&["id", "user_id"]));
    k.add_table(ITEMS, "shop", "order_items", cols(&["order_id", "line_no"]));
    k.add_table(SHIPMENTS, "shop", "shipments", cols(&["id", "order_id", "line_no"]));
    k.add_table(INVITES, "shop", "invites", cols(&["id", "email"]));
    k.add_table(ORDERS_2026, "shop", "orders_2026", cols(&["id", "user_id"]));
    k.add_table(NOTES, "shop", "notes", cols(&["id", "order_id", "secret_id"]));
    k.set_partition_of(ORDERS_2026, ORDERS);
    let links = vec![
        link("orders_user_fk", ORDERS, vec![2], USERS, vec![1]),
        link("items_order_fk", ITEMS, vec![1], ORDERS, vec![1]),
        link("shipments_item_fk", SHIPMENTS, vec![2, 3], ITEMS, vec![1, 2]),
        link("shipments_order_fk", SHIPMENTS, vec![2], ORDERS, vec![1]),
        link("invites_email_fk", INVITES, vec![2], USERS, vec![2]),
        link("notes_order_fk", NOTES, vec![2], ORDERS_2026, vec![1]),
        link("notes_secret_fk", NOTES, vec![3], 99, vec![1]),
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

fn traced(table: u32, names: &[&str]) -> Vec<Option<Traced>> {
    names.iter().map(|n| Some(Traced { table, column: n.to_string() })).collect()
}

fn found(k: &KeyCatalog, way: Way, row: &[Option<Traced>], cursor: usize) -> Result<Vec<Hop>, NoHop> {
    let g = relations::build(k).expect("links read");
    hops(k, &g, way, row, cursor)
}

fn table(name: &str) -> End {
    End::Table(TableRef { schema: "shop".into(), name: name.into() })
}

fn pairs(p: &[(&str, usize)]) -> Result<Vec<(String, usize)>, Blocked> {
    Ok(p.iter().map(|(c, i)| (c.to_string(), *i)).collect())
}

/// A key of two columns: both, in the key's order (not the result's), from either column.
#[test]
fn a_key_of_two_columns_pairs_each_in_the_keys_order() {
    let k = catalog();
    let row = traced(SHIPMENTS, &["line_no", "order_id", "id"]);
    let hops = found(&k, Way::Referenced, &row, 0).unwrap();
    assert_eq!(hops.len(), 1, "only the key through line_no");
    assert_eq!(hops[0].end, table("order_items"));
    assert_eq!(hops[0].columns, ["order_id", "line_no"]);
    assert_eq!(hops[0].pairs, pairs(&[("order_id", 1), ("line_no", 0)]));
    let hops = found(&k, Way::Referenced, &row, 1).unwrap();
    let names: Vec<_> = hops.iter().map(|h| h.key.clone().unwrap()).collect();
    assert_eq!(names, ["shipments_item_fk", "shipments_order_fk"], "both keys through order_id, by name");
}

/// A key column missing from the result, or in it twice: that key is blocked, not dropped.
#[test]
fn a_column_missing_or_twice_blocks_the_key() {
    let k = catalog();
    let row = traced(SHIPMENTS, &["line_no"]);
    let hops = found(&k, Way::Referenced, &row, 0).unwrap();
    assert_eq!(hops[0].pairs, Err(Blocked::NotInResult("order_id".into())));
    let row = traced(SHIPMENTS, &["line_no", "order_id", "order_id"]);
    let hops = found(&k, Way::Referenced, &row, 0).unwrap();
    assert_eq!(hops[0].pairs, Err(Blocked::Twice("order_id".into())));
    // The cursor's own column, though another of the same name follows: the cursor's.
    let hops = found(&k, Way::Referenced, &row, 1).unwrap();
    assert!(hops.iter().all(|h| h.pairs.as_ref().map_or(true, |p| p.iter().any(|(_, i)| *i == 1))));
    // A column of another table of the same name is not this row's.
    let mut row = traced(SHIPMENTS, &["line_no"]);
    row.push(Some(Traced { table: ORDERS, column: "order_id".into() }));
    let hops = found(&k, Way::Referenced, &row, 0).unwrap();
    assert_eq!(hops[0].pairs, Err(Blocked::NotInResult("order_id".into())));
}

/// `g r` through a key whose column compares otherwise than the column it references (another
/// collation), or whose comparison is not read: refused, the key checked the parent's way and a
/// filter on the child compares the child's. `g d` filters the parent's own column: followed.
#[test]
fn referencing_keys_compare_as_the_columns_they_reference() {
    let mut k = catalog();
    k.set_collation(INVITES, 2, Collation::Named("C".into()));
    let row = traced(USERS, &["id", "email"]);
    let other = |k: &KeyCatalog| {
        let hops = found(k, Way::Referencing, &row, 1).unwrap();
        hops.into_iter().map(|h| (h.end, h.pairs)).collect::<Vec<_>>()
    };
    assert_eq!(other(&k), [(table("invites"), Err(Blocked::Compares)), (table("orders"), pairs(&[("user_id", 0)]))]);
    let hops = found(&k, Way::Referenced, &traced(INVITES, &["id", "email"]), 1).unwrap();
    assert_eq!(hops[0].pairs, pairs(&[("email", 1)]));
    // Not read on the child (SQLite: another affinity than the parent's): not known, refused.
    let mut k = KeyCatalog::default();
    k.add_table(USERS, "shop", "users", cols(&["id", "email"]));
    k.add_table(INVITES, "shop", "invites", cols(&["id", "email"]));
    k.set_collation(USERS, 2, Collation::Named("BINARY".into()));
    k.set_links(Links::Read(vec![link("invites_email_fk", INVITES, vec![2], USERS, vec![2])]));
    assert_eq!(other(&k), [(table("invites"), Err(Blocked::Compares))]);
}

/// A key between types that may compare otherwise is refused the way they do, and only that way.
#[test]
fn keys_between_types_are_followed_only_the_ways_they_compare_alike() {
    for (referenced, referencing) in [(true, false), (false, true), (false, false)] {
        let mut k = KeyCatalog::default();
        k.add_table(USERS, "shop", "users", cols(&["id", "email"]));
        k.add_table(INVITES, "shop", "invites", cols(&["id", "email"]));
        k.set_collation(USERS, 2, Collation::None);
        k.set_collation(INVITES, 2, Collation::None);
        let types = TypesAlike { referenced, referencing };
        k.set_links(Links::Read(vec![Link { types, ..link("fk", INVITES, vec![2], USERS, vec![2]) }]));
        let want = |alike| if alike { pairs(&[("email", 1)]) } else { Err(Blocked::Compares) };
        let hops = found(&k, Way::Referenced, &traced(INVITES, &["id", "email"]), 1).unwrap();
        assert_eq!(hops[0].pairs, want(referenced));
        let hops = found(&k, Way::Referencing, &traced(USERS, &["id", "email"]), 1).unwrap();
        assert_eq!(hops[0].pairs, want(referencing));
    }
}

/// `g r` pairs the child's columns with this row's values of the columns referenced: a unique
/// key that is not the primary key too.
#[test]
fn referencing_keys_pair_the_childs_columns_with_the_referenced_ones() {
    let k = catalog();
    let row = traced(USERS, &["id", "email"]);
    let hops = found(&k, Way::Referencing, &row, 0).unwrap();
    let ends: Vec<_> = hops.iter().map(|h| (h.end.clone(), h.pairs.clone())).collect();
    assert_eq!(
        ends,
        [(table("invites"), pairs(&[("email", 1)])), (table("orders"), pairs(&[("user_id", 0)]))],
        "by table, then key"
    );
    let hops = found(&k, Way::Referenced, &row, 1);
    assert_eq!(hops, Err(NoHop::NoKey));
    let row = traced(INVITES, &["id"]);
    assert_eq!(found(&k, Way::Referencing, &row, 0), Err(NoHop::NotReferenced));
    assert_eq!(found(&k, Way::Referenced, &[None], 0), Err(NoHop::Untraced));
}

/// A partition's row follows its partitioned table's keys; a partition referenced is opened as
/// its partitioned table, by its columns' names.
#[test]
fn partitions_fold_into_their_partitioned_table() {
    let k = catalog();
    let row = traced(ORDERS_2026, &["id", "user_id"]);
    let hops = found(&k, Way::Referenced, &row, 1).unwrap();
    assert_eq!(hops[0].end, table("users"));
    assert_eq!(hops[0].pairs, pairs(&[("id", 1)]));
    let hops = found(&k, Way::Referencing, &row, 0).unwrap();
    let ends: Vec<_> = hops.iter().map(|h| h.end.clone()).collect();
    assert_eq!(ends, [table("notes"), table("order_items"), table("shipments")]);
    let row = traced(NOTES, &["id", "order_id", "secret_id"]);
    let hops = found(&k, Way::Referenced, &row, 1).unwrap();
    assert_eq!(hops[0].end, table("orders"), "the partitioned table");
    assert_eq!(hops[0].pairs, pairs(&[("id", 1)]));
}

/// A target the keys do not hold: a stub, blocked; a SQLite key naming a column its target has
/// not: unresolved.
#[test]
fn stubs_and_unresolved_columns_are_blocked() {
    let k = catalog();
    let row = traced(NOTES, &["id", "order_id", "secret_id"]);
    let hops = found(&k, Way::Referenced, &row, 2).unwrap();
    assert_eq!(hops[0].end, End::Stub(Stub::Unseen { id: 99 }));
    assert_eq!(hops[0].pairs, Err(Blocked::Stub));
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::Sqlite);
    k.add_table(1, "main", "parent", cols(&["id"]));
    k.add_table(2, "main", "child", cols(&["id", "parent_id"]));
    let named = |table: &str, column: &str| Link {
        name: None,
        table: 2,
        columns: vec![2],
        target: LinkTarget::Named { schema: "main".into(), table: table.into(), columns: vec![column.into()] },
        state: LinkState::Declared,
        types: TypesAlike::BOTH,
    };
    k.set_links(Links::Read(vec![named("PARENT", "nope"), named("gone", "id")]));
    k.set_every_table();
    let row = traced(2, &["id", "parent_id"]);
    let hops = found(&k, Way::Referenced, &row, 1).unwrap();
    assert_eq!(hops[0].end, End::Stub(Stub::Missing { schema: "main".into(), table: "gone".into() }));
    assert_eq!(hops[0].pairs, Err(Blocked::Stub));
    assert_eq!(hops[1].end, End::Table(TableRef { schema: "main".into(), name: "parent".into() }));
    assert_eq!(hops[1].pairs, Err(Blocked::Unresolved("main.parent".into())));
    // From the parent: the child's key names a column it does not have.
    let row = traced(1, &["id"]);
    let hops = found(&k, Way::Referencing, &row, 0).unwrap();
    assert_eq!(hops[0].pairs, Err(Blocked::Unresolved("main.parent".into())));
}

/// The condition: each column equal to its value in the key's order; a NULL refuses with its
/// column; written with each engine's literals.
#[test]
fn the_condition_is_each_column_equal_and_null_refused() {
    let v = |s: &str| Some(Value::Text(s.into()));
    let n = |s: &str| Some(Value::Number(s.into()));
    let cond = key_cond(vec![("order_id".into(), n("10")), ("line_no".into(), n("2"))]).unwrap();
    let facts = |kinds: &[(&str, ColumnKind)]| kinds.iter().map(|(c, k)| ColumnFacts::new(*c, *k)).collect::<Vec<_>>();
    let numbers = facts(&[("order_id", ColumnKind::Number), ("line_no", ColumnKind::Number)]);
    let pg = Target::new(Dialect::Postgres, numbers.clone());
    assert_eq!(query::render(&cond, &pg).unwrap(), "order_id = 10 AND line_no = 2");
    assert_eq!(key_cond(vec![("a".into(), n("1")), ("b".into(), None)]), Err("b".to_string()));
    assert_eq!(key_cond(vec![("a".into(), Some(Value::Null))]), Err("a".to_string()));
    let text = key_cond(vec![("email".into(), v("o'neil"))]).unwrap();
    let kinds = facts(&[("email", ColumnKind::Text)]);
    assert_eq!(query::render(&text, &Target::new(Dialect::Postgres, kinds.clone())).unwrap(), "email = 'o''neil'");
    assert_eq!(query::render(&text, &Target::new(Dialect::Mssql, kinds.clone())).unwrap(), "[email] = N'o''neil'");
    let my = Dialect::MySql(MySqlMode {
        ansi_quotes: false,
        no_backslash_escapes: false,
        dollar_quotes: DollarQuotes::NotRead,
        ignore_space: false,
        foreign_charset: false,
        no_auto_value_on_zero: false,
    });
    let mut t = Target::new(my, kinds);
    t.utf8mb4 = true;
    assert_eq!(query::render(&text, &t).unwrap(), "`email` = 'o''neil'");
    let bytes = key_cond(vec![("k".into(), Some(Value::Bytes(vec![1, 0xab])))]).unwrap();
    let t = Target::new(Dialect::Sqlite, facts(&[("k", ColumnKind::Other)]));
    assert_eq!(query::render(&bytes, &t).unwrap(), r#""k" = X'01AB'"#);
}

/// An open table tab is the one a filtered open goes to only when it is of the same profile,
/// database and table, with exactly that filter applied.
#[test]
fn an_open_tab_is_used_again_only_with_exactly_that_filter() {
    let p = ProfileId::new();
    let users = TableRef { schema: "shop".into(), name: "users".into() };
    let mut m = TabManager::default();
    let with = |m: &mut TabManager, filter: Option<&str>, database: Option<&str>| {
        let id = m.open(TabKind::Table, Some(p), Editor::new(""));
        let t = m.get_mut(id).unwrap();
        t.doc.table = Some(users.clone());
        t.context.database = database.map(str::to_string);
        let name = TableName { database: None, schema: "shop".into(), name: "users".into() };
        let q = Query { filter: filter.map(|f| Filter { text: f.into(), recognised: None }), ..Query::table(name) };
        t.doc.table_query = Some(Box::new(TableQuery::restored(q)));
        id
    };
    let unfiltered = with(&mut m, None, None);
    let other = with(&mut m, Some("id = 8"), None);
    let elsewhere = with(&mut m, Some("id = 7"), Some("other"));
    assert_eq!(m.find_table_filtered(p, None, &users, "id = 7"), None, "no tab with exactly that filter");
    let same = with(&mut m, Some("id = 7"), None);
    assert_eq!(m.find_table_filtered(p, None, &users, "id = 7"), Some(same));
    assert_eq!(m.find_table_filtered(p, None, &users, "id = 8"), Some(other));
    assert_eq!(m.find_table_filtered(p, Some("other"), &users, "id = 7"), Some(elsewhere));
    assert_eq!(m.find_table_filtered(p, None, &users, "id =  7"), None, "exactly the text");
    assert_eq!(m.find_table_filtered(ProfileId::new(), None, &users, "id = 7"), None);
    assert_eq!(m.find_table(p, None, &users), Some(same), "an open without a filter: any, the last used");
    m.activate(m.position(unfiltered).unwrap());
    assert_eq!(m.find_table(p, None, &users), Some(unfiltered));
}

/// Of several open tabs of a table that fit, an open goes to the one used most recently, not
/// the first in the bar.
#[test]
fn of_several_tabs_of_a_table_the_one_used_last_goes() {
    let p = ProfileId::new();
    let users = TableRef { schema: "shop".into(), name: "users".into() };
    let mut m = TabManager::new(Some(p), Editor::new(""));
    let console = m.active().id;
    let open = |m: &mut TabManager| {
        let id = m.open(TabKind::Table, Some(p), Editor::new(""));
        let t = m.get_mut(id).unwrap();
        t.doc.table = Some(users.clone());
        let name = TableName { database: None, schema: "shop".into(), name: "users".into() };
        let q = Query { filter: Some(Filter { text: "id = 7".into(), recognised: None }), ..Query::table(name) };
        t.doc.table_query = Some(Box::new(TableQuery::restored(q)));
        id
    };
    let first = open(&mut m);
    let second = open(&mut m);
    let go = |m: &mut TabManager, id| assert!(m.activate(m.position(id).unwrap()));
    go(&mut m, console);
    assert_eq!(m.find_table(p, None, &users), Some(second));
    assert_eq!(m.find_table_filtered(p, None, &users, "id = 7"), Some(second));
    go(&mut m, first);
    go(&mut m, second);
    go(&mut m, first);
    go(&mut m, console);
    assert_eq!(m.find_table(p, None, &users), Some(first));
    assert_eq!(m.find_table_filtered(p, None, &users, "id = 7"), Some(first));
}
