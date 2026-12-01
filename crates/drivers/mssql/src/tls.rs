//! TLS of a SQL Server connection: what the PRELOGIN asks for, and the handshake's
//! configuration, by the profile's TLS mode.
//!
//! | mode | PRELOGIN `ENCRYPTION` | then |
//! |---|---|---|
//! | `disable` | `NOT_SUP` | no TLS; a server that requires it ends the connection |
//! | `prefer` | `OFF` | the login encrypted, the rest as the server answers (`OFF`: plain after the login; `ON`, `REQ`: all of it); a server without TLS gets a plain connection |
//! | `require` | `ON` | all of it encrypted, the certificate not checked; a server without TLS fails |
//! | `verify-ca`, `verify-full` | `ON` | as `require`, the certificate checked by `datarig_tls` |
//!
//! TDS 8.0 (`strict`, TLS before the PRELOGIN) is not asked for yet.

use datarig_core::tls::{TlsMode, TlsProblem, TlsSettings};
use datarig_tls::Connector;
use tiberius::{Config, EncryptionLevel};

/// What the PRELOGIN asks of the server's encryption for `mode`.
pub fn prelogin_encryption(mode: TlsMode) -> EncryptionLevel {
    match mode {
        TlsMode::Disable => EncryptionLevel::NotSupported,
        TlsMode::Prefer => EncryptionLevel::Off,
        TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => EncryptionLevel::On,
    }
}

/// Sets `config`'s encryption and TLS handshake for `settings`, the server at `host` (the
/// profile's host, which the certificate names). The files of `settings` are read now.
pub fn configure(config: &mut Config, settings: &TlsSettings, host: &str) -> Result<(), TlsProblem> {
    config.encryption(prelogin_encryption(settings.mode));
    if let Some(connector) = Connector::new(settings, host)? {
        let (client, name) = connector.client_config();
        config.tls_client_config(client, name);
    }
    Ok(())
}

/// The TLS problem behind a failed connection to `host`, if TLS failed it: the rustls error
/// that failed the handshake, as `datarig_tls` words it.
pub fn problem(error: &tiberius::error::Error, host: &str) -> Option<TlsProblem> {
    match error {
        tiberius::error::Error::TlsHandshake(e) => Some(datarig_tls::problem(&e.0, host)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
