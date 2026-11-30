//! Every token and every statement of the text tools, recorded: each text of the split table,
//! of the quoting table, of the MySQL-family classifier corpus and of a list of texts written
//! for other engines' syntax ([`OTHER_SYNTAX`]), lexed and split in PostgreSQL, in MySQL (the
//! default mode and each mode that reads text otherwise), in MariaDB and, after them, in SQLite,
//! and each text quoted in each of them. The texts of other engines' syntax are written out in full, every text as a
//! digest of the same dump. A change of any token, cut or quoted text is a change of
//! `golden/tokens.txt`; `DATARIG_BLESS=1` writes the file anew.

use datarig_core::sql::dialect::{Dialect, DollarQuotes, MySqlMode};
use datarig_core::sql::lexer::lex_in;
use datarig_core::sql::split::split_in;

include!("../../../src/sql/risk/mysql/corpus.rs");

/// Texts in the syntax of engines other than these three (SQLite's names in brackets and
/// backticks, its blobs and parameters, trigger bodies, comments that do not nest), so that
/// how these dialects read them stays as it is.
const OTHER_SYNTAX: &[&str] = &[
    "SELECT [a;b] FROM t; SELECT 2",
    "SELECT `a;b` FROM t; SELECT 2",
    "SELECT \"a;b\" FROM t; SELECT 2",
    "SELECT X'00ff', x'AB' ; SELECT 'it''s'",
    "SELECT ?, ?1, ?42, :a, @a, $a, $a::b(c), :1",
    "SELECT 1 /* /* */ ; SELECT 2 */ ; SELECT 3",
    "SELECT 1 /* open to the end; SELECT 2",
    "SELECT 'a\\'; SELECT 2; -- '",
    "SELECT 1 -- a comment\r; SELECT 2\n; SELECT 3",
    "CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO u VALUES (1); UPDATE u SET a = 2; END; SELECT 1",
    "CREATE TEMP TRIGGER IF NOT EXISTS tr BEFORE DELETE ON t FOR EACH ROW WHEN old.a > 0 BEGIN SELECT RAISE(ABORT, 'no'); END;",
    "EXPLAIN CREATE TRIGGER tr AFTER INSERT ON t BEGIN SELECT CASE WHEN 1 THEN 2 END; END; SELECT 1",
    "SELECT 0x1F, 1e5, .5, 5., 1_000, 12abc",
    "SELECT a->>'$.b', a -> 'c', a || b, a == b, a <> b, a != b, ~a, a << 2",
    "PRAGMA table_info(\"t\"); PRAGMA main.user_version = 3; PRAGMA foreign_keys(1)",
    "SELECT [unclosed; SELECT 2",
    "SELECT \"unclosed; SELECT 2",
    "SELECT abc$def, \u{00e9}t\u{00e9} FROM t",
];

/// The dialects every text is read in.
fn dialects() -> Vec<Dialect> {
    let d = MySqlMode::default();
    vec![
        Dialect::Postgres,
        Dialect::MySql(d),
        Dialect::MySql(MySqlMode { ansi_quotes: true, ..d }),
        Dialect::MySql(MySqlMode { no_backslash_escapes: true, ..d }),
        Dialect::MySql(MySqlMode { dollar_quotes: DollarQuotes::Read, ..d }),
        Dialect::MySql(MySqlMode { dollar_quotes: DollarQuotes::NotKnown, ..d }),
        Dialect::MySql(MySqlMode { ignore_space: true, ..d }),
        Dialect::MariaDb(d),
        Dialect::MariaDb(MySqlMode { ansi_quotes: true, ..d }),
    ]
}

/// Every text, each once, in order.
fn texts() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    let all = crate::text::split_cases()
        .into_iter()
        .map(|c| c.input)
        .chain(crate::text::quoting_cases().into_iter().map(|c| c.input))
        .chain(CORPUS.iter().map(|(sql, _)| *sql))
        .chain(OTHER_SYNTAX.iter().copied());
    for t in all {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// The tokens, the statements and the quoting of `src` in `d`.
fn dump(src: &str, d: Dialect) -> String {
    let toks: Vec<String> = lex_in(src, d).iter().map(|t| format!("{:?}@{}..{}", t.kind, t.start, t.end)).collect();
    let stmts: Vec<String> =
        split_in(src, d).iter().map(|s| format!("{}..{}..{}", s.start, s.body_end, s.end)).collect();
    format!(
        "lex {}\n    split {}\n    quote {} | {} | {}",
        toks.join(" "),
        stmts.join(" "),
        d.quote_ident(src),
        d.force_quote_ident(src),
        d.quote_literal(src)
    )
}

/// FNV-1a of `s`: a short stable digest of a dump.
fn digest(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The texts of [`OTHER_SYNTAX`] with their dumps written out, then every text with the digest
/// of its dump in each dialect (in the order of [`dialects`]).
fn tokens() -> String {
    let mut out = String::new();
    for src in OTHER_SYNTAX {
        out.push_str(&format!("text {src:?}\n"));
        for d in dialects() {
            out.push_str(&format!("  {d:?}\n    {}\n", dump(src, d)));
        }
    }
    for src in texts() {
        let digests: Vec<String> = dialects().into_iter().map(|d| format!("{:016x}", digest(&dump(src, d)))).collect();
        out.push_str(&format!("{src:?}: {}\n", digests.join(" ")));
    }
    // SQLite's, after the others': the same texts in the same order.
    for src in OTHER_SYNTAX {
        out.push_str(&format!("sqlite text {src:?}\n    {}\n", dump(src, Dialect::Sqlite)));
    }
    for src in texts() {
        out.push_str(&format!("sqlite {src:?}: {:016x}\n", digest(&dump(src, Dialect::Sqlite))));
    }
    out
}

#[test]
fn tokens_are_todays() {
    let got = tokens();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_conformance/golden/tokens.txt");
    if std::env::var("DATARIG_BLESS").is_ok_and(|v| v == "1") {
        std::fs::write(&path, &got).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g, w, "line {} (DATARIG_BLESS=1 cargo test -p datarig-core --test engine_conformance)", n + 1);
    }
    assert_eq!(got.len(), want.len());
}
