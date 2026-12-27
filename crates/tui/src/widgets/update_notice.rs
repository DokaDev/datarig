//! The update notice ([`crate::app::updates`]): the new version, the command that updates this
//! install, where What's new is, and how to turn the checks off. `:update` shows the installs in
//! place of the last, and without a newer version what is known of the check.

use crate::app::App;
use crate::app::overlay::OverlayKind;
use crate::app::tunnel::short_path;
use crate::app::updates::{Installs, NoticeAnswer};
use crate::text::{sanitize_cell, width, wrap_words};
use crate::theme;
use crate::widgets::dialog::{button_row, centered, modal};
use crate::widgets::put;
use datarig_core::update::install::{Found, Install, RELEASES_URL, WHATS_NEW_URL, Way};
use datarig_i18n::{I18n, Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::path::Path;

/// The notice is at most this wide.
const MAX_W: u16 = 72;

/// So many other installs are named; of more, how many there are.
const OTHERS: usize = 3;

/// So many rows of the summary show beside the installs.
const SUMMARY: usize = 3;

/// An install on one row of at most `w` columns: how it was installed and its version as far as they
/// are known, and the program.
fn install_row(
    i18n: &I18n,
    found: &Found,
    version: Option<&str>,
    program: &Path,
    home: Option<&Path>,
    w: usize,
) -> String {
    let kind = match found.install {
        Install::Homebrew(_) => Some(Label::UpdateNoticeKindHomebrew),
        Install::Conda(_) => Some(Label::UpdateNoticeKindConda),
        Install::Source => Some(Label::UpdateNoticeKindSource),
        Install::Other => None,
    };
    let kind = kind.map(|l| i18n.label(l).to_string());
    let what: Vec<String> = version.map(str::to_string).into_iter().chain(kind).collect();
    let what = if what.is_empty() { String::new() } else { format!("{}: ", what.join(", ")) };
    let room = w.saturating_sub(width(&what)).max(12);
    format!("{what}{}", sanitize_cell(&short_path(program, home, room)))
}

pub(crate) fn draw_update_notice(app: &mut App, area: Rect, buf: &mut Buffer) {
    let th = theme::cur();
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::UpdateNotice), app.now());
    let Some(n) = app.overlays.update_notice() else { return };
    let w = area.width.saturating_sub(4).min(MAX_W);
    let iw = (w as usize).saturating_sub(4);
    let surface = |fg| Style::new().fg(fg).bg(th.surface);
    let (plain, muted, strong, code) =
        (surface(th.fg), surface(th.fg_muted), surface(th.fg).add_modifier(Modifier::BOLD), surface(th.accent_warm));
    let mut rows: Vec<Vec<(String, Style)>> = Vec::new();
    let text = |t: &str, style: Style, rows: &mut Vec<Vec<(String, Style)>>| {
        rows.extend(wrap_words(t, iw).into_iter().map(|r| vec![(r, style)]));
    };
    let newer = Msg::UpdateNoticeOut { version: n.version.to_string(), running: n.running.to_string() };
    text(&app.i18n.msg(n.status.as_ref().unwrap_or(&newer)).to_string(), strong, &mut rows);
    if let Some(s) = n.summary.as_ref().filter(|_| n.status.is_none()) {
        let mut lines = wrap_words(s, iw);
        if n.installs.is_some() && lines.len() > SUMMARY {
            lines.truncate(SUMMARY);
            let last = &mut lines[SUMMARY - 1];
            *last = crate::text::clip(&format!("{last} …"), iw);
        }
        rows.extend(lines.into_iter().map(|r| vec![(r, plain)]));
    }
    rows.push(Vec::new());
    // A label, then its values lined up after it; a value wraps under itself, at spaces only.
    let field = |label: &str, values: &[(String, Style)], rows: &mut Vec<Vec<(String, Style)>>| {
        let lw = width(label) + 2;
        for (i, (v, style)) in values.iter().enumerate() {
            for (j, part) in wrap_words(v, iw.saturating_sub(lw).max(8)).into_iter().enumerate() {
                let lead = if i == 0 && j == 0 { format!("{label}  ") } else { " ".repeat(lw) };
                rows.push(vec![(lead, muted), (part, *style)]);
            }
        }
    };
    let update = n.install.update();
    let mut how: Vec<(String, Style)> = match update.way {
        Way::Commands(commands) => commands.into_iter().map(|c| (c, code)).collect(),
        Way::CondaPackage => vec![(app.i18n.label(Label::UpdateNoticeCondaPackage).to_string(), plain)],
        Way::Download => {
            vec![(app.i18n.msg(&Msg::UpdateNoticeDownload { url: RELEASES_URL.to_string() }).to_string(), plain)]
        }
    };
    if update.later {
        how.push((app.i18n.label(Label::UpdateNoticePackageLater).to_string(), plain));
    }
    let to_update = app.i18n.label(Label::UpdateNoticeToUpdate).to_string();
    let whats_new = app.i18n.label(Label::UpdateNoticeWhatsNew).to_string();
    // Both labels as wide as the wider one, so the values line up.
    let lw = width(&to_update).max(width(&whats_new));
    let pad = |l: &str| format!("{l}{}", " ".repeat(lw - width(l)));
    if n.status.is_none() {
        field(&pad(&to_update), &how, &mut rows);
        field(&pad(&whats_new), &[(WHATS_NEW_URL.to_string(), plain)], &mut rows);
        rows.push(Vec::new());
    }
    match &n.installs {
        None => text(&app.i18n.label(Label::UpdateNoticeOptOut).to_string(), muted, &mut rows),
        Some(Installs { this, program, on_path, home }) => {
            let i18n = &app.i18n;
            let (mine, others) = (i18n.label(Label::UpdateNoticeThis), i18n.label(Label::UpdateNoticeOthers));
            let lw = width(&mine).max(width(&others));
            let pad = |l: &str| format!("{l}{}", " ".repeat(lw - width(l)));
            let row = |f: &Found, version: Option<&str>, program: &Path| {
                (install_row(i18n, f, version, program, home.as_deref(), iw.saturating_sub(lw + 2)), plain)
            };
            let program = on_path.this.as_ref().map_or(program, |t| &t.path);
            field(&pad(&mine), &[row(this, Some(&n.running.to_string()), program)], &mut rows);
            let mut named: Vec<_> = on_path
                .others
                .iter()
                .take(OTHERS)
                .map(|o| row(&o.found, o.found.version.as_deref(), &o.path))
                .collect();
            if let Some(more) = on_path.others.len().checked_sub(OTHERS).filter(|n| *n > 0) {
                named.push((i18n.msg(&Msg::UpdateNoticeMore { number: more.to_string() }).to_string(), plain));
            }
            field(&pad(&others), &named, &mut rows);
            // What the shell starts, as far as the PATH says: not an alias.
            let said = match (on_path.others.first(), &on_path.this) {
                (None, Some(_)) => i18n.label(Label::UpdateNoticeOnlyOne),
                (None, None) => i18n.label(Label::UpdateNoticeNotOnPath),
                (Some(_), _) if on_path.this_first => i18n.label(Label::UpdateNoticeStartsThis),
                (Some(first), _) => {
                    let path = sanitize_cell(&short_path(&first.path, home.as_deref(), iw));
                    i18n.msg(&Msg::UpdateNoticeStarts { path })
                }
            };
            text(&said.to_string(), muted, &mut rows);
            if let Some(version) = on_path.updated(&n.running) {
                let updated = Msg::UpdateNoticeUpdated { version: version.to_string() };
                text(&i18n.msg(&updated).to_string(), plain, &mut rows);
            }
        }
    }
    let (title, keys) = match n.status {
        None => (Label::UpdateNoticeTitle, Label::UpdateNoticeKeys),
        Some(_) => (Label::UpdateNoticeStatusTitle, Label::UpdateNoticeStatusKeys),
    };
    let (title, keys) = (app.i18n.label(title), app.i18n.label(keys));
    let label = |a: &NoticeAnswer| match a {
        NoticeAnswer::Close => Label::DialogButtonClose,
        NoticeAnswer::Skip => Label::UpdateNoticeSkip,
        NoticeAnswer::TurnOff => Label::UpdateNoticeTurnOff,
    };
    let labels: Vec<_> = n.answers().iter().map(|a| app.i18n.label(label(a))).collect();
    let focus = n.focus;
    // Border (2), the rows, a blank line, the buttons.
    let shown = rows.len().min((area.height as usize).saturating_sub(4));
    let rect = centered(area, w, (shown + 4) as u16);
    let inner = modal(rect, &title, &keys, buf);
    let x = inner.x + 1;
    let end = inner.x + inner.width.saturating_sub(1);
    for (k, row) in rows.iter().take(shown).enumerate() {
        let mut cx = x;
        for (t, style) in row {
            if cx >= end {
                break;
            }
            cx += put(buf, cx, inner.y + k as u16, t, (end - cx) as usize, *style) as u16;
        }
    }
    let y = inner.y + shown as u16 + 1;
    let Some(n) = app.overlays.update_notice_mut() else { return };
    button_row(buf, inner, y, &labels, Some(focus), &mut n.buttons, when);
}
