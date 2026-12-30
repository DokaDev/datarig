//! Statement splitter. Splits on `;` outside strings, quoted identifiers,
//! dollar bodies and comments (as the text's dialect lexes them; in MySQL, on the terminator a
//! client `DELIMITER` line set, and the line itself is no statement). Comment/whitespace-only
//! pieces are not statements. An executable comment (`/*! … */`, MariaDB's `/*M! … */`), or a
//! comment that holds one, is never left out of a statement, in any dialect.

use super::dialect::Dialect;
use super::lexer::{LexState, Tok, lex_from};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Statement {
    /// First byte of code (not a blank or a plain comment).
    pub start: usize,
    /// End of the last token of code before the terminating `;` (exclusive).
    pub body_end: usize,
    /// End including the `;` when present (exclusive).
    pub end: usize,
}

impl Statement {
    pub fn body<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.body_end]
    }
}

/// The statements of PostgreSQL text `src` ([`split_in`]).
pub fn split(src: &str) -> Vec<Statement> {
    split_in(src, Dialect::Postgres)
}

/// The statements of `src`, text in dialect `d`.
pub fn split_in(src: &str, d: Dialect) -> Vec<Statement> {
    split_from(src, d, LexState::default())
}

/// [`split_in`] for text that starts where the lexer's state is `state` (see
/// [`lex_from`]): what ends a statement is the terminator in effect there.
pub fn split_from(src: &str, d: Dialect, state: LexState) -> Vec<Statement> {
    match d {
        Dialect::MySql(m) | Dialect::MariaDb(m) if m.foreign_charset => return unsplit(src, d, state),
        Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) => {}
        // A trigger's body is cut as the library cuts it; its text has no state of the client's.
        Dialect::Sqlite => return split_sqlite(src),
        // A `GO` line ends a statement too; its text has no state of the client's.
        Dialect::Mssql => return split_mssql(src),
    }
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut body_end = 0;
    for t in lex_from(src, d, state) {
        if t.kind == Tok::Semi {
            if let Some(s) = start.take() {
                out.push(Statement { start: s, body_end, end: t.end });
            }
        } else if t.kind == Tok::Directive {
            // A client command comes only where no statement has begun, or after executable
            // comments that no `;` ended: they are a statement of their own.
            if let Some(s) = start.take() {
                out.push(Statement { start: s, body_end, end: body_end });
            }
        } else if !t.is_trivia() || is_executable_comment(t.text(src)) {
            start.get_or_insert(t.start);
            body_end = t.end;
        }
    }
    if let Some(s) = start {
        out.push(Statement { start: s, body_end, end: body_end });
    }
    out
}

/// The statements of MySQL text `src` on a session whose client character set the lexer does not
/// read as the server does ([`super::dialect::MySqlMode::foreign_charset`]): where a statement
/// ends is not known, so all of the text is one statement, from its first character that is not
/// blank to the end of the last statement the lexer finds (what follows it, a last `;` and the
/// blanks and comments after it, is left out); none when the lexer finds only blanks and comments.
fn unsplit(src: &str, d: Dialect, state: LexState) -> Vec<Statement> {
    let read = match d {
        Dialect::MySql(m) => Dialect::MySql(super::dialect::MySqlMode { foreign_charset: false, ..m }),
        Dialect::MariaDb(m) => Dialect::MariaDb(super::dialect::MySqlMode { foreign_charset: false, ..m }),
        Dialect::Postgres | Dialect::Sqlite | Dialect::Mssql => d,
    };
    let Some(last) = split_from(src, read, state).pop() else { return Vec::new() };
    let start = (src.len() - src.trim_start().len()).min(last.start);
    vec![Statement { start, body_end: last.body_end, end: last.end }]
}

/// The statements of SQLite text `src`, as the library cuts it: on `;` outside strings, names,
/// parameters and comments, except inside a trigger's body (`CREATE [TEMP] TRIGGER … BEGIN …;
/// …; END`, after `EXPLAIN [QUERY PLAN]` too), which ends at the `END` that follows a `;`
/// there. A `/*! … */` comment is a comment in SQLite ([`split_in`] of [`Dialect::Sqlite`]).
pub fn split_sqlite(src: &str) -> Vec<Statement> {
    split_sqlite_tokens(src, &super::lexer::sqlite::lex(src))
}

/// [`split_sqlite`] of a text whose tokens are read already.
pub fn split_sqlite_tokens(src: &str, tokens: &[super::lexer::Token]) -> Vec<Statement> {
    /// Where a statement is, as far as a trigger's body goes.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum At {
        /// Before its first word.
        Start,
        /// After `EXPLAIN` or `EXPLAIN QUERY PLAN` (and nothing else).
        Explain,
        /// After `CREATE`, or `CREATE TEMP`.
        Create,
        /// In a statement that is no trigger.
        Plain,
        /// In a trigger, not right after a `;` of its body.
        Trigger,
        /// In a trigger, right after a `;` of its body.
        TriggerSemi,
        /// In a trigger, after `END` that followed a `;`: the next `;` ends it.
        TriggerEnd,
    }
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut body_end = 0;
    let mut at = At::Start;
    let mut explain_words = 0;
    for t in tokens {
        if t.is_trivia() {
            continue;
        }
        let word = |w: &str| t.is_word() && t.text(src).eq_ignore_ascii_case(w);
        if t.kind == Tok::Semi {
            match at {
                At::Trigger | At::TriggerSemi => {
                    at = At::TriggerSemi;
                    body_end = t.end;
                    continue;
                }
                _ => {
                    if let Some(s) = start.take() {
                        out.push(Statement { start: s, body_end, end: t.end });
                    }
                    at = At::Start;
                    explain_words = 0;
                    continue;
                }
            }
        }
        start.get_or_insert(t.start);
        body_end = t.end;
        at = match at {
            At::Start | At::Explain if word("CREATE") => At::Create,
            At::Start if word("EXPLAIN") => At::Explain,
            At::Explain if explain_words == 0 && word("QUERY") => {
                explain_words = 1;
                At::Explain
            }
            At::Explain if explain_words == 1 && word("PLAN") => {
                explain_words = 2;
                At::Explain
            }
            At::Create if word("TEMP") || word("TEMPORARY") => At::Create,
            At::Create if word("TRIGGER") => At::Trigger,
            At::Start | At::Explain | At::Create | At::Plain => At::Plain,
            At::TriggerSemi if word("END") => At::TriggerEnd,
            At::Trigger | At::TriggerSemi | At::TriggerEnd => At::Trigger,
        };
    }
    if let Some(s) = start {
        out.push(Statement { start: s, body_end, end: body_end });
    }
    out
}

/// A batch of SQL Server text: what lies between two `GO` lines (or the text's start or end),
/// sent to the server as one SQL batch ([`mssql_batches`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch {
    /// First byte of code (not a blank or a comment).
    pub start: usize,
    /// End of its last token of code (exclusive).
    pub end: usize,
}

impl Batch {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }
}

/// Why SQL Server text is not cut into batches: a line whose first word is `GO` that is not a
/// separator the app sends batches by. Each holds the byte its line starts at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoRefusal {
    /// `GO n`: a count (the client tools run the batch before it `n` times).
    Count { at: usize },
    /// A `GO` line (alone or with a count) inside a string, a name or a block comment: client
    /// tools disagree on whether it ends a batch there.
    InsideText { at: usize },
    /// `GO` followed by something other than blanks, a count or a `--` comment.
    NotAlone { at: usize },
}

/// What a line whose first word is `GO` is, by its text alone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GoLine {
    /// `GO`, then blanks and an optional `--` comment.
    Separator,
    /// `GO n`.
    Count,
    /// `GO` and something else.
    NotAlone,
}

/// The lines of `src`: the byte each starts at and its end (before its `\n`, `\r\n` or `\r`).
fn lines(src: &str) -> Vec<(usize, usize)> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                out.push((start, i));
                start = i + 1;
            }
            b'\r' => {
                out.push((start, i));
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push((start, bytes.len()));
    out
}

/// Whether `line` starts, after blanks, with the word `GO` (any case), and what it is then.
fn go_line(line: &str) -> Option<GoLine> {
    use super::lexer::mssql::is_space;
    let blank = |c: char| is_space(c) || c == '\u{feff}';
    let rest = line.trim_start_matches(blank);
    let word = rest.get(..2).filter(|w| w.eq_ignore_ascii_case("GO"))?;
    let after = &rest[word.len()..];
    if after
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '#' | '$') || !c.is_ascii())
    {
        return None;
    }
    let after = after.trim_start_matches(blank);
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let tail = after[digits..].trim_start_matches(blank);
    let ends = tail.is_empty() || tail.starts_with("--");
    Some(match (digits, ends) {
        (0, true) => GoLine::Separator,
        (_, true) => GoLine::Count,
        _ => GoLine::NotAlone,
    })
}

/// The `GO` separator lines of `src` as byte ranges (the whole line, without its line end), or
/// why the text is not cut. Read by text and checked against the lexer: a `GO` line counts only
/// where no string, name or block comment is open at its start.
fn go_lines(src: &str) -> Result<Vec<(usize, usize)>, GoRefusal> {
    let toks = super::lexer::mssql::lex(src);
    let inside = |at: usize| {
        let i = toks.partition_point(|t| t.end <= at);
        toks.get(i).is_some_and(|t| t.start < at && t.kind != Tok::Whitespace)
    };
    let mut out = Vec::new();
    for (start, end) in lines(src) {
        let Some(kind) = go_line(&src[start..end]) else { continue };
        if inside(start) {
            // Text inside a string, a name or a comment that only starts with the word is
            // not a `GO` line to any tool.
            if kind == GoLine::NotAlone {
                continue;
            }
            return Err(GoRefusal::InsideText { at: start });
        }
        match kind {
            GoLine::Separator => out.push((start, end)),
            GoLine::Count => return Err(GoRefusal::Count { at: start }),
            GoLine::NotAlone => return Err(GoRefusal::NotAlone { at: start }),
        }
    }
    Ok(out)
}

/// The batches of SQL Server text `src`, cut at `GO` lines as SQL Server's client tools cut
/// them: a line that holds `GO` alone (any case, blanks around it, a `--` comment after it).
/// The `GO` line is sent with no batch. A batch of blanks and comments only is none. Text with
/// a `GO` line the app does not cut by ([`GoRefusal`]) is refused whole: nothing of it is sent.
pub fn mssql_batches(src: &str) -> Result<Vec<Batch>, GoRefusal> {
    let gos = go_lines(src)?;
    let mut out = Vec::new();
    let mut from = 0;
    for (go_start, go_end) in gos.into_iter().chain([(src.len(), src.len())]) {
        let code: Vec<_> =
            super::lexer::mssql::lex(&src[from..go_start]).into_iter().filter(|t| !t.is_trivia()).collect();
        if let (Some(first), Some(last)) = (code.first(), code.last()) {
            out.push(Batch { start: from + first.start, end: from + last.end });
        }
        from = go_end;
    }
    Ok(out)
}

/// The statements of SQL Server text `src` ([`split_in`] of [`Dialect::Mssql`]): cut at `;`
/// outside strings, names and comments,
/// and at `GO` lines, which belong to no statement. T-SQL does not need a `;` between
/// statements, so one of these may hold more than one statement: it is judged whole. Never
/// refuses: a `GO` line that [`mssql_batches`] refuses is cut at here, except one inside a
/// string, a name or a block comment.
pub fn split_mssql(src: &str) -> Vec<Statement> {
    let toks = super::lexer::mssql::lex(src);
    let inside = |at: usize| {
        let i = toks.partition_point(|t| t.end <= at);
        toks.get(i).is_some_and(|t| t.start < at && t.kind != Tok::Whitespace)
    };
    let gos: Vec<(usize, usize)> =
        lines(src).into_iter().filter(|&(s, e)| go_line(&src[s..e]).is_some() && !inside(s)).collect();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut body_end = 0;
    let mut g = 0;
    for t in &toks {
        while g < gos.len() && gos[g].1 <= t.start {
            g += 1;
        }
        if g < gos.len() && t.start >= gos[g].0 {
            // A token of a `GO` line ends the statement before it.
            if let Some(s) = start.take() {
                out.push(Statement { start: s, body_end, end: body_end });
            }
            continue;
        }
        if t.kind == Tok::Semi {
            if let Some(s) = start.take() {
                out.push(Statement { start: s, body_end, end: t.end });
            }
        } else if !t.is_trivia() {
            start.get_or_insert(t.start);
            body_end = t.end;
        }
    }
    if let Some(s) = start {
        out.push(Statement { start: s, body_end, end: body_end });
    }
    out
}

/// What a run of SQL Server text `src` sends, one SQL batch each, as statements (`body_end` and
/// `end` at the batch's last token, its `;` with it): its [`mssql_batches`], or, when a `GO`
/// line is one the app does not cut by, the whole text as one (blanks around it left out, the
/// comments kept: the line may be inside one), which keeps that line for the run to be refused
/// by ([`mssql_batches`] of it).
pub fn mssql_runs(src: &str) -> Vec<Statement> {
    let whole = |start: usize, end: usize| Statement { start, body_end: end, end };
    match mssql_batches(src) {
        Ok(batches) => batches.into_iter().map(|b| whole(b.start, b.end)).collect(),
        Err(_) => {
            let first = super::lexer::mssql::lex(src).into_iter().find(|t| t.kind != Tok::Whitespace);
            first.map(|t| whole(t.start, src.trim_end().len())).into_iter().collect()
        }
    }
}

/// What a run of text in dialect `d` sends, one unit each, the text starting where the lexer's
/// state is `state`: its statements ([`split_from`]), or in SQL Server its `GO` batches whole
/// ([`mssql_runs`]: a variable lives for its batch).
pub fn runs_from(src: &str, d: Dialect, state: LexState) -> Vec<Statement> {
    match d {
        Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite => split_from(src, d, state),
        Dialect::Mssql => mssql_runs(src),
    }
}

/// Whether the units a run of text in dialect `d` sends ([`runs_from`]) are found only in the
/// whole text: a SQL Server batch ends at the next `GO` line, however far. Otherwise a unit is
/// found in the lines around it.
pub fn runs_need_whole_text(d: Dialect) -> bool {
    match d {
        Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite => false,
        Dialect::Mssql => true,
    }
}

/// Why a run of `sql` in dialect `d` is not sent: in SQL Server, a `GO` line the app does not
/// cut batches at ([`mssql_batches`]). Each batch runs once: `GO 2` is not run twice, nor once.
pub fn run_refusal(sql: &str, d: Dialect) -> Option<GoRefusal> {
    match d {
        Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite => None,
        Dialect::Mssql => mssql_batches(sql).err(),
    }
}

/// A comment that is, or holds, an executable comment (MySQL's and MariaDB's `/*! … */`,
/// MariaDB's `/*M! … */`, versioned too). Kept in a statement whatever the text's dialect: the
/// server may be of another kind than the reading.
pub fn is_executable_comment(comment: &str) -> bool {
    comment.contains("/*!") || comment.contains("/*M!")
}

/// Statement under the cursor: the one whose `[start, end]` contains it (so "right after `;`"
/// still counts), otherwise the closest statement before the cursor (cursor on blank lines /
/// whitespace after a `;`).
pub fn statement_at(stmts: &[Statement], cursor: usize) -> Option<usize> {
    stmts
        .iter()
        .position(|s| cursor >= s.start && cursor <= s.end)
        .or_else(|| stmts.iter().rposition(|s| s.end <= cursor))
}

/// Byte range of the `;`-delimited segment containing `cursor` (used by completion so that
/// incomplete trailing text still forms its own context). PostgreSQL ([`segment_at_in`]).
pub fn segment_at(src: &str, cursor: usize) -> (usize, usize) {
    segment_at_in(src, cursor, Dialect::Postgres)
}

/// [`segment_at`] in text of dialect `d`.
pub fn segment_at_in(src: &str, cursor: usize, d: Dialect) -> (usize, usize) {
    segment_at_from(src, cursor, d, LexState::default())
}

/// [`segment_at_in`] for text that starts where the lexer's state is `state`. A client command
/// line ends a segment too; the cursor inside one, or inside a terminator of more than one
/// character, is in the segment before it.
pub fn segment_at_from(src: &str, cursor: usize, d: Dialect, state: LexState) -> (usize, usize) {
    let mut seg_start = 0;
    for t in lex_from(src, d, state) {
        if t.ends_statement() {
            if cursor < t.end {
                return (seg_start, t.start);
            }
            seg_start = t.end;
        }
    }
    (seg_start, src.len())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_mssql;
