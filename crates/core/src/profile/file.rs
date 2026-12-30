//! The database file a profile of a file engine (SQLite) names: what can be said of its path
//! before anything is opened, so the profile form refuses it with a reason and the driver
//! refuses it again before it opens anything.

use std::path::Path;
use std::{fmt, io};

/// The longest path, in bytes, SQLite opens on Unix: its Unix file layer takes 512 bytes, and a
/// database's rollback journal is named after it with `-journal` (8 bytes) added. The driver
/// checks it again on the path with its links resolved (the length SQLite sees).
pub const MAX_PATH_BYTES: usize = 504;

/// Why a database file's path is refused before it is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathProblem {
    /// No path written.
    Empty,
    /// Starts with `file:` (any case): SQLite would read it as a URI name, whose `mode=` and
    /// `vfs=` would override the profile.
    Uri,
    /// Not absolute: relative to a current directory the app does not own (also `~/`, which is
    /// not expanded; on Windows `C:x` and `\x`).
    Relative,
    /// Longer than [`MAX_PATH_BYTES`] (Unix): SQLite cannot open it.
    TooLong,
}

/// Why a database file was not opened: its path as written ([`PathProblem`]), or what is
/// (not) there. The words are for logs and tests; the app words each kind itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No path at all.
    Empty,
    /// Not valid UTF-8 (SQLite takes names as UTF-8).
    NotUtf8,
    /// Starts with `file:`, which SQLite reads as a URI name.
    Uri,
    /// Relative to a current directory the app does not own (on Windows also `C:x` and `\x`).
    Relative,
    /// Longer than SQLite opens on Unix ([`MAX_PATH_BYTES`]), as written or with its links
    /// resolved.
    TooLong,
    /// Nothing at that path: a file is never created.
    NotFound,
    /// A directory or another kind of file.
    NotAFile,
    /// Its metadata could not be read (permissions, a broken link, ...).
    Unreadable(io::ErrorKind),
    /// It was replaced each time it was looked up.
    Replaced,
}

impl From<PathProblem> for Refused {
    fn from(p: PathProblem) -> Self {
        match p {
            PathProblem::Empty => Refused::Empty,
            PathProblem::Uri => Refused::Uri,
            PathProblem::Relative => Refused::Relative,
            PathProblem::TooLong => Refused::TooLong,
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("no file named"),
            Self::NotUtf8 => f.write_str("the path is not valid UTF-8"),
            Self::Uri => f.write_str("a file: URI name, not a path"),
            Self::Relative => f.write_str("the path is not absolute"),
            Self::TooLong => write!(f, "the path is longer than SQLite opens ({MAX_PATH_BYTES} bytes)"),
            Self::NotFound => f.write_str("no file at that path"),
            Self::NotAFile => f.write_str("not a regular file"),
            Self::Unreadable(_) => f.write_str("the file cannot be read"),
            Self::Replaced => f.write_str("another program was replacing the file"),
        }
    }
}

impl std::error::Error for Refused {}

/// What is wrong with `path` as written (`None`: nothing seen yet; whether a file is there is
/// for the driver to say). Blanks around it are part of it: the caller trims what it trims.
pub fn path_problem(path: &str) -> Option<PathProblem> {
    if path.is_empty() {
        return Some(PathProblem::Empty);
    }
    if path.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")) {
        return Some(PathProblem::Uri);
    }
    if !Path::new(path).is_absolute() {
        return Some(PathProblem::Relative);
    }
    if too_long(path.len()) {
        return Some(PathProblem::TooLong);
    }
    None
}

/// Whether a path of `bytes` bytes is too long for SQLite to open here (Unix only: Windows
/// takes long paths).
pub fn too_long(bytes: usize) -> bool {
    cfg!(unix) && bytes > MAX_PATH_BYTES
}

#[cfg(test)]
mod tests;
