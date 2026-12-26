//! What the bundled SQLite library is, pinned: its version, the options it is compiled with, and
//! the defaults those options give a new connection. A rusqlite update that changes any of them
//! fails here first, before the driver relies on the old answer.

use std::fs;
use std::path::PathBuf;

use rusqlite::{Connection, MAIN_DB, OpenFlags};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-sqlite-lib-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A connection with only the open flags given: none of `open`'s settings.
fn plain(tag: &str, flags: OpenFlags) -> (PathBuf, Connection) {
    let dir = temp_dir(tag);
    let path = dir.join("plain.sqlite");
    Connection::open(&path).unwrap().execute_batch("CREATE TABLE t(x)").unwrap();
    let conn = Connection::open_with_flags(&path, flags).unwrap();
    (dir, conn)
}

fn int(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn the_bundled_version() {
    assert_eq!(rusqlite::version(), "3.54.1");
}

/// The library reads a number an edit or an import writes as the double it is.
#[test]
fn a_number_is_read_as_the_double_it_is() {
    let conn = Connection::open_in_memory().unwrap();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for round in 0..20_000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let exponent = if round % 2 == 0 { 1 + (seed >> 52) % 2046 } else { 1023 + 40 + (seed >> 52) % 50 };
        let n = f64::from_bits((seed & 0x800f_ffff_ffff_ffff) | (exponent << 52));
        let read: f64 = conn.query_row(&format!("SELECT {n:e}"), [], |r| r.get(0)).unwrap();
        assert_eq!(read.to_bits(), n.to_bits(), "{n:e} was read as {read:e}");
    }
}

#[test]
fn the_compile_options() {
    let conn = Connection::open_in_memory().unwrap();
    let mut stmt = conn.prepare("PRAGMA compile_options").unwrap();
    let options: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        // The compiler, the mutex of the OS and the atomics it has differ by platform.
        .filter(|o: &String| !o.starts_with("COMPILER=") && !o.starts_with("MUTEX_") && !o.starts_with("ATOMIC_"))
        .collect();
    let expected = [
        "DEFAULT_AUTOVACUUM",
        "DEFAULT_CACHE_SIZE=-2000",
        "DEFAULT_FILE_FORMAT=4",
        // foreign_keys on in a new connection (the sqlite3 shell has it off).
        "DEFAULT_FOREIGN_KEYS",
        "DEFAULT_JOURNAL_SIZE_LIMIT=-1",
        "DEFAULT_MMAP_SIZE=0",
        "DEFAULT_PAGE_SIZE=4096",
        "DEFAULT_PCACHE_INITSZ=20",
        // Listed, but with its value 0: recursive_triggers stays off in a new connection.
        "DEFAULT_RECURSIVE_TRIGGERS",
        "DEFAULT_SECTOR_SIZE=4096",
        "DEFAULT_SYNCHRONOUS=2",
        "DEFAULT_WAL_AUTOCHECKPOINT=1000",
        "DEFAULT_WAL_SYNCHRONOUS=2",
        "DEFAULT_WORKER_THREADS=0",
        "DIRECT_OVERFLOW_READ",
        "ENABLE_API_ARMOR",
        "ENABLE_COLUMN_METADATA",
        "ENABLE_DBSTAT_VTAB",
        "ENABLE_FTS3",
        "ENABLE_FTS3_PARENTHESIS",
        "ENABLE_FTS5",
        // Built in, off on every new connection (load_extension_is_off_on_a_new_connection).
        "ENABLE_LOAD_EXTENSION",
        "ENABLE_RTREE",
        "ENABLE_STAT4",
        "HAVE_ISNAN",
        "MALLOC_SOFT_LIMIT=1024",
        "MAX_ATTACHED=10",
        "MAX_COLUMN=2000",
        "MAX_COMPOUND_SELECT=500",
        "MAX_DEFAULT_PAGE_SIZE=8192",
        "MAX_EXPR_DEPTH=1000",
        "MAX_FUNCTION_ARG=1000",
        "MAX_LENGTH=1000000000",
        "MAX_LIKE_PATTERN_LENGTH=50000",
        "MAX_MMAP_SIZE=0x7fff0000",
        "MAX_PAGE_COUNT=0xfffffffe",
        "MAX_PAGE_SIZE=65536",
        "MAX_SCHEMA=10000000",
        "MAX_SQL_LENGTH=1000000000",
        "MAX_TRIGGER_DEPTH=1000",
        "MAX_VARIABLE_NUMBER=32766",
        "MAX_VDBE_OP=250000000",
        "MAX_WORKER_THREADS=8",
        "SOUNDEX",
        "SYSTEM_MALLOC",
        "TEMP_STORE=1",
        "THREADSAFE=1",
        // `file:` names are URIs even without SQLITE_OPEN_URI (uri_names_need_no_open_flag).
        "USE_URI",
    ];
    assert_eq!(options, expected);
}

/// Every pragma of the library, by its own list, has a row in the app's: one without a row would be
/// asked about as unknown, whatever it does (`lock_proxy_file`, which only macOS has, was).
#[test]
fn every_pragma_of_the_library_is_known_to_the_app() {
    let (dir, conn) = plain("pragmas", OpenFlags::SQLITE_OPEN_READ_WRITE);
    let mut stmt = conn.prepare("SELECT name FROM pragma_pragma_list ORDER BY name").unwrap();
    let library: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert!(library.len() > 50, "{library:?}");
    let listed: Vec<&str> =
        datarig_core::sql::risk::sqlite::PRAGMAS.lines().map(|l| l.split(' ').next().unwrap()).collect();
    let missing: Vec<&String> = library.iter().filter(|p| !listed.contains(&p.as_str())).collect();
    assert!(missing.is_empty(), "{missing:?}");
    drop(stmt);
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_new_connection_has_foreign_keys_and_trusted_schema_on() {
    let (dir, conn) = plain("defaults", OpenFlags::SQLITE_OPEN_READ_WRITE);
    assert_eq!(int(&conn, "PRAGMA foreign_keys"), 1);
    assert_eq!(int(&conn, "PRAGMA recursive_triggers"), 0);
    assert_eq!(int(&conn, "PRAGMA trusted_schema"), 1);
    assert_eq!(int(&conn, "PRAGMA query_only"), 0);
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn load_extension_is_off_on_a_new_connection() {
    let (dir, conn) = plain("ext", OpenFlags::SQLITE_OPEN_READ_WRITE);
    let err = conn.query_row("SELECT load_extension('x')", [], |_| Ok(())).unwrap_err();
    assert!(err.to_string().contains("not authorized"), "{err}");
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn uri_names_need_no_open_flag() {
    let dir = temp_dir("uri");
    let path = dir.join("u.sqlite");
    Connection::open(&path).unwrap().execute_batch("CREATE TABLE t(x)").unwrap();
    // Without SQLITE_OPEN_URI the name is still read as a URI: `mode=ro` overrides READ_WRITE.
    // `file:///var/...` on Unix, `file:///C:/...` on Windows.
    let slashed = path.to_str().unwrap().replace('\\', "/");
    let name = format!("file://{}{slashed}?mode=ro", if slashed.starts_with('/') { "" } else { "/" });
    let conn = Connection::open_with_flags(&name, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    assert!(conn.is_readonly(MAIN_DB).unwrap());
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn query_only_refuses_create_temp_and_begin_immediate_but_not_begin() {
    for flags in [OpenFlags::SQLITE_OPEN_READ_WRITE, OpenFlags::SQLITE_OPEN_READ_ONLY] {
        let (dir, conn) = plain("query-only", flags);
        conn.execute_batch("PRAGMA query_only = 1").unwrap();
        for write in ["CREATE TEMP TABLE tt(y)", "BEGIN IMMEDIATE", "BEGIN EXCLUSIVE"] {
            let err = conn.execute_batch(write).unwrap_err();
            assert_eq!(err.sqlite_error_code(), Some(rusqlite::ErrorCode::ReadOnly), "{flags:?} {write}: {err}");
        }
        // A deferred transaction reads: it is allowed and holds nothing until a read.
        conn.execute_batch("BEGIN; COMMIT;").unwrap();
        // Without query_only a temporary table is written even on a read-only file.
        conn.execute_batch("PRAGMA query_only = 0; CREATE TEMP TABLE tt(y)").unwrap();
        drop(conn);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(unix)]
#[test]
fn a_path_over_512_bytes_cannot_be_opened() {
    // The unix VFS's longest path name (MAX_PATHNAME): a longer one fails, and nothing is made.
    let dir = temp_dir("long");
    let mut deep = dir.clone();
    while deep.as_os_str().len() < 520 {
        deep.push("x".repeat(60));
    }
    fs::create_dir_all(&deep).unwrap();
    let path = deep.join("l.sqlite");
    let err = Connection::open(&path).expect_err("refused");
    assert_eq!(err.sqlite_error_code(), Some(rusqlite::ErrorCode::CannotOpen), "{err}");
    assert!(!path.exists());
    let _ = fs::remove_dir_all(&dir);
}
