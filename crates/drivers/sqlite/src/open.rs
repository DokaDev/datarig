//! Opening a SQLite file safely.
//!
//! [`file_of`] checks the path a profile names; [`open`] opens it with flags that never create a
//! file and never read the name as a URI, then sets the connection up before any statement of
//! the user's runs:
//!
//! * `DEFENSIVE` on (no writing the schema as a table, no `PRAGMA writable_schema` corruption),
//!   `TRUSTED_SCHEMA` off (functions and virtual tables in views and triggers of the file are
//!   only the innocuous ones), `foreign_keys` on (set here, not left to the build's default).
//! * The busy timeout the caller gives (zero: a locked file fails at once).
//! * Read-only: `query_only` on, on a file opened read-only.
//! * The authorizer: `ATTACH`, `DETACH`, the `load_extension` function, and setting `query_only`
//!   or `trusted_schema`, are refused (`not authorized`), whatever the mode.
//! * No database may be attached (`SQLITE_LIMIT_ATTACHED` 0), behind the authorizer.
//!
//! Extension loading stays off: rusqlite is built without its `load_extension` feature (no
//! `sqlite3_enable_load_extension`), SQLite keeps it off on a new connection, and the authorizer
//! refuses the SQL function as well.

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fmt, fs, io};

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::{Connection, MAIN_DB, OpenFlags};

/// A path [`file_of`] accepted: absolute, UTF-8, not a URI name, an existing regular file (or a
/// link to one) when it was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbFile {
    path: PathBuf,
}

impl DbFile {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why [`file_of`] refused a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathRefused {
    /// No path at all.
    Empty,
    /// Not valid UTF-8 (SQLite takes names as UTF-8).
    NotUtf8,
    /// Starts with `file:`, which the bundled build reads as a URI (its `mode=`, `vfs=` and
    /// `immutable=` would override the profile).
    Uri,
    /// Relative to a current directory the app does not own (on Windows also `C:x` and `\x`).
    Relative,
    /// Nothing at that path: a file is never created.
    NotFound,
    /// A directory or another kind of file.
    NotAFile,
    /// Its metadata could not be read (permissions, a broken link, ...).
    Unreadable(io::ErrorKind),
}

impl fmt::Display for PathRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "no file named",
            Self::NotUtf8 => "the path is not valid UTF-8",
            Self::Uri => "a file: URI name, not a path",
            Self::Relative => "the path is not absolute",
            Self::NotFound => "no file at that path",
            Self::NotAFile => "not a regular file",
            Self::Unreadable(_) => "the file cannot be read",
        })
    }
}

impl std::error::Error for PathRefused {}

/// Checks the path of a SQLite profile: see [`PathRefused`] for each refusal.
pub fn file_of(path: &Path) -> Result<DbFile, PathRefused> {
    if path.as_os_str().is_empty() {
        return Err(PathRefused::Empty);
    }
    let Some(text) = path.to_str() else {
        return Err(PathRefused::NotUtf8);
    };
    // SQLite only reads a name as a URI when it starts with `file:` in lower case; any case is
    // refused here, as no real path starts so.
    if text.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")) {
        return Err(PathRefused::Uri);
    }
    if !path.is_absolute() {
        return Err(PathRefused::Relative);
    }
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(DbFile { path: path.to_owned() }),
        Ok(_) => Err(PathRefused::NotAFile),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(PathRefused::NotFound),
        Err(e) => Err(PathRefused::Unreadable(e.kind())),
    }
}

/// How a file is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// Opens `file` as the module documentation says. The first read of `sqlite_schema` is made
/// here, so a file that is not a database (or is encrypted) fails at open, not at the first
/// statement.
pub fn open(file: &DbFile, access: Access, busy: Duration) -> rusqlite::Result<Connection> {
    // Neither SQLITE_OPEN_CREATE nor SQLITE_OPEN_URI (rusqlite's defaults have both).
    let flags = match access {
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
        Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE,
    } | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(file.path(), flags)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    conn.busy_timeout(busy)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if access == Access::ReadOnly {
        conn.pragma_update(None, "query_only", true)?;
    }
    conn.authorizer(Some(authorize))?;
    conn.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
    Ok(conn)
}

/// The pragmas only [`open`] sets: a statement may read them, never set them.
const SET_AT_OPEN: [&str; 2] = ["query_only", "trusted_schema"];

fn authorize(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        AuthAction::Function { function_name } if function_name.eq_ignore_ascii_case("load_extension") => {
            Authorization::Deny
        }
        AuthAction::Pragma { pragma_name, pragma_value: Some(_) }
            if SET_AT_OPEN.iter().any(|p| p.eq_ignore_ascii_case(pragma_name)) =>
        {
            Authorization::Deny
        }
        _ => Authorization::Allow,
    }
}

/// What a connection says about being read-only, read back after [`open`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOnlyCheck {
    /// The main database was opened read-only (`sqlite3_db_readonly`). A file the OS lets no one
    /// write is read-only here even when opened read-write.
    pub file: bool,
    /// `PRAGMA query_only` is on.
    pub query_only: bool,
}

impl ReadOnlyCheck {
    /// Read-only on both counts: the proof a read-only profile needs.
    pub fn is_read_only(self) -> bool {
        self.file && self.query_only
    }
}

pub fn read_only_check(conn: &Connection) -> rusqlite::Result<ReadOnlyCheck> {
    Ok(ReadOnlyCheck {
        file: conn.is_readonly(MAIN_DB)?,
        query_only: conn.pragma_query_value(None, "query_only", |r| r.get(0))?,
    })
}

#[cfg(test)]
mod tests;
