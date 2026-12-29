# SQLite

A SQLite profile is one database file, opened in datarig's own process: there is no server, no
network and no password. The profile has `driver = "sqlite"` and the absolute `path` of an
existing file ([Configuration](../reference/configuration.md)). Connecting never creates the
file (the profile form makes a new, empty one only when you ask, see below), and datarig refuses
a relative path or a `file:` name before it opens anything. SQLite 3.54 is built
into datarig, so every machine opens files with the same library, whatever SQLite the system
has. CI runs the driver's tests on real files on Linux, macOS and Windows.

**Picking the file.** In the profile form, `Ctrl+O` on the File field (or a click on its `[…]`)
opens a tree of the file system. It starts at the folder of the file the field names, else the
folder datarig was started from, else your home folder. Names that end in `.db`, `.sqlite`,
`.sqlite3`, `.db3`, `.s3db` or `.sl3` (in any case) stand out and other files are dimmed, but
any file can be picked: the driver checks it at Test and when it connects. Typing filters the
names, or takes a path (`~` is your home folder, `..` the folder above): a folder is shown, a
file is picked. In the tree (`Tab` gets there), `.` shows the hidden names, and hides them
again. `Enter` on a file writes its absolute path into the field, never a path with `~`, which
the field refuses. The tree only lists folders; it never opens a file, and a name that is not
UTF-8 text cannot be picked.

**Making a new file.** `n` in the tree makes a new, empty database file. It asks for a name and
says the folder the file goes into: the folder shown, or the one selected in the tree. `Enter`
makes the file there and picks it, as `Enter` on a file does. The name is taken as typed (no
extension is added) and must be one file's name that every OS can hold: no `/` or `\`, not `.` or
`..`, none of `< > : " | ? *`, no space at either end or dot at its end, and none of the names
Windows reserves (`CON`, `NUL`, `COM1`, …). A file or folder of that name is never replaced: the
prompt says so and asks again, and it says when the folder cannot be written. SQLite reads an
empty file as an empty database, read-write and read-only alike, so the first table you make
starts it.

**Read-only profiles.** A read-only profile opens the file read-only and turns
`PRAGMA query_only` on, and datarig checks both before the session connects; a statement that
writes is refused before it is sent. A file in WAL mode in a folder datarig cannot write to may
not open read-only at all (SQLite needs its `-shm` file there): the connection then fails with
SQLite's own words.

**Locks.** Another program may use the file at the same time. A result is read page by page with
the file released between pages, so a writer elsewhere does not wait for you while you read; an
export reads in chunks the same way. A statement that waits for another program's lock waits no
longer than the profile's lock wait, then fails as a lock timeout. Without one it waits 250 ms:
datarig's explorer reads the file too (right after connecting, and as you browse), each read for
a few milliseconds, and a write must not fail because of them.

**A file another program left unfinished.** When a program is killed in a transaction, the file can
hold a part of it, with a journal beside it (`<name>-journal`) to undo it. With a profile that may
write, datarig opens the file for writing once as it connects, and SQLite undoes the transaction;
the status line and Messages say so. A program that is still at work is left alone, and the file is
then locked. A
read-only profile never writes to the file: it does not connect, and says what the file holds, as
Test does.

**Quitting.** SQLite works inside datarig, so quitting waits, for 3 seconds at most, until SQLite
has undone a transaction that is still open and has closed the file. A large one can take longer:
the file is then left unfinished as above, and `errors.log` has a line about it.

**The file itself.** While a connection has the file open, datarig does not open it (or its `-shm`
file) as text or for an import, and does not replace it by a save or an export: it names the tab that
has it. On Linux and macOS, a program that opens and closes a database file it also uses through
SQLite loses SQLite's locks on it, and another program could then write in the middle of your transaction.

<a id="file-gone"></a>**When another program moves, deletes or replaces the file.** An editor that saves by a rename and
some sync tools do that. The connection goes on with the old file, so what it wrote would not be in
the file at the path. datarig looks before each statement that may write and before each commit, and
refuses them then. An open transaction stays open: you can read and export its rows, and commit it
when the file is back in its place. **Put it back only if no program has written to it since.** In WAL mode
those rows can lie in a file beside the name it had meanwhile (`moved.db-wal`), and are lost when only the
database is moved back. datarig goes on refusing only if it saw that the file was away (it refused a
statement or a commit, or you disconnected, while it was) and the database file itself was changed meanwhile.
It does not notice a file that was away between two such looks, nor rows that are only in that `-wal` file:
the old rows can then be written over what the other program wrote, and nothing is said. So disconnect
before you move a file. If you moved it while connected, disconnect **before** you put it back: to
disconnect or reconnect after that is too late, as this is what writes the old rows.

When the file goes in the moment between the look and the commit, datarig says that it was committed, but
not into the file at the path. On Windows, where an open file can usually not be replaced, datarig only
sees that the file is gone.

**A copy into the same file is not noticed.** `cp backup.db shop.db` writes into the file that is open,
so the path still leads to it. Your open transaction then commits over the new content, and in WAL mode
every program goes on reading the old rows from `shop.db-wal`. Before you restore a backup that way,
disconnect the profile, close the file in other programs, and look that no `shop.db-wal` with a size above
zero is left (see the end of this section).

**The files left beside the path.** SQLite finds its own files by the name of the database, so those of
the old file (`shop.db-wal`, `shop.db-shm`, `shop.db-journal`) can harm a new one: a program that opens it
reads old rows, or SQLite writes them over it. They can also hold the last rows committed to the old
file, and nothing else has those. datarig does not touch them. It names them in Messages, as you
disconnect and as you quit, and opens no new connection to that path while they are there, also when
the file was replaced after you disconnected. It knows of them until you quit datarig, not after.

What to do:

1. Disconnect the profile, and close the file in every other program.
2. Copy everything into a new folder: the file at the path; `shop.db-wal`, `shop.db-shm` and
   `shop.db-journal`, where they are there; and the old file if you still have it (under its new name, or as
   a backup), with files of the same kind beside it (`moved.db-wal`). An old file of the same name from
   another folder goes into a folder of its own among the copies. Do step 3 with these copies.
3. To get the last rows of the old file: give the copy of `shop.db-wal` the name of the old file's copy
   with `-wal` at its end (`moved.db-wal` for `moved.db`), and open that copy. **This is right only if no
   program has written to the old file since it was moved.** Else the rows of that program are lost in the
   copy, and `PRAGMA integrity_check` still says `ok`.
   - A `moved.db-wal` with a size above zero has rows of that program: it must not be replaced.
   - An empty one may be replaced, as reading alone makes one.
   - Without one, a program can still have written and closed the file. When you are not sure, compare the
     copy with a second one that you open without `shop.db-wal`.
4. To use the new file at the path: move `shop.db-wal`, `shop.db-shm` and `shop.db-journal` out of its folder.
   Keep them until you are sure that you have the rows you need.

**Before you move, copy or replace the file yourself**, disconnect the profile, wait until datarig says that
it is disconnected, and look that no `shop.db-wal` with a size above zero is beside it. datarig says so once
it has closed the file; when that takes longer than a moment, it says that it is still closing it. As the last
connection that may write closes, datarig moves the rows of that file into the database. It cannot while
another program reads or writes there, with a read-only profile, when only the explorer was open (rows that
another program left there stay then), or when datarig itself is killed. It names the file only in the first
of these cases. Close the other program, and run this, which leaves every row in `shop.db`:

```sh
sqlite3 shop.db "PRAGMA wal_checkpoint(TRUNCATE);"
```

**An error of the file at a commit.** When the disk fails as something is committed, SQLite says that
the transaction is over and not whether it was kept. datarig then says that this is not known: check
the data.

**In a transaction.** Some statements do nothing inside a transaction, and SQLite does not say so:
`PRAGMA foreign_keys = …` and `PRAGMA journal_mode = …` keep the setting as it was. Others fail
there: `VACUUM`, `PRAGMA synchronous = …`, `PRAGMA wal_checkpoint`. While a `BEGIN` of yours is
open, datarig does not send them and says to commit or roll back first.

SQLite can stop a running write only by rolling back the whole transaction, `SAVEPOINT`s too. When
the transaction holds earlier changes, `Ctrl+C` asks first: the write goes on until you press `y`,
and the question goes away if the write ends before that. A write after another program changed the
file can fail with "the file changed after this transaction's first read": roll back and begin again.

From its first write a transaction holds the file's write lock until it ends: no other program can
write to the file. The status bar says `file locked` then. Your other tabs wait for it too: a write
there fails after the lock wait and names the tab that holds the file (also when its profile gives
another path to the same file, such as a symbolic link), and an import into the file
does not start until you commit or roll back in that tab.

A `SAVEPOINT` with nothing open begins a transaction, and the `RELEASE` of that outermost savepoint
commits it, as SQLite has it. After `PRAGMA locking_mode = EXCLUSIVE` the session keeps the file
locked after a commit too, for reads as well, until it ends; the status bar does not show that.

**A commit that waits.** In a rollback journal mode a commit waits for programs that read the file, as
long as the profile's lock wait. `Ctrl+C` stops it: nothing is committed and the transaction stays
open. Ended from outside meanwhile (a signal, the terminal closed), datarig gives the commit up, SQLite
rolls the transaction back, and `errors.log` says how many changes were not saved.

<a id="manual-commit"></a>**Manual commit.** With `commit = "manual"` in the profile's environment, the first statement that may
write opens a transaction that waits for you ([Manual commit](manual-commit.md)). What it does to
other programs depends on the file's journal mode. The explorer and your other tabs are other
programs in this sense:

- **Writes** of other programs wait and then fail, in every journal mode.
- **Reads** of other programs go on and see the rows as they were. In a rollback journal mode (`DELETE`,
  the default) they fail once your changes are more than SQLite's page cache holds (2 MB by default),
  and after a commit was refused because of a reader. In `WAL` mode they always go on.

Commit or roll back soon, or let `tx_idle_rollback` do it.

**One file, one schema.** The explorer shows the file's `main` schema. SQLite's own tables
(`sqlite_schema`, `sqlite_sequence`, `sqlite_stat1`, …) are left out of the tree; a statement can
still read them. `ATTACH`, `DETACH`, `VACUUM INTO` and loading extensions are always refused: a
profile reaches its own file and nothing else. So is a value for the pragmas that name a folder or a
file: `temp_store_directory`, `data_store_directory` and `lock_proxy_file` (macOS). They can be read.
To have SQLite keep its temporary files elsewhere, start datarig with `SQLITE_TMPDIR` set to the
folder (macOS and Linux). A value for `hard_heap_limit` and `soft_heap_limit` is refused too: SQLite
keeps these limits for the whole program, so they would hold for every SQLite connection of the
running datarig. So is one for `count_changes`, with which datarig could not apply edits. A plain `VACUUM` rebuilds the file in place; SQLite
needs free space for a second copy of it meanwhile. `foreign_keys` is on for every session, whatever
the library's default.

**Values of any kind.** A table that is not `STRICT` keeps a value of any kind in any column,
and the grid shows each one as text: a blob as `0x` and its bytes in hexadecimal, a float's
infinity as `Inf` or `-Inf`. So the blob `X'ABCD'` and the text `'0xABCD'` look alike, and so do
the integer `1` and the text `'1'`. SQLite says what each value is as it is read, and datarig
writes it as that, whatever its column's type: Copy as SQL and the SQL export write a blob as
`X'…'`, an infinity as `9e999` or `-9e999`, a number bare and text as text. JSON, copied or
exported, has a number for an integer and a float and a string for text, `'5'` too; a blob and an
infinity, which JSON has no value for, are strings of what the grid shows (`"0xABCD"`, `"Inf"`),
and a `BOOLEAN` column gives the `1` and `0` it holds. An Excel export has a number cell for a
number that Excel holds exactly and a text cell for text, in the same way. A filter by a value,
a cloned row and a row pasted from the grid's copy do too, where the column takes the value as
it is (a blob into a `BLOB` column); elsewhere they refuse it and name its column.
CSV, TSV, JSON and the text on the system clipboard hold a blob as the characters `0xABCD`: an import
or a paste into a column that is not a `BLOB` one stores those characters, not the bytes. Copy as SQL
and the SQL export keep the bytes. Text that is
not UTF-8 is always refused: no SQL text holds it. The cell editor starts empty on bytes in a column
whose edits are text (and on such text in a `BLOB` column): what you type replaces the whole value, and
with nothing typed it stays. A value changed but not applied is no value
read, so one that looks like a value of another kind is refused there, and so it is in a count
of values, an export in chunks by a `BLOB` key and an edit that must find its row.

## What datarig does on SQLite

| What | On SQLite | Notes |
|------|-----------|-------|
| Connect | Yes | An existing file by its absolute path; never created. |
| Read tables and run statements | Yes | Statements are split and judged by SQLite's own rules, triggers' bodies kept whole. |
| Filter a table | Yes | `LIKE` matches case only for ASCII letters, so a case-insensitive match of other letters is refused ([Filtering](filtering.md)). |
| Export | Yes | CSV, JSON and SQL; a table with a primary key in chunks ([Export](export.md)). |
| Copy as SQL | Yes | Each value as what it holds, whatever its column's type: a blob `X'…'`, an infinity `9e999`, text as text; text that is not UTF-8 is refused (see Values of any kind, above). |
| Edit and apply | Yes | One transaction per apply, holding the file for writing from its start; never by the rowid ([Editing data](editing.md)). |
| Manual commit | Yes | The open transaction keeps the file locked for every other program that writes (see Manual commit, above). |
| Show and open DDL | Yes | The `CREATE` text as the file keeps it. |
| Query plans | Yes | `EXPLAIN QUERY PLAN`, steps only: SQLite gives no cost and no time, and measures nothing, so never with `ANALYZE` ([Plans](plans.md)). |
| Row estimates | No | SQLite's plans have no row estimates; the exact count works. |
| Startup SQL | Partly | Only `PRAGMA cache_size`, `foreign_keys`, `recursive_triggers` and `temp_store` ([Startup SQL](startup-sql.md)). |
| Cancel a running statement | Yes | The library is interrupted in datarig's process. |
| Server monitor | No | There is no server: no other session to watch. |

## Not supported

- Other files and folders of a profile (`ATTACH`, `PRAGMA temp_store_directory = …`): refused, see
  above.
- Encrypted files (SQLCipher) and tables of a module not built in: they cannot be read.
- Files on a network share: SQLite's locks are not reliable there, and datarig does not warn.
