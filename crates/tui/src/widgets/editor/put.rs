//! A statement put into the text by the app (a template from the explorer), below the statement
//! under the cursor.

use super::*;
use datarig_core::sql::dialect::Dialect;
use datarig_core::sql::lexer::{LexState, Tok, lex_in};
use datarig_core::sql::split::{Statement, runs_from, runs_need_whole_text, statement_at};

impl Editor {
    /// Put `sql`, one statement with its `;`, below the statement under the cursor with a blank line
    /// on either side (into an empty text: at its start). A statement that has no terminator gets
    /// one, so that the two stay apart: a `;`, or in SQL Server a `GO` line, as a run there is a
    /// whole batch. One undo step takes it all out again. The cursor ends on the first `<` of
    /// `sql`, the first place to fill in, else at its start; the editor in Normal mode.
    ///
    /// `false`, and nothing changed, for a read-only text and where `sql` would not be a statement
    /// of its own there with every other one as it was: inside a string or a comment that is not
    /// closed, under a `DELIMITER` of MySQL's.
    pub fn put_statement(&mut self, sql: &str) -> bool {
        if self.read_only {
            return false;
        }
        let d = self.lang.dialect();
        let Some((text, at)) = with_statement(&self.text(), self.offset(), sql.trim_end(), d) else { return false };
        self.replace_text(&text);
        let place = lex_in(sql, d).into_iter().find(|t| t.kind == Tok::Op && t.text(sql) == "<").map_or(0, |t| t.start);
        self.set_cursor_offset(at + place);
        self.want_x = None;
        self.clamp();
        true
    }
}

/// `text` (dialect `d`) with `sql` below the statement at byte `cursor`, and where `sql` starts in
/// it ([`Editor::put_statement`]); `None` when it cannot stand there on its own.
fn with_statement(text: &str, cursor: usize, sql: &str, d: Dialect) -> Option<(String, usize)> {
    if text.trim().is_empty() {
        return Some((sql.to_string(), 0));
    }
    let units = |s: &str| runs_from(s, d, LexState::default());
    let body = |s: &str, u: &Statement| s[u.start..u.end].trim_end_matches(';').trim_end().to_string();
    let old = units(text);
    // The end of the statement's code, and where the text goes in: at the end of its line when only
    // a comment follows it there, else right after it.
    let (code, after) = match statement_at(&old, cursor).or((!old.is_empty()).then_some(0)) {
        Some(i) => {
            let u = old[i];
            let line = text[u.end..].find('\n').map_or(text.len(), |n| u.end + n);
            let alone = old.get(i + 1).is_none_or(|next| next.start >= line);
            (u.body_end, if alone { line } else { u.end })
        }
        // Comments only: below them.
        None => (text.trim_end().len(), text.trim_end().len()),
    };
    let rest = &text[after..];
    let before_rest = match rest.trim().is_empty() {
        true => "",
        false => ["\n\n", "\n", ""][rest.bytes().take_while(|b| *b == b'\n').count().min(2)],
    };
    let ends: [&str; 2] = if runs_need_whole_text(d) { ["", "\nGO"] } else { ["", ";"] };
    for end in ends {
        for close in ["", ends[1]] {
            let head = format!("{}{end}{}\n\n", &text[..code], &text[code..after]);
            let new = format!("{head}{sql}{close}{before_rest}{rest}");
            let now = units(&new);
            let Some(mine) = now.iter().position(|u| u.start == head.len()) else { continue };
            // Ended by its own `;` (a batch ends at its `GO`, or with the text).
            if !runs_need_whole_text(d) && now[mine].end == now[mine].body_end {
                continue;
            }
            let others = now.iter().enumerate().filter(|(i, _)| *i != mine).map(|(_, u)| body(&new, u));
            if body(&new, &now[mine]) == sql.trim_end_matches(';').trim_end()
                && others.eq(old.iter().map(|u| body(text, u)))
            {
                return Some((new, head.len()));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
