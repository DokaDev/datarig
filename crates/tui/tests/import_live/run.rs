//! An import into a real table (#362), start to end: every row is in the table, or none is,
//! whatever stops it. Each test's table has one row before the import, and the rows are always
//! counted by a session opened for that count, never by the import's own.

use super::{Conn, Rows, Server};
use datarig_core::driver::{
    ConnectOptions, DbCommand, DbError, DbEvent, EditFormat, ImportBatch, ImportError, ImportFacts, ImportFailure,
    ImportGate, ImportPlace, ImportPlan, Left, SessionRole, SessionStatement, import_channel,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::{Checker, Keys, Mapping, Row, Statement, Statements, Target};
use datarig_core::profile::ConnectionConfig;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

/// The rows of a file: enough for three statements at least on every engine.
pub const ROWS: u64 = 2_500;

/// See [`Words::reads`].
pub type Reads = (fn(&str, &str) -> String, fn(&str) -> String, fn(&str) -> String);

/// What [`all_or_none`] needs an engine's own words for.
pub struct Words<'a> {
    /// A transaction's start, and what a session is told to give up behind a lock with.
    pub begin: &'a str,
    pub wait_briefly: &'a str,
    /// Holds this table against every reader, in the transaction or the session of the one that runs it, and
    /// lets it go.
    pub hold: &'a (dyn Fn(&str) -> Vec<String> + Sync),
    pub let_go: &'a str,
    /// A trigger of this name on this table that writes this word to `v` of a new row, and its end.
    pub trigger: &'a (dyn Fn(&str, &str, &str) -> String + Sync),
    pub no_trigger: &'a (dyn Fn(&str, &str) -> String + Sync),
    /// A function of this name that says whether this table has a row `n`, a check of `up` by it, and its end;
    /// `None` where a check cannot call one.
    pub reads: Option<Reads>,
    /// A profile may be read-only.
    pub read_only: bool,
    /// The server can be reached through [`Proxy`].
    pub server: bool,
}

/// An import that was started.
pub struct Going {
    pub conn: Conn,
    rows: Option<mpsc::Sender<ImportBatch>>,
    id: u64,
    pub gate: ImportGate,
    /// The session said that the commit is next.
    pub committing: bool,
    /// How it named its transaction with that.
    pub mark: Option<String>,
    /// The session said that it looks for the row that was refused.
    pub searched: bool,
}

/// The longest a test waits for the session: an import that never ends fails it.
pub(super) const MOST: Duration = Duration::from_secs(60);

/// The longest a test takes with all its imports, many times what it needs: one that waits for something that never
/// comes fails, and the lines it printed say how far it came.
const LONGEST: Duration = Duration::from_secs(600);

pub(super) async fn ends<T>(what: &str, all: impl Future<Output = T>) -> T {
    let ended = tokio::time::timeout(LONGEST, all).await;
    ended.unwrap_or_else(|_| panic!("{what} does not end; it was at the table and the step printed last"))
}

impl Going {
    pub async fn send(&self, s: &Statement) {
        self.give(ImportBatch::Rows(s.clone())).await;
    }

    pub async fn end(&self, rows: u64) {
        self.give(ImportBatch::End { rows }).await;
    }

    pub async fn step(&self, s: &super::skip::Step) {
        self.give(match s.clone() {
            super::skip::Step::Ask(asked) => ImportBatch::Asked(asked),
            super::skip::Step::Rows(s) => ImportBatch::Rows(s),
        })
        .await;
    }

    async fn give(&self, batch: ImportBatch) {
        let given = tokio::time::timeout(MOST, self.rows.as_ref().unwrap().send(batch)).await;
        // Refused when the import ended: its answer says why.
        let _ = given.expect("the session takes no more statements, and does not end");
    }

    /// Returns once the session took every statement sent and had the time to run them.
    pub async fn settled(&self) {
        let rows = self.rows.as_ref().unwrap();
        let start = Instant::now();
        while rows.capacity() < rows.max_capacity() {
            assert!(start.elapsed() < MOST, "the statements are not taken");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    /// The reader of the file gives up.
    pub fn gives_up(&mut self) {
        self.rows = None;
    }

    /// The answer of an import that was cancelled before it started: the session stays as it was.
    pub async fn never_started(&mut self) -> ImportFailure {
        loop {
            if let DbEvent::Imported { result, .. } = self.conn.next().await {
                return *result.expect_err("it was cancelled");
            }
        }
    }

    /// Returns once the session said that the commit is next: how it named its transaction.
    pub async fn said_commit(&mut self) -> Option<String> {
        loop {
            if let DbEvent::ImportCommitting { mark, .. } = self.conn.next().await {
                return mark;
            }
        }
    }

    /// Returns once the session looks for the row that was refused.
    pub async fn searching(&mut self) {
        while !matches!(self.conn.next().await, DbEvent::ImportSearching { .. }) {}
    }

    /// The import's one answer. The session ends with it, and says nothing more; only one that was
    /// cancelled before it started may stay.
    pub async fn answer(&mut self) -> Result<u64, ImportFailure> {
        let mut answer = None;
        loop {
            let cancelled = answer == Some(Err(ImportFailure::before(DbError::Cancelled.into())));
            let most = if cancelled { Duration::from_secs(1) } else { MOST };
            let ev = match tokio::time::timeout(most, self.conn.rx.recv()).await {
                Ok(ev) => ev,
                Err(_) if cancelled => return answer.unwrap(),
                Err(_) => panic!("no end in time; the answer so far: {answer:?}"),
            };
            match ev {
                Some(DbEvent::Imported { id, result }) if id == self.id && answer.is_none() => {
                    answer = Some(result.map_err(|f| *f));
                }
                Some(DbEvent::Imported { .. } | DbEvent::Lost { .. }) => panic!("a second end: {ev:?}"),
                Some(DbEvent::ImportCommitting { id, mark }) => {
                    assert_eq!(id, self.id);
                    (self.committing, self.mark) = (true, mark);
                }
                Some(DbEvent::ImportSearching { id }) => {
                    assert_eq!(id, self.id);
                    self.searched = true;
                }
                Some(_) => {}
                None => return answer.expect("an answer before the session ends"),
            }
        }
    }
}

/// The imports of the tests, on one server.
pub struct Imports<'a> {
    pub server: Server<'a>,
    /// What every session starts with (a profile's Startup SQL).
    pub startup: Vec<SessionStatement>,
}

impl Imports<'_> {
    pub fn table(&self, name: &str) -> TableRef {
        TableRef { schema: self.server.schema.into(), name: name.into() }
    }

    pub fn named(&self, name: &str) -> String {
        format(self.server.format).table(&self.table(name))
    }

    pub(super) async fn open(&self, cfg: &ConnectionConfig, read_only: bool) -> Conn {
        let opts = ConnectOptions::new(5_000, SessionRole::Query, "it-import");
        let opts = opts.read_only(read_only).session_sql(self.startup.clone());
        Conn::open_with(self.server.driver, cfg, SessionRole::Query, opts).await
    }

    pub async fn session(&self) -> Conn {
        self.open(&self.server.cfg, false).await
    }

    /// Runs `sql` in a session of its own.
    pub async fn sql(&self, sql: &str) -> Rows {
        self.session().await.must(sql).await
    }

    /// The rows table `name` has, counted in a session opened for it.
    pub async fn rows_in(&self, name: &str) -> u64 {
        let rows = self.sql(&format!("SELECT COUNT(*) FROM {}", self.named(name))).await;
        rows[0][0].as_deref().unwrap().parse().unwrap()
    }

    /// A new table `name` of a key `n` and a text `v`, with the row 0.
    pub async fn new_table(&self, name: &str) {
        println!("table {name}");
        let t = self.named(name);
        self.sql(&format!("CREATE TABLE {t} (n int NOT NULL PRIMARY KEY, v varchar(40))")).await;
        self.sql(&format!("INSERT INTO {t} (n, v) VALUES (0, 'before')")).await;
    }

    pub async fn facts(&self, name: &str) -> Result<ImportFacts, DbError> {
        facts(&mut self.session().await, self.table(name)).await
    }

    /// The keys of table `name` that a file for all its columns is looked at for, by their columns' names.
    pub async fn keys_of(&self, name: &str) -> Vec<String> {
        let f = self.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let target = Target::new(self.table(name), &f.structure, &f.columns, &*format(f.place.format)).unwrap();
        let all = Mapping::by_place(target.columns.len(), &target);
        let keys = target.keys_filled(&f.structure, &f.beside, &all);
        let names = |k: &Vec<usize>| k.iter().map(|c| target.columns[*c].name()).collect::<Vec<_>>().join(",");
        let mut keys: Vec<String> = keys.iter().map(names).collect();
        keys.sort();
        keys
    }

    /// Whether the check of a file calls column `column` of the two rows `two` the same key; `None` when it takes one of
    /// them for no row of table `name`.
    pub async fn same_key(&self, name: &str, two: &[Vec<Option<String>>; 2], column: usize) -> Option<bool> {
        let f = self.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let sql = format(f.place.format);
        let target = Target::new(self.table(name), &f.structure, &f.columns, &*sql).unwrap().beside(&f.beside);
        let mapping = Mapping::by_place(two[0].len(), &target);
        let checker = || Checker::new(f.place.dialect, &*sql, &target, &mapping, f.place.most_bytes).unwrap();
        let line = |c: &mut Checker, n: u64, values: &Vec<Option<String>>| {
            c.line(&Row { number: n, line: n, values: values.clone() }).is_some()
        };
        let mut first = checker().with_keys(Keys::new(vec![vec![column]]));
        if !(1..).zip(two).all(|(n, r)| line(&mut first, n, r)) {
            return None;
        }
        let Some(keys) = first.done().1 else { return Some(false) };
        let mut second = checker().with_keys(keys);
        assert!((1..).zip(two).all(|(n, r)| line(&mut second, n, r)));
        Some(second.twice().count > 0)
    }

    /// What an import into table `name` is held to, its columns in the file's order, and the
    /// statements for `rows`.
    pub async fn ready(&self, name: &str, rows: &[Vec<Option<String>>]) -> (ImportPlan, Vec<Statement>) {
        let f = self.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let sql = format(f.place.format);
        let target = Target::new(self.table(name), &f.structure, &f.columns, &*sql).unwrap().beside(&f.beside);
        let mut mapping = Mapping::by_place(rows[0].len(), &target);
        // A table of more columns: the ones after the file's are left out.
        if mapping.pairs().next().is_none() {
            (0..rows[0].len()).for_each(|k| assert!(mapping.set(k, Some(k), &target), "{name}: column {k}"));
        }
        let mut checker = Checker::new(f.place.dialect, &*sql, &target, &mapping, f.place.most_bytes).unwrap();
        let mut statements = Statements::new(&checker, &target);
        let mut all = Vec::new();
        for (n, values) in (1u64..).zip(rows) {
            let row = Row { number: n, line: n, values: values.clone() };
            let line = checker.line(&row).unwrap_or_else(|| panic!("{name}: {:?}", checker.found.problems));
            all.extend(statements.push(line));
        }
        all.extend(statements.end());
        let filled = mapping.pairs().map(|(i, _)| i).collect();
        let plan = ImportPlan { filled, place: f.place, beside: f.beside, target: Arc::new(target), key: None };
        (plan, all)
    }

    pub async fn start(&self, plan: ImportPlan) -> Going {
        self.start_on(self.session().await, plan)
    }

    pub fn start_on(&self, mut conn: Conn, plan: ImportPlan) -> Going {
        let gate = ImportGate::default();
        let (tx, rows) = import_channel(gate.clone());
        conn.id += 1;
        conn.session.send(DbCommand::Import { id: conn.id, plan: Box::new(plan), rows });
        Going { id: conn.id, conn, rows: Some(tx), gate, committing: false, mark: None, searched: false }
    }

    /// Imports `rows` into table `name`, from its check to the answer.
    pub async fn import(&self, name: &str, rows: &[Vec<Option<String>>]) -> Result<u64, ImportFailure> {
        let (plan, statements) = self.ready(name, rows).await;
        self.run(plan, &statements).await
    }

    pub async fn run(&self, plan: ImportPlan, statements: &[Statement]) -> Result<u64, ImportFailure> {
        let mut going = self.start(plan).await;
        for s in statements {
            going.send(s).await;
        }
        going.end(statements.iter().map(|s| s.rows).sum()).await;
        going.answer().await
    }

    /// The import failed, said that nothing is left of it, and table `name` has its one row.
    pub async fn nothing_in(&self, name: &str, got: Result<u64, ImportFailure>) -> ImportFailure {
        let failure = got.expect_err("the import fails");
        assert_eq!(failure.left, Left::Nothing, "{failure:?}");
        assert_eq!(self.rows_in(name).await, 1, "rows in the table after {failure:?}");
        failure
    }
}

pub async fn facts(conn: &mut Conn, table: TableRef) -> Result<ImportFacts, DbError> {
    conn.id += 1;
    conn.session.send(DbCommand::PrepareImport { id: conn.id, table });
    loop {
        if let DbEvent::ImportPrepared { id, result } = conn.next().await {
            assert_eq!(id, conn.id);
            return result.map(|f| *f);
        }
    }
}

pub fn text(v: impl ToString) -> Option<String> {
    Some(v.to_string())
}

/// `n` rows from the key 1.
pub fn rows(n: u64) -> Vec<Vec<Option<String>>> {
    (1..=n).map(|i| vec![text(i), text(format!("row {i}"))]).collect()
}

/// How long a slow line takes for what goes to the server.
const SLOW: Duration = Duration::from_millis(200);

/// Forwards TCP connections to a server, until it is told to drop what goes one way, or to cut.
pub struct Proxy {
    pub port: u16,
    pub to_server: Arc<AtomicBool>,
    pub to_client: Arc<AtomicBool>,
    /// Set: `COMMIT` on its way to the server ends this way itself, before (`to_server`) or after it.
    at_commit: Arc<std::sync::Mutex<Option<Arc<AtomicBool>>>>,
    /// Set: what the clients send takes [`SLOW`] on its way.
    slow: Arc<AtomicBool>,
    /// How many connections the clients have not closed, and how many they opened.
    open: Arc<AtomicUsize>,
    opened: Arc<AtomicUsize>,
    /// The first one, the session's, is not closed: a cancel is on one of its own.
    first: Arc<AtomicBool>,
    /// What says whether the connections from now on let anything through.
    ways: Arc<std::sync::Mutex<(Arc<AtomicBool>, Arc<AtomicBool>)>>,
    /// Set: what a line that hangs would hold is lost instead.
    pub loses: Arc<AtomicBool>,
    /// What a client sent last.
    last: Arc<std::sync::Mutex<Vec<u8>>>,
    /// The last that came on the way was from the server.
    answered: Arc<AtomicBool>,
    cut: watch::Sender<bool>,
    /// Set: a cut ends only the connections there are.
    again: Arc<AtomicBool>,
}

impl Proxy {
    pub async fn to(server: String) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (to_server, to_client) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
        let (cut, cutting) = watch::channel(false);
        let ways = Arc::new(std::sync::Mutex::new((to_server.clone(), to_client.clone())));
        let way = ways.clone();
        let at_commit = Arc::new(std::sync::Mutex::new(None));
        let commit = at_commit.clone();
        let slow = Arc::new(AtomicBool::new(false));
        let slowly = slow.clone();
        let open = Arc::new(AtomicUsize::new(0));
        let count = open.clone();
        let (opened, last) = (Arc::new(AtomicUsize::new(0)), Arc::<std::sync::Mutex<Vec<u8>>>::default());
        let (began, said) = (opened.clone(), last.clone());
        let first = Arc::new(AtomicBool::new(true));
        let session = first.clone();
        let loses = Arc::new(AtomicBool::new(false));
        let lost = loses.clone();
        let answered = Arc::new(AtomicBool::new(false));
        let answers = answered.clone();
        let again = Arc::new(AtomicBool::new(false));
        let opens = again.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let there = tokio::net::TcpStream::connect(&server).await.unwrap();
                let ((cr, cw), (sr, sw)) = (client.into_split(), there.into_split());
                count.fetch_add(1, Ordering::SeqCst);
                let first = (began.fetch_add(1, Ordering::SeqCst) == 0).then(|| session.clone());
                let (there, back) = way.lock().unwrap().clone();
                let slow = slowly.clone();
                let ends = Ends { first, slow, at_commit: commit.clone(), open: count.clone(), last: said.clone() };
                let ways = [(there, lost.clone(), answers.clone()), (back, lost.clone(), answers.clone())];
                let [there, back] = ways;
                let mut cutting = cutting.clone();
                if opens.load(Ordering::SeqCst) {
                    cutting.mark_unchanged();
                }
                tokio::spawn(forward(cr, sw, there, Some(ends), cutting.clone()));
                tokio::spawn(forward(sr, cw, back, None, cutting.clone()));
            }
        });
        Self {
            port,
            to_server,
            to_client,
            at_commit,
            slow,
            open,
            opened,
            first,
            ways,
            loses,
            last,
            answered,
            cut,
            again,
        }
    }

    /// The line lets nothing through any more, or everything again, what it held first.
    pub fn hang(&self, hangs: bool) {
        self.to_server.store(!hangs, Ordering::SeqCst);
        self.to_client.store(!hangs, Ordering::SeqCst);
    }

    /// The connections opened from now on are on a line of their own.
    pub fn new_ones_pass(&self) {
        *self.ways.lock().unwrap() = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
    }

    pub fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    pub fn session_open(&self) -> bool {
        self.first.load(Ordering::SeqCst)
    }

    pub fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }

    pub fn last(&self) -> Vec<u8> {
        self.last.lock().unwrap().clone()
    }

    /// Ends the connections there are; new ones pass.
    pub fn cut_these(&self) {
        self.again.store(true, Ordering::SeqCst);
        self.cut();
    }

    pub fn cut(&self) {
        let _ = self.cut.send(true);
    }

    /// Returns once the server answered the last statement of the import into table `name`, which has `rows`
    /// then: what is held from here on is the commit or its answer, not a statement's. The rows are looked for
    /// before they are committed; PostgreSQL shows none of them, there [`Proxy::at_commit`] knows the moment.
    async fn answered(&self, im: &Imports<'_>, name: &str, rows: u64) {
        let dirty = match im.server.format {
            datarig_core::driver::EditFormat::Postgres => return,
            datarig_core::driver::EditFormat::Mssql => "SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED",
            _ => "SET SESSION TRANSACTION ISOLATION LEVEL READ UNCOMMITTED",
        };
        let mut other = im.session().await;
        other.must(dirty).await;
        let count = format!("SELECT COUNT(*) FROM {}", im.named(name));
        let start = Instant::now();
        while other.must(&count).await[0][0].as_deref() != Some(&*rows.to_string())
            || !self.answered.load(Ordering::SeqCst)
        {
            assert!(start.elapsed() < MOST, "{name}: the statements are not answered");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// What is watched on the way from a client.
struct Ends {
    first: Option<Arc<AtomicBool>>,
    slow: Arc<AtomicBool>,
    at_commit: Arc<std::sync::Mutex<Option<Arc<AtomicBool>>>>,
    open: Arc<AtomicUsize>,
    last: Arc<std::sync::Mutex<Vec<u8>>>,
}

async fn forward(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    (pass, loses, answered): (Arc<AtomicBool>, Arc<AtomicBool>, Arc<AtomicBool>),
    client: Option<Ends>,
    mut cut: watch::Receiver<bool>,
) {
    let mut buf = vec![0; 64 << 10];
    // What a silent line holds: it arrives once the line is back, also from an end that has gone.
    let (mut held, mut ended) = (Vec::new(), false);
    loop {
        if pass.load(Ordering::SeqCst) {
            if !held.is_empty() {
                // Said before it arrives: what the client sends after it takes it back.
                if client.is_none() {
                    answered.store(true, Ordering::SeqCst);
                }
                if to.write_all(&std::mem::take(&mut held)).await.is_err() {
                    return;
                }
            }
            if ended {
                return;
            }
        }
        tokio::select! {
            _ = cut.changed() => return,
            () = tokio::time::sleep(Duration::from_millis(20)), if ended || !held.is_empty() => {}
            n = from.read(&mut buf), if !ended => match n {
                Ok(n) if n > 0 => {
                    if let Some(c) = &client {
                        answered.store(false, Ordering::SeqCst);
                        *c.last.lock().unwrap() = buf[..n].to_vec();
                    }
                    if let Some(way) = client.as_ref().and_then(|c| c.at_commit.lock().unwrap().clone())
                        && buf[..n].windows(7).any(|b| b == b"COMMIT\0")
                    {
                        way.store(false, Ordering::SeqCst);
                    }
                    if client.as_ref().is_some_and(|c| c.slow.load(Ordering::SeqCst)) {
                        tokio::time::sleep(SLOW).await;
                    }
                    if pass.load(Ordering::SeqCst) || !loses.load(Ordering::SeqCst) {
                        held.extend_from_slice(&buf[..n]);
                    }
                }
                _ => {
                    ended = true;
                    if let Some(c) = &client {
                        c.open.fetch_sub(1, Ordering::SeqCst);
                        if let Some(first) = &c.first {
                            first.store(false, Ordering::SeqCst);
                        }
                    }
                }
            },
        }
    }
}

/// `cfg` with its server's address (as its DSN has it) in place of a proxy's, and that address.
pub(super) fn through(cfg: &ConnectionConfig) -> (String, impl Fn(u16) -> ConnectionConfig + use<>) {
    let dsn = cfg.dsn.clone().expect("a DSN");
    let start = dsn.rfind('@').expect("an address") + 1;
    let end = dsn[start..].find('/').map_or(dsn.len(), |i| start + i);
    let (address, cfg) = (dsn[start..end].to_string(), cfg.clone());
    (address, move |port| {
        let dsn = format!("{}127.0.0.1:{port}{}", &dsn[..start], &dsn[end..]);
        ConnectionConfig { dsn: Some(dsn), ..cfg.clone() }
    })
}

/// What every engine does the same, in tables whose names start with `prefix`: the caller drops
/// them.
pub async fn all_or_none(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    ends("an import of every row or none", every_row_or_none(im, w, prefix)).await
}

async fn every_row_or_none(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    let name = |what: &str| format!("{prefix}{what}");
    let file = rows(ROWS);

    // It goes well: every row is there, the first and the last with their values.
    let t = name("ok");
    im.new_table(&t).await;
    let (plan, statements) = im.ready(&t, &file).await;
    assert!(statements.len() >= 3, "{} statements", statements.len());
    assert_eq!(im.run(plan, &statements).await, Ok(ROWS));
    assert_eq!(im.rows_in(&t).await, ROWS + 1);
    let ends = im.sql(&format!("SELECT n, v FROM {} WHERE n IN (0, 1, {ROWS}) ORDER BY n", im.named(&t))).await;
    let row = |n: u64, v: &str| vec![text(n), text(v)];
    assert_eq!(ends, [row(0, "before"), row(1, "row 1"), row(ROWS, &format!("row {ROWS}"))]);

    // A key that is there already, in the last statement: the rows of the others go too.
    let t = name("key");
    im.new_table(&t).await;
    let mut twice = rows(ROWS - 1);
    twice.push(vec![text(0), text("after")]);
    let (plan, statements) = im.ready(&t, &twice).await;
    let last = statements.last().unwrap();
    let got = im.run(plan.clone(), &statements).await;
    let failure = im.nothing_in(&t, got).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "{failure:?}");
    assert_eq!(failure.at, Some((last.first, last.last)));
    let kept = im.sql(&format!("SELECT v FROM {}", im.named(&t))).await;
    assert_eq!(kept, [[text("before")]], "the row that was there");

    // The reader of the file gives up after the first statement; or ends with other rows.
    let (plan, statements) = im.ready(&t, &file).await;
    let mut going = im.start(plan.clone()).await;
    going.send(&statements[0]).await;
    going.settled().await;
    going.gives_up();
    let failure = im.nothing_in(&t, going.answer().await).await;
    assert_eq!(failure.why, ImportError::Source);
    let mut going = im.start(plan.clone()).await;
    going.send(&statements[0]).await;
    going.end(statements[0].rows + 1).await;
    let failure = im.nothing_in(&t, going.answer().await).await;
    assert_eq!(failure.why, ImportError::Source);

    println!("the refused row");
    the_refused_row(im, w, prefix).await;

    println!("cancel");
    // Cancelled while it waits for the next statement, and at some moment on the way there: as it
    // begins, reads the table or puts rows in, or before that.
    for wait in [None, Some(0), Some(5), Some(20), Some(60)] {
        let mut going = im.start(plan.clone()).await;
        going.send(&statements[0]).await;
        match wait {
            None => going.settled().await,
            Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
        }
        going.conn.session.cancel();
        let failure = im.nothing_in(&t, going.answer().await).await;
        assert_eq!(failure.why, ImportError::Db(DbError::Cancelled), "waited: {wait:?}");
    }

    // Cancelled while it waits behind other commands: it never starts, and the session stays.
    let mut conn = im.session().await;
    for _ in 0..20 {
        conn.id += 1;
        conn.session.send(DbCommand::PrepareImport { id: conn.id, table: im.table(&t) });
    }
    let mut going = im.start_on(conn, plan.clone());
    going.conn.session.cancel();
    assert_eq!(im.nothing_in(&t, Err(going.never_started().await)).await.why, ImportError::Db(DbError::Cancelled));
    going.conn.must("SELECT 1").await;

    println!("close");
    // The app closes the session: nothing is left, and no lock either.
    let going = im.start(plan.clone()).await;
    going.send(&statements[0]).await;
    going.settled().await;
    drop(going);
    im.sql(&format!("INSERT INTO {} (n, v) VALUES (1, 'after')", im.named(&t))).await;
    assert_eq!(im.rows_in(&t).await, 2, "the row before, and the one put in after");
    im.sql(&format!("DELETE FROM {} WHERE n = 1", im.named(&t))).await;

    println!("alter");
    // The table gets a column between the check and the start.
    let t = name("changed");
    im.new_table(&t).await;
    let (plan, statements) = im.ready(&t, &file).await;
    im.sql(&format!("ALTER TABLE {} ADD w int", im.named(&t))).await;
    let got = im.run(plan, &statements).await;
    assert_eq!(im.nothing_in(&t, got).await.why, ImportError::TableChanged);

    // While it runs, no other session changes the table; its rows come through.
    let t = name("alter");
    im.new_table(&t).await;
    let (plan, statements) = im.ready(&t, &file).await;
    let mut going = im.start(plan).await;
    going.send(&statements[0]).await;
    going.settled().await;
    let mut other = im.session().await;
    if !w.wait_briefly.is_empty() {
        other.must(w.wait_briefly).await;
    }
    let altered = other.run(&format!("ALTER TABLE {} ADD w int", im.named(&t))).await;
    assert!(altered.is_err(), "the table changed under the import");
    for s in &statements[1..] {
        going.send(s).await;
    }
    going.end(ROWS).await;
    assert_eq!(going.answer().await, Ok(ROWS));
    assert_eq!(im.rows_in(&t).await, ROWS + 1);

    println!("trigger");
    let refused = format(im.server.format).refuses_triggers();
    // A trigger comes after the check, goes, or is another one of the same name.
    let t = name("trigger");
    im.new_table(&t).await;
    let of = im.named(&t);
    let (g, h) = (format!("{prefix}g"), format!("{prefix}h"));
    let (plan, statements) = im.ready(&t, &file).await;
    im.sql(&(w.trigger)(&of, &g, "one")).await;
    let got = im.run(plan, &statements).await;
    assert_eq!(im.nothing_in(&t, got).await.why, ImportError::TableChanged);
    if !refused {
        let (plan, statements) = im.ready(&t, &file).await;
        im.sql(&(w.no_trigger)(&of, &g)).await;
        im.sql(&(w.trigger)(&of, &g, "two")).await;
        let got = im.run(plan, &statements).await;
        assert_eq!(im.nothing_in(&t, got).await.why, ImportError::TableChanged);
        let (plan, statements) = im.ready(&t, &file).await;
        im.sql(&(w.no_trigger)(&of, &g)).await;
        let got = im.run(plan, &statements).await;
        assert_eq!(im.nothing_in(&t, got).await.why, ImportError::TableChanged);
        // One that is as it was at the check does what it does.
        im.sql(&(w.trigger)(&of, &g, "one")).await;
        assert_eq!(im.import(&t, &file).await, Ok(ROWS));
        let set = im.sql(&format!("SELECT COUNT(*) FROM {of} WHERE v = 'one'")).await;
        assert_eq!(set, [[text(ROWS)]]);
    }

    // While the rows go in, no trigger comes; before the first, it has to wait or is seen.
    for sent in [1, 0] {
        let t = name(&format!("trigger{sent}"));
        im.new_table(&t).await;
        let (plan, statements) = im.ready(&t, &file).await;
        let mut going = im.start(plan).await;
        for s in &statements[..sent] {
            going.send(s).await;
        }
        going.settled().await;
        let made = other.run(&(w.trigger)(&im.named(&t), &h, "late")).await.is_ok();
        assert!(!made || sent == 0, "a trigger came under the import");
        for s in &statements[sent..] {
            going.send(s).await;
        }
        going.end(ROWS).await;
        let got = going.answer().await;
        if made {
            assert_eq!(im.nothing_in(&t, got).await.why, ImportError::TableChanged);
            im.sql(&(w.no_trigger)(&im.named(&t), &h)).await;
        } else {
            assert_eq!(got, Ok(ROWS));
            let late = im.sql(&format!("SELECT COUNT(*) FROM {} WHERE v = 'late'", im.named(&t))).await;
            assert_eq!(late, [[text(0)]]);
        }
    }

    // Another table took its name, with the same columns and one that only differs in its key; then
    // a view of that name.
    let t = name("taken");
    im.new_table(&t).await;
    let (plan, statements) = im.ready(&t, &file).await;
    // MySQL keeps the second a table was made in.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    im.sql(&format!("DROP TABLE {}", im.named(&t))).await;
    im.sql(&format!("CREATE TABLE {} (n int NOT NULL PRIMARY KEY, v varchar(40), UNIQUE (n, v))", im.named(&t))).await;
    im.sql(&format!("INSERT INTO {} (n, v) VALUES (0, 'before')", im.named(&t))).await;
    let got = im.run(plan.clone(), &statements).await;
    assert_eq!(im.nothing_in(&t, got).await.why, ImportError::TableChanged);
    im.sql(&format!("DROP TABLE {}", im.named(&t))).await;
    let under = name("under");
    im.new_table(&under).await;
    im.sql(&format!("CREATE VIEW {} AS SELECT n, v FROM {}", im.named(&t), im.named(&under))).await;
    im.run(plan, &statements).await.expect_err("a view");
    assert_eq!(im.rows_in(&under).await, 1);
    im.sql(&format!("DROP VIEW {}", im.named(&t))).await;

    println!("lock");
    // Nor does one that comes before the first row: either it has to wait, or the import sees it.
    let t = name("early");
    im.new_table(&t).await;
    let (plan, statements) = im.ready(&t, &file).await;
    let mut going = im.start(plan).await;
    going.settled().await;
    let altered = other.run(&format!("ALTER TABLE {} ADD w int", im.named(&t))).await.is_ok();
    for s in &statements {
        going.send(s).await;
    }
    going.end(ROWS).await;
    match altered {
        true => assert_eq!(im.nothing_in(&t, going.answer().await).await.why, ImportError::TableChanged),
        false => assert_eq!(going.answer().await, Ok(ROWS)),
    }

    // Another session holds a key of the file: the import gives up after its wait.
    let t = name("lock");
    im.new_table(&t).await;
    let (plan, statements) = im.ready(&t, &file).await;
    let mut other = im.session().await;
    other.must(w.begin).await;
    other.must(&format!("INSERT INTO {} (n, v) VALUES (5, 'other')", im.named(&t))).await;
    let start = Instant::now();
    let got = im.run(plan, &statements).await;
    let waited = start.elapsed();
    other.must("ROLLBACK").await;
    let failure = im.nothing_in(&t, got).await;
    assert!(matches!(failure.why, ImportError::Db(DbError::LockTimeout(_))), "{failure:?}");
    assert_eq!(failure.row, None, "a lock is no row's fault");
    assert!((4..30).contains(&waited.as_secs()), "waited {waited:?}");

    println!("last row");
    // The file's end is with the session, and the server still waits for a lock to put the rows in: it is
    // no commit, and a stop works.
    let (plan, statements) = im.ready(&t, &rows(10)).await;
    let mut other = im.session().await;
    other.must(w.begin).await;
    other.must(&format!("INSERT INTO {} (n, v) VALUES (5, 'other')", im.named(&t))).await;
    let mut going = im.start(plan).await;
    going.send(&statements[0]).await;
    going.end(10).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(going.gate.stop(), "the server was not told to commit");
    going.conn.session.cancel();
    let got = going.answer().await;
    assert!(!going.committing, "the session said that it commits");
    other.must("ROLLBACK").await;
    let why = im.nothing_in(&t, got).await.why;
    let stopped = why == ImportError::Db(DbError::Cancelled);
    // A wait for SQLite's file is not cut short.
    assert!(stopped || (!w.server && matches!(why, ImportError::Db(DbError::LockTimeout(_)))), "{why:?}");
    // A session that was stopped at its last moment does not commit.
    let (plan, statements) = im.ready(&t, &rows(10)).await;
    let mut going = im.start(plan).await;
    going.send(&statements[0]).await;
    going.settled().await;
    assert!(going.gate.stop());
    going.end(10).await;
    assert_eq!(im.nothing_in(&t, going.answer().await).await.why, ImportError::Db(DbError::Cancelled));

    println!("held");
    // Another session keeps every reader away: the table's read gives up, and says why.
    // SQLite's cannot even open the file then, which the dialog says the same way: opened before.
    let (mut other, mut reader) = (im.session().await, im.session().await);
    for sql in (w.hold)(&im.named(&t)) {
        other.must(&sql).await;
    }
    let start = Instant::now();
    let read = facts(&mut reader, im.table(&t)).await;
    let waited = start.elapsed();
    other.must(w.let_go).await;
    assert!(matches!(read, Err(DbError::LockTimeout(_) | DbError::Locked)), "{:?}", read.map(|f| f.structure));
    assert!(waited.as_secs() < 15, "waited {waited:?}");
    assert!(im.facts(&t).await.is_ok(), "once it is let go");

    // A read-only session refuses it, and one that reaches another place.
    let (plan, statements) = im.ready(&t, &file).await;
    if w.read_only {
        let mut read_only = im.open(&im.server.cfg, true).await;
        assert_eq!(facts(&mut read_only, im.table(&t)).await.err(), Some(DbError::ReadWriteRefused));
        let mut going = im.start_on(read_only, plan.clone());
        going.send(&statements[0]).await;
        going.end(statements[0].rows).await;
        let failure = im.nothing_in(&t, going.answer().await).await;
        assert_eq!(failure.why, ImportError::Db(DbError::ReadWriteRefused));
    }
    let mut elsewhere = plan.clone();
    elsewhere.place.database = "another".into();
    let got = im.run(elsewhere, &statements).await;
    assert!(matches!(im.nothing_in(&t, got).await.why, ImportError::Database { .. }));
    // So does one whose user, time zone or limit is not that of the check.
    let others: [fn(&mut ImportPlace); 3] = [
        |p| p.user = Some("another".into()),
        |p| p.time_zone = Some("another".into()),
        |p| p.most_bytes = Some(p.most_bytes.map_or(1, |n| n + 1)),
    ];
    for other in others {
        let mut plan = plan.clone();
        other(&mut plan.place);
        let got = im.run(plan, &statements).await;
        assert_eq!(im.nothing_in(&t, got).await.why, ImportError::SessionChanged);
    }

    if w.server {
        connection_lost(im, w, prefix).await;
        lost_in_the_search(im, prefix).await;
        line_silent(im, prefix).await;
        undecided(im, prefix).await;
    }
}

/// Why an import of `file` into table `name` failed, with nothing left of it, and whether the session looked
/// for the row.
async fn whole(im: &Imports<'_>, name: &str, file: &[Vec<Option<String>>]) -> (ImportFailure, bool) {
    let (plan, statements) = im.ready(name, file).await;
    let mut going = im.start(plan).await;
    for s in &statements {
        going.send(s).await;
    }
    going.end(statements.iter().map(|s| s.rows).sum()).await;
    let got = going.answer().await;
    (im.nothing_in(name, got).await, going.searched)
}

/// The row the server refused is named, wherever it is in its statement and whatever it breaks; where a
/// wrong one could be named, none is. Nothing is left of the tries.
async fn the_refused_row(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    let t = format!("{prefix}refused");
    let (of, parent) = (im.named(&t), im.named(&format!("{prefix}parent")));
    // A foreign key of SQLite names a table of its own schema only.
    let to = |name: &str| if im.server.format == EditFormat::Sqlite { name.to_string() } else { im.named(name) };
    im.sql(&format!("CREATE TABLE {parent} (n int NOT NULL PRIMARY KEY)")).await;
    im.sql(&format!("INSERT INTO {parent} (n) VALUES (1)")).await;
    im.sql(&format!(
        "CREATE TABLE {of} (n int NOT NULL PRIMARY KEY, u int UNIQUE, v varchar(40), p int, \
         CHECK (v <> 'bad'), FOREIGN KEY (p) REFERENCES {} (n))",
        to(&format!("{prefix}parent"))
    ))
    .await;
    im.sql(&format!("INSERT INTO {of} (n, u, v, p) VALUES (0, 0, 'before', 1)")).await;
    let file: Vec<_> = (1..=ROWS).map(|i| vec![text(i), text(i), text(format!("row {i}")), text(1)]).collect();
    // Of a statement that is neither the first nor the last.
    let (_, statements) = im.ready(&t, &file).await;
    let (first, rows) = (statements[1].first, statements[1].rows);
    let last = first + rows - 1;
    type Broken = fn(&mut Vec<Option<String>>);
    let breaks: [(&str, Broken); 4] = [
        ("key", |r| r[0] = text(0)),
        ("unique", |r| r[1] = text(0)),
        ("check", |r| r[2] = text("bad")),
        ("foreign key", |r| r[3] = text(7)),
    ];
    let said = im.server.format != EditFormat::Sqlite;
    let run = async |file: &[Vec<Option<String>>]| {
        let (failure, searched) = whole(im, &t, file).await;
        assert_eq!(failure.at, Some((first, first + rows - 1)), "{failure:?}");
        assert!(!failure.lost);
        (failure, searched)
    };
    for (what, broken) in breaks {
        for bad in [first, first + rows / 2, last] {
            let mut file = file.clone();
            broken(&mut file[bad as usize - 1]);
            let (failure, searched) = run(&file).await;
            // SQLite does not say which key is taken, and an earlier row may have it as well.
            let named = said || !matches!(what, "key" | "unique");
            let row = named.then_some((bad, bad));
            assert_eq!((failure.row, searched), (row, named), "{what}: {failure:?}");
            assert!(!failure.taken_alone);
        }
    }
    // In the first statement, which SQL Server gets before the table is read.
    let mut early = file.clone();
    early[4][0] = text(0);
    assert_eq!(whole(im, &t, &early).await.0.row, Some((5, 5)));
    // Two of them: the one the server names is, or none.
    let mut two = file.clone();
    two[first as usize + 10][3] = text(7);
    two[first as usize + 20][3] = text(7);
    let row = run(&two).await.0.row;
    assert_eq!(row, Some((first + 11, first + 11)));
    // The key of a row in the same statement; and of one in the statement before, which is not there any
    // more when the rows are tried again.
    // Both at once are refused with the same words, so of the first two none is named but in the first
    // statement. SQLite does not say the key at all.
    let mut twice = file.clone();
    for before in [first, 1] {
        twice[last as usize - 1][0] = text(before);
        let (failure, searched) = run(&twice).await;
        assert_eq!((failure.row, failure.taken_alone, searched), (None, said, said), "{before}: {failure:?}");
        assert!(failure.key, "{failure:?}");
    }
    twice[first as usize + 9][0] = text(1);
    let failure = run(&twice).await.0;
    assert_eq!((failure.row, failure.taken_alone), (None, said), "{failure:?}");
    let mut early = file.clone();
    early[8][0] = text(4);
    assert_eq!(whole(im, &t, &early).await.0.row, Some((9, 9)));

    // The table numbers the rows, with other numbers for every try: PostgreSQL's words have them.
    let t = format!("{prefix}refused_numbers");
    let number = match im.server.format {
        EditFormat::Postgres => "int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
        EditFormat::MySql(_) | EditFormat::MariaDb => "int AUTO_INCREMENT PRIMARY KEY",
        EditFormat::Mssql => "int IDENTITY(1, 1) PRIMARY KEY",
        EditFormat::Sqlite => "INTEGER PRIMARY KEY",
    };
    let of = im.named(&t);
    im.sql(&format!("CREATE TABLE {of} (v varchar(40), n {number}, CHECK (v <> 'bad'))")).await;
    im.sql(&format!("INSERT INTO {of} (v) VALUES ('before')")).await;
    let mut unnumbered: Vec<_> = (1..=ROWS).map(|i| vec![text(format!("row {i}"))]).collect();
    unnumbered[last as usize - 2][0] = text("bad");
    assert_eq!(whole(im, &t, &unnumbered).await.0.row, Some((last - 1, last - 1)));

    // A key to the table itself: its rows may need the ones before them, so nothing is tried.
    let t = format!("{prefix}refused_self");
    let of = im.named(&t);
    im.sql(&format!(
        "CREATE TABLE {of} (n int NOT NULL PRIMARY KEY, v varchar(40), up int, FOREIGN KEY (up) REFERENCES {} (n))",
        to(&t)
    ))
    .await;
    im.sql(&format!("INSERT INTO {of} (n, v) VALUES (0, 'before')")).await;
    let mut chain: Vec<_> = (1..=ROWS).map(|i| vec![text(i), text("v"), text(i - 1)]).collect();
    chain[last as usize - 1][2] = text(-1);
    let (failure, searched) = whole(im, &t, &chain).await;
    assert_eq!((failure.at, failure.row, searched), (Some((first, first + rows - 1)), None, false), "{failure:?}");
    let mut early = chain.clone();
    early[4][2] = text(-1);
    let (failure, searched) = whole(im, &t, &early).await;
    assert_eq!((failure.row, searched), (None, false), "{failure:?}");

    // Other keys may be said with the same words: a long one is cut, and the values of several columns are put
    // together. The server refuses the row whose key is in an earlier statement, and never the one after it.
    let wide = if im.server.format == EditFormat::Mssql { "nvarchar(100)" } else { "varchar(100)" };
    let long = |last: char| format!("{}{last}", "한".repeat(30));
    let keys = [
        ("u", ["x".into(), long('a')], ["x".into(), long('b')]),
        ("a, u", ["a".into(), "b-c".into()], ["a-b".into(), "c".into()]),
        ("a, u", ["a".into(), "b, c".into()], ["a, b".into(), "c".into()]),
    ];
    for (i, (unique, earlier, held)) in keys.into_iter().enumerate() {
        let t = format!("{prefix}refused_words{i}");
        let of = im.named(&t);
        im.sql(&format!(
            "CREATE TABLE {of} (n int NOT NULL PRIMARY KEY, a varchar(20) NOT NULL, u {wide} NOT NULL, UNIQUE ({unique}))"
        ))
        .await;
        let [a, u] = &held;
        let n = if im.server.format == EditFormat::Mssql { "N" } else { "" };
        im.sql(&format!("INSERT INTO {of} (n, a, u) VALUES (0, '{a}', {n}'{u}')")).await;
        let mut file: Vec<_> = (1..=ROWS).map(|i| vec![text(i), text("z"), text(format!("u{i}"))]).collect();
        for (at, [a, u]) in [(4, &earlier), (first as usize + 6, &earlier), (first as usize + 32, &held)] {
            (file[at][1], file[at][2]) = (text(a), text(u));
        }
        let (failure, _) = whole(im, &t, &file).await;
        assert_eq!(
            (failure.at, failure.row),
            (Some((first, first + rows - 1)), None),
            "{unique} {held:?}: {failure:?}"
        );
        assert!(failure.key, "{failure:?}");
        im.sql(&format!("DROP TABLE {of}")).await;
    }

    // A check that reads the table is no matter of one row either.
    if let Some((make, call, drop)) = w.reads {
        let t = format!("{prefix}refused_reads");
        let (of, f) = (im.named(&t), im.named(&format!("{prefix}reads")));
        im.sql(&format!("CREATE TABLE {of} (n int NOT NULL PRIMARY KEY, v varchar(40), up int)")).await;
        im.sql(&format!("INSERT INTO {of} (n, v) VALUES (0, 'before')")).await;
        im.sql(&make(&of, &f)).await;
        im.sql(&format!("ALTER TABLE {of} ADD CHECK ({})", call(&f))).await;
        let mut chain: Vec<_> = (1..=ROWS).map(|i| vec![text(i), text("v"), None]).collect();
        chain[first as usize + 6][2] = text(3);
        chain[first as usize + 32][2] = text(-1);
        let (failure, searched) = whole(im, &t, &chain).await;
        assert_eq!((failure.at, failure.row, searched), (Some((first, first + rows - 1)), None, false), "{failure:?}");
        im.sql(&format!("DROP TABLE {of}")).await;
        im.sql(&drop(&f)).await;
    }

    // Nor when that key came after the check. Some servers say that this is another table then.
    if im.server.format != EditFormat::Sqlite {
        let t = format!("{prefix}refused_late");
        let of = im.named(&t);
        im.sql(&format!("CREATE TABLE {of} (n int NOT NULL PRIMARY KEY, v varchar(40), up int)")).await;
        im.sql(&format!("INSERT INTO {of} (n, v) VALUES (0, 'before')")).await;
        let (plan, statements) = im.ready(&t, &chain).await;
        im.sql(&format!("ALTER TABLE {of} ADD FOREIGN KEY (up) REFERENCES {of} (n)")).await;
        let failure = im.nothing_in(&t, im.run(plan, &statements).await).await;
        println!("a key to itself after the check: {:?} at {:?}", failure.why, failure.at);
        assert_eq!(failure.row, None, "{failure:?}");
    }

    // A trigger would run again for every try.
    if !format(im.server.format).refuses_triggers() {
        let t = format!("{prefix}refused_trigger");
        im.new_table(&t).await;
        let g = format!("{prefix}rg");
        im.sql(&(w.trigger)(&im.named(&t), &g, "one")).await;
        let mut bad = self::rows(ROWS);
        bad[ROWS as usize - 1][0] = text(0);
        let (failure, searched) = whole(im, &t, &bad).await;
        assert_eq!((failure.row, searched), (None, false), "{failure:?}");
        im.sql(&(w.no_trigger)(&im.named(&t), &g)).await;
    }
}

/// The line goes silent, or ends, while the session looks for the refused row: no row is kept, and that is
/// said in time.
async fn lost_in_the_search(im: &Imports<'_>, prefix: &str) {
    let (address, at) = through(&im.server.cfg);
    for cut in [false, true] {
        let t = format!("{prefix}search_{cut}");
        println!("lost in the search, cut: {cut}");
        im.new_table(&t).await;
        let mut file = rows(ROWS);
        let (_, whole) = im.ready(&t, &file).await;
        file[whole[1].first as usize + 4][0] = text(0);
        let (plan, statements) = im.ready(&t, &file).await;
        let proxy = Proxy::to(address.clone()).await;
        let mut going = im.start_on(im.open(&at(proxy.port), false).await, plan);
        going.send(&statements[0]).await;
        going.settled().await;
        // It takes some tries, so the first is still on its way.
        proxy.slow.store(true, Ordering::SeqCst);
        going.send(&statements[1]).await;
        going.searching().await;
        let start = Instant::now();
        if cut {
            proxy.cut()
        } else {
            proxy.hang(true)
        }
        let failure = going.answer().await.expect_err("a row was refused");
        let took = start.elapsed();
        println!("answered after {took:?}");
        assert_eq!((failure.row, failure.left, failure.lost), (None, Left::Nothing, false));
        assert!(matches!(failure.why, ImportError::Db(DbError::Server(_))), "why the row was refused");
        assert!(took < Duration::from_secs(if cut { 5 } else { 20 }), "{took:?}");
        drop(going);
        proxy.cut();
        assert_eq!(im.rows_in(&t).await, 1);
    }
}

/// The connection ends while the server is at a statement, before the commit, while its answer is on the way,
/// and before the commit reached the server. The last two look the same from here: every row is there, or none
/// is. Before the commit was sent none is, and the app says so.
async fn connection_lost(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    let (address, at) = through(&im.server.cfg);
    let file = rows(ROWS);
    let cases = [("statement", false, 1), ("lost", false, 1), ("answer", true, ROWS + 1), ("commit", true, 1)];
    for (what, unknown, there) in cases {
        let t = format!("{prefix}{what}");
        println!("the connection: {what}");
        im.new_table(&t).await;
        let (plan, statements) = im.ready(&t, &file).await;
        let proxy = Proxy::to(address.clone()).await;
        let mut going = im.start_on(im.open(&at(proxy.port), false).await, plan);
        // The last statement waits for this session's row of the same key.
        let mut other = im.session().await;
        if what == "statement" {
            other.must(w.begin).await;
            other.must(&format!("INSERT INTO {} (n, v) VALUES ({ROWS}, 'held')", im.named(&t))).await;
        }
        for s in &statements {
            going.send(s).await;
        }
        going.settled().await;
        if what != "statement" {
            proxy.answered(im, &t, ROWS + 1).await;
        }
        let way = match what {
            "answer" => Some(proxy.to_client.clone()),
            "commit" => Some(proxy.to_server.clone()),
            _ => None,
        };
        match way {
            // It looks at the table once more between the file's end and the commit, which goes as text.
            Some(way) if im.server.format == datarig_core::driver::EditFormat::Postgres => {
                *proxy.at_commit.lock().unwrap() = Some(way)
            }
            Some(way) => way.store(false, Ordering::SeqCst),
            None => {}
        }
        if unknown {
            going.end(ROWS).await;
            going.said_commit().await;
            // The rows are there for all once the server took the commit.
            let start = Instant::now();
            while what == "answer" && im.rows_in(&t).await != there {
                assert!(start.elapsed() < MOST, "{what}: the server did not commit");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        proxy.cut();
        if !unknown {
            tokio::time::sleep(Duration::from_millis(200)).await;
            going.end(ROWS).await;
        }
        let failure = going.answer().await.expect_err("the connection was cut");
        // Cut before the commit, the session may see it only as it sends it.
        if unknown {
            assert_eq!(failure.left, Left::Unknown, "{what}: {failure:?}");
        }
        if what == "statement" {
            assert_eq!((&failure.left, going.committing), (&Left::Nothing, false), "{what}");
            other.must("ROLLBACK").await;
        }
        if failure.left == Left::Unknown {
            assert_eq!(failure.why, ImportError::Db(DbError::CommitUnknown), "{what}");
        }
        // The server takes a moment to see that the connection is gone.
        let start = Instant::now();
        while im.rows_in(&t).await != there && start.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(im.rows_in(&t).await, there, "{what}: rows in the table");
    }
}

/// The line goes silent without an end, under the rows and with the commit on its way: once the app drops
/// the session its connection is closed, and the table has none of the rows, or all of them.
async fn line_silent(im: &Imports<'_>, prefix: &str) {
    let (address, at) = through(&im.server.cfg);
    for commit in [false, true] {
        let t = format!("{prefix}silent_{}", if commit { "commit" } else { "rows" });
        println!("the line is silent: {t}");
        im.new_table(&t).await;
        let (plan, statements) = im.ready(&t, &rows(ROWS)).await;
        let proxy = Proxy::to(address.clone()).await;
        let mut going = im.start_on(im.open(&at(proxy.port), false).await, plan);
        let (last, before) = statements.split_last().unwrap();
        for s in before {
            going.send(s).await;
        }
        if commit {
            going.send(last).await;
        }
        going.settled().await;
        assert_eq!(proxy.open.load(Ordering::SeqCst), 1);
        if commit {
            proxy.answered(im, &t, ROWS + 1).await;
            match im.server.format {
                datarig_core::driver::EditFormat::Postgres => {
                    *proxy.at_commit.lock().unwrap() = Some(proxy.to_client.clone());
                }
                _ => proxy.to_client.store(false, Ordering::SeqCst),
            }
            going.end(ROWS).await;
        } else {
            proxy.to_client.store(false, Ordering::SeqCst);
            proxy.to_server.store(false, Ordering::SeqCst);
            going.send(last).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(going.gate.stop(), !commit);
        if !commit {
            going.conn.session.cancel();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let start = Instant::now();
        going.gives_up();
        going.conn.session.close();
        while proxy.session_open() {
            assert!(start.elapsed() < Duration::from_secs(15), "{t}: the connection is still open");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        println!("closed after {:?}", start.elapsed());
        proxy.cut();
        let there = if commit { ROWS + 1 } else { 1 };
        while im.rows_in(&t).await != there {
            assert!(start.elapsed() < Duration::from_secs(40), "{t}: {} rows", im.rows_in(&t).await);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// The line hangs with the commit on its way to the server, which keeps the transaction open; the app leaves.
/// The query the report gives says that it is not decided, then what the rows say: once the line is back and
/// brings the commit, or once it is gone and the server rolls back. With a key and without one.
async fn undecided(im: &Imports<'_>, prefix: &str) {
    use datarig_core::edit::Decided;
    let (address, at) = through(&im.server.cfg);
    let f = format(im.server.format);
    let mssql = im.server.format == datarig_core::driver::EditFormat::Mssql;
    // The line comes back after the app left, while it waits, or never.
    for (back, left) in [(true, true), (true, false), (false, true)] {
        let t = format!("{prefix}open_{back}_{left}");
        println!("undecided: {t}");
        im.new_table(&t).await;
        let (plan, statements) = im.ready(&t, &rows(10)).await;
        let proxy = Proxy::to(address.clone()).await;
        let user = plan.place.user.clone();
        let mut going = im.start_on(im.open(&at(proxy.port), false).await, plan);
        going.send(&statements[0]).await;
        going.settled().await;
        proxy.answered(im, &t, 11).await;
        match im.server.format {
            datarig_core::driver::EditFormat::Postgres => {
                *proxy.at_commit.lock().unwrap() = Some(proxy.to_server.clone());
            }
            _ => proxy.to_server.store(false, Ordering::SeqCst),
        }
        going.end(10).await;
        let mark = going.said_commit().await;
        let mark = mark.as_deref().map(|id| datarig_core::edit::Mark { id, user: user.as_deref() });
        tokio::time::sleep(Duration::from_millis(500)).await;
        if left {
            going.gives_up();
            going.conn.session.close();
            let start = Instant::now();
            while proxy.session_open() {
                assert!(start.elapsed() < MOST, "{t}: the connection is still open");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        let key = format!("{} = 1", f.column("n"));
        let asked = [Some(&*key), None].map(|key| f.decided(&im.table(&t), key, mark.as_ref()));
        let ask =
            async |sql: &Option<String>| im.sql(sql.as_deref().expect("a query")).await.remove(0).remove(0).unwrap();
        for (sql, how) in &asked {
            // Only one that waits for the commit has no answer: a slow server is given time for the others.
            let most = match how {
                Decided::Waits | Decided::WaitsOnly => Duration::from_secs(1),
                _ => MOST,
            };
            let now = tokio::time::timeout(most, ask(sql)).await;
            match how {
                Decided::Status => assert_eq!(now.as_deref(), Ok("in progress")),
                Decided::Session => assert_eq!(now.as_deref(), Ok("1")),
                Decided::Waits | Decided::WaitsOnly => assert!(now.is_err(), "{sql:?}: {now:?}"),
                Decided::Now | Decided::Nothing => panic!("{how:?}"),
            }
        }
        match back {
            true => proxy.to_server.store(true, Ordering::SeqCst),
            false => proxy.cut(),
        }
        // SQL Server may roll back when it finds the end of the connection behind the commit: its rows say what
        // it did, once it has.
        let committed = if mssql && left { im.rows_in(&t).await == 11 } else { back };
        for (sql, how) in &asked {
            let want = match (how, committed) {
                (Decided::Status, true) => "committed",
                (Decided::Status, false) => "aborted",
                (Decided::Waits, true) => "1",
                (Decided::WaitsOnly, true) => "11",
                (Decided::WaitsOnly, false) => "1",
                _ => "0",
            };
            let start = Instant::now();
            loop {
                let said = ask(sql).await;
                if said == want {
                    break;
                }
                // Only one that says that it is not decided changes.
                assert!(said == "in progress" || (*how == Decided::Session && said == "1"), "{sql:?}: {said}");
                assert!(start.elapsed() < Duration::from_secs(20), "{sql:?}: {said}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        println!("committed: {committed}");
        assert_eq!(im.rows_in(&t).await, if committed { 11 } else { 1 });
    }
}
