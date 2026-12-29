//! Single-line text input used by the command line and the profile form.
//!
//! Same rules as the editor: the cursor moves by grapheme cluster, the screen
//! column is the sum of preceding grapheme widths, and [`TextInput::render`] returns where the
//! real terminal cursor belongs so IME preedit shows up in place. It remembers where and how it
//! was drawn, so [`TextInput::click`] puts the cursor under the pointer. There is no selection.

use crate::text::grapheme_width;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputResult {
    Changed,
    Moved,
    Ignored,
}

#[derive(Clone, Debug, Default)]
pub struct TextInput {
    text: String,
    /// Cursor position in graphemes.
    cursor: usize,
    /// First visible display column.
    scroll: usize,
    /// Where the last render drew it, and what it masked (for the mouse, and for `Ctrl+W`).
    drawn: Rect,
    drawn_mask: bool,
    drawn_hide: Vec<(usize, usize)>,
}

pub const MASK: &str = "•";

/// What an input of one line does not hold: each is put in as a space.
const LINE_BREAKS: [char; 2] = ['\n', '\r'];

impl TextInput {
    pub fn new(text: &str) -> Self {
        let mut t = Self::default();
        t.set(text);
        t
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the text was cut at its start and at its end where it was drawn last.
    pub fn cut(&self) -> (bool, bool) {
        let total: usize = cells(&self.text, self.drawn_mask, &self.drawn_hide).iter().map(|c| c.1).sum();
        (self.scroll > 0, total > self.scroll + self.drawn.width as usize)
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether `text` is held as it is ([`TextInput::set`] puts a space for a line break).
    pub fn holds(text: &str) -> bool {
        !text.contains(LINE_BREAKS)
    }

    /// Replace the content (a line break becomes a space); cursor goes to the end.
    pub fn set(&mut self, text: &str) {
        self.text = text.replace(LINE_BREAKS, " ");
        self.cursor = self.len();
        self.scroll = 0;
    }

    fn len(&self) -> usize {
        self.text.graphemes(true).count()
    }

    fn byte_at(&self, g: usize) -> usize {
        self.text.graphemes(true).take(g).map(str::len).sum()
    }

    /// Where the cursor is, in bytes of the text.
    pub fn cursor_byte(&self) -> usize {
        self.byte_at(self.cursor)
    }

    /// Replace the bytes `range` of the text (on grapheme boundaries) with `s`, the cursor after
    /// it: a completion accepted. A range past the text or inside a grapheme changes nothing.
    pub fn replace(&mut self, range: Range<usize>, s: &str) {
        let starts: Vec<usize> = self.text.grapheme_indices(true).map(|(i, _)| i).chain([self.text.len()]).collect();
        if range.start > range.end || !starts.contains(&range.start) || !starts.contains(&range.end) {
            return;
        }
        let s = s.replace(LINE_BREAKS, " ");
        self.text.replace_range(range.clone(), &s);
        self.cursor = self.text[..range.start + s.len()].graphemes(true).count();
    }

    pub fn insert_str(&mut self, s: &str) {
        let s = s.replace("\r\n", " ").replace(['\n', '\r'], " ");
        if s.is_empty() {
            return;
        }
        let b = self.byte_at(self.cursor);
        self.text.insert_str(b, &s);
        self.cursor = self.text[..b + s.len()].graphemes(true).count();
    }

    /// Delete the word before the cursor (`Ctrl+W`): the blanks before it, then a run of
    /// letters, digits and `_`, or of other symbols. What the last render masked (all of the
    /// text, or a byte range such as a DSN's password) is one word whatever it holds, so the key
    /// never shows where the words of a secret end.
    pub fn delete_word_back(&mut self) -> InputResult {
        let (mask, hide) = (self.drawn_mask, &self.drawn_hide);
        // 0: a blank, 1: a letter, digit or `_`, 2: another symbol, 3: masked.
        let class = |&(at, g): &(usize, &str)| {
            if mask || hide.iter().any(|(s, e)| at >= *s && at < *e) {
                3
            } else if g.chars().all(char::is_whitespace) {
                0
            } else if g.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                1
            } else {
                2
            }
        };
        let gs: Vec<(usize, &str)> = self.text.grapheme_indices(true).take(self.cursor).collect();
        let mut a = gs.len();
        while a > 0 && class(&gs[a - 1]) == 0 {
            a -= 1;
        }
        if a > 0 {
            let run = class(&gs[a - 1]);
            while a > 0 && class(&gs[a - 1]) == run {
                a -= 1;
            }
        }
        if a == gs.len() {
            return InputResult::Ignored;
        }
        let (from, to) = (self.byte_at(a), self.byte_at(self.cursor));
        self.text.drain(from..to);
        self.cursor = a;
        InputResult::Changed
    }

    pub fn handle_key(&mut self, k: &KeyEvent) -> InputResult {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('u') if ctrl => {
                let b = self.byte_at(self.cursor);
                if b == 0 {
                    return InputResult::Ignored;
                }
                self.text.drain(..b);
                self.cursor = 0;
                InputResult::Changed
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                InputResult::Moved
            }
            KeyCode::Char('w') if ctrl => self.delete_word_back(),
            KeyCode::Char(c) if !ctrl && !alt => {
                let mut buf = [0u8; 4];
                self.insert_str(c.encode_utf8(&mut buf));
                InputResult::Changed
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let (a, b) = (self.byte_at(self.cursor - 1), self.byte_at(self.cursor));
                self.text.drain(a..b);
                self.cursor -= 1;
                InputResult::Changed
            }
            KeyCode::Delete if self.cursor < self.len() => {
                let (a, b) = (self.byte_at(self.cursor), self.byte_at(self.cursor + 1));
                self.text.drain(a..b);
                InputResult::Changed
            }
            KeyCode::Left if self.cursor > 0 => {
                self.cursor -= 1;
                InputResult::Moved
            }
            KeyCode::Right if self.cursor < self.len() => {
                self.cursor += 1;
                InputResult::Moved
            }
            KeyCode::Home => {
                self.cursor = 0;
                InputResult::Moved
            }
            KeyCode::End => {
                self.cursor = self.len();
                InputResult::Moved
            }
            _ => InputResult::Ignored,
        }
    }

    /// A click at screen (x, y): on the input as last drawn, the cursor goes before the grapheme
    /// under the pointer (either half of a wide one), or to the end past the text. `false` when
    /// the click is not on the input.
    pub fn click(&mut self, x: u16, y: u16) -> bool {
        let a = self.drawn;
        if !a.contains(ratatui::layout::Position::new(x, y)) {
            return false;
        }
        let col = self.scroll + usize::from(x - a.x);
        let mut at = 0;
        let mut cursor = None;
        for (i, (_, w)) in cells(&self.text, self.drawn_mask, &self.drawn_hide).into_iter().enumerate() {
            if col < at + w {
                cursor = Some(i);
                break;
            }
            at += w;
        }
        self.cursor = cursor.unwrap_or_else(|| self.len());
        true
    }

    /// A click at (x, y) on this input as drawn into `area` (`focused`: drawn with the keys,
    /// nothing masked) by a copy of it: the cursor goes where [`TextInput::click`] puts it after
    /// a render there. `false` when (x, y) is not in `area`.
    pub fn click_at(&mut self, area: Rect, focused: bool, x: u16, y: u16) -> bool {
        let cells = cells(&self.text, false, &[]);
        let cursor_x: usize = cells.iter().take(self.cursor).map(|c| c.1).sum();
        let total: usize = cells.iter().map(|c| c.1).sum();
        self.scroll = fit_scroll(self.scroll, cursor_x, total, usize::from(area.width), focused);
        (self.drawn, self.drawn_mask, self.drawn_hide) = (area, false, Vec::new());
        self.click(x, y)
    }

    /// The cursor before the grapheme that holds byte `at` of the text (at its end past it).
    pub fn set_cursor_byte(&mut self, at: usize) {
        self.cursor = self.text.grapheme_indices(true).take_while(|(i, g)| i + g.len() <= at).count();
    }

    /// Draw into a one-line `area` (`mask` replaces every grapheme with `•`, `hide` masks a
    /// byte range, e.g. a password inside a DSN). An unfocused input shows its beginning.
    /// Returns the screen column of the cursor.
    pub fn render(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        style: Style,
        focused: bool,
        mask: bool,
        hide: Option<(usize, usize)>,
    ) -> u16 {
        self.draw(area, buf, style, focused, mask, hide.as_slice(), &[])
    }

    /// Draw as [`TextInput::render`] does, with several byte ranges masked (`hide`).
    pub fn render_hiding(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        style: Style,
        focused: bool,
        hide: &[(usize, usize)],
    ) -> u16 {
        self.draw(area, buf, style, focused, false, hide, &[])
    }

    /// Draw as [`TextInput::render`] does (nothing masked), each grapheme in `style` with the
    /// style of the first span holding its first byte patched over it (`spans`: byte ranges of
    /// the text, e.g. the tokens of a highlighter).
    pub fn render_spans(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        style: Style,
        focused: bool,
        spans: &[(Range<usize>, Style)],
    ) -> u16 {
        self.draw(area, buf, style, focused, false, &[], spans)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        style: Style,
        focused: bool,
        mask: bool,
        hide: &[(usize, usize)],
        spans: &[(Range<usize>, Style)],
    ) -> u16 {
        let w = area.width as usize;
        (self.drawn, self.drawn_mask, self.drawn_hide) = (area, mask, hide.to_vec());
        if w == 0 {
            return area.x;
        }
        buf.set_stringn(area.x, area.y, " ".repeat(w), w, style);
        let cells = cells(&self.text, mask, hide);
        let cursor_x: usize = cells.iter().take(self.cursor).map(|c| c.1).sum();
        let total: usize = cells.iter().map(|c| c.1).sum();
        self.scroll = fit_scroll(self.scroll, cursor_x, total, w, focused);
        let mut x = 0;
        let mut b = 0;
        let starts: Vec<usize> = self
            .text
            .graphemes(true)
            .map(|g| {
                b += g.len();
                b - g.len()
            })
            .collect();
        for ((g, gw), at) in cells.into_iter().zip(starts) {
            if x >= self.scroll + w {
                break;
            }
            let style = spans.iter().find(|(r, _)| r.contains(&at)).map_or(style, |(_, s)| style.patch(*s));
            if x >= self.scroll && x + gw <= self.scroll + w {
                buf.set_stringn(area.x + (x - self.scroll) as u16, area.y, g, gw.max(1), style);
            } else if x + gw > self.scroll {
                // Wide grapheme cut by the viewport edge: blank the visible half.
                for px in x.max(self.scroll)..(x + gw).min(self.scroll + w) {
                    buf.set_stringn(area.x + (px - self.scroll) as u16, area.y, " ", 1, style);
                }
            }
            x += gw;
        }
        area.x + (cursor_x.saturating_sub(self.scroll)).min(w - 1) as u16
    }
}

/// The first column shown in `w` columns (`scroll` before), the cursor at column `cursor_x`
/// of a text `total` columns wide: kept in view while `focused`, else the beginning.
fn fit_scroll(scroll: usize, cursor_x: usize, total: usize, w: usize, focused: bool) -> usize {
    // Never scrolled further than the text (and the cursor after it) needs.
    let scroll = scroll.min((total + 1).saturating_sub(w));
    // Keep one column free for the cursor at the end.
    if !focused {
        0
    } else if cursor_x < scroll {
        cursor_x
    } else if cursor_x >= scroll + w {
        cursor_x + 1 - w
    } else {
        scroll
    }
}

/// (shown text, width) of each grapheme of `text`: `mask` shows every one as `•`, `hide` the
/// ones in its byte ranges.
fn cells<'a>(text: &'a str, mask: bool, hide: &[(usize, usize)]) -> Vec<(&'a str, usize)> {
    let mut b = 0;
    text.graphemes(true)
        .map(|g| {
            let hidden = mask || hide.iter().any(|(s, e)| b >= *s && b < *e);
            b += g.len();
            if hidden { (MASK, 1) } else { (g, grapheme_width(g)) }
        })
        .collect()
}

#[cfg(test)]
mod tests;
