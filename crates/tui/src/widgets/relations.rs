//! A Relations tab's body: the start line, what the tab waits for or what the keys cannot
//! tell, and the starting table's links ([`crate::app::relations`]).

use crate::app::relations::Tone;
use crate::app::{App, Focus};
use crate::text::wrap_words;
use crate::theme;
use crate::widgets::panel;
use datarig_i18n::Label;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;

pub(crate) fn draw_relations(app: &mut App, area: Rect, buf: &mut Buffer) {
    let th = theme::cur();
    let title = app.i18n.label(Label::PaneRelations);
    let block = panel(&title, app.focus == Focus::Results, area.width);
    let inner = block.inner(area);
    block.render(area, buf);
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
        let style = match tone {
            Tone::Plain => Style::new().fg(th.fg).bg(th.bg),
            Tone::Heading => Style::new().fg(th.fg).bg(th.bg).add_modifier(Modifier::BOLD),
            Tone::Note => Style::new().fg(th.fg_dim).bg(th.bg),
            Tone::Warning => Style::new().fg(th.warning).bg(th.bg),
            Tone::Error => Style::new().fg(th.error).bg(th.bg),
            Tone::Selected if app.focus == Focus::Results => Style::new().fg(th.fg).bg(th.bg).patch(th.selection),
            Tone::Selected => Style::new().fg(th.fg).bg(th.bg).add_modifier(Modifier::BOLD),
        };
        buf.set_stringn(inner.x + 1, inner.y + i as u16, text, w, style);
    }
}
