//! A table tab of MariaDB, whose JSON column is a `LONGTEXT` with a check of its own: once the
//! table's keys say a column holds JSON documents, the result's column of that table column is
//! shown as JSON (the viewer pretty-prints it), its kind still text, on every run of the tab. A
//! column the keys do not mark, or one of another table, stays text.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::keys::{CatalogColumn, OrderKeys};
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
fn keys(h: &mut Harness) {
    let ask = h.sent().iter().find_map(|c| match c {
        DbCommand::LoadTableKeys { id, .. } => Some(*id),
        _ => None,
    });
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
    let keys = OrderKeys { columns: Some(columns), ..OrderKeys::default() };
    h.meta_db("local-maria", DbEvent::TableKeys { id: ask.expect("the keys read"), result: Ok(keys) });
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
