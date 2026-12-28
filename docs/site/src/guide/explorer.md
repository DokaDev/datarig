# Schema explorer

The explorer on the left lists, in sections that open and close (and stay closed across
restarts): **Connections**, **Tunnels** ([SSH tunnels](ssh-tunnels.md)), **Environments**
([Environments and safety](environments.md)), **Startup SQL** ([Startup SQL](startup-sql.md))
and **Saved queries**. Each section's head shows its name and how many it has.

Under a connected profile it lists the server's databases, their schemas, tables and views
(materialised views with an icon of their own), and their
[procedures and functions](#procedures-and-functions). `j`/`k` move, `l`/`h` open and close,
`Enter` opens or toggles, `r` reloads. `Enter` on a table goes to its tab when one is open (with
several, the one used most recently); `T` opens the table or view in a new tab, reading every row,
also when a tab of it is open (see [Two tabs of one table](results.md#two-tabs-of-one-table)).
The full key list is in the [keybindings reference](../reference/keybindings.md).

```text
{{#include ../screens/explorer-structure.txt}}
```

## Long lists

While you scroll through a long list, the rows it is in stay at the top, under "＋ New
connection", with a rule under them: the connection, the database, the schema and the group
(Tables, Views, Procedures or Functions), or the connection, the schema and the group where a
server has no level between them (MySQL, MariaDB, SQLite). Inside an open table the table's row stays too, in the
group's place when there are already four. In the other sections it is the section's head and the
folders. A row is there only while its own row is scrolled away.

In a terminal of fewer than 29 lines they share one line, such as `local-pg › appdb › public`,
without the group. Where the explorer is too narrow for it, `…` stands for the middle.

A click on one of these rows, or on a name of the line, selects that row and scrolls to it; a
right click also opens its menu. `gg` goes back to the top of the list.

## Marks

- A profile through an SSH tunnel carries the tunnel mark (`SSH` with icons off), and one with
  read-only rules a lock in blue (`RO` with icons off). That comes from the rules alone, never
  from an environment's name.
- `◆` after a profile marks an open transaction, `◆!` one that has sat idle past its warning or
  that failed.
- `!` in place of the state, with a word after the name: something about it in the config file is not known
  to this datarig, so the connection stays closed. A line under "＋ New connection" says how many such
  settings there are. See [Settings that datarig does not know](connections.md#unknown-settings).

## Row and size estimates

Each table and materialised view shows the server's estimates of its rows and its size on disk,
dim and on the right (`orders   ~50k rows · 19 MB`). They are read with the schema's list in the
same round trip, from the statistics that `VACUUM` and `ANALYZE` keep, without opening the table
and without a lock on it. A table that has grown to more than twice the rows its last `ANALYZE`
saw shows the live rows of the server's statistics instead. A table with no statistics yet shows
nothing, and the status bar says "rows and size unknown (no statistics yet)".

The largest tables of each schema stand out. With `[explorer] size_heat = "3"` (the default),
the largest tenth of those with a known size (one at least) shows its estimates in amber from
1 MiB and in red from 1 GiB. `"5"` (or `:set explorer.size_heat=5`) uses five levels: yellow
from 1 MiB, amber from 100 MiB, orange from 1 GiB, red from 10 GiB. `"off"` keeps them all dim.

## A table's structure

An open table shows its structure, read from the catalog in one round trip the first time it
opens (`r` reads it again; the table itself is never read). The groups:

- **Columns**: key marks, type, `not null`, default.
- **Primary Key** and **Foreign Keys**: `Enter` on a foreign key goes to the referenced table.
- **Referenced By**: every table that references it (`order_items.order_id`, the schema named
  when it is another one), from the keys read at connect. `Enter` on one goes to that table,
  `E` opens the Relations tab from it. Until the keys are read, or where the server shows only
  the tables you can see (MySQL, MariaDB, SQL Server), it says what is not known.
- **Indexes**: columns or expressions with their order, operator class and collation (as in
  `(created DESC)`), `UNIQUE`, the method, a partial predicate, and whether a key or constraint
  owns it.
- **Unique** and **Check Constraints**.
- **Triggers**: timing, events (with the columns of `UPDATE OF`), row or statement, the
  function, disabled; a trigger with a `WHEN` condition opens to it.

Each key, index and check opens to the columns it covers, in its order (a foreign key's columns
with the column each references, as `user_id → users.id`). Views show their columns and
triggers, materialised views their columns and indexes.

The groups start closed, one line each (`Columns (27)`); what you open stays open for the
session. Because the explorer is narrow, the status bar shows the whole line under the cursor.

**A lookup of the explorer never waits on another session.** A table another session locks (an `ALTER TABLE`,
a `VACUUM FULL`, a migration waiting for its lock) says the structure is unavailable because
the table is locked, without queueing behind that lock: at once when the lock is already there,
after at most 2 s when it is taken while the structure is read. On SQL Server it asks again a few
times first, and says so after about 0.6 s ([SQL Server](sqlserver.md)). An import does wait for the
table, for a few seconds at most ([Importing](import.md)). On PostgreSQL an edit and an export of a
locked table look once more after half a second.

## Procedures and functions

After Tables and Views a schema has the groups **Procedures** and **Functions**, each with how many
it has (`Procedures (12)`). They start closed, as a schema may have thousands; `l` or `Enter` opens
one. A schema without any has no such group.

A procedure or a function only shows its definition: `Enter`, `D` or a double click on it opens
it in the read-only tab of [Show DDL](#show-ddl). Nothing here runs it. When the server does not
give its definition to this user, the tab says so.

They are read when the schema opens, apart from its tables: the tables show without waiting for
them, and when they cannot be read the schema says why under its tables. `r` reads both again.

On PostgreSQL functions of one name are told apart by the types of their arguments, so a line shows
them: `area(int, int)`, `area(float8)`. Where the explorer is too narrow, a function that is the
only one of its name shows the name alone, and the others a part of each; the status bar always has
the whole (`area(w integer, h integer) → integer`). Functions that belong to an extension are in a
closed group of their own at the end, `Extensions (36)`, and the status bar names the extensions. A schema
with functions of extensions alone says so on the group: `Functions (36 from extensions)`, or
`(36 ext.)` and `(+36)` where the explorer is too narrow.

| Server | Listed |
|---|---|
| SQL Server | T-SQL procedures and functions (scalar, inline and table-valued). Not those of CLR assemblies and extended procedures, which have no text ([SQL Server](sqlserver.md)). |
| PostgreSQL (12 or newer) | Procedures and functions, window and trigger functions among them. Not aggregates, whose definition the server does not print. |
| MySQL, MariaDB | The procedures and functions this account has a privilege on. Not MariaDB's packages. |
| SQLite | It has none. |

## Filter

`/` filters the explorer by a part of a name, ignoring case: profiles (by name, host or
database), folders (a matching folder shows everything in it), tunnel presets, environments,
Startup SQL presets and saved queries, and under a connected profile the databases, schemas,
tables, views, routines and structure items the explorer has already read. Nothing is asked of the
server: a schema whose tables were never listed, a table whose structure was never opened, and
the tree of a profile that is not connected are not searched. Matches show with the way to them
opened; `Esc` gives the tree back as it was.

## Export tables

`Export tables…` in the menu of a table, a view, the Tables or Views group or a schema (or
`Space r e`, `:export`) exports the tables to files, one per table: see
[Export, from the explorer](export.md#from-the-explorer).

## Import a file

`I` on a table (or `Import from a file…` in its menu, or `:import`) puts the rows of a CSV, TSV
or JSON file into it, all of them or none: see [Import a file into a table](import.md).

## Show DDL

`D` on a table, view, materialised view, index, trigger, procedure or function (or its menu, or
`:ddl [schema.name]`) opens its `CREATE` statements in a read-only tab; `F` on a trigger shows its function's.

- On PostgreSQL the DDL is rebuilt from the catalog in one round trip, and its first line says
  so. It covers owned sequences, columns with their collations, defaults, identity and generated
  expressions, constraints, partitioning or inheritance, storage parameters, owner, indexes,
  triggers, row-level security and policies, comments and grants. Not included: rows, sequence
  values, rules, extended statistics, security labels. Every name is qualified.
- On MySQL it is the server's own `SHOW CREATE` text (see [MySQL](mysql.md#show-ddl)).
- On SQLite it is the `CREATE` text the file keeps, a table's followed by its indexes and
  triggers (see [SQLite](sqlite.md)).
- On SQL Server a view's, procedure's, function's or trigger's text is the one the server keeps;
  a table's is written from the catalogue, and its first lines say so (see
  [SQL Server](sqlserver.md)).
- The text can be moved in, searched and yanked; edits are refused. `o` opens it in a new
  console on the same connection, and `r` reads it again.
- Reading never waits on another session: when the object, or a table its definition reads, is
  locked, the tab says so and shows nothing.

Not supported: DDL of sequences and types.

## Names and SQL templates

On a table or a view, `Copy` and `SQL template` in the menu open these (each has keys too):

| Keys | What |
|---|---|
| `y y` | Copies the name as it is, without quotes |
| `y q` | Copies the name with its schema, quoted where SQL needs it (`shop."Order Items"`) |
| `y c` | Copies the columns as a list for SQL (on PostgreSQL `id, name, "Order Date"`) |
| `s s` | Writes a `SELECT` of every column into the editor |
| `s i` | Writes an `INSERT` into the editor, to fill in |
| `s u` | Writes an `UPDATE` into the editor, to fill in |
| `s d` | Writes a `DELETE` into the editor, to fill in |

Nothing is run. What you fill in is written `<…>` with the column's type, and the cursor goes to the
first one:

```sql
UPDATE shop.users
SET name = <text>,
    paid = <numeric(10,2)>
WHERE id = <integer>;
```

**The server refuses a statement that still has a `<…>` to fill in**, before anything of it runs: no
server reads a value that starts with `<`.

- An `UPDATE` and a `DELETE` always have a `WHERE`: the primary key's columns, or `<condition>` for
  a table without one.
- An `INSERT` leaves out the columns the server fills in itself: computed ones, identity,
  `AUTO_INCREMENT`, PostgreSQL's serials, SQL Server's `rowversion`. An `UPDATE` leaves out those
  that cannot be set.
- A view gets a `SELECT` only.
- On a read-only connection the templates are there too; running one that writes is refused as ever.

The statement goes below the one under the cursor when the open tab is a console, or a file from
disk, on the same connection and database. A statement there without its `;` gets one (on SQL Server
a `GO` line, as a run sends a whole batch), and one `u` takes everything out again. Otherwise it goes
into a new console: with another tab open, with none, and with a saved query, which is saved by
itself.

## Mouse

- A click on a row selects it. A click on its arrow (`▸`/`▾`) also opens or closes it, as `l`
  and `h` do: on a table that shows its [structure](#a-tables-structure) without opening a tab.
  The arrow under the pointer is highlighted.
- A double click on a row does what `Enter` does: a table opens in a tab, any other row opens
  or closes.
- A middle click on a table or view opens it in a new tab, as `T` does; on any other row it
  does nothing.
- The wheel scrolls the list without moving the selection.
- A click on a row kept at the top of a [long list](#long-lists) goes to it, also on its arrow,
  which opens and closes nothing there.
- A right click opens the row's menu.

## Layout

`Space b` hides or shows the explorer, and `Space <` / `Space >` (or a drag of its right border)
change its width; both are kept across restarts.
