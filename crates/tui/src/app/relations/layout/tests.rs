use super::*;
use datarig_core::driver::keys::{Collation, KeyKind, KeySets, Link, LinkState};
use datarig_core::relations::build;
use std::collections::BTreeMap;

/// A catalogue under construction: every table's column 1 is its primary key, every column
/// `NOT NULL` unless said otherwise, and no column takes a collation.
#[derive(Default)]
struct Cat {
    k: KeyCatalog,
    sets: BTreeMap<u32, KeySets>,
    links: Vec<Link>,
}

impl Cat {
    fn table(&mut self, id: u32, schema: &str, name: &str, columns: &[&str]) -> &mut Self {
        self.k.add_table(id, schema, name, columns.iter().enumerate().map(|(i, c)| (i as i16 + 1, c.to_string())));
        for n in 1..=columns.len() as i16 {
            self.k.set_not_null(id, n, true);
            self.k.set_collation(id, n, Collation::None);
        }
        self.k.mark(id, &[1], KeyKind::Primary);
        self.sets.insert(id, KeySets { primary: Some(vec![1]), unique: Vec::new() });
        self
    }

    fn primary(&mut self, id: u32, columns: &[i16]) -> &mut Self {
        self.k.mark(id, columns, KeyKind::Primary);
        self.sets.entry(id).or_default().primary = Some(columns.to_vec());
        self
    }

    fn unique(&mut self, id: u32, column: i16) -> &mut Self {
        self.k.mark(id, &[column], KeyKind::Unique);
        self.sets.entry(id).or_default().unique.push(vec![column]);
        self
    }

    fn nullable(&mut self, id: u32, column: i16) -> &mut Self {
        self.k.set_not_null(id, column, false);
        self
    }

    /// Column `column` of `from` references column `target` of `to`.
    fn fk(&mut self, from: u32, column: i16, to: u32, target: i16) -> &mut Self {
        self.k.mark(from, &[column], KeyKind::Foreign);
        let target = LinkTarget::Id { table: to, columns: vec![target] };
        self.links.push(Link { name: None, table: from, columns: vec![column], target, state: LinkState::Enforced });
        self
    }

    fn named(&mut self, from: u32, column: i16, schema: &str, table: &str, target: &str) -> &mut Self {
        self.k.mark(from, &[column], KeyKind::Foreign);
        let target =
            LinkTarget::Named { schema: schema.into(), table: table.into(), columns: vec![target.to_string()] };
        self.links.push(Link { name: None, table: from, columns: vec![column], target, state: LinkState::Enforced });
        self
    }

    fn graph(&mut self) -> (KeyCatalog, Graph) {
        let mut k = std::mem::take(&mut self.k);
        for (id, sets) in std::mem::take(&mut self.sets) {
            k.set_key_sets(id, sets);
        }
        k.set_links(Links::Read(std::mem::take(&mut self.links)));
        let g = build(&k).expect("links read");
        (k, g)
    }
}

const ORDERS: u32 = 2;
const USERS: u32 = 1;
const ADDRESSES: u32 = 3;
const ORDER_ITEMS: u32 = 4;
const PRODUCTS: u32 = 5;
const PAYMENTS: u32 = 6;
const SHIPMENTS: u32 = 7;

/// The tables of the shop example: `orders` references `users`, `addresses` and a coupon
/// table the keys do not hold; `order_items`, `payments` and `shipments` reference `orders.id`.
fn shop() -> Cat {
    let mut c = Cat::default();
    c.table(USERS, "shop", "users", &["id", "email", "name", "created_at", "note"]).unique(USERS, 2);
    c.table(
        ORDERS,
        "shop",
        "orders",
        &["id", "user_id", "shipping_address_id", "coupon_code", "status", "total_amount", "ordered_at", "note"],
    );
    c.table(ADDRESSES, "shop", "addresses", &["id", "user_id", "street", "city", "postcode", "country"]);
    c.table(ORDER_ITEMS, "shop", "order_items", &["order_id", "line_no", "product_id", "quantity", "price"]);
    c.primary(ORDER_ITEMS, &[1, 2]);
    c.table(PRODUCTS, "shop", "products", &["id", "name"]);
    c.table(PAYMENTS, "shop", "payments", &["id", "order_id", "amount", "paid_at"]);
    c.table(SHIPMENTS, "shop", "shipments", &["id", "order_id", "carrier"]).unique(SHIPMENTS, 2);
    c.nullable(ORDERS, 3).nullable(ORDERS, 4);
    c.fk(ORDERS, 2, USERS, 1).fk(ORDERS, 3, ADDRESSES, 1).named(ORDERS, 4, "promo", "coupons", "code");
    c.fk(ADDRESSES, 2, USERS, 1);
    c.fk(ORDER_ITEMS, 1, ORDERS, 1).fk(ORDER_ITEMS, 3, PRODUCTS, 1);
    c.fk(PAYMENTS, 2, ORDERS, 1).fk(SHIPMENTS, 2, ORDERS, 1);
    c
}

fn lay(c: &mut Cat, start: u32, density: Density) -> Layout {
    let (k, g) = c.graph();
    let l = layout(&k, &g, start, density).expect("a layout");
    check(&l);
    l
}

fn card<'a>(l: &'a Layout, title: &str) -> (usize, &'a TableCard) {
    l.cards.iter().enumerate().find(|(_, c)| c.title == title).unwrap_or_else(|| panic!("no card {title}"))
}

fn route(l: &Layout, card: usize) -> &Route {
    l.routes.iter().find(|r| r.card == card).expect("a route")
}

fn texts(c: &TableCard) -> Vec<&str> {
    c.rows.iter().map(|r| r.text.as_str()).collect()
}

/// The three parts of a route, each from one cell to another.
fn segments(r: &Route) -> [((usize, usize), (usize, usize)); 3] {
    let p = r.points;
    [(p[0], p[1]), (p[1], p[2]), (p[2], p[3])]
}

/// A cell two segments share, if any.
fn meet(a: ((usize, usize), (usize, usize)), b: ((usize, usize), (usize, usize))) -> Option<(usize, usize)> {
    let span = |s: ((usize, usize), (usize, usize))| {
        ((s.0.0.min(s.1.0), s.0.0.max(s.1.0)), (s.0.1.min(s.1.1), s.0.1.max(s.1.1)))
    };
    let ((ax0, ax1), (ay0, ay1)) = span(a);
    let ((bx0, bx1), (by0, by1)) = span(b);
    let (x0, x1, y0, y1) = (ax0.max(bx0), ax1.min(bx1), ay0.max(by0), ay1.min(by1));
    (x0 <= x1 && y0 <= y1).then_some((x0, y0))
}

/// The rows of the starting card's edge a route leaves from (a loop: both its ends).
fn start_cells(r: &Route) -> Vec<(usize, usize)> {
    if r.card == START { vec![r.points[0], r.points[3]] } else { vec![r.points[0]] }
}

/// What every layout keeps: lines meet only where they leave one key of the starting card or
/// share a trunk, no line runs through a card, cards do not overlap, every link of the starting
/// table is a line or a stub once, and the lanes hold every card once.
fn check(l: &Layout) {
    for (i, a) in l.routes.iter().enumerate() {
        for b in &l.routes[i + 1..] {
            if a.trunk == b.trunk {
                assert_eq!(a.track, b.track, "one trunk, one track");
                continue;
            }
            assert_ne!(a.track, b.track, "two trunks on one track: {a:?} {b:?}");
            let shared: Vec<(usize, usize)> =
                start_cells(a).into_iter().filter(|c| start_cells(b).contains(c)).collect();
            for sa in segments(a) {
                for sb in segments(b) {
                    if let Some(cell) = meet(sa, sb) {
                        assert!(
                            shared.iter().any(|s| s.1 == cell.1),
                            "lines cross at {cell:?}:\n{a:?}\n{b:?}\n{}",
                            picture(l)
                        );
                    }
                }
            }
        }
        for s in segments(a) {
            for c in &l.cards {
                let inside = meet(s, ((c.x, c.y), (c.x + c.w - 1, c.y + c.h - 1)));
                assert!(inside.is_none(), "a line through {}: {a:?}", c.title);
            }
        }
        let c = &l.cards[a.card];
        let (fx, fy) = a.points[3];
        assert!(fx + 1 == c.x || fx == c.x + c.w, "the line ends beside its card");
        assert!(c.y < fy && fy < c.y + c.h - 1, "the line ends on a row of its card");
        let s = &l.cards[START];
        assert!(a.points[0].0 + 1 == s.x || a.points[0].0 == s.x + s.w, "the line leaves beside the start");
    }
    for (i, a) in l.cards.iter().enumerate() {
        for b in &l.cards[i + 1..] {
            let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
            assert!(apart, "cards overlap: {} {}", a.title, b.title);
        }
        assert!(a.x + a.w <= l.width && a.y + a.h <= l.height, "inside the layout");
    }
    let mut edges: Vec<usize> = l.routes.iter().map(|r| r.edge).chain(l.mentions.iter().map(|m| m.edge)).collect();
    let n = edges.len();
    edges.sort_unstable();
    edges.dedup();
    assert_eq!(edges.len(), n, "a link drawn twice");
    let mut lanes: Vec<usize> = l.lanes.iter().flatten().copied().collect();
    lanes.sort_unstable();
    assert_eq!(lanes, (0..l.cards.len()).collect::<Vec<_>>());
}

/// The layout in characters, to read a failure by.
fn picture(l: &Layout) -> String {
    let cell = |x: usize, y: usize| {
        let on = |(a, b): ((usize, usize), (usize, usize))| {
            a.0.min(b.0) <= x && x <= a.0.max(b.0) && a.1.min(b.1) <= y && y <= a.1.max(b.1)
        };
        if let Some(i) = l.routes.iter().position(|r| segments(r).into_iter().any(on)) {
            return char::from(b'a' + (i % 26) as u8);
        }
        match l.cards.iter().find(|c| c.x <= x && x < c.x + c.w && c.y <= y && y < c.y + c.h) {
            Some(c) if y == c.y || y + 1 == c.y + c.h || x == c.x || x + 1 == c.x + c.w => '#',
            Some(_) => '.',
            None => ' ',
        }
    };
    (0..l.height).map(|y| (0..l.width).map(|x| cell(x, y)).collect::<String>()).collect::<Vec<_>>().join("\n")
}

/// The shop example: referenced tables on the left in the order of the rows their lines leave,
/// referencing ones on the right, the three right lines on one trunk from `orders.id`, the
/// counts at the line ends, the unread coupon table a stub.
#[test]
fn the_shop_example_lays_out_in_three_lanes() {
    let l = lay(&mut shop(), ORDERS, Density::Keys);
    let titles = |lane: usize| l.lanes[lane].iter().map(|&i| l.cards[i].title.as_str()).collect::<Vec<_>>();
    assert_eq!(titles(0), ["users", "addresses", "promo.coupons"]);
    assert_eq!(titles(1), ["orders"]);
    assert_eq!(titles(2), ["order_items", "payments", "shipments"]);
    let right: Vec<&Route> = l.lanes[2].iter().map(|&i| route(&l, i)).collect();
    assert!(right.iter().all(|r| r.trunk == right[0].trunk && r.points[0] == right[0].points[0]), "one trunk");
    assert_eq!(right[0].start_rows, [0], "from orders.id");
    let labels = |r: &Route| (r.start_end.label(), r.far_end.label());
    assert_eq!(right.iter().map(|r| labels(r)).collect::<Vec<_>>(), [("1", "N"), ("1", "N"), ("1", "0..1")]);
    let (users, _) = card(&l, "users");
    let (addresses, _) = card(&l, "addresses");
    assert_eq!(labels(route(&l, users)), ("N", "1"));
    assert_eq!(labels(route(&l, addresses)), ("N", "0..1"), "a nullable link: zero or one address");
    let (coupons, c) = card(&l, "promo.coupons");
    assert!(matches!(c.stub, Some(Stub::MissingOrUnseen { .. })));
    assert_eq!(texts(c), ["code"]);
    let r = route(&l, coupons);
    assert!(r.far_end.unknown && r.far_end.count == Count::Many, "the stub's keys are not known");
    // Lines leaving for a lower row take the outer tracks, the higher row further out.
    assert!(route(&l, addresses).track < r.track);
    assert!(!l.pans(120) && l.pans(80), "{} columns", l.width);
}

/// Lines going down take the outer tracks, the higher the row they leave the further out;
/// lines going up the inner ones, the higher row further in.
#[test]
fn lines_going_up_take_the_inner_tracks() {
    let cols: Vec<String> = (0..12).map(|i| format!("c{i}")).collect();
    let cols: Vec<&str> = cols.iter().map(String::as_str).collect();
    let rise = |r: &Route| r.points[0].1 as isize - r.points[3].1 as isize;
    // Tall cards reached at their last row from rows 1, 2 and 3: every line falls.
    let mut c = Cat::default();
    c.table(1, "s", "start", &cols);
    for (i, column) in [2, 3, 4].into_iter().enumerate() {
        let id = 10 + i as u32;
        c.table(id, "s", &format!("t{i}"), &["id", "a", "b", "c"]);
        c.primary(id, &[1, 2, 3, 4]);
        c.fk(1, column, id, 4);
    }
    let l = lay(&mut c, 1, Density::Keys);
    let rs: Vec<&Route> = l.lanes[0].iter().map(|&i| route(&l, i)).collect();
    assert_eq!(rs.iter().map(|r| rise(r)).collect::<Vec<_>>(), [-2, -8, -14]);
    assert!(rs[0].track < rs[1].track && rs[1].track < rs[2].track, "{}", picture(&l));
    // Short cards from rows 5, 6 and 7: two climb, the last falls.
    let mut c = Cat::default();
    c.table(1, "s", "start", &cols);
    for (i, column) in [6, 7, 8].into_iter().enumerate() {
        let id = 10 + i as u32;
        c.table(id, "s", &format!("u{i}"), &["id"]);
        c.fk(1, column, id, 1);
    }
    let l = lay(&mut c, 1, Density::Keys);
    let rs: Vec<&Route> = l.lanes[0].iter().map(|&i| route(&l, i)).collect();
    assert_eq!(rs.iter().map(|r| rise(r)).collect::<Vec<_>>(), [5, 2, -1]);
    assert!(rs[2].track < rs[1].track && rs[1].track < rs[0].track, "{}", picture(&l));
}

/// A tiny generator of numbers for the property test.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

/// Small graphs of every mix: lines up, down and level on both sides, several from one row,
/// tables linked both ways or twice, links between neighbours, self-references, stubs. No two
/// lines cross in any density.
#[test]
fn no_two_lines_cross_in_generated_graphs() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    // Lines up, down and level, runs with both, loops, stubs and stub cards seen.
    let mut seen = [0; 6];
    for case in 0..400 {
        let mut c = Cat::default();
        let width = 1 + rng.below(9);
        let cols: Vec<String> = (0..width).map(|i| format!("c{i}")).collect();
        let cols: Vec<&str> = cols.iter().map(String::as_str).collect();
        c.table(1, "s", "start", &cols);
        let keys: Vec<i16> = (1..=width as i16).filter(|n| *n == 1 || rng.below(3) == 0).collect();
        for &n in &keys[1..] {
            c.unique(1, n);
        }
        let others = 2 + rng.below(9);
        for i in 0..others {
            let id = 10 + i as u32;
            let n = 1 + rng.below(7);
            let cols: Vec<String> = (0..n).map(|j| format!("t{i}c{j}")).collect();
            let cols: Vec<&str> = cols.iter().map(String::as_str).collect();
            c.table(id, if rng.below(4) == 0 { "o" } else { "s" }, &format!("t{i}"), &cols);
            let col = |rng: &mut Rng| 1 + rng.below(n) as i16;
            match rng.below(4) {
                0 => {
                    c.fk(1, 1 + rng.below(width) as i16, id, col(&mut rng));
                }
                1 => {
                    let key = keys[rng.below(keys.len())];
                    c.fk(id, col(&mut rng), 1, key);
                }
                2 => {
                    c.fk(1, 1 + rng.below(width) as i16, id, 1);
                    let key = keys[rng.below(keys.len())];
                    c.fk(id, col(&mut rng), 1, key);
                }
                _ => {
                    let other = 10 + rng.below(i + 1) as u32;
                    c.fk(id, col(&mut rng), other, 1);
                    c.fk(1, 1 + rng.below(width) as i16, id, 1);
                }
            }
        }
        for _ in 0..rng.below(3) {
            let key = keys[rng.below(keys.len())];
            c.fk(1, 1 + rng.below(width) as i16, 1, key);
        }
        if rng.below(3) == 0 {
            c.named(1, 1 + rng.below(width) as i16, "x", "gone", "id");
        }
        if rng.below(3) == 0 {
            let key = keys[rng.below(keys.len())];
            c.links.push(Link {
                name: None,
                table: 999,
                columns: vec![1],
                target: LinkTarget::Id { table: 1, columns: vec![key] },
                state: LinkState::Enforced,
            });
        }
        let (k, g) = c.graph();
        for density in [Density::All, Density::Keys, Density::Names] {
            let l = layout(&k, &g, 1, density).expect("a layout");
            let edges = g.neighbourhood(1);
            assert_eq!(
                l.routes.len() + l.mentions.len(),
                edges.outgoing.len() + edges.incoming.len(),
                "case {case}: every link once"
            );
            check(&l);
            let rise = |r: &Route| r.points[0].1 as isize - r.points[3].1 as isize;
            let lines = l.routes.iter().filter(|r| r.card != START);
            for r in lines.clone() {
                seen[usize::from(rise(r) <= 0) + usize::from(rise(r) < 0)] += 1;
            }
            let both =
                lines.clone().any(|a| lines.clone().any(|b| a.points[0] == b.points[0] && rise(a) > 0 && rise(b) < 0));
            seen[3] += usize::from(both);
            seen[4] += l.routes.iter().filter(|r| r.card == START).count() + l.mentions.len();
            seen[5] += l.cards.iter().filter(|c| c.stub.is_some()).count();
        }
    }
    assert!(seen.iter().all(|n| *n > 0), "every mix generated: {seen:?}");
}

/// A second link to a table, a link back from a table on the left, links between the other
/// tables and links out of the view are stubs named in their rows, not lines.
#[test]
fn second_links_and_links_between_neighbours_are_named_in_rows() {
    let mut c = shop();
    // orders.note → users (a second link), users.note → orders (back).
    c.fk(ORDERS, 8, USERS, 1).fk(USERS, 5, ORDERS, 1);
    let l = lay(&mut c, ORDERS, Density::Keys);
    let (users, u) = card(&l, "users");
    assert_eq!(l.routes.iter().filter(|r| r.card == users).count(), 1, "one line per card");
    assert!(texts(u).contains(&"note → orders"), "{:?}", texts(u));
    assert!(texts(&l.cards[START]).contains(&"note → users"));
    let (_, a) = card(&l, "addresses");
    assert!(texts(a).contains(&"user_id → users"), "between two cards of the view: named, not drawn");
    let (_, items) = card(&l, "order_items");
    assert!(texts(items).contains(&"product_id → products"), "out of the view");
    assert!(texts(items).contains(&"order_id"), "the drawn line's row names nothing");
    let m: Vec<(usize, usize)> = l.mentions.iter().map(|m| (m.card, m.other)).collect();
    assert_eq!(m, [(START, users), (users, START)]);
    // Focus on users lights its line, both stubs and the key rows at both ends.
    let lit = l.lit(users);
    assert_eq!(lit.cards, [users, START]);
    assert_eq!(lit.routes.len(), 1);
    assert_eq!(lit.mentions.len(), 2);
    assert!(lit.rows.contains(&(START, 1)) && lit.rows.contains(&(users, 0)), "{:?}", lit.rows);
    // Focus on the start lights every relation.
    let all = l.lit(START);
    assert_eq!((all.routes.len(), all.mentions.len()), (l.routes.len(), l.mentions.len()));
    assert_eq!(all.cards.len(), l.cards.len());
}

/// Every column; key columns and how many more (the starting card keeps all); names alone.
#[test]
fn card_heights_follow_the_density() {
    let heights = |d: Density| {
        let l = lay(&mut shop(), ORDERS, d);
        ["orders", "users", "addresses", "order_items", "shipments"].map(|t| card(&l, t).1.h)
    };
    assert_eq!(heights(Density::All), [10, 7, 8, 7, 5]);
    assert_eq!(heights(Density::Keys), [10, 5, 5, 6, 5]);
    assert_eq!(heights(Density::Names), [3; 5]);
    let l = lay(&mut shop(), ORDERS, Density::Keys);
    let (_, u) = card(&l, "users");
    assert_eq!(u.rows.last().map(|r| &r.kind), Some(&RowKind::More(3)));
    assert!(u.rows.iter().all(|r| r.type_name.is_none()), "the keys hold no types");
    let names = lay(&mut shop(), ORDERS, Density::Names);
    assert!(names.width < l.width, "names narrow the cards");
}

/// A card's title and rows are cut by display width, with `…`.
#[test]
fn wide_and_cjk_names_are_cut_by_display_width() {
    let mut c = Cat::default();
    c.table(1, "s", "주문", &["id", "고객_번호_아주_길고_긴_이름의_열입니다"]);
    c.table(2, "다른", "고객_정보_테이블_이름이_아주_아주_깁니다", &["id"]);
    c.fk(1, 2, 2, 1);
    let l = lay(&mut c, 1, Density::Keys);
    for card in &l.cards {
        assert!(text::width(&card.title) <= card.w - TITLE_FRAME, "{}", card.title);
        for r in &card.rows {
            assert!(text::width(&r.text) <= card.w - ROW_FRAME, "{}", r.text);
        }
    }
    let other = &l.cards[l.lanes[0][0]];
    assert_eq!(other.w, MAX_W);
    assert!(other.title.starts_with("다른.고객") && other.title.ends_with('…'), "{}", other.title);
    let row = &l.cards[START].rows[1].text;
    assert!(row.ends_with('…') && text::width(row) <= START_MAX_W - ROW_FRAME, "{row}");
}

/// A self-reference is a loop on the right of the starting card; one that another line leaving
/// that side would cross is a stub.
#[test]
fn a_self_reference_is_a_loop() {
    let mut c = Cat::default();
    c.table(1, "s", "employees", &["id", "manager_id", "mentor_id", "name"]);
    c.fk(1, 2, 1, 1).fk(1, 3, 1, 1);
    let l = lay(&mut c, 1, Density::Keys);
    assert_eq!(l.routes.len(), 2);
    let s = &l.cards[START];
    for r in &l.routes {
        assert_eq!((r.card, r.points[0].0, r.points[3].0), (START, s.x + s.w, s.x + s.w));
        assert_eq!(r.far_rows, [0], "to employees.id");
        assert!(r.track > s.x + s.w);
    }
    assert_eq!(l.routes[0].start_rows, [1]);
    assert!(l.routes[0].track < l.routes[1].track, "the second loop round the first");

    let mut c = Cat::default();
    c.table(1, "s", "employees", &["id", "badge", "manager_id"]).unique(1, 2);
    c.table(2, "s", "visits", &["id", "badge"]);
    c.fk(1, 3, 1, 1).fk(2, 2, 1, 2);
    let l = lay(&mut c, 1, Density::Keys);
    assert_eq!(l.routes.len(), 1, "only the line from employees.badge");
    assert_eq!(l.mentions.len(), 1);
    assert_eq!(l.cards[START].rows[2].text, "manager_id → employees");
    // Table names: no rows to loop between.
    let (k, g) = Cat::default().table(1, "s", "e", &["id", "parent"]).fk(1, 2, 1, 1).graph();
    let l = layout(&k, &g, 1, Density::Names).expect("a layout");
    assert_eq!((l.routes.len(), l.mentions.len()), (0, 1));
}

/// 150 tables referencing one: the right lane holds every one on one trunk and scrolls; the
/// view follows the focus to the last card and back.
#[test]
fn a_hundred_and_fifty_referencing_tables_scroll() {
    let mut c = Cat::default();
    c.table(1, "s", "hub", &["id", "name"]);
    for i in 0..150 {
        let id = 100 + i;
        c.table(id, "s", &format!("child_{i:03}"), &["id", "hub_id", "note"]);
        c.fk(id, 2, 1, 1);
    }
    let l = lay(&mut c, 1, Density::Keys);
    assert_eq!(l.lanes[2].len(), 150);
    assert!(l.routes.iter().all(|r| r.trunk == l.routes[0].trunk));
    assert!(l.height >= 150 * 5, "{}", l.height);
    let view = (120, 30);
    let mut at = (0, 0);
    for &i in l.lanes[2].iter().chain(l.lanes[2].iter().rev().step_by(7)) {
        at = l.scroll_to(i, view, at);
        let c = &l.cards[i];
        assert!(at.1 <= c.y && c.y + c.h <= at.1 + view.1, "card {i} at {} off view {at:?}", c.y);
        assert!(at.0 <= c.x && c.x + c.w <= at.0 + view.0);
    }
    assert_eq!(l.scroll_to(START, view, at), (0, 0), "back to the top");
    // A view narrower than the layout pans with the focus; a card wider than it shows its left.
    let last = *l.lanes[2].last().expect("cards");
    let narrow = l.scroll_to(last, (30, 10), (0, 0));
    assert!(narrow.0 + 30 >= l.cards[last].x + l.cards[last].w && narrow.0 <= l.cards[last].x);
    assert_eq!(l.scroll_to(START, (5, 2), (40, 40)).0, l.cards[START].x);
}

/// A count the keys could not settle carries the fact that was not read.
#[test]
fn unknown_counts_are_marked() {
    let mut k = KeyCatalog::default();
    k.add_table(1, "s", "a", [(1, "id".to_string()), (2, "b_id".to_string())]);
    k.add_table(2, "s", "b", [(1, "id".to_string())]);
    k.set_key_sets(2, KeySets { primary: Some(vec![1]), unique: Vec::new() });
    let target = LinkTarget::Id { table: 2, columns: vec![1] };
    k.set_links(Links::Read(vec![Link { name: None, table: 1, columns: vec![2], target, state: LinkState::Enforced }]));
    let g = build(&k).expect("links read");
    let l = layout(&k, &g, 1, Density::Keys).expect("a layout");
    check(&l);
    let r = &l.routes[0];
    assert_eq!((r.far_end.label(), r.far_end.unknown), ("0..1", true), "nullability not read");
    assert_eq!((r.start_end.label(), r.start_end.unknown), ("N", true), "the child's keys not read");
}

/// A partition whose column numbers differ from its partitioned table's (a column dropped from
/// the parent before the partition was attached): its own link reaches the root card's row of
/// the same name, at both ends, and a column the root card does not show lights no row.
#[test]
fn partition_columns_reach_the_root_card_by_name() {
    let mut c = Cat::default();
    c.table(1, "s", "events", &["id", "kind", "user_id", "venue_id"]);
    // The partition's `venue_id` is its column 2, the parent's column 4.
    c.table(11, "s", "events_2024", &["id", "venue_id", "kind", "user_id"]);
    c.k.set_partition_of(11, 1);
    c.table(2, "s", "venues", &["id", "name"]);
    c.table(3, "s", "tickets", &["id", "event_kind"]);
    c.unique(11, 3);
    c.fk(11, 2, 2, 1).fk(3, 2, 11, 3);
    let l = lay(&mut c, 1, Density::Keys);
    let s = &l.cards[START];
    let row = |name: &str| s.rows.iter().position(|r| r.text.starts_with(name)).expect("a row");
    let (venues, _) = card(&l, "venues");
    assert_eq!(route(&l, venues).start_rows, [row("venue_id")], "the partition's venue_id");
    let (tickets, _) = card(&l, "tickets");
    assert_eq!(route(&l, tickets).start_rows, [row("kind")], "the partition's kind");
    assert_eq!(l.lit(START).rows.iter().filter(|(c, _)| *c == START).count(), 2);

    // A partition column the partitioned table does not have: no row of the root card.
    let mut c = Cat::default();
    c.table(1, "s", "events", &["id", "kind"]);
    c.table(11, "s", "events_2024", &["id", "kind", "venue_id"]);
    c.k.set_partition_of(11, 1);
    c.table(2, "s", "venues", &["id", "name"]);
    c.fk(11, 3, 2, 1);
    let l = lay(&mut c, 1, Density::Keys);
    let (venues, _) = card(&l, "venues");
    assert!(route(&l, venues).start_rows.is_empty(), "{:?}", route(&l, venues).start_rows);
}
