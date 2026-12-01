//! How a name is written in SQL Server SQL, and how a name in SQL Server text is read. Not used
//! yet.
//!
//! Every name the app writes is in brackets (`[x]`, `]` doubled): a bracketed name is a name
//! whatever `QUOTED_IDENTIFIER` says and whatever word it is. A name in text may be bare,
//! `[x]`, or `"x"` (read so under `QUOTED_IDENTIFIER ON`, which the app sets at connect).

/// `name` as SQL Server SQL: always in brackets, with `]` doubled (`a]b` → `[a]]b]`).
pub fn quote_ident(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// `s` as a SQL Server string literal: `N'…'` (Unicode, so no character is lost to a code
/// page), with `'` doubled. A backslash is an ordinary character there.
pub fn quote_literal(s: &str) -> String {
    format!("N'{}'", s.replace('\'', "''"))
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
