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
//! row (they reach the same key of the starting table) share a trunk. Neighbouring tracks whose
//! lines are rows apart share a column; columns of lines keep a blank column between them.
//!
//! A gutter leaves each label room of its own: one cell of line between the card and the
//! label, then the label, then at least one cell of line before the track (on the left lane
//! the label at the other card may meet its track's corner).
//!
//! The layout is linear in the columns of its cards and the links of its tables: the cards of a
//! lane are put in order by bucketing them on the row their line leaves from, and stacked in
//! one pass; the tracks follow the same order.

use crate::text;
use datarig_core::driver::keys::{KeyCatalog, KeyMarks, Link, LinkState, LinkTarget, Links, TableKeys};
use datarig_core::relations::{Card as Count, Graph, Multiplicity, Node, Stub};
use datarig_core::sql::complete::Catalog;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use unicode_segmentation::UnicodeSegmentation;

/// The starting table's card is the first of [`Layout::cards`].
pub const START: usize = 0;
/// Blank rows between two cards of a lane.
pub const GAP: usize = 1;
/// The widest card of a lane of other tables, and the widest starting card.
pub const MAX_W: usize = 32;
pub const START_MAX_W: usize = 40;
/// The narrowest card with column rows, and in Table names density.
const MIN_W: usize = 20;
/// The narrowest the starting card's lane gets when the lanes share a narrow view (the other
/// lanes' floor is [`MIN_W`]).
const START_MIN_W: usize = 24;
const NAMES_MIN_W: usize = 8;
/// The widest focused card on which foreign keys that read the same give up the table's name
/// ([`cut`]): past it, no name is cut below half its row to show a table.
const NARROW_W: usize = 28;
/// The narrowest card of a table the keys do not hold: its bottom border says why in words.
const STUB_MIN_W: usize = 26;
/// What a row of a foreign key the view draws no line for says before the table it references.
const ARROW: &str = "→";
/// The key marks of a row: `PK FK` (a primary key column is unique already, so two at most).
pub const MARKS_W: usize = 5;
/// A row's cells besides its text: the borders, a space each side, the marks and a space.
pub const ROW_FRAME: usize = 2 + 1 + MARKS_W + 1 + 1;
/// A title's cells besides its text: the corners, a space each side and one cell of border.
pub const TITLE_FRAME: usize = 5;
/// A Table names card's cells besides its name: the borders and a space each side.
pub const NAME_FRAME: usize = 4;

/// What the cards give up, in turn, before the view pans: the types, then the words of
/// `… 8 more columns` (`+8`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    #[default]
    Full,
    NoTypes,
    Short,
}

impl Fit {
    pub const ALL: [Fit; 3] = [Fit::Full, Fit::NoTypes, Fit::Short];
}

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
    /// The column's name, cut to the card by display width with `…`. Empty for
    /// [`RowKind::More`], whose words are the view's.
    pub text: String,
    /// For a foreign key the view draws no line for: `→` and the table it references.
    pub note: Option<String>,
    /// The column's type, from the completion catalogue when it is read for the table (the
    /// keys carry none).
    pub type_name: Option<String>,
}

impl Row {
    /// The column may be NULL.
    pub fn nullable(&self) -> bool {
        matches!(self.kind, RowKind::Column { not_null: Some(false), .. })
    }

    /// What follows the name: the table a foreign key references, else the type when the card
    /// shows types, then `?` when the column may be NULL (`bigint?`, `?`).
    pub fn slot(&self, typed: bool) -> String {
        let null = if self.nullable() { "?" } else { "" };
        match (&self.note, &self.type_name) {
            (Some(n), _) if null.is_empty() => n.clone(),
            (Some(n), _) => format!("{n} ?"),
            (None, Some(t)) if typed => format!("{t}{null}"),
            _ => null.to_string(),
        }
    }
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
    /// The rows show the columns' types, right-aligned (else `?` follows the name).
    pub typed: bool,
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

    /// The columns of the label.
    pub fn width(&self) -> usize {
        self.label().len()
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
    pub density: Density,
    /// What the cards gave up to fit.
    pub fit: Fit,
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

    /// What the pointer over a line lights: the routes `routes`, the rows of their columns at
    /// both ends and the cards at both ends.
    pub fn lit_routes(&self, routes: &[usize]) -> Lit {
        let mut lit = Lit::default();
        for (i, r) in routes.iter().filter_map(|&i| Some((i, self.routes.get(i)?))) {
            lit.routes.push(i);
            lit.rows.extend(r.start_rows.iter().map(|&row| (START, row)));
            lit.rows.extend(r.far_rows.iter().map(|&row| (r.card, row)));
            for c in [START, r.card] {
                if !lit.cards.contains(&c) {
                    lit.cards.push(c);
                }
            }
        }
        lit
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
/// `density`, its cards giving up what `fit` says; the types of the columns from `types`, the
/// completion catalogue of the keys' database when it is read. `focus`: the focused card's
/// node, whose rows name in full (cut in the middle) the tables their foreign keys reference;
/// the widths never depend on it, so nothing moves as the focus walks.
///
/// In a view `room` columns wide, lanes whose types do not fit their cards widen into what is
/// left of it before their cards give the types up, sharing it fairly; the cards of a lane keep
/// or give up their types together. When the cards have given up all they can and still do not
/// fit, the lanes share the room: first the tables the rows of neighbour cards reference give
/// way to `→`, then the widest lanes, down to a floor each; then the view pans. `None` when the
/// keys hold no such table or their links were not read.
#[allow(clippy::too_many_arguments)]
pub fn layout(
    k: &KeyCatalog,
    g: &Graph,
    start: u32,
    density: Density,
    fit: Fit,
    types: Option<&Catalog>,
    room: Option<usize>,
    focus: Option<Node>,
) -> Option<Layout> {
    let caps = [MAX_W, START_MAX_W, MAX_W];
    let (l, widths, wants, needs) = layout_in(k, g, start, density, fit, types, caps, focus)?;
    let Some(room) = room else { return Some(l) };
    // The gutters do not move with the lanes' widths: the lanes share what they leave.
    let lanes = room.saturating_sub(l.width - widths.iter().sum::<usize>());
    // A lane's floor, never below the width a card of a table the keys do not hold needs (its
    // bottom border says why in words, in every density).
    let floor = |i: usize, lane: Lane| {
        let stub = l.cards.iter().any(|c| c.lane == lane && c.stub.is_some());
        [MIN_W, START_MIN_W, MIN_W][i].max(if stub { STUB_MIN_W } else { 0 })
    };
    // The notes of neighbour cards give way after the types and the words of the rows left out,
    // before the names: between what the lanes need and what they wish for, then down to the
    // floors.
    let sized = match fit {
        Fit::Full if types.is_some() => widen(caps, widths, wants, lanes),
        Fit::Short if needs.iter().sum::<usize>() <= lanes => share(widths, needs, lanes),
        Fit::Short => share(needs, [floor(0, Lane::Left), floor(1, Lane::Centre), floor(2, Lane::Right)], lanes),
        _ => None,
    };
    match sized {
        Some(caps) => layout_in(k, g, start, density, fit, types, caps, focus).map(|r| r.0),
        None => Some(l),
    }
}

/// The lanes' caps (left, start, right) when those whose types ask for more than `caps`
/// (`wants`, over their `widths`) widen into what `room` columns leave: the smallest ask
/// first, each when it fits what is left, so a larger ask never takes the room a smaller one
/// could have had. `None` when none widens.
fn widen(caps: [usize; 3], widths: [usize; 3], wants: [usize; 3], room: usize) -> Option<[usize; 3]> {
    let mut free = room.saturating_sub(widths.iter().sum());
    let mut asks: Vec<usize> = (0..3).filter(|&i| wants[i] > caps[i]).collect();
    asks.sort_by_key(|&i| wants[i] - widths[i]);
    let mut wider = caps;
    for i in asks {
        let need = wants[i] - widths[i];
        if need > free {
            break;
        }
        wider[i] = wants[i];
        free -= need;
    }
    (wider != caps).then_some(wider)
}

/// The lanes' widths (left, start, right) when their `natural` ones do not fit `room` columns:
/// as if levelled, the widest give way first and a lane narrower than the level keeps its
/// width; none goes below its floor in `floors`, nor is widened to it. At the floors when even
/// they do not fit (the view pans). `None` when the natural widths fit.
fn share(natural: [usize; 3], floors: [usize; 3], room: usize) -> Option<[usize; 3]> {
    let sum = |w: [usize; 3]| w.iter().sum::<usize>();
    if sum(natural) <= room {
        return None;
    }
    let floor: [usize; 3] = std::array::from_fn(|i| floors[i].min(natural[i]));
    let at = |level: usize| -> [usize; 3] { std::array::from_fn(|i| level.clamp(floor[i], natural[i])) };
    let top = natural.iter().copied().max().unwrap_or(0);
    let mut level = 0;
    while level < top && sum(at(level + 1)) <= room {
        level += 1;
    }
    let mut w = at(level);
    // The columns left over go one each to lanes at the level, the start's first.
    let mut left = room.saturating_sub(sum(w));
    for i in [1, 0, 2] {
        if left > 0 && w[i] == level && level < natural[i] {
            w[i] += 1;
            left -= 1;
        }
    }
    Some(w)
}

/// The layout with each lane's cards (left, start, right) at most `caps` wide; with the width
/// of each lane, the width each would take to show its types, and the width each needs with the
/// rows of its neighbour cards saying `→` alone.
type Sized = (Layout, [usize; 3], [usize; 3], [usize; 3]);

#[allow(clippy::too_many_arguments)]
fn layout_in(
    k: &KeyCatalog,
    g: &Graph,
    start: u32,
    density: Density,
    fit: Fit,
    types: Option<&Catalog>,
    caps: [usize; 3],
    focus: Option<Node>,
) -> Option<Sized> {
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
    let types = types.filter(|_| fit == Fit::Full);

    let (rows, index) = table_rows(ct, density, true, &[], types);
    let mut start_card = TableCard {
        node: centre,
        lane: Lane::Centre,
        title: ct.name.clone(),
        stub: None,
        rows,
        typed: false,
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
                _ => Vec::new(),
            };
            let (mut card, own_index) = draft(k, g, node, density, &own, named, &name, types);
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
                && row.note.is_none()
            {
                row.note = Some(format!("{ARROW} {}", name(edge.to)));
            }
        }
    };
    mentioned(&mut start_card, &index, &n.outgoing);
    for d in left.iter_mut().chain(right.iter_mut()) {
        let node = d.card.node;
        mentioned(&mut d.card, &d.index, g.outgoing(node));
    }

    // Sizes: each lane as wide as its widest card (in Table names each card its own width).
    let short = fit == Fit::Short;
    let fit_lane = |cards: &mut [&mut TableCard], max: usize| -> (usize, usize, usize) {
        let has_types = |c: &TableCard| {
            density != Density::Names && types.is_some() && c.rows.iter().any(|r| r.type_name.is_some())
        };
        // The width its types ask for (none when no card has types: nothing to widen for).
        let want = match cards.iter().any(|c| has_types(c)) {
            true => cards.iter().map(|c| natural_width(c, density, has_types(c), short, true)).max().unwrap_or(0),
            false => 0,
        };
        // A lane's cards keep their types together, or give them up together.
        let all = cards.iter().filter(|c| has_types(c)).all(|c| natural_width(c, density, true, short, true) <= max);
        for c in cards.iter_mut() {
            c.typed = all && has_types(c);
        }
        let widest = |notes: bool| {
            cards.iter().map(|c| natural_width(c, density, c.typed, short, notes)).max().unwrap_or(0).min(max)
        };
        // The width the lane wishes for, the tables its notes name in full, and the width it
        // needs, those notes as `→` alone.
        let (w, need) = (widest(true), widest(false));
        for c in cards.iter_mut() {
            let own = natural_width(c, density, c.typed, short, true).min(max);
            let focused = focus == Some(c.node);
            cut(c, if density == Density::Names { own } else { w }, density, focused);
        }
        (w, want, need)
    };
    let (start_w, start_want, start_need) = fit_lane(&mut [&mut start_card], caps[1]);
    let (left_w, left_want, left_need) =
        fit_lane(&mut left.iter_mut().map(|d| &mut d.card).collect::<Vec<_>>(), caps[0]);
    let (right_w, right_want, right_need) =
        fit_lane(&mut right.iter_mut().map(|d| &mut d.card).collect::<Vec<_>>(), caps[2]);

    // Each lane stacks from the starting card's top down; its lines climb or fall to it.
    for lane in [&mut left, &mut right] {
        let mut free = 0;
        for d in lane.iter_mut() {
            d.card.y = free;
            free = d.card.y + d.card.h + GAP;
        }
    }

    // The ends of each line: at the starting card and at the other card.
    let ends = |lane: Lane, e: usize| {
        let m = &edges[e].multiplicity;
        match lane {
            Lane::Left => (End::child(m), End::parent(m)),
            _ => (End::parent(m), End::child(m)),
        }
    };
    let widest = |lane: Lane, list: &[Draft]| {
        let (mut near, mut far) = (0, 0);
        for d in list {
            let (s, f) = ends(lane, d.edge);
            (near, far) = (near.max(s.width()), far.max(f.width()));
        }
        (near, far)
    };
    let (left_near, mut left_far) = widest(Lane::Left, &left);
    let (mut right_near, mut right_far) = widest(Lane::Right, &right);
    for &(e, ..) in &drawn_loops {
        let (s, f) = ends(Lane::Left, e);
        right_near = right_near.max(s.width()).max(f.width());
    }
    // A dashed line needs some length to read as dashed: two more cells of it in its gutter.
    let is_dashed = |e: usize| dashed(links[edges[e].link].state);
    if left.iter().any(|d| is_dashed(d.edge)) {
        left_far += 2;
    }
    if right.iter().any(|d| is_dashed(d.edge)) {
        right_far += 2;
    }
    if drawn_loops.iter().any(|l| is_dashed(l.0)) {
        right_near += 2;
    }

    // Tracks, outer first: the trunks going down by the row they leave, then those going up from
    // the lowest row; neighbours rows apart share a column.
    let left_tracks = tracks(&left);
    let right_tracks = tracks(&right);
    let (left_cols, left_n) = columns(&left, &left_tracks);
    let (right_cols, right_n) = columns(&right, &right_tracks);
    // A gutter: a cell of line, the labels at the other cards, a cell of line (on the left the
    // label may meet the track's corner), the tracks a blank apart, a cell of line, the labels
    // at the starting card, a cell of line.
    let span = |n: usize| (2 * n).saturating_sub(1);
    let left_gutter = if left.is_empty() { 0 } else { 1 + left_far + span(left_n) + 1 + left_near + 1 };
    let inner = drawn_loops.len() + right_n;
    let right_gutter = match (inner, right.is_empty()) {
        (0, _) => 0,
        (_, true) => 1 + right_near + 1 + span(inner),
        (_, false) => 1 + right_near + 1 + span(inner) + 1 + right_far + 1,
    };
    start_card.x = left_w + left_gutter;
    let start_right = start_card.x + start_w;
    let right_x = start_right + right_gutter;
    let left_track = |col: usize| left_w + 1 + left_far + 2 * col;
    let right_track = |col: usize| start_right + 1 + right_near + 1 + 2 * col;
    for d in &mut left {
        // Right-aligned against the gutter (in Table names a card is as wide as its name).
        d.card.x = left_w - d.card.w;
    }
    for d in &mut right {
        d.card.x = right_x;
    }

    let mut cards = vec![start_card];
    let mut routes = Vec::new();
    let mut card_of: HashMap<Node, usize> = HashMap::from([(centre, START)]);
    let mut indexes = vec![index];
    let mut lanes: [Vec<usize>; 3] = [Vec::new(), vec![START], Vec::new()];
    // The left tracks run from the lane outwards in; the right ones from the starting card out,
    // after the loops.
    let mut trunk_base = 0;
    for (lane, list, parts, cols, n_cols) in [
        (Lane::Left, left, &left_tracks, &left_cols, left_n),
        (Lane::Right, right, &right_tracks, &right_cols, right_n),
    ] {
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
            let x = match lane {
                Lane::Left => left_track(cols[part]),
                _ => right_track(drawn_loops.len() + n_cols - 1 - cols[part]),
            };
            let edge = &edges[d.edge];
            let (ys, yn) = (cards[START].row_y(d.start_row), d.card.row_y(d.far_row));
            let (near, far) = match lane {
                Lane::Left => (cards[START].x - 1, d.card.x + d.card.w),
                _ => (start_right, d.card.x - 1),
            };
            let (child, parent) = (child_columns(d.edge), parent_columns(d.edge));
            let (start_cols, far_cols) = if lane == Lane::Left { (child, parent) } else { (parent, child) };
            let (start_end, far_end) = ends(lane, d.edge);
            routes.push(Route {
                edge: d.edge,
                lane,
                card: at,
                trunk: trunk_base + part,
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
        let x = right_track(i);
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
    let l = Layout { cards, routes, mentions, lanes, width, height, density, fit };
    Some((l, [left_w, start_w, right_w], [left_want, start_want, right_want], [left_need, start_need, right_need]))
}

/// A link the server does not check on every row: its line is dashed.
pub fn dashed(state: LinkState) -> bool {
    matches!(state, LinkState::NotValidated | LinkState::NotEnforced | LinkState::Disabled | LinkState::NotTrusted)
}

/// The column of each of a lane's tracks (outer first) and how many columns: a track shares
/// the column of the one before it when its lines are a blank row or more away from those of
/// every track there. Only neighbours share, so the tracks keep their order and no line crosses.
fn columns(lane: &[Draft], parts: &[Vec<usize>]) -> (Vec<usize>, usize) {
    let span = |part: &Vec<usize>| {
        let ys = part.iter().flat_map(|&i| [1 + lane[i].start_row, lane[i].card.row_y(lane[i].far_row)]);
        (ys.clone().min().unwrap_or(0), ys.max().unwrap_or(0))
    };
    let apart = |a: (usize, usize), b: (usize, usize)| a.1 + 1 < b.0 || b.1 + 1 < a.0;
    let (mut cols, mut here): (Vec<usize>, Vec<(usize, usize)>) = (Vec::new(), Vec::new());
    let mut n = 0;
    for part in parts {
        let s = span(part);
        if n > 0 && here.iter().all(|&h| apart(h, s)) {
            here.push(s);
        } else {
            n += 1;
            here = vec![s];
        }
        cols.push(n - 1);
    }
    (cols, n)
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

/// The card of `node`, whose columns a line reaches are `own` (a stub's are `named`, `…` when
/// the link does not name them), with its rows by column.
#[allow(clippy::too_many_arguments)]
fn draft(
    k: &KeyCatalog,
    g: &Graph,
    node: Node,
    density: Density,
    own: &[i16],
    named: Vec<String>,
    name: &dyn Fn(Node) -> String,
    types: Option<&Catalog>,
) -> (TableCard, HashMap<i16, usize>) {
    let card = |title, stub, rows| TableCard {
        node,
        lane: Lane::Left,
        title,
        stub,
        rows,
        typed: false,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };
    let rows_of_named = |named: Vec<String>| match density {
        Density::Names => Vec::new(),
        _ if named.is_empty() => vec![Row { kind: RowKind::Named, text: "…".into(), note: None, type_name: None }],
        _ => named.into_iter().map(|text| Row { kind: RowKind::Named, text, note: None, type_name: None }).collect(),
    };
    let (mut card, index) = match node {
        Node::Table(id) => match k.table(id) {
            Some(t) => {
                let (rows, index) = table_rows(t, density, false, own, types);
                (card(name(node), None, rows), index)
            }
            None => (card(String::new(), Some(Stub::Unseen { id }), rows_of_named(Vec::new())), HashMap::new()),
        },
        Node::Stub(s) => {
            let stub = g.stub(s).cloned();
            let title = match &stub {
                Some(Stub::Missing { .. } | Stub::MissingOrUnseen { .. }) => name(node),
                _ => String::new(),
            };
            (card(title, stub, rows_of_named(named)), HashMap::new())
        }
    };
    card.h = 2 + card.rows.len().max(1);
    (card, index)
}

/// A table's rows in `density`, and the row of each column shown. `whole`: every column in
/// Keys density (the starting card); `own`: columns a line reaches, kept too. The types come
/// from the completion catalogue's relation of the same schema and name, when it has one.
fn table_rows(
    t: &TableKeys,
    density: Density,
    whole: bool,
    own: &[i16],
    types: Option<&Catalog>,
) -> (Vec<Row>, HashMap<i16, usize>) {
    let (mut rows, mut index, mut more) = (Vec::new(), HashMap::new(), 0);
    if density == Density::Names {
        return (rows, index);
    }
    let relation = types.and_then(|c| c.relations.iter().find(|r| r.schema == t.schema && r.name == t.name));
    let type_of = |column: &str| {
        let c = relation?.columns.iter().find(|c| c.name == column)?;
        (!c.type_name.is_empty()).then(|| short_type(&c.type_name))
    };
    for (&number, c) in &t.columns {
        if density == Density::All || whole || c.marks.any() || own.contains(&number) {
            index.insert(number, rows.len());
            let kind = RowKind::Column { number, marks: c.marks, not_null: c.not_null };
            rows.push(Row { kind, text: c.name.clone(), note: None, type_name: type_of(&c.name) });
        } else {
            more += 1;
        }
    }
    if more > 0 {
        rows.push(Row { kind: RowKind::More(more), text: String::new(), note: None, type_name: None });
    }
    (rows, index)
}

/// A type as a card shows it: PostgreSQL's long standard names in their short forms
/// (`character varying(255)` as `varchar(255)`, `timestamp with time zone` as `timestamptz`).
pub fn short_type(t: &str) -> String {
    const SHORT: [(&str, &str); 7] = [
        ("character varying", "varchar"),
        ("timestamp without time zone", "timestamp"),
        ("timestamp with time zone", "timestamptz"),
        ("time without time zone", "time"),
        ("time with time zone", "timetz"),
        ("double precision", "float8"),
        ("bit varying", "varbit"),
    ];
    for (long, short) in SHORT {
        if let Some(rest) = t.strip_prefix(long)
            && (rest.is_empty() || rest.starts_with('(') || rest.starts_with('['))
        {
            return format!("{short}{rest}");
        }
    }
    // `timestamp(3) with time zone`: the precision stays.
    for (long, short) in [(" with time zone", "tz"), (" without time zone", "")] {
        if let Some(head) = t.strip_suffix(long)
            && (head.starts_with("timestamp(") || head.starts_with("time("))
        {
            return format!("{head}{short}");
        }
    }
    t.to_string()
}

/// The words of a row of `n` columns left out, in full or short (`+8`).
pub fn more_text(n: usize, short: bool) -> String {
    match (short, n) {
        (true, _) => format!("+{n}"),
        (false, 1) => "… 1 more column".to_string(),
        (false, _) => format!("… {n} more columns"),
    }
}

/// The width a card's title and rows ask for, uncut: `typed`, its rows with a column of types.
/// Without `notes`, the table a foreign key of another card than the start's references counts
/// as `→` alone (the start's always in full).
fn natural_width(c: &TableCard, density: Density, typed: bool, short: bool, notes: bool) -> usize {
    let min = match (c.stub.is_some(), density) {
        (true, _) => STUB_MIN_W,
        (false, Density::Names) => NAMES_MIN_W,
        (false, _) => MIN_W,
    };
    if density == Density::Names {
        return (text::width(&c.title) + NAME_FRAME).max(min);
    }
    let more = c.rows.iter().filter_map(|r| match r.kind {
        RowKind::More(n) => Some(text::width(&more_text(n, short))),
        _ => None,
    });
    let named = c.rows.iter().filter(|r| !matches!(r.kind, RowKind::More(_)));
    let slot = |r: &Row, typed: bool| match (&r.note, c.lane) {
        (Some(_), Lane::Left | Lane::Right) if !notes => text::width(ARROW) + if r.nullable() { 2 } else { 0 },
        _ => text::width(&r.slot(typed)),
    };
    let body = match typed {
        true => {
            let name = named.clone().map(|r| text::width(&r.text)).max().unwrap_or(0);
            let slot = named.map(|r| slot(r, true)).max().unwrap_or(0);
            name + if slot > 0 { 1 + slot } else { 0 }
        }
        false => named
            .map(|r| {
                let slot = slot(r, false);
                text::width(&r.text) + if slot > 0 { 1 + slot } else { 0 }
            })
            .max()
            .unwrap_or(0),
    };
    (ROW_FRAME + body.max(more.max().unwrap_or(0))).max(text::width(&c.title) + TITLE_FRAME).max(min)
}

/// Card `c` at width `w`, its title and rows cut in the middle by display width, so their ends
/// stay; its height from its rows. A row keeps what follows its name (`?`, the table it
/// references) and cuts the name first.
/// References on the start card and focused cards retain table names when
/// space allows, unfocused side cards may show only `→` if the reference cannot fit.
/// Focused cards can shorten the name beyond half the row to preserve
/// both ends of a referenced table name, provided the column's first
/// character remains visible. Otherwise, the reference falls back to `→`.
/// On a focused card no wider than [`NARROW_W`], references that would read the same show `→` alone
/// and more of their names, where that tells them apart. A table name whose last character the cut
/// lost shows it when both its ends fit and no two rows come to read the same.
fn cut(c: &mut TableCard, w: usize, density: Density, focused: bool) {
    c.w = w;
    let frame = if density == Density::Names { NAME_FRAME } else { TITLE_FRAME };
    c.title = text::cut_middle(&c.title, w.saturating_sub(frame));
    let room = w.saturating_sub(ROW_FRAME);
    let typed = c.typed;
    let names_table = focused || c.lane == Lane::Centre;
    // Other forms rows may take, by row: `→` alone, and a table name with both its ends.
    let mut alone: Vec<(usize, Row)> = Vec::new();
    let mut ends: Vec<(usize, Row)> = Vec::new();
    for (i, r) in c.rows.iter_mut().enumerate() {
        let slot = text::width(&r.slot(typed));
        if slot == 0 {
            r.text = text::cut_middle(&r.text, room);
            continue;
        }
        if text::width(&r.text) + 1 + slot <= room {
            continue;
        }

        let tail = if r.nullable() { 2 } else { 0 };

        if focused && w <= NARROW_W && r.note.is_some() {
            let text = text::cut_middle(&r.text, room.saturating_sub(1 + text::width(ARROW) + tail));
            alone.push((i, Row { text, note: Some(ARROW.to_string()), ..r.clone() }));
        }

        let mut name = text::width(&r.text).min(room / 2).max(1);

        let min_table = if let Some(note) = &r.note {
            let table = note.strip_prefix(ARROW).map_or(note.as_str(), str::trim_start);

            let first = table.graphemes(true).next().unwrap_or("");
            let last = table.graphemes(true).next_back().unwrap_or("");

            text::width(table).min(text::width(first) + 1 + text::width(last))
        } else {
            0
        };

        if focused && r.note.is_some() {
            let first_column = r.text.graphemes(true).next().unwrap_or("");
            // Reserve enough space for the first character before the ellipsis
            let min_column = text::width(first_column) * 2;

            let required = 1 + text::width(ARROW) + 1 + tail + min_table;
            let available = room.saturating_sub(required);

            if available >= min_column {
                name = name.min(available);
            }
        }

        if let Some(note) = &r.note
            && (!names_table || name + 1 + slot > room)
        {
            let table = note.strip_prefix(ARROW).map_or(note.as_str(), str::trim_start);
            let fits = room.saturating_sub(name + 1 + text::width(ARROW) + 1 + tail);

            let readable = text::width(table) <= fits || fits >= min_table;

            let show_table = if focused { names_table && fits > 0 && readable } else { names_table && fits > 0 };

            let cut = text::cut_middle(table, fits);
            let mut chars = table.graphemes(true);
            if focused
                && fits >= min_table
                && let (Some(first), Some(last)) = (chars.next(), chars.next_back())
                && !cut.ends_with(last)
            {
                // The start of the name took the columns its wide last character needs.
                let note = format!("{ARROW} {first}…{last}");
                let text = text::cut_middle(&r.text, room.saturating_sub(1 + text::width(&note) + tail));
                ends.push((i, Row { text, note: Some(note), ..r.clone() }));
            }
            r.note = Some(if show_table { format!("{ARROW} {cut}") } else { ARROW.to_string() });
        }

        let slot = text::width(&r.slot(typed));
        r.text = text::cut_middle(&r.text, room.saturating_sub(1 + slot));
    }
    let shown = readings(c);
    alone.retain(|(i, _)| shown.iter().filter(|s| **s == shown[*i]).count() > 1);
    adopt(c, alone);
    ends.retain(|(i, _)| c.rows[*i].note.as_deref() != Some(ARROW));
    adopt(c, ends);
    c.h = 2 + c.rows.len().max(1);
}

/// The rows of `c` as they read: each name and what follows it.
fn readings(c: &TableCard) -> Vec<(String, String)> {
    c.rows.iter().map(|r| (r.text.clone(), r.slot(c.typed))).collect()
}

/// Gives rows of `c` the other `forms` they may take (each a row's number and its form), but only
/// a form that no other row or form reads like: so no two rows come to read the same.
fn adopt(c: &mut TableCard, forms: Vec<(usize, Row)>) {
    let shown = readings(c);
    let read: Vec<_> = forms.iter().map(|(_, r)| (r.text.clone(), r.slot(c.typed))).collect();
    for ((i, row), form) in forms.into_iter().zip(&read) {
        if !shown.contains(form) && read.iter().filter(|f| *f == form).count() == 1 {
            c.rows[i] = row;
        }
    }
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
