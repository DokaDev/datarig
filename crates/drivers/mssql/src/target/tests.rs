use super::*;
use datarig_core::tls::TlsMode;

fn cfg(dsn: Option<&str>) -> ConnectionConfig {
    ConnectionConfig {
        driver: "sqlserver".into(),
        dsn: dsn.map(str::to_string),
        host: "fields.test".into(),
        port: 14330,
        user: "field_user".into(),
        database: "fields_db".into(),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    }
}

#[test]
fn a_url_or_the_fields_name_the_server() {
    let t = Target::of(&cfg(Some("sqlserver://u:pw@db.test:1444/shop"))).unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.user.as_str(), t.password.as_str(), t.database.as_str()),
        ("db.test", 1444, "u", "pw", "shop")
    );
    assert_eq!(t.tls.mode, TlsMode::Require, "the profile's field");
    let t = Target::of(&cfg(Some("mssql://u@db.test/shop"))).unwrap();
    assert_eq!((t.port, t.password.as_str()), (1433, ""));
    let t = Target::of(&cfg(Some("sqlserver:///shop"))).unwrap();
    assert_eq!(t.host, "localhost");
    // The password the app resolved wins over the URL's.
    let resolved = ConnectionConfig { password: "resolved".into(), ..cfg(Some("sqlserver://u:pw@db.test/shop")) };
    assert_eq!(Target::of(&resolved).unwrap().password, "resolved");
    let t = Target::of(&cfg(None)).unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.user.as_str(), t.database.as_str()),
        ("fields.test", 14330, "field_user", "fields_db")
    );
}

#[test]
fn a_url_that_is_not_sql_servers_or_has_parameters_is_refused() {
    let refused = |dsn: &str| match Target::of(&cfg(Some(dsn))) {
        Err(DbError::Settings(f)) => f.detail,
        other => panic!("{dsn}: {other:?}"),
    };
    assert_eq!(refused("postgres://u@db.test/shop"), "not a sqlserver:// URL");
    assert_eq!(refused("sqlserver://u@db.test:x/shop"), datarig_core::profile::MISREAD_ADDRESS);
    assert_eq!(refused("sqlserver://u@db.test/shop?encrypt=true"), "a sqlserver:// URL takes no parameters");
}

/// Its name would go to the name server, a password in it as well.
#[test]
fn a_server_with_options_in_its_name_is_not_looked_up() {
    let misread = |c: &ConnectionConfig| matches!(Target::of(c), Err(DbError::Settings(f)) if f.detail == datarig_core::profile::MISREAD_ADDRESS);
    assert!(misread(&cfg(Some("sqlserver://db.test;user=sa;password=x"))));
    // What a database is called is for its own server to say.
    assert!(!misread(&cfg(Some("sqlserver://db.test/shop;password=x"))));
    assert!(misread(&ConnectionConfig { host: "db.test;password=x".into(), ..cfg(None) }));
}

#[test]
fn a_tls_mode_that_is_not_one_is_refused() {
    let bad = ConnectionConfig { sslmode: "Encrypt=yes".into(), ..cfg(None) };
    assert!(matches!(Target::of(&bad), Err(DbError::Tls(_))));
}

/// The system takes the keepalive that notices a server gone without a word (#1321).
#[tokio::test]
async fn a_connection_asks_for_signs_of_life() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    assert!(!SockRef::from(&s).keepalive().unwrap());
    keep_alive(&s).unwrap();
    assert!(SockRef::from(&s).keepalive().unwrap());
}
