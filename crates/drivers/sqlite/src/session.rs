//! One session: the thread that owns its connection, and the loop that answers its commands in
//! order. The connection never leaves the thread; the app's side holds only the command channel
//! and the canceller ([`SqliteCanceller`]).
//!
//! **Opening.** The file is opened read-only for a metadata session and for a query session of
//! a read-only profile, read-write for any other query session (`open`). A session opened
//! read-only opens only on the engine's verdict on what the connection proved
//! (`SessionRules::read_only_open`): the file opened read-only and `query_only` on. A query
//! session then runs what it starts with (`ConnectOptions::session_sql`), each statement judged
//! again here (`sql::risk::sqlite::session_set`). `DbEvent::Server` comes once all of that
//! went well, then `Encryption` and `Connected`.
//!
//! **Cancel.** A cancel belongs to its run ([`CancelMark`]): asked while the run waits, it stops
//! it before it starts; asked while it runs, the library interrupts the connection's statement
//! (its interrupt handle, behind the same lock a run takes to start, so it never reaches a
//! later run), and the progress handler stops it at its next steps if the interrupt came before
//! the statement started. A session the app dropped stops its statement the same way, and its
//! thread ends with the connection.

use crate::apply;
use crate::busy;
use crate::engine::{capabilities, facts};
use crate::errors::{db_error, not_writable};
use crate::import;
use crate::manual::{self, ManualTx};
use crate::meta;
use crate::open::{self, Access, Barrier, DbFile};
use crate::own;
use crate::query;
use datarig_core::driver::{
    CancelMark, Canceller, ConnectOptions, DbCommand, DbError, DbEvent, ServerEnd, SessionRole, SessionStatement,
    TxRule,
};
use datarig_core::edit::Place;
use datarig_core::engine::{OpenVerdict, ReadOnlyProof};
use datarig_core::fault::Fault;
use datarig_core::held::Hold;
use datarig_core::tls::Encryption;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, InterruptHandle, MAIN_DB, TransactionState};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Steps of the library's virtual machine between two looks of the progress handler.
/// Not to be made much smaller: a look at every step can stop the library inside the `ATTACH` of
/// its own that a `VACUUM` makes, which leaves its empty temporary database attached, and every
/// later `VACUUM` of the session then fails ("too many attached databases").
const STEPS_BETWEEN_LOOKS: i32 = 1000;

/// How long a query session waits for a file another connection locks when the profile has no
/// lock wait limit. The app's own metadata session reads the file too (at connect, and for the
/// explorer), each read holding it for a few milliseconds (a file of 2000 tables: a write waited
/// at most 35 ms beside the connect's reads in a debug build): a write must not fail for those.
/// A lock held longer than this is another program's, and fails the statement as before.
pub const OWN_READS_WAIT: Duration = Duration::from_millis(250);

/// How long the last session that may write waits for others as it closes, to move the rows of the
/// `-wal` file into the database.
const SETTLE_WAIT: Duration = Duration::from_millis(250);

/// How long the metadata session's first read holds the file before it reads the schema: zero
/// but in tests, which hold it to show that a write waits for the app's own reads.
static HOLD_FIRST_META_READ: Mutex<Duration> = Mutex::new(Duration::ZERO);

/// Tests only: hold the next metadata sessions' first read open for `d` (zero: not at all).
#[doc(hidden)]
pub fn hold_first_meta_read(d: Duration) {
    *HOLD_FIRST_META_READ.lock().unwrap_or_else(PoisonError::into_inner) = d;
}

/// The connection's interrupt handle, once it is open, behind the lock a run takes to start.
type Gate = Arc<Mutex<Option<InterruptHandle>>>;

fn lock(gate: &Gate) -> MutexGuard<'_, Option<InterruptHandle>> {
    gate.lock().unwrap_or_else(PoisonError::into_inner)
}

/// When the statement running now must stop (a count's time limit), if it must: the progress
/// handler stops it then.
#[derive(Clone, Default)]
pub(crate) struct Deadline(Arc<Mutex<Option<Instant>>>);

impl Deadline {
    /// Stop the next statements `limit` from now (`None`: never).
    pub(crate) fn set(&self, limit: Option<Duration>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = limit.and_then(|l| Instant::now().checked_add(l));
    }

    /// Whether it has passed.
    pub(crate) fn passed(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|d| Instant::now() >= d)
    }
}

/// Stops the run a session is at. The app's side holds the only strong reference: the session's
/// thread holds a weak one, so it sees when the app dropped the session.
pub(crate) struct SqliteCanceller {
    mark: Arc<CancelMark>,
    /// The `EndTx` whose commit is to stop waiting (0: none).
    stopped: Arc<AtomicU64>,
    gate: Gate,
}

impl SqliteCanceller {
    pub(crate) fn new() -> Self {
        Self { mark: Arc::default(), stopped: Arc::default(), gate: Arc::default() }
    }
}

impl Canceller for SqliteCanceller {
    fn cancel(&self, run: u64) {
        let handle = lock(&self.gate);
        if self.mark.ask(run)
            && let Some(h) = handle.as_ref()
        {
            h.interrupt();
        }
    }

    fn stop_commit(&self, id: u64) {
        self.stopped.store(id, Ordering::SeqCst);
    }
}

/// What a session's loop works with.
pub(crate) struct Served<'c> {
    pub(crate) conn: &'c Connection,
    /// Its file, as it was when it was opened.
    pub(crate) hold: &'c Hold,
    /// What keeps the connection to its own file, but for its `VACUUM`.
    pub(crate) barrier: Barrier,
    pub(crate) events: UnboundedSender<DbEvent>,
    pub(crate) rx: UnboundedReceiver<DbCommand>,
    pub(crate) mark: Arc<CancelMark>,
    alive: Weak<SqliteCanceller>,
    /// Rows per page.
    pub(crate) page: usize,
    /// The session's file is open read-only.
    pub(crate) read_only: bool,
    /// A transaction block is open (the connection is out of autocommit), as last said.
    pub(crate) block: bool,
    /// The open transaction holds the file's write lock, as last said.
    pub(crate) locked: bool,
    /// It keeps a lock to read the file, as last said.
    reading: bool,
    /// The transaction opened for manual commit, and what the run going on did about it.
    pub(crate) manual: ManualTx,
    /// The statement that just failed may have committed ([`DbError::WriteUnknown`]).
    pub(crate) unknown: bool,
    /// How often the schema of each database that the last run read rows of had been changed, by its name.
    pub(crate) read_under: std::collections::BTreeMap<String, i64>,
    /// The run going on committed something.
    pub(crate) committed: bool,
    /// When the running statement must stop, if it must.
    pub(crate) deadline: Deadline,
    /// The `EndTx` the user stopped ([`Canceller::stop_commit`]), and the one served now.
    stopped: Arc<AtomicU64>,
    ending: Rc<Cell<u64>>,
}

/// What comes after a command was answered.
pub(crate) enum Next {
    /// The next command from the app.
    Wait,
    /// This command, which came while a result was held and ended it.
    Serve(DbCommand),
    /// The session ends: its connection closes.
    End,
}

impl Served<'_> {
    pub(crate) fn send(&self, event: DbEvent) {
        // A closed channel: the app dropped the session, and waits for nothing.
        let _ = self.events.send(event);
    }

    /// Refuses to write or commit when the path of the file leads elsewhere now: what is written
    /// would not be in the file the user finds there.
    pub(crate) fn in_place(&self) -> Result<(), DbError> {
        match self.hold.astray() {
            Some(astray) => Err(DbError::FileAstray { astray, committed: false }),
            None => Ok(()),
        }
    }

    /// Failure `error`, as what it is when the file went after the look before it and the library
    /// refused to write for that.
    pub(crate) fn why(&self, error: DbError) -> DbError {
        match not_writable(&error) && !self.read_only {
            true => self.in_place().err().unwrap_or(error),
            false => error,
        }
    }

    /// Something was refused for `error`: which files are left beside the path is said too.
    pub(crate) fn say_refused(&self, error: Option<DbError>) {
        if let Some(DbError::FileAstray { astray, .. }) = error.filter(|_| !self.read_only) {
            self.send(DbEvent::FileAstray { astray, committed: false });
        }
    }

    /// Something was committed, and its answer sent: whether it is in the file at the path. The
    /// look before it cannot tell, as the file may go between the two.
    pub(crate) fn say_committed(&self) {
        if let Some(astray) = self.hold.astray().filter(|_| !self.read_only) {
            self.send(DbEvent::FileAstray { astray, committed: true });
        }
    }

    /// Whether the app dropped the session.
    pub(crate) fn dropped(&self) -> bool {
        self.alive.strong_count() == 0
    }

    /// The next command, `None` once the app dropped the session.
    pub(crate) fn recv(&mut self) -> Option<DbCommand> {
        let cmd = self.rx.blocking_recv()?;
        (!self.dropped()).then_some(cmd)
    }

    /// Serves `EndTx` `id` with `end`: whether the user stopped it is asked while it waits.
    pub(crate) fn while_ending<T>(&self, id: u64, end: impl FnOnce() -> T) -> T {
        self.ending.set(id);
        let ended = end();
        self.ending.set(0);
        ended
    }

    /// Says that a commit which was held up keeps new readers out: the library holds on to the
    /// lock it waited with while the transaction is open. In WAL a commit waits for no reader.
    pub(crate) fn readers_wait(&self) {
        let mode = self.conn.pragma_query_value(Some("main"), "journal_mode", |r| r.get::<_, String>(0));
        if !self.conn.is_autocommit() && mode.is_ok_and(|m| !m.eq_ignore_ascii_case("wal")) {
            self.send(DbEvent::ReadersWait);
        }
    }

    /// Whether the user stopped `EndTx` `id`.
    pub(crate) fn end_stopped(&self, id: u64) -> bool {
        self.stopped.load(Ordering::SeqCst) == id
    }

    /// The failure `e`, a lock that was not waited for to the end as the run was cancelled said
    /// as that.
    pub(crate) fn or_cancelled(&self, e: DbError) -> DbError {
        match e {
            DbError::LockTimeout(_) if self.mark.asked() => DbError::Cancelled,
            e => e,
        }
    }

    /// Reports the transaction block opening or closing after a statement of run `id`
    /// (`failed`: one that failed, so a block it closed was rolled back by the library). One the
    /// run opened for manual commit is said open only once its statement succeeded.
    pub(crate) fn tx_after(&mut self, id: u64, failed: bool) {
        self.block_after(id, failed);
        // Not for a transaction that is not said open yet (it goes with its failed run).
        // Of the file alone: the session's temporary tables are its own, and lock nobody out.
        let locked = self.block && matches!(self.conn.transaction_state(Some(MAIN_DB)), Ok(TransactionState::Write));
        if locked != self.locked {
            self.locked = locked;
            self.send(DbEvent::FileLocked(locked));
        }
        // Outside a block a statement that was not read to its end reads until it goes.
        if self.block {
            self.say_reading();
        }
    }

    /// Reports that the session began or ended to keep a lock to read the file, when it did. After
    /// `PRAGMA locking_mode = EXCLUSIVE` it keeps what it locked also once a transaction ended.
    pub(crate) fn say_reading(&mut self) {
        let mode = self.conn.pragma_query_value(Some("main"), "locking_mode", |r| r.get::<_, String>(0));
        let reading = matches!(self.conn.transaction_state(Some(MAIN_DB)), Ok(TransactionState::Read))
            || mode.is_ok_and(|m| m.eq_ignore_ascii_case("exclusive"));
        if reading != self.reading {
            self.reading = reading;
            self.send(DbEvent::FileRead(reading));
        }
    }

    fn block_after(&mut self, id: u64, failed: bool) {
        let block = !self.conn.is_autocommit();
        let unknown = std::mem::take(&mut self.unknown);
        if !block {
            self.manual.closed();
        }
        if block == self.block || (failed && block && self.manual.unsaid()) {
            return;
        }
        if block && let Some(index) = self.manual.said() {
            self.send(DbEvent::ManualBegun { id, index });
        }
        if !block && failed {
            let how = if unknown { ServerEnd::Unknown } else { ServerEnd::RolledBack };
            self.send(DbEvent::TxClosedBy { id, how });
        }
        self.block = block;
        self.send(DbEvent::Block(block));
        self.send(DbEvent::TxOpen(block));
    }
}

/// The session's thread. A panic in it (a bug, here or in the library's crate) still ends the
/// session with one reported failure: `ConnectFailed` before it connected, `Lost` after.
pub(crate) fn run(
    file: DbFile,
    role: SessionRole,
    opts: ConnectOptions,
    events: UnboundedSender<DbEvent>,
    rx: UnboundedReceiver<DbCommand>,
    canceller: Weak<SqliteCanceller>,
) {
    let connected = AtomicBool::new(false);
    let failing = events.clone();
    if datarig_core::panics::catch(|| serve(file, role, opts, events, rx, canceller, &connected)).is_err() {
        let error = DbError::Connection(Fault::other("internal error in the SQLite driver (it panicked)"));
        let _ = failing.send(match connected.load(Ordering::SeqCst) {
            true => DbEvent::Lost { error },
            false => DbEvent::ConnectFailed { error, auth: false },
        });
    }
}

fn serve(
    file: DbFile,
    role: SessionRole,
    opts: ConnectOptions,
    events: UnboundedSender<DbEvent>,
    rx: UnboundedReceiver<DbCommand>,
    canceller: Weak<SqliteCanceller>,
    connected: &AtomicBool,
) {
    let failed = |error: DbError| {
        let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
    };
    // A metadata session only reads; a query session follows the profile's policy.
    let access = match role {
        SessionRole::Query if !opts.read_only => Access::ReadWrite,
        SessionRole::Query | SessionRole::Meta | SessionRole::Monitor => Access::ReadOnly,
    };
    // A query session waits for a file another connection locks as long as its lock wait limit,
    // and briefly without one (the app's own reads: [`OWN_READS_WAIT`]); a metadata session
    // never waits.
    let busy = match role {
        SessionRole::Query => opts.lock_wait.unwrap_or(OWN_READS_WAIT),
        SessionRole::Meta | SessionRole::Monitor => Duration::ZERO,
    };
    // Another program ended in a transaction and left it in the file: a profile that may write
    // has the library undo it, before a session that only reads is opened (it could not).
    let undone = match !opts.read_only && open::holds_unfinished(&file) {
        true => match open::open(&file, Access::ReadWrite, busy) {
            Ok(_) => true,
            Err(e) => {
                return failed(match db_error(e) {
                    // Another connection is at it.
                    DbError::LockTimeout(s) if !busy.is_zero() => DbError::LockTimeout(s),
                    DbError::LockTimeout(_) => DbError::Locked,
                    // It may not be written, or its folder.
                    _ => DbError::UnfinishedTransaction,
                });
            }
        },
        false => false,
    };
    let opened = open::open_with(&file, access, busy);
    let (mut conn, barrier) = match opened {
        Ok(opened) => opened,
        // A session that does not wait found the file locked: it did not wait for the lock.
        Err(e) if busy.is_zero() => return failed(meta::read_error(e)),
        Err(e) => return failed(db_error(e)),
    };
    if access == Access::ReadOnly {
        let proof = match open::read_only_check(&conn) {
            Ok(check) if check.is_read_only() => ReadOnlyProof::Confirmed,
            Ok(check) => ReadOnlyProof::Unconfirmed(format!(
                "file opened read-only: {}, query_only: {}",
                check.file, check.query_only
            )),
            Err(e) => ReadOnlyProof::Unconfirmed(e.to_string()),
        };
        match crate::engine::spec().session.read_only_open(role, proof) {
            OpenVerdict::Open => {}
            OpenVerdict::Refused(detail) | OpenVerdict::OpenUnconfirmed(detail) => {
                return failed(DbError::Connection(Fault::other(detail)));
            }
            OpenVerdict::OpenPerTransaction => {
                return failed(DbError::Connection(Fault::other(datarig_core::engine::READ_ONLY_NOT_PROVEN)));
            }
        }
    }
    if role == SessionRole::Query
        && let Err(error) = start_statements(&conn, &opts.session_sql)
    {
        return failed(error);
    }
    let Some(own) = canceller.upgrade() else {
        // The app dropped the session before it opened: nothing to serve.
        return;
    };
    let (mark, gate, stopped) = (own.mark.clone(), own.gate.clone(), own.stopped.clone());
    drop(own);
    *lock(&gate) = Some(conn.get_interrupt_handle());
    let deadline = Deadline::default();
    let (look_mark, look_alive, look_deadline) = (mark.clone(), canceller.clone(), deadline.clone());
    let stop = move || look_alive.strong_count() == 0 || look_mark.asked() || look_deadline.passed();
    if let Err(e) = conn.progress_handler(STEPS_BETWEEN_LOOKS, Some(stop)) {
        return failed(db_error(e));
    }
    // The first read may have made the files of WAL.
    conn.hold().note();
    // A lock is waited for until the run is cancelled, or the commit asked for is stopped (a
    // cancel is for a run: one before it says nothing of the commit), or the app is gone.
    let ending = Rc::new(Cell::new(0));
    let (wait_mark, wait_alive, wait_stopped, wait_ending) =
        (mark.clone(), canceller.clone(), stopped.clone(), ending.clone());
    let give_up = move || {
        let asked = match wait_ending.get() {
            0 => wait_mark.asked(),
            id => wait_stopped.load(Ordering::SeqCst) == id,
        };
        asked || wait_alive.strong_count() == 0
    };
    if let Err(e) = busy::install(&mut conn, busy, Box::new(give_up)) {
        return failed(db_error(e));
    }
    let _ = events.send(DbEvent::Server(facts()));
    let _ = events.send(DbEvent::Encryption(Encryption::Local));
    connected.store(true, Ordering::SeqCst);
    let _ = events.send(DbEvent::Connected);
    if undone {
        let _ = events.send(DbEvent::UnfinishedRolledBack);
    }
    let mut s = Served {
        conn: &conn,
        hold: conn.hold(),
        barrier,
        events,
        rx,
        mark,
        alive: canceller,
        page: opts.page_size.max(1),
        read_only: access == Access::ReadOnly,
        block: false,
        locked: false,
        reading: false,
        manual: ManualTx::default(),
        unknown: false,
        read_under: Default::default(),
        committed: false,
        deadline,
        stopped,
        ending,
    };
    if role == SessionRole::Meta {
        // What the explorer and completion start with: the schema, the catalogue, the keys.
        let hold = *HOLD_FIRST_META_READ.lock().unwrap_or_else(PoisonError::into_inner);
        if !hold.is_zero() {
            let _ = s.conn.execute_batch("BEGIN; SELECT count(*) FROM sqlite_schema;");
            std::thread::sleep(hold);
            let _ = s.conn.execute_batch("COMMIT");
        }
        s.send(DbEvent::Schemas(Ok(meta::schemas())));
        s.send(DbEvent::Catalog(meta::catalog(s.conn)));
        s.send(DbEvent::Keys(meta::keys(s.conn)));
    }
    if !s.read_only {
        s.hold.may_write();
    }
    commands(&mut s, role, &gate);
    let read_only = s.read_only;
    drop(s);
    if !read_only {
        settle(&mut conn);
    }
}

/// What a session that may write leaves behind, however it ended (but for a panic): nothing open,
/// and as the last such one on the file no rows in its `-wal` file. The library moves them into the
/// database only as the last connection of all closes, and not when that one may only read, as the
/// explorer's does.
fn settle(conn: &mut open::Opened) {
    // It would stop the statements below for a session that the app dropped.
    let _ = conn.progress_handler(0, None::<fn() -> bool>);
    if !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    if conn.hold().astray().is_some() {
        // The library sees by itself when another file is at the path. A file that is back there and
        // was changed meanwhile it takes for its own: the old rows would go over that change.
        let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true);
        return;
    }
    if conn.is_autocommit() && conn.hold().last_to_write() {
        // Refused while another program reads or writes: the rows stay then, and that is said.
        let _ = conn.busy_timeout(SETTLE_WAIT);
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }
}

/// Answers the commands until the session ends.
fn commands(s: &mut Served<'_>, role: SessionRole, gate: &Gate) {
    let mut next = Next::Wait;
    loop {
        let cmd = match std::mem::replace(&mut next, Next::Wait) {
            Next::Serve(cmd) => cmd,
            Next::End => return,
            Next::Wait => match s.recv() {
                Some(cmd) => cmd,
                None => return,
            },
        };
        if s.dropped() {
            return;
        }
        {
            let _started = lock(gate);
            if cmd.cancelled_before_start(&s.mark, &s.events) {
                continue;
            }
        }
        next = answer(s, role, cmd);
        s.say_reading();
        s.hold.note();
    }
}

/// What the session starts with, each statement once and in order, each one judged again: one
/// setting of the connection's own. A failure fails the connect.
fn start_statements(conn: &Connection, statements: &[SessionStatement]) -> Result<(), DbError> {
    for (index, statement) in statements.iter().enumerate() {
        let failed =
            |error: DbError| DbError::SessionSql { index, statement: statement.sql.clone(), error: Box::new(error) };
        if datarig_core::sql::risk::sqlite::session_set(&statement.sql).is_err() {
            return Err(failed(DbError::NotSupported));
        }
        conn.execute_batch(&statement.sql).map_err(|e| failed(db_error(e)))?;
    }
    Ok(())
}

/// Answers one command. A command this session does not serve gets the protocol's "not
/// supported" answer.
fn answer(s: &mut Served<'_>, role: SessionRole, cmd: DbCommand) -> Next {
    let (_, cmd) = cmd.unwrap_judged();
    match (role, cmd) {
        (SessionRole::Query, DbCommand::Execute { id, statements, paging, tx, max_rows }) => {
            let steps = match tx {
                TxRule::Auto => Vec::new(),
                TxRule::Manual { steps, .. } => steps,
            };
            query::execute(s, id, &statements, &steps, paging, max_rows)
        }
        (SessionRole::Query, DbCommand::EndTx { id, commit }) => manual::end_tx(s, id, commit),
        (SessionRole::Query, DbCommand::Resume { id, sql, skip, paging, max_rows }) => {
            query::resume(s, id, &sql, skip, paging, max_rows)
        }
        // No result is held: an empty last page, and nothing to close.
        (SessionRole::Query, DbCommand::FetchMore { id }) => {
            s.send(DbEvent::Classes { id, classes: Default::default() });
            s.send(DbEvent::Page { id, columns: None, rows: Vec::new(), more: false, elapsed: Duration::ZERO });
            Next::Wait
        }
        (SessionRole::Query, DbCommand::ClosePortal { .. }) => Next::Wait,
        (SessionRole::Query, DbCommand::Count { id, sql, limit }) => {
            let (result, snapshot) = own::count(s, &sql, limit);
            let failed = result.is_err();
            s.send(DbEvent::Counted { id, result, snapshot });
            // A failure may have ended the user's block (the library rolls one back on some).
            s.tx_after(id, failed);
            Next::Wait
        }
        (SessionRole::Query, DbCommand::GroupCount { id, sql, limit }) => {
            let (result, snapshot) = own::group_count(s, &sql, limit);
            let failed = result.is_err();
            s.send(DbEvent::GroupCounted { id, result, snapshot });
            // A failure may have ended the user's block (the library rolls one back on some).
            s.tx_after(id, failed);
            Next::Wait
        }
        (SessionRole::Query, DbCommand::Peek { id, sql, max_rows }) => {
            let result = own::peek(s, &sql, max_rows);
            let failed = result.is_err();
            s.send(DbEvent::Peeked { id, result });
            // A failure may have ended the user's block (the library rolls one back on some).
            s.tx_after(id, failed);
            Next::Wait
        }
        (SessionRole::Query, DbCommand::ApplyEdits { id, steps, tx }) => apply::apply(s, id, &steps, tx),
        (SessionRole::Query, DbCommand::PrepareImport { id, table }) => import::prepare(s, id, &table),
        (SessionRole::Query, DbCommand::AskKeys { id, plan, questions }) => import::ask_keys(s, id, &plan, &questions),
        (SessionRole::Query, DbCommand::Import { id, plan, rows }) => import::import(s, id, &plan, &rows),
        (SessionRole::Query, DbCommand::LoadPlace { id, asks }) => {
            let ask = asks.first().ok_or(DbError::NotSupported);
            let result = ask.and_then(|a| own::facts(s, a, true).map(|facts| Place::new(a.clone(), facts)));
            let failed = result.is_err();
            s.send(DbEvent::Placed { id, result });
            s.tx_after(id, failed);
            Next::Wait
        }
        (SessionRole::Query, DbCommand::CheckRepeat { id, sql }) => {
            let result = datarig_core::sql::risk::sqlite::repeatable(&sql).map_err(DbError::NotRepeatable);
            s.send(DbEvent::RepeatChecked { id, result });
            Next::Wait
        }
        (SessionRole::Query, DbCommand::Export { id, sql, guard, sink, batch }) => {
            let (result, cancelled) = own::export(s, &sql, guard, sink, batch);
            let failed = result.is_err();
            s.send(DbEvent::Exported { id, result, cancelled });
            // A failure may have ended the user's block (the library rolls one back on some).
            s.tx_after(id, failed);
            Next::Wait
        }
        (SessionRole::Meta, cmd) if meta_read(&cmd) => {
            s.send(answer_meta(s.conn, cmd));
            Next::Wait
        }
        (_, cmd) => {
            s.send(cmd.not_supported());
            Next::Wait
        }
    }
}

/// A command the metadata session answers from the schema ([`meta`]).
fn meta_read(cmd: &DbCommand) -> bool {
    matches!(
        cmd,
        DbCommand::LoadSchemas
            | DbCommand::LoadObjects { .. }
            | DbCommand::LoadCatalog
            | DbCommand::LoadKeys
            | DbCommand::LoadStructure { .. }
            | DbCommand::LoadTableKeys { .. }
            | DbCommand::LoadDdl { .. }
            | DbCommand::LoadChildren { .. }
    )
}

/// The answer to a metadata read ([`meta_read`]).
fn answer_meta(conn: &Connection, cmd: DbCommand) -> DbEvent {
    match cmd {
        DbCommand::LoadSchemas => DbEvent::Schemas(Ok(meta::schemas())),
        DbCommand::LoadObjects { schema } => {
            let result = meta::objects(conn, &schema);
            DbEvent::Objects { schema, result }
        }
        DbCommand::LoadCatalog => DbEvent::Catalog(meta::catalog(conn)),
        DbCommand::LoadKeys => DbEvent::Keys(meta::keys(conn)),
        DbCommand::LoadStructure { schema, table } => {
            let result = meta::structure(conn, &schema, &table).map(Box::new);
            DbEvent::Structure { schema, table, result }
        }
        DbCommand::LoadTableKeys { id, schema, table } => {
            DbEvent::TableKeys { id, result: meta::order_keys(conn, &schema, &table) }
        }
        DbCommand::LoadDdl { id, object } => DbEvent::Ddl { id, result: meta::ddl(conn, &object) },
        // No table of SQLite's reads another's rows.
        DbCommand::LoadChildren { id, .. } => DbEvent::Children { id, result: Ok(Default::default()) },
        cmd => cmd.not_supported(),
    }
}

/// The session the app holds: its command channel and its canceller, with the capabilities.
pub(crate) fn session(
    role: SessionRole,
    tx: UnboundedSender<DbCommand>,
    canceller: Arc<SqliteCanceller>,
) -> datarig_core::driver::Session {
    datarig_core::driver::Session::new(capabilities(), role, tx, canceller)
}
