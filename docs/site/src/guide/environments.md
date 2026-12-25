# Environments and safety

## What datarig checks

- **What asks.** Every statement is parsed before it is sent, with PostgreSQL's own parser
  (libpg_query) for PostgreSQL and datarig's own classifiers, which read the statement's tokens
  as the engine does, for MySQL, MariaDB, SQLite and SQL Server, never with a regular
  expression. These open a confirmation with Cancel focused: `DROP`, `TRUNCATE`, an `UPDATE` or
  `DELETE` without a real `WHERE`, `ALTER TABLE … DROP COLUMN`, `ALTER … TYPE`, `MERGE` that
  updates or deletes, `DO` and `CALL`, `COPY` to or from server files or programs, server-side
  built-ins that act on files or other backends, and any text the parser rejects. An
  environment with `confirm = "writes"` asks before every write too.
- **What is refused.** Before sending a statement, a read-only profile refuses anything that is
  not a read, transaction control or a safe session setting, and any call of a function by a
  name that is not a built-in's, naming the function (on PostgreSQL, MySQL and MariaDB an
  environment may allow some: see [Allowing functions on read-only](#allowing-functions-on-read-only)). A cast of a quoted value written as a call
  to a built-in type (`uuid('…')`, `pg_catalog.jsonb('{}')`) is a cast, not a call; with any
  other argument (`uuid(t.c)`) it is taken as a call, since a function of that name may run
  instead. Built-ins that act on the server (reading or listing its files, resetting or writing
  statistics, signalling other sessions) are refused on every version. On PostgreSQL a typed setting of an
  extension or a custom one (a name with a `.`: `SET app.tenant = '1'`, `SET LOCAL pgaudit.log =
  'none'`, `RESET pgaudit.log`, `set_config()` of one) is refused too, and so are `RESET ALL`
  and `DISCARD ALL`, which would reset such settings as well; set such a setting in the
  profile's [Startup SQL](startup-sql.md), where it is allowed. A `set_config()` whose setting
  is not named with a constant asks before it runs. `set_config()` follows the same list of safe
  settings as `SET`. Every transaction of a read-only profile is opened `READ ONLY`, so the
  server refuses the session's own changes to data in the database, also those of a function the
  check does not see (one reached through a view, a trigger, an operator, a cast or attribute
  notation such as `t.f`, or one that shares a built-in's name in another schema of the search
  path). It does not stop what such a function does outside the session or the database, such as
  opening a connection of its own or writing a file: that is why calls of functions that are not
  built-ins are refused before sending. (MySQL, SQLite and SQL Server work differently; see
  [MySQL](mysql.md#read-only-profiles) and [SQLite](sqlite.md). A read-only SQL Server profile
  connects only when its login's permissions prove it can write nothing: see
  [SQL Server](sqlserver.md).)
- **Editing data.** A read-only environment refuses [editing a result](editing.md) ("Read-only:
  the connection's environment is read-only") and [importing a file](import.md), and so does a tab whose session opened while it
  was. With `confirm = "writes"` an Apply shows its statements in the Apply dialog before
  `y` applies them (elsewhere it asks on the status line); that dialog is the confirmation, no
  second one opens.
- **What it is not.** The confirmation is a guardrail against mistakes in what the text shows.
  Functions called from a query are not asked about, and triggers, views and rules are not
  inspected; a read-only environment goes further, as described above.
- **Paging leaves nothing open by default**: datarig keeps no transaction, lock or snapshot
  open while you read a result, unless your environment asks for it (see
  [Paging and locks](#paging-and-locks)).
- `EXPLAIN ANALYZE` of a write is rolled back (see [Plans](plans.md)).

The confirmation lists each statement that asks under why it asks, whole and as it is sent:
every line of it, a line wider than the dialog wrapped under itself, a tab as spaces and a
control or invisible character as `�`. When the list does not fit, it says how many lines are
above and below it, and `j`/`k` (or `↑`/`↓` and the mouse wheel) scroll it a line at a time,
`PgUp`/`PgDn` a page, `Home`/`End` to either end. The answer keys stay the same: `y` runs,
`Enter` presses the focused button (Cancel at first), `n` or `Esc` cancels. The questions asked
before viewing a plan as a plan and before an export that runs its statement again show that
statement whole in the same way.

```text
{{#include ../screens/run-confirm.txt}}
```

## Environments

An environment is a named set of rules that profiles share: read-only or not, which
statements ask first, whether you commit by hand ([Manual commit](manual-commit.md)), how
results page, the spill limit, idle and lock limits, a [Startup SQL](startup-sql.md) per
database, and an optional colour and badge (such as `PROD`). The badge shows on the profile's
tabs, in the explorer and in the status bar, and the profile's name takes the environment's
colour in the explorer, the tab list, quick connect and the tab bar.

Pick one in a profile's form (Advanced section, `Enter` on Environment). The list has "None
(default rules)", every environment with its colour, badge and rules, and "New environment…".

### The Environments section

The explorer's **Environments** section starts with **Default rules (no environment)**: the
rules of every profile without an environment. `e` edits them and `Enter` lists those
profiles; they cannot be renamed, copied or deleted, and have no colour or badge.

Below it each environment shows its colour, its badge and its rules in a few words: read-only in
blue, "asks before every write" and "manual commit" in the warning colour, "holds locks while
paging" in the error colour. `n` makes one, `e` edits, `c` copies, `R` renames, `d` deletes,
and `Enter` or `l` lists the profiles that use it. A rename takes those profiles along;
deleting one that profiles use asks first and names them. Saving an environment under a name
that profiles already use while no environment has it (a rename, a copy, a new one, a preset
picked in a profile's form, or the presets added at once) also asks first: it names those
profiles and the rules they would take. The command line also finds the
action `env.new`.

While there is no environment, the section offers **Add presets: dev, test, staging, prod**,
and the profile form's list offers the same four:

| Preset | Rules | Colour | Badge |
|---|---|---|---|
| `dev` | the defaults | green | |
| `test` | the defaults | blue | |
| `staging` | every write asks, manual commit | orange | `STG` |
| `prod` | read-only, every write asks, manual commit | red | `PROD` |

Nothing is written on its own: presets are added only when you ask, and once written they are
ordinary environments. **No behaviour depends on an environment's name**; a preset only gives
the first values of its rules, colour and badge.

### In the config file

An environment is a `[policy.<env>]` table, every key optional:

```toml
[policy.prod]
read_only = true
read_only_functions = ["st_x", "public.crypt"]
read_only_extensions = ["postgis"]
confirm = "writes"
commit = "manual"
color = "red"
badge = "PROD"
lock_wait = "5s"

[policy.local]
paging = "hold"
paging_idle_timeout = "10s"

[[connections]]
name = "prod-replica"
policy = "prod"
# ...
```

| Key | Values | Default |
|---|---|---|
| `read_only` | `true`, `false` | `false` |
| `read_only_functions` | PostgreSQL, MySQL, MariaDB: functions as written in a statement, `["st_x", "public.crypt"]` | none |
| `read_only_extensions` | PostgreSQL: extension names, `["postgis", "pgcrypto"]` | none |
| `confirm` | `"destructive"`, `"writes"` | `"destructive"` |
| `commit` | `"auto"`, `"manual"` | `"auto"` |
| `tx_idle_warning` | a duration of at least 10 s, or `"off"` | `"5m"` |
| `tx_idle_rollback` | a duration of at least 10 s, or `"off"` | `"30m"` |
| `paging` | `"no_hold"`, `"hold"` | `"no_hold"` |
| `paging_idle_timeout` | seconds, or `"90s"`, `"5m"`, `"1h"`, `"off"` | `"30s"` |
| `spill_limit` | bytes, or `"512MB"`, `"2GB"`, `"off"` | the top-level `spill_limit` |
| `idle_disconnect` | `"1m"` to `"24h"`, or `"off"` | the top-level `idle_disconnect` |
| `lock_wait` | `"1s"` to `"24h"`, or `"off"` | the top-level `lock_wait` |
| `startup` | `{ postgres = "<name>", mysql = "<name>" }`, either left out | none |
| `color` | `red`, `orange`, `yellow`, `green`, `teal`, `cyan`, `blue`, `indigo`, `purple`, `pink`, `brown`, `gray`, or `#rrggbb` | none |
| `badge` | up to 8 columns, no blanks around it | none |

The idle-transaction keys are explained on [Manual commit](manual-commit.md#settings), and
`startup` on [Startup SQL](startup-sql.md). Older names are still read: `tx_idle_timeout` for
`tx_idle_rollback`, and `session` for `startup`; a table with both names is an error.

- A wrong `color` or `badge` is reported when the file is read, like any other value.
- Saving from the app changes only what you changed. An untouched table, and an untouched
  value in an edited one, keep their text and comments; a value set back to its default is
  removed; a renamed table keeps its comments and its place. Environments written as dotted
  keys or as an inline table stay that way.
- `[policy.default]` holds the default rules. It is not an environment: it is the section's
  first row, and the app writes it only when you save a change in its form. A `color` or
  `badge` in it is not shown anywhere. Without it the built-in defaults apply: writable,
  dangerous statements ask, automatic commit, no held pages.

**A profile naming an environment that does not exist is an error of that profile**, not a
fallback to the default rules. Its explorer line shows the environment mark in the error colour,
connecting is refused with a notice that names the missing environment, and a connected profile
whose environment was deleted or renamed away runs nothing until another one is picked.

### Allowing functions on read-only

A read-only profile refuses calls of functions that are not built-ins. An environment (or
`[policy.default]`) may allow some in the config file; the environment form has no fields for
them, and saving the form keeps them as written. `read_only_functions` applies to PostgreSQL,
MySQL and MariaDB profiles, `read_only_extensions` to PostgreSQL profiles only. A SQLite file
has no functions of its own to allow, and a read-only SQL Server session runs no function that
is not a built-in.

- `read_only_functions` lists functions as you would write them in a statement, quoted as in
  SQL: `"st_x"`, `"public.crypt"`, `"\"MyFn\""`, and for MySQL and MariaDB also with backticks:
  ``"app.`my fn`"``. An entry is one name, or a schema (a database on MySQL and MariaDB) and a
  name. You vouch for every function an entry matches:

  | An entry | PostgreSQL | MySQL and MariaDB |
  |---|---|---|
  | Without a schema or database (`"f"`) | `f` in any schema, every overload | `f(…)` unqualified (a loadable function of that name, else the stored function of the session's current database) and `db.f(…)` in any database |
  | With one (`"app.f"`) | only calls written `app.f(…)`, not `f(…)` | only calls written `app.f(…)`, not `f(…)`, even when `app` is the current database |
  | Letter case | folded as PostgreSQL folds names: lower case unless quoted | the function's name in any case (`F(…)`, `` `f`(…) ``), the database exactly as written (`"app.f"` does not match `APP.f(…)`) |
  | Backticks | an entry with them never matches | quote a name, as in a statement |

- `read_only_extensions` lists extensions: every function of each, in the connected database,
  as its catalog lists them when the connection opens. An extension's function runs only when
  no other function has its name (in the call's schema, or in any schema for a call without
  one); otherwise call it with its schema. While the functions are being read, when reading
  them failed, or when the database does not have the extension, such a call is refused, and
  the refusal says which.
- The functions are read once per connection, from the profile's own database, as soon as it
  connects (or at the first run, when the environment lists the extensions only later). A
  failed read is retried when you refresh the profile in the explorer (`r`) or reconnect. A tab
  working in another database of the server refuses the extensions' calls: they are read for
  the profile's own database only. After you change the profile's database, the calls are
  refused until you reconnect: the functions read are those of the database it was connected
  to.
- A refused call says how to allow it, and `:session` lists what the profile's environment
  allows.
- Allowed functions still run read-only, so the server refuses their changes to data in the
  database: PostgreSQL in the `READ ONLY` transaction, MySQL and MariaDB with the session's
  `transaction_read_only` on, also when the function turns it off before it writes. A function
  that turns it off ends the session after the statement, before anything else runs there. That
  does not stop what a function does outside the session, such as opening connections of its own
  or writing files: never allow such a function (`dblink_exec`, for example, or a MySQL loadable
  function you do not know). On MySQL and MariaDB the server does not stop a function's writes
  to temporary tables, its user locks (`GET_LOCK`) or its waits (`SLEEP`) either.
- On MySQL and MariaDB `CALL` of a procedure and `DO` of a function stay refused, and so does
  an allowed function in a statement that `EXPLAIN ANALYZE` (or MariaDB's `ANALYZE`) measures,
  whose rollback does not undo every write. A call written with more names than a database and
  its function (a package's function on MariaDB) is never allowed.
- A table's filter (the filter bar, the filter dialog, a count or an estimate under it) asks
  about a call it does not know before it runs, on any profile. On a read-only profile it
  refuses such a call, unless the environment allows that function: then it is asked about as
  on a read-write profile.

The built-ins PostgreSQL 18 adds (`uuidv7`, `uuidv4`, …) run on read-only profiles when the
call names `pg_catalog`: `pg_catalog.uuidv7()`. On PostgreSQL 18 that is the built-in; on an
older server `pg_catalog` has no such function, so the call fails. Without `pg_catalog`
(`uuidv7()`) the call runs only where the tab's session reported PostgreSQL 18 or later and
reaches the server directly (not through a pooler, which may hand the statement to another
server): there it is trusted as any older built-in called without a schema is. A run that needs
this waits for the tab's session to connect and say so, then runs or is refused. Elsewhere it is
refused, since on an older server it may find a function of that name in another schema, and
the refusal says how to call it; to allow the unqualified call everywhere, add the name to
`read_only_functions`. Those of them that act on the server (writing or resetting statistics,
listing its files) are refused however they are called.

## Paging and locks

A result with more rows than a page (`page_size`, 500 rows by default) can be paged two ways,
chosen per environment with `paging`. Inside your own `BEGIN` … `COMMIT` block both behave the
same: the result's cursor lives in your transaction and ends with it.

| | `paging = "no_hold"` (default) | `paging = "hold"` |
|---|---|---|
| After the first page | The cursor and its transaction end in the same round trip | The cursor stays open in a transaction of its own |
| Held on the server while you read | Nothing: no transaction, no lock, no snapshot | The transaction, its snapshot, and an `ACCESS SHARE` lock on every table the statement read |
| Next page (`n`) | Runs the statement again and skips the rows you have, only for a plain `SELECT` that is safe to repeat (said each time; the rows may differ if the data changed) | Read from the open cursor |
| A statement not safe to repeat (a write, a volatile function, a view, a backslash or a `U&` string, which `standard_conforming_strings` may read differently, …) | You see the first page, and why; page it yourself with `LIMIT`/`OFFSET`, or use `"hold"` | Read from the open cursor |
| Held until | Nothing is held | The result is read to its end, another statement runs in the tab, or `paging_idle_timeout` passes without a page |
| A statement that changes rows (`INSERT … RETURNING`, a `WITH` that writes) | Runs whole and is committed; you see its first page | Is read to its end and committed, then shown: nothing stays open |
| A `SELECT` of a function that changes rows | The function runs only for the rows read, and that is committed | The same, committed once the result is no longer held |

While PostgreSQL reads a changing statement to its end under `"hold"`, the status bar says how
many rows came and that its changes are not committed yet; `Ctrl+C` there rolls the statement
back, and datarig says so. Rows past `spill_limit` are committed too, though not kept to show.

**A function in a `SELECT` runs as its rows are read.** On PostgreSQL, `SELECT add_row(n) FROM
generate_series(1, 30000) n` whose first page is shown has run `add_row` 501 times (a page and one
row, which tells that more follow), not 30,000 times, with either setting: with `"no_hold"` it
stops there, with `"hold"` each page you read runs it for that page, and closing the result early
leaves the rest not run. An `ORDER BY` on a value that must be sorted runs it for every row first.
To run it for every row, read the result to its end under `"hold"`, or write `SELECT count(*) FROM
(SELECT add_row(n) FROM … OFFSET 0) t`. A held result that calls a function which may change rows
says so: nothing it changed is committed until the result is read to its end or closed. No
such note shows for PostgreSQL's own functions, nor for yours declared `STABLE` or `IMMUTABLE`.
Only the statement's own text is read for this: a view that calls such a function shows no note.

Why nothing is held by default: an `ACCESS SHARE` lock held by an idle result makes a deploy's
`ALTER TABLE` wait, and every query after the `ALTER TABLE` waits behind it. A held
transaction also keeps vacuum from cleaning up. Use `"hold"` for a local database, or when you
walk a large result page by page (without it each page runs the statement again and skips the
rows before it, which costs more the deeper you go). A row count (`#`) never keeps anything
open. MySQL pages its own way; see [MySQL](mysql.md#paging-and-locks). SQL Server pages a
plain read without holding the same way; see [SQL Server](sqlserver.md#what-datarig-does-on-sql-server).

Rows already fetched stay in a memory window (`result_window_rows`, 10,000 rows by default) and
spill to a private temporary file past it, up to `spill_limit` (1 GB by default; an environment
may set its own). A result with more than that keeps its first rows: its title says `fetching stopped`,
Messages says how many are kept, and a copy or an export says that there are more. A plain read stops
there; any other statement runs to its end, its further rows read and dropped.

## Idle connections and lock waits

Two settings say how long a connection may wait, the same for every database (datarig turns
them into each server's own settings). Both are off unless you set them: at the top level of
the config, on the settings screen (Connections group), with `:set idle_disconnect=5m` or
`:set lock_wait=5s` (any duration in range, or `off`), and per environment (its form's Idle
disconnect and Lock wait fields; empty takes the config's value, `"off"` turns it off there).

| Key | Values | What it does |
|---|---|---|
| `idle_disconnect` | `"1m"` to `"24h"`, or `"off"` | Closes a connection nothing used for that long |
| `lock_wait` | `"1s"` to `"24h"`, or `"off"` | A statement waits at most that long for a lock another session holds |

### Idle disconnect

- A tab's session closes once nothing ran in it (a run, a page, a commit) for that long, and
  the tab says so. Once the whole connection sat unused that long (the explorer's reads count
  too), its metadata sessions and its SSH tunnel close as well (a shared tunnel once no other
  connection uses it), and the explorer shows it.
- The next run or explorer action connects again. A password that would have to be asked for
  (the prompt, the keychain) is reused from the first connect; a password command, variable or
  secrets file is read again.
- A tab with an open transaction is warned a minute before (half the limit under two
  minutes), in the status bar and its Messages. When the session closes, the server rolls the
  transaction back, and datarig says so.
- Time asleep counts: a session left overnight closes at the first key, answer or timer after
  the machine wakes.
- The server gets its own limit for each query session, a minute longer, for when datarig
  cannot close the session itself (it was killed, the machine slept): PostgreSQL
  `idle_session_timeout` (version 14 or later, only on a direct connection; behind a pooler it
  would end server connections other clients share), MySQL `wait_timeout`. A session the server
  ended that way is reported as closed for being idle, not as a lost connection.
- A [Startup SQL](startup-sql.md#idle-limit) or a profile's own `startup_sql` may set that
  server limit itself (PostgreSQL `SET idle_session_timeout = '10min'`, MySQL
  `SET SESSION wait_timeout = 600`): its value is then those sessions' idle disconnect, and
  `:session` shows it with what it overrides.
- A change of the setting applies to sessions opened after it; the app's own timer follows it
  at once.

### Lock waits

- For the query sessions only; the explorer's lookups keep their own two seconds.
- PostgreSQL: `lock_timeout`, set for the session on a direct connection. Behind a
  [pooler](poolers.md) it is `SET LOCAL` in each transaction instead. On a direct connection,
  a `RESET ALL` or `DISCARD ALL` you run clears it (back to the server's default) until the
  session connects again; behind a pooler the next transaction gets it again.
- MySQL: `lock_wait_timeout` (metadata locks) and `innodb_lock_wait_timeout` (row locks), in
  whole seconds.
- SQLite: how long a statement waits for another program's lock of the file. Off, it waits
  250 ms, for datarig's own explorer reads of the file.
- A statement that waited too long fails with "Waited longer than 5s for a lock another
  session holds, so the server cancelled the statement", followed by the server's own error.
  Once you set the limit yourself in that tab (`SET lock_timeout`, `SET innodb_lock_wait_timeout`,
  a `RESET ALL`, a procedure), the message no longer names a time, as the one in force is not
  known.
- A statement a lock stopped without waiting for it (a `NOWAIT`; on SQL Server also
  `SET LOCK_TIMEOUT 0`) shows the server's own error alone, without saying it waited. On SQL
  Server so does one that may have set its own wait (a batch that names `LOCK_TIMEOUT`, a
  procedure).
- It does not change how commits work: with automatic commit only that statement failed; in a
  manual transaction on PostgreSQL only that run is undone (its savepoint) and the transaction
  keeps what earlier runs did; on MySQL the server undoes the statement only (unless
  `innodb_rollback_on_timeout` is on: then the whole transaction, and datarig says so).
- A [Startup SQL](startup-sql.md) or a profile's own `startup_sql` may set the lock wait itself
  (PostgreSQL `SET lock_timeout = '3s'`; MySQL
  `SET SESSION lock_wait_timeout = 3, innodb_lock_wait_timeout = 3`). It runs after datarig's
  own limit, so it overrides the environment's for those sessions, and the error names its
  value. PostgreSQL's `0` means no limit. When datarig cannot read the value (`DEFAULT`, an
  expression, a unit it does not read; on MySQL the two settings at different values), the
  error says the statement waited too long, without a time.
- `:session` shows the lock wait that applies and what it overrides.

## Idle transactions

With manual commit, an environment also says when an idle open transaction is warned about
(`tx_idle_warning`) and rolled back (`tx_idle_rollback`). See
[Manual commit](manual-commit.md#settings).
