use super::name::*;
use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-scripts-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ── names ────────────────────────────────────────────────────────────────────

#[test]
fn names_get_the_language_extension_and_may_make_folders() {
    assert_eq!(parse_name("daily", SQL), Ok("daily.sql".into()));
    assert_eq!(parse_name("  reports/daily  ", SQL), Ok("reports/daily.sql".into()));
    assert_eq!(parse_name("a/b/c", SQL), Ok("a/b/c.sql".into()));
    assert_eq!(parse_name("daily.sql", SQL), Ok("daily.sql".into()), "a typed .sql is the extension");
    assert_eq!(parse_name("Daily.SQL", SQL), Ok("Daily.sql".into()));
    assert_eq!(parse_name("report.v2", SQL), Ok("report.v2.sql".into()), "other dots belong to the name");
    assert_eq!(parse_name("売上/日別 集計", SQL), Ok("売上/日別 集計.sql".into()), "CJK and inner spaces");
    assert_eq!(parse_name("🐘 elephant", SQL), Ok("🐘 elephant.sql".into()));
}

#[test]
fn names_that_are_not_portable_file_paths_are_refused() {
    assert_eq!(parse_name("", SQL), Err(NameError::Empty));
    assert_eq!(parse_name("   ", SQL), Err(NameError::Empty));
    assert_eq!(parse_name("a//b", SQL), Err(NameError::EmptyPart));
    assert_eq!(parse_name("/a", SQL), Err(NameError::EmptyPart));
    assert_eq!(parse_name("a/", SQL), Err(NameError::EmptyPart));
    assert_eq!(parse_name("../x", SQL), Err(NameError::Dots));
    assert_eq!(parse_name("a/./x", SQL), Err(NameError::Dots));
    assert_eq!(parse_name(".hidden", SQL), Err(NameError::Hidden));
    assert_eq!(parse_name(".sql", SQL), Err(NameError::Hidden));
    assert_eq!(parse_name("a /b", SQL), Err(NameError::Edges), "a folder ending in a space");
    assert_eq!(parse_name("a/ b", SQL), Err(NameError::Edges));
    assert_eq!(parse_name("dir./b", SQL), Err(NameError::Edges), "Windows drops a trailing dot");
    for c in ['<', '>', ':', '"', '\\', '|', '?', '*', '\t', '\u{7}'] {
        assert_eq!(parse_name(&format!("a{c}b"), SQL), Err(NameError::Char(c)), "{c:?}");
    }
    for n in ["CON", "con", "nul", "Aux", "PRN", "COM1", "lpt9", "con.txt", "nul/x", "x/COM3"] {
        assert!(matches!(parse_name(n, SQL), Err(NameError::Reserved(_))), "{n}");
    }
    for n in ["console", "COM0", "COM10", "lpt", "connection"] {
        assert!(parse_name(n, SQL).is_ok(), "{n} is fine");
    }
    assert_eq!(parse_name(&"x".repeat(252), SQL), Err(NameError::TooLong), "with .sql over 255 bytes");
    assert!(parse_name(&"x".repeat(251), SQL).is_ok());
    assert_eq!(parse_folder("a/b/"), Ok("a/b".into()));
    assert_eq!(parse_folder("a/../b"), Err(NameError::Dots));
}

#[test]
fn a_file_name_may_be_hidden_and_is_one_name() {
    assert_eq!(check_file_name(".shop.db"), Ok(()));
    assert_eq!(check_part(".shop.db"), Err(NameError::Hidden), "a saved query may not");
    assert_eq!(check_file_name(""), Err(NameError::EmptyPart));
    assert_eq!(check_file_name(".."), Err(NameError::Dots));
    assert_eq!(check_file_name("a/b"), Err(NameError::Char('/')));
    assert_eq!(check_file_name("a\\b"), Err(NameError::Char('\\')));
    assert_eq!(check_file_name(".a<b"), Err(NameError::Char('<')), "a hidden name is checked too");
    assert_eq!(check_file_name("x."), Err(NameError::Edges));
    assert!(matches!(check_file_name("NUL.db"), Err(NameError::Reserved(_))));
    assert_eq!(check_file_name(&"x".repeat(256)), Err(NameError::TooLong));
}

#[test]
fn fold_ignores_case_and_decomposed_hangul() {
    assert_eq!(fold("Daily.SQL"), fold("daily.sql"));
    // U+D55C (a Hangul syllable) = U+1112 + U+1161 + U+11AB (decomposed, how macOS may store it)
    assert_eq!(fold("\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}"), "\u{D55C}\u{AE00}");
    assert_eq!(fold("\u{1112}\u{1161}"), "\u{D558}");
    assert_ne!(fold("\u{D55C}"), fold("\u{D558}"));
}

// ── the store ────────────────────────────────────────────────────────────────

#[test]
fn list_scans_folders_and_scripts_ignoring_other_files() {
    let dir = temp_dir("list");
    let s = ScriptStore::open(&dir);
    assert!(s.list().is_empty(), "no directory yet");
    let root = s.root().to_path_buf();
    fs::create_dir_all(root.join("reports").join("old")).unwrap();
    fs::create_dir_all(root.join("empty")).unwrap();
    fs::write(root.join("b.sql"), "b").unwrap();
    fs::write(root.join("A.SQL"), "a").unwrap();
    fs::write(root.join("notes.txt"), "no").unwrap();
    fs::write(root.join(".b.sql.tmp-1"), "tmp").unwrap();
    fs::write(root.join("reports").join("daily.sql"), "d").unwrap();
    fs::write(root.join("reports").join("old").join("x.sql"), "x").unwrap();
    let got: Vec<(String, bool)> = s.list().into_iter().map(|e| (e.path, e.folder)).collect();
    assert_eq!(
        got,
        [
            ("empty".into(), true),
            ("reports".into(), true),
            ("reports/old".into(), true),
            ("reports/old/x.sql".into(), false),
            ("reports/daily.sql".into(), false),
            ("A.SQL".into(), false),
            ("b.sql".into(), false),
        ]
    );
    let e = Entry { path: "reports/daily.sql".into(), folder: false, unreadable: false };
    assert_eq!((e.name(), e.depth()), ("daily", 1));
    assert_eq!(stem_path("reports/daily.sql"), "reports/daily");
    assert_eq!(parent("reports/daily.sql"), Some("reports"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn new_names_collide_ignoring_case_and_reuse_existing_folders() {
    let dir = temp_dir("collide");
    let s = ScriptStore::open(&dir);
    fs::create_dir_all(s.root().join("Reports")).unwrap();
    fs::write(s.root().join("Reports").join("Daily.sql"), "d").unwrap();
    assert_eq!(s.resolve_new("reports/daily", None), Err(NameError::Exists("Reports/Daily.sql".into())));
    assert_eq!(s.resolve_new("REPORTS/weekly", None), Ok("Reports/weekly.sql".into()), "the folder's spelling");
    assert_eq!(s.resolve_new("reports/DAILY", Some("Reports/Daily.sql")), Ok("Reports/DAILY.sql".into()), "itself");
    assert_eq!(s.resolve_new("reports", None), Ok("reports.sql".into()), "a folder and a script may share a name");
    assert!(matches!(s.resolve_new("Reports/Daily.sql/x", None), Err(NameError::Exists(_))), "a file is no folder");
    assert_eq!(s.find("reports/daily.SQL"), Ok(Some("Reports/Daily.sql".into())));
    assert_eq!(s.resolve_folder("reports", None), Err(NameError::Exists("Reports".into())));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn saves_check_the_stamp_and_never_overwrite_a_changed_file() {
    let dir = temp_dir("stamp");
    let s = ScriptStore::open(&dir);
    let st = s.create("a/q.sql", "select 1").unwrap();
    assert!(matches!(s.create("A/Q.sql", "x"), Err(SaveError::Exists(_))));
    let read = s.read("a/q.sql").unwrap();
    assert_eq!((read.text.as_str(), read.seen), ("select 1", st));
    let utf8 = Format::default();
    let st2 = s.save("a/q.sql", "select 2", utf8, Some(st)).unwrap();
    // Someone else writes the file.
    fs::write(s.file("a/q.sql"), "select 'theirs'").unwrap();
    assert_eq!(s.save("a/q.sql", "select 3", utf8, Some(st2)), Err(SaveError::Conflict));
    assert_eq!(fs::read_to_string(s.file("a/q.sql")).unwrap(), "select 'theirs'", "kept");
    let st3 = s.save("a/q.sql", "select 3", utf8, None).expect("overwrite when asked to");
    // The same length, the modification time set back: the hash tells.
    let mtime = fs::metadata(s.file("a/q.sql")).unwrap().modified().unwrap();
    fs::write(s.file("a/q.sql"), "select 9").unwrap();
    fs::File::options().write(true).open(s.file("a/q.sql")).unwrap().set_modified(mtime).unwrap();
    assert_eq!(s.stamp("a/q.sql"), Some(st3.stamp));
    assert_eq!(s.save("a/q.sql", "select 4", utf8, Some(st3)), Err(SaveError::Conflict));
    let st3 = s.read("a/q.sql").unwrap().seen;
    fs::remove_file(s.file("a/q.sql")).unwrap();
    assert_eq!(s.save("a/q.sql", "select 4", utf8, Some(st3)), Err(SaveError::Missing));
    let leftovers: Vec<_> = fs::read_dir(s.root().join("a")).unwrap().flatten().collect();
    assert!(leftovers.is_empty(), "no temporary files: {leftovers:?}");
    let _ = fs::remove_dir_all(&dir);
}

/// A saved query another editor wrote: its byte order mark is taken off for editing (it never
/// reaches a server) and CRLF line breaks are edited as lines; a save writes the file back as
/// it was, UTF-16 too. A new saved query is UTF-8 with LF line breaks, and text in another
/// encoding is refused, as before.
#[test]
fn a_saved_query_is_edited_without_its_byte_order_mark_and_written_back_as_it_was() {
    let dir = temp_dir("form");
    let s = ScriptStore::open(&dir);
    fs::create_dir_all(s.root()).unwrap();
    let utf16 = [0xFF, 0xFE, b's', 0, b';', 0, b'\r', 0, b'\n', 0];
    for bytes in [&b"\xEF\xBB\xBFselect 1;\r\nselect 2;\r\n"[..], b"select 1;\r\n", b"select 1;\rselect 2;\n", &utf16] {
        fs::write(s.file("q.sql"), bytes).unwrap();
        let f = s.read("q.sql").unwrap();
        assert!(!f.text.contains('\u{feff}'), "{:?}", f.text);
        assert_eq!(f.text.contains('\r'), bytes == b"select 1;\rselect 2;\n", "{:?}", f.text);
        s.save("q.sql", &f.text, f.format, Some(f.seen)).unwrap();
        assert_eq!(fs::read(s.file("q.sql")).unwrap(), bytes);
    }
    let seen = s.create("new.sql", "select 1;\nselect 2;\n").unwrap();
    assert_eq!(fs::read(s.file("new.sql")).unwrap(), b"select 1;\nselect 2;\n");
    assert_eq!(s.read("new.sql").unwrap().seen, seen);
    let f = s.read("q.sql").unwrap();
    s.create_as("copy.sql", &f.text, f.format).unwrap();
    assert_eq!(fs::read(s.file("copy.sql")).unwrap(), utf16, "a new name keeps the form");
    fs::write(s.file("q.sql"), b"select 'caf\xE9';").unwrap();
    assert_eq!(s.read("q.sql").unwrap_err().kind(), io::ErrorKind::InvalidData);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_index_binds_by_profile_id_and_follows_renames() {
    let dir = temp_dir("index");
    let (a, b) = (ProfileId::new(), ProfileId::new());
    let mut s = ScriptStore::open(&dir);
    s.create("r/daily.sql", "select 1").unwrap();
    s.create("r/weekly.sql", "select 2").unwrap();
    s.create("top.sql", "select 3").unwrap();
    s.bind("r/daily.sql", Some(a)).unwrap();
    s.bind("r/weekly.sql", Some(b)).unwrap();
    s.bind("top.sql", Some(a)).unwrap();
    assert_eq!(fs::read_to_string(s.file("r/daily.sql")).unwrap(), "select 1", "the SQL file stays pure");
    let index = fs::read_to_string(dir.join("scripts.toml")).unwrap();
    assert!(index.contains("version = 1") && index.contains(&a.to_string()), "{index}");
    // Reopened: the same bindings.
    let mut s = ScriptStore::open(&dir);
    assert_eq!((s.binding("r/daily.sql"), s.binding("r/weekly.sql")), (Some(a), Some(b)));
    // Rename a script, then move a whole folder: the bindings follow.
    s.rename("top.sql", "r/top.sql").unwrap().unwrap();
    assert_eq!((s.binding("top.sql"), s.binding("r/top.sql")), (None, Some(a)));
    s.rename("r", "reports").unwrap().unwrap();
    assert_eq!(s.binding("reports/daily.sql"), Some(a));
    assert_eq!(s.binding("reports/weekly.sql"), Some(b));
    assert_eq!(s.binding("r/daily.sql"), None);
    assert!(s.file("reports/top.sql").is_file());
    // A file removed outside the app: its binding is dropped on the next save of the index.
    fs::remove_file(s.file("reports/weekly.sql")).unwrap();
    s.bind("reports/daily.sql", None).unwrap();
    let s2 = ScriptStore::open(&dir);
    assert_eq!((s2.binding("reports/weekly.sql"), s2.binding("reports/daily.sql")), (None, None));
    assert_eq!(s2.binding("reports/top.sql"), Some(a));
    // Delete.
    let mut s = s2;
    s.delete("reports/top.sql").unwrap().unwrap();
    assert_eq!(s.binding("reports/top.sql"), None);
    assert!(!s.file("reports/top.sql").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn bindings_survive_a_scripts_directory_that_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("unreadable-dir");
    let mut s = ScriptStore::open(&dir);
    let (a, b) = (ProfileId::new(), ProfileId::new());
    s.create("a.sql", "x").unwrap();
    s.create("b.sql", "y").unwrap();
    s.bind("a.sql", Some(a)).unwrap();
    s.bind("b.sql", Some(b)).unwrap();
    fs::set_permissions(s.root(), fs::Permissions::from_mode(0o000)).unwrap();
    let r = s.bind("a.sql", Some(b));
    fs::set_permissions(s.root(), fs::Permissions::from_mode(0o755)).unwrap();
    r.unwrap();
    let s = ScriptStore::open(&dir);
    assert_eq!((s.binding("a.sql"), s.binding("b.sql")), (Some(b), Some(b)), "not taken for gone");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_broken_index_is_backed_up_and_rebuilt_keeping_what_can_be_read() {
    let dir = temp_dir("broken");
    let (a, b, c) = (ProfileId::new(), ProfileId::new(), ProfileId::new());
    let s = ScriptStore::open(&dir);
    for f in ["a.sql", "reports/売上 b.sql", "c.sql"] {
        s.create(f, "x").unwrap();
    }
    let broken = format!(
        "version = 1\n[bindings.\"a.sql\"]\nprofile = \"{a}\"\n@@@ not toml\n[bindings.\"reports/売上 b.sql\"]\nprofile = \"{b}\"\n\
         [bindings.\"gone.sql\"]\nprofile = \"{c}\"\n[bindings]\n\"c.sql\" = {{ profile = \"{c}\" }}\n[bindings.\"a.sql\"\n"
    );
    fs::write(dir.join("scripts.toml"), &broken).unwrap();
    let s = ScriptStore::open(&dir);
    let p = s.index_problem.clone().expect("reported");
    assert_eq!((p.backup, p.kept), (Some(dir.join("scripts.toml.bak")), 3));
    assert_eq!(fs::read_to_string(dir.join("scripts.toml.bak")).unwrap(), broken, "backed up as it was");
    // Rewritten at once, with the bindings of the scripts that exist.
    let s = ScriptStore::open(&dir);
    assert!(s.index_problem.is_none());
    assert_eq!(
        (s.binding("a.sql"), s.binding("reports/売上 b.sql"), s.binding("c.sql"), s.binding("gone.sql")),
        (Some(a), Some(b), Some(c), None)
    );
    // A second broken index does not replace the first backup.
    fs::write(dir.join("scripts.toml"), "not [toml").unwrap();
    let p = ScriptStore::open(&dir).index_problem.unwrap();
    assert_eq!((p.backup, p.kept), (Some(dir.join("scripts.toml.bak.2")), 0));
    assert_eq!(fs::read_to_string(dir.join("scripts.toml.bak")).unwrap(), broken);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn empty_folders_can_be_deleted() {
    let dir = temp_dir("folders");
    let mut s = ScriptStore::open(&dir);
    s.create("a/q.sql", "x").unwrap();
    assert!(!s.folder_empty("a").unwrap());
    assert!(s.delete_folder("a").is_err(), "not empty");
    s.delete("a/q.sql").unwrap().unwrap();
    assert!(s.folder_empty("a").unwrap());
    s.delete_folder("a").unwrap();
    assert!(s.list().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

// ── what cannot be seen is never taken for "not there" ──────────────────────

/// Running as root ignores permissions: the unreadable-folder tests have nothing to check.
#[cfg(unix)]
fn permissions_apply(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let probe = dir.join("probe");
    fs::create_dir_all(&probe).unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o300)).unwrap();
    let applies = fs::read_dir(&probe).is_err();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir(&probe).unwrap();
    applies
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_is_an_error_not_an_empty_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("unreadable");
    let mut s = ScriptStore::open(&dir);
    s.create("d/x.sql", "ORIGINAL precious").unwrap();
    s.create("mine.sql", "select 'mine'").unwrap();
    if !permissions_apply(&dir) {
        return;
    }
    // Write and search, but not list: `d/x.sql` is there and cannot be seen.
    fs::set_permissions(s.root().join("d"), fs::Permissions::from_mode(0o300)).unwrap();
    assert_eq!(s.resolve_new("d/x", None), Err(NameError::Unreadable("d".into())));
    assert_eq!(s.resolve_new("d/other", None), Err(NameError::Unreadable("d".into())));
    assert!(matches!(s.find("d/x.sql"), Err(Unreadable { kind: io::ErrorKind::PermissionDenied, .. })));
    assert!(matches!(s.create("d/x.sql", "clobbered"), Err(SaveError::Io(io::ErrorKind::PermissionDenied, _))));
    assert!(s.folder_empty("d").is_err(), "unknown, not empty");
    assert!(s.rename("mine.sql", "d/x.sql").is_err(), "never over a file that is there");
    fs::set_permissions(s.root().join("d"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(fs::read_to_string(s.file("d/x.sql")).unwrap(), "ORIGINAL precious");
    assert_eq!(fs::read_to_string(s.file("mine.sql")).unwrap(), "select 'mine'");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_saved_query_without_write_permission_is_never_saved_over() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("read-only");
    let s = ScriptStore::open(&dir);
    let utf8 = Format::default();
    let seen = s.create("q.sql", "select 1").unwrap();
    let file = s.file("q.sql");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    // Autosave (the version last seen) and an overwrite the user chose alike.
    assert_eq!(s.save("q.sql", "select 2", utf8, Some(seen)), Err(SaveError::ReadOnly));
    assert_eq!(s.save("q.sql", "select 2", utf8, None), Err(SaveError::ReadOnly));
    assert_eq!(fs::read_to_string(&file).unwrap(), "select 1");
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o444, "never changed");
    // A change on disk is still a conflict first.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&file, "select 'outside'").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(s.save("q.sql", "select 2", utf8, Some(seen)), Err(SaveError::Conflict));
    // Writable again, it is written, keeping its mode.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    s.save("q.sql", "select 3", utf8, None).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "select 3");
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rename_and_create_never_replace_what_is_there() {
    let dir = temp_dir("noclobber");
    let mut s = ScriptStore::open(&dir);
    s.create("a.sql", "select 'a'").unwrap();
    s.create("b.sql", "select 'b'").unwrap();
    s.create("f/x.sql", "select 'fx'").unwrap();
    s.create("g/y.sql", "select 'gy'").unwrap();
    let e = s.rename("a.sql", "b.sql").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(s.file("b.sql")).unwrap(), "select 'b'", "the target is kept");
    assert_eq!(fs::read_to_string(s.file("a.sql")).unwrap(), "select 'a'", "the source is kept");
    let e = s.rename("f", "g").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "a folder onto a folder");
    assert!(s.file("f/x.sql").is_file() && s.file("g/y.sql").is_file());
    // The same file in another case is itself, not a collision.
    s.rename("a.sql", "A.sql").unwrap().unwrap();
    assert_eq!(s.find("a.sql"), Ok(Some("A.sql".into())));
    s.rename("A.sql", "c.sql").unwrap().unwrap();
    assert!(s.file("c.sql").is_file());
    assert!(matches!(s.create("B.SQL", "x"), Err(SaveError::Exists(_))));
    let leftovers: Vec<_> = fs::read_dir(s.root())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "no temporary files: {leftovers:?}");
    let _ = fs::remove_dir_all(&dir);
}

/// A folder is made exclusively (a name taken ignoring case is refused, never
/// taken over), and a folder whose contents cannot be listed is marked, never listed as empty.
#[test]
fn folders_are_made_exclusively_and_unreadable_ones_are_marked() {
    let dir = temp_dir("mkfolder");
    let store = ScriptStore::open(&dir);
    store.create_folder("reports/weekly").unwrap();
    assert!(store.file("reports/weekly").is_dir());
    let e = store.create_folder("REPORTS/Weekly").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        store.create_folder("locked/inner").unwrap();
        let locked = store.file("locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let list = store.list();
        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755));
        let l = list.iter().find(|e| e.path == "locked").unwrap();
        assert!(l.folder && l.unreadable, "{list:?}");
        assert!(list.iter().all(|e| e.path == "locked" || !e.unreadable));
        assert!(!list.iter().any(|e| e.path.starts_with("locked/")));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two datarig windows with one index: each keeps what the other one wrote, whatever it changes
/// itself, and takes it over.
#[test]
fn what_another_datarig_bound_stays_in_the_index() {
    let dir = temp_dir("two");
    let (p, q) = (ProfileId::new(), ProfileId::new());
    let (mut a, mut b) = (ScriptStore::open(&dir), ScriptStore::open(&dir));
    for f in ["a.sql", "b.sql", "r/c.sql", "d.sql"] {
        a.create(f, "x").unwrap();
    }
    a.bind("a.sql", Some(p)).unwrap();
    b.bind("b.sql", Some(q)).unwrap();
    assert_eq!((b.binding("a.sql"), b.binding("b.sql")), (Some(p), Some(q)));
    // A does not know of it yet; what it changes leaves it.
    assert_eq!(a.binding("b.sql"), None);
    a.bind("r/c.sql", Some(p)).unwrap();
    b.bind("d.sql", Some(p)).unwrap();
    a.rename("a.sql", "a2.sql").unwrap().unwrap();
    b.rename("r", "s").unwrap().unwrap();
    a.delete("d.sql").unwrap().unwrap();
    let read = |s: &ScriptStore| ["a.sql", "a2.sql", "b.sql", "r/c.sql", "s/c.sql", "d.sql"].map(|f| s.binding(f));
    let all = [None, Some(p), Some(q), None, Some(p), None];
    assert_eq!((read(&a), read(&ScriptStore::open(&dir))), (all, all));
    // Deleting a profile unbinds what others bound to it too.
    a.unbind_profile(q).unwrap();
    assert_eq!(ScriptStore::open(&dir).binding("b.sql"), None);
    // Read again without a change of its own.
    assert_eq!(b.binding("b.sql"), Some(q));
    b.reload();
    assert_eq!((b.binding("b.sql"), b.binding("a2.sql")), (None, Some(p)));
    let _ = fs::remove_dir_all(&dir);
}

/// What a later version may write into the index stays, through every kind of change; so do its
/// version and the comments.
#[test]
fn keys_the_index_has_from_a_later_version_stay() {
    let dir = temp_dir("later");
    let (p, q) = (ProfileId::new(), ProfileId::new());
    let mut s = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql", "c.sql"] {
        s.create(f, "x").unwrap();
    }
    let index = dir.join("scripts.toml");
    fs::write(
        &index,
        format!(
            "# mine\nversion = 2\nsort = \"name\"\n[bindings.\"a.sql\"]\nprofile = \"{p}\"\npinned = true\n\
             [bindings.\"b.sql\"]\nstarred = 1\n[later]\nx = 1\n"
        ),
    )
    .unwrap();
    s.reload();
    s.bind("c.sql", Some(q)).unwrap();
    s.rename("a.sql", "a2.sql").unwrap().unwrap();
    s.bind("a2.sql", Some(q)).unwrap();
    s.bind("b.sql", Some(p)).unwrap();
    s.unbind_profile(p).unwrap();
    let doc: toml::Table = fs::read_to_string(&index).unwrap().parse().unwrap();
    assert_eq!((doc["version"].as_integer(), doc["sort"].as_str()), (Some(2), Some("name")));
    assert_eq!(doc["later"]["x"].as_integer(), Some(1));
    let of = |f: &str| doc["bindings"][f].as_table().unwrap().clone();
    assert_eq!(of("a2.sql")["pinned"].as_bool(), Some(true));
    assert_eq!(of("a2.sql")["profile"].as_str(), Some(q.to_string().as_str()));
    assert_eq!((of("b.sql")["starred"].as_integer(), of("b.sql").get("profile")), (Some(1), None));
    assert!(doc["bindings"].get("a.sql").is_none());
    assert!(fs::read_to_string(&index).unwrap().starts_with("# mine\n"));
    let _ = fs::remove_dir_all(&dir);
}

/// An index that cannot be read at the moment of a change (somebody writes it, or broke it) is
/// not written over. What was changed meanwhile holds here, and goes along once it can be read.
#[test]
fn an_index_that_broke_meanwhile_is_left_alone() {
    let dir = temp_dir("broke");
    let [p, q, r] = [(); 3].map(|()| ProfileId::new());
    let mut s = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql", "c.sql", "d.sql", "e.sql"] {
        s.create(f, "x").unwrap();
    }
    for (f, id) in [("a.sql", p), ("c.sql", p), ("d.sql", q), ("e.sql", p)] {
        s.bind(f, Some(id)).unwrap();
    }
    let index = dir.join("scripts.toml");
    let good = fs::read_to_string(&index).unwrap();
    let read = |s: &ScriptStore| ["a.sql", "b.sql", "c.sql", "c2.sql", "d.sql", "e.sql"].map(|f| s.binding(f));
    let line = FaultKind::Toml { line: Some(2) };
    let shape = FaultKind::Shape { key: "bindings".into() };
    for (broken, why) in [("version = 1\n[bindings.\"a.s", line), ("bindings = 3\n", shape)] {
        fs::write(&index, broken).unwrap();
        assert_eq!(s.bind("b.sql", Some(p)).unwrap_err().kind, why, "{broken}");
        s.reload();
        assert!(s.save_unsaved().is_err());
        assert_eq!(fs::read_to_string(&index).unwrap(), broken);
        assert_eq!(s.binding("b.sql"), Some(p));
    }
    // The files are renamed and gone all the same.
    assert!(s.rename("c.sql", "c2.sql").unwrap().is_err());
    assert!(s.delete("e.sql").unwrap().is_err());
    assert!(s.unbind_profile(q).is_err());
    let now = [Some(p), Some(p), None, Some(p), None, None];
    assert_eq!(read(&s), now);
    // Mended, with what another datarig wrote.
    s.create("other.sql", "x").unwrap();
    fs::write(&index, format!("{good}[bindings.\"other.sql\"]\nprofile = \"{r}\"\n")).unwrap();
    s.reload();
    assert_eq!((read(&s), s.binding("other.sql")), (now, Some(r)));
    s.save_unsaved().unwrap();
    let again = ScriptStore::open(&dir);
    assert_eq!((read(&again), again.binding("other.sql")), (now, Some(r)));
    // Once saved, it is not written again over what others change.
    let mut other = ScriptStore::open(&dir);
    other.bind("b.sql", Some(q)).unwrap();
    s.save_unsaved().unwrap();
    s.bind("a.sql", Some(q)).unwrap();
    assert_eq!(ScriptStore::open(&dir).binding("b.sql"), Some(q));
    let _ = fs::remove_dir_all(&dir);
}

/// A query bound here and, to another profile, by another datarig: that one stays and is told, also
/// when the change could not be written at first. What another datarig unbound is free.
#[test]
fn a_binding_that_both_changed_stays_as_the_index_has_it() {
    let dir = temp_dir("both");
    let [p, q, r] = [(); 3].map(|()| ProfileId::new());
    let (mut a, mut b) = (ScriptStore::open(&dir), ScriptStore::open(&dir));
    a.create("a.sql", "x").unwrap();
    let index = dir.join("scripts.toml");
    let refused = |has, to| vec![Refused { rel: "a.sql".into(), to: Some(to), has: Some(has) }];
    a.bind("a.sql", Some(p)).unwrap();
    b.bind("a.sql", Some(q)).unwrap();
    a.rebind("a.sql", Some(p), Some(r)).unwrap();
    assert_eq!((a.binding("a.sql"), a.take_refused()), (Some(q), refused(q, r)));
    assert_eq!(ScriptStore::open(&dir).binding("a.sql"), Some(q));
    // From what it is now, it goes; and to the same one on both sides.
    a.rebind("a.sql", Some(q), Some(r)).unwrap();
    b.rebind("a.sql", Some(q), Some(r)).unwrap();
    assert_eq!((a.take_refused(), b.take_refused(), b.binding("a.sql")), (vec![], vec![], Some(r)));
    b.bind("a.sql", None).unwrap();
    a.rebind("a.sql", Some(r), Some(p)).unwrap();
    assert_eq!((a.take_refused(), ScriptStore::open(&dir).binding("a.sql")), (vec![], Some(p)));
    // Changed twice while the index was broken; mended, it has another one.
    let good = fs::read_to_string(&index).unwrap();
    fs::write(&index, "[").unwrap();
    assert!(a.rebind("a.sql", Some(p), Some(q)).is_err());
    assert!(a.rebind("a.sql", Some(q), Some(r)).is_err());
    assert!(a.is_unsaved("a.sql") && a.take_refused().is_empty());
    let s = ProfileId::new();
    fs::write(&index, good.replace(&p.to_string(), &s.to_string())).unwrap();
    a.save_unsaved().unwrap();
    assert_eq!((a.binding("a.sql"), a.take_refused()), (Some(s), refused(s, r)));
    assert!(!a.is_unsaved("a.sql"));
    let _ = fs::remove_dir_all(&dir);
}

/// An index that another program emptied or removed while datarig runs: the next change writes all
/// the bindings known here again, not only its own.
#[test]
fn an_index_that_was_emptied_or_removed_is_written_again() {
    let dir = temp_dir("emptied");
    let (p, q) = (ProfileId::new(), ProfileId::new());
    let mut s = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql", "c.sql"] {
        s.create(f, "x").unwrap();
    }
    s.bind("a.sql", Some(p)).unwrap();
    s.bind("b.sql", Some(q)).unwrap();
    let index = dir.join("scripts.toml");
    for text in [Some(""), Some(" \n"), None] {
        match text {
            Some(t) => fs::write(&index, t).unwrap(),
            None => fs::remove_file(&index).unwrap(),
        }
        s.reload();
        s.bind("c.sql", Some(p)).unwrap();
        let again = ScriptStore::open(&dir);
        let read = ["a.sql", "b.sql", "c.sql"].map(|f| again.binding(f));
        assert_eq!(read, [Some(p), Some(q), Some(p)], "{text:?}");
    }
    // One that another datarig took every binding out of is not empty: that stays so.
    let mut other = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql", "c.sql"] {
        other.bind(f, None).unwrap();
    }
    s.bind("c.sql", Some(q)).unwrap();
    assert_eq!((s.binding("a.sql"), s.binding("c.sql")), (None, Some(q)));
    let _ = fs::remove_dir_all(&dir);
}

/// A script renamed while the index was broken: a connection that another datarig gave it before, which
/// was not read here, goes with it, and is told.
#[test]
fn a_rename_written_later_takes_another_choice_with_it() {
    let dir = temp_dir("later-moved");
    let [p, q, r] = [(); 3].map(|()| ProfileId::new());
    let index = dir.join("scripts.toml");
    let mut a = ScriptStore::open(&dir);
    for f in ["a.sql", "f/b.sql", "c.sql", "d.sql", "e.sql", "f/n.sql", "x.sql", "y.sql"] {
        a.create(f, "x").unwrap();
        a.bind(f, Some(p).filter(|_| f != "f/n.sql")).unwrap();
    }
    a.bind("x.sql", Some(r)).unwrap();
    // Another datarig binds them, which is not read here before the index breaks.
    let mut b = ScriptStore::open(&dir);
    for f in ["a.sql", "f/b.sql", "d.sql", "e.sql", "f/n.sql", "x.sql"] {
        b.bind(f, Some(q)).unwrap();
    }
    b.bind("y.sql", Some(r)).unwrap();
    let good = fs::read_to_string(&index).unwrap();
    fs::write(&index, "[").unwrap();
    assert!(a.rename("a.sql", "a1.sql").unwrap().is_err() && a.rename("a1.sql", "a2.sql").unwrap().is_err());
    assert!(a.rename("f", "g").unwrap().is_err() && a.rename("c.sql", "c1.sql").unwrap().is_err());
    // A new query has the old name: whose connection the index has is not clear, unless one is chosen
    // for the renamed one.
    for (old, new) in [("d.sql", "d1.sql"), ("e.sql", "e1.sql")] {
        assert!(a.rename(old, new).unwrap().is_err());
        a.create(old, "y").unwrap();
    }
    assert!(a.bind("e1.sql", Some(r)).is_err());
    fs::write(&index, &good).unwrap();
    a.save_unsaved().unwrap();
    let has = ScriptStore::open(&dir);
    let now = ["a2.sql", "g/b.sql", "g/n.sql", "c1.sql"].map(|f| has.binding(f));
    assert_eq!(now, [Some(q), Some(q), Some(q), Some(p)]);
    assert_eq!(["d1.sql", "d.sql", "e1.sql", "e.sql"].map(|f| has.binding(f)), [None, Some(q), Some(r), Some(q)]);
    let told = |a: &mut ScriptStore| -> Vec<_> {
        a.take_refused().into_iter().filter(|r| r.to.is_some()).map(|r| (r.rel, r.has)).collect()
    };
    let want = [("a2.sql", Some(q)), ("d1.sql", None), ("g/b.sql", Some(q))].map(|(f, h)| (f.to_string(), h));
    assert_eq!(told(&mut a), want);
    // Renamed, and one of the connections is deleted before the index is mended: the one it had here
    // (the other window's choice stays), or the other window's choice (the old one does not come back).
    let mut a = ScriptStore::open(&dir);
    a.bind("x.sql", Some(p)).unwrap();
    a.bind("y.sql", Some(p)).unwrap();
    let mut b = ScriptStore::open(&dir);
    b.bind("x.sql", Some(q)).unwrap();
    b.bind("y.sql", Some(r)).unwrap();
    let good = fs::read_to_string(&index).unwrap();
    for (gone, x, y) in [(p, Some(q), Some(r)), (r, Some(q), None)] {
        fs::write(&index, "[").unwrap();
        assert!(a.rename("x.sql", "x1.sql").unwrap().is_err() && a.rename("y.sql", "y1.sql").unwrap().is_err());
        assert!(a.unbind_profile(gone).is_err());
        fs::write(&index, &good).unwrap();
        a.save_unsaved().unwrap();
        let has = ScriptStore::open(&dir);
        assert_eq!((has.binding("x1.sql"), has.binding("y1.sql")), (x, y));
        // Back to what it was.
        a.rename("x1.sql", "x.sql").unwrap().unwrap();
        a.rename("y1.sql", "y.sql").unwrap().unwrap();
        for f in ["x.sql", "y.sql"] {
            a.bind(f, Some(p)).unwrap();
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// A profile deleted here while the index was broken goes from all of it once it is mended, also where
/// another datarig chose the same one meanwhile.
#[test]
fn a_profile_deleted_later_leaves_nothing_in_the_index() {
    let dir = temp_dir("later-deleted-both");
    let [p, r] = [(); 2].map(|()| ProfileId::new());
    let index = dir.join("scripts.toml");
    let mut a = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql", "c.sql"] {
        a.create(f, "x").unwrap();
        a.bind(f, Some(p)).unwrap();
    }
    let mut b = ScriptStore::open(&dir);
    let good = fs::read_to_string(&index).unwrap();
    fs::write(&index, "[").unwrap();
    assert!(a.rebind("a.sql", Some(p), Some(r)).is_err());
    fs::write(&index, &good).unwrap();
    // `b.sql` is not known here to have it.
    b.bind("a.sql", Some(r)).unwrap();
    b.bind("b.sql", Some(r)).unwrap();
    let good = fs::read_to_string(&index).unwrap();
    fs::write(&index, "[").unwrap();
    assert!(a.unbind_profile(r).is_err());
    fs::write(&index, &good).unwrap();
    a.reload();
    assert_eq!((a.binding("a.sql"), a.binding("b.sql")), (None, None), "not read back");
    a.save_unsaved().unwrap();
    let has = ScriptStore::open(&dir);
    assert_eq!(["a.sql", "b.sql", "c.sql"].map(|f| has.binding(f)), [None, None, Some(p)]);
    assert!(a.take_refused().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

/// An emptied or removed index is written again also when there is nothing to change in it.
#[test]
fn an_emptied_index_is_written_again_without_a_change() {
    let dir = temp_dir("emptied-unchanged");
    let (p, index) = (ProfileId::new(), dir.join("scripts.toml"));
    let mut s = ScriptStore::open(&dir);
    s.save_unsaved().unwrap();
    assert!(!index.exists(), "nothing to write");
    s.create("a.sql", "x").unwrap();
    s.bind("a.sql", Some(p)).unwrap();
    for gone in [false, true] {
        if gone {
            fs::remove_file(&index).unwrap()
        } else {
            fs::write(&index, "").unwrap()
        }
        s.save_unsaved().unwrap();
        assert_eq!((ScriptStore::open(&dir).binding("a.sql"), s.take_rewritten()), (Some(p), true), "gone: {gone}");
        s.save_unsaved().unwrap();
        assert!(!s.take_rewritten());
    }
    let _ = fs::remove_dir_all(&dir);
}

/// A connection chosen while the index was broken and deleted before it was mended leaves no binding,
/// not the one from before.
#[test]
fn a_profile_deleted_before_its_binding_was_written_leaves_none() {
    let dir = temp_dir("later-deleted");
    let [p, r] = [(); 2].map(|()| ProfileId::new());
    let index = dir.join("scripts.toml");
    let mut a = ScriptStore::open(&dir);
    a.create("a.sql", "x").unwrap();
    a.bind("a.sql", Some(p)).unwrap();
    let good = fs::read_to_string(&index).unwrap();
    fs::write(&index, "[").unwrap();
    assert!(a.rebind("a.sql", Some(p), Some(r)).is_err() && a.unbind_profile(r).is_err());
    fs::write(&index, &good).unwrap();
    a.save_unsaved().unwrap();
    assert_eq!((ScriptStore::open(&dir).binding("a.sql"), a.take_refused()), (None, vec![]));
    let _ = fs::remove_dir_all(&dir);
}

/// Changes that could not be written at first are compared with the index when they are: what another
/// datarig chose meanwhile stays, and is told.
#[test]
fn a_change_written_later_does_not_take_the_place_of_another_choice() {
    let dir = temp_dir("later-change");
    let [p, q, r] = [(); 3].map(|()| ProfileId::new());
    let index = dir.join("scripts.toml");
    let mut a = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql", "d.sql"] {
        a.create(f, "x").unwrap();
        a.bind(f, Some(p)).unwrap();
    }
    let good = fs::read_to_string(&index).unwrap();
    // While it is broken here: a rename, twice for one of them, a new query, one saved over, one deleted.
    fs::write(&index, "[").unwrap();
    assert!(a.rename("a.sql", "a1.sql").unwrap().is_err());
    assert!(a.rename("a1.sql", "a2.sql").unwrap().is_err());
    a.create("c.sql", "x").unwrap();
    assert!(a.bind("c.sql", Some(p)).is_err() && a.bind("b.sql", Some(r)).is_err());
    assert!(a.delete("d.sql").unwrap().is_err());
    // Mended, and another datarig gives them connections; it makes a new query of the deleted name.
    fs::write(&index, &good).unwrap();
    let mut b = ScriptStore::open(&dir);
    b.create("d.sql", "y").unwrap();
    for f in ["a2.sql", "b.sql", "c.sql", "d.sql"] {
        b.bind(f, Some(q)).unwrap();
    }
    a.save_unsaved().unwrap();
    let has = ScriptStore::open(&dir);
    assert_eq!(["a2.sql", "b.sql", "c.sql", "d.sql"].map(|f| has.binding(f)), [Some(q); 4]);
    assert_eq!((has.binding("a.sql"), has.binding("a1.sql")), (None, None));
    let refused: Vec<_> = a.take_refused().into_iter().filter(|r| r.to.is_some()).map(|r| (r.rel, r.to)).collect();
    let told = [("a2.sql", p), ("b.sql", r), ("c.sql", p)].map(|(f, p)| (f.to_string(), Some(p)));
    assert_eq!(refused, told);
    // Nobody chose anything meanwhile: it is all written.
    let good = fs::read_to_string(&index).unwrap();
    fs::write(&index, "[").unwrap();
    assert!(a.rename("a2.sql", "a3.sql").unwrap().is_err() && a.bind("b.sql", Some(r)).is_err());
    fs::write(&index, good).unwrap();
    a.save_unsaved().unwrap();
    let has = ScriptStore::open(&dir);
    assert_eq!(["a2.sql", "a3.sql", "b.sql"].map(|f| has.binding(f)), [None, Some(q), Some(r)]);
    assert!(a.take_refused().is_empty());
    // Written at once, the user's choice goes, whatever is there: also a leftover of a file that is gone.
    b.reload();
    b.bind("b.sql", Some(q)).unwrap();
    a.bind("b.sql", Some(p)).unwrap();
    assert_eq!((ScriptStore::open(&dir).binding("b.sql"), a.take_refused()), (Some(p), vec![]));
    let _ = fs::remove_dir_all(&dir);
}

/// That the index was written again from what is known here is told, once; its first writing is not.
#[test]
fn an_index_written_again_is_told() {
    let dir = temp_dir("again");
    let (p, index) = (ProfileId::new(), dir.join("scripts.toml"));
    let mut s = ScriptStore::open(&dir);
    for f in ["a.sql", "b.sql"] {
        s.create(f, "x").unwrap();
    }
    s.bind("a.sql", Some(p)).unwrap();
    assert!(!s.take_rewritten(), "there was none");
    for gone in [false, true] {
        if gone {
            fs::remove_file(&index).unwrap()
        } else {
            fs::write(&index, "").unwrap()
        }
        s.reload();
        s.bind("b.sql", Some(p)).unwrap();
        assert!(s.take_rewritten() && !s.take_rewritten(), "gone: {gone}");
        s.bind("b.sql", None).unwrap();
        assert!(!s.take_rewritten());
    }
    // Opened with an empty one, nothing is lost.
    fs::write(&index, "").unwrap();
    let mut s = ScriptStore::open(&dir);
    s.bind("a.sql", Some(p)).unwrap();
    assert!(!s.take_rewritten());
    let _ = fs::remove_dir_all(&dir);
}
