//! The list of what the config file has that this version does not know ([`crate::app::unread`]): each
//! with its line and what follows, under a head for the kind of it; below, the selected one in full and
//! what can be done about it.

use crate::app::App;
use crate::app::overlay::OverlayKind;
use crate::text::{Align, clip, cut_middle, fit, width, wrap_words};
use crate::theme;
use crate::widgets::dialog::{button_row, centered, modal};
use crate::widgets::put;
use datarig_core::config::part::Unread;
use datarig_i18n::{Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// The dialog is at most this wide.
const MAX_W: u16 = 100;
/// The lines of the list that stay on a short screen before the text below it is cut.
const LIST_LEAST: usize = 3;

pub(crate) fn draw_unread(app: &mut App, area: Rect, buf: &mut Buffer) {
    let th = theme::cur();
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::Unread), app.now());
    let Some(list) = app.overlays.unread() else { return };
    let i18n = &app.i18n;
    let w = area.width.saturating_sub(4).min(MAX_W);
    let iw = usize::from(w).saturating_sub(4);
    let surface = |fg| Style::new().fg(fg).bg(th.surface);
    let groups = app.unread_groups();
    let entries: Vec<&Unread> = groups.iter().flat_map(|(_, found)| found.iter().copied()).collect();
    // What it says of an entry is written again after each save.
    let selected = list.selected.min(entries.len().saturating_sub(1));
    let intro = wrap_words(&i18n.label(Label::UnknownIntro), iw);
    let about = |u: &Unread| {
        let mut lines = wrap_words(&app.unread_notice(u).render(i18n), iw);
        // One whose value is not understood says itself what to do.
        if !(u.value && u.effect == datarig_core::config::part::Effect::Default) {
            lines.extend(wrap_words(&i18n.label(Label::UnknownWay), iw));
        }
        lines
    };
    let below = entries.get(selected).map(|u| about(u)).unwrap_or_default();
    let path = app.config_file();
    // The box keeps its size while the selection moves: room for the longest text.
    let text_room = entries.iter().map(|u| about(u).len()).max().unwrap_or(0) + usize::from(path.is_some());
    // The lines of the list: `None` for a head.
    let mut lines: Vec<(Option<usize>, String)> = Vec::new();
    for (head, found) in &groups {
        lines.push((None, i18n.label(*head).to_string()));
        for _ in found {
            let n = lines.iter().filter(|(e, _)| e.is_some()).count();
            lines.push((Some(n), String::new()));
        }
    }
    // Border (2), the intro and a blank line, the list, a rule, the text, a blank line, the button.
    let most = usize::from(area.height);
    let fixed = 2 + intro.len() + 1 + 1 + 1 + 1;
    let text_room = text_room.min(most.saturating_sub(fixed + LIST_LEAST));
    let shown = lines.len().min(most.saturating_sub(fixed + text_room)).max(1);
    let rect = centered(area, w, (fixed + text_room + shown) as u16);
    let inner = modal(rect, &i18n.label(Label::UnknownTitle), &i18n.label(Label::UnknownKeys), buf);
    let (x, bottom) = (inner.x + 1, inner.y + inner.height);
    let mut y = inner.y;
    let text = |y: u16, t: &str, style: Style, buf: &mut Buffer| {
        if y < bottom {
            put(buf, x, y, t, iw, style);
        }
    };
    for l in &intro {
        text(y, l, surface(th.fg_muted), buf);
        y += 1;
    }
    y += 1;
    // The selected line on screen, and the head above it when it is the first of its group.
    let at = lines.iter().position(|(e, _)| *e == Some(selected)).unwrap_or(0);
    let first = if at > 0 && lines[at - 1].0.is_none() { at - 1 } else { at };
    let scroll = list.scroll.min(first).max((at + 1).saturating_sub(shown)).min(lines.len().saturating_sub(shown));
    let line_text = |u: &Unread| {
        let line = u.line.map_or_else(|| "?".to_string(), |l| l.to_string());
        i18n.msg(&Msg::UnknownLine { line }).to_string()
    };
    let line_w = entries.iter().map(|u| width(&line_text(u))).max().unwrap_or(0);
    let key_w = entries.iter().map(|u| width(&App::unread_key(u))).max().unwrap_or(0).min(iw * 2 / 5);
    let mut rows = Vec::new();
    let list_top = y;
    for (entry, head) in lines.iter().skip(scroll).take(shown) {
        let row = Rect::new(inner.x, y, inner.width, 1);
        match entry {
            None => text(y, head, surface(th.accent).add_modifier(Modifier::BOLD), buf),
            Some(i) => {
                let u = entries[*i];
                let bg = if *i == selected { th.selection } else { Style::new().bg(th.surface) };
                buf.set_style(row, bg);
                let brief_w = iw.saturating_sub(2 + line_w + 2 + key_w + 2);
                let parts = [
                    (format!("  {}  ", fit(&line_text(u), line_w, Align::Left)), th.fg_muted),
                    (format!("{}  ", fit(&cut_middle(&App::unread_key(u), key_w), key_w, Align::Left)), th.fg),
                    (clip(&app.unread_brief(u), brief_w), th.accent_warm),
                ];
                let mut cx = x;
                for (t, color) in parts {
                    let room = usize::from((x + iw as u16).saturating_sub(cx));
                    cx += put(buf, cx, y, &t, room, Style::new().fg(color).patch(bg)) as u16;
                }
                rows.push((row, *i));
            }
        }
        y += 1;
    }
    // At the right end of the list's first and last lines: how many are out of view.
    let (above, under) = (scroll, lines.len().saturating_sub(scroll + shown));
    for (count, at, up) in [(above, list_top, true), (under, y.saturating_sub(1), false)] {
        if count == 0 || (up && shown == 1 && under > 0) {
            continue;
        }
        let count = count as u64;
        let m = if up { Msg::SessionViewMoreAbove { count } } else { Msg::SessionViewMoreBelow { count } };
        let more = format!(" {} ", i18n.msg(&m));
        let cx = (x + iw as u16).saturating_sub(width(&more) as u16).max(x);
        put(buf, cx, at, &more, iw, surface(th.fg_dim));
    }
    if y < bottom {
        buf.set_stringn(inner.x, y, "─".repeat(inner.width.into()), inner.width.into(), surface(th.border));
    }
    y += 1;
    let below = below.into_iter().map(|l| (l, th.fg)).chain(path.map(|p| (cut_middle(&p, iw), th.fg_dim)));
    for (k, (l, color)) in below.take(text_room).enumerate() {
        put(buf, x, y + k as u16, &l, iw, surface(color));
    }
    y += text_room as u16 + 1;
    let labels = [i18n.label(Label::DialogButtonClose)];
    let Some(list) = app.overlays.unread_mut() else { return };
    (list.selected, list.scroll, list.rows) = (selected, scroll, rows);
    button_row(buf, inner, y, &labels, Some(0), &mut list.buttons, when);
}
