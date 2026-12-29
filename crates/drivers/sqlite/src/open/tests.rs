use super::*;

/// A scratch directory of the test's own under the system's temporary directory.
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-sqlite-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A database file with one table `t(x)` holding one row.
fn db_file(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (1);").unwrap();
    path
}

fn rows(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap()
}

fn refused(r: rusqlite::Result<usize>) -> String {
    match r {
        Ok(n) => panic!("expected a refusal, the statement ran ({n} rows)"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_missing_file_is_refused_and_never_created() {
    let dir = temp_dir("missing");
    let path = dir.join("absent.sqlite");
    assert_eq!(file_of(&path), Err(PathRefused::NotFound));
    assert!(!path.exists());
    // Past the path check too: the open flags never create a file.
    let unchecked = DbFile { path: path.clone() };
    for access in [Access::ReadOnly, Access::ReadWrite] {
        assert!(open(&unchecked, access, Duration::ZERO).is_err());
        assert!(!path.exists(), "{access:?} created the file");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn relative_empty_and_uri_names_are_refused() {
    assert_eq!(file_of(Path::new("")), Err(PathRefused::Empty));
    assert_eq!(file_of(Path::new("data.sqlite")), Err(PathRefused::Relative));
    assert_eq!(file_of(Path::new("./data.sqlite")), Err(PathRefused::Relative));
    assert_eq!(file_of(Path::new("../data.sqlite")), Err(PathRefused::Relative));
    for uri in ["file:data.sqlite", "file:/tmp/data.sqlite?mode=rwc", "FILE:///tmp/x", "file::memory:"] {
        assert_eq!(file_of(Path::new(uri)), Err(PathRefused::Uri), "{uri}");
    }
}

#[test]
fn a_directory_is_refused() {
    let dir = temp_dir("dir");
    assert_eq!(file_of(&dir), Err(PathRefused::NotAFile));
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_name_that_is_not_utf8_is_refused() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    let path = Path::new(OsStr::from_bytes(b"/tmp/datarig-\xff.sqlite"));
    assert_eq!(file_of(path), Err(PathRefused::NotUtf8));
}

#[cfg(windows)]
#[test]
fn windows_paths_need_a_drive_and_a_root() {
    // Relative to the current directory of a drive, or to the current drive's root.
    assert_eq!(file_of(Path::new(r"C:data.sqlite")), Err(PathRefused::Relative));
    assert_eq!(file_of(Path::new(r"\data.sqlite")), Err(PathRefused::Relative));
    // The temporary directory is a drive path (C:\...): it opens.
    let dir = temp_dir("drive");
    let path = db_file(&dir, "d.sqlite");
    assert!(path.to_str().unwrap().as_bytes()[1] == b':', "{}", path.display());
    let conn = open(&file_of(&path).unwrap(), Access::ReadOnly, Duration::ZERO).unwrap();
    assert_eq!(rows(&conn), 1);
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_is_not_a_database_fails_at_open() {
    let dir = temp_dir("notdb");
    let path = dir.join("notes.txt");
    let text = b"this is not a database file, it is long enough to be read as a header";
    fs::write(&path, text).unwrap();
    let file = file_of(&path).unwrap();
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let err = open(&file, access, Duration::ZERO).expect_err("refused at open");
        assert!(err.to_string().contains("not a database"), "{err}");
    }
    assert_eq!(fs::read(&path).unwrap(), text, "left as it was");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_only_refuses_writes_even_after_query_only_is_turned_off() {
    let dir = temp_dir("ro");
    let path = db_file(&dir, "ro.sqlite");
    let before = fs::read(&path).unwrap();
    let conn = open(&file_of(&path).unwrap(), Access::ReadOnly, Duration::ZERO).unwrap();
    let check = read_only_check(&conn).unwrap();
    assert_eq!(check, ReadOnlyCheck { file: true, query_only: true });
    assert!(check.is_read_only());
    // The authorizer refuses the setter in both forms.
    for off in ["PRAGMA query_only = 0", "PRAGMA query_only(0)", "PRAGMA main.query_only = false"] {
        let err = conn.execute_batch(off).unwrap_err().to_string();
        assert!(err.contains("not authorized"), "{off}: {err}");
    }
    assert!(read_only_check(&conn).unwrap().query_only);
    // Reading it is allowed.
    let q: i64 = conn.query_row("PRAGMA query_only", [], |r| r.get(0)).unwrap();
    assert_eq!(q, 1);
    for write in ["INSERT INTO t VALUES (2)", "DELETE FROM t", "CREATE TABLE u(y)", "DROP TABLE t"] {
        let err = refused(conn.execute(write, []));
        assert!(err.contains("readonly") || err.contains("read-only") || err.contains("query_only"), "{write}: {err}");
    }
    assert_eq!(rows(&conn), 1);
    drop(conn);
    assert_eq!(fs::read(&path).unwrap(), before, "the file's bytes are unchanged");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_write_writes_and_is_not_read_only() {
    let dir = temp_dir("rw");
    let path = db_file(&dir, "rw.sqlite");
    let conn = open(&file_of(&path).unwrap(), Access::ReadWrite, Duration::ZERO).unwrap();
    assert_eq!(read_only_check(&conn).unwrap(), ReadOnlyCheck { file: false, query_only: false });
    conn.execute("INSERT INTO t VALUES (2)", []).unwrap();
    assert_eq!(rows(&conn), 2);
    // query_only cannot be turned on by a statement either: it is datarig's to set.
    let err = conn.execute_batch("PRAGMA query_only = 1").unwrap_err().to_string();
    assert!(err.contains("not authorized"), "{err}");
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn attach_and_detach_are_refused_in_both_modes() {
    let dir = temp_dir("attach");
    let path = db_file(&dir, "main.sqlite");
    let other = db_file(&dir, "other.sqlite");
    let target = dir.join("created.sqlite");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let conn = open(&file_of(&path).unwrap(), access, Duration::ZERO).unwrap();
        for sql in [
            format!("ATTACH DATABASE '{}' AS o", other.display()),
            format!("ATTACH '{}' AS c", target.display()),
            "ATTACH ':memory:' AS m".to_owned(),
            "ATTACH '' AS e".to_owned(),
            // A name that is an expression.
            format!("ATTACH '{}' || '' AS x", other.display()),
            "DETACH DATABASE temp".to_owned(),
        ] {
            let err = conn.execute_batch(&sql).unwrap_err().to_string();
            assert!(err.contains("not authorized"), "{access:?} {sql}: {err}");
        }
        // And past the authorizer: no database may be attached at all.
        assert_eq!(conn.limit(Limit::SQLITE_LIMIT_ATTACHED).unwrap(), 0);
        let names: i64 = conn.query_row("SELECT count(*) FROM pragma_database_list", [], |r| r.get(0)).unwrap();
        assert_eq!(names, 1, "{access:?}: only main");
    }
    assert!(!target.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn vacuum_into_is_refused() {
    let dir = temp_dir("vacuum");
    let path = db_file(&dir, "v.sqlite");
    let target = dir.join("copy.sqlite");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let conn = open(&file_of(&path).unwrap(), access, Duration::ZERO).unwrap();
        let sql = format!("VACUUM INTO '{}'", target.display());
        let err = conn.execute_batch(&sql).unwrap_err().to_string();
        // VACUUM INTO attaches its target: the authorizer refuses that ATTACH as it runs.
        assert!(err.contains("authorization denied"), "{access:?}: {err}");
    }
    assert!(!target.exists());
    let _ = fs::remove_dir_all(&dir);
}

/// The app refuses the same pragmas before it sends them.
#[test]
fn the_pragmas_that_name_a_place_are_those_the_app_refuses() {
    use datarig_core::sql::risk::sqlite::{PRAGMAS, other_file};
    let names = PRAGMAS.lines().map(|l| l.split(' ').next().unwrap());
    let refused: Vec<&str> = names.filter(|n| other_file(&format!("PRAGMA {n} = 'x'"))).collect();
    assert_eq!(refused, NAMES_A_PLACE);
}

/// `temp_store_directory` and `data_store_directory` are the library's own, so every session's;
/// `lock_proxy_file` makes the file it names and one beside the database. They act as the
/// statement is prepared, so an `EXPLAIN` of one does too (#1194).
#[test]
fn a_pragma_that_names_another_folder_or_file_is_refused_in_both_modes() {
    let dir = temp_dir("folders");
    let path = db_file(&dir, "main.sqlite");
    let aside = dir.join("aside");
    fs::create_dir_all(&aside).unwrap();
    let folder = aside.to_str().unwrap().replace('\'', "''");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let conn = open(&file_of(&path).unwrap(), access, Duration::ZERO).unwrap();
        for name in ["temp_store_directory", "data_store_directory", "lock_proxy_file"] {
            for sql in [
                format!("PRAGMA {name} = '{folder}/x'"),
                format!("PRAGMA {name} = '{folder}'"),
                format!("PRAGMA main.{}('{folder}')", name.to_uppercase()),
                format!("EXPLAIN PRAGMA \"{name}\" = '{folder}'"),
                // Back to the library's own choice: a setting of every session as well.
                format!("PRAGMA {name} = ''"),
            ] {
                let err = conn.execute_batch(&sql).expect_err(&sql).to_string();
                assert!(err.contains("not authorized"), "{access:?} {sql}: {err}");
            }
            // Read, it says that nothing is set.
            let mut stmt = conn.prepare(&format!("PRAGMA {name}")).unwrap();
            let set: Vec<Option<String>> = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            assert!(set.iter().flatten().all(|v| !v.contains("aside")), "{access:?} {name}: {set:?}");
        }
    }
    // Nothing was made in the folder, nor beside the file.
    assert_eq!(fs::read_dir(&aside).unwrap().count(), 0);
    let mut beside: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    beside.sort();
    assert_eq!(beside, ["aside", "main.sqlite"]);
    let _ = fs::remove_dir_all(&dir);
}

/// A heap limit is the library's own, so every session's of the program, and `count_changes` makes
/// each change return a row (#1223): neither is set, also as the statement is only prepared, and by
/// the function of the pragma's name. The app refuses the same ones before it sends them.
#[test]
fn a_pragma_no_session_may_set_is_refused_in_both_modes() {
    use datarig_core::sql::risk::sqlite::{PRAGMAS, refused_set};
    let names = PRAGMAS.lines().map(|l| l.split(' ').next().unwrap());
    let refused: Vec<&str> = names.filter(|n| refused_set(&format!("PRAGMA {n} = 'x'")).is_some()).collect();
    assert_eq!(refused, NOT_THE_SESSIONS);
    let dir = temp_dir("limits");
    let path = db_file(&dir, "l.sqlite");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let conn = open(&file_of(&path).unwrap(), access, Duration::ZERO).unwrap();
        for name in NOT_THE_SESSIONS {
            for sql in [
                format!("PRAGMA {name} = 100000000"),
                format!("PRAGMA main.{}(100000000)", name.to_uppercase()),
                format!("EXPLAIN PRAGMA \"{name}\" = 100000000"),
                format!("PRAGMA {name} = 0"),
            ] {
                let err = conn.execute_batch(&sql).expect_err(&sql).to_string();
                assert!(err.contains("not authorized"), "{access:?} {sql}: {err}");
            }
            let _ = conn.execute_batch(&format!("SELECT * FROM pragma_{name}(100000000)"));
            let set: i64 = conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0)).unwrap();
            assert_eq!(set, 0, "{access:?} {name}");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn load_extension_is_refused_in_both_modes() {
    let dir = temp_dir("ext");
    let path = db_file(&dir, "e.sqlite");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let conn = open(&file_of(&path).unwrap(), access, Duration::ZERO).unwrap();
        for sql in ["SELECT load_extension('x')", "SELECT LOAD_EXTENSION('x', 'init')"] {
            let err = conn.query_row(sql, [], |_| Ok(())).unwrap_err().to_string();
            assert!(err.contains("not authorized"), "{access:?} {sql}: {err}");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_connection_settings_are_set_explicitly() {
    let dir = temp_dir("settings");
    let path = db_file(&dir, "s.sqlite");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let conn = open(&file_of(&path).unwrap(), access, Duration::from_millis(250)).unwrap();
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1, "{access:?}");
        let trusted: i64 = conn.query_row("PRAGMA trusted_schema", [], |r| r.get(0)).unwrap();
        assert_eq!(trusted, 0, "{access:?}");
        assert!(conn.db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE).unwrap(), "{access:?}");
        let busy: i64 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(busy, 250, "{access:?}");
        // trusted_schema is datarig's to set, as query_only.
        let err = conn.execute_batch("PRAGMA trusted_schema = 1").unwrap_err().to_string();
        assert!(err.contains("not authorized"), "{access:?}: {err}");
        // Defensive: the schema cannot be written as a table.
        assert!(conn.execute_batch("PRAGMA writable_schema = ON; UPDATE sqlite_schema SET sql = ''").is_err());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_long_temporary_directory_opens() {
    // macOS gives each user a TMPDIR of about 50 bytes; CI runners and sandboxes nest deeper.
    // Windows paths stay under its 260 characters (MAX_PATH).
    let (segments, longer_than) = if cfg!(windows) { (2, 150) } else { (6, 300) };
    let dir = temp_dir("long");
    let mut deep = dir.clone();
    for i in 0..segments {
        deep.push(format!("a-rather-long-directory-name-number-{i}"));
    }
    fs::create_dir_all(&deep).unwrap();
    let path = db_file(&deep, "long name with spaces and ünïcödé.sqlite");
    assert!(path.as_os_str().len() > longer_than, "{}", path.display());
    let conn = open(&file_of(&path).unwrap(), Access::ReadOnly, Duration::ZERO).unwrap();
    assert_eq!(rows(&conn), 1);
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn query_marks_and_hashes_in_a_name_are_part_of_the_name() {
    // Without URI names, `?` and `#` are ordinary characters of the file's name.
    let dir = temp_dir("marks");
    #[cfg(unix)]
    let name = "a?mode=rwc#b.sqlite";
    #[cfg(windows)]
    let name = "a#mode=rwc.sqlite";
    let path = db_file(&dir, name);
    let conn = open(&file_of(&path).unwrap(), Access::ReadOnly, Duration::ZERO).unwrap();
    assert_eq!(rows(&conn), 1);
    let entries = fs::read_dir(&dir).unwrap().count();
    assert_eq!(entries, 1, "no other file");
    drop(conn);
    let _ = fs::remove_dir_all(&dir);
}

/// A path `bytes` long (its links resolved) to a database file under `dir`, made of nested
/// directories.
#[cfg(unix)]
fn file_of_length(dir: &Path, bytes: usize) -> PathBuf {
    let mut deep = fs::canonicalize(dir).unwrap();
    let name = "f.db";
    while deep.as_os_str().len() + 1 + 100 + 1 + name.len() < bytes {
        deep.push("d".repeat(100));
    }
    let pad = bytes - deep.as_os_str().len() - 1 - name.len() - 1;
    deep.push("e".repeat(pad));
    fs::create_dir_all(&deep).unwrap();
    // Made where SQLite can write it, then moved there.
    let path = deep.join(name);
    fs::rename(db_file(dir, name), &path).unwrap();
    assert_eq!(path.as_os_str().len(), bytes);
    path
}

/// SQLite opens a path of 504 bytes at most on Unix (512, less its journal's `-journal`): one
/// byte more is refused with the reason before any open, also when only its links resolved make
/// it that long (#621).
#[cfg(unix)]
#[test]
fn a_path_longer_than_sqlite_opens_is_refused_with_its_reason() {
    use datarig_core::profile::file::MAX_PATH_BYTES;
    let dir = temp_dir("too-long");
    let longest = file_of_length(&dir, MAX_PATH_BYTES);
    let conn = open(&file_of(&longest).unwrap(), Access::ReadWrite, Duration::ZERO).unwrap();
    conn.execute_batch("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(rows(&conn), 2);
    drop(conn);
    let longer = file_of_length(&dir, MAX_PATH_BYTES + 1);
    assert_eq!(file_of(&longer), Err(PathRefused::TooLong));
    assert_eq!(PathRefused::TooLong.to_string(), "the path is longer than SQLite opens (504 bytes)");
    // The library itself cannot open it: the refusal is not stricter than it.
    assert!(open(&DbFile { path: longer.clone() }, Access::ReadOnly, Duration::ZERO).is_err());
    // Short as written, too long once its link is resolved.
    let link = dir.join("l");
    std::os::unix::fs::symlink(longer.parent().unwrap(), &link).unwrap();
    let short = link.join("f.db");
    assert!(short.as_os_str().len() < MAX_PATH_BYTES);
    assert_eq!(file_of(&short), Err(PathRefused::TooLong));
    let _ = fs::remove_dir_all(&dir);
}
