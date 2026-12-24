//! A table tab of MariaDB, whose JSON column is a `LONGTEXT` with a check of its own: once the
//! table's keys say a column holds JSON documents, the result's column of that table column is
//! shown as JSON (the viewer pretty-prints it), its kind still text, on every run of the tab. A
//! column the keys do not mark, or one of another table, stays text.
//!
//! Outside a table tab the profile's key catalogue says it: a console result's column of a
//! table column the catalogue marks is shown, copied and exported as JSON, whether the
//! catalogue came before the rows or after them.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::KeyCatalog;
use datarig_core::driver::keys::{CatalogColumn, NameRule, OrderKeys};
use datarig_core::driver::{ColumnMeta, ColumnOrigin, DbCommand, DbEvent, ValueKind};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
use datarig_i18n::Lang;
use datarig_tui::app::Results;
use datarig_tui::widgets::grid::viewer_text_of;
use ratatui::crossterm::event::KeyCode;
use std::time::Duration;

const DOC: &str = r#"{"lang":"ko","tags":["a"]}"#;

/// A MariaDB profile connected, `shop.users` open in a table tab, nothing answered yet.
fn mariadb() -> Harness {
    let driver = FakeDriver::default();
    driver.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut p = ConnectionConfig::test_db();
    (p.name, p.driver) = ("local-maria".into(), "mariadb".into());
    let cfg = Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, Lang::En, driver);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["shop".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    h.key(KeyCode::BackTab);
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((vec!["users".into()], Vec::new()).into()) });
    h.goto("users");
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Language(Language::Sql(Dialect::MariaDb(MySqlMode::default()))));
    h.tab_db(index, DbEvent::Connected);
    h
}

/// The table's keys as MariaDB's catalogue gives them: `profile` holds JSON documents.
fn table_keys() -> OrderKeys {
    let col = |name: &str, json: bool| CatalogColumn {
        name: name.into(),
        type_name: "longtext".into(),
        not_null: false,
        primary_key: false,
        foreign_key: false,
        invisible: false,
        json,
    };
    let columns = vec![col("id", false), col("profile", true), col("note", false)];
    OrderKeys { columns: Some(columns), ..OrderKeys::default() }
}

/// The table tab's request for its table's keys answered.
fn keys(h: &mut Harness) {
    let ask = h.sent().iter().find_map(|c| match c {
        DbCommand::LoadTableKeys { id, .. } => Some(*id),
        _ => None,
    });
    h.meta_db("local-maria", DbEvent::TableKeys { id: ask.expect("the keys read"), result: Ok(table_keys()) });
}

/// A text column of `table`'s column `column`.
fn text(name: &str, table: &str, column: &str) -> ColumnMeta {
    let origin = ColumnOrigin::Named { schema: "shop".into(), table: table.into(), column: column.into() };
    ColumnMeta { kind: ValueKind::Text, origin: Some(origin), ..meta(name, "longtext", false, false) }
}

/// The tab's rows: `profile`, `note` and `other` (a column of another table) all hold `DOC`.
fn page(h: &mut Harness) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Released { id });
    let columns = Some(vec![
        text("profile", "users", "profile"),
        text("note", "users", "note"),
        text("other", "orders", "profile"),
    ]);
    let rows = vec![vec![Some(DOC.to_string()), Some(DOC.to_string()), Some(DOC.to_string())]];
    h.tab_db(index, DbEvent::Page { id, columns, rows, more: false, elapsed: Duration::from_millis(2) });
}

/// Each column's name, whether it is shown as JSON, its kind, and the viewer's text of its cell.
fn shown(h: &Harness) -> Vec<(String, bool, ValueKind, String)> {
    let Results::Rows(rs) = &h.app.tab().results else { panic!("rows") };
    (0..rs.columns.len())
        .map(|c| {
            let m = &rs.columns[c].meta;
            (m.name.clone(), m.json, m.kind, viewer_text_of(rs, 0, c, &h.app.i18n).expect("a cell").1)
        })
        .collect()
}

fn want() -> Vec<(String, bool, ValueKind, String)> {
    let pretty = "{\n  \"lang\": \"ko\",\n  \"tags\": [\n    \"a\"\n  ]\n}";
    vec![
        ("profile".into(), true, ValueKind::Text, pretty.into()),
        ("note".into(), false, ValueKind::Text, DOC.into()),
        ("other".into(), false, ValueKind::Text, DOC.into()),
    ]
}

#[test]
fn a_mariadb_json_column_is_pretty_printed() {
    let mut h = mariadb();
    keys(&mut h);
    page(&mut h);
    assert_eq!(shown(&h), want());
    // The rows of the next run are shown so too.
    h.command("where id > 0");
    page(&mut h);
    assert_eq!(shown(&h), want());
}

/// A MariaDB profile connected, its console tab's session open, nothing run yet.
fn mariadb_console() -> Harness {
    let driver = FakeDriver::default();
    driver.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut p = ConnectionConfig::test_db();
    (p.name, p.driver) = ("local-maria".into(), "mariadb".into());
    let cfg = Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, Lang::En, driver);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["shop".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    assert!(!h.app.tab().is_table());
    h
}

/// The profile's key catalogue as MariaDB's gives it: `shop.users.profile` holds JSON documents.
fn profile_keys(h: &mut Harness) {
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::MySql { tables_ignore_case: false });
    k.add_table(1, "shop", "users", [(1, "id".to_string()), (2, "profile".to_string()), (3, "note".to_string())]);
    k.set_json(1, 2);
    h.meta_db("local-maria", DbEvent::Keys(Ok(k)));
}

/// A console `SELECT` answered with the rows of [`page`].
fn console_page(h: &mut Harness) {
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Language(Language::Sql(Dialect::MariaDb(MySqlMode::default()))));
    h.tab_db(index, DbEvent::Connected);
    let lang = h.app.tab().editor.language();
    h.app.tab_mut().editor =
        datarig_tui::widgets::editor::Editor::new("SELECT profile, note, o.profile AS other FROM users, orders o");
    h.app.tab_mut().editor.set_language(lang);
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    let columns = Some(vec![
        text("profile", "users", "profile"),
        text("note", "users", "note"),
        text("other", "orders", "profile"),
    ]);
    let rows = vec![
        vec![Some(DOC.to_string()), Some(DOC.to_string()), Some(DOC.to_string())],
        vec![Some("not json".to_string()), None, None],
    ];
    h.tab_db(index, DbEvent::Page { id, columns, rows, more: false, elapsed: Duration::from_millis(2) });
}

/// The fetched rows exported as JSON to a scratch file, as written.
fn exported(h: &mut Harness, tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("datarig-json-columns-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rows.json");
    h.command(&format!("export json fetched {}", path.display()));
    let start = std::time::Instant::now();
    while h.app.exporting(h.app.tab().id) {
        assert!(start.elapsed() < Duration::from_secs(10), "the export did not end");
        h.app.pump_exports(Duration::from_millis(50));
    }
    let text = std::fs::read_to_string(&path).expect("the file");
    let _ = std::fs::remove_dir_all(&dir);
    text
}

/// The column the catalogue marks is JSON in the grid and in the export (a value of it that does
/// not parse is a string); the others stay text.
fn console_json(h: &mut Harness, tag: &str) {
    assert_eq!(shown(h), want());
    let file: serde_json::Value = serde_json::from_str(&exported(h, tag)).expect("JSON");
    let doc = serde_json::json!({"lang": "ko", "tags": ["a"]});
    let want = serde_json::json!([
        {"profile": doc, "note": DOC, "other": DOC},
        {"profile": "not json", "note": null, "other": null},
    ]);
    assert_eq!(file, want);
}

#[test]
fn a_mariadb_console_result_is_json_by_the_profile_catalogue() {
    let mut h = mariadb_console();
    profile_keys(&mut h);
    console_page(&mut h);
    console_json(&mut h, "before");
}

#[test]
fn a_catalogue_that_comes_after_the_rows_marks_them_too() {
    let mut h = mariadb_console();
    console_page(&mut h);
    let Results::Rows(rs) = &h.app.tab().results else { panic!("rows") };
    assert!(rs.columns.iter().all(|c| !c.meta.json), "nothing marked while the catalogue is not known");
    profile_keys(&mut h);
    console_json(&mut h, "after");
}

/// Rows a tab kept when it was bound again (another profile or database) were read elsewhere:
/// a catalogue that comes after the binding does not mark them.
#[test]
fn rows_kept_from_another_binding_are_not_marked() {
    let mut h = mariadb_console();
    console_page(&mut h);
    let (id, profile) = (h.app.tab().id, h.app.tab().profile);
    let context = h.app.tab().context.clone();
    h.app.tabs.bind_in(id, profile, context);
    profile_keys(&mut h);
    let Results::Rows(rs) = &h.app.tab().results else { panic!("rows") };
    assert!(rs.columns.iter().all(|c| !c.meta.json), "rows of the old binding stay text");
}

/// The profile's key catalogue as MariaDB's gives it to a user whose privileges are on the tables
/// alone: which text columns hold JSON documents is not known.
fn unsure_keys(h: &mut Harness) {
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::MySql { tables_ignore_case: false });
    k.add_table(1, "shop", "users", [(1, "id".to_string()), (2, "profile".to_string()), (3, "note".to_string())]);
    k.set_json_unsure(1, 2);
    k.set_json_unsure(1, 3);
    h.meta_db("local-maria", DbEvent::Keys(Ok(k)));
}

/// The requests for the keys of a table alone, since the last look at what was sent.
fn asks(h: &mut Harness) -> Vec<u64> {
    let asked = |c: &DbCommand| match c {
        DbCommand::LoadTableKeys { id, schema, table } => {
            assert_eq!((schema.as_str(), table.as_str()), ("shop", "users"));
            Some(*id)
        }
        _ => None,
    };
    h.sent().iter().filter_map(asked).collect()
}

fn none_marked(h: &Harness) {
    let Results::Rows(rs) = &h.app.tab().results else { panic!("rows") };
    assert!(rs.columns.iter().all(|c| !c.meta.json));
}

/// A column that may be JSON is text until its table's keys, asked for once, say that it is; the
/// next result of the table is marked without asking, until the catalogue is read again.
#[test]
fn a_column_the_server_may_keep_is_asked_for_once() {
    let mut h = mariadb_console();
    unsure_keys(&mut h);
    assert_eq!(asks(&mut h), [0; 0], "no result has such a column yet");
    console_page(&mut h);
    none_marked(&h);
    let ids = asks(&mut h);
    assert_eq!(ids.len(), 1, "one question for both columns");
    h.meta_db("local-maria", DbEvent::TableKeys { id: ids[0], result: Ok(table_keys()) });
    console_json(&mut h, "asked");
    console_page(&mut h);
    console_json(&mut h, "again");
    assert_eq!(asks(&mut h), [0; 0]);
    unsure_keys(&mut h);
    console_page(&mut h);
    assert_eq!(asks(&mut h).len(), 1, "a catalogue read again may differ");
}

/// A failed answer leaves the columns text, and the table is not asked again for each result.
#[test]
fn a_column_whose_keys_do_not_come_stays_text() {
    let mut h = mariadb_console();
    unsure_keys(&mut h);
    console_page(&mut h);
    let ids = asks(&mut h);
    assert_eq!(ids.len(), 1);
    let locked = Err(datarig_core::driver::DbError::Locked);
    h.meta_db("local-maria", DbEvent::TableKeys { id: ids[0], result: locked });
    console_page(&mut h);
    none_marked(&h);
    assert_eq!(asks(&mut h), [0; 0]);
}
