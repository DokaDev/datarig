use super::*;
use datarig_core::driver::keys::{Link, TypesAlike};

/// A link from columns `columns` of table `from` to columns `to_columns` of table `to`.
fn link(name: Option<&str>, from: u32, columns: &[i16], to: u32, to_columns: &[i16]) -> Link {
    let target = LinkTarget::Id { table: to, columns: to_columns.to_vec() };
    Link {
        name: name.map(str::to_string),
        table: from,
        columns: columns.to_vec(),
        target,
        state: LinkState::Enforced,
        types: TypesAlike::BOTH,
    }
}

/// `shop.orders` (1), referenced by `shop.payments` (2), `shop.order_items` (3, by two links:
/// a composite one and a single one), itself (a parent order) and `audit.order_log` (4), in a
/// catalogue of every table (`every`) or of only the tables the user can see.
fn shop(every: bool) -> Keys {
    let mut k = KeyCatalog::default();
    let cols =
        |names: &[&str]| names.iter().enumerate().map(|(i, n)| (i as i16 + 1, n.to_string())).collect::<Vec<_>>();
    k.add_table(1, "shop", "orders", cols(&["id", "line", "parent_id"]));
    k.add_table(2, "shop", "payments", cols(&["id", "order_id"]));
    k.add_table(3, "shop", "order_items", cols(&["order_id", "line", "first_order_id"]));
    k.add_table(4, "audit", "order_log", cols(&["id", "order_id"]));
    if every {
        k.set_every_table();
    }
    k.set_links(Links::Read(vec![
        link(Some("payments_order_fk"), 2, &[2], 1, &[1]),
        link(Some("order_items_order_fk"), 3, &[1, 2], 1, &[1, 2]),
        link(Some("order_items_first_fk"), 3, &[3], 1, &[1]),
        link(Some("orders_parent_fk"), 1, &[3], 1, &[1]),
        link(None, 4, &[2], 1, &[1]),
    ]));
    Keys::loaded(k)
}

fn from(schema: &str, name: &str, columns: &[&str], constraint: Option<&str>) -> Referrer {
    Referrer::Link {
        table: TableRef { schema: schema.into(), name: name.into() },
        columns: columns.iter().map(|c| c.to_string()).collect(),
        name: constraint.map(str::to_string),
    }
}

#[test]
fn referenced_by_lists_every_link_into_the_table_by_table_then_constraint() {
    assert_eq!(
        referenced_by(&shop(true), "shop", "orders"),
        [
            from("audit", "order_log", &["order_id"], None),
            from("shop", "order_items", &["first_order_id"], Some("order_items_first_fk")),
            from("shop", "order_items", &["order_id", "line"], Some("order_items_order_fk")),
            from("shop", "orders", &["parent_id"], Some("orders_parent_fk")),
            from("shop", "payments", &["order_id"], Some("payments_order_fk")),
        ],
        "a composite link with all its columns, the self-reference, the other schema's table"
    );
    assert_eq!(referenced_by(&shop(true), "shop", "payments"), [], "no table references it: known, none");
}

#[test]
fn referenced_by_says_what_the_keys_cannot_tell() {
    let lines = referenced_by(&shop(false), "shop", "payments");
    assert_eq!(lines, [Referrer::Unseen], "only the tables the user can see: never none");
    let lines = referenced_by(&shop(false), "shop", "orders");
    assert_eq!((lines.len(), lines.last()), (6, Some(&Referrer::Unseen)), "the links known, then the note");
    assert_eq!(referenced_by(&Keys::Unknown, "shop", "orders"), [Referrer::NotRead]);
    assert_eq!(referenced_by(&Keys::Failed("lock".into()), "shop", "orders"), [Referrer::Failed]);
    let mut k = KeyCatalog::default();
    k.add_table(1, "shop", "orders", [(1, "id".to_string())]);
    k.set_every_table();
    assert_eq!(referenced_by(&Keys::loaded(k), "shop", "orders"), [Referrer::NoLinks], "links not read");
    assert_eq!(referenced_by(&shop(true), "shop", "invoices"), [Referrer::NotRead], "read before it was there");
}
