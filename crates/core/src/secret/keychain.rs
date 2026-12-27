//! [`SecretStore`] backed by the OS credential store (macOS Keychain, Linux Secret Service,
//! Windows Credential Manager) through the `keyring-core` crate and one store crate for each.
//!
//! On Linux the store is one connection to the session bus, with a session of the Secret Service on
//! it, kept for the run. When that is lost (the bus or the keyring's daemon was restarted), the call
//! that finds out opens a new one, once, and goes on with it ([`KeyringStore::again`]).

use super::{SERVICE, SecretStore, Unavailable};
use crate::fault::{Fault, FaultKind, KeychainFault};
use keyring_core::{CredentialStore, Entry, Error};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// How a store is opened.
type Open = Arc<dyn Fn() -> Result<Arc<CredentialStore>, Error> + Send + Sync>;

/// The platform's store.
fn platform_store() -> Result<Arc<CredentialStore>, Error> {
    #[cfg(target_os = "macos")]
    return Ok(apple_native_keyring_store::keychain::Store::new()?);
    #[cfg(windows)]
    return Ok(windows_native_keyring_store::Store::new()?);
    #[cfg(target_os = "linux")]
    return Ok(zbus_secret_service_keyring_store::Store::new()?);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    Err(Error::NoDefaultStore)
}

/// The store as the calls so far left it.
#[derive(Default)]
enum Opened {
    #[default]
    NotYet,
    Open(Arc<CredentialStore>),
    /// There is none on this system: not looked for again in this run.
    Missing,
}

/// The platform's store, one for the whole program.
static PLATFORM: LazyLock<Arc<Mutex<Opened>>> = LazyLock::new(Arc::default);

/// The OS keychain.
pub struct KeyringStore {
    service: String,
    opened: Arc<Mutex<Opened>>,
    open: Open,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self::with_service(SERVICE)
    }

    pub fn with_service(service: &str) -> Self {
        Self { service: service.to_string(), opened: PLATFORM.clone(), open: Arc::new(platform_store) }
    }

    /// The store, opened by the first call.
    fn store(&self) -> Result<Arc<CredentialStore>, Error> {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        match &*opened {
            Opened::Open(s) => return Ok(s.clone()),
            Opened::Missing => return Err(Error::NoDefaultStore),
            Opened::NotYet => {}
        }
        match (self.open)() {
            Ok(s) => {
                *opened = Opened::Open(s.clone());
                Ok(s)
            }
            Err(_) => {
                *opened = Opened::Missing;
                Err(Error::NoDefaultStore)
            }
        }
    }

    /// The connection of `lost` is gone: a new one, unless another call opened one already. When none
    /// can be opened now, the next call tries again.
    fn reopen(&self, lost: &Arc<CredentialStore>) -> Result<Arc<CredentialStore>, Error> {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        match &*opened {
            Opened::Open(s) if !Arc::ptr_eq(s, lost) => return Ok(s.clone()),
            _ => {}
        }
        let new = (self.open)()?;
        *opened = Opened::Open(new.clone());
        Ok(new)
    }

    fn entry(&self, store: &CredentialStore, account: &str) -> Result<Entry, Error> {
        store.build(&self.service, account, None)
    }

    /// `first` on the entry of `account`; when it finds the connection lost, `then` on the entry of a
    /// new one, once. What `first` was about may have been done all the same, so `then` has to look
    /// before it does it again. Whoever limits the time of a call ([`super::Guarded`]) limits both.
    fn again<T>(
        &self,
        account: &str,
        first: impl Fn(&Entry) -> Result<T, Error>,
        then: impl Fn(&Entry) -> Result<T, Error>,
    ) -> Result<T, Unavailable> {
        let store = self.store().map_err(fault)?;
        let failed = match self.entry(&*store, account).and_then(|e| first(&e)) {
            Err(e) if lost(&e) => e,
            r => return r.map_err(fault),
        };
        // Not there again yet: what went wrong first is what is said.
        let Ok(new) = self.reopen(&store) else { return Err(fault(failed)) };
        self.entry(&*new, account).and_then(|e| then(&e)).map_err(fault)
    }
}

/// The connection to the keychain is gone, or what was agreed on it, so that no later call on it can
/// work. Not a keychain that is locked, refuses, or whose question was not answered.
fn lost(e: &Error) -> bool {
    let Error::PlatformFailure(e) = e else { return false };
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(e.as_ref());
    while let Some(e) = cause {
        if is_lost_connection(e) {
            return true;
        }
        cause = e.source();
    }
    false
}

#[cfg(target_os = "linux")]
fn is_lost_connection(e: &(dyn std::error::Error + 'static)) -> bool {
    match e.downcast_ref::<zbus::Error>() {
        Some(zbus::Error::InputOutput(_)) => true,
        // The daemon was restarted: it does not know the session of the connection.
        Some(zbus::Error::MethodError(name, ..)) => name.as_str() == "org.freedesktop.Secret.Error.NoSession",
        _ => false,
    }
}

/// The stores of the other systems have no connection.
#[cfg(not(target_os = "linux"))]
fn is_lost_connection(e: &(dyn std::error::Error + 'static)) -> bool {
    cfg!(test) && e.is::<std::io::Error>()
}

fn read(e: &Entry) -> Result<Option<String>, Error> {
    match e.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove(e: &Entry) -> Result<bool, Error> {
    match e.delete_credential() {
        Ok(()) => Ok(true),
        Err(Error::NoEntry) => Ok(false),
        Err(e) => Err(e),
    }
}

/// A keyring error as a [`Fault`] of the kind the UI can say in words.
fn fault(e: Error) -> Unavailable {
    use Error as E;
    let kind = match &e {
        E::NoStorageAccess(_) => KeychainFault::Locked,
        E::NoDefaultStore | E::NotSupportedByStore(_) => KeychainFault::NoStore,
        E::BadEncoding(_) | E::BadDataFormat(..) | E::BadStoreFormat(_) => KeychainFault::Damaged,
        E::TooLong(..) | E::Invalid(..) => KeychainFault::Refused,
        E::Ambiguous(_) => KeychainFault::Ambiguous,
        _ => KeychainFault::Failure,
    };
    Unavailable(Fault::new(FaultKind::Keychain(kind), e.to_string()))
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, account: &str) -> Result<Option<String>, Unavailable> {
        self.again(account, read, read)
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), Unavailable> {
        let set = |e: &Entry| e.set_password(secret);
        // It may have been saved before the connection went.
        self.again(account, set, |e| if read(e)?.as_deref() == Some(secret) { Ok(()) } else { set(e) })
    }

    fn delete(&self, account: &str) -> Result<bool, Unavailable> {
        // Gone already: this call did it, as far as anybody can tell.
        self.again(account, remove, |e| remove(e).map(|_| true))
    }
}

#[cfg(test)]
mod tests;
