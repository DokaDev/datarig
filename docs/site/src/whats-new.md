# What's new

What changed in each release, newest first. For 0.36.0 and earlier, see the release notes on
[GitHub Releases](https://github.com/DokaDev/datarig/releases).

## 0.69.0 (2027-01-02)

**Applying an edit could overwrite a value that someone else had changed meanwhile, without a word. Please update.** This concerns 0.68.2 and earlier, on PostgreSQL, MySQL, MariaDB and SQL Server. datarig compares a row with the table before it changes or deletes it. For many types that comparison was left out or not exact: floating-point numbers, JSON, XML, arrays, intervals, spatial types and more. If another program changed such a value after you ran the query, your edit replaced the new value, and a delete removed the changed row. In a table without a key, or when the result did not show the key, the change could even go to another row with the same values; that could happen on SQLite too, when a cell was edited.

Now every column is checked, whatever its type. If a value was changed, nothing is applied and datarig says so. If a column can't be checked, datarig says so before you apply. The types are listed under Fixed, and the details are in [#1326](https://github.com/DokaDev/datarig/issues/1326).

**The right-click menu could be for another row than the one you clicked.** In the peek at a linked row (`K`) it was for the row of the table behind it, and in the grid, on a row's number or right of the last column, for the row selected before. "Delete row" marked that row, and "Copy row" copied it. A marked row is shown in the grid and is deleted only when you apply, so a wrong row was deleted only if that was not noticed.

**Worth checking**, if one of these concerns you:

- **SQL Server, a masked primary key.** If you may not see the real values of the key, a change could go to another row: the server shows a mask such as `0`, and datarig looked for the row with that key. Now nothing is applied.
- **SQL Server, a trigger of another table that a cascade reaches, and that ends the transaction itself.** When it committed and the Apply then failed or was cancelled, datarig said that nothing was applied, though a part had stayed. When it rolled back and began another transaction, or began one and left it open, datarig said that all was applied, though some or all of it was undone. If you have such a trigger, compare the data with what you applied.
- **A right click followed by "Delete row" or "Copy row"**, as above: look at the rows that you deleted or pasted elsewhere that way.
- **MySQL and MariaDB, scripts that call a procedure in an open transaction.** This is new in this version: after a `CALL` or an `EXECUTE` in an open transaction, or with autocommit off, datarig asks the server whether the transaction is still the same. After it, `FOUND_ROWS()` speaks of that question and not of your call, and `SHOW WARNINGS` shows nothing. `LAST_INSERT_ID()` stays. A script that needs them can read `FOUND_ROWS()` in the procedure, right after the query it is about.

**Many changes over a slow connection take seconds, where they took minutes.** On PostgreSQL and SQL Server the checks and the changes are sent together; on MySQL and MariaDB this holds for deleted rows that are found by the primary key, and changed cells take about half the time. With 50 ms to the server and back, 1,000 deleted rows on PostgreSQL took 126 seconds and take 1.5 now. On MySQL and MariaDB it does not work yet when your rights were granted on an escaped name such as `my\_db` ([#1417](https://github.com/DokaDev/datarig/issues/1417)): the rows are then deleted one by one, as before.

**Long values.** With values of about 1 MB in a result, moving the cursor took up to seconds; now it is as quick as with short values. A new value longer than about 256 KB can be applied.

**SQL Server: cancelled queries and lost connections.** A cancel in an open transaction with `XACT_ABORT ON` no longer closes the session, and when the server ends a session that waits, datarig says so at once. Before, a tab could go on showing an open transaction that the server had rolled back. Over a slow connection, the export of a table failed with "the server closed the connection", and a large result lost the session before its first page. Now datarig waits as long as data still comes, for up to five minutes, or fifteen while a transaction is open.

**A procedure may have committed what datarig called rolled back.** When a procedure, or an `EXEC` with a text, ran in your transaction and the connection was lost or closed before its answer, datarig said that the transaction was rolled back. The procedure may have committed it. This concerns SQL Server, MySQL and MariaDB. Now datarig says that it is not known, and to check the data. One case is left: on SQL Server, an `INSERT`, `UPDATE` or `DELETE` whose trigger commits ([#1410](https://github.com/DokaDev/datarig/issues/1410)).

### Changed

- MySQL, MariaDB: deleting many rows over a slow connection takes seconds, where it took minutes, when they are found
  by the primary key, and the rows are locked for as much less. Changing many cells takes about half the time: the rows
  are checked together, and written one after the other as before.
- PostgreSQL: applying changes to many rows over a slow connection takes seconds, where it took minutes, and the rows
  are locked for as much less. With 50 ms to the server and back, 1,000 deleted rows took 126 seconds and take 1.5 now.
  Every row is still checked before anything is written, and all changes are made or none. In a table with a trigger, a
  rule or partitions, and in one that others inherit from, the changes are still written one after the other.
- SQL Server: applying changes to many rows over a slow connection takes seconds, where it took minutes, and the rows
  are locked for as much less. Every row is still checked before anything is written, and all changes are made or none.
- When a connection was opened again and changes to cells still wait, the message says how to keep them: copy them as
  SQL before you run the query again, which drops them. It names the keys.

### Fixed

- When the connection of a tab was lost and its changes were applied, datarig said "the changes changed". Now it says that
  the connection has ended, that nothing was applied, and how to copy the changes as SQL, or why they can't be copied. The
  changes stay. When an earlier Apply may have changed the table, it says that too.
- When a connection was opened again and the changes that wait can't be copied as SQL, the message no longer says to copy
  them.
- SQL Server: when another session ends yours with `KILL` while an Apply writes, datarig now says that nothing was
  applied, or that a trigger had committed a part. Before, it said that the result was not known.
- **Worth checking.** On MySQL and MariaDB, applying an edit could overwrite, without a word, a value that another
  program had changed since it was read, and a delete could remove a row that had changed. This happened for `FLOAT`,
  `DOUBLE`, spatial types, text in the character sets `sjis`, `cp932`, `gbk`, `euckr` and `latin2`, `JSON` on MySQL,
  and `UUID`, `INET4` and `INET6` on MariaDB. Now every column is checked, whatever its type. If a value was changed,
  nothing is applied and datarig says so.
- MySQL, MariaDB: the server rounds a `FLOAT` to about six digits. Only these are checked, and datarig says so before
  the changes are applied.
- MySQL, MariaDB: a cell with a very long text can be edited, and its row deleted. Before, datarig said that it can't
  apply the change.
- **Worth checking.** MySQL, MariaDB: the time zone is also checked when a table without a key has a virtual column
  computed from a `TIMESTAMP` and the query shows only that column. Before, another row could be changed or deleted if
  the session's time zone was changed after the query ran.
- **Worth checking.** On SQL Server, applying an edit could overwrite, without a word, a value that another program had
  changed since it was read, and a delete could remove a row that had changed. This happened for `float`, `real`, `xml`,
  `datetimeoffset`, `text`, `ntext`, `image`, alias types and text that cannot be decoded, and with a delete also for
  `geography`, `geometry`, `hierarchyid` and `sql_variant`. Now every column is checked, whatever its type. If a value
  was changed, nothing is applied and datarig says so.
- SQL Server 2025: a `json` value is checked in the same way. Of a `vector` the server shows only eight digits of each
  number. Only these are checked, and datarig says so before the changes are applied.
- SQL Server: a cell with a very long text can be edited, and its row deleted. Before, datarig said that it can't apply
  the change.
- **Worth checking.** On PostgreSQL, applying an edit could overwrite, without a word, a value that another program
  had changed since it was read, and a delete could remove a row that had changed. This happened for many types:
  floating-point numbers, `numeric` without a scale, `json`, `jsonb`, `xml`, arrays, `interval`, network addresses,
  `money`, ranges, composite types, domains and more. Now every column is checked, whatever its type. If a value was
  changed, nothing is applied and datarig says so.
- **Worth checking.** In a table without a key, or when the result does not show the key, a change could go to
  another row: if the row you read was deleted meanwhile and another one had the same values in the columns that
  datarig compared, that one was changed or deleted instead. This could happen on every database, on SQLite only when
  a cell was edited. Now every column of such a row is checked. If one cannot be compared, nothing is applied and
  datarig says why.
- SQLite: a row whose primary key is NULL is checked in the same way, as several rows may have such a key. If a very
  long value is compared in parts only, the Changes tab now says so.
- If a column cannot be checked, datarig says before the changes are applied how many there are, and the Changes tab
  names them with the reason.
- SQL Server and MariaDB: a row with a computed column such as `GETDATE()` or `NOW()` can be deleted. Before, datarig
  always said that the row had been changed.
- SQL Server: a masked column no longer keeps you from changing or deleting a row.
- PostgreSQL: a cell with a very long text can be edited, and its row deleted. Before, datarig said that it can't apply
  the change.
- An Apply of many long values no longer makes datarig stand still before it asks. On SQLite, 100 changes of 1 MB each
  could take from half a second to several seconds, in which no key was read. Now the status bar says `Preparing 100
  changes…`, and any key cancels before something is sent. Writing the statements also takes less time.
- When an Apply is cancelled, datarig says that the changes are still pending.
- When only the explorer's session of a connection had ended, the changes of a tab could not be applied, and datarig
  said that the tab's connection is not open. Now they are applied on the tab's own session, which is there.
- SQL Server: cancelling a statement in an open transaction closed the tab's session when `XACT_ABORT` was `ON`. Now the
  session goes on, and datarig says how many changes are gone, as the server rolls the transaction back with the cancel.
- When one statement commits the open transaction and begins another (`EXEC` on SQL Server, `CALL` on MySQL and
  MariaDB), datarig says so, with how many earlier changes were kept or rolled back. Before, it went on counting as if it
  was the same transaction, and `:rollback` said that changes were rolled back which had been committed. For the new
  transaction it gives no number, as it can't know what that statement changed in it.
- A new value longer than about 256 KB, such as a long text pasted into a cell, could not be applied. datarig said only
  that "a statement was not written as it must be". Now it is applied. If the server takes no statement of that length,
  its own error is shown.
- SQLite: a row with a long value, in a table without a key, could not be changed ("was not counted"). Now it can.
- With values of about 1 MB in the rows of a result, moving the cursor took up to seconds, and the rows took long to
  appear. Now it is as quick as with short values.
- **Worth checking.** SQL Server: in a table whose primary key is masked for you, a change could go to another row. The
  server shows a mask in place of the key, such as `0` for a number, and datarig looked for the row with that key. Now
  nothing is applied and datarig says why. This concerns 0.68.2 and earlier.
- Server monitor: `X` ends the session of the selected line in the Locks view too, and `c` cancels its statement. It asks
  first and names the session. Before, the hint line named `X` there, but the key only sent you to the Sessions view.
- SQL Server: when the server ends a session that waits, datarig says so at once. Before, a tab went on showing `TX
  open` for a transaction that the server had rolled back, and the explorer was shown as connected while every refresh
  failed, until a disconnect.
- SQL Server: over a slow connection, the export of a table failed with "the server closed the connection", and a large
  result lost the session before its first page. datarig now waits while the rest of a stopped result still arrives, and
  says how much came. `Ctrl+C` a second time closes the connection, and asks first when a transaction is open. When
  datarig closes a session itself, it says so and why.
- SQL Server, MySQL and MariaDB: a procedure or another statement that runs in your transaction may have committed it.
  When the connection was lost meanwhile, or you closed the tab, disconnected or quit, datarig said that the
  transaction was rolled back. Now it says that this is not known, and to check the data.
- A password that another program changes in the config file, in a connection's address or in plain text beside
  it, is noticed while datarig runs. Before, the old one was used until a restart, and nothing said why the
  login failed. datarig now asks before it uses the new one, and shows neither of them. What is open stays
  open.
- **Worth checking.** In the peek at a linked row (`K`), the right-click menu was for the row of the table behind it.
  "Delete row" marked that row, and "Copy row" copied it. Now the menu is for the row you click in the peek: view it, copy it,
  or open it in a tab. Nothing in that menu changes a row.
- "Reconnected" is said once the session is open, and no longer when it was refused.
- Results: a right click on a row's number, or right of the last column, opens the menu for that row. Before, the menu was
  for the row selected before, so "Delete row" marked, and "Copy row" copied, another row than the one clicked. Below the
  last row the menu offers nothing that acts on a row.
- When a tab lost its connection, a short notice in the status bar could hide that for up to three seconds. Now the
  loss is shown at once.
- "Reconnected; the transaction that was open is gone" could disappear as soon as you pressed another key. Now it stays
  for its three seconds, shown as an error, and the answer to the key comes after it. An error that is said meanwhile,
  such as a save that failed, is shown after it too. It is also in the Messages of the statement that reconnected.
- **Worth checking.** SQL Server: when a trigger of another table, reached by a cascade, committed while changes were
  being applied and the Apply then failed or was cancelled, datarig said that nothing was applied, though a part of the
  changes had stayed. Now it says so, and asks before it applies them again. When the connection is lost in the middle of
  a change, it says that the result is not known.
- SQL Server: when such a trigger began a transaction and left it open, datarig said that the changes were applied, though
  they were not committed and went with the session. Now the Apply fails and nothing is applied.
- SQL Server: when such a trigger rolled back and began another transaction, datarig said that the changes were applied,
  though those before it were undone. Now the Apply fails and nothing is applied.
- The SSH tunnel of a connection closes with the last session through it: also when the explorer's session had ended
  before, when `idle_disconnect` closes the last one, and after a password command that failed. A server monitor that
  still reads keeps it open. When the server ended the last session, it stays for the next connect, until
  `idle_disconnect` or a disconnect.
- A statement in a new tab, run while a connection that had closed for being idle still opens its tunnel again, waits for
  the tunnel. Before, it failed with "the tunnel to the server is closed".

## 0.68.2 (2027-01-01)

**Reconnecting could lose uncommitted changes without a word, in 0.68.1 and every earlier version. Please update.** It needs three things:

- a connection to PostgreSQL, MySQL or MariaDB with something open in a tab: a transaction that is not committed, a running query, an export or an import;
- only the explorer's own session had ended, for example closed by a firewall because it was idle. The status bar then says "Connection to ... lost" while the tab goes on;
- you did something that connects the explorer again: `Enter` on the connection, expanding it, opening a console from it, the server monitor, `:ddl`, `:relations`, `:use` in another tab, or `→` on the connection in quick connect.

datarig then closed the sessions of the tabs as well. The server rolled back what was not committed, and queries, exports and imports on that connection stopped. What the server rolled back cannot be brought back, so if this may have happened to you, look whether your last changes are in the database.

Now connecting again leaves those sessions alone, also when it fails or is cancelled. A disconnect or reconnect that you ask for still closes them, and it asks first when a transaction is open or something runs. With `idle_disconnect` set, sessions that nothing used for that long are closed without a question, and an open transaction is rolled back, as before. SQL Server was not affected. The details are in [#1368](https://github.com/DokaDev/datarig/issues/1368).

**Japanese needs a reader.** Every text has a Japanese translation now. Thank you, @Ogunaru, for this work. Japanese cannot be chosen yet: first a native speaker has to read the warnings and the questions before something is changed or deleted. If you would like to do that, please write in [#1266](https://github.com/DokaDev/datarig/issues/1266).

### Fixed

- Server monitor on MySQL: when the server refuses to end or cancel another account's session, the reason says that
  `SYSTEM_USER` is needed as well as `CONNECTION_ADMIN` when that account holds it. Before, it read as if
  `SYSTEM_USER` alone would do.
- When the server ended only the explorer's session of a connection, connecting it again (`Enter` or expanding it in
  the explorer, a new console, the server monitor, `→` in quick connect) closed the sessions of its tabs too, and the
  server rolled back their open transactions without a word. Now they stay, also when the reconnect fails or is
  cancelled, and so do an import and an export that run. A disconnect or reconnect that you ask for still closes them,
  and it asks first when a transaction is open or something runs. With `idle_disconnect` set, sessions that nothing
  used for that long are closed without a question, and an open transaction is rolled back, as before.

## 0.68.1 (2026-12-31)

**Please update to 0.68.2.** In this version and every earlier one, reconnecting could lose uncommitted changes without a word on PostgreSQL, MySQL and MariaDB. The 0.68.2 section says when.

**MySQL and MariaDB: check your data if you changed the time zone between a query and an Apply.** datarig could then change or delete another row than the one in the grid. It concerns you only if all of this is true:

- a `TIMESTAMP` finds the row: it is in the primary key, or the table has no key;
- the session's time zone was changed after the rows were read, for example with `SET time_zone`, or the query had a `SET_VAR` hint for `time_zone` (MySQL);
- another row is at the moment that the same text then means.

If you never change the time zone in a session or by such a hint, you are not concerned. Now datarig reads the time zone before it writes, and applies nothing when it is another one. One rare case is not covered yet, see Fixed.

**Japanese goes on.** Thank you, @Ogunaru, for the texts of the results, the tables and the charts. Japanese cannot be chosen yet.

### Changed

- MySQL and MariaDB: when a query has a `SET_VAR` hint, whatever it sets, datarig takes the settings that its values
  were read in as not known. Cells with text or a `TIMESTAMP` of such a result can't be edited or copied as SQL, and a
  row that is found by a text or a `TIMESTAMP` can't be changed or deleted. Run the query without the hint to edit it.

### Fixed

- **Worth checking.** On MySQL and MariaDB, applying an edit could change or delete another row than the one in the
  grid. This could happen when a `TIMESTAMP` finds the row, as (part of) the primary key or in a table without a key,
  and the session's time zone was changed after the query ran, for example with `SET time_zone`, or on MySQL if the
  query itself had a hint such as `SET_VAR(time_zone='+09:00')`. The same text then stands for another moment. Now
  nothing is applied in that case, and datarig says why.
- Not covered yet: a table without a key that has a `DATETIME` column computed from a `TIMESTAMP`, when the query shows
  the computed column and leaves the `TIMESTAMP` out. If the time zone was changed after the query ran, another row can
  still be changed or deleted. Select the `TIMESTAMP` as well, or run the query again before you edit.
- Export: when you disconnect or delete a connection during an export, the status bar says that it is
  disconnected or deleted. Before, only the end of the export was said. Where its rows are stays in Messages.
- Export of several tables: the table that was being written when you stopped the export is counted as stopped,
  not as failed.
- In a narrow Result tab, the title shows the whole range of rows where it can. The paging status is shortened
  first. Thank you, @Isaac-Atkinson.

### Security

- A password written right after an option that datarig does not have, such as `--passwordPW`, is no longer repeated in
  the terminal, nor is an address that is written as an option.

## 0.68.0 (2026-12-31)

**The server monitor works on SQL Server.** Press `M` on a connection to see the server's load, what each session runs and waits for, and who waits for whom, with the table and index they wait for. `X` ends a session, only if it is still the one shown. It needs SQL Server 2017 or later and a login with `VIEW SERVER PERFORMANCE STATE` (`VIEW SERVER STATE` before SQL Server 2022). Replication and Azure SQL Database are not read yet. See [Server monitor](https://dokadev.github.io/datarig/guide/monitoring.html#sql-server).

**A running datarig notices when another program changes a connection in the config file.** Before, a rule such as `read_only = true` that you set in another window or in an editor held here only after a restart. Now datarig looks at the file before it opens a connection. When something is different it shows what, and opens the connection with the settings of the file only when you press `y`. Sessions that are already open go on as they were opened, and a few changes, such as one of the default rules, still need a restart.

**On SQL Server, half a character no longer costs you a transaction.** A value, name or message with an emoji cut in two ended the session, and what was not committed was lost. A long `FOR JSON` or `FOR XML` result could do this with valid data. Now the session goes on, and the value is shown with a mark.

**SQLite: check cells that hold bytes in a text column, if you edited any.** The grid shows such a value as `0x…`. In 0.67.1 and earlier the cell editor started with those characters, so a change stored them in place of the bytes. Now it starts empty and says why. To find text that looks like this, run `SELECT * FROM t WHERE typeof(x) = 'text' AND x LIKE '0x%'` with your table and column.

**SQLite: an edit no longer overwrites what another program changed meanwhile.** datarig compares a value with the one it read before it writes over it. It left out, without a word, cells with bytes or with text such as `0xC9A1`, and every cell of a `BLOB` or `REAL` column or of one without a type. Now it compares these too, also before it deletes a row. If one has changed, nothing is applied and datarig says so.

**Numbers from SQLite are numbers in Excel,** whatever the type of their column. In `NUMERIC` and `DECIMAL` columns, and in columns without a type, the export wrote them as text, which Excel does not add up.

**Japanese is on its way.** Thank you, @Ogunaru, for more than half of the Japanese texts. Japanese cannot be chosen yet: that comes when all texts are there and a native speaker has read the warnings.

### Added

- **Server monitor for SQL Server** 2017 and later: `M` on a connection shows its load, its sessions with what
  each runs and waits for, and who waits for whom as a tree, with the table and index they wait for. `X` ends a
  session, only if it is still the one shown, and says how far its rollback is. The login needs
  `VIEW SERVER PERFORMANCE STATE` (`VIEW SERVER STATE` before SQL Server 2022), and `ALTER ANY CONNECTION` to
  end a session. See [Server monitor](https://dokadev.github.io/datarig/guide/monitoring.html#sql-server).
- When another program changed a connection in the config file, datarig offers to open it with the settings
  of the file, without a restart. It shows what is different first and marks what allows more. Only `y`
  takes it over, and a password that the window remembers does not go to another server.

### Changed

- The Host field takes only the name or the address of a server. With anything else in it, such as `host,1433` or
  `host:5432`, datarig says at once that the port goes into the Port field. Before, it looked for a server of that
  name and did not find one.
- Server monitor: until the server answers a cancel or the end of a session, the status bar says what is
  waited for and for how long.
- SQLite: setting `PRAGMA hard_heap_limit`, `soft_heap_limit` or `count_changes` is refused, with the reason.
  Reading them still works. A heap limit holds for the whole program, so a hard one set in a console could
  make other SQLite connections fail with "out of memory". With `count_changes` on, no edit could be applied.

### Fixed

- While a commit or rollback waits for its answer, the status bar no longer offers `Ctrl+C`, which did
  nothing then. Pressing it says that a commit cannot be cancelled and how to stop waiting.
- A connection no longer opens by rules that another program has made stricter in the config file since
  datarig started, such as `read_only = true` set in another window. datarig looks at the file before it
  opens a session, and names the setting and its line. The same goes for another address, tunnel or
  Startup SQL, and for a file that cannot be read. Names, colours and display settings hold up nothing.
- Windows: a file that another program replaces at the moment datarig looks it up is no longer taken for
  another one. The check for SQLite files that an earlier connection left beside a database is not passed
  over then, and a tab goes on knowing which file it shows.
- SQLite: files that an earlier connection left beside a database are also found when the new file is named
  in upper or lower case where the old one was not, on a file system that takes both for the same name.
- SQLite: when datarig cannot look a database file up, it does not connect and says so. Before, it went on
  without the check for files that were left beside it.
- A long error in the Result tab is shown whole. The last character of each full line was missing, and an
  error longer than the pane ended without a sign: its last line now says so, and `j` and `k` scroll it.
- Server monitor: the Locks view of a server with thousands of waiting sessions no longer holds up the screen.
- Server monitor on MySQL and MariaDB: while the monitor's connection is lost, what was read stays on screen in
  the server's own words. Before, it changed to PostgreSQL's, and the header could call the server a primary or
  a standby, which it had not said. On every engine, a cloud provider's name also stays.
- PostgreSQL: with several servers in `host='a, b'` and a space after the comma, the second one is reached as well.
- PostgreSQL: some connections that were refused since 0.67.1, as an address that can be read in two ways, work again:
  through a socket whose folder has `@`, a space or another special character in its name, such as
  `/opt/homebrew/var/postgresql@17`; with nothing after the colon of the port (`host:/db`); with a space after a comma
  between hosts; and with a `hostaddr` beside a `host` that is only a label.
- **Worth checking.** On SQLite, applying an edit could overwrite, without a word, a value that another program had
  changed since it was read. This happened when the cell held bytes, text that is not UTF-8 or text that looks like
  `0xC9A1`, and for any value in a `BLOB` or `REAL` column or in a column without a type. Now nothing is applied then,
  and datarig says that the row was changed, as for other values. Deleting a row checks these values too.
- On SQLite, a cell with a long text (over about 130,000 characters) can be edited, and its row deleted, as can a row
  with hundreds of columns. Before, datarig said that it can't apply the change, or SQLite refused it.
- SQLite: editing a cell that holds bytes in a text column (shown as `0x…`) no longer stores those characters
  in place of the bytes. The editor starts empty there and says why, and with nothing typed the value stays.
- SQLite: datarig says that a connection is disconnected, closed for being idle or deleted once its file
  is closed, not before. When that takes longer than a moment, it says that it is still closing the file.
- SQLite: the Excel export writes a number as a number cell whatever the type of its column, so that Excel adds
  it up. In `NUMERIC`, `DECIMAL`, `BOOLEAN` and `BLOB` columns and in columns without a type it was text. Text that
  spells a number stays text, and so does a number with more digits than Excel shows.
- SQLite on Windows: a database that is made anew at once under the name of a deleted or moved one is told
  from the old one, so datarig does not open it while a `-wal` file of the old one is still beside it.
- SQL Server: a value, name or message that holds half of a character, such as an emoji cut in two, no longer
  ends the session and its open transaction. A long `FOR JSON` or `FOR XML` result could do this with valid
  data, because the server cuts it into rows in the middle of a character. Such a value is shown marked, with
  `�` in each broken place. Every copy, export, filter and row search refuses it, so that it is never
  written as if it were the value.
- SQL Server 2022 and later: after a lost connection, datarig can ask whether the lost session is still on the
  server also when the login holds only `VIEW SERVER PERFORMANCE STATE`.
- A table opened on a connection that is open but may open no more sessions says why in its tab. Before, it said
  that `Ctrl+E` loads it, which it did not. A long reason there and in a Monitor tab breaks between words.

### Security

- **Worth checking.** 0.67.1 did not close every way in which a password in the connection settings was shown, looked up
  as a part of a server's name or written to `errors.log`. This version closes the rest that a program can know. The
  [security advisory](https://github.com/DokaDev/datarig/security/advisories/GHSA-qq3x-g6m4-jfh9) says which addresses
  it concerns and what to do.
- The form hides more of an address that datarig cannot read for certain.

## 0.67.1 (2026-12-30)

**0.67.1 did not fix all of it: please update to 0.68.0.** A login (`user:password@server`), or options with a password, written with percent signs in the place of the server's name was still shown and looked up with the password in it. That holds for the Host field on every server engine, for connection strings and for the host of an SSH tunnel, whose password is in `errors.log` as well. "What was left in 0.67.1" in the [security advisory](https://github.com/DokaDev/datarig/security/advisories/GHSA-qq3x-g6m4-jfh9) lists the ways of writing that were found, and what to do.

**This version stops datarig from showing passwords of your connection settings and from writing them to its log file, but for the case above.** 0.67.0 did so when the password is written in the connection string (`dsn`) itself in certain ways, or in a place that is not meant for it. The code is there since 0.1.0, so take every version from 0.1.0 to 0.67.0 as affected, and 0.67.1 by the case above. Only 0.67.0 was run to see it. A plain address such as `postgres://user:password@host/db`, without special characters in the password, is not affected. Nor is a password in its own field or in the keychain, unless you typed it as a part of an address. The ways of writing are listed under Security, and the details are in the [security advisory](https://github.com/DokaDev/datarig/security/advisories/GHSA-qq3x-g6m4-jfh9). If one of them is yours, please do this:

- **Move the password to the keychain.** Open the connection's form, put the password into its own field, choose the keychain, and take it out of the connection string. See that no `;` with options is left in the host or the database, and no piece of the password in the user.
- **Look through the log file.** It is `errors.log` in `~/Library/Application Support/datarig/state` on macOS, in `~/.local/state/datarig` on Linux and in `%LOCALAPPDATA%\datarig` on Windows, or where `DATARIG_STATE_DIR` or `XDG_STATE_HOME` say. Search it for your password, and for lines with `unknown option`, `takes no parameters` or `ssh.failed`. Delete those lines, or the whole file: datarig makes a new one. This update does not clean it.
- **Change the password** in these three cases: you connected with an address that has `;password=` in it, or with another one that Security names for the look-up of a server; your screen, a screenshot or that log was shared with others, for example in a bug report; or others use the same machine: before this version the log was not closed to them. On macOS the folder it is in is, on Linux that depends on your home folder.

**Two kinds of address that worked before are refused now**, as a piece of the password could be taken for the server's name. See Changed for how to write them.

**On SQL Server, a statement may take as long as it needs.** Before, datarig gave the connection up when the server sent nothing for 30 seconds, for example while a statement waited for a lock. The session and its open transaction were lost, and a run of several statements could be left half done. Now datarig waits, and `Ctrl+C` cancels the statement.

### Changed

- datarig does not connect any more when a piece of the password could be taken for the server's name. Two kinds of
  address that worked before are refused: one with an `@` in its database that is not encoded, such as
  `mysql://user:password@host/a@b`, and one with `password=`, `passwd=`, `pass=`,
  `passfile=` or `pwd=` inside its user or password. In the user, the password and the database, write `@` as `%40`,
  `/` as `%2F`, `?` as `%3F` and `=` as `%3D`. Then it connects. An address whose server is `localhost` or an IP
  address is not concerned.

### Fixed

- SQL Server: a statement for which the server sends nothing for more than 30 seconds no longer loses the
  session and its open transaction. It happened while a statement waited for a lock, or worked that long before
  its first row, also when it saved cell edits. A statement runs for as long as it takes now, and `Ctrl+C`
  cancels it.

### Security

- **Worth checking.** A password in the connection string (`dsn`) could be shown above the tabs, in the list of
  connections and in the form, and be written to `errors.log`. This concerns: `host=... password=...`; an address with
  several hosts; `?password=...` in an address; a `/` or `?` in the password that is not encoded; options after
  semicolons, as in `sqlserver://host;user=...;password=...`; `Server=...;Password=...`; addresses that begin with
  `jdbc:`; and a scheme that is mistyped or in capitals, such as `postgre://`. The last two could put the user and the
  whole password into `errors.log`, and some of the others a piece of the password.
- **Worth checking.** An address you typed letter by letter in the form, with an `@` in its password that is not
  encoded, could be taken apart wrongly: a piece of the password was shown and saved as part of the user.
- **Worth checking.** With `sqlserver://host;user=...;password=...` and no port, datarig asked the system to look up
  everything after `//` as the server's name, with the password in it. The same happened with a login or such options
  in the Host field or in the host of an SSH tunnel, and on PostgreSQL with an `@` in the password that is not encoded,
  when the address has other parameters. All of this was seen in runs of 0.67.0. Whether the system passed
  such a name on to a name server (DNS) was not observed. It is possible.
- A password written where it does not belong was shown, and in part written to `errors.log`: as the value of
  `password_source`, `id` or `color`, as `auth` or in the user (`user:password`) of an SSH tunnel, in the
  host of an SSH tunnel (`user:password@server`, `server;password=...`: all of it is in `errors.log`), in an address given
  as a tunnel's name or typed after `:conn` or `:monitor`, and in the program's options `--config` and `--password`.
- datarig now shows an address only when it is certain which part is which. Otherwise you see `(DSN)`. A server's name
  with percent signs is an exception in this version, fixed in 0.68.0. Messages no longer repeat a part of an address,
  or a value that does not belong where it is. An unknown program option is repeated without what follows its `=`. A
  password written right after a long option (`--passwordPW`) is still repeated, on the terminal only.
- When a server's or a library's reason has a piece of the password in it, the reason is left out, on the screen when
  connecting and in `errors.log`. The error's code and the common reasons are still told.
- On macOS, Linux and other Unix, only you can read `errors.log` from now on. What is in it already stays there.
- On Linux, datarig uses a newer version of the library that it reaches the keychain with (zbus 6.11.0), with a fix
  for a published problem: another program that may send it messages over D-Bus could end its connection to the
  keychain or use up its memory ([RUSTSEC-2026-0740](https://rustsec.org/advisories/RUSTSEC-2026-0740.html)).

## 0.67.0 (2026-12-29)

**datarig opens a config file that has settings it does not know.** This is for you if you run two versions on one machine, or misspelt a setting. Before, the whole file was refused and no connection showed. Now your connections show, and what is not known stays in the file as it is.

An unknown setting can be a restriction, so the connections it may concern stay closed. They have a `!` with the reason, and `:unknown` lists every such setting with its line. To open them, update this datarig, or correct the line, and start it again. 0.66.0 and earlier still refuse such a file. See [Connections](https://dokadev.github.io/datarig/guide/connections.html#unknown-settings).

**Changing where the secret of an SSH tunnel is kept no longer deletes it.** Before, the tunnel's password or key passphrase was lost when you changed its place and left the field empty, for a tunnel set up in the connection itself, and for any tunnel when the new place could not be written. If a connection asks for it since such a change, type it once more and save it.

**Look for old copies of your config file.** When 0.66.0 or earlier was killed right while it saved, a copy can still be there. It is beside the config file, named `.tmp-` and 32 letters and digits, and has your password in it if the config file has one in plain text. datarig does not remove these, as other programs use such names too. Quit every datarig, look at the file, then delete it. Copies that this version leaves are removed at a later start. See the [FAQ](https://dokadev.github.io/datarig/faq.html).

**Saved queries keep the right connection in more cases** with two datarig windows open, when `scripts.toml` was broken, emptied or removed for a while. When it is not clear which connection a renamed query had, it has none, and datarig says so.

**Security:** the SSH library behind the tunnels is updated (russh 0.65.4), with fixes for three published problems. One of them let a hostile SSH server fill the memory.

### Added

- A config file with settings that this datarig does not know, for example from a newer one on the same
  machine, opens now. Before, the whole file was refused and no connection showed. What is not known stays in
  the file as it is, also when you change something else.
- An unknown setting never weakens a protection quietly. In a connection, its environment, tunnel or Startup
  SQL it keeps those connections closed; in the default rules, or as an unknown name at the top level, all of
  them. In `[secrets]` no new password is stored, in `[updates]` no update is looked for, and in `[history]`
  no new filter is kept. For display settings the default is used.
- A line at the top of the explorer says how many settings are not known, and closed connections have a `!`
  with the reason. `:unknown` lists them with their lines. A misspelt setting shows up there too.

### Fixed

- When a save is refused because of earlier changes that could not be saved, the message also names
  `secrets.default_source` if that was changed, not only the connections.
- `:update` no longer says that a restart brings the new version when an older Homebrew version was
  started by its full path: it says which version Homebrew has now, and the path that starts it.
- When datarig is killed right while it saves, a copy of the config file, `secrets.toml`, `scripts.toml` or
  `update.toml` can stay beside it. datarig now removes such a copy at a later start, once it is 10 minutes
  old and only when it is certain that it is its own.
- Copies that 0.66.0 and earlier left are not removed. They are named `.tmp-` and 32 letters and digits, beside
  the file, and one of the config file has your password in it if that has one in plain text. Quit every
  datarig, then you can delete them. See the
  [FAQ](https://dokadev.github.io/datarig/faq.html).
- Two datarigs that save a password to `secrets.toml` at the same time no longer lose one of them.
- The tabs of a connection that cannot open, for example because its environment is not defined, say why.
  Before, a Monitor tab went on saying "Connecting…", and a table tab named a key that did not load it.
- When a connection has its password in plain text in the config file and gets a new one, datarig now says so if
  the file could not be saved without the old one: where the new password is, and that the next start uses the
  old one. Before, it could say that the connection was saved, or that the new password was in the config file
  when it was not.
- Saved queries with two datarig windows, when `scripts.toml` was broken for a while: a query renamed
  meanwhile keeps the connection that the other window gave it, and a connection deleted meanwhile does not
  stay in the file. When it is not clear which connection a renamed query had, it has none, and datarig
  says so.
- A `scripts.toml` that was emptied or removed while datarig ran is written again at the next save, also
  when no connection changed. Before, quitting could leave it empty.
- A closed tab that you bring back says when another connection is saved for its query by now.
- Changing where the password or key passphrase of an SSH tunnel is kept no longer deletes it. For the tunnel
  of a connection itself this happened each time the secret field was left empty, and for every tunnel when
  the new place could not be written. Now the secret is written to its new place first. If that fails, nothing
  changes, and datarig says so. **If a connection asks for its tunnel's password or passphrase since you changed
  where it is kept, it was deleted: type it once more and save it.**
- When the password of a connection and the secret of its own tunnel change their place in one save, both move,
  or neither does.
- When saving a form removes a stored password or SSH secret, datarig says so.
- When the secret of a tunnel preset cannot be written to the secrets file, datarig says so. Before, the
  message was replaced at once by the one that the tunnel is saved.
- On Windows a save of the config file, `secrets.toml`, `scripts.toml` or `update.toml` could fail with
  "access denied" when another datarig saved the same file at that moment.
- On Windows a save that is refused while another program, such as a virus scanner, has the file open is
  tried again for up to a second. If it is still refused, the file stays as it is, and `errors.log` says
  which step failed.

### Security

- SSH tunnels use a newer version of the SSH library (russh 0.65.4), with fixes for three published
  problems in its client. One of them let a hostile SSH server fill the memory
  ([GHSA-ppq4-8rhp-9xrq](https://github.com/Eugeny/russh/security/advisories/GHSA-ppq4-8rhp-9xrq)).

## 0.66.0 (2026-12-28)

**Several datarig installs on one machine no longer share what they have told you.** This is for you if you have datarig from Homebrew and in a conda environment, for example. Before, skipping a version in one install hid the notice in all of them, and only the install you updated first showed What's new. Now each install remembers for itself what you skipped and what it has shown. The check on GitHub is still one for all, once a day.

After this update, the message that writes to SQLite files can wait for your commit may show once more, also when you saw it with 0.65.

`:update` **says which datarig you are running.** It names its version and how it was installed, the other installs on your `PATH`, and which one starts when you type `datarig`. An install that is not on your `PATH`, such as one in a conda environment that is not active, is not found. See [Updates](https://dokadev.github.io/datarig/guide/updates.html).

`Space s c` **saves the connection of this tab for its saved query.** Use it when two datarig windows chose different connections for the same query and yours is the one to keep. A tab that comes back after a restart now says when another connection is saved for its query. Nothing changes until you ask for it.

**On Linux, datarig connects to the keychain again by itself** after the session bus or the keyring's daemon was restarted. Before, reading a saved password failed after such a restart.

### Added

- `Space s c` saves the connection of this tab as the one of its saved query, also when another datarig window
  chose a different one. The message about that names the key.
- A saved query's tab that comes back after a restart on another connection than the one saved for the query
  says both. Nothing changes until you ask for it.
- `:update` names the datarig that runs, with its version and how it was installed, and the other installs on
  your `PATH`, and says which one typing `datarig` starts. It opens a dialog now, also when there is no newer
  release.

### Changed

- Several datarig installs on one machine, for example from Homebrew and in a conda environment, each keep
  their own skipped version, update notice and What's new. Before, skipping a version in one hid it in all
  of them, and only the first one updated showed What's new. The check on GitHub stays shared, once a day.
- With several datarig windows open, What's new and the update notice show in one window of each install,
  and a second window keeps your answer. The notice comes back after a week also when you quit without an
  answer to it.
- `update.toml` keeps the folder of each install. An older datarig beside this one works as before.

### Fixed

- When a password or SSH secret cannot be saved, datarig says that it is not saved and is only kept until you
  quit, or that it stays in the config file. Before, it only named the error.
- When the keychain fails while it saves or removes a password, or does not answer in time, datarig says that
  it does not know the outcome. For a removal it names the entry to look for. Before, it claimed that the
  password was still there.
- On Linux, datarig connects to the keychain again by itself after the session bus or the keyring's daemon was
  restarted. Before, reading a saved password failed after such a restart.
- With two datarig windows open, a connection of a saved query that could not be saved at first and is
  saved later no longer takes the place of one that the other window chose meanwhile. datarig says so.
- A saved query that you open again is on the connection that another window gave it, not on the one it had
  before.
- When `scripts.toml` was emptied or removed while datarig ran, it says that it wrote the connections of saved
  queries again from what this window knew.
- A SQLite file that another program moved away and put back untouched could be refused as changed, when it
  went in the instant after a statement ended. It opens again now.

### Security

- On Linux, another program of the same user could cut datarig off from the keychain until a restart, with
  one unusual message (RUSTSEC-2026-0724). It no longer can. Passwords you saved before are still found.

## 0.65.1 (2026-12-27)

Fixed: datarig could drop connections, environments and settings that something else had written to `config.toml`. **Update every datarig on the machine and restart the ones that are open:** 0.65.0 and older still overwrite the file, also while a 0.65.1 runs beside them.

**What happened.** datarig read `config.toml` when it started, and each save wrote all of it back. What you had added in a second datarig or in an editor since then was gone, without a word. Connecting to a profile was enough, as datarig remembers the last one used.

**Now a save writes only what you changed in that window.** Messages says once that something else changed the file. You see those changes after a restart.

**When the same thing was changed on both sides,** the file keeps what is there. datarig names it, and your form stays open: restart datarig, then make your change again. This also holds for a connection whose environment, tunnel or Startup SQL was changed elsewhere. For a setting, the value you choose last is saved.

**Passwords.** datarig no longer saves a password for a connection that was changed or deleted elsewhere. Before, when you connected again to the one used last, the password you typed for its old server was saved for the new one, or stayed in the keychain after the connection was deleted.

**If datarig cannot write your config file** (another tool manages it, or it is on a read-only file system):

- New connections and what you set with `:set` hold until you quit, as before. The password of such a connection is no longer left in the keychain.
- A connection cannot be deleted there. Before, it left the list and lost its password, and was back at the next start.

**An editor can still overwrite.** Load the file again in the editor before you change it. See [When something else changes the file](https://dokadev.github.io/datarig/guide/connections.html#changed-elsewhere).

**Saved queries keep their connections when two datarig windows are open.** Before, saving a query in one window could drop the connections of the queries that the other window had saved, and a window with a query open could put its old connection back after another window had chosen a different one. The queries themselves were not lost. Now a window saves only the connections you changed there. When both windows changed the same one, the one saved first stays and the other window says so. A connection that was lost earlier does not come back by itself: open the query, pick its connection and save it again. An older datarig that runs beside this one can still drop them.

**A setting that this version does not know is named.** The error for the config file says which one it is and on which line, and that a newer datarig may have written it.

### Fixed

- Saving no longer drops what another datarig or an editor changed in `config.toml` while this one runs.
  A save writes only what you changed in that window. Before, connecting to a profile was enough to lose
  connections, environments, tunnels and settings that were added elsewhere, without a word.
- When a connection, tunnel, environment or Startup SQL was changed on both sides, nothing is overwritten:
  datarig names it, and the form stays open. So it does when the environment or tunnel that a connection
  uses was changed elsewhere, and when only a password was typed for a connection that was.
- A password typed while connecting is not saved when the connection was changed or deleted elsewhere: it
  would have gone to the wrong server, or stayed in the keychain for good. It is kept until you quit.
- A connection or folder that could not be saved is not changed in the window either. Before, it seemed to
  be there until the next start. With a config file that cannot be written at all it still holds until you
  quit, and datarig says so.
- Deleting a profile removes its saved password only once the config file is saved. When the file cannot be
  saved, the profile, its tabs and its password stay.
- When the config file has a setting that this version does not know, the error names it and its line, and
  says that a newer datarig may have written it. Before, it said only "a TOML error on line 20".
- Saving a query no longer drops the connections of queries that another datarig saved since this one
  started, and a query that is open here no longer takes back the connection that another datarig gave it.
  When both windows changed it, the one saved first stays, and the other window says so.
- When `scripts.toml` cannot be written, saving, renaming or deleting a query says that its connection was
  not saved. It is written as soon as it can be. What a later version adds to `scripts.toml` or
  `keychain.toml` stays there.

## 0.65.0 (2026-12-26)

Manual commit works on SQLite files now. If your environment has `commit = "manual"`, what you write to a SQLite file waits for your commit from this version on.

**Writes to SQLite files may wait for you now.** Until 0.64 each write to a SQLite file committed by itself, whatever the environment said. Now `commit = "manual"` holds there too, as on the other databases. If an environment of yours has it already, it holds for SQLite files from now on. The `staging` and `prod` presets have it.

- The first statement that may write opens a transaction. It stays open until you commit (`Space x c`) or roll back (`Space x r`).
- **While it is open, no other program can write to the file**, and neither can your other tabs. The status bar says `file locked`.
- **A commit can be refused while another program reads the file** (not in WAL mode). The transaction stays open then, and until you commit again or roll back no other program can start to read the file either. datarig says so, and names the tab when one of yours is reading.

**To keep the old way**, give those profiles an environment with `commit = "auto"`. Without an environment, or without `commit` in it, each write commits by itself as before. See [Manual commit](https://dokadev.github.io/datarig/guide/manual-commit.html).

**When a transaction on a SQLite file is open:**

- `Ctrl+C` on a write asks first if earlier changes would be lost: SQLite can stop a write only by rolling back the whole transaction.
- `Ctrl+C` on a statement or a commit that waits for the file stops the wait at once. Before, it went on to the end of the lock wait.
- A write in another tab that waited for the file names the tab that holds it.
- Quitting waits, for 3 seconds at most, until SQLite has undone the open transaction and closed the file.

**Fixed, on every database: closing over a commit that is still on its way.** When you closed the tab, disconnected or quit at that moment, datarig said that the transaction is rolled back, though the commit could still go through. Now it asks. You can wait for the commit, and on a SQLite file also stop it and roll back. If you leave a commit on its way to a server, datarig says that it is not known whether it was kept, so check the data.

**Fixed: your commit could erase another program's rows in a SQLite file.** This could happen on macOS and Linux with versions 0.48.0 to 0.64.1, when all of this happened in this order:

- You had a transaction open on a SQLite file, for example after a `BEGIN` and an `UPDATE`.
- You opened the same database file as text with `:e`, or chose it as the file of an import. datarig could not read it as text, but the transaction's lock was gone from then on.
- Another program wrote to the file. It should have been told that the file is locked, but its write went through.
- You committed. The rows of the other program were gone, and `PRAGMA integrity_check` found nothing wrong.

datarig then said "disk I/O error" and that your change was rolled back, though it was in the file. If you remember that, compare the file with a backup, or with what the other program should have saved. Without these steps your files are not affected.

Now datarig does not open a database file as text or for an import while a connection has it open, and does not replace it by a save or an export. It names the tab that has it. When the file fails with an I/O error at a commit, datarig says that it is not known whether the changes were kept.

**Before you move, copy, replace or restore a SQLite file, disconnect its profile.** Then look that no `-wal` file with a size above zero is beside it (`shop.db-wal` for `shop.db`). Only then move or copy it.

If there is one, another program is usually still using the file, or was killed. Close it, then run `sqlite3 shop.db "PRAGMA wal_checkpoint(TRUNCATE);"`, which moves the rows into the database.

**Why.** In WAL mode SQLite keeps the last committed rows in the `-wal` file for a while. Up to 0.64.1 they could stay there after you disconnected or quit. Nothing was lost while the two files stayed together, but a copy of `shop.db` alone lacked them, and a file that took its place was overwritten with the old rows, by datarig too. Now datarig moves these rows into the database as it disconnects and quits. When another program is using the file they have to stay: datarig then names the file, and does not open another one in its place.

**A SQLite file that is moved, deleted or replaced while it is open.** An editor that saves by a rename and some sync tools do that. A write was then reported as done, while the file at that path never got it. Now datarig refuses writes and commits with the reason. An open transaction stays open: you can read and export its rows, and commit it when the file is back unchanged.

If you moved a file while it was open, disconnect **before** you put it back, and put it back only if no program has written to it since: to disconnect or reconnect afterwards is too late. [The guide](https://dokadev.github.io/datarig/guide/sqlite.html#file-gone) has the steps. A copy into the same file (`cp backup.db shop.db`) is not noticed, so disconnect before that too.

**A locked table on PostgreSQL no longer stops you at once.** The server's own autovacuum can lock a table for a moment, often right after a failed import:

- An import waits up to 2 seconds for the table before it says that it is locked.
- Starting an edit, and an export, look once more after half a second. Before, the edit was refused, and the export read the table with one statement instead of in chunks.

**After a lost connection, you can ask whether the session is still there.** Since 0.64.1 datarig says when it is not known if a write was committed. Messages now also shows a query for that session, to run on the same connection. As long as it answers `1`, the session is still on the server, and the change may still come. Once it answers `0`, the session has ended, and the table shows how. There is no such query where it could not be trusted:

- behind a connection pooler
- for a SQL Server login that may not see other sessions
- on MySQL with `performance_schema` turned off
- on PostgreSQL, when the connection was lost during the first run of a session

See [When the connection is lost](https://dokadev.github.io/datarig/guide/editor.html#when-the-connection-is-lost).

**The update notice knows more ways to install datarig.** It recognises a conda package (conda, mamba or pixi) and says how to update it. For Homebrew it names the tap that datarig came from. There is no official conda package yet.

**Korean texts.** The Korean user interface reads more naturally now. Thank you, @Ogunaru, for ten pull requests on them. Three are in this version (copying and exporting; the editor, explorer, relations, plans and monitor; replication and the notice of pinned tabs), the others came with earlier versions. With these, all parts are in.

Also in this version:

- **SQLite, settings that a transaction ignores.** Inside a transaction `PRAGMA foreign_keys = …` and `PRAGMA journal_mode = …` change nothing, and SQLite does not say so. datarig refuses them there now and says to commit or roll back first.
- **SQLite, pragmas that name a folder or a file.** `temp_store_directory`, `data_store_directory` and, on macOS, `lock_proxy_file` can no longer be set: a profile reaches its own file only. To have SQLite's temporary files elsewhere on macOS or Linux, start datarig with `SQLITE_TMPDIR` set to the folder.
- **SQLite, other files.** `ATTACH`, `DETACH` and `VACUUM INTO` are refused before they are sent. datarig asked first, and SQLite then said `not authorized`.
- **PostgreSQL, a commit that begins a new transaction** (`COMMIT AND CHAIN`). The status bar counts only the changes of the new transaction now. Before, it went on counting those that were committed already.
- **An Apply that ended the whole transaction** (a deadlock, a trigger's `RAISE(ROLLBACK)`) says in the status bar how many earlier changes went with it.

### Added

- After a connection is lost under a statement that may have been committed, Messages shows a query that
  says whether the lost session is still on its server. While it is, the change may still come; once
  it has ended, the table shows how the statement ended.
- SQLite: the status bar says `file locked` while your open transaction holds the file's write lock. A
  write in another tab that waited for it names the tab that holds the file, and an import into the
  file is refused at once instead of failing after a wait.

### Changed

- Revised Korean UI phrasing for copying and exporting.
- Revised Korean UI phrasing for the editor, explorer, relations, plans, and monitor, and aligned Excel and password storage wording across catalogues.
- Unified Korean replication wording and clarified pinned-connection notices for DDL and table tabs.
- SQLite: `commit = "manual"` in an environment now holds for SQLite files too, as on the other
  databases. **Writes to them wait for your commit** (`Space x c`); until 0.64 each one committed by
  itself whatever the environment said. While such a transaction is open no other program can write to
  the file. The first one says so once. To keep the old way, use an environment with
  `commit = "auto"` for those profiles.
- The update notice recognises a datarig that was installed as a conda package (conda, mamba or pixi) and says
  how to update it, instead of naming an archive to download. For a Homebrew install it names the tap that
  datarig came from, not always `dokadev/tap`.

### Fixed

- Closing a tab, disconnecting or quitting while a commit was on its way said that the transaction would
  be rolled back, and the commit could still be carried out. datarig now offers to wait for it or, on a
  SQLite file, to stop it and roll back.
- SQLite: `Ctrl+C` stops a statement or a commit that waits for a lock at once, and not at the end of
  the lock wait.
- An Apply that ended the whole transaction (a trigger's `RAISE(ROLLBACK)`, a deadlock) says in the
  status line how many earlier changes went with it, not in Messages alone.
- SQLite: an Apply that waited for a file another tab holds names that tab.
- SQLite: a commit that failed or was stopped because the file is being read says that no program can
  read the file until you commit again or roll back, and names the tab when one of yours reads it.
- A session that closes while its commit is on its way to the server no longer says that the server
  rolls back: whether the commit was kept is not known.
- PostgreSQL: after `COMMIT AND CHAIN` the status bar counts the changes of the new transaction only.
- PostgreSQL: an import waits up to 2 seconds for a table that is locked, before it says so. It gave up at
  once, also when only the server's own autovacuum held the table for a moment, as it does soon after an
  import that failed or was cancelled.
- SQLite: when the file is moved, deleted or replaced while it is open, datarig says so and writes nothing
  more. A write or a commit was reported as done, while the file at that path never got it. An open transaction
  stays open: its rows can be read and exported, and it can be committed when the file is back
  unchanged.
- SQLite: when files of SQLite's (`-wal`, `-shm`, `-journal`) stay beside the path of a file that was replaced
  or moved, datarig names them, also as you disconnect and quit, and opens no new connection to that path while
  they are there. A new tab, an import or a reconnect wrote the old rows over the new file. datarig never touches
  these files: [the guide](https://dokadev.github.io/datarig/guide/sqlite.html#file-gone) says what to do with them.
- SQLite: `PRAGMA temp_store_directory = …` and `PRAGMA data_store_directory = …` are refused, as `ATTACH` is.
  They ran after a yes, and named a folder for every SQLite session of the running datarig. So is
  `PRAGMA lock_proxy_file = …` on macOS, which made files of its own and took the place of the file's locks.
- SQLite: a statement about another file or folder (`ATTACH`, `DETACH`, `VACUUM INTO` and these pragmas) is
  refused before it is sent. datarig asked first, and SQLite then said `not authorized`.
- SQLite: inside a transaction, `PRAGMA foreign_keys = …` and `PRAGMA journal_mode = …` change nothing,
  and SQLite does not say so. datarig refuses them there now and says to commit or roll back first,
  as it does for `VACUUM`, `PRAGMA synchronous = …` and `PRAGMA wal_checkpoint`, which fail there.
- SQLite: opening a database file as text (`:e`) or choosing it for an import while a transaction was
  open in it dropped the transaction's lock on Linux and macOS. **Another program could then save
  rows that your commit erased.** datarig refuses such a file now while a connection has it open, and
  does not replace it by a save or an export either.
- SQLite: when the file fails with an I/O error at a commit, a write, an Apply or an import, datarig
  says that it is not known whether the changes were kept. It said that they were gone, though they
  could be in the file.
- SQLite: a certificate, a key or a theme that is an open database file no longer drops its lock, and a
  save or an export does not replace the `-wal` or `-journal` file of an open database, which can hold
  rows that were saved already.
- SQLite: quitting datarig, or ending it with a signal, waits up to 3 seconds until SQLite has undone
  a transaction that is still open. Before, a large one could be left unfinished in the file, which a
  read-only profile then could not open.
- SQLite: `Ctrl+C` on a write asks first when it would take earlier changes of your open transaction
  with it, as SQLite can only stop a write by rolling back the whole transaction. The messages about a
  transaction that ended, a locked file and a file that changed meanwhile no longer speak of a server.
- SQLite: disconnecting or quitting moves the last committed rows from the `-wal` file into the database. They
  could stay in the `-wal` file: nothing was lost while the two files stayed together, but a copy of the database
  alone lacked them, and a file that took its place was overwritten with the old rows. When another program is
  using the file they have to stay: datarig then says so, and does not open another file in that place.
- PostgreSQL: starting an edit and an export read a table's structure once more after half a second when the
  table is locked. They gave up at once, also when only the server's own autovacuum held the table for a moment:
  the edit was refused, and the export read the table with one statement instead of in chunks by its key.

## 0.64.1 (2026-12-26)

When the connection is lost while a statement that writes is running, the server may commit it all the same. datarig did not say so until now. It also could not run `VACUUM` on a SQLite file.

**After a lost connection, look at your data before you run a write again.** Otherwise the same rows may go in twice.

**What the server does.** This is about a statement that ran outside a transaction when its connection was lost, for example in a network failure or as a tunnel closed:

- **PostgreSQL, MySQL and MariaDB** run it to its end and commit it. The change may show in the table only some time after the connection was lost.
- **SQL Server** stops it and rolls it back when it sees the connection end. But if it had committed already and only the answer was lost, the change is there.

**Who may have met this.** Anyone who ran such a write with an earlier version, on one of these four databases. datarig said only that the connection was lost, so running the statement again looked like the right thing to do (0.64.0 already said more for PostgreSQL with `paging = "hold"`). SQLite has no connection that could be lost.

**What to do about past cases.** If you remember a write that you ran again after a lost connection, look for its rows twice:

- With an `INSERT`, look for rows that are the same in every column but a generated key or a time. For example: `SELECT customer_id, amount, count(*) FROM orders GROUP BY customer_id, amount HAVING count(*) > 1`. Rows can also be alike for a good reason, so check each pair before you delete one.
- With an `UPDATE` that counts from the old value, such as `SET stock = stock - 1`, the change may have been made twice. The table alone does not show it: compare the value with what it should be.
- A statement that a unique key refused the second time, or an `UPDATE` to a fixed value, did no harm.

**What datarig says now.** For a statement that may write: "Not known if it was committed, check the data". In a run of several statements it names the one that was running; those before it are done, those after it did not run. A plain read says only that the connection was lost, as before. See [When the connection is lost](https://dokadev.github.io/datarig/guide/editor.html#when-the-connection-is-lost).

Inside an open transaction the server rolls everything back, unless the statement that ran commits by itself: a `COMMIT`, or DDL on MySQL and MariaDB. After an Apply in the grid whose result is not known, the status line now keeps saying so.

Also in this version:

- **SQLite, VACUUM works.** It always failed with `authorization denied`, and the file was not changed. `ATTACH`, `DETACH` and `VACUUM INTO` are refused as before, so that a profile reaches its own file only.
- **SQLite, a file left by a program that was killed.** When another program ended in the middle of a large transaction, datarig could not connect to its file. With a profile that may write it connects again now: SQLite rolls back what was unfinished, and datarig says so. A read-only profile leaves the file alone and says what is wrong with it.

### Fixed

- When the connection is lost while a statement that may write runs, datarig says that it is not known
  if it was committed, and to check the data. It said only that the connection was lost, though
  PostgreSQL, MySQL and MariaDB run such a statement to its end and commit it: run again, it may put
  the same rows in twice. **After a lost connection, look at your data before you run a write again.**
- After an Apply whose result is not known because the connection was lost, the status bar keeps
  saying so. It showed for a moment only, and then just the lost connection.
- SQLite: a file that another program left with an unfinished transaction, as it was killed, can be
  opened again with a profile that may write. Connecting failed with "attempt to write a readonly
  database". SQLite rolls the transaction back, and the status line and Messages say so. A read-only
  profile, Test, and a file or folder that may not be written say what is wrong instead.
- SQLite: `VACUUM` works. It always failed with `authorization denied`, as SQLite builds the new file in
  a temporary database of its own, and datarig refuses every `ATTACH`. Only that database is let
  through, and only while `VACUUM` runs: `ATTACH`, `DETACH` and `VACUUM INTO` are refused as before.

## 0.64.0 (2026-12-25)

An open transaction is now hard to forget: the status bar shows it in the warning colour from the start, counts what ran in it, and counts down when it is about to end by itself. This version also corrects what datarig said after a commit that did not happen.

- **Seen from the moment it opens.** With manual commit, or after a `BEGIN` of yours, the status bar shows something like `◆ TX open · 5 statements, 3 changes · 120 rows · 4:12` in the warning colour. Statements that only read are counted too, next to those that may have written. In a narrow terminal the line gets shorter instead of being cut, and the number of changes always stays.
- **A countdown before it ends by itself.** Once it has sat idle for `tx_idle_warning` (5 minutes unless you set it), the status bar says in how long datarig ends it, such as `rolls back in 25:00`. That is `tx_idle_rollback`, for transactions opened by manual commit. When a shorter `idle_disconnect` comes first, it says `session closes in 4:30`. A statement you run starts the time over.
- **Not by colour alone.** The mark of such a transaction becomes `◆!` in the tab bar, the explorer and the status bar. With another tab in front, the status bar names the tab: `◆! tab 3: rolls back in 4:30`. See [Manual commit](https://dokadev.github.io/datarig/guide/manual-commit.html).
- **Themes.** The transaction in the status bar takes the colour `warning` now. If your theme sets `accent_warm` for it, set `warning` instead.

**After a commit that did not happen.** In two cases earlier versions gave a wrong account of the transaction:

- **PostgreSQL, a commit stopped by a cancel.** The message said that the transaction is still open and also that the server had rolled it back. It was still open, and kept its locks until it was rolled back or its session ended. Now it says only that, with the key that rolls it back.
- **MySQL, MariaDB and SQL Server, a commit the server refused.** This happens, for example, when a MySQL server has become read-only. The error was right, but a second line in Messages blamed a deadlock or a lock wait timeout. That line is gone.

If you met one of these, look at the table before you run anything again. A refused commit kept nothing. After a commit stopped on PostgreSQL nothing was kept either, also when you committed again, with one exception: if you went back to a savepoint of your own and then committed, what came before that savepoint is in the table. Check too that no transaction was left open in that tab.

**PostgreSQL, results held open.** This is about environments with `paging = "hold"`. A statement that changes rows and returns more than a page of them, such as `INSERT … RETURNING`, stayed uncommitted while you read its pages, and nothing said so: if the connection was lost then, the rows on the screen were not in the table. Such a statement is now read to its end and committed before its result is shown. A `SELECT` that calls a function which may change rows is still held open, and datarig now says that nothing is committed until the result is read to its end or closed.

Such a function runs only for the rows that were read, with either paging setting: a first page of 500 rows runs it 501 times, however many rows the result has, unless a sort needs all of them first. See [Paging and locks](https://dokadev.github.io/datarig/guide/environments.html#paging-and-locks).

Also in this version:

- **MySQL and MariaDB, dates with a zero.** The check of an import names a date such as `0000-00-00` when the session's `sql_mode` refuses it, with its line and column. Before, the check said that every value could be stored, and the import then failed with no row kept.
- **MariaDB, JSON in results.** For a user with privileges on a table alone, a JSON column is shown, copied and exported as JSON in a console result and in an export of several tables. It was text there.
- **Korean UI.** The wording for profiles, secrets, files, results, tables and charts is revised. Thanks to @Ogunaru for this (#1158, #1174).

### Added

- Once an open transaction has sat idle past `tx_idle_warning`, the status bar counts down to its
  end: `rolls back in 4:30` for `tx_idle_rollback`, `session closes in 4:30` for a shorter
  `idle_disconnect`. When it is in another tab, the status bar names the tab.
- The mark of such a transaction changes its shape, not only its colour: `◆!` instead of `◆` in the
  tab bar, the explorer and the status bar. The explorer shows it for a failed transaction too.

### Changed

- Revised Korean UI phrasing for profiles, secrets, and files.
- Revised Korean UI phrasing for query results, table filters, and charts.
- An open transaction stands out in the status bar from the moment it opens: in the warning colour,
  with the tab's `◆`, and with every statement that ran in it next to the changes, for example
  `◆ TX open · 5 statements, 3 changes · 120 rows · 4:12`. In a narrow terminal the line gets
  shorter instead of being cut, and always keeps the number of changes. A theme that sets a colour
  of its own for `accent_warm` colours it with `warning` now.

### Fixed

- PostgreSQL with `paging = "hold"`: a statement that changes rows and returns more than a page of them
  (`INSERT … RETURNING`) is read to its end and committed before its result is shown. It stayed
  uncommitted while you read its pages, and nothing said so. The status bar says meanwhile that its
  changes are not committed yet, and `Ctrl+C` rolls them back.
- PostgreSQL with `paging = "hold"`: a `SELECT` that calls a function which may change rows says that
  nothing is committed until the result is read to its end or closed, and when the connection is lost
  meanwhile, datarig says that those changes were not committed.
- PostgreSQL with `paging = "hold"`: when the connection ends during the commit of a statement that
  changes rows and returns them, datarig says that whether it was committed is not known.
- MariaDB: a JSON column is shown, copied and exported as JSON in a console result, and in an export
  of several tables, for a user whose privileges are on the table alone. It was text there.
- MySQL, MariaDB: the check of an import names a date with a zero month or day, such as `0000-00-00`, that the
  session's `sql_mode` refuses. Such a file was said to be fine, and the server then refused it; with rows
  skipped by a key of dates, the check ended without a reason.
- A commit that a cancel stopped on PostgreSQL said both that the transaction is still open and that
  the server rolled it back. It says only the first now: it is open, and the key that rolls it back.
- A commit that MySQL, MariaDB or SQL Server refused, for example as the server had become
  read-only, no longer adds in Messages that the cause was "a deadlock or a lock wait timeout".
- When a server says that a transaction is still open after a commit or rollback it refused,
  datarig says that it is open and how to end it.

## 0.63.0 (2026-12-25)

An import can now skip the rows whose key is in the table already. This version also fixes what datarig shows of MariaDB tables to users with few privileges, and imports into compressed columns and PostgreSQL arrays of times.

- **Skip rows that are there.** Until now an import stopped at the first key that was taken, with no row kept. That is still the default. To skip such rows, choose one of the table's unique keys at "If a key is there already", below the columns. The check then says how many rows go in, how many are skipped and by which key, before anything is written. See [Import a file](https://dokadev.github.io/datarig/guide/import.html).
- **Only the key is compared.** The other columns of a skipped row are neither compared nor changed, also when the file has other values for them. An import does not update rows.
- **When it is not certain, no row is kept.** The keys are looked up again while the rows go in, and if one was added or removed since the check, the import stops. A row that another unique key of the table refuses stops it too.
- **When you cannot choose a key.** The dialog says why, for example when the table has a trigger for `INSERT`, which may change the keys, or when the file does not fill the whole key.
- **MariaDB, users of one table.** A user with privileges on a table alone, not on its database, now sees its foreign keys and check constraints in the explorer, and its JSON columns as JSON in the table tab. They were missing, as if the table had none.
- **MariaDB, compressed columns.** An import fills columns made with `COMPRESSED`, and dates and times in MariaDB's older format. It left them out before, so a table that needs a value in one could not be imported into.
- **PostgreSQL, arrays and ranges of times.** An exported `timestamptz[]` or `tstzrange` column can be imported again when the session has another time zone than your computer. The import refused the file before, because it took the same instants at another offset for changed values.

Two limits of skipping: a row that somebody deletes after the second look at its key stays skipped, and a MySQL or MariaDB server that writes its binary log with `binlog_format=STATEMENT` refuses such an import, with no row kept.

### Added

- An import can skip the rows whose key is in the table already, instead of stopping at the first one:
  choose the key at **If a key is there already**, below the columns. The review says how many rows go in
  and how many are skipped before anything is written. Only the key is compared: the other columns of a
  skipped row are neither compared nor changed. The keys are looked up again as the rows go in, and if any
  of them has changed by then, no row is kept.

### Fixed

- MariaDB: a column made with `COMPRESSED` can be filled by an import, and a cell of one says at
  once that a value is too long. The type was not recognised, so an import left the column out and
  the cell left the check to the server. The same goes for dates and times kept in MariaDB's older
  format, which the server shows as `datetime /* mariadb-5.3 */`: an import fills them too.
- MariaDB: a user with privileges on a table alone, not on its database, sees the table's foreign
  keys and check constraints in the explorer, and its JSON columns as JSON in the table tab. They
  were missing, as if the table had none. An import into a table that refers to itself could take
  it for one that does not when it looked for a refused row.
- MySQL and MariaDB: for a user of single columns of a table, the explorer says that the foreign
  keys are not known when some are not listed; on MariaDB the check constraints too.
- PostgreSQL: an exported `timestamptz[]` or `tstzrange` column goes back into a table when the session
  has another time zone than this computer, whose offsets the export has. The import took the same
  instants at another offset for changed values, and was refused.
- The structure of a SQLite table names an index's collation wherever it is not the column's own. An
  index with `COLLATE BINARY` on a `NOCASE` column takes both `a` and `A`, and nothing said so before.

## 0.62.1 (2026-12-24)

This version fixes an import into SQL Server that could store another number than the file has, and say nothing.

**Who is affected.** Only imports into **SQL Server** with 0.60.0, 0.60.1, 0.60.2, 0.61.0 or 0.62.0, of a file that writes numbers **with a plus sign**, such as `+0.25`. Files without one are not affected, and neither are the other databases.

**What happened.** In a `decimal`, `numeric`, `money` or `smallmoney` column, such a number was rounded to the decimal places of the other numbers sent with it (up to 100 rows go together). With `1.5` in the next row, `+0.25` was stored as `0.30`. The import said that every row went in.

**How to find such rows.** The table alone does not show it: `0.30` looks like any other value. Look in the file:

- First, search it for a plus sign before a number: `LC_ALL=C grep -naE '(^|[^0-9A-Za-z])\+[0-9.]' file.csv`. This works for any separator, and for JSON with numbers as text. Convert a UTF-16 file to UTF-8 first, as grep finds nothing in it. If no line is found, no number was rounded.
- Then, for the lines it finds, compare the number with the row in the table, by its key. A row whose value is not equal to the number in the file was rounded: `0.30` for `+0.25`. Do not go by the number of decimal places, as the column shows all of its own: `+0.5` and `0.50` are the same number.
- Last, correct these rows. Or delete the rows of that file, if nothing else has changed them since, and import it again with 0.62.1.

Apart from that, a `-0` in a `float` or `real` column could be stored as `0`, without its sign, whether the file has plus signs or not. The two are equal in every comparison.

Also in this version:

- **PostgreSQL, columns of object numbers.** In an `oid` column, a number with a leading zero, which the server would read as octal, is refused with the reason.
- **MariaDB, tables with a trigger.** The structure of such a table can be read without the `TRIGGER` privilege, so files can be imported into it and its rows can be edited.
- **Korean UI.** The wording for connections, engines and transactions is revised. Thanks to @Ogunaru for this (#1150).

### Changed

- Revised Korean UI phrasing for connections, engine checks, and transactions.

### Fixed

- MariaDB: the structure of a table with a trigger is read for a user without the `TRIGGER`
  privilege too, so a file can be imported into it and its rows can be edited. The review of the
  import says that the trigger's text is not visible.
- An import into SQL Server stores a number written with a plus sign as the file has it. Beside numbers of
  fewer digits, `+0.25` was stored as `0.30` in a `decimal` column, and `money` columns did the same, without
  a word; beside whole numbers the server refused the file. A `-0` in a `float` column keeps its sign, too.
- PostgreSQL: a number that starts with 0, such as `070`, is no longer taken for an `oid`, `xid`,
  `xid8` or `cid` column. The server reads it as octal and stored 56 without a word. An import names
  its row, and the grid says why.

## 0.62.0 (2026-12-24)

This version finds rows with the same key inside a file before an import starts, and makes SQL files from SQL Server ready to run. It also has clearer wording in the Korean UI.

- **A key that is twice in the file.** The check of an import now finds rows that have the same primary key or unique key as an earlier row, and lists each with the row and the line of the first one. Until now the server refused such a file while the rows went in, and no row was kept. Only what is certain is listed: texts that only the column's collation takes for the same (`a` and `A`) are still left to the server, and so is every key of a table with a trigger for `INSERT`. See [Import a file](https://dokadev.github.io/datarig/guide/import.html).
- **SQL Server, export from the explorer.** Exporting a table there as SQL `INSERT` or `UPDATE` was refused for every table since 0.54.0. It works now.
- **SQL Server, identity columns.** An exported `INSERT` file of a table with an identity column can be run as it is: it turns `IDENTITY_INSERT` on for the table and off again at the end. If you add these two lines to such files by a script, it can leave them out now. The user who runs the file needs the `ALTER` right on the table.

Rows whose key is in the table already are not skipped yet: such a row still stops the import, with no row kept.

The Korean UI has new wording for safety warnings, editing, import, actions, keys, menus, settings, tips and updates. Thanks to @Ogunaru for this (#1120, #1143, #1146).

### Added

- Import: the check finds rows of the file that have the same primary key or unique key as an earlier row, before
  anything is written, and names both rows with their lines. Until now the server refused such a file while the rows
  went in. Whole numbers, decimals and UUIDs are the same key in every way to write them, every other value only when
  it is written the same.

### Changed

- Korean UI: revised wording for safety warnings, cell editing, import, actions, keyboard help, menus, settings, tips and
  update notices.
- SQL Server: an exported SQL `INSERT` file of a table with an identity column can be run as it is. It turns
  `IDENTITY_INSERT` on for the table first and off at the end. A copy as `INSERT` says that the server needs this.

### Fixed

- SQL Server: tables are exported from the explorer as SQL `INSERT` and `UPDATE`. Every table was refused with "a column
  is computed", also one without such a column. An export as SQL from a table's tab was right.

## 0.61.0 (2026-12-24)

This version imports JSON files into a table, on PostgreSQL, MySQL, MariaDB, SQL Server and SQLite: press `I` on the table in the explorer, as for a CSV file. When a server refuses a row of an import, the report now names that row when it can be sure. And on SQLite, JSON exports write numbers as numbers, so **a script that reads those files may need a change**. It also fixes a case on SQLite where the grid stored another value than the default you asked for.

What to check, if you used an earlier version:

- **Worth checking on SQLite**, if you set a cell to its default in the grid (`Space d D`) with 0.44.0 or later. When the default is a word without single quotes, such as `DEFAULT active` or `DEFAULT "active"`, and the table has a column of that name, the cell got the value of that column in its row, and not the word `active`. To find such cells, look at the table's `CREATE TABLE` for a default like this. If the column `state` has it, `SELECT * FROM t WHERE state IS active` lists the rows where both columns have the same value: a cell that you set to its default is among them, unless one of the two was changed since. Rows that you added were right.
- **An import whose outcome was not known**, on MySQL, MariaDB or SQL Server with 0.60. When the connection was lost during the commit, the query in the report could give a wrong answer for some keys: 0 ("none is") although every row was in, with a `FLOAT`, `SET`, `TIMESTAMP`, `real` or binary key, or a trigger that changes the key; and 1 although no row was in, on SQL Server with a `varchar` key of some collations. If you went by such an answer, look at the table once more.

About JSON files:

- **An array of objects, or an object on each line** (JSON Lines). The keys are matched with the columns by name, and you can change where each one goes. As with CSV, every value is checked before anything is written, and then every row goes in, or none does.
- **A key that a row lacks** gives it the column's default, or NULL without one. The review says for each key how many rows that is, before you start. Where the column needs a value, or the table numbers its rows, it is a problem and nothing starts.
- **A key that turns up late** in the file is shown to you with the columns again, before anything is written.
- **Numbers keep every digit.** Arrays and objects go into `json` columns, and arrays into PostgreSQL arrays too, also of an enum, but not of a domain or a composite type.
- **A file that is not JSON** is refused with its row, line and character, and the text around that place. Nothing is repaired.

What it does not do: put the keys of an object inside a row into columns of their own, tell `null` in JSON from NULL in a `json` column (both become NULL), take an object of more than 16 MB, make a table from a file, or skip or update rows whose key is there already. See [JSON files](https://dokadev.github.io/datarig/guide/import.html#json-files).

The refused row: the server takes many rows in one statement, so until now the report could only say that it was one of up to 1,000. Once the import is rolled back, datarig looks for the row in transactions that are rolled back as well, for at most 10 seconds. Where it could name a wrong row, it names the rows of the statement as before: for a table with a trigger, a foreign key to itself or a check that calls a function of your own, and often for a key that is taken after the first 1,000 rows (SQL Server: 100). On SQLite that is so for every such key.

If you use JSON from SQLite in a script: a number in a `NUMERIC`, `DECIMAL`, `BOOLEAN`, `BLOB`, `ANY` or untyped column was written as the string `"5"`, and is now the number `5`. A `BOOLEAN` column gives the `1` and `0` it holds. Text is always a string, also when it reads as a number. This is so in JSON, indented JSON, JSON Lines and Copy as JSON. Columns declared `INTEGER` or `REAL` have not changed, and nothing changes on the other databases.

The Korean UI has clearer and more even wording: one word for each thing, and the right particle after `datarig`. Thanks to @Ogunaru for this (#1118).

### Added

- [Import](https://dokadev.github.io/datarig/guide/import.html#json-files) JSON files into a table: an array of
  objects, or an object on each line. The keys are matched with the columns, and every value is checked before
  anything is written, as for CSV files. A key that a row lacks gives it the column's default, and the review says how
  many rows that is. Numbers keep every digit, arrays and objects go into `json` columns, and arrays into PostgreSQL
  arrays.

### Changed

- When the server refuses a row of an [import](https://dokadev.github.io/datarig/guide/import.html), the report names
  that row and its line, and no longer up to 1,000 rows of which it is one. Where another row could be meant, it still
  names the rows of the statement: for a table with a trigger, a foreign key to itself or a check that calls a function
  of your own, and often for a key that is taken after the first 1,000 rows (SQL Server: 100).
- Unified UI terminology in most of the Korean UI (`column`, `statement`, `grid`, `filter`, `fetch`, `secrets file`) and fixed Korean particle agreement after `datarig`.
- SQLite: JSON, JSON Lines and Copy as JSON write each value as what the file holds. A number in a `NUMERIC`,
  `DECIMAL`, `BOOLEAN`, `BLOB`, `ANY` or untyped column is a JSON number (`5`), no longer the string `"5"`, and text
  that reads as a number (`'5'`) is always a string. A script that reads such values as strings needs a change.

### Fixed

- The check of an [import](https://dokadev.github.io/datarig/guide/import.html) finds a row without a value for a
  PostgreSQL domain that takes no NULL. The server refused it only once the import ran.
- **Worth checking.** SQLite: setting a cell to its default in the grid could store the value of another column of the row,
  when the default is a word without single quotes (`DEFAULT active`, `DEFAULT "active"`) and a column has that name. The
  default is the word itself, and is stored so now. So it was since 0.44.0. Without such a column a bare word was refused.
- When a connection is lost during the commit of an import, the query of the report could answer 0, "none is, and you can
  import again", although every row was in the table: with a unique key that is a `FLOAT`, `SET` or `TIMESTAMP` of MySQL
  and MariaDB, a `real` of SQL Server or a binary column, or with a trigger that changes the key. On SQL Server it could
  also answer 1 although no row was in: with a `varchar` key of some collations, when the table has `ss` and the file `ß`.
  The query now looks for the value as it was sent and as the key compares it, and does not go by a key that may still
  miss the row.
- SQLite: a statement that you stop just as the library begins to read a table is said to be cancelled, and no longer
  to have failed with `interrupted`.

## 0.60.2 (2026-12-23)

This version fixes one bug on SQL Server with a backslash right before a line break. An edit or a delete in the grid could reach another row: the one that is the same apart from the backslash and the line break. And such a text was stored without them. Both were said to be done. If you use SQL Server, please read what is worth checking. The other databases are not affected.

### Fixed

- **Worth checking.** On SQL Server, an edit or a delete in the grid could reach another row: when the values that find the
  row have a backslash right before a line break, and there is another row that is the same without them. This could
  happen with a primary key too, when the key is such a text. It was said to be applied. So it was since 0.46.0.
  `WHERE c LIKE '%\' + CHAR(13) + '%' OR c LIKE '%\' + CHAR(10) + '%'` finds the rows whose text `c` has a backslash
  before a line break. Look at these, and at rows that are like them without the two.
- **Worth checking.** On SQL Server, a text with a backslash right before a line break was stored without them: `C:\in\`,
  a line break and `D:\out` became `C:\inD:\out`. Before a carriage return alone, the backslash was lost, or, in a text of
  more than 4,000 characters, the last character of the text. So it was since 0.46.0 for values typed or pasted into the
  grid and for what Copy as SQL and the SQL export wrote, and since 0.60.0 for imports. What was lost cannot be seen in
  the table. If you wrote shell scripts, LaTeX or lists of folders to SQL Server with datarig, compare those values with
  where they came from.

## 0.60.1 (2026-12-23)

This version closes a PostgreSQL connection on a network that hangs. It stayed open until you quit datarig, even after the app said that it was closed, and a statement that was still running kept its locks on the server. It is closed now 2 seconds after you disconnect or close the tab, 10 seconds after a `Ctrl+C` that nothing answers, and about a minute after a `Ctrl+C` when only that connection hangs. If the server has not taken the cancel by then, datarig sends it again for up to a minute. It does not get through when the network is back later than that, after you quit, or through an SSH tunnel once you disconnected: the statement then keeps its locks until it ends, or until you end it from the Monitor on another connection. No data was stored wrong by this, so there is nothing to check in your tables.

### Fixed

- After an Apply whose result is not known because the connection was lost, `Space d a` keeps the dialog
  open to read the changes, without its Apply button, and says how to check them. It closed at once.
- MySQL and MariaDB: the query that asks what became of an import's commit gives its answer a short column
  name, so that it is in sight at 80 columns.
- PostgreSQL: on a network that hangs, a connection is closed 2 seconds after you disconnect, and 10
  seconds after a cancel that nothing answers. It stayed open until you quit, although the app said that it
  was closed. The cancel of a statement that was still running is sent again for up to a minute, so
  that its locks go once the network is back.
- After a disconnect or a closed tab, the app no longer says that the open transaction was rolled back or that the query
  was cancelled: the server does that once it sees the connection end. When a cancel had no answer, it
  says that neither could be confirmed.

## 0.60.0 (2026-12-23)

This version imports a CSV or TSV file into a table you have, on PostgreSQL, MySQL, MariaDB, SQL Server and SQLite: press `I` on the table in the explorer. It also fixes cases where the grid stored a value as another one, or changed another table, and did not tell you, so some of your data is worth checking.

About the import:

- **All rows or none.** datarig reads the whole file and checks every value before it writes anything, and lists each problem with its row, line and column. The rows then go in in one transaction. If the import fails, or you stop it, no row of the file is kept.
- **Values as the file has them.** A value that would be rounded, cut or changed is refused. The one exception: MySQL may change the last digit of a long number in a `json` column. The review counts such numbers and shows a few before you start.
- **The table you checked.** If its columns, defaults or triggers change after the check, the import stops with no row kept. A function that a trigger or a default calls is compared on PostgreSQL, but not what that function calls in turn; on MySQL and MariaDB no such function is.
- **When the outcome is not known, it says so.** If the connection is lost while the server commits, either all rows are in the table or none is, and rows that are not there yet may still come. The report has a query that says when this is decided: do not import the file again before that. If the file fills no unique key, look for its rows in the table first, as nothing stops it from going in twice.
- **Older encodings.** Files in CP949, Shift_JIS, GB18030, Big5, the Windows code pages and others are read when you choose the encoding. datarig does not guess it, so look at the preview.

What it does not do: make a table from a file, read JSON or Excel files, or skip or update rows whose key is there already (such a key stops the import). It does not import into views and foreign tables, into PostgreSQL tables with a rule for `INSERT`, into MySQL and MariaDB tables without transactions (MyISAM, Aria, MEMORY), into SQL Server tables with a trigger, or on read-only connections. The import commits by itself at the end, also where you commit by hand. See [Import a file into a table](https://dokadev.github.io/datarig/guide/import.html).

What to check, if you used 0.59.0 or earlier:

- PostgreSQL: tables with a rule (`CREATE RULE … DO INSTEAD`) that makes the change in another table and gives the row back. A row you added, changed or deleted in the grid was said to be applied, but the other table was changed, and a row of it may be gone. `SELECT * FROM pg_rules` lists your rules.
- PostgreSQL: values you typed or pasted into the grid in `numeric` columns with a scale below zero or above the precision, such as `numeric(5,-2)` (rounded: `1234.50` became `1200`), on version 15 and later.
- PostgreSQL and SQL Server: rows you added in the grid to a table with a column whose default comes from its domain (`CREATE DOMAIN … DEFAULT …`) or was bound to it (`sp_bindefault`). If you left that column out, the grid showed NULL, and the default was stored.
- SQL Server: values you typed or pasted into the grid in `varchar(n)`, `varbinary(n)`, `char(n)` and `binary(n)` columns made under `SET ANSI_PADDING OFF` (spaces and zero bytes at the end dropped).
- SQL Server: values you typed or pasted into the grid in `float` columns, from about 1.8e16 to 7e25 with many digits and written with an exponent (some stored as the number next to them). The same goes for such rows written by a copy or an export as SQL.
- MySQL and MariaDB: the character U+6661 in columns of the character set `cp932` (stored as U+6659).
- SQLite: text you typed or pasted into the grid in columns of type `ANY`, outside a `STRICT` table. Text that reads as a number was stored as that number: `001` became 1, `1.50` became 1.5. A `TEXT` column, and `ANY` in a `STRICT` table, kept the text as it was. Also large numbers with an exponent in `NUMERIC` and `DECIMAL` columns (`6.811786198285142e16` became `68117861982851424`).

Values you did not edit in the grid were not changed, except in a table that a rule changed instead.

### Added

- Import a CSV or TSV file into a table: `I` on the table in the explorer, its menu, or `:import`. You choose
  which column of the file goes where, datarig checks every value of the file before anything is written, and
  then every row goes in, or none does. See
  [Import a file into a table](https://dokadev.github.io/datarig/guide/import.html).
- An import reads files in other encodings than UTF-8 when you choose one, among them CP949, Shift_JIS, GB18030,
  Big5 and the Windows code pages. Bytes that mean nothing in it are refused with their line. See
  [Encodings](https://dokadev.github.io/datarig/guide/import.html#encodings).

### Changed

- PostgreSQL `character(n)` and SQL Server `nchar(n)`: text that ends in spaces is taken only when it fills the
  column, as `char(n)` of SQL Server has it already. The server fills a shorter one up with spaces, so `x` and `x` with
  a space after it became the same value, and nothing said so.
- **Worth checking.** SQLite: a column of type `ANY`, outside a `STRICT` table, stores text that reads as a
  number as that number, so `001` typed in the grid became 1 with nothing said. Such text is now refused at
  the cell. If you typed codes with zeros in front, or numbers such as `1.50`, into such a column, look at
  what it holds. A `TEXT` column, and `ANY` in a `STRICT` table, keep the text as it is.

### Fixed

- When the connection is lost while the server commits, datarig said that the outcome is not known and to check the
  data. It says now also that a change which is not there yet may still come, as long as the server has the lost
  session open: after an Apply in the grid, and after a commit by hand.
- **Worth checking.** A new row in the grid showed NULL for a column that is left out and has its default from
  elsewhere: from its domain on PostgreSQL (`CREATE DOMAIN … DEFAULT …`), or bound to it on SQL Server
  (`sp_bindefault`). The server stored that default. The new row shows it now, and such a column that is `NOT NULL`
  no longer asks for a value.
- **Worth checking.** SQL Server: some numbers from 2^54 (about 1.8e16) up to about 7e25 in a `float` column,
  written with an exponent as the grid shows them, were stored as the double next to them, and a filter by one
  did not find it: `6.811786198285142e16` became `6.8117861982851416e16`. That is about one in seventy of those with
  many digits. The grid, the copy and the export as SQL and the filter write them in full now.
- MySQL and MariaDB: the character U+6661 in a column of the character set `cp932` is refused at the cell: the
  server stores another one, U+6659, and says nothing.
- SQLite: a large number with an exponent in a `NUMERIC` or `DECIMAL` column is refused when the library would keep
  it as a whole number with other digits: `6.811786198285142e16` was kept as `68117861982851424`.
- **Worth checking.** PostgreSQL 15 and later: a value put into the grid in a column of `numeric` with a scale below
  zero, such as `numeric(5,-2)`, or above the precision, such as `numeric(3,5)`, or of a domain over one, was
  rounded and nothing said so: `1234.50` was stored as `1200`. The cell says now what would be stored.
- **Worth checking.** PostgreSQL: a table with a rule (`CREATE RULE … DO INSTEAD`) that makes the change in another
  table and gives the row back: the grid said a new, changed or deleted row was applied, though this table stayed as
  it was and the other one was changed. Such a change is refused now, with the name of the rule. `SELECT * FROM
  pg_rules` lists the rules of your tables.
- **Worth checking.** SQL Server: a column made under `SET ANSI_PADDING OFF`, as old scripts did, drops the spaces
  at the end of a `varchar(n)` value and the zero bytes at the end of a `varbinary(n)` one, and the same in a
  `char(n)` or `binary(n)` that takes NULL. The grid took such a value and went on showing it as typed. The cell
  says now what would be stored. To find these columns, look in `sys.columns` for the ones of these types whose
  `is_ansi_padded` is 0. Such a `binary(n)` also takes fewer bytes than its length now, as it is not filled up.
- More values that only the server refused, at the Apply, are said at the cell. MySQL and MariaDB: bytes
  and text longer than their column holds (`varbinary(n)`, `TINYTEXT`, `TEXT`, …), text that is not a
  `uuid`, a `TIME` past 838 hours. SQL Server: a `money`, `smallmoney`, `datetime` or `smalldatetime`
  out of its range, and `24:00:00` in a `time`. PostgreSQL: text with a NUL character.
- A key that is twice in a PostgreSQL `jsonb` object is said also when the object holds a number too large
  for a double.

## 0.59.0 (2026-12-22)

This version shows every result set of a `CALL` on MySQL and MariaDB, each in a tab of its own. It also fixes more cases where a value was stored as another one, or rows were left out, and datarig did not tell you, so some of your data is worth checking.

What to check, if you used 0.58.1 or earlier:

- SQL Server: values you typed or pasted into the grid in `binary(n)` columns (shorter ones filled up with zeros), `uniqueidentifier` columns (text after the value dropped) and `float` columns (numbers nearer to zero than about 2.2e-308 stored as 0).
- PostgreSQL: values you typed or pasted into the grid in `name` columns of a UTF-8 database (cut after 63 bytes).
- MySQL and MariaDB: values you typed or pasted into the grid in `binary(n)` columns (shorter ones filled up with zeros) and `YEAR` columns (`-0` and `+0` stored as 2000). Also any procedure you ran with `CALL` whose result set was larger than `spill_limit` (1 GB unless you set another), under `paging = "hold"` or inside a transaction: it was stopped there, and what it does after that result set was not done.
- SQLite: values you typed or pasted into the grid in columns of a type that names neither text nor numbers, such as `STRING` or `DATETIME`: a `+` before a number, zeros at its end and spaces around it were lost (`+821012345678` became `821012345678`).
- Any engine: files you exported with `All rows`, and rows you copied, from a result larger than `spill_limit` that was not the last of its run: a statement before the last, or on SQL Server a result set after the first of a batch. They lack the rows past the limit. The same goes for such a result whose temporary file could not be written, as on a full disk.

Values you did not edit in the grid were not changed.

### Added

- On MySQL and MariaDB every result set of a `CALL` has a result tab of its own (`Result 1.2`), read
  whole, where only the first was shown, and only its first page by default. What a procedure
  returned before it failed or was cancelled stays.

### Changed

- MySQL and MariaDB: the labels of a `SET` are checked at the cell and must be spelled as the column has
  them, as those of an `ENUM` already must. `B` for the label `b` was stored as `b`, saying nothing; the
  cell now says how the label is written. Their order, and a label given twice, are taken as before.
- **Worth checking.** SQLite: a column whose type is not named as text or as numbers (`STRING`,
  `DATETIME`, …) takes a value only when it stays as typed. SQLite reads such a type as one of numbers:
  `+821012345678` became `821012345678` and `1.50` became `1.5`, saying nothing. The cell now says what
  would be stored. Values typed or pasted there before may have lost a sign, a zero or a blank; a
  column made as `TEXT` keeps every character.

### Fixed

- On MySQL and MariaDB, a `CALL` whose result set is larger than `spill_limit` runs to its end. Under
  `paging = "hold"` and inside a transaction it was stopped at the limit, and what the procedure
  does after that result set was not done, with nothing said. If you ran such a procedure, it is
  worth checking that it did all of its work.
- A result that keeps only its first rows, as its temporary file reached `spill_limit` or could not be
  written, now always says so, on its tab and in Messages. For a statement before the last of a run,
  and for the result sets after the first of a SQL Server batch, nothing was said, and an export of
  `All rows` wrote the rows kept as if they were all. If you exported such a result of more than
  1 GB (or of the limit you set), it is worth checking the file.
- More values that the server would store as others, saying nothing, are refused at the cell: bytes
  short of a `binary(n)` column's length (MySQL, MariaDB and SQL Server fill them up with zeros; the
  reason shows what they would store), text after a `uniqueidentifier` (SQL Server drops it) and a
  PostgreSQL `name` of more than 63 bytes in a UTF-8 database (the rest is cut off).
- A number is taken as the grid shows it, also with an exponent: SQLite's `1e300` in a `STRING` or
  `DATETIME` column and SQL Server's `1.0000000116860974e-7` in a `real` one were refused, so such a row
  could not be cloned.
- SQL Server: a `float` nearer to zero than about 2.2e-308, which was stored as 0 with nothing said, is
  refused at the cell. A `datetimeoffset` may be typed with an offset of hours alone (`+09`), which the
  server refused.
- MySQL and MariaDB: `-0` and `+0` in a `YEAR` column, which were stored as 2000, are refused at the cell.
- On PostgreSQL, the filter dialog sees that a condition on a table's whole row by the table's name
  (`to_jsonb(users)->>'status' = 'paid'`) may be one on any column: the few values such a filter
  loads are no longer remembered as a column's values without a condition.
- On SQL Server, a column typed in another case than the table's (`offset` for `Offset`) is found in
  the filter's `ORDER BY` and in the conditions the filter dialog reads, where the database ignores
  the case of names, as most do. In a database that tells case apart it stays an unknown column.
- On PostgreSQL, a `name` column of another collation than its own (`name COLLATE "POSIX"`) can be
  filtered by a value, edited and followed through its foreign keys, where the server failed or
  datarig refused before. One of a nondeterministic collation is refused, and the status line says
  why.

## 0.58.1 (2026-12-22)

This version fixes values and failures that datarig did not tell you about. If you used 0.58.0 or earlier, some of your data is worth checking.

What to check:

- SQL Server: values you typed or pasted into the grid in `money`, `smallmoney`, `datetime` and `smalldatetime` columns (rounded), and in columns of a type made over another one, as by `CREATE TYPE … FROM decimal(6,2)` (numbers and times rounded).
- PostgreSQL: values you typed or pasted into the grid in `money` columns (rounded), in `jsonb` columns (one of the two kept where a key was given twice), and in columns of a domain (numbers and times rounded; over `varchar(n)`, spaces at the end cut).
- MySQL and MariaDB: new rows you gave `0` in an `AUTO_INCREMENT` column (stored as the next number), and any procedure you ran with `CALL` that returns rows: one that failed after its first result set was shown as having succeeded. On MySQL also values you typed or pasted into `json` columns (long numbers, and a key given twice).
- SQLite: values you typed or pasted into the grid in `NUMERIC` and `DECIMAL` columns, and in those of a type SQLite does not know, such as `STRING` (long numbers, and zeros before a number).
- Any engine: CSV and TSV files of one column whose last value was NULL, which lack that row. So do those whose last value was an empty text, in TSV and in CSV with `quote=never`.

Values you did not edit in the grid were not changed.

### Fixed

- A value typed or pasted into the grid that the server would store as another one, saying nothing,
  is now refused at the cell, with the value it would store. This had been so since the grid could
  be edited; the items below name what is checked now.
- SQL Server: a `money` with more than four digits after the point, a `datetime` between its steps
  of 1/300 s, and a `smalldatetime` with seconds. Text padded with spaces to exactly the length of
  a `char(n)` column, which is stored as typed, is no longer refused.
- MySQL and MariaDB: `0` in an `AUTO_INCREMENT` column of a new row, which became the next number.
  MySQL's `json`: a number with more digits than a double holds, and the same key twice in an object.
- PostgreSQL: the same key twice in an object of a `jsonb`, and a `money` with more digits after the
  point than the server keeps.
- SQLite: a number in a `NUMERIC` or `DECIMAL` column with more digits than SQLite keeps, and text
  such as `00123` in a column of a type it does not know (`STRING`), which became a number.
- A value typed or pasted into a column of a type made over another one, a SQL Server
  `CREATE TYPE … FROM decimal(6,2)` or a PostgreSQL domain over `varchar(20)`, is checked at the cell as
  one of the type it is over. The server refused such a value only at the Apply, or rounded it and
  said nothing.
- A CSV or TSV file of a result with one column keeps its last row when that row is NULL. The row
  was counted in the message and missing from the file. An empty text in a TSV file, or in a CSV
  file with `quote=never`, was lost the same way.
- Copying cells of one column whose last is NULL or empty, and pasting them with the terminal's
  paste, gives as many values as were copied. Two cells came back as one value, which filled
  every selected cell.
- On MySQL and MariaDB, a `CALL` of a procedure that fails after its first result set is said to
  have failed, with the server's error. Run alone, it was shown as having succeeded.
- When a statement of a run of several fails, or is cancelled, after it has shown rows, that
  statement is the one named, on every engine. The next one was named, though it never ran.
- On MariaDB, asking for the plan of a statement that starts with `ANALYZE`
  (`ANALYZE SELECT …`) says that it is a request for a plan already and names the key that runs
  it, instead of sending a statement the server refuses as a syntax error.

## 0.58.0 (2026-12-22)

This version is about the screens you use every day, on every database. The result grid now colours values by their type: numbers, dates and times, booleans, and structured values such as JSON and UUIDs; `:set grid.cell_colors=off` turns that off. Columns can be moved with `<` and `>`, `g <` and `g >`, or by dragging the header of a selected column, and a table tab remembers their order across a restart. That is a view only: the query and what an edit writes stay as they are. The explorer copies a table's name, its name with its schema, or its columns as a list, and writes a `SELECT`, `INSERT`, `UPDATE` or `DELETE` into the editor for you to fill in, never run. Two fixes to know about: a paste whose first line names other columns than the ones it lands in is now refused, where its values could go into the wrong columns, and a PostgreSQL cancel that arrived just before a statement ran is no longer lost. Thanks to @Isaac-Atkinson for showing the referenced table's name on a narrow focused card in the Relations view in #991 (#902).

### Added

- The explorer copies a table's or a view's name (`y y`), its name with its schema (`y q`) and its
  columns as a list for SQL (`y c`), also from the `Copy` entry of its menu.
- The explorer writes a `SELECT`, `INSERT`, `UPDATE` or `DELETE` for a table into the editor (`s s`,
  `s i`, `s u`, `s d`, or `SQL template` in the menu), never run. What you fill in is written `<…>`,
  and the server refuses a statement that still has one.
- The result grid colours values by their type: numbers, dates and times, booleans, and
  structured values (JSON, arrays, binary data, UUIDs) each have a colour, and text keeps the
  normal one. A peek and the inspector's Row tab use the same colours. NULL, foreign key values
  and pending changes keep their own look. `:set grid.cell_colors=off` turns it off, and a theme
  file sets the colours with `cell_number`, `cell_date`, `cell_bool` and `cell_structured`.
- Move a result's columns on screen: `<` and `>` move the cursor's column (or the whole columns
  selected) one place, `g <` and `g >` to the front or the end, and `Space r R` brings the query's
  order back. A view only: nothing runs, edits go to the column they are made in, and copies and
  pastes follow the columns as shown.
- A table tab remembers the order its columns were moved to, over a refresh and a restart, and when
  a closed tab is brought back. A new tab of the table starts from the last order used.
- Drag the header of a selected column (or of whole columns selected) to move it, with a line where it
  will go; `Esc` leaves it where it was. The grid's right-click menu moves columns too.

### Fixed

- Completion offers a column whose name holds the quote character once that is typed doubled
  (`"a""b` or `[a]]b`, and a doubled backtick on MySQL and MariaDB), in the editor and in the
  `WHERE` and `ORDER BY` fields, and names typed after `[` on SQL Server and SQLite also when `]`
  is already there.
- In the `ORDER BY` field, completion after an opening quote offers columns in any case, as it does
  without one and as the `WHERE` field does. Those in the case you typed come first.
- The filter dialog no longer takes the schema or the table a condition names a column through
  (`shop.status.id`) for a column of that name, so that column's values are remembered for the
  `earlier load` list as they should be.
- On SQL Server and SQLite, the filter dialog sees that a condition with an `OR` or a function names
  a column written in brackets (`[Status]`): the few values such a filter loads are no longer
  remembered as the column's values without a condition.
- MySQL and MariaDB: a plan asked for as the first thing a tab does (`EXPLAIN` or its measured
  form) comes back as a plan also when the server is not the one the connection is set to. It
  waits for the tab's session to say which server it is instead of failing with a syntax error.
- In the relations view, focused cards with a narrow width now show the referenced table
  name (cut in the middle) for columns with foreign keys, rather than just an arrow.
- In the relations view, foreign keys of a narrow focused card that would read the same show `→`
  alone and more of their own names, and a table name that starts with narrow characters and ends
  with a wide one shows its last character.
- SQL Server: a Parquet export takes the type of a `time`, `datetime2` or `datetimeoffset` column
  from the precision it declares, not from its first values, so a value with 7 digits of a second
  after rows of NULL no longer stops the export. A column of 7 digits that holds only NULL now has
  the type it has with values (TIME in nanoseconds, or text).
- A paste whose first line names the result's columns, but not the ones it lands in, is refused and
  says why. A file with a column that is hidden in the grid, or pasted from another column than its
  first, went in by position, into the wrong columns.
- PostgreSQL: a cancel that reached the server after it had parsed a statement and before it ran
  it was lost, and the statement ran to its end. It now stops the run before the statement is
  sent, an export too, and what the run did in a manual commit transaction is undone as with any
  other cancel.

## 0.57.0 (2026-12-20)

SQL Server catches up further. Every result set of a batch now gets a result tab of its own (`Result 1`, `Result 1.2`, `Result 1.3`), so a procedure such as `sp_help` shows all it returns. Manual commit (`commit = "manual"`) works on SQL Server, with the open transaction and its `@@TRANCOUNT` levels in the status bar. Read-only profiles open only when the login's own permissions prove it can write nothing, checked in every database it may open as each session connects. `K` peeks beside a result still being read on SQL Server and SQLite. And rows are no longer lost on the way: a long SQL Server result whose batch fails after it keeps its last page, and a result whose tab is picked while its rows still come in gets every page.

### Added

- SQL Server: every result set of a batch gets a result tab of its own, in the order the server
  sent them, a procedure's (`sp_help`) and an empty one included: `Result 1` for the first,
  `Result 1.2`, `Result 1.3` for those after it. The sets after the first are read-only. A batch
  shows its first 100 result sets and counts the rest in a note.
- SQL Server and SQLite: `K` beside a result the tab is still reading reads on a session of its
  own (SQLite: a second connection to the file), as on MySQL, instead of being refused. It is
  still refused inside a transaction, and on SQL Server after a `TEXTSIZE` or
  `IMPLICIT_TRANSACTIONS` set in the tab.
- SQL Server: read-only profiles connect when the login's permissions prove it can write
  nothing (for example `db_datareader` alone in every database it may open), checked as each
  session opens; anything that writes refuses the session and says which permission did.
- SQL Server: manual commit (`commit = "manual"`). A transaction opens right before the first
  statement that may write and stays open until you commit or roll it back, with the same keys
  and dialogs as on the other databases; a run that opened it and failed rolls it back, and a
  transaction the server ends by itself (`XACT_ABORT`, a procedure that commits) is said so.
- SQL Server: while a transaction has more than one level (a `BEGIN TRANSACTION` inside an open
  one), the status bar shows how many (`@@TRANCOUNT`), since a `COMMIT` then ends only the
  innermost one.

### Fixed

- A statement's result shown while its rows were still coming in (its tab picked during a run)
  no longer stops getting rows: it now gets every page.
- SQL Server: a long result whose batch fails after it keeps its last page, and rows read before
  an error in the middle of a batch are kept.

## 0.56.0 (2026-12-20)

SQL Server catches up on databases: a tab can switch to another database with the database picker or `:use`, and the explorer lists every database the login may open. A safety fix comes with it: a `USE` typed in the editor is now refused before anything is sent. It used to move the session to another database without datarig following it, so an edit could land in a table of the same name in that other database. And under the default no-hold paging, large SQL Server results are no longer held open while you read them.

### Added

- SQL Server: the explorer lists every database the login may open, and a tab moves to another
  with `:use` or "Database and schema…", its completion and result keys following it. Names
  without a schema still resolve in the user's default schema, then `dbo`: the tab says so
  when it names another schema.
- SQL Server: with `paging = "no_hold"` (the default) a plain read with more rows than a page
  ends its request after the first page, so no lock is left while you read; the next page runs
  it again and skips the rows you have, as on the other databases. Results inside a transaction,
  and writes that return rows, are read to their end as before.

### Changed

- When a tab names a schema that names without a schema do not resolve in, the warning now says
  where they resolve instead, as the server said, rather than always `public`.

### Fixed

- SQL Server: a `USE` typed in a statement is refused before anything is sent. It moved the
  session to another database without datarig following it, so a row edit could write into a
  table of the same name in that database.

## 0.55.0 (2026-12-19)

A correctness release, with no new features. Safety first: on SQL Server an Apply checks the table's triggers again inside its transaction; cancelling queued work on MySQL and MariaDB keeps your open transaction; the Monitor never copies or shows a cut statement, or another one's, as whole; MySQL and MariaDB status reads stop at their time limit; and on MariaDB with `performance_schema` off the Monitor can cancel a statement. Then fixes to editing and export, a peek beside a MySQL or MariaDB result still being read, `:msg` to read a notice cut in the status bar, and the PostgreSQL 18 built-ins on read-only profiles.

### Added

- A message too long for the status bar keeps its start and ends with ` · :msg` where it is cut,
  and `:message` (`:msg`) shows the last such message, or the last one that faded, whole and
  wrapped.

### Fixed

- An answer key pressed as a question closes by itself is now ignored in the explorer too:
  `n` no longer opens the new-connection form and `c` no longer copies the profile then.
- MySQL and MariaDB: cancelling a count (or another read) that waits behind an open result is
  answered at once wherever it is in line, not only the first one. Before, a later one got no
  answer and the tab's connection closed after a minute, ending an open transaction.
- PostgreSQL: a cancel that reaches the server only after its statement ended no longer stops
  the next run: the next run waits until the server has taken that cancel in.
- Reverting whole columns selected from their headers no longer unmarks the rows marked to be
  deleted.
- A number typed in another form of the value as read (`+5` or `007` over `5`, `1.50` over a
  float's `1.5`) is no longer a pending change that writes the same value.
- The export dialog says before Export is pressed when the result's pending or applied changes
  keep the rows held from being exported, or are left out of every row read again.
- An SQL export that is refused now says so in the words of an export ("Not exported as
  INSERT: …", "… to export it") instead of a copy's, and no longer points to `:copy insert`.
- `~/` in the TLS file paths and in MySQL's server public key path is now the same home folder
  as everywhere else in datarig (`HOME`, else `USERPROFILE`), so on Windows with `HOME` set the
  file browser and the connection read the same file.
- Picking an SSH key file in the profile form no longer looks at the file on the interface
  thread: a key on a disk that does not answer (a network mount) can no longer freeze the app.
  What the form says about the key comes once the disk answers, or that it was not checked.
- The Monitor tab cancels a running statement on MariaDB with `performance_schema` off, as
  MariaDB ships: by the statement's query id (`KILL QUERY ID`), sent in one statement that first
  checks, on the server that runs it, that the session still runs the statement shown and that
  the monitor's connection is its own. Ending a session
  there stays refused, and the message says turning `performance_schema` on allows it.
- `y` in the Monitor tab no longer copies a statement only the start of which was read (the
  list's first characters, or a text the server cut): run alone, a cut statement could change
  more rows than the whole one. The status line says why; `o` still opens it in a console, not run.
- A read that follows a cancel or an end up and never gets an answer is given up on after 30
  seconds (the action list says so), so the later reads of that action still go.
- The MySQL and MariaDB monitor gives the statements the server does not stop at its statement
  limit (on MySQL the status counters and the replication status, `SHOW` statements; on MariaDB
  `SHOW ALL REPLICAS STATUS`) that same limit itself, instead of the whole read's limit and a few
  seconds more. Past it the read fails as unanswered and the monitor connection opens again.
- On MySQL and MariaDB the Monitor tab's details show a statement's whole text only when the
  statement event the list showed still runs after the text was read. Before, a later statement
  of the session that began alike and seemed to start at the same second (a session can move its
  start with `SET timestamp`) could have its text shown, and copied, as the listed one's. Without
  the performance schema's statement events, the details show the start and say what would show
  the rest.
- SQL Server: an Apply now reads the table's triggers again inside its transaction, once its
  locks keep them as they are, and is undone when a trigger was made after the table was read
  (one with `SET NOCOUNT ON`, an `INSTEAD OF` trigger, or one that is off). Nothing is written.
- A Parquet export of a SQL Server `datetime2`, `time` or `datetimeoffset` column of 7 digits of
  a second (the types' default) no longer fails: a `time` is written in nanoseconds and a
  timestamp as its text, every digit kept. A `datetimeoffset` of fewer digits, which failed
  before too, is now a timestamp converted to UTC.
- On MySQL and MariaDB, `K` beside a result the tab's session still holds (paged with
  `paging = "hold"`, or still being read) now reads the peek on a session of its own instead of
  refusing; its title says so. Inside a transaction, or when the time zone or character set
  could differ from the tab's session, it still refuses and says why.
- PostgreSQL: following a key (`g d`, `g r`) or peeking at its rows (`K`) where the rows would
  be filtered on a `name` column with another collation than `"C"` is now refused in words,
  instead of failing with the server's "could not determine which collation to use".
- On a read-only PostgreSQL profile the built-ins PostgreSQL 18 adds run without their schema
  (`uuidv7()`) when the tab's session reported PostgreSQL 18 or later and reaches the server
  directly. Behind a pooler, or on an older server, they still need `pg_catalog.`.
- `Ctrl+Q` while a question about an edited form is already open now says to answer it first,
  instead of doing nothing without a word.
- On a read-only profile a table's filter that calls a function the environment allows on
  read-only (`read_only_functions`, or a function of `read_only_extensions`) is asked about and
  runs, as on a read-write profile, instead of being refused.
- A commit after a `SAVEPOINT` or `RELEASE` run in a table tab that applied changes now marks
  the other tabs of the table as changed. Only `ROLLBACK TO` a savepoint still leaves them
  unmarked, since it may have undone the changes.
- An export of the selection is no longer refused while the result has pending changes that
  are not in the selection; it is still refused when a selected cell is changed or a selected
  row is marked to be deleted.
- A search in the result grid says that new rows (pending inserts) are not searched.
- The profile form's session view (`Ctrl+E`) now says it shows the form's unsaved values when
  the driver was changed between MySQL and MariaDB.
- `:set ui.tips=true` (or `false`) and `:set history.filters=true` (or `false`) are taken, as
  the config file takes `true` and `false` for them.
- Startup SQL of a MySQL or MariaDB profile that calls a function only one engine has (such as
  MySQL's `BIN_TO_UUID` or `ANY_VALUE`) is no longer refused before the profile connects: each
  statement is checked again on the rules of the engine the server says it is, before it is
  sent, and refused only there.
- On MySQL behind a proxy that greets as a version older than 8.0.16 (the server's own version
  not known), the explorer's Check Constraints and Columns groups now say what may be missing
  instead of showing the structure as complete.

## 0.54.0 (2026-12-18)

The Explorer exports several tables at once, each to a file of its own; a table opens in a second tab, and a tab can be duplicated, each tab with its own filter, sort and hidden columns; and the editor opens the Relations view for the table under its cursor. Thanks to @fsmw for showing the right engine in the profile form's session view in #965.

### Added

- The editor opens the Relations tab of the table under its cursor: `Space e r`, the editor
  menu's `Relations of <table>` entry, or `:relations` without a name. A table name, its alias
  or a column written with either counts; elsewhere the entry is greyed with the reason. `q`
  goes back to the editor.
- The explorer exports tables: on a table, a view, the Tables or Views group or a schema,
  `Export tables…` (or `Space r e`, `:export`) opens the export dialog with the tables
  preselected and a checklist to change them. Each table goes to a file of its own in a new
  folder, read one after another on a session of the export's own, by key in short chunks
  where it has one. A table that fails is skipped, the progress can be hidden while the status
  bar counts on, and a summary lists every table's rows or why it failed.
- A table opens in a second tab: `T` in the explorer (or "Open in new tab" in its menu, or a
  middle click on the row) opens a new tab reading every row, and `Space t d` (or "Duplicate tab"
  in the tab menu, or `:tabduplicate`) copies a table tab with its filter, order and limit.
- The later tabs of one table are titled `orders (2)`, `orders (3)`, and `Enter` on a table in
  the explorer goes to the tab of it used most recently.
- After changes applied in one table tab are committed, the other open tabs of that table say
  "changed in tab 2 · Ctrl+E reads again" in their query bar until they are run again.

### Changed

- Hidden columns and the choice of reading a table's invisible columns (`Space r u`) belong to
  the table tab: a change in one tab of a table no longer changes its other open tabs, and the
  filter dialog's undo only takes back that tab's own change. A new tab of the table starts from
  the last choice made in any tab of it, and a duplicated tab from the tab it copies.
- `workspace.toml` gains two keys in a table tab's entry, `hidden` and `invisible`, so that each
  tab comes back after a restart with its own hidden columns and choice. The file's version does
  not change, and older versions keep the two keys as they are.

### Fixed

- The profile form's session view (`Ctrl+E`) now names the engine the profile's session found, MariaDB or MySQL, as `:session` does.
- Two tabs of the same table, or of same-named tables in two databases, no longer swap what
  the workspace keeps for them: a filter, order or row cap that could not be read back, and
  settings written by a newer version, now stay with their own tab when the workspace is
  saved.

## 0.53.1 (2026-12-17)

On MySQL and MariaDB the check before a run follows more of a session's settings; the results grid underlines only keys, `:session` names MariaDB, and `g r` on PostgreSQL handles keys across deterministic collations. Thanks to @fsmw for following keys across deterministic collations on PostgreSQL in #921, the MariaDB name in `:session` in #959 and a steadier SQLite test in #960.

### Fixed

- On MySQL and MariaDB, the check before a run follows more of the session's settings: when a
  session's settings keep datarig from reading statements reliably, every statement asks for a
  confirmation, the text runs as one statement, and datarig sends no text it cannot send
  reliably for that session. A run stops right after a statement that changes those settings
  so; run the rest on its own.
- On PostgreSQL, `g r` can now show the rows that reference a key when its columns use different deterministic collations.
- `:session` now names MariaDB on a MariaDB profile or session instead of showing MySQL.
- The results grid underlines the cursor's value only where it is a key `K` peeks through: a foreign key's value, or a column of the key other rows reference. A plain value of a row other rows reference (a timestamp, a name) is no longer underlined as a link; `K` still peeks from it and the hint line still offers it.

## 0.53.0 (2026-12-13)

The Explorer lists procedures and functions and opens their definitions; the peek below a row is easier to find (right-click menu, bottom line, `Ctrl`+click) and reacts like the grid; on MySQL and MariaDB a tab's first run waits for its own session when the answer depends on it.

### Added

- The explorer lists the procedures and functions of a database on MySQL and MariaDB too.
- The explorer lists the procedures and functions of a schema on PostgreSQL too. Overloads show
  their argument types, and each opens its own definition; those of extensions are in a closed
  group of their own, and counted as such where a schema has no other.
- The explorer lists the procedures and functions of a schema on SQL Server, in groups of their
  own with a count. `Enter` on one shows its definition; nothing there runs it.
- The peek below a row is easier to find: on a foreign key value (or a row others reference) the
  hint line starts with `K` and names the table it shows, the grid's menu starts with it, and
  Ctrl+click on the cell opens it, in the terminals that pass Ctrl+click on.

### Changed

- On MySQL and MariaDB, a tab's first run that its session may read differently from the profile's
  other session now waits for the tab's session to connect and is checked for that one. You no
  longer have to run it a second time. The status line says it waits, and `Ctrl+C` cancels it.

### Fixed

- On a MySQL or MariaDB connection whose sessions reach different servers, each tab now asks for
  plans and writes edits as the server of its own session takes them. It used to follow
  whichever session of the connection had opened last, so a tab could be refused a plan or an
  edit that its own server takes.
- MariaDB: a routine whose definition the account may not see names the privileges that show it
  there. It named one that only MySQL has.
- The peek below a row (`K`) reacts like the grid: what `y` or `Y` copies flashes, and the cell
  under the mouse is lit, together with its entry in the inspector.
- SQL Server: the definition of a numbered procedure (`p;1`, `p;2`) shows every number. It showed
  the first one alone, as if it were the whole.

## 0.52.1 (2026-12-13)

A patch release: on MySQL and MariaDB, the first statement of a tab is checked for the tab's own session.

### Fixed

- On MySQL and MariaDB, a tab's first run is checked again when its session reads SQL differently
  from the profile's other session; if the answer differs, nothing is sent and you are asked to
  run it again.

## 0.52.0 (2026-12-12)

The Explorer keeps the connection, database and schema in sight while you scroll; the Relations view lights the borders of related cards and has a theme colour of its own (`relations`); following a key no longer shows wrong rows when the two columns are of different types. Thanks to @fsmw for the file picker fix in #906 and to @Isaac-Atkinson for the clearer Test connection password prompt in #907.

### Added

- While you scroll a long list in the explorer, the connection, database, schema and group it
  belongs to stay at the top, so you always see where the tables are. A click on one of them goes
  to it. In a terminal of fewer than 29 lines they share one line (`local-pg › appdb › public`).
- Theme files can give what the Relations view lights a colour of its own, `relations`: the lines,
  counts, column rows and card borders, and the light that moves over them. A theme file without it
  keeps the colour it has now, its `accent_warm`.

### Changed

- `gg` in the explorer also scrolls the list to its top. It used to select the first row and leave
  the list where it was.
- In the Relations view, every card related to the focused one has a lit border too. While the
  pointer previews another card, that card takes the heavy border, the cards related to it a thin
  lit one, and the focused card goes back to a plain border unless it is one of them. The pointer
  over a line lights the borders of the two cards it joins.

### Fixed

- Clicking a selected file in the SSH key, SQLite, TLS, or SQL file picker now picks that file even when a different path is typed in the filter. Enter still accepts the typed path.
- Following a key between columns of different types (`g d`, `g r` and the peek, `K`) no longer shows the
  wrong rows, or none: where the two types may compare differently, such as `char` and `text` on
  PostgreSQL or two `ENUM`s with their values in another order on MySQL and MariaDB, it is refused and the
  status line says why. The Relations view shows the count of such a key as a grey `N`.
- When Test connection cannot read the password from the keychain, the prompt now says the password is used for that test only, not that it is kept for this session.

## 0.51.0 (2026-12-11)

Relations view: hover over cards and lines, a light sweeping across related names and a soft wave along lit lines; SQL Server lock stops without a wait are no longer said to have waited too long.

### Added

- Relations view: the pointer over a card lights that card's relations without moving the
  focus, and over a line (or a count beside a card) lights that relation and spells it out at
  the bottom of the tab. A stretch several lines share lights each of them and lists them. Any
  key or a turn of the wheel brings the focused card's relations back.
- Relations view: with `[ui] animations` on, a band of light sweeps across the names of the lit
  cards and rows every few seconds, and on a terminal of 24-bit colours a soft wave of light
  flows along the lit lines in place of the dash (256 colours and the terminal's own colours
  keep the dash). Everything moves only while you use the view and stops a minute after your
  last key or mouse event.

### Fixed

- SQL Server: a statement a lock stopped without any wait (`SET LOCK_TIMEOUT 0`, a `NOWAIT`
  hint) now shows the server's own error instead of saying it waited too long. An Apply that
  finds a row another session holds now says the row is locked, as on the other engines.

## 0.50.0 (2026-12-10)

A peek at the rows a foreign key links with `K` in the result grid, read-only and right below the row; a relations view that shares its width between lanes and keeps long names apart; and lit relation lines with a moving dash (`[ui] animations` turns it off).

### Added

- `K` on a cell peeks at the rows a foreign key links, right below the row, without opening a
  tab: the row the cell's key references, or the rows that reference the cursor's row. The peek
  reads at most 100 rows on the tab's own session, has its own cursor, views and copies its cells,
  reads again with `r`, opens its rows in a tab with `g d` or `g r`, and closes with `Esc`.
- A foreign key column's values are drawn in a new theme colour, `link`, set in every built-in
  theme and overridable in a theme file; where `K` acts on the cursor's cell its value is
  underlined and the hint line offers it.
- Relations view: a dash runs along the lit lines the way the keys point, from the referencing
  table to the referenced one. It stops a minute after the last key or mouse event. The new
  `[ui] animations` setting (`:set ui.animations`) turns it on or off; `"auto"`, the default,
  keeps it off in a remote session.

### Fixed

- Relations view: when the cards do not fit, the lanes now share the width before the view
  pans, so one lane of wide cards no longer pushes another off the panel. Table and column
  names are cut in the middle, so tables that share a long start can still be told apart, and
  a neighbour card shortens its `→ table` note to `→` before its names give way.

## 0.49.1 (2026-12-10)

A patch release: a write in the SQLite console no longer fails with "database is locked" because of datarig's own metadata reads.

### Fixed

- SQLite: a write right after connecting (or while the explorer reads the file) no longer fails
  with "database is locked" because of datarig's own reads of the file. Without a lock wait
  limit, a statement now waits up to 250 ms for a lock; a limit you set still decides.
- SQLite: a connection whose explorer finds the file locked while it opens says it did not wait
  for the lock, instead of saying it waited too long.

## 0.49.0 (2026-12-10)

A relations view on all five engines: `E` opens a table's Relations tab, with the tables it references and those that reference it drawn as cards and lines, Mermaid and D2 export, a Referenced By group in the explorer, and `g d` and `g r` to follow foreign keys from a result cell. Tab titles also stay apart when the tab bar is full, and on SQL Server the explorer keeps working beside another session's uncommitted schema change.

### Added

- A table's structure in the explorer has a Referenced By group after its Foreign Keys: every
  table that references it, with the referencing columns and the constraint's name, read from
  the keys datarig already reads when it connects. `Enter` on one goes to that table, and `E`
  opens the Relations tab from it. Until the keys are read, or where the server shows only the
  tables you can see, the group says what is not known.
- `g d` on a cell of a foreign key column opens the row it references in a new table tab, and
  `g r` opens the rows that reference the cursor's row, each filtered to the key's columns and
  the row's values (a list asks which key when several qualify). It works on table tabs and on
  query results whose columns come from a table; when it cannot (a NULL key, a column missing
  from the result, a change not saved, a table you cannot see, or for `g r` a key whose columns
  compare otherwise than the columns they reference), the status line says why.
- `e` in a Relations tab exports the links as Mermaid (`.mmd`), Markdown with Mermaid (`.md`)
  or D2 (`.d2`), to a new file or the clipboard: the focused table and its neighbours, its
  schema or every schema, with every column, the keys only or the table names. The dialog
  counts the tables and links, and warns before an export Mermaid's default limits (500 links,
  50,000 characters) refuse. Nothing is sent to the server.
- A Relations tab draws a table and the tables one link away as cards joined by lines: the
  tables it references on the left, the tables that reference it on the right, "1", "0..1" and
  "N" at the ends of each line, read from the keys datarig already reads when it connects
  (nothing more is sent to the server). Open it with `E` on a table or schema in the explorer
  or in a table tab, or with `:relations [schema.table]` (`:erd`). `j` `k` `h` `l` walk the
  cards and light the focused card's lines and key columns; `Enter` (or a double click) starts
  again from the focused table, `Backspace` and `[` `]` walk back and forward; `c` shows every
  column, the keys only or the table names; `t` and `D` open the table's rows and DDL; `y`
  copies a line's join condition and `i` shows it in full; `/` searches tables and columns;
  `<` `>` and the wheel move the view; `r` reads the relations again.

### Fixed

- A query stopped by a cancel you did not ask for (another session's `pg_cancel_backend`, or
  the server's own timeout) now says so, instead of "Query cancelled" as if you had cancelled
  it.
- `:monitor` with a connection that does not exist, or with none to watch, and `:e!` on a tab
  without a file now say why on the command line, which stays open. They closed it first, so
  the message had nowhere to show and the command seemed to do nothing.
- The Explorer's hint line and a row's menu offer Enter only where it does something: no longer
  on an empty section, an error or loading line, a column, a profile while it connects, a preset
  without profiles, or a row the filter shows open.
- Key columns that could not be read because another session held a lock are read again by
  themselves (after 2, 10 and 30 seconds), and a copy as SQL or an export that needs them reads
  them again at once and says to copy again in a moment. Before, every such copy and export was
  refused until the explorer was refreshed (`r`).
- MySQL and MariaDB: when you change one or all of several rows that look the same, the check
  of the table's columns before the change now sees `INVISIBLE` columns. A temporary table of
  the same name with an extra invisible column, on the session that applies the change, let
  "all" change rows that differ in that column; the change is now refused, as for any other
  column the rows were not compared on.
- PostgreSQL: a ROLLBACK or COMMIT of your transaction that a cancel stopped (a second signal of
  one asked earlier) now says so, that the transaction is still open and aborted, and which key
  rolls it back again; before, the server's `canceling statement` error was all it said. An
  Apply whose own COMMIT a cancel stopped is rolled back and said to be cancelled, where it left
  an aborted transaction that refused every statement after it.
- SQLite: a column that declares its collation twice (`COLLATE NOCASE COLLATE BINARY`) is read
  by the last one, as SQLite compares it. The first was used, so a table view without a primary
  key could take a unique key that compares otherwise than the column as its rows' order.
- SQL Server: a table's structure and its DDL read while another session has a
  schema change of another table not committed yet; they said "locked" before. The table being
  changed itself still says it is locked until the change is committed or rolled back. Beside a
  table made or dropped, or a column or an index added, the table's estimates of rows and size
  are those of the schema's list.
- SQL Server: the explorer lists a schema's tables and views while another session holds a
  schema change not committed yet, instead of saying it is locked. The objects being made,
  renamed or altered are counted on a dim "⟳ N changing" line, never by name; a table being
  dropped stays hidden until the drop ends.
- Tab titles stay apart when the tab bar is full: instead of cutting every title at its end
  (`relat…`, `shop.…`), the bar first leaves out the schema (unless two open tabs have the same
  name), then writes the kind short (`rel orders`, `mon local-pg`, `con 2`), then cuts the
  names in their middle (`orde…ems`), and only then scrolls. The active tab always shows its
  whole title, and the names take the room there is.
- With icons off, a filtered table tab is marked `=` instead of `*`, which marks text that is
  not saved.

## 0.48.1 (2026-12-07)

A patch release: a long session no longer runs datarig out of thread keys, and foreign keys are shown as the server keeps them on PostgreSQL, SQL Server and SQLite.

### Fixed

- Reading statements no longer uses up the process's thread keys. Each PostgreSQL statement
  read to judge its risk took a key for good, so after a few hundred statements in one session
  a long-running datarig could fail in a system library on macOS (some crash) and leaked memory
  on every later reading. Statements are now read on a few threads that are kept and reused.
- PostgreSQL: a foreign key that references a partitioned table is listed once in a table's
  Foreign Keys group. It was also listed once per partition of the referenced table, under
  names the server gives its parts (`orders_customer_fkey1`, ...).
- The update notice recognises a build from the source in a target folder of any name
  (`CARGO_TARGET_DIR` or `build.target-dir`), a `--target` build and a profile of your own,
  and gives the commands for a source build there too. It gave the download link instead.
- SQLite: a read of a table's keys that fails (a file another connection locks between two
  reads) is shown as an error, instead of the table having no keys. A key written as
  `REFERENCES t` whose table `t` cannot be read is an error too, instead of a key to no
  columns. A table of a virtual-table module that is not compiled in is still left out, as
  before.
- SQLite: a foreign key whose target is written in another case than the table's name
  (`REFERENCES Users (ID)` for table `users`) names the table and its columns as the file keeps
  them, so opening the key in the explorer finds the table instead of saying it is missing.
- SQL Server: a foreign key to a table the user cannot see is no longer dropped silently. The
  Foreign Keys group of the structure says it is not known whole, the key still marks its
  columns, and the table's DDL, which would be written without the key, is refused with the
  reason.

## 0.48.0 (2026-12-06)

Consoles without a connection and `.sql` files from anywhere on disk in tabs of their own, a file browser for the SQLite database file, and SQL Server text in the Chinese and DOS code pages read and edited as the server holds it. Thanks to @rayhanul-islam-git for the clearer Test connection password prompt in #818.

### Added

- Write SQL before you pick a connection: `Ctrl+T`, `Space t n`, `:tabnew` and the new `:new`
  open a console without a connection where neither the explorer's selected row nor the active
  tab has one, and on the welcome panel before any connection profile exists. A run there asks
  for a connection first, as the hint line says; with no profile yet, a run, `Ctrl+O` and
  `Space c s` say which key adds one.
- A `+` right after the last tab opens a new console, as `Ctrl+T` does. When the tabs do not
  fit, it stays at the right end of the tab bar, and once the names are as short as they get, a
  tab's "no connection" gets shorter too ("no conn", then "○").
- `.sql` files from anywhere on disk open in tabs of their own: `:e <path>` (the `:` line
  completes the path) and `Space f o` open one, `Ctrl+S` and `:w` save it only when asked,
  `:w <path>` and `Space f a` save a tab as a file, and `:e!` reloads it. `*` and the status line
  show text that is not in the file yet; that text is kept, so quitting asks nothing and the next
  start brings it back, and closing the tab asks. Files changed on disk are reloaded or asked
  about, read-only files open and refuse saves with a hint, and UTF-8 and UTF-16 files keep their
  encoding and line endings. See the new Files guide.
- The profile form browses for the SQLite database file: `Ctrl+O` on the File field, or a click
  on its `[…]`, opens a tree of the file system that starts at the field's folder, else the
  folder datarig was started from, else your home folder. Names that look like SQLite databases
  stand out, `.` in the tree shows hidden names, and the file you pick goes into the field as its
  absolute path.
- The TLS CA file, client certificate and client key fields browse for their file the same way.
- The action `form.pick_key_file` is now called "Browse for a file"; its id and its key are
  unchanged.
- The SQLite database file's browser makes a new, empty database file: `n` in its tree asks for
  a name, makes the file in the folder shown (never replacing a file or folder that exists) and
  picks it, so the field gets its absolute path. Connecting still never makes a file.
- SQL Server: edits of `char`, `varchar` and `text` columns in code pages 936 and 950 (Chinese)
  and 437 and 850 (DOS) take every character the server keeps there, checked against tables
  read from SQL Server itself, where they took ASCII alone. A character the server would store
  as `?` or as another one is still refused, naming it.

### Changed

- `Ctrl+T` (also `Space t n` and `:tabnew`) where neither the explorer's selected row nor the
  active tab has a connection now opens a console without one, instead of the quick connect
  list. `Ctrl+O` still opens quick connect, and a run in such a console asks for a connection
  first.
- A long path in a question (closing or replacing a file from disk, an export) wraps at a folder
  separator, so a folder's or the file's name is not cut in two where it fits on a line.
- SQLite: blobs copy and export as SQL again. SQLite now says what each value is as it is read,
  and Copy as SQL and the SQL export write it as that, whatever its column's type: a blob as
  `X'…'`, a float's infinity as `9e999`, a number bare and text as text, also where text spells a
  blob, a number or `Inf`. Since 0.47.3 such values were refused. A filter by a value, a cloned
  row and a row pasted from the grid's copy take them too, where the column stores the value as
  it is. Text that is not UTF-8 is still refused.

### Fixed

- SQL Server: an edit now finds its row by the text of a `char` or `varchar` column in any code
  page. Text with characters outside code page 1252 (a `_UTF8`, Korean or Cyrillic collation,
  for example) found no row, so updating such a cell or deleting such a row was refused.
- A saved query whose file was made read-only outside datarig is no longer saved over by
  autosave. The tab shows that the text is not saved and why, `Space s a` saves it as another
  query, and the file's permissions are never changed.
- A saved query written by another editor with a byte order mark no longer sends the mark to
  the server, where PostgreSQL and MySQL took it as part of the first statement; the mark stays
  in the file. A saved query with CRLF line breaks is edited as lines and written back with
  CRLF, and one in UTF-16 with a byte order mark opens instead of being refused. Each is saved
  in the form it was read in.
- SQL Server: text of `char`, `varchar` and `text` columns in code pages 936 and 950 (Chinese)
  and 437 and 850 (DOS) reads as the server holds it, decoded with tables read from SQL Server
  itself. Under 936 and 950 some characters read as others (`0xA2E3` showed `€`, where the
  server holds a private-use character) and every value outside ASCII was refused by copies,
  exports, filters and edits; under 437 and 850 every value outside ASCII was not decoded at
  all. Copy, export, filter by value and edit now work for these values.
- SQL Server: text held in a `sql_variant` reads per value with the value's own code page, as
  `char` and `varchar` columns do: 936 and 950 (Chinese) as the server holds them, 437 and 850
  (DOS) too. Such a value outside ASCII of 936 or 950 failed the whole result, and so did 437
  and 850 text and bytes a code page does not define. A value its code page does not decode is
  now shown as its bytes and marked not decoded, the copies and exports refuse it, and the rest
  of the result reads.
- The Test connection password prompt for profiles backed by the OS keychain or secrets file now
  says the password is used for this test only and not saved, instead of "Asked on every connect,
  never saved".

## 0.47.3 (2026-12-04)

A quality patch: SQL Server length checks and values a session's TEXTSIZE may cut, one-or-all edits checked on the session that applies them, and copies that restore exactly what they read.

### Fixed

- Following an Apply refusal's advice no longer drops the pending changes: running
  `SET ANSI_WARNINGS ON` (SQL Server) or `SET SESSION sql_notes = 1` (MySQL, MariaDB) in the
  tab asked to drop them first, so the changes the Apply was for were lost. Exactly those
  settings now run without the question and the changes stay; any other statement still asks.
- `Ctrl+W` typed in the explorer's `/` filter, the `LIMIT` field of a table tab, the Monitor
  tab's `/` filter or the cell editor closed the tab instead of editing the field, and what was
  typed was lost (with no pending changes, the tab closed without a question). In every field of
  one line, dialogs included, `Ctrl+W` now deletes the word before the cursor, as it does in the
  editor's Insert mode; in a masked field, such as a password, it deletes everything before the
  cursor. Outside text input it still closes the tab.
- One or all of several identical rows (in a table without a key) is applied only where the table
  the tab's session changes has exactly the columns the rows were found the same in. A temporary
  table of the same name with one more column (MySQL and MariaDB), or another server behind a
  proxy, could make rows that look the same differ there, and the Apply changed them anyway. The
  Apply now reads the table's columns on that session after its row checks and, when they
  differ, applies nothing and names the difference.
- SQL Server: Copy as SQL and the SQL export wrote a `date` as `N'2026-01-02'`, which a
  `datetime` or `smalldatetime` column reads by the session's date format: run into such a column
  of another table under `SET LANGUAGE British` it stored 1 February, and failed for a day after
  the 12th. A date is now written as `CAST(N'2026-01-02' AS date)`, the same day under every
  language and date format, and the same text in a text column; edits write it so too.
- SQL Server: Copy as SQL and the SQL export wrote a `datetime` or `smalldatetime` as
  `N'2026-01-02 10:00:00.000'`, which the server reads by the session's language: run back under
  `SET LANGUAGE British` it stored 1 February, and failed for a day after the 12th. Every date and
  time is now written with a `T` (`N'2026-01-02T10:00:00.000'`), which every language reads the
  same, as edits already wrote it. A `sql_variant` value was written as text (`N'5'` of an `int`
  5), so running the copy back stored `nvarchar` values; such a value is now refused and its
  column named, and the SQL export keeps the rows before it. The CSV and JSON exports still write
  it as shown.
- SQL Server: an edit of an `nchar(n)`, `nvarchar(n)`, `binary(n)` or `varbinary(n)` column, or
  of a type of your own over one of these or over `char(n)` or `varchar(n)`, had no length
  check, so the server refused a value too long only when it was applied. Such a value is now
  refused at the cell, as for `char` and `varchar`; `nchar` and `nvarchar` count UTF-16 code
  units, so an emoji takes two.
- SQL Server: with `SET ANSI_WARNINGS OFF` run in the tab, an Apply of a value too long for its
  column reported success while the server stored it cut. An Apply under that setting now sends
  nothing and says how to turn the setting back on.
- SQL Server: after `SET TEXTSIZE n` in a tab, `varchar(max)`, `nvarchar(max)`,
  `varbinary(max)`, `text`, `ntext` and `image` values came cut at `n` bytes and were copied,
  exported and used to find a row as if whole: deleting or updating a row of a table without a
  key (found by its values) could delete or change a different row. Such a column is now marked:
  still shown, but every copy, export, filter by value and edit that must find its row refuses
  it and says why.
- SQL Server: a `sql_variant` holding `char` or `varchar` text of code page 936 or 950 was decoded
  with tables that give other characters than the server's for some bytes (936's `0xA2E3`
  showed as `€`), with no mark. A result holding such text outside ASCII now fails, as one
  holding text of code page 437 or 850 already did.
- SQL Server: a result that fails because a `sql_variant` holds text that can't be read exactly
  now says so and names the code page, where it said the server could not be reached. ASCII
  text in a `sql_variant` reads under every code page, 437 and 850 included.
- MySQL and MariaDB: in a session whose results are binary (`SET NAMES binary`), the server
  sends every text, and MariaDB's `INET6`, `UUID` and `INET4`, as the bytes of their text, and
  Copy as SQL, the SQL export, `y` for `g p` and a filter by value wrote them as `X'…'`: an
  `INET6` value of 16 characters restored as another address, and other such values failed. A
  value of a string type read with binary results, or while the session's values were not known,
  is now refused and its column named. Results read with the session's usual `utf8mb4` copy as
  before.
- MySQL and MariaDB: `# count exactly` in the filter dialog no longer crashes the app, or takes
  all its memory, when the answer states a length over 4 KiB beside a number it sent, as a proxy
  or an odd server may. The number was padded with zeros to that length; it is now listed as
  `value not shown` and cannot be ticked.
- SQLite: Copy as SQL and the SQL export no longer write a value as another kind of value. In a
  table that is not `STRICT`, the text `'0xABCD'` of a `BLOB` column was written as the blob
  `X'ABCD'`, the integer `1` of a column without a type (or of `BLOB` or `ANY`, or of an
  expression) as the text `'1'`, and the text `'true'` of a `boolean` column as `true` (the
  integer 1), so running the copy back changed the data. A value SQLite shows the same as a value
  of another kind is now refused and its column named, as a float's infinity already was; for
  now this refuses every blob too, which the CSV and JSON exports still write as shown. Text no
  other kind is shown as is written as text, in a `BLOB` column too, where it was refused. A
  filter by a `0x…` value of a `BLOB` column, which matched the blob only, is refused as well.

## 0.47.2 (2026-12-03)

A quality patch: SQL Server results that hold a value its code page cannot decode, MySQL and MariaDB behind a proxy that greets as the other engine, and clearer PostgreSQL messages for a missing password and pooler settings.

### Fixed

- SQL Server: a `char`, `varchar` or `text` value whose bytes the app's table for its code page
  does not decode (949's and 950's user-defined areas, a few bytes of 932 and 936) failed the
  whole result, and a column under code page 437 or 850 could not be read at all. Such a value
  is now shown as its bytes marked not decoded, the rest of the result reads as usual, and Copy
  as SQL, the text copies, every export, a filter by its value and an edit that must find its
  row refuse it. Values all in ASCII under 437 and 850 read as anywhere else.
- MySQL and MariaDB behind a proxy that greets as the other engine: each chunk of a table's
  export now carries its lock wait in the server's own form, as a count does. On MariaDB behind
  a MySQL greeting a chunk could wait for another session's lock as long as the session's own
  lock wait (MariaDB read the bound as a comment); on MySQL behind a MariaDB greeting the export
  failed with a syntax error.
- MySQL and MariaDB behind a proxy that greets as the other engine: a table's structure, the
  keys of the tables and the check before a result is run again or counted now follow the
  server's own version answer, as the session's settings already did. They failed with the
  server's error before (an unknown `partial_revokes` on MariaDB, MariaDB's form of the checks'
  catalogue on MySQL). A count there carries its time limit and lock wait in the server's own
  form, so the server applies them.
- PostgreSQL: connecting to a profile with no saved password said "could not talk to the
  server" in the status bar while the password prompt opened. It now says a password is needed.
  Test connection says the same and opens the password prompt to test with what you type.
- PostgreSQL behind a connection pooler: the notes about a setting made in each transaction
  instead (a read-only profile's default, a schema tab's search path, a statement that cannot
  run in a transaction, a session-level `SET search_path`) say that the setting was not applied
  at connect, rather than that the server ignored it, which was wrong when the pooler refused
  the startup options.

## 0.47.1 (2026-12-03)

A quality patch: PostgreSQL through poolers that refuse startup options, filter refusals with their place, MariaDB behind a proxy that greets as MySQL, and SQL Server text that is copied only when it was read exactly.

### Changed

- On Windows, PostgreSQL `timestamptz` values from before 1900 or in a past period of daylight
  saving show the offsets PostgreSQL itself uses for them (the time zone database), not the ones
  Windows gives. Values of today show as before, and nothing changes on macOS and Linux.

### Fixed

- A table filter with a token the server cannot read (a backslash outside a string on
  PostgreSQL, SQLite and SQL Server, among others) is refused with that reason and the token
  marked, as MySQL and MariaDB already did for a trailing backslash.
- A table filter holding a parameter (PostgreSQL's `$1`; SQLite's `?`, `$a`, `@a` and the like,
  also one left open such as `$a(`) is refused at the parameter before anything is sent, instead
  of failing on the server or taking the parenthesis the app writes after the filter.
- SQL Server: text read from a `char`, `varchar` or `text` column under code page 936 or 950
  (Chinese collations) could show, copy and export other characters than the server holds
  (936's `0xA2E3`, a private-use character on the server, came out as `€`). Such a value with any
  character outside ASCII now counts as not shown whole: the grid still shows it, and Copy as
  SQL, the TSV, CSV and JSON copies, the SQL, CSV and JSON exports (and the other formats), a
  filter by its value and an edit that must find its row refuse it with that reason. ASCII
  values, the other code pages and Unicode columns are not affected.
- MySQL and MariaDB behind a proxy that greets as the other engine: every session now names its
  settings as the server's own version answer says, not as the greeting does. A MariaDB server
  behind a proxy that greets as MySQL connects (before 11.1 it could not connect at all), and its
  tree and Monitor tab load (on every version they failed on an unknown `max_execution_time`);
  a MySQL server behind a proxy that greets as MariaDB connects the same way.
- PostgreSQL behind a connection pooler that refuses startup options (PgBouncer without
  `options` in `ignore_startup_parameters`): the Monitor tab, a read-only profile and a tab in
  a schema of its own now connect. The Monitor tab sends no startup options at all; the other
  sessions connect once more without them, say so once, and are read-only and in their schema
  in each transaction instead, as behind a pooler that ignores the options.

## 0.47.0 (2026-12-03)

A quality release: read-only MySQL and MariaDB profiles run the functions you list, SQL Server takes the text its columns can hold, and confirmations show the whole statement.

### Added

- A read-only MySQL or MariaDB environment can allow functions that are not built-ins with
  `read_only_functions`, as PostgreSQL environments already could: a bare name allows that
  function unqualified and in any database, a name with its database only calls written with
  that database, the function's name in any case, and names may be quoted with backticks as
  MySQL writes them. The server still refuses their writes, and a function that turns the
  session's read-only off ends the session. A refused call names `read_only_functions`, and
  `:session` lists what is allowed. `CALL` and `EXPLAIN ANALYZE` of such a function stay
  refused.

### Fixed

- A `y` pressed just as the Apply dialog closes by itself (its Apply done, or its result or
  connection changed) or as an export's question closes (its result or session went) no longer
  copies a cell over the clipboard: for about a second the answer keys do nothing in the results
  and say so, as after a question on the status line. When `y` in the Apply dialog finds that it
  no longer stands for what would be applied, the dialog says why it closed.
- The confirmation before a run that may do harm, and the questions before viewing a plan as a
  plan or exporting with a statement that runs again, show each statement whole, as it is sent:
  every line of it, a long line wrapped. They showed only its first line, cut to the dialog's
  width. A list that does not fit says how many lines are above and below it and scrolls with
  `j`/`k`, `PgUp`/`PgDn` and `Home`/`End`.
- MySQL and MariaDB: exporting every row of a table tab whose table has an `INVISIBLE` column
  reads the table in chunks by its key, as for any other table, instead of running its whole
  statement once.
- A plan asked on a `mariadb` profile before its server has answered (never connected yet, or
  right after a reconnect) is asked as MariaDB's `EXPLAIN FORMAT=JSON`, so it comes back as a
  plan. It was asked as MySQL's `EXPLAIN FORMAT=TREE`, which MariaDB refuses with a syntax error.
  After a reconnect a `mysql` profile whose server was found to be MariaDB does the same, until
  the server answers again.
- SQL Server: the explorer no longer says the tree, a table's structure or the keys are locked
  when the server held a lock only for a moment, as it does while it updates the statistics of
  its own catalogue after tables were created or dropped. A lookup asks again a few times
  within about 0.6 s; a schema change another session has not committed still shows as locked.
- SQL Server: a value with characters outside ASCII is taken for a `char`, `varchar` or `text`
  column when the column's code page holds them (any character under a `_UTF8` collation, `é`
  under Latin1, Hangul under a Korean collation), and refused, naming the character, only when
  it doesn't. A type of your own over `varchar` is checked the same way, and `varchar(n)` is
  checked in bytes of its code page.
- Read-only MySQL and MariaDB sessions confirm their read-only mode after every statement, with a
  short request of their own, so it holds for every statement as the profile says; a session
  that has lost it is closed.
- A question or dialog that opens on its own (a connection's question or prompt, a run
  confirmation once the connection opened, What's new and the update notice at launch, and the
  like) now waits a moment before it takes a key, as a click already did: a key typed or held as
  it came up does nothing but say so. It no longer takes the place of, or opens over, a dialog or
  a status bar question that is open: it waits behind it and opens once that one is answered.
- A `y` pressed just as the SSH host key question or the tunnel's password prompt closes by
  itself (its connection attempt ended) no longer copies a cell over the clipboard, and a `c`
  pressed just as the transaction summary closes by itself (its transaction ended) no longer
  opens the chart: for about a second the answer keys do nothing in the results and say so, as
  after the Apply dialog.

## 0.46.0 (2026-12-02)

SQL Server is now an engine of its own: sign in with a SQL login, run T-SQL one GO batch at a time, browse the schema and DDL, filter, count and export tables, see and measure query plans, and edit rows. Not in this release yet: read-only SQL Server profiles, Windows or Entra ID sign-in, switching databases, manual commit, the server monitor, and more than one result set per batch.

### Added

- SQL Server 2017 and newer runs statements: a profile with `driver = "sqlserver"` (or an
  `mssql://` URL) logs in with a SQL login and runs the editor's text one `GO` batch at a time,
  so a `DECLARE`d variable reaches the statements after it in its batch; each statement in a
  batch is still checked before the batch runs, and a `GO` line with a count (`GO 2`) is refused
  with the reason instead of running its batch once.
  Results come page by page, a running statement can be cancelled, and the transaction the
  server reports, nested or rolled back by a failure, shows as open or closed. Azure SQL
  Database and Managed Instance connect too but are not tested yet.
- The profile form has a SQL Server row with its own icon: a pasted `sqlserver://` or `mssql://`
  URL fills the fields, and the TLS mode list says what each mode is in SQL Server's own words
  (`Encrypt`, `TrustServerCertificate`).
- SQL Server schema tree: the explorer shows the profile's database with its schemas (the
  server's own left out), their tables and views with the server's estimates of rows and size,
  each table's columns (identity, computed, sparse and hidden period columns), primary and
  foreign keys, indexes (columnstore too), unique and check constraints and triggers, key marks
  on columns, and completion of its names.
- SQL Server DDL: the DDL view shows a view's, a procedure's, a function's and a trigger's text
  as the server keeps it, and a table's statements written from the catalogue (columns with
  identity, computed, sparse and period columns, keys, checks, foreign keys, indexes, a temporal
  table's history table, triggers), each followed by `GO`. A module made `WITH ENCRYPTION` says
  that the server gives no text for it.
- SQL Server DDL: `:ddl` with a text that is not a name says how SQL Server writes one: `name`,
  `schema.name` or `database.schema.name`, each part bare, in brackets or in double quotes.
- SQL Server tables can be filtered, sorted, counted and exported. The filter bar, the filter
  dialog and filter by value write T-SQL (`N'…'` text, `0x…` bytes, a pattern's `[`, `%` and `_`
  matched as typed; "contains" ignores case, "starts with" follows the column's collation), a
  limit is `OFFSET … ROWS FETCH NEXT … ROWS ONLY`, and a call of a function of your own in a
  filter is asked about first. Row and value counts give up behind another session's lock
  after 2 seconds. A table keyed by integers, exact decimals or Unicode text is exported in
  chunks by its key. Counts and exports are not run while a transaction is open in the tab,
  where an error could roll the whole transaction back.
- SQL Server query plans: `Space e x` shows a statement's plan from the server's XML showplan
  (`SET SHOWPLAN_XML`, nothing run), and `Space e a` measures it (`SET STATISTICS XML`): the
  statement runs inside a transaction that is rolled back, and DDL, procedures and writes a
  rollback may not undo (a table with a trigger, a view, a synonym, another database's table,
  or any write of an account without `VIEW DEFINITION`) are refused with nothing sent. A
  filtered table gives the planner's row estimate.
- SQL Server: a result's rows can be edited, deleted and added, and the changes applied in one
  transaction. A row is found by its table's primary key, a unique key of `NOT NULL` columns,
  or its values, each compared exactly (text under a binary collation and by its length, so a
  case-insensitive column never matches `'A'` for `'a'`); each row is locked as it is checked,
  and a row another session holds or changed since it was read writes nothing, without waiting.
  An identity, a computed column, a `rowversion` and a temporal table's period columns are left
  to the server, a CLR type (`geography`, `hierarchyid`) or a `sql_variant` is not written, and
  a view or a table with a trigger is not edited. A typed value with a character outside ASCII
  is refused for a `char`, `varchar` or `text` column, whose code page could store it as `?`.
  Changes are not applied while a transaction is open in the tab.

### Changed

- A read-only MySQL or MariaDB profile that refuses a call of a function that is not a built-in
  (such as `date_trunc`) now also says that profiles of that engine refuse it as a stored or
  loadable function: it is not one of the engine's built-ins they check.

### Fixed

- PostgreSQL and MySQL connections with TLS mode `prefer` or `require` now connect to a server
  whose certificate is an X.509 version 1 certificate (an older self-signed kind); they failed
  during the TLS handshake. The certificate is still not checked in these modes, and the
  server must still sign the handshake with its key; the modes that check the certificate do
  not accept such a certificate.

## 0.45.0 (2026-12-01)

MariaDB catches up with MySQL: the server monitor reads MariaDB 10.6 and later and can cancel statements and end sessions, plans with ANALYZE work, JSON columns show as JSON everywhere, and a table tab can show its invisible columns on MySQL and MariaDB.

### Added

- The server monitor reads MariaDB 10.6 and later: the server, its sessions, counters and lock
  waits, as on MySQL.
- On MariaDB the server monitor's Replication view reads each replication connection by its
  name, with its threads, errors, lag and GTID positions, and the replicas connected to the
  server.
- On MariaDB the server monitor cancels a session's statement (`c`) and ends a session (`X`) as
  on MySQL, with the same checks and questions. It needs `performance_schema` on, which MariaDB
  ships off; otherwise both are refused and nothing is sent.
- On MariaDB, the plan with `ANALYZE` (`Space e a`, `:explain analyze`) now works: it is asked as
  `ANALYZE FORMAT=JSON` and shown as a measured plan. A write it runs is rolled back, and it is
  refused unsent when the rollback would not reach a table, as `EXPLAIN ANALYZE` on MySQL is.
- On MySQL and MariaDB, a table tab can read its invisible columns too (`Space r u`, the
  grid's menu, or the command line). It is off by default and kept per table; the tab's copies
  and exports then carry those columns as well.

### Changed

- On MariaDB, an `ANALYZE <statement>` you type yourself (`ANALYZE UPDATE …`, with or without
  `FORMAT=JSON`) is now rolled back like a plan with `ANALYZE`: it measures the statement and
  keeps none of its changes. `ANALYZE TABLE` is not affected.
- On MySQL and MariaDB, when the server has `performance_schema` off (MariaDB ships it off), the
  Monitor tab now says that this is why cancel `c` and end `X` send nothing, and that turning
  `performance_schema` on lets them act. Other causes (the account cannot read it, a proxy in
  between) keep the general words.
- Table view settings saved after turning on a table's invisible columns are written as
  `table-view.toml` version 2, which earlier versions of datarig do not read.

### Fixed

- On MariaDB, a JSON column is now shown as JSON in console results too, not only in table
  tabs, and copies and JSON exports write its values as JSON instead of as strings.

## 0.44.0 (2026-11-30)

SQLite is now an engine of its own: open a database file, browse its schema, run statements page by page, filter, count and export tables, edit rows, and see query plans. Based on work by @fsmw in #296.

### Added

- SQLite files: a profile with `driver = "sqlite"` and the absolute `path` of an existing
  database file connects to it and runs statements, its results read page by page. datarig
  never creates the file, and a read-only profile opens it read-only.
- SQLite profiles in the connection form: pick SQLite as the driver and give the database
  file's path in place of a server's host, port, user and password (no SSH or TLS settings).
  The form refuses a path that is not absolute, a `file:` name, and, on Linux and macOS, a path
  longer than SQLite opens (504 bytes); the explorer shows SQLite's icon, and a test connection
  says "local file".
- SQLite schema tree: the explorer shows a file's `main` schema with its tables and views
  (SQLite's own `sqlite_` tables left out), each table's columns, primary and foreign keys,
  indexes, unique and check constraints and triggers, key marks on columns, and completion of
  its names. The DDL view shows an object's `CREATE` text as the file keeps it, a table's with
  its indexes and triggers.
- SQLite: a result with more rows than a page lets the file go once its first page is read,
  so other programs may write to the file while you look at it; the next page runs the
  statement again. A result held open, or read inside your own transaction, keeps the file
  until it is read to its end.
- SQLite tables: the filter bar, the filter dialog, filter by value, value counts, the row
  count and export work on SQLite. A table keyed by whole numbers or text is exported in
  chunks by its key, so the file is not held while the export is written. A pattern that
  ignores case takes only ASCII letters with a case, as SQLite folds no others.
- SQLite: a result's rows can be edited, deleted and added, and the changes applied in one
  transaction that holds the file for writing from its start. A row is found by its table's
  primary key (an `INTEGER PRIMARY KEY` too), a unique key of `NOT NULL` columns, or its values,
  never by the rowid; a row another program changed since it was read, or a file another program
  holds, writes nothing. A value SQLite shows the same as a value of another kind (`0x…` of bytes
  and of text, `Inf` of a float and of text) never finds a row, and is not copied as SQL.
- SQLite plans: the plan action asks SQLite for `EXPLAIN QUERY PLAN` of the statement, which
  never runs it, and shows its steps as a tree, as the `sqlite3` shell draws them. SQLite gives
  no cost, row estimate or time, so the plan shows its steps only (Tree, Boxes and Raw), the plan
  with `ANALYZE` is refused, and a filtered table offers the exact count but no estimate. A typed
  `EXPLAIN QUERY PLAN` is shown as a plan too.

## 0.43.0 (2026-11-29)

MariaDB is now an engine of its own: result rows can be edited, plans and filter estimates work, JSON columns show as JSON, and a new MariaDB page in the guide lists what datarig does there.

### Added

- MariaDB profiles have their own row and icon in the connection form, and their statements are
  checked by MariaDB's rules before the server answers. When a profile's server is the other
  engine of MySQL and MariaDB, the status bar says so once.
- Result rows can be edited on MariaDB: updates, inserts and deletes are applied as on MySQL,
  with text compared byte for byte and a row another session holds failing at once.
- Query plans on MariaDB: the plan action asks MariaDB for its plan as JSON and shows it as a
  tree, and a table tab's filter estimate reads it for a read of one table. Plans with `ANALYZE`
  stay unavailable on MariaDB.
- Columns that `SELECT *` leaves out (`INVISIBLE`, on MySQL 8.0.23 and later and MariaDB) are
  marked `invisible` in a table's structure, and a table tab names them once in the status line.
  Table reads, copies and exports are unchanged.

### Fixed

- A MariaDB JSON column (stored as text with a JSON check) is shown as JSON in table tabs: the
  cell viewer and the inspector pretty-print its values, as for MySQL and PostgreSQL.

## 0.42.1 (2026-11-26)

This release fixes MySQL and MariaDB filters and sorts on columns named like a function or a reserved word, and makes the MySQL monitor's row lock wait read safer.

### Fixed

- On MySQL and MariaDB, filters, filters by value, sorts and the column names completion
  offers in the filter dialog always quote column names, so a column named like a function
  (for example `current_role`) or a reserved word is read as the column. A condition typed
  with such a function's name bare is kept as written.
- The MySQL monitor reads row lock waits only when its connection confirms the server's version
  and reaches the server directly. Behind a proxy that reports another version, or a pooler, the
  Locks view says they are not read instead of risking a stalled server.
- The MySQL monitor refuses a server version it cannot read instead of misreading a very large
  one.

## 0.42.0 (2026-11-24)

On MySQL and MariaDB, every session now reads the server's version line, and a session whose greeting and version line name different engines is checked by the rules of both; this release also changes how cancels and counts behave and fixes the table filter, MariaDB sequences and SQL export.

### Changed

- On MySQL and MariaDB with `performance_schema` off (MariaDB's default), cancelling a statement
  that is running now says in the run's Messages, when you cancel, that it closes the
  connection, as the server cannot stop the statement there.
- On MySQL and MariaDB, a row count or a count of a column's values with
  `[results] count_timeout = "off"` no longer waits without end for a lock another session
  holds: it gives up after waiting 1 second for each lock, as a count with a time limit does.
  `"off"` still removes the time limit on the count itself.
- A profile whose `driver` is written in another case, such as `MySQL`, `PG` or `MariaDB`,
  now shows its database's icon instead of the unknown one, as it already connected and
  offered its presets as that database.
- On MariaDB, and on a session whose greeting and `VERSION()` name different engines, a statement
  whose text holds the characters `/*M!` (a MariaDB-only executable comment, with or without a
  version) is now refused before anything of it is sent, with a message that says why; so is
  such text in a string or a quoted name. Write the comment as `/*! … */` instead. Values datarig
  writes itself, such as an edited cell, are not affected. On MySQL such text runs as before,
  since MySQL reads it as a plain comment.
- On MySQL and MariaDB, a server whose greeting and `VERSION()` disagree on whether it reads
  dollar quotes (`$$…$$`; a proxy in between may write the greeting) no longer has them read
  as the greeting says. On such a session, text that could open one (a `$`, letters, digits or
  `_`, then a `$`, even inside a string or a comment) is not sent: the run fails with a message
  that says why; a Startup SQL statement that could open one fails the connection the same
  way, before anything else of the session is set up. Text with a single `$`, and every
  session whose greeting and `VERSION()` agree, run as before.
- On MySQL and MariaDB, every session now reads the server's own version line (`VERSION()`)
  before anything that depends on the engine. When it gives no answer (no row, `NULL`, or a
  blank line), the connection fails with an error that names what the server's greeting says,
  and nothing else is run on the session: not its settings, its read-only check or its
  start-up statements. The test connection fails the same way. A server whose greeting and
  version line name different engines (a proxy in between may write the greeting) connects as
  before.
- On MySQL and MariaDB, a session whose server's greeting names one engine and whose
  `VERSION()` names the other (a proxy in between may write the greeting) now has its
  statements checked by the rules of both engines, and the stricter answer counts. On such a
  session a read-only profile refuses a call either engine would look up as a stored function
  (`BIN_TO_UUID` on MariaDB, `DATABASE()` with its name in backticks on MySQL), a statement
  either engine finds dangerous asks before it runs, results are run again or counted only
  when both engines allow it, the filter bar lets a call run only when both do, and a MySQL version
  comment (`/*!80000 … */`) counts as possibly setting the next transaction. Once any
  session of a connection found this, every statement of that connection is checked by both
  engines' rules until it connects again. A statement that waited (for its connection, or for
  an answer to a question about it) is checked again right before it is sent, and asks again
  for anything the earlier answer did not cover; waiting statements of several tabs are asked
  about one at a time. A statement checked before its session said its server names two
  engines is not sent once the session finds that: it fails with a message that says to run it
  again, and run again it is checked by both engines' rules.
  Sessions whose greeting and `VERSION()` name the same engine are checked as before.

### Fixed

- On a MySQL or MariaDB table tab, a filter that ends in a backslash outside a string (for
  example `:where id = 1 \`) no longer closes the app. It is refused with the backslash
  marked, as is a quoted variable name left open (`@'x`).
- On MariaDB, a statement that takes or sets a sequence value (`NEXT VALUE FOR`, `NEXTVAL()`,
  `SETVAL()`, `s.nextval`) is treated as a change: a read-only profile refuses it before it is
  sent, and a result's next page never runs it again.
- A MariaDB session whose version cannot be read now uses the `tx_` session variable names.
- On MySQL, editing rows that share the same values no longer offers to change one or all of
  them when the structure was read by a session that reports a different server or version than
  the one that would apply the edit; such an edit is refused with the reason.
- Copying rows as SQL and exporting them as SQL no longer write a TIMESTAMP with a time zone
  offset for a server that does not read one (MariaDB, MySQL before 8.0.19), or when the server
  version is not known (a proxy that rewrites the server's version line, or a version line
  datarig cannot read): such a value is refused with the reason (Aurora MySQL 3 reports a MySQL
  8.0 version, so it still writes the offset), and CSV or JSON export still works. An SQL export
  that reads the table again also stops when a column's type changes while it runs.

## 0.41.7 (2026-11-22)

A patch release with one fix to how statements are judged on MariaDB.

### Fixed

- On MariaDB, `ANALYZE` of a statement is judged as the statement it runs: it asks and is
  refused as that statement is.

## 0.41.6 (2026-11-22)

A patch release with fixes to how statements are split and sent when the database kind changes.

### Fixed

- Comments are kept in the statement text that is sent in more cases, and statements are split
  again when the database kind changes: a run in a tab without a connection, and a profile
  whose driver changed (it is connected again once nothing is open in its tabs). Startup SQL
  rows that read otherwise for the profile's database ask to be checked before the form saves.

## 0.41.5 (2026-11-21)

A patch release with one fix to how statements are split before they are sent.

### Fixed

- Executable comments at the start or end of a statement are now kept in the statement text
  that is sent.

## 0.41.4 (2026-11-18)

A patch release that reads MySQL and MariaDB function calls the way the server does on read-only profiles and in the table filter, and fixes how datarig lists and reads tables on MariaDB.

### Fixed

- On MariaDB an invisible column that is also generated, auto-numbered or set on update is now
  known as such: editing rows, and copying or exporting them as SQL, treat it as generated or
  auto-numbered as they do a visible one, and a table tab's filter and sort lists show it as
  invisible.
- On MariaDB a statement that is only a MySQL 5.7 or later executable comment (such as
  `/*!80000 SET TRANSACTION ... */`), which the server skips, no longer stops counts, exports and
  the check before a re-run until a transaction starts or ends.
- On MariaDB the checks datarig runs on its own before a count, a re-run, an export or an
  `EXPLAIN` of a change now wait at most 2 seconds behind another session's lock and stop after
  10 seconds, and each chunk of a table export read in chunks waits at most 5 seconds for a lock,
  instead of waiting without limit. A shorter limit the session already has is kept.
- On MariaDB a sequence is listed with the tables of its database, not with the views.
- Opening a table tab on MariaDB no longer opens the other tables of the server to read the
  table's keys.
- On MySQL and MariaDB, a call of a built-in function that the server reads as the built-in only
  when its name is directly followed by `(` (such as `NOW`, `COUNT` or `TRIM`) now counts as a
  call of the database's own function when a blank or a comment comes before the `(` (`now ()`),
  and so does a call of a built-in with its name in backticks (such as `now` or `coalesce`), as
  the server reads them: a read-only profile refuses it and the table filter asks about it, as
  for any function that is not a built-in. When the session's `sql_mode` has `IGNORE_SPACE` (as
  `ANSI` does), blanks before the `(` are fine and the call stays the built-in; a comment there
  still makes it the database's own.
- On MariaDB, a call of `lateral()` or `of()`, and a call of `JSON_TABLE` without its `COLUMNS`
  clause or with its name quoted, now count as calls of the database's own functions, as MariaDB
  reads them.
- On MariaDB, a `JSON_TABLE` call counts as the table function only with its real `COLUMNS`
  clause (the path's string, then `COLUMNS (`): a call with a column or a call named `columns` in
  its arguments (`JSON_TABLE(t.columns)`) now counts as a call of the database's own function, as
  MariaDB reads it.
- A column type with a precision in `JSON_TABLE`'s `COLUMNS` (`DATETIME(6)`, `NCHAR(10)`) is no
  longer taken for a function call, so such a query is a plain read on a read-only profile.
- On MySQL and MariaDB, text with a `$` is now checked both as a server that reads dollar quotes
  reads it and as one that does not, and the stricter reading counts, since the version a server
  reports (for example through a proxy) may not tell which it is.
- On MySQL, a `SET_VAR` optimiser hint that names its setting in backticks or quotes (such as
  `sql_mode` in backticks) now always asks before it runs, whatever the setting, since datarig
  does not read such a name.
- On MySQL, `STRING_TO_VECTOR`, `VECTOR_DIM` and `VECTOR_TO_STRING`, which only MySQL 9.0 and
  later have, now count as calls of the database's own functions on every server: a read-only
  profile refuses them.

## 0.41.3 (2026-11-17)

A patch release that lifts the refusal of extension functions on read-only PostgreSQL profiles that 0.41.2 brought in: an environment can now allow chosen functions with `read_only_functions` and every function of chosen extensions with `read_only_extensions`, for example `read_only_extensions = ["postgis"]` in its `[policy.<name>]` table. Read-only profiles also accept a cast written as a call with a quoted value (`uuid('…')`) and the PostgreSQL 18 built-ins when the call names `pg_catalog`.

### Added

- A read-only PostgreSQL environment can allow functions that are not built-ins with
  `read_only_functions` (such as `["st_x", "public.crypt"]`: a bare name allows that function
  in any schema, a name with its schema only calls written with that schema) and every function
  of chosen extensions with `read_only_extensions = ["postgis"]`, both set in the
  environment's `[policy.<name>]` table. An extension's function stays refused when a function
  outside the allowed extensions has the same name. A refused call says why, and names
  `read_only_functions` where adding the function would allow it; `:session` lists what is
  allowed. MySQL and MariaDB profiles ignore both settings.
- The functions of the extensions in `read_only_extensions` are read from the profile's own
  database when it connects. While they are being read, when the read failed, and in a tab
  working in another database, a call that only an extension would allow is refused with the
  reason. A refresh of the profile in the explorer reads them again after a failure.

### Fixed

- A read-only PostgreSQL profile no longer refuses a cast written as a call to a built-in type
  with one quoted value, such as `uuid('…')` or `pg_catalog.jsonb('{}')`. With anything else
  inside (a column, an expression) it is still a function call.
- A read-only PostgreSQL profile now runs the built-ins PostgreSQL 18 adds when the call
  names `pg_catalog`, such as `pg_catalog.uuidv7()`. Called without it (`uuidv7()`), they are
  refused with a hint saying how to call them, unless `read_only_functions` or an allowed
  extension lists them. The PostgreSQL 18 functions that write or clear statistics (such as
  `pg_restore_relation_stats`) and `pg_ls_summariesdir()`, which lists server files, stay
  refused however they are called.

## 0.41.2 (2026-11-17)

A patch release that makes several checks stricter, so read the list before upgrading. Read-only PostgreSQL profiles now refuse calls of functions that are not PostgreSQL built-ins, which includes extension functions such as PostGIS (`ST_*`) and pgcrypto; until a per-environment allow list ships in the next patch, use a profile that is not read-only for those queries. On MySQL and MariaDB, applying edits fails on any server warning and is undone where the table allows, `TIME` values are checked, the first-page row limit applies only to plain reads, counts and exports are refused inside your own SERIALIZABLE transaction, and a cancel is sent only when the server confirms the session (otherwise the tab's connection is closed). On PostgreSQL, a read-only profile also refuses typed settings of extensions, and a query holding a backslash or `U&` is not run again automatically. Startup SQL refuses settings that ask before they run, so a profile holding one stops connecting until it is removed.

### Changed

- Startup SQL now refuses any setting that asks before it runs when typed, whatever the value,
  since Startup SQL runs without asking: on MySQL and MariaDB for example `foreign_key_checks`,
  `unique_checks`, `sql_safe_updates`, `sql_log_bin`, `binlog_format` or `SET NAMES` of a
  character set other than UTF-8, on PostgreSQL `session_replication_role`. A profile whose
  Startup SQL (or preset) holds one no longer connects until it is removed; the profile form
  and `:session` say which statement. MySQL `sql_mode` stays allowed in Startup SQL.
- On a read-only PostgreSQL profile a typed setting of an extension or a custom one (such as
  `SET app.tenant = '1'`, `RESET pgaudit.log` or `set_config('app.tenant', …)`) is refused,
  and so are `RESET ALL` and `DISCARD ALL`; set such a setting in the profile's Startup SQL,
  where it is still allowed.
- Typed `SET session_replication_role`, `set_config()` of it and a `set_config()` whose
  setting is not named with a constant ask before they run (on a read-only profile they are
  refused).
- Behind a transaction pooler, a PostgreSQL profile whose Startup SQL holds `SET ROLE` (or
  `SET SESSION AUTHORIZATION`) no longer connects, since the role could not hold for the
  session; before, it connected as the login role. Connect directly, or log in as that role.

### Fixed

- MySQL and MariaDB: applying edits now fails when the server answers any step with a warning
  or a note, whatever the server's mode, and what it changed is undone; the message shows the
  server's warnings (up to five). Before, a server without strict mode could store a value it
  had changed (text cut to the column's length, a character the column cannot hold, a date
  made zero, a member of a SET dropped) and the Apply reported success. While the session's
  `sql_notes` is off (or cannot be read), edits are not sent, since the server would then not
  report a value it rounded: turn it on with `SET SESSION sql_notes = 1`. When undoing a failed
  change leaves some of it in place (a table that does not take part in transactions, such as
  MyISAM), the message says so instead of saying nothing was applied, and applying the same
  edits again asks first. Each Apply reads `sql_notes` first, one more round trip.
- MySQL and MariaDB: a value typed for a `TIME` column is checked before it is applied: `H:MM`
  or `H:MM:SS` (such as `12:30` or `8:3:2`; hours up to three digits, a leading `-` allowed)
  with at most as many digits of a second as the column keeps (the server would round the
  others away without a warning), or either of them with days first (`1 10:00:00`,
  `1 10:00`); further digits are accepted only when they are zero. Other forms, such as
  `123000` or `12:30.5`, are refused.
- MySQL and MariaDB: a cancel of a running statement is now sent only once the server confirms
  that it reaches the tab's own session (each datarig connection carries a `datarig_session`
  connection attribute, read back from `performance_schema.session_account_connect_attrs`).
  When that cannot be confirmed, datarig closes the tab's connection instead and says so; the
  statement may then still finish on the server and, outside a transaction block, commit what
  it changed, while an open transaction is rolled back. On MariaDB with `performance_schema`
  off (its default) this is always the case, and it can be through proxies and load balancers
  that share or reroute connections. A cancel that arrives before the statement is sent stops
  it and keeps the connection. Opening a MySQL session takes one more round trip.
- MySQL and MariaDB: a row count or an export inside your own open transaction is refused when
  the transaction is at SERIALIZABLE or at a level datarig cannot tell (for example after
  `SET TRANSACTION ISOLATION LEVEL …` for the next transaction, or after a stored procedure
  ran). Before, it read every row with a shared lock that other sessions' writes waited for
  until the transaction ended. End the transaction, or use another isolation level.
- MySQL Monitor: cancelling or ending a session is now sent only on a monitor connection the
  server confirms is direct, and only to a session that can be told apart from a later one given
  the same id. This needs the session's thread to be readable: grant the monitoring account
  `SELECT` on `performance_schema.threads`, then reopen the Monitor tab; otherwise nothing is sent
  and the Monitor says so. When the connection cannot be confirmed (for example with
  `performance_schema` off, or through a proxy or load balancer), the actions are shown dimmed
  and not sent. The check before the action also compares the session's account.
- MySQL and MariaDB: the row limit used to show the first page now applies only to plain reads.
  A last statement that is not one, such as `SELECT … INTO OUTFILE`, `SELECT … INTO @variable`,
  a `SELECT` that calls a stored or loadable function or a statement with an executable
  comment (`/*! … */`), now runs to its end, and its result is read whole into datarig's local
  spill, as a locking read already was. Before,
  the limit stopped it after a page of rows, so a file was written in part or a function ran
  for those rows only, while the run reported success. Your own `sql_select_limit` is kept.
- MySQL and MariaDB: a read-only profile on a read replica that does not keep a session's
  read-only setting (some cloud reader endpoints, such as some AWS Aurora readers) connects
  again. datarig's own metadata and monitor sessions run there without it, as they only send
  datarig's own reads, so the explorer and the Monitor work; `:session` shows this while they
  are open, and `errors.log` records the values the server gave. Query tabs of such a profile
  are still refused, before any Startup SQL runs, with "could not talk to the server (details
  in errors.log)"; the line in `errors.log` names the values the server gave. The FAQ now says
  where `errors.log` is.
- PostgreSQL: a read-only profile now refuses, before sending it, a statement that calls a
  function that is not one of PostgreSQL's own built-ins, including functions of extensions
  (such as PostGIS or pgcrypto) and any function named with a schema other than `pg_catalog`;
  `EXPLAIN` of such a call and `EXECUTE` of a statement prepared with one are refused too. A
  read-only MySQL profile already refused such calls. The refusal now names the function, on
  PostgreSQL and MySQL alike. A function reached through a view, a trigger, an operator, a cast
  or attribute notation (`t.f`) is not checked by this rule, and the rule reads a name as
  written, so an unqualified name that matches a built-in's passes it; the read-only
  transaction then stops only what it would write in the session's own database. Until a
  per-environment allow list ships in the next patch, run queries that need such functions
  (for example PostGIS `ST_*` or pgcrypto) from a profile that is not read-only. The same
  applies for now to some built-in calls the rule does not know: a type cast written as a
  function call (such as `pg_catalog.uuid(…)` or `jsonb(…)`) and functions newer than
  PostgreSQL 17 (such as `uuidv7()`).
- PostgreSQL: copied and exported SQL, export chunks and DDL text write a string holding a
  backslash as `E'…'`, so it reads the same whatever `standard_conforming_strings` is. A query
  whose text holds a backslash anywhere (even in `E'…'` or a comment) or `U&`, which that
  setting may read differently, is not run again by datarig: a next page that would run it
  again, its row count and its value counts are refused (page it with `LIMIT` and `OFFSET`),
  and an export of the whole result asks first. Pages read from a result still held open are
  not affected. This includes a table tab whose filter holds a backslash. Startup SQL
  refuses such a statement. The safety checks read a national string (`N'…'`) with that
  setting off as the server does.
- On PostgreSQL, the explorer, completion, key, table structure, sort key and DDL reads now name
  every operator, function and type with its schema, so an operator of another schema on the
  session's `search_path` that matches their argument types more closely is no longer used in
  place of the server's own.
- On PostgreSQL, the statements datarig writes around a result or a table filter to count rows
  or count each value of a column now name their functions and operators with their schema
  (`pg_catalog.count(*)`), so they do the same whatever the session's `search_path` holds. The
  count shown in the run log reads `pg_catalog.count(*)` accordingly.

## 0.41.1 (2026-11-16)

Table tabs get a query bar with small popups for the conditions, the order, the columns and the rows. On PostgreSQL, date, time and interval text typed or pasted into the grid is now applied only in a form that reads the same under any `DateStyle`, `TimeZone` and `IntervalStyle` (ISO dates, timestamps with an explicit offset or `Z`, ISO 8601 intervals) and is otherwise refused with the reason; columns of composite types and of multiranges the database defines take no typed or pasted values from the grid for now (only NULL or DEFAULT); and a cancel the server does not confirm now shows a warning in Messages. MariaDB, now tested in CI, gets a series of fixes.

### Added

- A table tab has a query bar on the first line of its results: `WHERE` with each condition as a
  chip of the text that is sent, `ORDER BY`, `LIMIT`, how many columns are shown, and the rows of
  the result with its page arrows. A chip's `×` takes that condition out and runs the others as
  they were written. A click on a part opens a small popup under it: a condition opens its
  column's conditions, values and sort; `WHERE` and `+` the list of columns of a new condition;
  the count of conditions left out of the bar the list of them all; `ORDER BY` the order's keys;
  the columns those shown and hidden; the rows their pages and their counts. `Enter` applies,
  `Esc` or a click outside closes without applying, and `A` or `⋯ Advanced` turns the popup into
  Advanced, the whole filter dialog, keeping what you changed. `Space r w` puts the keys on the
  conditions (`x` takes one out), `Space r o` opens the order popup, `Space r l` types the limit
  in the bar, `Space r c` opens the columns popup, `Space r r` the rows popup and `Space r A`
  Advanced. The bar says less as the window narrows but always marks what is applied, and it
  says when the last run failed, was cancelled or was refused.

### Changed

- Advanced, the filter dialog (`⋯ Advanced` on the query bar, `A` in its popups, `f` on the
  grid), opens centred over the screen, the screen dimmed around it (on an 80 x 24 terminal it
  still takes the whole screen).
- `Q` (or `SQL ▸`) in Advanced shows the SQL in its right pane, in place of the column's
  conditions: first the statement as it is sent, read only; again, the `WHERE` and `ORDER BY`
  texts to edit; again, it closes. The footer keeps its three rows; the condition chips are
  hidden while the SQL is shown.
- The action menus (right click, `Space Space`) list their entries in groups with a rule between
  them, under short names without the area in front ("View value", "Export…", "Next result"
  in place of "Results: view cell value", "Results → export to a file…", "Result tabs → next").
  Typing still finds an entry by its long name too, which the key help and the command line
  keep. The cell menu's column entry is "Column…" (`F`).
- On a table tab a click on a column's header (its name or its type) opens that column's popup
  under the header: its conditions, values and sort. Whole columns are selected by dragging from
  the header; the sort zone at the header's right still sorts.
- `F` and a right click on a header open the same popup in place of the column menu, with "Hide
  column" and, on a cell, "Only" and "Exclude" the cell's value above it.
- On a table tab `Space r o` opens the order in a small popup under the query bar, as a click on
  the bar's `ORDER BY` does: its keys first, then the other columns (`Space` turns a key's
  direction or adds the column, `J`/`K` move a key, `x` takes it out), the clause that is sent
  underneath. `A` there opens Advanced on the order, as `Space r o` did before.
- On a table tab the result tabs and the connection are on the results pane's top border, and
  the filter and sort no longer show on its bottom border (the query bar says them); the grid
  shows as many rows as before.
- `Space r g` shows the chart (was `Space r c`, which now opens a table's columns in a popup);
  `c` in the grid is unchanged.

### Fixed

- Saving an environment under a name that profiles already use while no environment has it (a
  rename, a copy, a new one, a preset picked in a profile's form, or the presets) now asks
  first, naming those profiles and the rules they would take, instead of giving them its rules
  silently.
- A lock wait error no longer names the planned limit once you set the lock wait limit yourself
  in that tab (`SET lock_timeout`, `SET innodb_lock_wait_timeout`, a `RESET ALL`, a procedure).
- MariaDB: `EXPLAIN ANALYZE` of a write no longer fails with "Unknown system variable
  'partial_revokes'" from datarig's own check before it; MariaDB now answers the statement
  itself (it has no `EXPLAIN ANALYZE`; its `ANALYZE` statement is the equivalent).
- MariaDB: column attributes it lists after a comma are read. A column with `ON UPDATE
  CURRENT_TIMESTAMP` that is also `INVISIBLE` no longer gets a stray comma in its default (a
  table's definition built from its structure ran into a syntax error), and an invisible
  generated column (a system-versioned table's row start and end, too) shows as generated
  instead of as a plain column.
- MariaDB: asking for a statement's plan right after a session connected no longer sends MySQL's
  `EXPLAIN FORMAT=TREE` (which MariaDB refuses); the session says it has no plan format before
  it says it is connected.
- MariaDB: the read check knows which functions the server provides. A call of a function
  that MySQL has but MariaDB does not (`ANY_VALUE`, `REGEXP_LIKE`, `BIN_TO_UUID`, ...) names a
  stored function of the current database on MariaDB, so it is now treated as any unchecked
  function call there: a read-only profile refuses it, and a query that calls one is not run
  again for the next page. MySQL is unchanged, except for Startup SQL, which is checked before
  the server is known: there a call of one of these functions now counts as an unchecked
  function call on MySQL too, so such a Startup SQL is refused.
- MariaDB: reading a table's structure no longer opens every table of the server to find that
  table's foreign keys, which was slow on servers with many tables and could wait behind another
  table's lock.
- MariaDB: system-versioned tables are tables again. The explorer lists them with the tables
  (not with the views) and their estimates, and their table tabs read past the first page,
  count, filter and export as other tables do; a `FOR SYSTEM_TIME` read of one pages too.
- The Monitor tab on a MariaDB server now says the monitor does not read MariaDB, instead of
  calling the server an unsupported MySQL that needs MySQL 8.0.17 or newer.
- MySQL: for a user granted only some columns of a table, rows that look the same are no longer
  offered as identical ("just one" or all of them), since they may differ in columns the server
  does not list to that user; the change is refused, saying why, and the table's Columns group
  says some may not be listed.
- MySQL: a cancel that lands while the server looks up the definer of a `SQL SECURITY DEFINER`
  routine now ends the run as cancelled, instead of with error 1449 (the definer does not exist).
- MySQL: when a cancel sent again for a statement got no answer, a result whose rows were held
  for paging was cut after its first page and the run ended as a lost connection. Its rows and
  its end are now read as you page, and the session closes after that.
- MySQL: "just one" of identical rows is no longer applied while the session's binary log keeps
  statements (`binlog_format = STATEMENT`), where a replica could change a different one of the
  rows; the Apply sends nothing and says why. `ROW` and `MIXED` work as before.
- PostgreSQL: cancelling an Apply inside an open transaction no longer aborts the transaction
  when the cancel arrives before the Apply's savepoint is set; the Apply stops before its first
  statement and the transaction keeps what it held.
- PostgreSQL: the DDL shown for a view runs as written on PostgreSQL 17.12 and later. It no longer
  sets column options on the view's columns, which the server refuses, nor writes out options the
  server keeps for itself on any relation's columns.
- PostgreSQL: a statement that cannot run inside a transaction (`VACUUM`, `CREATE DATABASE`, …)
  and failed in one the app opened is blamed on the tab's schema only when the schema is what
  needed the transaction; otherwise the message says the app opened one for it.
- PostgreSQL: values the server sends as text and that hold dates, times or intervals (a range,
  a multirange, an array or a domain over one) are no longer pasted or applied as other dates
  when the session's `DateStyle`, `IntervalStyle` or `TimeZone` differs from the one they were
  read in (`[02/01/2026,05/01/2026)` copied in `SQL, DMY` and applied in `ISO, MDY` stored
  1 February for 2 January). `g p` into such a column is refused while the result was read in
  other settings than the session's now, and a copy of values still pending counts as of
  settings not known.
- PostgreSQL: text given to a column of dates, times or intervals, typed, pasted or cloned, is
  applied only in a form read the same in any `DateStyle`, `TimeZone` and `IntervalStyle` (ISO
  dates, times and timestamps with a zone written with an explicit offset or `Z`, ISO 8601
  intervals such as `P1DT2H`), since a trigger may change them while the changes are applied;
  other text is refused, saying which form to use.
- PostgreSQL: columns of a composite type, a pseudo-type or a multirange type the database
  defines take no typed, pasted or cloned text from the grid for now (NULL and DEFAULT still
  can be set), since datarig cannot tell the dates in them.
  Base types of extensions that hold no dates (`citext`, `hstore`, `ltree`, geometry) stay
  editable once the server has said what kind of type they are, which it is asked when their
  result comes.
- PostgreSQL: an `interval` copied in the grid or cloned with its row is written in ISO 8601
  from its exact value and applied, and a NULL pasted into a date column is never refused for
  the session's settings.
- PostgreSQL: cancelling a row count, a count of a column's values, a statement run again to
  page on, an export or an `EXPLAIN ANALYZE` inside an open transaction no longer aborts the
  transaction when the cancel arrives before the read's savepoint is set; the read ends
  cancelled and the transaction keeps what it held.
- PostgreSQL: a cancel the server does not confirm within 10 seconds (a slow tunnel) now shows a
  warning in Messages: it may still stop what runs next in the session, an open transaction
  included.
- Quitting or disconnecting with transactions open in several tabs, one of which failed, offered
  only to roll back every one. `c` now commits the healthy ones and rolls back the failed ones,
  which the question names.
- A lost metadata session, the metadata sessions of other databases and a Monitor tab's session
  now open only after the same checks as a connect (the profile's environment, its tunnel
  setting, its Startup SQL), so a profile changed since it connected no longer opens new
  sessions behind them.
- A Startup SQL that sets the server's idle limit (`idle_session_timeout`, `wait_timeout`) no
  longer races the server: datarig ends those sessions a little earlier than the server would
  (a tenth of the limit, from 1 to 30 seconds) and says why.

## 0.41.0 (2026-11-13)

Table tabs get a filter and sort dialog: pick conditions, tick values (counted exactly on the server if you like), sort, hide columns, and see the exact SQL before it runs; the grid filters with `=` and `!`, and a filtered count can be the planner's estimate. On PostgreSQL, the counts, exports and catalogue reads datarig runs on its own now read at READ COMMITTED, so a SERIALIZABLE default no longer drags them into other sessions' conflicts.

### Added

- Table tabs filter, sort and limit their rows on the server, in a full-screen filter dialog:
  `f` (or `Space r f`) opens it on the cursor's column, `Space r o` on the order, and a click on
  the filter in the results border opens it too. It lists the table's columns from the
  catalogue (`/` searches them) and builds conditions on the one selected: pick an operator
  (`≠` leaves NULL rows out, `≠ or NULL` keeps them; those the column cannot take are dimmed,
  with the reason) and type a value, or tick values from the column's list, counted in the rows
  loaded (`~`), with the values of earlier loads of the table to widen a condition. Mostly
  distinct numbers show their range; long values are counted, not listed.
- `#` in the dialog counts the column's values exactly on the server, under the other
  conditions only, with the time limit, lock rules and refusals of a row count (refused on
  MySQL when its read would lock rows, or while settings for the next transaction wait).
- The dialog's footer shows the condition as chips, the order, the limit and the SQL section:
  the whole statement as it would be sent, its WHERE and ORDER BY editable as text
  (`Ctrl+Space` completes) and `Open in editor`. A condition left alone is sent byte for byte;
  once changed, it is its terms joined with AND, those not touched as written. `Enter` applies with
  every check, a refusal keeps the dialog open with the reason and the refused part underlined,
  `Esc` drops the changes, and `u` or `Ctrl+Z` undoes a step, then the last change applied to the
  tab.
- A condition with a comment, a `;`, a row lock (FOR UPDATE, FOR SHARE) or another clause is
  refused before anything is sent, and one that calls functions datarig cannot check asks
  first (refused on a read-only connection); MySQL's `ROW_COUNT()` and `FOUND_ROWS()` are
  refused. The order is the table's columns with ASC or DESC (NULLS FIRST or LAST on
  PostgreSQL); the primary key (or, without one, the shortest unique key of `NOT NULL` columns)
  is added after it (`+ id`), and an order not known to be unique says so. `Space r v` opens the
  statement in a new console, `Space r x` clears the condition, order and limit, and from the
  command line `:where` and `:orderby` set the condition and the order and `:filter clear` clears
  them.
- On a table tab's grid, `=` (or `Space r =`) keeps only the value of the cell or of cells
  selected in one column, in place of the column's own conditions, and `!` (or `Space r !`)
  keeps every row but those, the NULL ones included unless NULL is among the cells; `X` (or
  `Space r X`) clears the conditions and the order. `s` (or `Space r s`) sorts by the cursor's
  column alone, going up, then down, then not at all, and `S` (or `Space r S`) adds it as one more
  key; a click at the right end of a header sorts too. `F` (or `Space r F`, or a right click on
  a header) opens the column's menu: sort, open the dialog on it, keep only or exclude the
  value, clear its conditions, hide it. Each runs with the checks of the dialog's `Enter`, and
  the headers of filtered or sorted columns are tinted and marked.
- The dialog's sort line and the column menu's sorts say where the server puts NULLs (`NULLs
  last`, `NULLs first`), and a MySQL `TIMESTAMP` ticked or taken from the grid is written as the
  instant it was read as (`CONVERT_TZ(…, '+00:00', @@session.time_zone)`), the same after the
  session's time zone changes.
- Columns can be hidden from a table tab's grid: `C` (or `Space r C`), "Hide column" in its
  menu, or `Space` / `C` in the dialog's column list, which shows them again. Hiding is a view
  only: every column is still read, and exports, the chart and the inspector see them all. The
  cursor, selections, copies, pastes and the search take the columns shown; a copy as SQL
  UPDATE or INSERT keeps the key columns. Hidden columns are kept per table across restarts, in
  the state directory.
- A table tab's results border says what is applied at the bottom left (the first condition,
  the sort, the hidden columns, shorter as the window narrows), spins while it runs and says
  `failed` when the server rejected it: the earlier rows stay, dimmed, and the dialog shows the
  server's message. The tab's result strip names its connection on the right.
- The LIMIT caps the rows the tab reads: the pages stop there, the results title says
  `limit 100`, and a count or an export of every row reads the same capped set. The applied
  condition, order and limit are kept with the workspace and with a closed tab brought back,
  and are checked again when the tab runs; a tab brought back with an order waits for the
  table's keys before its first run (`Ctrl+C` cancels the wait).
- On MySQL, a table tab asks before it runs when its reads would lock rows (isolation level
  SERIALIZABLE, or not known, with autocommit off or a transaction open), on the session the
  read is sent on; a page read again or a count in that state needs that answer first.
- A table tab keeps the conditions and orders that ran on each table: `Ctrl+R` in the filter
  dialog (or `Space r H` from the grid) lists them, most recent first, and fills the dialog
  with the one picked, which runs only with `Enter`. They stay on this machine, in a file of
  the state directory only you can read (never in the workspace file); `:set history.filters=off`
  stops keeping them and `:filter history clear [all]` forgets them.
- On a table tab whose rows are filtered, `#` offers the planner's estimate of the matching
  rows (`page 3 / ~12 (planner)`, nothing read) or the exact count. On any result, a count now
  stops after 30 seconds or after waiting 2 seconds (1 on MySQL) for another session's lock,
  and says the number is not known (`[results] count_timeout`, `"off"` for neither limit); on
  PostgreSQL inside your own transaction it has no limit, as before.

### Fixed

- On a PostgreSQL server whose role or database defaults to SERIALIZABLE, the explorer's and
  a table tab's reads of the catalogue no longer run as serializable transactions: they
  waited for a safe snapshot under `default_transaction_deferrable` and failed on a standby.
- PostgreSQL: a row count (`#`) outside your own transaction and an export no longer take part in
  other sessions' serialisation failures on a server, role or database whose default isolation is
  SERIALIZABLE, nor wait for a safe snapshot there. They now read at READ COMMITTED in a read-only
  transaction of their own; inside your transaction they still read there, at its level.
- PostgreSQL: when the session cannot tell whether a transaction is open, a row count without a
  time limit and an export are refused with a note, as a count with a time limit already was, so
  they never end or bypass a transaction of yours.

## 0.40.5 (2026-11-11)

Saving datarig's own files and running its own PostgreSQL statements are harder to redirect, and a `Ctrl+C` now cancels the run it was pressed for, including one still waiting for its turn.

### Fixed

- datarig's own files (the workspace, settings and other state) are now written through a
  temporary file created exclusively under an unpredictable name, so a symbolic link placed
  next to them can no longer redirect a write. A file name of the longest length a file
  system allows can now be saved too.
- A `Ctrl+C` pressed while a run is still waiting (for example while the connection is starting)
  now cancels that run, and a cancel no longer carries over to a later run.
- MySQL: cancelling a row count that waits behind a result still being paged now answers at
  once, instead of waiting a minute and closing the session.
- On PostgreSQL, the statements datarig sends itself now name their operators, functions and
  types with their schema, so a `search_path` listing a schema ahead of `pg_catalog` can no
  longer change what they do, including which rows an edit finds. The SQL shown for an edit
  therefore reads `OPERATOR(pg_catalog.=)` where it read `=`.

## 0.40.4 (2026-11-10)

MySQL exports and row counts no longer lock rows when the session's isolation level is SERIALIZABLE. After a `SET TRANSACTION` without `SESSION`, which sets your next transaction only, they are now refused with a message until a transaction starts or ends, so they never use that setting up. The install guide's Arch Linux command for building from source now upgrades the whole system.

### Fixed

- MySQL: an export, and a row count with autocommit off, no longer lock rows when the session's
  isolation level is `SERIALIZABLE`. They read one snapshot at `REPEATABLE READ` for their own
  transaction only, so they neither wait for nor hold up other sessions; the session's level is
  unchanged.
- MySQL: after `SET TRANSACTION` without `SESSION`, which sets your next transaction only, an
  export or a row count no longer uses that setting up. Until a transaction starts or ends they
  are refused with a note saying how to run them.

## 0.40.3 (2026-11-10)

MySQL now reads the structure and the DDL of objects in databases whose names contain braces, and the security policy explains how to report a vulnerability privately.

### Fixed

- MySQL: the structure and the DDL of objects whose schema or database name contains braces are
  read correctly.

## 0.40.2 (2026-11-09)

Install now lists the packages for building datarig from source on Debian, Ubuntu, Fedora and Arch Linux, and the Monitor tab's Locks view reads many MySQL metadata lock waits faster. Otherwise datarig works as before: its code is reorganised for easier development.

## 0.40.1 (2026-11-09)

The server monitor's Overview charts statements by type, rows by operation and sessions by state, says when it sees only some sessions, and shows its statements in syntax colours.

### Added

- The server monitor's Overview charts statements per second by type on MySQL (select,
  insert, update, delete), rows per second by operation on PostgreSQL (read, inserted,
  updated, deleted), and the sessions of each state on both, with the monitor's own statements
  taken out.
- The Monitor tab's session details show the statement in the editor's syntax colours and laid
  out for reading by the SQL formatter, for the eyes only: `f` shows it as the server sent it
  (or laid out again), and `y` and `o` always take the server's text. A statement known only in
  part (the list's first 256 characters, or cut by the server), one the formatter would change
  more than its blanks, or one over 64 KiB is shown as sent, and the details say why.

### Fixed

- The server monitor no longer reads as idle when the account sees only some sessions: the
  longest running sessions are headed "this account" (MySQL without `PROCESS`) or "visible
  sessions" (PostgreSQL with other roles' sessions hidden), their empty text says the same, and
  a PostgreSQL sessions count with hidden sessions shows as the least there are.
- The server monitor names the server's role in words that cannot be taken for the profile's
  read-only mode: `primary` or `standby` on PostgreSQL, `server takes writes` or `server
  read-only` on MySQL.
- The details of the monitor's own connection in the Monitor tab looked like any active session:
  they now name it ("this monitor") and say that its statement is the monitor reading the
  server and that it cannot be cancelled or ended.

## 0.40.0 (2026-11-08)

A Monitor tab per connection shows sessions, locks and replication, and can cancel or end a session safely.

### Added

- The Monitor tab (`M` on a connection, `:monitor`) shows a PostgreSQL or MySQL server's load
  as charts and its sessions as a list you can sort and filter, read by a connection of its own
  only while the tab is shown. What the account may not see is said, with the privilege that
  would show it.
- The Monitor tab's session details read a long statement in whole, and show it only while it
  is still that session's statement (on MySQL, once it has run for a few seconds); open in
  console and copy take the whole text too.
- The Monitor tab's Locks view (`3`) shows who waits for whom as a tree, root blockers first:
  what each session waits for and how long, what its blocker holds, prepared transactions
  that hold locks, and on MySQL the holders of metadata locks a request cannot be granted
  beside. `b` goes to the root blocker of the selected wait.
- The Monitor tab has a Replication view (`4`): whether the server takes changes from another and
  how far behind it is (said only as far as the server can tell), the servers that take
  changes from it, PostgreSQL replication slots with the log they keep and logical
  subscriptions, and MySQL group replication members. `i` shows what the server is in full,
  with the settings that decide what the monitor can read.
- The Monitor tab cancels a session's statement (`c`) or ends a session (`X`), asked first, never
  on a read-only environment; what was sent is checked by later reads and listed with `L`.

## 0.39.1 (2026-11-07)

Small fixes: explorer arrows open with a click, no opaque bands on a see-through terminal background, cursor tints that stay visible on 256 colours, and a copy format of your choice.

### Added

- `copy_format` sets the format `y` and `Y` copy in: TSV (the default), CSV, JSON, indented
  JSON, Markdown, HTML, XML or SQL `INSERT`. Choose it in the settings, with
  `:set copy_format=csv`, or with `Space r y d` (also in the grid's menu); the copy formats mark
  the current one, and the status bar names the format of each copy. SQL `INSERT` is used only
  for rows certainly of one table, else the copy is TSV and says why. `g p` still pastes the
  copied values exactly, whatever the clipboard got.
- `:theme update ` lists your theme files to pick from (never a built-in theme), the
  current theme's first.

### Changed

- The selection summary on the status line keeps its figures while a whole-column selection
  grows as every row is fetched (or a range is extended downwards): only the new rows are read
  and added, and the figures so far stay on the line, marked "summing…", instead of starting
  over with each page.

### Fixed

- On terminals of 256 colours (`TERM` such as `xterm-256color` without `COLORTERM=truecolor`)
  the result grid's cursor row, the cursor's line and the other cursor and selection tints no
  longer vanish into the background: each gets a palette colour of its own.
- A click on an explorer row's arrow opens or closes the row, for every kind of row:
  on a table it shows the table's structure. The arrow under the pointer is highlighted.
- With `ui.background = "terminal"` the editor no longer paints its current line and statement
  as opaque bands: the statement a run would take is an accent bar beside its lines with accent
  line numbers, and the cursor's line number is bold. The result grid's cursor row has no band
  either; its cell keeps its fill and its row number is bold.

## 0.39.0 (2026-11-07)

datarig can tell you when a newer release is out, and shows what's new after an update.

### Added

- Once a day datarig asks GitHub whether a newer release exists (one HTTPS request to
  api.github.com, with nothing about you or your databases; through `HTTPS_PROXY` when one is
  set). A newer one is told about at the next start, with the command that updates your
  install; `Esc` closes it (it comes back after a week), `s` skips that version, `o` turns the
  checks off. `:update` says what the last check found. Turn it off with `[updates] check =
  "off"` (settings screen, Updates), `:set updates.check=off` or `DATARIG_NO_UPDATE_CHECK=1`;
  there is no check on CI (`CI` set).
- What's new: on the first start after an update, a dialog shows the notes of every version
  since the one that ran before (from the program itself, so it works offline). `:whatsnew`
  shows it any time; `[updates] whats_new = "off"` (settings screen, Updates) stops it from
  showing by itself.

## 0.38.3 (2026-11-06)

Screen text uses British spelling, and titles use a colon in place of a dash; the docs site shows new recordings of the editor, charts and plans.

### Changed

- Screen text uses British spelling (colour, materialised view; the connection form's row reads
  "Colour") and no longer uses the em dash: titles read "Changes: Result 1 · shop.users",
  "Apply changes: shop.users" and "Edit connection: name". Config keys, theme tokens and commands are unchanged (`color`, `[colors]`,
  `:explain analyze`).

## 0.38.2 (2026-11-05)

The grid shows where its cursor is and sums up a selected range on the status line; menus show what cannot run now, dimmed with why.

### Added

- While a range, rows or columns of the result grid are selected, the status line sums them
  up: their size, then for numbers the sum, average, least and greatest value (integers and
  decimals exactly), else how many distinct values, and how many are NULL. It takes the values
  the grid shows (pending changes too) and reads the rows in the background, so a big selection
  never holds up the keys.
- `:theme update [<name>]` adds to a theme file the tokens it does not list (such as tokens added
  after it was written), each under its description at the end of its section, commented out
  with the value it takes now. No line of the file changes, and nothing is written unless the
  file reads exactly as before.
- A theme file that does not list every token is said once in the status line when it is used,
  with how many and that `:theme update` adds them; again only when the tokens it does not list
  change.
- New setting `ui.background = "theme" | "terminal"` (settings screen, `:set
  ui.background=terminal`): with `terminal` the panes and the result grid's alternate rows leave
  the terminal's own background showing, so a translucent terminal shows through; text,
  selections and edit marks keep the theme's colours, and dialogs, menus and popups keep its
  surface. Turning it on with a theme that has a background of its own says so in one line.

### Changed

- The editor's completion popup opens by itself 60 ms after the last key (it waited 120 ms and
  then up to a tenth of a second more for the next timer tick), exactly at that moment. New
  setting `[editor] completion_delay_ms` (`60`, `0` for at once, `30`, `100`, `150`, `250`;
  settings screen and `:set`).
- The result grid shows where the cursor is: its row is tinted, its cell more strongly, and its
  column's header too. A selected range is drawn as one block (the separators between its
  columns included), with its rows' numbers and its columns' headers tinted. New theme tokens
  `grid_cursor_row` and `grid_cursor_header`; a theme file that sets its own background,
  surface or selection without them gets tints made of its own colours (when those are RGB).
- The action menu shows an action that would act there but can't now dimmed, with why in a few
  words where its key would be (a read-only environment, a result that can't be edited, an edit
  that doesn't fit the cell, a table tab's Save, paging that closed), instead of leaving it out.
  The keys and the wheel step over it; a click on it says the reason in full and keeps the menu
  open.

## 0.38.1 (2026-11-05)

Copy and paste inside the grid: `y` keeps the copied cells as they are, and `p` pastes them as new rows (again and again); previous page moved from `p` to `[`.

### Added

- The cells last copied with `y` or `Y` in the result grid paste back exactly as the grid
  showed them (NULL stays NULL), in any result in any tab, without reading any clipboard:
  `p` adds them as new rows (each press another copy), `g p` pastes them over the cells at
  the cursor. Each is one step `u` undoes.
- A range pasted into the grid skips a first line that names the columns it lands in (a copy
  with its header line), and says so; `Space d V` reads it again keeping that line.

### Changed

- Previous page moved from `p` to `[` in the result grid (and `]` is next page, as `n` still
  is); `p` now pastes the grid's copy as new rows.
- The Changes tab lists each problem under its row's line, without the row's name the line
  above gives, and names a row the same way wherever a problem is about it (the statements,
  the Apply's messages and failures, a paste's message, the cell editor and the inspector):
  `new 1`, `id=5` or `row 31`, not the row's number in the grid. A new row lists only the
  values set, then how many columns are left to their default (`DEFAULT ×2`). Control
  characters in values, column names and the table's name show as `\n`, `\r`, `\t` or
  `\x07`, and characters that turn the text's direction as `\u{202e}`, never raw; the
  statements copied are unchanged.
- The result grid marks every new row an Apply is refused for: a cell left to a default its
  column lacks (`NOT NULL`, no default) reads `! value needed` in the invalid-value colour
  instead of the dim `default`, its column widened to fit, and the row's gutter shows `!`
  instead of `+`, as for a value its column does not take; so does a new row of a table with
  such a column the result does not show. The badge counts these cells, and the cell editor
  and the inspector say why. Invalid values keep their colour under the cursor.
- A new row in the result grid is tinted as a whole (theme token `edit_inserted_row`) and
  numbered after the rows read, with `+` (or `!`) after its number; rows an Apply added are
  numbered too. Its cells left to their default show what the server will put there instead of
  a dim `default`: the default's value (`ACTIVE`, `0`), `<generated>` for a number the table
  draws or a generated column, `<default: now()>` for another default, `NULL` where the column
  takes it. The Apply still leaves them to the server.

## 0.38.0 (2026-11-04)

Pending changes get their own Changes tab, Apply asks on the status line, and a range copied elsewhere can be pasted into the result grid.

### Added

- A range pasted into the result grid with the terminal's own paste (`Cmd+V`, `Ctrl+Shift+V`)
  becomes pending changes from the cursor or the selection's corner: read as TSV, CSV, one
  column or one value (the status line names the format, and `Space d V` reads it again as the
  next one; text with commas and no tab asks first whether it is CSV, `c`, or one column, `1`), rows past the last added as new rows, one step `u` undoes. One value fills every
  selected cell. A paste that does not fit (too wide, a column that takes no value, a row marked
  for deletion, rows past the last row read while the server has more) is refused whole, with
  the reason; one of more than 1,000 rows asks first. `\N` pastes NULL (setting
  `edit.paste_null`); an empty field is an empty value. Values a column does not take are kept,
  marked `!` in the gutter (theme token `edit_invalid`) and listed first in the Changes tab, and
  the changes are not applied until they are fixed. `Space d v` pastes the system clipboard with
  `clipboard = "system"`, or `"auto"` outside SSH. For about a second after a status-line question or a
  waiting Apply ends without its answer, `y`, `n`, `c` and `1` do nothing in the results and say
  they were ignored, so a late `y` never copies a cell over the clipboard.

### Changed

- A result with pending changes has a Changes tab in its result strip: one line per changed
  cell, every reason they can't be applied yet first, each with its row; `Enter` shows the cell
  in the grid, `s` switches to the statements that apply them, `c` copies them exactly as they
  are sent. `Space d p` and `:changes` show the tab. `ui.changes_view` picks the view the tab
  opens in.
- `Space d a` and `:apply` ask on the status line instead of opening a dialog: only `y`
  applies, any other key, a click or a paste cancels. Rows found by their values are counted
  again first (any key, a click or a paste meanwhile stops waiting); problems show in the Changes tab instead of a question. The dialog opens only for
  a choice among identical rows, an Apply whose result is unknown, and environments with
  `confirm = "writes"`. After an Apply the Changes tab shows what was applied and the statements
  sent until the query runs again, or why nothing was, the failing statement marked.

## 0.37.1 (2026-11-04)

This patch adds the edits of a cell to the grid's right-click menu and makes the preview of
pending changes readable.

### Added

- The grid's right-click menu (and `Space Space`) lists the edits of the cell: edit it, set it
  to NULL or DEFAULT, add or copy a row, mark it to be deleted, and, with changes pending, undo,
  preview and discard. Only the edits that can act on the cell are listed.

### Changed

- The preview of pending changes shows each statement in the editor's syntax colors: a long one
  wraps over as many lines as it needs, its expected count on its first line, and a literal of
  more than a few hundred bytes shows its start and end around how many characters are left
  out. On MySQL, a statement that compares text by its bytes (`_utf8mb4 X'…'`) is followed by a
  dim `↳ set column = 'text' · where column = 'text'` line that reads the values back; that line is
  not SQL, and Copy SQL copies the statements whole without it.

### Fixed

- The keys on a dialog's bottom border no longer run into its corner: a border cell is left on
  each side, and keys too long for the dialog are cut with `…`.
- `:set ui.tips=on` is taken as `always`, as the config file already reads `tips = "on"`.

## 0.37.0 (2026-11-03)

This release adds editing a result's data in the grid: change cells, add, copy and delete rows,
then apply the changes after a preview of their exact statements.

### Added

- Edit a result's data in the grid: change cells (one line, or a box for values of several
  lines and JSON), add and clone rows, mark rows to delete, undo and redo. The changes stay
  pending until a preview shows the statements that apply them; `y` there runs them in one
  transaction, each row checked first. See Editing data in the guide.

### Changed

- MySQL: the rows affected by an `UPDATE` (and by `INSERT … ON DUPLICATE KEY UPDATE`) are the
  rows it matched, as with PostgreSQL, so a row set to the values it already had counts too;
  `ROW_COUNT()` counts them the same way. The server's info line still says how many changed.
- Tips keep showing: the tips of an empty place take turns and come back, and a key you have
  already pressed comes up less often instead of never again. `[ui] tips` is now `"always"`
  (the default), `"until_used"` (the earlier behaviour) or `"off"`; `"on"` in an existing
  config reads as `"always"`, and `true` and `false` read as `"always"` and `"off"`.

### Fixed

- MySQL: Copy as SQL no longer refuses text and JSON values of a tab's first result as "read
  across a change of the session's time zone or character set": the values a session reports as
  it connects no longer count as a change. An export of that result as SQL to a file is no
  longer refused for it either.

## 0.36.2 (2026-10-31)

### Changed

- The hint line, the menus, the welcome panel and the messages name the same key for an action
  as the tips do: a key of your own first, else one that needs no function key (`Space ?` for
  the keyboard help, `Space Space` for the action menu), and `F1` where `Space` types text.
- Startup SQL may set the server's idle limit (PostgreSQL `idle_session_timeout`, MySQL
  `wait_timeout`). Its value is then the idle disconnect of those sessions in place of the
  environment's `idle_disconnect`: the app closes the tab after that long, warns about an open
  transaction a minute before, and `:session` shows the limit with what it overrides. Behind a
  pooler PostgreSQL's is not sent and the environment's limit stays.

## 0.36.1 (2026-10-30)

The documentation now lives at <https://dokadev.github.io/datarig/>, and `datarig --help` names
MySQL next to PostgreSQL.
