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
