use super::*;

fn detect(exe: &str, cargo_home: Option<&str>) -> Install {
    Install::detect(Path::new(exe), cargo_home.map(Path::new))
}

#[cfg(unix)]
#[test]
fn the_executable_s_folder_names_the_install() {
    let home = Some("/home/u/.cargo");
    for (exe, want) in [
        ("/opt/homebrew/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew(Tap::Own)),
        ("/usr/local/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew(Tap::Own)),
        ("/home/linuxbrew/.linuxbrew/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew(Tap::Own)),
        ("/srv/brew/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew(Tap::Own)),
        ("/home/u/.cargo/bin/datarig", Install::Source),
        ("/home/u/src/datarig/target/release/datarig", Install::Source),
        ("/home/u/src/datarig/target/debug/datarig", Install::Source),
        ("/usr/local/bin/datarig", Install::Other),
        ("/opt/homebrew/bin/datarig", Install::Other),
        ("/home/u/Downloads/datarig-0.39.0/datarig", Install::Other),
        ("/opt/Cellar/other/1.0/bin/datarig", Install::Other),
        ("/home/u/.cargo/bin/sub/datarig", Install::Other),
        ("/home/u/target/datarig", Install::Other),
        ("/home/u/Cellar", Install::Other),
    ] {
        assert_eq!(detect(exe, home), want, "{exe}");
    }
    assert_eq!(detect("/home/u/.cargo/bin/datarig", None), Install::Other);
    assert_eq!(detect("/c/bin/datarig", Some("/c")), Install::Source);
}

#[cfg(unix)]
#[test]
fn a_link_into_the_cellar_is_homebrew() {
    let d = std::env::temp_dir().join(format!("datarig-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let real = d.join("Cellar").join("datarig").join("0.39.0").join("bin");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(d.join("bin")).unwrap();
    std::fs::write(real.join("datarig"), "").unwrap();
    std::os::unix::fs::symlink(real.join("datarig"), d.join("bin").join("datarig")).unwrap();
    let exe = std::fs::canonicalize(d.join("bin").join("datarig")).unwrap();
    assert_eq!(Install::detect(&exe, None), Install::Homebrew(Tap::Own));
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(windows)]
#[test]
fn windows_paths() {
    assert_eq!(detect(r"C:\Users\u\.cargo\bin\datarig.exe", Some(r"C:\Users\u\.cargo")), Install::Source);
    assert_eq!(detect(r"C:\src\datarig\target\release\datarig.exe", None), Install::Source);
    assert_eq!(detect(r"C:\Tools\datarig\datarig.exe", Some(r"C:\Users\u\.cargo")), Install::Other);
}

#[test]
fn cargo_s_home_is_cargo_home_else_in_the_home_folder() {
    let p = |s: &str| Some(PathBuf::from(s));
    assert_eq!(cargo_home(p("/c"), p("/h")), p("/c"));
    assert_eq!(cargo_home(p(""), p("/h")), Some(Path::new("/h").join(".cargo")));
    assert_eq!(cargo_home(None, p("")), None);
    assert_eq!(cargo_home(None, None), None);
}

#[test]
fn the_running_test_is_built_from_the_source() {
    // `cargo test` runs from the `deps` folder of a folder Cargo builds into, whatever the
    // target folder is named.
    let found = Found::current(None).unwrap();
    assert_eq!(found.install, Install::Source);
    assert_eq!(found.home, std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap());
}

/// A folder for a test's files, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("datarig-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }

    /// An empty file at `rel` (its folders made), with its path.
    fn file(&self, rel: &str) -> PathBuf {
        self.text(rel, "")
    }

    /// A file at `rel` (its folders made) that says `text`, with its path.
    fn text(&self, rel: &str, text: &str) -> PathBuf {
        let p = rel.split('/').fold(self.0.clone(), |p, part| p.join(part));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_build_in_a_cargo_build_folder_of_any_name_is_from_the_source() {
    let d = Scratch::new("build-folder");
    // Cargo marks each profile folder it builds into with `.cargo-lock`: a target folder of
    // another name (`CARGO_TARGET_DIR`, `build.target-dir`), a `--target` triple, a profile
    // of its own, a separate `build.build-dir` (the binary's folder then has the mark alone).
    for profile in ["out/release", "out/debug", "out/aarch64-apple-darwin/release", "out/dist", "art/debug"] {
        d.file(&format!("{profile}/.cargo-lock"));
        let exe = d.file(&format!("{profile}/datarig"));
        assert_eq!(Install::detect(&exe, None), Install::Source, "{profile}");
    }
    // A test binary is one folder down, in `deps`.
    d.file("bd/debug/.cargo-lock");
    let test = d.file("bd/debug/deps/core-0123abcd");
    assert_eq!(Install::detect(&test, None), Install::Source);
    // A folder named as cargo names them, without the mark, is not one.
    for exe in ["dl/release/datarig", "dl/release/deps/datarig", "dl/x/.cargo-lock/datarig"] {
        let exe = d.file(exe);
        assert_eq!(Install::detect(&exe, None), Install::Other, "{}", exe.display());
    }
}

/// The record of package `name` with `files`, as conda, mamba and pixi write it (what else they
/// write is left out).
fn record(name: &str, files: &[&str]) -> String {
    serde_json::json!({ "name": name, "version": "0.65.0", "build": "h0_0", "files": files }).to_string()
}

const RECORD: &str = "conda-meta/datarig-0.65.0-h0_0.json";

fn pixi(manifest: &str, environment: &str) -> String {
    serde_json::json!({ "manifest_path": manifest, "environment_name": environment, "pixi_version": "0.87.0" })
        .to_string()
}

#[test]
fn a_conda_package_is_known_by_the_record_that_lists_this_file() {
    let d = Scratch::new("conda");
    let conda = Install::Conda(CondaTool::Any);
    for (env, file) in [("a", "bin/datarig"), ("b", "Library/bin/datarig.exe"), ("c", "datarig.exe")] {
        let exe = d.file(&format!("{env}/{file}"));
        assert_eq!(Install::detect(&exe, None), Install::Other, "{env}: no record yet");
        d.text(&format!("{env}/{RECORD}"), &record("datarig", &["share/doc/datarig/README.md", file]));
        assert_eq!(Install::detect(&exe, None), conda, "{env}");
    }
    // `conda-meta` with other packages only, one with a name that begins alike.
    let exe = d.file("other/bin/datarig");
    d.text("other/conda-meta/python-3.13.1-h0_0.json", &record("python", &["bin/python"]));
    d.text("other/conda-meta/datarig-extras-1.0-h0_0.json", &record("datarig-extras", &["bin/datarig"]));
    d.file("other/conda-meta/history");
    assert_eq!(Install::detect(&exe, None), Install::Other);
    // Records that say nothing: not JSON, no list of files.
    for text in ["", "{", "[]", r#"{"name": "datarig"}"#, r#"{"name": "datarig", "files": "bin/datarig"}"#] {
        let exe = d.file("odd/bin/datarig");
        d.text(&format!("odd/{RECORD}"), text);
        assert_eq!(Install::detect(&exe, None), Install::Other, "{text}");
    }
}

#[test]
fn a_build_inside_an_environment_that_has_the_package_is_not_the_package() {
    let d = Scratch::new("conda-source");
    d.file("env/bin/datarig");
    d.text(&format!("env/{RECORD}"), &record("datarig", &["bin/datarig"]));
    // Its source checked out into the environment's folder, and Cargo's home there.
    let built = d.file("env/target/release/datarig");
    assert_eq!(Install::detect(&built, None), Install::Source);
    let installed = d.file("env/cargo/bin/datarig");
    assert_eq!(Install::detect(&installed, Some(&d.0.join("env/cargo"))), Install::Source);
    // An archive unpacked there.
    let unpacked = d.file("env/opt/datarig");
    assert_eq!(Install::detect(&unpacked, None), Install::Other);
}

#[test]
fn pixi_global_is_known_by_its_manifest_and_named_only_with_a_plain_environment() {
    let d = Scratch::new("pixi");
    let exe = d.file("env/bin/datarig");
    d.text(&format!("env/{RECORD}"), &record("datarig", &["bin/datarig"]));
    let global = "/home/u/.pixi/manifests/pixi-global.toml";
    let named = |n: &str| Install::Conda(CondaTool::PixiGlobal(n.into()));
    let any = Install::Conda(CondaTool::Any);
    for (marker, want) in [
        (pixi(global, "datarig"), named("datarig")),
        (pixi(r"C:\Users\u\.pixi\manifests\pixi-global.toml", "my-tools_1.2"), named("my-tools_1.2")),
        (pixi("/home/u/work/pixi.toml", "default"), any.clone()),
        (pixi(global, "a; rm b"), any.clone()),
        (pixi(global, "$(x)"), any.clone()),
        (pixi(global, "--all"), any.clone()),
        (pixi(global, ""), any.clone()),
        ("not json".into(), any.clone()),
        ("{}".into(), any.clone()),
    ] {
        d.text("env/conda-meta/pixi", &marker);
        assert_eq!(Install::detect(&exe, None), want, "{marker}");
    }
}

#[cfg(unix)]
#[test]
fn a_package_is_known_through_links_from_and_to_its_environment() {
    use std::os::unix::fs::symlink;
    let d = Scratch::new("conda-links");
    let conda = Install::Conda(CondaTool::Any);
    // A link to the environment's file.
    let exe = d.file("env/bin/datarig");
    d.text(&format!("env/{RECORD}"), &record("datarig", &["bin/datarig"]));
    std::fs::create_dir_all(d.0.join("home/bin")).unwrap();
    symlink(&exe, d.0.join("home/bin/datarig")).unwrap();
    assert_eq!(Found::of(&d.0.join("home/bin/datarig"), None).install, conda);
    // The environment's file a link into the cache of packages.
    let cached = d.file("pkgs/datarig-0.65.0-h0_0/bin/datarig");
    d.text(&format!("soft/{RECORD}"), &record("datarig", &["bin/datarig"]));
    std::fs::create_dir_all(d.0.join("soft/bin")).unwrap();
    symlink(&cached, d.0.join("soft/bin/datarig")).unwrap();
    assert_eq!(Found::of(&d.0.join("soft/bin/datarig"), None).install, conda);
    assert_eq!(Found::of(&cached, None).install, Install::Other);
    // One's own link in its place, to a build from the source.
    let built = d.file("src/target/release/datarig");
    std::fs::remove_file(d.0.join("soft/bin/datarig")).unwrap();
    symlink(&built, d.0.join("soft/bin/datarig")).unwrap();
    assert_eq!(Found::of(&d.0.join("soft/bin/datarig"), None).install, Install::Source);
}

#[test]
fn the_receipt_names_the_tap() {
    let d = Scratch::new("tap");
    let exe = d.file("Cellar/datarig/0.65.0/bin/datarig");
    assert_eq!(Install::detect(&exe, None), Install::Homebrew(Tap::Own), "no receipt");
    let receipt =
        |tap: serde_json::Value| serde_json::json!({ "source": { "tap": tap, "spec": "stable" } }).to_string();
    for (text, want) in [
        (receipt("dokadev/tap".into()), Tap::Own),
        (receipt("homebrew/core".into()), Tap::Core),
        (receipt("some-one/my_tap.2".into()), Tap::Other("some-one/my_tap.2".into())),
        (receipt(serde_json::Value::Null), Tap::Own),
        (receipt("".into()), Tap::Own),
        (receipt("tap".into()), Tap::Own),
        (receipt("a/b/c".into()), Tap::Own),
        (receipt("a/b; rm c".into()), Tap::Own),
        (receipt("--x/b".into()), Tap::Own),
        ("{}".into(), Tap::Own),
        ("not json".into(), Tap::Own),
    ] {
        d.text("Cellar/datarig/0.65.0/INSTALL_RECEIPT.json", &text);
        assert_eq!(Install::detect(&exe, None), Install::Homebrew(want), "{text}");
    }
    // Another version's receipt is not this one's.
    let old = d.file("Cellar/datarig/0.64.0/bin/datarig");
    d.text("Cellar/datarig/0.65.0/INSTALL_RECEIPT.json", &receipt("homebrew/core".into()));
    assert_eq!(Install::detect(&old, None), Install::Homebrew(Tap::Own));
}

#[test]
fn each_install_has_its_way_to_update() {
    let commands = |c: &[&str]| Way::Commands(c.iter().map(|c| c.to_string()).collect());
    for (install, way, later) in [
        (Install::Homebrew(Tap::Own), commands(&["brew upgrade dokadev/tap/datarig"]), false),
        (Install::Homebrew(Tap::Core), commands(&["brew upgrade datarig"]), true),
        (Install::Homebrew(Tap::Other("a/b".into())), commands(&["brew upgrade a/b/datarig"]), true),
        (Install::Conda(CondaTool::PixiGlobal("rig".into())), commands(&["pixi global update rig"]), true),
        (Install::Conda(CondaTool::Any), Way::CondaPackage, true),
        (Install::Source, commands(&["git pull", "cargo install --locked --path crates/tui"]), false),
        (Install::Other, Way::Download, false),
    ] {
        assert_eq!(install.update(), Update { way, later }, "{install:?}");
    }
}

#[cfg(unix)]
#[test]
fn an_install_keeps_its_place_when_it_is_updated() {
    let d = Scratch::new("home");
    let root = std::fs::canonicalize(&d.0).unwrap();
    let put = |path: &str, text: &str| {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    };
    let link = |to: &Path, at: &str| {
        let at = root.join(at);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&at);
        std::os::unix::fs::symlink(to, &at).unwrap();
        at
    };
    let home = |started: &Path| Found::of(started, None).home;
    // Homebrew: by its link, by a link to that, and in the next version's folder.
    for version in ["0.66.0", "0.67.0"] {
        let exe = put(&format!("brew/Cellar/datarig/{version}/bin/datarig"), "");
        let bin = link(&exe, "brew/bin/datarig");
        let own = link(&bin, "me/bin/dr");
        for started in [&exe, &bin, &own] {
            assert_eq!(home(started), root.join("brew/Cellar/datarig"), "{version} {}", started.display());
        }
    }
    // A conda environment, by a link to its folder too.
    for version in ["0.66.0", "0.67.0"] {
        let exe = put("envs/x/bin/datarig", version);
        let _ = std::fs::remove_dir_all(root.join("envs/x/conda-meta"));
        let record = r#"{"name": "datarig", "files": ["bin/datarig"]}"#;
        put(&format!("envs/x/conda-meta/datarig-{version}-0.json"), record);
        link(&root.join("envs/x"), "current");
        for started in [exe, root.join("current/bin/datarig")] {
            assert_eq!(home(&started), root.join("envs/x"), "{version} {}", started.display());
        }
    }
    // Anything else is the program: replaced in its place it is the same, moved it is another.
    let exe = put("tools/datarig", "1");
    put("tools/datarig", "2");
    assert_eq!((home(&exe), home(&link(&exe, "bin/datarig"))), (exe.clone(), exe.clone()));
    let moved = root.join("tools/datarig-old");
    std::fs::rename(&exe, &moved).unwrap();
    assert_eq!(home(&moved), moved);
}

#[test]
fn on_windows_neither_case_nor_slashes_make_another_install() {
    let one = r"C:\Tools\datarig\datarig.exe";
    for other in [r"c:\tools\DATARIG\datarig.exe", "C:/Tools/datarig/datarig.exe", r"\\?\C:\Tools\datarig\datarig.exe"]
    {
        assert!(same(one, other, true) && !same(one, other, false), "{other}");
    }
    assert!(same(r"\\?\UNC\server\share\datarig.exe", r"\\Server\share\datarig.exe", true));
    assert!(!same(one, r"C:\Tools\datarig2\datarig.exe", true));
    assert_eq!(kept(r"\\?\C:\Tools\datarig.exe", true), r"C:\Tools\datarig.exe");
    assert!(same("/opt/a", "/opt/a", false) && !same("/opt/a", "/opt/A", false));
    assert_eq!(kept("/opt/a", false), "/opt/a");
}

/// A folder for each kind of install, some of them on a `PATH`.
#[cfg(unix)]
#[test]
fn the_path_names_each_other_install_once_and_only_a_recorded_version() {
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
    std::fs::create_dir_all(root.join("folder/datarig")).unwrap();
    symlink(root.join("gone"), root.join("folder/other")).unwrap();
    let path = |dirs: &[&str]| std::env::join_paths(dirs.iter().map(|d| root.join(d))).unwrap();
    let this = Found::of(&root.join("envs/x/bin/datarig"), None);
    let all = ["missing", "notes", "folder", "links", "envs/x/bin", "tools", "brew/bin", "envs/odd/bin", "envs/x/bin"];
    let on = on_path(&path(&all), &this, None);
    assert_eq!(on.this.as_ref().unwrap().path, root.join("envs/x/bin/datarig"));
    assert!(!on.this_first);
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
    assert!(on_path(&path(&["envs/x/bin", "tools"]), &this, None).this_first);
    // Updated since it started, the running one is still the same install.
    let started = Found::of(&brew, None);
    let next = put("brew/Cellar/datarig/0.67.0/bin/datarig", &program, 0o755);
    std::fs::remove_file(root.join("brew/bin/datarig")).unwrap();
    symlink(&next, root.join("brew/bin/datarig")).unwrap();
    let on = on_path(&path(&["brew/bin"]), &started, None);
    assert!(on.this_first && on.others.is_empty(), "{on:?}");
    let version = |v: &str| super::super::Version::parse(v).unwrap();
    assert_eq!(on.updated(&version("0.66.0")), Some(version("0.67.0")));
    assert_eq!(on.updated(&version("0.67.0")), None);
    let mut again = on.clone();
    again.this.as_mut().unwrap().found.version = Some("0.67.0_2".into());
    assert_eq!(again.updated(&version("0.67.0")), None, "another package of the same version");
    // In no folder of the PATH, and no PATH.
    assert_eq!(on_path(&path(&["missing"]), &this, None), OnPath::default());
    assert_eq!(on_path(std::ffi::OsStr::new(""), &this, None).this, None);
    assert!(!trace.exists(), "one was run");
}
