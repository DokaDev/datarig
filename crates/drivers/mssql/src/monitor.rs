//! The *monitor* connection (`SessionRole::Monitor`): what the server says about its sessions
//! and its load, for the Monitor tab. The statements are the driver's ([`crate::meta::monitor`]),
//! the reading of their rows the core's (`datarig_core::monitor::decode::mssql`). This runs them.
//!
//! Every read is one batch of its own, which opens no transaction. SQL Server has no time limit of
//! a statement's, so the limit is kept here: past it the attention signal stops the batch, and
//! the read fails alone. When the server does not take that signal in, the session ends
//! ([`DbEvent::Lost`]); the app opens the next one.
//!
//! A login that lost the permission to see other sessions while the connection is open gets it
//! named ([`DbError::MonitorNeeds`]) in place of the server's refusal. The connection stays, and
//! the next read shows everything again once the permission is back.

use crate::connect::db_error;
use crate::engine::monitor_format;
use crate::meta::monitor as sql;
use crate::session::{Served, ends_session};
use crate::values;
use datarig_core::driver::{DbCommand, DbError, DbEvent};
use datarig_core::monitor::decode::mssql::{self as decode, Names};
use datarig_core::monitor::decode::{DecodeError, Rows};
use datarig_core::monitor::format::MssqlMonitor;
use datarig_core::monitor::{FullText, Own, Snapshot, TextAsk, Want};
use std::time::Duration;

/// How long the probe may run.
const PROBE_LIMIT: Duration = Duration::from_secs(5);

/// How long the server may take to stop a read past its limit. It answers the attention signal at
/// once; one that does not answers nothing, and the monitor's next connection tells more than
/// waiting for this one, as does an action whose outcome is waited for.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// How long the read of a statement's whole text may run.
const TEXT_LIMIT: Duration = Duration::from_secs(5);

/// The oldest server the monitor reads, as users read it (the driver opens no older one).
const OLDEST: &str = "SQL Server 2017";

/// The server's refusals of a view the login may not read.
const DENIED: [u32; 2] = [297, 300];

/// Why a read gave no answer.
enum Failure {
    /// The server refused or failed it, or its limit passed and it was stopped: the connection is
    /// fine.
    Failed { code: Option<u32>, error: DbError },
    /// The connection ended, or cannot be trusted any more.
    Lost(DbError),
}

impl Failure {
    fn decoded(e: DecodeError) -> Self {
        Failure::Failed { code: None, error: e.into_db(OLDEST) }
    }
}

/// Serves the commands of a monitor session, until the app drops it or the connection ends.
pub(crate) async fn serve(mut s: Served) {
    let gone = s.io.gone();
    tokio::select! {
        () = answer_all(&mut s) => {}
        // Closed by the app while a read waits: the connection goes with it, at once.
        () = gone => {}
    }
}

async fn answer_all(s: &mut Served) {
    // Batches this connection sent since its probe: the server counts each as it begins, so a
    // tick's counters have its own already.
    let mut own = Own::default();
    let format = match probe(s, &mut own).await {
        Ok(m) => {
            s.io.send(DbEvent::Monitor(Ok(monitor_format(m.clone()))));
            Some(m)
        }
        Err(Failure::Failed { error, .. }) => {
            s.io.send(DbEvent::Monitor(Err(error)));
            None
        }
        Err(Failure::Lost(error)) => return s.io.send(DbEvent::Lost { error }),
    };
    while let Some(cmd) = s.io.recv().await {
        let (_, cmd) = cmd.unwrap_judged();
        // Without a format there is nothing to read with.
        let Some(m) = &format else {
            s.io.send(cmd.not_supported());
            continue;
        };
        let lost = match cmd {
            DbCommand::MonitorTick { request, want } => {
                let (result, lost) = split(tick(s, m, &want, &mut own).await);
                s.io.send(DbEvent::MonitorSnapshot { request, result });
                lost
            }
            DbCommand::MonitorQueryText { request, ask } => {
                let (result, lost) = split(query_text(s, &ask, &mut own).await);
                s.io.send(DbEvent::MonitorQueryText { request, result });
                lost
            }
            // Anything else is another session's work, or not built yet.
            other => {
                s.io.send(other.not_supported());
                None
            }
        };
        if let Some(error) = lost {
            return s.io.send(DbEvent::Lost { error });
        }
    }
}

/// A read's answer, and why the session ends with it, when it does.
fn split<T>(read: Result<T, Failure>) -> (Result<T, DbError>, Option<DbError>) {
    match read {
        Ok(value) => (Ok(value), None),
        Err(Failure::Failed { error, .. }) => (Err(error), None),
        Err(Failure::Lost(error)) => (Err(error.clone()), Some(error)),
    }
}

async fn probe(s: &mut Served, own: &mut Own) -> Result<MssqlMonitor, Failure> {
    let rows = read(s, &[sql::probe()], PROBE_LIMIT, own).await?;
    decode::probe(&rows[0]).map_err(Failure::decoded)
}

async fn tick(s: &mut Served, m: &MssqlMonitor, want: &Want, own: &mut Own) -> Result<Snapshot, Failure> {
    match read(s, &sql::tick(want), want.limit, own).await {
        Ok(rows) => decode::tick(m, want, &rows, &Names::default(), *own).map_err(Failure::decoded),
        Err(refused) => Err(named(s, refused, own).await),
    }
}

async fn query_text(s: &mut Served, ask: &TextAsk, own: &mut Own) -> Result<FullText, Failure> {
    match read(s, &[sql::query_text(ask.session.id)], TEXT_LIMIT, own).await {
        Ok(rows) => decode::query_text(ask, &rows[0]).map_err(Failure::decoded),
        Err(refused) => Err(named(s, refused, own).await),
    }
}

/// `failure` with the permission that is missing, when the server refused a view for one: the
/// probe tells which.
async fn named(s: &mut Served, failure: Failure, own: &mut Own) -> Failure {
    match failure {
        Failure::Failed { code: Some(code), error } if DENIED.contains(&code) => match probe(s, own).await {
            Err(why) => why,
            Ok(_) => Failure::Failed { code: Some(code), error },
        },
        other => other,
    }
}

/// Runs `statements` as one batch and gives each one's rows, stopped when it runs longer than
/// `limit`.
async fn read(s: &mut Served, statements: &[String], limit: Duration, own: &mut Own) -> Result<Vec<Rows>, Failure> {
    own.statements += 1;
    let conn = &mut s.conn;
    let batch = statements.join("; ");
    let run = async { conn.simple_query(batch).await?.into_results().await };
    let sets = match tokio::time::timeout(limit, run).await {
        Ok(Ok(sets)) => sets,
        Ok(Err(e)) if ends_session(&e) => return Err(Failure::Lost(db_error(&e))),
        Ok(Err(e)) => return Err(Failure::Failed { code: e.code(), error: db_error(&e) }),
        Err(_) => {
            let error = DbError::NoAnswer(limit);
            return Err(match s.attend_within(STOP_WAIT).await {
                Ok(()) => Failure::Failed { code: None, error },
                Err(_) => Failure::Lost(error),
            });
        }
    };
    if sets.len() != statements.len() {
        let detail = format!("{} results, expected {}", sets.len(), statements.len());
        return Err(Failure::decoded(DecodeError::Malformed { what: "batch", detail }));
    }
    Ok(sets.into_iter().map(|rows| rows.into_iter().map(values::seen_cells).collect()).collect())
}

#[cfg(test)]
mod tests;
