use super::*;
use keyring_core::api::{CredentialApi, CredentialStoreApi};
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::io;

/// What a call on the fake keychain does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    Works,
    /// The connection goes before the keychain hears of it.
    LostBefore,
    /// The keychain does it, and the connection goes before it says so.
    LostAfter,
    Locked,
    Fails,
}
use Does::*;

/// A keychain behind connections: what it holds, what its next calls do, and what was asked.
#[derive(Debug, Default)]
struct Keychain {
    held: Option<String>,
    next: VecDeque<Does>,
    calls: Vec<&'static str>,
    opened: usize,
    /// How many more connections can be opened.
    can_open: usize,
}

type Shared = Arc<Mutex<Keychain>>;

/// What the system's store says when its connection is gone.
fn broken_pipe() -> Box<dyn std::error::Error + Send + Sync> {
    let e = io::Error::from(io::ErrorKind::BrokenPipe);
    #[cfg(target_os = "linux")]
    let e = zbus::Error::InputOutput(Arc::new(e));
    Box::new(e)
}

/// One connection. Once lost, it stays so.
#[derive(Clone, Debug)]
struct Connection(Shared, Arc<Mutex<bool>>);

impl Connection {
    fn call<T>(&self, name: &'static str, act: impl Fn(&mut Keychain) -> Result<T, Error>) -> Result<T, Error> {
        let gone = || Error::PlatformFailure(broken_pipe());
        let (mut k, mut lost) = (self.0.lock().unwrap(), self.1.lock().unwrap());
        if *lost {
            return Err(gone());
        }
        k.calls.push(name);
        let does = k.next.pop_front().unwrap_or(Works);
        *lost = matches!(does, LostBefore | LostAfter);
        match does {
            Works => act(&mut k),
            LostBefore => Err(gone()),
            LostAfter => act(&mut k).and(Err(gone())),
            Locked => Err(Error::NoStorageAccess("locked".into())),
            Fails => Err(Error::PlatformFailure("something else".into())),
        }
    }
}

impl CredentialApi for Connection {
    fn set_secret(&self, secret: &[u8]) -> Result<(), Error> {
        self.call("set", |k| {
            k.held = Some(String::from_utf8(secret.to_vec()).unwrap());
            Ok(())
        })
    }
    fn get_secret(&self) -> Result<Vec<u8>, Error> {
        self.call("get", |k| k.held.clone().map(String::into_bytes).ok_or(Error::NoEntry))
    }
    fn delete_credential(&self) -> Result<(), Error> {
        self.call("delete", |k| k.held.take().map(|_| ()).ok_or(Error::NoEntry))
    }
    fn get_credential(&self) -> Result<Option<Arc<keyring_core::Credential>>, Error> {
        Ok(None)
    }
    fn get_specifiers(&self) -> Option<(String, String)> {
        None
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CredentialStoreApi for Connection {
    fn vendor(&self) -> String {
        "test".into()
    }
    fn id(&self) -> String {
        "test".into()
    }
    fn build(&self, _: &str, _: &str, _: Option<&HashMap<&str, &str>>) -> Result<Entry, Error> {
        Ok(Entry::new_with_credential(Arc::new(self.clone())))
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn keychain(held: Option<&str>, next: &[Does], can_open: usize) -> (KeyringStore, Shared) {
    let held = held.map(str::to_string);
    let k =
        Arc::new(Mutex::new(Keychain { held, next: next.iter().copied().collect(), can_open, ..Default::default() }));
    let shared = k.clone();
    let open = move || -> Result<Arc<CredentialStore>, Error> {
        let mut k = shared.lock().unwrap();
        if k.opened == k.can_open {
            return Err(Error::PlatformFailure("no bus".into()));
        }
        k.opened += 1;
        Ok(Arc::new(Connection(shared.clone(), Arc::default())))
    };
    (KeyringStore { service: "test".into(), opened: Arc::default(), open: Arc::new(open) }, k)
}

fn kind<T: std::fmt::Debug>(r: Result<T, Unavailable>) -> KeychainFault {
    match r.unwrap_err().0.kind {
        FaultKind::Keychain(k) => k,
        k => panic!("{k:?}"),
    }
}

fn held(k: &Shared) -> Option<String> {
    k.lock().unwrap().held.clone()
}

/// What was asked of the keychain, and over how many connections.
fn seen(k: &Shared) -> (Vec<&'static str>, usize) {
    let k = k.lock().unwrap();
    (k.calls.clone(), k.opened)
}

#[test]
fn a_read_that_loses_the_connection_goes_on_with_a_new_one() {
    let (s, k) = keychain(Some("pw"), &[LostBefore], 2);
    assert_eq!(s.get("a").unwrap().as_deref(), Some("pw"));
    assert_eq!(seen(&k), (vec!["get", "get"], 2));
    // It is the one that the next calls use.
    assert_eq!(s.get("a").unwrap().as_deref(), Some("pw"));
    assert_eq!(seen(&k).1, 2);
}

/// Saved again only when it is not there; the same for a removal.
#[test]
fn a_change_that_was_cut_off_is_looked_at_before_it_is_made_again() {
    for (cut, asked) in [(LostAfter, vec!["set", "get"]), (LostBefore, vec!["set", "get", "set"])] {
        let (s, k) = keychain(Some("old"), &[cut], 2);
        s.set("a", "new").unwrap();
        assert_eq!((held(&k).as_deref(), seen(&k)), (Some("new"), (asked, 2)), "{cut:?}");
    }
    for cut in [LostAfter, LostBefore] {
        let (s, k) = keychain(Some("old"), &[cut], 2);
        assert!(s.delete("a").unwrap(), "{cut:?}");
        assert_eq!((held(&k), seen(&k)), (None, (vec!["delete", "delete"], 2)), "{cut:?}");
    }
}

/// One new connection for each call, however it goes on.
#[test]
fn a_connection_lost_twice_is_an_error_and_the_next_call_tries_again() {
    let (s, k) = keychain(Some("pw"), &[LostBefore, LostBefore], 9);
    assert_eq!(kind(s.get("a")), KeychainFault::Failure);
    assert_eq!(seen(&k), (vec!["get", "get"], 2));
    assert_eq!(s.get("a").unwrap().as_deref(), Some("pw"));
    assert_eq!(seen(&k).1, 3);
    // Looked at on the new connection, then lost: not known, so not claimed.
    let (s, k) = keychain(Some("pw"), &[LostAfter, LostBefore], 9);
    assert_eq!(kind(s.set("a", "new")), KeychainFault::Failure);
    assert_eq!(seen(&k), (vec!["set", "get"], 2));
}

#[test]
fn a_keychain_that_is_not_back_yet_is_tried_again_by_the_next_call() {
    let (s, k) = keychain(Some("pw"), &[LostBefore], 1);
    for _ in 0..2 {
        assert_eq!(kind(s.get("a")), KeychainFault::Failure);
    }
    k.lock().unwrap().can_open = 2;
    assert_eq!(s.get("a").unwrap().as_deref(), Some("pw"));
}

/// Locked, refused, failed in another way, or not there at all: no new connection.
#[test]
fn only_a_lost_connection_is_opened_again() {
    for (does, is) in [(Locked, KeychainFault::Locked), (Fails, KeychainFault::Failure)] {
        let (s, k) = keychain(Some("pw"), &[does, does, does], 9);
        assert_eq!((kind(s.get("a")), kind(s.set("a", "x")), kind(s.delete("a"))), (is, is, is));
        assert_eq!(seen(&k), (vec!["get", "set", "delete"], 1), "{does:?}");
    }
    let (s, k) = keychain(None, &[], 0);
    assert_eq!(kind(s.get("a")), KeychainFault::NoStore);
    k.lock().unwrap().can_open = 1;
    assert_eq!(kind(s.get("a")), KeychainFault::NoStore, "not looked for again");
    assert_eq!(seen(&k), (vec![], 0));
}
