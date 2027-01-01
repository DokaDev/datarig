//! `DbCommand::ApplyEdits` against a real MySQL (`DATARIG_TEST_MYSQL_URL`, as
//! `integration_mysql`), with the statements `edit` writes for a result read by the session: row
//! checks lock without waiting, a write counts the rows it matched (a value set to what it was
//! too), text compares exactly (case, trailing spaces), one of identical rows changes just one,
//! a failed step leaves nothing behind, and manual commit keeps the transaction open. A range
//! pasted into a result goes through the same pipeline. Tables are `shop.zz_it_apply_*` of this
//! process, dropped when each test ends; what a run that was killed left behind goes at the start of the
//! next one.

use datarig_core::driver::{
    AppliedStep, ApplyError, ApplyFailure, ApplyTx, Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent,
    Driver, EditFormat, KeyCatalog, MySqlEdit, PagingMode, ServerEnd, Session, SessionRole, SessionValues, TxRule,
    TxStep,
};
use datarig_core::edit::{self, Choice, EditBatch, EditTarget, Expect, Facts, Plan, PlanError, Value};
use datarig_core::engine::{Fact, ServerFacts};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::{Dialect, Language};
use datarig_driver_mysql::MyDriver;
use mysql_async::prelude::Queryable;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MYSQL_URL") {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MYSQL_URL must be set when DATARIG_REQUIRE_MYSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: set DATARIG_TEST_MYSQL_URL");
            None
        }
    }
}

/// Whether the server is MariaDB, from its own version line (asked once per process).
async fn mariadb(url: &str) -> bool {
    static MARIADB: OnceLock<bool> = OnceLock::new();
    if let Some(m) = MARIADB.get() {
        return *m;
    }
    let mut c = side(url).await;
    let line: String = c.query_first("SELECT VERSION()").await.unwrap().expect("a version");
    let _ = c.disconnect().await;
    *MARIADB.get_or_init(|| line.contains("MariaDB"))
}

fn profile(url: &str) -> ConnectionConfig {
    let sslmode = std::env::var("DATARIG_TEST_MYSQL_SSLMODE").unwrap_or_else(|_| "DISABLED".into());
    ConnectionConfig {
        name: "it".into(),
        driver: "mysql".into(),
        dsn: Some(url.to_string()),
        sslmode,
        ..Default::default()
    }
}

async fn side(url: &str) -> mysql_async::Conn {
    let opts = mysql_async::Opts::from_url(url).expect("a mysql:// URL");
    let opts = mysql_async::OptsBuilder::from_opts(opts).prefer_socket(false);
    mysql_async::Conn::new(opts).await.expect("the side connection opens")
}
/// Runs the drop `sql` on a connection of its own to `url` (the server that made the object), on
/// a thread of its own (the test's runtime may be shutting down), and writes a warning on stderr
/// when it fails, also when the connection does not open. In any order: a table that others refer to
/// goes too. A session that failed in the middle may still hold the table, which is not waited for for ever.
fn drop_or_warn(url: &str, sql: &str) {
    let (url, owned) = (url.to_string(), sql.to_string());
    let done = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        rt.block_on(async move {
            let mut c = side(&url).await;
            c.query_drop("SET SESSION foreign_key_checks = 0, lock_wait_timeout = 20")
                .await
                .map_err(|e| e.to_string())?;
            c.query_drop(owned).await.map_err(|e| e.to_string())?;
            c.disconnect().await.map_err(|e| e.to_string())
        })
    })
    .join();
    if !matches!(done, Ok(Ok(()))) {
        let _ = writeln!(std::io::stderr(), "warning: {sql}: {done:?}");
    }
}

/// Drops the tables that an earlier run left, once per process: those of this file that are older than two hours, so
/// that none of a run that goes on at the same time is taken.
async fn sweep(url: &str) {
    static SWEPT: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    SWEPT
        .get_or_init(|| async {
            let old: Vec<String> = side(url)
                .await
                .query(
                    "SELECT table_name FROM information_schema.tables WHERE table_schema = 'shop' \
                     AND table_name LIKE 'zz\\_it\\_apply\\_%' AND create_time < NOW() - INTERVAL 2 HOUR",
                )
                .await
                .unwrap();
            for name in old {
                drop_or_warn(url, &format!("DROP TABLE IF EXISTS shop.`{name}`"));
            }
        })
        .await;
}

/// `shop.zz_it_apply_<name>_<pid>`, made on a side connection, dropped with the guard.
struct Table {
    url: String,
    name: String,
}

impl Table {
    async fn make(url: &str, name: &str, ddl: &[&str]) -> Table {
        sweep(url).await;
        let name = format!("zz_it_apply_{name}_{}", std::process::id());
        let mut c = side(url).await;
        c.query_drop(format!("DROP TABLE IF EXISTS shop.{name}")).await.unwrap();
        let t = Table { url: url.to_string(), name };
        for sql in ddl {
            c.query_drop(sql.replace("{t}", &t.q())).await.unwrap();
        }
        c.disconnect().await.unwrap();
        t
    }

    fn q(&self) -> String {
        format!("shop.{}", self.name)
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        drop_or_warn(&self.url, &format!("DROP TABLE IF EXISTS shop.{}", self.name));
    }
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    id: u64,
    dialect: Dialect,
    edit: Option<EditFormat>,
    /// What the session found its server to be.
    facts: Option<std::sync::Arc<ServerFacts>>,
}

impl Conn {
    async fn open(url: &str, role: SessionRole, read_only: bool) -> Conn {
        Conn::open_paged(url, role, read_only, 500).await
    }

    /// [`Conn::open`] with pages of `page` rows.
    async fn open_paged(url: &str, role: SessionRole, read_only: bool, page: usize) -> Conn {
        let (tx, rx) = unbounded_channel();
        let tag = format!("it{}-apply", std::process::id());
        let opts = ConnectOptions::new(page, role, &tag).read_only(read_only);
        let session = MyDriver.connect(&profile(url), role, opts, tx);
        let mut c = Conn { session, rx, id: 0, dialect: Dialect::MySql(Default::default()), edit: None, facts: None };
        for ev in c.collect(|e| matches!(e, DbEvent::Language(_)), 15).await {
            match ev {
                DbEvent::Language(Language::Sql(d)) => c.dialect = d,
                DbEvent::Server(f) => {
                    c.edit = datarig_core::engine::said_words(&f).and_then(|(_, edit)| edit);
                    c.facts = Some(f);
                }
                _ => {}
            }
        }
        c
    }

    async fn wait(&mut self, pred: impl Fn(&DbEvent) -> bool, secs: u64) -> DbEvent {
        self.collect(pred, secs).await.pop().unwrap()
    }

    /// Every event up to the first `pred` takes, that one last.
    async fn collect(&mut self, pred: impl Fn(&DbEvent) -> bool, secs: u64) -> Vec<DbEvent> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.rx.recv()).await {
                Ok(Some(DbEvent::ConnectFailed { error, .. })) => panic!("connect failed: {error:?}"),
                Ok(Some(ev)) => {
                    let done = pred(&ev);
                    seen.push(ev);
                    if done {
                        return seen;
                    }
                }
                Ok(None) => panic!("event channel closed"),
                Err(_) => panic!("timed out after {secs}s waiting for event; saw {seen:?}"),
            }
        }
    }

    async fn run_with(&mut self, sql: &str, tx: TxRule) -> DbEvent {
        self.id += 1;
        let id = self.id;
        self.session.send(DbCommand::Execute {
            max_rows: None,
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::NoHold,
            tx,
        });
        self.wait(
            |e| matches!(e, DbEvent::Page { id: i, columns: Some(_), .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id),
            60,
        )
        .await
    }

    async fn ok(&mut self, sql: &str) {
        let ev = self.run_with(sql, TxRule::Auto).await;
        assert!(!matches!(ev, DbEvent::Failed { .. }), "{sql}: {ev:?}");
    }

    async fn read(&mut self, sql: &str) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
        match self.run_with(sql, TxRule::Auto).await {
            DbEvent::Page { columns: Some(c), rows, more: false, .. } => (c, rows),
            other => panic!("{sql}: {other:?}"),
        }
    }

    async fn rows(&mut self, sql: &str) -> Vec<Vec<Cell>> {
        self.read(sql).await.1
    }

    async fn apply(&mut self, steps: Vec<edit::Step>, tx: ApplyTx) -> Result<Vec<AppliedStep>, ApplyFailure> {
        self.apply_within(steps, tx, 30).await
    }

    /// [`Conn::apply`], its answer awaited up to `secs` seconds.
    async fn apply_within(
        &mut self,
        steps: Vec<edit::Step>,
        tx: ApplyTx,
        secs: u64,
    ) -> Result<Vec<AppliedStep>, ApplyFailure> {
        self.id += 1;
        let id = self.id;
        self.session.send(DbCommand::ApplyEdits { id, steps, tx });
        match self.wait(|e| matches!(e, DbEvent::Applied { id: i, .. } if *i == id), secs).await {
            DbEvent::Applied { result, .. } => result,
            _ => unreachable!(),
        }
    }

    /// Where the session stands for the changes of `e`.
    async fn place(&mut self, e: &Editing) -> Result<edit::Place, DbError> {
        self.id += 1;
        let id = self.id;
        self.session.send(DbCommand::LoadPlace { id, asks: edit::place_of(&e.target, &*e.format) });
        match self.wait(|e| matches!(e, DbEvent::Placed { id: i, .. } if *i == id), 20).await {
            DbEvent::Placed { result, .. } => result,
            _ => unreachable!(),
        }
    }

    async fn settle(&mut self, ms: u64) -> Vec<DbEvent> {
        let mut seen = Vec::new();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(ms), self.rx.recv()).await {
            seen.push(ev);
        }
        seen
    }
}

/// The keys and `t`'s structure, read by a metadata session of its own, with what that session
/// found its server to be.
async fn meta(
    url: &str,
    t: &Table,
) -> (KeyCatalog, datarig_core::driver::structure::TableStructure, Option<std::sync::Arc<ServerFacts>>) {
    let mut m = Conn::open(url, SessionRole::Meta, false).await;
    m.session.send(DbCommand::LoadKeys);
    let keys = match m.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await {
        DbEvent::Keys(k) => k.expect("keys"),
        _ => unreachable!(),
    };
    m.session.send(DbCommand::LoadStructure { schema: "shop".into(), table: t.name.clone() });
    let structure = match m.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await {
        DbEvent::Structure { result, .. } => *result.expect("structure"),
        _ => unreachable!(),
    };
    (keys, structure, m.facts)
}

struct Editing {
    target: EditTarget,
    rows: Vec<Vec<Cell>>,
    format: Box<dyn edit::EditSql>,
    /// The time zone the session read them in.
    zone: Option<String>,
    /// What the session wrote the rows in.
    text_in: Option<edit::WrittenIn>,
}

impl Editing {
    async fn new(url: &str, c: &mut Conn, t: &Table, select: &str) -> Editing {
        let (keys, structure, structure_by) = meta(url, t).await;
        let (columns, rows) = c.read(select).await;
        let f = c.edit.expect("the server takes edits");
        let format = edit::format(f);
        let source = edit::source(c.dialect, Some(&keys), &columns, select).expect("an editable result");
        let mut target = source.target(&structure, &*format).expect("an editable target");
        // One or all of identical rows, checked as the app checks it: on what the structure's
        // session and this one found their server to be.
        let Fact::Known(rules) = c.dialect.engine().spec().edit else { panic!("the engine takes edits") };
        target.choice_on(rules.duplicates_choice(structure_by.as_deref(), c.facts.as_deref(), f), f);
        let written = c.rows("SELECT @@SESSION.time_zone, IFNULL(@@SESSION.character_set_results, 'binary')").await;
        let [Some(time_zone), Some(charset)] = &written[0][..] else { panic!("{written:?}") };
        let values = SessionValues { time_zone: time_zone.clone(), charset: charset.clone() };
        let zone = Some(time_zone.clone());
        Editing { target, rows, format, text_in: Some(edit::WrittenIn::Session(values)), zone }
    }

    fn orig(&self) -> impl Fn(usize) -> Vec<Cell> + '_ {
        |r| self.rows[r].clone()
    }

    /// What each changed row found by its values matches, counted on `c`.
    async fn counts(&self, c: &mut Conn, b: &EditBatch) -> BTreeMap<usize, u64> {
        let whole = |_: usize, _: usize| true;
        let mut matches = BTreeMap::new();
        for (row, sql) in edit::count_statements(&self.target, b, &*self.format, &whole).expect("counts") {
            let n: u64 = c.rows(&sql).await[0][0].as_deref().unwrap().parse().unwrap();
            matches.insert(row, n);
        }
        matches
    }

    async fn try_plan(&self, c: &mut Conn, b: &EditBatch, choices: &[(usize, Choice)]) -> Result<Plan, PlanError> {
        let whole = |_: usize, _: usize| true;
        let matches = self.counts(c, b).await;
        let choices: BTreeMap<usize, Choice> = choices.iter().copied().collect();
        edit::plan(
            &self.target,
            b,
            &*self.format,
            &Facts {
                class: &|_, _, _| None,
                whole: &whole,
                matches: &matches,
                choices: &choices,
                invalid: &BTreeSet::new(),
                text_in: self.text_in.clone(),
                invalid_for: b.revision(),
                zone: self.zone.as_deref(),
            },
        )
    }

    async fn plan(&self, c: &mut Conn, b: &EditBatch, choices: &[(usize, Choice)]) -> Plan {
        self.try_plan(c, b, choices).await.expect("a plan")
    }
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn counts(done: &[AppliedStep]) -> Vec<u64> {
    done.iter().map(|d| d.count).collect()
}

fn cells(rows: &[Vec<Cell>]) -> Vec<Vec<Option<&str>>> {
    rows.iter().map(|r| r.iter().map(|c| c.as_deref()).collect()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_takes_edits_says_so_and_a_keyed_apply_commits_with_the_insert_id() {
    let Some(url) = url("a_server_that_takes_edits_says_so_and_a_keyed_apply_commits_with_the_insert_id") else {
        return;
    };
    let t = Table::make(
        &url,
        "keyed",
        &[
            "CREATE TABLE {t} (id INT AUTO_INCREMENT PRIMARY KEY, v VARCHAR(20), n INT NOT NULL DEFAULT 7)",
            "INSERT INTO {t} (v) VALUES ('a'), ('b'), ('c')",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let format = if mariadb(&url).await { EditFormat::MariaDb } else { EditFormat::MySql(MySqlEdit { nowait: true }) };
    assert_eq!(c.edit, Some(format));
    let select = format!("SELECT id, v, n FROM {} ORDER BY id", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("it's new"), e.orig());
    b.delete(&[1], e.orig());
    b.add(2, None, vec![Value::Default, text("added"), Value::Default]);
    let plan = e.plan(&mut c, &b, &[]).await;
    let expects: Vec<Expect> = plan.steps.iter().map(|s| s.expect.clone()).collect();
    assert_eq!(
        expects,
        [Expect::Rows(1), Expect::Rows(1), Expect::Affected(1), Expect::Affected(1), Expect::Affected(1)]
    );
    let done = c.apply(plan.steps, ApplyTx::Commit).await.expect("applied");
    assert_eq!(counts(&done), [1, 1, 1, 1, 1]);
    assert_eq!(done.iter().map(|d| d.insert_id).collect::<Vec<_>>(), [None, None, None, None, Some(4)]);
    assert!(done.iter().all(|d| d.returned.is_none()));
    let mut other = Conn::open(&url, SessionRole::Query, false).await;
    let rows = other.rows(&select).await;
    assert_eq!(
        cells(&rows),
        [
            vec![Some("1"), Some("it's new"), Some("7")],
            vec![Some("3"), Some("c"), Some("7")],
            vec![Some("4"), Some("added"), Some("7")]
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_set_to_what_the_table_holds_counts_as_the_row_it_matched() {
    let Some(url) = url("a_value_set_to_what_the_table_holds_counts_as_the_row_it_matched") else { return };
    let t = Table::make(
        &url,
        "found",
        &["CREATE TABLE {t} (id INT PRIMARY KEY, d DECIMAL(5,1))", "INSERT INTO {t} VALUES (1, 1.0)"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, d FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    // `1` is not the text read (`1.0`), and the same number: the row is matched, not changed.
    b.set(&[(0, 1)], &text("1"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let done = c.apply(plan.steps, ApplyTx::Commit).await.expect("a matched row counts");
    assert_eq!(counts(&done), [1, 1]);
    // The user's own statements count matched rows too.
    let ev = c.run_with(&format!("UPDATE {} SET d = 1 WHERE id = 1", t.q()), TxRule::Auto).await;
    assert!(matches!(&ev, DbEvent::Done { outcome: datarig_core::driver::Outcome::Affected(1), .. }), "{ev:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_changed_elsewhere_or_locked_fails_and_nothing_is_written() {
    let Some(url) = url("a_row_changed_elsewhere_or_locked_fails_and_nothing_is_written") else { return };
    let t = Table::make(
        &url,
        "changed",
        &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(20))", "INSERT INTO {t} VALUES (1, 'a'), (2, 'b')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, v FROM {} ORDER BY id", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    b.set(&[(1, 1)], &text("mine too"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let mut s = side(&url).await;
    s.query_drop(format!("UPDATE {} SET v = 'theirs' WHERE id = 2", t.q())).await.unwrap();
    let failure = c.apply(plan.steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failure, ApplyFailure { step: Some(1), why: ApplyError::Count { got: 0 } });
    // Locked by another session: fails at once.
    s.query_drop(format!("UPDATE {} SET v = 'b' WHERE id = 2", t.q())).await.unwrap();
    s.query_drop("START TRANSACTION").await.unwrap();
    s.query_drop(format!("SELECT * FROM {} WHERE id = 1 FOR UPDATE", t.q())).await.unwrap();
    let started = Instant::now();
    let failure = c.apply(plan.steps, ApplyTx::Commit).await.unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    assert_eq!(failure.step, Some(0));
    // A held row, whichever error the server gives for it: MySQL's 3572, MariaDB's 1205 (which
    // answers `NOWAIT` with its lock wait error, at once).
    let code = if mariadb(&url).await { "1205" } else { "3572" };
    assert!(matches!(&failure.why, ApplyError::Db(DbError::LockBusy(m)) if m.contains(code)), "{failure:?}");
    s.query_drop("ROLLBACK").await.unwrap();
    let rows: Vec<(i32, String)> = s.query(format!("SELECT id, v FROM {} ORDER BY id", t.q())).await.unwrap();
    assert_eq!(rows, [(1, "a".to_string()), (2, "b".to_string())]);
    s.disconnect().await.unwrap();
    // Nothing is left open on the session.
    c.ok(&format!("ALTER TABLE {} ADD COLUMN w INT", t.q())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn identical_rows_of_a_keyless_table_change_one_or_all_and_text_compares_exactly() {
    let Some(url) = url("identical_rows_of_a_keyless_table_change_one_or_all_and_text_compares_exactly") else {
        return;
    };
    let t = Table::make(
        &url,
        "keyless",
        &[
            "CREATE TABLE {t} (k INT, v VARCHAR(10) CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci)",
            "INSERT INTO {t} VALUES (1, 'same'), (1, 'same'), (1, 'same'), (2, 'abc'), (2, 'ABC'), (3, 'a'), (3, 'a ')",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT k, v FROM {} ORDER BY k, v COLLATE utf8mb4_bin", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    // `abc` and `ABC` are equal in the column's collation, `a` and `a ` too (PAD SPACE): each
    // matches only itself.
    let find = |v: &str| e.rows.iter().position(|r| r[1].as_deref() == Some(v)).unwrap();
    let mut b = EditBatch::new();
    b.set(&[(find("abc"), 1)], &text("x"), e.orig());
    b.set(&[(find("a "), 1)], &text("y"), e.orig());
    let matches = e.counts(&mut c, &b).await;
    assert_eq!(matches.values().copied().collect::<Vec<_>>(), [1, 1]);
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.expect("applied");
    // One of three identical rows.
    let same = find("same");
    let mut b = EditBatch::new();
    b.set(&[(same, 1)], &text("one"), e.orig());
    let plan = e.plan(&mut c, &b, &[(same, Choice::One)]).await;
    assert_eq!(counts(&c.apply(plan.steps, ApplyTx::Commit).await.expect("applied")), [3, 0, 1]);
    // Grouped in a collation that tells every one of them apart (`utf8mb4_bin` pads): the
    // server's binary NO PAD one, as the engine's writer compares under (`utf8mb4_0900_bin` is
    // only in some MariaDB versions).
    let nopad = if mariadb(&url).await { "utf8mb4_nopad_bin" } else { "utf8mb4_0900_bin" };
    let grouped = format!("SELECT k, v COLLATE {nopad} AS b, COUNT(*) FROM {} GROUP BY k, b ORDER BY k, b", t.q());
    let rows = c.rows(&grouped).await;
    assert_eq!(
        cells(&rows),
        [
            vec![Some("1"), Some("one"), Some("1")],
            vec![Some("1"), Some("same"), Some("2")],
            vec![Some("2"), Some("ABC"), Some("1")],
            vec![Some("2"), Some("x"), Some("1")],
            vec![Some("3"), Some("a"), Some("1")],
            vec![Some("3"), Some("y"), Some("1")]
        ]
    );
    // All of the two left.
    let (_, rows) = c.read(&select).await;
    let e = Editing { rows, ..e };
    let same = e.rows.iter().position(|r| r[1].as_deref() == Some("same")).unwrap();
    let mut b = EditBatch::new();
    b.set(&[(same, 1)], &text("all"), e.orig());
    let plan = e.plan(&mut c, &b, &[(same, Choice::All)]).await;
    assert_eq!(counts(&c.apply(plan.steps, ApplyTx::Commit).await.expect("applied")), [2, 0, 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn just_one_of_identical_rows_is_refused_while_the_binary_log_keeps_statements() {
    const TEST: &str = "just_one_of_identical_rows_is_refused_while_the_binary_log_keeps_statements";
    let Some(url) = url(TEST) else { return };
    // Setting the session's binlog_format takes a privilege the test user has not.
    let Some(admin) = std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL").ok().filter(|u| !u.is_empty()) else {
        let _ = writeln!(std::io::stderr(), "SKIPPED {TEST}: set DATARIG_TEST_MYSQL_ADMIN_URL");
        return;
    };
    let admin = format!("{}/shop", admin.trim_end_matches('/'));
    let t = Table::make(
        &url,
        "binlog",
        &["CREATE TABLE {t} (k INT, v VARCHAR(10))", "INSERT INTO {t} VALUES (1, 'same'), (1, 'same')"],
    )
    .await;
    let mut c = Conn::open(&admin, SessionRole::Query, false).await;
    let (_, logging) = c.read("SELECT @@GLOBAL.log_bin").await;
    if logging[0][0].as_deref() != Some("1") {
        let _ = writeln!(std::io::stderr(), "SKIPPED {TEST}: the server keeps no binary log");
        return;
    }
    let select = format!("SELECT k, v FROM {}", t.q());
    let e = Editing::new(&admin, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("one"), e.orig());
    let one = e.plan(&mut c, &b, &[(0, Choice::One)]).await;
    assert!(one.steps.iter().any(|s| s.one), "{:?}", one.steps);
    c.ok("SET SESSION binlog_format = 'STATEMENT'").await;
    let got = c.apply(one.steps.clone(), ApplyTx::Commit).await;
    let refused = |f: &ApplyFailure| {
        f.step.is_none() && f.why == ApplyError::Db(DbError::StatementLogged(Some("STATEMENT".into())))
    };
    assert!(got.as_ref().is_err_and(refused), "{got:?}");
    let sorted = format!("{select} ORDER BY v");
    assert_eq!(cells(&c.rows(&sorted).await), [[Some("1"), Some("same")], [Some("1"), Some("same")]]);
    // All of them is the same statement on every server: sent.
    let all = e.plan(&mut c, &b, &[(0, Choice::All)]).await;
    assert!(all.steps.iter().all(|s| !s.one), "{:?}", all.steps);
    // MIXED logs a statement with LIMIT as rows: sent, whatever the session's row limit.
    c.ok("SET SESSION binlog_format = 'MIXED'").await;
    c.ok("SET SESSION sql_select_limit = 0").await;
    assert_eq!(counts(&c.apply(one.steps, ApplyTx::Commit).await.expect("applied")), [2, 0, 1]);
    c.ok("SET SESSION sql_select_limit = DEFAULT").await;
    assert_eq!(cells(&c.rows(&sorted).await), [[Some("1"), Some("one")], [Some("1"), Some("same")]]);
}

/// A temporary table of the edited table's name, with one column more, on the session that
/// applies the change (where the result's rows came from, as the name reaches it there). The
/// structure, read by a metadata session of its own, has only the permanent table's columns, so
/// rows that look the same may differ in the temporary table's other column. Neither one nor all
/// of them is applied: the read of the table's columns, after the check and before the write,
/// lists the temporary table's, and nothing changes in either table.
#[tokio::test(flavor = "multi_thread")]
async fn one_or_all_is_refused_where_a_temporary_table_of_another_shape_takes_the_name() {
    let Some(url) = url("one_or_all_is_refused_where_a_temporary_table_of_another_shape_takes_the_name") else {
        return;
    };
    let t = Table::make(
        &url,
        "shadow",
        &["CREATE TABLE {t} (k INT, v VARCHAR(10))", "INSERT INTO {t} VALUES (1, 'same'), (1, 'same')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TEMPORARY TABLE {} (k INT, v VARCHAR(10), w VARCHAR(10))", t.q())).await;
    c.ok(&format!("INSERT INTO {} VALUES (1, 'same', 'p'), (1, 'same', 'q')", t.q())).await;
    let select = format!("SELECT k, v FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let choose = edit::Identity::Values { columns: vec![0, 1], duplicates: edit::Duplicates::Choose };
    assert_eq!(e.target.identity, choose, "the structure's table: every column shown");
    let temporary = format!("SELECT k, v, w FROM {} ORDER BY w", t.q());
    let held = [[Some("1"), Some("same"), Some("p")], [Some("1"), Some("same"), Some("q")]];
    assert_eq!(cells(&c.rows(&temporary).await), held);
    for choice in [Choice::All, Choice::One] {
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("changed"), e.orig());
        let plan = e.plan(&mut c, &b, &[(0, choice)]).await;
        let got = c.apply(plan.steps.clone(), ApplyTx::Commit).await.map(|done| done.len());
        let rows = c.rows(&temporary).await;
        // Refused at the read of the table's columns, the temporary table's rows as they were.
        let listed = ApplyError::Columns { got: vec!["k".into(), "v".into(), "w".into()] };
        let refused = Err(ApplyFailure { step: Some(1), why: listed });
        assert_eq!((got, cells(&rows)), (refused, held.map(Vec::from).to_vec()), "{choice:?}");
        let read = plan.steps.iter().position(|s| s.expect == Expect::Columns(vec!["k".into(), "v".into()]));
        assert_eq!(read, Some(1), "{choice:?}: after the check, before the write: {:?}", plan.steps);
    }
    c.ok(&format!("DROP TEMPORARY TABLE {}", t.q())).await;
    let permanent = format!("{select} ORDER BY v");
    assert_eq!(cells(&c.rows(&permanent).await), [[Some("1"), Some("same")], [Some("1"), Some("same")]]);
}

/// The same with the temporary table's other column `INVISIBLE` (MySQL 8.0.23 on, MariaDB),
/// which `SELECT *` leaves out: the read of the table's columns lists it all the same, so
/// neither one nor all of the rows is applied, and nothing changes in either table.
#[tokio::test(flavor = "multi_thread")]
async fn one_or_all_is_refused_where_a_temporary_table_has_an_invisible_column_more() {
    let Some(url) = url("one_or_all_is_refused_where_a_temporary_table_has_an_invisible_column_more") else {
        return;
    };
    let t = Table::make(
        &url,
        "shadowinv",
        &["CREATE TABLE {t} (k INT, v VARCHAR(10))", "INSERT INTO {t} VALUES (1, 'same'), (1, 'same')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TEMPORARY TABLE {} (k INT, v VARCHAR(10), w VARCHAR(10) INVISIBLE)", t.q())).await;
    c.ok(&format!("INSERT INTO {} (k, v, w) VALUES (1, 'same', 'p'), (1, 'same', 'q')", t.q())).await;
    let select = format!("SELECT k, v FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let choose = edit::Identity::Values { columns: vec![0, 1], duplicates: edit::Duplicates::Choose };
    assert_eq!(e.target.identity, choose, "the structure's table: every column shown");
    let temporary = format!("SELECT k, v, w FROM {} ORDER BY w", t.q());
    let held = [[Some("1"), Some("same"), Some("p")], [Some("1"), Some("same"), Some("q")]];
    assert_eq!(cells(&c.rows(&temporary).await), held);
    for choice in [Choice::All, Choice::One] {
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("changed"), e.orig());
        let plan = e.plan(&mut c, &b, &[(0, choice)]).await;
        let got = c.apply(plan.steps.clone(), ApplyTx::Commit).await.map(|done| done.len());
        let rows = c.rows(&temporary).await;
        let listed = ApplyError::Columns { got: vec!["k".into(), "v".into(), "w".into()] };
        let refused = Err(ApplyFailure { step: Some(1), why: listed });
        assert_eq!((got, cells(&rows)), (refused, held.map(Vec::from).to_vec()), "{choice:?}");
    }
    c.ok(&format!("DROP TEMPORARY TABLE {}", t.q())).await;
    let permanent = format!("{select} ORDER BY v");
    assert_eq!(cells(&c.rows(&permanent).await), [[Some("1"), Some("same")], [Some("1"), Some("same")]]);
}

/// The same under a session row limit (`sql_select_limit`) that cuts `SHOW COLUMNS` to just the
/// columns the rows were compared on: above the rows' count, so the checks' reset of the limit
/// does not cover it. The read of the columns lists them all the same, and nothing changes.
#[tokio::test(flavor = "multi_thread")]
async fn the_column_read_is_not_cut_by_the_sessions_row_limit() {
    let Some(url) = url("the_column_read_is_not_cut_by_the_sessions_row_limit") else { return };
    let t = Table::make(
        &url,
        "shadowlim",
        &["CREATE TABLE {t} (k INT, v VARCHAR(10), a INT)", "INSERT INTO {t} VALUES (1, 'same', 0), (1, 'same', 0)"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TEMPORARY TABLE {} (k INT, v VARCHAR(10), a INT, w VARCHAR(10) INVISIBLE)", t.q())).await;
    c.ok(&format!("INSERT INTO {} (k, v, a, w) VALUES (1, 'same', 0, 'p'), (1, 'same', 0, 'q')", t.q())).await;
    let select = format!("SELECT k, v, a FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let temporary = format!("SELECT k, v, a, w FROM {} ORDER BY w", t.q());
    let held = [[Some("1"), Some("same"), Some("0"), Some("p")], [Some("1"), Some("same"), Some("0"), Some("q")]];
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("changed"), e.orig());
    let plan = e.plan(&mut c, &b, &[(0, Choice::All)]).await;
    // Three rows at most: more than the two rows checked, as many as the columns compared.
    c.ok("SET SESSION sql_select_limit = 3").await;
    let got = c.apply(plan.steps.clone(), ApplyTx::Commit).await.map(|done| done.len());
    c.ok("SET SESSION sql_select_limit = DEFAULT").await;
    let listed = ApplyError::Columns { got: vec!["k".into(), "v".into(), "a".into(), "w".into()] };
    assert_eq!(
        (got, cells(&c.rows(&temporary).await)),
        (Err(ApplyFailure { step: Some(1), why: listed }), held.map(Vec::from).to_vec())
    );
    c.ok(&format!("DROP TEMPORARY TABLE {}", t.q())).await;
}

/// An `INVISIBLE` column (MySQL 8.0.23 on, MariaDB), which `SELECT *` leaves out, is a column
/// the structure lists: rows that look the same in a result without it may differ in it, so
/// neither one nor all of them is offered, as for any column the result does not show. Shown by
/// name, the rows are found by it too, and each matches one.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_may_differ_in_an_invisible_column_are_not_one_or_all() {
    let Some(url) = url("rows_that_may_differ_in_an_invisible_column_are_not_one_or_all") else { return };
    let t = Table::make(
        &url,
        "invisible",
        &[
            "CREATE TABLE {t} (k INT, v VARCHAR(10), w VARCHAR(10) INVISIBLE)",
            "INSERT INTO {t} (k, v, w) VALUES (1, 'same', 'p'), (1, 'same', 'q')",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT * FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    assert!(
        matches!(e.target.identity, edit::Identity::Values { duplicates: edit::Duplicates::Refuse, .. }),
        "{:?}",
        e.target.identity
    );
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("changed"), e.orig());
    for choice in [Choice::All, Choice::One] {
        let got = e.try_plan(&mut c, &b, &[(0, choice)]).await;
        assert_eq!(got.map(|p| p.steps.len()), Err(PlanError::Ambiguous { row: 0, matches: 2 }), "{choice:?}");
    }
    let select = format!("SELECT k, v, w FROM {} ORDER BY w", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("changed"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    assert_eq!(counts(&c.apply(plan.steps, ApplyTx::Commit).await.expect("applied")), [1, 1]);
    let rows = c.rows(&select).await;
    assert_eq!(cells(&rows), [[Some("1"), Some("changed"), Some("p")], [Some("1"), Some("same"), Some("q")]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_that_differ_only_where_values_do_not_compare_are_refused() {
    let Some(url) = url("rows_that_differ_only_where_values_do_not_compare_are_refused") else { return };
    let t = Table::make(
        &url,
        "float",
        &["CREATE TABLE {t} (k INT, f DOUBLE)", "INSERT INTO {t} VALUES (1, 0.5), (1, 0.25)"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT k, f FROM {} ORDER BY f", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 0)], &text("9"), e.orig());
    assert_eq!(e.try_plan(&mut c, &b, &[]).await.unwrap_err(), PlanError::Ambiguous { row: 0, matches: 2 });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_table_whose_invisible_key_the_result_hides_is_edited_by_its_values() {
    let Some(url) = url("a_table_whose_invisible_key_the_result_hides_is_edited_by_its_values") else { return };
    let t = Table::make(
        &url,
        "gipk",
        &[
            "CREATE TABLE {t} (my_row_id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT INVISIBLE PRIMARY KEY, v VARCHAR(10))",
            "INSERT INTO {t} (v) VALUES ('a'), ('b')",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT * FROM {} ORDER BY v", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    assert!(matches!(e.target.identity, edit::Identity::Values { .. }), "{:?}", e.target.identity);
    let mut b = EditBatch::new();
    b.set(&[(1, 0)], &text("c"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    assert_eq!(counts(&c.apply(plan.steps, ApplyTx::Commit).await.expect("applied")), [1, 1]);
    let rows = c.rows(&format!("SELECT my_row_id, v FROM {} ORDER BY my_row_id", t.q())).await;
    assert_eq!(cells(&rows), [vec![Some("1"), Some("a")], vec![Some("2"), Some("c")]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn in_an_open_transaction_a_failed_apply_goes_back_to_its_savepoint_and_manual_commit_keeps_it_open() {
    let Some(url) =
        url("in_an_open_transaction_a_failed_apply_goes_back_to_its_savepoint_and_manual_commit_keeps_it_open")
    else {
        return;
    };
    let t = Table::make(
        &url,
        "savepoint",
        &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(20))", "INSERT INTO {t} VALUES (1, 'a'), (2, 'b')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, v FROM {} ORDER BY id", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    // Manual commit, no transaction open: the Apply opens one and leaves it open.
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("kept open"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Keep { idle_timeout: None }).await.expect("applied");
    let after = c.collect(|e| matches!(e, DbEvent::TxOpen(true)), 5).await;
    assert!(matches!(after[0], DbEvent::ManualBegun { index: 0, .. }), "{after:?}");
    let mut s = side(&url).await;
    let seen: Option<String> = s.query_first(format!("SELECT v FROM {} WHERE id = 1", t.q())).await.unwrap();
    assert_eq!(seen.as_deref(), Some("a"), "not committed");
    // A later statement of the user's in it, then an Apply that fails on its insert.
    let manual = TxRule::Manual { steps: vec![TxStep::Open], idle_timeout: None };
    let ev = c.run_with(&format!("INSERT INTO {} VALUES (3, 'earlier')", t.q()), manual).await;
    assert!(matches!(ev, DbEvent::Done { .. }), "{ev:?}");
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("mine"), e.orig());
    b.add(1, None, vec![text("3"), text("dup")]);
    let plan = e.plan(&mut c, &b, &[]).await;
    let last = plan.steps.len() - 1;
    let failure = c.apply(plan.steps, ApplyTx::Keep { idle_timeout: None }).await.unwrap_err();
    assert_eq!(failure.step, Some(last));
    assert!(matches!(&failure.why, ApplyError::Db(DbError::Server(m)) if m.contains("1062")), "{failure:?}");
    let after = c.settle(300).await;
    assert!(!after.iter().any(|e| matches!(e, DbEvent::Block(false) | DbEvent::TxClosedBy { .. })), "{after:?}");
    let rows = c.rows(&select).await;
    assert_eq!(
        cells(&rows),
        [vec![Some("1"), Some("kept open")], vec![Some("2"), Some("b")], vec![Some("3"), Some("earlier")]]
    );
    c.id += 1;
    let id = c.id;
    c.session.send(DbCommand::EndTx { id, commit: false });
    c.wait(|e| matches!(e, DbEvent::TxEnded { id: i, .. } if *i == id), 10).await;
    let rows = c.rows(&select).await;
    assert_eq!(cells(&rows), [vec![Some("1"), Some("a")], vec![Some("2"), Some("b")]]);
    s.disconnect().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_session_refuses_an_apply_unsent() {
    let Some(url) = url("a_read_only_session_refuses_an_apply_unsent") else { return };
    let t = Table::make(
        &url,
        "readonly",
        &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(20))", "INSERT INTO {t} VALUES (1, 'a')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, v FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    let mut ro = Conn::open(&url, SessionRole::Query, true).await;
    let failure = ro.apply(steps, ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failure, ApplyFailure { step: None, why: ApplyError::Db(DbError::ReadWriteRefused) });
    assert_eq!(cells(&c.rows(&select).await), [vec![Some("1"), Some("a")]]);
}

/// A 3×3 block pasted from the second column of the first row: two rows overwritten, one new row
/// (its key left to `AUTO_INCREMENT`), read, laid over the rows as one step, planned and applied.
#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_block_overwrites_two_rows_and_adds_one() {
    let Some(url) = url("a_pasted_block_overwrites_two_rows_and_adds_one") else {
        return;
    };
    let t = Table::make(
        &url,
        "paste",
        &[
            "CREATE TABLE {t} (id INT AUTO_INCREMENT PRIMARY KEY, v VARCHAR(20), n INT NOT NULL DEFAULT 7, \
             w VARCHAR(20))",
            "INSERT INTO {t} (v, n, w) VALUES ('a', 1, 'x'), ('b', 2, NULL)",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, v, n, w FROM {} ORDER BY id", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let pasted =
        edit::paste::parse_as("a1,10,x1\nb1,20,\\N\nc1,30,z1\n", edit::paste::Format::Csv, &Default::default())
            .expect("CSV");
    assert_eq!(pasted.format, edit::paste::Format::Csv);
    let mut ops = edit::PasteOps { width: 4, ..Default::default() };
    for (r, row) in pasted.rows.iter().enumerate() {
        let cells = row.iter().enumerate().map(|(k, v)| (k + 1, v.clone()));
        if r < 2 {
            ops.set.extend(cells.map(|(col, v)| ((r, col), v)));
        } else {
            let mut new = vec![Value::Default; 4];
            for (col, v) in cells {
                new[col] = v;
            }
            ops.add.push(new);
        }
    }
    let mut b = EditBatch::new();
    let done = b.paste(ops, e.orig()).expect("pasted");
    assert_eq!((done.changed, done.added.len()), (5, 1));
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.expect("applied");
    let mut other = Conn::open(&url, SessionRole::Query, false).await;
    let rows = other.rows(&select).await;
    assert_eq!(
        cells(&rows),
        [
            vec![Some("1"), Some("a1"), Some("10"), Some("x1")],
            vec![Some("2"), Some("b1"), Some("20"), None],
            vec![Some("3"), Some("c1"), Some("30"), Some("z1")]
        ]
    );
}

/// Cells as the grid's `y` keeps them (the text as read, NULL as NULL: no text read again) pasted
/// below themselves: a tab, a line break, the NULL token as text and an empty text come back as
/// they were, NULL as NULL.
#[tokio::test(flavor = "multi_thread")]
async fn cells_copied_in_the_grid_paste_back_exactly() {
    let Some(url) = url("cells_copied_in_the_grid_paste_back_exactly") else {
        return;
    };
    let t = Table::make(
        &url,
        "gridcopy",
        &[
            "CREATE TABLE {t} (id INT AUTO_INCREMENT PRIMARY KEY, v VARCHAR(20), w VARCHAR(20))",
            "INSERT INTO {t} (v, w) VALUES ('a\\tb\\nc', NULL), ('\\\\N', ''), ('x', 'y')",
        ],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, v, w FROM {} ORDER BY id", t.q());
    let read = c.rows(&select).await;
    let e = Editing::new(&url, &mut c, &t, &select).await;
    // Rows 1–2, `v` and `w`, onto row 3 and a new row.
    let copy: Vec<Vec<Value>> =
        read[..2].iter().map(|r| r[1..].iter().map(|v| v.clone().map_or(Value::Null, Value::Text)).collect()).collect();
    let mut ops = edit::PasteOps { width: 3, ..Default::default() };
    ops.set.extend(copy[0].iter().enumerate().map(|(k, v)| ((2, k + 1), v.clone())));
    ops.add.push(vec![Value::Default, copy[1][0].clone(), copy[1][1].clone()]);
    let mut b = EditBatch::new();
    let done = b.paste(ops, e.orig()).expect("pasted");
    assert_eq!((done.changed, done.added.len()), (2, 1));
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.expect("applied");
    let mut other = Conn::open(&url, SessionRole::Query, false).await;
    let rows = other.rows(&select).await;
    assert_eq!(cells(&rows)[0], [Some("1"), Some("a\tb\nc"), None]);
    assert_eq!(cells(&rows)[2], [Some("3"), Some("a\tb\nc"), None]);
    assert_eq!(cells(&rows)[3], [Some("4"), Some("\\N"), Some("")]);
}

/// How long the Apply of 2,000 statements, sent one by one, may take: a slow runner needs
/// far more than the other tests' wait.
const PASTE_1K_SECS: u64 = 180;

/// 1,000 keyed updates from one paste: a check and a write each, one statement per step (the
/// executor sends them one by one, between the transaction's start and its commit), so at most
/// 2 + 2 × 1,000 statements.
#[tokio::test(flavor = "multi_thread")]
async fn a_paste_of_a_thousand_keyed_updates_stays_within_its_statements() {
    let Some(url) = url("a_paste_of_a_thousand_keyed_updates_stays_within_its_statements") else {
        return;
    };
    let values: Vec<String> = (1..=1_000).map(|i| format!("({i}, 'old')")).collect();
    let insert = format!("INSERT INTO {{t}} VALUES {}", values.join(", "));
    let t = Table::make(&url, "paste_1k", &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(20))", &insert]).await;
    let mut c = Conn::open_paged(&url, SessionRole::Query, false, 2_000).await;
    let select = format!("SELECT id, v FROM {} ORDER BY id", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    assert_eq!(e.rows.len(), 1_000);
    let text: String = (1..=1_000).map(|i| format!("new {i}\n")).collect();
    let pasted = edit::paste::parse(&text, &Default::default()).expect("one column");
    let mut ops = edit::PasteOps { width: 2, ..Default::default() };
    ops.set = pasted.rows.iter().enumerate().map(|(r, row)| ((r, 1), row[0].clone())).collect();
    let mut b = EditBatch::new();
    assert_eq!(b.paste(ops, e.orig()).expect("pasted").changed, 1_000);
    let plan = e.plan(&mut c, &b, &[]).await;
    assert!(plan.steps.len() <= 2 * 1_000, "{} statements besides the transaction's", plan.steps.len());
    let done = c.apply_within(plan.steps, ApplyTx::Commit, PASTE_1K_SECS).await.expect("applied");
    assert_eq!(done.len(), 2_000);
    let rows = c.rows(&format!("SELECT count(*) FROM {} WHERE v LIKE 'new %'", t.q())).await;
    assert_eq!(rows[0][0].as_deref(), Some("1000"));
}

/// Without strict mode the server stores a value it had to change (cut to the column's length,
/// a member of a SET dropped) and only warns: such a step fails with what the server said, and
/// the Apply is rolled back, so nothing it changed is kept. Where the rollback cannot undo it (a
/// table that does not take part in transactions), the failure says changes may be in place.
/// With `sql_notes` off (the server would not count a note) nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_the_server_changes_with_only_a_warning_is_never_applied() {
    let test = "a_value_the_server_changes_with_only_a_warning_is_never_applied";
    let Some(url) = url(test) else { return };
    let make = |engine: &str| {
        [
            format!("CREATE TABLE {{t}} (id INT PRIMARY KEY, v VARCHAR(3), s SET('a', 'b')) ENGINE={engine}"),
            "INSERT INTO {t} VALUES (1, 'a', 'a')".to_string(),
        ]
    };
    let inno = make("InnoDB");
    let t = Table::make(&url, "warned", &[inno[0].as_str(), inno[1].as_str()]).await;
    let my = make("MyISAM");
    let kept = Table::make(&url, "warnedmy", &[my[0].as_str(), my[1].as_str()]).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok("SET SESSION sql_mode = ''").await;
    let select = format!("SELECT id, v, s FROM {} ORDER BY id", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    for (col, value) in [(1, "abcd"), (2, "a,zz")] {
        let mut b = EditBatch::new();
        b.set(&[(0, col)], &text(value), e.orig());
        let plan = e.plan(&mut c, &b, &[]).await;
        for rule in [ApplyTx::Commit, ApplyTx::Keep { idle_timeout: None }] {
            let failure = c.apply(plan.steps.clone(), rule).await.unwrap_err();
            assert_eq!(failure.step, Some(1), "{value}: {failure:?}");
            assert!(
                matches!(&failure.why, ApplyError::Db(DbError::ApplyWarnings(w)) if w.first().is_some_and(|w| w.contains("1265"))),
                "{value}: {failure:?}"
            );
            assert_eq!(cells(&c.rows(&select).await), [[Some("1"), Some("a"), Some("a")]], "{value}: nothing kept");
        }
    }
    // Inside the user's transaction: back to the savepoint, the transaction goes on.
    c.ok("START TRANSACTION").await;
    c.ok(&format!("UPDATE {} SET s = 'b' WHERE id = 1", t.q())).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("abcd"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let failure = c.apply(plan.steps, ApplyTx::Commit).await.unwrap_err();
    assert!(matches!(&failure.why, ApplyError::Db(DbError::ApplyWarnings(_))), "{failure:?}");
    assert_eq!(cells(&c.rows(&select).await), [[Some("1"), Some("a"), Some("b")]], "the user's change stays");
    c.ok("ROLLBACK").await;
    // A table that does not take part in transactions keeps the cut value: said so.
    let select = format!("SELECT id, v, s FROM {} ORDER BY id", kept.q());
    let e = Editing::new(&url, &mut c, &kept, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("abcd"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let failure = c.apply(plan.steps, ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failure, ApplyFailure { step: Some(1), why: ApplyError::Db(DbError::ApplyKept) });
    assert_eq!(cells(&c.rows(&select).await), [[Some("1"), Some("abc"), Some("a")]]);
    // With notes off the server would not count a value it rounded: not sent.
    let e = Editing::new(&url, &mut c, &kept, &select).await;
    c.ok("SET SESSION sql_notes = 0").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("x"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let failure = c.apply(plan.steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failure, ApplyFailure { step: None, why: ApplyError::Db(DbError::ApplyNotesOff) });
    assert_eq!(cells(&c.rows(&select).await), [[Some("1"), Some("abc"), Some("a")]], "nothing sent");
    c.ok("SET SESSION sql_notes = 1").await;
    c.apply(plan.steps, ApplyTx::Commit).await.expect("applied");
    assert_eq!(cells(&c.rows(&select).await), [[Some("1"), Some("x"), Some("a")]]);
}

/// A `TIMESTAMP` read in the session's zone finds its row again in that zone, and a value set
/// there is stored as the same instant: a keyless row is found by its values, `+09:00` on the
/// session and UTC on the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_timestamp_read_in_the_sessions_zone_finds_its_row_and_round_trips() {
    let test = "a_timestamp_read_in_the_sessions_zone_finds_its_row_and_round_trips";
    let Some(url) = url(test) else { return };
    let t = Table::make(
        &url,
        "tszone",
        &["CREATE TABLE {t} (k INT, ts TIMESTAMP NULL)", "INSERT INTO {t} VALUES (1, '2024-01-01 00:00:00')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok("SET time_zone = '+09:00'").await;
    let select = format!("SELECT k, ts FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    assert_eq!(cells(&e.rows), [vec![Some("1"), Some("2024-01-01 09:00:00")]], "read in the session's zone");
    let mut b = EditBatch::new();
    b.set(&[(0, 0)], &text("2"), e.orig());
    b.set(&[(0, 1)], &text("2024-01-02 09:00:00"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.expect("applied");
    let mut s = side(&url).await;
    s.query_drop("SET time_zone = '+00:00'").await.unwrap();
    let rows: Vec<(i32, String)> = s.query(format!("SELECT k, CAST(ts AS CHAR) FROM {}", t.q())).await.unwrap();
    assert_eq!(rows, [(2, "2024-01-02 00:00:00".to_string())], "the same instant, in UTC");
    s.disconnect().await.unwrap();
}

/// A session switched to a client character set the app does not read (`gbk`) sends no edit of
/// a table whose name is outside ASCII: nothing of it reaches the server, and it says why. Back
/// in `utf8mb4` (`SET NAMES utf8mb4`) the same edit applies.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_outside_ascii_is_not_sent_in_a_foreign_client_charset() {
    let Some(url) = url("an_edit_outside_ascii_is_not_sent_in_a_foreign_client_charset") else { return };
    let t = Table::make(
        &url,
        "\u{d45c}",
        &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(20))", "INSERT INTO {t} VALUES (1, 'a')"],
    )
    .await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let select = format!("SELECT id, v FROM {}", t.q());
    let e = Editing::new(&url, &mut c, &t, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("b"), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    assert!(steps.iter().any(|s| !s.sql.is_ascii()), "{steps:?}");
    c.ok("SET NAMES gbk").await;
    let refused = c.apply(steps.clone(), ApplyTx::Commit).await;
    assert!(
        matches!(
            &refused,
            Err(ApplyFailure { step: None, why: ApplyError::Db(DbError::ForeignCharsetText { reconnect: false }) })
        ),
        "{refused:?}"
    );
    c.ok("SET NAMES utf8mb4").await;
    assert_eq!(cells(&c.rows(&select).await), [vec![Some("1"), Some("a")]], "nothing was written");
    let done = c.apply(steps, ApplyTx::Commit).await.expect("applied in utf8mb4");
    assert_eq!(counts(&done), [1, 1]);
    assert_eq!(cells(&c.rows(&select).await), [vec![Some("1"), Some("b")]]);
}

/// The same text is another moment in another time zone: a row that was read in one is not looked for in another,
/// where another row may fit. The session's own zone is read in the Apply, so one that was opened again is as another.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_with_a_timestamp_is_changed_only_in_the_time_zone_it_was_read_in() {
    let Some(url) = url("a_row_with_a_timestamp_is_changed_only_in_the_time_zone_it_was_read_in") else { return };
    let other = ApplyError::Zone { got: "+09:00".into() };
    for key in ["PRIMARY KEY", ""] {
        for delete in [true, false] {
            let ddl = format!("CREATE TABLE {{t}} (ts TIMESTAMP NOT NULL {key}, v INT)");
            let t = Table::make(&url, "moment", &[&ddl]).await;
            let mut c = Conn::open(&url, SessionRole::Query, false).await;
            c.ok("SET time_zone = '+00:00'").await;
            c.ok(&format!("INSERT INTO {} VALUES ('2026-01-02 10:00:00', 1), ('2026-01-02 01:00:00', 1)", t.q())).await;
            let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY ts DESC", t.q())).await;
            let mut b = EditBatch::new();
            match delete {
                true => b.delete(&[0], e.orig()),
                false => b.set(&[(0, 1)], &text("2"), e.orig()),
            };
            // As the app: counted (a table without a key) and planned after the zone is another one.
            c.ok("SET time_zone = '+09:00'").await;
            let steps = e.plan(&mut c, &b, &[]).await.steps;
            let what = format!("{key} delete: {delete}");
            let failed = ApplyFailure { step: Some(0), why: other.clone() };
            assert_eq!(c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err(), failed, "{what}");
            let all = format!("SELECT COUNT(*), SUM(v) FROM {}", t.q());
            assert_eq!(cells(&c.rows(&all).await), [[Some("2"), Some("2")]], "{what}: nothing is changed");
            // In a transaction of the user's too, which stays as it was.
            c.ok("START TRANSACTION").await;
            assert_eq!(c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err(), failed, "{what}");
            c.ok("ROLLBACK").await;
            // Another session, with the zone it starts in.
            let mut again = Conn::open(&url, SessionRole::Query, false).await;
            let why = again.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err().why;
            assert!(matches!(why, ApplyError::Zone { .. }), "{what}: {why:?}");
            again.ok("SET time_zone = '+00:00'").await;
            again.apply(steps, ApplyTx::Commit).await.expect("the zone it was read in");
            let rest = format!("SELECT ts FROM {} WHERE v = 1", t.q());
            assert_eq!(cells(&again.rows(&rest).await), [[Some("2026-01-02 01:00:00")]], "{what}: the row meant");
        }
    }
}

/// A change that has nothing to do with a moment does not ask for the time zone, and one that sets or adds one does.
#[tokio::test(flavor = "multi_thread")]
async fn the_time_zone_is_asked_for_where_a_timestamp_takes_part() {
    let Some(url) = url("the_time_zone_is_asked_for_where_a_timestamp_takes_part") else { return };
    let ddl = "CREATE TABLE {t} (id INT PRIMARY KEY, v INT, ts TIMESTAMP NULL)";
    let t = Table::make(&url, "zoneasked", &[ddl, "INSERT INTO {t} VALUES (1, 1, NULL), (2, 1, NULL)"]).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    c.ok("SET time_zone = '+05:30'").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("2"), e.orig());
    b.delete(&[1], e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    c.apply(steps, ApplyTx::Commit).await.expect("no moment in it");
    let mut set = EditBatch::new();
    set.set(&[(0, 2)], &text("2026-01-02 10:00:00"), e.orig());
    let mut add = EditBatch::new();
    add.add(1, None, vec![text("3"), Value::Null, text("2026-01-02 10:00:00")]);
    for b in [set, add] {
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        let why = c.apply(steps, ApplyTx::Commit).await.unwrap_err().why;
        assert_eq!(why, ApplyError::Zone { got: "+05:30".into() });
    }
}

/// MariaDB takes a virtual column of the time or a random number (MySQL refuses it): it says nothing of a
/// change, so a row with one is deleted, and the column named as not checked.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_whose_virtual_column_changes_by_itself_is_deleted() {
    let Some(url) = url("a_row_whose_virtual_column_changes_by_itself_is_deleted") else { return };
    if !mariadb(&url).await {
        return;
    }
    let ddl = "CREATE TABLE {t} (id INT PRIMARY KEY, a INT, twice INT AS (a * 2) VIRTUAL, \
         seen DATETIME(6) AS (NOW(6)) VIRTUAL, r DOUBLE AS (RAND()) VIRTUAL)";
    let t = Table::make(&url, "anew", &[ddl, "INSERT INTO {t} (id, a) VALUES (1, 5), (2, 6)"]).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&[0], e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    use edit::Unchecked::Anew;
    assert_eq!(plan.unchecked.iter().copied().collect::<Vec<_>>(), [(3, Anew), (4, Anew)]);
    // After the time zone, on which such a column may depend.
    assert!(matches!(plan.steps[0].expect, Expect::Zone(_)), "{}", plan.steps[0].sql);
    assert!(plan.steps[1].sql.contains("`twice`"), "{}", plan.steps[1].sql);
    c.apply(plan.steps, ApplyTx::Commit).await.expect("nobody changed the row");
    assert_eq!(cells(&c.rows(&format!("SELECT id FROM {}", t.q())).await), [[Some("2")]]);
}

/// A type, a value of it, another one and one that only looks like it (or compares as equal to it), and whether
/// MySQL and MariaDB have the type.
type Sample = (&'static str, &'static str, &'static str, &'static str, bool, bool);

const SAMPLES: &[Sample] = &[
    ("INT", "7", "8", "8", true, true),
    ("BIGINT UNSIGNED", "18446744073709551615", "1", "18446744073709551614", true, true),
    ("DECIMAL(6,2)", "1.50", "2", "1.51", true, true),
    ("FLOAT", "0.1", "0.2", "0.1001", true, true),
    ("DOUBLE", "0.1e0 + 0.2e0", "0.3e0", "0.3e0", true, true),
    ("BIT(3)", "b'101'", "b'1'", "b'100'", true, true),
    ("YEAR", "2026", "2025", "2025", true, true),
    ("DATE", "'2026-01-02'", "'2026-01-03'", "'2026-01-03'", true, true),
    ("TIME(3)", "'-10:00:00.5'", "'10:00:00.5'", "'-10:00:00.501'", true, true),
    ("DATETIME(6)", "'2026-01-02 03:04:05.6'", "'2026-01-02'", "'2026-01-02 03:04:05.600001'", true, true),
    ("TIMESTAMP(6)", "'2026-01-02 03:04:05.6'", "'2026-01-02'", "'2026-01-02 03:04:05.600001'", true, true),
    ("CHAR(5)", "'ab'", "'x'", "'AB'", true, true),
    ("VARCHAR(20)", "'ab'", "'x'", "'ab '", true, true),
    ("TINYTEXT", "'ab'", "'x'", "'AB'", true, true),
    ("TEXT", "'ab'", "'x'", "'AB'", true, true),
    ("MEDIUMTEXT", "'ab'", "'x'", "'AB'", true, true),
    ("LONGTEXT", "'ab'", "'x'", "'AB'", true, true),
    ("VARCHAR(20) CHARACTER SET sjis", "_utf8mb4 X'E38182'", "'x'", "_utf8mb4 X'E38184'", true, true),
    ("VARCHAR(20) CHARACTER SET gbk", "_utf8mb4 X'E4B8AD'", "'x'", "_utf8mb4 X'E59BBD'", true, true),
    ("VARCHAR(20) CHARACTER SET euckr", "_utf8mb4 X'EAB080'", "'x'", "_utf8mb4 X'EB8298'", true, true),
    ("VARCHAR(20) CHARACTER SET latin2", "'a'", "'x'", "'A'", true, true),
    ("BINARY(4)", "X'61'", "X'62'", "X'6100000A'", true, true),
    ("VARBINARY(8)", "X'61'", "X'62'", "X'6100'", true, true),
    ("TINYBLOB", "X'61'", "X'62'", "X'6100'", true, true),
    ("BLOB", "X'61'", "X'62'", "X'6100'", true, true),
    ("MEDIUMBLOB", "X'61'", "X'62'", "X'6100'", true, true),
    ("LONGBLOB", "X'61'", "X'62'", "X'6100'", true, true),
    ("ENUM('a','b')", "'a'", "'b'", "'b'", true, true),
    ("SET('a','b')", "'a,b'", "'b'", "'a'", true, true),
    ("JSON", "'{\"a\": 1}'", "'[]'", "'{\"a\": \"1\"}'", true, true),
    (
        "POINT",
        "ST_GeomFromText('POINT(1 2)')",
        "ST_GeomFromText('POINT(1 3)')",
        "ST_GeomFromText('POINT(2 1)')",
        true,
        true,
    ),
    (
        "GEOMETRY",
        "ST_GeomFromText('LINESTRING(0 0, 1 1)')",
        "ST_GeomFromText('POINT(1 3)')",
        "ST_GeomFromText('LINESTRING(1 1, 0 0)')",
        true,
        true,
    ),
    ("UUID", "'6ccd780c-baba-1026-9564-5b8c656024db'", "UUID()", "UUID()", false, true),
    ("INET4", "'10.0.0.1'", "'10.0.0.2'", "'10.0.0.2'", false, true),
    ("INET6", "'::1'", "'::2'", "'::ffff:10.0.0.1'", false, true),
];

/// Whatever the type of a column: a value that nobody changed is overwritten and its row deleted, and one that was
/// changed since it was read is not, also when it became NULL or was it.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_of_any_type_changed_since_it_was_read_is_never_overwritten() {
    let Some(url) = url("a_value_of_any_type_changed_since_it_was_read_is_never_overwritten") else { return };
    let maria = mariadb(&url).await;
    let mut side = side(&url).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let mut wrong = Vec::new();
    for (i, (ty, value, other, alike, ..)) in SAMPLES.iter().enumerate().filter(|(_, s)| if maria { s.5 } else { s.4 })
    {
        let cases = [
            ("same", *value, None),
            ("other", *value, Some(*other)),
            ("alike", *value, Some(*alike)),
            ("gone", *value, Some("NULL")),
            ("come", "NULL", Some(*value)),
            ("still NULL", "NULL", None),
        ];
        let ddl = format!("CREATE TABLE {{t}} (id INT PRIMARY KEY, v {ty} NULL)");
        let rows = cases.iter().enumerate().flat_map(|(i, (_, from, _))| [(i, *from), (i + 10, *from)]);
        let rows = rows.map(|(id, from)| format!("({id}, {from})")).collect::<Vec<_>>().join(", ");
        let t = Table::make(&url, &format!("any{i}"), &[&ddl, &format!("INSERT INTO {{t}} VALUES {rows}")]).await;
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
        for (i, (_, _, to)) in cases.iter().enumerate() {
            if let Some(to) = to {
                let sql = format!("UPDATE {} SET v = {to} WHERE id IN ({i}, {})", t.q(), i + 10);
                side.query_drop(sql).await.unwrap();
            }
        }
        for (i, (what, _, to)) in cases.iter().enumerate() {
            for delete in [false, true] {
                let row = if delete { i + cases.len() } else { i };
                let mut b = EditBatch::new();
                if delete {
                    b.delete(&[row], e.orig());
                } else {
                    let shown = e.rows[0][1].clone().expect("a value");
                    let set = if e.rows[row][1].is_none() { text(&shown) } else { Value::Null };
                    b.set(&[(row, 1)], &set, e.orig());
                }
                let plan = e.plan(&mut c, &b, &[]).await;
                assert!(plan.unchecked.is_empty(), "{ty}: {:?}", plan.unchecked);
                // After the time zone, where that is read.
                let check = plan.steps.iter().position(|s| !matches!(s.expect, Expect::Zone(_)));
                let got = c.apply(plan.steps, ApplyTx::Commit).await.map(drop);
                let changed = ApplyFailure { step: check, why: ApplyError::Count { got: 0 } };
                let want = if to.is_some() { Err(changed) } else { Ok(()) };
                if got != want {
                    wrong.push(format!("{ty} {what} delete={delete}: {got:?}"));
                }
            }
        }
    }
    side.disconnect().await.unwrap();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A row that no key finds may be gone, and another one there with the same values in what compares exactly: an
/// edit of any column does not go to that one, nor a delete.
#[tokio::test(flavor = "multi_thread")]
async fn another_row_is_never_changed_in_place_of_the_one_read() {
    let Some(url) = url("another_row_is_never_changed_in_place_of_the_one_read") else { return };
    let mut side = side(&url).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    for set in [Some(1), Some(2), None] {
        for gone in [false, true] {
            let ddl = "CREATE TABLE {t} (a INT, b INT, d DOUBLE)";
            let t = Table::make(&url, "other", &[ddl, "INSERT INTO {t} VALUES (1, 1, 0.1)"]).await;
            let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
            let mut b = EditBatch::new();
            match set {
                Some(column) => b.set(&[(0, column)], &text("7"), e.orig()),
                None => b.delete(&[0], e.orig()),
            };
            let plan = e.plan(&mut c, &b, &[]).await;
            if gone {
                side.query_drop(format!("DELETE FROM {}", t.q())).await.unwrap();
                side.query_drop(format!("INSERT INTO {} VALUES (1, 1, 0.2)", t.q())).await.unwrap();
            }
            let got = c.apply(plan.steps, ApplyTx::Commit).await.map(drop);
            let changed = ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } };
            assert_eq!(got, if gone { Err(changed) } else { Ok(()) }, "set: {set:?}, gone: {gone}");
        }
    }
    side.disconnect().await.unwrap();
}

/// A column computed from a `TIMESTAMP` at each read is shown in the session's time zone as well, whatever its type,
/// and the result need not show the `TIMESTAMP`: a row found by it is changed only in the zone it was read in.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_found_by_a_column_computed_from_a_timestamp_is_changed_only_in_its_time_zone() {
    let name = "a_row_found_by_a_column_computed_from_a_timestamp_is_changed_only_in_its_time_zone";
    let Some(url) = url(name) else { return };
    for (i, ty) in ["DATETIME", "VARCHAR(40)", "DATE", "BIGINT"].into_iter().enumerate() {
        let of = match ty {
            "BIGINT" => "HOUR(s)",
            _ => "s",
        };
        let ddl = format!("CREATE TABLE {{t}} (s TIMESTAMP NOT NULL, d {ty} AS ({of}) VIRTUAL, x INT)");
        let t = Table::make(&url, &format!("computed{i}"), &[&ddl]).await;
        for delete in [true, false] {
            let mut c = Conn::open(&url, SessionRole::Query, false).await;
            c.ok("SET time_zone = '+00:00'").await;
            c.ok(&format!("DELETE FROM {}", t.q())).await;
            // Nine hours on, the second looks as the first did.
            let rows = "('2026-01-02 20:00:00', 1), ('2026-01-01 11:00:00', 1), ('2026-01-02 11:00:00', 1)";
            c.ok(&format!("INSERT INTO {} (s, x) VALUES {rows}", t.q())).await;
            let e = Editing::new(&url, &mut c, &t, &format!("SELECT d, x FROM {} ORDER BY s DESC", t.q())).await;
            let mut b = EditBatch::new();
            match delete {
                true => b.delete(&[0], e.orig()),
                false => b.set(&[(0, 1)], &text("2"), e.orig()),
            };
            c.ok("SET time_zone = '+09:00'").await;
            // Whether another row fits or none does: nothing is written.
            if let Ok(plan) = e.try_plan(&mut c, &b, &[]).await {
                let got = c.apply(plan.steps, ApplyTx::Commit).await.unwrap_err();
                let want = ApplyFailure { step: Some(0), why: ApplyError::Zone { got: "+09:00".into() } };
                assert_eq!(got, want, "{ty}, delete: {delete}");
            }
            let left = c.rows(&format!("SELECT COUNT(*), SUM(x) FROM {}", t.q())).await;
            assert_eq!(cells(&left), [[Some("3"), Some("3")]], "{ty}, delete: {delete}");
        }
    }
}

/// Rows that no key finds, many of them the same, and random changes of them, each of just one: as many rows are
/// changed as were asked for, each by the changes made to it, or none is. A text is short, long, or too long for a
/// statement, and may differ in its last character alone.
#[tokio::test(flavor = "multi_thread")]
async fn each_change_of_one_of_equal_rows_goes_to_a_row_of_its_own() {
    let Some(url) = url("each_change_of_one_of_equal_rows_goes_to_a_row_of_its_own") else { return };
    let t = Table::make(&url, "each", &["CREATE TABLE {t} (a INT, u LONGTEXT, w VARCHAR(20))"]).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let mut seed: u64 = 1326;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n
    };
    let (mut applied, mut refused) = (0, 0);
    for round in 0..60 {
        let length = [5, 150_000, 300_000][round % 3];
        c.ok(&format!("DELETE FROM {}", t.q())).await;
        for _ in 0..2 + random(4) {
            let (a, end) = (random(2), random(3).min(1));
            c.ok(&format!("INSERT INTO {} VALUES ({a}, CONCAT(REPEAT('m', {length}), '{end}'), 'w')", t.q())).await;
        }
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
        // What the table has to hold after it: each row with its own changes.
        let mut want = e.rows.clone();
        let mut b = EditBatch::new();
        for (row, want) in want.iter_mut().enumerate() {
            match random(4) {
                0 => {}
                1 => {
                    b.delete(&[row], e.orig());
                    want.clear();
                }
                n => {
                    for _ in 0..n - 1 {
                        let column = random(3);
                        let new = (100 * round + 10 * row + column + 1000).to_string();
                        b.set(&[(row, column)], &text(&new), e.orig());
                        want[column] = Some(new);
                    }
                }
            }
        }
        let choices: Vec<(usize, Choice)> = (0..e.rows.len()).map(|r| (r, Choice::One)).collect();
        match e.try_plan(&mut c, &b, &choices).await {
            Ok(plan) => {
                c.apply(plan.steps, ApplyTx::Commit).await.unwrap_or_else(|f| panic!("round {round}: {f:?}"));
                applied += 1;
            }
            Err(PlanError::Ambiguous { .. }) if length > 5 => {
                want = e.rows.clone();
                refused += 1;
            }
            Err(e) => panic!("round {round}: {e:?}"),
        }
        let mut left = c.rows(&format!("SELECT * FROM {}", t.q())).await;
        want.retain(|r| !r.is_empty());
        want.sort();
        left.sort();
        assert!(left == want, "round {round}, {length}: {:?}", b.counts());
    }
    assert!(applied > 20 && refused > 5, "{applied} applied, {refused} refused");
}

/// A text that the session writes in another character set than it was read in looks other though nobody changed
/// it: that is said, and not that it was changed. A value that no such setting touches is told as changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_character_set_changed_since_the_read_is_said() {
    let Some(url) = url("a_character_set_changed_since_the_read_is_said") else { return };
    let mut side = side(&url).await;
    let ddl = "CREATE TABLE {t} (id INT PRIMARY KEY, s VARCHAR(20) CHARACTER SET sjis, d DOUBLE)";
    let t = Table::make(&url, "charset", &[ddl, "INSERT INTO {t} VALUES (1, _utf8mb4 X'E38182', 1.5)"]).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&[0], e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    c.ok("SET character_set_results = latin1").await;
    let settings = vec!["character_set_results".to_string()];
    let got = c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(got, ApplyFailure { step: Some(0), why: ApplyError::Settings { settings } });
    side.query_drop(format!("UPDATE {} SET d = 2", t.q())).await.unwrap();
    let got = c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(got, ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } });
    side.query_drop(format!("UPDATE {} SET d = 1.5", t.q())).await.unwrap();
    c.ok("SET character_set_results = utf8mb4").await;
    c.apply(steps, ApplyTx::Commit).await.expect("nobody changed it");
    side.disconnect().await.unwrap();
}

/// A `TIMESTAMP` that is read again in another time zone than it was read in looks other though nobody changed it:
/// the time zone is read first, and nothing after it. In the same one a change is seen.
#[tokio::test(flavor = "multi_thread")]
async fn a_time_zone_changed_since_the_read_is_said() {
    let Some(url) = url("a_time_zone_changed_since_the_read_is_said") else { return };
    let ddl = "CREATE TABLE {t} (id INT PRIMARY KEY, ts TIMESTAMP NULL)";
    let t = Table::make(&url, "zone", &[ddl, "INSERT INTO {t} VALUES (1, '2026-01-02 03:04:05')"]).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok("SET time_zone = '+00:00'").await;
    let mut e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
    // Read again, as the app has it once the session's time zone is another one.
    e.target.columns[1].as_mut().unwrap().exact = edit::Exactness::Inexact(edit::Inexact::Unknown);
    let mut b = EditBatch::new();
    b.delete(&[0], e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    c.ok("SET time_zone = '+09:00'").await;
    let got = c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(got, ApplyFailure { step: Some(0), why: ApplyError::Zone { got: "+09:00".into() } });
    c.ok("SET time_zone = '+00:00'").await;
    c.ok(&format!("UPDATE {} SET ts = '2026-01-02 03:04:06'", t.q())).await;
    let got = c.apply(steps, ApplyTx::Commit).await.unwrap_err();
    assert_eq!(got, ApplyFailure { step: Some(1), why: ApplyError::Count { got: 0 } });
}

/// A text too long for a statement is read again: it is edited and its row deleted, with a key and without one, and
/// a change of one character is seen. The session's row limit does not cut the check.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_too_long_for_a_statement_is_read_again() {
    let Some(url) = url("a_text_too_long_for_a_statement_is_read_again") else { return };
    let mut side = side(&url).await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    for (key, length) in [("PRIMARY KEY", 300_000), ("", 300_000), ("PRIMARY KEY", 5_000_000)] {
        for case in 0..4 {
            let (delete, change) = (case & 1 != 0, case & 2 != 0);
            let ddl = format!("CREATE TABLE {{t}} (id INT {key}, v LONGTEXT)");
            let row = format!("INSERT INTO {{t}} VALUES (1, REPEAT('x', {length}))");
            let t = Table::make(&url, "long", &[&ddl, &row]).await;
            let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
            assert_eq!(e.rows[0][1].as_ref().map(String::len), Some(length), "read whole");
            let mut b = EditBatch::new();
            match delete {
                true => b.delete(&[0], e.orig()),
                false => b.set(&[(0, 1)], &text("mine"), e.orig()),
            };
            let plan = e.plan(&mut c, &b, &[]).await;
            assert!(plan.unchecked.is_empty(), "{:?}", plan.unchecked);
            if change {
                let sql = format!("UPDATE {} SET v = INSERT(v, {}, 1, 'y')", t.q(), length / 2);
                side.query_drop(sql).await.unwrap();
            }
            c.ok("SET sql_select_limit = 1").await;
            let got = c.apply(plan.steps, ApplyTx::Commit).await.map(drop);
            let changed = ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } };
            assert_eq!(got, if change { Err(changed) } else { Ok(()) }, "{key} {length} {delete} {change}");
        }
    }
    side.disconnect().await.unwrap();
}

/// A way to the server with a long round trip, which counts how often the client waited for an answer before it
/// sent more.
struct Far {
    addr: std::net::SocketAddr,
    waited: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Far {
    async fn start(upstream: String) -> Far {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let waited = std::sync::Arc::new(AtomicUsize::new(0));
        let count = waited.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let server = tokio::net::TcpStream::connect(&upstream).await.unwrap();
                let ((from_client, to_client), (from_server, to_server)) = (client.into_split(), server.into_split());
                let answered = std::sync::Arc::new(AtomicBool::new(false));
                let (count, sent) = (count.clone(), answered.clone());
                tokio::spawn(later(from_client, to_server, move || {
                    if sent.swap(false, Ordering::SeqCst) {
                        count.fetch_add(1, Ordering::SeqCst);
                    }
                }));
                tokio::spawn(later(from_server, to_client, move || answered.store(true, Ordering::SeqCst)));
            }
        });
        Far { addr, waited }
    }

    /// `url` on this way.
    async fn to(url: &str) -> (Far, String) {
        let (head, rest) = url.rsplit_once('@').unwrap();
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let far = Far::start(rest[..end].to_string()).await;
        let there = format!("{head}@{}{}", far.addr, &rest[end..]);
        (far, there)
    }

    fn waited(&self) -> usize {
        self.waited.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Passes on what comes in, 20 ms later (`seen` once it came).
async fn later(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    seen: impl Fn() + Send + 'static,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tx, mut rx) = unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((at, bytes)) = rx.recv().await {
            tokio::time::sleep_until(at).await;
            if to.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    let mut buf = vec![0; 64 * 1024];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        seen();
        if tx.send((tokio::time::Instant::now() + Duration::from_millis(20), buf[..n].to_vec())).is_err() {
            return;
        }
    }
}

/// Inserts rows 1 to `n` into `t`: `id`, then `values` with `#` for the number.
async fn fill(url: &str, t: &Table, n: usize, values: &str) {
    let rows: Vec<String> = (1..=n).map(|i| format!("({i}, {})", values.replace('#', &i.to_string()))).collect();
    let mut c = side(url).await;
    c.query_drop(format!("INSERT INTO {} VALUES {}", t.q(), rows.join(", "))).await.unwrap();
    c.query_drop(format!("ANALYZE TABLE {}", t.q())).await.unwrap();
}

/// The time of deletes does not come from round trips for each row, whatever the types of their columns, and the
/// checks of changed rows go together too.
#[tokio::test(flavor = "multi_thread")]
async fn many_rows_take_few_round_trips() {
    let Some(url) = url("many_rows_take_few_round_trips") else { return };
    let (far, there) = Far::to(&url).await;
    let plain = ("v VARCHAR(40)", "'v#'");
    let more = (
        "v VARCHAR(40), j JSON, f FLOAT, g DOUBLE, d DECIMAL(20, 5), e ENUM('a', 'b'), s SET('x', 'y'), b BIT(9), \
         at DATETIME(3), ts TIMESTAMP NULL, y YEAR, x VARBINARY(20), l LONGTEXT CHARACTER SET latin1, c CHAR(5) \
         CHARACTER SET gbk",
        "'v#', '{\"n\": [1.50, #]}', #.123, 1 / #, #.5, 'b', 'x,y', b'101', '2026-01-02 03:04:05.678', \
         '2026-01-02 03:04:05', 2026, X'00FF', 'caf\u{e9}', '\u{4e2d}'",
    );
    for (columns, values) in [plain, more] {
        let t = Table::make(&url, "far", &[&format!("CREATE TABLE {{t}} (id INT PRIMARY KEY, {columns})")]).await;
        fill(&url, &t, 300, values).await;
        let mut c = Conn::open(&there, SessionRole::Query, false).await;
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
        let mut b = EditBatch::new();
        b.delete(&(0..250).collect::<Vec<_>>(), e.orig());
        for r in 250..300 {
            b.set(&[(r, 1)], &text("new"), e.orig());
        }
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        let before = far.waited();
        let applied = c.apply_within(steps.clone(), ApplyTx::Commit, 60).await.expect("applied");
        let waited = far.waited() - before;
        assert_eq!(applied.len(), steps.len());
        // The 50 changes are written one by one.
        assert!(waited < 50 + 25, "{waited} round trips for {} statements: {columns}", steps.len());
        let left = c.rows(&format!("SELECT COUNT(*), SUM(v = 'new') FROM {}", t.q())).await;
        assert_eq!(cells(&left), [[Some("50"), Some("50")]]);
    }
}

/// Of rows that are checked together, the first that does not match is named, and nothing is kept: one that was
/// changed, one that is locked, one whose value read again was changed.
#[tokio::test(flavor = "multi_thread")]
async fn the_row_that_does_not_match_is_named_among_many() {
    let Some(url) = url("the_row_that_does_not_match_is_named_among_many") else { return };
    let t = Table::make(&url, "among", &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(40), f FLOAT)"]).await;
    fill(&url, &t, 250, "'v', 0.5").await;
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&(0..250).collect::<Vec<_>>(), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    let count = |step: usize, got: u64| ApplyFailure { step: Some(step), why: ApplyError::Count { got } };
    let (mut other, mut lock) = (side(&url).await, side(&url).await);
    other.query_drop(format!("UPDATE {} SET v = 'theirs' WHERE id = 131", t.q())).await.unwrap();
    lock.query_drop("START TRANSACTION").await.unwrap();
    lock.query_drop(format!("UPDATE {} SET v = 'held' WHERE id = 171", t.q())).await.unwrap();
    assert_eq!(c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err(), count(130, 0));
    other.query_drop(format!("UPDATE {} SET v = 'v' WHERE id = 131", t.q())).await.unwrap();
    let failed = c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failed.step, Some(170));
    assert!(matches!(failed.why, ApplyError::Db(DbError::LockBusy(_))), "{failed:?}");
    lock.query_drop("ROLLBACK").await.unwrap();
    other.query_drop(format!("UPDATE {} SET f = 0.25 WHERE id = 205", t.q())).await.unwrap();
    assert_eq!(c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err(), count(204, 0));
    let left = format!("SELECT COUNT(*) FROM {}", t.q());
    assert_eq!(c.rows(&left).await[0][0].as_deref(), Some("250"));
    other.query_drop(format!("UPDATE {} SET f = 0.5 WHERE id = 205", t.q())).await.unwrap();
    c.apply(steps, ApplyTx::Commit).await.expect("applied");
    assert_eq!(c.rows(&left).await[0][0].as_deref(), Some("0"));
}

/// Most rows of a table are deleted while other sessions hold some of the others: only the rows of the Apply are
/// locked, by a key of one column and of two.
#[tokio::test(flavor = "multi_thread")]
async fn many_deletes_lock_no_other_row() {
    let Some(url) = url("many_deletes_lock_no_other_row") else { return };
    let (far, there) = Far::to(&url).await;
    for (key, select) in [("PRIMARY KEY (id)", "ORDER BY id"), ("PRIMARY KEY (name, id)", "ORDER BY id")] {
        let ddl = format!("CREATE TABLE {{t}} (id INT, name VARCHAR(20) NOT NULL, KEY (name), {key})");
        let t = Table::make(&url, "others", &[&ddl]).await;
        fill(&url, &t, 400, "CONCAT('N\u{e9}', # % 7)").await;
        let mut c = Conn::open(&there, SessionRole::Query, false).await;
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} {select}", t.q())).await;
        let mut b = EditBatch::new();
        // Every tenth stays.
        b.delete(&(0..400).filter(|i| i % 10 != 5).collect::<Vec<_>>(), e.orig());
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        assert!(steps[360..].iter().all(|s| s.joins.is_some()), "{key}");
        let mut lock = side(&url).await;
        // So that it holds only the rows that it changes.
        lock.query_drop("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED").await.unwrap();
        lock.query_drop("START TRANSACTION").await.unwrap();
        lock.query_drop(format!("UPDATE {} SET name = CONCAT(name, 'x') WHERE id % 10 = 6", t.q())).await.unwrap();
        assert_eq!(lock.affected_rows(), 40);
        c.ok("SET SESSION innodb_lock_wait_timeout = 1").await;
        let before = far.waited();
        // Left open: the rows that it holds are the ones it deleted.
        let keep = ApplyTx::Keep { idle_timeout: None };
        c.apply(steps, keep).await.unwrap_or_else(|f| panic!("{key}: {f:?}"));
        // As one statement each time: the single ones would do it too.
        assert!(far.waited() - before < 25, "{key}: {} round trips", far.waited() - before);
        // The other session's own rows are still its own to change.
        lock.query_drop(format!("UPDATE {} SET name = 'y' WHERE id = 396", t.q())).await.unwrap();
        lock.query_drop("COMMIT").await.unwrap();
        c.ok("COMMIT").await;
        assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await[0][0].as_deref(), Some("40"), "{key}");
    }
}

/// A delete that a cascade of another one of the Apply did already: the deletes as one do not do what they must, they
/// are undone, and the single ones name the row. In the user's own transaction what came before stays.
#[tokio::test(flavor = "multi_thread")]
async fn deletes_that_take_each_others_rows_are_undone_and_named() {
    let Some(url) = url("deletes_that_take_each_others_rows_are_undone_and_named") else { return };
    let ddl = "CREATE TABLE {t} (id INT PRIMARY KEY, parent INT NULL, \
               CONSTRAINT FOREIGN KEY (parent) REFERENCES {t} (id) ON DELETE CASCADE)";
    let name = format!("zz_it_apply_cascade_{}", std::process::id());
    let t = Table::make(&url, "cascade", &[&ddl.replace("REFERENCES {t}", &format!("REFERENCES shop.{name}"))]).await;
    let mut other = side(&url).await;
    other.query_drop(format!("INSERT INTO {} VALUES (1, NULL), (2, NULL), (3, 2), (4, NULL)", t.q())).await.unwrap();
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&[0, 1, 2, 3], e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    c.ok("START TRANSACTION").await;
    c.ok(&format!("INSERT INTO {} VALUES (9, NULL)", t.q())).await;
    // The checks, then the deletes: row 3 went with row 2.
    let failed = c.apply(steps, ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failed, ApplyFailure { step: Some(4 + 2), why: ApplyError::Count { got: 0 } });
    c.ok("COMMIT").await;
    let left = c.rows(&format!("SELECT GROUP_CONCAT(id ORDER BY id) FROM {}", t.q())).await;
    assert_eq!(left[0][0].as_deref(), Some("1,2,3,4,9"));
}

/// One of 100 deletes finds no row, in the middle of many: it is noticed by the count, all is undone, and only the
/// deletes that it was among go one by one to name it.
#[tokio::test(flavor = "multi_thread")]
async fn one_delete_of_a_hundred_that_finds_no_row_undoes_all() {
    let Some(url) = url("one_delete_of_a_hundred_that_finds_no_row_undoes_all") else { return };
    let (far, there) = Far::to(&url).await;
    let name = format!("zz_it_apply_hundred_{}", std::process::id());
    let ddl = format!(
        "CREATE TABLE {{t}} (id INT PRIMARY KEY, parent INT NULL, \
         CONSTRAINT FOREIGN KEY (parent) REFERENCES shop.{name} (id) ON DELETE CASCADE)"
    );
    let t = Table::make(&url, "hundred", &[&ddl]).await;
    fill(&url, &t, 300, "NULL").await;
    let mut other = side(&url).await;
    // Row 250 goes with row 20: another group of deletes.
    other.query_drop(format!("UPDATE {} SET parent = 20 WHERE id = 250", t.q())).await.unwrap();
    let mut c = Conn::open(&there, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&(0..300).collect::<Vec<_>>(), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    let before = far.waited();
    let failed = c.apply_within(steps, ApplyTx::Commit, 60).await.unwrap_err();
    assert_eq!(failed, ApplyFailure { step: Some(300 + 249), why: ApplyError::Count { got: 0 } });
    let waited = far.waited() - before;
    assert!(waited < 80, "{waited} round trips");
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await[0][0].as_deref(), Some("300"));
}

/// Where a rollback leaves something, the deletes go one by one: after the one that did not do what it must no other
/// one goes. And a temporary table, which a statement can't read twice, is edited as before.
#[tokio::test(flavor = "multi_thread")]
async fn deletes_that_are_not_undone_whole_go_one_by_one() {
    let Some(url) = url("deletes_that_are_not_undone_whole_go_one_by_one") else { return };
    let (far, there) = Far::to(&url).await;
    let log = Table::make(&url, "log", &["CREATE TABLE {t} (id INT) ENGINE = MyISAM"]).await;
    for (what, engine) in [("myisam", "MyISAM"), ("trigger", "InnoDB"), ("temporary", "InnoDB")] {
        let ddl = format!("CREATE TABLE {{t}} (id INT PRIMARY KEY, v VARCHAR(9)) ENGINE = {engine}");
        let t = Table::make(&url, &format!("alone_{what}"), &[&ddl]).await;
        fill(&url, &t, 60, "'v'").await;
        if what == "trigger" {
            let sql = format!(
                "CREATE TRIGGER shop.{}_t AFTER DELETE ON {} FOR EACH ROW INSERT INTO {} VALUES (OLD.id)",
                t.name,
                t.q(),
                log.q()
            );
            let Ok(admin) = std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL") else {
                let _ = writeln!(std::io::stderr(), "SKIPPED the trigger: DATARIG_TEST_MYSQL_ADMIN_URL is unset");
                continue;
            };
            side(&admin).await.query_drop(sql).await.unwrap();
        }
        let mut c = Conn::open(&there, SessionRole::Query, false).await;
        if what == "temporary" {
            c.ok(&format!("CREATE TEMPORARY TABLE {} (id INT PRIMARY KEY, v VARCHAR(9)) SELECT * FROM {0}", t.q()))
                .await;
        }
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
        let mut b = EditBatch::new();
        b.delete(&(0..60).collect::<Vec<_>>(), e.orig());
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        let before = far.waited();
        c.apply_within(steps, ApplyTx::Commit, 60).await.unwrap_or_else(|f| panic!("{what}: {f:?}"));
        let waited = far.waited() - before;
        if what != "temporary" {
            assert!(waited >= 60, "{what}: {waited} round trips for 60 deletes");
        }
        assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await[0][0].as_deref(), Some("0"), "{what}");
        let real = side(&url).await.query_first::<u64, _>(format!("SELECT COUNT(*) FROM {}", t.q())).await.unwrap();
        assert_eq!(real, Some(if what == "temporary" { 60 } else { 0 }), "{what}");
    }
}

/// A deadlock among the checks that go together ends the transaction on the server. What comes after it must not run
/// outside of one: when the last write then fails, nothing of the others is kept. With a transaction of the Apply's
/// own, and in the user's.
#[tokio::test(flavor = "multi_thread")]
async fn a_deadlock_among_the_checks_leaves_no_write_outside_a_transaction() {
    let Some(url) = url("a_deadlock_among_the_checks_leaves_no_write_outside_a_transaction") else { return };
    for own in [true, false] {
        let t = Table::make(&url, "deadlock", &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(9))"]).await;
        fill(&url, &t, 300, "'v'").await;
        let step = |sql: String, expect| edit::Step {
            sql: sql.into(),
            expect,
            origin: edit::Origin::Row(0),
            one: false,
            alone: false,
            joins: None,
        };
        // Without NOWAIT, so that they wait as on a server that has none.
        let mut steps: Vec<edit::Step> = (1..=150)
            .map(|i| step(format!("SELECT 1 FROM {} WHERE id = {i} FOR UPDATE", t.q()), Expect::Rows(1)))
            .collect();
        for i in [1, 2, 3] {
            steps.push(step(format!("UPDATE {} SET v = 'new' WHERE id = {i}", t.q()), Expect::Affected(1)));
        }
        steps.push(step(format!("UPDATE {} SET v = 'new' WHERE id = 4000", t.q()), Expect::Affected(1)));
        // The other session changed more rows, so the server gives up the Apply's transaction.
        let mut other = side(&url).await;
        other.query_drop("START TRANSACTION").await.unwrap();
        other.query_drop(format!("UPDATE {} SET v = 'other' WHERE id > 140", t.q())).await.unwrap();
        let mut c = Conn::open(&url, SessionRole::Query, false).await;
        if !own {
            c.ok("START TRANSACTION").await;
            c.ok(&format!("INSERT INTO {} VALUES (-1, 'mine')", t.q())).await;
        }
        c.id += 1;
        let id = c.id;
        c.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
        // The first hundred are checked, and the second waits.
        tokio::time::sleep(Duration::from_millis(800)).await;
        other.query_drop(format!("UPDATE {} SET v = 'other' WHERE id = 1", t.q())).await.expect("not the victim");
        other.query_drop("ROLLBACK").await.unwrap();
        let DbEvent::Applied { result, .. } =
            c.wait(|e| matches!(e, DbEvent::Applied { id: i, .. } if *i == id), 30).await
        else {
            unreachable!()
        };
        let failed = result.expect_err("the last write finds no row");
        let left = side(&url)
            .await
            .query_first::<(u64, u64), _>(format!("SELECT COUNT(*), CAST(SUM(v = 'new') AS UNSIGNED) FROM {}", t.q()))
            .await
            .unwrap();
        assert_eq!(left, Some((300, 0)), "own {own}: {failed:?}");
    }
}

/// The same with `LOCK TABLES` of another session, which waits for the user's transaction and then stands in the way of
/// the Apply: nothing is written, the deadlock is said, and so is that the user's transaction is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_deadlock_with_lock_tables_writes_nothing_and_says_the_transaction_is_gone() {
    let Some(url) = url("a_deadlock_with_lock_tables_writes_nothing_and_says_the_transaction_is_gone") else { return };
    for deletes in [true, false] {
        let ddl = "CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(9))";
        let t = Table::make(&url, "tables_a", &[ddl, "INSERT INTO {t} VALUES (1,'v'),(2,'v'),(3,'v'),(4,'v')"]).await;
        let held = Table::make(&url, "tables_b", &[ddl, "INSERT INTO {t} VALUES (1,'v')"]).await;
        let mut c = Conn::open(&url, SessionRole::Query, false).await;
        let select = format!("SELECT * FROM {} ORDER BY id", t.q());
        let e = Editing::new(&url, &mut c, &t, &select).await;
        let mut b = EditBatch::new();
        if deletes {
            b.delete(&[0, 1, 2], e.orig());
        } else {
            for row in 0..3 {
                b.set(&[(row, 1)], &text("new"), e.orig());
            }
        }
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        c.ok("START TRANSACTION").await;
        c.ok(&format!("UPDATE {} SET v = 'mine'", held.q())).await;
        c.rows(&select).await;
        c.settle(100).await;
        let mut other = side(&url).await;
        let lock = format!("LOCK TABLES {} WRITE, {} WRITE", t.q(), held.q());
        let locks = tokio::spawn(async move {
            other.query_drop(lock).await.unwrap();
            other.query_drop("DO SLEEP(2)").await.unwrap();
            other.query_drop("UNLOCK TABLES").await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        c.id += 1;
        let id = c.id;
        c.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
        let mut seen = c.collect(|e| matches!(e, DbEvent::Applied { id: i, .. } if *i == id), 30).await;
        seen.extend(c.settle(300).await);
        let said = seen.iter().find_map(|e| match e {
            DbEvent::Applied { result, .. } => Some(result.as_ref().expect_err("the table is not to be had")),
            _ => None,
        });
        let why = &said.expect("an answer").why;
        let gone = seen.iter().any(|e| matches!(e, DbEvent::TxClosedBy { how: ServerEnd::RolledBack, .. }));
        if mariadb(&url).await {
            // MariaDB waits for no lock of the table either: there is no deadlock, and the transaction goes on.
            assert!(matches!(why, ApplyError::Db(DbError::LockBusy(_))), "deletes {deletes}: {why:?}");
            assert!(!gone, "deletes {deletes}: {seen:?}");
            assert_eq!(c.rows(&format!("SELECT v FROM {}", held.q())).await[0][0].as_deref(), Some("mine"));
            c.ok("ROLLBACK").await;
        } else {
            assert!(format!("{why:?}").contains("1213"), "deletes {deletes}: {why:?}");
            assert!(gone, "deletes {deletes}: {seen:?}");
        }
        tokio::time::timeout(Duration::from_secs(20), locks).await.expect("the tables are free").unwrap();
        let mut look = side(&url).await;
        for (table, rows) in [(&t, 4_u64), (&held, 1)] {
            let sql = format!("SELECT COUNT(*) FROM {} WHERE v = 'v'", table.q());
            assert_eq!(look.query_first(sql).await.unwrap(), Some(rows), "deletes {deletes}: {}", table.name);
        }
    }
}

/// `n` rows, and a table whose one row keeps row `kept` from being deleted.
async fn kept_row(url: &str, name: &str, n: usize, kept: usize) -> (Table, Table) {
    let t = Table::make(url, name, &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(9))"]).await;
    fill(url, &t, n, "'v'").await;
    let ddl = format!("CREATE TABLE {{t}} (id INT PRIMARY KEY, p INT, FOREIGN KEY (p) REFERENCES {} (id))", t.q());
    let child =
        Table::make(url, &format!("{name}_child"), &[&ddl, &format!("INSERT INTO {{t}} VALUES (1, {kept})")]).await;
    (t, child)
}

/// A cancel at any moment, also while deletes that failed are undone: what is said is that it was cancelled, or the
/// row that it is, never another one. Nothing is kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_while_deletes_are_undone_names_no_other_row() {
    let Some(url) = url("a_cancel_while_deletes_are_undone_names_no_other_row") else { return };
    let (_far, there) = Far::to(&url).await;
    let (t, _child) = kept_row(&url, "undone", 300, 250).await;
    let mut c = Conn::open(&there, SessionRole::Query, false).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&(0..300).collect::<Vec<_>>(), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    let (mut cancelled, mut named) = (0, 0);
    // The deletes fail after some ten round trips of 40 ms.
    for at in (200..1_000).step_by(20) {
        c.id += 1;
        let id = c.id;
        c.session.send(DbCommand::ApplyEdits { id, steps: steps.clone(), tx: ApplyTx::Commit });
        tokio::time::sleep(Duration::from_millis(at)).await;
        c.session.cancel();
        let ev = c.wait(|e| matches!(e, DbEvent::Applied { id: i, .. } if *i == id), 60).await;
        let DbEvent::Applied { result, .. } = ev else { unreachable!() };
        match result.expect_err("row 250 stays") {
            ApplyFailure { why: ApplyError::Db(DbError::Cancelled), .. } => cancelled += 1,
            f => {
                assert_eq!(f.step, Some(300 + 249), "at {at} ms: {f:?}");
                named += 1;
            }
        }
        c.settle(50).await;
    }
    assert!(cancelled > 10, "{cancelled} cancelled, {named} named");
    assert_eq!(c.rows(&format!("SELECT COUNT(*) FROM {}", t.q())).await[0][0].as_deref(), Some("300"));
}

/// A lock that the deletes wait for is waited for once, not twice, the row is named, and the session waits as long as
/// before after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_lock_is_not_waited_for_twice() {
    let Some(url) = url("a_lock_is_not_waited_for_twice") else { return };
    let (t, child) = kept_row(&url, "once", 150, 120).await;
    let mut other = side(&url).await;
    other.query_drop("START TRANSACTION").await.unwrap();
    other.query_drop(format!("DELETE FROM {} WHERE id = 1", child.q())).await.unwrap();
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok("SET SESSION innodb_lock_wait_timeout = 4").await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
    let mut b = EditBatch::new();
    b.delete(&(0..150).collect::<Vec<_>>(), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    let at = Instant::now();
    let failed = c.apply(steps.clone(), ApplyTx::Commit).await.unwrap_err();
    assert_eq!(failed.step, Some(150 + 119), "{failed:?}");
    assert!(at.elapsed() < Duration::from_millis(6_500), "{:?}", at.elapsed());
    let waits = "SELECT @@SESSION.innodb_lock_wait_timeout";
    assert_eq!(c.rows(waits).await[0][0].as_deref(), Some("4"));
    // The other one is done as the single deletes go: all is applied, and the session is as it was.
    c.id += 1;
    let id = c.id;
    c.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
    tokio::time::sleep(Duration::from_millis(4_300)).await;
    other.query_drop("COMMIT").await.unwrap();
    let ev = c.wait(|e| matches!(e, DbEvent::Applied { id: i, .. } if *i == id), 30).await;
    assert!(matches!(ev, DbEvent::Applied { result: Ok(_), .. }), "{ev:?}");
    assert_eq!(c.rows(waits).await[0][0].as_deref(), Some("4"));
}

/// A trigger that was made after the changes were planned is seen: the deletes go one by one. In the user's own
/// transaction too, which may have begun before it was made.
#[tokio::test(flavor = "multi_thread")]
async fn a_trigger_made_after_the_plan_keeps_the_deletes_single() {
    let Some(url) = url("a_trigger_made_after_the_plan_keeps_the_deletes_single") else { return };
    let Ok(admin) = std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL") else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: DATARIG_TEST_MYSQL_ADMIN_URL is unset");
        return;
    };
    let (far, there) = Far::to(&url).await;
    for own in [true, false] {
        let t = Table::make(&url, "later", &["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(9))"]).await;
        fill(&url, &t, 60, "'v'").await;
        let old = Table::make(&url, "snapshot", &["CREATE TABLE {t} (id INT PRIMARY KEY)"]).await;
        let mut c = Conn::open(&there, SessionRole::Query, false).await;
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
        let mut b = EditBatch::new();
        b.delete(&(0..60).collect::<Vec<_>>(), e.orig());
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        assert!(steps[60..].iter().all(|s| !s.alone));
        if !own {
            c.ok("START TRANSACTION").await;
            c.rows(&format!("SELECT COUNT(*) FROM {}", old.q())).await;
        }
        let sql = format!("CREATE TRIGGER shop.{}_t AFTER DELETE ON {} FOR EACH ROW SET @zz = OLD.id", t.name, t.q());
        side(&admin).await.query_drop(sql).await.unwrap();
        let before = far.waited();
        c.apply_within(steps, ApplyTx::Commit, 60).await.expect("applied");
        let waited = far.waited() - before;
        assert!(waited >= 60, "own {own}: {waited} round trips for 60 deletes");
    }
}

/// What an Apply on another session than the one that read the rows comes to.
#[derive(Debug, PartialEq, Eq)]
enum Comes {
    Applied,
    /// This fact is another one.
    Other(&'static str),
    Hidden(edit::Hidden),
    NoTable,
}

impl Comes {
    fn of(result: Result<Vec<AppliedStep>, ApplyFailure>, names: &[&'static str]) -> Comes {
        match result {
            Ok(_) => Comes::Applied,
            Err(ApplyFailure { step: Some(0), why: ApplyError::Moved(why) }) => match why {
                edit::Moved::NoTable => Comes::NoTable,
                edit::Moved::Hidden(h) => Comes::Hidden(h),
                edit::Moved::Other { name, was, now } => {
                    let known = names.iter().find(|n| **n == name);
                    Comes::Other(known.unwrap_or_else(|| panic!("{name}: {was:?}, {now:?}")))
                }
            },
            Err(failed) => panic!("{failed:?}"),
        }
    }
}

/// Changes go out on another session only where it stands as the one did that read the rows. A trigger may use the
/// session's variables: where these can be read they are compared, else a table with one is refused.
#[tokio::test(flavor = "multi_thread")]
async fn another_session_applies_changes_only_where_it_stands_the_same() {
    use Comes::{Applied, Other};
    let Some(url) = url("another_session_applies_changes_only_where_it_stands_the_same") else { return };
    let admin = std::env::var("DATARIG_TEST_MYSQL_ADMIN_URL").ok();
    let trigger = Comes::Hidden(edit::Hidden::Trigger);
    let maria = mariadb(&url).await;
    // Whether the table has a trigger, what the first session and the other one run before, and what it comes to.
    let cases = [
        (false, "", "", Applied),
        (false, "", "SET SESSION time_zone = '+09:00'", Other("time_zone")),
        (false, "", "SET SESSION sql_mode = ''", Other("sql_mode")),
        (false, "", "SET SESSION foreign_key_checks = 0", Other("foreign_key_checks")),
        (false, "", "SET SESSION lock_wait_timeout = 30", Applied),
        // Nothing uses them, but it is not known: refused, where they can be read.
        (false, "SET @zz_who = 'me'", "SET @zz_who = 'me'", Applied),
        (false, "", "ALTER TABLE {t} ADD COLUMN w INT", Other("columns")),
        (false, "", "ALTER TABLE {t} ADD INDEX (v)", Other("keys")),
        (false, "", "DROP TABLE {t}", Comes::NoTable),
        // The time it was made tells it, in whole seconds.
        (
            false,
            "",
            "DO SLEEP(1.1); DROP TABLE {t}; CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(9)); \
             INSERT INTO {t} VALUES (1, 'v'), (2, 'v')",
            Other("table"),
        ),
        (true, "", "", if maria { Applied } else { trigger }),
    ];
    let mut i = 0;
    for (with_trigger, first, before, comes) in cases {
        i += 1;
        let ddl = ["CREATE TABLE {t} (id INT PRIMARY KEY, v VARCHAR(9))", "INSERT INTO {t} VALUES (1, 'v'), (2, 'v')"];
        let t = Table::make(&url, &format!("place{i}"), &ddl).await;
        if with_trigger {
            let Some(admin) = &admin else { continue };
            let sql =
                format!("CREATE TRIGGER shop.{}_g AFTER DELETE ON {} FOR EACH ROW SET @zz_g = @zz_who", t.name, t.q());
            side(admin).await.query_drop(sql).await.unwrap();
        }
        let named = |sql: &str| sql.replace("{t}", &t.q());
        let mut c = Conn::open(&url, SessionRole::Query, false).await;
        if !first.is_empty() {
            c.ok(first).await;
        }
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {} ORDER BY id", t.q())).await;
        let place = c.place(&e).await.expect("a place");
        c.ok("START TRANSACTION").await;
        c.ok(&format!("UPDATE {} SET v = 'w' WHERE id = 2", t.q())).await;
        assert_eq!(c.place(&e).await.as_ref(), Ok(&place));
        c.ok("ROLLBACK").await;

        let mut other = Conn::open(&url, SessionRole::Query, false).await;
        let mut b = EditBatch::new();
        b.delete(&[0], e.orig());
        let steps = e.plan(&mut other, &b, &[]).await.steps;
        for sql in named(before).split("; ").filter(|sql| !sql.is_empty()) {
            other.ok(sql).await;
        }
        let all = [vec![std::sync::Arc::new(place).step(steps[0].origin)], steps].concat();
        let result = other.apply(all, ApplyTx::Commit).await;
        let names = ["time_zone", "sql_mode", "foreign_key_checks", "columns", "keys", "table"];
        // An `ALTER TABLE` gives the table a new time at which it was made, in whole seconds: then that is said first.
        let came = match Comes::of(result, &names) {
            Other("table") if before.starts_with("ALTER") => {
                Other(if before.contains("INDEX") { "keys" } else { "columns" })
            }
            came => came,
        };
        assert_eq!(came, comes, "trigger {with_trigger}, {first}, {before}");
        if comes != Comes::NoTable {
            let left = other.rows(&format!("SELECT COUNT(*) FROM {} WHERE id = 1", t.q())).await;
            assert_eq!(left[0][0].as_deref(), Some(if comes == Applied { "0" } else { "1" }), "{before}");
        }
    }
    // Where the variables can be read, one that differs is named.
    if maria {
        let t =
            Table::make(&url, "place_var", &["CREATE TABLE {t} (id INT PRIMARY KEY)", "INSERT INTO {t} VALUES (1)"])
                .await;
        let mut c = Conn::open(&url, SessionRole::Query, false).await;
        c.ok("SET @zz_who = 'me'").await;
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
        let place = c.place(&e).await.expect("a place");
        let now = Conn::open(&url, SessionRole::Query, false).await.place(&e).await.expect("a place");
        let other = edit::Moved::Other { name: "@zz_who".into(), was: Some("me".into()), now: None };
        assert_eq!(place.moved(&now.facts), Some(other));
        // A default there may read a variable: one of the user's is compared, of the system's not each.
        for (default, hidden) in [("@zz_who", false), ("@@SESSION.tx_isolation", true)] {
            let ddl = [&*format!("CREATE TABLE {{t}} (id INT PRIMARY KEY, v VARCHAR(40) DEFAULT ({default}))")];
            let t = Table::make(&url, "place_default", &ddl).await;
            let mut c = Conn::open(&url, SessionRole::Query, false).await;
            let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM {}", t.q())).await;
            let place = c.place(&e).await.expect("a place");
            let want = hidden.then_some(edit::Moved::Hidden(edit::Hidden::Default));
            assert_eq!(place.moved(&place.facts), want, "{default}");
        }
    }
}
