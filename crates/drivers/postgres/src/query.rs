//! The *query* connection: user statements through a portal, paged with `Execute(max_rows)`,
//! and command tags for statements that return no rows.
//!
//! Round trips: the first page of a row-returning statement costs one round
//! trip when the statement is prepared already and two when it is not. `BEGIN` (outside the
//! user's block), Bind, Describe, Execute and Sync of the first page go out in one write
//! ([`Transaction::bind_first_page`]); prepared statements are kept per session by their text
//! ([`Prepared`]). By default (`PagingMode::NoHold`) the `COMMIT` that ends the portal's
//! transaction goes out in that write too ([`Transaction::bind_first_page_then`]): the first page
//! leaves nothing open on the server (no transaction, no lock, no snapshot), whether more rows
//! follow or not, and past it the app can only run the statement again (`Resume`); with
//! `PagingMode::Hold` the portal and its transaction stay open while more rows follow, unless the
//! statement changes rows: it is read to its end and committed first ([`portal`]). A
//! statement the lexer knows returns no rows (DML without `RETURNING`, DDL, transaction control,
//! ...: [`returns_no_rows`]) is parsed, bound and executed in one write
//! ([`Client::execute_pipelined`]). Each later page of a held result is one round trip (Execute
//! + Sync).
//!
//! Transactions: after a successful transaction control statement (`BEGIN`, `COMMIT`, ...) the
//! session knows the block state from the statement itself ([`tx_after`]) and asks the server
//! nothing, so the user's transaction takes its snapshot at the user's first query and
//! `SET TRANSACTION` still works. It asks whether a block is open (one extra round trip,
//! [`probe`]) only where the statement cannot tell: after every failure, after `CALL` and `DO`,
//! and after text it cannot classify. It reports changes as `TxOpen`, and whether the block is
//! aborted (a statement in it failed; the probe tells) as `TxAborted`. Inside the user's block a
//! row-returning statement's portal lives in that block (no `BEGIN`/`COMMIT` of its own), so
//! reading never commits or ends the user's transaction.
//!
//! `EXPLAIN ANALYZE` runs its statement to measure it and keeps nothing:
//! outside the user's block the portal's own transaction is rolled back instead of committed;
//! inside it the statement runs in `SAVEPOINT datarig_explain`, rolled back to and released
//! afterwards, so the block keeps its earlier changes and is not aborted by a failure. What a
//! rollback cannot undo stays (a sequence's `nextval`, work outside the database).
//!
//! **Read-only sessions** (a read-only policy): every transaction the session
//! opens is `READ ONLY` on the server, which is what guarantees that nothing is written,
//! whatever the statement runs (a function, a trigger) and whatever the session's defaults say
//! (a pooler that dropped the startup option, a `set_config()` that turned it off):
//!
//! * a row-returning statement outside the user's block: its portal's transaction starts with
//!   `BEGIN READ ONLY` instead of `BEGIN` (same write, no extra round trip);
//! * a statement without rows outside the user's block: `BEGIN READ ONLY` before it and
//!   `COMMIT` after it, in the same write (a failure leaves the block aborted: it is rolled
//!   back, one round trip on that path). Transaction control and session settings are not
//!   wrapped: they write nothing, and some cannot run in a block (`DISCARD ALL`);
//! * a statement without rows that is not known to be one (the prepared path): its own
//!   `BEGIN READ ONLY` transaction, committed after it (one more round trip; rare);
//! * the user's own block: `SET TRANSACTION READ ONLY` goes out in the same write as the first
//!   statement after the `BEGIN` (the user's `BEGIN` is never rewritten). Setting read-only is
//!   allowed at any point of a transaction; going back to read-write is allowed only before its
//!   first query, so a statement that asks for read-write (`SET transaction_read_only = off`,
//!   `SET TRANSACTION READ WRITE`, `set_config()` of it, …) is never sent
//!   ([`DbError::ReadWriteRefused`]).
//!
//! **A search path per transaction**: a session in a schema of its own whose server
//! dropped the startup option (a pooler) sends `SET LOCAL search_path …` in every transaction it
//! opens or first uses, in the same write as what goes there anyway, exactly where a read-only
//! session sends `BEGIN READ ONLY` / `SET TRANSACTION READ ONLY` (the first statements of a
//! transaction, [`Env::begin`] and [`Env::first_in_block`]); a statement is also parsed in such
//! a transaction ([`Client::prepare_wrapped`]), because the server resolves names when it
//! parses. Nothing is ever set for the session: behind a transaction pooler it would stay on a
//! server connection other clients get.
//!
//! **Manual commit** (`TxRule::Manual`): right before a statement the app flags as one that
//! opens a transaction, while no block is open, the session's own start ([`Env::begin`], then
//! the idle limit as `SET LOCAL`) goes out in the same write as the statement, through the same
//! path as the user's block's first statements, so the first write costs no round trip more.
//! The block is reported (`ManualBegun`, then `Block`) once the statement succeeded; when the
//! run fails it is rolled back at once. A run in such a block, opened before it, goes under a
//! savepoint of its own ([`run_savepoint`]) set with its first statement and released with the
//! next run's first: a failed or cancelled run goes back to it and the block keeps what earlier
//! runs did. The user's own `BEGIN` keeps the server's rules. `EndTx` commits or rolls back. A
//! plain read outside a block (`TxStep::ReadOnly`) runs in a `BEGIN READ ONLY` transaction
//! where it would run in a `BEGIN` one (the same write), so a write hidden in it fails.
//!
//! Each run under a savepoint that writes gets a subtransaction id of its own, and the server
//! keeps them until the transaction ends: past 64 of them in one transaction the server's cache
//! of them overflows, and other sessions' snapshots look them up in `pg_subtrans` (slower)
//! until it ends. A long manual transaction of many writing runs is one more reason to commit.
//!
//! **The statement cache**: prepared row-returning statements are kept between
//! transactions ([`Prepared`]) unless the profile turned the cache off or the session turned it
//! off itself after the server lost them twice or had one of their names already
//! ([`DbEvent::StatementCacheOff`]), as behind a pooler in transaction mode without prepared
//! statement support. Off, no statement outlives the transaction it runs in.
//!
//! **COPY with the client**: `COPY … FROM STDIN` and `COPY … TO STDOUT` are never sent
//! ([`DbError::CopyStdio`], [`copies_with_client`]); their data would go through the COPY
//! sub-protocol, which the session does not carry. A COPY that starts anyway ends the
//! connection (the client library's check), so the server never goes on with one nobody reads.
//!
//! Closing: when the UI closes the session while a statement runs, the statement is cancelled
//! and the connection closed (the server rolls back). When the connection ends by itself, the
//! running statement fails first, then `Lost` is reported once. A cancel the user asked for
//! that cannot reach the server ends so too: the session closes its connection instead of
//! waiting for a statement it cannot stop, the run ends cancelled, then `Lost` says why
//! ([`DbError::CancelNotTaken`], [`CancelFailure::NotSent`]). The statement may still run to its end on the server (and
//! commit outside a transaction block); an open block is rolled back once the server notices
//! the closed connection.

use crate::connect::{db_error, is_cancel};
use crate::link::{Closed, Link, Next};
use crate::route::{Cancel, Held};
use crate::values::{
    Raw, cell_kind, dated, format_code, format_value, is_json, is_numeric, styled_in, type_display, value_kind,
    zoned_in,
};
use datarig_core::driver::{
    COUNT_LOCK_WAIT, CancelFailure, CancelMark, Cell, CellRule, ColumnMeta, ColumnOrigin, DbCommand, DbError, DbEvent,
    ESTIMATE_LIMIT, Outcome, OwnSession, PagingMode, TxOutcome, TxRule, TxStep,
};
use datarig_core::sql::lexer::{Tok, Token, lex, lex_backslash_strings};
use datarig_core::sql::risk::{self, Class};
use futures::StreamExt;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
pub(crate) use style::Events;
use tokio::sync::mpsc::UnboundedSender;
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Column, FirstPage, Row, SimpleQueryMessage, Statement, Transaction};

/// Whether a transaction is open, and what the UI was last told.
#[derive(Default)]
struct Tx {
    /// An explicit transaction block (the user's `BEGIN`, or one the session opened for manual
    /// commit), possibly aborted.
    block: bool,
    /// The block is aborted (a statement in it failed): only `ROLLBACK` works.
    aborted: bool,
    reported: bool,
    reported_aborted: bool,
    /// What the UI was last told of the user's block (`DbEvent::Block`).
    reported_block: bool,
    /// The last probe failed, so `block` may be out of date: the next run probes first.
    unsure: bool,
    /// The user opened a block on a session that sends statements first in each transaction
    /// (read-only, a search path per transaction): they go out with the next statement.
    first_pending: bool,
    /// The block was opened by the session for manual commit ([`TxRule::Manual`]), not by the
    /// user's `BEGIN`.
    manual: bool,
    /// The run savepoint ([`run_savepoint`]) of the last run, which went well, is still set in
    /// the block (its number): the next run releases it first, in the same write as its first
    /// statement (so ending a run costs nothing).
    run_savepoint: Option<u64>,
    /// The number of the last run savepoint set in the session: each run's has a name of its
    /// own, so undoing a run never goes back to an earlier run's savepoint.
    runs: u64,
    /// The idle limit of the block opened for manual commit ([`idle_limit`]), set again in a
    /// block its `COMMIT AND CHAIN` opens.
    idle: Option<std::time::Duration>,
    /// A chained block opened for manual commit gets its idle limit with its next statement.
    idle_due: bool,
    /// Statements that go out with the next statement, after the block's own first ones: the
    /// `BEGIN` the session opens a block with for manual commit, or the release of the last
    /// run's savepoint and the next one's.
    queued: Vec<String>,
    /// The block is being opened for manual commit by statement `.1` of run `.0`: until that
    /// statement succeeds it is the session's own guess (never reported).
    opening: Option<(u64, usize)>,
    /// How the run going on undoes itself when it fails ([`Guard`]).
    guard: Guard,
}

/// How a run undoes what it did when it fails or is cancelled. While it has one, a failure asks
/// the server nothing ([`probe`]): the run ends the block or goes back to its savepoint anyway
/// ([`settle`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Guard {
    /// It does not: the server's own rules apply (a failure aborts the block).
    #[default]
    None,
    /// It runs under its run savepoint (number `.0`, [`run_savepoint`]), set with its first
    /// statement in a block opened for manual commit before the run: it rolls back to it.
    Savepoint(u64),
    /// Its statement `index` opened the block for manual commit: it rolls the block back.
    Opened(usize),
}

impl Tx {
    /// The block is open (or not) now, as a statement or a probe says; a block that was not
    /// open before gets the session's first statements ([`Env::first_in_block`]) when it has
    /// some (`due`).
    fn set_block(&mut self, open: bool, due: bool) {
        self.first_pending = due && open && (self.first_pending || !self.block);
        self.block = open;
        if !open {
            (self.manual, self.run_savepoint, self.idle, self.idle_due) = (false, None, None, false);
        }
    }

    /// `COMMIT AND CHAIN` / `ROLLBACK AND CHAIN` ended the block and opened a new one at once:
    /// the new one gets the session's first statements (`due`) as any new block does (a path
    /// set per transaction ended with the old one).
    ///
    /// A block opened for manual commit stays one (the user's commit chained it), and gets its
    /// idle limit again (the old one's ended with it); its savepoints ended with the old one.
    fn chained(&mut self, due: bool) {
        self.first_pending = due;
        self.block = true;
        self.run_savepoint = None;
        self.idle_due = self.manual && self.idle.is_some();
    }

    /// A statement of the user's ended the block (`COMMIT`, `ROLLBACK`, with or without `AND
    /// CHAIN`): what the run did in a block it opened was committed or rolled back by the user,
    /// so nothing of it is left to undo, and a later failure of the run goes by the server's rules.
    fn user_ended(&mut self) {
        if matches!(self.guard, Guard::Opened(_)) {
            self.guard = Guard::None;
            self.opening = None;
        }
    }

    /// Something goes out first with the next statement of the block (see [`Tx::take_first`]).
    fn first_due(&self) -> bool {
        self.first_pending || self.idle_due || !self.queued.is_empty()
    }

    /// The statements to run first in the user's block, if they are due, then the queued ones
    /// (they are sent now).
    fn take_first(&mut self, env: &Env<'_>) -> Vec<String> {
        let mut first = if std::mem::take(&mut self.first_pending) { env.first_in_block() } else { Vec::new() };
        if std::mem::take(&mut self.idle_due) {
            first.extend(self.idle.map(idle_limit));
        }
        first.append(&mut self.queued);
        first
    }

    /// Open a block for manual commit before statement `index` of run `id`: its `BEGIN` (the
    /// session's own start, [`Env::begin`], then the idle limit) goes out with the statement, and
    /// the statement runs in the block. Reported once the statement succeeded ([`Env::report`]);
    /// a failure rolls it back ([`settle`]).
    fn open_manual(&mut self, env: &Env<'_>, id: u64, index: usize, idle: Option<std::time::Duration>) {
        (self.block, self.aborted, self.first_pending) = (true, false, false);
        self.queued = env.begin();
        self.queued.extend(idle.map(idle_limit));
        (self.idle, self.idle_due) = (idle, false);
        self.opening = Some((id, index));
        self.guard = Guard::Opened(index);
    }

    /// What a run (not the app's `Resume`) of `statements` sends first in a block opened for
    /// manual commit: the release of the last run's savepoint, then its own (a new name), unless
    /// it has transaction control of its own or the block is aborted. The number of the savepoint
    /// it releases, if any.
    fn begin_run(&mut self, statements: &[String]) -> Option<u64> {
        if !self.block {
            return None;
        }
        let released = self.run_savepoint;
        if let Some(n) = released {
            self.queued.push(format!("RELEASE SAVEPOINT {}", run_savepoint(n)));
        }
        if self.manual && !self.aborted && !statements.iter().any(|q| controls_tx(q)) {
            self.runs += 1;
            self.queued.push(format!("SAVEPOINT {}", run_savepoint(self.runs)));
            self.guard = Guard::Savepoint(self.runs);
        }
        released
    }

    /// [`Tx::take_first`] as the start of a simple query (`…; `), or nothing.
    fn take_first_text(&mut self, env: &Env<'_>) -> String {
        self.take_first(env).iter().map(|f| format!("{f}; ")).collect()
    }
}

/// How a read-only session starts a transaction of its own.
const BEGIN_READ_ONLY: &str = "BEGIN READ ONLY";

/// How a read of the app's own (a count outside the user's block, an estimate, a count of a
/// column's values, an export's transaction) starts its transaction: read-only, at `READ
/// COMMITTED` whatever the session's default. Each of these reads is one statement, whose answer
/// is what was committed when it started (as a count outside the user's block says; an export's
/// portal keeps the snapshot its statement started with across its pages), so no snapshot of the
/// transaction's is needed; at `SERIALIZABLE` (a role's or the database's default) it would take
/// predicate locks held until every overlapping transaction ends, on which other sessions'
/// serializable transactions can fail, wait for a safe snapshot under
/// `default_transaction_deferrable`, and be refused on a standby. `REPEATABLE READ` takes no
/// predicate lock either, but holds one snapshot across the read's two requests for nothing. The
/// level ends with the transaction (pooler-safe).
const BEGIN_OWN_READ: &str = "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY";

/// What a read-only session runs first in the user's block.
const SET_READ_ONLY: &str = "SET TRANSACTION READ ONLY";

/// The name of run savepoint `n`, which a run goes under in a block opened for manual commit
/// before it: a failed or cancelled run goes back to it, and the block keeps what earlier runs
/// did. Each run's has a name of its own: when the release of the last one and the setting of
/// the next fail together (a cancel that lands on the release), going back to the run's own
/// fails (`3B001`) and leaves the block aborted, rather than undoing the run before it.
fn run_savepoint(n: u64) -> String {
    format!("datarig_run_{n}")
}

/// Back to before run savepoint `n` (a run that failed or was cancelled): the block is as it was
/// before the run (not aborted, what earlier runs did kept).
fn run_undo(n: u64) -> String {
    let name = run_savepoint(n);
    format!("ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name}")
}

/// Whether `sql` names a savepoint of the session's own (`datarig_…`) in `SAVEPOINT`, `RELEASE`
/// or `ROLLBACK TO`: in a block opened for manual commit it is not sent, so the user's statement
/// can neither drop the run savepoint (and abort the block at the next run's release) nor go back
/// to one ([`DbError::ReservedSavepoint`]). Every statement of the text is looked at.
fn names_reserved_savepoint(sql: &str) -> bool {
    let toks: Vec<Token> = lex(sql).into_iter().filter(|t| !t.is_trivia()).collect();
    toks.split(|t| t.kind == Tok::Semi).any(|stmt| {
        let word = |i: usize| stmt.get(i).filter(|t| t.is_word()).map(|t| t.text(sql).to_ascii_uppercase());
        let is = |i: usize, w: &str| word(i).as_deref() == Some(w);
        // Where the savepoint's name is: after `SAVEPOINT`, after `RELEASE [SAVEPOINT]`, after
        // `ROLLBACK [WORK | TRANSACTION] TO [SAVEPOINT]`.
        let at = if is(0, "SAVEPOINT") {
            Some(1)
        } else if is(0, "RELEASE") {
            Some(if is(1, "SAVEPOINT") { 2 } else { 1 })
        } else if is(0, "ROLLBACK") || is(0, "ABORT") {
            (1..=2).find(|&i| is(i, "TO")).map(|to| if is(to + 1, "SAVEPOINT") { to + 2 } else { to + 1 })
        } else {
            None
        };
        at.and_then(|i| stmt.get(i)).is_some_and(|t| {
            let text = t.text(sql);
            match t.kind {
                Tok::QuotedIdent => text.trim_matches('"').starts_with("datarig_"),
                _ => text.to_ascii_lowercase().starts_with("datarig_"),
            }
        })
    })
}

/// The most a block opened for manual commit may sit idle, for that transaction only (gone at
/// its end, so nothing is left on a pooled server connection): in milliseconds, at least a
/// second (a shorter limit could end the transaction between two statements of a run; zero would
/// turn it off), at most what the setting takes. PostgreSQL 9.6 has the setting; an older server
/// refuses it, and the first write with it fails (its transaction is not kept).
fn idle_limit(idle: std::time::Duration) -> String {
    let ms = idle.as_millis().clamp(1000, i32::MAX as u128);
    format!("SET LOCAL idle_in_transaction_session_timeout = {ms}")
}

/// Whether `sql` may end, open or move within the transaction itself, so a run with it gets no
/// run savepoint ([`run_savepoint`]): transaction control (`COMMIT`, `ROLLBACK`, `SAVEPOINT`,
/// `ROLLBACK TO`, …, whose effect a savepoint of the session's would break or undo) and text the
/// session cannot tell is not (no leading word, more than one statement). `CALL` and `DO` cannot
/// end a block (the server refuses that inside one), so they get the savepoint.
fn controls_tx(sql: &str) -> bool {
    match tx_after(sql) {
        TxAfter::Same => false,
        TxAfter::Block(_) | TxAfter::Chain => true,
        TxAfter::Ask => {
            let toks: Vec<Token> = lex(sql).into_iter().filter(|t| !t.is_trivia()).collect();
            let several = toks
                .iter()
                .position(|t| t.kind == Tok::Semi)
                .is_some_and(|semi| toks[semi..].iter().any(|t| t.kind != Tok::Semi));
            several || !matches!(first_word(sql).as_deref(), Some("CALL" | "DO"))
        }
    }
}

/// Whether `sql`, outside the user's block on a read-only session, runs in a `BEGIN READ ONLY`
/// transaction of its own: everything but transaction control and session settings.
fn guarded(sql: &str) -> bool {
    !matches!(risk::classify(sql).class, Class::Tx | Class::Session)
}

/// Whether `sql`, outside the user's block on a session with a search path per transaction,
/// runs in a transaction of its own that sets it: everything but transaction control and the
/// session settings that name nothing the path resolves. `PREPARE` is a session setting that
/// does (its statement is parsed now), so it goes in one; `DISCARD ALL` cannot run in a block.
fn path_guarded(sql: &str) -> bool {
    match risk::classify(sql).class {
        Class::Tx => false,
        Class::Session => first_word(sql).as_deref() == Some("PREPARE"),
        _ => true,
    }
}

/// Whether `sql`, outside the user's block on a session with only the lock wait limit per
/// transaction, runs in a transaction of its own that sets it: as [`path_guarded`], but never a
/// statement that cannot run in a block (`VACUUM`, `CREATE INDEX CONCURRENTLY`, …) nor one that
/// may end the transaction it runs in (`CALL`, `DO`): the limit is not worth changing what they
/// do, and they run without it.
fn lock_guarded(sql: &str) -> bool {
    !risk::classify(sql).no_tx_block && !matches!(first_word(sql).as_deref(), Some("CALL" | "DO"))
}

/// The first word of `sql`, upper case.
fn first_word(sql: &str) -> Option<String> {
    lex(sql).into_iter().find(|t| !t.is_trivia()).filter(|t| t.is_word()).map(|t| t.text(sql).to_ascii_uppercase())
}

/// How the query session runs what it is sent.
pub(crate) struct Settings {
    pub(crate) page_size: usize,
    /// The session is read-only: every transaction it opens is `READ ONLY`.
    pub(crate) read_only: bool,
    /// What goes first in each transaction, because the session could not set it for itself
    /// (a pooler): the search path when the server dropped its startup option (`SET LOCAL
    /// search_path …`), the lock wait limit (`SET LOCAL lock_timeout …`: the environment's, or
    /// the last start-up statement's that sets it), the start-up statements.
    pub(crate) each_tx: Vec<String>,
    /// The search path is among [`Settings::each_tx`] (else only the lock wait limit is).
    pub(crate) path_per_tx: bool,
    /// How many of [`Settings::each_tx`], at its end, are the session's start-up statements
    /// behind a pooler (`SET LOCAL …` of a preset): left out of a transaction of the session's
    /// own for a statement [`lock_guarded`] leaves alone (`CALL`, `DO`, `VACUUM`, …), which one
    /// opened for the search path wraps anyway (the lock wait limit before them stays: it is
    /// the one they set, if they set one).
    pub(crate) start_per_tx: usize,
    /// The lock wait limit is among [`Settings::each_tx`]: a statement run outside the
    /// transactions that start with it runs with the server connection's own limit.
    pub(crate) lock_per_tx: bool,
    /// Keep prepared statements between transactions (the profile's statement cache).
    pub(crate) statement_cache: bool,
    /// Whether the connection is direct, when the connect checked it (`None`: nothing was
    /// checked, or the check failed): [`DbCommand::ServerSession`] asks the server only then.
    pub(crate) direct: Option<bool>,
}

/// Which server session is the connection's own ([`DbCommand::ServerSession`]): the backend pid
/// of the startup, and whether the connection is direct once that is known (it stays so for
/// the connection's life).
pub(crate) struct Own {
    pid: i32,
    direct: OnceLock<bool>,
}

impl Own {
    pub(crate) const fn new(pid: i32) -> Self {
        Own { pid, direct: OnceLock::new() }
    }

    fn answer(&self) -> OwnSession {
        match self.direct.get() {
            Some(true) => OwnSession::Direct { id: i64::from(self.pid), login: None },
            Some(false) => OwnSession::NotDirect,
            None => OwnSession::NotKnown,
        }
    }
}

#[cfg(test)]
pub(crate) static NO_OWN: Own = Own::new(0);

/// Answer [`DbCommand::ServerSession`] `request` between runs: what is known, else one check
/// now, outside a transaction block only (in a block a failed check would abort the user's
/// transaction; it is asked again later).
async fn own_session(client: &Client, link: &mut Link, env: &Env<'_>, tx: &Tx, request: u64) -> Result<(), Closed> {
    if env.own.direct.get().is_none()
        && !tx.block
        && !tx.unsure
        && let Some(direct) = link.guard(None, crate::connect::apply_limits(client, None, None)).await?
    {
        let _ = env.own.direct.set(direct);
    }
    let _ = env.events.send(DbEvent::ServerSession { request, own: env.own.answer(), shown: None });
    Ok(())
}

/// The statement a session reads with whether it is the server process of its connection
/// (`pid`, as [`crate::connect::apply_limits`] checks it: no pooler between) and when it started.
pub(crate) fn own_start_sql(pid: i32) -> String {
    format!(
        "SELECT pg_catalog.pg_backend_pid() OPERATOR(pg_catalog.=) {pid}, \
           pg_catalog.to_char(pg_catalog.timezone('UTC', a.backend_start), 'YYYY-MM-DD HH24:MI:SS.US') \
         FROM pg_catalog.pg_stat_get_activity(pg_catalog.pg_backend_pid()) a"
    )
}

/// Answer [`DbCommand::SessionQuery`] `request` between runs: the process by its number and its
/// start, as the server gives a number again. Not behind a pooler, whose process is not the
/// connection's own.
async fn session_query(client: &Client, link: &mut Link, env: &Env<'_>, tx: &Tx, request: u64) -> Result<(), Closed> {
    let pid = env.own.pid;
    let mut sql = None;
    if !tx.block && !tx.unsure && env.own.direct.get() != Some(&false) {
        let read = link.guard(None, client.simple_query(&own_start_sql(pid))).await?.unwrap_or_default();
        let row = read.iter().find_map(|m| match m {
            tokio_postgres::SimpleQueryMessage::Row(r) => Some((r.get(0) == Some("t"), r.get(1).map(str::to_string))),
            _ => None,
        });
        if let Some((direct, started)) = row {
            let _ = env.own.direct.set(direct);
            sql = started.filter(|_| direct).map(|at| {
                format!(
                    "SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE pid = {pid} AND backend_start = '{at}+00'"
                )
            });
        }
    }
    let _ = env.events.send(DbEvent::SessionQuery { request: Some(request), sql });
    Ok(())
}

/// What a statement run needs besides the connection.
#[derive(Clone, Copy)]
struct Env<'a> {
    events: &'a Events,
    /// The connection's own server session ([`DbCommand::ServerSession`]).
    own: &'a Own,
    token: &'a Cancel,
    /// The UI asked to cancel this run (set by the session's canceller, for the run it meant): a
    /// run of several statements stops before its next one.
    cancel: &'a CancelMark,
    /// The run going on was answered with a failure (set by its [`Reply`] or [`Paged`], cleared
    /// when a run starts).
    failed: &'a AtomicBool,
    page_size: usize,
    /// The session is read-only: every transaction it opens is `READ ONLY`.
    read_only: bool,
    /// The statement is a plain read of manual commit (`TxStep::ReadOnly`) outside a block: the
    /// transaction of its own it runs in is `READ ONLY`. Only how that transaction starts reads it
    /// ([`Env::wrapped`], [`Env::begin`]); what the session does in later transactions
    /// ([`Env::wraps`], the user's block's first statements) does not.
    own_read_only: bool,
    /// Sent first in every transaction (a search path or lock wait limit per transaction).
    each_tx: &'a [String],
    /// The search path is among `each_tx` ([`Settings::path_per_tx`]).
    path_per_tx: bool,
    /// The start-up statements at the end of `each_tx` ([`Settings::start_per_tx`]).
    start_per_tx: usize,
    /// The lock wait limit is among `each_tx` ([`Settings::lock_per_tx`]).
    lock_per_tx: bool,
    /// The name of the savepoint a count or the allowlist's question runs under inside a
    /// transaction ([`count_savepoint`]): never one of the user's own.
    savepoint: &'a str,
    /// Tests: runs right before each row-returning statement is bound (e.g. DDL on another
    /// connection, to make its prepared statement stale at will).
    #[cfg(test)]
    before_bind: Option<&'a BeforeBind>,
    /// Tests: sent in front of the first try of an undo ([`undone`]), in its request (a
    /// statement that fails as a cancel that landed on the undo does).
    #[cfg(test)]
    undo_first: Option<&'a str>,
    /// Tests: the first try of an undo ([`undone`]) is taken as stopped by a cancel, without
    /// being sent (in an aborted block nothing but the undo can fail as a cancel does).
    #[cfg(test)]
    undo_lost: bool,
    /// Tests: runs right before a read in the user's block releases its savepoint once it read
    /// everything ([`before_release`]), its cancels held (e.g. the user cancels then).
    #[cfg(test)]
    before_release: Option<&'a BeforeBind>,
}

#[cfg(test)]
type BeforeBind = dyn Fn() -> futures::future::BoxFuture<'static, ()> + Sync;

impl Env<'_> {
    /// The session sends statements first in each transaction.
    fn wraps(&self) -> bool {
        self.read_only || self.per_tx()
    }

    /// Settings go first in every transaction ([`Settings::each_tx`]).
    fn per_tx(&self) -> bool {
        !self.each_tx.is_empty()
    }

    /// `sql`, outside the user's block, runs in a transaction of its own that starts with the
    /// session's first statements ([`Env::begin`]): [`guarded`] on a read-only session,
    /// [`path_guarded`] with a search path per transaction, [`lock_guarded`] with only the lock
    /// wait limit per transaction.
    fn wrapped(&self, sql: &str) -> bool {
        let per_tx = self.per_tx() && path_guarded(sql) && (self.path_per_tx || lock_guarded(sql));
        ((self.read_only || self.own_read_only) && guarded(sql)) || per_tx
    }

    /// Whether `sql`, run now outside the user's block (`block` false), misses the session's lock
    /// wait limit: it goes in each transaction ([`Settings::lock_per_tx`]) and `sql` runs in no
    /// transaction of the session's own ([`Env::wrapped`]). A statement with rows runs in one
    /// all the same: said so it is not wrong, never that it had the limit when it did not.
    fn without_limit(&self, sql: &str, block: bool) -> bool {
        self.lock_per_tx && !block && !self.wrapped(sql)
    }

    /// How a transaction of the session's own starts: `BEGIN` (`BEGIN READ ONLY`), then the
    /// search path when it is set per transaction.
    fn begin(&self) -> Vec<String> {
        let begin = if self.read_only || self.own_read_only { BEGIN_READ_ONLY } else { "BEGIN" };
        std::iter::once(begin).chain(self.each_tx.iter().map(String::as_str)).map(str::to_string).collect()
    }

    /// [`Env::begin`] for a transaction of the session's own that `sql` runs in: without the
    /// start-up statements when `sql` is one [`lock_guarded`] leaves alone (only the search path
    /// wraps it), as the lock wait limit leaves it alone.
    fn begin_for(&self, sql: &str) -> Vec<String> {
        let mut out = self.begin();
        if self.start_per_tx > 0 && !lock_guarded(sql) {
            out.truncate(out.len().saturating_sub(self.start_per_tx));
        }
        out
    }

    /// What goes first in the user's new block: `SET TRANSACTION READ ONLY`, the search path.
    fn first_in_block(&self) -> Vec<String> {
        let first = self.read_only.then_some(SET_READ_ONLY).into_iter();
        first.chain(self.each_tx.iter().map(String::as_str)).map(str::to_string).collect()
    }

    /// The search path set for a simple query of its own (one implicit transaction), as its
    /// start (`…; `), or nothing.
    fn path_text(&self) -> String {
        self.each_tx.iter().map(|p| format!("{p}; ")).collect()
    }

    /// [`Env::report`] after statement `index` of run `id` ended the block and opened the next one:
    /// both are said, so that what the UI knows of the old one ends with it.
    fn report_chained(&self, tx: &mut Tx, id: u64, index: usize) {
        if std::mem::take(&mut tx.reported_block) {
            tx.reported = false;
            let _ = self.events.send(DbEvent::Block(false));
            let _ = self.events.send(DbEvent::TxOpen(false));
            if tx.manual {
                let _ = self.events.send(DbEvent::ManualBegun { id, index });
            }
        }
        self.report(tx, true);
    }

    fn report(&self, tx: &mut Tx, open: bool) {
        // A block opened for manual commit is one once its statement succeeded.
        if tx.block
            && !self.failed.load(Ordering::SeqCst)
            && let Some((id, index)) = tx.opening.take()
        {
            tx.manual = true;
            let _ = self.events.send(DbEvent::ManualBegun { id, index });
        }
        // The user's block first: the UI learns how it ended (a rollback, an aborted block
        // committed) before the transaction reads as closed.
        if tx.reported_block != tx.block {
            tx.reported_block = tx.block;
            let _ = self.events.send(DbEvent::Block(tx.block));
        }
        if tx.reported != open {
            tx.reported = open;
            let _ = self.events.send(DbEvent::TxOpen(open));
        }
        let aborted = tx.block && tx.aborted;
        if tx.reported_aborted != aborted {
            tx.reported_aborted = aborted;
            let _ = self.events.send(DbEvent::TxAborted(aborted));
        }
    }
}

/// The answer to one run (`Execute`). **Every run ends with exactly one terminal event**, on
/// every path: its first page (`Page` with columns), `Done`, or `Failed` (a cancel is a
/// `Failed` with `cancelled`). The UI ends the run at that event and waits for nothing else,
/// so a run that ended without one would leave its tab running for good.
///
/// * Every terminal event of the run goes through its `Reply`, and each answer consumes it
///   (`page`, `done`, `fail`, `closed` take `self`): a second terminal event does not compile.
///   After a first page the run holds a [`Paged`], whose one `Failed` may still replace the
///   rows shown (a failed `COMMIT`, a failed fetch of a later page, rows a rule returned beyond
///   the page). Later pages (`Page` without columns) answer `FetchMore` requests and are not
///   terminal.
/// * A `Reply` dropped unanswered (a path that forgot, a panic) answers with
///   [`DbError::NoResult`] and trips a debug assertion; the run of a session the UI closed
///   ([`Reply::closed`]) answers nothing, as the UI expects.
struct Reply<'a> {
    events: &'a Events,
    /// Set when it answers with a failure ([`Env::failed`]).
    failed: &'a AtomicBool,
    id: u64,
    /// The statement running did not get the session's lock wait limit (see
    /// [`Env::without_limit`]): a lock wait cut short is the server's own limit's
    /// ([`DbError::ServerLockTimeout`]).
    without_limit: bool,
    /// An answer was given (or the UI closed the session): the drop guard stays quiet.
    answered: bool,
}

impl<'a> Reply<'a> {
    fn new(events: &'a Events, failed: &'a AtomicBool, id: u64) -> Self {
        Self { events, failed, id, without_limit: false, answered: false }
    }

    /// The first page of the result; one failure may still follow ([`Paged::fail`]).
    fn page(
        mut self,
        columns: Vec<ColumnMeta>,
        rows: Vec<Vec<Cell>>,
        more: bool,
        elapsed: std::time::Duration,
    ) -> Paged<'a> {
        self.answered = true;
        let _ = self.events.send(DbEvent::Page { id: self.id, columns: Some(columns), rows, more, elapsed });
        Paged { events: self.events, failed: self.failed, id: self.id, without_limit: self.without_limit }
    }

    fn done(mut self, outcome: Outcome, elapsed: std::time::Duration) {
        self.answered = true;
        let _ = self.events.send(DbEvent::Done { id: self.id, outcome, elapsed });
    }

    fn fail(mut self, error: DbError, cancelled: bool) {
        self.answered = true;
        self.failed.store(true, Ordering::SeqCst);
        let error = whose_limit(error, self.without_limit);
        let _ = self.events.send(DbEvent::Failed { id: self.id, error, cancelled });
    }

    fn fail_with(self, e: &tokio_postgres::Error) {
        self.fail(db_error(e), is_cancel(e));
    }

    /// [`Reply::fail_with`] for a statement that ran in a transaction of the session's own
    /// (`path_tx`: one that sets the search path, see [`failure`]) or not.
    fn fail_in(self, e: &tokio_postgres::Error, path_tx: bool) {
        let (error, cancelled) = failure(e, path_tx);
        self.fail(error, cancelled);
    }

    /// The UI closed the session: the run ends without an event.
    fn closed(mut self) {
        self.answered = true;
    }
}

impl Drop for Reply<'_> {
    fn drop(&mut self) {
        if !self.answered {
            self.failed.store(true, Ordering::SeqCst);
            let _ = self.events.send(DbEvent::Failed { id: self.id, error: DbError::NoResult, cancelled: false });
            debug_assert!(std::thread::panicking(), "run {} ended without a terminal event", self.id);
        }
    }
}

/// A failure of a statement as the UI hears it (and whether it was a cancel). `path_tx`: it ran
/// in a transaction the session opened only to set its search path, or one it opened for manual
/// commit right before it: a statement that cannot run in a transaction, or a procedure that
/// commits, failed only for that, which the UI says ([`DbError::NeedsNoTransaction`]).
fn failure(e: &tokio_postgres::Error, path_tx: bool) -> (DbError, bool) {
    let code = e.code();
    let blocked =
        code == Some(&SqlState::ACTIVE_SQL_TRANSACTION) || code == Some(&SqlState::INVALID_TRANSACTION_TERMINATION);
    match db_error(e) {
        DbError::Server(msg) if path_tx && blocked => (DbError::NeedsNoTransaction(msg.into()), false),
        error => (error, is_cancel(e)),
    }
}

/// A run answered with its first page: one `Failed` may still replace the rows, and nothing
/// else. Dropping it sends nothing (the page was the answer).
struct Paged<'a> {
    events: &'a Events,
    failed: &'a AtomicBool,
    id: u64,
    /// As [`Reply::without_limit`].
    without_limit: bool,
}

/// `error` of a statement that ran without the session's lock wait limit (`without`): a lock
/// wait cut short is then the server's own limit's.
fn whose_limit(error: DbError, without: bool) -> DbError {
    match error {
        DbError::LockTimeout(s) if without => DbError::ServerLockTimeout(s),
        e => e,
    }
}

impl Paged<'_> {
    fn fail(self, error: DbError, cancelled: bool) {
        self.failed.store(true, Ordering::SeqCst);
        let error = whose_limit(error, self.without_limit);
        let _ = self.events.send(DbEvent::Failed { id: self.id, error, cancelled });
    }

    fn fail_with(self, e: &tokio_postgres::Error) {
        self.fail(db_error(e), is_cancel(e));
    }
}

/// Why a statement run stopped the session.
enum Stop {
    Closed,
    Lost(datarig_core::driver::DbError),
}

impl From<Closed> for Stop {
    fn from(closed: Closed) -> Self {
        match closed {
            Closed::Ui => Stop::Closed,
            Closed::CancelNotSent(why) => Stop::Lost(DbError::CancelNotTaken(CancelFailure::NotSent(Box::new(why)))),
            Closed::CancelNotAnswered(waited) => {
                Stop::Lost(DbError::CancelNotTaken(CancelFailure::NotAnswered(waited)))
            }
        }
    }
}

/// A request other than a run (a count, the allowlist's question) stopped by `closed`: after a
/// cancel that did not get through it still gets its one answer (`cancelled`) before the session
/// is lost; a session the UI closed answers nothing.
fn unanswered(events: &UnboundedSender<DbEvent>, closed: Closed, cancelled: DbEvent) -> Stop {
    if closed.by_cancel() {
        let _ = events.send(cancelled);
    }
    Stop::from(closed)
}

/// Count `id`'s answer when it was cancelled.
fn cancelled_count(id: u64) -> DbEvent {
    DbEvent::Counted { id, result: Err(DbError::Cancelled), snapshot: false }
}

/// Group count `id`'s answer when it was cancelled.
fn cancelled_group_count(id: u64) -> DbEvent {
    DbEvent::GroupCounted { id, result: Err(DbError::Cancelled), snapshot: false }
}

/// Peek `id`'s answer when it was cancelled.
fn cancelled_peek(id: u64) -> DbEvent {
    DbEvent::Peeked { id, result: Err(DbError::Cancelled) }
}

/// Estimate `id`'s answer when it was cancelled.
fn cancelled_estimate(id: u64) -> DbEvent {
    DbEvent::Estimated { id, result: Err(DbError::Cancelled) }
}

/// Export `id`'s answer when it was cancelled.
fn cancelled_export(id: u64) -> DbEvent {
    DbEvent::Exported { id, result: Err(DbError::Cancelled), cancelled: true }
}

/// Apply `id`'s answer when it was cancelled.
fn cancelled_apply(id: u64) -> DbEvent {
    let why = datarig_core::driver::ApplyError::Db(DbError::Cancelled);
    DbEvent::Applied { id, result: Err(datarig_core::driver::ApplyFailure { step: None, why }) }
}

/// The allowlist's question `id`'s answer when it was cancelled.
fn cancelled_check(id: u64) -> DbEvent {
    DbEvent::RepeatChecked { id, result: Err(DbError::Cancelled) }
}

fn cancelled_place(id: u64) -> DbEvent {
    DbEvent::Placed { id, result: Err(DbError::Cancelled) }
}

/// A run stopped by the session ([`Stop`]), with its reply when it was not answered yet: the
/// run's caller answers it as the stop requires (nothing for a closed session, the failure for
/// a lost connection).
struct Halted<'a> {
    stop: Stop,
    reply: Option<Reply<'a>>,
}

/// `?` for a step of a run: on a stop, hand the unanswered reply (`Some`, or `None` once it was
/// answered) back with it.
macro_rules! halt {
    ($e:expr, $reply:expr) => {
        match $e {
            Ok(v) => v,
            Err(stop) => return Err(Halted { stop: Stop::from(stop), reply: $reply }),
        }
    };
}

pub(crate) async fn query_loop(
    mut client: Client,
    mut link: Link,
    token: Cancel,
    cancel: Arc<CancelMark>,
    events: Events,
    settings: Settings,
) {
    let failed = AtomicBool::new(false);
    let own = Own::new(client.backend_key_pid());
    if let Some(direct) = settings.direct {
        let _ = own.direct.set(direct);
    }
    let env = Env {
        events: &events,
        own: &own,
        token: &token,
        cancel: &cancel,
        failed: &failed,
        page_size: settings.page_size,
        read_only: settings.read_only,
        own_read_only: false,
        each_tx: &settings.each_tx,
        path_per_tx: settings.path_per_tx,
        start_per_tx: settings.start_per_tx,
        lock_per_tx: settings.lock_per_tx,
        savepoint: count_savepoint(),
        #[cfg(test)]
        before_bind: None,
        #[cfg(test)]
        undo_first: None,
        #[cfg(test)]
        undo_lost: false,
        #[cfg(test)]
        before_release: None,
    };
    let mut tx = Tx::default();
    let mut prepared = Prepared { off: !settings.statement_cache, ..Prepared::default() };
    loop {
        let next = link.next().await;
        if let Some(stop) = command(&mut client, &mut link, &env, &mut tx, &mut prepared, next).await {
            if let Stop::Lost(error) = stop {
                let _ = events.send(DbEvent::Lost { error });
            }
            return;
        }
    }
}

/// Handle `next`, what the session's loop took from its link: `Some` when the session stops
/// there, why.
async fn command(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    prepared: &mut Prepared,
    next: Next,
) -> Option<Stop> {
    // A cancel request names no statement: one of the run before's still on its way (asked as
    // that run ended) would stop this one. This run starts once the server took it in, which it
    // does for an idle session without stopping anything. Until then this run has not begun: a
    // cancel asked for it waits for its start, below, and is never sent to an idle session.
    if let Next::Command(cmd) = &next
        && cmd.starts_run()
    {
        env.token.hold.settled().await;
    }
    // Cancelled while it waited its turn: answered, never run.
    if let Next::Command(cmd) = &next
        && cmd.cancelled_before_start(env.cancel, env.events)
    {
        return None;
    }
    let stop = match next {
        Next::Command(DbCommand::Execute { id, statements, paging, tx: rule, max_rows }) => {
            let mut s = State { tx, prepared };
            let job = Job { statements, resume: None, paging, rule, max_rows };
            match execute(client, link, env, &mut s, id, job).await {
                Ok(()) => return None,
                Err(stop) => stop,
            }
        }
        // Run again past `skip` rows: an `Execute` of one statement that drops them first.
        Next::Command(DbCommand::Resume { id, sql, skip, paging, max_rows }) => {
            let mut s = State { tx, prepared };
            let job = Job { statements: vec![sql], resume: Some(skip), paging, rule: TxRule::Auto, max_rows };
            match execute(client, link, env, &mut s, id, job).await {
                Ok(()) => return None,
                Err(stop) => stop,
            }
        }
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::Count { id, sql, limit }) => match count(&*client, link, env, tx, &sql, limit).await {
            Ok((result, snapshot)) => {
                let _ = env.events.send(DbEvent::Counted { id, result, snapshot });
                return None;
            }
            Err(closed) => unanswered(env.events, closed, cancelled_count(id)),
        },
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::GroupCount { id, sql, limit }) => {
            match group::group_count(client, link, env, tx, &sql, limit).await {
                Ok((result, snapshot)) => {
                    let _ = env.events.send(DbEvent::GroupCounted { id, result, snapshot });
                    return None;
                }
                Err(closed) => unanswered(env.events, closed, cancelled_group_count(id)),
            }
        }
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::Peek { id, sql, max_rows }) => {
            match peek::peek(client, link, env, tx, &sql, max_rows).await {
                Ok(result) => {
                    let _ = env.events.send(DbEvent::Peeked { id, result });
                    return None;
                }
                Err(closed) => unanswered(env.events, closed, cancelled_peek(id)),
            }
        }
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::Estimate { id, sql }) => match estimate(&*client, link, env, tx, &sql).await {
            Ok(result) => {
                let _ = env.events.send(DbEvent::Estimated { id, result });
                return None;
            }
            Err(closed) => unanswered(env.events, closed, cancelled_estimate(id)),
        },
        Next::Command(DbCommand::CheckRepeat { id, sql }) => match check_repeat(&*client, link, env, tx, &sql).await {
            Ok(result) => {
                let _ = env.events.send(DbEvent::RepeatChecked { id, result });
                return None;
            }
            Err(closed) => unanswered(env.events, closed, cancelled_check(id)),
        },
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::LoadPlace { id, asks }) => match place::place(&*client, link, env, tx, &asks).await {
            Ok(result) => {
                let _ = env.events.send(DbEvent::Placed { id, result });
                return None;
            }
            Err(closed) => unanswered(env.events, closed, cancelled_place(id)),
        },
        // Answered once, after its last batch; a session the UI closed meanwhile answers
        // nothing.
        Next::Command(DbCommand::Export { id, sql, guard, sink, batch }) => {
            let mut s = State { tx, prepared };
            match export::export(client, link, env, &mut s, &sql, guard, sink, batch).await {
                Ok((result, cancelled)) => {
                    let _ = env.events.send(DbEvent::Exported { id, result, cancelled });
                    return None;
                }
                Err(closed) => unanswered(env.events, closed, cancelled_export(id)),
            }
        }
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::EndTx { id, commit }) => match end_tx(&*client, link, env, tx, id, commit).await {
            Ok(()) => return None,
            Err(closed) => Stop::from(closed),
        },
        // Answered once; a session the UI closed meanwhile answers nothing.
        Next::Command(DbCommand::ApplyEdits { id, steps, tx: rule }) => {
            match apply::apply(&*client, link, env, tx, id, &steps, rule, prepared.off, &Default::default()).await {
                Ok(None) => return None,
                // What it did could not be undone for sure: the connection closes as the
                // session ends, and the server rolls it back.
                Ok(Some(error)) => Stop::Lost(error),
                Err(closed) => unanswered(env.events, closed, cancelled_apply(id)),
            }
        }
        Next::Command(DbCommand::PrepareImport { id, table }) => {
            match import::prepare(&*client, link, env, tx, &table).await {
                Ok(result) => {
                    let _ = env.events.send(DbEvent::ImportPrepared { id, result: result.map(Box::new) });
                    return None;
                }
                Err(closed) => {
                    link.close();
                    let cancelled = DbEvent::ImportPrepared { id, result: Err(DbError::Cancelled) };
                    unanswered(env.events, closed, cancelled)
                }
            }
        }
        // The session ends with its answer.
        Next::Command(DbCommand::AskKeys { id, plan, questions }) => {
            match import::ask_keys(&*client, link, env, tx, &plan, &questions).await {
                Ok(result) => {
                    let _ = env.events.send(DbEvent::KeysAsked { id, result: result.map_err(Box::new) });
                    Stop::Closed
                }
                Err(closed) => {
                    link.close();
                    let cancelled = datarig_core::driver::ImportFailure::before(DbError::Cancelled.into());
                    unanswered(env.events, closed, DbEvent::KeysAsked { id, result: Err(Box::new(cancelled)) })
                }
            }
        }
        // The session ends with its answer; one the UI closed meanwhile answers nothing. Its connection is
        // closed at once then: on a line that is silent the server's answer would never come.
        Next::Command(DbCommand::Import { id, plan, rows }) => {
            match import::import(&*client, link, env, tx, id, &plan, &rows).await {
                Ok(result) => {
                    let _ = env.events.send(DbEvent::Imported { id, result: result.map_err(Box::new) });
                    Stop::Closed
                }
                Err(closed) => {
                    link.close();
                    let cancelled = datarig_core::driver::ImportFailure::before(DbError::Cancelled.into());
                    unanswered(env.events, closed, DbEvent::Imported { id, result: Err(Box::new(cancelled)) })
                }
            }
        }
        // A fetch for a result whose portal is gone (complete, failed or closed): answered
        // with an empty last page, so the UI never waits for it.
        Next::Command(DbCommand::FetchMore { id }) => {
            let _ = env.events.send(DbEvent::Page {
                id,
                columns: None,
                rows: Vec::new(),
                more: false,
                elapsed: std::time::Duration::ZERO,
            });
            return None;
        }
        Next::Command(DbCommand::ServerSession { request }) => {
            match own_session(&*client, link, env, tx, request).await {
                Ok(()) => return None,
                Err(closed) => Stop::from(closed),
            }
        }
        Next::Command(DbCommand::SessionQuery { request }) => {
            match session_query(&*client, link, env, tx, request).await {
                Ok(()) => return None,
                Err(closed) => Stop::from(closed),
            }
        }
        // The monitor has a session of its own.
        Next::Command(
            cmd @ (DbCommand::MonitorTick { .. }
            | DbCommand::MonitorQueryText { .. }
            | DbCommand::MonitorReplication { .. }
            | DbCommand::MonitorAction { .. }
            | DbCommand::MonitorFollowUp { .. }),
        ) => {
            let _ = env.events.send(cmd.not_supported());
            return None;
        }
        Next::Command(_) => return None,
        Next::Closed => Stop::Closed,
        Next::Lost(reason) => Stop::Lost(reason),
    };
    Some(stop)
}

/// Whether a transaction block is open: its transaction began before this statement. The
/// operator is named with its schema, as a `search_path` of the user's may list its own `<>`
/// first.
const IN_BLOCK: &str = "SELECT pg_catalog.now() OPERATOR(pg_catalog.<>) pg_catalog.statement_timestamp()";

/// Ask the server whether a transaction block is open (an aborted block answers with
/// `25P02`) and report a change.
///
/// Not while a run has a [`Guard`]: it ends the block or goes back to its savepoint after the
/// failure anyway, and says how ([`settle`]).
async fn probe(client: &Client, link: &mut Link, env: &Env<'_>, tx: &mut Tx) -> Result<(), Closed> {
    if tx.guard != Guard::None {
        return Ok(());
    }
    // The simple protocol runs it as one message: outside a block its implicit transaction
    // starts with this very statement, so both timestamps are equal. (With the extended
    // protocol the timestamps of Parse and Execute differ.)
    let block;
    (block, tx.aborted, tx.unsure) = match link.guard(None, client.simple_query(IN_BLOCK)).await? {
        Ok(msgs) => {
            (msgs.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t"))), false, false)
        }
        Err(e) if e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => (true, true, false),
        Err(_) => (tx.block, tx.aborted, true),
    };
    tx.set_block(block, env.wraps());
    env.report(tx, tx.block);
    Ok(())
}

/// End the transaction that held a portal: commit or roll back the one of its own (a handle on
/// the user's block ends nothing). A failed `COMMIT` comes back.
async fn finish(
    txn: Transaction<'_>,
    commit: bool,
    link: &mut Link,
) -> Result<Result<(), tokio_postgres::Error>, Closed> {
    if commit { link.guard(None, txn.commit()).await } else { link.guard(None, txn.rollback()).await }
}

/// Prepared row-returning statements of the session by their text, the most recently used
/// last. A statement run again outside the user's block skips its Parse round trip (inside it
/// every statement is prepared again, and not kept). Dropping one closes it on the server
/// (sent with the next request).
///
/// **Off** (the profile's statement cache is off, or the session turned it off: [`turn_off`]),
/// no statement outlives the transaction it runs in, for a pooler in transaction mode without
/// prepared statement support, where the next transaction may run on another server
/// connection: outside the user's block a statement is prepared as the unnamed statement right
/// after its transaction's `BEGIN` ([`prepare_opened`]) and bound in that transaction; inside
/// the block it is prepared there and closed with it; the statements of type lookups are
/// dropped before the transaction ends. Each statement then costs what a new one costs with
/// the cache on (two round trips for a first page instead of one).
#[derive(Default)]
struct Prepared {
    by_text: HashMap<String, Statement>,
    order: VecDeque<String>,
    off: bool,
    /// How often the server lost the session's prepared statements (`26000`, [`gone`]). Once
    /// can be the user's own doing (`DISCARD ALL` in a function); twice turns the cache off.
    lost: u8,
}

/// How many prepared statements a session keeps.
const PREPARED_KEPT: usize = 64;

impl Prepared {
    fn get(&mut self, sql: &str) -> Option<Statement> {
        let stmt = self.by_text.get(sql)?.clone();
        self.touch(sql);
        Some(stmt)
    }

    fn put(&mut self, sql: &str, stmt: Statement) {
        if self.by_text.insert(sql.to_string(), stmt).is_none() {
            self.order.push_back(sql.to_string());
        } else {
            self.touch(sql);
        }
        while self.order.len() > PREPARED_KEPT {
            if let Some(old) = self.order.pop_front() {
                self.by_text.remove(&old);
            }
        }
    }

    /// Forget them all (the server no longer has them).
    fn clear(&mut self) {
        self.by_text.clear();
        self.order.clear();
    }

    fn forget(&mut self, sql: &str) {
        if self.by_text.remove(sql).is_some() {
            self.order.retain(|s| s != sql);
        }
    }

    fn touch(&mut self, sql: &str) {
        if let Some(i) = self.order.iter().position(|s| s == sql) {
            let s = self.order.remove(i).unwrap_or_default();
            self.order.push_back(s);
        }
    }
}

/// A prepared statement the server refuses to run because its result changed since it was
/// prepared (DDL, a different `search_path`): "cached plan must not change result type",
/// told apart by the server function that raises it (the message is translated). Or one the
/// server no longer has ([`gone`]).
fn stale(e: &tokio_postgres::Error) -> bool {
    gone(e)
        || e.code() == Some(&SqlState::FEATURE_NOT_SUPPORTED)
            && e.as_db_error().and_then(|d| d.routine()) == Some("RevalidateCachedQuery")
}

/// The server no longer has the prepared statement (`26000`, invalid_sql_statement_name):
/// something the session did not see coming deallocated it (`DEALLOCATE ALL` or `DISCARD ALL`
/// inside a function or a `DO` block, a pooler's reset), most likely with all the others.
fn gone(e: &tokio_postgres::Error) -> bool {
    e.code() == Some(&SqlState::INVALID_SQL_STATEMENT_NAME)
}

/// A prepared statement of the session with that name exists already (`42P05`,
/// duplicate_prepared_statement): one that another client left on a pooled server connection.
fn duplicate(e: &tokio_postgres::Error) -> bool {
    e.code() == Some(&SqlState::DUPLICATE_PSTATEMENT)
}

/// The server lost a prepared statement of the session (`gone`) or had one of its name already
/// (`duplicate`): count it, and turn the cache off (said once) when that is not the first time
/// or was a duplicate. Whether the cache is off now.
fn vanished(prepared: &mut Prepared, env: &Env<'_>, duplicate: bool) -> bool {
    if prepared.off {
        return true;
    }
    prepared.lost = prepared.lost.saturating_add(1);
    if prepared.lost >= 2 || duplicate {
        turn_off(prepared, env);
    }
    prepared.off
}

/// Stop keeping prepared statements for the rest of the session ([`Prepared`]), and say so.
fn turn_off(prepared: &mut Prepared, env: &Env<'_>) {
    prepared.clear();
    prepared.off = true;
    let _ = env.events.send(DbEvent::StatementCacheOff);
}

/// Whether `sql` deallocates the session's prepared statements, from its text: `DEALLOCATE`
/// (one or all: the name may be one of ours), `DISCARD ALL` and `DISCARD PLANS`. The session
/// then forgets all of them before it runs, instead of finding out from a failure.
pub(crate) fn forgets_prepared(sql: &str) -> bool {
    let words: Vec<String> = lex(sql)
        .into_iter()
        .filter(|t| !t.is_trivia())
        .take(2)
        .map(|t| if t.is_word() { t.text(sql).to_ascii_uppercase() } else { String::new() })
        .collect();
    match words.first().map(String::as_str) {
        Some("DEALLOCATE") => true,
        Some("DISCARD") => matches!(words.get(1).map(String::as_str), Some("ALL" | "PLANS")),
        _ => false,
    }
}

/// The session's state a run changes.
struct State<'a> {
    tx: &'a mut Tx,
    prepared: &'a mut Prepared,
}

/// The result's columns, read in `formats` (by column, as [`decode`] takes them). The
/// RowDescription names the table (`oid`) and column number of a column that comes straight from
/// a table; an expression has neither (0), so no origin. A column read as text is `styled` when
/// its text may hold a date, a time or an interval ([`styled_in`]).
fn columns_of(columns: &[Column], formats: &[i16]) -> Vec<ColumnMeta> {
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let origin = match (c.table_oid(), c.column_id()) {
                (Some(table), Some(column)) if table != 0 && column > 0 => Some(ColumnOrigin::Pg { table, column }),
                _ => None,
            };
            let meta = ColumnMeta {
                styled: styled_in(c.type_(), formats.get(i).copied().unwrap_or(1)),
                zoned: zoned_in(c.type_(), formats.get(i).copied().unwrap_or(1)),
                dated: dated(c.type_()),
                cells: CellRule::Is(cell_kind(c.type_())),
                ..ColumnMeta::new(c.name().to_string(), type_display(c.type_()), value_kind(c.type_()), origin)
            };
            debug_assert_eq!(
                (meta.numeric, meta.json),
                (is_numeric(c.type_()), is_json(c.type_())),
                "{}",
                meta.type_name
            );
            meta
        })
        .collect()
}

/// The result format of each column of `stmt` ([`format_code`]).
fn formats_of(stmt: &Statement) -> Vec<i16> {
    stmt.columns().iter().map(|c| format_code(c.type_())).collect()
}

/// The display text of every value of `rows`, fetched in `formats`.
fn decode(rows: &[Row], formats: &[i16]) -> Vec<Vec<Cell>> {
    rows.iter()
        .map(|row| {
            (0..row.len())
                .map(|i| {
                    let ty = row.columns()[i].type_();
                    let text = formats.get(i) == Some(&0);
                    match row.try_get::<_, Raw>(i) {
                        Ok(Raw(Some(b))) => Some(format_value(ty, b, text)),
                        Ok(Raw(None)) => None,
                        Err(e) => Some(e.to_string()),
                    }
                })
                .collect()
        })
        .collect()
}

/// PostgreSQL does not expose the CommandComplete tag through tokio-postgres, so derive
/// it from the statement text the same way the server names it (e.g. `CREATE TABLE`).
pub(crate) fn command_tag(sql: &str) -> (String, bool) {
    let words: Vec<String> =
        lex(sql).iter().filter(|t| t.is_word()).map(|t| t.text(sql).to_ascii_uppercase()).collect();
    let Some(first) = words.first() else { return (String::new(), false) };
    let dml = |w: &str| matches!(w, "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY");
    if dml(first) {
        return (first.clone(), true);
    }
    if first == "WITH"
        && let Some(w) = words.iter().find(|w| dml(w))
    {
        return (w.clone(), true);
    }
    if matches!(first.as_str(), "CREATE" | "DROP" | "ALTER") {
        let skip = ["OR", "REPLACE", "TEMP", "TEMPORARY", "UNIQUE", "UNLOGGED", "IF", "NOT", "EXISTS"];
        if let Some(obj) = words[1..].iter().find(|w| !skip.contains(&w.as_str())) {
            if obj == "MATERIALIZED" {
                return (format!("{first} MATERIALIZED VIEW"), false);
            }
            return (format!("{first} {obj}"), false);
        }
    }
    (first.clone(), false)
}

/// What a statement without rows that succeeded did to the transaction state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TxAfter {
    /// Nothing: the state is what it was.
    Same,
    /// Known from the statement: a block is open (`true`, the same one, or a new one after
    /// idle) or not.
    Block(bool),
    /// `COMMIT AND CHAIN` / `ROLLBACK AND CHAIN`: the block ended and a new one is open.
    Chain,
    /// Unknown: the session has to ask the server ([`probe`]).
    Ask,
}

/// The transaction state after `sql` succeeded. Failures are not classified: after a failure
/// the session always asks.
///
/// Transaction control sets the state without asking. Asking would run a query in the new
/// transaction: it would take the snapshot (at `BEGIN` instead of at the user's first query,
/// for `REPEATABLE READ`) and make a following `SET TRANSACTION` fail ("must be called before
/// any query"). What a successful statement leaves behind, checked against PostgreSQL 17:
///
/// | statement                            | before               | after                      |
/// |--------------------------------------|----------------------|----------------------------|
/// | `BEGIN`, `START TRANSACTION`         | idle                 | block                      |
/// |                                      | block (warning)      | the same block             |
/// | `COMMIT`, `END`, `ROLLBACK`, `ABORT` | block                | idle                       |
/// |                                      | aborted block        | idle (`COMMIT` rolls back) |
/// |                                      | idle (warning)       | idle                       |
/// | the same `AND CHAIN`                 | block, aborted block | a new block                |
/// |                                      | idle                 | fails                      |
/// | `SAVEPOINT`, `RELEASE`               | block                | block                      |
/// |                                      | idle                 | fails                      |
/// | `ROLLBACK [WORK] TO`                 | block, aborted block | block, repaired            |
/// |                                      | idle                 | fails                      |
/// | `PREPARE TRANSACTION`                | block                | idle (prepared)*           |
/// |                                      | aborted block, idle  | idle (rolled back)         |
/// | `COMMIT`/`ROLLBACK PREPARED`         | idle                 | idle                       |
/// |                                      | block                | fails                      |
///
/// \* Documented: the test server has prepared transactions disabled, so there it fails.
///
/// An aborted block is a block to the indicator; any other statement fails there, so a success
/// never leaves one behind. A chain is [`TxAfter::Chain`]: the new block starts without what the
/// session set first in the old one.
///
/// [`TxAfter::Ask`] for `CALL` and `DO` (a procedure may `COMMIT` and fail after it), and
/// whenever the text cannot be classified: no leading word, or more than one statement.
///
/// [`TxAfter::Same`] for everything else (DML, DDL, `SELECT`, `SET`, ...). In PostgreSQL only
/// transaction control moves between idle and a block, and only an error aborts a block;
/// functions, triggers and rules cannot run transaction control. Each request of the extended
/// protocol ends with `Sync`, which ends an implicit transaction, so nothing is left open
/// outside a block. DDL inside a block stays in it (and one that refuses to run in a block
/// fails). `SET TRANSACTION` changes only the characteristics of the current transaction (and
/// must come before its first query); outside a block it only warns. A `SET` inside a block is
/// undone by a later `ROLLBACK`, but does not change the block itself.
///
/// Only statements without rows are classified: a row-returning statement runs in the user's
/// block or in a transaction of its own portal, where transaction control (also inside a
/// procedure) fails, so its success never changes the state.
pub(crate) fn tx_after(sql: &str) -> TxAfter {
    let toks: Vec<Token> = lex(sql).into_iter().filter(|t| !t.is_trivia()).collect();
    if let Some(semi) = toks.iter().position(|t| t.kind == Tok::Semi)
        && toks[semi..].iter().any(|t| t.kind != Tok::Semi)
    {
        return TxAfter::Ask;
    }
    let word = |i: usize| toks.get(i).filter(|t| t.is_word()).map(|t| t.text(sql).to_ascii_uppercase());
    let is = |i: usize, w: &str| word(i).as_deref() == Some(w);
    let Some(first) = word(0) else { return TxAfter::Ask };
    match first.as_str() {
        "BEGIN" | "START" | "SAVEPOINT" | "RELEASE" => TxAfter::Block(true),
        "COMMIT" | "ROLLBACK" if is(1, "PREPARED") => TxAfter::Block(false),
        "COMMIT" | "END" | "ROLLBACK" | "ABORT" => {
            let to = (1..=2).any(|i| is(i, "TO"));
            let chain = (1..toks.len()).any(|i| is(i, "AND") && is(i + 1, "CHAIN"));
            if chain && !to { TxAfter::Chain } else { TxAfter::Block(to) }
        }
        "PREPARE" if is(1, "TRANSACTION") => TxAfter::Block(false),
        "CALL" | "DO" => TxAfter::Ask,
        _ => TxAfter::Same,
    }
}

/// Whether `sql` is known to return no rows, from its text: DML without `RETURNING` and
/// statements that never return rows (DDL, transaction control, `SET`, `DO`, ...). Such a
/// statement is parsed, bound and executed in one round trip, without asking first whether it
/// has rows. One statement only; anything else (`SELECT`, `CALL`, `EXPLAIN`, `SHOW`, `COPY`,
/// text it cannot classify) takes the prepared path. A rule can still make DML return rows:
/// [`execute`] handles that.
pub(crate) fn returns_no_rows(sql: &str) -> bool {
    let toks: Vec<Token> = lex(sql).into_iter().filter(|t| !t.is_trivia()).collect();
    if let Some(semi) = toks.iter().position(|t| t.kind == Tok::Semi)
        && toks[semi..].iter().any(|t| t.kind != Tok::Semi)
    {
        return false;
    }
    let word = |t: &Token| t.is_word().then(|| t.text(sql).to_ascii_uppercase());
    let Some(first) = toks.first().and_then(word) else { return false };
    match first.as_str() {
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" => !toks.iter().any(|t| word(t).as_deref() == Some("RETURNING")),
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "GRANT" | "REVOKE" | "COMMENT" | "SET" | "RESET" | "BEGIN"
        | "START" | "COMMIT" | "END" | "ROLLBACK" | "ABORT" | "SAVEPOINT" | "RELEASE" | "LOCK" | "DISCARD" | "DO"
        | "REFRESH" | "VACUUM" | "ANALYZE" | "REINDEX" | "CLUSTER" | "CHECKPOINT" | "LISTEN" | "UNLISTEN"
        | "NOTIFY" => true,
        "PREPARE" => toks.get(1).and_then(word).as_deref() == Some("TRANSACTION"),
        _ => false,
    }
}

/// Whether `sql` is `COPY … FROM STDIN` or `COPY … TO STDOUT` (the client's side of a COPY):
/// `STDIN` or `STDOUT` right after the first `FROM` or `TO` outside parentheses, the one that
/// follows the table or the query (both reserved words, so no bare name, though one after a dot
/// names a table: `pg_temp.to`; a later one, in a `WHERE` clause, compares a column). A table
/// or a column may be named `stdout`; a file name is a string. Only the `COPY` statement itself
/// starts a COPY with the client (not one in a function or a `DO` block), so its first word
/// tells. Read both ways the server may lex the text: with `standard_conforming_strings` off (a
/// session may set it) `\'` ends no string.
pub(crate) fn copies_with_client(sql: &str) -> bool {
    copies_with_client_in(sql, &lex(sql))
        || sql.contains('\\') && copies_with_client_in(sql, &lex_backslash_strings(sql))
}

/// [`copies_with_client`] of `sql` lexed as `toks`.
fn copies_with_client_in(sql: &str, toks: &[Token]) -> bool {
    let word = |t: &Token| t.is_word().then(|| t.text(sql).to_ascii_uppercase());
    let mut toks = toks.iter().filter(|t| !t.is_trivia());
    if toks.next().and_then(word).as_deref() != Some("COPY") {
        return false;
    }
    let mut depth = 0usize;
    // After a dot a reserved word is a name (`pg_temp.to`), not the direction.
    let mut after_dot = false;
    let mut outside = toks.filter_map(|t| {
        let named = std::mem::replace(&mut after_dot, t.kind == Tok::Dot);
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => depth = depth.saturating_sub(1),
            _ if depth == 0 && named => return Some(None),
            _ if depth == 0 => return Some(word(t)),
            _ => {}
        }
        None
    });
    if !outside.any(|w| matches!(w.as_deref(), Some("FROM" | "TO"))) {
        return false;
    }
    matches!(outside.next().flatten().as_deref(), Some("STDIN" | "STDOUT"))
}

/// Whether the rows of `sql` can be shown before its transaction commits: a plain read
/// (`SELECT`, `VALUES`, `TABLE`, `SHOW`). The rows of anything that may write
/// (`INSERT ... RETURNING`, `WITH`, ...) are shown only once the `COMMIT` succeeded.
fn plain_read(sql: &str) -> bool {
    let first = lex(sql).into_iter().find(|t| !t.is_trivia()).filter(|t| t.is_word());
    first.is_some_and(|t| matches!(t.text(sql).to_ascii_uppercase().as_str(), "SELECT" | "VALUES" | "TABLE" | "SHOW"))
}

/// What a statement without rows that succeeded leaves: its outcome (the last one of a run
/// answers with it) and the transaction state. The reply comes back while the run goes on.
#[allow(clippy::too_many_arguments)]
async fn no_rows_done<'a>(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    reply: Reply<'a>,
    sql: &str,
    step: Step,
    count: u64,
) -> Result<Option<(Reply<'a>, Outcome)>, Halted<'a>> {
    let (tag, is_dml) = command_tag(sql);
    let outcome = if is_dml { Outcome::Affected(count) } else { Outcome::Command(tag) };
    let id = reply.id;
    let reply = if step.last {
        reply.done(outcome, step.start.elapsed());
        None
    } else {
        Some((reply, outcome))
    };
    // It succeeded in a block opened for it (manual commit): the block is one now.
    if tx.opening.is_some() {
        env.report(tx, tx.block);
    }
    match tx_after(sql) {
        TxAfter::Same => {}
        // Transaction control that succeeded leaves no aborted block (`ROLLBACK TO` repairs one).
        TxAfter::Block(open) => {
            tx.set_block(open, env.wraps());
            (tx.aborted, tx.unsure) = (false, false);
            env.report(tx, open);
            if !open {
                tx.user_ended();
            }
        }
        TxAfter::Chain => {
            tx.chained(env.wraps());
            (tx.aborted, tx.unsure) = (false, false);
            env.report_chained(tx, id, step.index);
            tx.user_ended();
        }
        TxAfter::Ask => halt!(probe(client, link, env, tx).await, reply.map(|(r, _)| r)),
    }
    Ok(reply)
}

/// What a run is asked to do: its statements (one for a `Resume`, past `resume` rows), what
/// happens to the last one's result ([`PagingMode`]) and whether its statements open a
/// transaction for manual commit ([`TxRule`]), and the most rows the last one's result may show
/// (`None`: all of them).
struct Job {
    statements: Vec<String>,
    resume: Option<u64>,
    paging: PagingMode,
    rule: TxRule,
    max_rows: Option<u64>,
}

/// Run `statements`; for the last row-returning one keep the portal open and serve
/// `FetchMore` requests (`PagingMode::Hold`, or inside the user's block), or end it with its
/// first page (`PagingMode::NoHold`). A command that ends the open portal is processed next.
/// The run ends with exactly one terminal event ([`Reply`]).
async fn execute(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    s: &mut State<'_>,
    id: u64,
    job: Job,
) -> Result<(), Stop> {
    let reply = Reply::new(env.events, env.failed, id);
    match run(client, link, env, s, reply, job).await {
        Ok(()) => Ok(()),
        Err(Halted { stop, reply }) => {
            match (&stop, reply) {
                (Stop::Closed, Some(reply)) => reply.closed(),
                // The user's cancel could not be sent: the run ends cancelled all the same.
                (Stop::Lost(DbError::CancelNotTaken(_)), Some(reply)) => reply.fail(DbError::Cancelled, true),
                // The running statement fails first, then the session reports `Lost`.
                (Stop::Lost(error), Some(reply)) => reply.fail(error.clone(), false),
                (_, None) => {}
            }
            Err(stop)
        }
    }
}

async fn run<'a>(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'a>,
    s: &mut State<'_>,
    reply: Reply<'a>,
    job: Job,
) -> Result<(), Halted<'a>> {
    let Job { statements, resume, paging, rule, max_rows } = job;
    let id = reply.id;
    let n = statements.len();
    if s.tx.unsure {
        halt!(probe(client, link, env, s.tx).await, Some(reply));
    }
    if n == 0 {
        reply.done(Outcome::Command(String::new()), std::time::Duration::ZERO);
        return Ok(());
    }
    env.failed.store(false, Ordering::SeqCst);
    // A statement run again for the user (`Resume`): what only the server can tell for the
    // allowlist is asked first, and inside the user's block the savepoint it runs under is set
    // in the same request (made read-only before it when that is due, so a rollback to the
    // savepoint keeps that).
    if resume.is_some() {
        let check = match check_text(&statements[0]) {
            Ok(check) => check,
            Err(why) => {
                reply.fail(why, false);
                return Ok(());
            }
        };
        // Inside the user's block a cancel that landed before the savepoint exists would abort
        // the block: the user's cancels wait until it does, and while it is undone.
        let Some(mut held) = held_start(env, s.tx.block).await else {
            reply.fail(DbError::Cancelled, true);
            return Ok(());
        };
        let first = s.tx.block.then(|| format!("{}{RESUME_SAVEPOINT}", s.tx.take_first_text(env)));
        let text = first.as_ref().map_or_else(|| format!("{}{check}", env.path_text()), |f| format!("{f}; {check}"));
        let asked = halt!(link.guard(Some(env.token), client.simple_query(&text)).await, Some(reply));
        let refused = match asked {
            Ok(msgs) => held_set(&mut held, env, check_answer(&msgs)).err(),
            Err(e) => Some(if is_cancel(&e) { DbError::Cancelled } else { db_error(&e) }),
        };
        if let Some(why) = refused {
            held.hold().await;
            if first.is_some() {
                // An aborted block refuses this too, and stays as it was.
                let c = &*client;
                let _ = halt!(
                    undone(link, env, RESUME_UNDO, |q| async move { c.batch_execute(&q).await }).await,
                    Some(reply)
                );
            }
            let cancelled = why == DbError::Cancelled;
            reply.fail(why, cancelled);
            halt!(probe(client, link, env, s.tx).await, None);
            return Ok(());
        }
    }
    let (steps, idle) = match &rule {
        TxRule::Auto => (&[][..], None),
        TxRule::Manual { steps, idle_timeout } => (&steps[..], *idle_timeout),
    };
    // A run (not the app's `Resume`) in a block opened for manual commit: the last run's
    // savepoint is released and the run's own set, both with its first statement. A run with
    // transaction control of its own gets none (its `COMMIT` would end the block under it, its
    // `ROLLBACK TO` an earlier savepoint drop it), nor does an aborted block (it takes nothing).
    // Whatever the run's rule: an `Auto` run in such a block (the rule changed while the
    // transaction stays open) is undone alike, rather than aborting what the block holds.
    let released = if resume.is_none() { s.tx.begin_run(&statements) } else { None };
    let mut reply = reply;
    'steps: {
        for (i, sql) in statements.iter().enumerate() {
            let (skip, resume) = (resume.unwrap_or(0), resume.is_some());
            let hold = paging == PagingMode::Hold;
            // At least one row: a request for none would read them all.
            let cap = max_rows.map(|max| max.max(1));
            let step = Step { last: i + 1 == n, index: i, start: Instant::now(), skip, resume, hold, cap };
            if n > 1 {
                // Cancelled between two statements: the rest does not run.
                if i > 0 && env.cancel.asked() {
                    reply.fail(DbError::Cancelled, true);
                    break 'steps;
                }
                let _ = env.events.send(DbEvent::Started { id: reply.id, index: i });
            }
            // A block opened earlier in the run that a statement of the user's ended (`INSERT;
            // COMMIT; …`): nothing of the run is left to undo; a later write opens a new one.
            if matches!(s.tx.guard, Guard::Opened(_)) && !s.tx.block {
                s.tx.guard = Guard::None;
            }
            let tx_step = steps.get(i).copied().unwrap_or_default();
            if !s.tx.block && tx_step == TxStep::Open {
                s.tx.open_manual(env, id, i, idle);
            }
            // A plain read outside a block: its transaction of its own is read-only, as on a
            // read-only session (`BEGIN READ ONLY` where it would send `BEGIN`).
            let read_only;
            let env = if !s.tx.block && tx_step == TxStep::ReadOnly && !env.read_only {
                read_only = Env { own_read_only: true, ..*env };
                &read_only
            } else {
                env
            };
            // `EXPLAIN ANALYZE` inside the user's block: a savepoint keeps the block as it was.
            let savepoint = s.tx.block && rolls_back(sql);
            // A cancel that landed before the savepoint exists, or on its undo, would abort the
            // block: the user's cancels wait meanwhile.
            let Some(mut held) = held_start(env, savepoint).await else {
                reply.fail(DbError::Cancelled, true);
                break 'steps;
            };
            if savepoint {
                // A read-only block is made so before the savepoint: set inside it, a rollback to
                // the savepoint would undo it.
                let set = format!("{}SAVEPOINT {SAVEPOINT}", s.tx.take_first_text(env));
                if let Err(e) = halt!(link.guard(Some(env.token), client.batch_execute(&set)).await, Some(reply)) {
                    // An aborted block refuses it, as it would refuse the statement.
                    reply.fail_with(&e);
                    halt!(probe(client, link, env, s.tx).await, None);
                    break 'steps;
                }
                if held_set(&mut held, env, Ok(())).is_err() {
                    held.hold().await;
                    let undo = format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}");
                    let c = &*client;
                    let undone = halt!(
                        undone(link, env, &undo, |q| async move { c.batch_execute(&q).await }).await,
                        Some(reply)
                    );
                    if undone.is_err() {
                        halt!(probe(client, link, env, s.tx).await, Some(reply));
                    }
                    reply.fail(DbError::Cancelled, true);
                    break 'steps;
                }
            }
            reply.without_limit = env.without_limit(sql, s.tx.block);
            let answer = statement(client, link, env, s, reply, sql, step).await?;
            if savepoint {
                held.hold().await;
                let undo = format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}");
                let c = &*client;
                let sent = undone(link, env, &undo, |q| async move { c.batch_execute(&q).await }).await;
                let undone = halt!(sent, answer.map(|(r, _)| r));
                if let Err(e) = undone {
                    // Only a broken connection gets here; the failure aborts the block, so a later
                    // COMMIT cannot keep the statement's changes.
                    if let Some((reply, _)) = answer {
                        reply.fail_with(&e);
                    }
                    halt!(probe(client, link, env, s.tx).await, None);
                    break 'steps;
                }
                // Rolled back to before the statement: a failure of it no longer aborts the block.
                s.tx.aborted = false;
                env.report(s.tx, s.tx.block);
                // A cancel asked before the statement's answer is honoured, one held back while
                // the savepoint was undone too.
                if env.cancel.asked() {
                    if let Some((reply, _)) = answer {
                        reply.fail(DbError::Cancelled, true);
                    }
                    break 'steps;
                }
            }
            reply = match answer {
                Some((reply, outcome)) => {
                    let elapsed = step.start.elapsed();
                    let _ = env.events.send(DbEvent::Finished { id: reply.id, index: i, outcome, elapsed });
                    reply
                }
                None => break 'steps,
            };
        }
        // The last statement always answers; a path that forgot is answered by the drop guard.
        drop(reply);
    }
    halt!(settle(client, link, env, s.tx, id, released).await, None);
    Ok(())
}

/// After run `id`: what it queued for its first statement and did not send is dropped (a
/// statement refused before it was sent; nothing of it ran in a block), the release of the last
/// run's savepoint is done when it went out (`released`), the run savepoint of a run that went
/// well stays for the next run to release, and a block opened for the run is reported once
/// (if no path did yet). A run that failed or was cancelled under a [`Guard`] is undone: the
/// block it opened is rolled back ([`DbEvent::ManualRolledBack`]; when its statement failed
/// before the block was known to be open, the server is asked first whether its `BEGIN` ran:
/// when it did not, there is nothing to roll back and nothing is said), or the block goes back
/// to the run savepoint ([`DbEvent::RunRolledBack`]); when that fails, the server is asked.
async fn settle(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    id: u64,
    released: Option<u64>,
) -> Result<(), Closed> {
    let guard = std::mem::take(&mut tx.guard);
    if !tx.queued.is_empty() {
        tx.queued.clear();
        if tx.opening.take().is_some() {
            tx.block = false;
        }
        return Ok(());
    }
    if released.is_some() {
        tx.run_savepoint = None;
    }
    let failed = env.failed.load(Ordering::SeqCst);
    // A run cancelled before its statement was sent ([`unsent`]) ends while the cancel may still
    // be on its way: what undoes the run waits until the server took it in.
    let undoes = failed && !matches!(guard, Guard::None);
    let _held = Held::when(&env.token.hold, undoes && env.cancel.asked()).await;
    match guard {
        Guard::Savepoint(n) if !failed => tx.run_savepoint = Some(n),
        _ if !failed => {}
        Guard::None => {}
        Guard::Opened(index) => {
            let opened = if tx.opening.take().is_some() { block_open(client, link).await? } else { Some(true) };
            if opened == Some(false) {
                // Its `BEGIN` did not run (or failed): no block was opened.
                tx.set_block(false, env.wraps());
                (tx.aborted, tx.unsure) = (false, false);
                env.report(tx, false);
                return Ok(());
            }
            if link.guard(None, client.batch_execute("ROLLBACK")).await?.is_err() {
                return probe(client, link, env, tx).await;
            }
            tx.set_block(false, env.wraps());
            (tx.aborted, tx.unsure) = (false, false);
            // Rolled back; when asking whether the block was open failed, it may have been, and
            // whatever was there is gone now: said as rolled back, never as kept.
            let _ = env.events.send(DbEvent::ManualRolledBack { id, index });
            env.report(tx, false);
        }
        Guard::Savepoint(n) => {
            if link.guard(None, client.batch_execute(&run_undo(n))).await?.is_err() {
                // Its savepoint is not there (its setting failed with the release before it):
                // the block stays as the server has it, aborted, and nothing earlier is undone.
                return probe(client, link, env, tx).await;
            }
            tx.aborted = false;
            let _ = env.events.send(DbEvent::RunRolledBack { id });
            env.report(tx, tx.block);
        }
    }
    if tx.opening.is_some() {
        env.report(tx, tx.block);
    }
    Ok(())
}

/// Whether a transaction block is open on the connection, asked as [`probe`] asks (an aborted one
/// answers `25P02`); `None` when asking failed otherwise.
async fn block_open(client: &Client, link: &mut Link) -> Result<Option<bool>, Closed> {
    Ok(match link.guard(None, client.simple_query(IN_BLOCK)).await? {
        Ok(msgs) => Some(msgs.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t")))),
        Err(e) if e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => Some(true),
        Err(_) => None,
    })
}

/// Whether the session is in an aborted block now (the probe's read refused as in a failed
/// transaction), read without reporting it; `None` when that is not known.
async fn aborted_now(client: &Client, link: &mut Link) -> Result<Option<bool>, Closed> {
    Ok(match link.guard(None, client.simple_query(IN_BLOCK)).await? {
        Ok(_) => Some(false),
        Err(e) if e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => Some(true),
        Err(_) => None,
    })
}

/// End the open block for the user (`DbCommand::EndTx` `id`): `COMMIT` (`commit`) or
/// `ROLLBACK` as a query of its own, answered with exactly one `TxEnded` or `Failed`, then the
/// state. The server's command tag tells a commit from the rollback it does instead of
/// committing an aborted block ([`TxOutcome::RolledBackInstead`]). A refused commit (a deferred
/// constraint, a serialization failure) ended the block on the server: the probe says so. A
/// connection that ended meanwhile leaves a commit's outcome unknown ([`DbError::CommitUnknown`]),
/// and `Lost` follows; one that had ended before is the connection's error (nothing was sent).
async fn end_tx(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    id: u64,
    commit: bool,
) -> Result<(), Closed> {
    if tx.unsure {
        probe(client, link, env, tx).await?;
    }
    if !tx.block {
        let _ = env.events.send(DbEvent::Failed { id, error: DbError::NoTransaction, cancelled: false });
        return Ok(());
    }
    // The connection is gone already: nothing is sent, so nothing was committed.
    if client.is_closed() {
        let _ = env.events.send(DbEvent::Failed { id, error: DbError::Closed, cancelled: false });
        tx.unsure = true;
        return Ok(());
    }
    let sql = if commit { "COMMIT" } else { "ROLLBACK" };
    match link.guard(None, client.command_tag(sql)).await? {
        Ok(tag) => {
            let outcome = match (commit, tag.as_str()) {
                (false, _) => TxOutcome::RolledBack,
                (true, "ROLLBACK") => TxOutcome::RolledBackInstead,
                (true, _) => TxOutcome::Committed,
            };
            let _ = env.events.send(DbEvent::TxEnded { id, outcome });
            tx.set_block(false, env.wraps());
            (tx.aborted, tx.unsure) = (false, false);
            env.report(tx, false);
        }
        // The connection ended (a server error that ends the session is a `FATAL` one).
        Err(e) if e.as_db_error().is_none_or(|d| matches!(d.severity(), "FATAL" | "PANIC")) => {
            let error = if commit { DbError::CommitUnknown } else { db_error(&e) };
            let _ = env.events.send(DbEvent::Failed { id, error, cancelled: false });
            tx.unsure = true;
        }
        // Stopped by a cancel (a second signal of one asked earlier): it did not run, and the
        // block stays open, aborted; the probe says so. Only when the block is there, aborted: a
        // cancel during the `COMMIT`'s own work (a deferred constraint's trigger) is the same
        // error, but the server rolled the block back and ended it.
        Err(e) => {
            let stopped = is_cancel(&e) && aborted_now(client, link).await? == Some(true);
            let error = if stopped { DbError::TxEndStopped { commit } } else { db_error(&e) };
            let _ = env.events.send(DbEvent::Failed { id, error, cancelled: false });
            probe(client, link, env, tx).await?;
        }
    }
    Ok(())
}

/// Run one statement of a run. The reply comes back with what the statement did when the run
/// goes on (a statement before the last that succeeded); `None` once the run was answered (its
/// last statement, or a failure).
async fn statement<'a>(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'a>,
    s: &mut State<'_>,
    reply: Reply<'a>,
    sql: &str,
    step: Step,
) -> Result<Option<(Reply<'a>, Outcome)>, Halted<'a>> {
    let token = Some(env.token);
    // Its data would go through the COPY sub-protocol, which the session does not carry: sent,
    // the server would wait for data or keep sending it (see [`copies_with_client`]).
    if copies_with_client(sql) {
        reply.fail(DbError::CopyStdio, false);
        return Ok(None);
    }
    // A read-only session never asks for read-write: the user's block could go back to
    // read-write before its first query, whatever `SET TRANSACTION READ ONLY` said.
    if env.read_only && risk::classify(sql).read_write {
        reply.fail(DbError::ReadWriteRefused, false);
        return Ok(None);
    }
    // A plain read of manual commit that asks for read-write is none (the app's classifier and
    // the session's disagree): not sent, rather than failing in its read-only transaction.
    if env.own_read_only && risk::classify(sql).read_write {
        reply.fail(DbError::NotAPlainRead, false);
        return Ok(None);
    }
    // The session's own savepoints, in a block opened for manual commit: never the user's.
    if s.tx.manual && names_reserved_savepoint(sql) {
        reply.fail(DbError::ReservedSavepoint, false);
        return Ok(None);
    }
    // Cancelled while the session sent something of its own before it.
    if env.cancel.asked() {
        return unsent(client, link, env, s.tx, reply, step, false).await;
    }
    if forgets_prepared(sql) {
        s.prepared.clear();
        // The client's own statements for type lookups go with them.
        client.forget_typeinfo_statements();
    }
    if returns_no_rows(sql) {
        return no_rows(client, link, env, s.tx, reply, sql, step).await;
    }

    // The prepared statement of this text, prepared again inside the user's block: a
    // statement whose result changed since it was prepared fails at Bind, and a failure
    // there would abort the user's transaction.
    let mut prepared_again = false;
    // Run once more after the cache went off because the server lost a statement ([`vanished`]).
    let mut fell_back = false;
    let mut reply = reply;
    loop {
        // With the cache off, outside the user's block: prepared right after its transaction's
        // `BEGIN`, which stays open for it ([`prepare_opened`]).
        let opened = s.prepared.off && !s.tx.block;
        let kept = if s.tx.block || s.prepared.off { None } else { s.prepared.get(sql) };
        let reused = kept.is_some();
        let stmt = match kept {
            Some(stmt) => stmt,
            None => {
                let prepared = if opened {
                    halt!(link.guard(token, prepare_opened(client, env, sql)).await, Some(reply))
                } else {
                    halt!(link.guard(token, prepare(client, env, s.tx, sql, s.prepared.off)).await, Some(reply))
                };
                if s.prepared.off {
                    // A type lookup's statements go with the transaction too.
                    client.forget_typeinfo_statements();
                }
                match prepared {
                    Ok(stmt) => stmt,
                    Err(e) => {
                        if opened || env.per_tx() && !s.tx.block {
                            // The failure left the transaction it was parsed in open and aborted.
                            let _ = halt!(link.guard(None, client.batch_execute("ROLLBACK")).await, Some(reply));
                        }
                        // A statement of a type lookup the server lost, or one of the same
                        // name another client left: nothing ran, so outside the user's block
                        // it is prepared once more (without the cache when it went off).
                        if gone(&e) || duplicate(&e) {
                            client.forget_typeinfo_statements();
                            let off = vanished(s.prepared, env, duplicate(&e));
                            if !s.tx.block && off && !fell_back {
                                fell_back = true;
                                continue;
                            }
                            if !s.tx.block && !off && !prepared_again {
                                prepared_again = true;
                                continue;
                            }
                        }
                        if step.resume && s.tx.block {
                            let c = &*client;
                            let _ = halt!(
                                resume_undo(link, env, |q| async move { c.batch_execute(&q).await }).await,
                                Some(reply)
                            );
                        }
                        reply.fail_with(&e);
                        halt!(probe(client, link, env, s.tx).await, None);
                        return Ok(None);
                    }
                }
            }
        };
        // A cancel that reached the server after it answered the parse found the session idle
        // and stopped nothing: the statement must not start after it.
        if env.cancel.asked() {
            return unsent(client, link, env, s.tx, reply, step, opened).await;
        }
        if opened && stmt.columns().is_empty() {
            // Its transaction was opened only to parse it: it runs as statements without rows
            // do (some cannot run in a transaction block), one round trip more.
            drop(stmt);
            let _ = halt!(roll_back_own(client, link, env).await, Some(reply));
            if env.cancel.asked() {
                return unsent(client, link, env, s.tx, reply, step, false).await;
            }
            return no_rows(client, link, env, s.tx, reply, sql, step).await;
        }
        if stmt.columns().is_empty() && (s.tx.first_due() || !s.tx.block && env.wrapped(sql)) {
            return wrapped_no_rows(client, link, env, s.tx, reply, &stmt, sql, step).await;
        }
        if stmt.columns().is_empty() {
            return match halt!(link.guard(token, client.execute(&stmt, &[])).await, Some(reply)) {
                Ok(count) => no_rows_done(client, link, env, s.tx, reply, sql, step, count).await,
                // Gone before it ran (outside the user's block, its Bind is a request of its
                // own): prepared and run once more.
                Err(e) if gone(&e) && !s.tx.block && (!prepared_again || !fell_back) => {
                    let off = vanished(s.prepared, env, false);
                    if off && !fell_back {
                        fell_back = true;
                    } else if !prepared_again {
                        prepared_again = true;
                    } else {
                        reply.fail_with(&e);
                        halt!(probe(client, link, env, s.tx).await, None);
                        return Ok(None);
                    }
                    continue;
                }
                Err(e) => {
                    reply.fail_in(&e, s.tx.opening.is_some());
                    halt!(probe(client, link, env, s.tx).await, None);
                    Ok(None)
                }
            };
        }
        // Kept for runs outside the user's block only: one prepared inside it is never
        // reused there, and keeping it would evict the statements runs outside reuse.
        if !reused && !s.tx.block && !s.prepared.off {
            s.prepared.put(sql, stmt.clone());
        }
        // Row-returning: through a portal, inside the user's block or a transaction of its own.
        match portal(client, link, env, s.tx, reply, &stmt, sql, step, opened).await? {
            After::Next(r) => return Ok(Some((r, Outcome::Command(command_tag(sql).0)))),
            After::Done => return Ok(None),
            // Gone (outside the user's block): the server lost it a second time on this
            // connection, so the cache goes off and it runs once more without it.
            After::Stale { all: true, reply: r } if !opened && !fell_back && vanished(s.prepared, env, false) => {
                fell_back = true;
                reply = r;
            }
            After::Stale { all, reply: r } if !prepared_again => {
                // Nothing ran: prepare it again and run it once more.
                if all {
                    s.prepared.clear();
                } else {
                    s.prepared.forget(sql);
                }
                prepared_again = true;
                reply = r;
            }
            // Stale again right after it was prepared again (DDL on the table while it
            // runs): retrying could go on forever, so the user runs it again.
            After::Stale { reply: r, .. } => {
                s.prepared.forget(sql);
                r.fail(DbError::SchemaChanged, false);
                halt!(probe(client, link, env, s.tx).await, None);
                return Ok(None);
            }
            After::Failed => {
                s.prepared.forget(sql);
                halt!(probe(client, link, env, s.tx).await, None);
                return Ok(None);
            }
        }
    }
}

/// The run was cancelled before its statement was sent: the cancel found nothing of it running at
/// the server, so it is not sent, and the run ends cancelled. What the session set up for it is
/// undone: the transaction it was parsed in (`opened`, [`prepare_opened`]), or a `Resume`'s
/// savepoint in the user's block, which goes on as it was.
async fn unsent<'a>(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &Tx,
    reply: Reply<'a>,
    step: Step,
    opened: bool,
) -> Result<Option<(Reply<'a>, Outcome)>, Halted<'a>> {
    if opened {
        let _ = halt!(roll_back_own(client, link, env).await, Some(reply));
    } else if step.resume && tx.block {
        let undo = resume_undo(link, env, |q| async move { client.batch_execute(&q).await }).await;
        let _ = halt!(undo, Some(reply));
    }
    reply.fail(DbError::Cancelled, true);
    Ok(None)
}

/// End the transaction a statement was parsed in ([`prepare_opened`]) before anything ran in it,
/// the user's cancels held meanwhile ([`undone`]): one still on its way never leaves it open.
async fn roll_back_own(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
) -> Result<Result<(), tokio_postgres::Error>, Closed> {
    let _held = Held::new(&env.token.hold).await;
    undone(link, env, "ROLLBACK", |q| async move { client.batch_execute(&q).await }).await
}

/// Run a statement without rows (one [`returns_no_rows`] knows, or one whose description has
/// no columns): parsed, bound and run as the unnamed statement in one write, inside the user's
/// block after its first statements when they are due, else in a transaction of its own that
/// starts with them when the session wraps its statements (read-only, a search path per
/// transaction).
#[allow(clippy::too_many_arguments)]
async fn no_rows<'a>(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    reply: Reply<'a>,
    sql: &str,
    step: Step,
) -> Result<Option<(Reply<'a>, Outcome)>, Halted<'a>> {
    let token = Some(env.token);
    // Before the last statement, rows a rule returned are all read (0: no limit), so the
    // statement runs to its end; they are not shown.
    let max_rows = if step.last { ask(env.page_size, &None, None) } else { 0 };
    // Read-only or a search path per transaction: in the user's block, after the first
    // statements if it is new; outside it, in a transaction of its own that starts with
    // them (`BEGIN READ ONLY`, `SET LOCAL search_path …`).
    let (before, after) = if tx.block {
        (tx.take_first(env), None)
    } else if env.wrapped(sql) {
        (env.begin_for(sql), Some("COMMIT"))
    } else {
        (Vec::new(), None)
    };
    let executed = client.execute_pipelined_wrapped(sql, max_rows, &before, after);
    let executed = halt!(link.guard(token, executed).await, Some(reply));
    if executed.is_err() && after.is_some() {
        // The failure left the `BEGIN READ ONLY` block open and aborted.
        let _ = halt!(link.guard(None, client.batch_execute("ROLLBACK")).await, Some(reply));
    }
    match executed {
        Ok(done) => match done.statement {
            None => {
                let count = done.rows_affected.unwrap_or(0);
                no_rows_done(client, link, env, tx, reply, sql, step, count).await
            }
            // A rule made it return rows after all (in the text format). Rows beyond a
            // page are gone with the implicit transaction: said so, never shown as all.
            Some(stmt) => {
                let reply = if step.last {
                    let rows = done.rows.len().min(env.page_size);
                    let text = vec![0; stmt.columns().len()];
                    let columns = columns_of(stmt.columns(), &text);
                    let paged = reply.page(columns, decode(&done.rows[..rows], &text), false, step.start.elapsed());
                    if !done.complete || done.rows.len() > env.page_size {
                        paged.fail(DbError::RowsNotRead(rows as u64), false);
                    }
                    None
                } else {
                    Some((reply, Outcome::Command(command_tag(sql).0)))
                };
                if tx.opening.is_some() {
                    env.report(tx, tx.block);
                }
                match tx_after(sql) {
                    TxAfter::Same => {}
                    _ => halt!(probe(client, link, env, tx).await, reply.map(|(r, _)| r)),
                }
                Ok(reply)
            }
        },
        Err(e) => {
            reply.fail_in(&e, after.is_some() && env.per_tx() || tx.opening.is_some());
            halt!(probe(client, link, env, tx).await, None);
            Ok(None)
        }
    }
}

/// Prepare `sql`. With a search path per transaction the server must parse it with that path
/// (it resolves names then): outside the user's block it is parsed in a transaction of its own
/// that sets it (`BEGIN`, `SET LOCAL …`, Parse, `COMMIT`), in the user's new block after the
/// block's first statements; the same write either way.
///
/// With the cache off (`off`) it is the unnamed statement in the user's block too, after the
/// block's first statements when they are due: nothing of it is left on the server connection
/// once the block ends (outside the block see [`prepare_opened`]).
async fn prepare(
    client: &Client,
    env: &Env<'_>,
    tx: &mut Tx,
    sql: &str,
    off: bool,
) -> Result<Statement, tokio_postgres::Error> {
    if off && tx.block {
        return client.prepare_unnamed_wrapped(sql, &tx.take_first(env), None).await;
    }
    match env.per_tx() {
        true if !tx.block => {
            let before: Vec<String> = std::iter::once("BEGIN".to_string()).chain(env.each_tx.iter().cloned()).collect();
            client.prepare_wrapped(sql, &before, Some("COMMIT")).await
        }
        true if tx.first_pending => {
            let first = tx.take_first(env);
            client.prepare_wrapped(sql, &first, None).await
        }
        // What is queued (a manual commit's `BEGIN`, the run savepoint) goes out first: a
        // statement that fails to parse would abort the block without it.
        _ if tx.first_due() => {
            let first = tx.take_first(env);
            client.prepare_wrapped(sql, &first, None).await
        }
        _ => client.prepare(sql).await,
    }
}

/// Prepare `sql` with the cache off, outside the user's block: the transaction it runs in
/// starts first (`BEGIN`, or the session's own start: `BEGIN READ ONLY`, `SET LOCAL
/// search_path …`), then `sql` is parsed as the unnamed statement, in one write. The block
/// stays open for its portal ([`Client::transaction_opened`]), so a pooler in transaction mode
/// keeps the server connection the statement is on; nothing is left there afterwards. A
/// failure leaves the block open and aborted, for the caller to roll back.
async fn prepare_opened(client: &Client, env: &Env<'_>, sql: &str) -> Result<Statement, tokio_postgres::Error> {
    client.prepare_unnamed_wrapped(sql, &env.begin_for(sql), None).await
}

/// A prepared statement without rows on a session that sends statements first in each
/// transaction, when a transaction of its own (`BEGIN READ ONLY`, `SET LOCAL search_path …`,
/// outside the user's block) or the block's first statements (in the user's new block) have
/// to go out with it: bound and run to its end in one write, then its own transaction is
/// committed.
#[allow(clippy::too_many_arguments)]
async fn wrapped_no_rows<'a>(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    reply: Reply<'a>,
    stmt: &Statement,
    sql: &str,
    step: Step,
) -> Result<Option<(Reply<'a>, Outcome)>, Halted<'a>> {
    // A transaction of the session's own that sets the path (not the user's block), or one
    // opened for it (manual commit).
    let path_tx = !tx.block && env.per_tx() || tx.opening.is_some();
    let txn = if tx.block {
        client.transaction_in_block_with(tx.take_first(env))
    } else {
        client.transaction_pipelined_with(env.begin_for(sql))
    };
    let ran = halt!(link.guard(Some(env.token), txn.bind_first_page(stmt, &[], 0)).await, Some(reply));
    let count = match ran {
        Ok(first) => {
            drop(first.portal);
            match halt!(finish(txn, true, link).await, Some(reply)) {
                Ok(()) => first.rows_affected.unwrap_or(0),
                Err(e) => {
                    reply.fail_with(&e);
                    halt!(probe(client, link, env, tx).await, None);
                    return Ok(None);
                }
            }
        }
        Err(e) => {
            let _ = halt!(finish(txn, false, link).await, Some(reply));
            reply.fail_in(&e, path_tx);
            halt!(probe(client, link, env, tx).await, None);
            return Ok(None);
        }
    };
    no_rows_done(client, link, env, tx, reply, sql, step, count).await
}

/// The savepoint an `EXPLAIN ANALYZE` inside the user's block runs in.
const SAVEPOINT: &str = "datarig_explain";

/// Whether `sql` is an `EXPLAIN ANALYZE`, whose statement runs to measure its plan: it runs in a
/// transaction (or, inside the user's block, a savepoint) that is rolled back, whatever it
/// wraps, so it never keeps a change. The UI says so when it wraps more
/// than a read.
fn rolls_back(sql: &str) -> bool {
    let first = lex(sql).into_iter().find(|t| !t.is_trivia());
    first.is_some_and(|t| t.text(sql).eq_ignore_ascii_case("EXPLAIN")) && risk::classify(sql).rolls_back()
}

/// One statement of a run.
#[derive(Clone, Copy)]
struct Step {
    last: bool,
    /// Its place in the run (from 0).
    index: usize,
    start: Instant,
    /// Rows of a row-returning last statement to read and drop before its first page (a
    /// `Resume`); 0 for a run.
    skip: u64,
    /// The app runs it again for the user (`Resume`), not the user.
    resume: bool,
    /// A last statement's result with more rows keeps its portal open outside the user's block
    /// (`PagingMode::Hold`); otherwise it ends with its first page.
    hold: bool,
    /// The most rows a last statement's result shows (past `skip`), `None`: all. Never more
    /// is read from its portal, and it ends at that row as if the result ended there.
    cap: Option<u64>,
}

/// Whether `sql` changes rows for certain (`INSERT … RETURNING`, a `WITH` that writes), by its text: not one that only
/// locks them, nor one that calls a function which may.
fn writes(sql: &str) -> bool {
    let risk = risk::classify(sql);
    risk.writes && risk.explain == risk::Explain::No
}

/// The outcome of statement `sql`, which wrote and returned `rows` rows that were all read: as many were changed,
/// but for a `WITH`, whose rows are those of its last part.
fn returned(sql: &str, rows: u64) -> Outcome {
    match first_word(sql).as_deref() {
        Some("INSERT" | "UPDATE" | "DELETE" | "MERGE") => Outcome::Affected(rows),
        _ => Outcome::Command(format!("SELECT {rows}")),
    }
}

/// The `COMMIT` after a statement failed with `e`. When the connection ended meanwhile (a server error that ends the
/// session is a `FATAL` one), whether changes (`wrote`) were committed is not known.
fn commit_failed(reply: Reply<'_>, e: &tokio_postgres::Error, wrote: bool) {
    let ended = e.as_db_error().is_none_or(|d| matches!(d.severity(), "FATAL" | "PANIC"));
    if wrote && ended { reply.fail(DbError::CommitUnknown, false) } else { reply.fail_with(e) }
}

/// How a row-returning statement ended.
enum After<'a> {
    /// Not the last statement: go on with the next, with the run's reply.
    Next(Reply<'a>),
    /// The run is over (answered).
    Done,
    /// It failed (answered); the transaction state must be asked for.
    Failed,
    /// Its prepared statement no longer fits its result or is gone ([`stale`]): nothing ran
    /// and nothing was answered. `all`: the server has none of the session's statements
    /// ([`gone`]).
    Stale { all: bool, reply: Reply<'a> },
}

/// Run a row-returning statement through a portal. The last statement of a run held
/// (`PagingMode::Hold`, or inside the user's block) keeps the portal open while more rows follow
/// and serves `FetchMore` until the result is complete, a `ClosePortal` for it arrives, or
/// another command ends it (that one is processed next), but for one that changes rows, which is read to its end
/// and committed before it is answered (its rows go to the UI meanwhile, as those of a statement before the last);
/// one not held ends its portal and
/// transaction with its first page (`DbEvent::Released` before the page when more rows follow).
#[allow(clippy::too_many_arguments)]
async fn portal<'a>(
    client: &mut Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    reply: Reply<'a>,
    stmt: &Statement,
    sql: &str,
    step: Step,
    opened: bool,
) -> Result<After<'a>, Halted<'a>> {
    let Step { last, start, index, skip, resume, hold, cap } = step;
    // `EXPLAIN ANALYZE` ran its statement only to measure it: its transaction is rolled back.
    let keep = !rolls_back(sql);
    let id = reply.id;
    let token = Some(env.token);
    #[cfg(test)]
    if let Some(hook) = env.before_bind {
        hook().await;
    }
    // Outside the user's block the portal needs a transaction of its own; its `BEGIN` (`BEGIN
    // READ ONLY` on a read-only session, then a search path set per transaction) goes out with
    // the first page. It is reported only if it stays open (a result with more rows): one that
    // ends within the run would only make the indicator flicker. In the user's new block the
    // session's first statements (`SET TRANSACTION READ ONLY`, the path) go out first.
    //
    // A statement the app runs again for the user inside the user's block (`Resume`) runs under
    // the savepoint `run` set for it ([`RESUME_SAVEPOINT`]), as a count does: released when its
    // portal ends, rolled back to when it fails or is cancelled (on its first page, while it
    // skips, or on a later page), so it never aborts the user's transaction nor undoes what the
    // user did in it.
    let savepoint = resume && tx.block;
    //
    // No hold (`PagingMode::NoHold`), outside the user's block: the last statement's portal and
    // its transaction end with its first page, and nothing stays open on the server while the
    // user reads it (no lock, no snapshot, no transaction). The `COMMIT` (`ROLLBACK` for `EXPLAIN
    // ANALYZE`) goes out after the Execute in the same write, so the page is read and the
    // transaction ended in one round trip; a `Resume` whose skipped rows need more than its first
    // request reads them first and ends it right after.
    let release = last && !hold && !tx.block;
    //
    // With the cache off its transaction began before the statement was parsed (`opened`,
    // [`prepare_opened`]).
    let mut txn = if tx.block {
        client.transaction_in_block_with(tx.take_first(env))
    } else if opened {
        client.transaction_opened()
    } else if env.wraps() || env.own_read_only {
        client.transaction_pipelined_with(env.begin_for(sql))
    } else {
        client.transaction_pipelined()
    };
    let page_size = env.page_size;
    let mut carry = None;
    // The rows the result may still show (`cap`, only for the last statement): the next
    // requests stay within them.
    let mut left = if last { cap } else { None };
    // A `Resume` reads the rows it skips first, a chunk at a time, and the page after them
    // with the last chunk (one round trip when they fit in one).
    let max_rows = if skip > 0 { skip_chunk(skip, page_size, left) } else { ask(page_size, &carry, left) };
    let formats = formats_of(stmt);
    // The first request reads everything the page needs (the skipped rows, the page and the
    // row that tells whether more follow): it can end the transaction too.
    let end_now = release && skip.saturating_add(wanted(page_size, left) as u64) <= max_rows as u64;
    let bound = if end_now {
        let end = if keep { "COMMIT" } else { "ROLLBACK" };
        halt!(link.guard(token, txn.bind_first_page_then(stmt, &formats, max_rows, end)).await, Some(reply))
    } else {
        halt!(link.guard(token, txn.bind_first_page(stmt, &formats, max_rows)).await, Some(reply))
    };
    let first = match bound {
        Ok(first) => first,
        Err(e) => {
            if savepoint {
                // An aborted block refuses this too, and stays as it was.
                let t = &txn;
                let _ = halt!(resume_undo(link, env, |q| async move { t.batch_execute(&q).await }).await, Some(reply));
            }
            let _ = halt!(finish(txn, false, link).await, Some(reply));
            if stale(&e) && !tx.block {
                env.report(tx, tx.block);
                return Ok(After::Stale { all: gone(&e), reply });
            }
            reply.fail_in(&e, !tx.block && env.per_tx() || tx.opening.is_some());
            return Ok(After::Failed);
        }
    };
    let FirstPage { portal, columns, rows, complete, .. } = first;
    let rows = if skip > 0 && last {
        // Drop `skip` rows, then ask for what the page after them still needs. A result that
        // now ends within them answers with an empty last page.
        let mut rows = rows;
        let mut left = skip;
        let mut ended = complete;
        let mut failed = None;
        loop {
            let n = rows.len() as u64;
            if n >= left {
                rows.drain(..usize::try_from(left).unwrap_or(usize::MAX));
                left = 0;
                break;
            }
            left -= n;
            rows.clear();
            if ended {
                break;
            }
            let asked = skip_chunk(left, page_size, cap);
            match halt!(link.guard(token, txn.query_portal(&portal, asked)).await, Some(reply)) {
                Ok(more) => {
                    ended = (more.len() as i32) < asked;
                    rows = more;
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let want = ask(page_size, &carry, cap) as usize;
        if failed.is_none() && left == 0 && !ended && rows.len() < want {
            let asked = i32::try_from(want - rows.len()).unwrap_or(i32::MAX);
            match halt!(link.guard(token, txn.query_portal(&portal, asked)).await, Some(reply)) {
                Ok(more) => rows.extend(more),
                Err(e) => failed = Some(e),
            }
        }
        if let Some(e) = failed {
            drop(portal);
            if savepoint {
                let t = &txn;
                let _ = halt!(resume_undo(link, env, |q| async move { t.batch_execute(&q).await }).await, Some(reply));
            }
            let _ = halt!(finish(txn, false, link).await, Some(reply));
            reply.fail_with(&e);
            return Ok(After::Failed);
        }
        if left > 0 {
            drop(portal);
            let paged = reply.page(columns_of(&columns, &formats), Vec::new(), false, start.elapsed());
            return committed(txn, keep, savepoint, link, env, tx, paged).await;
        }
        rows
    } else {
        rows
    };
    // The last statement of a run held, when it changes rows and has more than a page of them to show: held, its
    // changes would not be committed while the user reads them.
    let whole = last && hold && !tx.block && !resume && cap.is_none() && writes(sql) && rows.len() > page_size;
    if !last || whole {
        // A statement before the last runs to its end, as psql runs it (volatile functions and
        // row locks take effect for every row): all its rows are fetched, page by page, and go
        // to the UI as the statement's own result.
        let mut total = 0;
        let (page, mut more) = split_page(&mut carry, rows, page_size);
        total += page.len() as u64;
        let (columns, rows) = (Some(columns_of(&columns, &formats)), decode(&page, &formats));
        let _ = env.events.send(DbEvent::StepRows { id, index, columns, rows, more });
        while more {
            // Cancelled between two pages: the statement stops, the rest does not run.
            if env.cancel.asked() {
                drop(portal);
                let _ = halt!(finish(txn, false, link).await, Some(reply));
                reply.fail(DbError::Cancelled, true);
                return Ok(After::Failed);
            }
            match halt!(link.guard(token, txn.query_portal(&portal, ask(page_size, &carry, None))).await, Some(reply)) {
                Ok(fetched) => {
                    let (page, m) = split_page(&mut carry, fetched, page_size);
                    more = m;
                    total += page.len() as u64;
                    let rows = decode(&page, &formats);
                    let _ = env.events.send(DbEvent::StepRows { id, index, columns: None, rows, more });
                }
                Err(e) => {
                    drop(portal);
                    let _ = halt!(finish(txn, false, link).await, Some(reply));
                    reply.fail_with(&e);
                    return Ok(After::Failed);
                }
            }
        }
        drop(portal);
        // Committed, the run goes on with the next statement.
        return match halt!(finish(txn, keep, link).await, Some(reply)) {
            Ok(()) => {
                env.report(tx, tx.block);
                if !last {
                    return Ok(After::Next(reply));
                }
                reply.done(returned(sql, total), start.elapsed());
                Ok(After::Done)
            }
            Err(e) => {
                commit_failed(reply, &e, keep && writes(sql));
                Ok(After::Failed)
            }
        };
    }
    let (rows, mut more) = split_page(&mut carry, rows, page_size);
    // At the cap the result ends here, whatever rows the server still has.
    more = more && !spend(&mut left, rows.len());
    let (columns, rows) = (columns_of(&columns, &formats), decode(&rows, &formats));
    if !more {
        // Complete in one page: nothing stays open. A plain read is shown at once and its
        // transaction ends right after; rows of a statement that may write are shown once its
        // `COMMIT` succeeded.
        drop(portal);
        if plain_read(sql) || tx.block {
            let paged = reply.page(columns, rows, false, start.elapsed());
            return committed(txn, keep, savepoint, link, env, tx, paged).await;
        }
        return match halt!(finish(txn, keep, link).await, Some(reply)) {
            Ok(()) => {
                reply.page(columns, rows, false, start.elapsed());
                env.report(tx, tx.block);
                Ok(After::Done)
            }
            Err(e) => {
                commit_failed(reply, &e, keep && writes(sql));
                Ok(After::Failed)
            }
        };
    }
    if release {
        // Not held: the portal goes and its transaction ends now (already, when the first
        // request ended it), before the page is the answer; past the page the app can only run
        // the statement again.
        drop(portal);
        if let Err(e) = halt!(finish(txn, keep, link).await, Some(reply)) {
            reply.fail_with(&e);
            return Ok(After::Failed);
        }
        env.report(tx, tx.block);
        let _ = env.events.send(DbEvent::Released { id });
        reply.page(columns, rows, true, start.elapsed());
        return Ok(After::Done);
    }
    // The portal stays open for more rows, and with it the transaction that holds it.
    env.report(tx, true);
    let paged = reply.page(columns, rows, true, start.elapsed());
    while more {
        match link.next().await {
            Next::Command(DbCommand::FetchMore { id: fid }) if fid == id => {
                let t0 = Instant::now();
                let asked = ask(page_size, &carry, left);
                // The carried-over row is all the cap still lets the page have: nothing to read.
                let fetched = if asked == 0 {
                    Ok(Ok(Vec::new()))
                } else {
                    link.guard(token, txn.query_portal(&portal, asked)).await
                };
                let fetched = match fetched {
                    Ok(fetched) => fetched,
                    Err(closed) => {
                        // The user's cancel did not get through: the fetch ends cancelled.
                        if closed.by_cancel() {
                            paged.fail(DbError::Cancelled, true);
                        }
                        return Err(Halted { stop: Stop::from(closed), reply: None });
                    }
                };
                match fetched {
                    Ok(rows) => {
                        let (rows, m) = split_page(&mut carry, rows, page_size);
                        more = m && !spend(&mut left, rows.len());
                        let _ = env.events.send(DbEvent::Page {
                            id,
                            columns: None,
                            rows: decode(&rows, &formats),
                            more,
                            elapsed: t0.elapsed(),
                        });
                    }
                    Err(e) => {
                        drop(portal);
                        if savepoint {
                            let t = &txn;
                            let _ =
                                halt!(resume_undo(link, env, |q| async move { t.batch_execute(&q).await }).await, None);
                        }
                        let _ = halt!(finish(txn, false, link).await, None);
                        paged.fail_with(&e);
                        return Ok(After::Failed);
                    }
                }
            }
            // The UI closes a result nobody paged for a while (policy `paging_idle_timeout`):
            // it ends like a finished one, except that the user's own block stays open.
            Next::Command(DbCommand::ClosePortal { id: cid }) if cid == id => break,
            // A count of this result's rows runs in the portal's transaction, under a
            // savepoint: the portal goes on paging after it, whatever it answered.
            // No time limit: it runs in the portal's transaction, whose settings stay the user's.
            Next::Command(DbCommand::Count { id: cid, sql, limit: _ }) => {
                if env.cancel.begin() {
                    let _ = env.events.send(cancelled_count(cid));
                    continue;
                }
                let (result, snapshot) = match counted_in(&txn, link, env, &sql, tx.block).await {
                    Ok(counted) => counted,
                    Err(closed) => {
                        return Err(Halted { stop: unanswered(env.events, closed, cancelled_count(cid)), reply: None });
                    }
                };
                let _ = env.events.send(DbEvent::Counted { id: cid, result, snapshot });
            }
            // So does a count of a column's values.
            Next::Command(DbCommand::GroupCount { id: cid, sql, limit: _ }) => {
                if env.cancel.begin() {
                    let _ = env.events.send(cancelled_group_count(cid));
                    continue;
                }
                let (result, snapshot) = match group::group_counted_in(&txn, link, env, &sql, tx.block).await {
                    Ok(counted) => counted,
                    Err(closed) => {
                        let stop = unanswered(env.events, closed, cancelled_group_count(cid));
                        return Err(Halted { stop, reply: None });
                    }
                };
                let _ = env.events.send(DbEvent::GroupCounted { id: cid, result, snapshot });
            }
            // So does a peek at the rows a key of the result links.
            Next::Command(DbCommand::Peek { id: cid, sql, max_rows }) => {
                if env.cancel.begin() {
                    let _ = env.events.send(cancelled_peek(cid));
                    continue;
                }
                let result = match peek::peeked_in(&txn, link, env, &sql, max_rows, tx.block).await {
                    Ok(result) => result,
                    Err(closed) => {
                        return Err(Halted { stop: unanswered(env.events, closed, cancelled_peek(cid)), reply: None });
                    }
                };
                let _ = env.events.send(DbEvent::Peeked { id: cid, result });
            }
            // Not while the portal holds a transaction open: the locks planning takes would last
            // as long as it does. Nothing is sent; the result goes on paging.
            Next::Command(DbCommand::Estimate { id: cid, .. }) => {
                if env.cancel.begin() {
                    let _ = env.events.send(cancelled_estimate(cid));
                    continue;
                }
                let _ = env.events.send(DbEvent::Estimated { id: cid, result: Err(DbError::NotSupported) });
            }
            // So is the allowlist's question, which leaves the portal paging too.
            Next::Command(DbCommand::CheckRepeat { id: cid, sql }) => {
                if env.cancel.begin() {
                    let _ = env.events.send(cancelled_check(cid));
                    continue;
                }
                let result = match checked_repeat_in(&txn, link, env, &sql, tx.block).await {
                    Ok(result) => result,
                    Err(closed) => {
                        return Err(Halted { stop: unanswered(env.events, closed, cancelled_check(cid)), reply: None });
                    }
                };
                let _ = env.events.send(DbEvent::RepeatChecked { id: cid, result });
            }
            // So is where the session stands.
            Next::Command(DbCommand::LoadPlace { id: cid, asks }) => {
                if env.cancel.begin() {
                    let _ = env.events.send(cancelled_place(cid));
                    continue;
                }
                let result = match place::place_in(&txn, link, env, &asks, tx.block).await {
                    Ok(result) => result,
                    Err(closed) => {
                        return Err(Halted { stop: unanswered(env.events, closed, cancelled_place(cid)), reply: None });
                    }
                };
                let _ = env.events.send(DbEvent::Placed { id: cid, result });
            }
            // Answered from what is known (nothing is sent in the portal's transaction): the
            // result goes on paging.
            Next::Command(DbCommand::ServerSession { request }) => {
                let _ = env.events.send(DbEvent::ServerSession { request, own: env.own.answer(), shown: None });
            }
            // Asked again once nothing is held.
            Next::Command(DbCommand::SessionQuery { request }) => {
                let _ = env.events.send(DbEvent::SessionQuery { request: Some(request), sql: None });
            }
            Next::Command(DbCommand::FetchMore { .. } | DbCommand::ClosePortal { .. }) => {}
            Next::Command(other) => {
                link.requeue(other);
                break;
            }
            // Dropping the connection rolls the implicit transaction back.
            Next::Closed => return Err(Halted { stop: Stop::Closed, reply: None }),
            Next::Lost(reason) => return Err(Halted { stop: Stop::Lost(reason), reply: None }),
        }
    }
    drop(portal);
    committed(txn, keep, savepoint, link, env, tx, paged).await
}

/// Commit the portal's transaction after its first page was the answer (roll it back unless
/// `keep`), and report the state; a failed `COMMIT` fails the statement (after its rows, which
/// the UI then replaces with the error). `savepoint`: a resumed statement's savepoint in the
/// user's block is released first.
async fn committed<'a>(
    txn: Transaction<'_>,
    keep: bool,
    savepoint: bool,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    paged: Paged<'_>,
) -> Result<After<'a>, Halted<'a>> {
    let t = &txn;
    if savepoint
        && let Err(e) = halt!(resume_release(link, env, |q| async move { t.batch_execute(&q).await }).await, None)
    {
        paged.fail_with(&e);
        return Ok(After::Failed);
    }
    match halt!(finish(txn, keep, link).await, None) {
        Ok(()) => {
            env.report(tx, tx.block);
            Ok(After::Done)
        }
        Err(e) => {
            paged.fail_with(&e);
            Ok(After::Failed)
        }
    }
}

/// Back to before a `Resume`'s savepoint ([`RESUME_UNDO`]) with `send`, the user's cancels held
/// meanwhile and the undo sent again once when a cancel landed on it all the same ([`undone`]):
/// a cancel that stopped the statement, and another the user asked after it, never leave the
/// user's block aborted.
async fn resume_undo<F, Fut>(
    link: &mut Link,
    env: &Env<'_>,
    send: F,
) -> Result<Result<(), tokio_postgres::Error>, Closed>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<(), tokio_postgres::Error>>,
{
    let _held = Held::new(&env.token.hold).await;
    undone(link, env, RESUME_UNDO, send).await
}

/// Leave a `Resume`'s savepoint ([`RESUME_RELEASE`]) with `send`, the user's cancels held
/// meanwhile; a release that failed (a cancel landed on it all the same) falls back to the undo
/// ([`undone`]), so the block is not left aborted. The release's failure, if it failed.
async fn resume_release<F, Fut>(
    link: &mut Link,
    env: &Env<'_>,
    send: F,
) -> Result<Result<(), tokio_postgres::Error>, Closed>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<(), tokio_postgres::Error>>,
{
    let _held = Held::new(&env.token.hold).await;
    match link.guard(None, send(RESUME_RELEASE.to_string())).await? {
        Ok(()) => Ok(Ok(())),
        Err(e) => {
            let _ = undone(link, env, RESUME_UNDO, send).await?;
            Ok(Err(e))
        }
    }
}

/// The savepoint a statement run again for the user (`Resume`) runs under in the user's block
/// (set in the request of the allowlist's check, [`check_text`]).
const RESUME_SAVEPOINT: &str = "SAVEPOINT datarig_resume";

/// Leaves [`RESUME_SAVEPOINT`] when the statement ran to its end or its portal closed.
const RESUME_RELEASE: &str = "RELEASE SAVEPOINT datarig_resume";

/// Back to before [`RESUME_SAVEPOINT`] when the statement failed or was cancelled: the user's
/// block is as it was (not aborted, its changes kept).
const RESUME_UNDO: &str = "ROLLBACK TO SAVEPOINT datarig_resume; RELEASE SAVEPOINT datarig_resume";

/// Rows a `Resume` reads (and drops) per request while it skips.
const SKIP_CHUNK: u64 = 10_000;

/// Rows to ask for while skipping, `left` still to skip: the page after them too (and the row
/// that tells whether more follow, within `cap`: [`wanted`]), at most [`SKIP_CHUNK`] at a time.
/// So the last chunk never reads past that page, and the portal stays where the page ends.
fn skip_chunk(left: u64, page_size: usize, cap: Option<u64>) -> i32 {
    let want = left.saturating_add(wanted(page_size, cap) as u64);
    i32::try_from(want.min(SKIP_CHUNK.max(page_size as u64 + 1))).unwrap_or(i32::MAX)
}

/// The savepoint a count or the allowlist's question runs under inside a transaction: a name
/// the user does not use, `datarig_count_` and 16 random hex digits, made once per process.
pub fn count_savepoint() -> &'static str {
    use std::hash::{BuildHasher, Hasher};
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
        format!("datarig_count_{n:016x}")
    })
}

/// The count in a simple query's answer (its first row's first value).
fn count_of(msgs: &[SimpleQueryMessage]) -> Result<u64, DbError> {
    msgs.iter()
        .find_map(|m| match m {
            SimpleQueryMessage::Row(r) => r.get(0).and_then(|v| v.parse().ok()),
            _ => None,
        })
        .ok_or(DbError::NoResult)
}

/// A failed count as the UI hears it (a cancel is `Cancelled`).
fn count_error(e: &tokio_postgres::Error) -> DbError {
    if is_cancel(e) { DbError::Cancelled } else { db_error(e) }
}

/// A failed step of a count or an estimate as the UI hears it: `query_canceled`, which the server
/// answers at a time limit too, is a cancel only when the user had asked for one for this run
/// (`asked`) and the server says it was one; otherwise the server's own words say what stopped it.
fn asked_error(e: &tokio_postgres::Error, asked: bool) -> DbError {
    if is_cancel(e) && asked && said(e) == Said::Request { DbError::Cancelled } else { db_error(e) }
}

/// What the server says stopped a statement with `query_canceled`. A cancel and a time limit
/// share one code, so its message is the only sign of which it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Said {
    /// Its statement time limit.
    TimeLimit,
    /// A cancel request, whoever sent it.
    Request,
    /// Words the app cannot read (a server that answers in another language): not known, and
    /// shown as they are.
    Unknown,
}

/// What the server says in so many words of the failure `e`.
fn said(e: &tokio_postgres::Error) -> Said {
    match e.as_db_error().map(|db| db.message()) {
        Some("canceling statement due to statement timeout") => Said::TimeLimit,
        Some("canceling statement due to user request") => Said::Request,
        _ => Said::Unknown,
    }
}

/// Whether the session runs `sql` as a count: only the app's `SELECT count(*)` of a statement
/// on the allowlist (`risk::repeat`), checked again here, because it goes out as one simple
/// query with the savepoint around it.
fn countable(sql: &str) -> bool {
    risk::repeat::repeatable(sql).is_ok()
}

/// Count with `sql` while no portal is open. Inside the user's block it runs
/// under a savepoint, rolled back to on failure, so a failed count never aborts the block (made
/// read-only first on a read-only session, as the block's first statement), without a time
/// limit (the block's settings are the user's); outside it, in a read-only transaction of its
/// own at `READ COMMITTED` ([`BEGIN_OWN_READ`] … `COMMIT`, one simple query), or with `limit` in
/// one whose time limits end with it too ([`limited_read`]). While whether a block is open is not
/// known (a probe failed) it is refused: a transaction of its own would end a block of the
/// user's with its `COMMIT`, and one there would have no limit. The allowlist's question to the
/// server goes first ([`check_text`]): in the savepoint's request inside the block, in a
/// transaction of its own as the count's outside it ([`own_check`]); two round trips outside
/// it, one inside. Also answers whether it counted in a snapshot fixed for the transaction (the
/// user's block at `REPEATABLE READ` or `SERIALIZABLE`, asked with [`ISOLATION`] in the same
/// request); outside a block it never does (it counts the rows committed when it runs).
async fn count(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    sql: &str,
    limit: Option<Duration>,
) -> Result<(Result<u64, DbError>, bool), Closed> {
    if !countable(sql) {
        return Ok((Err(DbError::NotSupported), false));
    }
    let check = match check_text(sql) {
        Ok(check) => check,
        Err(why) => return Ok((Err(why), false)),
    };
    // Inside the user's block (or maybe in it) a cancel that landed before the count's savepoint
    // exists would abort the block: the user's cancels wait until it does, and while it is undone.
    let Some(mut held) = held_start(env, tx.block || tx.unsure).await else {
        return Ok((Err(DbError::Cancelled), false));
    };
    // Whether a block is open must be known before a transaction of the count's own begins.
    if tx.unsure {
        probe(client, link, env, tx).await?;
        if tx.unsure {
            return Ok((Err(DbError::NotRepeatable(risk::repeat::NotRepeatable::TxUnknown)), false));
        }
    }
    let sp = env.savepoint;
    if tx.block {
        let first = tx.take_first_text(env);
        let asked = format!("{first}SAVEPOINT {sp}; {ISOLATION}; {check}");
        let text = format!("{sql}; RELEASE SAVEPOINT {sp}");
        let (fixed, answer) = count_checked(link, env, client.simple_query(&asked)).await?;
        let counted = match held_set(&mut held, env, answer) {
            Ok(()) => match link.guard(Some(env.token), client.simple_query(&text)).await? {
                Ok(msgs) => return Ok((count_of(&msgs), fixed)),
                Err(e) => asked_error(&e, env.cancel.asked()),
            },
            Err(why) => why,
        };
        held.hold().await;
        // Back to before the count (an aborted block refuses this too, and stays as it was);
        // the probe tells the block's state either way.
        let _ = undone(link, env, &count_undo(env), |q| async move { client.batch_execute(&q).await }).await?;
        probe(client, link, env, tx).await?;
        return Ok((Err(counted), false));
    }
    held.end();
    if let Some(limit) = limit {
        let read = limited_read(client, link, env, (limit, COUNT_LOCK_WAIT), &check, sql).await?;
        return Ok((read.and_then(|msgs| count_of(&msgs)), false));
    }
    if let Err(why) = own_check(client, link, env, &check, true).await? {
        return Ok((Err(why), false));
    }
    // Its own transaction, at `READ COMMITTED` whatever the session's default, in the same
    // request: no round trip more than the statement alone.
    let text = format!("{BEGIN_OWN_READ}; {}{sql}; COMMIT", env.path_text());
    let counted = match link.guard(Some(env.token), client.simple_query(&text)).await? {
        Ok(msgs) => count_of(&msgs),
        Err(e) => {
            // As it stood when the answer came: a cancel during the cleanup stopped nothing.
            let why = asked_error(&e, env.cancel.asked());
            // The failure left the transaction open and aborted (its `COMMIT` did not run).
            if !e.is_closed() {
                end_own(client, link).await?;
            }
            Err(why)
        }
    };
    Ok((counted, false))
}

/// The allowlist's question ([`check_text`]) outside a transaction block, in a read-only
/// transaction of its own at `READ COMMITTED` with the search path set per transaction, all in
/// one simple query ([`BEGIN_OWN_READ`] … `COMMIT`): whatever the session's default, it neither
/// waits for a safe snapshot (`SERIALIZABLE`, `default_transaction_deferrable`) nor is refused
/// on a standby. A refusal is a row of the answer, after which the `COMMIT` ran; a failure left
/// the transaction open and aborted, and it is ended ([`end_own`]). For a count (`count`) a
/// cancel of the user's that came while it was asked is `Cancelled` and a failure is worded by
/// [`asked_error`], as [`count_checked`] does; else as [`checked`] does.
async fn own_check(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    check: &str,
    count: bool,
) -> Result<Result<(), DbError>, Closed> {
    let text = format!("{BEGIN_OWN_READ}; {}{check}; COMMIT", env.path_text());
    let answer = link.guard(Some(env.token), client.simple_query(&text)).await?;
    let cancelled = env.cancel.asked();
    Ok(match answer {
        Ok(msgs) => {
            let cut = if count && cancelled { Err(DbError::Cancelled) } else { Ok(()) };
            check_answer(&msgs).and(cut)
        }
        Err(e) => {
            let why = if count { asked_error(&e, cancelled) } else { count_error(&e) };
            if !e.is_closed() {
                end_own(client, link).await?;
            }
            Err(why)
        }
    })
}

/// The planner's estimate of the rows of `sql` (the app's read of a table, on the allowlist,
/// checked again here) while no portal is open and outside a transaction block: its relations
/// locked and the allowlist's question ([`estimate_text`]), then its `EXPLAIN (FORMAT JSON)`,
/// never `ANALYZE`, in one read-only transaction of its own ([`limited_read`]): what was asked
/// about is what is planned, and the locks end with it. Two round trips. Inside a block (or when whether one is open is not known) nothing is sent:
/// the locks would last until the user ends it.
async fn estimate(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    sql: &str,
) -> Result<Result<u64, DbError>, Closed> {
    if risk::repeat::repeatable(sql).is_err() {
        return Ok(Err(DbError::NotSupported));
    }
    let ask = match estimate_text(sql) {
        Ok(ask) => ask,
        Err(why) => return Ok(Err(why)),
    };
    if tx.unsure {
        probe(client, link, env, tx).await?;
    }
    if tx.block || tx.unsure {
        return Ok(Err(DbError::NotSupported));
    }
    let format = datarig_core::engine::PG_PLAN;
    let explain = format.explain_sql(sql, false);
    let read = limited_read(client, link, env, (ESTIMATE_LIMIT, COUNT_LOCK_WAIT), &ask, &explain).await?;
    let read = read.map_err(|why| if why == DbError::NotFound { not_lockable(sql) } else { why });
    Ok(read.and_then(|msgs| {
        let plan = msgs.iter().find_map(|m| match m {
            SimpleQueryMessage::Row(r) => r.get(0).map(str::to_string),
            _ => None,
        });
        plan.and_then(|p| format.estimated_rows(&p)).ok_or(DbError::NoResult)
    }))
}

/// Run `text`, a read of the app's own, outside a transaction block with time limits that end
/// with it, in two requests. The first is `BEGIN READ ONLY`, the settings of each transaction
/// ([`Env::each_tx`]), the statement and lock wait limits ([`limited_begin`]) and `ask`, the
/// allowlist's question: the server skips what follows anything that fails, and `text` goes out
/// only once its answer says the limits took effect and nothing is in the way. The second is
/// `text` as a query of its own, with the `COMMIT` as another right behind it (one round trip): on
/// its own it gets its own statement timer, whatever the server does between the statements of a
/// query (before PostgreSQL 13 a timer begun under a longer session limit kept running through
/// them); a failed statement leaves the transaction aborted, which the `COMMIT` rolls back.
/// Pooler-safe: every setting is local to that transaction. The server stopping it at its limit
/// is [`DbError::TimedOut`] with the limit that applied, a cancel `Cancelled` ([`stopped`] tells
/// them apart); a lock wait past its limit is `LockTimeout`. The read is answered only when the
/// `COMMIT` went through: a failed one is the answer (the transaction may still be open, aborted:
/// [`end_own`] ends it); a lost connection is not an answer either.
async fn limited_read(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    (statement, lock): (Duration, Duration),
    ask: &str,
    text: &str,
) -> Result<Result<Vec<SimpleQueryMessage>, DbError>, Closed> {
    let first = format!("{}; {ask}", limited_begin(env.each_tx, statement, lock));
    let start = Instant::now();
    let (msgs, end) = link.guard(Some(env.token), streamed(client, &first)).await?;
    let (asked, ran) = (env.cancel.asked(), start.elapsed());
    let set = limits_end(&msgs);
    // The limit is in force from there on: what stopped the statements before it, or the
    // `COMMIT` after it, is not told by how long they took.
    let applied = set.and_then(|end| applied_limit(&msgs[..end]));
    let failed = |(e, asked, ran): (&tokio_postgres::Error, bool, Duration), applied| {
        if is_cancel(e) { stopped(asked, said(e), ran, applied).unwrap_or_else(|| db_error(e)) } else { db_error(e) }
    };
    let admitted = match (&end, set) {
        // What the first request names cannot be locked, or is not there.
        (Err(e), _) if matches!(e.code(), Some(c) if *c == SqlState::WRONG_OBJECT_TYPE || *c == SqlState::UNDEFINED_TABLE) => {
            Err(DbError::NotFound)
        }
        (Err(e), _) => Err(failed((e, asked, ran), applied)),
        (Ok(()), None) => Err(DbError::NoResult),
        // A cancel that came after the question found nothing running to stop.
        (Ok(()), Some(_)) if asked => Err(DbError::Cancelled),
        (Ok(()), Some(at)) => check_answer(&msgs[at..]),
    };
    if let Err(why) = admitted {
        if !end.is_err_and(|e| e.is_closed()) {
            end_own(client, link).await?;
        }
        return Ok(Err(why));
    }
    let start = Instant::now();
    // Each answer with what was known when it came: whether the user had asked to cancel this
    // run, and how long since the read was sent.
    let when = || (env.cancel.asked(), start.elapsed());
    let ((read, read_when), (commit, commit_when)) = link
        .guard(Some(env.token), async {
            tokio::join!(
                async {
                    let answer = client.simple_query(text).await;
                    (answer, when())
                },
                async {
                    let answer = client.batch_execute("COMMIT").await;
                    (answer, when())
                },
            )
        })
        .await?;
    let read = read.map_err(|e| failed((&e, read_when.0, read_when.1), applied));
    let Err(e) = commit else { return Ok(read) };
    let (asked, ran) = commit_when;
    if !e.is_closed() {
        end_own(client, link).await?;
    }
    // A failed read says why; a read whose transaction did not end is no answer.
    Ok(read.and(Err(failed((&e, asked, ran), None))))
}

/// End the transaction [`limited_read`] opened, which may still be open. A `ROLLBACK` that went
/// through leaves the session idle, whatever came before it; one a late cancel stopped is sent
/// once more. If that fails too the session is not known to be out of it and is not used again:
/// the connection is closed, which the session reports as lost, and the server rolls back.
async fn end_own(client: &Client, link: &mut Link) -> Result<(), Closed> {
    for _ in 0..2 {
        match link.guard(None, client.batch_execute("ROLLBACK")).await? {
            Ok(()) => return Ok(()),
            Err(e) if e.is_closed() => return Ok(()),
            Err(_) => {}
        }
    }
    link.close();
    Ok(())
}

/// What an estimate asks in its first request: the relations it reads locked as reading them
/// locks them ([`risk::repeat::lock_query`]), then the allowlist's question about what they are
/// now and whether planning them may run code it does not show
/// ([`risk::repeat::planner_query`]). Planning follows in the same transaction, so the answer
/// holds for what is planned.
fn estimate_text(sql: &str) -> Result<String, DbError> {
    use risk::repeat::{NotRepeatable, lock_query, names, planner_query};
    let check = check_text(sql)?;
    let names = names(sql).map_err(DbError::NotRepeatable)?;
    let Some(planner) = planner_query(&names) else {
        return Err(DbError::NotRepeatable(NotRepeatable::Unreadable));
    };
    let lock = lock_query(&names).map_or(String::new(), |lock| format!("{lock}; "));
    Ok(format!("{lock}{check}; {planner}"))
}

/// An estimate whose relations the server cannot lock (a materialized view, a foreign table, one
/// not found): what they are cannot be held still, so it is refused, by their names.
fn not_lockable(sql: &str) -> DbError {
    use risk::repeat::{NotRepeatable, names};
    let Ok(names) = names(sql) else { return DbError::NotRepeatable(NotRepeatable::Unreadable) };
    let written: Vec<String> = names
        .relations
        .iter()
        .map(|(schema, rel)| if schema.is_empty() { rel.clone() } else { format!("{schema}.{rel}") })
        .collect();
    DbError::NotRepeatable(NotRepeatable::NotATable(written.join(", ")))
}

/// A simple query's messages as far as they came, and how it ended: what ran before a failure
/// answered too.
async fn streamed(client: &Client, query: &str) -> (Vec<SimpleQueryMessage>, Result<(), tokio_postgres::Error>) {
    let mut msgs = Vec::new();
    let stream = match client.simple_query_raw(query).await {
        Ok(stream) => stream,
        Err(e) => return (msgs, Err(e)),
    };
    let mut stream = std::pin::pin!(stream);
    while let Some(msg) = stream.next().await {
        match msg {
            Ok(msg) => msgs.push(msg),
            Err(e) => return (msgs, Err(e)),
        }
    }
    (msgs, Ok(()))
}

/// A bounded read stopped with `query_canceled` (57014), which the server answers to a cancel
/// request and at the statement time limit alike. The limit ([`DbError::TimedOut`]) only when the
/// server says so (`said`), that limit had taken effect (`applied`) and the read had been sent
/// for that long; a cancel when the user had asked for one for this run when the answer came
/// (`asked`) and the server says it was a cancel request. Anything else (the session's own limit
/// before that, someone else's cancel, one of the user's that came too late to be held back,
/// either said in another language): `None`, the server's own words are the answer.
fn stopped(asked: bool, said: Said, ran: Duration, applied: Option<Duration>) -> Option<DbError> {
    match (said, applied) {
        (Said::TimeLimit, Some(applied)) if ran >= applied => Some(DbError::TimedOut(applied)),
        (Said::Request, _) if asked => Some(DbError::Cancelled),
        _ => None,
    }
}

/// How [`limited_read`] begins: [`BEGIN_OWN_READ`], the session's settings of each transaction
/// (`each_tx`), then `statement_timeout`, `lock_timeout` and `idle_in_transaction_session_timeout`
/// ([`OWN_READ_IDLE`]) for this transaction alone, each the shorter of the one given and the one
/// the session has (when it has one: a limit the user set is never made longer). The query
/// answers with each setting's name and the milliseconds it got.
///
/// It runs on the session's search path, which may put a schema of the user's before
/// `pg_catalog`: so it takes no operator and no cast (either is looked up on that path, and a
/// cast between built-in types read through their text can be one of the user's), only
/// functions named in `pg_catalog`, each given its exact argument types.
fn limited_begin(each_tx: &[String], statement: Duration, lock: Duration) -> String {
    let ms = |d: Duration| d.as_millis().clamp(1, i32::MAX as u128);
    let first: Vec<&str> = std::iter::once(BEGIN_OWN_READ).chain(each_tx.iter().map(String::as_str)).collect();
    format!(
        "{}; SELECT s.name, s.ms, pg_catalog.set_config(s.name, pg_catalog.textin(pg_catalog.int8out(s.ms)), \
         true) AS {LIMITS_COLUMN} FROM (SELECT g.name, CASE WHEN pg_catalog.int8gt(g.v, '0') AND pg_catalog.int8lt(g.v, l.ms) THEN \
         g.v ELSE l.ms END AS ms FROM (SELECT p.name, pg_catalog.int8in(pg_catalog.textout(p.setting)) AS v FROM \
         pg_catalog.pg_settings p) AS g JOIN (VALUES ('statement_timeout', pg_catalog.int8in('{}')), \
         ('lock_timeout', pg_catalog.int8in('{}')), ('idle_in_transaction_session_timeout', \
         pg_catalog.int8in('{}'))) AS l(name, ms) ON pg_catalog.texteq(g.name, l.name)) AS s",
        first.join("; "),
        ms(statement),
        ms(lock),
        ms(OWN_READ_IDLE),
    )
}

/// The most [`limited_read`]'s transaction may sit idle: it holds its locks between its two
/// requests, and if the connection stalls there the `COMMIT` never comes. The gap is a round trip
/// when nothing is wrong; past this the server ends the session and its locks with it.
const OWN_READ_IDLE: Duration = Duration::from_secs(10);

/// The name of the last column of what [`limited_begin`] answers, by which [`limits_end`] finds
/// it among the answers of the statements around it.
const LIMITS_COLUMN: &str = "datarig_limit";

/// Where the answer of [`limited_begin`] ends in the messages of its query: what follows is the
/// allowlist's. `None` when the query did not get that far.
fn limits_end(msgs: &[SimpleQueryMessage]) -> Option<usize> {
    let row = msgs.iter().position(
        |m| matches!(m, SimpleQueryMessage::Row(r) if r.columns().last().is_some_and(|c| c.name() == LIMITS_COLUMN)),
    )?;
    let done = msgs[row..].iter().position(|m| matches!(m, SimpleQueryMessage::CommandComplete(_)))?;
    Some(row + done + 1)
}

/// The statement time limit [`limited_begin`] set, as the server answered it.
fn applied_limit(msgs: &[SimpleQueryMessage]) -> Option<Duration> {
    msgs.iter().find_map(|m| match m {
        SimpleQueryMessage::Row(r) if r.get(0) == Some("statement_timeout") => {
            r.get(1).and_then(|v| v.parse::<u64>().ok()).map(Duration::from_millis)
        }
        _ => None,
    })
}

/// Count with `sql` while a portal is open, in the portal's transaction (the user's block, or
/// the one of its own the portal needs), under a savepoint rolled back to on failure: the
/// portal goes on paging after it and the transaction is not aborted, whatever the count
/// answers. Also answers whether that transaction has one snapshot for its whole life
/// (`REPEATABLE READ` or `SERIALIZABLE`, asked with [`ISOLATION`] in the same request).
/// `block`: that transaction is the user's block, whose cancels wait while the savepoint is
/// set and undone ([`held_start`]).
async fn counted_in(
    txn: &Transaction<'_>,
    link: &mut Link,
    env: &Env<'_>,
    sql: &str,
    block: bool,
) -> Result<(Result<u64, DbError>, bool), Closed> {
    if !countable(sql) {
        return Ok((Err(DbError::NotSupported), false));
    }
    let check = match check_text(sql) {
        Ok(check) => check,
        Err(why) => return Ok((Err(why), false)),
    };
    let Some(mut held) = held_start(env, block).await else {
        return Ok((Err(DbError::Cancelled), false));
    };
    let sp = env.savepoint;
    let asked = format!("SAVEPOINT {sp}; {ISOLATION}; {check}");
    let text = format!("{sql}; RELEASE SAVEPOINT {sp}");
    let (fixed, answer) = count_checked(link, env, txn.simple_query(&asked)).await?;
    let counted = match held_set(&mut held, env, answer) {
        Ok(()) => match link.guard(Some(env.token), txn.simple_query(&text)).await? {
            Ok(msgs) => return Ok((count_of(&msgs), fixed)),
            Err(e) => asked_error(&e, env.cancel.asked()),
        },
        Err(why) => why,
    };
    held.hold().await;
    let _ = undone(link, env, &count_undo(env), |q| async move { txn.batch_execute(&q).await }).await?;
    Ok((Err(counted), false))
}

/// The allowlist's question about `sql` alone (`DbCommand::CheckRepeat`) while no portal is
/// open: inside the user's block under a savepoint rolled back to after it (so a failure does
/// not abort the block), otherwise as a query of its own. One round trip.
async fn check_repeat(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    sql: &str,
) -> Result<Result<(), DbError>, Closed> {
    let check = match check_text(sql) {
        Ok(check) => check,
        Err(why) => return Ok(Err(why)),
    };
    let sp = env.savepoint;
    // An aborted block takes nothing but its end: not asked, refused (the user is asked).
    if tx.block && tx.aborted {
        return Ok(Err(DbError::NotRepeatable(risk::repeat::NotRepeatable::Unreadable)));
    }
    if tx.block {
        // Held all along: a cancel that landed before the savepoint exists, or on its undo,
        // would abort the block ([`held_start`]); one asked meanwhile answers `Cancelled`.
        let Some(_held) = held_start(env, true).await else {
            return Ok(Err(DbError::Cancelled));
        };
        let first = tx.take_first_text(env);
        let asked = format!("{first}SAVEPOINT {sp}; {check}");
        let (_, answer) = checked(link, env, client.simple_query(&asked)).await?;
        let undone = undone(link, env, &count_undo(env), |q| async move { client.batch_execute(&q).await }).await?;
        if answer.is_err() || undone.is_err() {
            probe(client, link, env, tx).await?;
        }
        return Ok(answer.and(if env.cancel.asked() { Err(DbError::Cancelled) } else { Ok(()) }));
    }
    let path = env.path_text();
    Ok(checked(link, env, client.simple_query(&format!("{path}{check}"))).await?.1)
}

/// [`check_repeat`] while a portal is open, in its transaction under a savepoint: the portal
/// goes on paging after it. `block`: that transaction is the user's block, whose cancels wait
/// all along, as [`check_repeat`] holds them.
async fn checked_repeat_in(
    txn: &Transaction<'_>,
    link: &mut Link,
    env: &Env<'_>,
    sql: &str,
    block: bool,
) -> Result<Result<(), DbError>, Closed> {
    let check = match check_text(sql) {
        Ok(check) => check,
        Err(why) => return Ok(Err(why)),
    };
    let Some(held) = held_start(env, block).await else {
        return Ok(Err(DbError::Cancelled));
    };
    let sp = env.savepoint;
    let asked = format!("SAVEPOINT {sp}; {check}");
    let (_, answer) = checked(link, env, txn.simple_query(&asked)).await?;
    let _ = undone(link, env, &count_undo(env), |q| async move { txn.batch_execute(&q).await }).await?;
    let cut = held.on() && env.cancel.asked();
    Ok(answer.and(if cut { Err(DbError::Cancelled) } else { Ok(()) }))
}

/// Asked with the allowlist's question before a count in a transaction: its isolation, so the
/// count says whether it saw the transaction's one snapshot. No round trip of its own.
const ISOLATION: &str = "SELECT pg_catalog.current_setting('transaction_isolation')";

/// The user's cancels held back ([`Held`]) when `on`, for a read that sets its savepoint inside
/// the user's block: a cancel landing before the savepoint exists would abort the block, the
/// user's earlier work with it. `None` when a cancel was asked before the hold: it may be on its
/// way (a cancel names no statement), so nothing is sent for it to land on.
async fn held_start<'a>(env: &Env<'a>, on: bool) -> Option<Held<'a>> {
    let held = Held::when(&env.token.hold, on).await;
    (!(held.on() && env.cancel.asked())).then_some(held)
}

/// The answer of a read's request that set its savepoint, the user's cancels let through again
/// for what follows (`held` from [`held_start`]): one asked while they were held was not sent,
/// and the read stops here (`Cancelled`), its savepoint to be undone.
fn held_set(held: &mut Held<'_>, env: &Env<'_>, answer: Result<(), DbError>) -> Result<(), DbError> {
    held.release();
    match answer {
        Ok(()) if held.on() && env.cancel.asked() => Err(DbError::Cancelled),
        answer => answer,
    }
}

/// Send `sql`, the session's undo (or release) of a savepoint of its own in the user's block,
/// with `send` (on the session or the portal's transaction) while the user's cancels are held:
/// again once when a cancel landed on it all the same (one sent before the hold, still on its way
/// past [`crate::route::CANCEL_SETTLE`]), which a block it left aborted takes then. Its last
/// answer.
async fn undone<F, Fut>(
    link: &mut Link,
    env: &Env<'_>,
    sql: &str,
    send: F,
) -> Result<Result<(), tokio_postgres::Error>, Closed>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<(), tokio_postgres::Error>>,
{
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut first = sql.to_string();
    #[cfg(test)]
    if let Some(pre) = env.undo_first {
        first = format!("{pre}; {sql}");
    }
    #[cfg(not(test))]
    let _ = env;
    #[cfg(test)]
    if env.undo_lost {
        return link.guard(None, send(sql.to_string())).await;
    }
    match link.guard(None, send(first)).await? {
        Err(e) if again(&e) => link.guard(None, send(sql.to_string())).await,
        answer => Ok(answer),
    }
}

/// Right before a read in the user's block releases its savepoint once it read everything (tests
/// run [`Env::before_release`] here; nothing otherwise).
async fn before_release(_env: &Env<'_>) {
    #[cfg(test)]
    if let Some(hook) = _env.before_release {
        hook().await;
    }
}

/// Whether an undo that failed with `e` is sent once more ([`undone`]): only when a cancel
/// stopped it (`query_canceled`); any other failure would fail again.
fn again(e: &tokio_postgres::Error) -> bool {
    is_cancel(e)
}

/// Back to before the driver's count savepoint ([`Env::savepoint`]) when a count failed, was
/// cancelled or was refused, or after the allowlist's question.
fn count_undo(env: &Env<'_>) -> String {
    let sp = env.savepoint;
    format!("ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp}")
}

/// The query that asks the server what only it can tell for the allowlist about `sql`
/// (`risk::repeat::check_query` of the objects it names) right before the app runs it again or
/// counts it. The statement's own text is refused here when it is off the allowlist or a name
/// cannot be sent.
fn check_text(sql: &str) -> Result<String, DbError> {
    use risk::repeat::{NotRepeatable, check_query, names};
    let names = names(sql).map_err(DbError::NotRepeatable)?;
    check_query(&names).ok_or(DbError::NotRepeatable(NotRepeatable::Unreadable))
}

/// What the server answered to [`check_text`]: a row (of its two columns) says why the
/// statement may not run. A one-column row is the answer to [`ISOLATION`] asked with it.
fn check_answer(msgs: &[SimpleQueryMessage]) -> Result<(), DbError> {
    use risk::repeat::NotRepeatable;
    match msgs.iter().find_map(|m| match m {
        SimpleQueryMessage::Row(r) if r.len() == 2 => {
            Some((r.get(0).unwrap_or_default(), r.get(1).unwrap_or_default()))
        }
        _ => None,
    }) {
        None => Ok(()),
        Some((kind, name)) => {
            Err(DbError::NotRepeatable(NotRepeatable::from_check(kind, name).unwrap_or(NotRepeatable::Unreadable)))
        }
    }
}

/// Whether the transaction has one snapshot, from the answer of [`ISOLATION`] asked with
/// [`check_text`].
fn snapshot_fixed(msgs: &[SimpleQueryMessage]) -> bool {
    msgs.iter().any(|m| {
        matches!(m, SimpleQueryMessage::Row(r) if r.len() == 1
            && matches!(r.get(0), Some("repeatable read" | "serializable")))
    })
}

/// Send the request of [`check_text`] (cancellable) and read its answer: `Err` when the
/// statement may not run, or asking failed (a cancel is `Cancelled`); with whether the
/// transaction has one snapshot, when [`ISOLATION`] was asked with it.
async fn checked(
    link: &mut Link,
    env: &Env<'_>,
    asked: impl std::future::Future<Output = Result<Vec<SimpleQueryMessage>, tokio_postgres::Error>>,
) -> Result<(bool, Result<(), DbError>), Closed> {
    Ok(match link.guard(Some(env.token), asked).await? {
        Ok(msgs) => (snapshot_fixed(&msgs), check_answer(&msgs)),
        Err(e) => (false, Err(count_error(&e))),
    })
}

/// [`checked`] for a count: a cancel of the user's that came between the question and the count
/// found nothing running to stop, so the count is not sent; a failure is a cancel only when the
/// user asked for one ([`asked_error`]).
async fn count_checked(
    link: &mut Link,
    env: &Env<'_>,
    asked: impl std::future::Future<Output = Result<Vec<SimpleQueryMessage>, tokio_postgres::Error>>,
) -> Result<(bool, Result<(), DbError>), Closed> {
    let answer = link.guard(Some(env.token), asked).await?;
    let cancelled = env.cancel.asked();
    Ok(match answer {
        Ok(msgs) => {
            let cut = if cancelled { Err(DbError::Cancelled) } else { Ok(()) };
            (snapshot_fixed(&msgs), check_answer(&msgs).and(cut))
        }
        Err(e) => (false, Err(asked_error(&e, cancelled))),
    })
}

/// Rows to ask the portal for: [`wanted`], less the row carried over. 0 (only within a cap)
/// means nothing is to be read, never a request for all rows.
fn ask(page_size: usize, carry: &Option<Row>, left: Option<u64>) -> i32 {
    i32::try_from(wanted(page_size, left) - usize::from(carry.is_some())).unwrap_or(i32::MAX)
}

/// Rows the next page needs: one more than a page, so a result that fits in one page is known
/// to be complete and its portal ends at once; but when the result may show no more than
/// `left` rows (`Some`) and they fit in a page, exactly those: no row past them is read.
fn wanted(page_size: usize, left: Option<u64>) -> usize {
    match left {
        Some(left) if left <= page_size as u64 => left as usize,
        _ => page_size + 1,
    }
}

/// Count a page of `shown` rows against the rows the result may still show; `true` once none
/// are left (the result ends there).
fn spend(left: &mut Option<u64>, shown: usize) -> bool {
    match left {
        Some(left) => {
            *left = left.saturating_sub(shown as u64);
            *left == 0
        }
        None => false,
    }
}

/// The next page from the carried-over row and the rows just fetched, and whether more follow.
/// The row beyond a full page is carried over to start the next one.
fn split_page<T>(carry: &mut Option<T>, fetched: Vec<T>, page_size: usize) -> (Vec<T>, bool) {
    let mut rows: Vec<T> = carry.take().into_iter().chain(fetched).collect();
    if rows.len() > page_size {
        *carry = rows.pop();
        rows.truncate(page_size);
        (rows, true)
    } else {
        (rows, false)
    }
}

mod apply;
mod export;
mod group;
mod import;
mod peek;
mod place;
mod style;

#[cfg(test)]
mod tests;
