use super::*;
use datarig_core::secret::MemoryStore;

/// The keychain gives no answer while what it had is put back: that may still happen, so the entry is not
/// removed later on, as one whose removal got no answer is.
#[test]
fn what_is_put_back_late_is_not_removed_after_it() {
    let mut app = App::new(&config::Config::default(), None, datarig_i18n::Lang::En);
    let store = Arc::new(MemoryStore::new());
    app.set_secret_store(store.clone());
    let account = "profile:x:ssh".to_string();
    store.set(&account, "another").unwrap();
    let no_answer = || Fault::new(FaultKind::Keychain(KeychainFault::NoAnswer), "no answer");
    app.on_keychain_done(KeychainDone::Undone { account: account.clone(), replaced: true, result: Err(no_answer()) });
    let said: Vec<String> = app.notices.iter().map(|n| n.render(&app.i18n).to_string()).collect();
    assert!(said.iter().any(|n| n.contains("may now hold") && n.contains(&account)), "{said:?}");
    app.on_keychain_done(KeychainDone::Late { call: Call::Get, account: account.clone(), ok: true });
    assert_eq!(store.get(&account).unwrap().as_deref(), Some("another"));
    // One whose removal got no answer goes then.
    let accounts = vec![account.clone()];
    app.on_keychain_done(KeychainDone::Removed { accounts, said: None, result: Err(no_answer()) });
    app.on_keychain_done(KeychainDone::Late { call: Call::Get, account: account.clone(), ok: true });
    assert_eq!(store.get(&account).unwrap(), None);
}

/// A password typed to connect while the keychain still saves the one of the form is the newer one: it stays
/// for this run, also when the plain one cannot be taken out of the config file.
#[test]
fn a_password_typed_during_the_save_stays_when_the_config_is_not_saved() {
    for stored in [true, false] {
        let dir = std::env::temp_dir().join(format!("datarig-typed-{}-{stored}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let text = "version = 2\n\n[[connections]]\nid = \"11111111-1111-4111-8111-111111111111\"\nname = \"one\"\n\
                    driver = \"postgres\"\nhost = \"db\"\npassword = \"plain\"\n";
        std::fs::write(&path, text).unwrap();
        let (cfg, error) = config::load(Some(path.clone()));
        assert!(error.is_none(), "{error:?}");
        let mut app = App::new(&cfg, None, datarig_i18n::Lang::En);
        app.set_secret_store(Arc::new(MemoryStore::new()));
        // Another program changes the connection: the save is refused.
        std::fs::write(&path, text.replace("\"db\"", "\"other\"")).unwrap();
        let (profile, name) = (app.profiles[0].id, app.profiles[0].name.clone());
        let account = profile.account();
        app.secrets.remember(&account, "typed later");
        app.on_keychain_done(KeychainDone::Saved {
            profile,
            name,
            account: account.clone(),
            secret: Secret("of the form".into()),
            after: AfterSave::Form { plaintext: true },
            result: match stored {
                true => Ok(()),
                false => Err(Fault::new(FaultKind::Keychain(KeychainFault::Failure), "no")),
            },
        });
        assert!(std::fs::read_to_string(&path).unwrap().contains("plain"), "not saved");
        assert_eq!(app.secrets.session(&account), Some("typed later"), "stored: {stored}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
