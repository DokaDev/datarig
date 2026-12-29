use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-fs-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn leftovers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-") || n.starts_with(LOCKED_NAME.0))
        .collect()
}

#[test]
fn writes_new_and_replaces_existing_files() {
    let dir = temp_dir("write");
    let path = dir.join("sub").join("a.toml");
    atomic_write(&path, b"one").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "one", "parent directories are created");
    atomic_write(&path, b"two").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    assert!(leftovers(&dir.join("sub")).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failure_leaves_no_temporary_file_and_keeps_the_target() {
    let dir = temp_dir("fail");
    // A directory where the file should go: the rename fails.
    let path = dir.join("taken");
    fs::create_dir_all(path.join("inner")).unwrap();
    assert!(atomic_write(&path, b"x").is_err());
    assert!(path.join("inner").is_dir(), "target untouched");
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn keeps_permissions_and_writes_through_symlinks() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("unix");
    let real = dir.join("real.toml");
    fs::write(&real, "old").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.join("link.toml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    atomic_write(&link, b"new").unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
    assert_eq!(fs::read_to_string(&real).unwrap(), "new", "the target got the bytes");
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600, "mode kept");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn private_files_are_always_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("private");
    let path = dir.join("secrets.toml");
    atomic_write_private(&path, b"one").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "a new file");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    atomic_write_private(&path, b"two").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "never the old mode");
    assert!(leftovers(&dir).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn create_new_and_rename_new_never_replace_a_file() {
    let dir = temp_dir("noclobber");
    let path = dir.join("sub").join("a.sql");
    create_new(&path, b"first").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "first", "parent directories are created");
    assert_eq!(create_new(&path, b"second").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&path).unwrap(), "first");
    let other = dir.join("sub").join("b.sql");
    fs::write(&other, "other").unwrap();
    assert_eq!(rename_new(&other, &path).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        (fs::read_to_string(&path).unwrap(), fs::read_to_string(&other).unwrap()),
        ("first".into(), "other".into())
    );
    let free = dir.join("sub").join("c.sql");
    rename_new(&other, &free).unwrap();
    assert!(!other.exists() && fs::read_to_string(&free).unwrap() == "other");
    let names: Vec<String> = fs::read_dir(dir.join("sub"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.starts_with('.')), "no temporary files: {names:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_link_is_written_through_never_replaced() {
    let dir = temp_dir("links");
    // A dotfiles link to a file that does not exist yet: the file is created there.
    std::os::unix::fs::symlink("real/config.toml", dir.join("config.toml")).unwrap();
    fs::create_dir_all(dir.join("real")).unwrap();
    atomic_write(&dir.join("config.toml"), b"one").unwrap();
    assert!(fs::symlink_metadata(dir.join("config.toml")).unwrap().file_type().is_symlink(), "still a link");
    assert_eq!(fs::read_to_string(dir.join("real").join("config.toml")).unwrap(), "one");
    // A link that cannot be resolved (a loop) is an error, not replaced by a file.
    std::os::unix::fs::symlink("loop-b", dir.join("loop-a")).unwrap();
    std::os::unix::fs::symlink("loop-a", dir.join("loop-b")).unwrap();
    assert!(atomic_write(&dir.join("loop-a"), b"x").is_err());
    assert!(fs::symlink_metadata(dir.join("loop-a")).unwrap().file_type().is_symlink());
    let _ = fs::remove_dir_all(&dir);
}

/// A link at a name a same-user process could guess, pointing at `victim`.
#[cfg(unix)]
fn plant(link: &Path, victim: &Path) {
    std::os::unix::fs::symlink(victim, link).unwrap();
}

/// The temporary names a write of `name` could be expected to use, derived from what is known
/// about the process: none of them may be written through.
#[cfg(unix)]
fn guessable(dir: &Path, name: &str) -> Vec<PathBuf> {
    let pid = std::process::id();
    [format!(".{name}.tmp-{pid}"), format!(".{name}.new-{pid}"), format!(".tmp-{pid}")]
        .into_iter()
        .map(|n| dir.join(n))
        .collect()
}

#[cfg(unix)]
#[test]
fn a_link_at_a_guessable_temporary_name_is_not_followed() {
    let dir = temp_dir("guess");
    let victim = dir.join("victim");
    fs::write(&victim, "keep").unwrap();
    let links = guessable(&dir, "a.toml");
    for link in &links {
        plant(link, &victim);
    }
    atomic_write(&dir.join("a.toml"), b"one").unwrap();
    atomic_write_private(&dir.join("a.toml"), b"two").unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep", "the link's target is untouched");
    assert_eq!(fs::read_to_string(dir.join("a.toml")).unwrap(), "two");
    create_new(&dir.join("b.toml"), b"new").unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep", "create_new leaves it too");
    for link in &links {
        assert!(fs::symlink_metadata(link).unwrap().file_type().is_symlink(), "someone else's link stays");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_taken_temporary_name_is_passed_over_never_opened() {
    let dir = temp_dir("taken-name");
    let victim = dir.join("victim");
    fs::write(&victim, "keep").unwrap();
    // A link to a file, a link to nowhere, a plain file: each name is taken.
    plant(&dir.join(".tmp-a"), &victim);
    plant(&dir.join(".tmp-b"), &dir.join("nowhere"));
    fs::write(dir.join(".tmp-c"), "theirs").unwrap();
    let mut names = ["a", "b", "c", "d"].map(String::from).into_iter();
    write_atomically_named(&dir.join("a.toml"), b"new", false, false, &mut || Ok(true), &mut names).unwrap();
    assert_eq!(fs::read_to_string(dir.join("a.toml")).unwrap(), "new");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    assert!(!dir.join("nowhere").exists(), "a dangling link is not created through");
    assert_eq!(fs::read_to_string(dir.join(".tmp-c")).unwrap(), "theirs");
    assert!(!dir.join(".tmp-d").exists(), "renamed over the target");

    let mut names = ["a", "b", "c"].map(String::from).into_iter();
    assert_eq!(
        create_new_named(&dir.join("b.toml"), b"new", &mut names).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists,
        "no free name: an error"
    );
    assert!(!dir.join("b.toml").exists());
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn temporary_names_are_unpredictable_and_short() {
    let dir = temp_dir("names");
    let (one, _a) = create_temp(&dir, TempAccess::OwnerOnly).unwrap();
    let (two, _b) = create_temp(&dir, TempAccess::OwnerOnly).unwrap();
    assert_ne!(one, two);
    let name = one.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(name.len(), ".tmp-".len() + 32, "{name}");
    let _ = fs::remove_dir_all(&dir);
}

/// A file name as long as a file system takes still fits: the temporary name does not grow
/// with it.
#[cfg(unix)]
#[test]
fn a_file_name_of_the_longest_length_can_be_written() {
    let dir = temp_dir("long");
    let path = dir.join("x".repeat(255));
    atomic_write(&path, b"one").unwrap();
    atomic_write(&path, b"two").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_temporary_file_is_never_more_open_than_the_file_it_replaces() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = temp_dir("modes");
    let (owner, _f) = create_temp(&dir, TempAccess::OwnerOnly).unwrap();
    assert_eq!(mode(&owner), 0o600, "owner-only from the moment it exists");

    // Owner-only stays so, a wider mode is kept, a new file takes the umask's.
    let secret = dir.join("secret");
    fs::write(&secret, "old").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    atomic_write(&secret, b"new").unwrap();
    assert_eq!(mode(&secret), 0o600);
    let shared = dir.join("shared");
    fs::write(&shared, "old").unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o640)).unwrap();
    atomic_write(&shared, b"new").unwrap();
    assert_eq!(mode(&shared), 0o640);
    let plain = dir.join("plain");
    fs::write(&plain, "as a new file").unwrap();
    let usual = mode(&plain);
    let fresh = dir.join("fresh");
    atomic_write(&fresh, b"new").unwrap();
    assert_eq!(mode(&fresh), usual, "a new file has the usual permissions");
    let _ = fs::remove_dir_all(&dir);
}

/// What the rename does for a crash: until it, the target is the old file, whole.
#[test]
fn the_target_is_whole_until_the_rename() {
    let dir = temp_dir("whole");
    let path = dir.join("a.toml");
    atomic_write(&path, b"old").unwrap();
    let (tmp, mut f) = create_temp(&dir, TempAccess::Usual).unwrap();
    f.write_all(b"half").unwrap();
    // A crash here: the temporary file stays behind, and the target is untouched.
    drop(f);
    assert_eq!(fs::read_to_string(&path).unwrap(), "old");
    assert!(tmp.exists());
    let _ = fs::remove_dir_all(&dir);
}

/// What is already at a name the new file could take is left alone and another name used: a
/// link is not followed, a second name of the file is not truncated, a file keeps its bytes
/// and its mode. With every name taken nothing is written.
#[cfg(unix)]
#[test]
fn a_private_replacement_leaves_what_is_at_its_new_names_alone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("replace-private");
    let path = dir.join("h.toml");
    fs::write(&path, "old").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let victim = dir.join("victim");
    fs::write(&victim, "victim").unwrap();
    std::os::unix::fs::symlink(&victim, dir.join(".h.toml.tmp-a")).unwrap();
    fs::hard_link(&path, dir.join(".h.toml.tmp-b")).unwrap();
    fs::write(dir.join(".h.toml.tmp-c"), "c").unwrap();
    fs::set_permissions(dir.join(".h.toml.tmp-c"), fs::Permissions::from_mode(0o644)).unwrap();
    let mut names = ["a", "b", "c", "d"].into_iter().map(String::from);
    replace_private_named(&path, b"new", &mut names).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_to_string(&victim).unwrap(), "victim", "the link is not followed");
    assert_eq!(fs::read_to_string(dir.join(".h.toml.tmp-b")).unwrap(), "old", "the old file is not truncated");
    assert_eq!(fs::read_to_string(dir.join(".h.toml.tmp-c")).unwrap(), "c");
    assert_eq!(fs::metadata(dir.join(".h.toml.tmp-c")).unwrap().permissions().mode() & 0o777, 0o644);
    assert!(fs::symlink_metadata(dir.join(".h.toml.tmp-d")).is_err(), "renamed into place");
    let mut taken = ["a", "b", "c"].into_iter().map(String::from);
    let e = replace_private_named(&path, b"newer", &mut taken).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&path).unwrap(), "new", "untouched");
    let _ = fs::remove_dir_all(&dir);
}

/// The new file is 0600 from the moment it exists (not made so after its bytes are in).
#[cfg(unix)]
#[test]
fn a_private_new_file_is_0600_when_created() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("create-private");
    let path = dir.join("new");
    let f = create_private(&path).unwrap();
    assert_eq!(f.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&path).unwrap().len(), 0, "nothing written yet");
    drop(f);
    assert_eq!(create_private(&path).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    let _ = fs::remove_dir_all(&dir);
}

/// A link at the path, one to nothing too, is refused and left as it is.
#[cfg(unix)]
#[test]
fn a_private_replacement_refuses_a_link_at_the_path() {
    let dir = temp_dir("replace-link");
    let real = dir.join("real");
    fs::write(&real, "real").unwrap();
    std::os::unix::fs::symlink(&real, dir.join("to-real")).unwrap();
    std::os::unix::fs::symlink(dir.join("none"), dir.join("to-none")).unwrap();
    for link in ["to-real", "to-none"] {
        let e = replace_private(&dir.join(link), b"x").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{link}");
        assert!(fs::symlink_metadata(dir.join(link)).unwrap().file_type().is_symlink());
    }
    assert_eq!(fs::read_to_string(&real).unwrap(), "real");
    assert!(fs::symlink_metadata(dir.join("none")).is_err());
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    let _ = fs::remove_dir_all(&dir);
}

/// On Windows a link (any reparse point) is opened itself, never followed, and is not a plain
/// file however plain its target is.
#[test]
fn a_reparse_point_is_opened_itself_and_never_a_plain_file() {
    assert_eq!(no_follow_flags_windows(), 0x0020_0000, "FILE_FLAG_OPEN_REPARSE_POINT");
    assert!(plain_file_attributes(true, 0x0020), "an archived file");
    assert!(plain_file_attributes(true, 0x0080), "a normal file");
    assert!(!plain_file_attributes(true, 0x0400 | 0x0020), "a reparse point");
    assert!(!plain_file_attributes(false, 0x0010), "a folder");
}

/// A link put at the path after it was looked at is never read through: opening it fails
/// (Unix) or gives the link itself, which is not a plain file (Windows).
#[test]
fn opening_a_link_never_gives_what_it_points_to() {
    let dir = temp_dir("open-link");
    let real = dir.join("real");
    fs::write(&real, "real").unwrap();
    let link = dir.join("link");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&real, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&real, &link);
    // Windows without the right to make links: nothing to check.
    if made.is_ok() {
        assert!(is_plain_file(&fs::metadata(&link).unwrap()), "the target is a plain file");
        assert!(!is_plain_file(&fs::symlink_metadata(&link).unwrap()));
        if let Ok(f) = open_no_follow(&link) {
            assert!(!is_plain_file(&f.metadata().unwrap()), "the link itself was opened");
        }
    }
    assert!(is_plain_file(&open_no_follow(&real).unwrap().metadata().unwrap()));
    let _ = fs::remove_dir_all(&dir);
}

fn change_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("datarig-change-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Ends in `text`.
fn write(text: &str) -> Result<(Option<String>, ()), ()> {
    Ok((Some(text.to_string()), ()))
}

#[test]
fn a_change_gets_the_text_as_it_is_and_again_when_that_changed_under_it() {
    let d = change_dir("again");
    let path = d.join("new").join("f");
    change(&path, false, |now| {
        assert_eq!(now, None);
        write("1")
    })
    .unwrap();
    let mut seen = Vec::new();
    change(&path, true, |now| {
        seen.push(now.unwrap().to_string());
        if seen.len() == 1 {
            fs::write(&path, "an editor").unwrap();
        }
        write(&format!("{} and me", now.unwrap()))
    })
    .unwrap();
    assert_eq!(seen, ["1", "an editor"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), "an editor and me");
    // One that never stops changing is left alone, as is one that `edit` does not want changed.
    let mut n = 0;
    let r = change(&path, true, |_| {
        n += 1;
        fs::write(&path, n.to_string()).unwrap();
        write("mine")
    });
    assert!(matches!(r, Err(ChangeError::Changing)));
    assert!(matches!(change(&path, true, |_| Err::<(Option<String>, ()), _>("no")), Err(ChangeError::Refused("no"))));
    assert_eq!(change(&path, true, |_| Ok::<_, ()>((None, 7))).unwrap(), 7);
    assert_eq!(fs::read_to_string(&path).unwrap(), n.to_string());
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "nothing is left beside it");
    fs::remove_dir_all(d).unwrap();
}

/// Whatever leads to the folder: a detour, on Windows other letters, a link. On Windows these are
/// two installs of one user, that meet in one temporary file.
#[test]
fn every_way_to_a_folder_takes_the_same_lock() {
    let d = change_dir("lock");
    let path = d.join("f");
    let mut ways = vec![path.clone(), d.join("..").join(d.file_name().unwrap()).join("other")];
    if cfg!(windows) {
        ways.push(PathBuf::from(path.to_string_lossy().to_uppercase()));
    }
    for way in &ways {
        let held = lock_folder_of(way, Duration::ZERO).unwrap();
        assert!(held.is_some(), "no locks here");
        for other in &ways {
            let refused = lock_folder_of(other, Duration::ZERO).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::WouldBlock, "{way:?} {other:?}");
        }
        let started = Instant::now();
        assert!(matches!(change(&path, false, |_| write("1")), Err(ChangeError::Locked)));
        assert!(started.elapsed() >= LOCK_WAIT && !path.exists());
        drop(held);
    }
    change(&path, false, |_| write("1")).unwrap();
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_file_system_without_locks_is_no_reason_not_to_save() {
    let none = || Err(fs::TryLockError::Error(io::ErrorKind::Unsupported.into()));
    assert!(!wait_for_lock(LOCK_WAIT, none).unwrap());
    let mut n = 0;
    let soon = || {
        n += 1;
        if n < 3 { Err(fs::TryLockError::WouldBlock) } else { Ok(()) }
    };
    assert!(wait_for_lock(LOCK_WAIT, soon).unwrap());
}

/// Other programs' folders: a link, a file only its owner reads, a folder nobody may write to or
/// list.
#[cfg(unix)]
#[test]
fn a_change_through_a_link_and_in_folders_with_few_rights() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path, m| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    let d = change_dir("rights");
    let (path, link) = (d.join("real").join("f"), d.join("link"));
    fs::create_dir(d.join("real")).unwrap();
    fs::write(&path, "1").unwrap();
    mode(&path, 0o440);
    std::os::unix::fs::symlink("real/f", &link).unwrap();
    let held = lock_folder_of(&path, Duration::ZERO).unwrap();
    assert!(matches!(change(&link, true, |_| write("2")), Err(ChangeError::Locked)), "the real folder's lock");
    drop(held);
    change(&link, true, |_| write("2")).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o440);
    // A folder that cannot be listed cannot be locked, and is written to all the same.
    mode(&d.join("real"), 0o300);
    let r = change(&path, true, |_| write("3"));
    mode(&d.join("real"), 0o700);
    r.unwrap();
    // One that cannot be written to: the file stays, also when it could be written itself.
    mode(&path, 0o600);
    mode(&d.join("real"), 0o500);
    let r = change(&path, true, |_| write("4"));
    mode(&d.join("real"), 0o700);
    // (Root may.)
    if let Err(e) = r {
        assert!(matches!(e, ChangeError::Io(e) if e.kind() == io::ErrorKind::PermissionDenied));
        assert_eq!(fs::read_to_string(&path).unwrap(), "3");
    }
    assert_eq!(fs::read_dir(d.join("real")).unwrap().count(), 1);
    fs::remove_dir_all(d).unwrap();
}

/// Puts a file named `name` into `d`, last written to `age` ago (negative: in the future).
fn put_aged(d: &Path, name: &str, age: i64) -> PathBuf {
    let path = d.join(name);
    let f = fs::File::create(&path).unwrap();
    let (now, by) = (std::time::SystemTime::now(), Duration::from_secs(age.unsigned_abs()));
    f.set_modified(if age < 0 { now + by } else { now - by }).unwrap();
    path
}

/// What a killed change left goes; everything that is not certainly that stays.
#[test]
fn only_what_a_killed_change_left_is_removed() {
    const HOUR: i64 = 3600;
    let d = change_dir("left");
    let (file, n) = (d.join("config.toml"), "0123456789abcdef0123456789abcdef");
    let left = put_aged(&d, &format!(".datarig-{n}.tmp"), HOUR);
    let recent = put_aged(&d, &format!(".datarig-1{}.tmp", &n[1..]), 60);
    let future = put_aged(&d, &format!(".datarig-2{}.tmp", &n[1..]), -HOUR);
    let mut stay = vec![recent, future];
    let others = [
        format!(".tmp-{n}"),
        format!(".datarig-{n}"),
        format!("datarig-{n}.tmp"),
        format!(".datarig-{n}.tmp.bak"),
        format!(".datarig-{n}0.tmp"),
        format!(".datarig-{}.tmp", &n[1..]),
        format!(".datarig-g{}.tmp", &n[1..]),
        ".datarig-.tmp".into(),
        ".datarig-notes.tmp".into(),
        "config.toml".into(),
        "secrets.toml".into(),
    ];
    stay.extend(others.iter().map(|name| put_aged(&d, name, HOUR)));
    // (Where names with other letters are other files.)
    if cfg!(target_os = "linux") {
        stay.push(put_aged(&d, &format!(".datarig-{}.tmp", n.to_uppercase()), HOUR));
    }
    let folder = d.join(format!(".datarig-3{}.tmp", &n[1..]));
    fs::create_dir(&folder).unwrap();
    stay.push(folder);
    stay.push(put_aged(&d.join(stay.last().unwrap()), &format!(".datarig-{n}.tmp"), HOUR));
    #[cfg(unix)]
    {
        let link = d.join(format!(".datarig-4{}.tmp", &n[1..]));
        std::os::unix::fs::symlink(&stay[2], &link).unwrap();
        stay.push(link);
    }
    let there = |p: &Path| fs::symlink_metadata(p).is_ok();
    // Somebody has the lock: nothing is waited for, and nothing goes.
    let held = lock_folder_of(&file, Duration::ZERO).unwrap().unwrap();
    let started = Instant::now();
    remove_leftovers(&file);
    assert!(there(&left) && started.elapsed() < LOCK_WAIT / 2);
    drop(held);
    remove_leftovers(&file);
    assert!(!there(&left));
    for p in &stay {
        assert!(there(p), "{p:?}");
    }
    // The lock is free again, and a folder that is not there is no error and is not made.
    assert!(lock_folder_of(&file, Duration::ZERO).unwrap().is_some());
    remove_leftovers(&d.join("none").join("config.toml"));
    assert!(!there(&d.join("none")));
    fs::remove_dir_all(d).unwrap();
}

/// A config file that is a link into a folder of dotfiles: its copies are made there, and go there.
#[cfg(unix)]
#[test]
fn leftovers_are_looked_for_where_the_file_really_is() {
    let d = change_dir("left-link");
    let (real, link) = (d.join("dotfiles"), d.join("config.toml"));
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink("dotfiles/mine.toml", &link).unwrap();
    let name = format!(".datarig-{}.tmp", "a".repeat(32));
    // Also when the file is not there yet.
    for text in [None, Some("1")] {
        if let Some(text) = text {
            let mut seen = Vec::new();
            change(&link, false, |_| write(text)).unwrap();
            let target = write_target(&link).unwrap();
            write_atomically_named(
                &target,
                b"2",
                false,
                true,
                &mut || {
                    seen = leftovers(&real);
                    Ok(true)
                },
                &mut random_names(),
            )
            .unwrap();
            assert!(seen.len() == 1 && is_locked_name(&seen[0]), "made there: {seen:?}");
        }
        let (there, here) = (put_aged(&real, &name, 3600), put_aged(&d, &name, 3600));
        remove_leftovers(&link);
        assert!(!there.exists() && here.exists(), "{text:?}");
    }
    fs::remove_dir_all(d).unwrap();
}

/// The lock alone keeps a file that is being written: with no age at all, no change fails while others
/// clean up all the time. What is written without the lock has another name.
#[test]
fn a_clean_up_never_takes_a_file_that_is_being_written() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let d = change_dir("left-race");
    let (path, over) = (d.join("f"), AtomicBool::new(false));
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !over.load(Ordering::SeqCst) {
                    remove_left_for(&path, Duration::ZERO);
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        }
        let writers: Vec<_> = (0..3)
            .map(|w| {
                let (path, own) = (&path, d.join(format!("own-{w}")));
                s.spawn(move || {
                    for _ in 0..40 {
                        // Not in time is no failure: nobody took its file.
                        loop {
                            let more = |now: Option<&str>| write(&format!("{}{w}", now.unwrap_or_default()));
                            match change(path, false, more) {
                                Err(ChangeError::Locked | ChangeError::Changing) => {}
                                done => break done.unwrap(),
                            }
                        }
                        atomic_write(&own, b"x").unwrap();
                    }
                })
            })
            .collect();
        let ended: Vec<_> = writers.into_iter().map(|w| w.join()).collect();
        over.store(true, Ordering::SeqCst);
        assert!(ended.iter().all(|e| e.is_ok()));
    });
    assert_eq!(fs::read_to_string(&path).unwrap().len(), 120);
    assert!(leftovers(&d).is_empty());
    fs::remove_dir_all(d).unwrap();
}

/// The private one is so from the moment it is made, whatever the file was.
#[cfg(unix)]
#[test]
fn a_private_change_is_never_open_to_others() {
    use std::os::unix::fs::PermissionsExt;
    let d = change_dir("private");
    let path = d.join("s");
    let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    change_private(&path, |_| write("1")).unwrap();
    assert_eq!(mode(), 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    change_private(&path, |_| write("2")).unwrap();
    assert_eq!((mode(), fs::read_to_string(&path).unwrap().as_str()), (0o600, "2"));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn what_is_refused_for_now_is_tried_again_and_not_for_long() {
    let busy = |e: &io::Error| e.kind() == io::ErrorKind::WouldBlock;
    let tries = |left: u64, soon: u32, kind| {
        let mut patience = Patience { left: Duration::from_millis(left), for_now: busy };
        let mut n = 0;
        let done = patience.run(|| {
            n += 1;
            if n > soon { Ok(()) } else { Err(io::Error::from(kind)) }
        });
        (done.map_err(|e| e.kind()), n, patience.left)
    };
    let ms = Duration::from_millis;
    assert_eq!(tries(100, 2, io::ErrorKind::WouldBlock), (Ok(()), 3, ms(70)));
    // 10, 20, and the 5 that are left.
    assert_eq!(tries(35, 9, io::ErrorKind::WouldBlock), (Err(io::ErrorKind::WouldBlock), 4, ms(0)));
    let other = io::ErrorKind::StorageFull;
    assert_eq!(tries(100, 9, other), (Err(other), 1, ms(100)), "of another kind: said at once");
    let denied = io::Error::from_raw_os_error(5);
    assert_eq!(refused_for_now(&denied), cfg!(windows));
}

/// Links are followed without opening the file: one to a link, relative from its own folder, to nothing,
/// and in a circle.
#[cfg(unix)]
#[test]
fn a_write_goes_where_the_links_lead() {
    use std::os::unix::fs::symlink;
    let d = change_dir("links");
    fs::create_dir_all(d.join("a/b")).unwrap();
    fs::create_dir(d.join("real")).unwrap();
    symlink("a/b/two", d.join("one")).unwrap();
    symlink("../../real/f", d.join("a/b/two")).unwrap();
    for text in ["1", "2"] {
        change(&d.join("one"), false, |_| write(text)).unwrap();
        assert_eq!(fs::read_to_string(d.join("real/f")).unwrap(), text);
        assert_eq!(
            fs::canonicalize(write_target(&d.join("one")).unwrap()).unwrap(),
            fs::canonicalize(d.join("real/f")).unwrap()
        );
    }
    assert!(fs::symlink_metadata(d.join("a/b/two")).unwrap().file_type().is_symlink());
    symlink("y", d.join("x")).unwrap();
    symlink("x", d.join("y")).unwrap();
    assert!(write_target(&d.join("x")).is_err());
    assert_eq!(write_target(&d.join("none")).unwrap(), d.join("none"));
    fs::remove_dir_all(d).unwrap();
}

/// Files that are read and looked at all the time by others are replaced all the same, and whoever looks
/// always sees a whole one.
#[test]
fn a_file_that_others_look_at_is_changed() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let d = change_dir("looked-at");
    let (path, over) = (d.join("f"), AtomicBool::new(false));
    fs::write(&path, "0").unwrap();
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !over.load(Ordering::SeqCst) {
                    let _ = fs::canonicalize(&path);
                    let _ = fs::read(&path);
                }
            });
        }
        let done: Result<Vec<()>, _> = (1..=200).map(|i| change(&path, true, |_| write(&i.to_string()))).collect();
        over.store(true, Ordering::SeqCst);
        done.unwrap();
    });
    assert_eq!(fs::read_to_string(&path).unwrap(), "200");
    fs::remove_dir_all(d).unwrap();
}

/// The step that failed is in the error, and its kind stays.
#[cfg(unix)]
#[test]
fn an_error_says_which_step_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let d = change_dir("step");
    let path = d.join("f");
    fs::write(&path, "1").unwrap();
    fs::set_permissions(&d, fs::Permissions::from_mode(0o500)).unwrap();
    let r = change(&path, true, |_| write("2"));
    fs::set_permissions(&d, fs::Permissions::from_mode(0o700)).unwrap();
    // (Root may.)
    if let Err(ChangeError::Io(e)) = r {
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.to_string().starts_with("could not make a new file beside it: "), "{e}");
    }
    fs::write(&path, [0xff]).unwrap();
    let Err(ChangeError::Io(e)) = change(&path, true, |_| write("2")) else { panic!("not UTF-8") };
    assert_eq!((e.kind(), e.to_string().starts_with("could not read the file: ")), (io::ErrorKind::InvalidData, true));
    fs::remove_dir_all(d).unwrap();
}

/// Answers from the moment a file is replaced are not taken, and one that never settles is an error.
#[test]
fn a_path_counts_once_it_is_said_twice() {
    let ask = |answers: &[Result<&str, io::ErrorKind>]| {
        let mut left = answers.iter().cycle();
        let r = settled(|| left.next().unwrap().map(PathBuf::from).map_err(Into::into), |e| e.kind() == Denied);
        r.map(|p| p.display().to_string()).map_err(|e| e.kind())
    };
    use io::ErrorKind::{NotFound, PermissionDenied as Denied, ResourceBusy};
    assert_eq!(ask(&[Ok("f")]), Ok("f".into()));
    assert_eq!(ask(&[Ok("deleted/1"), Ok("f"), Ok("deleted/2"), Err(Denied), Ok("f"), Ok("f")]), Ok("f".into()));
    assert_eq!(ask(&[Ok("deleted/1"), Ok("f")]), Err(ResourceBusy));
    assert_eq!(ask(&[Err(Denied)]), Err(Denied));
    assert_eq!(ask(&[Ok("deleted/1"), Err(NotFound), Ok("f")]), Err(NotFound), "said at once");
}

/// A file keeps its path while it is replaced all the time.
#[test]
fn a_replaced_file_keeps_its_path() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let d = change_dir("path-of-replaced");
    let (path, over) = (d.join("f"), AtomicBool::new(false));
    fs::write(&path, "0").unwrap();
    let real = fs::canonicalize(&path).unwrap();
    let mut said = std::collections::BTreeMap::<String, u32>::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::SeqCst) {
                change(&path, true, |_| write("1")).unwrap();
            }
        });
        let until = Instant::now() + Duration::from_millis(1000);
        while Instant::now() < until {
            let answer = match real_path(&path) {
                Ok(p) if p == real => "right".to_string(),
                Ok(p) => format!("wrong: {}", p.display()),
                Err(e) => format!("none: {:?}", e.kind()),
            };
            *said.entry(answer).or_default() += 1;
        }
        over.store(true, Ordering::SeqCst);
    });
    assert!(said.contains_key("right") && !said.keys().any(|k| k.starts_with("wrong")), "{said:?}");
    fs::remove_dir_all(d).unwrap();
}
