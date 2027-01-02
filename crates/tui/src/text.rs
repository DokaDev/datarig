//! Display-width helpers.
//!
//! Width is always computed per grapheme cluster with `unicode-width` 0.2, which is the
//! same function ratatui uses for its buffer diff. Keeping both in agreement is what keeps
//! the grid's `│` separators aligned. unicode-width 0.2 already implements the rules:
//! W/F = 2, emoji presentation / ZWJ / flag sequences = 2, combining marks = 0, ambiguous = 1.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Display width of a single grapheme cluster.
pub fn grapheme_width(g: &str) -> usize {
    UnicodeWidthStr::width(g)
}

/// Display width of a string, summed per grapheme cluster.
pub fn width(s: &str) -> usize {
    s.graphemes(true).map(grapheme_width).sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// Make a single-line cell value: newline -> `↵`, tab -> `→`, other control chars -> U+FFFD.
pub fn sanitize_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('↵');
            }
            '\n' => out.push('↵'),
            '\t' => out.push('→'),
            c if c.is_control() => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// As much of value `s` from its start as `w` columns can show of it ([`sanitize_cell`] of it), and a little more
/// when there is more: what is wider than `w` is so here too, and cut at `w` both are the same. A value may be long,
/// and is read no further than that.
pub fn head(s: &str, w: usize) -> &str {
    let mut acc = 0;
    for (i, g) in s.grapheme_indices(true) {
        if acc > w {
            return &s[..i];
        }
        // A line break, a tab or another control character is one column in a cell.
        acc += if g.starts_with(|c: char| c.is_control()) { 1 } else { grapheme_width(g) };
    }
    s
}

/// A character [`escape_controls`] spells out: a control character, a line or paragraph
/// separator, or one that changes the direction or is not seen (a zero width space, a byte
/// order mark). The zero width joiners stay: emoji and scripts are made with them.
fn spelled(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// `s` on one line with its control characters spelled out, as the Changes tab shows values and
/// names: `\n`, `\r`, `\t`, `\x07` for another C0 one and DEL, `\u{85}` for a C1 one (and for
/// the others [`spelled`] names: `\u{202e}`). A backslash is doubled only where what follows it
/// would read as one of these (`n`, `r`, `t`, `x`, `u`, a backslash, or a character spelled
/// out), so `a\b` stays as it is while every escape still reads back to one character.
pub fn escape_controls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => {
                let reads_as_escape =
                    chars.peek().is_some_and(|&n| spelled(n) || matches!(n, 'n' | 'r' | 't' | 'x' | 'u' | '\\'));
                out.push_str(if reads_as_escape { "\\\\" } else { "\\" });
            }
            c if spelled(c) && (c as u32) < 0x80 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if spelled(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Text made by [`escape_controls`] clipped to at most `w` columns, as [`clip`] does, but never
/// in an escape: the cut moves back to where the escape starts.
pub fn clip_escaped(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut acc = 0;
    let mut rest = s;
    while !rest.is_empty() {
        let len = match rest.as_bytes() {
            [b'\\', b'n' | b'r' | b't' | b'\\', ..] => 2,
            [b'\\', b'x', ..] => 4.min(rest.len()),
            [b'\\', b'u', b'{', ..] => rest.find('}').map_or(rest.len(), |e| e + 1),
            _ => rest.graphemes(true).next().map_or(rest.len(), str::len),
        };
        let (token, tail) = rest.split_at(len);
        let tw = width(token);
        if acc + tw + 1 > w {
            break;
        }
        out.push_str(token);
        acc += tw;
        rest = tail;
    }
    if w > 0 {
        out.push('\u{2026}');
    }
    out
}

/// Truncate `s` so that it occupies exactly `w` columns, ending with `…`.
/// Never splits a grapheme cluster. If a wide grapheme leaves one column free,
/// that column is padded with a space. Caller guarantees `width(s) > w`.
fn truncate_exact(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut acc = 0;
    for g in s.graphemes(true) {
        let gw = grapheme_width(g);
        if acc + gw + 1 > w {
            break;
        }
        out.push_str(g);
        acc += gw;
    }
    out.push('…');
    acc += 1;
    while acc < w {
        out.push(' ');
        acc += 1;
    }
    out
}

/// Fit `s` into exactly `w` columns: pad (left/right aligned) or truncate with `…`.
pub fn fit(s: &str, w: usize, align: Align) -> String {
    let sw = width(s);
    if sw > w {
        return truncate_exact(s, w);
    }
    let pad = " ".repeat(w - sw);
    match align {
        Align::Left => format!("{s}{pad}"),
        Align::Right => format!("{pad}{s}"),
    }
}

/// The part of `s` from its column `skip` on, at most `w` columns of it (no padding, no `…`):
/// what a view showing those columns shows. A wide grapheme cut by either edge is a blank on
/// its visible column, never half of it.
pub fn slice_cols(s: &str, skip: usize, w: usize) -> String {
    let end = skip + w;
    let mut out = String::new();
    let mut acc = 0;
    for g in s.graphemes(true) {
        if acc >= end {
            break;
        }
        let gw = grapheme_width(g);
        if acc >= skip && acc + gw <= end {
            out.push_str(g);
        } else if acc + gw > skip {
            // Cut by an edge: blanks on the columns of it that show.
            let shown = (acc + gw).min(end) - acc.max(skip);
            out.extend(std::iter::repeat_n(' ', shown));
        }
        acc += gw;
    }
    out
}

/// Clip `s` to at most `w` columns (no padding). Adds `…` when clipped.
pub fn clip(s: &str, w: usize) -> String {
    if width(s) <= w { s.to_string() } else { truncate_exact(s, w).trim_end_matches(' ').to_string() }
}

/// Shorten `s` to at most `w` columns, keeping its end when that is a short last part: a line
/// that ends with what to do (`(try again)`) or what it calls (`· shop.touch()`) is cut in its
/// middle, which a cut at the end would lose. The end kept is the last ` · ` part, or the last
/// ` (…)` when `s` ends with it, when it takes at most two thirds of `w`; without one `s` is cut
/// at its end ([`clip`]).
pub fn clip_middle(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    let paren = s.ends_with(')').then(|| s.rfind(" (")).flatten();
    let at = [s.rfind(" · "), paren].into_iter().flatten().max();
    match at.map(|i| s.split_at(i)) {
        Some((head, tail)) if width(tail) <= w * 2 / 3 => format!("{}{tail}", truncate_exact(head, w - width(tail))),
        _ => clip(s, w),
    }
}

/// Shorten `s` to at most `w` columns by cutting its start, `…` in its place: what ends a path
/// (the folder it names) stays.
pub fn clip_start(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut used = 1;
    for g in s.graphemes(true).rev() {
        let gw = grapheme_width(g);
        if used + gw > w {
            break;
        }
        used += gw;
        kept.push(g);
    }
    kept.push("…");
    kept.reverse();
    kept.concat()
}

/// Shorten `s` to at most `w` columns by cutting its middle, `…` in its place: its start and its
/// end stay (names that share a start, `order_items` and `order_notes`, still read apart). The
/// start gets the extra column of an odd width, and the columns a wide character does not fit
/// in go to the end.
pub fn cut_middle(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    if w < 3 {
        return clip(s, w);
    }
    let keep = w - 1;
    let mut head = String::new();
    let mut used = 0;
    for g in s.graphemes(true) {
        let gw = grapheme_width(g);
        if used + gw > keep - keep / 2 {
            break;
        }
        used += gw;
        head.push_str(g);
    }
    let mut tail = Vec::new();
    let mut tail_used = 0;
    for g in s.graphemes(true).rev() {
        let gw = grapheme_width(g);
        if used + tail_used + gw > keep {
            break;
        }
        tail_used += gw;
        tail.push(g);
    }
    tail.reverse();
    format!("{head}…{}", tail.concat())
}

/// Shorten the path `s` to at most `w` columns: its longest part is cut in the middle ([`cut_middle`]), then
/// the next longest, so the other folders stay and long names still read apart. When all parts are
/// short and it is still too wide, the path as a whole is cut in the middle.
pub fn cut_path(s: &str, w: usize) -> String {
    /// A part keeps at least so many columns.
    const PART: usize = 12;
    let mut parts: Vec<String> = s.split_inclusive(std::path::is_separator).map(str::to_string).collect();
    loop {
        let over = parts.iter().map(|p| width(p)).sum::<usize>().saturating_sub(w);
        if over == 0 {
            return parts.concat();
        }
        let Some(longest) = parts.iter_mut().max_by_key(|p| width(p)).filter(|p| width(p) > PART) else {
            return cut_middle(&parts.concat(), w);
        };
        *longest = cut_middle(longest, (width(longest).saturating_sub(over)).max(PART));
    }
}

/// The ` · ` parts of `s` that fit `w` columns: the first always (clipped when even it does not
/// fit), then each next one while it fits whole, so no part is ever cut in its middle.
pub fn whole_parts(s: &str, w: usize) -> String {
    let mut parts = s.split(" · ");
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        if width(&out) + 3 + width(part) > w {
            break;
        }
        out.push_str(" · ");
        out.push_str(part);
    }
    clip(&out, w)
}

/// Word-agnostic hard wrap used by the cell viewer: keeps explicit newlines, expands tabs
/// to 4 spaces, and breaks lines at grapheme boundaries when they exceed `w` columns.
pub fn wrap(s: &str, w: usize) -> Vec<String> {
    wrap_most(s, w, usize::MAX)
}

/// The first `most` lines of [`wrap`]: no more of `s` is read than they take.
pub fn wrap_most(s: &str, w: usize, most: usize) -> Vec<String> {
    let w = w.max(2);
    let mut out = Vec::new();
    for raw in s.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let mut line = String::new();
        let mut acc = 0;
        if out.len() >= most {
            break;
        }
        for g in raw.graphemes(true) {
            let (g, gw) = if g == "\t" { ("    ", 4) } else { (g, grapheme_width(g)) };
            if acc + gw > w && acc > 0 {
                out.push(std::mem::take(&mut line));
                if out.len() >= most {
                    return out;
                }
                acc = 0;
            }
            line.push_str(g);
            acc += gw;
        }
        out.push(line);
    }
    out
}

/// Wrap prose at spaces so words stay whole; a word wider than `w` is broken like [`wrap`].
pub fn wrap_words(s: &str, w: usize) -> Vec<String> {
    let w = w.max(2);
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in s.split(' ').filter(|x| !x.is_empty()) {
        let sep = usize::from(!line.is_empty());
        if width(&line) + sep + width(word) <= w {
            if sep == 1 {
                line.push(' ');
            }
            line.push_str(word);
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        let mut parts = wrap(word, w);
        line = parts.pop().unwrap_or_default();
        out.extend(parts);
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// The folder separators of a path as shown: `/`, and `\` on Windows.
fn path_separators() -> &'static [char] {
    if cfg!(windows) { &['/', '\\'] } else { &['/'] }
}

/// Wrap `s` at spaces as [`wrap_words`] does, but path `path` (a part of `s`, as shown) only
/// after a folder separator (`/`, and `\` on Windows): a path that does not fit where it starts
/// goes to the next line whole, and one longer than a line breaks at the last separator that
/// fits, so no folder's or file's name is cut where it fits on a line. A name longer than a line
/// is broken like [`wrap`]. Text written against the path (a `.` after it) stays with it.
pub fn wrap_path(s: &str, path: &str, w: usize) -> Vec<String> {
    wrap_path_at(s, path, w, path_separators())
}

/// [`wrap_path`] with folder separators `seps`.
fn wrap_path_at(s: &str, path: &str, w: usize, seps: &[char]) -> Vec<String> {
    let Some(at) = s.find(path).filter(|_| !path.is_empty()) else {
        return wrap_words(s, w);
    };
    let w = w.max(2);
    let (before, after) = (&s[..at], &s[at + path.len()..]);
    // What is written against the path, before and after it, goes with its first and last piece.
    let (words_before, glue_before) = before.rsplit_once(' ').unwrap_or(("", before));
    let (glue_after, words_after) = after.split_once(' ').unwrap_or((after, ""));
    let mut pieces = path_pieces(path, seps);
    pieces[0].insert_str(0, glue_before);
    if let Some(last) = pieces.last_mut() {
        last.push_str(glue_after);
    }
    let mut out = Vec::new();
    let mut line = String::new();
    for word in words_before.split(' ').filter(|x| !x.is_empty()) {
        put_word(&mut out, &mut line, word, w);
    }
    let whole = pieces.concat();
    let sep = usize::from(!line.is_empty());
    if width(&line) + sep + width(&whole) <= w || width(&whole) <= w {
        put_word(&mut out, &mut line, &whole, w);
    } else {
        for (i, piece) in pieces.iter().enumerate() {
            let sep = usize::from(i == 0 && !line.is_empty());
            if width(&line) + sep + width(piece) <= w {
                if sep == 1 {
                    line.push(' ');
                }
                line.push_str(piece);
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            let mut parts = wrap(piece, w);
            line = parts.pop().unwrap_or_default();
            out.extend(parts);
        }
    }
    for word in words_after.split(' ').filter(|x| !x.is_empty()) {
        put_word(&mut out, &mut line, word, w);
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// `path` cut after each folder separator (one of `seps`); separators that start it stay with
/// the first name (`/Users/`, not `/` alone).
fn path_pieces(path: &str, seps: &[char]) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in path.chars() {
        cur.push(c);
        if seps.contains(&c) && !cur.chars().all(|c| seps.contains(&c)) {
            pieces.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() || pieces.is_empty() {
        pieces.push(cur);
    }
    pieces
}

/// Put `word` on `line` after a space when it fits in `w` columns, else on a new line (wrapped
/// like [`wrap`] when it is wider than `w`), as [`wrap_words`] does.
fn put_word(out: &mut Vec<String>, line: &mut String, word: &str, w: usize) {
    let sep = usize::from(!line.is_empty());
    if width(line) + sep + width(word) <= w {
        if sep == 1 {
            line.push(' ');
        }
        line.push_str(word);
        return;
    }
    if !line.is_empty() {
        out.push(std::mem::take(line));
    }
    let mut parts = wrap(word, w);
    *line = parts.pop().unwrap_or_default();
    out.extend(parts);
}

/// Wrap one line at blanks to `w` columns keeping every character: the pieces joined give `s`
/// back. A run of blanks where it breaks starts the next piece; a word wider than `w`, or one
/// that follows only blanks, is broken like [`wrap`] (tabs kept as they are). One pass over `s`,
/// however long a word is.
pub fn wrap_exact(s: &str, w: usize) -> Vec<String> {
    let w = w.max(2);
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    // The width of `line`.
    let mut lw = 0;
    let mut rest = s;
    // Each word, with the blanks before it.
    while !rest.is_empty() {
        let lead = rest.len() - rest.trim_start_matches(' ').len();
        let end = lead + rest[lead..].find(' ').unwrap_or(rest.len() - lead);
        let (run, tail) = rest.split_at(end);
        rest = tail;
        let rw = width(run);
        if lw + rw <= w {
            line.push_str(run);
            lw += rw;
            continue;
        }
        if !line.trim().is_empty() {
            out.push(std::mem::take(&mut line));
            lw = 0;
        }
        // Too wide on its own: cut at grapheme boundaries, the last part goes on.
        for g in run.graphemes(true) {
            let gw = grapheme_width(g);
            if lw + gw > w && !line.is_empty() {
                out.push(std::mem::take(&mut line));
                lw = 0;
            }
            line.push_str(g);
            lw += gw;
        }
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// A tab in a statement shown whole reaches the next multiple of this many columns, as in the
/// editor.
const STATEMENT_TAB: usize = 4;

/// Statement `sql` as it is sent, in rows of at most `w` columns, nothing of it left out: its own
/// lines (without the blank lines at its start and end, the blanks at their ends and the `\r` of
/// a `\r\n`), a tab as blanks to the next multiple of four columns, and a control character or
/// one that takes no column (a zero width space, a direction mark) as U+FFFD, so that each
/// shows; a line wider than `w` is wrapped at blanks ([`wrap_exact`]). Each row comes with the
/// columns it is indented by: its line's own indent (up to a quarter of `w`), which the rows a
/// line wraps to keep, under where its text starts.
pub fn statement_rows(sql: &str, w: usize) -> Vec<(usize, String)> {
    let lines: Vec<String> = sql.split('\n').map(|l| statement_line(l.strip_suffix('\r').unwrap_or(l))).collect();
    let blank = |l: &String| l.trim_matches(' ').is_empty();
    let Some(first) = lines.iter().position(|l| !blank(l)) else { return Vec::new() };
    let last = lines.iter().rposition(|l| !blank(l)).unwrap_or(first);
    let mut out = Vec::new();
    for l in &lines[first..=last] {
        let l = l.trim_end_matches(' ');
        if l.is_empty() {
            out.push((0, String::new()));
            continue;
        }
        let lead = (l.len() - l.trim_start_matches(' ').len()).min(w / 4);
        out.extend(wrap_exact(&l[lead..], w.saturating_sub(lead)).into_iter().map(|r| (lead, r)));
    }
    out
}

/// Line `l` of a statement as [`statement_rows`] shows it.
fn statement_line(l: &str) -> String {
    let mut out = String::with_capacity(l.len());
    let mut col = 0;
    for g in l.graphemes(true) {
        if g == "\t" {
            let n = STATEMENT_TAB - col % STATEMENT_TAB;
            out.push_str(&" ".repeat(n));
            col += n;
        } else if g.chars().any(char::is_control) || grapheme_width(g) == 0 {
            out.push('\u{FFFD}');
            col += 1;
        } else {
            out.push_str(g);
            col += grapheme_width(g);
        }
    }
    out
}

/// `v` with one decimal under 10 and none above (`4.2`, `11`), without a trailing `.0`.
fn short_number(v: f64) -> String {
    let one = (v * 10.0).round() / 10.0;
    if one < 10.0 && one.fract() != 0.0 { format!("{one:.1}") } else { format!("{}", v.round()) }
}

/// A count in few characters: `950`, `4.2k`, `11k`, `3.1M`, `2B`.
pub fn human_count(n: u64) -> String {
    let v = n as f64;
    match n {
        0..1_000 => n.to_string(),
        1_000..999_500 => format!("{}k", short_number(v / 1e3)),
        999_500..999_500_000 => format!("{}M", short_number(v / 1e6)),
        _ => format!("{}B", short_number(v / 1e9)),
    }
}

/// A size in bytes in few characters: `512 B`, `8 KB`, `4.2 MB`, `19 GB` (units of 1024).
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1023.5 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{} {}", short_number(v), UNITS[u]) }
}

#[cfg(test)]
mod tests;
