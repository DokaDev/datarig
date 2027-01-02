//! Opening sessions and test connections: profile -> `tokio_postgres::Config` and its TLS
//! ([`PgTls`]), auth error detection, error text. A session with a dialer
//! (`ConnectOptions::dialer`, a tunnel) reaches the server through a stream the dialer opens to
//! the profile's host and port (`Config::connect_raw`), and so do its cancel requests
//! (`CancelToken::cancel_query_raw`), each with the session's TLS.

use crate::link::Link;
use crate::meta::meta_loop;
use crate::monitor::monitor_loop;
use crate::query::query_loop;
use crate::route::{Cancel, Route, route};
use crate::tls::{PgTls, TlsError};
use datarig_core::driver::{
    CancelMark, Canceller, Capabilities, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PingError, PingInfo,
    ServerMessage, Session, SessionRole, SessionStatement,
};
use datarig_core::engine::{EngineId, OpenVerdict, ReadOnlyProof};
use datarig_core::fault::{Fault, FaultKind};
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::dsn::option_name;
use datarig_core::tls::{TlsProblem, TlsSettings};
use datarig_core::transport::DialerRef;
use futures::future::BoxFuture;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use tokio_postgres::config::{Host, SslNegotiation};
use tokio_postgres::error::{ErrorPosition, SqlState};
use tokio_postgres::{Client, Config, SimpleQueryMessage};

pub struct PgDriver;

/// Upper bound for opening a session's connection.
pub(crate) const CONNECT_GUARD: Duration = Duration::from_secs(30);

/// Cancels the query session's statement: flags the request for the session, which stops a run
/// of several statements before its next one, and asks the server to cancel what runs now.
struct PgCanceller(Mutex<Option<Cancel>>, Arc<CancelMark>);

impl Canceller for PgCanceller {
    fn cancel(&self, run: u64) {
        // Not started yet: the session answers it cancelled when its turn comes.
        if !self.1.ask(run) {
            return;
        }
        let cancel = self.0.lock().ok().and_then(|g| g.clone());
        if let Some(cancel) = cancel {
            // Bound now to the request it is asked during; one that cannot be sent closes the
            // session, which says so (`Link::guard`).
            let request = cancel.unsent.request();
            let mark = self.1.clone();
            tokio::spawn(async move { cancel.ask(request, move || mark.stands(run)).await });
        }
    }
}

impl Driver for PgDriver {
    fn capabilities(&self) -> Capabilities {
        crate::engine::CAPABILITIES
    }

    fn engines(&self) -> &'static [EngineId] {
        crate::engine::ENGINES
    }

    fn connect(
        &self,
        cfg: &ConnectionConfig,
        role: SessionRole,
        opts: ConnectOptions,
        events: UnboundedSender<DbEvent>,
    ) -> Session {
        let (tx, rx) = unbounded_channel();
        let canceller = Arc::new(PgCanceller(Mutex::new(None), Arc::new(CancelMark::default())));
        let cfg = cfg.clone();
        // A monitor session reads the whole server from the profile's own database and sends
        // nothing before its probe: no context, limits or start-up statements.
        let opts = match role {
            SessionRole::Monitor => ConnectOptions {
                context: Default::default(),
                lock_wait: None,
                server_idle: None,
                session_sql: Vec::new(),
                ..opts
            },
            SessionRole::Meta | SessionRole::Query => opts,
        };
        let c2 = canceller.clone();
        tokio::spawn(async move {
            match pg_config(&cfg) {
                Err(error) => {
                    let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
                }
                Ok((mut pgcfg, tls)) => {
                    pgcfg.application_name(&opts.application_name);
                    if let Some(db) = &opts.context.database {
                        pgcfg.dbname(db);
                    }
                    let (pgcfg, plain) = startup(pgcfg, role, &opts);
                    let route = match opts.dialer.clone().map(|d| route(&pgcfg, d)).transpose() {
                        Ok(route) => route,
                        Err(error) => {
                            let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
                            return;
                        }
                    };
                    run_session(pgcfg, plain, tls, route, role, opts, events, rx, c2).await
                }
            }
        });
        Session::new(self.capabilities(), role, tx, canceller)
    }

    fn ping(
        &self,
        cfg: &ConnectionConfig,
        timeout: Duration,
        dialer: Option<DialerRef>,
    ) -> BoxFuture<'static, Result<PingInfo, PingError>> {
        let cfg = pg_config(cfg);
        Box::pin(async move {
            let (mut pgcfg, tls) = cfg.map_err(PingError::Failed)?;
            pgcfg.connect_timeout(timeout);
            let route = dialer.map(|d| route(&pgcfg, d)).transpose().map_err(PingError::Failed)?;
            let start = Instant::now();
            let attempt = async {
                let (client, _, _, _) = open(&pgcfg, &tls, route.as_ref()).await.map_err(|(e, _)| e)?;
                let row = client.query_typed_one("SHOW server_version", &[]).await.map_err(|e| db_error(&e))?;
                Ok::<_, DbError>(row.get::<_, String>(0))
            };
            match tokio::time::timeout(timeout, attempt).await {
                Ok(Ok(server_version)) => {
                    let identity = crate::engine::identity(&server_version);
                    Ok(PingInfo { server_version, latency: start.elapsed(), encryption: tls.encryption(), identity })
                }
                Ok(Err(e)) => Err(PingError::Failed(e)),
                Err(_) => Err(PingError::Timeout(timeout)),
            }
        })
    }
}

/// The profile's connection settings and its TLS. The TLS settings are datarig's own
/// (`ConnectionConfig::tls`): a DSN's TLS parameters are read there and left out of what
/// tokio-postgres parses. A connection to Unix sockets only is never encrypted (PostgreSQL has
/// no TLS on them; libpq ignores `sslmode` there too): only settings that cannot be read are an
/// error there. A server named by its address alone (`hostaddr`, no `host`) has the certificate
/// checked against that address, as the tunnel's route does. `sslnegotiation=direct` (a
/// handshake without the SSLRequest) is not supported.
fn pg_config(c: &ConnectionConfig) -> Result<(Config, PgTls), DbError> {
    if c.misread_address() {
        return Err(DbError::Settings(datarig_core::profile::misread_fault(c)));
    }
    let settings = c.tls();
    let mut cfg = if let Some(dsn) = &c.dsn {
        Config::from_str(&without_tls_params(dsn)).map_err(|e| {
            DbError::Settings(Fault::other(format!("the connection string: {}", unreadable(dsn, &chain(&e)))))
        })?
    } else {
        let mut cfg = Config::new();
        cfg.host(&c.host).port(c.port).user(&c.user).dbname(&c.database);
        if !c.password.is_empty() {
            cfg.password(&c.password);
        }
        cfg
    };
    if cfg.get_ssl_negotiation() == SslNegotiation::Direct {
        let why = "sslnegotiation=direct is not supported: TLS starts with an SSLRequest";
        return Err(DbError::Settings(Fault::other(why)));
    }
    let sockets_only = !cfg.get_hosts().is_empty()
        && cfg.get_hostaddrs().is_empty()
        && cfg.get_hosts().iter().all(|h| !matches!(h, Host::Tcp(_)));
    let tls = match (sockets_only, settings) {
        (_, Err(e @ (TlsProblem::UnknownMode(_) | TlsProblem::DsnUnreadable))) => return Err(DbError::Tls(e)),
        (true, _) => PgTls::new(TlsSettings::plain()),
        (false, settings) => PgTls::new(settings.map_err(DbError::Tls)?),
    };
    if cfg.get_hosts().is_empty() {
        for addr in cfg.get_hostaddrs().to_vec() {
            cfg.host(addr.to_string());
        }
    }
    cfg.ssl_mode(tls.ssl_mode());
    cfg.application_name("datarig").connect_timeout(Duration::from_secs(5));
    Ok((cfg, tls))
}

/// The TLS parameters a DSN may carry (datarig reads them itself).
const TLS_PARAMS: [&str; 4] = ["sslmode", "sslrootcert", "sslcert", "sslkey"];

/// A DSN without its TLS parameters, otherwise as written: a URL's query pairs (also of a URL
/// with several hosts), a `key=value` string's pairs.
fn without_tls_params(text: &str) -> String {
    use datarig_core::profile::dsn;
    if dsn::is_url(text) {
        let Some((head, query)) = text.trim().split_once('?') else { return text.to_string() };
        let decoded = |k: &str| dsn::url_params(k).and_then(|p| p.into_iter().next()).map(|(k, _)| k);
        let kept: Vec<&str> = query
            .split('&')
            .filter(|pair| {
                let key = pair.split_once('=').map_or(*pair, |(k, _)| k);
                !decoded(&format!("?{key}")).is_some_and(|k| TLS_PARAMS.contains(&k.as_str()))
            })
            .collect();
        return if kept.is_empty() { head.to_string() } else { format!("{head}?{}", kept.join("&")) };
    }
    let Some(pairs) = dsn::conninfo(text) else { return text.to_string() };
    let mut out = text.to_string();
    for p in pairs.iter().rev() {
        if TLS_PARAMS.contains(&p.key.as_str()) {
            out.replace_range(p.span.clone(), "");
        } else if let Some(names) = trimmed(&p.value).filter(|_| p.key == "host") {
            let quoted = names.replace('\\', r"\\").replace('\'', r"\'");
            out.replace_range(p.span.clone(), &format!("host='{quoted}'"));
        }
    }
    out
}

/// The servers of `host='a, b'` without the blanks around them, with which the library would look them up.
/// `None`: there are none. The folder of a socket keeps those at its end.
fn trimmed(hosts: &str) -> Option<String> {
    let one = |h: &str| match h.trim_start() {
        folder if folder.starts_with('/') => folder.to_string(),
        name => name.trim_end().to_string(),
    };
    let names = hosts.split(',').map(one).collect::<Vec<_>>().join(",");
    (names != hosts).then_some(names)
}

/// The startup setting that makes every transaction of the session read-only unless it asks
/// for `READ WRITE` (which the app refuses under a read-only policy). As a startup option it is
/// also what `RESET` and `DISCARD ALL` go back to. It goes after any options of a DSN, so it
/// wins over one that says otherwise. It is a second layer: the query session makes each of its
/// transactions `READ ONLY` itself, which holds even when a pooler drops or refuses the option
/// or a statement turns the default off.
const READ_ONLY_OPTION: &str = "-c default_transaction_read_only=on";

/// The session's connection settings with the startup options the app adds to `cfg`, and, when
/// it adds any, the settings without them (a DSN's own options kept): what the session connects
/// with once more when a connection pooler refused them ([`options_refused`]). A read-only
/// profile's query and metadata sessions are read-only by default ([`READ_ONLY_OPTION`]); a
/// session in a schema of its own has that schema as its search path. A monitor session adds
/// none: each of its reads and actions is a `READ ONLY` transaction of its own, and it runs
/// nothing else.
fn startup(mut cfg: Config, role: SessionRole, opts: &ConnectOptions) -> (Config, Option<Config>) {
    let plain = cfg.clone();
    if opts.read_only && role != SessionRole::Monitor {
        read_only(&mut cfg);
    }
    if let Some(schema) = &opts.context.schema {
        add_option(&mut cfg, &format!("-c search_path={}", option_escape(&search_path(schema))));
    }
    let added = cfg.get_options() != plain.get_options();
    (cfg, added.then_some(plain))
}

/// Whether a connect failed because a connection pooler refused the startup `options`
/// parameter, as PgBouncer does unless `ignore_startup_parameters` lists it: SQLSTATE `08P01`
/// (`code`) with the words `message` of either of its versions, "unsupported startup parameter
/// in options: <name>" (a setting in it the pooler neither tracks nor ignores) or "unsupported
/// startup parameter: options" (one that does not read `options` at all). Nothing else: a
/// failure for a password, a database or anything the server says is the session's own.
fn options_refused(code: &SqlState, message: &str) -> bool {
    *code == SqlState::PROTOCOL_VIOLATION
        && (message.starts_with("unsupported startup parameter in options: ")
            || message == "unsupported startup parameter: options")
}

fn read_only(cfg: &mut Config) {
    add_option(cfg, READ_ONLY_OPTION);
}

/// Add a startup option after the ones the config has (a later `-c` of the same setting wins).
fn add_option(cfg: &mut Config, option: &str) {
    let options = match cfg.get_options().map(str::trim) {
        Some(o) if !o.is_empty() => format!("{o} {option}"),
        _ => option.to_string(),
    };
    cfg.options(options);
}

/// The `search_path` value of a session in `schema`: that schema, quoted as an identifier,
/// then `public`, or `"public"` alone when that is
/// the schema. `pg_catalog` stays implicitly first (a schema of the context never shadows a
/// built-in, which the classifier's and the re-run allowlist's checks rely on; a `SET
/// search_path` of the user's can still list one first) and `pg_temp` keeps its implicit place.
pub(crate) fn search_path(schema: &str) -> String {
    let quoted = format!("\"{}\"", schema.replace('"', "\"\""));
    if schema == "public" { quoted } else { format!("{quoted}, public") }
}

/// What a session whose server dropped the startup option sends first in each transaction: the path for that transaction only, so nothing is left on a connection a
/// pooler hands to another client. A utility statement: it takes no snapshot, so `SET
/// TRANSACTION` still works after it.
pub(crate) fn set_local_path(schema: &str) -> String {
    format!("SET LOCAL search_path TO {}", search_path(schema))
}

/// `value` as one word of the startup `options` string: the server splits it at white space
/// and takes a backslash as "the next character literally".
pub(crate) fn option_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if c == '\\' || c.is_whitespace() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Where a session in a context of its own works: its database, the schemas of its path that
/// exist, and, when the server dropped the startup option, the statement that sets the path in
/// each transaction ([`set_local_path`]).
struct Placed {
    database: String,
    schemas: Vec<String>,
    per_transaction: Option<String>,
}

/// Check that a session in `schema` has it as its search path, and say where it works. The
/// startup option sets it (so `RESET search_path` and `DISCARD ALL` return to it). A pooler may
/// drop startup options: then nothing is set for the session (behind a transaction pooler a
/// session setting stays on a server connection other clients get, and later transactions may
/// land on one without it); the query session sets it in each transaction instead, and where
/// it works is asked in such a transaction (one more round trip, on this path only).
///
/// The option applied only when the path is the one asked for **and** the client set it
/// (`pg_settings.source` is `client`): a pooled connection may carry the same value
/// from another client's `set_config(…, false)` (`session`), and a database's or role's default
/// may equal it (`database`, `user`); neither is this session's, so both take the path per
/// transaction. Asked in the same query (no round trip more).
async fn apply_context(client: &Client, schema: Option<&str>) -> Result<Placed, DbError> {
    let ask = "SELECT pg_catalog.current_setting('search_path'), pg_catalog.current_database()::pg_catalog.text, \
               pg_catalog.current_schemas(false)::pg_catalog.text[], \
               (SELECT s.source FROM pg_catalog.pg_settings s WHERE s.name OPERATOR(pg_catalog.=) 'search_path')";
    let row = client.query_typed_one(ask, &[]).await.map_err(|e| db_error(&e))?;
    let placed = Placed { database: row.get(1), schemas: row.get(2), per_transaction: None };
    let applied = |s: &str| {
        row.get::<_, String>(0) == search_path(s) && row.get::<_, Option<String>>(3).as_deref() == Some("client")
    };
    let Some(schema) = schema.filter(|s| !applied(s)) else { return Ok(placed) };
    let set = set_local_path(schema);
    // One simple query is one implicit transaction: the `SET LOCAL` ends with it.
    let text = format!(
        "{set}; SELECT pg_catalog.current_database()::pg_catalog.text; \
         SELECT pg_catalog.unnest(pg_catalog.current_schemas(false))::pg_catalog.text"
    );
    let msgs = client.simple_query(&text).await.map_err(|e| db_error(&e))?;
    let (mut done, mut database, mut schemas) = (0, None, Vec::new());
    for m in msgs {
        match m {
            SimpleQueryMessage::CommandComplete(_) => done += 1,
            SimpleQueryMessage::Row(r) if done == 1 => database = r.get(0).map(str::to_string),
            SimpleQueryMessage::Row(r) => schemas.extend(r.get(0).map(str::to_string)),
            _ => {}
        }
    }
    Ok(Placed { database: database.unwrap_or(placed.database), schemas, per_transaction: Some(set) })
}

/// A duration as a PostgreSQL setting in milliseconds takes it (at most what an `int` holds).
fn millis(d: Duration) -> u128 {
    d.as_millis().clamp(1, i32::MAX as u128)
}

/// `lock_timeout` for one transaction (gone at its end, so nothing stays on a pooled server
/// connection).
fn set_local_lock_timeout(wait: Duration) -> String {
    format!("SET LOCAL lock_timeout = {}", millis(wait))
}

/// Whether start-up statement `sql` sets the lock wait limit (`lock_timeout`).
fn sets_lock_wait(sql: &str) -> bool {
    datarig_core::sql::risk::session_set::session_set_pg(sql)
        .is_ok_and(|set| set.settings.iter().any(|(name, _)| name == "lock_timeout"))
}

/// Set the session's lock wait limit (`lock_wait`) and the server's idle limit
/// (`idle_session_timeout`, from version 14 on) for the session, in one round trip, only on a
/// direct connection: the server process the session talks to is the one whose id came in the
/// startup's `BackendKeyData` (a pooler sends an id of its own, and its server connections are
/// shared). Whether the connection is direct, `None` when the check failed (the caller takes
/// that as not: the limit then goes in each transaction, which holds either way, and the idle
/// limit is not set).
pub(crate) async fn apply_limits(
    client: &Client,
    lock_wait: Option<Duration>,
    server_idle: Option<Duration>,
) -> Option<bool> {
    let pid = client.backend_key_pid();
    let set = |name: &str, d: Option<Duration>, also: &str| match d {
        Some(d) => format!("CASE WHEN d.direct{also} THEN pg_catalog.set_config('{name}', '{}', false) END", millis(d)),
        None => "NULL".to_string(),
    };
    let ask = format!(
        "SELECT d.direct, {}, {} FROM (SELECT pg_catalog.pg_backend_pid() OPERATOR(pg_catalog.=) {pid} AS direct) d",
        set("lock_timeout", lock_wait, ""),
        set(
            "idle_session_timeout",
            server_idle,
            " AND pg_catalog.current_setting('server_version_num')::int OPERATOR(pg_catalog.>=) 140000"
        ),
    );
    match client.simple_query(&ask).await {
        Ok(msgs) => Some(msgs.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t")))),
        Err(_) => None,
    }
}

/// The statements a query session starts with ([`ConnectOptions::session_sql`]): on a direct
/// connection each sent alone, for the session, in order; behind a pooler (`direct` false: not
/// known to be direct) none is set for the session, which would stay on a server connection
/// other clients share. There each one's `SET LOCAL` form goes first in every transaction
/// instead: returned (with the indexes of those that have none, which are not sent), each tried
/// once now in a transaction of its own (one simple query of two statements, which ends with
/// it), so a value the server refuses fails the connect here too. One that changes who the
/// session is ([`SessionStatement::identity`]) cannot hold there: the connect fails before any
/// is sent ([`DbError::PooledIdentity`]). A statement the server refuses fails the connect
/// ([`DbError::SessionSql`]); the connection then closes with the task.
async fn start_up(
    client: &Client,
    sql: &[SessionStatement],
    direct: bool,
) -> Result<Option<(Vec<String>, Vec<usize>)>, DbError> {
    let failed = |index: usize, s: &SessionStatement, e: &tokio_postgres::Error| DbError::SessionSql {
        index,
        statement: s.sql.clone(),
        error: Box::new(db_error(e)),
    };
    if sql.is_empty() {
        return Ok(None);
    }
    if direct {
        for (i, s) in sql.iter().enumerate() {
            client.simple_query(&s.sql).await.map_err(|e| failed(i, s, &e))?;
        }
        return Ok(None);
    }
    if let Some((index, s)) = sql.iter().enumerate().find(|(_, s)| s.identity) {
        return Err(DbError::SessionSql { index, statement: s.sql.clone(), error: Box::new(DbError::PooledIdentity) });
    }
    let (mut each, mut refused) = (Vec::new(), Vec::new());
    for (i, s) in sql.iter().enumerate() {
        match &s.per_transaction {
            Some(local) => {
                client.simple_query(&format!("{local}; SELECT 1")).await.map_err(|e| failed(i, s, &e))?;
                each.push(local.clone());
            }
            None => refused.push(i),
        }
    }
    Ok(Some((each, refused)))
}

/// Whether the server made the session read-only (a pooler may drop startup options), and in
/// the same round trip whether the connection is direct, as [`apply_limits`] checks it (the
/// server process is the one whose id came in the startup's `BackendKeyData`; `None` when the
/// read failed).
async fn read_only_and_direct(client: &Client) -> (bool, Option<bool>) {
    let pid = client.backend_key_pid();
    let ask = format!(
        "SELECT pg_catalog.current_setting('default_transaction_read_only'), \
         pg_catalog.pg_backend_pid() OPERATOR(pg_catalog.=) {pid}"
    );
    match client.simple_query(&ask).await {
        Ok(msgs) => msgs
            .iter()
            .find_map(|m| match m {
                SimpleQueryMessage::Row(r) => Some((r.get(0) == Some("on"), Some(r.get(1) == Some("t")))),
                _ => None,
            })
            .unwrap_or_default(),
        Err(_) => (false, None),
    }
}

/// Whether a connect error means "wrong or missing password" (so a prompt can help).
fn is_auth_error(e: &tokio_postgres::Error) -> bool {
    matches!(e.code(), Some(c) if *c == SqlState::INVALID_PASSWORD || *c == SqlState::INVALID_AUTHORIZATION_SPECIFICATION)
        || password_missing(e)
}

/// Whether the server asked for a password the connection had none of: tokio-postgres fails on
/// its own side then, before it sends anything, with a config error whose `Display` does not
/// include the underlying message (unlike its source chain), e.g. a SCRAM server asking an
/// unknown role for a password nobody supplied.
fn password_missing(e: &tokio_postgres::Error) -> bool {
    let mut src = std::error::Error::source(e);
    while let Some(inner) = src {
        if inner.to_string().contains("password missing") {
            return true;
        }
        src = inner.source();
    }
    false
}

/// A connection's client, the receiver that resolves when it ends (with the reason) and the
/// handle that closes it (aborts the task that drives it).
type Opened = (Client, oneshot::Receiver<DbError>, AbortHandle, tokio_postgres::SharedParameters);

/// Why a connection did not open: what the server (or a pooler) answered the startup, or a
/// failure before it (TLS settings, the tunnel's dial).
enum NotOpened {
    Startup(tokio_postgres::Error),
    Before(DbError),
}

impl NotOpened {
    /// The failure as the UI is told it, and whether it means "wrong or missing password".
    fn told(self) -> (DbError, bool) {
        match self {
            NotOpened::Startup(e) => (db_error(&e), is_auth_error(&e)),
            NotOpened::Before(e) => (e, false),
        }
    }
}

/// Open a connection, directly or through `route`, with `tls`.
async fn open(cfg: &Config, tls: &PgTls, route: Option<&Route>) -> Result<Opened, (DbError, bool)> {
    try_open(cfg, tls, route).await.map_err(NotOpened::told)
}

/// [`open`], its failure as it came.
async fn try_open(cfg: &Config, tls: &PgTls, route: Option<&Route>) -> Result<Opened, NotOpened> {
    let (done_tx, done_rx) = oneshot::channel();
    let (client, conn, params) = match route {
        None => {
            let (client, conn) = cfg.connect(tls.clone()).await.map_err(NotOpened::Startup)?;
            let params = conn.shared_parameters();
            (client, tokio::spawn(watch(conn, done_tx)), params)
        }
        Some(route) => {
            // `connect_timeout` covers the socket of a direct connect; here, the dial.
            let timeout = cfg.get_connect_timeout().copied().unwrap_or(CONNECT_GUARD);
            // The certificate names the profile's host, not the tunnel's end.
            let handshake = tls.to(route.name()).map_err(|e| NotOpened::Before(DbError::Tls(e.0)))?;
            let stream = route.dial(timeout).await.map_err(NotOpened::Before)?;
            let (client, conn) = cfg.connect_raw(stream, handshake).await.map_err(NotOpened::Startup)?;
            let params = conn.shared_parameters();
            (client, tokio::spawn(watch(conn, done_tx)), params)
        }
    };
    Ok((client, done_rx, conn.abort_handle(), params))
}

/// Open the session's connection with `cfg`; when a connection pooler refused its startup
/// options ([`options_refused`]) and `plain` is `cfg` without the app's own, once more with
/// `plain`, and only once: a failure then is that attempt's. Whether it connected without them.
async fn open_session(
    cfg: &Config,
    plain: Option<&Config>,
    tls: &PgTls,
    route: Option<&Route>,
) -> Result<(Opened, bool), (DbError, bool)> {
    match (try_open(cfg, tls, route).await, plain) {
        (Ok(opened), _) => Ok((opened, false)),
        (Err(NotOpened::Startup(e)), Some(plain))
            if e.as_db_error().is_some_and(|db| options_refused(db.code(), db.message())) =>
        {
            open(plain, tls, route).await.map(|opened| (opened, true))
        }
        (Err(failed), _) => Err(failed.told()),
    }
}

/// Drive a connection until it ends and send why.
async fn watch<S, T>(conn: tokio_postgres::Connection<S, T>, done: oneshot::Sender<DbError>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let reason = match conn.await {
        Ok(()) => DbError::Closed,
        Err(e) => db_error(&e),
    };
    let _ = done.send(reason);
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    cfg: Config,
    plain: Option<Config>,
    tls: PgTls,
    route: Option<Route>,
    role: SessionRole,
    opts: ConnectOptions,
    events: UnboundedSender<DbEvent>,
    rx: UnboundedReceiver<DbCommand>,
    canceller: Arc<PgCanceller>,
) {
    // `connect_timeout` only covers the socket; a server that accepts TCP but never answers
    // would otherwise keep this task alive forever (the UI gives up earlier, see
    // `app::CONNECT_TIMEOUT`).
    let opening = open_session(&cfg, plain.as_ref(), &tls, route.as_ref());
    let Ok(opened) = tokio::time::timeout(CONNECT_GUARD, opening).await else {
        let _ = events.send(DbEvent::ConnectFailed { error: DbError::NoAnswer(CONNECT_GUARD), auth: false });
        return;
    };
    let ((client, ended, conn, params), refused) = match opened {
        Ok(c) => c,
        Err((error, auth)) => {
            let _ = events.send(DbEvent::ConnectFailed { error, auth });
            return;
        }
    };
    // A pooler may drop or refuse startup options, so the session's default may not be
    // read-only. The query session does not depend on it (every transaction it opens is `READ ONLY`, see
    // `query`), and the metadata session runs only the app's own catalog reads: the engine's
    // rules say whether the session opens, and whether the UI is told the option was not
    // applied.
    // A monitor session opens every read `READ ONLY` itself and asks nothing before its probe.
    // Whether the connection is direct, when the read-only check read it (a read-only profile's
    // checks of what may run depend on it, also where no limit below asks).
    let mut direct_read = None;
    let read_only = match opts.read_only {
        true => {
            let proof = match role {
                SessionRole::Monitor => ReadOnlyProof::NotAsked,
                SessionRole::Query | SessionRole::Meta => {
                    let (read_only, direct) = read_only_and_direct(&client).await;
                    direct_read = direct;
                    match read_only {
                        true => ReadOnlyProof::Confirmed,
                        false => ReadOnlyProof::PerTransaction,
                    }
                }
            };
            crate::engine::session_rules().read_only_open(role, proof)
        }
        false => OpenVerdict::Open,
    };
    if let OpenVerdict::Refused(detail) = &read_only {
        let _ = events.send(DbEvent::ConnectFailed { error: DbError::Connection(Fault::other(detail)), auth: false });
        return;
    }
    // A session in a context of its own checks it and says where it works; one with the
    // profile's defaults costs nothing more (no round trip).
    let context = match opts.context.is_default() {
        true => None,
        false => match apply_context(&client, opts.context.schema.as_deref()).await {
            Ok(c) => Some(c),
            Err(error) => {
                let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
                return;
            }
        },
    };
    // The lock wait limit (query sessions only: the metadata session sets its own, shorter one in
    // each read) and the server's idle limit; whether the connection is direct is asked too when
    // a query session has start-up statements (they are set for the session only then).
    let lock_wait = opts.lock_wait.filter(|_| role == SessionRole::Query);
    let session_sql: &[SessionStatement] = match role {
        SessionRole::Query => &opts.session_sql,
        SessionRole::Meta | SessionRole::Monitor => &[],
    };
    // A session with nothing to set sends nothing more; a query session keeps what the check
    // found for [`DbCommand::ServerSession`] (which checks on demand when nothing ran here).
    let checked = lock_wait.is_some() || opts.server_idle.is_some() || !session_sql.is_empty();
    let verified = match checked {
        true => apply_limits(&client, lock_wait, opts.server_idle).await,
        false => None,
    };
    // Unchecked, nothing is set for the session that could stay on a pooled server connection.
    let direct = if checked { verified.unwrap_or(false) } else { true };
    let per_tx = match start_up(&client, session_sql, direct).await {
        Ok(per_tx) => per_tx,
        Err(error) => {
            let _ = events.send(DbEvent::ConnectFailed { error, auth: false });
            return;
        }
    };
    // What the server is, first: every step of opening the session that can fail is behind it.
    let _ = events.send(DbEvent::Server(crate::engine::facts(&params, verified.or(direct_read))));
    if let Some((_, refused)) = &per_tx {
        let _ = events.send(DbEvent::SessionPerTransaction { refused: refused.clone() });
    }
    // How a query session writes dates and times as text, as it connected: known before any
    // statement of it runs. Not known at all while start-up statements go first in each
    // transaction: one may set them for the request that reads a page and commits, which sets
    // them back before the server reports anything.
    let blind = per_tx.as_ref().is_some_and(|(each, _)| !each.is_empty());
    let text = (role == SessionRole::Query).then(|| {
        let text = crate::query::Events::new(events.clone(), params, blind);
        text.report();
        text
    });
    let _ = events.send(DbEvent::Encryption(tls.encryption()));
    if role == SessionRole::Meta && client.password_asked() {
        let _ = events.send(DbEvent::PasswordAsked);
    }
    let _ = events.send(DbEvent::Connected);
    match read_only {
        OpenVerdict::Open | OpenVerdict::Refused(_) => {}
        OpenVerdict::OpenPerTransaction => {
            let _ = events.send(DbEvent::ReadOnlyPerTransaction);
        }
        OpenVerdict::OpenUnconfirmed(detail) => {
            let _ = events.send(DbEvent::ReadOnlyUnconfirmed(detail));
        }
    }
    let mut path = None;
    if let Some(Placed { database, schemas, per_transaction }) = context {
        // Only the query session sends what the user runs; the metadata session's reads name
        // their schemas.
        if per_transaction.is_some() && role == SessionRole::Query {
            let _ = events.send(DbEvent::ContextPerTransaction);
            path = per_transaction;
        }
        let _ = events.send(DbEvent::Context { database, schemas });
    }
    if refused {
        let _ = events.send(DbEvent::StartupOptionsRefused);
    }
    match role {
        SessionRole::Meta => meta_loop(client, Link::new(rx, ended, conn, None), events).await,
        SessionRole::Monitor => monitor_loop(client, Link::new(rx, ended, conn, None), events, opts.read_only).await,
        SessionRole::Query => {
            // Told when a user's cancel was not confirmed by the server.
            let unconfirmed = events.downgrade();
            let Some(events) = text else { return };
            let mut cancel = Cancel::new(client.cancel_token(), route.clone(), tls.clone());
            cancel.events = Some(unconfirmed);
            cancel.kept = opts.kept.clone();
            let link = Link::new(rx, ended, conn, Some(cancel.unsent.clone()));
            if let Ok(mut g) = canceller.0.lock() {
                *g = Some(cancel.clone());
            }
            // Behind a pooler the lock wait limit goes in each transaction, as the search path does,
            // and the start-up statements after it. A start-up statement that sets the limit
            // overrides it: the last one is the limit there, so a transaction that leaves the
            // start-up statements out (`Settings::start_per_tx`) has the same limit as the others.
            let start = per_tx.map(|(each, _)| each).unwrap_or_default();
            let own_lock = (!start.is_empty())
                .then(|| {
                    session_sql.iter().filter(|s| sets_lock_wait(&s.sql)).filter_map(|s| s.per_transaction.clone())
                })
                .and_then(Iterator::last);
            let lock = own_lock.or_else(|| lock_wait.filter(|_| !direct).map(set_local_lock_timeout));
            let settings = crate::query::Settings {
                page_size: opts.page_size,
                read_only: opts.read_only,
                path_per_tx: path.is_some(),
                start_per_tx: start.len(),
                lock_per_tx: lock.is_some(),
                each_tx: path.into_iter().chain(lock).chain(start).collect(),
                statement_cache: opts.statement_cache,
                direct: verified,
            };
            query_loop(client, link, cancel, canceller.1.clone(), events, settings).await
        }
    }
}

/// A driver error as a [`DbError`]: the server's own message as it is, a password the server
/// asked for and the connection did not have as [`DbError::PasswordNeeded`], anything else as a
/// fault (a host name that did not resolve, else the io kind when the cause is an io error;
/// the whole chain as its detail).
pub(crate) fn db_error(e: &tokio_postgres::Error) -> DbError {
    if let Some(problem) = tls_problem(e) {
        return DbError::Tls(problem);
    }
    if let Some(db) = e.as_db_error() {
        let mut s = format!("{}: {}", db.severity(), db.message());
        if let Some(d) = db.detail() {
            s.push_str(&format!(" ({d})"));
        }
        // The server ended the session: its transaction sat idle past the limit.
        if db.code() == &SqlState::IDLE_IN_TRANSACTION_SESSION_TIMEOUT {
            return DbError::IdleInTransactionTimeout(s);
        }
        // The server ended the session: it sat idle past `idle_session_timeout`.
        if db.code() == &SqlState::IDLE_SESSION_TIMEOUT {
            return DbError::IdleSessionTimeout(s);
        }
        // A statement waited past `lock_timeout` (the server cancels it from its interrupt
        // check). `NOWAIT` and `SKIP LOCKED` fail with the same code elsewhere: they did not
        // wait.
        if db.code() == &SqlState::LOCK_NOT_AVAILABLE && db.routine() == Some("ProcessInterrupts") {
            return DbError::LockTimeout(s);
        }
        if db.code() == &SqlState::LOCK_NOT_AVAILABLE {
            return DbError::LockBusy(s);
        }
        let message = server_message(s, db.position(), db.hint());
        return DbError::Server(ServerMessage { code: Some(db.code().code().to_string()), ..message });
    }
    if e.is_closed() {
        return DbError::Closed;
    }
    // The connection ended because the server started a COPY no request reads.
    if e.is_unexpected_copy() {
        return DbError::CopyStarted;
    }
    if password_missing(e) {
        return DbError::PasswordNeeded;
    }
    let mut kind = FaultKind::Other;
    let mut src = std::error::Error::source(e);
    while let Some(inner) = src {
        if let Some(io) = inner.downcast_ref::<std::io::Error>() {
            kind = if lookup_failed(io) { FaultKind::HostNotFound } else { FaultKind::Io(io.kind()) };
            break;
        }
        src = inner.source();
    }
    DbError::Connection(Fault::new(kind, chain(e)))
}

/// The server's `text` with where it points and its hint. A position in a query of the server's
/// own (a function body's) is not one in the statement sent, so it is left out.
fn server_message(text: String, position: Option<&ErrorPosition>, hint: Option<&str>) -> ServerMessage {
    let position = match position {
        Some(ErrorPosition::Original(at)) => Some(*at),
        Some(ErrorPosition::Internal { .. }) | None => None,
    };
    ServerMessage { text, position, hint: hint.map(str::to_owned), ..Default::default() }
}

/// The TLS problem behind an error: the handshake's (or getting ready for it), a server that
/// answered it has no TLS when the mode needs it, or a TLS alert on the connection afterwards (a
/// server refusing the client certificate says so after a TLS 1.3 handshake, on the first read).
fn tls_problem(e: &tokio_postgres::Error) -> Option<TlsProblem> {
    let mut src = std::error::Error::source(e);
    while let Some(inner) = src {
        if let Some(t) = inner.downcast_ref::<TlsError>() {
            return Some(t.0.clone());
        }
        // tokio-postgres's own words when the server answers the SSLRequest with `N`.
        if inner.to_string() == "server does not support TLS" {
            return Some(TlsProblem::Unsupported);
        }
        if let Some(io) = inner.downcast_ref::<std::io::Error>() {
            return datarig_tls::problem_in_io(io, "");
        }
        src = inner.source();
    }
    None
}

/// Whether `io` is a failed name lookup (getaddrinfo). The standard library reports one only in
/// words on Unix, and on Windows as the lookup's own Windows Sockets code: WSAHOST_NOT_FOUND,
/// WSATRY_AGAIN, WSANO_RECOVERY or WSANO_DATA (11001 to 11004), which nothing but a lookup
/// returns.
fn lookup_failed(io: &std::io::Error) -> bool {
    if cfg!(windows) {
        matches!(io.raw_os_error(), Some(11001..=11004))
    } else {
        io.to_string().starts_with("failed to lookup address information")
    }
}

/// An error and its sources, as one line (for the error log).
/// Why connection string `dsn` cannot be used, from the library's words `raw`. They can quote any part of it,
/// a password among them, so nothing of them is passed on but which option it is ([`option_name`]).
fn unreadable(dsn: &str, raw: &str) -> String {
    let option = |of: &str| {
        let (_, rest) = raw.split_once(of)?;
        Some(option_name(dsn, &rest[..rest.rfind('`')?]))
    };
    if let Some(o) = option("unknown option `") {
        format!("option {o} is not supported")
    } else if let Some(o) = option("invalid value for option `") {
        format!("option {o} has a value that is not valid")
    } else {
        "it cannot be read".to_string()
    }
}

fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        s.push_str(&format!(": {inner}"));
        src = inner.source();
    }
    s
}

pub(crate) fn is_cancel(e: &tokio_postgres::Error) -> bool {
    e.code() == Some(&SqlState::QUERY_CANCELED)
}

#[cfg(test)]
mod tests;
