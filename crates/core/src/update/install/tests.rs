use super::*;

fn detect(exe: &str, cargo_home: Option<&str>) -> Install {
    Install::detect(Path::new(exe), cargo_home.map(Path::new))
}

#[cfg(unix)]
#[test]
fn the_executable_s_folder_names_the_install() {
    let home = Some("/home/u/.cargo");
    for (exe, want) in [
        ("/opt/homebrew/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew),
        ("/usr/local/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew),
        ("/home/linuxbrew/.linuxbrew/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew),
        ("/srv/brew/Cellar/datarig/0.39.0/bin/datarig", Install::Homebrew),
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
    assert_eq!(Install::detect(&exe, None), Install::Homebrew);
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
    assert_eq!(Install::current(None), Install::Source);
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
        let p = rel.split('/').fold(self.0.clone(), |p, part| p.join(part));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "").unwrap();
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
