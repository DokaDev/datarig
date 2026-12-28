//! The programs named datarig in the folders of the `PATH`. They are looked at, never run.
//!
//! A folder there may be on a network that does not answer, and a call to the system about it then does
//! not come back. So the folders are looked into on threads of their own, which are left alone when they
//! hang ([`ask`]), and the answer says which folders it is without ([`OnPath::unanswered`]).

use super::{Found, Install, conda, plain, same, text};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How long one folder may take to answer.
pub const EACH: Duration = Duration::from_millis(500);

/// How long all of them may take.
pub const ALL: Duration = Duration::from_secs(2);

/// A program named datarig in a folder of the `PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// By the folder as the `PATH` has it.
    pub path: PathBuf,
    pub found: Found,
    /// It is a script, of which it is not known what it starts.
    pub script: bool,
}

/// The datarigs that the `PATH` has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnPath {
    /// The first one that is the install asked about.
    pub this: Option<Named>,
    /// The other programs, each install once, in the order of the `PATH`.
    pub others: Vec<Named>,
    /// The first of all is the install asked about.
    pub this_first: bool,
    /// Every folder before the first one answered, so it is the first.
    pub first_known: bool,
    /// The folders that did not answer in time.
    pub unanswered: Vec<PathBuf>,
    /// The version that the install asked about has on the disk now, as recorded: where the `PATH` has
    /// it, else where it runs from.
    pub now: Option<String>,
    /// What starts that version, where it is not certain that the path of the running one does: Homebrew
    /// keeps each version in a folder of its own, and the running one may be started by that.
    pub start: Option<PathBuf>,
}

impl OnPath {
    /// The version that this install has on the disk now, when that is not `running`: it was updated
    /// since it started.
    pub fn updated(&self, running: &super::super::Version) -> Option<super::super::Version> {
        // Homebrew's `0.66.0_1` is the second package of 0.66.0.
        let version = super::super::Version::parse(self.now.as_deref()?.split('_').next()?)?;
        (version != *running).then_some(version)
    }
}

/// The programs named datarig in the folders of `path` (the `PATH`), for the install `this`, whose
/// program is `exe`. A link to a program already named is not another one. An install in no folder of the
/// `PATH`, such as one in a conda environment that is not active, is not found.
///
/// It takes little more than [`ALL`] at most.
pub fn on_path(path: &OsStr, this: &Found, exe: &Path, cargo_home: Option<PathBuf>) -> OnPath {
    let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
    let cargo = OnceLock::new();
    let look = move |dir: &PathBuf| {
        let real = |h: &PathBuf| std::fs::canonicalize(h).unwrap_or_else(|_| h.clone());
        named_in(dir, cargo.get_or_init(|| cargo_home.as_ref().map(real)).as_deref())
    };
    let answers = ask(&dirs, look, EACH, ALL);
    let mut out = gather(dirs, answers, this);
    let named = out.this.as_ref().and_then(|t| Some((t.found.version.clone()?, t.path.clone())));
    let recorded = || {
        let own = [(this.clone(), exe.to_path_buf())];
        ask(&own, |(this, exe)| recorded_now(this, exe), EACH, EACH).pop().flatten().flatten()
    };
    let now = match (&this.install, named) {
        // The `PATH` may have the folder of one version, which need not be the one that is linked.
        (Install::Homebrew(_), named) => match (recorded(), named) {
            (Some((version, _)), Some(named)) if named.0 == version => Some(named),
            (recorded, named) => recorded.or(named),
        },
        (_, Some(named)) => Some(named),
        (_, None) => recorded(),
    };
    if let Some((version, path)) = now {
        out.now = Some(version);
        out.start = matches!(this.install, Install::Homebrew(_)).then_some(path);
    }
    out
}

/// What the folders `dirs` answered (`None`: nothing in time), for the install `this`.
fn gather(dirs: Vec<PathBuf>, answers: Vec<Option<Option<Named>>>, this: &Found) -> OnPath {
    let mut out = OnPath { first_known: true, ..OnPath::default() };
    for (dir, answer) in dirs.into_iter().zip(answers) {
        let nothing = out.this.is_none() && out.others.is_empty();
        let named = match answer {
            Some(Some(named)) => named,
            Some(None) => continue,
            None => {
                out.first_known &= !nothing;
                out.unanswered.push(dir);
                continue;
            }
        };
        // By its place, not by the file: it may have been updated since this one started.
        let is = |f: &Found| same(&text(&f.home), &text(&named.found.home), cfg!(windows));
        if is(this) {
            out.this_first |= nothing;
            out.this.get_or_insert(named);
        } else if !out.others.iter().any(|o| is(&o.found)) {
            out.others.push(named);
        }
    }
    out
}

/// What `look` says of each of `items`, asked one after another on another thread; `None` for one that did
/// not answer within `each`, or was not asked as `all` was over. A thread that hangs is left alone, and the
/// items after it are asked on a new one: nothing waits for it, nor does the end of the process.
fn ask<I, T>(
    items: &[I],
    look: impl Fn(&I) -> T + Send + Sync + 'static,
    each: Duration,
    all: Duration,
) -> Vec<Option<T>>
where
    I: Clone + Send + 'static,
    T: Send + 'static,
{
    let look = Arc::new(look);
    let start = |from: usize| -> Option<Receiver<T>> {
        let (tx, rx) = channel();
        let (look, items) = (look.clone(), items[from..].to_vec());
        let run = move || items.iter().map(|i| look(i)).try_for_each(|t| tx.send(t));
        std::thread::Builder::new().name("installs".into()).spawn(run).ok().map(|_| rx)
    };
    let until = Instant::now() + all;
    let mut out: Vec<Option<T>> = Vec::new();
    let mut from = None;
    while out.len() < items.len() {
        let left = until.saturating_duration_since(Instant::now());
        if from.is_none() && !left.is_zero() {
            from = start(out.len());
        }
        let answer = from.as_ref().and_then(|rx| rx.recv_timeout(each.min(left)).ok());
        if answer.is_none() {
            from = None;
        }
        out.push(answer);
    }
    out
}

/// The program named datarig in the folder `dir`, if a shell of this user would run it.
fn named_in(dir: &Path, cargo_home: Option<&Path>) -> Option<Named> {
    let path = dir.join(format!("datarig{}", std::env::consts::EXE_SUFFIX));
    if !runs(&path) {
        return None;
    }
    let found = Found::of(&path, cargo_home);
    let mut start = [0; 2];
    let script = found.install == Install::Other
        && std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut start)).is_ok_and(|()| &start == b"#!");
    Some(Named { path, found, script })
}

/// Whether a shell of this user would run the file at `path`.
fn runs(path: &Path) -> bool {
    #[cfg(unix)]
    let may = rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok();
    #[cfg(not(unix))]
    let may = true;
    may && std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// The version that the install `this`, whose program is `exe`, has now by its record, and the path of
/// its program.
fn recorded_now(this: &Found, exe: &Path) -> Option<(String, PathBuf)> {
    match this.install {
        Install::Conda(_) => Some((conda(exe)?.version?, exe.to_path_buf())),
        // `<prefix>/opt/datarig` leads to the folder of the version that is linked.
        Install::Homebrew(_) => {
            let link = this.home.parent()?.parent()?.join("opt").join("datarig");
            let linked = std::fs::canonicalize(&link).ok()?;
            let version = linked.strip_prefix(&this.home).ok()?.to_str().filter(|v| plain(v))?;
            Some((version.to_string(), link.join("bin").join("datarig")))
        }
        Install::Source | Install::Other => None,
    }
}

/// The `PATH` as the system has it (`os`), or as datarig's own lookup of variables gives it (`text`),
/// which knows no text that is not Unicode.
pub fn path_var(text: Option<String>, os: Option<OsString>) -> OsString {
    let odd = os.filter(|p| p.to_str().is_none());
    text.map(Into::into).or(odd).unwrap_or_default()
}

#[cfg(test)]
mod tests;
