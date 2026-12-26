//! How this datarig was installed, from where its executable is and what the package manager wrote
//! next to it, so an update names the way that fits ([`Install::update`]). When it is not clear,
//! it is [`Install::Other`]: a download, never a wrong command.
//!
//! A name read from a file goes into a command only when it is a plain one ([`plain`]): the
//! command is made to be pasted into a shell.

use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// The command that updates an install from datarig's own Homebrew tap (the full name: never
/// another formula's).
pub const BREW_COMMAND: &str = "brew upgrade dokadev/tap/datarig";

/// datarig's own Homebrew tap.
const OWN_TAP: &str = "dokadev/tap";

/// The commands that update a build from the source, run in its folder.
pub const SOURCE_COMMANDS: [&str; 2] = ["git pull", "cargo install --locked --path crates/tui"];

/// The page of the latest release, with its archives.
pub const RELEASES_URL: &str = "https://github.com/DokaDev/datarig/releases/latest";

/// What's new on the docs site.
pub const WHATS_NEW_URL: &str = "https://dokadev.github.io/datarig/whats-new.html";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// In a Homebrew `Cellar/datarig/` (any prefix).
    Homebrew(Tap),
    /// A package in a conda environment, whose record there lists this executable
    /// ([`conda_package`]).
    Conda(CondaTool),
    /// Built from the source: in Cargo's `bin` folder, in a `target/release` or `target/debug`
    /// folder, or in a folder Cargo builds into whatever its name ([`cargo_build_folder`]).
    Source,
    /// Anything else: an archive from a release, or not known.
    Other,
}

/// The Homebrew tap a formula came from, as the install's receipt says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tap {
    /// datarig's own, also when the receipt does not say.
    Own,
    /// `homebrew/core`.
    Core,
    /// Another one, `user/repository`.
    Other(String),
}

/// What manages a conda environment, as far as it can be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CondaTool {
    /// `pixi global`, in its environment of this name.
    PixiGlobal(String),
    /// conda, mamba, or pixi for a project: conda and mamba leave the same traces.
    Any,
}

/// How an install is updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub way: Way,
    /// The package is made after the release, by others or later: it may not be there yet.
    pub later: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// These commands, one after another.
    Commands(Vec<String>),
    /// The conda package, with the tool that manages its environment (it is not known which).
    CondaPackage,
    /// An archive from [`RELEASES_URL`].
    Download,
}

impl Install {
    /// How this install is updated: the one place that says it for each kind.
    pub fn update(&self) -> Update {
        let commands =
            |c: &[&str], later| Update { way: Way::Commands(c.iter().map(|c| c.to_string()).collect()), later };
        match self {
            Install::Homebrew(Tap::Own) => commands(&[BREW_COMMAND], false),
            Install::Homebrew(Tap::Core) => commands(&["brew upgrade datarig"], true),
            Install::Homebrew(Tap::Other(tap)) => commands(&[&format!("brew upgrade {tap}/datarig")], true),
            Install::Conda(CondaTool::PixiGlobal(env)) => commands(&[&format!("pixi global update {env}")], true),
            Install::Conda(CondaTool::Any) => Update { way: Way::CondaPackage, later: true },
            Install::Source => commands(&SOURCE_COMMANDS, false),
            Install::Other => Update { way: Way::Download, later: false },
        }
    }

    /// For the running executable, with Cargo's home `cargo_home` (both with their links
    /// followed).
    pub fn current(cargo_home: Option<&Path>) -> Self {
        let Ok(started) = std::env::current_exe() else { return Install::Other };
        let cargo_home = cargo_home.map(|h| std::fs::canonicalize(h).unwrap_or_else(|_| h.to_path_buf()));
        Self::of(&started, cargo_home.as_deref())
    }

    /// For the executable started as `started`: where its links lead, else where it was started
    /// (a conda environment may link its files from the cache of packages; Linux gives the path
    /// with the links followed, and there such an install is not recognised).
    fn of(started: &Path, cargo_home: Option<&Path>) -> Self {
        let exe = std::fs::canonicalize(started).unwrap_or_else(|_| started.to_path_buf());
        match Self::detect(&exe, cargo_home) {
            Install::Other => conda_package(started).map_or(Install::Other, Install::Conda),
            known => known,
        }
    }

    /// For the executable `exe` (its links already followed) with Cargo's home `cargo_home`.
    pub fn detect(exe: &Path, cargo_home: Option<&Path>) -> Self {
        let names: Vec<_> =
            exe.components().filter_map(|c| if let Component::Normal(n) = c { n.to_str() } else { None }).collect();
        let follows = |a: &str, b: &[&str]| names.windows(2).any(|w| w[0] == a && b.contains(&w[1]));
        if follows("Cellar", &["datarig"]) {
            return Install::Homebrew(tap(exe));
        }
        if let Some(tool) = conda_package(exe) {
            return Install::Conda(tool);
        }
        if cargo_home.is_some_and(|h| exe.parent() == Some(&h.join("bin")))
            || follows("target", &["release", "debug"])
            || exe.parent().is_some_and(cargo_build_folder)
        {
            return Install::Source;
        }
        Install::Other
    }
}

/// The tap of the Homebrew install that `exe` is in: from `INSTALL_RECEIPT.json` in the folder of
/// its version (`Cellar/datarig/<version>`). [`Tap::Own`] when it does not say one, or not in a
/// plain form.
fn tap(exe: &Path) -> Tap {
    let is = |p: Option<&Path>, name: &str| p.and_then(Path::file_name).is_some_and(|n| n == name);
    let version = exe.ancestors().find(|d| {
        let formula = d.parent();
        is(formula, "datarig") && is(formula.and_then(Path::parent), "Cellar")
    });
    let receipt = version.and_then(|d| json(&d.join("INSTALL_RECEIPT.json")));
    let name = receipt.as_ref().and_then(|r| r.get("source")?.get("tap")?.as_str());
    match name {
        Some("homebrew/core") => Tap::Core,
        Some(name) if name != OWN_TAP && name.split('/').count() == 2 && name.split('/').all(plain) => {
            Tap::Other(name.to_string())
        }
        _ => Tap::Own,
    }
}

/// What manages the conda environment that has `exe` from its package datarig: the environment's
/// `conda-meta` has a record of the package, and the record lists this very file. A build from the
/// source inside the environment is in no record, whatever else is installed there.
///
/// Neither `CONDA_PREFIX` nor a folder's name says it: both are there for other programs too.
fn conda_package(exe: &Path) -> Option<CondaTool> {
    // The deepest place of a program in an environment is `Library/bin` (Windows).
    let meta = exe.ancestors().skip(1).take(3).find_map(|prefix| {
        let file = exe.strip_prefix(prefix).ok()?.to_str()?.replace('\\', "/");
        let meta = prefix.join("conda-meta");
        let records = std::fs::read_dir(&meta).ok()?;
        let record = records.filter_map(Result::ok).map(|e| e.path()).filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("datarig-") && n.ends_with(".json"))
        });
        let mut record = record.filter_map(|p| json(&p));
        record.any(|r| lists(&r, &file)).then_some(meta)
    })?;
    // pixi says which of its manifests made the environment; `pixi global` has one of its own.
    let pixi = json(&meta.join("pixi"));
    let text = |key: &str| pixi.as_ref().and_then(|p| p.get(key)?.as_str());
    let global = text("manifest_path").is_some_and(|p| p.rsplit(['/', '\\']).next() == Some("pixi-global.toml"));
    Some(match text("environment_name") {
        Some(name) if global && plain(name) => CondaTool::PixiGlobal(name.to_string()),
        _ => CondaTool::Any,
    })
}

/// Whether `record` (of `conda-meta`) is of the package datarig and lists `file`, a path from the
/// environment's folder with `/`.
fn lists(record: &Value, file: &str) -> bool {
    let same = |f: &str| if cfg!(windows) { f.eq_ignore_ascii_case(file) } else { f == file };
    record.get("name").and_then(Value::as_str) == Some("datarig")
        && record
            .get("files")
            .and_then(Value::as_array)
            .is_some_and(|files| files.iter().filter_map(Value::as_str).any(same))
}

/// Whether `name` can stand in a command as it is: letters, digits, `-`, `_` and `.`, a letter or
/// a digit first (an option starts with `-`).
fn plain(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The JSON of the file `path`; `None` when there is none, or not one of a size such a file has.
fn json(path: &Path) -> Option<Value> {
    const MOST: u64 = 4 * 1024 * 1024;
    std::fs::metadata(path).ok().filter(|m| m.is_file() && m.len() <= MOST)?;
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Whether `dir` is a folder Cargo builds into, read from the disk: Cargo marks each profile
/// folder with a file `.cargo-lock`, whatever the target folder is named (`CARGO_TARGET_DIR`,
/// `build.target-dir`), with a `--target` triple, a profile of its own, or a separate
/// `build.build-dir` (where the binary's folder has the mark alone). A test binary is in its
/// `deps` folder.
fn cargo_build_folder(dir: &Path) -> bool {
    let marked = |d: &Path| d.join(".cargo-lock").is_file();
    marked(dir) || (dir.file_name().is_some_and(|n| n == "deps") && dir.parent().is_some_and(marked))
}

/// Cargo's home: `CARGO_HOME` (`cargo_home_var`), else `.cargo` in the home folder. Empty values
/// count as not set.
pub fn cargo_home(cargo_home_var: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let set = |p: Option<PathBuf>| p.filter(|p| !p.as_os_str().is_empty());
    set(cargo_home_var).or_else(|| set(home).map(|h| h.join(".cargo")))
}

#[cfg(test)]
mod tests;
