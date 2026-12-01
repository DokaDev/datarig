//! T-SQL text (SQL Server's), recorded: each text of [`TSQL_SYNTAX`] lexed, split and quoted in
//! every dialect the app reads today, so that reading SQL Server text later moves none of them;
//! then, after them, each of these texts and of the split and quoting tables as SQL Server's own
//! lexer reads it (written out, or as a digest of the same dump).
//! A change of any token, cut or quoted text is a change of `golden/tokens_mssql.txt`;
//! `DATARIG_BLESS=1` writes the file anew.

use datarig_core::sql::dialect::{Dialect, MySqlMode};
use datarig_core::sql::lexer::lex_in;
use datarig_core::sql::split::split_in;

/// Texts in SQL Server's syntax: names in brackets with `]]`, `N''` strings, nested comments,
/// binary and money literals, variables, temporary tables, `GO` lines and statements with no
/// `;` between them.
pub const TSQL_SYNTAX: &[&str] = &[
    "SELECT [a]]b;c] FROM t; SELECT 2",
    "SELECT N'it''s; fine', n'x', 'a\\'; SELECT 2",
    "SELECT 1 /* a /* b; */ c; */ ; SELECT 2",
    "SELECT 0x1F, 0x, $1.50, $-2, 1.5e3, .5, 12abc",
    "DECLARE @x int = 1; SELECT @x, @@ROWCOUNT, @@TRANCOUNT",
    "SELECT * INTO #t FROM a; SELECT * FROM ##g; DROP TABLE #t",
    "SELECT 1\nGO\nSELECT 2\ngo 2\n  Go -- c\r\nSELECT 3",
    "SELECT 'a\nGO\nb'",
    "/* x\nGO\n*/ SELECT 1",
    "SELECT 1 SELECT 2 UPDATE t SET a = 1",
    "MERGE INTO t AS d USING s ON d.id = s.id WHEN MATCHED THEN UPDATE SET d.a = s.a OUTPUT $action, inserted.id;",
    "EXEC sp_executesql N'SELECT @p', N'@p int', @p = 1; EXECUTE ('SELECT 1') AT [srv]",
    "BEGIN TRAN; SAVE TRAN s1; ROLLBACK TRAN s1; COMMIT TRANSACTION",
    "SET NOCOUNT ON; SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
    "SELECT TOP (10) a FROM t WITH (NOLOCK) ORDER BY a OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
    "SELECT geography::Point(1, 2, 4326), a += 1, a !< b, a !> b",
    "SELECT \"a\"\"b\" FROM [db].[dbo].[t]",
    "SELECT [open; SELECT 2",
    "SELECT 1 /* open /* */ ; SELECT 2",
    "\u{feff}SELECT 1",
];

/// The dialects every text is read in.
fn dialects() -> Vec<Dialect> {
    let d = MySqlMode::default();
    vec![
        Dialect::Postgres,
        Dialect::MySql(d),
        Dialect::MySql(MySqlMode { ansi_quotes: true, ..d }),
        Dialect::MariaDb(d),
        Dialect::Sqlite,
    ]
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

/// Every text with its dump in each dialect (in the order of [`dialects`]).
fn tokens() -> String {
    let mut out = String::new();
    for src in TSQL_SYNTAX {
        out.push_str(&format!("text {src:?}\n"));
        for d in dialects() {
            out.push_str(&format!("  {d:?}\n    {}\n", dump(src, d)));
        }
    }
    // SQL Server's, after the others'.
    for src in TSQL_SYNTAX {
        out.push_str(&format!("mssql text {src:?}\n    {}\n", mssql_dump(src)));
    }
    let tables = crate::text::split_cases().into_iter().chain(crate::text::quoting_cases()).map(|c| c.input);
    let mut seen: Vec<&str> = Vec::new();
    for src in tables {
        if !seen.contains(&src) {
            seen.push(src);
            out.push_str(&format!("mssql {src:?}: {:016x}\n", digest(&mssql_dump(src))));
        }
    }
    out
}

/// The tokens of `src` as SQL Server's lexer reads them, where it stops reading, its batches
/// (or why it is not cut into batches), its statements, and the text quoted as a name and as a
/// string.
fn mssql_dump(src: &str) -> String {
    use datarig_core::sql::{ident, lexer, split};
    let toks: Vec<String> =
        lexer::mssql::lex(src).iter().map(|t| format!("{:?}@{}..{}", t.kind, t.start, t.end)).collect();
    let batches = split::mssql_batches(src)
        .map(|bs| bs.iter().map(|b| format!("{}..{}", b.start, b.end)).collect::<Vec<_>>().join(" "));
    let stmts: Vec<String> =
        split::split_mssql(src).iter().map(|s| format!("{}..{}..{}", s.start, s.body_end, s.end)).collect();
    format!(
        "lex {}\n    unreadable {:?}\n    batches {:?}\n    split {}\n    quote {} | {}",
        toks.join(" "),
        lexer::mssql::unreadable(src),
        batches,
        stmts.join(" "),
        ident::mssql::quote_ident(src),
        ident::mssql::quote_literal(src)
    )
}

/// FNV-1a of `s`: a short stable digest of a dump.
fn digest(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[test]
fn tsql_tokens_are_todays() {
    let got = tokens();
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine_conformance/golden/tokens_mssql.txt");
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
