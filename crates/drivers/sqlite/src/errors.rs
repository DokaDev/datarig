//! The library's errors as the protocol's ([`DbError`]): its own message is shown as it is,
//! except where the app words the kind itself.

use datarig_core::driver::DbError;
use rusqlite::ErrorCode;

use crate::open::PathRefused;

/// A statement's failure. An interrupted statement is a cancel ([`DbError::Cancelled`]); a file
/// another connection holds locked past the session's wait is a lock wait timeout
/// ([`DbError::LockTimeout`]); anything else (a read-only file, a damaged one, one that is not
/// a database, a statement the library refuses) is the library's message.
pub(crate) fn db_error(e: rusqlite::Error) -> DbError {
    let code = match &e {
        rusqlite::Error::SqliteFailure(f, _) => Some(f.code),
        _ => None,
    };
    match code {
        Some(ErrorCode::OperationInterrupted) => DbError::Cancelled,
        Some(ErrorCode::DatabaseBusy) => DbError::LockTimeout(e.to_string()),
        _ => DbError::Server(e.to_string().into()),
    }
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
