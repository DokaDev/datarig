# SQL Server

SQL Server 2017 (14.0) and newer is reached over TDS: a profile has `driver = "sqlserver"` (or
`"mssql"`), and a URL starts with `sqlserver://` (or `mssql://`), port 1433 unless it names
another ([Configuration](../reference/configuration.md)). An older server is refused when it
answers, with the version it needs. CI runs the driver's tests against SQL Server 2022 and 2025.
Azure SQL Database and Azure SQL Managed Instance are allowed but untested: CI does not reach
them, and nobody has tried datarig there yet
([#678](https://github.com/DokaDev/datarig/issues/678)).

**Signing in.** A profile signs in with a SQL login, a user name and its password, and nothing
else: Windows sign-in, Kerberos and Microsoft Entra ID are not offered
([#673](https://github.com/DokaDev/datarig/issues/673)). TLS follows the profile's mode, as for
the other engines ([TLS and SSL](tls.md)); the form says what each mode is in SQL Server's words
(`Encrypt`, `TrustServerCertificate`). SSH tunnels work as for PostgreSQL and MySQL.

A string in T-SQL that has a backslash at the end of a line goes on in the next line: the server drops the backslash and
the line break. In what datarig writes itself (an edit, an import, Copy as SQL, the SQL export) another backslash and
line feed stand between the two. The server drops those, and the text is stored as it is. SQL that you type is sent
as you wrote it.

**Databases.** A profile opens in its own database (the login's default database when the
profile names none). The explorer lists every database the login may open (`HAS_DBACCESS`), and a
tab moves to another with `:use` or "Database and schema…", as on PostgreSQL: its statements, its
completion and the keys of its results then follow that database, read on a session of its own.
SQL Server has no search path of a session's: names without a schema resolve in the user's
default schema, then `dbo`, whichever schema the tab names, and the tab says so when it names
another. A `USE` typed in a statement is refused before anything is sent, as the session would
move without datarig following it.

**Read-only profiles open when the login can write nothing.** No setting of a SQL Server
session keeps it read-only, the way PostgreSQL's and MySQL's settings do. So a session of a
read-only profile opens only when the server's own facts prove that its login can write nothing,
read right after it logs in and before anything else of the session's runs. This is checked again
for every session the profile opens: after a reconnect, and for a tab in another database, which
has a session of its own. Each statement is then also judged a read, as on every engine. Use a
login made for reading: a user with `db_datareader` alone in each database it may open passes.

| Check | Passes when |
|-------|-------------|
| Server permissions (`fn_my_permissions`) | Only `CONNECT SQL`, `VIEW ANY DATABASE` and the `VIEW …` permissions, with `VIEW ANY DATABASE` held (without it the server hides databases the login may open) |
| Server roles | None but `public` |
| Server grants on a login, a role or an endpoint | Only `CONNECT` on an endpoint |
| Linked servers | None on the server (what a login may do through one is not shown to it) |
| Azure SQL Database and Managed Instance | Never (not checked) |
| Databases checked | Every database online the login may open (`HAS_DBACCESS`), as a statement may name any of them |
| Database permissions, in each | Only `CONNECT`, `SELECT`, `SHOWPLAN` and the `VIEW …` permissions |
| Fixed database roles, in each | None but `db_datareader`, `db_denydatareader` and `db_denydatawriter` |
| Grants to the user, its roles or `public`, in each | Only `SELECT`, `VIEW DEFINITION` and `VIEW CHANGE TRACKING`, on anything; any `EXECUTE` refuses, but the server's own grants of its shipped procedures to `public` |
| Ownership, in each | Nothing owned: no schema (but the empty ones every database gives `guest` and the reading roles), object, role, type, XML schema collection, assembly, certificate, key or full-text catalog |

Anything else refuses the session, and so does a check that fails or a value the server does not
give: the refusal names the first fact that did not pass ("the login may write, so the session
is not read-only: database permission INSERT in database shop").

What this cannot prove, and the statement check stands in for:

- A grant, a role or an ownership given after the session opened: the facts are read when it
  opens, not before each statement.
- What a procedure the server ships does inside: `public` may run some by default, and they check
  their own permissions. A read-only session runs no `EXEC`.
- An application role (`sp_setapprole`), which switches a session's permissions: it is an `EXEC`
  too.
- A database that comes online, or that the login may open, after the session opened.

**`GO` batches.** Text is sent one `GO` batch at a time: a run takes the batch under the cursor,
or each batch of the selection, whole, so that a variable lives for its batch. Each statement of
a batch is checked as on any engine, and the batch asks or is refused when one of them would. A
`GO` line with a count (`GO 2`) is refused, as is one with more on it or one inside a string or
a comment, and nothing of the text is sent ([SQL editor](editor.md#running-statements)).

**Several result sets.** Every result set of a batch (a procedure's too, `sp_help`) gets a result
tab of its own, in the order the server sent them, an empty one included: `Result 1` for the
first, `Result 1.2` and `Result 1.3` for the sets after it. The first set is the
batch's result as on any engine: it pages, and it can be edited when it reads one table. The
sets after it are read whole and only read: they cannot be edited, and their statement is the
whole batch. A batch shows its first 100 result sets; the ones past them are read and not
shown, and a note says how many. When a batch fails partway, the sets it gave before the error
stay.

**Lookups never wait for a lock.** The explorer's lookups (the schemas, the tables of a schema,
a table's structure, the keys, a DDL) never wait inside the server for another session's lock.
When a lock is in the way, datarig asks again three times within about 0.6 s, so a lock the
server holds only for a moment (as it does while it updates the statistics of its own catalogue
after tables were created or dropped) does not show. A schema change another session has not
committed makes the lookup say the table being changed is locked, after those 0.6 s, until the
change is committed or rolled back: never a structure or a DDL the change may still undo. The
structure and the DDL of another table read beside most such changes. Beside some (a table
made or dropped, a column or an index added), its estimates of rows and size are not read: the
explorer keeps those of the schema's list. They still say locked while a table it references by a
foreign key is being changed, or a trigger is being made on another table. The tables of a
schema list beside such a change: the tree shows the committed objects it does not touch, and
under Tables, Views, Procedures or Functions a dim `⟳ N changing` line for those it is making,
renaming or altering, never their names (selected, the status line says why; `r` once the change ends lists them).
A table being dropped, or moved to another schema, stays hidden until the change ends. Beside
some changes (a table made or dropped, a column or an index added), the list shows no estimates
of rows and size. The keys and the completion's list of objects still say locked while any
such change is held
([#689](https://github.com/DokaDev/datarig/issues/689)).

**Dates and `sql_variant` in SQL.** SQL Server reads a `datetime` or a `smalldatetime` written
`2026-01-02 10:00:00` by the session's date format, which its language sets: under
`SET LANGUAGE British` that is 1 February, and a day after the 12th is no date at all. Copy as
SQL and the SQL export write every date and time with a `T` (`2026-01-02T10:00:00.000`), which
every language and `DATEFORMAT` reads the same, as edits and filters do. They and edits write a
date alone as a typed literal, `CAST(N'2026-01-02' AS date)`. As text, `N'2026-01-02'` reads the
same in a `date` column under every setting, but run into a `datetime` or `smalldatetime` column
of another table it is read by the date format as well (1 February under British); typed, it is
the same day under every language and date format, and the same text in a text column. A time
alone has no day and month to swap, and is written as text. A `sql_variant` is shown
as the value it holds (an `int` 5 as `5`, bytes as `0x…`), but written as SQL it would be text
(`N'5'`), which the column stores as `nvarchar`: Copy as SQL and the SQL export refuse each such
value and name its column, the export keeps only the rows before it, and `y` keeps no cells of it
for `g p`. NULL is written as `NULL`, and the CSV and JSON exports write every value as shown.

## What datarig does on SQL Server

| What | On SQL Server | Notes |
|------|---------------|-------|
| Connect | Yes | SQL Server 2017 and newer; TLS by the profile's mode, SSH tunnels. Azure SQL Database and Managed Instance untested. |
| Sign in | Partly | A SQL login only: no Windows sign-in, Kerberos or Entra ID. |
| Databases | Yes | Every database the login may open; a tab moves with `:use`. A typed `USE` is refused. |
| Read-only profiles | Yes | When the login's permissions prove it can write nothing, checked as each session opens. |
| Read tables and run statements | Yes | One `GO` batch at a time, each statement judged by SQL Server's own rules; `GO 2` is refused. |
| Paging | Yes | With `paging = "no_hold"` (the default) a plain read's request ends after its first page, and the next page runs it again and skips the rows you have ([Paging and locks](environments.md#paging-and-locks)). A batch of several statements, a write that returns rows (`OUTPUT`), a procedure's result and every result inside a transaction (with `IMPLICIT_TRANSACTIONS ON` too) are held: datarig reads them to their end at once, since a held request keeps its statement's locks. |
| Several result sets | Yes | Each gets a result tab; the sets after the first are read-only, and past 100 they are counted in a note. |
| Filter a table | Yes | `LIKE` takes the case rule of the column's collation, which most often ignores case ([Filtering](filtering.md)). A typed column name is matched as the tab's database matches names: in any case in most, exactly in one of a `_CS` or `_BIN2` collation. |
| Export | Yes | CSV, JSON and SQL; a table whose key is whole numbers, decimals or Unicode text in chunks ([Export](export.md)). |
| Copy as SQL | Partly | Text as Unicode strings (`N'…'`), bytes as `0x…`, dates and times with a `T`, a date alone as `CAST(N'…' AS date)`; a `sql_variant` value is refused (see Dates and `sql_variant` in SQL, above). |
| Edit and apply | Yes | One transaction per apply that never waits for another session's lock; a table with triggers is refused. How rows are found is below ([Editing data](editing.md)). |
| Manual commit | Yes | A transaction opens right before the first write and stays until you commit or roll back; commit ends every level of nested ones ([Manual commit](manual-commit.md)). |
| Show and open DDL | Yes | A view's, procedure's, function's or trigger's text as the server keeps it; a table written from the catalogue. Procedures and functions are [listed in the explorer](explorer.md#procedures-and-functions). Of a numbered procedure (`p;1`, `p;2`) every number is shown, in order; the server keeps the settings (`ANSI_NULLS`, `QUOTED_IDENTIFIER`) of the first alone. An encrypted module is refused, and so is a table with a foreign key to a table this user cannot see. |
| Query plans | Yes | The XML showplan; with `ANALYZE` measured with `STATISTICS XML` and rolled back, with the refusals below ([Plans](plans.md#sql-server)). |
| Row estimates | Yes | The root's estimate of the plan, never run. |
| Startup SQL | Partly | Only `SET` of `DEADLOCK_PRIORITY`, `LOCK_TIMEOUT`, `NOCOUNT`, `XACT_ABORT` and `TRANSACTION ISOLATION LEVEL` ([Startup SQL](startup-sql.md)). |
| Cancel a running statement | Yes | TDS's attention signal on the session's own connection; the tab's connection stays open, unless the rest of the result does not arrive in time ([Running statements](editor.md#running-statements)). Without a cancel a statement runs for as long as it takes. |
| Server monitor | Partly | The load, the sessions, who waits for whom, and ending a session. The login needs `VIEW SERVER PERFORMANCE STATE` (`VIEW SERVER STATE` before SQL Server 2022), and `ALTER ANY CONNECTION` to end one. Replication is not read yet, a statement alone cannot be cancelled, and Azure SQL Database is refused ([Server monitor](monitoring.md#sql-server)). |

## Plans and `ANALYZE`

`Space e x` asks for the plan with `SET SHOWPLAN_XML ON`: the server plans the batch and runs
none of it. A batch with a statement that would take effect even so (a `SET` of an option, a
`USE`) is refused.

`Space e a` measures the statement with `SET STATISTICS XML ON`, inside a transaction of its own
that is rolled back (inside your open transaction, rolled back to a savepoint). Only one
`SELECT`, `INSERT`, `UPDATE`, `DELETE` or `MERGE` is measured. Refused, with nothing sent:

- DDL (`SELECT … INTO` too), a procedure, a batch of several statements, and a transaction or
  session statement;
- a write that names a table with a trigger that is on, or reaches one through a cascading
  foreign key, a view, an inline function, a synonym, or another database's table;
- every measured write of an account that cannot see the whole catalogue (without
  `VIEW DEFINITION` on the database a trigger could be missed).

An identity value or a sequence number a measured write took is not given back.
[Query plans](plans.md#sql-server) says how the plan is read.

## A long rollback

After `Ctrl+C`, SQL Server undoes what the statement changed. That can take as long as the changes took, and
it says nothing until it is done. datarig never ends that wait by itself. After a few seconds the status bar
says: "Cancelling… the server may still be undoing changes: 42s · Ctrl+C again closes the connection". A
server that hangs looks the same, so datarig cannot say more than "may".

The rollback after `Space e a` is waited for in the same way ("Undoing the measured statement"), and then the
plan is shown. Nothing stops a rollback: the first `Ctrl+C` says so, the second closes the connection.

You can leave at any time, with `Ctrl+C` again, by closing the tab, by disconnecting or by quitting datarig.
With an open transaction `Ctrl+C` asks first. The server goes on until everything is undone, and rows may
stay locked until then.

To look whether the server still works on it, open the [server monitor](monitoring.md#sql-server) in another
tab. It needs the right to see the server's state. The session is in its list, with what it runs, and the
Locks view shows who waits for it.

A plain read outside a transaction has nothing to undo: there datarig gives up after 30 seconds without a
word from the server.

## Editing rows

A result's rows are edited as on the other engines ([Editing data](editing.md)), with these
rules on SQL Server:

- **Finding a row.** A row is found by the table's primary key, or a `NOT NULL` unique key,
  when the result shows all its columns and each compares exactly; else by the values of its
  columns that compare exactly. A `datetimeoffset` (it compares as the instant), `text`,
  `ntext`, `image`, a CLR type and a `sql_variant` do not. Text is compared under a binary
  collation and by its length, since `=` alone ignores trailing spaces. An update also checks
  that each changed column still holds the value read, and a delete every column, whatever its type
  ([What is checked before a change](editing.md#what-is-checked-before-a-change)).
- **Locks.** Each row is read again by its key under an update lock before it changes, and the
  Apply never waits for another session's lock: a locked row fails it, and nothing is applied.
- **Counts.** Each statement must touch exactly one row. A table with triggers is refused, since
  the rows a change touches could not be counted. A trigger made after the table was read is
  found too: the Apply reads the table's triggers inside its transaction, once its locks keep
  them as they are (right after the row checks; with new rows only, after the inserts), and is
  undone when there is one. A row found by its values that matches several
  rows is not written; and a row whose change the server counts otherwise than once fails the
  Apply.
- **Left to the server.** An identity, `rowversion` or temporal period column is never written.
  The server returns no rows, so a new row's identity and other defaults stay `default` until
  the query runs again.
- **Open transactions.** Nothing is sent while a transaction is open in the tab: on SQL Server
  an error in it could roll the whole transaction back. Commit or roll back first.
- **Code pages.** A `char`, `varchar` or `text` column (or a type of your own over one) keeps
  its text in its collation's code page, and the server stores a character the code page lacks
  as `?` or as a character like it (`é` becomes `e` in a Korean column) without a word. A typed
  value is taken when the column's code page holds each of its characters: every character
  under a `_UTF8` collation, `é` and `€` under a Latin1 one (code page 1252), Hangul under a
  Korean one (949). Otherwise it is refused, naming the first character the code page lacks.
  The Windows code pages 874 and 1250 to 1258, 932 (Japanese) and 949 (Korean) are checked
  character by character, and so are 936 and 950 (Chinese) and 437 and 850 (DOS), with tables
  read from SQL Server itself: under them a value is taken when the server gives each character
  back unchanged, private-use characters included (936's `0xA2E3` is U+E76C on the server). A
  DOS glyph the server stores as a control byte (`☺`, `⌂`) is refused. Under a code page
  datarig does not know, a value outside ASCII is refused. `varchar(n)` holds `n` bytes of the
  code page, so a character that takes two counts twice (`€` is one byte under 936).
- **Lengths.** A typed or pasted value longer than its column holds is refused at the cell,
  before anything is sent: `char(n)` and `varchar(n)` count bytes of the code page, `nchar(n)`
  and `nvarchar(n)` count UTF-16 code units (an emoji or another character outside the Basic
  Multilingual Plane takes two), and `binary(n)` and `varbinary(n)` count bytes. A type of your
  own over one of them counts as that type. The `(max)` types have no limit here.
- **`ANSI_WARNINGS`.** Each session starts with `ANSI_WARNINGS` on. With `SET ANSI_WARNINGS OFF`
  run in the tab, the server cuts a value too long for its column and says nothing, so an Apply
  then sends nothing and says why. `SET ANSI_WARNINGS ON` turns it back on, and runs without
  dropping the pending changes.
- **Reading under other code pages.** Text read from a `char`, `varchar` or `text` column is
  decoded with its code page's table, and reads as the server holds it. Under the code pages
  above the usual tables agree with the server's. Under 936 and 950 (Chinese) and 437 and 850
  (DOS) the text is decoded with the tables read from SQL Server itself, under every collation
  of those code pages: 936's `0xA2E3` reads as the private-use character U+E76C, as the server
  holds it (not `€`, as other tables have it), 950's user-defined areas read as private-use
  characters, and every byte of 437 and 850 reads (`0x80` is `Ç`). A private-use character is
  shown as it is; how it looks depends on the terminal's font. Copy as SQL, the text copies,
  every export, a filter by its value and an edit take these values as anywhere else. `nchar`,
  `nvarchar` and `ntext` are not affected. A value of a collation datarig does not know counts
  as not shown whole when it has a character outside ASCII: the grid shows it as it came, but
  every copy and export refuses it and says so, and so do a filter by its value and an edit
  that must find its row. Text held in a `sql_variant` (a `char` or `varchar` value) is decoded
  the same way, with the value's own collation, so one column can hold text of several code
  pages and each value reads as the server holds it.
- **Values the table does not decode.** Some bytes a column holds are not in its code page's
  table: 949's user-defined area (private-use characters on the server), a few single bytes of
  932, and the bytes the server itself does not define under 936 and 950 (950's `0xA3C0` to
  `0xA3E0`, which the server reads as `?`). Such a value is shown as the replacement character
  and its bytes (`�0xC9A1`) in the look of NULL, and the cell viewer and the inspector say it
  was not decoded from its code page; the other rows and columns of the result read as usual.
  It is never taken for text: Copy as SQL, the text copies, every export, a filter by its value
  and an edit that must find its row refuse it and say so. A value held in a `sql_variant` that
  its code page does not decode is shown and refused the same way, and the rest of the result
  reads.
- **Text that is not valid UTF-16.** An `nchar`, `nvarchar` or `ntext` column takes any 16-bit
  units, so it may hold half of a character that takes two, such as an emoji that `LEFT` or a
  program cut in the middle. Such a value is shown as the replacement character, `UTF-16:` and
  its text with the replacement character in each broken place (`�UTF-16:ab�`), in the look of
  NULL, and the cell viewer and the inspector say that it is not valid UTF-16. The session, its
  transaction and the rest of the result are not affected. It is never taken for the value: Copy
  as SQL, the text copies, every export, a filter by its value and an edit that must find its row
  by it refuse it and say so; a row found by another key is edited as usual. The cell editor starts
  empty on such a value: what you type replaces all of it, and with nothing typed it stays. Text
  that holds the replacement character itself is text as any other, but text spelt like these marks
  is not taken as a value. The server also cuts a long `FOR JSON` or
  `FOR XML` result into rows of about 2,000 characters without regard to such characters, so a
  row of it may begin or end with half of one though the data is whole; put the result in a
  variable first and it comes in one piece:
  `DECLARE @j nvarchar(max) = (SELECT … FOR JSON PATH); SELECT @j`. In a name and in a message of
  the server each broken place is shown as the replacement character. A table with such a name, its
  own or a column's, has no DDL: the text would make a table with other names.
- **`TEXTSIZE`.** Each session starts with no `TEXTSIZE` limit, so `varchar(max)`,
  `nvarchar(max)`, `varbinary(max)`, `text`, `ntext` and `image` values come whole. With
  `SET TEXTSIZE n` run in the tab, the server sends at most `n` bytes of each such value (half
  as many characters of `nvarchar(max)` and `ntext`). From then on a column of those types counts
  as not shown whole: the grid shows what came, but every copy and export refuses it and says
  so, and so do a filter by its value, the count of its values a filter lists, and an edit that
  must find its row (one that would have found another row, whose whole value is the cut one).
  Your setting is never changed, and never read behind your back: datarig follows what the tab
  runs. `SET TEXTSIZE 2147483647` (or `-1`) alone lifts the limit, and the next read is whole
  again. A statement that may set it in another way (a batch or dynamic SQL that names
  `TEXTSIZE`, one that failed) leaves it not known, so those columns count as not shown whole
  until `SET TEXTSIZE n` runs alone. Sized types and `xml` are never cut. A procedure that sets
  its own `TEXTSIZE` returns its own result sets cut as it chose, as `LEFT(…)` would, and datarig
  does not mark those values; the setting ends with the procedure, so later reads are whole.

## Not supported

- Signing in other than with a SQL login
  ([#673](https://github.com/DokaDev/datarig/issues/673)).
- In the server monitor: replication ([#1289](https://github.com/DokaDev/datarig/issues/1289)) and
  Azure SQL Database ([#1290](https://github.com/DokaDev/datarig/issues/1290)).
