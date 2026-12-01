//! An `EXPLAIN` the user ran for a text plan, asked again for the plan as JSON: the same
//! statement with the same options, its `FORMAT` (`TEXT`, `YAML`, `XML`, or none) replaced
//! by `FORMAT JSON`. PostgreSQL syntax only: another database states its plan options in its
//! own words, and gets a helper of its own.
//!
//! The text is read with the lexer, so comments, quoted names and the case of the words are
//! taken as the server takes them; whatever is not changed is kept as it was written
//! (comments included). [`json`] then has PostgreSQL's parser (through [`risk`]) confirm that
//! both texts are an `EXPLAIN` and that the new one runs the statement exactly when the old one
//! did (`ANALYZE`): a text the two read differently is refused, never run.
//!
//! Running it again may run more than the planner even without `ANALYZE`: the server evaluates
//! an `EXECUTE`'s parameters to plan it, and the planner folds immutable and stable functions,
//! also those a view, a user operator or an overload of a built-in name hides. So it is free of
//! a question only on the allowlist of what the app may run again unasked
//! ([`risk::repeat`](crate::sql::risk::repeat)): no `ANALYZE`, no `EXECUTE`, and the statement
//! it wraps ([`JsonExplain::statement`]) a plain `SELECT` its text check takes. What only the
//! server can tell (a view, a shadowed name) is asked of the server right before
//! (`repeat::check_query`), as before a re-run for the next page.
//!
//! [`risk`]: crate::sql::risk

use crate::sql::dialect::{Dialect, MySqlMode};
use crate::sql::lexer::{Tok, Token, lex, lex_in};
use crate::sql::risk::mysql::Judge;
use crate::sql::risk::{self, Explain};

/// An `EXPLAIN` that asks for the plan in a format the plan view reads (PostgreSQL's JSON,
/// MySQL's tree).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonExplain {
    pub sql: String,
    /// It has `ANALYZE`: the statement runs again (a write is rolled back by the driver).
    pub analyze: bool,
    /// Running it again runs something beyond planning, or may: `ANALYZE`, an `EXECUTE` (its
    /// parameters are evaluated to plan it), or a statement off the allowlist of
    /// `risk::repeat`. Asked about first; only `ANALYZE` is rolled back. When it is `false`,
    /// the server's half of that allowlist is still to be asked for [`JsonExplain::statement`].
    pub evaluates: bool,
    /// The statement the `EXPLAIN` wraps, as written (a trailing `;` left out).
    pub statement: String,
}

/// Why a text is not asked again for a JSON plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotJson {
    /// It is not an `EXPLAIN`.
    NotExplain,
    /// More than one statement.
    Several,
    /// It asks for a plan the plan view reads already (JSON; MySQL: the tree).
    AlreadyJson,
    /// It ran its statement with `ANALYZE` already (MySQL, whose result the plan view reads
    /// when it is the tree): never run again.
    Analyzed,
    /// Its options or its statement cannot be read (nothing after them, a list that does not
    /// end, an empty option, a text PostgreSQL's parser reads otherwise).
    Unreadable,
}

/// `sql` (one `EXPLAIN`) with `FORMAT JSON`, checked by PostgreSQL's parser: both texts are an
/// `EXPLAIN`, and the new one has `ANALYZE` exactly when `sql` has. Parses `sql` twice: for an
/// action, not for every frame ([`json_text`] is the lexer's reading alone).
pub fn json(sql: &str) -> Result<JsonExplain, NotJson> {
    let out = json_text(sql)?;
    let risk = risk::classify(sql);
    let before = risk.explain;
    if before == Explain::No || risk::classify(&out.sql).explain != before {
        return Err(NotJson::Unreadable);
    }
    let analyze = out.analyze || before == Explain::Analyze;
    let plain = risk.class == risk::Class::Read && risk.danger.is_none() && !risk.runs_code && !risk.writes;
    let allowed = risk::repeat::repeatable(&out.statement).is_ok();
    Ok(JsonExplain { analyze, evaluates: out.evaluates || analyze || !plain || !allowed, ..out })
}

/// [`json`] for text in dialect `d`. Only PostgreSQL's plan options are read: another dialect's
/// `EXPLAIN` is [`NotJson::Unreadable`].
pub fn json_in(sql: &str, d: Dialect) -> Result<JsonExplain, NotJson> {
    match d {
        Dialect::Postgres => json(sql),
        Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql => Err(NotJson::Unreadable),
    }
}

/// [`json_text`] for text in dialect `d` (see [`json_in`]).
pub fn json_text_in(sql: &str, d: Dialect) -> Result<JsonExplain, NotJson> {
    match d {
        Dialect::Postgres => json_text(sql),
        Dialect::MySql(_) | Dialect::MariaDb(_) | Dialect::Sqlite | Dialect::Mssql => Err(NotJson::Unreadable),
    }
}

/// MySQL `sql` (one `EXPLAIN`, `DESCRIBE` or `DESC` of a statement, judged by `judge`, in its
/// sql mode) asked again as `EXPLAIN FORMAT=TREE` of its statement, checked by MySQL's
/// classifier: both texts are a plan of a statement that runs nothing (no `ANALYZE`).
pub fn tree(sql: &str, judge: Judge) -> Result<JsonExplain, NotJson> {
    let out = tree_text(sql, judge.mode)?;
    let risk = risk::mysql::classify(sql, judge);
    if risk.explain != Explain::Plan || risk::mysql::classify(&out.sql, judge).explain != Explain::Plan {
        return Err(NotJson::Unreadable);
    }
    let plain = risk.class == risk::Class::Read && risk.danger.is_none() && !risk.runs_code && !risk.writes;
    let allowed = risk::mysql::repeatable(&out.statement, judge).is_ok();
    Ok(JsonExplain { evaluates: !plain || !allowed, ..out })
}

/// [`tree`] as the lexer reads `sql`, without the classifier's check. Refused: `ANALYZE` (it
/// ran already; a tree it gave is read as one), `INTO @v`, `FOR CONNECTION`, `FOR SCHEMA`, an
/// `EXPLAIN` of a table (its columns, not a plan), an executable comment (the server's version
/// picks what it holds) and more than one statement.
pub fn tree_text(sql: &str, mode: MySqlMode) -> Result<JsonExplain, NotJson> {
    let toks: Vec<Token> = lex_in(sql, Dialect::MySql(mode)).into_iter().filter(|t| !t.is_trivia()).collect();
    let word = |t: &Token, w: &str| t.is_word() && t.text(sql).eq_ignore_ascii_case(w);
    let Some(first) = toks.first() else { return Err(NotJson::NotExplain) };
    if first.kind == Tok::ExecComment {
        return Err(NotJson::Unreadable);
    }
    if !["EXPLAIN", "DESCRIBE", "DESC"].iter().any(|w| word(first, w)) {
        return Err(NotJson::NotExplain);
    }
    if toks.iter().any(|t| t.kind == Tok::ExecComment) {
        return Err(NotJson::Unreadable);
    }
    if let Some(semi) = toks.iter().position(|t| t.kind == Tok::Semi)
        && toks[semi..].iter().any(|t| t.kind != Tok::Semi)
    {
        return Err(NotJson::Several);
    }
    let rest = &toks[1..];
    let mut i = 0;
    loop {
        match rest.get(i) {
            Some(t) if word(t, "ANALYZE") => return Err(NotJson::Analyzed),
            Some(t) if word(t, "EXTENDED") || word(t, "PARTITIONS") => i += 1,
            Some(t) if word(t, "FORMAT") => {
                let is = rest.get(i + 1).is_some_and(|t| t.kind == Tok::Op && t.text(sql) == "=");
                let Some(v) = rest.get(i + 2).filter(|_| is) else { return Err(NotJson::Unreadable) };
                let v = v.text(sql).trim_matches(|c| matches!(c, '\'' | '"' | '`'));
                if v.eq_ignore_ascii_case("TREE") {
                    return Err(NotJson::AlreadyJson);
                }
                i += 3;
            }
            Some(t) if word(t, "INTO") || word(t, "FOR") => return Err(NotJson::Unreadable),
            _ => break,
        }
    }
    let Some(next) = rest.get(i).filter(|t| t.kind != Tok::Semi) else { return Err(NotJson::Unreadable) };
    let opens = next.kind == Tok::LParen
        || ["SELECT", "TABLE", "VALUES", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE"].iter().any(|w| word(next, w));
    if !opens {
        // `EXPLAIN t`: the table's columns.
        return Err(NotJson::NotExplain);
    }
    let statement = statement(sql, next);
    Ok(JsonExplain { sql: format!("EXPLAIN FORMAT=TREE {statement}"), analyze: false, evaluates: false, statement })
}

/// [`json`] as the lexer reads `sql`, without the parser's check.
pub fn json_text(sql: &str) -> Result<JsonExplain, NotJson> {
    let toks: Vec<Token> = lex(sql).into_iter().filter(|t| !t.is_trivia()).collect();
    let word = |t: &Token, w: &str| t.is_word() && t.text(sql).eq_ignore_ascii_case(w);
    let Some(explain) = toks.first().filter(|t| word(t, "EXPLAIN")) else { return Err(NotJson::NotExplain) };
    // One statement: nothing but `;` after the first `;`.
    if let Some(semi) = toks.iter().position(|t| t.kind == Tok::Semi)
        && toks[semi..].iter().any(|t| t.kind != Tok::Semi)
    {
        return Err(NotJson::Several);
    }
    let rest = &toks[1..];
    // An `EXECUTE` anywhere (also `CREATE TABLE … AS EXECUTE`) evaluates its parameters.
    let execute = rest.iter().any(|t| word(t, "EXECUTE"));
    let statement_at = |i: usize| rest.get(i).is_some_and(|t| t.kind != Tok::Semi);
    // `EXPLAIN (options) statement`, unless the parenthesis opens the statement itself
    // (`EXPLAIN (SELECT 1)`): an option's name is never one of these words.
    let opens_statement = |t: Option<&Token>| {
        t.is_none_or(|t| t.kind == Tok::LParen || ["SELECT", "VALUES", "WITH", "TABLE"].iter().any(|w| word(t, w)))
    };
    if rest.first().is_some_and(|t| t.kind == Tok::LParen) && !opens_statement(rest.get(1)) {
        return options(sql, rest).map(|j| JsonExplain { evaluates: j.analyze || execute, ..j });
    }
    // `EXPLAIN [ANALYZE | ANALYSE] [VERBOSE] statement`.
    let mut i = 0;
    let analyze = rest.first().is_some_and(|t| word(t, "ANALYZE") || word(t, "ANALYSE"));
    i += usize::from(analyze);
    let verbose = rest.get(i).is_some_and(|t| word(t, "VERBOSE"));
    i += usize::from(verbose);
    if !statement_at(i) {
        return Err(NotJson::Unreadable);
    }
    let mut list: Vec<&str> = Vec::new();
    if analyze {
        list.push("ANALYZE");
    }
    if verbose {
        list.push("VERBOSE");
    }
    list.push("FORMAT JSON");
    // The words become options; what is around them (comments, a planner hint) stays where it
    // was, before the statement. A word goes with the blanks after it.
    let mut out = format!("{} ({})", &sql[..explain.end], list.join(", "));
    let mut at = explain.end;
    for w in &rest[..i] {
        out.push_str(&sql[at..w.start]);
        at = w.end
            + sql[w.end..].chars().take_while(|c| crate::sql::lexer::is_space(*c)).map(char::len_utf8).sum::<usize>();
    }
    out.push_str(&sql[at..]);
    Ok(JsonExplain { sql: out, analyze, evaluates: analyze || execute, statement: statement(sql, &rest[i]) })
}

/// `EXPLAIN (option [value], …) statement` (`rest`: the tokens after `EXPLAIN`, from the `(`):
/// each `FORMAT` option becomes `FORMAT JSON`, or `FORMAT JSON` is added after the last one.
/// The last of an option counts, as on the server.
fn options(sql: &str, rest: &[Token]) -> Result<JsonExplain, NotJson> {
    // The options, each as its tokens, up to the `)` that closes the list.
    let mut list: Vec<Vec<Token>> = vec![Vec::new()];
    let mut depth = 0usize;
    let mut close = None;
    for (i, t) in rest.iter().enumerate().skip(1) {
        match t.kind {
            Tok::RParen if depth == 0 => {
                close = Some(i);
                break;
            }
            Tok::Comma if depth == 0 => list.push(Vec::new()),
            Tok::Semi => break,
            _ => {
                depth = match t.kind {
                    Tok::LParen => depth + 1,
                    Tok::RParen => depth - 1,
                    _ => depth,
                };
                list.last_mut().expect("one at least").push(*t);
            }
        }
    }
    let Some(close) = close else { return Err(NotJson::Unreadable) };
    if list.iter().any(Vec::is_empty) || !rest.get(close + 1).is_some_and(|t| t.kind != Tok::Semi) {
        return Err(NotJson::Unreadable);
    }
    let mut analyze = false;
    let mut format = None;
    for o in &list {
        let value = o.get(1).map(|t| value(sql, t));
        match name(sql, &o[0]).as_deref() {
            Some("analyze" | "analyse") => {
                analyze = !matches!(value.as_deref(), Some("false" | "off" | "0"));
            }
            Some("format") => format = value,
            _ => {}
        }
    }
    if format.as_deref() == Some("json") {
        return Err(NotJson::AlreadyJson);
    }
    // Each `FORMAT` replaced where it is (comments around it stay), or one added at the end.
    let mut out = String::with_capacity(sql.len() + 16);
    let mut at = 0;
    let formats: Vec<&Vec<Token>> = list.iter().filter(|o| name(sql, &o[0]).as_deref() == Some("format")).collect();
    for o in &formats {
        let (start, end) = (o[0].start, o[o.len() - 1].end);
        out.push_str(&sql[at..start]);
        out.push_str("FORMAT JSON");
        at = end;
    }
    if formats.is_empty() {
        let last = list.last().expect("one at least");
        let end = last[last.len() - 1].end;
        out.push_str(&sql[at..end]);
        out.push_str(", FORMAT JSON");
        at = end;
    }
    out.push_str(&sql[at..]);
    Ok(JsonExplain { sql: out, analyze, evaluates: analyze, statement: statement(sql, &rest[close + 1]) })
}

/// The statement from its first token `first` on, without a trailing `;`.
fn statement(sql: &str, first: &Token) -> String {
    sql[first.start..].trim_end_matches(|c: char| c == ';' || crate::sql::lexer::is_space(c)).to_string()
}

/// An option's name as the server compares it: a word in lower case, a quoted name as it is.
fn name(sql: &str, t: &Token) -> Option<String> {
    match t.kind {
        Tok::Keyword | Tok::Ident => Some(t.text(sql).to_ascii_lowercase()),
        Tok::QuotedIdent => Some(unquote(t.text(sql), '"')),
        _ => None,
    }
}

/// An option's value, in lower case (the server reads a boolean in any case): the text of a
/// quoted name or a string, a word or a number as written.
fn value(sql: &str, t: &Token) -> String {
    let text = t.text(sql);
    let v = match t.kind {
        Tok::QuotedIdent => unquote(text, '"'),
        Tok::Str if text.starts_with('\'') => unquote(text, '\''),
        // `$tag$…$tag$`: the text between the tags.
        Tok::Dollar => {
            let tag = text[1..].find('$').map_or(text.len(), |i| i + 2);
            text.get(tag..text.len().saturating_sub(tag)).unwrap_or_default().to_string()
        }
        _ => text.to_string(),
    };
    v.to_ascii_lowercase()
}

/// The text between the quotes `q`, a doubled quote read as one.
fn unquote(text: &str, q: char) -> String {
    let inner = text.strip_prefix(q).unwrap_or(text);
    let inner = inner.strip_suffix(q).unwrap_or(inner);
    inner.replace(&format!("{q}{q}"), &q.to_string())
}

#[cfg(test)]
mod tests;
