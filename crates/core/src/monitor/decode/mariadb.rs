//! MariaDB rows read into the model (the statements are the MySQL driver's: its
//! `meta::monitor::mariadb`). MariaDB keeps the tables MySQL's monitor reads of the process
//! list, InnoDB's transactions and, where it is on, the performance schema: those rows are read
//! by MySQL's decoders, as [`MariaDbMonitor::family`] takes them. Its own are the server's
//! settings (read by name, so a setting a version lacks is absent, never an error) and InnoDB's
//! lock waits.

use super::mysql::{self, Server, probe_reads, version_number};
use super::{Answer, DecodeError, Rows, malformed, name_values, one};
use crate::monitor::format::{MARIADB_MIN_VERSION, MariaDbMonitor};
use crate::monitor::model::{Extra, ExtraKey, Need, Own, Part, ServerInfo, Snapshot, Timestamp, Want};
use crate::monitor::replication::Replication;
use mysql::replication::Read;

/// The columns of the server's clock row: `now` in microseconds since the Unix epoch, the
/// version line, in order.
pub const SERVER_CLOCK: &[&str] = &["now", "version"];

/// The settings the server's line reads (`SHOW GLOBAL VARIABLES`), by name.
pub const SERVER_VARIABLES: &[&str] = &[
    "version_comment",
    "read_only",
    "server_id",
    "log_bin",
    "max_connections",
    "innodb_buffer_pool_size",
    "performance_schema",
];

/// The probe's answers, as MySQL's ([`mysql::probe`]) on a server whose version line names
/// MariaDB: what the account may read of the tables both keep. A version before
/// [`MARIADB_MIN_VERSION`] is not read.
pub fn probe(answers: &[Answer]) -> Result<MariaDbMonitor, DecodeError> {
    let Some(first) = answers.first() else {
        return Err(malformed("probe", "no answers"));
    };
    let rows = match first {
        Answer::Rows(rows) => rows,
        Answer::Error { message, .. } => return Err(DecodeError::ProbeFailed(message.clone())),
    };
    let row = one(rows, "probe", mysql::PROBE)?;
    let line = row.required("version")?;
    if !crate::engine::mysql_family::line_names_mariadb(line) {
        return Err(malformed("probe", format!("{line:?} is not a MariaDB version line")));
    }
    // `5.5.5-11.4.13-MariaDB` is the form of its greeting; the server's own line has no prefix.
    let number = line.strip_prefix("5.5.5-").unwrap_or(line).split('-').next().unwrap_or(line);
    let version = match version_number(number) {
        Some(v) if v >= MARIADB_MIN_VERSION => v,
        _ => return Err(DecodeError::Unsupported(format!("MariaDB {number}"))),
    };
    let my = probe_reads(answers, &row, version)?;
    Ok(MariaDbMonitor {
        version,
        performance_schema: my.performance_schema,
        user: my.user,
        process: my.process,
        innodb_trx: my.innodb_trx,
        metadata_locks: my.metadata_locks,
        statements: my.statements,
        threads: my.threads,
        unconfirmed: false,
        flavour: my.flavour,
    })
}

/// The server's rows: the clock with the version line ([`SERVER_CLOCK`]), the settings
/// ([`SERVER_VARIABLES`], name and value) and `Uptime`.
pub fn server_info(rows: &[Rows]) -> Result<ServerInfo, DecodeError> {
    let [clock, variables, status] = rows else {
        return Err(malformed("server info", format!("{} statements, expected 3", rows.len())));
    };
    let clock = one(clock, "server clock", SERVER_CLOCK)?;
    let now = clock.required_time("now")?;
    let line = clock.required("version")?;
    let values = name_values(variables, "server variables")?;
    let get = |name: &str| values.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).and_then(|(_, v)| *v);
    let number = |name: &'static str| -> Result<Option<u64>, DecodeError> {
        get(name)
            .map(|v| {
                v.parse::<u64>().map_err(|_| malformed("server variables", format!("{name}: {v:?} is not a number")))
            })
            .transpose()
    };
    let version = match get("version_comment") {
        Some(comment) if !comment.is_empty() => format!("{line} {comment}"),
        _ => line.to_owned(),
    };
    let read_only = match get("read_only") {
        // `ON`, or `NO_LOCK` and `NO_LOCK_NO_ADMIN` (11.0 on): writes refused either way.
        Some(v) => !v.eq_ignore_ascii_case("OFF"),
        None => false,
    };
    let mut extra = Vec::new();
    for (key, name) in [
        (ExtraKey::ServerId, "server_id"),
        (ExtraKey::LogBin, "log_bin"),
        (ExtraKey::PerformanceSchema, "performance_schema"),
    ] {
        if let Some(value) = get(name) {
            extra.push(Extra { key, value: value.to_owned() });
        }
    }
    let uptime = name_values(status, "server info uptime")?
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("Uptime"))
        .and_then(|(_, v)| v)
        .map(|v| v.parse::<i64>().map_err(|_| malformed("server info uptime", format!("{v:?} is not a count"))))
        .transpose()?;
    Ok(ServerInfo {
        version,
        started: uptime.map(|u| Timestamp(now.0 - u * 1_000_000)),
        read_at: now,
        read_only,
        max_connections: number("max_connections")?,
        cache_bytes: number("innodb_buffer_pool_size")?,
        extra,
    })
}

/// A tick's rows, in the order of MySQL's ([`mysql::tick`]), the server's being MariaDB's
/// ([`server_info`]); InnoDB's row lock waits are read with `INNODB_TRX` (`PROCESS`).
pub fn tick(
    m: &MariaDbMonitor,
    want: &Want,
    rows: &[Rows],
    locks_read: Option<&[Answer]>,
    own: Own,
) -> Result<Snapshot, DecodeError> {
    let server = Server { statements: 3, read: server_info, row_waits: row_waits(m) };
    let mut snapshot = mysql::tick_with(&m.family(), want, rows, locks_read, own, server)?;
    // MySQL's words name the metadata lock instrument; with the performance schema off (as
    // MariaDB ships) it is the performance schema that would show them.
    if !m.performance_schema {
        for h in &mut snapshot.hidden {
            if h.need == Need::Setting(MDL_INSTRUMENT) {
                h.need = Need::Setting("performance_schema");
            }
        }
    }
    Ok(snapshot)
}

/// The metadata lock instrument, as MySQL's decoder names the setting that shows the locks.
const MDL_INSTRUMENT: &str = "wait/lock/metadata/sql/mdl";

/// Why InnoDB's row lock waits are not read, `None` when they are: they need what
/// `INNODB_TRX` needs.
pub fn row_waits(m: &MariaDbMonitor) -> Option<Need> {
    match m.innodb_trx {
        crate::monitor::Readable::Yes => None,
        crate::monitor::Readable::Refused | crate::monitor::Readable::Unknown => Some(Need::Grant("PROCESS")),
    }
}

/// The columns of a replication connection's row of `SHOW ALL REPLICAS STATUS` that are read, in
/// the order of MySQL's (`mysql::replication::REPLICA_STATUS`), by MariaDB's names: the
/// connection's name is its channel, `Gtid_IO_Pos` what it received and `Gtid_Slave_Pos` what
/// the server applied (MariaDB's GTID positions, one per domain). An empty name: MariaDB has no
/// such column (the times of the last errors), read as NULL.
pub const REPLICA_STATUS: &[&str] = &[
    "Connection_name",
    "Master_Host",
    "Master_Port",
    "Slave_IO_Running",
    "Slave_IO_State",
    "Slave_SQL_Running",
    "Slave_SQL_Running_State",
    "Seconds_Behind_Master",
    "SQL_Delay",
    "Last_IO_Errno",
    "Last_IO_Error",
    "",
    "Last_SQL_Errno",
    "Last_SQL_Error",
    "",
    "Gtid_IO_Pos",
    "Gtid_Slave_Pos",
    "Master_Log_File",
    "Read_Master_Log_Pos",
    "Relay_Master_Log_File",
    "Exec_Master_Log_Pos",
];

/// A replication read's answers, read as MySQL's (`mysql::replication::read`): the clock (no
/// `gtid_mode`: MariaDB's positions are not MySQL's GTID sets, so they are shown, never
/// counted), the connections ([`REPLICA_STATUS`]) and the replicas' dump threads. MariaDB keeps
/// no connection's times (said so) and no replication group; reading the connections needs
/// `SLAVE MONITOR`.
pub fn replication(m: &MariaDbMonitor, answers: &[(Read, Answer)]) -> Result<Replication, DecodeError> {
    let mut r = mysql::replication::read(&m.family(), answers)?;
    for h in &mut r.hidden {
        match h.part {
            Part::ReplicationSources => h.need = Need::Grant("SLAVE MONITOR"),
            // Not asked: MariaDB does not report them.
            Part::ReplicationTimes if !answers.iter().any(|(read, _)| *read == Read::ChannelTimes) => {
                h.need = Need::NotReported;
            }
            _ => {}
        }
    }
    Ok(r)
}
