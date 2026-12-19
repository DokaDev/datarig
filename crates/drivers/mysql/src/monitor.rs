//! The *monitor* connection (`SessionRole::Monitor`): what the server says about its sessions
//! and its load, for the Monitor tab. The statements are the driver's ([`crate::meta::monitor`],
//! next to the catalog's); the reading of their rows into the model is the core's
//! (`datarig_core::monitor::decode`). This runs them.
//!
//! Every statement is a read on its own in autocommit, on a session set up read-only, with a
//! metadata lock wait of a second, `SELECT`s under the tick's limit, no `sql_select_limit` and
//! times in the server's system time zone (`session::init_sql`). The statements read only `performance_schema`, `information_schema`
//! and the server's status and variables: no user's table is touched. A refusal for lack of a
//! privilege is an answer of the probe (what the account may read), never a failure of it.
//!
//! An action on another session ([`act_with`]) reads the target right before it (its session and
//! statement as the tick tells them, compared in the core) and sends `KILL QUERY` or `KILL`
//! only when it is still what the row showed, and only when the monitor's connection is
//! confirmed to reach the server directly: at open, and again in that very read, the server
//! lists the connection's marker on its own id, the handshake's ([`Marker`]); else nothing is
//! sent (a statement-routing proxy could send the read and the kill to different servers); on a managed server that refuses it, the
//! provider's procedure, after the target is read again. A few milliseconds lie between the
//! read and the statement: the server offers no statement that checks and kills in one. An
//! action is never sent twice: an answer lost on the way is reported as such.
//!
//! The server counts every statement a client sends in `Questions` as it starts it, so the
//! statements this connection sent are counted here one by one ([`Own::statements`]) and taken
//! out of the rates exactly. Its `SELECT`s (refused ones too) are counted the same way for
//! `Com_select` ([`Own::selects`]); a `CALL` runs statements of its own that cannot be counted
//! here ([`Own::uncounted`]).

use crate::engine::{monitor_reads, monitor_set_up};
use crate::link::{Link, Next};
use crate::meta::monitor as sql;
use crate::session::{my_error, own_verdict, quit};
use datarig_core::driver::{Cell, DbCommand, DbError, DbEvent};
use datarig_core::engine::{MonitorRules, ServerFacts, Why};
use datarig_core::monitor::action::{
    self, ActionKind, ActionOutcome, ActionTarget, FollowUp, NativeError, NotSent, Stale, Via,
};
use datarig_core::monitor::decode::{self, Answer, Rows};
use datarig_core::monitor::format::MYSQL_OLDEST;
use datarig_core::monitor::{
    FullText, MonitorFormat, MySqlMonitor, Own, Replication, SessionsWanted, Snapshot, StatementStamp, TextAsk, Want,
};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Row, Value};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// How long the probe may take.
const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// How long the read of a statement's whole text may run when no tick has set a limit yet.
const TEXT_LIMIT: Duration = Duration::from_secs(5);

/// How much longer than its statements' limit a tick may take before the connection is given up
/// on (past this, the server or the network does not answer).
const GRACE: Duration = Duration::from_secs(3);

/// How long an action (its reads and the statement that acts) may take before the connection
/// is given up on.
const ACTION_DEADLINE: Duration = Duration::from_secs(10);

/// The monitor connection's marker (`session::MARKER`), confirmed on its own id when it opened,
/// and the id its handshake gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Marker {
    pub(crate) token: String,
    pub(crate) handshake: u32,
}

/// The connection and what it sent.
struct Monitor {
    conn: Conn,
    /// Statements sent since the session opened (the set-up statements before are counted by
    /// the server too, but before any sample, so no rate spans them).
    sent: u64,
    /// `SELECT` statements sent since the session opened (`WITH` ones too).
    selects: u64,
    /// `CALL` and compound (`BEGIN NOT ATOMIC`) statements sent since the session opened: each
    /// runs statements of its own the server counts.
    calls: u64,
    /// The `max_execution_time` set on the session, once a tick set one.
    limit: Option<Duration>,
    /// A statement the server does not stop at the limit got no answer within it: its answer
    /// may still come, so the connection is given up on ([`Reads::bounded`]).
    stalled: Option<DbError>,
}

/// What the monitor reads with, from its probe's answers `my` and what the session found when
/// it opened: no action is offered (nor sent, [`act_with`]) without the connection's `marker`,
/// and the row lock waits are read only where the session's `facts` confirm the server the
/// probe read ([`datarig_core::monitor::format::confirms_server`]).
pub(crate) fn set_up(my: MySqlMonitor, marker: Option<&Marker>, facts: &ServerFacts) -> MySqlMonitor {
    let version_confirmed = datarig_core::monitor::format::confirms_server(facts, my.version);
    MySqlMonitor { unconfirmed: marker.is_none(), version_confirmed, ..my }
}

/// How the monitor reads the server its probe read: its engine's statements and decoders, for
/// what MySQL and MariaDB do apart. The rest is MySQL's, read as [`Reads::family`] gives it.
pub(crate) trait Reads: Sync {
    /// The server's reads of the tables it shares with MySQL, as MySQL's builders and decoders
    /// take them.
    fn family(&self) -> MySqlMonitor;

    /// The statement that bounds each later statement of the monitor session to `limit`.
    fn limit(&self, limit: Duration) -> String;

    /// Whether the server stops `sql` at the limit [`Reads::limit`] set; else the driver gives
    /// it the same limit, and gives the connection up past it.
    fn bounded(&self, sql: &str) -> bool;

    /// The statements of a tick: the counters (two, the clock first), then the session list and
    /// what the server is as `want` asks.
    fn tick(&self, want: &Want) -> Vec<String>;

    /// The lock reads of a tick.
    fn locks(&self) -> Vec<String>;

    /// A tick's rows and lock answers read into a snapshot.
    fn decode_tick(&self, want: &Want, rows: &[Rows], locks: Option<&[Answer]>, own: Own) -> Result<Snapshot, DbError>;

    /// The statements of a replication read, `None` where it is not built.
    fn replication(&self) -> Option<Vec<sql::replication::Statement>>;

    /// A replication read's answers.
    fn decode_replication(
        &self,
        answers: &[(decode::mysql::replication::Read, Answer)],
    ) -> Result<Replication, DbError>;
}

impl Reads for MySqlMonitor {
    fn family(&self) -> MySqlMonitor {
        self.clone()
    }

    fn limit(&self, limit: Duration) -> String {
        sql::limit(limit)
    }

    fn bounded(&self, sql: &str) -> bool {
        sql::bounded(sql)
    }

    fn tick(&self, want: &Want) -> Vec<String> {
        sql::tick(self, want)
    }

    fn locks(&self) -> Vec<String> {
        sql::locks(self)
    }

    fn decode_tick(&self, want: &Want, rows: &[Rows], locks: Option<&[Answer]>, own: Own) -> Result<Snapshot, DbError> {
        decode::mysql::tick(self, want, rows, locks, own).map_err(|e| e.into_db(MYSQL_OLDEST))
    }

    fn replication(&self) -> Option<Vec<sql::replication::Statement>> {
        Some(sql::replication::read(self))
    }

    fn decode_replication(
        &self,
        answers: &[(decode::mysql::replication::Read, Answer)],
    ) -> Result<Replication, DbError> {
        decode::mysql::replication::read(self, answers).map_err(|e| e.into_db(MYSQL_OLDEST))
    }
}

/// `read_only`: the profile's own (the monitor session is read-only whatever the profile says,
/// so this is the only place that tells an action may not be sent). `marker`: the connection's,
/// when it was confirmed at open; `None`: no action is sent, but a cancel where the engine stops
/// a statement by its own id ([`MonitorRules::cancels_by_query`]). `handshake`: the connection
/// id its handshake gave. `facts`: what the session
/// found its server to be when it opened ([`set_up`]).
pub(crate) async fn monitor_loop(
    conn: Conn,
    mut link: Link,
    events: UnboundedSender<DbEvent>,
    read_only: bool,
    marker: Option<Marker>,
    handshake: u32,
    facts: &ServerFacts,
) {
    let mut m = Monitor { conn, sent: 0, selects: 0, calls: 0, limit: None, stalled: None };
    let probed = match link.guard(None, tokio::time::timeout(PROBE_LIMIT, m.probe())).await {
        Ok(Ok(probed)) => probed,
        Ok(Err(_)) => {
            link.cut();
            let _ = events.send(DbEvent::Lost { error: DbError::NoAnswer(PROBE_LIMIT) });
            return;
        }
        // Closed by the app: the connection was cut.
        Err(_) => return,
    };
    let format = match probed.map(|format| monitor_set_up(format, marker.as_ref(), facts)) {
        Ok(format) => match monitor_reads(&format) {
            Some(reads) => {
                let _ = events.send(DbEvent::Monitor(Ok(format.clone())));
                Some((reads.family(), format))
            }
            // Never a MySQL-family probe's answer.
            None => {
                let _ = events.send(DbEvent::Monitor(Err(DbError::NotSupported)));
                None
            }
        },
        Err(error) => {
            let _ = events.send(DbEvent::Monitor(Err(error)));
            None
        }
    };
    loop {
        let cmd = match link.next().await {
            Next::Command(c) => c,
            Next::Closed => {
                quit(m.conn).await;
                return;
            }
            Next::Lost(error) => {
                let _ = events.send(DbEvent::Lost { error });
                return;
            }
        };
        let Some((reads, (my, format))) = format.as_ref().and_then(|f| Some((monitor_reads(&f.1)?, f))) else {
            // Without a format there is nothing to read with.
            if events.send(cmd.not_supported()).is_err() {
                return;
            }
            continue;
        };
        let (answer, lost) = match cmd {
            DbCommand::MonitorTick { request, want } => {
                let deadline = want.limit + GRACE;
                match link.guard(None, tokio::time::timeout(deadline, m.tick(reads, my, &want))).await {
                    Ok(Ok(result)) => {
                        let (result, lost) = m.settled(result);
                        (DbEvent::MonitorSnapshot { request, result }, lost)
                    }
                    Ok(Err(_)) => {
                        let error = DbError::NoAnswer(deadline);
                        (DbEvent::MonitorSnapshot { request, result: Err(error.clone()) }, Some(error))
                    }
                    Err(_) => return,
                }
            }
            DbCommand::MonitorQueryText { request, ask } => {
                let deadline = m.limit.unwrap_or(TEXT_LIMIT) + GRACE;
                match link.guard(None, tokio::time::timeout(deadline, m.query_text(reads, my, &ask))).await {
                    Ok(Ok(result)) => (DbEvent::MonitorQueryText { request, result }, None),
                    Ok(Err(_)) => {
                        let error = DbError::NoAnswer(deadline);
                        (DbEvent::MonitorQueryText { request, result: Err(error.clone()) }, Some(error))
                    }
                    Err(_) => return,
                }
            }
            DbCommand::MonitorReplication { request, limit } => {
                let deadline = limit + GRACE;
                match link.guard(None, tokio::time::timeout(deadline, m.replication(reads, limit))).await {
                    Ok(Ok(result)) => {
                        let (result, lost) = m.settled(result);
                        (DbEvent::MonitorReplication { request, result }, lost)
                    }
                    Ok(Err(_)) => {
                        let error = DbError::NoAnswer(deadline);
                        (DbEvent::MonitorReplication { request, result: Err(error.clone()) }, Some(error))
                    }
                    Err(_) => return,
                }
            }
            DbCommand::MonitorAction { request, kind, target } => {
                let act =
                    within(&mut m, ACTION_DEADLINE, my, format, read_only, marker.as_ref(), handshake, kind, &target);
                let Ok((outcome, lost)) = link.guard(None, act).await else {
                    return;
                };
                (DbEvent::MonitorActionDone { request, outcome }, lost)
            }
            DbCommand::MonitorFollowUp { request, target } => {
                let read = tokio::time::timeout(ACTION_DEADLINE, follow_up(&mut m, my, &target));
                match link.guard(None, read).await {
                    Ok(Ok(result)) => (DbEvent::MonitorFollowUp { request, result }, None),
                    Ok(Err(_)) => {
                        let error = DbError::NoAnswer(ACTION_DEADLINE);
                        (DbEvent::MonitorFollowUp { request, result: Err(error.clone()) }, Some(error))
                    }
                    Err(_) => return,
                }
            }
            // Anything else is another session's work.
            other => (other.not_supported(), None),
        };
        if let Some(error) = lost {
            link.cut();
            let _ = events.send(answer);
            let _ = events.send(DbEvent::Lost { error });
            return;
        }
        if events.send(answer).is_err() {
            return;
        }
        if m.conn.is_disconnected() {
            let _ = events.send(DbEvent::Lost { error: DbError::Closed });
            return;
        }
    }
}

impl Monitor {
    /// Count `sql` as sent, before it goes out (the server counts it even when it refuses it).
    fn count(&mut self, sql: &str) {
        self.sent += 1;
        let first = sql.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
        if first.eq_ignore_ascii_case("SELECT") || first.eq_ignore_ascii_case("WITH") {
            self.selects += 1;
        } else if first.eq_ignore_ascii_case("CALL") || first.eq_ignore_ascii_case("BEGIN") {
            // A procedure, or a compound statement: statements of its own run inside.
            self.calls += 1;
        }
    }

    /// The rows of `sql`, as text cells.
    async fn rows(&mut self, sql: &str) -> Result<Rows, mysql_async::Error> {
        self.count(sql);
        let rows: Vec<Row> = self.conn.query(sql).await?;
        Ok(rows.into_iter().map(|row| row.unwrap().into_iter().map(text).collect()).collect())
    }

    /// [`Monitor::named_rows`] of a statement of a tick or a replication read: one the server
    /// does not stop at `limit` ([`Reads::bounded`]) is given `limit` here, past which it is
    /// [`Monitor::stalled`].
    async fn read(
        &mut self,
        reads: &dyn Reads,
        limit: Duration,
        sql: &str,
        columns: Option<&[&str]>,
    ) -> Result<Rows, mysql_async::Error> {
        if reads.bounded(sql) {
            return self.named_rows(sql, columns).await;
        }
        match tokio::time::timeout(limit, self.named_rows(sql, columns)).await {
            Ok(rows) => rows,
            Err(_) => {
                self.stalled = Some(DbError::NoAnswer(limit));
                Err(mysql_async::Error::Other("no answer within the limit".into()))
            }
        }
    }

    /// A read's `result`, unless one of its statements stalled: then that, and the connection
    /// is given up on (the second value).
    fn settled<T>(&mut self, result: Result<T, DbError>) -> (Result<T, DbError>, Option<DbError>) {
        match self.stalled.take() {
            Some(error) => (Err(error.clone()), Some(error)),
            None => (result, None),
        }
    }

    /// What the server offers, the account may read and the provider is.
    /// What the server is (MySQL or MariaDB, by its version line), offers, the account may read
    /// and the provider is: the same reads on both, each answered or refused on its own.
    async fn probe(&mut self) -> Result<MonitorFormat, DbError> {
        let mut answers = Vec::new();
        for statement in sql::probe() {
            answers.push(match self.rows(&statement).await {
                Ok(rows) => Answer::Rows(rows),
                Err(e) => Answer::Error { code: server_code(&e), message: my_error(&e).raw().into_owned() },
            });
        }
        decode::family_probe(&answers)
    }

    async fn tick(&mut self, reads: &dyn Reads, my: &MySqlMonitor, want: &Want) -> Result<Snapshot, DbError> {
        if self.limit != Some(want.limit) {
            self.rows(&reads.limit(want.limit)).await.map_err(|e| my_error(&e))?;
            self.limit = Some(want.limit);
        }
        let mut rows = Vec::new();
        let mut own = Own::default();
        let mut locks = None;
        let sessions_at = want.sessions.map(|_| 2);
        for (i, statement) in reads.tick(want).iter().enumerate() {
            rows.push(self.read(reads, want.limit, statement, None).await.map_err(|e| my_error(&e))?);
            // The counters are the second statement: the server counted every statement sent
            // until then, that one with them.
            if i == 1 {
                own = Own { statements: self.sent, transactions: 0, selects: self.selects, uncounted: self.calls };
            }
            // The lock reads right after the session list (they are told apart by it).
            let last = i + 1 == 2 + usize::from(want.sessions.is_some());
            if want.locks && last {
                locks = Some(self.locks(reads, my, sessions_at.map(|at| &rows[at])).await?);
            }
        }
        reads.decode_tick(want, &rows, locks.as_deref(), own)
    }

    /// The lock reads of a tick, after its session list (`sessions`, `None`: not read): sent
    /// only when a session may wait for a lock; else each answers as no wait. A refusal for
    /// lack of a privilege is an answer (what the account may read), never a failure.
    async fn locks(
        &mut self,
        reads: &dyn Reads,
        my: &MySqlMonitor,
        sessions: Option<&Rows>,
    ) -> Result<Vec<Answer>, DbError> {
        let statements = reads.locks();
        let may = match sessions {
            Some(rows) => decode::mysql::may_wait(rows, my).map_err(|e| e.into_db(MYSQL_OLDEST))?,
            None => true,
        };
        if !may {
            return Ok(statements.iter().map(|_| Answer::Rows(Vec::new())).collect());
        }
        let mut answers = Vec::with_capacity(statements.len());
        for statement in &statements {
            answers.push(match self.rows(statement).await {
                Ok(rows) => Answer::Rows(rows),
                Err(e) if server_code(&e).is_some_and(decode::mysql::refused) => {
                    Answer::Error { code: server_code(&e), message: my_error(&e).raw().into_owned() }
                }
                Err(e) => return Err(my_error(&e)),
            });
        }
        Ok(answers)
    }

    /// What the server says about its replication: each statement answered or refused on its
    /// own (a refusal for lack of a privilege is said as such); any other failure fails the read.
    async fn replication(&mut self, reads: &dyn Reads, limit: Duration) -> Result<Replication, DbError> {
        let Some(statements) = reads.replication() else {
            return Err(DbError::NotSupported);
        };
        if self.limit != Some(limit) {
            self.rows(&reads.limit(limit)).await.map_err(|e| my_error(&e))?;
            self.limit = Some(limit);
        }
        let mut answers = Vec::new();
        for statement in statements {
            let answer = match self.read(reads, limit, &statement.sql, statement.columns).await {
                Ok(rows) => Answer::Rows(rows),
                Err(e @ mysql_async::Error::Server(_)) => {
                    Answer::Error { code: server_code(&e), message: my_error(&e).raw().into_owned() }
                }
                Err(e) => return Err(my_error(&e)),
            };
            answers.push((statement.read, answer));
        }
        reads.decode_replication(&answers)
    }

    /// The rows of `sql` as text cells; with `columns`, only those, by name, in that order (a
    /// column missing is the statement's own mistake: an error, never a NULL; an empty name is a
    /// column the server does not have, read as NULL).
    async fn named_rows(&mut self, sql: &str, columns: Option<&[&str]>) -> Result<Rows, mysql_async::Error> {
        let Some(columns) = columns else {
            return self.rows(sql).await;
        };
        self.count(sql);
        let result = self.conn.query_iter(sql).await?;
        let names: Vec<String> = result.columns_ref().iter().map(|c| c.name_str().into_owned()).collect();
        let mut at = Vec::with_capacity(columns.len());
        for name in columns {
            // A column the server does not have, read as NULL.
            if name.is_empty() {
                at.push(None);
                continue;
            }
            match names.iter().position(|n| n == name) {
                Some(i) => at.push(Some(i)),
                None => {
                    // Read the rest of the answer so the connection stays usable.
                    result.drop_result().await?;
                    return Err(mysql_async::Error::Other(format!("no column {name} in the answer").into()));
                }
            }
        }
        let rows: Vec<Row> = result.collect_and_drop().await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let values = row.unwrap();
                at.iter().map(|i| i.and_then(|i| text(values[i].clone()))).collect()
            })
            .collect())
    }

    /// The whole text of the statement `ask` names, in a statement of its own, then the
    /// statement event its session's thread runs (under the session's statement limit, set
    /// first when no tick has set one). Only a statement the list named by its event is read
    /// (`my` says what would name it otherwise).
    async fn query_text(&mut self, reads: &dyn Reads, my: &MySqlMonitor, ask: &TextAsk) -> Result<FullText, DbError> {
        let Some(StatementStamp::MySqlEvent { thread_id, .. }) = ask.stamp else {
            return Ok(FullText::Unknown(decode::mysql::text_need(my)));
        };
        if self.limit.is_none() {
            self.rows(&reads.limit(TEXT_LIMIT)).await.map_err(|e| my_error(&e))?;
            self.limit = Some(TEXT_LIMIT);
        }
        let rows = self.rows(&sql::query_text(ask.session.id)).await.map_err(|e| my_error(&e))?;
        // After the text: the event the list named, running then and now, ran while it was read.
        let event = match rows.is_empty() {
            true => Vec::new(),
            false => self.rows(&sql::statement_event(thread_id, ask.session.id)).await.map_err(|e| my_error(&e))?,
        };
        decode::mysql::query_text(ask, &rows, &event).map_err(|e| e.into_db(MYSQL_OLDEST))
    }
}

/// How a statement of an action failed.
#[derive(Clone, Debug, PartialEq)]
enum Fail {
    /// The server refused or failed it: its error code, read before it becomes a [`DbError`].
    Server { code: u16, error: DbError },
    /// No answer from the server (the connection failed): whether it ran is not known.
    Connection(DbError),
}

impl Fail {
    fn of(e: &mysql_async::Error) -> Fail {
        match e {
            mysql_async::Error::Server(s) => Fail::Server { code: s.code, error: my_error(e) },
            _ => Fail::Connection(my_error(e)),
        }
    }

    fn into_error(self) -> DbError {
        match self {
            Fail::Server { error, .. } | Fail::Connection(error) => error,
        }
    }
}

/// What runs an action's statements: the monitor's connection, or a test's stand-in.
trait Exec {
    async fn run(&mut self, sql: &str) -> Result<Rows, Fail>;
}

impl Exec for Monitor {
    async fn run(&mut self, sql: &str) -> Result<Rows, Fail> {
        self.rows(sql).await.map_err(|e| Fail::of(&e))
    }
}

/// `ER_NO_SUCH_THREAD`: no session of that id (it ended between the read and the statement).
const NO_SUCH_THREAD: u16 = 1094;

/// `ER_QUERY_INTERRUPTED`: the statement was stopped by a `KILL QUERY` (or `KILL`).
const QUERY_INTERRUPTED: &str = "1317";

/// [`act_with`] given at most `deadline`; past it, the connection is given up on (the error), and
/// the outcome is unknown once the statement that acts may have gone out.
#[allow(clippy::too_many_arguments)]
async fn within(
    x: &mut impl Exec,
    deadline: Duration,
    my: &MySqlMonitor,
    format: &MonitorFormat,
    read_only: bool,
    marker: Option<&Marker>,
    handshake: u32,
    kind: ActionKind,
    target: &ActionTarget,
) -> (ActionOutcome, Option<DbError>) {
    let mut sending = false;
    let acting =
        act_with(MonitorFormat::rules, x, my, format, read_only, marker, handshake, kind, target, &mut sending);
    match tokio::time::timeout(deadline, acting).await {
        Ok(outcome) => (outcome, None),
        Err(_) => {
            let error = DbError::NoAnswer(deadline);
            let outcome = if sending { ActionOutcome::OutcomeUnknown } else { ActionOutcome::Failed(error.clone()) };
            (outcome, Some(error))
        }
    }
}

/// Send `kind` on `target` of the server read as `format` (`my`) if a read right before finds
/// it unchanged and the connection confirmed (`marker`); on a `read_only` profile nothing is
/// sent at all, nor without the engine's monitor rules for `format` (`lookup` finds them, and
/// [`action::rules_for_with`] checks they read it, before anything else), nor without a marker
/// confirmed at open, but a cancel the engine sends by the statement's own id
/// ([`cancel_by_query`]). `sending` is set before the statement that acts goes out.
#[allow(clippy::too_many_arguments)]
async fn act_with(
    lookup: impl FnOnce(&MonitorFormat) -> Result<&'static dyn MonitorRules, Why>,
    x: &mut impl Exec,
    my: &MySqlMonitor,
    format: &MonitorFormat,
    read_only: bool,
    marker: Option<&Marker>,
    handshake: u32,
    kind: ActionKind,
    target: &ActionTarget,
    sending: &mut bool,
) -> ActionOutcome {
    if read_only {
        return ActionOutcome::NotSent(NotSent::ReadOnly);
    }
    let rules = match action::rules_for_with(lookup(format), format) {
        Ok(rules) => rules,
        Err(why) => return ActionOutcome::NotSent(NotSent::Engine(why)),
    };
    // No session has an id that is not a positive integer.
    let id = u64::try_from(target.key.id);
    let Some(marker) = marker else {
        return match (kind, id) {
            (ActionKind::Cancel, Ok(id)) if rules.cancels_by_query(format) => {
                cancel_by_query(x, my, format, handshake, target, id, sending).await
            }
            (ActionKind::Cancel, Err(_)) if rules.cancels_by_query(format) => {
                ActionOutcome::NotSent(NotSent::Stale(Stale::SessionGone))
            }
            _ => ActionOutcome::NotSent(NotSent::Unconfirmed),
        };
    };
    let Ok(id) = id else {
        return ActionOutcome::NotSent(NotSent::Stale(Stale::SessionGone));
    };
    if let Err(outcome) = recheck(x, my, marker, kind, target, id).await {
        return outcome;
    }
    let route = rules.routes().of(format.flavour());
    *sending = true;
    let failed = match x.run(&sql::kill(kind, id)).await {
        Ok(_) => return ActionOutcome::Acknowledged { via: Via::Standard },
        Err(fail) => fail,
    };
    let fallback = match (&failed, route.fallback) {
        (Fail::Server { code, .. }, Some(fallback)) if fallback.on.contains(code) => fallback,
        _ => return refused(format, target, Via::Standard, failed),
    };
    // The standard statement was refused: nothing reached the target. The provider's procedure
    // goes only to the same target, read again.
    *sending = false;
    if let Err(outcome) = recheck(x, my, marker, kind, target, id).await {
        return outcome;
    }
    let procedure = fallback.procedure(kind);
    *sending = true;
    match x.run(&sql::call(procedure, id)).await {
        Ok(_) => ActionOutcome::Acknowledged { via: Via::Procedure(procedure) },
        Err(fail) => refused(format, target, Via::Procedure(procedure), fail),
    }
}

/// Read the target again: `Err` with the outcome when nothing may be sent (or the read
/// failed, so nothing was). The read also says where the server lists the connection's
/// `marker`: not on its own id, the handshake's, and nothing is sent.
async fn recheck(
    x: &mut impl Exec,
    my: &MySqlMonitor,
    marker: &Marker,
    kind: ActionKind,
    target: &ActionTarget,
    id: u64,
) -> Result<(), ActionOutcome> {
    let mut rows =
        x.run(&sql::guard(my, id, &marker.token)).await.map_err(|f| ActionOutcome::Failed(f.into_error()))?;
    // The last cells of every row: the reading session's id and its marker's.
    let mut confirmed = !rows.is_empty();
    for row in &mut rows {
        let Some(at) = row.len().checked_sub(sql::GUARD_MARKER.len()) else {
            confirmed = false;
            continue;
        };
        let ids: Vec<Option<u64>> =
            row.split_off(at).iter().map(|c| c.as_deref().and_then(|v| v.parse().ok())).collect();
        confirmed &= matches!(ids[..], [Some(own), marked] if own_verdict(marker.handshake, own, marked));
    }
    if !confirmed {
        return Err(ActionOutcome::NotSent(NotSent::Unconfirmed));
    }
    let (list, _) = decode::mysql::sessions(&[rows], my, SessionsWanted { idle: true })
        .map_err(|e| ActionOutcome::Failed(e.into_db(MYSQL_OLDEST)))?;
    let now = list.rows.iter().find(|r| r.key.id == target.key.id);
    match action::recheck(kind, target, now) {
        Some(why) => Err(ActionOutcome::NotSent(why)),
        None => Ok(()),
    }
}

/// `ER_NO_SUCH_QUERY`: no statement of that query id runs (it ended between the check and the
/// statement).
const NO_SUCH_QUERY: u16 = 1957;

/// A cancel on a server read as `format` without the connection's marker (MariaDB with its
/// performance schema off). The target is read again with its running query id, the MD5 of its
/// text and the reading session's own id; when the target still runs the statement the row
/// showed and the server gives the reading session the id of the connection's handshake
/// (`handshake`: nothing in between numbered it), one compound statement checks it all again on
/// the server that runs it and only then sends `KILL QUERY ID` ([`sql::kill_query_id_if`]): a
/// query id is that server's own counter, so the check and the kill never go to two servers. It
/// never ends a session. `sending` is set before it goes out.
async fn cancel_by_query(
    x: &mut impl Exec,
    my: &MySqlMonitor,
    format: &MonitorFormat,
    handshake: u32,
    target: &ActionTarget,
    id: u64,
    sending: &mut bool,
) -> ActionOutcome {
    let mut rows = match x.run(&sql::guard_query_id(my, id)).await {
        Ok(rows) => rows,
        Err(fail) => return ActionOutcome::Failed(fail.into_error()),
    };
    // The last cells of every row: the reading session's id and the row's query id.
    let mut own = None;
    let mut confirmed = !rows.is_empty();
    let mut query_id = None;
    for row in &mut rows {
        let Some(at) = row.len().checked_sub(sql::GUARD_QUERY_ID.len()) else {
            confirmed = false;
            continue;
        };
        let tail: Vec<Option<u64>> =
            row.split_off(at).iter().map(|c| c.as_deref().and_then(|v| v.parse().ok())).collect();
        confirmed &= matches!(tail[0], Some(o) if own_verdict_by_id(handshake, o) && own.is_none_or(|p| p == o));
        own = tail[0];
        if row.get(1).and_then(|c| c.as_deref()) == Some(id.to_string().as_str()) {
            query_id = tail[1];
        }
    }
    let Some(own) = own.filter(|_| confirmed) else {
        return ActionOutcome::NotSent(NotSent::Unconfirmed);
    };
    // The MD5 of the target's whole text, as the read gave it (the session columns' last).
    let md5 = rows
        .iter()
        .find(|r| r.get(1).and_then(|c| c.as_deref()) == Some(id.to_string().as_str()))
        .and_then(|r| r.last().cloned().flatten());
    let list = match decode::mysql::sessions(&[rows], my, SessionsWanted { idle: true }) {
        Ok((list, _)) => list,
        Err(e) => return ActionOutcome::Failed(e.into_db(MYSQL_OLDEST)),
    };
    let now = list.rows.iter().find(|r| r.key.id == target.key.id);
    if let Some(why) = action::recheck_by_query(target, now) {
        return ActionOutcome::NotSent(why);
    }
    let changed = ActionOutcome::NotSent(NotSent::Stale(Stale::StatementChanged));
    let Some(kill) = query_id.zip(md5).and_then(|(q, md5)| sql::kill_query_id_if(own, id, q, &md5)) else {
        return changed;
    };
    *sending = true;
    match x.run(&kill).await {
        Ok(rows) => match rows.first().and_then(|r| r.first()).and_then(|c| c.as_deref()) {
            Some("1") => ActionOutcome::Acknowledged { via: Via::Standard },
            // The server no longer runs it (or is not the one read): nothing was stopped.
            Some("0") => changed,
            _ => ActionOutcome::OutcomeUnknown,
        },
        // The statement ended between the check and the kill: nothing was stopped.
        Err(Fail::Server { code: NO_SUCH_QUERY, .. }) => changed,
        Err(fail) => refused(format, target, Via::Standard, fail),
    }
}

/// Whether the reading session's id `own`, as the server gives it, is the connection's: its
/// lower 32 bits are the handshake's (`handshake`), so no proxy in between numbered it.
fn own_verdict_by_id(handshake: u32, own: u64) -> bool {
    (own & u64::from(u32::MAX)) as u32 == handshake
}

/// What a failed statement that acts (sent `via`) means.
fn refused(format: &MonitorFormat, target: &ActionTarget, via: Via, fail: Fail) -> ActionOutcome {
    match fail {
        Fail::Server { code: NO_SUCH_THREAD, .. } => ActionOutcome::NotSent(NotSent::Stale(Stale::SessionGone)),
        Fail::Server { code, error } => match action::denied(format, target, via, NativeError::MySql { errno: code }) {
            Some(why) => ActionOutcome::NotSent(NotSent::Refused(why)),
            None => ActionOutcome::Failed(error),
        },
        // It may have reached the server.
        Fail::Connection(_) => ActionOutcome::OutcomeUnknown,
    }
}

/// The session `target` names as a read now shows it, with the tick's columns, and whether its
/// statement event ended interrupted (when the target names one).
async fn follow_up(x: &mut impl Exec, my: &MySqlMonitor, target: &ActionTarget) -> Result<FollowUp, DbError> {
    let Ok(id) = u64::try_from(target.key.id) else {
        return Ok(FollowUp { row: None, interrupted: None });
    };
    let rows = x.run(&sql::session(my, id)).await.map_err(Fail::into_error)?;
    let (list, _) =
        decode::mysql::sessions(&[rows], my, SessionsWanted { idle: true }).map_err(|e| e.into_db(MYSQL_OLDEST))?;
    let row = list.rows.into_iter().find(|r| r.key.id == target.key.id);
    let interrupted = match target.stamp {
        Some(StatementStamp::MySqlEvent { thread_id, event_id }) => {
            match x.run(&sql::statement_errno(thread_id, event_id)).await {
                Ok(rows) => match rows.as_slice() {
                    [row] => row.first().and_then(|c| c.as_deref()).map(|errno| errno == QUERY_INTERRUPTED),
                    _ => None,
                },
                // Not readable (a privilege, the consumer off): not known.
                Err(_) => None,
            }
        }
        _ => None,
    };
    Ok(FollowUp { row, interrupted })
}

/// A value of the text protocol as the text the server sent.
fn text(value: Value) -> Cell {
    match value {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        other => Some(other.as_sql(false)),
    }
}

/// The server's error code of a failed statement, `None` for a failure of another kind.
fn server_code(e: &mysql_async::Error) -> Option<u32> {
    match e {
        mysql_async::Error::Server(s) => Some(u32::from(s.code)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
