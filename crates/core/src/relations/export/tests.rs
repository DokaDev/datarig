use super::*;
use crate::driver::keys::{Collation, KeyKind, KeySets, Link, LinkState, TypesAlike};
use crate::relations::build;
use crate::sql::complete::{ColumnInfo, Relation};

/// A catalogue and the completion catalogue's types being built.
#[derive(Default)]
struct Fixture {
    k: KeyCatalog,
    links: Vec<Link>,
    types: Catalog,
}

impl Fixture {
    /// Table `id` with its columns `(name, type)` (an empty type: not read), every column `NOT
    /// NULL`, `primary` its primary key. The types are read when every column has one.
    fn table(&mut self, id: u32, schema: &str, name: &str, columns: &[(&str, &str)], primary: &[i16]) -> &mut Self {
        let k = &mut self.k;
        k.add_table(id, schema, name, columns.iter().enumerate().map(|(i, c)| (i as i16 + 1, c.0.to_string())));
        for n in 1..=columns.len() as i16 {
            k.set_not_null(id, n, true);
            k.set_collation(id, n, Collation::None);
        }
        k.mark(id, primary, KeyKind::Primary);
        k.set_key_sets(id, KeySets { primary: Some(primary.to_vec()), unique: Vec::new() });
        if columns.iter().all(|c| !c.1.is_empty()) {
            self.types.relations.push(Relation {
                schema: schema.into(),
                name: name.into(),
                is_view: false,
                columns: columns.iter().map(|c| ColumnInfo::new(c.0, c.1)).collect(),
            });
        }
        self
    }

    fn unique(&mut self, id: u32, column: i16) -> &mut Self {
        self.k.mark(id, &[column], KeyKind::Unique);
        let mut sets = self.k.table(id).and_then(|t| t.key_sets.clone()).unwrap_or_default();
        sets.unique.push(vec![column]);
        self.k.set_key_sets(id, sets);
        self
    }

    fn nullable(&mut self, id: u32, column: i16) -> &mut Self {
        self.k.set_not_null(id, column, false);
        self
    }

    fn fk(&mut self, name: Option<&str>, from: u32, columns: &[i16], to: u32, target: &[i16]) -> &mut Self {
        self.k.mark(from, columns, KeyKind::Foreign);
        self.links.push(Link {
            name: name.map(str::to_string),
            table: from,
            columns: columns.to_vec(),
            target: LinkTarget::Id { table: to, columns: target.to_vec() },
            state: LinkState::Enforced,
            types: TypesAlike::BOTH,
        });
        self
    }

    fn named(&mut self, name: &str, from: u32, column: i16, schema: &str, table: &str, target: &str) -> &mut Self {
        self.k.mark(from, &[column], KeyKind::Foreign);
        self.links.push(Link {
            name: Some(name.into()),
            table: from,
            columns: vec![column],
            target: LinkTarget::Named { schema: schema.into(), table: table.into(), columns: vec![target.into()] },
            state: LinkState::Enforced,
            types: TypesAlike::BOTH,
        });
        self
    }

    fn done(&mut self) -> (KeyCatalog, Graph, Types) {
        let mut k = std::mem::take(&mut self.k);
        k.set_links(Links::Read(std::mem::take(&mut self.links)));
        let g = build(&k).expect("links read");
        let types = Types::from_catalog(&self.types, k.names());
        (k, g, types)
    }
}

const USERS: u32 = 1;
const ORDERS: u32 = 2;
const ADDRESSES: u32 = 3;
const SHIPMENTS: u32 = 4;
const ITEMS: u32 = 5;
const PRODUCTS: u32 = 6;

/// The shop example: orders reference users and (nullable) addresses; shipments reference
/// orders by a unique column; order items reference orders and products.
fn shop() -> (KeyCatalog, Graph, Types) {
    let mut f = Fixture::default();
    f.table(USERS, "shop", "users", &[("id", "bigint"), ("email", "varchar"), ("name", "text")], &[1]).unique(USERS, 2);
    let orders = [
        ("id", "bigint"),
        ("user_id", "bigint"),
        ("shipping_address_id", "bigint"),
        ("total_amount", "decimal(12,2)"),
        ("ordered_at", "timestamp with time zone"),
    ];
    f.table(ORDERS, "shop", "orders", &orders, &[1]).nullable(ORDERS, 3);
    f.table(ADDRESSES, "shop", "addresses", &[("id", "bigint"), ("user_id", "bigint"), ("city", "text")], &[1]);
    f.table(SHIPMENTS, "shop", "shipments", &[("id", "bigint"), ("order_id", "bigint"), ("carrier", "text")], &[1]);
    f.unique(SHIPMENTS, 2);
    let items = [("order_id", "bigint"), ("line_no", "int"), ("product_id", "bigint"), ("quantity", "int")];
    f.table(ITEMS, "shop", "order_items", &items, &[1, 2]);
    f.table(PRODUCTS, "shop", "products", &[("id", "bigint"), ("name", "text")], &[1]);
    f.fk(Some("orders_user_id_fk"), ORDERS, &[2], USERS, &[1]);
    f.fk(Some("orders_address_fk"), ORDERS, &[3], ADDRESSES, &[1]);
    f.fk(Some("addresses_user_id_fk"), ADDRESSES, &[2], USERS, &[1]);
    f.fk(Some("shipments_order_id_fk"), SHIPMENTS, &[2], ORDERS, &[1]);
    f.fk(Some("order_items_order_id_fk"), ITEMS, &[1], ORDERS, &[1]);
    f.fk(Some("order_items_product_id_fk"), ITEMS, &[3], PRODUCTS, &[1]);
    f.done()
}

/// Names Mermaid and D2 cannot take as they are: spaces, dots, quotes, D2's own words, CJK;
/// types of more than one word; a self-reference; a composite link; a link with no name; a
/// table that is missing (or not seen) and one known only by its id; a schema whose types were
/// not read.
fn edge() -> (KeyCatalog, Graph, Types) {
    let mut f = Fixture::default();
    f.table(10, "sales", "顧客", &[("id", "bigint"), ("名前", "text")], &[1]);
    let order = [
        ("id", "bigint"),
        ("customer id", "bigint"),
        ("label", "text"),
        ("placed at", "timestamp with time zone"),
        ("amount", "numeric(12,2)"),
        ("parent_id", "bigint"),
        ("coupon", "character varying(20)"),
        ("2nd", "_int4"),
    ];
    f.table(11, "sales", "order", &order, &[1]).nullable(11, 5).nullable(11, 6);
    f.table(20, "my schema", "a.b", &[("order_id", ""), ("line_no", "")], &[1, 2]);
    f.table(21, "my schema", "line \"items\"", &[("id", ""), ("order_id", ""), ("line_no", ""), ("note", "")], &[1]);
    f.fk(Some("order_customer_fk"), 11, &[2], 10, &[1]);
    f.fk(Some("order_parent_fk"), 11, &[6], 11, &[1]);
    f.named("order_coupon_fk", 11, 7, "promo", "coupons", "code");
    f.fk(None, 20, &[1], 11, &[1]);
    f.fk(Some("items \"ab\" fk"), 21, &[2, 3], 20, &[1, 2]);
    f.fk(Some("items_secret_fk"), 21, &[4], 999, &[1]);
    f.done()
}

/// What each writer writes for each fixture, scope and column set compared with
/// `golden/<name>` (`DATARIG_BLESS=1` writes them anew).
#[test]
fn the_writers_write_the_golden_files() {
    let (shop_k, shop_g, shop_t) = shop();
    let (edge_k, edge_g, edge_t) = edge();
    let cases: [(&str, &KeyCatalog, &Graph, &Types, Columns); 5] = [
        ("shop_keys", &shop_k, &shop_g, &shop_t, Columns::Keys),
        ("shop_every", &shop_k, &shop_g, &shop_t, Columns::Every),
        ("edge_every", &edge_k, &edge_g, &edge_t, Columns::Every),
        ("edge_keys", &edge_k, &edge_g, &edge_t, Columns::Keys),
        ("edge_names", &edge_k, &edge_g, &edge_t, Columns::Names),
    ];
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/relations/export/golden");
    for (name, k, g, t, columns) in cases {
        for (ext, text) in
            [("mmd", mermaid(k, g, &Scope::Every, columns, t).text), ("d2", d2(k, g, &Scope::Every, columns, t).text)]
        {
            let path = format!("{dir}/{name}.{ext}");
            if std::env::var_os("DATARIG_BLESS").is_some() {
                std::fs::write(&path, &text).unwrap();
            }
            let want = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert_eq!(text, want, "{path} (DATARIG_BLESS=1 writes it anew)");
        }
    }
}

#[test]
fn the_counts_say_what_the_export_holds() {
    let (k, g, t) = edge();
    let d = mermaid(&k, &g, &Scope::Every, Columns::Every, &t);
    // Four tables; the missing coupon table and the table known by its id are stubs; the two
    // tables of `my schema` have no types.
    assert_eq!(d.counts, Counts { tables: 4, links: 6, stubs: 2, untyped: 2 });
    assert!(d.text.contains("%% Column types were not loaded for 2 tables"), "{}", d.text);
    assert!(
        d2(&k, &g, &Scope::Every, Columns::Every, &t).text.starts_with("# Column types were not loaded for 2 tables")
    );
    // Names only: no column, so no type is missing.
    assert_eq!(mermaid(&k, &g, &Scope::Every, Columns::Names, &t).counts.untyped, 0);
    let (k, g, t) = shop();
    let d = mermaid(&k, &g, &Scope::Every, Columns::Keys, &t);
    assert_eq!(d.counts, Counts { tables: 6, links: 6, stubs: 0, untyped: 0 });
    assert!(!d.text.contains("%%"));
}

#[test]
fn a_scope_takes_a_neighbourhood_a_schema_or_everything() {
    let (k, g, t) = shop();
    // Around addresses: itself, users and orders, and the links between the three.
    let d = mermaid(&k, &g, &Scope::Around(ADDRESSES), Columns::Names, &t);
    assert_eq!(d.counts, Counts { tables: 3, links: 3, stubs: 0, untyped: 0 });
    let (k, g, t) = edge();
    // `my schema` holds two tables; its links reach `sales.order` and the table known by its id.
    let d = mermaid(&k, &g, &Scope::Schema("my schema".into()), Columns::Keys, &t);
    assert_eq!(d.counts, Counts { tables: 3, links: 3, stubs: 1, untyped: 2 });
    assert!(d.text.contains("\"sales.order\""));
    assert!(!d.text.contains("顧客"), "a table two links away is not in it");
    assert_eq!(mermaid(&k, &g, &Scope::Every, Columns::Keys, &t).counts.links, 6);
}

#[test]
fn mermaids_limits_are_its_default_configuration() {
    assert!(!over_mermaid_limits(500, 50_000));
    assert!(over_mermaid_limits(501, 10));
    assert!(over_mermaid_limits(1, 50_001));
    // Counted as Mermaid counts text: UTF-16 units.
    assert_eq!(mermaid_length("顧客"), 2);
    assert_eq!(mermaid_length("🐘"), 2);
    assert_eq!(markdown("erDiagram\n"), "```mermaid\nerDiagram\n```\n");
}

#[test]
fn names_and_types_are_written_as_each_format_takes_them() {
    assert_eq!(mermaid_name("user_id"), ("user_id".into(), false));
    assert_eq!(mermaid_name("名前"), ("名前".into(), false));
    assert_eq!(mermaid_name("placed at"), ("placed_at".into(), true));
    assert_eq!(mermaid_name("2nd"), ("_2nd".into(), true));
    assert_eq!(mermaid_type("decimal(12,2)"), ("decimal".into(), true));
    assert_eq!(mermaid_type("timestamp with time zone"), ("timestamp".into(), true));
    assert_eq!(mermaid_type("int4"), ("int4".into(), false));
    assert_eq!(mermaid_type("_int4"), (NO_TYPE.into(), true));
    assert_eq!(mermaid_text("a \"b\""), "a 'b'");
    assert_eq!(d2_key("users"), "users");
    assert_eq!(d2_key("Label"), "\"Label\"");
    assert_eq!(d2_key("a.b"), "\"a.b\"");
    assert_eq!(d2_key("say \"hi\" \\"), "\"say \\\"hi\\\" \\\\\"");
    assert_eq!(d2_value("timestamp with time zone"), "timestamp with time zone");
    assert_eq!(d2_value("decimal(12,2)"), "\"decimal(12,2)\"");
    assert_eq!(d2_value("null"), "\"null\"");
}
