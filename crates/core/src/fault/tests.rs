use super::*;

#[test]
fn toml_faults_know_their_line() {
    let text = "a = 1\nb = [\n";
    let e = text.parse::<toml::Table>().unwrap_err();
    let f = Fault::toml_de(text, &e);
    assert!(matches!(f.kind, FaultKind::Toml { line: Some(2 | 3) }), "{f:?}");
    assert!(!f.detail.is_empty());
    let e = "x = = 1".parse::<toml_edit::DocumentMut>().unwrap_err();
    assert_eq!(Fault::toml_edit("x = = 1", &e).kind, FaultKind::Toml { line: Some(1) });
}

#[test]
fn the_log_keeps_the_raw_detail_on_one_line() {
    let dir = std::env::temp_dir().join(format!("datarig-fault-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log = ErrorLog::new(Some(dir.join("errors.log")), Default::default());
    let e = io::Error::new(io::ErrorKind::PermissionDenied, "Permission denied (os error 13)");
    log.record("workspace.broken", &Fault::io_at(&e, Path::new("/x/workspace.toml")));
    log.record("config.error", &Fault::other("line one\nline two"));
    log.record("db.transport", &Fault::other(""));
    let text = std::fs::read_to_string(dir.join("errors.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[2].ends_with("db.transport: Other (no detail given)"), "{text}");
    assert!(lines[0].contains("workspace.broken: Io(PermissionDenied): /x/workspace.toml: Permission denied"));
    assert!(lines[1].ends_with("config.error: Other: line one | line two"));
    ErrorLog::default().record("nowhere", &Fault::other("x"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A key or a word that this version does not know is named, with its line: at the top, in a table
/// and in a connection.
#[test]
fn a_name_that_is_not_known_is_told_from_other_errors() {
    let of = |text: &str| match crate::config::parse(text).unwrap_err() {
        crate::config::ConfigError::Syntax(f) => f.kind,
        e => panic!("{text}: {e:?}"),
    };
    let unknown = |name: &str, line| FaultKind::Unknown { name: name.into(), line };
    let not_one_of = |key: &str, allowed: &str, line| {
        FaultKind::NotOneOf(Box::new(NotOneOf { key: key.into(), allowed: allowed.into(), line }))
    };
    assert_eq!(of("version = 2\n\n[holograms]\non = true\n"), unknown("holograms", 3));
    assert_eq!(of("[grid]\ncell_colors = \"on\"\nstripes = \"on\"\n"), unknown("stripes", 3));
    let connection = "[[connections]]\nname = \"a\"\n";
    assert_eq!(of(&format!("{connection}mask = true\n")), unknown("mask", 3));
    assert_eq!(
        of(&format!("{connection}password_source = \"vault\"\n")),
        not_one_of("password_source", "keychain, file, command, env, prompt", 3)
    );
    assert_eq!(
        of(&format!("{connection}[connections.ssh]\nauth = \"token\"\n")),
        not_one_of("auth", "key, password, agent, keyboard-interactive", 4)
    );
    assert_eq!(of("[policy.prod]\nmask = true\n"), unknown("mask", 2));
    // A name in a file can be anything: cut, on one line, its own quotes kept.
    assert_eq!(of("\"a`b\\nc\" = 1\n"), unknown("a`bc", 1));
    let long = "k".repeat(200);
    assert_eq!(of(&format!("{long} = 1\n")), unknown(&format!("{}…", "k".repeat(40)), 1));
    // Other errors stay what they were.
    assert_eq!(of("[grid]\ncell_colors = 1\n"), FaultKind::Toml { line: Some(2) });
    assert_eq!(of("a = [\n"), FaultKind::Toml { line: Some(1) });
}

#[cfg(unix)]
#[test]
fn the_log_is_for_the_user_alone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("datarig-fault-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("errors.log");
    let log = ErrorLog::new(Some(path.clone()), Default::default());
    let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    log.restrict();
    assert!(!path.exists(), "none is made for it");
    log.record("a", &Fault::other("new"));
    assert_eq!(mode(), 0o600);
    // One of an earlier version, whether something is written to it or not.
    for writes in [false, true] {
        std::fs::write(&path, "what was there\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        if writes {
            log.record("a", &Fault::other("more"))
        } else {
            log.restrict()
        }
        assert_eq!(mode(), 0o600);
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("what was there\n"));
    }
    // What a link leads to is not touched.
    let other = dir.join("other");
    std::fs::rename(&path, &other).unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    log.restrict();
    log.record("a", &Fault::other("through the link"));
    assert_eq!(mode(), 0o644);
    // A pipe nobody reads holds nothing up.
    std::fs::remove_file(&path).unwrap();
    if std::process::Command::new("mkfifo").arg(&path).status().is_ok_and(|s| s.success()) {
        let (done, said) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            log.restrict();
            let _ = done.send(());
        });
        assert!(said.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "it waits for a reader");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_config_error_does_not_repeat_the_value() {
    #[derive(Debug, serde::Deserialize)]
    struct Only {
        #[serde(rename = "password")]
        _password: String,
        #[serde(rename = "port")]
        _port: u16,
    }
    for (text, says) in [
        ("password = 12345678\nport = 1", "invalid type: integer, expected a string"),
        ("password = 'x'\nport = 'postgres://u:hidden, expected@h'", "invalid type: string, expected u16"),
    ] {
        let e = toml::from_str::<Only>(text).unwrap_err();
        assert_eq!(Fault::toml_de(text, &e).detail, says);
    }
}

#[test]
fn a_line_with_a_piece_of_a_password_is_left_out() {
    let dir = std::env::temp_dir().join(format!("datarig-barrier-log-{}", std::process::id()));
    let path = dir.join("errors.log");
    let barrier = crate::profile::barrier::Barrier::default();
    let log = ErrorLog::new(Some(path.clone()), barrier.clone());
    // What is learnt later counts as well.
    barrier.learn_secret("hiddenWord");
    log.record("db.connection", &Fault::other("option `enWo` is not known"));
    log.record("db.connection", &Fault::other("refused"));
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(text.contains("db.connection: Other: (left out") && text.contains("Other: refused"), "{text}");
    assert!(!text.contains("enWo"), "{text}");
}
