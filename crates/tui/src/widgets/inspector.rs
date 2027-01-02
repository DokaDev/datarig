//! The result inspector: a panel on the right of the results that
//! follows the grid's selection. The **Cell** tab shows the selected cell's whole value
//! (wrapped, JSON pretty-printed) with its type and length; the **Row** tab shows every column
//! of the selected row as `name: value`, with the column key marks, the grid's column
//! highlighted and kept in view; a click on another column (on the release over the one
//! pressed) moves the grid's cell to it. `Enter` keeps opening the cell viewer for very long
//! values.

use crate::app::action::{Action, GridAction};
use crate::app::hover::PointerOn;
use crate::app::{App, DetailTab, Keys, Results};
use crate::icons;
use crate::keymap::Ctx;
use crate::text::{clip, head, sanitize_cell, width, wrap_most, wrap_words};
use crate::theme;
use crate::widgets::grid::{GridState, ResultSet, Shown, viewer_text_of};
use crate::widgets::{panel, put};
use datarig_core::driver::KeyMarks;
use datarig_core::driver::Undecoded;
use datarig_i18n::{I18n, Label, Localized, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;

/// The panel's width for results `total` columns wide: 40% (24 to 60 columns), leaving the
/// grid at least 30; `None` when that leaves no room for it.
pub(crate) fn width_for(total: u16) -> Option<u16> {
    let w = (total * 4 / 10).clamp(24, 60).min(total.saturating_sub(30));
    (w >= 20).then_some(w)
}

/// The tab names as the panel's title shows them (`[Cell] Row`: the active one in brackets),
/// with the columns each one takes from the panel's left edge (a click there switches tabs).
pub(crate) fn tab_labels(i18n: &I18n, active: DetailTab) -> [(String, u16, u16); 2] {
    let mark = |label: Localized, on: bool| if on { format!("[{label}]") } else { label.to_string() };
    let cell = mark(i18n.label(Label::DetailTabCell), active == DetailTab::Cell);
    let row = mark(i18n.label(Label::DetailTabRow), active == DetailTab::Row);
    // The title starts after the corner and a blank; one blank between the two names.
    let cw = width(&cell) as u16;
    let rw = width(&row) as u16;
    [(cell, 2, 2 + cw), (row, 2 + cw + 1, 2 + cw + 1 + rw)]
}

/// The key marks of every result column, from the profile's key cache.
pub(crate) fn column_marks(app: &App, rs: &ResultSet) -> Vec<KeyMarks> {
    let keys = Some(app.tab_keys(app.tab()));
    rs.columns.iter().map(|c| keys.map(|k| k.marks(c.meta.origin.as_ref())).unwrap_or_default()).collect()
}

/// `text · 12 characters · 14 bytes` (or `text · NULL`; `varchar · 2 bytes` of a value not
/// decoded, whose bytes `undecoded` shows as `0x…`: it has no characters; of one that is not valid
/// UTF-16 the characters shown, its bytes being others).
fn describe(i18n: &I18n, type_name: &str, value: Option<&str>, undecoded: Option<Undecoded>) -> String {
    match (value, undecoded) {
        (None, _) => format!("{type_name} · {}", i18n.label(Label::ResultsNull)),
        (Some(_), Some(Undecoded::Utf16(text))) => {
            let chars = i18n.msg(&Msg::DetailChars { count: text.chars().count() as u64 });
            format!("{type_name} · {chars}")
        }
        (Some(_), Some(Undecoded::Bytes(hex))) => {
            let bytes = i18n.msg(&Msg::DetailBytes { count: (hex.len().saturating_sub(2) / 2) as u64 });
            format!("{type_name} · {bytes}")
        }
        (Some(v), None) => {
            let chars = i18n.msg(&Msg::DetailChars { count: v.chars().count() as u64 });
            if v.len() == v.chars().count() {
                format!("{type_name} · {chars}")
            } else {
                let bytes = i18n.msg(&Msg::DetailBytes { count: v.len() as u64 });
                format!("{type_name} · {chars} · {bytes}")
            }
        }
    }
}

pub(crate) fn draw_inspector(app: &mut App, area: Rect, buf: &mut Buffer) {
    // The title names the tabs, the active one in brackets, and the key that switches them:
    // `[Cell] Row · I`.
    let active = app.detail.tab;
    let [(cell, ..), (row, ..)] = tab_labels(&app.i18n, active);
    let key = app
        .keymap
        .hint_keys(crate::app::action::Action::DetailTab, crate::keymap::Ctx::Grid, app.enhanced_keys)
        .map(|k| crate::keymap::keys::label(&k));
    let title = match key {
        Some(k) => format!("{cell} {row} · {k}"),
        None => format!("{cell} {row}"),
    };
    let focused = app.focus == crate::app::Focus::Inspector;
    let block = panel(&Localized::verbatim(title), focused, area.width);
    let inner = block.inner(area);
    block.render(area, buf);
    if inner.height < 2 || inner.width < 8 {
        return;
    }
    let w = inner.width as usize;
    let body = inner;
    let t = app.tab();
    // A peek with the keys: its cursor's row (how a wide row of it is read).
    let (rs, g) = match app.peek_rows() {
        Some(p) => p,
        None => {
            let Results::Rows(rs) = &t.results else { return };
            (&**rs, &t.grid)
        }
    };
    if rs.rows.is_empty() && rs.edit.new_shown() == 0 {
        put(buf, body.x + 1, body.y, &app.i18n.label(Label::DetailNoRows), w - 1, dim());
        return;
    }
    // A new row (shown after the rows read) is no row of the result: never the one before it.
    // Nor is a row an Apply added (shown before them).
    if g.row >= rs.rows.len() {
        let label = match g.row - rs.rows.len() < rs.edit.applied_new() {
            true => Label::DetailAppliedRow,
            false => Label::DetailNewRow,
        };
        put(buf, body.x + 1, body.y, &app.i18n.label(label), w - 1, dim());
        // Why an Apply is refused for the cursor's cell of a new row, wrapped below.
        let draft = (g.row - rs.rows.len()).checked_sub(rs.edit.applied_new());
        let at = draft.and_then(|i| rs.edit.batch.drafts().get(i)).map(|d| crate::app::edit::RowAt::New(d.id));
        if let Some(why) = at.and_then(|at| app.problem_reason(at, g.inspected())) {
            let th = theme::cur();
            let style = Style::new().fg(th.edit_invalid.fg.unwrap_or(th.error));
            let room = (body.height as usize).saturating_sub(2);
            for (i, line) in wrap_words(&why, w - 1).into_iter().take(room).enumerate() {
                put(buf, body.x + 1, body.y + 2 + i as u16, &line, w - 1, style);
            }
        }
        app.layout.detail_list = Rect::default();
        return;
    }
    let marks = column_marks(app, rs);
    match active {
        DetailTab::Cell => draw_cell(app, rs, g, &marks, body, buf),
        DetailTab::Row => {
            let (first, list) = draw_row(app, rs, g, &marks, body, buf);
            // Scrolled since (or the pointer's column gone): what was under the pointer is not
            // there any more.
            let hovered = match app.pointer_on {
                Some(PointerOn::Detail(c)) => Some(g.order().place(c)),
                _ => None,
            };
            let lines = first..first + list.height as usize;
            if hovered.is_some_and(|at| first != app.detail.first || !lines.contains(&at)) {
                app.pointer_on = None;
            }
            app.detail.first = first;
            app.layout.detail_list = list;
        }
    }
}

fn dim() -> Style {
    let th = theme::cur();
    Style::new().fg(th.fg_dim).bg(th.bg)
}

/// The key marks in their colors from `x`; returns the columns used.
fn put_marks(m: KeyMarks, on: bool, x: u16, y: u16, room: usize, bg: Style, buf: &mut Buffer) -> u16 {
    let th = theme::cur();
    let mut used = 0u16;
    for k in icons::key_marks(m) {
        let text = format!("{} ", k.text(on));
        let tw = width(&text);
        if used as usize + tw >= room {
            break;
        }
        buf.set_stringn(x + used, y, &text, tw, Style::new().fg(th.key_color(k)).patch(bg));
        used += tw as u16;
    }
    used
}

/// The Cell tab: the column's marks and name, its type and length, then the value wrapped.
fn draw_cell(app: &App, rs: &ResultSet, g: &GridState, marks: &[KeyMarks], body: Rect, buf: &mut Buffer) {
    let th = theme::cur();
    let (row, col) = (g.row.min(rs.rows.len() - 1), g.inspected().min(rs.columns.len().saturating_sub(1)));
    let Some(column) = rs.columns.get(col) else { return };
    let w = body.width as usize - 1;
    let x = body.x + 1;
    let mut y = body.y;
    let bold = Style::new().fg(th.fg).bg(th.bg).add_modifier(Modifier::BOLD);
    let used =
        put_marks(marks.get(col).copied().unwrap_or_default(), app.icons_on(), x, y, w, Style::new().bg(th.bg), buf);
    put(buf, x + used, y, &column.meta.name, w.saturating_sub(used as usize), bold);
    y += 1;
    let not_read = app.i18n.label(Label::ResultsNotRead);
    let cell = rs.shown(row, col);
    let value = match cell {
        Shown::Text(v) => v,
        _ => None,
    };
    if cell == Shown::NotRead {
        put(buf, x, y, &not_read, w, dim());
        return;
    }
    let undecoded = value.and_then(|v| column.not_decoded(v));
    put(buf, x, y, &describe(&app.i18n, &column.meta.type_name, value, undecoded), w, dim());
    y += 2;
    let bottom = body.y + body.height;
    if y >= bottom {
        return;
    }
    let text = viewer_text_of(rs, row, col, &app.i18n).map(|(_, t)| t).unwrap_or_default();
    let style = if value.is_none() || undecoded.is_some() {
        Style::new().fg(th.null_fg).bg(th.bg).add_modifier(Modifier::ITALIC)
    } else {
        Style::new().fg(th.fg).bg(th.bg)
    };
    let room = (bottom - y) as usize;
    // One more than there is room for tells that there is more.
    let lines = wrap_most(&text, w, room + 1);
    let cut = lines.len() > room;
    let shown = if cut { room.saturating_sub(1) } else { lines.len() };
    for l in lines.iter().take(shown) {
        buf.set_stringn(x, y, l, w, style);
        y += 1;
    }
    if cut {
        put(
            buf,
            x,
            y,
            &app.i18n.msg(&Msg::DetailMore { key: app.key_for(Action::Grid(GridAction::ViewCell), Ctx::Grid) }),
            w,
            Style::new().fg(th.accent).bg(th.bg),
        );
    }
}

/// The Row tab: every column of the selected row, `name: value` on one line each (key marks
/// first), the selected column highlighted (dimmer without the focus) and kept in view, the
/// one under the pointer lit, or the one of the grid's cell under it.
/// Returns the first column drawn and where the entries are.
fn draw_row(
    app: &App,
    rs: &ResultSet,
    g: &GridState,
    marks: &[KeyMarks],
    body: Rect,
    buf: &mut Buffer,
) -> (usize, Rect) {
    let th = theme::cur();
    let t = app.tab();
    let row = g.row.min(rs.rows.len() - 1);
    let w = body.width as usize - 1;
    let x = body.x + 1;
    let mut y = body.y;
    let bottom = body.y + body.height;
    let keys_failed = matches!(app.tab_keys(t), Keys::Failed(_));
    if keys_failed && y < bottom {
        put(buf, x, y, &app.i18n.label(Label::DetailKeysUnknown), w, dim());
        y += 1;
    }
    let room = (bottom.saturating_sub(y)) as usize;
    let col = g.inspected().min(rs.columns.len().saturating_sub(1));
    // The columns are listed in the order shown, hidden ones in their places. As far as before,
    // unless the grid's column went out of view; never past the last column.
    let line = g.order().place(col);
    let mut first = app.detail.first;
    if line < first {
        first = line;
    } else if line >= first + room {
        first = line + 1 - room.max(1);
    }
    let first = first.min(rs.columns.len().saturating_sub(room));
    let list = Rect::new(body.x, y, body.width, room.min(rs.columns.len() - first) as u16);
    // The entry under the pointer, or the one of the cell under it in the row shown (the grid's,
    // or the peek's while it has the keys): lit as a hover is, never selected.
    let peeked = app.peek_rows().is_some();
    let hovered = match app.pointer_hover() {
        Some(PointerOn::Detail(c)) => Some(c),
        Some(PointerOn::Cell(r, c)) if r == row && !peeked => Some(c),
        Some(PointerOn::PeekCell(r, c)) if r == row && peeked => Some(c),
        _ => None,
    };
    let null = app.i18n.label(Label::ResultsNull);
    let on = app.icons_on();
    // The grid's column as strong as the grid's own cell: the selection where the focus is.
    let focused = app.focus == crate::app::Focus::Inspector;
    for ci in g.order().cols(rs.columns.len()).skip(first).take(room) {
        let column = &rs.columns[ci];
        let bg = if ci == col && focused {
            th.selection
        } else if ci == col {
            th.selection_unfocused()
        } else if hovered == Some(ci) {
            Style::new().bg(th.bg).patch(crate::widgets::hover_style())
        } else {
            Style::new().bg(th.bg)
        };
        buf.set_style(Rect::new(body.x, y, body.width, 1), bg);
        let mut cx = x + put_marks(marks.get(ci).copied().unwrap_or_default(), on, x, y, w, bg, buf);
        let name = format!("{}: ", column.meta.name);
        let left = w.saturating_sub((cx - x) as usize);
        cx += put(buf, cx, y, &name, left, Style::new().fg(th.fg_muted).patch(bg).add_modifier(Modifier::BOLD));
        let left = w.saturating_sub((cx - x) as usize);
        match rs.shown(row, ci) {
            Shown::Text(Some(v)) if column.not_decoded(v).is_some() => {
                let words = column.not_decoded_words(v, &app.i18n).unwrap_or_default();
                let style = Style::new().fg(th.null_fg).patch(bg).add_modifier(Modifier::ITALIC);
                put(buf, cx, y, &clip(&words, left), left, style)
            }
            Shown::Text(Some(v)) => {
                // In the colour of its kind as in the grid, a value as read only.
                let read = app.cell_kinds_on() && rs.over(row, ci).is_none();
                let kind = if read { th.cell(rs.cell_kind(row, ci, v), bg) } else { Style::new() };
                let style = Style::new().fg(th.fg).patch(kind).patch(bg);
                put(buf, cx, y, &clip(&sanitize_cell(head(v, left)), left), left, style)
            }
            Shown::Text(None) | Shown::Missing => {
                put(buf, cx, y, &null, left, Style::new().fg(th.null_fg).patch(bg).add_modifier(Modifier::ITALIC))
            }
            Shown::Label(l) => put(buf, cx, y, &app.i18n.label(l), left, dim().patch(bg)),
            Shown::NotRead => put(buf, cx, y, &app.i18n.label(Label::ResultsNotRead), left, dim().patch(bg)),
        };
        y += 1;
    }
    (first, list)
}

/// The most columns of a value that its one-line preview holds: more than any status bar has room for.
const PREVIEW_MOST: usize = 4_096;

/// The one-line preview of the selected cell for `detail_view = statusbar`.
/// A peek with the keys: its cursor's cell.
pub(crate) fn preview(app: &App) -> Option<Localized> {
    let t = app.tab();
    let peeked = t.peek.as_deref().filter(|_| app.peek_focused()).map(|p| match &p.state {
        crate::app::peek::PeekState::Rows(rs) => Some((&**rs, &p.grid)),
        _ => None,
    });
    let (rs, g) = match peeked {
        Some(p) => p?,
        None => {
            let Results::Rows(rs) = &t.results else { return None };
            (&**rs, &t.grid)
        }
    };
    let column = rs.columns.get(g.col)?;
    let value = match rs.shown(g.row, g.col) {
        Shown::Text(Some(v)) if column.not_decoded(v).is_some() => column.not_decoded_words(v, &app.i18n)?,
        Shown::Text(Some(v)) => sanitize_cell(head(v, PREVIEW_MOST)),
        Shown::Text(None) => app.i18n.label(Label::ResultsNull).to_string(),
        Shown::Label(l) => app.i18n.label(l).to_string(),
        Shown::NotRead => app.i18n.label(Label::ResultsNotRead).to_string(),
        Shown::Missing => return None,
    };
    Some(app.i18n.msg(&Msg::DetailPreview { column: column.meta.name.clone(), value }))
}
