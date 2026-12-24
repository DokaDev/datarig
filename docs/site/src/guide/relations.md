# Relations

A Relations tab draws a table and the tables one link away, in both directions: the tables it
references on the left, the tables that reference it on the right, each as a card, joined by
lines. It is read from the keys datarig already reads when it connects: opening the tab sends
nothing to the server, and `r` reads the keys again.

```text
{{#include ../screens/relations.txt}}
```

## Opening it

- `E` on a table, view or schema in the explorer, or the explorer menu's **Relations** item. On a
  schema, a list asks which of its tables to start from, the most linked first.
- `E` in the grid: the table tab's table, or the table a result's column is read from.
- In the editor (a console or a DDL tab), `Space e r` or the editor menu's **Relations of
  <table>** entry: the table under the cursor. A name counts after `FROM`, `JOIN`, `UPDATE`,
  `INTO`, `TABLE`, `USING` or `REFERENCES` (any part of it, quoted as the engine quotes), as its
  alias, or as the qualifier of a column (`o.id`). Anywhere else the entry is greyed with the
  reason (`no table here`, `WITH query`, `not a known table`, `several tables`), and choosing it
  says why in full. `q` in the tab goes back to the editor.
- `:relations [schema.table]` (or `:erd`). Without a name it takes the explorer's table or schema
  when the explorer has the focus, the table under the editor's cursor when the editor has it,
  else the table tab's table, else a list of the tab's schema.
- In a table's structure in the explorer, the **Referenced By** group lists every table that
  references it; `E` on one of them starts from that table (see
  [Schema explorer](explorer.md#a-tables-structure)).

The tab belongs to its connection and database. While the connection is not open, or its keys
are not read yet, the tab says so and which key reads them.

## Reading the cards and lines

The starting table has the double border (`╔═╗`), the focused card a heavy one (`┏━┓`). The
focused card's border is lit, and so is the border of every card related to it, which tells them
from the rest. Each row of a card is a column:

- `PK`, `FK` and `UQ` mark primary, foreign and unique key columns.
- The type follows the name when completion has read it for that schema; `bigint?` (or a lone
  `?`) means the column may be NULL.
- A foreign key the view draws no line for names its table after the column
  (`product_id → products`).
- `c` cycles the columns the cards show: every column, the keys only (the starting card still
  shows every column, and says "every column" on its bottom border), or the table names alone.
  The rows left out are counted (`… 3 more columns`).

### Counts

Each end of a line carries a count: how many rows of that end's table there are for one row of
the other end. `1` is one, `0..1` zero or one, `N` any number. In the screen above each `orders`
row has one `users` row, and each `users` row has `N` orders.

What decides the count at the referenced end:

- `1` when the server checks the link on write and every column of the foreign key is
  `NOT NULL`.
- `0..1` when a column of the key may be NULL (that row references nothing), or when the server
  does not check the link on every row (see below).
- `N` when the referenced columns hold no unique key of that table (MariaDB and older MySQL
  versions take such a key).

At the referencing end it is `0..1` when the foreign key's columns hold a unique key of their
own table (the primary key or another) and compare as the referenced columns do (the same
collation, or two deterministic collations on PostgreSQL, and types known to compare alike);
else `N`.

A grey count rests on a fact that was not read (whether a column may be NULL, a table's unique
keys, a collation, or how two different types compare): it is the weakest count the facts that were read allow, and may be wrong.

Lines that leave from the same row of the starting card share one stem and one label there. That
label is the lines' own when they agree, the focused line's when one is lit, else the most
general of them (`N` over `0..1` over `1`), which holds for each.

### Dashed lines and stubs

A dashed line is a link the server does not check on every row: not validated, not enforced,
disabled or not trusted. Its rows may reference a row that is gone.

A table a link names that the keys do not hold is a dashed card with only the columns the link
names. Its bottom border says why: "cannot see" (the server names it but you have no access),
"missing" (no such table) or "cannot see or missing" (the server cannot tell which).

### Notes

The line under the legend gives the first note on what the keys cannot tell, and `I` shows them
all: links from tables you cannot see are not known, dashed lines, grey counts, and rows written
while foreign key checks were off.

## Moving around

| Keys | What they do |
|---|---|
| `j` `k` | Next and previous card in the lane |
| `h` `l` | The lane on the left and on the right |
| `g g` `G` | First and last card of the lane |
| `Ctrl+D` `Ctrl+U` | Half a page down and up the lane |
| `Enter` | Start again from the focused table |
| `Backspace` `[` `]` | Back to the earlier start, forward to the later one |
| `c` | Columns shown: every column, keys only, table names |
| `t` | The focused table's rows in a table tab |
| `D` | The focused table's DDL in a DDL tab |
| `y` | Copy the focused line's join condition (`o.user_id = u.id`) |
| `i` | The focused line in full: its name, its columns and whether each may be NULL, the key it references, its state and counts |
| `I` | The notes on what the keys cannot tell |
| `/` `n` `N` | Search tables and columns, start at a hit, then at the next or previous hit |
| `<` `>` | Move the view left and right |
| `Space Space` | The focused card's menu |
| `e` | [Export](#export) |
| `r` | Read the keys again |
| `q` `Esc` | Back to the explorer |

Focus on a card lights it, its lines, the cards they reach and the key rows at both ends; the
line at the bottom of the tab says what the focused line is, its counts and how the server checks
it.

A soft wave of light runs along the lit lines the way the keys point: from a referencing table to
the table it references. A terminal of 256 colours, or a theme of the terminal's own colours,
shows a moving dash instead. Every few seconds a band of light also sweeps across the names of the
lit cards and rows, all together. Motion stops a minute after your last key or mouse event (a
sweep under way first ends), and `[ui] animations = "off"` keeps everything still (`"auto"`, the
default, keeps it still in a remote session).

With the mouse, a click on a card focuses it, a double click starts there, a right click opens
its menu, and the wheel moves the view (sideways too).

Everything lit, the moving light included, is drawn in the theme's `relations` colour. A
[theme file](themes.md#your-own-theme) can set it; one that does not lights the view in its
`accent_warm`.

The pointer lights things without moving the focus. Over a card, it lights that card's
relations as focus on it would: that card has the heavy border, the cards related to it a thin lit
one, and the focused card, unless it is one of them, a plain one. The line at the bottom still
describes the focused card, since the keys act on it. Over a line, or over a count beside a card,
it lights that relation alone, with the borders of the two cards it joins, and the line at the
bottom spells it out. Over a stretch that several lines share, it lights each of them and the line
at the bottom lists them.
Off the cards and lines, and after any key or a turn of the wheel, the focused card's relations
are lit again.

**Small terminals.** When the view is narrower than the cards, the cards drop their types first,
then shorten `… 8 more columns` to `+8`. Then the lanes share the width: the cards around the
start shorten their `→ table` notes to `→` (the focused card keeps the table's name, cut in the
middle when both ends fit, otherwise just shows `→`; on a narrow one, so do foreign keys that
would read the same, to show more of their own names), then the widest lanes give way, down to a
minimum (20 columns for a side lane, 24 for the starting table). Only when even that does not fit
does the view pan with the focus, and `‹` and `›` on the side borders show that there is more to
that side. Long names are cut in the middle, so their ends stay visible (`ledger_en…_comment`,
`ledger_en…decision`). `▲ 4 lines` and `▼ 4 lines` on the top and bottom borders count the lines
above and below the view.

## Notes per engine

| Engine | What is read | Tables you cannot see | How links are checked |
|---|---|---|---|
| PostgreSQL | Every table outside the system schemas, whatever your privileges | Every table is listed | Enforced, not validated (`NOT VALID`), or not enforced (PostgreSQL 18) |
| MySQL | The tables your account may see; of one you may read only some columns of, the links of those columns | Not listed: their links are not known, and a link to one is "cannot see or missing" | Checked on write |
| MariaDB | As MySQL | As MySQL | Checked on write |
| SQLite | Every table of the file | Every table is listed | Checked on write, or declared when the connection has `foreign_keys` off |
| SQL Server | The tables your login may see | Not listed: their links are not known; a link to one is "cannot see" | Enforced, disabled (`NOCHECK`), or not trusted (`WITH NOCHECK`) |

**Checked on write.** MySQL and MariaDB check a foreign key on each write of a session with
`foreign_key_checks` on, and SQLite on a connection with `foreign_keys` on. Rows written while
the checks were off are not checked again, so a line can still be drawn solid with `1` over rows
whose parent is gone; the notes say so once.

**SQLite's `foreign_keys`** is a setting of each connection, not of the file. datarig turns it on
for every session (see [SQLite](sqlite.md)), so links read as checked on write; with it turned
off (Startup SQL), links read as declared and count `0..1`. Another program's connection may
still write with it off.

MySQL and MariaDB tables of an engine that drops `REFERENCES` (MyISAM, Aria) have no links.

## Export

`e` exports the links as Mermaid, Markdown with Mermaid or D2, to a new file or the clipboard:
the focused table and its neighbours, its schema or every schema. See
[Export the relations](export.md#export-the-relations).

## Going to a row through a foreign key

From a cell in the grid, `g d` opens the row the cell's foreign key references and `g r` the rows
that reference the row, on the same keys. See
[Go to a table through a foreign key](results.md#go-to-a-table-through-a-foreign-key).
