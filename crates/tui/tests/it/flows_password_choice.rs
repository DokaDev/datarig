//! Two passwords for one connection: one in the config file, another in its store. Once a login went through
//! with the one of the file, datarig asks which one stays. The store is a fake one in memory in every test here;
//! the real keychain is never touched.

use crate::common;

use common::*;
use datarig_core::config;
use datarig_core::driver::DbEvent;
use datarig_core::fault::{Fault, FaultKind, KeychainFault};
use datarig_core::profile::ConnectionConfig;
use datarig_core::secret::{MemoryStore, SecretStore, SourceKind, Stores, Unavailable};
use datarig_i18n::Lang;
use datarig_tui::app::Startup;
use datarig_tui::app::overlay::OverlayKind;
use ratatui::crossterm::event::KeyCode;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const ID: &str = "0d3c7f5a-1b2e-4c8d-9a6f-1234567890ab";
const FILE: &str = "pw-in-the-file";
const STORED: &str = "pw-in-the-store";

/// What the store does from now on.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Does {
    #[default]
    Works,
    /// Reads and writes fail: locked.
    Locked,
    /// Only writes do.
    TakesNothing,
    /// A write gets no answer: it may still be done.
    NoAnswerToWrites,
    /// A write goes through, and then it cannot be read.
    UnreadAfterWrite,
    /// It gives something else back than it was given.
    GivesAnother,
}

#[derive(Default)]
struct Store {
    inner: MemoryStore,
    does: Mutex<Does>,
    writes: Mutex<Vec<String>>,
}

impl Store {
    fn fails(f: KeychainFault) -> Unavailable {
        Unavailable(Fault::new(FaultKind::Keychain(f), "the store says no"))
    }
    fn set_does(&self, d: Does) {
        *self.does.lock().unwrap() = d;
    }
    fn has(&self) -> Option<String> {
        self.inner.get(&format!("profile:{ID}")).unwrap()
    }
    fn writes(&self) -> usize {
        self.writes.lock().unwrap().len()
    }
}

impl SecretStore for Store {
    fn get(&self, account: &str) -> Result<Option<String>, Unavailable> {
        match *self.does.lock().unwrap() {
            Does::Locked => Err(Self::fails(KeychainFault::Locked)),
            Does::UnreadAfterWrite if self.writes() > 0 => Err(Self::fails(KeychainFault::Failure)),
            Does::GivesAnother if self.writes() > 0 => Ok(Some("something else".into())),
            _ => self.inner.get(account),
        }
    }
    fn set(&self, account: &str, secret: &str) -> Result<(), Unavailable> {
        match *self.does.lock().unwrap() {
            Does::Locked | Does::TakesNothing => return Err(Self::fails(KeychainFault::Locked)),
            Does::NoAnswerToWrites => return Err(Self::fails(KeychainFault::NoAnswer)),
            _ => {}
        }
        self.writes.lock().unwrap().push(secret.to_string());
        self.inner.set(account, secret)
    }
    fn delete(&self, account: &str) -> Result<bool, Unavailable> {
        self.inner.delete(account)
    }
}

struct Case {
    h: Harness,
    store: Arc<Store>,
    path: PathBuf,
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.path.parent().unwrap());
    }
}

/// The config file, with a comment and an order of its own. `more` stands in the connection's table.
fn file(more: &str, password: &str) -> String {
    format!(
        "# mine\nversion = 2\nlast_used = \"{ID}\"\n\n[[connections]] # the shop\nname = \"shop\"\nid = \"{ID}\"\nhost = \"db.test\"\n\
         {password}user = \"app\" # not root\ndatabase = \"shop\"\ndriver = \"postgres\"\nport = 5432\n{more}\n[ui] # last\ntips = \"off\"\n"
    )
}

fn with_password() -> String {
    format!("password = \"{FILE}\"\n")
}

impl Case {
    /// Launched on the file with [`FILE`], while the store of `kind` has `stored`.
    fn new(tag: &str, more: &str, kind: SourceKind, stored: Option<&str>) -> Case {
        Self::in_language(Lang::En, tag, more, kind, stored)
    }

    fn in_language(lang: Lang, tag: &str, more: &str, kind: SourceKind, stored: Option<&str>) -> Case {
        let dir = std::env::temp_dir().join(format!("datarig-choice-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, file(more, &with_password())).unwrap();
        let store = Arc::new(Store::default());
        if let Some(pw) = stored {
            store.inner.set(&format!("profile:{ID}"), pw).unwrap();
        }
        let (cfg, err) = config::load(Some(path.clone()));
        assert!(err.is_none(), "{err:?}");
        let (mut app, clock) = new_app_with_clock(&cfg, lang);
        let mut stores = Stores::with_keychain(Arc::new(MemoryStore::new()));
        match kind {
            SourceKind::File => stores.file = store.clone(),
            _ => stores.keychain = store.clone(),
        }
        app.set_secret_stores(stores);
        app.launch(Startup::Normal);
        let driver = FakeDriver::default();
        let h =
            Harness { app, cancelled: driver.any_cancel.clone(), driver, store: Arc::new(MemoryStore::new()), clock }
                .with_fake_driver();
        Case { h, store, path }
    }

    fn differing(tag: &str) -> Case {
        Case::new(tag, "", SourceKind::Keychain, Some(STORED))
    }

    /// Connects; `asked`: the server asked for the password.
    fn connect(&mut self, asked: bool) {
        self.h.command("conn shop");
        if asked {
            self.h.meta_db("shop", DbEvent::PasswordAsked);
        }
        self.h.meta_db("shop", DbEvent::Connected);
        self.h.advance(std::time::Duration::from_secs(4));
        // A question that opens by itself takes keys a moment later.
        self.h.seen();
    }

    /// Connects under an open dialog, which stays.
    fn connect_behind(&mut self) {
        self.h.command("conn shop");
        self.h.command("help");
        assert!(self.h.overlay_kind().is_some_and(|k| k != OverlayKind::Confirm));
        self.h.meta_db("shop", DbEvent::PasswordAsked);
        self.h.meta_db("shop", DbEvent::Connected);
        self.h.advance(std::time::Duration::from_secs(4));
    }

    fn asks(&self) -> bool {
        self.h.overlay_kind() == Some(OverlayKind::Confirm)
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap()
    }

    /// The password is gone from the file, and nothing else is.
    fn taken_out(&self) -> bool {
        self.text() == file("", "")
    }

    /// What Messages say, which holds no password.
    fn said(&self) -> String {
        let all: Vec<String> = self.h.app.notices.iter().map(|n| n.render(&self.h.app.i18n).to_string()).collect();
        let all = all.join("\n");
        assert!(!all.contains(FILE) && !all.contains(STORED) && !all.contains("something else\""), "{all}");
        all
    }
}

#[test]
fn a_login_with_the_files_password_asks_which_one_stays() {
    let mut c = Case::differing("yes");
    assert!(c.said().contains("Another password is stored for shop"), "{}", c.said());
    assert!(!c.asks(), "not before a login went through");
    c.connect(true);
    assert!(c.asks());
    let screen = c.h.screen(120, 40);
    for text in ["Use this password from now on?", "shop connected with the password in the config file", "cannot be"] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(!screen.contains(FILE) && !screen.contains(STORED), "{screen}");
    assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some(STORED), 0), "nothing before the answer");
    assert_eq!(c.text(), file("", &with_password()));
    c.h.key(KeyCode::Char('y'));
    assert!(!c.asks());
    assert_eq!(c.store.has().as_deref(), Some(FILE));
    assert!(c.taken_out(), "{}", c.text());
    assert!(c.said().contains("The password of shop is in the OS keychain now"), "{}", c.said());
    // From now on the store's: nothing to ask any more.
    assert!(c.h.app.profiles[0].password.is_empty());
}

#[test]
fn the_secrets_file_is_a_store_like_the_keychain() {
    let more = "password_source = \"file\"";
    let mut c = Case::new("secrets-file", more, SourceKind::File, Some(STORED));
    c.connect(true);
    assert!(c.asks() && c.h.screen(120, 40).contains("ecrets file"));
    c.h.key(KeyCode::Char('y'));
    assert_eq!(c.store.has().as_deref(), Some(FILE));
    assert_eq!(c.text(), file(more, ""));
}

/// Anything but `y` changes nothing, and it is asked once while datarig runs; after the next start again.
#[test]
fn any_other_answer_keeps_both() {
    for key in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('n')] {
        let mut c = Case::differing("no");
        c.connect(true);
        assert!(c.asks());
        c.h.key(key);
        assert!(!c.asks());
        assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some(STORED), 0), "{key:?}");
        assert_eq!(c.text(), file("", &with_password()), "{key:?}");
        c.connect(true);
        assert!(!c.asks(), "{key:?}: once");
    }
    let mut c = Case::differing("no");
    c.connect(true);
    assert!(c.asks(), "a new start asks again");
}

#[test]
fn nothing_is_asked_when_it_is_not_known_that_the_password_is_right_or_another() {
    let mut c = Case::differing("trust");
    c.connect(false);
    assert!(!c.asks(), "the server asked for no password");

    for stored in [None, Some(FILE)] {
        let mut c = Case::new("same", "", SourceKind::Keychain, stored);
        c.connect(true);
        assert!(!c.asks(), "one password only");
    }

    let mut c = Case::differing("locked");
    c.store.set_does(Does::Locked);
    c.connect(true);
    assert!(!c.asks(), "the store cannot be read");

    for source in ["password_source = \"prompt\"", "password_source = \"env\"\npassword_env = \"ZZ_NOT_SET\""] {
        let mut c = Case::new("other-source", source, SourceKind::Keychain, Some(STORED));
        c.connect(true);
        assert!(!c.asks(), "{source}");
    }
}

/// The store's answer to `y`: the password leaves the file only when the store gave the same one back.
#[test]
fn a_store_that_fails_leaves_the_password_in_the_file() {
    for (does, has, said) in [
        (Does::Locked, STORED, "Nothing was changed for shop, both passwords are where they were"),
        (Does::TakesNothing, STORED, "Nothing was changed for shop, both passwords are where they were"),
        (Does::NoAnswerToWrites, STORED, "What the OS keychain has now is not confirmed"),
        (Does::UnreadAfterWrite, FILE, "What the OS keychain has now is not confirmed"),
        (Does::GivesAnother, FILE, "gave something else back, so what it has now is not known"),
    ] {
        let mut c = Case::differing("fails");
        c.connect(true);
        c.store.set_does(does);
        c.h.key(KeyCode::Char('y'));
        assert_eq!(c.text(), file("", &with_password()), "{does:?}");
        assert!(c.said().contains(said), "{does:?}: {}", c.said());
        assert_eq!(c.store.has().as_deref(), Some(has), "{does:?}");
        assert_eq!(c.h.app.profiles[0].password, FILE, "{does:?}: still the one it connects with");
    }
}

/// What others changed while the question was open stays as they made it.
#[test]
fn a_change_of_others_meanwhile_is_not_written_over() {
    let mut c = Case::differing("store-moved");
    c.connect(true);
    c.store.inner.set(&format!("profile:{ID}"), "a third one").unwrap();
    c.h.key(KeyCode::Char('y'));
    assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some("a third one"), 0));
    assert_eq!(c.text(), file("", &with_password()));
    assert!(c.said().contains("yet another password by now"), "{}", c.said());

    let mut c = Case::differing("file-moved");
    c.connect(true);
    let theirs = file("", "password = \"a fourth one\"\n");
    std::fs::write(&c.path, &theirs).unwrap();
    c.h.key(KeyCode::Char('y'));
    assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some(STORED), 0), "not for a file that says another");
    assert_eq!(c.text(), theirs);
    assert!(c.said().contains("Nothing was changed for shop"), "{}", c.said());
}

/// The store has it, and the file cannot be written: said so, and both have the same one.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_written_is_said() {
    use std::os::unix::fs::PermissionsExt;
    let mut c = Case::differing("read-only");
    c.connect(true);
    let dir = c.path.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    c.h.key(KeyCode::Char('y'));
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(c.store.has().as_deref(), Some(FILE));
    assert_eq!(c.text(), file("", &with_password()));
    assert!(c.said().contains("the config file still has one in plain text"), "{}", c.said());
}

/// The permissions of the file stay as they are.
#[cfg(unix)]
#[test]
fn the_files_permissions_stay() {
    use std::os::unix::fs::PermissionsExt;
    let mut c = Case::differing("mode");
    std::fs::set_permissions(&c.path, std::fs::Permissions::from_mode(0o640)).unwrap();
    c.connect(true);
    c.h.key(KeyCode::Char('y'));
    assert!(c.taken_out());
    assert_eq!(std::fs::metadata(&c.path).unwrap().permissions().mode() & 0o777, 0o640);
}

/// The question on a small screen: what goes for good can be read without scrolling.
#[test]
fn screens_of_the_question() {
    for lang in [Lang::En, Lang::Ko] {
        let mut c = Case::in_language(lang, "screens", "", SourceKind::Keychain, Some(STORED));
        c.connect(true);
        let tag = if lang == Lang::En { "en" } else { "ko" };
        for (w, hh) in [(80, 24), (120, 40)] {
            assert_screen!(format!("password_choice_{tag}_{w}x{hh}"), lang, c.h.draw(w, hh));
        }
    }
}

/// The connection takes over other settings with the same password: those never logged in, so the question is not
/// about them, neither when it waited for its turn nor when it is open. Their own login asks.
#[test]
fn only_the_login_that_was_proved_is_asked_about_and_stored() {
    type Change = fn(&mut ConnectionConfig);
    let changes: [(&str, Change); 5] = [
        ("host", |p| p.host = "other.test".into()),
        ("user", |p| p.user = "someone".into()),
        ("database", |p| p.database = "another".into()),
        ("tls", |p| p.sslmode = "disable".into()),
        ("source", |p| p.password_source = Some(SourceKind::File)),
    ];
    for (what, change) in changes {
        // While it connects: the login that goes through is the old one's.
        let mut c = Case::differing(&format!("connects-{what}"));
        c.h.command("conn shop");
        c.h.meta_db("shop", DbEvent::PasswordAsked);
        change(&mut c.h.app.profiles[0]);
        c.h.meta_db("shop", DbEvent::Connected);
        c.h.advance(std::time::Duration::from_secs(4));
        assert!(!c.asks(), "{what}: {}", c.h.screen(120, 40));
        assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some(STORED), 0), "{what}");

        // While it waits behind a dialog.
        let mut c = Case::differing(&format!("waits-{what}"));
        c.connect_behind();
        change(&mut c.h.app.profiles[0]);
        c.h.key(KeyCode::Esc);
        c.h.advance(std::time::Duration::from_secs(1));
        assert!(!c.asks(), "{what}: {}", c.h.screen(120, 40));
        assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some(STORED), 0), "{what}");

        // While it is open.
        let mut c = Case::differing(&format!("open-{what}"));
        c.connect(true);
        assert!(c.asks(), "{what}");
        change(&mut c.h.app.profiles[0]);
        c.h.key(KeyCode::Char('y'));
        assert_eq!((c.store.has().as_deref(), c.store.writes()), (Some(STORED), 0), "{what}");
        assert_eq!(c.text(), file("", &with_password()), "{what}");
        let said = c.h.status(160, 40);
        assert!(said.contains("has other settings or another password by now"), "{what}: {said}");
    }
    // Nothing moved: it comes once the dialog is closed.
    let mut c = Case::differing("waits");
    c.connect_behind();
    assert!(!c.asks());
    c.h.key(KeyCode::Esc);
    c.h.advance(std::time::Duration::from_secs(1));
    assert!(c.asks(), "{}", c.h.screen(120, 40));
}
