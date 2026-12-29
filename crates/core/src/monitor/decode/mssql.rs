//! SQL Server rows read into the model (the statements are the driver's: its `meta::monitor`).
//!
//! Every age comes as the server worked it out, in milliseconds up to its own clock, and the
//! moment is that clock (UTC) less the age: the server keeps its times in local time without an
//! offset, so a moment is never made from one of them. The times a connection opened and logged in
//! are read as marks to compare, never as moments to show.
//!
//! A session is its number and when its connection opened, as the server gives a number again at
//! once. The login time alone would not do: a connection pool that hands a connection to its next
//! user sets it anew, so the session is still there but no longer what the row showed.
//!
//! Who blocks a session comes from the waiting tasks (`sys.dm_os_waiting_tasks`), never from the
//! one session a request names: that is 0 for a parallel request whose tasks wait.

use super::{DecodeError, Row, Rows, malformed, one};
use crate::monitor::action::StatementStamp;
use crate::monitor::format::{Flavour, MssqlMonitor};
use crate::monitor::locks::{Blame, Holder, LockHolder, LockList, LockObject, LockWait, NoSession};
use crate::monitor::model::{
    Blocker, Counter, CounterKind, Epoch, Extra, ExtraKey, FullText, Gauge, GaugeKind, Own, QUERY_CHARS, QueryText,
    Sample, ServerInfo, SessionKey, SessionKind, SessionList, SessionRow, SessionState, SessionsWanted, Snapshot,
    TextAsk, Timestamp, Tx, Visibility, Wait, WaitClass, Want,
};
use std::collections::HashMap;

/// The columns of the probe's row: `ProductVersion`, `EngineEdition`, whether the login sees the
/// other sessions of the server, and whether it may end them (`ALTER ANY CONNECTION`), in order.
pub const PROBE: &[&str] = &["version", "engine_edition", "sees", "may_end"];

/// The columns of the counters' row (`now` in microseconds since the Unix epoch, UTC; `sees` as
/// the probe's; `started` a mark of the server's start; the counters NULL where the server does
/// not give them; then the sessions by state, each in one count only, the monitor's own left
/// out), in order.
pub const COUNTERS: &[&str] = &[
    "now",
    "sees",
    "started",
    "batches",
    "page_lookups",
    "page_reads",
    "page_writes",
    "lock_waits",
    "deadlocks",
    "running",
    "waiting",
    "idle_in_tx",
    "idle",
    "background",
];

/// The columns of a session's row, one for each request it runs (one with NULLs for a session
/// that runs none; its `elapsed_ms` is since its last batch arrived): `connected` and `login` marks of when its connection opened and logged in, the ages in milliseconds, `mark` the
/// text that tells the statement apart, `query` its first `QUERY_CHARS` characters and one more
/// where there is more, in order.
pub const SESSIONS: &[&str] = &[
    "now",
    "sees",
    "id",
    "connected",
    "login",
    "is_user",
    "login_name",
    "database",
    "program",
    "host",
    "address",
    "open_transactions",
    "tx_ms",
    "idle_ms",
    "request",
    "request_status",
    "command",
    "wait_type",
    "elapsed_ms",
    "percent",
    "mark",
    "query",
    "encrypted",
    "monitor",
];

/// The columns of a waiting task's row (the longest first; `blocker` NULL where the server
/// names none), in order.
pub const WAITS: &[&str] = &["now", "id", "connected", "wait_type", "wait_ms", "blocker", "resource"];

/// What datarig's own query sessions ask the server after a statement that may have changed how
/// many levels their transaction has, or that failed: for such a session, idle since, it is the
/// last batch the server names.
pub const OWN_CHECK: &str = "SELECT @@TRANCOUNT";

/// As [`OWN_CHECK`], with the session's lock wait.
pub const OWN_CHECK_WITH_WAIT: &str = "SELECT @@TRANCOUNT, @@LOCK_TIMEOUT";

/// How the program name of datarig's query sessions begins.
const OWN_PROGRAM: &str = "datarig-q-";

/// The most rows of waiting tasks a read gives: with as many, there may be more.
pub const WAIT_ROWS: usize = 2000;

/// The columns of the server's row, in order.
pub const SERVER_INFO: &[&str] =
    &["now", "version", "edition", "uptime_ms", "max_connections", "memory_kb", "cpu_count", "hadr"];

/// The columns of a row read for a statement's whole text (one for each request of the
/// session, as [`SESSIONS`]), in order.
pub const QUERY_TEXT: &[&str] = &["id", "connected", "mark", "query", "encrypted"];

/// The permission that shows a login the server's other sessions, from SQL Server 2022.
pub const VIEW_PERFORMANCE_STATE: &str = "VIEW SERVER PERFORMANCE STATE";

/// The permission that shows them before SQL Server 2022.
pub const VIEW_STATE: &str = "VIEW SERVER STATE";

/// `EngineEdition` of Azure SQL Managed Instance, which says `12.0` whatever it runs.
const MANAGED_INSTANCE: i64 = 8;

/// `EngineEdition` of Standard, Enterprise (Developer too) and Express.
const SERVERS: [i64; 3] = [2, 3, 4];

/// The first version with [`VIEW_PERFORMANCE_STATE`]: SQL Server 2022.
const PERFORMANCE_STATE_VERSION: u32 = 16;

/// The probe's row. A server of another kind (Azure SQL Database, or an edition not known) is
/// not read, and neither is one whose other sessions the login does not see: its views would
/// be empty rather than refused.
pub fn probe(rows: &Rows) -> Result<MssqlMonitor, DecodeError> {
    let row = one(rows, "probe", PROBE)?;
    let text = row.required("version")?;
    let major = text.split('.').next().and_then(|v| v.parse::<u32>().ok());
    let version = major.ok_or_else(|| malformed("probe", format!("ProductVersion {text:?}")))?;
    let managed = match row.int("engine_edition")? {
        Some(MANAGED_INSTANCE) => true,
        Some(e) if SERVERS.contains(&e) => false,
        Some(5) => return Err(DecodeError::NotRead("Azure SQL Database".into())),
        Some(e) => return Err(DecodeError::NotRead(format!("SQL Server (EngineEdition {e})"))),
        None => return Err(DecodeError::NotRead("SQL Server (EngineEdition ?)".into())),
    };
    let m = MssqlMonitor {
        version,
        may_end: row.required_bool("may_end")?,
        flavour: if managed { Flavour::AzureDatabase } else { Flavour::Standard },
    };
    seen(&row, &m)?;
    Ok(m)
}

/// Fails with the permission that is missing unless the row says that the login sees the other
/// sessions of the server.
fn seen(row: &Row, m: &MssqlMonitor) -> Result<(), DecodeError> {
    match row.required_bool("sees")? {
        true => Ok(()),
        false => Err(DecodeError::NeedsGrant(needed(m))),
    }
}

/// The permission that shows a login of the server the other sessions.
pub fn needed(m: &MssqlMonitor) -> &'static str {
    match m.flavour == Flavour::AzureDatabase || m.version >= PERFORMANCE_STATE_VERSION {
        true => VIEW_PERFORMANCE_STATE,
        false => VIEW_STATE,
    }
}

/// The moment `ms` before `now`, `None` for an age the server does not give or a negative one
/// (its clock was set back, or the number ran over).
fn ago(now: Timestamp, ms: Option<i64>) -> Option<Timestamp> {
    let us = ms.filter(|ms| *ms >= 0)?.checked_mul(1000)?;
    now.0.checked_sub(us).map(Timestamp)
}

/// The session of a row: its number and its connection's mark (the server's own sessions have
/// none).
fn key(row: &Row) -> Result<SessionKey, DecodeError> {
    Ok(SessionKey { id: row.required_int("id")?, started: row.time("connected")?.filter(|t| t.0 > 0) })
}

/// The counters' row: the sample (with the monitor's own traffic as the driver counted it when
/// it read them) and the session counts.
pub fn counters(m: &MssqlMonitor, rows: &Rows, own: Own) -> Result<(Sample, Vec<Gauge>), DecodeError> {
    let row = one(rows, "counters", COUNTERS)?;
    seen(&row, m)?;
    let mut counters = Vec::new();
    for (kind, column) in [
        (CounterKind::Batches, "batches"),
        (CounterKind::PageRequests, "page_lookups"),
        (CounterKind::PageReads, "page_reads"),
        (CounterKind::PageWrites, "page_writes"),
        (CounterKind::LockWaits, "lock_waits"),
        (CounterKind::Deadlocks, "deadlocks"),
    ] {
        // Not given is not zero: the metric is left out.
        if let Some(value) = row.uint(column)? {
            counters.push(Counter { kind, value });
        }
    }
    let count = |column| row.required_uint(column);
    let (running, waiting) = (count("running")?, count("waiting")?);
    let (idle_in_tx, idle) = (count("idle_in_tx")?, count("idle")?);
    let gauge = |kind, value| Gauge { kind, value };
    let gauges = vec![
        // The monitor's own session is a client's too.
        gauge(GaugeKind::Sessions, running + waiting + idle_in_tx + idle + 1),
        gauge(GaugeKind::Active, running + waiting),
        gauge(GaugeKind::IdleInTx, idle_in_tx),
        gauge(GaugeKind::Idle, idle),
        gauge(GaugeKind::WaitingForLock, waiting),
        gauge(GaugeKind::StateRunning, running),
        gauge(GaugeKind::StateWaiting, waiting),
        gauge(GaugeKind::StateIdleInTx, idle_in_tx),
        gauge(GaugeKind::StateIdle, idle),
        gauge(GaugeKind::StateBackground, count("background")?),
    ];
    let epoch = Epoch::Mark(row.required_int("started")?, 0);
    Ok((Sample { time: row.required_time("now")?, epoch, counters, own }, gauges))
}

/// The session list's rows, with what each waits for from the waiting tasks read with them.
/// Idle sessions that hold no transaction open and block nobody are left out unless `wanted`.
pub fn sessions(
    m: &MssqlMonitor,
    rows: &Rows,
    waits: &LockList,
    wanted: SessionsWanted,
) -> Result<SessionList, DecodeError> {
    let mut time = None;
    let mut list: Vec<Read> = Vec::with_capacity(rows.len());
    let mut at: HashMap<SessionKey, usize> = HashMap::new();
    for cells in rows {
        let row = Row::new(cells, "sessions", SESSIONS)?;
        seen(&row, m)?;
        let now = row.required_time("now")?;
        if time.is_some_and(|t| t != now) {
            return Err(malformed("sessions", "rows of different snapshots"));
        }
        time = Some(now);
        let read = session(&row, now)?;
        match at.get(&read.row.key) {
            // Another request of the same session: one row, of the request that tells most.
            Some(&i) => {
                let requests = list[i].requests + read.requests;
                if read.weight > list[i].weight {
                    list[i] = read;
                }
                list[i].requests = requests;
            }
            None => {
                at.insert(read.row.key, list.len());
                list.push(read);
            }
        }
    }
    // No row at all cannot be: the reading session is always one of them.
    let time = time.ok_or_else(|| malformed("sessions", "no rows"))?;
    let blocks: std::collections::HashSet<i64> = waits
        .waits
        .iter()
        .flat_map(|w| &w.holders)
        .filter_map(|h| match h.holder {
            Holder::Session(id) => Some(id),
            _ => None,
        })
        .collect();
    let waiting: HashMap<SessionKey, &LockWait> = waits.waits.iter().map(|w| (w.waiter, w)).collect();
    let rows = list
        .into_iter()
        .map(|mut read| {
            if read.requests > 1 {
                read.row.extra.push(Extra { key: ExtraKey::Requests, value: read.requests.to_string() });
            }
            // A parallel request shows a wait of its own for its tasks: the lock they wait for is
            // what it waits for.
            if let Some(w) = waiting.get(&read.row.key) {
                read.row.wait = Some(Wait { class: WaitClass::Lock, name: w.mode.clone() });
                read.row.blocked_by = Some(w.holders.iter().filter_map(blocker).collect());
            }
            read.row
        })
        .filter(|r| wanted.idle || r.state != SessionState::Idle || blocks.contains(&r.key.id))
        .collect();
    Ok(SessionList { time, rows, idle_left_out: !wanted.idle })
}

fn blocker(h: &LockHolder) -> Option<Blocker> {
    match &h.holder {
        Holder::Session(id) => Some(Blocker::Session(*id)),
        Holder::NoSession(n) => Some(Blocker::NoSession(*n)),
        Holder::Prepared(_) | Holder::Transaction { .. } => None,
    }
}

/// A row of the session list as read, before its session's other requests and its waits.
struct Read {
    row: SessionRow,
    /// The requests it runs.
    requests: usize,
    /// How much its request tells of the session: rolled back, then waiting for a lock, then
    /// the longest running.
    weight: (u8, i64),
}

fn session(row: &Row, now: Timestamp) -> Result<Read, DecodeError> {
    let runs = row.int("request")?.is_some();
    let open = row.required_int("open_transactions")? > 0;
    let command = row.text("command");
    let user = row.required_bool("is_user")?;
    let rolling_back = row.text("request_status").is_some_and(|s| s.eq_ignore_ascii_case("rollback"))
        || command.is_some_and(|c| c.eq_ignore_ascii_case("KILLED/ROLLBACK"));
    let state = match (user, runs) {
        (false, _) => SessionState::Background,
        (true, true) if rolling_back => {
            SessionState::RollingBack(row.int("percent")?.and_then(|p| u8::try_from(p).ok()).filter(|p| *p <= 100))
        }
        (true, true) => SessionState::Active,
        (true, false) if open => SessionState::IdleInTx,
        (true, false) => SessionState::Idle,
    };
    let wait = row.text("wait_type").map(|name| Wait { class: wait_class(name), name: name.to_owned() });
    let tx = match (ago(now, row.int("tx_ms")?), open || row.text("tx_ms").is_some()) {
        (Some(t), _) => Tx::Since(t),
        (None, true) => Tx::Open,
        (None, false) => Tx::None,
    };
    let elapsed = row.int("elapsed_ms")?;
    let weight = match (&state, &wait) {
        (SessionState::RollingBack(_), _) => 2,
        (_, Some(w)) if w.class == WaitClass::Lock => 1,
        _ => 0,
    };
    // A question of datarig's own is no statement of its user's: it is said to be what it is.
    let own_check = !runs
        && row.text("program").is_some_and(|p| p.starts_with(OWN_PROGRAM))
        && row.text("query").is_some_and(|q| q == OWN_CHECK || q == OWN_CHECK_WITH_WAIT);
    let encrypted = row.bool("encrypted")?.unwrap_or(false);
    let mut extra = Vec::new();
    for (key, column) in [(ExtraKey::Command, "command"), (ExtraKey::HostName, "host")] {
        if let Some(value) = row.string(column).filter(|v| !v.is_empty()) {
            extra.push(Extra { key, value });
        }
    }
    if own_check {
        extra.push(Extra { key: ExtraKey::OwnCheck, value: "1".into() });
    }
    if encrypted {
        extra.push(Extra { key: ExtraKey::Encrypted, value: "1".into() });
    }
    let row = SessionRow {
        key: key(row)?,
        kind: match user {
            true => SessionKind::Client,
            false => SessionKind::Background(command.unwrap_or("system").to_owned()),
        },
        user: row.string("login_name"),
        database: row.string("database"),
        application: row.string("program").filter(|p| !p.is_empty()),
        client: row.string("address"),
        wait,
        tx,
        query_started: ago(now, elapsed),
        state_since: if runs { None } else { ago(now, row.int("idle_ms")?) },
        state,
        query: row.text("query").filter(|q| !q.is_empty() && !own_check).map(listed),
        blocked_by: None,
        monitor: row.required_bool("monitor")?,
        visible: Visibility::Full,
        extra,
        // A session still logging in shows a login in 1900, which tells nothing apart.
        thread: row.int("login")?.and_then(|t| u64::try_from(t).ok()).filter(|t| *t > 0),
        statement: row.string("mark").map(|mark| StatementStamp::Mssql { mark }),
    };
    Ok(Read { row, requests: usize::from(runs), weight: (weight, elapsed.unwrap_or(0)) })
}

/// `text` without the empty list of parameters the server keeps before a batch that was sent as one
/// with parameters and has none (`()SELECT …`).
fn as_sent(text: &str) -> &str {
    text.strip_prefix("()").unwrap_or(text)
}

/// A statement's text as the list holds it: its first [`QUERY_CHARS`] characters, counted as the
/// server counts them (UTF-16 units), of the one more it is asked for.
fn listed(text: &str) -> QueryText {
    let shortened = text.encode_utf16().count() > QUERY_CHARS;
    let text = as_sent(text);
    let mut units = 0;
    let end = text
        .char_indices()
        .find(|(_, c)| {
            units += c.len_utf16();
            units > QUERY_CHARS
        })
        .map_or(text.len(), |(i, _)| i);
    QueryText { text: text[..end].to_owned(), shortened, maybe_cut_by_server: false }
}

/// The kind of a wait, by the family of its name.
pub fn wait_class(name: &str) -> WaitClass {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
    if starts(&["LCK_M_"]) {
        WaitClass::Lock
    } else if starts(&["PAGEIOLATCH_", "IO_COMPLETION", "ASYNC_IO_COMPLETION", "WRITELOG"]) {
        WaitClass::Io
    } else if starts(&["LATCH_", "PAGELATCH_"]) {
        WaitClass::LightweightLock
    } else if starts(&["ASYNC_NETWORK_IO"]) {
        WaitClass::Client
    } else if starts(&["CX"]) {
        WaitClass::Ipc
    } else if starts(&["WAITFOR", "SLEEP_"]) {
        WaitClass::Timeout
    } else {
        WaitClass::Other(String::new())
    }
}

/// An object a wait is on, to be named by a read of its database's catalogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Named {
    /// `object_id`.
    Object { database: i64, id: i64 },
    /// `hobt_id`: the heap or index whose rows and pages are locked.
    Hobt { database: i64, id: i64 },
}

impl Named {
    /// The database whose catalogue names it.
    pub fn database(self) -> i64 {
        match self {
            Named::Object { database, .. } | Named::Hobt { database, .. } => database,
        }
    }
}

/// The names the driver could read of what the waits are on. What is not here is shown by its
/// number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    pub objects: HashMap<Named, Name>,
    pub databases: HashMap<i64, String>,
}

/// An object by its name (`dbo.orders`), and which of its indexes a heap or index
/// ([`Named::Hobt`]) is; none for a heap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub object: String,
    pub index: Option<String>,
}

/// The columns of a database's row: its id, its name, and whether the login may open it (its
/// objects cannot be named otherwise), in order.
pub const DATABASES: &[&str] = &["id", "name", "opens"];

/// The columns of an object's row: `kind` `object` or `hobt`, its id, its schema and name, and
/// for a `hobt` its index's name, in order.
pub const NAMES: &[&str] = &["kind", "id", "schema", "name", "index"];

/// The databases' rows: each one's name, and those the login may open.
pub fn databases(rows: &Rows) -> Result<Vec<(i64, String, bool)>, DecodeError> {
    rows.iter()
        .map(|cells| {
            let row = Row::new(cells, "databases", DATABASES)?;
            let opens = row.bool("opens")?.unwrap_or(false);
            Ok((row.required_int("id")?, row.required("name")?.to_owned(), opens))
        })
        .collect()
}

/// The rows of the objects of database `database`, by what they name.
pub fn objects(rows: &Rows, database: i64) -> Result<Vec<(Named, Name)>, DecodeError> {
    rows.iter()
        .map(|cells| {
            let row = Row::new(cells, "names", NAMES)?;
            let id = row.required_int("id")?;
            let named = match row.required("kind")? {
                "object" => Named::Object { database, id },
                "hobt" => Named::Hobt { database, id },
                other => return Err(malformed("names", format!("kind {other:?}"))),
            };
            let object = format!("{}.{}", row.required("schema")?, row.required("name")?);
            Ok((named, Name { object, index: row.string("index") }))
        })
        .collect()
}

/// What a waiting task waits for, from its `resource_description`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resource {
    /// The kind, as `sys.dm_tran_locks` names it (`KEY`, `PAGE`, `OBJECT`), or the
    /// description's own word.
    pub kind: String,
    pub named: Option<Named>,
    pub database: Option<i64>,
    /// Which part of it (a page's `file:page`, an application lock's name).
    pub detail: Option<String>,
}

/// Reads a `resource_description` (`keylock hobtid=… dbid=7 id=lock… mode=X
/// associatedObjectId=…`). What it does not know is left out, never guessed.
pub fn resource(text: &str) -> Resource {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else { return Resource::default() };
    let values: HashMap<&str, &str> = words.filter_map(|w| w.split_once('=')).collect();
    let number = |name: &str| values.get(name).and_then(|v| v.parse::<i64>().ok());
    let database = number("dbid");
    let page = || Some(format!("{}:{}", number("fileid")?, number("pageid")?));
    let hobt = |id: Option<i64>| Some(Named::Hobt { database: database?, id: id.filter(|id| *id > 0)? });
    let associated = number("associatedObjectId");
    let (kind, named, detail) = match first {
        "keylock" => ("KEY", hobt(number("hobtid").or(associated)), None),
        "pagelock" => ("PAGE", hobt(associated), page()),
        "ridlock" => ("RID", hobt(associated), page()),
        "hobtlock" => ("HOBT", hobt(number("hobtid").or(associated)), None),
        "objectlock" => {
            let id = number("objid").or(associated).filter(|id| *id > 0);
            ("OBJECT", database.zip(id).map(|(database, id)| Named::Object { database, id }), None)
        }
        "applicationlock" => ("APPLICATION", None, values.get("hash").map(|h| (*h).to_owned())),
        "metadatalock" => ("METADATA", None, values.get("subresource").map(|s| (*s).to_owned())),
        "databaselock" => ("DATABASE", None, None),
        "filelock" => ("FILE", None, None),
        "extentlock" => ("EXTENT", None, page()),
        "allocunitlock" => ("ALLOCATION_UNIT", None, None),
        other => (other, None, None),
    };
    Resource { kind: kind.to_owned(), named, database, detail }
}

/// The objects the waits are on, each once, for the driver to name.
pub fn to_name(rows: &Rows) -> Result<Vec<Named>, DecodeError> {
    let mut out = Vec::new();
    for cells in rows {
        let row = Row::new(cells, "waits", WAITS)?;
        if let Some(named) = row.text("resource").and_then(|r| resource(r).named)
            && !out.contains(&named)
        {
            out.push(named);
        }
    }
    Ok(out)
}

/// Who a blocking session number names: `None` for none. A negative number stands for an
/// owner that is no session.
fn holder(id: Option<i64>) -> Option<Holder> {
    Some(match id? {
        0 => return None,
        -2 => Holder::NoSession(NoSession::Distributed),
        -3 => Holder::NoSession(NoSession::DeferredRecovery),
        id if id < 0 => Holder::NoSession(NoSession::Unknown(id)),
        id => Holder::Session(id),
    })
}

/// The waiting tasks' rows, read at `time`: one wait for each session, its longest, with
/// everyone its tasks wait for but the session itself (the tasks of a parallel request wait for
/// each other). The server names them as blocking it; one of them may only be ahead of it in
/// the queue, so nothing is said of what they hold.
pub fn waits(rows: &Rows, names: &Names, time: Timestamp) -> Result<LockList, DecodeError> {
    let mut waits: Vec<LockWait> = Vec::new();
    let mut at: HashMap<SessionKey, usize> = HashMap::new();
    for cells in rows {
        let row = Row::new(cells, "waits", WAITS)?;
        let waiter = key(&row)?;
        let by = holder(row.int("blocker")?).filter(|h| *h != Holder::Session(waiter.id));
        let i = match at.get(&waiter) {
            Some(&i) => i,
            None => {
                let object = resource(row.text("resource").unwrap_or_default());
                let since = ago(row.required_time("now")?, row.int("wait_ms")?);
                at.insert(waiter, waits.len());
                waits.push(LockWait {
                    waiter,
                    object: named(object, names),
                    mode: row.required("wait_type")?.to_owned(),
                    since,
                    query_started: None,
                    whole_seconds: false,
                    holders: Vec::new(),
                });
                waits.len() - 1
            }
        };
        if let Some(holder) = by
            && !waits[i].holders.iter().any(|h| h.holder == holder)
        {
            waits[i].holders.push(LockHolder {
                holder,
                modes: Vec::new(),
                waiting: false,
                blame: Blame::Proven,
                explicit: false,
            });
        }
    }
    Ok(LockList { time, waits, more: u64::from(rows.len() >= WAIT_ROWS), blocks: true })
}

/// `r` as the views name it: by its name where it was read, else by its number.
fn named(r: Resource, names: &Names) -> LockObject {
    let name = r.named.and_then(|n| names.objects.get(&n));
    let part = match (r.named, name) {
        (_, Some(n)) => n.index.clone(),
        (Some(Named::Object { id, .. }), None) => Some(format!("object_id {id}")),
        (Some(Named::Hobt { id, .. }), None) => Some(format!("hobt_id {id}")),
        (None, None) => None,
    };
    let detail = match (part, r.detail) {
        (Some(n), Some(d)) => Some(format!("{n} {d}")),
        (n, d) => n.or(d),
    };
    let database =
        r.database.map(|id| names.databases.get(&id).cloned().unwrap_or_else(|| format!("database_id {id}")));
    LockObject { kind: r.kind, name: name.map(|n| n.object.clone()), detail, database }
}

/// The server's row.
pub fn server_info(rows: &Rows) -> Result<ServerInfo, DecodeError> {
    let row = one(rows, "server info", SERVER_INFO)?;
    let read_at = row.required_time("now")?;
    let hadr = row.bool("hadr")?.map(|on| if on { "on" } else { "off" }.to_owned());
    Ok(ServerInfo {
        version: format!("SQL Server {}", row.required("version")?),
        started: ago(read_at, row.int("uptime_ms")?),
        read_at,
        // No setting makes the whole server read-only: the views say nothing of a role.
        read_only: false,
        max_connections: row.uint("max_connections")?,
        // The memory it holds is not its page cache's alone, so it goes by its own name.
        cache_bytes: None,
        extra: [
            (ExtraKey::Edition, row.string("edition")),
            (ExtraKey::CommittedMemory, row.string("memory_kb")),
            (ExtraKey::CpuCount, row.string("cpu_count")),
            (ExtraKey::Hadr, hadr),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| Extra { key, value }))
        .collect(),
    })
}

/// The rows of a tick's statements (the counters; the sessions, then the waiting tasks, when
/// either the sessions or the locks are wanted; the server when wanted), with the names of what
/// the waits are on and the monitor's own traffic as it stood when the counters were read.
pub fn tick(m: &MssqlMonitor, want: &Want, rows: &[Rows], names: &Names, own: Own) -> Result<Snapshot, DecodeError> {
    let listed = want.sessions.is_some() || want.locks;
    let expected = 1 + 2 * usize::from(listed) + usize::from(want.server);
    if rows.len() != expected {
        return Err(malformed("tick", format!("{} statements, expected {expected}", rows.len())));
    }
    let (sample, gauges) = counters(m, &rows[0], own)?;
    let locks = listed.then(|| waits(&rows[2], names, sample.time)).transpose()?;
    let sessions = match (want.sessions, &locks) {
        (Some(wanted), Some(locks)) => Some(sessions(m, &rows[1], locks, wanted)?),
        _ => None,
    };
    let server = if want.server { Some(server_info(&rows[expected - 1])?) } else { None };
    Ok(Snapshot { sample, gauges, sessions, locks: locks.filter(|_| want.locks), server, hidden: Vec::new() })
}

/// The column of the row that says whether the login sees the server's other sessions.
pub const SEES: &[&str] = &["sees"];

/// The rows read of session `id` after an action on it (whether the login sees other sessions,
/// then the session's own as [`SESSIONS`]): `None` when it is not there, which only a login that
/// would see it can tell.
pub fn session_now(m: &MssqlMonitor, rows: &[Rows], id: i64) -> Result<Option<SessionRow>, DecodeError> {
    let [sees, session] = rows else {
        return Err(malformed("session", format!("{} statements, expected 2", rows.len())));
    };
    seen(&one(sees, "session", SEES)?, m)?;
    if session.is_empty() {
        return Ok(None);
    }
    let none = LockList { time: Timestamp(0), waits: Vec::new(), more: 0, blocks: true };
    let list = sessions(m, session, &none, SessionsWanted { idle: true })?;
    list.rows
        .into_iter()
        .find(|r| r.key.id == id)
        .map(Some)
        .ok_or_else(|| malformed("session", "another session's row"))
}

/// The rows read for the whole text of the statement `ask` names: given only when the session's
/// connection is the one the list showed (a number is given again at once) and one of its requests
/// still is the statement the list showed.
pub fn query_text(ask: &TextAsk, rows: &Rows) -> Result<FullText, DecodeError> {
    let Some(StatementStamp::Mssql { mark }) = &ask.stamp else {
        return Ok(FullText::Unknown(None));
    };
    let mut there = false;
    for cells in rows {
        let row = Row::new(cells, "query text", QUERY_TEXT)?;
        let now = key(&row)?;
        if now.id != ask.session.id {
            return Err(malformed("query text", "another session's row"));
        }
        if now.started.is_none() || ask.session.started.is_none() {
            return Ok(FullText::Unknown(None));
        }
        if now != ask.session {
            continue;
        }
        there = true;
        if row.text("mark") != Some(mark.as_str()) {
            continue;
        }
        return Ok(match row.text("query").map(as_sent) {
            Some(text) if text.starts_with(&ask.start) => FullText::Text {
                text: QueryText { text: text.to_owned(), shortened: false, maybe_cut_by_server: false },
            },
            Some(_) => FullText::Moved,
            // Encrypted, or no longer in the server's cache.
            None => FullText::Unknown(None),
        });
    }
    Ok(if there { FullText::Moved } else { FullText::Gone })
}
