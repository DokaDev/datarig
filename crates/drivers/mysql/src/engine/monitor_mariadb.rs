//! MariaDB's monitor statements (10.6 on). It keeps the tables MySQL's monitor reads of the
//! process list, InnoDB's transactions and, where it is on, the performance schema: those are
//! MySQL's statements, built from the server's reads as MySQL's take them
//! (`MariaDbMonitor::family`, whose version 0 closes every MySQL version gate: the process list
//! is `information_schema`'s). Its own: the limit of a statement's time, the server's settings
//! by name and InnoDB's lock waits. None touches a user's table.

use crate::meta::monitor::replication::Statement;
use crate::meta::monitor::{NOW, counters, metadata_lock_waits, sessions};
use datarig_core::monitor::Want;
use datarig_core::monitor::decode::mariadb::{REPLICA_STATUS, SERVER_VARIABLES, row_waits};
use datarig_core::monitor::decode::mysql::replication::Read;
use datarig_core::monitor::format::{MariaDbMonitor, Readable};
use datarig_core::monitor::locks::LOCK_ROWS;

/// What the server is: 1. the clock and the version line; 2. the settings of
/// [`SERVER_VARIABLES`] by name (a version that lacks one leaves it out); 3. `Uptime`.
pub(crate) fn server_info() -> Vec<String> {
    let names: Vec<String> = SERVER_VARIABLES.iter().map(|n| format!("'{n}'")).collect();
    vec![
        format!("SELECT {NOW} AS now, VERSION() AS version"),
        format!("SHOW GLOBAL VARIABLES WHERE Variable_name IN ({})", names.join(", ")),
        "SHOW GLOBAL STATUS WHERE Variable_name = 'Uptime'".into(),
    ]
}

/// The row lock waits (InnoDB), one row per waiting transaction and what blocks it, with the
/// columns of MySQL's read (`waiter`, `blocker`, `blocking_trx`, `blocking_session_read`), at
/// most [`LOCK_ROWS`]: `information_schema.INNODB_LOCK_WAITS` with the waiting and the blocking
/// transaction's sessions from `INNODB_TRX` (both need `PROCESS`). A blocking transaction with
/// no session (a prepared XA one) is named by its id.
pub(crate) fn row_lock_waits() -> String {
    format!(
        "SELECT r.trx_mysql_thread_id AS waiter, NULLIF(b.trx_mysql_thread_id, 0) AS blocker, \
         w.blocking_trx_id AS blocking_trx, b.trx_id IS NOT NULL AND b.trx_mysql_thread_id = 0 AS blocking_session_read \
         FROM information_schema.INNODB_LOCK_WAITS w \
         JOIN information_schema.INNODB_TRX r ON r.trx_id = w.requesting_trx_id \
         LEFT JOIN information_schema.INNODB_TRX b ON b.trx_id = w.blocking_trx_id \
         ORDER BY waiter, blocker LIMIT {LOCK_ROWS}"
    )
}

/// The lock reads of a tick when the Locks view asks, in the order the decoder reads them: the
/// row lock waits where `INNODB_TRX` is readable, then the metadata lock waits where the
/// performance schema shows them (MySQL's statement).
pub(crate) fn locks(m: &MariaDbMonitor) -> Vec<String> {
    let mut statements = Vec::new();
    if row_waits(m).is_none() {
        statements.push(row_lock_waits());
    }
    if m.metadata_locks == Readable::Yes {
        statements.push(metadata_lock_waits());
    }
    statements
}

/// The statements of a tick, in MySQL's order: the counters, then the session list and what
/// the server is when `want` asks for them.
pub(crate) fn tick(m: &MariaDbMonitor, want: &Want) -> Vec<String> {
    let family = m.family();
    let mut statements = counters(&family);
    if let Some(wanted) = want.sessions {
        statements.extend(sessions(&family, wanted));
    }
    if want.server {
        statements.extend(server_info());
    }
    statements
}

/// How long any statement of the monitor session may run, `SELECT` and `SHOW` alike
/// (`max_statement_time`, in seconds), at least a millisecond (0 means no limit).
pub(crate) fn limit(limit: std::time::Duration) -> String {
    format!("SET SESSION max_statement_time = {:.3}", limit.as_secs_f64().max(0.001))
}

/// Whether the server stops `sql` at the limit [`limit`] sets: every statement but `SHOW ALL
/// REPLICAS STATUS` (seen on 11.4: it runs past `max_statement_time`), which the driver gives
/// the same limit itself.
pub(crate) fn bounded(sql: &str) -> bool {
    !sql.trim_start().to_ascii_uppercase().starts_with(REPLICAS_STATUS)
}

/// The server's replication connections.
const REPLICAS_STATUS: &str = "SHOW ALL REPLICAS STATUS";

/// The statements of a replication read, in this order: the clock (`gtid_mode` NULL: MariaDB
/// has none); the server's replication connections (`SHOW ALL REPLICAS STATUS`, needs `SLAVE
/// MONITOR`), kept by MariaDB's names of the decoder's columns; the replicas connected to it
/// (their dump threads in `information_schema.PROCESSLIST`: every account's need `PROCESS`).
/// No connection's times (MariaDB keeps none) and no replication group. `SHOW ALL REPLICAS
/// STATUS` is not bounded by `max_statement_time` (seen on 11.4): the driver gives it the limit
/// itself ([`bounded`]).
pub(crate) fn replication() -> Vec<Statement> {
    vec![
        Statement { read: Read::Clock, sql: format!("SELECT {NOW} AS now, NULL AS gtid_mode"), columns: None },
        Statement { read: Read::Channels, sql: REPLICAS_STATUS.into(), columns: Some(REPLICA_STATUS) },
        Statement {
            read: Read::Replicas,
            sql: "SELECT p.ID, p.USER, p.HOST, p.STATE FROM information_schema.PROCESSLIST p \
                  WHERE p.COMMAND IN ('Binlog Dump', 'Binlog Dump GTID') ORDER BY p.ID"
                .into(),
            columns: None,
        },
    ]
}
