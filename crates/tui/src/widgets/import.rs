//! The import's dialog ([`crate::app::import`]): the file, the columns, the check with its
//! problems or its review, the rows going in, and the report.

use crate::app::import::{
    Between, Check, FileError, FileField, Focus, Hit, Import, Layout, Look, NullIs, PREVIEW_ROWS, Say, Shown, Step,
    Table, Unread, null_label,
};
use crate::app::overlay::OverlayKind;
use crate::app::{App, Level};
use crate::text::{Align, clip, fit, human_bytes, width, wrap_words};
use crate::theme;
use crate::widgets::dialog::{button_row, centered, modal};
use crate::widgets::statusbar::level_color;
use crate::widgets::{put, spinner_at};
use datarig_core::import::json::Form;
use datarig_i18n::{Label, Localized, Msg};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

/// The most a column of a preview takes.
const CELL_W: usize = 26;

/// A line of the body: pieces of text, each with its style, from the left.
type Drawn = Vec<(String, Style)>;

fn on(fg: Color) -> Style {
    Style::new().fg(fg).bg(theme::cur().surface)
}

fn look(app: &App, l: Look, i: &Import) -> Style {
    let th = theme::cur();
    match l {
        Look::Plain | Look::Items => on(th.fg),
        Look::Muted => on(th.fg_muted),
        Look::Good => on(level_color(Level::Success)),
        Look::Warning => on(level_color(Level::Warning)),
        Look::Error => on(level_color(Level::Error)),
        Look::Code => on(th.accent),
        Look::Environment => {
            let color = app.name_env_color(i.profile);
            on(color.unwrap_or(th.fg)).add_modifier(Modifier::BOLD)
        }
    }
}

/// `says` in lines of `w` columns, the labels in a column of their own.
fn wrapped(app: &App, i: &Import, says: &[Say], w: usize) -> Vec<Drawn> {
    let label = |l: Label| app.i18n.label(l).to_string();
    let label_w = says.iter().filter_map(|s| s.label).map(|l| width(&label(l))).max().map_or(0, |w| w + 2);
    let mut out = Vec::new();
    for s in says {
        let (at, first) = match s.label {
            Some(l) => (label_w, fit(&label(l), label_w, Align::Left)),
            None if s.look == Look::Code => (2, "  ".to_string()),
            None => (0, String::new()),
        };
        let style = look(app, s.look, i);
        let lines = match s.look {
            Look::Items => vec![items(&s.text, w.saturating_sub(at))],
            _ => wrap_words(&s.text, w.saturating_sub(at)),
        };
        for (k, line) in lines.into_iter().enumerate() {
            let lead = if k == 0 { first.clone() } else { " ".repeat(at) };
            out.push(vec![(lead, on(theme::cur().fg_muted)), (line, style)]);
        }
    }
    out
}

/// As many of the lines of `text` as fit side by side in `w` columns, with `…` for the others.
fn items(text: &str, w: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let whole = all.join(", ");
    if width(&whole) <= w {
        return whole;
    }
    let shown = |n: usize| format!("{}, …", all[..n].join(", "));
    let n = (1..all.len()).take_while(|n| width(&shown(*n)) <= w).last();
    n.map_or_else(|| clip(&whole, w), shown)
}

/// Draw `line` at (x, y) in at most `w` columns.
fn draw(buf: &mut Buffer, x: u16, y: u16, w: usize, line: &[(String, Style)]) {
    let mut at = 0;
    for (text, style) in line {
        at += put(buf, x + at as u16, y, text, w.saturating_sub(at), *style) as usize;
    }
}

/// A table of the file's rows: `names` over `rows`, as many columns as `w` holds, each as wide as
/// it needs.
fn preview(names: &[String], rows: &[Vec<String>], w: usize) -> Vec<Drawn> {
    let th = theme::cur();
    let widths: Vec<usize> = (0..names.len())
        .map(|k| {
            let cells = rows.iter().filter_map(|r| r.get(k)).map(|v| width(v));
            cells.chain([width(&names[k])]).max().unwrap_or(0).clamp(1, CELL_W)
        })
        .collect();
    let line = |cells: &dyn Fn(usize) -> String, style: Style| {
        let (mut out, mut at) = (Vec::new(), 0);
        for (k, cw) in widths.iter().enumerate() {
            if at >= w {
                break;
            }
            if k > 0 {
                out.push((" │ ".to_string(), on(th.fg_dim)));
            }
            out.push((fit(&cells(k), *cw, Align::Left), style));
            at += cw + 3;
        }
        out
    };
    let mut out = vec![line(&|k| names[k].clone(), on(th.fg_muted).add_modifier(Modifier::BOLD))];
    out.extend(rows.iter().map(|r| line(&|k| r.get(k).cloned().unwrap_or_default(), on(th.fg))));
    out
}

fn title(app: &App, i: &Import) -> Localized {
    let table = crate::text::escape_controls(&i.name());
    let step = |step: &str, name: Label| Msg::ImportTitle {
        table: table.clone(),
        step: step.into(),
        name: app.i18n.label(name).to_string(),
    };
    app.i18n.msg(&match i.step {
        Step::File => step("1", Label::ImportStepFile),
        Step::Columns => step("2", Label::ImportStepColumns),
        Step::Check => step("3", Label::ImportStepCheck),
        Step::Run => Msg::ImportTitleRun { table },
        Step::Ended => Msg::ImportTitleEnded { table },
    })
}

fn keys(i: &Import) -> Label {
    match i.step {
        Step::File => Label::ImportKeysFile,
        Step::Columns if i.focus == Focus::Key => Label::ImportKeysKey,
        Step::Columns => Label::ImportKeysColumns,
        Step::Check if i.all_there() => Label::ImportKeysAllThere,
        Step::Check if i.ready() => Label::ImportKeysReview,
        Step::Check if i.checked().is_some() => Label::ImportKeysProblems,
        Step::Check => Label::ImportKeysCheck,
        Step::Run if i.run.as_ref().is_some_and(|r| r.committing) => Label::ImportKeysCommit,
        Step::Run => Label::ImportKeysRun,
        Step::Ended => Label::ImportKeysEnded,
    }
}

/// Draw the import's dialog; returns the hardware cursor (the focused text field's).
pub(crate) fn draw_import(app: &mut App, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    let when = (app.overlays.top().map(|o| o.kind()) == Some(OverlayKind::Import), app.now());
    let i = app.import()?;
    let (title, footer, buttons) = (title(app, i), app.i18n.label(keys(i)), app.import_buttons());
    let focus = match i.focus {
        Focus::Button(b) => Some(b),
        _ => None,
    };
    let w = area.width.saturating_sub(4).min(100);
    let iw = w.saturating_sub(4) as usize;
    // The border, a blank line, the body, a blank line and the buttons.
    let most = (area.height as usize).saturating_sub(5).max(1);
    let box_of = |rows: usize, buf: &mut Buffer| {
        let inner = modal(centered(area, w, rows as u16 + 5), &title, &footer, buf);
        (inner, inner.x + 1, inner.y + 1)
    };
    let mut cursor = None;
    let (mut hits, mut scroll) = (Vec::new(), None);
    let (inner, rows) = match i.step {
        Step::File => {
            let mut fields = i.form.fields();
            let below = file_notes(app, i, iw);
            let shown = file_preview(app, i, iw, most.saturating_sub(fields.len() + below.len() + 2));
            let into = vec![
                (fit(&app.i18n.label(Label::ImportFactInto), label_width(app), Align::Left), on(theme::cur().fg_muted)),
                (app.import_into(), on(theme::cur().fg)),
            ];
            let gap = usize::from(!shown.is_empty());
            let rows = fields.len() + below.len() + shown.len() + 1 + gap;
            let (inner, x, mut y) = box_of(rows, buf);
            draw(buf, x, y, iw, &into);
            y += 1;
            for f in fields.drain(..) {
                hits.push((Rect::new(inner.x, y, inner.width, 1), Hit::Field(f)));
                let c = draw_field(app, f, (x, y, iw), &mut hits, buf);
                cursor = cursor.or(c);
                y += 1;
            }
            for line in below.iter().chain([&Vec::new()].into_iter().take(gap)).chain(&shown) {
                draw(buf, x, y, iw, line);
                y += 1;
            }
            (inner, rows)
        }
        Step::Columns => {
            let all = column_lines(app, i, iw);
            let (head, notes) = (2, column_notes(app, i, iw));
            let (key, choose) = key_lines(app, i, iw);
            let room = most.saturating_sub(head + key.len() + 1 + notes.len() + 1).max(1);
            let n = all.len().min(room);
            let rest = most.saturating_sub(head + n + key.len() + 1 + notes.len() + 2);
            let sent = if rest >= 5 { sent_preview(app, i, iw, rest.min(11) - 1) } else { Vec::new() };
            let rows = head
                + n
                + key.len()
                + 1
                + notes.len()
                + usize::from(!notes.is_empty())
                + if sent.is_empty() { 0 } else { sent.len() + 1 };
            let top = follow(i.top, i.at, n, all.len());
            let (inner, x, y) = box_of(rows, buf);
            column_head(app, i, iw).iter().enumerate().for_each(|(k, l)| draw(buf, x, y + k as u16, iw, l));
            let mut y = y + head as u16;
            for (k, line) in all.iter().enumerate().skip(top).take(n) {
                if k == i.at && i.focus == Focus::List {
                    buf.set_style(Rect::new(inner.x, y, inner.width, 1), theme::cur().selection);
                    // One style over the row: a selection may be the colours reversed.
                    let style = on(theme::cur().fg).patch(theme::cur().selection);
                    let line: Drawn = line.iter().map(|(t, _)| (t.clone(), style)).collect();
                    draw(buf, x, y, iw, &line);
                } else {
                    draw(buf, x, y, iw, line);
                }
                hits.push((Rect::new(inner.x, y, inner.width, 1), Hit::Row(k)));
                y += 1;
            }
            marks(app, buf, inner, (inner.y + 1 + head as u16, y), (top, all.len() - n - top));
            scroll = Some((top, n));
            let blank = [Vec::new()];
            let gap = |some: bool| blank.iter().take(usize::from(some));
            y += 1;
            if choose {
                hits.push((Rect::new(inner.x, y, inner.width, key.len() as u16), Hit::Key));
            }
            for line in &key {
                draw(buf, x, y, iw, line);
                y += 1;
            }
            for line in gap(!notes.is_empty()).chain(&notes).chain(gap(!sent.is_empty())).chain(&sent) {
                draw(buf, x, y, iw, line);
                y += 1;
            }
            (inner, rows)
        }
        Step::Check if i.checked().is_some_and(|c| c.found.problem_count > 0) => {
            let (head, all, foot) = problems(app, i, iw);
            let n = all.len().min(most.saturating_sub(head.len() + foot.len()).max(1));
            let top = follow(i.top, i.at, n, all.len());
            let rows = head.len() + n + foot.len();
            let (inner, x, y) = box_of(rows, buf);
            let list = all.iter().enumerate().skip(top).take(n);
            head.iter().enumerate().for_each(|(k, l)| draw(buf, x, y + k as u16, iw, l));
            let from = y + head.len() as u16;
            for (k, line) in list {
                let y = from + (k - top) as u16;
                let row = Rect::new(inner.x, y, inner.width, 1);
                draw(buf, x, y, iw, line);
                if k == i.at {
                    buf.set_style(row, theme::cur().selection);
                }
                hits.push((row, Hit::Row(k)));
            }
            marks(app, buf, inner, (from, from + n as u16), (top, all.len() - n - top));
            foot.iter().enumerate().for_each(|(k, l)| draw(buf, x, from + (n + k) as u16, iw, l));
            scroll = Some((top, n));
            (inner, rows)
        }
        Step::Check | Step::Run | Step::Ended => {
            let all = body(app, i, iw);
            let n = all.len().min(most);
            let top = i.top.min(all.len() - n);
            let (inner, x, y) = box_of(n, buf);
            all.iter().skip(top).take(n).enumerate().for_each(|(k, l)| draw(buf, x, y + k as u16, iw, l));
            marks(app, buf, inner, (y, y + n as u16), (top, all.len() - n - top));
            scroll = Some((top, n));
            (inner, n)
        }
    };
    let y = inner.y + 2 + rows as u16;
    if let Some(b) = app.overlays.import_mut() {
        button_row(buf, inner, y, &buttons, focus, b, when);
    }
    if let Some(i) = app.import_mut() {
        i.hits = hits;
        if let Some((top, n)) = scroll {
            (i.top, i.shown) = (top, n);
        }
    }
    cursor
}

/// The first row shown of `all`, `n` at a time, so that row `at` is shown.
fn follow(top: usize, at: usize, n: usize, all: usize) -> usize {
    let top = if at < top { at } else { top.max((at + 1).saturating_sub(n)) };
    top.min(all.saturating_sub(n))
}

/// How many rows are above and below the ones shown, on the lines around them.
fn marks(app: &App, buf: &mut Buffer, inner: Rect, (from, to): (u16, u16), (above, below): (usize, usize)) {
    let mut mark = |m: Msg, y: u16| {
        let text = app.i18n.msg(&m);
        let w = width(&text) as u16;
        let style = on(theme::cur().accent).add_modifier(Modifier::BOLD);
        put(buf, (inner.x + inner.width).saturating_sub(w + 1), y, &text, w as usize, style);
    };
    if above > 0 {
        mark(Msg::DialogMoreAbove { count: above as u64 }, from.saturating_sub(1));
    }
    if below > 0 {
        mark(Msg::DialogMoreBelow { count: below as u64 }, to);
    }
}

const FIELDS: [(FileField, Label); 8] = [
    (FileField::Path, Label::ImportFieldFile),
    (FileField::Format, Label::ImportFieldFormat),
    (FileField::Charset, Label::ImportFieldCharset),
    (FileField::Delimiter, Label::ImportFieldDelimiter),
    (FileField::DelimiterText, Label::ImportFieldCharacter),
    (FileField::Header, Label::ImportFieldHeader),
    (FileField::Null, Label::ImportFieldNull),
    (FileField::NullText, Label::ImportFieldNullText),
];

fn label_width(app: &App) -> usize {
    let labels = FIELDS.iter().map(|f| f.1).chain([Label::ImportFactInto]);
    labels.map(|l| width(&app.i18n.label(l))).max().unwrap_or(0) + 2
}

/// Field `f` on a line; returns the cursor when it has the focus and is text.
fn draw_field(
    app: &mut App,
    f: FileField,
    (x, y, w): (u16, u16, usize),
    hits: &mut Vec<(Rect, Hit)>,
    buf: &mut Buffer,
) -> Option<(u16, u16)> {
    let th = theme::cur();
    let label = FIELDS.iter().find(|l| l.0 == f).map(|l| app.i18n.label(l.1).to_string()).unwrap_or_default();
    let (at, browse) = (label_width(app), format!("[{}]", app.i18n.label(Label::ExportPathBrowse)));
    let i = app.import()?;
    let focused = i.focus == Focus::Field(f);
    let label_style = if focused { on(th.accent).add_modifier(Modifier::BOLD) } else { on(th.fg_muted) };
    put(buf, x, y, &label, at, label_style);
    let bg = if focused { th.selection } else { Style::new().bg(th.surface_alt) };
    let (x, w) = (x + at as u16, w.saturating_sub(at));
    let value = match f {
        FileField::Format => {
            let json = i.form.json();
            app.i18n.label(if json { Label::ImportFormatJson } else { Label::ImportFormatText }).to_string()
        }
        FileField::Charset => app.import_charset(i.form.charset),
        FileField::Delimiter => match (i.form.between, i.form.found) {
            (Between::Found, Some(d)) => {
                app.i18n.msg(&Msg::ImportDelimiterIs { delimiter: app.import_delimiter(d) }).to_string()
            }
            (Between::Found, None) => app.i18n.label(Label::ImportDelimiterFound).to_string(),
            (Between::One(d), _) => app.import_delimiter(d),
            (Between::Typed, _) => app.i18n.label(Label::ImportDelimiterOther).to_string(),
        },
        FileField::Header => {
            let mark = if i.form.no_header { " " } else { "x" };
            format!("[{mark}] {}", app.i18n.label(Label::ImportHeaderOn))
        }
        FileField::Null => app.i18n.label(null_label(i.form.null)).to_string(),
        FileField::Path | FileField::DelimiterText | FileField::NullText => {
            let input_w = match f {
                FileField::Path => w.saturating_sub(width(&browse) + 1),
                FileField::DelimiterText => 4,
                _ => 20,
            };
            let rect = Rect::new(x, y, input_w.min(w) as u16, 1);
            hits.push((rect, Hit::Input(f)));
            if f == FileField::Path {
                let used = put(buf, x + rect.width + 1, y, &browse, width(&browse), on(th.accent));
                hits.push((Rect::new(x + rect.width + 1, y, used, 1), Hit::Browse));
            }
            let input = app.import_mut()?.form.input_mut(f)?;
            // The end of a path names the file: it shows that also while the keys are elsewhere.
            if f == FileField::Path && !focused {
                let shown = crate::text::clip_start(&crate::text::sanitize_cell(input.text()), rect.width as usize);
                let style = Style::new().fg(th.fg).patch(bg);
                buf.set_stringn(rect.x, rect.y, " ".repeat(rect.width as usize), rect.width as usize, style);
                put(buf, rect.x, rect.y, &shown, rect.width as usize, style);
                return None;
            }
            let cx = input.render(rect, buf, Style::new().fg(th.fg).patch(bg), focused, false, None);
            return focused.then_some((cx, y));
        }
    };
    let choice = f != FileField::Header;
    let text = if choice { format!("{value} ▾ ") } else { value };
    let used = put(buf, x, y, &text, w, Style::new().fg(th.fg).patch(bg));
    hits.push((Rect::new(x, y, used, 1), Hit::Value(f)));
    let hint = match (f, i.head().map(|h| &h.layout)) {
        (FileField::Null, _) if i.form.null == NullIs::Empty => Some(Label::ImportNullEmptyHint),
        (FileField::Format, Some(Layout::Json(_, Some(Form::Array)))) => Some(Label::ImportFormArray),
        (FileField::Format, Some(Layout::Json(_, Some(Form::Lines)))) => Some(Label::ImportFormLines),
        _ => None,
    };
    if let Some(hint) = hint.map(|h| app.i18n.label(h)) {
        put(buf, x + used + 2, y, &hint, w.saturating_sub(used as usize + 2), on(th.fg_dim));
    }
    None
}

/// What there is to say under the fields.
fn file_notes(app: &App, i: &Import, w: usize) -> Vec<Drawn> {
    let mut says: Vec<(String, Level)> = Vec::new();
    let f = &i.form;
    if let Some(c) = f.completion.as_ref().filter(|c| c.text == f.path.text()) {
        match &c.note {
            Some(n) => says.push((n.render(&app.i18n).to_string(), n.level)),
            None if c.matches.len() > 1 => {
                says.push((app.i18n.msg(&Msg::ExportPathMatches { names: c.names() }).to_string(), Level::Info));
            }
            None => {}
        }
    }
    if let Some((_, n)) = &f.error {
        says.push((n.render(&app.i18n).to_string(), n.level));
    }
    match &i.about {
        Table::Reading => says.push((app.i18n.label(Label::ImportReadingTable).to_string(), Level::Info)),
        Table::Refused(n) => says.push((n.render(&app.i18n).to_string(), Level::Error)),
        Table::Ready(..) => {}
    }
    match &f.head {
        None if i.file().is_empty() => {}
        None => says.push((app.i18n.label(Label::ImportReadingFile).to_string(), Level::Info)),
        Some(Err(e)) => says.push((app.import_file_error(e), Level::Error)),
        Some(Ok(h)) => match &h.error {
            Some(e) => says.push((app.import_unread(e), Level::Error)),
            None if h.rows.is_empty() => says.push((app.i18n.label(Label::ImportNoRows).to_string(), Level::Error)),
            None => {}
        },
    }
    let mut out = notes(says, w);
    let unread = match &f.head {
        Some(Err(FileError::Read(e))) => Some(e),
        Some(Ok(h)) => h.error.as_ref(),
        _ => None,
    };
    out.extend(unread.into_iter().flat_map(|e| near(app, e, w)));
    out
}

fn notes(says: Vec<(String, Level)>, w: usize) -> Vec<Drawn> {
    let color = |l: Level| if l == Level::Info { theme::cur().fg_muted } else { level_color(l) };
    says.into_iter().flat_map(|(t, l)| wrap_words(&t, w).into_iter().map(move |t| vec![(t, on(color(l)))])).collect()
}

/// The text around the place where the file cannot be read, and the mark under it.
fn near(app: &App, e: &Unread, w: usize) -> Vec<Drawn> {
    let th = theme::cur();
    let Some([text, mark]) = app.import_near(e) else { return Vec::new() };
    vec![vec![(clip(&text, w), on(th.fg))], vec![(mark, on(level_color(Level::Error)))]]
}

/// The first rows as the file has them, in at most `n` lines.
fn file_preview(app: &App, i: &Import, w: usize, n: usize) -> Vec<Drawn> {
    let Some(h) = i.head().filter(|h| !h.rows.is_empty() && n >= 3) else { return Vec::new() };
    let names: Vec<String> = (0..h.width).map(|k| app.import_column(k)).collect();
    let rows = h.rows.iter().take((n - 2).min(PREVIEW_ROWS));
    let rows: Vec<Vec<String>> =
        rows.map(|r| (0..h.width).map(|k| app.import_shown(r.get(k).unwrap_or(&Shown::Missing))).collect()).collect();
    let head = Msg::ImportPreviewFile { size: human_bytes(h.bytes), columns: h.width.to_string() };
    let mut out = vec![vec![(app.i18n.msg(&head).to_string(), on(theme::cur().fg_muted))]];
    out.extend(preview(&names, &rows, w));
    out
}

/// The widths of the columns' list: the name, the type and the file's column.
fn column_widths(app: &App, i: &Import, w: usize) -> [usize; 3] {
    let Some(t) = i.target() else { return [0; 3] };
    let name = t.columns.iter().map(|c| width(&crate::text::escape_controls(c.name()))).max().unwrap_or(0);
    let kind = t.columns.iter().map(|c| width(&c.column.column.type_name)).max().unwrap_or(0);
    let from = (0..i.head().map_or(0, |h| h.width)).map(|k| width(&app.import_column(k))).max().unwrap_or(0);
    let head = |l: Label| width(&app.i18n.label(l));
    [
        name.max(head(Label::ImportHeadColumn)).min(w * 28 / 100),
        kind.max(head(Label::ImportHeadType)).min(w * 22 / 100),
        from.max(head(Label::ImportHeadFrom)).min(w * 25 / 100),
    ]
}

fn column_head(app: &App, i: &Import, w: usize) -> [Drawn; 2] {
    let [a, b, c] = column_widths(app, i, w);
    let style = on(theme::cur().fg_muted).add_modifier(Modifier::BOLD);
    let head = |l: Label, w: usize| format!("{}  ", fit(&app.i18n.label(l), w, Align::Left));
    let line = [head(Label::ImportHeadColumn, a), head(Label::ImportHeadType, b), head(Label::ImportHeadFrom, c)];
    let line = line.concat() + &app.i18n.label(Label::ImportHeadFirst);
    [vec![(line, style)], vec![("─".repeat(w), on(theme::cur().fg_dim))]]
}

/// A line for each column of the table.
fn column_lines(app: &App, i: &Import, w: usize) -> Vec<Drawn> {
    let th = theme::cur();
    let (Some(t), Some(m)) = (i.target(), &i.mapping) else { return Vec::new() };
    let [a, b, c] = column_widths(app, i, w);
    let cell = |s: &str, w: usize| format!("{}  ", fit(s, w, Align::Left));
    let line = |(k, col): (usize, &datarig_core::import::TargetColumn)| {
        let mut line = vec![
            (cell(&crate::text::escape_controls(col.name()), a), on(th.fg)),
            (cell(&col.column.column.type_name, b), on(th.fg_muted)),
        ];
        match m.from(k) {
            Some(from) => {
                line.push((cell(&app.import_column(from), c), on(th.accent)));
                let value = i.head().and_then(|h| h.value(0, from)).map(|v| app.import_shown(v));
                line.push((value.unwrap_or_default(), on(th.fg)));
            }
            None => {
                let (text, stops) = app.import_unfilled(col);
                line.push((text, on(if stops { level_color(Level::Error) } else { th.fg_dim })));
            }
        }
        line
    };
    t.columns.iter().enumerate().map(line).collect()
}

/// What becomes of a row whose key is there, and whether there is a choice.
fn key_lines(app: &App, i: &Import, w: usize) -> (Vec<Drawn>, bool) {
    let th = theme::cur();
    let label = app.i18n.label(Label::ImportFieldKey);
    let at = width(&label) + 2;
    let choose = !i.keys_to_choose().is_empty();
    let focused = i.focus == Focus::Key;
    let label_style = if focused { on(th.accent).add_modifier(Modifier::BOLD) } else { on(th.fg_muted) };
    let label = (fit(&label, at, Align::Left), label_style);
    let value = app.import_if_there(i.by.as_ref());
    if choose {
        let bg = if focused { th.selection } else { Style::new().bg(th.surface_alt) };
        let value = format!("{} ▾ ", clip(&value, w.saturating_sub(at + 3)));
        return (vec![vec![label, (value, Style::new().fg(th.fg).patch(bg))]], true);
    }
    let text = format!("{value} ({})", app.import_no_key());
    let lines = wrap_words(&text, w.saturating_sub(at)).into_iter().enumerate();
    let lead = |k: usize| if k == 0 { label.clone() } else { (" ".repeat(at), label_style) };
    (lines.map(|(k, t)| vec![lead(k), (t, on(th.fg_dim))]).collect(), false)
}

/// What there is to say under the columns.
fn column_notes(app: &App, i: &Import, w: usize) -> Vec<Drawn> {
    let mut says: Vec<(String, Level)> = Vec::new();
    if let Some(n) = &i.error {
        says.push((n.render(&app.i18n).to_string(), n.level));
    }
    let named = i.mapping.as_ref().is_some_and(|m| m.pairs().next().is_some());
    let json = i.head().is_some_and(|h| h.layout.is_json());
    if json && !named && i.twice.is_empty() {
        says.push((app.i18n.label(Label::ImportKeysDiffer).to_string(), Level::Warning));
    } else if !named && i.head().is_some_and(|h| h.names.is_some()) && i.twice.is_empty() {
        says.push((app.i18n.label(Label::ImportHeaderRight).to_string(), Level::Warning));
    } else if !named && i.twice.is_empty() {
        says.push((app.i18n.label(Label::ImportPlacesDiffer).to_string(), Level::Warning));
    }
    for s in &i.twice {
        let columns: Vec<String> = s.from.iter().map(|k| (k + 1).to_string()).collect();
        let name = i.target().and_then(|t| t.columns.get(s.column)).map(|c| crate::text::escape_controls(c.name()));
        let m = Msg::ImportSameName { name: name.unwrap_or_default(), columns: columns.join(", ") };
        says.push((app.i18n.msg(&m).to_string(), Level::Warning));
    }
    // Of the rows the preview shows.
    let lacks = |h: &crate::app::import::Head, k: usize| {
        (0..h.rows.len().min(PREVIEW_ROWS)).any(|r| h.value(r, k) == Some(&Shown::Missing))
    };
    let lacks = |m: &datarig_core::import::Mapping| i.head().is_some_and(|h| m.pairs().any(|(_, k)| lacks(h, k)));
    if json && i.mapping.as_ref().is_some_and(lacks) {
        says.push((app.i18n.label(Label::ImportKeyMissingHint).to_string(), Level::Info));
    }
    let out = app.import_left_out();
    if !out.is_empty() {
        let m = Msg::ImportLeftOut { count: out.len() as u64, names: clip(&out.join(", "), 200) };
        says.push((app.i18n.msg(&m).to_string(), Level::Info));
    }
    if matches!(i.about, Table::Reading) {
        says.push((app.i18n.label(Label::ImportReadingTable).to_string(), Level::Info));
    }
    notes(says, w)
}

/// The first rows by the table's columns, in at most `n` lines.
fn sent_preview(app: &App, i: &Import, w: usize, n: usize) -> Vec<Drawn> {
    let (Some(t), Some(m), Some(h)) = (i.target(), &i.mapping, i.head()) else { return Vec::new() };
    let pairs: Vec<(usize, usize)> = m.pairs().collect();
    if pairs.is_empty() || h.rows.is_empty() {
        return Vec::new();
    }
    let names: Vec<String> = pairs.iter().map(|(c, _)| crate::text::escape_controls(t.columns[*c].name())).collect();
    let cell = |r: usize, (c, k): &(usize, usize)| match h.value(r, *k) {
        // What the table gives such a row.
        Some(Shown::Missing) | None => app.import_unfilled(&t.columns[*c]).0,
        Some(v) => app.import_shown(v),
    };
    let shown = h.rows.len().min(n.saturating_sub(2)).min(PREVIEW_ROWS);
    let rows: Vec<Vec<String>> = (0..shown).map(|r| pairs.iter().map(|p| cell(r, p)).collect()).collect();
    let mut out = vec![vec![(app.i18n.label(Label::ImportPreviewSent).to_string(), on(theme::cur().fg_muted))]];
    out.extend(preview(&names, &rows, w));
    out
}

/// The problems: what comes above them, a line each, and what comes below.
fn problems(app: &App, i: &Import, w: usize) -> (Vec<Drawn>, Vec<Drawn>, Vec<Drawn>) {
    let th = theme::cur();
    let Some(c) = i.checked() else { return Default::default() };
    let found = &c.found;
    let all: Vec<([String; 4], String)> =
        found.problems.iter().map(|p| (app.import_problem(p), app.import_why(p))).collect();
    let names = [Label::ImportHeadRow, Label::ImportHeadLine, Label::ImportHeadColumn, Label::ImportHeadValue];
    let names: Vec<String> = names.iter().map(|l| app.i18n.label(*l).to_string()).collect();
    let most = [12, 12, w * 22 / 100, w * 22 / 100];
    let widths: Vec<usize> = (0..4)
        .map(|k| all.iter().map(|(p, _)| width(&p[k])).chain([width(&names[k])]).max().unwrap_or(0).min(most[k]))
        .collect();
    let line = |cells: &[String], why: &str, style: Style| -> Drawn {
        let align = |k: usize| if k < 2 { Align::Right } else { Align::Left };
        let cell = |k: usize| format!("{}  ", fit(&cells[k], widths[k], align(k)));
        vec![((0..4).map(cell).collect::<String>(), style), (why.to_string(), style)]
    };
    let muted = |t: String| vec![(t, on(th.fg_muted))];
    let count = match found.more_problems {
        false => Msg::ImportProblems { count: found.problem_count },
        true => Msg::ImportProblemsLeast { count: found.problem_count },
    };
    let mut head = notes(vec![(app.i18n.msg(&count).to_string(), Level::Error)], w);
    head.push(Vec::new());
    head.push(line(&names, &app.i18n.label(Label::ImportHeadWhy), on(th.fg_muted).add_modifier(Modifier::BOLD)));
    let rows = all.iter().map(|(p, why)| line(p, why, on(th.fg))).collect();
    let mut foot = vec![Vec::new()];
    // The whole reason of the one the cursor is on, which its line may cut.
    if let Some((_, why)) = all.get(i.at) {
        foot.extend(wrap_words(why, w).into_iter().take(3).map(|t| vec![(t, on(level_color(Level::Warning)))]));
    }
    if found.problem_count > all.len() as u64 {
        let m = Msg::ImportProblemsShown { count: all.len() as u64 };
        foot.push(muted(app.i18n.msg(&m).to_string()));
    }
    let m = Msg::ImportCorrectFile { count: c.whole.rows };
    foot.extend(wrap_words(&app.i18n.msg(&m), w).into_iter().map(muted));
    (head, rows, foot)
}

/// A bar of `w` cells, `part` of `all` full.
fn bar(part: u64, all: u64, w: usize) -> Drawn {
    let full = ((part.min(all) as u128 * w as u128) / u128::from(all.max(1))) as usize;
    let th = theme::cur();
    vec![("█".repeat(full), on(th.accent)), ("░".repeat(w - full), on(th.fg_dim))]
}

/// The check, the review, the rows going in, or the report.
fn body(app: &App, i: &Import, w: usize) -> Vec<Drawn> {
    let th = theme::cur();
    let plain = |t: String| vec![(t, on(th.fg))];
    match i.step {
        Step::Ended => wrapped(app, i, &app.import_report(), w),
        Step::Run => {
            let Some(r) = &i.run else { return Vec::new() };
            let percent = (r.sent * 100 / r.total.max(1)).to_string();
            let m = match (r.committing, r.stopping) {
                (true, _) => app.i18n.label(Label::ImportCommitting).to_string(),
                (_, true) => app.i18n.label(Label::ImportStopping).to_string(),
                _ if r.searching => app.i18n.label(Label::ImportSearching).to_string(),
                _ => {
                    let (sent, elapsed) =
                        (datarig_i18n::fmt_count(r.sent), app.now().saturating_duration_since(r.started));
                    app.i18n.msg(&Msg::ImportProgress { count: r.total, sent, percent, elapsed }).to_string()
                }
            };
            let line = format!("{} {m}", spinner_at(r.started, app.now()));
            let mut out: Vec<Drawn> = wrap_words(&line, w).into_iter().map(plain).collect();
            out.extend([Vec::new(), bar(r.sent, r.total, w), Vec::new()]);
            if r.searching {
                return out;
            }
            let note = match r.committing {
                true if app.import_unanswered() => Label::ImportCommitWaits,
                true => Label::ImportTooLate,
                false => Label::ImportUnseen,
            };
            out.extend(wrap_words(&app.i18n.label(note), w).into_iter().map(|t| vec![(t, on(th.fg_muted))]));
            out
        }
        _ => match &i.check {
            Some(Check::Reading { read, again }) => {
                let bytes = i.head().map_or(0, |h| h.bytes);
                let (read_size, size) = (human_bytes(*read), human_bytes(bytes));
                let m = match again {
                    false => Msg::ImportChecking { read: read_size, size },
                    true => Msg::ImportCheckingKeys { read: read_size, size },
                };
                let mut out: Vec<Drawn> = wrap_words(&app.i18n.msg(&m), w).into_iter().map(plain).collect();
                out.extend([Vec::new(), bar(*read, bytes, w), Vec::new()]);
                let note = app.i18n.label(Label::ImportCheckingNote);
                out.extend(wrap_words(&note, w).into_iter().map(|t| vec![(t, on(th.fg_muted))]));
                out
            }
            Some(Check::Failed(e)) => {
                let mut says = vec![(app.i18n.label(Label::ImportNothingWritten).to_string(), Level::Info)];
                says.push((app.import_file_error(e), Level::Error));
                let mut out = notes(says, w);
                if let FileError::Read(e) = e {
                    out.extend(near(app, e, w));
                }
                out.extend(wrapped(app, i, &app.import_not_asked(), w));
                out
            }
            Some(Check::Done(c)) if c.whole.rows == 0 => {
                notes(vec![(app.i18n.label(Label::ImportNoRows).to_string(), Level::Error)], w)
            }
            Some(Check::Done(_)) if i.all_there() => wrapped(app, i, &app.import_all_there(), w),
            Some(Check::Done(_)) => {
                let mut out = notes(i.error.iter().map(|n| (n.render(&app.i18n).to_string(), n.level)).collect(), w);
                out.extend(wrapped(app, i, &app.import_review(), w));
                out
            }
            None => Vec::new(),
        },
    }
}
