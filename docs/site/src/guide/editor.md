# SQL editor

Each console and table tab has a SQL editor with vim keys, syntax highlighting, completion and
a formatter you run yourself. The statement under the cursor is marked in the gutter.

```text
{{#include ../screens/editor.txt}}
```

## Vim keys

The editor has vim keys only. `i` starts typing and `Esc` stops; the status bar says so. What
is implemented, all with counts:

- **Normal mode**: the usual motions (`w` `b` `e`, `0` `^` `$`, `gg` `G`, `f` `t` `;`, `%`,
  `{` `}`, `H` `M` `L`, …), the operators `d` `c` `y`, `gu` `gU` `g~` and `>` `<` with any
  motion or text object (`iw` `aw`, `i(` `a(`, `i"`, `ip`, …), doubled for lines (`dd`, `yy`),
  `x` `s` `D` `C` `p` `P` `r` `J` `~`, `u` and `Ctrl+R`, and `.` repeating the last change.
  One command is one undo step.
- **Visual mode** by character (`v`), by line (`V`) and by block (`Ctrl+V`). The block works
  in screen columns, so wide characters line up, and `I`/`A` type on every line of the block.
- **Insert mode** keeps the usual editing keys, plus `Ctrl+W`, `Ctrl+U` and `Ctrl+R` with a
  register. `Enter` keeps the line's indent. `Tab` types 4 spaces, and `Backspace` after spaces
  deletes back to the tab stop in one press, as Vim with `softtabstop=4` does
  (`[editor] soft_tab_backspace = "off"` always deletes one character).
- **Registers** as in Vim (`"a`-`"z`, `"0`, the `"1`-`"9` delete ring, `"-`, `"_`, `".`, `"/`,
  `"+`/`"*`). As with `clipboard=unnamedplus`, every yank, delete or change without a register
  also goes to the system clipboard, or through OSC 52 over SSH; `[editor] clipboard = "off"`
  keeps them in the editor. `"+p` reads the system clipboard only when you type it.
- **Search** with `/` and `?` (a prompt on the editor's last line; the cursor shows the match as
  you type), `n` `N`, `*` `#`, `g*` `g#`, also after an operator (`d/from`). Matches on screen
  stay highlighted until `:noh`. Patterns are
  [Rust regular expressions](https://docs.rs/regex/latest/regex/#syntax), not Vim's: case
  sensitive unless the pattern starts with `(?i)`, `\b` for a word boundary, and a match never
  spans two lines.
- **Marks**: `m{a-z}`, `'a` and `` `a ``, `''`, `'<` `'>` and `'.`. Marks follow their lines
  through edits and come back on undo.
- **Comments**: `gc` comments lines out with `-- ` or back in, as Neovim does (`gcc`,
  `gc{motion}`, `gc` in Visual mode; also `Space e c`).
- **Auto-pairs** are off by default, as in Vim. `[editor] auto_pairs = "on"` (or
  `:set editor.auto_pairs=on`) makes brackets and quotes put their closing character after the
  cursor (not inside strings or comments, not before a word, never for a paste).
- A paste from the terminal goes in at the cursor in every mode.
- Commands keep working with a Korean (2-set) input source: the jamo are read as the QWERTY
  keys they sit on.

The complete list, with every key's exact behaviour, is in the
[keybindings reference](../reference/keybindings.md). Not supported: macros (their keys
are reserved), `gv`, and Ex commands other than line numbers, `:s` and `:format` (such as delete and
global).

## Ex commands

On the `:` line the editor takes:

- A line range alone goes to its last line: `:12`, `:$`, `:'a`, `:+3`.
- `:[range]s/pattern/replacement/[flags]` replaces in the range (the cursor's line without
  one), as one undo step, for example `:%s/old/new/g` or `:'<,'>s/^/-- /`. The pattern is a Rust
  regular expression, the replacement Vim's (`&`, `\1`, `\r`, `\u`, `~`; `$1` is plain text).
  Flags: `g`, `i`, `I`, `e`; `c` (confirm) is not supported. `:&&` and `&` / `g&` in Normal
  mode repeat the last substitution.
- `:[range]format` formats the range's lines (see below).

In Visual mode `:` starts the line with `'<,'>`, as Vim does. The full syntax is on the
[commands reference](../reference/commands.md).

## Completion

`Ctrl+N` or `F4` in Insert mode shows completions of schemas, tables and columns (aliases
included) at once.

The popup also opens by itself while you type: once a name has two characters, after a `.` or
after a string's opening quote, as soon as no key came for `[editor] completion_delay_ms`
(60 ms; `0`, `30`, `100`, `150` or `250` in the settings screen or with
`:set editor.completion_delay_ms=…`). Nothing opens before that; with `0` it opens with the
key itself. While it is open, typing narrows it at once. `Esc` closes it, and it does not come
back by itself until you type again.

- Names go in as SQL: a name that is not a plain lower-case word (`MixedCase`, `Order Lines`) or
  is a reserved word goes in quoted.
- After an opening quote every name goes in quoted. A quote inside the name is typed doubled, as
  in SQL (`"a""b`, `` `a``b ``, `[a]]b`).
- The statement's `WITH` queries are offered as tables, with their columns when the query names
  them.
- Names that start with what you typed come first, then names that contain its letters in
  order (`oi` finds `order_items`); keywords only by their start.

**Values in a string literal** compared with a column (`status = '`, `<>`, `!=`,
`status IN ('paid', '`, `NOT IN`, `UPDATE … SET status = '`) complete to the column's allowed
values. They come from its type (PostgreSQL enums, also through domains; MySQL `ENUM`), then
from its table's CHECK constraints of the forms `col IN ('a', 'b')`, `col = 'a'` and an `OR` of
those. The checks are read with the table's structure (PostgreSQL 12+, MySQL 8.0.16+), so their
values show a moment after the first use. A value goes in escaped as the literal reads it, and
an unclosed literal gets its closing quote. A value inside a function call
(`lower(status) = '`) gets none; `INSERT … VALUES` is not covered.

## Formatting

`Space e f`, `:format` or `:'<,'>format` lays out the statement under the cursor or the
selection, as one undo step. It never runs on its own.

- It changes only the layout: line breaks, the indent (`[editor] format_indent`, 4 or 2), and
  keyword case if you ask for it (`[editor] format_keyword_case = "upper"` or `"lower"`). Names,
  strings, comments and dollar-quoted bodies stay exactly as written.
- Every result is checked token by token against the original. When anything else would change
  (an operator split, strings joined across a line break, `U&'...'`, backslash meta-commands) it
  refuses, says on which line, and leaves the text alone.

## The links of a table

`Space e r`, or **Relations of orders** in the editor's action menu (`Space Space`, a right
click), opens the [Relations](relations.md#opening-it) tab of the table under the cursor, from
the keys already read: nothing is sent. `q` there comes back to the editor.

## Running statements

- `Ctrl+E` (or `Ctrl+Enter` where the terminal reports it) runs the statement under the cursor,
  or the selection. Several statements run in a row: each outcome is listed in a Messages tab,
  and every row result gets a result tab of its own (see [Results](results.md)). The run stops at
  the first statement that fails, also one that fails after it has shown rows: those stay in its
  result tab, and the statements after it do not run.
- In SQL Server text, a run takes the `GO` batch under the cursor, or each batch of the
  selection, whole: a variable lives for its batch. Its statements are checked one by one as
  anywhere else, and the batch asks or is refused when one of them would. A `GO` line with a
  count (`GO 2`), with more on it, or inside a string or a comment is refused with the reason,
  and nothing of the text is sent.
- `Ctrl+C` cancels. When a PostgreSQL cancel cannot reach the server (a tunnel that refuses it,
  a network failure), or neither the server nor the statement answers within 10 seconds, datarig
  closes the tab's connection and says why. What became of the statement is then unknown: it may
  run to its end and commit if it was not in a transaction block; an open block is rolled back
  when the server notices the closed connection. See
  [When the network hangs](#when-the-network-hangs).
  A PostgreSQL cancel request cannot name the statement it is for, so one pressed as a
  statement ends may reach the server after it. The next run waits until the server has taken
  that cancel in (10 seconds at most), so it does not stop the next statement. When the
  statement has ended and the server does not confirm the cancel in time, the tab says so and goes on: that cancel may still stop what
  runs next, which then fails as the server says.
- On SQL Server, what the server had sent before it took the cancel still has to arrive. Over a slow
  connection that takes a while: the status bar says how much has come. `Ctrl+C` again closes the
  tab's connection at once; with a transaction open datarig asks first, as what is not committed is
  rolled back then.
  datarig closes the connection itself when it still comes after 5 minutes (15 with a transaction open),
  and says so. It does that after 30 seconds of silence too, but only for a plain read outside a
  transaction: otherwise the server may be undoing changes ([A long rollback](sqlserver.md#a-long-rollback)).
- While a run goes on, the statement it executes has a tint of its own and a spinner in the
  gutter, wherever you move or edit.
- When it ends, a dim hint after each statement's last line says what it did (rows and time,
  rows affected, the error, rolled back, cancelled). The hint is not part of the text and goes
  when you edit the statement. `[editor] run_hints = "off"` turns the hints off.

### When the connection is lost

**Look at your data before you run a write again.** When the connection is lost while a statement
runs, nobody hears how it ended:

- PostgreSQL, MySQL and MariaDB run it to its end and commit it. The change may show in the table
  only some time after datarig said that the connection was lost.
- SQL Server stops it and rolls it back when it sees the connection end. When it had committed
  already and only its answer was lost, the change is there.

datarig says so for a statement that may write: "Not known if it was committed, check the data". In a
run of several statements it names the one that ran; those before it are done, those after it did
not run. A plain read says only that the connection was lost.

Messages also shows a query that says whether the lost session is still on its server. Run it on the
same connection, as the same user:

- `1`: the session is there. Nothing is decided yet, and the change may still come.
- `0`: it has ended. What the table shows now is how the statement ended.

The query names the session so that another one, which got the same number later, is not taken for it.
There is none where it could not be trusted: behind a [pooler](poolers.md), for a SQL Server login
without `VIEW SERVER STATE`, on MySQL with `performance_schema` turned off, and when the connection
was lost during a session's first run on PostgreSQL. PostgreSQL's session is asked for it once, by
one short read after the first run; the others say it as they connect.

Inside an open transaction the server rolls back what was not committed once it sees the connection
end. datarig says so only of a statement that cannot commit by itself: a read, an `INSERT`, `UPDATE`,
`DELETE` or `MERGE`, and on PostgreSQL and SQLite whatever else runs in a transaction. Of any other, such as
a procedure, an `EXEC` with a text, DDL on MySQL and MariaDB, or a `COMMIT`, it says that it is not known
whether the transaction was committed. Look at your data then. The same holds when you close the tab,
disconnect or quit while such a statement runs, or after you cancelled it.

### When the network hangs

A network that hangs carries nothing, and nobody closes the connection. datarig closes its side:

| Server | After `Ctrl+C`, nothing gets through | After `Ctrl+C`, only this connection hangs | When you disconnect while a statement runs |
|---|---|---|---|
| PostgreSQL | 10 seconds | 60 seconds | 2 seconds |
| MySQL, MariaDB | 10 seconds | 60 seconds | 2 seconds |
| SQL Server | 30 seconds* | 30 seconds* | 30 seconds |

\* For a plain read outside a transaction. Where changes may have to be undone, datarig waits for as long as the
connection is there, and notices after about 3 minutes when it is gone
([A long rollback](sqlserver.md#a-long-rollback)).

The server does not know of that while the network hangs: until it sees the connection end, it
keeps the open transaction and its locks.

PostgreSQL does not look whether the client of a running statement is still there. The statement
runs on when the network is back, with its locks, until it ends or a cancel stops it. After it
closed the connection, datarig therefore sends the cancel again every 5 seconds until the server
takes it, for 60 seconds. It does not reach the server:

- when the network is back later than that;
- after you quit datarig, or delete the profile;
- through an SSH tunnel, once you disconnected: the tunnel is closed too.

End the statement from another connection then, for example in the [Monitor](monitoring.md).

## Saved queries and the workspace

- Saved queries are plain `.sql` files in folders in the data directory: `Space s s` or `:w`
  saves (a console asks for a name), `Space s a` saves as, `Space s o` or `:e` opens one.
- Every tab is autosaved, and the workspace (tabs, cursors, open folders) is restored at the
  next start. Closed consoles go to a trash: `:recover` brings one back.
- A saved query may be UTF-8, with or without a byte order mark, or UTF-16 behind its byte order
  mark. The mark is never sent to the server, and a save writes the file back as it was found:
  its encoding, its mark and its line endings (CRLF lines are edited as lines). A file in any
  other encoding does not open, so no character is ever lost.
- A saved query whose file was made read-only outside datarig is never saved over, and its
  permissions are never changed: the tab shows `*` and says why, and `Space s a` saves the text
  as another query. Once the file may be written again, the next autosave writes it.
- A saved query opens on the connection it was last used with. With two datarig windows, only the
  window where you change that connection saves it. When both changed it, the one saved first stays
  and the other window says so. An open tab keeps the connection it shows. When it comes back after a
  restart, or you bring a closed one back, and another connection is saved for its query, datarig says
  both. `Space s c` saves the connection of this tab.

## Your own editor, and suspending

- `Ctrl+G` opens the query in your own editor (`$VISUAL`, else `$EDITOR`, else `vi`, `notepad`
  on Windows; arguments are allowed, for example `EDITOR="vim -n"`), run directly without a
  shell on a private temporary file. What you save replaces the text as one undo step; quitting
  without saving (or Vim's :cq) changes nothing. A table tab's query opens as a copy that comes
  back in a new console.
- `Ctrl+Z` (or `:suspend`) suspends datarig as Vim does, and the shell's `fg` brings it back
  (not on Windows). A running query keeps running on the server meanwhile.
