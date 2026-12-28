//! Saved queries: plain files under `<data>/scripts/`,
//! and the app's index `<data>/scripts.toml`, which binds each one to the profile (by id) it
//! last ran on. The files stay pure SQL: nothing about connections goes into them.
//!
//! The list is a scan of the directory, so files made or removed outside the app show up.
//! A saved query is read and written as any text file ([`crate::textfile`]), with no size cap:
//! a byte order mark is taken off for editing (so it never reaches a server) and written back,
//! UTF-16 behind its byte order mark is read, CRLF line endings are edited as lines, and a
//! save writes the file back in the form it was read in ([`Format`]). Every write is atomic
//! ([`crate::fsutil::atomic_write`]). A save names the version of the file as last read or
//! written ([`Seen`]: its stamp and a hash of its bytes); when the file changed since (another
//! datarig, an external editor), the save is refused with [`SaveError::Conflict`] and the
//! caller asks the user.
//!
//! Another datarig may write the index at the same time. So a change is made in the index as the
//! file is at that moment ([`crate::fsutil::change`]): the entries it is about, and those of files
//! that are gone. What others wrote stays, and so do keys this version does not know. An index that
//! was emptied or removed while datarig runs is written again from what is known here, and that is
//! told ([`ScriptStore::take_rewritten`]). One that cannot be read or written is left alone: the
//! change holds in memory and goes along with the next one that works. It is compared with the index
//! then: what another datarig chose meanwhile stays ([`ScriptStore::take_refused`]).
//!
//! Paths given to and returned by the store are relative to the scripts directory and use `/`
//! on every OS.
//!
//! ```toml
//! # scripts.toml
//! version = 1
//! [bindings."reports/daily.sql"]
//! profile = "3f0b8f5e-…"
//! ```

pub mod name;

use crate::fault::{Fault, FaultKind};
use crate::fsutil::{self, ChangeError, atomic_write, create_new, free_backup, rename_new};
use crate::profile::ProfileId;
use crate::textfile::{self, Disk, Format, Rules, Seen, Stamp, TextFile};
use name::{NameError, fold};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table, TableLike};

/// The extension of SQL scripts (the only language so far).
pub const SQL: &str = "sql";
/// Extensions the list shows.
pub const EXTENSIONS: &[&str] = &[SQL];

/// Why a save did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// The file changed on disk since it was last read or written (its stamp now).
    Conflict,
    /// The file was removed on disk since it was last read or written.
    Missing,
    /// The name is taken (create).
    Exists(String),
    /// The file has no write permission (made read-only outside datarig): it is not written
    /// over, and its permissions are never changed. Saving it as another query is the way out.
    ReadOnly,
    /// Writing failed: the kind of error (the UI words it) and the OS's text.
    Io(io::ErrorKind, String),
}

/// One row of the list: a folder or a script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Relative path (`reports/daily.sql`, `reports`).
    pub path: String,
    pub folder: bool,
    /// A folder whose contents could not be listed: unknown, never taken for an
    /// empty one.
    pub unreadable: bool,
}

impl Entry {
    /// Nesting depth (0 at the top).
    pub fn depth(&self) -> usize {
        self.path.matches('/').count()
    }

    /// The last part of the path, without the extension for a script.
    pub fn name(&self) -> &str {
        display_name(&self.path, self.folder)
    }
}

/// The last part of `path`, without the extension for a script (`reports/daily.sql` →
/// `daily`).
pub fn display_name(path: &str, folder: bool) -> &str {
    let last = path.rsplit('/').next().unwrap_or(path);
    if folder {
        return last;
    }
    match last.rfind('.') {
        Some(i) if i > 0 => &last[..i],
        _ => last,
    }
}

/// A script's path without its extension (`reports/daily`): what the user types for it.
pub fn stem_path(path: &str) -> &str {
    let last = path.rsplit('/').next().unwrap_or(path);
    match last.rfind('.') {
        Some(i) if i > 0 => &path[..path.len() - (last.len() - i)],
        _ => path,
    }
}

/// The folder of `path` (`None` at the top).
pub fn parent(path: &str) -> Option<&str> {
    path.rfind('/').map(|i| &path[..i])
}

/// A script's binding changed here.
#[derive(Clone, Debug)]
struct Change {
    /// What it was changed from (`None`: whatever the index has is replaced).
    from: Option<Option<ProfileId>>,
    to: Option<ProfileId>,
    /// The script was renamed: the name the index has it under, and what it was bound to there. What
    /// another datarig bound that name to since goes with it.
    moved: Option<(String, Option<ProfileId>)>,
}

/// A binding that was changed here and, to another profile, by another datarig: the index keeps
/// that one, or none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub rel: String,
    /// What it was to be bound to.
    pub to: Option<ProfileId>,
    /// What the index has. `None`: the script was renamed here, and which one it had is not clear.
    pub has: Option<ProfileId>,
}

/// What happened to an index that could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexProblem {
    /// Why it could not be read.
    pub error: Fault,
    /// Where it was moved before a new one was written (`scripts.toml.bak`, or the next free
    /// `scripts.toml.bak.<n>`). `None`: it could not be moved, so it is left as it is and not
    /// written this run (bindings are kept in memory only).
    pub backup: Option<PathBuf>,
    /// Bindings recovered from it (of scripts that exist).
    pub kept: usize,
}

pub struct ScriptStore {
    root: PathBuf,
    index: PathBuf,
    /// As last read or written here, with what is `unsaved`.
    bindings: BTreeMap<String, ProfileId>,
    /// Changes that could not be written yet.
    unsaved: BTreeMap<String, Change>,
    /// Profiles deleted here that the index may still have.
    deleted: BTreeSet<ProfileId>,
    /// See [`ScriptStore::take_refused`].
    refused: Vec<Refused>,
    /// There was an index with something in it when it was last read or written.
    had_index: bool,
    /// See [`ScriptStore::take_rewritten`].
    rewritten: bool,
    /// The index could not be read at open (see [`IndexProblem`]).
    pub index_problem: Option<IndexProblem>,
    /// The broken index could not be moved aside: never write over it.
    index_frozen: bool,
}

impl ScriptStore {
    /// The store in data directory `data` (`<data>/scripts`, `<data>/scripts.toml`). Nothing is
    /// created until something is saved, except that an index that cannot be read is moved
    /// aside and rebuilt at once (see [`ScriptStore::repair_index`]).
    pub fn open(data: &Path) -> Self {
        let mut s = Self {
            root: data.join("scripts"),
            index: data.join("scripts.toml"),
            bindings: BTreeMap::new(),
            unsaved: BTreeMap::new(),
            deleted: BTreeSet::new(),
            refused: Vec::new(),
            had_index: false,
            rewritten: false,
            index_problem: None,
            index_frozen: false,
        };
        match fs::read_to_string(&s.index) {
            Ok(text) => match parse_index(&text) {
                Ok(b) => (s.bindings, s.had_index) = (b, !text.trim().is_empty()),
                Err(e) => s.repair_index(e, &text),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                let fault = Fault::io_at(&e, &s.index);
                s.repair_index(fault, "");
            }
        }
        s
    }

    /// Take over what another datarig wrote into the index since. One that cannot be read now, or
    /// was emptied, changes nothing here.
    pub fn reload(&mut self) {
        if !self.index_frozen
            && let Ok(text) = fs::read_to_string(&self.index)
            && !text.trim().is_empty()
            && let Ok(b) = parse_index(&text)
        {
            (self.bindings, self.had_index) = (b, true);
            self.bindings.retain(|_, p| !self.deleted.contains(p));
            for (rel, change) in self.unsaved.clone() {
                self.hold(&rel, change.to);
            }
        }
    }

    /// Write what could not be written before, if anything, and an index that was emptied or removed.
    pub fn save_unsaved(&mut self) -> Result<(), Fault> {
        let nothing = self.unsaved.is_empty() && self.deleted.is_empty() && !self.index_lost();
        if nothing { Ok(()) } else { self.change_index(|_| {}) }
    }

    /// There were bindings in the index, and now it is empty or gone.
    fn index_lost(&self) -> bool {
        let read = || fsutil::read_if_there(&self.index);
        self.had_index
            && !self.index_frozen
            && !self.bindings.is_empty()
            && read().is_ok_and(|t| t.is_none_or(|t| t.trim().is_empty()))
    }

    /// The binding of `rel` could not be written yet.
    pub fn is_unsaved(&self, rel: &str) -> bool {
        self.unsaved.contains_key(rel)
    }

    /// The changes since the last call that the index did not take ([`ScriptStore::rebind`]).
    pub fn take_refused(&mut self) -> Vec<Refused> {
        std::mem::take(&mut self.refused)
    }

    /// The index was emptied or removed since the last call, and was written again from what is known
    /// here. What another datarig chose since this one last read it is not in it.
    pub fn take_rewritten(&mut self) -> bool {
        std::mem::take(&mut self.rewritten)
    }

    /// A change of `rel` to `to` that is written later, if the index has then what is known here now.
    fn later(&self, rel: &str, to: Option<ProfileId>) -> Change {
        // Nothing of an earlier change that is not in the index yet was seen by anybody else.
        let kept = self.unsaved.get(rel);
        let from = Some(kept.map_or(self.binding(rel), |c| c.from.flatten()));
        // One that is unbound (deleted, or renamed again) takes nothing with it.
        let moved = to.and_then(|_| kept?.moved.clone());
        Change { from, to, moved }
    }

    /// [`ScriptStore::later`], for `new`, which was `old` until now.
    fn moved_later(&self, old: &str, new: &str, to: Option<ProfileId>) -> Change {
        let kept = self.unsaved.get(old);
        let here = || (old.to_string(), kept.map_or(self.binding(old), |c| c.from.flatten()));
        let moved = Some(kept.and_then(|c| c.moved.clone()).unwrap_or_else(here));
        Change { moved, ..self.later(new, to) }
    }

    /// Bind `rel` in memory only.
    fn hold(&mut self, rel: &str, profile: Option<ProfileId>) {
        match profile {
            Some(p) => self.bindings.insert(rel.to_string(), p),
            None => self.bindings.remove(rel),
        };
    }

    /// `changes` could not be written: they hold in memory until they can.
    fn keep_unsaved(&mut self, changes: impl IntoIterator<Item = (String, Change)>) {
        for (rel, change) in changes {
            self.hold(&rel, change.to);
            self.unsaved.insert(rel, change);
        }
    }

    fn change(&mut self, rel: &str, change: Change) -> Result<(), Fault> {
        self.keep_unsaved([(rel.to_string(), change)]);
        self.save_unsaved()
    }

    /// The index could not be read (`error`; `text` is what could be read of it): move it to a
    /// free `scripts.toml.bak` name, then write a new one from the scripts on disk with every
    /// binding that can still be read line by line from `text`. When it cannot be moved it is
    /// left alone and never written over this run.
    fn repair_index(&mut self, error: Fault, text: &str) {
        let bak = free_backup(&self.index.with_file_name("scripts.toml.bak"));
        if rename_new(&self.index, &bak).is_err() {
            self.index_frozen = true;
            self.index_problem = Some(IndexProblem { error, backup: None, kept: 0 });
            return;
        }
        let salvaged = salvage_index(text);
        // Only bindings of scripts that exist are kept.
        let kept = self.change_index(|t| salvaged.iter().for_each(|(k, p)| set_profile(t, k, Some(*p))));
        if kept.is_err() {
            self.bindings = salvaged;
        }
        let kept = self.bindings.len();
        self.index_problem = Some(IndexProblem { error, backup: Some(bak), kept });
    }

    /// The scripts directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file of `rel`.
    pub fn file(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.root.clone(), |p, part| p.join(part))
    }

    /// Every folder and script under the scripts directory: at each level folders first, then
    /// scripts, each by name ignoring case. Hidden files and other extensions are left out.
    pub fn list(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        let _ = self.scan(&self.root, "", &mut out);
        out
    }

    /// List `dir` into `out`; `false` when it cannot be read (its entry says so).
    fn scan(&self, dir: &Path, prefix: &str, out: &mut Vec<Entry>) -> bool {
        let Ok(rd) = fs::read_dir(dir) else { return false };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            // A symbolic link counts as what it points to.
            let is_dir = ft.is_dir() || (ft.is_symlink() && e.path().is_dir());
            if is_dir {
                dirs.push(name);
            } else if has_extension(&name) {
                files.push(name);
            }
        }
        dirs.sort_by_key(|n| fold(n));
        files.sort_by_key(|n| fold(n));
        for d in dirs {
            let path = join(prefix, &d);
            let at = out.len();
            out.push(Entry { path: path.clone(), folder: true, unreadable: false });
            if !self.scan(&dir.join(&d), &path, out) {
                out[at].unreadable = true;
            }
        }
        for f in files {
            out.push(Entry { path: join(prefix, &f), folder: false, unreadable: false });
        }
        true
    }

    /// Make the folder `rel` (its name checked by [`ScriptStore::resolve_folder`]), its parents
    /// as needed. It never takes over what is there: a folder or file of that name ignoring case
    /// is `AlreadyExists`, and the folder itself is made exclusively (`create_dir`).
    pub fn create_folder(&self, rel: &str) -> io::Result<()> {
        match self.find(rel) {
            Ok(Some(_)) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            Ok(None) => {}
            Err(u) => return Err(io::Error::new(u.kind, u.detail)),
        }
        let path = self.file(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(path)
    }

    /// The existing script or folder whose path equals `rel` ignoring case (and Hangul
    /// normalization), as it is spelled on disk. `Ok(None)` only when it is known not to be
    /// there (a folder on the way is missing or is a file); a folder that cannot be read is an
    /// error, never "not there".
    pub fn find(&self, rel: &str) -> Result<Option<String>, Unreadable> {
        let mut dir = self.root.clone();
        let mut spelled = String::new();
        for part in rel.split('/') {
            let want = fold(part);
            let unreadable =
                |e: io::Error| Unreadable { folder: spelled.clone(), kind: e.kind(), detail: e.to_string() };
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                    return Ok(None);
                }
                Err(e) => return Err(unreadable(e)),
            };
            let mut hit = None;
            for e in rd {
                let name = e.map_err(unreadable)?.file_name().to_string_lossy().into_owned();
                if fold(&name) == want {
                    hit = Some(name);
                    break;
                }
            }
            let Some(hit) = hit else { return Ok(None) };
            dir = dir.join(&hit);
            spelled = join(&spelled, &hit);
        }
        Ok(Some(spelled))
    }

    /// The path a script named `input` gets (see [`name::parse_name`]): folders that exist
    /// (ignoring case) keep their spelling. A name already taken is [`NameError::Exists`],
    /// unless it is `except` (renaming a script to itself in another case).
    pub fn resolve_new(&self, input: &str, except: Option<&str>) -> Result<String, NameError> {
        let rel = name::parse_name(input, SQL)?;
        self.place(&rel, except)
    }

    /// Like [`ScriptStore::resolve_new`] for a folder path.
    pub fn resolve_folder(&self, input: &str, except: Option<&str>) -> Result<String, NameError> {
        let rel = name::parse_folder(input)?;
        self.place(&rel, except)
    }

    fn place(&self, rel: &str, except: Option<&str>) -> Result<String, NameError> {
        let parts: Vec<&str> = rel.split('/').collect();
        let mut spelled = String::new();
        for (i, part) in parts.iter().enumerate() {
            let here = join(&spelled, part);
            let existing = self.find(&here).map_err(|u| NameError::Unreadable(u.folder))?;
            if i + 1 < parts.len() {
                match existing {
                    Some(e) if self.file(&e).is_dir() => spelled = e,
                    Some(e) => return Err(NameError::Exists(e)),
                    None => spelled = here,
                }
            } else {
                match existing {
                    Some(e) if except.is_none_or(|x| fold(x) != fold(&e)) => return Err(NameError::Exists(e)),
                    _ => spelled = here,
                }
            }
        }
        Ok(spelled)
    }

    /// Read script `rel`: the text to edit, how to write it back and the version read. Any
    /// size, as before; text that cannot be read exactly is `InvalidData`.
    pub fn read(&self, rel: &str) -> io::Result<TextFile> {
        textfile::read(&self.file(rel), Rules::SAVED_QUERY).map_err(io::Error::from)
    }

    /// The stamp of script `rel` now (`None`: no such file).
    pub fn stamp(&self, rel: &str) -> Option<Stamp> {
        Stamp::of(&self.file(rel))
    }

    /// Write a new script `rel` (its name checked by [`ScriptStore::resolve_new`]), UTF-8 with
    /// LF line breaks. Nothing that is there is ever replaced: a name taken ignoring case is
    /// [`SaveError::Exists`], a folder on the way that cannot be read is an error, and the file
    /// itself is created exclusively ([`create_new`]).
    pub fn create(&self, rel: &str, text: &str) -> Result<Seen, SaveError> {
        self.create_as(rel, text, Format::default())
    }

    /// [`ScriptStore::create`] in `format`: a tab saved under a new name keeps the form of its
    /// file.
    pub fn create_as(&self, rel: &str, text: &str, format: Format) -> Result<Seen, SaveError> {
        match self.find(rel) {
            Ok(Some(e)) => return Err(SaveError::Exists(e)),
            Ok(None) => {}
            Err(u) => return Err(SaveError::Io(u.kind, u.detail)),
        }
        let path = self.file(rel);
        let bytes = textfile::encode(text, format);
        match create_new(&path, &bytes) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(SaveError::Exists(rel.to_string())),
            Err(e) => return Err(SaveError::Io(e.kind(), e.to_string())),
        }
        written(&path, &bytes)
    }

    /// Write script `rel` in `format` (as it was read), last seen as `expected`. A file that
    /// changed or went away since is left alone ([`SaveError::Conflict`] /
    /// [`SaveError::Missing`]): its stamp, then the hash of its bytes, tell. `None` writes
    /// regardless (the user chose to overwrite). A file without write permission is never
    /// written over ([`SaveError::ReadOnly`]).
    pub fn save(&self, rel: &str, text: &str, format: Format, expected: Option<Seen>) -> Result<Seen, SaveError> {
        let path = self.file(rel);
        if let Some(want) = expected {
            match textfile::check(&path, &want) {
                Ok(Disk::Same) => {}
                Ok(Disk::Changed) => return Err(SaveError::Conflict),
                Ok(Disk::Gone) => return Err(SaveError::Missing),
                Err(e) => return Err(SaveError::Io(e.problem.io_kind(), e.to_string())),
            }
        }
        if textfile::read_only(&path) {
            return Err(SaveError::ReadOnly);
        }
        let bytes = textfile::encode(text, format);
        atomic_write(&path, &bytes).map_err(|e| SaveError::Io(e.kind(), e.to_string()))?;
        written(&path, &bytes)
    }

    /// Rename or move script or folder `from` to `to` (checked already); the bindings follow.
    /// Whatever is at `to` is never replaced (`AlreadyExists`), except by the same file under
    /// another case (renaming `a` to `A` on a file system that ignores case). The inner result is
    /// the index's: the file has its new name even when the bindings could not be saved.
    pub fn rename(&mut self, from: &str, to: &str) -> io::Result<Result<(), Fault>> {
        let (src, dst) = (self.file(from), self.file(to));
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        if fold(from) == fold(to) && same_entry(&src, &dst)? {
            fs::rename(&src, &dst)?;
        } else {
            rename_new(&src, &dst)?;
        }
        // What another datarig unbound is not bound again.
        self.reload();
        let ours: Vec<(String, ProfileId)> =
            self.bindings.iter().filter(|(k, _)| is_within(k, from)).map(|(k, v)| (k.clone(), *v)).collect();
        let moved = |k: &str| format!("{to}{}", &k[from.len()..]);
        let saved = self.change_index(|t| {
            // One that another datarig took for gone while the file was on its way here.
            for (k, p) in ours.iter().filter(|(k, _)| !t.contains_key(k)).collect::<Vec<_>>() {
                set_profile(t, k, Some(*p));
            }
            let within: Vec<String> = t.iter().map(|(k, _)| k.to_string()).filter(|k| is_within(k, from)).collect();
            for k in within {
                if let Some(entry) = t.remove(&k) {
                    t.insert(&moved(&k), entry);
                }
            }
        });
        if saved.is_err() {
            // Also those without a binding here: another datarig may have given them one.
            let there = self.list().into_iter().filter(|e| !e.folder && is_within(&e.path, to));
            let renamed: BTreeSet<String> = there
                .map(|e| format!("{from}{}", &e.path[to.len()..]))
                .chain(ours.into_iter().map(|(k, _)| k))
                .collect();
            let later: Vec<_> = renamed
                .into_iter()
                .flat_map(|k| {
                    let new = moved(&k);
                    [(new.clone(), self.moved_later(&k, &new, self.binding(&k))), (k.clone(), self.later(&k, None))]
                })
                .collect();
            self.keep_unsaved(later);
        }
        Ok(saved)
    }

    /// Delete script `rel` and its binding. The inner result is the index's: the file is gone even
    /// when that could not be saved.
    pub fn delete(&mut self, rel: &str) -> io::Result<Result<(), Fault>> {
        fs::remove_file(self.file(rel))?;
        let saved = self.change_index(|t| {
            t.remove(rel);
        });
        if saved.is_err() {
            self.keep_unsaved([(rel.to_string(), self.later(rel, None))]);
        }
        Ok(saved)
    }

    /// Delete the empty folder `rel`.
    pub fn delete_folder(&mut self, rel: &str) -> io::Result<()> {
        fs::remove_dir(self.file(rel))
    }

    /// Whether folder `rel` holds nothing the list shows. A folder that cannot be read is an
    /// error, never "empty".
    pub fn folder_empty(&self, rel: &str) -> io::Result<bool> {
        for e in fs::read_dir(self.file(rel))? {
            if !e?.file_name().to_string_lossy().starts_with('.') {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The profile script `rel` last ran on.
    pub fn binding(&self, rel: &str) -> Option<ProfileId> {
        self.bindings.get(rel).copied()
    }

    /// Bind script `rel` to `profile` (`None`: unbind), whatever it is bound to, and save the index.
    /// When that fails and it is written later, what another datarig bound it to meanwhile stays.
    pub fn bind(&mut self, rel: &str, profile: Option<ProfileId>) -> Result<(), Fault> {
        let later = self.later(rel, profile);
        let saved = self.change(rel, Change { from: None, to: profile, moved: None });
        if let Some(kept) = self.unsaved.get_mut(rel) {
            *kept = later;
        }
        saved
    }

    /// [`ScriptStore::bind`], for a script that was bound to `from`: when another datarig bound it to
    /// yet another profile since, that one stays ([`ScriptStore::take_refused`]).
    pub fn rebind(&mut self, rel: &str, from: Option<ProfileId>, to: Option<ProfileId>) -> Result<(), Fault> {
        // Nothing of an earlier change that is not in the index yet was seen by anybody else.
        let kept = self.unsaved.get(rel);
        let from = kept.map_or(Some(from), |c| c.from);
        let moved = kept.and_then(|c| c.moved.clone());
        self.change(rel, Change { from, to, moved })
    }

    /// Profile `profile` was deleted: unbind every script bound to it (and save the index when
    /// one was).
    pub fn unbind_profile(&mut self, profile: ProfileId) -> Result<(), Fault> {
        let saved = self.change_index(|t| {
            let of = |i: &Item| profile_of(i) == Some(profile);
            let bound: Vec<String> = t.iter().filter(|(_, i)| of(i)).map(|(k, _)| k.to_string()).collect();
            for k in bound {
                set_profile(t, &k, None);
            }
        });
        if saved.is_err() {
            let bound = self.bindings.iter().filter(|(_, p)| **p == profile);
            // What another datarig bound a renamed one to still goes with it.
            let moved = |k: &str| self.unsaved.get(k).and_then(|c| c.moved.clone());
            let bound: Vec<_> =
                bound.map(|(k, _)| (k.clone(), Change { moved: moved(k), ..self.later(k, None) })).collect();
            self.keep_unsaved(bound);
            self.deleted.insert(profile);
        }
        saved
    }

    /// Make change `edit` in the bindings of the index as the file is now, after those that could not
    /// be saved before, and take over what others wrote there. Bindings of files that no longer exist
    /// are dropped. A file that cannot be looked at (a directory without permission) keeps its binding: only a file known to
    /// be gone loses it. An index that cannot be read now is not written over. No datarig empties
    /// or removes one: when that happened, it starts from the bindings known here.
    fn change_index(&mut self, edit: impl Fn(&mut dyn TableLike)) -> Result<(), Fault> {
        if self.index_frozen {
            // Never written this run: kept in memory only (`unsaved` is in there).
            self.unsaved.clear();
            let mut doc = index_of(&self.bindings);
            edit(bindings_of(&mut doc).ok_or_else(not_an_index)?);
            self.bindings = read_bindings(&doc);
            return Ok(());
        }
        let (root, known, unsaved, had_index) = (&self.root, &self.bindings, &self.unsaved, self.had_index);
        let deleted = &self.deleted;
        let gone = |rel: &str| match fs::metadata(rel.split('/').fold(root.clone(), |p, part| p.join(part))) {
            Ok(m) => !m.is_file(),
            Err(e) => matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
        };
        let changed = fsutil::change(&self.index, !known.is_empty(), |text| {
            let text = text.filter(|t| !t.trim().is_empty());
            let mut doc = match text {
                Some(t) => {
                    parse_index(t)?;
                    t.parse().map_err(|e| Fault::toml_edit(t, &e))?
                }
                _ => index_of(known),
            };
            let before = read_bindings(&doc);
            let table = bindings_of(&mut doc).ok_or_else(not_an_index)?;
            let mut refused = Vec::new();
            for (rel, c) in unsaved {
                let has = before.get(rel).copied();
                // Renamed here, and its old name has another one than was known here.
                let other = c.moved.as_ref().filter(|_| has.is_none()).and_then(|(old, was)| {
                    let other = before.get(old).copied().filter(|p| Some(*p) != *was)?;
                    Some((other, gone(old) && !deleted.contains(&other), c.to == *was))
                });
                let has = match other {
                    // It was chosen for this script, so it goes with it.
                    Some((other, true, _)) => {
                        set_profile(table, rel, Some(other));
                        Some(other)
                    }
                    // Of a new script that has the old name, or deleted since: what this one had is
                    // not clear, and none is better than an old one. One chosen here since is not old.
                    Some((_, false, true)) => None,
                    _ => match has {
                        Some(p) if c.from.is_some_and(|from| from != has) && !deleted.contains(&p) => has,
                        _ => {
                            set_profile(table, rel, c.to);
                            continue;
                        }
                    },
                };
                if c.to != has {
                    refused.push(Refused { rel: rel.clone(), to: c.to, has });
                }
            }
            let stale: Vec<String> =
                before.iter().filter(|(_, p)| deleted.contains(p)).map(|(k, _)| k.clone()).collect();
            for k in stale.iter().filter(|k| !unsaved.contains_key(*k)) {
                set_profile(table, k, None);
            }
            edit(table);
            let left: Vec<String> = table.iter().map(|(k, _)| k.to_string()).filter(|k| gone(k)).collect();
            for k in left {
                table.remove(&k);
            }
            let now = read_bindings(&doc);
            // Nothing to keep and no file yet: none is made.
            let new = (text.is_some() || !now.is_empty()).then(|| doc.to_string());
            let rewritten = had_index && text.is_none() && new.is_some();
            let has = new.is_some();
            Ok((new, (now, refused, rewritten, has)))
        });
        let (now, refused, rewritten, has) = changed.map_err(|e| match e {
            ChangeError::Io(e) => Fault::io_at(&e, &self.index),
            ChangeError::Refused(fault) => fault,
            ChangeError::Locked | ChangeError::Changing => {
                Fault::io_at(&io::ErrorKind::ResourceBusy.into(), &self.index)
            }
        })?;
        (self.bindings, self.had_index) = (now, has);
        self.rewritten |= rewritten;
        self.refused.extend(refused);
        self.unsaved.clear();
        self.deleted.clear();
        Ok(())
    }
}

fn not_an_index() -> Fault {
    Fault::new(FaultKind::Shape { key: "bindings".into() }, "bindings must be a table")
}

/// The `[bindings]` of index `doc`, made when there is none (with the file's `version`); `None` when
/// something else has that name.
fn bindings_of(doc: &mut DocumentMut) -> Option<&mut dyn TableLike> {
    if !doc.contains_key("version") {
        doc.insert("version", toml_edit::value(1));
    }
    let item = doc.entry("bindings").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    item.as_table_like_mut()
}

/// An index with `bindings`.
fn index_of(bindings: &BTreeMap<String, ProfileId>) -> DocumentMut {
    let mut doc = DocumentMut::new();
    if let Some(t) = bindings_of(&mut doc) {
        bindings.iter().for_each(|(k, p)| set_profile(t, k, Some(*p)));
    }
    doc
}

fn profile_of(entry: &Item) -> Option<ProfileId> {
    entry.as_table_like()?.get("profile")?.as_str().and_then(ProfileId::parse)
}

fn read_bindings(doc: &DocumentMut) -> BTreeMap<String, ProfileId> {
    let table = doc.get("bindings").and_then(Item::as_table_like);
    table.into_iter().flat_map(|t| t.iter()).filter_map(|(k, i)| Some((k.to_string(), profile_of(i)?))).collect()
}

/// Bind `rel` to `profile` in `bindings`, or to none. What else its entry has stays.
fn set_profile(bindings: &mut dyn TableLike, rel: &str, profile: Option<ProfileId>) {
    let entry = bindings.get_mut(rel).and_then(Item::as_table_like_mut);
    match (entry, profile) {
        (Some(e), Some(p)) => {
            e.insert("profile", toml_edit::value(p.to_string()));
        }
        (Some(e), None) => {
            e.remove("profile");
            if e.is_empty() {
                bindings.remove(rel);
            }
        }
        (None, Some(p)) => {
            let mut t = Table::new();
            t.insert("profile", toml_edit::value(p.to_string()));
            bindings.insert(rel, Item::Table(t));
        }
        (None, None) => {}
    }
}

/// The version of the file at `path` just written with `bytes`.
fn written(path: &Path, bytes: &[u8]) -> Result<Seen, SaveError> {
    let stamp = Stamp::of(path).ok_or_else(|| SaveError::Io(io::ErrorKind::NotFound, path.display().to_string()))?;
    Ok(Seen { stamp, hash: textfile::hash(bytes) })
}

fn parse_index(text: &str) -> Result<BTreeMap<String, ProfileId>, Fault> {
    let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| Fault::toml_de(text, &e))?;
    let mut out = BTreeMap::new();
    let bindings = doc.get("bindings").map(|b| b.as_table().ok_or_else(not_an_index));
    if let Some(b) = bindings.transpose()? {
        for (k, v) in b {
            if let Some(id) = v.get("profile").and_then(toml::Value::as_str).and_then(ProfileId::parse) {
                out.insert(k.clone(), id);
            }
        }
    }
    Ok(out)
}

/// The bindings that can still be read from a broken index, line by line: a `profile = "…"`
/// line under a `[bindings."<path>"]` header, or a `"<path>" = { profile = "…" }` line under
/// `[bindings]`. Everything else is skipped.
fn salvage_index(text: &str) -> BTreeMap<String, ProfileId> {
    // One key as TOML reads it (quoted or bare).
    let key = |k: &str| -> Option<String> {
        let t: toml::Table = format!("{k} = 0").parse().ok()?;
        (t.len() == 1).then(|| t.keys().next().cloned())?
    };
    let profile = |v: &toml::Value| v.get("profile").and_then(toml::Value::as_str).and_then(ProfileId::parse);
    let mut out = BTreeMap::new();
    let mut section: Option<Option<String>> = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = match line.strip_prefix("[bindings").and_then(|r| r.strip_suffix(']')) {
                Some("") => Some(None),
                Some(r) => r.strip_prefix('.').and_then(key).map(Some),
                None => None,
            };
            continue;
        }
        let Some(current) = &section else { continue };
        let Ok(t) = line.parse::<toml::Table>() else { continue };
        match current {
            Some(path) => {
                if let Some(id) = profile(&toml::Value::Table(t)) {
                    out.insert(path.clone(), id);
                }
            }
            None => {
                for (path, v) in t {
                    if let Some(id) = profile(&v) {
                        out.insert(path, id);
                    }
                }
            }
        }
    }
    out
}

/// A folder of the scripts directory could not be read, so what is in it is unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    /// The folder, relative to the scripts directory (`""`: the scripts directory itself).
    pub folder: String,
    pub kind: io::ErrorKind,
    /// The OS's text (for the log).
    pub detail: String,
}

/// `a` and `b` are the same directory entry (`b` names `a` in another case on a file system
/// that ignores case). `false` when `b` does not exist.
fn same_entry(a: &Path, b: &Path) -> io::Result<bool> {
    let mb = match fs::symlink_metadata(b) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let ma = fs::symlink_metadata(a)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(ma.dev() == mb.dev() && ma.ino() == mb.ino())
    }
    #[cfg(not(unix))]
    {
        // Windows file systems ignore case: the name found ignoring case is this entry.
        let _ = (ma, mb);
        Ok(true)
    }
}

fn has_extension(name: &str) -> bool {
    match name.rfind('.') {
        Some(i) if i > 0 => EXTENSIONS.iter().any(|e| name[i + 1..].eq_ignore_ascii_case(e)),
        _ => false,
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") }
}

/// `path` is `dir` or inside it.
pub fn is_within(path: &str, dir: &str) -> bool {
    path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

#[cfg(test)]
mod tests;
