//! How a name is written in SQL Server SQL, and how a name in SQL Server text is read. Not used
//! yet.
//!
//! Every name the app writes is in brackets (`[x]`, `]` doubled): a bracketed name is a name
//! whatever `QUOTED_IDENTIFIER` says and whatever word it is. A name in text may be bare,
//! `[x]`, or `"x"` (read so under `QUOTED_IDENTIFIER ON`, which the app sets at connect).

use std::borrow::Cow;

/// `name` as SQL Server SQL: always in brackets, with `]` doubled (`a]b` → `[a]]b]`).
pub fn quote_ident(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// `s` as a SQL Server string literal: `N'…'` (Unicode, so no character is lost to a code
/// page), with `'` doubled. A backslash is an ordinary character there, but before a line end
/// ([`keep_line_ends`]).
pub fn quote_literal(s: &str) -> String {
    format!("N'{}'", keep_line_ends(&s.replace('\'', "''")))
}

/// The inside of a string literal, so that the server reads each backslash before a line end as
/// it is. It takes `\` and a line feed, or `\` and a carriage return with a line feed, for a line that
/// goes on, and drops both, however long the text. Of `\` and a carriage return alone it drops the
/// backslash too, but only while the text has up to 4,000 UTF-16 units. So `\` and a line feed, which are
/// always dropped, go between the backslash and its line end: the two never meet, and nothing depends on
/// the length. Measured; no other line break is read so, and nothing of it in a name in brackets.
pub fn keep_line_ends(s: &str) -> Cow<'_, str> {
    if !s.contains("\\\n") && !s.contains("\\\r") {
        return s.into();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for (i, c) in s.char_indices() {
        out.push(c);
        if c == '\\' && s[i + 1..].starts_with(['\n', '\r']) {
            out.push_str("\\\n");
        }
    }
    out.into()
}

/// The inside of a string literal, its quotes single already, as the server reads it: the other way round of
/// [`keep_line_ends`], for text of others too.
pub fn read_line_ends(s: &str) -> Cow<'_, str> {
    if !s.contains("\\\n") && !s.contains("\\\r") {
        return s.into();
    }
    let read = |drops_at_cr: bool| {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(at) = rest.find('\\') {
            let (before, after) = (&rest[..at], &rest[at + 1..]);
            out.push_str(before);
            let line_end = ["\r\n", "\n"].into_iter().find(|end| after.starts_with(end));
            if line_end.is_none() && !(drops_at_cr && after.starts_with('\r')) {
                out.push('\\');
            }
            rest = &after[line_end.map_or(0, str::len)..];
        }
        out + rest
    };
    let short = read(true);
    if short.encode_utf16().count() <= 4_000 { short.into() } else { read(false).into() }
}

/// The name a token of SQL Server text writes, in any of its forms (see the module docs);
/// `None` when the token is not one whole name (a variable, `@x`, is none).
pub fn unquote(token: &str) -> Option<String> {
    let mut chars = token.chars();
    let first = chars.next()?;
    let (open, close) = match first {
        '[' => ('[', ']'),
        '"' => ('"', '"'),
        c if c.is_ascii_alphabetic() || c == '_' || c == '#' || !c.is_ascii() => {
            let rest_ok =
                chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '#' | '$') || !c.is_ascii());
            let named = !token.trim_start_matches('#').is_empty();
            return (rest_ok && named).then(|| token.to_string());
        }
        _ => return None,
    };
    let inner = token.strip_prefix(open)?.strip_suffix(close)?;
    let doubled = format!("{close}{close}");
    // Every closing character inside is doubled: none left alone.
    if inner.replace(&doubled, "").contains(close) {
        return None;
    }
    Some(inner.replace(&doubled, &close.to_string()))
}

#[cfg(test)]
mod tests;
