//! Which row each screen line of the explorer's list shows: the first row, which never scrolls (nor
//! the line about the config file below it, while there is one); under it the pinned rows, the
//! ancestors of the top row below them (a line each and a rule, or all on one path line in a short
//! list); then the scrolled rows. The renderer, the clicks, the hover and the menus all ask here, so
//! they always agree.
//!
//! How many rows are pinned depends on the top row, and the top row on how many lines they take.
//! The pinned lines lie over the list: the top row is the first one at or after the scroll
//! position whose pinned lines fit over the rows before it. So the list never moves backwards
//! while it scrolls, and no row is shown twice.

use super::{Row, RowKind};
use crate::text::{cut_middle, width};
use crate::widgets::tree::Node;

/// The most rows pinned, a line each.
const PINNED_MOST: usize = 4;
/// Under this many lines below the first row the pinned rows fold into the path line: their
/// lines (with the rule) never take more than a fifth of the list.
const ROWS_FROM: usize = 25;
/// Between the names of the path line.
const PATH_SEPARATOR: &str = " › ";
/// What a name of the path line keeps of its width at least.
const PATH_NAME_LEAST: usize = 5;

/// What a screen line of the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// The row of this index.
    Row(usize),
    /// The pinned row of this index: an ancestor of the top row, itself scrolled away.
    Pinned(usize),
    /// The names of the pinned rows on one line ([`View::pinned`], see [`path`]).
    Path,
    /// The rule under the pinned rows.
    Rule,
    /// Nothing: the rows end above it.
    Blank,
}

/// The list as laid out in some lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The scroll position: the furthest of those that show the same lines, so one step more
    /// always scrolls. One step back may not ([`View::back`]).
    pub scroll: usize,
    /// The pinned rows, the outermost first.
    pub pinned: Vec<usize>,
    /// The first scrolled row shown below the pinned ones.
    pub top: usize,
    /// The rows on top that never scroll ([`fixed`]).
    fixed: usize,
    folded: bool,
    rows: usize,
    height: usize,
}

/// Whether an explorer of `height` lines (with the filter's) folds its pinned rows.
pub fn folds(height: usize) -> bool {
    height <= ROWS_FROM
}

/// How many of `rows` stay on top: "New connection", and what is not known in the config file.
fn fixed(rows: &[Row]) -> usize {
    1 + usize::from(rows.get(1).is_some_and(|r| r.kind == RowKind::Unread))
}

/// The lines `pinned` rows take.
fn head(pinned: usize, folded: bool) -> usize {
    match pinned {
        0 => 0,
        _ if folded => 1,
        n => n + 1,
    }
}

/// The rows pinned while row `i` is the top one, the outermost first: its ancestors, from its
/// connection on when it is in one. Nothing below a table is pinned, and its group (Tables) only
/// where there is room.
fn ancestors(rows: &[Row], i: usize, folded: bool) -> Vec<usize> {
    let mut found = Vec::new();
    let mut depth = rows[i].depth;
    for j in (1..i).rev() {
        if depth == 0 {
            break;
        }
        if rows[j].depth < depth {
            depth = rows[j].depth;
            found.push(j);
            if matches!(rows[j].kind, RowKind::Profile(_)) {
                break;
            }
        }
    }
    found.reverse();
    let node = |j: usize| match rows[j].kind {
        RowKind::Node(_, n) | RowKind::AuxNode(_, _, n) => Some(n),
        _ => None,
    };
    found.retain(|j| {
        node(*j).is_none_or(|n| {
            matches!(
                n,
                Node::Schema(_) | Node::Group(..) | Node::Object(..) | Node::Routines(..) | Node::ExtensionRoutines(..)
            )
        })
    });
    if folded || found.len() > PINNED_MOST {
        found.retain(|j| !matches!(node(*j), Some(Node::Group(..) | Node::Routines(..))));
    }
    if !folded {
        found.drain(..found.len().saturating_sub(PINNED_MOST));
    }
    found
}

impl View {
    /// `rows` scrolled by `scroll` (clamped) in `height` lines; `folded`: see [`folds`].
    pub fn of(rows: &[Row], scroll: usize, height: usize, folded: bool) -> Self {
        let fixed = fixed(rows);
        let scroll = scroll.min(rows.len().saturating_sub(height));
        let view = |scroll, pinned, top| Self { scroll, pinned, top, fixed, folded, rows: rows.len(), height };
        for top in scroll + fixed..rows.len() {
            let pinned = ancestors(rows, top, folded);
            let head = head(pinned.len(), folded);
            if scroll + head + fixed <= top {
                return view(top - fixed - head, pinned, top);
            }
        }
        view(scroll, Vec::new(), scroll + fixed)
    }

    /// As [`View::of`], scrolled on by the least that shows row `sel` itself, below the pinned
    /// rows.
    pub fn showing(rows: &[Row], sel: usize, scroll: usize, height: usize, folded: bool) -> Self {
        let view = Self::of(rows, scroll, height, folded);
        if sel < view.fixed || height <= view.fixed || view.own_line(sel).is_some() {
            return view;
        }
        let to = if sel < view.top {
            (sel - view.fixed).saturating_sub(head(ancestors(rows, sel, folded).len(), folded))
        } else {
            sel + 1 - height
        };
        Self::of(rows, to, height, folded)
    }

    /// The scroll position `by` steps back from this view of `rows`. Where a level ends its
    /// pinned lines go all at once, so several positions show the same lines: the steps count from
    /// the first of them, and one always scrolls.
    pub fn back(&self, rows: &[Row], by: usize) -> usize {
        let same = |scroll: &usize| View::of(rows, *scroll, self.height, self.folded) == *self;
        let first = (0..self.scroll).rev().take_while(same).last().unwrap_or(self.scroll);
        first.saturating_sub(by)
    }

    fn head(&self) -> usize {
        head(self.pinned.len(), self.folded)
    }

    /// What line `at` (from the top of the list) shows.
    pub fn line(&self, at: usize) -> Line {
        let shown = |row| if row < self.rows && at < self.height { Line::Row(row) } else { Line::Blank };
        match at.checked_sub(self.fixed) {
            None => shown(at),
            Some(at) if at >= self.head() => shown(self.top + at - self.head()),
            Some(_) if self.folded => Line::Path,
            Some(at) => self.pinned.get(at).map_or(Line::Rule, |i| Line::Pinned(*i)),
        }
    }

    /// The line that shows row `row` itself, if one does.
    fn own_line(&self, row: usize) -> Option<usize> {
        let at = if row < self.fixed { row } else { self.fixed + self.head() + row.checked_sub(self.top)? };
        (at < self.height && row < self.rows).then_some(at)
    }

    /// The line row `row` is on, if one is: its own, else its pinned one or the path line.
    pub fn line_of(&self, row: usize) -> Option<usize> {
        let pinned = || {
            self.pinned.iter().position(|i| *i == row).map(|k| if self.folded { self.fixed } else { self.fixed + k })
        };
        self.own_line(row).or_else(pinned)
    }
}

/// The path line of `names` in `w` columns: where each part starts, its text and which name it is
/// (`None`: a separator, or the `…` for the names left out). Too long, it keeps the first name and
/// as many of the last as fit; still too long, the longest name loses its middle, a column at a
/// time.
pub fn path(names: &[String], w: usize) -> Vec<(usize, String, Option<usize>)> {
    let gaps = |n: usize| width(PATH_SEPARATOR) * n.saturating_sub(1);
    let total =
        |parts: &[(String, Option<usize>)]| parts.iter().map(|(t, _)| width(t)).sum::<usize>() + gaps(parts.len());
    let mut parts: Vec<(String, Option<usize>)> = names.iter().enumerate().map(|(i, n)| (n.clone(), Some(i))).collect();
    let mut left_out = 0;
    while total(&parts) > w && left_out + 2 < names.len() {
        left_out += 1;
        parts.truncate(1);
        parts.push(("…".into(), None));
        parts.extend((left_out + 1..names.len()).map(|i| (names[i].clone(), Some(i))));
    }
    let mut widths: Vec<usize> = parts.iter().map(|(t, _)| width(t)).collect();
    while widths.iter().sum::<usize>() + gaps(parts.len()) > w {
        // The first of the longest.
        let longest = (0..widths.len()).rev().max_by_key(|k| widths[*k]);
        let Some(k) = longest.filter(|k| widths[*k] > PATH_NAME_LEAST) else { break };
        widths[k] -= 1;
    }
    let mut out = Vec::new();
    let mut x = 0;
    for (k, (text, name)) in parts.into_iter().enumerate() {
        if k > 0 {
            out.push((x, PATH_SEPARATOR.to_string(), None));
            x += width(PATH_SEPARATOR);
        }
        let text = cut_middle(&text, widths[k]);
        let next = x + width(&text);
        out.push((x, text, name));
        x = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::tree::Group;
    use datarig_core::driver::structure::StructureGroup;
    use datarig_core::profile::ProfileId;

    /// "＋ New connection", then a row at each depth.
    fn listed(depths: &[usize]) -> Vec<Row> {
        let below = depths.iter().enumerate().map(|(i, d)| Row::new(RowKind::Script(i.to_string()), *d));
        std::iter::once(Row::new(RowKind::NewConnection, 0)).chain(below).collect()
    }

    /// Pseudo-random numbers, the same on every run.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }

        /// The depths of a tree's rows, in its order: each at most one deeper than the one above.
        fn tree(&mut self) -> Vec<usize> {
            let mut depths = vec![0];
            for _ in 0..self.below(70) {
                let last = *depths.last().unwrap();
                depths.push(match self.below(8) {
                    0 | 1 => (last + 1).min(7),
                    2 => self.below(last + 1),
                    _ => last,
                });
            }
            depths
        }
    }

    #[test]
    fn every_line_is_what_it_says_in_any_tree_at_any_scroll_position_and_height() {
        let mut rng = Rng(7);
        for _ in 0..300 {
            let rows = listed(&rng.tree());
            for folded in [false, true] {
                // From the least that has room for a row below the pinned ones.
                for height in if folded { 3 } else { 7 }..40 {
                    let mut before: Option<View> = None;
                    for scroll in 0..rows.len() + 2 {
                        let v = View::of(&rows, scroll, height, folded);
                        let what = || format!("scroll {scroll}, height {height}, {v:?}");
                        assert_eq!(v.line(0), Line::Row(0), "{}", what());
                        // Pinned: the top row's ancestors, all scrolled away.
                        if v.top < rows.len() {
                            assert_eq!(v.pinned, ancestors(&rows, v.top, folded), "{}", what());
                        }
                        assert!(v.pinned.iter().all(|i| *i < v.top), "{}", what());
                        // A line and its row agree, and the rows follow each other.
                        let mut next = v.top;
                        for at in 1..height {
                            match v.line(at) {
                                Line::Row(i) => {
                                    assert_eq!((i, v.line_of(i)), (next, Some(at)), "{}", what());
                                    next += 1;
                                }
                                Line::Pinned(i) => assert_eq!(v.line_of(i), Some(at), "{}", what()),
                                Line::Path => assert!(v.pinned.iter().all(|i| v.line_of(*i) == Some(at))),
                                Line::Rule => assert_eq!(at, v.pinned.len() + 1),
                                Line::Blank => assert_eq!(next, rows.len(), "{}", what()),
                            }
                        }
                        // Scrolled on, the rows only ever move up, and by one step at least.
                        if let Some(b) = &before
                            && *b != v
                        {
                            let moved = (v.top + b.head()) as isize - (b.top + v.head()) as isize;
                            assert!(v.top >= b.top && moved > 0, "{} after {b:?}", what());
                        }
                        if v.scroll < rows.len().saturating_sub(height) {
                            assert_ne!(View::of(&rows, v.scroll + 1, height, folded), v, "{}", what());
                        }
                        assert_eq!(View::of(&rows, v.scroll, height, folded), v, "the next frame is the same");
                        before = Some(v);
                    }
                    // Back from the end, every step moves the rows down, up to the start.
                    let mut v = View::of(&rows, usize::MAX, height, folded);
                    while v.scroll > 0 {
                        let up = View::of(&rows, v.back(&rows, 1), height, folded);
                        let moved = (v.top + up.head()) as isize - (up.top + v.head()) as isize;
                        assert!(up.top <= v.top && moved > 0, "{up:?} before {v:?}");
                        v = up;
                    }
                    // The end can be reached.
                    let end = View::of(&rows, usize::MAX, height, folded);
                    assert!(end.own_line(rows.len() - 1).is_some(), "height {height}, {end:?}");
                }
                // Lower than the app ever draws it, it only has to hold together.
                for height in 0..7 {
                    for at in 0..9 {
                        let Line::Row(i) = View::showing(&rows, rows.len() - 1, 3, height, folded).line(at) else {
                            continue;
                        };
                        assert!(i < rows.len() && at < height);
                    }
                }
            }
        }
    }

    #[test]
    fn the_selected_row_is_never_left_out_or_under_the_pinned_ones() {
        let mut rng = Rng(11);
        for _ in 0..300 {
            let rows = listed(&rng.tree());
            for (height, folded) in [(7, false), (26, false), (39, false), (3, true), (21, true), (25, true)] {
                for sel in 1..rows.len() {
                    let from = rng.below(rows.len() + 1);
                    let v = View::showing(&rows, sel, from, height, folded);
                    assert!(v.own_line(sel).is_some(), "{sel} from {from} in {height} lines: {v:?}");
                    let again = View::showing(&rows, sel, v.scroll, height, folded);
                    assert_eq!(again, v, "shown: it stays where it is");
                }
            }
        }
    }

    /// PostgreSQL's levels: the section, a folder, the connection, its database, a schema, its
    /// tables, one of them open.
    fn postgres() -> Vec<Row> {
        let id = ProfileId::new();
        let node = |n, depth| Row::new(RowKind::Node(id, n), depth);
        let (g, s) = (Group::Tables, StructureGroup::Columns);
        vec![
            Row::new(RowKind::NewConnection, 0),
            Row::new(RowKind::ConnectionsHeader, 0),
            Row::new(RowKind::Folder(datarig_core::profile::folder::FolderPath::parse("work").unwrap()), 1),
            Row::new(RowKind::Profile(id), 2),
            Row::new(RowKind::Database(id, None), 3),
            node(Node::Schema(0), 4),
            node(Node::Group(0, g), 5),
            node(Node::Object(0, g, 0), 6),
            node(Node::StructGroup(0, g, 0, s), 7),
            node(Node::StructItem(0, g, 0, s, 0), 8),
            node(Node::Object(0, g, 1), 6),
        ]
    }

    #[test]
    fn four_rows_at_most_from_the_connection_on_and_the_table_before_its_group() {
        let rows = postgres();
        let pinned = |i| ancestors(&rows, i, false);
        assert_eq!(pinned(3), [1, 2], "a connection: its section and folder");
        assert_eq!(pinned(4), [3], "in a connection: from the connection on");
        assert_eq!(pinned(7), [3, 4, 5, 6], "a table: connection, database, schema, group");
        assert_eq!(pinned(8), [3, 4, 5, 7], "in a table: the table instead of its group");
        assert_eq!(pinned(9), [3, 4, 5, 7], "a column: nothing below the table");
        // The path line leaves the group out.
        assert_eq!(ancestors(&rows, 7, true), [3, 4, 5]);
        assert_eq!(ancestors(&rows, 9, true), [3, 4, 5, 7]);
        // Without a database level (MySQL, MariaDB, SQLite) the group has room too.
        let mut rows = rows;
        rows.remove(4);
        assert_eq!(ancestors(&rows, 6, false), [3, 4, 5], "a table: connection, schema, group");
        assert_eq!(ancestors(&rows, 8, false), [3, 4, 5, 6], "a column: and the table");
        // A group of routines is pinned as a group of tables, and left out of the path line.
        let mut rows = postgres();
        let k = datarig_core::driver::ddl::RoutineKind::Function;
        let (node, depth) = (|n| RowKind::Node(ProfileId::new(), n), rows[6].depth);
        rows.push(Row::new(node(Node::Routines(0, k)), depth));
        rows.push(Row::new(node(Node::Routine(0, k, 0)), depth + 1));
        assert_eq!(ancestors(&rows, 12, false), [3, 4, 5, 11]);
        assert_eq!(ancestors(&rows, 12, true), [3, 4, 5]);
        // Those of extensions are a level more: their group takes the place of Functions.
        rows.push(Row::new(node(Node::ExtensionRoutines(0, k)), depth + 1));
        rows.push(Row::new(node(Node::Routine(0, k, 1)), depth + 2));
        assert_eq!(ancestors(&rows, 14, false), [3, 4, 5, 13]);
        assert_eq!(ancestors(&rows, 14, true), [3, 4, 5, 13]);
        // Folders in folders: the nearest.
        let deep = listed(&[0, 1, 2, 3, 4, 5]);
        assert_eq!(ancestors(&deep, 6, false), [2, 3, 4, 5]);
    }

    fn path_text(names: &[&str], w: usize) -> String {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let parts = path(&names, w);
        let mut x = 0;
        for (at, text, name) in &parts {
            assert_eq!(*at, x, "{parts:?}");
            x += width(text);
            assert!(name.is_some() || text == "…" || text == PATH_SEPARATOR);
        }
        parts.into_iter().map(|(_, t, _)| t).collect()
    }

    #[test]
    fn a_long_path_is_shortened_in_the_middle() {
        let names = ["local-pg", "appdb", "public", "orders"];
        assert_eq!(path_text(&names, 34), "local-pg › appdb › public › orders");
        assert_eq!(path_text(&names, 33), "local-pg › … › public › orders");
        assert_eq!(path_text(&names, 29), "local-pg › … › orders");
        // One column short: the first of the longest names gives it.
        assert_eq!(path_text(&["local-pg", "appdb", "workshop"], 23), "local-pg › … › workshop");
        assert_eq!(path_text(&["local-pg", "appdb", "workshop"], 22), "loc…-pg › … › workshop");
        assert_eq!(path_text(&["local-pg", "appdb", "workshop"], 21), "loc…-pg › … › wor…hop");
        // Two names and one: nothing to leave out between them.
        assert_eq!(path_text(&["reporting-server", "main"], 20), "report…server › main");
        assert_eq!(path_text(&["reporting-server"], 9), "repo…rver");
        assert_eq!(path_text(&[], 20), "");
        // Never below five columns a name: what does not fit is cut at the edge.
        assert_eq!(path_text(&["local-pg", "appdb", "workshop"], 8), "lo…pg › … › wo…op");
        // Wide characters never go past the width.
        for w in 17..40 {
            let wide = path_text(&["\u{c8fc}\u{bb38}\u{c11c}\u{bc84}", "appdb", "\u{c7ac}\u{ace0}\u{ad00}\u{b9ac}"], w);
            assert!(width(&wide) <= w, "{wide:?} in {w}");
        }
    }
}
