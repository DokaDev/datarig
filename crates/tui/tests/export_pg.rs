//! Exports end to end against a real PostgreSQL (`DATARIG_TEST_PG_URL`): the app, the tab's
//! session and the writer, into files in a scratch folder. Every row of a result past its first
//! page streams from the session; a table tab is read in chunks by its key; a read-only
//! environment asks first and then exports; the explorer exports several tables as table tabs
//! do. Tables are `public.zz_export_app_*` of this process, or in a schema
//! `zz_exptab_*_<pid>` of its own.

#[allow(dead_code)]
#[path = "../../drivers/postgres/tests/pg_clean/mod.rs"]
mod pg_clean;

use datarig_core::config::Config;
use datarig_core::export::tables::Kind;
use datarig_core::policy::Policy;
use datarig_core::profile::ConnectionConfig;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::export::{ExportFormat, TableState, TablesRequest, TablesTarget};
use datarig_tui::app::tabs::TableRef;
use datarig_tui::app::{App, AppEvent, Startup};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn pg_url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_PG_URL") {
        Ok(u) if !u.is_empty() => {
            pg_clean::sweep_stale(&u);
            pg_clean::hold_slot();
            Some(u)
        }
        _ => {
            if std::env::var("DATARIG_REQUIRE_PG").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_PG_URL must be set when DATARIG_REQUIRE_PG=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set DATARIG_TEST_PG_URL");
            None
        }
    }
}

/// Drops a table on a fresh connection when the test ends.
struct TableGuard(String, String);

impl Drop for TableGuard {
    fn drop(&mut self) {
        let _ = pg_clean::run_fresh(&self.0, &format!("DROP TABLE IF EXISTS {}", self.1));
    }
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-export-pg-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn app(url: &str, tag: &str, policy: Option<&str>) -> (App, UnboundedReceiver<AppEvent>) {
    let d = datarig_core::profile::dsn::parse(url).expect("a postgres:// URL");
    let p = ConnectionConfig {
        name: "it-pg".into(),
        host: d.host.clone(),
        port: d.port.unwrap_or(5432),
        user: d.user.clone(),
        password: String::new(),
        database: d.database.clone(),
        sslmode: "disable".into(),
        policy: policy.map(str::to_string),
        ..ConnectionConfig::test_db()
    };
    let store = Arc::new(MemoryStore::new());
    store.set(&p.id.account(), &d.password.unwrap_or_default()).unwrap();
    let mut cfg = Config { connections: vec![p], ..Config::default() };
    cfg.policies.insert("it-ro", Policy { read_only: true, ..Policy::default() });
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    app.set_instance_tag(tag);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = app.profiles[0].id;
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 15, |a| a.conns.is_connected(id)).await;
    (app, rx)
}

/// Events and timers as the binary's loop takes them, until `done` holds.
async fn pump(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, secs: u64, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(app) {
        let now = Instant::now();
        assert!(now < deadline, "timed out after {secs}s (status {:?})", app.tab().status);
        let until = app.next_tick(now).map_or(deadline, |t| t.min(deadline));
        match tokio::time::timeout(until.saturating_duration_since(now), rx.recv()).await {
            Ok(Some(ev)) => app.on_app_event(ev),
            Ok(None) => panic!("event channel closed"),
            Err(_) => app.on_tick(Instant::now()),
        }
    }
}

fn status(app: &App) -> String {
    app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default()
}

async fn run(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, sql: &str) {
    app.run(vec![sql.to_string()]);
    pump(app, rx, 20, |a| a.tab().exec.running.is_none()).await;
}

async fn export(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, arg: &str) {
    let req = app.export_request(arg).unwrap();
    app.start_export(req);
    let id = app.tab().id;
    pump(app, rx, 60, |a| !a.exporting(id)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_row_of_a_result_goes_to_the_file() {
    let Some(url) = pg_url("every_row_of_a_result_goes_to_the_file") else { return };
    let t = format!("public.zz_export_app_all_{}", std::process::id());
    let _g = TableGuard(url.clone(), t.clone());
    pg_clean::run_fresh(
        &url,
        &format!("CREATE TABLE {t} AS SELECT g AS id, chr(54620) || g AS v FROM generate_series(1, 30000) g"),
    )
    .unwrap();
    let dir = scratch("all");
    let (mut app, mut rx) = app(&url, &format!("exa{}", std::process::id()), None).await;
    run(&mut app, &mut rx, &format!("SELECT * FROM {t} ORDER BY id")).await;
    let path = dir.join("all.csv");
    export(&mut app, &mut rx, &format!("all {}", path.display())).await;
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 30_001, "{}", status(&app));
    assert_eq!(lines[0], "id,v");
    assert_eq!(lines[30_000], "30000,\u{d55c}30000");
    assert!(status(&app).starts_with("Exported 30,000 rows to "), "{}", status(&app));
    assert!(app.tab().exec.running.is_none());
    // The tab's session goes on.
    run(&mut app, &mut rx, "SELECT 7").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_table_tab_exports_by_its_key() {
    let Some(url) = pg_url("a_table_tab_exports_by_its_key") else { return };
    let name = format!("zz_export_app_key_{}", std::process::id());
    let t = format!("public.{name}");
    let _g = TableGuard(url.clone(), t.clone());
    pg_clean::run_fresh(&url, &format!("CREATE TABLE {t} (id int PRIMARY KEY, v text)")).unwrap();
    // Rows written in the reverse of key order: a single SELECT * would read them so, the key's
    // chunks read them in key order.
    pg_clean::run_fresh(&url, &format!("INSERT INTO {t} SELECT g, 'r' || g FROM generate_series(25000, 1, -1) g"))
        .unwrap();
    let dir = scratch("key");
    let (mut app, mut rx) = app(&url, &format!("exk{}", std::process::id()), None).await;
    let table = TableRef { schema: "public".into(), name: name.clone() };
    let sql = table.query(datarig_core::sql::dialect::Dialect::Postgres);
    app.tab_mut().doc.table = Some(table);
    run(&mut app, &mut rx, &sql).await;
    let path = dir.join("key.jsonl");
    export(&mut app, &mut rx, &format!("{}", path.display())).await;
    let text = std::fs::read_to_string(&path).unwrap();
    let ids: Vec<i64> =
        text.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["id"].as_i64().unwrap()).collect();
    assert_eq!(ids.len(), 25_000, "{}", status(&app));
    assert!(ids.iter().enumerate().all(|(i, id)| *id == i as i64 + 1), "every row once, in key order");
    let notes: Vec<String> = app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string()).collect();
    assert!(notes.iter().any(|n| n.starts_with("Exported 25,000 rows")), "{notes:?}");
    assert!(notes.iter().any(|n| n.starts_with("Reads the table in chunks by its key")), "{notes:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_environment_asks_then_exports() {
    let Some(url) = pg_url("a_read_only_environment_asks_then_exports") else { return };
    let dir = scratch("ro");
    let (mut app, mut rx) = app(&url, &format!("exr{}", std::process::id()), Some("it-ro")).await;
    run(&mut app, &mut rx, "SELECT g FROM generate_series(1, 2000) g").await;
    let path = dir.join("ro.md");
    let req = app.export_request(&format!("all {}", path.display())).unwrap();
    app.start_export(req);
    assert!(app.overlays.confirm().is_some(), "a read-only environment asks first");
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    let id = app.tab().id;
    pump(&mut app, &mut rx, 60, |a| !a.exporting(id)).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2_002, "{}", status(&app));
}

/// Drops a schema and what is in it on a fresh connection when the test ends.
struct SchemaGuard(String, String);

impl Drop for SchemaGuard {
    fn drop(&mut self) {
        let _ = pg_clean::run_fresh(&self.0, &format!("DROP SCHEMA IF EXISTS {} CASCADE", self.1));
    }
}

/// A schema `zz_exptab_<what>_<pid>` with a table keyed by `id` (`zz_k`, its rows written in
/// the reverse of key order), one without any key (`zz_n`), a view over the first (`zz_v`) and a
/// table split into two partitions (`zz_p`), of more rows than a page.
fn tables_schema(url: &str, what: &str) -> (SchemaGuard, String) {
    let s = format!("zz_exptab_{what}_{}", std::process::id());
    let guard = SchemaGuard(url.to_string(), s.clone());
    let rows = "SELECT g, CASE WHEN g % 7 = 0 THEN NULL ELSE chr(54620) || ', \"' || g END, g * 1.25, \
                timestamptz '2026-01-01 00:00:00+00' + g * interval '1 minute', g % 2 = 0 \
                FROM generate_series(1200, 1, -1) g";
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.zz_k (id int PRIMARY KEY, v text, n numeric(10,2), at timestamptz, ok boolean)"),
        format!("INSERT INTO {s}.zz_k {rows}"),
        format!("CREATE TABLE {s}.zz_n (id int, v text, n numeric(10,2), at timestamptz, ok boolean)"),
        format!("INSERT INTO {s}.zz_n {rows}"),
        format!("CREATE VIEW {s}.zz_v AS SELECT * FROM {s}.zz_k WHERE id % 3 = 0"),
        format!("CREATE TABLE {s}.zz_p (id int, part int, PRIMARY KEY (id, part)) PARTITION BY LIST (part)"),
        format!("CREATE TABLE {s}.zz_p1 PARTITION OF {s}.zz_p FOR VALUES IN (1)"),
        format!("CREATE TABLE {s}.zz_p2 PARTITION OF {s}.zz_p FOR VALUES IN (2)"),
        format!("INSERT INTO {s}.zz_p SELECT g, 1 + g % 2 FROM generate_series(1, 900) g"),
    ] {
        pg_clean::run_fresh(url, &sql).unwrap();
    }
    (guard, s)
}

/// The explorer's export of `tables` of `schema` as `format` into folder `out`, to its end.
async fn export_tables(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    schema: &str,
    tables: &[(&str, Kind)],
    format: ExportFormat,
    out: &std::path::Path,
) {
    let req = TablesRequest {
        profile: app.profiles[0].id,
        database: None,
        schema: schema.into(),
        tables: tables.iter().map(|(n, k)| (n.to_string(), k.clone())).collect(),
        format,
        csv: Default::default(),
        target: TablesTarget::Folder(out.to_path_buf()),
        replace: Default::default(),
        // The views are agreed to (the question the explorer asks).
        confirmed: true,
    };
    app.start_tables_export(req).unwrap();
    pump(app, rx, 90, |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
}

/// What a table tab of `schema.name` writes when it exports every row as `format` to `path`.
async fn tab_file(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    schema: &str,
    name: &str,
    format: &str,
    path: &std::path::Path,
) -> Vec<u8> {
    let table = TableRef { schema: schema.into(), name: name.into() };
    let sql = table.query(datarig_core::sql::dialect::Dialect::Postgres);
    app.tab_mut().doc.table = Some(table);
    run(app, rx, &sql).await;
    export(app, rx, &format!("{format} all {}", path.display())).await;
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e} ({})", path.display(), status(app)))
}

fn states(app: &App) -> Vec<TableState> {
    app.tables_export().map(|j| j.tables.iter().map(|t| t.state.clone()).collect()).unwrap_or_default()
}

/// A table with a key, one without, and a view, exported from the explorer as CSV and as
/// Parquet: each file is byte for byte the file a table tab's export of every row writes; a
/// partitioned table's file holds the rows of both its partitions.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_exports_tables_as_a_table_tab_does() {
    let Some(url) = pg_url("the_explorer_exports_tables_as_a_table_tab_does") else { return };
    let (_g, s) = tables_schema(&url, "same");
    let dir = scratch("tables");
    let (mut app, mut rx) = app(&url, &format!("ext{}", std::process::id()), None).await;
    let tables = [("zz_k", Kind::Table), ("zz_n", Kind::Table), ("zz_v", Kind::View)];
    for (format, name) in [(ExportFormat::Csv, "csv"), (ExportFormat::Parquet, "parquet")] {
        let out = dir.join(format!("job-{name}"));
        export_tables(&mut app, &mut rx, &s, &tables, format, &out).await;
        let job = app.tables_export().unwrap();
        assert_eq!(job.tables.iter().map(|t| t.keyset).collect::<Vec<_>>(), [Some(true), Some(false), Some(false)]);
        assert!(states(&app).iter().all(|t| matches!(t, TableState::Done { .. })), "{:?}", states(&app));
        for (table, _) in &tables {
            let job_file = std::fs::read(out.join(format!("{table}.{name}"))).unwrap();
            let tab = tab_file(&mut app, &mut rx, &s, table, name, &dir.join(format!("tab-{table}.{name}"))).await;
            assert!(job_file == tab, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    // As SQL the explorer writes what the tab does, too.
    for (format, name, tables) in
        [(ExportFormat::SqlInsert, "insert", &tables[..2]), (ExportFormat::SqlUpdate, "update", &tables[..1])]
    {
        let out = dir.join(format!("job-{name}"));
        export_tables(&mut app, &mut rx, &s, tables, format, &out).await;
        let job = app.tables_export().unwrap();
        assert!(job.tables.iter().all(|t| matches!(t.state, TableState::Done { .. })), "{:?}", job.tables[0].state);
        for (table, _) in tables {
            let job_file = std::fs::read(out.join(format!("{table}.sql"))).unwrap();
            let path = dir.join(format!("tab-{table}-{name}.sql"));
            let tab = tab_file(&mut app, &mut rx, &s, table, name, &path).await;
            assert!(!tab.is_empty() && job_file == tab, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    let csv = std::fs::read_to_string(dir.join("job-csv").join("zz_k.csv")).unwrap();
    assert_eq!(csv.lines().count(), 1_201);
    assert!(csv.lines().nth(1).unwrap().starts_with("1,"), "in key order");
    // A partitioned table: one file with the rows of both partitions.
    let out = dir.join("job-part");
    export_tables(&mut app, &mut rx, &s, &[("zz_p", Kind::Partitioned)], ExportFormat::Csv, &out).await;
    assert!(matches!(states(&app)[0], TableState::Done { rows: 900, .. }), "{:?}", states(&app));
    let parts = std::fs::read_to_string(out.join("zz_p.csv")).unwrap();
    assert_eq!(parts.lines().skip(1).filter(|l| l.ends_with(",1")).count(), 450);
    assert_eq!(parts.lines().skip(1).filter(|l| l.ends_with(",2")).count(), 450);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table another session holds `ACCESS EXCLUSIVE` fails as busy after the bounded wait, and
/// the next table is exported.
#[tokio::test(flavor = "multi_thread")]
async fn a_locked_table_fails_as_busy_and_the_next_one_is_exported() {
    let Some(url) = pg_url("a_locked_table_fails_as_busy_and_the_next_one_is_exported") else { return };
    let (_g, s) = tables_schema(&url, "lock");
    let dir = scratch("tables-lock");
    let (mut app, mut rx) = app(&url, &format!("exl{}", std::process::id()), None).await;
    // The tab's session holds the lock in its open transaction.
    app.run(vec!["BEGIN".into(), format!("LOCK TABLE {s}.zz_n IN ACCESS EXCLUSIVE MODE")]);
    pump(&mut app, &mut rx, 20, |a| a.tab().exec.running.is_none()).await;
    assert!(app.tab().exec.in_block, "{}", status(&app));
    let tables = [("zz_k", Kind::Table), ("zz_n", Kind::Table), ("zz_v", Kind::View)];
    let started = Instant::now();
    export_tables(&mut app, &mut rx, &s, &tables, ExportFormat::Csv, &dir.join("out")).await;
    let took = started.elapsed();
    let st = states(&app);
    assert!(matches!(st[0], TableState::Done { rows: 1_200, .. }), "{st:?}");
    assert!(
        matches!(&st[1], TableState::Failed { reason, partial: None, .. } if reason == "busy: another session holds a lock on it"),
        "{st:?}"
    );
    assert!(matches!(st[2], TableState::Done { rows: 400, .. }), "{st:?}");
    assert!(took >= Duration::from_millis(1_500) && took < Duration::from_secs(20), "{took:?}");
    run(&mut app, &mut rx, "ROLLBACK").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The explorer's export through its dialog: `Space r e` on a schema preselects its tables,
/// leaves the partitions of a ticked table out (read from the server as the dialog opens) and
/// not its view; Export writes a file per table in the folder picked.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_dialog_exports_a_schema() {
    use datarig_tui::app::Focus;
    use datarig_tui::app::explorer::RowKind;
    use datarig_tui::app::export::Parts;
    use datarig_tui::widgets::tree::{Children, Node, Structure};
    let Some(url) = pg_url("the_explorer_dialog_exports_a_schema") else { return };
    let (_g, s) = tables_schema(&url, "ui");
    let dir = scratch("tables-ui");
    let (mut app, mut rx) = app(&url, &format!("exu{}", std::process::id()), None).await;
    let id = app.profiles[0].id;
    let key = |app: &mut App, code: KeyCode| app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    let schema_row = |app: &App| {
        let tree = &app.conns.get(id).unwrap().tree;
        app.explorer_rows().iter().position(
            |r| matches!(r.kind, RowKind::Node(_, Node::Schema(i)) if tree.schemas.get(i).is_some_and(|x| x.name == s)),
        )
    };
    pump(&mut app, &mut rx, 15, |a| schema_row(a).is_some()).await;
    app.focus = Focus::Tree;
    let rows = app.explorer_rows();
    app.explorer.select(&rows, schema_row(&app).unwrap());
    key(&mut app, KeyCode::Char('l'));
    let listed = |a: &App| {
        let tree = &a.conns.get(id).unwrap().tree;
        tree.schemas.iter().any(|x| x.name == s && matches!(x.children, Children::Loaded { .. }))
    };
    pump(&mut app, &mut rx, 15, listed).await;
    for c in [' ', 'r', 'e'] {
        key(&mut app, KeyCode::Char(c));
    }
    let ready = |a: &App| {
        let Some(t) = a.overlays.export_form().and_then(|f| f.tables.as_deref()) else { return false };
        let tree = &a.conns.get(id).unwrap().tree;
        t.parts == Parts::Read
            && t.ticked().all(|e| {
                matches!(
                    tree.structures.get(&(s.clone(), e.name.clone())).map(|v| &v.structure),
                    Some(Structure::Loaded(_))
                )
            })
    };
    pump(&mut app, &mut rx, 15, ready).await;
    let t = app.overlays.export_form().unwrap().tables.as_deref().unwrap();
    let ticked: Vec<&str> = t.ticked().map(|e| e.name.as_str()).collect();
    assert_eq!(ticked, ["zz_k", "zz_n", "zz_p"], "the partitions and the view are not ticked");
    let out = dir.join("out");
    let f = app.overlays.export_form_mut().unwrap();
    f.set_path(&format!("{}/", out.display()));
    f.focus = datarig_tui::app::export_form::ExportField::Path;
    key(&mut app, KeyCode::Enter);
    pump(&mut app, &mut rx, 90, |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
    assert!(app.tables_progress_open(), "the dialog shows the summary");
    assert!(states(&app).iter().all(|t| matches!(t, TableState::Done { .. })), "{:?}", states(&app));
    let lines = |name: &str| std::fs::read_to_string(out.join(name)).unwrap().lines().count();
    assert_eq!((lines("zz_k.csv"), lines("zz_n.csv"), lines("zz_p.csv")), (1_201, 1_201, 901));
    assert!(!out.join("zz_p1.csv").exists(), "a partition's rows are in its table's file only");
    let _ = std::fs::remove_dir_all(&dir);
}
