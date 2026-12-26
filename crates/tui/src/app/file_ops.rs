//! `.sql` files from anywhere on disk, each in a tab of its own ([`TabKind::File`]).
//!
//! * **Open**: `:e <path>` (a path starts with `/`, `~`, `./` or `../`; anything else is a
//!   saved query's name) and the open browser (`Space f o`). A file inside the saved queries'
//!   folder opens as that saved query. One tab per file, told by the file itself (a link or
//!   another spelling goes to its tab). A new file tab takes the active tab's connection, as a
//!   new console does. A file that cannot be read exactly is refused in words, never read lossily.
//! * **Save** only when asked (`Ctrl+S`, `:w`), once the file is the version last read or
//!   written (else the question saved queries ask). `:w <path>` and the save browser
//!   (`Space f a`) save a tab as a file; another file there is replaced only when the user says
//!   so. A read-only file and a folder that cannot be written are refused in words.
//! * **Not saved yet**: `*` in the tab. The text is kept in the state folder on the autosave
//!   clock (`files/<id>.sql`, private), so quitting asks nothing and the next start brings it
//!   back. Closing asks (save, drop or keep). A second instance keeps no copies, so it asks.
//! * **Changed on disk** (no watching): looked at when the tab is entered and before each
//!   write. A tab without changes of its own is reloaded with a notice; one with changes keeps
//!   them and its next save asks.
//!
//! A file's text never reaches the error log or a notice: they name the file, never its text.

use super::key_picker::{FilePick, SqlPick, file_start_dirs};
use super::persist::Saved;
use super::script_tree::{ScriptTree, TreeFocus, TreeMode, TreeRow};
use super::tabs::FileDoc;
use super::*;
use datarig_core::fault::{ErrorLog, Fault};
use datarig_core::textfile::path::{self as fpath, FileId, Unexpanded};
use datarig_core::textfile::{self, Disk, Expect, FileError, Format, Problem, Rules, Seen};
use datarig_core::workspace::{self, TabState};
use datarig_i18n::io_reason;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The name of the file at `path`, as tabs and messages name it.
pub(crate) fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

impl App {
    /// The absolute path of `typed` (`:e`, `:w`): `~` from the home folder, a relative path
    /// from the folder datarig was started from.
    pub(super) fn typed_file(&self, typed: &str) -> Result<PathBuf, Notice> {
        let home = self.home();
        fpath::expand(typed, home.as_deref(), self.launch_dir()).map_err(|e| {
            let label = match e {
                Unexpanded::Empty | Unexpanded::NoLaunchFolder => Label::FilesNoLaunchFolder,
                Unexpanded::NoHome => Label::FilesNoHome,
                Unexpanded::OtherHome => Label::FilesOtherHome,
            };
            Notice::new(label, Level::Error)
        })
    }

    /// The saved query `path` names, when it is a `.sql` file inside the saved queries' folder.
    fn as_saved_query(&self, path: &Path) -> Option<String> {
        let store = self.scripts.as_ref()?;
        let rel = path.strip_prefix(store.root()).ok()?;
        let parts: Option<Vec<&str>> =
            rel.components().map(|c| if let Component::Normal(s) = c { s.to_str() } else { None }).collect();
        let rel = parts?.join("/");
        let sql = rel.to_ascii_lowercase().ends_with(".sql");
        (sql && store.stamp(&rel).is_some()).then_some(rel)
    }

    /// The file tab that shows the file `id`.
    fn file_tab(&self, id: &FileId) -> Option<TabId> {
        self.tabs.iter().find(|t| t.doc.file.as_ref().and_then(|f| f.id.as_ref()) == Some(id)).map(|t| t.id)
    }

    /// Open the file at `path` (absolute) in a tab of its own, or go to the tab that shows it.
    pub(super) fn open_file(&mut self, path: PathBuf) {
        if let Some(rel) = self.as_saved_query(&path) {
            return self.open_script(&rel);
        }
        // Its tab, told by the file; a file gone (its tab keeps its text) by the path.
        let open = match FileId::of(&path) {
            Ok(f) => self.file_tab(&f),
            Err(_) => self.tabs.iter().find(|t| t.doc.file.as_ref().is_some_and(|f| f.path == path)).map(|t| t.id),
        };
        if let Some(id) = open {
            self.switch_tab(|m| m.position(id).is_some_and(|i| m.activate(i)));
            self.focus = Focus::Editor;
            return;
        }
        let f = match textfile::read(&path, Rules::DISK) {
            Ok(f) => f,
            Err(e) => return self.flash(Notice::new(self.not_opened(&e), Level::Error)),
        };
        // The active tab's connection, as a new console takes it.
        let profile = self.tab().profile;
        self.leave_tab();
        let id = self.tabs.open(TabKind::File, profile, Editor::new(&f.text));
        self.sync_tab_language(id);
        if let Some(t) = self.tabs.get_mut(id) {
            t.doc.file = Some(FileDoc::new(path, &f.text));
            t.doc.saved = f.text;
            t.doc.written = true;
            t.doc.seen = Some(f.seen);
            t.doc.format = f.format;
        }
        self.entered_tab();
        self.focus = Focus::Editor;
    }

    /// Why the file at `path` is neither read nor replaced: a SQLite database that sessions have
    /// open ([`datarig_core::held`]), in the tab named if one is connected to it.
    pub(super) fn held_text(&self, path: &Path) -> String {
        use datarig_core::held;
        let database = held::check_replace(path).err().map_or_else(|| path.to_path_buf(), |h| h.database);
        let connected = |t: &Tab| {
            let file = t.profile.and_then(|p| self.profile(p)).and_then(|p| p.path.as_deref());
            t.exec.session.is_some() && file.is_some_and(|f| held::same_file(Path::new(f), &database))
        };
        match self.tabs.iter().position(connected) {
            Some(i) => self.i18n.msg(&Msg::DbHeldByTab { tab: (i + 1).to_string() }).to_string(),
            None => self.i18n.label(Label::DbHeld).to_string(),
        }
    }

    /// Why the file `e.path` was not opened, in words (it names the file, never its text).
    pub(super) fn not_opened(&self, e: &FileError) -> Msg {
        let name = file_name(&e.path);
        match e.problem {
            Problem::PathNotUtf8 => Msg::Label(Label::FilesNotOpenedPath),
            Problem::NotUtf8 | Problem::BadUtf16 | Problem::Utf32 => Msg::FilesNotOpenedEncoding { name },
            Problem::TooBig { len, limit } => Msg::FilesNotOpenedTooBig {
                name,
                size: crate::text::human_bytes(len),
                limit: crate::text::human_bytes(limit),
            },
            Problem::Io(std::io::ErrorKind::PermissionDenied) => Msg::FilesNotOpenedUnreadable { name },
            Problem::OpenDatabase => Msg::FilesNotOpened { name, error: self.held_text(&e.path) },
            Problem::NotAFile => Msg::FilesNotOpened { name, error: self.i18n.label(Label::FilesNotAFile).to_string() },
            p => Msg::FilesNotOpened { name, error: self.reason_text(&io_reason(p.io_kind())) },
        }
    }

    /// `Ctrl+S`, `:w` on file tab `id`: write its file, once the file is the version last read
    /// or written there (else the question). `true`: written.
    pub(super) fn save_file(&mut self, id: TabId) -> bool {
        let Some(t) = self.tabs.get(id) else { return false };
        let Some(f) = t.doc.file.as_ref() else { return false };
        if t.doc.conflict {
            let missing = f.disk.is_none();
            self.script_conflict(id, missing);
            return false;
        }
        let expect = match (&f.disk, t.doc.seen) {
            (Some(_), Some(seen)) => Expect::Seen(seen),
            // Gone: written again, never over a file made there meanwhile.
            _ => Expect::New { replace: false },
        };
        let (path, text, format) = (f.path.clone(), t.editor.text(), t.doc.format);
        self.write_file(id, path, text, format, expect)
    }

    /// Write tab `id`'s `text` to the file at `path` as `expect` says; `true`: written.
    pub(super) fn write_file(
        &mut self,
        id: TabId,
        path: PathBuf,
        text: String,
        format: Format,
        expect: Expect,
    ) -> bool {
        match textfile::write(&path, &text, format, expect) {
            Ok(seen) => {
                self.file_written(id, path, text, format, seen);
                true
            }
            Err(e) => {
                self.file_not_saved(id, &e);
                false
            }
        }
    }

    /// Tab `id`'s `text` is in the file at `path` now (version `seen`): the tab shows that
    /// file, and its copy of the text not saved goes.
    fn file_written(&mut self, id: TabId, path: PathBuf, text: String, format: Format, seen: Seen) {
        let state = self.state_dir();
        let Some(t) = self.tabs.get_mut(id) else { return };
        let version = t.editor.version();
        let name = file_name(&path);
        let doc = FileDoc::new(path, &text);
        doc.unsaved_at.set(Some((version, false)));
        t.kind = TabKind::File;
        t.doc.file = Some(doc);
        t.doc.script = None;
        t.doc.console_no = 0;
        t.doc.saved = text;
        t.doc.saved_version = Some(version);
        t.doc.written = true;
        t.doc.seen = Some(seen);
        t.doc.format = format;
        t.doc.conflict = false;
        t.doc.save_error = None;
        t.doc.save_due = None;
        t.doc.unsaved_since = None;
        let copy = t.doc.console_id.clone();
        if let Some(state) = state {
            let _ = workspace::remove_unsaved(&state, &copy);
        }
        self.save_workspace();
        self.flash(Notice::new(Msg::ScriptsSaved { name }, Level::Success));
    }

    /// A write of tab `id`'s file failed: said in words (a change on disk asks), and logged
    /// with the path when the file system failed (never the text).
    fn file_not_saved(&mut self, id: TabId, e: &FileError) {
        let name = file_name(&e.path);
        let msg = match e.problem {
            Problem::Conflict | Problem::Exists => return self.script_conflict(id, false),
            Problem::Missing => return self.script_conflict(id, true),
            Problem::ReadOnly => {
                if let Some(f) = self.tabs.get_mut(id).and_then(|t| t.doc.file.as_mut()) {
                    f.read_only = true;
                }
                Msg::FilesNotSavedReadOnly { name }
            }
            Problem::FolderReadOnly => Msg::Label(Label::FilesNotSavedFolder),
            Problem::OpenDatabase => Msg::ScriptsSaveFailed { error: self.held_text(&e.path) },
            p => {
                let io = std::io::Error::from(p.io_kind());
                ErrorLog::new(self.paths.errors_log()).record("files.save_failed", &Fault::io_at(&io, &e.path));
                Msg::ScriptsSaveFailed { error: self.reason_text(&io_reason(p.io_kind())) }
            }
        };
        self.flash(Notice::new(msg, Level::Error));
    }

    /// `:w <path>`, the save browser: save tab `tab` as the file at `path` (absolute). Another
    /// file there is replaced only once the user says so (`replace`); a file another tab shows
    /// is refused. The tab shows the new file from then on; a console's own file goes to the
    /// trash, as on close.
    pub(super) fn save_file_as(&mut self, tab: TabId, path: PathBuf, replace: bool) {
        let Some(t) = self.tabs.get(tab) else { return };
        if !t.is_query() {
            return self.flash(Notice::new(Label::TableTabNoSave, Level::Info));
        }
        let target = FileId::of(&path).ok();
        if target.is_some() && t.doc.file.as_ref().and_then(|f| f.id.as_ref()) == target.as_ref() {
            self.save_file(tab);
            return;
        }
        if target.as_ref().and_then(|f| self.file_tab(f)).is_some_and(|o| o != tab) {
            return self.flash(Notice::new(Msg::ScriptsOpenElsewhere { name: file_name(&path) }, Level::Error));
        }
        let (text, format) = (t.editor.text(), t.doc.format);
        let console = (t.kind == TabKind::Console).then(|| (t.doc.console_id.clone(), text.clone()));
        match textfile::write(&path, &text, format, Expect::New { replace }) {
            Ok(seen) => {
                // The console's text is in the file now: its own file goes to the trash, as on
                // close (`:recover` brings it back). Its id names the copy from now on.
                if let (Some((id, text)), Some(state)) = (console, self.state_dir())
                    && !self.tabs.iter().any(|o| o.id != tab && o.doc.console_id == id)
                {
                    self.trash_closed(&state, &id, &text);
                }
                self.file_written(tab, path, text, format, seen);
            }
            Err(e) if e.problem == Problem::Exists => self.ask_replace_file(tab, &path),
            Err(e) => self.file_not_saved(tab, &e),
        }
    }

    /// Ask before tab `tab` is saved over the file at `path` (Enter keeps it).
    fn ask_replace_file(&mut self, tab: TabId, path: &Path) {
        let shown = fpath::display(path, self.home().as_deref());
        self.make_way_for_question();
        self.overlays.push(Overlay::Confirm(Confirm {
            title: Label::FilesReplaceTitle,
            text: Msg::FilesReplaceText { path: shown },
            details: Vec::new(),
            keys: Label::FilesReplaceKeys,
            action: ConfirmAction::ReplaceFile(tab),
            folder: None,
            path: path.to_str().map(str::to_string),
            tx: None,
            statement: None,
            buttons: Default::default(),
        }));
    }

    /// Autosave of file tab `id`: the text that is not in its file goes to its copy in the
    /// state folder (private), and a text that is goes there no more. A second instance keeps
    /// no copies.
    pub(super) fn save_file_copy(&mut self, id: TabId) -> Saved {
        let Some(state) = self.state_dir() else { return Saved::Ok };
        let retry = self.now() + AUTOSAVE;
        let Some(t) = self.tabs.get_mut(id) else { return Saved::Ok };
        let (version, text, unsaved) = (t.editor.version(), t.editor.text(), t.file_unsaved());
        let copy = t.doc.console_id.clone();
        let r = match unsaved {
            true => workspace::write_unsaved(&state, &copy, &text),
            false => workspace::remove_unsaved(&state, &copy),
        };
        let e = match r {
            Ok(()) => {
                t.doc.saved = text;
                t.doc.saved_version = Some(version);
                t.doc.written = true;
                t.doc.save_error = None;
                if let Some(f) = t.doc.file.as_mut() {
                    f.copy = unsaved;
                }
                return Saved::Ok;
            }
            Err(e) => e,
        };
        let first = t.doc.save_error.is_none();
        let reason = io_reason(e.kind());
        t.doc.save_error = Some(reason.clone());
        t.doc.save_due = Some(retry);
        ErrorLog::new(self.paths.errors_log())
            .record("files.copy_failed", &Fault::io_at(&e, &workspace::unsaved_path(&state, &copy)));
        let error = self.reason_text(&reason);
        if first {
            self.flash(Notice::new(Msg::ScriptsSaveFailed { error: error.clone() }, Level::Error));
        }
        Saved::Failed(error)
    }

    /// File tab `id` was entered: its file is looked at. Changed on disk, a tab without changes
    /// of its own is reloaded (with a notice); one with changes keeps them, and its next save
    /// asks. Gone: said, and its text is kept.
    pub(super) fn check_file(&mut self, id: TabId) {
        let Some(t) = self.tabs.get(id) else { return };
        let (Some(f), Some(seen)) = (t.doc.file.as_ref(), t.doc.seen) else { return };
        if t.doc.conflict || f.disk.is_none() {
            return;
        }
        let (path, name, unsaved) = (f.path.clone(), f.name(), t.file_unsaved());
        match textfile::check(&path, &seen) {
            Ok(Disk::Changed) if !unsaved => self.reload_file(id, true),
            Ok(Disk::Gone) => {
                if let Some(f) = self.tabs.get_mut(id).and_then(|t| t.doc.file.as_mut()) {
                    f.disk = None;
                    f.id = None;
                    // Compared again: the text is in no file now.
                    f.unsaved_at.set(None);
                }
                // The text is in no file now: kept as text not saved.
                self.save_file_copy(id);
                self.flash(Notice::new(Msg::FilesGone { name }, Level::Warning));
            }
            _ => {}
        }
    }

    /// Replace file tab `id`'s text with its file's (`changed`: because it changed on disk).
    pub(super) fn reload_file(&mut self, id: TabId, changed: bool) {
        let Some(path) = self.tabs.get(id).and_then(|t| t.doc.file.as_ref()).map(|f| f.path.clone()) else { return };
        let f = match textfile::read(&path, Rules::DISK) {
            Ok(f) => f,
            Err(e) => return self.flash(Notice::new(self.not_opened(&e), Level::Error)),
        };
        let state = self.state_dir();
        let Some(t) = self.tabs.get_mut(id) else { return };
        let (row, col) = (t.editor.row, t.editor.col);
        t.replace_editor(Editor::new(&f.text));
        t.editor.row = row.min(t.editor.lines.len() - 1);
        t.editor.col = col;
        let name = file_name(&path);
        t.doc.file = Some(FileDoc::new(path, &f.text));
        t.doc.saved = f.text;
        t.doc.saved_version = Some(t.editor.version());
        t.doc.written = true;
        t.doc.seen = Some(f.seen);
        t.doc.format = f.format;
        t.doc.conflict = false;
        t.doc.save_error = None;
        t.doc.save_due = None;
        t.popup = None;
        let copy = t.doc.console_id.clone();
        if let Some(state) = state {
            let _ = workspace::remove_unsaved(&state, &copy);
        }
        let msg = if changed { Msg::FilesReloadedChanged { name } } else { Msg::ScriptsReloaded { name } };
        self.flash(Notice::new(msg, Level::Info));
    }

    /// The name of what `:e!` reads again: the active tab's file, or its saved query; an error
    /// when it has neither (said on the command line, which stays open).
    pub(super) fn reload_name(&self) -> Result<String, Notice> {
        let t = self.tab();
        match (&t.doc.file, t.script()) {
            (Some(f), _) => Ok(f.name()),
            (None, Some(p)) => Ok(datarig_core::scripts::display_name(p, false).to_string()),
            (None, None) => Err(Notice::new(Label::FilesNoFile, Level::Warning)),
        }
    }

    /// `:e!`: the active tab's file (or saved query) `name` ([`App::reload_name`]) read again
    /// from disk; asked first when that drops changes.
    pub(super) fn request_reload(&mut self, name: String) {
        let t = self.tab();
        let id = t.id;
        let changes = if t.is_file() { t.file_unsaved() } else { t.dirty() || t.doc.conflict };
        if !changes {
            self.reload_doc(id);
            return;
        }
        self.make_way_for_question();
        self.overlays.push(Overlay::Confirm(Confirm {
            title: Label::FilesReloadTitle,
            text: Msg::FilesReloadText { name },
            details: Vec::new(),
            keys: Label::FilesReloadKeys,
            action: ConfirmAction::ReloadFile(id),
            folder: None,
            path: None,
            tx: None,
            statement: None,
            buttons: Default::default(),
        }));
    }

    /// Tab `id`'s file or saved query read again from disk.
    pub(super) fn reload_doc(&mut self, id: TabId) {
        match self.tabs.get(id).is_some_and(Tab::is_file) {
            true => self.reload_file(id, false),
            false => self.reload_script(id),
        }
    }

    /// Closing file tab `id`, whose text is not in its file, asks: `s` saves, then closes; `d`
    /// closes and drops the changes; `Enter` and `Esc` keep it. It opens on the user's own key,
    /// so it takes keys at once.
    pub(super) fn ask_close_file(&mut self, id: TabId) {
        let Some(f) = self.tabs.get(id).and_then(|t| t.doc.file.as_ref()) else { return };
        let (name, shown) = (f.name(), fpath::display(&f.path, self.home().as_deref()));
        let mut details = vec![
            Msg::Label(Label::FilesCloseSave),
            Msg::Label(Label::FilesCloseDrop),
            Msg::Label(Label::FilesCloseKeep),
        ];
        if self.state_dir().is_none() {
            details.push(Msg::Label(Label::FilesSecondInstance));
        }
        self.make_way_for_question();
        self.overlays.push(Overlay::Confirm(Confirm {
            // Drawn as "Close <name>?" (the name is `path`).
            title: Label::TabCloseTitle,
            text: Msg::FilesCloseText { path: shown },
            details,
            keys: Label::FilesCloseKeys,
            action: ConfirmAction::CloseFile(id),
            folder: None,
            path: Some(name),
            tx: None,
            statement: None,
            buttons: Default::default(),
        }));
    }

    /// Keys of the close question of a file tab.
    pub(super) fn close_file_key(&mut self, id: TabId, key: KeyEvent) {
        match key.code {
            KeyCode::Char('s') => {
                self.overlays.close(OverlayKind::Confirm);
                // Saved, the tab closes as any other (a running statement still asks).
                if self.save_file(id) {
                    self.request_close(id);
                }
            }
            KeyCode::Char('d') => {
                self.overlays.close(OverlayKind::Confirm);
                self.close_tab(id);
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('n') => self.overlays.close(OverlayKind::Confirm),
            _ => {}
        }
    }

    /// File tabs whose text is not in their file and is kept nowhere else: a second instance
    /// keeps no copies (asked before quitting).
    pub(super) fn files_unkept(&self) -> usize {
        if self.state_dir().is_some() {
            return 0;
        }
        self.tabs.iter().filter(|t| t.file_unsaved()).count()
    }

    /// A file tab of `workspace.toml` (`t`), with the copy of its text not saved, if any. The
    /// text not saved wins over the file. A file changed since the version last seen comes back
    /// with the question pending; a file gone comes back only with text not saved. `None`:
    /// left out (said why).
    pub(super) fn restored_file_tab(&mut self, state: &Path, t: &TabState, profile: Option<ProfileId>) -> Option<Tab> {
        let ft = t.file.as_ref()?;
        let path = PathBuf::from(&ft.path);
        let name = file_name(&path);
        let copy = match workspace::read_unsaved(state, &t.id) {
            Ok(c) => c,
            Err(e) => {
                // Never lost: the tab stays in the workspace as it was, its copy where it is.
                let error = self.reason_text(&io_reason(e.kind()));
                self.notices.push(Notice::new(Msg::FilesRestoreUnreadable { name, error }, Level::Warning));
                self.unknown_tabs.push(workspace::tab_text(t));
                return None;
            }
        };
        let read = textfile::read(&path, Rules::DISK);
        let gone = |e: &FileError| {
            matches!(e.problem, Problem::Missing | Problem::NotAFile | Problem::NoFolder)
                || e.problem.io_kind() == std::io::ErrorKind::NotFound
        };
        let (text, disk, seen, format, conflict) = match (read, copy) {
            (Ok(f), Some(text)) => {
                // Changed since the version last seen: the question comes back with the tab.
                let changed = ft.seen.is_some_and(|s| s != f.seen);
                let seen = if changed { ft.seen } else { Some(f.seen) };
                (text, Some(f.text), seen, f.format, changed)
            }
            (Ok(f), None) => (f.text.clone(), Some(f.text), Some(f.seen), f.format, false),
            (Err(e), Some(text)) => {
                let msg = if gone(&e) { Msg::FilesRestoreGoneKept { name } } else { self.not_opened(&e) };
                self.notices.push(Notice::new(msg, Level::Warning));
                (text, None, ft.seen, Format::default(), false)
            }
            (Err(e), None) => {
                let msg = if gone(&e) { Msg::FilesRestoreGone { name } } else { self.not_opened(&e) };
                self.notices.push(Notice::new(msg, Level::Warning));
                return None;
            }
        };
        let mut editor = Editor::new(&text);
        editor.row = t.cursor.0.min(editor.lines.len() - 1);
        editor.col = t.cursor.1;
        editor.top = t.top.min(editor.row);
        let mut tab = Tab::new(TabId(0), TabKind::File, profile, editor);
        let mut doc = FileDoc::new(path, disk.as_deref().unwrap_or_default());
        if disk.is_none() {
            doc.disk = None;
            doc.id = None;
        }
        doc.copy = text != disk.clone().unwrap_or_default() || disk.is_none();
        tab.doc.console_id = t.id.clone();
        tab.doc.file = Some(doc);
        tab.doc.saved = text;
        tab.doc.written = true;
        tab.doc.seen = seen;
        tab.doc.format = format;
        tab.doc.conflict = conflict;
        tab.doc.lazy_connect = profile.is_some();
        Some(tab)
    }

    /// `Space f o` (`sql`: open) and `Space f a` (save the active tab as a file): the file
    /// browser, from the folder of the tab's file, else the folder datarig was started from,
    /// else home, else the root.
    pub(super) fn open_file_pick(&mut self, sql: SqlPick) {
        let home = self.home();
        let launch = self.launch_dir().map(Path::to_path_buf);
        let current = match sql {
            SqlPick::SaveAs(tab) => self.tabs.get(tab).and_then(|t| t.doc.file.as_ref()).and_then(|f| f.path.to_str()),
            SqlPick::Import => self.import().map(|i| i.form.path.text()).filter(|p| !p.trim().is_empty()),
            SqlPick::Open => self.tab().doc.file.as_ref().and_then(|f| f.path.to_str()),
        }
        .unwrap_or_default()
        .to_string();
        let mut t = ScriptTree {
            mode: TreeMode::KeyFile,
            entries: Vec::new(),
            open: BTreeSet::new(),
            row: TreeRow::Top,
            focus: TreeFocus::Name,
            input: TextInput::default(),
            error: None,
            scroll: 0,
            detached: false,
            list: Rect::default(),
            overwrite: None,
            root: PathBuf::new(),
            loaded: BTreeSet::new(),
            moving: None,
            disk: super::key_picker::Disk::new(self.folder_reader()),
            file: FilePick { field: super::profiles::Field::Path, hidden: false, sql: Some(sql) },
        };
        t.show_first(file_start_dirs(&current, home.as_deref(), launch.as_deref()));
        self.overlays.push(Overlay::ScriptTree(t));
    }

    /// The browser picked `path` for `sql`: opened, or the tab saved there.
    pub(super) fn sql_file_picked(&mut self, sql: SqlPick, path: PathBuf) {
        match sql {
            SqlPick::Import => self.import_file_picked(&path),
            SqlPick::Open => self.open_file(path),
            SqlPick::SaveAs(tab) => self.save_file_as(tab, path, false),
        }
    }

    /// File tab `t` as `workspace.toml` keeps it.
    pub(super) fn file_state(t: &Tab) -> Option<workspace::FileTab> {
        let f = t.doc.file.as_ref()?;
        Some(workspace::FileTab { path: f.path.to_str()?.to_string(), seen: t.doc.seen, unsaved: f.copy })
    }
}
