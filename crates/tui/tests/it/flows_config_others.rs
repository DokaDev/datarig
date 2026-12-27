//! A config file that another datarig changes while this one runs: what is kept, what is refused,
//! and what the user sees. Two apps on one file.

use crate::common::*;
use datarig_core::config::{Config, load};
use datarig_core::driver::DbEvent;
use datarig_core::profile::folder::FolderPath;
use datarig_core::secret::{MemoryStore, SecretStore, Unavailable};
use datarig_i18n::Lang;
use datarig_tui::app::Startup;
use datarig_tui::app::explorer::RowKind;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use std::path::PathBuf;
use std::sync::Arc;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("datarig-others-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let s = Self(d);
        let one = |n: u8, name: &str, more: &str| {
            format!(
                "[[connections]]\nid = \"{n}{n}{n}{n}{n}{n}{n}{n}-1111-4111-8111-111111111111\"\nname = \"{name}\"\n\
                 driver = \"postgres\"\nhost = \"db\"\nuser = \"u\"\ndatabase = \"d\"\n{more}\n"
            )
        };
        let text = format!(
            "version = 2\n\n[policy.prod]\nread_only = true\n\n{}{}",
            one(1, "one", ""),
            one(2, "two", "policy = \"prod\"\n")
        );
        std::fs::write(s.path(), text).unwrap();
        s
    }

    fn path(&self) -> PathBuf {
        self.0.join("config.toml")
    }

    fn read(&self) -> Config {
        let (cfg, e) = load(Some(self.path()));
        assert!(e.is_none(), "{e:?}");
        cfg
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.path()).unwrap()
    }

    fn open(&self) -> Harness {
        self.open_with(Arc::new(MemoryStore::new()))
    }

    fn open_with(&self, store: Arc<MemoryStore>) -> Harness {
        Harness::launched(&self.read(), Lang::En, store, Startup::Normal).with_fake_driver()
    }

    /// Another program changes the file.
    fn edit(&self, from: &str, to: &str) {
        let text = self.text();
        assert!(text.contains(from), "{from:?} in {text}");
        std::fs::write(self.path(), text.replacen(from, to, 1)).unwrap();
    }
}

fn save_form(h: &mut Harness) {
    h.key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL);
}

fn set(h: &mut Harness, what: &str) {
    h.keys(":");
    h.type_text(&format!("set {what}"));
    h.key(KeyCode::Enter);
}

/// How often `what` is in the notices of Messages.
fn said(h: &Harness, what: &str) -> usize {
    h.app.notices.iter().filter(|n| n.render(&h.app.i18n).contains(what)).count()
}

fn flashed(h: &Harness) -> String {
    h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default()
}

fn connect(h: &mut Harness, name: &str) {
    h.explore(name);
    h.key(KeyCode::Enter);
    h.db(DbEvent::Connected);
}

#[test]
fn a_connect_keeps_what_another_window_saved_and_says_so_once() {
    let s = Scratch::new("connect");
    let (mut a, mut b) = (s.open(), s.open());
    a.explore("one");
    a.keys("c");
    save_form(&mut a);
    set(&mut a, "theme=nord");
    assert_eq!(s.read().connections.len(), 3);
    connect(&mut b, "two");
    let c = s.read();
    assert_eq!((c.connections.len(), c.theme.as_str()), (3, "nord"));
    assert_eq!(c.last_used, Some(b.app.profiles[1].id));
    assert_eq!(said(&b, "Another program changed the config file"), 1);
    // (What was said goes with the next connect.)
    connect(&mut b, "one");
    set(&mut b, "yank_flash=off");
    assert_eq!(said(&b, "Another program changed the config file"), 0);
    assert_eq!(s.read().connections.len(), 3);
}

#[test]
fn a_connection_changed_on_both_sides_keeps_the_form_open() {
    let s = Scratch::new("form");
    let mut h = s.open();
    connect(&mut h, "two");
    s.edit(
        "name = \"two\"\ndriver = \"postgres\"\nhost = \"db\"",
        "name = \"two\"\ndriver = \"postgres\"\nhost = \"other\"",
    );
    let before = s.text();
    h.explore("two");
    h.keys("e");
    h.type_text("-mine");
    save_form(&mut h);
    assert!(h.form_open());
    assert_eq!(h.form().name.text(), "two-mine", "what was typed is still there");
    assert!(flashed(&h).contains("connection “two” was changed in the file"), "{}", flashed(&h));
    assert_eq!(said(&h, "connection “two” was changed in the file"), 1);
    assert_eq!(s.text(), before);
    assert_eq!(h.app.profiles[1].name, "two");
    assert!(h.app.conns.is_connected(h.app.profiles[1].id), "its sessions go on");
    // What else is saved is not held up by it.
    h.key(KeyCode::Esc);
    h.key(KeyCode::Char('y'));
    set(&mut h, "theme=nord");
    assert_eq!((s.read().theme.as_str(), s.read().connections[1].host.as_str()), ("nord", "other"));
}

#[test]
fn a_connection_changed_there_is_not_deleted_here_and_keeps_its_password() {
    let s = Scratch::new("delete");
    let store = Arc::new(MemoryStore::new());
    let mut h = s.open_with(store.clone());
    let (one, two) = (h.account("one"), h.account("two"));
    store.set(&one, "p1").unwrap();
    store.set(&two, "p2").unwrap();
    s.edit("policy = \"prod\"", "policy = \"prod\"\ncolor = \"red\"");
    h.explore("two");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    assert!(flashed(&h).contains("connection “two” was changed in the file"), "{}", flashed(&h));
    assert_eq!((h.app.profiles.len(), s.read().connections.len()), (2, 2));
    assert_eq!(store.get(&two).unwrap().as_deref(), Some("p2"));
    // The other one goes, and its password after it.
    h.explore("one");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    h.settle();
    assert_eq!((h.app.profiles.len(), s.read().connections.len()), (1, 1));
    assert_eq!(store.get(&one).unwrap(), None);
}

#[test]
fn a_file_that_cannot_be_saved_deletes_nothing() {
    let s = Scratch::new("broken");
    let store = Arc::new(MemoryStore::new());
    let mut h = s.open_with(store.clone());
    let account = h.account("one");
    store.set(&account, "p1").unwrap();
    std::fs::write(s.path(), "half = \"").unwrap();
    h.explore("one");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    assert!(flashed(&h).contains("Could not save config"), "{}", flashed(&h));
    assert_eq!((h.app.profiles.len(), s.text().as_str()), (2, "half = \""));
    assert_eq!(store.get(&account).unwrap().as_deref(), Some("p1"));
}

#[test]
fn a_connection_that_needs_an_environment_deleted_there_is_not_saved() {
    let s = Scratch::new("missing");
    let mut h = s.open();
    s.edit("[policy.prod]\nread_only = true\n", "");
    s.edit("policy = \"prod\"\n", "");
    let before = s.text();
    h.explore("two");
    h.keys("c");
    save_form(&mut h);
    assert!(h.form_open());
    assert!(flashed(&h).contains("needs the environment “prod”"), "{}", flashed(&h));
    assert_eq!(s.text(), before);
    assert_eq!(h.app.profiles.len(), 2);
}

#[test]
fn moving_a_connection_and_a_protecting_setting_are_undone() {
    let s = Scratch::new("undone");
    s.edit("policy = \"prod\"", "policy = \"prod\"\nfolder = \"team\"");
    let mut h = s.open();
    s.edit("version = 2\n", "version = 2\n\n[secrets]\ndefault_source = \"file\"\n");
    s.edit("policy = \"prod\"", "policy = \"prod\"\ncolor = \"red\"");
    let before = s.text();
    let was = h.app.default_source;
    set(&mut h, "secrets.default_source=prompt");
    assert!(flashed(&h).contains("secrets.default_source was changed in the file"), "{}", flashed(&h));
    assert_eq!(h.app.default_source, was);
    assert_eq!(h.app.profiles.len(), 2, "nothing was saved before: it goes back to how it started");
    // Renaming the folder of `two` moves `two`.
    h.explore("one");
    h.keys("gg");
    h.keys("jj");
    assert_eq!(h.app.explorer.cursor(), &RowKind::Folder(FolderPath::parse("team").unwrap()));
    h.keys("R");
    h.type_text("s");
    h.key(KeyCode::Enter);
    assert!(flashed(&h).contains("connection “two” was changed in the file"), "{}", flashed(&h));
    assert_eq!(h.app.profiles[1].folder.as_deref(), Some("team"));
    assert_eq!(h.app.folders.iter().map(|f| f.to_string()).collect::<Vec<_>>(), ["team"]);
    assert_eq!(s.text(), before);
    set(&mut h, "theme=nord");
    assert_eq!(s.read().theme, "nord");
}

#[test]
fn a_setting_of_both_is_the_one_picked_here_and_the_other_is_named() {
    let s = Scratch::new("setting");
    let mut h = s.open();
    s.edit("version = 2\n", "version = 2\ntheme = \"dracula\"\n");
    set(&mut h, "theme=nord");
    assert_eq!(s.read().theme, "nord");
    assert!(flashed(&h).contains("theme = dracula"), "{}", flashed(&h));
    assert_eq!(said(&h, "theme = dracula"), 1);
}

/// A keychain that gives and takes passwords but removes none.
struct KeepsAll(MemoryStore);

impl SecretStore for KeepsAll {
    fn get(&self, account: &str) -> Result<Option<String>, Unavailable> {
        self.0.get(account)
    }
    fn set(&self, account: &str, secret: &str) -> Result<(), Unavailable> {
        self.0.set(account, secret)
    }
    fn delete(&self, _: &str) -> Result<bool, Unavailable> {
        Err(Unavailable("no".into()))
    }
}

#[test]
fn a_password_that_stays_behind_is_said() {
    let s = Scratch::new("behind");
    let mut h = s.open();
    h.app.set_secret_store(Arc::new(KeepsAll(MemoryStore::new())));
    h.explore("one");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    h.settle();
    assert_eq!(s.read().connections.len(), 1);
    assert_eq!(said(&h, "the password is still in the OS keychain"), 1);
}
