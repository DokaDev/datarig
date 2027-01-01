//! The import of a file into a table (#362) through the real `App` event path, with the fake
//! driver and real files in a scratch folder: the test plays the import's sessions (what the table
//! is, then the statements it takes). The three steps, the problems, the review and its `y`, the
//! stop, what an import that failed or whose commit had no answer says, and what the Messages
//! hold. The screens at 120x40 and 80x24, in English and Korean.

use crate::common;

use common::*;
use datarig_core::driver::structure::{ColumnFill, Rule, TableStructure, TriggerEvent};
use datarig_core::driver::{
    Beside, ColumnMeta, DbCommand, DbError, DbEvent, EditFormat, ImportBatch, ImportError, ImportFacts, ImportFailure,
    ImportPlace, ImportPlan, ImportRows, KeyQuestions, Left, PartitionTrigger,
};
use datarig_core::edit::format;
use datarig_core::import::{KeyToAsk, StoredElse, Target};
use datarig_core::sql::dialect::Dialect;
use datarig_i18n::{I18n, Label, Lang, Msg};
use datarig_tui::app::import::{Check, FileField, Focus as Focus_, Report, Shown, Step};
use datarig_tui::app::overlay::{ConfirmAction, OverlayKind};
use datarig_tui::app::{AppEvent, Focus};
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

/// `id`, `email`, `name`, `nickname` of `shop.users` (`profile` is a jsonb); no trigger.
pub(super) fn table() -> TableStructure {
    let mut s = users_structure();
    s.triggers.clear();
    s
}

pub(super) fn facts(structure: TableStructure) -> ImportFacts {
    let kind = |t: &str| match t {
        "bigint" => "int8",
        "jsonb" => "jsonb",
        _ => "text",
    };
    let read = structure.columns.iter().map(|c| meta(&c.name, kind(&c.type_name), false, false));
    let columns: Vec<ColumnMeta> = read.collect();
    ImportFacts {
        structure,
        columns,
        place: ImportPlace {
            format: EditFormat::Postgres,
            dialect: Dialect::Postgres,
            database: "shop_db".into(),
            most_bytes: None,
            user: Some("app_user".into()),
            time_zone: Some("Asia/Seoul".into()),
            zero_dates: Default::default(),
        },
        no_rollback: None,
        beside: Beside::default(),
    }
}

struct Shop {
    h: Harness,
    home: PathBuf,
}

/// Connected, `shop` open in the explorer, its cursor on the table `users`.
fn shop(lang: Lang, tag: &str) -> Shop {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // A folder of its own for each call, also for the same `tag`: tests run side by side.
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let n = MADE.fetch_add(1, Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("datarig-import-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let mut h = Harness::connected(lang);
    let env_home = home.display().to_string();
    h.app.set_env_lookup(std::sync::Arc::new(move |k: &str| (k == "HOME").then(|| env_home.clone())));
    h.explore("local-pg");
    h.goto("shop");
    h.keys("l");
    let objects = (vec!["users".to_string()], vec!["totals".to_string()]).into();
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.goto("users");
    h.sent();
    Shop { h, home }
}

impl Shop {
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.home.join(name), text).unwrap();
    }

    fn step(&self) -> Option<Step> {
        self.h.app.import().map(|i| i.step)
    }

    /// An event of the import's session.
    fn db(&mut self, ev: DbEvent) {
        let (target, generation) = self.h.app.import().expect("an import").session_now();
        self.h.app.on_app_event(AppEvent::Db { target, generation, ev });
    }

    fn sent<T>(&mut self, what: &str, mut pick: impl FnMut(DbCommand) -> Option<T>) -> T {
        self.h.sent().into_iter().find_map(&mut pick).unwrap_or_else(|| panic!("{what} was not sent"))
    }

    /// The table was asked for: answered.
    fn table_is(&mut self, result: Result<ImportFacts, DbError>) {
        let id = self.sent("the table's read", |c| match c {
            DbCommand::PrepareImport { id, table } => {
                assert_eq!((table.schema.as_str(), table.name.as_str()), ("shop", "users"));
                Some(id)
            }
            _ => None,
        });
        self.db(DbEvent::ImportPrepared { id, result: result.map(Box::new) });
    }

    /// Hand the workers' events in until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        let start = Instant::now();
        while !done(&self.h) {
            assert!(start.elapsed() < WAIT, "waited for {what}: {:?}\n{}", self.step(), self.h.screen(120, 40));
            self.h.app.pump_import(Duration::from_millis(20));
        }
    }

    /// The dialog on `users`, whose table is `structure`.
    fn open(&mut self, structure: TableStructure) {
        self.h.keys("I");
        assert_eq!((self.h.overlay_kind(), self.step()), (Some(OverlayKind::Import), Some(Step::File)));
        self.table_is(Ok(facts(structure)));
    }

    /// The dialog at its second step for file `name` with text `text`.
    fn columns(&mut self, structure: TableStructure, name: &str, text: &str) {
        self.file(name, text);
        self.open(structure);
        self.h.type_text(&format!("~/{name}"));
        self.h.key(KeyCode::Enter);
        self.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    }

    /// From the columns to the button that checks the file.
    fn focus_check(&mut self) {
        for _ in 0..2 {
            if self.h.app.import().unwrap().focus != Focus_::Button(0) {
                self.h.key(KeyCode::Tab);
            }
        }
        assert_eq!(self.h.app.import().unwrap().focus, Focus_::Button(0));
    }

    /// The file is checked to its end.
    fn check(&mut self) {
        self.h.key(KeyCode::Enter);
        assert_eq!(self.step(), Some(Step::Check));
        self.until("the check", |h| h.app.import().unwrap().checked().is_some());
    }

    /// `y` on the review: the plan and the statements' channel, and the import's id.
    fn start(&mut self) -> (u64, Box<ImportPlan>, ImportRows) {
        self.h.keys("y");
        assert_eq!(self.step(), Some(Step::Run));
        self.sent("the import", |c| match c {
            DbCommand::Import { id, plan, rows } => Some((id, plan, rows)),
            _ => None,
        })
    }

    fn screen(&mut self) -> String {
        self.h.screen(120, 40)
    }

    fn says(&mut self, text: &str) {
        let screen = self.screen();
        // A line may wrap: the words are looked for in a row.
        let words = |s: &str| s.replace(['│', '║'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words(&screen).contains(&words(text)), "{text:?} is not on:\n{screen}");
    }

    fn messages(&self) -> Vec<String> {
        self.h.app.notices.iter().map(|n| n.render(&self.h.app.i18n).to_string()).collect()
    }
}

/// Everything the session is given: the statements, and the rows of the end.
fn taken(rows: &ImportRows) -> (Vec<String>, Option<u64>) {
    let mut statements = Vec::new();
    let start = Instant::now();
    loop {
        match rows.next_blocking(|| start.elapsed() > WAIT) {
            Some(ImportBatch::Asked(asked)) => panic!("no key was chosen: {asked:?}"),
            Some(ImportBatch::Rows(s)) => statements.push(s.sql),
            Some(ImportBatch::End { rows }) => return (statements, Some(rows)),
            None => return (statements, None),
        }
    }
}

const USERS: &str = "id,email,name,nickname\n1,a@x,Ann,\n2,b@x,Bo,\"\"\n3,c@x,Cy,cc\n";

#[test]
fn a_file_goes_through_the_steps_into_the_table() {
    let mut s = shop(Lang::En, "steps");
    s.columns(table(), "users.csv", USERS);
    let screen = s.screen();
    for part in ["Import into shop.users · 2 of 3 Columns", "nickname", "Ann", "(default: '{}'::jsonb)", "''"] {
        assert!(screen.contains(part), "{part}\n{screen}");
    }
    s.check();
    s.says("Every value can be stored as it is. 3 rows are ready.");
    s.says("user app_user · time zone Asia/Seoul");
    s.says("All rows go in together, or none do.");
    s.says("4 of the table's 5 from the file");
    s.says("NULL 1 value");
    assert!(s.h.sent().is_empty(), "nothing is sent before y");
    // Enter is no answer: back to the columns.
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
    s.focus_check();
    s.check();
    let (id, plan, rows) = s.start();
    assert_eq!(plan.filled, [0, 1, 2, 3]);
    let (statements, end) = taken(&rows);
    assert_eq!(
        statements,
        [concat!(
            r#"INSERT INTO "shop"."users" ("id", "email", "name", "nickname") VALUES "#,
            "('1', 'a@x', 'Ann', NULL), ('2', 'b@x', 'Bo', ''), ('3', 'c@x', 'Cy', 'cc')"
        )]
    );
    assert_eq!(end, Some(3));
    commits(&mut s, id, &rows);
    s.db(DbEvent::Imported { id, result: Ok(3) });
    assert!(matches!(s.h.app.import().unwrap().ended.as_ref().unwrap().report, Report::Done { rows: 3 }));
    s.says("3 rows of users.csv imported into shop.users");
    // The sequence of `id` did not move: said with its statement, which is not run.
    s.says("SELECT pg_catalog.setval(");
    assert!(s.h.sent().is_empty());
    assert_eq!(s.messages().len(), 1);
    s.h.key(KeyCode::Enter);
    assert!(s.h.app.import().is_none() && s.h.overlay_kind().is_none());
}

#[test]
fn values_that_do_not_fit_are_listed_and_nothing_can_start() {
    let mut s = shop(Lang::En, "problems");
    let text = "id,email,name\n1,a@x,Ann\nx1,,Bo\n\"3\n\",c@x,Cy\n";
    s.columns(table(), "bad.csv", text);
    s.check();
    let i = s.h.app.import().unwrap();
    assert_eq!(i.checked().unwrap().found.problem_count, 3);
    assert!(!i.ready());
    s.says("Nothing was written. 3 problems were found:");
    s.says("the column takes no NULL");
    s.says("not a whole number");
    let clip = FakeClipboard::attach(&mut s.h, false, &[]);
    s.h.keys("c");
    let copied = clip.last().unwrap();
    assert_eq!(copied.lines().count(), 3, "{copied}");
    assert!(copied.starts_with("2\t3\tid\tx1\t"), "{copied}");
    s.h.keys("y");
    assert_eq!(s.step(), Some(Step::Check));
    assert!(s.h.sent().is_empty());
}

#[test]
fn a_stop_is_asked_about_and_leaves_no_row() {
    let mut s = shop(Lang::En, "stop");
    let mut text = String::from("id,email,name\n");
    (1..=5_000).for_each(|n| text += &format!("{n},e{n}@x,secret{n}\n"));
    s.columns(table(), "many.csv", &text);
    s.check();
    let (id, _, rows) = s.start();
    let first = rows.next_blocking(|| false);
    assert!(matches!(first, Some(ImportBatch::Rows(_))));
    s.h.ctrl('c');
    assert_eq!(s.h.app.overlays.confirm().map(|c| c.action), Some(ConfirmAction::ImportStop));
    s.h.key(KeyCode::Enter);
    assert!(s.h.app.importing(), "Enter keeps it going");
    s.h.ctrl('c');
    s.h.keys("y");
    let session = s.h.roles().len() - 1;
    assert!(s.h.session_cancelled(session));
    // The reader of the file never says that every row was sent.
    assert_eq!(taken(&rows).1, None);
    let failure = ImportFailure {
        why: DbError::Cancelled.into(),
        at: Some((1_001, 2_000)),
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Nothing,
        lost: false,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    assert!(matches!(s.h.app.import().unwrap().ended.as_ref().unwrap().report, Report::Stopped { closed: false }));
    s.says("No row was kept: shop.users is as it was.");
    assert!(s.messages().iter().all(|m| !m.contains("secret") && m.contains("many.csv")), "{:?}", s.messages());
    // Back to the import: the table is read again before the next check.
    s.h.key(KeyCode::Tab);
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
    s.h.key(KeyCode::Enter);
    s.table_is(Ok(facts(table())));
    s.until("the check", |h| h.app.import().unwrap().ready());
}

/// The explorer's session is lost under an import that runs. However the connection is connected again, and however that
/// ends, the import goes on with its session, and every row goes in (#1368).
#[test]
fn a_reconnect_leaves_an_import_that_runs_alone() {
    type Way = (&'static str, fn(&mut Harness));
    let ways: [Way; 5] = [
        ("Enter", |h| h.key(KeyCode::Enter)),
        ("l", |h| h.keys("l")),
        ("o", |h| h.keys("o")),
        (":ddl", |h| h.command("ddl shop.users")),
        ("a monitor", |h| h.command("monitor")),
    ];
    for (way, go) in ways {
        let mut s = shop(Lang::En, "reconnect");
        s.h.driver.monitor.store(true, std::sync::atomic::Ordering::SeqCst);
        s.columns(table(), "users.csv", USERS);
        s.check();
        let (id, _, rows) = s.start();
        let session = s.h.roles().len() - 1;
        // Out of sight: it goes on.
        s.h.key(KeyCode::Esc);
        assert!(s.h.app.importing() && s.h.overlay_kind().is_none());
        let lost = || DbEvent::Lost { error: DbError::Closed };
        s.h.meta_db("local-pg", lost());
        for how in ["fails", "refused", "cancelled", "connects"] {
            s.h.explore("local-pg");
            go(&mut s.h);
            match how {
                "fails" => s.h.meta_db("local-pg", DbEvent::ConnectFailed { error: DbError::Closed, auth: false }),
                "refused" => {
                    let error = "password authentication failed".into();
                    s.h.meta_db("local-pg", DbEvent::ConnectFailed { error, auth: true });
                    s.h.seen();
                    s.h.key(KeyCode::Esc);
                }
                "cancelled" => {
                    s.h.explore("local-pg");
                    s.h.key(KeyCode::Esc);
                }
                _ => s.h.meta_db("local-pg", DbEvent::Connected),
            }
            assert!(s.h.app.importing(), "{way}, {how}: {}", s.screen());
            assert!(!s.h.session_closed(session), "{way}, {how}: its session is closed");
        }
        assert_eq!(taken(&rows).1, Some(3), "{way}");
        commits(&mut s, id, &rows);
        s.db(DbEvent::Imported { id, result: Ok(3) });
        assert!(matches!(s.h.app.import().unwrap().ended.as_ref().unwrap().report, Report::Done { rows: 3 }), "{way}");
    }
}

/// Every row was handed over, and the server still puts them in: it can be stopped until the session says
/// that the commit is next.
#[test]
fn an_import_can_be_stopped_until_the_server_commits() {
    let mut s = shop(Lang::En, "last");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let (id, _, rows) = s.start();
    assert!(taken(&rows).1.is_some(), "the end of the file");
    s.until("the last row", |h| h.app.import().unwrap().run.as_ref().unwrap().sent == 3);
    let screen = s.screen();
    assert!(!screen.contains("committing"), "{screen}");
    s.h.ctrl('c');
    s.h.keys("y");
    assert!(rows.commit().is_err(), "the session may not commit any more");
    let failure = ImportFailure {
        why: DbError::Cancelled.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Nothing,
        lost: false,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    assert!(matches!(s.h.app.import().unwrap().ended.as_ref().unwrap().report, Report::Stopped { closed: false }));
}

/// The session looks for the row that was refused, which the dialog says meanwhile; the report names it with
/// its line, or the rows of its statement when it was not found. A stop is a stop then too.
#[test]
fn the_refused_row_is_named() {
    let refused = |row, taken_alone, key| ImportFailure {
        why: DbError::Server(server("Key (id)=(2) already exists.")).into(),
        at: Some((1, 3)),
        row,
        taken_alone,
        key,
        left: Left::Nothing,
        lost: false,
    };
    let ends = [
        (Some((2, 3)), false, true, ""),
        (None, false, false, ""),
        (None, false, true, "An earlier row of the file, or a row of the table, may have the same key."),
        (None, true, true, "An earlier row of the file may have the same key."),
    ];
    for (k, (row, alone, key, hint)) in ends.into_iter().enumerate() {
        let mut s = shop(Lang::En, &format!("refused{k}"));
        s.columns(table(), "users.csv", USERS);
        s.check();
        let (id, _, rows) = s.start();
        assert!(taken(&rows).1.is_some());
        s.says("of 3 rows");
        s.db(DbEvent::ImportSearching { id });
        s.says("The server refused a row, so none was kept.");
        assert!(!s.screen().contains("until every row is in"), "{}", s.screen());
        s.db(DbEvent::Imported { id, result: Err(Box::new(refused(row, alone, key))) });
        s.says(match row {
            Some(_) => "The server refused row 2 (line 3):",
            None => "The server refused rows 1 to 3 (lines 2 to 4):",
        });
        s.says("Key (id)=(2) already exists.");
        s.says(hint);
        assert_eq!(s.screen().contains("An earlier row"), !hint.is_empty(), "{}", s.screen());
        s.says("No row was kept: shop.users is as it was.");
    }
    let mut s = shop(Lang::En, "refused-stop");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let (id, ..) = s.start();
    s.db(DbEvent::ImportSearching { id });
    s.h.ctrl('c');
    s.h.keys("y");
    s.db(DbEvent::Imported { id, result: Err(Box::new(refused(None, false, false))) });
    assert!(matches!(s.h.app.import().unwrap().ended.as_ref().unwrap().report, Report::Stopped { closed: false }));
}

/// A connection that ended is not said to be the file's or the table's fault.
#[test]
fn a_connection_lost_under_the_rows_is_said_as_that() {
    let mut s = shop(Lang::En, "lost");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let (id, _, _rows) = s.start();
    let failure = ImportFailure {
        why: DbError::Closed.into(),
        at: Some((1, 3)),
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Nothing,
        lost: true,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.says("The connection was lost before every row was in:");
    s.says("Nothing was wrong with the file or the table.");
    let screen = s.screen();
    assert!(!screen.contains("refused rows") && !screen.contains("Correct the file"), "{screen}");
}

/// A server, or a line, that answers nothing: a stop ends by itself with no row kept, as no commit was
/// sent, and the wait for a commit can be left, with nobody knowing whether the rows are in.
#[test]
fn a_server_that_does_not_answer_keeps_nobody_waiting() {
    let mut s = shop(Lang::En, "silent-stop");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let (id, _, rows) = s.start();
    s.h.ctrl('c');
    s.h.keys("y");
    s.h.advance(Duration::from_secs(9));
    assert!(s.h.app.importing(), "the server may still answer");
    s.h.advance(Duration::from_secs(1));
    assert!(!s.h.app.importing());
    assert!(rows.commit().is_err(), "the session may not commit any more");
    s.says("No row was kept: shop.users is as it was.");
    s.says("The server did not answer the stop for 10 seconds, so its connection was closed.");
    // Its late answer changes nothing.
    s.db(DbEvent::Imported { id, result: Ok(3) });
    s.says("No row was kept");

    let mut s = shop(Lang::En, "silent-commit");
    committing(&mut s, table(), USERS);
    s.h.ctrl('c');
    assert!(s.h.app.overlays.confirm().is_none(), "too late, and the answer may come");
    s.h.advance(Duration::from_secs(10));
    s.says("The server has not answered the commit yet.");
    s.h.ctrl('c');
    assert_eq!(s.h.app.overlays.confirm().map(|c| c.action), Some(ConfirmAction::ImportLeave));
    s.says("Every row may be in the table,");
    s.says("[ Keep waiting ]     Stop waiting");
    s.h.key(KeyCode::Enter);
    assert!(s.h.app.importing(), "Enter waits on");
    s.h.ctrl('c');
    s.h.keys("y");
    assert!(!s.h.app.importing());
    s.says("Either all 3 rows are in the table, or none is.");

    // A stop that was asked about before the commit went out is not taken for leaving it.
    let mut s = shop(Lang::En, "silent-asked");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let (id, _, rows) = s.start();
    assert!(taken(&rows).1.is_some());
    s.h.ctrl('c');
    commits(&mut s, id, &rows);
    s.h.advance(Duration::from_secs(10));
    s.h.keys("y");
    assert!(s.h.app.importing());
    s.db(DbEvent::Imported { id, result: Ok(3) });
    s.says("3 rows of users.csv imported into shop.users");
}

/// The name of the file is in sight, however deep its folder is, also while the keys are elsewhere.
#[test]
fn a_long_path_shows_its_end() {
    let mut s = shop(Lang::En, "deep");
    let folder = "a-folder-with-a-long-name/".repeat(6);
    std::fs::create_dir_all(s.home.join(&folder)).unwrap();
    s.file(&format!("{folder}orders.csv"), USERS);
    s.open(table());
    s.h.type_text(&format!("~/{folder}orders.csv"));
    for key in [None, Some(KeyCode::Down), Some(KeyCode::Down)] {
        if let Some(key) = key {
            s.h.key(key);
        }
        let screen = s.h.screen(80, 24);
        assert!(screen.contains("orders.csv"), "{key:?}\n{screen}");
    }
}

/// An import at its commit: its id.
fn committing(s: &mut Shop, structure: TableStructure, text: &str) -> u64 {
    s.columns(structure, "users.csv", text);
    s.check();
    let (id, _, rows) = s.start();
    assert!(taken(&rows).1.is_some());
    commits(s, id, &rows);
    id
}

/// The session passes the gate and says so, as a driver does right before its commit.
fn commits(s: &mut Shop, id: u64, rows: &ImportRows) {
    s.until("the last row", |h| h.app.import().unwrap().run.as_ref().unwrap().sent > 0);
    assert!(rows.commit().is_ok());
    s.db(DbEvent::ImportCommitting { id, mark: Some("4711".into()) });
    assert!(s.h.app.import().unwrap().run.as_ref().unwrap().committing);
}

#[test]
fn a_commit_cannot_be_stopped_and_one_without_an_answer_is_all_or_none() {
    let mut s = shop(Lang::En, "unknown");
    let id = committing(&mut s, table(), USERS);
    s.h.ctrl('c');
    assert!(s.h.app.overlays.confirm().is_none(), "nothing to stop");
    s.says("It is too late to stop");
    let session = s.h.roles().len() - 1;
    assert!(!s.h.session_cancelled(session));
    let failure = ImportFailure {
        why: DbError::Closed.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Unknown,
        lost: true,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.says("Either all 3 rows are in the table, or none is.");
    s.says("SELECT pg_catalog.txid_status(4711);");
    s.says("“in progress”: not decided yet, the server may still commit.");
    let said = s.messages().join("\n");
    assert!(said.contains("not known") && !said.contains("no row was kept"), "{said}");

    // Without a unique key in the file nothing tells which: said so.
    let mut s = shop(Lang::En, "unknown-key");
    let mut plain = table();
    plain.primary_key = None;
    plain.indexes.clear();
    let id = committing(&mut s, plain, USERS);
    let failure = ImportFailure {
        why: DbError::Closed.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Unknown,
        lost: true,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.says("SELECT pg_catalog.txid_status(4711);");

    // The session did not say which transaction it is: the key tells, and 0 is not the last word. Without a
    // key nothing does.
    for (keyed, tag) in [(true, "unmarked"), (false, "unmarked-key")] {
        let mut s = shop(Lang::En, tag);
        let mut t = table();
        if !keyed {
            t.primary_key = None;
            t.indexes.clear();
        }
        s.columns(t, "users.csv", USERS);
        s.check();
        let (id, _, rows) = s.start();
        assert!(taken(&rows).1.is_some());
        assert!(rows.commit().is_ok());
        s.db(DbEvent::ImportCommitting { id, mark: None });
        let failure = ImportFailure {
            why: DbError::Closed.into(),
            at: None,
            row: None,
            taken_alone: false,
            key: false,
            left: Left::Unknown,
            lost: true,
        };
        s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
        if keyed {
            s.says(r#"SELECT COUNT(*) FROM "shop"."users" WHERE "id" OPERATOR(pg_catalog.=) '1';"#);
            s.says("0: none is in yet.");
            s.says("import again only once that session has ended");
        } else {
            s.says("No query tells which.");
            s.says("nothing stops it from going in twice");
        }
    }
}

/// An import stopped for its database file (#1173): committed into the old one, refused, or not
/// opened. Each says what is known, and none speaks of a server or of rows to correct.
#[test]
fn an_import_stopped_for_its_file_says_what_is_known() {
    use datarig_core::held::{Astray, At};
    let astray = Astray { path: "/d/app.db".into(), at: At::Another, beside: vec!["app.db-wal".into()] };
    let refused = DbError::FileAstray { astray: astray.clone(), committed: false };
    let committed = DbError::FileAstray { astray: astray.clone(), committed: true };
    for (tag, why, says, kept) in [
        ("file-in", committed, "Committed, but the file at /d/app.db does not have it", false),
        ("file-refused", refused, "another file is at /d/app.db now", true),
        ("file-shut", DbError::OldFilesBeside(astray), "not opened, to protect the file", true),
    ] {
        let mut s = shop(Lang::En, tag);
        let id = committing(&mut s, table(), USERS);
        let failure = ImportFailure::before(why.into());
        s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
        s.says(says);
        let report = s.h.app.import_report().into_iter().map(|l| l.text).collect::<Vec<_>>().join("\n");
        assert_eq!(report.contains("No row was kept"), kept, "{report}");
        for wrong in ["server", "every row is in", "Correct the file", "Import again"] {
            assert!(!report.contains(wrong), "{tag}: {wrong}: {report}");
        }
        let said = s.messages().join("\n");
        assert_eq!(said.contains("not into the file at its path"), !kept, "{said}");
    }
}

/// The first row is looked for by a unique key whose value is stored as it is sent: not by a `FLOAT`, and by
/// none where a trigger may change it. Else the query says when it is decided, and the report why no key is
/// asked by; never that no row is in.
#[test]
fn an_unknown_commit_is_not_asked_by_a_key_that_may_miss_the_row() {
    use datarig_core::driver::structure::{Trigger, TriggerEvent, TriggerTiming};
    let trigger = |event| Trigger {
        name: "tr".into(),
        timing: TriggerTiming::Before,
        events: vec![event],
        for_each_row: true,
        function: String::new(),
        enabled: true,
        update_columns: Vec::new(),
        condition: None,
        definition: String::new(),
    };
    let session = "FROM information_schema.PROCESSLIST WHERE ID = 4711;";
    for (tag, id_type, event, email_key, query) in [
        ("sure", "bigint", None, false, "WHERE `id` = 1 LOCK IN SHARE MODE;"),
        ("float", "float", None, false, session),
        ("other-key", "float", None, true, "WHERE `email` = 'a@x' LOCK IN SHARE MODE;"),
        ("trigger", "bigint", Some(TriggerEvent::Insert), true, session),
        ("other-trigger", "bigint", Some(TriggerEvent::Delete), false, "WHERE `id` = 1 LOCK IN SHARE MODE;"),
    ] {
        let mut s = shop(Lang::En, &format!("asked-{tag}"));
        let mut t = table();
        t.triggers.extend(event.map(trigger));
        t.columns[0].type_name = id_type.into();
        if !email_key {
            t.indexes.clear();
        }
        let mut f = facts(t);
        f.place.format = EditFormat::MySql(datarig_core::driver::MySqlEdit { nowait: true });
        f.place.dialect = Dialect::MySql(Default::default());
        f.place.user = Some("app@%".into());
        s.file("users.csv", USERS);
        s.h.keys("I");
        s.table_is(Ok(f));
        s.h.type_text("~/users.csv");
        s.h.key(KeyCode::Enter);
        s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
        s.check();
        let (id, _, rows) = s.start();
        assert!(taken(&rows).1.is_some());
        commits(&mut s, id, &rows);
        let failure = ImportFailure {
            why: DbError::Closed.into(),
            at: None,
            row: None,
            taken_alone: false,
            key: false,
            left: Left::Unknown,
            lost: true,
        };
        s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
        s.says(query);
        let screen = s.h.screen(120, 40).replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(screen.contains("The file fills a unique key, but"), query == session, "{tag}: {screen}");
        assert_eq!(screen.contains("you can import again"), query != session, "{tag}: {screen}");
        assert!(!screen.contains("fills no unique key"), "{tag}: {screen}");
    }
}

/// The longest of these reports, on MySQL without a key: every word of it can be read at 80x24.
#[test]
fn what_an_unanswered_commit_needs_is_all_there_at_80x24() {
    for (lang, parts) in [
        (
            Lang::En,
            ["Before you import the file again", "WHERE ID = 4711;", "NULL: this user cannot tell", "going in twice"],
        ),
        (Lang::Ko, ["다시 가져오기 전에", "WHERE ID = 4711;", "NULL: 이 사용자로는 알 수 없으니", "두 번 가져와도"]),
    ] {
        let mut s = shop(lang, if lang == Lang::En { "small-en" } else { "small-ko" });
        let mut plain = table();
        plain.primary_key = None;
        plain.indexes.clear();
        let mut f = facts(plain);
        f.place.format = EditFormat::MySql(datarig_core::driver::MySqlEdit { nowait: true });
        f.place.user = Some("app@%".into());
        s.file("users.csv", USERS);
        s.h.keys("I");
        s.table_is(Ok(f));
        s.h.type_text("~/users.csv");
        s.h.key(KeyCode::Enter);
        s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
        s.check();
        let (id, _, rows) = s.start();
        assert!(taken(&rows).1.is_some());
        commits(&mut s, id, &rows);
        let failure = ImportFailure {
            why: DbError::Closed.into(),
            at: None,
            row: None,
            taken_alone: false,
            key: false,
            left: Left::Unknown,
            lost: true,
        };
        s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
        // Scrolled through; the marks of the border and the explorer's lines are left out.
        let mut seen = String::new();
        for _ in 0..12 {
            for line in s.h.screen(80, 24).lines() {
                seen.push_str(line.split('│').nth(2).unwrap_or_default().trim());
                seen.push(' ');
            }
            s.h.keys("j");
        }
        let words = seen.split_whitespace().collect::<Vec<_>>().join(" ");
        for part in parts {
            assert!(words.contains(part), "{part}\n{}", s.h.screen(80, 24));
        }
    }
}

#[test]
fn closing_the_connection_at_the_commit_does_not_claim_an_outcome() {
    let mut s = shop(Lang::En, "disconnect");
    committing(&mut s, table(), USERS);
    let id = s.h.app.profiles[0].id;
    s.h.key(KeyCode::Esc);
    assert!(s.h.overlay_kind().is_none() && s.h.app.importing(), "hidden");
    s.h.keys("gg");
    s.h.goto("local-pg");
    s.h.keys("x");
    assert_eq!(s.h.app.overlays.confirm().map(|c| c.action), Some(ConfirmAction::Disconnect { id, reconnect: false }));
    s.says("The server is committing an import into shop.users");
    s.h.keys("y");
    let report = &s.h.app.import().unwrap().ended.as_ref().unwrap().report;
    assert!(matches!(report, Report::Failed { failure, .. } if failure.left == Left::Unknown));
}

#[test]
fn what_the_server_refused_is_on_screen_only() {
    let secret = "Key (email)=(a@x) already exists.";
    let whys: Vec<(ImportError, &str)> = vec![
        (ImportError::Rows { sent: 3, answered: 2 }, "3 rows were sent, and the server says it stored 2."),
        (
            ImportError::StoredElse(StoredElse { row: 2, column: 1, sent: Some("a@x".into()), stored: None }),
            "Row 2: the server stored another value in email than the file has.",
        ),
        (ImportError::TableChanged, "The table, or a function it calls, was changed after the file was checked"),
        (ImportError::KeyChanged, "The key that says which rows are there already was removed or changed"),
        (ImportError::KeyElse { row: 2, line: 3, there: false }, "Row 2 (line 3): its key was in the table when"),
        (ImportError::KeyElse { row: 2, line: 3, there: true }, "Row 2 (line 3): its key was not in the table when"),
        (ImportError::NoAnswer, "The server did not say for every row whether its key is in the table."),
        (ImportError::Database { got: "other".into() }, "another database: other"),
        (ImportError::SessionChanged, "another user, time zone or limit"),
        (ImportError::NoRollback("MyISAM".into()), "MyISAM"),
        (ImportError::NotLocked, "Either helps: the INSERT right on the whole table, or READ COMMITTED"),
        (ImportError::TransactionGone, "The server ended the transaction before every row was in."),
        (ImportError::Source, "The file is not the one that was checked any more"),
        (DbError::Server(server(secret)).into(), "The server refused rows 1 to 3 (lines 2 to 4):"),
    ];
    for (k, (why, says)) in whys.into_iter().enumerate() {
        let mut s = shop(Lang::En, &format!("why{k}"));
        let id = committing(&mut s, table(), USERS);
        let failure = ImportFailure {
            why,
            at: Some((1, 3)),
            row: None,
            taken_alone: false,
            key: false,
            left: Left::Nothing,
            lost: false,
        };
        s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
        s.says("No row was kept: shop.users is as it was.");
        s.says(says);
        if says.contains("refused") {
            s.says(secret);
        }
        let said = s.messages().join("\n");
        assert!(said.contains("Import of users.csv into shop.users failed"), "{said}");
        assert!(!said.contains("a@x"), "a value of the file in the Messages: {said}");
    }
    let mut s = shop(Lang::En, "elsewhere");
    let id = committing(&mut s, table(), USERS);
    let left = Left::Elsewhere(vec!["Some non-transactional changed tables couldn't be rolled back".into()]);
    let failure = ImportFailure {
        why: DbError::Closed.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left,
        lost: true,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.says("But another table kept what a trigger wrote there.");
    s.says("couldn't be rolled back");
}

fn server(message: &str) -> datarig_core::driver::ServerMessage {
    datarig_core::driver::ServerMessage { text: message.into(), ..Default::default() }
}

/// `email` and `name` of a file in this order, or in each other's place; row 14 has the id `last`.
fn people(header: bool, swapped: bool, last: &str) -> String {
    let line = |id: &str, email: &str, name: &str| {
        let (a, b) = if swapped { (name, email) } else { (email, name) };
        format!("{id},{a},{b},n,{{}}\n")
    };
    let mut text = if header { line("id", "email", "name").replace("n,{}", "nickname,profile") } else { String::new() };
    (1..14).for_each(|k| text += &line(&k.to_string(), &format!("{k}@x"), &format!("Ann {k}")));
    text + &line(last, "14@x", "Bo")
}

/// Two columns that change places would both fit: their values must not go into each other's,
/// with a header line and without, at the first check and at the one after a correction.
#[test]
fn a_file_whose_columns_changed_before_a_check_shows_them_again() {
    let other = "The file has changed since: look at the columns again";
    for (header, again) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut s = shop(Lang::En, &format!("swapped-{header}-{again}"));
        s.file("users.csv", &people(header, false, "x"));
        s.open(table());
        s.h.type_text("~/users.csv");
        // Past the format, the encoding and the delimiter.
        for _ in 0..4 {
            s.h.key(KeyCode::Down);
        }
        if !header {
            s.h.keys(" ");
        }
        s.h.key(KeyCode::Down);
        s.h.key(KeyCode::Down);
        s.h.key(KeyCode::Enter);
        s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
        if again {
            s.check();
            assert!(!s.h.app.import().unwrap().ready());
            // Check again.
            s.h.key(KeyCode::Tab);
        }
        s.file("users.csv", &people(header, true, "14"));
        s.h.key(KeyCode::Enter);
        s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
        s.says(other);
        let i = s.h.app.import().unwrap();
        assert_eq!(i.head().unwrap().rows[0][1], Shown::Text("Ann 1".into()), "the file as it is now");
        let pairs: Vec<_> = i.mapping.as_ref().unwrap().pairs().take(3).collect();
        let want = if header { [(0, 0), (1, 2), (2, 1)] } else { [(0, 0), (1, 1), (2, 2)] };
        assert_eq!(pairs, want, "header {header}");
        // Looked at, it is the file that is checked.
        s.focus_check();
        s.check();
        assert!(s.h.app.import().unwrap().ready(), "header {header}, again {again}");
    }
}

/// A correction below the rows shown is checked at once; a file that lost some of them is shown again.
#[test]
fn a_correction_below_the_rows_shown_is_checked_at_once() {
    let mut s = shop(Lang::En, "corrected");
    s.columns(table(), "users.csv", &people(true, false, "x"));
    s.check();
    s.file("users.csv", &people(true, false, "14"));
    s.h.key(KeyCode::Tab);
    s.check();
    assert!(s.h.app.import().unwrap().ready());
    s.h.key(KeyCode::Esc);
    let few: String = people(true, false, "14").split_inclusive('\n').take(4).collect();
    s.file("users.csv", &few);
    s.focus_check();
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    s.says("The file has changed since: look at the columns again");
    // Wrong in another way: why is said where the file is chosen.
    s.file("users.csv", "id,email\n1\n");
    s.focus_check();
    s.h.key(KeyCode::Enter);
    s.until("the file's step", |h| h.app.import().unwrap().step == Step::File);
    s.says("Line 2: 1 values, where the first line has 2");
}

#[test]
fn a_file_changed_after_its_check_is_not_committed() {
    let mut s = shop(Lang::En, "changed");
    s.columns(table(), "users.csv", USERS);
    s.check();
    // The same file, in place: as long as before, and every value would fit.
    s.file("users.csv", &USERS.replace("Ann", "Amy"));
    let (id, _, rows) = s.start();
    assert_eq!(taken(&rows).1, None, "no end: the session rolls back");
    let failure = ImportFailure {
        why: ImportError::Source,
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Nothing,
        lost: false,
    };
    s.until("the reader's word", |h| h.app.import().is_some());
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.says("The file is not the one that was checked any more: check it again");
}

#[test]
fn tables_that_take_no_import_say_why() {
    let refused = |tag: &str, facts: Result<ImportFacts, DbError>, says: &str| {
        let mut s = shop(Lang::En, tag);
        s.file("users.csv", USERS);
        s.h.keys("I");
        s.table_is(facts);
        assert_eq!(s.step(), Some(Step::File), "{tag}");
        s.says(says);
        // Another try reads the table again, and goes on once it takes rows.
        s.h.type_text("~/users.csv");
        s.h.key(KeyCode::Enter);
        s.table_is(Ok(self::facts(table())));
        s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    };
    refused("engine", Ok(ImportFacts { no_rollback: Some("MyISAM".into()), ..facts(table()) }), "MyISAM");
    let rule = |name: &str, event| Rule { name: name.into(), event, instead: true, enabled: true };
    let rules = Some(vec![rule("no_change", TriggerEvent::Update), rule("to_archive", TriggerEvent::Insert)]);
    let ruled = TableStructure { rules, ..table() };
    refused("ruled", Ok(facts(ruled)), "its rule for INSERT (to_archive)");
    let mut computed = table();
    computed.columns.iter_mut().for_each(|c| c.fill = ColumnFill::Stored("1".into()));
    refused("computed", Ok(facts(computed)), "no column of it takes values from a file");
    refused("server", Err(DbError::Server(server("permission denied"))), "permission denied");

    // Not on a view, nor away from the explorer.
    let mut s = shop(Lang::En, "view");
    s.h.goto("totals");
    s.h.keys("I");
    assert!(s.h.app.import().is_none());
    s.h.keys("gg");
    s.h.goto("users");
    s.h.app.focus = Focus::Editor;
    s.h.command("import");
    assert!(s.h.app.import().is_none());
    s.h.app.focus = Focus::Tree;
    s.h.command("import");
    assert!(s.h.app.import().is_some());
}

#[test]
fn columns_are_chosen_and_names_that_are_twice_show_their_place() {
    let mut s = shop(Lang::En, "columns");
    s.columns(table(), "twice.csv", "id,email,EMAIL2,name,name,code,code\n1,a@x,b@x,Ann,Bob,7,8\n");
    s.says("Several columns of the file are named name (columns 4, 5): choose one");
    s.says("code (column 6), code (column 7)");
    // Without the name the check does not start.
    s.focus_check();
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
    s.says("1 column needs a value and gets none: name");
    // The cursor is on it: its list, the second of the two.
    s.h.key(KeyCode::Enter);
    assert_eq!(s.h.overlay_kind(), Some(OverlayKind::Picker));
    s.h.type_text("column 5");
    s.h.key(KeyCode::Enter);
    let from = |s: &Shop| s.h.app.import().unwrap().mapping.as_ref().unwrap().pairs().collect::<Vec<_>>();
    assert_eq!(from(&s), [(0, 0), (1, 1), (2, 4)]);
    // Space leaves a column out.
    s.h.keys("kk ");
    assert_eq!(from(&s), [(1, 1), (2, 4)]);
}

#[test]
fn the_delimiter_is_found_and_the_options_read_the_file_again() {
    let mut s = shop(Lang::En, "options");
    s.file("semi.csv", "1;a@x;Ann;NULL;{}\n2;b,c@x;Bo;n;{}\n");
    s.open(table());
    s.h.type_text("~/semi.csv");
    s.h.key(KeyCode::Down);
    s.h.key(KeyCode::Down);
    s.h.key(KeyCode::Down);
    s.until("the head", |h| h.app.import().unwrap().head().is_some());
    s.says("; semicolon, found in the file");
    // No header line, and the text NULL is NULL.
    s.h.key(KeyCode::Down);
    s.h.keys(" ");
    s.h.key(KeyCode::Down);
    s.h.key(KeyCode::Right);
    s.h.key(KeyCode::Down);
    s.h.type_text("NULL");
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    let i = s.h.app.import().unwrap();
    assert_eq!(i.head().unwrap().rows.len(), 2);
    assert_eq!(i.head().unwrap().rows[0][3], Shown::Null);
    assert_eq!(i.mapping.as_ref().unwrap().pairs().count(), 5, "by place");
}

/// A file that cannot be read says why at once, also when `Enter` on its path was to go on; it is read
/// again only by another key.
#[test]
fn a_file_that_cannot_be_read_says_why_and_is_read_again_by_a_key() {
    let mut s = shop(Lang::En, "unreadable");
    s.open(table());
    s.h.type_text("~/users.csv");
    s.h.key(KeyCode::Enter);
    s.until("the answer", |h| h.app.import().unwrap().form.head.is_some());
    s.says("The file could not be opened:");
    s.file("users.csv", "id,email\n1,a@x\n2\n");
    s.h.key(KeyCode::Enter);
    s.until("the answer", |h| h.app.import().unwrap().form.head.is_some());
    s.says("Line 3: 1 values, where the first line has 2");
    s.file("users.csv", USERS);
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
}

/// A file in an encoding from before Unicode: the error leads to the list of encodings, and the file is
/// read in the one chosen. Another one that cannot read it says so too.
#[test]
fn a_file_that_is_not_utf_8_is_read_in_the_encoding_chosen() {
    let mut s = shop(Lang::En, "charset");
    let text = "id,email,name\n1,a@x,\u{ae40}\u{b098}\n2,b@x,\u{b620}\u{bc29}\n";
    let (bytes, _, lost) = datarig_core::import::CHOICES[0].0.encode(text);
    assert!(!lost);
    std::fs::write(s.home.join("korean.csv"), &bytes).unwrap();
    s.open(table());
    s.h.type_text("~/korean.csv");
    s.h.key(KeyCode::Enter);
    s.until("the head", |h| h.app.import().unwrap().head().is_some());
    s.says("Line 2: not UTF-8 text. Pick the file's encoding, then it is read again.");
    assert_eq!(s.h.app.import().unwrap().focus, Focus_::Field(FileField::Charset));
    let choose = |s: &mut Shop, name: &str| {
        s.h.key(KeyCode::Enter);
        assert_eq!(s.h.overlay_kind(), Some(OverlayKind::Picker));
        s.h.type_text(name);
        s.h.key(KeyCode::Enter);
        s.until("the head", |h| h.app.import().unwrap().head().is_some());
    };
    choose(&mut s, "windows-874");
    s.says("Line 3: bytes that are no text in Windows-874 (TIS-620).");
    choose(&mut s, "korean");
    s.says("\u{ae40}\u{b098}");
    s.h.key(KeyCode::Up);
    s.h.key(KeyCode::Up);
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
    s.check();
    s.says("korean.csv · 36 B · CP949 (EUC-KR)");
    let (_, _, rows) = s.start();
    assert!(taken(&rows).0[0].contains("'\u{b620}\u{bc29}'"));
}

#[test]
fn a_hidden_import_counts_on_and_says_how_it_ended() {
    let mut s = shop(Lang::En, "hidden");
    let id = committing(&mut s, table(), USERS);
    s.h.key(KeyCode::Esc);
    assert!(s.h.overlay_kind().is_none());
    let status = s.h.status(120, 40);
    assert!(status.contains("Importing into shop.users 100%"), "{status}");
    // In a small window too, with the explorer's line of the table under its cursor.
    assert_eq!(s.h.app.focus, Focus::Tree);
    let status = s.h.status(80, 24);
    assert!(status.contains("Import"), "{status}");
    assert!(status.contains("100%"), "{status}");
    // One at a time: the key shows the one that runs.
    s.h.keys("I");
    assert_eq!((s.h.overlay_kind(), s.step()), (Some(OverlayKind::Import), Some(Step::Run)));
    s.h.key(KeyCode::Esc);
    s.db(DbEvent::Imported { id, result: Ok(3) });
    assert!(s.h.overlay_kind().is_none(), "a success does not open by itself");
    s.h.command("import");
    s.says("3 rows of users.csv imported into shop.users");
}

#[test]
fn quitting_asks_and_an_import_that_goes_on_is_stopped() {
    let mut s = shop(Lang::En, "quit");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let (id, _, _rows) = s.start();
    s.h.key(KeyCode::Esc);
    s.h.command("q");
    assert_eq!(s.h.app.overlays.confirm().map(|c| c.action), Some(ConfirmAction::Quit));
    let screen = s.screen();
    assert!(screen.contains("import into shop.users"), "{screen}");
    s.h.keys("y");
    assert!(!s.h.app.quit, "waits for the server's answer");
    let failure = ImportFailure {
        why: DbError::Cancelled.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Nothing,
        lost: false,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    assert!(s.h.app.quit);
}

#[test]
fn a_click_does_what_the_keys_do_but_the_review_takes_its_own_button_only() {
    let mut s = shop(Lang::En, "mouse");
    s.columns(table(), "users.csv", USERS);
    s.check();
    s.screen();
    s.h.seen();
    s.screen();
    let screen = s.screen();
    let (y, line) = screen.lines().enumerate().find(|(_, l)| l.contains("Import 3 rows")).expect("its button");
    let x = line.chars().take_while(|c| *c != 'I').count() as u16;
    s.h.mouse(MouseEventKind::Down(MouseButton::Left), x + 1, y as u16);
    s.h.mouse(MouseEventKind::Up(MouseButton::Left), x + 1, y as u16);
    assert_eq!(s.step(), Some(Step::Run), "{screen}");
}

/// MySQL reads the numbers of a `json` as doubles, and may write the last digit of a long one
/// otherwise: how many, and which, on the review.
#[test]
fn numbers_mysql_may_change_are_named_on_the_review() {
    let mut s = shop(Lang::En, "json");
    let mut t = table();
    t.columns.iter_mut().filter(|c| c.name == "profile").for_each(|c| (c.type_name, c.default) = ("json".into(), None));
    s.h.keys("I");
    let mut facts = facts(t);
    facts.columns[4] = meta("profile", "json", false, true);
    facts.place.format = EditFormat::MySql(datarig_core::driver::MySqlEdit { nowait: true });
    facts.place.dialect = Dialect::MySql(Default::default());
    s.table_is(Ok(facts));
    let text = "id,email,name,profile\n1,a@x,Ann,{}\n2,b@x,Bo,\"{\"\"at\"\": 126.97796919999999}\"\n";
    s.file("json.csv", text);
    s.h.type_text("~/json.csv");
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    s.check();
    assert!(s.h.app.import().unwrap().ready());
    s.says("MySQL may change the last digit of 1 number in a json column:");
    s.says("row 2, profile: 126.97796919999999");
}

/// On the smallest screen the review shows, before any scrolling, every warning, that all rows go in
/// or none, that it commits by itself, and the table; what does not fit is said to be below.
#[test]
fn the_review_shows_what_has_to_be_known_first() {
    for lang in [Lang::En, Lang::Ko] {
        let mut s = shop(lang, &format!("first-{lang:?}"));
        s.columns(table(), "users.csv", USERS);
        s.check();
        let label = |l| s.h.app.i18n.label(l).to_string();
        let first = [
            Label::ImportSequenceStays,
            Label::ImportAllOrNone,
            Label::ImportCommitsItself,
            Label::ImportFactConnection,
            Label::ImportFactTable,
        ]
        .map(label);
        let screen = s.h.screen(80, 24);
        let inside = screen.lines().filter_map(|l| l.split('│').nth(2)).collect::<Vec<_>>().join(" ");
        let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        let at: Vec<Option<usize>> = first.iter().map(|t| words(&inside).find(&words(t))).collect();
        assert!(at.iter().all(Option::is_some) && at.is_sorted(), "{at:?}\n{screen}");
        assert!(screen.contains("datarig / shop.users"), "{screen}");
        assert!(screen.contains('↓'), "more is below:\n{screen}");
    }
}

/// A tab whose open transaction holds the file's write lock would only make the import wait and
/// fail: the review names the tab, and `y` sends nothing until the transaction ended.
#[test]
fn an_import_into_a_file_a_tab_holds_is_not_started() {
    let mut s = shop(Lang::En, "held");
    s.columns(table(), "users.csv", USERS);
    s.h.app.profiles[0].path = Some("/data/shop.db".into());
    let id = s.h.app.profiles[0].id;
    let t = s.h.app.tabs.iter_mut().next().expect("a tab");
    (t.profile, t.exec.file_locked) = (Some(id), true);
    s.check();
    s.says("Tab 1's open transaction holds the file's write lock, so the import can't start");
    s.h.keys("y");
    assert_eq!(s.step(), Some(Step::Check));
    assert!(!s.h.sent().iter().any(|c| matches!(c, DbCommand::Import { .. })));
    s.h.app.tabs.iter_mut().for_each(|t| t.exec.file_locked = false);
    s.start();
}

/// The table cannot be read again after an import: said, and no step is left without a word.
/// The triggers the rows meet in a partition are named with it; one that is off, and the copy of one
/// of the whole table, are not.
#[test]
fn the_review_names_the_triggers_of_the_partitions() {
    let mut s = shop(Lang::En, "partitions");
    s.file("users.csv", USERS);
    s.h.keys("I");
    let one = |name: &str, own: bool, enabled: bool| PartitionTrigger {
        partition: "users_2026".into(),
        name: name.into(),
        own,
        enabled,
        definition: String::new(),
    };
    let partitions = vec![one("stamp", true, true), one("copy", false, true), one("off", true, false)];
    let beside = Beside { partitions, ..Beside::default() };
    s.table_is(Ok(ImportFacts { beside: beside.clone(), ..facts(table()) }));
    s.h.type_text("~/users.csv");
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    s.check();
    let screen = s.h.screen(120, 40);
    assert!(screen.contains("stamp (users_2026)"), "{screen}");
    assert!(!screen.contains("copy (") && !screen.contains("off ("), "{screen}");
    assert_eq!(s.start().1.beside, beside, "what the import is held to");
}

/// A trigger whose text the server hides from the user is named, with what is missing to see it.
#[test]
fn the_review_says_that_a_triggers_text_is_hidden() {
    use datarig_core::driver::structure::{Trigger, TriggerEvent, TriggerTiming};
    let one = |name: &str, definition: &str| Trigger {
        name: name.into(),
        timing: TriggerTiming::Before,
        events: vec![TriggerEvent::Insert],
        for_each_row: true,
        function: String::new(),
        enabled: true,
        update_columns: Vec::new(),
        condition: None,
        definition: definition.into(),
    };
    for lang in [Lang::En, Lang::Ko] {
        let mut s = shop(lang, "hidden-trigger");
        s.file("users.csv", USERS);
        s.h.keys("I");
        let mut t = table();
        t.triggers = vec![one("seen", "CREATE TRIGGER seen"), one("stamp", "")];
        s.table_is(Ok(facts(t)));
        s.h.type_text("~/users.csv");
        s.h.key(KeyCode::Enter);
        s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
        s.check();
        let screen = s.h.screen(120, 40);
        let said = I18n::new(lang).msg(&Msg::ImportTriggerTextHidden { name: "stamp".into() }).to_string();
        assert!(said.contains("TRIGGER") && screen.contains(&format!("seen, {said}")), "{screen}");
    }
}

#[test]
fn a_table_that_cannot_be_read_again_says_so() {
    let mut s = shop(Lang::En, "again");
    let id = committing(&mut s, table(), USERS);
    let failure = ImportFailure {
        why: ImportError::TableChanged,
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Nothing,
        lost: false,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.h.key(KeyCode::Tab);
    s.h.key(KeyCode::Enter);
    s.h.key(KeyCode::Enter);
    s.table_is(Err(DbError::Server(server("relation does not exist"))));
    assert_eq!(s.step(), Some(Step::File));
    s.says("relation does not exist");
}

/// The screens of the steps, English as snapshots and Korean against the catalogue.
fn screens(lang: Lang) {
    let mut n = 0;
    let mut shot = |s: &mut Shop, name: &str| {
        n += 1;
        for (w, h) in [(120, 40), (80, 24)] {
            let full = format!("import_{name}_{w}x{h}");
            let home = s.home.display().to_string();
            if lang == Lang::En {
                remember_english(&format!("import_{name}_en_{w}x{h}"), s.h.draw(w, h).backend().buffer());
                insta::assert_snapshot!(full, s.h.screen(w, h).replace(&home, "~"));
            } else {
                let code = format!("{lang:?}").to_lowercase();
                check_localized(&format!("import_{name}_{code}_{w}x{h}"), lang, s.h.draw(w, h).backend().buffer());
            }
        }
    };
    let tag = format!("screens-{}", format!("{lang:?}").to_lowercase());
    let mut s = shop(lang, &tag);
    s.file("users.csv", USERS);
    s.open(table());
    s.h.type_text("~/users.csv");
    s.h.key(KeyCode::Down);
    s.until("the head", |h| h.app.import().unwrap().head().is_some());
    shot(&mut s, "file");
    s.h.key(KeyCode::Up);
    s.h.key(KeyCode::Enter);
    shot(&mut s, "columns");
    s.check();
    shot(&mut s, "review");
    let (id, _, rows) = s.start();
    assert!(taken(&rows).1.is_some());
    commits(&mut s, id, &rows);
    shot(&mut s, "commit");
    let failure = ImportFailure {
        why: DbError::Closed.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Unknown,
        lost: true,
    };
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.h.advance(Duration::from_secs(10));
    s.h.app.transient = None;
    shot(&mut s, "unknown");
    let _ = std::fs::remove_dir_all(&s.home);

    let mut s = shop(lang, &format!("{tag}-bad"));
    s.columns(table(), "bad.csv", "id,email,name\n1,a@x,Ann\nx1,,Bo\n3,c@x,Cy\n99999999999999999999,d@x,Di\n");
    s.check();
    shot(&mut s, "problems");
    let _ = std::fs::remove_dir_all(&s.home);

    let mut s = shop(lang, &format!("{tag}-twice"));
    let mut keyed = table();
    keyed.indexes.retain(|i| i.primary);
    keyed.indexes[0].key_columns = vec![Some("id".into()), Some("email".into())];
    s.columns(keyed, "twice.csv", "id,email,name\n1,a@x,Ann\n2,a@x,Bo\n1,a@x,Cy\n");
    s.check();
    shot(&mut s, "twice");
    assert_eq!(n, 7);
}

#[test]
fn the_screens_fit_in_english() {
    screens(Lang::En);
}

#[test]
fn the_screens_fit_in_korean() {
    screens(Lang::Ko);
}

#[test]
fn the_screens_fit_in_japanese() {
    screens(Lang::En);
    screens(Lang::Ja);
}

/// [`table`] with no column but `id` that a row must fill.
fn loose() -> TableStructure {
    let mut s = table();
    s.columns.iter_mut().skip(1).for_each(|c| c.not_null = false);
    s
}

/// Objects as `many` rows of `users`: every third lacks `name`, the last has `more` before its end.
fn objects(many: usize, more: &str) -> String {
    let one = |i: usize| {
        let name = if i.is_multiple_of(3) { String::new() } else { format!(", \"name\": \"Ann {i}\"") };
        let more = if i == many { more } else { "" };
        format!(
            "{{\"id\": {i}, \"email\": \"{i}@x\"{name}, \"nickname\": null, \"profile\": {{\"k\": [{i}, 1.50]}}{more}}}"
        )
    };
    format!("[{}]", (1..=many).map(one).collect::<Vec<_>>().join(", "))
}

/// A JSON file goes through the same steps: its keys are the columns, a key that a row lacks gives the
/// table's default, and the review says how many do before `y`.
#[test]
fn a_json_file_goes_through_the_steps() {
    let mut s = shop(Lang::En, "json");
    s.columns(loose(), "users.json", &objects(7, ""));
    assert_eq!(s.h.app.import().unwrap().form.fields(), [FileField::Path, FileField::Format, FileField::Charset]);
    s.says("name text name Ann 1");
    s.says("{\"k\": [1, 1.50]}");
    s.check();
    s.says("2 rows lack the key \"name\" and get NULL");
    s.says("7 rows are ready");
    let (_, plan, rows) = s.start();
    assert_eq!(plan.filled, [0, 1, 2, 3, 4]);
    let (statements, end) = taken(&rows);
    assert_eq!(end, Some(7));
    assert!(
        statements[0].contains(
            "('2', '2@x', 'Ann 2', NULL, '{\"k\": [2, 1.50]}'), ('3', '3@x', DEFAULT, NULL, '{\"k\": [3, 1.50]}')"
        ),
        "{statements:?}"
    );
}

/// The end of the name says what a file is, until it is chosen; a file of another end is looked at anew.
#[test]
fn the_format_is_that_of_the_name_unless_it_is_chosen() {
    let mut s = shop(Lang::En, "format");
    s.file("a.txt", "{\"id\":1}\n{\"id\":2}\n");
    s.open(loose());
    s.h.type_text("~/a.txt");
    let json = |s: &Shop| s.h.app.import().unwrap().form.json();
    assert!(!json(&s));
    s.h.key(KeyCode::Down);
    assert_eq!(s.h.app.import().unwrap().focus, Focus_::Field(FileField::Format));
    s.h.key(KeyCode::Right);
    assert!(json(&s));
    s.until("its start", |h| h.app.import().unwrap().head().is_some_and(|h| h.rows.len() == 2));
    s.says("Format JSON ▾ an object on each line");
    s.h.key(KeyCode::Up);
    s.h.type_text(".csv");
    assert!(!json(&s));
    (0..8).for_each(|_| s.h.key(KeyCode::Backspace));
    s.h.type_text(".NDJSON");
    assert!(json(&s));
}

/// A key that no object of the start has: every row is read, then all of them are there to choose, what was
/// chosen before stays, and one named like a column goes there.
#[test]
fn a_key_that_turns_up_late_is_shown_before_anything_is_written() {
    let mut s = shop(Lang::En, "late");
    let file = (1..=150)
        .map(|i| match i {
            120 => "{\"id\":120,\"email\":\"e\",\"other\":1,\"nickname\":\"nick\",\"name\":\"n\"}\n".to_string(),
            _ => format!("{{\"id\":{i},\"email\":\"e\"}}\n"),
        })
        .collect::<String>();
    s.columns(loose(), "late.jsonl", &file);
    // `email` is taken out by hand.
    s.h.key(KeyCode::BackTab);
    s.h.key(KeyCode::Down);
    s.h.key(KeyCode::Char(' '));
    assert_eq!(s.h.app.import().unwrap().mapping.as_ref().unwrap().from(1), None);
    s.focus_check();
    s.h.key(KeyCode::Enter);
    s.until("the columns again", |h| h.app.import().unwrap().step == Step::Columns);
    s.says("3 more keys turned up, the first in row 120: other, nickname, name. Choose where they go, or leave");
    let i = s.h.app.import().unwrap();
    let m = i.mapping.as_ref().unwrap();
    assert_eq!([0, 1, 2, 3, 4].map(|c| m.from(c)), [Some(0), None, Some(4), Some(3), None]);
    s.focus_check();
    s.check();
    assert!(s.h.app.import().unwrap().ready());
    s.says("149 rows lack the key \"name\" and get NULL");
}

/// A file that is no JSON says the row and the character: it may be one line.
#[test]
fn an_error_in_a_json_file_has_its_place() {
    let mut s = shop(Lang::En, "syntax");
    let file = objects(300, "").replace("\"200@x\"", "200@x");
    s.columns(loose(), "one.json", &file);
    s.h.key(KeyCode::Enter);
    s.until("the check", |h| {
        !matches!(h.app.import().unwrap().check, None | Some(datarig_tui::app::import::Check::Reading { .. }))
    });
    s.says("Nothing was written.");
    s.says("Row 200, line 1, character");
    s.says("this is not JSON");
    // The file around the place, and a mark under it.
    let screen = s.h.screen(120, 40);
    let lines: Vec<&str> = screen.lines().collect();
    let at = lines.iter().position(|l| l.contains(r#"": 200, "email": 200@x, "name": "Ann 200"#)).expect(&screen);
    let column = |l: &str, c: char| l.chars().position(|x| x == c);
    assert_eq!(column(lines[at], '@'), column(lines[at + 1], '^'), "{screen}");
}

/// A file whose rows each have keys of their own: the first few are named, and how many there are. They may
/// all be left out.
#[test]
fn very_many_late_keys_are_counted() {
    let mut s = shop(Lang::En, "many-late");
    let file = (1..=1_100)
        .map(|i| match i {
            101.. => format!("{{\"id\":{i},\"email\":\"e{i}\",\"key {i} \\n{}\":1}}\n", "x".repeat(60)),
            _ => format!("{{\"id\":{i},\"email\":\"e{i}\"}}\n"),
        })
        .collect::<String>();
    s.columns(loose(), "many.jsonl", &file);
    s.h.key(KeyCode::Enter);
    s.until("the columns again", |h| h.app.import().unwrap().step == Step::Columns);
    s.says("1,000 more keys turned up, the first in row 101: key 101 \\nx");
    let screen = s.h.screen(80, 24);
    assert!(screen.contains("key 104") && !screen.contains("key 105 \\nx"), "{screen}");
    s.says("Choose where they go, or leave them out, then check again.");
    s.focus_check();
    s.check();
    assert!(s.h.app.import().unwrap().ready());
}

/// The review names the first few of the keys that rows lack, each with what the table gives: its default,
/// or NULL; then how many more there are.
#[test]
fn the_review_says_what_rows_without_a_key_get() {
    let mut s = shop(Lang::En, "lacking");
    let mut t = loose();
    t.columns[2].default = Some("now()".into());
    s.columns(t, "lack.jsonl", "{\"id\":1,\"email\":\"e\",\"name\":\"n\",\"nickname\":\"k\"}\n{\"id\":2}\n");
    s.check();
    s.says("1 row lacks the key \"email\" and gets NULL");
    s.says("1 row lacks the key \"name\" and gets the default now()");

    let mut s = shop(Lang::En, "lacking-many");
    let mut t = loose();
    for name in ["a", "b", "c"] {
        let more = datarig_core::driver::structure::StructureColumn { name: name.into(), ..t.columns[3].clone() };
        t.columns.push(more);
    }
    let all = "{\"id\":1,\"email\":\"e\",\"name\":\"n\",\"nickname\":\"k\",\"a\":\"\",\"b\":\"\",\"c\":\"\"}";
    s.columns(t, "lack.jsonl", &format!("{all}\n{{\"id\":2}}\n"));
    s.check();
    s.says("1 row lacks the key \"a\" and gets NULL");
    s.says("Rows lack 2 more keys.");
    // These come further down.
    let mut seen = String::new();
    for _ in 0..20 {
        seen += &s.h.screen(80, 24);
        s.h.keys("j");
    }
    assert!(["b", "c"].iter().all(|k| seen.contains(&format!("1 row lacks the key \"{k}\" and gets NULL"))), "{seen}");
}

/// What an unknown commit is asked by is what was sent: a number of a JSON file is no text.
#[test]
fn an_unknown_commit_is_asked_with_the_value_that_was_sent() {
    let mut s = shop(Lang::En, "json-unknown");
    s.columns(loose(), "users.jsonl", "{\"name\":\"x\",\"id\":1.0}\n");
    s.check();
    let (id, ..) = s.start();
    let failure = ImportFailure {
        why: DbError::Closed.into(),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Unknown,
        lost: true,
    };
    s.db(DbEvent::ImportCommitting { id, mark: None });
    s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    s.says("\"id\" OPERATOR(pg_catalog.=) '1'");
}

/// The screens of a JSON file: its format, the columns with keys that rows lack, a key that turns up late, an
/// error in an array on one line, and the review.
fn json_screens(lang: Lang) {
    let shot = |s: &mut Shop, name: &str| {
        s.h.app.transient = None;
        for (w, h) in [(120, 40), (80, 24)] {
            let home = s.home.display().to_string();
            if lang == Lang::En {
                remember_english(&format!("import_json_{name}_en_{w}x{h}"), s.h.draw(w, h).backend().buffer());
                insta::assert_snapshot!(format!("import_json_{name}_{w}x{h}"), s.h.screen(w, h).replace(&home, "~"));
            } else {
                let code = format!("{lang:?}").to_lowercase();
                check_localized(&format!("import_json_{name}_{code}_{w}x{h}"), lang, s.h.draw(w, h).backend().buffer());
            }
        }
    };
    let tag = format!("json-{}", format!("{lang:?}").to_lowercase());
    let mut s = shop(lang, &tag);
    s.file("users.json", &objects(150, ", \"plan\": \"pro\", \"seats\": 3"));
    s.open(loose());
    s.h.type_text("~/users.json");
    s.h.key(KeyCode::Down);
    s.until("the head", |h| h.app.import().unwrap().head().is_some());
    shot(&mut s, "format");
    s.h.key(KeyCode::Up);
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    shot(&mut s, "columns");
    s.h.key(KeyCode::Enter);
    s.until("the columns again", |h| h.app.import().unwrap().error.is_some());
    shot(&mut s, "late_key");
    s.focus_check();
    s.check();
    shot(&mut s, "review");
    let _ = std::fs::remove_dir_all(&s.home);

    let mut s = shop(lang, &format!("{tag}-bad"));
    s.columns(loose(), "one-line.json", &objects(300, "").replace("\"200@x\"", "200@x"));
    s.h.key(KeyCode::Enter);
    s.until("the check", |h| {
        !matches!(h.app.import().unwrap().check, None | Some(datarig_tui::app::import::Check::Reading { .. }))
    });
    shot(&mut s, "error");
    let _ = std::fs::remove_dir_all(&s.home);
}

#[test]
fn the_screens_of_a_json_file_fit_in_english() {
    json_screens(Lang::En);
}

#[test]
fn the_screens_of_a_json_file_fit_in_korean() {
    json_screens(Lang::Ko);
}

#[test]
fn the_screens_of_a_json_file_fit_in_japanese() {
    json_screens(Lang::En);
    json_screens(Lang::Ja);
}

/// Two rows with the same key are found before anything is written, and both are named: of a key of one column and
/// of one of two.
#[test]
fn a_key_that_is_twice_in_the_file_names_both_rows() {
    let mut s = shop(Lang::En, "twice");
    let mut keyed = table();
    keyed.indexes.retain(|i| i.primary);
    let mut both = keyed.indexes[0].clone();
    (both.name, both.primary) = ("users_name".into(), false);
    both.key_columns = vec![Some("name".into()), Some("nickname".into())];
    keyed.indexes.push(both);
    let text = "id,email,name,nickname\n1,a@x,Ann,an\n2,b@x,\"B\no\",bo\n3,x@x,Ann,ann\n01,c@x,Cy,cc\n5,d@x,Ann,an\n";
    s.columns(keyed, "twice.csv", text);
    s.check();
    let i = s.h.app.import().unwrap();
    assert_eq!((i.checked().unwrap().found.problem_count, i.ready()), (2, false));
    s.says("Nothing was written. 2 problems were found:");
    s.says("row 1, line 2, has the same key");
    s.says("5 7 name, nickname Ann, an row 1, line 2, has the same key");
    let clip = FakeClipboard::attach(&mut s.h, false, &[]);
    s.h.keys("c");
    let copied = clip.last().unwrap();
    assert!(
        copied.starts_with(
            "4\t6\tid\t01\trow 1, line 2, has the same key\n5\t7\tname, nickname\tAnn, an\trow 1, line 2,"
        ),
        "{copied}"
    );
    s.h.keys("y");
    assert_eq!(s.step(), Some(Step::Check));
    assert!(s.h.sent().is_empty());
}

/// A file with more keys than are compared says so on the review.
#[test]
fn keys_that_were_not_compared_are_said_on_the_review() {
    let mut s = shop(Lang::En, "many-keys");
    s.columns(table(), "users.csv", USERS);
    s.check();
    let words = "Keys that are twice in the file were not looked for: it has too many rows.";
    assert!(!s.screen().contains(words));
    let Some(Check::Done(checked)) = &mut s.h.app.import_mut().unwrap().check else { panic!() };
    std::sync::Arc::get_mut(checked).unwrap().found.keys_left_out = true;
    s.says(words);
}

/// A trigger for `INSERT` may give the rows other keys: the file is not refused for them.
#[test]
fn a_table_with_a_trigger_takes_a_key_that_is_twice_in_the_file() {
    let mut s = shop(Lang::En, "twice-trigger");
    let mut fires = users_structure();
    fires.triggers.iter_mut().for_each(|t| t.enabled = true);
    s.columns(fires, "twice.csv", "id,email,name\n1,a@x,Ann\n1,b@x,Bo\n");
    s.check();
    assert!(s.h.app.import().unwrap().ready());
}

/// The key on `id` of `shop.users`, which is of structure `t`.
fn by_id(t: &TableStructure) -> KeyToAsk {
    let (f, sql) = (facts(t.clone()), format(EditFormat::Postgres));
    let table = datarig_core::edit::TableRef { schema: "shop".into(), name: "users".into() };
    let target = Target::new(table, t, &f.columns, &*sql).unwrap();
    let keys = target.keys_to_ask(t, &f.beside, &[0, 1, 2, 3], &*sql);
    keys.into_iter().find(|k| k.columns == Ok(vec![0])).expect("a key on id")
}

impl Shop {
    /// The check starts, for an import that leaves out the rows whose `id` is there: its id, its plan and its questions.
    fn asks(&mut self, name: &str, text: &str) -> (u64, Box<ImportPlan>, KeyQuestions) {
        self.columns(table(), name, text);
        self.h.app.import_leave_out(Some(by_id(&table())));
        self.h.key(KeyCode::Enter);
        assert_eq!(self.step(), Some(Step::Check));
        self.sent("the questions", |c| match c {
            DbCommand::AskKeys { id, plan, questions } => Some((id, plan, questions)),
            _ => None,
        })
    }

    /// The file is checked, and those of its rows are there that `there` says, by their numbers.
    fn check_beside(&mut self, name: &str, text: &str, there: &dyn Fn(u64) -> bool) {
        let (id, plan, questions) = self.asks(name, text);
        assert_eq!(plan.key, Some(by_id(&table())));
        let start = Instant::now();
        let mut row = 0;
        while let Some(q) = questions.next_blocking(|| start.elapsed() > WAIT) {
            let rows = q.rows.sql.iter().map(|s| s.matches("EXISTS").count()).sum::<usize>();
            let said = (0..rows).map(|_| {
                row += 1;
                if there(row) { 't' } else { 'f' }
            });
            q.answered(&[vec![Some("0".into()), Some(said.collect())]]).unwrap();
        }
        self.db(DbEvent::KeysAsked { id, result: Ok(()) });
        self.until("the check", |h| h.app.import().unwrap().checked().is_some());
    }
}

/// What an import that leaves rows out gives the session: a letter for each batch, and the statements.
fn asked_and_sent(rows: &ImportRows) -> (String, Vec<String>, Option<u64>) {
    let (mut order, mut statements) = (String::new(), Vec::new());
    let start = Instant::now();
    loop {
        match rows.next_blocking(|| start.elapsed() > WAIT) {
            Some(ImportBatch::Asked(_)) => order.push('?'),
            Some(ImportBatch::Rows(s)) => {
                order.push('+');
                statements.push(s.sql);
            }
            Some(ImportBatch::End { rows }) => return (order, statements, Some(rows)),
            None => return (order, statements, None),
        }
    }
}

/// The rows that are in the table are left out wherever they are in the file, and the others go in, each after it was
/// asked for again; the end says all rows of the file.
#[test]
fn the_rows_that_are_there_are_left_out() {
    let into = r#"INSERT INTO "shop"."users" ("id", "email", "name", "nickname") VALUES "#;
    let all = ["('1', 'a@x', 'Ann', NULL)", "('2', 'b@x', 'Bo', '')", "('3', 'c@x', 'Cy', 'cc')"];
    for there in [&[1][..], &[2], &[3], &[1, 3], &[]] {
        let mut s = shop(Lang::En, "leaves-out");
        s.check_beside("users.csv", USERS, &|row| there.contains(&row));
        let checked = s.h.app.import().unwrap().checked().unwrap().clone();
        assert_eq!(checked.there.count(), there.len() as u64);
        assert!((1..=3).all(|row| checked.there.has(row) == there.contains(&row)));
        let (id, plan, rows) = s.start();
        assert_eq!(plan.key, Some(by_id(&table())));
        let (order, statements, end) = asked_and_sent(&rows);
        let new: Vec<&str> = (1..).zip(all).filter(|(n, _)| !there.contains(n)).map(|(_, r)| r).collect();
        assert_eq!(statements, [format!("{into}{}", new.join(", "))]);
        assert_eq!((order.as_str(), end), ("?+", Some(3)), "{there:?}");
        commits(&mut s, id, &rows);
        s.db(DbEvent::Imported { id, result: Ok(new.len() as u64) });
        let report = &s.h.app.import().unwrap().ended.as_ref().unwrap().report;
        assert!(matches!(report, Report::Done { rows } if *rows == new.len() as u64));
    }
}

/// Over several questions and statements, both readings ask for the same rows together, and a statement goes only after
/// all its rows were asked for.
#[test]
fn many_rows_are_asked_for_before_they_go_in() {
    let mut text = String::from("id,email,name\n");
    (1..=5_500).for_each(|n| text += &format!("{n},e{n}@x,n{n}\n"));
    let mut s = shop(Lang::En, "many-out");
    // The first 1,500 rows, every third after them, and the last are there.
    let there = |row: u64| row <= 1_500 || row.is_multiple_of(3) || row == 5_500;
    s.check_beside("many.csv", &text, &there);
    let new: Vec<u64> = (1..=5_500).filter(|n| !there(*n)).collect();
    assert_eq!(s.h.app.import().unwrap().checked().unwrap().there.count(), 5_500 - new.len() as u64);
    let (_, _, rows) = s.start();
    let (order, statements, end) = asked_and_sent(&rows);
    assert_eq!(end, Some(5_500));
    let sent: Vec<u64> = statements
        .iter()
        .flat_map(|s| s.split("('").skip(1).map(|r| r.split('\'').next().unwrap().parse().unwrap()).collect::<Vec<_>>())
        .collect();
    assert_eq!(sent, new);
    assert!(order.starts_with("??") && order.matches('?').count() == 6, "{order}");
}

/// The session that is asked ends without every answer: why is said, and nothing can start.
#[test]
fn a_check_whose_rows_are_not_asked_for_says_why() {
    for lost in [false, true] {
        let mut s = shop(Lang::En, "not-asked");
        let (id, _, questions) = s.asks("users.csv", USERS);
        drop(questions);
        if lost {
            s.db(DbEvent::Lost { error: DbError::Closed });
        } else {
            let failure = ImportFailure::before(DbError::Server(server("permission denied for table users")).into());
            s.db(DbEvent::KeysAsked { id, result: Err(Box::new(failure)) });
        }
        s.until("the check", |h| matches!(h.app.import().unwrap().check, Some(Check::Failed(_))));
        s.says("The server did not say which rows are in the table already");
        s.says(if lost { "The connection was lost" } else { "permission denied for table users" });
        s.h.keys("y");
        assert_eq!(s.step(), Some(Step::Check));
        assert!(s.h.sent().is_empty());
    }
}

/// Back at the columns the session that was asked is closed, and the next check asks another one.
#[test]
fn a_check_that_is_left_asks_no_more() {
    let mut s = shop(Lang::En, "left");
    let (_, _, questions) = s.asks("users.csv", USERS);
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
    let asked = s.h.app.import().unwrap().session_now().1;
    drop(questions);
    s.focus_check();
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Check));
    assert_ne!(s.h.app.import().unwrap().session_now().1, asked);
    s.sent("the questions", |c| matches!(c, DbCommand::AskKeys { .. }).then_some(()));
}

/// A row without a value in the key cannot be told from those that are there: it is named, and nothing starts. The
/// columns may not leave the key out either.
#[test]
fn a_key_needs_a_value_in_every_row() {
    let mut s = shop(Lang::En, "no-key");
    let mut t = table();
    t.columns[0].not_null = false;
    t.primary_key = None;
    s.columns(t.clone(), "users.csv", "id,email,name\n1,a@x,Ann\n,b@x,Bo\n");
    s.h.app.import_leave_out(Some(by_id(&t)));
    s.h.key(KeyCode::Enter);
    let (id, questions) = s.sent("the questions", |c| match c {
        DbCommand::AskKeys { id, questions, .. } => Some((id, questions)),
        _ => None,
    });
    assert!(questions.next_blocking(|| false).is_none(), "a file with a problem is not asked for");
    s.db(DbEvent::KeysAsked { id, result: Ok(()) });
    s.until("the check", |h| h.app.import().unwrap().checked().is_some());
    let found = &s.h.app.import().unwrap().checked().unwrap().found;
    let problems: Vec<_> = found.problems.iter().map(|p| (p.row, p.line, p.column)).collect();
    assert_eq!(problems, [(2, 3, Some(0))]);
    s.says("no value for the key by which rows that are there are skipped");

    let mut s = shop(Lang::En, "key-left");
    s.columns(table(), "users.csv", USERS);
    let mut other = by_id(&table());
    other.index = Some("gone".into());
    s.h.app.import_leave_out(Some(other));
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
    s.says(
        "The key by which rows were to be skipped can no longer be used, so a key that is there stops the import again",
    );
    assert_eq!(s.h.app.import().unwrap().by, None);
}

/// The columns of [`table`] with file `users.csv`, the keys on what becomes of a row whose key is there.
fn on_the_key(s: &mut Shop, structure: TableStructure) {
    s.columns(structure, "users.csv", USERS);
    // From the button, back over what lies between.
    s.h.key(KeyCode::BackTab);
    assert_eq!(s.h.app.import().unwrap().focus, Focus_::Key);
}

/// The key is chosen in a row of the second step: a row that is there stops the import unless another is chosen, by the
/// keys, by the arrows or by the mouse.
#[test]
fn the_key_is_chosen_with_the_columns() {
    let by = |s: &Shop| s.h.app.import().unwrap().by.as_ref().map(|k| k.columns.clone().unwrap());
    let mut s = shop(Lang::En, "choose");
    on_the_key(&mut s, table());
    s.says("If a key is there already Stop the import ▾");
    s.says("Enter choose · Tab next · Esc back");
    assert_eq!(by(&s), None);
    s.h.key(KeyCode::Enter);
    for part in ["Stop the import", "Skip the row, by id (primary key)", "Skip the row, by email (unique)"] {
        s.says(part);
    }
    s.h.key(KeyCode::Down);
    s.h.key(KeyCode::Enter);
    assert_eq!(by(&s), Some(vec![0]));
    s.says("If a key is there already Skip the row, by id (primary key) ▾");
    s.h.key(KeyCode::Right);
    s.h.key(KeyCode::Right);
    assert_eq!(by(&s), Some(vec![1]), "the last one");
    s.h.key(KeyCode::Left);
    s.h.key(KeyCode::Left);
    assert_eq!(by(&s), None);
    s.h.key(KeyCode::Right);
    // A key whose column the file does not fill any more is given up, and that is said.
    s.h.keys("k");
    s.h.key(KeyCode::Home);
    s.h.keys(" ");
    assert_eq!(by(&s), None);
    s.says("can no longer be used");
    s.says("If a key is there already Stop the import ▾");
    let screen = s.screen();
    let (y, line) = screen.lines().enumerate().find(|(_, l)| l.contains("If a key is there")).unwrap();
    let x = line.split("If a key").next().unwrap().chars().count();
    s.h.mouse(MouseEventKind::Down(MouseButton::Left), x as u16 + 30, y as u16);
    s.says("Skip the row, by email (unique)");
}

/// Where no key can say which rows are there, the row says why, and there is nothing to choose.
#[test]
fn without_a_key_to_ask_for_the_reason_is_said() {
    type Change = fn(&mut TableStructure);
    let cases: [(Change, &str); 5] = [
        (
            |t| {
                *t = users_structure();
                t.triggers[0].enabled = true;
            },
            "a trigger of the table may change the keys",
        ),
        (|t| t.hidden.push(datarig_core::driver::structure::StructureGroup::Triggers), "triggers are not visible"),
        (|t| t.indexes.clear(), "the table has no unique key"),
        (
            |t| {
                t.indexes.clear();
                t.hidden.push(datarig_core::driver::structure::StructureGroup::Indexes);
            },
            "the table's keys are not visible to this user",
        ),
        (
            |t| t.indexes.iter_mut().for_each(|i| i.predicate = Some("id > 0".into())),
            "the unique key holds for some rows only",
        ),
    ];
    for (change, why) in cases {
        let mut s = shop(Lang::En, "no-choice");
        let mut t = table();
        change(&mut t);
        s.columns(t, "users.csv", USERS);
        s.says(&format!("If a key is there already Stop the import ({}", if why.contains("trig") { "" } else { why }));
        s.says(why);
        s.h.key(KeyCode::BackTab);
        assert_eq!(s.h.app.import().unwrap().focus, Focus_::List);
    }
    let mut s = shop(Lang::En, "not-filled");
    let mut t = table();
    t.indexes.retain(|i| i.primary);
    s.columns(t, "no-id.csv", "email,name\na@x,Ann\n");
    s.says("Stop the import (the file does not fill id, which is in the key)");
}

/// What the review says of the rows that are left out, on the smallest screen without scrolling: how many go in, how many
/// do not, by which key, and that nothing else of them is looked at. Then the report, and the one line of the Messages.
#[test]
fn the_review_and_the_report_say_what_is_left_out() {
    let mut s = shop(Lang::En, "left-out");
    let mut text = String::from("id,email,name,nickname\n");
    (1..=2_000).for_each(|n| text += &format!("{n},e{n}@x,secret{n},\n"));
    s.check_beside("users.csv", &text, &|row| row % 13 == 3);
    let there = (1..=2_000).filter(|n| n % 13 == 3).count();
    let new = datarig_i18n::fmt_count(2_000 - there as u64);
    let words = |screen: String| {
        let line = |l: &str| l.split(['│', '║']).nth(2).unwrap_or_default().trim().to_string();
        screen.lines().map(line).collect::<Vec<_>>().join(" ")
    };
    let small = words(s.h.screen(80, 24));
    for part in [
        &format!("{new} rows go in. {there} rows are skipped: their key (id) is in shop.users already."),
        "Of a skipped row only the key is compared. Its other columns are neither compared nor changed.",
        "If any of them has changed, no row is kept.",
        "A row that another unique key refuses (email) stops the import.",
        &format!("Import {new} rows"),
    ] {
        assert!(small.contains(part), "{part}\n{}", s.h.screen(80, 24));
    }
    s.says(&format!("All {new} rows go in together, or none do."));
    s.says("2,000 rows Skipped by id (primary key) Skipped rows 3 (3), 16 (16), 29 (29)");
    s.says(&format!("NULL {new} values"));
    let (id, _, rows) = s.start();
    assert_eq!(s.h.app.import().unwrap().run.as_ref().unwrap().total, 2_000 - there as u64);
    assert!(asked_and_sent(&rows).2.is_some());
    commits(&mut s, id, &rows);
    s.db(DbEvent::Imported { id, result: Ok(2_000 - there as u64) });
    s.says(&format!("{new} rows of users.csv imported into shop.users"));
    s.says(&format!("{there} rows were skipped: their key (id) was there already."));
    let messages = s.messages();
    let said = format!("{new} rows of users.csv imported into shop.users, {there} skipped");
    assert!(messages.len() == 1 && messages[0].starts_with(&said), "{messages:?}");
}

/// Every row is there: that is said, and nothing can start.
#[test]
fn an_import_whose_rows_are_all_there_does_not_start() {
    let mut s = shop(Lang::En, "all-there");
    s.check_beside("users.csv", USERS, &|_| true);
    s.says("Nothing to import: the keys (id) of all 3 rows are in shop.users already.");
    s.says("Whether the other columns are the same was not looked at.");
    let i = s.h.app.import().unwrap();
    assert!(!i.ready() && i.all_there());
    assert_eq!(s.h.app.import_buttons().len(), 1);
    s.h.keys("y");
    assert_eq!(s.step(), Some(Step::Check));
    assert!(s.h.sent().is_empty());
    s.h.key(KeyCode::Enter);
    assert_eq!(s.step(), Some(Step::Columns));
}

/// The rows that are named fit on one line, each whole; their text is the file's, and no control character is drawn.
#[test]
fn the_rows_left_out_are_named_on_one_line() {
    let mut s = shop(Lang::En, "named");
    let text = "id,email,name\n1,a@x,Ann\n+2,b@x,Bo\n3,c@x,Cy\n";
    s.check_beside("users.csv", text, &|row| row >= 2);
    s.says("Skipped rows 2 (+2), 3 (3) Columns");
    let mut s = shop(Lang::En, "named-long");
    let mut t = table();
    t.indexes.retain(|i| !i.primary);
    s.columns(t.clone(), "users.csv", "id,email,name\n1,\"a\tb\",Ann\n2,b@x,Bo\n");
    let keys = s.h.app.import().unwrap().keys_to_choose();
    s.h.app.import_leave_out(keys.into_iter().next());
    s.h.key(KeyCode::Enter);
    let (id, questions) = s.sent("the questions", |c| match c {
        DbCommand::AskKeys { id, questions, .. } => Some((id, questions)),
        _ => None,
    });
    let q = questions.next_blocking(|| false).unwrap();
    q.answered(&[vec![Some("0".into()), Some("tf".into())]]).unwrap();
    s.db(DbEvent::KeysAsked { id, result: Ok(()) });
    s.until("the check", |h| h.app.import().unwrap().checked().is_some());
    s.says("1 row goes in. 1 row is skipped: its key (email) is in shop.users already.");
    assert!(!s.screen().contains("a\tb"));
}

/// The screens of an import that leaves rows out: the choice, its list, the review, all rows there, and the report.
fn skip_screens(lang: Lang) {
    let shot = |s: &mut Shop, name: &str| {
        s.h.app.transient = None;
        for (w, h) in [(120, 40), (80, 24)] {
            let home = s.home.display().to_string();
            if lang == Lang::En {
                remember_english(&format!("import_skip_{name}_en_{w}x{h}"), s.h.draw(w, h).backend().buffer());
                insta::assert_snapshot!(format!("import_skip_{name}_{w}x{h}"), s.h.screen(w, h).replace(&home, "~"));
            } else {
                let code = format!("{lang:?}").to_lowercase();
                check_localized(&format!("import_skip_{name}_{code}_{w}x{h}"), lang, s.h.draw(w, h).backend().buffer());
            }
        }
    };
    let tag = format!("skip-{}", format!("{lang:?}").to_lowercase());
    let mut s = shop(lang, &tag);
    on_the_key(&mut s, table());
    s.h.key(KeyCode::Enter);
    s.h.key(KeyCode::Down);
    shot(&mut s, "list");
    s.h.key(KeyCode::Enter);
    shot(&mut s, "chosen");
    let _ = std::fs::remove_dir_all(&s.home);

    let mut s = shop(lang, &tag);
    let mut text = String::from("id,email,name,nickname\n");
    (1..=2_000).for_each(|n| text += &format!("{},e{n}@x,Ann {n},\n", n + 4));
    s.check_beside("users.csv", &text, &|row| row % 13 == 3);
    shot(&mut s, "review");
    let (id, _, rows) = s.start();
    assert!(asked_and_sent(&rows).2.is_some());
    commits(&mut s, id, &rows);
    s.db(DbEvent::Imported { id, result: Ok(1_846) });
    s.h.advance(Duration::from_secs(10));
    shot(&mut s, "report");
    let _ = std::fs::remove_dir_all(&s.home);

    let mut s = shop(lang, &tag);
    s.check_beside("users.csv", USERS, &|_| true);
    shot(&mut s, "all_there");
    let _ = std::fs::remove_dir_all(&s.home);

    let mut s = shop(lang, &tag);
    let mut t = users_structure();
    t.triggers[0].enabled = true;
    s.columns(t, "users.csv", USERS);
    shot(&mut s, "no_key");
    let _ = std::fs::remove_dir_all(&s.home);
}

#[test]
fn the_screens_of_rows_left_out_fit_in_english() {
    skip_screens(Lang::En);
}

#[test]
fn the_screens_of_rows_left_out_fit_in_korean() {
    // What the Korean screens are held to is what the English ones show.
    skip_screens(Lang::En);
    skip_screens(Lang::Ko);
}

#[test]
fn the_screens_of_rows_left_out_fit_in_japanese() {
    skip_screens(Lang::En);
    skip_screens(Lang::Ja);
}

/// What became of an import is asked by the first row that was sent, not by one that was there before it; and by none
/// where a partition's trigger may have given it another key.
#[test]
fn what_became_of_it_is_asked_by_a_row_that_was_sent() {
    let unknown = |s: &mut Shop, id: u64| {
        let failure =
            ImportFailure { left: Left::Unknown, lost: true, ..ImportFailure::before(DbError::Closed.into()) };
        s.db(DbEvent::Imported { id, result: Err(Box::new(failure)) });
    };
    let mut s = shop(Lang::En, "sent-first");
    s.check_beside("users.csv", USERS, &|row| row == 1);
    let (id, _, rows) = s.start();
    assert_eq!(asked_and_sent(&rows).2, Some(3));
    assert!(rows.commit().is_ok());
    s.db(DbEvent::ImportCommitting { id, mark: None });
    unknown(&mut s, id);
    s.says(r#"SELECT COUNT(*) FROM "shop"."users" WHERE "id" OPERATOR(pg_catalog.=) '2';"#);

    let mut s = shop(Lang::En, "partition-trigger");
    s.file("users.csv", USERS);
    s.h.keys("I");
    let partition = PartitionTrigger {
        partition: "users_1".into(),
        name: "g".into(),
        own: true,
        enabled: true,
        definition: "CREATE TRIGGER g".into(),
    };
    let beside = Beside { partitions: vec![partition], ..Beside::default() };
    s.table_is(Ok(ImportFacts { beside, ..facts(table()) }));
    s.h.type_text("~/users.csv");
    s.h.key(KeyCode::Enter);
    s.until("the columns", |h| h.app.import().unwrap().step == Step::Columns);
    s.check();
    let (id, _, rows) = s.start();
    assert!(taken(&rows).1.is_some());
    assert!(rows.commit().is_ok());
    s.db(DbEvent::ImportCommitting { id, mark: None });
    unknown(&mut s, id);
    s.says("No query tells which.");
}

/// Rows with a large value each do not wait for their answer in their thousands: a question has as many as are 4 MiB
/// together, in both readings.
#[test]
fn rows_with_large_values_are_asked_for_a_few_at_a_time() {
    let large = "x".repeat(1 << 20);
    let mut text = String::from("id,email,name\n");
    (1..=10).for_each(|n| text += &format!("{n},e{n}@x,{large}\n"));
    let mut s = shop(Lang::En, "large");
    // Rows 1 and 5 are there.
    s.check_beside("large.csv", &text, &|row| row == 1 || row == 5);
    let (_, _, rows) = s.start();
    let start = Instant::now();
    let (mut questions, mut waiting, mut most, mut sent) = (Vec::new(), 0_usize, 0, 0);
    loop {
        match rows.next_blocking(|| start.elapsed() > WAIT) {
            Some(ImportBatch::Asked(asked)) => {
                let n = asked.sql().iter().map(|s| s.matches("EXISTS").count()).sum::<usize>();
                questions.push(n);
                waiting += n;
                most = most.max(waiting);
            }
            Some(ImportBatch::Rows(s)) => {
                sent += s.rows;
                waiting = waiting.saturating_sub(s.rows as usize);
            }
            Some(ImportBatch::End { rows }) => {
                assert_eq!(rows, 10);
                break;
            }
            None => panic!("no end"),
        }
    }
    assert_eq!(questions, [3, 3, 3, 1], "a row is a little over 1 MiB");
    assert_eq!(sent, 8);
    assert!(most <= 6, "{most} rows on their way");
}
