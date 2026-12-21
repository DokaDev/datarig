use super::*;
use datarig_core::driver::keys::{Collation, KeyKind, KeySets, Link, LinkState, TypesAlike};
use datarig_core::relations::build;
use datarig_core::sql::complete::{Catalog, ColumnInfo, Relation};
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
        self.links.push(Link {
            name: None,
            table: from,
            columns: vec![column],
            target,
            state: LinkState::Enforced,
            types: TypesAlike::BOTH,
        });
        self
    }

    fn named(&mut self, from: u32, column: i16, schema: &str, table: &str, target: &str) -> &mut Self {
        self.k.mark(from, &[column], KeyKind::Foreign);
        let target =
            LinkTarget::Named { schema: schema.into(), table: table.into(), columns: vec![target.to_string()] };
        self.links.push(Link {
            name: None,
            table: from,
            columns: vec![column],
            target,
            state: LinkState::Enforced,
            types: TypesAlike::BOTH,
        });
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
    let l = layout(&k, &g, start, density, Fit::Full, None, None, None).expect("a layout");
    check(&l);
    l
}

fn card<'a>(l: &'a Layout, title: &str) -> (usize, &'a TableCard) {
    l.cards.iter().enumerate().find(|(_, c)| c.title == title).unwrap_or_else(|| panic!("no card {title}"))
}

fn route(l: &Layout, card: usize) -> &Route {
    l.routes.iter().find(|r| r.card == card).expect("a route")
}

/// Each row's name, with the table a reference names after it.
fn texts(c: &TableCard) -> Vec<String> {
    c.rows.iter().map(|r| r.note.as_ref().map_or_else(|| r.text.clone(), |n| format!("{} {n}", r.text))).collect()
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

/// The rows a route's vertical part spans.
fn vertical(r: &Route) -> (usize, usize) {
    (r.points[1].1.min(r.points[2].1), r.points[1].1.max(r.points[2].1))
}

/// The rows the routes of trunk `t` span on their track.
fn trunk_span(l: &Layout, t: usize) -> (usize, usize) {
    let spans = l.routes.iter().filter(|r| r.trunk == t).map(vertical);
    (spans.clone().map(|s| s.0).min().unwrap_or(0), spans.map(|s| s.1).max().unwrap_or(0))
}

/// What every layout keeps: lines meet only where they leave one key of the starting card or
/// share a trunk; two trunks share a column only a blank row or more apart; lines side by side
/// keep a blank column between them; every label has a cell of line between it and its card's
/// border and stays inside its gutter (a cell of line before the track too, but at the far end
/// of the left lane, where it may meet the corner), so none is cut; no line runs through a
/// card, cards do not overlap, every link of the starting table is a line or a stub once, and
/// the lanes hold every card once.
fn check(l: &Layout) {
    for (i, a) in l.routes.iter().enumerate() {
        for b in &l.routes[i + 1..] {
            if a.trunk == b.trunk {
                assert_eq!(a.track, b.track, "one trunk, one track");
                continue;
            }
            if a.track == b.track {
                let (sa, sb) = (trunk_span(l, a.trunk), trunk_span(l, b.trunk));
                assert!(sa.1 + 1 < sb.0 || sb.1 + 1 < sa.0, "two trunks touch on one track:\n{}", picture(l));
            }
            let (va, vb) = (vertical(a), vertical(b));
            if a.track.abs_diff(b.track) == 1 && va.0 < va.1 && vb.0 < vb.1 {
                assert!(va.1 < vb.0 || vb.1 < va.0, "lines side by side touch:\n{}", picture(l));
            }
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
        // The labels: a cell of line, the label, a cell of line at least before the track.
        let near = l.routes.iter().filter(|r| r.trunk == a.trunk).map(|r| r.start_end.width()).max().unwrap_or(0);
        let (p0, p3, far) = (a.points[0].0, a.points[3].0, a.far_end.width());
        let room = match (a.lane, a.card == START) {
            (_, true) => p0 + near.max(far) + 2 <= a.track,
            (Lane::Left, _) => p3 + far < a.track && a.track + near + 2 <= p0,
            _ => p0 + near + 2 <= a.track && a.track + far + 2 <= p3,
        };
        assert!(room, "no room for the labels of {a:?}:\n{}", picture(l));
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
                types: TypesAlike::BOTH,
            });
        }
        let (k, g) = c.graph();
        for (density, fit) in
            [Density::All, Density::Keys, Density::Names].into_iter().flat_map(|d| Fit::ALL.map(|f| (d, f)))
        {
            let l = layout(&k, &g, 1, density, fit, None, None, None).expect("a layout");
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
    assert!(texts(u).contains(&"note → orders".to_string()), "{:?}", texts(u));
    assert!(texts(&l.cards[START]).contains(&"note → users".to_string()));
    let (_, a) = card(&l, "addresses");
    assert!(texts(a).contains(&"user_id → users".to_string()), "between two cards of the view: named, not drawn");
    let (_, items) = card(&l, "order_items");
    assert!(texts(items).contains(&"product_id → products".to_string()), "out of the view");
    assert!(texts(items).contains(&"order_id".to_string()), "the drawn line's row names nothing");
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

/// A card's title and rows are cut in the middle by display width, with `…`: their ends stay.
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
    let title = &other.title;
    assert!(title.starts_with("다른.고") && title.contains('…') && title.ends_with("깁니다"), "{title}");
    let row = &l.cards[START].rows[1].text;
    assert!(row.starts_with("고객") && row.contains('…') && row.ends_with("입니다"), "{row}");
    assert!(text::width(row) <= START_MAX_W - ROW_FRAME, "{row}");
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
    assert_eq!(texts(&l.cards[START])[2], "manager_id → employees");
    // Table names: no rows to loop between.
    let (k, g) = Cat::default().table(1, "s", "e", &["id", "parent"]).fk(1, 2, 1, 1).graph();
    let l = layout(&k, &g, 1, Density::Names, Fit::Full, None, None, None).expect("a layout");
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
    k.set_links(Links::Read(vec![Link {
        name: None,
        table: 1,
        columns: vec![2],
        target,
        state: LinkState::Enforced,
        types: TypesAlike::BOTH,
    }]));
    let g = build(&k).expect("links read");
    let l = layout(&k, &g, 1, Density::Keys, Fit::Full, None, None, None).expect("a layout");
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

/// The types come from the completion catalogue's relation of the same schema and name, right
/// of the names with `?` after a column that may be NULL; a card with none there, and every
/// card once the view gives the types up, shows `?` after the name; then the rows left out are
/// counted in short.
#[test]
fn types_come_from_the_completion_catalogue() {
    let (k, g) = shop().graph();
    let columns = [("id", "bigint"), ("shipping_address_id", "bigint"), ("coupon_code", "character varying")];
    let cat = Catalog {
        schemas: vec!["shop".into()],
        relations: vec![Relation {
            schema: "shop".into(),
            name: "orders".into(),
            is_view: false,
            columns: columns.iter().map(|(c, t)| ColumnInfo::new(*c, *t)).collect(),
        }],
    };
    let slots = |c: &TableCard| c.rows.iter().map(|r| r.slot(c.typed)).collect::<Vec<_>>();
    let l = layout(&k, &g, ORDERS, Density::Keys, Fit::Full, Some(&cat), None, None).expect("a layout");
    check(&l);
    let s = &l.cards[START];
    assert!(s.typed);
    assert_eq!(slots(s)[..4], ["bigint", "", "bigint?", "varchar?"], "user_id is not in the catalogue");
    assert!(!card(&l, "users").1.typed, "no relation of that name: no types");
    // Types too wide for the card: `?` after the name instead.
    let mut wide = cat.clone();
    wide.relations[0].columns[2] = ColumnInfo::new("coupon_code", "character varying(4000)");
    let l = layout(&k, &g, ORDERS, Density::Keys, Fit::Full, Some(&wide), None, None).expect("a layout");
    assert!(!l.cards[START].typed && slots(&l.cards[START])[3] == "?");
    let l = layout(&k, &g, ORDERS, Density::Keys, Fit::NoTypes, Some(&cat), None, None).expect("a layout");
    check(&l);
    assert!(l.cards.iter().all(|c| !c.typed));
    assert_eq!(slots(&l.cards[START])[..4], ["", "", "?", "?"]);
    let short = layout(&k, &g, ORDERS, Density::Keys, Fit::Short, Some(&cat), None, None).expect("a layout");
    check(&short);
    assert!(short.width <= l.width && short.fit == Fit::Short, "{} {}", short.width, l.width);
    assert_eq!((more_text(3, true), more_text(1, false)), ("+3".to_string(), "… 1 more column".to_string()));
}

/// PostgreSQL's long standard type names show in their short forms; others as they are.
#[test]
fn long_type_names_are_shortened() {
    for (long, short) in [
        ("character varying(255)", "varchar(255)"),
        ("character varying", "varchar"),
        ("timestamp with time zone", "timestamptz"),
        ("timestamp(3) without time zone", "timestamp(3)"),
        ("time(6) with time zone", "time(6)tz"),
        ("double precision[]", "float8[]"),
        ("character(2)", "character(2)"),
        ("numeric(12,2)", "numeric(12,2)"),
        ("varchar(20)", "varchar(20)"),
    ] {
        assert_eq!(short_type(long), short, "{long}");
    }
}

/// Neighbouring tracks whose lines are rows apart share a column; lines side by side keep a
/// blank column between them; the gutters leave each label its room.
#[test]
fn the_shop_gutters_follow_the_label_rules() {
    let l = lay(&mut shop(), ORDERS, Density::Keys);
    let track = |t: &str| route(&l, card(&l, t).0).track;
    assert_eq!(track("users"), track("promo.coupons"), "rows apart: one column\n{}", picture(&l));
    assert_eq!(track("promo.coupons"), track("addresses") + 2, "a blank column between");
    let left_w = l.cards[l.lanes[0][0]].w;
    assert_eq!(l.cards[START].x - left_w, 11, "the left gutter");
    let s = &l.cards[START];
    let right = &l.cards[l.lanes[2][0]];
    assert_eq!(right.x - (s.x + s.w), 10, "the right gutter");
}

/// A lane whose types do not fit its cards' usual width widens into the room the view has left;
/// without that room its cards give their types up, all of a lane's together.
#[test]
fn a_lane_widens_for_its_types_when_the_view_has_room() {
    let (k, g) = shop().graph();
    let table = |name: &str, columns: &[(&str, &str)]| Relation {
        schema: "shop".into(),
        name: name.into(),
        is_view: false,
        columns: columns.iter().map(|(c, t)| ColumnInfo::new(*c, *t)).collect(),
    };
    let cat = Catalog {
        schemas: vec!["shop".into()],
        relations: vec![
            table("orders", &[("id", "bigint"), ("coupon_code", "character varying(4000)")]),
            table("payments", &[("id", "bigint"), ("order_id", "bigint")]),
            table("shipments", &[("id", "bigint"), ("order_id", "timestamp(6) with time zone")]),
        ],
    };
    let at = |room: Option<usize>| {
        let l = layout(&k, &g, ORDERS, Density::Keys, Fit::Full, Some(&cat), room, None).expect("a layout");
        check(&l);
        l
    };
    let narrow = at(None);
    assert!(!narrow.cards[START].typed, "varchar(4000)? does not fit the starting card's usual width");
    let (_, payments) = card(&narrow, "payments");
    assert!(!payments.typed, "shipments' type does not fit: the right lane gives its types up together");
    assert_eq!(at(Some(narrow.width)), narrow, "no room left: as without room");
    let wide = at(Some(200));
    assert!(wide.cards[START].typed && wide.cards[START].w > START_MAX_W, "widened for its types");
    assert!(card(&wide, "payments").1.typed && card(&wide, "shipments").1.typed, "the right lane together");
    assert!(wide.width <= 200);
}

const ENTRY: u32 = 30_001;
const BATCH: u32 = 30_002;
const COUNTERPARTY: u32 = 30_003;
const CURRENCY: u32 = 30_004;
const MEMBER: u32 = 30_103;

/// The ledger example: `fin.ledger_entry` references a batch, a counterparty and a currency,
/// whose own foreign keys reach tables the view does not draw (some may be NULL); four tables
/// whose names share a long start reference it.
fn ledger() -> Cat {
    let mut c = Cat::default();
    let s = "fin";
    let entry = ["id", "ledger_batch_id", "counterparty_profile_id", "currency_code", "posted_at", "amount"];
    c.table(ENTRY, s, "ledger_entry", &entry);
    let batch = ["id", "settlement_window_id", "approval_policy_version_id", "created_by_member_id", "opened_at"];
    c.table(BATCH, s, "ledger_batch", &batch).nullable(BATCH, 3).nullable(BATCH, 4);
    let profile = [
        "id",
        "organisation_registration_id",
        "billing_contact_person_id",
        "default_payout_instruction_id",
        "legal_name",
    ];
    c.table(COUNTERPARTY, s, "counterparty_profile", &profile).nullable(COUNTERPARTY, 3).nullable(COUNTERPARTY, 4);
    c.table(CURRENCY, s, "currency", &["code", "name"]);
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
    for (i, tail) in ["review_comment", "review_decision", "review_attachment", "approval_step"].iter().enumerate() {
        let id = 30_010 + i as u32;
        let name = format!("ledger_entry_adjustment_request_{tail}");
        c.table(id, s, &name, &["id", "ledger_entry_id", "reviewer_member_id", "body"]).nullable(id, 3);
        c.fk(id, 2, ENTRY, 1).fk(id, 3, MEMBER, 1);
    }
    c.fk(ENTRY, 2, BATCH, 1).fk(ENTRY, 3, COUNTERPARTY, 1).fk(ENTRY, 4, CURRENCY, 1);
    c.fk(BATCH, 2, 30_101, 1).fk(BATCH, 3, 30_102, 1).fk(BATCH, 4, MEMBER, 1);
    c.fk(COUNTERPARTY, 2, 30_104, 1).fk(COUNTERPARTY, 3, 30_105, 1).fk(COUNTERPARTY, 4, 30_106, 1);
    c
}

/// The view as the Relations tab fits it into `room` columns: the cards give up what each fit
/// says in turn, until one fits or none is left.
fn fitted(c: &mut Cat, start: u32, room: usize) -> Layout {
    let (k, g) = c.graph();
    let mut last = None;
    for fit in Fit::ALL {
        let l = layout(&k, &g, start, Density::Keys, fit, None, Some(room), None).expect("a layout");
        check(&l);
        let fits = l.width <= room;
        last = Some(l);
        if fits {
            break;
        }
    }
    last.expect("a layout")
}

/// The width of each lane (left, start, right): its widest card's.
fn lane_widths(l: &Layout) -> [usize; 3] {
    l.lanes.each_ref().map(|lane| lane.iter().map(|&i| l.cards[i].w).max().unwrap_or(0))
}

/// The columns between the lanes: the layout's width less the lanes'.
fn gutters(l: &Layout) -> usize {
    l.width - lane_widths(l).iter().sum::<usize>()
}

/// Lanes too wide for the view share its width before it pans: the widest give way first, none
/// below its floor (20 columns for a side lane, 24 for the start) and none past what it asks
/// for; when even the floors do not fit, the view pans at them.
#[test]
fn lanes_share_the_width_before_the_view_pans() {
    let natural_l = lay(&mut ledger(), ENTRY, Density::Keys);
    let natural = lane_widths(&natural_l);
    let gutters = gutters(&natural_l);
    let floors = [MIN_W, 24, MIN_W];
    for room in [116, 86, 76] {
        let l = fitted(&mut ledger(), ENTRY, room);
        let w = lane_widths(&l);
        for i in 0..3 {
            assert!(w[i] >= floors[i].min(natural[i]), "{room}: lane {i} below its floor: {w:?}");
            assert!(w[i] <= natural[i], "{room}: lane {i} past its width: {w:?} {natural:?}");
            // A lane that gave way is the widest, give or take a column: no lane gives way for
            // another wider one.
            if w[i] < natural[i] {
                for j in 0..3 {
                    assert!(w[j] <= (w[i] + 1).max(floors[j]), "{room}: lane {i} cut for lane {j}: {w:?}");
                }
            }
        }
        if floors.iter().sum::<usize>() + gutters <= room {
            assert!(!l.pans(room), "{room}: {w:?} in {} columns", l.width);
        } else {
            assert_eq!(w, floors, "{room}: at the floors");
            assert!(l.pans(room));
        }
    }
    assert_eq!(lane_widths(&fitted(&mut ledger(), ENTRY, 116)), natural, "room enough: as they are");
    assert!(lane_widths(&fitted(&mut ledger(), ENTRY, 86)) != natural, "86 columns: the lanes give way");
}

/// A lane narrower than its fair share of the view keeps its width while the others give way.
#[test]
fn a_narrow_lane_keeps_its_width() {
    let narrow = || {
        let mut c = ledger();
        // The start references one table, a narrow one.
        c.links.retain(|l| l.table != ENTRY);
        c.table(30_005, "fin", "fx_rate_snapshot_daily", &["id", "rate"]).fk(ENTRY, 4, 30_005, 1);
        c
    };
    let l = lay(&mut narrow(), ENTRY, Density::Keys);
    let natural = lane_widths(&l);
    assert_eq!(natural[0], TITLE_FRAME + text::width("fx_rate_snapshot_daily"), "{natural:?}");
    let room = gutters(&l) + natural[0] + 2 * (natural[0] + 4);
    let w = lane_widths(&fitted(&mut narrow(), ENTRY, room));
    assert_eq!(w[0], natural[0], "{w:?}");
    assert!(w[1] < natural[1] && w[2] < natural[2], "{w:?} {natural:?}");
    assert_eq!(w.iter().sum::<usize>(), room - gutters(&l), "the lanes take the room: {w:?}");
}

/// A foreign key of a neighbour card that the view draws no line for names its table when
/// the row has room; else it says `→` alone before the name gives way. In a short view the
/// table it names is the first to give way: the card is then as wide as `→` asks for. The
/// starting card's references count towards its width.
#[test]
fn notes_give_way_first_in_a_short_view() {
    let cat = || {
        let mut c = Cat::default();
        c.table(1, "s", "ledger_entry", &["id", "batch_id", "prior_batch_id"]);
        c.table(2, "s", "ledger_batch", &["id", "window_id"]).nullable(2, 2);
        c.table(3, "s", "settlement_window_calendar_definition", &["id"]);
        c.table(4, "s", "adjustment_request", &["id", "entry_id", "cal_id"]);
        c.table(5, "s", "cal", &["id"]);
        c.fk(1, 2, 2, 1).fk(1, 3, 2, 1).fk(2, 2, 3, 1).fk(4, 2, 1, 1).fk(4, 3, 5, 1);
        c
    };
    let wide = lay(&mut cat(), 1, Density::Keys);
    assert_eq!(card(&wide, "ledger_batch").1.w, MAX_W, "room enough: as wide as its note asks, up to its cap");
    let need = MIN_W.max(ROW_FRAME + text::width("window_id → ?"));
    let start = ROW_FRAME + text::width("prior_batch_id → ledger_batch");
    let request = TITLE_FRAME + text::width("adjustment_request");
    let l = fitted(&mut cat(), 1, gutters(&wide) + need + start + request);
    assert!(!l.pans(l.width));
    let (_, batch) = card(&l, "ledger_batch");
    assert_eq!(texts(batch)[1], "window_id →");
    assert_eq!(batch.rows[1].slot(false), "→ ?");
    assert_eq!(batch.w, need, "the note gives way first");
    let (_, request) = card(&l, "adjustment_request");
    assert_eq!(texts(request)[2], "cal_id → cal", "room for it: in full");
    let s = &l.cards[START];
    assert_eq!(texts(s)[2], "prior_batch_id → ledger_batch");
    assert_eq!(s.w, start, "the start's note counts towards its width");
}

/// Tables whose names share a long start keep the ends that tell them apart.
#[test]
fn names_that_share_a_start_read_apart() {
    for l in [lay(&mut ledger(), ENTRY, Density::Keys), fitted(&mut ledger(), ENTRY, 86)] {
        let titles: Vec<&str> = l.lanes[2].iter().map(|&i| l.cards[i].title.as_str()).collect();
        assert_eq!(titles.len(), 4);
        for (i, a) in titles.iter().enumerate() {
            assert!(a.starts_with("ledger_") && a.contains('…'), "{a}");
            for b in &titles[i + 1..] {
                assert_ne!(a, b, "{titles:?}");
            }
        }
    }
}

/// The focused card names the tables its foreign keys reference, cut in the middle, in the
/// width it has without the focus: nothing moves as the focus walks.
#[test]
fn the_focused_card_names_its_references_in_its_own_width() {
    let (k, g) = ledger().graph();
    let at = |focus| {
        let l = layout(&k, &g, ENTRY, Density::Keys, Fit::Short, None, Some(86), focus).expect("a layout");
        check(&l);
        l
    };
    let plain = at(None);
    let (batch, _) = card(&plain, "ledger_batch");
    let focused = at(Some(plain.cards[batch].node));
    let place = |l: &Layout| l.cards.iter().map(|c| (c.x, c.y, c.w, c.h)).collect::<Vec<_>>();
    assert_eq!((place(&focused), focused.width), (place(&plain), plain.width), "the focus moves nothing");
    assert_eq!(plain.cards[batch].rows[1].note.as_deref(), Some("→"));
    let c = &focused.cards[batch];
    let note = c.rows[1].note.clone().unwrap_or_default();
    assert!(note.starts_with("→ s") && note.contains('…') && note.ends_with('w'), "{note}");
    for r in &c.rows {
        let slot = text::width(&r.slot(c.typed));
        assert!(text::width(&r.text) + 1 + slot <= c.w - ROW_FRAME, "{} {}", r.text, r.slot(c.typed));
    }
}

/// At minimum width, a focused card preserves both ends of ascii referenced table
/// names for nullable and non-nullable columns.
#[test]
fn the_focused_card_names_its_references_at_minimum_width() {
    let (k, g) = ledger().graph();

    let (focused, _, _, _) = layout_in(
        &k,
        &g,
        ENTRY,
        Density::Keys,
        Fit::Short,
        None,
        [MIN_W, START_MIN_W, MIN_W],
        Some(Node::Table(BATCH)),
    )
    .expect("a layout");

    check(&focused);

    let (_, batch) = card(&focused, "ledger_batch");
    assert_eq!(batch.w, MIN_W);

    // Nullable column
    assert!(batch.rows[2].nullable());

    let note = batch.rows[2].note.clone().unwrap_or_default();
    assert!(note.starts_with("→ a") && note.contains('…') && note.ends_with('n'), "{note}");

    // Non-nullable column
    assert!(!batch.rows[1].nullable());

    let note = batch.rows[1].note.clone().unwrap_or_default();
    assert!(note.starts_with("→ s") && note.contains('…') && note.ends_with('w'), "{note}");

    for r in &batch.rows {
        let slot = text::width(&r.slot(batch.typed));
        assert!(text::width(&r.text) + 1 + slot <= batch.w - ROW_FRAME, "{} {}", r.text, r.slot(batch.typed));
    }

    // Unfocused cards do not show referenced table name
    let (plain, _, _, _) =
        layout_in(&k, &g, ENTRY, Density::Keys, Fit::Short, None, [MIN_W, START_MIN_W, MIN_W], None).expect("a layout");

    check(&plain);

    let (_, batch) = card(&plain, "ledger_batch");
    assert_eq!(batch.rows[2].note.as_deref(), Some("→"));
}

/// For a column name and referenced table name containing wide characters,
/// when at minimum width, the focused card preserves at least the first character of
/// the column name for wide characters. If the referenced table is shown, it shows
/// at least the first and last characters of the reference.
#[test]
fn the_focused_card_preserves_wide_character_names_at_minimum_width() {
    let mut c = Cat::default();

    c.table(1, "s", "start", &["id"]);
    c.table(2, "s", "参照元", &["id", "参照する列の長い名前", "start_id", "warehouse_id"]).nullable(2, 2);
    c.table(3, "s", "参照先の長い表名", &["id"]);

    c.fk(2, 2, 3, 1);
    c.fk(2, 3, 1, 1);
    c.fk(2, 4, 3, 1);

    let (k, g) = c.graph();

    let (focused, _, _, _) =
        layout_in(&k, &g, 1, Density::Keys, Fit::Short, None, [MIN_W, START_MIN_W, MIN_W], Some(Node::Table(2)))
            .expect("a layout");

    check(&focused);

    let (_, card_focused) = card(&focused, "参照元");
    assert_eq!(card_focused.w, MIN_W);

    let row = &card_focused.rows[1];

    assert!(row.text.starts_with('参'), "{}", row.text);
    assert!(row.text.ends_with('前'), "{}", row.text);

    let note = row.note.as_deref().expect("foreign key note");

    if note != ARROW {
        assert!(note.starts_with("→ 参"), "{note}");
        assert!(note.ends_with('名'), "{note}");
    }

    // A narrow column name leaves room for both ends of the wide table name.
    assert_eq!(texts(card_focused)[3], "w… → 参…名");

    for r in &card_focused.rows {
        let slot = text::width(&r.slot(card_focused.typed));
        assert!(
            text::width(&r.text) + 1 + slot <= card_focused.w - ROW_FRAME,
            "{} {}",
            r.text,
            r.slot(card_focused.typed)
        );
    }
}

/// The rows of the card of `refs`, `w` columns wide and focused or not, as they read: a table of
/// nullable foreign keys, each a column and the table it references.
fn reference_rows(refs: &[(&str, &str)], w: usize, focused: bool) -> Vec<String> {
    let mut c = Cat::default();
    c.table(1, "s", "start", &["id"]);
    let columns: Vec<&str> = ["id", "start_id"].into_iter().chain(refs.iter().map(|r| r.0)).collect();
    c.table(2, "s", "refs", &columns).fk(2, 2, 1, 1);
    let mut tables: Vec<&str> = Vec::new();
    for (i, &(_, table)) in refs.iter().enumerate() {
        let at = tables.iter().position(|t| *t == table).unwrap_or_else(|| {
            tables.push(table);
            c.table(2 + tables.len() as u32, "s", table, &["id"]);
            tables.len() - 1
        });
        let column = i as i16 + 3;
        c.nullable(2, column).fk(2, column, at as u32 + 3, 1);
    }
    let (k, g) = c.graph();
    let focus = focused.then_some(Node::Table(2));
    let (l, _, _, _) =
        layout_in(&k, &g, 1, Density::Keys, Fit::Short, None, [w, START_MIN_W, w], focus).expect("a layout");
    check(&l);
    let (_, card) = card(&l, "refs");
    assert_eq!(card.w, w);
    let rows: Vec<String> = card.rows[2..].iter().map(|r| format!("{} {}", r.text, r.slot(card.typed))).collect();
    for r in &rows {
        assert!(text::width(r) <= w - ROW_FRAME, "{r}");
    }
    rows
}

/// Two foreign keys of a narrow focused card that would read the same give up the table's name
/// for more of their own; the rows beside them keep theirs.
#[test]
fn references_of_a_narrow_focused_card_read_apart() {
    let refs = [("created_by_id", "users"), ("closed_by_id", "users"), ("batch_id", "batches")];
    let at = |w| reference_rows(&refs, w, true);
    assert_eq!(at(20), ["cre…id → ?", "clo…id → ?", "b… → b…s ?"]);
    assert_eq!(at(21), ["cre…_id → ?", "clo…_id → ?", "b…d → b…s ?"]);
    assert_eq!(at(22), ["cr…d → u…s ?", "cl…d → u…s ?", "ba…d → b…s ?"], "apart already: as they are");
    // Names alike in all the row has room for keep the table.
    let alike = [("created_by_id", "users"), ("cre_other_id", "users")];
    assert_eq!(reference_rows(&alike, 20, true), ["c… → u…s ?"; 2]);
    // One that reads apart without its table leaves the others theirs.
    let three = [("created_by_id", "users"), ("cre_other_id", "users"), ("closed_by_id", "users")];
    assert_eq!(reference_rows(&three, 20, true), ["c… → u…s ?", "c… → u…s ?", "clo…id → ?"]);
    // Wider cards whose names are cut alike too, up to the width where the table keeps its place.
    let alike = [("created_by_id", "users"), ("created_at_id", "users")];
    for w in 24..=NARROW_W {
        let rows = reference_rows(&alike, w, true);
        assert_ne!(rows[0], rows[1], "{w}");
    }
}

/// A table name that starts with narrow characters and ends with a wide one shows both its ends
/// on a focused card, in the four columns they take.
#[test]
fn a_table_name_of_mixed_widths_shows_both_ends() {
    let refs = [("batch_id", "ab参照先名")];
    assert_eq!(reference_rows(&refs, 21, true), ["b… → a…名 ?"]);
    assert_eq!(reference_rows(&refs, 22, true), ["b…d → a…名 ?"]);
    // Its last character takes a column from the column's name: not when that makes two rows alike.
    let two = [("created_by_id", "ab参照先名"), ("closed_by_id", "ab参照先名")];
    assert_eq!(reference_rows(&two, 22, true), ["cr…d → ab… ?", "cl…d → ab… ?"]);
}

/// A lane sharing a narrow view keeps the width a card of a table the keys do not hold needs,
/// its bottom border saying why in words.
#[test]
fn a_stub_keeps_its_width_when_the_lanes_share() {
    let l = fitted(&mut shop(), ORDERS, 40);
    assert!(l.pans(40));
    assert_eq!(lane_widths(&l), [STUB_MIN_W, 24, MIN_W]);
    assert_eq!(card(&l, "promo.coupons").1.w, STUB_MIN_W);
}

/// With room to spare, a neighbour card is as wide as the tables its foreign keys reference
/// ask for, up to its lane's usual width: the notes give way only when the view is short.
#[test]
fn a_wide_view_keeps_the_references_of_neighbours() {
    for l in [lay(&mut shop(), ORDERS, Density::Keys), fitted(&mut shop(), ORDERS, 116)] {
        let (_, items) = card(&l, "order_items");
        assert!(texts(items).contains(&"product_id → products".to_string()), "{:?}", texts(items));
    }
}

/// In Table names too, a lane sharing a narrow view keeps the width a card of a table the keys
/// do not hold needs: its bottom border still says why in words.
#[test]
fn a_stub_keeps_its_width_in_table_names() {
    let (k, g) = shop().graph();
    let room = 30;
    let mut last = None;
    for fit in Fit::ALL {
        let l = layout(&k, &g, ORDERS, Density::Names, fit, None, Some(room), None).expect("a layout");
        check(&l);
        let fits = l.width <= room;
        last = Some(l);
        if fits {
            break;
        }
    }
    let l = last.expect("a layout");
    assert_eq!(card(&l, "promo.coupons").1.w, STUB_MIN_W, "{:?}", lane_widths(&l));
}

/// Free room for types goes to the smallest ask first, each when it fits what is left: a larger
/// ask never takes the room a smaller one could have had.
#[test]
fn free_room_for_types_goes_to_the_smallest_ask_first() {
    let caps = [MAX_W, START_MAX_W, MAX_W];
    let sum = caps.iter().sum::<usize>();
    // 10 columns free; the left lane asks 6, the right 7.
    let wants = [MAX_W + 6, 0, MAX_W + 7];
    assert_eq!(widen(caps, caps, wants, sum + 10), Some([MAX_W + 6, START_MAX_W, MAX_W]));
    assert_eq!(widen(caps, caps, wants, sum + 13), Some([MAX_W + 6, START_MAX_W, MAX_W + 7]), "both fit");
    assert_eq!(widen(caps, caps, wants, sum + 5), None, "neither fits");
}

/// The pointer over a line lights its routes, the rows of their columns at both ends and both
/// cards, and nothing else: a single line as focus on its card would (here it has no stubs);
/// the lines of a trunk each.
#[test]
fn lit_routes_lights_the_lines_under_the_pointer() {
    let l = lay(&mut shop(), ORDERS, Density::Keys);
    let sorted = |mut v: Vec<usize>| {
        v.sort_unstable();
        v
    };
    let (users, _) = card(&l, "users");
    let one = l.routes.iter().position(|r| r.card == users).expect("a line to users");
    let lit = l.lit_routes(&[one]);
    let focus = l.lit(users);
    assert_eq!(lit.routes, [one]);
    assert_eq!(sorted(lit.cards.clone()), sorted(focus.cards.clone()));
    assert_eq!(lit.rows, focus.rows);
    assert!(lit.mentions.is_empty());
    let trunk: Vec<usize> = ["order_items", "payments", "shipments"]
        .iter()
        .map(|t| l.routes.iter().position(|r| r.card == card(&l, t).0).expect("a line"))
        .collect();
    assert!(trunk.iter().all(|&i| l.routes[i].trunk == l.routes[trunk[0]].trunk), "one trunk");
    let lit = l.lit_routes(&trunk);
    assert_eq!(lit.routes, trunk);
    let far: Vec<usize> = trunk.iter().map(|&i| l.routes[i].card).collect();
    assert_eq!(sorted(lit.cards.clone()), sorted([vec![START], far.clone()].concat()));
    for &i in &trunk {
        let r = &l.routes[i];
        assert!(r.start_rows.iter().all(|&row| lit.rows.contains(&(START, row))));
        assert!(r.far_rows.iter().all(|&row| lit.rows.contains(&(r.card, row))));
    }
    let others = l.routes.iter().enumerate().filter(|(i, _)| !trunk.contains(i));
    for (_, r) in others {
        assert!(r.far_rows.iter().all(|&row| !lit.rows.contains(&(r.card, row))), "another line's rows");
    }
}
