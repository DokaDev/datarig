use super::*;
use tokio_postgres::config::SslMode;

#[test]
fn read_only_goes_after_the_dsn_options() {
    let mut cfg = Config::new();
    read_only(&mut cfg);
    assert_eq!(cfg.get_options(), Some(READ_ONLY_OPTION));
    let mut cfg = Config::from_str("postgres://u@h/d?options=-c%20search_path%3Dshop").unwrap();
    read_only(&mut cfg);
    assert_eq!(cfg.get_options(), Some("-c search_path=shop -c default_transaction_read_only=on"));
    let mut cfg = Config::from_str("postgres://u@h/d?options=-c%20default_transaction_read_only%3Doff").unwrap();
    read_only(&mut cfg);
    let options = cfg.get_options().unwrap();
    assert!(options.ends_with(READ_ONLY_OPTION), "the last setting wins: {options}");
}

/// The startup options each session sends: a read-only profile's query and metadata sessions
/// the read-only default, a session in a schema of its own that schema's path, after a DSN's
/// own options and in that order (as before a pooler could refuse them); a monitor session
/// none of its own. With options of its own, the settings without them (the DSN's kept) are
/// what a session connects with once more when a pooler refuses them.
#[test]
fn each_session_sends_the_startup_options_it_did_and_keeps_a_plain_config() {
    use datarig_core::driver::SessionContext;
    let path = "-c search_path=\"shop\",\\ public";
    let in_shop = SessionContext { database: Some("other".into()), schema: Some("shop".into()) };
    let database_only = SessionContext { database: Some("other".into()), schema: None };
    for dsn in [None, Some("-c statement_timeout=5s")] {
        let base = || {
            let mut cfg = Config::new();
            if let Some(o) = dsn {
                cfg.options(o);
            }
            cfg
        };
        let with = |own: &[&str]| {
            let all: Vec<&str> = dsn.into_iter().chain(own.iter().copied()).collect();
            (!all.is_empty()).then(|| all.join(" "))
        };
        for (role, read_only, context, own) in [
            (SessionRole::Query, false, SessionContext::default(), &[][..]),
            (SessionRole::Query, true, SessionContext::default(), &[READ_ONLY_OPTION][..]),
            (SessionRole::Query, false, in_shop.clone(), &[path][..]),
            (SessionRole::Query, true, in_shop.clone(), &[READ_ONLY_OPTION, path][..]),
            (SessionRole::Query, true, database_only.clone(), &[READ_ONLY_OPTION][..]),
            (SessionRole::Meta, false, SessionContext::default(), &[][..]),
            (SessionRole::Meta, true, in_shop.clone(), &[READ_ONLY_OPTION, path][..]),
            (SessionRole::Monitor, false, SessionContext::default(), &[][..]),
            (SessionRole::Monitor, true, SessionContext::default(), &[][..]),
        ] {
            let opts = ConnectOptions::new(500, role, "t").read_only(read_only).context(context.clone());
            let (cfg, plain) = startup(base(), role, &opts);
            let case = format!("{role:?} read-only {read_only} {context:?} DSN {dsn:?}");
            assert_eq!(cfg.get_options().map(str::to_string), with(own), "{case}");
            match plain {
                Some(plain) => {
                    assert!(!own.is_empty(), "{case}: nothing to leave out");
                    assert_eq!(plain.get_options(), dsn, "{case}: the DSN's own stay");
                }
                None => assert!(own.is_empty(), "{case}: no settings to connect again with"),
            }
        }
    }
}

/// Only a pooler's refusal of the startup options connects again without them: SQLSTATE
/// `08P01` with either of PgBouncer's words for it. Another parameter it refuses, another
/// failure of its own, a password, or the same words under another code do not.
#[test]
fn only_a_poolers_refusal_of_the_options_is_tried_again() {
    let protocol = SqlState::PROTOCOL_VIOLATION;
    for message in [
        "unsupported startup parameter in options: default_transaction_read_only",
        "unsupported startup parameter: options",
    ] {
        assert!(options_refused(&protocol, message), "{message}");
        for other in [SqlState::INVALID_PASSWORD, SqlState::FEATURE_NOT_SUPPORTED, SqlState::TOO_MANY_CONNECTIONS] {
            assert!(!options_refused(&other, message), "{other:?} {message}");
        }
    }
    for message in [
        "unsupported startup parameter: extra_float_digits",
        "unsupported options startup parameter: only '-c config=val' and '--config=val' are allowed",
        "no such database: shop",
        "server login has been failing, try again later (server_login_retry)",
        "password authentication failed for user \"u\"",
        "Unsupported startup parameter: options",
    ] {
        assert!(!options_refused(&protocol, message), "{message}");
    }
}

#[test]
fn a_schema_is_quoted_and_escaped_as_one_startup_option() {
    assert_eq!(search_path("shop"), "\"shop\", public");
    assert_eq!(search_path("public"), "\"public\"");
    assert_eq!(search_path("My \"x\""), "\"My \"\"x\"\"\", public");
    assert_eq!(option_escape("\"a b\\c\""), "\"a\\ b\\\\c\"");
    let mut cfg = tokio_postgres::Config::new();
    cfg.options("-c statement_timeout=5s");
    add_option(&mut cfg, &format!("-c search_path={}", option_escape(&search_path("a b"))));
    assert_eq!(cfg.get_options(), Some("-c statement_timeout=5s -c search_path=\"a\\ b\",\\ public"));
}

#[test]
fn a_dsns_tls_parameters_are_left_out_of_what_tokio_postgres_reads() {
    let cases = [
        (
            "postgres://u@h/db?sslmode=verify-full&application_name=x&sslrootcert=%2Fca.pem",
            "postgres://u@h/db?application_name=x",
        ),
        ("postgres://u@h1,h2/db?ssl%6dode=require", "postgres://u@h1,h2/db"),
        ("postgres://u@h/db", "postgres://u@h/db"),
        ("host=h sslmode='verify-full' sslrootcert=/ca.pem dbname=x", "host=h   dbname=x"),
        ("host=h dbname=x", "host=h dbname=x"),
    ];
    for (dsn, kept) in cases {
        assert_eq!(without_tls_params(dsn), kept, "{dsn}");
        // What is left still parses.
        assert!(Config::from_str(&without_tls_params(dsn)).is_ok(), "{dsn}");
    }
}

/// The library names an option that it does not know: that can be the end of a password, or a whole address.
#[test]
fn an_error_in_a_connection_string_names_no_piece_of_a_password() {
    let why = |text: &str| {
        let c = ConnectionConfig { dsn: Some(text.into()), ..ConnectionConfig::default() };
        pg_config(&c).map(|_| ()).expect_err(text)
    };
    let shown: Vec<_> = [
        "host=h user=u password=x zzMARK=1",
        "host=h password=x zzMARK=1 dbname=d",
        "host=h sslpassword=x zzMARK=1",
        "host=h password=x zzMARK",
        "host=h password='x zzMARK",
        "jdbc:postgresql://u:zzMARK@h/d?x=1",
        "postgre://u:zzMARK@h/d?application_name=x",
        " postgres://u:zzMARK@h/d?nosuch=1",
        "POSTGRES://u:zzMARK@h/d?nosuch=1",
        "postgres://u@h/d?password=x&zzMARK=1",
        "Host=h;Username=u;Password=zzMARK;Database=d",
    ]
    .into_iter()
    .map(|text| format!("{:?}", why(text)))
    .filter(|e| e.contains("zzMARK"))
    .collect();
    assert!(shown.is_empty(), "{shown:#?}");
    // An option is named when it is a known one, else by its number.
    for (text, says) in [
        ("host=h nosuch=1 password=x", "option #2 is not supported"),
        ("postgres://u:p@h/d?application_name=x&nosuch=1", "option #2 is not supported"),
        ("host=h passfile=/x", "option passfile is not supported"),
        ("host=h port=x", "option port has a value that is not valid"),
    ] {
        assert!(format!("{:?}", why(text)).contains(says), "{text}: {:?}", why(text));
    }
}

/// A question mark in a password that is not encoded: the server is certain, so it connects, with the whole password.
#[test]
fn a_question_mark_in_a_password_reaches_the_server_after_it() {
    let c = ConnectionConfig { dsn: Some("postgres://u:x?zzMARK=1@h/d".into()), ..ConnectionConfig::default() };
    let (cfg, _) = pg_config(&c).expect("the server is certain");
    assert_eq!(cfg.get_hosts(), [Host::Tcp("h".into())]);
    assert_eq!(cfg.get_password(), Some("x?zzMARK=1".as_bytes()));
    assert_eq!(cfg.get_dbname(), Some("d"));
}

#[test]
fn the_tls_settings_reach_the_connection_settings() {
    use datarig_core::tls::TlsProblem;
    // A password in the server's name would go to the name server.
    for text in ["postgres://u:a@b@h/d?application_name=x", "host=h;password=x dbname=d"] {
        let c = ConnectionConfig { dsn: Some(text.into()), ..ConnectionConfig::default() };
        assert!(matches!(pg_config(&c), Err(DbError::Settings(_))), "{text}");
    }
    let mode = |c: &ConnectionConfig| pg_config(c).map(|(cfg, _)| cfg.get_ssl_mode());
    let base = ConnectionConfig::test_db();
    assert_eq!(mode(&base), Ok(SslMode::Disable));
    for (m, want) in [("prefer", SslMode::Prefer), ("require", SslMode::Require), ("verify-full", SslMode::Require)] {
        assert_eq!(mode(&ConnectionConfig { sslmode: m.into(), ..base.clone() }), Ok(want), "{m}");
    }
    // An address alone: it is the certificate's name too.
    let addr = ConnectionConfig { dsn: Some("hostaddr=10.0.0.5 sslmode=require".into()), ..base.clone() };
    let (cfg, _) = pg_config(&addr).unwrap();
    assert_eq!(cfg.get_hosts(), [Host::Tcp("10.0.0.5".into())]);
    // A handshake without the SSLRequest is not supported.
    let direct =
        ConnectionConfig { dsn: Some("postgres://h/db?sslnegotiation=direct&sslmode=require".into()), ..base.clone() };
    assert!(matches!(pg_config(&direct), Err(DbError::Settings(_))));
    // A DSN's own mode, also one tokio-postgres would not read.
    let dsn = ConnectionConfig { dsn: Some("postgres://u@h/db?sslmode=verify-full".into()), ..base.clone() };
    assert_eq!(mode(&dsn), Ok(SslMode::Require));
    let bad = ConnectionConfig { sslmode: "verify".into(), ..base };
    assert_eq!(mode(&bad), Err(DbError::Tls(TlsProblem::UnknownMode("verify".into()))));
}

/// A Unix socket (where tokio-postgres has them): never TLS (PostgreSQL has none there),
/// whatever the settings say, unless they cannot be read.
#[cfg(unix)]
#[test]
fn a_profile_on_unix_sockets_is_never_encrypted() {
    let base = ConnectionConfig::test_db();
    for (m, ca) in [("require", None), ("verify-full", None), ("verify-ca", None), ("verify-full", Some("/none.pem"))] {
        let socket = ConnectionConfig {
            host: "/var/run/postgresql".into(),
            sslmode: m.into(),
            sslrootcert: ca.map(str::to_string),
            ..base.clone()
        };
        let (cfg, mut tls) = pg_config(&socket).unwrap();
        assert_eq!(cfg.get_ssl_mode(), SslMode::Disable, "{m}");
        // tokio-postgres asks for a handshake of a socket host by an empty name: none is made.
        let made = tokio_postgres::tls::MakeTlsConnect::<tokio::net::TcpStream>::make_tls_connect(&mut tls, "");
        assert!(made.is_ok(), "{m}");
    }
    let unknown = ConnectionConfig { host: "/tmp".into(), sslmode: "verify".into(), ..base.clone() };
    assert!(pg_config(&unknown).is_err());
}

/// No name server is asked for the folder of a socket, so it may have any character. A server beside it is
/// still a name.
#[cfg(unix)]
#[test]
fn the_folder_of_a_socket_may_have_any_character() {
    let of = |dsn: &str| pg_config(&ConnectionConfig { dsn: Some(dsn.into()), ..ConnectionConfig::test_db() });
    for (dsn, folder) in [
        ("host='/tmp/pg socket' dbname=app", "/tmp/pg socket"),
        (r"host=/tmp/pg\ socket dbname=app", "/tmp/pg socket"),
        ("host='/tmp/a (b)+c@d;e&f=g' dbname=app", "/tmp/a (b)+c@d;e&f=g"),
        ("host='/tmp/!\"#$*<>?[]^`{|}' dbname=app", "/tmp/!\"#$*<>?[]^`{|}"),
        ("host='/tmp/e\u{301}' dbname=app", "/tmp/e\u{301}"),
        ("postgres://%2Ftmp%2Fpg%20socket/app", "/tmp/pg socket"),
        ("postgres://%2Ftmp%2Fpostgresql%4017/app?sslmode=disable", "/tmp/postgresql@17"),
    ] {
        let (cfg, _) = of(dsn).unwrap_or_else(|e| panic!("{dsn}: {e:?}"));
        assert_eq!(cfg.get_hosts(), [Host::Unix(folder.into())], "{dsn}");
    }
    for dsn in ["host='pg socket'", "host='/tmp/pg socket,db test'", "host='/tmp/pg;password=x'"] {
        assert!(matches!(of(dsn), Err(DbError::Settings(_))), "{dsn}");
    }
    // The same in the field for the server, which an address with an encoded name is turned into.
    let field = |host: &str| pg_config(&ConnectionConfig { host: host.into(), ..ConnectionConfig::test_db() });
    for folder in ["/tmp/pg socket", "/tmp/a@b", "/tmp/a;b", "/tmp/a=b"] {
        let (cfg, _) = field(folder).unwrap_or_else(|e| panic!("{folder}: {e:?}"));
        assert_eq!(cfg.get_hosts(), [Host::Unix(folder.into())], "{folder}");
    }
    for host in ["a@b", "a;b", "/tmp/pg;password=x"] {
        assert!(matches!(field(host), Err(DbError::Settings(_))), "{host}");
    }
}

/// Each server is looked up by its name, without the blanks around it.
#[cfg(unix)]
#[test]
fn a_blank_beside_a_server_is_not_in_its_name() {
    let of = |dsn: &str| pg_config(&ConnectionConfig { dsn: Some(dsn.into()), ..ConnectionConfig::test_db() });
    let tcp = |h: &str| Host::Tcp(h.into());
    let folder = |h: &str| Host::Unix(h.into());
    for (dsn, hosts) in [
        ("host='a, b' port=1,2 user=me", vec![tcp("a"), tcp("b")]),
        ("user=me host=' a ,b ' sslmode=disable dbname='x, y'", vec![tcp("a"), tcp("b")]),
        ("host='a, /tmp/pg socket ' dbname=d", vec![tcp("a"), folder("/tmp/pg socket ")]),
        (r"host='a, /tmp/o\'b\\c'", vec![tcp("a"), folder(r"/tmp/o'b\c")]),
        ("host=a,b", vec![tcp("a"), tcp("b")]),
    ] {
        let (cfg, _) = of(dsn).unwrap_or_else(|e| panic!("{dsn}: {e:?}"));
        assert_eq!(cfg.get_hosts(), hosts, "{dsn}");
        assert!(!dsn.contains("dbname='x, y'") || cfg.get_dbname() == Some("x, y"));
    }
}

/// What cannot take a piece of the password to a name server is no reason to refuse an address.
#[test]
fn an_address_that_leads_to_one_server_only_is_not_refused() {
    let of = |dsn: &str| pg_config(&ConnectionConfig { dsn: Some(dsn.into()), ..ConnectionConfig::test_db() });
    for dsn in [
        "postgres://u:pw@127.0.0.1:/db",
        "postgres://u:pw@db.test:,other.test:/db",
        "postgres://u:pw@[::1]:/db",
        "host='127.0.0.1, 127.0.0.2' port=5432",
        "host='my cluster' hostaddr=127.0.0.1",
    ] {
        assert!(of(dsn).is_ok(), "{dsn}");
    }
    // The library takes what follows the first at sign for the server, here as well.
    for dsn in ["postgres://u:/pw@db.test:/db", "postgres://u:?pw@db.test:/db"] {
        assert_eq!(of(dsn).unwrap().0.get_hosts(), [Host::Tcp("db.test".into())], "{dsn}");
    }
    for dsn in [
        "postgres://u:12/pw@db.test:/db",
        "postgres://u:pw@db.test::/db",
        "host='db.test, my cluster'",
        "host='my cluster'",
        "host='db;password=x' hostaddr=127.0.0.1",
    ] {
        assert!(matches!(of(dsn), Err(DbError::Settings(_))), "{dsn}");
    }
}

#[test]
fn a_server_message_keeps_a_position_in_the_statement_sent_and_the_hint() {
    let text = || "ERROR: syntax error at end of input".to_owned();
    let at = server_message(text(), Some(&ErrorPosition::Original(11)), Some("Add a value."));
    assert_eq!((at.text.as_str(), at.position, at.hint.as_deref()), (text().as_str(), Some(11), Some("Add a value.")));
    let inner = ErrorPosition::Internal { position: 3, query: "SELECT x".into() };
    assert_eq!(server_message(text(), Some(&inner), None), ServerMessage::from(text()));
    assert_eq!(server_message(text(), None, None), ServerMessage::from(text()));
}

/// Whether the server asked for the password at the login, as its first answer says: one that lets the user in
/// without it has not said that the password is right.
#[tokio::test]
async fn a_login_says_whether_the_server_asked_for_the_password() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ok = b"R\0\0\0\x08\0\0\0\0K\0\0\0\x0c\0\0\0\x01\0\0\0\x02Z\0\0\0\x05I";
    for asks in [false, true] {
        let mut cfg = Config::new();
        cfg.host("db.test").user("u").password("p").ssl_mode(SslMode::Disable);
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let server = async {
            let _ = theirs.read(&mut [0; 1024]).await.unwrap();
            if asks {
                // AuthenticationCleartextPassword.
                theirs.write_all(b"R\0\0\0\x08\0\0\0\x03").await.unwrap();
                let mut answer = [0; 7];
                theirs.read_exact(&mut answer).await.unwrap();
                assert_eq!(&answer, b"p\0\0\0\x06p\0");
            }
            theirs.write_all(ok).await.unwrap();
        };
        let (session, ()) = tokio::join!(cfg.connect_raw(ours, tokio_postgres::NoTls), server);
        assert_eq!(session.expect("a session").0.password_asked(), asks);
    }
}
