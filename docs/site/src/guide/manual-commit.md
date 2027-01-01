# Manual commit

With `commit = "manual"` in an [environment](environments.md), what you change waits for you:
datarig opens a transaction right before the first statement that may write, and it stays open
until you commit or roll it back. **datarig never sends a `COMMIT` on its own** for what
you run or edit (an [import](import.md) commits its own transaction, on a connection of its own); on MySQL,
statements that commit by themselves are covered [below](#limits). The default,
`commit = "auto"`, commits each statement that runs outside your own `BEGIN` block by itself.
Manual commit works on PostgreSQL, MySQL, MariaDB, SQL Server and, from 0.65.0, on SQLite. Up to
0.64 SQLite profiles committed as `auto` does whatever the environment said; after an update from
such a version, the first transaction datarig opens on a SQLite file says once that writes wait now. To keep the old way,
give those profiles an environment with `commit = "auto"`.

```toml
[policy.staging]
commit = "manual"
tx_idle_warning = "5m"
tx_idle_rollback = "30m"
```

The `staging` and `prod` presets commit by hand in a new setup. Environments you already have
(and any without the key) stay automatic until you change them.

## When the transaction opens

- **Reads before the first write keep nothing open.** A plain read (a `SELECT` the paging
  allowlist takes, `SHOW`, …) runs as it does with automatic commit.
- Anything not known to be a plain read opens the transaction: writes, DDL (PostgreSQL),
  `SELECT … FOR UPDATE`, a `SELECT` that calls a function of yours or a volatile one, `CALL`,
  `DO`, an `EXECUTE` of a prepared write, text the parser rejects. Session settings,
  transaction control and `EXPLAIN ANALYZE` (rolled back anyway) never open it.
- Once open, every statement of the tab runs in it, reads too: in
  `SELECT …; UPDATE …; SELECT …` the transaction opens before the `UPDATE`, and the last
  `SELECT` sees the update. Results read in it are labelled uncommitted.
- Your own `BEGIN` still works as before, with the server's rules.
- With `read_only = true` no transaction ever opens, because every write is refused first.

**PostgreSQL.** DDL is transactional, so `CREATE`, `ALTER` and `DROP` roll back with the rest.
Until then they hold their locks, and Messages says so: the lock mode for the common cases
(`ALTER TABLE … ADD COLUMN`, `DROP TABLE` and `TRUNCATE` hold an `ACCESS EXCLUSIVE` lock, so
other sessions' reads of the table wait; `CREATE INDEX` a `SHARE` lock, so their writes wait).
Opening the transaction goes out with the statement, without an extra round trip.

**MySQL.** DDL (and `LOCK TABLES`, `START TRANSACTION`, …) commits the open transaction by
itself and cannot be rolled back. It never opens a transaction. With changes pending it asks
first, saying what it would commit ("first commits the open transaction: 3 statements (120
rows)"; `Enter` leaves it unrun, `y` runs it). `START TRANSACTION` costs one more round trip, on
the first write of each transaction only.

**SQL Server.** DDL is transactional, as on PostgreSQL. `BEGIN TRANSACTION` goes out as a
request of its own right before the first write (put before the statement it would break one
that must start its batch, such as `CREATE PROCEDURE`), so it costs one more round trip, on the
first write of each transaction only. Your own `BEGIN TRANSACTION` inside it nests, and the
status bar then shows the levels (`2 levels (@@TRANCOUNT)`; your own `COMMIT` ends only the
innermost one): commit (`c`) commits every level, and roll back (`r`) rolls back all of it, as a `ROLLBACK`
does. With `IMPLICIT_TRANSACTIONS ON` the server opens transactions by itself, as it always
does with that setting.

**SQLite.** DDL is transactional. The transaction opens with `BEGIN IMMEDIATE`, so it holds the
file's write lock from its first statement: no other program, and none of your other tabs, can write
to the file until you commit or roll back, and the status bar says `file locked`. If another
program holds the lock, the statement waits as long as the profile's lock wait and then fails with
nothing opened. A query never opens it, whatever it calls. What large changes and a journal mode
mean for programs that read the file is on [SQLite](sqlite.md#manual-commit).

## Commit, roll back, look

| Keys | Command | What it does |
|---|---|---|
| `Space x c` | `:commit` | Commit |
| `Space x r` | `:rollback` (`:rb`) | Roll back |
| `Space x s` | `:tx` | What the open transaction did: its statements with their rows and times, how long it has been open and idle; `c` commits, `r` rolls back, `Esc` closes |

They work for your own `BEGIN` too, and are in the action menu. They are refused while a
statement runs in the tab, and a transaction that failed can only be rolled back.

The summary closes by itself when its transaction ends without it (rolled back for sitting idle,
its connection lost). For about a second after, the keys that answer questions (`c`, `y`, `n`,
`1`) do nothing in the results or the explorer and say so ("The transaction ended; its summary closed · c
ignored"): a `c` meant to commit does not open the chart.

While a transaction is open the tab shows `◆`, the explorer shows `◆` after its profile, and the
status bar shows something like `◆ TX open · 5 statements, 3 changes · 120 rows · 4:12`, all in the
theme's warning colour: every statement of yours that ran in it, how many of them may have written,
the rows they changed and the time since it opened (with `idle 1:30` once it has sat idle a
minute). Reads count as statements only. `BEGIN` and `SAVEPOINT`, a statement that failed and what
datarig reads on its own (a row count, the next page, an export) are not counted. After a
`ROLLBACK TO` of yours the numbers still say what ran, not what is left. In a narrow terminal the
line gets shorter: the rows go first, the number of changes never does.

One statement can commit the open transaction and begin another: dynamic SQL on SQL Server
(`EXEC('COMMIT; BEGIN TRANSACTION; …')`), or a procedure on MySQL and MariaDB. datarig then says what became
of the changes before it: "Statement 1 committed the 2 changes before it and began a new transaction, whose
changes are not counted". Part of that statement may have run before the new transaction began, so the status bar, `:commit`
and `:rollback` give no number for that transaction: `◆ TX open · 1 statement · changes not counted · 0:12`.

- SQL Server says itself how the transaction ended.
- MySQL and MariaDB don't. datarig compares how many transactions the session began, committed and rolled back
  before and after the call (`SHOW SESSION STATUS`, which needs no privilege). When that does not tell, it says that the
  transaction may have ended and that you should check the data: for example when a procedure rolls back and begins
  again, or without autocommit when it runs DDL or a `SET`.
  These questions are statements in your session, asked for a `CALL` or an `EXECUTE` while a transaction is open (or
  autocommit is off). As after any `CALL`, where datarig asks for the session's settings, `ROW_COUNT()` and
  `FOUND_ROWS()` then speak of the question, not of your call, also inside the procedure; and `SHOW WARNINGS` right after it
  shows nothing, on MariaDB too. `LAST_INSERT_ID()` stays as it was.

```text
{{#include ../screens/tx-uncommitted.txt}}
```

## Settings

Per environment, in its form (Commit, Idle warning, Idle rollback) or in `[policy.<env>]`:

| Key | Values | Default |
|---|---|---|
| `commit` | `"auto"`, `"manual"` | `"auto"` |
| `tx_idle_warning` | a duration (`"90s"`, `"5m"`, `"1h"`; at least 10 s) or `"off"` | `"5m"` |
| `tx_idle_rollback` | a duration (at least 10 s) or `"off"` | `"30m"` |

- **`tx_idle_warning`**: once an open transaction has sat idle that long, datarig warns once
  (again only after it ran something and sat idle again). Its `◆` becomes `◆!` in the error
  colour in the tab bar, the explorer and the status bar, and the status bar adds
  `idle 5:00 · holding locks` (the locks once something may have written). When it will end by
  itself, the status bar counts down: `rolls back in 25:00`, or `session closes in 4:30` with a
  shorter `idle_disconnect`. With another tab in front it names the tab:
  `◆! tab 3: rolls back in 4:30`. The warning never ends anything.
- **`tx_idle_rollback`**: a transaction opened for manual commit that sat idle that long is
  rolled back, and the connection stays. datarig sends `ROLLBACK` on the tab's session, which
  releases its locks, and once the server confirms it says how many changes were undone. A
  minute before (half the limit under two minutes) datarig warns, unless `tx_idle_warning`
  already did, and the status bar counts down. The limit is the one the transaction began with.
  Time asleep counts once the machine wakes. With a shorter `idle_disconnect`, that closes the
  session first. Your own `BEGIN` is not covered.
  - If the `ROLLBACK` fails or gets no answer in time (10 s; 60 s on MySQL and SQL Server, whose
    rollback can take about as long as the writes did), datarig closes the tab's session instead and says
    so; the server rolls back once it sees the session end.
  - PostgreSQL also gets a server-side limit 30 s later than datarig's
    (`SET LOCAL idle_in_transaction_session_timeout` with the `BEGIN`, so `"30m"` sets 1830 s).
    It ends with the transaction, so nothing stays on a pooled connection, and acts only when
    datarig could not: the laptop asleep, datarig killed or stuck, the tunnel gone. `"off"`
    leaves the server's setting.
  - MySQL, SQL Server and SQLite have no such limit of their own, so there the rule holds
    only while datarig runs and the machine is awake.
- The rule is read at each run. Switched to `"auto"` while a transaction is open, that
  transaction stays until you end it, and datarig says so.

## When a run fails

- **PostgreSQL**: each run in the open transaction goes under a savepoint of its own (no extra
  round trip). A run that fails or is cancelled is undone, and the transaction keeps what
  earlier runs did; it does not become aborted. Your own `BEGIN` block has no such savepoint: a
  failure aborts it, as PostgreSQL does.
- **MySQL**: the server undoes only the statement that failed. A deadlock (or a lock wait
  timeout with `innodb_rollback_on_timeout`) rolls back the whole transaction, and datarig says
  how many changes are gone.
- **SQL Server**: no savepoint either (it could not stop what follows). Most errors undo only
  the statement that failed; with `XACT_ABORT ON`, a deadlock or an error that aborts the batch
  the server rolls back the whole transaction, and a transaction a `TRY` … `CATCH` left
  uncommittable is rolled back by the server as the batch ends. datarig asks the server after
  each failure and each cancel, and says when the transaction is gone: with `XACT_ABORT ON` a cancel rolls
  it back too. A procedure or dynamic SQL that commits
  the transaction is said too.
- **SQLite**: each run in a transaction opened for manual commit goes under a savepoint, as on
  PostgreSQL, so a run that fails is undone and the earlier ones stay. Some failures end the whole
  transaction in SQLite (`RAISE(ROLLBACK)`, `ON CONFLICT ROLLBACK`, a write that was stopped):
  datarig says how many changes are gone, and asks before `Ctrl+C` does that.
- A run that opened the transaction and then fails rolls it back at once: nothing of it is
  kept.

**Statements that cannot run in a transaction** (PostgreSQL `VACUUM`,
`CREATE INDEX CONCURRENTLY`, `CREATE DATABASE`, `ALTER SYSTEM`, …) are refused while a
transaction is open ("Commit (c) or roll back (r) first"). With manual commit and none open they ask
first: they run at once and cannot be rolled back. A procedure or `DO` block that ends
transactions itself fails inside the transaction; when it was the first write, datarig rolls
back and asks whether to run it once outside one.

**How a commit ends**: committed, with the count, rows and time in Messages; or refused by the
server (a deferred constraint, a serialisation failure), which then rolls back, with its error.
A PostgreSQL transaction that had failed is reported as rolled back, never as committed. When the
server says that the transaction is still open after a commit or a rollback that did not happen (on
PostgreSQL one that a cancel stopped), datarig says that instead, and you end it yourself.
SQLite refuses a commit while another program reads the file (not in WAL mode) or while a deferred
foreign key is broken: the transaction stays open, and a second commit works once the reason is gone.
After a commit that a reader held up, no program can start to read the file until you commit again or roll
back, so do not leave it at that. When the connection ends while a commit is on its way, whether it happened is not known, and
datarig says so: check the data. A change that is not there yet may still come, while the server has
the lost session open.

## Editing data

An Apply of [edited data](editing.md) follows the same rules. With manual commit and no
transaction open, it opens one and leaves it open ("Opens a transaction; nothing is
committed."). Inside an open transaction, yours or one opened for manual commit, it runs under
the savepoint `datarig_apply` and commits nothing ("Runs inside the open transaction; nothing is
committed.").
On PostgreSQL a cancel (`Ctrl+C`) there reaches the server only while one of the Apply's
statements runs: one that landed before the savepoint was set would abort your transaction, so
a cancel asked then waits, and the Apply stops before its next statement ("Apply cancelled;
nothing was applied."), your transaction as it was. So do the reads datarig runs there under a
savepoint of its own: a row count, a count of a column's values, a statement run again to page
on, an export and `EXPLAIN ANALYZE`. A cancel asked before the savepoint is set, or while it is
undone, waits, and the read ends cancelled; one asked while the read itself runs stops it; one
asked once the read is done and its savepoint released comes too late, and the read's answer
stands. A cancel already on its way is waited for until the server has taken it in, up to
10 seconds. When the server does not confirm it by then (a slow tunnel), datarig goes on and
says so in Messages: the cancel may still stop what runs next in the session, your open
transaction included, and the server then says what it stopped.

- The status line question says so: "Apply 1 change to shop.users (1 update)? Opens a
  transaction; nothing is committed.  y apply · any other key cancels".
- The status bar counts the Apply's writes in the open transaction, and `:tx` lists it as one
  entry, "Apply (3 changes)".
- Until the transaction ends the result shows `applied · not committed`. A commit keeps the
  values shown (`applied · re-run to refresh`).
- A rollback (yours, the idle rollback, the server's) drops them: "The
  transaction was rolled back; the applied changes are gone". So does the end of the session: "The
  session ended before a commit of its transaction was confirmed". A transaction that ended in a way
  the app cannot tell (a `PREPARE TRANSACTION`, a procedure) drops them too.
- A `SAVEPOINT`, `RELEASE` or `ROLLBACK TO` you run drops them as well ("A savepoint statement
  ran; re-run the query to see the table").

## Closing, disconnecting, quitting

Closing a tab, disconnecting, quitting, switching a tab's connection or database with `:use`,
or deleting the profile with a transaction open asks first, with what it holds:

- `c` commits first, `r` rolls back first, `y` goes on anyway (the server rolls back), `Enter`
  or `n` stays. A failed transaction cannot commit: when every one the answer ends failed, it
  offers only `r` and `y`; when only some did (quitting or disconnecting with several tabs),
  `c` rolls those back and commits the others, and the question names them.
- After `c` or `r` it goes on only once the server confirmed; one that fails stops there.
- While a commit is on its way the question says so. `c` waits for it and then goes on. On a SQLite
  file `r` stops the commit and rolls back; if the commit got through first, datarig says that the
  changes are saved and closes nothing. On a server, which may have the commit already, `y` goes on
  without knowing how it ended.
- Quitting with several tabs ends them one at a time and stops at the first that fails.

A signal (SIGTERM, SIGHUP, the terminal gone), a crash or a kill cannot ask: the connection
closes and the server rolls back. No transaction comes back with a restored workspace.

## Limits

- MySQL cannot run a plain read outside a transaction read-only without an extra round trip,
  so it does not: a write hidden behind a read (a view that calls a stored function that
  writes) commits by itself. PostgreSQL runs those reads read-only, so such a write fails.
- MySQL: `LOCK TABLES` is refused with manual commit. A `CALL` of a procedure that runs DDL
  commits the transaction without asking (datarig says so afterwards). A `SET autocommit = 0`
  of yours shows "autocommit off (session)".
- SQL Server: statements that cannot run in a transaction (`CREATE DATABASE`, `BACKUP`,
  `RESTORE`, …) are not known before they run: as the first write they open the transaction,
  the server refuses them, and datarig rolls back; run them with automatic commit. Row counts
  (`#`), peeks (`K`), exports and edits are refused while the transaction is open, since a
  failure of theirs could roll it back.
- Poolers: see [Poolers](poolers.md#manual-commit-and-pooling).
- SSH tunnels: when the tunnel is lost, the link from the bastion to the database may stay
  open, and the server may hold the transaction and its locks until it notices. On PostgreSQL
  the server-side part of `tx_idle_rollback` is the safety net; on MySQL there is none.
- PostgreSQL: each run that writes under its savepoint is a subtransaction, kept until the
  transaction ends. Past about 64 in one transaction, other sessions' snapshots get slower:
  commit long transactions of many runs.
- PostgreSQL: `tx_idle_rollback` needs PostgreSQL 9.6 or later; older servers refuse it and
  the first write fails. Set it to `"off"` there. Savepoint names starting with `datarig_` are
  datarig's own and are refused in a transaction opened for manual commit.
