# MySQL and MariaDB

**Versions.** MySQL 8.0, 8.4 and 9.x. CI runs the driver's tests against MySQL 8.4. MySQL 5.7
and older are refused with their version. MariaDB 10.6 and newer: CI runs the driver's tests
against MariaDB 11.4 and 10.11, and [MariaDB](mariadb.md) lists what datarig does there.

**Which server.** The server says what it is twice: in its greeting, and in its answer to
`SELECT VERSION()`, which datarig asks on every session before anything that depends on the
engine, and in a test connection. A proxy in front of the server may write the greeting itself,
so the engine is the one `VERSION()` names. When `VERSION()` gives no answer, the connection
fails with an error that says what the greeting names, and nothing else is run on the session.
When the two name different engines (MySQL and MariaDB), the session connects and its version
counts as not known; so it does when they name different versions of the same engine. The
session's own settings follow `VERSION()`, as the server it names is the one that runs them: the
read-only and isolation settings of its transactions are named as that engine and version name
them (MariaDB before 11.1 has only `tx_read_only` and `tx_isolation`), and the time limit of the
metadata and monitor sessions is that engine's (`max_statement_time` on MariaDB,
`max_execution_time` on MySQL). So a MariaDB server behind a proxy that greets as MySQL
connects, and so does the reverse. The reads datarig answers from the server's catalogue follow
`VERSION()` too: a table's structure, the keys of the tables, and the check before a result is
run again or counted. A count's time limit and lock wait, and the lock wait of each chunk of a
table's [export](export.md), are written as that engine reads them, so the server applies them
(MariaDB would read MySQL's hint as a comment and wait as long as the session's own lock wait;
MySQL would refuse MariaDB's form). The profile's driver
name (`mysql` or `mariadb`) never decides which engine the server is. It decides how the profile reads before it
connects: a `mariadb` profile has its own MariaDB row and icon in the connection form, its
statements are checked by MariaDB's rules until the server answers. After a reconnect, until the
server answers again, they follow the engine the last session found. A [plan](plans.md) is always
asked as the server gives it: one asked for before the tab's session is open waits for it. When
the server is the
other engine of the two, the status bar says so once (for example "the profile is set to
MariaDB; its server is MySQL"), and the server's rules apply from then on. Whether the server reads dollar quotes
(`$$…$$`, `$tag$…$tag$`: MySQL 8.1 and later do, MySQL 8.0 and MariaDB do not) is taken from
both reports. When one says it does and the other that it does not, where the server ends a
statement is not known, so datarig sends no text that could open one: a `$`, then letters,
digits or `_` (none or more), then a `$`, wherever it is, in a string, a comment or a quoted
name too. Such a run fails with a message that says why, and nothing of it is sent; a Startup
SQL statement with one fails the connection the same way, before the session is set up. A
MariaDB `VERSION()` answer needs no number to say the server does not read them; a MySQL one
without a number says nothing, and when the greeting names MariaDB the answer is not known
either. Text with a single `$` (`price$`, `$1`, `a$b`) runs as usual, and so does every
session whose two reports agree.

When the greeting and `VERSION()` name different engines, either may be the one that runs a
statement, so datarig checks each statement by the rules of both and the stricter answer
counts: a call either engine would look up as a stored function (MariaDB has no
`BIN_TO_UUID`; MySQL reads a quoted `` `DATABASE`() `` as a stored function) is refused on a
read-only profile, a statement either engine finds dangerous asks before it runs, a result is
run again for its next page or counted only when both engines allow it, and the filter bar
lets a call run only when both do.

**MariaDB's own executable comments.** MariaDB runs what a `/*M! … */` comment holds (also with
a version, `/*M!100500 … */`); MySQL reads it as a plain comment. datarig does not read what is
inside one, so on a MariaDB server, and on a session whose greeting and `VERSION()` name different
engines, a statement you run whose text holds the characters `/*M!` anywhere is refused before
anything of it is sent, with a message that says why: write the comment as `/*! … */` instead,
which datarig reads and asks about as an executable comment. The check reads no text, so
`/*M!` in a string or a quoted name is refused too (`SELECT '/*M!'`; write `CONCAT('/*', 'M!')`
instead). Values datarig writes itself are not affected: an edited cell holding `/*M!` is saved,
a filter on such a value runs (datarig writes the value as its bytes), and an export or a row
count of a result reads it. A run waiting for its connection is checked again once the server
has said which engine it is, and a Startup SQL statement holding `/*M!` fails the connection the
same way, before it is sent. On a MySQL server the text runs as before. Startup SQL takes no
executable comment of either form.

A MySQL profile has `driver = "mysql"`, and a URL starts with `mysql://` (or `mariadb://`).

## What works

- **Connecting** directly or through an [SSH tunnel](ssh-tunnels.md) or tunnel preset (the
  driver talks over the tunnel's channel; no local port is opened), with
  `caching_sha2_password` and `mysql_native_password`, and the test connection.
- **Running statements**, one per request: datarig splits scripts itself, `DELIMITER`
  included. The client never asks the server to run several statements from one request, and
  `LOAD DATA LOCAL` is off. The editor and the risk checks read the text in the session's sql
  mode (`ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES`).
- **Values** as the server writes them: `DECIMAL` exact, unsigned integers in full, `BIT` as
  `b'…'`, binary values as `0x…`, `JSON`, dates and times with their fractions, `TIME` as an
  interval (negative, or over 24 hours), zero dates (`0000-00-00`) as text, `ENUM`/`SET` as
  text, `GEOMETRY` as bytes. A MariaDB JSON column, which the server keeps as `LONGTEXT` with a
  `json_valid` check, is shown as JSON in a table tab once its table's columns are read, and
  in a console result once the profile's keys are read; copies and exports write it as JSON (a
  value that does not parse as a string). A check added after the keys were read is seen after
  a refresh of the explorer. An account whose privileges are on the table alone, not on its
  database, sees such a column as JSON in the table tab and as text in a console result.
- **Messages**: rows affected, the last insert id, warnings and the server's info line; errors
  with the server's error number and SQL state (`ERROR 1146 (42S02): …`). Rows affected by an
  `UPDATE` (and `INSERT … ON DUPLICATE KEY UPDATE`, and `ROW_COUNT()`) are the rows it matched,
  as in PostgreSQL: a row set to the values it already had counts too (the server's info line
  still says how many changed).
- **Procedures**: every result set of a `CALL` gets a result tab of its own, `Result 1` for the
  first, `Result 1.2` and `Result 1.3` for those after it, an empty one included. The first is shown
  at once, and the status bar says that more is read until the procedure ends (`Ctrl+C` cancels).
  All of them are read whole, whatever `paging` says; past 100 they are read and not shown, and a
  note says how many. When the procedure fails or is cancelled, the rows it gave before stay. How
  many rows a statement inside it changed is not said: the server does not send it. An `OUT`
  parameter is read with a statement of its own (`SELECT @x`).
- **Transactions** as the server reports them after each statement. A statement that commits
  your open transaction by itself (DDL and others) is noted in Messages, and with manual commit
  asks first ([Manual commit](manual-commit.md)).
- **The explorer**: the server's databases right under the profile (a MySQL database is the
  schema), their tables and views with the server's estimates, and a table's structure
  (columns, keys, indexes, constraints, triggers); completion; `:use db` and the database
  picker (`Space c d`). A column `SELECT *` leaves out (`INVISIBLE`, MySQL 8.0.23 and later and
  MariaDB) says `invisible` in the table's Columns group, and a table tab of a table with such
  columns names them once in the status line; the tab's rows, copies and exports leave them out
  unless you choose to read them: `Space r u` (also in the grid's menu) names them after `*`
  (``SELECT *, `secret` FROM …``), off by default and kept per tab (a new tab of the table
  starts from the last choice). The choice waits for the table's columns to be read, and without
  them the tab reads `SELECT *`.
- The row count (`#`), key marks, run hints, [charts](charts.md), [export](export.md),
  [plans](plans.md) (MySQL 8.0.16 and later), and copying rows in every format.

### Cancel

`Ctrl+C` sends `KILL QUERY` from a connection of its own, never `KILL`. A `SLEEP()` that is
stopped returns 1. A cancel the server takes is waited for, however
long the statement then takes to roll back.

Each of datarig's connections carries a marker of its own (the `datarig_session` connection
attribute). The cancel's connection sends `KILL QUERY` only once the server it reached lists the
tab's marker on the id it would stop, and its own marker on its own id, in
`performance_schema.session_account_connect_attrs`, so a host name that leads to several servers
does not make it stop another client's statement. A proxy that passes the marker on and shares
the server's connections among its clients cannot be told apart this way. Where that cannot be
confirmed (`performance_schema` off, which is MariaDB's default, or not readable; some proxies and
load balancers), no cancel is sent, and the tab's connection is closed instead. When the tab's
session found `performance_schema` off as it opened, cancelling a statement that runs says so in
the run's Messages at once: cancelling a statement that is running closes the connection. A
cancel between two statements of a run only stops the run before its next statement, and the
connection stays.

A statement that runs as another account (in a `SQL SECURITY DEFINER` routine; stopping it
needs `CONNECTION_ADMIN`) refuses the cancel. If it sends no rows it runs on to its end whatever
datarig does, and the tab says so and keeps waiting (ask a DBA or the routine's owner to `KILL`
it). datarig closes the tab's connection instead of reading on, and the next run connects again,
when:

- the server refuses the cancel and the statement keeps sending rows;
- the cancel cannot reach the server (its connection does not open);
- the cancel cannot be confirmed to reach the tab's own session (see above);
- the server takes the cancel and the statement still sends rows more than 10 seconds later.

Whether the statement then stops is the server's: it may run on, and outside a transaction
block commit what it changes. An open transaction is rolled back once the server ends the
session.

### The first run of a tab

A tab opens its session at its first run. A few statements depend on what that session reaches:
on one server a call is a built-in function and on another a stored function of yours, for
example `BIN_TO_UUID(…)`, which only MySQL has, or `NOW ()` with a space, which needs
`IGNORE_SPACE` in the `sql_mode`. datarig asks before it runs a stored function with `DO`, and
refuses it on a read-only environment.

Such a statement waits until the tab's session has connected, is checked for that session, and
then runs, asks or is refused. The status line says it waits, and `Ctrl+C` cancels it before
anything is sent. Every other statement is checked at once, and runs as soon as the session is
open.

### Show DDL

`D` on a table, view or trigger (or its menu), or `:ddl [kind] name` (`name` or `db.name`, in
the tab's database; `kind` is `table`, `view`, `procedure`, `function`, `trigger` or `event`,
needed only when one name names several), opens the server's own `SHOW CREATE` text.

- MySQL has no DDL of an index of its own: `D` on an index row shows its table's.
- A trigger's, routine's or event's text is wrapped in delimiter statements
  (`DELIMITER ;;` … `;;` / `DELIMITER ;`), so it runs again as one statement.
- An object made under another `sql_mode` than the connection's default starts with a
  `-- sql_mode: …` line: its body is read in that mode.
- The server writes the strings of a table's or view's text with backslash escapes whatever
  the mode, and says so in a first line when there is a backslash. `o` opens the text in a
  console in the object's database with every string written as that console's `sql_mode`
  reads it, so it makes the same object there; the DDL tab keeps the server's text.
- The `DEFINER` is kept, so running it again as another user needs `SET_USER_ID` (MySQL 8.0)
  or `SET_ANY_DEFINER` (8.2 and later). A routine you may run but not see
  is [listed in the explorer](explorer.md#procedures-and-functions), and its definition says which
  privilege shows it.
- Reading waits at most 2 s on another session: an object whose table is locked shows
  "locked", and `r` reads it again.

### Copy as SQL

`INSERT` and `UPDATE` use backtick names and MySQL's literals (bytes `X'…'`, bits `b'…'`), and
leave generated columns out. A string with a backslash or a NUL is written as its UTF-8 bytes
(`_utf8mb4 X'…'`), so the statements read the same in any sql mode; a `TIMESTAMP` is written
with the offset of the session's time zone. `UPDATE` needs the table's primary key in the
result.

Only MySQL 8.0.19 and later read that offset. On MariaDB, on MySQL before 8.0.19, and on a
server whose version datarig does not know (a proxy that rewrites the version line, or a version
line it cannot read), a copy or export as SQL with a `TIMESTAMP` value is refused with the
reason; NULL and zero-date (`0000-00-00 …`) values still copy and export as SQL, and CSV or JSON
export still works. Aurora MySQL 3 reports a MySQL 8.0 version, so it still writes the offset.
Rows are judged by the server that read them: after the tab moves to a profile of another
database engine, run the query again to copy or export them as SQL.

A copy is refused, naming the column, where a value would not be written whole: a `FLOAT` (the
server sends it rounded to about six digits), a `TIMESTAMP` while the session's time zone is not
a fixed offset (`SET time_zone = '+00:00'` first), text while the session's results are not
`utf8mb4`, bytes of a string type (`BINARY`, `VARBINARY`, a `BLOB`) while they are binary, and
an `AUTO_INCREMENT` value of 0. `SET NAMES binary` makes the server send every text, and
MariaDB's `INET6`, `UUID` and `INET4`, as the bytes of their text, which the grid then shows as
`0x…`: written as `X'…'`, an `INET6` value could restore as another address. For the same
reason an export reads a table in chunks by a key of bytes only while the session's results are
`utf8mb4`. A whole result is refused when it was read while a procedure, an `EXECUTE` or an
executable comment ran, before the session said its values, or when a `SET time_zone` or
`SET NAMES` ran while it was read: run the statement again.

The keys this needs are read for every database when the connection opens (and again after DDL
run in datarig), so a table created elsewhere later needs `r` on the connection in the explorer
before its rows can be copied as SQL. Column names compare without case, and database and table
names too when `lower_case_table_names` is 1 or 2. A temporary table that shadows a table of the
same name is not told apart from it.

## Paging and locks

As on PostgreSQL, nothing is held open while you read a result by default. The query session
keeps `sql_select_limit` at a page and one row, so the first page is read to the end of the
statement and its metadata lock is released; the next page runs the statement again and skips
the rows you have (only for a statement that is safe to repeat; one that names a view is checked
on the server first). `SHOW` and `DESCRIBE` are read whole.

With `paging = "hold"`, and inside your own transaction, a result is read whole into datarig's
local spill (up to its limit) and the server is free at once. So is a locking read
(`FOR UPDATE`, `FOR SHARE`, `LOCK IN SHARE MODE`), which under the page limit would lock fewer
rows than it asks for.

An export, and a row count (`#`) with autocommit off, read outside your transaction in a
read-only transaction of their own at `REPEATABLE READ`, set for that one transaction only (your
session's level stays as it is). So they read one snapshot without locking rows: at
`SERIALIZABLE` InnoDB would read every row with a shared lock, waiting for other sessions' writes
and holding them up. Inside your own transaction they read there, at its level.

`SET TRANSACTION` without `SESSION` (or `SET @@transaction_isolation = …`) sets your next
transaction only, which the server does not report. Until a transaction starts or ends, an
export, a row count and the check before running a statement again are refused with a note, so
they never use that setting up: start your transaction and run them there, or run them again
after it. A procedure or an executable comment may set it too, so they count the same way.

The explorer and completion read in autocommit with `lock_wait_timeout = 2` and a 10-second
`max_execution_time`: behind a waiting `ALTER TABLE` they give up after two seconds instead of
queueing behind it. A read that opens a table's definition (`SHOW CREATE TABLE`) takes a
high-priority shared metadata lock for the moment it reads, which MySQL grants past a waiting
`ALTER TABLE`.

## Read-only profiles

Two layers, as on PostgreSQL. datarig refuses everything that is not a read before it is sent,
including `CALL`, executable comments (`/*! … */`), functions that are not built in (unless the
environment allows them: see
[Allowing functions on read-only](environments.md#allowing-functions-on-read-only)), and what
MySQL's own read-only mode still allows (`FOR SHARE`, `LOCK TABLES`, `GET_LOCK()`,
`SET GLOBAL`, …). And the session runs with `transaction_read_only = ON`, confirmed after every
statement with a short request of its own (a session that has lost it is closed).

Some read replicas do not keep a session's `transaction_read_only = ON` (the session reads `0`
right after it is set). On such a server a read-only profile cannot run queries: its query
session is refused before any of its start-up statements run, with "could not talk to the
server", and the line in `errors.log` names the values the server
gave. datarig's own metadata and monitor sessions, which only send datarig's own reads, run there
without it (the explorer and the monitor work), and `:session` and `errors.log` say so.

Unlike PostgreSQL, MySQL lets a statement turn its read-only off, so the server's layer depends
on datarig's: for a guarantee that does not, use an account with `SELECT` privileges only. An
allowed function declared `SQL SECURITY DEFINER` runs with its definer's privileges, not the
account's; the session's read-only still refuses its writes.
Views, triggers, generated columns and `DEFAULT` expressions are not inspected; the server
still refuses their writes.

## Editing data

[Editing a result](editing.md) needs MySQL 8.0.17 or later, or MariaDB (every supported
version); older MySQL servers show their results read-only ("this connection type can't edit
data"). On MariaDB a text is compared under `utf8mb4_nopad_bin` instead of MySQL's
`utf8mb4_0900_bin`, and a row another session holds fails at once (`FOR UPDATE NOWAIT`). A
MariaDB JSON column is text there (`LONGTEXT`), and is compared byte for byte like any text.

- **Finding a row.** Without the key in the result, a row is found by its values that compare
  exactly: integers, `DECIMAL`, `BIT`, `YEAR`, dates and times, bytes, and text, `ENUM` and
  `SET` in `utf8mb4`, `utf8mb3`, `utf8`, `latin1`, `ascii`, `ucs2`, `utf16`, `utf16le` or `utf32` (compared byte
  for byte, not by the collation). `FLOAT`, `DOUBLE`, `JSON`, geometry and text in other character sets
  (`sjis`, `cp932`, …) are not used.
- **Identical rows.** In a table without a primary key or a `NOT NULL` unique key, when the
  result shows every column, each comparing exactly, rows the same in all of them can be changed all at once or just one
  ("[1] just one", written with `LIMIT 1`). Which of them `LIMIT 1` changes is the server's
  pick, and a replica that replays the statement picks again, so "just one" is applied only while
  the session's binary log keeps rows (`binlog_format` `ROW` or `MIXED`, which logs such a
  statement as rows) or keeps nothing of the session (`log_bin` or `sql_log_bin` off). With
  `binlog_format = STATEMENT`, or when it cannot be read, the Apply sends nothing and says why;
  changing all of them is still possible. One or all is offered only when the session that read
  the table's structure and the tab's own session, which applies the change, both report one
  engine at the same known version, and the tab's session takes the edit format in use. Else such
  a row is refused before anything is written, its reason in the Changes tab (the two sessions
  may reach different servers, behind a proxy for instance). This is judged again when the Apply
  is asked for and when `y` sends it, from what the sessions say then: at `y` nothing is sent and
  the Apply dialog closes, saying why, when that session was lost or either session reports
  another server, or the edit format changed (an Apply already sent is still reported when its
  answer comes); a row refused before its session said what its server is is offered once it
  has. After the session that read the structure is lost, run the query again to edit such rows.
  When the edit format changes while an Apply counts its rows, the Apply is cancelled: apply
  again. Even then, the Apply reads the table's columns on the tab's session after its row
  checks, in its transaction (`SELECT * FROM … WHERE FALSE`), and writes nothing unless they are
  exactly the columns the rows were found the same in. A temporary table of the same name in
  that session (the statements reach it, as the rows read came from it) or a server behind a
  proxy whose table has another column is refused that way, the difference named. A temporary
  table with the very same columns is not told apart. An `INVISIBLE` column of the table counts
  as one the result must show for one or all to be offered (select it by name); one that only
  the table on the tab's session has is not compared, as `SELECT *` leaves it out.
- **Grants by column.** The server lists a table's columns to a user only as far as the user's
  grants go: one granted single columns sees just those, and rows that look the same may differ
  in the others. Unless the user's own grants include `SELECT`, `INSERT`, `UPDATE` or
  `REFERENCES` on the whole table (or its schema, or every schema), its Columns group says some
  may not be listed, and identical-looking rows are refused, neither one nor all of them, saying
  why. A grant through a role is not seen, so it counts as not covering the table, and so does
  a grant that may not hold: one on every schema while `partial_revokes` is on, a schema pattern
  when another of the user's patterns also names the schema (the server takes only one), or a
  grant of a table whose name differs in case.
- **`FLOAT`** is sent rounded, so its cells are edited one at a time, and a row is not cloned
  with one. A typed value is refused while text is read in another character set than `utf8mb4`
  or a `TIMESTAMP` in a time zone that is not a fixed offset, as Copy as SQL refuses them.
- **Counts** are the rows matched (see Messages above), so an update to the value a row already
  has still gives its expected count.
- **After an Apply** MySQL returns no rows: a new row's `AUTO_INCREMENT` column shows the number
  it took, other defaults show `default`, and a trigger's change shows after a re-run.
- A new row leaving a `NOT NULL` column without a default to its default is refused before
  anything is sent, so a server that is not in strict mode never stores an empty value for it.

## Passwords on a direct connection

A MySQL profile uses TLS when the server offers it (`PREFERRED`; see
[TLS](tls.md)). A `caching_sha2_password` login the server has not cached (the first one,
or after a restart) needs the password itself:

- **Over TLS** it goes inside TLS, but to another machine only when the server's certificate
  was checked (`VERIFY_CA`, `VERIFY_IDENTITY`), or the connection goes through an SSH tunnel, or
  the profile allows key retrieval (below). Over `PREFERRED` or `REQUIRED` without a CA file the
  certificate is not checked, so the login fails with an explanation before anything about the
  password is sent.
- **Unencrypted** (a server without TLS, or `DISABLED`), the password goes encrypted with the
  server's RSA public key. Asked for over the same plain connection, that key could come from
  anyone in between, so on a direct connection to another machine datarig does not ask for it.
  Name the server's key file in the profile (`server_public_key_file`, the PEM of
  `SHOW STATUS LIKE 'Caching_sha2_password_rsa_public_key'`), or allow asking for it
  (`allow_public_key_retrieval = true`). A profile that names a key file and no TLS mode stays
  unencrypted (`DISABLED`).

A server on your own machine, or one reached through an SSH tunnel, gets the password either
way. A `mysql_native_password` login over plain TCP can be cracked offline from a capture, and
so can a weak password from any captured login exchange: use `VERIFY_IDENTITY` (or an SSH
tunnel) for any server that is not on your own machine.

`ERROR 1045` may also mean the account requires TLS (`REQUIRE SSL`) on a connection without it.
After a typed password is refused, datarig shows the error instead of asking again.

## Not supported

- Editing data on MySQL before 8.0.17.
- A `USE` typed in a console is not followed by the tab's header and completion; use `:use`.
- The estimates are the server's (`TABLE_ROWS`), which can be far off for InnoDB.
- A view whose table was dropped is listed without columns, and a database that does not exist
  or that you may not read shows as empty.
- On a server with tens of thousands of tables, the explorer's catalog and key reads may hit
  their 10-second limit; copy as SQL then says the keys could not be read.
- Check constraints need MySQL 8.0.16 or later. A user with grants on some columns only sees
  those columns; the Foreign Keys group then says that it is not known when a key of another
  column is there, and on MariaDB so does the Check Constraints group. Triggers are listed only
  with the `TRIGGER` privilege (without it the group says they are not known).
  `lower_case_table_names = 2` (macOS, Windows) is not tested.
- When the server's version cannot be told (a proxy that greets as another version than the
  server behind it, or a version line that cannot be read), a table's structure is read as the
  version the server greets with. Below 8.0.16 that lists no check constraints and may count a
  global privilege a partial revoke took back, so the Check Constraints and Columns groups say
  what may be missing.
