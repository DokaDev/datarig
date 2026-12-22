use super::*;
use datarig_core::sql::dialect::{Language, MySqlMode};

const SQL: &str = "DELETE FROM t WHERE id = <int>;\n";

fn dialects() -> [Dialect; 5] {
    let mode = MySqlMode::default();
    [Dialect::Postgres, Dialect::MySql(mode), Dialect::MariaDb(mode), Dialect::Sqlite, Dialect::Mssql]
}

/// An editor of `d` holding `text` (the cursor at its `|`).
fn editor(d: Dialect, text: &str) -> Editor {
    let at = text.find('|').expect("a cursor");
    let mut e = Editor::new(&text.replacen('|', "", 1));
    e.set_language(Language::Sql(d));
    e.set_cursor_offset(at);
    e
}

/// `text` after [`SQL`] was put into it, the cursor marked; `None` when it was refused. Undo gives
/// `text` back, in one step.
fn put(d: Dialect, text: &str) -> Option<String> {
    let mut e = editor(d, text);
    let before = e.text();
    let done = e.put_statement(SQL);
    if !done {
        assert_eq!(e.text(), before, "{d:?}: refused, and nothing changed");
        return None;
    }
    let (mut after, at) = (e.text(), e.offset());
    after.insert(at, '|');
    assert!(e.restore(true), "one undo step");
    assert_eq!(e.text(), before, "{d:?}: one undo takes it out again, a terminator put in too");
    Some(after)
}

#[test]
fn a_statement_goes_below_the_one_under_the_cursor() {
    let put_in = "DELETE FROM t WHERE id = |<int>;";
    for d in dialects().into_iter().filter(|d| *d != Dialect::Mssql) {
        let cases = [
            // An empty text, blanks only.
            ("|", put_in.to_string()),
            ("\n  |\n", put_in.to_string()),
            // The last statement, with and without its `;`.
            ("SELECT 1;|", format!("SELECT 1;\n\n{put_in}")),
            ("SELECT |1", format!("SELECT 1;\n\n{put_in}")),
            ("SELECT 1\n|", format!("SELECT 1;\n\n{put_in}\n")),
            // Between two: the ones around it stay what they are.
            ("SELECT |1;\nSELECT 2;", format!("SELECT 1;\n\n{put_in}\n\nSELECT 2;")),
            ("SELECT |1;\n\nSELECT 2", format!("SELECT 1;\n\n{put_in}\n\nSELECT 2")),
            ("SELECT |1; SELECT 2;", format!("SELECT 1;\n\n{put_in}\n\n SELECT 2;")),
            // A comment after it stays on its line, the `;` before it.
            ("SELECT |1 -- one", format!("SELECT 1; -- one\n\n{put_in}")),
            ("SELECT |1; -- one\nSELECT 2;", format!("SELECT 1; -- one\n\n{put_in}\n\nSELECT 2;")),
            // Comments only, and the cursor above the first statement.
            ("-- note|", format!("-- note\n\n{put_in}")),
            ("|-- note\nSELECT 1;", format!("-- note\nSELECT 1;\n\n{put_in}")),
        ];
        for (text, want) in cases {
            assert_eq!(put(d, text).as_deref(), Some(want.as_str()), "{d:?}: {text:?}");
        }
    }
}

/// In SQL Server a run is a whole `GO` batch: the statement gets one of its own.
#[test]
fn in_sql_server_it_is_a_batch_of_its_own() {
    let put_in = "DELETE FROM t WHERE id = |<int>;";
    for (text, want) in [
        ("|", put_in.to_string()),
        ("SELECT |1;", format!("SELECT 1;\nGO\n\n{put_in}")),
        ("SELECT |1;\nGO", format!("SELECT 1;\nGO\n\n{put_in}\n\nGO")),
        (
            "DECLARE @a int = 1;\nSELECT |@a;\nSELECT 2;",
            format!("DECLARE @a int = 1;\nSELECT @a;\nSELECT 2;\nGO\n\n{put_in}"),
        ),
        ("SELECT |1;\nGO\nSELECT 2;", format!("SELECT 1;\nGO\n\n{put_in}\n\nGO\nSELECT 2;")),
    ] {
        assert_eq!(put(Dialect::Mssql, text).as_deref(), Some(want.as_str()), "{text:?}");
    }
}

/// Where it would become part of something else, nothing is put in: the app opens a new console.
#[test]
fn nothing_is_put_where_it_would_not_stand_alone() {
    for d in dialects() {
        for text in ["SELECT 'a|", "SELECT 'a|\nSELECT 2;", "SELECT 1; /* a|", "SELECT |1 /* a", "/* note|"] {
            assert_eq!(put(d, text), None, "{d:?}: {text:?}");
        }
    }
    assert_eq!(put(Dialect::Postgres, "SELECT $$ a|"), None);
    let my = Dialect::MySql(MySqlMode::default());
    assert_eq!(put(my, "DELIMITER //\nSELECT |1//"), None, "a `;` ends nothing under another delimiter");
    // Below a delimiter given back it stands alone again.
    assert!(put(my, "DELIMITER //\nSELECT 1//\nDELIMITER ;\nSELECT |2;").is_some());
    let mut e = editor(Dialect::Postgres, "|");
    e.read_only = true;
    assert!(!e.put_statement(SQL));
}

/// From Insert and from Visual mode too, ending in Normal mode; without a place to fill in the
/// cursor is at the statement's start.
#[test]
fn it_ends_in_normal_mode_at_the_first_place() {
    for keys in ["", "i", "v"] {
        let mut e = editor(Dialect::Postgres, "SELECT |1;");
        for c in keys.chars() {
            e.handle_key(ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c)));
        }
        assert!(e.put_statement("SELECT a\nFROM t;\n"));
        assert_eq!(e.mode, Mode::Normal, "{keys:?}");
        assert_eq!((e.text().as_str(), e.offset()), ("SELECT 1;\n\nSELECT a\nFROM t;", 11), "{keys:?}");
    }
    // A name that holds `<` is no place.
    let mut e = editor(Dialect::Postgres, "|");
    assert!(e.put_statement("DELETE FROM \"a<b\" WHERE id = <int>;"));
    assert_eq!(e.offset(), 29);
}
