use super::*;
use std::fs;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-filepath-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_home_folder_is_home_else_userprofile() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    assert_eq!(home(env(&[("HOME", "/h"), ("USERPROFILE", "/u")])), Some(PathBuf::from("/h")));
    assert_eq!(home(env(&[("USERPROFILE", "/u")])), Some(PathBuf::from("/u")));
    assert_eq!(home(env(&[("HOME", "")])), None);
    assert_eq!(home(env(&[])), None);
}

/// `~/` in a path the profile names (a TLS file, MySQL's server key) is the same home folder:
/// `HOME` before `USERPROFILE` (Windows with a shell that sets `HOME`); other paths as they are.
#[test]
fn a_tilde_path_is_read_in_that_home_folder() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    let both = env(&[("HOME", "/h"), ("USERPROFILE", "/u")]);
    assert_eq!(expand_home("~/certs/ca.pem", both), PathBuf::from("/h/certs/ca.pem"));
    assert_eq!(expand_home("~/k.pem", env(&[("USERPROFILE", "/u")])), PathBuf::from("/u/k.pem"));
    assert_eq!(expand_home("~/k.pem", env(&[])), PathBuf::from("~/k.pem"), "no home folder known");
    assert_eq!(expand_home("/etc/ca.pem", both), PathBuf::from("/etc/ca.pem"));
    assert_eq!(expand_home("~other/k.pem", both), PathBuf::from("~other/k.pem"));
}

/// A path starts with `/`, `~`, `./` or `../`, on Windows also with a drive, `\\`, `.\` or
/// `..\`; anything else is a saved query's name. The rules of both are checked on every
/// system.
#[test]
fn an_argument_is_a_path_by_how_it_starts() {
    for arg in ["/tmp/q.sql", "/", "~", "~/q.sql", "./q.sql", "../q.sql"] {
        assert!(is_path_on(arg, false) && is_path_on(arg, true), "{arg}");
    }
    let windows_only = [r"C:\q.sql", "c:/q.sql", r"\\server\share\q.sql", r".\q.sql", r"..\q.sql"];
    for arg in windows_only {
        assert!(is_path_on(arg, true) && !is_path_on(arg, false), "{arg}");
    }
    for arg in ["reports/daily", "daily", "q.sql", ".hidden.sql", ".", "..", "C:", "C:q.sql", r"1:\q.sql", ""] {
        assert!(!is_path_on(arg, false) && !is_path_on(arg, true), "{arg}");
    }
    assert_eq!(is_path(r"C:\q.sql"), cfg!(windows));
}

#[cfg(unix)]
#[test]
fn a_typed_path_is_expanded_from_home_and_the_launch_folder() {
    let (home, launch) = (Path::new("/home/me"), Path::new("/work/proj"));
    let e = |typed: &str| expand(typed, Some(home), Some(launch));
    for (typed, want) in [
        ("~", "/home/me"),
        ("~/", "/home/me"),
        ("~/q.sql", "/home/me/q.sql"),
        ("~//sql/./q.sql", "/home/me/sql/q.sql"),
        ("/etc/../tmp/q.sql", "/tmp/q.sql"),
        ("/../../q.sql", "/q.sql"),
        ("./q.sql", "/work/proj/q.sql"),
        ("../other/q.sql", "/work/other/q.sql"),
        ("sql/q.sql", "/work/proj/sql/q.sql"),
    ] {
        assert_eq!(e(typed), Ok(PathBuf::from(want)), "{typed}");
    }
    assert_eq!(e(""), Err(Unexpanded::Empty));
    assert_eq!(e("~bob/q.sql"), Err(Unexpanded::OtherHome));
    assert_eq!(expand("~/q.sql", None, Some(launch)), Err(Unexpanded::NoHome));
    assert_eq!(expand("~/q.sql", Some(Path::new("relative")), Some(launch)), Err(Unexpanded::NoHome));
    assert_eq!(expand("./q.sql", Some(home), None), Err(Unexpanded::NoLaunchFolder));
    assert_eq!(expand("/q.sql", None, None), Ok(PathBuf::from("/q.sql")));
}

#[cfg(windows)]
#[test]
fn a_typed_path_is_expanded_by_the_rules_of_windows() {
    let (home, launch) = (Path::new(r"C:\Users\me"), Path::new(r"D:\work"));
    let e = |typed: &str| expand(typed, Some(home), Some(launch));
    for (typed, want) in [
        (r"~\q.sql", r"C:\Users\me\q.sql"),
        ("~/q.sql", r"C:\Users\me\q.sql"),
        (r"C:\tmp\..\q.sql", r"C:\q.sql"),
        ("C:/tmp/q.sql", r"C:\tmp\q.sql"),
        (r"\\server\share\q.sql", r"\\server\share\q.sql"),
        (r".\q.sql", r"D:\work\q.sql"),
        (r"..\q.sql", r"D:\q.sql"),
    ] {
        assert_eq!(e(typed), Ok(PathBuf::from(want)), "{typed}");
    }
}

#[cfg(unix)]
#[test]
fn a_path_under_the_home_folder_is_shown_with_a_tilde() {
    let home = Some(Path::new("/home/me"));
    assert_eq!(display(Path::new("/home/me"), home), "~");
    assert_eq!(display(Path::new("/home/me/sql/q.sql"), home), "~/sql/q.sql");
    assert_eq!(display(Path::new("/home/meme/q.sql"), home), "/home/meme/q.sql", "by whole parts");
    assert_eq!(display(Path::new("/tmp/q.sql"), home), "/tmp/q.sql");
    assert_eq!(display(Path::new("/tmp/q.sql"), Some(Path::new("/"))), "/tmp/q.sql");
    assert_eq!(display(Path::new("/home/me/q.sql"), None), "/home/me/q.sql");
}

/// One file reached by two paths is one file: another spelling, a link, another case where
/// the file system ignores case. Two files are two.
#[test]
fn a_file_is_told_by_the_file_not_by_its_path() {
    let dir = temp_dir("id");
    let (a, b) = (dir.join("a.sql"), dir.join("b.sql"));
    fs::write(&a, "select 1;\n").unwrap();
    fs::write(&b, "select 1;\n").unwrap();
    let id = FileId::of(&a).unwrap();
    assert_eq!(FileId::of(&dir.join(".").join("a.sql")).unwrap(), id);
    assert_ne!(FileId::of(&b).unwrap(), id);
    let upper = dir.join("A.SQL");
    if upper.exists() {
        assert_eq!(FileId::of(&upper).unwrap(), id, "a file system that ignores case");
    }
    #[cfg(unix)]
    {
        let link = dir.join("link.sql");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        assert_eq!(FileId::of(&link).unwrap(), id);
    }
    assert!(FileId::of(&dir.join("none.sql")).is_err());
    let _ = fs::remove_dir_all(&dir);
}
