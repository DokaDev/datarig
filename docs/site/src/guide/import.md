# Import a file into a table

`I` on a table in the explorer, `Import from a file…` in its menu, or `:import` there opens the
import: the rows of a CSV, TSV or JSON file go into that table. Either **every row of the file goes in, or
none does**, and a value is **stored as the file has it, or refused** with its row and column.

It does not make a table, and it does not change rows that are there. A key that is taken stops the import, with no
row kept, unless you choose to [skip such rows](#skip-rows-that-are-there).

## The three steps

**File.** Its path (`Tab` completes it, `Ctrl+O` picks it in a tree) and how it is read:

| Option | |
|---|---|
| Format | CSV or TSV, or JSON for a name that ends in `.json`, `.jsonl` or `.ndjson`. You can choose the other. |
| Encoding | UTF-8, or UTF-16 when the file starts with its byte order mark. Any other you choose yourself: see [Encodings](#encodings). |
| Delimiter | The one of comma, tab, semicolon and `|` that splits the first rows alike is chosen for you. Any other character can be typed. |
| Header | The first line holds the names of the columns. |
| NULL is | An empty field without quotes, as a CSV export writes it (`""` is empty text); or a text of your own, such as `NULL` or `\N`; or nothing. |

TSV cannot tell NULL
from empty text: the option says which an empty field is. The last three are for CSV and TSV only: see
[JSON files](#json-files).

**Columns.** Which column of the file goes into each column of the table. With a header line they are
matched by name: the same name, or the only one that differs in case alone. Without one they go by their
places when their count is the table's. `Enter` on a row chooses another, `Space` leaves it out. A column that is
left out gets its default, or NULL. A column that is `NOT NULL` without a default has to be filled.
Generated columns, and types whose values datarig cannot check, cannot be. When two columns of the file have
one name, their place in the file is shown and you choose. When the file was changed since, in its
header line or the rows shown (up to 12), the check does not go on: datarig says so and shows the columns again.

**Check.** datarig reads the whole file and checks every value. **Nothing is written yet.** Every value
that would not be stored as it is written is listed with its row, its line and the reason: a third digit for
`numeric(12,2)`, a date such as `12/01/2026`, text that is too long, a NULL where none is allowed. While there is one,
the import cannot start. `c` copies the list.

**A key that is twice in the file** is a problem as well: the later row is listed with the row and the line of the first
one that has the key. This holds for the primary key and the unique keys that the file fills. Only what is certain is
listed:

- Whole numbers, decimals and UUIDs are the same in every way to write them (`7` and `007`), in columns of such a type
  (SQLite: whole numbers only, as its other types keep what they are given). `oid`, `money` and `YEAR` are the same only
  when they are written the same: PostgreSQL reads `070` as another `oid` than `70`. Texts are the same only
  when every character is. What the column's collation alone takes for the same, such as `a` and `A`, the server
  refuses while the rows go in, and no row is kept.
- A key with a NULL in it is not compared. When a row of a JSON file lacks a column of a key, that key is compared for
  no row.
- Keys of an expression or for a part of the rows, and those that are checked only at the commit, are left to the
  server. So is every key of a table with a trigger for `INSERT`, which may change the rows, also one that fires for replicated
  rows only.
- A key of the table that leaves out such a row or puts it in the place of the first one (`ON CONFLICT` of SQLite,
  `IGNORE_DUP_KEY` of SQL Server) is compared like the others: an import never loses a row of the file.
- At most 12.5 million keys are compared: the rows of the file times the keys of the table. For a larger file none is,
  and the review says so.

To name both rows, datarig reads the file a second time, only when there seem to be such rows. It stops at the first
1,000 of them: their number is then given as "at least".

Without a problem you see the review: warnings first, if there are any, then the connection, its environment,
the table, the user and the time zone of the session, the table's triggers and the start of the first statement. Only `y` imports;
`Enter` and `Esc` go back.

## Skip rows that are there

In the second step, **If a key is there already** says what becomes of a row whose key is in the table: `Stop the import`,
which is the default, or `Skip the row, by …` one of the table's unique keys. `Tab` goes there, `Enter` lists the keys.

- A row is skipped when a row of the table has its key. **Only the key is compared.** The other columns of such a row are
  neither compared nor changed, also when the file has other values for them.
- The check looks the keys up and writes nothing. The review then says how many rows go in, how many are skipped and by
  which key, and names the first of them: the row of the file, and its key in brackets.
- The keys are looked up once more while the rows go in. If the answer for one of them is another one by then, because
  somebody added or deleted a row, the import stops with no row kept. Check the file again.
- **A row that another unique key refuses stops the import.** With `id` chosen, a row with a new `id` and an `email` that
  is taken is not skipped: the server refuses it, and no row is kept. The review names these other keys.
- Every row needs a value for the key. One without is listed as a problem, and so is a key that is twice in the file.
- When all rows are there, there is nothing to import, and the import does not start.

The list has only keys that say for sure which rows are there. When there is none, the reason is in the same place. A
key cannot be chosen when:

- the file does not fill all its columns;
- the table has a trigger for `INSERT`, which may change the key, or you may not see its triggers;
- it is on an expression or the start of a text, holds for some of the rows only, is checked only at the commit, or
  compares otherwise than its column does;
- a column of it has a type for which a query and the key may not agree, such as a `FLOAT`.

Two limits:

- A row that is **deleted by somebody else after its key was looked up the second time** stays skipped. The table then has
  neither the old row nor the one of the file.
- A MySQL or MariaDB server with `binlog_format=STATEMENT` refuses such an import, with no row kept. On MySQL, MariaDB
  and PostgreSQL it runs at the isolation level `READ COMMITTED`, whatever the session's level is, to see what others have
  committed; and MySQL and MariaDB write no rows at that level into a log of statements.

## JSON files

A JSON file is an array of objects, or an object on each line (JSON Lines); its first character tells which. An
object may take several lines. The keys are the columns of the file and are matched with the table's by name.

| In the file | In the table |
|---|---|
| a key is missing | the column's default, or NULL without one. Where the column or its domain needs a value, or the table numbers its rows (by itself or from a sequence), it is a problem. |
| `null` | NULL |
| a number | with every digit it has in the file. `1.0` goes into a column of whole numbers as `1`, and `1.5e3` into a decimal one as `1500`, as these are the same numbers. A column of bits takes a string. |
| `true`, `false` | a boolean, or 1 and 0 in a MySQL or MariaDB `tinyint(1)` and a SQLite `BOOLEAN` column |
| a string | its text, checked as a value of a CSV file is |
| an array or an object | as it is in the file, into a `json` or `jsonb` column. An array also goes into a PostgreSQL array, where one of an enum takes its labels, and one of `json` takes no arrays as elements. Any other column refuses them, also an array of a domain or of a composite type. |

- The review says for each column **how many rows lack its key** and what they get, before you start: the first four at
  the top, the others below the facts.
- The columns are known from the first 100 rows. When **a key turns up later**, the check reads on to the end and then
  shows the columns again with all the keys. What you had chosen stays.
- A file that is not JSON is refused with the row, the line and the character, and with the text around that place
  on the screen; so are a key that is twice in one
  object and half of a surrogate pair (`\ud83d` alone). Nothing is repaired. Inside an array or an object that goes
  into a `json` column, half a pair is for the server to judge: a PostgreSQL `json` column keeps it as it is written.
- A string in a `json` column stays a string, also when it holds JSON itself: the review counts these, as a
  file that wraps its JSON twice has them.
- `NULL` in SQL and `null` in JSON are not told apart in a `json` column: both become NULL.
- SQLite keeps a number a number and a text a text in a column without a type and in an `ANY` column of a `STRICT`
  table. A `BLOB` column keeps a number too, but for one of a `STRICT` table, which the library refuses, and a string there
  is bytes, written `0x41`. SQLite has no booleans,
  so these refuse `true` and `false`. A string for a column of another type, `STRING` or `DATETIME` for example,
  is taken as in a CSV file.
- One object may have 16 MB at most, and a file may be of any size.

## Encodings

A file that is not UTF-8 stops with the line where that shows, and the Encoding field lists what else it can be
read as: CP949 (EUC-KR), Shift_JIS, EUC-JP, GB18030, Big5, the Windows code pages 1250 to 1258 and 874,
ISO 8859-2 and 8859-15, KOI8-R, Mac Roman, and UTF-16 without a byte order mark.

datarig never guesses among them. The same bytes are text in several encodings, so **look at the preview**: a wrong
choice often reads without an error and shows other letters. Bytes that have no meaning in the encoding you chose
are refused with their line, and so is a file whose first bytes say that it is UTF-8 or UTF-16 after all.

## While the rows go in

The rows go in on a connection of their own, in one transaction. That connection starts with the profile's
[Startup SQL](startup-sql.md); a setting you changed by hand in a tab does not apply to it. The import
**commits by itself** at the end, also on a connection where you [commit by hand](manual-commit.md).

`Esc` hides the dialog, the status bar counts on, and `:import` or a click there shows it again.
`Ctrl+C` asks before it stops the import: no row is kept. Once every row is in and the server commits, it
cannot be stopped. A server that does not answer keeps you waiting for ten seconds at most: a stop then closes the
connection, with no row kept, and the wait for a commit can be left, when it is not known whether the rows are in.
One import runs at a time.

Before it commits, datarig makes sure that the file is still the one that was checked, and that the server counted
every row. Behind the lock that keeps other sessions from changing the table, it also makes sure that it is still
the same table, with the same columns, defaults and triggers. If one of these is not so, it rolls back. On PostgreSQL
the functions that the table's triggers and defaults call are compared too, and the defaults of the columns' domains,
before the first row and again before the commit, as nothing keeps another session from replacing one. A function that
those call in turn is not. On MySQL and MariaDB no stored function that a trigger calls is compared. A PostgreSQL
session at `REPEATABLE READ` or `SERIALIZABLE` does not see a domain's default that is changed while the rows go in.

On PostgreSQL the right to insert into some of the table's columns is enough, unless the session is at one of these two
levels: then the import needs it for the whole table.

Until the import ends, other sessions do not see its rows. What they wait for depends on the server:

| Server | Other sessions |
|---|---|
| PostgreSQL | read and write; a write of the same key waits. Vacuum cannot remove dead rows meanwhile. |
| MySQL, MariaDB | read and write; a write of the same key waits. |
| SQL Server | wait when they read the whole table, unless the database reads row versions. |
| SQLite | cannot write to the file. |

Over a million rows the review warns that the server keeps its locks and its log for all of them until the end.
The import itself, and the read of the table before it, wait at most 5 seconds for a lock of another session, then
they give up. On PostgreSQL the read of the table's structure, the first step, waits at most 2 seconds.

## When it fails

The report says which row the server refused, with its line, and why. A server refuses a statement of many
rows as a whole and does not say which of them it was. So once everything is rolled back, datarig sends the rows of
that statement again, fewer each time and rolled back each time, until the row is found. This takes ten
seconds at most, and no row stays in the table, whatever happens meanwhile.

The report names the rows of the whole statement instead (up to 1,000; SQL Server: 100) where a single row could be
the wrong one, or where a try could do more than a rollback undoes:

- the table has a trigger, a foreign key to itself, or a check, a default or a computed column that calls a function of
  your own;
- a key is taken, and the statement is not the first: the server may have meant a row before the one that was found,
  when the key of that one is in an earlier statement. A row is named still when the server says the whole key: the
  unique keys of the table are each one column of whole numbers, texts or UUIDs, and the text is not long (MySQL and
  MariaDB cut it). SQLite never says it. The report says then that an earlier row of the file or a row of the table may
  have the same key;
- the rows are taken when they are sent again: an earlier row of the file may have the same key, which the
  report says then;
- what was wrong was not a row, such as a lock, a missing right, or a constraint checked at the commit.

Numbers that the table gave to the rows are not given out again.

If the connection is lost while the server commits, datarig cannot know the outcome and says so: either all rows are in the table,
or none is. **Rows that are not there yet may still come**: while the server has the import's session open, it can
commit it. Do not import the file again before that is decided. The report has a query for it:

| Server | The query |
|---|---|
| PostgreSQL | says what became of the transaction: `committed`, `aborted`, or `in progress`, which is not decided yet. |
| MySQL, MariaDB, SQL Server | counts the rows with the key of the first row that was sent, and waits while it is not decided. An error, such as a lock timeout, means the same. |
| MySQL, MariaDB, when the file fills no unique key | says whether the import's session is still open. NULL means that this user cannot tell, as it may see its own sessions only: run it as the user of the import. |
| SQL Server, when the file fills no unique key | reads the whole table, which may take long, and answers only once it is decided. |

A unique key counts here only when a query by it finds the row for sure. It is left out when the table has a trigger
for `INSERT`, which may change the key, and when a column of it is a `FLOAT`, `SET` or `TIMESTAMP` of MySQL and MariaDB or
a `real` of SQL Server, whose stored value may be another one than a query compares with.

Without a unique key nothing stops the file from going in twice. Except on PostgreSQL the query then says only when it is
decided, so look for the rows of the file in the table before you import it again.

The Messages keep the name of the file, the table, the counts of rows and the time, never a value of the file.

## Not possible

- Read-only profiles, views and foreign tables.
- MySQL and MariaDB tables of an engine without transactions (MyISAM, Aria, MEMORY): a failure would leave
  a part of the file in them.
- SQL Server tables with a trigger, as with [editing](editing.md).
- PostgreSQL tables with a rule for `INSERT`: it may put the rows into another table. A rule of a partition does
  not run for rows given to the whole table, so it does not matter.

## Good to know

- **PostgreSQL sequences do not move** when the file fills a numbered column, so the next row may get a
  number that is taken. The report shows the statement that moves the sequence; datarig does not run it.
- **MySQL `json` numbers** are the one exception to "as the file has it": MySQL may change the last digit of a
  number with many digits. The review counts the numbers this may happen to and shows a few. A number that a
  double cannot hold is refused.
- A timestamp without a time zone goes into a MySQL `TIMESTAMP` column in the session's time zone, which the review
  shows.
- A trigger of MySQL or MariaDB that writes to a table without transactions leaves those rows there when the
  import is rolled back. The report says so.
