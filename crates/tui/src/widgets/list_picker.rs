//! A list to pick one entry from, with a typed filter: its entries (each a label, a hint after
//! it and the value it stands for, optionally a colored mark before the label and a badge after
//! it) and, last, an entry that makes a new one ("New SSH tunnel…"). The dialog that shows it acts on what [`ListPicker::key`] and
//! [`ListPicker::mouse`] return.
//!
//! The keys are those of the tab list and the action menu: typing filters the entries, ranked
//! as they rank theirs (a label that starts with the text, then a word of it, then its letters
//! in order), then the entries whose hint has the text; `↓`/`↑`, `Ctrl+N`/`Ctrl+P` and
//! `Tab`/`Shift+Tab` move around the ends; `Enter` picks the selected entry; `Esc` cancels. The
//! new entry is listed whatever the filter, so it is always there to pick. With the mouse, as
//! the other lists: a press arms a row and the release over it picks it (not right after the
//! list came on top), the pointer only highlights the row under it, the wheel moves the
//! selection and a click outside the list does nothing. An entry that cannot be picked is
//! listed (struck through) but neither `Enter` nor a click picks it.
//!
//! [`ListPicker::draw_with_preview`] keeps a few lines under the list, after a rule, for what
//! the selected entry holds in full (a label cut to its column).

use crate::app::overlay::Press;
use crate::text::{Align, fit, width};
use crate::theme;
use crate::widgets::dialog::{centered, modal};
use crate::widgets::put;
use crate::widgets::text_input::{InputResult, TextInput};
use datarig_i18n::Localized;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use std::time::Instant;

/// The lines a preview shows for an entry's value, at a width ([`ListPicker::draw_with_preview`]).
pub type Preview<'a, T> = dyn Fn(&T, usize) -> Vec<Line<'static>> + 'a;

/// An entry of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry<T> {
    pub value: T,
    pub label: String,
    /// Shown dimmed after the label (empty: nothing); the filter finds the text in it too.
    pub hint: String,
    /// A mark before the label in its color (an environment's `●`); when an entry has one,
    /// every label leaves room for it.
    pub mark: Option<(String, Color)>,
    /// A badge after the label, its text and style as drawn (an environment's ` PROD ` chip,
    /// [`crate::app::App::badge_chip`]).
    pub badge: Option<(String, Style)>,
    /// The hint in parts, each in its tone (an environment's rules); drawn instead of `hint`
    /// when there are any (`hint` keeps the same words).
    pub hint_tones: Vec<(String, crate::app::environments::RuleTone)>,
    /// Listed but not picked (a driver the app has none for): dimmed and struck through, its
    /// hint says why.
    pub disabled: bool,
}

impl<T> Entry<T> {
    /// An entry of `value` with `label` and `hint`, no mark and no badge.
    pub fn new(value: T, label: String, hint: String) -> Self {
        Entry { value, label, hint, mark: None, badge: None, hint_tones: Vec::new(), disabled: false }
    }
}

/// A row of the list as shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// Entry `i` of the entries given.
    Entry(usize),
    /// The entry that makes a new one.
    New,
}

/// What a key or the mouse did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    /// Still open.
    Pending,
    /// This entry's value was picked: the list closes.
    Picked(T),
    /// The new entry was picked: the list closes.
    New,
    /// Closed without picking anything.
    Cancelled,
}

pub struct ListPicker<T> {
    entries: Vec<Entry<T>>,
    /// The new entry's label (`None`: there is none).
    new_label: Option<String>,
    pub filter: TextInput,
    /// The rows shown: the entries the filter lets through, best first, then the new entry.
    rows: Vec<Row>,
    /// Index into `rows`.
    selected: usize,
    /// First row shown, and where the rows were drawn (mouse), kept by the renderer.
    scroll: usize,
    list: Rect,
    /// The row under the pointer (highlighted; the selection does not move to it).
    hover: Option<usize>,
    /// The row a press armed: it is picked on the release over it (still that entry, whatever
    /// was typed in between).
    press: Press<Row>,
    /// The entry of the value the list was opened on: selected while nothing is typed.
    current: Option<usize>,
    /// The widest the box is drawn.
    max_width: u16,
}

impl<T: Clone + PartialEq> ListPicker<T> {
    /// A list of `entries`, then the new entry labelled `new_label` (if any), the entry whose
    /// value is `current` selected (the first one when none is).
    pub fn new(entries: Vec<Entry<T>>, new_label: Option<String>, current: Option<&T>) -> Self {
        let mut p = ListPicker {
            entries,
            new_label,
            filter: TextInput::default(),
            rows: Vec::new(),
            selected: 0,
            scroll: 0,
            list: Rect::default(),
            hover: None,
            press: Press::default(),
            current: None,
            max_width: 56,
        };
        p.current = current.and_then(|c| p.entries.iter().position(|e| e.value == *c));
        p.refilter();
        p
    }

    /// Drawn up to `w` columns wide (56 by default): for hints that say more.
    pub fn with_max_width(mut self, w: u16) -> Self {
        self.max_width = w;
        self
    }

    pub fn entries(&self) -> &[Entry<T>] {
        &self.entries
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The selected row (`None`: nothing is listed).
    pub fn selected(&self) -> Option<Row> {
        self.rows.get(self.selected).copied()
    }

    /// The value of the selected entry (`None`: nothing, or the new entry, is selected).
    pub fn selected_value(&self) -> Option<&T> {
        match self.selected()? {
            Row::Entry(i) => Some(&self.entries[i].value),
            Row::New => None,
        }
    }

    /// The row under the pointer.
    pub fn hover(&self) -> Option<usize> {
        self.hover
    }

    /// Where the rows were last drawn.
    pub fn list_area(&self) -> Rect {
        self.list
    }

    /// The label a row shows.
    pub fn label(&self, row: Row) -> &str {
        match row {
            Row::Entry(i) => &self.entries[i].label,
            Row::New => self.new_label.as_deref().unwrap_or_default(),
        }
    }

    /// Work the rows out again from the filter; the best match is selected (with nothing typed,
    /// the current value's entry).
    fn refilter(&mut self) {
        let query = self.filter.text().trim().to_lowercase();
        // A hint is found by a part of it: its letters spread out would match too much.
        let in_hint = |hint: &str| (!query.is_empty() && hint.to_lowercase().contains(&query)).then_some(3);
        let mut hits: Vec<(u8, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                crate::app::menu::rank(&query, &[&e.label]).or_else(|| in_hint(&e.hint)).map(|r| (r, i))
            })
            .collect();
        hits.sort();
        self.rows = hits.into_iter().map(|(_, i)| Row::Entry(i)).collect();
        if self.new_label.is_some() {
            self.rows.push(Row::New);
        }
        let current = self.current.filter(|_| query.is_empty());
        self.selected = current.and_then(|c| self.rows.iter().position(|r| *r == Row::Entry(c))).unwrap_or(0);
        self.hover = None;
    }

    /// Select the next (`d = 1`) or previous row, around the ends.
    fn step(&mut self, d: isize) {
        let n = self.rows.len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + d).rem_euclid(n) as usize;
        }
    }

    /// What picking the selected row does (nothing on an entry that cannot be picked).
    fn pick(&self) -> Outcome<T> {
        match self.selected() {
            Some(Row::Entry(i)) if self.entries[i].disabled => Outcome::Pending,
            Some(Row::Entry(i)) => Outcome::Picked(self.entries[i].value.clone()),
            Some(Row::New) => Outcome::New,
            None => Outcome::Pending,
        }
    }

    /// A key (`repeat`: held down): typing filters, the arrows, `Ctrl+N`/`Ctrl+P` and `Tab`
    /// move, `Enter` picks, `Esc` cancels.
    pub fn key(&mut self, key: &KeyEvent, repeat: bool) -> Outcome<T> {
        let (plain, ctrl) = (key.modifiers.is_empty(), key.modifiers == KeyModifiers::CONTROL);
        // The rows or the scroll may change: the highlight under the pointer goes.
        self.hover = None;
        match key.code {
            KeyCode::Down | KeyCode::Tab if plain => self.step(1),
            KeyCode::Char('n') if ctrl => self.step(1),
            KeyCode::Up if plain => self.step(-1),
            KeyCode::BackTab => self.step(-1),
            KeyCode::Char('p') if ctrl => self.step(-1),
            KeyCode::Esc | KeyCode::Enter if repeat => {}
            KeyCode::Esc if plain => return Outcome::Cancelled,
            KeyCode::Enter if plain => return self.pick(),
            _ => {
                if self.filter.handle_key(key) == InputResult::Changed {
                    self.refilter();
                }
            }
        }
        Outcome::Pending
    }

    /// Text pasted while it has the keyboard: into its filter.
    pub fn paste(&mut self, text: &str) {
        self.filter.insert_str(text);
        self.refilter();
    }

    /// The row drawn at (x, y).
    fn row_at(&self, x: u16, y: u16) -> Option<usize> {
        self.list
            .contains(Position::new(x, y))
            .then(|| self.scroll + usize::from(y - self.list.y))
            .filter(|i| *i < self.rows.len())
    }

    /// The mouse at `now`: a row is picked on the release over the row pressed, a click on the
    /// filter line puts the cursor there, the wheel moves the selection; anything else (a click
    /// outside the list) does nothing.
    pub fn mouse(&mut self, m: &MouseEvent, now: Instant) -> Outcome<T> {
        match m.kind {
            MouseEventKind::ScrollDown => return self.key(&KeyEvent::from(KeyCode::Down), false),
            MouseEventKind::ScrollUp => return self.key(&KeyEvent::from(KeyCode::Up), false),
            _ => {}
        }
        let row = self.row_at(m.column, m.row);
        if let Some(r) = self.press.press(m.kind, row.map(|i| self.rows[i]), now)
            && let Some(i) = self.rows.iter().position(|x| *x == r)
        {
            self.selected = i;
            return self.pick();
        }
        if m.kind == MouseEventKind::Down(MouseButton::Left) && row.is_none() {
            self.filter.click(m.column, m.row);
        }
        Outcome::Pending
    }

    /// The pointer moved to (x, y) with no button held: the row under it is highlighted (not
    /// the selected one, where it would not show), and a press it armed lost its release.
    /// `true` when the highlight changed.
    pub fn pointer(&mut self, x: u16, y: u16) -> bool {
        self.press.disarm();
        let h = self.row_at(x, y).filter(|i| *i != self.selected);
        std::mem::replace(&mut self.hover, h) != h
    }

    /// It came on top again: presses count only after [`crate::app::overlay::ARM_DELAY`].
    pub fn rearm(&mut self) {
        self.press = Press::default();
    }

    /// Draw it centered in `area` (`top`: it has the mouse); `none` is said when no entry
    /// matches the filter, `placeholder` while there is none. Returns the hardware cursor (the
    /// filter's).
    pub fn draw(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        texts: (&Localized, &Localized),
        notes: (&str, &str),
        top: bool,
        now: Instant,
    ) -> (u16, u16) {
        self.draw_with_preview(area, buf, texts, notes, top, now, None)
    }

    /// [`ListPicker::draw`], with `preview` (`Some((lines, of))`): `lines` rows kept under the
    /// list after a rule, filled by `of` from the selected entry's value and the width there
    /// (cut to `lines`; empty while no entry is selected).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_with_preview(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        (title, footer): (&Localized, &Localized),
        (placeholder, none): (&str, &str),
        top: bool,
        now: Instant,
        preview: Option<(u16, &Preview<'_, T>)>,
    ) -> (u16, u16) {
        let th = theme::cur();
        self.press.drawn(top, now);
        // No entry matches: a line says so above the new entry.
        let note = usize::from(!self.rows.iter().any(|r| matches!(r, Row::Entry(_))));
        let w = area.width.saturating_sub(8).min(self.max_width);
        // The preview's lines and its rule.
        let extra = preview.as_ref().map_or(0, |(n, _)| n + 1);
        let room = (area.height as usize).saturating_sub(6 + usize::from(extra)).max(1);
        let rows = (self.rows.len() + note).clamp(1, room);
        let rect = centered(area, w, rows as u16 + 4 + extra);
        let inner = modal(rect, title, footer, buf);
        let iw = inner.width as usize;
        let base = Style::new().bg(th.surface);
        // The hints in a column after the widest label with its badge (at most half the box where
        // there are any, so a narrow one still shows some of them); the marks before the labels, when there are.
        let marks = self.entries.iter().any(|e| e.mark.is_some());
        let badge_w = |e: &Entry<T>| e.badge.as_ref().map_or(0, |(b, _)| width(b) + 1);
        let hints = self.entries.iter().any(|e| !e.hint.is_empty() || !e.hint_tones.is_empty());
        let most = if hints { iw.saturating_sub(6) / 2 } else { iw.saturating_sub(2) };
        let label_w = self.entries.iter().map(|e| width(&e.label) + badge_w(e)).max().unwrap_or(0).min(most);
        put(buf, inner.x + 1, inner.y, "›", 1, base.fg(th.accent).add_modifier(Modifier::BOLD));
        if note == 1 {
            put(buf, inner.x + 1, inner.y + 2, none, iw.saturating_sub(2), base.fg(th.fg_dim));
        }
        // Keep the selection on screen; the rows stay put while it moves among them.
        let shown = rows - note.min(rows - 1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + shown {
            self.scroll = self.selected + 1 - shown;
        }
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(shown));
        let y0 = inner.y + 2 + note.min(rows - 1) as u16;
        self.list = Rect::new(inner.x, y0, inner.width, shown.min(self.rows.len()) as u16);
        for (i, row) in self.rows.iter().enumerate().skip(self.scroll).take(shown) {
            let y = y0 + (i - self.scroll) as u16;
            let bg = if i == self.selected {
                th.selection
            } else if self.hover == Some(i) {
                crate::widgets::hover_style()
            } else {
                base
            };
            buf.set_stringn(inner.x, y, fit("", iw, Align::Left), iw, bg);
            let room = |x: u16| (inner.x + inner.width).saturating_sub(x + 1) as usize;
            let mut x = inner.x + 1;
            match *row {
                Row::Entry(e) => {
                    let e = &self.entries[e];
                    if marks {
                        if let Some((m, c)) = &e.mark {
                            put(buf, x, y, m, 2, Style::new().fg(*c).patch(bg));
                        }
                        x += 2;
                    }
                    let label = if e.disabled {
                        Style::new().fg(th.fg_dim).add_modifier(Modifier::CROSSED_OUT)
                    } else {
                        Style::new().fg(th.fg)
                    };
                    let used = put(buf, x, y, &e.label, room(x).min(label_w), label.patch(bg));
                    if let Some((b, chip)) = &e.badge {
                        let bx = x + used + 1;
                        let left = (label_w + 1).saturating_sub(usize::from(used)).min(room(bx));
                        put(buf, bx, y, b, left, *chip);
                    }
                    let hx = x + label_w as u16 + 2;
                    if !e.hint_tones.is_empty() {
                        let mut hx = hx;
                        for (t, tone) in &e.hint_tones {
                            hx += put(buf, hx, y, t, room(hx), tone.style().patch(bg));
                        }
                    } else if !e.hint.is_empty() {
                        put(buf, hx, y, &e.hint, room(hx), Style::new().fg(th.fg_dim).patch(bg));
                    }
                }
                Row::New => {
                    // In the labels' column.
                    if marks {
                        x += 2;
                    }
                    let label = self.new_label.as_deref().unwrap_or_default();
                    put(buf, x, y, label, room(x), Style::new().fg(th.accent).patch(bg));
                }
            }
        }
        if let Some((n, of)) = preview {
            let y = inner.y + 2 + rows as u16;
            let rule = "─".repeat(iw);
            put(buf, inner.x, y, &rule, iw, base.fg(th.border));
            let lines = self.selected_value().map(|v| of(v, iw.saturating_sub(2))).unwrap_or_default();
            for (i, line) in lines.iter().take(usize::from(n)).enumerate() {
                let line = line.clone().patch_style(base);
                buf.set_line(inner.x + 1, y + 1 + i as u16, &line, inner.width.saturating_sub(2));
            }
        }
        let input = Rect::new(inner.x + 3, inner.y, inner.width.saturating_sub(4), 1);
        let cx = self.filter.render(input, buf, base.fg(th.fg), true, false, None);
        if self.filter.text().is_empty() {
            put(buf, input.x, input.y, placeholder, input.width as usize, base.fg(th.fg_dim));
        }
        (cx, inner.y)
    }
}

#[cfg(test)]
mod tests;
