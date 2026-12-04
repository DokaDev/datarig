use super::*;

#[test]
fn likely_keys_stand_out_and_public_ones_are_dimmed() {
    for n in ["id_ed25519", "id_rsa", "bastion.pem", "prod.KEY", "ID_ECDSA"] {
        assert_eq!(key_look(n), KeyLook::Likely, "{n}");
    }
    for n in ["id_ed25519.pub", "known_hosts", "known_hosts.old", "config", "authorized_keys", "k.pem.pub"] {
        assert_eq!(key_look(n), KeyLook::Dim, "{n}");
    }
    for n in ["notes.txt", "deploy", "work.ppk"] {
        assert_eq!(key_look(n), KeyLook::Other, "{n}");
    }
}

#[test]
fn a_path_is_told_from_a_filter_and_tilde_is_home() {
    assert!(is_path("~/.ssh/id") && is_path("/etc/ssh") && is_path("keys/a") && is_path("~"));
    assert!(!is_path("id_") && !is_path(".pem"));
    let home = Path::new("/home/u");
    assert_eq!(expand("~/.ssh/id", Some(home)), PathBuf::from("/home/u/.ssh/id"));
    assert_eq!(expand("~", Some(home)), PathBuf::from("/home/u"));
    assert_eq!(expand("/k.pem", Some(home)), PathBuf::from("/k.pem"));
    assert_eq!(shown(Path::new("/home/u/.ssh/id"), Some(home)), "~/.ssh/id");
    assert_eq!(shown(Path::new("/k.pem"), Some(home)), "/k.pem");
    assert_eq!(shown_dir(home, Some(home)), "~");
    assert_eq!(shown_dir(Path::new("/home/u/.ssh"), Some(home)), "~/.ssh");
}

#[test]
fn database_files_are_told_by_their_names() {
    for n in ["shop.db", "SHOP.DB", "a.sqlite", "a.sqlite3", "a.db3", "a.S3DB", "a.sl3", "archive.tar.db"] {
        assert!(looks_like_database(n), "{n}");
        assert_eq!(file_look(Field::Path, n), KeyLook::Other, "{n}");
    }
    for n in ["shop.db-wal", "shop.db-journal", "notes.md", "db", "shop.dbx", "sqlite"] {
        assert!(!looks_like_database(n), "{n}");
        assert_eq!(file_look(Field::Path, n), KeyLook::Dim, "{n}");
    }
    // A TLS file's are all alike; the key file's are as they were.
    assert_eq!(file_look(Field::TlsCa, "notes.md"), KeyLook::Other);
    assert_eq!(file_look(Field::SshKeyFile, "id_ed25519.pub"), KeyLook::Dim);
    assert_eq!(file_look(Field::SshKeyFile, "id_ed25519"), KeyLook::Likely);
}

#[test]
fn the_root_of_a_folder() {
    let sep = std::path::MAIN_SEPARATOR_STR;
    assert_eq!(root_of(&Path::new(sep).join("home").join("u")), PathBuf::from(sep));
    assert_eq!(root_of(Path::new(sep)), PathBuf::from(sep));
}

#[cfg(unix)]
#[test]
fn a_typed_path_is_read_as_cd_reads_it() {
    let (home, dir) = (Path::new("/home/u"), Path::new("/home/u/data"));
    let at = |text: &str| typed_path(text, Some(home), dir);
    assert_eq!(at("/srv/a.db"), PathBuf::from("/srv/a.db"));
    assert_eq!(at("~"), PathBuf::from("/home/u"));
    assert_eq!(at("~/a.db"), PathBuf::from("/home/u/a.db"));
    assert_eq!(at("old/a.db"), PathBuf::from("/home/u/data/old/a.db"));
    assert_eq!(at("../x/./a.db"), PathBuf::from("/home/u/x/a.db"));
    assert_eq!(at("/a/./b/../c.db"), PathBuf::from("/a/c.db"));
    assert_eq!(at("/../../x.db"), PathBuf::from("/x.db"), "never above the root");
    // Without a home folder `~` stays as typed: not absolute, so not a place to go.
    assert_eq!(typed_path("~/a.db", None, dir), PathBuf::from("~/a.db"));
    assert_eq!(typed_path("~", None, dir), PathBuf::from("~"));
}

#[cfg(windows)]
#[test]
fn a_typed_path_is_read_as_cd_reads_it_on_windows() {
    let (home, dir) = (Path::new(r"C:\Users\u"), Path::new(r"C:\Users\u\data"));
    let at = |text: &str| typed_path(text, Some(home), dir);
    // Another drive's root, either separator.
    assert_eq!(at(r"D:\"), PathBuf::from(r"D:\"));
    assert_eq!(at("D:/data/a.db"), PathBuf::from(r"D:\data\a.db"));
    assert_eq!(at(r"\\srv\share\a.db"), PathBuf::from(r"\\srv\share\a.db"));
    // `~` is home, a slash after it too; a path from the root stays on the folder's drive.
    assert_eq!(at("~/certs/ca.pem"), PathBuf::from(r"C:\Users\u\certs\ca.pem"));
    assert_eq!(at(r"~\certs\ca.pem"), PathBuf::from(r"C:\Users\u\certs\ca.pem"));
    assert_eq!(at(r"\x\a.db"), PathBuf::from(r"C:\x\a.db"));
    assert_eq!(at(r"..\a.db"), PathBuf::from(r"C:\Users\u\a.db"));
    assert_eq!(at(r"D:\..\a.db"), PathBuf::from(r"D:\a.db"), "never above the drive's root");
    assert_eq!(field_text(Field::Path, &at(r"D:\data\a.db"), Some(home)).ok().as_deref(), Some(r"D:\data\a.db"));
}

#[cfg(windows)]
#[test]
fn the_root_on_windows_is_the_drives() {
    assert_eq!(root_of(Path::new(r"C:\Users\u")), PathBuf::from(r"C:\"));
    assert_eq!(root_of(Path::new(r"D:\")), PathBuf::from(r"D:\"));
    assert_eq!(root_of(Path::new(r"\\srv\share\dir")), PathBuf::from(r"\\srv\share\"));
    // The last folder tried is the root of the first.
    let dirs = file_start_dirs("", Some(Path::new(r"C:\Users\u")), Some(Path::new(r"D:\work")));
    let want: Vec<(PathBuf, Option<String>)> =
        [r"D:\work", r"C:\Users\u", r"D:\"].into_iter().map(|d| (PathBuf::from(d), None)).collect();
    assert_eq!(dirs, want);
    // Paths that are not absolute there (`\x` has no drive) are not folders to start at.
    let dirs = file_start_dirs(r"\data\a.db", None, Some(Path::new(r"C:\work")));
    let want: Vec<(PathBuf, Option<String>)> = vec![(PathBuf::from(r"C:\work"), None), (PathBuf::from(r"C:\"), None)];
    assert_eq!(dirs, want);
}

#[cfg(unix)]
#[test]
fn a_file_field_starts_at_its_folder_then_the_launch_folder_home_and_the_root() {
    let (home, launch) = (Path::new("/home/u"), Path::new("/work"));
    let start = |text: &str| file_start_dirs(text, Some(home), Some(launch));
    let rest = |first: Vec<(&str, Option<&str>)>| {
        let mut v: Vec<(PathBuf, Option<String>)> =
            first.into_iter().map(|(d, s)| (PathBuf::from(d), s.map(str::to_string))).collect();
        v.extend([(PathBuf::from("/work"), None), (PathBuf::from("/home/u"), None), (PathBuf::from("/"), None)]);
        v
    };
    // A file: itself (if a folder), its folder with it selected.
    assert_eq!(start("/data/shop.db"), rest(vec![("/data/shop.db", None), ("/data", Some("shop.db"))]));
    assert_eq!(start("~/data/shop.db"), rest(vec![("/home/u/data/shop.db", None), ("/home/u/data", Some("shop.db"))]));
    assert_eq!(start("/data/./old/../shop.db"), rest(vec![("/data/shop.db", None), ("/data", Some("shop.db"))]));
    // Empty, relative or a word such as the CA file's `system`: the launch folder first.
    for text in ["", "shop.db", "system"] {
        assert_eq!(start(text), rest(Vec::new()), "{text}");
    }
    // `~` without a home folder names no folder either.
    let want: Vec<(PathBuf, Option<String>)> = vec![(PathBuf::from("/work"), None), (PathBuf::from("/"), None)];
    assert_eq!(file_start_dirs("~/x.db", None, Some(launch)), want);
    // Neither a launch folder nor a home folder: the root.
    let want: Vec<(PathBuf, Option<String>)> = vec![(PathBuf::from("/"), None)];
    assert_eq!(file_start_dirs("", None, None), want);
}

#[cfg(unix)]
#[test]
fn a_pick_is_written_as_its_field_takes_it() {
    use std::os::unix::ffi::OsStrExt;
    let home = Path::new("/home/u");
    let picked = Path::new("/home/u/data/shop.db");
    // The database file: absolute, never `~/` (a SQLite path must be absolute).
    assert_eq!(field_text(Field::Path, picked, Some(home)).ok().as_deref(), Some("/home/u/data/shop.db"));
    // A TLS file: `~/` under home, as the key file's; elsewhere absolute.
    assert_eq!(field_text(Field::TlsCa, picked, Some(home)).ok().as_deref(), Some("~/data/shop.db"));
    assert_eq!(field_text(Field::TlsKey, Path::new("/etc/k.pem"), Some(home)).ok().as_deref(), Some("/etc/k.pem"));
    // `~` without a home folder: the database file cannot take it, a TLS field can.
    let tilde = Path::new("~/a.db");
    assert!(matches!(field_text(Field::Path, tilde, None), Err(Msg::Label(Label::ValidateFileRelative))));
    assert_eq!(field_text(Field::TlsCert, tilde, None).ok().as_deref(), Some("~/a.db"));
    // Not UTF-8 text: no field takes it, and the words say which.
    let raw = Path::new(std::ffi::OsStr::from_bytes(b"/home/u/caf\xe9.db"));
    for field in [Field::Path, Field::TlsCa] {
        match field_text(field, raw, Some(home)) {
            Err(Msg::FilePickNotUtf8 { path }) => assert_eq!(path, "~/caf\u{fffd}.db"),
            other => panic!("{field:?}: {:?}", other.ok()),
        }
    }
}
