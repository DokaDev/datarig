# Getting started

## Start datarig

```sh
datarig                          # open the workspace
datarig my-profile               # connect to a profile and open a console
datarig --config path/to/config.toml
```

Without a profile on the command line nothing connects until you pick one. The full list of
options is on the [command line](reference/command-line.md) page.

## The welcome panel

With no connection profile yet, the workspace shows a welcome panel with four first steps: add
a connection, run a query, open the action menu, and open the keyboard help. Each is marked
once you have done it, however you did it. `X` hides the steps for good.

You can write SQL before you add a connection: `Ctrl+T` on the welcome panel opens a console
without one. Running a statement there says that there is no connection to run on yet and names
the key that adds one.

A `.sql` file from disk opens in a tab of its own with `:e <path>` (for example
`:e ~/work/query.sql`) or `Space f o`, also before you add a connection. It is saved only when
you press `Ctrl+S`; see [Files](guide/files.md).

```text
{{#include screens/welcome-first-steps.txt}}
```

## Add a connection

Press `n` (or `Enter`) on the welcome panel, or `Space c n` anywhere, to open the profile
form. Fill in the host, port, user and database, or paste a connection URL such as
`postgres://me@127.0.0.1:5432/app` into it. **Test** connects once and shows the server
version, the latency and how the connection is encrypted. Saving writes the profile to the
config file; the password goes to the password store you chose, never into the file. See
[Connections](guide/connections.md).

## Connect and run a query

1. `Ctrl+O` opens quick connect: type part of a profile's name and press `Enter`. A console
   tab on that connection opens.
2. Press `i` to type (the editor has vim keys; `Esc` goes back to Normal mode).
3. `Ctrl+E` runs the statement under the cursor. `Ctrl+C` cancels a running statement.
4. The result opens below the editor. `n` (or `]`) and `[` in the grid move to the next and
   previous page; `Tab` and `F6` move the focus between the panes.

A statement that may do harm (a `DROP`, an `UPDATE` without a real `WHERE`, …) asks first,
with Cancel focused. See [Environments and safety](guide/environments.md).

## Find your way

- Press `Space` and wait: a popup lists the keys that may follow.
- `F1` or `Space ?` opens the keyboard help for the current pane, with search.
- `Space Space` opens the action menu: what you can do with the selected thing, each with its
  key. A right click opens it too.
- `:` (outside text input) or `Ctrl+K` (everywhere) opens the command line. It runs
  [commands](reference/commands.md) and finds every action by name.
- The hint line at the bottom, the menus, the tips and the messages all name the same key for
  an action: a key of your own when you bound one, else one that needs no function key
  (`Space ?` rather than `F1`), except where that key types text (in insert mode the help is
  `F1`).

## The workspace

```text
{{#include screens/main-layout.txt}}
```

**Tabs.** `Ctrl+T` (or `:tabnew`, `:new`, or a click on the `+` after the last tab) opens a new
console, `Ctrl+W` closes the tab, `Space 1` .. `Space 9` go to a tab, `Ctrl+PageDown` /
`Ctrl+PageUp` (or `g t` / `g T`) to the next and previous one. While you type, in the editor or in
a field such as a filter, `Ctrl+W` deletes the word before the cursor instead.

- A new console opens where the explorer's selected row is while the explorer has the focus
  (its connection, database and schema), else on the active tab's connection (not its database
  or schema), else without a connection. A console without one says so in its first line and
  in its tab ("no connection"): `Space c s` picks one, and a run there asks for one first, then
  runs, as the hint line says.
- When the tabs do not fit, their names give way in steps, keeping the part that tells them
  apart: first the schema or database (`shop.orders` is written `orders`, unless another open tab
  of that kind has the same name), then the kind is written short (`rel orders`, `mon local-pg`,
  `con 2`), then names are cut in their middle (`orde…ems`). The active tab always shows its
  whole title. Then the "no connection" of a tab without a connection gives way ("no conn",
  then "○"), and last the bar scrolls (`‹` and `›` show that more tabs are hidden) and the `+`
  stays at its right end. A table tab showing filtered rows is marked `=` (with icons on, the
  filter icon); `*` marks text not saved.
- `Space t t` (or `:tabs`, `:ls`, `:buffers`) lists the open tabs, the most recently used first
  with the previous one selected, then the tabs closed in this session. Type to filter by name,
  kind, connection, database or schema; `Enter` goes to a tab or brings a closed one back,
  `Ctrl+D` closes the selected tab. `Space t u` reopens the last closed tab.
- Reorder tabs by dragging one with the mouse, with `Space t g` and then `h` / `l` (`Enter`
  keeps, `Esc` puts it back), with `Space t <` / `Space t >`, or with `:tabmove` as in Vim
  (`:tabmove 0` first, `:tabmove` last, `:tabmove +1`). The order is kept across restarts.

**Panes.** `Space z` zooms the focused pane (explorer, editor, results or inspector) to the
whole workspace and back, as tmux does (`ZOOM` in the status bar). `Space b` hides or shows the
explorer, `Space <` / `Space >` or a drag of its border resize it, and a drag of the results'
top border resizes them.

**The action menu.** A right click on an explorer node, the result grid, a tab or the editor
opens it at the pointer; `Space Space`, `Shift+F10` or the `Menu` key open it next to the
selection, and `Space t m` under the active tab. It lists what you can do with the selected
thing, then with the pane, each with its key. An action that would act there but can't now,
and has a reason to give, is shown dimmed with why in a few words (a read-only environment,
a table tab's Save, paging that closed); the keys step over it, and a click on it says the
reason in full. Type to filter it;
when nothing in it matches, every action is searched.

**The mouse.** Besides the menu, the mouse works in the dialogs (the profile and tunnel forms,
the settings, confirmations, the password prompt, pick lists, quick connect, the command line).
A button or a row acts when it is pressed and released on it. The pointer only highlights; it
never moves the focus or the selection, so `Enter` in a confirmation still keeps. Text inputs
have no mouse selection. Under the pointer, the tab bar's `×` turns red, tabs, result tabs,
paging arrows and plan view names light up, and a grid cell and the inspector entry of its
column light each other faintly.

**Dialogs that open on their own.** Some questions come up without a key of yours: a
connection's questions and prompts, a prompt the server asks for again, a run confirmation once
the connection opened, What's new and the update notice at launch. Such a
dialog never takes the place of one that is open, nor opens over it or over a question in the
status bar: it waits behind it and opens once that one is answered. When it shows, it takes no
key for a moment (as long as a click on a dialog waits): a key typed or held as it came up does
nothing but say so ("This dialog just opened · y ignored"; a prompt does not show what was
typed). Questions you open with a key take keys at once.

**Settings.** `Space ,` (or `:settings`) opens the settings screen; every setting there is also
`:set <setting>=<value>` (see the [commands reference](reference/commands.md)) and a key in the
[config file](reference/configuration.md). The UI is in English or Korean:
`:set language=ko` (or `auto` for the system locale).

**Remapping keys.** `[keymap.<context>]` tables in the config file bind keys to action ids, or
unbind them with `"none"`; see the [keybindings reference](reference/keybindings.md).

### Long messages

A message too long for the status bar is cut there, and ends with ` · :msg`: `:message` (or
`:msg`) shows it whole, wrapped, in a small view (`j`/`k` scroll, `Esc` closes). It keeps the
last message that fades from the bar, or the last one the bar showed cut, also once it went.

### Tips

By default a dim line about a key shows where the screen is empty anyway: the workspace without
tabs, an empty console, a result with nothing to show or still running, and the status bar's
spare room. The key named is the one bound now, remapped keys included. The tips of a place
take turns as you move between tabs and panes and run queries, and they keep coming back; a key
you have already pressed comes up less often than the ones you have not (where a place has only
two tips, they simply alternate). `[ui] tips` (also on
the settings screen, or `:set ui.tips=until_used`) picks how they behave: `"always"` (the
default), `"until_used"` (a tip about a key you have pressed once is not shown again) or
`"off"`. An action you ran three times from the action menu or the command line without its
key gets one status line naming its key, once. Nothing is sent anywhere; see
[where datarig keeps its files](faq.md#where-does-datarig-keep-its-files).

### What's new

On the first start after an update, datarig shows what changed: the notes of every version
since the one you ran before, newest first (if you used a version from before 0.39.0, the notes
of the version you run now). A first start of a new install shows nothing. `:whatsnew` shows the
notes of every version any time. The notes come with the program, so this works offline and
nothing is fetched; they are the same as the [What's new](whats-new.md) page.

In the dialog, `j`/`k` scroll, `Ctrl+D`/`Ctrl+U` half a page, `PageDown`/`PageUp` a page,
`g`/`G` go to the top or the end, `]`/`[` to the next or previous version, and `Esc` closes.
`[updates] whats_new = "off"` (also on the settings screen, under Updates, or
`:set updates.whats_new=off`) stops it from showing by itself; `:whatsnew` still works. When a
newer release is out, the start after datarig learnt it shows a notice; see
[Updates](guide/updates.md).

## Quit

`:q` closes the tab (on the last tab, it quits). `:qa` or `Ctrl+Q` quits. When a tab holds an
uncommitted transaction, datarig asks first. With a connection form edited and a question
already open about it, the question is answered first: `Ctrl+Q` says so and waits.

The workspace (tabs, their text, cursors, open folders) is saved and restored at the next
start. A second datarig started while the first runs restores no tabs and writes none of the
workspace files.

## Try it against a test database

The repository's `dev/` directory has Docker Compose services for development. Start its
PostgreSQL (see the
[development notes](https://github.com/DokaDev/datarig/blob/main/dev/README.md)) and paste
`postgres://datarig@127.0.0.1:55432/datarig` into the new-connection form; the password is
`datarig`.
