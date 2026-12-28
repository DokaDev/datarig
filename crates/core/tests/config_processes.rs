//! Several processes that save one config file at the same time, and one that is killed while it
//! does. This test runs itself again as those processes.

use datarig_core::config::{Config, Profiles, Settings, load};
use datarig_core::fault::FaultKind;
use datarig_core::profile::{ConnectionConfig, ProfileId};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

/// Set in a child: the file.
const FILE: &str = "DATARIG_TEST_CONFIG_FILE";
/// Set in a child: its name, and how many connections it adds, one save each.
const CHILD: &str = "DATARIG_TEST_CONFIG_CHILD";

fn add(cfg: &mut Config, name: String) -> Result<(), datarig_core::fault::Fault> {
    let c = ConnectionConfig { id: ProfileId::new(), name, driver: "postgres".into(), ..ConnectionConfig::default() };
    cfg.last_used = Some(c.id);
    cfg.connections.push(c);
    save(cfg)
}

fn save(cfg: &mut Config) -> Result<(), datarig_core::fault::Fault> {
    let settings = Settings {
        version: cfg.version,
        language: &cfg.language,
        icons: cfg.icons,
        theme: &cfg.theme,
        default_source: cfg.default_source,
        prefs: cfg.prefs,
    };
    let profiles = Profiles {
        connections: &cfg.connections,
        tunnels: &cfg.tunnels,
        sessions: Some(&cfg.sessions),
        environments: Some(cfg.policies.environments()),
        default_rules: Some(cfg.policies.default_rules()),
        folders: &cfg.folders,
        last_used: cfg.last_used,
    };
    let path = cfg.path.clone().unwrap();
    cfg.base.save(&path, settings, profiles).map(drop)
}

/// In a child: saves, and never comes back.
fn child() {
    let (Ok(file), Ok(job)) = (std::env::var(FILE), std::env::var(CHILD)) else { return };
    let (name, count) = job.split_once(' ').unwrap();
    let (mut cfg, e) = load(Some(file.into()));
    assert!(e.is_none(), "{e:?}");
    for i in 0..count.parse::<u32>().unwrap() {
        let mut saved = add(&mut cfg, format!("{name}-{i}"));
        // On a slow machine the others may be at it for longer than a save waits: that is said, and
        // the next try saves it.
        while saved.as_ref().is_err_and(|f| f.kind == FaultKind::FileBusy) {
            saved = save(&mut cfg);
        }
        saved.unwrap();
    }
    std::process::exit(0);
}

fn start(test: &str, file: &Path, name: &str, count: u32) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(FILE, file)
        .env(CHILD, format!("{name} {count}"))
        .spawn()
        .unwrap()
}

fn file(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-config-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(&path, "# mine\nversion = 2\n").unwrap();
    path
}

fn names(path: &Path) -> Vec<String> {
    let (cfg, e) = load(Some(path.to_path_buf()));
    assert!(e.is_none(), "{e:?}\n{}", std::fs::read_to_string(path).unwrap());
    let mut names: Vec<String> = cfg.connections.into_iter().map(|c| c.name).collect();
    names.sort();
    names
}

#[test]
fn saves_of_several_processes_at_once_are_all_kept() {
    child();
    let path = file("many");
    let (who, count) = (["a", "b", "c", "d"], 25);
    let children = who.map(|n| start("saves_of_several_processes_at_once_are_all_kept", &path, n, count));
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let mut want: Vec<String> = who.iter().flat_map(|n| (0..count).map(move |i| format!("{n}-{i}"))).collect();
    want.sort();
    assert_eq!(names(&path), want);
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("# mine\n"));
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// The copies of the config file in its folder.
fn copies(path: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.path());
    all.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(".datarig-")).collect()
}

/// A process killed right while it writes leaves a copy. It goes at a later start, but not at once.
#[test]
fn what_a_killed_process_left_goes_later() {
    child();
    let path = file("left");
    let mut left = Vec::new();
    for i in 0..60 {
        let mut c = start("what_a_killed_process_left_goes_later", &path, &format!("k{i}"), 10_000);
        while copies(&path).is_empty() {
            std::thread::sleep(Duration::from_micros(200));
        }
        c.kill().unwrap();
        c.wait().unwrap();
        left = copies(&path);
        if !left.is_empty() {
            break;
        }
    }
    assert_eq!(left.len(), 1, "never killed in time");
    let theirs = path.with_file_name(".tmp-0123456789abcdef0123456789abcdef");
    std::fs::copy(&left[0], &theirs).unwrap();
    datarig_core::fsutil::remove_leftovers(&path);
    assert_eq!(copies(&path), left, "it may be of another machine that is still at it");
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    for p in [&left[0], &theirs] {
        std::fs::File::options().write(true).open(p).unwrap().set_modified(old).unwrap();
    }
    let before = std::fs::read_to_string(&path).unwrap();
    datarig_core::fsutil::remove_leftovers(&path);
    assert!(copies(&path).is_empty() && theirs.exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// Set in a child on Windows: for how many milliseconds it has the file open so that nobody can replace it.
#[cfg(windows)]
const HOLD: &str = "DATARIG_TEST_CONFIG_HOLD";

/// Another program has the file open without sharing it, as a virus scanner may. For a moment: the save
/// waits for it. For long: the file stays, the error names the step, and no copy is left.
#[cfg(windows)]
#[test]
fn a_file_that_another_program_has_open_is_saved_a_moment_later() {
    use std::os::windows::fs::OpenOptionsExt;
    if let (Ok(file), Ok(ms)) = (std::env::var(FILE), std::env::var(HOLD)) {
        // Others may read and write it, not delete or replace it.
        let _held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&file).unwrap();
        std::fs::write(format!("{file}.held"), "").unwrap();
        std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
        std::process::exit(0);
    }
    for (tag, ms, saved) in [("moment", "150", true), ("long", "20000", false)] {
        let path = file(tag);
        let mut cfg = load(Some(path.clone())).0;
        let before = std::fs::read_to_string(&path).unwrap();
        let mut holder = Command::new(std::env::current_exe().unwrap())
            .args(["a_file_that_another_program_has_open_is_saved_a_moment_later", "--exact", "--nocapture"])
            .envs([(FILE, path.to_str().unwrap()), (HOLD, ms)])
            .spawn()
            .unwrap();
        let sign = path.with_file_name("config.toml.held");
        while !sign.exists() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let started = std::time::Instant::now();
        let done = add(&mut cfg, "new".into());
        let took = started.elapsed();
        if saved {
            done.unwrap();
            assert_eq!(names(&path), ["new"]);
        } else {
            let e = done.unwrap_err();
            assert!(matches!(e.kind, FaultKind::Io(_)), "{e:?}");
            assert!(e.detail.contains("could not replace the file: "), "{e:?}");
            // (Less than a second of waiting, on a slow machine.)
            assert!(took < Duration::from_secs(5), "{took:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        }
        assert!(copies(&path).is_empty());
        let _ = holder.kill();
        holder.wait().unwrap();
        if !saved {
            save(&mut cfg).unwrap();
            assert_eq!(names(&path), ["new"]);
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

#[test]
fn a_process_killed_while_it_saves_leaves_a_whole_file_and_no_lock() {
    child();
    let path = file("killed");
    let mut before = 0;
    for i in 0..12 {
        let mut c =
            start("a_process_killed_while_it_saves_leaves_a_whole_file_and_no_lock", &path, &format!("k{i}"), 10_000);
        // Until it saves, and then a different moment each time.
        while names(&path).len() == before {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(3 * i));
        c.kill().unwrap();
        c.wait().unwrap();
        let mut cfg = load(Some(path.clone())).0;
        let there = cfg.connections.len();
        assert!(there > before);
        add(&mut cfg, format!("after-{i}")).unwrap();
        before = names(&path).len();
        assert_eq!(before, there + 1);
    }
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
