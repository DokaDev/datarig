//! The explorer's export of tables ([`crate::app::export::TablesForm`]): its checklist over the
//! export dialog, and its progress view (at the end, its summary): a line per table with its
//! state, the counts, the rows and the time, the folder, then Hide and Stop (Close).

use crate::app::export::{CheckLine, TableCounts, TableRun, TableState, TablesJob, clock};
use crate::app::export_form::ExportField;
use crate::app::overlay::OverlayKind;
use crate::app::{App, Level};
use crate::text::{human_bytes, human_count, width};
use crate::theme;
use crate::widgets::dialog::{button_row, centered, modal};
use crate::widgets::statusbar::level_color;
use crate::widgets::{put, spinner_at};
use datarig_core::export::tables::Kind;
use datarig_i18n::{Label, Localized, Msg, fmt_count};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// The checklist over the dialog: a filter line, the tables, the Views heading and the views,
/// each `[x] name  ~rows  kind`. Returns the cursor while the filter has the keyboard.
pub(crate) fn draw_checklist(app: &mut App, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    let th = theme::cur();
    let i18n = &app.i18n;
    let t = app.overlays.export_form()?.tables.as_deref()?;
    let c = t.checklist.as_ref()?;
    let lines = c.lines(&t.entries);
    let ticked = c.ticks.iter().filter(|x| **x).count() as u64;
    let title = i18n.msg(&Msg::ExportTablesChecklistTitle {
        count: ticked,
        total: c.ticks.len().to_string(),
        schema: t.schema.clone(),
    });
    let footer = i18n.label(Label::ExportTablesChecklistKeys);
    let kind = |k: &Kind| -> String {
        match k {
            Kind::Table => String::new(),
            Kind::View => i18n.label(Label::ExportTablesKindView).to_string(),
            Kind::Materialized => i18n.label(Label::ExportTablesKindMaterialized).to_string(),
            Kind::Foreign => i18n.label(Label::ExportTablesKindForeign).to_string(),
            Kind::Partitioned => i18n.label(Label::ExportTablesKindPartitioned).to_string(),
            Kind::PartOf(p) => i18n.msg(&Msg::ExportTablesKindPartOf { parent: p.clone() }).to_string(),
        }
    };
    let rows =
        |e: &datarig_core::export::tables::Entry| e.rows.map(|r| format!("~{}", human_count(r))).unwrap_or_default();
    let w = area.width.saturating_sub(8).min(64);
    let iw = w.saturating_sub(2) as usize;
    let name_w = t.entries.iter().map(|e| width(&e.name)).max().unwrap_or(0).min(iw / 2);
    let rows_w = t.entries.iter().map(|e| width(&rows(e))).max().unwrap_or(0);
    // Border (2), the filter's line, the lines, a blank line.
    let h = (lines.len().max(1) + 4) as u16;
    let rect = centered(area, w, h.min(area.height.saturating_sub(2)));
    let inner = modal(rect, &title, &footer, buf);
    let surface = |fg| Style::new().fg(fg).bg(th.surface);
    let x = inner.x + 1;
    let room = inner.width.saturating_sub(2) as usize;
    let mut cursor = None;
    // The filter, or how to start one.
    let prompt = "› ";
    put(buf, x, inner.y, prompt, room, surface(th.accent));
    let fx = x + width(prompt) as u16;
    let frect = Rect::new(fx, inner.y, inner.width.saturating_sub(fx - inner.x + 1), 1);
    let filter_text = c.filter.text().to_string();
    let filtering = c.filtering;
    let page = inner.height.saturating_sub(2) as usize;
    let at_entry = c.shown(&t.entries).get(c.at).copied();
    let selected_line = lines.iter().position(|l| Some(*l) == at_entry.map(CheckLine::Entry));
    // The list scrolls to keep the selected entry (and the Views heading over the first view) in
    // sight.
    let mut top = c.top.min(lines.len().saturating_sub(page));
    if let Some(s) = selected_line {
        if s < top {
            top = s.saturating_sub(usize::from(s > 0 && lines[s - 1] == CheckLine::Views));
        } else if page > 0 && s >= top + page {
            top = s + 1 - page;
        }
    }
    let mut hits = Vec::new();
    for (k, line) in lines.iter().enumerate().skip(top).take(page) {
        let y = inner.y + 1 + (k - top) as u16;
        match line {
            CheckLine::Views => {
                let text = i18n.label(Label::ExportTablesChecklistViews);
                put(buf, x, y, &text, room, surface(th.fg_muted).add_modifier(Modifier::BOLD));
            }
            CheckLine::Entry(i) => {
                let e = &t.entries[*i];
                let mark = if c.ticks[*i] { "[x]" } else { "[ ]" };
                let name = crate::text::fit(&e.name, name_w, crate::text::Align::Left);
                let r = rows(e);
                let pad = " ".repeat(rows_w.saturating_sub(width(&r)));
                let text = format!("{mark} {name}  {pad}{r}  {}", kind(&e.kind));
                let style = match Some(k) == selected_line && !filtering {
                    true => Style::new().fg(th.fg).patch(th.selection),
                    false => surface(th.fg),
                };
                let used = put(buf, x, y, &format!("{text:<room$}"), room, style);
                hits.push((Rect::new(x, y, used, 1), *i));
            }
        }
    }
    if lines.is_empty() {
        put(buf, x, inner.y + 1, &i18n.label(Label::ExportTablesChecklistNone), room, surface(th.fg_dim));
    }
    let hint = i18n.label(Label::ExportTablesChecklistFilter).to_string();
    let c = app.overlays.export_form_mut()?.tables.as_deref_mut()?.checklist.as_mut()?;
    (c.top, c.page, c.hits, c.area) = (top, page, hits, rect);
    if filter_text.is_empty() && !filtering {
        put(buf, fx, inner.y, &hint, frect.width as usize, surface(th.fg_dim));
    } else {
        let cx = c.filter.render(frect, buf, surface(th.fg), filtering, false, None);
        if filtering {
            cursor = Some((cx, inner.y));
        }
    }
    cursor
}

/// The mark and the color of a table's line.
fn mark(r: &TableRun, job: &TablesJob, now: std::time::Instant) -> (&'static str, ratatui::style::Color) {
    let th = theme::cur();
    match &r.state {
        TableState::Done { .. } => ("✓", th.success),
        TableState::Running { .. } => (spinner_at(job.started, now), th.accent),
        TableState::Waiting => ("·", th.fg_dim),
        TableState::Failed { .. } => ("✕", th.error),
        TableState::Cancelled { .. } | TableState::NotRun => ("–", th.warning),
    }
}

/// What a table's line says after its name, and its level.
fn state_text(app: &App, r: &TableRun) -> (Localized, Level) {
    let i18n = &app.i18n;
    let file = |p: &std::path::Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match &r.state {
        TableState::Done { rows, bytes, .. } => {
            (i18n.msg(&Msg::ExportTablesRowDone { count: *rows, size: human_bytes(*bytes) }), Level::Info)
        }
        TableState::Running { rows, bytes } => {
            let size = human_bytes(*bytes);
            let m = match r.estimate.filter(|e| *e > 0) {
                Some(e) => Msg::ExportTablesRowRunningOf {
                    count: *rows,
                    estimate: fmt_count(e),
                    percent: (rows.saturating_mul(100) / e).min(100).to_string(),
                    size,
                },
                None => Msg::ExportTablesRowRunning { count: *rows, size },
            };
            (i18n.msg(&m), Level::Info)
        }
        TableState::Waiting => (i18n.label(Label::ExportTablesRowWaiting), Level::Info),
        TableState::Failed { reason, rows, partial } => {
            let text = match partial {
                Some(p) => {
                    i18n.msg(&Msg::ExportTablesRowFailedKept { reason: reason.clone(), count: *rows, partial: file(p) })
                }
                None => Localized::verbatim(reason.clone()),
            };
            (text, Level::Error)
        }
        TableState::Cancelled { rows, partial } => match partial {
            Some(p) => (i18n.msg(&Msg::ExportTablesRowStoppedKept { count: *rows, partial: file(p) }), Level::Warning),
            None => (i18n.label(Label::ExportTablesRowStopped), Level::Warning),
        },
        TableState::NotRun => (i18n.label(Label::ExportTablesRowNotRun), Level::Warning),
    }
}

/// The name a table's line shows: its file once it is written to, else the table's.
fn line_name(r: &TableRun) -> String {
    match &r.state {
        TableState::Done { .. } | TableState::Running { .. } => {
            r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| r.name.clone())
        }
        _ => r.name.clone(),
    }
}

/// The counts line: running, how many of how many with the rows and the time; at the end,
/// what was exported, failed and not, the rows, the bytes and the time.
fn head(app: &App, j: &TablesJob, now: std::time::Instant) -> String {
    let i18n = &app.i18n;
    let TableCounts { done, failed, stopped, skipped } = j.counts();
    let elapsed = clock(j.ended.unwrap_or(now).saturating_duration_since(j.started));
    let rows = i18n.msg(&Msg::ExportTablesHeadRows { count: j.rows() }).to_string();
    if j.ended.is_none() {
        let mut s = i18n
            .msg(&Msg::ExportTablesHeadRunning { count: done + failed + stopped, total: j.tables.len().to_string() })
            .to_string();
        s.push_str(&format!(" · {rows} · {elapsed}"));
        if failed > 0 {
            s.push_str(&format!(" · {}", i18n.msg(&Msg::ExportTablesHeadFailed { count: failed })));
        }
        return s;
    }
    let mut parts = vec![i18n.msg(&Msg::ExportTablesHeadExported { count: done }).to_string()];
    if failed > 0 {
        parts.push(i18n.msg(&Msg::ExportTablesHeadFailed { count: failed }).to_string());
    }
    if stopped > 0 {
        parts.push(i18n.msg(&Msg::ExportTablesHeadStopped { count: stopped }).to_string());
    }
    if skipped > 0 {
        parts.push(i18n.msg(&Msg::ExportTablesHeadSkipped { count: skipped }).to_string());
    }
    let bytes: u64 = j
        .tables
        .iter()
        .map(|t| match &t.state {
            TableState::Done { bytes, .. } => *bytes,
            _ => 0,
        })
        .sum();
    format!("{} · {rows} · {} · {elapsed}", parts.join(", "), human_bytes(bytes))
}

/// The progress view of the explorer's export (its summary once it ended).
pub(crate) fn draw_tables_progress(app: &mut App, area: Rect, buf: &mut Buffer) {
    let th = theme::cur();
    let now = app.now();
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::Export), now);
    let Some(j) = app.tables_export() else { return };
    let i18n = &app.i18n;
    let running = j.ended.is_none();
    let stopped = j.tables.iter().any(|t| matches!(t.state, TableState::NotRun | TableState::Cancelled { .. }));
    let title = match (running, stopped) {
        (true, _) => {
            i18n.msg(&Msg::ExportTablesTitleRunning { count: j.tables.len() as u64, schema: j.schema.clone() })
        }
        (false, true) => i18n.msg(&Msg::ExportTablesTitleStopped { schema: j.schema.clone() }),
        (false, false) => i18n.msg(&Msg::ExportTablesTitleEnded { schema: j.schema.clone() }),
    };
    let footer = i18n.label(if running { Label::ExportTablesProgressKeys } else { Label::ExportTablesSummaryKeys });
    let buttons: Vec<Localized> = match running {
        true => vec![i18n.label(Label::DialogButtonHide), i18n.label(Label::DialogButtonStop)],
        false => vec![i18n.label(Label::DialogButtonClose)],
    };
    let head = head(app, j, now);
    let folder = app.tables_export_folder().to_string();
    let w = area.width.saturating_sub(4).min(100);
    // Border (2), blank, counts, folder, blank, the tables, blank, the buttons.
    let fit = (area.height as usize).saturating_sub(10).max(1);
    let n = j.tables.len().min(fit);
    let rect = centered(area, w, (n + 8) as u16);
    let inner = modal(rect, &title, &footer, buf);
    let x = inner.x + 1;
    let room = inner.width.saturating_sub(2) as usize;
    let surface = |fg| Style::new().fg(fg).bg(th.surface);
    put(buf, x, inner.y + 1, &head, room, surface(th.fg));
    put(buf, x, inner.y + 2, &folder, room, surface(th.fg_muted));
    // The tables shown: from where the user scrolled, else around the one being written.
    let f = app.overlays.export_form();
    let scroll = f.and_then(|f| f.tables.as_deref()).and_then(|t| t.progress.as_ref()).and_then(|p| p.scroll);
    let max_top = j.tables.len() - n;
    let top = match scroll {
        Some(s) => s.min(max_top),
        None => j.current().map_or(0, |c| c.saturating_sub(n / 2)).min(max_top),
    };
    let name_w = j.tables.iter().map(|r| width(&line_name(r))).max().unwrap_or(0).min(room / 2);
    for (k, r) in j.tables.iter().enumerate().skip(top).take(n) {
        let y = inner.y + 4 + (k - top) as u16;
        let (m, color) = mark(r, j, now);
        put(buf, x, y, m, 1, surface(color));
        let name = crate::text::fit(&line_name(r), name_w, crate::text::Align::Left);
        put(buf, x + 2, y, &name, room.saturating_sub(2), surface(th.fg));
        let (text, level) = state_text(app, r);
        let color = match (level, &r.state) {
            (_, TableState::Waiting) => th.fg_dim,
            (Level::Info | Level::Success, _) => th.fg_muted,
            (l, _) => level_color(l),
        };
        let tx = x + 2 + name_w as u16 + 2;
        put(buf, tx, y, &text, room.saturating_sub(name_w + 4), surface(color));
    }
    let Some(f) = app.overlays.export_form_mut() else { return };
    if let Some(p) = f.tables.as_deref_mut().and_then(|t| t.progress.as_mut()) {
        // A scroll past the end comes back to it.
        p.scroll = p.scroll.map(|s| s.min(max_top));
        p.shown = (top, n);
    }
    let focus = match running {
        true => Some(usize::from(f.focus == ExportField::Cancel)),
        false => Some(0),
    };
    button_row(buf, inner, inner.y + 5 + n as u16, &buttons, focus, &mut f.buttons, when);
}
