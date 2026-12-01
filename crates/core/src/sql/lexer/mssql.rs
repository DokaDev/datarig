//! SQL Server text (T-SQL), read as the server reads a batch, with the options the app sets at
//! connect (`QUOTED_IDENTIFIER ON`): the lexer SQL Server text will be read with. Not used yet.
//!
//! * whitespace is a space, a tab, `\n`, `\r`, a vertical tab and a form feed, and a byte order
//!   mark (U+FEFF) where a token would start (inside a name it is a character of the name);
//! * a `--` comment ends at `\n` or `\r`; a `/* … */` comment nests (`/* a /* b */ c */` is
//!   one), and one that is not closed is text the server cannot read;
//! * `'…'` and `N'…'` are strings with `'` doubled inside and no backslash escape; `"…"` is a
//!   name with `"` doubled inside; `[…]` is a name with `]` doubled inside (`[a]]b]` is `a]b`);
//! * `@x` is a variable of the batch and `@@x` a global one ([`Tok::Variable`]); `#t` and `##t`
//!   are names (temporary tables);
//! * a name starts with a letter, `_`, `#` or any character outside ASCII and goes on through
//!   those, digits, `@` and `$`; `$` followed by a name is one too (`$action`, `$IDENTITY`);
//! * a number is decimal, with a fraction or an exponent; `0x…` is binary (`0x` alone is the
//!   empty one) and `$` followed by a number is money; name characters right after a number
//!   start a name (`12abc` is `12 AS abc` there);
//! * an operator is one token as the server reads it (`<>`, `!=`, `!<`, `!>`, `+=`, `::`, …).
//!
//! The lexer never fails: what the server cannot read ([`unreadable`]: a string, name or
//! comment that is not closed, a character it does not know, a NUL) is still a token, so a
//! highlighter can show it. A text with one is never sent.

use super::{Tok, Token};

/// SQL Server's reserved keywords (the list of "Reserved Keywords (Transact-SQL)" for SQL Server
/// 2022, `WITHIN GROUP` as `WITHIN`): sorted, upper case.
pub const KEYWORDS: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "AUTHORIZATION",
    "BACKUP",
    "BEGIN",
    "BETWEEN",
    "BREAK",
    "BROWSE",
    "BULK",
    "BY",
    "CASCADE",
    "CASE",
    "CHECK",
    "CHECKPOINT",
    "CLOSE",
    "CLUSTERED",
    "COALESCE",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "COMPUTE",
    "CONSTRAINT",
    "CONTAINS",
    "CONTAINSTABLE",
    "CONTINUE",
    "CONVERT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURSOR",
    "DATABASE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DENY",
    "DESC",
    "DISK",
    "DISTINCT",
    "DISTRIBUTED",
    "DOUBLE",
    "DROP",
    "DUMP",
    "ELSE",
    "END",
    "ERRLVL",
    "ESCAPE",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "EXIT",
    "EXTERNAL",
    "FETCH",
    "FILE",
    "FILLFACTOR",
    "FOR",
    "FOREIGN",
    "FREETEXT",
    "FREETEXTTABLE",
    "FROM",
    "FULL",
    "FUNCTION",
    "GOTO",
    "GRANT",
    "GROUP",
    "HAVING",
    "HOLDLOCK",
    "IDENTITY",
    "IDENTITYCOL",
    "IDENTITY_INSERT",
    "IF",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "KILL",
    "LEFT",
    "LIKE",
    "LINENO",
    "LOAD",
    "MERGE",
    "NATIONAL",
    "NOCHECK",
    "NONCLUSTERED",
    "NOT",
    "NULL",
    "NULLIF",
    "OF",
    "OFF",
    "OFFSETS",
    "ON",
    "OPEN",
    "OPENDATASOURCE",
    "OPENQUERY",
    "OPENROWSET",
    "OPENXML",
    "OPTION",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PERCENT",
    "PIVOT",
    "PLAN",
    "PRECISION",
    "PRIMARY",
    "PRINT",
    "PROC",
    "PROCEDURE",
    "PUBLIC",
    "RAISERROR",
    "READ",
    "READTEXT",
    "RECONFIGURE",
    "REFERENCES",
    "REPLICATION",
    "RESTORE",
    "RESTRICT",
    "RETURN",
    "REVERT",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROWCOUNT",
    "ROWGUIDCOL",
    "RULE",
    "SAVE",
    "SCHEMA",
    "SECURITYAUDIT",
    "SELECT",
    "SEMANTICKEYPHRASETABLE",
    "SEMANTICSIMILARITYDETAILSTABLE",
    "SEMANTICSIMILARITYTABLE",
    "SESSION_USER",
    "SET",
    "SETUSER",
    "SHUTDOWN",
    "SOME",
    "STATISTICS",
    "SYSTEM_USER",
    "TABLE",
    "TABLESAMPLE",
    "TEXTSIZE",
    "THEN",
    "TO",
    "TOP",
    "TRAN",
    "TRANSACTION",
    "TRIGGER",
    "TRUNCATE",
    "TRY_CONVERT",
    "TSEQUAL",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "UPDATE",
    "UPDATETEXT",
    "USE",
    "USER",
    "VALUES",
    "VARYING",
    "VIEW",
    "WAITFOR",
    "WHEN",
    "WHERE",
    "WHILE",
    "WITH",
    "WITHIN",
    "WRITETEXT",
];

/// Whether `word` is one of SQL Server's [`KEYWORDS`], whatever its ASCII case.
pub fn is_keyword(word: &str) -> bool {
    word.len() <= 30 && KEYWORDS.binary_search(&word.to_ascii_uppercase().as_str()).is_ok()
}

/// A character a name goes on with: a letter, a digit, `_`, `@`, `#`, `$` or any character
/// outside ASCII.
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '#' | '$') || !c.is_ascii()
}

/// A character a name starts with: a letter, `_` or any character outside ASCII (`#` starts a
/// temporary table's name, read on its own).
fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

/// The server's blanks: space, tab, `\n`, vertical tab, form feed and `\r`.
pub(crate) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// The tokens of SQL Server text `src`.
pub fn lex(src: &str) -> Vec<Token> {
    read(src).into_iter().map(|(t, _)| t).collect()
}

/// Where the server stops reading `src` with an error: the first byte of the first token it
/// cannot read (a string, name or comment that is not closed, a variable or temporary name
/// without its name, a character it does not know), or of a NUL anywhere, in a string, a name
/// or a comment too. `None` when it reads every token.
pub fn unreadable(src: &str) -> Option<usize> {
    let token = read(src).into_iter().find(|(_, legal)| !legal).map(|(t, _)| t.start);
    match (token, src.find('\0')) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Each token of `src`, and whether the server reads it.
pub(crate) fn read(src: &str) -> Vec<(Token, bool)> {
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

/// The end of a quoted run opened at `open` and closed by `q` (`q` doubled inside is the
/// character itself), and whether it is closed.
fn quoted(bytes: &[u8], open: usize, q: u8) -> (usize, bool) {
    let mut i = open + 1;
    while i < bytes.len() {
        if bytes[i] == q {
            if bytes.get(i + 1) == Some(&q) {
                i += 2;
                continue;
            }
            return (i + 1, true);
        }
        i += 1;
    }
    (bytes.len(), false)
}

/// The end of a block comment opened at `open` (`/*`), comments inside it nested, and whether
/// it is closed.
fn block_comment(bytes: &[u8], open: usize) -> (usize, bool) {
    let mut depth = 0usize;
    let mut i = open;
    while i + 1 < bytes.len() {
        match (bytes[i], bytes[i + 1]) {
            (b'/', b'*') => {
                depth += 1;
                i += 2;
            }
            (b'*', b'/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return (i, true);
                }
            }
            _ => i += 1,
        }
    }
    (bytes.len(), false)
}

/// The token of `src` at `pos`: its kind, its end and whether the server reads it.
fn token(src: &str, bytes: &[u8], pos: usize) -> (Tok, usize, bool) {
    let Some(c) = char_at(src, pos) else { return (Tok::Op, src.len(), false) };
    let next = bytes.get(pos + 1).copied();
    match c {
        c if is_space(c) => (Tok::Whitespace, eat(src, pos, is_space), true),
        '\u{feff}' => (Tok::Whitespace, pos + c.len_utf8(), true),
        '-' if next == Some(b'-') => {
            (Tok::LineComment, src[pos..].find(['\n', '\r']).map_or(src.len(), |i| pos + i), true)
        }
        '/' if next == Some(b'*') => {
            let (end, closed) = block_comment(bytes, pos);
            (Tok::BlockComment, end, closed)
        }
        '\'' => {
            let (end, closed) = quoted(bytes, pos, b'\'');
            (Tok::Str, end, closed)
        }
        'N' | 'n' if next == Some(b'\'') => {
            let (end, closed) = quoted(bytes, pos + 1, b'\'');
            (Tok::Str, end, closed)
        }
        '"' => {
            let (end, closed) = quoted(bytes, pos, b'"');
            (Tok::QuotedIdent, end, closed)
        }
        '[' => {
            let (end, closed) = quoted(bytes, pos, b']');
            (Tok::QuotedIdent, end, closed)
        }
        '@' => {
            let from = if next == Some(b'@') { pos + 2 } else { pos + 1 };
            let end = eat(src, from, is_ident_char);
            (Tok::Variable, end, end > from)
        }
        '#' => {
            let from = eat(src, pos, |c| c == '#').min(pos + 2);
            let end = eat(src, from, is_ident_char);
            (Tok::Ident, end, end > from)
        }
        '$' if next.is_some_and(|b| b.is_ascii_digit() || b == b'.') => number(src, bytes, pos + 1),
        '$' => {
            let end = eat(src, pos + 1, is_ident_char);
            (Tok::Ident, end, end > pos + 1 && char_at(src, pos + 1).is_some_and(is_ident_start))
        }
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

/// An operator at `pos`, whose first character is `c`: as long as the server reads it.
fn operator(bytes: &[u8], pos: usize, c: char) -> (Tok, usize, bool) {
    let next = bytes.get(pos + 1).copied();
    let len = match (c, next) {
        ('<', Some(b'=' | b'>')) | ('>' | '!', Some(b'=')) | ('!', Some(b'<' | b'>')) | (':', Some(b':')) => 2,
        ('+' | '-' | '*' | '/' | '%' | '&' | '|' | '^', Some(b'=')) => 2,
        ('+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '~' | '=' | '<' | '>' | ':' | '{' | '}', _) => 1,
        // `!` alone, `?`, a backtick, a backslash, a control character, a NUL, …: the server
        // reads none.
        _ => return (Tok::Op, pos + c.len_utf8(), false),
    };
    (Tok::Op, pos + len, true)
}

/// A number at `pos` (a digit, or `.` and a digit); money's `$` is before `pos`.
fn number(src: &str, bytes: &[u8], pos: usize) -> (Tok, usize, bool) {
    let start = if pos > 0 && bytes[pos - 1] == b'$' { pos - 1 } else { pos };
    let digits = |from: usize| from + bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut i;
    if start == pos && bytes[pos] == b'0' && matches!(bytes.get(pos + 1), Some(b'x' | b'X')) {
        i = pos + 2 + bytes[pos + 2..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
    } else {
        i = digits(pos);
        if bytes.get(i) == Some(&b'.') {
            i = digits(i + 1);
        }
        let exp = matches!(bytes.get(i), Some(b'e' | b'E'))
            && (bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                || (matches!(bytes.get(i + 1), Some(b'+' | b'-')) && bytes.get(i + 2).is_some_and(u8::is_ascii_digit)));
        if exp && start == pos {
            i = digits(i + 2);
        }
    }
    debug_assert!(src.is_char_boundary(i));
    (Tok::Number, i, true)
}

#[cfg(test)]
mod tests;
