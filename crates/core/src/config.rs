//! Config file: `--config <path>`, else `$XDG_CONFIG_HOME/datarig/config.toml`,
//! else `~/.config/datarig/config.toml`. A missing default file means zero profiles; it is
//! created (as `version = 2`) on the first save.
//!
//! The file is also *written* (settings changed in the app, connection profiles). [`Base::save`]
//! writes only what changed here, next to what others wrote meanwhile; it
//! edits the existing document with `toml_edit`, so comments and key order survive, and never
//! writes passwords (they live in the OS keychain or the secrets file, or come from a command,
//! an environment variable or a prompt; see `secret.rs`). A legacy plaintext `password` is kept
//! only until it has been moved to the profile's store (at launch, see [`crate::migrate`]). `last_used` remembers the profile the explorer's cursor starts on.
//!
//! Format version 2: every profile has a stable `id` (UUID), and
//! may have `folder`, `color`, `icon` and `policy`; `folders` keeps empty folders; `icons`
//! turns the Nerd Font icons on or off (`auto`, or no key: not decided yet, the app asks once);
//! `last_used` is a profile id. A file without `version`
//! is version 1 (the original format): it is read as well, and the launch-time migration
//! upgrades it once (one way: older binaries cannot read version 2).
//!
//! `theme` names the color theme: a built-in one or a file of `themes/` next to the config file
//! (see [`crate::theme`]; the UI resolves the name, so an unknown one never makes the file
//! unusable).
//! `[editor] cursor_shape` says whether the cursor shows the editor's mode, `[editor] clipboard`
//! whether yanks and deletes without a register also go to the system clipboard,
//! `[editor] format_keyword_case` and `format_indent` how the formatter writes keywords and how
//! far it indents (see [`crate::sql::format`]), `[editor] auto_pairs` whether brackets and
//! quotes typed in Insert mode get their closing character, `[editor] soft_tab_backspace`
//! whether Backspace in Insert mode deletes the spaces back to the tab stop at once,
//! `[editor] run_hints` whether the editor shows what a statement's last run did after its
//! last line, `[editor] completion_delay_ms` how long the completion popup waits after the last
//! keystroke before it opens by itself. The retired
//! `[editor] mode` key (the editor has vim keys only) is accepted with any value, ignored and
//! dropped by the next save. `[explorer] size_heat` says whether, and in how many levels, the
//! explorer colors the estimates of the largest tables of each schema (`on`, its old value,
//! reads as `3`). `[ui] yank_flash` says whether the cells a copy took from the results grid
//! flash briefly, `[ui] animations` whether parts of the screen move (`auto`: unless the
//! session is remote), `[ui] tips` whether empty places show a tip about a key (always, until the
//! key was used, or never; and the welcome panel its first steps), `[ui] changes_view` which
//! view the Changes tab of a result opens in (its list of changed cells, or its SQL), `[ui]
//! background` whether the theme paints its background or leaves the terminal's showing.
//! `[history] filters` says whether a table tab keeps the filters it ran, to pick one again.
//! `[grid] cell_colors` says whether the result grid colors its values by their type.
//! `[results] count_timeout` is how long the server may count a result's rows for the user
//! (`#`) before it stops (default 30 s, `"off"` for no time limit).
//! `[updates] check` says whether datarig asks GitHub once a day for a newer release, and
//! `[updates] whats_new` whether What's new shows once after an update.
//! `[monitor] interval` is how often the server monitor reads the server while its tab is shown.
//! `[edit] paste_null` is the text a range pasted into a result reads as NULL (unquoted).
//! [`Prefs`] holds `[commands] position` (the `:` command line as a popup near
//! the top, or the bottom line), `detail_view` (the result inspector as a panel or a status bar
//! preview), `clipboard` (how copies reach the clipboard), `copy_header`
//! (whether a copied block starts with the column names), `copy_format` (the format `y` and `Y`
//! copy in) and `osc52_max_bytes` (the longest copy sent through OSC 52).
//! `result_window_rows` (rows of a result kept in memory, default 10,000;
//! the rest go to a temporary file) and `spill_limit` (the most that file may take, default
//! 1 GB; also a policy item).
//! `idle_disconnect` (how long a profile's connection may sit unused before its sessions close,
//! default off) and `lock_wait` (how long a query session's statement waits for another
//! session's lock, default off) are also policy items; [`Prefs`] holds them.
//! `[secrets] default_source` is the password source a new profile starts with (`auto`, the
//! default: the keychain when it works, else `prompt`). A profile's own source is
//! `password_source` (+ `password_command` / `password_env`), see [`crate::secret::source`].
//! `[secrets] macos_keychain_access` says how the macOS keychain is reached ([`KeychainAccess`]:
//! `direct`, the default, or `security_tool`); it is accepted everywhere and only has an effect
//! on macOS.
//! `[keymap.<context>]` tables remap keys; core reads them as plain strings and never
//! rewrites them — the TUI validates the entries at startup.
//! `[policy.<name>]` tables are the environments profiles name, and `[policy.default]` the
//! default rules (see [`crate::policy`]). Saving writes only what changed in an environment:
//! an unchanged table, and an unchanged value, keep their text as they are; `[policy.default]`
//! is written the same way, once the default rules were edited in the app.
//! `[tunnels.<name>]` tables are the tunnel presets profiles name with `tunnel = "<name>"` (see
//! [`crate::profile::tunnel`]); each has a stable `id`, assigned like a profile's.
//! `[startup.<name>]` tables are the Startup SQL presets (see [`crate::profile::session`]):
//! profiles name them with `startup = "<name>"` (`"none"`: none) and environments with
//! `startup = { postgres = "<name>", mysql = "<name>" }`; a profile's `startup_sql` is its own
//! list of statements. The statements are checked when a profile connects, not here: a
//! classifier that reads one otherwise after an upgrade makes that profile's error, never the
//! whole file's. Their names in 0.31 (`[sessions.<name>]`, `session`, `session_sql`) are still
//! read the same, and renamed in place by a save that changes what they say ([`STARTUP_ALIASES`]); a
//! place that has a name and its old one is an error.

pub mod doc;
pub mod look;
mod merge;
pub mod now;
pub mod part;
pub mod take;

pub use merge::{Base, Saved};

use crate::fault::{Fault, FaultKind};
use crate::policy::{self, AllowedFunction, Policies, Policy};
use crate::profile::color::ProfileColor;
use crate::profile::folder::{FolderPath, Folders};
use crate::profile::session::{self, Dbms, SessionMap, SessionPreset, SessionPresetId, SessionRef, SessionSection};
use crate::profile::ssh::{SshProblem, SshSettings};
use crate::profile::tunnel::{self, TunnelId, TunnelPreset, TunnelSection};
use crate::profile::{ConnectionConfig, ProfileId, UNSHOWN};
use crate::secret::source::{DefaultSource, SourceKind, valid_env_name};
pub use crate::sql::format::KeywordCase;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};

/// `language` when the file does not set it: English, so bug
/// reports and screenshots share one language. `auto` (the locale) and `ko` are chosen.
pub const DEFAULT_LANGUAGE: &str = "en";

/// The config format this build writes.
pub const CONFIG_VERSION: u32 = 2;

/// The file. **A new setting:** the head of [`part`] says where it goes, as an older version that reads
/// the same file decides by its place what it still opens.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    icons: Option<String>,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    page_size: Option<usize>,
    #[serde(default)]
    result_window_rows: Option<i64>,
    #[serde(default)]
    spill_limit: Option<toml::Value>,
    #[serde(default)]
    idle_disconnect: Option<toml::Value>,
    #[serde(default)]
    lock_wait: Option<toml::Value>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    connections: Vec<ConnectionConfig>,
    #[serde(default)]
    last_used: Option<String>,
    #[serde(default)]
    editor: Option<EditorSection>,
    #[serde(default)]
    explorer: Option<ExplorerSection>,
    #[serde(default)]
    ui: Option<UiSection>,
    #[serde(default)]
    edit: Option<EditSection>,
    #[serde(default)]
    updates: Option<UpdatesSection>,
    #[serde(default)]
    history: Option<HistorySection>,
    #[serde(default)]
    results: Option<ResultsSection>,
    #[serde(default)]
    grid: Option<GridSection>,
    #[serde(default)]
    monitor: Option<MonitorSection>,
    #[serde(default)]
    secrets: Option<SecretsSection>,
    #[serde(default)]
    commands: Option<CommandsSection>,
    #[serde(default)]
    detail_view: Option<String>,
    #[serde(default)]
    clipboard: Option<String>,
    #[serde(default)]
    copy_header: Option<String>,
    #[serde(default)]
    copy_format: Option<String>,
    #[serde(default)]
    osc52_max_bytes: Option<i64>,
    #[serde(default)]
    keymap: KeymapConfig,
    #[serde(default)]
    policy: BTreeMap<String, PolicySection>,
    #[serde(default)]
    tunnels: BTreeMap<String, TunnelSection>,
    #[serde(default)]
    startup: Option<BTreeMap<String, SessionSection>>,
    /// `startup`'s old name, read the same.
    #[serde(default)]
    sessions: Option<BTreeMap<String, SessionSection>>,
}

/// `[policy.<name>]`: an environment (or the default rules).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicySection {
    #[serde(default)]
    paging: Option<String>,
    #[serde(default)]
    paging_idle_timeout: Option<toml::Value>,
    #[serde(default)]
    spill_limit: Option<toml::Value>,
    #[serde(default)]
    read_only: Option<toml::Value>,
    #[serde(default)]
    read_only_functions: Option<toml::Value>,
    #[serde(default)]
    read_only_extensions: Option<toml::Value>,
    #[serde(default)]
    confirm: Option<String>,
    #[serde(default)]
    commit: Option<toml::Value>,
    #[serde(default)]
    tx_idle_warning: Option<toml::Value>,
    #[serde(default)]
    tx_idle_rollback: Option<toml::Value>,
    /// `tx_idle_rollback`'s old name, read the same ([`TX_IDLE_ROLLBACK_ALIAS`]).
    #[serde(default)]
    tx_idle_timeout: Option<toml::Value>,
    #[serde(default)]
    idle_disconnect: Option<toml::Value>,
    #[serde(default)]
    lock_wait: Option<toml::Value>,
    #[serde(default)]
    startup: Option<toml::Value>,
    /// `startup`'s old name, read the same ([`SESSION_ALIAS`]).
    #[serde(default)]
    session: Option<toml::Value>,
    #[serde(default)]
    color: Option<toml::Value>,
    #[serde(default)]
    badge: Option<toml::Value>,
}

impl PolicySection {
    /// The items the table has, by key.
    fn items(&self) -> Vec<(&'static str, toml::Value)> {
        let s = |v: &Option<String>| v.clone().map(toml::Value::String);
        [
            ("paging", s(&self.paging)),
            ("paging_idle_timeout", self.paging_idle_timeout.clone()),
            ("spill_limit", self.spill_limit.clone()),
            ("read_only", self.read_only.clone()),
            ("read_only_functions", self.read_only_functions.clone()),
            ("read_only_extensions", self.read_only_extensions.clone()),
            ("confirm", s(&self.confirm)),
            ("commit", self.commit.clone()),
            ("tx_idle_warning", self.tx_idle_warning.clone()),
            ("tx_idle_rollback", self.tx_idle_rollback.clone()),
            (TX_IDLE_ROLLBACK_ALIAS, self.tx_idle_timeout.clone()),
            ("idle_disconnect", self.idle_disconnect.clone()),
            ("lock_wait", self.lock_wait.clone()),
            ("startup", self.startup.clone()),
            (SESSION_ALIAS, self.session.clone()),
            ("color", self.color.clone()),
            ("badge", self.badge.clone()),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
    }
}

/// `spill_limit`'s literal values, for errors.
const SIZES: &str = "1073741824, \"512MB\", \"2GB\", \"off\"";

/// The old name of `tx_idle_rollback`: still read as it, never written (a table that has both
/// is an error, [`ConfigError::Alias`]).
const TX_IDLE_ROLLBACK_ALIAS: &str = "tx_idle_timeout";

/// The old name of an environment's `startup`, read and written the same way as
/// [`TX_IDLE_ROLLBACK_ALIAS`].
const SESSION_ALIAS: &str = "session";

/// The items of an environment that have an old name: `(key, its old name)`.
pub const ENV_ALIASES: [(&str, &str); 2] = [("tx_idle_rollback", TX_IDLE_ROLLBACK_ALIAS), ("startup", SESSION_ALIAS)];

/// The Startup SQL keys that had other names in 0.31: `(key, its old name)`, for the
/// top-level tables and a profile's two keys. The old ones are read the same; a save that changes
/// what they say renames them in place (their comments kept), one that does not leaves them.
pub const STARTUP_ALIASES: [(&str, &str); 3] =
    [("startup", "sessions"), ("startup", "session"), ("startup_sql", "session_sql")];

/// `tx_idle_warning`'s and `tx_idle_rollback`'s literal values, for errors.
const TX_IDLE: &str = "\"5m\", \"30m\", \"1h\" (10s at least), \"off\"";

/// `idle_disconnect`'s literal values, for errors.
const IDLE_DISCONNECT: &str = "\"300s\", \"5m\", \"1h\" (1m to 24h), \"off\"";

/// `[results] count_timeout`'s literal values, for errors.
const COUNT_TIMEOUT_VALUES: &str = "\"30s\", \"2m\", \"1h\" (1s to 24h), \"off\"";

/// Default of `[results] count_timeout`.
pub const COUNT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// `read_only_functions`' values, for errors.
const FUNCTIONS: &str = "[\"st_x\", \"public.crypt\", \"\\\"MyFn\\\"\", \"app.`my fn`\"]";

/// `read_only_extensions`' values, for errors.
const EXTENSIONS: &str = "[\"postgis\", \"pgcrypto\"]";

/// `lock_wait`'s literal values, for errors.
const LOCK_WAIT: &str = "\"5s\", \"30s\", \"1m\" (1s to 24h), \"off\"";

/// Item `key = v` of table `[policy.<name>]`, into `e`. A value the item does not take is a
/// [`ConfigError::Value`] (the table's key in it).
fn policy_item(name: &str, key: &str, v: &toml::Value, e: &mut policy::Environment) -> Result<(), ConfigError> {
    let err = |shown: &dyn std::fmt::Display| bad(&format!("policy.{name}.{key}"), shown);
    // A string is shown as written, another value as TOML has it.
    let raw = v.as_str().map_or_else(|| v.to_string(), str::to_string);
    match key {
        "paging" => {
            let p = v.as_str().and_then(policy::parse_paging);
            e.policy.paging = p.ok_or_else(|| err(&raw).allowed(Some("no_hold, hold")))?;
        }
        "paging_idle_timeout" => {
            e.policy.paging_idle_timeout =
                policy::parse_timeout(v).map_err(|x| err(&x).allowed(Some("30, \"30s\", \"5m\", \"1h\", \"off\"")))?;
        }
        "spill_limit" => {
            e.policy.spill_limit = Some(policy::parse_size(v).map_err(|x| err(&x).allowed(Some(SIZES)))?);
        }
        "read_only" => e.policy.read_only = v.as_bool().ok_or_else(|| err(v).allowed(Some("true, false")))?,
        // A list of entries; a wrong one is named (a value that is not a list, as written).
        "read_only_functions" | "read_only_extensions" => {
            let Some(items) = v.as_array() else {
                let allowed = if key == "read_only_functions" { FUNCTIONS } else { EXTENSIONS };
                return Err(err(v).allowed(Some(allowed)));
            };
            if key == "read_only_functions" {
                let list: Result<Vec<_>, _> =
                    items.iter().map(|v| v.as_str().and_then(AllowedFunction::parse).ok_or(v)).collect();
                e.policy.read_only_functions = list.map_err(|x| err(x).allowed(Some(FUNCTIONS)))?;
            } else {
                let named = |v: &str| !v.trim().is_empty();
                let list: Result<Vec<_>, _> =
                    items.iter().map(|v| v.as_str().filter(|x| named(x)).map(str::to_string).ok_or(v)).collect();
                e.policy.read_only_extensions = list.map_err(|x| err(x).allowed(Some(EXTENSIONS)))?;
            }
        }
        "confirm" => {
            let c = v.as_str().and_then(policy::Confirm::parse);
            e.policy.confirm = c.ok_or_else(|| err(&raw).allowed(Some("destructive, writes")))?;
        }
        "commit" => {
            let c = v.as_str().and_then(policy::CommitRule::parse);
            e.policy.commit = c.ok_or_else(|| err(&raw).allowed(Some("auto, manual")))?;
        }
        "tx_idle_warning" | "tx_idle_rollback" | TX_IDLE_ROLLBACK_ALIAS => {
            let d = policy::parse_tx_idle(v).map_err(|x| err(&x).allowed(Some(TX_IDLE)))?;
            match key {
                "tx_idle_warning" => e.policy.tx_idle_warning = d,
                _ => e.policy.tx_idle_rollback = d,
            }
        }
        "idle_disconnect" => {
            let d = policy::parse_idle_disconnect(v).map_err(|x| err(&x).allowed(Some(IDLE_DISCONNECT)))?;
            e.policy.idle_disconnect = Some(d);
        }
        "lock_wait" => {
            let d = policy::parse_lock_wait(v).map_err(|x| err(&x).allowed(Some(LOCK_WAIT)))?;
            e.policy.lock_wait = Some(d);
        }
        "startup" | SESSION_ALIAS => e.policy.session = session_map(name, key, v)?,
        "color" => match v.as_str() {
            Some(c) if ProfileColor::parse(c).is_some() => e.color = Some(c.to_string()),
            _ => return Err(err(&raw).allowed(Some("red, green, blue, … #rrggbb"))),
        },
        "badge" => match v.as_str() {
            Some(b) if policy::badge_ok(b) => e.badge = Some(b.to_string()),
            _ => return Err(err(&format!("{v}")).allowed(Some("\"PROD\", \"STG\", … (8 columns at most)"))),
        },
        _ => {}
    }
    Ok(())
}

/// `startup` (or its old name `key`) of table `[policy.<name>]`: `{ postgres = "<preset>",
/// mysql = "<preset>", sqlite = "<preset>", sqlserver = "<preset>" }`, each a preset's name
/// (never empty, never `"none"`, which is not one).
fn session_map(name: &str, key: &str, v: &toml::Value) -> Result<SessionMap, ConfigError> {
    const ALLOWED: &str =
        "{ postgres = \"<preset>\", mysql = \"<preset>\", sqlite = \"<preset>\", sqlserver = \"<preset>\" }";
    let Some(t) = v.as_table() else {
        return Err(bad(&format!("policy.{name}.{key}"), v).allowed(Some(ALLOWED)));
    };
    let mut map = SessionMap::default();
    for (k, item) in t {
        let key = format!("policy.{name}.{key}.{k}");
        let Some(dbms) = Dbms::parse(k) else {
            return Err(bad(&key, item).allowed(Some("postgres, mysql, sqlite, sqlserver")));
        };
        match item.as_str() {
            Some(p) if !p.trim().is_empty() && p != session::NONE => map.set(dbms, Some(p.to_string())),
            _ => return Err(bad(&key, item).allowed(Some("\"<preset>\""))),
        }
    }
    Ok(map)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditorSection {
    /// Retired: read so that files that have it still load, never used.
    #[serde(default, rename = "mode")]
    _mode: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    cursor_shape: Option<String>,
    #[serde(default)]
    clipboard: Option<String>,
    #[serde(default)]
    format_keyword_case: Option<String>,
    #[serde(default)]
    format_indent: Option<i64>,
    #[serde(default)]
    auto_pairs: Option<String>,
    #[serde(default)]
    soft_tab_backspace: Option<String>,
    #[serde(default)]
    run_hints: Option<String>,
    #[serde(default)]
    completion_delay_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExplorerSection {
    /// A string, or the number of levels written without quotes (`size_heat = 5`).
    #[serde(default)]
    size_heat: Option<toml::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UiSection {
    #[serde(default)]
    yank_flash: Option<String>,
    #[serde(default)]
    animations: Option<String>,
    /// A string, or `true` / `false` written without quotes.
    #[serde(default)]
    tips: Option<toml::Value>,
    #[serde(default)]
    changes_view: Option<String>,
    #[serde(default)]
    background: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistorySection {
    /// A string, or `true` / `false` written without quotes.
    #[serde(default)]
    filters: Option<toml::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultsSection {
    #[serde(default)]
    count_timeout: Option<toml::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GridSection {
    #[serde(default)]
    cell_colors: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdatesSection {
    #[serde(default)]
    check: Option<String>,
    #[serde(default)]
    whats_new: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorSection {
    #[serde(default)]
    interval: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditSection {
    #[serde(default)]
    paste_null: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsSection {
    #[serde(default)]
    default_source: Option<String>,
    #[serde(default)]
    macos_keychain_access: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandsSection {
    #[serde(default)]
    position: Option<String>,
}

/// A setting with a fixed list of values, each with its name in the file.
pub trait Choice: Copy + Eq + Default + 'static {
    /// Every value, the default first.
    const ALL: &'static [Self];
    fn as_str(self) -> &'static str;
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str().eq_ignore_ascii_case(s))
    }
}

/// A [`Choice`] setting `key` as the file has it (`None`: not set, the default).
fn choice<T: Choice>(key: &str, v: Option<String>, allowed: &'static str) -> Result<T, ConfigError> {
    match v {
        None => Ok(T::default()),
        Some(s) => T::parse(&s).ok_or_else(|| bad(key, &s).allowed(Some(allowed))),
    }
}

/// `[commands] position`: where the `:` command line is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandsPosition {
    /// A box near the top of the screen, the candidates below the input (noice.nvim style).
    #[default]
    Popup,
    /// The last line of the screen, the candidates rising above it (Neovim style).
    Bottom,
}

impl Choice for CommandsPosition {
    const ALL: &'static [Self] = &[CommandsPosition::Popup, CommandsPosition::Bottom];
    fn as_str(self) -> &'static str {
        match self {
            CommandsPosition::Popup => "popup",
            CommandsPosition::Bottom => "bottom",
        }
    }
}

/// `detail_view`: how the result inspector shows the selected cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailView {
    /// A panel on the right of the results (cell and row tabs).
    #[default]
    Panel,
    /// One line in the status bar.
    Statusbar,
}

impl Choice for DetailView {
    const ALL: &'static [Self] = &[DetailView::Panel, DetailView::Statusbar];
    fn as_str(self) -> &'static str {
        match self {
            DetailView::Panel => "panel",
            DetailView::Statusbar => "statusbar",
        }
    }
}

/// `clipboard`: how a copy reaches the clipboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipboardSetting {
    /// OSC 52 in an SSH session, else the system clipboard, OSC 52 when that fails.
    #[default]
    Auto,
    System,
    Osc52,
}

impl Choice for ClipboardSetting {
    const ALL: &'static [Self] = &[ClipboardSetting::Auto, ClipboardSetting::System, ClipboardSetting::Osc52];
    fn as_str(self) -> &'static str {
        match self {
            ClipboardSetting::Auto => "auto",
            ClipboardSetting::System => "system",
            ClipboardSetting::Osc52 => "osc52",
        }
    }
}

/// `copy_header`: whether a copied block of cells starts with the column names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CopyHeader {
    /// With more than one row.
    #[default]
    Auto,
    On,
    Off,
}

impl Choice for CopyHeader {
    const ALL: &'static [Self] = &[CopyHeader::Auto, CopyHeader::On, CopyHeader::Off];
    fn as_str(self) -> &'static str {
        match self {
            CopyHeader::Auto => "auto",
            CopyHeader::On => "on",
            CopyHeader::Off => "off",
        }
    }
}

impl CopyHeader {
    /// Whether a copy of `rows` rows gets the header row.
    pub fn applies(self, rows: usize) -> bool {
        match self {
            CopyHeader::Auto => rows > 1,
            CopyHeader::On => true,
            CopyHeader::Off => false,
        }
    }
}

/// `copy_format`: the format `y` and `Y` copy a block of cells in (one cell without a selection
/// is always its value). The names are those of `:copy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CopyFormatSetting {
    /// Tab-separated values; the header row follows `copy_header`.
    #[default]
    Tsv,
    Csv,
    Json,
    JsonPretty,
    Markdown,
    Html,
    Xml,
    /// SQL `INSERT` statements, when the rows are certainly of one table (else TSV, and said).
    Insert,
}

impl Choice for CopyFormatSetting {
    const ALL: &'static [Self] = &[
        CopyFormatSetting::Tsv,
        CopyFormatSetting::Csv,
        CopyFormatSetting::Json,
        CopyFormatSetting::JsonPretty,
        CopyFormatSetting::Markdown,
        CopyFormatSetting::Html,
        CopyFormatSetting::Xml,
        CopyFormatSetting::Insert,
    ];
    fn as_str(self) -> &'static str {
        match self {
            CopyFormatSetting::Tsv => "tsv",
            CopyFormatSetting::Csv => "csv",
            CopyFormatSetting::Json => "json",
            CopyFormatSetting::JsonPretty => "json_pretty",
            CopyFormatSetting::Markdown => "markdown",
            CopyFormatSetting::Html => "html",
            CopyFormatSetting::Xml => "xml",
            CopyFormatSetting::Insert => "insert",
        }
    }
}

/// `[editor] cursor_shape`: whether the terminal's cursor takes the shape of the editor's mode
/// (a block in Normal and Visual, a bar in Insert and every text input).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    On,
    /// The terminal's own cursor shape is left alone.
    Off,
}

impl Choice for CursorShape {
    const ALL: &'static [Self] = &[CursorShape::On, CursorShape::Off];
    fn as_str(self) -> &'static str {
        match self {
            CursorShape::On => "on",
            CursorShape::Off => "off",
        }
    }
}

/// `[editor] clipboard`: whether a yank, delete or change that names no register also goes to
/// the system clipboard (as Vim's `clipboard=unnamedplus`). `"+` and `"*` always do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorClipboard {
    #[default]
    On,
    /// Only `"+` and `"*` reach the system clipboard.
    Off,
}

impl Choice for EditorClipboard {
    const ALL: &'static [Self] = &[EditorClipboard::On, EditorClipboard::Off];
    fn as_str(self) -> &'static str {
        match self {
            EditorClipboard::On => "on",
            EditorClipboard::Off => "off",
        }
    }
}

/// `[editor] format_keyword_case`: how the formatter writes keywords.
impl Choice for KeywordCase {
    const ALL: &'static [Self] = &[KeywordCase::Preserve, KeywordCase::Upper, KeywordCase::Lower];
    fn as_str(self) -> &'static str {
        match self {
            KeywordCase::Preserve => "preserve",
            KeywordCase::Upper => "upper",
            KeywordCase::Lower => "lower",
        }
    }
}

/// `[editor] format_indent`: the spaces of one indent level of the formatter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormatIndent {
    #[default]
    Four,
    Two,
}

impl FormatIndent {
    pub fn spaces(self) -> u8 {
        match self {
            FormatIndent::Four => 4,
            FormatIndent::Two => 2,
        }
    }
}

impl Choice for FormatIndent {
    const ALL: &'static [Self] = &[FormatIndent::Four, FormatIndent::Two];
    fn as_str(self) -> &'static str {
        match self {
            FormatIndent::Four => "4",
            FormatIndent::Two => "2",
        }
    }
}

/// `[editor] completion_delay_ms`: how long the completion popup waits after the last keystroke
/// before it opens by itself (`0`: at once). Nothing opens before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompletionDelay {
    Off,
    Ms30,
    #[default]
    Ms60,
    Ms100,
    Ms150,
    Ms250,
}

impl CompletionDelay {
    pub fn millis(self) -> u64 {
        match self {
            CompletionDelay::Off => 0,
            CompletionDelay::Ms30 => 30,
            CompletionDelay::Ms60 => 60,
            CompletionDelay::Ms100 => 100,
            CompletionDelay::Ms150 => 150,
            CompletionDelay::Ms250 => 250,
        }
    }
}

impl Choice for CompletionDelay {
    const ALL: &'static [Self] = &[
        CompletionDelay::Ms60,
        CompletionDelay::Off,
        CompletionDelay::Ms30,
        CompletionDelay::Ms100,
        CompletionDelay::Ms150,
        CompletionDelay::Ms250,
    ];
    fn as_str(self) -> &'static str {
        match self {
            CompletionDelay::Off => "0",
            CompletionDelay::Ms30 => "30",
            CompletionDelay::Ms60 => "60",
            CompletionDelay::Ms100 => "100",
            CompletionDelay::Ms150 => "150",
            CompletionDelay::Ms250 => "250",
        }
    }
}

/// `[editor] auto_pairs`: whether brackets and quotes typed in Insert mode get their closing
/// character (off, as in Vim).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoPairs {
    #[default]
    Off,
    On,
}

impl Choice for AutoPairs {
    const ALL: &'static [Self] = &[AutoPairs::Off, AutoPairs::On];
    fn as_str(self) -> &'static str {
        match self {
            AutoPairs::Off => "off",
            AutoPairs::On => "on",
        }
    }
}

/// `[editor] soft_tab_backspace`: whether Backspace in Insert mode, after spaces that reach
/// back to the tab stop before the cursor, deletes them all at once (on, as Vim's
/// `softtabstop` does), or one at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoftTabBackspace {
    #[default]
    On,
    Off,
}

impl Choice for SoftTabBackspace {
    const ALL: &'static [Self] = &[SoftTabBackspace::On, SoftTabBackspace::Off];
    fn as_str(self) -> &'static str {
        match self {
            SoftTabBackspace::On => "on",
            SoftTabBackspace::Off => "off",
        }
    }
}

/// `[editor] run_hints`: whether the editor shows what a statement's last run did (its rows,
/// its error, …) as a dim hint after its last line (on by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunHints {
    #[default]
    On,
    Off,
}

impl Choice for RunHints {
    const ALL: &'static [Self] = &[RunHints::On, RunHints::Off];
    fn as_str(self) -> &'static str {
        match self {
            RunHints::On => "on",
            RunHints::Off => "off",
        }
    }
}

/// `[ui] yank_flash`: whether the cells a copy took from the results grid flash briefly (on by
/// default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum YankFlash {
    #[default]
    On,
    Off,
}

impl Choice for YankFlash {
    const ALL: &'static [Self] = &[YankFlash::On, YankFlash::Off];
    fn as_str(self) -> &'static str {
        match self {
            YankFlash::On => "on",
            YankFlash::Off => "off",
        }
    }
}

/// `[grid] cell_colors`: whether the result grid colors its values by the kind of their type
/// (`type`, the default) or draws them all as text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellColors {
    #[default]
    Type,
    Off,
}

impl Choice for CellColors {
    const ALL: &'static [Self] = &[CellColors::Type, CellColors::Off];
    fn as_str(self) -> &'static str {
        match self {
            CellColors::Type => "type",
            CellColors::Off => "off",
        }
    }
}

/// `[ui] animations`: whether parts of the screen move (the light along the Relations view's
/// lit lines and across its lit names). `auto` (the default) is on, except in a remote session, where each frame crosses
/// the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Animations {
    #[default]
    Auto,
    On,
    Off,
}

impl Choice for Animations {
    const ALL: &'static [Self] = &[Animations::Auto, Animations::On, Animations::Off];
    fn as_str(self) -> &'static str {
        match self {
            Animations::Auto => "auto",
            Animations::On => "on",
            Animations::Off => "off",
        }
    }
}

/// `[history] filters`: whether a table tab keeps the filters and orders it ran in the state
/// directory, to pick one again (on by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterHistory {
    #[default]
    On,
    Off,
}

impl Choice for FilterHistory {
    const ALL: &'static [Self] = &[FilterHistory::On, FilterHistory::Off];
    fn as_str(self) -> &'static str {
        match self {
            FilterHistory::On => "on",
            FilterHistory::Off => "off",
        }
    }
}

/// `[updates] check`: whether datarig asks GitHub once a day for its latest release (on by
/// default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateCheck {
    #[default]
    On,
    Off,
}

impl Choice for UpdateCheck {
    const ALL: &'static [Self] = &[UpdateCheck::On, UpdateCheck::Off];
    fn as_str(self) -> &'static str {
        match self {
            UpdateCheck::On => "on",
            UpdateCheck::Off => "off",
        }
    }
}

/// `[updates] whats_new`: whether What's new shows once by itself after an update (on by
/// default). `:whatsnew` shows it either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WhatsNewSetting {
    #[default]
    On,
    Off,
}

impl Choice for WhatsNewSetting {
    const ALL: &'static [Self] = &[WhatsNewSetting::On, WhatsNewSetting::Off];
    fn as_str(self) -> &'static str {
        match self {
            WhatsNewSetting::On => "on",
            WhatsNewSetting::Off => "off",
        }
    }
}

/// `[ui] background`: whether the theme paints its background, or the panes leave the
/// terminal's own background showing (a translucent terminal shows through).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiBackground {
    /// The theme's background is painted.
    #[default]
    Theme,
    /// The theme's background is left unpainted; dialogs and popups keep the theme's surface.
    Terminal,
}

impl Choice for UiBackground {
    const ALL: &'static [Self] = &[UiBackground::Theme, UiBackground::Terminal];
    fn as_str(self) -> &'static str {
        match self {
            UiBackground::Theme => "theme",
            UiBackground::Terminal => "terminal",
        }
    }
}

/// `[ui] changes_view`: the view the Changes tab of a result opens in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesView {
    /// One line per changed cell.
    #[default]
    List,
    /// The statements that apply the changes.
    Sql,
}

impl Choice for ChangesView {
    const ALL: &'static [Self] = &[ChangesView::List, ChangesView::Sql];
    fn as_str(self) -> &'static str {
        match self {
            ChangesView::List => "list",
            ChangesView::Sql => "sql",
        }
    }
}

/// `[monitor] interval`: how often the server monitor reads the server while its tab is shown
/// (every 2 seconds by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonitorInterval {
    S1,
    #[default]
    S2,
    S5,
    S10,
    S30,
    S60,
}

impl MonitorInterval {
    /// Every value, shortest first.
    pub const ALL: [MonitorInterval; 6] = [
        MonitorInterval::S1,
        MonitorInterval::S2,
        MonitorInterval::S5,
        MonitorInterval::S10,
        MonitorInterval::S30,
        MonitorInterval::S60,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            MonitorInterval::S1 => "1s",
            MonitorInterval::S2 => "2s",
            MonitorInterval::S5 => "5s",
            MonitorInterval::S10 => "10s",
            MonitorInterval::S30 => "30s",
            MonitorInterval::S60 => "60s",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str().eq_ignore_ascii_case(s))
    }

    pub fn duration(self) -> std::time::Duration {
        std::time::Duration::from_secs(match self {
            MonitorInterval::S1 => 1,
            MonitorInterval::S2 => 2,
            MonitorInterval::S5 => 5,
            MonitorInterval::S10 => 10,
            MonitorInterval::S30 => 30,
            MonitorInterval::S60 => 60,
        })
    }

    /// The next longer value (`longer`) or the next shorter one; the longest and the shortest
    /// stay where they are.
    pub fn step(self, longer: bool) -> Self {
        let at = Self::ALL.iter().position(|v| *v == self).unwrap_or(1);
        let to = if longer { (at + 1).min(Self::ALL.len() - 1) } else { at.saturating_sub(1) };
        Self::ALL[to]
    }
}

impl Choice for MonitorInterval {
    // The default first, as the trait has it.
    const ALL: &'static [Self] = &[
        MonitorInterval::S2,
        MonitorInterval::S1,
        MonitorInterval::S5,
        MonitorInterval::S10,
        MonitorInterval::S30,
        MonitorInterval::S60,
    ];
    fn as_str(self) -> &'static str {
        MonitorInterval::as_str(self)
    }
}

/// `[edit] paste_null`: the text an unquoted field of a range pasted into a result reads as
/// NULL. The default is `\N`, the form both servers' own dumps write NULL in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PasteNull {
    #[default]
    BackslashN,
    /// The word `NULL`.
    Null,
    /// No text is NULL: every field is a value.
    None,
}

impl Choice for PasteNull {
    const ALL: &'static [Self] = &[PasteNull::BackslashN, PasteNull::Null, PasteNull::None];
    fn as_str(self) -> &'static str {
        match self {
            PasteNull::BackslashN => "\\N",
            PasteNull::Null => "NULL",
            PasteNull::None => "none",
        }
    }
    // Exactly as written: `\n` is no token.
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == s)
    }
}

impl PasteNull {
    /// The text read as NULL (empty: none).
    pub fn token(self) -> &'static str {
        match self {
            PasteNull::BackslashN => "\\N",
            PasteNull::Null => "NULL",
            PasteNull::None => "",
        }
    }
}

/// `[ui] tips`: whether empty places (the welcome panel, an empty editor or result, the status
/// bar's spare room) show a tip about a key, and running an action from the menu a few times
/// names its key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tips {
    /// Tips keep coming back, taking turns; a key already used comes up less often.
    #[default]
    Always,
    /// A tip goes away once its key was used.
    UntilUsed,
    Off,
}

impl Choice for Tips {
    const ALL: &'static [Self] = &[Tips::Always, Tips::UntilUsed, Tips::Off];
    fn as_str(self) -> &'static str {
        match self {
            Tips::Always => "always",
            Tips::UntilUsed => "until_used",
            Tips::Off => "off",
        }
    }
    /// `on` (the value before there was a choice) is `always`.
    fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("on") {
            return Some(Tips::Always);
        }
        Self::ALL.iter().copied().find(|v| v.as_str().eq_ignore_ascii_case(s))
    }
}

/// `[secrets] macos_keychain_access`: how datarig reaches the macOS keychain. Accepted on every
/// platform; only the macOS keychain store reads it (see [`crate::secret::SwitchedKeychain`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeychainAccess {
    /// datarig calls the keychain itself (the Security framework). macOS ties an item's
    /// "Always Allow" to the binary that asked, so an unsigned new version is asked again.
    #[default]
    Direct,
    /// Through Apple's `/usr/bin/security` tool (`SecurityCliStore`): the
    /// items trust that tool, which stays the same across upgrades of datarig. Any program
    /// running as the same user can then read these passwords through the tool without being
    /// asked.
    SecurityTool,
}

impl Choice for KeychainAccess {
    const ALL: &'static [Self] = &[KeychainAccess::Direct, KeychainAccess::SecurityTool];
    fn as_str(self) -> &'static str {
        match self {
            KeychainAccess::Direct => "direct",
            KeychainAccess::SecurityTool => "security_tool",
        }
    }
}

/// `[explorer] size_heat`: whether, and in how many levels, the explorer colors the estimates
/// of the largest objects of each schema (the default, `3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeHeat {
    /// Amber from 1 MiB, red from 1 GiB.
    #[default]
    Three,
    /// Yellow from 1 MiB, amber from 100 MiB, orange from 1 GiB, red from 10 GiB.
    Five,
    Off,
}

impl Choice for SizeHeat {
    const ALL: &'static [Self] = &[SizeHeat::Three, SizeHeat::Five, SizeHeat::Off];
    fn as_str(self) -> &'static str {
        match self {
            SizeHeat::Three => "3",
            SizeHeat::Five => "5",
            SizeHeat::Off => "off",
        }
    }
    /// `on` (the value before there were levels) is `3`.
    fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("on") {
            return Some(SizeHeat::Three);
        }
        Self::ALL.iter().copied().find(|v| v.as_str().eq_ignore_ascii_case(s))
    }
}

/// The default of `osc52_max_bytes`: about 100 KB of base64 (75 KB of text). Terminals and
/// tmux drop longer OSC 52 sequences silently (tmux 3.x, many terminals cap them near here).
pub const OSC52_MAX_BYTES: usize = 100_000;

/// Display, result and clipboard settings. Each is written to the file only
/// when it differs from its default; set back to its default, its key is removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub commands_position: CommandsPosition,
    pub detail_view: DetailView,
    pub clipboard: ClipboardSetting,
    pub copy_header: CopyHeader,
    pub copy_format: CopyFormatSetting,
    /// `osc52_max_bytes`: the longest OSC 52 payload (base64 bytes) a copy sends; a longer copy
    /// is not sent through the terminal (it would be dropped without a word).
    pub osc52_max_bytes: usize,
    /// `[editor] cursor_shape`.
    pub cursor_shape: CursorShape,
    /// `[editor] clipboard`.
    pub editor_clipboard: EditorClipboard,
    /// `[editor] format_keyword_case`.
    pub format_case: KeywordCase,
    /// `[editor] format_indent`.
    pub format_indent: FormatIndent,
    /// `[editor] completion_delay_ms`.
    pub completion_delay: CompletionDelay,
    /// `[editor] auto_pairs`.
    pub auto_pairs: AutoPairs,
    /// `[editor] soft_tab_backspace`.
    pub soft_tab_backspace: SoftTabBackspace,
    /// `[editor] run_hints`.
    pub run_hints: RunHints,
    /// `[secrets] macos_keychain_access`.
    pub keychain_access: KeychainAccess,
    /// `[explorer] size_heat`.
    pub size_heat: SizeHeat,
    /// `[grid] cell_colors`.
    pub cell_colors: CellColors,
    /// `[ui] yank_flash`.
    pub yank_flash: YankFlash,
    /// `[ui] animations`.
    pub animations: Animations,
    /// `[ui] tips`.
    pub tips: Tips,
    /// `[ui] changes_view`.
    pub changes_view: ChangesView,
    /// `[ui] background`.
    pub background: UiBackground,
    /// `[edit] paste_null`.
    pub paste_null: PasteNull,
    /// `[history] filters`.
    pub filter_history: FilterHistory,
    /// `[results] count_timeout`: how long the server may count a result's rows for the user
    /// (`None`: no limit).
    pub count_timeout: Option<std::time::Duration>,
    /// `[updates] check`.
    pub update_check: UpdateCheck,
    /// `[updates] whats_new`.
    pub whats_new: WhatsNewSetting,
    /// `[monitor] interval`.
    pub monitor_interval: MonitorInterval,
    /// `idle_disconnect`: how long a profile's connection may sit unused before its sessions
    /// close (`None`: never); an environment may say otherwise.
    pub idle_disconnect: Option<std::time::Duration>,
    /// `lock_wait`: how long a query session's statement waits for a lock another session holds
    /// (`None`: the server's setting); an environment may say otherwise.
    pub lock_wait: Option<std::time::Duration>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            commands_position: CommandsPosition::default(),
            detail_view: DetailView::default(),
            clipboard: ClipboardSetting::default(),
            copy_header: CopyHeader::default(),
            copy_format: CopyFormatSetting::default(),
            osc52_max_bytes: OSC52_MAX_BYTES,
            cursor_shape: CursorShape::default(),
            editor_clipboard: EditorClipboard::default(),
            format_case: KeywordCase::default(),
            format_indent: FormatIndent::default(),
            completion_delay: CompletionDelay::default(),
            auto_pairs: AutoPairs::default(),
            soft_tab_backspace: SoftTabBackspace::default(),
            run_hints: RunHints::default(),
            keychain_access: KeychainAccess::default(),
            size_heat: SizeHeat::default(),
            cell_colors: CellColors::default(),
            yank_flash: YankFlash::default(),
            animations: Animations::default(),
            tips: Tips::default(),
            changes_view: ChangesView::default(),
            background: UiBackground::default(),
            paste_null: PasteNull::default(),
            filter_history: FilterHistory::default(),
            count_timeout: Some(COUNT_TIMEOUT),
            update_check: UpdateCheck::default(),
            whats_new: WhatsNewSetting::default(),
            monitor_interval: MonitorInterval::default(),
            idle_disconnect: None,
            lock_wait: None,
        }
    }
}

/// `[keymap.<context>]` tables: context name -> key notation -> action id (or `"none"`).
pub type KeymapConfig = BTreeMap<String, BTreeMap<String, String>>;

/// `icons`: Nerd Font icons next to profiles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconsSetting {
    /// Not decided yet (no `icons` key, or `auto`, the older default): text marks,
    /// and the app asks once, with a preview of the glyphs, and saves the answer as `on` or
    /// `off`. The terminal's name says nothing about its font (over SSH it is not even sent).
    #[default]
    Auto,
    On,
    Off,
}

impl IconsSetting {
    pub fn as_str(self) -> &'static str {
        match self {
            IconsSetting::Auto => "auto",
            IconsSetting::On => "on",
            IconsSetting::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(IconsSetting::Auto),
            "on" => Some(IconsSetting::On),
            "off" => Some(IconsSetting::Off),
            _ => None,
        }
    }

    /// Whether icons are shown: only once the user said so (`auto` draws text marks).
    pub fn on(self) -> bool {
        self == IconsSetting::On
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Format version of the file (1 when it has no `version`; [`CONFIG_VERSION`] for a new
    /// file).
    pub version: u32,
    pub language: String,
    pub icons: IconsSetting,
    /// `theme`: the name as written ([`crate::theme::DEFAULT`] without the key).
    pub theme: String,
    pub page_size: usize,
    /// Rows of a result kept in memory (`result_window_rows`); the rest spill to disk.
    pub result_window_rows: usize,
    /// The most a result's spill file may take (`spill_limit`; a policy may set its own).
    pub spill_limit: policy::SpillLimit,
    pub connections: Vec<ConnectionConfig>,
    /// `[tunnels.<name>]` tables, by name.
    pub tunnels: Vec<TunnelPreset>,
    /// `[startup.<name>]` tables (or `[sessions.<name>]`, their old name), by name.
    pub sessions: Vec<SessionPreset>,
    /// Every folder (`folders` plus the folders of the profiles).
    pub folders: Folders,
    /// Profile connected to most recently (the explorer puts its cursor there at launch). A v1
    /// file's profile name is resolved to that profile's id.
    pub last_used: Option<ProfileId>,
    /// `[secrets] default_source`.
    pub default_source: DefaultSource,
    /// `[commands] position`, `detail_view`, `clipboard`, `copy_header`.
    pub prefs: Prefs,
    /// User key remapping, validated by the TUI.
    pub keymap: KeymapConfig,
    /// `[policy.<name>]` tables.
    pub policies: Policies,
    /// Where changes are saved. `None`: nothing is written (no home directory, or the file
    /// has errors and must not be overwritten).
    pub path: Option<PathBuf>,
    /// The file exists (a missing default file has nothing to migrate).
    pub exists: bool,
    /// Some profiles or tunnel presets had no `id` in the file and got a new one in memory.
    pub ids_assigned: bool,
    /// The file as it was read, for the saves to tell what changed here from what changed there.
    pub base: Base,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            language: DEFAULT_LANGUAGE.into(),
            icons: IconsSetting::default(),
            theme: crate::theme::DEFAULT.into(),
            page_size: 500,
            result_window_rows: crate::results::WINDOW,
            spill_limit: policy::SpillLimit::default(),
            connections: Vec::new(),
            tunnels: Vec::new(),
            sessions: Vec::new(),
            folders: Folders::default(),
            last_used: None,
            default_source: DefaultSource::default(),
            prefs: Prefs::default(),
            keymap: KeymapConfig::new(),
            policies: Policies::default(),
            path: None,
            exists: false,
            ids_assigned: false,
            base: Base::default(),
        }
    }
}

impl Config {
    /// The launch-time migration has work to do: an old file, profiles without
    /// ids, or plaintext passwords. Never for a missing, unreadable or broken file, nor for one with
    /// something that is not known here ([`part`]): it writes the file as a whole, and what is not
    /// known may say where a password goes.
    pub fn needs_migration(&self) -> bool {
        self.path.is_some()
            && self.exists
            && self.base.unread().is_empty()
            && (self.version < CONFIG_VERSION
                || self.ids_assigned
                || self.connections.iter().any(has_movable_plaintext))
    }
}

/// A legacy plaintext password the launch-time migration moves (profiles whose source stores
/// passwords; a `command`, `env` or `prompt` profile never uses one).
pub fn has_movable_plaintext(c: &ConnectionConfig) -> bool {
    !c.password.is_empty() && c.password_source.unwrap_or(SourceKind::Keychain).stores_secret()
}

pub fn default_path(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(x) = env("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(Path::new(&x).join("datarig").join("config.toml"));
    }
    // `~/.config` on every OS; Windows usually has USERPROFILE instead of HOME.
    env("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env("USERPROFILE").filter(|v| !v.is_empty()))
        .map(|h| Path::new(&h).join(".config").join("datarig").join("config.toml"))
}

/// Why the config file cannot be used. The app then runs with the defaults and no profiles,
/// and saves nothing. The UI words each case; nothing here is shown as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// The file could not be read (`path` is the file).
    Read { path: PathBuf, fault: Fault },
    /// It is not valid TOML, or a key is unknown or a value has the wrong type.
    Syntax(Fault),
    /// A format version this build does not read.
    Version(u32),
    /// `key = value` is not valid (`profile`: in that profile; `allowed`: the literal values
    /// it takes, when there is a short list).
    Value { key: String, value: String, profile: Option<String>, allowed: Option<&'static str> },
    /// Two profiles have this id.
    DuplicateId(String),
    /// Profile `profile` has `password_source = "<source>"` but no `key`.
    Missing { key: &'static str, profile: String, source: &'static str },
    /// Profile `profile`'s SSH tunnel is on but `ssh.<key>` is empty.
    SshMissing { key: &'static str, profile: String },
    /// `[tunnels.<name>]` has a name a preset cannot have.
    TunnelName(String),
    /// Two tunnel presets have this id.
    DuplicateTunnelId(String),
    /// Tunnel preset `tunnel` has no `<key>`.
    TunnelMissing { key: &'static str, tunnel: String },
    /// Table `table` has both `key` and `alias`, its old name.
    Alias { table: String, key: &'static str, alias: &'static str },
    /// The file has both `[<key>.*]` tables and `[<alias>.*]` tables, their old name.
    AliasTables { key: &'static str, alias: &'static str },
    /// Profile `profile` has both `key` and `alias`, its old name.
    AliasProfile { profile: String, key: &'static str, alias: &'static str },
    /// `[startup.<name>]` has a name a preset cannot have.
    SessionName(String),
    /// `[startup.<name>]` has the name a profile's `startup` gives to "no preset" (`none`).
    SessionReserved(String),
    /// Startup SQL preset `preset` has no `<key>`.
    SessionMissing { key: &'static str, preset: String },
}

/// A [`ConfigError::Value`] for a top-level key.
fn bad(key: &str, value: impl std::fmt::Display) -> ConfigError {
    ConfigError::Value { key: key.to_string(), value: value.to_string(), profile: None, allowed: None }
}

impl ConfigError {
    /// A [`ConfigError::Value`] that takes the values `list`.
    fn allowed(mut self, list: Option<&'static str>) -> Self {
        if let ConfigError::Value { allowed, .. } = &mut self {
            *allowed = list;
        }
        self
    }

    /// A [`ConfigError::Value`] in the table of profile `name`. The value itself is not repeated.
    fn in_profile(self, name: &str) -> Self {
        match self.unshown() {
            ConfigError::Value { key, value, allowed, .. } => {
                ConfigError::Value { key, value, profile: Some(name.to_string()), allowed }
            }
            e => e,
        }
    }

    /// A [`ConfigError::Value`] that does not repeat the value ([`UNSHOWN`]).
    fn unshown(mut self) -> Self {
        if let ConfigError::Value { value, .. } = &mut self {
            *value = UNSHOWN.to_string();
        }
        self
    }
}

/// Load the config. Never fails: on error returns the defaults and **no** connections, no
/// path (nothing is written, nothing is migrated), plus the error to show as `error.config`.
pub fn load(cli_path: Option<PathBuf>) -> (Config, Option<ConfigError>) {
    let explicit = cli_path.is_some();
    let path = cli_path.or_else(|| default_path(|k| std::env::var(k).ok()));
    let Some(path) = path else {
        return (Config::default(), None);
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => {
            // Saving later creates the default file.
            return (Config { path: Some(path), ..Config::default() }, None);
        }
        Err(e) => return (Config::default(), Some(ConfigError::Read { fault: Fault::io_at(&e, &path), path })),
    };
    // As far as this version knows it: what it left out is in `base`.
    match part::read(&text) {
        Ok(part::InPart { config: mut cfg, .. }) => {
            cfg.path = Some(path);
            cfg.exists = true;
            (cfg, None)
        }
        Err(e) => (Config::default(), Some(e)),
    }
}

pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let f: FileConfig = toml::from_str(text).map_err(|e| ConfigError::Syntax(Fault::toml_de(text, &e)))?;
    let version = f.version.unwrap_or(1);
    if version == 0 || version > CONFIG_VERSION {
        return Err(ConfigError::Version(version));
    }
    let language = f.language.unwrap_or_else(|| DEFAULT_LANGUAGE.into());
    if !matches!(language.as_str(), "auto" | "en" | "ko") {
        return Err(bad("language", &language).allowed(Some("auto, en, ko")));
    }
    let icons = match f.icons {
        None => IconsSetting::default(),
        Some(v) => IconsSetting::parse(&v).ok_or_else(|| bad("icons", &v).allowed(Some("auto, on, off")))?,
    };
    let theme = f.theme.map_or_else(|| crate::theme::DEFAULT.to_string(), |t| t.trim().to_string());
    let page_size = f.page_size.unwrap_or(500);
    if page_size == 0 || page_size > i32::MAX as usize {
        return Err(bad("page_size", page_size));
    }
    let result_window_rows = match f.result_window_rows {
        None => crate::results::WINDOW,
        Some(n) if (crate::results::MIN_WINDOW as i64..=10_000_000).contains(&n) => n as usize,
        Some(n) => return Err(bad("result_window_rows", n).allowed(Some("1000 to 10000000"))),
    };
    let spill_limit = match &f.spill_limit {
        None => policy::SpillLimit::default(),
        Some(v) => policy::parse_size(v).map_err(|e| bad("spill_limit", e).allowed(Some(SIZES)))?,
    };
    let (cursor_shape, editor_clipboard, format_case, format_indent, auto_pairs, soft_tab, run_hints, delay) = f
        .editor
        .map(|e| {
            (
                e.cursor_shape,
                e.clipboard,
                e.format_keyword_case,
                e.format_indent,
                e.auto_pairs,
                e.soft_tab_backspace,
                e.run_hints,
                e.completion_delay_ms,
            )
        })
        .unwrap_or_default();
    let (ui_flash, ui_animations, ui_tips, ui_changes, ui_background) =
        f.ui.map(|u| (u.yank_flash, u.animations, u.tips, u.changes_view, u.background)).unwrap_or_default();
    let paste_null = f.edit.and_then(|e| e.paste_null);
    let filter_history = f.history.and_then(|h| h.filters);
    let count_timeout = f.results.and_then(|r| r.count_timeout);
    let (update_check, whats_new) = f.updates.map(|u| (u.check, u.whats_new)).unwrap_or_default();
    let monitor_interval = f.monitor.and_then(|m| m.interval);
    let (default_source, keychain_access) =
        f.secrets.map(|s| (s.default_source, s.macos_keychain_access)).unwrap_or_default();
    let default_source = match default_source {
        None => DefaultSource::default(),
        Some(v) => DefaultSource::parse(&v).ok_or_else(|| {
            bad("secrets.default_source", &v).allowed(Some("auto, keychain, file, command, env, prompt"))
        })?,
    };
    let prefs = Prefs {
        commands_position: choice("commands.position", f.commands.and_then(|c| c.position), "popup, bottom")?,
        detail_view: choice("detail_view", f.detail_view, "panel, statusbar")?,
        clipboard: choice("clipboard", f.clipboard, "auto, system, osc52")?,
        copy_header: choice("copy_header", f.copy_header, "auto, on, off")?,
        copy_format: choice("copy_format", f.copy_format, "tsv, csv, json, json_pretty, markdown, html, xml, insert")?,
        osc52_max_bytes: match f.osc52_max_bytes {
            None => OSC52_MAX_BYTES,
            Some(n) if n > 0 => usize::try_from(n).map_err(|_| bad("osc52_max_bytes", n))?,
            Some(n) => return Err(bad("osc52_max_bytes", n)),
        },
        cursor_shape: choice("editor.cursor_shape", cursor_shape, "on, off")?,
        editor_clipboard: choice("editor.clipboard", editor_clipboard, "on, off")?,
        format_case: choice("editor.format_keyword_case", format_case, "preserve, upper, lower")?,
        format_indent: match format_indent {
            None => FormatIndent::default(),
            Some(n) => FormatIndent::parse(&n.to_string())
                .ok_or_else(|| bad("editor.format_indent", n).allowed(Some("4, 2")))?,
        },
        completion_delay: match delay {
            None => CompletionDelay::default(),
            Some(n) => CompletionDelay::parse(&n.to_string())
                .ok_or_else(|| bad("editor.completion_delay_ms", n).allowed(Some("60, 0, 30, 100, 150, 250")))?,
        },
        auto_pairs: choice("editor.auto_pairs", auto_pairs, "off, on")?,
        soft_tab_backspace: choice("editor.soft_tab_backspace", soft_tab, "on, off")?,
        run_hints: choice("editor.run_hints", run_hints, "on, off")?,
        keychain_access: choice("secrets.macos_keychain_access", keychain_access, "direct, security_tool")?,
        size_heat: choice(
            "explorer.size_heat",
            f.explorer.and_then(|e| e.size_heat).map(|v| match v {
                toml::Value::String(s) => s,
                other => other.to_string(),
            }),
            "3, 5, off",
        )?,
        cell_colors: choice("grid.cell_colors", f.grid.and_then(|g| g.cell_colors), "type, off")?,
        yank_flash: choice("ui.yank_flash", ui_flash, "on, off")?,
        animations: choice("ui.animations", ui_animations, "auto, on, off")?,
        tips: choice(
            "ui.tips",
            ui_tips.map(|v| match v {
                toml::Value::String(s) => s,
                toml::Value::Boolean(true) => "always".into(),
                toml::Value::Boolean(false) => "off".into(),
                other => other.to_string(),
            }),
            "always, until_used, off",
        )?,
        changes_view: choice("ui.changes_view", ui_changes, "list, sql")?,
        background: choice("ui.background", ui_background, "theme, terminal")?,
        paste_null: choice("edit.paste_null", paste_null, "\\N, NULL, none")?,
        filter_history: choice(
            "history.filters",
            filter_history.map(|v| match v {
                toml::Value::String(s) => s,
                toml::Value::Boolean(true) => "on".into(),
                toml::Value::Boolean(false) => "off".into(),
                other => other.to_string(),
            }),
            "on, off",
        )?,
        count_timeout: match &count_timeout {
            None => Some(COUNT_TIMEOUT),
            Some(v) => policy::parse_count_timeout(v)
                .map_err(|e| bad("results.count_timeout", e).allowed(Some(COUNT_TIMEOUT_VALUES)))?,
        },
        update_check: choice("updates.check", update_check, "on, off")?,
        whats_new: choice("updates.whats_new", whats_new, "on, off")?,
        monitor_interval: choice("monitor.interval", monitor_interval, "1s, 2s, 5s, 10s, 30s, 60s")?,
        idle_disconnect: match &f.idle_disconnect {
            None => None,
            Some(v) => policy::parse_idle_disconnect(v)
                .map_err(|e| bad("idle_disconnect", e).allowed(Some(IDLE_DISCONNECT)))?,
        },
        lock_wait: match &f.lock_wait {
            None => None,
            Some(v) => policy::parse_lock_wait(v).map_err(|e| bad("lock_wait", e).allowed(Some(LOCK_WAIT)))?,
        },
    };
    // The file as written: the environments' order and which keys a profile has (a key and its
    // old name together are an error, so a file that cannot be read this way is not read at all).
    let doc = text.parse::<DocumentMut>().map_err(|e| ConfigError::Syntax(Fault::toml_edit(text, &e)))?;
    // The environments in the file's order (the deserializer sorts its map by name).
    let order: Vec<String> = doc
        .get("policy")
        .and_then(Item::as_table_like)
        .map(|t| t.iter().map(|(k, _)| k.to_string()).collect())
        .unwrap_or_default();
    let mut sections: Vec<(&String, &PolicySection)> = f.policy.iter().collect();
    sections.sort_by_key(|(name, _)| order.iter().position(|o| o == *name).unwrap_or(usize::MAX));
    let mut policies = Policies::default();
    for (name, p) in sections {
        let items = p.items();
        let has = |key: &str| items.iter().any(|(k, _)| *k == key);
        if let Some(&(key, alias)) = ENV_ALIASES.iter().find(|(key, alias)| has(key) && has(alias)) {
            return Err(ConfigError::Alias { table: format!("policy.{name}"), key, alias });
        }
        let mut e = policy::Environment::new(name, Policy::default());
        for (key, v) in items {
            policy_item(name, key, &v, &mut e)?;
        }
        e.origin = Some(name.clone());
        policies.insert(name, e.policy.clone());
        if name != policy::DEFAULT
            && let Some(env) = policies.environments_mut().iter_mut().find(|x| x.name == *name)
        {
            (env.color, env.badge) = (e.color, e.badge);
        }
    }
    let mut folders = Folders::default();
    for s in &f.folders {
        folders.insert(&FolderPath::parse(s).map_err(|_| bad("folders", s))?);
    }
    let mut ids_assigned = false;
    let mut tunnels = Vec::new();
    let mut tunnel_ids = HashSet::new();
    for (name, t) in f.tunnels {
        if tunnel::name_problem(&name).is_some() {
            return Err(ConfigError::TunnelName(name));
        }
        let mut p = t.into_preset(&name);
        if p.id.is_unset() {
            p.id = TunnelId::new();
            ids_assigned = true;
        } else if !tunnel_ids.insert(p.id) {
            return Err(ConfigError::DuplicateTunnelId(p.id.to_string()));
        }
        match p.settings.problem() {
            Some(SshProblem::Missing(key)) => return Err(ConfigError::TunnelMissing { key, tunnel: name }),
            Some(SshProblem::Invalid(key)) => {
                let value = match key {
                    "port" => p.settings.port.to_string(),
                    _ => p.settings.secret_env.clone().unwrap_or_default(),
                };
                return Err(bad(&format!("tunnels.{name}.{key}"), value).unshown());
            }
            None => {}
        }
        tunnels.push(p);
    }
    let (presets_key, presets) = match (f.startup, f.sessions) {
        (Some(_), Some(_)) => return Err(ConfigError::AliasTables { key: "startup", alias: "sessions" }),
        (Some(t), None) => ("startup", t),
        (None, t) => ("sessions", t.unwrap_or_default()),
    };
    let mut sessions = Vec::new();
    for (name, t) in presets {
        if session::name_problem(&name).is_some() {
            return Err(ConfigError::SessionName(name));
        }
        if session::same_name(&name, session::NONE) {
            return Err(ConfigError::SessionReserved(name));
        }
        let dbms = match t.dbms.as_deref() {
            None => return Err(ConfigError::SessionMissing { key: "dbms", preset: name }),
            Some(d) => Dbms::parse(d).ok_or_else(|| {
                bad(&format!("{presets_key}.{name}.dbms"), d).allowed(Some("\"postgres\", \"mysql\""))
            })?,
        };
        sessions.push(SessionPreset {
            id: SessionPresetId::new(),
            name: name.clone(),
            dbms,
            sql: t.sql,
            origin: Some(name),
        });
    }
    let mut connections = f.connections;
    // Whether the table of profile `i` (the file's order) has `key`.
    let profile_has = |i: usize, key: &str| match doc.get("connections") {
        Some(Item::ArrayOfTables(a)) => a.get(i).is_some_and(|t| t.contains_key(key)),
        Some(Item::Value(Value::Array(a))) => {
            a.get(i).and_then(Value::as_inline_table).is_some_and(|t| t.contains_key(key))
        }
        _ => false,
    };
    let mut seen = HashSet::new();
    for (i, c) in connections.iter_mut().enumerate() {
        for &(key, alias) in &STARTUP_ALIASES[1..] {
            if profile_has(i, key) && profile_has(i, alias) {
                return Err(ConfigError::AliasProfile { profile: c.name.clone(), key, alias });
            }
        }
        // The key the profile names its preset with, for its errors.
        let session_key = if c.old_session.is_some() { "session" } else { "startup" };
        if let Some(r) = c.old_session.take() {
            c.session = r;
        }
        if let Some(sql) = c.old_session_sql.take() {
            c.session_sql = sql;
        }
        if c.id.is_unset() {
            c.id = ProfileId::new();
            ids_assigned = true;
        } else if !seen.insert(c.id) {
            return Err(ConfigError::DuplicateId(c.id.to_string()));
        }
        if let Some(folder) = &c.folder {
            let p = FolderPath::parse(folder).map_err(|_| bad("folder", folder).in_profile(&c.name))?;
            folders.insert(&p);
        }
        if let Some(color) = &c.color
            && ProfileColor::parse(color).is_none()
        {
            return Err(bad("color", color).in_profile(&c.name).allowed(Some("red, green, blue, … #rrggbb")));
        }
        match c.password_source {
            Some(SourceKind::Command) if c.password_command.as_deref().is_none_or(|s| s.trim().is_empty()) => {
                return Err(ConfigError::Missing {
                    key: "password_command",
                    profile: c.name.clone(),
                    source: "command",
                });
            }
            Some(SourceKind::Env) => match c.password_env.as_deref() {
                Some(n) if valid_env_name(n) => {}
                Some(n) => return Err(bad("password_env", n).in_profile(&c.name)),
                None => {
                    return Err(ConfigError::Missing { key: "password_env", profile: c.name.clone(), source: "env" });
                }
            },
            _ => {}
        }
        if let Some(ssh) = &c.ssh {
            match ssh.problem() {
                Some(SshProblem::Missing(key)) => {
                    return Err(ConfigError::SshMissing { key, profile: c.name.clone() });
                }
                Some(SshProblem::Invalid(key)) => {
                    let value = match key {
                        "port" => ssh.port.to_string(),
                        _ => ssh.secret_env.clone().unwrap_or_default(),
                    };
                    return Err(bad(&format!("ssh.{key}"), value).in_profile(&c.name));
                }
                None => {}
            }
        }
        // A preset is named by its name: an empty one names none (and is not "no tunnel").
        if c.tunnel.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(bad("tunnel", "\"\"").in_profile(&c.name));
        }
        // The same for a session preset (`"none"` is no preset).
        if matches!(&c.session, SessionRef::Named(n) if n.trim().is_empty()) {
            return Err(bad(session_key, "\"\"").in_profile(&c.name).allowed(Some("\"<preset>\", \"none\"")));
        }
        // `"None"`, `"NONE"`: meant as none, which is written `"none"` (never a preset's name).
        if let SessionRef::Named(n) = &c.session
            && session::same_name(n, session::NONE)
        {
            return Err(bad(session_key, n).in_profile(&c.name).allowed(Some("\"none\"")));
        }
        c.origin = Some(c.name.clone());
        c.normalize();
    }
    // A v1 file stores the profile's name; a v2 file its id.
    let last_used = f.last_used.and_then(|s| {
        ProfileId::parse(&s)
            .filter(|id| connections.iter().any(|c| c.id == *id))
            .or_else(|| connections.iter().find(|c| c.name == s).map(|c| c.id))
    });
    Ok(Config {
        version,
        language,
        icons,
        theme,
        page_size,
        result_window_rows,
        spill_limit,
        connections,
        tunnels,
        sessions,
        folders,
        last_used,
        default_source,
        prefs,
        keymap: f.keymap,
        policies,
        path: None,
        exists: false,
        ids_assigned,
        base: Base::default(),
    })
}

/// Replace a value but keep its decoration (e.g. a trailing `# comment`) and key position.
fn set(t: &mut Table, key: &str, v: impl Into<Value>) {
    let mut v: Value = v.into();
    if let Some(old) = t.get_mut(key).and_then(Item::as_value_mut) {
        *v.decor_mut() = old.decor().clone();
        *old = v;
        return;
    }
    t.insert(key, Item::Value(v));
}

/// Set `key` to `v`, or remove it for `None`.
fn set_opt(t: &mut Table, key: &str, v: Option<&str>) {
    match v {
        Some(v) => set(t, key, v),
        None => {
            t.remove(key);
        }
    }
}

/// Write setting `key` of table `t` (`default`: `v` is its default value). Not the default: set
/// it (keeping its comments and place). The default: remove the key when the file has another
/// value (the setting went back to its default), leave it when the file already says `v`, never
/// add it. Returns the comments of a removed key that had no following key to go to.
fn setting(t: &mut Table, key: &str, v: Value, default: bool) -> Result<String, Fault> {
    match t.get(key) {
        Some(i) if !i.is_value() => {
            Err(Fault::new(FaultKind::Shape { key: key.into() }, format!("{key} must be a single value")))
        }
        Some(_) if default && !t.get(key).and_then(Item::as_value).is_some_and(|old| same(old, &v)) => {
            Ok(remove_keeping_comments(t, key))
        }
        _ if default => Ok(String::new()),
        _ => {
            set(t, key, v);
            Ok(String::new())
        }
    }
}

/// Whether two values are the same string or integer (their formatting aside).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(x), Value::String(y)) => x.value() == y.value(),
        (Value::Integer(x), Value::Integer(y)) => x.value() == y.value(),
        _ => false,
    }
}

/// [`setting`] for `key` of the table `table` (`[editor] cursor_shape`, also an inline table). A table
/// the setting emptied goes too, unless comments hang on it.
fn nested_setting(doc: &mut DocumentMut, table: &str, key: &str, (v, default): (Value, bool)) -> Result<String, Fault> {
    let shape = || Fault::new(FaultKind::Shape { key: table.into() }, format!("{table} must be a table"));
    if default && doc.get(table).is_none() {
        return Ok(String::new());
    }
    let orphans = match doc.entry(table).or_insert_with(|| Item::Table(Table::new())) {
        Item::Table(t) => {
            let orphans = setting(t, key, v, default)?;
            let comments = |d: &toml_edit::Decor| {
                [d.prefix(), d.suffix()].into_iter().flatten().any(|r| r.as_str().is_some_and(|s| s.contains('#')))
            };
            if t.is_empty() && !comments(t.decor()) {
                doc.remove(table);
            }
            orphans
        }
        Item::Value(Value::InlineTable(t)) => {
            // Any other value goes back to the default, a boolean or a number as much as a
            // string, as [`setting`] does for a table.
            if !default {
                t.insert(key, v);
            } else if t.get(key).is_some_and(|old| !same(old, &v)) {
                t.remove(key);
            }
            String::new()
        }
        _ => return Err(shape()),
    };
    Ok(orphans)
}

/// Remove the retired `key` of the table `table` (also an inline table), with the comments
/// around it kept as [`remove_keeping_comments`] does. A table left empty goes too, unless
/// comments hang on it.
fn retire(doc: &mut DocumentMut, table: &str, key: &str) -> String {
    match doc.get_mut(table) {
        Some(Item::Table(t)) if t.contains_key(key) => {
            let orphans = remove_keeping_comments(t, key);
            let commented = [t.decor().prefix(), t.decor().suffix()]
                .into_iter()
                .flatten()
                .any(|r| r.as_str().is_some_and(|s| s.contains('#')));
            if t.is_empty() && !commented {
                doc.remove(table);
            }
            orphans
        }
        Some(Item::Value(Value::InlineTable(t))) if t.contains_key(key) => {
            t.remove(key);
            if t.is_empty() {
                doc.remove(table);
            }
            String::new()
        }
        _ => String::new(),
    }
}

/// Remove `key` from `t`, moving the comments around it (the lines before it, the comment after
/// its value) to the key that follows it. Without one, they are returned for the caller to
/// keep elsewhere.
fn remove_keeping_comments(t: &mut Table, key: &str) -> String {
    let raw = |r: Option<&toml_edit::RawString>| r.and_then(|r| r.as_str()).unwrap_or_default().to_string();
    let prefix = raw(t.key(key).and_then(|k| k.leaf_decor().prefix()));
    let suffix = raw(t.get(key).and_then(Item::as_value).and_then(|v| v.decor().suffix()));
    let next = t
        .iter()
        .map(|(k, _)| k.to_string())
        .skip_while(|k| k != key)
        .skip(1)
        .find(|k| t.get(k).is_some_and(Item::is_value));
    t.remove(key);
    let mut moved = if prefix.contains('#') { prefix } else { String::new() };
    if let Some(c) = suffix.find('#') {
        moved.push_str(&suffix[c..]);
        moved.push('\n');
    }
    if moved.is_empty() {
        return moved;
    }
    match next.and_then(|n| t.key_mut(&n)) {
        Some(mut k) => {
            let old = raw(k.leaf_decor().prefix());
            let sep = if moved.starts_with('\n') || old.is_empty() { "" } else { "\n" };
            k.leaf_decor_mut().set_prefix(format!("{moved}{sep}{}", old.trim_start_matches('\n')));
            String::new()
        }
        None => moved,
    }
}

/// `t` with `id` as its first key (the rest keep their order and comments).
fn with_id_first(t: &Table, id: &str) -> Table {
    let mut out = Table::new();
    out.insert("id", Item::Value(id.into()));
    for (k, item) in t.iter() {
        match t.key(k) {
            Some(key) => out.insert_formatted(key, item.clone()),
            None => out.insert(k, item.clone()),
        };
    }
    *out.decor_mut() = t.decor().clone();
    out.set_position(t.position());
    out
}

/// App-wide settings written to the file.
#[derive(Clone, Copy, Debug)]
pub struct Settings<'a> {
    /// Format version to record. `version` is written once it is 2 or more (or already in the
    /// file); a file still being migrated keeps its old version.
    pub version: u32,
    pub language: &'a str,
    pub icons: IconsSetting,
    /// `theme`, as the user chose it (also a name that did not resolve: it is kept).
    pub theme: &'a str,
    pub default_source: DefaultSource,
    pub prefs: Prefs,
}

/// The profile part of the file: `[[connections]]`, `[tunnels.*]`, the environments
/// (`[policy.*]`), `folders` and `last_used`.
#[derive(Clone, Copy)]
pub struct Profiles<'a> {
    pub connections: &'a [ConnectionConfig],
    pub tunnels: &'a [TunnelPreset],
    /// `None` leaves the `[sessions.*]` tables as they are.
    pub sessions: Option<&'a [SessionPreset]>,
    /// `None` leaves the environments' `[policy.*]` tables as they are.
    pub environments: Option<&'a [policy::Environment]>,
    /// The default rules (`[policy.default]`); `None` leaves that table as it is.
    pub default_rules: Option<&'a Policy>,
    pub folders: &'a Folders,
    /// `None` removes the key.
    pub last_used: Option<ProfileId>,
}

/// `text` (a config file) with the settings and (when `profiles` is `Some`) the connection profiles,
/// tunnel presets, folders and `last_used` written into it, everything else in it preserved
/// (comments, key order, `[keymap.*]`). It makes all of them what they are here, also those that
/// `text` got from somebody else: a save goes through [`Base::save`].
///
/// A profile's table is found by its `id`, else by its name when it was read
/// ([`ConnectionConfig::origin`]; a table without `id` right after the migration), so its
/// comments survive; the `id` is then added as its first key. A tunnel preset's table is found
/// the same way ([`TunnelPreset::origin`]), and moves to its new name when it was renamed. An
/// environment's table is found by the name it was read with ([`policy::Environment::origin`]),
/// moves the same way, and only its items whose value changed are written.
fn render(text: &str, settings: Settings, profiles: Option<Profiles>) -> Result<String, Fault> {
    let Settings { version, language, icons, theme, default_source, prefs } = settings;
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| Fault::toml_edit(text, &e))?;
    if version >= CONFIG_VERSION || doc.contains_key("version") {
        set(doc.as_table_mut(), "version", i64::from(version));
    }
    // Each setting: written when it is not its default; back at its default, the key goes (its
    // comments stay); a file that already says the default is left as it is.
    let root = doc.as_table_mut();
    let mut orphans = String::new();
    orphans += &setting(root, "language", language.into(), language == DEFAULT_LANGUAGE)?;
    orphans += &setting(root, "icons", icons.as_str().into(), icons == IconsSetting::Auto)?;
    orphans += &setting(root, "theme", theme.into(), theme == crate::theme::DEFAULT)?;
    orphans +=
        &setting(root, "detail_view", prefs.detail_view.as_str().into(), prefs.detail_view == DetailView::default())?;
    orphans +=
        &setting(root, "clipboard", prefs.clipboard.as_str().into(), prefs.clipboard == ClipboardSetting::default())?;
    orphans +=
        &setting(root, "copy_header", prefs.copy_header.as_str().into(), prefs.copy_header == CopyHeader::default())?;
    let format = prefs.copy_format;
    orphans += &setting(root, "copy_format", format.as_str().into(), format == CopyFormatSetting::default())?;
    let osc = i64::try_from(prefs.osc52_max_bytes).unwrap_or(i64::MAX);
    orphans += &setting(root, "osc52_max_bytes", osc.into(), prefs.osc52_max_bytes == OSC52_MAX_BYTES)?;
    let idle = prefs.idle_disconnect;
    orphans += &setting(root, "idle_disconnect", policy::format_timeout(idle).into(), idle.is_none())?;
    let lock = prefs.lock_wait;
    orphans += &setting(root, "lock_wait", policy::format_timeout(lock).into(), lock.is_none())?;
    orphans += &retire(&mut doc, "editor", "mode");
    let shape = (prefs.cursor_shape.as_str().into(), prefs.cursor_shape == CursorShape::default());
    orphans += &nested_setting(&mut doc, "editor", "cursor_shape", shape)?;
    let clip = (prefs.editor_clipboard.as_str().into(), prefs.editor_clipboard == EditorClipboard::default());
    orphans += &nested_setting(&mut doc, "editor", "clipboard", clip)?;
    let case = (prefs.format_case.as_str().into(), prefs.format_case == KeywordCase::default());
    orphans += &nested_setting(&mut doc, "editor", "format_keyword_case", case)?;
    let indent = (i64::from(prefs.format_indent.spaces()).into(), prefs.format_indent == FormatIndent::default());
    orphans += &nested_setting(&mut doc, "editor", "format_indent", indent)?;
    let delay = (
        i64::try_from(prefs.completion_delay.millis()).unwrap_or(0).into(),
        prefs.completion_delay == CompletionDelay::default(),
    );
    orphans += &nested_setting(&mut doc, "editor", "completion_delay_ms", delay)?;
    let pairs = (prefs.auto_pairs.as_str().into(), prefs.auto_pairs == AutoPairs::default());
    orphans += &nested_setting(&mut doc, "editor", "auto_pairs", pairs)?;
    let soft = (prefs.soft_tab_backspace.as_str().into(), prefs.soft_tab_backspace == SoftTabBackspace::default());
    orphans += &nested_setting(&mut doc, "editor", "soft_tab_backspace", soft)?;
    let hints = (prefs.run_hints.as_str().into(), prefs.run_hints == RunHints::default());
    orphans += &nested_setting(&mut doc, "editor", "run_hints", hints)?;
    let heat = (prefs.size_heat.as_str().into(), prefs.size_heat == SizeHeat::default());
    orphans += &nested_setting(&mut doc, "explorer", "size_heat", heat)?;
    let colors = (prefs.cell_colors.as_str().into(), prefs.cell_colors == CellColors::default());
    orphans += &nested_setting(&mut doc, "grid", "cell_colors", colors)?;
    let flash = (prefs.yank_flash.as_str().into(), prefs.yank_flash == YankFlash::default());
    orphans += &nested_setting(&mut doc, "ui", "yank_flash", flash)?;
    let animations = (prefs.animations.as_str().into(), prefs.animations == Animations::default());
    orphans += &nested_setting(&mut doc, "ui", "animations", animations)?;
    let tips = (prefs.tips.as_str().into(), prefs.tips == Tips::default());
    orphans += &nested_setting(&mut doc, "ui", "tips", tips)?;
    let changes = (prefs.changes_view.as_str().into(), prefs.changes_view == ChangesView::default());
    orphans += &nested_setting(&mut doc, "ui", "changes_view", changes)?;
    let background = (prefs.background.as_str().into(), prefs.background == UiBackground::default());
    orphans += &nested_setting(&mut doc, "ui", "background", background)?;
    let null = (prefs.paste_null.as_str().into(), prefs.paste_null == PasteNull::default());
    orphans += &nested_setting(&mut doc, "edit", "paste_null", null)?;
    let history = (prefs.filter_history.as_str().into(), prefs.filter_history == FilterHistory::default());
    orphans += &nested_setting(&mut doc, "history", "filters", history)?;
    let count = (policy::format_timeout(prefs.count_timeout).into(), prefs.count_timeout == Some(COUNT_TIMEOUT));
    orphans += &nested_setting(&mut doc, "results", "count_timeout", count)?;
    let check = (prefs.update_check.as_str().into(), prefs.update_check == UpdateCheck::default());
    orphans += &nested_setting(&mut doc, "updates", "check", check)?;
    let whats_new = (prefs.whats_new.as_str().into(), prefs.whats_new == WhatsNewSetting::default());
    orphans += &nested_setting(&mut doc, "updates", "whats_new", whats_new)?;
    let interval = (prefs.monitor_interval.as_str().into(), prefs.monitor_interval == MonitorInterval::default());
    orphans += &nested_setting(&mut doc, "monitor", "interval", interval)?;
    let source = (default_source.as_str().into(), default_source == DefaultSource::Auto);
    orphans += &nested_setting(&mut doc, "secrets", "default_source", source)?;
    let access = (prefs.keychain_access.as_str().into(), prefs.keychain_access == KeychainAccess::default());
    orphans += &nested_setting(&mut doc, "secrets", "macos_keychain_access", access)?;
    let position = (prefs.commands_position.as_str().into(), prefs.commands_position == CommandsPosition::default());
    orphans += &nested_setting(&mut doc, "commands", "position", position)?;
    if !orphans.is_empty() {
        let trailing = doc.trailing().as_str().unwrap_or_default().to_string();
        doc.set_trailing(format!("{trailing}{orphans}"));
    }
    if let Some(Profiles { connections: conns, tunnels, sessions, environments, default_rules, folders, last_used }) =
        profiles
    {
        match last_used {
            Some(id) => set(doc.as_table_mut(), "last_used", id.to_string()),
            None => {
                doc.remove("last_used");
            }
        }
        if !folders.is_empty() || doc.contains_key("folders") {
            let arr: Array = folders.iter().map(FolderPath::as_str).collect();
            set(doc.as_table_mut(), "folders", arr);
        }
        let old: Vec<Table> = doc
            .get("connections")
            .and_then(Item::as_array_of_tables)
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        // Tables keep their document positions; hand them out in the new order so a reordered
        // list is written in that order, still at the same place in the file.
        let mut positions: Vec<isize> = old.iter().filter_map(Table::position).collect();
        positions.sort_unstable();
        let mut arr = ArrayOfTables::new();
        for (i, c) in conns.iter().enumerate() {
            let id = c.id.to_string();
            let found = old.iter().find(|t| t.get("id").and_then(Item::as_str) == Some(id.as_str())).or_else(|| {
                c.origin.as_deref().and_then(|o| {
                    old.iter().find(|t| !t.contains_key("id") && t.get("name").and_then(Item::as_str) == Some(o))
                })
            });
            let mut t = match found {
                Some(t) if t.contains_key("id") => t.clone(),
                Some(t) => with_id_first(t, &id),
                None => with_id_first(&Table::new(), &id),
            };
            set(&mut t, "id", id.as_str());
            set(&mut t, "name", c.name.as_str());
            set(&mut t, "driver", c.driver.as_str());
            set_opt(&mut t, "folder", c.folder.as_deref());
            set_opt(&mut t, "color", c.color.as_deref());
            set_opt(&mut t, "icon", c.icon.as_deref());
            set_opt(&mut t, "policy", c.policy.as_deref());
            set_opt(&mut t, "password_source", c.password_source.map(SourceKind::as_str));
            set_opt(&mut t, "password_command", c.password_command.as_deref());
            set_opt(&mut t, "password_env", c.password_env.as_deref());
            if c.statement_cache {
                t.remove("statement_cache");
            } else {
                set(&mut t, "statement_cache", false);
            }
            set_opt(&mut t, "path", c.path.as_deref());
            set_opt(&mut t, "sslrootcert", c.sslrootcert.as_deref());
            set_opt(&mut t, "sslcert", c.sslcert.as_deref());
            set_opt(&mut t, "sslkey", c.sslkey.as_deref());
            set_opt(&mut t, "server_public_key_file", c.server_public_key_file.as_deref());
            if c.allow_public_key_retrieval {
                set(&mut t, "allow_public_key_retrieval", true);
            } else {
                t.remove("allow_public_key_retrieval");
            }
            set_opt(&mut t, "tunnel", c.tunnel.as_deref());
            write_startup(&mut t, c);
            match &c.ssh {
                Some(ssh) => write_ssh(&mut t, ssh),
                None => {
                    t.remove("ssh");
                }
            }
            if c.opens_file() {
                // A database file has no server to name: its `path` says where it is.
                for key in ["dsn", "host", "port", "user", "database", "sslmode"] {
                    t.remove(key);
                }
            } else if let Some(d) = &c.dsn {
                set(&mut t, "dsn", d.as_str());
            } else {
                t.remove("dsn");
                set(&mut t, "host", c.host.as_str());
                set(&mut t, "port", i64::from(c.port));
                set(&mut t, "user", c.user.as_str());
                set(&mut t, "database", c.database.as_str());
                // No mode set stays none (the driver's default, see `TlsMode::default_for`).
                set_opt(&mut t, "sslmode", Some(c.sslmode.as_str()).filter(|m| !m.is_empty()));
            }
            if c.password.is_empty() {
                t.remove("password");
            } else {
                set(&mut t, "password", c.password.as_str());
            }
            t.set_position(positions.get(i).copied());
            arr.push(t);
        }
        doc.insert("connections", Item::ArrayOfTables(arr));
        write_tunnels(&mut doc, tunnels)?;
        if let Some(sessions) = sessions {
            write_sessions(&mut doc, sessions)?;
        }
        if environments.is_some() || default_rules.is_some() {
            let mut orphans = match environments {
                Some(envs) => write_environments(&mut doc, envs)?,
                None => String::new(),
            };
            if let Some(rules) = default_rules {
                orphans += &write_default_rules(&mut doc, rules)?;
            }
            if !orphans.is_empty() {
                let trailing = doc.trailing().as_str().unwrap_or_default().to_string();
                doc.set_trailing(format!("{trailing}{orphans}"));
            }
        }
    }
    Ok(doc.to_string())
}

/// Write the settings and profiles over the file as it is now, for tests that make one.
#[cfg(any(test, feature = "test-util"))]
pub fn save(path: &Path, settings: Settings, profiles: Option<Profiles>) -> Result<(), Fault> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(Fault::io_at(&e, path)),
    };
    let text = render(&text, settings, profiles)?;
    crate::fsutil::atomic_write(path, text.as_bytes()).map_err(|e| Fault::io_at(&e, path))
}

/// The profile's `[connections.ssh]` table: the keys it has are updated in place (comments
/// stay), the defaults are left out.
fn write_ssh(profile: &mut Table, ssh: &SshSettings) {
    let mut t = match profile.remove("ssh") {
        Some(Item::Table(t)) => t,
        _ => Table::new(),
    };
    set(&mut t, "enabled", ssh.enabled);
    write_ssh_keys(&mut t, ssh);
    profile.insert("ssh", Item::Table(t));
}

/// The `[tunnels.<name>]` tables: each preset's table is found by its `id` (else by the name it
/// was read with) and updated in place, under its current name; the tables of presets that are
/// gone are removed. Tables keep their places in the file, handed out in the presets' order.
fn write_tunnels(doc: &mut DocumentMut, presets: &[TunnelPreset]) -> Result<(), Fault> {
    let shape = || Fault::new(FaultKind::Shape { key: "tunnels".into() }, "tunnels must be a table of tables");
    // Each preset's table as the file has it: a table, or an inline table (written back as a
    // table, in place of it).
    let as_table = |v: &Item| match v {
        Item::Table(t) => Some(t.clone()),
        Item::Value(Value::InlineTable(t)) => Some(t.clone().into_table()),
        _ => None,
    };
    let old: Vec<(String, Table)> = match doc.get("tunnels") {
        None => Vec::new(),
        Some(item) => match item.as_table_like() {
            Some(t) => t.iter().filter_map(|(k, v)| as_table(v).map(|t| (k.to_string(), t))).collect(),
            None => return Err(shape()),
        },
    };
    if presets.is_empty() && old.is_empty() {
        return Ok(());
    }
    let mut parent = match doc.remove("tunnels") {
        Some(Item::Table(t)) => t,
        Some(Item::Value(Value::InlineTable(t))) => t.into_table(),
        _ => {
            let mut t = Table::new();
            t.set_implicit(true);
            t
        }
    };
    for (k, _) in &old {
        parent.remove(k);
    }
    let mut positions: Vec<isize> = old.iter().filter_map(|(_, t)| t.position()).collect();
    positions.sort_unstable();
    for (i, p) in presets.iter().enumerate() {
        let id = p.id.to_string();
        let found = old
            .iter()
            .find(|(_, t)| t.get("id").and_then(Item::as_str) == Some(id.as_str()))
            .or_else(|| p.origin.as_deref().and_then(|o| old.iter().find(|(k, t)| !t.contains_key("id") && k == o)));
        let mut t = match found {
            Some((_, t)) if t.contains_key("id") => t.clone(),
            Some((_, t)) => with_id_first(t, &id),
            None => with_id_first(&Table::new(), &id),
        };
        set(&mut t, "id", id.as_str());
        t.remove("enabled");
        write_ssh_keys(&mut t, &p.settings);
        t.set_position(positions.get(i).copied());
        parent.insert(&p.name, Item::Table(t));
    }
    // No preset left: the table goes too, unless comments hang on it.
    let commented = [parent.decor().prefix(), parent.decor().suffix()]
        .into_iter()
        .flatten()
        .any(|r| r.as_str().is_some_and(|s| s.contains('#')));
    if !parent.is_empty() || commented {
        doc.insert("tunnels", Item::Table(parent));
    }
    Ok(())
}

/// A profile's `startup` and `startup_sql`. A table that still has their 0.31 names (`session`,
/// `session_sql`) keeps its text while what it says is what the profile has; once that changes,
/// the old keys are renamed in place (their comments kept) and written as any other.
fn write_startup(t: &mut Table, c: &ConnectionConfig) {
    let [_, (key, alias), (sql_key, sql_alias)] = STARTUP_ALIASES;
    if t.contains_key(alias) || t.contains_key(sql_alias) {
        let says =
            t.get(key).or_else(|| t.get(alias)).and_then(Item::as_str).map_or(SessionRef::Inherit, SessionRef::of);
        let says_sql: Vec<String> = t
            .get(sql_key)
            .or_else(|| t.get(sql_alias))
            .and_then(Item::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if says == c.session && says_sql == c.session_sql {
            return;
        }
        rename_in_place(t, &STARTUP_ALIASES[1..]);
    }
    set_opt(t, key, c.session.as_value());
    set_statements(t, sql_key, &c.session_sql);
}

/// Rename each key of `t` that has an old name of `names` (`(key, old name)`) to its key, in
/// place: it keeps its place in the table and its comments.
fn rename_in_place(t: &mut Table, names: &[(&str, &str)]) {
    let old = t.clone();
    t.clear();
    for (k, item) in old.iter() {
        let mut key = old.key(k).cloned().unwrap_or_else(|| toml_edit::Key::new(k));
        if let Some((new, _)) = names.iter().find(|(_, alias)| *alias == k) {
            key = toml_edit::Key::new(*new).with_leaf_decor(key.leaf_decor().clone());
        }
        t.insert_formatted(&key, item.clone());
    }
}

/// Set `key` to the list `sql` (one string per statement), or remove it when it is empty. A
/// list the file has already (its formatting aside) stays as written.
fn set_statements(t: &mut Table, key: &str, sql: &[String]) {
    if sql.is_empty() {
        t.remove(key);
        return;
    }
    let old: Option<Vec<String>> =
        t.get(key).and_then(Item::as_array).and_then(|a| a.iter().map(|v| v.as_str().map(str::to_string)).collect());
    if old.as_deref() != Some(sql) {
        let arr: Array = sql.iter().map(String::as_str).collect();
        set(t, key, arr);
    }
}

/// The `[startup.<name>]` tables: each preset's table is found by the name it was read with
/// ([`SessionPreset::origin`]) and updated in place under its current name (a rename keeps its
/// comments); a new one's is added; the tables of presets that are gone are removed. Tables keep
/// their places in the file, handed out in the presets' order. A file that still has them as
/// `[sessions.<name>]` (their 0.31 name) keeps its text while they are these presets; once they
/// change, every table moves to `[startup.<name>]` in place, with its comments.
fn write_sessions(doc: &mut DocumentMut, presets: &[SessionPreset]) -> Result<(), Fault> {
    let [(key, alias), ..] = STARTUP_ALIASES;
    let read_key = if doc.contains_key(alias) && !doc.contains_key(key) { alias } else { key };
    let shape =
        || Fault::new(FaultKind::Shape { key: read_key.into() }, format!("{read_key} must be a table of tables"));
    let as_table = |v: &Item| match v {
        Item::Table(t) => Some(t.clone()),
        Item::Value(Value::InlineTable(t)) => Some(t.clone().into_table()),
        _ => None,
    };
    let old: Vec<(String, Table)> = match doc.get(read_key) {
        None => Vec::new(),
        Some(item) => match item.as_table_like() {
            Some(t) => t.iter().filter_map(|(k, v)| as_table(v).map(|t| (k.to_string(), t))).collect(),
            None => return Err(shape()),
        },
    };
    if presets.is_empty() && old.is_empty() {
        return Ok(());
    }
    if read_key == alias && same_presets(&old, presets) {
        return Ok(());
    }
    let mut parent = match doc.remove(read_key) {
        Some(Item::Table(t)) => t,
        Some(Item::Value(Value::InlineTable(t))) => t.into_table(),
        _ => {
            let mut t = Table::new();
            t.set_implicit(true);
            t
        }
    };
    for (k, _) in &old {
        parent.remove(k);
    }
    let mut positions: Vec<isize> = old.iter().filter_map(|(_, t)| t.position()).collect();
    positions.sort_unstable();
    let mut placed = 0;
    for p in presets {
        let found = p.origin.as_deref().and_then(|o| old.iter().find(|(k, _)| k == o));
        let mut t = found.map(|(_, t)| t.clone()).unwrap_or_default();
        if t.get("dbms").and_then(Item::as_str) != Some(p.dbms.as_str()) {
            set(&mut t, "dbms", p.dbms.as_str());
        }
        if p.sql.is_empty() {
            // An empty preset says so (`sql = []`).
            if !t.get("sql").and_then(Item::as_array).is_some_and(|a| a.is_empty()) {
                set(&mut t, "sql", Array::new());
            }
        } else {
            set_statements(&mut t, "sql", &p.sql);
        }
        if found.is_some() {
            t.set_position(positions.get(placed).copied());
            placed += 1;
        } else {
            t.set_position(None);
        }
        parent.insert(&p.name, Item::Table(t));
    }
    let commented = [parent.decor().prefix(), parent.decor().suffix()]
        .into_iter()
        .flatten()
        .any(|r| r.as_str().is_some_and(|s| s.contains('#')));
    if !parent.is_empty() || commented {
        doc.insert(key, Item::Table(parent));
    }
    Ok(())
}

/// Whether the file's preset tables `old` (by name) are `presets`, as the loader reads them.
fn same_presets(old: &[(String, Table)], presets: &[SessionPreset]) -> bool {
    old.len() == presets.len()
        && presets.iter().all(|p| {
            p.origin.as_deref() == Some(p.name.as_str())
                && old.iter().any(|(k, t)| {
                    let sql: Option<Vec<String>> = match t.get("sql") {
                        None => Some(Vec::new()),
                        Some(i) => {
                            i.as_array().and_then(|a| a.iter().map(|v| v.as_str().map(str::to_string)).collect())
                        }
                    };
                    *k == p.name
                        && t.get("dbms").and_then(Item::as_str).and_then(Dbms::parse) == Some(p.dbms)
                        && sql.as_deref() == Some(p.sql.as_slice())
                })
        })
}

/// A value of the file as the parser of [`parse`] reads it (`None`: a kind no item takes).
fn to_toml(v: &Value) -> Option<toml::Value> {
    match v {
        Value::String(s) => Some(toml::Value::String(s.value().clone())),
        Value::Integer(i) => Some(toml::Value::Integer(*i.value())),
        Value::Boolean(b) => Some(toml::Value::Boolean(*b.value())),
        Value::InlineTable(t) => {
            t.iter().map(|(k, v)| to_toml(v).map(|v| (k.to_string(), v))).collect::<Option<_>>().map(toml::Value::Table)
        }
        Value::Array(a) => a.iter().map(to_toml).collect::<Option<_>>().map(toml::Value::Array),
        _ => None,
    }
}

/// The environment table `t` of the file describes, read as [`parse`] reads it (`None`: it
/// cannot be read, so it is not the same as anything).
fn env_of(name: &str, t: &dyn toml_edit::TableLike) -> Option<policy::Environment> {
    let mut e = policy::Environment::new(name, Policy::default());
    for (k, item) in t.iter() {
        let v = item.as_value().and_then(to_toml)?;
        policy_item(name, k, &v, &mut e).ok()?;
    }
    Some(e)
}

/// The items of an environment, in the file's key order: what each is in `e`, as written, and
/// whether that is its default (an item at its default is left out).
fn env_items(e: &policy::Environment) -> [(&'static str, Value, bool); 15] {
    let d = Policy::default();
    let p = &e.policy;
    let size = |l: policy::SpillLimit| -> Value {
        let text = policy::format_size(l);
        match text.parse::<i64>() {
            Ok(n) => n.into(),
            Err(_) => text.into(),
        }
    };
    [
        ("color", e.color.clone().unwrap_or_default().into(), e.color.is_none()),
        ("badge", e.badge.clone().unwrap_or_default().into(), e.badge.is_none()),
        ("read_only", p.read_only.into(), p.read_only == d.read_only),
        (
            "read_only_functions",
            p.read_only_functions.iter().map(|f| f.entry.as_str()).collect::<toml_edit::Array>().into(),
            p.read_only_functions.is_empty(),
        ),
        (
            "read_only_extensions",
            p.read_only_extensions.iter().collect::<toml_edit::Array>().into(),
            p.read_only_extensions.is_empty(),
        ),
        ("confirm", p.confirm.as_str().into(), p.confirm == d.confirm),
        ("commit", p.commit.as_str().into(), p.commit == d.commit),
        ("tx_idle_warning", policy::format_timeout(p.tx_idle_warning).into(), p.tx_idle_warning == d.tx_idle_warning),
        (
            "tx_idle_rollback",
            policy::format_timeout(p.tx_idle_rollback).into(),
            p.tx_idle_rollback == d.tx_idle_rollback,
        ),
        ("paging", policy::paging_str(p.paging).into(), p.paging == d.paging),
        (
            "paging_idle_timeout",
            policy::format_timeout(p.paging_idle_timeout).into(),
            p.paging_idle_timeout == d.paging_idle_timeout,
        ),
        ("spill_limit", p.spill_limit.map_or_else(|| 0.into(), size), p.spill_limit.is_none()),
        ("idle_disconnect", policy::format_timeout(p.idle_disconnect.flatten()).into(), p.idle_disconnect.is_none()),
        ("lock_wait", policy::format_timeout(p.lock_wait.flatten()).into(), p.lock_wait.is_none()),
        ("startup", session_value(&p.session), p.session.is_empty()),
    ]
}

/// An environment's `startup` as written: `{ postgres = "…", mysql = "…", sqlite = "…",
/// sqlserver = "…" }`.
fn session_value(map: &SessionMap) -> Value {
    let mut t = toml_edit::InlineTable::new();
    for (dbms, name) in map.iter() {
        t.insert(dbms.as_str(), name.into());
    }
    Value::InlineTable(t)
}

/// The items of environment `e` into its table `t`: an item whose value the file already has
/// (read as the loader reads it: `"5m"` and `300` are the same) is left as written; another
/// is set in place (its comments kept), or removed when it went back to its default (its
/// comments moved, [`remove_keeping_comments`]); an item at its default the file does not have
/// is not added. Returns the comments of removed items that had nowhere to go.
fn write_env_keys(t: &mut Table, name: &str, e: &policy::Environment) -> String {
    let mut orphans = String::new();
    // A table that changes says `tx_idle_rollback` and `startup` instead of their old names
    // (renamed in place, their comments kept; the values are then written as any other); one that
    // does not keeps its text.
    if ENV_ALIASES.iter().any(|(_, alias)| t.contains_key(alias)) {
        if env_of(name, &*t).is_some_and(|r| r.same_settings(e)) {
            return orphans;
        }
        rename_in_place(t, &ENV_ALIASES);
    }
    for (key, value, default) in env_items(e) {
        let same = match t.get(key) {
            None => default,
            Some(item) => item.as_value().and_then(to_toml).is_some_and(|v| {
                let mut read = policy::Environment::new(name, Policy::default());
                policy_item(name, key, &v, &mut read).is_ok() && same_item(key, &read, e)
            }),
        };
        if same {
            continue;
        }
        if default {
            orphans += &remove_keeping_comments(t, key);
        } else {
            set(t, key, value);
        }
    }
    orphans
}

/// Whether item `key` is the same in `a` and `b` (colors by what they name: `"Red"` is `red`).
fn same_item(key: &str, a: &policy::Environment, b: &policy::Environment) -> bool {
    let (p, q) = (&a.policy, &b.policy);
    match key {
        "color" => a.color.is_some() == b.color.is_some() && a.display_color() == b.display_color(),
        "badge" => a.badge == b.badge,
        "read_only" => p.read_only == q.read_only,
        "read_only_functions" => p.read_only_functions == q.read_only_functions,
        "read_only_extensions" => p.read_only_extensions == q.read_only_extensions,
        "confirm" => p.confirm == q.confirm,
        "commit" => p.commit == q.commit,
        "tx_idle_warning" => p.tx_idle_warning == q.tx_idle_warning,
        "tx_idle_rollback" => p.tx_idle_rollback == q.tx_idle_rollback,
        "paging" => p.paging == q.paging,
        "paging_idle_timeout" => p.paging_idle_timeout == q.paging_idle_timeout,
        "spill_limit" => p.spill_limit == q.spill_limit,
        "idle_disconnect" => p.idle_disconnect == q.idle_disconnect,
        "lock_wait" => p.lock_wait == q.lock_wait,
        "startup" => p.session == q.session,
        _ => true,
    }
}

/// The environments' `[policy.<name>]` tables: each environment's table is found by the name it
/// was read with and updated in place ([`write_env_keys`]), under its current name and at its
/// place (a rename keeps the table's comments); a new one's table is added after the others; the
/// tables of environments that are gone are removed. `[policy.default]` is left to
/// [`write_default_rules`], and a
/// file whose environments are already these is not touched at all. The `policy` item keeps its
/// place and its form: `[policy.<name>]` tables, dotted `policy.<name>.<key>` keys and an inline
/// `policy = { … }` table stay what they are (in an inline one, an environment that changed is
/// written back inline). Returns the comments of removed items that had nowhere to go.
fn write_environments(doc: &mut DocumentMut, envs: &[policy::Environment]) -> Result<String, Fault> {
    let shape = || Fault::new(FaultKind::Shape { key: "policy".into() }, "policy must be a table of tables");
    let old: Vec<(String, Option<policy::Environment>)> = match doc.get("policy") {
        None => Vec::new(),
        Some(item) => match item.as_table_like() {
            Some(t) => t
                .iter()
                .filter(|(k, _)| *k != policy::DEFAULT)
                .map(|(k, v)| (k.to_string(), v.as_table_like().and_then(|t| env_of(k, t))))
                .collect(),
            None => return Err(shape()),
        },
    };
    let unchanged = old.len() == envs.len()
        && old.iter().zip(envs).all(|((k, read), e)| {
            e.origin.as_deref() == Some(k.as_str())
                && read.as_ref().is_some_and(|r| r.name == e.name && r.same_settings(e))
        });
    if unchanged {
        return Ok(String::new());
    }
    // The environment each table of the file now is (none: it is gone).
    let env_of_key = |k: &str| envs.iter().find(|e| e.origin.as_deref() == Some(k));
    let new: Vec<&policy::Environment> =
        envs.iter().filter(|e| !e.origin.as_deref().is_some_and(|o| old.iter().any(|(k, _)| k == o))).collect();
    let mut orphans = String::new();
    // An environment's table as written: in place when it changed, as it was otherwise.
    let mut table_of = |t: &mut Table, e: &policy::Environment| orphans += &write_env_keys(t, &e.name, e);
    let item = match doc.get("policy").cloned() {
        Some(Item::Value(Value::InlineTable(parent))) => {
            let mut out = parent.clone();
            out.clear();
            for (k, v) in parent.iter() {
                let key = parent.key(k).cloned().unwrap_or_else(|| toml_edit::Key::new(k));
                let e = match env_of_key(k) {
                    _ if k == policy::DEFAULT => None,
                    Some(e) => Some(e),
                    None if old.iter().any(|(o, _)| o == k) => continue,
                    None => None,
                };
                let Some(e) = e else {
                    out.insert_formatted(&key, v.clone());
                    continue;
                };
                let v = match v {
                    Value::InlineTable(t) if !env_of(&e.name, t).is_some_and(|r| r.same_settings(e)) => {
                        let mut t = t.clone().into_table();
                        table_of(&mut t, e);
                        Value::InlineTable(t.into_inline_table())
                    }
                    other => other.clone(),
                };
                if key.get() == e.name {
                    out.insert_formatted(&key, v);
                } else {
                    out.insert(&e.name, v);
                }
            }
            // The blank that closed the last entry goes after the new ones.
            if !new.is_empty()
                && let Some((_, last)) = out.iter_mut().last()
                && last.decor().suffix().and_then(|r| r.as_str()).is_some_and(|s| s.trim().is_empty())
            {
                last.decor_mut().set_suffix("");
            }
            for e in new {
                let mut t = Table::new();
                table_of(&mut t, e);
                out.insert(&e.name, Value::InlineTable(t.into_inline_table()));
            }
            (!out.is_empty()).then(|| Item::Value(Value::InlineTable(out)))
        }
        found => {
            let parent = match found {
                Some(Item::Table(t)) => t,
                _ => {
                    let mut t = Table::new();
                    t.set_implicit(true);
                    t
                }
            };
            let mut out = parent.clone();
            out.clear();
            for (k, item) in parent.iter() {
                let key = parent.key(k).cloned().unwrap_or_else(|| toml_edit::Key::new(k));
                let e = match env_of_key(k) {
                    _ if k == policy::DEFAULT => None,
                    Some(e) => Some(e),
                    None if old.iter().any(|(o, _)| o == k) => continue,
                    None => None,
                };
                let Some(e) = e else {
                    out.insert_formatted(&key, item.clone());
                    continue;
                };
                let item = match item {
                    Item::Table(t) => {
                        let mut t = t.clone();
                        table_of(&mut t, e);
                        Item::Table(t)
                    }
                    // An inline table under `[policy]` stays inline.
                    Item::Value(Value::InlineTable(t)) if !env_of(&e.name, t).is_some_and(|r| r.same_settings(e)) => {
                        let mut t = t.clone().into_table();
                        table_of(&mut t, e);
                        Item::Value(Value::InlineTable(t.into_inline_table()))
                    }
                    other => other.clone(),
                };
                if key.get() == e.name {
                    out.insert_formatted(&key, item);
                } else {
                    out.insert(&e.name, item);
                }
            }
            for e in new {
                let mut t = Table::new();
                table_of(&mut t, e);
                out.insert(&e.name, Item::Table(t));
            }
            // No table left: `[policy]` goes too, unless comments hang on it.
            let commented = [out.decor().prefix(), out.decor().suffix()]
                .into_iter()
                .flatten()
                .any(|r| r.as_str().is_some_and(|s| s.contains('#')));
            (!out.is_empty() || commented).then(|| Item::Table(out))
        }
    };
    // Replaced where it is (its key, its comments and its place stay), added at the end
    // otherwise.
    match item {
        Some(item) => match doc.get_mut("policy") {
            Some(old) => *old = item,
            None => {
                doc.insert("policy", item);
            }
        },
        None => {
            doc.remove("policy");
        }
    }
    Ok(orphans)
}

/// The default rules into `[policy.default]`, the way [`write_env_keys`] writes an environment:
/// only the items whose value changed; the table is made only once a rule differs from the
/// built-in default, and goes once it is empty again (unless comments hang on it). Its `color`
/// and `badge`, which nothing shows, stay as they are.
fn write_default_rules(doc: &mut DocumentMut, rules: &Policy) -> Result<String, Fault> {
    let shape = || Fault::new(FaultKind::Shape { key: "policy".into() }, "policy must be a table of tables");
    let name = policy::DEFAULT;
    let mut e = policy::Environment::new(name, rules.clone());
    let mut orphans = String::new();
    match doc.get_mut("policy") {
        None if *rules == Policy::default() => {}
        None => {
            let mut t = Table::new();
            orphans += &write_env_keys(&mut t, name, &e);
            let mut parent = Table::new();
            parent.set_implicit(true);
            parent.insert(name, Item::Table(t));
            doc.insert("policy", Item::Table(parent));
        }
        Some(item) => {
            let inline = item.is_inline_table();
            let Some(parent) = item.as_table_like_mut() else { return Err(shape()) };
            let read = parent.get(name).and_then(Item::as_table_like).and_then(|t| env_of(name, t));
            if let Some(r) = &read {
                (e.color, e.badge) = (r.color.clone(), r.badge.clone());
            }
            match parent.get_mut(name) {
                _ if read.as_ref().map_or(*rules == Policy::default(), |r| r.policy == *rules) => {}
                Some(Item::Table(t)) => {
                    orphans += &write_env_keys(t, name, &e);
                    // Back at the built-in default with nothing to keep: the table goes.
                    let commented = [t.decor().prefix(), t.decor().suffix()]
                        .into_iter()
                        .flatten()
                        .any(|r| r.as_str().is_some_and(|s| s.contains('#')));
                    if t.is_empty() && !commented && orphans.is_empty() {
                        parent.remove(name);
                    }
                }
                Some(Item::Value(Value::InlineTable(t))) => {
                    let mut table = t.clone().into_table();
                    orphans += &write_env_keys(&mut table, name, &e);
                    *t = table.into_inline_table();
                }
                Some(_) => return Err(shape()),
                None => {
                    let mut t = Table::new();
                    orphans += &write_env_keys(&mut t, name, &e);
                    if inline {
                        parent.insert(name, Item::Value(Value::InlineTable(t.into_inline_table())));
                    } else {
                        parent.insert(name, Item::Table(t));
                    }
                }
            }
        }
    }
    Ok(orphans)
}

/// The keys of a tunnel's settings but `enabled`, updated in place; the defaults are left out.
fn write_ssh_keys(t: &mut Table, ssh: &SshSettings) {
    set(t, "host", ssh.host.as_str());
    if ssh.port == 22 {
        t.remove("port");
    } else {
        set(t, "port", i64::from(ssh.port));
    }
    set(t, "user", ssh.user.as_str());
    set(t, "auth", ssh.auth.as_str());
    set_opt(t, "key_file", ssh.key_file.as_deref());
    set_opt(t, "secret_source", ssh.secret_source.map(SourceKind::as_str));
    set_opt(t, "secret_command", ssh.secret_command.as_deref());
    set_opt(t, "secret_env", ssh.secret_env.as_deref());
    match ssh.keepalive {
        Some(k) => set(t, "keepalive", i64::try_from(k).unwrap_or(i64::MAX)),
        None => {
            t.remove("keepalive");
        }
    }
    match ssh.timeout {
        Some(k) => set(t, "timeout", i64::try_from(k).unwrap_or(i64::MAX)),
        None => {
            t.remove("timeout");
        }
    }
}

#[cfg(test)]
mod tests;
