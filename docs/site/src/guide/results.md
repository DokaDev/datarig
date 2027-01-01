# Results grid

A run's results open in the results pane below the editor. Each row result gets a result tab
of its own, numbered as its statement is in Messages (`Result 3`), before the Plan, Chart and
Messages tabs (Messages holds each statement's outcome). On SQL Server each result set of a batch
is a row result, and on MySQL and MariaDB each one of a `CALL`: `Result 1.2` is the second set of
statement 1 ([SQL Server](sqlserver.md), [MySQL](mysql.md)). While
the shown result has pending changes, a Changes tab follows the result tabs (see
[The Changes tab](editing.md#the-changes-tab)). In the results pane `H` and `L` move between the
tabs; `Space r [` and `Space r ]` do it from anywhere.

```text
{{#include ../screens/grid-keys.txt}}
```

## Pages

The grid shows one page at a time (`page_size`, 500 rows by default): `n` (or `]`) and `[` move to the
next and previous page. By default nothing stays open on the server between pages: the first
page ends its transaction, and the next page runs the statement again when it is safe to repeat
(said each time); otherwise you see the first page and why. An environment can keep the cursor
open instead; see [Paging and locks](environments.md#paging-and-locks), also for a `SELECT` of a
function that changes rows, which runs only for the rows read.

The rows already fetched stay in a bounded memory window and spill to a private temporary file
past it. `#` counts every row on demand (it runs a count query), with a label that says whether
the count matches the pages you saw.

A count has a time limit (30 seconds by default) and, when it stops, says the number of rows is
not known, never 0. On a filtered table tab `#` also offers the planner's estimate. See
[Estimate or exact count](filtering.md#estimate-or-exact-count).

## Moving around

- `h` `j` `k` `l` or the arrows move the cell; `0` and `$` go to the first and last column,
  `gg` and `G` to the first and last row of the page, `Ctrl+D` / `Ctrl+U` scroll half a
  screen.
- The wheel scrolls the rows, three a notch. A trackpad's sideways swipe, a tilting wheel or
  Shift with the wheel scrolls sideways by character, four a step: the columns at the edges show
  the part that fits, and the headers scroll with the rows. A value longer than a column's 40
  characters is cut with `…`. The selected cell stays where it is until a key or a click moves
  it; then the view moves just enough to show that cell whole.
- `Enter` shows the cell's value whole in the cell viewer.
- The cursor's row is tinted (its number in the accent), its cell more strongly, and so is its
  column's header (a selected range tints its columns' headers instead). A new row keeps its
  own tint and shows the cursor by its number. On the `terminal` theme the row keeps your terminal's background: the row's
  number and the underlined header show where the cursor is.
- `v` selects a range of cells, `V` whole rows, `Ctrl+A` every cell of the page; the mouse
  selects too. The selection is one tinted block, the separators between its columns included.
  The rows of a range of cells or of whole rows take the row tint and a tinted number; the
  selected columns' headers are tinted too (whole columns tint their headers and cells, not the
  row numbers). The theme tokens `grid_cursor_row` and `grid_cursor_header` set the tints.
- While a selection is there and the grid has the focus, the status line sums it up (a fresh
  message comes first; in a narrow window the least and greatest values, then NULL, then the
  average, are left out): its size,
  then for numbers (every selected column an integer, decimal or floating-point one) the sum,
  average, least and greatest value, else how many distinct values; and how many are NULL, as in
  `5 rows × 1 column · sum 1,013.00 · avg 253.25 · min 0.25 · max 1,000 · NULL 1`. Integers and
  decimals add up exactly. The values are those the grid shows, a pending change over the value
  read, as a copy takes them; a cell with no value yet (a pending DEFAULT) is counted apart, new
  rows are left out, and whole columns say "fetched rows only" when the server has more. The
  rows are read in the background (a big selection says "summing…" at first), so keys never
  wait for it. A selection that grows at its end (whole columns while every row is fetched, or
  a range extended downwards) keeps its figures: only the new rows are read and added, and the
  figures so far stay on the line, marked "summing…", until they are. Distinct values are
  counted up to 100,000.
- `z` (or `Space z`) zooms the results pane to the whole workspace and back; `+` and `-` make it
  taller or shorter. `Esc` or `q` goes back to the editor.

## Moving columns

| Key | Moves |
|---|---|
| `<` / `>` (`Space r <` / `Space r >`) | the cursor's column one place left or right |
| `g <` / `g >` | it to the front or to the end |
| `Space r R` | every column back to the query's order |

With the mouse, drag over the headers of the columns to select them (on a console's result a click
selects one), then drag one of the selected headers: a line shows where the columns go in when you
let go. Past the edge of the grid the view scrolls. `Esc`, or letting go outside the results, leaves
them where they are. A drag from a header that is not selected selects, as before. The grid's menu
(right click) has the same moves under "Move column", and the popup of a table tab's header has a
line that brings the query's order back once a column was moved.

With whole columns selected they move together and stay selected; any other selection is dropped.
A [hidden column](filtering.md#hidden-columns) is stepped over. The cursor stays on the column it
moves.

Moving is a view only: nothing runs, and the statement, its rows and what an edit writes stay as
they are. A pending change stays with its column, and a paste waiting while the columns move is
cancelled.

- What follows the cells on screen takes the order shown: the movement keys, a selection, copies
  and pastes, `/`, the first cell of a new row, the inspector's Row tab, an export of the selection.
- What is about the whole result or table keeps the query's order: an [export](export.md) of the
  result (the dialog says so once a column was moved), the columns popup, Advanced, the chart.
- A table tab keeps its order: over a sort, a filter or a refresh, and across a restart. Each tab
  of a table has its own; the last change in any of them is what a new tab of the table starts
  from, and a copy of a tab starts from the tab it copies. The order is kept by name: a column
  added to the table goes right after the one before it, and one that was renamed counts as added.
  A table of more than 1000 columns keeps its order for the session only.
- A console's result keeps its order as long as the result is there; its statement run again shows
  the query's order.

## Colours of values

Values are coloured by the type of their column, so that the kinds of a wide result are told
apart at a glance:

| Kind | Types |
|---|---|
| Numbers | integers, decimals, floating-point numbers, money |
| Dates and times | dates, times, timestamps, intervals |
| Booleans | booleans, SQL Server's `bit`, and the 0 and 1 of a MySQL or MariaDB `BOOL` column (a signed `TINYINT(1)`; any other number in it is a number) |
| Structured | JSON, XML, arrays, binary data, bit strings, UUIDs |

- Text keeps the normal colour, and so does a value whose type does not say its kind: a
  `sql_variant` of SQL Server, a range, an enum, and a `UUID` or `INET6` of MariaDB, which the
  server sends as text. A PostgreSQL domain is coloured as the type it is based on.
- SQLite types each value rather than the column, so each one is coloured by what it is: text
  in an `INTEGER` column stays text. Text in a column declared `DATE…` or `TIME…` is a date, 0 and
  1 in one declared `BOOL…` are booleans, and text in one declared `JSON…` or `UUID…` is
  structured.
- NULL, the values of a foreign key column and cells you changed keep their own look: a pending
  change is never drawn in the colour of its type.
- The colour is an addition: numbers are still aligned right, and the type is under each
  column's name. A [peek](#peek-at-the-rows-k) and the Row tab of [the inspector](#the-inspector)
  use the same colours.
- On the `terminal` theme numbers, dates and booleans share one colour of your terminal's
  palette, and structured values are dim. The other colours mean something else in a cell there.

`:set grid.cell_colors=off` (or the settings screen, `Space ,`) draws every value in the normal
colour. A [theme file](../reference/theme-files.md) sets the colours with `cell_number`,
`cell_date`, `cell_bool` and `cell_structured`.

## Search

`/` searches forward and `?` backward: a prompt under the grid, the cursor on the first matching
cell as you type, `Enter` to search. Then `n` and `N` go from match to match, across pages and
around the ends with a warning, and `Esc` ends the search (`n` is the next page again; `]` is
the next page all along). `:noh` ends it too.

The search covers every row already fetched (the spilled ones too), each cell's full value as
the server sent it, not the cut the grid shows. NULL never matches, and nothing is fetched or
run again for it: when the server has more rows, the line under the grid says so. New rows
(pending inserts) are not rows of the result yet and are not searched; the line says so while
the result has some. Patterns are
the editor's (Rust regular expressions, case sensitive unless they start with `(?i)`); matching
cells are tinted.

```text
{{#include ../screens/grid-search.txt}}
```

## Filter and sort a table tab

A table tab (opened from the explorer) reads its table with a `WHERE` condition and an
`ORDER BY` run on the server, and a `LIMIT` its pages stop at. The query bar on top of its rows
says what is applied, and a click on a condition, the order, the columns or the rows opens a
small popup to change that part (the limit is typed in the bar itself); a click on a column's
header, or `F`, opens that column's popup (its conditions, values and sort).
`s` and `S` sort by the cursor's column, `=` and `!` keep or exclude the value of its cell, `C`
hides the column, and `f` opens Advanced, the filter dialog with every part at once. See
[Filtering and sorting a table](filtering.md).

## Two tabs of one table

`Enter` on a table in the explorer goes to its tab when one is open; with several tabs of that
table, to the one used most recently. `T` on a table or view in the explorer ("Open in new tab" in
its menu, or a middle click on its row) always opens a new tab of it, reading every row.
`Space t d` ("Duplicate tab" in the tab menu, or `:tabduplicate`) copies the active table tab
into a new tab right after it: the filter, order and limit as applied (not what is typed and not
applied yet) and the results pane's layout. The copy reads its rows again; its pages, cursor,
selection, search, peek, pending changes and session are its own. Only a table tab is
duplicated: on another tab the menu entry is dimmed and the key says why.

The second and later tabs of one table on one connection and database are titled `orders (2)`,
`orders (3)` in the order they opened, before the filter mark, and the number is never cut. When
one closes, the ones after it are numbered again. Each tab keeps its own filter, order, limit,
[hidden columns](filtering.md#hidden-columns) and choice of reading invisible columns (MySQL,
MariaDB: `Space r u`), also across a restart: a change in one tab never changes another. A new
tab of a table starts from the last choice made in any tab of it; a copy starts from the tab it
copies.

When changes [applied](editing.md#after-an-apply) in one tab are in the table (committed), each
other open tab of that table on the same connection and database says `changed in tab 2 · Ctrl+E
reads again` at the end of its query bar, in the warning colour; where the bar is narrow the
key's words go first, before any condition is shortened, and the hint line at the bottom
starts with `Ctrl+E read again` while the tab is marked. Its rows are not read again until you run it (`Ctrl+E`), which clears
the notice. A later Apply in another tab puts its own number there. The tab that applied, a tab
of the table in another database, and changes made in a console or by another client are not
marked, and the notice is not kept across a restart.

## Go to a table through a foreign key

From a cell, `g d` opens the row the cell's foreign key references, and `g r` the rows that
reference the cursor's row, each in a table tab whose filter is set to the key: every column of
the key equal to this row's value of the matching column, in the key's order (a key of two
columns gives `a = 1 AND b = 2`). The filter is written as `=` writes one, so the query bar shows
it and it can be changed or undone like any other. When several keys go through the cell (`g d`)
or reference the row's table (`g r`), a list asks which; `g r` lists each referencing table with
its key and columns, and the columns referenced may be a unique key other than the primary key.
The grid's menu (a right click on a cell) has both entries while the row has a key that way, after
the [peek](#peek-at-the-rows-k).

A table tab of the same table with exactly that filter is used again and run again (of several,
the one used most recently); any other tab, of that table or not, is never changed. The keys are the ones datarig read when it connected
(the same as the Relations tab's, `E`); a partition's row follows its
partitioned table's keys, and a key to a partition opens the partitioned table. When the new tab
has no row, its status line says so: for `g d`, the row the key points to was not found (the key
was not checked when the row was written: a `NOT VALID` or `NOCHECK` key, MySQL's
`FOREIGN_KEY_CHECKS=0`, SQLite without `foreign_keys`), for `g r`, no row references this one.

Nothing opens, and the status line says why, when:

- a column of the key is NULL in the row (it references nothing), is not in the result or is in it
  twice, or its value is not shown as stored (as for `=`);
- the row is new, or a column of the key has a change not saved;
- the cell's column comes from no table datarig knows (an expression, or see SQL Server below);
- the keys are not read yet, could not be read, or another session's schema change not committed
  yet held them;
- the key references a table you cannot see, or one that does not exist, or names columns its
  table does not have;
- a column of the key may compare otherwise than the column it references. The database checks the
  key its own way, mostly the referenced column's; a filter compares as the column it is on does,
  and could miss rows or show others. That is so for `g r` with another collation, and either way
  with another type: for example `char` and `text`, `float4` and `float8` or `date` and `timestamp`
  on PostgreSQL, two `ENUM`s with their values in another order or two `DECIMAL`s of other scales
  on MySQL and MariaDB, another type affinity on SQLite. Types that compare alike are followed:
  `text` and `varchar`, integers of any size on PostgreSQL, `VARCHAR`s of any length. Some pairs
  are followed one way only: a `text` column that references a `char` one has `g d` but not `g r`.
  SQL Server takes a key only between columns of one type.
  On PostgreSQL, two different deterministic collations agree on equality, so `g r` can follow
  that key. If the collations differ and either is nondeterministic, `g r` still refuses.
  On a `name` column with another collation than its own `"C"` the value is written as a `text`
  (the server cannot choose between the two collations otherwise). The way that would filter such a
  column is refused when its collation is nondeterministic, or when the row's value is a `varchar`,
  which the key cuts to the length of a `name` and a filter does not.

On a table tab the row's table is the tab's own. On a query's result it is the table each column
comes from, as the server says it: PostgreSQL, MySQL, MariaDB and SQLite say it for each column of
any statement. SQL Server says it only for a statement that reads one table, so from a join `g d`
and `g r` say that the column's table is not known. MySQL and MariaDB cannot tell a table that does
not exist from one you may not see, and say "does not exist or you cannot see it"; on PostgreSQL
every table is among the keys, so a table you may not read opens and the server refuses the read.
On SQLite a value is compared as the kind it is stored as (a blob as bytes, text as text).

### Peek at the rows: K

`K` on a cell shows, without opening a tab, the rows `g d` or `g r` would open: right below the
cursor's row, across the whole results pane, under a line with the table, the filter and how many
rows. On a cell of a foreign key column it shows the row the key references; on any other cell of
a row that other rows reference, the rows that reference it (a list asks which key when several
qualify, as for `g d` and `g r`). It reads at most 100 rows and says when there are more.

The values of a foreign key column are drawn in the theme's link colour (`link` in a theme file;
NULL keeps its own look), in the grid and in the peek. Where the cursor's value is itself a key
`K` follows, it is underlined in that colour: a foreign key's value, or a column of the key other
rows reference (the primary key or a unique key; each column of a key of several, and the columns
of each key when other rows reference the row through more than one). Any other value of such a
row is plain data and is not underlined, but `K` still peeks from it. Wherever `K` acts on the
cursor's cell, either way, the peek is offered in three more places:

- the hint line starts with it and names the table (`K peek at users`), or says how many tables
  there are to pick from (`K peek at 2 tables`). With changes pending, the keys that apply and undo
  them come before it, and while a search is on, the search's own keys;
- the grid's menu (a right click on the cell, or `Space Space`) starts with it;
- Ctrl+click on the cell opens it. Where `K` shows nothing, Ctrl+click only selects the cell.

Ctrl+click needs a terminal that passes it on to programs. Alacritty, Ghostty, GNOME Terminal,
kitty, Konsole, WezTerm and Windows Terminal do, and so does tmux. iTerm2 opens its own menu
instead, until "^-Click reported to apps, does not open menu" is on in its Pointer settings. On
macOS, Apple's Terminal and the terminal of VS Code may open a menu of their own too. There, use
`K` or the grid's menu.

While it is open the peek has the keys: the moves move in its rows, `Enter` views a cell, `y` and
`Y` copy a cell or a row, `g d` or `g r` open its rows in a table tab, `r` reads them again, and
`Esc` or `q` close it (the outer rows scroll back to where they were). Its cells answer a copy and
the pointer as the grid's do, and the inspector shows its row. It is read only and one level
deep: a key that changes a row, or `K` again, says how to open it in a tab instead. The leader keys
and the command line copy its cell as TSV (`Space r y t`, `:copy tsv selection`) and say so for any
other copy; what acts on the outer rows (their filter, sort, columns, pages, export or changes, the
action menu) says to close the peek first. A right click in the peek opens a menu for the row there:
view or copy it, open the peek's rows in a tab, read them again, close the peek. A right click on the
results outside of it closes it and opens the outer grid's menu. It also closes when the focus leaves
the grid, another tab is shown, the outer rows change, or the results pane no longer has room for it.

The rows are read on the tab's own session, as a count is, never as a run: the tab's result and its
pages stay as they are, and inside the tab's transaction the peek sees its changes. The read goes
through the checks of a run (read-only rules, statements that ask first) and of a table tab's
filter, and reads the rows in the order of the table's primary key, else of its shortest unique key
of NOT NULL columns, so the first 100 are the same each time (a table with neither: in the server's
order). On PostgreSQL, MySQL, MariaDB and SQL Server it waits at most 2 seconds for a row another
session is changing: it then says Locked, and `r` reads it again. On SQLite it waits for a file
another connection has locked as long as the tab's session does (the profile's lock wait limit, else
a quarter of a second), then says in the peek why it read nothing; `r` reads it again. Nothing
opens, and the status line says why, for every reason `g d` and `g r` give, while the tab runs, when
the results pane has too little room for it (`g d` or `g r` still open a tab), and when the session
cannot read it now:

- SQL Server, while a transaction is open (a read of its own could roll it back): commit or roll
  back first, or open the rows in a tab.

On MySQL, MariaDB, SQL Server and SQLite the tab's session cannot read beside a result it still
holds (`paging = "hold"`, pages still being read, and on SQL Server and SQLite any result they hold
and datarig reads to its end). The peek then reads on a session of its own (on SQLite a second
connection to the same file), opened as the tab's is (the profile's session settings and checks,
the tab's database) and closed with the answer, and its title says "read on a session of its own".
It does not where that session could show the rows otherwise, and says why:

- inside a transaction: it would not see the transaction's changes;
- MySQL and MariaDB: when the tab's session has not said its time zone and character set, and when
  the new session reads values in another time zone or character set than the tab's (after a `SET`
  in the tab, for example);
- SQL Server: when a statement of the tab changed, or may have changed, its `TEXTSIZE`, which cuts
  long values (its language and date format do not change how values are shown), or turned
  `IMPLICIT_TRANSACTIONS` on, under which a read opens a transaction.

SQLite needs nothing more: no setting of a connection changes how values are shown, and the second
connection sees what the tab's sees outside its transaction (datarig opens only a database file,
never one in memory, and attaches none).

## The inspector

`i` shows or hides the inspector next to the grid; `I` switches between its Row and Cell tabs.
It starts on the Row tab, and the tab you pick stays for the session. JSON values are
pretty-printed.

- The Row tab follows the grid's column: it highlights that column and scrolls to it.
- After a click on the inspector, `j` and `k` (or a click on another column) move the grid's
  cell there, the grid scrolling sideways to it; `Enter` or a double-click shows the value
  whole.
- `detail_view = "statusbar"` (or `:set detail_view=statusbar`) shows a preview of the cell in
  the status bar instead of the panel.

```text
{{#include ../screens/inspector.txt}}
```

## Copy

`y` copies the cell (a selected range) and `Y` the row (the selected rows), as TSV unless
`copy_format` says otherwise. The
`Space r y` group copies the selection, and `Space r a` every fetched row, as:

TSV with or without headers, CSV, JSON, indented JSON, Markdown, HTML, XML, an SQL `IN` list,
or SQL `INSERT`/`UPDATE` statements (only when the target table is certain). `:copy <format>`
does the same from the command line (for example `:copy csv all`).

- Copies go to the system clipboard, or through OSC 52 over SSH (`clipboard`: `auto`,
  `system` or `osc52`; `osc52_max_bytes` is the longest copy sent through OSC 52).
- The status bar names the format: `Copied 5 rows as CSV (OSC 52)`.
- The copied cells, in the grid or in a [peek](#peek-at-the-rows-k), flash briefly and fade back
  (with the terminal's own colours the flash goes off at once); `[ui] yank_flash = "off"` turns that off.

### The format of y and Y

`copy_format` is the format `y` and `Y` copy in: `tsv` (the default), `csv`, `json`,
`json_pretty`, `markdown`, `html`, `xml` or `insert`, the same names as `:copy`. Set it in the
settings screen, with `:set copy_format=csv`, or from the grid: `Space r y d` (or the menu's
"Default format for y and Y") lists the formats with the current one marked, and picking one
makes it the default. The `Space r y` group and the menu's copy formats mark the one `y` and `Y`
use.

- One cell without a selection is always copied as its value, whatever the format.
- `insert` writes SQL `INSERT` statements only when the rows are certainly of one table (the
  same rule as Copy as SQL INSERT). Otherwise `y` and `Y` copy TSV and the status bar says why.
- `g p` and `p` paste the cells `y` and `Y` copied, value for value, whatever format the
  clipboard got.

### Column names in copies

`copy_header` says whether a copy starts with a row of column names:

- `auto` (the default): when more than one row is copied. `y` on one cell, `Y` on one row and a
  selection inside one row copy no header; a selection of two or more rows, or whole columns,
  starts with one.
- `on`: always, even for one cell.
- `off`: never.

It applies to TSV copies from `y` and `Y`. A CSV copy always starts with the column names
unless `copy_header = "off"`. Copy as TSV without or with headers ignores the setting, and JSON,
Markdown, HTML, XML and the SQL formats are written the same way whatever it says.

To write a result to a file instead, see [Export](export.md). To draw it, see
[Charts](charts.md).

## Editing

A result of one table can be edited in the grid: `e` edits a cell, `o` and `O` add rows, `D`
marks rows to be deleted, and the changes stay pending until you apply them. After the first
edit key that gets as far as the table, the result tab strip says whether the rows can be edited
(`editable · shop.users · key id`) or why not (`read-only · <reason>`; a reason about the
connection, such as a read-only environment, is said by the key only), then how many changes are
pending (`3 pending`) and, after an Apply, `applied · re-run to refresh`. See [Editing
data](editing.md).

## Transactions in the results

Results read inside an open transaction are labelled uncommitted. The tab bar and the status
bar show an open transaction, an aborted one, and "rollback required"; see
[Manual commit](manual-commit.md).
