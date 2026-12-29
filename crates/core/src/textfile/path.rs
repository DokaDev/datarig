//! Paths of files from disk: what the user types is expanded against the home folder and the
//! folder datarig was started from and kept absolute; it is shown with `~` for the home
//! folder; and a file is told apart by the file itself, not by how its path is spelt.

use std::fs;
use std::io;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf, is_separator};

/// The home folder by the app's environment lookup: `HOME`, else `USERPROFILE` (an empty one
/// is none).
pub fn home(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("HOME").or_else(|| env("USERPROFILE")).filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// `path` with a leading `~/` read as the home folder ([`home`]: `HOME`, else `USERPROFILE`, so
/// that every path datarig reads names the same folder by `~`); any other path, and `~/` with no
/// home folder known, as it is.
pub fn expand_home(path: &str, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    match (path.strip_prefix("~/"), home(env)) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// [`expand_home`] with the process's environment.
pub fn expand_home_here(path: &str) -> PathBuf {
    expand_home(path, |k| match k {
        "HOME" => std::env::var("HOME").ok(),
        "USERPROFILE" => std::env::var("USERPROFILE").ok(),
        _ => None,
    })
}

/// A command's argument (`:e`, `:w`) names a file on disk rather than a saved query: it starts
/// with `/`, `~`, `./` or `../`. On Windows also with a drive (`C:\`, `C:/`), with `\\` (a
/// share), `.\` or `..\`. A saved query's name never starts so.
pub fn is_path(arg: &str) -> bool {
    is_path_on(arg, cfg!(windows))
}

/// [`is_path`] by the rules of Windows (`windows`) or of the other systems.
fn is_path_on(arg: &str, windows: bool) -> bool {
    if ["/", "~", "./", "../"].iter().any(|p| arg.starts_with(p)) {
        return true;
    }
    let b = arg.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    windows && (drive || ["\\\\", ".\\", "..\\"].iter().any(|p| arg.starts_with(p)))
}

/// Why a typed path has no absolute form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unexpanded {
    /// Nothing was typed.
    Empty,
    /// `~` and no home folder known.
    NoHome,
    /// `~name`: another user's home folder, which datarig does not look up.
    OtherHome,
    /// A relative path and no folder datarig was started from known.
    NoLaunchFolder,
}

/// The absolute path of what the user typed: `~` and `~/...` from the home folder, an absolute
/// path as it is, anything else (`./`, `../`, a bare name) from `launch`, the folder datarig
/// was started from. `.` and `..` are resolved by name, as a shell does; nothing is looked at
/// on disk, so a link on the way stays in the path (a save writes through it).
pub fn expand(typed: &str, home: Option<&Path>, launch: Option<&Path>) -> Result<PathBuf, Unexpanded> {
    if typed.is_empty() {
        return Err(Unexpanded::Empty);
    }
    let absolute = |p: Option<&Path>| p.filter(|p| p.is_absolute()).map(Path::to_path_buf);
    let path = if let Some(rest) = typed.strip_prefix('~') {
        if rest.chars().next().is_some_and(|c| !is_separator(c)) {
            return Err(Unexpanded::OtherHome);
        }
        absolute(home).ok_or(Unexpanded::NoHome)?.join(rest.trim_start_matches(is_separator))
    } else if Path::new(typed).is_absolute() {
        PathBuf::from(typed)
    } else {
        absolute(launch).ok_or(Unexpanded::NoLaunchFolder)?.join(typed)
    };
    Ok(normal(&path))
}

/// `path` without its `.` parts, each `..` taking off the part before it (never past the
/// root).
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// `path` as shown: under the home folder as `~/...` (the home folder itself as `~`), else as
/// it is. A home folder that is a root (`/`) shortens nothing.
pub fn display(path: &Path, home: Option<&Path>) -> String {
    let rest = home.filter(|h| h.parent().is_some()).and_then(|h| path.strip_prefix(h).ok());
    match rest {
        Some(r) if r.as_os_str().is_empty() => "~".to_string(),
        Some(r) => format!("~{MAIN_SEPARATOR}{}", r.display()),
        None => path.display().to_string(),
    }
}

/// What tells one file from another, however its path is spelt or reached (through a link,
/// or in another case on a file system that ignores case): the device and inode on Unix, the
/// final path the file system gives on Windows. One tab per file goes by it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileId(Id);

#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Id {
    dev: u64,
    ino: u64,
}

#[cfg(not(unix))]
type Id = PathBuf;

impl FileId {
    /// The file `path` names now, a link followed. Nothing there, or a file that cannot be
    /// looked at, is an error.
    pub fn of(path: &Path) -> io::Result<FileId> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = fs::metadata(path)?;
            Ok(FileId(Id { dev: m.dev(), ino: m.ino() }))
        }
        #[cfg(not(unix))]
        {
            Ok(FileId(crate::fsutil::real_path(path)?))
        }
    }
}

#[cfg(test)]
mod tests;
