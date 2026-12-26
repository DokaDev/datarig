//! The library's errors as the protocol's ([`DbError`]): its own message is shown as it is,
//! except where the app words the kind itself.

use datarig_core::driver::DbError;
use rusqlite::ErrorCode;

use crate::open::PathRefused;

/// A statement's failure. An interrupted statement is a cancel ([`DbError::Cancelled`]), also when the
/// library has only the words for it: it gives its general error when the interrupt comes while it makes a
/// function such as `pragma_table_xinfo` known to the connection. A file
/// another connection holds locked past the session's wait is a lock wait timeout
/// ([`DbError::LockTimeout`]); anything else (a read-only file, a damaged one, one that is not
/// a database, a statement the library refuses) is the library's message.
pub(crate) fn db_error(e: rusqlite::Error) -> DbError {
    let code = match &e {
        rusqlite::Error::SqliteFailure(f, _) => Some(f.code),
        _ => None,
    };
    let in_words = matches!(&e, rusqlite::Error::SqliteFailure(f, Some(text))
        if f.extended_code == rusqlite::ffi::SQLITE_ERROR && text == "interrupted");
    match code {
        _ if unfinished(&e) => DbError::UnfinishedTransaction,
        _ if changed(&e) => DbError::FileChanged,
        _ if wait_table(&e) => DbError::WaitTable,
        _ if in_words => DbError::Cancelled,
        Some(ErrorCode::OperationInterrupted) => DbError::Cancelled,
        Some(ErrorCode::DatabaseBusy) => DbError::LockTimeout(e.to_string()),
        _ => DbError::Server(e.to_string().into()),
    }
}

/// Whether `e` says that the file holds an unfinished transaction of a program that ended, which
/// this connection cannot undo as it is read-only.
pub(crate) fn unfinished(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
}

/// Whether `e` refuses a write as the file changed after the transaction's first read
/// (`SQLITE_BUSY_SNAPSHOT`, in WAL): at once, whatever the lock wait.
fn changed(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == rusqlite::ffi::SQLITE_BUSY_SNAPSHOT)
}

/// Whether `e` refuses the table that [`busy::prepare`](crate::busy::prepare) lets nobody read.
fn wait_table(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(_, Some(text)) if text == crate::busy::TABLE)
}

/// Whether a commit that failed with `e` and ended its transaction may have been kept: the error
/// came as the file was written (or is none of the known ones), so the library's word that the
/// transaction is over does not say how.
pub(crate) fn commit_undecided(e: &rusqlite::Error) -> bool {
    let code = match e {
        rusqlite::Error::SqliteFailure(f, _) => Some(f.code),
        _ => None,
    };
    !matches!(
        code,
        Some(
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::ConstraintViolation | ErrorCode::ReadOnly
        )
    )
}

/// The failure of what commits by itself or was the commit: one of the file (an I/O error) says
/// that the transaction is over and not whether it was kept, as it may come once the commit is
/// in the file. Any other as [`db_error`].
pub(crate) fn commit_error(e: rusqlite::Error) -> DbError {
    match e.sqlite_error_code() {
        Some(ErrorCode::SystemIoFailure) => DbError::WriteUnknown(e.to_string()),
        _ => db_error(e),
    }
}

/// Whether `e` is the library refusing to write: a file that may not be written, one that is not
/// at its path any more (which the library looks for only as it starts a rollback journal), and
/// what the authorizer refused, for that among others. The words do not tell which.
pub(crate) fn not_writable(e: &DbError) -> bool {
    const WORDS: [&str; 3] = ["attempt to write a readonly database", "not authorized", "authorization denied"];
    matches!(e, DbError::Server(m) if WORDS.contains(&m.text.as_str()))
}

/// Whether `e` is the library stopping a statement it was asked to interrupt.
pub(crate) fn interrupted(e: &DbError) -> bool {
    matches!(e, DbError::Cancelled)
}

/// A profile's path [`crate::open::file_of`] refused: the app says why, with the path.
pub(crate) fn path_refused(path: &str, why: &PathRefused) -> DbError {
    DbError::DatabaseFile { path: path.to_string(), refused: *why }
}

#[cfg(test)]
mod tests;
