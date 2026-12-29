//! What a server offers the monitor ([`MonitorFormat`]), learnt from a probe on the monitor
//! connection: the version (which columns and statements exist), what the account may read,
//! and the flavour of the server.
//!
//! The flavour is read from the server (a provider's own roles, functions or settings), never
//! guessed from the host name: a managed service behind a custom name is still told, and a
//! self-managed server whose name looks like a provider's is not taken for one. Each provider is
//! a row of [`PG_MARKERS`] or [`MYSQL_MARKERS`], so a new one is data, not a special case.

/// The statements a monitor connection reads with, and what they may read, for one server
/// (`Capabilities::monitor`, refined once the monitor connection has run its probe).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MonitorFormat {
    Postgres(PgMonitor),
    MySql(MySqlMonitor),
    MariaDb(MariaDbMonitor),
    SqlServer(MssqlMonitor),
}

/// The oldest PostgreSQL the monitor reads (`server_version_num`).
pub const PG_MIN_VERSION: u32 = 120000;

/// [`PG_MIN_VERSION`] as users read it.
pub const PG_OLDEST: &str = "PostgreSQL 12";

/// A PostgreSQL server, as its probe found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgMonitor {
    /// `server_version_num` (170011 for 17.11).
    pub version: u32,
    /// The account is a superuser.
    pub superuser: bool,
    /// The account has the privileges of `pg_read_all_stats` (also through `pg_monitor`, or as
    /// a superuser): it sees every session's state, statement and times.
    pub read_all_stats: bool,
    /// The account has the privileges of `pg_signal_backend`: it may cancel and end other
    /// roles' sessions (never a superuser's).
    pub signal_backend: bool,
    pub flavour: Flavour,
    /// How the monitor connection reaches the server, as the driver verified it.
    pub route: Route,
}

/// How a monitor connection reaches its server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Route {
    /// Straight to the server: its server session is the connection's own.
    Direct,
    /// Through a pooler: a server session may serve one client now and another next.
    Pooled,
    /// Not verified either way.
    #[default]
    Unknown,
}

impl PgMonitor {
    /// `pg_stat_activity.leader_pid` (13 on): parallel workers name their leader.
    pub fn leader_pid(&self) -> bool {
        self.version >= 130000
    }

    /// `pg_locks.waitstart` (14 on): when a lock wait started.
    pub fn waitstart(&self) -> bool {
        self.version >= 140000
    }
}

/// The oldest MySQL the monitor reads (8.0.17), as `major * 10000 + minor * 100 + patch`.
pub const MYSQL_MIN_VERSION: u32 = 80017;

/// The first MySQL 8.0 whose `data_lock_waits` may be read ([`MySqlMonitor::lock_waits`]; then
/// 8.4 on).
pub const LOCK_WAITS_VERSION: u32 = 80038;

/// The versions whose `data_lock_waits` may be read, as users read them.
pub const LOCK_WAITS_FROM: &str = "MySQL 8.0.38 or later in 8.0, or 8.4 or later";

/// [`MYSQL_MIN_VERSION`] as users read it.
pub const MYSQL_OLDEST: &str = "MySQL 8.0.17";

/// A MySQL server, as its probe found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MySqlMonitor {
    /// `major * 10000 + minor * 100 + patch` (80411 for 8.4.11).
    pub version: u32,
    /// `@@performance_schema` is on.
    pub performance_schema: bool,
    /// The account's user name (`CURRENT_USER()` before the `@`): without `PROCESS` it sees
    /// only its own sessions.
    pub user: String,
    /// The account holds `PROCESS` by a direct grant: it sees every session (`SUPER` does not
    /// show them). A grant through a role is not seen here, so "no" means "cannot tell", never
    /// "may not".
    pub process: Readable,
    /// `information_schema.INNODB_TRX` (needs `PROCESS`): whether an idle session holds an
    /// InnoDB transaction open, and since when.
    pub innodb_trx: Readable,
    /// `performance_schema.metadata_locks` with `threads` (needs `SELECT` on them, and the
    /// metadata lock instrument on): which sessions hold locks past their statements, in a
    /// transaction or not. Without it a session idle with no InnoDB transaction may still hold
    /// one (a transaction that read only MyISAM tables, `LOCK TABLES`): not known.
    pub metadata_locks: Readable,
    /// `performance_schema.events_statements_current` with `threads` (needs `SELECT` on them),
    /// its consumer on with those above it: which statement each instrumented thread runs, by
    /// event id. Without it a statement is told apart by its text and times only.
    pub statements: Readable,
    /// `performance_schema.threads` (needs `SELECT` on it): each session's `THREAD_ID`, which
    /// tells a session apart from a later one given the same connection id. Without it no
    /// action is sent ([`crate::monitor::action::NotSent::Unidentified`]).
    pub threads: Readable,
    /// The monitor's connection could not be confirmed, when it opened, to reach the server
    /// directly (its marker on its own id, the handshake's): no action is offered or sent. The
    /// driver sets it; the probe's answers never do.
    pub unconfirmed: bool,
    /// The monitor session's own facts confirm the server its probe read: their version is
    /// known and is the probe's number, and the session reaches the server directly
    /// ([`confirms_server`]). Without it the row lock waits are not read ([`Self::lock_waits`]):
    /// behind a proxy or a pooler the server that answers may be a version whose read stalls
    /// it. The driver sets it; the probe's answers never do.
    pub version_confirmed: bool,
    pub flavour: Flavour,
}

impl MySqlMonitor {
    /// `performance_schema.processlist` (8.0.22 on, with the performance schema on): the
    /// session list without the server's global thread list mutex.
    pub fn ps_processlist(&self) -> bool {
        self.version >= 80022 && self.performance_schema
    }

    /// `performance_schema.data_lock_waits` may be read: the probe's version has the fix
    /// ([`Self::lock_waits_fixed`]) and the session's facts confirm it is the server's
    /// ([`Self::version_confirmed`]).
    pub fn lock_waits(&self) -> bool {
        self.version_confirmed && self.lock_waits_fixed()
    }

    /// The probe's version has the fix of `performance_schema.data_lock_waits`: before it its
    /// read goes through every transaction under the engine's global lock and transaction
    /// mutexes, which with many transactions stalls the whole server for seconds (MySQL bug
    /// 109539, fixed in 8.4.0 and in 8.0.38; the 8.1 to 8.3 releases do not have the fix).
    pub fn lock_waits_fixed(&self) -> bool {
        (LOCK_WAITS_VERSION..80100).contains(&self.version) || self.version >= 80400
    }
}

/// The oldest MariaDB the monitor reads.
pub const MARIADB_MIN_VERSION: u32 = 100600;

/// [`MARIADB_MIN_VERSION`] as users read it.
pub const MARIADB_OLDEST: &str = "MariaDB 10.6";

/// A MariaDB server, as its probe found it. It reads the tables it shares with MySQL as MySQL's
/// monitor reads them ([`Self::family`]): the process list of `information_schema`, InnoDB's
/// transactions, and the performance schema's threads, statements and metadata locks where it
/// is on (it is off unless the server's settings turn it on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MariaDbMonitor {
    /// `major * 10000 + minor * 100 + patch` of the server's version (110413 for 11.4.13).
    pub version: u32,
    /// `@@performance_schema`.
    pub performance_schema: bool,
    /// The account (`CURRENT_USER()`'s user part).
    pub user: String,
    /// The account holds `PROCESS` (a direct grant): it sees every session.
    pub process: Readable,
    /// `information_schema.INNODB_TRX` (needs `PROCESS`), and with it InnoDB's lock waits.
    pub innodb_trx: Readable,
    /// `performance_schema.metadata_locks` with `threads`, the instrument on.
    pub metadata_locks: Readable,
    /// `performance_schema.events_statements_current` with `threads`, the consumers on.
    pub statements: Readable,
    /// `performance_schema.threads`.
    pub threads: Readable,
    /// The monitor's connection could not be confirmed, when it opened, to reach the server
    /// directly. The driver sets it; the probe's answers never do.
    pub unconfirmed: bool,
    pub flavour: Flavour,
}

impl MariaDbMonitor {
    /// The reads it shares with MySQL's monitor, as MySQL's statement builders and decoders
    /// take them. Its version is 0, so no MySQL version gate holds: the process list is
    /// `information_schema`'s (`performance_schema.processlist` is MySQL's), and
    /// `performance_schema.data_lock_waits` (MySQL's) is never read.
    pub fn family(&self) -> MySqlMonitor {
        MySqlMonitor {
            version: 0,
            performance_schema: self.performance_schema,
            user: self.user.clone(),
            process: self.process,
            innodb_trx: self.innodb_trx,
            metadata_locks: self.metadata_locks,
            statements: self.statements,
            threads: self.threads,
            unconfirmed: self.unconfirmed,
            version_confirmed: false,
            flavour: self.flavour,
        }
    }
}

/// A SQL Server, as its probe found it. Only a login that sees the server's other sessions gets
/// one ([`crate::monitor::decode::mssql::probe`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MssqlMonitor {
    /// The first number of `ProductVersion` (16 for SQL Server 2022); Azure SQL Managed Instance
    /// says 12 whatever it runs.
    pub version: u32,
    /// The login holds `ALTER ANY CONNECTION`: it may end sessions (without it not even its own
    /// login's).
    pub may_end: bool,
    /// Azure's for a Managed Instance.
    pub flavour: Flavour,
}

/// Whether a MySQL monitor session's own facts confirm the server its probe read at `version`
/// (`major * 10000 + minor * 100 + patch`, [`MySqlMonitor::version`]): the facts' version is
/// known and equals that number part by part (never packed: 8.3.100 is not 8.4.0), and the
/// session reaches the server directly. A version the reports disagree on or that did not
/// parse, a pooled connection and one whose check did not answer confirm nothing.
pub fn confirms_server(facts: &crate::engine::ServerFacts, version: u32) -> bool {
    use crate::engine::{Fact, Topology};
    let probed = (version / 10000, version / 100 % 100, version % 100);
    let same = match &facts.version {
        Fact::Known(v) => probed == (u32::from(v.major), u32::from(v.minor), u32::from(v.patch)),
        Fact::No(_) | Fact::Unknown(_) => false,
    };
    same && facts.topology == Fact::Known(Topology::Direct)
}

/// Whether the account may read something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readable {
    Yes,
    /// The server refused it for lack of a privilege.
    Refused,
    /// Not known: the probe failed for another reason, or found no direct grant (a role may
    /// hold it).
    Unknown,
}

/// Who runs the server ([`crate::engine::Provider`]), by its name in the monitor.
pub use crate::engine::Provider as Flavour;

/// What on a server shows it belongs to a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// A role of this name exists (PostgreSQL `pg_roles`, readable by every account).
    Role(&'static str),
    /// A function of this name exists (PostgreSQL `to_regproc`).
    Function(&'static str),
    /// A global variable of this name exists (MySQL `SHOW GLOBAL VARIABLES`).
    Variable(&'static str),
    /// The server's `basedir` starts with this (MySQL).
    Basedir(&'static str),
}

/// PostgreSQL providers, the first match wins (Aurora and AlloyDB also have the roles of the
/// service they grew from).
pub const PG_MARKERS: &[(Marker, Flavour)] = &[
    (Marker::Function("aurora_version"), Flavour::AmazonAurora),
    (Marker::Role("alloydbsuperuser"), Flavour::GoogleAlloyDb),
    (Marker::Role("rds_superuser"), Flavour::AmazonRds),
    (Marker::Role("cloudsqlsuperuser"), Flavour::GoogleCloudSql),
    (Marker::Role("azure_pg_admin"), Flavour::AzureDatabase),
];

/// MySQL providers, the first match wins.
pub const MYSQL_MARKERS: &[(Marker, Flavour)] =
    &[(Marker::Variable("aurora_version"), Flavour::AmazonAurora), (Marker::Basedir("/rdsdbbin/"), Flavour::AmazonRds)];

/// What a probe found on a server, by marker: the facts [`flavour`] judges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    /// Names of roles, functions and variables found.
    pub names: Vec<String>,
    /// MySQL `@@basedir`.
    pub basedir: Option<String>,
}

/// The flavour a probe shows, by the first marker of `markers` it found.
pub fn flavour(markers: &[(Marker, Flavour)], probe: &Probe) -> Flavour {
    let has = |name: &str| probe.names.iter().any(|n| n == name);
    markers
        .iter()
        .find(|(marker, _)| match marker {
            Marker::Role(name) | Marker::Function(name) | Marker::Variable(name) => has(name),
            Marker::Basedir(prefix) => probe.basedir.as_deref().is_some_and(|b| b.starts_with(prefix)),
        })
        .map_or(Flavour::Standard, |(_, flavour)| *flavour)
}
