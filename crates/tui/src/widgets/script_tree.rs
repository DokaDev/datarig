//! The folder tree of the saved queries: "save as" with a name field below the
//! tree, "open" with a filter line; of the file system for a file of the profile form (the SSH
//! key file, the database file, a TLS file) and for where an export goes; and of folders only, to
//! pick one.

use crate::app::App;
use crate::app::key_picker::{self, KeyLook};
use crate::app::script_tree::{TreeFocus, TreeMode, TreeRow};
use crate::icons;
use crate::text::{Align, fit};
use crate::theme;
use crate::widgets::dialog::{centered, modal};
use crate::widgets::put;
use datarig_core::scripts;
use datarig_i18n::Label;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// Draw the tree dialog; returns the hardware cursor while its name or filter has the keyboard.
pub(crate) fn draw_script_tree(app: &mut App, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    let th = theme::cur();
    let icons_on = app.icons_on();
    let t = app.overlays.script_tree()?;
    let save = matches!(t.mode, TreeMode::Save { .. });
    let key_file = t.mode == TreeMode::KeyFile;
    let export = matches!(t.mode, TreeMode::ExportPath(_));
    let folder_mode = matches!(t.mode, TreeMode::Folder(_));
    let (title, footer, field) = match t.mode {
        TreeMode::Save { .. } => {
            (app.i18n.label(Label::NameSaveScript), app.i18n.label(Label::ScriptTreeKeysSave), Label::ScriptTreeName)
        }
        TreeMode::Open => (
            app.i18n.label(Label::ChooserOpenScriptTitle),
            app.i18n.label(Label::ScriptTreeKeysOpen),
            Label::ScriptTreeFilter,
        ),
        TreeMode::KeyFile => {
            let (keys, field) = match t.file.sql {
                Some(key_picker::SqlPick::Open | key_picker::SqlPick::Import) => {
                    (Label::FilePickOpenKeys, Label::KeyPickerFilter)
                }
                Some(key_picker::SqlPick::SaveAs(_)) => (Label::FilePickSaveKeys, Label::FilePickSaveName),
                None if t.file.is_key_file() => (Label::KeyPickerKeys, Label::KeyPickerFilter),
                None if t.file.makes_database() => (Label::FilePickDatabaseKeys, Label::KeyPickerFilter),
                None => (Label::FilePickKeys, Label::KeyPickerFilter),
            };
            (app.i18n.label(t.file.title()), app.i18n.label(keys), field)
        }
        TreeMode::Folder(pick) => {
            (app.i18n.label(pick.title()), app.i18n.label(Label::FolderPickKeys), Label::ScriptTreeFilter)
        }
        TreeMode::ExportPath(_) => {
            (app.i18n.label(Label::ExportPathTitle), app.i18n.label(Label::ExportPathKeys), Label::KeyPickerFilter)
        }
    };
    let field = app.i18n.label(field).to_string();
    // Key file and export path modes: the folder shown, `~/…` under the home folder.
    let top = if key_file || export {
        key_picker::shown_dir(&t.root, app.home().as_deref())
    } else if folder_mode {
        app.i18n.label(Label::ChooserFolderTop).to_string()
    } else {
        app.i18n.label(Label::ExplorerScripts).to_string()
    };
    let unreadable = app.i18n.label(Label::ScriptTreeUnreadable).to_string();
    let too_slow = app.i18n.label(Label::ScriptTreeTooSlow).to_string();
    let reading = app.i18n.label(Label::ScriptTreeReading).to_string();
    let kind_unknown = app.i18n.label(Label::ScriptTreeKindUnknown).to_string();
    let not_utf8 = app.i18n.label(Label::ScriptTreeNotUtf8).to_string();
    let save_here = app.i18n.label(Label::ExportPathSaveHere).to_string();
    let error = t.error.as_ref().map(|e| app.i18n.msg(e).to_string());
    let error_path = t.error.as_ref().and_then(super::dialog::shown_path).map(str::to_string);
    let rows = t.rows();
    let selected = t.selected();
    let tree_focus = t.focus == TreeFocus::Tree;
    let w = area.width.saturating_sub(8).min(72);
    // The tree, a rule, the field and an error line.
    let list_h = rows.len().clamp(3, (area.height as usize).saturating_sub(10).max(3)) as u16;
    let rect = centered(area, w, list_h + 6);
    let inner = modal(rect, &title, &footer, buf);
    let iw = inner.width as usize;
    let list = Rect::new(inner.x, inner.y, inner.width, list_h);
    // Keep the selection on screen unless the wheel moved the rows away from it.
    let t = app.overlays.script_tree_mut()?;
    let h = list_h as usize;
    if !t.detached {
        if selected < t.scroll {
            t.scroll = selected;
        } else if selected >= t.scroll + h {
            t.scroll = selected + 1 - h;
        }
    }
    t.scroll = t.scroll.min(rows.len().saturating_sub(h));
    t.list = list;
    let scroll = t.scroll;
    let t = app.overlays.script_tree()?;
    for (i, (row, depth)) in rows.iter().enumerate().skip(scroll).take(h) {
        let y = list.y + (i - scroll) as u16;
        let bg = match (i == selected, tree_focus) {
            (true, true) => th.selection,
            (true, false) => Style::new().bg(th.surface_alt),
            _ => Style::new().bg(th.surface),
        };
        buf.set_stringn(list.x, y, fit("", iw, Align::Left), iw, bg);
        let mut x = list.x + (*depth * 2) as u16;
        let right = list.x + list.width;
        let room = |x: u16| right.saturating_sub(x + 1) as usize;
        let dim = Style::new().fg(th.fg_dim).patch(bg);
        let arrow = match t.is_open(row) {
            Some(true) => "▾ ",
            Some(false) => "▸ ",
            None => "  ",
        };
        x += put(buf, x, y, arrow, room(x), dim);
        let (text, style) = match row {
            TreeRow::Up => ("../".to_string(), Style::new().fg(th.accent).patch(bg)),
            // The folder shown, while it is first read: not known yet (the first of those
            // tried is shown only once it is known to be the one).
            TreeRow::Top if t.disk.reading_shown() => (String::new(), Style::new().fg(th.fg).patch(bg)),
            TreeRow::Top => {
                let text = if top.ends_with(['/', '\\']) || folder_mode { top.clone() } else { format!("{top}/") };
                // A folder of the file system too long for its row keeps its end (its name).
                let text = if key_file || export { crate::text::clip_start(&text, room(x)) } else { text };
                (text, Style::new().fg(th.fg).patch(bg).add_modifier(Modifier::BOLD))
            }
            TreeRow::Folder(p) => {
                if (folder_mode || key_file || export) && icons_on {
                    x += put(buf, x, y, &format!("{} ", icons::FOLDER), room(x), Style::new().fg(th.accent).patch(bg));
                }
                (format!("{}/", scripts::display_name(p, true)), Style::new().fg(th.accent).patch(bg))
            }
            // Key file mode: the whole name; likely keys stand out, public keys and the like
            // are dimmed (the database file's: what does not look like a database is dimmed).
            TreeRow::File(p) if key_file => {
                let name = p.rsplit('/').next().unwrap_or(p).to_string();
                let style = match t.file.look(&name) {
                    KeyLook::Likely => Style::new().fg(th.accent_warm).patch(bg).add_modifier(Modifier::BOLD),
                    KeyLook::Dim => Style::new().fg(th.fg_dim).patch(bg),
                    KeyLook::Other => Style::new().fg(th.fg).patch(bg),
                };
                if icons_on {
                    x += put(buf, x, y, &format!("{} ", icons::FILE), room(x), style);
                }
                (name, style)
            }
            // Export path mode: files are dimmed (a file of that name would be replaced).
            TreeRow::File(p) if export => {
                if icons_on {
                    x += put(buf, x, y, &format!("{} ", icons::FILE), room(x), dim);
                }
                (p.rsplit('/').next().unwrap_or(p).to_string(), dim)
            }
            TreeRow::File(p) => {
                if icons_on {
                    x += put(buf, x, y, &format!("{} ", icons::SCRIPT), room(x), dim);
                }
                (scripts::display_name(p, false).to_string(), Style::new().fg(th.fg).patch(bg))
            }
        };
        x += put(buf, x, y, &text, room(x), style);
        // Key file and export path modes: a folder being read, one that took too long, an
        // entry of unknown kind.
        let rel = match row {
            TreeRow::Top => Some(""),
            TreeRow::Folder(p) => Some(p.as_str()),
            TreeRow::Up | TreeRow::File(_) => None,
        };
        let being_read = rel.is_some_and(|r| t.disk.reading(r));
        if export && *row == TreeRow::Top && !t.unreadable(row) && !being_read {
            put(buf, x + 2, y, &save_here, room(x + 2), Style::new().fg(th.accent).patch(bg));
        }
        if being_read {
            let at = if text.is_empty() { x } else { x + 1 };
            put(buf, at, y, &reading, room(at), Style::new().fg(th.fg_muted).patch(bg));
        } else if t.unreadable(row) {
            let mark = if rel.is_some_and(|r| t.disk.slow.contains(r)) { &too_slow } else { &unreadable };
            put(buf, x + 1, y, mark, room(x + 1), Style::new().fg(th.warning).patch(bg));
        }
        if matches!(row, TreeRow::File(p) if t.disk.unknown.contains(p)) {
            put(buf, x + 1, y, &kind_unknown, room(x + 1), Style::new().fg(th.warning).patch(bg));
        }
        if matches!(row, TreeRow::File(p) if t.disk.not_utf8.contains(p)) {
            put(buf, x + 1, y, &not_utf8, room(x + 1), Style::new().fg(th.warning).patch(bg));
        }
    }
    let rule = inner.y + list_h;
    buf.set_stringn(inner.x, rule, "─".repeat(iw), iw, Style::new().fg(th.border).bg(th.surface));
    let fy = rule + 1;
    let label = format!("{field}: ");
    let lw = put(buf, inner.x + 1, fy, &label, iw.saturating_sub(2), Style::new().fg(th.fg_muted).bg(th.surface));
    // A long error wraps onto the two lines below the field.
    let lines = match (&error, &error_path) {
        (Some(e), Some(path)) => crate::text::wrap_path(e, path, iw.saturating_sub(2)),
        (Some(e), None) => crate::text::wrap_words(e, iw.saturating_sub(2)),
        (None, _) => Vec::new(),
    };
    for (i, l) in lines.iter().take(2).enumerate() {
        put(buf, inner.x + 1, fy + 1 + i as u16, l, iw.saturating_sub(2), Style::new().fg(th.error).bg(th.surface));
    }
    // A typed path being looked at.
    if lines.is_empty() && t.disk.busy() {
        put(buf, inner.x + 1, fy + 1, &reading, iw.saturating_sub(2), Style::new().fg(th.fg_muted).bg(th.surface));
    }
    // The folder the name goes into, before the name.
    let folder = t.folder().map(|f| format!("{f}/")).filter(|_| save).unwrap_or_default();
    let mut ix = inner.x + 1 + lw;
    ix += put(
        buf,
        ix,
        fy,
        &folder,
        iw.saturating_sub((ix - inner.x) as usize + 1),
        Style::new().fg(th.fg_dim).bg(th.surface),
    );
    let t = app.overlays.script_tree_mut()?;
    let input = Rect::new(ix, fy, (inner.x + inner.width).saturating_sub(ix + 1), 1);
    let bg = if tree_focus { Style::new().bg(th.surface) } else { th.selection };
    let cx = t.input.render(input, buf, Style::new().fg(th.fg).patch(bg), !tree_focus, false, None);
    (!tree_focus).then_some((cx, fy))
}
