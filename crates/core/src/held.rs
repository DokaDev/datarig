//! The database files that SQLite sessions of this process have open, and the one way to open a
//! file that the user named.
//!
//! **Why.** On Unix a process loses all its locks on a file when it closes *any* descriptor of it.
//! SQLite's locks are such locks. So reading a database file as text while a session has a
//! transaction open in it lets another program write, and the session's commit then writes over
//! what that program saved. In WAL mode the locks are on the `-shm` file, and the same holds for
//! that one.
//!
//! **How.** The SQLite driver registers a file before it connects and lets it go after the
//! connection closed ([`Hold`]). A path of the user's is opened with [`open`]: a file that is held
//! is refused ([`IsHeld`]). A session may connect while a file is being read, so the check before
//! the open is not enough: a [`UserFile`] that is held by the time it goes is not closed but kept
//! until the last session on the file ended.
//!
//! Replacing a held file (a rename over it) keeps the locks, but the session goes on with a file
//! that has no name any more, and a replaced `-wal` loses rows that were saved: refused as well
//! ([`check_replace`]), on every system.
//!
//! **A file that went away.** Another program may move, delete or replace the file while a session
//! has it open. The session goes on with the old one, so what it writes is not in the file that its
//! path leads to: [`Hold::astray`] says so, and the driver asks before and after it writes.
//!
//! Looking a file up (`metadata`, [`real_path`], listing its folder) opens nothing that has locks.

use crate::fsutil::real_path;
use std::fs::{self, File};
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

/// What tells a file from another, whatever path or link leads to it.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Id(u64, u64);

/// The resolved path: a hard link is taken for another file. Locks belong to a handle here, so
/// this only decides what is refused.
#[cfg(not(unix))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Id(PathBuf);

impl Id {
    #[cfg(unix)]
    fn of(path: &Path) -> io::Result<Self> {
        fs::metadata(path).map(|m| Self::from_meta(&m))
    }

    #[cfg(unix)]
    fn from_meta(m: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self(m.dev(), m.ino())
    }

    #[cfg(not(unix))]
    fn of(path: &Path) -> io::Result<Self> {
        real_path(path).map(Self)
    }
}

/// Whether paths `a` and `b` lead to the same file now.
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((Id::of(a), Id::of(b)), (Ok(a), Ok(b)) if a == b)
}

/// What the path of a session's file leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// The file, as the session left it.
    Here,
    /// Nothing: it was moved or deleted.
    Nothing,
    /// Another file.
    Another,
    /// The file, which was away and was written to meanwhile, while a `-wal` file with rows of
    /// before stayed at the path: read with that one, what was written is lost.
    Changed,
}

/// The file a session has open is not the one its path leads to any more, or files of the
/// library's were left beside it ([`left`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Astray {
    /// The path, as the profile names it.
    pub path: String,
    pub at: At,
    /// Files of SQLite's beside the path (their names) that hold something of the file that was
    /// there: the library finds them by name, so it would read them into whatever file is there
    /// when it is opened next.
    pub beside: Vec<String>,
}

/// A file sessions have open, or had ([`left_beside`]).
struct Held {
    /// The file as it was when the session opened it, wherever its path leads now.
    id: Id,
    /// Its path, links resolved: SQLite keeps the `-shm` file beside that one.
    path: PathBuf,
    born: Option<Born>,
    /// The paths the sessions named it by.
    named: Vec<PathBuf>,
    /// The library's files beside it, as last seen while it was in its place.
    own: Vec<(&'static str, Id, Option<Born>)>,
    /// Its size and when it was written, as last seen while it was in its place.
    stamp: Option<(u64, SystemTime)>,
    /// The path was seen to lead elsewhere since.
    away: bool,
    /// The sessions that may write to it, of those that are open.
    writers: usize,
    /// One of the sessions it had could write to it.
    written: bool,
    /// None: every one ended, and files of its own that hold something were left beside its path.
    sessions: usize,
    /// Descriptors that would have dropped the locks had they been closed.
    #[cfg(unix)]
    kept: Vec<File>,
}

/// What a look at a file in its place saw ([`Held::look`]).
struct Seen {
    stamp: (u64, SystemTime),
    own: Vec<(&'static str, Id, Option<Born>)>,
}

impl Held {
    /// Whether `id` is the file, or the `-shm` file beside it. Looked up now, as SQLite makes
    /// that one when it first needs it (a session may change the journal mode).
    fn is(&self, id: &Id) -> bool {
        self.id == *id || self.is_beside(&["-shm"], id)
    }

    /// Whether `id` is a file SQLite keeps beside it, of those that end so.
    fn is_beside(&self, ends: &[&str], id: &Id) -> bool {
        ends.iter().any(|end| Id::of(&with(&self.path, end)).is_ok_and(|b| b == *id))
    }

    /// Whether a session still has the file open (else only what it left beside its path counts).
    fn live(&self) -> bool {
        self.sessions > 0
    }

    /// Whether `id`, which `path` leads to, is the file.
    fn is_at(&self, path: &Path, id: &Id) -> bool {
        // Once it is closed, a file made anew may get its number.
        *id == self.id && (self.live() || born(path) == self.born)
    }

    /// Where `path` leads now: `None` to the file, `Some(true)` to another one, `Some(false)` to
    /// none. A path that cannot be looked at for another reason than that nothing is there says
    /// nothing.
    fn elsewhere(&self, path: &Path) -> Option<bool> {
        match Id::of(path) {
            Ok(id) => (!self.is_at(path, &id)).then_some(true),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Some(false),
            Err(_) => None,
        }
    }

    /// Where `named` leads now, when that is not the file as it was.
    fn astray(&mut self, named: &Path) -> Option<Astray> {
        let path = named.display().to_string();
        // Links resolved: SQLite keeps its files beside that one. A link that leads elsewhere now
        // leaves the file, and those, where they were.
        let real = self.elsewhere(&self.path);
        self.away |= real.is_some();
        if let Some(another) = self.elsewhere(named) {
            let at = if another { At::Another } else { At::Nothing };
            return Some(Astray { path, at, beside: real.map(|other| self.beside(other)).unwrap_or_default() });
        }
        self.changed().then(|| Astray { path, at: At::Changed, beside: self.beside(false) })
    }

    /// The file is back after it was away, and another program wrote to it meanwhile, as far as its
    /// size and time tell (rows can also lie in a `-wal` file beside the name it had there). Only a
    /// `-wal` file with rows makes that a harm: with a rollback journal the library sees it.
    fn changed(&self) -> bool {
        self.away && self.elsewhere(&self.path).is_none() && self.holds("-wal") && stamp(&self.path) != self.stamp
    }

    /// Remembers which files of the library's are the file's, while it is in its place: later
    /// another program may keep files of the same names there for another database.
    fn note(&mut self) {
        if let Some(seen) = self.look() {
            self.take(seen);
        }
    }

    /// What is at the path, if that is the file.
    fn look(&self) -> Option<Seen> {
        if self.elsewhere(&self.path).is_some() {
            return None;
        }
        let own = |end: &&'static str| {
            let path = with(&self.path, end);
            Some((*end, Id::of(&path).ok()?, born(&path)))
        };
        Some(Seen { stamp: stamp(&self.path)?, own: ENDS.iter().filter_map(own).collect() })
    }

    /// Takes over what a look saw, if the file is still in its place: one that went during the look
    /// would be taken for changed when it is back.
    fn take(&mut self, seen: Seen) {
        if self.elsewhere(&self.path).is_none() && !self.changed() {
            (self.away, self.stamp, self.own) = (false, Some(seen.stamp), seen.own);
        }
    }

    /// The names of the file's own files of the library beside the path that are not empty: a
    /// `-wal` file, with its `-shm` file (alone that one is made anew), or a `-journal` file when
    /// there is another file it could be played back into. The session removes its own one as it
    /// rolls back.
    fn beside(&self, replaced: bool) -> Vec<String> {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let ends: &[&str] = match (self.holds("-wal"), self.holds("-shm"), replaced && self.holds("-journal")) {
            (true, true, _) => &["-wal", "-shm"],
            (true, false, _) => &["-wal"],
            (false, _, true) => &["-journal"],
            (false, _, false) => &[],
        };
        ends.iter().map(|end| format!("{name}{end}")).collect()
    }

    /// The file's own file that ends with `end` is beside the path and has something in it.
    fn holds(&self, end: &str) -> bool {
        let path = with(&self.path, end);
        // By its number and when it was made: a file made after one was removed may get its number.
        let is = |id: &Id, made: &Option<Born>| Id::of(&path).is_ok_and(|now| now == *id) && born(&path) == *made;
        self.own.iter().any(|(e, id, made)| *e == end && is(id, made))
            && fs::metadata(&path).is_ok_and(|m| m.len() > 0)
            && (end != "-journal" || plays_back(&path))
    }

    /// What is left beside the path, to be said.
    fn left(&mut self) -> Option<Astray> {
        let named = self.named.first()?.clone();
        match self.astray(&named) {
            Some(a) => (!a.beside.is_empty()).then_some(a),
            None if self.written && self.holds("-wal") => {
                Some(Astray { path: named.display().to_string(), at: At::Here, beside: self.beside(false) })
            }
            None => None,
        }
    }
}

/// Whether the rollback journal at `path` starts as one that can be played back: the library
/// may keep one that it is done with, its start wiped (`journal_mode = PERSIST`). It has no locks
/// on this file, so it may be opened and closed.
fn plays_back(path: &Path) -> bool {
    let mut start = [0; 8];
    let read = File::open(path).and_then(|mut f| io::Read::read_exact(&mut f, &mut start));
    // One that cannot be read may be.
    read.is_err() || start == [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
}

fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let m = fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// What the names of the library's files beside a database end with.
const ENDS: [&str; 3] = ["-wal", "-shm", "-journal"];

fn with(path: &Path, end: &str) -> PathBuf {
    let mut path = path.to_path_buf().into_os_string();
    path.push(end);
    path.into()
}

/// What tells a file from one that was made later under its name.
///
/// When it was made.
#[cfg(not(windows))]
type Born = SystemTime;

/// When it was made, and its volume and number. A file that is made under the name of one that was just
/// deleted or moved away gets the time of that one. NTFS and ReFS give each file another number; FAT and
/// exFAT number the place in the folder, so a file that was moved away and back has another number too.
#[cfg(windows)]
type Born = (Option<u64>, Option<(u64, u64)>);

/// [`Born`] of the file at `path`, where the system tells.
#[cfg(not(windows))]
fn born(path: &Path) -> Option<Born> {
    fs::metadata(path).ok()?.created().ok()
}

#[cfg(windows)]
fn born(path: &Path) -> Option<Born> {
    use std::os::windows::fs::OpenOptionsExt;
    // Neither to read nor to write: that is granted whatever others have it open for, and hinders none.
    let file = fs::OpenOptions::new().access_mode(0).open(path).ok()?;
    let info = winapi_util::file::information(&file).ok()?;
    // Where a file system has no number to give, only the time counts.
    let number = Some(info.file_index()).filter(|n| ![0, u64::MAX].contains(n));
    Some((info.creation_time(), number.map(|n| (info.volume_serial_number(), n))))
}

static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

fn held() -> MutexGuard<'static, Vec<Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session's hold on its database file: taken before SQLite opens it, dropped once SQLite
/// closed it.
#[derive(Debug)]
pub struct Hold {
    id: Id,
    named: PathBuf,
    /// Counted among the sessions that may write.
    writer: std::cell::Cell<bool>,
}

impl Hold {
    pub fn on(path: &Path) -> io::Result<Self> {
        let named = path.to_path_buf();
        let path = real_path(path)?;
        let mut all = held();
        let id = Id::of(&path)?;
        match all.iter_mut().find(|h| h.id == id && h.live()) {
            Some(h) => {
                h.sessions += 1;
                if !h.named.contains(&named) {
                    h.named.push(named.clone());
                }
            }
            None => all.push(Held {
                id: id.clone(),
                born: born(&path),
                path,
                named: vec![named.clone()],
                own: Vec::new(),
                stamp: None,
                away: false,
                writers: 0,
                written: false,
                sessions: 1,
                #[cfg(unix)]
                kept: Vec::new(),
            }),
        }
        drop(all);
        let hold = Self { id, named, writer: std::cell::Cell::new(false) };
        hold.note();
        Ok(hold)
    }

    /// The library may have made files of its own beside the file since the last look: asked
    /// after what the session did, so that they are known for the file's should it go.
    pub fn note(&self) {
        if let Some(h) = held().iter_mut().find(|h| h.id == self.id && h.live()) {
            h.note();
        }
    }

    /// What tells the file from any other, also from one that took its place, as a text.
    pub fn file(&self) -> String {
        let born = held().iter().find(|h| h.id == self.id && h.live()).and_then(|h| h.born);
        format!("{:?} {born:?}", self.id)
    }

    /// Whether the path the session named leads to another file now, or to none.
    pub fn astray(&self) -> Option<Astray> {
        held().iter_mut().find(|h| h.id == self.id && h.live())?.astray(&self.named)
    }
}

impl Hold {
    /// [`Hold::astray`] for one that cannot have the hold itself.
    pub fn watch(&self) -> Watch {
        Watch { id: self.id.clone(), named: self.named.clone() }
    }

    /// The session may write to the file.
    pub fn may_write(&self) {
        if let Some(h) = held().iter_mut().find(|h| h.id == self.id && h.live())
            && !self.writer.replace(true)
        {
            h.writers += 1;
            h.written = true;
        }
    }

    /// The session writes no more, and has no transaction open. Whether it was the last one that
    /// may write and rows wait in the `-wal` file of the file in its place: then it is this
    /// session's to move them into the file, as one that only reads cannot.
    pub fn last_to_write(&self) -> bool {
        let mut all = held();
        let Some(h) = all.iter_mut().find(|h| h.id == self.id && h.live()) else { return false };
        if !self.writer.replace(false) {
            return false;
        }
        h.writers -= 1;
        h.note();
        h.writers == 0 && h.holds("-wal") && h.astray(&self.named).is_none()
    }
}

/// Looks whether a session's file is in its place, as long as the session has it.
pub struct Watch {
    id: Id,
    named: PathBuf,
}

impl Watch {
    pub fn in_place(&self) -> bool {
        held().iter_mut().find(|h| h.id == self.id && h.live()).is_none_or(|h| h.astray(&self.named).is_none())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.last_to_write();
        let mut all = held();
        let Some(i) = all.iter().position(|h| h.id == self.id && h.live()) else { return };
        all[i].sessions -= 1;
        if all[i].live() {
            return;
        }
        // What was kept is closed here, before another session can take the file.
        #[cfg(unix)]
        all[i].kept.clear();
        // A `-wal` file with rows is remembered in its place too: another file may come there.
        let away = all[i].elsewhere(&all[i].path).is_some();
        if all[i].beside(away).is_empty() {
            all.swap_remove(i);
        }
    }
}

/// The file is a SQLite database that a session of this process has open, or its `-shm` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsHeld {
    /// The database, links resolved.
    pub database: PathBuf,
}

impl std::fmt::Display for IsHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the file is a SQLite database that is open in datarig")
    }
}

impl std::error::Error for IsHeld {}

/// `e` is a refusal of this module.
pub fn is_held(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<IsHeld>())
}

/// Refuses to replace the file at `path`: a database that a session has open, or one of the files
/// SQLite keeps beside it. In a `-wal` are saved rows that are not in the database yet, and in a
/// `-journal` what undoes an open transaction.
pub fn check_replace(path: &Path) -> Result<(), IsHeld> {
    find(path, |h, id| h.is(id) || h.is_beside(&["-wal", "-journal"], id))
}

/// Refuses to open `path` when a session has the file open. One that cannot be looked at is not held as
/// far as anybody can tell: what is done next with it says what is wrong.
pub fn check(path: &Path) -> Result<(), IsHeld> {
    find(path, Held::is)
}

fn find(path: &Path, is: impl Fn(&Held, &Id) -> bool) -> Result<(), IsHeld> {
    let all = held();
    // Nothing is looked up for the many who have no SQLite file open.
    if all.is_empty() {
        return Ok(());
    }
    let Ok(id) = Id::of(path) else { return Ok(()) };
    match all.iter().find(|h| h.live() && is(h, &id)) {
        Some(h) => Err(IsHeld { database: h.path.clone() }),
        None => Ok(()),
    }
}

/// A file that sessions opened by `path` and still have open, when the path leads elsewhere now
/// ([`Hold::astray`]).
pub fn astray(path: &Path) -> Option<Astray> {
    held().iter_mut().filter(|h| h.live() && h.named.iter().any(|n| n == path)).find_map(|h| h.astray(path))
}

/// Files of another database that lie beside the one at `path`: one that a session had open there
/// before, whether it still has or not. The library would take them for the new file's, and write
/// the old rows over it. Known for as long as the program runs, or until they are gone. Only what a
/// session here saw counts: files that a program left beside its own database as it was killed are
/// the library's to repair, and no reason to keep the database shut.
///
/// An error: it cannot be told now, and nothing may be opened there.
pub fn left_beside(path: &Path) -> io::Result<Option<Astray>> {
    let real = real_path(path)?;
    let mut all = held();
    all.retain(|h| h.live() || !h.beside(true).is_empty());
    if all.is_empty() {
        return Ok(None);
    }
    let id = Id::of(&real)?;
    // The library finds them by the name of the database. That may be written in another case than the old
    // one's, where the file system does not tell them apart.
    let theirs = |h: &Held, end: &&str| same_file(&with(&h.path, end), &with(&real, end));
    let there = |h: &&Held| h.path == real || ENDS.iter().any(|end| theirs(h, end));
    Ok(all.iter().filter(there).find_map(|h| {
        let at = match h.is_at(&real, &id) {
            false => At::Another,
            true if h.changed() => At::Changed,
            true => return None,
        };
        let beside = h.beside(true);
        (!beside.is_empty()).then(|| Astray { path: path.display().to_string(), at, beside })
    }))
}

/// Whether a session still has the file open that it opened by `path`.
pub fn is_open(path: &Path) -> bool {
    held().iter().any(|h| h.live() && h.named.iter().any(|n| n == path))
}

/// What sessions left beside `path`, or beside every path they opened: files of the library's that
/// hold rows which are not in the database file. In its place too, when one of them could write:
/// what another program has there of its own is not said for a profile that only reads.
pub fn left(path: Option<&Path>) -> Vec<Astray> {
    let mut all = held();
    let asked = |h: &&mut Held| path.is_none_or(|p| h.named.iter().any(|n| n == p));
    all.iter_mut().filter(asked).filter_map(Held::left).collect()
}

/// Opens the user's file at `path` for reading.
pub fn open(path: &Path) -> io::Result<UserFile> {
    check(path).map_err(io::Error::other)?;
    let file = UserFile(Some(File::open(path)?));
    // A session may have taken it meanwhile: then it is not read, and dropped as below.
    check(path).map_err(io::Error::other)?;
    Ok(file)
}

/// Reads the whole of the user's file at `path` as UTF-8 text.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    io::Read::read_to_string(&mut &*open(path)?, &mut text)?;
    Ok(text)
}

/// Reads the whole of the user's file at `path`.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut &*open(path)?, &mut bytes)?;
    Ok(bytes)
}

/// A file of the user's, open for reading. Closed as it goes, unless a session has it open by
/// then.
#[derive(Debug)]
pub struct UserFile(Option<File>);

impl Deref for UserFile {
    type Target = File;

    fn deref(&self) -> &File {
        self.0.as_ref().expect("taken only as it goes")
    }
}

impl io::Read for &UserFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&***self).read(buf)
    }
}

impl io::Seek for &UserFile {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        (&***self).seek(to)
    }
}

/// Where locks belong to a handle, closing another one drops none: the file is simply closed.
#[cfg(unix)]
impl Drop for UserFile {
    fn drop(&mut self) {
        let Some(file) = self.0.take() else { return };
        // Closed with the list locked, so no session connects between the look and the close.
        let mut all = held();
        // One that cannot be looked at is kept too, when a session is there it may belong to.
        let id = file.metadata().map(|m| Id::from_meta(&m));
        if let Some(h) = all.iter_mut().filter(|h| h.live()).find(|h| id.as_ref().map_or(true, |id| h.is(id))) {
            h.kept.push(file);
            return;
        }
        drop(file);
        drop(all);
    }
}

#[cfg(test)]
mod tests;
