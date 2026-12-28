//! The update notice ([`crate::app::updates`]): the new version, the command that updates this
//! install, where What's new is, and how to turn the checks off. `:update` shows the installs in
//! place of the last, and without a newer version what is known of the check.

use crate::app::App;
use crate::app::overlay::OverlayKind;
use crate::app::updates::{Installs, NoticeAnswer};
use crate::text::{clip, cut_path, sanitize_cell, width, wrap_words};
use crate::theme;
use crate::widgets::dialog::{button_row, centered, modal};
use crate::widgets::put;
use datarig_core::update::install::on_path::Named;
use datarig_core::update::install::{Install, RELEASES_URL, WHATS_NEW_URL, Way};
use datarig_i18n::{I18n, Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::path::Path;

/// The notice is at most this wide.
const MAX_W: u16 = 72;

/// So many other installs are named; of more, how many there are.
const OTHERS: usize = 3;

/// `path` in at most `w` columns, the home folder as `~`.
fn path_text(path: &Path, home: Option<&Path>, w: usize) -> String {
    let full = match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if !rest.as_os_str().is_empty() => Path::new("~").join(rest),
        _ => path.to_path_buf(),
    };
    cut_path(&sanitize_cell(&full.display().to_string()), w)
}

/// An install on one row of at most `w` columns: its version and how it was installed, as far as they are
/// known, and the program.
fn install_row(i18n: &I18n, named: &Named, version: Option<&str>, home: Option<&Path>, w: usize) -> String {
    let kind = match named.found.install {
        Install::Homebrew(_) => Some(Label::UpdateNoticeKindHomebrew),
        Install::Conda(_) => Some(Label::UpdateNoticeKindConda),
        Install::Source => Some(Label::UpdateNoticeKindSource),
        Install::Other => named.script.then_some(Label::UpdateNoticeKindScript),
    };
    let kind = kind.map(|l| i18n.label(l).to_string());
    let what: Vec<String> = version.map(str::to_string).into_iter().chain(kind).collect();
    let what = if what.is_empty() { String::new() } else { format!("{}: ", what.join(", ")) };
    let room = w.saturating_sub(width(&what)).max(12);
    format!("{what}{}", path_text(&named.path, home, room))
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
    let head = rows.len();
    if let Some(s) = n.summary.as_ref().filter(|_| n.status.is_none()) {
        rows.extend(wrap_words(s, iw).into_iter().map(|r| vec![(r, plain)]));
    }
    let summary = rows.len();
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
            let row = |named: &Named, version: Option<&str>| {
                (install_row(i18n, named, version, home.as_deref(), iw.saturating_sub(lw + 2)), plain)
            };
            let found = on_path.as_ref();
            let updated = found.and_then(|f| f.updated(&n.running));
            // By the PATH's name for it. Not when another version is there: then by what runs, unless
            // that is gone (Linux says so in the path).
            let gone = program.to_string_lossy().ends_with(" (deleted)");
            let named = found.and_then(|f| f.this.as_ref()).filter(|_| updated.is_none() || gone);
            let path = named.map_or(program, |t| &t.path).clone();
            let running = Named { path, found: this.clone(), script: false };
            field(&pad(&mine), &[row(&running, Some(&n.running.to_string()))], &mut rows);
            if found.is_none() {
                field(&pad(&others), &[(i18n.label(Label::UpdateNoticeLooking).to_string(), muted)], &mut rows);
            }
            if let Some(found) = found {
                let mut named: Vec<_> =
                    found.others.iter().take(OTHERS).map(|o| row(o, o.found.version.as_deref())).collect();
                if let Some(more) = found.others.len().checked_sub(OTHERS).filter(|n| *n > 0) {
                    named.push((i18n.msg(&Msg::UpdateNoticeMore { number: more.to_string() }).to_string(), plain));
                }
                field(&pad(&others), &named, &mut rows);
                // What the shell starts, as far as the PATH says: not an alias. The first one may be a script
                // that starts this install, so it is not said to be another. With folders that did not
                // answer, only what is certain all the same.
                let all = found.unanswered.is_empty();
                let said = match (found.others.first(), &found.this) {
                    (None, Some(_)) if all => Some(i18n.label(Label::UpdateNoticeOnlyOne)),
                    (None, None) if all => Some(i18n.label(Label::UpdateNoticeNotOnPath)),
                    (Some(_), _) if found.this_first && found.first_known => {
                        Some(i18n.label(Label::UpdateNoticeStartsThis))
                    }
                    (Some(first), _) if !found.this_first && found.first_known => {
                        let path = path_text(&first.path, home.as_deref(), iw);
                        Some(i18n.msg(&Msg::UpdateNoticeStarts { path }))
                    }
                    _ => None,
                };
                if let Some(said) = said {
                    text(&said.to_string(), muted, &mut rows);
                }
                if let Some(silent) = found.unanswered.first() {
                    let (path, more) = (path_text(silent, home.as_deref(), iw / 2), found.unanswered.len() - 1);
                    let silent = match more {
                        0 => Msg::UpdateNoticeUnanswered { path },
                        _ => Msg::UpdateNoticeUnansweredMore { path, number: more.to_string() },
                    };
                    text(&i18n.msg(&silent).to_string(), plain, &mut rows);
                }
                if let Some(version) = updated {
                    let version = version.to_string();
                    let updated = match &found.start {
                        // Whether a restart brings it depends on what this one was started by.
                        Some(path) => {
                            Msg::UpdateNoticeUpdatedBrew { version, path: path_text(path, home.as_deref(), iw) }
                        }
                        None => Msg::UpdateNoticeUpdated { version },
                    };
                    text(&i18n.msg(&updated).to_string(), plain, &mut rows);
                }
            }
        }
    }
    // What does not fit goes from the end of the summary, never from what comes after it.
    let most = (area.height as usize).saturating_sub(4);
    let over = rows.len().saturating_sub(most).min(summary.saturating_sub(head + 1));
    if over > 0 {
        rows.drain(summary - over..summary);
        if let Some((last, _)) = rows[summary - over - 1].first_mut() {
            *last = clip(&format!("{last} …"), iw);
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
