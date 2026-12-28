//! Key contexts. Keys resolve from the current context
//! outwards to `root`. Dialogs (`overlay.*`) hang off `root` directly, so while one is open
//! only the `root` keys pass through. The cell viewer is not modal: it hangs off `workspace`,
//! so run, cancel, the command line and the other workspace keys keep working while it is open.
//!
//! ```text
//! root
//! ├─ workspace
//! │  ├─ nav                 (non-text panes: leader, `:`, Tab)
//! │  │  ├─ explorer
//! │  │  ├─ grid
//! │  │  │  ├─ grid.matches     (a search of the grid is on: `n`/`N` go to its matches)
//! │  │  │  └─ grid.bar         (a table tab's query bar has the keys: its conditions)
//! │  │  ├─ grid.peek          (a peek below the grid's row: its own keys, none of the grid's)
//! │  │  ├─ inspector          (the result inspector panel, once clicked)
//! │  │  ├─ plan               (the Plan tab of the results pane)
//! │  │  ├─ chart              (the Chart tab of the results pane)
//! │  │  ├─ changes            (the Changes tab of the results pane)
//! │  │  ├─ relations          (a Relations tab: a table's links)
//! │  │  ├─ welcome            (no profiles: the panel on the right)
//! │  │  ├─ editor.vim.normal  [editor]
//! │  │  │  └─ editor.ddl      [editor]   (a DDL tab's read-only text, vim Normal)
//! │  │  └─ editor.vim.visual  [editor]
//! │  ├─ editor.vim.insert     [editor][text]
//! │  ├─ editor.vim.search     [editor][text]   (the `/` and `?` prompt)
//! │  ├─ explorer.filter       [text]
//! │  ├─ grid.search           [text]   (the grid's `/` and `?` prompt)
//! │  ├─ grid.bar.limit        [text]   (the query bar's `LIMIT` field)
//! │  ├─ grid.edit             [text]   (the cell editor over a cell of the grid)
//! │  └─ overlay.cell_viewer
//! ├─ overlay.cell_editor    [text]   (a cell's value of several lines, in vim modes)
//! ├─ status.ask             (the status bar's question: `y` does it, any other key cancels)
//! └─ overlay.*              (which-key, help, help filter, command line, quick connect,
//!                            tab list, profile form, settings, export dialog, filter dialog
//!                            and its text fields, chooser, chooser filter, name input,
//!                            saved-queries tree and its name field, action menu, password,
//!                            confirm, run confirm, transaction summary, session view, completion)
//! ```

use datarig_i18n::Label;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Ctx {
    Root,
    Workspace,
    Nav,
    Explorer,
    ExplorerFilter,
    Grid,
    GridMatches,
    GridPeek,
    GridSearch,
    QueryBar,
    QueryBarText,
    CellEdit,
    Inspector,
    Plan,
    Chart,
    Changes,
    Monitor,
    MonitorFilter,
    Relations,
    Welcome,
    VimNormal,
    VimVisual,
    VimInsert,
    VimSearch,
    Ddl,
    Commands,
    QuickConnect,
    TabList,
    ProfileForm,
    Settings,
    Export,
    Import,
    FilterDialog,
    FilterDialogText,
    Chooser,
    ChooserFilter,
    Picker,
    NameInput,
    ScriptTree,
    ScriptTreeName,
    ContextMenu,
    Password,
    Confirm,
    RunConfirm,
    TxSummary,
    EditPreview,
    SessionView,
    WhatsNew,
    UpdateNotice,
    Unread,
    IconsAsk,
    Busy,
    CellViewer,
    CellEditor,
    Completion,
    WhichKey,
    Help,
    HelpFilter,
    StatusAsk,
}

impl Ctx {
    pub const ALL: [Ctx; 59] = [
        Ctx::Root,
        Ctx::Workspace,
        Ctx::Nav,
        Ctx::Explorer,
        Ctx::ExplorerFilter,
        Ctx::Grid,
        Ctx::GridMatches,
        Ctx::GridPeek,
        Ctx::GridSearch,
        Ctx::QueryBar,
        Ctx::QueryBarText,
        Ctx::CellEdit,
        Ctx::Inspector,
        Ctx::Plan,
        Ctx::Chart,
        Ctx::Changes,
        Ctx::Monitor,
        Ctx::MonitorFilter,
        Ctx::Relations,
        Ctx::Welcome,
        Ctx::VimNormal,
        Ctx::VimVisual,
        Ctx::VimInsert,
        Ctx::VimSearch,
        Ctx::Ddl,
        Ctx::Commands,
        Ctx::QuickConnect,
        Ctx::TabList,
        Ctx::ProfileForm,
        Ctx::Settings,
        Ctx::Export,
        Ctx::Import,
        Ctx::FilterDialog,
        Ctx::FilterDialogText,
        Ctx::Chooser,
        Ctx::ChooserFilter,
        Ctx::Picker,
        Ctx::NameInput,
        Ctx::ScriptTree,
        Ctx::ScriptTreeName,
        Ctx::ContextMenu,
        Ctx::Password,
        Ctx::Confirm,
        Ctx::RunConfirm,
        Ctx::TxSummary,
        Ctx::EditPreview,
        Ctx::SessionView,
        Ctx::WhatsNew,
        Ctx::UpdateNotice,
        Ctx::Unread,
        Ctx::IconsAsk,
        Ctx::Busy,
        Ctx::CellViewer,
        Ctx::CellEditor,
        Ctx::Completion,
        Ctx::WhichKey,
        Ctx::Help,
        Ctx::HelpFilter,
        Ctx::StatusAsk,
    ];

    /// Name used in `[keymap.<name>]` and the docs.
    pub fn name(self) -> &'static str {
        match self {
            Ctx::Root => "root",
            Ctx::Workspace => "workspace",
            Ctx::Nav => "nav",
            Ctx::Explorer => "explorer",
            Ctx::ExplorerFilter => "explorer.filter",
            Ctx::Grid => "grid",
            Ctx::GridMatches => "grid.matches",
            Ctx::GridPeek => "grid.peek",
            Ctx::GridSearch => "grid.search",
            Ctx::QueryBar => "grid.bar",
            Ctx::QueryBarText => "grid.bar.limit",
            Ctx::CellEdit => "grid.edit",
            Ctx::Inspector => "inspector",
            Ctx::Plan => "plan",
            Ctx::Chart => "chart",
            Ctx::Changes => "changes",
            Ctx::Monitor => "monitor",
            Ctx::MonitorFilter => "monitor.filter",
            Ctx::Relations => "relations",
            Ctx::Welcome => "welcome",
            Ctx::VimNormal => "editor.vim.normal",
            Ctx::VimVisual => "editor.vim.visual",
            Ctx::VimInsert => "editor.vim.insert",
            Ctx::VimSearch => "editor.vim.search",
            Ctx::Ddl => "editor.ddl",
            Ctx::Commands => "overlay.commands",
            Ctx::QuickConnect => "overlay.quick_connect",
            Ctx::TabList => "overlay.tab_list",
            Ctx::Chooser => "overlay.chooser",
            Ctx::ChooserFilter => "overlay.chooser.filter",
            Ctx::Picker => "overlay.picker",
            Ctx::NameInput => "overlay.name_input",
            Ctx::ScriptTree => "overlay.script_tree",
            Ctx::ScriptTreeName => "overlay.script_tree.name",
            Ctx::ContextMenu => "overlay.context_menu",
            Ctx::ProfileForm => "overlay.profile_form",
            Ctx::Settings => "overlay.settings",
            Ctx::Export => "overlay.export",
            Ctx::Import => "overlay.import",
            Ctx::FilterDialog => "overlay.filter",
            Ctx::FilterDialogText => "overlay.filter.field",
            Ctx::Password => "overlay.password",
            Ctx::Confirm => "overlay.confirm",
            Ctx::RunConfirm => "overlay.run_confirm",
            Ctx::TxSummary => "overlay.tx_summary",
            Ctx::EditPreview => "overlay.edit_preview",
            Ctx::SessionView => "overlay.session_view",
            Ctx::WhatsNew => "overlay.whats_new",
            Ctx::UpdateNotice => "overlay.update_notice",
            Ctx::Unread => "overlay.unknown",
            Ctx::IconsAsk => "overlay.icons_ask",
            Ctx::Busy => "overlay.busy",
            Ctx::CellViewer => "overlay.cell_viewer",
            Ctx::CellEditor => "overlay.cell_editor",
            Ctx::Completion => "overlay.completion",
            Ctx::WhichKey => "overlay.which_key",
            Ctx::Help => "overlay.help",
            Ctx::HelpFilter => "overlay.help.filter",
            Ctx::StatusAsk => "status.ask",
        }
    }

    pub fn from_name(s: &str) -> Option<Ctx> {
        Ctx::ALL.into_iter().find(|c| c.name() == s)
    }

    pub fn parent(self) -> Option<Ctx> {
        match self {
            Ctx::Root => None,
            Ctx::Workspace => Some(Ctx::Root),
            Ctx::Nav
            | Ctx::VimInsert
            | Ctx::VimSearch
            | Ctx::ExplorerFilter
            | Ctx::GridSearch
            | Ctx::QueryBarText
            | Ctx::MonitorFilter
            | Ctx::CellEdit
            | Ctx::CellViewer => Some(Ctx::Workspace),
            Ctx::GridMatches | Ctx::QueryBar => Some(Ctx::Grid),
            Ctx::Explorer
            | Ctx::Grid
            | Ctx::GridPeek
            | Ctx::Inspector
            | Ctx::Plan
            | Ctx::Chart
            | Ctx::Changes
            | Ctx::Monitor
            | Ctx::Relations
            | Ctx::Welcome
            | Ctx::VimNormal
            | Ctx::VimVisual => Some(Ctx::Nav),
            Ctx::Ddl => Some(Ctx::VimNormal),
            _ => Some(Ctx::Root),
        }
    }

    /// This context and its ancestors, innermost first.
    pub fn chain(self) -> Vec<Ctx> {
        std::iter::successors(Some(self), |c| c.parent()).collect()
    }

    /// Text input: letters, digits, symbols and Space are typed; no leader, no Hangul mapping,
    /// and only non-character keys may be bound.
    pub fn is_text_input(self) -> bool {
        matches!(
            self,
            Ctx::VimInsert
                | Ctx::VimSearch
                | Ctx::ExplorerFilter
                | Ctx::GridSearch
                | Ctx::QueryBarText
                | Ctx::MonitorFilter
                | Ctx::CellEdit
                | Ctx::CellEditor
                | Ctx::Commands
                | Ctx::QuickConnect
                | Ctx::TabList
                | Ctx::ProfileForm
                | Ctx::Export
                | Ctx::Import
                | Ctx::FilterDialogText
                | Ctx::ChooserFilter
                | Ctx::Picker
                | Ctx::NameInput
                | Ctx::ScriptTreeName
                | Ctx::Password
                | Ctx::Completion
                | Ctx::HelpFilter
                | Ctx::ContextMenu
        )
    }

    /// The query editor: its keys may hide the keys of its ancestors (except protected keys).
    pub fn is_editor(self) -> bool {
        matches!(self, Ctx::VimNormal | Ctx::VimVisual | Ctx::VimInsert | Ctx::VimSearch | Ctx::Ddl)
    }

    /// A mode of its parent: while it is on, its keys may hide the parent's (the grid while a
    /// search is on: `n` and `Esc` there are the search's, not the grid's).
    pub fn is_mode(self) -> bool {
        matches!(self, Ctx::GridMatches | Ctx::QueryBar)
    }

    /// A one-line field under the workspace, outside the editor (the explorer's filter, the
    /// grid's search prompt, the `LIMIT` field, the Monitor tab's filter, the cell editor): its
    /// reserved editing keys (`Ctrl+W`) win over the workspace's (the tab's close), as they do in
    /// the editor's own prompt.
    pub fn is_prompt(self) -> bool {
        matches!(self, Ctx::ExplorerFilter | Ctx::GridSearch | Ctx::QueryBarText | Ctx::MonitorFilter | Ctx::CellEdit)
    }

    /// One line for `docs/keybindings.md`.
    pub fn describe(self) -> &'static str {
        match self {
            Ctx::Root => "Works everywhere, also while a dialog is open.",
            Ctx::Workspace => "The workspace without a dialog, including text input in the editor.",
            Ctx::Nav => "Every pane that is not text input (explorer, results, vim Normal/Visual).",
            Ctx::Explorer => "The explorer: folders, connection profiles, their databases and schema trees.",
            Ctx::ExplorerFilter => {
                "The `/` filter of the explorer: profiles (name, host, database), folders, tunnels, environments, Startup SQL (name, statements) and saved queries, and under connected profiles the databases, schemas, tables, views and structure items already loaded."
            }
            Ctx::Grid => {
                "The result grid. The wheel scrolls the rows; a sideways wheel (a trackpad) or Shift+wheel scrolls the view sideways, four characters a step, the columns at its edges partly shown, until a key or a click moves the cell (`h`/`l` bring its column into view, moving the view as little as it takes). `/` searches the fetched rows forward, `?` backward (a Rust regular expression, case sensitive unless it starts with `(?i)`; NULL never matches). `g d` opens, in a table tab, the row the cell's foreign key references, and `g r` the rows that reference the cursor's row (a chooser when several keys qualify), each filtered by the key's columns and the row's values."
            }
            Ctx::GridMatches => {
                "The result grid while a search is on (after `/` or `?`): `n` goes to the next matching cell in the search's direction, `N` the other way, from page to page through every fetched row (in the spill file too), around the ends with a warning; `Esc` ends the search, and `n` shows the next page again."
            }
            Ctx::GridPeek => {
                "A peek below the grid's row (`K` in the grid: on a cell of a foreign key the row it references, elsewhere the rows that reference this row, a chooser when several keys qualify), read on the tab's own session, at most 100 rows. It has its own keys, none of the grid's: the movement keys move in it, `Enter` views a cell, `y`/`Y` copy the cell or the row, `g d` and `g r` open its rows in a table tab and close it, `r` (and `Ctrl+E`) reads it again, `Esc` and `q` close it. `K` there, and the keys that change rows, say why not. The wheel over it scrolls it; a click or the wheel on the rows around it closes it. It closes when the focus leaves the grid, the tab changes, or the rows under it change."
            }
            Ctx::GridSearch => {
                "The search prompt of `/` and `?` on the line under the grid: the cursor goes to the first matching cell while the pattern is typed, `Enter` searches (an empty pattern: the last one), `Esc` goes back to where the cursor was, `Ctrl+W` deletes the word before the cursor. The full values are searched as fetched (not the shown cut), cell by cell, row by row."
            }
            Ctx::QueryBar => {
                "A table tab's query bar with the keys on its conditions (`Space r w`): `←`/`→` (`h`/`l`) move between the conditions, the count of those left out and `+`, `Enter` opens the one the keys are on in its popup (an expression in the filter dialog; the count, the list of the conditions), `x` (`Delete`) takes the condition out and runs the query again (the other conditions sent as they were written; on the count it opens their list, taking nothing out), `+` (`a`) opens the list of columns of a new condition, `Esc` goes back to the grid. The keys leave the bar when the tab, the result or the view changes, or the focus moves."
            }
            Ctx::QueryBarText => {
                "The `LIMIT` field of a table tab's query bar (`Space r l`, or a click on `LIMIT`): digits, `Backspace`, a paste; `Enter` runs the query with that cap (empty: no cap; a text that is no cap is refused and stays), `Esc` leaves the cap as it was."
            }
            Ctx::CellEdit => {
                "The cell editor (`e` in the grid) over the cell: one line, the cell's pending value or its value as read. `Enter` keeps the text (an empty text is the empty string, never NULL), `Esc` cancels, `Ctrl+N` sets NULL, `Ctrl+D` the column's default. With cells of one column selected, each takes the value, as one change (`u` undoes it). `Ctrl+L` takes the text typed so far to the editor of several lines. A value of several lines, and a JSON column's, opens that editor instead; an enum or boolean column lists its values."
            }
            Ctx::Inspector => {
                "The result inspector next to the grid, after a click on it: `j`/`k` move between the columns and the grid's cell follows (on the Row tab, a click on a column moves it there too), `Enter` shows the value whole."
            }
            Ctx::Plan => {
                "The Plan tab of the results pane (a plan result: PostgreSQL's JSON, MySQL's tree): `j`/`k` select a node, `h`/`l` close and open its children, `Enter` shows its detail, `v`/`V` and the digits pick a view, `y` copies the plan as the raw view shows it, `Y` as the server sent it."
            }
            Ctx::Chart => {
                "The Chart tab of the results pane (`c` in the grid, or its tab in the strip; it is drawn only once viewed): the fetched rows of the shown result as bars or lines, nothing run again. The arrows and `h`/`j`/`k`/`l` move the cursor along the bars or points (the other direction picks a series), `Enter` shows the point's row in the grid, `v`/`V` and the digits pick the kind, `x`/`s`/`b` choose the X column, the values and a column that splits them into series, `S` a logarithmic scale, `y`/`Y` copy the numbers as TSV or the drawing as text; a click picks a point, a kind or a column choice."
            }
            Ctx::Changes => {
                "The Changes tab of the results pane (`:changes`, `Space d p`, or its tab in the strip while the shown result has pending changes): one line per changed cell, every reason they can't be applied first, or (`s`) the statements that apply them. `j`/`k` select a line (scroll the statements), `Ctrl+D`/`Ctrl+U` half a page, `g g`/`G` the first and the last, `Enter` shows the line's row and column in the grid, `s` switches between the list and the statements for this run, `c` copies the statements as they would be sent. The `Space d` keys work here as in the grid."
            }
            Ctx::Monitor => {
                "The Monitor tab of a profile (`monitor.open`: `M` on a connection in the explorer, `:monitor`, the connection's menu): what its server says about its load and its sessions, read by a connection of the tab's own, only while the tab is shown. `1` the Overview (the server, its load as charts, the longest running sessions), `2` the Sessions, `3` the Locks (who waits for whom, root blockers first; `b` goes to the root blocker of the selected wait), `4` the Replication (what the server takes changes from, the servers that take changes from it, slots), `v` the next view; `i` shows the server in full over any view (`i` or `Esc` closes it); `j`/`k` select a session (a line in the Locks view; they scroll the Replication view, the server pane and the details), `s` sorts by the next column (`S` the other way; a click on a column's name sorts by it), `/` filters, `a` shows idle sessions too, `Enter` shows the session in full, `o` opens its statement in a new console (never run), `y` copies it (both the server's text), `f` shows statements laid out for reading or as the server sent them; `c` cancels its statement and `X` ends it (asked first: `y` sends, a dialog's `Enter` keeps it; refused on a read-only environment and on the monitor's own connection; on PostgreSQL the question names your own tab), `L` shows or hides the list of what was sent and what became of it; `p` pauses, `r` reads at once, `+`/`-` read more or less often."
            }
            Ctx::MonitorFilter => {
                "The filter of the Monitor tab's sessions (`/`): the sessions whose user, database, application, client, state or statement contain the text, as it is typed; `Enter` keeps it, `Esc` too (`Esc` again in the list clears it)."
            }
            Ctx::Relations => {
                "A Relations tab (`relations.open`: `E` on a table, view or schema in the explorer, `E` in the grid, `:relations [schema.table]` or `:erd`): the starting table and the tables one link away, as cards (the tables it references on the left, those that reference it on the right) joined by lines, read from the keys the connection read (opening it sends nothing to the server). `j`/`k` walk the cards of a lane, `h`/`l` go to the lane on the left or right; the focused card, its lines and the key rows at both ends are lit. `Enter` starts again from the focused table, `Backspace` and `[` go back to the earlier start, `]` forward again, `c` changes the columns shown, `t` and `D` open the focused table's rows and DDL, `y` copies the focused line's join condition, `i` shows it in full, `<` `>` move the view, `/` searches tables and columns, `r` reads the keys again, `q` and `Esc` go back to the explorer."
            }
            Ctx::Welcome => "The welcome panel shown while there is no connection profile.",
            Ctx::VimNormal => "Query editor, vim Normal mode (`i` starts typing).",
            Ctx::VimVisual => "Query editor, vim Visual mode (`v` by character, `V` by line, `Ctrl+V` by block).",
            Ctx::VimInsert => "Query editor, vim Insert mode: typing (`Esc` goes back to Normal).",
            Ctx::VimSearch => {
                "The search prompt of `/` and `?` on the editor's last line: `Enter` searches, `Esc` goes back to where the cursor was."
            }
            Ctx::Ddl => {
                "A DDL tab in vim Normal mode: its text is read-only (moving, selecting, searching and yanking work; edits are refused); `r` reads it again, `o` opens it in a new console."
            }
            Ctx::Commands => {
                "The `:` command line: commands with arguments, and a search over every action; a click runs an entry, the wheel moves the selection."
            }
            Ctx::QuickConnect => {
                "Quick connect: a fuzzy list of the connection profiles; a click picks a row (on `▸` it lists the databases), the wheel selects, the pointer only highlights."
            }
            Ctx::TabList => {
                "The tab list (`Space t t`, `:tabs`, `:ls`, `:buffers`): the open tabs, the most recently active first, then the tabs closed in this run. Typing filters by name, connection, database, schema, kind or number; the arrows, `Ctrl+N`/`Ctrl+P` and `Tab` move, `Enter` goes to the tab (brings a closed one back), `Ctrl+D` closes the selected tab (asking as `Ctrl+W` does), `Esc` closes the list (`Backspace` on an empty filter does not). A click picks an entry, the wheel selects, the pointer only highlights."
            }
            Ctx::Chooser => {
                "A list to pick from: a profile's colour, icon or folder, a chart's columns (the values' list stays open: `Enter` adds or removes one); a click picks a row, the wheel selects, the pointer only highlights."
            }
            Ctx::ChooserFilter => "The `/` filter of a list to pick from.",
            Ctx::Picker => {
                "A list to pick from with a typed filter: a field of the profile form (`Enter` on it: its driver, SSL mode, password storage, bastion login and its secret's storage, SSH tunnel or environment), each value with what it means; the tunnel's and the environment's end with the entry that makes a new one (\"New SSH tunnel…\", \"New environment…\"), and a value that cannot be picked (a driver the app has none for, the keychain while it does not work) is struck through. Typing filters it as the action menu is filtered; the arrows, `Ctrl+N`/`Ctrl+P` and `Tab` move, `Enter` picks, `Esc` closes it and changes nothing. A click picks a row, the wheel selects, the pointer only highlights."
            }
            Ctx::NameInput => {
                "A name to type: a new or renamed folder, or a new database file; OK and Cancel take a click."
            }
            Ctx::ScriptTree => {
                "The folder tree of the saved queries (save as, open), of the file system (a file of the profile form: the SSH key file, the database file, a TLS file; where an export goes) or of folders only (the folder chooser): the tree has the keyboard. `j`/`k` and the arrows move; `l`/`Right` opens the selected folder (one of the file system is read first); `h`/`Left` closes an open folder, else selects the folder the row is in. In a file system tree, `h`/`Left` on `../` or on the folder shown (and `l`/`Right` on `../`) goes up to the parent of the folder shown. `Enter`: save as saves into the selected folder, the folder chooser picks it; the other trees open or close a folder, go up on `../`, and pick a file (the saved query to open, the file of the profile form's field, the file the export replaces). In the export tree the top row (`Enter`) and `Ctrl+S` (any folder) save there; `.` shows hidden names there and in the trees of the profile form's files other than the key file; `n` makes a folder (save as, folder chooser, export), and in the database file tree a new, empty database file (its name asked for, then picked). `Tab` (and `/` in the folder chooser and the export tree) gives the keyboard to the name or filter field; `Esc` closes (`q` too in the folder chooser and the export tree). The mouse: a click selects a row, one on a folder's arrow opens or closes it; a second click on the selected row does what `Enter` does there, except in save as, where it only opens or closes a folder, and in the key file tree, where a path typed in the field is taken only by `Enter`; the wheel scrolls."
            }
            Ctx::ScriptTreeName => {
                "The folder tree of the saved queries: its name field (save as) or filter (open); of the folder chooser: its filter; of the file system: its filter, where a text with `/` or a leading `~` is a path `Enter` goes to. While the field is empty, `Left`/`Right` on a folder or file act as in the tree: they close or open the folder, `Left` selects the folder the row is in."
            }
            Ctx::ContextMenu => {
                "The action menu: a right click (an explorer node, the grid, a tab, the editor) opens it at the pointer; `Space Space`, `Shift+F10` or the Menu key next to the selection, `Space t m` under the active tab. The selection's actions come first, then the pane's, each with its key in that pane. Typing filters it (when nothing in it matches, every action is searched); the arrows, `Ctrl+N`/`Ctrl+P` and `Tab` move, `Enter` runs, `Esc` closes (`Backspace` on an empty filter does not); a shown key that is not a character (`Ctrl+…`, `F…`) runs its item; the pointer selects the item under it."
            }
            Ctx::ProfileForm => {
                "Connection profile form (also the SSH tunnel, environment, default rules and Startup SQL forms). `Esc` or Cancel closes it; with changes not saved it asks first (`Enter` keeps editing, `y` discards), and so does quitting the app while it is open (`y` discards and the quit goes on). With the mouse: a click focuses a field (in a text, the cursor goes there), picks a value, opens the list of a `value ▾`, steps a `‹ value ›` (its arrows; the value opens a list), switches the section or presses a button. A Startup SQL list (the preset form's statements, a profile's own startup SQL) has one statement per row: `Enter` after a filled row adds one below, on an empty row removes it and moves on; `↑`/`↓` go from row to row and leave the list at its first and last; `Tab` leaves it; `Backspace` on an empty row and `Ctrl+D` remove a row; a paste of several statements makes a row of each. With the mouse: a click on a row puts the cursor there, `×` removes it, \"+ Add statement\" adds one at the end (both on the release), the wheel scrolls a list longer than its room."
            }
            Ctx::Settings => {
                "The settings screen: one list by category, each setting with its description; a click selects a row and its `‹`/`›` change the value, the wheel selects, the pointer only highlights."
            }
            Ctx::Import => {
                "The import dialog (`explorer.import`, `:import`), in three steps. File: `Tab`/`Shift+Tab` and `↑`/`↓` move between the fields (in the file's field `Tab` first completes a name), `Enter` or `Space` on a value lists what it can be, `←`/`→` step through it, `Enter` in a text field goes on. Columns: `j`/`k` and the arrows move over the table's columns, `Enter` chooses the file's column for one, `Space` leaves it out, `Tab` moves to the buttons, `Esc` goes back. Check: every value of the file is checked and nothing is written; `j`/`k` move over the problems and `c` copies them. Without a problem it shows the review: only `y` (or a click on its button) imports, `Enter` and `Esc` go back. While the rows go in `Esc` hides the dialog (the status bar counts on; a click there or `:import` shows it again) and `Ctrl+C` or Stop asks before it stops, with no row kept. The report: `c` copies it, `Enter` or `Esc` closes it."
            }
            Ctx::Export => {
                "The export dialog (`results.export`, `:export` alone): the rows (every row, the rows fetched, the selection while there is one), the format, CSV's options and the file. `Tab`/`Shift+Tab` and the arrows move between the fields, `Enter` or `Space` on a value lists what it can be (`←`/`→` step through them), `Space`, `Enter` or `←`/`→` tick the header line, `Enter` in a text field or `Enter`/`Space` on Export exports (on Cancel: closes), `Esc` cancels. Under the rows it says how they will be read, under the format what it cannot do here (a format that comes later, an INSERT or UPDATE the result's keys do not allow, struck through in the list). In the file's field `Tab` first completes a name (again: lists the names, then puts each in turn); `[Browse…]` picks where the file goes in a tree. A click focuses a field, puts the cursor in a text, opens a value's list or ticks the checkbox; Export and Cancel act on the release. Opened from the explorer (`results.export` or the row's `Export tables…` on a table, a view, the Tables or Views group or a schema) it exports tables, each to a file of its own: `Enter` or a click on Tables opens the checklist of the schema's tables and views (`j`/`k` and the arrows move, `Space` or a click ticks, `a` ticks every row shown or none, `/` filters, `Enter` keeps the ticks, `Esc` drops them, the wheel scrolls), and the folder's `[Browse…]` picks a folder. Export asks once before it replaces files already there and before it reads views or reads in one statement in a read-only or prod-like environment (`Enter` keeps or cancels, `y` goes on); the dialog then shows the export's progress: `Esc` or Hide hides it (the status bar counts on; a click there, `:export` or `Space r e` shows it again), `Ctrl+C` or Stop asks before it stops (`Enter` keeps going, `y` stops), `j`/`k` scroll the tables, and at the end `Enter` or Close closes the summary."
            }
            Ctx::FilterDialog => {
                "The filter and sort dialog of a table tab (`f` or `Space r f` on the grid's column, `Space r A`, `⋯ Advanced` on the query bar), centred over the screen (the whole screen on an 80 x 24 terminal): the table's columns on the left (`↑`/`↓`, `j`/`k`, `g`/`G`; `/` narrows them by name, `s` cycles the column's sort, `→` goes to its conditions), the selected column's conditions on the right (`Space` on an operator opens the list of operators, those the column cannot take dimmed with why; `→` to its value; `x` or `Delete` takes it out; `+ add condition`, then the sort line: `←`/`→` none, up, down, `<`/`>` its place in the order), and under them the `Where` chips (every term of the condition, as sent; `x` takes one out, `Space` goes to its column), the `Order` keys, the `Limit` field and the `SQL` toggle. `Tab` and `Shift+Tab` move between these parts. `Enter` applies the draft and runs the table's query as any run of the tab (checked first; a refusal keeps the dialog open, says why and underlines the part refused; a question opens above it), `Esc` closes without applying (an open list or the search first), `Ctrl+Z` or `u` undoes a step (with none left: the change applied last), `X` clears every condition and the order, `Q` shows the SQL in the right pane in place of the column's lines (the statement, then its fields, then closed again), `Ctrl+R` lists this table's earlier filters (picked: into the draft, nothing runs until `Enter`). Terms the dialog did not change are sent as they were written; a condition still waiting for its value is not sent. The SQL view shows first the statement as it would be sent, read only (the key the app adds to make the order total dimmed), then two fields, `WHERE` and `ORDER BY`, holding the draft's condition and order: what is typed there is read back when the field is left, the view closes (`Esc`, or `Q` outside the fields) or the draft is applied (a condition typed is read again as terms, an `OR` or a function making an expression chip; an order that is not one keeps the view open, its error underlined). `Open in editor` (`Space` on it) puts the draft's statement, checked as `Space r v` checks it, in a new console without running it. A condition of the query bar opens the same dialog as a small popup under it, on that column alone: its conditions, values and sort line as above, the hint line on its border; `Tab`, `Shift+Tab`, `←` and `↑` past the top stay in it, `X`, `Q` and `Ctrl+R` are the whole dialog's; `Enter` applies, `Esc` or a click outside closes it without applying, and `A` or `⋯ Advanced` turns it into the whole dialog, the draft and its undo kept. `WHERE` and `+` of the bar open the column list of a new condition (`/` searches it): `Enter` picks the column, the popup becoming that column's with a new condition waiting for its value. The count of the conditions left out of the bar opens their list, one a line: `Enter` opens one in its column's popup (an expression in the whole dialog), `+` adds one, `x` takes it out and runs the query again as the bar's `×` does (the other conditions sent as they were written; the list closes once the statement is sent). `ORDER BY` (`Space r o`) opens the order: its keys first, then the other columns; `Space` turns a key's direction (another column becomes the last key), `J`/`K` move a key, `x` takes it out, the clause sent underneath with the key the app adds dimmed. The column count (`Space r c`) opens the columns: `Space` (`C`) hides one from the grid or shows it again, `a` shows them all (a hidden key column is still read); `Enter` applies, without a run when only the hidden columns changed. The rows (`Space r r`) open the page shown and the count: the previous and the next page, the planner's estimate and the exact count (as `#`, each dimmed with why when it would be refused), the last count with its kind and the paging's state; `Enter` does the item and the popup stays."
            }
            Ctx::FilterDialogText => {
                "A text field of the filter dialog: the column search, a condition's value, the limit, the SQL view's `WHERE` and `ORDER BY`. Characters are typed; `Enter` applies (in the search: keeps the column found), `Esc` closes the dialog (the search, the SQL view: closes it), `Ctrl+Z` undoes a step (typing in one field is one step; in the SQL view what is typed and not read back yet goes first), `Ctrl+R` lists the earlier filters. In the SQL view's fields `Ctrl+Space` completes as `:where` and `:orderby` do (a list that opened by itself takes `Enter` and `Tab` only once moved in), `↑`/`↓` go from field to field. In a value, `←` at its start goes back to the operator and `↑`/`↓` to the line above or below; a list's values are separated by commas; on a number column a plain number is written as a number, anything else as a string."
            }
            Ctx::Password => "Password prompt; a click on the field, the checkbox, OK or Cancel.",
            Ctx::Confirm => {
                "Yes/no confirmation: `y` does it; Enter keeps what the answer would lose (quit, delete, disconnect, close, switch, replace, discard); for a copy it says yes. A button acts on its release (pressed and released on it, not right after the question appeared) and does what its key does; the pointer only lights its background (Enter stays on the safe one)."
            }
            Ctx::RunConfirm => {
                "Before statements that may do harm run: each is listed; Cancel has the focus, `y` or Enter on Run runs them, as a click on Run does (the pointer does not move the focus)."
            }
            Ctx::TxSummary => {
                "What the open transaction did (its statements that may have written, rows, time; how long it has been open and idle): `c` commits, `r` rolls back, `Esc` closes; a click on a button does what its key does."
            }
            Ctx::EditPreview => {
                "The statements an Apply is about to send, when they must be seen first (a choice among identical rows, an Apply whose result is not known, an environment that confirms writes); Cancel has the focus: `y` applies, `c` copies the statements, `1`/`a` answer which of several identical rows a change is for, `j`/`k` scroll, `Esc` or `Enter` closes; a click on a button does what its key does. While the changes are applied the dialog says so, and the query's cancel key cancels; it closes once they are applied, else it says why nothing was. After an Apply whose result is not known, the first `y` warns and the second applies again."
            }
            Ctx::SessionView => {
                "What a profile's query sessions start with (`:session` or `:startup`; in the profile form `Ctrl+E`, for its unsaved values), in the order they are applied, each with where it comes from: the app's limits, the Startup SQL's statements, the profile's own; behind a pooler in transaction mode, how each PostgreSQL statement goes there. `j`/`k` scroll, `Esc` closes; a click on Close closes too."
            }
            Ctx::WhatsNew => {
                "The release notes this build carries (`:whatsnew`; once by itself after an update, unless `[updates] whats_new = \"off\"`), newest version first: `j`/`k` scroll a row, `Ctrl+D`/`Ctrl+U` half a page, `PageDown`/`Space`/`PageUp` a page, `g`/`G` to the top or the end, `]`/`[` to the next or previous version, `Esc`, `q` or `Enter` closes; the wheel scrolls and a click on Close closes."
            }
            Ctx::UpdateNotice => {
                "A newer release is out (at launch, from the last check; or `:update`): the version, the command that updates this install, and how to turn the checks off. Close has the focus: `Enter` presses the focused button, `Esc` or `q` closes (told again after a week), `s` skips this version, `o` turns the checks off (`[updates] check = \"off\"`); `Tab`, the arrows and `h`/`l` move the focus; a click on a button does what its key does. `:update` also names this install and the others on your `PATH`; without a newer release it says what the last check found, and has Close only."
            }
            Ctx::Unread => {
                "What of the config file this version does not know, with its line and what follows (`:unknown`, or `Enter` on the explorer's line about it or on a connection that stays closed for it). It only tells: `j`/`k` go through the list, `g`/`G` to its first or last one, the wheel and a click select one too; `Esc`, `q` or `Enter` closes, as a click on Close does."
            }
            Ctx::IconsAsk => {
                "Whether the terminal shows the Nerd Font icons (asked once, with a preview); No has the focus; a click on Yes or No answers."
            }
            Ctx::Busy => {
                "A notice that waits for background work (the launch-time move of passwords to the keychain); `Ctrl+C` quits there too."
            }
            Ctx::CellViewer => "Cell value viewer.",
            Ctx::CellEditor => {
                "The editor of a cell's value of several lines (a value with line breaks, a JSON column's, or `Ctrl+L` in the cell editor), in a box over the screen: the query editor's vim modes, its `/` search, `:s` and registers (a yank goes to the system clipboard as `[editor] clipboard` says). In Normal mode `Enter` or `:w` (`:wq`, `:x`) keeps the text, as `Enter` in the cell editor does (line breaks as typed); `Esc` or `:q` (`:q!`) cancels. With cells of one column selected, each takes the value, as one change. A click outside the box or the wheel closes it, changing nothing."
            }
            Ctx::Completion => "Completion popup in the editor (keys it does not use go to the editor).",
            Ctx::WhichKey => "Which-key popup of an unfinished leader sequence (other keys continue the sequence).",
            Ctx::Help => {
                "Keyboard help: one list of every context; the sections of the context it was opened from come first, open; the pointer selects the row under it."
            }
            Ctx::HelpFilter => "The `/` filter of the keyboard help.",
            Ctx::StatusAsk => {
                "The status bar's one-line question before an Apply of a result's changes: `y` applies them; any other key, a click or a paste cancels, and does nothing else."
            }
        }
    }

    /// The context's title (keyboard help sections).
    pub fn title(self) -> Label {
        match self {
            Ctx::Root => Label::KeyctxRoot,
            Ctx::Workspace => Label::KeyctxWorkspace,
            Ctx::Nav => Label::KeyctxNav,
            Ctx::Explorer => Label::KeyctxExplorer,
            Ctx::ExplorerFilter => Label::KeyctxExplorerFilter,
            Ctx::Grid => Label::KeyctxGrid,
            Ctx::GridMatches => Label::KeyctxGridMatches,
            Ctx::GridPeek => Label::KeyctxGridPeek,
            Ctx::GridSearch => Label::KeyctxGridSearch,
            Ctx::QueryBar => Label::KeyctxGridBar,
            Ctx::QueryBarText => Label::KeyctxGridBarLimit,
            Ctx::CellEdit => Label::KeyctxGridEdit,
            Ctx::Inspector => Label::KeyctxInspector,
            Ctx::Plan => Label::KeyctxPlan,
            Ctx::Chart => Label::KeyctxChart,
            Ctx::Changes => Label::KeyctxChanges,
            Ctx::Monitor => Label::KeyctxMonitor,
            Ctx::MonitorFilter => Label::KeyctxMonitorFilter,
            Ctx::Relations => Label::KeyctxRelations,
            Ctx::Welcome => Label::KeyctxWelcome,
            Ctx::VimNormal => Label::KeyctxEditorVimNormal,
            Ctx::VimVisual => Label::KeyctxEditorVimVisual,
            Ctx::VimInsert => Label::KeyctxEditorVimInsert,
            Ctx::VimSearch => Label::KeyctxEditorVimSearch,
            Ctx::Ddl => Label::KeyctxEditorDdl,
            Ctx::Commands => Label::KeyctxOverlayCommands,
            Ctx::QuickConnect => Label::KeyctxOverlayQuickConnect,
            Ctx::TabList => Label::KeyctxOverlayTabList,
            Ctx::Chooser => Label::KeyctxOverlayChooser,
            Ctx::ChooserFilter => Label::KeyctxOverlayChooserFilter,
            Ctx::Picker => Label::KeyctxOverlayPicker,
            Ctx::NameInput => Label::KeyctxOverlayNameInput,
            Ctx::ScriptTree => Label::KeyctxOverlayScriptTree,
            Ctx::ScriptTreeName => Label::KeyctxOverlayScriptTreeName,
            Ctx::ContextMenu => Label::KeyctxOverlayContextMenu,
            Ctx::ProfileForm => Label::KeyctxOverlayProfileForm,
            Ctx::Settings => Label::KeyctxOverlaySettings,
            Ctx::Export => Label::KeyctxOverlayExport,
            Ctx::Import => Label::KeyctxOverlayImport,
            Ctx::FilterDialog => Label::KeyctxOverlayFilter,
            Ctx::FilterDialogText => Label::KeyctxOverlayFilterField,
            Ctx::Password => Label::KeyctxOverlayPassword,
            Ctx::Confirm => Label::KeyctxOverlayConfirm,
            Ctx::RunConfirm => Label::KeyctxOverlayRunConfirm,
            Ctx::TxSummary => Label::KeyctxOverlayTxSummary,
            Ctx::EditPreview => Label::KeyctxOverlayEditPreview,
            Ctx::SessionView => Label::KeyctxOverlaySessionView,
            Ctx::WhatsNew => Label::KeyctxOverlayWhatsNew,
            Ctx::UpdateNotice => Label::KeyctxOverlayUpdateNotice,
            Ctx::Unread => Label::KeyctxOverlayUnknown,
            Ctx::IconsAsk => Label::KeyctxOverlayIconsAsk,
            Ctx::Busy => Label::KeyctxOverlayBusy,
            Ctx::CellViewer => Label::KeyctxOverlayCellViewer,
            Ctx::CellEditor => Label::KeyctxOverlayCellEditor,
            Ctx::Completion => Label::KeyctxOverlayCompletion,
            Ctx::WhichKey => Label::KeyctxOverlayWhichKey,
            Ctx::Help => Label::KeyctxOverlayHelp,
            Ctx::HelpFilter => Label::KeyctxOverlayHelpFilter,
            Ctx::StatusAsk => Label::KeyctxStatusAsk,
        }
    }
}
