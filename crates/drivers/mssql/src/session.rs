//! One session: the task that owns its connection, and the loop that answers its commands in
//! order. The app's side holds only the command channel and the canceller
//! ([`MssqlCanceller`]).
//!
//! **Transactions** are the server's: the transaction changes it reports (ENVCHANGE tokens) on
//! every response, read after each statement, and after a statement that failed or was
//! cancelled its `@@TRANCOUNT` (a rollback a failure caused is reported only with the next
//! response), never a guess from the text. Nesting is the
//! server's (`@@TRANCOUNT`: only the outermost `COMMIT` ends a transaction, a `ROLLBACK` ends
//! all of it). A transaction the server rolled back as a statement failed (`XACT_ABORT`, a
//! deadlock, a batch-aborting error) is said so ([`DbEvent::TxClosedBy`]). A transaction the
//! server dooms inside a batch is rolled back by the server when the batch ends, so none is left
//! between two runs.
//!
//! **Cancel.** A cancel belongs to its run ([`CancelMark`]): asked while the run waits, it stops
//! it before it starts; asked while it runs, the session stops reading, sends TDS's attention
//! signal on its own connection and reads to the server's acknowledgement, then asks the server
//! whether a transaction is still open (what the cancelled response said of it was not read).
//! A session the app dropped stops its statement the same way. A cancel the server does not
//! acknowledge loses the session.
//!
//! **Errors.** A statement that waited for a lock past `LOCK_TIMEOUT` (1222) is a lock wait
//! timeout, unless it may not have waited at all (the session's wait 0 or none, or
//! [`may_skip_lock_wait`]): then the server's message is said as it is. An error of severity 20
//! or more, or one of the connection, ends the session: the server closes it.

use crate::connect::{Conn, db_error, not_waited};
use crate::engine::capabilities;
use crate::{apply, meta, own, query};
use datarig_core::driver::{CancelMark, Canceller, DbCommand, DbError, DbEvent, ServerEnd, Session, SessionRole};
use datarig_core::sql::risk::{Class, Classifier};
use std::future::Future;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// How long the server may take to acknowledge a cancel.
const CANCEL_ACK_WAIT: Duration = Duration::from_secs(30);

/// Stops the run a session is at. The app's side holds the only strong reference: the session's
/// task holds a weak one, so it sees when the app dropped the session (dropping it wakes the
/// task).
pub(crate) struct MssqlCanceller {
    mark: Arc<CancelMark>,
    wake: Arc<Notify>,
}

impl MssqlCanceller {
    pub(crate) fn new() -> Self {
        Self { mark: Arc::default(), wake: Arc::default() }
    }
}

impl Canceller for MssqlCanceller {
    fn cancel(&self, run: u64) {
        if self.mark.ask(run) {
            self.wake.notify_one();
        }
    }
}

impl Drop for MssqlCanceller {
    fn drop(&mut self) {
        self.wake.notify_one();
    }
}

/// The session the app holds: its command channel and its canceller, with the capabilities.
pub(crate) fn session(role: SessionRole, tx: UnboundedSender<DbCommand>, canceller: Arc<MssqlCanceller>) -> Session {
    Session::new(capabilities(), role, tx, canceller)
}

/// What a session's loop works with: its connection, and the rest ([`Io`]), apart so that a
/// result stream borrowing the connection leaves the rest usable.
pub(crate) struct Served {
    pub(crate) conn: Conn,
    pub(crate) io: Io,
    /// The database the profile names (empty: the login's default one).
    pub(crate) database: String,
    /// A read-only profile's session (its login proved to write nothing): it runs only what the
    /// statement classifier judges a read, and applies no edit.
    pub(crate) read_only: bool,
}

/// A session's events, commands and cancel, and what it last said of the transaction.
pub(crate) struct Io {
    events: UnboundedSender<DbEvent>,
    rx: UnboundedReceiver<DbCommand>,
    mark: Arc<CancelMark>,
    wake: Arc<Notify>,
    alive: Weak<MssqlCanceller>,
    /// Rows per page.
    pub(crate) page: usize,
    /// A transaction is open, as last said.
    open: bool,
    /// What the session's `TEXTSIZE` lets the server send ([`Served::textsize_before`]).
    pub(crate) textsize: TextSize,
    /// Whether the session's `IMPLICIT_TRANSACTIONS` is on (a statement then opens a
    /// transaction by itself), as the statements it ran say; `None`: not known
    /// ([`Served::implicit_before`]).
    pub(crate) implicit: Option<bool>,
}

/// What the session's `TEXTSIZE` lets the server send of a `varchar(max)`, `nvarchar(max)`,
/// `varbinary(max)`, `text`, `ntext` or `image` value, as the statements the session ran say:
/// never read from the server, so no statement of the app's own comes between the user's
/// (one would change `@@ROWCOUNT`) ([`Served::textsize_before`], [`Served::textsize_after`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextSize {
    /// Every value whole: no limit (`-1`, or the largest, 2147483647).
    Whole,
    /// A limit: a longer value comes cut.
    Limited,
    /// Not known: a statement ran that may have changed it otherwise than `SET TEXTSIZE n` alone
    /// (a batch that names it, dynamic SQL, a procedure's call, one that failed), until `SET
    /// TEXTSIZE n` alone runs.
    Unknown,
}

/// What a future the session waits for came to, unless the run was stopped meanwhile.
pub(crate) enum Watched<T> {
    Done(T),
    /// The run was cancelled, or the app dropped the session.
    Stopped,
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

impl Io {
    pub(crate) fn send(&self, event: DbEvent) {
        // A closed channel: the app dropped the session, and waits for nothing.
        let _ = self.events.send(event);
    }

    /// Whether the run must stop: it was cancelled, or the app dropped the session.
    pub(crate) fn stopping(&self) -> bool {
        self.alive.strong_count() == 0 || self.mark.asked()
    }

    /// The next command, `None` once the app dropped the session.
    pub(crate) async fn recv(&mut self) -> Option<DbCommand> {
        let cmd = self.rx.recv().await?;
        (self.alive.strong_count() > 0).then_some(cmd)
    }

    /// Starts run `cmd` ([`DbCommand::cancelled_before_start`]): `true` when it was cancelled
    /// before it started, its one answer sent (it must not run).
    pub(crate) fn cancelled_before_start(&self, cmd: &DbCommand) -> bool {
        cmd.cancelled_before_start(&self.mark, &self.events)
    }

    /// The next command, unless the run is stopped first (a cancel while a result is held:
    /// nothing else is sent to say so). `None` once the app dropped the session.
    pub(crate) async fn recv_or_stop(&mut self) -> Option<Watched<DbCommand>> {
        loop {
            if self.stopping() {
                return Some(Watched::Stopped);
            }
            tokio::select! {
                biased;
                () = self.wake.notified() => {}
                cmd = self.rx.recv() => {
                    let cmd = cmd?;
                    return (self.alive.strong_count() > 0).then_some(Watched::Done(cmd));
                }
            }
        }
    }

    /// Waits for `fut` unless the run is stopped first ([`Watched::Stopped`]: `fut` is dropped).
    pub(crate) async fn watched<F: Future>(&self, fut: F) -> Watched<F::Output> {
        if self.stopping() {
            return Watched::Stopped;
        }
        let mut fut = std::pin::pin!(fut);
        loop {
            tokio::select! {
                biased;
                out = &mut fut => return Watched::Done(out),
                () = self.wake.notified() => {
                    if self.stopping() {
                        return Watched::Stopped;
                    }
                }
            }
        }
    }
}

impl Served {
    pub(crate) fn new(
        conn: Conn,
        events: UnboundedSender<DbEvent>,
        rx: UnboundedReceiver<DbCommand>,
        page: usize,
        canceller: &Arc<MssqlCanceller>,
        database: String,
    ) -> Self {
        let io = Io {
            events,
            rx,
            mark: canceller.mark.clone(),
            wake: canceller.wake.clone(),
            alive: Arc::downgrade(canceller),
            page: page.max(1),
            open: false,
            // The session was opened with `SESSION_OPTIONS`, which lift the limit.
            textsize: TextSize::Whole,
            // The session was opened with `SESSION_OPTIONS`, which set it off.
            implicit: Some(false),
        };
        Self { conn, io, database, read_only: false }
    }

    /// Before statement `sql` of the user's is sent: the session's `TEXTSIZE` is not known from
    /// then on (for the statement's own results too) when `sql` may change it
    /// ([`may_set_textsize`]). Only a statement that names it changes it: a `SET TEXTSIZE` a
    /// procedure runs ends with the procedure (its own results are what it returns, as `LEFT(…)`
    /// would be).
    pub(crate) fn textsize_before(&mut self, sql: &str) {
        if may_set_textsize(sql) {
            self.io.textsize = TextSize::Unknown;
        }
    }

    /// Before statement `sql` of the user's is sent: whether the session's `IMPLICIT_TRANSACTIONS`
    /// is on is not known from then on when `sql` names it, or `ANSI_DEFAULTS` (which sets it),
    /// anywhere (a comment, dynamic SQL).
    pub(crate) fn implicit_before(&mut self, sql: &str) {
        let named = |w: &[u8]| sql.as_bytes().windows(w.len()).any(|x| x.eq_ignore_ascii_case(w));
        if named(b"IMPLICIT_TRANSACTIONS") || named(b"ANSI_DEFAULTS") {
            self.io.implicit = None;
        }
    }

    /// Statement `sql` of the user's ran to its end without an error: when it is `SET
    /// IMPLICIT_TRANSACTIONS ON` or `OFF` alone, that is what the session has.
    pub(crate) fn implicit_after(&mut self, sql: &str) {
        let words: Vec<String> =
            sql.trim().trim_end_matches(';').split_whitespace().map(|w| w.to_ascii_uppercase()).collect();
        if let [set, name, value] = words.as_slice()
            && set == "SET"
            && name == "IMPLICIT_TRANSACTIONS"
            && (value == "ON" || value == "OFF")
        {
            self.io.implicit = Some(value == "ON");
        }
    }

    /// Statement `sql` of the user's ran to its end without an error: when it is `SET TEXTSIZE
    /// n` alone, the session's `TEXTSIZE` is what it set ([`textsize_set`]).
    pub(crate) fn textsize_after(&mut self, sql: &str) {
        if let Some(t) = textsize_set(sql) {
            self.io.textsize = t;
        }
    }

    /// Reports the transaction opening or closing after a statement of run `id` that went well.
    pub(crate) fn tx_after(&mut self, id: u64) {
        let _ = self.conn.take_transaction_events();
        let open = self.conn.in_transaction();
        self.tx_now(id, open, false);
    }

    /// The transaction is `open` now; `rolled_back`: the server ended it as a statement failed.
    fn tx_now(&mut self, id: u64, open: bool, rolled_back: bool) {
        if open == self.io.open {
            return;
        }
        if !open && rolled_back {
            self.io.send(DbEvent::TxClosedBy { id, how: ServerEnd::RolledBack });
        }
        self.io.open = open;
        self.io.send(DbEvent::Block(open));
        self.io.send(DbEvent::TxOpen(open));
    }

    /// Stops what the connection runs (its result stream is dropped already): the attention
    /// signal, read to its acknowledgement, then whether a transaction is still open. `None`
    /// when the session is lost, after run `id` was answered with `answer`.
    pub(crate) async fn stop(&mut self, id: u64, answer: &DbError) -> Option<()> {
        match self.halt(id).await {
            Ok(()) => Some(()),
            Err(reason) => self.lost(id, answer.clone(), reason),
        }
    }

    /// [`Served::stop`] without an answer: why the session is lost, when it is (nothing sent).
    pub(crate) async fn halt(&mut self, id: u64) -> Result<(), DbError> {
        self.attend().await?;
        self.settle(id).await
    }

    /// The attention signal, read to its acknowledgement, and nothing asked after it: a session
    /// still planning (`SHOWPLAN_XML`) would answer a question with a plan, so its option goes off
    /// first and [`Served::settle`] comes after. Why the session is lost, when it is.
    pub(crate) async fn attend(&mut self) -> Result<(), DbError> {
        let acknowledged = tokio::time::timeout(CANCEL_ACK_WAIT, self.conn.cancel_query()).await;
        let _ = self.conn.take_transaction_events();
        match acknowledged {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(db_error(&e)),
            Err(_) => Err(DbError::NoAnswer(CANCEL_ACK_WAIT)),
        }
    }

    /// Whether a transaction is still open, as the server says (`@@TRANCOUNT`), said for run `id`
    /// when it changed. Why the session is lost, when it is.
    pub(crate) async fn settle(&mut self, id: u64) -> Result<(), DbError> {
        let n = query::trancount(&mut self.conn).await?;
        self.tx_now(id, n > 0, false);
        Ok(())
    }

    /// Whether a transaction is open, as last said.
    pub(crate) fn tx_open(&self) -> bool {
        self.io.open
    }

    /// Run `id` failed with `e` in statement `sql`. The server's error comes once its response
    /// was read to its end; any other (a value that could not be read) leaves the response
    /// where it stopped, so it is stopped first. Then the server is asked whether a transaction
    /// is still open: it says that it rolled one back on a batch-aborting error only with its
    /// next response. A lock stop is a lock wait only when the session's lock wait, asked in
    /// the same round trip, is a limit of more than 0 ms (not 0, not -1 for none, which a
    /// statement can only have stopped at with a wait of its own) and `sql` cannot have skipped
    /// it ([`may_skip_lock_wait`]). When the error ends the session (the server closed it, or
    /// the connection broke), the session is lost after the run's answer: `None`.
    pub(crate) async fn failed(&mut self, id: u64, e: &tiberius::error::Error, sql: &str) -> Option<()> {
        let mut error = db_error(e);
        if ends_session(e) {
            return self.lost(id, error.clone(), error);
        }
        if !matches!(e, tiberius::error::Error::Server(_)) {
            self.stop(id, &error).await?;
        }
        let open = match error {
            DbError::LockTimeout(_) => match query::trancount_and_wait(&mut self.conn).await {
                Ok((open, wait)) => {
                    if wait <= 0 || may_skip_lock_wait(sql) {
                        error = not_waited(error);
                    }
                    Ok(open)
                }
                Err(lost) => Err(lost),
            },
            _ => query::trancount(&mut self.conn).await,
        };
        let _ = self.conn.take_transaction_events();
        match open {
            Ok(n) => {
                self.io.send(DbEvent::Failed { id, error, cancelled: false });
                self.tx_now(id, n > 0, true);
                Some(())
            }
            Err(lost) => self.lost(id, error, lost),
        }
    }

    /// The run's answer (`answer`; a cancel when it is [`DbError::Cancelled`]), then the session
    /// is lost for `reason`.
    fn lost(&mut self, id: u64, answer: DbError, reason: DbError) -> Option<()> {
        let cancelled = matches!(answer, DbError::Cancelled);
        self.io.send(DbEvent::Failed { id, error: answer, cancelled });
        self.io.send(DbEvent::Lost { error: reason });
        None
    }
}

/// Whether statement `sql` may change the session's `TEXTSIZE`: it holds the word anywhere, in
/// any case (a comment, a string run as dynamic SQL), and is not a plain read as the classifier
/// judges it (a read sets nothing: `SELECT @@TEXTSIZE` does not).
pub(crate) fn may_set_textsize(sql: &str) -> bool {
    sql.as_bytes().windows(8).any(|w| w.eq_ignore_ascii_case(b"TEXTSIZE")) && !query::plain_read(sql)
}

/// Whether statement `sql`, stopped by a lock, may have run without the session's lock wait: it
/// names `NOWAIT` or `LOCK_TIMEOUT` anywhere, in any case (a hint, a wait of its own, a
/// comment), or may run code the text does not show (`EXEC`, a procedure's call, a function
/// not built in), whose waits and hints are its own.
pub(crate) fn may_skip_lock_wait(sql: &str) -> bool {
    let names = |word: &str| sql.as_bytes().windows(word.len()).any(|w| w.eq_ignore_ascii_case(word.as_bytes()));
    if ["NOWAIT", "LOCK_TIMEOUT", "EXEC"].into_iter().any(names) {
        return true;
    }
    let r = Classifier::classify_once(crate::engine::spec().language, sql);
    matches!(r.class, Class::Procedural | Class::Unknown) || r.unchecked_call.is_some()
}

/// What `sql` sets when it is `SET TEXTSIZE n` alone (blanks, and a `;` after it at most): no
/// limit for -1 and 2147483647, a limit for any other number (0 and any other negative one give
/// the server's default, 4096 bytes). `None` for any other statement, one with a comment too.
pub(crate) fn textsize_set(sql: &str) -> Option<TextSize> {
    use datarig_core::sql::lexer::{Tok, lex_in};
    let words: Vec<&str> = lex_in(sql, crate::engine::spec().language.dialect())
        .into_iter()
        .filter(|t| t.kind != Tok::Whitespace)
        .map(|t| t.text(sql))
        .collect();
    let words = match words.split_last() {
        Some((&";", rest)) => rest,
        _ => &words[..],
    };
    let n: i64 = match words {
        [set, word, n] if set.eq_ignore_ascii_case("SET") && word.eq_ignore_ascii_case("TEXTSIZE") => n.parse().ok()?,
        [set, word, "-", n] if set.eq_ignore_ascii_case("SET") && word.eq_ignore_ascii_case("TEXTSIZE") => {
            n.parse::<i64>().ok().map(|n| -n)?
        }
        _ => return None,
    };
    Some(if n == -1 || n == i64::from(i32::MAX) { TextSize::Whole } else { TextSize::Limited })
}

/// Server errors of this severity or more close the connection.
const FATAL_SEVERITY: u8 = 20;

/// Whether the server closes the connection on an error of severity `class`.
pub(crate) fn fatal(class: u8) -> bool {
    class >= FATAL_SEVERITY
}

/// Whether `e` ends the session: an error the server closes the connection on, or one of the
/// connection itself.
pub(crate) fn ends_session(e: &tiberius::error::Error) -> bool {
    use tiberius::error::Error;
    match e {
        Error::Server(t) => fatal(t.class()),
        Error::Io { .. } | Error::Protocol(_) | Error::Tls(_) | Error::TlsHandshake(_) => true,
        _ => false,
    }
}

/// Serves the commands of a session opened on `conn`, until the app drops it. A metadata
/// session first says what the explorer and completion start with ([`meta::opened`]).
pub(crate) async fn serve(mut s: Served, role: SessionRole) {
    let mut home = String::new();
    if role == SessionRole::Meta {
        let io = &s.io;
        match meta::opened(&mut s.conn, &s.database, |e| io.send(e)).await {
            Ok(h) => home = h,
            Err(error) => {
                io.send(DbEvent::Schemas(Err(error.clone())));
                io.send(DbEvent::Catalog(Err(error.clone())));
                io.send(DbEvent::Keys(Err(error)));
            }
        }
    }
    let mut next = Next::Wait;
    loop {
        let cmd = match std::mem::replace(&mut next, Next::Wait) {
            Next::Serve(cmd) => cmd,
            Next::End => break,
            Next::Wait => match s.io.recv().await {
                Some(cmd) => cmd,
                None => break,
            },
        };
        if cmd.cancelled_before_start(&s.io.mark, &s.io.events) {
            continue;
        }
        next = answer(&mut s, role, &home, cmd).await;
    }
    // The app closed the session.
    let _ = s.conn.close().await;
}

/// Answers one command (a metadata session's in database `home`). A command this session does
/// not serve gets the protocol's "not supported" answer.
async fn answer(s: &mut Served, role: SessionRole, home: &str, cmd: DbCommand) -> Next {
    let (_, cmd) = cmd.unwrap_judged();
    match (role, cmd) {
        (SessionRole::Query, DbCommand::Execute { id, statements, paging, tx, max_rows }) => {
            if matches!(tx, datarig_core::driver::TxRule::Manual { .. }) {
                // Manual commit is not offered on SQL Server: nothing runs.
                s.io.send(DbEvent::Failed { id, error: DbError::NotSupported, cancelled: false });
                return Next::Wait;
            }
            query::execute(s, id, &statements, paging, max_rows).await
        }
        (SessionRole::Query, DbCommand::Resume { id, sql, skip, paging, max_rows }) => {
            query::resume(s, id, &sql, skip, paging, max_rows).await
        }
        // No result is held: an empty last page, and nothing to close.
        (SessionRole::Query, DbCommand::FetchMore { id }) => {
            s.io.send(DbEvent::Page { id, columns: None, rows: Vec::new(), more: false, elapsed: Duration::ZERO });
            Next::Wait
        }
        (SessionRole::Query, DbCommand::ClosePortal { .. }) => Next::Wait,
        (SessionRole::Query, DbCommand::Count { id, sql, limit }) => own::count(s, id, &sql, limit).await,
        (SessionRole::Query, DbCommand::GroupCount { id, sql, limit }) => own::group_count(s, id, &sql, limit).await,
        (SessionRole::Query, DbCommand::Peek { id, sql, max_rows }) => own::peek(s, id, &sql, max_rows).await,
        (SessionRole::Query, DbCommand::Estimate { id, sql }) => own::estimate(s, id, &sql).await,
        (SessionRole::Query, DbCommand::ApplyEdits { id, .. }) if s.read_only => {
            let why = datarig_core::driver::ApplyError::Db(DbError::ReadWriteRefused);
            let result = Err(datarig_core::driver::ApplyFailure { step: None, why });
            s.io.send(DbEvent::Applied { id, result });
            Next::Wait
        }
        (SessionRole::Query, DbCommand::ApplyEdits { id, steps, tx }) => apply::apply(s, id, &steps, tx).await,
        (SessionRole::Query, DbCommand::CheckRepeat { id, sql }) => {
            let result = datarig_core::sql::risk::mssql::repeatable(&sql).map_err(DbError::NotRepeatable);
            s.io.send(DbEvent::RepeatChecked { id, result });
            Next::Wait
        }
        (SessionRole::Query, DbCommand::Export { id, sql, guard, sink, batch }) => {
            own::export(s, id, &sql, guard, sink, batch).await
        }
        (SessionRole::Meta, cmd) if meta::serves(&cmd) => {
            let event = meta::answer(&mut s.conn, home, cmd).await;
            s.io.send(event);
            Next::Wait
        }
        (_, cmd) => {
            s.io.send(cmd.not_supported());
            Next::Wait
        }
    }
}

#[cfg(test)]
mod tests;
