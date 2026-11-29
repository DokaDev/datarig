//! A table tab of MySQL or MariaDB whose table has columns `SELECT *` leaves out (`INVISIBLE`):
//! once the table's keys name them, the status line says how many there are and which. A table
//! without any says nothing of them. The tab's statement is the same either way.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::DbCommand;
use datarig_core::driver::DbEvent;
use datarig_core::driver::keys::{CatalogColumn, OrderKeys};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
use datarig_i18n::Lang;
use ratatui::crossterm::event::KeyCode;

/// A profile of `driver` (`mysql`, `mariadb`) connected, `shop.users` open in a table tab.
fn open(driver_name: &str, lang: Lang) -> Harness {
    let driver = FakeDriver::default();
    driver.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut p = ConnectionConfig::test_db();
    (p.name, p.driver) = ("local-my".into(), driver_name.into());
    let cfg = Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, lang, driver);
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
    let dialect = if driver_name == "mariadb" {
        Dialect::MariaDb(MySqlMode::default())
    } else {
        Dialect::MySql(MySqlMode::default())
    };
    h.tab_db(index, DbEvent::Language(Language::Sql(dialect)));
    h.tab_db(index, DbEvent::Connected);
    h
}

/// The table's keys as the catalogue gives them: of `columns`, those named in `invisible` are
/// left out of `SELECT *`. The commands sent until then, and the keys' answer.
fn keys(h: &mut Harness, columns: &[&str], invisible: &[&str]) -> Vec<DbCommand> {
    let mut sent = h.sent();
    let ask = sent.iter().find_map(|c| match c {
        DbCommand::LoadTableKeys { id, .. } => Some(*id),
        _ => None,
    });
    let columns = columns
        .iter()
        .map(|name| CatalogColumn {
            name: (*name).into(),
            type_name: "int".into(),
            not_null: false,
            primary_key: false,
            foreign_key: false,
            invisible: invisible.contains(name),
            json: false,
        })
        .collect();
    let keys = OrderKeys { columns: Some(columns), ..OrderKeys::default() };
    h.meta_db("local-my", DbEvent::TableKeys { id: ask.expect("the keys read"), result: Ok(keys) });
    sent.append(&mut h.sent());
    sent
}

/// The statements of the runs in `sent`.
fn reads(sent: &[DbCommand]) -> Vec<String> {
    sent.iter()
        .filter_map(|c| match c {
            DbCommand::Execute { statements, .. } => Some(statements.join(";\n")),
            _ => None,
        })
        .collect()
}

#[test]
fn invisible_columns_are_named_once_the_keys_come() {
    for driver in ["mysql", "mariadb"] {
        let mut h = open(driver, Lang::En);
        keys(&mut h, &["id", "secret", "name", "token"], &["secret", "token"]);
        let status = h.status(200, 45);
        assert!(status.contains("2 columns are not in SELECT *: secret, token"), "{driver}: {status}");

        let mut h = open(driver, Lang::En);
        keys(&mut h, &["id", "token"], &["token"]);
        let status = h.status(200, 45);
        assert!(status.contains("1 column is not in SELECT *: token"), "{driver}: {status}");
    }
}

#[test]
fn a_table_without_invisible_columns_says_nothing_of_them() {
    let mut h = open("mysql", Lang::En);
    keys(&mut h, &["id", "name"], &[]);
    assert!(!h.status(200, 45).contains("SELECT *"), "{}", h.status(200, 45));
}

#[test]
fn the_tab_reads_the_same_rows_with_invisible_columns() {
    let plain = keys(&mut open("mysql", Lang::En), &["id", "secret"], &[]);
    let marked = keys(&mut open("mysql", Lang::En), &["id", "secret"], &["secret"]);
    assert!(!reads(&plain).is_empty(), "the rows are read");
    assert_eq!(reads(&plain), reads(&marked));
}

#[test]
fn the_korean_status_names_them_too() {
    let mut h = open("mariadb", Lang::Ko);
    keys(&mut h, &["id", "secret"], &["secret"]);
    let status = h.status(200, 45);
    assert!(status.contains("SELECT *") && status.contains("secret"), "{status}");
}

/// Keys that come while another tab is active say nothing there: the tab names its invisible
/// columns once it is active again, and only once.
#[test]
fn a_tab_in_the_background_names_them_when_it_is_active() {
    use datarig_tui::app::action::Action;
    let mut h = open("mysql", Lang::En);
    let table = h.app.tabs.active_index();
    let other = if table == 0 { 2 } else { 1 };
    h.app.dispatch(Action::GotoTab(other));
    assert_ne!(h.app.tabs.active_index(), table, "another tab is active");
    keys(&mut h, &["id", "secret"], &["secret"]);
    assert!(!h.status(200, 45).contains("SELECT *"), "not on another tab: {}", h.status(200, 45));
    h.app.dispatch(Action::GotoTab(u8::try_from(table + 1).unwrap()));
    let status = h.status(200, 45);
    assert!(status.contains("1 column is not in SELECT *: secret"), "{status}");
    h.app.dispatch(Action::GotoTab(other));
    h.app.transient = None;
    h.app.dispatch(Action::GotoTab(u8::try_from(table + 1).unwrap()));
    assert!(!h.status(200, 45).contains("SELECT *"), "said once: {}", h.status(200, 45));
}
