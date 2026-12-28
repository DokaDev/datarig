//! A config file with something that this version does not know (`datarig_core::config::part`), changed
//! in the app: what is not known stays as it is, and nothing is copied without it.

use crate::common;
use common::*;
use datarig_core::config::part;
use datarig_core::secret::{MemoryStore, SecretStore, SourceKind};
use datarig_i18n::Lang;
use datarig_tui::app::Startup;
use datarig_tui::app::explorer::RowKind;
use ratatui::crossterm::event::KeyCode;
use std::path::PathBuf;
use std::sync::Arc;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-in-part-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn text(&self) -> String {
        std::fs::read_to_string(self.0.join("config.toml")).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SHUT: &str = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01";

/// `shut` has a setting of its own that is not known, `guarded` an environment with one, `open` none.
/// So have the tunnel `hop` and the Startup SQL `mine`; `dev`, `plain` and `own` have none.
const FILE: &str = r#"# by hand
version = 2
theme = "nord" # dark
folders = ["f"]

[policy.prod]
read_only = true
mask = ["mail"] # newer

[policy.dev]
confirm = "writes"

[tunnels.hop]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c11"
host = "hop"
user = "u"
auth = "agent"
certificate = "c" # newer

[tunnels.plain]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c12"
host = "plain"
user = "u"
auth = "agent"

[startup.mine]
dbms = "postgres"
sql = ["SET work_mem = '64MB'"]
when = "first" # newer

[startup.own]
dbms = "postgres"
sql = ["SET work_mem = '32MB'"]

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02"
name = "guarded"
driver = "postgres"
host = "g"
port = 5432
user = "u"
database = "d"
policy = "prod"

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03"
name = "open"
driver = "postgres"
host = "o"
port = 5432
user = "u"
database = "d"

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01"
name = "shut"
driver = "postgres"
host = "s"
port = 5432
user = "u"
database = "d"
proxy = { kind = "socks" } # newer
"#;

fn app(tag: &str, text: &str) -> (Scratch, Harness) {
    let dir = Scratch::new(tag);
    let path = dir.0.join("config.toml");
    std::fs::write(&path, text).unwrap();
    let (cfg, error) = datarig_core::config::load(Some(path));
    assert!(error.is_none(), "{error:?}");
    let store = Arc::new(MemoryStore::new());
    store.set(&format!("profile:{SHUT}"), "pw").unwrap();
    let mut h = Harness::launched(&cfg, Lang::En, store, Startup::Normal);
    h.app.environments_expanded = true;
    h.app.tunnels_expanded = true;
    h.app.sessions_expanded = true;
    (dir, h)
}

fn on(h: &mut Harness, what: &str, name: &str) {
    h.app.focus = datarig_tui::app::Focus::Tree;
    let rows = h.app.explorer_rows();
    let of_kind = |k: &RowKind| match what {
        "connection" => matches!(k, RowKind::Profile(_)),
        "environment" => matches!(k, RowKind::Environment(_)),
        "tunnel" => matches!(k, RowKind::Tunnel(_)),
        _ => matches!(k, RowKind::Session(_)),
    };
    let i = rows.iter().position(|r| of_kind(&r.kind) && h.app.explorer_line_text(r).contains(name));
    let i = i.unwrap_or_else(|| panic!("no {what} {name}"));
    h.app.explorer.select(&rows, i);
}

fn says(h: &mut Harness, what: &str) {
    let screen = h.screen(250, 40);
    assert!(screen.contains(what), "{what}: {screen}");
}

#[test]
fn a_closed_connection_is_not_edited_renamed_or_copied() {
    let (dir, mut h) = app("fixed", FILE);
    for name in ["shut", "guarded"] {
        for key in ["e", "R", "c"] {
            on(&mut h, "connection", name);
            h.keys(key);
            assert!(!h.form_open(), "{key} on {name}");
            says(&mut h, &format!("{name} cannot be edited or copied here"));
            h.app.transient = None;
        }
    }
    assert_eq!(dir.text(), FILE);
    for key in ["e", "R", "c"] {
        on(&mut h, "connection", "open");
        h.keys(key);
        assert!(h.form_open(), "{key}");
        h.key(KeyCode::Esc);
    }
}

#[test]
fn a_copy_never_lacks_what_is_not_known() {
    let (dir, mut h) = app("copies", FILE);
    for (what, closed, open) in [("environment", "prod", "dev"), ("tunnel", "hop", "plain"), ("preset", "mine", "own")]
    {
        on(&mut h, what, closed);
        h.keys("c");
        assert!(!h.form_open(), "{what}");
        says(&mut h, &format!("{closed} cannot be copied here"));
        h.app.transient = None;
        on(&mut h, what, open);
        h.keys("c");
        assert!(h.form_open(), "{what}");
        h.key(KeyCode::Esc);
    }
    assert_eq!(dir.text(), FILE);
}

#[test]
fn a_closed_connection_is_moved_and_deleted() {
    let (dir, mut h) = app("deleted", FILE);
    on(&mut h, "connection", "shut");
    h.keys("m");
    h.keys("j");
    h.key(KeyCode::Enter);
    let text = dir.text();
    assert!(text.contains("folder = \"f\"\n"), "{text}");
    assert_eq!(text.replace("folder = \"f\"\n", ""), FILE);
    on(&mut h, "connection", "shut");
    h.keys("d");
    h.keys("y");
    h.settle();
    let end = FILE.find("\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01\"").unwrap();
    assert_eq!(dir.text(), FILE[..end]);
    assert_eq!(h.store.get(&format!("profile:{SHUT}")).unwrap(), None, "its password");
    assert!(!h.app.unread.iter().any(|u| u.key.starts_with("connections")), "{:?}", h.app.unread);
}

/// Another name does not open what is under it.
#[test]
fn another_name_keeps_them_closed() {
    let (dir, mut h) = app("renamed", FILE);
    on(&mut h, "environment", "prod");
    h.keys("R");
    h.type_text("uction");
    h.ctrl('s');
    assert!(!h.form_open());
    assert_eq!(
        dir.text(),
        FILE.replace("[policy.prod]", "[policy.production]").replace("policy = \"prod\"", "policy = \"production\"")
    );
    let mut h = h.with_fake_driver();
    h.explore("guarded");
    h.key(KeyCode::Enter);
    h.settle();
    assert!(h.driver.sessions.lock().unwrap().is_empty());
    let why = h.node_error("guarded").unwrap_or_default();
    assert!(why.contains("stays closed") && why.contains("“policy.production.mask” on line 8"), "{why}");
}

#[test]
fn a_setting_changes_its_line_only() {
    let (dir, mut h) = app("setting", FILE);
    h.command("set theme=dracula");
    assert_eq!(dir.text(), FILE.replace("\"nord\"", "\"dracula\""));
    assert_eq!(h.app.unread.len(), 4);
}

/// It would be closed at once, and not be edited any more.
#[test]
fn a_connection_is_not_saved_closed() {
    let (dir, mut h) = app("shut-in", FILE);
    on(&mut h, "connection", "open");
    h.keys("c");
    // The default rules of the file hold something unknown now.
    let known = std::mem::take(&mut h.app.unread);
    h.app.unread = vec![part::Unread { effect: part::Effect::All, ..known[0].clone() }];
    h.ctrl('s');
    assert!(h.form_open(), "it stays open");
    says(&mut h, "Not saved: open-copy would stay closed");
    assert_eq!(dir.text(), FILE);
    h.app.unread = known;
    h.ctrl('s');
    assert!(!h.form_open());
    assert!(dir.text().contains("open-copy"));
}

/// It is not moved to the keychain, so it is said, once and without the password.
#[test]
fn a_password_that_stays_in_the_file_is_told() {
    let plain = |name: &str| format!("name = \"{name}\"\ndriver = \"postgres\"\n");
    let with = |text: &str, name: &str, line: &str| text.replace(&plain(name), &format!("{}{line}\n", plain(name)));
    let text = with(FILE, "open", "password = \"hunter2\"");
    let text = with(&text, "shut", "password = \"hunter3\"");
    // One that never goes to a store.
    let text = with(&text, "guarded", "password = \"hunter4\"\npassword_source = \"prompt\"");
    let told = |h: &Harness| -> Vec<String> {
        let all = h.app.notices.iter().map(|n| n.render(&h.app.i18n).to_string());
        all.filter(|n| n.contains("plain text")).collect()
    };
    let (dir, h) = app("plain", &text);
    let said = told(&h);
    assert!(said.len() == 1 && said[0].contains("the password of open, shut."), "{said:?}");
    assert!(!said[0].contains("hunter"), "{said:?}");
    assert_eq!(dir.text(), text);
    assert!(told(&app("no-plain", FILE).1).is_empty());
}

/// Each thing in full, as the list has it.
fn each(h: &Harness) -> Vec<String> {
    h.app.unread.iter().map(|u| h.app.unread_notice(u).render(&h.app.i18n).to_string()).collect()
}

/// Each thing once, with its line and what follows; a way that works for a value that is not understood.
#[test]
fn what_is_not_known_is_told_with_its_line() {
    let text = FILE.replace("theme = \"nord\" # dark\n", "theme = \"nord\" # dark\npage_size = 0\nicons = \"some\"\n");
    let text = format!("{text}\n[ui.grid2]\nwide = 1\n");
    let (_dir, h) = app("said", &text);
    let all = each(&h);
    for (what, line) in [
        ("The default is used for “page_size”", 4),
        ("The default is used for “icons”", 5),
        ("Connections in the environment “prod” stay closed: “policy.prod.mask”", 10),
        ("Connections through the tunnel “hop” stay closed", 20),
        ("Connections that start with the Startup SQL “mine” stay closed", 31),
        ("shut stays closed: “connections.proxy”", 64),
        ("Not used: this datarig does not know “ui.grid2”", 66),
    ] {
        let of: Vec<&String> = all.iter().filter(|n| n.contains(what)).collect();
        assert!(of.len() == 1 && of[0].contains(&format!("line {line} ")), "{what} {line}: {all:#?}");
    }
    let of = |what: &str| all.iter().find(|n| n.contains(what)).unwrap();
    assert!(of("“icons”").contains("pick another value in the settings and then the default"));
    assert!(!of("“page_size”").contains("settings"), "it is not in the settings screen");
}

/// Said once for all of them, not for each connection.
#[test]
fn a_misspelt_table_closes_all_and_is_said_once() {
    let (_dir, h) = app("all", &FILE.replace("[policy.dev]", "[polcy.dev]"));
    let all = each(&h);
    let of: Vec<&String> = all.iter().filter(|n| n.starts_with("No connection opens")).collect();
    assert!(of.len() == 1 && of[0].contains("“polcy”"), "{all:#?}");
}

#[test]
fn no_new_password_is_stored_and_the_stored_ones_are_used() {
    for (tag, more, stored) in [("careful", "[secrets]\nvault = \"x\"\n", false), ("free", "", true)] {
        let (_dir, mut h) = app(tag, &format!("{FILE}\n{more}"));
        let open = h.app.profiles.iter().find(|p| p.name == "open").unwrap().id;
        let store = &h.app.secrets.stores().keychain.clone();
        assert_eq!(store.get(&format!("profile:{SHUT}")).unwrap().as_deref(), Some("pw"));
        let _ = h.app.secrets.save_in(SourceKind::Keychain, &open.account(), "new");
        assert_eq!(h.store.get(&open.account()).unwrap().is_some(), stored, "{tag}");
        assert!(h.app.secrets.unavailable.is_none(), "{tag}: the keychain works");
        assert_eq!(each(&h).iter().any(|n| n.starts_with("No new password is stored")), !stored);
        // Removed as ever.
        on(&mut h, "connection", "shut");
        h.keys("d");
        h.keys("y");
        h.settle();
        assert_eq!(h.store.get(&format!("profile:{SHUT}")).unwrap(), None, "{tag}");
    }
}

#[test]
fn no_server_is_asked_for_updates() {
    use datarig_core::update::{Cache, Version};
    for (tag, more, careful) in [("ask", "[updates]\nchannel = \"beta\"\n", true), ("asks", "", false)] {
        let (_dir, h) = app(tag, &format!("{FILE}\n{more}"));
        let cache = Cache::load(&datarig_core::paths::Paths::default(), None);
        let says = h.app.update_status(&cache, &Version::running());
        let says = h.app.i18n.msg(&says).to_string();
        assert_eq!(says.contains("“updates.channel”"), careful, "{says}");
    }
}

/// `[secrets]` has something that is not known here, or not.
const VAULT: [(&str, &str, bool); 2] = [("held", "\n[secrets]\nvault = \"x\"\n", false), ("stored", "", true)];

fn account_of(h: &Harness, name: &str) -> String {
    h.app.profiles.iter().find(|p| p.name == name).unwrap().id.account()
}

/// What Messages and the status bar say of it: the file is the reason, and not the keychain.
fn says_not_stored(h: &Harness, tag: &str) {
    let flashed = h.app.transient.iter().map(|(n, _)| n);
    let all: Vec<String> = h
        .app
        .notices
        .iter()
        .chain(flashed)
        .chain(h.app.status.iter())
        .map(|n| n.render(&h.app.i18n).to_string())
        .collect();
    let of: Vec<&String> = all.iter().filter(|n| n.contains("no new password is stored")).collect();
    assert!(!of.is_empty(), "{tag}: {all:#?}");
    assert!(of.iter().all(|n| n.contains("“secrets.vault”") && !n.contains("OS keychain:")), "{tag}: {of:#?}");
    assert!(h.app.secrets.unavailable.is_none(), "{tag}: the keychain works");
}

/// Typed at the prompt with "save": the connection works, for this run.
#[test]
fn a_password_of_the_prompt_is_kept_for_this_run_only() {
    for (tag, more, stored) in VAULT {
        let (dir, h) = app(&format!("prompt-{tag}"), &format!("{FILE}{more}"));
        let mut h = h.with_fake_driver();
        let account = account_of(&h, "open");
        h.explore("open");
        h.key(KeyCode::Enter);
        h.db(datarig_core::driver::DbEvent::ConnectFailed { error: "password missing".into(), auth: true });
        assert!(h.prompt().expect("asked").save);
        h.seen();
        h.type_text("hunter2");
        h.key(KeyCode::Enter);
        h.db(datarig_core::driver::DbEvent::Connected);
        h.settle();
        assert_eq!(h.store.get(&account).unwrap().as_deref(), stored.then_some("hunter2"), "{tag}");
        assert_eq!(h.app.secrets.stores().file.get(&account).unwrap(), None);
        if !stored {
            assert_eq!(h.app.secrets.session(&account), Some("hunter2"), "for this run");
            says_not_stored(&h, tag);
        }
        assert!(!dir.text().contains("hunter"), "{tag}: never in the config file");
    }
}

/// Typed in the form of a connection that is there and of a new one.
#[test]
fn a_password_of_the_form_is_not_stored() {
    for (tag, more, stored) in VAULT {
        for key in ["e", "c"] {
            let (dir, mut h) = app(&format!("form-{tag}-{key}"), &format!("{FILE}{more}"));
            on(&mut h, "connection", "open");
            h.keys(key);
            h.settle();
            h.app.overlays.form_mut().unwrap().password.set("hunter2");
            h.ctrl('s');
            h.settle();
            let name = if key == "e" { "open" } else { "open-copy" };
            let account = h.app.profiles.iter().find(|p| p.name == name).map(|p| p.id.account());
            let there = account.as_ref().and_then(|a| h.store.get(a).unwrap());
            assert_eq!(there.as_deref(), stored.then_some("hunter2"), "{tag} {key}");
            if !stored {
                says_not_stored(&h, &format!("{tag} {key}"));
            }
            assert!(!dir.text().contains("hunter"), "{tag} {key}");
        }
    }
}

/// Moved to another store: it stays where it is, and so does the connection's source.
#[test]
fn a_password_is_not_moved_to_another_store() {
    for (tag, more, stored) in VAULT {
        let (dir, mut h) = app(&format!("move-{tag}"), &format!("{FILE}{more}"));
        let before = dir.text();
        let account = account_of(&h, "open");
        h.store.set(&account, "old").unwrap();
        on(&mut h, "connection", "open");
        h.keys("e");
        h.settle();
        h.app.overlays.form_mut().unwrap().source = SourceKind::File;
        h.ctrl('s');
        h.keys("y");
        h.settle();
        let file = h.app.secrets.stores().file.get(&account).unwrap();
        assert_eq!(h.store.get(&account).unwrap().as_deref(), (!stored).then_some("old"), "{tag}");
        assert_eq!(file.as_deref(), stored.then_some("old"), "{tag}");
        if !stored {
            assert_eq!(dir.text(), before);
            says_not_stored(&h, tag);
        }
    }
}

/// A tunnel's secret goes through the same stores, and that it is not stored is what is said last.
#[test]
fn a_tunnels_secret_is_not_stored() {
    for (tag, more, stored) in VAULT {
        let text = format!("{FILE}{more}").replace(
            "host = \"plain\"\nuser = \"u\"\nauth = \"agent\"",
            "host = \"plain\"\nuser = \"u\"\nauth = \"password\"",
        );
        for kind in [SourceKind::Keychain, SourceKind::File] {
            let tag = format!("tunnel-{tag}-{kind:?}");
            let (dir, mut h) = app(&tag, &text);
            let account = h.app.presets.iter().find(|p| p.name == "plain").unwrap().id.account();
            on(&mut h, "tunnel", "plain");
            h.keys("e");
            h.settle();
            let f = h.app.overlays.form_mut().unwrap();
            f.ssh_source = kind;
            f.ssh_secret.set("hunter2");
            h.ctrl('s');
            h.settle();
            let there = h.app.secrets.stores().of(kind).unwrap().get(&account).unwrap();
            assert_eq!(there.as_deref(), stored.then_some("hunter2"), "{tag}");
            if !stored {
                says_not_stored(&h, &tag);
            }
            assert!(!dir.text().contains("hunter"), "{tag}");
        }
    }
}

/// A connection with a tunnel of its own, and `plain` with a password, both kept in the keychain.
fn with_secrets(more: &str) -> String {
    let file = FILE.replace(
        "host = \"plain\"\nuser = \"u\"\nauth = \"agent\"",
        "host = \"plain\"\nuser = \"u\"\nauth = \"password\"",
    );
    format!(
        "{file}\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c04\"\nname = \"far\"\ndriver = \"postgres\"\n\
         host = \"f\"\nport = 5432\nuser = \"u\"\ndatabase = \"d\"\n\n[connections.ssh]\nenabled = true\nhost = \"own\"\nuser = \"u\"\n\
         auth = \"password\"\n{more}"
    )
}

/// The secret of a tunnel, a preset's or a connection's own, changes its store, with a new one typed or
/// not: while none can be stored, the one that is there is neither removed nor left behind.
#[test]
fn a_tunnels_stored_secret_is_not_lost_by_a_change_of_its_store() {
    for (tag, more, stored) in VAULT {
        for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
            for typed in ["", "hunter2"] {
                let tag = format!("lost-{tag}-{what}-{}", typed.len());
                let (dir, mut h) = app(&tag, &with_secrets(more));
                let before = dir.text();
                let account = match what {
                    "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                    _ => {
                        let id = h.app.profiles.iter().find(|p| p.name == name).unwrap().id;
                        datarig_core::profile::ssh::SshSettings::account(id)
                    }
                };
                h.store.set(&account, "old").unwrap();
                on(&mut h, what, name);
                h.keys("e");
                h.settle();
                let f = h.app.overlays.form_mut().unwrap();
                f.ssh_source = SourceKind::File;
                f.ssh_secret.set(typed);
                h.ctrl('s');
                h.settle();
                if stored {
                    assert!(!h.form_open() && dir.text() != before, "{tag}: it changes");
                    continue;
                }
                assert_eq!(h.store.get(&account).unwrap().as_deref(), Some("old"), "{tag}");
                assert_eq!(dir.text(), before, "{tag}: it is still looked for where it is");
                assert!(h.form_open(), "{tag}: what was typed stays");
                says_not_stored(&h, &tag);
            }
        }
    }
}

/// Made into a preset, a tunnel would leave its secret under the connection.
#[test]
fn a_tunnel_is_not_made_a_preset_without_its_secret() {
    for (tag, more, stored) in VAULT {
        let (dir, mut h) = app(&format!("made-{tag}"), &with_secrets(more));
        let before = dir.text();
        let id = h.app.profiles.iter().find(|p| p.name == "far").unwrap().id;
        let account = datarig_core::profile::ssh::SshSettings::account(id);
        h.store.set(&account, "old").unwrap();
        on(&mut h, "connection", "far");
        h.keys("e");
        h.ctrl('n');
        h.ctrl('b');
        h.key(KeyCode::Enter);
        assert!(h.form().new_preset_picked(), "{tag}");
        h.ctrl('s');
        h.settle();
        assert_eq!(h.app.presets.len(), if stored { 3 } else { 2 }, "{tag}");
        assert_eq!(h.store.get(&account).unwrap().is_some(), !stored, "{tag}");
        assert_eq!(dir.text() == before, !stored, "{tag}");
        if !stored {
            assert!(h.form_open());
            says_not_stored(&h, tag);
        }
    }
}

/// The secrets file, in which nothing can be written for the accounts that `fails` names.
struct Refusing {
    store: MemoryStore,
    fails: fn(&str) -> bool,
}

impl SecretStore for Refusing {
    fn get(&self, a: &str) -> Result<Option<String>, datarig_core::secret::Unavailable> {
        self.store.get(a)
    }
    fn set(&self, a: &str, s: &str) -> Result<(), datarig_core::secret::Unavailable> {
        if (self.fails)(a) {
            let full = datarig_core::fault::FaultKind::Io(std::io::ErrorKind::StorageFull);
            return Err(datarig_core::secret::Unavailable(datarig_core::fault::Fault::new(full, "no space")));
        }
        self.store.set(a, s)
    }
    fn delete(&self, a: &str) -> Result<bool, datarig_core::secret::Unavailable> {
        self.store.delete(a)
    }
}

/// `app` with `keychain` to move out of, and a secrets file that refuses what `fails` names.
fn app_refusing(tag: &str, text: &str, fails: fn(&str) -> bool) -> (Scratch, Harness) {
    let (dir, mut h) = app(tag, text);
    h.app.set_secret_stores(datarig_core::secret::Stores {
        keychain: h.store.clone(),
        file: Arc::new(Refusing { store: MemoryStore::new(), fails }),
        file_path: None,
        access: Default::default(),
        os_keychain: false,
    });
    (dir, h)
}

/// The disk is full: the secret stays where it was, and so does what the config says of it.
#[test]
fn a_tunnels_secret_survives_a_store_that_cannot_be_written() {
    for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
        for typed in ["hunter2", ""] {
            let tag = format!("full-{what}-{}", typed.len());
            let (dir, mut h) = app_refusing(&tag, &with_secrets(""), |_| true);
            let before = dir.text();
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                _ => tunnel_account(&h, name),
            };
            h.store.set(&account, "old").unwrap();
            on(&mut h, what, name);
            h.keys("e");
            h.settle();
            let f = h.app.overlays.form_mut().unwrap();
            f.ssh_source = SourceKind::File;
            f.ssh_secret.set(typed);
            h.ctrl('s');
            h.settle();
            assert_eq!(h.store.get(&account).unwrap().as_deref(), Some("old"), "{tag}: the stored one is lost");
            assert_eq!(dir.text(), before, "{tag}");
            assert!(h.form_open(), "{tag}");
            let said = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
            assert!(
                said.contains("Nothing changed")
                    && said.contains("disk is full")
                    && said.contains("stays in the OS keychain"),
                "{tag}: {said}"
            );
        }
    }
}

fn tunnel_account(h: &Harness, name: &str) -> String {
    let id = h.app.profiles.iter().find(|p| p.name == name).unwrap().id;
    datarig_core::profile::ssh::SshSettings::account(id)
}

/// The password of a connection and the secret of its tunnel change their store in one save, and one of
/// the two cannot be written: both stay, nothing is left in the new place, and the next save works.
#[test]
fn two_secrets_change_their_store_together_or_not_at_all() {
    type Fails = fn(&str) -> bool;
    let cases: [(&str, Fails, bool); 3] = [
        ("password", |a| a.starts_with("profile:") && !a.contains("ssh"), false),
        ("tunnel", |a| a.contains("ssh"), false),
        ("none", |_| false, true),
    ];
    for (tag, fails, moved) in cases {
        for typed in ["", "hunter2"] {
            let tag = format!("two-{tag}-{}", typed.len());
            let (dir, mut h) = app_refusing(&tag, &with_secrets(""), fails);
            let before = dir.text();
            let (password, secret) = (account_of(&h, "far"), tunnel_account(&h, "far"));
            assert!(secret.contains("ssh") && !password.contains("ssh"), "{secret} {password}");
            h.store.set(&password, "old password").unwrap();
            h.store.set(&secret, "old secret").unwrap();
            on(&mut h, "connection", "far");
            h.keys("e");
            h.settle();
            let f = h.app.overlays.form_mut().unwrap();
            (f.source, f.ssh_source) = (SourceKind::File, SourceKind::File);
            f.ssh_secret.set(typed);
            h.ctrl('s');
            h.keys("y");
            h.settle();
            let file = h.app.secrets.stores().file.clone();
            let there = |a: &str| (h.store.get(a).unwrap(), file.get(a).unwrap());
            let new_secret = if typed.is_empty() { "old secret" } else { typed };
            if moved {
                assert_eq!(there(&password), (None, Some("old password".into())), "{tag}");
                assert_eq!(there(&secret), (None, Some(new_secret.into())), "{tag}");
                assert!(!h.form_open() && dir.text() != before, "{tag}");
            } else {
                assert_eq!(there(&password), (Some("old password".into()), None), "{tag}");
                assert_eq!(there(&secret), (Some("old secret".into()), None), "{tag}");
                assert_eq!(dir.text(), before, "{tag}");
                assert!(h.form_open(), "{tag}");
            }
        }
    }
}

/// A keychain from which nothing can be removed.
struct Keeps(MemoryStore);

impl SecretStore for Keeps {
    fn get(&self, a: &str) -> Result<Option<String>, datarig_core::secret::Unavailable> {
        self.0.get(a)
    }
    fn set(&self, a: &str, s: &str) -> Result<(), datarig_core::secret::Unavailable> {
        self.0.set(a, s)
    }
    fn delete(&self, a: &str) -> Result<bool, datarig_core::secret::Unavailable> {
        if self.0.get(a)?.is_none() {
            return Ok(false);
        }
        let denied = datarig_core::fault::FaultKind::Keychain(datarig_core::fault::KeychainFault::Locked);
        Err(datarig_core::secret::Unavailable(datarig_core::fault::Fault::new(denied, "locked")))
    }
}

/// The change is saved and the old copy cannot be removed: the new one is used, and it is said in which
/// store the old one still is, and under which name.
#[test]
fn an_old_copy_that_stays_is_told_with_its_place() {
    for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
        let (dir, mut h) = app(&format!("stays-{what}"), &with_secrets(""));
        let keychain = Arc::new(Keeps(MemoryStore::new()));
        h.app.set_secret_stores(datarig_core::secret::Stores::with_keychain(keychain.clone()));
        let account = match what {
            "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
            _ => tunnel_account(&h, name),
        };
        keychain.set(&account, "old").unwrap();
        on(&mut h, what, name);
        h.keys("e");
        h.settle();
        h.app.overlays.form_mut().unwrap().ssh_source = SourceKind::File;
        h.ctrl('s');
        h.settle();
        assert!(!h.form_open() && dir.text().contains("secret_source = \"file\""), "{what}: {}", dir.text());
        assert_eq!(h.app.secrets.stores().file.get(&account).unwrap().as_deref(), Some("old"), "{what}");
        let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
        for said in [flashed, notices(&h).join("\n")] {
            assert!(said.contains("still in the OS keychain") && said.contains(&account), "{what}: {said}");
        }
    }
}

fn notices(h: &Harness) -> Vec<String> {
    h.app.notices.iter().map(|n| n.render(&h.app.i18n).to_string()).collect()
}

/// The new secret is written and the config cannot be saved: the new place is as it was, with what
/// something else had put there.
#[test]
fn a_change_that_is_not_saved_leaves_the_new_store_as_it_was() {
    for there in [None, Some("somebody's")] {
        for (what, name) in [("tunnel", "plain"), ("tunnel of", "far"), ("password of", "far")] {
            let tag = format!("undone-{}-{}", what.len(), there.is_some());
            let (dir, mut h) = app(&tag, &with_secrets(""));
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                "tunnel of" => tunnel_account(&h, name),
                _ => account_of(&h, name),
            };
            h.store.set(&account, "old").unwrap();
            let file = h.app.secrets.stores().file.clone();
            if let Some(s) = there {
                file.set(&account, s).unwrap();
            }
            on(&mut h, if what == "tunnel" { "tunnel" } else { "connection" }, name);
            h.keys("e");
            h.settle();
            // It cannot be written from here on.
            let path = dir.0.join("config.toml");
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir_all(path.join("blocked")).unwrap();
            let f = h.app.overlays.form_mut().unwrap();
            match what {
                "password of" => f.source = SourceKind::File,
                _ => f.ssh_source = SourceKind::File,
            }
            h.ctrl('s');
            h.keys("y");
            h.settle();
            assert_eq!(h.store.get(&account).unwrap().as_deref(), Some("old"), "{what}");
            assert_eq!(file.get(&account).unwrap().as_deref(), there, "{what}");
        }
    }
}

/// Only the store changes, nothing is typed and nothing fails: the secret moves along, either way.
#[test]
fn a_tunnels_secret_moves_along_when_nothing_is_typed() {
    use SourceKind::{File, Keychain};
    for (from, to) in [(Keychain, File), (File, Keychain)] {
        for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
            let tag = format!("along-{what}-{from:?}");
            let line = "auth = \"password\"\n";
            let text = match from {
                File => with_secrets("").replace(line, &format!("{line}secret_source = \"file\"\n")),
                _ => with_secrets(""),
            };
            let (_dir, mut h) = app(&tag, &text);
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                _ => tunnel_account(&h, name),
            };
            let stores = h.app.secrets.stores().clone();
            stores.of(from).unwrap().set(&account, "old").unwrap();
            on(&mut h, what, name);
            h.keys("e");
            h.settle();
            h.app.overlays.form_mut().unwrap().ssh_source = to;
            h.ctrl('s');
            h.settle();
            assert!(!h.form_open(), "{tag}");
            assert_eq!(stores.of(to).unwrap().get(&account).unwrap().as_deref(), Some("old"), "{tag}");
            assert_eq!(stores.of(from).unwrap().get(&account).unwrap(), None, "{tag}");
        }
    }
}

/// A secret that no store keeps from now on is removed, and that is said; one that is only not used for
/// now stays.
#[test]
fn a_secret_that_is_removed_is_told() {
    use datarig_core::profile::ssh::SshAuth;
    type Change = fn(&mut datarig_tui::app::profiles::ProfileForm);
    let changes: [(&str, Change, bool); 6] = [
        ("prompt", |f| f.ssh_source = SourceKind::Prompt, true),
        (
            "command",
            |f| {
                f.ssh_source = SourceKind::Command;
                f.ssh_command.set("pass hop");
            },
            true,
        ),
        (
            "env",
            |f| {
                f.ssh_source = SourceKind::Env;
                f.ssh_env.set("HOP");
            },
            true,
        ),
        ("agent", |f| f.ssh_auth = SshAuth::Agent, true),
        ("off", |f| f.ssh_enabled = false, false),
        ("another preset", |f| f.set_ssh_choice(datarig_tui::app::profiles::SshChoice::Preset("plain".into())), false),
    ];
    for (tag, change, removed) in changes {
        for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
            if what == "tunnel" && !removed {
                continue;
            }
            let (_dir, mut h) = app(&format!("told-{}-{what}", tag.len()), &with_secrets(""));
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                _ => tunnel_account(&h, name),
            };
            h.store.set(&account, "old").unwrap();
            on(&mut h, what, name);
            h.keys("e");
            h.settle();
            change(h.app.overlays.form_mut().unwrap());
            h.ctrl('s');
            h.settle();
            assert!(!h.form_open(), "{tag} {what}");
            assert_eq!(h.store.get(&account).unwrap().is_none(), removed, "{tag} {what}");
            let says = format!("The saved SSH secret of {name} was removed from the OS keychain");
            let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
            assert_eq!(notices(&h).contains(&says), removed, "{tag} {what}: {:?}", notices(&h));
            assert_eq!(flashed == says, removed, "{tag} {what}: {flashed}");
        }
    }
}

/// The password of a connection, taken out of its field.
#[test]
fn a_password_taken_out_of_the_form_is_told() {
    for (kind, place) in [(SourceKind::Keychain, "OS keychain"), (SourceKind::File, "secrets file")] {
        for there in [true, false] {
            let text = match kind {
                SourceKind::File => FILE.replace("name = \"open\"\n", "name = \"open\"\npassword_source = \"file\"\n"),
                _ => FILE.to_string(),
            };
            let (_dir, mut h) = app(&format!("cleared-{kind:?}-{there}"), &text);
            let account = account_of(&h, "open");
            let store = h.app.secrets.stores().of(kind).unwrap().clone();
            if there {
                store.set(&account, "old").unwrap();
            }
            on(&mut h, "connection", "open");
            h.keys("e");
            h.settle();
            h.app.overlays.form_mut().unwrap().password.set("");
            h.ctrl('s');
            h.settle();
            assert_eq!(store.get(&account).unwrap(), None);
            let says = format!("The saved password of open was removed from the {place}");
            assert_eq!(notices(&h).contains(&says), there, "{place}: {:?}", notices(&h));
        }
    }
}

/// The secrets file is readable by others: it is not written, and that is said with what stays where. A new
/// secret in the same store that is not stored is told as well, and not hidden by "Saved".
#[cfg(unix)]
#[test]
fn a_secrets_file_that_others_can_read_takes_no_secret_and_says_so() {
    use std::os::unix::fs::PermissionsExt;
    for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
        for same in [false, true] {
            let line = "auth = \"password\"\n";
            let text = match same {
                true => with_secrets("").replace(line, &format!("{line}secret_source = \"file\"\n")),
                false => with_secrets(""),
            };
            let (dir, mut h) = app(&format!("mode-{what}-{same}"), &text);
            let before = dir.text();
            let path = dir.0.join("secrets.toml");
            let file = datarig_core::secret::FileStore::new(path.clone());
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                _ => tunnel_account(&h, name),
            };
            file.set(if same { &account } else { "another" }, "old").unwrap();
            h.store.set(&account, "old").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            h.app.set_secret_stores(datarig_core::secret::Stores {
                keychain: h.store.clone(),
                file: Arc::new(file),
                file_path: Some(path.clone()),
                access: Default::default(),
                os_keychain: false,
            });
            on(&mut h, what, name);
            h.keys("e");
            h.settle();
            let f = h.app.overlays.form_mut().unwrap();
            f.ssh_source = SourceKind::File;
            f.ssh_secret.set("hunter2");
            h.ctrl('s');
            h.settle();
            let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
            assert!(flashed.contains("mode 644"), "{what} {same}: {flashed}");
            assert!(!std::fs::read_to_string(&path).unwrap().contains("hunter2"));
            assert_eq!(h.store.get(&account).unwrap().as_deref(), Some("old"), "{what} {same}");
            if !same {
                assert!(h.form_open() && flashed.contains("stays in the OS keychain"), "{what}: {flashed}");
                assert_eq!(dir.text(), before);
            }
        }
    }
}

/// The secrets file is busy at one step of a change of the store, in turn: writing the new one, removing the
/// old one, putting back what was there. The old secret, or the new one that the config names by then, is
/// always there, and the store that has something left over is named.
#[test]
fn a_busy_secrets_file_loses_nothing_at_any_step() {
    struct Busy(MemoryStore, std::sync::atomic::AtomicBool);
    impl Busy {
        fn now(&self) -> Result<(), datarig_core::secret::Unavailable> {
            let busy = datarig_core::fault::Fault::new(datarig_core::fault::FaultKind::FileBusy, "busy");
            match self.1.load(std::sync::atomic::Ordering::SeqCst) {
                true => Err(datarig_core::secret::Unavailable(busy)),
                false => Ok(()),
            }
        }
    }
    impl SecretStore for Busy {
        fn get(&self, a: &str) -> Result<Option<String>, datarig_core::secret::Unavailable> {
            self.0.get(a)
        }
        fn set(&self, a: &str, s: &str) -> Result<(), datarig_core::secret::Unavailable> {
            // Free for the first write alone, where the way back is what fails.
            let r = self.now().and_then(|()| self.0.set(a, s));
            if s == "hunter-undo" {
                self.1.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            r
        }
        fn delete(&self, a: &str) -> Result<bool, datarig_core::secret::Unavailable> {
            self.now().and_then(|()| self.0.delete(a))
        }
    }
    for step in ["write", "remove", "undo", "undo, another there"] {
        for (what, name) in [("tunnel", "plain"), ("connection", "far")] {
            let line = "auth = \"password\"\n";
            let text = match step {
                "remove" => with_secrets("").replace(line, &format!("{line}secret_source = \"file\"\n")),
                _ => with_secrets(""),
            };
            let (dir, mut h) = app(&format!("busy-{step}-{what}"), &text);
            let file = Arc::new(Busy(MemoryStore::new(), Default::default()));
            h.app.set_secret_stores(datarig_core::secret::Stores {
                keychain: h.store.clone(),
                file: file.clone(),
                file_path: None,
                access: Default::default(),
                os_keychain: false,
            });
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                _ => tunnel_account(&h, name),
            };
            let old: &dyn SecretStore = if step == "remove" { file.as_ref() } else { h.store.as_ref() };
            old.set(&account, "old").unwrap();
            if step == "undo, another there" {
                file.0.set(&account, "hunter-another").unwrap();
            }
            on(&mut h, what, name);
            h.keys("e");
            h.settle();
            let f = h.app.overlays.form_mut().unwrap();
            f.ssh_source = if step == "remove" { SourceKind::Keychain } else { SourceKind::File };
            if step.starts_with("undo") {
                f.ssh_secret.set("hunter-undo");
                // Somebody else changes the same one: the save is refused, on every system in the same way.
                let (from, to) = match what {
                    "tunnel" => ("host = \"plain\"", "host = \"elsewhere\""),
                    _ => ("host = \"f\"", "host = \"elsewhere\""),
                };
                let there = dir.text();
                assert!(there.contains(from));
                std::fs::write(dir.0.join("config.toml"), there.replace(from, to)).unwrap();
            } else {
                file.1.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            h.ctrl('s');
            h.settle();
            let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
            let tag = format!("{step} {what}: {flashed}");
            assert!(flashed.contains("another program is writing"), "{tag}");
            assert_eq!(h.store.get(&account).unwrap().as_deref(), Some("old"), "{tag}");
            match step {
                "write" => assert!(h.form_open() && flashed.contains("stays in the OS keychain"), "{tag}"),
                "remove" => assert!(!h.form_open() && flashed.contains("still in the secrets file"), "{tag}"),
                "undo" => assert!(h.form_open() && flashed.contains("still in the secrets file"), "{tag}"),
                _ => {
                    assert!(h.form_open(), "{tag}");
                    assert!(flashed.contains("the other one that was there is gone"), "{tag}");
                    assert!(flashed.contains(&account) && flashed.contains("secrets file"), "{tag}");
                }
            }
            let messages = notices(&h);
            assert!(messages.contains(&flashed) || step == "write", "{tag}: {messages:#?}");
            if step.starts_with("undo") {
                assert!(messages.iter().any(|m| m.contains("Could not save config")), "{tag}: {messages:#?}");
            }
            assert!(!format!("{messages:?} {flashed}").contains("hunter"), "{tag}: no value");
        }
    }
}

/// The config file cannot be written at all, where other changes hold until datarig quits. A change of the
/// store does not: it would leave the secret where this run or the next start does not look for it.
#[cfg(unix)]
#[test]
fn a_store_does_not_change_for_this_run_only() {
    use std::os::unix::fs::PermissionsExt;
    let writable = |dir: &Scratch, on: bool| {
        let mode = std::fs::Permissions::from_mode(if on { 0o755 } else { 0o555 });
        std::fs::set_permissions(&dir.0, mode).unwrap();
    };
    for (what, name) in [("tunnel", "plain"), ("tunnel of", "far"), ("password of", "far"), ("host of", "far")] {
        for typed in ["", "hunter2"] {
            let tag = format!("run-{}-{}-{}", what.len(), &what[..1], typed.len());
            let (dir, mut h) = app(&tag, &with_secrets(""));
            let before = dir.text();
            let account = match what {
                "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
                "password of" => account_of(&h, name),
                _ => tunnel_account(&h, name),
            };
            h.store.set(&account, "old").unwrap();
            on(&mut h, if what == "tunnel" { "tunnel" } else { "connection" }, name);
            h.keys("e");
            h.settle();
            let f = h.app.overlays.form_mut().unwrap();
            match what {
                "password of" => {
                    f.source = SourceKind::File;
                    if !typed.is_empty() {
                        f.password.set(typed);
                    }
                }
                // Another change of the same form, its store as it was.
                "host of" => {
                    f.host.set("elsewhere");
                    f.ssh_secret.set(typed);
                }
                _ => {
                    f.ssh_source = SourceKind::File;
                    f.ssh_secret.set(typed);
                }
            }
            writable(&dir, false);
            if std::fs::write(dir.0.join("probe"), "").is_ok() {
                return writable(&dir, true); // root
            }
            h.ctrl('s');
            h.keys("y");
            h.settle();
            writable(&dir, true);
            let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
            let tag = format!("{tag}: {flashed}");
            // This run looks for it in the keychain, where it is, and so does the next start.
            assert_eq!(dir.text(), before, "{tag}");
            assert_eq!(h.store.get(&account).unwrap().as_deref(), Some("old"), "{tag}");
            assert_eq!(h.app.secrets.stores().file.get(&account).unwrap(), None, "{tag}: nothing is left there");
            let far = h.app.profiles.iter().find(|p| p.name == "far").unwrap();
            assert_eq!(far.source().kind(), SourceKind::Keychain, "{tag}");
            assert_eq!(far.ssh.as_ref().unwrap().source().kind(), SourceKind::Keychain, "{tag}");
            let plain = h.app.presets.iter().find(|p| p.name == "plain").unwrap();
            assert_eq!(plain.settings.source().kind(), SourceKind::Keychain, "{tag}");
            let holds = what == "host of";
            assert_eq!((h.form_open(), far.host == "elsewhere"), (!holds, holds), "{tag}");
            assert_eq!(flashed.contains("holds only until you quit"), holds, "{tag}");
            assert!(holds || flashed.contains("Could not save config") || flashed.contains("Nothing changed"), "{tag}");
            let session = h.app.secrets.session(&account);
            assert_eq!(session, Some(typed).filter(|t| holds && !t.is_empty()), "{tag}: a new one is used in this run");
        }
    }
}

/// The keychain gives no answer in time: it may still write the new secret, so it is not said that nothing
/// changed. What is in use stays.
#[test]
fn a_keychain_that_is_late_is_not_told_as_nothing_changed() {
    struct Late(MemoryStore);
    impl SecretStore for Late {
        fn get(&self, a: &str) -> Result<Option<String>, datarig_core::secret::Unavailable> {
            self.0.get(a)
        }
        fn set(&self, _: &str, _: &str) -> Result<(), datarig_core::secret::Unavailable> {
            let silent = datarig_core::fault::FaultKind::Keychain(datarig_core::fault::KeychainFault::NoAnswer);
            Err(datarig_core::secret::Unavailable(datarig_core::fault::Fault::new(silent, "no answer")))
        }
        fn delete(&self, a: &str) -> Result<bool, datarig_core::secret::Unavailable> {
            self.0.delete(a)
        }
    }
    for (what, name) in [("tunnel", "plain"), ("tunnel of", "far"), ("password of", "far")] {
        let line = "auth = \"password\"\n";
        let text = with_secrets("")
            .replace(line, &format!("{line}secret_source = \"file\"\n"))
            .replace("name = \"far\"\n", "name = \"far\"\npassword_source = \"file\"\n");
        let (dir, mut h) = app(&format!("late-{}", what.len()), &text);
        h.app.set_secret_stores(datarig_core::secret::Stores::with_keychain(Arc::new(Late(MemoryStore::new()))));
        let before = dir.text();
        let account = match what {
            "tunnel" => h.app.presets.iter().find(|p| p.name == name).unwrap().id.account(),
            "tunnel of" => tunnel_account(&h, name),
            _ => account_of(&h, name),
        };
        h.app.secrets.stores().file.set(&account, "old").unwrap();
        on(&mut h, if what == "tunnel" { "tunnel" } else { "connection" }, name);
        h.keys("e");
        h.settle();
        let f = h.app.overlays.form_mut().unwrap();
        match what {
            "password of" => {
                f.source = SourceKind::Keychain;
                f.password.set("hunter2");
            }
            _ => {
                f.ssh_source = SourceKind::Keychain;
                f.ssh_secret.set("hunter2");
            }
        }
        h.ctrl('s');
        h.keys("y");
        h.settle();
        assert!(h.form_open(), "{what}");
        assert_eq!(dir.text(), before, "{what}");
        assert_eq!(h.app.secrets.stores().file.get(&account).unwrap().as_deref(), Some("old"), "{what}");
        let flashed = h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default();
        for said in [flashed, notices(&h).join("\n")] {
            assert!(said.contains("may still store the new secret later") && said.contains(&account), "{what}: {said}");
            assert!(!said.contains("Nothing changed") && !said.contains("hunter"), "{what}: {said}");
        }
    }
}
