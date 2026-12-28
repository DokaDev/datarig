//! Per-profile password sources through the real `App` event path: the form's storage selector and its fields, the default preselection, connecting
//! and testing with each source, and changing a profile's source. No terminal, no database;
//! every store is in memory unless a test puts a secrets file in a temporary directory.

use crate::common;

use common::*;
use datarig_core::config::{self, Config, KeychainAccess};
use datarig_core::driver::{DbError, DbEvent, PingError};
use datarig_core::secret::{DefaultSource, MemoryStore, PasswordSource, SecretStore, SourceKind, Stores};
use datarig_i18n::Lang;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::profiles::{Field, FieldError};
use datarig_tui::app::{NodeState, PromptPurpose, Startup, TestState};
use ratatui::crossterm::event::KeyCode;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn temp_config(tag: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-sources-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("config.toml");
    std::fs::write(&p, body).unwrap();
    p
}

fn cleanup(path: &Path) {
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Launched with the three sample profiles, the first one (`local-pg`, where the explorer's
/// cursor starts) using `source`.
fn launched_with(source: PasswordSource) -> Harness {
    let mut cfg = sample_config(None);
    cfg.connections[0].set_source(source);
    Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal)
}

/// Move the form's focus to the storage selector.
fn to_selector(h: &mut Harness) {
    while h.form().focus != Field::Source {
        h.key(KeyCode::Tab);
    }
}

fn select(h: &mut Harness, kind: SourceKind) {
    to_selector(h);
    while h.form().source != kind {
        h.key(KeyCode::Right);
    }
}

fn env_with(pairs: &'static [(&'static str, &'static str)]) -> datarig_tui::app::EnvLookup {
    Arc::new(move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()))
}

// ── the form ──────────────────────────────────────────────────────────────────

#[test]
fn form_fields_follow_the_storage_selector() {
    let mut h = Harness::connected(Lang::En);
    h.command("conn.new");
    to_selector(&mut h);
    let shown = |h: &Harness| h.form().fields();
    assert_eq!(h.form().source, SourceKind::Keychain);
    assert!(shown(&h).contains(&Field::Password) && !shown(&h).contains(&Field::Command));
    h.key(KeyCode::Right);
    assert_eq!((h.form().source, shown(&h).contains(&Field::Password)), (SourceKind::File, true));
    h.key(KeyCode::Char(' ')); // Space cycles too
    assert_eq!(h.form().source, SourceKind::Command);
    assert!(shown(&h).contains(&Field::Command) && !shown(&h).contains(&Field::Password));
    h.key(KeyCode::Tab);
    assert_eq!(h.form().focus, Field::Command, "the field under the selector is the command");
    h.key(KeyCode::BackTab);
    h.key(KeyCode::Right);
    assert_eq!(h.form().source, SourceKind::Env);
    h.key(KeyCode::Tab);
    assert_eq!(h.form().focus, Field::Env);
    h.key(KeyCode::BackTab);
    h.key(KeyCode::Right);
    assert_eq!(h.form().source, SourceKind::Prompt);
    h.key(KeyCode::Tab);
    assert_eq!(h.form().focus, Field::Database, "prompt: nothing to enter");
    h.key(KeyCode::BackTab);
    h.key(KeyCode::Right);
    assert_eq!(h.form().source, SourceKind::Keychain, "wraps around");
    h.key(KeyCode::Left);
    assert_eq!(h.form().source, SourceKind::Prompt);
}

#[test]
fn command_and_env_fields_are_validated() {
    let mut h = Harness::connected(Lang::En);
    h.command("conn.new");
    h.type_text("prod");
    h.key(KeyCode::Tab);
    h.key(KeyCode::Tab);
    h.key(KeyCode::Tab);
    h.type_text("app");
    select(&mut h, SourceKind::Command);
    h.ctrl('s');
    let errors = |h: &Harness| h.form().errors(|_| false);
    assert!(errors(&h).contains(&(Field::Command, FieldError::Required)), "{:?}", errors(&h));
    assert!(h.form_open(), "not saved");
    h.key(KeyCode::Tab);
    h.type_text("pass show 'db/prod");
    assert!(errors(&h).contains(&(Field::Command, FieldError::CommandSyntax)));
    h.type_text("'");
    assert!(errors(&h).is_empty(), "{:?}", errors(&h));
    // Env: a bad name is an error at once, an empty one on save.
    h.key(KeyCode::BackTab);
    h.key(KeyCode::Right);
    h.key(KeyCode::Tab);
    h.type_text("DB-PW");
    assert!(errors(&h).contains(&(Field::Env, FieldError::EnvName)));
    assert!(h.screen(160, 45).contains("letters, digits and _ only"));
    h.ctrl('u');
    assert!(errors(&h).contains(&(Field::Env, FieldError::Required)));
    h.type_text("PROD_DB_PW");
    h.ctrl('s');
    assert!(!h.form_open(), "saved");
    let p = h.app.profiles.iter().find(|p| p.name == "prod").unwrap();
    assert_eq!(p.source(), PasswordSource::Env("PROD_DB_PW".into()));
    assert_eq!(p.password_command, None, "the command typed before is not kept");
}

#[test]
fn a_new_profile_starts_on_the_default_source() {
    // Keychain available, `auto`: the keychain.
    let mut h = Harness::launched(&sample_config(None), Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.keys("n");
    assert_eq!(h.form().source, SourceKind::Keychain);
    // No keychain, `auto` (or `keychain`): prompt; the keychain cannot be picked.
    for default in [DefaultSource::Auto, DefaultSource::Kind(SourceKind::Keychain)] {
        let cfg = Config { default_source: default, ..sample_config(None) };
        let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::unavailable("no dbus")), Startup::Normal);
        assert_eq!(h.app.secrets.unavailable.as_ref().map(|f| f.detail.as_str()), Some("no dbus"), "probed at launch");
        h.keys("n");
        assert_eq!(h.form().source, SourceKind::Prompt, "{default:?}");
        assert!(!h.form().keychain_ok);
        select(&mut h, SourceKind::Command);
        for _ in 0..5 {
            h.key(KeyCode::Right);
            assert_ne!(h.form().source, SourceKind::Keychain, "skipped");
        }
    }
    // An explicit default.
    let cfg = Config { default_source: DefaultSource::Kind(SourceKind::File), ..sample_config(None) };
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.keys("n");
    assert_eq!(h.form().source, SourceKind::File);
    // An existing profile keeps its own source.
    h.key(KeyCode::Esc);
    h.keys("e");
    assert_eq!(h.form().source, SourceKind::Keychain);
}

#[test]
fn set_default_source_is_saved_and_used() {
    let path = temp_config("default", "[[connections]]\nname = \"a\"\n");
    let (cfg, _) = config::load(Some(path.clone()));
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.command("set secrets.default_source=env");
    assert_eq!(h.app.default_source, DefaultSource::Kind(SourceKind::Env));
    assert!(h.cmdline().is_none(), "applied");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[secrets]\ndefault_source = \"env\""), "{text}");
    assert!(h.status(120, 24).contains("New profiles start with: environment variable"));
    h.keys("n");
    assert_eq!(h.form().source, SourceKind::Env);
    h.key(KeyCode::Esc);
    // The action does the same.
    h.command("secrets.default.auto");
    assert_eq!(h.app.default_source, DefaultSource::Auto);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("default_source") && !text.contains("[secrets]"), "back to the default: {text}");
    h.command("set secrets.default_source=vault");
    assert!(h.cmdline().is_some_and(|c| c.error.is_some()), "a bad value is an error");
    cleanup(&path);
}

/// `[secrets] macos_keychain_access`: turning the `security` tool on asks first (`Enter`
/// cancels, `y` turns it on), takes effect on the keychain store at once (no restart) and is
/// saved; turning it off again says what that means. From `:set` and the settings screen alike.
#[test]
fn keychain_access_through_security_asks_first_and_applies_at_once() {
    // Up to date: no launch-time migration writes next to it after the test.
    let path = temp_config("keychain-access", "version = 2\n");
    let (cfg, _) = config::load(Some(path.clone()));
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let switch = h.app.secrets.stores().access.clone();
    assert_eq!(switch.get(), KeychainAccess::Direct);
    h.command("set secrets.macos_keychain_access=security_tool");
    let screen = h.screen(120, 30);
    assert!(screen.contains("Keychain access through security"), "{screen}");
    assert!(screen.contains("Passwords will go through /usr/bin/security: any program"), "{screen}");
    assert!(screen.contains("y turn on"), "{screen}");
    // `Enter` cancels: nothing changes, nothing is saved.
    h.key(KeyCode::Enter);
    assert!(h.app.overlays.confirm().is_none());
    assert_eq!((h.app.prefs.keychain_access, switch.get()), (KeychainAccess::Direct, KeychainAccess::Direct));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("macos_keychain_access"));
    h.command("set secrets.macos_keychain_access=security_tool");
    h.keys("y");
    assert_eq!(h.app.prefs.keychain_access, KeychainAccess::SecurityTool);
    assert_eq!(switch.get(), KeychainAccess::SecurityTool, "the store uses it from the next call on");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[secrets]\nmacos_keychain_access = \"security_tool\""), "{text}");
    assert!(h.status(160, 24).contains("Passwords now go through /usr/bin/security"), "{}", h.status(160, 24));
    // Set again: already on, nothing to ask.
    h.command("set secrets.macos_keychain_access=security_tool");
    assert!(h.app.overlays.confirm().is_none());
    // Back to direct: no question; items saved meanwhile may ask once.
    h.command("set secrets.macos_keychain_access=direct");
    assert!(h.app.overlays.confirm().is_none());
    assert_eq!((h.app.prefs.keychain_access, switch.get()), (KeychainAccess::Direct, KeychainAccess::Direct));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("macos_keychain_access"));
    assert!(h.status(200, 24).contains("saved meanwhile trust only /usr/bin/security"), "{}", h.status(200, 24));
    // The settings screen: its last row, `l` asks the same question.
    h.command("settings");
    h.keys("k");
    h.keys("l");
    assert!(h.app.overlays.confirm().is_some(), "asked first");
    h.keys("y");
    assert_eq!(switch.get(), KeychainAccess::SecurityTool);
    // The tests' keychain is in memory whatever the setting: passwords still save there.
    h.app.secrets.save("profile:x", "pw").unwrap();
    assert_eq!(h.app.secrets.stores().keychain.get("profile:x").unwrap().as_deref(), Some("pw"));
    cleanup(&path);
}

// ── connecting and testing ────────────────────────────────────────────────────

#[test]
fn connect_with_stored_sources() {
    // Keychain.
    let mut h = launched_with(PasswordSource::Keychain);
    h.app.secrets.stores().keychain.set(&h.account("local-pg"), "kc").unwrap();
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().unwrap().had_password);
    // File (the in-memory secrets file of the harness).
    let mut h = launched_with(PasswordSource::File);
    h.key(KeyCode::Enter);
    assert!(!h.app.conns.attempt().unwrap().had_password, "nothing stored yet");
    h.db(DbEvent::ConnectFailed { error: "password authentication failed".into(), auth: true });
    let p = h.prompt().expect("the prompt opens");
    assert_eq!(p.save_to, Some(SourceKind::File), "saves to the secrets file");
    assert!(h.screen(80, 24).contains("Save to the secrets file"));
    h.seen();
    h.type_text("fi");
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().unwrap().had_password);
    h.db(DbEvent::Connected);
    let account = h.account("local-pg");
    assert_eq!(h.app.secrets.stores().file.get(&account).unwrap().as_deref(), Some("fi"));
    assert_eq!(h.app.secrets.stores().keychain.get(&account).unwrap(), None, "not the keychain");
}

#[test]
fn connect_with_env_and_its_errors() {
    let mut h = launched_with(PasswordSource::Env("PROD_DB_PW".into()));
    h.app.set_env_lookup(env_with(&[("PROD_DB_PW", "from-env")]));
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().unwrap().had_password);
    // Read at connect time: a missing variable fails before the server is asked.
    let mut h = launched_with(PasswordSource::Env("PROD_DB_PW".into()));
    h.app.set_env_lookup(env_with(&[]));
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().is_none() && h.prompt().is_none());
    assert_eq!(h.node_error("local-pg").as_deref(), Some("Environment variable PROD_DB_PW is not set"));
    assert!(h.screen(160, 45).contains("Environment variable PROD_DB_PW is not set"));
    // A wrong password from the environment does not open the prompt (fix it at the source).
    let mut h = launched_with(PasswordSource::Env("PROD_DB_PW".into()));
    h.app.set_env_lookup(env_with(&[("PROD_DB_PW", "wrong")]));
    h.key(KeyCode::Enter);
    h.db(DbEvent::ConnectFailed { error: "password authentication failed".into(), auth: true });
    assert!(h.prompt().is_none());
    assert!(h.node_error("local-pg").is_some_and(|e| e.contains("password authentication failed")));
}

#[cfg(unix)]
#[test]
fn connect_with_a_command_and_its_errors() {
    let mut h = launched_with(PasswordSource::Command("printf 'from-cmd\\n'".into()));
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().unwrap().had_password);
    let mut h =
        launched_with(PasswordSource::Command("sh -c 'printf secret-out; echo \"item not found\" >&2; exit 4'".into()));
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().is_none() && h.prompt().is_none());
    let error = h.node_error("local-pg").unwrap_or_default();
    assert_eq!(error, "Password command failed (exit 4): item not found");
    let screen = h.screen(160, 45);
    assert!(screen.contains("Password command failed (exit 4): item not found"), "{screen}");
    assert!(!screen.contains("secret-out"), "stdout is never shown");
    let mut h = launched_with(PasswordSource::Command("datarig-no-such-tool read".into()));
    h.key(KeyCode::Enter);
    assert!(h.node_error("local-pg").is_some_and(|e| e.contains("Password command: cannot run datarig-no-such-tool")));
}

#[test]
fn a_prompt_profile_asks_on_every_connect() {
    let mut h = launched_with(PasswordSource::Prompt);
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().is_none(), "asks first");
    let p = h.prompt().expect("the prompt opens before connecting");
    assert_eq!((p.save_to, p.save), (None, false), "no checkbox");
    let screen = h.screen(80, 24);
    assert!(!screen.contains("[x]") && !screen.contains("[ ]"), "{screen}");
    assert!(screen.contains("Asked on every connect, never saved"), "{screen}");
    h.type_text("typed");
    h.key(KeyCode::Tab); // no checkbox to focus
    assert!(!h.prompt().unwrap().save_focus);
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().unwrap().had_password);
    // Wrong: asked again.
    h.db(DbEvent::ConnectFailed { error: "password authentication failed".into(), auth: true });
    assert!(h.prompt().is_some_and(|p| p.save_to.is_none()));
    h.seen();
    h.type_text("right");
    h.key(KeyCode::Enter);
    h.db(DbEvent::Connected);
    let account = h.account("local-pg");
    let stores = h.app.secrets.stores();
    assert_eq!(stores.keychain.get(&account).unwrap(), None, "never stored");
    assert_eq!(stores.file.get(&account).unwrap(), None);
    assert_eq!(h.app.secrets.session(&account), None);
    // The next connect asks again.
    h.keys("x");
    h.key(KeyCode::Enter);
    assert!(h.prompt().is_some() && h.app.conns.attempt().is_none());
    // Also after a cancelled attempt: the typed password served that attempt only.
    h.type_text("once");
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().is_some());
    h.key(KeyCode::Esc);
    assert!(h.app.conns.attempt().is_none());
    h.key(KeyCode::Enter);
    assert!(h.prompt().is_some() && h.app.conns.attempt().is_none(), "asked again");
}

/// `Esc` in the password prompt cancels the attempt cleanly: the node is back to "not
/// connected" (no spinner, no error line) and the status bar says the connection was cancelled
/// instead of still "Connecting…". Both ways the prompt opens: a `prompt` profile, and a
/// keychain profile without a saved password that the server turned down.
#[test]
fn esc_in_the_password_prompt_cancels_the_connection() {
    let mut h = launched_with(PasswordSource::Prompt);
    let id = h.app.profiles[0].id;
    h.key(KeyCode::Enter);
    assert!(h.prompt().is_some());
    assert!(h.status(120, 30).contains("Connecting to local-pg"), "{}", h.status(120, 30));
    h.key(KeyCode::Esc);
    assert!(h.prompt().is_none());
    assert_eq!(h.app.conns.state(id), NodeState::Disconnected);
    let status = h.status(120, 30);
    assert!(status.contains("Connection to local-pg cancelled") && !status.contains("Connecting"), "{status}");
    assert!(h.rows().iter().all(|r| r.trim() != "!"), "no error line: {:?}", h.rows());

    let mut h = launched_with(PasswordSource::Keychain);
    let id = h.app.profiles[0].id;
    h.key(KeyCode::Enter);
    assert_eq!(h.connecting(), Some(("local-pg".into(), false)));
    h.db(DbEvent::ConnectFailed { error: "fe_sendauth: no password supplied".into(), auth: true });
    assert!(h.prompt().is_some(), "no saved password: asked");
    let old = h.app.conns.get(id).unwrap().generation;
    h.seen();
    h.key(KeyCode::Esc);
    assert_eq!(h.app.conns.state(id), NodeState::Disconnected, "○, not ✕ or a spinner");
    assert!(h.node_error("local-pg").is_none());
    let status = h.status(120, 30);
    assert!(status.contains("Connection to local-pg cancelled"), "{status}");
    // A late answer of the cancelled attempt changes nothing.
    let target = datarig_tui::app::EventTarget::Meta(id);
    h.app.on_app_event(datarig_tui::app::AppEvent::Db { target, generation: old, ev: DbEvent::Connected });
    assert_eq!(h.app.conns.state(id), NodeState::Disconnected);
}

#[test]
fn test_connection_goes_through_the_source() {
    let mut h = launched_with(PasswordSource::Env("PROD_DB_PW".into()));
    h.app.set_env_lookup(env_with(&[]));
    h.keys("t");
    let state = h.app.conn_test.as_ref().map(|t| t.state.clone());
    assert!(matches!(state, Some(TestState::Source(_))), "{state:?}");
    assert!(h.screen(80, 24).contains("Environment variable PROD_DB_PW is not set"));
    h.app.set_env_lookup(env_with(&[("PROD_DB_PW", "x")]));
    h.keys("t");
    assert_eq!(h.app.conn_test.as_ref().map(|t| t.state.clone()), Some(TestState::Running));
    // A prompt profile asks first, then tests; nothing is saved.
    let mut h = launched_with(PasswordSource::Prompt);
    h.keys("t");
    assert!(matches!(h.prompt().map(|p| &p.purpose), Some(PromptPurpose::Test(_))));
    assert!(h.screen(80, 24).contains("Enter test · Esc cancel"));
    h.type_text("pw");
    h.key(KeyCode::Enter);
    assert!(h.prompt().is_none());
    assert_eq!(h.app.conn_test.as_ref().map(|t| t.state.clone()), Some(TestState::Running));
    assert!(h.app.conns.attempt().is_none(), "a test, not a connection");
    // From the form: the source being edited.
    let mut h = launched_with(PasswordSource::Keychain);
    h.keys("e");
    select(&mut h, SourceKind::Env);
    h.key(KeyCode::Tab);
    h.type_text("NOT_SET_ANYWHERE");
    h.app.set_env_lookup(env_with(&[]));
    h.ctrl('t');
    assert!(matches!(h.app.conn_test.as_ref().map(|t| &t.state), Some(TestState::Source(_))));
}

#[test]
fn test_connection_prompt_note_follows_the_source() {
    // Keychain (nothing saved yet): test does not save, and does not claim "every connect".
    let mut h = launched_with(PasswordSource::Keychain);
    h.keys("t");
    h.ping(Err(PingError::Failed(DbError::PasswordNeeded)));
    let p = h.prompt().expect("the prompt opens for the test");
    assert_eq!((p.save_to, p.save), (None, false), "no save checkbox during test");
    let screen = h.screen(80, 24);
    assert!(screen.contains("Used for this test only, not saved"), "{screen}");
    assert!(!screen.contains("Asked on every connect, never saved"), "{screen}");
    // File (nothing saved yet): same note.
    let mut h = launched_with(PasswordSource::File);
    h.keys("t");
    h.ping(Err(PingError::Failed(DbError::PasswordNeeded)));
    let p = h.prompt().expect("the prompt opens for the test");
    assert_eq!((p.save_to, p.save), (None, false), "no save checkbox during test");
    let screen = h.screen(80, 24);
    assert!(screen.contains("Used for this test only, not saved"), "{screen}");
    assert!(!screen.contains("Asked on every connect, never saved"), "{screen}");
    // Prompt-only profile: keeps the prompt-source note.
    let mut h = launched_with(PasswordSource::Prompt);
    h.keys("t");
    let p = h.prompt().expect("the prompt opens for the test");
    assert_eq!((p.save_to, p.save), (None, false), "no save checkbox during test");
    let screen = h.screen(80, 24);
    assert!(screen.contains("Asked on every connect, never saved"), "{screen}");
}

#[test]
fn test_connection_keychain_failure_shows_test_only_message() {
    use datarig_core::fault::{Fault, FaultKind, KeychainFault};

    let mut h = launched_with(PasswordSource::Keychain);
    h.app.set_env_lookup(env_with(&[]));
    assert!(h.app.keychain_ok());

    let locked = Fault::new(FaultKind::Keychain(KeychainFault::NoAnswer), "no answer");
    h.app.set_secret_store(Arc::new(MemoryStore::failing(locked)));

    h.keys("t");

    let p = h.prompt().expect("the prompt opens for the test");
    assert_eq!((p.save_to, p.save), (None, false), "no save checkbox during test");

    let screen = h.screen(80, 24);
    let text = screen.replace('│', "").split_whitespace().collect::<Vec<_>>().join(" ");

    assert!(text.contains("Enter the password (used for this test only)"), "{screen}");
    assert!(!text.contains("(kept for this session)"), "{screen}");

    let mut h = launched_with(PasswordSource::Keychain);
    h.app.set_env_lookup(env_with(&[]));
    assert!(h.app.keychain_ok());

    let locked = Fault::new(FaultKind::Keychain(KeychainFault::Locked), "Locked");
    h.app.set_secret_store(Arc::new(MemoryStore::failing(locked)));

    h.keys("t");

    let p = h.prompt().expect("the prompt opens for the test");
    assert_eq!((p.save_to, p.save), (None, false), "no save checkbox during test");

    let screen = h.screen(80, 24);
    let text = screen.replace('│', "").split_whitespace().collect::<Vec<_>>().join(" ");

    assert!(text.contains("Enter the password (used for this test only)"), "{screen}");
    assert!(!text.contains("(kept for this session)"), "{screen}");
}

#[cfg(unix)]
#[test]
fn an_insecure_secrets_file_is_refused_with_the_fix() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_config("insecure", "");
    let file = path.with_file_name("secrets.toml");
    let store = datarig_core::secret::FileStore::new(file.clone());
    let mut h = launched_with(PasswordSource::File);
    store.set(&h.account("local-pg"), "fi").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    h.app.set_secret_stores(Stores {
        keychain: Arc::new(MemoryStore::new()),
        file: Arc::new(store),
        file_path: Some(file.clone()),
        access: Default::default(),
        os_keychain: false,
    });
    h.key(KeyCode::Enter);
    assert!(h.app.conns.attempt().is_none());
    let notice = h.node_error("local-pg").unwrap_or_default();
    assert!(notice.contains("mode 644") && notice.contains(&format!("chmod 600 {}", file.display())), "{notice}");
    // The form cannot load it either, and saving the form keeps it.
    h.keys("e");
    assert!(h.form().password_unread);
    h.ctrl('s');
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let back = datarig_core::secret::FileStore::new(file.clone());
    assert_eq!(back.get(&h.account("local-pg")).unwrap().as_deref(), Some("fi"), "not removed");
    cleanup(&path);
}

// ── changing the source of a profile ───────────────────────────────────────────

const ONE: &str = "# mine\n[[connections]]\nname = \"db\"\nhost = \"h\"\nuser = \"u\"\n";

#[test]
fn changing_the_source_asks_then_moves_the_password() {
    let path = temp_config("move", ONE);
    let (cfg, _) = config::load(Some(path.clone()));
    let store = Arc::new(MemoryStore::new());
    let mut h = Harness::launched(&cfg, Lang::En, store.clone(), Startup::Normal);
    let account = h.account("db");
    store.set(&account, "pw").unwrap();
    h.keys("e");
    select(&mut h, SourceKind::File);
    h.ctrl('s');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    assert!(h.screen(80, 24).contains("Move the saved password of “db” from the OS"));
    // No: nothing changes, the form stays.
    h.key(KeyCode::Char('n'));
    assert!(h.form_open());
    assert_eq!(store.get(&account).unwrap().as_deref(), Some("pw"));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("password_source"));
    // Yes: written to the file, checked, saved, then removed from the keychain.
    h.ctrl('s');
    h.key(KeyCode::Char('y'));
    assert!(!h.form_open());
    let file = h.app.secrets.stores().file.clone();
    assert_eq!(file.get(&account).unwrap().as_deref(), Some("pw"));
    assert_eq!(store.get(&account).unwrap(), None);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# mine") && text.contains("password_source = \"file\""), "{text}");
    assert!(h.status(120, 24).contains("Moved the password of db to the secrets file"));
    // To a source that stores nothing: removed from the file after the confirmation.
    h.keys("e");
    select(&mut h, SourceKind::Env);
    h.key(KeyCode::Tab);
    h.type_text("DB_PW");
    h.ctrl('s');
    let screen = h.screen(80, 24);
    assert!(screen.contains("Switch “db” to the environment variable?"), "{screen}");
    assert!(screen.contains("removed from the secrets file."), "{screen}");
    // Enter keeps the stored password: nothing changes, the form stays.
    h.key(KeyCode::Enter);
    assert!(h.form_open());
    assert_eq!(file.get(&account).unwrap().as_deref(), Some("pw"));
    h.ctrl('s');
    h.key(KeyCode::Char('y'));
    assert_eq!(file.get(&account).unwrap(), None);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("password_source = \"env\"\npassword_env = \"DB_PW\""), "{text}");
    // From a source that stores nothing: no question; a typed password goes to the new store.
    h.keys("e");
    select(&mut h, SourceKind::Keychain);
    h.key(KeyCode::Tab);
    h.type_text("new");
    h.ctrl('s');
    assert!(!h.form_open(), "saved without asking");
    assert_eq!(store.get(&account).unwrap().as_deref(), Some("new"));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("password_"));
    cleanup(&path);
}

#[test]
fn a_failed_source_change_keeps_everything() {
    let path = temp_config("movefail", ONE);
    let (cfg, _) = config::load(Some(path.clone()));
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let keychain: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let account = h.account("db");
    keychain.set(&account, "pw").unwrap();
    h.app.set_secret_stores(Stores {
        keychain: keychain.clone(),
        file: Arc::new(MemoryStore::failing(datarig_core::fault::Fault::new(
            datarig_core::fault::FaultKind::Io(std::io::ErrorKind::StorageFull),
            "No space left on device (os error 28)",
        ))),
        file_path: None,
        access: Default::default(),
        os_keychain: false,
    });
    h.keys("e");
    select(&mut h, SourceKind::File);
    h.ctrl('s');
    h.key(KeyCode::Char('y'));
    assert!(h.form_open(), "the form stays open");
    assert!(h.status(120, 24).contains("Nothing changed: Secrets file: the disk is full"));
    assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("pw"), "not removed");
    assert_eq!(h.app.profiles[0].source(), PasswordSource::Keychain);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("password_source"));
    // The config cannot be saved: the profile keeps its old source, and no copy stays in the new one.
    h.key(KeyCode::Esc);
    h.app.set_secret_stores(Stores::with_keychain(keychain.clone()));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(path.join("blocked")).unwrap();
    h.keys("e");
    select(&mut h, SourceKind::File);
    h.ctrl('s');
    h.key(KeyCode::Char('y'));
    assert!(h.status(160, 24).contains("Nothing changed:"));
    assert_eq!(h.app.secrets.stores().file.get(&account).unwrap(), None);
    assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("pw"));
    assert_eq!(h.app.profiles[0].source(), PasswordSource::Keychain);
    cleanup(&path);
}

/// Another datarig writes into the folder of the secrets file for too long: the password stays where it
/// is, and that nothing was saved is said. The next try saves it.
#[cfg(unix)]
#[test]
fn a_password_is_not_lost_when_the_secrets_file_is_locked() {
    let path = temp_config("locked", ONE);
    let (cfg, _) = config::load(Some(path.clone()));
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let keychain: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let file = Arc::new(datarig_core::secret::FileStore::new(datarig_core::secret::FileStore::next_to(&path)));
    let account = h.account("db");
    keychain.set(&account, "pw").unwrap();
    h.app.set_secret_stores(Stores { file: file.clone(), ..Stores::with_keychain(keychain.clone()) });
    let folder = std::fs::File::open(path.parent().unwrap()).unwrap();
    folder.lock().unwrap();
    h.keys("e");
    select(&mut h, SourceKind::File);
    h.ctrl('s');
    h.key(KeyCode::Char('y'));
    assert!(h.form_open(), "the form stays open");
    let said = "Nothing changed: Secrets file: another program is writing to the file; nothing was saved, try again";
    assert!(h.status(160, 24).contains(said), "{}", h.status(160, 24));
    assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("pw"), "not removed");
    assert_eq!(h.app.profiles[0].source(), PasswordSource::Keychain);
    drop(folder);
    h.ctrl('s');
    h.key(KeyCode::Char('y'));
    assert!(!h.form_open(), "{}", h.status(160, 24));
    assert_eq!((file.get(&account).unwrap().as_deref(), keychain.get(&account).unwrap()), (Some("pw"), None));
    cleanup(&path);
}

#[test]
fn deleting_a_profile_removes_its_stored_password() {
    let mut cfg = sample_config(None);
    cfg.connections[1].set_source(PasswordSource::File);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let account = h.account("分析-replica");
    h.app.secrets.stores().file.set(&account, "fi").unwrap();
    h.app.secrets.stores().keychain.set(&account, "other").unwrap();
    h.explore("分析-replica");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    assert!(h.app.profiles.iter().all(|p| p.name != "分析-replica"));
    assert_eq!(h.app.secrets.stores().file.get(&account).unwrap(), None);
    assert_eq!(
        h.app.secrets.stores().keychain.get(&account).unwrap().as_deref(),
        Some("other"),
        "only the profile's own store"
    );
}

/// The SSH tunnel's secret goes with its profile, from its own store (it may
/// be another than the database password's).
#[test]
fn deleting_a_profile_removes_its_tunnels_secret_too() {
    use datarig_core::profile::ssh::SshSettings;
    let mut cfg = sample_config(None);
    let mut ssh = SshSettings { enabled: true, host: "b".into(), user: "u".into(), ..SshSettings::default() };
    ssh.set_source(PasswordSource::File);
    cfg.connections[1].ssh = Some(ssh);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let id = h.app.profiles.iter().find(|p| p.name == "分析-replica").unwrap().id;
    let (db, tunnel) = (id.account(), SshSettings::account(id));
    h.app.secrets.stores().keychain.set(&db, "db-pw").unwrap();
    h.app.secrets.stores().file.set(&tunnel, "passphrase").unwrap();
    h.app.secrets.stores().keychain.set(&tunnel, "not its store").unwrap();
    h.explore("分析-replica");
    h.keys("d");
    h.key(KeyCode::Char('y'));
    assert!(h.app.profiles.iter().all(|p| p.id != id));
    assert_eq!(h.app.secrets.stores().keychain.get(&db).unwrap(), None);
    assert_eq!(h.app.secrets.stores().file.get(&tunnel).unwrap(), None);
    assert_eq!(h.app.secrets.stores().keychain.get(&tunnel).unwrap().as_deref(), Some("not its store"));
}

/// While the keychain does not work, the storage lists (the password's and the bastion
/// secret's) list it struck through with why, and picking it changes nothing: the list stays.
#[test]
fn the_storage_lists_refuse_the_keychain_while_it_does_not_work() {
    use datarig_tui::app::profiles::SshChoice;
    let mut h = Harness::connected(Lang::En);
    h.app.secrets.unavailable = Some(datarig_core::fault::Fault::new(
        datarig_core::fault::FaultKind::Keychain(datarig_core::fault::KeychainFault::NoStore),
        "no secret service",
    ));
    h.command("conn.new");
    to_selector(&mut h);
    let source = h.form().source;
    assert_ne!(source, SourceKind::Keychain);
    h.key(KeyCode::Enter);
    let screen = h.screen(100, 30);
    let row = screen.lines().find(|l| l.contains("Keychain ")).expect("listed");
    assert!(row.contains("the keychain does not work here"), "{screen}");
    h.type_text("keychain");
    h.key(KeyCode::Enter);
    assert_eq!((h.overlay_kind(), h.form().source), (Some(OverlayKind::Picker), source), "the list stays");
    h.key(KeyCode::Esc);
    // The bastion secret's storage, in a tunnel of the profile's own.
    h.ctrl('n');
    h.key(KeyCode::Enter);
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    assert_eq!(h.form().ssh_choice(), SshChoice::Inline);
    while h.form().focus != Field::SshSource {
        h.key(KeyCode::Tab);
    }
    let ssh_source = h.form().ssh_source;
    h.key(KeyCode::Enter);
    assert!(h.screen(100, 30).contains("the keychain does not work here"));
    h.type_text("keychain");
    h.key(KeyCode::Enter);
    assert_eq!((h.overlay_kind(), h.form().ssh_source), (Some(OverlayKind::Picker), ssh_source));
    // Another one is picked.
    h.key(KeyCode::Esc);
    h.key(KeyCode::Enter);
    h.type_text("env");
    h.key(KeyCode::Enter);
    assert_eq!((h.overlay_kind(), h.form().ssh_source), (Some(OverlayKind::ProfileForm), SourceKind::Env));
}

/// The sample profiles and a saved tunnel preset (so tunnels can be made), new profiles
/// starting on `default`.
fn with_a_preset(default: DefaultSource) -> Config {
    use datarig_core::profile::ssh::SshSettings;
    use datarig_core::profile::tunnel::TunnelPreset;
    let office = SshSettings { enabled: true, host: "bastion".into(), user: "ops".into(), ..Default::default() };
    Config { default_source: default, tunnels: vec![TunnelPreset::new("office", office)], ..sample_config(None) }
}

/// The bastion secret's storage of a tunnel of the profile's own starts where a new profile's
/// password would (never on a keychain that does not work); a saved one stays.
#[test]
fn an_own_tunnel_starts_its_secret_on_the_default_source() {
    use datarig_tui::app::profiles::SshChoice;
    for default in [DefaultSource::Auto, DefaultSource::Kind(SourceKind::Keychain)] {
        let cfg = with_a_preset(default);
        let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::unavailable("no dbus")), Startup::Normal);
        // A new profile.
        h.keys("n");
        h.app.overlays.form_mut().unwrap().set_ssh_choice(SshChoice::Inline);
        assert_eq!(h.form().ssh_source, SourceKind::Prompt, "new profile, {default:?}");
        h.key(KeyCode::Esc);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "asked first");
        h.key(KeyCode::Char('y'));
        // A profile without a tunnel of its own.
        h.keys("e");
        h.app.overlays.form_mut().unwrap().set_ssh_choice(SshChoice::Inline);
        assert_eq!(h.form().ssh_source, SourceKind::Prompt, "existing profile, {default:?}");
        h.key(KeyCode::Esc);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "asked first");
        h.key(KeyCode::Char('y'));
        // A new tunnel preset.
        h.command("tunnel.new");
        assert!(h.form().is_tunnel());
        assert_eq!(h.form().ssh_source, SourceKind::Prompt, "new preset, {default:?}");
        h.key(KeyCode::Esc);
    }
    // An explicit default, the keychain working.
    let cfg = with_a_preset(DefaultSource::Kind(SourceKind::File));
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.keys("n");
    assert_eq!(h.form().ssh_source, SourceKind::File);
    h.key(KeyCode::Esc);
    // A saved tunnel keeps its storage, even one the keychain no longer serves.
    let mut cfg = with_a_preset(DefaultSource::Auto);
    let mut own = cfg.tunnels[0].settings.clone();
    own.set_source(PasswordSource::Keychain);
    cfg.connections[0].ssh = Some(own);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::unavailable("no dbus")), Startup::Normal);
    h.keys("e");
    assert_eq!(h.form().ssh_source, SourceKind::Keychain, "saved");
}

/// A form opened before the launch probe said the keychain does not work leaves it for the
/// bastion secret too, unless a saved setting put it there.
#[test]
fn a_late_keychain_probe_moves_an_unsaved_tunnel_secret_off_the_keychain() {
    use datarig_core::fault::{Fault, FaultKind, KeychainFault};
    use datarig_tui::app::AppEvent;
    let no_store = || Fault::new(FaultKind::Keychain(KeychainFault::NoStore), "no secret service");
    let cfg = with_a_preset(DefaultSource::Auto);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.keys("n");
    assert_eq!(h.form().ssh_source, SourceKind::Keychain);
    h.app.on_app_event(AppEvent::KeychainProbed(Some(no_store())));
    assert_eq!(h.form().ssh_source, SourceKind::Prompt, "new profile");
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.command("tunnel.new");
    assert_eq!(h.form().ssh_source, SourceKind::Keychain);
    h.app.on_app_event(AppEvent::KeychainProbed(Some(no_store())));
    assert_eq!(h.form().ssh_source, SourceKind::Prompt, "new preset");
    // A profile whose own tunnel keeps its secret in the keychain: that stays.
    let mut cfg = with_a_preset(DefaultSource::Auto);
    let mut own = cfg.tunnels[0].settings.clone();
    own.set_source(PasswordSource::Keychain);
    cfg.connections[0].ssh = Some(own);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.keys("e");
    assert_eq!(h.form().ssh_source, SourceKind::Keychain);
    h.app.on_app_event(AppEvent::KeychainProbed(Some(no_store())));
    assert_eq!(h.form().ssh_source, SourceKind::Keychain, "saved");
}

/// A copy is a profile not saved yet: a late probe that finds no keychain moves its bastion
/// secret off the keychain with its password, though the profile it copies saved both there;
/// so does a copied tunnel preset's. The profile itself and the preset keep theirs.
#[test]
fn a_late_keychain_probe_moves_a_copys_secrets_off_the_keychain() {
    use datarig_core::fault::{Fault, FaultKind, KeychainFault};
    use datarig_tui::app::AppEvent;
    use datarig_tui::app::explorer::RowKind;
    let no_store = || Fault::new(FaultKind::Keychain(KeychainFault::NoStore), "no secret service");
    let mut cfg = with_a_preset(DefaultSource::Auto);
    let mut own = cfg.tunnels[0].settings.clone();
    own.set_source(PasswordSource::Keychain);
    cfg.connections[0].ssh = Some(own.clone());
    cfg.connections[0].set_source(PasswordSource::Keychain);
    cfg.tunnels[0].settings = own;
    for preset in [false, true] {
        let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
        if preset {
            h.app.explorer.select_kind(RowKind::Tunnel(h.app.presets[0].id));
        }
        h.keys("c");
        assert_eq!(h.form().ssh_source, SourceKind::Keychain, "preset {preset}");
        h.app.on_app_event(AppEvent::KeychainProbed(Some(no_store())));
        assert_eq!(h.form().ssh_source, SourceKind::Prompt, "preset {preset}");
        if !preset {
            assert_eq!(h.form().source, SourceKind::Prompt);
        }
    }
    // Copied once the keychain is known not to work: the same.
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    h.app.on_app_event(AppEvent::KeychainProbed(Some(no_store())));
    h.keys("c");
    assert_eq!((h.form().source, h.form().ssh_source), (SourceKind::Prompt, SourceKind::Prompt), "copied after");
    h.key(KeyCode::Esc);
    // The profile and the preset themselves keep what they saved.
    h.keys("e");
    assert_eq!((h.form().source, h.form().ssh_source), (SourceKind::Keychain, SourceKind::Keychain), "edited");
    h.key(KeyCode::Esc);
    h.app.explorer.select_kind(RowKind::Tunnel(h.app.presets[0].id));
    h.keys("e");
    assert_eq!(h.form().ssh_source, SourceKind::Keychain, "edited preset");
}

/// A keychain that stops working while a form is open (here: it fails to give the edited
/// profile its password) is known to the form at once: the selectors skip it, and a value not
/// saved yet (the storage of a tunnel of the profile's own, not turned on; a copy's password)
/// leaves it. When it works again, the form may pick it again.
#[test]
fn an_open_form_follows_a_keychain_that_fails_mid_session() {
    use datarig_core::fault::{Fault, FaultKind, KeychainFault};
    let mut cfg = with_a_preset(DefaultSource::Auto);
    cfg.connections[0].set_source(PasswordSource::Keychain);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    assert!(h.app.keychain_ok());
    let locked = Fault::new(FaultKind::Keychain(KeychainFault::NoAnswer), "no answer");
    h.app.set_secret_store(Arc::new(MemoryStore::failing(locked)));
    h.keys("e");
    assert!(!h.app.keychain_ok(), "the read failed");
    assert!(!h.form().keychain_ok, "the open form knows");
    assert_eq!(h.form().source, SourceKind::Keychain, "saved");
    assert_eq!(h.form().ssh_source, SourceKind::Prompt, "not saved");
    // A copy (not saved yet) reading its original's password: both leave it.
    h.key(KeyCode::Esc);
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let locked = Fault::new(FaultKind::Keychain(KeychainFault::NoAnswer), "no answer");
    h.app.set_secret_store(Arc::new(MemoryStore::failing(locked)));
    h.keys("c");
    assert!(!h.form().keychain_ok);
    assert_eq!((h.form().source, h.form().ssh_source), (SourceKind::Prompt, SourceKind::Prompt), "copy");
    // The keychain works again: the form may pick it again; what moved stays.
    h.app.set_secret_store(Arc::new(MemoryStore::new()));
    h.key(KeyCode::Tab);
    assert!(h.form().keychain_ok);
    assert_eq!(h.form().source, SourceKind::Prompt);
}
