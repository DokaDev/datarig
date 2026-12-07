//! The chooser (a list to pick from, with a `/` filter), the lists to pick from with a typed
//! filter ([`crate::widgets::list_picker`]) and the name input dialog.

use crate::app::App;
use crate::app::chooser::{Chooser, ChooserPurpose, NamePurpose};
use crate::app::key_picker;
use crate::app::overlay::OverlayKind;
use crate::app::profiles::Field;
use crate::icons;
use crate::text::{Align, fit, wrap_path, wrap_words};
use crate::theme;
use crate::widgets::dialog::{button_row, centered, modal};
use crate::widgets::put;
use datarig_core::profile::color::ProfileColor;
use datarig_i18n::{Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::path::Path;

/// Where chooser `c` sits in `area`: its box, and for the Relations search the box with a blank
/// cell around it, which it clears (the Relations view leaves out a count it would cut).
pub(crate) fn chooser_rects(c: &Chooser, area: Rect) -> (Rect, Option<Rect>) {
    let w = area.width.saturating_sub(8).min(56);
    let rows = c.visible().len().clamp(1, (area.height as usize).saturating_sub(6).max(1));
    let rect = centered(area, w, rows as u16 + 4);
    let margin = matches!(c.purpose, ChooserPurpose::RelationsSearch(_)).then(|| {
        let (x, y) = (rect.x.saturating_sub(1).max(area.x), rect.y.saturating_sub(1).max(area.y));
        let right = (rect.x + rect.width + 1).min(area.x + area.width);
        let bottom = (rect.y + rect.height + 1).min(area.y + area.height);
        Rect::new(x, y, right - x, bottom - y)
    });
    (rect, margin)
}

/// Draw the chooser; returns the hardware cursor while its filter is typed.
pub(crate) fn draw_chooser(app: &mut App, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    let th = theme::cur();
    let icons_on = app.icons_on();
    let c = app.overlays.chooser()?;
    let title = app.i18n.label(c.title);
    let footer = app.i18n.label(Label::ChooserKeys);
    let visible = c.visible();
    let rows = visible.len().clamp(1, (area.height as usize).saturating_sub(6).max(1));
    let (rect, margin) = chooser_rects(c, area);
    // Over the Relations view, a blank cell around it: no piece of a card or a line touches it.
    if let Some(m) = margin {
        buf.set_style(m, th.base());
        for y in m.y..m.y + m.height {
            for x in m.x..m.x + m.width {
                buf[(x, y)].set_symbol(" ");
            }
        }
    }
    let inner = modal(rect, &title, &footer, buf);
    let iw = inner.width as usize;
    let filter_style = Style::new().fg(th.fg).bg(th.surface);
    put(buf, inner.x + 1, inner.y, "/", 1, Style::new().fg(th.accent).bg(th.surface).add_modifier(Modifier::BOLD));
    // Keep the selection on screen; the rows stay put while it moves among them.
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::Chooser), app.now());
    let c = app.overlays.chooser_mut()?;
    c.press.drawn(when.0, when.1);
    if c.selected < c.scroll {
        c.scroll = c.selected;
    } else if c.selected >= c.scroll + rows {
        c.scroll = c.selected + 1 - rows;
    }
    c.scroll = c.scroll.min(visible.len().saturating_sub(rows));
    c.list = Rect::new(inner.x, inner.y + 2, inner.width, rows as u16);
    let first = c.scroll;
    let c = app.overlays.chooser()?;
    for (row, &i) in visible.iter().enumerate().skip(first).take(rows) {
        let y = inner.y + 2 + (row - first) as u16;
        let bg = if row == c.selected {
            th.selection
        } else if c.hover == Some(row) {
            crate::widgets::hover_style()
        } else {
            Style::new().bg(th.surface)
        };
        buf.set_stringn(inner.x, y, fit("", iw, Align::Left), iw, bg);
        let (value, text) = &c.items[i];
        // What the item looks like: the color's dot, the icon's glyph.
        let lead = match (&c.purpose, value) {
            (ChooserPurpose::Form(Field::Color), Some(v)) => {
                ProfileColor::parse(v).map(|pc| ("● ", theme::profile_color(pc)))
            }
            (ChooserPurpose::Form(Field::Color), None) => Some(("○ ", th.fg_muted)),
            _ => None,
        };
        let mut x = inner.x + 1;
        if let Some((dot, color)) = lead {
            x += put(buf, x, y, dot, 2, Style::new().fg(color).patch(bg));
        }
        if let (ChooserPurpose::Form(Field::Icon), true) = (&c.purpose, icons_on) {
            let glyph = value.as_deref().and_then(icons::by_name).unwrap_or(icons::UNKNOWN_DRIVER);
            x += put(buf, x, y, &format!("{glyph} "), 2, Style::new().fg(th.fg).patch(bg));
        }
        put(buf, x, y, text, (inner.x + inner.width).saturating_sub(x + 1) as usize, Style::new().fg(th.fg).patch(bg));
    }
    if visible.is_empty() {
        let none = app.i18n.label(Label::ChooserNone);
        put(buf, inner.x + 1, inner.y + 2, &none, iw.saturating_sub(2), Style::new().fg(th.fg_dim).bg(th.surface));
    }
    let c = app.overlays.chooser_mut()?;
    let filtering = c.filtering;
    let input = Rect::new(inner.x + 3, inner.y, inner.width.saturating_sub(4), 1);
    let cx = c.filter.render(input, buf, filter_style, filtering, false, None);
    filtering.then_some((cx, inner.y))
}

/// Draw the list to pick from on top; returns the hardware cursor (its filter).
pub(crate) fn draw_picker(app: &mut App, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    let top = app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::Picker);
    let now = app.now();
    let i18n = &app.i18n;
    let title = i18n.label(app.overlays.picker()?.title());
    let footer = i18n.label(Label::PickerKeys);
    let (placeholder, none) = (i18n.label(Label::MenuFilterHint), i18n.label(Label::ChooserNone));
    let p = app.overlays.picker_mut()?;
    // A table's earlier filters: the selected one's texts in full under the list.
    if let crate::app::picker::Picker::FilterHistory { items, list, .. } = p {
        let of =
            |i: &usize, w: usize| items.get(*i).map(|e| crate::app::filter_history::preview(e, w)).unwrap_or_default();
        let lines = crate::app::filter_history::PREVIEW_LINES;
        return Some(list.draw_with_preview(
            area,
            buf,
            (&title, &footer),
            (&placeholder, &none),
            top,
            now,
            Some((lines, &of)),
        ));
    }
    Some(p.draw(area, buf, (&title, &footer), (&placeholder, &none), top, now))
}

/// Draw the name input; returns the hardware cursor (its input).
pub(crate) fn draw_name_input(app: &mut App, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    if let Some(NamePurpose::NewDatabaseFile { dir }) = app.overlays.name_input().map(|n| n.purpose.clone()) {
        return draw_new_database_file(app, area, buf, &dir);
    }
    let th = theme::cur();
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::NameInput), app.now());
    let n = app.overlays.name_input()?;
    let title = app.i18n.msg(&n.title);
    let footer = app.i18n.label(Label::NameKeys);
    let error = n.error.map(|e| app.i18n.label(e));
    let w = area.width.saturating_sub(8).min(56);
    // A long error wraps (up to three lines) and the box grows for it.
    let lines = error.as_ref().map(|e| crate::text::wrap_words(e, (w as usize).saturating_sub(4))).unwrap_or_default();
    let lines = &lines[..lines.len().min(3)];
    // The input, a blank line, the error's lines (one at least), a blank line, the buttons.
    let errors = lines.len().max(1) as u16;
    let rect = centered(area, w, 6 + errors);
    let inner = modal(rect, &title, &footer, buf);
    for (i, l) in lines.iter().enumerate() {
        put(
            buf,
            inner.x + 1,
            inner.y + 2 + i as u16,
            l,
            (inner.width as usize).saturating_sub(2),
            Style::new().fg(th.error).bg(th.surface),
        );
    }
    let labels = [app.i18n.label(Label::DialogButtonOk), app.i18n.label(Label::DialogButtonCancel)];
    let n = app.overlays.name_input_mut()?;
    button_row(buf, inner, inner.y + 3 + errors, &labels, Some(0), &mut n.buttons, when);
    let input = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), 1);
    let cx = n.input.render(input, buf, Style::new().fg(th.fg).patch(th.selection), true, false, None);
    Some((cx, inner.y))
}

/// The name input of a new database file: the folder it goes into (a long one wrapped at its
/// separators), the name, what the file will be or why the name is refused, the buttons.
fn draw_new_database_file(app: &mut App, area: Rect, buf: &mut Buffer, dir: &Path) -> Option<(u16, u16)> {
    let th = theme::cur();
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::NameInput), app.now());
    let n = app.overlays.name_input()?;
    let title = app.i18n.label(Label::NewDbFileTitle);
    let footer = app.i18n.label(Label::NewDbFileKeys);
    let w = area.width.saturating_sub(8).min(56);
    let width = (w as usize).saturating_sub(4);
    let folder = key_picker::shown_folder(dir, app.home().as_deref());
    let place = wrap_path(&app.i18n.msg(&Msg::NewDbFileIn { folder: folder.clone() }), &folder, width);
    let place = &place[..place.len().min(3)];
    // Why the name is refused takes the place of the note.
    let (below, color) = match n.error {
        Some(e) => (app.i18n.label(e), th.error),
        None => (app.i18n.label(Label::NewDbFileNote), th.fg_muted),
    };
    let below = wrap_words(&below, width);
    let below = &below[..below.len().min(3)];
    let name = format!("{}:", app.i18n.label(Label::NewDbFileName));
    // The folder, a blank line, the name, the note, a blank line, the buttons.
    let rows = place.len() + below.len() + 4;
    let rect = centered(area, w, rows as u16 + 2);
    let inner = modal(rect, &title, &footer, buf);
    let (x, iw) = (inner.x + 1, (inner.width as usize).saturating_sub(2));
    for (i, l) in place.iter().enumerate() {
        put(buf, x, inner.y + i as u16, l, iw, Style::new().fg(th.fg).bg(th.surface));
    }
    let y = inner.y + place.len() as u16 + 1;
    let lw = put(buf, x, y, &name, iw, Style::new().fg(th.accent).bg(th.surface)) + 1;
    for (i, l) in below.iter().enumerate() {
        put(buf, x, y + 1 + i as u16, l, iw, Style::new().fg(color).bg(th.surface));
    }
    let labels = [app.i18n.label(Label::DialogButtonOk), app.i18n.label(Label::DialogButtonCancel)];
    let n = app.overlays.name_input_mut()?;
    button_row(buf, inner, y + 2 + below.len() as u16, &labels, Some(0), &mut n.buttons, when);
    let input = Rect::new(x + lw, y, inner.width.saturating_sub(lw + 2), 1);
    let cx = n.input.render(input, buf, Style::new().fg(th.fg).patch(th.selection), true, false, None);
    Some((cx, y))
}
