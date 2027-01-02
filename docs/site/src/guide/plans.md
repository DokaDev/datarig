# Query plans (EXPLAIN)

datarig shows a statement's query plan as a tree and as several other views. It works on
PostgreSQL, on MySQL 8.0.16 and later, on MariaDB, on SQLite (its steps only, without
`ANALYZE`) and on SQL Server.

## Getting a plan

| Keys | Command | PostgreSQL | MySQL | MariaDB | SQLite | SQL Server |
|---|---|---|---|---|---|---|
| `Space e x` | `:explain` | `EXPLAIN (FORMAT JSON)` | `EXPLAIN FORMAT=TREE` | `EXPLAIN FORMAT=JSON` | `EXPLAIN QUERY PLAN` | `SET SHOWPLAN_XML ON` around it |
| `Space e a` | `:explain analyze` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` | `EXPLAIN ANALYZE FORMAT=TREE` (8.0.18 and later) | `ANALYZE FORMAT=JSON` | refused | `SET STATISTICS XML ON` around it |

Both work on the statement under the cursor, through the same checks as any run. An
`EXPLAIN (FORMAT JSON …)` on PostgreSQL, an `EXPLAIN ANALYZE` or `EXPLAIN FORMAT=TREE` on
MySQL, or an `ANALYZE FORMAT=JSON` on MariaDB, that you type yourself shows as a plan the same
way. Asking for the plan of a statement that is a plan request already (an `EXPLAIN`, or MariaDB's
`ANALYZE <statement>`) sends nothing, and says which key runs it.

A MySQL connection may reach a MariaDB server, and the reverse, and the two are asked for a plan
in different ways. So on these connections a plan asked for before the tab's own session is open
waits for it, and is then asked as that server gives it. Nothing is sent while it waits, and
`Ctrl+C` cancels it.

### `ANALYZE` runs the statement

- **PostgreSQL**: a write under `ANALYZE` is rolled back, and a read-only profile refuses it.
- **MySQL**: a write runs in a transaction of its own that is rolled back (inside your open
  transaction, under a savepoint rolled back to). A read-only profile refuses it for a write or
  a call of a function that is not built in. What a rollback cannot undo is not run:
  `EXPLAIN ANALYZE` of a write that names a table of another engine than InnoDB (MyISAM,
  MEMORY, …; NDB is fine), a view, or a table with triggers is refused, saying which; so is one
  whose table's triggers your account cannot see (without the `TRIGGER` privilege every
  `EXPLAIN ANALYZE` of a write is refused, and `EXPLAIN` without `ANALYZE` still shows the
  plan), or where that is not sure: `TRIGGER` comes from a grant on the database, and another
  grant fits the database too or a role is active; or the grants changed since the tab
  connected. `TRIGGER` on the table itself is always enough. A call of a function that is not built in asks first.
- **MariaDB**: `ANALYZE FORMAT=JSON` is undone and checked as MySQL's `EXPLAIN ANALYZE` is, with
  the same refusals. So is an `ANALYZE <statement>` you type yourself (`ANALYZE UPDATE …`, with
  or without `FORMAT=JSON`): its writes are rolled back, and the tab says so. `ANALYZE TABLE`
  is not affected.
- **SQL Server**: the statement runs inside a transaction of its own that is rolled back (inside
  your open transaction, rolled back to a savepoint). Only one `SELECT`, `INSERT`, `UPDATE`,
  `DELETE` or `MERGE` that reads or writes rows is measured: DDL (`SELECT … INTO` too), a
  procedure, a batch of several statements and a transaction or session statement are refused,
  nothing sent. A write is refused, saying which, when it names a table with a trigger that is
  on (or a table one of its cascading foreign keys reaches has one: a trigger may commit, or act
  outside the transaction), a view, an inline function or a synonym, or another database's
  table; so is every measured write of an account that cannot see the whole catalogue (without
  `VIEW DEFINITION` on the database a trigger could be missed). As on the other engines, an identity value or a sequence number a measured write took
  is not given back.

### A text `EXPLAIN` you ran

A text `EXPLAIN` stays rows, with a line under them. `P` in the results (or `Space e p`)
plans that same statement again as a plan: with `FORMAT JSON` on PostgreSQL, keeping its other
options; with `EXPLAIN FORMAT=TREE` (never with `ANALYZE`) on MySQL. It never happens by itself.

- It goes without a question only when the wrapped statement is a plain `SELECT` the app would
  also run again for a next page (the same allowlist, its server check included: no view, no
  user operator or overloaded name). Like that allowlist it trusts functions to be labelled
  honestly, so a function wrongly declared `IMMUTABLE` or `STABLE` can still run while the
  statement is planned.
- Anything else asks first, saying what runs again (`ANALYZE` runs the statement, rolled back;
  an `EXECUTE`'s parameters or what a view hides are evaluated to plan it, not rolled back) and
  showing the whole statement it sends.
- It is refused when the tab ran other statements since, when the result came with other
  statements, or when the tab's connection, database or session changed.
- On MySQL, `INTO @v`, `FOR CONNECTION`, an `EXPLAIN` of a table and an executable comment are
  refused.

## Reading the plan

The Plan tab shows the plan as a tree with each node's estimated and actual rows (and loops),
its self and total time, a bar of its share of the whole coloured by heat, and its buffers.

- Nodes that take a fifth of the time or more are marked hot.
- An estimate ten times off or more is marked with how far and which way. Fewer rows than
  estimated under a `LIMIT`, or on the inner side of a semi or anti join, is no misestimate:
  the node was stopped early.
- Without `ANALYZE` the numbers are the planner's estimated costs, and the tab says so.
- `Enter` shows the selected node's detail: conditions, filters and the rows they removed,
  buffers, workers, loops, output. `h` and `l` close and open its children.

```text
{{#include ../screens/plan-tree-postgres.txt}}
```

### Views

`v` and `V` cycle the views; the digits pick one.

| Key | View |
|---|---|
| `1` | The tree |
| `2` | Summary cards (the slowest node and its share, the worst row estimate, disk reads and the cache hit ratio, planning and execution time) above a compact tree |
| `3` | An icicle (each node as wide as its share of its parent's time) |
| `4` | A flame graph |
| `5` | A timeline: each node's time to its first and its last row, per loop (needs `ANALYZE`; else the estimated startup and total cost, said so) |
| `6` | The row flow: the rows each node passes up as a band, thick by their number, with the rows its filters removed |
| `7` | A treemap (area = each node's own time) |
| `8` | A box diagram (boxes joined by lines; `<` and `>` and the wheel move around a large plan) |
| `9` | Raw: the plan as PostgreSQL's text `EXPLAIN` writes it (written from the JSON, nothing run again), or MySQL's own text |

The summary view (`2`) of a PostgreSQL plan:

```text
{{#include ../screens/plan-summary-postgres.txt}}
```

`y` copies the plan as the raw view shows it, `Y` as the server sent it (its JSON, or its
text). Large plans stay readable and fast: names are cut, layouts are bounded, and only what is
on screen is drawn.

### On MySQL

The plan is the server's tree. The raw view and both copies are the server's text as it came;
there are no buffers and no planning or execution time (the measured total is shown), and a
node the server gives no cost (a sort, a subquery's head) shows its children's together marked
`≈`, never as a number of the server's.

```text
{{#include ../screens/plan-tree-mysql.txt}}
```

### On MariaDB

A MariaDB plan gives a row estimate only for a read of one table.

## SQLite

SQLite's `EXPLAIN QUERY PLAN` never runs the statement, and lists its steps (`SCAN t`,
`SEARCH t USING INDEX …`, `USE TEMP B-TREE FOR ORDER BY`) without a cost, a row estimate or a
time. datarig shows them as one tree under `QUERY PLAN`, the way the `sqlite3` shell draws
them; the Raw view and a copy give that text. With no numbers to weigh the steps by, the plan is
shown in Tree, Boxes and Raw only, and the line of views says "steps only". An
`EXPLAIN QUERY PLAN` you type shows as a plan the same way. SQLite measures nothing, so the plan
with `ANALYZE` is refused, and a filtered table offers no row estimate (the exact count works).

## SQL Server

The plan is SQL Server's XML showplan. datarig turns the option on in a batch of its own, sends
the statement's batch, and turns the option off again whatever the statement came to; a session
where that fails is closed. With `SET SHOWPLAN_XML` the server plans the batch and runs none of
it. A batch with a statement that would take effect even so (a `SET` of an option, a `USE`) is
refused: the plan is asked of `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `DECLARE`,
`SET @variable` and `EXEC` statements. A batch of several statements shows the first plan.

Each node is an operator as the server names it, its logical operation after it when that says
more (`Hash Match (Inner Join)`), with what it reads (the table, its index and its alias), its
estimated rows per execution, its subtree's cost and its conditions (seek keys, predicates,
residuals). A measured plan sums each node's rows and executions over the threads that ran it
(an operator of a parallel part that runs once runs once on every thread, and counts once),
and takes the longest thread's time: in row mode an operator's time covers its children, in
batch mode only its own. The statement's compile time is the planning time, its elapsed time
the execution time. Warnings, missing indexes and the parameters the plan was compiled for are
listed after the tree. The Raw view writes the plan as text; `Y` copies the XML as the server
sent it.

A filtered table's row estimate is the root's estimate of the plan of the rows' statement,
planned and never run (a limit, `OFFSET … FETCH`, counts), with the same checks as the other
engines: only while no transaction is open in the tab, and never for a filter that calls a
function of your own.

## Not supported

- Comparing two plans of a statement (before and after a change).
