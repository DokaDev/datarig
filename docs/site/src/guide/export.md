# Export results

`Space r e`, the results menu, or `:export` alone opens the export dialog for the active tab's
result: which rows, the format, CSV's options, and the file.

```text
{{#include ../screens/export-dialog.txt}}
```

Without the dialog:

```text
:export [format] [all|fetched|selection] [delim= quote= header= null=] [path]
```

Every row is the default. With no format, the file's extension names it (`.xlsx` and
`.parquet` included). Examples:

```text
:export csv fetched delim=semicolon ~/Downloads/orders.csv
:export ~/Downloads/orders.parquet
```

An export runs in the background, one per tab, with its rows, size and time in the tab's
status.

## Formats

| Format | `:export` name | Options |
|---|---|---|
| CSV | `csv` | `delim=` (one character, or `tab`, `comma`, `semicolon`, `pipe`), `quote=` (`necessary`, `always`, `non_numeric`, `never`), `header=` (`on`/`off`), `null=` (the text written for NULL) |
| TSV | `tsv` | `header=` |
| Excel | `xlsx` (also `excel`) | `null=` |
| Parquet | `parquet` | none |
| JSON, indented JSON, JSON Lines | `json`, `json_pretty`, `jsonl` (also `ndjson`) | none |
| Markdown, HTML, XML | `markdown` (also `md`), `html`, `xml` | none |
| SQL `INSERT`, `UPDATE` | `insert` (also `sql`), `update` | none; only where the result's keys allow them, as with copy |

### SQL

- SQL Server takes the numbers of an identity column only when it is told to. An `INSERT` file of a table that has one
  starts with `SET IDENTITY_INSERT [schema].[table] ON` and ends with the same and `OFF`: run the whole file in one
  session, as a user with the `ALTER` right on the table. Rows copied as `INSERT` do not have these two, and datarig
  says so when it copies them. An `UPDATE` file needs nothing.

### CSV and TSV

- NULL is an empty field, or the `null=` text. In CSV an empty text is `""`, so the two can be
  told apart. TSV, and CSV with `quote=never`, write both as an empty field: such a file does
  not say which it was.
- Every row is a line. In a result of one column an empty field is an empty line, also when it
  is the last. Some programs leave empty lines out when they read a file; with `null=NULL`, or
  another text, a NULL is not one.

### JSON

- A number is written with every digit the database gave, a boolean as `true` or `false`, a JSON
  value as itself, an array as an array, NULL as `null`. Everything else is a string, `NaN` and
  the infinities included, as JSON has no number for them.
- On SQLite each value says what it is, not its column's type
  ([SQLite](sqlite.md), "Values of any kind").

### Excel (.xlsx)

- The header row is bold and stays in view. A sheet holds 1,048,575 rows under its header; the
  rows after that go on in `Sheet2`, `Sheet3`, …, each with the header again.
- A value of a number column is a number only when Excel shows it exactly: at most 15
  significant digits, within a double's normal range. Anything else (a `bigint` past 15 digits,
  a `numeric` with more digits, `NaN`, `Infinity`) is text, every digit kept. On SQLite this goes
  for each number, whatever its column's type, and text is text, `'5'` too. Excel calculates with
  about 15 digits as well, so the last digits of a sum of very large numbers may differ.
- Booleans are booleans. Everything else, dates and timestamps included, is the text the database
  wrote. NULL is an empty cell, or the `null=` text.
- A sheet holds 16,384 columns: a wider result is refused before anything is written. A cell
  holds 32,767 characters as Excel counts them (UTF-16 units: an emoji counts two); a longer
  value stops the export there, naming its column and row, and the workbook keeps the rows
  before it.
- Rows go to temporary files in the system's temporary folder (`TMPDIR`) as they come, so
  memory stays at about one row. The workbook is made from them at the end ("Making the
  workbook…" in the status). It is a ZIP64 container, so a workbook past 4 GiB is fine.

### Parquet

- Typed columns, every one nullable, compressed with Snappy. Integers are INT32 or INT64
  (MySQL's `bigint unsigned` an unsigned INT64), floats FLOAT or DOUBLE, booleans BOOLEAN, dates
  DATE, times without a zone TIME (a time with a zone is text) and timestamps TIMESTAMP in
  microseconds, binary data its bytes. PostgreSQL's `timestamptz` and SQL Server's
  `datetimeoffset` are converted to UTC; MySQL's `TIMESTAMP` is the session's local time and is
  not converted. Everything else, decimals included, is the text the database wrote, every digit
  kept.
- SQL Server's `time`, `datetime2` and `datetimeoffset` hold 100 ns (7 digits of a second, their
  default). Every digit is kept: with 7 digits a `time` is TIME in nanoseconds and a `datetime2`
  or `datetimeoffset` is its text (nanoseconds since 1970 do not reach the years 1 to 9999 they
  hold); with 6 or fewer they are TIME and TIMESTAMP as above. The precision the column declares
  decides, whatever its values, so a column that is all NULL has the same type too.
- A column of a PostgreSQL domain is known by the domain's name only, so a domain over an
  integer is INT64 and one over a float DOUBLE.
- A value the column's type cannot hold (`infinity`, MySQL's zero date, `24:00:00`) stops the
  export there, naming its column and row; it is never written as NULL.
- Rows are written in row groups of at most 65,536 rows or 32 MiB of values, so memory stays
  at about one group.
- Two columns of one name are written as they are; some readers (Spark, some pandas paths)
  refuse or rename them, so give them aliases.

## Where the rows come from

- **Fetched rows** and **the selection** are read from what is already loaded; nothing is sent
  to the server. A result with pending or applied changes is not exported this way: see
  [Editing data](editing.md#export-and-the-chart).
- After you [moved a column](results.md#moving-columns), the rows of the whole result are written in
  the query's order and the dialog says so; a selection is written in the order shown.
- **All rows** of a result with more on the server need the statement to run again.
  - A table tab showing its whole table, with a primary key or a unique key on NOT NULL
    columns and no open transaction, is read in chunks by that key, each a read of its own that
    waits at most 5 s for a lock (rows changed meanwhile may be read in a later state). When
    another session locks the table as its key is looked up, PostgreSQL is asked once more after
    half a second; still locked, the statement runs once, as for any other result. A table
    tab that reads its invisible columns (MySQL, MariaDB: `Space r u`) exports them too.
  - Any other result runs its statement once and streams it: a plain `SELECT` that is safe to
    repeat goes ahead, anything else asks first. Environments with `read_only = true` or
    `confirm = "writes"` ask first too, because the statement holds a read lock and a snapshot
    until the export finishes. The question shows the whole statement it runs.
- An export only reads: a statement that writes or locks rows is refused unsent. Outside a
  transaction of yours each statement it runs is a read-only transaction of its own, whatever
  your session's level (`BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY` on PostgreSQL,
  `START TRANSACTION READ ONLY` at `REPEATABLE READ` on MySQL), so its rows are one snapshot read
  without row locks and a function that writes fails. Inside your open transaction it reads there and
  sees what you changed; on PostgreSQL under a savepoint, so a failed or cancelled export does
  not abort your transaction. An aborted transaction refuses an export until you roll it back,
  and on PostgreSQL so does a session that cannot tell whether a transaction is open.
- A slow file holds the statement back instead of piling rows up in memory. A server may end a
  slow export (MySQL's `net_write_timeout`, 60 s by default; PostgreSQL's
  `idle_in_transaction_session_timeout` or a pooler's idle timeout).

## Choosing where to save

The path starts as `~/Downloads/<table or tab>-<YYYYMMDD-HHMMSS>.<ext>` (in the home folder when
there is no `~/Downloads`), and while it is that name a format change gives it the new
extension. `~` is the home folder; a relative path goes in `~/Downloads`.

- `Tab` in the path field completes a name: first the longest text the matching names share,
  then (`Tab` again) a list of them, then each in turn.
- `Ctrl+O` in the dialog (or its `[Browse…]` button) opens a tree of the file system. `Up` and
  `Down` (`j`/`k`) move, `Right` and `Left` (`l`/`h`) open and close a folder, `../` goes up.
  `Enter` on the top row ("Save here") or `Ctrl+S` anywhere puts the selected folder in the
  field; `Enter` on a file takes that file. `n` makes a folder, `.` shows hidden names, `/`
  filters, `Esc` leaves the field as it was. Files are dimmed: they are what a file of that
  name would replace.
- A folder that cannot be listed is never saved into. A path that names a folder is refused:
  name a file.

## When an export stops

- The file is written as `<path>.partial`, created new, and renamed to the path when the export
  succeeds. An existing file is never replaced without asking (`y` replaces it, `Enter` keeps
  it). A `.partial` file left by an earlier export is not written over; move or delete it.
- A cancel stops the statement on the server and keeps the `.partial` file with the rows
  written so far, ended so that it reads (a JSON array closed, an Excel workbook of those rows,
  a Parquet file with its footer), except while an Excel workbook is being made: a cancel then
  keeps nothing. An export that wrote no rows leaves no file.
- A failure says why and where the rows are:
  - text formats keep the `.partial` file; one that failed to be written (a full disk) may end
    in the middle of a row;
  - a Parquet value that does not fit, or an Excel value too long for a cell, keeps a file of
    the rows before it that reads, and so does an Excel or Parquet export stopped by the server
    or the session;
  - a Parquet file that could not be written, or an Excel workbook that could not be made, is
    removed.

## Limits

- Excel needs room in `TMPDIR` for the sheets' uncompressed XML until the workbook is made, as
  well as room for the workbook itself. Point `TMPDIR` at a larger disk for a very large export.
- Excel's dates and timestamps are text, not Excel dates. Parquet has no DECIMAL columns;
  decimals are exact text.
- A local export cannot be cancelled while the tab runs another statement.
- Exports are tested on macOS and Linux; running datarig on Windows is untested.

## From the explorer

The explorer exports whole tables, each to a file of its own, without opening them in a tab.
Put the cursor on a table, a view, the Tables or Views group or a schema (on MySQL and MariaDB,
a database), then use the row's menu item `Export tables…` (right click or `Space Space`),
`Space r e`, or `:export` alone. Elsewhere in the explorer `Space r e` says where it works.

The export dialog opens with the tables preselected from what you chose: the one table or
view, every table of the group or schema (a schema's views are listed but not ticked), or every
view of the Views group. `Enter` or a click on Tables opens a checklist of the schema's tables
and views with the server's estimate of their rows: `j`/`k` move, `Space` or a click ticks,
`a` ticks every row shown (or none when they are all ticked), `/` filters by name, `Enter`
keeps the ticks and `Esc` drops them. Format and options are those of a result's export.

Under Tables the dialog says the estimated rows, the tables left out (below), how each table
is read, and the rules of a read-only or prod-like environment.

- **Files**: one per table, named `<table>.<ext>`, in a new folder
  `~/Downloads/<schema>-<YYYYMMDD-HHMMSS>/` (a SQLite file's name instead of the schema; on
  MySQL and MariaDB the database's). `Ctrl+O` or `[Browse…]` picks another folder; one that is
  not there is made when the export starts. A character a file name cannot have on macOS,
  Linux or Windows becomes `_`, a Windows device name (`CON`, `NUL`, …) gets a `_` after it, a
  very long name is cut and gets a short hash, and two tables whose names differ only in case
  get `~2`, `~3`. The dialog lists the first file names and every name that had to change.
- **One table**: chosen on its own, it goes to a file, `~/Downloads/<table>-<YYYYMMDD-HHMMSS>.<ext>`.
- **Files already there** (only in a folder you picked): one question before anything runs
  names them. `y` replaces those, `Enter` keeps them and goes back to the dialog. Nothing is
  appended, and nothing is deleted when the export stops.
- **How a table is read**: every row, read again from the server, one table after another on a
  session the export opens for itself and closes at the end (the explorer and the tabs stay
  free). A table with a primary key (or a unique key on columns that are never NULL) is read
  by that key in short chunks; any other is read in one statement. Each read waits at most
  5 seconds for another session's lock; a table that cannot get it fails as busy and the
  export goes on. The dialog reads the keys ahead for up to 50 ticked tables; above that, it
  says the way is chosen as each table starts.
- **No common snapshot**: each table is read on its own, so the files may not match one moment
  in time (the dialog says so). Use the database's own dump tool when they must.
- **Asks first**: reading a view runs its query on the server, and in a read-only or prod-like
  environment a table without a usable key holds its read lock until its last row is written.
  One question covers the whole export: `y` starts it, `Enter` cancels.

Export turns the dialog into the progress view: a line per table (`✓` its rows and size, a
spinner with the rows so far and the share of the estimate, `·` waiting, `✕` why it failed,
`–` not exported), the tables done, the rows and the time. `Esc` (or Hide) hides it and the
export goes on, counted in the status bar; a click there, `:export` or `Space r e` in the
explorer shows it again (the explorer's menu then says `Show export`). `Ctrl+C` (or Stop) asks
first: `y` stops, the table being written keeps its `.partial` file with the rows so far, and
the tables after it are not exported; `Enter` keeps going. Quitting, disconnecting the
connection or deleting it asks too, as for running work.

A table that fails (no permission, a value its format refuses, its columns changed while it
was read, a lock in the way, a view that fails, a table dropped meanwhile) is marked with its
reason, its `.partial` file kept when it holds rows, and the export goes on. A problem with the
files (a full disk, the folder gone) or the session (the connection lost) stops it: the tables
after it would fail the same way. An empty table gives a file with only its header (or `[]`),
never no file. At the end the view is the summary: what was exported, failed or not exported,
with each table's rows and size. If it was hidden, the status bar and the Messages say how it
ended, and a click on the status bar shows the summary until the next export.

One export of tables runs at a time; exports of tabs are not affected.

Per engine:

- **PostgreSQL**: a partitioned table's file has the rows of all its partitions. Partitions
  (and tables that inherit from a ticked table) are left out of the ticks, and the dialog says
  so; tick them again to have them in files of their own too. Foreign tables are read in one
  statement; the remote server does the work.
- **SQLite**: the `main` database only. A table without a declared key is read in one
  statement.
- **MySQL and MariaDB**: a slow reader may be dropped by the server's `net_write_timeout`: the
  export then stops, as the session is lost.
- **SQL Server**: another database's tables are exported from its own node.

## Export the relations

`e` in a Relations tab exports the links between tables as text, to a new file (never one
that is there already) or the clipboard:

- **Scope**: the focused table and the tables one link away, the focused table's schema (with
  the tables its links reach in other schemas), or every schema you can see. The dialog counts
  the tables, the links and the tables you cannot see (or that are missing) as you change it.
- **Format**: Mermaid (`.mmd`, an `erDiagram`), Markdown with Mermaid (`.md`, the same in a
  fenced `mermaid` block, which GitHub, GitLab and Obsidian draw), or D2 (`.d2`, a container
  per schema and a `sql-table` per table).
- **Columns**: every column, the keys only (primary, foreign and unique key columns, and the
  columns a link names), or the table names only.

Tables are named with their schema (`"shop.orders"`). Mermaid takes a type of one word only:
`decimal(12,2)` is written as `decimal` and `timestamp with time zone` as `timestamp`, each
with the whole type in the column's comment, next to "may be NULL" and the column's own name
when Mermaid cannot take it as it is. Mermaid has no way to write a double quote in a name, a
comment or a link's label, so one is written there as a single quote. D2 keeps the whole type,
and quotes names that are not plain words.

The column types come from what completion has already read for those schemas; the export
reads nothing from the server. A column whose type is not read shows the type `unknown`, and
the file says for how many tables at its top. A table a link names that you cannot see, or that
is missing, is a box with only the columns the link names, and a comment that says which.

Mermaid draws at most 500 links and 50,000 characters unless the viewer raises its limits
(`maxEdges`, `maxTextSize`): the dialog warns, with both numbers, before an export over either.
D2 has no such limit; or export one schema at a time.

D2's command line turns a file into a picture: `d2 shop.d2 shop.svg` (or `.png`, `.pdf`).
The file uses the names of D2 0.10 and later (`sql-table`, `primary-key`, `foreign-key`,
`unique`); a d2 older than 0.10 may not know them.
