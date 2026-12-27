//! Several processes that save queries and bind them at the same time, as several datarig do. This
//! test runs itself again as those processes.

use datarig_core::profile::ProfileId;
use datarig_core::scripts::ScriptStore;
use std::path::Path;
use std::process::{Child, Command};

/// Set in a child: the data folder.
const DATA: &str = "DATARIG_TEST_SCRIPTS_DATA";
/// Set in a child: its name, the profile it binds to and how many queries it saves.
const CHILD: &str = "DATARIG_TEST_SCRIPTS_CHILD";
const TEST: &str = "queries_saved_by_several_processes_keep_their_connections";

/// In a child: saves its queries, renames every other one, and never comes back.
fn child() {
    let (Ok(data), Ok(job)) = (std::env::var(DATA), std::env::var(CHILD)) else { return };
    let words: Vec<&str> = job.split(' ').collect();
    let profile = ProfileId::parse(words[1]);
    let mut store = ScriptStore::open(Path::new(&data));
    for i in 0..words[2].parse::<u32>().unwrap() {
        let name = format!("{}-{i}.sql", words[0]);
        store.create(&name, "select 1").unwrap();
        store.bind(&name, profile).unwrap();
        if i % 2 == 0 {
            store.rename(&name, &format!("done/{name}")).unwrap().unwrap();
        }
    }
    std::process::exit(0);
}

fn start(data: &Path, name: &str, profile: ProfileId, count: u32) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([TEST, "--exact", "--nocapture", "--test-threads=1"])
        .env(DATA, data)
        .env(CHILD, format!("{name} {profile} {count}"))
        .spawn()
        .unwrap()
}

#[test]
fn queries_saved_by_several_processes_keep_their_connections() {
    child();
    const COUNT: u32 = 15;
    let data = std::env::temp_dir().join(format!("datarig-scripts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let all: Vec<(&str, ProfileId)> = ["a", "b", "c", "d"].map(|n| (n, ProfileId::new())).to_vec();
    let children: Vec<Child> = all.iter().map(|(n, p)| start(&data, n, *p, COUNT)).collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let store = ScriptStore::open(&data);
    assert!(store.index_problem.is_none(), "{:?}", store.index_problem);
    for (name, profile) in all {
        for i in 0..COUNT {
            let file = format!("{}{name}-{i}.sql", if i % 2 == 0 { "done/" } else { "" });
            assert!(store.file(&file).is_file(), "{file}");
            assert_eq!(store.binding(&file), Some(profile), "{file}");
        }
    }
    std::fs::remove_dir_all(&data).unwrap();
}
