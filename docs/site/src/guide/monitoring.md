# Server monitor

The Monitor tab shows what a connection's server says about its load and its sessions:
PostgreSQL 12 or later, MySQL 8.0.17 or later (Amazon Aurora MySQL from version 3),
MariaDB 10.6 or later and SQL Server 2017 or later, self-managed or a managed service (what differs
on SQL Server is [below](#sql-server)). On an older server the tab says there
is no server monitor there and why; `r` tries again. It reads, and acts on the server only when you
ask it to: `c` cancels a session's statement and `X` ends
a session (see [Cancelling and ending sessions](#cancelling-and-ending-sessions)).

Open it with `M` on a connection in the explorer, its menu's "Monitor" item, `Space m m`, or
`:monitor` (the explorer's connection or the active tab's; `:monitor <name>` for another one).
There is one Monitor tab per connection: opening it again goes to the one that is open.

## How it reads

The tab has a connection of its own, opened when the tab is shown (a profile that is not
connected yet connects then). It never uses a tab's query session or the explorer's, and it
never sends anything you typed. When you disconnect the profile, a shown Monitor tab says it is
not connected and stays so until `r`; Monitor tabs open when you quit are opened again with the
workspace and read once shown.
Each read is one read-only transaction (PostgreSQL) or a few read-only statements (MySQL), with
a short lock wait and a statement limit, so it never waits behind other sessions or holds them
up. MySQL's limit (`max_execution_time`) stops only a `SELECT`, and the status counters and the
replication status are read with `SHOW`, which no table can replace (the `Com_` counters, a
replica's lag and positions): the monitor gives each such statement the same limit itself. Past
it the read fails as unanswered, and the monitor opens its connection again, since the server
cannot be told to stop the statement.

- It reads only while the tab is on screen. A Monitor tab in the background, or under a dialog,
  sends nothing, and when it is shown again it reads at once; its charts show a gap for the
  time it was not looking, never a line across it. (The reads that follow a cancel or an end
  are the exception: see below.)
- One read at a time: the next one starts an interval after the answer to the last, so a slow
  server is never asked twice at once. A new Monitor tab starts with `[monitor] interval` (2
  seconds by default; 1, 2, 5, 10, 30 or 60 seconds); `+` and `-` change it for that tab only,
  and the change is not saved.
- `p` pauses (what was read stays for reading), `r` reads at once (also while paused).
- After three failures in a row (a failed read, or a connection lost or not opened) the delay
  doubles, and doubles again after each three more, up to a minute (or the interval, when that
  is longer); the next good read goes back to the interval. A failed read says why; what is
  shown is from the read before.
- Rates are worked out on the server's own clock. A restart or a statistics reset is a gap,
  never a negative rate or a spike, and the monitor's own reads are taken out of the counts.

## Overview

The server's version, provider (when the server says it is a managed service), its role (on
PostgreSQL `primary` or `standby`; on MySQL `server takes writes` or `server read-only`, from
`read_only` and `super_read_only`: the server's own setting, not the profile's), its uptime
and its connection limit; then a chart of each metric the server has (PostgreSQL's commits,
MySQL's statements, sessions, the page cache's hit share, rows read and written, pages read
from storage, and more), and the longest running sessions: those running a statement, and
those idle with a transaction open (the ten longest). A click on one shows it in the Sessions
view.

What the account cannot see is never shown as quiet. The sessions count and its `active` part
are the server's own counters on MySQL (`Threads_connected`, `Threads_running`), so they cover
every session; the longest running come from the session list, which on MySQL without
`PROCESS` holds only the account's own sessions, so the list is headed "Longest running (this
account)" and, when empty, says that no session of this account is running. On PostgreSQL
without `pg_read_all_stats` other roles' sessions show no state: the sessions count is the
least there are (`≥41/200`), the Sessions tile says how many are hidden, the list is headed
"Longest running (visible sessions)" and, when empty, says how many are hidden and what would
show them.

Under the metrics, two charts with a line per kind, coloured as the legend below each says;
the legend gives the latest figure of each line. On a narrow or short screen they become two
lines of figures in the list of metrics.

**Statements by type (MySQL).** Statements per second by type, from the server's statement
counters:

| Line | Counts |
|---|---|
| select | `SELECT` |
| insert | `INSERT`, `INSERT ... SELECT`, `REPLACE`, `REPLACE ... SELECT` |
| update | `UPDATE`, including multi-table ones |
| delete | `DELETE`, including multi-table ones |

Prepared statements count by their type, and so do statements run inside stored programs and
statements the server refused. `LOAD DATA`, `CALL` itself and other statements are in none of
the lines. The monitor's own `SELECT`s are taken out. After the monitor ends a session through
a stored procedure (on a managed service), the next point of the select line is a gap: the
procedure's own statements cannot be counted.

**Rows by operation (PostgreSQL).** PostgreSQL does not count statements by type, so its chart
counts rows instead, and says so: rows read (rows scanned and index entries returned, for any
statement, including the scans of an `UPDATE` or a `DELETE`), inserted, updated and deleted per
second. One `UPDATE` of ten thousand rows is ten thousand; rows of rolled-back transactions,
of triggers and of cascades count too, and the lines are not parts of one total. A session
publishes its counts after its transaction ends (at most about once a second), so a long one
shows when it is done. The read line includes a few rows per read of the monitor's own (about
one per database). With `track_counts` off the chart says it is not available, rather than
drawing zero.

**Sessions by state.** The sessions of each state at each read, counted by the server (not from
the list, which leaves idle sessions out). On PostgreSQL: running, waiting for a lock, idle in
a transaction, idle, background processes, and unknown (sessions the account cannot see, or
with activity tracking off; shown only when there are some, never counted as idle). On MySQL,
by the session's command: query (`Query`, `Execute`), sleep, daemon, connect (`Connect`,
`Connect Out`), binlog dump (replicas reading from this server) and other. Without the
`PROCESS` privilege MySQL lists only the account's own sessions, and the chart's title says
"this account only". The monitor's own session is left out.

## Sessions

Every session the account may see, the longest running statement first. `s` sorts by the next
column and `S` the other way (a click on a column's name sorts by it), `/` filters by user,
database, application, client, state or statement, `j`/`k` select. Sessions waiting for a lock,
and transactions idle for over a minute, are marked; the monitor's own connection is dim.

Idle sessions are not listed until `a` lists them too:

- PostgreSQL counts them ("12 idle not listed"). An idle session that blocks a waiting session
  (holding an advisory lock, say) is listed anyway.
- MySQL says that idle sessions are not listed, without a count. A session idle with a
  transaction or a lock open is listed anyway. Where the account cannot tell whether an idle
  session holds one (see [What the account sees](#what-the-account-sees)), every idle session is
  listed, as `idle ?`, whatever `a` says.

`Enter` shows the selected session in full: its client, application, kind, what it waits for,
when its transaction and statement started, and its statement. The list holds the first 256
characters of a statement; the details read the rest of a longer one, once, by a read of its
own. The whole text is shown only while it is still that session's statement:

- PostgreSQL tells it by the session's and the statement's start, to the microsecond. An idle
  session's last statement counts too.
- MySQL and MariaDB tell a statement's start in whole seconds only, and a session can move it
  (`SET timestamp`), so a start cannot tell one statement from a later one that begins alike.
  The whole text is read only of a running statement the list named by its statement event
  (`performance_schema.events_statements_current`), and shown only when that same event still
  runs after the text was read. Without the statement events (the performance schema off, its
  `events_statements_current` consumer off, or no `SELECT` on it) the details show the start
  and say what would show the rest.

When the session has ended, runs another statement, or the account cannot tell, the details say
which and show only the start. Where the server itself may have cut a statement (PostgreSQL
keeps only `track_activity_query_size` bytes, MySQL's process list the first 64 KiB), that is
said.

The statement is shown in the editor's syntax colours (the connection's dialect) and laid out
for reading by the editor's SQL formatter: only the blanks between its words change, and a line
above it says so. `f` shows it as the server sent it, and `f` again laid out. It is shown as sent,
with a line saying why, when only its start is known (the list's 256 characters, or a statement
the server may have cut: a layout would hide where it stops), when a layout would change more
than its blanks, and when it is over 64 KiB.

The monitor's own connection is listed as `this monitor` and its details name it: its
statement is the monitor reading the server, and it cannot be cancelled or ended.

`o` opens the statement in a new console of the connection, in that session's database, without
running it (the other session's search path and settings are not known, and the status line
says so). `y` copies it. Both take the server's text (never the layout), the whole of it once
the details have read it, else the start; `o` then says that only the start was read, and `y`
copies nothing and says why: run alone, the start of a statement (a cut `WHERE`) could change
more rows than the whole one.

## Locks

`3` shows who waits for whom as a tree: each session or transaction on one line, under the one
it waits for, the roots (those that wait for nobody) first, the one with the most sessions
behind it at the top. A waiter's line says what it waits for (the lock mode and what it is
on: a table, a row, a transaction) and since when; a root's says what it holds and how long
its transaction has been open. A session waiting for more than one says which others it also
waits for. `j`/`k` or a click select a line, the selected line is shown in full below the tree
(up to three lines) when it is wider than the view, `b` goes to the root blocker of the
selected wait, `Enter` shows the session in full, and `o` and `y` take its statement as in the
Sessions view.

The tree comes from what the server says:

- PostgreSQL names each waiter's blockers (`pg_blocking_pids`), asked for the 50 longest waits
  only; when more sessions wait, the view says how many are left out. What each waits for and
  what its blockers hold come from `pg_locks`, read only while the Locks view is shown and at
  most every 5 seconds (or every interval when it is longer), and not at all while no session
  the account sees waits: each read asks the server's lock manager for all its locks. The view
  says when that was last read.
- A prepared transaction (`PREPARE TRANSACTION`) holds its locks with no session: when a
  waiting session waits for it, it is a root of its own, with its id, owner, database and age
  (prepared transactions that block nobody are not listed). Only `COMMIT PREPARED` or `ROLLBACK
  PREPARED` with its id ends it; the monitor does not offer them.
- MySQL names the blockers of row lock waits (`performance_schema.data_lock_waits`); what such
  a wait is on is not read (`data_locks` would make the server go through every lock it holds,
  millions in a large transaction), so the line says it waits for a row lock and the statement
  shows on which table. The blocking transaction's session is the one that has it now (from
  `INNODB_TRX`, which needs `PROCESS`): a prepared XA transaction whose session went on to
  other work is shown as a transaction with no session, and without `PROCESS` only the
  transaction is named. Row lock waits are read only from MySQL 8.0.38 in 8.0, and from 8.4 (on
  older versions reading them can stall a busy server), and only when the monitor's connection
  confirms the server: the version its greeting and `VERSION()` report is the same, and the
  connection reaches the server directly. Behind a proxy that reports another version, or a
  pooler whose next read may reach another server, they are said not to be read. For metadata locks (an `ALTER TABLE`
  waiting for a long transaction, `FLUSH TABLES WITH READ LOCK`) MySQL does not name the
  blockers: the tree shows the sessions holding a lock on the same object that the
  request cannot be granted beside, as the server's lock manager decides it, and says that
  they may block it. With more than one such holder, `b` does not pick one. A request waiting
  behind another request rather than a granted lock is shown waiting, its holder not found.
  Both lock tables are read only while the Locks view is shown, at most every 5 seconds, and
  only when a session may be waiting for a lock.
- A wait in a cycle (a deadlock the server has not broken yet) is shown once, from its
  smallest session, and marked.

## Replication

`4` shows what the server says about its replication. It is read when the view is shown, with
`r`, and then at most every 10 seconds (the interval when it is longer) while the view stays
shown, on a read of its own: when it fails, the view says why and keeps the last good one, and
the other views read on. `j`/`k` scroll.

- **Role**: a replica (a PostgreSQL standby in recovery, a MySQL server with replication
  channels or a secondary of its replication group), a PostgreSQL logical subscriber, a
  primary (servers take changes from it and it takes none, or its group's primary), or not
  replicating. When the account may not
  read what would tell, the view says it cannot tell, never "not replicating".
- **What it takes changes from**: on a PostgreSQL standby, where its WAL receiver streams from
  and through which slot, whether replay runs or is paused, the log positions received and
  replayed, and when the source was last heard from. Without a WAL receiver the standby replays
  only what it has, or reads from an archive, and the view says so. On a MySQL replica, each
  channel's source, whether its receiver (I/O thread) and applier (SQL thread) run and what
  they are doing, the last heartbeat, the last transaction fetched and applied, the GTID sets
  received and executed (their first 600 characters), a delay set on purpose, and the last
  error of each side.
- **The servers that take changes from it**: a PostgreSQL primary lists its WAL senders: the
  standby's name and address, its state and sync state, how much it has not replayed yet, the
  write, flush and replay lags while they are measured, and its last reply. A MySQL source
  lists the replicas connected to it (their address, account and what the sending thread
  does); their lag is read on each replica.
- **Slots** (PostgreSQL): each replication slot, whether its consumer is connected, how much log
  it keeps, and its `wal_status` (from 13). A slot whose consumer is away keeps log that
  grows, and is marked.
- **Subscriptions** (PostgreSQL logical replication): each subscription of the server, whether
  its apply worker runs, the position it received and when the publisher was last heard from.
- **Group replication** (MySQL): the members of the group, their state and role.

How far behind is said only as far as the server can tell:

- PostgreSQL: a standby that has replayed all it received says so; else how many bytes it has
  received and not replayed yet. The age of the last replayed transaction is shown apart, on
  the primary's clock, because it grows on a primary with nothing to write too: it is never
  given as the lag.
- MySQL: `Seconds_Behind_Source` only measures the applier against what the receiver fetched,
  so 0 can hide a receiver that is behind or stalled. The view shows the receiver's state and
  its last heartbeat next to it (a source sends one only while it has nothing else to send),
  and says when the receiver does not run. Where the server gives the receiver's and the
  applier's places in the source's binary log (shown as "source log read to ... applied to
  ..."), a channel has applied all it received only where they are the same:
  `Seconds_Behind_Source` is 0 also while events of the same second wait. Without them, a
  channel is taken as caught up only while its applier runs with `Seconds_Behind_Source` NULL
  and no transactions left by the GTID sets. Where every transaction carries a GTID
  (`gtid_mode` `ON`) it counts the transactions received and not applied yet from the GTID
  sets, which never prove that nothing
  is left (a channel may take transactions without GTIDs); a NULL is never shown as 0.

On Amazon Aurora the cluster's own replicas share its storage and are not listed by these
views; the view says so, and gives the role as cannot tell rather than not replicating.

## The server in full

`i` shows what the server is, over any view: its whole version line, its provider (read from
the server, never guessed from its host name), its role (as in the Overview), when it started, its
connections now and its limit, the size of its page cache, and the settings that decide what
the monitor can read (PostgreSQL `track_activities`, `track_counts`,
`track_activity_query_size`, `track_io_timing` and `wal_level`; MySQL `performance_schema`,
`server_id`, `gtid_mode`, `log_bin` and `super_read_only`). A setting that leaves the monitor
less to read (`track_activities`, `track_counts` or `performance_schema` off) is marked with
what it hides; `track_activities` and `track_counts` are read as the monitor's own connection
has them, and another session's may differ. `i` or `Esc` closes it.

## Cancelling and ending sessions

In the Sessions view and on a session's line in the Locks view, `c` cancels the selected
session's statement (the session stays) and `X` ends the session (its open transaction is rolled
back); the question names the session. In the other views they ask you to select a session first.
The action menu (`Space Space`, a right click) lists both, dimmed with the reason when they
cannot be sent:

- the profile is read-only (or its environment cannot be read), or the row is the monitor's
  own connection;
- a cancel of a session that runs no statement;
- a server process, a replication connection or a parallel worker (cancel its leader instead);
- on PostgreSQL, a session whose start and statement the account may not see (without
  `pg_read_all_stats`), and an end of a session whose statements are not tracked
  (`track_activities` off);
- an end of an idle session behind a pooler (below);
- a row read before the monitor reconnected: read it again first.

- A cancel on PostgreSQL asks one line on the status line: only `y` sends it, any other key
  sends nothing. Ending a session, and a MySQL cancel of anything but a plain read, opens a
  dialog that names the session, its client, state, transaction and statement, and what the
  action can leave behind. `Enter` keeps the session as it is; only `y` sends.
- Both are refused on a read-only environment, and never sent to the monitor's own connection.
- When the session is one of your own query tabs, the question names the tab; the cancel is the
  same guarded cancel, sent by the monitor, and the tab's statement ends with the server's
  cancel error. The name is a hint: each query tab of the connection reports its session id
  while a Monitor tab of it is open, and the id is checked against the row's user, database and
  application name. Where the server does not list the application, as MySQL, the tab is not
  named. Ending your own tab's session closes that tab's session, and the dialog says so.
- Nothing is sent to a session other than the one you acted on. The action carries the session
  and its statement as the row showed them, and is sent only if they are still there.
  PostgreSQL checks the session's start and the statement's start in the same statement that
  sends the signal. MySQL reads the session first and sends `KILL` right after (a few
  milliseconds apart): a cancel checks the statement's event in `performance_schema`, or,
  without it, the statement's text and times (a weak check: the same text may be a new run of
  it, and the dialog says so); an end checks the session only. Both also check its account, and
  its thread (`THREAD_ID`, from `performance_schema.threads`): MySQL gives a later session the
  same id while it runs, so without `SELECT` on `performance_schema.threads` nothing is sent, and
  the answer says what to grant (to the monitoring account; reopen the Monitor tab after, as
  what it may read is asked when it connects). Another account shown now than in the row (also
  the same session inside a `SQL SECURITY DEFINER` routine) sends nothing either. An action asked for before the monitor reconnected is dropped.
- MySQL: an action is sent only on a monitor connection the server confirms is direct. Each of
  datarig's connections carries a marker of its own (the `datarig_session` connection
  attribute), and the read right before the action also reads where the server lists the
  monitor's marker in `performance_schema.session_account_connect_attrs`: on the monitor's own
  id, the one its login gave, or nothing is sent (a proxy in between could send the read and the
  action to different servers). A monitor connection not confirmed when it opened offers no
  action at all.

Until the server answers, the status bar says what is waited for and for how long. On SQL Server an
answer that does not come within about eight seconds counts as lost, and the monitor connects again.

Sent is not done. The answer says what the server said: refused (with the privilege it needs),
nothing sent (the session ended, another session took its id, it runs another statement),
sent, or sent with its answer lost. A sent action is then confirmed by reads of the session 1, 3
and 10 seconds after the answer, whether the tab is shown or not. A session ended is confirmed
when a read no longer finds it; the reads stop once the outcome is known. A statement is called
cancelled only when the server says so: MySQL error 1317 for that statement, read from
`performance_schema`'s statement history when its consumers are on. Otherwise, and always on
PostgreSQL, the read says the statement ended after the cancel was sent, since it may have
finished on its own.

On managed services:

| Server | Used when `KILL` is refused | To act on other accounts' sessions |
|---|---|---|
| PostgreSQL | none | `pg_signal_backend` |
| Amazon RDS and Aurora PostgreSQL | none | `rds_superuser` or `pg_signal_backend` |
| Google Cloud SQL for PostgreSQL | none | `cloudsqlsuperuser` or `pg_signal_backend` |
| Google AlloyDB | none | `alloydbsuperuser` or `pg_signal_backend` |
| Azure Database for PostgreSQL | none | `azure_pg_admin` or `pg_signal_backend` |
| MySQL | none | `CONNECTION_ADMIN` |
| Amazon RDS and Aurora MySQL | `mysql.rds_kill_query`, `mysql.rds_kill` | `CONNECTION_ADMIN` |
| SQL Server | none | `ALTER ANY CONNECTION` |

The provider is read from the server: on PostgreSQL Amazon RDS, Aurora, Google Cloud SQL,
AlloyDB and Azure are recognised, on MySQL Amazon RDS and Aurora. Another managed MySQL service
is treated as a self-managed server: plain `KILL`, and a refusal names `CONNECTION_ADMIN` (and
`SYSTEM_USER` as well, when the session's account holds it).

When the server refuses to signal a session of the provider's own service accounts
(`rdsadmin`, `cloudsqladmin` and `azuresu` on PostgreSQL, `rdsadmin` and `azure_superuser` on
MySQL), the answer says so. On PostgreSQL a session of your own role can be signalled without
these, and a superuser's session only by a superuser.

Behind a pooler (PostgreSQL), a server session can serve any client. Unless the monitor's own
connection is known to reach the server directly, ending a session is refused unless it runs a
statement, and the dialog warns that it may serve another client by the time it ends.

`L` shows the action list under the sessions (in the Sessions view, when there is room): the
newest six actions, each with when it was sent, what it was, the session and the start of its
statement, the server's answer and what the reads after it showed. A read after an action that
gets no answer within 30 seconds is given up on, the list says so, and the next one goes when
due. It is kept for the tab's life and never written to disk.

## MariaDB

MariaDB keeps the tables MySQL's monitor reads of the process list and InnoDB, so most views
read as on MySQL; what differs:

- The session list comes from `information_schema.PROCESSLIST`, which takes the server's thread
  list mutex while it is read; each statement of the monitor runs under `max_statement_time`
  (the tick's limit), `SHOW` included.
- Row lock waits come from `information_schema.INNODB_LOCK_WAITS` with `INNODB_TRX` (both need
  `PROCESS`), on every supported version.
- Metadata lock waits, and which statement a session runs, need `performance_schema` on, which
  MariaDB ships off; the Server view says so when it is off.
- Replication: each replication connection (`SHOW ALL REPLICAS STATUS`, which needs `SLAVE
  MONITOR`) is a channel named by its connection name; its GTID positions (`Gtid_IO_Pos`,
  `Gtid_Slave_Pos`) are shown as the server writes them, and when it last heard from its source
  is not reported. `max_statement_time` does not stop this statement, so the monitor gives it
  the same limit itself, as on MySQL. The replicas connected to it are its binary log dump threads.
- `c` and `X` work as on MySQL, with the same checks and questions. The monitor's connection is
  confirmed to reach the server directly, and a session told apart from a later one, through the
  performance schema. With it off (as MariaDB ships) `c` still cancels a running statement: the
  read right before finds the statement's query id and the monitor's own connection id. Only
  when the session still runs the statement the row showed and the server gives the monitor the
  id its connection was greeted with does one statement go: it checks all of that again on the
  server that runs it, and only then sends `KILL QUERY ID` there (a query id is that server's own
  counter, so the check and the cancel never go to two servers). It never ends a session. A statement that
  ended in the meantime is reported as not sent. `X` stays refused there, nothing is sent, and the
  refusal says turning performance_schema on allows it. On
  Amazon RDS for MariaDB a refused `KILL` goes through `mysql.rds_kill_query` and
  `mysql.rds_kill`. A refused action names `CONNECTION ADMIN`, the grant that allows it.

## SQL Server

The views and keys are the same. What differs:

- **Permission.** A SQL Server login without `VIEW SERVER PERFORMANCE STATE` (`VIEW SERVER STATE` before SQL
  Server 2022) sees only its own session, so the tab says which one it needs and shows nothing else. Once it
  is granted, `r` reads again. Taken away while the tab is open, the tab clears and says so.
- **Overview.** Batches per second (a batch may hold several statements), sessions by state, cache hits,
  pages read and written, lock waits and deadlocks. The server counts neither rows nor statements by type,
  so those charts are not there.
- **Batch age.** The server tells when a batch arrived, not when the statement in it started, so the
  column counts from the batch. The statement shown is the one that runs now, not the whole batch. A
  statement with simple values may be shown as the server keeps it, with `@1` in place of a value.
- **Idle sessions** show their last batch. That need not be the one that took a lock they still hold.
  For a query tab of datarig it is often datarig's own question about the transaction: the list then says
  so, or, for a tab of this window, names the tab and what it did last:
  the statement it ran, or the changes of a result it applied after it.
- **Locks** are read with every read of the view. Each waiting session is shown with everyone the server
  names as blocking it (one of them may itself only be ahead in the queue), and with the table and index it waits
  for. A name the login may not read is shown by its number. Two owners that are no session have a line
  of their own: a distributed transaction whose session has gone, and one whose recovery the server put off. They
  cannot be ended here.
- **`c` is not there**: SQL Server has no command that stops only another session's statement. `X` ends the
  session.
- **`X`** runs `KILL`, which needs `ALTER ANY CONNECTION`, for your login's own other sessions too. It is sent
  only if the session still has the connection and the login the row showed, as the server gives a number again at
  once. The check and the `KILL` are two statements of one batch, so a very short moment between them remains.
- **The rollback** after it can take as long as the changes did, and the locks stay until it is done. The reads
  after it say how far it is by the server's estimate. For a session that ran nothing the server shows no
  rollback, so datarig says that it may still be going on.
- **Connection pools.** A pool that hands a connection to its next user gives it a new login time. Such a
  session is not ended, as it is no longer what the row showed; read the list again.
- **Replication** is not read yet ([#1289](https://github.com/DokaDev/datarig/issues/1289)): the view says so, and
  that whether the server replicates is not known.
- **Azure.** Azure SQL Managed Instance is read as SQL Server is, but it is not tested. Azure SQL Database, and
  a server whose engine edition datarig does not know, are refused
  ([#1290](https://github.com/DokaDev/datarig/issues/1290)).
- Times are worked out by the server from its local clock. When that clock is moved (daylight saving time), an age
  that spans the change is off by as much, or not shown.

## What the account sees

What the account may not see is said in the tab, with what would show it, never shown as
nothing:

| Server | Without | The tab shows |
|---|---|---|
| PostgreSQL | `pg_read_all_stats` (or superuser) | other roles' sessions without their state, statement and times, and their lock waits out of the Locks view |
| MySQL | `PROCESS` | only the account's own sessions |
| MySQL | `PROCESS`, `SELECT` on `performance_schema`, or the metadata lock instrument (`wait/lock/metadata/sql/mdl`) | an idle session as `idle ?`: whether it holds a transaction open is not known |
| MySQL | enough `performance_schema` thread slots (`performance_schema_max_thread_instances`) | that the list may miss sessions |
| MySQL | `SELECT` on `performance_schema` | the Locks view without who blocks a row lock wait, and without metadata lock waits |
| MySQL | `SELECT` on `performance_schema.threads` (then reopen the Monitor tab) | no cancel or end is sent: a session cannot be told apart from a later one given the same id |
| MySQL | the metadata lock instrument (`wait/lock/metadata/sql/mdl`) | the Locks view without metadata lock waits |
| MySQL | 8.0.38 or later in 8.0, or 8.4 or later | the Locks view without who blocks a row lock wait (on older versions reading it can stall a busy server, so it is not read) |
| MySQL | a connection that confirms the server's version and reaches it directly | the Locks view without who blocks a row lock wait (the server that answers may be a version whose read stalls it, so it is not read) |
| PostgreSQL | `pg_read_all_stats` | WAL senders and the WAL receiver without their state and positions (a standby's received and replayed positions still show) |
| MySQL | `REPLICATION CLIENT` | that whether the server takes changes from another is not known |
| MySQL | `PROCESS` | that the servers taking changes from it are not known (only the account's own sessions are listed) |
| SQL Server | `VIEW SERVER PERFORMANCE STATE`, or `VIEW SERVER STATE` before SQL Server 2022 | nothing but the permission it needs |
| SQL Server | access to a database, or to a table in it | what a session waits for by its number there, without its name |
| MySQL | `SELECT` on `performance_schema` | that each channel's last heartbeat and last transaction, and a group's members, are not known |
