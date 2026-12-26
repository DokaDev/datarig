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
//! that has no name any more: refused as well ([`check`]), on every system.
//!
//! Looking a file up (`metadata`, `canonicalize`, listing its folder) opens nothing.

use std::fs::{self, File};
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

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
        fs::canonicalize(path).map(Self)
    }
}

/// Whether paths `a` and `b` lead to the same file now.
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((Id::of(a), Id::of(b)), (Ok(a), Ok(b)) if a == b)
}

/// A file sessions have open.
struct Held {
    /// The file as it was when the session opened it, wherever its path leads now.
    id: Id,
    /// Its path, links resolved: SQLite keeps the `-shm` file beside that one.
    path: PathBuf,
    sessions: usize,
    /// Descriptors that would have dropped the locks had they been closed.
    #[cfg(unix)]
    kept: Vec<File>,
}

impl Held {
    /// Whether `id` is the file, or the `-shm` file beside it. Looked up now, as SQLite makes
    /// that one when it first needs it (a session may change the journal mode).
    fn is(&self, id: &Id) -> bool {
        let mut shm = self.path.clone().into_os_string();
        shm.push("-shm");
        self.id == *id || Id::of(Path::new(&shm)).is_ok_and(|s| s == *id)
    }
}

static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

fn held() -> MutexGuard<'static, Vec<Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session's hold on its database file: taken before SQLite opens it, dropped once SQLite
/// closed it.
#[derive(Debug)]
pub struct Hold(Id);

impl Hold {
    pub fn on(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path)?;
        let mut all = held();
        let id = Id::of(&path)?;
        match all.iter_mut().find(|h| h.id == id) {
            Some(h) => h.sessions += 1,
            None => all.push(Held {
                id: id.clone(),
                path,
                sessions: 1,
                #[cfg(unix)]
                kept: Vec::new(),
            }),
        }
        Ok(Self(id))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut all = held();
        let Some(i) = all.iter().position(|h| h.id == self.0) else { return };
        all[i].sessions -= 1;
        if all[i].sessions == 0 {
            // What was kept is closed here, before another session can take the file.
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

/// Refuses `path` when a session has the file open. One that cannot be looked at is not held as
/// far as anybody can tell: what is done next with it says what is wrong.
pub fn check(path: &Path) -> Result<(), IsHeld> {
    let all = held();
    // Nothing is looked up for the many who have no SQLite file open.
    if all.is_empty() {
        return Ok(());
    }
    let Ok(id) = Id::of(path) else { return Ok(()) };
    match all.iter().find(|h| h.is(&id)) {
        Some(h) => Err(IsHeld { database: h.path.clone() }),
        None => Ok(()),
    }
}

/// Opens the user's file at `path` for reading.
pub fn open(path: &Path) -> io::Result<UserFile> {
    check(path).map_err(io::Error::other)?;
    let file = UserFile(Some(File::open(path)?));
    // A session may have taken it meanwhile: then it is not read, and dropped as below.
    check(path).map_err(io::Error::other)?;
    Ok(file)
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
        if let Some(h) = all.iter_mut().find(|h| id.as_ref().map_or(true, |id| h.is(id))) {
            h.kept.push(file);
            return;
        }
        drop(file);
        drop(all);
    }
}

#[cfg(test)]
mod tests;
