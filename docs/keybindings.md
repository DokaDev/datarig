# datarig key bindings

<!-- Generated from crates/tui/src/keymap/defaults.rs and the action registry. Do not edit;
     run `DATARIG_BLESS=1 cargo test -p datarig-tui --test keybindings_doc` at the repository root. -->

<!-- ANCHOR: contexts -->

Keys resolve from the current context outwards to `root`; the first binding found wins. Dialogs (`overlay.*`) sit directly under `root`, so only `root` keys pass through them. The cell viewer is not modal: it sits under `workspace`, so the workspace keys (run, …) keep working.

- **[text]** text input: letters, digits, symbols and `Space` are typed. No leader, no Hangul mapping. In a field of one line `Ctrl+W` deletes the word before the cursor (in a masked field, everything before it) and `Ctrl+U` everything before the cursor; outside text input `Ctrl+W` closes the tab.
- **[editor]** the query editor: its keys may hide keys of the contexts around it, except protected keys.
- **grid.matches** the result grid while a search is on: its keys (`n`, `N`, `Esc`) hide the grid's until the search ends.
- **Hangul**: outside text input a Korean 2-set jamo or syllable counts as the QWERTY key(s) at its place (U+3153 = `j`, U+D558 = `g k`); the status bar then shows the Korean input-source mark. The character vim's `f t F T r` wait for is taken as typed.
- **R**: repeats while the key is held (terminal auto-repeat).
- **Key guide**: after `Space` a which-key popup lists the keys that may follow (after 300 ms; `Backspace` goes up a level, `Esc` closes). `Space ?` or `F1` open the keyboard help, the same way everywhere (`?` alone is left to the backward search of the editor and of the result grid). The help is one list: the sections of the current context first and open, every other context closed below (`Enter`/`l`/`h` or a click opens and closes a section); `/` searches all of them. The status bar shows the most relevant keys of the current context.
- **Commands**: `:` (outside text input) or `Ctrl+K` (everywhere) opens the command line: a popup near the top of the screen, or the last line with `[commands] position = "bottom"` (the settings screen, `:set commands.position=bottom`). It runs the commands listed at the end (`:conn <profile>`, `:set <setting>=<value>`, …) and finds every action by name; see the tables at the end.
- **Vim**: the editor has vim keys. `i` starts typing and `Esc` stops (the hint line says so). Implemented, all with counts: the motions `h j k l w b e W B E ge gE 0 ^ $ gg G`, `f F t T ; ,` (the character is taken as typed, Hangul included), `%` (the matching bracket of `( ) [ ] { }`, brackets in strings and comments left out; `50%` goes to the middle line), `{ }`, `H M L`, the arrows, `Home` and `End`; the operators `d c y`, `gu gU g~` (case) and `> <` (indent by 4 columns, written with spaces as `Tab` types them) with any motion or text object, doubled for whole lines (`dd cc yy guu gUU g~~ >> <<`), counts before and after (`3dd`, `d2w`, `2d3w`); the text objects `iw aw iW aW`, `i( a(` (`ib ab`), `i[ a[`, `i{ a{` (`iB aB`), `i< a<`, `i" a" i' a'`, ``i` a` `` and `ip ap`; `x X s S D C Y p P r J gJ ~ u Ctrl+R`; `.` (the last change again, what was typed in Insert mode included; `3.` with a new count, except for a Visual mode operator, which keeps its own as in Vim); `i a I A o O` (a count types the text that many times); scrolling with `Ctrl+D Ctrl+U Ctrl+F Ctrl+B zz zt zb`; search with `/` and `?` (a prompt on the editor's last line: the cursor shows the match while the pattern is typed, `Enter` searches, `Esc` or any key of the app goes back, `Ctrl+W` deletes a word; an empty pattern takes the last one), `n` `N`, `*` `#` (the word under the cursor, as a whole word) and `g*` `g#` (also inside longer words), with counts and after an operator (`d/from` `Enter`, `yn`: up to the match, without it; a match at the end of a line stops on its last character, as in Vim); the matches on screen stay highlighted until `:nohlsearch` (`:noh`) and the next search shows them again. Search patterns are Rust regular expressions (<https://docs.rs/regex/latest/regex/#syntax>), not Vim's: case-sensitive (`(?i)` at the start ignores case), `\b` for a word boundary (Vim's `\<` `\>`), `.` `*` `+` `?` `(` `)` `|` without a backslash; a match lies within one line, and search offsets (`/foo/e`) are not supported; marks: `m{a-z}` sets one at the cursor, `'{a-z}` goes to its line (the first non-blank) and `` `{a-z} `` to its place, also after an operator (`d'a` takes whole lines, `` y`a `` the characters up to it); `''` and ``` `` ``` go back to where the last jump left from (`G`, `gg`, `%`, `{`, `}`, `H`, `M`, `L`, a search, a mark; `m'` sets it), `'<` `'>` (`` `< `` `` `> ``) to the ends of the last Visual selection and `'.` to the last change; marks move with their lines as lines are added or deleted above them and go with a deleted line, an undo puts them back, and `'A`-`'Z`, `'0`-`'9`, `'[` `']` `'^` are not kept (they say so); `gc` comments lines out with `-- ` or back in, as Neovim's built-in commenting does: `gcc` (with a count), `gc` with a motion or text object and `gc` in Visual mode take whole lines; when every line that is not blank starts with `--` they lose it, otherwise each gets `-- ` after the smallest indent (a blank line `--`), and `.` repeats it (the action `editor.comment_toggle`, `Space e c`, is the same as `gcc`, or `gc` in Visual mode); editor commands on the `:` line (see the end); `&` runs the last `:s` again on the cursor's line with its flags (as Neovim's `&`, Vim's `:&&`) and `g&` on every line with the last search pattern; Visual mode by character (`v`) and by line (`V`) with the motions and text objects, `y d x c`, `Y D X C S` (whole lines), `r J gJ u U ~ > <`, `o` (the other end) and `p P` (a register in place of the selection; `P` keeps the replaced text out of the registers); Visual mode by block (`Ctrl+V`; `v`, `V` and `Ctrl+V` switch between the three, the same key again leaves): screen columns, a wide character or a tab partly inside handled as Vim does, `$` to the end of every line, `o` and `O` (the other corners), `y Y d x X D` (`D` to the ends of the lines), `c s C`, `I` and `A` (what Insert mode types goes on every line of the block when it ends; `A` fills short lines with blanks first, `$A` appends at each line's end; a count types it that many times), `r` (`r Enter` breaks the lines), `~ u U gu gU g~`, `> <` with a count, `J gJ`, `S R` (whole lines) and `p P` (a block register as a block, lines below or above, text of one line on every line of the block); `.` repeats a block operator on a block of the same size from the cursor (after `p` only the delete); a paste from the terminal replaces the block; in Insert mode `Ctrl+W` (the word before the cursor), `Ctrl+U` (the line before the cursor), `Ctrl+R {register}` (its text), `Enter` keeping the indent, `Tab` (4 spaces) and `Backspace`, which deletes the spaces before the cursor back to the tab stop (every 4 columns) at once when there is nothing else between, as Vim with `softtabstop=4` does then (with anything else between it deletes one character; `[editor] soft_tab_backspace = "off"` always one); with `[editor] auto_pairs = "on"` (off by default, as Vim types) `( [ { ' " `` ` `` also put their closing character after the cursor, typing it there steps over it and `Backspace` deletes the empty pair (only pairs it put in; never inside strings, quoted names, comments or dollar bodies, before a word, or for a paste; `.` repeats what it did). One command is one undo step. Registers as in Vim: `"x` before a command in Normal and Visual mode (`"ayy`, `2"ap`), the unnamed one, `"a`-`"z` (`"A`-`"Z` append), `"0` (the last yank), `"1`-`"9` (the last deletes of lines; `.` after `"1p` puts `"2`), `"-` (small deletes), `"_` (nothing kept), `".` (the text last typed in Insert mode), `"/` (the last search pattern) and `"+` `"*` (the system clipboard); `":` `"%` `"#` are not kept (a put from them says the register is empty). As in Vim with `clipboard=unnamedplus`, a yank, delete or change without a register also goes to the system clipboard, through the `clipboard` setting's way (`[editor] clipboard = "off"` keeps them in the editor); `"a` and `"_` never do. `"+p` reads the system clipboard only when typed, and not over OSC 52 (the terminal's own paste works there). A paste from the terminal goes in at the cursor in every mode (over the selection in Visual mode). Unlike Vim, a tab is 4 columns wide and a completion taken from the popup is not part of what `.` repeats. The other reserved vim keys do nothing yet.
- **Your editor and suspending**: `Ctrl+G` opens the tab's query in your own editor (`$VISUAL`, else `$EDITOR`, else `vi`; split into words like a shell does, `code -w` included, but no shell runs it) on a private file in the state directory, removed afterwards. What it saves replaces the text as one undo step; quitting without saving changes nothing, and an editor that fails (Vim's `:cq`) leaves the text as it was. A table tab's query goes as a copy (the statement `space r v` opens, its filter and order included, checked as a run checks them), and an edited copy opens in a new console; it is not run and the table tab's query stays as it was. `Ctrl+Z` (and `:suspend`, `:sus`, `:stop`) stops datarig as `Ctrl+Z` stops Vim; the shell's `fg` brings it back (Unix only; on Windows `:suspend` says it is not supported). `Ctrl+C` stays the query cancel. Meanwhile a running query goes on on the server: with the editor open its results arrive and wait; while suspended the whole program is stopped, so they are read after `fg`.
- **Reserved** keys belong to a widget (vim, a dialog) or to an action that is not implemented yet. They cannot be remapped.

Protected keys (no inner context may hide them): `Ctrl+Q` `Ctrl+K` `Ctrl+E` `Ctrl+Enter` `Ctrl+S` `Ctrl+T` `Ctrl+O` `Ctrl+G` `F1` `F6` `Shift+F6` `Ctrl+PageDown` `Ctrl+PageUp` `Space`.

Remap in `config.toml` with `[keymap.<context>]` tables: `"<keys>" = "<action id>"`, or `"none"` to unbind. Key notation: `ctrl+e`, `shift+tab`, `f4`, `pagedown`, `space c n` (a space separates the keys of a sequence), `G` = `shift+g`. Invalid entries are skipped and reported at startup.

```toml
[keymap.explorer]
"x" = "explorer.refresh"
"q" = "none"
```

## `root`

Works everywhere, also while a dialog is open.

| Keys | Action | Description | R |
|---|---|---|---|
| `Ctrl+Q` | `app.quit` | Quit |  |
| `Ctrl+C` | `query.cancel` | Cancel running query |  |
| `Ctrl+K` | `commands.open` | Commands |  |

## `workspace`

The workspace without a dialog, including text input in the editor. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Ctrl+Enter` | `query.execute_current` | Run statement under cursor |  |
| `Ctrl+E` | `query.execute_current` | Run statement under cursor |  |
| `Ctrl+O` | `conn.quick_connect` | Quick connect (go to a profile's tab) |  |
| `Ctrl+G` | `editor.open_external` | Edit the query in your own editor ($VISUAL, $EDITOR) |  |
| `Ctrl+Z` | `app.suspend` | Suspend datarig (the shell's fg brings it back) |  |
| `Ctrl+T` | `tab.new_console` | New console tab |  |
| `Ctrl+W` | `tab.close` | Close tab |  |
| `Ctrl+S` | `script.save` | Save query |  |
| `Ctrl+PageDown` | `tab.next` | Next tab | ✓ |
| `Ctrl+PageUp` | `tab.prev` | Previous tab | ✓ |
| `F6` | `pane.next` | Focus next pane |  |
| `Shift+F6` | `pane.prev` | Focus previous pane |  |
| `Shift+Tab` | `pane.prev` | Focus previous pane |  |
| `F1` | `help.context` | Keyboard help |  |

## `nav`

Every pane that is not text input (explorer, results, vim Normal/Visual). Inside `workspace`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Tab` | `pane.next` | Focus next pane |  |
| `:` | `commands.open` | Commands |  |
| `g t` | `tab.next` | Next tab | ✓ |
| `g T` | `tab.prev` | Previous tab | ✓ |
| `Space t n` | `tab.new_console` | New console tab |  |
| `Space t c` | `tab.close` | Close tab |  |
| `Space t u` | `tab.reopen_closed` | Reopen closed tab |  |
| `Space t d` | `tab.duplicate` | Duplicate tab |  |
| `Space t t` | `tab.list` | List tabs |  |
| `Space t <` | `tab.move_left` | Move tab left | ✓ |
| `Space t >` | `tab.move_right` | Move tab right | ✓ |
| `Space t g` | `tab.grab` | Move tab with keys |  |
| `Space 1` | `tab.goto.1` | Go to tab 1 |  |
| `Space 2` | `tab.goto.2` | Go to tab 2 |  |
| `Space 3` | `tab.goto.3` | Go to tab 3 |  |
| `Space 4` | `tab.goto.4` | Go to tab 4 |  |
| `Space 5` | `tab.goto.5` | Go to tab 5 |  |
| `Space 6` | `tab.goto.6` | Go to tab 6 |  |
| `Space 7` | `tab.goto.7` | Go to tab 7 |  |
| `Space 8` | `tab.goto.8` | Go to tab 8 |  |
| `Space 9` | `tab.goto.9` | Go to tab 9 |  |
| `Space c c` | `conn.quick_connect` | Quick connect (go to a profile's tab) |  |
| `Space c n` | `conn.new` | New connection profile |  |
| `Space c e` | `conn.edit_current` | Edit this tab's connection profile |  |
| `Space c t` | `conn.test_current` | Test this tab's connection |  |
| `Space c x` | `conn.disconnect_current` | Disconnect this tab's connection |  |
| `Space c r` | `conn.reconnect_current` | Reconnect this tab's connection |  |
| `Space c s` | `tab.set_connection` | Change this tab's connection |  |
| `Space c d` | `tab.set_context` | Choose this tab's database and schema |  |
| `Space x c` | `tx.commit` | Commit the open transaction |  |
| `Space x r` | `tx.rollback` | Roll back the open transaction |  |
| `Space x s` | `tx.summary` | What the open transaction did |  |
| `Space s s` | `script.save` | Save query |  |
| `Space s a` | `script.save_as` | Save query as… |  |
| `Space s r` | `script.rename` | Rename this saved query |  |
| `Space s c` | `script.save_connection` | Save this tab's connection for its saved query |  |
| `Space s o` | `script.open` | Open a saved query |  |
| `Space s d` | `script.delete` | Delete this saved query |  |
| `Space f o` | `file.open` | Open a file… |  |
| `Space f a` | `file.save_as` | Save as a file… |  |
| `Space e f` | `editor.format` | Format the statement under the cursor or the selection (only its layout) |  |
| `Space e c` | `editor.comment_toggle` | Comment the line or the selected lines out with -- (or back in) |  |
| `Space e x` | `query.explain` | Explain: the statement's plan (nothing runs) |  |
| `Space e a` | `query.explain_analyze` | Explain analyze: run and measure the statement (writes rolled back) |  |
| `Space e p` | `results.view_as_plan` | View as plan: the text EXPLAIN again as a plan |  |
| `Space e r` | `relations.at_cursor` | Relations → links of the table at the editor's cursor |  |
| `Space Space` | `menu.open` | Action menu |  |
| `Shift+F10` | `menu.open` | Action menu |  |
| `Menu` | `menu.open` | Action menu |  |
| `Space t m` | `tab.menu` | Tab menu |  |
| `Space z` | `pane.zoom` | Toggle pane zoom |  |
| `Space b` | `explorer.toggle` | Toggle explorer |  |
| `Space >` | `explorer.wider` | Widen explorer | ✓ |
| `Space <` | `explorer.narrower` | Narrow explorer | ✓ |
| `Space ,` | `settings.open` | Settings |  |
| `Space /` | `commands.open` | Commands |  |
| `Space ?` | `help.context` | Keyboard help |  |
| `Space d e` | `edit.cell` | Edit the cell (the selected cells of one column) |  |
| `Space d n` | `edit.set_null` | Set the cell (the selected cells) to NULL |  |
| `Space d D` | `edit.set_default` | Set the cell (the selected cells) to the column's default |  |
| `Space d u` | `edit.undo` | Undo the last change of the result's cells |  |
| `Space d U` | `edit.redo` | Redo the change of the result's cells undone last |  |
| `Space d r` | `edit.revert` | Drop the pending changes of the cell (the selection) |  |
| `Space d o` | `edit.add_row` | Add a new row, shown after the rows read |  |
| `Space d O` | `edit.clone_row` | Add a new row with the values of the cursor's row |  |
| `Space d d` | `edit.delete_row` | Mark the row (the selected rows) to be deleted, or unmark it; a new row is removed |  |
| `Space d p` | `edit.preview` | Show changes |  |
| `Space d a` | `edit.apply` | Apply the pending changes (asked first) |  |
| `Space d x` | `edit.discard` | Drop every pending change of the result |  |
| `Space d v` | `edit.paste` | Paste the system clipboard into the grid |  |
| `Space d V` | `edit.paste_as` | Paste again, read as the next format |  |
| `Space d y` | `edit.paste_register` | Paste the cells last copied in the grid over the cells at the cursor |  |
| `Space d Y` | `edit.paste_rows` | Paste the cells last copied in the grid as new rows |  |
| `Space r y t` | `results.copy.selection.tsv` | Copy selection: Without headers (TSV) |  |
| `Space r y T` | `results.copy.selection.tsv_header` | Copy selection: With headers (TSV) |  |
| `Space r y l` | `results.copy.selection.list` | Copy selection: Comma list |  |
| `Space r y c` | `results.copy.selection.csv` | Copy selection: CSV |  |
| `Space r y j` | `results.copy.selection.json` | Copy selection: JSON |  |
| `Space r y J` | `results.copy.selection.json_pretty` | Copy selection: JSON (pretty) |  |
| `Space r y m` | `results.copy.selection.markdown` | Copy selection: Markdown |  |
| `Space r y h` | `results.copy.selection.html` | Copy selection: HTML table |  |
| `Space r y x` | `results.copy.selection.xml` | Copy selection: XML |  |
| `Space r y n` | `results.copy.selection.in` | Copy selection: SQL IN clause |  |
| `Space r y i` | `results.copy.selection.insert` | Copy selection: SQL INSERT |  |
| `Space r y u` | `results.copy.selection.update` | Copy selection: SQL UPDATE |  |
| `Space r y d` | `results.copy.default` | Choose the format y and Y copy in |  |
| `Space r a t` | `results.copy.all.tsv` | Copy all fetched rows: Without headers (TSV) |  |
| `Space r a T` | `results.copy.all.tsv_header` | Copy all fetched rows: With headers (TSV) |  |
| `Space r a l` | `results.copy.all.list` | Copy all fetched rows: Comma list |  |
| `Space r a c` | `results.copy.all.csv` | Copy all fetched rows: CSV |  |
| `Space r a j` | `results.copy.all.json` | Copy all fetched rows: JSON |  |
| `Space r a J` | `results.copy.all.json_pretty` | Copy all fetched rows: JSON (pretty) |  |
| `Space r a m` | `results.copy.all.markdown` | Copy all fetched rows: Markdown |  |
| `Space r a h` | `results.copy.all.html` | Copy all fetched rows: HTML table |  |
| `Space r a x` | `results.copy.all.xml` | Copy all fetched rows: XML |  |
| `Space r a n` | `results.copy.all.in` | Copy all fetched rows: SQL IN clause |  |
| `Space r a i` | `results.copy.all.insert` | Copy all fetched rows: SQL INSERT |  |
| `Space r a u` | `results.copy.all.update` | Copy all fetched rows: SQL UPDATE |  |
| `Space r i` | `results.detail` | Result detail → show / hide |  |
| `Space r I` | `results.detail_tab` | Result detail → Cell / Row |  |
| `Space r <` | `grid.move_col_left` | Move the column left | ✓ |
| `Space r >` | `grid.move_col_right` | Move the column right | ✓ |
| `Space r R` | `grid.reset_cols` | Columns back in the query's order |  |
| `Space r h` | `results.panel.toggle` | Results pane → hide / show |  |
| `Space r z` | `results.panel.maximize` | Results pane → zoom (maximise) / restore |  |
| `Space r +` | `results.panel.grow` | Results pane → taller | ✓ |
| `Space r -` | `results.panel.shrink` | Results pane → shorter | ✓ |
| `Space r g` | `results.chart` | Results → show as a chart / as rows |  |
| `Space r n` | `results.page.next` | Results → next page | ✓ |
| `Space r p` | `results.page.prev` | Results → previous page | ✓ |
| `Space r #` | `results.count` | Results → count every row (runs a count query) |  |
| `Space r e` | `results.export` | Results → export (explorer: tables) to files… |  |
| `Space r f` | `table.filter.edit` | Table → filter and sort (dialog, on this column) |  |
| `Space r o` | `table.order.edit` | Table → the order (popup) |  |
| `Space r x` | `table.filter.clear` | Table → clear the filter, the order and the limit, and run it again |  |
| `Space r v` | `table.filter.open_sql` | Table → open its statement in a new console |  |
| `Space r s` | `table.sort.cycle` | Table → sort by this column only (up, down, off) |  |
| `Space r S` | `table.sort.add` | Table → sort by this column too (up, down, off) |  |
| `Space r F` | `table.column.menu` | Table → this column's conditions, sort and hiding |  |
| `Space r =` | `table.filter.only` | Table → only this value (in place of the column's conditions) |  |
| `Space r !` | `table.filter.exclude` | Table → everything but this value (NULL rows kept) |  |
| `Space r X` | `table.filter.clear_all` | Table → clear the conditions and the order (limit kept), and run it again |  |
| `Space r C` | `table.column.hide` | Table → hide this column from the grid (still read) |  |
| `Space r u` | `table.invisible_columns` | Table → read the invisible columns too, or leave them out again |  |
| `Space r H` | `table.filter.history` | Table → earlier filters of this table |  |
| `Space r w` | `table.bar.where` | Table → put the keys on the query bar's conditions |  |
| `Space r l` | `table.bar.limit` | Table → type the limit in the query bar |  |
| `Space r c` | `table.bar.columns` | Table → columns shown and hidden (popup) |  |
| `Space r r` | `table.bar.rows` | Table → rows, their pages and their count (popup) |  |
| `Space r A` | `table.filter.edit` | Table → filter and sort (dialog, on this column) |  |
| `Space r ]` | `results.tab.next` | Result tabs → next |  |
| `Space r [` | `results.tab.prev` | Result tabs → previous |  |
| `Space m m` | `monitor.open` | Monitor → the connection's server monitor |  |

Leader groups (the which-key popup lists what follows):

| Keys | Group |
|---|---|
| `Space` | Leader |
| `Space c` | Connection |
| `Space t` | Tabs |
| `Space s` | Saved queries |
| `Space f` | File |
| `Space r` | Results |
| `Space r y` | Copy selection |
| `Space r a` | Copy all fetched rows |
| `Space m` | Monitor |
| `Space x` | Transaction |
| `Space e` | Editor |
| `Space d` | Data |

## `explorer`

The explorer: folders, connection profiles, their databases and schema trees. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `j` | `explorer.down` | Explorer: next item | ✓ |
| `Down` | `explorer.down` | Explorer: next item | ✓ |
| `k` | `explorer.up` | Explorer: previous item | ✓ |
| `Up` | `explorer.up` | Explorer: previous item | ✓ |
| `l` | `explorer.expand` | Explorer: expand |  |
| `Right` | `explorer.expand` | Explorer: expand |  |
| `h` | `explorer.collapse` | Explorer: collapse or go to parent |  |
| `Left` | `explorer.collapse` | Explorer: collapse or go to parent |  |
| `Enter` | `explorer.activate` | Explorer: open or toggle |  |
| `g g` | `explorer.top` | Explorer: first item |  |
| `G` | `explorer.bottom` | Explorer: last item |  |
| `r` | `explorer.refresh` | Explorer: reload |  |
| `/` | `explorer.filter` | Explorer: filter by name |  |
| `n` | `conn.new` | New connection profile |  |
| `e` | `conn.edit` | Edit connection profile |  |
| `c` | `conn.duplicate` | Duplicate connection profile |  |
| `d` | `explorer.delete` | Explorer: delete profile or empty folder |  |
| `t` | `conn.test` | Test connection |  |
| `x` | `conn.disconnect` | Disconnect |  |
| `o` | `conn.open_console` | New console on this connection |  |
| `m` | `explorer.move` | Explorer: move profile to a folder |  |
| `N` | `folder.new` | New folder |  |
| `R` | `explorer.rename` | Explorer: rename folder |  |
| `O` | `explorer.new_console_here` | Explorer: new console in this database or schema |  |
| `D` | `explorer.show_ddl` | Explorer: show the DDL of the table, view, index or trigger |  |
| `T` | `explorer.open_new_tab` | Explorer: open the table in a new tab |  |
| `I` | `explorer.import` | Explorer → import a file into the table… |  |
| `F` | `explorer.show_function_ddl` | Explorer: show the DDL of the trigger's function |  |
| `y y` | `explorer.copy_name` | Explorer: copy the table's name |  |
| `y q` | `explorer.copy_qualified_name` | Explorer: copy the table's qualified name |  |
| `y c` | `explorer.copy_columns` | Explorer: copy the table's columns |  |
| `s s` | `explorer.template_select` | Explorer: write a SELECT for the table into the editor |  |
| `s i` | `explorer.template_insert` | Explorer: write an INSERT for the table into the editor |  |
| `s u` | `explorer.template_update` | Explorer: write an UPDATE for the table into the editor |  |
| `s d` | `explorer.template_delete` | Explorer: write a DELETE for the table into the editor |  |
| `X` | `tips.dismiss_onboarding` | Hide the first steps of the welcome panel |  |
| `Esc` | `explorer.back` | Explorer: back (cancel a test or connecting, clear the filter) |  |
| `q` | `app.quit` | Quit |  |
| `E` | `relations.open` | Relations → the links of the table under the cursor |  |
| `M` | `monitor.open` | Monitor → the connection's server monitor |  |

## `explorer.filter` [text]

The `/` filter of the explorer: profiles (name, host, database), folders, tunnels, environments, Startup SQL (name, statements) and saved queries, and under connected profiles the databases, schemas, tables, views and structure items already loaded. Inside `workspace`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Esc` | `explorer.filter_clear` | Explorer filter: clear |  |
| `Enter` | `explorer.filter_accept` | Explorer filter: done |  |
| `Down` | `explorer.down` | Explorer: next item | ✓ |
| `Up` | `explorer.up` | Explorer: previous item | ✓ |

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `grid`

The result grid. The wheel scrolls the rows; a sideways wheel (a trackpad) or Shift+wheel scrolls the view sideways, four characters a step, the columns at its edges partly shown, until a key or a click moves the cell (`h`/`l` bring its column into view, moving the view as little as it takes). `/` searches the fetched rows forward, `?` backward (a Rust regular expression, case sensitive unless it starts with `(?i)`; NULL never matches). `g d` opens, in a table tab, the row the cell's foreign key references, and `g r` the rows that reference the cursor's row (a chooser when several keys qualify), each filtered by the key's columns and the row's values. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `h` | `grid.left` | Results: previous column | ✓ |
| `Left` | `grid.left` | Results: previous column | ✓ |
| `j` | `grid.down` | Results: next row | ✓ |
| `Down` | `grid.down` | Results: next row | ✓ |
| `k` | `grid.up` | Results: previous row | ✓ |
| `Up` | `grid.up` | Results: previous row | ✓ |
| `l` | `grid.right` | Results: next column | ✓ |
| `Right` | `grid.right` | Results: next column | ✓ |
| `PageDown` | `grid.page_down` | Results: scroll one screen down | ✓ |
| `PageUp` | `grid.page_up` | Results: scroll one screen up | ✓ |
| `Ctrl+D` | `grid.half_down` | Results: scroll half a screen down | ✓ |
| `Ctrl+U` | `grid.half_up` | Results: scroll half a screen up | ✓ |
| `g g` | `grid.top` | Results: first row of the page |  |
| `Home` | `grid.top` | Results: first row of the page |  |
| `G` | `grid.bottom` | Results: last row of the page |  |
| `End` | `grid.bottom` | Results: last row of the page |  |
| `0` | `grid.first_col` | Results: first column |  |
| `$` | `grid.last_col` | Results: last column |  |
| `Enter` | `grid.view_cell` | Results: view cell value |  |
| `y` | `grid.copy_cell` | Copy the cell (a selected range) |  |
| `Y` | `grid.copy_row` | Copy the row (the selected rows) |  |
| `v` | `grid.select` | Select a range of cells (again: cancel) |  |
| `V` | `grid.select_rows` | Select whole rows (again: cancel) |  |
| `Ctrl+A` | `grid.select_all` | Select every cell of the page |  |
| `<` | `grid.move_col_left` | Move the column left | ✓ |
| `>` | `grid.move_col_right` | Move the column right | ✓ |
| `g <` | `grid.move_col_first` | Move the column to the front |  |
| `g >` | `grid.move_col_last` | Move the column to the end |  |
| `/` | `grid.search` | Search the fetched rows forward (a regular expression) |  |
| `?` | `grid.search_back` | Search the fetched rows backward (a regular expression) |  |
| `e` | `edit.cell` | Edit the cell (the selected cells of one column) |  |
| `u` | `edit.undo` | Undo the last change of the result's cells |  |
| `Ctrl+R` | `edit.redo` | Redo the change of the result's cells undone last |  |
| `o` | `edit.add_row` | Add a new row, shown after the rows read |  |
| `O` | `edit.clone_row` | Add a new row with the values of the cursor's row |  |
| `D` | `edit.delete_row` | Mark the row (the selected rows) to be deleted, or unmark it; a new row is removed |  |
| `p` | `edit.paste_rows` | Paste the cells last copied in the grid as new rows |  |
| `g p` | `edit.paste_register` | Paste the cells last copied in the grid over the cells at the cursor |  |
| `i` | `results.detail` | Result detail → show / hide |  |
| `I` | `results.detail_tab` | Result detail → Cell / Row |  |
| `z` | `results.panel.maximize` | Results pane → zoom (maximise) / restore |  |
| `+` | `results.panel.grow` | Results pane → taller | ✓ |
| `-` | `results.panel.shrink` | Results pane → shorter | ✓ |
| `n` | `results.page.next` | Results → next page | ✓ |
| `]` | `results.page.next` | Results → next page | ✓ |
| `[` | `results.page.prev` | Results → previous page | ✓ |
| `#` | `results.count` | Results → count every row (runs a count query) |  |
| `P` | `results.view_as_plan` | View as plan: the text EXPLAIN again as a plan |  |
| `c` | `results.chart` | Results → show as a chart / as rows |  |
| `f` | `table.filter.edit` | Table → filter and sort (dialog, on this column) |  |
| `s` | `table.sort.cycle` | Table → sort by this column only (up, down, off) |  |
| `S` | `table.sort.add` | Table → sort by this column too (up, down, off) |  |
| `F` | `table.column.menu` | Table → this column's conditions, sort and hiding |  |
| `=` | `table.filter.only` | Table → only this value (in place of the column's conditions) |  |
| `!` | `table.filter.exclude` | Table → everything but this value (NULL rows kept) |  |
| `X` | `table.filter.clear_all` | Table → clear the conditions and the order (limit kept), and run it again |  |
| `C` | `table.column.hide` | Table → hide this column from the grid (still read) |  |
| `L` | `results.tab.next` | Result tabs → next |  |
| `H` | `results.tab.prev` | Result tabs → previous |  |
| `Esc` | `pane.back` | Back to the editor |  |
| `q` | `pane.back` | Back to the editor |  |
| `E` | `relations.open` | Relations → the links of the table under the cursor |  |
| `g d` | `relations.referenced` | Results: go to the row the cell's foreign key references, in a table tab |  |
| `g r` | `relations.referencing` | Results: go to the rows that reference this row, in a table tab |  |
| `K` | `relations.peek` | Results: peek at the rows the cell's foreign key links, below the row |  |

## `grid.matches`

The result grid while a search is on (after `/` or `?`): `n` goes to the next matching cell in the search's direction, `N` the other way, from page to page through every fetched row (in the spill file too), around the ends with a warning; `Esc` ends the search, and `n` shows the next page again. Inside `grid`.

| Keys | Action | Description | R |
|---|---|---|---|
| `n` | `grid.search_next` | Grid search: next match | ✓ |
| `N` | `grid.search_prev` | Grid search: previous match | ✓ |
| `Esc` | `grid.search_clear` | Grid search: end it (n shows the next page again) |  |

## `grid.peek`

A peek below the grid's row (`K` in the grid: on a cell of a foreign key the row it references, elsewhere the rows that reference this row, a chooser when several keys qualify), read on the tab's own session, at most 100 rows. It has its own keys, none of the grid's: the movement keys move in it, `Enter` views a cell, `y`/`Y` copy the cell or the row, `g d` and `g r` open its rows in a table tab and close it, `r` (and `Ctrl+E`) reads it again, `Esc` and `q` close it. `K` there, and the keys that change rows, say why not. The wheel over it scrolls it; a click or the wheel on the rows around it closes it. It closes when the focus leaves the grid, the tab changes, or the rows under it change. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `h` | `grid.left` | Results: previous column | ✓ |
| `Left` | `grid.left` | Results: previous column | ✓ |
| `j` | `grid.down` | Results: next row | ✓ |
| `Down` | `grid.down` | Results: next row | ✓ |
| `k` | `grid.up` | Results: previous row | ✓ |
| `Up` | `grid.up` | Results: previous row | ✓ |
| `l` | `grid.right` | Results: next column | ✓ |
| `Right` | `grid.right` | Results: next column | ✓ |
| `PageDown` | `grid.page_down` | Results: scroll one screen down | ✓ |
| `PageUp` | `grid.page_up` | Results: scroll one screen up | ✓ |
| `Ctrl+D` | `grid.half_down` | Results: scroll half a screen down | ✓ |
| `Ctrl+U` | `grid.half_up` | Results: scroll half a screen up | ✓ |
| `g g` | `grid.top` | Results: first row of the page |  |
| `Home` | `grid.top` | Results: first row of the page |  |
| `G` | `grid.bottom` | Results: last row of the page |  |
| `End` | `grid.bottom` | Results: last row of the page |  |
| `0` | `grid.first_col` | Results: first column |  |
| `$` | `grid.last_col` | Results: last column |  |
| `Enter` | `grid.view_cell` | Results: view cell value |  |
| `y` | `grid.copy_cell` | Copy the cell (a selected range) |  |
| `Y` | `grid.copy_row` | Copy the row (the selected rows) |  |
| `g d` | `relations.referenced` | Results: go to the row the cell's foreign key references, in a table tab |  |
| `g r` | `relations.referencing` | Results: go to the rows that reference this row, in a table tab |  |
| `K` | `relations.peek` | Results: peek at the rows the cell's foreign key links, below the row |  |
| `r` | `relations.peek_read` | Results: read the peek again |  |
| `Esc` | `relations.peek_close` | Results: close the peek |  |
| `q` | `relations.peek_close` | Results: close the peek |  |

## `grid.search` [text]

The search prompt of `/` and `?` on the line under the grid: the cursor goes to the first matching cell while the pattern is typed, `Enter` searches (an empty pattern: the last one), `Esc` goes back to where the cursor was, `Ctrl+W` deletes the word before the cursor. The full values are searched as fetched (not the shown cut), cell by cell, row by row. Inside `workspace`.

Reserved (grid search): `Esc` `Enter`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `grid.bar`

A table tab's query bar with the keys on its conditions (`Space r w`): `←`/`→` (`h`/`l`) move between the conditions, the count of those left out and `+`, `Enter` opens the one the keys are on in its popup (an expression in the filter dialog; the count, the list of the conditions), `x` (`Delete`) takes the condition out and runs the query again (the other conditions sent as they were written; on the count it opens their list, taking nothing out), `+` (`a`) opens the list of columns of a new condition, `Esc` goes back to the grid. The keys leave the bar when the tab, the result or the view changes, or the focus moves. Inside `grid`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Left` | `table.bar.prev` | Query bar → previous condition | ✓ |
| `h` | `table.bar.prev` | Query bar → previous condition | ✓ |
| `Right` | `table.bar.next` | Query bar → next condition | ✓ |
| `l` | `table.bar.next` | Query bar → next condition | ✓ |
| `Enter` | `table.bar.open` | Query bar → open this condition |  |
| `x` | `table.bar.remove` | Query bar → take this condition out, and run it again (on a count of conditions: open their list) |  |
| `Delete` | `table.bar.remove` | Query bar → take this condition out, and run it again (on a count of conditions: open their list) |  |
| `+` | `table.bar.add` | Query bar → add a condition |  |
| `a` | `table.bar.add` | Query bar → add a condition |  |
| `Esc` | `table.bar.leave` | Query bar → back to the grid |  |

## `grid.bar.limit` [text]

The `LIMIT` field of a table tab's query bar (`Space r l`, or a click on `LIMIT`): digits, `Backspace`, a paste; `Enter` runs the query with that cap (empty: no cap; a text that is no cap is refused and stays), `Esc` leaves the cap as it was. Inside `workspace`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Enter` | `table.bar.limit_apply` | Query bar → run it again with this limit |  |
| `Esc` | `table.bar.limit_cancel` | Query bar → leave the limit as it was |  |

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `grid.edit` [text]

The cell editor (`e` in the grid) over the cell: one line, the cell's pending value or its value as read. `Enter` keeps the text (an empty text is the empty string, never NULL), `Esc` cancels, `Ctrl+N` sets NULL, `Ctrl+D` the column's default. With cells of one column selected, each takes the value, as one change (`u` undoes it). `Ctrl+L` takes the text typed so far to the editor of several lines. A value of several lines, and a JSON column's, opens that editor instead; an enum or boolean column lists its values. Inside `workspace`.

Reserved (cell editor): `Esc` `Enter` `Ctrl+N` `Ctrl+D` `Ctrl+L`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `inspector`

The result inspector next to the grid, after a click on it: `j`/`k` move between the columns and the grid's cell follows (on the Row tab, a click on a column moves it there too), `Enter` shows the value whole. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `j` | `results.detail_next` | Result detail → next column | ✓ |
| `Down` | `results.detail_next` | Result detail → next column | ✓ |
| `k` | `results.detail_prev` | Result detail → previous column | ✓ |
| `Up` | `results.detail_prev` | Result detail → previous column | ✓ |
| `Enter` | `grid.view_cell` | Results: view cell value |  |
| `I` | `results.detail_tab` | Result detail → Cell / Row |  |
| `i` | `results.detail` | Result detail → show / hide |  |
| `Esc` | `pane.back` | Back to the editor |  |
| `q` | `pane.back` | Back to the editor |  |

## `plan`

The Plan tab of the results pane (a plan result: PostgreSQL's JSON, MySQL's tree): `j`/`k` select a node, `h`/`l` close and open its children, `Enter` shows its detail, `v`/`V` and the digits pick a view, `y` copies the plan as the raw view shows it, `Y` as the server sent it. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `j` | `plan.down` | Plan: next node | ✓ |
| `Down` | `plan.down` | Plan: next node | ✓ |
| `k` | `plan.up` | Plan: previous node | ✓ |
| `Up` | `plan.up` | Plan: previous node | ✓ |
| `g g` | `plan.top` | Plan: first node |  |
| `Home` | `plan.top` | Plan: first node |  |
| `G` | `plan.bottom` | Plan: last node |  |
| `End` | `plan.bottom` | Plan: last node |  |
| `PageDown` | `plan.page_down` | Plan: a page down | ✓ |
| `Ctrl+D` | `plan.page_down` | Plan: a page down | ✓ |
| `PageUp` | `plan.page_up` | Plan: a page up | ✓ |
| `Ctrl+U` | `plan.page_up` | Plan: a page up | ✓ |
| `l` | `plan.expand` | Plan: show the node's children (or go to the first) |  |
| `Right` | `plan.expand` | Plan: show the node's children (or go to the first) |  |
| `h` | `plan.collapse` | Plan: hide the node's children (or go to its parent) |  |
| `Left` | `plan.collapse` | Plan: hide the node's children (or go to its parent) |  |
| `Enter` | `plan.detail` | Plan: show or hide the selected node's detail |  |
| `i` | `plan.detail` | Plan: show or hide the selected node's detail |  |
| `v` | `plan.view.next` | Plan: next view |  |
| `V` | `plan.view.prev` | Plan: previous view |  |
| `1` | `plan.view.tree` | Plan view: tree |  |
| `2` | `plan.view.summary` | Plan view: summary cards |  |
| `3` | `plan.view.icicle` | Plan view: icicle (width = time) |  |
| `4` | `plan.view.flame` | Plan view: flame graph (width = time) |  |
| `5` | `plan.view.timeline` | Plan view: timeline (to the first and last row, needs ANALYZE) |  |
| `6` | `plan.view.rows` | Plan view: row flow (rows between nodes) |  |
| `7` | `plan.view.treemap` | Plan view: treemap (area = own time) |  |
| `8` | `plan.view.boxes` | Plan view: box diagram |  |
| `9` | `plan.view.raw` | Plan view: raw (the server's own words, or the text form of a JSON plan) |  |
| `<` | `plan.pan_left` | Plan: move the view left | ✓ |
| `>` | `plan.pan_right` | Plan: move the view right | ✓ |
| `y` | `plan.copy_text` | Plan: copy as the raw view shows it |  |
| `Y` | `plan.copy_json` | Plan: copy as the server sent it (its JSON, or its text) |  |
| `z` | `results.panel.maximize` | Results pane → zoom (maximise) / restore |  |
| `+` | `results.panel.grow` | Results pane → taller | ✓ |
| `-` | `results.panel.shrink` | Results pane → shorter | ✓ |
| `L` | `results.tab.next` | Result tabs → next |  |
| `H` | `results.tab.prev` | Result tabs → previous |  |
| `Esc` | `pane.back` | Back to the editor |  |
| `q` | `pane.back` | Back to the editor |  |

## `chart`

The Chart tab of the results pane (`c` in the grid, or its tab in the strip; it is drawn only once viewed): the fetched rows of the shown result as bars or lines, nothing run again. The arrows and `h`/`j`/`k`/`l` move the cursor along the bars or points (the other direction picks a series), `Enter` shows the point's row in the grid, `v`/`V` and the digits pick the kind, `x`/`s`/`b` choose the X column, the values and a column that splits them into series, `S` a logarithmic scale, `y`/`Y` copy the numbers as TSV or the drawing as text; a click picks a point, a kind or a column choice. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `h` | `chart.left` | Chart: cursor left | ✓ |
| `Left` | `chart.left` | Chart: cursor left | ✓ |
| `l` | `chart.right` | Chart: cursor right | ✓ |
| `Right` | `chart.right` | Chart: cursor right | ✓ |
| `k` | `chart.up` | Chart: cursor up | ✓ |
| `Up` | `chart.up` | Chart: cursor up | ✓ |
| `j` | `chart.down` | Chart: cursor down | ✓ |
| `Down` | `chart.down` | Chart: cursor down | ✓ |
| `g g` | `chart.first` | Chart: first point |  |
| `Home` | `chart.first` | Chart: first point |  |
| `G` | `chart.last` | Chart: last point |  |
| `End` | `chart.last` | Chart: last point |  |
| `Enter` | `chart.goto_row` | Chart: show the point's row in the grid |  |
| `v` | `chart.kind.next` | Chart: next kind |  |
| `V` | `chart.kind.prev` | Chart: previous kind |  |
| `1` | `chart.kind.bar` | Chart kind: bars |  |
| `2` | `chart.kind.hbar` | Chart kind: horizontal bars |  |
| `3` | `chart.kind.line` | Chart kind: line |  |
| `x` | `chart.pick_x` | Chart: choose the X column |  |
| `s` | `chart.pick_y` | Chart: choose the value columns (Y) |  |
| `b` | `chart.pick_by` | Chart: split the values into series by a column |  |
| `S` | `chart.log` | Chart: logarithmic scale on or off |  |
| `y` | `chart.copy_data` | Chart: copy its numbers as TSV |  |
| `Y` | `chart.copy_text` | Chart: copy the drawing as text |  |
| `c` | `results.chart` | Results → show as a chart / as rows |  |
| `z` | `results.panel.maximize` | Results pane → zoom (maximise) / restore |  |
| `+` | `results.panel.grow` | Results pane → taller | ✓ |
| `-` | `results.panel.shrink` | Results pane → shorter | ✓ |
| `L` | `results.tab.next` | Result tabs → next |  |
| `H` | `results.tab.prev` | Result tabs → previous |  |
| `Esc` | `pane.back` | Back to the editor |  |
| `q` | `pane.back` | Back to the editor |  |

## `changes`

The Changes tab of the results pane (`:changes`, `Space d p`, or its tab in the strip while the shown result has pending changes): one line per changed cell, every reason they can't be applied first, or (`s`) the statements that apply them. `j`/`k` select a line (scroll the statements), `Ctrl+D`/`Ctrl+U` half a page, `g g`/`G` the first and the last, `Enter` shows the line's row and column in the grid, `s` switches between the list and the statements for this run, `c` copies the statements as they would be sent. The `Space d` keys work here as in the grid. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `j` | `changes.down` | Changes: next line | ✓ |
| `Down` | `changes.down` | Changes: next line | ✓ |
| `k` | `changes.up` | Changes: previous line | ✓ |
| `Up` | `changes.up` | Changes: previous line | ✓ |
| `Ctrl+D` | `changes.half_down` | Changes: half a page down | ✓ |
| `PageDown` | `changes.half_down` | Changes: half a page down | ✓ |
| `Ctrl+U` | `changes.half_up` | Changes: half a page up | ✓ |
| `PageUp` | `changes.half_up` | Changes: half a page up | ✓ |
| `g g` | `changes.top` | Changes: first line |  |
| `Home` | `changes.top` | Changes: first line |  |
| `G` | `changes.bottom` | Changes: last line |  |
| `End` | `changes.bottom` | Changes: last line |  |
| `Enter` | `changes.goto` | Changes: show the line's row and column in the grid |  |
| `s` | `changes.view` | Changes: switch between the list and the SQL |  |
| `c` | `changes.copy_sql` | Changes: copy the SQL as it would be sent |  |
| `u` | `edit.undo` | Undo the last change of the result's cells |  |
| `Ctrl+R` | `edit.redo` | Redo the change of the result's cells undone last |  |
| `z` | `results.panel.maximize` | Results pane → zoom (maximise) / restore |  |
| `+` | `results.panel.grow` | Results pane → taller | ✓ |
| `-` | `results.panel.shrink` | Results pane → shorter | ✓ |
| `L` | `results.tab.next` | Result tabs → next |  |
| `H` | `results.tab.prev` | Result tabs → previous |  |
| `Esc` | `pane.back` | Back to the editor |  |
| `q` | `pane.back` | Back to the editor |  |

## `monitor`

The Monitor tab of a profile (`monitor.open`: `M` on a connection in the explorer, `:monitor`, the connection's menu): what its server says about its load and its sessions, read by a connection of the tab's own, only while the tab is shown. `1` the Overview (the server, its load as charts, the longest running sessions), `2` the Sessions, `3` the Locks (who waits for whom, root blockers first; `b` goes to the root blocker of the selected wait), `4` the Replication (what the server takes changes from, the servers that take changes from it, slots), `v` the next view; `i` shows the server in full over any view (`i` or `Esc` closes it); `j`/`k` select a session (a line in the Locks view; they scroll the Replication view, the server pane and the details), `s` sorts by the next column (`S` the other way; a click on a column's name sorts by it), `/` filters, `a` shows idle sessions too, `Enter` shows the session in full, `o` opens its statement in a new console (never run), `y` copies it (both the server's text), `f` shows statements laid out for reading or as the server sent them; `c` cancels its statement and `X` ends it (asked first: `y` sends, a dialog's `Enter` keeps it; refused on a read-only environment and on the monitor's own connection; on PostgreSQL the question names your own tab), `L` shows or hides the list of what was sent and what became of it; `p` pauses, `r` reads at once, `+`/`-` read more or less often. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `1` | `monitor.overview` | Monitor: Overview |  |
| `2` | `monitor.sessions` | Monitor: Sessions |  |
| `3` | `monitor.locks` | Monitor: Locks |  |
| `4` | `monitor.replication` | Monitor: Replication |  |
| `v` | `monitor.view.next` | Monitor: next view |  |
| `j` | `monitor.down` | Monitor: session below | ✓ |
| `Down` | `monitor.down` | Monitor: session below | ✓ |
| `k` | `monitor.up` | Monitor: session above | ✓ |
| `Up` | `monitor.up` | Monitor: session above | ✓ |
| `Ctrl+D` | `monitor.page_down` | Monitor: page down | ✓ |
| `PageDown` | `monitor.page_down` | Monitor: page down | ✓ |
| `Ctrl+U` | `monitor.page_up` | Monitor: page up | ✓ |
| `PageUp` | `monitor.page_up` | Monitor: page up | ✓ |
| `g g` | `monitor.first` | Monitor: first session |  |
| `Home` | `monitor.first` | Monitor: first session |  |
| `G` | `monitor.last` | Monitor: last session |  |
| `End` | `monitor.last` | Monitor: last session |  |
| `p` | `monitor.pause` | Monitor: pause / go on reading |  |
| `r` | `monitor.read` | Monitor: read now |  |
| `+` | `monitor.faster` | Monitor: read more often |  |
| `-` | `monitor.slower` | Monitor: read less often |  |
| `a` | `monitor.idle` | Monitor: show / hide idle sessions |  |
| `s` | `monitor.sort` | Monitor: sort by the next column |  |
| `S` | `monitor.sort_reverse` | Monitor: sort the other way |  |
| `/` | `monitor.filter` | Monitor: filter the sessions |  |
| `Enter` | `monitor.details` | Monitor: the session in full |  |
| `o` | `monitor.open_console` | Monitor: the session's statement in a new console |  |
| `y` | `monitor.copy_query` | Monitor: copy the session's statement |  |
| `f` | `monitor.format` | Monitor: show statements laid out for reading, or as sent |  |
| `b` | `monitor.root` | Monitor: the root blocker of the selected wait |  |
| `i` | `monitor.server` | Monitor: the server in full |  |
| `Esc` | `monitor.back` | Monitor: back (details, filter) |  |
| `c` | `monitor.cancel` | Monitor: cancel the session's statement |  |
| `X` | `monitor.terminate` | Monitor: end the session |  |
| `L` | `monitor.actions` | Monitor: show / hide the action list |  |

## `monitor.filter` [text]

The filter of the Monitor tab's sessions (`/`): the sessions whose user, database, application, client, state or statement contain the text, as it is typed; `Enter` keeps it, `Esc` too (`Esc` again in the list clears it). Inside `workspace`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Enter` | `monitor.back` | Monitor: back (details, filter) |  |
| `Esc` | `monitor.back` | Monitor: back (details, filter) |  |

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `relations`

A Relations tab (`relations.open`: `E` on a table, view or schema in the explorer, `E` in the grid, `:relations [schema.table]` or `:erd`): the starting table and the tables one link away, as cards (the tables it references on the left, those that reference it on the right) joined by lines, read from the keys the connection read (opening it sends nothing to the server). `j`/`k` walk the cards of a lane, `h`/`l` go to the lane on the left or right; the focused card, its lines and the key rows at both ends are lit. `Enter` starts again from the focused table, `Backspace` and `[` go back to the earlier start, `]` forward again, `c` changes the columns shown, `t` and `D` open the focused table's rows and DDL, `y` copies the focused line's join condition, `i` shows it in full, `<` `>` move the view, `/` searches tables and columns, `r` reads the keys again, `q` and `Esc` go back to the explorer. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `j` | `relations.down` | Relations: next card in the lane | ✓ |
| `Down` | `relations.down` | Relations: next card in the lane | ✓ |
| `k` | `relations.up` | Relations: previous card in the lane | ✓ |
| `Up` | `relations.up` | Relations: previous card in the lane | ✓ |
| `h` | `relations.left` | Relations: the lane on the left | ✓ |
| `Left` | `relations.left` | Relations: the lane on the left | ✓ |
| `l` | `relations.right` | Relations: the lane on the right | ✓ |
| `Right` | `relations.right` | Relations: the lane on the right | ✓ |
| `g g` | `relations.first` | Relations: first card of the lane |  |
| `Home` | `relations.first` | Relations: first card of the lane |  |
| `G` | `relations.last` | Relations: last card of the lane |  |
| `End` | `relations.last` | Relations: last card of the lane |  |
| `Ctrl+D` | `relations.half_down` | Relations: half a page down the lane | ✓ |
| `Ctrl+U` | `relations.half_up` | Relations: half a page up the lane | ✓ |
| `Enter` | `relations.start` | Relations: start again from the focused table |  |
| `Backspace` | `relations.back` | Relations: back to the earlier start |  |
| `[` | `relations.back` | Relations: back to the earlier start |  |
| `]` | `relations.forward` | Relations: forward to the later start |  |
| `c` | `relations.density` | Relations: columns shown (every column, keys only, table names) |  |
| `t` | `relations.table` | Relations: the focused table's rows in a table tab |  |
| `D` | `relations.ddl` | Relations: the focused table's DDL in a DDL tab |  |
| `y` | `relations.copy_join` | Relations: copy the focused line's join condition |  |
| `i` | `relations.details` | Relations: the focused line in full |  |
| `I` | `relations.notes` | Relations: the notes on what the keys cannot tell |  |
| `<` | `relations.pan_left` | Relations: move the view left | ✓ |
| `>` | `relations.pan_right` | Relations: move the view right | ✓ |
| `/` | `relations.search` | Relations: search tables and columns, start at a hit |  |
| `n` | `relations.next_hit` | Relations: start at the next hit of the search |  |
| `N` | `relations.prev_hit` | Relations: start at the previous hit of the search |  |
| `e` | `relations.export` | Relations: export as Mermaid or D2, to a file or the clipboard |  |
| `r` | `relations.read` | Relations: read the keys again |  |
| `q` | `relations.leave` | Relations: back to the explorer |  |
| `Esc` | `relations.leave` | Relations: back to the explorer |  |

## `welcome`

The welcome panel shown while there is no connection profile. Inside `nav`.

| Keys | Action | Description | R |
|---|---|---|---|
| `n` | `conn.new` | New connection profile |  |
| `Enter` | `conn.new` | New connection profile |  |
| `q` | `app.quit` | Quit |  |
| `X` | `tips.dismiss_onboarding` | Hide the first steps of the welcome panel |  |

## `editor.vim.normal` [editor]

Query editor, vim Normal mode (`i` starts typing). Inside `nav`.

Reserved (vim): `h` `j` `k` `l` `w` `W` `b` `B` `e` `E` `g e` `g E` `0` `^` `$` `g g` `G` `f` `F` `t` `T` `;` `,` `%` `{` `}` `(` `)` `[` `]` `H` `M` `L` `Left` `Right` `Up` `Down` `Home` `End` `d` `c` `y` `>` `<` `=` `g ~` `g u` `g U` `1` `2` `3` `4` `5` `6` `7` `8` `9` `.` `"` `x` `X` `D` `C` `Y` `s` `S` `r` `R` `p` `P` `u` `Ctrl+R` `J` `g J` `~` `i` `a` `I` `A` `o` `O` `v` `V` `Ctrl+V` `Esc` `/` `?` `n` `N` `*` `#` `g *` `g #` `m` `'` `` ` `` `g c` `&` `g &` `Ctrl+D` `Ctrl+U` `Ctrl+F` `Ctrl+B` `z z` `z t` `z b` `z Enter` `q`

## `editor.vim.visual` [editor]

Query editor, vim Visual mode (`v` by character, `V` by line, `Ctrl+V` by block). Inside `nav`.

Reserved (vim): `h` `j` `k` `l` `w` `W` `b` `B` `e` `E` `g e` `g E` `0` `^` `$` `g g` `G` `f` `F` `t` `T` `;` `,` `%` `{` `}` `(` `)` `[` `]` `H` `M` `L` `Left` `Right` `Up` `Down` `Home` `End` `d` `c` `y` `>` `<` `=` `g ~` `g u` `g U` `1` `2` `3` `4` `5` `6` `7` `8` `9` `.` `"` `x` `X` `D` `C` `Y` `s` `S` `r` `R` `p` `P` `u` `Ctrl+R` `J` `g J` `~` `i` `a` `I` `A` `o` `O` `v` `V` `Ctrl+V` `Esc` `/` `?` `n` `N` `*` `#` `g *` `g #` `m` `'` `` ` `` `g c` `&` `g &` `Ctrl+D` `Ctrl+U` `Ctrl+F` `Ctrl+B` `z z` `z t` `z b` `z Enter` `q`

## `editor.vim.insert` [editor] [text]

Query editor, vim Insert mode: typing (`Esc` goes back to Normal). Inside `workspace`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Ctrl+N` | `editor.complete` | Show completions |  |
| `F4` | `editor.complete` | Show completions |  |

Reserved (vim Insert): `Esc` `Enter` `Tab` `Backspace` `Delete` `Left` `Right` `Up` `Down` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+R` `Ctrl+P`

## `editor.vim.search` [editor] [text]

The search prompt of `/` and `?` on the editor's last line: `Enter` searches, `Esc` goes back to where the cursor was. Inside `workspace`.

Reserved (vim search): `Esc` `Enter`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `editor.ddl` [editor]

A DDL tab in vim Normal mode: its text is read-only (moving, selecting, searching and yanking work; edits are refused); `r` reads it again, `o` opens it in a new console. Inside `editor.vim.normal`.

| Keys | Action | Description | R |
|---|---|---|---|
| `r` | `ddl.reload` | DDL tab: read the DDL again |  |
| `o` | `ddl.open_console` | DDL tab: open the DDL in a new console |  |

## `overlay.commands` [text]

The `:` command line: commands with arguments, and a search over every action; a click runs an entry, the wheel moves the selection. Inside `root`.

Reserved (command line): `Esc` `Enter` `Up` `Down` `Ctrl+P` `Ctrl+N` `Tab` `Shift+Tab`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.quick_connect` [text]

Quick connect: a fuzzy list of the connection profiles; a click picks a row (on `▸` it lists the databases), the wheel selects, the pointer only highlights. Inside `root`.

Reserved (quick connect): `Esc` `Enter` `Up` `Down` `Ctrl+P` `Ctrl+N`

Reserved (quick connect: databases and schemas): `Right` `Left`

Reserved (text input): `Backspace` `Delete` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.tab_list` [text]

The tab list (`Space t t`, `:tabs`, `:ls`, `:buffers`): the open tabs, the most recently active first, then the tabs closed in this run. Typing filters by name, connection, database, schema, kind or number; the arrows, `Ctrl+N`/`Ctrl+P` and `Tab` move, `Enter` goes to the tab (brings a closed one back), `Ctrl+D` closes the selected tab (asking as `Ctrl+W` does), `Esc` closes the list (`Backspace` on an empty filter does not). A click picks an entry, the wheel selects, the pointer only highlights. Inside `root`.

Reserved (tab list): `Down` `Up` `Ctrl+N` `Ctrl+P` `Tab` `Shift+Tab` `Enter` `Esc` `Ctrl+D`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.profile_form` [text]

Connection profile form (also the SSH tunnel, environment, default rules and Startup SQL forms). `Esc` or Cancel closes it; with changes not saved it asks first (`Enter` keeps editing, `y` discards), and so does quitting the app while it is open (`y` discards and the quit goes on). With the mouse: a click focuses a field (in a text, the cursor goes there), picks a value, opens the list of a `value ▾`, steps a `‹ value ›` (its arrows; the value opens a list), switches the section or presses a button. A Startup SQL list (the preset form's statements, a profile's own startup SQL) has one statement per row: `Enter` after a filled row adds one below, on an empty row removes it and moves on; `↑`/`↓` go from row to row and leave the list at its first and last; `Tab` leaves it; `Backspace` on an empty row and `Ctrl+D` remove a row; a paste of several statements makes a row of each. With the mouse: a click on a row puts the cursor there, `×` removes it, "+ Add statement" adds one at the end (both on the release), the wheel scrolls a list longer than its room. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Ctrl+O` | `form.pick_key_file` | Browse for a file |  |
| `Ctrl+B` | `form.save_as_tunnel` | Profile form: save this profile's SSH tunnel as a tunnel preset |  |
| `Ctrl+E` | `form.session_view` | Profile form: what its sessions would start with (its values, saved or not) |  |

Reserved (profile form): `Tab` `Shift+Tab` `Down` `Up` `Enter` `Esc` `Ctrl+S` `Ctrl+T` `Ctrl+N` `Ctrl+P`

Reserved (profile form: Startup SQL list): `Ctrl+D`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.settings`

The settings screen: one list by category, each setting with its description; a click selects a row and its `‹`/`›` change the value, the wheel selects, the pointer only highlights. Inside `root`.

Reserved (settings screen; c on the theme row: copy the theme to a new theme file): `j` `k` `Down` `Up` `h` `l` `Left` `Right` `Enter` `Space` `Esc` `q` `c`

## `overlay.export` [text]

The export dialog (`results.export`, `:export` alone): the rows (every row, the rows fetched, the selection while there is one), the format, CSV's options and the file. `Tab`/`Shift+Tab` and the arrows move between the fields, `Enter` or `Space` on a value lists what it can be (`←`/`→` step through them), `Space`, `Enter` or `←`/`→` tick the header line, `Enter` in a text field or `Enter`/`Space` on Export exports (on Cancel: closes), `Esc` cancels. Under the rows it says how they will be read, under the format what it cannot do here (a format that comes later, an INSERT or UPDATE the result's keys do not allow, struck through in the list). In the file's field `Tab` first completes a name (again: lists the names, then puts each in turn); `[Browse…]` picks where the file goes in a tree. A click focuses a field, puts the cursor in a text, opens a value's list or ticks the checkbox; Export and Cancel act on the release. Opened from the explorer (`results.export` or the row's `Export tables…` on a table, a view, the Tables or Views group or a schema) it exports tables, each to a file of its own: `Enter` or a click on Tables opens the checklist of the schema's tables and views (`j`/`k` and the arrows move, `Space` or a click ticks, `a` ticks every row shown or none, `/` filters, `Enter` keeps the ticks, `Esc` drops them, the wheel scrolls), and the folder's `[Browse…]` picks a folder. Export asks once before it replaces files already there and before it reads views or reads in one statement in a read-only or prod-like environment (`Enter` keeps or cancels, `y` goes on); the dialog then shows the export's progress: `Esc` or Hide hides it (the status bar counts on; a click there, `:export` or `Space r e` shows it again), `Ctrl+C` or Stop asks before it stops (`Enter` keeps going, `y` stops), `j`/`k` scroll the tables, and at the end `Enter` or Close closes the summary. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Ctrl+O` | `export.pick_path` | Export dialog: pick where the file goes |  |

Reserved (export dialog): `Tab` `Shift+Tab` `Down` `Up` `Enter` `Esc`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.import` [text]

The import dialog (`explorer.import`, `:import`), in three steps. File: `Tab`/`Shift+Tab` and `↑`/`↓` move between the fields (in the file's field `Tab` first completes a name), `Enter` or `Space` on a value lists what it can be, `←`/`→` step through it, `Enter` in a text field goes on. Columns: `j`/`k` and the arrows move over the table's columns, `Enter` chooses the file's column for one, `Space` leaves it out, `Tab` moves to the buttons, `Esc` goes back. Check: every value of the file is checked and nothing is written; `j`/`k` move over the problems and `c` copies them. Without a problem it shows the review: only `y` (or a click on its button) imports, `Enter` and `Esc` go back. While the rows go in `Esc` hides the dialog (the status bar counts on; a click there or `:import` shows it again) and `Ctrl+C` or Stop asks before it stops, with no row kept. The report: `c` copies it, `Enter` or `Esc` closes it. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Ctrl+O` | `import.pick_file` | Import dialog → pick the file in a tree |  |

Reserved (import dialog): `Tab` `Shift+Tab` `Down` `Up` `Enter` `Esc`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.filter`

The filter and sort dialog of a table tab (`f` or `Space r f` on the grid's column, `Space r A`, `⋯ Advanced` on the query bar), centred over the screen (the whole screen on an 80 x 24 terminal): the table's columns on the left (`↑`/`↓`, `j`/`k`, `g`/`G`; `/` narrows them by name, `s` cycles the column's sort, `→` goes to its conditions), the selected column's conditions on the right (`Space` on an operator opens the list of operators, those the column cannot take dimmed with why; `→` to its value; `x` or `Delete` takes it out; `+ add condition`, then the sort line: `←`/`→` none, up, down, `<`/`>` its place in the order), and under them the `Where` chips (every term of the condition, as sent; `x` takes one out, `Space` goes to its column), the `Order` keys, the `Limit` field and the `SQL` toggle. `Tab` and `Shift+Tab` move between these parts. `Enter` applies the draft and runs the table's query as any run of the tab (checked first; a refusal keeps the dialog open, says why and underlines the part refused; a question opens above it), `Esc` closes without applying (an open list or the search first), `Ctrl+Z` or `u` undoes a step (with none left: the change applied last), `X` clears every condition and the order, `Q` shows the SQL in the right pane in place of the column's lines (the statement, then its fields, then closed again), `Ctrl+R` lists this table's earlier filters (picked: into the draft, nothing runs until `Enter`). Terms the dialog did not change are sent as they were written; a condition still waiting for its value is not sent. The SQL view shows first the statement as it would be sent, read only (the key the app adds to make the order total dimmed), then two fields, `WHERE` and `ORDER BY`, holding the draft's condition and order: what is typed there is read back when the field is left, the view closes (`Esc`, or `Q` outside the fields) or the draft is applied (a condition typed is read again as terms, an `OR` or a function making an expression chip; an order that is not one keeps the view open, its error underlined). `Open in editor` (`Space` on it) puts the draft's statement, checked as `Space r v` checks it, in a new console without running it. A condition of the query bar opens the same dialog as a small popup under it, on that column alone: its conditions, values and sort line as above, the hint line on its border; `Tab`, `Shift+Tab`, `←` and `↑` past the top stay in it, `X`, `Q` and `Ctrl+R` are the whole dialog's; `Enter` applies, `Esc` or a click outside closes it without applying, and `A` or `⋯ Advanced` turns it into the whole dialog, the draft and its undo kept. `WHERE` and `+` of the bar open the column list of a new condition (`/` searches it): `Enter` picks the column, the popup becoming that column's with a new condition waiting for its value. The count of the conditions left out of the bar opens their list, one a line: `Enter` opens one in its column's popup (an expression in the whole dialog), `+` adds one, `x` takes it out and runs the query again as the bar's `×` does (the other conditions sent as they were written; the list closes once the statement is sent). `ORDER BY` (`Space r o`) opens the order: its keys first, then the other columns; `Space` turns a key's direction (another column becomes the last key), `J`/`K` move a key, `x` takes it out, the clause sent underneath with the key the app adds dimmed. The column count (`Space r c`) opens the columns: `Space` (`C`) hides one from the grid or shows it again, `a` shows them all (a hidden key column is still read); `Enter` applies, without a run when only the hidden columns changed. The rows (`Space r r`) open the page shown and the count: the previous and the next page, the planner's estimate and the exact count (as `#`, each dimmed with why when it would be refused), the last count with its kind and the paging's state; `Enter` does the item and the popup stays. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Enter` | `filter.apply` | Filter dialog → apply and close |  |
| `Esc` | `filter.cancel` | Filter dialog → close without applying |  |
| `Ctrl+Z` | `filter.undo` | Filter dialog → undo a step |  |
| `u` | `filter.undo` | Filter dialog → undo a step |  |
| `X` | `filter.clear_all` | Filter dialog → clear every condition and the order |  |
| `Q` | `filter.sql` | Filter dialog → show or hide the statement |  |
| `#` | `filter.count` | Filter dialog → count the column's values exactly |  |
| `A` | `filter.advanced` | Filter popup → the whole filter dialog, the draft kept |  |
| `Ctrl+R` | `table.filter.history` | Table → earlier filters of this table |  |

Reserved (filter dialog): `Tab` `Shift+Tab` `Up` `Down` `Left` `Right` `Home` `End` `j` `k` `h` `l` `g` `G` `s` `/` `Space` `C` `x` `Delete` `<` `>`

## `overlay.filter.field` [text]

A text field of the filter dialog: the column search, a condition's value, the limit, the SQL view's `WHERE` and `ORDER BY`. Characters are typed; `Enter` applies (in the search: keeps the column found), `Esc` closes the dialog (the search, the SQL view: closes it), `Ctrl+Z` undoes a step (typing in one field is one step; in the SQL view what is typed and not read back yet goes first), `Ctrl+R` lists the earlier filters. In the SQL view's fields `Ctrl+Space` completes as `:where` and `:orderby` do (a list that opened by itself takes `Enter` and `Tab` only once moved in), `↑`/`↓` go from field to field. In a value, `←` at its start goes back to the operator and `↑`/`↓` to the line above or below; a list's values are separated by commas; on a number column a plain number is written as a number, anything else as a string. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `Enter` | `filter.apply` | Filter dialog → apply and close |  |
| `Esc` | `filter.cancel` | Filter dialog → close without applying |  |
| `Ctrl+Z` | `filter.undo` | Filter dialog → undo a step |  |
| `Ctrl+R` | `table.filter.history` | Table → earlier filters of this table |  |
| `Ctrl+Space` | `editor.complete` | Show completions |  |

Reserved (filter dialog): `Tab` `Shift+Tab` `Up` `Down`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.chooser`

A list to pick from: a profile's colour, icon or folder, a chart's columns (the values' list stays open: `Enter` adds or removes one); a click picks a row, the wheel selects, the pointer only highlights. Inside `root`.

Reserved (chooser): `j` `k` `Down` `Up` `Enter` `/` `Esc` `q`

## `overlay.chooser.filter` [text]

The `/` filter of a list to pick from. Inside `root`.

Reserved (chooser filter): `Esc` `Enter` `Down` `Up`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.picker` [text]

A list to pick from with a typed filter: a field of the profile form (`Enter` on it: its driver, SSL mode, password storage, bastion login and its secret's storage, SSH tunnel or environment), each value with what it means; the tunnel's and the environment's end with the entry that makes a new one ("New SSH tunnel…", "New environment…"), and a value that cannot be picked (a driver the app has none for, the keychain while it does not work) is struck through. Typing filters it as the action menu is filtered; the arrows, `Ctrl+N`/`Ctrl+P` and `Tab` move, `Enter` picks, `Esc` closes it and changes nothing. A click picks a row, the wheel selects, the pointer only highlights. Inside `root`.

Reserved (list picker): `Down` `Up` `Ctrl+N` `Ctrl+P` `Tab` `Shift+Tab` `Enter` `Esc`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.name_input` [text]

A name to type: a new or renamed folder, or a new database file; OK and Cancel take a click. Inside `root`.

Reserved (name input): `Enter` `Esc`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.script_tree`

The folder tree of the saved queries (save as, open), of the file system (a file of the profile form: the SSH key file, the database file, a TLS file; where an export goes) or of folders only (the folder chooser): the tree has the keyboard. `j`/`k` and the arrows move; `l`/`Right` opens the selected folder (one of the file system is read first); `h`/`Left` closes an open folder, else selects the folder the row is in. In a file system tree, `h`/`Left` on `../` or on the folder shown (and `l`/`Right` on `../`) goes up to the parent of the folder shown. `Enter`: save as saves into the selected folder, the folder chooser picks it; the other trees open or close a folder, go up on `../`, and pick a file (the saved query to open, the file of the profile form's field, the file the export replaces). In the export tree the top row (`Enter`) and `Ctrl+S` (any folder) save there; `.` shows hidden names there and in the trees of the profile form's files other than the key file; `n` makes a folder (save as, folder chooser, export), and in the database file tree a new, empty database file (its name asked for, then picked). `Tab` (and `/` in the folder chooser and the export tree) gives the keyboard to the name or filter field; `Esc` closes (`q` too in the folder chooser and the export tree). The mouse: a click selects a row, one on a folder's arrow opens or closes it; a second click on the selected row does what `Enter` does there, except in save as, where it only opens or closes a folder, and in the key file tree, where a path typed in the field is taken only by `Enter`; the wheel scrolls. Inside `root`.

Reserved (tree): `j` `k` `h` `l` `Up` `Down` `Left` `Right` `Enter` `n` `/` `q` `Tab` `Shift+Tab` `Esc` `.` `Ctrl+S`

## `overlay.script_tree.name` [text]

The folder tree of the saved queries: its name field (save as) or filter (open); of the folder chooser: its filter; of the file system: its filter, where a text with `/` or a leading `~` is a path `Enter` goes to. While the field is empty, `Left`/`Right` on a folder or file act as in the tree: they close or open the folder, `Left` selects the folder the row is in. Inside `root`.

Reserved (tree: name or filter): `Up` `Down` `Enter` `Tab` `Shift+Tab` `Esc` `Ctrl+S`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.context_menu` [text]

The action menu: a right click (an explorer node, the grid, a tab, the editor) opens it at the pointer; `Space Space`, `Shift+F10` or the Menu key next to the selection, `Space t m` under the active tab. The selection's actions come first, then the pane's, each with its key in that pane. Typing filters it (when nothing in it matches, every action is searched); the arrows, `Ctrl+N`/`Ctrl+P` and `Tab` move, `Enter` runs, `Esc` closes (`Backspace` on an empty filter does not); a shown key that is not a character (`Ctrl+…`, `F…`) runs its item; the pointer selects the item under it. Inside `root`.

Reserved (action menu): `Down` `Up` `Ctrl+N` `Ctrl+P` `Tab` `Shift+Tab` `Enter` `Esc`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.password` [text]

Password prompt; a click on the field, the checkbox, OK or Cancel. Inside `root`.

Reserved (password prompt): `Esc` `Enter` `Tab` `Shift+Tab`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `overlay.confirm`

Yes/no confirmation: `y` does it; Enter keeps what the answer would lose (quit, delete, disconnect, close, switch, replace, discard); for a copy it says yes. A button acts on its release (pressed and released on it, not right after the question appeared) and does what its key does; the pointer only lights its background (Enter stays on the safe one). Inside `root`.

Reserved (confirmation (Enter keeps what would be lost)): `y` `n` `Enter` `Esc`

## `overlay.run_confirm`

Before statements that may do harm run: each is listed; Cancel has the focus, `y` or Enter on Run runs them, as a click on Run does (the pointer does not move the focus). Inside `root`.

Reserved (run confirmation (Cancel has the focus)): `y` `n` `Enter` `Esc` `Tab` `Shift+Tab` `Left` `Right` `h` `l`

## `overlay.tx_summary`

What the open transaction did (its statements that may have written, rows, time; how long it has been open and idle): `c` commits, `r` rolls back, `Esc` closes; a click on a button does what its key does. Inside `root`.

Reserved (transaction summary): `c` `r` `Esc` `q` `Enter` `j` `k` `Down` `Up`

## `overlay.edit_preview`

The statements an Apply is about to send, when they must be seen first (a choice among identical rows, an Apply whose result is not known, an environment that confirms writes); Cancel has the focus: `y` applies, `c` copies the statements, `1`/`a` answer which of several identical rows a change is for, `j`/`k` scroll, `Esc` or `Enter` closes; a click on a button does what its key does. While the changes are applied the dialog says so, and the query's cancel key cancels; it closes once they are applied, else it says why nothing was. After an Apply whose result is not known, the first `y` warns and the second applies again. Inside `root`.

Reserved (pending changes preview): `y` `c` `1` `a` `Esc` `q` `Enter` `j` `k` `Down` `Up`

## `overlay.session_view`

What a profile's query sessions start with (`:session` or `:startup`; in the profile form `Ctrl+E`, for its unsaved values), in the order they are applied, each with where it comes from: the app's limits, the Startup SQL's statements, the profile's own; behind a pooler in transaction mode, how each PostgreSQL statement goes there. `j`/`k` scroll, `Esc` closes; a click on Close closes too. Inside `root`.

Reserved (session settings): `Esc` `q` `Enter` `j` `k` `Down` `Up`

## `overlay.whats_new`

The release notes this build carries (`:whatsnew`; once by itself after an update, unless `[updates] whats_new = "off"`), newest version first: `j`/`k` scroll a row, `Ctrl+D`/`Ctrl+U` half a page, `PageDown`/`Space`/`PageUp` a page, `g`/`G` to the top or the end, `]`/`[` to the next or previous version, `Esc`, `q` or `Enter` closes; the wheel scrolls and a click on Close closes. Inside `root`.

Reserved (what's new): `Esc` `q` `Enter` `j` `k` `Down` `Up` `Ctrl+D` `Ctrl+U` `PageDown` `PageUp` `Space` `g` `G` `Home` `End` `]` `[`

## `overlay.update_notice`

A newer release is out (at launch, from the last check; or `:update`): the version, the command that updates this install, and how to turn the checks off. Close has the focus: `Enter` presses the focused button, `Esc` or `q` closes (told again after a week), `s` skips this version, `o` turns the checks off (`[updates] check = "off"`); `Tab`, the arrows and `h`/`l` move the focus; a click on a button does what its key does. `:update` also names this install and the others on your `PATH`; without a newer release it says what the last check found, and has Close only. Inside `root`.

Reserved (the update notice (Close has the focus)): `Esc` `q` `Enter` `s` `o` `Tab` `Shift+Tab` `Left` `Right` `h` `l`

## `overlay.unknown`

What of the config file this version does not know, with its line and what follows (`:unknown`, or `Enter` on the explorer's line about it or on a connection that stays closed for it). It only tells: `j`/`k` go through the list, `g`/`G` to its first or last one, the wheel and a click select one too; `Esc`, `q` or `Enter` closes, as a click on Close does. Inside `root`.

Reserved (what is not known in the config file): `Esc` `q` `Enter` `j` `k` `Down` `Up` `g` `G` `Home` `End`

## `overlay.icons_ask`

Whether the terminal shows the Nerd Font icons (asked once, with a preview); No has the focus; a click on Yes or No answers. Inside `root`.

Reserved (the icons question (No has the focus)): `y` `n` `Enter` `Esc` `Tab` `Shift+Tab` `Left` `Right` `h` `l`

## `overlay.busy`

A notice that waits for background work (the launch-time move of passwords to the keychain); `Ctrl+C` quits there too. Inside `root`.

| Keys | Action | Description | R |
|---|---|---|---|
| `q` | `app.quit` | Quit |  |

## `overlay.cell_viewer`

Cell value viewer. Inside `workspace`.

Reserved (cell viewer): `j` `k` `Down` `Up` `PageDown` `PageUp` `Space` `g g` `G` `Esc` `q`

## `overlay.cell_editor` [text]

The editor of a cell's value of several lines (a value with line breaks, a JSON column's, or `Ctrl+L` in the cell editor), in a box over the screen: the query editor's vim modes, its `/` search, `:s` and registers (a yank goes to the system clipboard as `[editor] clipboard` says). In Normal mode `Enter` or `:w` (`:wq`, `:x`) keeps the text, as `Enter` in the cell editor does (line breaks as typed); `Esc` or `:q` (`:q!`) cancels. With cells of one column selected, each takes the value, as one change. A click outside the box or the wheel closes it, changing nothing. Inside `root`.

Reserved (cell editor of several lines): `Esc` `Enter` `Tab` `Backspace` `Delete` `Left` `Right` `Up` `Down` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+R` `Ctrl+P` `Ctrl+V` `Ctrl+D` `Ctrl+F` `Ctrl+B`

## `overlay.completion` [text]

Completion popup in the editor (keys it does not use go to the editor). Inside `root`.

Reserved (completion popup): `Up` `Down` `Ctrl+P` `Ctrl+N` `Tab` `Enter` `Esc`

## `overlay.which_key`

Which-key popup of an unfinished leader sequence (other keys continue the sequence). Inside `root`.

Reserved (which-key popup): `Esc` `Backspace`

## `overlay.help`

Keyboard help: one list of every context; the sections of the context it was opened from come first, open; the pointer selects the row under it. Inside `root`.

Reserved (keyboard help): `j` `k` `Down` `Up` `PageDown` `PageUp` `Enter` `l` `Right` `h` `Left` `/` `Esc` `q`

## `overlay.help.filter` [text]

The `/` filter of the keyboard help. Inside `root`.

Reserved (keyboard help filter): `Esc` `Enter` `Down` `Up`

Reserved (text input): `Backspace` `Delete` `Left` `Right` `Home` `End` `Ctrl+W` `Ctrl+U` `Ctrl+A`

## `status.ask`

The status bar's one-line question before an Apply of a result's changes: `y` applies them; any other key, a click or a paste cancels, and does nothing else. Inside `root`.

Reserved (the status bar's question: y does it (c or 1: text with commas read as CSV or one column), any other key cancels): `y` `c` `1`

## Command line only

Actions without a default key (the command line finds them by name).

| Action | Description |
|---|---|
| `tunnel.new` | New SSH tunnel (shared by profiles) |
| `env.new` | New environment (rules, colour and badge that profiles share) |
| `session.new` | New Startup SQL (settings a profile's sessions start with) |
| `session.show` | What a profile's sessions start with, and where each setting comes from |
| `ui.language.en` | Change language → English |
| `ui.language.ko` | Change language → Korean |
| `ui.language.auto` | Change language → Auto (system locale) |
| `ui.icons.toggle` | Nerd Font icons → on/off |
| `ui.icons.on` | Nerd Font icons → on |
| `ui.icons.off` | Nerd Font icons → off |
| `ui.icons.auto` | Nerd Font icons → ask again (with a preview) |
| `secrets.default.auto` | New profiles' password → auto (keychain when available) |
| `secrets.default.keychain` | New profiles' password → OS keychain |
| `secrets.default.file` | New profiles' password → secrets file |
| `secrets.default.command` | New profiles' password → command |
| `secrets.default.env` | New profiles' password → environment variable |
| `secrets.default.prompt` | New profiles' password → prompt on every connect |
| `help.all` | Keyboard help: expand all |
| `app.whats_new` | What's new: the release notes of this version and the ones before |
| `app.unknown` | Unknown settings: what of the config file this datarig does not know |
| `app.status_message` | The last status bar message, whole |
| `app.update` | Update: what the update check knows, and how to update |
| `explorer.context_menu` | Explorer: actions of this node (menu) |
| `ddl.copy` | DDL tab: copy the whole DDL |

<!-- ANCHOR_END: contexts -->

## `:` commands

<!-- ANCHOR: commands -->

Type them after `:` (or `Ctrl+K`). `Tab`/`Shift+Tab`, `↑`/`↓` or `Ctrl+N`/`Ctrl+P` pick an entry, `Enter` runs it (a command that still needs its argument is completed instead), `Esc` or `Backspace` on an empty line closes. Text that is not a command searches the actions by name. A command that cannot run shows an error and the line stays open.

Editor commands (from the editor, `:` starts the line with `'<,'>` in Visual mode and with `.,.+2` after a count of 3, as Vim does; the command runs in the active tab's editor):

- A line range alone goes to its last line (the first non-blank): `:12`, `:$`, `:+3`, `:-`, `:'a`. Addresses are a number, `.`, `$`, `'x` (a mark: `'a`-`'z`, `'<`, `'>`, `''`, `'.`), each with `+n` / `-n`; `a,b`, `a;b` (the second counted from the first) and `%` (every line).
- `:[range]s/pattern/replacement/[flags]` (`:substitute`) replaces in the range's lines (the cursor's line without one) as one undo step; the cursor goes to the last line changed. The pattern is a Rust regular expression, as in search (an empty one is the last search's), and becomes the last search. The replacement is Vim's: `&` or `\0` the match, `\1`-`\9` a group (an absent one is empty), `~` the previous replacement, `\r` a line break (`\n` too; in Vim it is a NUL), `\t` a tab, `\u` `\l` the next character upper or lower case, `\U` `\L` up to `\E` or `\e`, a backslash before any other character that character (`\&`, `\~`, `\\`, the delimiter); `$1` is plain text. Flags: `g` (every match in a line), `i` / `I` (ignore case, or not), `e` (no error when nothing matches), `&` first (the last flags again); `c` (confirm) is not supported and says so. Any delimiter that is not a letter, digit, blank, `\`, `"` or `|` works (`:s#a/b#c#`). `:s` alone and `:&` repeat the last `:s` without its flags, `:&&` with them. Nothing matched: "Pattern not found".
- `:[range]format` formats the range's lines (`:'<,'>format`, `:%format`); `:format` without a range, and `Space e f` (`editor.format`), format the statement under the cursor or the Visual selection. The formatter is never run on its own. It changes only the layout: where lines break, the indent (`[editor] format_indent`) and, if asked, the case of keywords (`[editor] format_keyword_case`). Names, strings, comments and dollar-quoted bodies stay as written. When its result would differ in anything else (an operator written apart, strings joined across a line break, `U&'…'`, a psql `\command`) it changes nothing and says on which line. One format is one undo step.

An editor command closes the line; what went wrong is said in the status bar.

| Command | Aliases | Description |
|---|---|---|
| `:conn <profile>` | `:connect` | Connect to a profile |
| `:set <setting>=<value>` |  | Change a setting |
| `:help` | `:h` | Keyboard help |
| `:run` |  | Run statement under cursor |
| `:cancel` |  | Cancel running query |
| `:quit` | `:q` | Close the tab (on the last tab: quit) |
| `:qall` | `:qa` `:quitall` | Quit |
| `:w [name]` | `:write` | Save (a console asks for a name; with a name: save as a query, with a path: as a file) |
| `:wq [name]` | `:x` | Save, then close the tab (on the last tab: quit) |
| `:e [name]` | `:edit` | Open a saved query, or a file by its path (/, ~, ./, ../) |
| `:e!` | `:edit!` | Reload the file from disk (asks when there are changes not saved to it) |
| `:tabnew` | `:new` | New console tab |
| `:tabclose` |  | Close tab |
| `:tabduplicate` |  | Duplicate tab |
| `:tabs` | `:ls` `:buffers` | List tabs |
| `:tabmove [N / +N / -N / $]` | `:tabm` | Move this tab (:tabmove N: after tab N, 0 first; +N / -N: N places; alone: last) |
| `:recover` |  | Bring back a closed console (also from earlier runs) |
| `:settings` |  | Open the settings |
| `:copy <format>` |  | Copy the selected range, or every fetched row, as… (:copy &lt;format> [selection\|all]) |
| `:use [db][.schema]` |  | Choose this tab's database and schema |
| `:nohlsearch` | `:noh` `:nohl` | Clear the search highlight in the editor (until the next search) and end the result grid's search |
| `:suspend` | `:sus` `:stop` | Suspend datarig (the shell's fg brings it back) |
| `:format` |  | Format the statement under the cursor or the selection (only its layout) |
| `:ddl [schema.name]` |  | Show the DDL of the explorer's object, the table tab's table, or a name (:ddl [schema.name]) |
| `:monitor [profile]` |  | Open the server monitor of the explorer's or the active tab's connection, or of one by name (:monitor [connection]) |
| `:relations [schema.table]` | `:erd` | Show the links of the explorer's table or schema, the table under the editor's cursor, the table tab's table, or a table by name (:relations [schema.table], :erd) |
| `:explain [analyze]` |  | The plan of the statement under the cursor (:explain analyze runs and measures it; a write is rolled back) |
| `:theme copy <from> <name> / new <name> / update [<name>]` |  | Write a theme file: a full copy of a theme, a new one to fill in, or the tokens a file does not list |
| `:export [format] [all / fetched / selection] [delim= quote= header= null=] [path]` |  | Export the result to a file: alone, the export dialog; else every row by default, the format from the file's extension (:export [format] [all\|fetched\|selection] [delim=… quote=… header=… null=…] [path]) |
| `:import` |  | Import a CSV, TSV or JSON file into the table under the explorer's cursor, or show the import that runs |
| `:commit` |  | Commit the open transaction |
| `:rollback` | `:rb` | Roll back the open transaction |
| `:tx` |  | What the open transaction did |
| `:session` | `:startup` | What a profile's sessions start with, and where each setting comes from |
| `:changes` |  | Show changes |
| `:apply` |  | Apply the pending changes (asked first) |
| `:discard` |  | Drop every pending change of the result |
| `:message` | `:msg` | The last status bar message, whole |
| `:whatsnew` |  | What's new: the release notes of this version and the ones before |
| `:unknown` |  | Unknown settings: what of the config file this datarig does not know |
| `:update` |  | Update: what the update check knows, and how to update |
| `:where [condition]` |  | Filter the table tab's rows on the server and run it again (:where &lt;condition>; alone: no filter) |
| `:orderby [column ASC / DESC, …]` |  | Sort the table tab's rows on the server and run it again (:orderby &lt;column> [ASC\|DESC], …; alone: no order) |
| `:filter clear` |  | Clear the table tab's filter, order and limit and run it again (:filter clear), or the filter history of its table or of every table (:filter history clear [all]) |

Settings of `:set` (saved to `config.toml` like the matching actions):

| Setting | Values | Description |
|---|---|---|
| `language` | `en` `ko` `auto` | UI language |
| `icons` | `on` `off` `auto` | Nerd Font icons |
| `secrets.default_source` | `auto` `keychain` `file` `command` `env` `prompt` | Password storage of new profiles |
| `commands.position` | `popup` `bottom` | Command line position |
| `detail_view` | `panel` `statusbar` | Cell detail |
| `clipboard` | `auto` `system` `osc52` | Clipboard |
| `copy_header` | `auto` `on` `off` | Column names in copies |
| `editor.cursor_shape` | `on` `off` | Cursor shape |
| `editor.clipboard` | `on` `off` | Yanks to the clipboard |
| `theme` | `terminal` `dark` `light` `high-contrast` `catppuccin` `catppuccin-latte` `catppuccin-mocha` `tokyo-night` `tokyo-night-day` `tokyo-night-night` `gruvbox` `gruvbox-light` `gruvbox-dark` `nord` `dracula` or the name of a theme file | Theme |
| `editor.format_keyword_case` | `preserve` `upper` `lower` | Formatter: keywords |
| `editor.format_indent` | `4` `2` | Formatter: indent |
| `editor.auto_pairs` | `off` `on` | Auto-pairs |
| `editor.soft_tab_backspace` | `on` `off` | Backspace to tab stop |
| `editor.run_hints` | `on` `off` | Run hints |
| `secrets.macos_keychain_access` | `direct` `security_tool` | macOS keychain access |
| `explorer.size_heat` | `3` `5` `off` | Explorer: size colours |
| `grid.cell_colors` | `type` `off` | Grid: value colours |
| `ui.yank_flash` | `on` `off` | Flash copied cells |
| `history.filters` | `on` `off` | Filter history |
| `ui.changes_view` | `list` `sql` | Changes tab view |
| `edit.paste_null` | `\N` `NULL` `none` | Paste NULL token |
| `ui.tips` | `always` `until_used` `off` | Tips |
| `ui.background` | `theme` `terminal` | Background |
| `ui.animations` | `auto` `on` `off` | Animations |
| `idle_disconnect` | `off` `5m` `10m` `30m` `1h` | Close idle connections |
| `lock_wait` | `off` `5s` `10s` `30s` `1m` | Lock wait limit |
| `editor.completion_delay_ms` | `60` `0` `30` `100` `150` `250` | Completion delay (ms) |
| `updates.check` | `on` `off` | Check for updates |
| `updates.whats_new` | `on` `off` | What's new |
| `copy_format` | `tsv` `csv` `json` `json_pretty` `markdown` `html` `xml` `insert` | Format of y and Y copies |
| `monitor.interval` | `1s` `2s` `5s` `10s` `30s` `60s` | Server monitor interval |

<!-- ANCHOR_END: commands -->
