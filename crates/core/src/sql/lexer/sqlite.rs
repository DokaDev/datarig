//! SQLite text, read as the library's own tokenizer reads it (`src/tokenize.c` of SQLite 3.46
//! and later), so the statements [`crate::sql::split::split_sqlite`] finds are the ones the
//! library runs: the lexer of [`Dialect::Sqlite`](crate::sql::dialect::Dialect::Sqlite).
//!
//! * whitespace is a space, a tab, `\n`, `\r` and a form feed (a vertical tab is a character
//!   the library cannot read), and a byte order mark (U+FEFF) where a token would start (inside
//!   a name it is a character of the name);
//! * a `--` comment ends at `\n` only; a `/* … */` comment does not nest, and one that is not
//!   closed runs to the end of the text, which the library allows;
//! * `'…'` is a string, `"…"` and `` `…` `` are names, each with its quote doubled inside and no
//!   backslash escape; `[…]` is a name that ends at the first `]`; `X'…'` is a blob;
//! * a parameter is `?`, `?NNN`, or `:`, `@`, `$` or `#` followed by a name, which may go on
//!   with `::` and end with a `(…)` suffix (the library's Tcl form: `$a::b(c;d)` is one token,
//!   `;` and all);
//! * a name goes on through letters, digits, `_`, `$` and any character outside ASCII;
//! * a number is decimal, hex (`0x1F`) or with an exponent, digits may be separated by `_`, and
//!   one followed by name characters (`12abc`) is a token the library cannot read;
//! * an operator is one token as the library reads it (`->>`, `||`, `==`, `<>`, `!=`).
//!
//! The lexer never fails: what the library cannot read ([`unreadable`]: a string, name or blob
//! that is not closed, a character it does not know, a NUL) is still a token, so a highlighter
//! can show it. A text with one is never sent.

use super::{Tok, Token};

/// SQLite's keywords (`sqlite3_keyword_name`, the 147 of SQLite 3.46): sorted, upper case.
pub const KEYWORDS: &[&str] = &[
    "ABORT",
    "ACTION",
    "ADD",
    "AFTER",
    "ALL",
    "ALTER",
    "ALWAYS",
    "ANALYZE",
    "AND",
    "AS",
    "ASC",
    "ATTACH",
    "AUTOINCREMENT",
    "BEFORE",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "CONFLICT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "DATABASE",
    "DEFAULT",
    "DEFERRABLE",
    "DEFERRED",
    "DELETE",
    "DESC",
    "DETACH",
    "DISTINCT",
    "DO",
    "DROP",
    "EACH",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXCLUDE",
    "EXCLUSIVE",
    "EXISTS",
    "EXPLAIN",
    "FAIL",
    "FILTER",
    "FIRST",
    "FOLLOWING",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GENERATED",
    "GLOB",
    "GROUP",
    "GROUPS",
    "HAVING",
    "IF",
    "IGNORE",
    "IMMEDIATE",
    "IN",
    "INDEX",
    "INDEXED",
    "INITIALLY",
    "INNER",
    "INSERT",
    "INSTEAD",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "KEY",
    "LAST",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MATCH",
    "MATERIALIZED",
    "NATURAL",
    "NO",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NULL",
    "NULLS",
    "OF",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OTHERS",
    "OUTER",
    "OVER",
    "PARTITION",
    "PLAN",
    "PRAGMA",
    "PRECEDING",
    "PRIMARY",
    "QUERY",
    "RAISE",
    "RANGE",
    "RECURSIVE",
    "REFERENCES",
    "REGEXP",
    "REINDEX",
    "RELEASE",
    "RENAME",
    "REPLACE",
    "RESTRICT",
    "RETURNING",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SAVEPOINT",
    "SELECT",
    "SET",
    "TABLE",
    "TEMP",
    "TEMPORARY",
    "THEN",
    "TIES",
    "TO",
    "TRANSACTION",
    "TRIGGER",
    "UNBOUNDED",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VACUUM",
    "VALUES",
    "VIEW",
    "VIRTUAL",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHOUT",
];

/// Whether `word` is one of SQLite's [`KEYWORDS`], whatever its ASCII case.
pub fn is_keyword(word: &str) -> bool {
    word.len() <= 17 && KEYWORDS.binary_search(&word.to_ascii_uppercase().as_str()).is_ok()
}

/// A character a name goes on with (`IdChar` of the library): a letter, a digit, `_`, `$` or
/// any character outside ASCII.
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// A character a name starts with: a letter, `_` or any character outside ASCII.
fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

/// The library's blanks: space, tab, `\n`, form feed and `\r` (not a vertical tab).
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r')
}

/// The tokens of SQLite text `src`.
pub fn lex(src: &str) -> Vec<Token> {
    read(src).into_iter().map(|(t, _)| t).collect()
}

/// Where the library stops reading `src` with an error before any statement of it is
/// prepared: the first byte of the first token it cannot read (a string, name or blob that is
/// not closed, a blob that is not whole bytes of hex digits, a parameter without a name, a
/// number followed by name characters, a character it does not know, or a NUL anywhere, in a
/// string, a name or a comment too: the library stops reading at it). `None` when it reads
/// every token (a comment that is not closed is read: it runs to the end).
pub fn unreadable(src: &str) -> Option<usize> {
    lex_readable(src).1
}

/// The tokens of `src` ([`lex`]) and where the library stops reading it ([`unreadable`]), read once.
pub fn lex_readable(src: &str) -> (Vec<Token>, Option<usize>) {
    let read = read(src);
    let token = read.iter().find(|(_, legal)| !legal).map(|(t, _)| t.start);
    let stop = match (token, src.find('\0')) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    (read.into_iter().map(|(t, _)| t).collect(), stop)
}

/// Each token of `src`, and whether the library reads it.
fn read(src: &str) -> Vec<(Token, bool)> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < src.len() {
        let start = pos;
        let (kind, end, legal) = token(src, bytes, pos);
        debug_assert!(end > start && src.is_char_boundary(end));
        out.push((Token { kind, start, end }, legal));
        pos = end;
    }
    out
}

/// The character of `src` at byte `at`, if any.
fn char_at(src: &str, at: usize) -> Option<char> {
    src.get(at..).and_then(|s| s.chars().next())
}

/// The end of the run of characters of `src` from `at` that `f` takes.
fn eat(src: &str, at: usize, f: impl Fn(char) -> bool) -> usize {
    src[at..].char_indices().find(|&(_, c)| !f(c)).map_or(src.len(), |(i, _)| at + i)
}

/// The end of a quoted run opened by the quote at `open` (`q` doubled inside is the quote
/// itself), and whether it is closed.
fn quoted(src: &str, open: usize, q: char) -> (usize, bool) {
    let mut i = open + 1;
    // Searched, not walked: a value may have a million characters.
    while let Some(at) = src[i..].find(q) {
        i += at + 1;
        if !src[i..].starts_with(q) {
            return (i, true);
        }
        i += 1;
    }
    (src.len(), false)
}

/// Whether every byte is a hex digit.
fn all_hex(bytes: &[u8]) -> bool {
    // A block at a time, each without a way out, which the compiler makes fast.
    bytes.chunks(64).all(|c| c.iter().fold(true, |all, b| all & b.is_ascii_hexdigit()))
}

/// The token of `src` at `pos`: its kind, its end and whether the library reads it.
fn token(src: &str, bytes: &[u8], pos: usize) -> (Tok, usize, bool) {
    let Some(c) = char_at(src, pos) else { return (Tok::Op, src.len(), false) };
    let next = bytes.get(pos + 1).copied();
    match c {
        c if is_space(c) => (Tok::Whitespace, eat(src, pos, is_space), true),
        // The library's `CC_BOM`: a blank where a token starts.
        '\u{feff}' => (Tok::Whitespace, pos + c.len_utf8(), true),
        '-' if next == Some(b'-') => (Tok::LineComment, src[pos..].find('\n').map_or(src.len(), |i| pos + i), true),
        '/' if next == Some(b'*') => {
            let end = src.get(pos + 2..).and_then(|s| s.find("*/")).map_or(src.len(), |i| pos + 2 + i + 2);
            (Tok::BlockComment, end, true)
        }
        '\'' => {
            let (end, closed) = quoted(src, pos, '\'');
            (Tok::Str, end, closed)
        }
        '"' | '`' => {
            let (end, closed) = quoted(src, pos, c);
            (Tok::QuotedIdent, end, closed)
        }
        '[' => match src[pos..].find(']') {
            Some(i) => (Tok::QuotedIdent, pos + i + 1, true),
            None => (Tok::QuotedIdent, src.len(), false),
        },
        'x' | 'X' if next == Some(b'\'') => {
            let (end, closed) = quoted(src, pos + 1, '\'');
            // The library reads a blob up to its first quote: hex digits, an even number.
            let first = src[pos + 2..].find('\'').filter(|n| n % 2 == 0 && all_hex(&bytes[pos + 2..pos + 2 + n]));
            match first.filter(|_| closed) {
                Some(digits) => (Tok::Str, pos + 3 + digits, true),
                None => (Tok::Str, end, false),
            }
        }
        '?' => (Tok::Param, eat(src, pos + 1, |c| c.is_ascii_digit()), true),
        ':' | '@' | '$' | '#' => parameter(src, bytes, pos),
        '.' if next.is_some_and(|b| b.is_ascii_digit()) => number(src, bytes, pos),
        '0'..='9' => number(src, bytes, pos),
        c if is_ident_start(c) => {
            let end = eat(src, pos, is_ident_char);
            let kind = if is_keyword(&src[pos..end]) { Tok::Keyword } else { Tok::Ident };
            (kind, end, true)
        }
        ';' => (Tok::Semi, pos + 1, true),
        '.' => (Tok::Dot, pos + 1, true),
        ',' => (Tok::Comma, pos + 1, true),
        '(' => (Tok::LParen, pos + 1, true),
        ')' => (Tok::RParen, pos + 1, true),
        _ => operator(bytes, pos, c),
    }
}

/// An operator at `pos`, whose first character is `c`: as long as the library reads it.
fn operator(bytes: &[u8], pos: usize, c: char) -> (Tok, usize, bool) {
    let next = bytes.get(pos + 1).copied();
    let len = match (c, next) {
        ('-', Some(b'>')) if bytes.get(pos + 2) == Some(&b'>') => 3,
        ('-', Some(b'>')) | ('=', Some(b'=')) | ('<', Some(b'=' | b'>' | b'<')) | ('>', Some(b'=' | b'>')) => 2,
        ('!', Some(b'=')) | ('|', Some(b'|')) => 2,
        ('-' | '+' | '*' | '/' | '%' | '=' | '<' | '>' | '|' | '&' | '~', _) => 1,
        // `!` alone, `^`, `{`, a control character, a NUL, …: the library reads none.
        _ => return (Tok::Op, pos + c.len_utf8(), false),
    };
    (Tok::Op, pos + len, true)
}

/// A named parameter at `pos` (`:a`, `@a`, `$a`, `#a`, with the Tcl `::` and `(…)` forms).
fn parameter(src: &str, bytes: &[u8], pos: usize) -> (Tok, usize, bool) {
    let mut i = pos + 1;
    let mut named = 0;
    while let Some(c) = char_at(src, i) {
        if is_ident_char(c) {
            named += 1;
            i += c.len_utf8();
        } else if c == '(' && named > 0 {
            // Up to the `)`, a blank or the end; without its `)` the library cannot read it.
            let end = eat(src, i + 1, |c| !is_space(c) && c != ')');
            return if bytes.get(end) == Some(&b')') { (Tok::Param, end + 1, true) } else { (Tok::Param, end, false) };
        } else if c == ':' && bytes.get(i + 1) == Some(&b':') {
            i += 2;
        } else {
            break;
        }
    }
    (Tok::Param, i, named > 0)
}

/// A number at `pos` (a digit, or `.` and a digit).
fn number(src: &str, bytes: &[u8], pos: usize) -> (Tok, usize, bool) {
    let digit_or_sep = |b: u8| b.is_ascii_digit() || b == b'_';
    let run = |from: usize, f: &dyn Fn(u8) -> bool| from + bytes[from..].iter().take_while(|b| f(**b)).count();
    let mut i;
    if bytes[pos] == b'0'
        && matches!(bytes.get(pos + 1), Some(b'x' | b'X'))
        && bytes.get(pos + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        i = run(pos + 2, &|b| b.is_ascii_hexdigit() || b == b'_');
    } else {
        i = run(pos, &digit_or_sep);
        if bytes.get(i) == Some(&b'.') {
            i = run(i + 1, &digit_or_sep);
        }
        let exp = matches!(bytes.get(i), Some(b'e' | b'E'))
            && (bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                || (matches!(bytes.get(i + 1), Some(b'+' | b'-')) && bytes.get(i + 2).is_some_and(u8::is_ascii_digit)));
        if exp {
            i = run(i + 2, &digit_or_sep);
        }
    }
    // Name characters right after a number: one token the library cannot read.
    let end = eat(src, i, is_ident_char);
    (Tok::Number, end, end == i)
}

#[cfg(test)]
mod tests;
