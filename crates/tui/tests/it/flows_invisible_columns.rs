//! A table tab of MySQL or MariaDB whose table has columns `SELECT *` leaves out (`INVISIBLE`):
//! once the table's keys name them, the status line says how many there are and which. A table
//! without any says nothing of them. The tab's statement is the same either way, until the
//! table's invisible columns are chosen (`table.invisible_columns`, off by default): then the
//! tab reads them too, named after `*`, and the choice is kept per table. PostgreSQL has none,
//! and SQLite's hidden columns are not read: both say why.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::DbCommand;
use datarig_core::driver::DbEvent;
use datarig_core::driver::keys::{CatalogColumn, OrderKeys};
use datarig_core::driver::structure::{ColumnFill, KeyConstraint, RelationKind, StructureColumn, TableStructure};
use datarig_core::driver::{ColumnMeta, ExportGuard, ValueKind};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
use datarig_i18n::Lang;
use ratatui::crossterm::event::KeyCode;
use std::time::Duration;

/// A profile of `driver` (`mysql`, `mariadb`) connected, `shop.users` open in a table tab.
fn open(driver_name: &str, lang: Lang) -> Harness {
    open_with(driver_name, lang, None)
}

/// [`open`], the app's state directory `state` (none: kept in memory).
fn open_with(driver_name: &str, lang: Lang, state: Option<&std::path::Path>) -> Harness {
    let driver = FakeDriver::default();
    let mysql = matches!(driver_name, "mysql" | "mariadb");
    driver.mysql.store(mysql, std::sync::atomic::Ordering::SeqCst);
    let mut p = ConnectionConfig::test_db();
    (p.name, p.driver) = ("local-my".into(), driver_name.into());
    // The same profile in each app, so that a table is the same one after a restart.
    p.id = datarig_core::profile::ProfileId::parse("3f0b8f5e-0b1c-4d2e-9f3a-1b2c3d4e5f60").unwrap();
    let cfg = Config { connections: vec![p], ..Default::default() };
    let mut h = Harness::with_driver(&cfg, lang, driver);
    h.app.set_paths(datarig_core::paths::Paths { data: None, state: state.map(std::path::Path::to_path_buf) });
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
    let dialect = match driver_name {
        "mariadb" => Dialect::MariaDb(MySqlMode::default()),
        "postgres" => Dialect::Postgres,
        "sqlite" => Dialect::Sqlite,
        _ => Dialect::MySql(MySqlMode::default()),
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

/// The action that chooses (or leaves out) the active table's invisible columns.
fn choose(h: &mut Harness) {
    let spec = datarig_tui::app::action::by_id("table.invisible_columns").expect("the action exists");
    h.app.dispatch(spec.action);
}

/// The active tab's run answered with no rows of `columns`.
fn answer(h: &mut Harness, columns: &[&str]) {
    let index = h.app.tabs.active_index();
    let id = h.app.tab().exec.query_id;
    let columns =
        columns.iter().map(|n| ColumnMeta::new((*n).into(), "int".into(), ValueKind::Integer, None)).collect();
    h.tab_db(
        index,
        DbEvent::Page { id, columns: Some(columns), rows: Vec::new(), more: false, elapsed: Duration::ZERO },
    );
    h.sent();
}

/// What the status line says, or what was flashed last.
fn said(h: &mut Harness) -> String {
    let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
    h.status(200, 45) + &flashed
}

/// Chosen, the tab reads its rows again with the invisible columns named after `*`, in the
/// target's quotes and the catalogue's order; chosen again, the plain `SELECT *` comes back.
#[test]
fn chosen_the_tab_reads_its_invisible_columns_too() {
    for driver in ["mysql", "mariadb"] {
        let mut h = open(driver, Lang::En);
        let first = keys(&mut h, &["id", "secret", "name", "token"], &["secret", "token"]);
        assert_eq!(reads(&first), ["SELECT * FROM `shop`.`users`"], "{driver}: off by default");
        answer(&mut h, &["id", "name"]);
        choose(&mut h);
        assert_eq!(reads(&h.sent()), ["SELECT *, `secret`, `token` FROM `shop`.`users`"], "{driver}");
        let status = said(&mut h);
        assert!(status.contains("Invisible columns are read: secret, token"), "{driver}: {status}");
        // The rows of that run come; choosing again leaves them out.
        answer(&mut h, &["id", "name", "secret", "token"]);
        choose(&mut h);
        assert_eq!(reads(&h.sent()), ["SELECT * FROM `shop`.`users`"], "{driver}");
        let status = said(&mut h);
        assert!(status.contains("Invisible columns are left out"), "{driver}: {status}");
    }
}

/// Before the table's keys are read, nothing says which columns are invisible: the choice is
/// not offered (said), and the tab reads `SELECT *`.
#[test]
fn without_the_keys_the_choice_waits_and_nothing_else_is_read() {
    let mut h = open("mysql", Lang::En);
    let before = h.sent();
    choose(&mut h);
    assert!(reads(&h.sent()).is_empty(), "nothing runs: {before:?}");
    let status = said(&mut h);
    assert!(status.contains("not read yet"), "{status}");
}

/// A table without invisible columns: nothing to choose, said.
#[test]
fn a_table_without_invisible_columns_has_nothing_to_choose() {
    let mut h = open("mariadb", Lang::En);
    keys(&mut h, &["id", "name"], &[]);
    answer(&mut h, &["id", "name"]);
    choose(&mut h);
    assert!(reads(&h.sent()).is_empty());
    let status = said(&mut h);
    assert!(status.contains("This table has no invisible columns"), "{status}");
}

/// PostgreSQL has no invisible column, and SQLite's hidden ones are not read: each says why,
/// and nothing runs.
#[test]
fn postgresql_and_sqlite_say_why_not() {
    for (driver, why) in
        [("postgres", "the engine has no such thing"), ("sqlite", "datarig does not do this on this engine")]
    {
        let mut h = open(driver, Lang::En);
        h.sent();
        choose(&mut h);
        assert!(reads(&h.sent()).is_empty(), "{driver}");
        let status = said(&mut h);
        assert!(status.contains(why), "{driver}: {status}");
    }
}

/// The choice is kept per table in the state directory: a table chosen there reads its
/// invisible columns from its first run on, which waits for the table's keys; another table
/// does not.
#[test]
fn the_choice_is_kept_per_table() {
    let dir = std::env::temp_dir().join(format!("datarig-invisible-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let mut h = open_with("mysql", Lang::En, Some(&dir));
        keys(&mut h, &["id", "secret"], &["secret"]);
        answer(&mut h, &["id"]);
        choose(&mut h);
        assert_eq!(reads(&h.sent()), ["SELECT *, `secret` FROM `shop`.`users`"]);
        h.app.flush_table_view();
        let text = std::fs::read_to_string(dir.join(datarig_core::table_view::FILE)).unwrap();
        assert!(text.contains("table = \"users\"") && text.contains("invisible = true"), "{text}");
    }
    let mut h = open_with("mysql", Lang::En, Some(&dir));
    let mut sent = keys(&mut h, &["id", "secret"], &["secret"]);
    // The run waited for the keys: its session opens now.
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Connected);
    sent.append(&mut h.sent());
    assert_eq!(reads(&sent), ["SELECT *, `secret` FROM `shop`.`users`"], "chosen after a restart");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The active tab copied (`tab.duplicate`): its keys come (`columns`, those in `invisible`
/// left out of `SELECT *`), its session opens and its first run is answered with `shown`. The
/// statements it read.
fn duplicate(h: &mut Harness, columns: &[&str], invisible: &[&str], shown: &[&str]) -> Vec<String> {
    h.app.dispatch(datarig_tui::app::action::Action::DuplicateTab);
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::Language(Language::Sql(Dialect::MySql(MySqlMode::default()))));
    let mut sent = keys(h, columns, invisible);
    h.tab_db(index, DbEvent::Connected);
    sent.append(&mut h.sent());
    answer(h, shown);
    reads(&sent)
}

/// The choice belongs to the tab: chosen in the second tab of a table, only that tab reads its
/// rows again with the invisible columns; the first tab is not run, and its next run still
/// reads `SELECT *`. A copy starts with the choice of the tab it copies, and each tab's choice
/// is what the workspace keeps for it.
#[test]
fn the_choice_is_the_tabs_own() {
    use datarig_tui::app::action::Action;
    let mut h = open("mysql", Lang::En);
    keys(&mut h, &["id", "secret"], &["secret"]);
    answer(&mut h, &["id"]);
    let first = h.app.tab().id;
    assert_eq!(duplicate(&mut h, &["id", "secret"], &["secret"], &["id"]), ["SELECT * FROM `shop`.`users`"]);
    let second = h.app.tab().id;
    choose(&mut h);
    assert_eq!(reads(&h.sent()), ["SELECT *, `secret` FROM `shop`.`users`"], "the second tab only");
    answer(&mut h, &["id", "secret"]);
    let position = |h: &Harness, id| h.app.tabs.iter().position(|t| t.id == id).unwrap();
    let n = position(&h, first);
    h.app.dispatch(Action::GotoTab(u8::try_from(n + 1).unwrap()));
    assert!(reads(&h.sent()).is_empty(), "the first tab is not run again");
    h.ctrl('e');
    assert_eq!(reads(&h.sent()), ["SELECT * FROM `shop`.`users`"], "the first tab's choice is its own");
    answer(&mut h, &["id"]);
    // A copy of the second tab reads them from its first run, which waits for its keys.
    let n = position(&h, second);
    h.app.dispatch(Action::GotoTab(u8::try_from(n + 1).unwrap()));
    let copied = duplicate(&mut h, &["id", "secret"], &["secret"], &["id", "secret"]);
    assert_eq!(copied, ["SELECT *, `secret` FROM `shop`.`users`"], "the source tab's choice");
    let third = h.app.tab().id;
    let ws = h.app.workspace_state();
    let kept = |id| ws.tabs[position(&h, id)].invisible;
    assert_eq!((kept(first), kept(second), kept(third)), (Some(false), Some(true), Some(true)));
}

/// The table's structure as the metadata session reads it: `columns` (integers) keyed by `id`,
/// those in `invisible` left out of `SELECT *`.
fn structure(columns: &[&str], invisible: &[&str]) -> TableStructure {
    let mut s = TableStructure::new(RelationKind::Table);
    s.columns = columns
        .iter()
        .map(|name| StructureColumn {
            name: (*name).into(),
            type_name: "int".into(),
            not_null: *name == "id",
            default: None,
            fill: ColumnFill::Default,
            enum_labels: Vec::new(),
            collation: None,
            invisible: invisible.contains(name),
            base_type: None,
            money: None,
            unpadded: false,
            inherited_default: None,
            reads: Default::default(),
        })
        .collect();
    s.primary_key =
        Some(KeyConstraint { name: "PRIMARY".into(), columns: vec!["id".into()], definition: String::new() });
    s
}

/// The active tab's run answered with a first page of rows of `columns`, the server holding more
/// (its statement let go first).
fn first_page(h: &mut Harness, columns: &[&str]) {
    let index = h.app.tabs.active_index();
    let id = h.app.tab().exec.query_id;
    let metas = columns.iter().map(|n| ColumnMeta::new((*n).into(), "int".into(), ValueKind::Integer, None)).collect();
    let rows = (1..=10).map(|i| columns.iter().map(|_| Some(i.to_string())).collect()).collect();
    // A MySQL session lets the statement go before the page, as when it keeps no rows open.
    h.tab_db(index, DbEvent::Released { id });
    h.tab_db(index, DbEvent::Page { id, columns: Some(metas), rows, more: true, elapsed: Duration::ZERO });
    h.sent();
}

/// Every row of the active tab exported to a file named `name`, the table's structure `s`: the
/// first statement the export sends, and its guard.
fn export_first(h: &mut Harness, name: &str, s: TableStructure) -> (String, ExportGuard) {
    let path = std::env::temp_dir().join(format!("datarig-invisible-export-{}-{name}.csv", std::process::id()));
    let _ = std::fs::remove_file(&path);
    h.command(&format!("export {}", path.display()));
    h.meta_db("local-my", DbEvent::Structure { schema: "shop".into(), table: "users".into(), result: Ok(Box::new(s)) });
    assert_eq!(h.overlay_kind(), None, "{name}: an export of the table's own read asks nothing");
    let start = std::time::Instant::now();
    loop {
        let sent = h.sent().into_iter().find_map(|c| match c {
            DbCommand::Export { sql, guard, .. } => Some((sql, guard)),
            _ => None,
        });
        if let Some(sent) = sent {
            return sent;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{name}: no export was sent: {}", said(h));
        h.app.pump_exports(Duration::from_millis(50));
    }
}

/// Every row of a table tab is exported by the table's key, in chunks, whether its invisible
/// columns are chosen or not: the result is compared with the table's visible columns (then the
/// chosen ones), never with a column `SELECT *` leaves out.
#[test]
fn an_export_reads_the_table_by_its_key_with_or_without_its_invisible_columns() {
    for driver in ["mysql", "mariadb"] {
        let s = structure(&["id", "secret", "name"], &["secret"]);
        let mut h = open(driver, Lang::En);
        keys(&mut h, &["id", "secret", "name"], &["secret"]);
        first_page(&mut h, &["id", "name"]);
        let plain = export_first(&mut h, &format!("{driver}-plain"), s.clone());
        let want = "SELECT * FROM `shop`.`users` ORDER BY `id` LIMIT 10000";
        assert_eq!(plain, (want.to_string(), ExportGuard::Keyset), "{driver}: not chosen");

        let mut h = open(driver, Lang::En);
        keys(&mut h, &["id", "secret", "name"], &["secret"]);
        answer(&mut h, &["id", "name"]);
        choose(&mut h);
        first_page(&mut h, &["id", "name", "secret"]);
        let chosen = export_first(&mut h, &format!("{driver}-chosen"), s);
        let want = "SELECT *, `secret` FROM `shop`.`users` ORDER BY `id` LIMIT 10000";
        assert_eq!(chosen, (want.to_string(), ExportGuard::Keyset), "{driver}: chosen");
    }
}
