//! The `:` command line: its list of candidates, its keys and running what was
//! chosen or typed. The grammar of the commands is in [`super::command`].

use super::command::{
    self, ArgCompletion, ArgKind, COMMANDS, CommandSpec, Parsed, SETTINGS, SetError, SetValue, Setting, ThemeCommand,
};
use super::*;
use crate::widgets::editor::{ExDone, ExError, MarkNotice, SearchNotice, is_ex};
use crate::widgets::text_input::InputResult;

/// A name `:use` looked for in a list read earlier and did not find there.
#[derive(Clone, Debug)]
enum Missing {
    Database(String),
    /// A schema, of this database.
    Schema(String, String),
}

impl Missing {
    /// What to read again.
    fn ask(&self) -> UseAsk {
        match self {
            Missing::Database(_) => UseAsk::Databases,
            Missing::Schema(db, _) => UseAsk::Schemas(db.clone()),
        }
    }

    fn name(&self) -> String {
        match self {
            Missing::Database(n) | Missing::Schema(_, n) => n.clone(),
        }
    }

    /// Why nothing switches, once the server's answer does not have it either.
    fn refusal(&self) -> Msg {
        match self.clone() {
            Missing::Database(database) => Msg::ContextUnknownDatabase { database },
            Missing::Schema(database, schema) => Msg::ContextUnknownSchema { schema, database },
        }
    }
}

/// What a pending `:use` asked the server for: the databases, or the schemas of a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UseAsk {
    Databases,
    Schemas(String),
}

/// A `:use` waiting for the server, bound to its tab and binding and to the
/// profile's connection (generation).
#[derive(Clone, Debug)]
pub(crate) struct PendingUse {
    tab: TabId,
    binding: u64,
    profile: ProfileId,
    generation: u64,
    database: Option<String>,
    schema: Option<String>,
    /// What was asked, in order (each at most once).
    asked: Vec<UseAsk>,
}

/// One row of the command line's list, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRow {
    /// What the row completes to (`:conn <profile>`, a profile, `language=ko`); empty for an
    /// action.
    pub name: Localized,
    pub label: Localized,
    /// Its keys in the context below the command line, if any.
    pub keys: String,
}

/// The action a setting value stands for, if there is one (its keys are shown next to it).
fn setting_action(s: Setting) -> Option<Action> {
    match s {
        Setting::Language(l) => Some(Action::SetLanguage(l)),
        Setting::Icons(i) => Some(Action::SetIcons(i)),
        Setting::DefaultSource(d) => Some(Action::SetDefaultSource(d)),
        Setting::CommandsPosition(_)
        | Setting::DetailView(_)
        | Setting::Clipboard(_)
        | Setting::CopyHeader(_)
        | Setting::CopyFormat(_)
        | Setting::CursorShape(_)
        | Setting::EditorClipboard(_)
        | Setting::FormatCase(_)
        | Setting::FormatIndent(_)
        | Setting::AutoPairs(_)
        | Setting::SoftTabBackspace(_)
        | Setting::RunHints(_)
        | Setting::CompletionDelay(_)
        | Setting::KeychainAccess(_)
        | Setting::SizeHeat(_)
        | Setting::CellColors(_)
        | Setting::YankFlash(_)
        | Setting::Animations(_)
        | Setting::Tips(_)
        | Setting::ChangesView(_)
        | Setting::Background(_)
        | Setting::PasteNull(_)
        | Setting::FilterHistory(_)
        | Setting::WhatsNew(_)
        | Setting::UpdateCheck(_)
        | Setting::MonitorInterval(_)
        | Setting::IdleDisconnect(_)
        | Setting::LockWait(_) => None,
    }
}

impl App {
    /// `Ctrl+K` / `:`: open the command line, or close it when it is open.
    pub(super) fn toggle_commands(&mut self) {
        self.overlays.close(OverlayKind::WhichKey);
        if self.overlays.is_open(OverlayKind::Commands) {
            self.overlays.close(OverlayKind::Commands);
        } else if !self.layout.too_small {
            let editor = self.focus == Focus::Editor && !self.tabs.is_empty();
            let t = self.tab_mut();
            t.popup = None;
            t.completion_due = None;
            // From the editor, the line starts with the range Vim puts there (`'<,'>` in
            // Visual mode, `.,.+2` after a count).
            let mut input = TextInput::default();
            if editor {
                input.set(&t.editor.cmdline_range());
            }
            self.overlays.push(Overlay::Commands(CommandLine {
                input,
                items: Vec::new(),
                selected: 0,
                error: None,
                picked: false,
                list: Default::default(),
                offset: 0,
                press: Default::default(),
                sql: None,
                paths: None,
            }));
            self.refresh_commands();
        }
    }

    /// A command can run here: the action it runs, if any, is available now.
    /// What `:use` completes: the active tab's server's databases, then `.schema` for the
    /// schemas of the tab's database, as far as they are known.
    fn context_names(&self) -> Vec<String> {
        let t = self.tab();
        let Some(p) = t.profile else { return Vec::new() };
        // One level (MySQL): the schemas, which are the databases.
        if self.schema_only(Some(p)) {
            let schemas = self.conns.get(p).map(|c| c.tree.schemas.iter().map(|s| s.name.clone()).collect::<Vec<_>>());
            return schemas.unwrap_or_default().iter().map(|s| command::context_name(s)).collect();
        }
        let mut out: Vec<String> = match self.conns.get(p).and_then(|c| c.databases.as_ref()) {
            Some(Ok(dbs)) => dbs.iter().map(|d| command::context_name(d)).collect(),
            _ => Vec::new(),
        };
        let schemas: Vec<String> = match self.other_database(t) {
            None => {
                self.conns.get(p).map(|c| c.tree.schemas.iter().map(|s| s.name.clone()).collect()).unwrap_or_default()
            }
            Some(db) => self.conns.aux(p, db).and_then(|a| a.schemas.clone()).and_then(Result::ok).unwrap_or_default(),
        };
        out.extend(schemas.iter().map(|s| format!(".{}", command::context_name(s))));
        out
    }

    /// Whether database `db` (`None`: the profile's own) and `schema` of profile `p` may be
    /// there: missing only when a list that was read does not have the name (that
    /// list may be out of date, so the server is asked again before anything is refused).
    fn context_known(&self, p: ProfileId, db: Option<&str>, schema: Option<&str>) -> Result<(), Missing> {
        let own = self.own_database(p);
        let database = db.unwrap_or(&own).to_string();
        if let Some(Ok(dbs)) = self.conns.get(p).and_then(|c| c.databases.as_ref())
            && !dbs.contains(&database)
        {
            return Err(Missing::Database(database));
        }
        let Some(schema) = schema else { return Ok(()) };
        let schemas: Option<Vec<String>> = if database == own {
            self.conns
                .get(p)
                .filter(|c| c.connected && !c.tree.schemas_loading)
                .map(|c| c.tree.schemas.iter().map(|s| s.name.clone()).collect())
        } else {
            self.conns.aux(p, &database).and_then(|a| a.schemas.clone()).and_then(Result::ok)
        };
        match schemas {
            Some(list) if !list.iter().any(|s| s == schema) => Err(Missing::Schema(database, schema.to_string())),
            _ => Ok(()),
        }
    }

    /// `:use` of a name `missing` from a list read earlier: that list is read
    /// again from the server (the databases on the metadata session, the schemas on the metadata
    /// or aux session of that database: one catalog query), and the switch waits for the answer.
    /// It is refused only when the server's answer does not have the name either; when the
    /// server cannot be asked, the status bar says the list may be out of date.
    fn ask_for_use(&mut self, mut pending: PendingUse, missing: Missing) {
        let ask = missing.ask();
        if pending.asked.contains(&ask) {
            return self.flash(Notice::new(missing.refusal(), Level::Error));
        }
        let p = pending.profile;
        let sent = match &ask {
            UseAsk::Databases => self.ask_use_databases(p),
            UseAsk::Schemas(db) => self.ask_use_schemas(p, db),
        };
        let name = missing.name();
        if !sent {
            return self.flash(Notice::new(
                Msg::ContextListStale {
                    name,
                    key: self.key_for(Action::Explorer(ExplorerAction::Refresh), Ctx::Explorer),
                },
                Level::Warning,
            ));
        }
        pending.asked.push(ask);
        self.pending_use = Some(pending);
        self.flash(Notice::new(Msg::ContextChecking { name }, Level::Info));
    }

    /// Read profile `p`'s databases again for `:use`; `false` when it cannot be asked.
    fn ask_use_databases(&mut self, p: ProfileId) -> bool {
        let Some(c) = self.conns.get(p).filter(|c| c.connected && c.meta.is_some()) else { return false };
        // One on its way answers too.
        if !c.databases_asked {
            self.ask_databases(p, true);
        }
        true
    }

    /// Read the schemas of profile `p`'s database `db` again for `:use`; `false` when they
    /// cannot be asked for.
    fn ask_use_schemas(&mut self, p: ProfileId, db: &str) -> bool {
        if db == self.own_database(p) {
            let Some(c) = self.conns.get_mut(p).filter(|c| c.connected && c.meta.is_some()) else { return false };
            c.tree.schemas_loading = true;
            self.send_meta(p, DbCommand::LoadSchemas);
            return true;
        }
        // Another database's aux session: one that opens reads its schemas first.
        let open = self.conns.aux(p, db).is_some_and(|a| a.session.is_some());
        self.ensure_aux(p, db);
        let Some(a) = self.conns.aux_mut(p, db).filter(|a| a.session.is_some()) else { return false };
        if open {
            a.tree.schemas_loading = true;
            if let Some(s) = &a.session {
                s.send(DbCommand::LoadSchemas);
            }
        }
        true
    }

    /// The server answered what a pending `:use` asked for (`ok`: the list was read): the switch
    /// goes on when the answer has the name, is refused when it does not, and the list may be out
    /// of date when it could not be read. Only for the tab, binding and profile connection it was
    /// asked for, while that tab is the active one.
    pub(super) fn use_answered(&mut self, p: ProfileId, answer: UseAsk, ok: bool) {
        let Some(pending) = self.pending_use.take_if(|u| u.profile == p && u.asked.last() == Some(&answer)) else {
            return;
        };
        let same = self.tab().id == pending.tab
            && self.tab().binding == pending.binding
            && self.conns.is_current(p, pending.generation);
        if !same {
            return;
        }
        match self.context_known(p, pending.database.as_deref(), pending.schema.as_deref()) {
            _ if !ok => {
                let name = match answer {
                    UseAsk::Databases => pending.database.clone().unwrap_or_else(|| self.own_database(p)),
                    UseAsk::Schemas(_) => pending.schema.clone().unwrap_or_default(),
                };
                self.flash(Notice::new(
                    Msg::ContextListStale {
                        name,
                        key: self.key_for(Action::Explorer(ExplorerAction::Refresh), Ctx::Explorer),
                    },
                    Level::Warning,
                ));
            }
            Ok(()) => {
                // "Asking the server again" is over.
                if self.transient.as_ref().is_some_and(|(n, _)| matches!(n.msg, Msg::ContextChecking { .. })) {
                    self.transient = None;
                }
                let ctx = self.session_context(p, pending.database.clone(), pending.schema.clone());
                self.request_set_context(Some(ctx));
            }
            Err(missing) => self.ask_for_use(pending, missing),
        }
    }

    fn command_available(&self, spec: &CommandSpec) -> bool {
        spec.action.is_none_or(|a| (action::spec(a).when)(self))
    }

    /// The list for `input`: argument completions while an argument is typed, otherwise the
    /// commands the first word starts (exact names first) and the actions matching the text.
    /// Only what can run now is listed; an action a listed command already runs is left out.
    /// The exact name of a command that cannot run here lists nothing.
    pub fn command_items(&self, input: &str) -> Vec<CommandItem> {
        let parsed = command::parse(input);
        if let Parsed::Command { spec, arg, arg_started: true } = parsed
            && let Some(kind) = spec.arg
        {
            let c = COMMANDS.iter().position(|s| s.command == spec.command).unwrap_or(0);
            // A path (`:e`, `:w`): the names of its folder that it starts.
            if matches!(kind, ArgKind::Script | ArgKind::NewScript) && datarig_core::textfile::path::is_path(arg) {
                let n = self.path_matches(arg).len();
                return (0..n).map(|i| CommandItem::Arg { command: c, arg: ArgCompletion::Path(i) }).collect();
            }
            if matches!(kind, ArgKind::Where | ArgKind::OrderBy) {
                let n = self.overlays.command_line().and_then(|l| l.sql.as_ref()).map_or(0, |s| s.items.len());
                return (0..n).map(|i| CommandItem::Arg { command: c, arg: ArgCompletion::Sql(i) }).collect();
            }
            let scripts = self.script_names();
            let contexts = if kind == ArgKind::Context { self.context_names() } else { Vec::new() };
            let themes =
                if matches!(kind, ArgKind::Setting | ArgKind::Theme) { self.theme_names() } else { Vec::new() };
            let names: Vec<&str> = match kind {
                ArgKind::Script => scripts.iter().map(String::as_str).collect(),
                ArgKind::Context => contexts.iter().map(String::as_str).collect(),
                ArgKind::Setting | ArgKind::Theme => themes.iter().map(String::as_str).collect(),
                _ => self.profiles.iter().map(|p| p.name.as_str()).collect(),
            };
            // `:theme copy ` lists the themes: the blank after a word counts there.
            let arg = match kind {
                ArgKind::Theme if !arg.is_empty() && input.ends_with(char::is_whitespace) => format!("{arg} "),
                _ => arg.to_string(),
            };
            let mut items = command::complete_arg(kind, &arg, &names);
            // `:theme update ` with no name yet: the current theme's file first, so that `Enter`
            // updates it as `:theme update` alone does.
            if kind == ArgKind::Theme && arg.trim().eq_ignore_ascii_case("update") {
                let current =
                    |a: &ArgCompletion| matches!(a, ArgCompletion::ThemeFile(i) if names[*i] == self.theme_name);
                items.sort_by_key(|a| !current(a));
            }
            return items.into_iter().map(|arg| CommandItem::Arg { command: c, arg }).collect();
        }
        let text = input.trim();
        // A line number or `:s` goes to the editor (first, so `Enter` runs it; `:s` also lists
        // the commands it starts, `:set` …).
        if is_ex(text) && !self.tabs.is_empty() {
            let mut out = vec![CommandItem::Ex];
            if !text.contains(char::is_whitespace) {
                out.extend(
                    (0..COMMANDS.len())
                        .filter(|&i| COMMANDS[i].starts_with(text) && self.command_available(&COMMANDS[i]))
                        .map(CommandItem::Command),
                );
            }
            return out;
        }
        // A command typed by its name that cannot run here lists nothing, so `Enter` says it is
        // not available (never runs an action whose name merely matches the letters).
        if COMMANDS.iter().any(|c| c.is_named(text) && !self.command_available(c)) {
            return Vec::new();
        }
        let mut out: Vec<CommandItem> = Vec::new();
        if !text.contains(char::is_whitespace) {
            let mut cmds: Vec<usize> = (0..COMMANDS.len())
                .filter(|&i| COMMANDS[i].starts_with(text) && self.command_available(&COMMANDS[i]))
                .collect();
            cmds.sort_by_key(|&i| !COMMANDS[i].is_named(text));
            out.extend(cmds.into_iter().map(CommandItem::Command));
        }
        let covered: Vec<Action> = out
            .iter()
            .filter_map(|c| if let CommandItem::Command(i) = c { COMMANDS[*i].action } else { None })
            .collect();
        out.extend(
            action::search(text, &self.i18n)
                .into_iter()
                .filter(|&i| (REGISTRY[i].when)(self) && !covered.contains(&REGISTRY[i].action))
                .map(CommandItem::Action),
        );
        out
    }

    /// The paths the path argument `arg` of `:e` or `:w` completes to: the names its folder
    /// holds that its last part starts (a folder with `/`), as listed so far.
    pub(super) fn path_matches(&self, arg: &str) -> Vec<String> {
        let Some(l) = self.overlays.command_line().and_then(|c| c.paths.as_ref()) else { return Vec::new() };
        let cut = arg.rfind(['/', '\\']).map_or(0, |i| i + 1);
        if arg[..cut] != l.dir_text {
            return Vec::new();
        }
        super::export_path_pick::path_matches(l.entries.clone(), &l.dir_text, &arg[cut..])
    }

    /// A path argument of `:e` or `:w` is typed in `input`: its folder is read (on a worker)
    /// unless it is the one listed already.
    fn read_path_folder(&mut self, input: &str) {
        let arg = match command::parse(input) {
            Parsed::Command { spec, arg, arg_started: true }
                if matches!(spec.arg, Some(ArgKind::Script | ArgKind::NewScript))
                    && datarig_core::textfile::path::is_path(arg) =>
            {
                arg.to_string()
            }
            _ => return,
        };
        let (home, launch) = (self.home(), self.launch_dir().map(Path::to_path_buf));
        let folder = launch.unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR));
        let Some((dir, dir_text, _)) = super::export_path_pick::completion_dir(&arg, home.as_deref(), &folder) else {
            return;
        };
        if self.overlays.command_line().and_then(|c| c.paths.as_ref()).is_some_and(|l| l.dir == dir) {
            if let Some(l) = self.overlays.command_line_mut().and_then(|c| c.paths.as_mut()) {
                l.dir_text = dir_text;
            }
            return;
        }
        let d = dir.clone();
        let id = self
            .folder_reader()
            .ask(dir.clone(), move |fs| super::folder_read::Got::Listed(super::folder_read::sorted(fs, &d)));
        if let Some(c) = self.overlays.command_line_mut() {
            c.paths = Some(PathList { dir, dir_text, wait: Some(id), entries: Vec::new() });
        }
    }

    /// The folder read for a path argument answered: its names are listed.
    pub(super) fn path_folder_read(&mut self, got: Result<super::folder_read::Got, super::folder_read::NoAnswer>) {
        let Some(l) = self.overlays.command_line_mut().and_then(|c| c.paths.as_mut()) else { return };
        l.wait = None;
        if let Ok(super::folder_read::Got::Listed(Ok(items))) = got {
            l.entries = items;
        }
        let Some(c) = self.overlays.command_line() else { return };
        let input = c.input.text().to_string();
        let items = self.command_items(&input);
        if let Some(c) = self.overlays.command_line_mut() {
            c.items = items;
            c.selected = c.selected.min(c.items.len().saturating_sub(1));
        }
    }

    /// Recompute the list after the input changed (the selection goes back to the top).
    pub(super) fn refresh_commands(&mut self) {
        let Some(c) = self.overlays.command_line() else { return };
        let (input, cursor) = (c.input.text().to_string(), c.input.cursor_byte());
        self.read_path_folder(&input);
        let sql = self.command_sql(&input, cursor);
        if let Some(c) = self.overlays.command_line_mut() {
            c.sql = sql;
        }
        let items = self.command_items(&input);
        if let Some(c) = self.overlays.command_line_mut() {
            c.items = items;
            c.selected = 0;
            c.error = None;
            c.picked = false;
        }
    }

    /// The cursor moved without an edit: a completion of the argument is for where the cursor
    /// is, so it is read again there (and the list with it). Other lists depend on the text
    /// only and keep their selection.
    fn command_cursor_moved(&mut self) {
        let Some(c) = self.overlays.command_line() else { return };
        let (input, cursor, had) = (c.input.text().to_string(), c.input.cursor_byte(), c.sql.is_some());
        if had || self.command_sql(&input, cursor).is_some() {
            self.refresh_commands();
        }
    }

    /// The completion of the argument of `:where` (a condition) or `:orderby` (keys) at byte
    /// `cursor` of `input`, as the filter dialog's SQL fields complete them, offsets in `input`. Only
    /// on a table tab, with the cursor in the argument.
    fn command_sql(&mut self, input: &str, cursor: usize) -> Option<datarig_core::sql::complete::Completion> {
        let Parsed::Command { spec, arg, arg_started: true } = command::parse(input) else { return None };
        let field = match spec.arg {
            Some(ArgKind::Where) => table_query::Field::Where,
            Some(ArgKind::OrderBy) => table_query::Field::Order,
            _ => return None,
        };
        let id = self.table_command_tab(spec.name).ok()?;
        // The argument is a part of the input: where it starts there.
        let start = (arg.as_ptr() as usize).checked_sub(input.as_ptr() as usize).filter(|s| *s <= input.len())?;
        let at = cursor.checked_sub(start).filter(|at| *at <= arg.len())?;
        let mut c = self.filter_completion(id, field, arg, at, false).completion?;
        c.replace_start += start;
        // What the label replaces after the cursor stays inside the argument.
        c.trail = c.trail.min(arg.len() - at);
        Some(c)
    }

    /// Replace the input (a completion that needs more typing) and refresh the list.
    fn set_command_input(&mut self, text: &str) {
        if let Some(c) = self.overlays.command_line_mut() {
            c.input.set(text);
        }
        self.refresh_commands();
    }

    /// A `:use`, `:where` or `:orderby` argument, or a path for `:e` or `:w`, is typed and no
    /// completion was picked yet:
    /// `Enter` runs the text as it is and no entry is shown selected. The command, and the
    /// argument.
    pub fn typed_context(&self) -> Option<(&'static CommandSpec, String)> {
        let c = self.overlays.command_line()?;
        match command::parse(c.input.text()) {
            Parsed::Command { spec, arg, arg_started: true }
                if (matches!(spec.arg, Some(ArgKind::Context | ArgKind::Where | ArgKind::OrderBy))
                    || matches!(spec.arg, Some(ArgKind::Script | ArgKind::NewScript))
                        && datarig_core::textfile::path::is_path(arg))
                    && !arg.trim().is_empty()
                    && !c.picked =>
            {
                Some((spec, arg.to_string()))
            }
            _ => None,
        }
    }

    /// Keys of the command line (`overlay.commands`, text input).
    pub(super) fn command_key(&mut self, key: KeyEvent, repeat: bool) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // The first `Tab`/`↑`/`↓` on a typed `:use` argument picks the top completion.
        let first_pick = self.typed_context().is_some();
        let Some(c) = self.overlays.command_line_mut() else { return };
        let n = c.items.len().max(1);
        let moves = matches!(key.code, KeyCode::Up | KeyCode::BackTab | KeyCode::Down | KeyCode::Tab)
            || ctrl && matches!(key.code, KeyCode::Char('p' | 'n'));
        if moves {
            c.picked = true;
            if first_pick {
                return;
            }
        }
        match key.code {
            KeyCode::Esc => self.overlays.close(OverlayKind::Commands),
            KeyCode::Enter if !repeat => self.command_enter(),
            KeyCode::Enter => {}
            KeyCode::Backspace if c.input.text().is_empty() => self.overlays.close(OverlayKind::Commands),
            KeyCode::Up | KeyCode::BackTab => c.selected = (c.selected + n - 1) % n,
            KeyCode::Char('p') if ctrl => c.selected = (c.selected + n - 1) % n,
            KeyCode::Down | KeyCode::Tab => c.selected = (c.selected + 1) % n,
            KeyCode::Char('n') if ctrl => c.selected = (c.selected + 1) % n,
            _ => match c.input.handle_key(&key) {
                InputResult::Changed => self.refresh_commands(),
                InputResult::Moved => self.command_cursor_moved(),
                InputResult::Ignored => {}
            },
        }
    }

    /// `Enter`: run the selected entry. A command that still needs its argument, or a setting
    /// without its value, is completed into the input instead. With nothing listed, the typed
    /// text runs as a command; what cannot run shows an error and the command line stays.
    pub(super) fn command_enter(&mut self) {
        // A typed `:use` argument runs as it is (a completion only once picked).
        if let Some((spec, arg)) = self.typed_context() {
            if let Err(e) = self.run_command(spec, &arg)
                && let Some(c) = self.overlays.command_line_mut()
            {
                c.error = Some(e);
            }
            return;
        }
        let Some(c) = self.overlays.command_line() else { return };
        let input = c.input.text().to_string();
        let result = match c.items.get(c.selected).copied() {
            Some(CommandItem::Ex) => {
                self.run_ex(&input);
                Ok(())
            }
            Some(CommandItem::Action(i)) => {
                self.overlays.close(OverlayKind::Commands);
                self.dispatch_from(REGISTRY[i].action, tips::Source::Command);
                Ok(())
            }
            Some(CommandItem::Command(i)) if COMMANDS[i].arg.is_some_and(|k| !k.optional()) => {
                self.set_command_input(&format!("{} ", COMMANDS[i].name));
                Ok(())
            }
            Some(CommandItem::Command(i)) => self.run_command(&COMMANDS[i], ""),
            Some(CommandItem::Arg { command, arg: ArgCompletion::Profile(p) }) => {
                let name = self.profiles.get(p).map(|p| p.name.clone()).unwrap_or_default();
                self.run_command(&COMMANDS[command], &name)
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::Context(i) }) => {
                let name = self.context_names().get(i).cloned().unwrap_or_default();
                self.run_command(&COMMANDS[command], &name)
            }
            // A folder goes into the argument (its names next); a file runs the command.
            Some(CommandItem::Arg { command, arg: ArgCompletion::Path(i) }) => {
                let arg = input.split_once(char::is_whitespace).map_or("", |(_, a)| a.trim_start());
                let path = self.path_matches(arg).get(i).cloned().unwrap_or_default();
                if path.ends_with(['/', '\\']) {
                    self.set_command_input(&format!("{} {path}", COMMANDS[command].name));
                    Ok(())
                } else {
                    self.run_command(&COMMANDS[command], &path)
                }
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::Script(i) }) => {
                let name = self.script_names().get(i).cloned().unwrap_or_default();
                self.run_command(&COMMANDS[command], &name)
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::SetKey(k) }) => {
                self.set_command_input(&format!("{} {}=", COMMANDS[command].name, SETTINGS[k].key));
                Ok(())
            }
            Some(CommandItem::Arg { arg: ArgCompletion::SetValue(k, v), .. }) => {
                self.overlays.close(OverlayKind::Commands);
                self.apply_setting(SETTINGS[k].values.fixed()[v].1);
                Ok(())
            }
            Some(CommandItem::Arg { arg: ArgCompletion::Theme(_, i), .. }) => {
                let name = self.theme_names().get(i).cloned().unwrap_or_default();
                self.set_theme(&name).map(|()| self.overlays.close(OverlayKind::Commands))
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::ThemeAction(i) }) => {
                self.set_command_input(&format!("{} {} ", COMMANDS[command].name, command::THEME_ACTIONS[i].0));
                Ok(())
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::ThemeFrom(i) }) => {
                let from = self.theme_names().get(i).cloned().unwrap_or_default();
                self.set_command_input(&format!("{} copy {from} ", COMMANDS[command].name));
                Ok(())
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::ThemeFile(i) }) => {
                let name = self.theme_names().get(i).cloned().unwrap_or_default();
                self.run_command(&COMMANDS[command], &format!("update {name}"))
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::Format(i) }) => {
                self.run_command(&COMMANDS[command], super::copy::CopyFormat::MENU[i].name())
            }
            Some(CommandItem::Arg { command, arg: ArgCompletion::Scope(f, sc) }) => {
                let arg =
                    format!("{} {}", super::copy::CopyFormat::MENU[f].name(), super::copy::CopyScope::ALL[sc].name());
                self.run_command(&COMMANDS[command], &arg)
            }
            // Written into the argument; the line stays for the rest of it.
            Some(CommandItem::Arg { arg: ArgCompletion::Sql(i), .. }) => {
                if let Some(c) = self.overlays.command_line_mut()
                    && let Some(sql) = c.sql.as_ref()
                    && let Some(item) = sql.items.get(i)
                {
                    let end = (c.input.cursor_byte() + sql.trail).min(c.input.text().len());
                    let (start, text) = (sql.replace_start, item.text().to_string());
                    c.input.replace(start..end, &text);
                }
                self.refresh_commands();
                Ok(())
            }
            None => match command::parse(&input) {
                Parsed::Empty => {
                    self.overlays.close(OverlayKind::Commands);
                    Ok(())
                }
                // A command given an argument it does not take (and no action matched the text).
                Parsed::Text { word } if command::by_name(word).is_some() => {
                    Err(Notice::new(Msg::CommandsErrorNoArgs { name: word.to_string() }, Level::Error))
                }
                Parsed::Text { word } => Err(Notice::new(
                    Msg::CommandsErrorUnknown { name: datarig_core::profile::shown_typed(word).to_string() },
                    Level::Error,
                )),
                Parsed::Command { spec, arg, .. } => self.run_command(spec, arg),
            },
        };
        if let Err(e) = result
            && let Some(c) = self.overlays.command_line_mut()
        {
            c.error = Some(e);
        }
    }

    /// Run command `spec` with argument `arg`, closing the command line first. An argument
    /// that does not fit, or a command that cannot run here, is an error (and nothing runs).
    /// A command without an action of its own is counted by its name once it ran (its tip goes).
    fn run_command(&mut self, spec: &'static CommandSpec, arg: &str) -> Result<(), Notice> {
        self.run_command_here(spec, arg)?;
        if spec.action.is_none() {
            self.count_command(spec.name);
        }
        Ok(())
    }

    fn run_command_here(&mut self, spec: &'static CommandSpec, arg: &str) -> Result<(), Notice> {
        // A peek has the keys: a command on the outer rows is refused, a copy may be its own.
        if self.peek_focused() && self.peek_command(spec.command, arg)? {
            return Ok(());
        }
        let name = spec.name.to_string();
        let err = |m: Msg| Err(Notice::new(m, Level::Error));
        match (spec.command, spec.action) {
            (command::Command::Conn, _) => {
                if arg.is_empty() {
                    return err(Msg::Label(Label::CommandsErrorConnUsage));
                }
                let exact = self.profiles.iter().position(|p| p.name == arg);
                let folded = || {
                    let hits: Vec<usize> = (0..self.profiles.len())
                        .filter(|&i| self.profiles[i].name.to_lowercase() == arg.to_lowercase())
                        .collect();
                    (hits.len() == 1).then(|| hits[0])
                };
                let Some(i) = exact.or_else(folded) else {
                    return err(Msg::ProfileUnknown { name: datarig_core::profile::shown_typed(arg).to_string() });
                };
                self.overlays.close(OverlayKind::Commands);
                let id = self.profiles[i].id;
                self.quick_choose(id, QuickPurpose::Open, None);
            }
            (command::Command::Set, _) => {
                let setting = match command::parse_set(arg) {
                    Ok(SetValue::Setting(s)) => s,
                    Ok(SetValue::Theme(name)) => {
                        self.set_theme(name)?;
                        self.overlays.close(OverlayKind::Commands);
                        return Ok(());
                    }
                    Err(SetError::Usage) => return err(Msg::Label(Label::CommandsErrorSetUsage)),
                    Err(SetError::UnknownKey(key)) => {
                        return err(Msg::CommandsErrorSetKey { key, keys: command::setting_keys() });
                    }
                    Err(SetError::BadValue { key, value, values }) => {
                        return err(Msg::CommandsErrorSetValue { key: key.to_string(), value, values });
                    }
                };
                self.overlays.close(OverlayKind::Commands);
                self.apply_setting(setting);
            }
            (command::Command::NoHighlight, _) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                self.overlays.close(OverlayKind::Commands);
                self.tabs.iter_mut().for_each(|t| {
                    t.editor.clear_highlight();
                    t.find.end();
                });
            }
            (command::Command::Suspend, _) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                if !super::effects::SUSPEND_SUPPORTED {
                    return err(Msg::Label(Label::SuspendUnsupported));
                }
                self.overlays.close(OverlayKind::Commands);
                self.dispatch_from(Action::Suspend, tips::Source::Command);
            }
            (command::Command::Format, _) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                self.overlays.close(OverlayKind::Commands);
                self.focus = Focus::Editor;
                self.dispatch_from(Action::FormatSql, tips::Source::Command);
            }
            (command::Command::Ddl, _) => {
                self.ddl_command(arg.trim())?;
                self.overlays.close(OverlayKind::Commands);
            }
            (command::Command::Where, _) => {
                // Said on the command line, which stays open, when the tab is not a table tab.
                self.table_command_tab("where")?;
                self.overlays.close(OverlayKind::Commands);
                self.where_command(arg)?;
            }
            (command::Command::OrderBy, _) => {
                // Said on the command line, which stays open, when the tab is not a table tab.
                self.table_command_tab("orderby")?;
                self.overlays.close(OverlayKind::Commands);
                self.orderby_command(arg)?;
            }
            (command::Command::Filter, _) => {
                let words: Vec<String> = arg.split_whitespace().map(str::to_lowercase).collect();
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                // Every table's history: from any tab.
                if words == ["history", "clear", "all"] {
                    self.overlays.close(OverlayKind::Commands);
                    self.ask_filter_history_clear(None);
                    return Ok(());
                }
                // Said on the command line, which stays open, when the tab is not a table tab.
                let id = self.table_command_tab("filter")?;
                match words.as_slice() {
                    ["clear"] => {
                        self.overlays.close(OverlayKind::Commands);
                        self.filter_command()?;
                    }
                    ["history", "clear"] => {
                        self.overlays.close(OverlayKind::Commands);
                        self.ask_filter_history_clear(Some(id));
                    }
                    _ => return err(Msg::Label(Label::CommandsErrorFilterUsage)),
                }
            }
            (command::Command::Relations, _) => {
                self.relations_command(arg.trim())?;
                self.overlays.close(OverlayKind::Commands);
            }
            (command::Command::Monitor, _) => {
                // Said on the command line, which stays open, when there is no such profile.
                let id = self.monitor_command_profile(arg.trim())?;
                self.overlays.close(OverlayKind::Commands);
                self.open_monitor(id);
            }
            (command::Command::Explain, _) => {
                let analyze = match arg.trim() {
                    "" => false,
                    a if a.eq_ignore_ascii_case("analyze") || a.eq_ignore_ascii_case("analyse") => true,
                    _ => return err(Msg::Label(Label::PlanCommandUsage)),
                };
                self.overlays.close(OverlayKind::Commands);
                self.focus = Focus::Editor;
                self.dispatch_from(Action::Explain(analyze), tips::Source::Command);
            }
            (command::Command::TabMove, _) => {
                if !action::has_tab(self) {
                    return err(Msg::CommandsErrorUnavailable { name });
                }
                let from = self.tabs.active_index();
                let Some(to) = command::tabmove_target(arg, from, self.tabs.len()) else {
                    return err(Msg::Label(Label::CommandsErrorTabmoveUsage));
                };
                self.overlays.close(OverlayKind::Commands);
                self.move_tab_to(from, to);
            }
            (command::Command::Recover, _) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                self.overlays.close(OverlayKind::Commands);
                self.open_recover();
            }
            (command::Command::Quit, _) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                self.overlays.close(OverlayKind::Commands);
                self.close_or_quit();
            }
            (command::Command::Write | command::Command::WriteQuit, _) => {
                // A table tab's query and a DDL tab's text are not saved (as `Ctrl+S` says).
                if !self.tabs.is_empty() && !self.tab().is_query() {
                    self.overlays.close(OverlayKind::Commands);
                    match self.tab().is_ddl() {
                        true => self.say_read_only(),
                        false => self.flash(Notice::new(Label::TableTabNoSave, Level::Info)),
                    }
                    return Ok(());
                }
                let close = spec.command == command::Command::WriteQuit;
                // A path saves the tab as a file; a file tab writes its file (neither needs a
                // data directory).
                if datarig_core::textfile::path::is_path(arg) {
                    let path = self.typed_file(arg)?;
                    self.overlays.close(OverlayKind::Commands);
                    if self.tabs.is_empty() {
                        return Ok(());
                    }
                    let id = self.tab().id;
                    self.save_file_as(id, path.clone(), false);
                    let saved = self
                        .tabs
                        .get(id)
                        .is_some_and(|t| t.doc.file.as_ref().is_some_and(|f| f.path == path) && !t.file_unsaved());
                    if close && saved {
                        self.close_or_quit();
                    }
                    return Ok(());
                }
                if arg.is_empty() && self.tab().is_file() {
                    self.overlays.close(OverlayKind::Commands);
                    let id = self.tab().id;
                    if self.save_file(id) && close {
                        self.close_or_quit();
                    }
                    return Ok(());
                }
                if !self.scripts_available() {
                    return err(Msg::Label(Label::ScriptsNoDataDir));
                }
                let id = self.tab().id;
                if !arg.is_empty() {
                    let before = self.tab().doc.script.clone();
                    self.save_as(id, arg).map_err(|l| Notice::new(l, Level::Error))?;
                    self.overlays.close(OverlayKind::Commands);
                    // Only once it was written (a failed write said why and keeps the tab).
                    let saved =
                        self.tab().id == id && self.tab().doc.script.is_some() && self.tab().doc.script != before;
                    if close && saved {
                        self.close_or_quit();
                    }
                    return Ok(());
                }
                self.overlays.close(OverlayKind::Commands);
                if self.tab().script().is_none() {
                    self.ask_script_name(id, close);
                } else {
                    self.save_current();
                    if close && !self.tab().doc.conflict {
                        match self.tab().doc.save_error.clone() {
                            None => self.close_or_quit(),
                            // Said every time, not only on the first failure: the tab stays.
                            Some(reason) => {
                                let error = self.reason_text(&reason);
                                self.flash(Notice::new(Msg::ScriptsWriteQuitFailed { error }, Level::Error));
                            }
                        }
                    }
                }
            }
            (command::Command::Import, _) => {
                self.overlays.close(OverlayKind::Commands);
                self.import_action();
            }
            (command::Command::Export, _) => {
                if !self.command_available(spec) {
                    return err(Msg::CommandsErrorUnavailable { name });
                }
                if arg.trim().is_empty() {
                    self.overlays.close(OverlayKind::Commands);
                    self.export_action();
                    return Ok(());
                }
                let request = self.export_request(arg)?;
                self.overlays.close(OverlayKind::Commands);
                self.start_export(request);
            }
            (command::Command::Copy, _) => {
                use super::copy::{CopyFormat, CopyScope};
                if arg.is_empty() {
                    return err(Msg::Label(Label::CommandsErrorCopyUsage));
                }
                let (word, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
                let rest = rest.trim();
                let scope = match rest.to_lowercase().as_str() {
                    "" => None,
                    s => CopyScope::ALL.into_iter().find(|c| c.name() == s),
                };
                // `:copy insert <schema.table>`: SQL INSERT statements for the table named (a
                // word that is not a scope; a table named like one is quoted: "all").
                if word.eq_ignore_ascii_case("insert") && !rest.is_empty() && scope.is_none() {
                    self.overlays.close(OverlayKind::Commands);
                    self.copy_into(rest);
                    return Ok(());
                }
                let Some(format) = CopyFormat::parse(word) else {
                    return err(Msg::CommandsErrorCopyFormat { format: word.to_string() });
                };
                if !rest.is_empty() && scope.is_none() {
                    return err(Msg::Label(Label::CommandsErrorCopyUsage));
                }
                self.overlays.close(OverlayKind::Commands);
                match scope {
                    Some(scope) => self.copy_scoped(scope, format),
                    None => self.copy(super::copy::CopyWhat::All, format, false),
                }
            }
            (command::Command::Use, _) => {
                if !self.command_available(spec) {
                    return err(Msg::CommandsErrorUnavailable { name });
                }
                if arg.is_empty() {
                    self.overlays.close(OverlayKind::Commands);
                    self.request_set_context(None);
                    return Ok(());
                }
                let Some((db, schema)) = command::parse_context(arg) else {
                    return err(Msg::Label(Label::CommandsErrorUseUsage));
                };
                let Some(p) = self.tab().profile else {
                    self.overlays.close(OverlayKind::Commands);
                    return Ok(());
                };
                // One level (MySQL): `:use name` and `:use .name` name the schema.
                let (db, schema) = match (self.schema_only(Some(p)), db, schema) {
                    (true, Some(_), Some(_)) => return err(Msg::Label(Label::CommandsErrorUseUsage)),
                    (true, db, schema) => (None, schema.or(db)),
                    (false, db, schema) => (db, schema),
                };
                let db = db.or_else(|| self.tab().context.database.clone());
                // A name the app does not know yet goes to the server, which says;
                // one a list read earlier does not have is asked for again first.
                self.overlays.close(OverlayKind::Commands);
                if let Err(missing) = self.context_known(p, db.as_deref(), schema.as_deref()) {
                    let t = self.tab();
                    let generation = self.conns.get(p).map_or(0, |c| c.generation);
                    let pending = PendingUse {
                        tab: t.id,
                        binding: t.binding,
                        profile: p,
                        generation,
                        database: db,
                        schema,
                        asked: Vec::new(),
                    };
                    self.ask_for_use(pending, missing);
                    return Ok(());
                }
                let ctx = self.session_context(p, db, schema);
                self.request_set_context(Some(ctx));
            }
            (command::Command::Theme, _) => {
                match command::parse_theme(arg) {
                    Some(ThemeCommand::Copy { from, name }) => self.copy_theme(from, name),
                    Some(ThemeCommand::New { name }) => self.new_theme(name),
                    Some(ThemeCommand::Update { name }) => self.update_theme(name),
                    None => return err(Msg::Label(Label::CommandsErrorThemeUsage)),
                }
                .map_err(|e| Notice::new(self.author_error_msg(&e), Level::Error))?;
                self.overlays.close(OverlayKind::Commands);
            }
            (command::Command::Edit, _) => {
                // Without a name: the tree of the saved queries.
                if arg.is_empty() {
                    self.overlays.close(OverlayKind::Commands);
                    self.open_script_chooser();
                    return Ok(());
                }
                // A path (`/`, `~`, `./`, `../`) is a file; anything else a saved query's name.
                if datarig_core::textfile::path::is_path(arg) {
                    let path = self.typed_file(arg)?;
                    self.overlays.close(OverlayKind::Commands);
                    self.open_file(path);
                    return Ok(());
                }
                self.open_script_named(arg)?;
                self.overlays.close(OverlayKind::Commands);
            }
            (command::Command::EditReload, _) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                // Said on the command line, which stays open, when the tab has no file.
                let name = self.reload_name()?;
                self.overlays.close(OverlayKind::Commands);
                self.request_reload(name);
            }
            // Run whenever asked: what cannot run now says why (no transaction, one running, no
            // profile, not a table tab).
            (
                command::Command::Commit
                | command::Command::Rollback
                | command::Command::Tx
                | command::Command::Session
                | command::Command::Changes
                | command::Command::Apply
                | command::Command::Discard
                | command::Command::TabDuplicate,
                Some(a),
            ) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                self.overlays.close(OverlayKind::Commands);
                self.dispatch_from(a, tips::Source::Command);
            }
            (_, Some(a)) => {
                if !arg.is_empty() {
                    return err(Msg::CommandsErrorNoArgs { name });
                }
                if !(action::spec(a).when)(self) {
                    return err(Msg::CommandsErrorUnavailable { name });
                }
                self.overlays.close(OverlayKind::Commands);
                self.dispatch_from(a, tips::Source::Command);
            }
            (_, None) => {}
        }
        Ok(())
    }

    /// Run `text` as an editor command on the active tab's editor, which gets the focus; what
    /// it found or why it could not run is said.
    fn run_ex(&mut self, text: &str) {
        self.overlays.close(OverlayKind::Commands);
        self.focus = Focus::Editor;
        let t = self.tab_mut();
        let version = t.editor.version();
        let result = t.editor.ex(text);
        let changed = t.editor.version() != version;
        let notice = match result {
            Ok(ExDone::Substituted { count, lines }) if count > 2 => {
                let msg = if lines == 1 {
                    Msg::EditorExSubstitutedOneLine { count: count as u64 }
                } else {
                    Msg::EditorExSubstituted { count: count as u64, lines: lines.to_string() }
                };
                Some(Notice::new(msg, Level::Info))
            }
            Ok(ExDone::Format { first, last }) => {
                if changed {
                    self.edited();
                }
                return self.format_lines(first, last);
            }
            Ok(_) => None,
            Err(ExError::ReadOnly) => return self.say_read_only(),
            Err(e) => Some(Notice::new(ex_error(e), Level::Error)),
        };
        if changed {
            self.edited();
        }
        if let Some(n) = notice {
            self.flash(n);
        }
    }

    /// The saved queries as `:e` takes them: paths without the extension.
    fn script_names(&self) -> Vec<String> {
        self.script_list
            .iter()
            .filter(|e| !e.folder)
            .map(|e| datarig_core::scripts::stem_path(&e.path).to_string())
            .collect()
    }

    pub(super) fn apply_setting(&mut self, s: Setting) {
        match s {
            Setting::Language(l) => self.set_language(l),
            Setting::Icons(i) => self.set_icons(i),
            Setting::DefaultSource(d) => self.set_default_source(d),
            Setting::CommandsPosition(p) => self.set_prefs(s, |x| x.commands_position = p),
            Setting::DetailView(v) => self.set_prefs(s, |x| x.detail_view = v),
            Setting::Clipboard(c) => self.set_prefs(s, |x| x.clipboard = c),
            Setting::CopyHeader(c) => self.set_prefs(s, |x| x.copy_header = c),
            Setting::CopyFormat(f) => self.set_prefs(s, |x| x.copy_format = f),
            Setting::CursorShape(c) => self.set_prefs(s, |x| x.cursor_shape = c),
            Setting::EditorClipboard(c) => self.set_prefs(s, |x| x.editor_clipboard = c),
            Setting::FormatCase(c) => self.set_prefs(s, |x| x.format_case = c),
            Setting::FormatIndent(i) => self.set_prefs(s, |x| x.format_indent = i),
            Setting::AutoPairs(a) => self.set_prefs(s, |x| x.auto_pairs = a),
            Setting::SoftTabBackspace(b) => self.set_prefs(s, |x| x.soft_tab_backspace = b),
            Setting::RunHints(h) => self.set_prefs(s, |x| x.run_hints = h),
            Setting::CompletionDelay(d) => self.set_prefs(s, |x| x.completion_delay = d),
            Setting::KeychainAccess(a) => self.set_keychain_access(a),
            Setting::SizeHeat(h) => self.set_prefs(s, |x| x.size_heat = h),
            Setting::CellColors(c) => self.set_prefs(s, |x| x.cell_colors = c),
            Setting::YankFlash(f) => self.set_prefs(s, |x| x.yank_flash = f),
            Setting::Animations(a) => self.set_prefs(s, |x| x.animations = a),
            Setting::Tips(t) => self.set_prefs(s, |x| x.tips = t),
            Setting::ChangesView(v) => {
                // The view `s` chose for this run gives way to the setting.
                self.changes_view = None;
                self.set_prefs(s, |x| x.changes_view = v)
            }
            Setting::Background(b) => self.set_ui_background(s, b),
            Setting::PasteNull(n) => self.set_prefs(s, |x| x.paste_null = n),
            Setting::FilterHistory(h) => self.set_prefs(s, |x| x.filter_history = h),
            Setting::WhatsNew(w) => self.set_prefs(s, |x| x.whats_new = w),
            Setting::UpdateCheck(c) => self.set_prefs(s, |x| x.update_check = c),
            Setting::MonitorInterval(i) => self.set_prefs(s, |x| x.monitor_interval = i),
            Setting::IdleDisconnect(d) => self.set_prefs(s, |x| x.idle_disconnect = d),
            Setting::LockWait(d) => self.set_prefs(s, |x| x.lock_wait = d),
        }
    }

    /// Change one of the display, result or clipboard settings (`s`), save it and say so: its name and new value.
    fn set_prefs(&mut self, s: Setting, change: impl FnOnce(&mut datarig_core::config::Prefs)) {
        change(&mut self.prefs);
        let saved = self.persist();
        let spec = SETTINGS.iter().find(|x| x.values.fixed().iter().any(|v| v.1 == s));
        let msg = spec.and_then(|spec| {
            let value = spec.values.fixed().iter().find(|v| v.1 == s)?;
            Some(Msg::SettingChanged {
                name: self.i18n.label(spec.label).to_string(),
                value: self.i18n.label(value.2).to_string(),
            })
        });
        // A duration that is not one of the presets: its value as written.
        let custom = |label: Label, d: Option<std::time::Duration>| Msg::SettingChanged {
            name: self.i18n.label(label).to_string(),
            value: datarig_core::policy::format_timeout(d),
        };
        let msg = msg.or(match s {
            Setting::IdleDisconnect(d) => Some(custom(Label::SettingIdleDisconnect, d)),
            Setting::LockWait(d) => Some(custom(Label::SettingLockWait, d)),
            _ => None,
        });
        if let Some(m) = saved.or(msg.map(|m| Notice::new(m, Level::Info))) {
            self.flash(m);
        }
    }

    /// `ui.background`: save it; switching to the terminal's background on a theme that has
    /// one of its own says, in one line, that it is not painted now (text made for it may read
    /// worse on the terminal's), in place of the usual message.
    fn set_ui_background(&mut self, s: Setting, b: datarig_core::config::UiBackground) {
        let own = matches!(self.theme.bg, ratatui::style::Color::Rgb(..));
        if b != datarig_core::config::UiBackground::Terminal || !own {
            return self.set_prefs(s, |x| x.background = b);
        }
        self.prefs.background = b;
        let note = Notice::new(Msg::SettingBackgroundNote { theme: self.theme_name.clone() }, Level::Info);
        let m = self.persist().unwrap_or(note);
        self.flash(m);
    }

    /// A note about what is being typed, shown above the input line: the `icons` setting's
    /// description with a preview of the glyphs, while `:set icons` is being typed.
    pub fn command_note(&self) -> Option<Localized> {
        let c = self.overlays.command_line()?;
        let Parsed::Command { spec, arg, arg_started: true } = command::parse(c.input.text()) else { return None };
        let key = arg.split('=').next().unwrap_or("").trim();
        (spec.command == command::Command::Set && !key.is_empty() && "icons".starts_with(key))
            .then(|| self.i18n.msg(&Msg::SettingIconsHelp { preview: crate::icons::preview() }))
    }

    /// The rows of the command line's list, in its order.
    pub fn command_rows(&self) -> Vec<CommandRow> {
        let Some(c) = self.overlays.command_line() else { return Vec::new() };
        let ctx = self.context_below_commands();
        let keys = |a: Action| self.keymap.keys_label_in(a, ctx, self.enhanced_keys);
        c.items
            .iter()
            .map(|item| match *item {
                CommandItem::Ex => CommandRow {
                    name: Localized::verbatim(format!(":{}", c.input.text().trim())),
                    label: self.i18n.label(Label::CommandEx),
                    keys: String::new(),
                },
                CommandItem::Action(i) => CommandRow {
                    name: Localized::verbatim(""),
                    label: self.i18n.label(REGISTRY[i].label),
                    keys: keys(REGISTRY[i].action),
                },
                CommandItem::Command(i) => {
                    let spec = &COMMANDS[i];
                    let mut name = format!(":{}", spec.name);
                    for a in spec.aliases {
                        name.push_str(&format!(", :{a}"));
                    }
                    if let Some(kind) = spec.arg {
                        let (arg, optional) = match kind {
                            ArgKind::Profile => (Label::CommandsArgProfile, false),
                            ArgKind::OptionalProfile => (Label::CommandsArgProfile, true),
                            ArgKind::Setting => (Label::CommandsArgSetting, false),
                            ArgKind::Script => (Label::CommandsArgScript, true),
                            ArgKind::NewScript => (Label::CommandsArgScript, true),
                            ArgKind::Format => (Label::CommandsArgFormat, false),
                            ArgKind::Context => (Label::CommandsArgContext, true),
                            ArgKind::Object => (Label::CommandsArgObject, true),
                            ArgKind::Table => (Label::CommandsArgTable, true),
                            ArgKind::Analyze => (Label::CommandsArgAnalyze, true),
                            ArgKind::Theme => (Label::CommandsArgTheme, false),
                            ArgKind::TabPosition => (Label::CommandsArgTabPosition, true),
                            ArgKind::Export => (Label::CommandsArgExport, true),
                            ArgKind::Where => (Label::CommandsArgWhere, true),
                            ArgKind::OrderBy => (Label::CommandsArgOrderby, true),
                            ArgKind::FilterOp => (Label::CommandsArgFilter, false),
                        };
                        let arg = arg.text(self.i18n.lang);
                        name.push_str(&if optional { format!(" [{arg}]") } else { format!(" {arg}") });
                    }
                    CommandRow {
                        // The command's syntax around its localized argument name.
                        name: Localized::verbatim(name),
                        label: self.i18n.label(spec.label),
                        keys: spec.action.map(keys).unwrap_or_default(),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::Profile(p), .. } => {
                    let p = &self.profiles[p];
                    let (addr, db, _) = p.endpoint();
                    CommandRow {
                        name: Localized::verbatim(p.name.clone()),
                        label: Localized::verbatim(format!("{addr}/{db}")),
                        keys: String::new(),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::Context(i), .. } => CommandRow {
                    name: Localized::verbatim(self.context_names().get(i).cloned().unwrap_or_default()),
                    label: Localized::verbatim(""),
                    keys: String::new(),
                },
                CommandItem::Arg { arg: ArgCompletion::Path(i), .. } => {
                    let input = self.overlays.command_line().map(|c| c.input.text().to_string()).unwrap_or_default();
                    let arg = input.split_once(char::is_whitespace).map_or("", |(_, a)| a.trim_start());
                    CommandRow {
                        name: Localized::verbatim(self.path_matches(arg).get(i).cloned().unwrap_or_default()),
                        label: Localized::verbatim(""),
                        keys: String::new(),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::Script(i), .. } => CommandRow {
                    name: Localized::verbatim(self.script_names().get(i).cloned().unwrap_or_default()),
                    label: Localized::verbatim(""),
                    keys: String::new(),
                },
                CommandItem::Arg { arg: ArgCompletion::Format(i), .. } => {
                    let f = super::copy::CopyFormat::MENU[i];
                    CommandRow {
                        name: Localized::verbatim(f.name()),
                        label: self.i18n.label(f.menu_label()),
                        keys: keys(Action::Copy(super::copy::CopyScope::Selection, f)),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::Scope(f, sc), .. } => {
                    let (f, sc) = (super::copy::CopyFormat::MENU[f], super::copy::CopyScope::ALL[sc]);
                    let a = Action::Copy(sc, f);
                    CommandRow {
                        name: Localized::verbatim(format!("{} {}", f.name(), sc.name())),
                        label: self.i18n.label(action::spec(a).label),
                        keys: keys(a),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::ThemeAction(i), .. } => {
                    let (word, label) = command::THEME_ACTIONS[i];
                    CommandRow { name: Localized::verbatim(word), label: self.i18n.label(label), keys: String::new() }
                }
                CommandItem::Arg { arg: ArgCompletion::ThemeFrom(i) | ArgCompletion::ThemeFile(i), .. } => {
                    let name = self.theme_names().get(i).cloned().unwrap_or_default();
                    CommandRow { label: self.theme_label(&name), name: Localized::verbatim(name), keys: String::new() }
                }
                CommandItem::Arg { arg: ArgCompletion::SetKey(k), .. } => CommandRow {
                    name: Localized::verbatim(format!("{}=", SETTINGS[k].key)),
                    label: self.i18n.label(SETTINGS[k].label),
                    keys: SETTINGS[k].value_list(),
                },
                CommandItem::Arg { arg: ArgCompletion::Theme(k, i), .. } => {
                    let name = self.theme_names().get(i).cloned().unwrap_or_default();
                    CommandRow {
                        name: Localized::verbatim(format!("{}={name}", SETTINGS[k].key)),
                        label: self.theme_label(&name),
                        keys: String::new(),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::Sql(i), .. } => {
                    let item = c.sql.as_ref().and_then(|s| s.items.get(i));
                    CommandRow {
                        name: Localized::verbatim(item.map(|c| c.label.clone()).unwrap_or_default()),
                        label: item
                            .map(|c| self.i18n.label(crate::widgets::popup::kind_label(c.kind)))
                            .unwrap_or_else(|| Localized::verbatim("")),
                        keys: String::new(),
                    }
                }
                CommandItem::Arg { arg: ArgCompletion::SetValue(k, v), .. } => {
                    let (value, setting, label) = SETTINGS[k].values.fixed()[v];
                    CommandRow {
                        name: Localized::verbatim(format!("{}={value}", SETTINGS[k].key)),
                        label: self.i18n.label(label),
                        keys: setting_action(setting).map(keys).unwrap_or_default(),
                    }
                }
            })
            .collect()
    }
}

/// What an editor command that could not run says.
pub(super) fn ex_error(e: ExError) -> Msg {
    match e {
        ExError::Unsupported(command) => Msg::EditorExUnsupported { command },
        ExError::ReadOnly => Msg::Label(Label::EditorReadOnly),
        ExError::InvalidRange => Msg::Label(Label::EditorExInvalidRange),
        ExError::Backwards => Msg::Label(Label::EditorExBackwards),
        ExError::Confirm => Msg::Label(Label::EditorExConfirm),
        ExError::Trailing(text) => Msg::EditorExTrailing { text },
        ExError::Mark(MarkNotice::NotSet(c)) => Msg::EditorMarkNotSet { mark: c.to_string() },
        ExError::Mark(MarkNotice::Unknown(c)) => Msg::EditorMarkUnknown { mark: c.to_string() },
        ExError::Pattern(SearchNotice::NotFound(pattern)) => Msg::EditorSearchNotFound { pattern },
        ExError::Pattern(SearchNotice::Invalid(error)) => Msg::EditorSearchInvalid { error },
        ExError::Pattern(SearchNotice::NoPrevious) => Msg::Label(Label::EditorSearchNoPrevious),
        ExError::Pattern(SearchNotice::NoWord) => Msg::Label(Label::EditorSearchNoWord),
        ExError::Pattern(SearchNotice::Wrapped { .. }) => Msg::Label(Label::EditorSearchWrappedBottom),
    }
}

/// One entry of the command line's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandItem {
    /// An action of [`REGISTRY`] (by index).
    Action(usize),
    /// A command of [`command::COMMANDS`] (by index).
    Command(usize),
    /// A completion of the argument of the command `command` (index into `COMMANDS`).
    Arg { command: usize, arg: command::ArgCompletion },
    /// The text typed, as an editor command (a line number, `:s`).
    Ex,
}

/// The `:` command line: an input line and the matching commands, arguments and actions (a
/// popup near the top by default, the last line with `commands.position = bottom`).
pub struct CommandLine {
    pub input: TextInput,
    /// The folder a path argument (`:e`, `:w`) completes in.
    pub paths: Option<PathList>,
    /// Best match first.
    pub items: Vec<CommandItem>,
    pub selected: usize,
    /// Why the last `Enter` did nothing (unknown command, bad argument); typing clears it.
    pub error: Option<Notice>,
    /// `Tab`/`↑`/`↓` picked an entry since the input last changed. Until then `Enter` on a
    /// `:use` argument runs what was typed, never the top completion.
    pub picked: bool,
    /// Where the entries were drawn and the first one shown (mouse), kept by the renderer, and
    /// the entry a press armed (it runs on the release).
    pub list: ratatui::layout::Rect,
    pub offset: usize,
    pub press: overlay::Press<usize>,
    /// The completion of the SQL argument of `:where` or `:orderby` at the cursor, its offsets
    /// in the input ([`command::ArgCompletion::Sql`] indexes its items).
    pub sql: Option<datarig_core::sql::complete::Completion>,
}

/// The folder a path argument of `:e` or `:w` is completed in, read on a worker as `Tab` in
/// the export dialog's path field reads it.
#[derive(Clone, Debug, Default)]
pub struct PathList {
    /// The folder, and the text before the argument's last part.
    pub dir: PathBuf,
    pub dir_text: String,
    /// The read not answered yet.
    pub wait: Option<u64>,
    /// What the folder holds (empty while it is read, or when it cannot be).
    pub entries: Vec<(String, super::folder_read::Kind)>,
}
