//! Named actions. Key bindings (`crate::keymap`) and the
//! `:` command line both resolve to an [`Action`] and go through `App::dispatch`, so a key and
//! its command-line entry can never drift apart.

pub use super::chart::ChartAction;
use super::copy::{CopyFormat, CopyScope};
pub use super::monitor::MonitorAction;
use super::monitor::MonitorView;
use super::overlay::OverlayKind;
pub use super::plan::{PlanAction, PlanView};
pub use super::relations::RelationsAction;
use super::tips::onboarding_open;
use super::{App, Focus};
use crate::widgets::grid::ColMove;
use datarig_core::chart::Kind;
use datarig_core::config::IconsSetting;
use datarig_core::secret::{DefaultSource, SourceKind};
use datarig_i18n::{I18n, Label, Lang};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LangSetting {
    Auto,
    En,
    Ko,
}

impl LangSetting {
    pub fn as_str(self) -> &'static str {
        match self {
            LangSetting::Auto => "auto",
            LangSetting::En => "en",
            LangSetting::Ko => "ko",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "en" => LangSetting::En,
            "ko" => LangSetting::Ko,
            _ => LangSetting::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    RunStatement,
    CancelQuery,
    OpenCommands,
    ShowCompletions,
    /// The active tab's text in the user's editor (`$VISUAL`, `$EDITOR`).
    ExternalEdit,
    /// Stop until the shell's `fg` (Unix job control).
    Suspend,
    /// Format the statement under the cursor or the selection (`:format`).
    FormatSql,
    /// Comment lines out or back in, as `gc`.
    ToggleComment,
    /// The action menu of the focused pane, next to its selection.
    OpenMenu,
    /// Hide the welcome panel's first steps for good.
    DismissOnboarding,
    /// The action menu of the active tab, under it in the tab bar.
    TabMenu,
    NewProfile,
    /// Test the selected profile (explorer) or the active tab's profile.
    TestConnection,
    /// Test the active tab's profile.
    TestCurrent,
    /// Fuzzy profile switcher: go to the profile's tab, or connect and open a console.
    QuickConnect,
    /// Edit / duplicate the selected profile.
    EditProfile,
    DuplicateProfile,
    /// Edit the active tab's profile.
    EditCurrent,
    /// Disconnect the selected profile (its tabs stay).
    Disconnect,
    /// Disconnect / reconnect the active tab's profile.
    DisconnectCurrent,
    ReconnectCurrent,
    /// Commit / roll back the active tab's open transaction.
    TxCommit,
    TxRollback,
    /// What the active tab's open transaction did.
    TxSummary,
    /// A new console tab on the selected profile.
    OpenConsole,
    /// Pick another connection for the active tab.
    SetTabConnection,
    /// Pick the active tab's database and schema.
    SetTabContext,
    SetLanguage(LangSetting),
    FocusNext,
    FocusPrev,
    Quit,
    /// `icons = on | off | auto`.
    SetIcons(IconsSetting),
    /// Icons on <-> off (from what is shown now).
    ToggleIcons,
    /// `[secrets] default_source`: the password storage a new profile starts with.
    SetDefaultSource(DefaultSource),
    /// Keyboard help, the current context's sections open.
    Help,
    /// Keyboard help with every section open.
    HelpAll,
    /// What's new: the release notes this build carries (`:whatsnew`).
    WhatsNew,
    /// What of the config file this version does not know (`:unknown`).
    ListUnread,
    /// The last status-bar message, whole, in the text viewer (`:message`).
    StatusMessage,
    /// What the update check knows (`:update`): the notice, or a line.
    UpdateStatus,
    /// Result grid -> editor.
    PaneBack,
    /// The focused pane takes the whole workspace, or back (tmux's zoom).
    Zoom,
    /// Hide the explorer (the panes take the whole width) or show it again.
    ToggleExplorer,
    /// The explorer wider (`true`) or narrower by a step.
    ExplorerWidth(bool),
    /// A new console tab on the current connection.
    NewTab,
    /// Close the active tab (asks first when a query runs or a transaction is open).
    CloseTab,
    /// Bring the most recently closed tab back.
    ReopenTab,
    /// A copy of the active table tab (its filter, order and limit), in a new tab.
    DuplicateTab,
    /// The list of the open and recently closed tabs.
    TabList,
    NextTab,
    PrevTab,
    /// Tab 1..9.
    GotoTab(u8),
    /// Move the active tab one place to the right (`true`) or left in the tab bar.
    MoveTab(bool),
    /// Move the active tab by keys, live (`tab.grab`).
    GrabTab,
    /// Save the active tab: a console asks for a name, a saved query is written.
    ScriptSave,
    /// Save the active tab under a new name (the tab shows the new file).
    ScriptSaveAs,
    /// Rename the active tab's saved query.
    ScriptRename,
    /// Save the tab's connection as its saved query's, whatever another window chose.
    ScriptSaveConnection,
    /// Pick a saved query to open.
    ScriptOpen,
    /// Open a `.sql` file from anywhere on disk (the file browser).
    FileOpen,
    /// Save the active tab as a file (the file browser).
    FileSaveAs,
    /// Delete the active tab's saved query (asks first).
    ScriptDelete,
    /// The profile form: pick the file of a file field (the SSH key file, the database file, a
    /// TLS file) in a tree of the file system.
    PickKeyFile,
    /// The export dialog: pick where the file goes in a tree of the file system.
    PickExportPath,
    /// Pick the import dialog's file in a tree.
    PickImportFile,
    /// A new tunnel preset (the tunnel form).
    NewTunnel,
    /// A new environment (the environment form).
    NewEnvironment,
    /// A new session preset (the session preset form).
    NewSession,
    /// The profile form: its own tunnel becomes a tunnel preset when the form is saved.
    SaveAsTunnel,
    /// What the explorer's (else the active tab's) profile's query sessions start with.
    SessionView,
    /// The profile form: what its sessions would start with, by its values (saved or not).
    FormSessionView,
    /// The settings screen.
    OpenSettings,
    /// Show or hide the result detail (the inspector panel, or the status bar preview).
    ToggleDetail,
    /// Copy the selection (else the cell) or every fetched row, in a format.
    Copy(super::copy::CopyScope, super::copy::CopyFormat),
    /// The inspector's other tab (Cell <-> Row).
    DetailTab,
    /// The focused inspector's next (`true`) or previous column: the grid's cell moves to it.
    DetailStep(bool),
    Explorer(ExplorerAction),
    Grid(GridAction),
    /// The search of the result grid.
    GridSearch(super::grid_search::SearchAction),
    /// The results pane of a query tab.
    Panel(PanelAction),
    /// The next (`true`) or previous result tab of the results pane: the row results of the
    /// last run, the Plan when there is one, the Chart, then its Messages.
    ResultTab(bool),
    /// The next page of the shown result: fetched, or run again past a closed portal.
    PageNext,
    /// The previous page of the shown result.
    PagePrev,
    /// Count every row of the shown result (`SELECT count(*)`, sent for the user).
    CountRows,
    /// Read the DDL tab's object again.
    ReloadDdl,
    /// The DDL tab's text in a new console on the same connection.
    DdlToConsole,
    /// The DDL tab's whole text to the clipboard.
    CopyDdl,
    /// The statement under the cursor (or the one selected) as `EXPLAIN (FORMAT JSON)`; with
    /// `true`, `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)`: run and measured, a write rolled back.
    Explain(bool),
    /// The shown result of a text `EXPLAIN`, asked again as `FORMAT JSON` (its other options
    /// kept) and shown as a plan; with `ANALYZE` it asks first.
    ExplainAsPlan,
    /// The Plan tab of the results pane.
    Plan(PlanAction),
    /// The Chart tab of the results pane.
    Chart(ChartAction),
    /// The Monitor tab.
    Monitor(MonitorAction),
    /// The Relations tab.
    Relations(RelationsAction),
    /// Export the shown result to a file: the export dialog.
    Export,
    /// A table tab's query: its filter and sort dialog, clear it, open the statement, sort.
    Table(super::table_filter::TableAction),
    /// The filter and sort dialog's keys.
    FilterDialog(super::filter_dialog::DialogAction),
    /// Change the shown result's cells.
    Edit(super::edit::EditAction),
    /// The Changes tab of the results pane.
    Changes(super::edit::ChangesAction),
}

/// What the results pane of a query tab does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    /// Hide it (the editor takes the height) or show it again.
    Toggle,
    /// The results take the whole workspace, or back: their zoom ([`Action::Zoom`] on them).
    Maximize,
    /// Taller by a step.
    Grow,
    /// Shorter by a step.
    Shrink,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplorerAction {
    /// Import a file into the table under the cursor, or show the import that runs.
    Import,
    Down,
    Up,
    Expand,
    Collapse,
    Activate,
    Top,
    Bottom,
    Refresh,
    /// `/`: type a filter over the profile names.
    Filter,
    FilterClear,
    FilterAccept,
    /// `Esc`: cancel a connection attempt, else clear the filter.
    Back,
    /// Delete the selected profile or empty folder (asks first).
    Delete,
    /// Move the selected profile to a folder (a list).
    Move,
    /// A new folder in the selected folder.
    NewFolder,
    /// Rename the selected folder (a profile: its form).
    Rename,
    /// The actions of the selected node, as a menu (right click).
    ContextMenu,
    /// A new console in the selected schema (or with the selected profile's defaults).
    ConsoleHere,
    /// The DDL of the table, view, index or trigger under the cursor, in a DDL tab.
    ShowDdl,
    /// The DDL of the function of the trigger under the cursor, in a DDL tab.
    ShowFunctionDdl,
    /// Open the table under the cursor in a new tab, also when one is open.
    OpenNewTab,
    /// A text of the table or view under the cursor: copied (its name, its columns), or a
    /// statement to fill in put into the editor. Nothing runs.
    Text(super::table_text::TableText),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridAction {
    Left,
    Right,
    Down,
    Up,
    PageDown,
    PageUp,
    HalfDown,
    HalfUp,
    Top,
    Bottom,
    FirstCol,
    LastCol,
    ViewCell,
    /// `y`: the cell (a selected range in the format `copy_format` names).
    CopyCell,
    /// `Y`: the row (the selected rows) in the format `copy_format` names.
    CopyRow,
    /// `Space r y d`: the menu's choice of the format `y` and `Y` copy in.
    CopyDefault,
    /// `v`: start or drop a rectangular selection.
    Select,
    /// `V`: start or drop a selection of whole rows.
    SelectRows,
    /// `Ctrl+A`: every cell of the page shown, as a range.
    SelectAll,
    /// `<`, `>`, `g <`, `g >`: the cursor's column (the columns selected whole) moved on screen.
    MoveCol(ColMove),
    /// `Space r R`: the columns back in the query's order.
    ResetCols,
}

pub struct ActionSpec {
    pub action: Action,
    /// Stable identifier (command-line search, `[keymap.*]` config, docs).
    pub id: &'static str,
    /// Label (command line, which-key, help, docs).
    pub label: Label,
    /// Whether the action can run now. The command line lists only these; keys of other actions do
    /// nothing.
    pub when: fn(&App) -> bool,
    /// Terminal auto-repeat (a held key) runs it again: movement yes, commands no.
    pub repeatable: bool,
    /// The label of a menu's row, where the long one names the area the menu already is in
    /// (`Results:`, `Table →`) or says more than a row has room for; `None`: the long one.
    pub short: Option<Label>,
}

impl ActionSpec {
    /// The spec with `short` as its menu label.
    const fn short(mut self, short: Label) -> Self {
        self.short = Some(short);
        self
    }

    /// The label a menu's row shows.
    pub fn menu_label(&self) -> Label {
        match self.short {
            Some(l) => l,
            None => self.label,
        }
    }
}

fn anywhere(_: &App) -> bool {
    true
}

/// The editor of a cell's value of several lines is not open: the command line's commands
/// would act on the tab's text, not the cell's.
fn not_in_cell_lines(a: &App) -> bool {
    !a.cell_lines_open()
}

/// The platform can suspend the program (Unix).
fn can_suspend(_: &App) -> bool {
    super::effects::SUSPEND_SUPPORTED
}

/// The tabs (or the workspace's empty state) are shown, not the welcome panel, which stands in
/// for them while there is neither a profile nor a tab.
fn in_workspace(a: &App) -> bool {
    !a.welcome_shown()
}

/// There is a connection profile (to pick, to connect to).
fn has_profiles(a: &App) -> bool {
    !a.profiles.is_empty()
}

/// There is a tab (the workspace may have none: its empty state, or the welcome panel, is shown
/// then).
pub(super) fn has_tab(a: &App) -> bool {
    !a.tabs.is_empty()
}

/// The active tab is a query tab (a console or a saved query), not a table or DDL tab: it has
/// a text to save and a connection it can switch.
fn query_tab(a: &App) -> bool {
    has_tab(a) && a.tab().is_query()
}

/// The active tab is a query tab, and there is a profile it can run on.
fn query_tab_to_bind(a: &App) -> bool {
    query_tab(a) && has_profiles(a)
}

/// The active tab is a query tab whose driver produces a statement's plan.
fn query_tab_explains(a: &App) -> bool {
    query_tab(a) && a.tab_explains(a.tab().id)
}

/// A query tab whose server's plans have a measured form (`ANALYZE`).
fn query_tab_analyzes(a: &App) -> bool {
    query_tab(a) && a.tab_explain(a.tab().id).is_some_and(|f| f.analyses())
}

/// The active tab is a DDL tab.
fn ddl_tab(a: &App) -> bool {
    has_tab(a) && a.tab().is_ddl()
}

/// The active tab is a query tab on a profile (its database and schema can change).
fn query_tab_profile(a: &App) -> bool {
    query_tab(a) && a.tab().profile.is_some()
}

/// The active tab's transaction can be committed or rolled back now.
fn tx_endable(a: &App) -> bool {
    in_workspace(a) && a.tx_endable()
}

/// A transaction is open in the active tab.
fn tx_open(a: &App) -> bool {
    in_workspace(a) && has_tab(a) && a.tab().exec.user_tx()
}

/// The active tab runs on a profile.
fn tab_profile(a: &App) -> bool {
    has_tab(a) && a.tab().profile.is_some()
}

/// Pane focus can move: the panes are drawn, no cell viewer sits on top of them, and there is
/// another pane (the welcome panel, or a tab's editor and results).
fn panes(a: &App) -> bool {
    !a.layout.too_small && !a.overlays.is_open(OverlayKind::CellViewer) && (a.profiles.is_empty() || !a.tabs.is_empty())
}

/// The panes are drawn (a menu opens next to what they show).
fn drawn(a: &App) -> bool {
    !a.layout.too_small
}

/// There is a tab and the tab bar is drawn.
fn tab_drawn(a: &App) -> bool {
    has_tab(a) && drawn(a)
}

/// The active tab has a tab to its left, so it can move there.
fn tab_movable_left(a: &App) -> bool {
    has_tab(a) && a.tabs.active_index() > 0
}

/// There is another tab the active one can move past.
fn tab_grabbable(a: &App) -> bool {
    has_tab(a) && a.tabs.len() > 1
}

/// The active tab has a tab to its right, so it can move there.
fn tab_movable_right(a: &App) -> bool {
    has_tab(a) && a.tabs.active_index() + 1 < a.tabs.len()
}

/// The tab list can open: the panes are drawn (with no tab open, it lists the closed ones; on
/// the welcome panel too, so a console closed there can come back).
fn tab_list(a: &App) -> bool {
    drawn(a)
}

/// The keyboard help would open below a password prompt, so not while one is open.
fn help_available(a: &App) -> bool {
    !a.overlays.is_open(OverlayKind::Password)
}

fn explorer_focused(a: &App) -> bool {
    a.focus == Focus::Tree
}

fn explorer_filtering(a: &App) -> bool {
    a.focus == Focus::Tree && a.explorer.filtering
}

/// The explorer has the focus and its cursor is on a profile (or below it).
fn explorer_profile(a: &App) -> bool {
    explorer_focused(a) && a.selected_profile().is_some()
}

/// The explorer has the focus and its cursor is on a profile, a tunnel preset, an environment
/// or a session preset.
fn explorer_profile_or_tunnel(a: &App) -> bool {
    explorer_focused(a)
        && (a.selected_profile().is_some()
            || a.selected_tunnel().is_some()
            || a.selected_environment().is_some()
            || a.selected_session().is_some()
            || a.default_rules_selected())
}

/// There is a profile to act on (the explorer's selection, else the active tab's), or the
/// explorer's cursor is on a tunnel or session preset.
fn action_profile(a: &App) -> bool {
    a.action_profile().is_some()
        || (explorer_focused(a) && (a.selected_tunnel().is_some() || a.selected_session().is_some()))
}

/// There is a profile to act on: the explorer's selection, else the active tab's.
fn profile_chosen(a: &App) -> bool {
    a.action_profile().is_some()
}

/// A profile's form is open (not a tunnel's, an environment's or a preset's).
fn profile_form(a: &App) -> bool {
    a.overlays.form().is_some_and(|f| f.kind == super::profiles::FormKind::Profile)
}

/// The profile form's own tunnel can become a tunnel preset.
fn own_tunnel_field(a: &App) -> bool {
    a.config_writable()
        && a.overlays
            .form()
            .is_some_and(|f| !f.is_tunnel() && f.section == super::profiles::Section::Ssh && f.ssh_enabled && !f.saving)
}

/// Tunnel presets can be made: the config file can be written.
fn presets_writable(a: &App) -> bool {
    a.tunnels_shown()
}

/// Environments can be made: the config file can be written.
fn environments_writable(a: &App) -> bool {
    a.environments_shown() && a.config_writable()
}

/// Session presets can be made: there are profiles and the config file can be written.
fn sessions_writable(a: &App) -> bool {
    a.sessions_shown() && a.config_writable()
}

/// The profile form has a file field to browse for: the focused one, or in the SSH section the
/// key file field.
fn file_field(a: &App) -> bool {
    a.overlays.form().is_some_and(|f| f.browse_field().is_some())
}

/// The filter dialog has the keyboard.
fn filter_dialog(a: &App) -> bool {
    a.overlays.top().is_some_and(|o| o.kind() == super::overlay::OverlayKind::FilterDialog)
}

/// The whole filter dialog has the keyboard (not one of its popups).
fn filter_full(a: &App) -> bool {
    filter_dialog(a) && a.filter_dialog().is_some_and(|d| !d.is_popup())
}

/// The filter dialog has the keyboard and shows a column's values: the whole dialog or a
/// condition popup.
fn filter_values(a: &App) -> bool {
    filter_dialog(a)
        && a.filter_dialog().is_some_and(|d| {
            matches!(d.popup_kind(), None | Some(super::filter_dialog::view::PopupKind::Condition { .. }))
        })
}

/// A popup of the filter dialog has the keyboard.
fn filter_popup(a: &App) -> bool {
    filter_dialog(a) && a.filter_dialog().is_some_and(|d| d.is_popup())
}

/// The export dialog has the keyboard.
fn export_dialog(a: &App) -> bool {
    a.overlays.top().is_some_and(|o| o.kind() == super::overlay::OverlayKind::Export)
}

fn scripts(a: &App) -> bool {
    in_workspace(a) && a.scripts_available()
}

/// The active tab is a saved query.
fn tab_script(a: &App) -> bool {
    scripts(a) && a.tab().script().is_some()
}

/// The active tab is a saved query on a connection.
fn tab_script_profile(a: &App) -> bool {
    tab_script(a) && a.tab().profile.is_some()
}

fn grid_focused(a: &App) -> bool {
    in_workspace(a) && a.focus == Focus::Results
}

/// The grid has the focus and shows rows (not the Messages): `/` and `?` search them.
fn grid_rows_focused(a: &App) -> bool {
    grid_focused(a) && rows_shown(a)
}

/// The grid or the Changes tab has the focus: the edit keys act on the shown result.
fn edit_focused(a: &App) -> bool {
    grid_rows_focused(a) || changes_focused(a)
}

/// The edit keys act, or the active tab's shown result has pending changes to show.
fn changes_reachable(a: &App) -> bool {
    edit_focused(a) || (has_tab(a) && a.tab().has_changes())
}

/// The Changes tab has the focus.
fn changes_focused(a: &App) -> bool {
    grid_focused(a) && a.changes_shown()
}

/// A search of the focused grid is on: `n` and `N` go to its matches.
fn grid_searching(a: &App) -> bool {
    grid_rows_focused(a) && a.grid_search_on()
}

/// The grid or the inspector next to it has the focus.
fn results_focused(a: &App) -> bool {
    in_workspace(a) && matches!(a.focus, Focus::Results | Focus::Inspector)
}

/// The active tab shows a result with rows (something to copy), not its Messages.
pub(super) fn has_rows(a: &App) -> bool {
    has_tab(a)
        && a.tab().exec.view == super::tabs::ResultView::Rows
        && matches!(&a.tab().results, super::Results::Rows(rs) if !rs.rows.is_empty())
}

/// The import's dialog is on top.
fn import_dialog(a: &App) -> bool {
    a.overlays.top().is_some_and(|o| o.kind() == super::overlay::OverlayKind::Import)
}

/// Something to export: the active tab's rows, the explorer's tables (with it focused), or the
/// explorer's export to show.
fn export_here(a: &App) -> bool {
    has_rows(a) || explorer_focused(a) || a.tables_export().is_some()
}

/// The active tab is a table tab: its filter and sort dialog filters and orders its rows.
fn table_tab(a: &App) -> bool {
    has_tab(a) && a.tab().is_table()
}

/// The active table tab's invisible columns can be chosen (or left out again): its engine names
/// them, and its keys, read on its session as it is now, list some.
fn table_invisible(a: &App) -> bool {
    table_tab(a) && a.invisible_refusal(a.tab().id).is_none()
}

/// The active tab is a table tab showing its rows (`Space r r` opens their popup).
fn table_rows(a: &App) -> bool {
    table_tab(a) && rows_shown(a)
}

/// The keys are on a table tab's query bar.
fn bar_focused(a: &App) -> bool {
    has_tab(a) && a.bar_focused()
}

/// A table tab's query bar has its `LIMIT` field typed in.
fn bar_editing(a: &App) -> bool {
    has_tab(a) && a.bar_editing()
}

/// The active tab shows a row result (a grid to page through).
fn rows_shown(a: &App) -> bool {
    has_tab(a)
        && a.results_shown()
        && a.tab().exec.view == super::tabs::ResultView::Rows
        && matches!(&a.tab().results, super::Results::Rows(_))
}

/// The inspector panel is shown.
fn detail_panel(a: &App) -> bool {
    in_workspace(a) && a.inspector_shown()
}

/// The inspector panel is shown and has the focus.
fn detail_focused(a: &App) -> bool {
    detail_panel(a) && a.focus == Focus::Inspector
}

/// The active tab is a query tab (console or saved query) that ran something: its results
/// pane can be hidden or shown.
fn pane_known(a: &App) -> bool {
    has_tab(a) && a.tab().is_query() && a.tab().ran
}

/// The active query tab shows its results pane.
fn pane_shown(a: &App) -> bool {
    has_tab(a) && a.tab().is_query() && a.results_shown()
}

/// The results pane (of a query tab or a table tab) shows its result tab strip: the result
/// (and a Plan), the Chart and the Messages to switch between.
fn result_tabs(a: &App) -> bool {
    has_tab(a) && a.strip_shown()
}

/// The active query tab shows the rows of an `EXPLAIN` that are not a plan yet (a text plan).
fn text_plan_shown(a: &App) -> bool {
    rows_shown(a) && a.tab().is_query() && a.text_plan_shown()
}

/// The active tab has a plan (a view of it can be chosen).
fn has_plan(a: &App) -> bool {
    has_tab(a) && a.tab().exec.plan.is_some()
}

/// The active tab has a plan whose nodes have a cost or a time, which the views that weigh
/// them need (a plan of steps only, SQLite's, has neither: `PlanView::shows`).
fn has_weighed_plan(a: &App) -> bool {
    has_tab(a) && a.tab().exec.plan.as_ref().is_some_and(|p| p.plan.weighed())
}

/// The active tab shows its plan.
fn plan_shown(a: &App) -> bool {
    has_tab(a) && a.plan_shown()
}

/// The Plan tab has the focus.
fn plan_focused(a: &App) -> bool {
    plan_shown(a) && matches!(a.focus, Focus::Results | Focus::Inspector)
}

/// The active tab shows its result or its Chart tab: `results.chart` switches (the Chart tab
/// says why when there is nothing to draw).
fn chartable(a: &App) -> bool {
    use super::tabs::ResultView;
    has_tab(a) && a.results_shown() && matches!(a.tab().exec.view, ResultView::Rows | ResultView::Chart)
}

/// The active tab has a chart of a row result (a kind or columns can be chosen).
fn has_chart(a: &App) -> bool {
    has_tab(a) && a.tab().exec.chart.is_some() && matches!(&a.tab().results, super::Results::Rows(_))
}

/// The Chart tab has the focus.
fn chart_focused(a: &App) -> bool {
    has_tab(a) && a.chart_shown() && matches!(a.focus, Focus::Results | Focus::Inspector)
}

/// There is a profile whose Monitor tab can open: the explorer's selection, else the active
/// tab's.
fn monitor_profile(a: &App) -> bool {
    a.monitor_profile().is_some()
}

/// `E` can open a Relations tab: from the explorer, or from the grid of a tab with a
/// connection (what it starts from is checked when it runs).
fn relations_openable(a: &App) -> bool {
    match a.focus {
        Focus::Tree => true,
        Focus::Results => has_tab(a) && a.tab().profile.is_some() && !a.relations_shown() && !a.monitor_shown(),
        Focus::Editor | Focus::Inspector => false,
    }
}

/// The editor of a query or DDL tab with a profile has the focus: the table under its cursor
/// can open in a Relations tab (whether the cursor is on one is said when it runs).
fn editor_relations_offered(a: &App) -> bool {
    a.focus == Focus::Editor && has_tab(a) && (a.tab().is_query() || a.tab().is_ddl()) && a.tab().profile.is_some()
}

/// The grid has the focus on a tab with a connection: `g d` and `g r` can follow a key (whether
/// the row can is said when it runs).
fn follow_offered(a: &App) -> bool {
    grid_rows_focused(a) && a.tab().profile.is_some()
}

/// A peek below the grid's row has the keys.
fn peek_focused(a: &App) -> bool {
    a.peek_focused()
}

/// The Relations tab is shown and has the focus.
fn relations_focused(a: &App) -> bool {
    a.relations_shown() && matches!(a.focus, Focus::Results | Focus::Inspector)
}

/// The Monitor tab is shown and has the focus.
fn monitor_focused(a: &App) -> bool {
    a.monitor_shown() && matches!(a.focus, Focus::Results | Focus::Inspector)
}

/// The pane is shown and nothing is zoomed: its height can change.
fn pane_sized(a: &App) -> bool {
    pane_shown(a) && a.zoomed().is_none()
}

/// A pane can be zoomed: there is a tab and the panes are drawn.
fn zoomable(a: &App) -> bool {
    tab_drawn(a)
}

/// The explorer is drawn next to the panes (not zoomed, not hidden): its width can change.
fn explorer_sized(a: &App) -> bool {
    drawn(a) && a.zoomed().is_none() && a.explorer_shown() && a.layout.tree.width > 0
}

const fn act(action: Action, id: &'static str, label: Label, when: fn(&App) -> bool) -> ActionSpec {
    ActionSpec { action, id, label, when, repeatable: false, short: None }
}

/// Movement: repeats while the key is held.
const fn mv(action: Action, id: &'static str, label: Label, when: fn(&App) -> bool) -> ActionSpec {
    ActionSpec { action, id, label, when, repeatable: true, short: None }
}

use super::edit::ChangesAction as K;
use super::edit::EditAction as D;
use super::filter_dialog::DialogAction as FD;
use super::grid_search::SearchAction as S;
use super::qbar::BarKey as B;
use super::table_filter::TableAction as T;
use super::table_text::TableText as Txt;
use ChartAction as C;
use ExplorerAction as E;
use GridAction as G;
use MonitorAction as M;
use PlanAction as P;
use RelationsAction as RA;
use datarig_core::sql::template::Statement;

/// Every action, in command-line order.
pub const REGISTRY: &[ActionSpec] = &[
    act(Action::RunStatement, "query.execute_current", Label::ActionQueryExecuteCurrent, has_tab)
        .short(Label::MenuShortQueryExecuteCurrent),
    act(Action::CancelQuery, "query.cancel", Label::ActionQueryCancel, has_tab),
    act(Action::ShowCompletions, "editor.complete", Label::ActionEditorComplete, has_tab),
    act(Action::ExternalEdit, "editor.open_external", Label::ActionEditorOpenExternal, has_tab)
        .short(Label::MenuShortEditorOpenExternal),
    act(Action::FormatSql, "editor.format", Label::ActionEditorFormat, query_tab).short(Label::MenuShortEditorFormat),
    act(Action::Explain(false), "query.explain", Label::ActionQueryExplain, query_tab_explains)
        .short(Label::MenuShortQueryExplain),
    act(Action::Explain(true), "query.explain_analyze", Label::ActionQueryExplainAnalyze, query_tab_analyzes)
        .short(Label::MenuShortQueryExplainAnalyze),
    act(Action::ToggleComment, "editor.comment_toggle", Label::ActionEditorCommentToggle, query_tab)
        .short(Label::MenuShortEditorCommentToggle),
    act(Action::QuickConnect, "conn.quick_connect", Label::ActionConnQuickConnect, has_profiles),
    act(Action::NewProfile, "conn.new", Label::ActionConnNew, anywhere),
    act(Action::EditProfile, "conn.edit", Label::ActionConnEdit, explorer_profile_or_tunnel)
        .short(Label::MenuShortConnEdit),
    act(Action::DuplicateProfile, "conn.duplicate", Label::ActionConnDuplicate, explorer_profile_or_tunnel)
        .short(Label::MenuShortConnDuplicate),
    act(Action::NewTunnel, "tunnel.new", Label::ActionTunnelNew, presets_writable).short(Label::MenuShortTunnelNew),
    act(Action::NewEnvironment, "env.new", Label::ActionEnvNew, environments_writable).short(Label::MenuShortEnvNew),
    act(Action::NewSession, "session.new", Label::ActionSessionNew, sessions_writable)
        .short(Label::MenuShortSessionNew),
    act(Action::SessionView, "session.show", Label::ActionSessionShow, profile_chosen)
        .short(Label::MenuShortSessionShow),
    act(Action::TestConnection, "conn.test", Label::ActionConnTest, action_profile),
    act(Action::Disconnect, "conn.disconnect", Label::ActionConnDisconnect, explorer_profile),
    act(Action::OpenConsole, "conn.open_console", Label::ActionConnOpenConsole, explorer_profile)
        .short(Label::MenuShortConnOpenConsole),
    act(Action::EditCurrent, "conn.edit_current", Label::ActionConnEditCurrent, tab_profile),
    act(Action::TestCurrent, "conn.test_current", Label::ActionConnTestCurrent, tab_profile),
    act(Action::DisconnectCurrent, "conn.disconnect_current", Label::ActionConnDisconnectCurrent, tab_profile)
        .short(Label::MenuShortConnDisconnectCurrent),
    act(Action::ReconnectCurrent, "conn.reconnect_current", Label::ActionConnReconnectCurrent, tab_profile)
        .short(Label::MenuShortConnReconnectCurrent),
    act(Action::TxCommit, "tx.commit", Label::ActionTxCommit, tx_endable).short(Label::MenuShortTxCommit),
    act(Action::TxRollback, "tx.rollback", Label::ActionTxRollback, tx_endable).short(Label::MenuShortTxRollback),
    act(Action::TxSummary, "tx.summary", Label::ActionTxSummary, tx_open).short(Label::MenuShortTxSummary),
    act(Action::SetTabConnection, "tab.set_connection", Label::ActionTabSetConnection, query_tab_to_bind)
        .short(Label::MenuShortTabSetConnection),
    act(Action::SetTabContext, "tab.set_context", Label::ActionTabSetContext, query_tab_profile)
        .short(Label::MenuShortTabSetContext),
    act(Action::SetLanguage(LangSetting::En), "ui.language.en", Label::ActionUiLanguageEn, anywhere),
    act(Action::SetLanguage(LangSetting::Ko), "ui.language.ko", Label::ActionUiLanguageKo, anywhere),
    act(Action::SetLanguage(LangSetting::Auto), "ui.language.auto", Label::ActionUiLanguageAuto, anywhere),
    act(Action::FocusNext, "pane.next", Label::ActionPaneNext, panes),
    act(Action::FocusPrev, "pane.prev", Label::ActionPanePrev, panes),
    act(Action::OpenCommands, "commands.open", Label::ActionCommandsOpen, not_in_cell_lines),
    act(Action::OpenMenu, "menu.open", Label::ActionMenuOpen, drawn),
    act(Action::Quit, "app.quit", Label::ActionAppQuit, anywhere),
    act(Action::Suspend, "app.suspend", Label::ActionAppSuspend, can_suspend),
    act(Action::OpenSettings, "settings.open", Label::ActionSettingsOpen, anywhere),
    act(Action::ToggleIcons, "ui.icons.toggle", Label::ActionUiIconsToggle, anywhere),
    act(Action::SetIcons(IconsSetting::On), "ui.icons.on", Label::ActionUiIconsOn, anywhere),
    act(Action::SetIcons(IconsSetting::Off), "ui.icons.off", Label::ActionUiIconsOff, anywhere),
    act(Action::SetIcons(IconsSetting::Auto), "ui.icons.auto", Label::ActionUiIconsAuto, anywhere),
    act(
        Action::SetDefaultSource(DefaultSource::Auto),
        "secrets.default.auto",
        Label::ActionSecretsDefaultAuto,
        anywhere,
    ),
    act(
        Action::SetDefaultSource(DefaultSource::Kind(SourceKind::Keychain)),
        "secrets.default.keychain",
        Label::ActionSecretsDefaultKeychain,
        anywhere,
    ),
    act(
        Action::SetDefaultSource(DefaultSource::Kind(SourceKind::File)),
        "secrets.default.file",
        Label::ActionSecretsDefaultFile,
        anywhere,
    ),
    act(
        Action::SetDefaultSource(DefaultSource::Kind(SourceKind::Command)),
        "secrets.default.command",
        Label::ActionSecretsDefaultCommand,
        anywhere,
    ),
    act(
        Action::SetDefaultSource(DefaultSource::Kind(SourceKind::Env)),
        "secrets.default.env",
        Label::ActionSecretsDefaultEnv,
        anywhere,
    ),
    act(
        Action::SetDefaultSource(DefaultSource::Kind(SourceKind::Prompt)),
        "secrets.default.prompt",
        Label::ActionSecretsDefaultPrompt,
        anywhere,
    ),
    act(Action::NewTab, "tab.new_console", Label::ActionTabNewConsole, anywhere),
    act(Action::CloseTab, "tab.close", Label::ActionTabClose, has_tab),
    act(Action::TabMenu, "tab.menu", Label::ActionTabMenu, tab_drawn),
    act(Action::ReopenTab, "tab.reopen_closed", Label::ActionTabReopenClosed, anywhere),
    act(Action::DuplicateTab, "tab.duplicate", Label::ActionTabDuplicate, table_tab),
    act(Action::TabList, "tab.list", Label::ActionTabList, tab_list),
    mv(Action::NextTab, "tab.next", Label::ActionTabNext, has_tab),
    mv(Action::PrevTab, "tab.prev", Label::ActionTabPrev, has_tab),
    act(Action::GotoTab(1), "tab.goto.1", Label::ActionTabGoto1, has_tab),
    act(Action::GotoTab(2), "tab.goto.2", Label::ActionTabGoto2, has_tab),
    act(Action::GotoTab(3), "tab.goto.3", Label::ActionTabGoto3, has_tab),
    act(Action::GotoTab(4), "tab.goto.4", Label::ActionTabGoto4, has_tab),
    act(Action::GotoTab(5), "tab.goto.5", Label::ActionTabGoto5, has_tab),
    act(Action::GotoTab(6), "tab.goto.6", Label::ActionTabGoto6, has_tab),
    act(Action::GotoTab(7), "tab.goto.7", Label::ActionTabGoto7, has_tab),
    act(Action::GotoTab(8), "tab.goto.8", Label::ActionTabGoto8, has_tab),
    act(Action::GotoTab(9), "tab.goto.9", Label::ActionTabGoto9, has_tab),
    mv(Action::MoveTab(false), "tab.move_left", Label::ActionTabMoveLeft, tab_movable_left),
    mv(Action::MoveTab(true), "tab.move_right", Label::ActionTabMoveRight, tab_movable_right),
    act(Action::GrabTab, "tab.grab", Label::ActionTabGrab, tab_grabbable),
    // Without a data directory these say why (they are the first thing a user tries).
    act(Action::ScriptSave, "script.save", Label::ActionScriptSave, query_tab),
    act(Action::ScriptSaveAs, "script.save_as", Label::ActionScriptSaveAs, query_tab),
    act(Action::ScriptRename, "script.rename", Label::ActionScriptRename, tab_script)
        .short(Label::MenuShortScriptRename),
    act(Action::ScriptSaveConnection, "script.save_connection", Label::ActionScriptSaveConnection, tab_script_profile)
        .short(Label::MenuShortScriptSaveConnection),
    act(Action::ScriptOpen, "script.open", Label::ActionScriptOpen, scripts),
    act(Action::FileOpen, "file.open", Label::ActionFileOpen, anywhere),
    act(Action::FileSaveAs, "file.save_as", Label::ActionFileSaveAs, query_tab),
    act(Action::ScriptDelete, "script.delete", Label::ActionScriptDelete, tab_script)
        .short(Label::MenuShortScriptDelete),
    act(Action::PickKeyFile, "form.pick_key_file", Label::ActionFormPickKeyFile, file_field),
    act(Action::PickImportFile, "import.pick_file", Label::ActionImportPickFile, import_dialog),
    act(Action::PickExportPath, "export.pick_path", Label::ActionExportPickPath, export_dialog),
    act(Action::SaveAsTunnel, "form.save_as_tunnel", Label::ActionFormSaveAsTunnel, own_tunnel_field),
    act(Action::FormSessionView, "form.session_view", Label::ActionFormSessionView, profile_form),
    act(Action::Help, "help.context", Label::ActionHelpContext, help_available),
    act(Action::HelpAll, "help.all", Label::ActionHelpAll, help_available),
    act(Action::WhatsNew, "app.whats_new", Label::ActionWhatsNew, anywhere),
    act(Action::ListUnread, "app.unknown", Label::ActionUnknown, anywhere),
    act(Action::StatusMessage, "app.status_message", Label::ActionStatusMessage, anywhere),
    act(Action::UpdateStatus, "app.update", Label::ActionUpdate, anywhere),
    act(Action::DismissOnboarding, "tips.dismiss_onboarding", Label::ActionTipsDismissOnboarding, onboarding_open),
    act(Action::PaneBack, "pane.back", Label::ActionPaneBack, results_focused),
    act(Action::Zoom, "pane.zoom", Label::ActionPaneZoom, zoomable).short(Label::MenuShortPaneZoom),
    act(Action::ToggleExplorer, "explorer.toggle", Label::ActionExplorerToggle, tab_drawn)
        .short(Label::MenuShortExplorerToggle),
    mv(Action::ExplorerWidth(true), "explorer.wider", Label::ActionExplorerWider, explorer_sized),
    mv(Action::ExplorerWidth(false), "explorer.narrower", Label::ActionExplorerNarrower, explorer_sized),
    mv(Action::Explorer(E::Down), "explorer.down", Label::ActionExplorerDown, explorer_focused),
    mv(Action::Explorer(E::Up), "explorer.up", Label::ActionExplorerUp, explorer_focused),
    act(Action::Explorer(E::Expand), "explorer.expand", Label::ActionExplorerExpand, explorer_focused),
    act(Action::Explorer(E::Collapse), "explorer.collapse", Label::ActionExplorerCollapse, explorer_focused),
    act(Action::Explorer(E::Activate), "explorer.activate", Label::ActionExplorerActivate, explorer_focused)
        .short(Label::MenuShortExplorerActivate),
    act(Action::Explorer(E::Top), "explorer.top", Label::ActionExplorerTop, explorer_focused),
    act(Action::Explorer(E::Bottom), "explorer.bottom", Label::ActionExplorerBottom, explorer_focused),
    act(Action::Explorer(E::Refresh), "explorer.refresh", Label::ActionExplorerRefresh, explorer_focused)
        .short(Label::MenuShortExplorerRefresh),
    act(Action::Explorer(E::Filter), "explorer.filter", Label::ActionExplorerFilter, explorer_focused)
        .short(Label::MenuShortExplorerFilter),
    act(
        Action::Explorer(E::FilterClear),
        "explorer.filter_clear",
        Label::ActionExplorerFilterClear,
        explorer_filtering,
    ),
    act(
        Action::Explorer(E::FilterAccept),
        "explorer.filter_accept",
        Label::ActionExplorerFilterAccept,
        explorer_filtering,
    ),
    act(Action::Explorer(E::Back), "explorer.back", Label::ActionExplorerBack, explorer_focused),
    act(Action::Explorer(E::Delete), "explorer.delete", Label::ActionExplorerDelete, explorer_focused)
        .short(Label::MenuShortExplorerDelete),
    act(Action::Explorer(E::Move), "explorer.move", Label::ActionExplorerMove, explorer_focused)
        .short(Label::MenuShortExplorerMove),
    act(Action::Explorer(E::NewFolder), "folder.new", Label::ActionFolderNew, explorer_focused),
    act(Action::Explorer(E::Rename), "explorer.rename", Label::ActionExplorerRename, explorer_focused)
        .short(Label::MenuShortExplorerRename),
    act(Action::Explorer(E::ContextMenu), "explorer.context_menu", Label::ActionExplorerContextMenu, explorer_focused),
    act(
        Action::Explorer(E::ConsoleHere),
        "explorer.new_console_here",
        Label::ActionExplorerNewConsoleHere,
        explorer_profile,
    )
    .short(Label::MenuShortExplorerNewConsoleHere),
    act(Action::Explorer(E::ShowDdl), "explorer.show_ddl", Label::ActionExplorerShowDdl, explorer_focused)
        .short(Label::MenuShortExplorerShowDdl),
    act(
        Action::Explorer(E::ShowFunctionDdl),
        "explorer.show_function_ddl",
        Label::ActionExplorerShowFunctionDdl,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerShowFunctionDdl),
    act(Action::Explorer(E::OpenNewTab), "explorer.open_new_tab", Label::ActionExplorerOpenNewTab, explorer_focused)
        .short(Label::MenuShortExplorerOpenNewTab),
    act(Action::Explorer(E::Text(Txt::Name)), "explorer.copy_name", Label::ActionExplorerCopyName, explorer_focused)
        .short(Label::MenuShortExplorerCopyName),
    act(
        Action::Explorer(E::Text(Txt::Qualified)),
        "explorer.copy_qualified_name",
        Label::ActionExplorerCopyQualifiedName,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerCopyQualifiedName),
    act(
        Action::Explorer(E::Text(Txt::Columns)),
        "explorer.copy_columns",
        Label::ActionExplorerCopyColumns,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerCopyColumns),
    act(
        Action::Explorer(E::Text(Txt::Template(Statement::Select))),
        "explorer.template_select",
        Label::ActionExplorerTemplateSelect,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerTemplateSelect),
    act(
        Action::Explorer(E::Text(Txt::Template(Statement::Insert))),
        "explorer.template_insert",
        Label::ActionExplorerTemplateInsert,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerTemplateInsert),
    act(
        Action::Explorer(E::Text(Txt::Template(Statement::Update))),
        "explorer.template_update",
        Label::ActionExplorerTemplateUpdate,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerTemplateUpdate),
    act(
        Action::Explorer(E::Text(Txt::Template(Statement::Delete))),
        "explorer.template_delete",
        Label::ActionExplorerTemplateDelete,
        explorer_focused,
    )
    .short(Label::MenuShortExplorerTemplateDelete),
    act(Action::ReloadDdl, "ddl.reload", Label::ActionDdlReload, ddl_tab).short(Label::MenuShortDdlReload),
    act(Action::DdlToConsole, "ddl.open_console", Label::ActionDdlOpenConsole, ddl_tab)
        .short(Label::MenuShortDdlOpenConsole),
    act(Action::CopyDdl, "ddl.copy", Label::ActionDdlCopy, ddl_tab).short(Label::MenuShortDdlCopy),
    mv(Action::Grid(G::Left), "grid.left", Label::ActionGridLeft, grid_focused),
    mv(Action::Grid(G::Right), "grid.right", Label::ActionGridRight, grid_focused),
    mv(Action::Grid(G::Down), "grid.down", Label::ActionGridDown, grid_focused),
    mv(Action::Grid(G::Up), "grid.up", Label::ActionGridUp, grid_focused),
    mv(Action::Grid(G::PageDown), "grid.page_down", Label::ActionGridPageDown, grid_focused),
    mv(Action::Grid(G::PageUp), "grid.page_up", Label::ActionGridPageUp, grid_focused),
    mv(Action::Grid(G::HalfDown), "grid.half_down", Label::ActionGridHalfDown, grid_focused),
    mv(Action::Grid(G::HalfUp), "grid.half_up", Label::ActionGridHalfUp, grid_focused),
    act(Action::Grid(G::Top), "grid.top", Label::ActionGridTop, grid_focused),
    act(Action::Grid(G::Bottom), "grid.bottom", Label::ActionGridBottom, grid_focused),
    act(Action::Grid(G::FirstCol), "grid.first_col", Label::ActionGridFirstCol, grid_focused),
    act(Action::Grid(G::LastCol), "grid.last_col", Label::ActionGridLastCol, grid_focused),
    act(Action::Grid(G::ViewCell), "grid.view_cell", Label::ActionGridViewCell, results_focused)
        .short(Label::MenuShortGridViewCell),
    act(Action::Grid(G::CopyCell), "grid.copy_cell", Label::ActionGridCopyCell, grid_focused)
        .short(Label::MenuShortGridCopyCell),
    act(Action::Grid(G::CopyRow), "grid.copy_row", Label::ActionGridCopyRow, grid_focused)
        .short(Label::MenuShortGridCopyRow),
    act(Action::Grid(G::Select), "grid.select", Label::ActionGridSelect, grid_focused),
    act(Action::Grid(G::SelectRows), "grid.select_rows", Label::ActionGridSelectRows, grid_focused),
    act(Action::Grid(G::SelectAll), "grid.select_all", Label::ActionGridSelectAll, grid_focused)
        .short(Label::MenuShortGridSelectAll),
    mv(Action::Grid(G::MoveCol(ColMove::Left)), "grid.move_col_left", Label::ActionGridMoveColLeft, rows_shown)
        .short(Label::MenuShortGridMoveColLeft),
    mv(Action::Grid(G::MoveCol(ColMove::Right)), "grid.move_col_right", Label::ActionGridMoveColRight, rows_shown)
        .short(Label::MenuShortGridMoveColRight),
    act(Action::Grid(G::MoveCol(ColMove::First)), "grid.move_col_first", Label::ActionGridMoveColFirst, rows_shown)
        .short(Label::MenuShortGridMoveColFirst),
    act(Action::Grid(G::MoveCol(ColMove::Last)), "grid.move_col_last", Label::ActionGridMoveColLast, rows_shown)
        .short(Label::MenuShortGridMoveColLast),
    act(Action::Grid(G::ResetCols), "grid.reset_cols", Label::ActionGridResetCols, rows_shown),
    act(Action::GridSearch(S::Open { forward: true }), "grid.search", Label::ActionGridSearch, grid_rows_focused),
    act(
        Action::GridSearch(S::Open { forward: false }),
        "grid.search_back",
        Label::ActionGridSearchBack,
        grid_rows_focused,
    ),
    mv(Action::GridSearch(S::Next { same: true }), "grid.search_next", Label::ActionGridSearchNext, grid_searching),
    mv(Action::GridSearch(S::Next { same: false }), "grid.search_prev", Label::ActionGridSearchPrev, grid_searching),
    act(Action::GridSearch(S::Clear), "grid.search_clear", Label::ActionGridSearchClear, grid_searching),
    act(Action::Edit(D::Cell), "edit.cell", Label::ActionEditCell, edit_focused).short(Label::MenuShortEditCell),
    act(Action::Edit(D::SetNull), "edit.set_null", Label::ActionEditSetNull, edit_focused)
        .short(Label::MenuShortEditSetNull),
    act(Action::Edit(D::SetDefault), "edit.set_default", Label::ActionEditSetDefault, edit_focused)
        .short(Label::MenuShortEditSetDefault),
    act(Action::Edit(D::Undo), "edit.undo", Label::ActionEditUndo, edit_focused).short(Label::MenuShortEditUndo),
    act(Action::Edit(D::Redo), "edit.redo", Label::ActionEditRedo, edit_focused),
    act(Action::Edit(D::Revert), "edit.revert", Label::ActionEditRevert, edit_focused),
    act(Action::Edit(D::AddRow), "edit.add_row", Label::ActionEditAddRow, edit_focused)
        .short(Label::MenuShortEditAddRow),
    act(Action::Edit(D::CloneRow), "edit.clone_row", Label::ActionEditCloneRow, edit_focused)
        .short(Label::MenuShortEditCloneRow),
    act(Action::Edit(D::DeleteRow), "edit.delete_row", Label::ActionEditDeleteRow, edit_focused)
        .short(Label::MenuShortEditDeleteRow),
    act(Action::Edit(D::Preview), "edit.preview", Label::ActionEditPreview, changes_reachable),
    act(Action::Edit(D::Apply), "edit.apply", Label::ActionEditApply, edit_focused).short(Label::MenuShortEditApply),
    act(Action::Edit(D::Discard), "edit.discard", Label::ActionEditDiscard, edit_focused)
        .short(Label::MenuShortEditDiscard),
    act(Action::Edit(D::Paste), "edit.paste", Label::ActionEditPaste, edit_focused),
    act(Action::Edit(D::PasteAs), "edit.paste_as", Label::ActionEditPasteAs, edit_focused),
    act(Action::Edit(D::PasteRegister), "edit.paste_register", Label::ActionEditPasteRegister, edit_focused)
        .short(Label::MenuShortEditPasteRegister),
    act(Action::Edit(D::PasteRows), "edit.paste_rows", Label::ActionEditPasteRows, edit_focused)
        .short(Label::MenuShortEditPasteRows),
    mv(Action::Changes(K::Down), "changes.down", Label::ActionChangesDown, changes_focused),
    mv(Action::Changes(K::Up), "changes.up", Label::ActionChangesUp, changes_focused),
    mv(Action::Changes(K::HalfDown), "changes.half_down", Label::ActionChangesHalfDown, changes_focused),
    mv(Action::Changes(K::HalfUp), "changes.half_up", Label::ActionChangesHalfUp, changes_focused),
    act(Action::Changes(K::Top), "changes.top", Label::ActionChangesTop, changes_focused),
    act(Action::Changes(K::Bottom), "changes.bottom", Label::ActionChangesBottom, changes_focused),
    act(Action::Changes(K::Goto), "changes.goto", Label::ActionChangesGoto, changes_focused),
    act(Action::Changes(K::ToggleView), "changes.view", Label::ActionChangesView, changes_focused),
    act(Action::Changes(K::CopySql), "changes.copy_sql", Label::ActionChangesCopySql, changes_focused),
    act(Action::Grid(G::CopyDefault), "results.copy.default", Label::ActionResultsCopyDefault, has_rows),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::TsvPlain),
        "results.copy.selection.tsv",
        Label::ActionResultsCopySelectionTsv,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::TsvHeader),
        "results.copy.selection.tsv_header",
        Label::ActionResultsCopySelectionTsvHeader,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::List),
        "results.copy.selection.list",
        Label::ActionResultsCopySelectionList,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::Csv),
        "results.copy.selection.csv",
        Label::ActionResultsCopySelectionCsv,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::Json),
        "results.copy.selection.json",
        Label::ActionResultsCopySelectionJson,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::JsonPretty),
        "results.copy.selection.json_pretty",
        Label::ActionResultsCopySelectionJsonPretty,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::Markdown),
        "results.copy.selection.markdown",
        Label::ActionResultsCopySelectionMarkdown,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::Html),
        "results.copy.selection.html",
        Label::ActionResultsCopySelectionHtml,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::Xml),
        "results.copy.selection.xml",
        Label::ActionResultsCopySelectionXml,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::SqlIn),
        "results.copy.selection.in",
        Label::ActionResultsCopySelectionIn,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::SqlInsert),
        "results.copy.selection.insert",
        Label::ActionResultsCopySelectionInsert,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Selection, CopyFormat::SqlUpdate),
        "results.copy.selection.update",
        Label::ActionResultsCopySelectionUpdate,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::TsvPlain),
        "results.copy.all.tsv",
        Label::ActionResultsCopyAllTsv,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::TsvHeader),
        "results.copy.all.tsv_header",
        Label::ActionResultsCopyAllTsvHeader,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::List),
        "results.copy.all.list",
        Label::ActionResultsCopyAllList,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::Csv),
        "results.copy.all.csv",
        Label::ActionResultsCopyAllCsv,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::Json),
        "results.copy.all.json",
        Label::ActionResultsCopyAllJson,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::JsonPretty),
        "results.copy.all.json_pretty",
        Label::ActionResultsCopyAllJsonPretty,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::Markdown),
        "results.copy.all.markdown",
        Label::ActionResultsCopyAllMarkdown,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::Html),
        "results.copy.all.html",
        Label::ActionResultsCopyAllHtml,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::Xml),
        "results.copy.all.xml",
        Label::ActionResultsCopyAllXml,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::SqlIn),
        "results.copy.all.in",
        Label::ActionResultsCopyAllIn,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::SqlInsert),
        "results.copy.all.insert",
        Label::ActionResultsCopyAllInsert,
        has_rows,
    ),
    act(
        Action::Copy(CopyScope::Fetched, CopyFormat::SqlUpdate),
        "results.copy.all.update",
        Label::ActionResultsCopyAllUpdate,
        has_rows,
    ),
    act(Action::Explorer(ExplorerAction::Import), "explorer.import", Label::ActionExplorerImport, |_| true)
        .short(Label::ImportMenu),
    act(Action::Export, "results.export", Label::ActionResultsExport, export_here).short(Label::MenuShortResultsExport),
    act(Action::ToggleDetail, "results.detail", Label::ActionResultsDetail, has_tab)
        .short(Label::MenuShortResultsDetail),
    act(Action::DetailTab, "results.detail_tab", Label::ActionResultsDetailTab, detail_panel),
    mv(Action::DetailStep(true), "results.detail_next", Label::ActionResultsDetailNext, detail_focused),
    mv(Action::DetailStep(false), "results.detail_prev", Label::ActionResultsDetailPrev, detail_focused),
    act(Action::Panel(PanelAction::Toggle), "results.panel.toggle", Label::ActionResultsPanelToggle, pane_known)
        .short(Label::MenuShortResultsPanelToggle),
    act(Action::Panel(PanelAction::Maximize), "results.panel.maximize", Label::ActionResultsPanelMaximize, pane_shown)
        .short(Label::MenuShortResultsPanelMaximize),
    mv(Action::Panel(PanelAction::Grow), "results.panel.grow", Label::ActionResultsPanelGrow, pane_sized),
    mv(Action::Panel(PanelAction::Shrink), "results.panel.shrink", Label::ActionResultsPanelShrink, pane_sized),
    act(Action::ResultTab(true), "results.tab.next", Label::ActionResultsTabNext, result_tabs)
        .short(Label::MenuShortResultsTabNext),
    act(Action::ResultTab(false), "results.tab.prev", Label::ActionResultsTabPrev, result_tabs)
        .short(Label::MenuShortResultsTabPrev),
    mv(Action::PageNext, "results.page.next", Label::ActionResultsPageNext, rows_shown),
    mv(Action::PagePrev, "results.page.prev", Label::ActionResultsPagePrev, rows_shown),
    act(Action::CountRows, "results.count", Label::ActionResultsCount, rows_shown).short(Label::MenuShortResultsCount),
    act(Action::Table(T::EditFilter), "table.filter.edit", Label::ActionTableFilterEdit, table_tab),
    act(Action::Table(T::EditOrder), "table.order.edit", Label::ActionTableOrderEdit, table_tab),
    act(Action::Table(T::Clear), "table.filter.clear", Label::ActionTableFilterClear, table_tab),
    act(Action::Table(T::OpenSql), "table.filter.open_sql", Label::ActionTableFilterOpenSql, table_tab),
    act(Action::Table(T::SortCycle), "table.sort.cycle", Label::ActionTableSortCycle, table_tab),
    act(Action::Table(T::SortAdd), "table.sort.add", Label::ActionTableSortAdd, table_tab),
    act(Action::Table(T::ColumnMenu), "table.column.menu", Label::ActionTableColumnMenu, table_tab)
        .short(Label::MenuShortTableColumnMenu),
    act(Action::Table(T::Only), "table.filter.only", Label::ActionTableFilterOnly, table_tab),
    act(Action::Table(T::Exclude), "table.filter.exclude", Label::ActionTableFilterExclude, table_tab),
    act(Action::Table(T::ClearAll), "table.filter.clear_all", Label::ActionTableFilterClearAll, table_tab),
    act(Action::Table(T::Hide), "table.column.hide", Label::ActionTableColumnHide, table_tab),
    act(Action::Table(T::Invisible), "table.invisible_columns", Label::ActionTableInvisibleColumns, table_invisible)
        .short(Label::MenuShortTableInvisibleColumns),
    act(Action::Table(T::History), "table.filter.history", Label::ActionTableFilterHistory, table_tab),
    act(Action::Table(T::BarWhere), "table.bar.where", Label::ActionTableBarWhere, table_tab),
    act(Action::Table(T::BarLimit), "table.bar.limit", Label::ActionTableBarLimit, table_tab),
    act(Action::Table(T::BarColumns), "table.bar.columns", Label::ActionTableBarColumns, table_tab),
    act(Action::Table(T::BarRows), "table.bar.rows", Label::ActionTableBarRows, table_rows),
    mv(Action::Table(T::Bar(B::Prev)), "table.bar.prev", Label::ActionTableBarPrev, bar_focused),
    mv(Action::Table(T::Bar(B::Next)), "table.bar.next", Label::ActionTableBarNext, bar_focused),
    act(Action::Table(T::Bar(B::Open)), "table.bar.open", Label::ActionTableBarOpen, bar_focused),
    act(Action::Table(T::Bar(B::Remove)), "table.bar.remove", Label::ActionTableBarRemove, bar_focused),
    act(Action::Table(T::Bar(B::Add)), "table.bar.add", Label::ActionTableBarAdd, bar_focused),
    act(Action::Table(T::Bar(B::Leave)), "table.bar.leave", Label::ActionTableBarLeave, bar_focused),
    act(Action::Table(T::Bar(B::LimitApply)), "table.bar.limit_apply", Label::ActionTableBarLimitApply, bar_editing),
    act(Action::Table(T::Bar(B::LimitCancel)), "table.bar.limit_cancel", Label::ActionTableBarLimitCancel, bar_editing),
    act(Action::FilterDialog(FD::Apply), "filter.apply", Label::ActionFilterApply, filter_dialog),
    act(Action::FilterDialog(FD::Cancel), "filter.cancel", Label::ActionFilterCancel, filter_dialog),
    act(Action::FilterDialog(FD::Undo), "filter.undo", Label::ActionFilterUndo, filter_dialog),
    act(Action::FilterDialog(FD::ClearAll), "filter.clear_all", Label::ActionFilterClearAll, filter_full),
    act(Action::FilterDialog(FD::Sql), "filter.sql", Label::ActionFilterSql, filter_full),
    act(Action::FilterDialog(FD::Count), "filter.count", Label::ActionFilterCount, filter_values),
    act(Action::FilterDialog(FD::Advanced), "filter.advanced", Label::ActionFilterAdvanced, filter_popup),
    act(Action::ExplainAsPlan, "results.view_as_plan", Label::ActionResultsViewAsPlan, text_plan_shown)
        .short(Label::MenuShortResultsViewAsPlan),
    mv(Action::Plan(P::Down), "plan.down", Label::ActionPlanDown, plan_focused),
    mv(Action::Plan(P::Up), "plan.up", Label::ActionPlanUp, plan_focused),
    act(Action::Plan(P::Top), "plan.top", Label::ActionPlanTop, plan_focused),
    act(Action::Plan(P::Bottom), "plan.bottom", Label::ActionPlanBottom, plan_focused),
    mv(Action::Plan(P::PageDown), "plan.page_down", Label::ActionPlanPageDown, plan_focused),
    mv(Action::Plan(P::PageUp), "plan.page_up", Label::ActionPlanPageUp, plan_focused),
    act(Action::Plan(P::Expand), "plan.expand", Label::ActionPlanExpand, plan_focused),
    act(Action::Plan(P::Collapse), "plan.collapse", Label::ActionPlanCollapse, plan_focused),
    act(Action::Plan(P::Detail), "plan.detail", Label::ActionPlanDetail, plan_shown).short(Label::MenuShortPlanDetail),
    act(Action::Plan(P::NextView(true)), "plan.view.next", Label::ActionPlanViewNext, has_plan),
    act(Action::Plan(P::NextView(false)), "plan.view.prev", Label::ActionPlanViewPrev, has_plan),
    act(Action::Plan(P::View(PlanView::Tree)), "plan.view.tree", Label::ActionPlanViewTree, has_plan)
        .short(Label::MenuShortPlanViewTree),
    act(Action::Plan(P::View(PlanView::Summary)), "plan.view.summary", Label::ActionPlanViewSummary, has_weighed_plan)
        .short(Label::MenuShortPlanViewSummary),
    act(Action::Plan(P::View(PlanView::Icicle)), "plan.view.icicle", Label::ActionPlanViewIcicle, has_weighed_plan)
        .short(Label::MenuShortPlanViewIcicle),
    act(Action::Plan(P::View(PlanView::Flame)), "plan.view.flame", Label::ActionPlanViewFlame, has_weighed_plan)
        .short(Label::MenuShortPlanViewFlame),
    act(
        Action::Plan(P::View(PlanView::Timeline)),
        "plan.view.timeline",
        Label::ActionPlanViewTimeline,
        has_weighed_plan,
    )
    .short(Label::MenuShortPlanViewTimeline),
    act(Action::Plan(P::View(PlanView::Rows)), "plan.view.rows", Label::ActionPlanViewRows, has_weighed_plan)
        .short(Label::MenuShortPlanViewRows),
    act(Action::Plan(P::View(PlanView::Treemap)), "plan.view.treemap", Label::ActionPlanViewTreemap, has_weighed_plan)
        .short(Label::MenuShortPlanViewTreemap),
    act(Action::Plan(P::View(PlanView::Boxes)), "plan.view.boxes", Label::ActionPlanViewBoxes, has_plan)
        .short(Label::MenuShortPlanViewBoxes),
    act(Action::Plan(P::View(PlanView::Raw)), "plan.view.raw", Label::ActionPlanViewRaw, has_plan)
        .short(Label::MenuShortPlanViewRaw),
    mv(Action::Plan(P::PanLeft), "plan.pan_left", Label::ActionPlanPanLeft, plan_focused),
    mv(Action::Plan(P::PanRight), "plan.pan_right", Label::ActionPlanPanRight, plan_focused),
    act(Action::Plan(P::CopyText), "plan.copy_text", Label::ActionPlanCopyText, has_plan)
        .short(Label::MenuShortPlanCopyText),
    act(Action::Plan(P::CopyJson), "plan.copy_json", Label::ActionPlanCopyJson, has_plan)
        .short(Label::MenuShortPlanCopyJson),
    act(Action::Chart(C::Toggle), "results.chart", Label::ActionResultsChart, chartable)
        .short(Label::MenuShortResultsChart),
    mv(Action::Chart(C::Left), "chart.left", Label::ActionChartLeft, chart_focused),
    mv(Action::Chart(C::Right), "chart.right", Label::ActionChartRight, chart_focused),
    mv(Action::Chart(C::Up), "chart.up", Label::ActionChartUp, chart_focused),
    mv(Action::Chart(C::Down), "chart.down", Label::ActionChartDown, chart_focused),
    act(Action::Chart(C::First), "chart.first", Label::ActionChartFirst, chart_focused),
    act(Action::Chart(C::Last), "chart.last", Label::ActionChartLast, chart_focused),
    act(Action::Chart(C::NextKind(true)), "chart.kind.next", Label::ActionChartKindNext, has_chart),
    act(Action::Chart(C::NextKind(false)), "chart.kind.prev", Label::ActionChartKindPrev, has_chart),
    act(Action::Chart(C::Kind(Kind::Bar)), "chart.kind.bar", Label::ActionChartKindBar, has_chart)
        .short(Label::MenuShortChartKindBar),
    act(Action::Chart(C::Kind(Kind::HBar)), "chart.kind.hbar", Label::ActionChartKindHbar, has_chart)
        .short(Label::MenuShortChartKindHbar),
    act(Action::Chart(C::Kind(Kind::Line)), "chart.kind.line", Label::ActionChartKindLine, has_chart)
        .short(Label::MenuShortChartKindLine),
    act(Action::Chart(C::PickX), "chart.pick_x", Label::ActionChartPickX, has_chart).short(Label::MenuShortChartPickX),
    act(Action::Chart(C::PickY), "chart.pick_y", Label::ActionChartPickY, has_chart).short(Label::MenuShortChartPickY),
    act(Action::Chart(C::PickBy), "chart.pick_by", Label::ActionChartPickBy, has_chart)
        .short(Label::MenuShortChartPickBy),
    act(Action::Chart(C::Log), "chart.log", Label::ActionChartLog, has_chart).short(Label::MenuShortChartLog),
    act(Action::Chart(C::CopyData), "chart.copy_data", Label::ActionChartCopyData, has_chart)
        .short(Label::MenuShortChartCopyData),
    act(Action::Chart(C::CopyText), "chart.copy_text", Label::ActionChartCopyText, has_chart)
        .short(Label::MenuShortChartCopyText),
    act(Action::Chart(C::GotoRow), "chart.goto_row", Label::ActionChartGotoRow, chart_focused)
        .short(Label::MenuShortChartGotoRow),
    act(Action::Relations(RA::Open), "relations.open", Label::ActionRelationsOpen, relations_openable)
        .short(Label::MenuShortRelationsOpen),
    act(
        Action::Relations(RA::AtCursor),
        "relations.at_cursor",
        Label::ActionRelationsAtCursor,
        editor_relations_offered,
    )
    .short(Label::MenuShortRelationsOpen),
    mv(Action::Relations(RA::Down), "relations.down", Label::ActionRelationsDown, relations_focused),
    mv(Action::Relations(RA::Up), "relations.up", Label::ActionRelationsUp, relations_focused),
    mv(Action::Relations(RA::Left), "relations.left", Label::ActionRelationsLeft, relations_focused),
    mv(Action::Relations(RA::Right), "relations.right", Label::ActionRelationsRight, relations_focused),
    act(Action::Relations(RA::First), "relations.first", Label::ActionRelationsFirst, relations_focused),
    act(Action::Relations(RA::Last), "relations.last", Label::ActionRelationsLast, relations_focused),
    mv(Action::Relations(RA::HalfDown), "relations.half_down", Label::ActionRelationsHalfDown, relations_focused),
    mv(Action::Relations(RA::HalfUp), "relations.half_up", Label::ActionRelationsHalfUp, relations_focused),
    act(Action::Relations(RA::Start), "relations.start", Label::ActionRelationsStart, relations_focused)
        .short(Label::MenuShortRelationsStart),
    act(Action::Relations(RA::Back), "relations.back", Label::ActionRelationsBack, relations_focused),
    act(Action::Relations(RA::Forward), "relations.forward", Label::ActionRelationsForward, relations_focused),
    act(Action::Relations(RA::Density), "relations.density", Label::ActionRelationsDensity, relations_focused),
    act(Action::Relations(RA::Table), "relations.table", Label::ActionRelationsTable, relations_focused)
        .short(Label::MenuShortRelationsTable),
    act(Action::Relations(RA::Ddl), "relations.ddl", Label::ActionRelationsDdl, relations_focused)
        .short(Label::MenuShortRelationsDdl),
    act(Action::Relations(RA::CopyJoin), "relations.copy_join", Label::ActionRelationsCopyJoin, relations_focused)
        .short(Label::MenuShortRelationsCopyJoin),
    act(Action::Relations(RA::Details), "relations.details", Label::ActionRelationsDetails, relations_focused)
        .short(Label::MenuShortRelationsDetails),
    act(Action::Relations(RA::Notes), "relations.notes", Label::ActionRelationsNotes, relations_focused),
    mv(Action::Relations(RA::PanLeft), "relations.pan_left", Label::ActionRelationsPanLeft, relations_focused),
    mv(Action::Relations(RA::PanRight), "relations.pan_right", Label::ActionRelationsPanRight, relations_focused),
    act(Action::Relations(RA::Search), "relations.search", Label::ActionRelationsSearch, relations_focused),
    act(Action::Relations(RA::NextHit), "relations.next_hit", Label::ActionRelationsNextHit, relations_focused),
    act(Action::Relations(RA::PrevHit), "relations.prev_hit", Label::ActionRelationsPrevHit, relations_focused),
    act(Action::Relations(RA::Export), "relations.export", Label::ActionRelationsExport, relations_focused),
    act(Action::Relations(RA::Read), "relations.read", Label::ActionRelationsRead, relations_focused),
    act(Action::Relations(RA::Leave), "relations.leave", Label::ActionRelationsLeave, relations_focused),
    act(Action::Relations(RA::Referenced), "relations.referenced", Label::ActionRelationsReferenced, follow_offered)
        .short(Label::MenuShortRelationsReferenced),
    act(Action::Relations(RA::Referencing), "relations.referencing", Label::ActionRelationsReferencing, follow_offered)
        .short(Label::MenuShortRelationsReferencing),
    act(Action::Relations(RA::Peek), "relations.peek", Label::ActionRelationsPeek, follow_offered)
        .short(Label::MenuShortRelationsPeek),
    act(Action::Relations(RA::PeekClose), "relations.peek_close", Label::ActionRelationsPeekClose, peek_focused)
        .short(Label::MenuShortRelationsPeekClose),
    act(Action::Relations(RA::PeekRead), "relations.peek_read", Label::ActionRelationsPeekRead, peek_focused)
        .short(Label::MenuShortRelationsPeekRead),
    act(Action::Monitor(M::Open), "monitor.open", Label::ActionMonitorOpen, monitor_profile)
        .short(Label::MenuShortMonitorOpen),
    act(
        Action::Monitor(M::View(MonitorView::Overview)),
        "monitor.overview",
        Label::ActionMonitorOverview,
        monitor_focused,
    )
    .short(Label::MenuShortMonitorOverview),
    act(
        Action::Monitor(M::View(MonitorView::Sessions)),
        "monitor.sessions",
        Label::ActionMonitorSessions,
        monitor_focused,
    )
    .short(Label::MenuShortMonitorSessions),
    act(Action::Monitor(M::View(MonitorView::Locks)), "monitor.locks", Label::ActionMonitorLocks, monitor_focused)
        .short(Label::MenuShortMonitorLocks),
    act(
        Action::Monitor(M::View(MonitorView::Replication)),
        "monitor.replication",
        Label::ActionMonitorReplication,
        monitor_focused,
    )
    .short(Label::MenuShortMonitorReplication),
    act(Action::Monitor(M::NextView), "monitor.view.next", Label::ActionMonitorViewNext, monitor_focused),
    mv(Action::Monitor(M::Up), "monitor.up", Label::ActionMonitorUp, monitor_focused),
    mv(Action::Monitor(M::Down), "monitor.down", Label::ActionMonitorDown, monitor_focused),
    mv(Action::Monitor(M::PageUp), "monitor.page_up", Label::ActionMonitorPageUp, monitor_focused),
    mv(Action::Monitor(M::PageDown), "monitor.page_down", Label::ActionMonitorPageDown, monitor_focused),
    act(Action::Monitor(M::First), "monitor.first", Label::ActionMonitorFirst, monitor_focused),
    act(Action::Monitor(M::Last), "monitor.last", Label::ActionMonitorLast, monitor_focused),
    act(Action::Monitor(M::Pause), "monitor.pause", Label::ActionMonitorPause, monitor_focused)
        .short(Label::MenuShortMonitorPause),
    act(Action::Monitor(M::ReadNow), "monitor.read", Label::ActionMonitorRead, monitor_focused)
        .short(Label::MenuShortMonitorRead),
    act(Action::Monitor(M::Faster), "monitor.faster", Label::ActionMonitorFaster, monitor_focused),
    act(Action::Monitor(M::Slower), "monitor.slower", Label::ActionMonitorSlower, monitor_focused),
    act(Action::Monitor(M::ShowIdle), "monitor.idle", Label::ActionMonitorIdle, monitor_focused)
        .short(Label::MenuShortMonitorIdle),
    act(Action::Monitor(M::Sort), "monitor.sort", Label::ActionMonitorSort, monitor_focused),
    act(Action::Monitor(M::SortReverse), "monitor.sort_reverse", Label::ActionMonitorSortReverse, monitor_focused),
    act(Action::Monitor(M::Filter), "monitor.filter", Label::ActionMonitorFilter, monitor_focused),
    act(Action::Monitor(M::Details), "monitor.details", Label::ActionMonitorDetails, monitor_focused)
        .short(Label::MenuShortMonitorDetails),
    act(Action::Monitor(M::OpenConsole), "monitor.open_console", Label::ActionMonitorOpenConsole, monitor_focused)
        .short(Label::MenuShortMonitorOpenConsole),
    act(Action::Monitor(M::CopyQuery), "monitor.copy_query", Label::ActionMonitorCopyQuery, monitor_focused)
        .short(Label::MenuShortMonitorCopyQuery),
    act(Action::Monitor(M::Format), "monitor.format", Label::ActionMonitorFormat, monitor_focused)
        .short(Label::MenuShortMonitorFormat),
    act(Action::Monitor(M::Root), "monitor.root", Label::ActionMonitorRoot, monitor_focused),
    act(Action::Monitor(M::ServerInfo), "monitor.server", Label::ActionMonitorServer, monitor_focused)
        .short(Label::MenuShortMonitorServer),
    act(Action::Monitor(M::Back), "monitor.back", Label::ActionMonitorBack, monitor_focused),
    act(Action::Monitor(M::Cancel), "monitor.cancel", Label::ActionMonitorCancel, monitor_focused)
        .short(Label::MenuShortMonitorCancel),
    act(Action::Monitor(M::Terminate), "monitor.terminate", Label::ActionMonitorTerminate, monitor_focused)
        .short(Label::MenuShortMonitorTerminate),
    act(Action::Monitor(M::Actions), "monitor.actions", Label::ActionMonitorActions, monitor_focused)
        .short(Label::MenuShortMonitorActions),
];

pub fn spec(a: Action) -> &'static ActionSpec {
    REGISTRY.iter().find(|s| s.action == a).expect("every action is registered")
}

pub fn by_id(id: &str) -> Option<&'static ActionSpec> {
    REGISTRY.iter().find(|s| s.id == id)
}

/// Fuzzy subsequence score (case-insensitive, per `char`). Higher is better; `None` when
/// `query` is not a subsequence of `text`. Bonuses for word starts and consecutive runs.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    score(query, text, false)
}

/// [`fuzzy_score`], but the first character of `query` must start a word of `text`. The
/// command line uses it, so a short word that is not a command (`:w`) does not pick some
/// action that merely contains its letters.
pub fn word_score(query: &str, text: &str) -> Option<i32> {
    score(query, text, true)
}

fn score(query: &str, text: &str, anchored: bool) -> Option<i32> {
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let boundary = |i: usize| i == 0 || matches!(t[i - 1], ' ' | '.' | '_' | '-' | '/' | '(' | '→' | ':');
    let mut best: Option<i32> = None;
    // Try every start position of the first query char; greedy match after it.
    for start in (0..t.len()).filter(|&i| t[i] == q[0] && (!anchored || boundary(i))) {
        let mut score = 0;
        let mut qi = 0;
        let mut prev: Option<usize> = None;
        for (i, &c) in t.iter().enumerate().skip(start) {
            if qi < q.len() && c == q[qi] {
                score += 1;
                if boundary(i) {
                    score += 8;
                }
                match prev {
                    Some(p) if p + 1 == i => score += 5,
                    Some(p) => score -= ((i - p - 1) as i32).min(3),
                    None => score -= (start as i32).min(5),
                }
                prev = Some(i);
                qi += 1;
            }
        }
        if qi == q.len() {
            best = Some(best.map_or(score, |b: i32| b.max(score)));
        }
    }
    best
}

/// Registry indices matching `query` ([`word_score`]), best first (ties keep registry order).
/// Each action is matched against its label in the UI language, its English label and its id,
/// so English words also find actions while the UI is in Korean.
pub fn search(query: &str, i18n: &I18n) -> Vec<usize> {
    let mut hits: Vec<(i32, usize)> = REGISTRY
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            [s.label.text(i18n.lang), s.label.text(Lang::En), s.id]
                .iter()
                .filter_map(|t| word_score(query, t))
                .max()
                .map(|sc| (sc, i))
        })
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    hits.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests;
