//! Everything the app saves in the config file, changed, set to something else and emptied: what is
//! read at the next start is what the window shows. Settings and fields come from the lists the app
//! itself shows them by, so a new one is tried without being named here.

use crate::common::*;
use datarig_core::config::{Config, load};
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::tunnel::TunnelPreset;
use datarig_core::secret::MemoryStore;
use datarig_i18n::Lang;
use datarig_tui::app::command::{SETTINGS, Values};
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::profiles::{BUTTONS, Field, Section};
use datarig_tui::app::{Focus, Startup};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str, text: &str) -> (Scratch, PathBuf) {
    let d = std::env::temp_dir().join(format!("datarig-every-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let path = d.join("config.toml");
    std::fs::write(&path, text).unwrap();
    (Scratch(d), path)
}

fn read(path: &Path) -> Config {
    let (cfg, e) = load(Some(path.to_path_buf()));
    assert!(e.is_none(), "{e:?}\n{}", std::fs::read_to_string(path).unwrap());
    cfg
}

fn open(path: &Path) -> Harness {
    let mut h =
        Harness::launched(&read(path), Lang::En, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    // Every profile is in sight.
    for f in h.app.folders.iter().cloned().collect::<Vec<_>>() {
        if !h.app.folders.is_expanded(&f) {
            h.app.folders.toggle(&f);
        }
    }
    h
}

/// `{:?}` of what is saved. Environments and presets have a number of their own at each start, and
/// `origin` is the name an item has in the file.
fn shown(all: &dyn std::fmt::Debug) -> String {
    let mut out = String::new();
    let all = format!("{all:?}");
    let mut rest = all.as_str();
    loop {
        let next =
            ["EnvironmentId(", "SessionPresetId(", "origin: "].iter().filter_map(|m| Some((rest.find(m)?, *m))).min();
        let Some((i, mark)) = next else { return out + rest };
        out += &rest[..i + mark.len()];
        rest = &rest[i + mark.len()..];
        rest = match mark {
            "origin: " => rest.strip_prefix("None").or_else(|| rest.split_once("\")").map(|(_, r)| r)).unwrap_or(rest),
            _ => rest.trim_start_matches(|c: char| c.is_ascii_digit()),
        };
    }
}

/// A database file has no server: what a profile has of one is not written.
fn connections(all: &[ConnectionConfig]) -> Vec<ConnectionConfig> {
    let bare = |c: &ConnectionConfig| match c.opens_file() {
        true => ConnectionConfig { host: String::new(), port: 0, ..c.clone() },
        false => c.clone(),
    };
    all.iter().map(bare).collect()
}

/// What `{:?}` hides of them.
fn hidden<'a>(all: &'a [ConnectionConfig], tunnels: &'a [TunnelPreset]) -> Vec<[&'a Option<String>; 2]> {
    let ssh = all.iter().filter_map(|c| c.ssh.as_ref()).chain(tunnels.iter().map(|t| &t.settings));
    let own = all.iter().map(|c| [&c.password_command, &c.password_env]);
    own.chain(ssh.map(|s| [&s.secret_command, &s.secret_env])).collect()
}

fn of_app(h: &Harness) -> String {
    let a = &h.app;
    let mut presets = a.presets.clone();
    presets.sort_by(|a, b| a.name.cmp(&b.name));
    shown(&(
        (connections(&a.profiles), presets, &a.session_presets, a.environments(), a.policies.default_rules()),
        hidden(&a.profiles, &a.presets),
        (a.folders.iter().collect::<Vec<_>>(), a.default_source, a.prefs, a.icons, &a.theme_name),
    ))
}

fn of_file(path: &Path) -> String {
    let c = read(path);
    let mut presets = c.tunnels.clone();
    presets.sort_by(|a, b| a.name.cmp(&b.name));
    shown(&(
        (connections(&c.connections), presets, &c.sessions, c.policies.environments(), c.policies.default_rules()),
        hidden(&c.connections, &c.tunnels),
        (c.folders.iter().collect::<Vec<_>>(), c.default_source, c.prefs, c.icons, &c.theme),
    ))
}

const FULL: &str = r#"version = 2
folders = ["home", "work"]

[policy.stg]
color = "orange"
badge = "STG"
confirm = "writes"
commit = "manual"
tx_idle_warning = "1m"
tx_idle_rollback = "2m"
paging = "hold"
paging_idle_timeout = "1m"
spill_limit = "2GB"
idle_disconnect = "10m"
lock_wait = "5s"
read_only_functions = ["f"]
startup = { postgres = "pre" }

[policy.env2]
read_only = true

[startup.pre]
dbms = "postgres"
sql = ["SET work_mem = '1MB'"]

[startup.mine]
dbms = "mysql"
sql = []

[tunnels.hop]
id = "33333333-3333-4333-8333-333333333333"
host = "h"
port = 2222
user = "u"
auth = "key"
key_file = "/k"
secret_source = "prompt"
keepalive = 5
timeout = 5

[[connections]]
id = "11111111-1111-4111-8111-111111111111"
name = "pg"
driver = "postgres"
host = "db"
port = 6543
user = "u"
database = "d"
sslmode = "require"
sslrootcert = "/r"
sslcert = "/c"
sslkey = "/k"
folder = "work"
color = "red"
icon = "leaf"
policy = "stg"
password_source = "command"
password_command = "get it"
statement_cache = false
startup = "pre"
startup_sql = ["SET work_mem = '2MB'"]

[connections.ssh]
enabled = true
host = "h"
port = 2222
user = "u"
auth = "key"
key_file = "/k"
secret_source = "command"
secret_command = "get that"
keepalive = 5
timeout = 5

[[connections]]
id = "22222222-2222-4222-8222-222222222222"
name = "my"
driver = "mysql"
host = "db"
user = "u"
database = "d"
password_source = "env"
password_env = "PW"
server_public_key_file = "/s"
allow_public_key_retrieval = true
tunnel = "hop"

[[connections]]
id = "44444444-4444-4444-8444-444444444444"
name = "lite"
driver = "sqlite"
path = "/f.db"
"#;

/// Every value of every setting, one after the other and back, in a file that says nothing and in
/// one where all of them say something.
#[test]
fn every_setting_comes_back_as_it_was_left() {
    let mut all = String::from("version = 2\n");
    for s in SETTINGS.iter().filter(|s| !s.key.contains('.')) {
        let v = match s.values {
            Values::Fixed(v) => v[1].0,
            Values::Themes => "nord",
        };
        all += &format!("{} = \"{v}\"\n", s.key);
    }
    for (tag, text) in [("empty", ""), ("said", all.as_str())] {
        let (_d, path) = scratch(&format!("settings-{tag}"), text);
        if load(Some(path.clone())).1.is_some() {
            panic!("{text}");
        }
        let mut h = open(&path);
        for s in SETTINGS {
            let values: Vec<&str> = match s.values {
                Values::Fixed(v) => v.iter().map(|v| v.0).collect(),
                Values::Themes => vec!["nord", "terminal", "dracula"],
            };
            for v in values.iter().chain(values.iter().rev()) {
                h.command(&format!("set {}={v}", s.key));
                // Some ask first.
                for _ in 0..3 {
                    match h.overlay_kind() {
                        Some(OverlayKind::Confirm | OverlayKind::IconsAsk) => h.keys("y"),
                        _ => break,
                    }
                }
                assert_eq!(
                    of_app(&h),
                    of_file(&path),
                    "{tag}: {}={v}\n{}",
                    s.key,
                    std::fs::read_to_string(&path).unwrap()
                );
                let lang = read(&path).language;
                assert_eq!(h.app.lang_setting.as_str(), lang, "{}={v}", s.key);
            }
        }
        // And from there, all at once: a start with nothing changed.
        assert_eq!(of_app(&open(&path)), of_file(&path));
    }
}

/// Which form, how to open it, and its sections.
fn forms(h: &Harness) -> Vec<(&'static str, RowKind, Vec<Section>)> {
    let p =
        |name: &str| RowKind::Profile(h.app.profiles.iter().find(|p| p.id.to_string().starts_with(name)).unwrap().id);
    let all = vec![Section::Basic, Section::Advanced, Section::Ssh];
    vec![
        ("postgres", p("1111"), all.clone()),
        ("mysql", p("2222"), all),
        ("sqlite", p("4444"), vec![Section::Basic, Section::Advanced]),
        ("tunnel", RowKind::Tunnel(h.app.presets[0].id), vec![Section::Basic]),
        ("environment", RowKind::Environment(h.app.environments()[0].id), vec![Section::Basic]),
        ("default rules", RowKind::DefaultRules, vec![Section::Basic]),
        ("startup sql", RowKind::Session(h.app.session_presets[0].id), vec![Section::Basic]),
    ]
}

/// The form of `row`, in `section`.
fn edit(h: &mut Harness, row: &RowKind, section: Section) {
    h.app.focus = Focus::Tree;
    h.app.explorer.select_kind(row.clone());
    assert_eq!(h.app.explorer_row().map(|r| r.kind).as_ref(), Some(row), "it is in sight");
    h.keys("e");
    assert!(h.form_open(), "{row:?}: {}", h.screen(120, 40));
    h.app.overlays.form_mut().unwrap().section = section;
}

/// What is done in a field, one save each: a text typed into, emptied, and replaced (by what one or
/// another field takes), a choice stepped through, a list opened and picked from.
const KEYS: [&str; 15] = [
    "+7",
    "clear",
    "77",
    "7m",
    "9m",
    "clear",
    "X7",
    // (A path has to be a full one.)
    if cfg!(windows) { "C:/new" } else { "/new" },
    "SET jit = off",
    "next",
    "next",
    "before",
    "before",
    "list down",
    "list up",
];

/// Every field of every form, with the keys a user has: typed into, emptied, typed into again, or
/// the next and the one before of a choice. Each change is saved and the file read as at a start.
#[test]
fn every_field_of_every_form_comes_back_as_it_was_left() {
    let mut saved: BTreeSet<String> = BTreeSet::new();
    let mut shown_fields: BTreeSet<String> = BTreeSet::new();
    let mut wrong = Vec::new();
    for which in 0..7 {
        let (_d, path) = scratch(&format!("form-{which}"), FULL);
        let mut h = open(&path);
        let (form, row, sections) = forms(&h).swap_remove(which);
        for section in sections {
            edit(&mut h, &row, section);
            let fields: Vec<Field> = h.form().fields().into_iter().filter(|f| !BUTTONS.contains(f)).collect();
            h.key(KeyCode::Esc);
            for f in fields {
                shown_fields.insert(format!("{f:?}"));
                std::fs::write(&path, FULL).unwrap();
                h = open(&path);
                let (_, row, _) = forms(&h).swap_remove(which);
                for how in KEYS {
                    edit(&mut h, &row, section);
                    // Gone with an earlier change (a tunnel turned off has no host).
                    if !h.form().fields().contains(&f) {
                        h.key(KeyCode::Esc);
                        continue;
                    }
                    h.app.overlays.form_mut().unwrap().focus_field(f);
                    let text = h.app.overlays.form_mut().unwrap().input_mut(f).is_some();
                    let list = f.has_list();
                    match how {
                        "clear" if text => h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL),
                        "+7" if text => h.type_text("7"),
                        "next" if !text => h.key(KeyCode::Right),
                        "before" if !text => h.key(KeyCode::Left),
                        "list down" | "list up" if list => {
                            h.key(KeyCode::Enter);
                            h.key(if how == "list up" { KeyCode::Up } else { KeyCode::Down });
                            h.key(KeyCode::Enter);
                        }
                        new if text && !new.contains(' ') || new.starts_with("SET") && f == Field::SessionSql => {
                            h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
                            h.type_text(new);
                        }
                        _ => {
                            h.key(KeyCode::Esc);
                            continue;
                        }
                    }
                    let was = of_file(&path);
                    h.key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL);
                    while h.overlay_kind() == Some(OverlayKind::Confirm) {
                        h.keys("y");
                    }
                    h.settle();
                    let what = format!("{form}: {f:?} {how}");
                    if h.form_open() {
                        // Not a value it takes: said, and nothing saved.
                        assert_eq!(of_file(&path), was, "{what}");
                        // (A list may have opened the form of a new environment over this one.)
                        for _ in 0..6 {
                            h.key(KeyCode::Esc);
                            if h.overlay_kind() == Some(OverlayKind::Confirm) {
                                h.keys("y");
                            }
                        }
                        assert!(!h.form_open(), "{what}");
                    } else if of_file(&path) != was {
                        saved.insert(format!("{f:?}"));
                    }
                    let (app, file) = (of_app(&h), of_file(&path));
                    if app != file {
                        let parts = app.split(", ").zip(file.split(", ")).filter(|(a, b)| a != b);
                        wrong.push(format!("{what}: {:?}", parts.take(2).collect::<Vec<_>>()));
                        h = open(&path);
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "in the window and at the next start:\n{}", wrong.join("\n"));
    let never: Vec<&String> = shown_fields.difference(&saved).collect();
    assert_eq!(never, Vec::<&String>::new(), "no change of these was saved");
}
