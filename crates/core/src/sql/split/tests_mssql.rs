//! How SQL Server text is cut: into batches at `GO` lines, and into statements at `;`.

use super::*;

fn batches(src: &str) -> Vec<&str> {
    mssql_batches(src).unwrap_or_else(|e| panic!("{src:?}: {e:?}")).iter().map(|b| b.text(src)).collect()
}

fn bodies(src: &str) -> Vec<&str> {
    split_mssql(src).iter().map(|s| s.body(src)).collect()
}

#[test]
fn a_go_line_ends_a_batch() {
    assert_eq!(batches("SELECT 1\nGO\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("SELECT 1\ngo\nSELECT 2\nGo\n"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("SELECT 1\n  GO  \t\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("SELECT 1\nGO -- next\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("SELECT 1\nGO--next\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("GO\nSELECT 1\nGO\nGO\nSELECT 2\nGO"), vec!["SELECT 1", "SELECT 2"]);
    // The batch keeps its `;`s and its statements without one.
    assert_eq!(
        batches("SELECT 1; SELECT 2\nSELECT 3;\nGO\nSELECT 4"),
        vec!["SELECT 1; SELECT 2\nSELECT 3;", "SELECT 4"]
    );
}

#[test]
fn line_ends_are_any_of_the_three() {
    assert_eq!(batches("SELECT 1\r\nGO\r\nSELECT 2\r\n"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("SELECT 1\rGO\rSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(batches("SELECT 1\r\nGO -- c\r\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
}

#[test]
fn go_elsewhere_on_a_line_ends_nothing() {
    for src in [
        "SELECT 1 GO",
        "SELECT 1 AS go",
        "SELECT 1\nGOTO x",
        "SELECT 1\nGO_on\nSELECT 2",
        "SELECT 1\n[GO]\nSELECT 2",
        "SELECT 1 -- GO\nSELECT 2",
        "SELECT 1 /* x */ GO",
    ] {
        assert_eq!(batches(src).len(), 1, "{src:?}");
    }
}

#[test]
fn blank_and_comment_batches_are_none() {
    assert!(batches("").is_empty());
    assert!(batches("GO").is_empty());
    assert!(batches(" \n-- x\nGO\n/* y */\nGO\n").is_empty());
}

#[test]
fn a_go_count_is_refused() {
    for (src, at) in [("SELECT 1\nGO 2\n", 9), ("SELECT 1\ngo 1", 9), ("SELECT 1\n  GO   10 -- x", 9), ("GO 2", 0)] {
        assert_eq!(mssql_batches(src), Err(GoRefusal::Count { at }), "{src:?}");
    }
}

#[test]
fn a_go_line_inside_open_text_is_refused() {
    for (src, at) in [
        ("SELECT 'a\nGO\nb'", 10),
        ("SELECT N'a\nGO\nb'", 11),
        ("SELECT [a\nGO\nb]", 10),
        ("SELECT \"a\nGO\nb\"", 10),
        ("/* a\nGO\n*/ SELECT 1", 5),
        ("/* a /* b */\nGO\n*/ SELECT 1", 13),
        // Not closed: the server could not read the text either way.
        ("SELECT 'a\nGO\nSELECT 2", 10),
    ] {
        assert_eq!(mssql_batches(src), Err(GoRefusal::InsideText { at }), "{src:?}");
    }
}

#[test]
fn a_go_line_with_more_on_it_is_refused() {
    for (src, at) in [
        ("SELECT 1\nGO;\nSELECT 2", 9),
        ("SELECT 1\nGO /* c */\nSELECT 2", 9),
        ("SELECT 1\nGO SELECT 2", 9),
        ("SELECT 1\nGO 2x", 9),
        ("SELECT a,\ngo = 1 FROM t", 10),
    ] {
        assert_eq!(mssql_batches(src), Err(GoRefusal::NotAlone { at }), "{src:?}");
    }
}

#[test]
fn a_byte_order_mark_before_go_is_a_blank() {
    assert_eq!(batches("\u{feff}GO\nSELECT 1"), vec!["SELECT 1"]);
    assert_eq!(batches("\u{feff}SELECT 1\nGO\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
}

#[test]
fn statements_end_at_a_semicolon_or_a_go_line() {
    assert_eq!(
        bodies("SELECT 1; SELECT 2\nGO\nSELECT 3\nSELECT 4"),
        vec!["SELECT 1", "SELECT 2", "SELECT 3\nSELECT 4"]
    );
    let s = split_mssql("SELECT 1 ;\nGO\nSELECT 2");
    assert_eq!((s[0].start, s[0].body_end, s[0].end), (0, 8, 10));
    assert_eq!((s[1].start, s[1].body_end, s[1].end), (14, 22, 22));
    // A `;` inside a string, a name or a nested comment ends nothing.
    assert_eq!(
        bodies("SELECT ';', [;]]], \"a;\" /* /* ; */ ; */; SELECT 2"),
        vec!["SELECT ';', [;]]], \"a;\"", "SELECT 2"]
    );
    // A `GO` line the batches refuse still ends a statement here, but for one in open text.
    assert_eq!(bodies("SELECT 1\nGO 2\nSELECT 2"), vec!["SELECT 1", "SELECT 2"]);
    assert_eq!(bodies("SELECT 'a\nGO\nb'"), vec!["SELECT 'a\nGO\nb'"]);
    assert!(bodies("GO\n;;-- x\nGO").is_empty());
}

/// Batches the server reads whole, none with a `GO` line of its own.
const CASES: &[&str] = &[
    "SELECT 1",
    "SELECT 'a;b', N'c GO', [d\n go], \"e;f\"",
    "SELECT 1 /* a /* b\n GO x\n */ c */ + 2",
    "DECLARE @x int = 1;\nSELECT @x",
    "CREATE PROCEDURE p AS\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND",
    "MERGE t USING s ON t.id = s.id\nWHEN MATCHED THEN DELETE\nOUTPUT $action;",
    "SELECT 1 -- GO\n",
    "SELECT go FROM t",
];

/// A generated corpus: every two cases, joined by each form of `GO` line, cut into the two.
#[test]
fn every_two_cases_are_cut_into_the_two() {
    for a in CASES {
        for b in CASES {
            for sep in ["\nGO\n", "\ngo\n", "\r\nGO\r\n", "\n  Go\t-- c\n", "\rGO\r", "\nGO\n\nGO\n"] {
                let src = format!("{a}{sep}{b}");
                let want: Vec<&str> = [*a, *b]
                    .iter()
                    .map(|s| s.trim_end())
                    .map(|s| s.strip_suffix("-- GO").map_or(s, str::trim_end))
                    .collect();
                assert_eq!(batches(&src), want, "{src:?}");
            }
        }
    }
}

/// What a run sends: each batch whole, its `;` and its statements with it; text with a `GO` line
/// the app does not cut by as one piece, its comments kept, with that line in it.
#[test]
fn a_run_sends_whole_batches_or_the_text_it_refuses_as_one() {
    let runs = |src: &str| -> Vec<String> {
        mssql_runs(src).iter().map(|s| (s.end == s.body_end).then(|| s.body(src).to_string()).unwrap()).collect()
    };
    assert_eq!(
        runs("-- top\nDECLARE @x int = 1; SELECT @x;\ngo\n\nSELECT 2\n"),
        ["DECLARE @x int = 1; SELECT @x;", "SELECT 2"]
    );
    assert_eq!(runs("SELECT 1\nGO 2\n"), ["SELECT 1\nGO 2"]);
    assert_eq!(runs("-- c\nSELECT 1 /* open\nGO\n"), ["-- c\nSELECT 1 /* open\nGO"]);
    // The line inside a comment before the code: kept, so the run is still refused.
    let src = " /* header\nGO\n*/ SELECT 1\n";
    assert_eq!(runs(src), ["/* header\nGO\n*/ SELECT 1"]);
    assert!(mssql_batches(runs(src)[0].as_str()).is_err());
    assert_eq!(runs("GO x\n"), ["GO x"]);
    assert!(runs("-- only\n/* a comment */\nGO\n").is_empty());
}
