//! The statements of the monitor session ([`crate::monitor`]): what the server says about its
//! sessions, their waits and its load. The core reads their rows (`monitor::decode::mssql`, which
//! names the columns each gives, in order).
//!
//! They read the server's own views and no user's table, and the connection waits for no lock and
//! reads uncommitted (`connect::settle`). `sys.dm_tran_locks` is never read: its cost grows with
//! the locks the server holds, while the waiting tasks name the blockers and what is waited for.

use datarig_core::monitor::Want;
use datarig_core::monitor::decode::mssql::{Named, WAIT_ROWS};
use datarig_core::sql::ident::mssql::quote_ident;

/// Whether the login sees the server's other sessions: either permission does (the second is
/// SQL Server 2022's part of the first; before it, and for a name it does not know, the server
/// answers NULL).
pub(crate) const SEES: &str = "CASE WHEN HAS_PERMS_BY_NAME(NULL, NULL, 'VIEW SERVER STATE') = 1 \
     OR HAS_PERMS_BY_NAME(NULL, NULL, 'VIEW SERVER PERFORMANCE STATE') = 1 THEN 1 ELSE 0 END";

/// The server's clock, in microseconds since the Unix epoch.
const NOW: &str = "DATEDIFF_BIG(microsecond, '19700101', SYSUTCDATETIME())";

/// The mark of when the connection of a row's session opened (`c`: [`CONNECTION`]).
const CONNECTED: &str = "DATEDIFF_BIG(microsecond, '19700101', c.connect_time)";

/// What tells the statement of a row apart: when the request arrived, its batch's handle and
/// the statement's place in it; for a session that runs nothing, its last batch's.
const MARK: &str = "CASE WHEN r.session_id IS NULL \
     THEN N'last ' + CONVERT(nvarchar(30), s.last_request_start_time, 126) + N' ' + CONVERT(nvarchar(130), c.most_recent_sql_handle, 1) \
     ELSE CONVERT(nvarchar(30), r.start_time, 126) + N' ' + CONVERT(nvarchar(130), r.sql_handle, 1) + N' ' \
     + CONVERT(nvarchar(12), r.statement_start_offset) + N' ' + CONVERT(nvarchar(12), r.statement_end_offset) END";

/// The length in characters of the running statement, or `most` where it is longer or runs to
/// the end of its batch.
fn length(most: &str) -> String {
    format!(
        "CASE WHEN r.statement_end_offset > r.statement_start_offset \
         AND (r.statement_end_offset - r.statement_start_offset) / 2 + 1 < {most} \
         THEN (r.statement_end_offset - r.statement_start_offset) / 2 + 1 ELSE {most} END"
    )
}

/// The running statement of a row, at most `most` characters: its part of its batch's text; the
/// last batch of a session that runs nothing.
fn statement(most: &str) -> String {
    format!("SUBSTRING(t.text, ISNULL(r.statement_start_offset, 0) / 2 + 1, {})", length(most))
}

/// The sessions with their requests, connections and texts.
const FROM: &str = "FROM sys.dm_exec_sessions s \
     LEFT JOIN sys.dm_exec_requests r ON r.session_id = s.session_id \
     LEFT JOIN sys.dm_exec_connections c ON c.session_id = s.session_id AND c.parent_connection_id IS NULL \
     OUTER APPLY sys.dm_exec_sql_text(COALESCE(r.sql_handle, c.most_recent_sql_handle)) t";

/// What the server is and what the login may do (`mssql::PROBE`).
pub(crate) fn probe() -> String {
    format!(
        "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), CAST(SERVERPROPERTY('EngineEdition') AS int), \
         {SEES}, ISNULL(HAS_PERMS_BY_NAME(NULL, NULL, 'ALTER ANY CONNECTION'), 0)"
    )
}

/// One server-wide counter, NULL where the server does not give it.
fn counter(name: &str, instance: Option<&str>) -> String {
    let instance = instance.map(|i| format!(" AND instance_name = '{i}'")).unwrap_or_default();
    format!("(SELECT MAX(cntr_value) FROM sys.dm_os_performance_counters WHERE counter_name = '{name}'{instance})")
}

/// The counters, and the sessions by state, each in one count only (`mssql::COUNTERS`). A session
/// waits for a lock when one of its tasks does, whatever its request says.
pub(crate) fn counters() -> String {
    let counters = [
        counter("Batch Requests/sec", None),
        counter("Page lookups/sec", None),
        counter("Page reads/sec", None),
        counter("Page writes/sec", None),
        counter("Lock Waits/sec", Some("_Total")),
        counter("Number of Deadlocks/sec", Some("_Total")),
    ]
    .join(", ");
    format!(
        "WITH w AS (SELECT DISTINCT session_id FROM sys.dm_os_waiting_tasks WHERE wait_type LIKE 'LCK[_]M[_]%'), \
         c AS (SELECT CASE WHEN s.is_user_process = 0 THEN 'b' WHEN w.session_id IS NOT NULL THEN 'w' \
           WHEN EXISTS (SELECT 1 FROM sys.dm_exec_requests r WHERE r.session_id = s.session_id) THEN 'r' \
           WHEN s.open_transaction_count > 0 THEN 't' ELSE 'i' END k \
           FROM sys.dm_exec_sessions s LEFT JOIN w ON w.session_id = s.session_id WHERE s.session_id <> @@SPID), \
         g AS (SELECT COUNT(CASE k WHEN 'r' THEN 1 END) r, COUNT(CASE k WHEN 'w' THEN 1 END) w, \
           COUNT(CASE k WHEN 't' THEN 1 END) t, COUNT(CASE k WHEN 'i' THEN 1 END) i, COUNT(CASE k WHEN 'b' THEN 1 END) b FROM c) \
         SELECT {NOW}, {SEES}, (SELECT DATEDIFF_BIG(microsecond, '19700101', sqlserver_start_time) FROM sys.dm_os_sys_info), \
         {counters}, g.r, g.w, g.t, g.i, g.b FROM g"
    )
}

/// The sessions that `which` keeps, one row for each request (`mssql::SESSIONS`).
fn sessions_where(which: &str) -> String {
    format!(
        "SELECT {NOW}, {SEES}, s.session_id, {CONNECTED}, DATEDIFF_BIG(microsecond, '19700101', s.login_time), \
         CAST(s.is_user_process AS int), s.login_name, DB_NAME(s.database_id), s.program_name, s.host_name, \
         c.client_net_address, s.open_transaction_count, \
         (SELECT MAX(DATEDIFF_BIG(millisecond, a.transaction_begin_time, SYSDATETIME())) FROM sys.dm_tran_session_transactions x \
           JOIN sys.dm_tran_active_transactions a ON a.transaction_id = x.transaction_id WHERE x.session_id = s.session_id), \
         DATEDIFF_BIG(millisecond, s.last_request_end_time, SYSDATETIME()), r.request_id, r.status, r.command, r.wait_type, \
         CASE WHEN r.session_id IS NULL THEN DATEDIFF_BIG(millisecond, s.last_request_start_time, SYSDATETIME()) \
         ELSE r.total_elapsed_time END, CAST(r.percent_complete AS int), {MARK}, {query}, CAST(t.encrypted AS int), \
         CASE WHEN s.session_id = @@SPID THEN 1 ELSE 0 END {FROM} WHERE {which}",
        // One character more than the list holds, to tell that there is more.
        query = statement("257"),
    )
}

/// Every client's session, and the server's own that others wait for.
pub(crate) fn sessions() -> String {
    sessions_where(
        "s.is_user_process = 1 OR EXISTS (SELECT 1 FROM sys.dm_os_waiting_tasks w \
         WHERE w.blocking_session_id = s.session_id AND w.session_id <> s.session_id) ORDER BY s.session_id, r.request_id",
    )
}

/// The tasks that wait for a lock, the longest first (`mssql::WAITS`).
pub(crate) fn waits() -> String {
    format!(
        "SELECT TOP ({WAIT_ROWS}) {NOW}, w.session_id, {CONNECTED}, w.wait_type, w.wait_duration_ms, w.blocking_session_id, \
         w.resource_description FROM sys.dm_os_waiting_tasks w \
         LEFT JOIN sys.dm_exec_connections c ON c.session_id = w.session_id AND c.parent_connection_id IS NULL \
         WHERE w.wait_type LIKE 'LCK[_]M[_]%' ORDER BY w.wait_duration_ms DESC, w.session_id"
    )
}

/// What the server is (`mssql::SERVER_INFO`).
pub(crate) fn server_info() -> String {
    format!(
        "SELECT {NOW}, CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), CAST(SERVERPROPERTY('Edition') AS nvarchar(128)), \
         DATEDIFF_BIG(millisecond, i.sqlserver_start_time, SYSDATETIME()), @@MAX_CONNECTIONS, i.committed_target_kb, i.cpu_count, \
         CAST(SERVERPROPERTY('IsHadrEnabled') AS int) FROM sys.dm_os_sys_info i"
    )
}

/// The statements of a tick, as `mssql::tick` reads them.
pub(crate) fn tick(want: &Want) -> Vec<String> {
    let mut all = vec![counters()];
    if want.sessions.is_some() || want.locks {
        all.extend([sessions(), waits()]);
    }
    if want.server {
        all.push(server_info());
    }
    all
}

/// Ends session `id` in the batch that checks it is still the one shown: `connected` and `login`
/// are the marks of its connection and login. One row, one word: what kept it from being sent, or
/// `sent`. A client's session without a connection is closing already. The number alone names nothing, as the server gives it again at once; and a login
/// that does not see other sessions would find none, so that is asked first.
///
/// The check and the `KILL` are two statements of one batch: a session that ends between them,
/// and whose number another one gets in that moment, would be ended in its place.
pub(crate) fn end(id: i64, connected: i64, login: u64) -> String {
    let login_mark = "DATEDIFF_BIG(microsecond, '19700101', s.login_time)";
    format!(
        "SET NOCOUNT ON; DECLARE @there int, @client int, @connected int, @connection int, @login int; \
         IF {SEES} = 0 SELECT N'unseen' ELSE IF {id} = @@SPID SELECT N'own' ELSE BEGIN \
         SELECT @there = COUNT(*), @client = MAX(CAST(s.is_user_process AS int)), @connected = COUNT(c.session_id), \
         @connection = MAX(CASE WHEN {CONNECTED} = {connected} THEN 1 ELSE 0 END), \
         @login = MAX(CASE WHEN {login_mark} = {login} THEN 1 ELSE 0 END) \
         FROM sys.dm_exec_sessions s LEFT JOIN sys.dm_exec_connections c \
         ON c.session_id = s.session_id AND c.parent_connection_id IS NULL WHERE s.session_id = {id}; \
         IF @there = 0 SELECT N'gone' ELSE IF @client = 1 AND @connected = 0 SELECT N'closing' ELSE IF @client = 0 OR @connection = 0 SELECT N'replaced' \
         ELSE IF @login = 0 SELECT N'handed on' ELSE BEGIN KILL {id}; SELECT N'sent' END END"
    )
}

/// What a read after an action asks (`mssql::session_now`): whether the login sees other
/// sessions, then session `id` as the list reads it.
pub(crate) fn session(id: i64) -> Vec<String> {
    vec![format!("SELECT {SEES}"), sessions_where(&format!("s.session_id = {id}"))]
}

/// The whole text of the statements session `id` runs, or of its last batch
/// (`mssql::QUERY_TEXT`).
pub(crate) fn query_text(id: i64) -> String {
    format!(
        "SELECT s.session_id, {CONNECTED}, {MARK}, {query}, CAST(t.encrypted AS int) {FROM} WHERE s.session_id = {id}",
        query = statement("2147483647"),
    )
}

/// The names of the databases `ids`, and whether the login may open them (`mssql::DATABASES`).
pub(crate) fn databases(ids: &[i64]) -> String {
    format!("SELECT database_id, name, HAS_DBACCESS(name) FROM sys.databases WHERE database_id IN ({})", list(ids))
}

/// The names of the objects `named` of the database `name` (`mssql::NAMES`). They are read from
/// its catalogue views, uncommitted: `OBJECT_NAME()` would wait for a schema change another
/// session has open, which is just when its table's name is needed.
pub(crate) fn names(name: &str, named: &[Named]) -> String {
    let db = quote_ident(name);
    let ids = |hobts: bool| -> Vec<i64> {
        named
            .iter()
            .filter_map(|n| match *n {
                Named::Object { id, .. } => (!hobts).then_some(id),
                Named::Hobt { id, .. } => hobts.then_some(id),
            })
            .collect()
    };
    format!(
        "SELECT N'object', CAST(o.object_id AS bigint), s.name, o.name, CAST(NULL AS sysname) FROM {db}.sys.all_objects o \
         JOIN {db}.sys.schemas s ON s.schema_id = o.schema_id WHERE o.object_id IN ({objects}) \
         UNION ALL SELECT DISTINCT N'hobt', p.hobt_id, s.name, o.name, i.name FROM {db}.sys.partitions p \
         JOIN {db}.sys.all_objects o ON o.object_id = p.object_id JOIN {db}.sys.schemas s ON s.schema_id = o.schema_id \
         LEFT JOIN {db}.sys.indexes i ON i.object_id = p.object_id AND i.index_id = p.index_id WHERE p.hobt_id IN ({hobts})",
        objects = list(&ids(false)),
        hobts = list(&ids(true)),
    )
}

/// `ids` as a list for `IN`, which takes no empty one.
fn list(ids: &[i64]) -> String {
    match ids.is_empty() {
        true => "NULL".to_string(),
        false => ids.iter().map(i64::to_string).collect::<Vec<_>>().join(", "),
    }
}

#[cfg(test)]
mod tests;
