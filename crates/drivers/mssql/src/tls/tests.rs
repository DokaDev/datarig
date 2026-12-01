use super::*;
use datarig_core::profile::dsn::Scheme;
use rustls::{CertificateError, Error as RustlsError};
use tiberius::error::{Error, TlsError};

#[test]
fn the_prelogin_asks_for_what_the_mode_needs() {
    let table = [
        (TlsMode::Disable, EncryptionLevel::NotSupported),
        (TlsMode::Prefer, EncryptionLevel::Off),
        (TlsMode::Require, EncryptionLevel::On),
        (TlsMode::VerifyCa, EncryptionLevel::On),
        (TlsMode::VerifyFull, EncryptionLevel::On),
    ];
    for (mode, want) in table {
        assert_eq!(prelogin_encryption(mode), want, "{mode:?}");
    }
}

#[test]
fn a_mode_that_cannot_be_used_is_refused_before_connecting() {
    let mut config = Config::new();
    let settings = TlsSettings { mode: TlsMode::VerifyCa, ca_file: None, cert_file: None, key_file: None };
    assert_eq!(configure(&mut config, &settings, "db.test"), Err(TlsProblem::NeedsCaFile));
    let settings = TlsSettings { mode: TlsMode::VerifyFull, ..TlsSettings::plain() };
    assert_eq!(
        configure(&mut config, &settings, "db .test"),
        Err(TlsProblem::HostNotCheckable { host: "db .test".into() })
    );
}

#[test]
fn every_mode_with_tls_configures_the_handshake() {
    for mode in ["disable", "prefer", "require", "verify-full"] {
        let settings = TlsSettings::new(Scheme::Postgres, mode, [None, None, None], false).unwrap();
        let mut config = Config::new();
        assert_eq!(configure(&mut config, &settings, "db.test"), Ok(()), "{mode}");
    }
}

#[test]
fn a_handshake_refused_by_the_verifier_is_worded_as_tls() {
    let untrusted = Error::TlsHandshake(TlsError(RustlsError::InvalidCertificate(CertificateError::UnknownIssuer)));
    assert_eq!(problem(&untrusted, "db.test"), Some(TlsProblem::Untrusted));
    let name = Error::TlsHandshake(TlsError(RustlsError::InvalidCertificate(CertificateError::NotValidForName)));
    assert_eq!(problem(&name, "db.test"), Some(TlsProblem::NameMismatch { host: "db.test".into() }));
    // Not a TLS failure: none.
    let io = Error::Io { kind: std::io::ErrorKind::ConnectionReset, message: "reset".into() };
    assert_eq!(problem(&io, "db.test"), None);
}
