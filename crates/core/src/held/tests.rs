use super::*;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("datarig-held-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(unix)]
fn kept(path: &Path) -> usize {
    let id = Id::of(path).unwrap();
    held().iter().find(|h| h.id == id).map_or(0, |h| h.kept.len())
}

#[test]
fn a_held_file_is_refused_by_every_path_until_its_last_session_ended() {
    let d = dir("refused");
    let db = d.join("f.db");
    fs::write(&db, "x").unwrap();
    assert_eq!(read(&db).unwrap(), b"x");
    let (one, two) = (Hold::on(&db).unwrap(), Hold::on(&db).unwrap());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&db, d.join("link")).unwrap();
        fs::hard_link(&db, d.join("hard")).unwrap();
        for name in ["link", "hard"] {
            assert!(is_held(&open(&d.join(name)).unwrap_err()), "{name}");
        }
    }
    assert!(is_held(&open(&db).unwrap_err()));
    assert_eq!(check(&db).unwrap_err().database, fs::canonicalize(&db).unwrap());
    drop(one);
    assert!(check(&db).is_err(), "the other session has it");
    // The `-shm` file is looked for each time: it comes with the first use of WAL.
    let shm = d.join("f.db-shm");
    assert!(check(&shm).is_ok(), "none yet");
    fs::write(&shm, "").unwrap();
    assert!(check(&shm).is_err());
    // What SQLite keeps beside it may be read, not replaced.
    for name in ["f.db-wal", "f.db-journal"] {
        fs::write(d.join(name), "saved rows").unwrap();
        assert!(check(&d.join(name)).is_ok() && check_replace(&d.join(name)).is_err(), "{name}");
        assert!(crate::fsutil::atomic_write(&d.join(name), b"text").is_err(), "{name}");
        assert_eq!(fs::read(d.join(name)).unwrap(), b"saved rows");
    }
    fs::write(d.join("other"), "").unwrap();
    assert!(check(&d.join("other")).is_ok());
    drop(two);
    assert!(check(&db).is_ok() && check(&shm).is_ok());
    fs::remove_dir_all(&d).unwrap();
}

/// A session that connects while the file is read: the descriptor outlives the reader, and goes
/// with the session.
#[cfg(unix)]
#[test]
fn a_file_a_session_takes_while_it_is_read_is_closed_after_the_session() {
    let d = dir("kept");
    let db = d.join("f.db");
    fs::write(&db, "x").unwrap();
    let file = open(&db).unwrap();
    let session = Hold::on(&db).unwrap();
    drop(file);
    assert_eq!(kept(&db), 1);
    // The file replaced meanwhile: the session still has the one it opened.
    let old = d.join("old");
    let file = {
        drop(session);
        let file = open(&db).unwrap();
        let session = Hold::on(&db).unwrap();
        fs::write(d.join("new"), "y").unwrap();
        fs::hard_link(&db, &old).unwrap();
        fs::rename(d.join("new"), &db).unwrap();
        (file, session)
    };
    let id = file.1.id.clone();
    // What the path leads to now is another file, free to read; the session's own stays guarded.
    assert_eq!(read(&db).unwrap(), b"y");
    assert!(is_held(&open(&old).unwrap_err()));
    drop(file.0);
    assert_eq!(held().iter().find(|h| h.id == id).unwrap().kept.len(), 1);
    drop(file.1);
    assert!(!held().iter().any(|h| h.id == id));
    fs::remove_dir_all(&d).unwrap();
}

/// The file is moved during a look at it, and comes back untouched: it opens. What the look saw
/// is not taken over, whether the file went in the middle of it or right after.
#[cfg(unix)]
#[test]
fn a_file_moved_during_a_look_and_put_back_is_not_changed() {
    let d = dir("race");
    let (db, away) = (d.join("f.db"), d.join("moved.db"));
    for name in ["f.db", "f.db-wal", "f.db-shm"] {
        fs::write(d.join(name), "rows").unwrap();
    }
    let hold = Hold::on(&db).unwrap();
    let with = |f: &dyn Fn(&mut Held)| f(held().iter_mut().find(|h| h.id == hold.id).unwrap());
    let at = || hold.astray().map(|a| a.at);

    // Another file is there when the look ends, or was there while it looked.
    with(&|h| {
        let seen = h.look().unwrap();
        fs::rename(&db, &away).unwrap();
        fs::write(&db, "another one").unwrap();
        h.take(seen);
        assert!(h.look().is_none(), "nothing is seen of another file");
    });
    assert_eq!(at(), Some(At::Another));
    fs::rename(&away, &db).unwrap();
    assert_eq!((at(), left_beside(&db).unwrap()), (None, None));

    // Nothing is there when the file's size and time are read.
    fs::rename(&db, &away).unwrap();
    hold.note();
    assert_eq!(at(), Some(At::Nothing));
    fs::rename(&away, &db).unwrap();
    assert_eq!((at(), left_beside(&db).unwrap()), (None, None));

    // Written to while it was away, it is still told.
    fs::rename(&db, &away).unwrap();
    assert_eq!(at(), Some(At::Nothing));
    fs::write(&away, "more rows").unwrap();
    fs::rename(&away, &db).unwrap();
    hold.note();
    assert_eq!((at(), left_beside(&db).unwrap().map(|a| a.at)), (Some(At::Changed), Some(At::Changed)));
    drop(hold);
    fs::remove_dir_all(&d).unwrap();
}

/// The new file may be named in another case than the old one, where the file system does not tell them
/// apart. A path that cannot be looked up is not said to be clean.
#[test]
fn files_left_beside_are_found_in_another_case_and_a_failed_look_is_an_error() {
    let d = dir("case");
    let db = d.join("f.db");
    for name in ["f.db", "f.db-wal"] {
        fs::write(d.join(name), "rows").unwrap();
    }
    let hold = Hold::on(&db).unwrap();
    hold.may_write();
    drop(hold);
    fs::remove_file(&db).unwrap();
    assert_eq!(left_beside(&db).unwrap_err().kind(), io::ErrorKind::NotFound);
    let upper = d.join("F.DB");
    fs::write(&upper, "another one").unwrap();
    if db.exists() {
        for path in [&db, &upper] {
            let a = left_beside(path).unwrap().expect("its -wal file is there");
            assert_eq!((a.at, a.beside), (At::Another, vec!["f.db-wal".to_string()]));
        }
    }
    fs::remove_dir_all(&d).unwrap();
}

/// A link is where the old file was: the library keeps its files beside the one it leads to, so what was
/// left beside the link is in nobody's way.
#[cfg(unix)]
#[test]
fn files_left_beside_a_link_are_not_those_of_the_file_it_leads_to() {
    let d = dir("link-after");
    let (db, other) = (d.join("f.db"), d.join("other.db"));
    for name in ["f.db", "f.db-wal", "other.db"] {
        fs::write(d.join(name), "rows").unwrap();
    }
    let hold = Hold::on(&db).unwrap();
    hold.may_write();
    drop(hold);
    fs::remove_file(&db).unwrap();
    std::os::unix::fs::symlink(&other, &db).unwrap();
    assert_eq!((left_beside(&other).unwrap(), left_beside(&db).unwrap()), (None, None));
    fs::remove_dir_all(&d).unwrap();
}

/// Windows gives a file the time of the one that had its name just before.
#[cfg(windows)]
#[test]
fn a_file_made_at_once_under_the_name_of_an_old_one_is_another() {
    let d = dir("at-once");
    let (db, away) = (d.join("f.db"), d.join("away.db"));
    for moved in [false, true] {
        for name in ["f.db", "f.db-wal"] {
            fs::write(d.join(name), "rows").unwrap();
        }
        let hold = Hold::on(&db).unwrap();
        hold.may_write();
        drop(hold);
        assert_eq!(left_beside(&db).unwrap(), None, "its own -wal file is no reason");
        fs::rename(&db, &away).unwrap();
        fs::rename(&away, &db).unwrap();
        assert_eq!(left_beside(&db).unwrap(), None, "nor is it once the file is back");
        let made = |p: &Path| fs::metadata(p).unwrap().created().unwrap();
        let before = made(&db);
        match moved {
            true => fs::rename(&db, &away).unwrap(),
            false => fs::remove_file(&db).unwrap(),
        }
        fs::write(&db, "another one").unwrap();
        println!("moved {moved}: the same time {}", made(&db) == before);
        let a = left_beside(&db).unwrap().map(|a| (a.at, a.beside));
        assert_eq!(a, Some((At::Another, vec!["f.db-wal".to_string()])), "moved {moved}");
        fs::remove_file(d.join("f.db-wal")).unwrap();
        fs::remove_file(&db).unwrap();
    }
    fs::remove_dir_all(&d).unwrap();
}
