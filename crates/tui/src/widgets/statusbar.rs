//! The one-line status bar at the bottom of the workspace.

use crate::app::{App, Level};
use crate::text::{clip, clip_middle, width};
use crate::theme;
use crate::widgets::tabbar::{TROUBLE, TX_IDLE, TX_OPEN};
use crate::widgets::{SPINNER, spinner_at};
use datarig_i18n::{Label, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

pub(crate) fn level_color(l: Level) -> ratatui::style::Color {
    let th = theme::cur();
    match l {
        Level::Info => th.fg,
        Level::Success => th.success,
        Level::Warning => th.warning,
        Level::Error => th.error,
    }
}

/// Profile `id`'s environment after its name, on background `bg`: its badge as a chip of its
/// color, else ` · <name>` in its color, or the name marked as not defined in the error color;
/// nothing for the default rules.
pub(crate) fn environment_parts(
    app: &App,
    id: datarig_core::profile::ProfileId,
    bg: ratatui::style::Color,
) -> Vec<(String, Style)> {
    let th = theme::cur();
    let Some(name) = app.environment_name(id) else { return Vec::new() };
    match app.profile_environment(id) {
        Some(e) => match App::badge_chip(e) {
            Some(chip) => vec![(" ".to_string(), Style::new().bg(bg)), chip],
            None => {
                let color = e.display_color().map_or(th.fg_muted, theme::profile_color);
                vec![(format!(" · {name}"), Style::new().fg(color).bg(bg).add_modifier(Modifier::BOLD))]
            }
        },
        None => {
            let missing =
                app.i18n.msg(&Msg::FormEnvMissing { name: datarig_core::profile::shown_name(&name).to_string() });
            vec![(format!(" · {missing}"), Style::new().fg(th.error).bg(bg).add_modifier(Modifier::BOLD))]
        }
    }
}

pub(crate) fn draw_status(app: &mut App, area: Rect, buf: &mut Buffer) {
    let th = theme::cur();
    let bar = Style::new().bg(th.surface).fg(th.fg);
    buf.set_style(area, bar);
    app.layout.status_message = Rect::default();
    let total = area.width as usize;
    // A question takes the whole bar: its longest form that fits, else what fits of the
    // shortest.
    if let Some((forms, level)) = app.status_ask_line() {
        let now = app.now();
        app.status_ask_drawn(now);
        let room = total.saturating_sub(2);
        let line = match forms.iter().find(|f| width(f) <= room) {
            Some(f) => f.clone(),
            None => clip(forms.last().map_or("", String::as_str), room),
        };
        let style = Style::new().fg(level_color(level)).bg(th.surface).add_modifier(Modifier::BOLD);
        crate::widgets::put(buf, area.x + 1, area.y, &line, room, style);
        return;
    }
    let sep = " │ ";
    let sep_style = Style::new().fg(th.border).bg(th.surface);

    // The connection's name in its color and its environment (its badge, else its name).
    let conn = app
        .conn()
        .map(|c| (c.name.clone(), theme::profile_color(c.display_color()), environment_parts(app, c.id, th.surface)));
    // Read-only rules: a badge in words (after the lock with icons on), in the read-only
    // mark's blue.
    let read_only =
        app.conn().is_some_and(|c| app.read_only(c.id)).then(|| crate::app::environments::read_only_badge(app));
    let exec = &app.tab().exec;
    // The open transaction, after its tab's mark: what it did and how long it has been open
    // (with shorter forms), or that it failed. In the warning color from the moment it opens, as
    // the mark in the tab bar.
    let tx = exec.user_tx().then(|| {
        let (mark, mut forms, color) = match app.tx_status_forms() {
            // A failed one, and in how long it ends by itself once the user was warned.
            _ if exec.tx_aborted => {
                let failed = app.i18n.label(Label::StatusTxAborted).to_string();
                let ends = app.tx_ends_text(app.tab()).map(|ends| format!("{failed} · {ends}"));
                (TROUBLE, ends.into_iter().chain([failed]).collect(), th.error)
            }
            forms if App::tx_idle_warned(app.tab()) => (TX_IDLE, forms, th.error),
            forms => (TX_OPEN, forms, th.warning),
        };
        if forms.is_empty() {
            forms.push(app.i18n.label(Label::StatusTxOpen).to_string());
        }
        (forms.into_iter().map(|f| format!("{mark} {f}")).collect::<Vec<_>>(), color)
    });
    // Another tab's transaction the user was warned about, where there is room for it.
    let elsewhere = app.tx_elsewhere().map(|text| format!("{TX_IDLE} {text}"));
    // The user turned autocommit off for the session (MySQL): every statement opens a
    // transaction.
    let autocommit = exec.autocommit_off.then(|| app.i18n.label(Label::StatusAutocommitOff).to_string());
    let lang = lang_segment(app);
    let mut hints = app.hints();
    let status = app.status_line();
    // `detail_view = statusbar`: the selected cell in the message's place while the grid has
    // the focus (a fresh notice still comes first).
    let preview = (app.detail.visible
        && app.prefs.detail_view == datarig_core::config::DetailView::Statusbar
        && app.focus == crate::app::Focus::Results
        && app.transient.is_none())
    .then(|| crate::widgets::inspector::preview(app))
    .flatten()
    // The explorer's line of a table's structure, or of an object with its estimates, whole (the
    // explorer cuts deep lines, and short ones drop the estimates).
    .or_else(|| {
        (app.focus == crate::app::Focus::Tree && app.transient.is_none())
            .then(|| crate::widgets::explorer::line_preview(app))
            .flatten()
            .map(datarig_i18n::Localized::verbatim)
    })
    // A Relations tab's starting table.
    .or_else(|| {
        (app.focus == crate::app::Focus::Results && app.transient.is_none())
            .then(|| app.relations_start_label())
            .flatten()
            .map(datarig_i18n::Localized::verbatim)
    })
    // Rows go in, and only this line says how far while the dialog is hidden.
    .filter(|_| app.import_status_line().is_none());
    // The summary of the grid's selected range, while the grid has the focus: a fresh notice
    // still comes first, but for the one that says a selection started (the hints have its keys),
    // and so does what an Apply waits for.
    let selecting = |m: &Msg| matches!(m, Msg::CopySelecting { .. });
    let fresh = app.transient.as_ref().is_some_and(|(n, _)| !selecting(&n.msg));
    let summary = (!fresh && !app.grid_prompt_open() && app.apply_wait.is_none())
        .then(|| app.selection_summary())
        .flatten()
        .map(datarig_i18n::Localized::verbatim);
    // A summary's shorter forms, else the notice's.
    let shorter = match &summary {
        Some(_) => app.selection_summary_forms().into_iter().skip(1).collect(),
        None => app.status_shorter(),
    };
    // A notice of its own (not a running line, a preview or a summary): cut, it says where it
    // is whole.
    let notice = summary.is_none() && preview.is_none() && matches!(status, Some((_, _, false)));
    let status = match summary.or(preview) {
        Some(p) => Some((p, Level::Info, false)),
        None => status,
    };

    // The mode badge: the editor's mode while there is an editor (a tab), COMMAND while the
    // command line is open.
    let mut segs: Vec<(String, Style)> = Vec::new();
    if let Some((label, style)) = mode_badge(app) {
        segs.push((format!(" {label} "), style));
    }
    // A pane is zoomed to the whole workspace (the others are there, not drawn).
    if app.zoomed().is_some() {
        let zoom = app.i18n.label(Label::StatusZoom);
        segs.push((format!(" {zoom} "), Style::new().fg(th.mode_fg).bg(th.accent).add_modifier(Modifier::BOLD)));
    }
    let push_sep = |segs: &mut Vec<(String, Style)>| segs.push((sep.to_string(), sep_style));
    let (mut name_seg, mut env_segs) = (None, None);
    if let Some((name, color, env)) = conn {
        name_seg = Some(segs.len());
        segs.push((format!(" {name}"), Style::new().fg(color).bg(th.surface).add_modifier(Modifier::BOLD)));
        env_segs = Some(segs.len()..segs.len() + env.len());
        segs.extend(env);
    }
    if let Some(ro) = read_only {
        segs.push((" ".to_string(), Style::new().bg(th.surface)));
        let color = crate::app::environments::read_only_color(&th);
        segs.push((format!(" {ro} "), Style::new().fg(color).bg(th.surface_alt).add_modifier(Modifier::BOLD)));
    }
    // While a transaction is open the environment stays: which rules it runs under matters most
    // then.
    let keep_env = tx.is_some();
    let mut tx_forms = None;
    if let Some((forms, color)) = tx {
        push_sep(&mut segs);
        let first = forms.first().cloned().unwrap_or_default();
        tx_forms = Some((segs.len(), forms));
        segs.push((first, Style::new().fg(color).bg(th.surface).add_modifier(Modifier::BOLD)));
    }
    if let Some(text) = autocommit {
        push_sep(&mut segs);
        segs.push((text, Style::new().fg(th.warning).bg(th.surface).add_modifier(Modifier::BOLD)));
    }
    let mut msg_segs: Vec<(String, Style)> = Vec::new();
    if let Some((text, level, running)) = status {
        if running {
            let import = app.import().filter(|i| i.busy()).and_then(|i| i.run.as_ref()).map(|r| r.started);
            let started = app.tab().exec.running.map(|r| r.started);
            let started = started.or(import).or(app.tables_export().map(|j| j.started));
            let started = started.or(app.apply_wait.as_ref().map(|w| w.started));
            let frame = started.map_or(SPINNER[0], |t| spinner_at(t, app.now()));
            msg_segs.push((format!("{frame} "), Style::new().fg(th.accent).bg(th.surface)));
        }
        msg_segs.push((text.to_string(), Style::new().fg(level_color(level)).bg(th.surface)));
    }
    let msg_w: usize = msg_segs.iter().map(|(s, _)| width(s)).sum();
    // What leads the message: a separator after the segments, else one blank.
    let lead = if segs.is_empty() { " " } else { sep };
    let fixed =
        |segs: &[(String, Style)]| segs.iter().map(|(s, _)| width(s)).sum::<usize>() + width(&lang) + width(lead);
    // The transaction's longest form that leaves a message [`MESSAGE_MIN`] columns. Of one the
    // user was warned about only a form that says what it holds yields to a message.
    if let Some((i, forms)) = tx_forms {
        let room = total.saturating_sub(fixed(&segs) - width(&segs[i].0));
        let holds = app.i18n.label(Label::StatusTxHoldingLocks);
        let yields = |f: &&String| !App::tx_idle_warned(app.tab()) || f.contains(&*holds);
        let beside = room.saturating_sub(msg_w.min(MESSAGE_MIN));
        let form = (forms.iter().filter(yields).find(|f| width(f) <= beside))
            .or_else(|| forms.iter().find(|f| width(f) <= room))
            .or_else(|| forms.iter().min_by_key(|f| width(f)));
        if let Some(form) = form {
            segs[i].0 = form.clone();
        }
    }
    if let Some(text) = elsewhere {
        // The environment yields to a message (below), so its room counts as free beside one.
        let env = env_segs.clone().filter(|_| !keep_env && msg_w > 0);
        let env_w: usize = env.map_or(0, |r| segs[r].iter().map(|(s, _)| width(s)).sum());
        if fixed(&segs) - env_w + width(sep) + width(&text) + msg_w.min(MESSAGE_MIN) <= total {
            push_sep(&mut segs);
            segs.push((text, Style::new().fg(th.error).bg(th.surface).add_modifier(Modifier::BOLD)));
        }
    }
    // A message too long for its room takes the environment's (the badge still says
    // read-only; not while a transaction is open), then
    // what it needs of the connection's name, which keeps its first [`NAME_MIN`] columns: the
    // message is cut only when that is not enough.
    if let Some(r) = env_segs.filter(|_| !keep_env)
        && total.saturating_sub(fixed(&segs)) < msg_w
    {
        segs.drain(r);
    }
    let over = (fixed(&segs) + msg_w).saturating_sub(total);
    if let Some(i) = name_seg
        && over > 0
    {
        let name = segs[i].0[1..].to_string();
        let keep = width(&name).saturating_sub(over).max(NAME_MIN.min(width(&name)));
        segs[i].0 = format!(" {}", clip(&name, keep));
    }
    let avail = total.saturating_sub(fixed(&segs));
    // The hint line: as many entries as fit next to the message, best first; in the grid how
    // many changes are pending before them (and the undo key).
    let pending = match app.key_context() {
        crate::keymap::Ctx::Grid | crate::keymap::Ctx::GridMatches => app.edits_pending(),
        _ => 0,
    };
    let pending = (pending > 0).then(|| app.i18n.msg(&Msg::EditBadgePending { count: pending as u64 }).to_string());
    // The peek's hint names its table: without the name where that alone does not fit.
    let seg_w = |v: &[(String, Style)]| v.iter().map(|(s, _)| width(s)).sum::<usize>();
    let hint_segs = |hints: &[(String, datarig_i18n::Localized)], n: usize| -> Vec<(String, Style)> {
        let mut v: Vec<(String, Style)> = Vec::new();
        if let Some(p) = &pending {
            v.push((p.clone(), th.edit_pending.bg(th.surface)));
            v.push((" · ".to_string(), Style::new().fg(th.fg_dim).bg(th.surface)));
        }
        for (i, (k, label)) in hints.iter().take(n).enumerate() {
            if i > 0 {
                v.push((" · ".to_string(), Style::new().fg(th.fg_dim).bg(th.surface)));
            }
            v.push((k.clone(), Style::new().fg(th.fg).bg(th.surface).add_modifier(Modifier::BOLD)));
            v.push((format!(" {label}"), Style::new().fg(th.fg_muted).bg(th.surface)));
        }
        v
    };
    let fits = |v: &[(String, Style)]| avail > msg_w + seg_w(v) + width(sep);
    if let Some(short) = app.peek_hint_short()
        && let Some(i) = hints.iter().position(|(k, _)| *k == short.0)
        && !fits(&hint_segs(&hints, i + 1))
    {
        hints[i] = short;
    }
    let mut hint = Vec::new();
    let mut hints_shown = 0;
    for n in (1..=hints.len()).rev() {
        let v = hint_segs(&hints, n);
        if fits(&v) {
            hint = v;
            hints_shown = n;
            break;
        }
    }
    let show_hint = !hint.is_empty();
    let hint_w = if show_hint { seg_w(&hint) + width(sep) } else { 0 };

    segs.push((lead.to_string(), sep_style));
    let msg_room = avail - hint_w;
    // Nothing to say and every hint shown: a tip may take the spare room, dim, when it fits
    // whole (never at a hint's cost).
    if msg_segs.is_empty()
        && hints_shown == hints.len()
        && let Some(tip) = app.tip_line(crate::app::tips::Place::StatusIdle)
        && width(&tip) < msg_room
    {
        msg_segs.push((tip, Style::new().fg(th.fg_dim).bg(th.surface)));
    }
    let mut used = 0;
    let mut cut = None;
    for (s, st) in msg_segs {
        let room = msg_room.saturating_sub(used);
        // Whole, for `:message`.
        let whole = s.clone();
        // Too long: its longest shorter form that fits, else the shortest.
        let s = match shorter.iter().find(|f| width(f) <= room) {
            _ if width(&s) <= room || shorter.is_empty() => s,
            Some(f) => f.clone(),
            None => shorter.last().cloned().unwrap_or(s),
        };
        // A notice cut keeps its start (what happened) and says where it is whole
        // (`:message`), the mark never cut; anything else is cut in the middle, as the end of a
        // line says what to do.
        let c = if notice && width(&s) > room && room >= width(CUT_MORE) + CUT_MIN {
            cut = Some(whole);
            format!("{}{CUT_MORE}", clip(&s, room - width(CUT_MORE)))
        } else if notice && width(&s) > room {
            // Too little for any of it: where it is whole alone, or nothing.
            cut = Some(whole);
            if room >= width(MORE) { MORE.to_string() } else { String::new() }
        } else {
            clip_middle(&s, room)
        };
        used += width(&c);
        segs.push((c, st));
    }
    // A notice shown cut (its shortest form too) is the one `:message` shows whole.
    if cut.is_some() {
        app.last_status = cut;
    }
    // Where the message is (a click on the explorer's export's line shows its view).
    let before: usize = segs.iter().map(|(s, _)| width(s)).sum::<usize>() - used;
    app.layout.status_message = Rect::new(area.x + before as u16, area.y, used as u16, 1);
    let pad = msg_room.saturating_sub(used);
    segs.push((" ".repeat(pad), bar));
    if show_hint {
        push_sep(&mut segs);
        segs.extend(hint);
    }

    let mut x = area.x;
    let lang_x = draw_lang(app, &lang, area, buf);
    for (s, st) in segs {
        if x >= lang_x {
            break;
        }
        let room = (lang_x - x) as usize;
        let s = clip(&s, room);
        buf.set_stringn(x, area.y, &s, room, st);
        x += width(&s) as u16;
    }
}

/// The columns of the connection's name a long message leaves it.
const NAME_MIN: usize = 8;

/// The columns of a message (all of a shorter one) the open transaction's words leave free while
/// they have a shorter form.
const MESSAGE_MIN: usize = 20;

/// The columns of a cut notice shown at least before the mark that says where it is whole.
const CUT_MIN: usize = 4;

/// The mark after a message cut: the command that shows it whole, a name in every language.
const CUT_MORE: &str = " · :msg";

/// [`CUT_MORE`] alone, where not even the start of the message fits.
const MORE: &str = ":msg";

/// The mode badge at the left end of the status bar and its style (lualine style): NORMAL,
/// INSERT and VISUAL (V-LINE by line) in their colors, COMMAND while the `:` command line is
/// open. `None` without an editor (no tab, a table tab) and a command line. While a cell's value
/// is edited in several lines, that editor's (COMMAND while its `:` line is open).
pub(crate) fn mode_badge(app: &App) -> Option<(datarig_i18n::Localized, Style)> {
    let th = theme::cur();
    use crate::widgets::editor::Mode;
    let lines = app.cell_lines_open().then(|| app.tab().cell_edit.as_ref()?.lines.as_deref()).flatten();
    let command =
        app.overlays.is_open(crate::app::overlay::OverlayKind::Commands) || lines.is_some_and(|l| l.ex.is_some());
    // No editor on screen: no tab, a table tab, a Monitor or a Relations tab.
    if (app.tabs.is_empty() || !app.editor_shown()) && !command && lines.is_none() {
        return None;
    }
    let (label, bg) = if command {
        (Label::StatusModeCommand, th.mode_command)
    } else {
        let ed = lines.map_or(&app.tab().editor, |l| &l.editor);
        let bg = match ed.mode {
            Mode::Normal => th.mode_normal,
            Mode::Insert => th.mode_insert,
            Mode::Visual => th.mode_visual,
        };
        (ed.mode_label(), bg)
    };
    Some((app.i18n.label(label), Style::new().bg(bg).fg(th.mode_fg).add_modifier(Modifier::BOLD)))
}

/// Right end of the status bar: the Hangul/Latin indicator (`status.hangul`) while Hangul is read as QWERTY keys, then the language.
pub(crate) fn lang_segment(app: &App) -> String {
    let lang = format!(" {} ", app.i18n.label(Label::StatusLang));
    if app.hangul_hint_active() { format!(" {}{lang}", app.i18n.label(Label::StatusHangul)) } else { lang }
}

/// Draw [`lang_segment`] at the right end of `area`; returns its x.
pub(crate) fn draw_lang(app: &App, seg: &str, area: Rect, buf: &mut Buffer) -> u16 {
    let th = theme::cur();
    let x = area.x + area.width - width(seg) as u16;
    let style = Style::new().fg(th.accent_warm).bg(th.surface).add_modifier(Modifier::BOLD);
    let lang = format!(" {} ", app.i18n.label(Label::StatusLang));
    let hint_w = width(seg) - width(&lang);
    if hint_w > 0 {
        buf.set_stringn(x, area.y, &seg[..seg.len() - lang.len()], hint_w, Style::new().fg(th.warning).bg(th.surface));
    }
    buf.set_stringn(x + hint_w as u16, area.y, &lang, width(&lang), style);
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Notice;
    use datarig_i18n::{Lang, Msg};

    /// A notice whose shortest form is cut too ends with the mark, and `:message` keeps the
    /// notice whole, not that form.
    #[test]
    fn a_notice_cut_in_its_shortest_form_is_kept_whole() {
        let mut app = App::new(&datarig_core::config::Config::default(), None, Lang::En);
        let whole = Msg::EditPasteRefused { reason: "the whole reason, with every detail it has; ".repeat(3) };
        let short = Msg::EditPasteRefused { reason: "the short reason, still too long for the bar; ".repeat(2) };
        app.transient = Some((Notice::new(whole.clone(), Level::Info), std::time::Instant::now()));
        app.transient_shorter = Some((whole.clone(), vec![short]));
        let area = Rect::new(0, 0, 80, 1);
        let mut buf = Buffer::empty(area);
        draw_status(&mut app, area, &mut buf);
        let line: String = (0..80).map(|x| buf[(x, 0)].symbol().to_string()).collect();
        assert!(line.contains("Not pasted: the short reason") && line.contains(" · :msg"), "{line}");
        assert_eq!(app.last_status, Some(app.i18n.msg(&whole).to_string()));
    }
}
