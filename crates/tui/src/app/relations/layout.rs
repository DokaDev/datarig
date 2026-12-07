//! The first view of a Relations tab on a grid of cells, before anything is drawn: the
//! starting table's card in the centre, the cards of the tables it references in the left
//! lane, those of the tables that reference it in the right lane, and the lines between the
//! starting card and the others, routed through the gutter between the lanes.
//!
//! Lines are the starting table's links, one per other card. Any further link between the
//! starting table and a card (a second foreign key to it, or its own key back to the starting
//! table) is a labelled stub: the row of the link's columns names the other end, as the rows
//! of a card's other foreign keys do. A self-reference is a loop on the right of the starting
//! card.
//!
//! No two lines cross. The cards of a lane stack in the order of the starting card's rows their
//! lines leave from, so the lines keep their order. In each gutter the lines leaving for a lower
//! row take the outer tracks (the higher the row they leave, the further out) and the lines
//! going up take the inner ones (the higher the row, the further in). Lines that leave from one
//! row (they reach the same key of the starting table) share a trunk.
//!
//! The layout is linear in the columns of its cards and the links of its tables: the cards of a
//! lane are put in order by bucketing them on the row their line leaves from, and stacked in
//! one pass; the tracks follow the same order.

use crate::text;
use datarig_core::driver::keys::{KeyCatalog, KeyMarks, Link, LinkTarget, Links, TableKeys};
use datarig_core::relations::{Card as Count, Graph, Multiplicity, Node, Stub};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

/// The starting table's card is the first of [`Layout::cards`].
pub const START: usize = 0;
/// The room at each end of a line for its label (`1`, `N`, `0..1`).
pub const LABEL_W: usize = 4;
/// Blank rows between two cards of a lane.
pub const GAP: usize = 1;
/// The widest card of a lane of other tables, and the widest starting card.
pub const MAX_W: usize = 32;
pub const START_MAX_W: usize = 40;
/// The narrowest card with column rows, and in Table names density.
const MIN_W: usize = 20;
const NAMES_MIN_W: usize = 8;
/// The key marks of a row: `PK FK` (a primary key column is unique already, so two at most).
pub const MARKS_W: usize = 5;
/// A row's cells besides its text: the borders, a space each side, the marks and a space.
pub const ROW_FRAME: usize = 2 + 1 + MARKS_W + 1 + 1;
/// A title's cells besides its text: the corners, a space each side and one cell of border.
pub const TITLE_FRAME: usize = 5;

/// Which columns the cards show (`c` cycles them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    /// Every column.
    All,
    /// Primary, foreign and unique key columns and those a line reaches, then how many more;
    /// the starting card keeps every column.
    #[default]
    Keys,
    /// The table names alone: a card has no column rows, and its lines reach its one line
    /// inside the borders.
    Names,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// The tables the starting table references.
    Left,
    Centre,
    /// The tables that reference it.
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// A column of the card's table: its number, its keys and whether it may be NULL (`None`:
    /// not read).
    Column { number: i16, marks: KeyMarks, not_null: Option<bool> },
    /// A column a stub's link names (`?` when the server gave only its number).
    Named,
    /// This many columns left out.
    More(usize),
}

/// One row of a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    /// The column's name, and for a foreign key the view draws no line for, ` → ` and the
    /// table it references; cut to the card by display width with `…`. Empty for
    /// [`RowKind::More`], whose words are the view's.
    pub text: String,
    /// The column's type, right-aligned by the view: the keys carry none, so the slot stays
    /// empty.
    pub type_name: Option<String>,
}

/// A table's card and where it sits: `x`, `y` its top left cell, `w`, `h` its size with the
/// borders. Its rows are the lines `y + 1` on ([`TableCard::row_y`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableCard {
    pub node: Node,
    pub lane: Lane,
    /// The table's name, with its schema when that is not the starting table's; cut by
    /// display width. Empty for a table the server named only by its id.
    pub title: String,
    /// A table a link names that the keys do not hold (drawn dashed).
    pub stub: Option<Stub>,
    pub rows: Vec<Row>,
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl TableCard {
    /// The line of row `i` (row 0 also when the card has no rows).
    pub fn row_y(&self, i: usize) -> usize {
        self.y + 1 + i
    }
}

/// One end of a line: how many rows of its table there are for one row of the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub count: Count,
    /// A fact the count rests on was not read: the count is the weakest the facts allow.
    pub unknown: bool,
}

impl End {
    /// `1`, `0..1` or `N`.
    pub fn label(&self) -> &'static str {
        match self.count {
            Count::One => "1",
            Count::ZeroOrOne => "0..1",
            Count::Many => "N",
        }
    }

    fn parent(m: &Multiplicity) -> Self {
        End { count: m.parent, unknown: m.unknown.nullability || m.unknown.parent_keys }
    }

    fn child(m: &Multiplicity) -> Self {
        End { count: m.child, unknown: m.unknown.child_keys || m.unknown.comparison }
    }
}

/// A line between the starting card and another card (or itself: a loop).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// The graph's edge.
    pub edge: usize,
    pub lane: Lane,
    /// The other card ([`START`] for a loop).
    pub card: usize,
    /// Routes of one trunk share their track from the starting card's row.
    pub trunk: usize,
    /// The column of the line's vertical part.
    pub track: usize,
    /// The cell beside the starting card, the two corners on the track, and the cell beside the
    /// other card (beside the starting card again for a loop).
    pub points: [(usize, usize); 4],
    /// The end at the starting card (a loop: its referencing columns), and the other end.
    pub start_end: End,
    pub far_end: End,
    /// The rows of the link's columns at each end.
    pub start_rows: Vec<usize>,
    pub far_rows: Vec<usize>,
    pub multiplicity: Multiplicity,
}

/// A link of the starting table drawn as a labelled stub: the row of its columns on the
/// referencing card names the card it references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub edge: usize,
    /// The referencing card and the rows of the link's columns on it.
    pub card: usize,
    pub rows: Vec<usize>,
    /// The referenced card and the rows of the columns the link names on it.
    pub other: usize,
    pub other_rows: Vec<usize>,
}

/// What focus on a card lights: the card and the cards at the other ends of its lines, those
/// lines and stubs, and the rows of their columns at both ends (card, row).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lit {
    pub cards: Vec<usize>,
    pub routes: Vec<usize>,
    pub mentions: Vec<usize>,
    pub rows: Vec<(usize, usize)>,
}

/// The first view laid out: its cards, lines and stubs, and its size in cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub cards: Vec<TableCard>,
    pub routes: Vec<Route>,
    pub mentions: Vec<Mention>,
    /// The cards focus walks, lane by lane (left, centre, right), each top to bottom.
    pub lanes: [Vec<usize>; 3],
    pub width: usize,
    pub height: usize,
}

impl Layout {
    /// The view is narrower than the layout: it pans with the focus.
    pub fn pans(&self, view_width: usize) -> bool {
        self.width > view_width
    }

    /// The offset of a view of `view` cells, now at `at`, that shows card `card`: the least
    /// move from `at`, the card's top left first when the card is larger than the view.
    pub fn scroll_to(&self, card: usize, view: (usize, usize), at: (usize, usize)) -> (usize, usize) {
        let Some(c) = self.cards.get(card) else { return at };
        let axis = |pos: usize, len: usize, view: usize, at: usize, total: usize| {
            let mut o = at.min(total.saturating_sub(view));
            if pos + len > o + view {
                o = (pos + len).saturating_sub(view);
            }
            o.min(pos)
        };
        (axis(c.x, c.w, view.0, at.0, self.width), axis(c.y, c.h, view.1, at.1, self.height))
    }

    /// What focus on card `card` lights; on the starting card, every line and stub.
    pub fn lit(&self, card: usize) -> Lit {
        let mut lit = Lit { cards: vec![card], ..Lit::default() };
        let add = |lit: &mut Lit, other: usize| {
            if !lit.cards.contains(&other) {
                lit.cards.push(other);
            }
        };
        for (i, r) in self.routes.iter().enumerate() {
            if card == START || r.card == card {
                lit.routes.push(i);
                lit.rows.extend(r.start_rows.iter().map(|&row| (START, row)));
                lit.rows.extend(r.far_rows.iter().map(|&row| (r.card, row)));
                add(&mut lit, if card == START { r.card } else { START });
            }
        }
        for (i, m) in self.mentions.iter().enumerate() {
            if card == START || m.card == card || m.other == card {
                lit.mentions.push(i);
                lit.rows.extend(m.rows.iter().map(|&row| (m.card, row)));
                lit.rows.extend(m.other_rows.iter().map(|&row| (m.other, row)));
                add(&mut lit, if m.card == card { m.other } else { m.card });
            }
        }
        lit
    }
}

/// A card being built: where its line leaves the starting card, and its rows by column.
struct Draft {
    card: TableCard,
    /// The row of the starting card its line leaves from, and the row of its own the line
    /// reaches.
    start_row: usize,
    far_row: usize,
    edge: usize,
    index: HashMap<i16, usize>,
}

/// The first view from table `start` (or the partitioned table it is a partition of) in
/// `density`; `None` when the keys hold no such table or their links were not read.
pub fn layout(k: &KeyCatalog, g: &Graph, start: u32, density: Density) -> Option<Layout> {
    let Links::Read(links) = k.links() else { return None };
    let centre = g.node_of(start);
    let Node::Table(cid) = centre else { return None };
    let ct = k.table(cid)?;
    let edges = g.edges();
    let n = g.neighbourhood(cid);
    // Each other card's line is its first link; the rest are stubs.
    let mut lane_of: HashMap<Node, Lane> = HashMap::new();
    let (mut left, mut right, mut loops, mut stubbed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for &e in &n.outgoing {
        let to = edges[e].to;
        if to == centre {
            loops.push(e);
        } else if lane_of.insert(to, Lane::Left).is_none() {
            left.push(e);
        } else {
            stubbed.push(e);
        }
    }
    for &e in &n.incoming {
        let from = edges[e].from;
        match lane_of.entry(from) {
            Entry::Occupied(_) => stubbed.push(e),
            Entry::Vacant(v) => {
                v.insert(Lane::Right);
                right.push(e);
            }
        }
    }
    let start_schema = ct.schema.as_str();
    let name = |node: Node| node_name(k, g, node, start_schema);
    // An edge's columns on the cards of its ends: the child's, and the parent's it references.
    let child_columns = |e: usize| {
        let link = &links[edges[e].link];
        columns_on(k, Some(link.table), edges[e].from, &link.columns)
    };
    let parent_columns = |e: usize| {
        let target = edges[e].target_columns.as_deref().unwrap_or_default();
        columns_on(k, target_table(k, &links[edges[e].link]), edges[e].to, target)
    };

    let (rows, index) = table_rows(ct, density, true, &[]);
    let mut start_card = TableCard {
        node: centre,
        lane: Lane::Centre,
        title: ct.name.clone(),
        stub: None,
        rows,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };
    let first_row = |index: &HashMap<i16, usize>, columns: &[i16]| first(index, columns).unwrap_or(0);
    // The starting card's row of each line, and the cards of each lane in the order of it.
    let drafts = |lane: Lane, list: &[usize]| -> Vec<Draft> {
        let mut buckets: Vec<Vec<Draft>> = (0..start_card.rows.len().max(1)).map(|_| Vec::new()).collect();
        for &e in list {
            let edge = &edges[e];
            let link = &links[edge.link];
            let (child, parent) = (child_columns(e), parent_columns(e));
            let (node, own, at_start) = match lane {
                Lane::Left => (edge.to, parent, child),
                _ => (edge.from, child, parent),
            };
            // The columns a stub's link names, when it names them (the referenced side's).
            let named = match (&link.target, lane) {
                (LinkTarget::Named { columns, .. }, Lane::Left) => columns.clone(),
                _ => vec!["?".to_string()],
            };
            let (mut card, own_index) = draft(k, g, node, density, &own, named, &name);
            card.lane = lane;
            let start_row = first_row(&index, &at_start);
            let far_row = first_row(&own_index, &own);
            buckets[start_row].push(Draft { card, start_row, far_row, edge: e, index: own_index });
        }
        buckets.into_iter().flatten().collect()
    };
    let mut left = drafts(Lane::Left, &left);
    let mut right = drafts(Lane::Right, &right);

    // Loops: drawn on the innermost right tracks when no other line leaving from the right
    // of the starting card, nor a loop inside it, meets them; else stubs.
    let right_rows: Vec<usize> = right.iter().map(|d| d.start_row).collect();
    let mut drawn_loops: Vec<(usize, usize, usize)> = Vec::new();
    for &e in &loops {
        let edge = &edges[e];
        let (a, b) = match edge.target_columns {
            Some(_) if density != Density::Names => {
                (first_row(&index, &child_columns(e)), first_row(&index, &parent_columns(e)))
            }
            _ => (0, 0),
        };
        let (lo, hi) = (a.min(b), a.max(b));
        let inside = |y: usize, lo: usize, hi: usize| lo < y && y < hi;
        let free = a != b
            && right_rows.iter().all(|&y| y == b || !(lo..=hi).contains(&y))
            && drawn_loops.iter().all(|&(_, a2, b2)| {
                let (lo2, hi2) = (a2.min(b2), a2.max(b2));
                !inside(a, lo2, hi2) && !inside(b, lo2, hi2) && a != a2 && a != b2 && b != a2
            });
        if free {
            drawn_loops.push((e, a, b));
        } else {
            stubbed.push(e);
        }
    }
    stubbed.sort_unstable();

    // The rows of foreign keys the view draws no line for name what they reference.
    let drawn: HashSet<usize> =
        left.iter().chain(&right).map(|d| d.edge).chain(drawn_loops.iter().map(|l| l.0)).collect();
    let is_drawn = |e: usize| drawn.contains(&e);
    let mentioned = |card: &mut TableCard, index: &HashMap<i16, usize>, out: &[usize]| {
        for &e in out.iter().filter(|e| !is_drawn(**e)) {
            let edge = &edges[e];
            if let Some(i) = first(index, &child_columns(e))
                && let Some(row) = card.rows.get_mut(i)
                && !row.text.contains(" → ")
            {
                row.text = format!("{} → {}", row.text, name(edge.to));
            }
        }
    };
    mentioned(&mut start_card, &index, &n.outgoing);
    for d in left.iter_mut().chain(right.iter_mut()) {
        let node = d.card.node;
        mentioned(&mut d.card, &d.index, g.outgoing(node));
    }

    // Sizes: each lane as wide as its widest card.
    let fit = |cards: &mut [&mut TableCard], max: usize| -> usize {
        let w = cards.iter().map(|c| natural_width(c, density)).max().unwrap_or(0).min(max);
        for c in cards.iter_mut() {
            cut(c, w);
        }
        w
    };
    let start_w = fit(&mut [&mut start_card], START_MAX_W);
    let left_w = fit(&mut left.iter_mut().map(|d| &mut d.card).collect::<Vec<_>>(), MAX_W);
    let right_w = fit(&mut right.iter_mut().map(|d| &mut d.card).collect::<Vec<_>>(), MAX_W);

    // Each lane stacks from the starting card's top down; its lines climb or fall to it.
    for lane in [&mut left, &mut right] {
        let mut free = 0;
        for d in lane.iter_mut() {
            d.card.y = free;
            free = d.card.y + d.card.h + GAP;
        }
    }

    // Tracks, outer first: the trunks going down by the row they leave, then those going up from
    // the lowest row.
    let left_tracks = tracks(&left);
    let right_tracks = tracks(&right);
    let left_gutter = if left.is_empty() { 0 } else { 2 * LABEL_W + left_tracks.len() };
    let inner = drawn_loops.len() + right_tracks.len();
    let right_gutter = if inner == 0 { 0 } else { 2 * LABEL_W + inner };
    start_card.x = left_w + left_gutter;
    start_card.w = start_w;
    let start_right = start_card.x + start_w;
    let right_x = start_right + right_gutter;
    for d in &mut left {
        d.card.x = 0;
        d.card.w = left_w;
    }
    for d in &mut right {
        d.card.x = right_x;
        d.card.w = right_w;
    }

    let mut cards = vec![start_card];
    let mut routes = Vec::new();
    let mut card_of: HashMap<Node, usize> = HashMap::from([(centre, START)]);
    let mut indexes = vec![index];
    let mut lanes: [Vec<usize>; 3] = [Vec::new(), vec![START], Vec::new()];
    // The left tracks run from the lane outwards in; the right ones from the starting card out,
    // after the loops.
    let mut trunk_base = 0;
    for (lane, list, parts) in [(Lane::Left, left, &left_tracks), (Lane::Right, right, &right_tracks)] {
        let (slot, count) = (if lane == Lane::Left { 0 } else { 2 }, parts.len());
        let mut part_of = vec![0; list.len()];
        for (part, cards) in parts.iter().enumerate() {
            for &i in cards {
                part_of[i] = part;
            }
        }
        for (i, d) in list.into_iter().enumerate() {
            let at = cards.len();
            let part = part_of[i];
            let (x, trunk) = match lane {
                Lane::Left => (left_w + LABEL_W + part, trunk_base + part),
                _ => (start_right + LABEL_W + drawn_loops.len() + count - 1 - part, trunk_base + part),
            };
            let edge = &edges[d.edge];
            let (ys, yn) = (cards[START].row_y(d.start_row), d.card.row_y(d.far_row));
            let (near, far) = match lane {
                Lane::Left => (cards[START].x - 1, d.card.x + d.card.w),
                _ => (start_right, d.card.x - 1),
            };
            let (child, parent) = (child_columns(d.edge), parent_columns(d.edge));
            let (start_cols, far_cols, start_end, far_end) = match lane {
                Lane::Left => (child, parent, End::child(&edge.multiplicity), End::parent(&edge.multiplicity)),
                _ => (parent, child, End::parent(&edge.multiplicity), End::child(&edge.multiplicity)),
            };
            routes.push(Route {
                edge: d.edge,
                lane,
                card: at,
                trunk,
                track: x,
                points: [(near, ys), (x, ys), (x, yn), (far, yn)],
                start_end,
                far_end,
                start_rows: rows_of(&indexes[START], &start_cols),
                far_rows: rows_of(&d.index, &far_cols),
                multiplicity: edge.multiplicity,
            });
            card_of.insert(d.card.node, at);
            lanes[slot].push(at);
            cards.push(d.card);
            indexes.push(d.index);
        }
        trunk_base += count;
    }
    for (i, &(e, a, b)) in drawn_loops.iter().enumerate() {
        let edge = &edges[e];
        let x = start_right + LABEL_W + i;
        let (ya, yb) = (cards[START].row_y(a), cards[START].row_y(b));
        routes.push(Route {
            edge: e,
            lane: Lane::Right,
            card: START,
            trunk: trunk_base + i,
            track: x,
            points: [(start_right, ya), (x, ya), (x, yb), (start_right, yb)],
            start_end: End::child(&edge.multiplicity),
            far_end: End::parent(&edge.multiplicity),
            start_rows: rows_of(&indexes[START], &child_columns(e)),
            far_rows: rows_of(&indexes[START], &parent_columns(e)),
            multiplicity: edge.multiplicity,
        });
    }
    let mentions = stubbed
        .into_iter()
        .filter_map(|e| {
            let edge = &edges[e];
            let (card, other) = (*card_of.get(&edge.from)?, *card_of.get(&edge.to)?);
            Some(Mention {
                edge: e,
                card,
                rows: rows_of(&indexes[card], &child_columns(e)),
                other,
                other_rows: rows_of(&indexes[other], &parent_columns(e)),
            })
        })
        .collect();
    let width = cards.iter().map(|c| c.x + c.w).max().unwrap_or(0).max(start_right + right_gutter);
    let height = cards.iter().map(|c| c.y + c.h).max().unwrap_or(0);
    Some(Layout { cards, routes, mentions, lanes, width, height })
}

/// The tracks of a lane's lines, outer first, each the lane's cards (by place) whose lines
/// share it. The cards come in the order of the rows their lines leave from, so the lines
/// leaving from one row are a run; a run's lines going down (and those level with it, when it
/// has some going down) share one track, its lines going up another.
fn tracks(lane: &[Draft]) -> Vec<Vec<usize>> {
    let (mut down, mut up) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < lane.len() {
        let row = lane[i].start_row;
        let end = i + lane[i..].iter().take_while(|d| d.start_row == row).count();
        // How far the line climbs from the starting card's row to the card's.
        let rise = |d: &Draft| (1 + d.start_row) as isize - (d.card.y + 1 + d.far_row) as isize;
        let (mut downs, mut ups, mut level) = (Vec::new(), Vec::new(), Vec::new());
        for (j, d) in lane.iter().enumerate().take(end).skip(i) {
            match rise(d) {
                ..0 => downs.push(j),
                0 => level.push(j),
                _ => ups.push(j),
            }
        }
        if !downs.is_empty() || ups.is_empty() {
            downs.append(&mut level);
        } else {
            ups.append(&mut level);
        }
        if !downs.is_empty() {
            down.push(downs);
        }
        if !ups.is_empty() {
            up.push(ups);
        }
        i = end;
    }
    up.reverse();
    down.append(&mut up);
    down
}

/// The card of `node`, whose columns a line reaches are `own` (a stub's are `named`), with
/// its rows by column.
fn draft(
    k: &KeyCatalog,
    g: &Graph,
    node: Node,
    density: Density,
    own: &[i16],
    named: Vec<String>,
    name: &dyn Fn(Node) -> String,
) -> (TableCard, HashMap<i16, usize>) {
    let card = |title, stub, rows| TableCard { node, lane: Lane::Left, title, stub, rows, x: 0, y: 0, w: 0, h: 0 };
    let (mut card, index) = match node {
        Node::Table(id) => match k.table(id) {
            Some(t) => {
                let (rows, index) = table_rows(t, density, false, own);
                (card(name(node), None, rows), index)
            }
            None => (card(String::new(), Some(Stub::Unseen { id }), Vec::new()), HashMap::new()),
        },
        Node::Stub(s) => {
            let stub = g.stub(s).cloned();
            let title = match &stub {
                Some(Stub::Missing { .. } | Stub::MissingOrUnseen { .. }) => name(node),
                _ => String::new(),
            };
            let rows = match density {
                Density::Names => Vec::new(),
                _ => named.into_iter().map(|text| Row { kind: RowKind::Named, text, type_name: None }).collect(),
            };
            (card(title, stub, rows), HashMap::new())
        }
    };
    card.h = 2 + card.rows.len().max(1);
    (card, index)
}

/// A table's rows in `density`, and the row of each column shown. `whole`: every column in
/// Keys density (the starting card); `own`: columns a line reaches, kept too.
fn table_rows(t: &TableKeys, density: Density, whole: bool, own: &[i16]) -> (Vec<Row>, HashMap<i16, usize>) {
    let (mut rows, mut index, mut more) = (Vec::new(), HashMap::new(), 0);
    if density == Density::Names {
        return (rows, index);
    }
    for (&number, c) in &t.columns {
        if density == Density::All || whole || c.marks.any() || own.contains(&number) {
            index.insert(number, rows.len());
            let kind = RowKind::Column { number, marks: c.marks, not_null: c.not_null };
            rows.push(Row { kind, text: c.name.clone(), type_name: None });
        } else {
            more += 1;
        }
    }
    if more > 0 {
        rows.push(Row { kind: RowKind::More(more), text: String::new(), type_name: None });
    }
    (rows, index)
}

/// The width a card's title and rows ask for, uncut.
fn natural_width(c: &TableCard, density: Density) -> usize {
    let rows = c.rows.iter().map(|r| {
        ROW_FRAME
            + match r.kind {
                RowKind::More(n) => text::width(&format!("… {n} more columns")),
                _ => text::width(&r.text),
            }
    });
    let min = if density == Density::Names { NAMES_MIN_W } else { MIN_W };
    rows.max().unwrap_or(0).max(text::width(&c.title) + TITLE_FRAME).max(min)
}

/// Card `c` at width `w`, its title and rows cut by display width; its height from its rows.
fn cut(c: &mut TableCard, w: usize) {
    c.w = w;
    c.title = text::clip(&c.title, w.saturating_sub(TITLE_FRAME));
    for r in &mut c.rows {
        r.text = text::clip(&r.text, w.saturating_sub(ROW_FRAME));
    }
    c.h = 2 + c.rows.len().max(1);
}

/// A node as a row or a title names it: the table's name, with its schema when that is not
/// `start_schema`; `?` for a table the server named only by its id.
fn node_name(k: &KeyCatalog, g: &Graph, node: Node, start_schema: &str) -> String {
    let named = |schema: &str, table: &str| {
        if k.names().same_table(schema, start_schema) { table.to_string() } else { format!("{schema}.{table}") }
    };
    match node {
        Node::Table(id) => k.table(id).map_or_else(|| "?".to_string(), |t| named(&t.schema, &t.name)),
        Node::Stub(s) => match g.stub(s) {
            Some(Stub::Missing { schema, table } | Stub::MissingOrUnseen { schema, table }) => named(schema, table),
            _ => "?".to_string(),
        },
    }
}

/// `columns` of table `own` as columns of the card of `node`. The graph folds a partition into
/// its partitioned table but keeps the partition's own column numbers, which may differ from
/// the partitioned table's (a column dropped before the partition was attached): on that card
/// they are the columns of the same names. A column the card's table does not have is left
/// out, so it reaches no row.
fn columns_on(k: &KeyCatalog, own: Option<u32>, node: Node, columns: &[i16]) -> Vec<i16> {
    match (own, node) {
        (Some(own), Node::Table(id)) if own != id => {
            let Some(t) = k.table(own) else { return Vec::new() };
            columns.iter().filter_map(|n| k.column_number(id, &t.columns.get(n)?.name)).collect()
        }
        _ => columns.to_vec(),
    }
}

/// The id of the table `link` references, when the keys hold it.
fn target_table(k: &KeyCatalog, link: &Link) -> Option<u32> {
    match &link.target {
        LinkTarget::Id { table, .. } => Some(*table),
        LinkTarget::Named { schema, table, .. } => k.table_id(schema, table),
    }
}

/// The topmost row of `columns` among those shown.
fn first(index: &HashMap<i16, usize>, columns: &[i16]) -> Option<usize> {
    columns.iter().filter_map(|c| index.get(c).copied()).min()
}

/// The rows of `columns` among those shown, top to bottom.
fn rows_of(index: &HashMap<i16, usize>, columns: &[i16]) -> Vec<usize> {
    let mut rows: Vec<usize> = columns.iter().filter_map(|c| index.get(c).copied()).collect();
    rows.sort_unstable();
    rows.dedup();
    rows
}

#[cfg(test)]
mod tests;
