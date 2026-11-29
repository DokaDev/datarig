//! How a name is written in SQLite SQL, and how a name in SQLite text is read. Not reachable
//! from a [`Dialect`](crate::sql::dialect::Dialect) yet.
//!
//! Every name the app writes is quoted (`"x"`, `"` doubled): SQLite reads a bare word that is
//! a keyword as the keyword in some places and as a name in others, and a quoted one is always
//! the name. A name in text may be written in any of SQLite's forms: bare, `"x"`, `` `x` ``,
//! `[x]`, and `'x'`, a string SQLite takes as a name where only a name may stand.

/// `name` as SQLite SQL: always in double quotes, with `"` doubled (`a"b` → `"a""b"`).
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `s` as a SQLite string literal: in single quotes, with `'` doubled. A backslash is an
/// ordinary character there.
pub fn quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The name a token of SQLite text writes, in any of its forms (see the module docs); `None`
/// when the token is not one whole name.
pub fn unquote(token: &str) -> Option<String> {
    let mut chars = token.chars();
    let first = chars.next()?;
    match first {
        '"' | '`' | '\'' => {
            let inner = token.strip_prefix(first)?.strip_suffix(first)?;
            let doubled = format!("{first}{first}");
            // Every quote inside is doubled: none left alone.
            if inner.replace(&doubled, "").contains(first) {
                return None;
            }
            Some(inner.replace(&doubled, &first.to_string()))
        }
        '[' => {
            let inner = token.strip_prefix('[')?.strip_suffix(']')?;
            (!inner.contains(']')).then(|| inner.to_string())
        }
        c if c.is_ascii_alphabetic() || c == '_' || !c.is_ascii() => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()).then(|| token.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
