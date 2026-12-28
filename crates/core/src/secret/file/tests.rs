use super::*;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-secfile-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(FILE_NAME)
}

#[test]
fn roundtrip_keyed_by_profile_id() {
    let path = temp("roundtrip");
    let store = FileStore::new(path.clone());
    assert_eq!(store.get("profile:abc"), Ok(None), "no file yet");
    store.set("profile:abc", "pw \"quoted\" 🐘").unwrap();
    store.set("profile:def", "other").unwrap();
    assert_eq!(store.get("profile:abc").unwrap().as_deref(), Some("pw \"quoted\" 🐘"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# datarig passwords"), "{text}");
    assert!(text.contains("[passwords]\nabc = ") && !text.contains("profile:"), "{text}");
    assert_eq!(store.delete("profile:abc"), Ok(true));
    assert_eq!(store.delete("profile:abc"), Ok(false), "already gone");
    assert_eq!(store.get("profile:abc"), Ok(None));
    assert_eq!(store.get("profile:def").unwrap().as_deref(), Some("other"), "the others stay");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn next_to_the_config_file() {
    let p = FileStore::next_to(Path::new("/home/u/.config/datarig/config.toml"));
    assert_eq!(p, Path::new("/home/u/.config/datarig").join("secrets.toml"));
}

#[test]
fn a_broken_file_is_an_error_not_an_empty_store() {
    let path = temp("broken");
    std::fs::write(&path, "[passwords\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let store = FileStore::new(path.clone());
    assert!(store.get("profile:a").is_err());
    assert!(store.set("profile:a", "x").is_err(), "never overwrites what it cannot read");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[passwords\n");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[cfg(unix)]
#[test]
fn created_0600_and_refused_when_others_have_access() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp("perms");
    let store = FileStore::new(path.clone());
    store.set("profile:a", "pw").unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(check_permissions(&path), Ok(()));
    for bad in [0o644, 0o640, 0o604, 0o660, 0o606] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bad)).unwrap();
        assert_eq!(check_permissions(&path), Err(FileError::Insecure { path: path.clone(), mode: bad }));
        let e = store.get("profile:a").unwrap_err();
        assert!(e.0.detail.contains("chmod 600"), "{e:?}");
        assert!(store.set("profile:a", "new").is_err() && store.delete("profile:a").is_err());
        assert_eq!(mode(&path), bad, "not touched");
    }
    // Owner-only modes other than 0600 are fine (0400: read-only).
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(store.get("profile:a").unwrap().as_deref(), Some("pw"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Two datarigs that save passwords at the same time keep each other's.
#[test]
fn passwords_saved_at_the_same_time_are_all_kept() {
    let path = temp("both");
    std::thread::scope(|s| {
        for who in ["a", "b", "c"] {
            let store = FileStore::new(path.clone());
            s.spawn(move || {
                for i in 0..20 {
                    while let Err(e) = store.set(&format!("profile:{who}{i}"), who) {
                        assert_eq!(e.0.kind, FaultKind::FileBusy, "{e:?}");
                    }
                }
            });
        }
    });
    let store = FileStore::new(path.clone());
    for who in ["a", "b", "c"] {
        for i in 0..20 {
            assert_eq!(store.get(&format!("profile:{who}{i}")).unwrap().as_deref(), Some(who), "{who}{i}");
        }
    }
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// While another program changes a file of the folder for too long, nothing is written, and that is an
/// error. What is not there is not waited for.
#[cfg(unix)]
#[test]
fn a_folder_that_stays_locked_refuses_the_change_and_keeps_the_file() {
    let path = temp("locked");
    let store = FileStore::new(path.clone());
    store.set("profile:a", "pw").unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    let folder = std::fs::File::open(path.parent().unwrap()).unwrap();
    folder.lock().unwrap();
    assert_eq!(store.set("profile:a", "new").unwrap_err().0.kind, FaultKind::FileBusy);
    assert_eq!(store.delete("profile:a").unwrap_err().0.kind, FaultKind::FileBusy);
    let started = std::time::Instant::now();
    assert_eq!(store.delete("profile:b"), Ok(false));
    assert_eq!(store.get("profile:a").unwrap().as_deref(), Some("pw"));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    drop(folder);
    store.set("profile:a", "new").unwrap();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Several datarigs count up one entry, each from what it read, as the app calls the store: none is lost,
/// so nobody wrote over what another one had put there.
#[test]
fn an_entry_is_only_replaced_while_it_is_the_expected_one() {
    use crate::secret::{Kept, NoNew};
    let path = temp("replace");
    let store = FileStore::new(path.clone());
    assert_eq!(store.replace_if("profile:n", "0", Some("1")), Ok(false), "there is none");
    assert!(!path.exists());
    store.set("profile:n", "0").unwrap();
    store.set("profile:other", "stays").unwrap();
    let deleted = path.with_file_name("secrets.log");
    let log = std::sync::Arc::new(crate::secret::DeletionLog::new(Some(deleted.clone())));
    std::thread::scope(|s| {
        for _ in 0..3 {
            // Through all that the app has around it.
            let app = crate::secret::file_store(Some(&path), &log);
            let store = Kept::new(app, NoNew::default());
            s.spawn(move || {
                let mut done = 0;
                while done < 20 {
                    let now = store.get("profile:n").unwrap().unwrap();
                    let next = (now.parse::<u32>().unwrap() + 1).to_string();
                    match store.replace_if("profile:n", &now, Some(&next)) {
                        Ok(replaced) => done += u32::from(replaced),
                        Err(e) => assert_eq!(e.0.kind, FaultKind::FileBusy, "{e:?}"),
                    }
                }
            });
        }
    });
    assert_eq!(store.get("profile:n").unwrap().as_deref(), Some("60"));
    assert_eq!(
        (store.replace_if("profile:n", "1", None), store.replace_if("profile:n", "60", None)),
        (Ok(false), Ok(true))
    );
    assert_eq!((store.get("profile:n"), store.get("profile:other")), (Ok(None), Ok(Some("stays".into()))));
    // Only what went is in the log of deletions.
    assert!(!deleted.exists());
    let app = crate::secret::file_store(Some(&path), &log);
    assert_eq!(app.replace_if("profile:other", "gone", None), Ok(false));
    assert!(!deleted.exists());
    assert_eq!(app.replace_if("profile:other", "stays", None), Ok(true));
    assert!(std::fs::read_to_string(&deleted).unwrap().ends_with("deleted source=file account=profile:other\n"));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A password goes from the keychain to the file, and the config is not saved then. Undone, what another
/// datarig saved in the file meanwhile stays. In a folder that stays locked neither step changes anything,
/// and each says so.
#[cfg(unix)]
#[test]
fn a_change_of_the_store_is_undone_without_taking_anothers_password() {
    use crate::secret::source::{switch_copy, switch_undo};
    use crate::secret::{MemoryStore, SourceKind, Stores};
    use std::sync::Arc;
    let path = temp("undo");
    let (file, keychain) = (Arc::new(FileStore::new(path.clone())), Arc::new(MemoryStore::new()));
    keychain.set("profile:a", "old").unwrap();
    file.set("profile:a", "before").unwrap();
    let stores = Stores { file: file.clone(), ..Stores::with_keychain(keychain.clone()) };
    let there = |store: &dyn SecretStore| store.get("profile:a").unwrap();
    let copy = || switch_copy(&stores, SourceKind::Keychain, SourceKind::File, "profile:a", None);
    let copied = copy().unwrap();
    assert_eq!(there(&*file).as_deref(), Some("old"));
    switch_undo(&stores, SourceKind::File, "profile:a", copied).unwrap();
    assert_eq!(there(&*file).as_deref(), Some("before"));
    let copied = copy().unwrap();
    FileStore::new(path.clone()).set("profile:a", "theirs").unwrap();
    switch_undo(&stores, SourceKind::File, "profile:a", copied).unwrap();
    assert_eq!(there(&*file).as_deref(), Some("theirs"));
    let copied = copy().unwrap();
    let folder = std::fs::File::open(path.parent().unwrap()).unwrap();
    folder.lock().unwrap();
    let said = switch_undo(&stores, SourceKind::File, "profile:a", copied).unwrap_err();
    assert!(format!("{said:?}").contains("FileBusy"), "{said:?}");
    assert_eq!(there(&*file).as_deref(), Some("old"));
    let said = copy().err().map(|e| format!("{e:?}")).unwrap_or_default();
    assert!(said.contains("FileBusy"), "{said}");
    drop(folder);
    assert_eq!(there(&*keychain).as_deref(), Some("old"), "never touched");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
