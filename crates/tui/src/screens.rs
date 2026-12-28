//! Rendering of [`App`] into a ratatui frame (layout and colors).
//!
//! [`draw`] draws the workspace and then the overlays on top of it, bottom to top
//! ([`crate::app::overlay::Overlays`]). An overlay never blanks the screen: it clears its own box
//! and the screen behind it is dimmed.

mod workspace;

use crate::app::overlay::{Overlay, OverlayKind};
use crate::app::{App, Layout};
use crate::text::{clip, width};
use crate::theme;
use crate::widgets::chooser::{draw_chooser, draw_name_input, draw_picker};
use crate::widgets::cmdline::draw_command_line;
use crate::widgets::dialog::{draw_busy, draw_confirm, draw_prompt};
use crate::widgets::form::draw_profile_form;
use crate::widgets::guide::{draw_help, draw_which_key};
use crate::widgets::menu::draw_context_menu;
use crate::widgets::popup::{draw_cell_editor, draw_viewer};
use crate::widgets::quick::draw_quick_connect;
use datarig_i18n::Msg;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use workspace::draw_workspace;

pub const MIN_W: u16 = 80;
pub const MIN_H: u16 = 24;

/// Draws a frame with `app.theme` as the current theme ([`theme::cur`]).
pub fn draw(f: &mut Frame, app: &mut App) {
    let _theme = theme::scope(app.theme.clone());
    let th = theme::cur();
    let area = f.area();
    app.note_top();
    f.buffer_mut().set_style(area, th.base());
    // A peek takes the keys only while it is drawn ([`App::peek_frame_end`]).
    app.peek_frame_start();
    if area.width < MIN_W || area.height < MIN_H {
        app.layout = Layout { too_small: true, ..Layout::default() };
        // Nothing of the filter dialog is drawn: its values are not either.
        if let Some(d) = app.filter_dialog_mut() {
            d.set_values_drawn(false);
        }
        let msg = app.i18n.msg(&Msg::ScreenTooSmall { width: MIN_W.to_string(), height: MIN_H.to_string() });
        let msg = clip(&msg, area.width as usize);
        let x = area.x + (area.width.saturating_sub(width(&msg) as u16)) / 2;
        let y = area.y + area.height / 2;
        f.buffer_mut().set_stringn(x, y, &msg, area.width as usize, Style::new().fg(th.warning).bg(th.bg));
        if see_through(app) {
            th.unpaint(f.buffer_mut(), area);
        }
        app.peek_frame_end();
        return;
    }
    let cursor = draw_screen(f, app);
    draw_overlays(f, app, cursor);
    app.peek_frame_end();
}

/// `ui.background = "terminal"`: the workspace leaves the terminal's own background showing
/// where the theme would paint its default ones; dialogs, menus and popups keep their surface.
fn see_through(app: &App) -> bool {
    app.prefs.background == datarig_core::config::UiBackground::Terminal
}

/// The workspace below the overlays; returns where the hardware cursor belongs.
pub fn draw_screen(f: &mut Frame, app: &mut App) -> Option<(u16, u16)> {
    let _theme = theme::scope(app.theme.clone());
    let cursor = {
        let _bands = theme::see_through_scope(see_through(app));
        draw_workspace(f, app)
    };
    if see_through(app) {
        let area = f.area();
        theme::cur().unpaint(f.buffer_mut(), area);
    }
    if !app.cell_lines_open() {
        return cursor;
    }
    // The editor of a cell's value of several lines, over the workspace dimmed (the status line
    // stays as it is: it says why a text was not taken).
    let area = f.area();
    let content = Rect::new(area.x, area.y, area.width, area.height - 1);
    theme::cur().dim_area_over(f.buffer_mut(), content, see_through(app));
    draw_cell_editor(app, content, f.buffer_mut())
}

/// The overlays, bottom to top, on the screen drawn by [`draw_screen`]. Each one clears only
/// its own box; before the top one the rest of the frame is dimmed, so the screen stays
/// visible behind it. The top overlay owns the hardware cursor.
pub fn draw_overlays(f: &mut Frame, app: &mut App, screen_cursor: Option<(u16, u16)>) {
    let _theme = theme::scope(app.theme.clone());
    let th = theme::cur();
    let area = f.area();
    let content = Rect::new(area.x, area.y, area.width, area.height - 1);
    let mut hw_cursor = screen_cursor;
    app.notice_shows();
    let kinds: Vec<OverlayKind> = app.overlays.iter().map(Overlay::kind).collect();
    for (i, &kind) in kinds.iter().enumerate() {
        if i + 1 == kinds.len() {
            th.dim_area_over(f.buffer_mut(), area, see_through(app));
        }
        hw_cursor = match kind {
            OverlayKind::CellViewer => {
                draw_viewer(app, content, f.buffer_mut());
                None
            }
            OverlayKind::ProfileForm => draw_profile_form(app, content, f.buffer_mut()),
            OverlayKind::Settings => {
                crate::widgets::settings::draw_settings(app, content, f.buffer_mut());
                None
            }
            OverlayKind::QuickConnect => draw_quick_connect(app, content, f.buffer_mut()),
            OverlayKind::Import => crate::widgets::import::draw_import(app, content, f.buffer_mut()),
            OverlayKind::Export => crate::widgets::export::draw_export_dialog(app, content, f.buffer_mut()),
            OverlayKind::TabList => crate::widgets::tab_list::draw_tab_list(app, content, f.buffer_mut()),
            // Centred over the whole screen, the key bar included: it has a hint line of its
            // own (a popup of it: in the results pane, its hint line on its border).
            OverlayKind::FilterDialog => crate::widgets::filter_dialog::draw(app, area, f.buffer_mut()),
            OverlayKind::NameInput => draw_name_input(app, content, f.buffer_mut()),
            OverlayKind::ScriptTree => crate::widgets::script_tree::draw_script_tree(app, content, f.buffer_mut()),
            OverlayKind::ContextMenu => draw_context_menu(app, content, f.buffer_mut()),
            OverlayKind::Chooser => draw_chooser(app, content, f.buffer_mut()),
            OverlayKind::Picker => draw_picker(app, content, f.buffer_mut()),
            OverlayKind::Help => draw_help(app, content, f.buffer_mut()),
            OverlayKind::UpdateNotice => {
                crate::widgets::update_notice::draw_update_notice(app, content, f.buffer_mut());
                None
            }
            OverlayKind::Unread => {
                crate::widgets::unread::draw_unread(app, content, f.buffer_mut());
                None
            }
            OverlayKind::WhatsNew => {
                crate::widgets::whats_new::draw_whats_new(app, content, f.buffer_mut());
                None
            }
            OverlayKind::WhichKey => {
                draw_which_key(app, content, f.buffer_mut());
                None
            }
            OverlayKind::Confirm => {
                draw_confirm(app, content, f.buffer_mut());
                None
            }
            OverlayKind::RunConfirm => {
                crate::widgets::dialog::draw_run_confirm(app, content, f.buffer_mut());
                None
            }
            OverlayKind::TxSummary => {
                crate::widgets::dialog::draw_tx_summary(app, content, f.buffer_mut());
                None
            }
            OverlayKind::EditPreview => {
                crate::widgets::dialog::draw_edit_preview(app, content, f.buffer_mut());
                None
            }
            OverlayKind::SessionView => {
                crate::widgets::dialog::draw_session_view(app, content, f.buffer_mut());
                None
            }
            OverlayKind::IconsAsk => {
                crate::widgets::dialog::draw_icons_ask(app, content, f.buffer_mut());
                None
            }
            OverlayKind::Busy => {
                draw_busy(app, content, f.buffer_mut());
                None
            }
            OverlayKind::Password => draw_prompt(app, content, f.buffer_mut()),
            OverlayKind::Commands => draw_command_line(app, area, f.buffer_mut()),
        };
    }
    // The dialog on top is on screen from now: one that opened by itself takes keys a moment
    // later.
    let now = app.now();
    app.overlays.top_drawn(now);
    if let Some(c) = hw_cursor {
        f.set_cursor_position(c);
    }
}
