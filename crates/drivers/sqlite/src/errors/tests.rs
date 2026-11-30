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
fn a_refused_path_is_a_setting_that_cannot_be_used() {
    let DbError::Settings(f) = path_refused(&PathRefused::NotFound) else { panic!() };
    assert_eq!((f.kind, f.detail.as_str()), (FaultKind::Io(io::ErrorKind::NotFound), "no file at that path"));
    let DbError::Settings(f) = path_refused(&PathRefused::Relative) else { panic!() };
    assert_eq!((f.kind, f.detail.as_str()), (FaultKind::Other, "the path is not absolute"));
}
