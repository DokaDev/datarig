//! [`SecretStore`] backed by the OS credential store (macOS Keychain, Linux Secret Service,
//! Windows Credential Manager) through the `keyring-core` crate and one store crate for each.

use super::{SERVICE, SecretStore, Unavailable};
use crate::fault::{Fault, FaultKind, KeychainFault};
use keyring_core::{Entry, Error};
use std::sync::LazyLock;

/// The platform's store, opened at the first call and kept for the run (on Linux that is one
/// connection to the session bus).
static OPENED: LazyLock<Result<(), Error>> = LazyLock::new(|| {
    #[cfg(target_os = "macos")]
    keyring_core::set_default_store(apple_native_keyring_store::keychain::Store::new()?);
    #[cfg(windows)]
    keyring_core::set_default_store(windows_native_keyring_store::Store::new()?);
    #[cfg(target_os = "linux")]
    keyring_core::set_default_store(zbus_secret_service_keyring_store::Store::new()?);
    Ok(())
});

/// OS keychain via the `keyring-core` crate.
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self::with_service(SERVICE)
    }

    pub fn with_service(service: &str) -> Self {
        Self { service: service.to_string() }
    }

    fn entry(&self, account: &str) -> Result<Entry, Unavailable> {
        if OPENED.is_err() {
            return Err(fault(Error::NoDefaultStore));
        }
        Entry::new(&self.service, account).map_err(fault)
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
        match self.entry(account)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(fault(e)),
        }
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), Unavailable> {
        self.entry(account)?.set_password(secret).map_err(fault)
    }

    fn delete(&self, account: &str) -> Result<bool, Unavailable> {
        match self.entry(account)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(e) => Err(fault(e)),
        }
    }
}
