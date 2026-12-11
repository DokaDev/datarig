//! A Relations tab's body: the header, then the first view as cards and lines
//! ([`crate::app::relations::boxes`]) with its legend, its notes and the focused relation in one
//! line; or, while there is no view to draw, what the tab waits for or what the keys cannot
//! tell, and the starting table's links as a list ([`crate::app::relations`]).

use crate::app::hover::PointerOn;
use crate::app::relations::Tone;
use crate::app::relations::boxes::{Boxes, HeadPart};
use crate::app::relations::flow::in_dash;
use crate::app::relations::layout::{Density, Fit, Lane, RowKind, START, TableCard, more_text};
use crate::app::relations::shimmer::{self, Glow};
use crate::app::{App, Focus};
use crate::icons::KeyMark;
use crate::text::{clip, slice_cols, width, wrap_words};
use crate::theme;
use crate::widgets::panel;
use datarig_core::relations::Stub;
use datarig_i18n::{Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::Widget;
use std::collections::{BTreeSet, HashMap};

pub(crate) fn draw_relations(app: &mut App, area: Rect, buf: &mut Buffer) {
    let title = match app.relations_start_label() {
        Some(name) => app.i18n.msg(&Msg::RelationsPanelTitle { name }),
        None => app.i18n.label(Label::PaneRelations),
    };
    let block = panel(&title, app.focus == Focus::Results, area.width);
    let inner = block.inner(area);
    block.render(area, buf);
    // The cards give up their types, then the words of the rows left out; then the lanes share
    // the view (the neighbours' references give way to `→`, then the widest lanes, down to a
    // floor each) before it pans.
    let view_w = inner.width.saturating_sub(2) as usize;
    let mut boxes = None;
    for fit in Fit::ALL {
        let Some(b) = app.relations_boxes_fit(fit, Some(view_w)) else { break };
        let fits = b.layout.width <= view_w;
        boxes = Some(b);
        if fits {
            break;
        }
    }
    if let Some(b) = boxes {
        // The card or the lines under the pointer, found in another frame, may be something
        // else in this one: dropped, and the view drawn again over what was there before it.
        let pointed = matches!(app.pointer_hover(), Some(PointerOn::RelationsCard(_) | PointerOn::RelationsLine(_)));
        let before = pointed.then(|| buf.clone());
        if draw_boxes(app, b, area, inner, buf)
            && let Some(before) = before
        {
            *buf = before;
            draw_relations(app, area, buf);
        }
        return;
    }
    app.relations_flow_frame(false);
    let w = inner.width.saturating_sub(1) as usize;
    // What the tab says wraps; a link stays on its line.
    let mut lines: Vec<(String, Tone)> = Vec::new();
    for (text, tone) in app.relations_lines() {
        match tone {
            Tone::Plain | Tone::Selected => lines.push((text, tone)),
            _ => lines.extend(wrap_words(&text, w.max(1)).into_iter().map(|l| (l, tone))),
        }
    }
    let height = inner.height as usize;
    // The selected link stays in view.
    let selected = lines.iter().position(|(_, t)| *t == Tone::Selected).unwrap_or(0);
    let top = (selected + 1).saturating_sub(height);
    for (i, (text, tone)) in lines.iter().skip(top).take(height).enumerate() {
        let style = tone_style(app, *tone);
        buf.set_stringn(inner.x + 1, inner.y + i as u16, text, w, style);
    }
}

fn tone_style(app: &App, tone: Tone) -> Style {
    let th = theme::cur();
    match tone {
        Tone::Plain => Style::new().fg(th.fg).bg(th.bg),
        Tone::Heading => Style::new().fg(th.fg).bg(th.bg).add_modifier(Modifier::BOLD),
        Tone::Note => Style::new().fg(th.fg_dim).bg(th.bg),
        Tone::Warning => Style::new().fg(th.warning).bg(th.bg),
        Tone::Error => Style::new().fg(th.error).bg(th.bg),
        Tone::Selected if app.focus == Focus::Results => Style::new().fg(th.fg).bg(th.bg).patch(th.selection),
        Tone::Selected => Style::new().fg(th.fg).bg(th.bg).add_modifier(Modifier::BOLD),
    }
}

/// The part of the layout on screen: its cell (`ox`, `oy`) at the screen's (`sx`, `sy`).
struct View {
    sx: u16,
    sy: u16,
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    /// What a popup over the view hides (with its margin), on screen.
    cover: Option<Rect>,
}

impl View {
    /// The screen cell of layout cell (`x`, `y`), when it is in the view.
    fn cell(&self, x: usize, y: usize) -> Option<(u16, u16)> {
        let on = (self.ox..self.ox + self.w).contains(&x) && (self.oy..self.oy + self.h).contains(&y);
        on.then(|| (self.sx + (x - self.ox) as u16, self.sy + (y - self.oy) as u16))
    }

    /// `text` from cell (`x`, `y`) of the layout, the part on screen.
    fn put(&self, buf: &mut Buffer, x: usize, y: usize, text: &str, style: Style) {
        if y < self.oy || y >= self.oy + self.h {
            return;
        }
        let (from, to) = (x.max(self.ox), (x + width(text)).min(self.ox + self.w));
        if from >= to {
            return;
        }
        let shown = slice_cols(text, from - x, to - from);
        let (sx, sy) = (self.sx + (from - self.ox) as u16, self.sy + (y - self.oy) as u16);
        buf.set_stringn(sx, sy, &shown, to - from, style);
    }

    /// A sweep's band over the `w` cells from cell (`x`, `y`) of the layout, a name drawn in
    /// `base`, `t` along the sweep.
    fn shine(&self, buf: &mut Buffer, (x, y, w): (usize, usize, usize), base: Color, (t, glow): (f32, Glow)) {
        for k in 0..w {
            if let (Some(at), Some(style)) = (self.cell(x + k, y), glow.name(base, shimmer::band(k, w, t))) {
                buf[at].set_style(style);
            }
        }
    }

    /// `text` from cell (`x`, `y`) when the whole of it is on screen, else nothing: a label
    /// is never cut (`0..1` must not read as `1`). Whether it was drawn.
    fn put_whole(&self, buf: &mut Buffer, x: usize, y: usize, text: &str, style: Style) -> bool {
        if x < self.ox || x + width(text) > self.ox + self.w || y < self.oy || y >= self.oy + self.h {
            return false;
        }
        // A popup over the view would cover part of it, or all of it: not drawn.
        let (sx, sy) = (self.sx + (x - self.ox) as u16, self.sy + (y - self.oy) as u16);
        let label = Rect::new(sx, sy, width(text) as u16, 1);
        if self.cover.is_some_and(|c| c.intersects(label)) {
            return false;
        }
        self.put(buf, x, y, text, style);
        true
    }
}

/// The header's parts that fit in `w` columns, the first ones first, four columns apart: each
/// `Label: value (key)`, the label and the key dim. Whole parts only (the first cut with `…`
/// when even it does not fit).
fn draw_header(buf: &mut Buffer, x: u16, y: u16, parts: &[HeadPart], w: usize) {
    let th = theme::cur();
    let (dim, value) = (Style::new().fg(th.fg_dim).bg(th.bg), Style::new().fg(th.fg).bg(th.bg));
    let spans = |p: &HeadPart| {
        let mut out = vec![(format!("{}: ", p.label), dim), (p.value.clone(), value)];
        out.extend(p.key.as_ref().map(|k| (format!(" ({k})"), dim)));
        out
    };
    let mut line: Vec<(String, Style)> = Vec::new();
    for p in parts {
        let mut next = line.clone();
        if !next.is_empty() {
            next.push(("    ".to_string(), value));
        }
        next.extend(spans(p));
        if next.iter().map(|(t, _)| width(t)).sum::<usize>() > w {
            break;
        }
        line = next;
    }
    if line.is_empty()
        && let Some(p) = parts.first()
    {
        let text: String = spans(p).into_iter().map(|(t, _)| t).collect();
        buf.set_stringn(x, y, clip(&text, w), w, value);
        return;
    }
    let mut at = 0;
    for (text, style) in line {
        buf.set_stringn(x + at as u16, y, &text, w - at, style);
        at += width(&text);
    }
}

/// The parts that fit in `w` columns joined with ` · `, the first ones first; whole parts only.
fn joined(parts: &[String], w: usize) -> String {
    let mut out = String::new();
    for p in parts {
        let next = if out.is_empty() { p.clone() } else { format!("{out} · {p}") };
        if width(&next) > w {
            break;
        }
        out = next;
    }
    out
}

/// The notes in one line: one that fits as it is, else how many, the first cut to fit, and the
/// key that shows them all.
fn notes_line(app: &App, b: &Boxes, w: usize) -> Option<String> {
    let first = b.notes.first()?;
    if b.notes.len() == 1 && width(first) <= w {
        return Some(first.clone());
    }
    let say = |first: String| {
        let (count, key) = (b.notes.len() as u64, b.notes_key.clone());
        app.i18n.msg(&Msg::RelationsNotes { count, first, key }).to_string()
    };
    let room = w.saturating_sub(width(&say(String::new())));
    Some(clip(&say(clip(first, room)), w))
}

/// The lines of the view a short screen keeps before the foot.
const MIN_VIEW: usize = 12;

/// The directions a cell of a line goes.
const L: u8 = 1;
const R: u8 = 2;
const U: u8 = 4;
const D: u8 = 8;

/// The glyph of a line's cell going `m` ways (a sum of [`L`], [`R`], [`U`], [`D`]); a straight
/// one dashed unless `solid`.
fn glyph(m: u8, solid: bool) -> &'static str {
    match m {
        L | R | 3 => ["┄", "─"][solid as usize],
        U | D | 12 => ["┆", "│"][solid as usize],
        6 => "└",
        5 => "┘",
        10 => "┌",
        9 => "┐",
        11 => "┬",
        7 => "┴",
        14 => "├",
        13 => "┤",
        _ => "┼",
    }
}

/// A card's border: corners (top left, top right, bottom left, bottom right), across, down, and
/// where a line meets its left and its right side.
type Frame = [&'static str; 8];
const DOUBLE: Frame = ["╔", "╗", "╚", "╝", "═", "║", "╢", "╟"];
const HEAVY: Frame = ["┏", "┓", "┗", "┛", "━", "┃", "┨", "┠"];
const ROUNDED: Frame = ["╭", "╮", "╰", "╯", "─", "│", "┤", "├"];
const DASHED: Frame = ["╭", "╮", "╰", "╯", "╌", "┆", "┤", "├"];
const HEAVY_DASHED: Frame = ["┏", "┓", "┗", "┛", "╍", "┇", "┨", "┠"];

/// Where lines meet the cards' borders: (card, cell) and whether one of them is lit.
type Joins = HashMap<(usize, (usize, usize)), bool>;

/// The lines through screen cell `at` in a frame's `hits` and `sets`.
fn routes_at<'a>(hits: &HashMap<(u16, u16), usize>, sets: &'a [Vec<usize>], at: &(u16, u16)) -> Option<&'a Vec<usize>> {
    hits.get(at).and_then(|&i| sets.get(i))
}

/// The view of `b`; `true` when it dropped the card or the lines under the pointer, found in a
/// frame whose cards or lines were others (drawn lit all the same).
fn draw_boxes(app: &mut App, b: Boxes, area: Rect, inner: Rect, buf: &mut Buffer) -> bool {
    let th = theme::cur();
    // Words and the view keep a blank column each side.
    let w = inner.width.saturating_sub(2) as usize;
    let x0 = inner.x + 1;
    draw_header(buf, x0, inner.y, &b.header, w);
    // From the bottom: the legend, the notes and the focused relation. A short screen leaves
    // out the notes first, then the legend, then the focused relation, to keep some lines of
    // the view.
    let dim = Style::new().fg(th.fg_dim).bg(th.bg);
    let height = inner.height as usize;
    // The header and a blank line, the view, a blank line, the foot.
    let room = |foot: usize| height.saturating_sub(2 + if foot > 0 { 1 + foot } else { 0 });
    let want = b.layout.height.min(MIN_VIEW);
    let focus_line = (clip(&b.focus_line, w), Style::new().fg(th.fg).bg(th.bg));
    let legend = (joined(&b.legend, w), dim);
    let notes = notes_line(app, &b, w).map(|n| (n, dim));
    let mut foot: Vec<(String, Style)> = Vec::new();
    if room(1) >= want {
        let with_legend = room(2) >= want;
        let with_notes = notes.is_some() && room(3) >= want;
        if with_legend {
            foot.push(legend);
        }
        if with_notes {
            foot.extend(notes);
        }
        foot.push(focus_line);
    }
    for (i, (text, style)) in foot.iter().enumerate() {
        let y = inner.y + (height - foot.len() + i) as u16;
        buf.set_stringn(x0, y, text, w, *style);
    }
    let vh = room(foot.len());
    let l = &b.layout;
    let Some(r) = app.tab_mut().doc.relations.as_mut() else { return false };
    if !r.detached {
        (r.pan, r.scroll) = l.scroll_to(b.focus, (w, vh), (r.pan, r.scroll));
    }
    r.pan = r.pan.min(l.width.saturating_sub(w));
    r.scroll = r.scroll.min(l.height.saturating_sub(vh));
    r.page = vh;
    // A layout narrower than the view in the middle, a shorter one a third of the way down.
    let (dx, dy) = (w.saturating_sub(l.width) / 2, vh.saturating_sub(l.height) / 3);
    let top = inner.y + 2;
    let (ox, oy) = (r.pan, r.scroll);
    // The search popup's place, as it is drawn over the view (the screen less the status bar).
    let screen = Rect { height: buf.area.height.saturating_sub(1), ..buf.area };
    let cover = app.overlays.chooser().and_then(|c| crate::widgets::chooser::chooser_rects(c, screen).1);
    let v = View { sx: x0 + dx as u16, sy: top + dy as u16, w: w - dx, h: vh - dy, ox, oy, cover };
    // What lies beyond the view: a mark on each side's border, how many lines above and below.
    let marks = Style::new().fg(th.fg).bg(th.bg);
    let middle = top + (vh / 2) as u16;
    if vh > 0 && v.ox > 0 {
        buf.set_stringn(inner.x - 1, middle, "‹", 1, marks);
    }
    if vh > 0 && v.ox + v.w < l.width {
        buf.set_stringn(inner.x + inner.width, middle, "›", 1, marks);
    }
    let beyond = [(v.oy, area.y, true), (l.height.saturating_sub(v.oy + v.h), area.y + area.height - 1, false)];
    for (count, y, up) in beyond {
        if count == 0 || area.height < 2 {
            continue;
        }
        let count = count as u64;
        let m = if up { Msg::RelationsScrollUp { count } } else { Msg::RelationsScrollDown { count } };
        let text = format!(" {} ", app.i18n.msg(&m));
        let tw = width(&text);
        // On the right of the border, clear of the title on the top one.
        let title = if up { width(&app.relations_start_label().unwrap_or_default()) + 16 } else { 2 };
        if tw + title + 2 <= area.width as usize {
            buf.set_stringn(area.x + area.width - 2 - tw as u16, y, &text, tw, marks);
        }
    }
    let hl = Style::new().fg(th.relations_lit()).bg(th.bg);
    let line_style = Style::new().fg(th.fg_muted).bg(th.bg);

    // The lines, cell by cell (only the rows on screen): what each cell joins, whether one of
    // its lines is lit, whether one is solid, and the frames of the dash (one bit per frame of
    // four) at which a lit line through it draws it lit; and where they meet the cards.
    let mut cells: HashMap<(usize, usize), (u8, bool, bool, u8)> = HashMap::new();
    // How far along its line from the starting card each lit cell is, and whether the line
    // leaves the start there (the wave's way).
    let mut along: HashMap<(usize, usize), (usize, bool)> = HashMap::new();
    // The routes through each cell, in order.
    let mut through: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    let mut joins: Joins = HashMap::new();
    let rows = v.oy..v.oy + v.h;
    let s = &l.cards[START];
    for (i, route) in l.routes.iter().enumerate() {
        let lit = b.lit.routes.contains(&i);
        let solid = !b.dashed.get(i).copied().unwrap_or(false);
        // The dash goes the way the key points, from the referencing table to the referenced
        // one: out from the start on the left, in to it on the right. A loop runs from its
        // referencing columns to the columns they reference, out along its points.
        let outward = route.lane == Lane::Left || route.card == START;
        let frames = |d: usize| (0..4).filter(|&f| in_dash(d, outward, f)).fold(0, |m, f| m | 1 << f);
        let mut mark = |x: usize, y: usize, m: u8, d: usize| {
            let c = cells.entry((x, y)).or_insert((0, false, false, 0));
            (c.0, c.1, c.2) = (c.0 | m, c.1 || lit, c.2 || solid);
            if lit {
                c.3 |= frames(d);
                along.entry((x, y)).or_insert((d, outward));
            }
            let routes = through.entry((x, y)).or_default();
            if routes.last() != Some(&i) {
                routes.push(i);
            }
        };
        // How far a cell is along the line from the starting card: the lines of one trunk
        // share their cells there, in step.
        let [p0, p1, p2, p3] = route.points;
        let (first, track) = (p0.0.abs_diff(p1.0), p1.1.abs_diff(p2.1));
        for (k, (a, z)) in [(p0, p1), (p2, p3)].into_iter().enumerate() {
            let (lo, hi) = (a.0.min(z.0), a.0.max(z.0));
            if rows.contains(&a.1) && lo < hi {
                for x in lo.max(v.ox.saturating_sub(1))..=hi.min(v.ox + v.w) {
                    let d = if k == 0 { x.abs_diff(p0.0) } else { first + track + x.abs_diff(p2.0) };
                    mark(x, a.1, if x > lo { L } else { 0 } | if x < hi { R } else { 0 }, d);
                }
            }
        }
        let (lo, hi) = (p1.1.min(p2.1), p1.1.max(p2.1));
        if lo < hi {
            for y in lo.max(v.oy)..=hi.min(v.oy + v.h) {
                mark(p1.0, y, if y > lo { U } else { 0 } | if y < hi { D } else { 0 }, first + y.abs_diff(p1.1));
            }
        }
        // The border cells the line leaves from and reaches.
        let start_x = if p0.0 < s.x { s.x } else { s.x + s.w - 1 };
        let c = &l.cards[route.card];
        let far_x = match (route.card == START, p3.0 < c.x) {
            (true, _) => start_x,
            (false, true) => c.x,
            (false, false) => c.x + c.w - 1,
        };
        for key in [(START, (start_x, p0.1)), (route.card, (far_x, p3.1))] {
            *joins.entry(key).or_default() |= lit;
        }
    }
    // The lit lines move while one is on screen: a soft wave where the colours blend, else the
    // dash; and a band sweeps the lit names.
    let shown = |&(x, y): &(usize, usize)| (v.ox..v.ox + v.w).contains(&x) && rows.contains(&y);
    let lit_shown = cells.iter().any(|(at, c)| c.1 && shown(at));
    let frames = app.relations_flow_frame(lit_shown);
    let glow = Glow::of(&th, app.color_depth);
    let sweep = frames.and_then(|(_, s)| shimmer::phase(s)).map(|t| (t, glow));
    for (&(x, y), &(m, lit, solid, dash)) in &cells {
        let style = match (lit, frames, along.get(&(x, y))) {
            (false, ..) => line_style,
            (true, Some((f, _)), Some(&(d, out))) if glow.smooth() => {
                hl.fg(glow.line(th.relations_lit(), shimmer::wave(d, out, f)))
            }
            (true, Some((f, _)), _) if dash & 1 << (f % 4) == 0 => line_style,
            (true, ..) => hl,
        };
        v.put(buf, x, y, glyph(m, solid), style);
    }
    // What the pointer finds on screen: on a line the routes through the cell, on a count the
    // routes it counts (drawn over the line).
    let on_line: HashMap<(u16, u16), Vec<usize>> =
        through.into_iter().filter_map(|((x, y), routes)| Some((v.cell(x, y)?, routes))).collect();
    let mut counted: HashMap<(u16, u16), Vec<usize>> = HashMap::new();
    // The counts at both ends, beside their cards with a cell of line between: at the starting
    // card one for each trunk; the lit ones last, over the others of their trunk. A count a fact
    // it rests on was not read is dim, lit or not.
    let mut order: Vec<usize> = (0..l.routes.len()).collect();
    order.sort_by_key(|i| b.lit.routes.contains(i));
    for i in order {
        let route = &l.routes[i];
        let lit = b.lit.routes.contains(&i);
        let style = |unknown: bool| match (unknown, lit) {
            (true, _) => dim,
            (false, true) => hl,
            (false, false) => line_style,
        };
        let looped = route.card == START;
        let [p0, .., p3] = route.points;
        let start = b.start_ends.get(i).copied().unwrap_or(route.start_end);
        let (s_label, f_label) = (start.label(), route.far_end.label());
        let sx = match route.lane {
            Lane::Left => p0.0.saturating_sub(width(s_label)),
            _ => p0.0 + 1,
        };
        let fx = match (route.lane, looped) {
            (Lane::Right, false) => p3.0.saturating_sub(width(f_label)),
            _ => p3.0 + 1,
        };
        for (x, y, label, unknown) in [(sx, p0.1, s_label, start.unknown), (fx, p3.1, f_label, route.far_end.unknown)] {
            if v.put_whole(buf, x, y, label, style(unknown)) {
                for at in (x..x + width(label)).filter_map(|x| v.cell(x, y)) {
                    counted.entry(at).or_default().push(i);
                }
            }
        }
    }
    for routes in counted.values_mut() {
        routes.sort_unstable();
        routes.dedup();
    }
    // Each set of routes once, in order, so a frame that draws the same lines numbers them alike;
    // a count's set no cell of a line has after them (the counts follow what is lit).
    let mut line_sets: Vec<Vec<usize>> = on_line.values().cloned().collect::<BTreeSet<_>>().into_iter().collect();
    let only_counted: BTreeSet<&Vec<usize>> = counted.values().filter(|s| !line_sets.contains(s)).collect();
    line_sets.extend(only_counted.into_iter().cloned().collect::<Vec<_>>());
    let id = |(at, routes): ((u16, u16), Vec<usize>)| Some((at, line_sets.iter().position(|s| *s == routes)?));
    let line_hits: HashMap<(u16, u16), usize> = on_line.into_iter().filter_map(id).collect();
    let count_hits: HashMap<(u16, u16), usize> = counted.into_iter().filter_map(id).collect();

    // The cards over the lines.
    let on = app.icons_on();
    let mut hits = Vec::new();
    for (i, c) in l.cards.iter().enumerate() {
        let (cx, cy) = (c.x as isize - v.ox as isize, c.y as isize - v.oy as isize);
        if cx + c.w as isize <= 0 || cy + c.h as isize <= 0 || cx >= v.w as isize || cy >= v.h as isize {
            continue;
        }
        draw_card(app, &b, &v, i, c, on, &joins, buf, sweep);
        let (x1, y1) = ((cx + c.w as isize).min(v.w as isize), (cy + c.h as isize).min(v.h as isize));
        let (x, y) = (cx.max(0), cy.max(0));
        let rect = Rect::new(v.sx + x as u16, v.sy + y as u16, (x1 - x) as u16, (y1 - y) as u16);
        hits.push((rect, i));
    }
    let cards: Vec<_> = l.cards.iter().map(|c| (c.node, c.stub.clone())).collect();
    let on = app.pointer_on;
    let Some(r) = app.tab_mut().doc.relations.as_mut() else { return false };
    // The lines drawn elsewhere on screen than in the last frame, or other lines (the counts
    // aside: they follow what is lit).
    let moved = r.line_hits.len() != line_hits.len()
        || line_hits
            .keys()
            .any(|at| routes_at(&r.line_hits, &r.line_sets, at) != routes_at(&line_hits, &line_sets, at));
    (r.hits, r.line_hits, r.count_hits, r.line_sets) = (hits, line_hits, count_hits, line_sets);
    // A card is the same card only while the view starts at the same table and its index names
    // the same table (a new start, keys read again or other columns lay the cards out anew).
    let was = std::mem::replace(&mut r.cards, cards);
    let same = |i: usize| was.get(i).is_some_and(|x| r.cards.get(i) == Some(x));
    let same_card = |c: usize| same(START) && same(c);
    // Lines found among other lines than this frame's, or a card that is another one now, are
    // not what the pointer was over: it is over neither until it moves.
    let stale = match on {
        Some(PointerOn::RelationsLine(_)) => moved,
        Some(PointerOn::RelationsCard(c)) => !same_card(c),
        _ => false,
    };
    if stale {
        app.drop_relations_hover();
    }
    stale
}

/// Card `i`: its border by kind (the start double, the focus heavy, a table the keys do not hold
/// dashed, the others rounded, the focused and the hovered one in the highlight colour) with a
/// joint where a line meets it, its title, and its rows with their marks and types; the rows
/// focus lights in the highlight colour. A `sweep` under way crosses the lit names.
#[allow(clippy::too_many_arguments)]
fn draw_card(
    app: &App,
    b: &Boxes,
    v: &View,
    i: usize,
    c: &TableCard,
    on: bool,
    joins: &Joins,
    buf: &mut Buffer,
    sweep: Option<(f32, Glow)>,
) {
    let th = theme::cur();
    let focused = i == b.focus;
    let frame = match (i == START, focused, c.stub.is_some()) {
        (true, ..) => DOUBLE,
        (false, true, true) => HEAVY_DASHED,
        (false, true, false) => HEAVY,
        (false, false, true) => DASHED,
        (false, false, false) => ROUNDED,
    };
    let hl = Style::new().fg(th.relations_lit()).bg(th.bg);
    let dim = Style::new().fg(th.fg_dim).bg(th.bg);
    let border = match (focused || b.hovered == Some(i), i == START) {
        (true, _) => hl,
        (false, true) => Style::new().fg(th.fg).bg(th.bg),
        (false, false) => Style::new().fg(th.border).bg(th.bg),
    };
    let base = Style::new().fg(th.fg).bg(th.bg);
    let bold = base.add_modifier(Modifier::BOLD);
    let across = frame[4].repeat(c.w.saturating_sub(2));
    v.put(buf, c.x, c.y, &format!("{}{across}{}", frame[0], frame[1]), border);
    v.put(buf, c.x, c.y + c.h - 1, &format!("{}{across}{}", frame[2], frame[3]), border);
    let blank = " ".repeat(c.w.saturating_sub(2));
    for y in c.y + 1..c.y + c.h - 1 {
        v.put(buf, c.x, y, frame[5], border);
        v.put(buf, c.x + 1, y, &blank, base);
        v.put(buf, c.x + c.w - 1, y, frame[5], border);
    }
    let line_style = Style::new().fg(th.fg_muted).bg(th.bg);
    for (&(_, (x, y)), &lit) in joins.iter().filter(|((card, _), _)| *card == i) {
        let glyph = if x == c.x { frame[6] } else { frame[7] };
        v.put(buf, x, y, glyph, if lit { hl } else { line_style });
    }
    let room = c.w.saturating_sub(4);
    let title = match (c.title.is_empty(), &c.stub) {
        (true, Some(Stub::Unseen { .. })) => app.i18n.label(Label::RelationsStubTitleUnseen).to_string(),
        _ => c.title.clone(),
    };
    let names = b.layout.density == Density::Names;
    let shown = clip(&title, room);
    let title_y = if names { c.y + 1 } else { c.y };
    if names {
        v.put(buf, c.x + 2, title_y, &shown, bold);
    } else if !title.is_empty() {
        v.put(buf, c.x + 1, title_y, &format!(" {shown} "), bold);
    }
    if let Some(sweep) = sweep
        && b.lit.cards.contains(&i)
    {
        v.shine(buf, (c.x + 2, title_y, width(&shown)), th.fg, sweep);
    }
    let caption = match &c.stub {
        Some(Stub::Unseen { .. }) => Some(Label::RelationsStubUnseen),
        Some(Stub::Missing { .. }) => Some(Label::RelationsStubMissing),
        Some(Stub::MissingOrUnseen { .. }) => Some(Label::RelationsStubMissingOrUnseen),
        None if i == START && b.layout.density == Density::Keys => Some(Label::RelationsDensityAll),
        None => None,
    };
    if let Some(words) = caption {
        let words = clip(&app.i18n.label(words), room);
        v.put(buf, c.x + 1, c.y + c.h - 1, &format!(" {words} "), dim);
    }
    if names {
        return;
    }
    let text_x = c.x + 8;
    for (ri, row) in c.rows.iter().enumerate() {
        let y = c.row_y(ri);
        let lit = b.lit.rows.contains(&(i, ri));
        let text = if lit { hl } else { base };
        match &row.kind {
            RowKind::Column { marks, .. } => {
                // Right-aligned in their five columns: `   PK`, `PK FK`, `UQ FK`.
                let first = if marks.pk { Some(KeyMark::Pk) } else { marks.unique.then_some(KeyMark::Uq) };
                let second = marks.fk.then_some(KeyMark::Fk);
                let (first, second) = if second.is_none() { (None, first) } else { (first, second) };
                for (k, end) in [(first, c.x + 4), (second, c.x + 7)] {
                    if let Some(k) = k {
                        let t = k.text(on);
                        v.put(buf, end.saturating_sub(width(t)), y, t, Style::new().fg(th.key_color(k)).bg(th.bg));
                    }
                }
                v.put(buf, text_x, y, &row.text, text);
                let slot = row.slot(c.typed);
                let sx = match c.typed {
                    true => (c.x + c.w - 2).saturating_sub(width(&slot)),
                    false => text_x + width(&row.text) + 1,
                };
                let end = match &row.note {
                    Some(note) => {
                        v.put(buf, sx, y, note, text);
                        if row.nullable() {
                            v.put(buf, sx + width(note), y, " ?", dim);
                        }
                        sx + width(note)
                    }
                    None => {
                        v.put(buf, sx, y, &slot, dim);
                        text_x + width(&row.text)
                    }
                };
                // A lit row's name and the table it references take the band.
                if let (true, Some(sweep)) = (lit, sweep) {
                    v.shine(buf, (text_x, y, end.saturating_sub(text_x)), th.relations_lit(), sweep);
                }
            }
            RowKind::Named => {
                v.put(buf, text_x, y, &row.text, text);
                if let (true, Some(sweep)) = (lit, sweep) {
                    v.shine(buf, (text_x, y, width(&row.text)), th.relations_lit(), sweep);
                }
            }
            RowKind::More(n) => {
                let more = match b.layout.fit {
                    Fit::Short => more_text(*n, true),
                    _ => app.i18n.msg(&Msg::RelationsMore { count: *n as u64 }).to_string(),
                };
                v.put(buf, text_x, y, &clip(&more, c.w.saturating_sub(10)), dim);
            }
        }
    }
}
