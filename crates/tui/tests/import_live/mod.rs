//! What the rows of a file become in a real table (#362), shared by the `integration_*` targets of
//! each engine (each includes this file with `#[path]`): whatever value the checks take is there
//! afterwards as the file has it, alone in a statement and among others, and what an export wrote
//! goes back in. The statements are those of the import; the transaction around them is not.

#![allow(dead_code)]

pub mod ask;
pub mod hung;
pub mod json;
pub mod round;
pub mod run;
pub mod skip;

use datarig_core::driver::structure::{RelationKind, TableStructure};
use datarig_core::driver::{
    ColumnMeta, ConnectOptions, DbCommand, DbEvent, Driver, EditFormat, PagingMode, Session, SessionRole, TxRule,
    ValueKind,
};
use datarig_core::edit::{CheckedBy, EditSql, TableColumn, TableRef, format, unsure_numbers};
use datarig_core::import::{Checker, Keys, Line, Mapping, Row, Statement, Statements, Target, TargetColumn, Unfit};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Texts a file may hold, each tried in a column of every type: the ends of the ranges, values with
/// more digits than a type keeps, other ways to write a value, and words of other types.
const TEXTS: &[&str] = &[
    "",
    " ",
    "a",
    "abc",
    "ABC",
    "abc ",
    "abc  ",
    " abc",
    "a,b",
    "b,a",
    "a,a",
    "'",
    "''",
    "a'b",
    "a\"b",
    "\\",
    "a\\b",
    "a\tb",
    "a\nb",
    "a\r\nb",
    "a\0b",
    "\u{e9}",
    "\u{e9}\u{e9}\u{e9}\u{e9}",
    "\u{d55c}\u{ae00}",
    "\u{1f600}",
    "\u{1f600}\u{1f600}\u{1f600}",
    "/*! x */",
    "$1",
    "?",
    "%s",
    "--",
    "NULL",
    "null",
    "default",
    "now",
    "today",
    "infinity",
    "-infinity",
    "NaN",
    "Infinity",
    "-Infinity",
    "inf",
    "Inf",
    "nan",
    "0",
    "-0",
    "+0",
    "0.0",
    "-0.0",
    "1",
    "+1",
    "+0.25",
    "+1.2345",
    "007",
    "08",
    "010",
    "070",
    "-070",
    "-1",
    "2",
    "5",
    " 5",
    "5 ",
    "1.5",
    "1.50",
    ".5",
    "5.",
    "-1.5",
    "1.239",
    "1.2345",
    "1.23456",
    "1.005",
    "1.004",
    "1.0",
    "1.00",
    "1e2",
    "100",
    "100.0",
    "-0.00",
    "0.000001",
    "0.0000010",
    "2.675",
    "1e3",
    "1E-3",
    "1.5e3",
    "1e-7",
    "6.811786198285142e16",
    "1e400",
    "-1e400",
    "1e-400",
    "1,234.5",
    "$1.50",
    "12.34.5",
    "127",
    "128",
    "-128",
    "-129",
    "255",
    "256",
    "32767",
    "32768",
    "-32768",
    "-32769",
    "65535",
    "65536",
    "8388607",
    "8388608",
    "-8388609",
    "16777215",
    "16777216",
    "16777217",
    "2147483647",
    "2147483648",
    "-2147483648",
    "-2147483649",
    "4294967295",
    "4294967296",
    "9007199254740993",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775808",
    "-9223372036854775809",
    "18446744073709551615",
    "18446744073709551616",
    "214748.3647",
    "214748.3648",
    "922337203685477.5807",
    "922337203685477.5808",
    "-922337203685477.5808",
    "12345678901234567890123456789012345678",
    "123456789012345678901234567890123456789",
    "0.1",
    "0.3",
    "0.12345678901234567",
    "0.1234567890123456789",
    "123456.789",
    "99999999.99",
    "100000000.00",
    "3.4028235e38",
    "3.5e38",
    "1.7976931348623157e308",
    "1.8e308",
    "5e-324",
    "1e-45",
    "0x",
    "0x4",
    "0x41",
    "\\x",
    "\\x41",
    "0xAB",
    "0xab",
    "0XAB",
    "0x4142",
    "0x414243",
    "0x41424344",
    "0x4142434445",
    "0x41424300",
    "b'101'",
    "b'00000101'",
    "b'1'",
    "101",
    "B'1'",
    "true",
    "TRUE",
    "True",
    "t",
    "T",
    "f",
    "false",
    "FALSE",
    "yes",
    "on",
    "y",
    "1901",
    "1900",
    "2155",
    "2156",
    "70",
    "00",
    "0000",
    "+821012345678",
    "1e300",
    "2026",
    "2026-01-02",
    "2026-1-2",
    "2026-02-30",
    "2024-02-29",
    "2023-02-29",
    "0001-01-01",
    "0000-00-00",
    "2026-00-10",
    "9999-12-31",
    "10000-01-01",
    "01/02/2026",
    "20260102",
    "2026-01-02 00:00:00",
    "2026-01-02 03:04:05",
    "2026-01-02T03:04:05",
    "2026-01-02t03:04:05",
    "2026-01-02T03:04:05Z",
    "2026-01-02 03:04:05z",
    "2026-01-02 03:04:05+09",
    "2026-01-02T03:04:05+09:00",
    "2026-01-02 03:04:05 +09:00",
    "2026-01-02 03:04:05-03:30",
    "2026-01-02 03:04:05+15:00",
    "2026-01-02 03:04:05+0900",
    "2026-01-02 03:04:05 KST",
    "2026-01-02 03:04:05.1",
    "2026-01-02 03:04:05.100000000",
    "2026-01-02 03:04:05.003",
    "2026-01-02 03:04:05.123",
    "2026-01-02 03:04:05.123456",
    "2026-01-02 03:04:05.1234567",
    "2026-01-02 03:04:05.999",
    "2026-01-02 03:04:59.6",
    "2026-01-02 23:59:59.9999995",
    "2026-01-02 24:00:00",
    "2026-01-02 23:59:60",
    "2026-01-02 03:04",
    "2026-01-02 03:04:00",
    "1752-12-31 00:00:00",
    "1753-01-01 00:00:00",
    "1899-12-31 00:00:00",
    "1900-01-01 00:00:00",
    "2079-06-06 23:59:00",
    "2079-06-07 00:00:00",
    "9999-12-31 23:59:59",
    "9999-12-31 23:59:59.999",
    "1969-12-31 23:59:59",
    "1970-01-01 00:00:01",
    "2038-01-19 03:14:07",
    "2038-01-19 03:14:08",
    "0044-03-15 BC",
    "03:04:05",
    "3:4:5",
    "03:04",
    "03:04:05.5",
    "03:04:05.1234567",
    "23:59:59.9999999",
    "24:00:00",
    "25:00:00",
    "838:59:59",
    "839:00:00",
    "-01:00:00",
    "1 10:00:00",
    "03:04:05+09",
    "03:04:05Z",
    "03:04:05-03:30",
    "1 day",
    "1 mon",
    "P1D",
    "{}",
    "{1,2}",
    "{a}",
    "[1,2)",
    "[]",
    "[1, 2.5, \"x\"]",
    "{\"a\": 1}",
    "{\"a\":1,\"a\":2}",
    "{\"b\":1,\"a\":[true,null,1e2]}",
    "{a:1}",
    "[1,]",
    "\"x\"",
    "[0.1, 123456789012345678901234567890]",
    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
    "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11",
    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11x",
    "{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}",
    "a0eebc999c0b4ef8bb6d6bb9bd380a11",
    "::1",
    "10.0.0.1",
    "10.0.0.1/8",
    "<a/>",
    "<a  b='1'></a>",
];

/// Texts that one collation takes for the same and another does not.
pub const ALIKE: &[&str] = &[
    "ss",
    "SS",
    "\u{df}",
    "ae",
    "\u{e6}",
    "e",
    "E",
    "\u{e9}",
    "e\u{301}",
    "a-b",
    "ab",
    "a'b",
    "\u{fb01}",
    "fi",
    "\u{ac00}",
    "\u{1100}\u{1161}",
    "\u{ff41}",
    "a",
    "\u{3042}",
    "\u{30a2}",
    "\u{1f600}",
    "\u{1f601}",
];

/// A server and the engine's own names for what the tests need of it.
pub struct Server<'a> {
    pub driver: &'a dyn Driver,
    pub cfg: ConnectionConfig,
    pub format: EditFormat,
    /// The dialect of the session after `start` ran.
    pub d: Dialect,
    /// The schema the tables are made in (as the catalogue names it).
    pub schema: &'a str,
    /// MySQL's and MariaDB's `FLOAT`.
    pub single_is_shown_short: bool,
    /// Statements the session runs first.
    pub start: &'a [&'a str],
}

pub type Rows = Vec<Vec<Option<String>>>;

pub struct Conn {
    pub session: Session,
    rx: UnboundedReceiver<DbEvent>,
    id: u64,
}

impl Conn {
    async fn open(s: &Server<'_>, role: SessionRole) -> Self {
        Self::open_with(s.driver, &s.cfg, role, ConnectOptions::new(5_000, role, "it-import")).await
    }

    async fn open_with(driver: &dyn Driver, cfg: &ConnectionConfig, role: SessionRole, opts: ConnectOptions) -> Self {
        let (events, rx) = unbounded_channel();
        let session = driver.connect(cfg, role, opts, events);
        let mut c = Self { session, rx, id: 0 };
        loop {
            match c.next().await {
                DbEvent::Connected => return c,
                DbEvent::ConnectFailed { error, .. } => panic!("connect: {error:?}"),
                _ => {}
            }
        }
    }

    async fn next(&mut self) -> DbEvent {
        tokio::time::timeout(Duration::from_secs(60), self.rx.recv()).await.expect("in time").expect("an event")
    }

    /// Sends `sql` and does not wait for it.
    fn begin(&mut self, sql: &str) -> u64 {
        self.id += 1;
        let (id, statements) = (self.id, vec![sql.to_string()]);
        let (paging, tx) = (PagingMode::Hold, TxRule::Auto);
        self.session.send(DbCommand::Execute { id, statements, paging, tx, max_rows: None });
        id
    }

    /// The columns and the rows of `sql`, all of them on one page, or the server's words.
    pub async fn run(&mut self, sql: &str) -> Result<(Vec<ColumnMeta>, Rows), String> {
        let id = self.begin(sql);
        loop {
            match self.next().await {
                DbEvent::Page { id: i, columns, rows, more, .. } if i == id => {
                    assert!(!more, "more rows than a page: {sql:.200}");
                    return Ok((columns.unwrap_or_default(), rows));
                }
                DbEvent::Done { id: i, .. } if i == id => return Ok(Default::default()),
                DbEvent::Failed { id: i, error, .. } if i == id => return Err(format!("{error:?}")),
                _ => {}
            }
        }
    }

    pub async fn must(&mut self, sql: &str) -> Rows {
        self.run(sql).await.unwrap_or_else(|e| panic!("{sql:.300}: {e}")).1
    }

    async fn structure(&mut self, t: &TableRef) -> TableStructure {
        self.session.send(DbCommand::LoadStructure { schema: t.schema.clone(), table: t.name.clone() });
        loop {
            if let DbEvent::Structure { result, .. } = self.next().await {
                return *result.unwrap_or_else(|e| panic!("the structure of {t:?}: {e:?}"));
            }
        }
    }
}

/// The two sessions the tests use, and the engine's SQL.
pub struct Live<'a> {
    server: Server<'a>,
    query: Conn,
    meta: Conn,
    sql: Box<dyn EditSql>,
}

impl<'a> Live<'a> {
    pub async fn open(server: Server<'a>) -> Live<'a> {
        let (mut query, meta) =
            (Conn::open(&server, SessionRole::Query).await, Conn::open(&server, SessionRole::Meta).await);
        for sql in server.start {
            query.must(sql).await;
        }
        let sql = format(server.format);
        Live { server, query, meta, sql }
    }

    pub async fn run(&mut self, sql: &str) -> Rows {
        self.query.must(sql).await
    }

    pub fn dialect(&self) -> Dialect {
        self.server.d
    }

    /// Column `at` of table `name`, as the checks see it.
    pub async fn column(&mut self, name: &str, at: usize) -> TableColumn {
        let t = self.table(name);
        self.import_into(t).await.columns.swap_remove(at).column
    }

    fn table(&self, name: &str) -> TableRef {
        TableRef { schema: self.server.schema.into(), name: name.into() }
    }

    /// A new table `name` of a number `n` and a column `v` of type `ty`, as the import sees it.
    async fn target(&mut self, name: &str, ty: &str) -> Target {
        let t = self.table(name);
        self.query.must(&format!("CREATE TABLE {} (n int NOT NULL PRIMARY KEY, v {ty})", self.sql.table(&t))).await;
        self.import_into(t).await
    }

    /// Table `t` as the import sees it: its structure, and the empty read of its columns.
    async fn import_into(&mut self, t: TableRef) -> Target {
        let s = self.meta.structure(&t).await;
        let read = Target::read(&t, &s, &*self.sql);
        let (columns, rows) = self.query.run(&read).await.unwrap_or_else(|e| panic!("{read}: {e}"));
        assert_eq!(rows, Rows::new(), "{read}");
        let target = Target::new(t.clone(), &s, &columns, &*self.sql).unwrap_or_else(|e| panic!("{t:?}: {e:?}"));
        let again = self.meta.structure(&t).await;
        assert!(target.still(&again, &*self.sql), "the same table reads as another: {s:?} {again:?}");
        target
    }

    async fn drop(&mut self, name: &str) {
        let t = self.sql.table(&self.table(name));
        self.query.must(&format!("DROP TABLE {t}")).await;
    }

    /// The rows of table `name` by their number.
    async fn shown(&mut self, name: &str, ty: &str) -> Rows {
        let t = self.sql.table(&self.table(name));
        // MySQL shows a `FLOAT` with six digits, and computes with all of it.
        let v = if ty == "float" && self.server.single_is_shown_short { "v + 0e0" } else { "v" };
        self.query.must(&format!("SELECT n, {v} FROM {t} ORDER BY n")).await
    }

    /// Whatever value of [`TEXTS`] the checks take for a column of each of `types` is there as it is
    /// in the file, put in one by one and all in one statement: what is not so, in words. A value
    /// the server refuses is one the checks should have found: each is in the answer, unless
    /// `refused` says that the checks cannot know.
    pub async fn taken_values_are_kept(
        &mut self,
        prefix: &str,
        types: &[&str],
        refused: &dyn Fn(&str, &str) -> bool,
    ) -> Vec<String> {
        let (mut wrong, mut all_compared) = (Vec::new(), 0);
        for (i, ty) in types.iter().enumerate() {
            let name = format!("{prefix}{i}");
            let target = self.target(&name, ty).await;
            let v = target.columns[1].clone();
            if let Err(why) = v.takes() {
                wrong.push(format!("{ty}: not filled: {why:?}"));
                self.drop(&name).await;
                continue;
            }
            let sql = format(self.server.format);
            let mut checker =
                Checker::new(self.server.d, &*sql, &target, &Mapping::by_place(2, &target), None).unwrap();
            let mut taken: Vec<(&str, Line)> = Vec::new();
            for (n, text) in (1u64..).zip(TEXTS) {
                let row = Row { number: n, line: n, values: vec![Some(n.to_string()), Some(text.to_string())] };
                taken.extend(checker.line(&row).map(|l| (*text, l)));
            }
            // One by one: which the server refuses.
            let mut kept = Vec::new();
            for (text, line) in taken {
                let s = one(&checker, &target, line.clone());
                match self.query.run(&s.sql).await {
                    Ok(_) => kept.push((text, line)),
                    Err(_) if v.checked_by == CheckedBy::Server => {}
                    Err(_) if refused(ty, text) => {}
                    Err(e) => wrong.push(format!("{ty} {text:?}: taken, and refused by the server: {e:.160}")),
                }
            }
            let alone = self.shown(&name, ty).await;
            let t = self.sql.table(&target.table);
            // The query for an unknown outcome looks for such a row by the value that was sent.
            for ((text, _), row) in kept.iter().zip(&alone) {
                let (n, c) = (row[0].as_deref().unwrap(), &v.column);
                let mut first =
                    Checker::new(self.server.d, &*sql, &target, &Mapping::by_place(2, &target), None).unwrap();
                first.line(&Row { number: 1, line: 1, values: vec![Some(n.to_string()), Some(text.to_string())] });
                let value = first.found.first.unwrap().remove(1).1;
                let Some(is) = self.sql.found_by(c, &value) else { continue };
                let key = format!("{} = {n} AND {is}", self.sql.column("n"));
                let found = self.query.run(&format!("SELECT COUNT(*) FROM {t} WHERE {key}")).await;
                // An error is no wrong answer: some types compare with nothing, and are no key.
                if found.is_ok_and(|(_, r)| r[0][0].as_deref() != Some("1")) {
                    wrong.push(format!("{ty} {text:?}: stored, and not found by {is}"));
                }
            }
            // All in one statement: the same rows.
            self.query.must(&format!("DELETE FROM {t}")).await;
            let mut many = Statements::new(&checker, &target);
            let mut all: Vec<Statement> = kept.iter().filter_map(|(_, l)| many.push(l.clone())).collect();
            all.extend(many.end());
            for s in &all {
                if let Err(e) = self.query.run(&s.sql).await {
                    wrong.push(format!("{ty}: {} rows in one statement: {e:.200}", s.rows));
                }
            }
            let together = self.shown(&name, ty).await;
            for (a, b) in alone.iter().zip(&together).filter(|(a, b)| a != b) {
                wrong.push(format!("{ty}: alone {a:?}, among others {b:?}"));
            }
            if alone.len() != kept.len() || together.len() != kept.len() {
                wrong.push(format!("{ty}: {} rows sent, {} and {} there", kept.len(), alone.len(), together.len()));
            }
            // As the file has it. What only the server can judge is compared as it says.
            let single = self.server.single_is_shown_short;
            if v.checked_by == CheckedBy::App {
                for ((text, _), row) in kept.iter().zip(&alone) {
                    let got = row[1].as_deref();
                    // MySQL may change these, and the review says so.
                    let unsure = !unsure_numbers(self.server.d, &v.column, text).is_empty();
                    if !unsure && got.map(|g| meaning(&v, g, single)) != Some(meaning(&v, text, single)) {
                        wrong.push(format!("{ty} {text:?}: stored as {got:?}"));
                    }
                }
            }
            let texts: Vec<&str> = kept.iter().map(|(text, _)| *text).collect();
            let compared = self.what_a_file_has_twice_is_refused(&name, &target, &texts, &mut wrong).await;
            all_compared += compared;
            println!("{ty}: {} of {} taken, {compared} compared as keys", kept.len(), TEXTS.len());
            self.drop(&name).await;
        }
        assert!(all_compared > 0, "no type has a unique index");
        wrong
    }

    /// Every value the checks take for a column of each of `types` is stored as it is alone when another is in the same
    /// statement: beside NULL, and beside values that are written in other ways. A server may bring the values a column
    /// has in all rows of a statement to one type first. What is not so, in words.
    pub async fn kept_beside_any_other(&mut self, prefix: &str, types: &[&str]) -> Vec<String> {
        let mut wrong = Vec::new();
        for (i, ty) in types.iter().enumerate() {
            let name = format!("{prefix}{i}");
            let target = self.target(&name, ty).await;
            let of = self.sql.table(&target.table);
            let number = matches!(
                target.columns[1].column.kind,
                ValueKind::Integer | ValueKind::Decimal | ValueKind::Float | ValueKind::Bool
            );
            let sql = format(self.server.format);
            let d = self.server.d;
            let new = || Checker::new(d, &*sql, &target, &Mapping::by_place(2, &target), None);
            if target.columns[1].takes().is_err() {
                self.drop(&name).await;
                continue;
            }
            let checker = new().unwrap();
            let line = |n: usize, text: Option<&str>| {
                let mut c = new().unwrap();
                let values = vec![Some(n.to_string()), text.map(str::to_string)];
                let line = c.line(&Row { number: 1, line: 1, values })?;
                let written = c.found.first.unwrap().get(1).map_or("NULL".into(), |(_, v)| v.clone());
                Some((line, written))
            };
            // Alone, NULL among them; one that the server refuses is not of this test.
            let mut all: Vec<(Option<&str>, String)> = Vec::new();
            for text in [None].into_iter().chain(TEXTS.iter().map(|t| Some(*t))) {
                let Some((l, written)) = line(all.len(), text) else { continue };
                if self.query.run(&one(&checker, &target, l).sql).await.is_ok() {
                    all.push((text, written));
                }
            }
            let alone = self.shown_from(&name, ty, 0, all.len()).await;
            self.query.must(&format!("DELETE FROM {of}")).await;
            // The shortest and the longest of each way to write one; of other values than numbers a few.
            let shape = |w: &str| {
                let mut out = String::new();
                for c in w.chars().map(|c| if c.is_ascii_digit() { '9' } else { c }) {
                    if c != '9' || !out.ends_with('9') {
                        out.push(c);
                    }
                }
                out
            };
            let mut by_length: Vec<usize> = (0..all.len()).collect();
            by_length.sort_by_key(|k| all[*k].1.len());
            let mut beside: Vec<usize> = Vec::new();
            for order in [by_length.clone(), by_length.into_iter().rev().collect()] {
                let mut shapes: Vec<String> = Vec::new();
                for k in order {
                    let s = shape(&all[k].1);
                    if !shapes.contains(&s) && (number || shapes.len() < 4) {
                        shapes.push(s);
                        beside.push(k);
                    }
                }
            }
            beside.extend(all.iter().position(|(t, _)| t.is_none()));
            beside.sort_unstable();
            beside.dedup();
            let pairs: Vec<(usize, usize)> =
                beside.iter().flat_map(|b| (0..all.len()).map(move |k| (*b, k))).filter(|(b, k)| b != k).collect();
            let said = |k: usize| all[k].0.map_or("NULL".to_string(), |t| format!("{t:?}"));
            let mut failed = Vec::new();
            for (at, (b, k)) in pairs.iter().enumerate() {
                let mut two = Statements::new(&checker, &target);
                assert!(two.push(line(2 * at, all[*b].0).unwrap().0).is_none());
                assert!(two.push(line(2 * at + 1, all[*k].0).unwrap().0).is_none());
                if let Err(e) = self.query.run(&two.end().unwrap().sql).await {
                    wrong.push(format!("{ty}: {} beside {}: refused: {e:.200}", said(*k), said(*b)));
                    failed.push(at);
                }
            }
            let mut stored = Vec::new();
            for from in (0..2 * pairs.len()).step_by(500) {
                stored.extend(self.shown_from(&name, ty, from, 500).await);
            }
            let kept: Vec<&(usize, usize)> =
                pairs.iter().enumerate().filter(|(at, _)| !failed.contains(at)).map(|(_, p)| p).collect();
            assert_eq!(stored.len(), 2 * kept.len(), "{ty}");
            for ((b, k), two) in kept.into_iter().zip(stored.chunks(2)) {
                for (k, b, row) in [(b, k, &two[0]), (k, b, &two[1])] {
                    if row[1] != alone[*k][1] {
                        let (was, is) = (&alone[*k][1], &row[1]);
                        wrong.push(format!("{ty}: {} beside {}: {is:?}, alone {was:?}", said(*k), said(*b)));
                    }
                }
            }
            println!("{ty}: {} values, each beside {}", all.len(), beside.len());
            self.drop(&name).await;
        }
        wrong
    }

    /// Up to `count` rows of table `name` from number `from` on.
    async fn shown_from(&mut self, name: &str, ty: &str, from: usize, count: usize) -> Rows {
        let t = self.sql.table(&self.table(name));
        let v = if ty == "float" && self.server.single_is_shown_short { "v + 0e0" } else { "v" };
        let to = from + count;
        self.query.must(&format!("SELECT n, {v} FROM {t} WHERE n >= {from} AND n < {to} ORDER BY n")).await
    }

    /// Two of `texts` that the check of a file calls the same key in the column `v` of table `name` are refused by a
    /// unique index of it, and each text is the same as itself. What is not so goes to `wrong`. How many pairs
    /// there were: none for a type the server makes no such index of.
    async fn what_a_file_has_twice_is_refused(
        &mut self,
        name: &str,
        target: &Target,
        texts: &[&str],
        wrong: &mut Vec<String>,
    ) -> usize {
        let of = self.sql.table(&self.table(name));
        self.query.must(&format!("DELETE FROM {of}")).await;
        let index = format!("CREATE UNIQUE INDEX {name}_twice ON");
        // SQLite takes no schema there.
        let indexed = self.query.run(&format!("{index} {of} (v)")).await.is_ok()
            || self.query.run(&format!("{index} {name} (v)")).await.is_ok();
        if !indexed {
            return 0;
        }
        let ty = &target.columns[1].column.column.type_name;
        let sql = format(self.server.format);
        let all: Vec<&str> = texts.iter().chain(texts).copied().collect();
        let row =
            |i: usize| Row { number: i as u64 + 1, line: 1, values: vec![Some(i.to_string()), Some(all[i].into())] };
        let checker = || Checker::new(self.server.d, &*sql, target, &Mapping::by_place(2, target), None).unwrap();
        let mut c = checker().with_keys(Keys::new(vec![vec![1]]));
        (0..all.len()).for_each(|i| assert!(c.line(&row(i)).is_some()));
        let Some(keys) = c.done().1 else {
            assert!(texts.is_empty(), "{ty}: no text is the same as itself");
            return 0;
        };
        let mut c = checker().with_keys(keys);
        (0..all.len()).for_each(|i| drop(c.line(&row(i))));
        let mut pairs = Vec::new();
        for p in c.twice().problems {
            let Unfit::KeyTwice { row: first, .. } = p.why else { panic!("{p:?}") };
            pairs.push((first as usize - 1, p.row as usize - 1));
        }
        for (i, text) in all.iter().enumerate().skip(texts.len()) {
            assert!(pairs.iter().any(|(_, later)| *later == i), "{ty}: {text:?} is not the same as itself");
        }
        for (first, later) in &pairs {
            let of_row = |i: usize| {
                let mut c = checker();
                let line = c.line(&row(i)).unwrap();
                one(&c, target, line).sql
            };
            let (first_sql, later_sql) = (of_row(*first), of_row(*later));
            self.query.must(&first_sql).await;
            if self.query.run(&later_sql).await.is_ok() {
                wrong.push(format!("{ty}: {:?} beside {:?} is taken", all[*later], all[*first]));
            }
            self.query.must(&format!("DELETE FROM {of}")).await;
        }
        pairs.len()
    }

    /// The query for an unknown outcome finds a row by a unique key of type `ty` just when the key's index takes the
    /// two texts for the same: of each pair of `texts`, one in the table and the other asked for. Where it does
    /// not, in words. A text the column does not take is left out.
    pub async fn a_key_finds_what_its_index_does(&mut self, name: &str, ty: &str, texts: &[&str]) -> Vec<String> {
        let t = self.table(name);
        let of = self.sql.table(&t);
        self.query.must(&format!("CREATE TABLE {of} (n int, v {ty} NOT NULL PRIMARY KEY)")).await;
        let target = self.import_into(t).await;
        let sql = format(self.server.format);
        let mut sent = Vec::new();
        for text in texts {
            let mut c = Checker::new(self.server.d, &*sql, &target, &Mapping::by_place(2, &target), None).unwrap();
            let values = vec![Some("1".to_string()), Some(text.to_string())];
            let line = c.line(&Row { number: 1, line: 1, values });
            if let (Some(line), Some(first)) = (line, c.found.first.take()) {
                let is = self.sql.found_by(&target.columns[1].column, &first[1].1).expect("a key of texts");
                let statement = one(&c, &target, line);
                // Not in the column's character set.
                if self.query.run(&statement.sql).await.is_ok() {
                    self.query.must(&format!("DELETE FROM {of}")).await;
                    sent.push((*text, statement, is));
                }
            }
        }
        let mut wrong = Vec::new();
        for (there, statement, _) in &sent {
            for (asked, again, is) in &sent {
                self.query.must(&format!("DELETE FROM {of}")).await;
                self.query.must(&statement.sql).await;
                let found = self.query.must(&format!("SELECT COUNT(*) FROM {of} WHERE {is}")).await.remove(0).remove(0);
                let taken = self.query.run(&again.sql).await.is_ok();
                if (found.as_deref() == Some("0")) != taken {
                    wrong.push(format!("{ty}: {there:?} there, {asked:?}: found {found:?}, taken beside it: {taken}"));
                }
            }
        }
        println!("{ty}: {} texts", sent.len());
        self.drop(name).await;
        wrong
    }

    /// Values made on the server (`cases`: a type and SQL expressions of it), shown as an export
    /// writes them, go into a second table and are the same there. `text`: SQL that is the server's
    /// own text of column `v`, for the types only the server can judge.
    pub async fn exported_values_come_back(
        &mut self,
        prefix: &str,
        cases: &[(&str, &[&str])],
        text: Option<&str>,
    ) -> Vec<String> {
        let mut wrong = Vec::new();
        for (i, (ty, values)) in cases.iter().enumerate() {
            let (from, to) = (format!("{prefix}a{i}"), format!("{prefix}b{i}"));
            self.target(&from, ty).await;
            let t = self.sql.table(&self.table(&from));
            for (n, value) in (1..).zip(*values) {
                self.query.must(&format!("INSERT INTO {t} (n, v) VALUES ({n}, {value})")).await;
            }
            let file = self.shown(&from, ty).await;
            let target = self.target(&to, ty).await;
            let sql = format(self.server.format);
            let checker = Checker::new(self.server.d, &*sql, &target, &Mapping::by_place(2, &target), None);
            let mut checker = checker.unwrap_or_else(|e| panic!("{ty}: {e:?} ({:?})", target.columns[1].takes()));
            let mut statements = Statements::new(&checker, &target);
            let mut sent = Vec::new();
            for (n, values) in (1u64..).zip(&file) {
                let row = Row { number: n, line: n, values: values.clone() };
                match checker.line(&row) {
                    Some(line) => sent.extend(statements.push(line)),
                    None => wrong.push(format!("{ty}: {:?} is not taken: {:?}", values[1], checker.found.problems)),
                }
            }
            sent.extend(statements.end());
            let into = self.sql.table(&self.table(&to));
            for s in sent {
                if let Err(e) = self.query.run(&s.sql).await {
                    wrong.push(format!("{ty}: {e:.200}"));
                } else if let (false, Some(text)) = (s.back.is_empty(), text) {
                    let stored = self.query.must(&format!("SELECT {text} FROM {into} ORDER BY n")).await;
                    if let Err(e) = s.stored_as_sent(&stored) {
                        wrong.push(format!("{ty}: {e:?}"));
                    }
                }
            }
            let back = self.shown(&to, ty).await;
            for (a, b) in file.iter().zip(&back).filter(|(a, b)| a != b) {
                wrong.push(format!("{ty}: exported {a:?}, back as {b:?}"));
            }
            self.drop(&from).await;
            self.drop(&to).await;
        }
        wrong
    }
}

/// A statement of one row.
fn one(c: &Checker, t: &Target, line: Line) -> Statement {
    let mut s = Statements::new(c, t);
    assert!(s.push(line).is_none());
    s.end().unwrap()
}

/// What `text` says as a value of column `c`, the same for two ways to write one value: worked out
/// here, apart from the checks this is to test.
fn meaning(c: &TargetColumn, text: &str, single_float: bool) -> String {
    let ty = c.column.column.checked_type().to_ascii_lowercase();
    match c.column.kind {
        // Single precision, shown with the digits of a double.
        ValueKind::Float if ty == "real" || (ty == "float" && single_float) => {
            text.parse::<f32>().map_or_else(|_| text.into(), |f| format!("{:e}", f + 0.0))
        }
        ValueKind::Integer | ValueKind::Decimal | ValueKind::Float => number(text).unwrap_or_else(|| text.into()),
        ValueKind::Bool => match text.to_ascii_lowercase().as_str() {
            "true" | "t" | "1" => "yes".into(),
            "false" | "f" | "0" => "no".into(),
            _ => format!("not a boolean: {text}"),
        },
        ValueKind::Date | ValueKind::Time | ValueKind::Timestamp | ValueKind::TimestampTz => moment(text),
        ValueKind::Interval => span(text),
        ValueKind::Bytes => {
            let hex = text.strip_prefix("\\x").or_else(|| text.get(2..)).unwrap_or(text);
            hex.to_ascii_uppercase()
        }
        ValueKind::Bit => {
            let digits = text.trim_start_matches("b'").trim_end_matches('\'');
            // MySQL's are a number; PostgreSQL's a string of bits.
            if text.starts_with('b') { digits.trim_start_matches('0').into() } else { digits.into() }
        }
        ValueKind::Json => json(text),
        _ if ty == "uuid" || ty == "uniqueidentifier" => text.trim_matches(['{', '}']).to_ascii_lowercase(),
        // Its labels in any order.
        _ if ty.starts_with("set(") => {
            let mut labels: Vec<&str> = text.split(',').collect();
            labels.sort_unstable();
            labels.dedup();
            labels.join(",")
        }
        // Padded with spaces, or shown without them.
        _ if ["char(", "character(", "nchar("].iter().any(|t| ty.starts_with(t)) => text.trim_end_matches(' ').into(),
        // SQLite's columns of numbers keep one by its value.
        _ if ["num", "dec", "bool", "json"].iter().any(|t| ty.contains(t)) => {
            number(text.trim()).unwrap_or_else(|| text.into())
        }
        _ => text.into(),
    }
}

/// JSON with its numbers by their value, without blanks and in one order of members.
fn json(text: &str) -> String {
    let quoted = text.split('"').enumerate().map(|(i, part)| match i % 2 {
        // Outside quotes (no text here has a quote in one): numbers as text of their value.
        0 => {
            let numeric = |c: char| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-');
            let mut out = String::new();
            let mut rest = part;
            while let Some(i) = rest.find(|c: char| c.is_ascii_digit() || c == '-') {
                let n = rest[i..].find(|c| !numeric(c)).map_or(rest.len(), |n| i + n);
                out += &rest[..i];
                out += &format!("\"{}\"", number(&rest[i..n]).unwrap_or_else(|| rest[i..n].into()));
                rest = &rest[n..];
            }
            out + rest
        }
        _ => part.to_string(),
    });
    let text = quoted.collect::<Vec<_>>().join("\"");
    serde_json::from_str::<serde_json::Value>(&text).map_or(text, |v| v.to_string())
}

/// A number as its sign, its digits and the power of ten of the last one.
fn number(text: &str) -> Option<String> {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.strip_prefix('+').unwrap_or(text)),
    };
    let (mantissa, exp) = rest.split_once(['e', 'E']).unwrap_or((rest, "0"));
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{int}{frac}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let short = digits.trim_end_matches('0');
    let power = exp.parse::<i64>().ok()? - frac.len() as i64 + (digits.len() - short.len()) as i64;
    let short = short.trim_start_matches('0');
    Some(if short.is_empty() { "0".into() } else { format!("{sign}{short}e{power}") })
}

/// A date, a time of day or both, as numbers: fractions without the zeros at their end, an instant
/// at its offset from UTC in minutes since the first day.
fn moment(text: &str) -> String {
    let at = |s: &str| -> Option<(i64, String)> {
        let (clock, frac) = s.split_once('.').unwrap_or((s, ""));
        let f: Vec<i64> = clock.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        let [h, m, s] = f[..] else { return None };
        Some((h * 60 + m, format!("{s}.{}", frac.trim_end_matches('0'))))
    };
    let days = |s: &str| -> Option<i64> {
        let f: Vec<i64> = s.split('-').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        let [y, m, d] = f[..] else { return None };
        let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
        Some(365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 306 + 5) / 10 + d)
    };
    let text = text.strip_suffix('Z').map_or(text.to_string(), |t| format!("{t}+00")).replace(['T', 't'], " ");
    let (date, time) = match text.split_once(' ') {
        Some((d, t)) => (Some(d), t),
        None if text.contains(':') => (None, text.as_str()),
        None => return days(&text).map_or(text.clone(), |d| format!("day {d}")),
    };
    let time = time.replace(' ', "");
    let (clock, offset) = time.find(['+', '-']).map_or((time.as_str(), None), |i| (&time[..i], Some(&time[i..])));
    let offset_minutes = offset.and_then(|o| {
        let (h, m) = o[1..].split_once(':').unwrap_or((&o[1..], "0"));
        let n = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
        Some(if o.starts_with('-') { -n } else { n })
    });
    match (date.map(days), at(clock)) {
        (Some(None), _) | (_, None) => text,
        // An instant; a time of day keeps its offset.
        (Some(Some(d)), Some((m, s))) => format!("{} {s}", d * 1440 + m - offset_minutes.unwrap_or(0)),
        (None, Some((m, s))) => format!("{m} {s} {offset_minutes:?}"),
    }
}

/// MySQL's `TIME` in seconds.
fn span(text: &str) -> String {
    let (sign, rest) = text.strip_prefix('-').map_or((1, text), |r| (-1, r));
    let (days, rest) = rest.split_once(' ').unwrap_or(("0", rest));
    let (clock, frac) = rest.split_once('.').unwrap_or((rest, ""));
    let mut f = clock.split(':').map(|p| p.parse::<i64>().unwrap_or(-1));
    let (h, m, s) = (f.next().unwrap_or(0), f.next().unwrap_or(0), f.next().unwrap_or(0));
    let seconds = ((days.parse::<i64>().unwrap_or(-1) * 24 + h) * 60 + m) * 60 + s;
    format!("{}.{}", sign * seconds, frac.trim_end_matches('0'))
}
