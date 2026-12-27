//! Update check and What's new: the facts kept in `<state>/update.toml` and the decisions made
//! from them, with no network and no screen.
//!
//! Once a day at most, datarig asks GitHub for its latest release ([`release`]); the answer is
//! kept in the file, and the next start tells about a newer version from it. That is shared by
//! all installs of datarig on the machine. For each install, told apart by its folder
//! ([`install::Found::home`]), the file keeps the newest version that ran, so What's new ([`notes`])
//! shows once after its update, and what the user answered to its notice:
//!
//! ```toml
//! last_attempt = 2026-11-06T09:12:00Z
//! result = "ok"
//! etag = "W/\"5d1c\""
//! latest = "0.39.1"
//! latest_date = 2026-11-10
//! summary = "The result grid sums a selected range on the status line."
//!
//! [[installs]]
//! path = "/opt/homebrew/Cellar/datarig"
//! seen = "0.39.0"
//! skipped = "0.39.1"
//! reminded = { version = "0.39.1", at = 2026-11-06T09:13:00Z }
//! used = 2026-11-06
//! ```
//!
//! The paths can hold the user's name; the file never leaves the machine. A file that is not there
//! knows nothing yet. A file that is there but cannot be read, or has a shared value this version
//! cannot read, is unknown: no check, no notice, no automatic What's new, and it is never written
//! over. So is, for its install alone, an entry with such a value. Keys this version does not know
//! are kept as they are when the file is written.
//!
//! `older_ran` at the top: a version from before 0.66.0 ran on this machine that left no `seen` there
//! ([`State::sqlite_waits_to_tell`]).
//!
//! Versions before 0.66.0 have `seen`, `skipped`, `reminded` and `tell_sqlite_waits` for all
//! installs together, at the top of the file. An install without an entry starts from them
//! ([`State::first`]); they are never written any more, and stay for such a version beside this one.
//!
//! Several datarigs may run at a time: each write takes the file as it is at that moment and
//! changes only what it is about ([`change`]).

pub mod install;
pub mod notes;
pub mod proxy;
pub mod release;
mod version;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::fsutil::ChangeError;
use jiff::{SignedDuration, Timestamp};
use toml_edit::{Datetime, DocumentMut, InlineTable, Item, Table, TableLike, Value};

pub use release::Release;
pub use version::Version;

/// The file's name, in the state directory.
pub const FILE: &str = "update.toml";

/// The host asked.
pub const HOST: &str = "api.github.com";

/// The address asked.
pub const URL: &str = "https://api.github.com/repos/DokaDev/datarig/releases/latest";

/// The `User-Agent` sent: the same for every version, so it tells nothing about the user.
pub const USER_AGENT: &str = "datarig";

/// At most one attempt in this long, whether it got an answer or not.
pub const INTERVAL: SignedDuration = SignedDuration::from_hours(24);

/// A notice closed without skipping its version comes back after this long.
pub const REMIND_AFTER: SignedDuration = SignedDuration::from_hours(7 * 24);

/// A time further ahead than this is a clock that went back: it does not hold anything off.
pub const CLOCK_SLACK: SignedDuration = SignedDuration::from_hours(1);

/// How the last attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// An answer with a release.
    Ok,
    /// The release had not changed since the last answer (`304`).
    NotModified,
    /// No connection (no network, a name that did not resolve, refused).
    Unreachable,
    /// No answer in time.
    TimedOut,
    /// The server's certificate was not trusted.
    Tls,
    /// A proxy that cannot be used is set, or the proxy refused.
    Proxy,
    /// GitHub limits requests from this address for now.
    RateLimited,
    /// An answer that is not a release.
    BadAnswer,
    /// A value a newer version wrote; kept as it is.
    Other,
}

impl Outcome {
    const NAMES: [(Outcome, &'static str); 8] = [
        (Outcome::Ok, "ok"),
        (Outcome::NotModified, "not_modified"),
        (Outcome::Unreachable, "unreachable"),
        (Outcome::TimedOut, "timed_out"),
        (Outcome::Tls, "tls"),
        (Outcome::Proxy, "proxy"),
        (Outcome::RateLimited, "rate_limited"),
        (Outcome::BadAnswer, "bad_answer"),
    ];

    /// The name in the file; `None` for [`Outcome::Other`].
    pub fn name(self) -> Option<&'static str> {
        Self::NAMES.iter().find(|(o, _)| *o == self).map(|(_, n)| *n)
    }

    fn from_name(name: &str) -> Self {
        Self::NAMES.iter().find(|(_, n)| *n == name).map_or(Outcome::Other, |(o, _)| *o)
    }

    /// The attempt learnt the latest release.
    pub fn succeeded(self) -> bool {
        matches!(self, Outcome::Ok | Outcome::NotModified)
    }
}

/// How many installs the file keeps: with one more, the one not used for longest goes.
pub const INSTALLS: usize = 64;

/// What is kept for one install.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
    /// The newest version that ran (What's new).
    pub seen: Option<Version>,
    /// The version the user chose not to be told about.
    pub skipped: Option<Version>,
    /// The version whose notice was last shown or closed, and when.
    pub reminded: Option<(Version, Timestamp)>,
    /// The user was told in this install that writes to SQLite files wait for a commit.
    pub sqlite_waits_told: bool,
    /// The day it last ran, `YYYY-MM-DD`.
    pub used: Option<String>,
}

/// What the file says, to one install.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// When the last attempt started (written before it is sent).
    pub last_attempt: Option<Timestamp>,
    /// How it ended; `None` while it has not (or never ran).
    pub result: Option<Outcome>,
    /// GitHub's tag for the last answer, sent back so an unchanged release answers `304`.
    pub etag: Option<String>,
    /// The latest release known.
    pub latest: Option<Version>,
    /// Its date, `YYYY-MM-DD`.
    pub latest_date: Option<String>,
    /// The one line that opens its notes.
    pub summary: Option<String>,
    /// What is kept for this install; `None`: its entry cannot be read, or it is not known which
    /// install it is. Then nothing is shown by itself, and nothing is kept.
    pub own: Option<Own>,
    /// This install has no entry yet: `own` starts from what the rest of the file says.
    pub first: bool,
    /// A version before 0.66.0 ran on this machine.
    pub older_ran: bool,
    /// The file has something in it, but no install has an entry.
    pub no_entries: bool,
    /// There was nothing in the file.
    pub empty: bool,
}

/// A start of datarig, for [`State::take_whats_new`].
#[derive(Clone, Copy, Debug)]
pub struct Start<'a> {
    pub running: Version,
    /// This machine used datarig before (the first steps are done or a workspace is kept), so nothing
    /// kept is an update from a version before What's new, not a first start.
    pub existing: bool,
    /// `[updates] whats_new`.
    pub on: bool,
    /// Notes cannot show now; then nothing is taken.
    pub later: bool,
    /// `YYYY-MM-DD`.
    pub today: &'a str,
}

/// What an attempt learnt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A release, with GitHub's tag for it when there was one.
    Release(Release, Option<String>),
    /// Unchanged since the tag sent.
    NotModified,
    /// No release learnt.
    Failed(Outcome),
}

impl State {
    /// Whether this install's user is still to be told that writes to SQLite files wait for a commit,
    /// which they do since 0.65.0.
    ///
    /// It is about the user's data, so it is never missing in an install that may come from an earlier
    /// version. The file does not say which version an install had before it got an entry. So it is told
    /// in each install once, wherever a version before 0.66.0 ran on the machine, also if that was 0.65
    /// and has told it. It is never told on a machine that only had 0.66.0 or later.
    pub fn sqlite_waits_to_tell(&self, start: &Start) -> bool {
        !self.own.as_ref().is_some_and(|o| o.sqlite_waits_told) && self.may_be_older(start)
    }

    /// Whether a version before 0.66.0 may have run on this machine: one left what it kept, or datarig
    /// was used and no install has an entry.
    fn may_be_older(&self, start: &Start) -> bool {
        self.older_ran || self.no_entries || (self.empty && start.existing)
    }

    /// The version of `start` is the newest of this install that ran from now on.
    fn ran(&mut self, start: &Start) {
        // Once there is an entry the file would not say it any more.
        self.older_ran = self.may_be_older(start);
        if let Some(own) = &mut self.own {
            own.seen = own.seen.max(Some(start.running));
        }
    }

    /// What's new at this install's start, taken: the next one to ask gets nothing. Shows the notes of
    /// the versions after the one given up to the running one; `Some(None)`: the running version's
    /// only (it is not known which version ran before).
    pub fn take_whats_new(&mut self, start: &Start) -> Option<Option<Version>> {
        let running = start.running;
        let own = self.own.as_mut()?;
        let show = match own.seen {
            Some(seen) if running > seen => Some(Some(seen)),
            Some(_) => None,
            None => start.existing.then_some(None),
        };
        let show = show.filter(|_| start.on);
        if show.is_some() && start.later {
            return None;
        }
        own.used = Some(start.today.to_string());
        if self.first || own.seen.is_none_or(|s| running > s) {
            self.ran(start);
        }
        show
    }

    /// The version to tell this install's user about: newer than `running`, not skipped, and its
    /// notice not shown or closed in the last [`REMIND_AFTER`].
    pub fn to_tell(&self, now: Timestamp, running: &Version) -> Option<Version> {
        let own = self.own.as_ref()?;
        let latest = self.latest.filter(|l| !l.is_rc() && l > running && own.skipped != Some(*l))?;
        let recently = |(v, at): &(Version, Timestamp)| {
            *v == latest && at.duration_since(now) <= CLOCK_SLACK && now.duration_since(*at) < REMIND_AFTER
        };
        (!own.reminded.as_ref().is_some_and(recently)).then_some(latest)
    }

    /// [`State::to_tell`], taken: it counts as closed from now on, so another window of this install
    /// does not show it as well.
    pub fn take_notice(&mut self, now: Timestamp, running: &Version) -> Option<Version> {
        let version = self.to_tell(now, running)?;
        self.remind(version, now);
        Some(version)
    }

    /// [`State::sqlite_waits_to_tell`], taken: it is said now, and not again.
    pub fn take_sqlite_waits(&mut self, start: &Start) -> bool {
        let tell = self.sqlite_waits_to_tell(start);
        if let Some(own) = self.own.as_mut().filter(|_| tell) {
            own.sqlite_waits_told = true;
            self.older_ran = true;
        }
        tell
    }

    /// An attempt starts now: it counts as the day's even if it never ends.
    pub fn claim(&mut self, now: Timestamp) {
        self.last_attempt = Some(now);
        self.result = None;
    }

    /// What the attempt learnt.
    pub fn record(&mut self, answer: Answer) {
        match answer {
            Answer::Release(r, etag) => {
                self.result = Some(Outcome::Ok);
                self.etag = etag;
                self.latest = Some(r.version);
                self.latest_date = r.date;
                self.summary = r.summary;
            }
            Answer::NotModified => self.result = Some(Outcome::NotModified),
            Answer::Failed(o) => self.result = Some(o),
        }
    }

    /// The notice about `version` was closed now: it comes back after [`REMIND_AFTER`].
    pub fn remind(&mut self, version: Version, now: Timestamp) {
        if let Some(own) = &mut self.own {
            own.reminded = Some((version, now));
        }
    }

    /// Not to be told about `version` again (a newer one is told about).
    pub fn skip(&mut self, version: Version) {
        if let Some(own) = &mut self.own {
            own.skipped = Some(version);
        }
    }
}

/// The file, as far as it could be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cache {
    /// No state directory: nothing is kept, so nothing is checked or shown by itself.
    NoStateDir,
    /// The file is there but could not be read: unknown.
    Unreadable(PathBuf),
    /// The file (an empty state when there is none yet).
    Known(PathBuf, Box<State>),
}

impl Cache {
    /// The file of `paths`, for the install in the folder `me`.
    pub fn load(paths: &crate::paths::Paths, me: Option<&Path>) -> Self {
        match paths.update_file() {
            None => Cache::NoStateDir,
            Some(path) => match load(&path, me) {
                Ok(state) => Cache::Known(path, Box::new(state)),
                Err(Unreadable) => Cache::Unreadable(path),
            },
        }
    }

    pub fn state(&self) -> Option<&State> {
        match self {
            Cache::Known(_, s) => Some(s),
            _ => None,
        }
    }
}

/// The file exists but could not be read, or has a value this version cannot read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// Read the file for the install in the folder `me`: an empty state when there is none.
pub fn load(path: &Path, me: Option<&Path>) -> Result<State, Unreadable> {
    read_state(&read(path)?.unwrap_or_default(), me)
}

/// The value of `key` as `read` takes it: `None` when it is not there.
fn value<T>(t: &dyn TableLike, key: &str, read: impl Fn(&Item) -> Option<T>) -> Result<Option<T>, Unreadable> {
    t.get(key).map(|i| read(i).ok_or(Unreadable)).transpose()
}

fn text(i: &Item) -> Option<String> {
    i.as_str().map(str::to_string)
}

fn version(i: &Item) -> Option<Version> {
    i.as_str().and_then(Version::parse)
}

fn time(i: &Item) -> Option<Timestamp> {
    i.as_datetime().and_then(utc)
}

fn date(i: &Item) -> Option<String> {
    let d = i.as_datetime().filter(|d| d.time.is_none() && d.offset.is_none())?;
    d.date.map(|d| d.to_string())
}

/// What `t` keeps for an install: its entry, or the top of the file as versions before 0.66.0 have it.
fn read_own(t: &dyn TableLike) -> Result<Own, Unreadable> {
    let reminded = |i: &Item| {
        let t = i.as_table_like()?;
        Some((t.get("version").and_then(version)?, t.get("at").and_then(time)?))
    };
    Ok(Own {
        seen: value(t, "seen", version)?,
        skipped: value(t, "skipped", version)?,
        reminded: value(t, "reminded", reminded)?,
        sqlite_waits_told: value(t, "sqlite_waits_told", Item::as_bool)?.unwrap_or_default(),
        used: t.get("used").and_then(date),
    })
}

/// The entries of the installs; none when there are none yet.
fn entries(doc: &DocumentMut) -> Result<Vec<&Table>, Unreadable> {
    match doc.get("installs") {
        None => Ok(Vec::new()),
        Some(i) => Ok(i.as_array_of_tables().ok_or(Unreadable)?.iter().collect()),
    }
}

/// The place of the entry of the install in the folder `me`.
fn place(entries: &[&Table], me: &Path) -> Option<usize> {
    let me = me.to_string_lossy();
    let same = |t: &&Table| t.get("path").and_then(Item::as_str).is_some_and(|p| install::same(p, &me, cfg!(windows)));
    entries.iter().position(same)
}

/// The state a document holds, for the install in the folder `me`.
fn read_state(doc: &DocumentMut, me: Option<&Path>) -> Result<State, Unreadable> {
    let top = doc.as_table();
    let old = read_own(top)?;
    let entries = entries(doc)?;
    let mine = me.map(|me| place(&entries, me));
    let (own, first) = match mine {
        None => (None, false),
        // An entry that cannot be read is this install's alone: the others go on.
        Some(Some(i)) => (read_own(entries[i]).ok(), false),
        // The notes that any install has shown are not shown again.
        Some(None) => {
            let seen = entries.iter().filter_map(|t| t.get("seen").and_then(version)).chain(old.seen).max();
            (Some(Own { seen, used: None, ..old.clone() }), true)
        }
    };
    Ok(State {
        last_attempt: value(top, "last_attempt", time)?,
        result: value(top, "result", text)?.map(|r| Outcome::from_name(&r)),
        etag: value(top, "etag", text)?,
        latest: value(top, "latest", version)?,
        latest_date: value(top, "latest_date", date)?,
        summary: value(top, "summary", text)?,
        own,
        first,
        older_ran: old.seen.is_some() || value(top, "older_ran", Item::as_bool)?.unwrap_or_default(),
        no_entries: entries.is_empty() && !top.is_empty(),
        empty: top.is_empty(),
    })
}

/// Change the file with `edit`, for the install in the folder `me`: `edit` gets what the file says at
/// that moment, and only what it changed is written ([`crate::fsutil::change`]; `edit` may be called
/// again when another program writes at the same time). So two datarigs never undo each other's
/// changes. Keys this version does not know stay as they are, as do the other installs' entries. A file
/// that cannot be read is not written over (an `InvalidData` error).
pub fn change<T>(path: &Path, me: Option<&Path>, mut edit: impl FnMut(&mut State) -> T) -> std::io::Result<(State, T)> {
    use std::io::{Error, ErrorKind};
    crate::fsutil::change(path, false, |now| {
        let mut doc: DocumentMut = now.unwrap_or_default().parse().map_err(|_| Unreadable)?;
        let before = read_state(&doc, me)?;
        let mut state = before.clone();
        let answer = edit(&mut state);
        // The first entry, by whatever makes it: without one the file said that an older one ran.
        state.older_ran |= before.no_entries && state.own != before.own;
        if state == before {
            return Ok((None, (state, answer)));
        }
        write_state(&mut doc, &before, &state, me);
        Ok((Some(doc.to_string()), (state, answer)))
    })
    .map_err(|e| match e {
        ChangeError::Refused(Unreadable) => Error::new(ErrorKind::InvalidData, "update file unreadable"),
        ChangeError::Io(e) => e,
        ChangeError::Locked | ChangeError::Changing => Error::new(ErrorKind::WouldBlock, "another datarig writes it"),
    })
}

/// Puts `key` into `t` when it changed; `None` takes it out.
fn put<T: PartialEq>(t: &mut dyn TableLike, key: &str, before: &T, now: &T, value: Option<Value>) {
    if before == now {
        return;
    }
    match value {
        Some(v) => {
            t.insert(key, Item::Value(v));
        }
        None => {
            t.remove(key);
        }
    }
}

/// Puts what changed from `was` to `is` into the document.
fn write_state(doc: &mut DocumentMut, was: &State, is: &State, me: Option<&Path>) {
    let day = |d: &Option<String>| d.as_deref().and_then(|d| d.parse::<Datetime>().ok()).map(Into::into);
    let version = |v: &Option<Version>| v.map(|v| v.to_string().into());
    let text = |t: &Option<String>| t.as_deref().map(Into::into);
    let t = doc.as_table_mut();
    put(t, "last_attempt", &was.last_attempt, &is.last_attempt, is.last_attempt.map(|t| datetime(t).into()));
    // A result this version could not name is only ever left as the file has it.
    put(t, "result", &was.result, &is.result, is.result.and_then(Outcome::name).map(Into::into));
    put(t, "etag", &was.etag, &is.etag, text(&is.etag));
    put(t, "latest", &was.latest, &is.latest, version(&is.latest));
    put(t, "latest_date", &was.latest_date, &is.latest_date, day(&is.latest_date));
    put(t, "summary", &was.summary, &is.summary, text(&is.summary));
    put(t, "older_ran", &was.older_ran, &is.older_ran, is.older_ran.then(|| true.into()));
    let (Some(me), Some(own)) = (me, is.own.as_ref().filter(|_| is.own != was.own)) else { return };
    let mine = entries(doc).ok().and_then(|e| place(&e, me));
    let all = doc.entry("installs").or_insert_with(|| Item::ArrayOfTables(Default::default()));
    let Some(all) = all.as_array_of_tables_mut() else { return };
    // A new entry has all it starts from.
    let (at, was) = match (mine, &was.own) {
        (Some(i), Some(was)) => (i, was.clone()),
        _ => {
            let mut t = Table::new();
            t.insert("path", Item::Value(install::kept(&me.to_string_lossy(), cfg!(windows)).into()));
            all.push(t);
            (all.len() - 1, Own::default())
        }
    };
    let Some(t) = all.get_mut(at) else { return };
    put(t, "seen", &was.seen, &own.seen, version(&own.seen));
    put(t, "skipped", &was.skipped, &own.skipped, version(&own.skipped));
    let reminded = own.reminded.map(|(v, at)| {
        let mut t = InlineTable::new();
        t.insert("version", v.to_string().into());
        t.insert("at", datetime(at).into());
        t.into()
    });
    put(t, "reminded", &was.reminded, &own.reminded, reminded);
    let told = own.sqlite_waits_told;
    put(t, "sqlite_waits_told", &was.sqlite_waits_told, &told, told.then(|| true.into()));
    put(t, "used", &was.used, &own.used, day(&own.used));
    // The ones not used for longest go, never this one, and one whose day cannot be read last.
    if all.len() > INSTALLS {
        let used = |t: &Table| t.get("used").map_or(Some(String::new()), date);
        let mut order: Vec<_> = all.iter().enumerate().map(|(i, t)| (i == at, used(t).is_none(), used(t), i)).collect();
        order.sort();
        let gone: BTreeSet<usize> = order[..all.len() - INSTALLS].iter().map(|o| o.3).collect();
        let kept = std::mem::take(all).into_iter().enumerate().filter(|(i, _)| !gone.contains(i));
        *all = kept.map(|(_, t)| t).collect();
    }
}

/// A TOML date-time with an offset as UTC.
fn utc(d: &Datetime) -> Option<Timestamp> {
    d.offset?;
    d.to_string().parse().ok()
}

/// `t` as a TOML date-time in UTC, to the second.
fn datetime(t: Timestamp) -> Datetime {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string().parse().expect("an RFC 3339 date-time")
}

/// The file as a document; `None` when it is not there.
fn read(path: &Path) -> Result<Option<DocumentMut>, Unreadable> {
    match std::fs::read_to_string(path) {
        Ok(text) => text.parse::<DocumentMut>().map(Some).map_err(|_| Unreadable),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Unreadable),
    }
}

/// What turns the check off, besides the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switches {
    /// `[updates] check` is on.
    pub config_on: bool,
    /// `DATARIG_NO_UPDATE_CHECK` has a value (any but an empty one): off for the process,
    /// whatever the config says.
    pub env_off: bool,
    /// `CI` has a value: a CI service.
    pub ci: bool,
    /// A debug build (tests and development): never on the network.
    pub debug_build: bool,
    /// This instance holds the workspace lock (a second instance does not check).
    pub lock_holder: bool,
}

impl Switches {
    /// For this build (a debug build never checks).
    pub fn new(config_on: bool, env_off: bool, ci: bool, lock_holder: bool) -> Self {
        Switches { config_on, env_off, ci, debug_build: cfg!(debug_assertions), lock_holder }
    }
}

/// Why there is no check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// `DATARIG_NO_UPDATE_CHECK`.
    Env,
    /// `[updates] check = "off"`.
    Config,
    /// `CI`.
    Ci,
    DebugBuild,
    NoStateDir,
    /// The file could not be read.
    Unreadable,
    /// Another instance holds the workspace lock: it checks.
    SecondInstance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Check now (after [`State::claim`] is written).
    Due,
    /// The last attempt was less than [`INTERVAL`] ago.
    NotDue,
    Off(Off),
}

/// Whether to check now.
pub fn decide(now: Timestamp, cache: &Cache, sw: &Switches) -> Decision {
    let off = if sw.env_off {
        Some(Off::Env)
    } else if !sw.config_on {
        Some(Off::Config)
    } else if sw.ci {
        Some(Off::Ci)
    } else if sw.debug_build {
        Some(Off::DebugBuild)
    } else {
        match cache {
            Cache::NoStateDir => Some(Off::NoStateDir),
            Cache::Unreadable(_) => Some(Off::Unreadable),
            Cache::Known(..) if !sw.lock_holder => Some(Off::SecondInstance),
            Cache::Known(..) => None,
        }
    };
    if let Some(off) = off {
        return Decision::Off(off);
    }
    match cache.state().and_then(|s| s.last_attempt) {
        Some(last) if last.duration_since(now) <= CLOCK_SLACK && now.duration_since(last) < INTERVAL => {
            Decision::NotDue
        }
        _ => Decision::Due,
    }
}

/// Whether the notice may show at start: checks are on (a second instance tells too, it only does not
/// check).
pub fn tells(now: Timestamp, cache: &Cache, sw: &Switches) -> bool {
    !matches!(decide(now, cache, sw), Decision::Off(off) if off != Off::SecondInstance)
}

#[cfg(test)]
mod tests;
