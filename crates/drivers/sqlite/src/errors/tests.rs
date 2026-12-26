use super::*;
use rusqlite::ffi;

fn failure(code: i32, text: &str) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some(text.to_string()))
}

#[test]
fn an_interrupt_is_a_cancel_and_a_busy_file_a_lock_wait() {
    assert_eq!(db_error(failure(ffi::SQLITE_INTERRUPT, "interrupted")), DbError::Cancelled);
    assert!(interrupted(&db_error(failure(ffi::SQLITE_INTERRUPT, "interrupted"))));
    assert_eq!(
        db_error(failure(ffi::SQLITE_BUSY, "database is locked")),
        DbError::LockTimeout("database is locked".into())
    );
}

/// The words of an interrupt with the general code: what a cancel gives that comes while the library makes
/// `pragma_table_xinfo` known to the connection. The words of others are not taken for it.
#[test]
fn an_interrupt_without_its_code_is_a_cancel_too() {
    assert_eq!(db_error(failure(ffi::SQLITE_ERROR, "interrupted")), DbError::Cancelled);
    for (code, text) in
        [(ffi::SQLITE_CONSTRAINT_TRIGGER, "interrupted"), (ffi::SQLITE_ERROR, "no such table: interrupted")]
    {
        assert_eq!(db_error(failure(code, text)), DbError::Server(text.into()), "{code}");
    }
}

#[test]
fn the_rest_is_the_librarys_message() {
    for (code, text) in [
        (ffi::SQLITE_READONLY, "attempt to write a readonly database"),
        (ffi::SQLITE_CORRUPT, "database disk image is malformed"),
        (ffi::SQLITE_NOTADB, "file is not a database"),
        (ffi::SQLITE_ERROR, "no such table: t"),
    ] {
        assert_eq!(db_error(failure(code, text)), DbError::Server(text.into()), "{code}");
    }
}

#[test]
fn a_refused_path_is_said_with_the_path() {
    assert_eq!(
        path_refused("/data/absent.db", &PathRefused::NotFound),
        DbError::DatabaseFile { path: "/data/absent.db".into(), refused: PathRefused::NotFound }
    );
}

/// An error of the file as something was committed does not say whether it was kept; any other
/// does.
#[test]
fn a_commit_that_failed_in_the_file_is_not_known() {
    use rusqlite::ffi::{SQLITE_CONSTRAINT, SQLITE_IOERR_UNLOCK, SQLITE_IOERR_WRITE};
    let fail =
        |code| commit_error(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some("words".into())));
    for code in [SQLITE_IOERR_WRITE, SQLITE_IOERR_UNLOCK] {
        assert!(matches!(fail(code), DbError::WriteUnknown(s) if s == "words"));
    }
    assert!(matches!(fail(SQLITE_CONSTRAINT), DbError::Server(_)));
}
