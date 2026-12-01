use super::*;

#[test]
fn the_encryption_shown_is_what_the_connection_took() {
    use EncryptionLevel::{NotSupported, Off, On, Required};
    let tls = |verified| Encryption::Tls { version: TlsVersion::Tls12, verified };
    let table = [
        (TlsMode::Disable, Some(NotSupported), Encryption::Plain),
        // The login only.
        (TlsMode::Prefer, Some(Off), Encryption::Plain),
        (TlsMode::Prefer, Some(On), tls(Verified::No)),
        (TlsMode::Prefer, Some(Required), tls(Verified::No)),
        (TlsMode::Require, Some(On), tls(Verified::No)),
        (TlsMode::VerifyCa, Some(On), tls(Verified::Chain)),
        (TlsMode::VerifyFull, Some(On), tls(Verified::Full)),
        (TlsMode::Require, None, Encryption::Plain),
    ];
    for (mode, taken, want) in table {
        assert_eq!(encryption(mode, taken), want, "{mode:?} {taken:?}");
    }
}

fn target() -> Target {
    Target {
        host: "db.test".into(),
        port: 1433,
        user: "u".into(),
        password: String::new(),
        database: String::new(),
        tls: datarig_core::tls::TlsSettings::plain(),
    }
}

#[test]
fn the_prelogins_refusals_are_worded_as_tls() {
    use tiberius::error::Error;
    let t = target();
    assert_eq!(login_error(&Error::Protocol(SERVER_REQUIRES_ENCRYPTION.into()), &t), (DbError::TlsRequired, false));
    assert_eq!(
        login_error(&Error::Protocol(SERVER_REFUSES_ENCRYPTION.into()), &t),
        (DbError::Tls(TlsProblem::Unsupported), false)
    );
    let other = login_error(&Error::Protocol("something else".into()), &t);
    assert!(matches!(other, (DbError::Connection(_), false)), "{other:?}");
    let io = Error::Io { kind: std::io::ErrorKind::ConnectionReset, message: "reset".into() };
    assert_eq!(
        login_error(&io, &t),
        (DbError::Connection(Fault::new(FaultKind::Io(std::io::ErrorKind::ConnectionReset), "reset")), false)
    );
    let routed = login_error(&Error::Routing { host: "other.test".into(), port: 11000 }, &t);
    assert!(matches!(&routed, (DbError::Connection(f), false) if f.detail.contains("other.test:11000")), "{routed:?}");
}

#[test]
fn a_lock_wait_limit_is_whole_milliseconds_of_at_least_one() {
    let table = [
        (Duration::ZERO, 1),
        (Duration::from_micros(500), 1),
        (Duration::from_millis(1), 1),
        (Duration::from_secs(5), 5000),
        (Duration::from_secs(86_400 * 30), 2_147_483_647),
    ];
    for (wait, want) in table {
        assert_eq!(lock_timeout_ms(wait), want, "{wait:?}");
    }
}

#[test]
fn every_session_option_is_one_the_app_reads_text_by() {
    for option in ["QUOTED_IDENTIFIER ON", "ANSI_NULLS ON", "ARITHABORT ON", "IMPLICIT_TRANSACTIONS OFF"] {
        assert!(SESSION_OPTIONS.contains(&format!("SET {option}")), "{option}");
    }
    // One batch of `SET`s only.
    assert!(datarig_core::sql::split::mssql_batches(SESSION_OPTIONS).is_ok_and(|b| b.len() == 1));
}
