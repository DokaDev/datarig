#[cfg(unix)]
use super::super::{CondaTool, Tap};
use super::*;

/// A folder for a test's files, removed when dropped.
#[cfg(unix)]
struct Scratch(PathBuf);

#[cfg(unix)]
impl Scratch {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("datarig-on-path-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }
}

#[cfg(unix)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A folder for each kind of install, some of them on a `PATH`.
#[cfg(unix)]
#[test]
fn each_other_install_is_named_once_and_only_a_recorded_version() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let d = Scratch::new("path");
    let root = std::fs::canonicalize(&d.0).unwrap();
    let put = |path: &str, text: &str, mode: u32| {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p
    };
    // Would leave a trace if it were run.
    let trace = root.join("ran");
    let program = format!("#!/bin/sh\ntouch {}\n", trace.display());
    let brew = put("brew/Cellar/datarig/0.66.0_1/bin/datarig", &program, 0o755);
    std::fs::create_dir_all(root.join("brew/bin")).unwrap();
    symlink(&brew, root.join("brew/bin/datarig")).unwrap();
    put("envs/x/bin/datarig", &program, 0o755);
    put(
        "envs/x/conda-meta/datarig-0.65.1-0.json",
        r#"{"name":"datarig","version":"0.65.1","files":["bin/datarig"]}"#,
        0o644,
    );
    put("envs/odd/bin/datarig", &program, 0o755);
    let odd = r#"{"name":"datarig","version":"$(rm x)","files":["bin/datarig"]}"#;
    put("envs/odd/conda-meta/datarig-1-0.json", odd, 0o644);
    let tool = put("tools/datarig", &program, 0o755);
    std::fs::create_dir_all(root.join("links")).unwrap();
    symlink(&tool, root.join("links/datarig")).unwrap();
    put("notes/datarig", "no program", 0o644);
    // For somebody else to run: a shell passes over it.
    put("theirs/datarig", &program, 0o611);
    std::fs::create_dir_all(root.join("folder/datarig")).unwrap();
    symlink(root.join("gone"), root.join("folder/other")).unwrap();
    let path = |dirs: &[&str]| std::env::join_paths(dirs.iter().map(|d| root.join(d))).unwrap();
    let this = Found::of(&root.join("envs/x/bin/datarig"), None);
    let all = [
        "missing",
        "notes",
        "theirs",
        "folder",
        "links",
        "envs/x/bin",
        "tools",
        "brew/bin",
        "envs/odd/bin",
        "envs/x/bin",
    ];
    let x = root.join("envs/x/bin/datarig");
    let on = on_path(&path(&all), &this, &x, None);
    assert_eq!(on.this.as_ref().unwrap().path, root.join("envs/x/bin/datarig"));
    assert!(!on.this_first && on.first_known && on.unanswered.is_empty());
    assert_eq!(on.others.iter().map(|o| o.script).collect::<Vec<_>>(), [true, false, false]);
    let others: Vec<_> =
        on.others.iter().map(|o| (o.path.clone(), o.found.install.clone(), o.found.version.as_deref())).collect();
    assert_eq!(
        others,
        [
            (root.join("links/datarig"), Install::Other, None),
            (root.join("brew/bin/datarig"), Install::Homebrew(Tap::Own), Some("0.66.0_1")),
            (root.join("envs/odd/bin/datarig"), Install::Conda(CondaTool::Any), None),
        ]
    );
    assert!(on_path(&path(&["envs/x/bin", "tools"]), &this, &x, None).this_first);
    // Updated since it started, the running one is still the same install.
    let started = Found::of(&brew, None);
    let next = put("brew/Cellar/datarig/0.67.0/bin/datarig", &program, 0o755);
    std::fs::remove_file(root.join("brew/bin/datarig")).unwrap();
    symlink(&next, root.join("brew/bin/datarig")).unwrap();
    let on = on_path(&path(&["brew/bin"]), &started, &brew, None);
    assert!(on.this_first && on.others.is_empty(), "{on:?}");
    let version = |v: &str| crate::update::Version::parse(v).unwrap();
    assert_eq!(on.updated(&version("0.66.0")), Some(version("0.67.0")));
    assert_eq!(on.updated(&version("0.67.0")), None);
    assert_eq!(on.start, Some(root.join("brew/bin/datarig")), "not the folder of the running version");
    let mut again = on.clone();
    again.now = Some("0.67.0_2".into());
    assert_eq!(again.updated(&version("0.67.0")), None, "another package of the same version");
    // In no folder of the PATH, and no PATH.
    let nowhere = OnPath { now: Some("0.65.1".into()), first_known: true, ..OnPath::default() };
    assert_eq!(on_path(&path(&["missing"]), &this, &x, None), nowhere);
    assert_eq!(on_path(OsStr::new(""), &this, &x, None).this, None);
    // There too it is seen when it was updated since it started: by the environment's record, and by
    // the version that Homebrew has linked.
    std::fs::remove_file(root.join("envs/x/conda-meta/datarig-0.65.1-0.json")).unwrap();
    let record = r#"{"name":"datarig","version":"0.66.0","files":["bin/datarig"]}"#;
    put("envs/x/conda-meta/datarig-0.66.0-0.json", record, 0o644);
    let on = on_path(&path(&["missing"]), &this, &x, None);
    assert_eq!((on.updated(&version("0.65.1")), &on.start), (Some(version("0.66.0")), &None), "in its place");
    std::fs::create_dir_all(root.join("brew/opt")).unwrap();
    symlink(root.join("brew/Cellar/datarig/0.67.0"), root.join("brew/opt/datarig")).unwrap();
    let on = on_path(&path(&["missing"]), &started, &brew, None);
    assert_eq!(on.updated(&version("0.66.0")), Some(version("0.67.0")));
    // Also when the PATH has the folder of the old version, and by the PATH when that leads there.
    let old = on_path(&path(&["brew/Cellar/datarig/0.66.0_1/bin"]), &started, &brew, None);
    assert_eq!((&old.now, &old.start), (&on.now, &on.start));
    let linked = on_path(&path(&["brew/bin"]), &started, &brew, None);
    assert_eq!((&linked.now, linked.start), (&on.now, Some(root.join("brew/bin/datarig"))));
    let start = on.start.unwrap();
    assert_eq!(start, root.join("brew/opt/datarig/bin/datarig"));
    assert_eq!(std::fs::canonicalize(start).unwrap(), std::fs::canonicalize(&next).unwrap());
    // A folder whose name is not Unicode takes nothing from the others.
    let odd = <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/no/\xff/such");
    let with_odd = std::env::join_paths([odd.into(), root.join("tools")]).unwrap();
    assert_eq!(on_path(&with_odd, &this, &x, None).others.len(), 1);
    assert_eq!(path_var(None, Some(with_odd.clone())), with_odd);
    assert_eq!(path_var(Some("/a".into()), Some("/b".into())), "/a");
    assert_eq!(path_var(None, Some("/b".into())), "", "the lookup knows that one, and has it not");
    assert!(!trace.exists(), "one was run");
}

fn named(path: &str) -> Named {
    Named {
        path: path.into(),
        found: Found { install: Install::Other, home: path.into(), version: None },
        script: false,
    }
}

/// Folders that never answer: the ones after them are looked into all the same, it ends in time, and what
/// is not known is not said.
#[test]
fn a_folder_that_never_answers_holds_nothing_up() {
    let dirs: Vec<PathBuf> = ["/a", "/dead", "/b", "/dead2", "/c"].map(PathBuf::from).to_vec();
    let look = |d: &PathBuf| {
        while d.starts_with("/dead") || d.starts_with("/dead2") {
            std::thread::park();
        }
        (d != Path::new("/a")).then(|| named(d.to_str().unwrap()))
    };
    let each = Duration::from_millis(50);
    let started = Instant::now();
    let answers = ask(&dirs, look, each, Duration::from_secs(20));
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    let on = gather(dirs.clone(), answers, &named("/b").found);
    assert_eq!(on.unanswered, [Path::new("/dead"), Path::new("/dead2")]);
    assert_eq!((on.this, on.others), (Some(named("/b")), vec![named("/c")]));
    assert!(on.this_first && !on.first_known, "/dead comes before it");
    // The first one is known when all before it answered.
    let on = gather(dirs[..2].to_vec(), vec![Some(Some(named("/a"))), None], &named("/b").found);
    assert!(on.first_known && !on.this_first);
    // The time for all is over: the rest is not asked.
    let many = vec![PathBuf::from("/dead"); 50];
    let started = Instant::now();
    let answers = ask(&many, look, each, Duration::from_millis(200));
    assert!(answers.len() == 50 && answers.iter().all(Option::is_none));
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}
