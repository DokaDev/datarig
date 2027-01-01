//! `DbCommand::ApplyEdits` against a real PostgreSQL (`DATARIG_TEST_PG_URL`, as `integration_pg`),
//! with the statements `edit` writes for a result read by the session: row checks lock without
//! waiting, every count is compared, a failed step leaves nothing behind (outside a block,
//! inside one under the driver's savepoint), and manual commit keeps the transaction open.
//! A range pasted into a result goes through the same pipeline (read, laid over the rows as one
//! step, planned, applied), and a paste of 1,000 keyed updates stays within its count of
//! statements sent. Tables are `public.it_apply_*` of this process, dropped when each test ends.

#[allow(dead_code)]
mod pg_clean;
#[allow(dead_code)]
mod pg_proxy;
#[path = "../../../core/tests/template_live/mod.rs"]
mod template_live;

use datarig_core::driver::{
    AppliedStep, ApplyError, ApplyFailure, ApplyTx, Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent,
    Driver, EditFormat, KeyCatalog, PagingMode, Session, SessionRole, TextStyle, TxRule, TxStep,
};
use datarig_core::edit::{self, Choice, EditBatch, EditTarget, Expect, Facts, Plan, PlanError, Value};
use datarig_core::engine::{EngineId, Fact};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_postgres::PgDriver;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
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

/// Drops a table on a fresh connection when it goes out of scope.
struct Guard(String, String);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Err(e) = pg_clean::run_fresh(&self.0, &self.1) {
            // Never panic here: this may run while a failed assertion unwinds.
            let _ = writeln!(std::io::stderr(), "warning: {}: {e}", self.1);
        }
    }
}

fn table(test: &str) -> String {
    format!("it_apply_{test}_{}", std::process::id())
}

struct Conn {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    id: u64,
}

impl Conn {
    async fn open(url: &str, role: SessionRole, read_only: bool) -> Conn {
        Conn::open_paged(url, role, read_only, 500).await
    }

    /// [`Conn::open`] with pages of `page` rows.
    async fn open_paged(url: &str, role: SessionRole, read_only: bool, page: usize) -> Conn {
        let cfg = ConnectionConfig { name: "it".into(), dsn: Some(url.to_string()), ..ConnectionConfig::test_db() };
        let (tx, rx) = unbounded_channel();
        let opts = ConnectOptions::new(page, role, &format!("it{}", std::process::id())).read_only(read_only);
        let session = PgDriver.connect(&cfg, role, opts, tx);
        let mut c = Conn { session, rx, id: 0 };
        c.wait(|e| matches!(e, DbEvent::Connected), 10).await;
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

    /// Run `sql` (one page, the whole result), its answer.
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

    /// The columns and rows of `sql`.
    async fn read(&mut self, sql: &str) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
        match self.run_with(sql, TxRule::Auto).await {
            DbEvent::Page { columns: Some(c), rows, more: false, .. } => (c, rows),
            other => panic!("{sql}: {other:?}"),
        }
    }

    async fn rows(&mut self, sql: &str) -> Vec<Vec<Cell>> {
        self.read(sql).await.1
    }

    /// Send `plan`'s steps; the events up to its answer, and the answer.
    /// Where the session stands for changes to `t`.
    async fn place(&mut self, t: &EditTarget) -> Result<edit::Place, DbError> {
        self.id += 1;
        let id = self.id;
        let asks = edit::place_of(t, &*edit::format(EditFormat::Postgres));
        self.session.send(DbCommand::LoadPlace { id, asks });
        match self.wait(|e| matches!(e, DbEvent::Placed { id: i, .. } if *i == id), 10).await {
            DbEvent::Placed { result, .. } => result,
            _ => unreachable!(),
        }
    }

    async fn apply(
        &mut self,
        steps: Vec<edit::Step>,
        tx: ApplyTx,
    ) -> (Vec<DbEvent>, Result<Vec<AppliedStep>, ApplyFailure>) {
        self.apply_within(steps, tx, 30).await
    }

    /// [`Conn::apply`], its answer awaited up to `secs` seconds.
    async fn apply_within(
        &mut self,
        steps: Vec<edit::Step>,
        tx: ApplyTx,
        secs: u64,
    ) -> (Vec<DbEvent>, Result<Vec<AppliedStep>, ApplyFailure>) {
        self.id += 1;
        let id = self.id;
        self.session.send(DbCommand::ApplyEdits { id, steps, tx });
        let mut seen = self.collect(|e| matches!(e, DbEvent::Applied { id: i, .. } if *i == id), secs).await;
        match seen.pop() {
            Some(DbEvent::Applied { result, .. }) => (seen, result),
            _ => unreachable!(),
        }
    }

    /// The events that come within `ms` (the state an answer's changes leave).
    async fn settle(&mut self, ms: u64) -> Vec<DbEvent> {
        let mut seen = Vec::new();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(ms), self.rx.recv()).await {
            seen.push(ev);
        }
        seen
    }
}

/// The key catalog and the structure of `public.<name>`, as the metadata session reads them.
async fn meta(url: &str, name: &str) -> (KeyCatalog, datarig_core::driver::structure::TableStructure) {
    let mut m = Conn::open(url, SessionRole::Meta, false).await;
    m.session.send(DbCommand::LoadKeys);
    let keys = match m.wait(|e| matches!(e, DbEvent::Keys(_)), 30).await {
        DbEvent::Keys(k) => k.expect("keys"),
        _ => unreachable!(),
    };
    m.session.send(DbCommand::LoadStructure { schema: "public".into(), table: name.into() });
    let structure = match m.wait(|e| matches!(e, DbEvent::Structure { .. }), 30).await {
        DbEvent::Structure { result, .. } => *result.expect("structure"),
        _ => unreachable!(),
    };
    (keys, structure)
}

/// What a result read by `select` is, as an editable target of format PostgreSQL.
struct Editing {
    target: EditTarget,
    rows: Vec<Vec<Cell>>,
    format: Box<dyn edit::EditSql>,
    /// What the server wrote the rows' dates and intervals in.
    text_in: Option<TextStyle>,
}

impl Editing {
    async fn new(url: &str, c: &mut Conn, name: &str, select: &str) -> Editing {
        let (keys, structure) = meta(url, name).await;
        let (columns, rows) = c.read(select).await;
        let mut style = Vec::new();
        for name in ["DateStyle", "IntervalStyle", "TimeZone"] {
            style.push(c.rows(&format!("SHOW {name}")).await[0][0].clone().expect("a setting"));
        }
        let text_in = <[String; 3]>::try_from(style).ok().map(|[date_style, interval_style, time_zone]| TextStyle {
            date_style,
            interval_style,
            time_zone,
        });
        let format = edit::format(EditFormat::Postgres);
        let source = edit::source(Dialect::Postgres, Some(&keys), &columns, select).expect("an editable result");
        let mut target = source.target(&structure, &*format).expect("an editable target");
        // One or all of identical rows, checked as the app checks it (PostgreSQL's answer needs no
        // facts of the sessions).
        let Fact::Known(rules) = EngineId::Postgres.spec().edit else { panic!("PostgreSQL takes edits") };
        target.choice_on(rules.duplicates_choice(None, None, EditFormat::Postgres), EditFormat::Postgres);
        Editing { target, rows, format, text_in }
    }

    fn orig(&self) -> impl Fn(usize) -> Vec<Cell> + '_ {
        |r| self.rows[r].clone()
    }

    /// The plan of `b`, its rows found by their values counted on `c` first.
    async fn plan(&self, c: &mut Conn, b: &EditBatch, choices: &[(usize, Choice)]) -> Plan {
        self.try_plan(c, b, choices).await.expect("a plan")
    }

    /// [`Editing::plan`], or why there is none.
    async fn try_plan(&self, c: &mut Conn, b: &EditBatch, choices: &[(usize, Choice)]) -> Result<Plan, PlanError> {
        let whole = |_: usize, _: usize| true;
        let mut matches = BTreeMap::new();
        for (row, sql) in edit::count_statements(&self.target, b, &*self.format, &whole).expect("counts") {
            let n: u64 = c.rows(&sql).await[0][0].as_deref().unwrap().parse().unwrap();
            matches.insert(row, n);
        }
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
                text_in: self.text_in.clone().map(edit::WrittenIn::Style),
                invalid_for: b.revision(),
                zone: None,
            },
        )
    }
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn count_failure(step: usize, got: u64) -> ApplyFailure {
    ApplyFailure { step: Some(step), why: ApplyError::Count { got } }
}

/// The rows an update and an insert return are in the form the result shows its rows (a
/// boolean as `true`), or said to be in another (a time stamp, which a run shows).
#[tokio::test(flavor = "multi_thread")]
async fn returned_rows_are_in_the_results_form_or_said_not_to_be() {
    let Some(url) = pg_url("returned_rows_are_in_the_results_form_or_said_not_to_be") else {
        return;
    };
    let name = table("forms");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!(
        "CREATE TABLE public.{name} (id int PRIMARY KEY, b bool NOT NULL DEFAULT true, \
         at timestamptz NOT NULL DEFAULT '2024-01-02 03:04:05+00')"
    ))
    .await;
    c.ok(&format!("INSERT INTO public.{name} (id, b) VALUES (1, false)")).await;
    let select = format!("SELECT id, b, at FROM public.{name} ORDER BY id");
    let (_, read) = c.read(&select).await;
    assert_eq!(read[0][1].as_deref(), Some("false"), "the result's form");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 0)], &text("5"), e.orig());
    b.add(1, None, vec![text("2"), Value::Default, Value::Default]);
    let plan = e.plan(&mut c, &b, &[]).await;
    let (_, result) = c.apply(plan.steps.clone(), ApplyTx::Commit).await;
    let done = result.expect("applied");
    for (s, d) in plan.steps.iter().zip(&done) {
        let Some((cols, rows)) = &d.returned else { continue };
        assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "b", "at"], "{}", s.sql);
        let b = if s.sql.starts_with("UPDATE") { "false" } else { "true" };
        assert_eq!(rows[0][1].as_deref(), Some(b), "{}", s.sql);
        assert_eq!(d.unshown, [2], "{}", s.sql);
    }
    assert_eq!(done.iter().filter(|d| d.returned.is_some()).count(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyed_update_delete_and_insert_commit_together_and_return_the_stored_rows() {
    let Some(url) = pg_url("a_keyed_update_delete_and_insert_commit_together_and_return_the_stored_rows") else {
        return;
    };
    let name = table("keyed");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!(
        "CREATE TABLE public.{name} (id int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, v text, \
         n int NOT NULL DEFAULT 7)"
    ))
    .await;
    c.ok(&format!("INSERT INTO public.{name} (v) VALUES ('a'), ('b'), ('c')")).await;
    let select = format!("SELECT id, v, n FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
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
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    let done = result.expect("applied");
    assert_eq!(done.iter().map(|d| d.count).collect::<Vec<_>>(), [1, 1, 1, 1, 1]);
    // The update and the insert return the rows as stored: the default and the identity.
    let (cols, rows) = done[3].returned.clone().expect("the updated row");
    assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "v", "n"]);
    assert_eq!(rows, [vec![Some("1".into()), Some("it's new".into()), Some("7".into())]]);
    let (_, rows) = done[4].returned.clone().expect("the inserted row");
    assert_eq!(rows, [vec![Some("4".into()), Some("added".into()), Some("7".into())]]);
    assert!(done[0].returned.is_none() && done[2].returned.is_none(), "checks and the delete return nothing");
    // Committed: another session sees it.
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    let rows = side.rows(&select).await;
    let got: Vec<(String, String)> = rows.iter().map(|r| (r[0].clone().unwrap(), r[1].clone().unwrap())).collect();
    assert_eq!(got, [("1".into(), "it's new".into()), ("3".into(), "c".into()), ("4".into(), "added".into())]);
}

/// A session whose `search_path` lists a schema ahead of `pg_catalog`, with an `=` for integers
/// of its own that is always true: an edit of one row still finds that row only.
#[tokio::test(flavor = "multi_thread")]
async fn a_schema_ahead_of_pg_catalog_does_not_pick_the_rows_of_an_edit() {
    let Some(url) = pg_url("a_schema_ahead_of_pg_catalog_does_not_pick_the_rows_of_an_edit") else { return };
    let name = table("shadow");
    let schema = format!("zz_apply_shadow_{}", std::process::id());
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let _s = Guard(url.clone(), format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE SCHEMA {schema}")).await;
    c.ok(&format!("CREATE FUNCTION {schema}.shadow(a int, b int) RETURNS boolean LANGUAGE sql AS 'SELECT true'")).await;
    c.ok(&format!("CREATE OPERATOR {schema}.= (LEFTARG = int, RIGHTARG = int, FUNCTION = {schema}.shadow)")).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'same'), (2, 'same'), (3, 'same')")).await;
    let select = format!("SELECT id, v FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    c.ok(&format!("SET search_path = {schema}, pg_catalog")).await;
    assert_eq!(c.rows("SELECT 1 = 2").await[0][0].as_deref(), Some("true"), "the schema's `=` is in effect");
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("new"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    result.expect("applied");
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    let got: Vec<Option<String>> = side.rows(&select).await.into_iter().map(|r| r[1].clone()).collect();
    assert_eq!(got, [Some("new".to_string()), Some("same".to_string()), Some("same".to_string())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_changed_elsewhere_fails_its_check_and_nothing_is_written() {
    let Some(url) = pg_url("a_row_changed_elsewhere_fails_its_check_and_nothing_is_written") else { return };
    let name = table("changed");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'a'), (2, 'b')")).await;
    let select = format!("SELECT id, v FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    b.set(&[(1, 1)], &text("mine too"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    // Another session changes the second row's value after it was read.
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    side.ok(&format!("UPDATE public.{name} SET v = 'theirs' WHERE id = 2")).await;
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    assert_eq!(result.unwrap_err(), count_failure(1, 0));
    // Nothing of it was kept, the first row's change neither.
    let rows = side.rows(&select).await;
    assert_eq!(rows, [vec![Some("1".into()), Some("a".into())], vec![Some("2".into()), Some("theirs".into())]]);
    // The session is ready for more: no transaction was left open.
    c.ok(&format!("ALTER TABLE public.{name} ADD COLUMN w int")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_another_session_locks_fails_at_once_without_waiting() {
    let Some(url) = pg_url("a_row_another_session_locks_fails_at_once_without_waiting") else { return };
    let name = table("locked");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'a')")).await;
    let select = format!("SELECT id, v FROM public.{name}");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    side.ok("BEGIN").await;
    side.ok(&format!("SELECT * FROM public.{name} WHERE id = 1 FOR UPDATE")).await;
    let started = Instant::now();
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    let failure = result.unwrap_err();
    assert_eq!(failure.step, Some(0));
    assert!(matches!(failure.why, ApplyError::Db(DbError::LockBusy(_))), "{failure:?}");
    side.ok("ROLLBACK").await;
    assert_eq!(side.rows(&select).await, [vec![Some("1".into()), Some("a".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_of_identical_rows_of_a_keyless_partitioned_table_changes_just_one() {
    let Some(url) = pg_url("one_of_identical_rows_of_a_keyless_partitioned_table_changes_just_one") else { return };
    let name = table("parts");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (k int NOT NULL, v text) PARTITION BY LIST (k)")).await;
    c.ok(&format!("CREATE TABLE public.{name}_1 PARTITION OF public.{name} FOR VALUES IN (1)")).await;
    c.ok(&format!("CREATE TABLE public.{name}_2 PARTITION OF public.{name} FOR VALUES IN (2)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'same'), (1, 'same'), (1, 'same'), (2, 'same')")).await;
    let select = format!("SELECT k, v FROM public.{name} ORDER BY k");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("one"), e.orig());
    let plan = e.plan(&mut c, &b, &[(0, Choice::One)]).await;
    assert_eq!(plan.steps[0].expect, Expect::Rows(3), "the check locks all three");
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    assert_eq!(result.expect("applied").iter().map(|d| d.count).collect::<Vec<_>>(), [3, 0, 1]);
    let rows = c.rows(&format!("SELECT k, v, count(*) FROM public.{name} GROUP BY k, v ORDER BY k, v")).await;
    let got: Vec<Vec<Option<&str>>> = rows.iter().map(|r| r.iter().map(|c| c.as_deref()).collect()).collect();
    assert_eq!(
        got,
        [
            vec![Some("1"), Some("one"), Some("1")],
            vec![Some("1"), Some("same"), Some("2")],
            vec![Some("2"), Some("same"), Some("1")]
        ]
    );
    // All of them.
    let (_, rows) = c.read(&select).await;
    let e = Editing { rows, ..e };
    let same = e.rows.iter().position(|r| r[1].as_deref() == Some("same")).unwrap();
    let mut b = EditBatch::new();
    b.set(&[(same, 1)], &text("all"), e.orig());
    let plan = e.plan(&mut c, &b, &[(same, Choice::All)]).await;
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    assert_eq!(result.expect("applied").iter().map(|d| d.count).collect::<Vec<_>>(), [2, 0, 2]);
}

/// One or all of identical rows reads the columns of the table the statements name on the
/// session that applies it, after the check and before the write. A temporary table of the same
/// name, with one column more, does not take a name written with its schema, as every edit's
/// statement is: the read lists the table's own columns, and the rows change there, the
/// temporary table's untouched. Where the table the name reaches has other columns than the
/// structure (another server behind a proxy), the read says so, and nothing is applied.
#[tokio::test(flavor = "multi_thread")]
async fn one_or_all_reads_the_columns_of_the_table_its_schema_names() {
    let Some(url) = pg_url("one_or_all_reads_the_columns_of_the_table_its_schema_names") else { return };
    let name = format!("zz_{}", table("shadow"));
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (k int, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'same'), (1, 'same')")).await;
    c.ok(&format!("CREATE TEMPORARY TABLE {name} (k int, v text, w text)")).await;
    c.ok(&format!("INSERT INTO pg_temp.{name} VALUES (1, 'same', 'p'), (1, 'same', 'q')")).await;
    let select = format!("SELECT k, v FROM public.{name}");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("all"), e.orig());
    let plan = e.plan(&mut c, &b, &[(0, Choice::All)]).await;
    let read = &plan.steps[1];
    assert_eq!(*read.sql, *format!(r#"SELECT * FROM "public"."{name}" WHERE false"#));
    assert_eq!(read.expect, Expect::Columns(vec!["k".into(), "v".into()]));
    let temporary = format!("SELECT k, v, w FROM pg_temp.{name} ORDER BY w");
    let text_rows = |rows: &[&[Option<&str>]]| -> Vec<Vec<Cell>> {
        rows.iter().map(|r| r.iter().map(|c| c.map(str::to_string)).collect()).collect()
    };
    // The table that name reaches has another column there: refused, nothing changed.
    let mut other = plan.steps.clone();
    other[1].expect = Expect::Columns(vec!["k".into(), "v".into(), "w".into()]);
    let (_, result) = c.apply(other, ApplyTx::Commit).await;
    let listed = ApplyError::Columns { got: vec!["k".into(), "v".into()] };
    assert_eq!(result.map(|done| done.len()), Err(ApplyFailure { step: Some(1), why: listed }));
    let permanent = format!("SELECT k, v FROM public.{name} ORDER BY v");
    let same: &[Option<&str>] = &[Some("1"), Some("same")];
    assert_eq!(c.rows(&permanent).await, text_rows(&[same, same]));
    // As planned: applied to the table it names, the temporary one untouched.
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    assert_eq!(result.expect("applied").iter().map(|d| d.count).collect::<Vec<_>>(), [2, 0, 2]);
    let all: &[Option<&str>] = &[Some("1"), Some("all")];
    assert_eq!(c.rows(&permanent).await, text_rows(&[all, all]));
    let held = text_rows(&[&[Some("1"), Some("same"), Some("p")], &[Some("1"), Some("same"), Some("q")]]);
    assert_eq!(c.rows(&temporary).await, held);
}

#[tokio::test(flavor = "multi_thread")]
async fn in_an_open_block_a_failed_apply_goes_back_to_its_savepoint_and_keeps_what_came_before() {
    let Some(url) = pg_url("in_an_open_block_a_failed_apply_goes_back_to_its_savepoint_and_keeps_what_came_before")
    else {
        return;
    };
    let name = table("savepoint");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'a'), (2, 'b')")).await;
    let select = format!("SELECT id, v FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    // An earlier write of the user's opens a transaction for manual commit.
    let manual = TxRule::Manual { steps: vec![TxStep::Open], idle_timeout: None };
    let ev = c.run_with(&format!("INSERT INTO public.{name} VALUES (3, 'earlier')"), manual).await;
    assert!(matches!(ev, DbEvent::Done { .. }), "{ev:?}");
    c.settle(200).await;
    // The second insert collides with the key the earlier write took: the Apply fails.
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    b.add(1, None, vec![text("3"), text("dup")]);
    let plan = e.plan(&mut c, &b, &[]).await;
    let last = plan.steps.len() - 1;
    let (_, result) = c.apply(plan.steps, ApplyTx::Keep { idle_timeout: None }).await;
    let failure = result.unwrap_err();
    assert_eq!(failure.step, Some(last));
    assert!(matches!(&failure.why, ApplyError::Db(DbError::Server(s)) if s.contains("duplicate key")), "{failure:?}");
    let after = c.settle(300).await;
    assert!(!after.iter().any(|e| matches!(e, DbEvent::Block(false) | DbEvent::TxAborted(true))), "{after:?}");
    // The block is open and not aborted, with the earlier write and without the Apply's.
    let rows = c.rows(&select).await;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0][1].as_deref(), Some("a"));
    assert_eq!(rows[2][1].as_deref(), Some("earlier"));
    // A working Apply in the block is not committed: another session does not see it.
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    assert!(result.is_ok(), "{result:?}");
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    assert_eq!(side.rows(&select).await[0][1].as_deref(), Some("a"));
    c.ok("ROLLBACK").await;
    assert_eq!(c.rows(&select).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_commit_opens_a_transaction_the_apply_leaves_open_and_a_rollback_undoes_it() {
    let Some(url) = pg_url("manual_commit_opens_a_transaction_the_apply_leaves_open_and_a_rollback_undoes_it") else {
        return;
    };
    let name = table("keep");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'a')")).await;
    let select = format!("SELECT id, v FROM public.{name}");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("kept open"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let (_, result) = c.apply(plan.steps, ApplyTx::Keep { idle_timeout: Some(Duration::from_secs(600)) }).await;
    assert!(result.is_ok(), "{result:?}");
    let after = c.collect(|e| matches!(e, DbEvent::TxOpen(true)), 5).await;
    assert!(matches!(after[0], DbEvent::ManualBegun { index: 0, .. }), "{after:?}");
    assert!(after.iter().any(|e| matches!(e, DbEvent::Block(true))), "{after:?}");
    // The idle limit is the transaction's.
    let limit = c.rows("SHOW idle_in_transaction_session_timeout").await;
    assert_eq!(limit[0][0].as_deref(), Some("10min"));
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    assert_eq!(side.rows(&select).await[0][1].as_deref(), Some("a"), "not committed");
    c.id += 1;
    let id = c.id;
    c.session.send(DbCommand::EndTx { id, commit: false });
    c.wait(|e| matches!(e, DbEvent::TxEnded { id: i, .. } if *i == id), 10).await;
    assert_eq!(c.rows(&select).await[0][1].as_deref(), Some("a"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_aborted_block_and_a_read_only_session_refuse_an_apply_unsent() {
    let Some(url) = pg_url("an_aborted_block_and_a_read_only_session_refuse_an_apply_unsent") else { return };
    let name = table("refused");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'a')")).await;
    let select = format!("SELECT id, v FROM public.{name}");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    c.ok("BEGIN").await;
    let ev = c.run_with("SELECT 1/0", TxRule::Auto).await;
    assert!(matches!(ev, DbEvent::Failed { .. }), "{ev:?}");
    let (_, result) = c.apply(plan.steps.clone(), ApplyTx::Commit).await;
    assert_eq!(result.unwrap_err(), ApplyFailure { step: None, why: ApplyError::Db(DbError::NotSupported) });
    c.ok("ROLLBACK").await;
    let mut ro = Conn::open(&url, SessionRole::Query, true).await;
    let (_, result) = ro.apply(plan.steps, ApplyTx::Commit).await;
    assert_eq!(result.unwrap_err(), ApplyFailure { step: None, why: ApplyError::Db(DbError::ReadWriteRefused) });
    assert_eq!(c.rows(&select).await[0][1].as_deref(), Some("a"));
}

/// A 3×3 block pasted from the second column of the first row: two rows overwritten, one new row
/// (its key left to the identity), read, laid over the rows as one step, planned and applied.
#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_block_overwrites_two_rows_and_adds_one() {
    let Some(url) = pg_url("a_pasted_block_overwrites_two_rows_and_adds_one") else {
        return;
    };
    let name = table("paste");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!(
        "CREATE TABLE public.{name} (id int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, v text, \
         n int NOT NULL DEFAULT 7, w text)"
    ))
    .await;
    c.ok(&format!("INSERT INTO public.{name} (v, n, w) VALUES ('a', 1, 'x'), ('b', 2, NULL)")).await;
    let select = format!("SELECT id, v, n, w FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let pasted = edit::paste::parse("a1\t10\tx1\r\nb1\t20\t\\N\r\nc1\t30\tz1\r\n", &Default::default()).expect("TSV");
    assert_eq!(pasted.format, edit::paste::Format::Tsv);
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
    // Row 2's `w` was NULL already.
    assert_eq!((done.changed, done.added.len()), (5, 1));
    let plan = e.plan(&mut c, &b, &[]).await;
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    result.expect("applied");
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    let rows = side.rows(&select).await;
    let s = |v: &str| Some(v.to_string());
    assert_eq!(
        rows,
        [
            vec![s("1"), s("a1"), s("10"), s("x1")],
            vec![s("2"), s("b1"), s("20"), None],
            vec![s("3"), s("c1"), s("30"), s("z1")]
        ]
    );
    // Undone, the paste is gone as one step.
    assert!(b.undo());
    assert!(b.is_empty());
}

/// Cells as the grid's `y` keeps them (the text as read, NULL as NULL: no text read again) pasted
/// below themselves: a tab, a line break, the NULL token as text and an empty text come back as
/// they were, NULL as NULL.
#[tokio::test(flavor = "multi_thread")]
async fn cells_copied_in_the_grid_paste_back_exactly() {
    let Some(url) = pg_url("cells_copied_in_the_grid_paste_back_exactly") else {
        return;
    };
    let name = table("gridcopy");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, v text, w text)"))
        .await;
    c.ok(&format!("INSERT INTO public.{name} (v, w) VALUES (E'a\\tb\\nc', NULL), ('\\N', ''), ('x', 'y')")).await;
    let select = format!("SELECT id, v, w FROM public.{name} ORDER BY id");
    let read = c.rows(&select).await;
    let e = Editing::new(&url, &mut c, &name, &select).await;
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
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    result.expect("applied");
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    let rows = side.rows(&select).await;
    let s = |v: &str| Some(v.to_string());
    assert_eq!(rows[0], [s("1"), s("a\tb\nc"), None]);
    assert_eq!(rows[2], [s("3"), s("a\tb\nc"), None]);
    assert_eq!(rows[3], [s("4"), s("\\N"), s("")]);
}

/// How long the Apply of 2,000 statements, sent one by one, may take: a slow runner needs
/// far more than the other tests' wait.
const PASTE_1K_SECS: u64 = 180;

/// 1,000 keyed updates from one paste: a check and a write each, between `BEGIN` and `COMMIT`, and one look for
/// triggers, so at most 3 + 2 × 1,000 statements go to the server (counted at the wire, as `Parse` and simple `Query`
/// messages).
#[tokio::test(flavor = "multi_thread")]
async fn a_paste_of_a_thousand_keyed_updates_stays_within_its_statements() {
    let Some(url) = pg_url("a_paste_of_a_thousand_keyed_updates_stays_within_its_statements") else {
        return;
    };
    let name = table("paste_1k");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut c = Conn::open_paged(&proxy.url(&url), SessionRole::Query, false, 2_000).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} SELECT g, 'old' FROM generate_series(1, 1000) g")).await;
    let select = format!("SELECT id, v FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    assert_eq!(e.rows.len(), 1_000);
    let text: String = (1..=1_000).map(|i| format!("new {i}\n")).collect();
    let pasted = edit::paste::parse(&text, &Default::default()).expect("one column");
    let mut ops = edit::PasteOps { width: 2, ..Default::default() };
    ops.set = pasted.rows.iter().enumerate().map(|(r, row)| ((r, 1), row[0].clone())).collect();
    let mut b = EditBatch::new();
    assert_eq!(b.paste(ops, e.orig()).expect("pasted").changed, 1_000);
    let plan = e.plan(&mut c, &b, &[]).await;
    assert_eq!(plan.steps.len(), 2_000, "a check and a write per row");
    let before = proxy.sent().len();
    let (_, result) = c.apply_within(plan.steps, ApplyTx::Commit, PASTE_1K_SECS).await;
    assert_eq!(result.expect("applied").len(), 2_000);
    let sent = proxy.sent().len() - before;
    assert!(sent <= 3 + 2 * 1_000, "{sent} statements sent");
    let rows = c.rows(&format!("SELECT count(*) FROM public.{name} WHERE v LIKE 'new %'")).await;
    assert_eq!(rows[0][0].as_deref(), Some("1000"));
}

/// An Apply's own `COMMIT` stopped by a cancel (PostgreSQL can deliver one cancel's signal twice):
/// the server keeps the block open and aborted, nothing was committed. The Apply's own block is
/// rolled back, it fails as cancelled (nothing applied), and the session is left with no block:
/// the next statement runs.
#[tokio::test(flavor = "multi_thread")]
async fn an_apply_whose_commit_a_cancel_stops_applies_nothing_and_leaves_no_block() {
    let Some(url) = pg_url("an_apply_whose_commit_a_cancel_stops_applies_nothing_and_leaves_no_block") else {
        return;
    };
    let name = table("stopped");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let proxy = pg_proxy::Proxy::start(&pg_proxy::upstream(&url)).await;
    let mut c = Conn::open(&proxy.url(&url), SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1, 'old')")).await;
    let select = format!("SELECT id, v FROM public.{name} ORDER BY id");
    let e = Editing::new(&url, &mut c, &name, &select).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("new"), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    let stopped = "DO $$BEGIN RAISE EXCEPTION 'canceling statement due to user request' \
                   USING ERRCODE = 'query_canceled'; END$$";
    proxy.fault("COMMIT", pg_proxy::Fault::Instead(stopped.into()));
    let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
    let failure = result.expect_err("not applied");
    assert_eq!(failure.why, ApplyError::Db(DbError::Cancelled), "Apply cancelled; nothing was applied");
    // No block left behind: the next statement runs, and the row is as it was.
    let rows = c.rows(&select).await;
    assert_eq!(rows, [[Some("1".to_string()), Some("old".to_string())]]);
}

/// The explorer's statements to fill in: a place left in one, alone or beside a value, is refused by
/// the server and changes no row, on a table with a primary key and on one without.
#[tokio::test(flavor = "multi_thread")]
async fn templates_change_no_row_until_they_are_filled_in() {
    let Some(url) = pg_url("templates_change_no_row_until_they_are_filled_in") else { return };
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    for (tag, key) in [("tpl_keyed", " PRIMARY KEY"), ("tpl_loose", "")] {
        let name = table(tag);
        let _drop = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
        c.ok(&format!("CREATE TABLE public.{name} (id int{key}, name text, n numeric(10, 2))")).await;
        let (_, structure) = meta(&url, &name).await;
        let run = async |sql: String| match c.run_with(&sql, TxRule::Auto).await {
            DbEvent::Failed { error, .. } => Err(error),
            DbEvent::Page { rows, .. } => Ok(rows),
            _ => Ok(Vec::new()),
        };
        template_live::change_no_row_until_filled_in(Dialect::Postgres, "public", &name, &structure, run).await;
    }
}

/// A date and time is written with its offset, and read the same under every setting: a row found by one is that row
/// after the session's time zone and date style were changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_with_a_moment_is_found_again_under_other_settings() {
    let Some(url) = pg_url("a_row_with_a_moment_is_found_again_under_other_settings") else { return };
    let t = table("moment");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    for key in ["PRIMARY KEY (z, s, d)", "CHECK (true)"] {
        for delete in [true, false] {
            for (read, now) in [("SQL, MDY", "SQL, DMY"), ("ISO, MDY", "German, DMY"), ("Postgres, DMY", "ISO, YMD")] {
                c.ok(&format!("DROP TABLE IF EXISTS public.{t}")).await;
                c.ok(&format!("CREATE TABLE public.{t} (z timestamptz, s timestamp, d date, t time, v int, {key})"))
                    .await;
                c.ok("SET TimeZone = 'UTC'").await;
                // The second is what the first looks like nine hours on, the third with day and month exchanged.
                c.ok(&format!(
                    "INSERT INTO public.{t} VALUES \
                     ('2026-01-02 10:00+00', '2026-01-02 10:00', '2026-01-02', '10:00', 1), \
                     ('2026-01-02 01:00+00', '2026-01-02 10:00', '2026-01-02', '10:00', 1), \
                     ('2026-02-01 10:00+00', '2026-02-01 10:00', '2026-02-01', '10:00', 1)"
                ))
                .await;
                c.ok(&format!("SET DateStyle = '{read}'")).await;
                let first = format!("SELECT * FROM public.{t} ORDER BY (z <> '2026-01-02T10:00:00+00'), z");
                let e = Editing::new(&url, &mut c, &t, &first).await;
                let mut b = EditBatch::new();
                match delete {
                    true => b.delete(&[0], e.orig()),
                    false => b.set(&[(0, 4)], &text("2"), e.orig()),
                };
                c.ok("SET TimeZone = 'Asia/Seoul'").await;
                c.ok(&format!("SET DateStyle = '{now}'")).await;
                let plan = e.plan(&mut c, &b, &[]).await;
                c.apply(plan.steps, ApplyTx::Commit).await.1.expect("the row that was read");
                let left = format!("SELECT count(*) FROM public.{t} WHERE v = 1 AND z <> '2026-01-02T10:00:00+00'");
                assert_eq!(c.rows(&left).await, [[Some("2".to_string())]], "{key} {delete} {read} {now}");
                let gone = format!("SELECT count(*) FROM public.{t} WHERE v = 1");
                assert_eq!(c.rows(&gone).await, [[Some("2".to_string())]], "{key} {delete} {read} {now}");
            }
        }
    }
}

/// For each type a column can have: a value, another one, and one that the type's `=` or a glance takes for the
/// first (or none).
const SAMPLES: &[(&str, &str, &str, Option<&str>)] = &[
    ("aclitem", "'pg_monitor=r/pg_monitor'", "'pg_monitor=w/pg_monitor'", None),
    ("bit(3)", "'101'", "'111'", None),
    ("bool", "true", "false", None),
    ("box", "'(1,1),(0,0)'", "'(2,2),(0,0)'", None),
    ("bpchar", "'ab'", "'ac'", Some("'ab '")),
    ("char(5)", "'ab'", "'ac'", None),
    ("bytea", r"'\x0102'", r"'\x0103'", None),
    ("\"char\"", "'a'", "'b'", None),
    ("cid", "'1'", "'2'", None),
    ("cidr", "'10.0.0.0/8'", "'11.0.0.0/8'", None),
    ("circle", "'<(0,0),1>'", "'<(0,0),2>'", Some("'<(1,0),1>'")),
    ("date", "'2026-01-02'", "'2026-01-03'", None),
    ("float4", "'0.1'", "'0.2'", Some("'0.10000001'")),
    ("float8", "0.1::float8 + 0.2", "9", Some("0.3")),
    ("float8", "'0'", "9", Some("'-0'")),
    ("inet", "'10.0.0.1'", "'10.0.0.2'", Some("'10.0.0.1/24'")),
    ("int2", "7", "8", None),
    ("int4", "7", "8", None),
    ("int8", "7", "8", None),
    ("interval", "'1 day'", "'2 days'", Some("'24 hours'")),
    ("json", r#"'{"a":1}'"#, r#"'{"a":2}'"#, Some(r#"'{"a": 1}'"#)),
    ("jsonb", r#"'{"a":1}'"#, r#"'{"a":2}'"#, Some(r#"'{"a":1.0}'"#)),
    ("jsonpath", "'$.a'", "'$.b'", None),
    ("line", "'{1,2,3}'", "'{1,2,4}'", None),
    ("lseg", "'[(0,0),(1,1)]'", "'[(0,0),(1,2)]'", None),
    ("macaddr", "'08:00:2b:01:02:03'", "'08:00:2b:01:02:04'", None),
    ("macaddr8", "'08:00:2b:01:02:03:04:05'", "'08:00:2b:01:02:03:04:06'", None),
    ("money", "1.5", "2", None),
    ("name", "'a'", "'b'", None),
    ("numeric", "1.5", "2", Some("1.50")),
    ("numeric(6,2)", "1.5", "2", None),
    ("oid", "7", "8", None),
    ("path", "'((0,0),(1,1))'", "'((0,0),(1,2))'", Some("'[(0,0),(1,1)]'")),
    ("pg_lsn", "'0/10'", "'0/11'", None),
    ("pg_snapshot", "'10:20:10,14'", "'10:20:10,15'", None),
    ("point", "'(1,2)'", "'(1,3)'", Some("'(1.0000001,2)'")),
    ("polygon", "'((0,0),(1,1),(2,0))'", "'((0,0),(1,1),(3,0))'", None),
    ("refcursor", "'a'", "'b'", None),
    ("regclass", "'pg_catalog.pg_class'", "'pg_catalog.pg_type'", None),
    ("regcollation", "'pg_catalog.\"C\"'", "'pg_catalog.\"POSIX\"'", None),
    ("regconfig", "'pg_catalog.simple'", "'pg_catalog.english'", None),
    ("regdictionary", "'pg_catalog.simple'", "'pg_catalog.english_stem'", None),
    ("regnamespace", "'pg_catalog'", "'public'", None),
    ("regoper", "'pg_catalog.||/'", "'pg_catalog.|/'", None),
    ("regoperator", "'pg_catalog.+(int4,int4)'", "'pg_catalog.-(int4,int4)'", None),
    ("regproc", "'pg_catalog.now'", "'pg_catalog.version'", None),
    ("regprocedure", "'pg_catalog.now()'", "'pg_catalog.version()'", None),
    ("regrole", "'pg_monitor'", "'pg_read_all_data'", None),
    ("regtype", "'int4'", "'int8'", None),
    ("text", "'abc'", "'abd'", Some("'abc '")),
    ("tid", "'(0,1)'", "'(0,2)'", None),
    ("time", "'10:00'", "'11:00'", None),
    ("timestamp", "'2026-01-02 10:00'", "'2026-01-03 10:00'", None),
    ("timestamptz", "'2026-01-02 10:00+01'", "'2026-01-03 10:00+01'", None),
    ("timetz", "'10:00+01'", "'11:00+01'", Some("'09:00+00'")),
    ("tsquery", "'a & b'", "'a & c'", None),
    ("tsvector", "'a b'", "'a c'", None),
    ("txid_snapshot", "'10:20:10,14'", "'10:20:10,15'", None),
    ("uuid", "'6ccd780c-baba-1026-9564-5b8c656024db'", "'6ccd780c-baba-1026-9564-5b8c656024dc'", None),
    ("varbit", "'101'", "'111'", Some("'1010'")),
    ("varchar(20)", "''", "'x'", None),
    ("xid", "'1'", "'2'", None),
    ("xid8", "'1'", "'2'", None),
    ("xml", "'<a/>'", "'<b/>'", Some("'<a></a>'")),
    ("datemultirange", "'{[2026-01-01,2026-01-03)}'", "'{[2026-01-01,2026-01-04)}'", None),
    ("int4multirange", "'{[1,3)}'", "'{[1,4)}'", None),
    ("int8multirange", "'{[1,3)}'", "'{[1,4)}'", None),
    ("nummultirange", "'{[1,3)}'", "'{[1,4)}'", Some("'{[1.0,3)}'")),
    ("tsmultirange", "'{[2026-01-01 00:00,)}'", "'{[2026-01-02 00:00,)}'", None),
    ("tstzmultirange", "'{[2026-01-01 00:00+00,)}'", "'{[2026-01-02 00:00+00,)}'", None),
    ("daterange", "'[2026-01-01,2026-01-03)'", "'[2026-01-01,2026-01-04)'", None),
    ("int4range", "'[1,5)'", "'[1,6)'", None),
    ("int8range", "'[1,5)'", "'[1,6)'", None),
    ("numrange", "'[1,5)'", "'[1,6)'", Some("'[1.0,5)'")),
    ("tsrange", "'[2026-01-01 00:00,)'", "'[2026-01-02 00:00,)'", None),
    ("tstzrange", "'[2026-01-01 00:00+00,)'", "'[2026-01-02 00:00+00,)'", None),
    // Not in the list of the server's types: arrays, and types of the user's.
    ("int4[]", "'{1,2}'", "'{1,3}'", Some("'[0:1]={1,2}'")),
    ("text[]", "'{a,NULL}'", "'{a,b}'", Some("'{a,\"NULL\"}'")),
    ("timestamptz[]", "'{2026-01-02 10:00+01}'", "'{2026-01-03 10:00+01}'", None),
    ("float8[]", "'{0.1}'", "'{0.2}'", None),
    ("{t}_int", "7", "8", None),
    ("{t}_text", "'a'", "'b'", None),
    ("{t}_enum", "'a'", "'b'", None),
    ("{t}_comp", "'(1,a)'", "'(1,b)'", None),
    ("{t}_comp", "'(,)'", "'(1,)'", None),
];

/// Types that no statement gives a value of, so no result shows one that could be edited.
const NO_INPUT: &[&str] = &[
    "gtsvector",
    "pg_brin_bloom_summary",
    "pg_brin_minmax_multi_summary",
    "pg_dependencies",
    "pg_mcv_list",
    "pg_ndistinct",
    "pg_node_tree",
];

/// Whatever the type of a column: a value that nobody changed is overwritten and its row deleted, and one that
/// was changed since it was read is not, also when it became NULL or was it. Each type the server knows is
/// tried: one that a new version brings fails the test until it has a sample.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_of_any_type_changed_since_it_was_read_is_never_overwritten() {
    let Some(url) = pg_url("a_value_of_any_type_changed_since_it_was_read_is_never_overwritten") else { return };
    let t = table("any");
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    // Dropped in this order.
    let _made: Vec<Guard> = ["TABLE", "TYPE", "TYPE", "DOMAIN", "DOMAIN"]
        .iter()
        .zip(["", "_comp", "_enum", "_int", "_text"])
        .map(|(kind, end)| Guard(url.clone(), format!("DROP {kind} IF EXISTS public.{t}{end}")))
        .collect();
    side.ok(&format!("CREATE DOMAIN public.{t}_int AS int")).await;
    side.ok(&format!("CREATE DOMAIN public.{t}_text AS text")).await;
    side.ok(&format!("CREATE TYPE public.{t}_enum AS ENUM ('a', 'b')")).await;
    side.ok(&format!("CREATE TYPE public.{t}_comp AS (a int, b text)")).await;
    let known = side
        .rows(
            "SELECT typname::text FROM pg_type WHERE typnamespace = 'pg_catalog'::regnamespace \
             AND typtype IN ('b', 'd', 'e', 'm', 'r') AND typcategory <> 'A' AND typrelid = 0",
        )
        .await;
    for ty in known.into_iter().filter_map(|mut r| r.remove(0)) {
        let sampled = |s: &str| s.trim_matches('"').split('(').next() == Some(ty.as_str());
        let has = SAMPLES.iter().any(|(s, ..)| sampled(s)) || NO_INPUT.contains(&ty.as_str());
        assert!(has || ["bit", "bpchar"].contains(&ty.as_str()), "{ty} has no sample");
    }
    let mut wrong = Vec::new();
    for (ty, value, other, alike) in SAMPLES {
        let ty = &ty.replace("{t}", &format!("public.{t}"));
        side.ok(&format!("DROP TABLE IF EXISTS public.{t}")).await;
        side.ok(&format!("CREATE TABLE public.{t} (id int PRIMARY KEY, v {ty})")).await;
        // What becomes of the value in between, for an update and for a delete.
        let alike = alike.unwrap_or(other);
        let cases = [
            ("same", *value, None),
            ("other", *value, Some(*other)),
            ("alike", *value, Some(alike)),
            ("gone", *value, Some("NULL")),
            ("come", "NULL", Some(*value)),
            ("still NULL", "NULL", None),
        ];
        for (i, (_, from, _)) in cases.iter().enumerate() {
            for id in [i, i + 10] {
                side.ok(&format!("INSERT INTO public.{t} SELECT {id}, CAST({from} AS {ty})")).await;
            }
        }
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t} ORDER BY id")).await;
        for (i, (_, _, to)) in cases.iter().enumerate() {
            if let Some(to) = to {
                side.ok(&format!("UPDATE public.{t} SET v = CAST({to} AS {ty}) WHERE id IN ({i}, {})", i + 10)).await;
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
                let step = plan.steps[0].sql.clone();
                let (_, result) = c.apply(plan.steps, ApplyTx::Commit).await;
                let want = if to.is_some() { Err(count_failure(0, 0)) } else { Ok(()) };
                let got = result.map(drop);
                if got != want {
                    wrong.push(format!("{ty} {what} delete={delete}: {got:?} by {step}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A setting changed since the read may write a value that nobody changed in another way. Those that the server
/// reports are set back for the check, and as the user has them after it; for another one datarig says that it
/// cannot tell, and that the row was changed only when a value differs that no setting touches.
#[tokio::test(flavor = "multi_thread")]
async fn a_setting_changed_since_the_read_makes_no_value_look_changed() {
    let Some(url) = pg_url("a_setting_changed_since_the_read_makes_no_value_look_changed") else { return };
    let t = table("settings");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!(
        "CREATE TABLE public.{t} (id int PRIMARY KEY, r tstzrange, b box, f float8, i interval, a timestamptz[])"
    ))
    .await;
    c.ok(&format!(
        "INSERT INTO public.{t} SELECT g, '[2026-01-02 03:04+00,)', '(0.1234567890123456,1),(0,0)', 0.1::float8 + 0.2, \
         '1 day 02:00', '{{2026-01-02 03:04+00}}' FROM generate_series(1, 6) g"
    ))
    .await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t} ORDER BY id")).await;
    let delete = |row: usize| {
        let mut b = EditBatch::new();
        b.delete(&[row], e.orig());
        b
    };
    for set in ["SET DateStyle = 'German, DMY'", "SET IntervalStyle = 'iso_8601'", "SET TimeZone = 'Asia/Seoul'"] {
        c.ok(set).await;
    }
    let plan = e.plan(&mut c, &delete(0), &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.1.expect("nobody changed it");
    // Inside the user's transaction too, whose settings stay as they are, also after it.
    c.ok("BEGIN").await;
    let plan = e.plan(&mut c, &delete(1), &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.1.expect("nobody changed it");
    assert_eq!(c.rows("SHOW TimeZone").await, [[Some("Asia/Seoul".to_string())]]);
    c.ok("COMMIT").await;
    for (name, is) in [("TimeZone", "Asia/Seoul"), ("IntervalStyle", "iso_8601"), ("DateStyle", "German, DMY")] {
        assert_eq!(c.rows(&format!("SHOW {name}")).await, [[Some(is.to_string())]]);
    }
    // One that the server does not report: numbers are read again with all digits, so one that was read with fewer
    // looks other.
    c.ok("SET extra_float_digits = 0").await;
    let few = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t} ORDER BY id")).await;
    let mut b = EditBatch::new();
    b.delete(&[0], few.orig());
    let plan = few.plan(&mut c, &b, &[]).await;
    let settings = vec!["extra_float_digits".to_string()];
    let failed = c.apply(plan.steps, ApplyTx::Commit).await.1.unwrap_err();
    assert_eq!(failed, ApplyFailure { step: Some(0), why: ApplyError::Settings { settings } });
    c.ok(&format!("UPDATE public.{t} SET f = 1 WHERE id = 4")).await;
    let plan = e.plan(&mut c, &delete(3), &[]).await;
    assert_eq!(c.apply(plan.steps, ApplyTx::Commit).await.1.unwrap_err(), count_failure(0, 0));
    // Read with all of them it is the same, and a change of the last one is seen.
    c.ok(&format!("UPDATE public.{t} SET b = '(0.1234567890123457,1),(0,0)' WHERE id = 6")).await;
    let plan = e.plan(&mut c, &delete(5), &[]).await;
    assert!(c.apply(plan.steps, ApplyTx::Commit).await.1.is_err());
    let plan = e.plan(&mut c, &delete(4), &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.1.expect("nobody changed it");
    assert_eq!(c.rows("SHOW extra_float_digits").await, [[Some("0".to_string())]]);
    assert_eq!(
        c.rows(&format!("SELECT string_agg(id::text, ',' ORDER BY id) FROM public.{t}")).await,
        [[Some("3,4,6".to_string())]]
    );
}

/// A row that no key finds may be gone, and another one there with the same values in what compares exactly: an
/// edit of any column does not go to that one, nor a delete. The key of a table others inherit from finds no row.
#[tokio::test(flavor = "multi_thread")]
async fn another_row_is_never_changed_in_place_of_the_one_read() {
    let Some(url) = pg_url("another_row_is_never_changed_in_place_of_the_one_read") else { return };
    let t = table("other");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t} CASCADE"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    let plain = format!("CREATE TABLE public.{t} (a int, b int, j json, f float8)");
    let parts = format!("{plain} PARTITION BY LIST (a); CREATE TABLE public.{t}_1 PARTITION OF public.{t} DEFAULT");
    let parent = format!(
        "CREATE TABLE public.{t} (a int PRIMARY KEY, b int, j json, f float8); \
         CREATE TABLE public.{t}_1 (more text) INHERITS (public.{t})"
    );
    for (kind, made, into) in [("plain", &plain, ""), ("partitioned", &parts, ""), ("inherited", &parent, "_1")] {
        for set in [Some(1), Some(2), None] {
            for gone in [false, true] {
                side.ok(&format!("DROP TABLE IF EXISTS public.{t} CASCADE")).await;
                for one in made.split("; ") {
                    side.ok(one).await;
                }
                side.ok(&format!("INSERT INTO public.{t} VALUES (1, 1, '[1]', 0.1)")).await;
                let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t}")).await;
                assert!(matches!(e.target.identity, edit::Identity::Values { .. }), "{kind}");
                let mut b = EditBatch::new();
                match set {
                    Some(column) => b.set(&[(0, column)], &text("7"), e.orig()),
                    None => b.delete(&[0], e.orig()),
                };
                let plan = e.plan(&mut c, &b, &[]).await;
                if gone {
                    side.ok(&format!("DELETE FROM public.{t}")).await;
                    side.ok(&format!("INSERT INTO public.{t}{into} VALUES (1, 1, '[2]', 0.1)")).await;
                }
                let got = c.apply(plan.steps, ApplyTx::Commit).await.1.map(drop);
                let want = if gone { Err(count_failure(0, 0)) } else { Ok(()) };
                assert_eq!(got, want, "{kind}, set: {set:?}, gone: {gone}");
            }
        }
    }
}

/// Two rows that no key finds and that are the same: each of them is changed, but when one is gone the two changes do
/// not go to the one that is left.
#[tokio::test(flavor = "multi_thread")]
async fn two_changes_never_go_to_one_row() {
    let Some(url) = pg_url("two_changes_never_go_to_one_row") else { return };
    let t = table("twins");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{t} (a int, j json, f float8)")).await;
    c.ok(&format!("INSERT INTO public.{t} VALUES (1, '[1]', 0.5), (1, '[1]', 0.5)")).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t}")).await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &Value::Null, e.orig());
    b.set(&[(1, 2)], &Value::Null, e.orig());
    // Gone before the rows are counted.
    c.ok(&format!("DELETE FROM public.{t} WHERE ctid = '(0,2)'")).await;
    assert_eq!(e.try_plan(&mut c, &b, &[]).await.map(drop), Err(PlanError::Gone { row: 1 }));
    // One of them alone is changed.
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &Value::Null, e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.1.expect("nobody changed it");
}

/// Rows that no key finds, many of them the same, and random changes of them, each of just one: as many rows are
/// changed as were asked for, each by the changes made to it, or none is. A text is short, long, or too long for a
/// statement, and may differ in its last character alone.
#[tokio::test(flavor = "multi_thread")]
async fn each_change_of_one_of_equal_rows_goes_to_a_row_of_its_own() {
    let Some(url) = pg_url("each_change_of_one_of_equal_rows_goes_to_a_row_of_its_own") else { return };
    let t = table("each");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    let mut seed: u64 = 1326;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n
    };
    let (mut applied, mut refused) = (0, 0);
    for round in 0..60 {
        let length = [5, 150_000, 300_000][round % 3];
        c.ok(&format!("DROP TABLE IF EXISTS public.{t}")).await;
        c.ok(&format!("CREATE TABLE public.{t} (a int, u text, w text)")).await;
        for _ in 0..2 + random(4) {
            let (a, end) = (random(2), random(3).min(1));
            c.ok(&format!("INSERT INTO public.{t} VALUES ({a}, repeat('m', {length}) || '{end}', 'w')")).await;
        }
        let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t}")).await;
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
                c.apply(plan.steps, ApplyTx::Commit).await.1.unwrap_or_else(|f| panic!("round {round}: {f:?}"));
                applied += 1;
            }
            Err(PlanError::Ambiguous { .. }) if length == 300_000 => {
                want = e.rows.clone();
                refused += 1;
            }
            Err(e) => panic!("round {round}: {e:?}"),
        }
        let mut left = c.rows(&format!("SELECT * FROM public.{t}")).await;
        want.retain(|r| !r.is_empty());
        want.sort();
        left.sort();
        assert!(left == want, "round {round}, {length}: {:?}", b.counts());
    }
    assert!(applied > 40 && refused > 5, "{applied} applied, {refused} refused");
}

/// A text too long for a statement is read again: it is edited and its row deleted, with a key and without one,
/// and a change of one character is seen.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_too_long_for_a_statement_is_read_again() {
    let Some(url) = pg_url("a_text_too_long_for_a_statement_is_read_again") else { return };
    let t = table("long");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    for (key, length) in [("PRIMARY KEY", 300_000), ("", 300_000), ("PRIMARY KEY", 5_000_000)] {
        for case in 0..4 {
            let (delete, change) = (case & 1 != 0, case & 2 != 0);
            c.ok(&format!("DROP TABLE IF EXISTS public.{t}")).await;
            c.ok(&format!("CREATE TABLE public.{t} (id int {key}, v text, w varchar)")).await;
            c.ok(&format!("INSERT INTO public.{t} SELECT 1, repeat('x', {length}), repeat('\u{AC00}', 100000)")).await;
            let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t}")).await;
            assert_eq!(e.rows[0][1].as_ref().map(|v| v.len()), Some(length), "read whole");
            let mut b = EditBatch::new();
            match delete {
                true => b.delete(&[0], e.orig()),
                false => b.set(&[(0, 1)], &text("mine"), e.orig()),
            };
            let plan = e.plan(&mut c, &b, &[]).await;
            assert!(plan.unchecked.is_empty(), "{:?}", plan.unchecked);
            if change {
                c.ok(&format!("UPDATE public.{t} SET v = overlay(v placing 'y' from {})", length / 2)).await;
            }
            let got = c.apply(plan.steps, ApplyTx::Commit).await.1.map(drop);
            let want = if change { Err(count_failure(0, 0)) } else { Ok(()) };
            assert_eq!(got, want, "{key} {length}, delete: {delete}, change: {change}");
        }
    }
}

/// The settings of the read hold for the check alone: a trigger of the Apply writes under those of the user.
#[tokio::test(flavor = "multi_thread")]
async fn a_trigger_writes_under_the_settings_of_the_user() {
    let Some(url) = pg_url("a_trigger_writes_under_the_settings_of_the_user") else { return };
    let t = table("under");
    let _g = [("TABLE", ""), ("FUNCTION", "_f()")]
        .map(|(kind, end)| Guard(url.clone(), format!("DROP {kind} IF EXISTS public.{t}{end}")));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok("SET TimeZone = 'UTC'").await;
    c.ok(&format!("CREATE TABLE public.{t} (id int PRIMARY KEY, r tstzrange, said text)")).await;
    c.ok(&format!("INSERT INTO public.{t} VALUES (1, '[2026-01-02 03:04+00,)', NULL)")).await;
    c.ok(&format!(
        "CREATE FUNCTION public.{t}_f() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN NEW.said := timestamptz '2026-01-02 03:04+00'::text; RETURN NEW; END $$"
    ))
    .await;
    c.ok(&format!("CREATE TRIGGER z BEFORE UPDATE ON public.{t} FOR EACH ROW EXECUTE FUNCTION public.{t}_f()")).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t}")).await;
    c.ok("SET TimeZone = 'Asia/Seoul'").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &Value::Null, e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply(plan.steps, ApplyTx::Commit).await.1.expect("nobody changed it");
    let said = c.rows(&format!("SELECT said FROM public.{t}")).await;
    assert_eq!(said, [[Some("2026-01-02 12:04:00+09".to_string())]]);
}

/// Values that nobody changed are the same when they are read again: many of them, of the types that datarig
/// writes itself.
#[tokio::test(flavor = "multi_thread")]
async fn no_unchanged_value_is_refused() {
    let Some(url) = pg_url("no_unchanged_value_is_refused") else { return };
    let t = table("same");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{t}"));
    let mut c = Conn::open_paged(&url, SessionRole::Query, false, 5000).await;
    c.ok(&format!(
        "CREATE TABLE public.{t} AS SELECT g AS id, random() * 10 ^ (random() * 600 - 300)::int AS f, \
             (random() * 10 ^ (random() * 60 - 30)::int)::real AS r, (random() * 10 ^ (random() * 20)::int)::numeric AS n, \
             random() * interval '1000 days' - interval '500 days' AS i, \
             ARRAY[random(), -random()] AS a, jsonb_build_object('k', random()) AS j, \
             ARRAY[now() + random() * interval '100 years'] AS z, point(random(), random()) AS p \
         FROM generate_series(1, 2000) g"
    ))
    .await;
    c.ok(&format!("ALTER TABLE public.{t} ADD PRIMARY KEY (id)")).await;
    let e = Editing::new(&url, &mut c, &t, &format!("SELECT * FROM public.{t} ORDER BY id")).await;
    assert_eq!(e.rows.len(), 2000);
    let mut b = EditBatch::new();
    b.delete(&(0..2000).collect::<Vec<_>>(), e.orig());
    let plan = e.plan(&mut c, &b, &[]).await;
    c.apply_within(plan.steps, ApplyTx::Commit, 120).await.1.expect("nobody changed them");
    assert_eq!(c.rows(&format!("SELECT count(*) FROM public.{t}")).await, [[Some("0".to_string())]]);
}

/// A way to the server with a long round trip, which counts how often the client waited for an answer before it
/// sent more.
struct Far {
    addr: String,
    waited: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Far {
    async fn start(upstream: String) -> Far {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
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

    fn url(&self, url: &str) -> String {
        url.replacen(&pg_proxy::upstream(url), &self.addr, 1)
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

/// A table of `n` rows (`id`, `v`, and the columns `more`), and the result of its rows on a far server.
async fn far_rows(url: &str, far: &Far, name: &str, n: usize, more: &str) -> (Conn, Editing) {
    let mut side = Conn::open(url, SessionRole::Query, false).await;
    side.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text{more})")).await;
    side.ok(&format!("INSERT INTO public.{name} (id, v) SELECT g, 'v' || g FROM generate_series(1, {n}) g")).await;
    let mut c = Conn::open_paged(&far.url(url), SessionRole::Query, false, 5_000).await;
    let e = Editing::new(url, &mut c, name, &format!("SELECT * FROM public.{name} ORDER BY id")).await;
    (c, e)
}

/// The time of an Apply does not come from one round trip for each row: changed, deleted and new rows, with values
/// that are read again, also where they were read in other settings than the session has now.
#[tokio::test(flavor = "multi_thread")]
async fn many_rows_take_few_round_trips() {
    let Some(url) = pg_url("many_rows_take_few_round_trips") else { return };
    let far = Far::start(pg_proxy::upstream(&url)).await;
    let more = ", j json DEFAULT '{\"a\": 1}', at timestamptz DEFAULT '2024-01-02 03:04:05+00', f float8 DEFAULT 0.1";
    for (test, more, settings) in [
        ("far", "", ""),
        ("far_more", more, ""),
        ("far_style", more, "SET DateStyle = 'German'; SET extra_float_digits = 0"),
    ] {
        let name = table(test);
        let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
        let (mut c, e) = far_rows(&url, &far, &name, 300, more).await;
        let mut b = EditBatch::new();
        b.delete(&(0..150).collect::<Vec<_>>(), e.orig());
        for r in 150..300 {
            b.set(&[(r, 1)], &text(&format!("new {r}")), e.orig());
        }
        for i in 0..50 {
            let mut cells = vec![text(&(1000 + i).to_string()), text("added")];
            cells.resize(e.rows[0].len(), Value::Default);
            b.add(i, None, cells);
        }
        let plan = e.plan(&mut c, &b, &[]).await;
        for s in settings.split("; ").filter(|s| !s.is_empty()) {
            c.ok(s).await;
        }
        let (steps, before) = (plan.steps.len(), far.waited());
        assert_eq!(steps, 300 + 300 + 50);
        let (events, result) = c.apply_within(plan.steps, ApplyTx::Commit, 60).await;
        assert_eq!(result.expect("applied").len(), steps, "{test}: {events:?}");
        let waited = far.waited() - before;
        assert!(waited < 30, "{test}: {waited} round trips for {steps} statements");
        let rows = c.rows(&format!("SELECT count(*), count(*) FILTER (WHERE v LIKE 'new %') FROM public.{name}")).await;
        assert_eq!(rows, [[Some("200".to_string()), Some("150".to_string())]], "{test}");
        if !settings.is_empty() {
            let now = c.rows("SHOW DateStyle").await[0][0].clone().unwrap_or_default();
            assert!(now.starts_with("German"), "set back: {now}");
            assert_eq!(c.rows("SHOW extra_float_digits").await[0][0].as_deref(), Some("0"), "set back");
        }
    }
}

/// Of rows that are checked at once, the first that does not match is named, whatever comes after it, and nothing
/// is written: one that was changed, one that is locked, one whose value read again was changed.
#[tokio::test(flavor = "multi_thread")]
async fn the_row_that_does_not_match_is_named_among_many() {
    let Some(url) = pg_url("the_row_that_does_not_match_is_named_among_many") else { return };
    let name = table("among");
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let far = Far::start(pg_proxy::upstream(&url)).await;
    let (mut c, e) = far_rows(&url, &far, &name, 250, ", j json DEFAULT '{\"a\": 1}'").await;
    let mut b = EditBatch::new();
    b.delete(&(0..250).collect::<Vec<_>>(), e.orig());
    let steps = e.plan(&mut c, &b, &[]).await.steps;
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    // Row 131 is changed, and the later 171 locked: the first is said.
    side.ok(&format!("UPDATE public.{name} SET v = 'theirs' WHERE id = 131")).await;
    let mut lock = Conn::open(&url, SessionRole::Query, false).await;
    lock.ok("BEGIN").await;
    lock.ok(&format!("SELECT 1 FROM public.{name} WHERE id = 171 FOR UPDATE")).await;
    assert_eq!(c.apply(steps.clone(), ApplyTx::Commit).await.1.unwrap_err(), count_failure(130, 0));
    // Only the lock is left.
    side.ok(&format!("UPDATE public.{name} SET v = 'v131' WHERE id = 131")).await;
    let failure = c.apply(steps.clone(), ApplyTx::Commit).await.1.unwrap_err();
    assert_eq!(failure.step, Some(170));
    assert!(matches!(failure.why, ApplyError::Db(DbError::LockBusy(_))), "{failure:?}");
    lock.ok("ROLLBACK").await;
    // A value that is read again.
    side.ok(&format!("UPDATE public.{name} SET j = '{{\"a\": 2}}' WHERE id = 205")).await;
    assert_eq!(c.apply(steps.clone(), ApplyTx::Commit).await.1.unwrap_err(), count_failure(204, 0));
    let count = format!("SELECT count(*) FROM public.{name}");
    assert_eq!(side.rows(&count).await[0][0].as_deref(), Some("250"), "nothing was deleted");
    side.ok(&format!("UPDATE public.{name} SET j = '{{\"a\": 1}}' WHERE id = 205")).await;
    c.apply(steps, ApplyTx::Commit).await.1.expect("applied");
    assert_eq!(side.rows(&count).await[0][0].as_deref(), Some("0"));
}

/// A write that the server refuses among many is named, and nothing of the others is kept. Its rows have a type
/// that is looked up once the answer is there, which an aborted block refuses: that is not what is said.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_refused_among_many_is_named_and_nothing_is_kept() {
    let Some(url) = pg_url("a_write_refused_among_many_is_named_and_nothing_is_kept") else { return };
    let name = table("refused_write");
    let _type = Guard(url.clone(), format!("DROP TYPE IF EXISTS public.{name}_mood"));
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut side = Conn::open(&url, SessionRole::Query, false).await;
    side.ok(&format!("CREATE TYPE public.{name}_mood AS ENUM ('fine', 'bad')")).await;
    side.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, mood public.{name}_mood DEFAULT 'fine')")).await;
    side.ok(&format!("INSERT INTO public.{name} VALUES (150)")).await;
    let far = Far::start(pg_proxy::upstream(&url)).await;
    let mut c = Conn::open(&far.url(&url), SessionRole::Query, false).await;
    let insert = |i: usize| edit::Step {
        sql: format!("INSERT INTO public.{name} (id) VALUES ({i}) RETURNING *").into(),
        expect: Expect::Affected(1),
        origin: edit::Origin::New(i as u64),
        one: false,
        alone: false,
        joins: None,
    };
    // In the user's own block, which goes on.
    c.ok("BEGIN").await;
    c.ok(&format!("INSERT INTO public.{name} VALUES (1000)")).await;
    let failure = c.apply((101..=180).map(insert).collect(), ApplyTx::Commit).await.1.unwrap_err();
    assert_eq!(failure.step, Some(49), "{failure:?}");
    assert!(matches!(&failure.why, ApplyError::Db(DbError::Server(s)) if s.contains("duplicate key")), "{failure:?}");
    assert_eq!(c.rows(&format!("SELECT id FROM public.{name} ORDER BY id")).await.len(), 2);
    c.ok("COMMIT").await;
    let left = side.rows(&format!("SELECT id FROM public.{name} ORDER BY id")).await;
    assert_eq!(left, [[Some("150".to_string())], [Some("1000".to_string())]]);
}

/// A trigger may do what no rollback undoes, so the writes of its table wait for each other: after one that did not
/// do what it must, no other trigger runs. A table without one sends them together.
#[tokio::test(flavor = "multi_thread")]
async fn the_writes_of_a_table_with_a_trigger_wait_for_each_other() {
    let Some(url) = pg_url("the_writes_of_a_table_with_a_trigger_wait_for_each_other") else { return };
    let name = table("trigger_waits");
    let _counter = Guard(url.clone(), format!("DROP SEQUENCE IF EXISTS public.{name}_s"));
    let _f = Guard(url.clone(), format!("DROP FUNCTION IF EXISTS public.{name}_f()"));
    let _g = Guard(url.clone(), format!("DROP TABLE IF EXISTS public.{name}"));
    let mut c = Conn::open(&url, SessionRole::Query, false).await;
    c.ok(&format!("CREATE TABLE public.{name} (id int PRIMARY KEY, v text)")).await;
    c.ok(&format!("INSERT INTO public.{name} SELECT g, 'a' FROM generate_series(1, 5) g")).await;
    c.ok(&format!("CREATE SEQUENCE public.{name}_s")).await;
    let trigger = async |c: &mut Conn| {
        // What a sequence counted stays counted. Row 2 is kept as it is.
        c.ok(&format!(
            "CREATE OR REPLACE FUNCTION public.{name}_f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         PERFORM nextval('public.{name}_s'); RETURN CASE WHEN OLD.id = 2 THEN NULL ELSE OLD END; END $$"
        ))
        .await;
        c.ok(&format!(
            "CREATE TRIGGER t BEFORE DELETE ON public.{name} FOR EACH ROW EXECUTE FUNCTION public.{name}_f()"
        ))
        .await;
    };
    // Made before the rows are read, or after the changes were planned.
    for (before, level) in
        [(true, "READ COMMITTED"), (false, "READ COMMITTED"), (false, "REPEATABLE READ"), (false, "SERIALIZABLE")]
    {
        c.ok(&format!("DROP TRIGGER IF EXISTS t ON public.{name}")).await;
        c.ok(&format!("ALTER SEQUENCE public.{name}_s RESTART")).await;
        if before {
            trigger(&mut c).await;
        }
        let e = Editing::new(&url, &mut c, &name, &format!("SELECT id, v FROM public.{name} ORDER BY id")).await;
        let mut b = EditBatch::new();
        b.delete(&[0, 1, 2, 3, 4], e.orig());
        let steps = e.plan(&mut c, &b, &[]).await.steps;
        assert_eq!(steps[5..].iter().all(|s| s.alone), before, "the writes: {steps:?}");
        if !before {
            trigger(&mut c).await;
        }
        c.ok(&format!("SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL {level}")).await;
        assert_eq!(c.apply(steps, ApplyTx::Commit).await.1.unwrap_err(), count_failure(6, 0));
        assert_eq!(c.rows(&format!("SELECT last_value FROM public.{name}_s")).await[0][0].as_deref(), Some("2"));
        assert_eq!(c.rows(&format!("SELECT count(*) FROM public.{name}")).await[0][0].as_deref(), Some("5"));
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

/// Changes go out on another session only where it stands as the one did that read the rows: the same settings, user
/// and table, with nothing in the table that may use a setting which can't be listed. In its own transaction, in the
/// user's and while a result is held open the first one tells where it stands, and nothing of theirs ends.
#[tokio::test]
async fn another_session_applies_changes_only_where_it_stands_the_same() {
    use Comes::{Applied, Hidden, Other};
    use edit::Hidden::{Default, RowSecurity, Trigger};
    let Some(url) = pg_url("another_session_applies_changes_only_where_it_stands_the_same") else { return };
    let plain = "CREATE TABLE {t} (id int PRIMARY KEY, v text)";
    let child = "; CREATE TABLE {t}_c (id int PRIMARY KEY, p int REFERENCES {t} ON DELETE CASCADE)";
    let trigger = "; CREATE FUNCTION {t}_f() RETURNS trigger LANGUAGE plpgsql AS 'begin return null;end'; \
                   CREATE TRIGGER g AFTER DELETE ON";
    let fires = "FOR EACH ROW EXECUTE FUNCTION {t}_f()";
    let own_type = "CREATE TABLE {t} (id int PRIMARY KEY, v {t}_d)";
    let computes = "; CREATE FUNCTION {t}_f(int) RETURNS text IMMUTABLE LANGUAGE sql \
                    AS 'select current_setting(''app.who'', true)'; \
                    CREATE TABLE {t}_c (id int PRIMARY KEY, w text GENERATED ALWAYS AS ({t}_f(id)) STORED, \
                    p int REFERENCES {t}";
    let on_delete = |action: &str| {
        format!(
            "; CREATE TABLE {{t}}_c (id int PRIMARY KEY, \
             p int DEFAULT current_setting('app.who', true)::int REFERENCES {{t}} ON DELETE {action})"
        )
    };
    // The table, what comes before the changes on the other session, and what it comes to.
    let cases: Vec<(String, &str, Comes)> = vec![
        (plain.into(), "", Applied),
        (plain.into(), "SET TimeZone = 'Asia/Seoul'", Other("TimeZone")),
        (plain.into(), "SET DateStyle = 'SQL, DMY'", Other("DateStyle")),
        (plain.into(), "SET client_encoding = 'LATIN1'", Other("client_encoding")),
        (plain.into(), "SET search_path = pg_catalog", Other("search_path")),
        (plain.into(), "SET statement_timeout = 60000", Applied),
        (plain.into(), "ALTER TABLE {t} ADD COLUMN w int", Other("columns")),
        (plain.into(), "ALTER TABLE {t} ALTER COLUMN v SET DEFAULT 'x'", Other("columns")),
        (plain.into(), "ALTER TABLE {t} ADD CHECK (id > 0)", Other("constraints")),
        (
            plain.into(),
            "DROP TABLE {t}; CREATE TABLE {t} (id int PRIMARY KEY, v text); INSERT INTO {t} VALUES (1, 'v')",
            Other("table"),
        ),
        (plain.into(), "DROP TABLE {t}", Comes::NoTable),
        (format!("{plain}{child}"), "", Applied),
        (format!("{plain}{trigger} {{t}} {fires}"), "", Hidden(Trigger)),
        (format!("{plain}{child}{trigger} {{t}}_c {fires}"), "", Hidden(Trigger)),
        (format!("{plain}; ALTER TABLE {{t}} ENABLE ROW LEVEL SECURITY"), "", Hidden(RowSecurity)),
        (
            "CREATE TABLE {t} (id int PRIMARY KEY, v text DEFAULT current_setting('app.who', true))".into(),
            "",
            Hidden(Default),
        ),
        // A default that the change writes into another table.
        (format!("{plain}{}", on_delete("SET DEFAULT")), "", Hidden(Default)),
        (format!("{plain}{}", on_delete("CASCADE")), "", Applied),
        // A column of another table that is computed again as the change writes its row.
        (format!("{plain}{computes} ON DELETE SET NULL)"), "", Hidden(Default)),
        (format!("{plain}{computes} ON DELETE CASCADE)"), "", Applied),
        // The default is the type's.
        (
            format!("CREATE DOMAIN {{t}}_d AS text DEFAULT current_setting('app.who', true); {own_type}"),
            "",
            Hidden(Default),
        ),
        (format!("CREATE DOMAIN {{t}}_d AS text DEFAULT 'x'; {own_type}"), "", Applied),
        (
            "CREATE TABLE {t} (id int PRIMARY KEY, v text DEFAULT lower('X'), at timestamptz DEFAULT now())".into(),
            "",
            Applied,
        ),
    ];
    for (i, (table_sql, before, comes)) in cases.into_iter().enumerate() {
        let name = table(&format!("place{i}"));
        let named = |sql: &str| sql.replace("{t}", &name);
        // The table first, as its trigger uses the function.
        let _function = Guard(url.clone(), format!("DROP FUNCTION IF EXISTS {name}_f"));
        let _domain = Guard(url.clone(), format!("DROP DOMAIN IF EXISTS {name}_d"));
        let _table = Guard(url.clone(), format!("DROP TABLE IF EXISTS {name}_c, {name}"));
        let mut made = Conn::open(&url, SessionRole::Query, false).await;
        for sql in named(&table_sql).split("; ").filter(|s| !s.is_empty()) {
            made.ok(sql).await;
        }
        made.ok(&format!("INSERT INTO {name} (id) VALUES (1), (2)")).await;
        let mut c = Conn::open(&url, SessionRole::Query, false).await;
        let select = format!("SELECT * FROM {name} ORDER BY id");
        let e = Editing::new(&url, &mut c, &name, &select).await;
        let place = c.place(&e.target).await.expect("a place");
        // The same from inside a transaction, which stays as it is.
        c.ok("BEGIN").await;
        c.ok(&format!("UPDATE {name} SET id = 3 WHERE id = 2")).await;
        assert_eq!(c.place(&e.target).await.as_ref(), Ok(&place), "{i}");
        assert_eq!(c.rows(&format!("SELECT count(*) FROM {name} WHERE id = 3")).await[0][0].as_deref(), Some("1"));
        c.ok("ROLLBACK").await;
        c.session.close();

        let mut other = Conn::open(&url, SessionRole::Query, false).await;
        for sql in named(before).split("; ").filter(|s| !s.is_empty()) {
            other.ok(sql).await;
        }
        let mut b = EditBatch::new();
        b.delete(&[0], e.orig());
        let steps = e.plan(&mut other, &b, &[]).await.steps;
        let all = [vec![std::sync::Arc::new(place).step(steps[0].origin)], steps].concat();
        let (_, result) = other.apply(all, ApplyTx::Commit).await;
        let names = ["TimeZone", "DateStyle", "client_encoding", "search_path", "columns", "constraints", "table"];
        let came = Comes::of(result, &names);
        assert_eq!(came, comes, "{table_sql}, {before}");
        if comes != Comes::NoTable {
            let left = other.rows(&format!("SELECT count(*) FROM public.{name} WHERE id = 1")).await;
            assert_eq!(left[0][0].as_deref(), Some(if comes == Applied { "0" } else { "1" }), "{table_sql}, {before}");
        }
    }
}

/// While a result is held open the session tells where it stands, and the result goes on.
#[tokio::test]
async fn a_held_result_goes_on_after_the_session_told_where_it_stands() {
    let Some(url) = pg_url("a_held_result_goes_on_after_the_session_told_where_it_stands") else { return };
    let name = table("held_place");
    let _guard = Guard(url.clone(), format!("DROP TABLE IF EXISTS {name}"));
    let mut c = Conn::open_paged(&url, SessionRole::Query, false, 10).await;
    c.ok(&format!("CREATE TABLE {name} (id int PRIMARY KEY)")).await;
    c.ok(&format!("INSERT INTO {name} SELECT generate_series(1, 30)")).await;
    let e = Editing::new(&url, &mut c, &name, &format!("SELECT * FROM {name} ORDER BY id LIMIT 5")).await;
    c.id += 1;
    let id = c.id;
    let statements = vec![format!("SELECT * FROM {name} ORDER BY id")];
    c.session.send(DbCommand::Execute { id, statements, paging: PagingMode::Hold, tx: TxRule::Auto, max_rows: None });
    c.wait(|e| matches!(e, DbEvent::Page { more: true, .. }), 10).await;
    let place = c.place(&e.target).await.expect("a place");
    assert!(place.facts["table"].is_some(), "{place:?}");
    c.session.send(DbCommand::FetchMore { id });
    let DbEvent::Page { rows, .. } = c.wait(|e| matches!(e, DbEvent::Page { .. }), 10).await else { unreachable!() };
    assert_eq!(rows.first().and_then(|r| r[0].as_deref()), Some("11"));
}
