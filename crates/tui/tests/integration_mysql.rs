//! A MySQL profile on a real server, driven through `App` like the binary does. Needs a MySQL
//! loaded with `dev/init-mysql/*.sql`: `DATARIG_TEST_MYSQL_URL` (e.g.
//! `mysql://datarig:datarig@127.0.0.1:53306/shop`) and, for the objects the tests make,
//! `DATARIG_TEST_MYSQL_ADMIN_URL` (e.g. `mysql://root:datarig-root@127.0.0.1:53306/`).
//! * unset locally  -> each test prints a visible `SKIPPED` line to stderr and returns;
//! * unset with `DATARIG_REQUIRE_MYSQL=1` (CI's `integration` job) -> the test fails.
//!
//! Every object a test makes is named `zz_it_…` and dropped again, also when the test fails.

use datarig_core::config::Config;
use datarig_core::driver::PagingMode;
use datarig_core::profile::{ConnectionConfig, ProfileId};
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_core::sql::dialect::{Dialect, Language};
use datarig_i18n::{Lang, Msg};
use datarig_tui::app::{App, AppEvent, Focus, Paging, Results, Startup};
use mysql_async::prelude::Queryable;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn env_url(var: &str, test: &str, example: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1") {
                panic!("{var} must be set when DATARIG_REQUIRE_MYSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set {var}={example}");
            None
        }
    }
}

#[path = "follow_live/mod.rs"]
mod follow_live;
#[path = "import_live/mod.rs"]
mod import_live;
#[path = "lost_live/mod.rs"]
mod lost_live;
#[path = "order_live/mod.rs"]
mod order_live;
#[path = "stored_live/mod.rs"]
mod stored_live;

/// The server's URL and an administrator's (root) URL.
fn urls(test: &str) -> Option<(String, String)> {
    let url = env_url("DATARIG_TEST_MYSQL_URL", test, "mysql://datarig:datarig@127.0.0.1:53306/shop")?;
    let admin = env_url("DATARIG_TEST_MYSQL_ADMIN_URL", test, "mysql://root:datarig-root@127.0.0.1:53306/")?;
    Some((url, admin))
}

/// A MySQL profile with the fields of `url` (its password goes to the store).
fn profile(url: &str) -> ConnectionConfig {
    let d = datarig_core::profile::dsn::parse(url).expect("a mysql:// URL");
    ConnectionConfig {
        name: "it-my".into(),
        driver: "mysql".into(),
        host: d.host.clone(),
        port: d.port.unwrap_or(3306),
        user: d.user.clone(),
        database: d.database.clone(),
        ..ConnectionConfig::default()
    }
}

/// An app with the one MySQL profile of `url` (under `policy`: `it-ro` read-only, `it-hold`
/// held results, `it-manual` manual commit, `it-rollback` manual commit with a `tx_idle_rollback`
/// of 10s and no warning), connected.
async fn app_on(url: &str, tag: &str, policy: Option<&str>) -> (App, UnboundedReceiver<AppEvent>) {
    use datarig_core::policy::Policy;
    let pw = datarig_core::profile::dsn::parse(url).unwrap().password.unwrap_or_default();
    let mut p = profile(url);
    p.policy = policy.map(str::to_string);
    let store = Arc::new(MemoryStore::new());
    store.set(&p.id.account(), &pw).unwrap();
    let mut cfg = Config { connections: vec![p], ..Config::default() };
    cfg.policies.insert("it-ro", Policy { read_only: true, ..Policy::default() });
    cfg.policies.insert("it-hold", Policy { paging: PagingMode::Hold, ..Policy::default() });
    let manual = Policy { commit: datarig_core::policy::CommitRule::Manual, ..Policy::default() };
    cfg.policies.insert("it-manual", manual.clone());
    let rollback = Policy { tx_idle_warning: None, tx_idle_rollback: Some(Duration::from_secs(10)), ..manual };
    cfg.policies.insert("it-rollback", rollback);
    // `it-small`, `it-small-hold`: a result keeps some 100 KB, in a file past 1,000 rows.
    let small = policy.is_some_and(|p| p.starts_with("it-small"));
    let limit = datarig_core::policy::SpillLimit(Some(100_000));
    cfg.policies.insert("it-small", Policy { spill_limit: Some(limit), ..Policy::default() });
    let held = Policy { spill_limit: Some(limit), paging: PagingMode::Hold, ..Policy::default() };
    cfg.policies.insert("it-small-hold", held);
    if small {
        cfg.result_window_rows = 1_000;
    }
    let mut app = App::new(&cfg, None, Lang::En);
    if small {
        let state = std::env::temp_dir().join(format!("datarig-it-{tag}"));
        app.set_paths(datarig_core::paths::Paths { data: None, state: Some(state) });
        app.whats_new_paused = true;
    }
    app.set_secret_store(store as Arc<dyn SecretStore>);
    app.set_instance_tag(tag);
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pump(&mut app, &mut rx, 15, |a| a.conns.is_connected(id)).await;
    (app, rx)
}

fn first(app: &App) -> ProfileId {
    app.profiles[0].id
}

/// Feed background events into the app until `done` (or fail after `secs`).
async fn pump(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, secs: u64, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(app) {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(ev)) => app.on_app_event(ev),
            Ok(None) => panic!("event channel closed"),
            Err(_) => panic!(
                "timed out after {secs}s (status {:?}, notices {:?}, said {:?})",
                app.status, app.notices, app.transient
            ),
        }
    }
}

fn idle(app: &App) -> bool {
    app.tab().exec.running.is_none() && !app.tab_busy(app.tab().id)
}

/// Run `sql` in the active tab (yes to a run confirmation) and wait until it ended.
async fn run(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, sql: &str) {
    app.run(vec![sql.to_string()]);
    if app.overlays.run_confirm().is_some() {
        press(app, 'y');
    }
    pump(app, rx, 30, idle).await;
}

fn press(app: &mut App, c: char) {
    let m = if c.is_ascii_uppercase() { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(c), m)));
}

/// The first cell of the first row the grid shows, and the rows fetched.
fn shown_page(app: &App) -> (Option<String>, usize) {
    let t = app.tab();
    let Results::Rows(rs) = &t.results else { return (None, 0) };
    let start = t.grid.window(rs.rows.len()).start;
    let first = match rs.cell(start, 0) {
        datarig_tui::widgets::grid::CellRef::Here(c) => c.clone(),
        _ => None,
    };
    (first, rs.rows.len())
}

/// The run's Messages, as the app words them.
fn notes(app: &App) -> Vec<String> {
    app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string()).collect()
}

/// Statements `sql` on a side connection (`{p}` is the test's tag); `undo` runs when the guard
/// drops, also when the test fails.
struct Made {
    admin: String,
    undo: Vec<String>,
}

impl Made {
    async fn make(admin: &str, sql: &[String], undo: &[String]) -> Made {
        let made = Made { admin: admin.to_string(), undo: undo.to_vec() };
        let mut c = side(admin).await;
        for s in &made.undo {
            c.query_drop(s.as_str()).await.unwrap();
        }
        for s in sql {
            c.query_drop(s.as_str()).await.unwrap();
        }
        c.disconnect().await.unwrap();
        made
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        let (admin, undo) = (self.admin.clone(), self.undo.clone());
        let what = undo.join("; ");
        let ended = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let mut c = side(&admin).await;
                // The server's own limit is a year: a table that a session still holds would keep the test for ever.
                let _ = c.query_drop("SET SESSION lock_wait_timeout = 60").await;
                for s in undo {
                    if let Err(e) = c.query_drop(s.as_str()).await {
                        let _ = writeln!(std::io::stderr(), "warning: {s}: {e}; held by {:?}", holders(&mut c).await);
                    }
                }
                let _ = c.disconnect().await;
            });
        })
        .join();
        if ended.is_err() {
            let _ = writeln!(std::io::stderr(), "warning: {what}: the cleanup connection failed");
        }
    }
}

/// The sessions that hold or wait for a table or a schema of the tests now, and what they run (MySQL's
/// `performance_schema`).
async fn holders(c: &mut mysql_async::Conn) -> Vec<String> {
    let sql = "SELECT CONCAT_WS(' ', t.processlist_id, t.processlist_command, t.processlist_state, m.lock_type, \
                                m.lock_status, m.object_schema, m.object_name, LEFT(t.processlist_info, 80)) \
               FROM performance_schema.metadata_locks m JOIN performance_schema.threads t ON t.thread_id = m.owner_thread_id \
               WHERE m.object_schema LIKE 'zz%' AND t.processlist_id <> CONNECTION_ID()";
    c.query(sql).await.unwrap_or_default()
}

async fn side(url: &str) -> mysql_async::Conn {
    let opts = mysql_async::OptsBuilder::from_opts(mysql_async::Opts::from_url(url).unwrap()).prefer_socket(false);
    mysql_async::Conn::new(opts).await.unwrap()
}

/// Whether the server is MariaDB, from its own version line (asked once per process).
async fn mariadb(url: &str) -> bool {
    static MARIADB: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(m) = MARIADB.get() {
        return *m;
    }
    let mut c = side(url).await;
    let line: String = c.query_first("SELECT VERSION()").await.unwrap().expect("a version");
    let _ = c.disconnect().await;
    *MARIADB.get_or_init(|| line.contains("MariaDB"))
}

/// The collation the seed gives `shop` (dev/init-mysql/01_schema.sql): `utf8mb4_0900_ai_ci`, or
/// on a MariaDB without it (10.11) the one CI's start-mariadb.sh loads the seed with.
async fn seed_collation(url: &str) -> String {
    let mut c = side(url).await;
    let name: String = c
        .query_first("SELECT DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = 'shop'")
        .await
        .unwrap()
        .expect("shop's collation");
    let _ = c.disconnect().await;
    name
}

/// A test of what MariaDB does not offer says so on stderr, with why.
fn not_on_mariadb(test: &str, reason: &str) {
    let _ = writeln!(std::io::stderr(), "MARIADB {test}: {reason}");
}

/// A table `shop.zz_it_<what>_<pid>` of `n` rows (`id` 1..=n).
async fn numbers(admin: &str, what: &str, n: u32) -> (Made, String) {
    let t = format!("shop.zz_it_{what}_{}", std::process::id());
    let made = Made::make(
        admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY)"),
            format!(
                "INSERT INTO {t} WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
                 SELECT g.n FROM (SELECT a.i + b.i * 100 + c.i * 10000 + 1 AS n FROM d a, d b, d c) g WHERE g.n <= {n}"
            ),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    (made, t)
}

/// The default: the first page holds nothing on the server; the next page runs the statement
/// again (said so), past the rows it has.
#[tokio::test(flavor = "multi_thread")]
async fn pages_are_not_held_and_the_next_one_runs_again() {
    let Some((url, admin)) = urls("pages_are_not_held_and_the_next_one_runs_again") else { return };
    let (_t, t) = numbers(&admin, "tuipages", 1234).await;
    let (mut app, mut rx) = app_on(&url, &format!("mp{}", std::process::id()), None).await;
    run(&mut app, &mut rx, &format!("SELECT id FROM {t} ORDER BY id")).await;
    assert_eq!(shown_page(&app), (Some("1".into()), 500));
    assert_eq!(app.tab().exec.paging, Paging::Released);
    app.focus = Focus::Results;
    press(&mut app, 'n');
    pump(&mut app, &mut rx, 15, idle).await;
    assert_eq!(shown_page(&app), (Some("501".into()), 1000));
    press(&mut app, 'n');
    pump(&mut app, &mut rx, 15, idle).await;
    assert_eq!(shown_page(&app), (Some("1001".into()), 1234));
    assert!(matches!(&app.tab().results, Results::Rows(rs) if !rs.more));
    // A statement whose rows change from run to run is not run again: its first page is all.
    run(&mut app, &mut rx, &format!("SELECT id, RAND() FROM {t}")).await;
    assert!(app.status.as_ref().is_some_and(|n| matches!(n.msg, Msg::ResultsFirstPageOnly { .. })), "{:?}", app.status);
}

/// A filter on a `TIMESTAMP` as the table filter writes it (the instant from UTC, converted to
/// the session's zone) is run again for the next page; once the session's zone changed, it is
/// not, and the reason is said.
#[tokio::test(flavor = "multi_thread")]
async fn a_timestamp_filter_pages_again_in_the_zone_its_rows_were_read_in() {
    let Some((url, admin)) = urls("a_timestamp_filter_pages_again_in_the_zone_its_rows_were_read_in") else {
        return;
    };
    let t = format!("shop.zz_it_tzpages_{}", std::process::id());
    let _t = Made::make(
        &admin,
        &[
            "SET time_zone = '+00:00'".to_string(),
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, placed_at TIMESTAMP NULL)"),
            format!(
                "INSERT INTO {t} WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
                 SELECT g.n, IF(g.n % 7 = 0, '2026-11-10 10:30:00', '2026-11-10 09:30:00') \
                 FROM (SELECT a.i + b.i * 100 + 1 AS n FROM d a, d b) g WHERE g.n <= 1234"
            ),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, &format!("mz{}", std::process::id()), None).await;
    run(&mut app, &mut rx, "SET time_zone = '+09:00'").await;
    let sql = format!(
        "SELECT id FROM {t} WHERE placed_at = CONVERT_TZ('2026-11-10 09:30:00', '+00:00', @@session.time_zone) \
         ORDER BY id"
    );
    run(&mut app, &mut rx, &sql).await;
    assert_eq!(shown_page(&app), (Some("1".into()), 500));
    assert_eq!(app.tab().exec.paging, Paging::Released);
    assert!(app.can_run_again(), "{:?}", app.status);
    app.focus = Focus::Results;
    press(&mut app, 'n');
    pump(&mut app, &mut rx, 15, idle).await;
    // 1058 rows match (every id but the multiples of 7): the 501st is id 584.
    assert_eq!(shown_page(&app), (Some("584".into()), 1000));
    // The session's zone changes: the rows stay, and the next page is not run again.
    run(&mut app, &mut rx, "SET time_zone = '+00:00'").await;
    // Its Messages are shown: back to the rows.
    app.tab_mut().exec.view = datarig_tui::app::tabs::ResultView::Rows;
    app.focus = Focus::Results;
    press(&mut app, 'n');
    pump(&mut app, &mut rx, 5, idle).await;
    assert_eq!(shown_page(&app), (Some("584".into()), 1000));
    let status = app.status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
    assert!(status.contains("it reads the session's time zone"), "{status}");
    // Back in the zone the rows were read in: the last page comes.
    run(&mut app, &mut rx, "SET time_zone = '+09:00'").await;
    // Its Messages are shown: back to the rows.
    app.tab_mut().exec.view = datarig_tui::app::tabs::ResultView::Rows;
    app.focus = Focus::Results;
    press(&mut app, 'n');
    pump(&mut app, &mut rx, 15, idle).await;
    assert!(matches!(&app.tab().results, Results::Rows(rs) if rs.rows.len() == 1058 && !rs.more));
}

/// `K` (#895) while a held result is still being read (MySQL and MariaDB cannot read beside it
/// on the tab's session): the peek reads on a session of its own, its title says so, and the
/// result goes on paging to its end.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_while_a_held_result_is_read_reads_on_a_session_of_its_own() {
    let Some((url, admin)) = urls("a_peek_while_a_held_result_is_read_reads_on_a_session_of_its_own") else { return };
    let (parent, child) =
        (format!("shop.zz_it_tuipeekp_{}", std::process::id()), format!("shop.zz_it_tuipeekc_{}", std::process::id()));
    let _made = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {parent} (id INT PRIMARY KEY, name VARCHAR(20))"),
            format!("INSERT INTO {parent} VALUES (1, 'one')"),
            format!("CREATE TABLE {child} (id INT PRIMARY KEY, p_id INT, FOREIGN KEY (p_id) REFERENCES {parent} (id))"),
            format!(
                "INSERT INTO {child} WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
                 SELECT g.n, 1 FROM (SELECT a.i + b.i * 100 + c.i * 10000 + 1 AS n FROM d a, d b, d c) g WHERE g.n <= 2500"
            ),
        ],
        &[format!("DROP TABLE IF EXISTS {child}"), format!("DROP TABLE IF EXISTS {parent}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, &format!("mk{}", std::process::id()), Some("it-hold")).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 10, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    app.run(vec![format!("SELECT id, p_id FROM {child} ORDER BY id")]);
    pump(&mut app, &mut rx, 30, |a| matches!(&a.tab().results, Results::Rows(rs) if !rs.rows.is_empty() && rs.more))
        .await;
    assert!(app.tab().exec.running.is_some_and(|r| r.fetch), "the next page on its way");
    app.focus = Focus::Results;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    term.draw(|f| datarig_tui::screens::draw(f, &mut app)).unwrap();
    press(&mut app, 'l');
    press(&mut app, 'K');
    let said = app.transient.as_ref().map(|(n, _)| n.render(&app.i18n).to_string()).unwrap_or_default();
    assert!(app.tab().peek.as_ref().is_some_and(|p| p.own_generation().is_some()), "on its own session: {said}");
    pump(&mut app, &mut rx, 30, |a| a.tab().peek.as_ref().is_some_and(|p| p.rows().is_some())).await;
    let p = app.tab().peek.as_ref().unwrap();
    assert!(p.own_read && p.own_generation().is_none(), "read on its own session, closed");
    let rows = p.rows().unwrap();
    assert_eq!(rows.rows.len(), 1);
    pump(&mut app, &mut rx, 30, |a| {
        idle(a) && matches!(&a.tab().results, Results::Rows(rs) if !rs.more && rs.rows.len() == 2500)
    })
    .await;
}

/// `paging = "hold"`: the app reads the result to its end at once (the statement and its
/// metadata locks end with it), page by page into its store.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_result_is_read_to_its_end_at_once() {
    let Some((url, admin)) = urls("a_held_result_is_read_to_its_end_at_once") else { return };
    let (_t, t) = numbers(&admin, "tuihold", 1234).await;
    let (mut app, mut rx) = app_on(&url, &format!("mh{}", std::process::id()), Some("it-hold")).await;
    app.run(vec![format!("SELECT id FROM {t} ORDER BY id")]);
    pump(&mut app, &mut rx, 30, |a| {
        idle(a) && matches!(&a.tab().results, Results::Rows(rs) if !rs.more && rs.rows.len() == 1234)
    })
    .await;
    assert_eq!(app.tab().exec.paging, Paging::None);
    assert_eq!(shown_page(&app), (Some("1".into()), 1234));
}

/// A read-only profile: the app refuses a write before it is sent, and the server refuses one
/// the text does not show (a view whose function writes).
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_profile_holds_in_the_app_and_on_the_server() {
    let Some((url, admin)) = urls("a_read_only_profile_holds_in_the_app_and_on_the_server") else { return };
    let p = std::process::id();
    let (t, f, v) = (format!("shop.zz_it_ro_{p}"), format!("shop.zz_it_ro_f_{p}"), format!("shop.zz_it_ro_v_{p}"));
    let _made = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY)"),
            format!("CREATE FUNCTION {f}() RETURNS INT DETERMINISTIC MODIFIES SQL DATA BEGIN INSERT INTO {t} VALUES (7); RETURN 1; END"),
            format!("CREATE SQL SECURITY INVOKER VIEW {v} AS SELECT {f}() AS x"),
        ],
        &[format!("DROP VIEW IF EXISTS {v}"), format!("DROP FUNCTION IF EXISTS {f}"), format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, &format!("mr{p}"), Some("it-ro")).await;
    app.run(vec![format!("INSERT INTO {t} VALUES (1)")]);
    assert!(app.tab().exec.running.is_none() && app.tab().exec.session.is_none(), "nothing was sent");
    assert!(matches!(app.status.as_ref().map(|n| &n.msg), Some(Msg::SafetyReadOnlyBlocked { .. })), "{:?}", app.status);
    run(&mut app, &mut rx, &format!("SELECT * FROM {v}")).await;
    let error = match &app.tab().results {
        Results::Error(e) => e.clone(),
        _ => panic!("the server refuses it: {:?}", app.status),
    };
    assert!(error.starts_with("ERROR 1792"), "{error}");
    let mut c = side(&admin).await;
    let n: u64 = c.query_first(format!("SELECT COUNT(*) FROM {t}")).await.unwrap().unwrap();
    c.disconnect().await.unwrap();
    assert_eq!(n, 0, "nothing was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_a_running_statement() {
    let Some((url, _)) = urls("a_cancel_stops_a_running_statement") else { return };
    let (mut app, mut rx) = app_on(&url, &format!("mc{}", std::process::id()), None).await;
    app.run(vec!["SELECT SLEEP(30)".into()]);
    pump(&mut app, &mut rx, 15, |a| a.tab().exec.session.is_some() && a.tab().exec.running.is_some()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t0 = Instant::now();
    app.cancel();
    pump(&mut app, &mut rx, 10, idle).await;
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    // MySQL answers an interrupted SLEEP with its row (1), or with the interruption.
    match &app.tab().results {
        Results::Cancelled => {}
        Results::Rows(_) => assert_eq!(shown_page(&app).0.as_deref(), Some("1")),
        _ => panic!("{:?}", app.status),
    }
}

/// What the server says beyond a statement's outcome, a statement that commits the open
/// transaction, and a changed sql mode, as the app shows them.
#[tokio::test(flavor = "multi_thread")]
async fn messages_say_what_mysql_did() {
    let Some((url, admin)) = urls("messages_say_what_mysql_did") else { return };
    let t = format!("shop.zz_it_msg_{}", std::process::id());
    let _made = Made::make(
        &admin,
        &[format!("CREATE TABLE {t} (id INT AUTO_INCREMENT PRIMARY KEY, v INT)")],
        &[format!("DROP TABLE IF EXISTS {t}_x"), format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, &format!("mm{}", std::process::id()), None).await;
    run(&mut app, &mut rx, &format!("INSERT INTO {t} (v) VALUES (1), (2)")).await;
    let n = notes(&app);
    assert!(n.iter().any(|m| m == "last insert id: 1"), "{n:?}");
    assert!(n.iter().any(|m| m.starts_with("the server says: Records: 2")), "{n:?}");
    run(&mut app, &mut rx, "SELECT 1 / 0").await;
    assert!(notes(&app).iter().any(|m| m == "1 warning: SHOW WARNINGS shows it"), "{:?}", notes(&app));
    run(&mut app, &mut rx, "BEGIN").await;
    pump(&mut app, &mut rx, 10, |a| a.tab().exec.user_tx()).await;
    run(&mut app, &mut rx, &format!("CREATE TABLE {t}_x (a INT)")).await;
    assert!(notes(&app).iter().any(|m| m.starts_with("statement 1 commits the open transaction")), "{:?}", notes(&app));
    pump(&mut app, &mut rx, 10, |a| !a.tab().exec.user_tx()).await;
    run(&mut app, &mut rx, "SET SESSION sql_mode = 'ANSI_QUOTES'").await;
    let tab = app.tab().id;
    assert!(matches!(app.tab_language(tab), Language::Sql(Dialect::MySql(m) | Dialect::MariaDb(m)) if m.ansi_quotes));
    assert_eq!(app.tab().editor.language(), app.tab_language(tab));
}

/// Ends the test's own sessions (`KILL` of the connections whose program name carries `tag`)
/// when the test ends, also when an assertion panics: a statement it left running goes with
/// them.
struct EndSessions {
    admin: String,
    tag: String,
}

impl Drop for EndSessions {
    fn drop(&mut self) {
        let (admin, tag) = (self.admin.clone(), self.tag.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let mut c = side(&admin).await;
                let ids: Vec<u64> = c
                    .exec(
                        "SELECT PROCESSLIST_ID FROM performance_schema.session_connect_attrs \
                         WHERE ATTR_NAME = 'program_name' AND ATTR_VALUE LIKE ?",
                        (format!("datarig-%-{tag}"),),
                    )
                    .await
                    .unwrap_or_default();
                for id in ids {
                    let _ = c.query_drop(format!("KILL {id}")).await;
                }
                let _ = c.disconnect().await;
            });
        })
        .join();
    }
}

/// Like [`pump`], with the app's clock ticking (its timers run) as the binary's loop does.
async fn pump_ticking(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, secs: u64, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(app) {
        assert!(Instant::now() < deadline, "timed out after {secs}s (status {:?})", app.status);
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            app.on_app_event(ev);
        }
        app.on_tick(Instant::now());
    }
}

/// A cancel the server takes whose statement then rolls back for long, saying nothing (a large
/// `UPDATE` in the user's transaction): the tab waits, says the server is still stopping the
/// statement, and keeps the session and the transaction, with what it did before.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_taken_by_a_long_rollback_keeps_the_tab_and_its_transaction() {
    let Some((url, admin)) = urls("a_cancel_taken_by_a_long_rollback_keeps_the_tab") else { return };
    let tag = format!("mroll{}", std::process::id());
    let t = format!("shop.zz_it_tuiroll_{}", std::process::id());
    let mut make = vec![format!("CREATE TABLE {t} (id INT PRIMARY KEY AUTO_INCREMENT, v INT, pad CHAR(100), KEY (v))")];
    for _ in 0..3 {
        make.push(format!("INSERT INTO {t} (v, pad) SELECT 0, 'x' FROM shop.events"));
    }
    make.push(format!("INSERT INTO {t} (v, pad) SELECT v, pad FROM {t}"));
    let _t = Made::make(&admin, &make, &[format!("DROP TABLE IF EXISTS {t}")]).await;
    // Dropped first: nothing of the test's keeps running past it.
    let _end = EndSessions { admin: admin.clone(), tag: tag.clone() };
    let (mut app, mut rx) = app_on(&url, &tag, None).await;
    run(&mut app, &mut rx, "BEGIN").await;
    run(&mut app, &mut rx, &format!("INSERT INTO {t} (v, pad) VALUES (-1, 'marker')")).await;
    assert!(app.tab().exec.tx_open);
    app.run(vec![format!("UPDATE {t} SET v = v + 1, pad = 'y'")]);
    if app.overlays.run_confirm().is_some() {
        press(&mut app, 'y');
    }
    // Long enough for its rollback to outlast the tab's old 5 s and the driver's 10 s.
    let until = Instant::now() + Duration::from_secs(15);
    pump_ticking(&mut app, &mut rx, 30, |_| Instant::now() >= until).await;
    assert!(app.tab().exec.running.is_some(), "the update still runs");
    let cancelled = Instant::now();
    app.cancel();
    let stopping = |a: &App| a.tab().exec.running.is_some_and(|r| r.stopping);
    pump_ticking(&mut app, &mut rx, 240, |a| a.tab().exec.running.is_none() || stopping(a)).await;
    let said = stopping(&app);
    pump_ticking(&mut app, &mut rx, 240, |a| a.tab().exec.running.is_none()).await;
    let waited = cancelled.elapsed();
    assert!(matches!(app.tab().results, Results::Cancelled), "{:?}", app.status);
    assert!(app.tab().exec.session.is_some(), "the session stays: {:?}", app.status);
    assert!(app.tab().exec.tx_open, "and so does the transaction");
    if waited > Duration::from_secs(7) {
        assert!(said, "a long wait says the server is still stopping the statement ({waited:?})");
    }
    run(&mut app, &mut rx, &format!("SELECT v FROM {t} WHERE pad = 'marker'")).await;
    assert_eq!(shown_page(&app).0.as_deref(), Some("-1"), "{:?}", app.status);
    run(&mut app, &mut rx, "ROLLBACK").await;
}

/// Manual commit on the real server: a plain read opens no transaction; the write opens one
/// that another session does not see into until `tx.commit`; `tx.rollback` undoes the next.
#[tokio::test(flavor = "multi_thread")]
async fn manual_commit_keeps_a_write_to_itself_until_it_is_committed() {
    use datarig_tui::app::action::Action;
    let Some((url, admin)) = urls("manual_commit_keeps_a_write_to_itself_until_it_is_committed") else { return };
    let (_t, t) = numbers(&admin, "tuimanual", 3).await;
    let (mut app, mut rx) = app_on(&url, &format!("mm{}", std::process::id()), Some("it-manual")).await;
    let mut other = side(&admin).await;
    let count = format!("SELECT COUNT(*) FROM {t}");
    run(&mut app, &mut rx, &format!("SELECT * FROM {t}")).await;
    assert!(!app.tab().exec.user_tx(), "a plain read opens nothing");
    run(&mut app, &mut rx, &format!("INSERT INTO {t} VALUES (10), (11)")).await;
    pump(&mut app, &mut rx, 10, |a| a.tab().exec.user_tx()).await;
    let tx = app.tab().exec.tx.clone().expect("the open transaction");
    assert_eq!((tx.manual, tx.changes, tx.rows), (true, 1, 2));
    let seen: i64 = other.query_first(count.as_str()).await.unwrap().unwrap();
    assert_eq!(seen, 3, "not visible to another session");
    app.dispatch(Action::TxCommit);
    pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id) && !a.tab().exec.user_tx()).await;
    assert!(matches!(app.status.as_ref().map(|n| &n.msg), Some(Msg::TxCommitted { count: 1, .. })), "{:?}", app.status);
    let seen: i64 = other.query_first(count.as_str()).await.unwrap().unwrap();
    assert_eq!(seen, 5);
    run(&mut app, &mut rx, &format!("DELETE FROM {t}")).await;
    pump(&mut app, &mut rx, 10, |a| a.tab().exec.user_tx()).await;
    app.dispatch(Action::TxRollback);
    pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id) && !a.tab().exec.user_tx()).await;
    let seen: i64 = other.query_first(count.as_str()).await.unwrap().unwrap();
    assert_eq!(seen, 5, "rolled back");
    other.disconnect().await.unwrap();
}

/// A procedure that ends the open transaction and begins another, and returns rows: its first page may come before the
/// news of it. Neither number counts the procedure itself among the changes before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_procedure_with_rows_that_begins_again_is_no_change_before_it() {
    let Some((_, admin)) = urls("a_procedure_with_rows_that_begins_again_is_no_change_before_it") else { return };
    let db = format!("zz_it_again_{}", std::process::id());
    let _db = Made { admin: admin.clone(), undo: vec![format!("DROP DATABASE IF EXISTS {db}")] };
    let mut a = side(&admin).await;
    let again = format!("COMMIT; START TRANSACTION; INSERT INTO {db}.t VALUES (3);");
    let bodies = [
        again.clone(),
        format!("{again} SELECT 1 AS a;"),
        format!("SELECT 1 AS a; {again}"),
        format!("SELECT 1 AS a; {again} SELECT 2 AS b;"),
    ];
    a.query_drop(format!("CREATE DATABASE {db}")).await.unwrap();
    a.query_drop(format!("CREATE TABLE {db}.t (id INT)")).await.unwrap();
    for (k, body) in bodies.iter().enumerate() {
        a.query_drop(format!("CREATE PROCEDURE {db}.p{k}() BEGIN {body} END")).await.unwrap();
    }
    a.disconnect().await.unwrap();
    // Closed before the database is dropped.
    let (mut app, mut rx) = app_on(&admin, &format!("ag{}", std::process::id()), None).await;
    for (k, body) in bodies.iter().enumerate() {
        run(&mut app, &mut rx, "START TRANSACTION").await;
        for n in [1, 2] {
            run(&mut app, &mut rx, &format!("INSERT INTO {db}.t VALUES ({n})")).await;
        }
        run(&mut app, &mut rx, &format!("CALL {db}.p{k}()")).await;
        pump(&mut app, &mut rx, 10, |a| a.tab().exec.user_tx() && a.tab().exec.tx.as_ref().is_some_and(|x| x.part))
            .await;
        let said: Vec<String> = app.tab().exec.run.notes.iter().map(|n| app.i18n.msg(&n.msg).to_string()).collect();
        assert!(said.iter().any(|s| s.contains("committed the 2 changes before it")), "{body}: {said:?}");
        let bar = app.tx_status().unwrap_or_default();
        assert!(bar.contains("1 statement") && bar.contains("changes not counted"), "{body}: {bar}");
        run(&mut app, &mut rx, "ROLLBACK").await;
        pump(&mut app, &mut rx, 10, |a| !a.tab().exec.user_tx()).await;
    }
}

/// `tx_idle_rollback` on the real server: once a transaction opened for manual commit sat idle
/// that long (here the wall clock jumps, as after a sleep), the app rolls it back on its own
/// session, which stays: its row lock is free for another session, the row is as it was, and the
/// next run goes on the same connection.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_manual_transaction_is_rolled_back_and_its_session_stays() {
    let Some((url, admin)) = urls("an_idle_manual_transaction_is_rolled_back_and_its_session_stays") else { return };
    let (_t, t) = numbers(&admin, "tuirollback", 3).await;
    let (mut app, mut rx) = app_on(&url, &format!("rb{}", std::process::id()), Some("it-rollback")).await;
    run(&mut app, &mut rx, "SELECT CONNECTION_ID()").await;
    let connection = shown_page(&app).0.expect("the session's id");
    run(&mut app, &mut rx, &format!("UPDATE {t} SET id = 100 WHERE id = 1")).await;
    pump(&mut app, &mut rx, 10, |a| a.tab().exec.user_tx()).await;
    assert!(app.tab().exec.tx.as_ref().is_some_and(|x| x.manual));
    let later = std::time::SystemTime::now() + Duration::from_secs(60);
    app.set_wall_clock(Arc::new(move || later));
    app.on_tick(app.now());
    assert_eq!(app.status.as_ref().map(|n| n.msg.clone()), Some(Msg::TxIdleRollingBack { time: "10s".into() }));
    pump(&mut app, &mut rx, 10, |a| !a.tab_busy(a.tab().id) && !a.tab().exec.user_tx()).await;
    let done = Msg::TxIdleRolledBack { count: 1, time: "10s".into() };
    assert_eq!(app.status.as_ref().map(|n| n.msg.clone()), Some(done));
    assert!(app.tab().exec.session.is_some(), "the session stays");
    assert_eq!(app.tx_status(), None);
    // Another session gets the row lock and sees the row as it was (rolled back).
    let mut other = side(&admin).await;
    other.query_drop("SET SESSION innodb_lock_wait_timeout = 10").await.unwrap();
    other.query_drop("START TRANSACTION").await.unwrap();
    let id: Option<i64> = other.query_first(format!("SELECT id FROM {t} WHERE id = 1 FOR UPDATE")).await.unwrap();
    assert_eq!(id, Some(1), "rolled back, and the lock is free");
    other.query_drop("ROLLBACK").await.unwrap();
    other.disconnect().await.unwrap();
    // The next run goes on the same connection, outside any transaction.
    run(&mut app, &mut rx, &format!("SELECT COUNT(*) FROM {t} WHERE id = 100")).await;
    assert_eq!(shown_page(&app).0.as_deref(), Some("0"), "{:?}", app.status);
    run(&mut app, &mut rx, "SELECT CONNECTION_ID()").await;
    assert_eq!(shown_page(&app).0, Some(connection), "the same connection");
    assert!(!app.tab().exec.user_tx());
}

/// The explain actions on a real server: `EXPLAIN FORMAT=TREE` and `EXPLAIN ANALYZE FORMAT=TREE`
/// of the statement under the cursor come back as a plan in the Plan tab, the raw view being the
/// server's text.
#[tokio::test(flavor = "multi_thread")]
async fn the_explain_actions_show_mysqls_tree_as_a_plan() {
    let Some((url, _)) = urls("the_explain_actions_show_mysqls_tree_as_a_plan") else { return };
    let (mut app, mut rx) = app_on(&url, &format!("mx{}", std::process::id()), None).await;
    let sql = "SELECT u.id, COUNT(*) FROM users u JOIN orders o ON o.user_id = u.id GROUP BY u.id ORDER BY 2 DESC;";
    if mariadb(&url).await {
        // The session said its JSON plans by the time it said it is connected: the plan action
        // asks `EXPLAIN FORMAT=JSON` and shows a plan; with `ANALYZE`, `ANALYZE FORMAT=JSON` and
        // its measured plan.
        let id = first(&app);
        let json = datarig_core::driver::ExplainFormat::MariaDbJson;
        assert_eq!(app.conns.get(id).unwrap().explain, Some(Some(json)));
        let mut editor = datarig_tui::widgets::editor::Editor::new(sql);
        editor.set_language(app.tab_language(app.tab().id));
        app.tab_mut().editor = editor;
        app.focus = Focus::Editor;
        for c in " ex".chars() {
            press(&mut app, c);
        }
        pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.plan.is_some()).await;
        let t = app.tab();
        assert_eq!(t.exec.view, datarig_tui::app::tabs::ResultView::Plan, "{:?}", app.status);
        let p = t.exec.plan.as_ref().unwrap();
        assert!(!p.plan.analyzed && p.plan.nodes.len() > 2, "{:?}", p.plan.nodes);
        let sent = t.exec.run.statements.last().map(|s| s.sql.clone()).unwrap_or_default();
        assert!(sent.starts_with("EXPLAIN FORMAT=JSON SELECT"), "{sent}");
        app.focus = Focus::Editor;
        for c in " ea".chars() {
            press(&mut app, c);
        }
        pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.plan.as_ref().is_some_and(|p| p.plan.analyzed)).await;
        let t = app.tab();
        assert_eq!(t.exec.view, datarig_tui::app::tabs::ResultView::Plan, "{:?}", app.status);
        let p = t.exec.plan.as_ref().unwrap();
        assert!(p.plan.nodes.iter().any(|n| n.actual.is_some()), "measured: {:?}", p.plan.nodes);
        let last = t.exec.run.statements.last().map(|s| s.sql.clone()).unwrap_or_default();
        assert!(last.starts_with("ANALYZE FORMAT=JSON SELECT"), "{last}");
        not_on_mariadb("the_explain_actions_show_mysqls_tree_as_a_plan", "its JSON plans, not the tree");
        return;
    }
    for (keys, analyzed) in [(" ex", false), (" ea", true)] {
        let mut editor = datarig_tui::widgets::editor::Editor::new(sql);
        editor.set_language(app.tab_language(app.tab().id));
        app.tab_mut().editor = editor;
        app.focus = Focus::Editor;
        for c in keys.chars() {
            press(&mut app, c);
        }
        pump(&mut app, &mut rx, 30, |a| {
            idle(a) && a.tab().exec.plan.as_ref().is_some_and(|p| p.plan.analyzed == analyzed)
        })
        .await;
        let t = app.tab();
        assert_eq!(t.exec.view, datarig_tui::app::tabs::ResultView::Plan, "{keys}: {:?}", app.status);
        let p = t.exec.plan.as_ref().unwrap();
        assert!(p.plan.nodes.len() > 2, "{keys}: {:?}", p.plan.nodes);
        assert!(p.source.starts_with("-> "), "{keys}: the server's tree: {}", p.source);
        let sent = t.exec.run.statements.last().map(|s| s.sql.clone()).unwrap_or_default();
        let want = if analyzed { "EXPLAIN ANALYZE FORMAT=TREE SELECT" } else { "EXPLAIN FORMAT=TREE SELECT" };
        assert!(sent.starts_with(want), "{keys}: {sent}");
    }
}

/// A plan of a typed `ANALYZE <statement>` on a real MariaDB server: both plan keys say it is a
/// plan request already and send nothing, and the key they name runs it.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_of_a_typed_analyze_is_not_sent_to_mariadb() {
    let test = "a_plan_of_a_typed_analyze_is_not_sent_to_mariadb";
    let Some((url, _)) = urls(test) else { return };
    if !mariadb(&url).await {
        println!("SKIPPED {test}: MySQL has no ANALYZE of a statement");
        return;
    }
    let (mut app, mut rx) = app_on(&url, &format!("myan{}", std::process::id()), None).await;
    for sql in ["ANALYZE SELECT id FROM users WHERE id = 1;", "ANALYZE FORMAT=JSON SELECT id FROM users WHERE id = 1;"]
    {
        let mut editor = datarig_tui::widgets::editor::Editor::new(sql);
        editor.set_language(app.tab_language(app.tab().id));
        app.tab_mut().editor = editor;
        for keys in [" ex", " ea"] {
            app.focus = Focus::Editor;
            let before = app.tab().exec.query_id;
            for c in keys.chars() {
                press(&mut app, c);
            }
            let said = app.transient.as_ref().map(|(n, _)| n.msg.clone());
            assert!(matches!(said, Some(Msg::PlanAlreadyExplain { .. })), "{keys} {sql}: {said:?}");
            assert_eq!(app.tab().exec.query_id, before, "{keys} {sql}: nothing ran");
        }
        app.focus = Focus::Editor;
        app.dispatch(datarig_tui::app::action::Action::RunStatement);
        pump(&mut app, &mut rx, 30, idle).await;
        let outcome = app.tab().exec.run.statements.last().map(|s| s.outcome.clone());
        let failed = matches!(outcome, Some(datarig_tui::app::runlog::StatementOutcome::Failed(_)) | None);
        assert!(!failed, "{sql}: the key it names runs it: {outcome:?}");
        assert_eq!(app.tab().exec.plan.is_some(), sql.contains("FORMAT=JSON"), "{sql}: its JSON shows as a plan");
    }
}

/// A plan asked on a profile that never connected waits for the tab's own session and is written
/// as that server gives it, whichever engine the profile's driver name names (`mysql` on MariaDB,
/// `mariadb` on MySQL): it comes back as a plan the first time, not as the server's syntax error.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_asked_before_connect_is_written_for_the_server_it_reaches() {
    let Some((url, _)) = urls("a_plan_asked_before_connect_is_written_for_the_server_it_reaches") else { return };
    for driver in ["mysql", "mariadb"] {
        for keys in [" ex", " ea"] {
            first_plan(&url, driver, keys).await;
        }
    }
}

/// The plan action `keys` as the first thing a console does, on a profile of `driver` that
/// never connected.
async fn first_plan(url: &str, driver: &str, keys: &str) {
    use datarig_core::workspace::{self, ExplorerState, TabState, WorkspaceState};
    let maria = mariadb(url).await;
    let pw = datarig_core::profile::dsn::parse(url).unwrap().password.unwrap_or_default();
    let mut p = profile(url);
    p.driver = driver.into();
    // A console on the profile, kept from an earlier start: nothing connects it yet.
    let dir = std::env::temp_dir().join(format!("datarig-it-myplan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = datarig_core::paths::Paths { data: Some(dir.join("data")), state: Some(dir.join("state")) };
    let tab = TabState {
        id: workspace::new_id(),
        kind: workspace::TabKind::Console,
        script: None,
        profile: Some(p.id),
        cursor: (0, 0),
        top: 0,
        console: 0,
        table: None,
        ddl: None,
        results: None,
        database: None,
        schema: None,
        filter: None,
        order: Vec::new(),
        limit: None,
        file: None,
        walk: None,
        hidden: None,
        invisible: None,
        columns: None,
    };
    let ws =
        WorkspaceState { active: 0, explorer: ExplorerState::default(), tabs: vec![tab], unknown_tabs: Vec::new() };
    workspace::save(&dir.join("state"), &ws).unwrap();
    let store = Arc::new(MemoryStore::new());
    store.set(&p.id.account(), &pw).unwrap();
    let cfg = Config { connections: vec![p], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    app.set_paths(paths);
    app.whats_new_paused = true;
    app.set_instance_tag(&format!("myplan{}", std::process::id()));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let id = first(&app);
    assert_eq!(app.tab().profile, Some(id), "the console is on the profile");
    assert!(!app.conns.is_connected(id), "never connected");
    let mut editor = datarig_tui::widgets::editor::Editor::new("SELECT id FROM users WHERE id = 1;");
    editor.set_language(app.tab_language(app.tab().id));
    app.tab_mut().editor = editor;
    app.focus = Focus::Editor;
    for c in keys.chars() {
        press(&mut app, c);
    }
    assert!(app.is_queued(app.tab().id), "it waits for the profile to connect");
    let want = match (maria, keys) {
        (true, " ex") => "EXPLAIN FORMAT=JSON SELECT",
        (true, _) => "ANALYZE FORMAT=JSON SELECT",
        (false, " ex") => "EXPLAIN FORMAT=TREE SELECT",
        (false, _) => "EXPLAIN ANALYZE FORMAT=TREE SELECT",
    };
    // Until it ran and ended, as a plan or as the server's error.
    use datarig_tui::app::runlog::StatementOutcome::{Running, Waiting};
    let ended = |a: &App| {
        let run = &a.tab().exec.run.statements;
        !run.is_empty() && run.iter().all(|s| !matches!(s.outcome, Waiting | Running))
    };
    pump(&mut app, &mut rx, 30, |a| idle(a) && ended(a)).await;
    let sent = app.tab().exec.run.statements.last().map(|s| s.sql.clone()).unwrap_or_default();
    assert!(sent.starts_with(want), "{driver}{keys}: {sent}");
    let t = app.tab();
    let outcome = t.exec.run.statements.last().map(|s| s.outcome.clone());
    assert!(t.exec.plan.is_some(), "{driver}{keys}: a plan, not {outcome:?} ({:?})", app.status);
    assert_eq!(t.exec.view, datarig_tui::app::tabs::ResultView::Plan);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table tab's filter MySQL refuses as a syntax error: the text it quotes (`near '…'`) is
/// found once in the statement, inside the filter, and marks it from there; the tab keeps no
/// rows of it. Reads an existing table, makes no object.
#[tokio::test(flavor = "multi_thread")]
async fn a_syntax_error_in_a_table_filter_marks_the_text_mysql_quotes() {
    use datarig_core::query::{Filter, TableName};
    use datarig_core::workspace::{self, ExplorerState, TabState, WorkspaceState};
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_query::TableQuery;
    let test = "a_syntax_error_in_a_table_filter_marks_the_text_mysql_quotes";
    let Some(url) = env_url("DATARIG_TEST_MYSQL_URL", test, "mysql://datarig:datarig@127.0.0.1:53306/shop") else {
        return;
    };
    let pw = datarig_core::profile::dsn::parse(&url).unwrap().password.unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("datarig-it-mynear-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = datarig_core::paths::Paths { data: Some(dir.join("data")), state: Some(dir.join("state")) };
    let p = profile(&url);
    let tab = TabState {
        id: workspace::new_id(),
        kind: workspace::TabKind::Table,
        script: None,
        profile: Some(p.id),
        cursor: (0, 0),
        top: 0,
        console: 0,
        table: Some(("shop".into(), "users".into())),
        ddl: None,
        results: None,
        database: None,
        schema: None,
        filter: None,
        order: Vec::new(),
        limit: None,
        file: None,
        walk: None,
        hidden: None,
        invisible: None,
        columns: None,
    };
    let ws =
        WorkspaceState { active: 0, explorer: ExplorerState::default(), tabs: vec![tab], unknown_tabs: Vec::new() };
    workspace::save(&dir.join("state"), &ws).unwrap();
    let store = Arc::new(MemoryStore::new());
    store.set(&p.id.account(), &pw).unwrap();
    let cfg = Config { connections: vec![p], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    app.set_paths(paths);
    app.whats_new_paused = true;
    app.set_instance_tag(&format!("mynear{}", std::process::id()));
    let (tx, mut rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    assert!(app.tab().is_table());
    // `RANK` is a reserved word of MySQL 8 (MariaDB reads it as a name; `EXISTS` is reserved
    // there): the server stops reading at the `=` after it.
    let word = if mariadb(&url).await { "exists" } else { "rank" };
    let filter = format!("name = '\u{65e5}\u{672c}' AND {word} = 1");
    let filter = filter.as_str();
    let mut tq = TableQuery::new(TableName { database: None, schema: "shop".into(), name: "users".into() });
    tq.draft.filter = Some(Filter { text: filter.into(), recognised: None });
    app.tab_mut().doc.table_query = Some(Box::new(tq));
    app.dispatch(Action::RunStatement);
    let failed = |a: &App| a.tab().doc.table_query.as_ref().is_some_and(|q| q.failure().is_some());
    pump(&mut app, &mut rx, 20, failed).await;
    let status = app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
    assert!(status.contains("ERROR 1064"), "{status}");
    let tq = app.tab().doc.table_query.as_ref().unwrap();
    let start = filter.find("= 1").unwrap();
    assert_eq!(tq.failure().and_then(|f| f.at.clone()), Some(start..filter.len()), "{status}");
    assert_eq!(tq.shown, None, "no rows of it are held");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An app whose workspace holds one table tab of `shop.<table>` capped at `limit` rows, under
/// `policy` (as [`app_on`]), not run yet; `dir` holds its files.
fn limited_table_app(
    url: &str,
    table: &str,
    limit: u64,
    policy: Option<&str>,
    dir: &std::path::Path,
) -> (App, UnboundedReceiver<AppEvent>) {
    use datarig_core::policy::Policy;
    use datarig_core::workspace::{self, ExplorerState, TabState, WorkspaceState};
    let pw = datarig_core::profile::dsn::parse(url).unwrap().password.unwrap_or_default();
    let _ = std::fs::remove_dir_all(dir);
    let paths = datarig_core::paths::Paths { data: Some(dir.join("data")), state: Some(dir.join("state")) };
    let mut p = profile(url);
    p.policy = policy.map(str::to_string);
    let tab = TabState {
        id: workspace::new_id(),
        kind: workspace::TabKind::Table,
        script: None,
        profile: Some(p.id),
        cursor: (0, 0),
        top: 0,
        console: 0,
        table: Some(("shop".into(), table.into())),
        ddl: None,
        results: None,
        database: None,
        schema: None,
        filter: None,
        order: Vec::new(),
        limit: Some(limit),
        file: None,
        walk: None,
        hidden: None,
        invisible: None,
        columns: None,
    };
    let ws =
        WorkspaceState { active: 0, explorer: ExplorerState::default(), tabs: vec![tab], unknown_tabs: Vec::new() };
    workspace::save(&dir.join("state"), &ws).unwrap();
    let store = Arc::new(MemoryStore::new());
    store.set(&p.id.account(), &pw).unwrap();
    let mut cfg = Config { connections: vec![p], ..Config::default() };
    cfg.policies.insert("it-hold", Policy { paging: PagingMode::Hold, ..Policy::default() });
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    app.set_paths(paths);
    app.whats_new_paused = true;
    app.set_instance_tag(&format!("mylimit{}", std::process::id()));
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    assert!(app.tab().is_table());
    (app, rx)
}

/// The rows the active tab's result holds, and whether it says the server has more.
fn held_rows(app: &App) -> (usize, bool) {
    match &app.tab().results {
        Results::Rows(rs) => (rs.rows.len(), rs.more),
        _ => (0, false),
    }
}

/// A table tab's limit caps its rows on MySQL's own pages (the statement sent has no `LIMIT`,
/// which would override the cap the driver sets per page): a limit below a page cuts the first
/// page, one past it stops the page run again there, and a held result read page by page stops
/// at it (the rest stopped on the server). Exactly the limit's rows each time.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_tab_limit_caps_its_pages() {
    use datarig_tui::app::action::Action;
    let Some((url, admin)) = urls("a_table_tab_limit_caps_its_pages") else { return };
    let (_t, t) = numbers(&admin, "tuilimit", 2500).await;
    let table = t.trim_start_matches("shop.").to_string();
    let dir = std::env::temp_dir().join(format!("datarig-it-mylimit-{}", std::process::id()));
    for (limit, policy) in [(3, None), (503, None), (1203, Some("it-hold"))] {
        let (mut app, mut rx) = limited_table_app(&url, &table, limit, policy, &dir);
        app.dispatch(Action::RunStatement);
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0).await;
        let size = app.page_size as u64;
        if limit > size && policy.is_none() {
            // Not held: the next page runs the statement again, past the rows it has.
            assert_eq!(held_rows(&app), (size as usize, true), "{limit}");
            app.focus = Focus::Results;
            press(&mut app, 'n');
            pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > size as usize).await;
        }
        if policy.is_some() {
            pump(&mut app, &mut rx, 30, |a| idle(a) && !held_rows(a).1).await;
        }
        assert_eq!(held_rows(&app), (limit as usize, false), "{limit} {policy:?}");
        assert_eq!(app.tab().exec.paging, Paging::None, "{limit}");
        let sent = app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
        assert_eq!(sent, [format!("SELECT * FROM `shop`.`{table}`")], "no LIMIT in the statement");
        // Nothing past the cap: the next page is the last.
        app.focus = Focus::Results;
        press(&mut app, 'n');
        assert!(idle(&app));
        // The session is fine after its result was stopped: it runs the tab again.
        app.dispatch(Action::RunStatement);
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0).await;
        assert!(held_rows(&app).0 as u64 <= limit);
        drop(app);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The held values of column `col` of the current tab's rows.
fn column(app: &App, col: usize) -> Vec<Option<String>> {
    let Results::Rows(rs) = &app.tab().results else { return Vec::new() };
    (0..rs.rows.len())
        .map(|r| match rs.cell(r, col) {
            datarig_tui::widgets::grid::CellRef::Here(c) => c.clone(),
            _ => None,
        })
        .collect()
}

/// Sorting a table tab by a column on MySQL (read only, the seed's `shop.products`, capped at
/// five rows): `s` on `stock` sends it going up, then down, with the primary key appended
/// (stocks tie), and the rows come in that order.
#[tokio::test(flavor = "multi_thread")]
async fn sorting_a_table_tab_by_a_column_orders_its_rows_on_the_server() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_query::OrderKeysState;
    let Some((url, _admin)) = urls("sorting_a_table_tab_by_a_column_orders_its_rows_on_the_server") else { return };
    let dir = std::env::temp_dir().join(format!("datarig-it-mysort-{}", std::process::id()));
    let (mut app, mut rx) = limited_table_app(&url, "products", 5, None, &dir);
    app.dispatch(Action::RunStatement);
    let keys_known =
        |a: &App| matches!(a.tab().doc.table_query.as_ref().map(|q| &q.order_keys), Some(OrderKeysState::Known { .. }));
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0).await;
    // The first run went before the profile's metadata session was open: the next one reads
    // the table's keys with it.
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0 && keys_known(a)).await;
    let stock = match &app.tab().results {
        Results::Rows(rs) => rs.columns.iter().position(|c| c.meta.name == "stock").unwrap(),
        _ => panic!("no rows"),
    };
    let sent = |app: &App| app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
    app.focus = Focus::Results;
    app.tab_mut().grid.col = stock;
    let num = |v: &Option<String>| v.as_deref().map(|s| s.parse::<i64>().expect("a number"));
    for dir in ["ASC", "DESC"] {
        let qid = app.tab().exec.query_id;
        press(&mut app, 's');
        pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.query_id != qid && held_rows(a).0 > 0).await;
        assert_eq!(sent(&app), [format!("SELECT * FROM `shop`.`products` ORDER BY `stock` {dir}, `id` ASC")]);
        // The rows come in the order sent: by stock that way, ties by id going up. The seed's
        // values differ between machines, so the order is checked, not the ids.
        let rows: Vec<(Option<i64>, Option<i64>)> =
            column(&app, stock).iter().map(num).zip(column(&app, 0).iter().map(num)).collect();
        assert_eq!(rows.len(), 5);
        for pair in rows.windows(2) {
            let ((s0, id0), (s1, id1)) = (pair[0], pair[1]);
            let by_stock = if dir == "ASC" { s0.cmp(&s1) } else { s1.cmp(&s0) };
            assert!(by_stock.is_lt() || (by_stock.is_eq() && id0 < id1), "{dir}: {rows:?}");
        }
    }
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table tab of `shop.<table>` on the MySQL profile of `url`, not run yet (state in `dir`).
fn by_value_app(url: &str, table: &str, dir: &std::path::Path) -> (App, UnboundedReceiver<AppEvent>) {
    use datarig_core::workspace::{self, ExplorerState, TabState, WorkspaceState};
    let pw = datarig_core::profile::dsn::parse(url).unwrap().password.unwrap_or_default();
    let _ = std::fs::remove_dir_all(dir);
    let paths = datarig_core::paths::Paths { data: Some(dir.join("data")), state: Some(dir.join("state")) };
    let p = profile(url);
    let tab = TabState {
        id: workspace::new_id(),
        kind: workspace::TabKind::Table,
        script: None,
        profile: Some(p.id),
        cursor: (0, 0),
        top: 0,
        console: 0,
        table: Some(("shop".into(), table.into())),
        ddl: None,
        results: None,
        database: None,
        schema: None,
        filter: None,
        order: Vec::new(),
        limit: None,
        file: None,
        walk: None,
        hidden: None,
        invisible: None,
        columns: None,
    };
    let ws =
        WorkspaceState { active: 0, explorer: ExplorerState::default(), tabs: vec![tab], unknown_tabs: Vec::new() };
    workspace::save(&dir.join("state"), &ws).unwrap();
    let store = Arc::new(MemoryStore::new());
    store.set(&p.id.account(), &pw).unwrap();
    let cfg = Config { connections: vec![p], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(store as Arc<dyn SecretStore>);
    app.set_paths(paths);
    app.whats_new_paused = true;
    app.set_instance_tag(&format!("mybyvalue{}", std::process::id()));
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    assert!(app.tab().is_table());
    (app, rx)
}

/// The values of column `col` of the rows the active tab holds, in order.
fn held_column(app: &App, col: usize) -> Vec<Option<String>> {
    let Results::Rows(rs) = &app.tab().results else { return Vec::new() };
    let mut out = Vec::new();
    rs.rows.for_each_chunk(0..rs.rows.len(), 64, |rows| out.extend(rows.iter().map(|r| r[col].clone()))).unwrap();
    out
}

/// Filter by value on the active table tab: the cursor on the cells of column `name` of the
/// rows whose `id` is in `ids` (one cell, or a range down the column), grid key `key` (`=` only
/// the value, `!` everything but it) pressed, the run waited for; then the ids of the rows it
/// read, and the filter text it ran.
async fn by_value(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    ids: &[&str],
    name: &str,
    key: char,
) -> (Vec<String>, String) {
    let Results::Rows(rs) = &app.tab().results else { panic!("no rows") };
    let col = rs.columns.iter().position(|c| c.meta.name == name).expect("the column");
    let held = held_column(app, 0);
    let at = |id: &str| held.iter().position(|v| v.as_deref() == Some(id)).expect("the row");
    let (first, last) = (at(ids[0]), at(ids[ids.len() - 1]));
    assert_eq!(last + 1 - first, ids.len(), "the rows are next to each other");
    let g = &mut app.tab_mut().grid;
    (g.row, g.col, g.anchor) = (last, col, (ids.len() > 1).then_some((first, col)));
    app.focus = Focus::Results;
    press(app, key);
    pump(app, rx, 30, |a| {
        idle(a)
            && a.tab()
                .doc
                .table_query
                .as_ref()
                .is_some_and(|q| q.requested.is_none() || q.shown == q.requested.as_ref().map(|(_, q)| q.clone()))
    })
    .await;
    let tq = app.tab().doc.table_query.as_ref().unwrap();
    assert!(tq.failure().is_none(), "{:?}", app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()));
    let text = tq.shown.as_ref().and_then(|q| q.filter.as_ref()).map(|f| f.text.clone()).unwrap_or_default();
    let mut got: Vec<String> = held_column(app, 0).into_iter().flatten().collect();
    got.sort();
    (got, text)
}

/// Filter by a cell's value (`=`, `!`) on MySQL, for text under a `_ci` and a `_bin` collation, a decimal,
/// a DATETIME, bytes and NULL, one cell and several: each condition reads back the rows it
/// names. Makes `shop.zz_it_byvalue_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn filter_by_value_reads_back_the_rows_it_names() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_filter::TableAction;
    let Some((url, admin)) = urls("filter_by_value_reads_back_the_rows_it_names") else { return };
    let table = format!("zz_it_byvalue_{}", std::process::id());
    let t = format!("shop.{table}");
    let ci = seed_collation(&admin).await;
    let _t = Made::make(
        &admin,
        &[
            format!(
                "CREATE TABLE {t} (id INT PRIMARY KEY, name VARCHAR(20) COLLATE {ci}, \
                 bname VARCHAR(20) COLLATE utf8mb4_bin, n DECIMAL(10,2), at DATETIME, b VARBINARY(8))"
            ),
            format!(
                "INSERT INTO {t} VALUES (1, 'Apple', 'Apple', 1.50, '2026-11-10 09:30:00', X'01AB'), \
                 (2, 'apple pie', 'apple pie', 2, '2026-11-10 10:00:00', X'00'), \
                 (3, NULL, NULL, NULL, NULL, NULL), \
                 (4, '50%_off', '50%_off', 3.25, '2026-11-11 00:00:00', X'0102'), \
                 (5, '50ab_off2', '50ab_off2', 4, '2026-11-12 00:00:00', X'03')"
            ),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-mybyvalue-{}", std::process::id()));
    let (mut app, mut rx) = by_value_app(&url, &table, &dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 5).await;
    // The cells (by `id`), the column, the entry, the ids it reads back and the filter it runs.
    type Case<'a> = (&'a [&'a str], &'a str, char, &'a [&'a str], &'a str);
    let cases: &[Case] = &[
        (&["1"], "name", '=', &["1"], "`name` = 'Apple'"),
        (&["1"], "name", '!', &["2", "3", "4", "5"], "NOT (`name` <=> 'Apple')"),
        // `_ci`: case does not count; `_bin`: it does.
        (&["2"], "name", '=', &["2"], "`name` = 'apple pie'"),
        (&["2"], "bname", '=', &["2"], "`bname` = 'apple pie'"),
        (&["4"], "name", '=', &["4"], "`name` = '50%_off'"),
        (&["1"], "n", '=', &["1"], "`n` = 1.50"),
        (&["2"], "at", '!', &["1", "3", "4", "5"], "NOT (`at` <=> '2026-11-10 10:00:00')"),
        (&["1"], "at", '=', &["1"], "`at` = '2026-11-10 09:30:00'"),
        (&["1"], "b", '=', &["1"], "`b` = X'01AB'"),
        (&["4"], "b", '!', &["1", "2", "3", "5"], "NOT (`b` <=> X'0102')"),
        (&["3"], "name", '=', &["3"], "`name` IS NULL"),
        (&["3"], "name", '!', &["1", "2", "4", "5"], "`name` IS NOT NULL"),
        (&["1", "2", "3"], "name", '=', &["1", "2", "3"], "(`name` IN ('Apple', 'apple pie') OR `name` IS NULL)"),
        (&["1", "2", "3"], "name", '!', &["4", "5"], "(`name` NOT IN ('Apple', 'apple pie') AND `name` IS NOT NULL)"),
        (&["1", "2"], "n", '!', &["3", "4", "5"], "(`n` NOT IN (1.50, 2.00) OR `n` IS NULL)"),
    ];
    for (cells, name, key, want, text) in cases {
        let (got, ran) = by_value(&mut app, &mut rx, cells, name, *key).await;
        assert_eq!(ran, *text, "{name} {key}");
        assert_eq!(got, want.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "{text}");
        app.dispatch(Action::Table(TableAction::Clear));
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 5).await;
    }
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Filter by a value with a line break (LF, CR, CRLF) on MySQL: the condition (the value's
/// UTF-8 bytes) reads back the row it names, and the filter applied again (`f`, `Enter`)
/// runs the same statement and reads the same rows. Makes `shop.zz_it_breaks_<pid>` and drops
/// it.
#[tokio::test(flavor = "multi_thread")]
async fn filter_by_a_value_with_line_breaks_reads_the_same_rows_from_the_line() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_filter::TableAction;
    let Some((url, admin)) = urls("filter_by_a_value_with_line_breaks_reads_the_same_rows_from_the_line") else {
        return;
    };
    let table = format!("zz_it_breaks_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, name VARCHAR(20) COLLATE utf8mb4_bin)"),
            format!("INSERT INTO {t} VALUES (1, 'a\\nb'), (2, 'a\\rb'), (3, 'a\\r\\nb'), (4, 'a b'), (5, 'a\\n')"),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-mybreaks-{}", std::process::id()));
    let (mut app, mut rx) = by_value_app(&url, &table, &dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 5).await;
    type Case<'a> = (&'a [&'a str], char, &'a [&'a str], &'a str);
    let cases: &[Case] = &[
        (&["1"], '=', &["1"], "`name` = _utf8mb4 X'610A62'"),
        (&["2"], '=', &["2"], "`name` = _utf8mb4 X'610D62'"),
        (&["3"], '=', &["3"], "`name` = _utf8mb4 X'610D0A62'"),
        (&["1"], '!', &["2", "3", "4", "5"], "NOT (`name` <=> _utf8mb4 X'610A62')"),
        (
            &["1", "2", "3"],
            '=',
            &["1", "2", "3"],
            "`name` IN (_utf8mb4 X'610A62', _utf8mb4 X'610D62', _utf8mb4 X'610D0A62')",
        ),
    ];
    for (cells, key, want, text) in cases {
        let (got, ran) = by_value(&mut app, &mut rx, cells, "name", *key).await;
        assert_eq!(ran, *text, "{key}");
        assert_eq!(got, want.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "{text}");
        let first = app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
        // The filter dialog applies it again as it is.
        let qid = app.tab().exec.query_id;
        app.focus = Focus::Results;
        press(&mut app, 'f');
        app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        pump(&mut app, &mut rx, 30, |a| {
            idle(a)
                && a.tab().exec.query_id != qid
                && a.tab()
                    .doc
                    .table_query
                    .as_ref()
                    .is_some_and(|q| q.shown == q.requested.as_ref().map(|(_, q)| q.clone()))
        })
        .await;
        let tq = app.tab().doc.table_query.as_ref().unwrap();
        assert!(tq.failure().is_none(), "{text}");
        let again = tq.shown.as_ref().and_then(|q| q.filter.as_ref()).map(|f| f.text.clone()).unwrap_or_default();
        assert_eq!(again, *text, "applied again from the dialog");
        let sent = app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
        assert_eq!(sent, first, "the same statement: {text}");
        let mut rows: Vec<String> = held_column(&app, 0).into_iter().flatten().collect();
        rows.sort();
        assert_eq!(rows, got, "the same rows: {text}");
        app.dispatch(Action::Table(TableAction::Clear));
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 5).await;
    }
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Names typed after an opening quote in the dialog's `WHERE` and `ORDER BY` fields complete as
/// the server compares column names, without case (`` `off `` for `Offset`), and with a doubled
/// quote in them (`` `a``b ``): the server reads both spellings as the column, and the filter
/// and the order the fields then hold run. Makes `shop.zz_it_quotednames_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn quoted_names_complete_as_the_server_compares_them() {
    use datarig_tui::app::action::Action;
    let Some((url, admin)) = urls("quoted_names_complete_as_the_server_compares_them") else { return };
    let table = format!("zz_it_quotednames_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, `Offset` INT NOT NULL, `a``B` INT NOT NULL, `\u{c9}t` INT)"),
            format!("INSERT INTO {t} VALUES (1, 10, 1, 1), (2, 20, 1, 1), (3, 20, 2, 1), (4, 30, 0, 1)"),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    // The server's own reading: other letters without case too.
    let mut c = side(&admin).await;
    let read: Vec<i64> = c
        .query(format!("SELECT id FROM {t} WHERE `offset` > 10 AND `A``b` > 0 AND `\u{e9}T` = 1 ORDER BY `oFFSET`, id"))
        .await
        .expect("the names in another case");
    assert_eq!(read, [2, 3]);
    c.disconnect().await.unwrap();
    let dir = std::env::temp_dir().join(format!("datarig-it-myquotednames-{}", std::process::id()));
    let (mut app, mut rx) = by_value_app(&url, &table, &dir);
    app.dispatch(Action::RunStatement);
    // The columns completion offers come on the profile's metadata session, after the rows or
    // before them.
    let id = first(&app);
    let listed = |a: &App| a.conns.catalog(Some(id)).relations.iter().any(|r| r.name == table);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 4 && listed(a)).await;
    let key = |app: &mut App, code, mods| app.handle_event(Event::Key(KeyEvent::new(code, mods)));
    let typed = |app: &mut App, text: &str| text.chars().for_each(|c| press(app, c));
    // `text` typed, then what `Ctrl+Space` offers for it taken with `Tab`.
    let pick = |app: &mut App, text: &str| {
        typed(app, text);
        key(app, KeyCode::Char(' '), KeyModifiers::CONTROL);
        assert!(app.tab().popup.is_some(), "{text} offers a list");
        key(app, KeyCode::Tab, KeyModifiers::NONE);
    };
    app.focus = Focus::Results;
    typed(&mut app, "fQQ");
    pick(&mut app, "`a``b");
    typed(&mut app, " > 0 AND ");
    pick(&mut app, "`off");
    typed(&mut app, " > 10");
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    pick(&mut app, "`off");
    typed(&mut app, " DESC, ");
    pick(&mut app, "`a``b");
    typed(&mut app, " DESC, ");
    pick(&mut app, "`\u{e9}");
    let fields = app.filter_dialog_sql_fields().expect("the SQL view's fields");
    assert_eq!(fields.0, "`a``B` > 0 AND `Offset` > 10");
    assert_eq!(fields.1, "`Offset` DESC, `a``B` DESC, `\u{c9}t`");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 2).await;
    assert_eq!(held_column(&app, 0), [Some("3".into()), Some("2".into())]);
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Columns named like a call MariaDB makes without parentheses (`current_role`) and like a
/// reserved word (`offset`): a filter by value on each, a sort by both, a count of a column's
/// values under the filter and an export of the filtered rows all read the columns. Makes
/// `shop.zz_it_currentrole_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_filter_on_a_column_named_current_role_reads_the_column() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_query::OrderKeysState;
    let Some((url, admin)) = urls("a_filter_on_a_column_named_current_role_reads_the_column") else { return };
    let table = format!("zz_it_currentrole_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, `current_role` VARCHAR(20) NULL, `offset` INT NOT NULL)"),
            format!("INSERT INTO {t} VALUES (1, NULL, 10), (2, 'admin', 20), (3, NULL, 30), (4, NULL, 30)"),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-mycurrentrole-{}", std::process::id()));
    let (mut app, mut rx) = by_value_app(&url, &table, &dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 4).await;
    // The table's keys come from the profile's metadata session, which may open after the first
    // run: until they are read no key is appended to an order. Run again until they are, so the
    // sort below ends with the primary key whatever the timing.
    let keys = |a: &App| a.tab().doc.table_query.as_ref().map(|q| q.order_keys.clone());
    for _ in 0..5 {
        if matches!(keys(&app), Some(OrderKeysState::Known { .. })) {
            break;
        }
        app.dispatch(Action::RunStatement);
        let settled = |a: &App| !matches!(keys(a), Some(OrderKeysState::Asked { .. }));
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 4 && settled(a)).await;
    }
    assert!(matches!(keys(&app), Some(OrderKeysState::Known { .. })), "the table's keys: {:?}", keys(&app));
    // A NULL of `current_role`: the column's NULLs, not the function's (NULL without a role).
    let (got, text) = by_value(&mut app, &mut rx, &["1"], "current_role", '=').await;
    assert_eq!((got, text.as_str()), (vec!["1".into(), "3".into(), "4".into()], "`current_role` IS NULL"));
    // A sort by both: `offset` going down, then `current_role`.
    let sent = |app: &App| app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
    for (col, key) in [(2, 's'), (2, 's'), (1, 'S')] {
        let qid = app.tab().exec.query_id;
        app.focus = Focus::Results;
        app.tab_mut().grid.col = col;
        press(&mut app, key);
        pump(&mut app, &mut rx, 30, |a| idle(a) && a.tab().exec.query_id != qid && held_rows(a).0 > 0).await;
    }
    let mode = datarig_core::sql::dialect::MySqlMode::default();
    let d = if mariadb(&url).await { Dialect::MariaDb(mode) } else { Dialect::MySql(mode) };
    let order = app.tab().doc.table_query.as_ref().map(|q| datarig_core::query::order_text(&q.draft.order, d));
    assert_eq!(order.as_deref(), Some("`offset` DESC, `current_role` ASC"), "{:?}", sent(&app));
    let run = format!(
        "SELECT * FROM `shop`.`{table}` WHERE (`current_role` IS NULL) ORDER BY `offset` DESC, `current_role` ASC, `id` ASC"
    );
    assert_eq!(sent(&app), [run]);
    assert_eq!(held_column(&app, 0), [Some("3".into()), Some("4".into()), Some("1".into())], "{:?}", sent(&app));
    // A filter by value on `offset` too.
    let (got, text) = by_value(&mut app, &mut rx, &["3", "4"], "offset", '=').await;
    assert_eq!((got, text.as_str()), (vec!["3".into(), "4".into()], "`current_role` IS NULL AND `offset` = 30"));
    let (got, _) = by_value(&mut app, &mut rx, &["3"], "id", '!').await;
    assert_eq!(got, ["4"]);
    // The count of `id`'s values under the other conditions: the rows the filter reads.
    app.focus = Focus::Results;
    app.tab_mut().grid.col = 0;
    press(&mut app, 'f');
    press(&mut app, '#');
    let mut screen = String::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !screen.contains("exact \u{b7} other conditions applied") {
        assert!(Instant::now() < deadline, "no count: {screen}");
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            app.on_app_event(ev);
        }
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        term.draw(|f| datarig_tui::screens::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        screen = (0..40)
            .map(|y| (0..120).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
    }
    let mut values: Vec<String> = screen
        .lines()
        .filter_map(|l| l.split_once("[ ] ").or_else(|| l.split_once("[x] ")))
        .filter_map(|(_, rest)| rest.split_whitespace().next().map(str::to_string))
        .collect();
    values.sort();
    assert_eq!(values, ["3", "4"], "{screen}");
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    // An export of the rows the filter reads.
    let path = dir.join("current_role.csv");
    let req = app.export_request(&format!("all {}", path.display())).unwrap();
    app.start_export(req);
    let id = app.tab().id;
    pump(&mut app, &mut rx, 60, |a| !a.exporting(id)).await;
    let csv = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.remove(0), "id,current_role,offset", "{csv}");
    lines.sort();
    assert_eq!(lines, ["4,,30"], "{csv}");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A JSON column in a console result: MariaDB's (a `LONGTEXT` with its own `json_valid` check,
/// marked by the profile's key catalogue) is shown and exported as JSON as MySQL's (a type of its
/// own) always was; a text column is not. Makes `shop.zz_it_jsoncol_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_json_column_in_a_console_result_exports_as_json() {
    let Some((url, admin)) = urls("a_json_column_in_a_console_result_exports_as_json") else { return };
    let t = format!("shop.zz_it_jsoncol_{}", std::process::id());
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, doc JSON, note LONGTEXT)"),
            format!(r#"INSERT INTO {t} VALUES (1, '{{"a": [1, 2]}}', '{{"a": 1}}'), (2, NULL, NULL)"#),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, "jsoncol", None).await;
    let id = first(&app);
    // The profile's keys are read after it connected: the run waits for them.
    pump(&mut app, &mut rx, 30, |a| a.conns.keys_in(Some(id), None).catalog().is_some()).await;
    run(&mut app, &mut rx, &format!("SELECT id, doc, note FROM {t} ORDER BY id")).await;
    let Results::Rows(rs) = &app.tab().results else { panic!("rows: {:?}", notes(&app)) };
    let json: Vec<bool> = rs.columns.iter().map(|c| c.meta.json).collect();
    assert_eq!(json, [false, true, false]);
    let dir = std::env::temp_dir().join(format!("datarig-it-myjsoncol-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rows.json");
    let req = app.export_request(&format!("json fetched {}", path.display())).unwrap();
    app.start_export(req);
    let tab = app.tab().id;
    pump(&mut app, &mut rx, 60, |a| !a.exporting(tab)).await;
    let file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let want = serde_json::json!([
        {"id": 1, "doc": {"a": [1, 2]}, "note": "{\"a\": 1}"},
        {"id": 2, "doc": null, "note": null},
    ]);
    assert_eq!(file, want);
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A user whose privileges are on the table alone, to whom MariaDB lists no check: the JSON column is
/// JSON in a console result once the table's keys came, and in the explorer's export of tables. A text
/// column is not, also when a check of the table has its name. Makes `shop.zz_it_jsonpriv_<pid>` and a
/// user, and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_json_column_is_json_to_a_user_of_the_table_alone() {
    let Some((url, admin)) = urls("a_json_column_is_json_to_a_user_of_the_table_alone") else { return };
    let u = format!("zz_it_jsonpriv_{}", std::process::id());
    let t = format!("shop.{u}");
    let make = [
        format!(
            "CREATE TABLE {t} (id INT PRIMARY KEY, doc JSON, note LONGTEXT, CONSTRAINT note CHECK (json_valid(note)))"
        ),
        format!(r#"INSERT INTO {t} VALUES (1, '{{"a": [1, 2]}}', '{{"a": 1}}')"#),
        format!("CREATE USER '{u}'@'%' IDENTIFIED BY 'zz-It-only-1'"),
        format!("GRANT SELECT ON {t} TO '{u}'@'%'"),
    ];
    let undo = [format!("DROP TABLE IF EXISTS {t}"), format!("DROP USER IF EXISTS '{u}'@'%'")];
    let _made = Made::make(&admin, &make, &undo).await;
    let as_user = format!("mysql://{u}:zz-It-only-1{}", &url[url.rfind('@').unwrap()..]);
    let (mut app, mut rx) = app_on(&as_user, "jsonpriv", None).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 30, |a| a.conns.keys_in(Some(id), None).catalog().is_some()).await;
    let marked = |a: &App| match &a.tab().results {
        Results::Rows(rs) => rs.columns.iter().map(|c| c.meta.json).collect(),
        _ => Vec::new(),
    };
    run(&mut app, &mut rx, &format!("SELECT id, doc, note FROM {t}")).await;
    pump(&mut app, &mut rx, 30, |a| marked(a) == [false, true, false]).await;

    let out = std::env::temp_dir().join(format!("datarig-it-{u}"));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let tables = [(u.as_str(), datarig_core::export::tables::Kind::Table)];
    let format = datarig_tui::app::export::ExportFormat::Json;
    export_tables(&mut app, &mut rx, "shop", &tables, format, &out).await;
    let files: Vec<_> = std::fs::read_dir(&out).unwrap().map(|f| f.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
    assert_eq!(file, serde_json::json!([{"id": 1, "doc": {"a": [1, 2]}, "note": "{\"a\": 1}"}]));
    drop(app);
    let _ = std::fs::remove_dir_all(&out);
}

/// A test of a table shape MySQL does not have says so on stderr when the server is MySQL.
fn only_on_mariadb(test: &str) {
    let _ = writeln!(std::io::stderr(), "MYSQL {test}: MariaDB-only shape");
}

/// The names of the columns of the active tab's rows.
fn column_names(app: &App) -> Vec<String> {
    match &app.tab().results {
        Results::Rows(rs) => rs.columns.iter().map(|c| c.meta.name.clone()).collect(),
        _ => Vec::new(),
    }
}

/// A table tab of MariaDB table `shop.<table>` of 1200 rows (`id`, `v` `row <id>`) as a user
/// works it: opened, it sends `SELECT *` and shows the columns that shows; the next page reads
/// on past the rows it has; the count is exact; filter by value on `v` reads back the row it
/// names; cleared, the first page again.
async fn a_table_tab_pages_counts_and_filters(url: &str, table: &str, dir: &std::path::Path) {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::table_filter::TableAction;
    let (mut app, mut rx) = by_value_app(url, table, dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0).await;
    let sent = app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
    assert_eq!(sent, [format!("SELECT * FROM `shop`.`{table}`")]);
    assert_eq!(column_names(&app), ["id", "v"], "the columns `SELECT *` shows");
    assert_eq!(held_rows(&app), (500, true));
    assert_eq!(app.tab().exec.paging, Paging::Released);
    // The next page.
    app.focus = Focus::Results;
    press(&mut app, 'n');
    pump(&mut app, &mut rx, 30, idle).await;
    let status = app.status.as_ref().map(|n| n.render(&app.i18n).to_string());
    assert_eq!(held_rows(&app), (1000, true), "the next page of {table}: {status:?}");
    // The count.
    app.dispatch(Action::CountRows);
    let counted = |a: &App| matches!(&a.tab().results, Results::Rows(rs) if rs.counted.is_some());
    pump(&mut app, &mut rx, 30, |a| idle(a) && counted(a)).await;
    assert!(matches!(&app.tab().results, Results::Rows(rs) if rs.counted == Some(1200)), "the exact count");
    // Filter by a value of `v`, then cleared.
    let (got, text) = by_value(&mut app, &mut rx, &["7"], "v", '=').await;
    assert_eq!((got, text.as_str()), (vec!["7".to_string()], "`v` = 'row 7'"));
    app.dispatch(Action::Table(TableAction::Clear));
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 500).await;
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

/// The rows `shop.<table>` is filled with: 1200, `id` 1..=1200, `v` `row <id>`.
fn fill_1200(t: &str, columns: &str, values: &str) -> String {
    format!(
        "INSERT INTO {t} ({columns}) WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
         SELECT {values} FROM (SELECT a.i + b.i * 100 + 1 AS n FROM d a, d b) g WHERE g.n <= 1200"
    )
}

/// A table tab of a MariaDB table with `INVISIBLE` columns (one plain, one generated): it shows
/// the visible columns, as `SELECT *` does, pages, counts and filters by value. Makes
/// `shop.zz_it_invisible_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_mariadb_table_tab_of_invisible_columns_pages_counts_and_filters() {
    let test = "a_mariadb_table_tab_of_invisible_columns_pages_counts_and_filters";
    let Some((url, admin)) = urls(test) else { return };
    if !mariadb(&url).await {
        only_on_mariadb(test);
        return;
    }
    let table = format!("zz_it_invisible_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!(
                "CREATE TABLE {t} (id INT PRIMARY KEY, c INT INVISIBLE DEFAULT 7, v VARCHAR(40), \
                 g INT AS (id * 2) VIRTUAL INVISIBLE)"
            ),
            fill_1200(&t, "id, c, v", "g.n, g.n + 1000, CONCAT('row ', g.n)"),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-myinvisible-{}", std::process::id()));
    a_table_tab_pages_counts_and_filters(&url, &table, &dir).await;
}

/// A table tab whose invisible columns are chosen (`Space r u`, MySQL and MariaDB): it reads them
/// named after `*`, exports every row with them (by the table's key), and edits one of their
/// values; left out again, the plain `SELECT *`. Makes `shop.zz_it_invisopt_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_tab_reads_its_invisible_columns_once_chosen() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    use datarig_tui::app::table_filter::TableAction;
    use datarig_tui::app::table_query::OrderKeysState;
    let Some((url, admin)) = urls("a_table_tab_reads_its_invisible_columns_once_chosen") else { return };
    let table = format!("zz_it_invisopt_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40), secret INT NULL INVISIBLE)"),
            fill_1200(&t, "id, v, secret", "g.n, CONCAT('row ', g.n), g.n + 1000"),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-myinvisopt-{}", std::process::id()));
    let (mut app, mut rx) = by_value_app(&url, &table, &dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0).await;
    // The table's keys, read on the profile's metadata session, say which columns are invisible.
    let keys = |a: &App| a.tab().doc.table_query.as_ref().map(|q| q.order_keys.clone());
    for _ in 0..5 {
        if matches!(keys(&app), Some(OrderKeysState::Known { .. })) {
            break;
        }
        app.dispatch(Action::RunStatement);
        let settled = |a: &App| !matches!(keys(a), Some(OrderKeysState::Asked { .. }));
        pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0 && settled(a)).await;
    }
    assert!(matches!(keys(&app), Some(OrderKeysState::Known { .. })), "the table's keys: {:?}", keys(&app));
    let sent = |app: &App| app.tab().exec.run.statements.iter().map(|s| s.sql.clone()).collect::<Vec<_>>();
    assert_eq!(sent(&app), [format!("SELECT * FROM `shop`.`{table}`")], "off by default");
    assert_eq!(column_names(&app), ["id", "v"]);
    // Chosen: read again, the invisible column after the others.
    app.dispatch(Action::Table(TableAction::Invisible));
    pump(&mut app, &mut rx, 30, |a| idle(a) && column_names(a).len() == 3).await;
    assert_eq!(sent(&app), [format!("SELECT *, `secret` FROM `shop`.`{table}`")]);
    assert_eq!(column_names(&app), ["id", "v", "secret"]);
    assert_eq!(held_column(&app, 2)[..2], [Some("1001".into()), Some("1002".into())]);
    // Every row exported, with the invisible column.
    let path = dir.join("invisible.csv");
    let req = app.export_request(&format!("all {}", path.display())).unwrap();
    app.start_export(req);
    let id = app.tab().id;
    pump(&mut app, &mut rx, 60, |a| !a.exporting(id)).await;
    let csv = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.remove(0), "id,v,secret", "{}", &csv[..csv.len().min(200)]);
    assert_eq!(lines.len(), 1200);
    assert!(lines.contains(&"7,row 7,1007") && lines.contains(&"1200,row 1200,2200"));
    // A value of the invisible column edited: NULL in row 1.
    app.focus = Focus::Results;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (0, 2);
    app.dispatch(Action::Edit(EditAction::SetNull));
    let pending = |a: &App| matches!(&a.tab().results, Results::Rows(rs) if !rs.edit.batch.is_empty());
    pump(&mut app, &mut rx, 10, pending).await;
    app.dispatch(Action::Edit(EditAction::Apply));
    press(&mut app, 'y');
    pump(&mut app, &mut rx, 30, |a| idle(a) && !pending(a)).await;
    let mut c = side(&admin).await;
    let secret: Option<Option<i64>> = c.query_first(format!("SELECT secret FROM {t} WHERE id = 1")).await.unwrap();
    assert_eq!(secret, Some(None), "the edit stored NULL: {:?}", notes(&app));
    let other: Option<Option<i64>> = c.query_first(format!("SELECT secret FROM {t} WHERE id = 2")).await.unwrap();
    assert_eq!(other, Some(Some(1002)), "only that row");
    let _ = c.disconnect().await;
    // Left out again: the plain read.
    app.dispatch(Action::Table(TableAction::Invisible));
    pump(&mut app, &mut rx, 30, |a| idle(a) && column_names(a).len() == 2).await;
    assert_eq!(sent(&app), [format!("SELECT * FROM `shop`.`{table}`")]);
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every row of a table tab whose table has an `INVISIBLE` column it does not read (MySQL and
/// MariaDB): read by the table's key in chunks, not by running the tab's statement again, and
/// written with the columns `SELECT *` shows. 12,000 rows, more than the first chunk reads.
/// Makes `shop.zz_it_invisexp_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_tab_with_an_invisible_column_exports_by_its_key() {
    use datarig_tui::app::action::Action;
    let Some((url, admin)) = urls("a_table_tab_with_an_invisible_column_exports_by_its_key") else { return };
    let table = format!("zz_it_invisexp_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40), secret INT NULL INVISIBLE)"),
            format!(
                "INSERT INTO {t} (id, v, secret) \
                 WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
                 SELECT g.n, CONCAT('row ', g.n), g.n + 1000 \
                 FROM (SELECT a.i + b.i * 100 + c.i * 10000 + 1 AS n FROM d a, d b, d c WHERE c.i < 2) g \
                 WHERE g.n <= 12000"
            ),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-myinvisexp-{}", std::process::id()));
    let (mut app, mut rx) = by_value_app(&url, &table, &dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 > 0).await;
    assert_eq!(column_names(&app), ["id", "v"], "the columns `SELECT *` shows");
    let path = dir.join("all.csv");
    let req = app.export_request(&format!("all {}", path.display())).unwrap();
    app.start_export(req);
    let id = app.tab().id;
    pump(&mut app, &mut rx, 60, |a| !a.exporting(id)).await;
    let first = format!(
        "Reads the table in chunks by its key for the export, the first one: \
         SELECT * FROM `shop`.`{table}` ORDER BY `id` LIMIT 10000"
    );
    assert!(notes(&app).contains(&first), "{:?}", notes(&app));
    let csv = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.remove(0), "id,v", "{}", &csv[..csv.len().min(200)]);
    // More rows than the first chunk reads: the rest came in the next one, after its last key.
    assert_eq!(lines.len(), 12_000);
    assert_eq!((lines[0], lines[9_999], lines[11_999]), ("1,row 1", "10000,row 10000", "12000,row 12000"));
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table tab of a MariaDB system-versioned table (`WITH SYSTEM VERSIONING`, with history)
/// works as one of any table: it pages, counts and filters by value. Makes
/// `shop.zz_it_versioned_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_mariadb_table_tab_of_a_system_versioned_table_pages_counts_and_filters() {
    let test = "a_mariadb_table_tab_of_a_system_versioned_table_pages_counts_and_filters";
    let Some((url, admin)) = urls(test) else { return };
    if !mariadb(&url).await {
        only_on_mariadb(test);
        return;
    }
    let table = format!("zz_it_versioned_{}", std::process::id());
    let t = format!("shop.{table}");
    let _t = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40)) WITH SYSTEM VERSIONING"),
            fill_1200(&t, "id, v", "g.n, CONCAT('old ', g.n)"),
            format!("UPDATE {t} SET v = CONCAT('row ', id)"),
        ],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let dir = std::env::temp_dir().join(format!("datarig-it-myversioned-{}", std::process::id()));
    a_table_tab_pages_counts_and_filters(&url, &table, &dir).await;
}

/// An Apply refused because the session's `sql_notes` is off says to run `SET SESSION sql_notes
/// = 1` in the tab. That statement runs without asking to drop the pending change (it asked,
/// and following the advice lost the change); any other statement still asks. The change stays
/// and the next Apply sends it. Makes `shop.zz_it_notes_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn the_setting_an_apply_refusal_advises_keeps_the_pending_change() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let Some((url, admin)) = urls("the_setting_an_apply_refusal_advises_keeps_the_pending_change") else { return };
    let t = format!("shop.zz_it_notes_{}", std::process::id());
    let _made = Made::make(
        &admin,
        &[format!("CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(10))"), format!("INSERT INTO {t} VALUES (1, 'a')")],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, "notes", None).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 15, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let pending = |a: &App| match &a.tab().results {
        Results::Rows(rs) => rs.edit.batch.counts().total(),
        _ => 0,
    };
    let told = |a: &App| {
        let status = a.tab().status.as_ref().map(|n| n.render(&a.i18n).to_string()).unwrap_or_default();
        let flashed = a.transient.as_ref().map(|(n, _)| n.render(&a.i18n).to_string()).unwrap_or_default();
        format!("{status} / {flashed}")
    };
    run(&mut app, &mut rx, "SET SESSION sql_notes = 0").await;
    run(&mut app, &mut rx, &format!("SELECT id, v FROM {t}")).await;
    app.focus = Focus::Results;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (0, 1);
    app.dispatch(Action::Edit(EditAction::SetNull));
    pump(&mut app, &mut rx, 15, |a| pending(a) == 1).await;
    // Applied: asked on the status line, `y` sends it.
    async fn apply(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) {
        app.dispatch(Action::Edit(EditAction::Apply));
        pump(app, rx, 15, |a| a.ask.is_some()).await;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        term.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        press(app, 'y');
    }
    apply(&mut app, &mut rx).await;
    pump(&mut app, &mut rx, 15, |a| told(a).contains("sql_notes is off")).await;
    assert_eq!(pending(&app), 1, "{}", told(&app));
    // Any other statement asks first; Enter keeps the change.
    app.run(vec!["SELECT 1".into()]);
    assert!(app.overlays.confirm().is_some(), "asked: {}", told(&app));
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    assert_eq!(pending(&app), 1, "kept: {}", told(&app));
    // The advice: run at once, the change kept.
    app.run(vec!["SET SESSION sql_notes = 1".into()]);
    assert!(app.overlays.confirm().is_none(), "not asked: {}", told(&app));
    if app.overlays.run_confirm().is_some() {
        press(&mut app, 'y');
    }
    pump(&mut app, &mut rx, 30, idle).await;
    assert_eq!(pending(&app), 1, "kept: {}", told(&app));
    // The run's Messages show; the changes are in their tab (`Space d p`).
    app.dispatch(Action::Edit(EditAction::Preview));
    apply(&mut app, &mut rx).await;
    pump(&mut app, &mut rx, 15, |a| pending(a) == 0).await;
    assert!(told(&app).contains("Applied 1 change"), "{}", told(&app));
    let mut c = side(&url).await;
    let v: Option<Option<String>> = c.query_first(format!("SELECT v FROM {t} WHERE id = 1")).await.unwrap();
    let _ = c.disconnect().await;
    assert_eq!(v, Some(None), "set to NULL");
}

/// The connection cut under a statement that writes: the server runs it to its end and commits it
/// all the same, and the app says that it is not known. Makes `shop.zz_it_lost_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_whose_connection_is_cut_is_committed_and_not_known() {
    let Some((url, admin)) = urls("a_write_whose_connection_is_cut_is_committed_and_not_known") else { return };
    let t = format!("shop.zz_it_lost_{}", std::process::id());
    let made = [format!("CREATE TABLE {t} (x INT)")];
    let _made = Made::make(&admin, &made, &[format!("DROP TABLE IF EXISTS {t}")]).await;
    for (x, answer) in [(1, false), (2, true)] {
        let line = import_live::run::Proxy::to(lost_live::address(&url)).await;
        let (mut app, mut rx) = app_on(&lost_live::through(&url, &line), "lost", None).await;
        let written = async || {
            let mut c = side(&url).await;
            let n: Option<u64> = c.query_first(format!("SELECT COUNT(*) FROM {t} WHERE x = {x}")).await.unwrap();
            let _ = c.disconnect().await;
            n == Some(1)
        };
        let sql = format!("INSERT INTO {t} SELECT {x} FROM (SELECT SLEEP(1.5)) s");
        let there = lost_live::under_a_write(&mut app, &mut rx, &line, &sql, (answer, false), written).await;
        let there = there.expect("a query for the lost session");
        let open = async || {
            let mut c = side(&url).await;
            let n: Option<u64> = c.query_first(there.as_str()).await.unwrap();
            let _ = c.disconnect().await;
            n
        };
        if !answer {
            assert_eq!(open().await, Some(1), "it still runs: {there}");
        }
        let start = Instant::now();
        while !written().await {
            assert!(start.elapsed() < Duration::from_secs(15), "the server gave it up");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        while open().await != Some(0) {
            assert!(start.elapsed() < Duration::from_secs(15), "it is still there: {there}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Values typed, pasted, set to NULL and filled in a grid whose columns were moved (#365), one of
/// them hidden, a new row and a row deleted, applied: each value is in the column it was put in on
/// screen. Makes `shop.zz_it_order_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn changes_in_moved_columns_go_where_they_show() {
    let Some((url, admin)) = urls("changes_in_moved_columns_go_where_they_show") else { return };
    let t = format!("shop.zz_it_order_{}", std::process::id());
    let _made = Made::make(
        &admin,
        &[format!("CREATE TABLE {t} ({})", order_live::columns("varchar(20)")), order_live::insert(&t)],
        &[format!("DROP TABLE IF EXISTS {t}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, "order", None).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 15, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    order_live::changes_go_where_they_show(&mut app, &mut rx, &t).await;
}

/// `g d` and `g r` (#324) on MySQL and MariaDB: a key of two columns (decimal and text with a
/// quote) between tables of mixed-case names (compared as `lower_case_table_names` says), keys to
/// unique keys of DATETIME, TIMESTAMP and VARBINARY, each opening the table filtered to the row
/// it joins; a NULL key refused; a row written with `FOREIGN_KEY_CHECKS=0` that points to nothing
/// opens with no row and says so; a key to a table of a database the user may not see is refused
/// as "does not exist or you cannot see it"; `K` (#895) peeks at the same rows below the cell.
/// Makes databases `zz_follow_<pid>` and
/// `zz_follow_<pid>_h` and the user's grant on the first, and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_opens_the_rows_it_joins() {
    use follow_live::{follow, grid_rows, on_key, peek, rows_of, tab_with};
    let Some((url, admin)) = urls("following_a_key_opens_the_rows_it_joins") else { return };
    let db = format!("zz_follow_{}", std::process::id());
    let user = datarig_core::profile::dsn::parse(&url).unwrap().user;
    // Taken back when the test ends (a grant never given makes the revoke fail: only warned).
    let _grant =
        Made { admin: admin.clone(), undo: vec![format!("REVOKE ALL PRIVILEGES ON {db}.* FROM '{user}'@'%'")] };
    let _made = Made::make(
        &admin,
        &[
            format!("CREATE DATABASE {db}"),
            format!("CREATE DATABASE {db}_h"),
            format!("CREATE TABLE {db}_h.h (id INT PRIMARY KEY)"),
            format!(
                "CREATE TABLE {db}.ZzParent (a DECIMAL(10,2), b VARCHAR(40), at DATETIME UNIQUE, ts TIMESTAMP NULL UNIQUE, \
                 bin VARBINARY(8) UNIQUE, note VARCHAR(20), PRIMARY KEY (a, b))"
            ),
            format!(
                "CREATE TABLE {db}.ZzChild (id INT PRIMARY KEY, a DECIMAL(10,2), b VARCHAR(40), at DATETIME, \
                 ts TIMESTAMP NULL, bin VARBINARY(8), h INT, \
                 CONSTRAINT zz_child_parent FOREIGN KEY (a, b) REFERENCES {db}.ZzParent (a, b), \
                 CONSTRAINT zz_child_at FOREIGN KEY (at) REFERENCES {db}.ZzParent (at), \
                 CONSTRAINT zz_child_ts FOREIGN KEY (ts) REFERENCES {db}.ZzParent (ts), \
                 CONSTRAINT zz_child_bin FOREIGN KEY (bin) REFERENCES {db}.ZzParent (bin), \
                 CONSTRAINT zz_child_h FOREIGN KEY (h) REFERENCES {db}_h.h (id))"
            ),
            format!("INSERT INTO {db}_h.h VALUES (4)"),
            format!(
                "INSERT INTO {db}.ZzParent VALUES (1.50, 'it''s', '2026-11-10 09:30:00', '2026-11-10 09:30:00', 0x01AB, 'plain')"
            ),
            format!(
                "INSERT INTO {db}.ZzChild VALUES (1, 1.50, 'it''s', '2026-11-10 09:30:00', '2026-11-10 09:30:00', 0x01AB, 4), \
                 (2, NULL, NULL, NULL, NULL, NULL, NULL)"
            ),
            // Written with the checks off: row 3 points to nothing.
            "SET FOREIGN_KEY_CHECKS = 0".to_string(),
            format!("INSERT INTO {db}.ZzChild VALUES (3, 9.99, 'gone', NULL, NULL, NULL, NULL)"),
            "SET FOREIGN_KEY_CHECKS = 1".to_string(),
            format!("GRANT SELECT ON {db}.* TO '{user}'@'%'"),
        ],
        &[
            format!("DROP DATABASE IF EXISTS {db}"),
            format!("DROP DATABASE IF EXISTS {db}_h"),
        ],
    )
    .await;
    let mine = format!("{}/{db}", url.rsplit_once('/').unwrap().0);
    let (mut app, mut rx) = app_on(&mine, &format!("follow{}", std::process::id()), None).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 15, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    assert_eq!(rows_of(&mut app, &mut rx, &format!("SELECT * FROM {db}.ZzChild ORDER BY id")).await, 3);
    let console = app.tabs.active_index();
    let p = format!("{db}.ZzParent");
    let two = "`a` = 1.50 AND `b` = 'it''s'";
    let (table, filter, rows, said) = follow(&mut app, &mut rx, console, 0, "b", 'd', None).await.opened();
    assert_eq!((table.as_str(), filter.as_str(), rows), (p.as_str(), two, 1), "{said}");
    // A TIMESTAMP as the instant it was read (in UTC, converted to the session's zone as it runs).
    for (col, want) in
        [("at", "`at` = '2026-11-10 09:30:00'"), ("ts", "`ts` = CONVERT_TZ('"), ("bin", "`bin` = X'01AB'")]
    {
        let (table, filter, rows, said) = follow(&mut app, &mut rx, console, 0, col, 'd', None).await.opened();
        assert_eq!((table.as_str(), rows), (p.as_str(), 1), "{col}: {filter} {said}");
        assert!(filter.starts_with(want) && (col == "ts" || filter == want), "{col}: {filter}");
    }
    let said = follow(&mut app, &mut rx, console, 1, "a", 'd', None).await.refused();
    assert_eq!(said, "The row references nothing: a is NULL");
    let (_, filter, rows, said) = follow(&mut app, &mut rx, console, 2, "a", 'd', None).await.opened();
    assert_eq!((filter.as_str(), rows), ("`a` = 9.99 AND `b` = 'gone'", 0));
    assert_eq!(said, "No row matches: the row the key points to was not found");
    let said = follow(&mut app, &mut rx, console, 0, "h", 'd', None).await.refused();
    assert_eq!(said, format!("The key references {db}_h.h, which does not exist or which you cannot see"));
    let parent = tab_with(&app, two);
    let (table, filter, rows, _) =
        follow(&mut app, &mut rx, parent, 0, "a", 'r', Some("zz_child_parent")).await.opened();
    assert_eq!((table, filter.as_str(), rows), (format!("{db}.ZzChild"), two, 1));
    // `K` (#895): below the cell, the same rows the tabs of `g d` and `g r` opened.
    let child = grid_rows(&app);
    assert!(app.tabs.activate(parent));
    let referenced = grid_rows(&app);
    // The underline (#963): a foreign key's value and each column of a key other rows reference;
    // not a plain column of the referenced row, where `K` still acts.
    assert_eq!(on_key(&mut app, console, 0, "a"), (true, true), "a foreign key's value");
    for (col, key) in [("a", true), ("b", true), ("at", true), ("ts", true), ("bin", true), ("note", false)] {
        assert_eq!(on_key(&mut app, parent, 0, col), (true, key), "{col}");
    }
    assert_eq!(peek(&mut app, &mut rx, console, 0, "b", None).await.rows(), referenced);
    assert_eq!(peek(&mut app, &mut rx, parent, 0, "a", Some("zz_child_parent")).await.rows(), child);
    assert_eq!(peek(&mut app, &mut rx, console, 1, "a", None).await.refused(), "The row references nothing: a is NULL");
    let said = peek(&mut app, &mut rx, console, 2, "a", None).await.text();
    assert_eq!(said, "No row matches: the row the key points to was not found");
    app.dispatch(datarig_tui::app::action::Action::Quit);
}

/// Following a key between two types on MySQL and MariaDB (#922): InnoDB checks a key by the
/// values as it stores them, a filter compares them as SQL does. `g d`, `g r` and `K` show exactly
/// the rows the key joins, or are refused; keys whose types compare alike are followed both ways.
/// Makes database `zz_follow_types_<pid>` and the user's grant on it, and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_key_between_types_shows_the_rows_it_joins() {
    use follow_live::{Pair, wrong};
    let Some((url, admin)) = urls("following_a_key_between_types_shows_the_rows_it_joins") else { return };
    let db = format!("zz_follow_types_{}", std::process::id());
    let user = datarig_core::profile::dsn::parse(&url).unwrap().user;
    let _grant =
        Made { admin: admin.clone(), undo: vec![format!("REVOKE ALL PRIVILEGES ON {db}.* FROM '{user}'@'%'")] };
    let pair = |name, parent, child, parents, children, open| Pair { name, parent, child, parents, children, open };
    // A collation that does not pad with spaces.
    let (vc, ch) = match mariadb(&url).await {
        true => ("VARCHAR(20) COLLATE utf8mb4_nopad_bin", "CHAR(5) COLLATE utf8mb4_nopad_bin"),
        false => ("VARCHAR(20) COLLATE utf8mb4_0900_bin", "CHAR(5) COLLATE utf8mb4_0900_bin"),
    };
    let pairs = [
        pair("vc_ch", vc, ch, "(1, 'ab ')", "(1, 'ab', 1)", ""),
        pair("ch_vc", ch, vc, "(1, 'ab')", "(1, 'ab   ', 1)", ""),
        pair("enum_enum", "ENUM('a','b')", "ENUM('b','a')", "(1, 'a'), (2, 'b')", "(1, 'b', 1), (2, 'a', 2)", ""),
        pair("year_enum", "YEAR", "ENUM('a','b')", "(1, 1901)", "(1, 'a', 1)", ""),
        pair("dec_dec", "DECIMAL(10,2)", "DECIMAL(10,4)", "(1, 1.50)", "(1, 0.0306, 1)", ""),
        pair(
            "pad_vc_ch",
            "VARCHAR(20) COLLATE utf8mb4_bin",
            "CHAR(5) COLLATE utf8mb4_bin",
            "(1, 'ab ')",
            "(1, 'ab', 1)",
            "dr",
        ),
        pair(
            "pad_ch_vc",
            "CHAR(5) COLLATE utf8mb4_bin",
            "VARCHAR(20) COLLATE utf8mb4_bin",
            "(1, 'ab')",
            "(1, 'ab ', 1)",
            "dr",
        ),
        pair("vc_vc", vc, "VARCHAR(30)", "(1, 'ab'), (2, 'ab ')", "(1, 'ab', 1), (2, 'ab ', 2)", "dr"),
        pair("enum_more", "ENUM('a','b')", "ENUM('a','b','c')", "(1, 'a'), (2, 'b')", "(1, 'b', 2), (2, 'a', 1)", "dr"),
        pair("bin_varbin", "BINARY(5)", "VARBINARY(20)", "(1, 'ab')", "(1, 0x6162000000, 1)", "dr"),
        pair("varbin_bin", "VARBINARY(20)", "BINARY(5)", "(1, 0x6162000000)", "(1, 'ab', 1)", "dr"),
        pair("bool_tiny", "BOOLEAN", "TINYINT", "(1, 1)", "(1, 1, 1)", "dr"),
        pair("dec_same", "DECIMAL(10,2)", "DECIMAL(9,2)", "(1, 1.50)", "(1, 1.50, 1)", "dr"),
        pair(
            "dt_dt",
            "DATETIME(3)",
            "DATETIME(4)",
            "(1, '2024-01-01 10:00:00.5')",
            "(1, '2024-01-01 10:00:00.5', 1)",
            "dr",
        ),
    ];
    let mut setup = vec![format!("CREATE DATABASE {db} CHARACTER SET utf8mb4")];
    for p in &pairs {
        let child = if p.name == "vc_vc" { p.parent.replace("(20)", "(30)") } else { p.child.to_string() };
        setup.extend([
            format!("CREATE TABLE {db}.p_{} (n INT PRIMARY KEY, v {} NOT NULL, UNIQUE KEY (v))", p.name, p.parent),
            format!(
                "CREATE TABLE {db}.c_{0} (id INT PRIMARY KEY, v {child}, pn INT, UNIQUE KEY (v), \
                 FOREIGN KEY (v) REFERENCES {db}.p_{0} (v))",
                p.name
            ),
            format!("INSERT INTO {db}.p_{} VALUES {}", p.name, p.parents),
            format!("INSERT INTO {db}.c_{} VALUES {}", p.name, p.children),
        ]);
    }
    setup.push(format!("GRANT SELECT ON {db}.* TO '{user}'@'%'"));
    let _made = Made::make(&admin, &setup, &[format!("DROP DATABASE IF EXISTS {db}")]).await;
    let mine = format!("{}/{db}", url.rsplit_once('/').unwrap().0);
    let (mut app, mut rx) = app_on(&mine, &format!("types{}", std::process::id()), None).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 15, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let mut all = Vec::new();
    for p in &pairs {
        all.extend(wrong(&mut app, &mut rx, &db, p).await);
    }
    app.dispatch(datarig_tui::app::action::Action::Quit);
    assert!(all.is_empty(), "{} wrong:\n{}", all.len(), all.join("\n"));
}

/// The explorer's export of `tables` of `schema` as `format` into folder `out` (its views agreed
/// to), to its end.
async fn export_tables(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    schema: &str,
    tables: &[(&str, datarig_core::export::tables::Kind)],
    format: datarig_tui::app::export::ExportFormat,
    out: &std::path::Path,
) {
    use datarig_tui::app::export::{TablesRequest, TablesTarget};
    let req = TablesRequest {
        profile: first(app),
        database: None,
        schema: schema.into(),
        tables: tables.iter().map(|(n, k)| (n.to_string(), k.clone())).collect(),
        format,
        csv: Default::default(),
        target: TablesTarget::Folder(out.to_path_buf()),
        replace: Default::default(),
        confirmed: true,
    };
    app.start_tables_export(req).unwrap();
    pump(app, rx, 60, |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
}

/// What a table tab of `schema.name` (read in dialect `d`) writes when it exports every row as
/// `format` to `path`.
async fn tab_file(
    app: &mut App,
    rx: &mut UnboundedReceiver<AppEvent>,
    d: Dialect,
    (schema, name): (&str, &str),
    format: &str,
    path: &std::path::Path,
) -> Vec<u8> {
    let table = datarig_tui::app::tabs::TableRef { schema: schema.into(), name: name.into() };
    app.tab_mut().doc.table = Some(table.clone());
    run(app, rx, &table.query(d)).await;
    let req = app.export_request(&format!("{format} all {}", path.display())).unwrap();
    app.start_export(req);
    let id = app.tab().id;
    pump(app, rx, 60, |a| !a.exporting(id)).await;
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e} ({:?})", path.display(), app.tab().status))
}

/// A table with a key, one without, and a view, exported from the explorer as CSV and as
/// Parquet: each file is byte for byte the file a table tab's export of every row writes. Makes
/// database `zz_exptab_<pid>` and the user's grant on it, and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn the_explorer_exports_tables_as_a_table_tab_does() {
    use datarig_core::export::tables::Kind;
    use datarig_tui::app::export::{ExportFormat, TableState};
    let Some((url, admin)) = urls("the_explorer_exports_tables_as_a_table_tab_does") else { return };
    let db = format!("zz_exptab_{}", std::process::id());
    let user = datarig_core::profile::dsn::parse(&url).unwrap().user;
    let _grant =
        Made { admin: admin.clone(), undo: vec![format!("REVOKE ALL PRIVILEGES ON {db}.* FROM '{user}'@'%'")] };
    let rows = "WITH RECURSIVE d (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 99) \
                SELECT g.n, IF(g.n % 7 = 0, NULL, CONCAT(CONVERT(X'ED959C' USING utf8mb4), ', \"', g.n)), g.n * 1.25, \
                TIMESTAMP '2026-01-01 00:00:00' + INTERVAL g.n MINUTE, g.n % 2 \
                FROM (SELECT a.i + b.i * 100 + 1 AS n FROM d a, d b) g WHERE g.n <= 1200";
    let cols = "(id INT{key}, v VARCHAR(40), n DECIMAL(10,2), at DATETIME, ok TINYINT(1))";
    let _made = Made::make(
        &admin,
        &[
            format!("CREATE DATABASE {db} CHARACTER SET utf8mb4"),
            format!("CREATE TABLE {db}.zz_k {}", cols.replace("{key}", " PRIMARY KEY")),
            format!("INSERT INTO {db}.zz_k {rows}"),
            format!("CREATE TABLE {db}.zz_n {}", cols.replace("{key}", "")),
            format!("INSERT INTO {db}.zz_n {rows}"),
            format!("CREATE VIEW {db}.zz_v AS SELECT * FROM {db}.zz_k WHERE id % 3 = 0"),
            format!("GRANT SELECT, SHOW VIEW ON {db}.* TO '{user}'@'%'"),
        ],
        &[format!("DROP DATABASE IF EXISTS {db}")],
    )
    .await;
    let d = if mariadb(&url).await { Dialect::MariaDb(Default::default()) } else { Dialect::MySql(Default::default()) };
    let dir = std::env::temp_dir().join(format!("datarig-tui-mysql-tables-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (mut app, mut rx) = app_on(&url, &format!("mt{}", std::process::id()), None).await;
    let tables = [("zz_k", Kind::Table), ("zz_n", Kind::Table), ("zz_v", Kind::View)];
    for (format, name) in [(ExportFormat::Csv, "csv"), (ExportFormat::Parquet, "parquet")] {
        let out = dir.join(format!("job-{name}"));
        export_tables(&mut app, &mut rx, &db, &tables, format, &out).await;
        let job = app.tables_export().unwrap();
        let states: Vec<&TableState> = job.tables.iter().map(|t| &t.state).collect();
        assert!(states.iter().all(|t| matches!(t, TableState::Done { .. })), "{states:?}");
        assert_eq!(job.tables.iter().map(|t| t.keyset).collect::<Vec<_>>(), [Some(true), Some(false), Some(false)]);
        for (table, _) in &tables {
            let job_file = std::fs::read(out.join(format!("{table}.{name}"))).unwrap();
            let tab =
                tab_file(&mut app, &mut rx, d, (&db, table), name, &dir.join(format!("tab-{table}.{name}"))).await;
            assert!(job_file == tab, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    // As SQL the explorer writes what the tab does, too.
    for (format, name, tables) in
        [(ExportFormat::SqlInsert, "insert", &tables[..2]), (ExportFormat::SqlUpdate, "update", &tables[..1])]
    {
        let out = dir.join(format!("job-{name}"));
        export_tables(&mut app, &mut rx, &db, tables, format, &out).await;
        let job = app.tables_export().unwrap();
        assert!(job.tables.iter().all(|t| matches!(t.state, TableState::Done { .. })), "{:?}", job.tables[0].state);
        for (table, _) in tables {
            let job_file = std::fs::read(out.join(format!("{table}.sql"))).unwrap();
            let path = dir.join(format!("tab-{table}-{name}.sql"));
            let tab = tab_file(&mut app, &mut rx, d, (&db, table), name, &path).await;
            assert!(!tab.is_empty() && job_file == tab, "{table} as {name}: the job's file differs from the tab's");
        }
    }
    let csv = std::fs::read_to_string(dir.join("job-csv").join("zz_k.csv")).unwrap();
    assert_eq!(csv.lines().count(), 1_201);
    app.dispatch(datarig_tui::app::action::Action::Quit);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A value MySQL or MariaDB would store as another one is said at the cell, and one it stores as typed
/// is taken, in a row and in a new one: `0` in an `AUTO_INCREMENT` column (the next number, in a
/// new row only), a `binary(n)` (filled up with zeros), and MySQL's `json`, which keeps numbers as
/// doubles and one of two equal keys (MariaDB's keeps the text). Makes tables `shop.zz_it_kept_<pid>_<n>` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_the_server_would_change_is_said_at_the_cell() {
    use stored_live::{Case, case};
    let Some((url, admin)) = urls("a_value_the_server_would_change_is_said_at_the_cell") else { return };
    let maria = mariadb(&url).await;
    let auto = "int NOT NULL AUTO_INCREMENT, KEY (v)";
    let json = |typed, mysql: Option<&'static str>| case("json", typed, if maria { Some(typed) } else { mysql });
    let mut cases = vec![
        Case { ty: auto.into(), typed: "0", row: Some("0"), new: None, key: true },
        case(auto, "7", Some("7")),
        // The bytes of U+6659, which it gives back.
        case("varchar(9) CHARACTER SET cp932", "\u{6661}", None),
        case("varchar(9) CHARACTER SET cp932", "\u{6659}", Some("\u{6659}")),
        case("varchar(9) CHARACTER SET ujis", "\u{6661}", Some("\u{6661}")),
        case("binary(4)", "0x01", None),
        case("binary(4)", "0x01000000", Some("0x01000000")),
        case("varbinary(4)", "0x01", Some("0x01")),
        // A zero with a sign was the year 2000.
        case("year", "-0", None),
        case("year", "+0", None),
        case("year", "0", Some("0000")),
        case("year", "2026", Some("2026")),
        // The same members: no other value.
        case("set('a','b')", "b,a", Some("a,b")),
        case("set('a','b')", "a,a", Some("a")),
        case("set('a','b')", "", Some("")),
        // Another spelling of a label, stored as the label is written.
        case("set('a','b')", "B", None),
        case("set('a','b')", "a,B", None),
        json(r#"{"a": 123456789012345678901234567890}"#, None),
        json(r#"{"a": 0.1000000000000000055}"#, None),
        json(r#"{"a": 1, "a": 2}"#, None),
        json(r#"{"b": {"a": 1, "a": 1}}"#, None),
        json(r#"{"a": 18446744073709551615}"#, Some(r#"{"a": 18446744073709551615}"#)),
        json(r#"{"a": -9223372036854775808}"#, Some(r#"{"a": -9223372036854775808}"#)),
        json(r#"{"a": 0.1}"#, Some(r#"{"a": 0.1}"#)),
        json(r#"[1, {"a": "1, 1"}, {"a": null}]"#, Some(r#"[1, {"a": "1, 1"}, {"a": null}]"#)),
    ];
    if maria {
        cases.extend([
            case("varchar(3) COMPRESSED", "abcd", None),
            case("varchar(3) COMPRESSED", "\u{d55c}\u{ae00}a", Some("\u{d55c}\u{ae00}a")),
            case("varbinary(3) COMPRESSED", "0x01020304", None),
            case("varbinary(3) COMPRESSED", "0x010203", Some("0x010203")),
        ]);
    }
    cases.extend([stored_live::long("longtext"), stored_live::long_without_key("longtext")]);
    let prefix = format!("shop.zz_it_kept_{}_", std::process::id());
    let made = (0..cases.len()).map(|n| stored_live::table(&prefix, n)).chain([format!("{prefix}z0")]);
    let undo: Vec<String> = made.map(|t| format!("DROP TABLE IF EXISTS {t}")).collect();
    let mut create = stored_live::create(&prefix, &cases, |c| if c.ty == "json" { "'[]'" } else { "1" });
    create.extend(stored_live::create(&format!("{prefix}z"), &[case(auto, "0", Some("0"))], |_| "1"));
    let _made = Made::make(&admin, &create, &undo).await;
    let (mut app, mut rx) = app_on(&url, "kept", None).await;
    let id = first(&app);
    pump(&mut app, &mut rx, 15, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    let mut wrong = stored_live::wrong(&mut app, &mut rx, &prefix, &cases).await;
    // The mode that stores a 0 as one, set in the session.
    run(&mut app, &mut rx, "SET SESSION sql_mode = CONCAT(@@sql_mode, ',NO_AUTO_VALUE_ON_ZERO')").await;
    wrong.extend(stored_live::wrong(&mut app, &mut rx, &format!("{prefix}z"), &[case(auto, "0", Some("0"))]).await);
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// A procedure that shows rows and then fails is said to have failed, with the server's words, run
/// alone and with a statement after it, which does not run. Makes `shop.zz_it_failed_<pid>` and
/// drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_procedure_that_fails_after_its_rows_is_said_to_have_failed() {
    use datarig_tui::app::runlog::StatementOutcome;
    let Some((url, admin)) = urls("a_procedure_that_fails_after_its_rows_is_said_to_have_failed") else { return };
    let name = format!("shop.zz_it_failed_{}", std::process::id());
    let body = "BEGIN SELECT 1 AS a; SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'zz stopped'; END";
    let _made = Made::make(
        &admin,
        &[format!("CREATE PROCEDURE {name}() {body}")],
        &[format!("DROP PROCEDURE IF EXISTS {name}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, "failed", None).await;
    for statements in [vec![format!("CALL {name}()")], vec![format!("CALL {name}()"), "SELECT 2".to_string()]] {
        app.run(statements.clone());
        if app.overlays.run_confirm().is_some() {
            press(&mut app, 'y');
        }
        pump(&mut app, &mut rx, 30, idle).await;
        let run: Vec<_> = app.tab().exec.run.statements.iter().map(|s| s.outcome.clone()).collect();
        let said = app.tab().status.as_ref().map(|n| n.render(&app.i18n).to_string()).unwrap_or_default();
        assert!(
            matches!(&run[0], StatementOutcome::Failed(why) if why.contains("zz stopped")),
            "{statements:?}: {run:?} / {said}"
        );
        assert!(said.contains("zz stopped"), "{statements:?}: {said}");
        assert!(run[1..].iter().all(|o| *o == StatementOutcome::NotRun), "{statements:?}: {run:?}");
    }
    run_ok(&mut app, &mut rx).await;
}

/// The same with its rows held open (`paging = "hold"`), more than a page of them: the failure
/// comes after the last page, the rows stay, and the next run is not told of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_procedure_that_fails_after_its_rows_is_said_to_have_failed() {
    use datarig_tui::app::runlog::StatementOutcome;
    let Some((url, admin)) = urls("a_held_procedure_that_fails_after_its_rows_is_said_to_have_failed") else { return };
    let (_t, t) = numbers(&admin, "tuiheldfail", 1234).await;
    let name = format!("shop.zz_it_heldfail_{}", std::process::id());
    let body =
        format!("BEGIN SELECT id FROM {t} ORDER BY id; SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'zz stopped'; END");
    let _made = Made::make(
        &admin,
        &[format!("CREATE PROCEDURE {name}() {body}")],
        &[format!("DROP PROCEDURE IF EXISTS {name}")],
    )
    .await;
    let (mut app, mut rx) = app_on(&url, &format!("mf{}", std::process::id()), Some("it-hold")).await;
    app.run(vec![format!("CALL {name}()")]);
    if app.overlays.run_confirm().is_some() {
        press(&mut app, 'y');
    }
    let said = |a: &App| a.tab().status.as_ref().map(|n| n.render(&a.i18n).to_string()).unwrap_or_default();
    pump(&mut app, &mut rx, 30, |a| idle(a) && said(a).contains("zz stopped")).await;
    assert_eq!(shown_page(&app).1, 1234, "its rows stay");
    let run: Vec<_> = app.tab().exec.run.statements.iter().map(|s| s.outcome.clone()).collect();
    assert!(matches!(&run[0], StatementOutcome::Failed(why) if why.contains("zz stopped")), "{run:?}");
    run_ok(&mut app, &mut rx).await;
}

/// The session answers the next run as usual.
async fn run_ok(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) {
    run(app, rx, "SELECT 7").await;
    assert_eq!(shown_page(app), (Some("7".into()), 1), "{:?}", app.tab().status);
}

/// Every result set of a `CALL` has a result tab of its own (#1028), by the default paging and
/// held: the first one at once, while the status bar says that more is read and which key stops it.
/// A cancel and a failure keep the tabs shown until then. Makes procedures `shop.zz_it_sets_…` and
/// drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_shows_a_tab_for_each_result_set() {
    use datarig_tui::app::runlog::StatementOutcome;
    use datarig_tui::app::tabs::ResultKey;
    let Some((url, admin)) = urls("a_call_shows_a_tab_for_each_result_set") else { return };
    let name = |what: &str| format!("shop.zz_it_sets_{what}_{}", std::process::id());
    let long = "SELECT COUNT(*) FROM shop.users a, shop.users b, shop.users c WHERE a.id + b.id + c.id < 0";
    let bodies = [
        ("all", "SELECT 1 AS a; SELECT id FROM shop.users WHERE id <= 700 ORDER BY id; SELECT 3 AS c;".to_string()),
        ("slow", format!("SELECT 1 AS a; SELECT 2 AS b; {long};")),
        ("fails", "SELECT 1 AS a; SELECT 2 AS b; SELECT * FROM shop.zz_it_no_such_table;".to_string()),
    ];
    let make: Vec<String> = bodies
        .iter()
        .map(|(what, body)| format!("CREATE PROCEDURE {}() SQL SECURITY INVOKER BEGIN {body} END", name(what)))
        .collect();
    let drop: Vec<String> = bodies.iter().map(|(what, _)| format!("DROP PROCEDURE IF EXISTS {}", name(what))).collect();
    let _made = Made::make(&admin, &make, &drop).await;
    let key = |set: u32| ResultKey { statement: 0, set };
    let said = |a: &App| a.tab().status.as_ref().map(|n| n.render(&a.i18n).to_string()).unwrap_or_default();
    let rows = |app: &mut App, set: u32| {
        app.tab_mut().show_result(ResultKey { statement: 0, set });
        shown_page(app).1
    };
    let screen = |app: &mut App| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        term.draw(|f| datarig_tui::screens::draw(f, app)).unwrap();
        term.backend().to_string()
    };
    for (policy, tag) in [(None, "sets"), (Some("it-hold"), "setsheld")] {
        let (mut app, mut rx) = app_on(&url, &format!("{tag}{}", std::process::id()), policy).await;
        run(&mut app, &mut rx, &format!("CALL {}()", name("all"))).await;
        assert_eq!(app.tab().result_tabs(), [key(0), key(1), key(2)], "{tag}: {}", said(&app));
        assert_eq!([rows(&mut app, 0), rows(&mut app, 1), rows(&mut app, 2)], [1, 700, 1], "{tag}");
        assert!(screen(&mut app).contains("[1.3]"), "{tag}: {}", screen(&mut app));
        // The first one is there while the procedure runs on.
        app.run(vec![format!("CALL {}()", name("slow"))]);
        if app.overlays.run_confirm().is_some() {
            press(&mut app, 'y');
        }
        pump(&mut app, &mut rx, 20, |a| a.tab().result_tabs() == [key(0), key(1)]).await;
        let s = screen(&mut app);
        assert!(s.contains("Fetching more rows") && s.contains("Ctrl+C cancel"), "{tag}: said, with its key: {s}");
        assert!(app.tab().exec.running.is_some(), "{tag}: it runs on");
        app.cancel();
        pump(&mut app, &mut rx, 20, idle).await;
        let run: Vec<_> = app.tab().exec.run.statements.iter().map(|s| s.outcome.clone()).collect();
        assert_eq!(run, [StatementOutcome::Cancelled], "{tag}: {}", said(&app));
        assert_eq!(app.tab().result_tabs(), [key(0), key(1)], "{tag}: they stay");
        // A failure after two of them.
        self::run(&mut app, &mut rx, &format!("CALL {}()", name("fails"))).await;
        let run: Vec<_> = app.tab().exec.run.statements.iter().map(|s| s.outcome.clone()).collect();
        assert!(matches!(&run[0], StatementOutcome::Failed(_)), "{tag}: {run:?}");
        assert!(said(&app).contains("zz_it_no_such_table"), "{tag}: {}", said(&app));
        assert_eq!(app.tab().result_tabs(), [key(0), key(1)], "{tag}: they stay");
        run_ok(&mut app, &mut rx).await;
    }
}

/// A `CALL` whose first result set is more than the result keeps runs to its end all the same: its
/// rows past the limit are dropped and said to be missing, what the procedure does after them is
/// done, and its next result set comes. Makes tables and a procedure `shop.zz_it_…` and drops them.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_past_the_store_limit_runs_to_its_end() {
    use mysql_async::prelude::Queryable;
    let Some((url, admin)) = urls("a_call_past_the_store_limit_runs_to_its_end") else { return };
    let (_t, t) = numbers(&admin, "tuipast", 30_000).await;
    let (done, name) =
        (format!("shop.zz_it_pastdone_{}", std::process::id()), format!("shop.zz_it_past_{}", std::process::id()));
    let body = format!(
        "SELECT id, REPEAT('x', 2000) AS pad FROM {t} ORDER BY id; INSERT INTO {done} VALUES (1); \
         SELECT id, REPEAT('y', 2000) AS pad FROM {t} ORDER BY id LIMIT 12000;"
    );
    let _made = Made::make(
        &admin,
        &[
            format!("CREATE TABLE {done} (n INT)"),
            format!("CREATE PROCEDURE {name}() SQL SECURITY INVOKER BEGIN {body} END"),
        ],
        &[format!("DROP PROCEDURE IF EXISTS {name}"), format!("DROP TABLE IF EXISTS {done}")],
    )
    .await;
    // By the default paging, held, and inside the user's transaction.
    let ways = [("it-small", false), ("it-small-hold", false), ("it-small", true)];
    let mut wrong = Vec::new();
    for (held, (policy, tx)) in ways.into_iter().enumerate() {
        let tag = format!("mpast{held}{}", std::process::id());
        let (mut app, mut rx) = app_on(&url, &tag, Some(policy)).await;
        if tx {
            run(&mut app, &mut rx, "BEGIN").await;
        }
        run(&mut app, &mut rx, &format!("CALL {name}()")).await;
        let (tabs, kept, paging) = (app.tab().result_tabs().len(), shown_page(&app).1, app.tab().exec.paging);
        // Its second result set is cut too, and Messages says so.
        let said: Vec<String> = app.tab().exec.run.notes.iter().map(|n| n.render(&app.i18n).to_string()).collect();
        if said.iter().filter(|s| s.starts_with("Result 1.2: only its first")).count() != 1 {
            wrong.push(format!("{policy}, transaction {tx}: Messages says {said:?}"));
        }
        if tx {
            run(&mut app, &mut rx, "COMMIT").await;
        }
        let mut a = side(&admin).await;
        let n: Option<u32> = a.query_first(format!("SELECT COUNT(*) FROM {done}")).await.unwrap();
        a.query_drop(format!("DELETE FROM {done}")).await.unwrap();
        if n != Some(1) || tabs != 2 || !(500..30_000).contains(&kept) || paging != Paging::Stopped {
            wrong.push(format!("{policy}, transaction {tx}: INSERT ran {n:?}, {tabs} tabs, {kept} rows, {paging:?}"));
        }
        run_ok(&mut app, &mut rx).await;
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("datarig-it-{tag}")));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a file holds is in the table afterwards as it is (#362): every value the import's checks take
/// for a column of each type, put in alone and among others, and what an export wrote. The session is
/// strict and keeps a 0 in a numbered column, as the import's is. Makes tables of schema
/// `zz_it_import_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn the_values_an_import_takes_are_stored_as_they_are() {
    let Some((url, admin)) = urls("the_values_an_import_takes_are_stored_as_they_are") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_import_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    let mut live = import_live::Live::open(import_server(&admin, &s, maria)).await;
    let latin = "varchar(3) CHARACTER SET latin1";
    let mut types = vec![
        "tinyint",
        "tinyint(1)",
        "tinyint unsigned",
        "smallint",
        "mediumint",
        "int",
        "int unsigned",
        "bigint",
        "bigint unsigned",
        "year",
        "decimal(5,2)",
        "decimal(38,0)",
        "decimal(10,2) unsigned",
        "float",
        "double",
        "double unsigned",
        "double(10,2)",
        "date",
        "datetime",
        "datetime(3)",
        "timestamp NULL",
        "timestamp(6) NULL",
        "time",
        "time(3)",
        "char(3)",
        "varchar(3)",
        latin,
        "tinytext",
        "text",
        "longtext",
        "set('a','b')",
        "enum('a','abc','NULL')",
        "binary(3)",
        "varbinary(3)",
        "tinyblob",
        "blob",
        "bit(3)",
        "bit(64)",
        "json",
    ];
    if maria {
        // Its `json` is text with a check of the server's own.
        types.retain(|t| *t != "json");
        types.push("uuid");
        // The catalogue writes these with a comment after the type.
        types.extend(["varchar(3) COMPRESSED", "tinytext COMPRESSED", "varbinary(3) COMPRESSED", "blob COMPRESSED"]);
    }
    let mut wrong = live
        .taken_values_are_kept("t", &types, &|ty, text| {
            ty.starts_with("timestamp") || ty.contains("latin1") || (ty == "date" && text.contains("-00"))
        })
        .await;
    wrong.extend(live.kept_beside_any_other("b", &types).await);
    for ty in [
        "varchar(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci",
        "varchar(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
        "varchar(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin",
        "varchar(20) CHARACTER SET latin1 COLLATE latin1_swedish_ci",
        "varchar(20) CHARACTER SET latin1 COLLATE latin1_german2_ci",
        "varchar(20) CHARACTER SET euckr COLLATE euckr_korean_ci",
        "char(2) CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci",
    ] {
        wrong.extend(live.a_key_finds_what_its_index_does("alike", ty, import_live::ALIKE).await);
    }
    let mut cases: Vec<(&str, &[&str])> = vec![
        ("bigint unsigned", &["18446744073709551615", "0", "NULL"]),
        ("year", &["2026", "0"]),
        ("decimal(30,10)", &["12345678901234567890.0123456789", "-1.5"]),
        ("double", &["0.1", "1.7976931348623157e308", "5e-324", "0.30000000000000004", "1e15", "-0.0"]),
        ("datetime(6)", &["'2026-01-02 03:04:05.600000'", "'0001-01-01'"]),
        ("timestamp NULL", &["'2026-01-02 03:04:05'", "NULL"]),
        ("time(3)", &["'-838:59:58.999'", "'00:00:00'"]),
        ("char(5)", &["'ab'", "''"]),
        ("set('a','b')", &["'a,b'", "''"]),
        ("binary(3)", &["X'01'", "'abc'"]),
        ("bit(10)", &["5", "1023"]),
        ("json", &["'{\"a\": [1, 2.5, null, \"\\u00e9\"]}'", "'null'", "'18446744073709551615'"]),
    ];
    if maria {
        cases.push(("uuid", &["'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'"]));
    }
    wrong.extend(live.exported_values_come_back("x", &cases, None).await);
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The server of the import's tests, in schema `s`.
fn import_server<'a>(admin: &str, s: &'a str, maria: bool) -> import_live::Server<'a> {
    use datarig_core::driver::{EditFormat, MySqlEdit};
    use datarig_core::sql::dialect::{Dialect, MySqlMode};
    let mode = MySqlMode { no_auto_value_on_zero: true, ..MySqlMode::default() };
    let cfg =
        ConnectionConfig { name: "it".into(), dsn: Some(admin.into()), sslmode: "DISABLED".into(), ..profile(admin) };
    import_live::Server {
        driver: &datarig_driver_mysql::MyDriver,
        cfg,
        format: if maria { EditFormat::MariaDb } else { EditFormat::MySql(MySqlEdit::default()) },
        d: if maria { Dialect::MariaDb(mode) } else { Dialect::MySql(mode) },
        schema: s,
        single_is_shown_short: true,
        start: &["SET SESSION sql_mode = CONCAT(@@sql_mode, ',STRICT_ALL_TABLES,NO_AUTO_VALUE_ON_ZERO')"],
    }
}

/// MySQL's `json` stores some numbers with another last digit, which an import says beforehand
/// ([`datarig_core::edit::unsure_numbers`]): of 100,000 numbers of all sizes, few digits with large
/// exponents among them, none changes that was not said. MariaDB keeps the text. Makes a table of
/// schema `zz_it_jsonnum_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn mysql_changes_no_json_number_it_was_not_said_of() {
    const TEST: &str = "mysql_changes_no_json_number_it_was_not_said_of";
    let Some((url, admin)) = urls(TEST) else { return };
    if mariadb(&url).await {
        return not_on_mariadb(TEST, "its json is text");
    }
    let s = format!("zz_it_jsonnum_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let made = [format!("CREATE DATABASE {s}"), format!("CREATE TABLE {s}.t (n int PRIMARY KEY, v json)")];
    let _made = Made::make(&admin, &made, &undo).await;
    // The same numbers on every run (SplitMix64).
    let mut state = 362u64;
    let mut dice = move |below: u64| {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % below
    };
    let mut number = move || {
        let width = 1 + dice(18) as usize;
        let mut digits: String = (0..width).map(|_| char::from(b'0' + dice(10) as u8)).collect();
        digits.replace_range(..1, &(1 + dice(9)).to_string());
        let sign = if dice(2) == 0 { "-" } else { "" };
        match dice(3) {
            // A coordinate or an amount: the point somewhere in it.
            0 if width > 1 => {
                let at = 1 + dice(width as u64 - 1) as usize;
                format!("{sign}{}.{}", &digits[..at], &digits[at..])
            }
            1 => format!("{sign}{digits}e{}", dice(60) as i64 - 30),
            // The ends of what a double holds, less the digits.
            _ => format!("{sign}{digits}e{}", dice(560) as i64 - 290),
        }
    };
    let docs: Vec<Vec<String>> = (0..1000).map(|_| (0..100).map(|_| number()).collect()).collect();
    let mut live = import_live::Live::open(import_server(&admin, &s, false)).await;
    let rows: Vec<String> = (1..).zip(&docs).map(|(n, d)| format!("({n}, '[{}]')", d.join(", "))).collect();
    for some in rows.chunks(100) {
        live.run(&format!("INSERT INTO {s}.t VALUES {}", some.join(", "))).await;
    }
    let stored = live.run(&format!("SELECT v FROM {s}.t ORDER BY n")).await;
    let column = live.column("t", 1).await;
    let (mut changed, mut said, mut missed) = (0, 0, Vec::new());
    for (sent, row) in docs.iter().zip(&stored) {
        let kept = row[0].as_deref().unwrap().trim_matches(['[', ']']);
        for (sent, kept) in sent.iter().zip(kept.split(", ")) {
            let same = sent.parse::<f64>().unwrap().to_bits() == kept.parse::<f64>().unwrap().to_bits();
            let unsure = !datarig_core::edit::unsure_numbers(live.dialect(), &column, sent).is_empty();
            changed += usize::from(!same);
            said += usize::from(unsure);
            if !same && !unsure {
                missed.push(format!("{sent} is {kept}"));
            }
        }
    }
    println!("{changed} of 100,000 numbers changed, {said} were said to");
    assert!(missed.is_empty(), "{} changed without a word: {:?}", missed.len(), &missed[..missed.len().min(10)]);
    assert!(changed > 1000, "the server changes some: {changed}");
}

/// The imports of schema `s`, whose sessions start with `startup`.
fn imports<'a>(admin: &str, s: &'a str, maria: bool, startup: &[&str]) -> import_live::run::Imports<'a> {
    let statement = |sql: &&str| datarig_core::driver::SessionStatement {
        sql: sql.to_string(),
        per_transaction: None,
        identity: false,
    };
    let startup = startup.iter().map(statement).collect();
    import_live::run::Imports { server: import_server(admin, s, maria), startup }
}

/// An import puts every row into the table or none (#362), whatever stops it. Makes schema
/// `zz_it_all_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_puts_in_every_row_or_none() {
    let Some((url, admin)) = urls("an_import_puts_in_every_row_or_none") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_all_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    let im = imports(&admin, &s, maria, &[]);
    let words = import_live::run::Words {
        begin: "START TRANSACTION",
        wait_briefly: "SET SESSION lock_wait_timeout = 1",
        hold: &|t| vec![format!("LOCK TABLES {t} WRITE")],
        let_go: "UNLOCK TABLES",
        trigger: &|t, g, word| format!("CREATE TRIGGER {s}.{g} BEFORE INSERT ON {t} FOR EACH ROW SET NEW.v = '{word}'"),
        no_trigger: &|_, g| format!("DROP TRIGGER {s}.{g}"),
        reads: None,
        read_only: true,
        server: true,
    };
    import_live::run::all_or_none(&im, &words, "t_").await;
    let drop_index = |t: &str, i: &str| format!("DROP INDEX {i} ON {t}");
    // Each question sees the rows as they are then, and none that is not committed, whatever the session's level.
    for (prefix, level) in [
        ("s_", ""),
        ("u_", "SET SESSION TRANSACTION ISOLATION LEVEL READ UNCOMMITTED"),
        ("n_", "SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED"),
    ] {
        println!("{level}");
        let startup: &[&str] = if level.is_empty() { &[] } else { &[level] };
        let im = imports(&admin, &s, maria, startup);
        import_live::skip::leaves_out_what_is_there(&im, &words, &drop_index, prefix).await;
    }
}

/// The values of a JSON file (#1109). Makes schema `zz_it_json_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn the_values_of_a_json_file_are_stored_as_they_are() {
    use import_live::json::Want::{Is, Nested, No, Null};
    let Some((url, admin)) = urls("the_values_of_a_json_file_are_stored_as_they_are") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_json_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    let im = imports(&admin, &s, maria, &[]);
    let mut cases: Vec<(&str, &[_])> = vec![
        (
            "bigint",
            &[
                ("9007199254740993", Is("9007199254740993")),
                ("1.0", Is("1")),
                ("2e3", Is("2000")),
                ("null", Null),
                ("1.5", No),
                ("true", No),
                ("[1]", Nested),
            ],
        ),
        ("tinyint(1)", &[("true", Is("1")), ("false", Is("0")), ("5", Is("5")), ("\"true\"", No)]),
        (
            "decimal(30,10)",
            &[
                ("12345678901234567890.0123456789", Is("12345678901234567890.0123456789")),
                ("1.5e3", Is("1500.0000000000")),
                ("1e-11", No),
            ],
        ),
        ("double", &[("0.1", Is("0.1")), ("1e3", Is("1000"))]),
        (
            "varchar(20)",
            &[
                ("1.50", Is("1.50")),
                ("true", Is("true")),
                ("\"\\u00e9\\n\\\"\\\\\"", Is("\u{e9}\n\"\\")),
                ("{}", Nested),
            ],
        ),
        ("longtext", &[("\"{}\"", Is("{}")), ("{}", Nested)]),
        ("datetime(6)", &[("\"2026-01-02T03:04:05.5\"", Is("2026-01-02 03:04:05.500000")), ("20260102", No)]),
        ("varbinary(9)", &[("\"0x41\"", Is("0x41"))]),
    ];
    // MariaDB's is the text of the file; MySQL's has its own form, and no key twice.
    cases.push(if maria {
        (
            "json",
            &[
                ("{ \"a\": 1.0,\"a\":[2] }", Is("{ \"a\": 1.0,\"a\":[2] }")),
                ("\"x\"", Is("\"x\"")),
                ("1e400", Is("1e400")),
                ("null", Null),
            ],
        )
    } else {
        (
            "json",
            &[
                ("{\"b\":1.5,\"a\":[2]}", Is("{\"a\": [2], \"b\": 1.5}")),
                ("\"x\"", Is("\"x\"")),
                ("true", Is("true")),
                ("{\"a\":1,\"a\":1}", No),
                ("1e400", No),
                ("null", Null),
            ],
        )
    });
    import_live::json::values_are_kept(&im, "a", &cases).await;
    import_live::json::missing_keys_are_defaults(&im, "a", "datetime DEFAULT CURRENT_TIMESTAMP").await;
    import_live::json::an_export_comes_back(
        &im,
        "a",
        &[
            ("decimal(20,5)", &["1.5", "-12345678901234.5"]),
            ("double", &["0.1", "1e300"]),
            ("tinyint(1)", &["1", "0"]),
            ("varchar(40)", &["'{\"a\":1}'", "'null'", "''", "'a\\nb'"]),
            ("json", &["'{\"a\": [1.5, null], \"b\": \"x\"}'", "'\"s\"'"]),
            ("varbinary(9)", &["X'00FF'"]),
            ("bit(3)", &["b'101'"]),
            ("datetime(3)", &["'2026-01-02 03:04:05.678'"]),
            ("time", &["'-12:00:01'"]),
        ],
    )
    .await;
}

/// A line that hangs (#1106). Makes schema `zz_it_hung_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_on_a_line_that_hangs_is_closed() {
    let Some((url, admin)) = urls("a_connection_on_a_line_that_hangs_is_closed") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_hung_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    let words = import_live::hung::Words {
        begin: "START TRANSACTION",
        wait_briefly: "SET SESSION innodb_lock_wait_timeout = 1",
        minute: "SELECT SLEEP(60)",
        gives_up: Duration::from_secs(3),
    };
    import_live::hung::is_closed(&imports(&admin, &s, maria, &[]), &words, "t_").await;
}

/// The query for an import whose commit had no answer, where no key tells: a user who may not see the import's
/// session gets no 0, which would say that it has ended. Makes schema `zz_it_see_<pid>` and two users.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_another_user_may_not_see_is_not_said_to_have_ended() {
    use datarig_core::edit::{Decided, Mark, format};
    use import_live::run::text;
    let Some((url, admin)) = urls("a_session_another_user_may_not_see_is_not_said_to_have_ended") else { return };
    let maria = mariadb(&url).await;
    let pid = std::process::id();
    let s = format!("zz_it_see_{pid}");
    let users = [format!("zz_a_{pid}"), format!("zz_b_{pid}")];
    let mut make = vec![format!("CREATE DATABASE {s} CHARACTER SET utf8mb4"), format!("CREATE TABLE {s}.t (v int)")];
    let mut undo = vec![format!("DROP DATABASE IF EXISTS {s}")];
    for u in &users {
        make.push(format!("CREATE USER '{u}'@'%' IDENTIFIED BY 'zz-It-only-1'"));
        make.push(format!("GRANT SELECT, INSERT ON {s}.* TO '{u}'@'%'"));
        undo.push(format!("DROP USER IF EXISTS '{u}'@'%'"));
    }
    let _made = Made::make(&admin, &make, &undo).await;
    let at = admin.rfind('@').unwrap();
    let urls = users.each_ref().map(|u| format!("mysql://{u}:zz-It-only-1{}", &admin[at..]));
    let [own, other] = urls.each_ref().map(|u| imports(u, &s, maria, &[]));
    let root = imports(&admin, &s, maria, &[]);
    let mut import = own.session().await;
    let (_, said) = import.run("SELECT CONNECTION_ID(), CURRENT_USER()").await.unwrap();
    let (id, user) = (said[0][0].clone().unwrap(), said[0][1].clone());
    let mark = Mark { id: &id, user: user.as_deref() };
    let (sql, how) = format(own.server.format).decided(&own.table("t"), None, Some(&mark));
    let sql = sql.unwrap();
    assert_eq!(how, Decided::Session);
    assert_eq!(own.sql(&sql).await, [[text(1)]]);
    assert_eq!(other.sql(&sql).await, [[None]], "it may not see it");
    assert_eq!(root.sql(&sql).await, [[text(1)]], "it sees every session");
    import.session.close();
    let start = std::time::Instant::now();
    while own.sql(&sql).await != [[text(0)]] {
        assert!(start.elapsed().as_secs() < 20, "the session has ended");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    for im in [&other, &root] {
        assert_eq!(im.sql(&sql).await, [[None]]);
    }
}

/// A user who may read and write a table with a trigger, but not see the trigger, imports a file into it
/// (#1149). Makes schema `zz_it_notrig_<pid>` and a user.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_needs_no_right_to_see_the_triggers() {
    use import_live::run::{rows, text};
    let Some((url, admin)) = urls("an_import_needs_no_right_to_see_the_triggers") else { return };
    let maria = mariadb(&url).await;
    let pid = std::process::id();
    let (s, u) = (format!("zz_it_notrig_{pid}"), format!("zz_t_{pid}"));
    let make = [
        format!("CREATE DATABASE {s} CHARACTER SET utf8mb4"),
        format!("CREATE TABLE {s}.t (n int NOT NULL PRIMARY KEY, v varchar(40), by_trigger int)"),
        format!("CREATE TRIGGER {s}.t_bi BEFORE INSERT ON {s}.t FOR EACH ROW SET NEW.by_trigger = NEW.n + 1"),
        format!("CREATE USER '{u}'@'%' IDENTIFIED BY 'zz-It-only-1'"),
        format!("GRANT SELECT, INSERT ON {s}.t TO '{u}'@'%'"),
    ];
    let undo = [format!("DROP DATABASE IF EXISTS {s}"), format!("DROP USER IF EXISTS '{u}'@'%'")];
    let _made = Made::make(&admin, &make, &undo).await;
    let as_user = format!("mysql://{u}:zz-It-only-1{}", &admin[admin.rfind('@').unwrap()..]);
    let im = imports(&as_user, &s, maria, &[]);
    assert_eq!(im.import("t", &rows(3)).await.expect("the rows go in"), 3);
    let sql = format!("SELECT COUNT(*), SUM(by_trigger) FROM {s}.t");
    assert_eq!(im.sql(&sql).await, [[text(3), text(9)]], "the trigger fired");
}

/// A user who may not read the table any more after the check cannot have its keys asked for (#1109). Makes schema
/// `zz_it_noread_<pid>` and a user.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_asks_for_keys_with_the_right_to_read_only() {
    let Some((url, admin)) = urls("an_import_asks_for_keys_with_the_right_to_read_only") else { return };
    let maria = mariadb(&url).await;
    let pid = std::process::id();
    let (s, u) = (format!("zz_it_noread_{pid}"), format!("zz_n_{pid}"));
    let make = [
        format!("CREATE DATABASE {s} CHARACTER SET utf8mb4"),
        format!("CREATE USER '{u}'@'%' IDENTIFIED BY 'zz-It-only-1'"),
        // On the schema, so that the triggers can be seen: without that no key is asked for.
        format!("GRANT SELECT, INSERT, TRIGGER ON {s}.* TO '{u}'@'%'"),
    ];
    let undo = [format!("DROP DATABASE IF EXISTS {s}"), format!("DROP USER IF EXISTS '{u}'@'%'")];
    let _made = Made::make(&admin, &make, &undo).await;
    let as_user = format!("mysql://{u}:zz-It-only-1{}", &admin[admin.rfind('@').unwrap()..]);
    let (im, owner) = (imports(&as_user, &s, maria, &[]), imports(&admin, &s, maria, &[]));
    let revoke = format!("REVOKE SELECT ON {s}.* FROM '{u}'@'%'");
    import_live::skip::asks_with_the_right_to_read_only(&im, &owner, "t", &revoke).await;
}

/// A user with `SELECT`, `INSERT` and `UPDATE` on a table with triggers, but not the right to see them, edits
/// one of its rows (#1149). Makes `shop.zz_it_notrig_<pid>` and a user.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_needs_no_right_to_see_the_triggers() {
    use datarig_tui::app::action::Action;
    use datarig_tui::app::edit::EditAction;
    let Some((url, admin)) = urls("an_edit_needs_no_right_to_see_the_triggers") else { return };
    let pid = std::process::id();
    let (table, u) = (format!("zz_it_notrig_{pid}"), format!("zz_e_{pid}"));
    let t = format!("shop.{table}");
    let make = [
        format!("CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40), by_trigger INT NOT NULL DEFAULT 0)"),
        format!("INSERT INTO {t} (id, v) VALUES (1, 'one'), (2, 'two')"),
        format!("CREATE TRIGGER {t}_bu BEFORE UPDATE ON {t} FOR EACH ROW SET NEW.by_trigger = OLD.by_trigger + 1"),
        format!("CREATE USER '{u}'@'%' IDENTIFIED BY 'zz-It-only-1'"),
        format!("GRANT SELECT, INSERT, UPDATE ON {t} TO '{u}'@'%'"),
    ];
    let undo = [format!("DROP TABLE IF EXISTS {t}"), format!("DROP USER IF EXISTS '{u}'@'%'")];
    let _made = Made::make(&admin, &make, &undo).await;
    let as_user = format!("mysql://{u}:zz-It-only-1{}", &url[url.rfind('@').unwrap()..]);
    let dir = std::env::temp_dir().join(format!("datarig-it-mynotrig-{pid}"));
    let (mut app, mut rx) = by_value_app(&as_user, &table, &dir);
    app.dispatch(Action::RunStatement);
    pump(&mut app, &mut rx, 30, |a| idle(a) && held_rows(a).0 == 2).await;
    // An edit key before the tables' keys are read is refused, and says so.
    let id = first(&app);
    pump(&mut app, &mut rx, 30, |a| a.conns.get(id).is_some_and(|c| c.keys.catalog().is_some())).await;
    app.focus = Focus::Results;
    (app.tab_mut().grid.row, app.tab_mut().grid.col) = (0, 1);
    app.dispatch(Action::Edit(EditAction::SetNull));
    let pending = |a: &App| matches!(&a.tab().results, Results::Rows(rs) if !rs.edit.batch.is_empty());
    pump(&mut app, &mut rx, 10, pending).await;
    app.dispatch(Action::Edit(EditAction::Apply));
    press(&mut app, 'y');
    pump(&mut app, &mut rx, 30, |a| idle(a) && !pending(a)).await;
    let mut c = side(&admin).await;
    let rows: Vec<(i64, Option<String>, i64)> =
        c.query(format!("SELECT id, v, by_trigger FROM {t} ORDER BY id")).await.unwrap();
    assert_eq!(rows, [(1, None, 1), (2, Some("two".into()), 0)], "{:?}", notes(&app));
    let _ = c.disconnect().await;
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a table of MySQL's or MariaDB's may do to the rows of an import: an engine without
/// transactions, a trigger that writes to such a table, partitions, a deadlock, a session that is
/// not strict. Makes schema `zz_it_rules_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_into_a_table_with_rules_of_its_own_puts_in_every_row_or_none() {
    use datarig_core::driver::{DbError, ImportError, Left};
    use import_live::run::{ROWS, rows, text};
    let name = "an_import_into_a_table_with_rules_of_its_own_puts_in_every_row_or_none";
    let Some((url, admin)) = urls(name) else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_rules_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    let im = imports(&admin, &s, maria, &[]);
    let file = rows(ROWS);

    // An engine that keeps what a rollback should undo: said before, and refused by the import.
    for engine in ["MyISAM", "MEMORY", "Aria"].iter().filter(|e| maria || **e != "Aria") {
        let t = format!("no_{}", engine.to_lowercase());
        im.new_table(&t).await;
        let (mut plan, statements) = im.ready(&t, &file).await;
        im.sql(&format!("ALTER TABLE {s}.{t} ENGINE = {engine}")).await;
        assert_eq!(im.facts(&t).await.unwrap().no_rollback.as_deref(), Some(*engine));
        plan.target = im.ready(&t, &file).await.0.target;
        let failure = im.nothing_in(&t, im.run(plan, &statements).await).await;
        assert_eq!(failure.why, ImportError::NoRollback(engine.to_string()));
    }

    // A trigger writes to a table that keeps it: the import's own table has none of its rows, and
    // the answer says that another one has.
    im.new_table("logs").await;
    im.sql(&format!("CREATE TABLE {s}.log (n int) ENGINE = MyISAM")).await;
    im.sql(&format!("CREATE TRIGGER {s}.g AFTER INSERT ON {s}.logs FOR EACH ROW INSERT INTO {s}.log VALUES (NEW.n)"))
        .await;
    let mut twice = rows(9);
    twice.push(vec![text(0), text("after")]);
    let failure = im.import("logs", &twice).await.expect_err("the key 0 is there");
    let Left::Elsewhere(said) = &failure.left else { panic!("{failure:?}") };
    assert!(said.iter().any(|w| w.contains("1196")), "{said:?}");
    assert_eq!(im.rows_in("logs").await, 1, "rows in the import's table");
    assert_eq!(im.rows_in("log").await, 9, "rows the trigger wrote elsewhere");

    // A partitioned table: a row no partition takes, then one for each.
    let parts = "PARTITION BY RANGE (n) (PARTITION p1 VALUES LESS THAN (2000))";
    im.sql(&format!("CREATE TABLE {s}.parts (n int PRIMARY KEY, v varchar(40)) {parts}")).await;
    im.sql(&format!("INSERT INTO {s}.parts VALUES (0, 'before')")).await;
    let failure = im.nothing_in("parts", im.import("parts", &file).await).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    im.sql(&format!("ALTER TABLE {s}.parts ADD PARTITION (PARTITION p2 VALUES LESS THAN (5000))")).await;
    assert_eq!(im.import("parts", &file).await, Ok(ROWS));
    assert_eq!(im.rows_in("parts").await, ROWS + 1);

    // A deadlock, which the server ends by rolling the import back: it has fewer rows than the
    // other transaction.
    im.new_table("dead").await;
    let mut other = im.session().await;
    other.must("START TRANSACTION").await;
    let many: Vec<String> = (2_000..8_000).map(|n| format!("({n}, 'other')")).collect();
    other.must(&format!("INSERT INTO {s}.dead (n, v) VALUES {}", many.join(", "))).await;
    let (plan, statements) = im.ready("dead", &file).await;
    let mut going = im.start(plan).await;
    going.send(&statements[0]).await;
    going.settled().await;
    // It waits for the key 2,000, and the other one then for the key 1.
    going.send(&statements[1]).await;
    going.settled().await;
    other.must(&format!("INSERT INTO {s}.dead (n, v) VALUES (1, 'other')")).await;
    going.send(&statements[2]).await;
    let got = going.answer().await;
    other.must("ROLLBACK").await;
    let failure = im.nothing_in("dead", got).await;
    assert!(format!("{:?}", failure.why).contains("eadlock"), "{failure:?}");

    // Another Startup SQL sets another time zone, or turns `\` into a plain character, by the time the
    // rows go in.
    im.new_table("zoned").await;
    let (plan, statements) = im.ready("zoned", &rows(10)).await;
    for set in ["SET SESSION time_zone = '+05:00'", "SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'"] {
        let other = imports(&admin, &s, maria, &[set]);
        let failure = im.nothing_in("zoned", other.run(plan.clone(), &statements).await).await;
        assert_eq!(failure.why, ImportError::SessionChanged, "{set}");
    }

    // A session that is not strict: the import's is. 0 is a value, and an empty text is no NULL.
    let mode = if maria { "EMPTY_STRING_IS_NULL" } else { "" };
    let loose = imports(&admin, &s, maria, &[&format!("SET SESSION sql_mode = '{mode}'")]);
    im.sql(&format!("CREATE TABLE {s}.loose (n int AUTO_INCREMENT PRIMARY KEY, v varchar(9))")).await;
    assert_eq!(loose.import("loose", &[vec![text(0), text("")], vec![text(5), None]]).await, Ok(2));
    let kept = im.sql(&format!("SELECT n, v FROM {s}.loose ORDER BY n")).await;
    assert_eq!(kept, [vec![text(0), text("")], vec![text(5), None]]);
}

/// The check of a file refuses the dates with a zero that the session's `sql_mode` does (#1171): the very ones that a
/// strict session of that mode does not store. Makes schema `zz_it_zero_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn the_check_refuses_the_dates_with_a_zero_that_the_session_does() {
    let Some((url, admin)) = urls("the_check_refuses_the_dates_with_a_zero_that_the_session_does") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_zero_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let make = [
        format!("CREATE DATABASE {s} CHARACTER SET utf8mb4"),
        format!("CREATE TABLE {s}.t (d date, at datetime, ts timestamp NULL)"),
    ];
    let _made = Made::make(&admin, &make, &undo).await;
    let days = ["0000-00-00", "2024-00-10", "2024-01-00", "0000-01-01", "2024-01-10"];
    // One value a row, in each of the columns.
    let rows: Vec<[String; 3]> = days
        .iter()
        .flat_map(|d| {
            [[d.to_string(), String::new(), String::new()], [String::new(), format!("{d} 01:02:03"), String::new()]]
        })
        .chain(
            ["0000-00-00 00:00:00", "0000-00-00 01:02:03", "2024-00-10 01:02:03"]
                .map(|t| [String::new(), String::new(), t.into()]),
        )
        .collect();
    let midnight = [String::new(), "0000-00-00 00:00:00".into(), String::new()];
    let rows: Vec<[String; 3]> = rows.into_iter().chain([midnight]).collect();
    let file: String = rows.iter().map(|r| r.join(",") + "\n").collect();
    for mode in ["", "NO_ZERO_DATE", "NO_ZERO_IN_DATE", "NO_ZERO_IN_DATE,NO_ZERO_DATE"] {
        let im = imports(&admin, &s, maria, &[&format!("SET SESSION sql_mode = '{mode}'")]);
        let found = import_live::round::problems(&im, "t", &format!("d,at,ts\n{file}")).await;
        let found: Vec<(u64, usize)> = found.iter().map(|p| (p.row, p.column.unwrap())).collect();
        let mut strict = im.session().await;
        strict.must(&format!("SET SESSION sql_mode = 'STRICT_ALL_TABLES,{mode}'")).await;
        let mut refused = Vec::new();
        for (n, row) in (1..).zip(&rows) {
            let at = row.iter().position(|v| !v.is_empty()).unwrap();
            let sql = format!("INSERT INTO {s}.t ({}) VALUES ('{}')", ["d", "at", "ts"][at], row[at]);
            if strict.run(&sql).await.is_err() {
                refused.push((n, at));
            }
        }
        assert_eq!(found, refused, "{mode:?}");
    }
}

/// A file goes through the import's dialog into a table, and the export of the table writes the file
/// again, byte for byte (#362). Makes schema `zz_it_round_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_comes_back_from_a_table_as_it_was() {
    let Some((url, admin)) = urls("a_file_comes_back_from_a_table_as_it_was") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_round_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    import_live::round::a_file_comes_back(&imports(&admin, &s, maria, &[]), "t", "varchar(60)", "decimal(12,2)").await;
    import_live::round::a_json_file_comes_back(&imports(&admin, &s, maria, &[]), "j", "varchar(60)", "decimal(12,2)")
        .await;
}

/// Which keys of a table the check of a file looks at: what goes in is not refused before. Makes schema
/// `zz_it_twice_<pid>`.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_compares_the_keys_that_hold_for_every_row() {
    let Some((url, admin)) = urls("an_import_compares_the_keys_that_hold_for_every_row") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_twice_{}", std::process::id());
    let make = [
        format!("CREATE DATABASE {s} CHARACTER SET utf8mb4"),
        format!("CREATE TABLE {s}.k (a int PRIMARY KEY, b int UNIQUE, c int, d varchar(20), UNIQUE (c, d), KEY (c))"),
        format!("CREATE TABLE {s}.g (n int PRIMARY KEY, v int)"),
        format!("CREATE TRIGGER {s}.t BEFORE INSERT ON {s}.g FOR EACH ROW SET NEW.n = NEW.v"),
    ];
    let _made = Made::make(&admin, &make, &[format!("DROP DATABASE IF EXISTS {s}")]).await;
    let im = imports(&admin, &s, maria, &[]);
    assert_eq!(im.keys_of("k").await, ["a", "b", "c,d"]);
    assert!(im.keys_of("g").await.is_empty());
}

/// Whether a row's key is there is said as the key's index says it, for every type that is asked for; and which keys are
/// not asked for. Makes tables of schema `zz_it_ask_<pid>` and drops it.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_asks_for_a_key_as_its_index_does() {
    use import_live::run::text;
    let Some((url, admin)) = urls("an_import_asks_for_a_key_as_its_index_does") else { return };
    let maria = mariadb(&url).await;
    let s = format!("zz_it_ask_{}", std::process::id());
    let undo = [format!("DROP DATABASE IF EXISTS {s}")];
    let _made = Made::make(&admin, &[format!("CREATE DATABASE {s} CHARACTER SET utf8mb4")], &undo).await;
    let im = imports(&admin, &s, maria, &[]);
    let nopad = if maria { "utf8mb4_nopad_bin" } else { "utf8mb4_0900_ai_ci" };
    let nopad = format!("varchar(20) COLLATE {nopad}");
    let mut types = vec![
        "tinyint",
        "smallint",
        "mediumint",
        "int unsigned",
        "bigint",
        "bigint unsigned",
        "decimal(10,2)",
        "varchar(20) COLLATE utf8mb4_general_ci",
        "varchar(20) COLLATE utf8mb4_unicode_ci",
        "varchar(20) COLLATE utf8mb4_bin",
        &nopad,
        "char(20) COLLATE utf8mb4_general_ci",
        "date",
        "datetime",
        "datetime(6)",
        "time(3)",
        "year",
        "binary(3)",
        "varbinary(20)",
    ];
    if maria {
        types.push("uuid");
    }
    let none = [
        "float",
        "double",
        "timestamp",
        "bit(8)",
        "enum('a','b')",
        "set('a','b')",
        "varchar(20) CHARACTER SET latin1",
        "varchar(20) CHARACTER SET euckr",
    ];
    types.extend(none);
    let mut live = import_live::Live::open(import_server(&admin, &s, maria)).await;
    let (wrong, not_asked) = live.asking_says_what_the_index_does("t", &types).await;
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    assert_eq!(not_asked, none);
    let asked: Vec<&str> = types.iter().copied().filter(|t| !not_asked.iter().any(|n| n == t)).collect();
    import_live::skip::every_key_is_answered(&im, "e", &asked).await;
    import_live::skip::a_zero_is_a_key_like_another(&im, "zero").await;

    im.sql(&format!("CREATE TABLE {s}.m (a int, b varchar(9), c date, UNIQUE (c, a, b))")).await;
    im.sql(&format!("INSERT INTO {s}.m VALUES (0, 'x', '2026-01-02'), (999, 'x', '2026-01-02')")).await;
    let many: Vec<_> = (0..1000).map(|i| vec![text(i), text("x"), text("2026-01-02")]).collect();
    let want: Vec<bool> = (0..1000).map(|i| i == 0 || i == 999).collect();
    assert_eq!(im.there("m", &[2, 0, 1], &many).await, want);

    // The start of a text only is unique in the second.
    im.sql(&format!(
        "CREATE TABLE {s}.k (a int PRIMARY KEY, b varchar(9), c float, UNIQUE (b(3)), UNIQUE (c), UNIQUE (b DESC))"
    ))
    .await;
    assert_eq!(im.asked_keys("k", &[0, 1, 2]).await, ["Expression", "Type(2)", "a", "b"]);
    im.sql(&format!("CREATE TRIGGER {s}.g BEFORE INSERT ON {s}.k FOR EACH ROW SET NEW.a = NEW.a + 1")).await;
    assert_eq!(im.asked_keys("k", &[0, 1, 2]).await[1..], ["Trigger"; 3]);
}
