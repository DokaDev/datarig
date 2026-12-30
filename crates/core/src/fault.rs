//! Why something failed, as data: a [`FaultKind`] the UI turns into a short message in the
//! user's language, and the raw `detail` (the OS's or a parser's text) that only goes to the
//! error log ([`ErrorLog`]). Core never renders a fault for the UI itself.
//!
//! Database server messages are not faults: they are data and are shown as they are.

use crate::profile::UNSHOWN;
use crate::profile::barrier::{self, Barrier};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The kind of a failure, as far as the UI needs to tell it apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// A file operation failed.
    Io(io::ErrorKind),
    /// A host name could not be resolved to an address.
    HostNotFound,
    /// Which part of a connection's address is the server cannot be told for certain
    /// ([`crate::profile::ConnectionConfig::misread_address`]): nothing was looked up.
    ServerUnclear,
    /// The field for the server has more in it than a server's name, such as a port: nothing was looked up.
    HostUnclear,
    /// A TOML file does not parse (or a value has the wrong type); the line (1-based) when
    /// known.
    Toml { line: Option<usize> },
    /// A TOML file parses but `key` does not have the form datarig needs (a table, …).
    Shape { key: String },
    /// The OS keychain failed.
    Keychain(KeychainFault),
    /// A folder datarig keeps private data in (result spill files) is there already and is
    /// not private to this user: another user owns it, or others may open it and it could not
    /// be restricted. Nothing is written into it.
    NotPrivate,
    /// Another program changed the config file, and this change does not go with it.
    ConfigConflict(Box<ConfigConflict>),
    /// Another program holds the lock of a file that is to be changed, or keeps changing it
    /// ([`crate::fsutil::change`]).
    FileBusy,
    /// The config file is empty, and was not.
    ConfigEmptied,
    /// A TOML file has a key that this version does not know: a later
    /// one may have written it.
    Unknown { name: String, line: usize },
    /// The value of `key` in a TOML file is not one of `allowed`. The value itself is not kept: it can be a
    /// password that was written into the wrong line.
    NotOneOf(Box<NotOneOf>),
    /// No new password is stored, as the config file has `name` in `[secrets]`, which this version does
    /// not know ([`crate::secret::Kept`]). The store itself was not asked.
    NotStored { name: String, line: usize },
    /// Anything else; only the detail says what.
    Other,
}

/// A value in a TOML file that its key does not take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotOneOf {
    pub key: String,
    /// The values that it takes, with commas.
    pub allowed: String,
    pub line: usize,
}

/// What of the config file a conflict is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigItem {
    Connection,
    Tunnel,
    Environment,
    Startup,
    /// The default rules (`[policy.default]`).
    DefaultRules,
    /// A setting that protects the user, by its key.
    Setting,
}

/// Why a change made here does not go into a config file that others changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigConflict {
    /// Changed on both sides (or deleted here and changed there).
    Changed { item: ConfigItem, name: String },
    /// Changed here, deleted there.
    Gone { item: ConfigItem, name: String },
    /// Another one has this new name there.
    Taken { item: ConfigItem, name: String },
    /// `user` would name an item that is not in the file (any more).
    Missing { item: ConfigItem, name: String, user: String },
    /// Earlier changes here, of the connections and settings `names`, could not be saved, and what was
    /// changed there since is in their way: no save goes through, whatever it is for.
    Earlier { names: Vec<String> },
}

/// How the OS keychain failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeychainFault {
    /// Locked, or access was denied.
    Locked,
    /// There is no keychain on this system (or none datarig can use).
    NoStore,
    /// A stored entry (or the store) is damaged or not text.
    Damaged,
    /// The keychain refused the entry (too long, invalid).
    Refused,
    /// More than one entry matches.
    Ambiguous,
    /// It took a password and gave back another one.
    Mismatch,
    /// Anything else the platform reported.
    Failure,
    /// It did not answer in time ([`crate::secret::Guarded`]): it may be waiting for a
    /// permission or an unlock asked on a screen the user does not see (a remote session).
    /// Unknown, not "no entry".
    NoAnswer,
    /// The macOS `security` tool (`[secrets] macos_keychain_access = "security_tool"`) is
    /// missing or could not be started (`SecurityCliStore`, macOS).
    NoTool,
}

/// A failure: its kind, and the raw text for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    /// The raw text (OS, parser, platform), for the error log only.
    pub detail: String,
}

impl Fault {
    pub fn new(kind: FaultKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }

    /// A failed file operation.
    pub fn io(e: &io::Error) -> Self {
        Self::new(FaultKind::Io(e.kind()), e.to_string())
    }

    /// A failed file operation on `path` (the path goes into the detail).
    pub fn io_at(e: &io::Error, path: &Path) -> Self {
        Self::new(FaultKind::Io(e.kind()), format!("{}: {e}", path.display()))
    }

    /// `text` does not parse as TOML (or has a value of the wrong type): the line of `span`.
    pub fn toml(text: &str, span: Option<std::ops::Range<usize>>, message: &str) -> Self {
        let line = span.clone().map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1);
        let at = span.clone().and_then(|s| text.get(..s.start)).unwrap_or_default();
        let kind = match (unknown(message), not_one_of(message, at), line) {
            (Some(name), _, Some(line)) => FaultKind::Unknown { name, line },
            (_, Some((key, allowed)), Some(line)) => FaultKind::NotOneOf(Box::new(NotOneOf { key, allowed, line })),
            _ => FaultKind::Toml { line },
        };
        Self::new(kind, without_value(message.trim(), span.and_then(|s| text.get(s)).unwrap_or_default()))
    }

    /// A `toml` (serde) error of `text`.
    pub fn toml_de(text: &str, e: &toml::de::Error) -> Self {
        Self::toml(text, e.span(), e.message())
    }

    /// A `toml_edit` error of `text`.
    pub fn toml_edit(text: &str, e: &toml_edit::TomlError) -> Self {
        Self::toml(text, e.span(), e.message())
    }

    /// The change was not saved because of what another program wrote to the config file.
    pub fn is_config_conflict(&self) -> bool {
        matches!(self.kind, FaultKind::ConfigConflict(_))
    }

    /// The file cannot be written at all, which some people want: no right to, or a file system
    /// that is read-only.
    pub fn never_writable(&self) -> bool {
        use io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem};
        matches!(self.kind, FaultKind::Io(PermissionDenied | ReadOnlyFilesystem))
    }

    /// Anything else.
    pub fn other(detail: impl Into<String>) -> Self {
        Self::new(FaultKind::Other, detail)
    }
}

/// Parser message `message` without the value of the wrong type or the wrong kind that it repeats: it can be
/// a password, or have one in it.
fn without_value(message: &str, value: &str) -> String {
    if let Some((_, known)) = message.strip_prefix("unknown variant `").and_then(|m| m.rsplit_once("`, expected ")) {
        return format!("unknown variant, expected {known}");
    }
    for start in ["invalid type: ", "invalid value: "] {
        // `string "...", expected ...`: the value can have anything in it, so the last one counts.
        if let Some((what, expected)) = message.strip_prefix(start).and_then(|m| m.rsplit_once(", expected ")) {
            let what = what.split([' ', '"', '`']).next().unwrap_or_default();
            return format!("{start}{what}, expected {expected}");
        }
    }
    // Any other: an unknown key is named by it, a value is not.
    let value = value.trim().trim_matches(['"', '\'']);
    match value.len() < 3 || message.starts_with("unknown field `") {
        true => message.to_string(),
        false => message.replace(value, UNSHOWN),
    }
}

/// The key that parser message `message` says is not known (serde's words for it), as it can stand in a line of
/// text.
fn unknown(message: &str) -> Option<String> {
    let rest = message.trim().strip_prefix("unknown field `")?;
    // What it knows instead follows; the name may have a quote of its own.
    let end = rest.find("`, expected").or_else(|| rest.find("`, there are no")).or_else(|| rest.rfind('`'))?;
    let name: String = rest[..end].chars().filter(|c| !c.is_control()).collect();
    Some(match name.char_indices().nth(NAME_MAX) {
        Some((cut, _)) => format!("{}…", &name[..cut]),
        None => name,
    })
}

/// The key whose value parser message `message` does not take, which ends the text `at` before the value, and
/// the values that it takes.
fn not_one_of(message: &str, at: &str) -> Option<(String, String)> {
    let (_, known) = message.trim().strip_prefix("unknown variant `")?.rsplit_once("`, expected ")?;
    let known = known.trim_start_matches("one of ").replace('`', "").replace(" or ", ", ");
    let before = at.trim_end().strip_suffix('=')?.trim_end();
    let key = before.rsplit(|c: char| !(c.is_ascii_alphanumeric() || "_-".contains(c))).next()?;
    (!key.is_empty()).then(|| (key.to_string(), known))
}

/// The most characters of an unknown name that are shown.
const NAME_MAX: usize = 40;

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

/// Tests build faults from plain text (the kind is [`FaultKind::Other`]).
#[cfg(any(test, feature = "test-util"))]
impl From<&str> for Fault {
    fn from(detail: &str) -> Self {
        Self::other(detail)
    }
}

impl From<io::Error> for Fault {
    fn from(e: io::Error) -> Self {
        Self::io(&e)
    }
}

/// The plain file at `path` is for the user alone from now on. Best effort: one of somebody else's stays as
/// it is, and so does what a link leads to. It is not opened: a pipe would wait for a reader.
#[cfg(unix)]
fn only_for_the_user(path: &Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(m) = std::fs::symlink_metadata(path) else { return };
    if m.is_file() && m.uid() == rustix::process::geteuid().as_raw() && m.mode() & 0o077 != 0 {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(m.mode() & 0o700));
    }
}

#[cfg(not(unix))]
fn only_for_the_user(_: &Path) {}

/// `<state>/errors.log`: the raw detail of every failure the UI reported in words, one line
/// each (`<unix seconds> <context>: <detail>`), so nothing is lost by keeping the status line
/// short. Appending is best effort; without a state directory nothing is written. On Unix it is for the
/// user alone: a driver's words can have more in them than others should read.
#[derive(Clone, Debug, Default)]
pub struct ErrorLog {
    path: Option<PathBuf>,
    barrier: Barrier,
}

impl ErrorLog {
    /// `barrier`: what no line may have in it.
    pub fn new(path: Option<PathBuf>, barrier: Barrier) -> Self {
        Self { path, barrier }
    }

    /// Where it writes.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Append `fault` as having happened while `context` (a message key).
    pub fn record(&self, context: &str, fault: &Fault) {
        let Some(path) = &self.path else { return };
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let detail = fault.detail.replace('\n', " | ");
        // A fault without a detail says so instead of ending the line after its kind.
        let kind = match format!("{:?}", fault.kind) {
            k if self.barrier.holds(&k) => "Other".to_string(),
            k => k,
        };
        let line = match detail.trim() {
            "" => format!("{secs} {context}: {kind} (no detail given)\n"),
            d if self.barrier.holds(d) => format!("{secs} {context}: {kind}: {}\n", barrier::left_out(d)),
            _ => format!("{secs} {context}: {kind}: {detail}\n"),
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        only_for_the_user(path);
        if let Ok(mut f) = opts.open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    /// A log that is there already is for the user alone from now on, as a new one is. What is in it stays.
    pub fn restrict(&self) {
        if let Some(path) = &self.path {
            only_for_the_user(path);
        }
    }
}

#[cfg(test)]
mod tests;
