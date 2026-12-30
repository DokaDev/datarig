use super::*;
use crate::sql::split::split_sqlite;

fn kinds(src: &str) -> Vec<(Tok, &str)> {
    lex(src).into_iter().filter(|t| !t.is_trivia()).map(|t| (t.kind, t.text(src))).collect()
}

fn bodies(src: &str) -> Vec<&str> {
    split_sqlite(src).iter().map(|s| s.body(src)).collect()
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
        kinds("select \"a\"\"b\", `c``d`, [e;f], 'it''s', x FROM t"),
        vec![
            (Tok::Keyword, "select"),
            (Tok::QuotedIdent, "\"a\"\"b\""),
            (Tok::Comma, ","),
            (Tok::QuotedIdent, "`c``d`"),
            (Tok::Comma, ","),
            (Tok::QuotedIdent, "[e;f]"),
            (Tok::Comma, ","),
            (Tok::Str, "'it''s'"),
            (Tok::Comma, ","),
            (Tok::Ident, "x"),
            (Tok::Keyword, "FROM"),
            (Tok::Ident, "t"),
        ]
    );
}

#[test]
fn a_backslash_escapes_nothing() {
    assert_eq!(kinds("SELECT 'a\\'"), vec![(Tok::Keyword, "SELECT"), (Tok::Str, "'a\\'")]);
    assert_eq!(bodies("SELECT 'a\\'; SELECT 2"), vec!["SELECT 'a\\'", "SELECT 2"]);
}

#[test]
fn a_bracket_name_ends_at_the_first_bracket() {
    assert_eq!(kinds("[a]]b]"), vec![(Tok::QuotedIdent, "[a]"), (Tok::Op, "]"), (Tok::Ident, "b"), (Tok::Op, "]")]);
}

#[test]
fn blobs_are_strings() {
    assert_eq!(kinds("X'00ff' x'AB'"), vec![(Tok::Str, "X'00ff'"), (Tok::Str, "x'AB'")]);
    assert_eq!(kinds("x 'a'"), vec![(Tok::Ident, "x"), (Tok::Str, "'a'")]);
    assert_eq!(kinds("xy'a'"), vec![(Tok::Ident, "xy"), (Tok::Str, "'a'")]);
}

#[test]
fn parameters() {
    assert_eq!(
        kinds("?, ?1, ?42, :a, @b, $c, #d, $e::f(g;h), :1"),
        vec![
            (Tok::Param, "?"),
            (Tok::Comma, ","),
            (Tok::Param, "?1"),
            (Tok::Comma, ","),
            (Tok::Param, "?42"),
            (Tok::Comma, ","),
            (Tok::Param, ":a"),
            (Tok::Comma, ","),
            (Tok::Param, "@b"),
            (Tok::Comma, ","),
            (Tok::Param, "$c"),
            (Tok::Comma, ","),
            (Tok::Param, "#d"),
            (Tok::Comma, ","),
            (Tok::Param, "$e::f(g;h)"),
            (Tok::Comma, ","),
            (Tok::Param, ":1"),
        ]
    );
    // A `;` inside a parameter's parenthesised suffix ends nothing.
    assert_eq!(bodies("SELECT $a(x;y); SELECT 2"), vec!["SELECT $a(x;y)", "SELECT 2"]);
}

#[test]
fn numbers() {
    assert_eq!(
        kinds("0x1F 1e5 .5 5. 1.5e-3 1_000 12abc 0xg"),
        vec![
            (Tok::Number, "0x1F"),
            (Tok::Number, "1e5"),
            (Tok::Number, ".5"),
            (Tok::Number, "5."),
            (Tok::Number, "1.5e-3"),
            (Tok::Number, "1_000"),
            (Tok::Number, "12abc"),
            (Tok::Number, "0xg"),
        ]
    );
    assert_eq!(kinds("t.a"), vec![(Tok::Ident, "t"), (Tok::Dot, "."), (Tok::Ident, "a")]);
}

#[test]
fn operators_are_whole() {
    let ops: Vec<&str> = kinds("a->>b -> c || d == e <> f != g <= h >= i << j >> k = l ~ m")
        .into_iter()
        .filter(|(k, _)| *k == Tok::Op)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(ops, vec!["->>", "->", "||", "==", "<>", "!=", "<=", ">=", "<<", ">>", "=", "~"]);
}

#[test]
fn identifiers_take_dollars_and_any_non_ascii_character() {
    assert_eq!(kinds("abc$def \u{00e9}t\u{00e9}"), vec![(Tok::Ident, "abc$def"), (Tok::Ident, "\u{00e9}t\u{00e9}")]);
}

#[test]
fn comments_do_not_nest_and_an_open_one_runs_to_the_end() {
    let src = "SELECT 1 /* /* */ ; SELECT 2 */ ; SELECT 3";
    assert_eq!(bodies(src), vec!["SELECT 1", "SELECT 2 */", "SELECT 3"]);
    let open = "SELECT 1 /* open; SELECT 2";
    assert_eq!(lex(open).last().map(|t| t.kind), Some(Tok::BlockComment));
    assert_eq!(bodies(open), vec!["SELECT 1"]);
    assert_eq!(unreadable(open), None);
    // `/*/` opens a comment and does not close it.
    assert_eq!(kinds("/*/ a */ b"), vec![(Tok::Ident, "b")]);
}

#[test]
fn a_line_comment_ends_at_a_line_feed_only() {
    assert_eq!(bodies("SELECT 1 -- c\r; SELECT 2\n; SELECT 3"), vec!["SELECT 1", "SELECT 3"]);
}

#[test]
fn whitespace_is_what_the_library_skips() {
    assert_eq!(lex(" \t\n\x0c\r").iter().map(|t| t.kind).collect::<Vec<_>>(), vec![Tok::Whitespace]);
    // A vertical tab is no blank there.
    assert_eq!(unreadable("SELECT\x0b1"), Some(6));
}

#[test]
fn keywords_are_sqlites() {
    assert_eq!(KEYWORDS.len(), 147);
    assert!(KEYWORDS.windows(2).all(|w| w[0] < w[1]), "sorted");
    assert!(KEYWORDS.iter().all(|k| k.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')));
    for w in ["select", "PRAGMA", "Vacuum", "without", "RETURNING", "ATTACH"] {
        assert!(is_keyword(w), "{w}");
    }
    for w in ["ILIKE", "LATERAL", "SHOW", "TRUNCATE", "x"] {
        assert!(!is_keyword(w), "{w}");
    }
}

#[test]
fn a_trigger_is_one_statement() {
    let src = "CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO u VALUES (1); UPDATE u SET a = 2; END; SELECT 1";
    assert_eq!(
        bodies(src),
        vec!["CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO u VALUES (1); UPDATE u SET a = 2; END", "SELECT 1"]
    );
    for (src, last) in [
        ("create temp trigger tr before delete on t begin select 1; end;select 2", "select 2"),
        ("CREATE TEMPORARY TRIGGER tr BEFORE DELETE ON t BEGIN SELECT 1; END ; SELECT 2", "SELECT 2"),
        ("EXPLAIN CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END; SELECT 2", "SELECT 2"),
        ("EXPLAIN QUERY PLAN CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END; SELECT 2", "SELECT 2"),
        ("/* c */ CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; -- x\n END; SELECT 2", "SELECT 2"),
    ] {
        let got = bodies(src);
        assert_eq!(got.len(), 2, "{src:?}");
        assert_eq!(got[1], last, "{src:?}");
    }
}

#[test]
fn an_end_inside_a_trigger_statement_does_not_close_it() {
    let src = "CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT CASE WHEN 1 THEN 2 END; UPDATE u SET a = CASE a WHEN 1 THEN 2 END; END; SELECT 3";
    assert_eq!(bodies(src).len(), 2);
    assert_eq!(bodies(src)[1], "SELECT 3");
}

#[test]
fn a_quoted_trigger_word_starts_no_trigger() {
    assert_eq!(bodies("CREATE \"TRIGGER\" x; SELECT 1; END; SELECT 2").len(), 4);
    assert_eq!(bodies("CREATE TABLE trigger (a); SELECT 1").len(), 2);
    assert_eq!(bodies("SELECT 1 FROM t WHERE x = 'CREATE TRIGGER'; SELECT 2; END; SELECT 3").len(), 4);
}

#[test]
fn the_review_cases_of_the_first_attempt() {
    // A bracket name, a backtick name and a non-nesting comment with a `;` in it.
    assert_eq!(bodies("SELECT [a;b] FROM t; SELECT 2"), vec!["SELECT [a;b] FROM t", "SELECT 2"]);
    assert_eq!(bodies("SELECT `a;b` FROM t; SELECT 2"), vec!["SELECT `a;b` FROM t", "SELECT 2"]);
    assert_eq!(bodies("SELECT 1 /* /* */; SELECT 2"), vec!["SELECT 1", "SELECT 2"]);
}

#[test]
fn blank_and_comment_pieces_are_no_statements() {
    assert!(bodies("").is_empty());
    assert!(bodies(" ;; -- x\n ; /* y */").is_empty());
    assert_eq!(bodies(";;SELECT 1;;"), vec!["SELECT 1"]);
    // `/*!` is a plain comment in SQLite.
    assert!(bodies("/*! SELECT 1 */;").is_empty());
}

#[test]
fn ends_include_the_semicolon() {
    let src = "SELECT 1 ; SELECT 2";
    let s = split_sqlite(src);
    assert_eq!((s[0].start, s[0].body_end, s[0].end), (0, 8, 10));
    assert_eq!((s[1].start, s[1].body_end, s[1].end), (11, 19, 19));
}

/// Texts the library cannot read, with the first byte of what it stops at.
const UNREADABLE: &[(&str, usize)] = &[
    ("SELECT 'open", 7),
    ("SELECT \"open", 7),
    ("SELECT `open", 7),
    ("SELECT [open", 7),
    ("SELECT X'0'", 7),
    ("SELECT X'zz'", 7),
    ("SELECT X'00", 7),
    ("SELECT $", 7),
    ("SELECT :", 7),
    ("SELECT @ x", 7),
    ("SELECT $a(b c)", 7),
    ("SELECT 1 ! 2", 9),
    ("SELECT a ^ b", 9),
    ("SELECT 12abc", 7),
    ("SELECT \0 1", 7),
    ("SELECT {1}", 7),
];

#[test]
fn what_the_library_cannot_read_is_found() {
    for (src, at) in UNREADABLE {
        assert_eq!(unreadable(src), Some(*at), "{src:?}");
    }
    for src in CASES {
        assert_eq!(unreadable(src), None, "{src:?}");
    }
}

/// Statements that are each one statement, read as such.
const CASES: &[&str] = &[
    "SELECT 1",
    "SELECT 'a;b', \"c;d\", `e;f`, [g;h], X'00ff'",
    "SELECT 'it''s' -- ; c\n, 2",
    "SELECT ?1, :a, @b, $c, $d::e(f;g)",
    "SELECT 1 /* ; */ + 2",
    "SELECT a->>'$.b' FROM t WHERE a != b",
    "CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO u VALUES (1); END",
    "CREATE TEMP TRIGGER tr AFTER INSERT ON t WHEN new.a > 0 BEGIN SELECT RAISE(ABORT, 'x;y'); DELETE FROM u; END",
    "PRAGMA table_info(\"t\")",
    "WITH RECURSIVE c(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM c WHERE n < 5) SELECT n FROM c",
    "SELECT 0x1F, .5, 1e-3, 1_000",
    "SELECT abc$def, \u{00e9}t\u{00e9} FROM t",
];

#[test]
fn every_two_cases_split_into_the_two() {
    for a in CASES {
        for b in CASES {
            for sep in [";", ";\n", " ; -- c\n", ";/* c */"] {
                let src = format!("{a}{sep}{b}");
                assert_eq!(bodies(&src), vec![*a, *b], "{src:?}");
            }
        }
    }
}

#[test]
fn a_byte_order_mark_is_a_blank_where_a_token_starts() {
    let src = "\u{feff}CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END; SELECT 3";
    assert_eq!(bodies(src), vec!["CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END", "SELECT 3"]);
    assert_eq!(kinds("SELECT \u{feff}1"), vec![(Tok::Keyword, "SELECT"), (Tok::Number, "1")]);
    assert_eq!(lex("\u{feff}")[0].kind, Tok::Whitespace);
    // Inside a name it is a character of the name, as any character outside ASCII.
    assert_eq!(kinds("SELECT x\u{feff}"), vec![(Tok::Keyword, "SELECT"), (Tok::Ident, "x\u{feff}")]);
    assert_eq!(unreadable(src), None);
}

#[test]
fn a_nul_anywhere_is_unreadable() {
    for (src, at) in [
        ("SELECT 'a\0b'", 9),
        ("SELECT \"a\0b\"", 9),
        ("SELECT `a\0b`", 9),
        ("SELECT [a\0b]", 9),
        ("SELECT 1 -- a\0b", 13),
        ("SELECT 1 /* a\0b */", 13),
        ("SELECT 1 /* a\0b", 13),
        ("SELECT X'0\0'", 7),
    ] {
        assert_eq!(unreadable(src), Some(at), "{src:?}");
    }
}

/// Quoted runs and blobs are searched for their ends; a walk over every byte says the same.
#[test]
fn a_quoted_run_ends_where_a_walk_ends_it() {
    fn walk(bytes: &[u8], open: usize, q: u8) -> (usize, bool) {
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
    let parts = ["'", "''", "A0", "f", "x", "X'", "\"", "`", "é", " ", "\0", "9999999999999999999999999999999999"];
    let mut n = 11usize;
    let mut pick = || {
        n = n.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
        parts[(n >> 8) % parts.len()]
    };
    for _ in 0..50_000 {
        let text: String = (0..7).map(|_| pick()).collect();
        for q in ['\'', '"', '`'] {
            let src = format!("{q}{text}");
            assert_eq!(quoted(&src, 0, q), walk(src.as_bytes(), 0, q as u8), "{src:?}");
        }
        let src = format!("X'{text}");
        let (end, closed) = walk(src.as_bytes(), 1, b'\'');
        let digits = src[2..].bytes().take_while(u8::is_ascii_hexdigit).count();
        let whole = closed && src.as_bytes().get(2 + digits) == Some(&b'\'') && digits % 2 == 0;
        let want = (Tok::Str, if whole { 3 + digits } else { end }, whole);
        assert_eq!(token(&src, src.as_bytes(), 0), want, "{src:?}");
        assert_eq!(lex_readable(&src), (lex(&src), unreadable(&src)));
    }
}
