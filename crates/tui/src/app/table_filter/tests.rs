use super::*;
use crate::app::filter_dialog::tests::{cursors, dialects, target, texts};

/// The completion of a condition and of an order, at every place of the cursor in any text, as
/// the filter line and the dialog's SQL fields ask for it, never panics.
#[test]
fn the_filter_completions_never_panic() {
    for text in texts() {
        for d in dialects() {
            let t = target(d);
            for cursor in cursors(&text) {
                for force in [false, true] {
                    let asked = Completion { items: Vec::new(), replace_start: cursor, trail: 0 };
                    let _ = condition_keywords(None, &text, cursor, d, force);
                    let _ = condition_keywords(Some(asked), &text, cursor, d, force);
                    let _ = order_completion(&text, cursor, &t, force);
                }
            }
        }
    }
}

/// The completion of a condition through the table tab's own entry, which completes the
/// statement the condition goes into and maps what it finds back into the condition, at every
/// place of the cursor in any text, on a table tab of a profile of every engine of the registry
/// whose session reads its text in each dialect the profile admits, never panics.
#[test]
fn the_where_completion_entry_never_panics() {
    use datarig_core::engine::EngineId;
    use datarig_core::sql::dialect::Language;
    for driver in EngineId::ALL.iter().map(|e| e.spec().key) {
        let profile = datarig_core::profile::ConnectionConfig {
            name: "local".into(),
            driver: driver.into(),
            ..datarig_core::profile::ConnectionConfig::test_db()
        };
        let pid = profile.id;
        let cfg = datarig_core::config::Config { connections: vec![profile], ..Default::default() };
        let mut app = App::new(&cfg, None, datarig_i18n::Lang::En);
        app.open_table(pid, None, "shop", "users");
        let tab = app.tab().id;
        assert!(app.table_name(tab).is_some(), "{driver}: a table tab");
        let expected = app.profile(pid).map(|p| p.expected()).expect("the profile");
        for d in dialects().into_iter().filter(|d| expected.admits(d.engine())) {
            if let Some(t) = app.tabs.get_mut(tab) {
                t.exec.language = Some(Language::Sql(d));
            }
            app.sync_tab_language(tab);
            assert_eq!(app.tab_dialect(tab), d, "{driver}");
            // The entry completes there: a keyword of a condition.
            let and = app.filter_completion(tab, table_query::Field::Where, "id = 1 AN", 9, false).completion;
            let labels: Vec<String> = and.into_iter().flat_map(|c| c.items).map(|i| i.label).collect();
            assert!(labels.iter().any(|l| l == "AND"), "{driver} {d:?}: {labels:?}");
            for text in texts() {
                for cursor in cursors(&text) {
                    for force in [false, true] {
                        let _ = app.filter_completion(tab, table_query::Field::Where, &text, cursor, force);
                    }
                }
            }
        }
    }
}

/// A name typed after an opening quote in an order completes on every engine as a bare one does,
/// whatever its case, and a doubled quote in it is one character of the name. The name offered is
/// always the catalogue's, in the engine's quotes.
#[test]
fn a_quoted_name_in_an_order_completes_whatever_its_case() {
    use datarig_core::query::{ColumnFacts, ColumnKind};
    use datarig_core::sql::dialect::MySqlMode;
    let ansi = MySqlMode { ansi_quotes: true, ..MySqlMode::default() };
    let columns: Vec<ColumnFacts> =
        ["id", "Offset", "a\"Bc", "a`Bc", "a]Bc", "\u{c9}t"].map(|c| ColumnFacts::new(c, ColumnKind::Text)).to_vec();
    let labels = |d: Dialect, text: &str| -> Vec<String> {
        let done = order_completion(text, text.len(), &Target::new(d, columns.clone()), false);
        done.map(|c| c.items.into_iter().map(|i| i.label).collect()).unwrap_or_default()
    };
    // The dialect, the quote typed and its closing one doubled, the quotes the app writes, and
    // the column whose name holds the quote.
    let (my, maria) = (Dialect::MySql(MySqlMode::default()), Dialect::MariaDb(MySqlMode::default()));
    let cases = [
        (Dialect::Postgres, ("\"", "\"\""), ("\"", "\""), "\"a\"\"Bc\""),
        (my, ("`", "``"), ("`", "`"), "`a``Bc`"),
        (maria, ("`", "``"), ("`", "`"), "`a``Bc`"),
        (Dialect::MySql(ansi), ("\"", "\"\""), ("`", "`"), "`a\"Bc`"),
        (Dialect::MariaDb(ansi), ("\"", "\"\""), ("`", "`"), "`a\"Bc`"),
        (Dialect::Sqlite, ("\"", "\"\""), ("\"", "\""), "\"a\"\"Bc\""),
        (Dialect::Mssql, ("[", "]]"), ("[", "]"), "[a]]Bc]"),
    ];
    // Every case that fails, so that a failure shows which engines it is on.
    let mut wrong = Vec::new();
    for (d, (open, doubled), (q, e), quoted) in cases {
        let offset = format!("{q}Offset{e}");
        let accented = format!("{q}\u{c9}t{e}");
        for (text, want) in [
            (format!("{open}Off"), vec![offset.clone()]),
            (format!("{open}off"), vec![offset]),
            (format!("{open}\u{c9}"), vec![accented.clone()]),
            (format!("{open}\u{e9}"), vec![accented]),
            (format!("id DESC, {open}a{doubled}"), vec![quoted.to_string()]),
            (format!("{open}a{doubled}B"), vec![quoted.to_string()]),
            (format!("{open}a{doubled}b"), vec![quoted.to_string()]),
            // A name starts with what was typed.
            (format!("{open}ff"), Vec::new()),
            // Bare, as before.
            ("off".to_string(), vec![d.engine().spec().sort.name(d, "Offset")]),
        ] {
            let got = labels(d, &text);
            if got != want {
                wrong.push(format!("{:?} {text}: {got:?}, not {want:?}", d.engine()));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // The closing quote right after the cursor goes with the text the name replaces, and a
    // name that has ended completes nothing, though another column's name goes on from there.
    let t = Target::new(Dialect::Postgres, columns.clone());
    let done = order_completion("\"a\"\"\"", 4, &t, false).expect("before the closing quote");
    assert_eq!((done.replace_start, done.trail), (0, 1));
    assert!(order_completion("\"a\"", 3, &t, false).is_none(), "a finished name");
    assert!(order_completion("\"a\"\"B", 3, &t, false).is_none(), "the middle of a doubled quote");
}

/// After an opening quote, of columns whose names differ only in case those in the case typed come
/// first, also past the entries a list shows, and the others keep the table's order. A bare name
/// keeps the table's order: its case is not the name's (PostgreSQL folds it).
#[test]
fn a_quoted_name_in_an_order_offers_the_case_typed_first() {
    use datarig_core::query::{ColumnFacts, ColumnKind};
    let of = |names: &[String], d: Dialect, text: &str| -> Vec<String> {
        let columns = names.iter().map(|c| ColumnFacts::new(c.as_str(), ColumnKind::Text)).collect();
        let done = order_completion(text, text.len(), &Target::new(d, columns), false).expect("offers");
        done.items.into_iter().map(|i| i.label).collect()
    };
    for both in [["off", "Off"], ["Off", "off"]] {
        let names = both.map(String::from);
        let pg = |text: &str| of(&names, Dialect::Postgres, text);
        assert_eq!(pg("\"off"), ["\"off\"", "\"Off\""], "{both:?}");
        assert_eq!(pg("\"Off"), ["\"Off\"", "\"off\""], "{both:?}");
        assert_eq!(pg("\"o"), ["\"off\"", "\"Off\""], "{both:?}");
        let written = both.map(|n| Dialect::Postgres.quote_ident(n));
        assert_eq!((pg("off"), pg("Off")), (written.to_vec(), written.to_vec()), "{both:?}");
        assert_eq!(pg("id, \"Off"), ["\"Off\"", "\"off\""], "{both:?}");
        assert_eq!(of(&names, Dialect::Mssql, "[Off"), ["[Off]", "[off]"], "{both:?}");
    }
    let mut many: Vec<String> = (0..MAX_ITEMS + 2).map(|i| format!("OFF{i}")).collect();
    many.push("off".into());
    let got = of(&many, Dialect::Postgres, "\"off");
    assert_eq!((got.len(), got[0].as_str(), got[1].as_str()), (MAX_ITEMS, "\"off\"", "\"OFF0\""));
}
