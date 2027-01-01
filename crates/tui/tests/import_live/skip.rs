//! An import that leaves out the rows whose key is in the table already: a row that is not there always goes in, and
//! when that is not certain none does.

use super::run::{Imports, MOST, ROWS, Words, ends, rows, text};
use super::{Conn, TEXTS};
use datarig_core::driver::{
    AskedRows, DbCommand, DbError, DbEvent, EditFormat, ImportError, ImportFailure, ImportPlan, KeyAsker, KeyRow,
    KeyRows, key_channel,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::{Checker, KeyToAsk, Mapping, Row, Statement, Statements, Target};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many rows are asked for at a time.
const AT_ONCE: usize = 1_000;

type Values = Vec<Option<String>>;

/// What goes to the import's session.
#[derive(Clone, Debug)]
pub enum Step {
    Ask(AskedRows),
    Rows(Statement),
}

/// A check that is under way.
struct Asking {
    conn: Conn,
    id: u64,
    asker: KeyAsker,
}

impl Asking {
    /// What the session says to `question`; `None` once it takes none.
    async fn ask(&self, question: KeyRows) -> Option<Vec<bool>> {
        tokio::time::timeout(MOST, self.asker.ask(question)).await.expect("an answer to the question")
    }

    /// The check's one answer; the session ends with it.
    async fn answer(mut self) -> Result<(), ImportFailure> {
        drop(self.asker);
        let mut answer = None;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(60), self.conn.rx.recv()).await.expect("an end") {
            match ev {
                DbEvent::KeysAsked { id, result } if id == self.id && answer.is_none() => {
                    answer = Some(result.map_err(|f| *f));
                }
                DbEvent::KeysAsked { .. } | DbEvent::Lost { .. } => panic!("a second end: {ev:?}"),
                _ => {}
            }
        }
        answer.expect("an answer before the session ends")
    }
}

impl Imports<'_> {
    /// What an import of `rows` into table `name` is held to that leaves out those whose key is there, by the key on
    /// the columns `key`; and the rows by it.
    async fn plan_by(&self, name: &str, key: &[usize], rows: &[Values]) -> (ImportPlan, Vec<KeyRow>) {
        let f = self.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let sql = format(f.place.format);
        let target = Target::new(self.table(name), &f.structure, &f.columns, &*sql).unwrap().beside(&f.beside);
        let mapping = Mapping::by_place(rows[0].len(), &target);
        let filled: Vec<usize> = mapping.pairs().map(|(i, _)| i).collect();
        let keys = target.keys_to_ask(&f.structure, &f.beside, &filled, &*sql);
        let chosen = |k: &KeyToAsk| k.columns.as_deref() == Ok(key);
        let chosen = keys.iter().find(|k| chosen(k)).unwrap_or_else(|| panic!("{name}: {keys:?}")).clone();
        let by_key = |(n, values): (u64, &Values)| {
            let mut c = Checker::new(f.place.dialect, &*sql, &target, &mapping, None).unwrap();
            assert!(c.line(&Row { number: n, line: n, values: values.clone() }).is_some(), "{values:?}");
            let first = c.found.first.unwrap();
            let key = key.iter().map(|k| first.iter().find(|(c, _)| c == k).unwrap().1.clone()).collect();
            KeyRow { row: n, line: n, key }
        };
        let by_key = (1..).zip(rows).map(by_key).collect();
        let plan = ImportPlan { filled, place: f.place, beside: f.beside, target: Arc::new(target), key: Some(chosen) };
        (plan, by_key)
    }

    async fn asking(&self, plan: &ImportPlan) -> Asking {
        self.asking_on(self.session().await, plan)
    }

    fn asking_on(&self, mut conn: Conn, plan: &ImportPlan) -> Asking {
        let (asker, questions) = key_channel();
        conn.id += 1;
        conn.session.send(DbCommand::AskKeys { id: conn.id, plan: Box::new(plan.clone()), questions });
        Asking { id: conn.id, conn, asker }
    }

    /// What a check says of each of `by_key`.
    async fn check(&self, plan: &ImportPlan, by_key: &[KeyRow]) -> Result<Vec<(KeyRows, Vec<bool>)>, ImportFailure> {
        let asking = self.asking(plan).await;
        let mut all = Vec::new();
        for part in by_key.chunks(AT_ONCE) {
            let question = plan.ask(part).expect("a question");
            match asking.ask(question.clone()).await {
                Some(there) => all.push((question, there)),
                None => break,
            }
        }
        asking.answer().await.map(|()| all)
    }

    /// What an import of `rows` sends: each question, then the statements that are full by then.
    fn steps(&self, plan: &ImportPlan, rows: &[Values], said: Vec<(KeyRows, Vec<bool>)>) -> Vec<Step> {
        let sql = format(plan.place.format);
        let mapping = Mapping::by_place(rows[0].len(), &plan.target);
        let mut checker =
            Checker::new(plan.place.dialect, &*sql, &plan.target, &mapping, plan.place.most_bytes).unwrap();
        let mut statements = Statements::new(&checker, &plan.target);
        let (mut steps, mut rows) = (Vec::new(), (1..).zip(rows));
        for (question, there) in said {
            steps.push(Step::Ask(question.told(there.clone()).expect("an answer for each")));
            for there in there {
                let (number, values) = rows.next().unwrap();
                let line = checker.line(&Row { number, line: number, values: values.clone() }).unwrap();
                if !there {
                    steps.extend(statements.push(line).map(Step::Rows));
                }
            }
        }
        steps.extend(statements.end().map(Step::Rows));
        steps
    }

    /// A plan by the first column of table `name`, and what an import of `rows` sends as the table is now.
    async fn checked(&self, name: &str, rows: &[Values]) -> (ImportPlan, Vec<Step>) {
        let (plan, by_key) = self.plan_by(name, &[0], rows).await;
        let said = self.check(&plan, &by_key).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let steps = self.steps(&plan, rows, said);
        (plan, steps)
    }

    async fn go(&self, plan: ImportPlan, steps: &[Step], rows: usize) -> Result<u64, ImportFailure> {
        let mut going = self.start(plan).await;
        for s in steps {
            going.step(s).await;
        }
        going.end(rows as u64).await;
        going.answer().await
    }
}

fn numbers(sql_rows: &[Values]) -> Vec<u64> {
    sql_rows.iter().map(|r| r[0].as_deref().unwrap().parse().unwrap()).collect()
}

/// See the module. `drop_index`: takes the index of this name off this table.
pub async fn leaves_out_what_is_there(
    im: &Imports<'_>,
    w: &Words<'_>,
    drop_index: &(dyn Fn(&str, &str) -> String + Sync),
    prefix: &str,
) {
    ends("an import that leaves rows out", left_out(im, w, drop_index, prefix)).await
}

async fn left_out(im: &Imports<'_>, w: &Words<'_>, drop_index: &(dyn Fn(&str, &str) -> String + Sync), prefix: &str) {
    let file = rows(ROWS);
    let new_table = async |what: &str, there: &[std::ops::RangeInclusive<u64>]| {
        let t = format!("{prefix}{what}");
        im.new_table(&t).await;
        for r in there {
            let values: Vec<String> = r.clone().map(|n| format!("({n}, 'before')")).collect();
            for part in values.chunks(500) {
                im.sql(&format!("INSERT INTO {} (n, v) VALUES {}", im.named(&t), part.join(", "))).await;
            }
        }
        t
    };
    let before =
        async |t: &str| numbers(&im.sql(&format!("SELECT COUNT(*) FROM {} WHERE v = 'before'", im.named(t))).await)[0];

    println!("left out: first, middle, last");
    // The whole first question, some of the next, and the last row.
    let t = new_table("skip", &[1..=1_100, 1_500..=1_500, ROWS..=ROWS]).await;
    let (plan, steps) = im.checked(&t, &file).await;
    let new = ROWS - 1_102;
    assert_eq!(im.go(plan.clone(), &steps, file.len()).await, Ok(new));
    assert_eq!(
        (im.rows_in(&t).await, before(&t).await),
        (ROWS + 1, 1_103),
        "the rows that were there stay as they were"
    );
    // Now every row is there: none goes in, and that is no failure.
    let (plan, steps) = im.checked(&t, &file).await;
    assert!(steps.iter().all(|s| matches!(s, Step::Ask(_))), "a row to send");
    assert_eq!(im.go(plan, &steps, file.len()).await, Ok(0));
    assert_eq!(im.rows_in(&t).await, ROWS + 1);

    println!("another answer than at the check");
    for (gone, row) in [(true, 1_500), (false, 1_600)] {
        let t = new_table(if gone { "gone" } else { "came" }, &[1_500..=1_500]).await;
        let of = im.named(&t);
        let (plan, steps) = im.checked(&t, &file).await;
        im.sql(&match gone {
            true => format!("DELETE FROM {of} WHERE n = {row}"),
            false => format!("INSERT INTO {of} (n, v) VALUES ({row}, 'before')"),
        })
        .await;
        let was = im.rows_in(&t).await;
        let failure = im.go(plan, &steps, file.len()).await.expect_err("another answer");
        assert_eq!(failure.why, ImportError::KeyElse { row, line: row, there: !gone });
        assert_eq!(im.rows_in(&t).await, was, "no row of the file is kept");
    }

    println!("a key that goes while the import runs");
    let t = new_table("during", &[1_500..=1_500]).await;
    let of = im.named(&t);
    let (plan, steps) = im.checked(&t, &file).await;
    let mut going = im.start(plan).await;
    // The transaction is under way, and has read the table.
    let second = steps.iter().skip(1).position(|s| matches!(s, Step::Ask(_))).unwrap() + 1;
    for s in &steps[..second] {
        going.step(s).await;
    }
    going.settled().await;
    let mut other = im.session().await;
    if !w.wait_briefly.is_empty() {
        other.must(w.wait_briefly).await;
    }
    let deleted = other.run(&format!("DELETE FROM {of} WHERE n = 1500")).await;
    assert_eq!(deleted.is_ok(), w.server, "only SQLite's file is held");
    for s in &steps[second..] {
        going.step(s).await;
    }
    going.end(ROWS).await;
    match going.answer().await {
        Ok(new) => assert!(!w.server && new == ROWS - 1, "row 1500 was left out, and is not there"),
        Err(f) => {
            assert_eq!(f.why, ImportError::KeyElse { row: 1_500, line: 1_500, there: false });
            assert_eq!(im.rows_in(&t).await, 1);
        }
    }

    println!("a row that is not committed");
    let t = new_table("open", &[]).await;
    let of = im.named(&t);
    let (plan, by_key) = im.plan_by(&t, &[0], &rows(10)).await;
    let mut other = im.session().await;
    other.must(w.begin).await;
    other.must(&format!("INSERT INTO {of} (n, v) VALUES (5, 'other')")).await;
    match im.check(&plan, &by_key).await {
        Ok(said) => {
            assert_eq!(said[0].1, [false; 10], "a row that may never be there");
            // Nor in the import, which then waits to put it in.
            let steps = im.steps(&plan, &rows(10), said);
            let failure = im.go(plan, &steps, 10).await.expect_err("it waits for the other's row");
            assert!(matches!(failure.why, ImportError::Db(DbError::LockTimeout(_))), "{failure:?}");
        }
        Err(f) => assert!(matches!(f.why, ImportError::Db(DbError::LockTimeout(_))), "{f:?}"),
    }
    other.must("ROLLBACK").await;
    assert_eq!(im.rows_in(&t).await, 1);

    println!("the key's index");
    let t = format!("{prefix}index");
    let of = im.named(&t);
    im.sql(&format!("CREATE TABLE {of} (n int NOT NULL, v varchar(40))")).await;
    let on = if w.server { of.clone() } else { t.clone() };
    let index = format!("{prefix}i");
    im.sql(&format!("CREATE UNIQUE INDEX {index} ON {on} (n)")).await;
    im.sql(&format!("INSERT INTO {of} (n, v) VALUES (0, 'before'), (3, 'before')")).await;
    let ten = rows(10);
    let (plan, steps) = im.checked(&t, &ten).await;
    // MySQL and MariaDB keep the second a table was made in, or an index of it changed.
    let timed = matches!(im.server.format, EditFormat::MySql(_) | EditFormat::MariaDb);
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    im.sql(&drop_index(&of, &index)).await;
    let failure = im.go(plan.clone(), &steps, 10).await.expect_err("no index");
    assert_eq!(failure.why, ImportError::KeyChanged);
    im.sql(&format!("CREATE INDEX {index} ON {on} (n)")).await;
    let failure = im.go(plan.clone(), &steps, 10).await.expect_err("not a unique one");
    assert_eq!(failure.why, ImportError::KeyChanged);
    assert_eq!(im.rows_in(&t).await, 2);
    im.sql(&drop_index(&of, &index)).await;
    im.sql(&format!("CREATE UNIQUE INDEX {index} ON {on} (n)")).await;
    let got = im.go(plan, &steps, 10).await;
    if timed {
        assert_eq!(got.expect_err("made anew").why, ImportError::TableChanged);
        let (plan, steps) = im.checked(&t, &ten).await;
        assert_eq!(im.go(plan, &steps, 10).await, Ok(9), "checked again");
    } else {
        assert_eq!(got, Ok(9), "as it was");
    }

    println!("the table while only questions came");
    let t = new_table("alter", &[1..=1_000]).await;
    let of = im.named(&t);
    let (plan, steps) = im.checked(&t, &file).await;
    let mut going = im.start(plan).await;
    going.step(&steps[0]).await;
    going.settled().await;
    let mut other = im.session().await;
    if !w.wait_briefly.is_empty() {
        other.must(w.wait_briefly).await;
    }
    let altered = other.run(&format!("ALTER TABLE {of} ADD w int")).await;
    assert!(altered.is_err(), "the table changed under the import");
    for s in &steps[1..] {
        going.step(s).await;
    }
    going.end(ROWS).await;
    assert_eq!(going.answer().await, Ok(ROWS - 1_000));

    println!("rows that were not asked for");
    let t = new_table("order", &[1..=1]).await;
    let (plan, steps) = im.checked(&t, &ten).await;
    let [ask @ Step::Ask(_), sent @ Step::Rows(_)] = &steps[..] else { panic!("{steps:?}") };
    for (steps, rows, why) in [
        (vec![sent.clone()], 9, "not asked for"),
        (vec![ask.clone()], 10, "not sent"),
        (vec![ask.clone(), sent.clone(), ask.clone()], 11, "asked for twice"),
        (vec![ask.clone(), sent.clone()], 9, "more than the file has"),
        (vec![ask.clone(), sent.clone(), sent.clone()], 10, "sent twice"),
    ] {
        let failure = im.go(plan.clone(), &steps, rows).await.expect_err(why);
        assert_eq!(failure.why, ImportError::Source, "{why}");
        assert_eq!(im.rows_in(&t).await, 2, "{why}");
    }
    let failure = im.go(ImportPlan { key: None, ..plan.clone() }, &steps, 10).await.expect_err("no key was chosen");
    assert_eq!(failure.why, ImportError::Source);

    println!("cancel");
    // Between two questions, and while the import has only asked.
    let asking = im.asking(&plan).await;
    let (_, by_key) = im.plan_by(&t, &[0], &ten).await;
    assert!(asking.ask(plan.ask(&by_key).unwrap()).await.is_some());
    asking.conn.session.cancel();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(asking.ask(plan.ask(&by_key).unwrap()).await, None);
    let why = asking.answer().await.expect_err("cancelled").why;
    assert_eq!(why, ImportError::Db(DbError::Cancelled));
    let mut going = im.start(plan.clone()).await;
    going.step(ask).await;
    going.settled().await;
    going.conn.session.cancel();
    assert_eq!(going.answer().await.expect_err("cancelled").why, ImportError::Db(DbError::Cancelled));
    assert_eq!(im.rows_in(&t).await, 2);

    println!("held");
    // A table no one can read: the question gives up after its wait, or is cancelled before.
    for cancel in [false, true] {
        let asking = im.asking(&plan).await;
        assert!(asking.ask(plan.ask(&by_key).unwrap()).await.is_some());
        let mut other = im.session().await;
        for sql in (w.hold)(&im.named(&t)) {
            other.must(&sql).await;
        }
        let start = Instant::now();
        let said = asking.ask(plan.ask(&by_key).unwrap());
        let said = if cancel {
            let stop = async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                asking.conn.session.cancel();
            };
            tokio::join!(said, stop).0
        } else {
            said.await
        };
        let waited = start.elapsed();
        other.must(w.let_go).await;
        assert_eq!(said, None);
        let why = asking.answer().await.expect_err("held").why;
        let gave_up = matches!(why, ImportError::Db(DbError::LockTimeout(_) | DbError::Locked));
        // A wait for SQLite's file is not cut short.
        assert!(if cancel && w.server { why == ImportError::Db(DbError::Cancelled) } else { gave_up }, "{why:?}");
        assert!(waited.as_secs() < if cancel && w.server { 4 } else { 15 }, "waited {waited:?}");
    }

    // A session that may not write, or is elsewhere.
    if w.read_only {
        let asking = im.asking_on(im.open(&im.server.cfg, true).await, &plan);
        let why = asking.answer().await.expect_err("read-only").why;
        assert_eq!(why, ImportError::Db(DbError::ReadWriteRefused));
    }
    let mut elsewhere = plan.clone();
    elsewhere.place.database = "another".into();
    let why = im.check(&elsewhere, &by_key).await.expect_err("elsewhere").why;
    assert!(matches!(why, ImportError::Database { .. }), "{why:?}");
}

/// Every text the checks take for a key of each of `types` has an answer, or can be in no row either.
pub async fn every_key_is_answered(im: &Imports<'_>, prefix: &str, types: &[&str]) {
    for (i, ty) in types.iter().enumerate() {
        let name = format!("{prefix}{i}");
        let of = im.named(&name);
        im.sql(&format!("CREATE TABLE {of} (v {ty} NOT NULL PRIMARY KEY)")).await;
        let f = im.facts(&name).await.unwrap_or_else(|e| panic!("{ty}: {e:?}"));
        let sql = format(f.place.format);
        let target = Target::new(TableRef::clone(&im.table(&name)), &f.structure, &f.columns, &*sql).unwrap();
        let fits = |t: &&&str| {
            let mut c = Checker::new(f.place.dialect, &*sql, &target, &Mapping::by_place(1, &target), None).unwrap();
            c.line(&Row { number: 1, line: 1, values: vec![text(t)] }).is_some()
        };
        let all: Vec<Values> = TEXTS.iter().filter(fits).map(|t| vec![text(t)]).collect();
        assert!(!all.is_empty(), "{ty}");
        let (plan, by_key) = im.plan_by(&name, &[0], &all).await;
        let mut refused = 0;
        if im.check(&plan, &by_key).await.is_err() {
            for (row, by_key) in all.iter().zip(&by_key) {
                let by_key = [KeyRow { row: 1, line: 1, ..by_key.clone() }];
                if let Err(why) = im.check(&plan, &by_key).await {
                    refused += 1;
                    let (plain, statements) = im.ready(&name, std::slice::from_ref(row)).await;
                    let got = im.run(plain, &statements).await;
                    assert!(got.is_err(), "{ty}: {row:?} goes in, but is not asked for: {why:?}");
                }
            }
        }
        println!("{ty}: {} texts, {refused} that no row can have", all.len());
        im.sql(&format!("DROP TABLE {of}")).await;
    }
}

/// The right to read table `name` goes after the check (`revoke`, by its `owner`): nothing is asked, and no row goes in.
pub async fn asks_with_the_right_to_read_only(im: &Imports<'_>, owner: &Imports<'_>, name: &str, revoke: &str) {
    owner.new_table(name).await;
    let ten = rows(10);
    let (plan, steps) = im.checked(name, &ten).await;
    let (_, by_key) = im.plan_by(name, &[0], &ten).await;
    owner.sql(revoke).await;
    let failure = im.check(&plan, &by_key).await.expect_err("no right to read");
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    let failure = im.go(plan, &steps, 10).await.expect_err("no right to read");
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    assert_eq!(owner.rows_in(name).await, 1);
}

/// `0` for a column that numbers its rows is the number 0, for the question as for the INSERT.
pub async fn a_zero_is_a_key_like_another(im: &Imports<'_>, name: &str) {
    let of = im.named(name);
    im.sql(&format!("CREATE TABLE {of} (n int NOT NULL AUTO_INCREMENT PRIMARY KEY, v varchar(40))")).await;
    let mut conn = im.session().await;
    conn.must("SET SESSION sql_mode = CONCAT(@@sql_mode, ',NO_AUTO_VALUE_ON_ZERO')").await;
    conn.must(&format!("INSERT INTO {of} (n, v) VALUES (0, 'before'), (5, 'before')")).await;
    let file: Vec<Values> = [0, 5, 7].map(|n| vec![text(n), text("file")]).into();
    let (plan, steps) = im.checked(name, &file).await;
    assert_eq!(im.go(plan, &steps, 3).await, Ok(1));
    let all = im.sql(&format!("SELECT n, v FROM {of} ORDER BY n")).await;
    assert_eq!(all, [[text(0), text("before")], [text(5), text("before")], [text(7), text("file")]]);
    // Without it there, 0 goes in as 0.
    im.sql(&format!("DELETE FROM {of} WHERE n = 0")).await;
    let (plan, steps) = im.checked(name, &file).await;
    assert_eq!(im.go(plan, &steps, 3).await, Ok(1));
    assert_eq!(numbers(&im.sql(&format!("SELECT n FROM {of} ORDER BY n")).await), [0, 5, 7]);
}

/// SQL Server: an index that ignores duplicate keys drops a row without an error. As the chosen key it is asked for like
/// another; as another one it makes the server count less than was sent, and no row is kept.
pub async fn an_index_that_ignores_duplicates(im: &Imports<'_>, name: &str) {
    let of = im.named(name);
    let ignore = "WITH (IGNORE_DUP_KEY = ON)";
    im.sql(&format!("CREATE TABLE {of} (n int NOT NULL PRIMARY KEY {ignore}, v varchar(40) NOT NULL UNIQUE {ignore})"))
        .await;
    im.sql(&format!("INSERT INTO {of} (n, v) VALUES (1, 'a'), (2, 'b')")).await;
    let row = |n: u64, v: &str| vec![text(n), text(v)];
    let (plan, steps) = im.checked(name, &[row(1, "x"), row(3, "c"), row(2, "y"), row(4, "d")]).await;
    assert_eq!(im.go(plan, &steps, 4).await, Ok(2));
    assert_eq!(im.rows_in(name).await, 4);
    let (plan, steps) = im.checked(name, &[row(1, "x"), row(5, "a"), row(6, "e")]).await;
    let failure = im.go(plan, &steps, 3).await.expect_err("a row was dropped");
    assert_eq!(failure.why, ImportError::Rows { sent: 2, answered: 1 });
    assert_eq!(im.rows_in(name).await, 4, "no row of the file is kept");
}
