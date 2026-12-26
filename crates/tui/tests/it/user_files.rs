//! Every file the user names is opened through `datarig_core::held`: closing any descriptor of a
//! SQLite file drops the locks a session has on it, and a commit can then write over what another
//! program saved (#1212). This finds a direct open in the program's sources outside the places
//! below, which open only files the user cannot take a database for.

use std::path::{Path, PathBuf};

/// What opens a file, or replaces one by a name, without asking.
const DIRECT: [&str; 7] = [
    "File::open(",
    "OpenOptions::new(",
    "File::options(",
    "fs::read(",
    "fs::read_to_string(",
    "fs::copy(",
    "fs::write(",
];

/// The sources that may, each with the files it opens so.
const ALLOWED: &[(&str, &str)] = &[
    ("core/src/held.rs", "the one way itself"),
    ("core/src/config.rs", "the configuration, named on the command line or at its place"),
    ("core/src/fault.rs", "errors.log"),
    ("core/src/fsutil.rs", "new files of the program's, and folders"),
    ("core/src/migrate.rs", "the configuration's backup"),
    ("core/src/paths.rs", "the program's own state"),
    ("core/src/results/spill.rs", "the results' spill files"),
    ("core/src/scripts.rs", "the saved queries' index"),
    ("core/src/secret/file.rs", "the passwords' file"),
    ("core/src/secret/log.rs", "the passwords' log"),
    ("core/src/secret/offer.rs", "the program's own state"),
    ("core/src/shown.rs", "the program's own state"),
    ("core/src/theme.rs", "a theme of the themes' folder"),
    ("core/src/update.rs", "update.toml"),
    ("core/src/update/install.rs", "the package manager's record of this installation"),
    ("core/src/usage.rs", "usage.toml"),
    ("core/src/workspace.rs", "the program's own state"),
    ("tui/src/app/chooser.rs", "the trash of the consoles"),
    ("tui/src/app/export.rs", "the new `.partial` file of an export"),
    ("tui/src/bench.rs", "the statistics of a benchmark"),
    ("tui/src/external.rs", "the temporary file for the external editor"),
    ("tui/src/theme/authoring.rs", "a theme of the themes' folder"),
    // Named in a profile, but nobody has a key or a certificate that is an open database.
    ("drivers/mysql/src/server_key.rs", "the server's public key"),
    ("ssh/src/keys.rs", "an SSH key and its certificate"),
    ("ssh/src/known_hosts.rs", "the known hosts"),
    ("tls/src/lib.rs", "certificates and their keys"),
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
        let (path, name) = (e.path(), e.file_name());
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name != "tests" && name != "target" && name != "bench" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && name != "build.rs" {
            out.push(path);
        }
    }
}

/// The direct opens of `text`, by line; its tests, at the end, are left out.
fn direct(text: &str) -> Vec<usize> {
    let lines = text.lines().take_while(|l| !l.starts_with("#[cfg(test)]"));
    let opens = |l: &str| !l.trim_start().starts_with("//") && DIRECT.iter().any(|d| l.contains(d));
    lines.enumerate().filter(|(_, l)| opens(l)).map(|(i, _)| i + 1).collect()
}

#[test]
fn every_file_the_user_names_is_opened_through_held() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    sources(crates, &mut files);
    assert!(files.len() > 200, "the sources are there");
    let mut wrong = Vec::new();
    let mut used = Vec::new();
    for path in files {
        let name = path.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        let found = direct(&std::fs::read_to_string(&path).unwrap());
        match ALLOWED.iter().find(|(f, _)| *f == name) {
            Some((f, _)) if !found.is_empty() => used.push(*f),
            Some(_) => {}
            None => wrong.extend(found.iter().map(|l| format!("{name}:{l}"))),
        }
    }
    assert!(wrong.is_empty(), "opened directly, not through datarig_core::held: {wrong:#?}");
    let idle: Vec<&str> = ALLOWED.iter().map(|(f, _)| *f).filter(|f| !used.contains(f)).collect();
    assert!(idle.is_empty(), "allowed, and opens nothing: {idle:?}");
}

#[test]
fn a_direct_open_is_found() {
    let text = "let f = File::open(path)?;\n// File::open(x)\nheld::open(p)?;\nstd::fs::read(p)?;\n#[cfg(test)]\nfs::copy(a, b);\n";
    assert_eq!(direct(text), [1, 4]);
}
