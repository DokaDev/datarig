//! The file picker of the profile form's file fields: the tree dialog of the saved queries
//! ([`ScriptTree`] in [`TreeMode::KeyFile`]) over a folder of the file system, for the SSH key
//! file, the database file of a file engine (SQLite) and the TLS files ([`FilePick`] says which).
//! `../` (or `←` on the top row) goes up. Typing filters the listed names; a text with `/` or a
//! leading `~` is a path (`~` is the home folder).
//!
//! The SSH key file's opens at the folder of the field's file, else `~/.ssh` when it exists,
//! else the home folder. Hidden files are listed (keys live in `~/.ssh`); likely private keys
//! stand out and public keys, `known_hosts`, `config` and `authorized_keys` are dimmed. `Enter`
//! takes a typed path as it is; a file picked is written `~/…` under the home folder.
//!
//! The other fields' open at the field's folder, else the folder datarig was started from, else
//! the home folder, else the root (on Windows the drive's, the top of the tree there; a typed
//! `D:\` goes to another drive). Hidden names wait for `.` in the tree, as in the export tree.
//! A typed path is read as `cd` reads it: a folder is shown, anything else is picked. The
//! database file's names that look like SQLite databases stand out and the rest are dimmed, but
//! any file can be picked (the driver proves it at Test and connect); its absolute path goes in
//! the field, never `~/…`, as a SQLite path must be absolute. A TLS file is written `~/…` under
//! the home folder, as the key file's: those fields read `~/` as the home folder.
//!
//! A path that is not UTF-8 text cannot go in a field: a name the listing could not read as text
//! is marked, and picking it (or anything in a folder whose path is not text) is refused with
//! words in the dialog.
//!
//! Browsing only lists folders and asks for a file's kind (`stat`), on a worker (see
//! `folder_read`); no file is opened, so no key is read. Picking a key file looks at its mode
//! and name only: a key that others may read (the tunnel refuses it) and a PuTTY key (`.ppk`)
//! are said so below the field, and the text is kept either way.

use super::folder_read::{self, FileMeta, FileSystem, FolderReader, Got, Kind, NoAnswer};
use super::profiles::Field;
use super::script_tree::{ScriptTree, TreeFocus, TreeMode, TreeRow};
use super::*;
use datarig_core::scripts::Entry;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The file field of the profile form the picker fills, and what it lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilePick {
    /// The SSH key file, the database file of a file engine or a TLS file.
    pub field: Field,
    /// Names that start with `.` are listed: always for the SSH key file, after `.` for the
    /// others.
    pub hidden: bool,
    /// A `.sql` file to open or a path to save a tab as, instead of a field's file.
    pub sql: Option<SqlPick>,
}

/// What the file browser picks a `.sql` file for (`Space f o`, `Space f a`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlPick {
    /// A file to open in a tab of its own.
    Open,
    /// Where to save tab `.0` as a file.
    SaveAs(TabId),
    /// The file to import: CSV, TSV or JSON.
    Import,
}

impl Default for FilePick {
    /// The SSH key file's (the other modes of the dialog have none).
    fn default() -> Self {
        Self { field: Field::SshKeyFile, hidden: true, sql: None }
    }
}

impl FilePick {
    /// The SSH key file's picker, as it always was. The others: `.` shows and hides hidden
    /// names, a typed path is looked at, a pick is written as the field takes it.
    pub fn is_key_file(self) -> bool {
        self.field == Field::SshKeyFile && self.sql.is_none()
    }

    /// The database file's picker: `n` in its tree makes a new, empty file.
    pub fn makes_database(self) -> bool {
        self.field == Field::Path && self.sql.is_none()
    }

    /// The picker's title.
    pub fn title(self) -> Label {
        match self.sql {
            Some(SqlPick::Import) => Label::ImportPickTitle,
            Some(SqlPick::Open) => Label::FilePickOpenTitle,
            Some(SqlPick::SaveAs(_)) => Label::FilePickSaveTitle,
            None => file_title(self.field),
        }
    }

    /// How the picker shows file `name`: `.sql` files as they are and the rest dimmed when it
    /// picks a `.sql` file (any file may be picked), else as [`file_look`].
    pub fn look(self, name: &str) -> KeyLook {
        let ends = |all: &[&str]| all.iter().any(|end| name.to_ascii_lowercase().ends_with(end));
        match self.sql {
            Some(SqlPick::Import) if ends(&[".csv", ".tsv", ".txt", ".tab", ".json", ".jsonl", ".ndjson"]) => {
                KeyLook::Other
            }
            Some(SqlPick::Open | SqlPick::SaveAs(_)) if ends(&[".sql"]) => KeyLook::Other,
            Some(_) => KeyLook::Dim,
            None => file_look(self.field, name),
        }
    }
}

/// The ends of the names that look like SQLite databases (any case).
const DATABASE_ENDS: [&str; 6] = [".db", ".sqlite", ".sqlite3", ".db3", ".s3db", ".sl3"];

/// `name` looks like a SQLite database file (by its name only; nothing is opened).
pub fn looks_like_database(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    DATABASE_ENDS.iter().any(|end| lower.ends_with(end))
}

/// How the picker of file field `field` shows file `name`: the key file's as [`key_look`]; the
/// database file's dims what does not look like a database; a TLS file's are all alike.
pub fn file_look(field: Field, name: &str) -> KeyLook {
    match field {
        Field::SshKeyFile => key_look(name),
        Field::Path if !looks_like_database(name) => KeyLook::Dim,
        _ => KeyLook::Other,
    }
}

/// The title of the picker of file field `field`.
pub fn file_title(field: Field) -> Label {
    match field {
        Field::SshKeyFile => Label::KeyPickerTitle,
        Field::Path => Label::FilePickDatabaseTitle,
        f => f.label(),
    }
}

/// How the picker shows a file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyLook {
    /// Likely a private key: `*.pem`, `*.key`, `id_*` that is no `.pub`.
    Likely,
    /// Not a private key: `*.pub`, `known_hosts*`, `config`, `authorized_keys*`.
    Dim,
    Other,
}

/// How `name` is shown in the picker.
pub fn key_look(name: &str) -> KeyLook {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".pub")
        || lower.starts_with("known_hosts")
        || lower.starts_with("authorized_keys")
        || lower == "config"
    {
        KeyLook::Dim
    } else if lower.ends_with(".pem") || lower.ends_with(".key") || lower.starts_with("id_") {
        KeyLook::Likely
    } else {
        KeyLook::Other
    }
}

/// The picker's text is a path rather than a filter.
pub fn is_path(text: &str) -> bool {
    text.starts_with('~') || text.contains('/') || text.contains('\\')
}

/// `text` with a leading `~` as `home` (as the tunnel reads the field).
fn expand(text: &str, home: Option<&Path>) -> PathBuf {
    match (text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")), home) {
        (Some(rest), Some(h)) => h.join(rest),
        _ if text == "~" => home.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(text)),
        _ => PathBuf::from(text),
    }
}

/// `path` as the field shows it: under `home` as `~/…`.
pub(super) fn shown(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        _ => path.to_string_lossy().to_string(),
    }
}

/// Folder `dir` as the picker's top row shows it: `~` for the home folder, `~/…` below it.
pub fn shown_dir(dir: &Path, home: Option<&Path>) -> String {
    if home.is_some_and(|h| h == dir) {
        return "~".to_string();
    }
    shown(dir, home)
}

/// Folder `dir` as [`shown_dir`], a separator at its end: `~/data/`.
pub fn shown_folder(dir: &Path, home: Option<&Path>) -> String {
    let top = shown_dir(dir, home);
    if top.ends_with(['/', '\\']) { top } else { format!("{top}/") }
}

/// What the picker waits for from a folder read.
#[derive(Clone, Debug)]
pub enum What {
    /// The folder shown: the first of `dirs` that is a folder; `tried` is the one being looked
    /// at (the one that did not answer, if none does in time).
    Show { dirs: Vec<PathBuf>, tried: Arc<AtomicUsize> },
    /// Folder `rel` inside, opened once listed (`select`: then selected).
    Open { rel: String, select: Option<String> },
    /// "Save here" into `dir` (the folder of `rel`).
    SaveHere { rel: String, dir: PathBuf },
    /// A new folder inside `parent` (`dir` on disk).
    NewFolder { parent: Option<String>, dir: PathBuf },
    /// Folder `name` made inside `parent` (`dir`: the new folder on disk).
    Create { parent: Option<String>, name: String, dir: PathBuf },
    /// Whether path `text` typed in the filter (`path` on disk) is a folder.
    Typed { path: PathBuf, text: String },
    /// A new, empty database file made at `path`.
    NewFile { path: PathBuf },
}

impl What {
    /// The folder whose row says it is being read (`""`: the folder shown; `None`: no row).
    pub(super) fn rel(&self) -> Option<&str> {
        match self {
            What::Show { .. } => Some(""),
            What::Open { rel, .. } | What::SaveHere { rel, .. } => Some(rel),
            What::NewFolder { parent, .. } | What::Create { parent, .. } => Some(parent.as_deref().unwrap_or("")),
            What::Typed { .. } | What::NewFile { .. } => None,
        }
    }
}

/// The file-system modes' reads: the reader, what is waited for, and what was learned.
#[derive(Clone, Default)]
pub struct Disk {
    reader: Option<FolderReader>,
    /// Reads asked for and not answered yet, by number.
    pub waiting: Vec<(u64, What)>,
    /// Folders whose read took too long (also unreadable until asked again).
    pub slow: BTreeSet<String>,
    /// Entries whose kind could not be told.
    pub unknown: BTreeSet<String>,
    /// Entries whose name is not UTF-8 text (listed with `U+FFFD` for the bytes that are not).
    pub not_utf8: BTreeSet<String>,
}

impl Disk {
    pub fn new(reader: FolderReader) -> Self {
        Self { reader: Some(reader), ..Self::default() }
    }

    /// Read `id` answered: what it was for, unless nobody waits for it any more.
    pub(super) fn answered(&mut self, id: u64) -> Option<What> {
        let i = self.waiting.iter().position(|(n, _)| *n == id)?;
        Some(self.waiting.remove(i).1)
    }

    /// Folder `rel` is being read.
    pub fn reading(&self, rel: &str) -> bool {
        self.waiting.iter().any(|(_, w)| w.rel() == Some(rel))
    }

    /// The folder shown is being read (which one it is, is not known yet).
    pub fn reading_shown(&self) -> bool {
        self.waiting.iter().any(|(_, w)| matches!(w, What::Show { .. }))
    }

    /// A read with no row of its own (a typed path) is out.
    pub fn busy(&self) -> bool {
        self.waiting.iter().any(|(_, w)| w.rel().is_none())
    }
}

impl ScriptTree {
    /// Run `work` (a read of `path`) on a worker for `what`.
    pub(super) fn ask(
        &mut self,
        what: What,
        path: PathBuf,
        work: impl FnOnce(&dyn FileSystem) -> Got + Send + 'static,
    ) {
        let Some(reader) = &self.disk.reader else { return };
        let id = reader.ask(path, work);
        self.disk.waiting.push((id, what));
    }

    /// List folder `rel` (relative to the root) on a worker; it opens (and `select` is
    /// selected) once listed. Export path mode: a link back to a folder on the way is not
    /// listed.
    pub(super) fn load(&mut self, rel: &str, select: Option<String>) {
        if self.disk.waiting.iter().any(|(_, w)| matches!(w, What::Open { rel: r, .. } if r == rel)) {
            return;
        }
        let (root, r) = (self.root.clone(), rel.to_string());
        let guard = matches!(self.mode, TreeMode::ExportPath(_));
        self.ask(What::Open { rel: rel.to_string(), select }, root.join(rel), move |fs| {
            if guard && folder_read::loops(fs, &root, &r) {
                return Got::Loops;
            }
            Got::Listed(folder_read::sorted(fs, &root.join(&r)))
        });
    }

    /// Stop waiting for folder `rel` to open.
    pub(super) fn stop_loading(&mut self, rel: &str) {
        self.disk.waiting.retain(|(_, w)| !matches!(w, What::Open { rel: r, .. } if r == rel));
    }

    /// Put the entries of folder `rel` below it (not when its row is gone).
    pub(super) fn fill(&mut self, rel: &str, children: Vec<(String, Kind)>) {
        let at = match self.entries.iter().position(|x| x.path == rel) {
            Some(i) => i + 1,
            None if rel.is_empty() => 0,
            None => return,
        };
        self.loaded.insert(rel.to_string());
        let mut items = Vec::new();
        for (name, kind) in children {
            let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            if kind == Kind::Unknown {
                self.disk.unknown.insert(path.clone());
            }
            if kind == Kind::NotUtf8 {
                self.disk.not_utf8.insert(path.clone());
            }
            items.push(Entry { path, folder: kind == Kind::Folder, unreadable: false });
        }
        self.entries.splice(at..at, items);
    }

    /// Folder `rel` could not be listed (`slow`: it did not answer in time): marked so, never
    /// shown as empty.
    pub(super) fn mark_unreadable(&mut self, rel: &str, slow: bool) {
        if slow {
            self.disk.slow.insert(rel.to_string());
        } else {
            self.loaded.insert(rel.to_string());
        }
        if let Some(entry) = self.entries.iter_mut().find(|x| x.path == rel) {
            entry.unreadable = true;
        } else {
            // The folder shown: an entry of its own (no row) keeps it marked whatever is
            // pressed, so it never reads as empty.
            self.entries.push(Entry { path: String::new(), folder: true, unreadable: true });
        }
    }

    /// Show the first of `dirs` that is a folder (the last one whatever it is), its entry
    /// selected, nothing open. It is read on a worker; until it answers, the first is shown,
    /// being read.
    pub(super) fn show_first(&mut self, dirs: Vec<(PathBuf, Option<String>)>) {
        let Some((first, _)) = dirs.first() else { return };
        self.root = first.clone();
        self.entries.clear();
        self.loaded = BTreeSet::new();
        self.open.clear();
        self.error = None;
        self.scroll = 0;
        self.detached = false;
        self.row = TreeRow::Top;
        self.disk.waiting.clear();
        self.disk.slow.clear();
        self.disk.unknown.clear();
        self.disk.not_utf8.clear();
        let tried = Arc::new(AtomicUsize::new(0));
        let what = What::Show { dirs: dirs.iter().map(|(d, _)| d.clone()).collect(), tried: tried.clone() };
        self.ask(what, first.clone(), move |fs| {
            let last = dirs.len() - 1;
            let i = dirs
                .iter()
                .enumerate()
                .position(|(i, (d, _))| {
                    tried.store(i, Ordering::SeqCst);
                    i == last || fs.is_dir(d)
                })
                .unwrap_or(last);
            let (root, select) = dirs.into_iter().nth(i).unwrap_or_default();
            let items = folder_read::sorted(fs, &root);
            Got::Shown { root, select, items }
        });
    }

    /// Show folder `dir` (its entries listed, nothing open), with `select` selected when it is
    /// there.
    pub(super) fn show_dir(&mut self, dir: PathBuf, select: Option<&str>) {
        self.show_first(vec![(dir, select.map(str::to_string))]);
    }

    /// The folder shown was read.
    fn shown(&mut self, root: PathBuf, select: Option<String>, items: Vec<(String, Kind)>) {
        self.root = root;
        self.fill("", items);
        self.export_reveal(select.as_deref());
        self.file_reveal(select.as_deref());
        self.row = select
            .as_deref()
            .and_then(|n| self.entries.iter().find(|e| e.path == n))
            .map(|e| if e.folder { TreeRow::Folder(e.path.clone()) } else { TreeRow::File(e.path.clone()) })
            .unwrap_or(TreeRow::Top);
    }

    /// Go up to the parent of the folder shown, the folder left selected.
    pub(super) fn up(&mut self) {
        let Some(parent) = self.root.parent().map(Path::to_path_buf) else { return };
        let name = self.root.file_name().map(|n| n.to_string_lossy().to_string());
        self.show_dir(parent, name.as_deref());
    }

    /// Key file mode: `path` is listed (a hidden name, or one inside a hidden folder, only while
    /// hidden names are shown).
    pub(super) fn file_listed(&self, path: &str) -> bool {
        self.file.hidden || !path.split('/').any(|s| s.starts_with('.'))
    }

    /// `.` in the picker of a file field other than the key file: hidden names are shown, or
    /// left out again (a hidden row that was selected goes with them).
    pub(super) fn toggle_hidden(&mut self) {
        self.file.hidden = !self.file.hidden;
        if !self.rows().iter().any(|(r, _)| *r == self.row) {
            self.row = TreeRow::Top;
        }
    }

    /// Key file mode, shown at a hidden name (the field's hidden file, the hidden folder gone up
    /// from): hidden names are listed, so the selection is a row on screen.
    fn file_reveal(&mut self, select: Option<&str>) {
        if self.mode == TreeMode::KeyFile
            && select.is_some_and(|n| n.starts_with('.') && self.entries.iter().any(|e| e.path == n))
        {
            self.file.hidden = true;
        }
    }
}

impl App {
    /// `Ctrl+O` or the `[…]` button on the SSH key file field: open the picker.
    pub(super) fn open_key_picker(&mut self) {
        let home = self.home();
        let Some(f) = self.overlays.form() else { return };
        let current = f.ssh_key.text().trim().to_string();
        let current = (!current.is_empty()).then(|| expand(&current, home.as_deref()));
        // The field's folder, else the folder of its file, else ~/.ssh, else home (asked on
        // the worker, in this order).
        let (mut dirs, select) = start_dirs(current.as_deref());
        for d in [home.as_ref().map(|h| h.join(".ssh")), home.clone()].into_iter().flatten() {
            dirs.push((d, select.clone()));
        }
        dirs.push((PathBuf::from(std::path::MAIN_SEPARATOR_STR), select));
        let disk = Disk::new(self.folder_reader());
        let Some(f) = self.overlays.form_mut() else { return };
        f.focus_field(profiles::Field::SshKeyFile);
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
            disk,
            file: FilePick::default(),
        };
        t.show_first(dirs);
        self.overlays.push(Overlay::ScriptTree(t));
    }

    /// `form.pick_key_file` (`Ctrl+O` in the profile form): the picker of the file field it is
    /// for ([`profiles::ProfileForm::browse_field`]).
    pub(super) fn pick_form_file(&mut self) {
        if let Some(field) = self.overlays.form().and_then(|f| f.browse_field()) {
            self.open_form_file_pick(field);
        }
    }

    /// The picker of file field `field` of the profile form (`Ctrl+O`, the field's `[…]`): the key
    /// file's as it always was; another starts at the field's folder, else the folder datarig was
    /// started from, else home, else the root ([`file_start_dirs`]).
    pub(super) fn open_form_file_pick(&mut self, field: Field) {
        if field == Field::SshKeyFile {
            return self.open_key_picker();
        }
        let home = self.home();
        let launch = self.launch_dir().map(Path::to_path_buf);
        let Some(text) = self.overlays.form_mut().and_then(|f| f.input_mut(field)).map(|i| i.text().trim().to_string())
        else {
            return;
        };
        let disk = Disk::new(self.folder_reader());
        let Some(f) = self.overlays.form_mut() else { return };
        f.focus_field(field);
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
            disk,
            file: FilePick { field, hidden: false, sql: None },
        };
        t.show_first(file_start_dirs(&text, home.as_deref(), launch.as_deref()));
        self.overlays.push(Overlay::ScriptTree(t));
    }

    /// `Enter` in the picker: a typed path is taken as it is; a file is picked; a folder opens
    /// or closes, `../` goes up. (Another field than the key file: [`App::form_file_enter`].)
    pub(super) fn key_picker_enter(&mut self) {
        let home = self.home();
        let Some(t) = self.overlays.script_tree_mut() else { return };
        if !t.file.is_key_file() {
            return self.form_file_enter();
        }
        let typed = t.input.text().trim().to_string();
        if !is_path(&typed) {
            return self.key_picker_row();
        }
        self.ssh_key_picked(&expand(&typed, home.as_deref()), &typed);
    }

    /// A key file picked: in the field at once; what to say about it (its kind and mode) is
    /// asked of the disk on the worker, never here, so a path on a mount that does not answer
    /// cannot freeze the app ([`App::key_noted`]).
    fn ssh_key_picked(&mut self, path: &Path, text: &str) {
        self.overlays.close(OverlayKind::ScriptTree);
        if self.overlays.form().is_none() {
            return;
        }
        let (p, t) = (path.to_path_buf(), text.to_string());
        let id =
            self.folder_reader().ask(path.to_path_buf(), move |fs| Got::KeyNote(key_note(fs.file_meta(&p), &p, &t)));
        if let Some(f) = self.overlays.form_mut() {
            f.ssh_key.set(text);
            f.focus_field(profiles::Field::SshKeyFile);
            f.ssh_key_note = None;
            f.ssh_key_wait = Some((id, text.to_string()));
        }
    }

    /// The disk answered (read `id`) about the key file picked: said below the field of the
    /// form that waits for it (open, or under another form it opened) while the field still
    /// names that file. One the disk did not answer about is said not checked (unknown is not
    /// fine).
    pub(super) fn key_noted(&mut self, id: u64, got: Result<Got, NoAnswer>) {
        let Some(f) = self.overlays.form_mut().and_then(|f| f.waiting_key(id)) else { return };
        let Some((_, text)) = f.ssh_key_wait.take() else { return };
        if f.ssh_key.text() != text {
            return;
        }
        f.ssh_key_note = match got {
            Ok(Got::KeyNote(note)) => note,
            Ok(_) | Err(_) => Some(Msg::FormSshKeyUnchecked { path: text }),
        };
    }

    /// `Enter` in the picker of a file field other than the key file: a typed path is looked at
    /// (a folder is shown, anything else is picked); a file is picked; a folder opens or closes,
    /// `../` goes up.
    fn form_file_enter(&mut self) {
        let home = self.home();
        let Some(t) = self.overlays.script_tree_mut() else { return };
        let typed = t.input.text().trim().to_string();
        // Saving: a name typed is a file in the folder shown (one listed there is replaced
        // only once the user says so).
        let save_name = matches!(t.file.sql, Some(SqlPick::SaveAs(_))) && !typed.is_empty();
        if is_path(&typed) || save_name {
            let path = typed_path(&typed, home.as_deref(), &t.root);
            // `~` without a home folder: not a place to look at.
            if !path.is_absolute() {
                return self.form_file_picked(path);
            }
            // The latest `Enter` is the one answered.
            t.disk.waiting.retain(|(_, w)| !matches!(w, What::Typed { .. }));
            t.error = None;
            let p = path.clone();
            return t.ask(What::Typed { path: path.clone(), text: typed }, path, move |fs| Got::IsDir(fs.is_dir(&p)));
        }
        self.key_picker_row();
    }

    /// Activate the selected row without interpreting the filter as a path.
    pub(super) fn key_picker_row(&mut self) {
        let home = self.home();
        let Some(t) = self.overlays.script_tree_mut() else { return };
        match t.row.clone() {
            TreeRow::File(p) if t.disk.not_utf8.contains(&p) => {
                t.error = Some(not_utf8(&t.root.join(p), home.as_deref()));
            }
            TreeRow::File(p) => {
                let path = t.root.join(p);
                if t.file.is_key_file() {
                    self.ssh_key_picked(&path, &shown(&path, home.as_deref()));
                } else {
                    self.form_file_picked(path);
                }
            }
            TreeRow::Folder(_) => t.set_open(None),
            TreeRow::Up => t.up(),
            TreeRow::Top => {}
        }
    }

    /// The path typed in the picker of a file field other than the key file is a folder
    /// (`dir`), which is shown, or not, and is picked.
    pub(super) fn form_file_typed_is(&mut self, path: PathBuf, dir: bool) {
        let Some(t) = self.overlays.script_tree_mut() else { return };
        if dir {
            t.input.set("");
            return t.show_dir(path, None);
        }
        self.form_file_picked(path);
    }

    /// Put `path` in the field the picker is for, as the field takes it ([`field_text`]), and
    /// close the picker; one that cannot go there says why, and the picker stays.
    pub(super) fn form_file_picked(&mut self, path: PathBuf) {
        let home = self.home();
        let Some(t) = self.overlays.script_tree_mut() else { return };
        if let Some(sql) = t.file.sql {
            // `~` without a home folder: not a file to open or write.
            if !path.is_absolute() {
                t.error = Some(Label::FilesNoHome.into());
                return;
            }
            self.overlays.close(OverlayKind::ScriptTree);
            return self.sql_file_picked(sql, path);
        }
        let field = t.file.field;
        let text = match field_text(field, &path, home.as_deref()) {
            Ok(text) => text,
            Err(why) => {
                t.error = Some(why);
                return;
            }
        };
        self.overlays.close(OverlayKind::ScriptTree);
        if let Some(f) = self.overlays.form_mut() {
            f.set_picked(field, &text);
        }
    }
}

/// Where a picker opened on `current` (the path its field names) starts: `current` when it is
/// a folder, else its folder with its name selected; and what is selected in the folders tried
/// after these.
pub(super) fn start_dirs(current: Option<&Path>) -> (Vec<(PathBuf, Option<String>)>, Option<String>) {
    let Some(p) = current else { return (Vec::new(), None) };
    let mut dirs = vec![(p.to_path_buf(), None)];
    let name = p.file_name().map(|n| n.to_string_lossy().to_string());
    if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
        dirs.push((d.to_path_buf(), name.clone()));
    }
    (dirs, name)
}

/// Where the picker of a file field other than the key file starts, tried in this order on the
/// worker: the field's folder (`text` as the field holds it, `~` as `home`; its file selected)
/// when it names an absolute path, the folder datarig was started from (`launch`), `home`, and
/// the root of the first of these (`/`; on Windows its drive's, the top of the tree there).
pub(super) fn file_start_dirs(
    text: &str,
    home: Option<&Path>,
    launch: Option<&Path>,
) -> Vec<(PathBuf, Option<String>)> {
    let current = Some(text).filter(|t| !t.is_empty()).map(|t| tidy(&expand(t, home))).filter(|p| p.is_absolute());
    let (mut dirs, _) = start_dirs(current.as_deref());
    dirs.extend([launch, home].into_iter().flatten().filter(|d| d.is_absolute()).map(|d| (d.to_path_buf(), None)));
    let top = dirs.first().map_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR), |(d, _)| root_of(d));
    dirs.push((top, None));
    dirs
}

/// The root folder `dir` is in: `/`; on Windows its drive's (`C:\`) or its share's
/// (`\\server\share\`).
pub(super) fn root_of(dir: &Path) -> PathBuf {
    dir.ancestors().last().unwrap_or(dir).to_path_buf()
}

/// Where a path typed in the picker of a file field other than the key file leads: `~` and
/// `~/…` in `home`, an absolute path as it is, any other inside `dir` (the folder shown); `.`
/// is taken away and `..` takes away the name before it, as `cd` reads them. Without a home
/// folder a path with `~` stays as typed (not absolute).
pub(super) fn typed_path(text: &str, home: Option<&Path>, dir: &Path) -> PathBuf {
    let tilde = text == "~" || text.starts_with("~/") || text.starts_with("~\\");
    if tilde && home.is_none() {
        return PathBuf::from(text);
    }
    let path = expand(text, home);
    tidy(&if path.is_absolute() { path } else { dir.join(path) })
}

/// `path` without its `.` parts, each `..` taking away the name before it (never the root).
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            part => out.push(part),
        }
    }
    out
}

/// What file field `field` gets for `path`: the database file's absolute path (a SQLite path
/// must be absolute, and `~` is not read there), a TLS file's `~/…` under `home` as the key
/// file's (those fields read `~/` as the home folder). `Err`: why it cannot go in the field.
pub(super) fn field_text(field: Field, path: &Path, home: Option<&Path>) -> Result<String, Msg> {
    let Some(text) = path.to_str() else { return Err(not_utf8(path, home)) };
    match field {
        Field::Path if !path.is_absolute() => Err(Msg::Label(Label::ValidateFileRelative)),
        Field::Path => Ok(text.to_string()),
        _ => Ok(shown(path, home)),
    }
}

/// Why `path` cannot go in a field: it is not UTF-8 text (shown with `U+FFFD` for the bytes
/// that are not).
fn not_utf8(path: &Path, home: Option<&Path>) -> Msg {
    Msg::FilePickNotUtf8 { path: shown(path, home) }
}

impl App {
    /// A read of the picker answered (`what` it was for, still waited for).
    pub(super) fn tree_answer(&mut self, what: What, got: Result<Got, NoAnswer>) {
        let home = self.home();
        let other = self.reason_text(&Label::FaultOther.into());
        // Asked for the selection or the text as they were: dropped once either changed.
        let Some(t) = self.overlays.script_tree() else { return };
        let moved = match &what {
            What::SaveHere { dir, .. } | What::NewFolder { dir, .. } => t.export_dir() != *dir,
            What::Typed { text, .. } => t.input.text().trim() != text,
            What::Show { .. } | What::Open { .. } | What::Create { .. } | What::NewFile { .. } => false,
        };
        if moved {
            return;
        }
        let reason = |app: &App, f: &datarig_core::fault::Fault| app.reason_text(&crate::app::fault_reason(f));
        let error = match (&what, got) {
            (What::Show { .. }, Ok(Got::Shown { root, select, items })) => {
                let Some(t) = self.overlays.script_tree_mut() else { return };
                match items {
                    Ok(items) => {
                        t.shown(root, select, items);
                        return;
                    }
                    Err(f) => {
                        t.root = root;
                        t.mark_unreadable("", false);
                        let path = shown_dir(&t.root, home.as_deref());
                        Some(Msg::FolderUnreadable { path, error: reason(self, &f) })
                    }
                }
            }
            (What::Open { rel, select }, Ok(Got::Listed(Ok(items)))) => {
                let Some(t) = self.overlays.script_tree_mut() else { return };
                // Its row went meanwhile (listed again): nothing to open.
                if !rel.is_empty() && !t.entries.iter().any(|x| x.path == *rel) {
                    return;
                }
                t.fill(rel, items);
                t.open.insert(rel.clone());
                if let Some(s) = select {
                    t.row = TreeRow::Folder(s.clone());
                }
                return;
            }
            (What::Open { rel, .. }, Ok(Got::Listed(Err(f)))) => {
                let Some(t) = self.overlays.script_tree_mut() else { return };
                t.mark_unreadable(rel, false);
                let path = shown(&t.root.join(rel), home.as_deref());
                Some(Msg::FolderUnreadable { path, error: reason(self, &f) })
            }
            (What::Open { rel, .. }, Ok(Got::Loops)) => Some(Msg::ExportPathLoop { name: rel.clone() }),
            (What::SaveHere { dir, .. }, Ok(Got::Readable { result: Ok(()), typed_dir })) => {
                return self.export_path_save_into(dir.clone(), typed_dir);
            }
            (What::NewFolder { parent, .. }, Ok(Got::Readable { result: Ok(()), .. })) => {
                return self.export_path_name_folder(parent.clone());
            }
            (What::SaveHere { dir, .. } | What::NewFolder { dir, .. }, Ok(Got::Readable { result: Err(_), .. })) => {
                Some(Msg::ExportPathUnreadable { path: shown(dir, home.as_deref()) })
            }
            (What::Typed { path, .. }, Ok(Got::IsDir(dir))) => {
                let path = path.clone();
                return match self.overlays.script_tree().map(|t| t.mode) {
                    Some(TreeMode::KeyFile) => self.form_file_typed_is(path, dir),
                    _ => self.export_path_typed_is(path, dir),
                };
            }
            (What::Create { parent, name, .. }, Ok(Got::Made(made))) => {
                return self.export_folder_made(parent.clone(), name.clone(), made);
            }
            (What::NewFile { path }, Ok(Got::Made(made))) => {
                return self.database_file_made(path.clone(), made);
            }
            (What::NewFile { path }, Err(no)) => {
                // Whether it was made is not known: the prompt closes and the browser says why.
                if self.database_file_prompt(path).is_some() {
                    self.overlays.close(OverlayKind::NameInput);
                }
                let Some(t) = self.overlays.script_tree_mut() else { return };
                let dir = what_dir(&what, t);
                t.error = Some(no_answer(no, shown(&dir, home.as_deref()), other));
                return;
            }
            (What::Create { .. }, Err(no)) => {
                // Whether it was made is not known: the prompt closes and the picker says why.
                if let What::Create { parent, name, .. } = &what
                    && self.export_folder_prompt(parent, name).is_some()
                {
                    self.overlays.close(OverlayKind::NameInput);
                }
                let Some(t) = self.overlays.script_tree_mut() else { return };
                let dir = what_dir(&what, t);
                t.error = Some(no_answer(no, shown(&dir, home.as_deref()), other));
                return;
            }
            (_, Err(no)) => {
                let Some(t) = self.overlays.script_tree_mut() else { return };
                let dir = match &what {
                    What::Show { dirs, tried } => {
                        if let Some(d) = dirs.get(tried.load(Ordering::SeqCst)) {
                            t.root = d.clone();
                        }
                        t.mark_unreadable("", no == NoAnswer::TooSlow);
                        t.root.clone()
                    }
                    What::Open { rel, .. } => {
                        t.mark_unreadable(rel, no == NoAnswer::TooSlow);
                        t.root.join(rel)
                    }
                    What::SaveHere { .. }
                    | What::NewFolder { .. }
                    | What::Create { .. }
                    | What::Typed { .. }
                    | What::NewFile { .. } => what_dir(&what, t),
                };
                Some(no_answer(no, shown(&dir, home.as_deref()), other))
            }
            // An answer of another kind than asked for: nothing is learned.
            _ => None,
        };
        if let Some(t) = self.overlays.script_tree_mut() {
            t.error = error;
        }
    }
}

/// Where read `what` was made, on disk (`t`: the picker).
fn what_dir(what: &What, t: &ScriptTree) -> PathBuf {
    match what {
        What::Show { .. } => t.root.clone(),
        What::Open { rel, .. } => t.root.join(rel),
        What::SaveHere { dir, .. } | What::NewFolder { dir, .. } | What::Create { dir, .. } => dir.clone(),
        What::Typed { path, .. } => path.clone(),
        What::NewFile { path } => path.parent().map(Path::to_path_buf).unwrap_or_default(),
    }
}

/// What a read of `path` that gave no answer says (`other`: the reason of one that failed
/// inside).
fn no_answer(no: NoAnswer, path: String, other: String) -> Msg {
    match no {
        NoAnswer::TooSlow => Msg::FolderTooSlow { path },
        NoAnswer::Broke => Msg::FolderUnreadable { path, error: other },
    }
}

/// What to say below the key file field about the file at `path` (`text`: as the field shows
/// it), from what the disk said of it (`meta`): a file others may read (the tunnel refuses it),
/// a PuTTY key, a path that is no file. Only its kind and mode are asked for; the file is not
/// opened.
pub fn key_note(meta: std::io::Result<FileMeta>, path: &Path, text: &str) -> Option<Msg> {
    let meta = match meta {
        Ok(m) if m.file => m,
        _ => return Some(Msg::FormSshKeyNotFile { path: text.to_string() }),
    };
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ppk")) {
        return Some(Msg::FormSshKeyPpk { path: text.to_string() });
    }
    match meta.mode {
        Some(mode) if mode & 0o077 != 0 => {
            Some(Msg::FormSshKeyOpen { path: text.to_string(), mode: format!("{:03o}", mode & 0o777) })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
