//! A config file that another datarig changes while this one runs: what is kept, what is refused,
//! and what the user sees. Two apps on one file.

use crate::common::*;
use datarig_core::config::{Config, load};
use datarig_core::driver::DbEvent;
use datarig_core::profile::folder::FolderPath;
use datarig_core::secret::{MemoryStore, SecretStore, Stores, Unavailable};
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
    set(&mut b, "ui.yank_flash=off");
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
fn a_file_half_written_keeps_the_form_open_and_nothing_goes_missing_later() {
    let s = Scratch::new("half");
    s.edit("name = \"one\"", "name = \"one\"\nfolder = \"f\"");
    let mut h = s.open();
    let whole = s.text();
    std::fs::write(s.path(), "half = \"").unwrap();
    h.explore("two");
    h.keys("c");
    save_form(&mut h);
    assert!(h.form_open(), "to be saved in a moment");
    assert_eq!(h.app.profiles.len(), 2);
    assert!(flashed(&h).contains("Could not save config"), "{}", flashed(&h));
    std::fs::write(s.path(), whole).unwrap();
    save_form(&mut h);
    assert!(!h.form_open());
    assert_eq!(s.read().connections.len(), 3);
}

#[test]
fn a_change_that_is_not_saved_is_undone_and_stands_in_nobodys_way() {
    for (tag, broken) in [("half", "half = \""), ("empty", "")] {
        let s = Scratch::new(tag);
        s.edit("name = \"one\"", "name = \"one\"\nfolder = \"team\"");
        let mut h = s.open();
        let whole = s.text();
        std::fs::write(s.path(), broken).unwrap();
        // A copy, a rename, a folder.
        for (key, typed) in [("c", ""), ("e", "x")] {
            h.explore("two");
            h.keys(key);
            h.type_text(typed);
            let name = h.form().name.text().to_string();
            save_form(&mut h);
            assert!(h.form_open(), "{tag} {key}");
            assert_eq!(h.form().name.text(), name, "what was typed is still there");
            h.key(KeyCode::Esc);
            if h.form_open() {
                h.key(KeyCode::Char('y'));
            }
        }
        h.explore("two");
        h.keys("gg");
        h.keys("jj");
        assert_eq!(h.app.explorer.cursor(), &RowKind::Folder(FolderPath::parse("team").unwrap()));
        h.keys("R");
        h.type_text("s");
        h.key(KeyCode::Enter);
        assert!(flashed(&h).contains("Could not save config"), "{}", flashed(&h));
        assert_eq!(h.app.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        assert_eq!(h.app.profiles[0].folder.as_deref(), Some("team"));
        // The file is back, and `one` changed there: what is done here has nothing to do with it.
        std::fs::write(s.path(), whole.replacen("name = \"one\"", "name = \"one\"\ncolor = \"red\"", 1)).unwrap();
        h.explore("two");
        h.keys("c");
        save_form(&mut h);
        assert!(!h.form_open(), "{}", flashed(&h));
        let c = s.read();
        assert_eq!((c.connections.len(), h.app.profiles.len()), (3, 3));
        assert_eq!(c.connections[0].color.as_deref(), Some("red"));
    }
}

/// A config that is not to be written (kept by another tool, on a read-only file system) is no
/// reason not to work: as before, what is made holds for this run. It says so, nothing takes it back
/// later, and no password of it is left behind.
#[cfg(unix)]
#[test]
fn with_a_config_that_cannot_be_written_a_new_connection_holds_for_this_run() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("read-only");
    let real = s.0.join("store");
    std::fs::create_dir(&real).unwrap();
    s.edit("name = \"one\"", "name = \"one\"\nfolder = \"team\"");
    std::fs::rename(s.path(), real.join("config.toml")).unwrap();
    std::os::unix::fs::symlink("store/config.toml", s.path()).unwrap();
    let store = Arc::new(MemoryStore::new());
    let mut h = s.open_with(store.clone());
    let folder = |mode| std::fs::set_permissions(&real, std::fs::Permissions::from_mode(mode)).unwrap();
    let before = s.text();
    folder(0o500);
    if std::fs::write(real.join("probe"), "").is_ok() {
        return folder(0o700); // root
    }
    // Connecting works, and a setting holds.
    connect(&mut h, "two");
    assert!(h.app.conns.is_connected(h.app.profiles[1].id));
    set(&mut h, "theme=nord");
    assert_eq!(h.app.theme_name, "nord");
    h.explore("two");
    h.keys("c");
    h.app.overlays.form_mut().unwrap().password.set("secret");
    save_form(&mut h);
    h.settle();
    assert!(!h.form_open());
    assert!(flashed(&h).contains("what you entered for “two-copy” holds only until you quit"), "{}", flashed(&h));
    assert_eq!(said(&h, "what you entered for “two-copy” holds only until you quit"), 1);
    assert_eq!((h.app.profiles.len(), h.app.theme_name.as_str(), s.text()), (3, "nord", before));
    let account = h.account("two-copy");
    assert_eq!(store.get(&account).unwrap(), None);
    assert_eq!(h.app.secrets.session(&account), Some("secret"));
    connect(&mut h, "two-copy");
    // Nothing is deleted there, and that is said.
    h.explore("two");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    assert!(flashed(&h).contains("“two” was not deleted: the config file cannot be written"), "{}", flashed(&h));
    assert_eq!(h.app.profiles.len(), 3);
    // Another server for this run: its password is not kept for the one that the file has.
    let two = h.account("two");
    store.set(&two, "p2").unwrap();
    for (host, pw, kept) in [("elsewhere", "for elsewhere", "p2"), ("db", "new", "new")] {
        h.explore("two");
        h.keys("e");
        h.settle();
        let f = h.app.overlays.form_mut().unwrap();
        f.host.set(host);
        f.password.set(pw);
        save_form(&mut h);
        h.settle();
        assert!(!h.form_open(), "{}", flashed(&h));
        assert_eq!(h.app.profiles[1].host, host);
        assert_eq!(store.get(&two).unwrap().as_deref(), Some(kept), "{host}");
    }
    // The tool puts another file there, and a change here is refused for it: only that one goes.
    folder(0o700);
    s.edit("name = \"one\"", "name = \"one\"\ncolor = \"red\"");
    folder(0o500);
    h.explore("two");
    h.keys("gg");
    h.keys("jj");
    assert_eq!(h.app.explorer.cursor(), &RowKind::Folder(FolderPath::parse("team").unwrap()));
    h.keys("R");
    h.type_text("s");
    h.key(KeyCode::Enter);
    assert!(flashed(&h).contains("connection “one” was changed in the file"), "{}", flashed(&h));
    assert_eq!(h.app.profiles[0].folder.as_deref(), Some("team"));
    assert_eq!(h.app.profiles.len(), 3, "two-copy is still here");
    // Once it can be written, all of it is saved.
    folder(0o700);
    set(&mut h, "ui.yank_flash=off");
    assert_eq!((s.read().connections.len(), s.read().theme.as_str()), (3, "nord"));
}

/// A change that only holds for this run, of a connection that is changed elsewhere before the file
/// can be written: from then on it is in the way of every save, and each one says that it is this.
#[cfg(unix)]
#[test]
fn a_save_refused_for_an_earlier_change_names_that_one() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("earlier");
    let folder = |mode| std::fs::set_permissions(&s.0, std::fs::Permissions::from_mode(mode)).unwrap();
    let mut h = s.open();
    folder(0o500);
    if std::fs::write(s.0.join("probe"), "").is_ok() {
        return folder(0o700); // root
    }
    h.explore("two");
    h.keys("e");
    h.app.overlays.form_mut().unwrap().name.set("dos");
    save_form(&mut h);
    assert!(flashed(&h).contains("what you entered for “dos” holds only until you quit"), "{}", flashed(&h));
    // The password of another one is saved: the file does not change for it.
    h.explore("one");
    h.keys("e");
    h.settle();
    h.app.overlays.form_mut().unwrap().password.set("p1");
    save_form(&mut h);
    h.settle();
    assert_eq!(flashed(&h), "Saved one");
    assert_eq!(h.store.get(&h.account("one")).unwrap().as_deref(), Some("p1"));
    folder(0o700);
    s.edit("policy = \"prod\"", "policy = \"prod\"\ncolor = \"red\"");
    let before = s.text();
    let says = "earlier changes here (“dos”) were not saved";
    h.explore("one");
    h.keys("c");
    save_form(&mut h);
    assert!(h.form_open() && flashed(&h).contains(says), "{}", flashed(&h));
    h.key(KeyCode::Esc);
    set(&mut h, "theme=nord");
    assert!(flashed(&h).contains(says), "{}", flashed(&h));
    // Also when it is refused before its password is moved.
    h.explore("one");
    h.keys("e");
    h.settle();
    h.app.overlays.form_mut().unwrap().source = datarig_core::secret::SourceKind::File;
    save_form(&mut h);
    h.key(KeyCode::Char('y'));
    h.settle();
    assert!(h.form_open() && flashed(&h).contains(says), "{}", flashed(&h));
    assert_eq!(s.text(), before);
    assert_eq!(h.app.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["one", "dos"]);
}

/// What was changed there is not what the earlier change was of: the user never touched it.
#[cfg(unix)]
#[test]
fn an_earlier_change_is_named_and_not_what_is_in_its_way() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("earlier-env");
    let folder = |mode| std::fs::set_permissions(&s.0, std::fs::Permissions::from_mode(mode)).unwrap();
    let mut h = s.open();
    folder(0o500);
    if std::fs::write(s.0.join("probe"), "").is_ok() {
        return folder(0o700); // root
    }
    for name in ["fresh", "other"] {
        h.explore("two");
        h.keys("c");
        h.app.overlays.form_mut().unwrap().name.set(name);
        save_form(&mut h);
        assert!(!h.form_open(), "{}", flashed(&h));
    }
    folder(0o700);
    s.edit("read_only = true", "read_only = false");
    set(&mut h, "theme=nord");
    assert!(flashed(&h).contains("earlier changes here (“fresh”, “other”) were not saved"), "{}", flashed(&h));
}

/// A setting that was changed earlier too is named beside the connections, by its key and without its
/// value. What the refused save was for is not, nor what the file has that is not known here.
#[cfg(unix)]
#[test]
fn an_earlier_setting_is_named_beside_a_connection() {
    use std::os::unix::fs::PermissionsExt;
    for (tag, setting, unknown) in
        [("earlier-both", true, false), ("earlier-one", false, false), ("earlier-unknown", false, true)]
    {
        let s = Scratch::new(tag);
        s.edit("version = 2\n", "version = 2\n\n[secrets]\ndefault_source = \"keychain\"\n");
        if unknown {
            s.edit("[secrets]\n", "[secrets]\nvault = \"v\"\n");
        }
        let folder = |mode| std::fs::set_permissions(&s.0, std::fs::Permissions::from_mode(mode)).unwrap();
        let mut h = match unknown {
            true => {
                let mut cfg = datarig_core::config::part::read(&s.text()).unwrap().config;
                (cfg.path, cfg.exists) = (Some(s.path()), true);
                Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver()
            }
            false => s.open(),
        };
        folder(0o500);
        if std::fs::write(s.0.join("probe"), "").is_ok() {
            return folder(0o700); // root
        }
        h.explore("two");
        h.keys("c");
        h.app.overlays.form_mut().unwrap().name.set("fresh");
        save_form(&mut h);
        assert!(!h.form_open(), "{tag}: {}", flashed(&h));
        if setting {
            set(&mut h, "secrets.default_source=prompt");
        }
        folder(0o700);
        match setting {
            true => s.edit("default_source = \"keychain\"", "default_source = \"file\""),
            false => s.edit("read_only = true", "read_only = false"),
        }
        let before = s.text();
        let names = if setting { "“fresh”, “secrets.default_source”" } else { "“fresh”" };
        for change in ["theme=nord", "secrets.default_source=file"] {
            if setting && change != "theme=nord" {
                continue; // it is what the file has by now
            }
            set(&mut h, change);
            let says = format!("earlier changes here ({names}) were not saved");
            assert!(flashed(&h).contains(&says), "{tag}, {change}: {}", flashed(&h));
        }
        assert_eq!(s.text(), before, "{tag}");
    }
}

/// The steps of a break test: the environment's name is given to a looser one elsewhere, then a
/// connection is copied here. It would show as read-only and not be it after a restart.
#[test]
fn a_connection_is_not_saved_under_rules_that_are_not_the_ones_shown() {
    for (tag, there) in [
        ("swapped", "[policy.old]\nread_only = true\n\n[policy.prod]\ncolor = \"green\"\n"),
        ("loosened", "[policy.prod]\nread_only = false\n"),
        ("default", "[policy.prod]\nread_only = true\n\n[policy.default]\nread_only = true\n"),
    ] {
        let s = Scratch::new(tag);
        let mut h = s.open();
        s.edit("[policy.prod]\nread_only = true\n", there);
        let before = s.text();
        let (from, says) = match tag {
            "default" => ("one", "the default rules were changed in the file"),
            _ => ("two", "environment “prod” was changed in the file"),
        };
        h.explore(from);
        h.keys("c");
        save_form(&mut h);
        assert!(h.form_open() && flashed(&h).contains(says), "{tag}: {}", flashed(&h));
        h.key(KeyCode::Esc);
        h.explore(from);
        h.keys("e");
        h.type_text("x");
        save_form(&mut h);
        assert!(h.form_open() && flashed(&h).contains(says), "{tag}: {}", flashed(&h));
        assert_eq!(s.text(), before, "{tag}");
        assert_eq!(h.app.profiles.len(), 2);
    }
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
    assert_eq!(said(&h, "The password is still in the OS keychain"), 1);
}

/// The password typed here is for the server this window shows, not for the one that the file has now.
#[test]
fn a_password_alone_is_not_saved_for_a_connection_changed_or_deleted_there() {
    for (tag, to, says) in [
        ("moved", "host = \"other\"", "connection “one” was changed in the file"),
        ("gone", "", "“one” was deleted from the file"),
    ] {
        let s = Scratch::new(tag);
        let store = Arc::new(MemoryStore::new());
        let mut h = s.open_with(store.clone());
        let account = h.account("one");
        store.set(&account, "old").unwrap();
        if to.is_empty() {
            let text = s.text();
            let at = |n| text.match_indices("[[connections]]").nth(n).unwrap().0;
            std::fs::write(s.path(), format!("{}{}", &text[..at(0)], &text[at(1)..])).unwrap();
        } else {
            s.edit("host = \"db\"", to);
        }
        let before = s.text();
        h.explore("one");
        h.keys("e");
        h.settle();
        h.app.overlays.form_mut().unwrap().password.set("for the old server");
        save_form(&mut h);
        h.settle();
        assert!(h.form_open() && flashed(&h).contains(says), "{tag}: {}", flashed(&h));
        assert_eq!(store.get(&account).unwrap().as_deref(), Some("old"), "{tag}");
        assert_eq!(s.text(), before);
    }
}

#[test]
fn a_password_is_not_copied_to_a_new_place_that_a_conflict_refuses() {
    let s = Scratch::new("switch");
    let store = Arc::new(MemoryStore::new());
    let mut h = s.open_with(store.clone());
    let account = h.account("one");
    store.set(&account, "old").unwrap();
    s.edit("host = \"db\"", "host = \"other\"");
    let before = s.text();
    h.explore("one");
    h.keys("e");
    h.settle();
    h.app.overlays.form_mut().unwrap().source = datarig_core::secret::SourceKind::File;
    save_form(&mut h);
    h.key(KeyCode::Char('y'));
    h.settle();
    assert!(h.form_open(), "{}", flashed(&h));
    assert!(flashed(&h).contains("Nothing changed: connection “one” was changed in the file"), "{}", flashed(&h));
    assert_eq!(h.app.secrets.stores().file.get(&account).unwrap(), None);
    assert_eq!(store.get(&account).unwrap().as_deref(), Some("old"));
    assert_eq!(s.text(), before);
}

/// The prompt's password is stored once the connection works, but not for another server.
#[test]
fn a_password_typed_to_connect_is_not_stored_for_what_the_file_has_now() {
    for (tag, there) in [("as-shown", 0), ("elsewhere", 1), ("deleted", 2)] {
        let s = Scratch::new(tag);
        let store = Arc::new(MemoryStore::new());
        let mut h = s.open_with(store.clone());
        let account = h.account("one");
        h.explore("one");
        h.key(KeyCode::Enter);
        h.db(DbEvent::ConnectFailed { error: "password missing".into(), auth: true });
        assert!(h.prompt().expect("asked").save);
        h.seen();
        h.type_text("typed");
        h.key(KeyCode::Enter);
        match there {
            0 => {}
            1 => s.edit("host = \"db\"", "host = \"other\""),
            _ => {
                let text = s.text();
                let at = |n| text.match_indices("[[connections]]").nth(n).unwrap().0;
                std::fs::write(s.path(), format!("{}{}", &text[..at(0)], &text[at(1)..])).unwrap();
            }
        }
        h.db(DbEvent::Connected);
        h.settle();
        assert!(h.app.conns.is_connected(h.app.profiles[0].id), "{tag}");
        let stored = store.get(&account).unwrap();
        if there == 0 {
            assert_eq!(stored.as_deref(), Some("typed"));
            assert_eq!(said(&h, "Password kept only"), 0);
        } else {
            assert_eq!(stored, None, "{tag}");
            assert_eq!(h.app.secrets.session(&account), Some("typed"), "for this run");
            assert_eq!(
                said(&h, "Password kept only until you quit: “one” or its tunnel is not in the config file"),
                1,
                "{tag}"
            );
        }
    }
}

/// A store in which a password is read back just as another program changes the config file.
struct ChangesThere(MemoryStore, PathBuf, std::sync::atomic::AtomicBool);

impl SecretStore for ChangesThere {
    fn get(&self, account: &str) -> Result<Option<String>, Unavailable> {
        if self.2.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let text = std::fs::read_to_string(&self.1).unwrap();
            std::fs::write(&self.1, text.replacen("host = \"db\"", "host = \"other\"", 1)).unwrap();
        }
        self.0.get(account)
    }
    fn set(&self, account: &str, secret: &str) -> Result<(), Unavailable> {
        self.0.set(account, secret)
    }
    fn delete(&self, account: &str) -> Result<bool, Unavailable> {
        self.0.delete(account)
    }
}

#[test]
fn a_password_copied_as_the_file_changes_there_is_removed_again() {
    let s = Scratch::new("copied");
    let keychain = Arc::new(MemoryStore::new());
    let mut h = s.open_with(keychain.clone());
    let file = Arc::new(ChangesThere(MemoryStore::new(), s.path(), false.into()));
    h.app.set_secret_stores(Stores { file: file.clone(), ..Stores::with_keychain(keychain.clone()) });
    let account = h.account("one");
    keychain.set(&account, "old").unwrap();
    h.explore("one");
    h.keys("e");
    h.settle();
    h.app.overlays.form_mut().unwrap().source = datarig_core::secret::SourceKind::File;
    save_form(&mut h);
    file.2.store(true, std::sync::atomic::Ordering::SeqCst);
    h.key(KeyCode::Char('y'));
    h.settle();
    assert_eq!(s.read().connections[0].host, "other", "changed while it was copied");
    assert!(h.form_open(), "{}", flashed(&h));
    assert!(flashed(&h).contains("Nothing changed: connection “one” was changed in the file"), "{}", flashed(&h));
    assert_eq!(file.get(&account).unwrap(), None);
    assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("old"));
}

/// A store that is asked to keep a password just as another program changes the config file (once). It
/// keeps it, or refuses until the file is as before.
struct ChangesAtWrite {
    kept: Arc<MemoryStore>,
    path: PathBuf,
    refuses: bool,
    changed: std::sync::atomic::AtomicBool,
}

impl SecretStore for ChangesAtWrite {
    fn get(&self, account: &str) -> Result<Option<String>, Unavailable> {
        self.kept.get(account)
    }
    fn set(&self, account: &str, secret: &str) -> Result<(), Unavailable> {
        if !self.changed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let text = std::fs::read_to_string(&self.path).unwrap();
            std::fs::write(&self.path, text.replacen("host = \"db\"", "host = \"other\"", 1)).unwrap();
            if self.refuses {
                return Err(Unavailable("no".into()));
            }
        }
        self.kept.set(account, secret)
    }
    fn delete(&self, account: &str) -> Result<bool, Unavailable> {
        self.kept.delete(account)
    }
}

/// Connection "one" has a password in plain text, and gets a new one in its form. The new one is stored
/// (or not), and then the plain one cannot be taken out of the file (or replaced there).
#[test]
fn a_new_password_is_said_to_be_only_where_it_is() {
    use datarig_core::secret::SourceKind;
    for (source, refuses) in [
        (SourceKind::File, false),
        (SourceKind::File, true),
        (SourceKind::Keychain, false),
        (SourceKind::Keychain, true),
    ] {
        let tag = format!("plain-{source:?}-{refuses}");
        let s = Scratch::new(&tag);
        let named = if source == SourceKind::File { "password_source = \"file\"\n" } else { "" };
        s.edit("host = \"db\"", &format!("host = \"db\"\n{named}password = \"hunter-old\""));
        // Not launched, so the password is not moved out of the file.
        let mut h = Harness::with_config(&s.read(), Lang::En);
        let account = h.account("one");
        let kept = Arc::new(MemoryStore::new());
        let store =
            Arc::new(ChangesAtWrite { kept: kept.clone(), path: s.path(), refuses, changed: Default::default() });
        h.app.set_secret_stores(match source {
            SourceKind::File => Stores { file: store, ..Stores::with_keychain(Arc::new(MemoryStore::new())) },
            _ => Stores::with_keychain(store),
        });
        let edit = |h: &mut Harness| {
            h.explore("one");
            h.keys("e");
            h.settle();
        };
        edit(&mut h);
        h.app.overlays.form_mut().unwrap().password.set("hunter-new");
        save_form(&mut h);
        h.settle();
        let text = s.text();
        assert!(text.contains("host = \"other\"") && text.contains("hunter-old"), "{tag}: {text}");
        assert!(!text.contains("hunter-new"), "{tag}");
        let says = flashed(&h);
        assert!(!says.contains("hunter"), "{tag}: {says}");
        assert_eq!(kept.get(&account).unwrap().as_deref(), (!refuses).then_some("hunter-new"), "{tag}");
        let expected = match (refuses, source) {
            (true, _) => "The password of one is not saved, only kept until you quit",
            (_, SourceKind::File) => {
                "The new password of one is in the secrets file, but the config file still has one"
            }
            _ => "The new password of one is in the OS keychain, but the config file still has one",
        };
        assert!(says.contains(expected), "{tag}: {says}");
        // This run uses the one that was typed.
        assert_eq!(h.app.secrets.session(&account), Some("hunter-new"), "{tag}: {says}");
        // The next start would use the old one, as it says.
        if !refuses && source == SourceKind::Keychain {
            let copy = Scratch::new(&format!("{tag}-next"));
            std::fs::write(copy.path(), s.text()).unwrap();
            let mut next = copy.open_with(kept.clone());
            edit(&mut next);
            assert_eq!(next.app.overlays.form_mut().unwrap().password.text(), "hunter-old", "{tag}");
        }
        // Nobody is in the way any more: saved once more, only the new one is left, where it belongs.
        s.edit("host = \"other\"", "host = \"db\"");
        edit(&mut h);
        assert_eq!(h.app.overlays.form_mut().unwrap().password.text(), "hunter-new", "{tag}");
        save_form(&mut h);
        h.settle();
        assert!(!s.text().contains("hunter"), "{tag}: {}", s.text());
        assert_eq!(kept.get(&account).unwrap().as_deref(), Some("hunter-new"), "{tag}");
    }
}
