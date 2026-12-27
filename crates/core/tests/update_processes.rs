//! Several datarigs that write `update.toml` at the same time. This test runs itself again as those
//! processes.

use datarig_core::update::{Outcome, Start, Version, change, load};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Set in a child: the file, its install, and what it does.
const FILE: &str = "DATARIG_TEST_UPDATE_FILE";
const HOME: &str = "DATARIG_TEST_UPDATE_HOME";
const JOB: &str = "DATARIG_TEST_UPDATE_JOB";

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

/// In a child: does its job, and never comes back.
fn child() {
    let get = |k: &str| std::env::var(k).ok();
    let (Some(file), Some(home), Some(job)) = (get(FILE), get(HOME), get(JOB)) else { return };
    let (file, home) = (PathBuf::from(file), PathBuf::from(home));
    // On a slow machine the others may be at it for longer than a write waits.
    let again = |edit: &mut dyn FnMut(&mut datarig_core::update::State) -> bool| loop {
        match change(&file, Some(&home), &mut *edit) {
            Ok((_, answer)) => return answer,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("{e}"),
        }
    };
    if job == "show" {
        // The parent counts the ones that show the notes.
        let mut take = |s: &mut datarig_core::update::State| {
            let start = Start { running: v("0.66.0"), existing: true, on: true, later: false, today: "2026-12-28" };
            s.take_whats_new(&start).is_some()
        };
        std::process::exit(if again(&mut take) { 7 } else { 0 });
    }
    for i in 1..=25 {
        again(&mut |s| {
            s.result = Some(Outcome::Ok);
            s.skip(v(&format!("1.{i}.0")));
            true
        });
    }
    std::process::exit(0);
}

/// Runs `test` again as a process for each install in `homes`, all at once: how they ended.
fn run(test: &str, file: &Path, job: &str, homes: &[String]) -> Vec<Option<i32>> {
    let start = |home: &String| {
        Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture"])
            .envs([(FILE, file.to_str().unwrap()), (HOME, home), (JOB, job)])
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let children: Vec<_> = homes.iter().map(start).collect();
    children.into_iter().map(|mut c| c.wait().unwrap().code()).collect()
}

fn file(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("datarig-update-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let file = d.join("update.toml");
    std::fs::write(&file, "seen = \"0.65.1\"\n").unwrap();
    file
}

#[test]
fn installs_that_write_at_the_same_time_all_keep_their_own() {
    child();
    let file = file("own");
    let homes: Vec<String> = (0..4).map(|i| format!("/install/{i}")).collect();
    assert_eq!(run("installs_that_write_at_the_same_time_all_keep_their_own", &file, "skip", &homes), [Some(0); 4]);
    for home in &homes {
        let own = load(&file, Some(Path::new(home))).unwrap().own.unwrap();
        assert_eq!((own.skipped, own.seen), (Some(v("1.25.0")), Some(v("0.65.1"))), "{home}");
    }
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn of_several_windows_of_one_install_one_shows_whats_new() {
    child();
    for round in 0..5 {
        let file = file(&format!("show-{round}"));
        let homes = vec!["/install/one".to_string(); 4];
        let ended = run("of_several_windows_of_one_install_one_shows_whats_new", &file, "show", &homes);
        assert_eq!(ended.iter().filter(|c| **c == Some(7)).count(), 1, "{ended:?}");
        assert_eq!(ended.iter().filter(|c| **c == Some(0)).count(), 3, "{ended:?}");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
