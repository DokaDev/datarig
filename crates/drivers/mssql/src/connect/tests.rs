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
    for option in
        ["QUOTED_IDENTIFIER ON", "ANSI_NULLS ON", "ARITHABORT ON", "IMPLICIT_TRANSACTIONS OFF", "TEXTSIZE 2147483647"]
    {
        assert!(SESSION_OPTIONS.contains(&format!("SET {option}")), "{option}");
    }
    // One batch of `SET`s only.
    assert!(datarig_core::sql::split::mssql_batches(SESSION_OPTIONS).is_ok_and(|b| b.len() == 1));
}

/// Text the library does not read is no fault of the connection: the session stays. The code
/// page of a collation, as the library numbers it.
#[test]
fn text_not_read_is_said_with_its_code_page_and_keeps_the_session() {
    use tiberius::error::Error;
    let page = |info: u32, sort_id: u8| tiberius::Collation::new(info, sort_id).code_page();
    // SQL_Latin1_General_CP437 and CP850 (no table), Latin1, the Chinese, Japanese and Korean
    // Windows collations, and a locale the library does not know.
    assert_eq!(page(0x0409, 32), Some(437));
    assert_eq!(page(0x0409, 42), Some(850));
    assert_eq!(page(0x0409, 52), Some(1252));
    assert_eq!(page(0x0409, 0), Some(1252));
    assert_eq!(page(0x0804, 0), Some(936));
    assert_eq!(page(0x0404, 0), Some(950));
    assert_eq!(page(0x0411, 0), Some(932));
    assert_eq!(page(0x0412, 0), Some(949));
    assert_eq!(page(0xFFFF, 0), None);
    // The UTF-8 flag, whatever the locale.
    assert_eq!(page(0x0400_0409, 0), Some(65001));
    assert_eq!(page(0x0400_0412, 0), Some(65001));
    let e = Error::Encoding("invalid sequence".into());
    assert_eq!(db_error(&e), DbError::TextNotRead);
    assert!(!crate::session::ends_session(&e), "{e:?}");
}

#[test]
fn names_without_a_schema_resolve_in_the_default_schema_then_dbo() {
    assert_eq!(path(Some("dbo".to_string())), ["dbo"]);
    assert_eq!(path(Some("sales".to_string())), ["sales", "dbo"]);
    assert_eq!(path(None), ["dbo"]);
}
