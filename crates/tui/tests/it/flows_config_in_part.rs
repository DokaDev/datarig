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
