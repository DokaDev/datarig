//! Opening a connection: the profile's server and credentials ([`Target`]), the handshake over
//! a stream of the session's route, the server's greeting ([`Greeting`]), and the session's
//! settings in one statement ([`init_sql`]); the session state the server reports
//! ([`Tracked`]); and the cancel's connection of its own ([`Killer`]).

use crate::engine::{Family, Greeting, SessionNames};
use crate::route::{Route, io_fault};
use crate::wire::{TlsFailed, Wire};
use datarig_core::driver::{CancelFailure, DbError, Isolation, SessionRole, SessionValues};
use datarig_core::engine::{
    Fact, Feature, OpenVerdict, READ_ONLY_NOT_PROVEN, ReadOnlyProof, ServerFacts, Support, Why,
};
use datarig_core::fault::{Fault, FaultKind};
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::dsn::{self, Scheme};
use datarig_core::sql::dialect::{DollarQuotes, Language, MySqlMode};
use datarig_core::sql::risk::Classifier;
use datarig_core::sql::risk::mysql::reads_as_lexed;
use datarig_core::tls::{Encryption, TlsProblem, TlsSettings};
use datarig_core::transport::{BoxedStream, DialerRef};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder, SessionStateChange, StreamTls, UpgradeFuture};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Upper bound for opening a session's connection (the stream, the login, the settings).
pub(crate) const CONNECT_GUARD: Duration = Duration::from_secs(30);

/// How long a connection's stream may take to open (a direct connection's TCP connect, or the
/// dial through a tunnel).
pub(crate) const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a cancel's connection may take to open and send its `KILL QUERY`.
pub(crate) const KILL_TIMEOUT: Duration = Duration::from_secs(10);

/// The server and credentials of a profile, from its fields or its `mysql://` URL.
#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) port: u16,
    user: String,
    password: String,
    /// The profile's database; `None`: none (the session starts without a current database).
    pub(crate) database: Option<String>,
    /// The server's public key (PEM) from the profile's key file.
    server_key: Option<Vec<u8>>,
    /// The profile lets a direct login to another machine ask the server for its key.
    allow_key_retrieval: bool,
    /// The profile's TLS settings.
    tls: TlsSettings,
}

impl Target {
    /// The target of `cfg`, with its server public key file read.
    pub(crate) fn of(cfg: &ConnectionConfig) -> Result<Self, DbError> {
        let settings = |why: String| DbError::Settings(Fault::other(why));
        if cfg.misread_address() {
            return Err(DbError::Settings(datarig_core::profile::misread_fault(cfg)));
        }
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        let server_key = cfg.server_public_key_file.as_deref().map(crate::server_key::read).transpose()?;
        let tls = cfg.tls().map_err(DbError::Tls)?;
        match &cfg.dsn {
            Some(text) => {
                // The parser's error may quote a piece of the URL, a password among them.
                let d = dsn::parse(text).map_err(|_| settings("not a mysql:// URL".to_string()))?;
                if d.scheme != Scheme::MySql {
                    return Err(settings("not a mysql:// URL".to_string()));
                }
                if !d.params.is_empty() {
                    return Err(settings("a mysql:// URL takes no parameters".to_string()));
                }
                // The password the app resolved for the profile, else the URL's own.
                let password =
                    if cfg.password.is_empty() { d.password.unwrap_or_default() } else { cfg.password.clone() };
                let host = if d.host.is_empty() { "localhost".to_string() } else { d.host };
                Ok(Self {
                    host,
                    port: d.port.unwrap_or(Scheme::MySql.default_port()),
                    user: d.user,
                    password,
                    database: some(&d.database),
                    server_key,
                    allow_key_retrieval: cfg.allow_public_key_retrieval,
                    tls,
                })
            }
            None => Ok(Self {
                host: cfg.host.clone(),
                port: cfg.port,
                user: cfg.user.clone(),
                password: cfg.password.clone(),
                database: some(&cfg.database),
                server_key,
                allow_key_retrieval: cfg.allow_public_key_retrieval,
                tls,
            }),
        }
    }

    /// The route to the server: directly or through `dialer`, with the profile's TLS.
    pub(crate) fn route(&self, dialer: Option<DialerRef>) -> Result<Route, DbError> {
        Route::new(&self.host, self.port, dialer).with_tls(&self.tls, self.allow_key_retrieval)
    }

    /// The client's options for a connection over `route` to `database` (or none) that the
    /// server lists as `program_name` (`performance_schema.session_connect_attrs`). mysql_async
    /// asks the server nothing more after the login (`max_allowed_packet` and `wait_timeout` are
    /// given), never moves to the server's socket file, and never sends the password as it is
    /// over an unencrypted stream: the cleartext method is off, a full `caching_sha2_password`
    /// login over TLS sends it inside TLS only where the route allows it ([`Route::with_tls`]),
    /// and one over a stream that is not encrypted sends it encrypted with the server's public
    /// key. That is
    /// the profile's key file (`--server-public-key-path`), else the key the server sends when
    /// asked (`--get-server-public-key`), over the same connection: on a direct connection to
    /// another machine whoever sits in between could send theirs, so it is asked only when the
    /// profile allows it (an SSH tunnel's channel is encrypted end to end to its bastion, and a
    /// loopback connection never leaves the machine).
    pub(crate) fn opts(&self, database: Option<&str>, program: &str, route: &Route) -> Opts {
        let attrs = std::collections::HashMap::from([("program_name".to_string(), program.to_string())]);
        OptsBuilder::default()
            .ip_or_hostname(self.host.clone())
            .tcp_port(self.port)
            .user(Some(self.user.clone()))
            .pass((!self.password.is_empty()).then(|| self.password.clone()))
            .db_name(database.map(str::to_string))
            .prefer_socket(false)
            .max_allowed_packet(Some(MAX_PACKET))
            .wait_timeout(Some(28_800))
            .enable_cleartext_plugin(false)
            .client_found_rows(true)
            .server_public_key(self.server_key.clone())
            .public_key_retrieval(self.allow_key_retrieval || !route.exposed())
            .connect_attributes(attrs)
            .into()
    }
}

/// The largest packet the client reads: MySQL's own limit (a row of a result that is bigger
/// than the server's `max_allowed_packet` never comes).
pub(crate) const MAX_PACKET: usize = 1 << 30;

/// The connection attribute each connection the driver opens for a session carries (the
/// session's own and each one a cancel opens): a token of its own, fresh per connection
/// ([`token`]), which the server keeps for the connection's life (a `SQL SECURITY DEFINER`
/// routine does not change it) and shows the account's sessions in
/// `performance_schema.session_account_connect_attrs`. A cancel's connection reads it there to
/// confirm that the id it would name is the session's own ([`Killer`]).
const MARKER: &str = "datarig_session";

/// A fresh token for [`MARKER`]: 32 lowercase hex digits (128 random bits).
pub(crate) fn token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Whether `t` is a token as [`token`] makes it: only those are written into a statement.
pub(crate) fn is_token(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `opts` with the connection attribute [`MARKER`] set to `token` (the others kept).
pub(crate) fn marked(opts: &Opts, token: &str) -> Opts {
    let mut attrs = opts.connect_attributes().cloned().unwrap_or_default();
    attrs.insert(MARKER.to_string(), token.to_string());
    OptsBuilder::from_opts(opts.clone()).connect_attributes(attrs).into()
}

/// The lower 32 bits of a connection id: all a handshake carries (MySQL's ids have no more,
/// MariaDB's may).
fn low32(id: u64) -> u32 {
    (id & u64::from(u32::MAX)) as u32
}

/// The statement a session's connection reads its own id with, right after it opened: the id
/// (`CONNECTION_ID()`), and the id of the one connection carrying the marker `token` as the
/// server lists it (`NULL`: none listed, or more than one). The `LIMIT 1`: a `sql_select_limit`
/// of 0 does not empty it.
fn own_sql(token: &str) -> String {
    format!("SELECT CONNECTION_ID(), {} LIMIT 1", marked_once(token))
}

/// The statement a session's connection reads its id alone with when the server refused
/// [`own_sql`] (its marker lookup reads `performance_schema`, which may be off or not readable).
pub(crate) const OWN_ID_SQL: &str = "SELECT CONNECTION_ID() LIMIT 1";

/// [`own_sql`] (without `token` [`OWN_ID_SQL`]) with the account's grants ([`crate::query::grants`]) after it, in the
/// form of family `f`: one question, so that a session opens with no more round trips.
fn own_and_grants_sql(token: Option<&str>, f: &dyn Family) -> String {
    let marker = token.map_or("NULL".to_string(), marked_once);
    format!("SELECT CONNECTION_ID(), {marker}, {} LIMIT 1", crate::query::grants(f))
}

/// How long a session waits, as it opens, for an answer that has its account's grants in it.
const GRANTS_WAIT: Duration = Duration::from_secs(3);

/// The statement a session's connection reads whether the server's `performance_schema` is on
/// with, alone, when its marker was not confirmed there (a marker found there says it is on).
pub(crate) const PERFORMANCE_SCHEMA_SQL: &str = "SELECT @@GLOBAL.performance_schema LIMIT 1";

/// Whether `performance_schema` is on, from the server's answer to [`PERFORMANCE_SCHEMA_SQL`]
/// (`None`: no answer): an answer that reads as neither on nor off is not known.
pub(crate) fn performance_schema(answer: Option<&str>) -> Support {
    match answer.map(|a| a.trim().to_ascii_uppercase()).as_deref() {
        Some("1" | "ON") => Fact::Known(()),
        Some("0" | "OFF") => Fact::No(Why::FeatureOff(Feature::PerformanceSchema)),
        Some(_) | None => Fact::Unknown(Why::NotChecked),
    }
}

/// What a session's connection read of its own id as it opened ([`open`]).
#[derive(Clone, Copy, Debug)]
pub(crate) enum OwnRead {
    /// [`own_sql`]'s answer: the id, and the id the server lists the marker on.
    Marked(u64, Option<u64>),
    /// [`OWN_ID_SQL`]'s answer, after the server refused [`own_sql`].
    IdOnly(u64),
    /// Nothing read.
    Unread,
}

/// The connection's id, its confirmed marker (`token` when [`own_verdict`] confirms it) and
/// whether it is the server's own connection (`handshake`: the handshake's id, lower 32 bits),
/// from what it read (`read`): only a confirmed marker says it is (`Some(true)`); an id whose
/// lower 32 bits are not the handshake's says a proxy numbers its clients (`Some(false)`);
/// anything else is not known (`None`), as a proxy may pass the server's id on. With nothing
/// read, the handshake's id.
pub(crate) fn own_of(handshake: u32, token: String, read: OwnRead) -> (u64, Option<String>, Option<bool>) {
    let own = |confirmed: bool, id: u64| match (confirmed, low32(id) == handshake) {
        (true, _) => Some(true),
        (false, false) => Some(false),
        (false, true) => None,
    };
    match read {
        OwnRead::Marked(id, marker) => {
            let confirmed = own_verdict(handshake, id, marker);
            (id, confirmed.then_some(token), own(confirmed, id))
        }
        OwnRead::IdOnly(id) => (id, None, own(false, id)),
        OwnRead::Unread => (u64::from(handshake), None, None),
    }
}

/// Whether the session's marker was confirmed on its connection (`token`, [`own_of`]): only then
/// can a connection of its own stop its statement.
pub(crate) fn marker_of(token: Option<&str>) -> Support {
    match token {
        Some(_) => Fact::Known(()),
        None => Fact::No(Why::MarkerUnconfirmed),
    }
}

/// Whether the connection's id is shown for display only ([`DbEvent::ServerSession`]'s
/// `shown`): it read its id (`read`), the id is the handshake's (lower 32 bits), and whether it
/// is the server's own is not known (`own`, [`own_of`]: a marker not confirmed). Never with a
/// confirmed or a pooled answer.
///
/// [`DbEvent::ServerSession`]: datarig_core::driver::DbEvent::ServerSession
pub(crate) fn shown_of(own: Option<bool>, read: OwnRead) -> bool {
    own.is_none() && matches!(read, OwnRead::Marked(..) | OwnRead::IdOnly(..))
}

/// A subquery: the id of the one connection the server lists with the marker `token`, `NULL`
/// when it lists none or more than one.
pub(crate) fn marked_once(token: &str) -> String {
    format!(
        "(SELECT IF(COUNT(*) = 1, MIN(PROCESSLIST_ID), NULL) FROM performance_schema.session_account_connect_attrs \
         WHERE ATTR_NAME = '{MARKER}' AND ATTR_VALUE = '{token}')"
    )
}

/// The query that says whether the connection with the marker `token` is still on its server
/// ([`DbEvent::SessionQuery`](datarig_core::driver::DbEvent::SessionQuery)), for the same account.
pub(crate) fn marked_there(token: &str) -> String {
    format!(
        "SELECT COUNT(*) FROM performance_schema.session_account_connect_attrs \
         WHERE ATTR_NAME = '{MARKER}' AND ATTR_VALUE = '{token}'"
    )
}

/// What a MariaDB connection whose marker was not confirmed reads instead of
/// [`PERFORMANCE_SCHEMA_SQL`] alone: with it, its id, the id the server lists this very statement
/// under (`token` is in its text), and the server's time.
fn listed_sql(token: &str) -> String {
    format!(
        "SELECT @@GLOBAL.performance_schema, CONNECTION_ID(), (SELECT IF(COUNT(*) = 1, MIN(p.ID), NULL) \
         FROM information_schema.PROCESSLIST p WHERE p.INFO LIKE '%{token}%'), UNIX_TIMESTAMP() LIMIT 1"
    )
}

/// The query that says whether connection `id` is still on its MariaDB server, from what it read
/// of itself: `None` unless the server lists it under the id it was greeted with (`handshake`: no
/// proxy numbers the connections). A server gives a number again only once it was started again,
/// so the query asks for a server that has run since `now`.
fn listed_there(handshake: u32, id: u64, listed: Option<u64>, now: u64, uptime: &str) -> Option<String> {
    (listed == Some(id) && low32(id) == handshake).then(|| {
        format!(
            "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID = {id} \
             AND UNIX_TIMESTAMP() - {uptime} <= {now}"
        )
    })
}

/// Whether a session's connection is confirmed as the server's own connection `id`, from what
/// it answered to [`own_sql`]: the server lists its marker on `id` (`marker`), and `id`'s lower
/// 32 bits are the handshake's (`handshake`): no proxy gave an id of its own.
pub(crate) fn own_verdict(handshake: u32, id: u64, marker: Option<u64>) -> bool {
    marker == Some(id) && low32(id) == handshake
}

/// The statement a cancel's connection reads, before it sends anything: its own id, how many
/// connections carry the session's marker `session` and the lowest id among them, and the id
/// of the one connection carrying its own marker `side` (`NULL`: none, or more than one), as the
/// server it reached lists them.
fn side_sql(session: &str, side: &str) -> String {
    let attrs = "FROM performance_schema.session_account_connect_attrs WHERE ATTR_NAME";
    format!(
        "SELECT CONNECTION_ID(), \
         (SELECT COUNT(*) {attrs} = '{MARKER}' AND ATTR_VALUE = '{session}'), \
         (SELECT MIN(PROCESSLIST_ID) {attrs} = '{MARKER}' AND ATTR_VALUE = '{session}'), \
         {} LIMIT 1",
        marked_once(side)
    )
}

/// What a cancel's connection read with [`side_sql`]: its own id, the count and the lowest id
/// of the connections carrying the session's marker, the id of the one carrying its own.
pub(crate) type SideAnswer = (u64, u64, Option<u64>, Option<u64>);

/// Why a cancel's connection may not send the session's kill ([`side_verdict`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unconfirmed {
    /// No answer (no row).
    NoAnswer,
    /// The server lists this many connections with the session's marker, not one: none on a
    /// server the connection is not the session's, or none readable.
    Marked(u64),
    /// The session's marker is on another id than the session's.
    OtherId(Option<u64>),
    /// The server does not list the connection's own marker on its id.
    SideUnmarked,
    /// The connection's id is not the one its handshake gave: something in between answered.
    SideNotDirect,
}

/// Whether a cancel's connection whose handshake gave id `side_handshake` may send `KILL QUERY`
/// of `session_id`, from what it read ([`side_sql`]): the server it reached lists the session's
/// marker on exactly one connection, `session_id` (so it is the session's server and the id is
/// the session's, wherever the name led), and its own marker on its own id, which is the
/// handshake's (so it reached that server directly, and the kill goes where the read went).
pub(crate) fn side_verdict(
    session_id: u64,
    side_handshake: u32,
    answer: Option<SideAnswer>,
) -> Result<(), Unconfirmed> {
    let (side_id, marked, session, side) = answer.ok_or(Unconfirmed::NoAnswer)?;
    if marked != 1 {
        return Err(Unconfirmed::Marked(marked));
    }
    if session != Some(session_id) {
        return Err(Unconfirmed::OtherId(session));
    }
    if side != Some(side_id) {
        return Err(Unconfirmed::SideUnmarked);
    }
    if low32(side_id) != side_handshake {
        return Err(Unconfirmed::SideNotDirect);
    }
    Ok(())
}

/// How the session is set up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    pub(crate) role: SessionRole,
    /// The profile's policy is read-only: the session's transactions are read-only on the
    /// server.
    pub(crate) read_only: bool,
    /// The query session's `sql_select_limit` (a page and one row more), `None` for none.
    pub(crate) select_limit: Option<u64>,
    /// The query session's lock wait limit in seconds (`lock_wait_timeout` and
    /// `innodb_lock_wait_timeout`), `None` for the server's.
    pub(crate) lock_wait: Option<u64>,
    /// The session's `wait_timeout` in seconds (the server's idle limit), `None` for the
    /// server's.
    pub(crate) wait_timeout: Option<u64>,
}

/// A duration in whole seconds as the servers' settings take it: rounded up, at least one.
pub(crate) fn whole_secs(d: Duration) -> u64 {
    d.as_secs().saturating_add(u64::from(d.subsec_nanos() > 0)).max(1)
}

/// How long a lookup of the metadata session waits for a metadata lock another session holds
/// or waits for (`lock_wait_timeout`, seconds): it gives up instead of queueing.
pub(crate) const META_LOCK_WAIT: u32 = 2;

/// How long a `SELECT` of the metadata session may run, in milliseconds.
pub(crate) const META_TIMEOUT_MS: u64 = 10_000;

/// How long a `SELECT` of the monitor session may run until a tick sets its own limit, in
/// milliseconds.
pub(crate) const MONITOR_TIMEOUT_MS: u64 = 5_000;

/// The session's settings, as one `SET` (one round trip): the client character set `utf8mb4`
/// (the server's default collation for it), the session state the server reports in its OK
/// packets (the sql mode, read-only and `sql_select_limit`, the current database, the
/// isolation level), the sql mode and the isolation level assigned to themselves so the server
/// reports them at once, and by role:
///
/// * the query session: `sql_select_limit` (results stop after a page and one row more, so a
///   statement ends, and with it every metadata lock it took), and the profile's lock wait
///   limit, if any, for both kinds of locks (a metadata lock's `lock_wait_timeout`, a row lock's
///   `innodb_lock_wait_timeout`);
/// * every session: the server's idle limit, if one is given (`wait_timeout`);
/// * the metadata session: a lookup waits at most [`META_LOCK_WAIT`] seconds for a metadata
///   lock, a `SELECT` runs at most [`META_TIMEOUT_MS`], and the session is read-only (it only
///   reads the catalog);
/// * the monitor session: a metadata lock is waited for at most a second, a `SELECT` runs at
///   most [`MONITOR_TIMEOUT_MS`] until a tick sets its own limit, no `sql_select_limit` cuts a
///   list (whatever the server's default), times are in the server's system time zone (the
///   one `INNODB_TRX.trx_started` is written in, whatever the session's), and the session is
///   read-only;
/// * a read-only profile's sessions: read-only.
///
/// Each setting is named as the engine and version of `names` name it.
pub(crate) fn init_sql(names: &SessionNames, s: &Settings) -> String {
    let ro = names.read_only_var();
    let iso = names.isolation_var();
    let mut parts = vec![
        "NAMES utf8mb4".to_string(),
        format!(
            "SESSION session_track_system_variables = \
             'sql_mode,{ro},sql_select_limit,time_zone,character_set_results,character_set_connection,\
             character_set_client,{iso}'"
        ),
        "SESSION session_track_schema = ON".to_string(),
        "SESSION sql_mode = @@SESSION.sql_mode".to_string(),
        // Reported back as they are: the zone the session shows a `TIMESTAMP` in, and the
        // character sets of its text (set by `NAMES` before the reports were asked for).
        "SESSION time_zone = @@SESSION.time_zone".to_string(),
        "SESSION character_set_results = @@SESSION.character_set_results".to_string(),
        "SESSION character_set_connection = @@SESSION.character_set_connection".to_string(),
        "SESSION character_set_client = @@SESSION.character_set_client".to_string(),
        // The isolation level, reported back as it is: only a level the server reports is
        // known, as only a server that reports it says when it changes.
        format!("SESSION {iso} = @@SESSION.{iso}"),
        // Each statement outside a transaction commits on its own, whatever the server's default
        // (`init_connect`, a global `autocommit = 0`): the session follows the flag from here.
        "SESSION autocommit = 1".to_string(),
    ];
    if let Some(n) = s.select_limit {
        parts.push(format!("SESSION sql_select_limit = {n}"));
    }
    if let Some(n) = s.lock_wait.filter(|_| s.role == SessionRole::Query) {
        parts.push(format!("SESSION lock_wait_timeout = {n}"));
        parts.push(format!("SESSION innodb_lock_wait_timeout = {n}"));
    }
    if let Some(n) = s.wait_timeout {
        parts.push(format!("SESSION wait_timeout = {n}"));
    }
    if s.role == SessionRole::Meta {
        parts.push(format!("SESSION lock_wait_timeout = {META_LOCK_WAIT}"));
        parts.push(names.family().statement_timeout(META_TIMEOUT_MS));
        // `SHOW CREATE …` quotes every name, whatever the server's default.
        parts.push("SESSION sql_quote_show_create = 1".to_string());
    }
    if s.role == SessionRole::Monitor {
        parts.push("SESSION lock_wait_timeout = 1".to_string());
        parts.push(names.family().statement_timeout(MONITOR_TIMEOUT_MS));
        parts.push("SESSION sql_select_limit = 18446744073709551615".to_string());
        parts.push("SESSION time_zone = 'SYSTEM'".to_string());
    }
    if s.read_only || matches!(s.role, SessionRole::Meta | SessionRole::Monitor) {
        parts.push(format!("SESSION {ro} = ON"));
    }
    format!("SET {}", parts.join(", "))
}

/// What a statement that ran code of the server's may have changed in the session without
/// reporting it, asked in one statement: the sql mode, the time zone and the character sets
/// (the client's last).
pub(crate) const ASK_VALUES: &str = "SELECT @@SESSION.sql_mode, @@SESSION.time_zone, \
     IFNULL(@@SESSION.character_set_results, ''), @@SESSION.character_set_connection, \
     @@SESSION.character_set_client";

/// What a statement that may have set the session's client character set without the server
/// reporting it ([`may_set_client_charset`]) asks it with.
pub(crate) const ASK_CLIENT_CHARSET: &str = "SELECT @@SESSION.character_set_client";

/// Whether statement `sql` may set the session's client character set: a `SET` (its first word,
/// also inside an executable comment `/*! … */` or `/*M! … */`) that names `NAMES`, `CHARACTER
/// SET`, `CHARSET` or `character_set_client`, in any case or form. The session asks the set after
/// one when the server did not report it ([`Tracked::client_reported`]); any other statement
/// sends nothing more (a read keeps what `FOUND_ROWS()`, `ROW_COUNT()` and the diagnostics say
/// of it). Code of the server's (`CALL`, `EXECUTE`) is asked about on its own (`query`'s
/// `runs_server_code`).
pub(crate) fn may_set_client_charset(sql: &str) -> bool {
    let lower = sql.to_ascii_lowercase();
    leading_word(&lower) == "set" && ["names", "charset", "character"].iter().any(|w| lower.contains(w))
}

/// The first word of statement `sql` past blanks, comments and the opening of an executable
/// comment (`/*!`, `/*M!`, with its version), as written.
fn leading_word(sql: &str) -> &str {
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if let Some(r) =
            rest.strip_prefix("/*!").or_else(|| rest.strip_prefix("/*M!").or_else(|| rest.strip_prefix("/*m!")))
        {
            rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |(_, after)| after);
        } else if rest.starts_with('#')
            || (rest.starts_with("--") && rest[2..].starts_with(|c: char| c.is_whitespace()))
        {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
        } else {
            break;
        }
    }
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
    &rest[..end]
}

/// The statement a read-only session holds its mode with after each statement of the user's
/// text, its read-only named as `names` says: it sets the session's read-only on again (and with
/// it the next transaction's), only when it is on. When it is not, the server refuses the value
/// and the statement fails.
pub(crate) fn hold_read_only(names: &SessionNames) -> String {
    let ro = names.read_only_var();
    format!("SET SESSION {ro} = IF(@@SESSION.{ro} = 1, 'ON', 'not on')")
}

/// What [`ASK_VALUES`] answers: the sql mode, the time zone, and the character sets of the
/// results, the connection and the client.
pub(crate) type AskedValues = (String, String, String, String, String);

/// What the server reported of the session (its session state tracking), as far as the driver
/// follows it; `None`: not reported yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tracked {
    pub(crate) sql_mode: Option<String>,
    pub(crate) read_only: Option<bool>,
    /// The read-only value as the server reported it (its own spelling), for the message when
    /// the session is not read-only.
    pub(crate) read_only_reported: Option<String>,
    pub(crate) select_limit: Option<String>,
    /// The current database (`USE`, `COM_INIT_DB`); `Some("")` for none.
    pub(crate) schema: Option<String>,
    /// `time_zone`.
    pub(crate) time_zone: Option<String>,
    /// `character_set_results` and `character_set_connection` (`utf8mb4`, which `SET NAMES`
    /// at connect sets, until the server reports another).
    pub(crate) results_charset: Option<String>,
    pub(crate) connection_charset: Option<String>,
    /// `character_set_client`: the set the server reads the session's text in (`utf8mb4`, which
    /// `SET NAMES` at connect sets, until the server reports another). Not one the lexer reads
    /// as the server does, or not known ([`Tracked::mode`]): the text is not read.
    pub(crate) client_charset: Option<String>,
    /// Whether the last OK packet [`Tracked::update`] took reported `character_set_client`.
    pub(crate) client_reported: bool,
    /// The next transaction has settings of its own, or may have, which the server does not
    /// report: a statement set them, or may have, since a transaction last started or ended
    /// (`query::sets_next_transaction`). A read of the app's own outside a transaction would
    /// use them up, so it is refused while this holds. Cleared only when a transaction starts
    /// or ends (a statement in autocommit may use them up too, which is not known).
    pub(crate) next_once: bool,
    /// `transaction_isolation` (`tx_isolation`), the session's level.
    pub(crate) isolation: Option<String>,
    /// The session's level may have changed without a report: code of the server's ran (`CALL`,
    /// `EXECUTE`, an executable comment). Only the server's next report of the level clears it;
    /// a transaction's end does not.
    pub(crate) isolation_lost: bool,
    /// The level of the transaction open on the session, fixed when it started (the next
    /// transaction's level then, [`Tracked::next_isolation`]; `Some(None)`: not known);
    /// `None` while none is open. A change of the session's level meanwhile is the next
    /// transaction's, not this one's.
    pub(crate) isolation_active: Option<Option<Isolation>>,
    /// Whether the session runs with autocommit once it is set up (its start-up statements
    /// may turn it off), from the status flags of the last statement that set it up; `None`:
    /// not seen.
    pub(crate) autocommit: Option<bool>,
}

impl Tracked {
    /// What a session set up as the app sets it up reports first: nothing but its client
    /// character set, `utf8mb4`.
    #[cfg(test)]
    pub(crate) fn utf8() -> Self {
        Tracked { client_charset: Some("utf8mb4".into()), ..Tracked::default() }
    }

    /// Take what the last OK packet of `conn` reports.
    pub(crate) fn update(&mut self, conn: &Conn) {
        self.client_reported = false;
        let Some(ok) = conn.last_ok_packet() else { return };
        let Ok(changes) = ok.session_state_info() else { return };
        for change in changes {
            let Ok(change) = change.decode() else { continue };
            match change {
                SessionStateChange::SystemVariables(vars) => {
                    for v in vars {
                        let (name, value) = (v.name_str().to_ascii_lowercase(), v.value_str().into_owned());
                        match name.as_str() {
                            "sql_mode" => self.sql_mode = Some(value),
                            "transaction_read_only" | "tx_read_only" => {
                                self.read_only = Some(on(&value));
                                self.read_only_reported = Some(value);
                            }
                            "sql_select_limit" => self.select_limit = Some(value),
                            "time_zone" => self.time_zone = Some(value),
                            "character_set_results" => self.results_charset = Some(value),
                            "character_set_connection" => self.connection_charset = Some(value),
                            "character_set_client" => {
                                self.client_charset = Some(value);
                                self.client_reported = true;
                            }
                            "transaction_isolation" | "tx_isolation" => {
                                self.isolation = Some(value);
                                self.isolation_lost = false;
                            }
                            _ => {}
                        }
                    }
                }
                SessionStateChange::Schema(s) => self.schema = Some(s.as_str().into_owned()),
                _ => {}
            }
        }
    }

    /// What the session's values are read in: its time zone and the character set of its
    /// results' text (that of the connection when that one is not `utf8mb4`; `binary` for no
    /// conversion, `character_set_results = NULL`). `None` until the server reported all three:
    /// values it never said are not known.
    pub(crate) fn values(&self) -> Option<SessionValues> {
        let named = |cs: &str| match cs {
            "" | "NULL" => "binary".to_string(),
            cs => cs.to_string(),
        };
        let results = named(self.results_charset.as_deref()?);
        let connection = named(self.connection_charset.as_deref()?);
        let charset = if results == "utf8mb4" && connection != "utf8mb4" { connection } else { results };
        Some(SessionValues { time_zone: self.time_zone.clone()?, charset })
    }

    /// The level reads run in now: the open transaction's ([`Tracked::isolation_active`]),
    /// else the next transaction's ([`Tracked::next_isolation`]); `None` when not known.
    pub(crate) fn isolation(&self) -> Option<Isolation> {
        match self.isolation_active {
            Some(active) => active,
            None => self.next_isolation(),
        }
    }

    /// The level the session's next transaction runs in: the session's as the server reported
    /// it, `None` when it did not, when the next one has settings of its own, or may have
    /// ([`Tracked::next_once`]), or when code of the server's may have changed it since
    /// ([`Tracked::isolation_lost`]).
    pub(crate) fn next_isolation(&self) -> Option<Isolation> {
        if self.next_once || self.isolation_lost {
            return None;
        }
        Isolation::from_name(self.isolation.as_deref()?)
    }

    /// A transaction started on the session: it runs in the next transaction's level, which a
    /// `SET TRANSACTION` without `SESSION` set for it alone.
    pub(crate) fn transaction_began(&mut self) {
        self.isolation_active = Some(self.next_isolation());
    }

    /// The transaction open on the session ended: the next one runs in the session's level.
    pub(crate) fn transaction_ended(&mut self) {
        self.isolation_active = None;
    }

    /// Code of the server's ran (`open`: a transaction is open after it): the session's level
    /// and the open transaction's (which the code may have ended and started again) are not
    /// known until the server reports the session's level again.
    pub(crate) fn isolation_after_code(&mut self, open: bool) {
        self.isolation_lost = true;
        if open {
            self.isolation_active = Some(None);
        }
    }

    /// What [`ASK_VALUES`] answered.
    pub(crate) fn set_asked(&mut self, (mode, zone, results, connection, client): AskedValues) {
        self.sql_mode = Some(mode);
        self.time_zone = Some(zone);
        self.results_charset = Some(results);
        self.connection_charset = Some(connection);
        self.client_charset = Some(client);
    }

    /// The session's values are not known any more: reported as [`SessionValues::UNKNOWN`], which
    /// no copy takes for a fixed time zone or for UTF-8.
    pub(crate) fn forget_values(&mut self) {
        let unknown = || Some(SessionValues::UNKNOWN.to_string());
        (self.time_zone, self.results_charset, self.connection_charset) = (unknown(), unknown(), unknown());
        self.client_charset = unknown();
    }

    /// The mode the session's text is read in, on a server that reads dollar quotes as
    /// `dollar_quotes` says ([`crate::engine::dollar_quotes`]).
    pub(crate) fn mode(&self, dollar_quotes: DollarQuotes) -> MySqlMode {
        let flags: Vec<&str> = self.sql_mode.as_deref().unwrap_or("").split(',').map(str::trim).collect();
        MySqlMode {
            ansi_quotes: flags.contains(&"ANSI_QUOTES"),
            no_backslash_escapes: flags.contains(&"NO_BACKSLASH_ESCAPES"),
            dollar_quotes,
            // Only a reported `IGNORE_SPACE` counts: unknown reads as off, which refuses more.
            ignore_space: flags.contains(&"IGNORE_SPACE"),
            // Only a reported set the lexer reads as the server does counts: unknown is foreign.
            foreign_charset: !self.client_charset.as_deref().is_some_and(reads_as_lexed),
            // Only a reported one counts: unknown is taken to store the next number.
            no_auto_value_on_zero: flags.contains(&"NO_AUTO_VALUE_ON_ZERO"),
        }
    }
}

/// A boolean setting's value as the server reports it (`ON`, `1`).
fn on(value: &str) -> bool {
    value.eq_ignore_ascii_case("on") || value == "1"
}

/// What [`ask_read_only`] answered, as the server wrote it: the session's read-only, and for
/// the message only, the server's `super_read_only` (`None` on MariaDB, which has none) and
/// `innodb_read_only`.
pub(crate) type ReadOnlyAsked = (Option<String>, Option<String>, Option<String>);

/// The statement that asks whether the session is read-only, with the server's own read-only
/// settings for the message. Only the session's counts: a server whose own settings refuse
/// writes may still pass them on to another (a reader that forwards writes to its writer).
/// Each named as `names` says.
pub(crate) fn ask_read_only(names: &SessionNames) -> String {
    let ro = names.read_only_var();
    let super_ro = match names.family().super_read_only() {
        Some(var) => format!("CAST(@@GLOBAL.{var} AS CHAR)"),
        None => "NULL".to_string(),
    };
    format!("SELECT CAST(@@SESSION.{ro} AS CHAR), {super_ro}, CAST(@@GLOBAL.innodb_read_only AS CHAR)")
}

/// The statement a session whose server did not report its sql mode, its values or (when it
/// is read-only) its read-only asks them with, once it is set up: the sql mode, the session's
/// read-only (named as `names` says), the time zone and the character sets.
pub(crate) fn ask_unreported(names: &SessionNames) -> String {
    let ro = names.read_only_var();
    format!(
        "SELECT @@SESSION.sql_mode, CAST(@@SESSION.{ro} AS CHAR), @@SESSION.time_zone, \
         IFNULL(@@SESSION.character_set_results, ''), @@SESSION.character_set_connection, \
         @@SESSION.character_set_client"
    )
}

/// Why the session is not read-only, with the values the server reported and answered.
pub(crate) fn not_read_only(
    names: &SessionNames,
    reported: Option<&str>,
    (session, super_ro, innodb_ro): &ReadOnlyAsked,
) -> String {
    let ro = names.read_only_var();
    let v = |v: Option<&str>| v.unwrap_or("NULL").to_string();
    let mut asked = vec![format!("{ro} {}", v(session.as_deref()))];
    if let Some(var) = names.family().super_read_only() {
        asked.push(format!("{var} {}", v(super_ro.as_deref())));
    }
    asked.push(format!("innodb_read_only {}", v(innodb_ro.as_deref())));
    format!(
        "the server did not make the session read-only (reported {ro}: {}; asked: {})",
        reported.unwrap_or("none"),
        asked.join(", ")
    )
}

/// Whether the session on `conn` is read-only: on when the server reported it on, else as the
/// server answers [`ask_read_only`] (which `tracked` then keeps). Confirmed when it is;
/// otherwise unconfirmed with what the server reported and answered ([`not_read_only`]).
async fn confirm_read_only(
    conn: &mut Conn,
    names: &SessionNames,
    tracked: &mut Tracked,
) -> Result<ReadOnlyProof, DbError> {
    if tracked.read_only == Some(true) {
        return Ok(ReadOnlyProof::Confirmed);
    }
    let asked: Option<ReadOnlyAsked> = conn.query_first(ask_read_only(names)).await.map_err(|e| my_error(&e))?;
    let asked = asked.unwrap_or_default();
    tracked.read_only = Some(asked.0.as_deref().is_some_and(on));
    if tracked.read_only == Some(true) {
        return Ok(ReadOnlyProof::Confirmed);
    }
    Ok(ReadOnlyProof::Unconfirmed(not_read_only(names, tracked.read_only_reported.as_deref(), &asked)))
}

/// A connection that is ready for the session.
pub(crate) struct Opened {
    pub(crate) conn: Conn,
    pub(crate) wire: Wire,
    /// How its traffic goes.
    pub(crate) encryption: Encryption,
    /// What the server's greeting said.
    pub(crate) greeting: Greeting,
    /// What the server is, as this connection found it (from the same greeting).
    pub(crate) facts: Arc<ServerFacts>,
    pub(crate) tracked: Tracked,
    /// The connection's id on the server (what `KILL QUERY` names): `CONNECTION_ID()`, else the
    /// handshake's when that could not be read.
    pub(crate) id: u64,
    /// A metadata or monitor session whose read-only the server did not keep: what it reported
    /// and answered ([`not_read_only`]). Such a session opens anyway, as it sends only the app's
    /// own fixed reads.
    pub(crate) read_only_unconfirmed: Option<String>,
    /// The connection's marker ([`MARKER`]), when the server confirmed it on `id`
    /// ([`own_verdict`]); `None`: not confirmed, and the session is never cancelled from a
    /// connection of its own.
    pub(crate) token: Option<String>,
    /// Whether the connection is the server's own ([`own_of`]): `Some(true)` only from a
    /// confirmed marker, `Some(false)` when `CONNECTION_ID()` is not the handshake's id (lower 32
    /// bits); `None`: not known.
    pub(crate) own: Option<bool>,
    /// Whether `id` is shown for display only ([`shown_of`]).
    pub(crate) shown: bool,
    /// The query that says whether this connection is still on its server
    /// ([`DbEvent::SessionQuery`](datarig_core::driver::DbEvent::SessionQuery)): by the marker, which no
    /// other connection ever has, or [`listed_there`]; `None`: it cannot be told apart.
    pub(crate) there: Option<String>,
    /// The account's grants as the session opened ([`crate::query::grants`]): `None` when they are not known, and for
    /// a session that writes nothing, which does not ask.
    pub(crate) grants: Option<String>,
}

/// Open a connection to `target` over a stream of `route` with `opts`, check the server's
/// version, read its own version line, which names its engine ([`crate::engine::confirm`]:
/// before any other statement, so a session whose line confirms no engine ran nothing else)
/// and set the session up ([`init_sql`]); the session's
/// read-only is checked with the server. A failure says whether it is about the password
/// (`true`: a prompt can help).
///
/// A query session then runs its start-up statements (`session_sql`, each alone and in order,
/// [`datarig_core::driver::ConnectOptions::session_sql`]) before the read-only check, which so
/// also catches one that turned read-only off; a statement the server refuses fails the open
/// ([`DbError::SessionSql`]). When whether the server reads dollar quotes is not known, a
/// start-up statement that could open one fails the open before the session is set up, with
/// [`DbError::DollarQuotesUnknown`] as its error.
///
/// The connection carries a marker of its own ([`MARKER`]), and reads its id and where the
/// server lists the marker in one statement last ([`own_sql`]); a failure of that read leaves
/// the session unconfirmed ([`Opened::token`]), never fails the open. When the server refused
/// it, the id is read alone ([`OWN_ID_SQL`]), so a proxy that numbers its clients is still told
/// apart; a connection lost on that read fails the open. When the marker was not confirmed,
/// whether `performance_schema` is on is read last, alone ([`PERFORMANCE_SCHEMA_SQL`]).
///
/// A query session that may write reads its account's grants with its id ([`own_and_grants_sql`]). Nothing more can be
/// asked on a connection that gives no answer to that: another one is opened, which does not ask for them.
pub(crate) async fn open(
    route: &Route,
    opts: Opts,
    settings: Settings,
    session_sql: &[String],
) -> Result<Opened, (DbError, bool)> {
    let writes = settings.role == SessionRole::Query && !settings.read_only;
    for grants in [writes, false] {
        if let Some(opened) = open_once(route, opts.clone(), settings, session_sql, grants).await? {
            return Ok(opened);
        }
    }
    Err((DbError::NoAnswer(GRANTS_WAIT), false))
}

/// [`open`], its account's grants read when `grants`; `None`: no answer to that.
async fn open_once(
    route: &Route,
    opts: Opts,
    settings: Settings,
    session_sql: &[String],
    grants: bool,
) -> Result<Option<Opened>, (DbError, bool)> {
    let token = token();
    let opts = marked(&opts, &token);
    let stream = route.dial(DIAL_TIMEOUT).await.map_err(|e| (e, false))?;
    let (wire, conn, encryption) = login(route, stream, opts).await;
    let mut conn = conn.map_err(|e| connect_error(&e))?;
    let greeting = crate::engine::greeting(&conn);
    if let Err(e) = greeting.check() {
        quit(conn).await;
        return Err((e, false));
    }
    // The server's own version line is read before anything that depends on the engine runs:
    // the settings, the read-only check, the start-up statements. A line that confirms no
    // engine closes the session.
    let report = match crate::engine::confirm(&mut conn, &greeting).await {
        Ok(report) => report,
        Err(e) => {
            quit(conn).await;
            return Err((e, false));
        }
    };
    // How the session reads dollar quotes, as its server's facts say (how the session reaches
    // the server plays no part in it).
    let facts = crate::engine::facts(&greeting, &report, None);
    let dollar_quotes = crate::engine::dollar_quotes(&facts);
    // On which engines' rules its statements are judged.
    let judged = facts.judged();
    // The profile's plan took each start-up statement as one of the family's (the engine was not
    // known then: a statement either engine takes). Now that the server has said which engine
    // it is, one the plan took that this engine's own lists do not (both where its reports
    // disagree) fails the open before anything is sent. What the plan refuses is the plan's.
    let dialect = crate::engine::dialect(&greeting, Tracked::default().mode(dollar_quotes));
    let here = Classifier::new(Language::Sql(dialect)).judged_on(judged);
    for (index, sql) in session_sql.iter().enumerate() {
        let refused = match (Classifier::session_set(here.language(), sql), here.session_set_here(sql)) {
            (Ok(_), Err(problem)) => Some(DbError::StartupRefused(problem)),
            (Ok(planned), Ok(set)) if settings.read_only && planned.read_only().is_ok() => {
                set.read_only().err().map(DbError::StartupReadOnly)
            }
            _ => None,
        };
        if let Some(error) = refused {
            quit(conn).await;
            return Err((DbError::SessionSql { index, statement: sql.clone(), error: Box::new(error) }, false));
        }
    }
    // Start-up statements are user text: when whether the server reads dollar quotes is not
    // known, one that could open a dollar quote is sent in no reading, and nothing else of the
    // session's set-up runs.
    let opener = session_sql.iter().enumerate().find(|(_, sql)| {
        dollar_quotes == DollarQuotes::NotKnown && datarig_core::sql::lexer::mysql::has_dollar_opener(sql)
    });
    if let Some((index, sql)) = opener {
        quit(conn).await;
        let error =
            DbError::SessionSql { index, statement: sql.clone(), error: Box::new(DbError::DollarQuotesUnknown) };
        return Err((error, false));
    }
    // Nor, where MariaDB may run them, one that holds the characters of MariaDB's own executable
    // comment (`/*M!`), as any other text the user wrote.
    let maria = facts.engine().spec().risk.refuses_m_bang(judged);
    let m_bang =
        session_sql.iter().enumerate().find(|(_, sql)| maria && datarig_core::sql::lexer::mysql::has_m_bang(sql));
    if let Some((index, sql)) = m_bang {
        quit(conn).await;
        let error = DbError::SessionSql { index, statement: sql.clone(), error: Box::new(DbError::CommentUnsupported) };
        return Err((error, false));
    }
    // The names of the session's settings: the server's, as its version line says.
    let names = SessionNames::of(&facts);
    let mut tracked = Tracked::default();
    let set = conn.query_drop(init_sql(&names, &settings)).await;
    set.map_err(|e| (my_error(&e), false))?;
    tracked.update(&conn);
    // A read-only profile's start-up statements run only on a session confirmed read-only: on a
    // server that does not keep the setting they would otherwise run writable before the
    // refusal below.
    // Only what the server reports counts after them: an answer now says nothing about a
    // statement that turns it off unreported, which the check below asks again.
    if settings.role == SessionRole::Query && settings.read_only && !session_sql.is_empty() {
        let reported = tracked.read_only;
        let proof = confirm_read_only(&mut conn, &names, &mut tracked).await.map_err(|e| (e, false))?;
        tracked.read_only = reported;
        // Only a session that opens without a word runs them.
        let refused = match facts.engine().spec().session.read_only_open(settings.role, proof) {
            OpenVerdict::Open => None,
            OpenVerdict::Refused(detail) | OpenVerdict::OpenUnconfirmed(detail) => Some(detail),
            OpenVerdict::OpenPerTransaction => Some(READ_ONLY_NOT_PROVEN.to_string()),
        };
        if let Some(detail) = refused {
            quit(conn).await;
            return Err((DbError::Connection(Fault::other(detail)), false));
        }
    }
    for (index, sql) in session_sql.iter().enumerate() {
        if let Err(e) = conn.query_drop(sql.as_str()).await {
            let error = DbError::SessionSql { index, statement: sql.clone(), error: Box::new(my_error(&e)) };
            quit(conn).await;
            return Err((error, false));
        }
        tracked.update(&conn);
        // One that may have set the client's character set unreported: asked below.
        if !tracked.client_reported && may_set_client_charset(sql) {
            tracked.client_charset = None;
        }
        // Settings for the next transaction only, which the server does not report.
        let dialect = crate::engine::dialect(&greeting, tracked.mode(dollar_quotes));
        if crate::query::sets_next_transaction(sql, dialect, judged) != crate::query::SetsNext::No {
            tracked.next_once = true;
        }
    }
    tracked.autocommit = conn
        .last_ok_packet()
        .map(|p| p.status_flags().contains(mysql_async::consts::StatusFlags::SERVER_STATUS_AUTOCOMMIT));
    // A read-only profile's start-up statements are text of the user's: the session holds its
    // mode after them as after any other ([`hold_read_only`]), or does not open. When it cannot,
    // its read-only is not known: the check below asks the server, and says what it answered.
    let mut held = true;
    if settings.role == SessionRole::Query && settings.read_only && !session_sql.is_empty() {
        match conn.query_drop(hold_read_only(&names)).await {
            Ok(()) => tracked.update(&conn),
            Err(e) if e.is_fatal() => {
                quit(conn).await;
                return Err((my_error(&e), false));
            }
            Err(_) => {
                held = false;
                tracked.read_only = None;
            }
        }
    }
    let read_only = settings.read_only || matches!(settings.role, SessionRole::Meta | SessionRole::Monitor);
    // A server (or a proxy in front of it) that did not report them is asked.
    if tracked.sql_mode.is_none()
        || tracked.values().is_none()
        || tracked.client_charset.is_none()
        || (read_only && tracked.read_only.is_none())
    {
        let row: Option<(String, String, String, String, String, String)> =
            conn.query_first(ask_unreported(&names)).await.map_err(|e| (my_error(&e), false))?;
        if let Some((mode, ro, zone, results, connection, client)) = row {
            tracked.sql_mode = Some(mode);
            tracked.read_only = Some(on(&ro));
            tracked.time_zone = Some(zone);
            tracked.results_charset = Some(results);
            tracked.connection_charset = Some(connection);
            tracked.client_charset = Some(client);
        }
    }
    // What the server reported is not trusted to say no: a value that is missing or not on is
    // asked on the connection itself, and only the answer decides, by the engine's rules for
    // the session's role (a query session the server did not make read-only is refused; a
    // metadata or monitor session opens and says what the server answered).
    let mut read_only_unconfirmed = None;
    if read_only {
        let proof = confirm_read_only(&mut conn, &names, &mut tracked).await.map_err(|e| (e, false))?;
        let refused = match facts.engine().spec().session.read_only_open(settings.role, proof) {
            OpenVerdict::Open => None,
            OpenVerdict::OpenUnconfirmed(detail) => {
                read_only_unconfirmed = Some(detail);
                None
            }
            OpenVerdict::Refused(detail) => Some(detail),
            // Nothing here makes each transaction read-only instead.
            OpenVerdict::OpenPerTransaction => Some(READ_ONLY_NOT_PROVEN.to_string()),
        };
        if let Some(detail) = refused {
            quit(conn).await;
            return Err((DbError::Connection(Fault::other(detail)), false));
        }
    }
    // Not held, whatever the server answered: not read-only.
    if !held {
        quit(conn).await;
        return Err((DbError::ReadOnlyLost, false));
    }
    // The handshake has the id's lower 32 bits: MySQL's ids have no more, MariaDB's may.
    let handshake = conn.id();
    let (read, grants) = match grants {
        true => match read_own_and_grants(&mut conn, &token, names.family()).await {
            Ok(Some(read)) => read,
            Ok(None) => return Ok(None),
            Err(e) => return Err((my_error(&e), false)),
        },
        false => (read_own(&mut conn, &token).await.map_err(|e| (my_error(&e), false))?, None),
    };
    let (id, token, own) = own_of(handshake, token, read);
    let shown = shown_of(own, read);
    // The marker confirmed on the session's id was read in `performance_schema`, so it is on;
    // else it is read alone, and a failed read leaves it not known and nothing else changed.
    let mut there = token.as_deref().map(marked_there);
    // A connection a proxy numbers is not looked for by its number.
    let uptime = greeting.family().uptime().filter(|_| own != Some(false));
    let performance_schema = match (&token, uptime) {
        (Some(_), _) => Fact::Known(()),
        // MariaDB, where it is off unless it was turned on: with the same read, how the session can be
        // found by its number.
        (None, Some(uptime)) => {
            let sql = listed_sql(&self::token());
            match conn.query_first::<mysql_async::Row, _>(sql).await {
                // Each value on its own: something in between may answer with other ones.
                Ok(Some(row)) => {
                    let number = |i: usize| row.get_opt::<Option<u64>, _>(i).and_then(Result::ok).flatten();
                    if let (Some(id), Some(now)) = (number(1), number(3)) {
                        there = listed_there(handshake, id, number(2), now, uptime);
                    }
                    let answer = row.get_opt::<Option<String>, _>(0).and_then(Result::ok).flatten();
                    self::performance_schema(answer.as_deref())
                }
                Err(e) if e.is_fatal() => return Err((my_error(&e), false)),
                Ok(None) | Err(_) => Fact::Unknown(Why::NotChecked),
            }
        }
        // Read as a value that may be `NULL` (a proxy may answer so): a plain `String` would not
        // read one.
        (None, None) => match conn.query_first::<Option<String>, _>(PERFORMANCE_SCHEMA_SQL).await {
            Ok(answer) => self::performance_schema(answer.flatten().as_deref()),
            // The connection is gone: the open fails here, not at the session's first statement.
            Err(e) if e.is_fatal() => return Err((my_error(&e), false)),
            Err(_) => Fact::Unknown(Why::NotChecked),
        },
    };
    let marker = marker_of(token.as_deref());
    let facts = crate::engine::opened_facts(&greeting, &report, own, performance_schema, marker);
    Ok(Some(Opened {
        conn,
        wire,
        encryption,
        greeting,
        facts,
        tracked,
        id,
        read_only_unconfirmed,
        token,
        own,
        shown,
        there,
        grants,
    }))
}

/// What the connection, marked with `token`, reads of its own id. The error: the connection is gone.
async fn read_own(conn: &mut Conn, token: &str) -> Result<OwnRead, mysql_async::Error> {
    Ok(match conn.query_first::<(u64, Option<u64>), _>(own_sql(token)).await {
        Ok(Some((id, marker))) => OwnRead::Marked(id, marker),
        // The server refused the marker lookup: the id alone still says whether it is the
        // handshake's.
        Err(mysql_async::Error::Server(_)) => match conn.query_first::<u64, _>(OWN_ID_SQL).await {
            Ok(Some(id)) => OwnRead::IdOnly(id),
            // The connection is gone: the open fails here, not at the session's first statement.
            Err(e) if e.is_fatal() => return Err(e),
            Ok(None) | Err(_) => OwnRead::Unread,
        },
        Ok(None) | Err(_) => OwnRead::Unread,
    })
}

/// [`read_own`] with the account's grants: without the marker where the server refuses its lookup, and without the
/// grants, which then are not known, where it refuses these. `None`: no answer, or the connection ended on it.
async fn read_own_and_grants(
    conn: &mut Conn,
    token: &str,
    f: &dyn Family,
) -> Result<Option<(OwnRead, Option<String>)>, mysql_async::Error> {
    for marker in [Some(token), None] {
        let ask = own_and_grants_sql(marker, f);
        let row = match tokio::time::timeout(GRANTS_WAIT, conn.query_first::<mysql_async::Row, _>(ask)).await {
            Ok(Ok(row)) => row,
            Ok(Err(e)) if !e.is_fatal() => continue,
            Ok(Err(_)) | Err(_) => return Ok(None),
        };
        // Each value on its own: something in between may answer with other ones.
        let number = |i| row.as_ref().and_then(|r| r.get_opt::<Option<u64>, _>(i)).and_then(Result::ok).flatten();
        let read = match (number(0), marker) {
            (Some(id), Some(_)) => OwnRead::Marked(id, number(1)),
            (Some(id), None) => OwnRead::IdOnly(id),
            (None, _) => OwnRead::Unread,
        };
        let grants = row.as_ref().and_then(|r| r.get_opt::<Option<String>, _>(2)).and_then(Result::ok).flatten();
        return Ok(Some((read, grants)));
    }
    Ok(Some((read_own(conn, token).await?, None)))
}

/// The handshake and login over `stream` of `route`, through a [`Wire`]: encrypted as the
/// route's TLS says (the wire carries TLS from the SSLRequest on, [`Wire::encrypt`]). How its
/// traffic went, once logged in.
pub(crate) async fn login(
    route: &Route,
    stream: BoxedStream,
    opts: Opts,
) -> (Wire, Result<Conn, mysql_async::Error>, Encryption) {
    let (wire, stream) = Wire::new(stream);
    let outcome: Arc<std::sync::Mutex<Option<Encryption>>> = Arc::default();
    let tls = route.tls.connector.clone().map(|connector| {
        let (wire, outcome) = (wire.clone(), outcome.clone());
        StreamTls {
            required: route.tls.required,
            password_ok: route.tls.password_ok,
            upgrade: Box::new(move |stream| -> UpgradeFuture {
                Box::pin(async move {
                    let encryption = wire.encrypt(&connector).await?;
                    if let Ok(mut o) = outcome.lock() {
                        *o = Some(encryption);
                    }
                    Ok(stream)
                })
            }),
        }
    });
    let conn = Conn::connect_with_stream_tls(opts, Box::new(stream), tls).await;
    let encryption = outcome.lock().ok().and_then(|o| *o).unwrap_or(Encryption::Plain);
    (wire, conn, encryption)
}

/// How long closing a connection waits for the server to take its `COM_QUIT`.
const QUIT_WAIT: Duration = Duration::from_secs(2);

/// Close `conn` (`COM_QUIT`), waiting at most [`QUIT_WAIT`]: a stalled stream does not keep the
/// task.
pub(crate) async fn quit(conn: Conn) {
    let _ = tokio::time::timeout(QUIT_WAIT, conn.disconnect()).await;
}

/// A failure while the connection opens, and whether it is about the password.
pub(crate) fn connect_error(e: &mysql_async::Error) -> (DbError, bool) {
    match e {
        // ER_ACCESS_DENIED_ERROR: a wrong or missing password (or user), or an account that
        // requires TLS.
        mysql_async::Error::Server(s) if s.code == 1045 => {
            (DbError::AccessDenied(format!("ERROR {} ({}): {}", s.code, s.state, s.message)), true)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::PublicKeyRetrievalDisabled) => {
            (DbError::KeyRetrievalRefused, false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::NoClientSslFlagFromServer) => {
            (DbError::Tls(TlsProblem::Unsupported), false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::PasswordOverUnverifiedTls) => {
            (DbError::Tls(TlsProblem::PasswordUnverified), false)
        }
        // A TLS alert while logging in (a server that refuses the client certificate says so
        // after a TLS 1.3 handshake, on the first read).
        mysql_async::Error::Io(mysql_async::IoError::Io(io)) if datarig_tls::problem_in_io(io, "").is_some() => {
            (DbError::Tls(datarig_tls::problem_in_io(io, "").expect("checked")), false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::PasswordTooLongForKey { max }) => {
            (DbError::PasswordTooLong { max: *max }, false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::InvalidServerPublicKey) => {
            (DbError::ServerKeyInvalid, false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::UnknownAuthPlugin { name }) => {
            (DbError::AuthUnsupported(name.clone()), false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::CleartextPluginDisabled) => {
            (DbError::AuthUnsupported("mysql_clear_password".to_string()), false)
        }
        mysql_async::Error::Driver(mysql_async::DriverError::MysqlOldPasswordDisabled) => {
            (DbError::AuthUnsupported("mysql_old_password".to_string()), false)
        }
        _ => (my_error(e), false),
    }
}

/// ER_SECURE_TRANSPORT_REQUIRED: the server takes encrypted connections only.
const SECURE_TRANSPORT_REQUIRED: u16 = 3159;

/// ER_LOCK_WAIT_TIMEOUT: a statement waited for a lock past the session's limit (a row lock's
/// `innodb_lock_wait_timeout`, a metadata lock's `lock_wait_timeout`). `NOWAIT` fails with an
/// error of its own.
const LOCK_WAIT_TIMEOUT: u16 = 1205;

/// ER_LOCK_NOWAIT: a statement that does not wait for locks (`NOWAIT`) found one another
/// session holds.
const LOCK_NOWAIT: u16 = 3572;

/// ER_CLIENT_INTERACTION_TIMEOUT: the server closed a session idle past its `wait_timeout`
/// (MySQL 8.0.24 and later say so before they close it).
const CLIENT_INTERACTION_TIMEOUT: u16 = 4031;

/// The server's error `code` as the MySQL client shows it (`ERROR 1146 (42S02): Table 'shop.x'
/// doesn't exist`): a lock wait past the limit, a lock not waited for and a close for being idle
/// as what they are,
/// anything else as the server's message.
pub(crate) fn server_error(code: u16, state: &str, message: &str) -> DbError {
    let text = format!("ERROR {code} ({state}): {message}");
    match code {
        LOCK_WAIT_TIMEOUT => DbError::LockTimeout(text),
        LOCK_NOWAIT => DbError::LockBusy(text),
        CLIENT_INTERACTION_TIMEOUT => DbError::IdleSessionTimeout(text),
        _ => DbError::Server(text.into()),
    }
}

/// A client error as a [`DbError`]: the server's own message as the MySQL client shows it
/// (`ERROR 1146 (42S02): Table 'shop.x' doesn't exist`), a closed connection, else a fault
/// (an io error's kind, the whole text as its detail).
pub(crate) fn my_error(e: &mysql_async::Error) -> DbError {
    match e {
        mysql_async::Error::Server(s) if s.code == SECURE_TRANSPORT_REQUIRED => DbError::TlsRequired,
        mysql_async::Error::Server(s) => server_error(s.code, &s.state, &s.message),
        mysql_async::Error::Driver(mysql_async::DriverError::ConnectionClosed) => DbError::Closed,
        // The TLS handshake's failure.
        mysql_async::Error::Io(mysql_async::IoError::Io(io)) if handshake_problem(io).is_some() => {
            DbError::Tls(handshake_problem(io).expect("checked"))
        }
        mysql_async::Error::Io(mysql_async::IoError::Io(io)) => match io.kind() {
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe => DbError::Closed,
            _ => DbError::Connection(io_fault(io)),
        },
        e => DbError::Connection(Fault::new(FaultKind::Other, e.to_string())),
    }
}

/// The problem of a failed TLS handshake an io error carries ([`TlsFailed`]). A TLS error of a
/// connection that is up (a broken record) is the connection's failure, not the handshake's.
fn handshake_problem(io: &std::io::Error) -> Option<TlsProblem> {
    io.get_ref().and_then(|e| e.downcast_ref::<TlsFailed>()).map(|TlsFailed(p)| p.clone())
}

/// How long asking the server whether a stopped statement is still there may take.
const STILL_THERE_WAIT: Duration = Duration::from_secs(5);

/// ER_KILL_DENIED_ERROR: the statement is not the user's to kill.
const KILL_DENIED: u16 = 1095;

/// How often a refused kill is sent, and how long after the one before: the statement may run
/// as another account only for a moment (a `SQL SECURITY DEFINER` function called for every
/// row), and be the user's own again at the next try. Such a statement was seen refusing up to
/// 5 tries in a row, 100 ms apart; one inside a definer procedure refuses every one, and is cut
/// some 0.7 s later than at the first.
const KILL_TRIES: u32 = 8;
const KILL_RETRY: Duration = Duration::from_millis(100);

/// What became of the last `KILL QUERY` sent for the session's statement since the session
/// last cleared it ([`Killer::clear`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kill {
    /// None was answered.
    None,
    /// The server took it (then): the statement stops at its next check. Its rollback may
    /// take long, and say nothing meanwhile.
    Taken(Instant),
    /// It did not take: the statement runs on.
    Failed(KillFailure),
}

/// Why a kill did not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KillFailure {
    /// The server refused it (its error code): MySQL does when the statement runs as another
    /// account (inside a `SQL SECURITY DEFINER` routine, it is its definer's).
    Refused(u16),
    /// It could not be sent: the connection to send it on did not open in time.
    NotSent,
    /// It was sent and got no answer within [`KILL_TIMEOUT`]: whether it took is not known, and
    /// it may still be carried out.
    NotAnswered,
}

/// A kill of the running statement sent that never got its answer within [`KILL_TIMEOUT`]
/// ([`KillFailure::NotAnswered`]).
pub(crate) fn kill_not_answered() -> CancelFailure {
    CancelFailure::NotAnswered(KILL_TIMEOUT)
}

/// A kill sent again that never got its answer within [`KILL_TIMEOUT`] while its statement
/// answered ([`Gate::close`]): it may still be carried out on whatever the connection runs next.
pub(crate) fn kill_pending() -> CancelFailure {
    CancelFailure::StopPending(KILL_TIMEOUT)
}

/// What a kill sent again while a request waits ([`Killer::try_again`]) is sent under: open while
/// the request waits, closed by its owner once the statement answered. Each kill is sent under
/// its lock, only while it is open; closing takes the lock first, so it waits for a kill being
/// sent to be answered. No kill is sent for a statement that answered, and none sent while it
/// ran reaches the session's next statement: MySQL drops a `KILL QUERY` that finds the
/// connection idle, and the next statement is sent only once the gate is closed.
pub(crate) struct Gate {
    open: AtomicBool,
    /// A kill was written and its answer has not come (yet, or ever: given up on). One given up
    /// on stays so: a kill sent after it and answered does not say the first was.
    unanswered: AtomicBool,
    sending: tokio::sync::Mutex<()>,
}

impl Gate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Gate {
            open: AtomicBool::new(true),
            unanswered: AtomicBool::new(false),
            sending: tokio::sync::Mutex::new(()),
        })
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// The statement answered: no kill is sent for it any more. A kill being sent is waited for
    /// first, as long as one may take ([`KILL_TIMEOUT`]); with none, closing waits for nothing.
    /// `false`: one was sent and never answered (the server stalls, or the kill was given up
    /// on). It may still be carried out at any time, on whatever the session runs then: the
    /// session's connection is not to run anything any more.
    pub(crate) async fn close(&self) -> bool {
        self.quiet(|| self.open.store(false, Ordering::SeqCst)).await
    }

    /// Do `then` once no kill is being sent under the gate (one being sent is waited for as
    /// [`Gate::close`] does); `false`: one was sent and never answered.
    async fn quiet(&self, then: impl FnOnce()) -> bool {
        let sending = tokio::time::timeout(KILL_TIMEOUT, self.sending.lock()).await;
        then();
        sending.is_ok() && !self.unanswered.load(Ordering::SeqCst)
    }
}

/// The wire of a cancel's connection ([`Killer::side`]), kept for [`cut`].
type Held = std::sync::Mutex<Option<Wire>>;

/// Cut the wire `held` keeps, once its connection is done with (quit, failed or given up on): a
/// connection dropped unquit closes itself on a task of its own, which nothing would time on a
/// stalled route; on a cut wire it ends at once.
fn cut(held: &Held) {
    if let Some(wire) = held.lock().ok().and_then(|mut h| h.take()) {
        wire.cut();
    }
}

/// What a cancel needs: a connection of its own over the session's route, as the session's
/// user, that runs `KILL QUERY` of the session's connection id. It stops the statement the
/// session runs, never the session itself. The route's name may lead to another server than
/// the session's (a balanced name, a proxy), where the id is another session's: the kill (and
/// the read of whether the statement is still there) is sent only once the server that
/// connection reached confirmed, in the same connection, that the session's marker is on that
/// id and on no other, and that the connection's own marker is on its own id, the handshake's
/// ([`side_verdict`]). Not confirmed (the session's own marker was never confirmed, the
/// `performance_schema` is off or not readable, the marker was not recorded (the server's limits
/// on connection attributes), the connections are seen as from different client addresses, a
/// proxy, or on MariaDB an id past 2147483647, which its `PROCESSLIST_ID` there, a signed `INT`,
/// cannot hold): nothing is sent, and the kill is
/// [`KillFailure::NotSent`] for [`DbError::CancelUnconfirmed`]. A proxy that passes markers
/// through and shares the server's connections among its clients cannot be told apart this
/// way. What became of the kill is kept for the session ([`Kill`]), which does not read on
/// after one that did not take.
#[derive(Clone)]
pub(crate) struct Killer {
    route: Route,
    opts: Opts,
    id: u64,
    /// The session's marker, when the server confirmed it on `id` ([`Opened::token`]); `None`:
    /// no kill is ever sent.
    token: Option<Arc<str>>,
    kill: Arc<watch::Sender<Kill>>,
    /// What the user's kills are sent under ([`Killer::kill_query_if`]), for the session's whole
    /// life: it is never closed, the session waits on it whenever its statement ends
    /// ([`Killer::idle`]).
    sent: Arc<Gate>,
    /// Why the last kill that could not be sent was not (the dial, the login, the server's
    /// connection failing, or no answer in time).
    unsent: Arc<std::sync::Mutex<Option<DbError>>>,
}

impl Killer {
    /// The server's id of the session (its connection id).
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// The killer of connection `id`, whose confirmed marker is `token` (`None`: none, or not
    /// confirmed: it never sends a kill).
    pub(crate) fn new(route: Route, opts: Opts, id: u64, token: Option<String>) -> Self {
        Self {
            route,
            opts,
            id,
            token: token.filter(|t| is_token(t)).map(Arc::from),
            kill: Arc::new(watch::Sender::new(Kill::None)),
            sent: Gate::new(),
            unsent: Arc::default(),
        }
    }

    /// The session's statement is no longer on its way nor running: `busy` (what the user's kills
    /// ask before they are sent) is cleared once no kill is being sent (or one took as long as a
    /// kill may), so none is sent for it any more, and none sent for it reaches what the session
    /// runs next. `false`: one was sent and never answered (the statement ended meanwhile, or the
    /// kill was given up on): it may still be carried out at any time, on whatever the session
    /// runs then, and the session's connection is not to run anything any more.
    pub(crate) async fn idle(&self, busy: &AtomicBool) -> bool {
        self.sent.quiet(|| busy.store(false, Ordering::SeqCst)).await
    }

    /// A kill that could not be sent, with why ([`KillFailure::NotSent`]).
    pub(crate) fn not_sent(&self) -> CancelFailure {
        let why = self.unsent.lock().ok().and_then(|w| w.clone());
        CancelFailure::NotSent(Box::new(why.unwrap_or(DbError::NoAnswer(KILL_TIMEOUT))))
    }

    /// A connection of the cancel's own, logged in with a marker of its own (returned too). Its
    /// wire is kept in `held` for [`cut`], once the caller is done with it.
    async fn side(&self, held: &Held) -> Result<(Conn, String), DbError> {
        let token = token();
        let stream = self.route.dial(DIAL_TIMEOUT).await?;
        let (wire, conn, _) = login(&self.route, stream, marked(&self.opts, &token)).await;
        if let Ok(mut h) = held.lock() {
            *h = Some(wire);
        }
        let conn = conn.map_err(|e| connect_error(&e).0)?;
        Ok((conn, token))
    }

    /// Whether the server `conn` reached confirms that the session's id is the session's and
    /// that `conn` reached it directly ([`side_verdict`]); `conn` carries the marker `side`.
    /// Why not otherwise: [`DbError::CancelUnconfirmed`], or the connection's failure.
    async fn confirm(&self, conn: &mut Conn, side: &str) -> Result<(), DbError> {
        let Some(session) = self.token.as_deref() else { return Err(DbError::CancelUnconfirmed) };
        let answer = match conn.query_first::<SideAnswer, _>(side_sql(session, side)).await {
            Ok(answer) => answer,
            Err(mysql_async::Error::Server(_)) => None,
            Err(e) => return Err(my_error(&e)),
        };
        side_verdict(self.id, conn.id(), answer).map_err(|_| DbError::CancelUnconfirmed)
    }

    /// Ask the server to stop what the session runs. What became of it is kept ([`Kill`]).
    pub(crate) async fn kill_query(&self) {
        self.kill_query_if(|| true).await;
    }

    /// [`Killer::kill_query`], if `still` holds once the connection to send it on is open (the
    /// login can take a while, through a tunnel most: by then the statement may have ended and
    /// another run begun, which the kill must not stop). What became of it is kept only while
    /// `still` holds: it says nothing about the statement of another run. A refusal is tried
    /// again a few times first ([`KILL_TRIES`]). Each try is asked and sent under the session's
    /// gate ([`Killer::idle`]): `still` is asked again while the session cannot end its statement,
    /// and an answer that never comes is known to the session.
    pub(crate) async fn kill_query_if(&self, still: impl Fn() -> bool) {
        self.send_kill(still, false).await;
    }

    /// [`Killer::kill_query_if`]; `only_taken`: what became of it is kept only if the server
    /// took it.
    async fn send_kill(&self, still: impl Fn() -> bool, only_taken: bool) {
        // The server's last answer, kept past the time limit: a slow route that got a refusal
        // (or the kill taken) before it ran out says so, never that nothing was sent.
        let answered = std::sync::Mutex::new(None);
        // Why it could not be sent, when it could not.
        let unsent = std::sync::Mutex::new(None);
        // A kill was written and its answer has not come: one given up on was sent.
        let written = AtomicBool::new(false);
        let why = |e: DbError| {
            if let Ok(mut w) = unsent.lock() {
                *w = Some(e);
            }
        };
        let held = Held::default();
        let kill = async {
            // Never confirmed: nothing to dial for.
            if self.token.is_none() {
                why(DbError::CancelUnconfirmed);
                return None;
            }
            let (mut conn, side) = self.side(&held).await.map_err(&why).ok()?;
            if let Err(e) = self.confirm(&mut conn, &side).await {
                why(e);
                quit(conn).await;
                return None;
            }
            let mut sent = None;
            for n in 0..KILL_TRIES {
                if n > 0 {
                    tokio::time::sleep(KILL_RETRY).await;
                }
                let _sending = self.sent.sending.lock().await;
                if !still() {
                    break;
                }
                // Set until the answer comes: a kill given up on halfway stays so.
                let before = self.sent.unanswered.swap(true, Ordering::SeqCst);
                written.store(true, Ordering::SeqCst);
                let answer = conn.query_drop(format!("KILL QUERY {}", self.id)).await;
                written.store(false, Ordering::SeqCst);
                self.sent.unanswered.store(before, Ordering::SeqCst);
                let kill = match answer {
                    Ok(()) => Kill::Taken(Instant::now()),
                    Err(mysql_async::Error::Server(e)) => Kill::Failed(KillFailure::Refused(e.code)),
                    Err(e) => {
                        why(my_error(&e));
                        Kill::Failed(KillFailure::NotSent)
                    }
                };
                if let Ok(mut a) = answered.lock() {
                    *a = Some(kill);
                }
                sent = Some(kill);
                if kill != Kill::Failed(KillFailure::Refused(KILL_DENIED)) {
                    break;
                }
            }
            quit(conn).await;
            Some(sent)
        };
        let ran = tokio::time::timeout(KILL_TIMEOUT, kill).await;
        cut(&held);
        let kill = match ran {
            // Not sent: the statement it was for ended.
            Ok(Some(None)) => return,
            Ok(Some(Some(kill))) => kill,
            // A kill written and not answered may still be carried out, whatever an earlier try
            // got: said so, not the earlier answer.
            Err(_) if written.load(Ordering::SeqCst) => Kill::Failed(KillFailure::NotAnswered),
            Ok(None) | Err(_) => answered.lock().ok().and_then(|a| *a).unwrap_or(Kill::Failed(KillFailure::NotSent)),
        };
        if !only_taken || matches!(kill, Kill::Taken(_)) {
            if kill == Kill::Failed(KillFailure::NotSent)
                && let Ok(mut w) = self.unsent.lock()
            {
                *w = Some(unsent.lock().ok().and_then(|w| w.clone()).unwrap_or(DbError::NoAnswer(KILL_TIMEOUT)));
            }
            self.record(kill, still);
        }
    }

    /// Send the kill again, on a task of its own, after the server refused it: kept only if the
    /// server takes it now (a statement that ran as another account only for a moment), never a
    /// worse answer. It is sent only while `gate` is open, under its lock ([`Gate`]), and only
    /// once the server confirmed it as the first one is ([`Killer`]).
    pub(crate) fn try_again(&self, gate: &Arc<Gate>) {
        if self.token.is_none() {
            return;
        }
        let (killer, gate) = (self.clone(), gate.clone());
        tokio::spawn(async move {
            let held = Held::default();
            let again = async {
                let (mut conn, side) = killer.side(&held).await.ok()?;
                if gate.is_open() {
                    let _sending = gate.sending.lock().await;
                    // Confirmed under the lock, right before the kill: another one sent meanwhile
                    // may have taken its time.
                    if gate.is_open() && killer.confirm(&mut conn, &side).await.is_ok() {
                        // Set until the answer comes: a kill given up on halfway stays so.
                        let before = gate.unanswered.swap(true, Ordering::SeqCst);
                        let taken = conn.query_drop(format!("KILL QUERY {}", killer.id)).await.is_ok();
                        gate.unanswered.store(before, Ordering::SeqCst);
                        if taken {
                            killer.record(Kill::Taken(Instant::now()), || gate.is_open());
                        }
                    }
                }
                quit(conn).await;
                Some(())
            };
            let _ = tokio::time::timeout(KILL_TIMEOUT, again).await;
            cut(&held);
        });
    }

    /// Keep `kill` if `still` holds, asked under the lock [`Killer::clear`] takes too: a run
    /// that begins (and clears) between the two never gets the kill of the one before.
    pub(crate) fn record(&self, kill: Kill, still: impl Fn() -> bool) {
        self.kill.send_if_modified(|k| {
            let keep = still();
            if keep {
                *k = kill;
            }
            keep
        });
    }

    /// Whether the server still has the session's connection running a statement, asked on a
    /// connection of its own (a user sees their own threads): `false` when it does not, does
    /// not answer within [`STILL_THERE_WAIT`], or cannot confirm the id as the session's
    /// ([`Killer`]).
    pub(crate) async fn still_there(&self) -> bool {
        if self.token.is_none() {
            return false;
        }
        let held = Held::default();
        let ask = async {
            let (mut conn, side) = self.side(&held).await.ok()?;
            if self.confirm(&mut conn, &side).await.is_err() {
                quit(conn).await;
                return Some(false);
            }
            let sql = format!(
                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID = {} AND COMMAND = 'Query'",
                self.id
            );
            let n: Option<u64> = conn.query_first(sql).await.ok()?;
            quit(conn).await;
            Some(n == Some(1))
        };
        let there = matches!(tokio::time::timeout(STILL_THERE_WAIT, ask).await, Ok(Some(true)));
        cut(&held);
        there
    }

    /// Forget what became of the kills sent so far: a new run, or a kill of the session's own,
    /// begins.
    pub(crate) fn clear(&self) {
        self.kill.send_replace(Kill::None);
    }

    /// What became of the last kill, and of the ones that follow.
    pub(crate) fn watch(&self) -> watch::Receiver<Kill> {
        self.kill.subscribe()
    }

    /// Resolves once a kill did not take, with why.
    pub(crate) async fn refused(&self) -> KillFailure {
        let mut kills = self.watch();
        match kills.wait_for(|k| matches!(k, Kill::Failed(_))).await.map(|k| *k) {
            Ok(Kill::Failed(f)) => f,
            _ => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests;
