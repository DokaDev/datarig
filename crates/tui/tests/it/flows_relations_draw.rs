//! The Relations tab's first view as cards and lines: the starting table's card in the
//! middle, the tables it references on the left, those that reference it on the right, the
//! counts at the ends of each line, the legend and the focused relation in words. The keys walk
//! the cards (`j` `k` in a lane, `h` `l` across), light the focused card's relations, start
//! again from a card, change the columns shown (`c`), open a table's rows or DDL (`t`, `D`),
//! copy a line's join condition (`y`), show it in full (`i`), show the notes (`I`), move the
//! view (`<` `>`, the wheel), search tables and columns (`/`, `n`, `N`); the mouse focuses and
//! starts, and the pointer over a card or a line lights its relations. The columns' types come
//! from the completion catalogue when it is read.

use crate::common;

use common::*;
use datarig_core::config::Animations;
use datarig_core::driver::keys::{
    Collation, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links, TypesAlike,
};
use datarig_core::driver::{DbCommand, DbEvent};
use datarig_core::sql::complete::{Catalog, ColumnInfo, Relation};
use datarig_i18n::Lang;
use datarig_tui::app::Focus;
use datarig_tui::app::animation::IDLE;
use datarig_tui::app::relations::boxes::Boxes;
use datarig_tui::app::relations::flow::STEP;
use datarig_tui::app::relations::layout::{Density, Fit, Lane, START};
use datarig_tui::app::relations::shimmer;
use datarig_tui::app::relations::take_layout_builds;
use datarig_tui::theme::{self, ColorDepth};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::style::Modifier;
use std::sync::Arc;
use std::time::Duration;

const T_USERS: u32 = 20_001;
const T_ORDERS: u32 = 20_002;
const T_ADDRESSES: u32 = 20_003;
const T_ITEMS: u32 = 20_004;
const T_PRODUCTS: u32 = 20_005;
const T_PAYMENTS: u32 = 20_006;
const T_SHIPMENTS: u32 = 20_007;

/// A catalogue being built: each table's first column its primary key, every column `NOT
/// NULL` with no collation unless said otherwise.
struct Cat(KeyCatalog, Vec<Link>);

impl Cat {
    fn new() -> Self {
        Cat(KeyCatalog::default(), Vec::new())
    }

    fn table(&mut self, id: u32, schema: &str, name: &str, columns: &[&str]) -> &mut Self {
        let k = &mut self.0;
        k.add_table(id, schema, name, columns.iter().enumerate().map(|(i, c)| (i as i16 + 1, c.to_string())));
        for n in 1..=columns.len() as i16 {
            k.set_not_null(id, n, true);
            k.set_collation(id, n, Collation::None);
        }
        k.mark(id, &[1], KeyKind::Primary);
        k.set_key_sets(id, KeySets { primary: Some(vec![1]), unique: Vec::new() });
        self
    }

    fn sets(&mut self, id: u32, primary: &[i16], unique: &[i16]) -> &mut Self {
        self.0.mark(id, primary, KeyKind::Primary);
        for &u in unique {
            self.0.mark(id, &[u], KeyKind::Unique);
        }
        let unique = unique.iter().map(|u| vec![*u]).collect();
        self.0.set_key_sets(id, KeySets { primary: Some(primary.to_vec()), unique });
        self
    }

    fn nullable(&mut self, id: u32, column: i16) -> &mut Self {
        self.0.set_not_null(id, column, false);
        self
    }

    fn fk(&mut self, name: &str, from: u32, column: i16, to: u32, state: LinkState) -> &mut Self {
        self.0.mark(from, &[column], KeyKind::Foreign);
        let target = LinkTarget::Id { table: to, columns: vec![1] };
        self.1.push(Link {
            name: Some(name.into()),
            table: from,
            columns: vec![column],
            target,
            state,
            types: TypesAlike::BOTH,
        });
        self
    }

    fn named(&mut self, name: &str, from: u32, column: i16, schema: &str, table: &str, target: &str) -> &mut Self {
        self.0.mark(from, &[column], KeyKind::Foreign);
        let target = LinkTarget::Named { schema: schema.into(), table: table.into(), columns: vec![target.into()] };
        let state = LinkState::Enforced;
        self.1.push(Link {
            name: Some(name.into()),
            table: from,
            columns: vec![column],
            target,
            state,
            types: TypesAlike::BOTH,
        });
        self
    }

    fn done(&mut self) -> KeyCatalog {
        let mut k = std::mem::take(&mut self.0);
        k.set_links(Links::Read(std::mem::take(&mut self.1)));
        k
    }
}

/// The shop example: `orders` references `users`, `addresses` and a coupon table the keys do
/// not hold (only the tables the user may see were read); `order_items`, `payments` and
/// `shipments` reference `orders.id`; `addresses` references `users`, `order_items` `products`.
fn shop() -> Cat {
    let mut c = Cat::new();
    c.table(T_USERS, "shop", "users", &["id", "email", "name", "created_at", "note"]).sets(T_USERS, &[1], &[2]);
    c.table(
        T_ORDERS,
        "shop",
        "orders",
        &["id", "user_id", "shipping_address_id", "coupon_code", "status", "total_amount", "ordered_at", "note"],
    );
    c.nullable(T_ORDERS, 3).nullable(T_ORDERS, 4).nullable(T_ORDERS, 8);
    let address = ["id", "user_id", "street", "city", "postcode", "country", "label", "created_at"];
    c.table(T_ADDRESSES, "shop", "addresses", &address);
    c.table(T_ITEMS, "shop", "order_items", &["order_id", "line_no", "product_id", "quantity", "price"]);
    c.sets(T_ITEMS, &[1, 2], &[]);
    c.table(T_PRODUCTS, "shop", "products", &["id", "name"]);
    c.table(T_PAYMENTS, "shop", "payments", &["id", "order_id", "amount", "method", "paid_at", "status"]);
    c.table(T_SHIPMENTS, "shop", "shipments", &["id", "order_id", "carrier", "tracking", "shipped_at"]);
    c.sets(T_SHIPMENTS, &[1], &[2]);
    c.fk("orders_user_id_fk", T_ORDERS, 2, T_USERS, LinkState::Enforced);
    c.fk("orders_address_fk", T_ORDERS, 3, T_ADDRESSES, LinkState::Enforced);
    c.named("orders_coupon_fk", T_ORDERS, 4, "promo", "coupons", "code");
    c.fk("addresses_user_id_fk", T_ADDRESSES, 2, T_USERS, LinkState::Enforced);
    c.fk("order_items_order_id_fk", T_ITEMS, 1, T_ORDERS, LinkState::Enforced);
    c.fk("order_items_product_id_fk", T_ITEMS, 3, T_PRODUCTS, LinkState::Enforced);
    c.fk("payments_order_id_fk", T_PAYMENTS, 2, T_ORDERS, LinkState::Enforced);
    c.fk("shipments_order_id_fk", T_SHIPMENTS, 2, T_ORDERS, LinkState::Enforced);
    c
}

/// Connected with `k` read, `name`'s Relations tab open with the focus.
fn open_with(k: KeyCatalog, name: &str) -> Harness {
    open_typed(k, None, name)
}

/// The same with the completion catalogue `types` read first, as a connection reads it.
fn open_typed(k: KeyCatalog, types: Option<Catalog>, name: &str) -> Harness {
    let mut h = Harness::connected(Lang::En);
    if let Some(types) = types {
        h.db(DbEvent::Catalog(Ok(types)));
    }
    h.db(DbEvent::Keys(Ok(k)));
    h.command(&format!("relations {name}"));
    h.sent();
    assert!(h.app.tab().is_relations());
    assert_eq!(h.app.focus, Focus::Results);
    h
}

/// The shop's tables in the completion catalogue, their types as PostgreSQL names them.
fn shop_types() -> Catalog {
    let table = |name: &str, columns: &[(&str, &str)]| Relation {
        schema: "shop".into(),
        name: name.into(),
        is_view: false,
        columns: columns.iter().map(|(c, t)| ColumnInfo::new(*c, *t)).collect(),
    };
    let int8 = "bigint";
    let varchar = "character varying";
    Catalog {
        schemas: vec!["shop".into()],
        relations: vec![
            table("addresses", &[("id", int8), ("user_id", int8), ("street", "text"), ("city", "text")]),
            table("order_items", &[("order_id", int8), ("line_no", "integer"), ("product_id", int8)]),
            table(
                "orders",
                &[
                    ("id", int8),
                    ("user_id", int8),
                    ("shipping_address_id", int8),
                    ("coupon_code", varchar),
                    ("status", "text"),
                    ("total_amount", "numeric"),
                    ("ordered_at", "date"),
                    ("note", "text"),
                ],
            ),
            table("payments", &[("id", int8), ("order_id", int8)]),
            table("shipments", &[("id", int8), ("order_id", int8)]),
            table("users", &[("id", int8), ("email", varchar), ("name", "text")]),
        ],
    }
}

pub(crate) fn shop_open() -> Harness {
    open_typed(shop().done(), Some(shop_types()), "shop.orders")
}

/// The explorer hidden (`Space b`), as the view is meant to be seen.
pub(crate) fn hide_explorer(h: &mut Harness) {
    h.key(KeyCode::Char(' '));
    h.keys("b");
    assert_eq!(h.app.focus, Focus::Results);
}

fn start(h: &Harness) -> String {
    h.app.tab().doc.relations.as_ref().expect("a Relations tab").start.label()
}

/// The focused card's title.
pub(crate) fn focused(h: &Harness) -> String {
    let b = h.app.relations_boxes().expect("cards and lines");
    b.layout.cards[b.focus].title.clone()
}

fn shot(h: &mut Harness, name: &str) {
    assert_screen!(format!("relations_draw_{name}_en_120x40"), Lang::En, h.draw(120, 40));
    assert_screen!(format!("relations_draw_{name}_en_80x24"), Lang::En, h.draw(80, 24));
}

/// The cells of the screen's line holding `text`, from where it starts, `text`'s width of them.
pub(crate) fn cells_of(term: &Terminal<TestBackend>, text: &str) -> Vec<ratatui::buffer::Cell> {
    let buf = term.backend().buffer();
    let w = buf.area.width as usize;
    for y in 0..buf.area.height {
        let line: Vec<&str> = (0..w as u16).map(|x| buf[(x, y)].symbol()).collect();
        let joined: String = line.concat();
        if let Some(at) = joined.find(text) {
            // The column of the byte offset: symbols before it, each one column here.
            let col = joined[..at].chars().count();
            return (col..col + text.chars().count()).map(|x| buf[(x as u16, y)].clone()).collect();
        }
    }
    panic!("{text:?} not on screen");
}

/// `text` is drawn lit (the theme's `relations` colour, not bold), or not.
fn lit(term: &Terminal<TestBackend>, text: &str) -> bool {
    let th = theme::cur();
    cells_of(term, text).iter().all(|c| c.fg == th.relations && !c.modifier.contains(Modifier::BOLD))
}

/// The shop example in each density at 120x40 and 80x24, the focus on the start.
#[test]
fn snapshots_of_each_density() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    shot(&mut h, "keys");
    assert_screen!("relations_draw_keys_en_100x30", Lang::En, h.draw(100, 30));
    h.keys("c");
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().density, Density::Names);
    shot(&mut h, "names");
    assert_screen!("relations_draw_names_en_100x30", Lang::En, h.draw(100, 30));
    h.keys("c");
    shot(&mut h, "all");
    h.keys("c");
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().density, Density::Keys);
    assert!(h.sent().is_empty(), "drawing sends nothing");
}

/// The hit rectangle of the card titled `title`, as last drawn.
pub(crate) fn card_at(h: &Harness, title: &str) -> (u16, u16) {
    let b = h.app.relations_boxes().expect("cards and lines");
    let i = b.layout.cards.iter().position(|c| c.title == title).unwrap_or_else(|| panic!("no card {title}"));
    let r = h.app.tab().doc.relations.as_ref().unwrap();
    let (rect, _) = r.hits.iter().find(|h| h.1 == i).unwrap_or_else(|| panic!("{title} not drawn"));
    (rect.x + 2, rect.y + 1)
}

/// Focus on a neighbour lights it, its line and the key rows at both ends, and spells the
/// relation out; on the starting card every relation is lit.
#[test]
fn focus_lights_the_cards_relations() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    let term = h.draw(120, 40);
    for row in ["user_id", "shipping_address_id", "coupon_code", "order_id"] {
        assert!(lit(&term, row), "{row} lit with the start focused");
    }
    assert!(!lit(&term, "email"), "a row no line reaches is not");
    // The lit lines drawn whole (a dash moves along them while `[ui] animations` is on).
    h.app.prefs.animations = Animations::Off;
    h.keys("h");
    assert_eq!(focused(&h), "users");
    let term = h.draw(120, 40);
    assert!(lit(&term, "┏") && lit(&term, "┛"), "the focused card's border");
    assert!(!lit(&term, "users"), "its title stays bold in the text colour");
    assert!(lit(&term, "user_id"), "the start's row of the line");
    assert!(lit(&term, "┠") && lit(&term, "─1─────┐"), "the line, its joint and its count");
    assert!(!lit(&term, "shipping_address_id"), "another line's row");
    assert_eq!(
        h.app.relations_boxes().unwrap().focus_line,
        "orders.user_id → users.id · N orders : 1 users · orders_user_id_fk, enforced · Enter start here"
    );
    shot(&mut h, "focus_neighbour");
    h.keys("l");
    assert_eq!(focused(&h), "orders");
    h.keys("l");
    assert_eq!(focused(&h), "order_items");
    h.keys("j");
    assert_eq!(focused(&h), "payments");
    let term = h.draw(120, 40);
    assert!(lit(&term, "├────N"), "the branch of the shared trunk");
    shot(&mut h, "focus_trunk");
}

/// `j` `k` walk a lane, `h` `l` cross to the nearest card of the next lane with cards, `g g`
/// `G` go to the ends of the lane, `Ctrl+D` `Ctrl+U` half a page.
#[test]
fn the_keys_walk_the_cards() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.draw(120, 40);
    h.keys("j");
    assert_eq!(focused(&h), "orders", "the middle lane has the start only");
    h.keys("h");
    assert_eq!(focused(&h), "users");
    h.key(KeyCode::Down);
    assert_eq!(focused(&h), "addresses");
    h.keys("j");
    assert_eq!(focused(&h), "promo.coupons");
    h.keys("j");
    assert_eq!(focused(&h), "promo.coupons", "the end of the lane");
    h.key(KeyCode::Up);
    assert_eq!(focused(&h), "addresses");
    h.keys("h");
    assert_eq!(focused(&h), "addresses", "no lane further left");
    h.keys("gg");
    assert_eq!(focused(&h), "users");
    h.keys("G");
    assert_eq!(focused(&h), "promo.coupons");
    h.key(KeyCode::Right);
    assert_eq!(focused(&h), "orders");
    h.keys("l");
    assert_eq!(focused(&h), "order_items");
    h.ctrl('d');
    assert_eq!(focused(&h), "shipments", "half a page down the lane");
    h.ctrl('u');
    assert_eq!(focused(&h), "order_items");
    h.key(KeyCode::Left);
    assert_eq!(focused(&h), "orders");
    assert!(h.sent().is_empty());
}

/// `Enter` starts from the focused table; a table the keys do not hold is said.
#[test]
fn enter_starts_from_the_focused_table() {
    let mut h = shop_open();
    h.keys("hG");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.orders");
    assert!(h.status(120, 40).contains("not a table among the keys read"));
    h.keys("gg");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.users");
    assert_eq!(focused(&h), "users", "the focus goes to the new start");
    h.key(KeyCode::Backspace);
    assert_eq!(start(&h), "shop.orders");
}

/// `c` cycles every column, keys only (the default) and table names, keeping the focus.
#[test]
fn c_cycles_the_columns_shown() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.keys("h");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Columns: keys only (c)") && screen.contains("… 3 more columns"), "{screen}");
    h.keys("c");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Columns: table names (c)") && !screen.contains("PK id"), "{screen}");
    assert_eq!(focused(&h), "users");
    h.keys("c");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Columns: every column (c)") && screen.contains("created_at"), "{screen}");
    assert!(!screen.contains("more columns"), "{screen}");
}

/// `t` opens the focused table's rows in a table tab, `D` its DDL in a DDL tab.
#[test]
fn t_and_d_open_the_focused_tables_rows_and_ddl() {
    let mut h = shop_open();
    h.keys("h");
    h.keys("t");
    assert!(h.app.tab().is_table());
    assert_eq!(h.app.tab().doc.table.as_ref().map(|t| t.label()).as_deref(), Some("shop.users"));
    assert!(h.sent().iter().any(|c| matches!(c, DbCommand::Execute { .. })), "its rows are read");
    h.command("relations shop.orders");
    assert_eq!(focused(&h), "users", "the tab kept its focus");
    h.keys("D");
    assert!(h.app.tab().is_ddl());
    let object = h.app.tab().doc.ddl.as_ref().map(|d| d.object.clone());
    assert_eq!(
        object,
        Some(datarig_core::driver::ddl::DdlObject::Relation { schema: "shop".into(), name: "users".into() })
    );
    h.command("relations shop.orders");
    h.keys("hG");
    let tabs = h.app.tabs.len();
    h.keys("t");
    assert_eq!(h.app.tabs.len(), tabs, "a table the keys do not hold opens nothing");
    assert!(h.status(120, 40).contains("not a table among the keys read"));
}

/// `y` copies the focused line's join condition, its names quoted for the engine; on the start
/// there is no line of its own.
#[test]
fn y_copies_the_join_condition() {
    let mut h = shop_open();
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("y");
    assert!(clip.last().is_none());
    assert!(h.status(120, 40).contains("no line of its own"));
    h.keys("h");
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("o.user_id = u.id"));
    assert!(h.status(120, 40).contains("Copied the join condition"));
    h.keys("ll");
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("o.order_id = o2.id"), "the same letter twice");
    h.keys("hhG");
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("o.coupon_code = c.code"), "a named target's columns");
    // A name that needs quotes is quoted.
    let mut c = Cat::new();
    c.table(1, "shop", "Users", &["User Id"]);
    c.table(2, "shop", "orders", &["id", "user"]);
    c.fk("o_u", 2, 2, 1, LinkState::Enforced);
    let mut h = open_with(c.done(), "shop.orders");
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("hy");
    assert_eq!(clip.last().as_deref(), Some("o.\"user\" = u.\"User Id\""));
}

/// `i` shows the focused line in full: its name, columns and whether each may be NULL, the
/// key it references, its state and counts; MySQL's links say rows written with checks off
/// are not checked again.
#[test]
fn i_shows_the_focused_line_in_full() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.keys("hj");
    h.keys("i");
    let screen = h.screen(120, 40);
    for want in [
        "Link orders_address_fk",
        "shop.orders references shop.addresses",
        "shipping_address_id (may be NULL) → id",
        "It references the primary key",
        "State: enforced",
        "each orders row has 0 or 1 addresses row; each addresses row has N orders rows",
    ] {
        assert!(screen.contains(want), "{want:?} in\n{screen}");
    }
    shot(&mut h, "details");
    h.key(KeyCode::Esc);
    assert!(h.overlay_kind().is_none());
    let mut c = shop();
    c.fk("payments_order_id_fk", T_PAYMENTS, 2, T_ORDERS, LinkState::Enforced);
    let mut k = c.done();
    if let Links::Read(links) = k.links().clone() {
        let links = links.into_iter().map(|l| Link { state: LinkState::CheckedOnWrite, ..l }).collect();
        k.set_links(Links::Read(links));
    }
    let mut h = open_with(k, "shop.orders");
    h.keys("hi");
    let screen = h.screen(120, 40);
    assert!(screen.contains("State: checked on write"), "{screen}");
    assert!(screen.contains("Rows written while foreign key checks were off are not checked again"), "{screen}");
}

/// `<` `>` and the wheel move the view, which then stays put until the focus moves.
#[test]
fn the_view_pans_with_keys_and_the_wheel() {
    let mut h = shop_open();
    h.draw(80, 24);
    let at = |h: &Harness| {
        let r = h.app.tab().doc.relations.as_ref().unwrap();
        (r.pan, r.scroll, r.detached)
    };
    let (pan, ..) = at(&h);
    assert!(pan > 0, "the starting card in view");
    // Further right first, so `<` has a whole step back.
    h.keys(">");
    h.draw(80, 24);
    let (pan, ..) = at(&h);
    assert!(pan >= 8, "{pan}");
    h.keys("<");
    h.draw(80, 24);
    assert_eq!(at(&h), (pan - 8, 0, true));
    h.keys(">>");
    h.draw(80, 24);
    assert_eq!(at(&h).0, pan + 8, "{:?}", at(&h));
    let results = h.app.layout.results;
    h.mouse(MouseEventKind::ScrollDown, results.x + 10, results.y + 5);
    h.draw(80, 24);
    assert_eq!(at(&h).1, 3, "the wheel scrolls");
    h.mouse_mod(MouseEventKind::ScrollUp, results.x + 10, results.y + 5, KeyModifiers::SHIFT);
    h.draw(80, 24);
    assert_eq!(at(&h).0, pan + 4, "Shift+wheel sideways");
    h.keys("l");
    h.draw(80, 24);
    assert!(!at(&h).2, "the focus moved: the view follows it again");
    assert_eq!(focused(&h), "order_items");
}

/// A click focuses a card and lights it, a double click starts there; a right click focuses
/// and opens the card's menu.
#[test]
fn the_mouse_focuses_and_starts() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.draw(120, 40);
    let (x, y) = card_at(&h, "payments");
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
    assert_eq!(focused(&h), "payments");
    assert!(lit(&h.draw(120, 40), "┏"));
    h.app.focus = Focus::Tree;
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    assert_eq!(h.app.focus, Focus::Results);
    assert_eq!(start(&h), "shop.payments", "a double click starts there");
    h.draw(120, 40);
    let (x, y) = card_at(&h, "orders");
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!(focused(&h), "orders");
    let labels = h.menu_labels();
    assert!(
        labels.starts_with(&["Start here".to_string(), "Open its rows".into(), "Show its DDL".into()]),
        "{labels:?}"
    );
}

/// `Space Space` and `Shift+F10` open the focused card's menu: start here, its rows, its DDL,
/// the join condition and the line's details, then the tab's; its items run on the card.
#[test]
fn the_action_menu_is_the_focused_cards() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.keys("h");
    h.draw(120, 40);
    h.key(KeyCode::Char(' '));
    h.key(KeyCode::Char(' '));
    let labels = h.menu_labels();
    let want = ["Start here", "Open its rows", "Show its DDL", "Copy the join condition", "Details of the line"];
    assert_eq!(labels[..5], want, "{labels:?}");
    assert!(labels.iter().any(|l| l == "Close tab"), "then the tab's: {labels:?}");
    assert!(h.screen(120, 40).contains(" users "), "named after the card");
    h.menu_pick("Start here");
    assert_eq!(start(&h), "shop.users");
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("l");
    h.key_mod(KeyCode::F(10), KeyModifiers::SHIFT);
    h.menu_pick("Copy the join condition");
    assert_eq!(clip.last().as_deref(), Some("o.user_id = u.id"));
}

/// `/` lists the tables and columns of the keys; typing filters, `Enter` starts at the hit;
/// `n` and `N` start at the next and previous table the search finds.
#[test]
fn search_starts_at_a_table_or_column() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.keys("n");
    assert_eq!(start(&h), "shop.orders");
    assert!(h.status(120, 40).contains("No search yet: / searches tables and columns"));
    let mut h = shop_open();
    hide_explorer(&mut h);
    h.keys("/");
    h.type_text("order_id");
    // A count beside the popup is whole or not drawn: never cut by the popup's margin.
    for (w, rows) in [(120, 40), (100, 30), (80, 24)] {
        let screen = h.screen(w, rows);
        assert!(no_cut_count(&screen), "a count cut by the popup at {w}x{rows}:\n{screen}");
    }
    shot(&mut h, "search");
    h.key(KeyCode::Enter);
    assert!(h.overlay_kind().is_none());
    assert_eq!(start(&h), "shop.order_items");
    h.keys("n");
    assert_eq!(start(&h), "shop.payments");
    h.keys("n");
    assert_eq!(start(&h), "shop.shipments");
    h.keys("n");
    assert_eq!(start(&h), "shop.order_items", "round again");
    h.keys("N");
    assert_eq!(start(&h), "shop.shipments");
    h.key(KeyCode::Backspace);
    assert_eq!(start(&h), "shop.order_items", "each hit is a start to go back to");
    h.keys("/");
    h.type_text("zzz");
    h.key(KeyCode::Enter);
    assert_eq!(start(&h), "shop.order_items", "no hit: nothing to start at");
    h.key(KeyCode::Esc);
    h.key(KeyCode::Esc);
    assert!(h.overlay_kind().is_none());
    assert!(h.sent().is_empty());
}

/// A self-reference is a loop on the right of the starting card.
#[test]
fn a_self_reference_is_a_loop() {
    let mut c = Cat::new();
    c.table(1, "hr", "employees", &["id", "manager_id", "name", "team_id"]).nullable(1, 2);
    c.table(2, "hr", "teams", &["id", "name"]);
    c.fk("employees_manager_fk", 1, 2, 1, LinkState::Enforced);
    c.fk("employees_team_fk", 1, 4, 2, LinkState::Enforced);
    let mut h = open_with(c.done(), "hr.employees");
    hide_explorer(&mut h);
    shot(&mut h, "self_reference");
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("e.manager_id = e2.id"), "the starting card's own line");
}

/// A starting table referenced by 150 tables: the right lane scrolls with the focus.
#[test]
fn a_hundred_and_fifty_referencing_tables_scroll() {
    let mut c = Cat::new();
    c.table(1, "app", "accounts", &["id", "name"]);
    for i in 0..150 {
        let id = 100 + i;
        c.table(id, "app", &format!("t{i:03}"), &["id", "account_id", "body"]);
        c.fk(&format!("t{i:03}_account_fk"), id, 2, 1, LinkState::Enforced);
    }
    let mut h = open_with(c.done(), "app.accounts");
    hide_explorer(&mut h);
    h.keys("lG");
    assert_eq!(focused(&h), "t149");
    h.draw(120, 40);
    assert!(h.app.tab().doc.relations.as_ref().unwrap().scroll > 600, "scrolled to the last card");
    shot(&mut h, "scrolled");
    h.keys("gg");
    assert_eq!(focused(&h), "t000");
}

/// A link the server does not check on every row is dashed and said in the legend; MySQL's
/// links say rows written with checks off are not checked again; a table the server names
/// only by its id is a dashed card that says it cannot be seen.
#[test]
fn stubs_and_notes() {
    let mut c = Cat::new();
    c.table(1, "shop", "users", &["id"]);
    c.table(2, "shop", "orders", &["id", "user_id", "store_id"]);
    c.table(3, "shop", "refunds", &["id", "order_id"]);
    c.fk("orders_user_fk", 2, 2, 1, LinkState::CheckedOnWrite);
    c.fk("orders_store_fk", 2, 3, 99, LinkState::CheckedOnWrite);
    c.fk("refunds_order_fk", 3, 2, 2, LinkState::NotValidated);
    let mut h = open_with(c.done(), "shop.orders");
    hide_explorer(&mut h);
    let screen = h.screen(120, 40);
    for want in
        ["╰ cannot see ", "┆       …", "unknown table", "┄┄", "╌╌╌", "notes: Links from tables", "(I reads them)"]
    {
        assert!(screen.contains(want), "{want:?} in\n{screen}");
    }
    h.keys("I");
    let screen = h.screen(120, 40);
    for want in [
        "A dashed line is a link the server does not check on every row",
        "Rows written while foreign key checks were off are not checked again",
        "Links from tables you cannot see are not known",
    ] {
        assert!(screen.contains(want), "{want:?} in\n{screen}");
    }
    h.key(KeyCode::Esc);
    assert!(h.overlay_kind().is_none());
    shot(&mut h, "stubs_and_notes");
}

/// Names in Chinese, Japanese or Korean are cut by display width; a wide character a card's
/// edge or the view's would cut is a blank.
#[test]
fn cjk_names() {
    let mut c = Cat::new();
    c.table(1, "商店", "用户", &["编号", "电子邮件地址非常长的列名称"]).sets(1, &[1], &[2]);
    c.table(2, "商店", "订单", &["编号", "用户编号", "金额"]);
    c.fk("订单_用户_fk", 2, 2, 1, LinkState::Enforced);
    let mut h = open_with(c.done(), "商店.订单");
    hide_explorer(&mut h);
    h.keys("h");
    shot(&mut h, "cjk");
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    h.keys("y");
    assert_eq!(clip.last().as_deref(), Some("t.\"用户编号\" = t2.\"编号\""));
}

/// The header keeps whole parts, the start first, then the density, when the keys were read and
/// the search key; a narrow screen leaves out the last ones, never half a word.
#[test]
fn the_header_keeps_whole_parts() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    let line = |h: &mut Harness, w: u16| h.screen(w, 30).lines().nth(2).unwrap_or_default().to_string();
    let full = "Start: shop.orders    Columns: keys only (c)    Read: 14:03 (r)    Search: /";
    assert!(line(&mut h, 120).contains(&format!("│ {full} ")));
    let at_80 = line(&mut h, 80);
    assert!(at_80.contains(&format!("│ {full} │")), "{at_80}");
    // With the explorer shown, the panel is narrower still.
    hide_explorer(&mut h);
    let narrow = line(&mut h, 80);
    assert!(narrow.contains("│ Start: shop.orders    Columns: keys only (c)    "), "{narrow}");
    assert!(!narrow.contains("Read") && !narrow.contains("Search"), "{narrow}");
}

/// A layout as wide as the view shows whole, with nothing to pan; one column more and the
/// cards give up their types first; narrower, the lanes share the view; narrower than their
/// floors, the view pans, a mark on the panel's border on the side there is more.
#[test]
fn the_view_fits_the_panel_exactly_or_pans_with_marks() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    let width = h.app.relations_boxes().unwrap().layout.width as u16;
    // The panel's borders and the blank column on each side of the view.
    let fits = width + 4;
    let screen = h.screen(fits, 40);
    assert!(!screen.contains('‹') && !screen.contains('›'), "{screen}");
    assert!(screen.contains("╮ │"), "order_items' right border whole:\n{screen}");
    assert!(screen.contains("bigint"), "the types shown:\n{screen}");
    let pan = |h: &Harness| h.app.tab().doc.relations.as_ref().unwrap().pan;
    h.keys(">");
    h.draw(fits, 40);
    assert_eq!(pan(&h), 0, "nothing to pan to");
    let screen = h.screen(fits - 1, 40);
    assert!(!screen.contains("bigint") && !screen.contains('›'), "the types go before the view pans:\n{screen}");
    assert!(screen.contains("shipping_address_id ?"), "the ? after the name:\n{screen}");
    let narrow = h.app.relations_boxes_fit(Fit::Short, None).unwrap().layout.width;
    let screen = h.screen(narrow as u16 + 3, 40);
    assert!(screen.contains("+3") && !screen.contains('›'), "the lanes share the view:\n{screen}");
    let floors = h.app.relations_boxes_fit(Fit::Short, Some(0)).unwrap().layout.width;
    assert!(floors < narrow, "{floors} {narrow}");
    let screen = h.screen(floors as u16 + 3, 40);
    assert!(screen.contains("+3") && screen.contains("›") && !screen.contains('‹'), "{screen}");
    h.keys(">");
    let screen = h.screen(floors as u16 + 3, 40);
    assert_eq!(pan(&h), 1);
    assert!(screen.contains('‹') && !screen.contains('›'), "{screen}");
    h.keys("l");
    h.draw(fits, 40);
    assert_eq!(pan(&h), 0, "back to a width that fits: not panned");
}

/// No count on `screen` is cut: a cut `0..1` leaves `0.`, `0..`, `..1` or `.1`, none of them
/// next to a letter, so once the whole counts are taken out, a dot is only ever next to a letter
/// (`promo.coupons`, or `.coupons` at the view's edge).
fn no_cut_count(screen: &str) -> bool {
    screen.lines().all(|line| {
        let rest: Vec<char> = line.replace("0..1", "").chars().collect();
        let letter = |j: Option<usize>| j.and_then(|j| rest.get(j)).is_some_and(|c| c.is_alphabetic());
        rest.iter()
            .enumerate()
            .filter(|(_, c)| **c == '.')
            .all(|(i, _)| letter(i.checked_sub(1)) || letter(Some(i + 1)))
    })
}

/// A pan never shows part of a count: `0..1` cut by the view's edge would read as `1`. At each
/// offset, every count on screen is whole, and the view's edge never shows one cut.
#[test]
fn a_pan_never_cuts_a_count() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    let full = h.app.relations_boxes_fit(Fit::Short, None).unwrap().layout.width;
    for w in [80, 88, 97, 105, 112] {
        h.keys(&"<".repeat(20));
        h.draw(w, 40);
        let (mut seen_whole, mut steps) = (0, 0);
        loop {
            let screen = h.screen(w, 40);
            assert!(no_cut_count(&screen), "a cut count at width {w}:\n{screen}");
            seen_whole += screen.matches("0..1").count();
            let before = h.app.tab().doc.relations.as_ref().unwrap().pan;
            h.keys(">");
            h.draw(w, 40);
            steps += 1;
            if h.app.tab().doc.relations.as_ref().unwrap().pan == before || steps > full {
                break;
            }
        }
        assert!(seen_whole > 0, "0..1 seen whole at width {w}");
    }
}

/// A table with no links is its card alone, in the middle, with its columns; the focus line says
/// it has none. A view says it has no keys.
#[test]
fn a_table_with_no_links_is_its_card_alone() {
    let mut c = shop();
    c.table(30, "analytics", "events", &["id", "kind", "payload", "at"]).nullable(30, 3);
    let mut h = open_with(c.done(), "analytics.events");
    hide_explorer(&mut h);
    let b = h.app.relations_boxes().expect("the card alone");
    assert_eq!((b.layout.cards.len(), b.layout.routes.len()), (1, 0));
    assert_eq!(b.focus_line, "No table references it, and it references none");
    let screen = h.screen(120, 40);
    assert!(
        screen.contains("╔ events ") && screen.contains("payload") && screen.contains("╚ every column"),
        "{screen}"
    );
    shot(&mut h, "no_links");
    assert!(h.sent().is_empty(), "drawing sends nothing");
}

/// Two tables reference one key on one trunk, one through a `NOT NULL` column and one through
/// a column that may be NULL. With the start focused both lines are lit: the trunk shows the
/// most general count of the two (`0..1`), which holds for each; focus on one of them shows its
/// own.
#[test]
fn a_lit_trunk_shows_the_most_general_count() {
    let mut c = Cat::new();
    c.table(1, "s", "teams", &["id", "name"]);
    c.table(2, "s", "members", &["id", "team_id"]);
    c.table(3, "s", "visitors", &["id", "team_id"]).nullable(3, 2);
    c.fk("members_team_fk", 2, 2, 1, LinkState::Enforced);
    c.fk("visitors_team_fk", 3, 2, 1, LinkState::Enforced);
    let mut h = open_with(c.done(), "s.teams");
    hide_explorer(&mut h);
    let b = h.app.relations_boxes().expect("cards and lines");
    assert_eq!(b.layout.routes.len(), 2);
    assert_eq!(b.layout.routes[0].trunk, b.layout.routes[1].trunk, "one trunk");
    assert_eq!(b.lit.routes.len(), 2, "the start lights both");
    let labels: Vec<&str> = b.start_ends.iter().map(|e| e.label()).collect();
    assert_eq!(labels, ["0..1", "0..1"]);
    h.keys("l");
    assert_eq!(focused(&h), "members");
    let b = h.app.relations_boxes().expect("cards and lines");
    let labels: Vec<&str> = b.start_ends.iter().map(|e| e.label()).collect();
    assert_eq!(labels, ["1", "1"], "the focused line's own count");
}

/// A table whose one relation is a reference to itself keeps its card in every density (in
/// table names the loop has no rows to run between and is a stub), and `c` cycles back to keys
/// only.
#[test]
fn c_cycles_a_table_that_only_references_itself() {
    let mut c = Cat::new();
    c.table(1, "hr", "employees", &["id", "manager_id", "name"]).nullable(1, 2);
    c.fk("employees_manager_fk", 1, 2, 1, LinkState::Enforced);
    let mut h = open_with(c.done(), "hr.employees");
    hide_explorer(&mut h);
    let density = |h: &Harness| h.app.tab().doc.relations.as_ref().unwrap().density;
    for want in [Density::Names, Density::All, Density::Keys] {
        h.keys("c");
        assert_eq!(density(&h), want);
        let b = h.app.relations_boxes().unwrap_or_else(|| panic!("the card in {want:?}"));
        assert_eq!(b.layout.cards.len(), 1);
        let screen = h.screen(120, 40);
        let card = if want == Density::Names { "║ employees ║" } else { "╔ employees " };
        assert!(screen.contains(card), "{want:?}: {screen}");
        // Table names: no rows to loop between, the focus line says the link; else a loop.
        let link = match want {
            Density::Names => "employees: the starting table · its 1 link lit",
            _ => "employees.manager_id → employees.id",
        };
        assert!(screen.contains(link), "{want:?}: {screen}");
    }
}

/// The ledger example: `fin.ledger_entry` references a batch, a counterparty and a currency,
/// whose own foreign keys reach tables the view does not draw (some may be NULL); four tables
/// whose names share a long start reference it. With the types of its tables.
fn ledger() -> (KeyCatalog, Catalog) {
    let mut c = Cat::new();
    let s = "fin";
    let entry = ["id", "ledger_batch_id", "counterparty_profile_id", "currency_code", "posted_at", "amount"];
    c.table(30_001, s, "ledger_entry", &entry);
    let batch = ["id", "settlement_window_id", "approval_policy_version_id", "created_by_member_id", "opened_at"];
    c.table(30_002, s, "ledger_batch", &batch).nullable(30_002, 3).nullable(30_002, 4);
    let profile = [
        "id",
        "organisation_registration_id",
        "billing_contact_person_id",
        "default_payout_instruction_id",
        "legal_name",
    ];
    c.table(30_003, s, "counterparty_profile", &profile).nullable(30_003, 3).nullable(30_003, 4);
    c.table(30_004, s, "currency", &["code", "name"]);
    let far = [
        "settlement_window",
        "approval_policy_version",
        "organisation_member",
        "organisation_registration",
        "contact_person_directory",
        "payout_instruction_template",
    ];
    for (i, name) in far.iter().enumerate() {
        c.table(30_101 + i as u32, s, name, &["id"]);
    }
    let int8 = "bigint";
    let relation = |name: &str, columns: &[(&str, &str)]| Relation {
        schema: s.into(),
        name: name.into(),
        is_view: false,
        columns: columns.iter().map(|(c, t)| ColumnInfo::new(*c, *t)).collect(),
    };
    let stamp = "timestamp with time zone";
    let mut relations = vec![
        relation(
            "ledger_entry",
            &[
                ("id", int8),
                ("ledger_batch_id", int8),
                ("counterparty_profile_id", int8),
                ("currency_code", "character(3)"),
                ("posted_at", stamp),
                ("amount", "numeric(18,2)"),
            ],
        ),
        relation("ledger_batch", &batch.map(|c| (c, if c == "opened_at" { stamp } else { int8 }))),
        relation("counterparty_profile", &profile.map(|c| (c, if c == "legal_name" { "text" } else { int8 }))),
    ];
    for (i, tail) in ["review_comment", "review_decision", "review_attachment", "approval_step"].iter().enumerate() {
        let id = 30_010 + i as u32;
        let name = format!("ledger_entry_adjustment_request_{tail}");
        c.table(id, s, &name, &["id", "ledger_entry_id", "reviewer_member_id", "body"]).nullable(id, 3);
        c.fk(&format!("{tail}_entry_fk"), id, 2, 30_001, LinkState::Enforced);
        c.fk(&format!("{tail}_reviewer_fk"), id, 3, 30_103, LinkState::Enforced);
        let columns = [("id", int8), ("ledger_entry_id", int8), ("reviewer_member_id", int8), ("body", "text")];
        relations.push(relation(&name, &columns));
    }
    c.fk("entry_batch_fk", 30_001, 2, 30_002, LinkState::Enforced);
    c.fk("entry_counterparty_fk", 30_001, 3, 30_003, LinkState::Enforced);
    c.fk("entry_currency_fk", 30_001, 4, 30_004, LinkState::Enforced);
    c.fk("batch_window_fk", 30_002, 2, 30_101, LinkState::Enforced);
    c.fk("batch_policy_fk", 30_002, 3, 30_102, LinkState::Enforced);
    c.fk("batch_member_fk", 30_002, 4, 30_103, LinkState::Enforced);
    c.fk("counterparty_registration_fk", 30_003, 2, 30_104, LinkState::Enforced);
    c.fk("counterparty_contact_fk", 30_003, 3, 30_105, LinkState::Enforced);
    c.fk("counterparty_payout_fk", 30_003, 4, 30_106, LinkState::Enforced);
    (c.done(), Catalog { schemas: vec![s.into()], relations })
}

fn ledger_open() -> Harness {
    let (k, types) = ledger();
    open_typed(k, Some(types), "fin.ledger_entry")
}

/// Lanes too wide for the view share it before it pans; names are cut in the middle, so the
/// four tables whose names share a long start read apart.
#[test]
fn lanes_share_a_narrow_view() {
    let mut h = ledger_open();
    let screen = buffer_text(h.draw(120, 40).backend().buffer());
    for end in ["_comment", "decision", "tachment", "val_step"] {
        assert!(screen.contains(end), "{end}:\n{screen}");
    }
    assert!(!screen.contains('›'), "the explorer open, the view does not pan:\n{screen}");
    shot(&mut h, "ledger_explorer");
    hide_explorer(&mut h);
    shot(&mut h, "ledger");
}

/// The focused card keeps its width and place, and names the tables its foreign keys
/// reference, cut in the middle; the cards around it say `→` alone where the row is short.
#[test]
fn focus_keeps_the_layout_and_names_the_references() {
    let mut h = ledger_open();
    // The view with the explorer open: 86 columns.
    let drawn = |h: &Harness| {
        let mut last = None;
        for fit in Fit::ALL {
            let b = h.app.relations_boxes_fit(fit, Some(86)).expect("cards and lines");
            let fits = b.layout.width <= 86;
            last = Some(b);
            if fits {
                break;
            }
        }
        last.expect("cards and lines")
    };
    let place = |h: &Harness| drawn(h).layout.cards.iter().map(|c| (c.x, c.y, c.w, c.h)).collect::<Vec<_>>();
    let before = place(&h);
    h.draw(120, 40);
    h.keys("h");
    assert_eq!(focused(&h), "ledger_batch");
    assert_eq!(place(&h), before, "the focus moves nothing");
    let b = drawn(&h);
    let note = |card: usize, row: usize| b.layout.cards[card].rows[row].note.clone().unwrap_or_default();
    let batch = note(b.focus, 1);
    assert!(batch.starts_with("→ se") && batch.contains('…') && batch.ends_with('w'), "{batch}");
    let profile = b.layout.lanes[0][1];
    assert_eq!(note(profile, 1), "→", "not focused: the name keeps the room");
    let screen = buffer_text(h.draw(120, 40).backend().buffer());
    assert!(screen.contains(&batch), "{batch}:\n{screen}");
}

/// A wide view keeps the table a neighbour's foreign key references in full.
#[test]
fn a_wide_view_keeps_the_references_of_neighbours() {
    let mut h = shop_open();
    hide_explorer(&mut h);
    let screen = buffer_text(h.draw(120, 40).backend().buffer());
    assert!(screen.contains("product_id → products"), "{screen}");
}

/// The shop example with `[ui] animations = "on"`, the explorer hidden, not drawn yet.
pub(crate) fn flowing() -> Harness {
    let mut h = shop_open();
    h.app.prefs.animations = Animations::On;
    hide_explorer(&mut h);
    h
}

/// [`flowing`] on a terminal of 256 colours, where the lit lines take the dash (on 24-bit
/// colours a soft wave, see `flows_relations_shimmer`).
pub(crate) fn dashing() -> Harness {
    let mut h = flowing();
    h.app.theme_name = "dark".into();
    h.app.set_color_depth(ColorDepth::Indexed256);
    h
}

/// `text`'s cells as the lines draw them: `#` lit, `.` an unlit line, `?` anything else.
pub(crate) fn dash(term: &Terminal<TestBackend>, text: &str) -> String {
    let th = theme::cur();
    let cell = |c: &ratatui::buffer::Cell| match c.fg {
        fg if fg == th.relations => '#',
        fg if fg == th.fg_muted => '.',
        _ => '?',
    };
    cells_of(term, text).iter().map(cell).collect()
}

/// The symbols of the whole screen, row by row.
pub(crate) fn glyphs(term: &Terminal<TestBackend>) -> Vec<String> {
    let buf = term.backend().buffer();
    (0..buf.area.height).map(|y| row_text(buf, y)).collect()
}

/// With `[ui] animations` on, on 256 colours, a dash moves along the lit lines one cell a frame,
/// the way the key points: from the starting card out to the tables it references (left), and from the
/// tables that reference it in to the starting card (right). Three cells of four are lit, the
/// fourth drawn as an unlit line; the glyphs stay as they are. A new focus starts the dash over.
#[test]
fn a_dash_moves_along_the_lit_lines() {
    let mut h = dashing();
    let term = h.draw(120, 40);
    // `users`: `├─1─────┐` then `└─N─╢`, from the far end to the start. The cells counted from
    // the start: `─` 0, `N` 1, `─` 2, `└` 3, `┐` 4, `─────` 5 to 9 (right to left).
    assert_eq!(dash(&term, "─────┐"), "##.###", "the first frame: the cell 7 from the start dark");
    assert_eq!(dash(&term, "└─"), ".#");
    // `payments`: the shared trunk leaves the start on the `id` row (`╟─1─┬`, `┬` 3), goes down
    // to `├` (11), then `────` (12 to 15) to the card.
    assert_eq!(dash(&term, "├────"), ".###.", "the cells 11 and 15 from the start dark");
    h.advance(STEP);
    let next = h.draw(120, 40);
    assert_eq!(dash(&next, "─────┐"), "#.###.", "a cell further out: 8 and 4");
    assert_eq!(dash(&next, "└─"), "##");
    assert_eq!(dash(&next, "├────"), "###.#", "a cell further in: 14");
    assert_eq!(glyphs(&next), glyphs(&term), "the glyphs stay");
    h.advance(STEP);
    assert_eq!(dash(&h.draw(120, 40), "├────"), "##.##", "every frame a cell on: 13");
    h.advance(STEP);
    assert_eq!(dash(&h.draw(120, 40), "├────"), "#.###", "12");
    h.advance(STEP);
    assert_eq!(dash(&h.draw(120, 40), "├────"), ".###.", "four frames make a round");
    h.advance(STEP * 2);
    // A new focus lights another line: its dash starts over; the others are unlit, whole.
    h.keys("h");
    assert_eq!(focused(&h), "users");
    let term = h.draw(120, 40);
    assert_eq!(dash(&term, "─────┐"), "##.###", "the first frame again");
    assert_eq!(dash(&term, "├────"), ".....", "an unlit line has no dash");
    assert_eq!(dash(&term, "┌───"), "....", "nor has an unlit one on the same side");
    h.advance(STEP);
    let next = h.draw(120, 40);
    assert_eq!(dash(&next, "├────"), ".....");
    assert_eq!(dash(&next, "─────┐"), "#.###.");
}

/// With `[ui] animations` off the lit lines are lit whole and the screen is the same as with
/// them on: only the colours of a few cells move.
#[test]
fn without_animations_the_lit_lines_stay_whole() {
    let mut h = flowing();
    let on = h.draw(120, 40);
    h.app.prefs.animations = Animations::Off;
    let off = h.draw(120, 40);
    assert_eq!(glyphs(&off), glyphs(&on));
    assert_eq!(dash(&off, "─────┐"), "######");
    assert_eq!(dash(&off, "└─"), "##");
    assert_eq!(dash(&off, "├────"), "#####");
    h.advance(STEP);
    assert_eq!(dash(&h.draw(120, 40), "─────┐"), "######", "nothing moves");
}

/// No timer runs for the dash: `needs_tick` is false and `next_tick` has no deadline.
pub(crate) fn still(h: &Harness, why: &str) {
    let now = h.clock.now();
    assert_eq!(h.app.animation_due(now), None, "{why}");
    assert!(!h.app.needs_tick(), "{why}");
    assert_eq!(h.app.next_tick(now), None, "{why}");
}

/// The dash's timer runs only while its lines are seen and used: the setting on, the Relations
/// tab active with the focus in it, no dialog over it, the explorer not zoomed over it, a lit
/// line drawn, and a key or the mouse used in the last minute. Otherwise the frame holds and
/// nothing wakes; a key or the mouse starts it again.
#[test]
fn the_dash_wakes_only_while_its_lines_are_seen() {
    let mut h = flowing();
    h.draw(120, 40);
    let now = h.clock.now();
    assert_eq!(h.app.animation_due(now), Some(now + shimmer::STEP), "the names' sweep, twice as often");
    assert!(h.app.needs_tick());
    assert_eq!(h.app.next_tick(now), Some(now + shimmer::STEP), "the next frame");
    assert_eq!(h.app.next_tick(now + STEP / 2), Some(now + STEP), "the lines' next frame, half way");

    let mut off = flowing();
    off.app.prefs.animations = Animations::Off;
    off.draw(120, 40);
    still(&off, "the setting off");

    let mut other = flowing();
    other.draw(120, 40);
    other.keys("gt");
    assert!(!other.app.tab().is_relations());
    other.draw(120, 40);
    still(&other, "another tab");

    let mut modal = flowing();
    modal.draw(120, 40);
    modal.key(KeyCode::Char(':'));
    assert!(modal.app.overlays.modal());
    modal.draw(120, 40);
    still(&modal, "a dialog over it");

    let mut explorer = flowing();
    explorer.draw(120, 40);
    explorer.app.focus = Focus::Tree;
    explorer.draw(120, 40);
    still(&explorer, "the focus in the explorer");

    let mut zoomed = shop_open();
    zoomed.app.prefs.animations = Animations::On;
    zoomed.draw(120, 40);
    zoomed.app.tab_mut().pane.zoom = Some(Focus::Tree);
    zoomed.draw(120, 40);
    still(&zoomed, "the explorer zoomed");

    let mut c = shop();
    c.table(20_010, "shop", "settings", &["id", "value"]);
    let mut alone = open_with(c.done(), "shop.settings");
    alone.app.prefs.animations = Animations::On;
    hide_explorer(&mut alone);
    alone.draw(120, 40);
    assert!(alone.app.relations_boxes().is_some(), "its card alone");
    still(&alone, "no lit line");

    let mut idle = flowing();
    idle.draw(120, 40);
    idle.advance(IDLE - STEP);
    idle.draw(120, 40);
    assert!(idle.app.animation_due(idle.clock.now()).is_some(), "used a while ago");
    idle.advance(STEP);
    idle.draw(120, 40);
    assert!(idle.app.animation_due(idle.clock.now()).is_some(), "the sweep under way ends first");
    idle.advance(shimmer::STEP * shimmer::SWEEP as u32);
    idle.draw(120, 40);
    still(&idle, "a minute without a key");
    idle.mouse(MouseEventKind::Moved, 1, 1);
    idle.draw(120, 40);
    let now = idle.clock.now();
    assert!(idle.app.animation_due(now).is_some_and(|d| d > now && d <= now + STEP), "the mouse woke it");
    assert!(idle.app.needs_tick());
}

/// `[ui] animations = "auto"` (the default) moves the dash unless the session is remote (each
/// frame would cross the network).
#[test]
fn auto_animations_stay_off_in_a_remote_session() {
    let mut h = shop_open();
    h.app.theme_name = "dark".into();
    h.app.set_color_depth(ColorDepth::Indexed256);
    assert_eq!(h.app.prefs.animations, Animations::Auto);
    h.app.set_env_lookup(Arc::new(|k: &str| (k == "SSH_CONNECTION").then(|| "10.0.0.2 50000 10.0.0.1 22".into())));
    hide_explorer(&mut h);
    let term = h.draw(120, 40);
    assert_eq!(dash(&term, "─────┐"), "######", "lit whole");
    still(&h, "a remote session");
    h.app.set_env_lookup(Arc::new(|_: &str| None));
    let term = h.draw(120, 40);
    assert_eq!(dash(&term, "─────┐"), "##.###", "a local one moves it");
    let now = h.clock.now();
    assert!(h.app.animation_due(now).is_some());
}

/// A frame drawn with nothing changed (the dash's next one) lays the view out no more; a new
/// focus or another width does.
#[test]
fn a_frame_with_nothing_changed_lays_nothing_out() {
    let mut h = flowing();
    take_layout_builds();
    h.draw(120, 40);
    assert!(take_layout_builds() > 0, "the first frame lays it out");
    h.advance(STEP);
    h.draw(120, 40);
    h.advance(STEP);
    h.draw(120, 40);
    assert_eq!(take_layout_builds(), 0, "the same view");
    h.keys("h");
    h.draw(120, 40);
    assert!(take_layout_builds() > 0, "another focus");
    h.draw(120, 40);
    assert_eq!(take_layout_builds(), 0);
    h.draw(100, 30);
    assert!(take_layout_builds() > 0, "another width");
}

/// A new read of the completion catalogue that changes a column's type shows the new type at
/// the next frame (the view laid out for the old one is not used again).
#[test]
fn a_new_catalogue_shows_its_types_at_the_next_frame() {
    let mut h = flowing();
    let screen = buffer_text(h.draw(120, 40).backend().buffer());
    assert!(screen.contains("PK id        bigint") && !screen.contains("uuid"), "{screen}");
    let mut types = shop_types();
    let users = types.relations.iter_mut().find(|r| r.name == "users").unwrap();
    users.columns[0] = ColumnInfo::new("id", "uuid");
    h.db(DbEvent::Catalog(Ok(types)));
    let screen = buffer_text(h.draw(120, 40).backend().buffer());
    assert!(screen.contains("PK id          uuid"), "{screen}");
}

/// A minute without input stops the dash on the frame it was at then: later frames (drawn for
/// anything else) show that one, not where it would have moved to.
#[test]
fn an_idle_dash_holds_its_last_frame() {
    let mut h = dashing();
    h.draw(120, 40);
    // At the cut-off the dash is at frame 480, a whole number of rounds: the first frame's
    // pattern.
    let held = |h: &mut Harness| {
        let term = h.draw(120, 40);
        (dash(&term, "─────┐"), dash(&term, "├────"))
    };
    let first = ("##.###".to_string(), ".###.".to_string());
    h.advance(IDLE + Duration::from_secs(1));
    assert_eq!(held(&mut h), first);
    h.advance(STEP);
    assert_eq!(held(&mut h), first, "a frame later it would have moved");
    h.advance(Duration::from_secs(4) - STEP);
    assert_eq!(held(&mut h), first);
}

/// The view seen but not in use (the focus in the explorer) draws its lit lines whole.
#[test]
fn lit_lines_are_whole_while_the_focus_is_elsewhere() {
    let mut h = dashing();
    assert_eq!(dash(&h.draw(120, 40), "─────┐"), "##.###");
    h.app.focus = Focus::Tree;
    h.advance(STEP);
    let term = h.draw(120, 40);
    assert_eq!(dash(&term, "─────┐"), "######");
    assert_eq!(dash(&term, "├────"), "#####");
}

/// A screen too small to draw the view wakes nothing for the dash.
#[test]
fn a_screen_too_small_wakes_nothing() {
    let mut h = flowing();
    h.draw(120, 40);
    assert!(h.app.needs_tick());
    let screen = buffer_text(h.draw(20, 5).backend().buffer());
    assert!(!screen.contains("orders"), "{screen}");
    still(&h, "the screen too small");
    h.draw(120, 40);
    assert!(h.app.needs_tick(), "big enough again");
}

/// Input after the dash stopped for want of it moves it on from the frame it held.
#[test]
fn input_after_idle_moves_the_dash_on_from_the_frame_it_held() {
    let mut h = dashing();
    h.draw(120, 40);
    let frame = |h: &mut Harness| {
        let term = h.draw(120, 40);
        (dash(&term, "─────┐"), dash(&term, "├────"))
    };
    h.advance(IDLE + Duration::from_millis(1300));
    let held = frame(&mut h);
    assert_eq!(held, ("##.###".to_string(), ".###.".to_string()), "frame 480");
    h.mouse(MouseEventKind::Moved, 1, 1);
    assert_eq!(frame(&mut h), held, "the frame it held");
    let now = h.clock.now();
    // The sweep held at the start of one (frame 960) goes on from there: its next frame first.
    assert_eq!(h.app.animation_due(now), Some(now + shimmer::STEP), "the next one a whole frame on");
    h.advance(STEP);
    assert_eq!(frame(&mut h), ("#.###.".to_string(), "###.#".to_string()), "then one on");
}

/// The cards and lines as the view last drew them: the first fit as narrow as the view, else
/// the last one tried.
fn drawn(h: &Harness) -> Boxes {
    let w = h.app.layout.results.width.saturating_sub(4) as usize;
    let mut last = None;
    for fit in Fit::ALL {
        let Some(b) = h.app.relations_boxes_fit(fit, Some(w)) else { break };
        let fits = b.layout.width <= w;
        last = Some(b);
        if fits {
            break;
        }
    }
    last.expect("cards and lines")
}

/// The route to the card titled `title`.
fn route_to(b: &Boxes, title: &str) -> usize {
    let card = b.layout.cards.iter().position(|c| c.title == title).unwrap_or_else(|| panic!("no card {title}"));
    b.layout.routes.iter().position(|r| r.card == card).unwrap_or_else(|| panic!("no line to {title}"))
}

/// The routes the view lights now.
fn lit_routes(h: &Harness) -> Vec<usize> {
    let mut lit = drawn(h).lit.routes;
    lit.sort_unstable();
    lit
}

/// The routes focus on the card titled `title` lights.
fn lit_by(h: &Harness, title: &str) -> Vec<usize> {
    let b = drawn(h);
    let card = b.layout.cards.iter().position(|c| c.title == title).unwrap_or_else(|| panic!("no card {title}"));
    let mut lit = b.layout.lit(card).routes;
    lit.sort_unstable();
    lit
}

/// Where layout cell `at` of `b` is on screen, from a card drawn whole.
fn on_screen(h: &Harness, b: &Boxes, at: (usize, usize)) -> (u16, u16) {
    let r = h.app.tab().doc.relations.as_ref().expect("a Relations tab");
    let whole = |(rect, i): &&(ratatui::layout::Rect, usize)| {
        let c = &b.layout.cards[*i];
        rect.width as usize == c.w && rect.height as usize == c.h
    };
    let (rect, i) = r.hits.iter().find(whole).expect("a card drawn whole");
    let c = &b.layout.cards[*i];
    let x = rect.x as isize + at.0 as isize - c.x as isize;
    let y = rect.y as isize + at.1 as isize - c.y as isize;
    (x as u16, y as u16)
}

/// The layout cells route `r`'s line goes through, from the starting card's side.
fn route_cells(r: &datarig_tui::app::relations::layout::Route) -> Vec<(usize, usize)> {
    let [p0, p1, p2, p3] = r.points;
    let span = |a: usize, z: usize| -> Vec<usize> { if a <= z { (a..=z).collect() } else { (z..=a).rev().collect() } };
    let mut cells: Vec<(usize, usize)> = span(p0.0, p1.0).into_iter().map(|x| (x, p0.1)).collect();
    cells.extend(span(p1.1, p2.1).into_iter().map(|y| (p1.0, y)));
    cells.extend(span(p2.0, p3.0).into_iter().map(|x| (x, p2.1)));
    cells
}

/// A screen cell of the view drawn as a line that exactly the lines to the cards titled
/// `titles` go through, the one nearest the starting card.
fn line_cell(h: &Harness, term: &Terminal<TestBackend>, titles: &[&str]) -> (u16, u16) {
    let b = drawn(h);
    let l = &b.layout;
    let mut want: Vec<usize> = titles.iter().map(|t| route_to(&b, t)).collect();
    want.sort_unstable();
    let buf = term.backend().buffer();
    let view = h.app.layout.results;
    for at in route_cells(&l.routes[want[0]]) {
        let through: Vec<usize> = (0..l.routes.len()).filter(|&i| route_cells(&l.routes[i]).contains(&at)).collect();
        if through != want {
            continue;
        }
        let (x, y) = on_screen(h, &b, at);
        let inside = x >= view.x + 2 && x + 2 < view.x + view.width && y >= view.y + 3 && y + 1 < view.y + view.height;
        if inside && "─│┄┆└┘┌┐┬┴├┤┼".contains(buf[(x, y)].symbol()) {
            return (x, y);
        }
    }
    panic!("no line cell of {titles:?} alone on screen");
}

/// The screen cell of the first character of the count drawn at one end of the line to the
/// card titled `title`: at that card (`far`), or at the starting card.
fn count_cell(h: &Harness, term: &Terminal<TestBackend>, title: &str, far: bool) -> (u16, u16) {
    let b = drawn(h);
    let i = route_to(&b, title);
    let r = &b.layout.routes[i];
    let [p0, .., p3] = r.points;
    let looped = r.card == START;
    let (label, at) = if far {
        let label = r.far_end.label();
        let x = match (r.lane, looped) {
            (Lane::Right, false) => p3.0 - label.len(),
            _ => p3.0 + 1,
        };
        (label, (x, p3.1))
    } else {
        let label = b.start_ends[i].label();
        let x = match r.lane {
            Lane::Left => p0.0 - label.len(),
            _ => p0.0 + 1,
        };
        (label, (x, p0.1))
    };
    let (x, y) = on_screen(h, &b, at);
    let first = &label[..1];
    assert_eq!(term.backend().buffer()[(x, y)].symbol(), first, "the count {label} of the line to {title}");
    (x, y)
}

/// A cell of the view's blank line under the header: no card, no line.
fn empty_cell(h: &Harness) -> (u16, u16) {
    let r = h.app.layout.results;
    (r.x + 2, r.y + 2)
}

/// Move the pointer to (x, y); `true` when the move needs a frame.
pub(crate) fn hover(h: &mut Harness, (x, y): (u16, u16)) -> bool {
    h.mouse(MouseEventKind::Moved, x, y);
    !h.app.take_idle_event()
}

/// The shop example with the lit lines drawn whole, the explorer hidden, drawn at 120x40.
fn hovering() -> (Harness, Terminal<TestBackend>) {
    let mut h = shop_open();
    h.app.prefs.animations = Animations::Off;
    hide_explorer(&mut h);
    let term = h.draw(120, 40);
    (h, term)
}

/// The pointer over a card lights that card's relations, as focus on it would, without moving
/// the focus, the start or the view; its border is the heavy one and the foot line keeps the
/// focused relation. Off the cards and lines the focused card's relations are back.
#[test]
fn pointer_over_a_card_previews_its_relations() {
    let (mut h, _) = hovering();
    let all = lit_routes(&h);
    let r = h.app.tab().doc.relations.as_ref().unwrap();
    let before = (r.pan, r.scroll, r.detached, r.focus, start(&h));
    let foot = drawn(&h).focus_line;
    let users = card_at(&h, "users");
    assert!(hover(&mut h, users), "a new target: a frame");
    let term = h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"), "the line to users alone");
    assert!(lit(&term, "user_id"), "the start's row of the line");
    assert!(!lit(&term, "shipping_address_id"), "another line's row");
    let b = drawn(&h);
    let users = b.layout.cards.iter().position(|c| c.title == "users").unwrap();
    let (rect, _) = h.app.tab().doc.relations.as_ref().unwrap().hits.iter().find(|x| x.1 == users).copied().unwrap();
    let corner = &term.backend().buffer()[(rect.x, rect.y)];
    assert_eq!((corner.symbol(), corner.fg), ("┏", theme::cur().relations), "its border heavy and lit");
    assert_eq!(focused(&h), "orders", "the focus stays");
    assert_eq!(b.focus_line, foot, "the foot line keeps the focused relation");
    let r = h.app.tab().doc.relations.as_ref().unwrap();
    assert_eq!((r.pan, r.scroll, r.detached, r.focus, start(&h)), before);
    let empty = empty_cell(&h);
    assert!(hover(&mut h, empty), "off it: a frame");
    let term = h.draw(120, 40);
    assert_eq!(lit_routes(&h), all, "the focused card's relations back");
    assert!(lit(&term, "shipping_address_id"));
    assert!(h.sent().is_empty(), "hovering sends nothing");
}

/// The pointer over a line lights that relation alone: the line, its rows at both ends, and the
/// foot line says it as the focus line would, without the key that starts there.
#[test]
fn pointer_over_a_line_lights_that_relation() {
    let (mut h, term) = hovering();
    let cell = line_cell(&h, &term, &["users"]);
    assert!(hover(&mut h, cell));
    let term = h.draw(120, 40);
    let b = drawn(&h);
    assert_eq!(b.lit.routes, [route_to(&b, "users")]);
    assert!(lit(&term, "user_id"));
    assert!(!lit(&term, "shipping_address_id"));
    let line = "orders.user_id → users.id · N orders : 1 users · orders_user_id_fk, enforced";
    assert_eq!(b.focus_line, line);
    let screen = buffer_text(term.backend().buffer());
    assert!(screen.contains(line), "{screen}");
    assert!(!screen.contains("enforced · Enter start here"), "{screen}");
    assert_eq!(focused(&h), "orders");
}

/// A cell shared by several lines (the trunk of the tables that reference `orders.id`) lights
/// each of them and the foot line lists them; a branch one of them alone.
#[test]
fn a_shared_trunk_lights_every_line_on_it() {
    let (mut h, term) = hovering();
    let trunk = ["order_items", "payments", "shipments"];
    let cell = line_cell(&h, &term, &trunk);
    assert!(hover(&mut h, cell));
    let term = h.draw(120, 40);
    let b = drawn(&h);
    let mut want: Vec<usize> = trunk.iter().map(|t| route_to(&b, t)).collect();
    want.sort_unstable();
    assert_eq!(lit_routes(&h), want);
    assert!(!lit(&term, "user_id"), "a line not on the trunk");
    assert_eq!(
        b.focus_line,
        "3 relations on this line: order_items.order_id → orders.id, payments.order_id → orders.id, \
         shipments.order_id → orders.id"
    );
    let cell = line_cell(&h, &term, &["payments"]);
    assert!(hover(&mut h, cell), "onto a branch: a frame");
    h.draw(120, 40);
    let b = drawn(&h);
    assert_eq!(b.lit.routes, [route_to(&b, "payments")]);
    assert!(b.focus_line.starts_with("payments.order_id → orders.id · N payments : 1 orders"), "{}", b.focus_line);
}

/// A key or the wheel drops the preview while the pointer rests: the keys act on the focus and
/// show it. The next move brings the preview back.
#[test]
fn keys_and_the_wheel_drop_the_hover() {
    let (mut h, _) = hovering();
    let users = card_at(&h, "users");
    hover(&mut h, users);
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
    h.keys("l");
    let term = h.draw(120, 40);
    assert_eq!(focused(&h), "order_items");
    assert_eq!(lit_routes(&h), lit_by(&h, "order_items"), "the new focus's, the pointer resting on users");
    assert!(!lit(&term, "user_id"));
    assert!(hover(&mut h, users), "the pointer moved: the preview back");
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
    h.mouse(MouseEventKind::ScrollDown, users.0, users.1);
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "order_items"), "the wheel drops it too");
    let cell = (users.0 + 1, users.1);
    assert!(hover(&mut h, cell));
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
}

/// Moves over cards, lines and empty cells never pan, scroll, detach, focus or start.
#[test]
fn hover_never_moves_the_view() {
    let mut h = shop_open();
    h.app.prefs.animations = Animations::Off;
    hide_explorer(&mut h);
    let term = h.draw(80, 24);
    let state = |h: &Harness| {
        let r = h.app.tab().doc.relations.as_ref().unwrap();
        (r.pan, r.scroll, r.detached, r.focus, start(h))
    };
    let before = state(&h);
    let view = h.app.layout.results;
    let mut cells = vec![line_cell(&h, &term, &["order_items", "payments", "shipments"]), empty_cell(&h)];
    cells.extend((0..18).map(|k| (view.x + 1 + (k * 7) % (view.width - 2), view.y + 3 + (k * 5) % (view.height - 4))));
    for cell in cells {
        h.mouse(MouseEventKind::Moved, cell.0, cell.1);
        h.draw(80, 24);
        assert_eq!(state(&h), before, "after a move to {cell:?}");
    }
}

/// A move that stays on the same card, or on cells of the same lines, draws no frame.
#[test]
fn a_move_on_the_same_target_draws_no_frame() {
    let (mut h, term) = hovering();
    let (x, y) = card_at(&h, "users");
    assert!(hover(&mut h, (x, y)));
    h.draw(120, 40);
    assert!(!hover(&mut h, (x + 3, y + 1)), "the same card");
    let (x, y) = line_cell(&h, &term, &["order_items", "payments", "shipments"]);
    assert!(hover(&mut h, (x, y)), "onto the trunk");
    h.draw(120, 40);
    assert!(!hover(&mut h, (x + 1, y)), "along the same trunk");
    let empty = empty_cell(&h);
    assert!(hover(&mut h, empty));
    assert!(!hover(&mut h, (empty.0 + 1, empty.1)), "nothing, still");
}

/// Under a dialog nothing is previewed; when it closes, the next move previews again.
#[test]
fn no_hover_under_a_dialog() {
    let (mut h, _) = hovering();
    let all = lit_routes(&h);
    let users = card_at(&h, "users");
    h.keys("  ");
    assert!(h.overlay_kind().is_some(), "the card's menu");
    h.draw(120, 40);
    h.mouse(MouseEventKind::Moved, users.0, users.1);
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), all, "no preview under the menu");
    h.key(KeyCode::Esc);
    assert!(h.overlay_kind().is_none());
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), all, "none until the pointer moves");
    assert!(hover(&mut h, (users.0 + 1, users.1)));
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
}

/// A resize drops a preview; so does a frame whose lines are laid out on screen differently from
/// the frame the pointer found its line in, at once (that frame shows the focused relation).
#[test]
fn a_resize_drops_a_line_hover() {
    let (mut h, term) = hovering();
    let all = lit_routes(&h);
    let cell = line_cell(&h, &term, &["users"]);
    hover(&mut h, cell);
    h.draw(120, 40);
    let users = vec![route_to(&drawn(&h), "users")];
    assert_eq!(lit_routes(&h), users);
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), users, "the same frame again keeps it");
    h.event(Event::Resize(80, 24));
    assert_eq!(lit_routes(&h), all, "a resize drops it");
    h.draw(120, 40);
    hover(&mut h, cell);
    assert_eq!(lit_routes(&h), users);
    let small = buffer_text(h.draw(80, 24).backend().buffer());
    assert_eq!(lit_routes(&h), all, "the lines moved: dropped");
    assert!(!small.contains("orders.user_id → users.id"), "that very frame shows the focused relation");
    h.draw(120, 40);
    let users = card_at(&h, "users");
    hover(&mut h, users);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
    h.event(Event::Resize(80, 24));
    assert_eq!(lit_routes(&h), all, "a card's preview too");
}

/// A count beside a card is part of its line: the pointer over it lights the line it counts; a
/// count a trunk shares lights the trunk's lines.
#[test]
fn a_count_lights_the_lines_it_counts() {
    let (mut h, term) = hovering();
    let cell = count_cell(&h, &term, "users", true);
    assert!(hover(&mut h, cell));
    h.draw(120, 40);
    let b = drawn(&h);
    assert_eq!(b.lit.routes, [route_to(&b, "users")]);
    let cell = count_cell(&h, &term, "addresses", true);
    hover(&mut h, cell);
    h.draw(120, 40);
    assert_eq!(drawn(&h).lit.routes, [route_to(&b, "addresses")], "`0..1` at addresses");
    let cell = count_cell(&h, &term, "payments", false);
    hover(&mut h, cell);
    h.draw(120, 40);
    let mut trunk: Vec<usize> = ["order_items", "payments", "shipments"].iter().map(|t| route_to(&b, t)).collect();
    trunk.sort_unstable();
    assert_eq!(lit_routes(&h), trunk, "the trunk's count at the start");
}

/// The foot line of a hovered line, and of a hovered trunk, at both sizes.
#[test]
fn snapshots_of_hovered_lines() {
    for (w, ht) in [(120, 40), (80, 24)] {
        let mut h = shop_open();
        h.app.prefs.animations = Animations::Off;
        hide_explorer(&mut h);
        let term = h.draw(w, ht);
        let cell = line_cell(&h, &term, &["users"]);
        hover(&mut h, cell);
        assert_screen!(format!("relations_hover_line_en_{w}x{ht}"), Lang::En, h.draw(w, ht));
        let term = h.draw(w, ht);
        let cell = line_cell(&h, &term, &["order_items", "payments", "shipments"]);
        hover(&mut h, cell);
        assert_screen!(format!("relations_hover_trunk_en_{w}x{ht}"), Lang::En, h.draw(w, ht));
    }
}

/// The index of the card titled `title` in the view as last drawn.
fn card_index(h: &Harness, title: &str) -> usize {
    drawn(h).layout.cards.iter().position(|c| c.title == title).unwrap_or_else(|| panic!("no card {title}"))
}

/// Card `i` as last drawn has the heavy border of the card whose relations are shown, or not.
fn border_heavy(h: &Harness, term: &Terminal<TestBackend>, i: usize) -> bool {
    let r = h.app.tab().doc.relations.as_ref().unwrap();
    let (rect, _) = r.hits.iter().find(|x| x.1 == i).copied().unwrap_or_else(|| panic!("card {i} not drawn"));
    term.backend().buffer()[(rect.x, rect.y)].symbol() == "┏"
}

/// A double click on the hovered card starts there: the new view lights the new start's
/// relations at once, not those of whichever card now has the index the hovered one had.
#[test]
fn a_double_click_on_a_hovered_card_previews_nothing_of_the_new_view() {
    let (mut h, _) = hovering();
    let old = card_index(&h, "users");
    let users = card_at(&h, "users");
    assert!(hover(&mut h, users));
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
    h.mouse(MouseEventKind::Down(MouseButton::Left), users.0, users.1);
    h.mouse(MouseEventKind::Up(MouseButton::Left), users.0, users.1);
    h.mouse(MouseEventKind::Down(MouseButton::Left), users.0, users.1);
    assert_eq!(start(&h), "shop.users", "a double click starts there");
    let term = h.draw(120, 40);
    let b = drawn(&h);
    assert!(old < b.layout.cards.len() && b.layout.cards[old].title != "users", "another card has its index now");
    assert_eq!(b.shown, Some(START), "the pointer is over no card of this view until it moves");
    assert_eq!(lit_routes(&h), lit_by(&h, "users"), "the new start's own relations");
    assert!(!border_heavy(&h, &term, old), "that very frame previews no other card");
}

/// Keys read again under a resting pointer lay the view out anew: a card that now has the index
/// the hovered one had is not previewed.
#[test]
fn keys_read_again_drop_a_card_hover_on_another_card() {
    let (mut h, _) = hovering();
    let old = card_index(&h, "users");
    let users = card_at(&h, "users");
    assert!(hover(&mut h, users));
    h.draw(120, 40);
    assert_eq!(lit_routes(&h), lit_by(&h, "users"));
    // The same tables, orders no longer referencing users.
    let mut c = shop();
    c.1.retain(|l| l.name.as_deref() != Some("orders_user_id_fk"));
    h.db(DbEvent::Keys(Ok(c.done())));
    let term = h.draw(120, 40);
    let b = drawn(&h);
    assert!(old < b.layout.cards.len() && b.layout.cards[old].title != "users", "another card has its index now");
    assert_eq!(b.shown, Some(START));
    assert_eq!(lit_routes(&h), lit_by(&h, "orders"), "the focused card's relations");
    assert!(!border_heavy(&h, &term, old), "that very frame previews no other card");
}

/// Each card on screen with its border as last drawn, the cards in the layout's order: its title,
/// the border's first cell on screen (the top left corner of a card not cut) and its colour,
/// `LIT` or `plain` (`?` when the border's cells differ; the joints of lines are the lines').
fn borders(h: &Harness, term: &Terminal<TestBackend>) -> Vec<String> {
    let th = theme::cur();
    let (b, buf) = (drawn(h), term.backend().buffer());
    let r = h.app.tab().doc.relations.as_ref().unwrap();
    let mut hits = r.hits.clone();
    hits.sort_by_key(|x| x.1);
    let ink = |cells: &[ratatui::buffer::Cell]| match cells {
        _ if cells.iter().all(|c| c.fg == th.relations) => "LIT",
        _ if cells.iter().all(|c| c.fg == th.border) => "plain",
        _ => "?",
    };
    hits.iter()
        .map(|(rect, i)| {
            let frame: Vec<_> = rect
                .positions()
                .map(|at| buf[at].clone())
                .filter(|c| "╔╗╚╝═║┏┓┗┛━┃╍┇╭╮╰╯─│╌┆".contains(c.symbol()))
                .collect();
            format!("{} {} {}", b.layout.cards[*i].title, frame[0].symbol(), ink(&frame))
        })
        .collect()
}

/// The card whose relations are shown has the heavy border, every card related to it the thin
/// one, all in the lit colour; the starting card keeps its double border and a table the keys do
/// not hold its dashes. The other cards' borders are plain.
#[test]
fn the_cards_related_to_the_focused_one_have_lit_borders() {
    let (mut h, term) = hovering();
    let all = [
        "orders ╔ LIT",
        "users ╭ LIT",
        "addresses ╭ LIT",
        "promo.coupons ╭ LIT",
        "order_items ╭ LIT",
        "payments ╭ LIT",
        "shipments ╭ LIT",
    ];
    assert_eq!(borders(&h, &term), all, "the start focused: every card is related to it");
    assert!(lit(&term, "╌╌"), "a stub keeps its dashes");
    h.keys("h");
    let term = h.draw(120, 40);
    let users = [
        "orders ╔ LIT",
        "users ┏ LIT",
        "addresses ╭ plain",
        "promo.coupons ╭ plain",
        "order_items ╭ plain",
        "payments ╭ plain",
        "shipments ╭ plain",
    ];
    assert_eq!(borders(&h, &term), users);
    h.keys("G");
    assert_eq!(focused(&h), "promo.coupons");
    let term = h.draw(120, 40);
    assert_eq!(borders(&h, &term)[..4], ["orders ╔ LIT", "users ╭ plain", "addresses ╭ plain", "promo.coupons ┏ LIT"]);
    assert!(lit(&term, "╍╍"), "a stub's heavy border keeps its dashes");
}

/// While the pointer previews a card, that card has the heavy border and the focused one is a
/// card like the others: plain, or lit when it is related to the hovered one. The line at the
/// bottom keeps naming the focused relation, and the focused card has its heavy border back when
/// the pointer leaves.
#[test]
fn a_preview_takes_the_heavy_border_from_the_focused_card() {
    let (mut h, _) = hovering();
    h.keys("h");
    let term = h.draw(120, 40);
    let (focus, foot) = (borders(&h, &term), drawn(&h).focus_line);
    let payments = card_at(&h, "payments");
    assert!(hover(&mut h, payments));
    let term = h.draw(120, 40);
    let want = [
        "orders ╔ LIT",
        "users ╭ plain",
        "addresses ╭ plain",
        "promo.coupons ╭ plain",
        "order_items ╭ plain",
        "payments ┏ LIT",
        "shipments ╭ plain",
    ];
    assert_eq!(borders(&h, &term), want, "the focused card is not related to it");
    assert_eq!((focused(&h).as_str(), drawn(&h).focus_line), ("users", foot.clone()));
    let screen = buffer_text(term.backend().buffer());
    assert!(screen.contains("orders.user_id → users.id"), "the foot line:\n{screen}");
    assert!(screen.contains("┏━┓ pointer") && !screen.contains("┏━┓ focus"), "the legend:\n{screen}");
    // Over the start, every card is related to it: the focused one's border is thin and lit.
    let orders = card_at(&h, "orders");
    assert!(hover(&mut h, orders));
    let term = h.draw(120, 40);
    let cards = borders(&h, &term);
    assert_eq!(cards[..2], ["orders ╔ LIT", "users ╭ LIT"]);
    assert!(cards.iter().all(|c| c.ends_with(" LIT")), "{cards:?}");
    // Over the focused card itself: as focus alone.
    let users = card_at(&h, "users");
    assert!(hover(&mut h, users));
    let term = h.draw(120, 40);
    assert_eq!(borders(&h, &term), focus);
    let empty = empty_cell(&h);
    hover(&mut h, payments);
    h.draw(120, 40);
    hover(&mut h, empty);
    let term = h.draw(120, 40);
    assert_eq!((borders(&h, &term), drawn(&h).focus_line), (focus, foot));
    assert!(buffer_text(term.backend().buffer()).contains("┏━┓ focus"), "the legend");
}

/// The pointer over a line shows a relation, not a card's relations: the cards at its two ends
/// have the thin lit border, none the heavy one. Over a shared stretch, every line's two ends.
#[test]
fn a_hovered_line_lights_the_borders_at_both_ends() {
    let (mut h, _) = hovering();
    h.keys("l");
    let term = h.draw(120, 40);
    assert_eq!(focused(&h), "order_items");
    let cell = line_cell(&h, &term, &["users"]);
    assert!(hover(&mut h, cell));
    let term = h.draw(120, 40);
    let want = [
        "orders ╔ LIT",
        "users ╭ LIT",
        "addresses ╭ plain",
        "promo.coupons ╭ plain",
        "order_items ╭ plain",
        "payments ╭ plain",
        "shipments ╭ plain",
    ];
    assert_eq!(borders(&h, &term), want, "the focused card is at neither end");
    let cell = line_cell(&h, &term, &["order_items", "payments", "shipments"]);
    assert!(hover(&mut h, cell));
    let term = h.draw(120, 40);
    let want = [
        "orders ╔ LIT",
        "users ╭ plain",
        "addresses ╭ plain",
        "promo.coupons ╭ plain",
        "order_items ╭ LIT",
        "payments ╭ LIT",
        "shipments ╭ LIT",
    ];
    assert_eq!(borders(&h, &term), want, "the focused card is at an end: thin like the others");
}

/// A table that references itself is not a card related to itself: the starting card's double
/// border is lit, and its loop under the pointer lights no other card.
#[test]
fn a_self_reference_lights_the_starting_card_alone() {
    let mut c = Cat::new();
    c.table(1, "hr", "employees", &["id", "manager_id", "name", "team_id"]).nullable(1, 2);
    c.table(2, "hr", "teams", &["id", "name"]);
    c.fk("employees_manager_fk", 1, 2, 1, LinkState::Enforced);
    c.fk("employees_team_fk", 1, 4, 2, LinkState::Enforced);
    let mut h = open_with(c.done(), "hr.employees");
    h.app.prefs.animations = Animations::Off;
    hide_explorer(&mut h);
    let term = h.draw(120, 40);
    assert_eq!(borders(&h, &term), ["employees ╔ LIT", "teams ╭ LIT"]);
    let cell = line_cell(&h, &term, &["employees"]);
    assert!(hover(&mut h, cell));
    let term = h.draw(120, 40);
    assert_eq!(borders(&h, &term), ["employees ╔ LIT", "teams ╭ plain"]);
}

/// A card the view's edge cuts keeps the border it has whole on the part on screen; one out of
/// the view draws nothing.
#[test]
fn a_card_cut_by_the_view_keeps_its_border() {
    let mut h = shop_open();
    h.app.prefs.animations = Animations::Off;
    hide_explorer(&mut h);
    h.keys("cc");
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().density, Density::All);
    let term = h.draw(80, 24);
    let cut = |h: &Harness| -> Vec<String> {
        let b = drawn(h);
        let r = h.app.tab().doc.relations.as_ref().unwrap();
        let short = |(rect, i): &&(ratatui::layout::Rect, usize)| (rect.height as usize) < b.layout.cards[*i].h;
        r.hits.iter().filter(short).map(|x| b.layout.cards[x.1].title.clone()).collect()
    };
    let cards = borders(&h, &term);
    assert!(!cut(&h).is_empty() && cards.len() < 7, "cards cut and out of the view: {cards:?}");
    assert!(cards.iter().all(|c| c.ends_with(" LIT")), "{cards:?}");
    // The view scrolled so that the previewed card is cut at its top: its sides stay heavy.
    let users = card_at(&h, "users");
    h.mouse(MouseEventKind::ScrollDown, users.0, users.1);
    h.draw(80, 24);
    let users = card_at(&h, "users");
    assert!(hover(&mut h, users));
    let term = h.draw(80, 24);
    assert!(cut(&h).contains(&"users".to_string()), "{:?}", cut(&h));
    let cards = borders(&h, &term);
    assert!(cards.contains(&"users ┃ LIT".to_string()), "{cards:?}");
}

/// The borders do not move: with `[ui] animations` on they are as with it off, in every frame of
/// the sweep, for the focused card and for a preview.
#[test]
fn the_lit_borders_stand_still() {
    for preview in [false, true] {
        let shown = |animations: Animations, frames: u32| {
            let (mut h, _) = hovering();
            h.app.prefs.animations = animations;
            h.keys("h");
            h.draw(120, 40);
            if preview {
                let payments = card_at(&h, "payments");
                hover(&mut h, payments);
                h.draw(120, 40);
            }
            h.advance(shimmer::STEP * frames);
            let term = h.draw(120, 40);
            borders(&h, &term)
        };
        let off = shown(Animations::Off, 0);
        let heavy = if preview { "payments ┏ LIT" } else { "users ┏ LIT" };
        assert!(off.contains(&heavy.to_string()), "{off:?}");
        for f in [0, 5, 10, 15, 30] {
            assert_eq!(shown(Animations::On, f), off, "frame {f}, a preview: {preview}");
        }
    }
}

/// The preview of a card while another has the focus, at both sizes.
#[test]
fn snapshots_of_a_hovered_card() {
    for (w, ht) in [(120, 40), (80, 24)] {
        let mut h = shop_open();
        h.app.prefs.animations = Animations::Off;
        hide_explorer(&mut h);
        h.draw(w, ht);
        h.keys("h");
        assert_eq!(focused(&h), "users");
        h.draw(w, ht);
        let items = card_at(&h, "order_items");
        hover(&mut h, items);
        assert_screen!(format!("relations_hover_card_en_{w}x{ht}"), Lang::En, h.draw(w, ht));
    }
}

#[test]
fn relations_screens_in_japanese() {
    let open_in = |lang: Lang| {
        let mut h = Harness::connected(lang);
        h.db(DbEvent::Catalog(Ok(shop_types())));
        h.db(DbEvent::Keys(Ok(shop().done())));
        h.command("relations shop.orders");
        h.sent();
        h.app.prefs.animations = Animations::Off;
        hide_explorer(&mut h);
        h
    };
    let mut en = open_in(Lang::En);
    let mut ja = open_in(Lang::Ja);
    for (w, ht) in [(120, 40), (80, 24)] {
        remember_english(&format!("relations_canvas_en_{w}x{ht}"), en.draw(w, ht).backend().buffer());
        check_localized(&format!("relations_canvas_ja_{w}x{ht}"), Lang::Ja, ja.draw(w, ht).backend().buffer());
    }
    en.keys("hi");
    ja.keys("hi");
    for (w, ht) in [(120, 40), (80, 24)] {
        remember_english(&format!("relations_detail_en_{w}x{ht}"), en.draw(w, ht).backend().buffer());
        check_localized(&format!("relations_detail_ja_{w}x{ht}"), Lang::Ja, ja.draw(w, ht).backend().buffer());
    }
    en.key(KeyCode::Esc);
    ja.key(KeyCode::Esc);
    en.keys("I");
    ja.keys("I");
    for (w, ht) in [(120, 40), (80, 24)] {
        remember_english(&format!("relations_notes_en_{w}x{ht}"), en.draw(w, ht).backend().buffer());
        check_localized(&format!("relations_notes_ja_{w}x{ht}"), Lang::Ja, ja.draw(w, ht).backend().buffer());
    }
}
