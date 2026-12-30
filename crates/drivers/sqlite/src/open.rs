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
//!   or `trusted_schema`, are refused (`not authorized`), whatever the mode. So is setting a
//!   pragma that names a folder or a file ([`NAMES_A_PLACE`]), or one that is not the session's
//!   alone or would break its answers ([`NOT_THE_SESSIONS`]).
//! * No database may be attached (`SQLITE_LIMIT_ATTACHED` 0), behind the authorizer.
//!
//! One statement needs an attached database: `VACUUM` builds the new file in an unnamed
//! temporary one, which the library attaches itself. [`Barrier::vacuum`] lets that one through
//! while a plain `VACUUM` runs, and nothing else.
//!
//! Extension loading stays off: rusqlite is built without its `load_extension` feature (no
//! `sqlite3_enable_load_extension`), SQLite keeps it off on a new connection, and the authorizer
//! refuses the SQL function as well.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{fs, io};

use datarig_core::fsutil::real_path;
use datarig_core::held::{Hold, Watch};
use datarig_core::profile::file;
use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::{Connection, MAIN_DB, OpenFlags, Statement, ffi};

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

/// Why [`file_of`] refused a path (the profile's words, shared with its form).
pub use datarig_core::profile::file::Refused as PathRefused;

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
    if file::too_long(text.len()) {
        return Err(PathRefused::TooLong);
    }
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(PathRefused::NotAFile),
        Err(e) => return Err(lookup_refused(&e)),
    }
    // SQLite opens the file by its links resolved: that path's length is the one it takes.
    if cfg!(unix) && fs::canonicalize(path).is_ok_and(|real| file::too_long(real.as_os_str().len())) {
        return Err(PathRefused::TooLong);
    }
    Ok(DbFile { path: path.to_owned() })
}

/// Why a file that could not be looked up is not opened.
pub(crate) fn lookup_refused(e: &io::Error) -> PathRefused {
    match e.kind() {
        io::ErrorKind::NotFound => PathRefused::NotFound,
        io::ErrorKind::ResourceBusy => PathRefused::Replaced,
        kind => PathRefused::Unreadable(kind),
    }
}

/// How a file is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// An open connection, its file held against being opened or replaced by the rest of the program
/// ([`datarig_core::held`]) until the library closed it.
#[derive(Debug)]
pub struct Opened {
    // Dropped in this order.
    conn: Connection,
    hold: Hold,
}

impl Opened {
    pub(crate) fn hold(&self) -> &Hold {
        &self.hold
    }
}

impl Deref for Opened {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl DerefMut for Opened {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// Opens `file` as the module documentation says. The first read of `sqlite_schema` is made
/// here, so a file that is not a database (or is encrypted) fails at open, not at the first
/// statement.
pub fn open(file: &DbFile, access: Access, busy: Duration) -> rusqlite::Result<Opened> {
    open_with(file, access, busy).map(|(conn, _)| conn)
}

/// [`open`], with what lets the connection's own `VACUUM` through ([`Barrier`]).
pub(crate) fn open_with(file: &DbFile, access: Access, busy: Duration) -> rusqlite::Result<(Opened, Barrier)> {
    // Neither SQLITE_OPEN_CREATE nor SQLITE_OPEN_URI (rusqlite's defaults have both).
    let flags = match access {
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
        Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE,
    } | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let hold = Hold::on(file.path()).map_err(|_| rusqlite::Error::InvalidPath(file.path().to_owned()))?;
    let mut conn = Opened { conn: Connection::open_with_flags(file.path(), flags)?, hold };
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    conn.busy_timeout(busy)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if access == Access::ReadOnly {
        conn.pragma_update(None, "query_only", true)?;
    }
    let barrier = Barrier::default();
    let (vacuum, file) = (barrier.0.clone(), conn.hold.watch());
    conn.authorizer(Some(move |ctx: AuthContext<'_>| authorize(&ctx, vacuum.load(Ordering::SeqCst), &file)))?;
    conn.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
    Ok((conn, barrier))
}

/// What keeps a connection to its own file: the authorizer reads here whether a plain `VACUUM`
/// runs now.
#[derive(Default)]
pub(crate) struct Barrier(Arc<AtomicBool>);

/// The barrier while `VACUUM` runs: up again as it goes, whatever became of the statement.
struct Lowered<'a>(&'a Connection, &'a AtomicBool);

impl Drop for Lowered<'_> {
    fn drop(&mut self) {
        self.1.store(false, Ordering::SeqCst);
        let _ = self.0.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
    }
}

impl Barrier {
    /// Runs `stmt`, a plain `VACUUM` of `conn` prepared already
    /// ([`plain_vacuum`](datarig_core::sql::risk::sqlite::plain_vacuum)): the only statement of
    /// the connection meanwhile. The library may attach its unnamed temporary database (`''`),
    /// one, and no other; before and after it, none.
    pub(crate) fn vacuum(&self, conn: &Connection, stmt: &mut Statement<'_>) -> rusqlite::Result<()> {
        let lowered = Lowered(conn, &self.0);
        conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 1)?;
        self.0.store(true, Ordering::SeqCst);
        let ran = stmt.execute([]).map(drop);
        drop(lowered);
        ran
    }
}

/// Whether another program left a transaction unfinished in `file` as it ended, by the library's
/// own word: a read-only connection, which changes nothing, is refused for that. Only asked when a
/// journal with something in it is beside the file. One a program still works with says that the
/// file is locked instead, and so it is not taken for one that was left.
pub(crate) fn holds_unfinished(file: &DbFile) -> bool {
    // The library keeps the journal beside the file the links lead to.
    let mut journal = real_path(file.path()).unwrap_or_else(|_| file.path().to_owned()).into_os_string();
    journal.push("-journal");
    fs::metadata(&journal).is_ok_and(|m| m.len() > 0)
        && open(file, Access::ReadOnly, Duration::ZERO).is_err_and(|e| crate::errors::unfinished(&e))
}

/// The pragmas only [`open`] sets: a statement may read them, never set them.
const SET_AT_OPEN: [&str; 2] = ["query_only", "trusted_schema"];

/// The pragmas that name a folder or a file the library then writes to: a statement may read them,
/// never set them. The two folders are the library's, so every session's of the process, and the
/// lock file (macOS only) takes the place of the locks other programs look at. The library takes
/// all three on a read-only connection too, and as the statement is prepared (an `EXPLAIN` sets
/// them).
const NAMES_A_PLACE: [&str; 3] = ["data_store_directory", "lock_proxy_file", "temp_store_directory"];

/// The pragmas that no session may set: `count_changes` makes each change return a row, which the
/// session does not expect of one it applies, and the heap limits are the library's, so every
/// session's of the process (past a hard one each of them fails with "out of memory").
const NOT_THE_SESSIONS: [&str; 3] = ["count_changes", "hard_heap_limit", "soft_heap_limit"];

/// `vacuum`: a plain `VACUUM` runs now ([`Barrier::vacuum`]). `file`: the connection's.
fn authorize(ctx: &AuthContext<'_>, vacuum: bool, file: &Watch) -> Authorization {
    if let Some(said) = crate::busy::authorize(&ctx.action) {
        return said;
    }
    match ctx.action {
        // It writes statistics, and a query runs it too (`SELECT * FROM pragma_optimize`), which the
        // library calls read-only: this is asked as the query runs it, however it is written.
        AuthAction::Pragma { pragma_name, .. } if pragma_name.eq_ignore_ascii_case("optimize") && !file.in_place() => {
            Authorization::Deny
        }
        AuthAction::Attach { filename: "" } if vacuum => Authorization::Allow,
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        // One whose name is an expression comes without it.
        AuthAction::Unknown { code: ffi::SQLITE_ATTACH | ffi::SQLITE_DETACH, .. } => Authorization::Deny,
        AuthAction::Function { function_name } if function_name.eq_ignore_ascii_case("load_extension") => {
            Authorization::Deny
        }
        AuthAction::Pragma { pragma_name, pragma_value: Some(_) }
            if SET_AT_OPEN
                .iter()
                .chain(&NAMES_A_PLACE)
                .chain(&NOT_THE_SESSIONS)
                .any(|p| p.eq_ignore_ascii_case(pragma_name)) =>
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
