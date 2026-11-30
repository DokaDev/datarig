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
        Dialect::Postgres | Dialect::MySql(_) | Dialect::MariaDb(_) => {}
        // A trigger's body is cut as the library cuts it; its text has no state of the client's.
        Dialect::Sqlite => return split_sqlite(src),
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

/// The statements of SQLite text `src`, as the library cuts it: on `;` outside strings, names,
/// parameters and comments, except inside a trigger's body (`CREATE [TEMP] TRIGGER … BEGIN …;
/// …; END`, after `EXPLAIN [QUERY PLAN]` too), which ends at the `END` that follows a `;`
/// there. A `/*! … */` comment is a comment in SQLite ([`split_in`] of [`Dialect::Sqlite`]).
pub fn split_sqlite(src: &str) -> Vec<Statement> {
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
    for t in super::lexer::sqlite::lex(src) {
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
