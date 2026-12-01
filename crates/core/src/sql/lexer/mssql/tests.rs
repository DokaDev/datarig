use super::*;

fn kinds(src: &str) -> Vec<(Tok, &str)> {
    lex(src).into_iter().filter(|t| !t.is_trivia()).map(|t| (t.kind, t.text(src))).collect()
}

#[test]
fn tokens_cover_the_text_without_gaps() {
    for src in CASES.iter().chain(UNREADABLE.iter().map(|(s, _)| s)) {
        let toks = lex(src);
        let mut at = 0;
        for t in &toks {
            assert_eq!(t.start, at, "{src:?}");
            assert!(t.end > t.start, "{src:?}");
            at = t.end;
        }
        assert_eq!(at, src.len(), "{src:?}");
    }
}

#[test]
fn words_names_and_strings() {
    assert_eq!(
        kinds("select \"a\"\"b\", [c]]d;e], 'it''s', N'x;y', n'z', x FROM t"),
        vec![
            (Tok::Keyword, "select"),
            (Tok::QuotedIdent, "\"a\"\"b\""),
            (Tok::Comma, ","),
            (Tok::QuotedIdent, "[c]]d;e]"),
            (Tok::Comma, ","),
            (Tok::Str, "'it''s'"),
            (Tok::Comma, ","),
            (Tok::Str, "N'x;y'"),
            (Tok::Comma, ","),
            (Tok::Str, "n'z'"),
            (Tok::Comma, ","),
            (Tok::Ident, "x"),
            (Tok::Keyword, "FROM"),
            (Tok::Ident, "t"),
        ]
    );
    // `N` before a blank is a name, and a name ending in `n` takes no string.
    assert_eq!(kinds("N 'a'"), vec![(Tok::Ident, "N"), (Tok::Str, "'a'")]);
    assert_eq!(kinds("an'a'"), vec![(Tok::Ident, "an"), (Tok::Str, "'a'")]);
}

#[test]
fn a_backslash_escapes_nothing_in_a_string() {
    assert_eq!(kinds("SELECT 'a\\'"), vec![(Tok::Keyword, "SELECT"), (Tok::Str, "'a\\'")]);
    assert_eq!(kinds("SELECT 'a\\\nb'"), vec![(Tok::Keyword, "SELECT"), (Tok::Str, "'a\\\nb'")]);
}

#[test]
fn a_bracket_name_doubles_its_closing_bracket() {
    assert_eq!(kinds("[a]]b]"), vec![(Tok::QuotedIdent, "[a]]b]")]);
    assert_eq!(kinds("[a]]]"), vec![(Tok::QuotedIdent, "[a]]]")]);
    assert_eq!(kinds("[a]] b"), vec![(Tok::QuotedIdent, "[a]] b")]);
    assert_eq!(kinds("[a[b]"), vec![(Tok::QuotedIdent, "[a[b]")]);
    assert_eq!(kinds("[db].[dbo].[t]").len(), 5);
}

#[test]
fn variables_and_temporary_names() {
    assert_eq!(
        kinds("@x, @@ROWCOUNT, @a#b$c@, #t, ##g, #t#u"),
        vec![
            (Tok::Variable, "@x"),
            (Tok::Comma, ","),
            (Tok::Variable, "@@ROWCOUNT"),
            (Tok::Comma, ","),
            (Tok::Variable, "@a#b$c@"),
            (Tok::Comma, ","),
            (Tok::Ident, "#t"),
            (Tok::Comma, ","),
            (Tok::Ident, "##g"),
            (Tok::Comma, ","),
            (Tok::Ident, "#t#u"),
        ]
    );
    assert_eq!(
        kinds("$action, $IDENTITY"),
        vec![(Tok::Ident, "$action"), (Tok::Comma, ","), (Tok::Ident, "$IDENTITY")]
    );
}

#[test]
fn numbers_binary_and_money() {
    assert_eq!(
        kinds("1 1.5 .5 5. 1e5 1.5E-3 0x1F 0x $1.50 $2 $.5"),
        vec![
            (Tok::Number, "1"),
            (Tok::Number, "1.5"),
            (Tok::Number, ".5"),
            (Tok::Number, "5."),
            (Tok::Number, "1e5"),
            (Tok::Number, "1.5E-3"),
            (Tok::Number, "0x1F"),
            (Tok::Number, "0x"),
            (Tok::Number, "$1.50"),
            (Tok::Number, "$2"),
            (Tok::Number, "$.5"),
        ]
    );
    // A name right after a number is its alias there: two tokens.
    assert_eq!(kinds("12abc"), vec![(Tok::Number, "12"), (Tok::Ident, "abc")]);
    assert_eq!(kinds("0xfg"), vec![(Tok::Number, "0xf"), (Tok::Ident, "g")]);
    assert_eq!(kinds("t.a"), vec![(Tok::Ident, "t"), (Tok::Dot, "."), (Tok::Ident, "a")]);
}

#[test]
fn operators_are_whole() {
    let ops: Vec<&str> = kinds("a <> b != c !< d !> e <= f >= g += h -= i *= j /= k %= l &= m |= n ^= o = p ~ q :: r")
        .into_iter()
        .filter(|(k, _)| *k == Tok::Op)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(
        ops,
        vec!["<>", "!=", "!<", "!>", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "=", "~", "::"]
    );
}

#[test]
fn identifiers_take_any_non_ascii_character() {
    assert_eq!(
        kinds("abc$d@e#f \u{00e9}t\u{00e9}"),
        vec![(Tok::Ident, "abc$d@e#f"), (Tok::Ident, "\u{00e9}t\u{00e9}")]
    );
}

#[test]
fn comments_nest() {
    assert_eq!(
        kinds("SELECT 1 /* a /* b; */ c; */ ; SELECT 2"),
        vec![
            (Tok::Keyword, "SELECT"),
            (Tok::Number, "1"),
            (Tok::Semi, ";"),
            (Tok::Keyword, "SELECT"),
            (Tok::Number, "2"),
        ]
    );
    // `/*/` opens a comment and does not close it.
    assert_eq!(kinds("/*/ a */ b"), vec![(Tok::Ident, "b")]);
    // `*/` inside a string inside a comment still closes it: the server reads no strings there.
    assert_eq!(kinds("/* ' */ b"), vec![(Tok::Ident, "b")]);
}

#[test]
fn a_line_comment_ends_at_a_line_feed_or_a_carriage_return() {
    assert_eq!(
        kinds("SELECT 1 -- c\rSELECT 2"),
        vec![(Tok::Keyword, "SELECT"), (Tok::Number, "1"), (Tok::Keyword, "SELECT"), (Tok::Number, "2"),]
    );
    // `--` inside a block comment is the comment's.
    assert_eq!(kinds("/* -- */ b"), vec![(Tok::Ident, "b")]);
}

#[test]
fn whitespace_is_what_the_server_skips() {
    assert_eq!(lex(" \t\n\x0b\x0c\r").iter().map(|t| t.kind).collect::<Vec<_>>(), vec![Tok::Whitespace]);
}

#[test]
fn keywords_are_sql_servers() {
    assert_eq!(KEYWORDS.len(), 185);
    assert!(KEYWORDS.windows(2).all(|w| w[0] < w[1]), "sorted");
    assert!(KEYWORDS.iter().all(|k| k.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')));
    for w in ["select", "MERGE", "Exec", "tran", "OPENQUERY", "TRY_CONVERT", "waitfor"] {
        assert!(is_keyword(w), "{w}");
    }
    for w in ["GO", "OUTPUT", "LIMIT", "PRAGMA", "TRY_CAST", "x"] {
        assert!(!is_keyword(w), "{w}");
    }
}

/// Texts the server cannot read, with the first byte of what it stops at.
const UNREADABLE: &[(&str, usize)] = &[
    ("SELECT 'open", 7),
    ("SELECT N'open", 7),
    ("SELECT \"open", 7),
    ("SELECT [open", 7),
    ("SELECT [a]]", 7),
    ("SELECT 1 /* open", 9),
    ("SELECT 1 /* a /* b */", 9),
    ("SELECT @", 7),
    ("SELECT @@", 7),
    ("SELECT @ x", 7),
    ("SELECT # x", 7),
    ("SELECT $", 7),
    ("SELECT $-2", 7),
    ("SELECT 1 ! 2", 9),
    ("SELECT ?", 7),
    ("SELECT `a`", 7),
    ("SELECT 1 \\ 2", 9),
    ("SELECT \0 1", 7),
];

#[test]
fn what_the_server_cannot_read_is_found() {
    for (src, at) in UNREADABLE {
        assert_eq!(unreadable(src), Some(*at), "{src:?}");
    }
    for src in CASES {
        assert_eq!(unreadable(src), None, "{src:?}");
    }
}

/// Texts the server reads whole.
const CASES: &[&str] = &[
    "SELECT 1",
    "SELECT 'a;b', N'c;d', \"e;f\", [g;h], [i]]j], 0x00ff, $1.50",
    "SELECT 'it''s' -- ; c\n, 2",
    "SELECT 1 /* ; /* ; */ ; */ + 2",
    "DECLARE @x int = 1; SELECT @x, @@ROWCOUNT",
    "SELECT * INTO #t FROM ##g",
    "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE OUTPUT $action;",
    "SELECT geography::Point(1, 2, 4326)",
    "SELECT {fn NOW()}",
    "SELECT TOP (10) a FROM t WITH (NOLOCK) ORDER BY a OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
    "SELECT abc$def, \u{00e9}t\u{00e9} FROM t",
    "\u{feff}SELECT 1",
];

#[test]
fn a_byte_order_mark_is_a_blank_where_a_token_starts() {
    assert_eq!(lex("\u{feff}")[0].kind, Tok::Whitespace);
    assert_eq!(kinds("\u{feff}SELECT \u{feff}1"), vec![(Tok::Keyword, "SELECT"), (Tok::Number, "1")]);
    // Inside a name it is a character of the name, as any character outside ASCII.
    assert_eq!(kinds("SELECT x\u{feff}"), vec![(Tok::Keyword, "SELECT"), (Tok::Ident, "x\u{feff}")]);
}

#[test]
fn a_nul_anywhere_is_unreadable() {
    for (src, at) in [
        ("SELECT 'a\0b'", 9),
        ("SELECT N'a\0b'", 10),
        ("SELECT \"a\0b\"", 9),
        ("SELECT [a\0b]", 9),
        ("SELECT 1 -- a\0b", 13),
        ("SELECT 1 /* a\0b */", 13),
        ("SELECT 1 /* a\0b", 9),
    ] {
        assert_eq!(unreadable(src), Some(at), "{src:?}");
    }
}
