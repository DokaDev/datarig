use super::*;
use crate::route::Route;
use datarig_core::engine::{Fact, Version};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_core::transport::{DialerRef, TcpDialer};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MYSQL_84: Greeting = Greeting { mariadb: false, handshake: Version::new(8, 4, 6) };

/// The names a session straight to the server of greeting `g` takes for its settings.
fn names(g: &Greeting) -> crate::engine::SessionNames {
    let report = crate::engine::VersionReport::agreeing(g);
    crate::engine::SessionNames::of(&crate::engine::facts(g, &report, None))
}

/// The facts of a session on MySQL 8.4.6 (`MYSQL_84`), its own id not read.
fn facts_84() -> Arc<datarig_core::engine::ServerFacts> {
    let handshake = datarig_core::engine::Version::new(8, 4, 6);
    let g = crate::engine::Greeting { mariadb: false, handshake };
    crate::engine::facts(&g, &crate::engine::VersionReport::agreeing(&g), None)
}

/// How a session on `server` reads dollar quotes when nothing is in between: its facts' answer.
fn dollar_quotes(g: &Greeting) -> DollarQuotes {
    crate::engine::dollar_quotes(&crate::engine::facts(g, &crate::engine::VersionReport::agreeing(g), None))
}

#[test]
fn versions_before_mysql_8_and_mariadb_10_6_are_refused_with_their_name() {
    let refused = |(a, b, c), mariadb| Greeting { mariadb, handshake: Version::new(a, b, c) }.check().err();
    assert_eq!(
        refused((5, 7, 44), false),
        Some(DbError::VersionUnsupported { server: "MySQL 5.7.44".into(), needed: "MySQL 8.0".into() })
    );
    assert_eq!(
        refused((10, 5, 27), true),
        Some(DbError::VersionUnsupported { server: "MariaDB 10.5.27".into(), needed: "MariaDB 10.6".into() })
    );
    assert_eq!(
        refused((0, 0, 0), false),
        Some(DbError::VersionUnsupported { server: "MySQL (unknown version)".into(), needed: "MySQL 8.0".into() })
    );
    for (version, mariadb) in [((8, 0, 0), false), ((8, 4, 6), false), ((9, 7, 2), false), ((10, 6, 0), true)] {
        assert_eq!(refused(version, mariadb), None, "{version:?}");
    }
}

#[test]
fn the_lock_wait_limit_is_the_query_sessions_and_the_idle_limit_every_sessions() {
    let q = Settings {
        role: SessionRole::Query,
        read_only: false,
        select_limit: None,
        lock_wait: Some(5),
        wait_timeout: Some(360),
    };
    let sql = init_sql(&names(&MYSQL_84), &q);
    assert!(
        sql.ends_with(
            ", SESSION lock_wait_timeout = 5, SESSION innodb_lock_wait_timeout = 5, SESSION wait_timeout = 360"
        ),
        "{sql}"
    );
    let meta = Settings { role: SessionRole::Meta, ..q };
    let sql = init_sql(&names(&MYSQL_84), &meta);
    // The metadata session keeps its own, shorter limit.
    assert!(!sql.contains("innodb_lock_wait_timeout"), "{sql}");
    assert!(sql.contains("SESSION lock_wait_timeout = 2"), "{sql}");
    assert!(sql.contains("SESSION wait_timeout = 360"), "{sql}");
    let none = Settings { lock_wait: None, wait_timeout: None, ..q };
    assert!(!init_sql(&names(&MYSQL_84), &none).contains("wait_timeout"));
    assert_eq!(whole_secs(std::time::Duration::from_millis(1500)), 2);
    assert_eq!(whole_secs(std::time::Duration::from_millis(1)), 1);
    assert_eq!(whole_secs(std::time::Duration::from_secs(300)), 300);
}

#[test]
fn a_lock_wait_past_the_limit_and_an_idle_close_are_told_apart_from_other_errors() {
    let wait = server_error(1205, "HY000", "Lock wait timeout exceeded; try restarting transaction");
    assert_eq!(
        wait,
        DbError::LockTimeout("ERROR 1205 (HY000): Lock wait timeout exceeded; try restarting transaction".into())
    );
    assert!(
        matches!(server_error(4031, "HY000", "idle"), DbError::IdleSessionTimeout(m) if m == "ERROR 4031 (HY000): idle")
    );
    // `NOWAIT` did not wait: a lock not waited for.
    assert!(matches!(server_error(3572, "HY000", "nowait"), DbError::LockBusy(m) if m == "ERROR 3572 (HY000): nowait"));
}

#[test]
fn one_set_sets_the_session_up_by_role() {
    let q = Settings {
        role: SessionRole::Query,
        read_only: false,
        select_limit: Some(501),
        lock_wait: None,
        wait_timeout: None,
    };
    assert_eq!(
        init_sql(&names(&MYSQL_84), &q),
        "SET NAMES utf8mb4, SESSION session_track_system_variables = \
         'sql_mode,transaction_read_only,sql_select_limit,time_zone,character_set_results,character_set_connection,\
         character_set_client,transaction_isolation', \
         SESSION session_track_schema = ON, SESSION sql_mode = @@SESSION.sql_mode, \
         SESSION time_zone = @@SESSION.time_zone, \
         SESSION character_set_results = @@SESSION.character_set_results, \
         SESSION character_set_connection = @@SESSION.character_set_connection, \
         SESSION character_set_client = @@SESSION.character_set_client, \
         SESSION transaction_isolation = @@SESSION.transaction_isolation, SESSION autocommit = 1, \
         SESSION sql_select_limit = 501"
    );
    let ro = Settings { read_only: true, ..q };
    assert!(
        init_sql(&names(&MYSQL_84), &ro)
            .ends_with(", SESSION sql_select_limit = 501, SESSION transaction_read_only = ON")
    );
    let meta =
        Settings { role: SessionRole::Meta, read_only: false, select_limit: None, lock_wait: None, wait_timeout: None };
    assert!(
        init_sql(&names(&MYSQL_84), &meta).ends_with(
            ", SESSION lock_wait_timeout = 2, SESSION max_execution_time = 10000, SESSION sql_quote_show_create = 1, \
             SESSION transaction_read_only = ON"
        ),
        "{}",
        init_sql(&names(&MYSQL_84), &meta)
    );
    let maria = Greeting { mariadb: true, handshake: Version::new(10, 11, 6) };
    let sql = init_sql(&names(&maria), &meta);
    assert!(sql.contains("'sql_mode,tx_read_only,sql_select_limit,time_zone,"), "{sql}");
    assert!(sql.contains(",tx_isolation', ") && sql.contains("SESSION tx_isolation = @@SESSION.tx_isolation"), "{sql}");
    let maria_11 = Greeting { mariadb: true, handshake: Version::new(11, 4, 2) };
    let newer = init_sql(&names(&maria_11), &meta);
    assert!(newer.contains("SESSION transaction_isolation = @@SESSION.transaction_isolation"), "{newer}");
    assert!(
        sql.ends_with(
            ", SESSION max_statement_time = 10, SESSION sql_quote_show_create = 1, SESSION tx_read_only = ON"
        ),
        "{sql}"
    );
    let maria = Greeting { mariadb: true, handshake: Version::new(11, 4, 2) };
    assert!(init_sql(&names(&maria), &ro).ends_with(", SESSION transaction_read_only = ON"));
}

#[test]
fn the_mode_follows_the_sql_mode_the_version_and_the_server() {
    let tracked =
        |mode: &str| Tracked { sql_mode: Some(mode.into()), client_charset: Some("utf8mb4".into()), ..Tracked::utf8() };
    assert_eq!(
        tracked("").mode(dollar_quotes(&MYSQL_84)),
        MySqlMode { dollar_quotes: DollarQuotes::Read, ..MySqlMode::default() }
    );
    let ansi = tracked("REAL_AS_FLOAT,PIPES_AS_CONCAT,ANSI_QUOTES,IGNORE_SPACE,ONLY_FULL_GROUP_BY,ANSI");
    assert!(ansi.mode(dollar_quotes(&MYSQL_84)).ansi_quotes);
    assert!(!ansi.mode(dollar_quotes(&MYSQL_84)).no_backslash_escapes);
    // `IGNORE_SPACE` (which `ANSI` has): only as reported; not known reads as off.
    assert!(
        ansi.mode(dollar_quotes(&MYSQL_84)).ignore_space
            && tracked("IGNORE_SPACE").mode(dollar_quotes(&MYSQL_84)).ignore_space
    );
    assert!(
        !tracked("").mode(dollar_quotes(&MYSQL_84)).ignore_space
            && !Tracked::utf8().mode(dollar_quotes(&MYSQL_84)).ignore_space
    );
    assert!(!tracked("NO_IGNORE_SPACE_X").mode(dollar_quotes(&MYSQL_84)).ignore_space);
    assert!(tracked("STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES").mode(dollar_quotes(&MYSQL_84)).no_backslash_escapes);
    // A flag is matched whole.
    assert!(!tracked("NO_ANSI_QUOTES_X").mode(dollar_quotes(&MYSQL_84)).ansi_quotes);
    let mysql80 = Greeting { mariadb: false, handshake: Version::new(8, 0, 45) };
    assert_eq!(tracked("").mode(dollar_quotes(&mysql80)).dollar_quotes, DollarQuotes::NotRead);
    let maria_server = Greeting { mariadb: true, handshake: Version::new(11, 4, 2) };
    let maria = tracked("").mode(dollar_quotes(&maria_server));
    assert_eq!(maria.dollar_quotes, DollarQuotes::NotRead);
    // Which server it is: the read check counts only the functions MariaDB provides as built-ins.
    assert_eq!(crate::engine::dialect(&maria_server, maria), Dialect::MariaDb(maria));
    let mode = tracked("").mode(dollar_quotes(&MYSQL_84));
    assert_eq!(crate::engine::dialect(&MYSQL_84, mode), Dialect::MySql(mode));
    let mode = tracked("").mode(dollar_quotes(&mysql80));
    assert_eq!(crate::engine::dialect(&mysql80, mode), Dialect::MySql(mode));
}

/// The client character set the session reads its text in follows what the server reported or
/// answered: one the lexer reads as the server does reads the text; another one, or one not known
/// (not reported yet, or forgotten after code of the server's ran), makes the text foreign.
#[test]
fn the_mode_follows_the_client_charset() {
    let with = |cs: Option<&str>| Tracked { client_charset: cs.map(str::to_string), ..Tracked::utf8() };
    let foreign = |t: &Tracked| t.mode(DollarQuotes::NotRead).foreign_charset;
    for cs in ["utf8mb4", "utf8mb3", "utf8", "UTF8MB4"] {
        assert!(!foreign(&with(Some(cs))), "{cs}");
    }
    for cs in
        ["latin1", "ascii", "binary", "gbk", "sjis", "big5", "cp932", "euckr", "utf16", "", SessionValues::UNKNOWN]
    {
        assert!(foreign(&with(Some(cs))), "{cs}");
    }
    assert!(foreign(&with(None)));
    let mut t = with(Some("utf8mb4"));
    t.forget_values();
    assert!(foreign(&t));
    t.set_asked(("".into(), "SYSTEM".into(), "utf8mb4".into(), "utf8mb4".into(), "utf8mb4".into()));
    assert!(!foreign(&t));
    t.set_asked(("".into(), "SYSTEM".into(), "utf8mb4".into(), "utf8mb4".into(), "gbk".into()));
    assert!(foreign(&t));
    assert!(ASK_VALUES.ends_with("@@SESSION.character_set_client"));
    assert!(ask_unreported(&names(&MYSQL_84)).ends_with("@@SESSION.character_set_client"));
}

/// The statements that may set the client character set, in any case and form, which the session
/// asks about when the server did not report it; others are not asked about.
#[test]
fn statements_that_may_set_the_client_charset_are_told() {
    for sql in [
        "SET NAMES gbk",
        "set names 'sjis' collate sjis_bin",
        "SET CHARACTER SET big5",
        "SET CHARSET cp932",
        "SET SESSION character_set_client = gbk",
        "SET @@session.character_set_client = 'gbk'",
        "SET @@character_set_client = gbk",
        "SET LOCAL character_set_client = gbk, sql_mode = ''",
        "  -- note\n  /* more */ SET NAMES gbk",
        "/*!40101 SET NAMES utf8mb4 */",
        "/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */",
        "/*M!100100 SET NAMES utf8mb4 */",
    ] {
        assert!(may_set_client_charset(sql), "{sql}");
    }
    for sql in [
        "SELECT 1",
        "SET sql_mode = ''",
        "SET autocommit = 1",
        "UPDATE t SET a = 1",
        "SELECT SQL_CALC_FOUND_ROWS names FROM t LIMIT 1",
        "SELECT character_id FROM t",
        "INSERT INTO t (names) VALUES ('x')",
        "CREATE TABLE t (a varchar(8)) DEFAULT CHARSET=utf8mb4",
        "-- SET NAMES gbk\nSELECT names FROM t",
        "/* SET NAMES gbk */ SELECT 1",
        "SETTINGS names",
    ] {
        assert!(!may_set_client_charset(sql), "{sql}");
    }
}

#[test]
fn the_target_comes_from_the_fields_or_a_mysql_url() {
    let cfg = ConnectionConfig {
        driver: "mysql".into(),
        host: "db".into(),
        port: 3307,
        user: "u".into(),
        password: "pw".into(),
        database: String::new(),
        ..ConnectionConfig::default()
    };
    let t = Target::of(&cfg).unwrap();
    assert_eq!((t.host.as_str(), t.port, t.database.as_deref()), ("db", 3307, None));
    let url = |dsn: &str| ConnectionConfig { dsn: Some(dsn.into()), password: String::new(), ..cfg.clone() };
    let t = Target::of(&url("mysql://a:secret@h/shop")).unwrap();
    assert_eq!((t.host.as_str(), t.port, t.password.as_str()), ("h", 3306, "secret"));
    assert_eq!(t.database.as_deref(), Some("shop"));
    assert!(Target::of(&url("mysql://h;user=a;password=x")).is_err_and(|e| e.raw().contains("something else")));
    assert!(matches!(Target::of(&url("postgres://h/db")), Err(DbError::Settings(_))));
    assert!(matches!(Target::of(&url("mysql://h/db?ssl-mode=REQUIRED")), Err(DbError::Settings(_))));
}

#[test]
fn server_errors_read_as_the_mysql_client_shows_them() {
    let server = |code, state: &str, message: &str| {
        mysql_async::Error::Server(mysql_async::ServerError {
            code,
            message: message.to_string(),
            state: state.to_string(),
        })
    };
    assert_eq!(
        my_error(&server(1146, "42S02", "Table 'shop.x' doesn't exist")),
        DbError::Server("ERROR 1146 (42S02): Table 'shop.x' doesn't exist".into())
    );
    assert_eq!(
        my_error(&server(3159, "HY000", "Connections using insecure transport are prohibited")),
        DbError::TlsRequired
    );
    // A refused login may be a wrong password (a prompt can help) or an account that requires
    // TLS: the wording says both.
    let denied = "ERROR 1045 (28000): Access denied for user 'u'@'h' (using password: YES)";
    assert_eq!(
        connect_error(&server(1045, "28000", "Access denied for user 'u'@'h' (using password: YES)")),
        (DbError::AccessDenied(denied.into()), true)
    );
    assert!(!connect_error(&server(1049, "42000", "Unknown database 'x'")).1);
}

/// The first packet a MySQL 8.4 server sends (protocol 10), offering every capability.
fn server_greeting() -> Vec<u8> {
    let mut p = vec![10];
    p.extend_from_slice(b"8.4.0\0");
    p.extend_from_slice(&7u32.to_le_bytes());
    p.extend_from_slice(b"abcdefgh");
    p.push(0);
    p.extend_from_slice(&[0xff, 0xff]);
    p.push(255);
    p.extend_from_slice(&2u16.to_le_bytes());
    p.extend_from_slice(&[0xff, 0xff]);
    p.push(21);
    p.extend_from_slice(&[0; 10]);
    p.extend_from_slice(b"ijklmnopqrst\0");
    p.extend_from_slice(b"caching_sha2_password\0");
    let mut packet = vec![p.len() as u8, (p.len() >> 8) as u8, 0, 0];
    packet.extend_from_slice(&p);
    packet
}

#[tokio::test]
async fn the_client_never_asks_for_multi_statements_nor_local_files() {
    let cfg = ConnectionConfig {
        driver: "mysql".into(),
        user: "u".into(),
        password: "s3cret-Pass-zz".into(),
        ..Default::default()
    };
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-q-test", &Route::new("127.0.0.1", 3306, None));
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let login = tokio::spawn(Conn::connect_with_stream(opts, Box::new(client)));
    server.write_all(&server_greeting()).await.unwrap();
    let mut header = [0u8; 4];
    server.read_exact(&mut header).await.unwrap();
    let len = usize::from(header[0]) | usize::from(header[1]) << 8 | usize::from(header[2]) << 16;
    let mut response = vec![0; len];
    server.read_exact(&mut response).await.unwrap();
    let caps = u32::from_le_bytes(response[..4].try_into().unwrap());
    const MULTI_STATEMENTS: u32 = 1 << 16;
    const LOCAL_FILES: u32 = 1 << 7;
    const SESSION_TRACK: u32 = 1 << 23;
    const CONNECT_ATTRS: u32 = 1 << 20;
    assert_eq!(caps & MULTI_STATEMENTS, 0, "{caps:#x}");
    assert_eq!(caps & LOCAL_FILES, 0, "{caps:#x}");
    assert_ne!(caps & SESSION_TRACK, 0, "{caps:#x}");
    assert_ne!(caps & CONNECT_ATTRS, 0, "the program name goes with the login: {caps:#x}");
    // The password itself is not in the response (a scramble of it is).
    assert!(!response.windows(14).any(|w| w == b"s3cret-Pass-zz"));
    drop(server);
    assert!(login.await.unwrap().is_err());
}

/// A 2048-bit RSA public key, as MySQL writes `public_key.pem` (SubjectPublicKeyInfo).
const KEY_2048: &str = "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAs7uesYv+jCjfQLX/mnir\nNMpG8TBaLvuQ1Fgv3j/4ipvicNTp+Ft9h7uAdntx//JbZOFe1iu/0IhP/r77pbYQ\nLwJSvozvsJ3AJW/J7ZMTLJ5c4RfciGUUz2ec7W6FKVNDqhASZmXSNhgAiEx7nEFM\nMEhuntdG/HpqvDebbleNmJlGJwpfDiGmeteYQTAv/3I965LS4njdMkV2asMPN5JV\n+v6visukUX0tlXxm/kaKMQBgyt369mAVCfQG9nRCgsQu1pmS4jZS573aCCFkv5Ql\nV9BJoVLx22kBsyDRsu9XjrotHMQNZ16kiw4Pz8IERxgau+7hzMOY40CLaaq0Gac0\ntwIDAQAB\n-----END PUBLIC KEY-----";

/// The same key as PKCS#1 (`BEGIN RSA PUBLIC KEY`).
const KEY_2048_PKCS1: &str = "-----BEGIN RSA PUBLIC KEY-----\nMIIBCgKCAQEAs7uesYv+jCjfQLX/mnirNMpG8TBaLvuQ1Fgv3j/4ipvicNTp+Ft9\nh7uAdntx//JbZOFe1iu/0IhP/r77pbYQLwJSvozvsJ3AJW/J7ZMTLJ5c4RfciGUU\nz2ec7W6FKVNDqhASZmXSNhgAiEx7nEFMMEhuntdG/HpqvDebbleNmJlGJwpfDiGm\neteYQTAv/3I965LS4njdMkV2asMPN5JV+v6visukUX0tlXxm/kaKMQBgyt369mAV\nCfQG9nRCgsQu1pmS4jZS573aCCFkv5QlV9BJoVLx22kBsyDRsu9XjrotHMQNZ16k\niw4Pz8IERxgau+7hzMOY40CLaaq0Gac0twIDAQAB\n-----END RSA PUBLIC KEY-----";

/// A 1024-bit key: too short.
const KEY_1024: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDAS8fAqHSwujc73UowjnpXpYzH\nEdF8DqudUhOFtsdjpNpseUgfJNUuCy49Um4Uv+wSt4qmBKZ+U/TyrdTfUuY2dycC\nVs+bpdCBN8sNE4OcWs8AA9Qag7BfkdsZzYvx81W8/DnuaA8Bsvt+GQbkPfCEz5hm\nX7f2Lc14FueKgUBcxwIDAQAB\n-----END PUBLIC KEY-----";

/// A key file with `text` in a directory of its own; returns its path.
fn key_file(name: &str, text: &str) -> String {
    let dir = std::env::temp_dir().join(format!("datarig-mysql-key-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("key.pem");
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().into_owned()
}

/// A server packet: its length, sequence number `seq` and `payload`.
fn packet(seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![payload.len() as u8, (payload.len() >> 8) as u8, 0, seq];
    p.extend_from_slice(payload);
    p
}

/// The client's next packet (`None`: it closed the connection instead).
async fn read_packet(server: &mut tokio::io::DuplexStream) -> Option<Vec<u8>> {
    read_packet_within(server, std::time::Duration::from_secs(5)).await
}

/// [`read_packet`], waited for up to `wait`.
async fn read_packet_within(server: &mut tokio::io::DuplexStream, wait: std::time::Duration) -> Option<Vec<u8>> {
    let mut header = [0u8; 4];
    let read = tokio::time::timeout(wait, server.read_exact(&mut header)).await;
    read.expect("the client neither answers nor closes").ok()?;
    let len = usize::from(header[0]) | usize::from(header[1]) << 8 | usize::from(header[2]) << 16;
    let mut payload = vec![0; len];
    server.read_exact(&mut payload).await.ok()?;
    Some(payload)
}

/// A `caching_sha2_password` login of `cfg` (over a stream of `route`'s kind, opened here) to
/// a mock server that answers its scramble with `answer` (`[1, 4]`: the full exchange, the
/// account is not in the server's cache; `[1, 3]`: a cached account). What the client sent
/// next (`None`: nothing, it closed), and how its login ended once the server stopped.
async fn login(cfg: &ConnectionConfig, route: &Route, answer: &[u8]) -> (Option<Vec<u8>>, Result<(), DbError>) {
    login_keyed(cfg, route, answer, None).await
}

/// [`login`], with the server answering the client's request for its key (`[2]`) with the
/// packet `key`; what the client sent after that.
async fn login_keyed(
    cfg: &ConnectionConfig,
    route: &Route,
    answer: &[u8],
    key: Option<&[u8]>,
) -> (Option<Vec<u8>>, Result<(), DbError>) {
    let opts = Target::of(cfg).unwrap().opts(None, "datarig-key-test", route);
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let login = tokio::spawn(Conn::connect_with_stream(opts, Box::new(client)));
    server.write_all(&server_greeting()).await.unwrap();
    read_packet(&mut server).await.expect("the handshake response");
    server.write_all(&packet(2, answer)).await.unwrap();
    if answer == [1, 3] {
        // A cached account: OK, and the login is done.
        server.write_all(&packet(3, &[0, 0, 0, 2, 0, 0, 0])).await.unwrap();
    }
    let mut sent = match answer {
        [1, 4] => read_packet(&mut server).await,
        _ => None,
    };
    if let (Some(key), Some([2])) = (key, sent.as_deref()) {
        server.write_all(&packet(4, key)).await.unwrap();
        sent = read_packet(&mut server).await;
    }
    // A cached login ends here; any other ends with the stream.
    if answer != [1, 3] {
        drop(server);
    }
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), login).await.expect("the login ends");
    (sent, ended.unwrap().map(drop).map_err(|e| connect_error(&e).0))
}

fn mysql(host: &str) -> ConnectionConfig {
    ConnectionConfig {
        driver: "mysql".into(),
        host: host.into(),
        user: "u".into(),
        password: "s3cret-Pass-zz".into(),
        ..Default::default()
    }
}

/// Directly to another machine: the client never asks for the server's key (it would come
/// over the same unencrypted connection) and fails before anything about the password is
/// sent, unless the profile allows it.
#[tokio::test]
async fn a_direct_login_to_another_machine_never_asks_the_server_for_its_key() {
    let cfg = mysql("db.example.com");
    let route = Route::new(&cfg.host, 3306, None);
    let (sent, ended) = login(&cfg, &route, &[1, 4]).await;
    assert_eq!(sent, None, "nothing after the request for the full exchange");
    assert_eq!(ended, Err(DbError::KeyRetrievalRefused));
    // Not about the password: no prompt.
    let refused = mysql_async::Error::Driver(mysql_async::DriverError::PublicKeyRetrievalDisabled);
    assert_eq!(connect_error(&refused), (DbError::KeyRetrievalRefused, false));
    // The profile allows it.
    let allowed = ConnectionConfig { allow_public_key_retrieval: true, ..cfg };
    assert_eq!(login(&allowed, &route, &[1, 4]).await.0, Some(vec![2]));
}

/// A loopback server and one behind an SSH tunnel are still asked for their key.
#[tokio::test]
async fn loopback_and_tunnelled_logins_ask_the_server_for_its_key() {
    for host in ["localhost", "127.0.0.1", "::1"] {
        let cfg = mysql(host);
        let (sent, _) = login(&cfg, &Route::new(host, 3306, None), &[1, 4]).await;
        assert_eq!(sent, Some(vec![2]), "{host}");
    }
    let cfg = mysql("db.internal");
    let tunnel = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(TcpDialer::default()))));
    assert_eq!(login(&cfg, &tunnel, &[1, 4]).await.0, Some(vec![2]));
}

/// With the profile's key file the password is encrypted with that key at once: the server
/// is never asked for one, on any route.
#[tokio::test]
async fn a_pinned_server_key_is_used_and_the_server_is_never_asked_for_one() {
    let path = key_file("pinned", KEY_2048);
    for host in ["db.example.com", "127.0.0.1"] {
        let cfg = ConnectionConfig { server_public_key_file: Some(path.clone()), ..mysql(host) };
        let (sent, _) = login(&cfg, &Route::new(host, 3306, None), &[1, 4]).await;
        let sent = sent.expect("the encrypted password");
        // RSA with a 2048-bit key: 256 bytes, and never the password itself.
        assert_eq!(sent.len(), 256, "{host}: {sent:?}");
        assert!(!sent.windows(14).any(|w| w == b"s3cret-Pass-zz"));
    }
}

/// RSA-OAEP with a 2048-bit key takes 214 bytes: the password and the zero byte the client
/// ends it with. A longer password is refused before anything about it is sent (mysql_common
/// would panic, and take the session's task with it), with the profile's key and with one the
/// server sends.
#[tokio::test]
async fn a_password_too_long_for_the_server_key_is_refused() {
    let path = key_file("long", KEY_2048);
    let pinned = |password: String| ConnectionConfig {
        server_public_key_file: Some(path.clone()),
        password,
        ..mysql("db.example.com")
    };
    let route = Route::new("db.example.com", 3306, None);
    let (sent, _) = login(&pinned("p".repeat(213)), &route, &[1, 4]).await;
    assert_eq!(sent.map(|s| s.len()), Some(256), "213 bytes fit");
    let (sent, ended) = login(&pinned("p".repeat(214)), &route, &[1, 4]).await;
    assert_eq!(sent, None);
    assert_eq!(ended, Err(DbError::PasswordTooLong { max: 213 }));
    // Bytes, not characters: 72 Hangul syllables are 216 bytes.
    let (sent, ended) = login(&pinned("\u{D55C}".repeat(72)), &route, &[1, 4]).await;
    assert_eq!((sent, ended), (None, Err(DbError::PasswordTooLong { max: 213 })));
    let mut key = vec![1];
    key.extend_from_slice(KEY_2048.as_bytes());
    let loopback = Route::new("127.0.0.1", 3306, None);
    let asked = |password: String| ConnectionConfig { password, ..mysql("127.0.0.1") };
    let (sent, _) = login_keyed(&asked("p".repeat(213)), &loopback, &[1, 4], Some(&key)).await;
    assert_eq!(sent.map(|s| s.len()), Some(256));
    let (sent, ended) = login_keyed(&asked("p".repeat(214)), &loopback, &[1, 4], Some(&key)).await;
    assert_eq!((sent, ended), (None, Err(DbError::PasswordTooLong { max: 213 })));
    let refused = mysql_async::Error::Driver(mysql_async::DriverError::PasswordTooLongForKey { max: 213 });
    assert_eq!(connect_error(&refused), (DbError::PasswordTooLong { max: 213 }, false));
}

/// A server that answers the request for its key without one ends the login with an error.
#[tokio::test]
async fn an_empty_key_packet_from_the_server_is_an_error() {
    let cfg = mysql("127.0.0.1");
    let route = Route::new("127.0.0.1", 3306, None);
    for key in [&[][..], &[1][..]] {
        let (sent, ended) = login_keyed(&cfg, &route, &[1, 4], Some(key)).await;
        assert_eq!(sent, None, "{key:?}");
        assert!(matches!(ended, Err(DbError::Connection(_))), "{key:?}: {ended:?}");
    }
}

/// A key the server sends is checked as the profile's key file is (an RSA public key in PEM
/// of 2048 bits or more) before the password is encrypted with it: anything else ends the
/// login with an error (mysql_common would panic on a malformed one), and nothing about the
/// password is sent.
#[tokio::test]
async fn a_malformed_key_from_the_server_is_an_error() {
    let cfg = mysql("127.0.0.1");
    let route = Route::new("127.0.0.1", 3306, None);
    let bad = [
        "garbage".to_string(),
        KEY_1024.into(),
        KEY_2048.replace("MIIBIjAN", "MIIBIjAn"),
        KEY_2048.replace("twIDAQAB", "twIDAQA"),
        KEY_2048.replace("-----END PUBLIC KEY-----", ""),
        "-----BEGIN PUBLIC KEY-----\nMAA=\n-----END PUBLIC KEY-----".into(),
    ];
    for (i, text) in bad.iter().enumerate() {
        let mut key = vec![1];
        key.extend_from_slice(text.as_bytes());
        let (sent, ended) = login_keyed(&cfg, &route, &[1, 4], Some(&key)).await;
        assert_eq!((sent, ended), (None, Err(DbError::ServerKeyInvalid)), "{i}");
    }
    let invalid = mysql_async::Error::Driver(mysql_async::DriverError::InvalidServerPublicKey);
    assert_eq!(connect_error(&invalid), (DbError::ServerKeyInvalid, false));
}

/// A relative key file is refused when the session opens (it would be read from wherever
/// datarig was started); `~/` is the home directory.
#[test]
fn a_relative_server_key_file_is_refused() {
    let target = |path: &str| Target::of(&ConnectionConfig { server_public_key_file: Some(path.into()), ..mysql("h") });
    for path in ["keys/x.pem", "key.pem", "./key.pem", "~key.pem"] {
        assert_eq!(target(path).err(), Some(DbError::ServerKeyPathRelative(path.into())), "{path}");
    }
    assert!(matches!(target("~/datarig-no-such-key.pem"), Err(DbError::ServerKeyFile { fault: Some(_), .. })));
}

/// A cached account logs in without any key, everywhere.
#[tokio::test]
async fn a_cached_login_needs_no_key() {
    let cfg = mysql("db.example.com");
    let (_, ended) = login(&cfg, &Route::new(&cfg.host, 3306, None), &[1, 3]).await;
    assert_eq!(ended, Ok(()));
}

/// The key file is read when the session opens: one that cannot be read, or that is not an
/// RSA public key of 2048 bits or more, is a settings error that names it.
#[test]
fn the_server_key_file_must_be_an_rsa_public_key() {
    let target = |path: &str| Target::of(&ConnectionConfig { server_public_key_file: Some(path.into()), ..mysql("h") });
    assert!(target(&key_file("pkcs8", KEY_2048)).is_ok());
    assert!(target(&key_file("pkcs1", KEY_2048_PKCS1)).is_ok());
    let missing = key_file("missing", KEY_2048).replace("key.pem", "none.pem");
    assert!(
        matches!(target(&missing), Err(DbError::ServerKeyFile { ref path, fault: Some(_) }) if *path == missing),
        "{:?}",
        target(&missing).err()
    );
    let not_a_key = [
        String::new(),
        "hello".into(),
        KEY_1024.into(),
        KEY_2048.replace("MIIBIjAN", "MIIBIjAn"),
        KEY_2048.replace("twIDAQAB", "twIDAQA"),
        KEY_2048.replace("-----END PUBLIC KEY-----", ""),
        "-----BEGIN PUBLIC KEY-----\nMAA=\n-----END PUBLIC KEY-----".into(),
        "-----BEGIN PUBLIC KEY-----\n-----END PUBLIC KEY-----".into(),
    ];
    for (i, text) in not_a_key.iter().enumerate() {
        let path = key_file(&format!("bad{i}"), text);
        assert!(
            matches!(target(&path), Err(DbError::ServerKeyFile { fault: None, .. })),
            "{i}: {:?}",
            target(&path).err()
        );
    }
}

/// The session's values are known once the server reported its time zone and both character
/// sets; the one that is not `utf8mb4` is the one that matters.
#[test]
fn session_values_are_known_only_as_reported() {
    let mut t = Tracked::utf8();
    assert_eq!(t.values(), None, "nothing reported: not known");
    t.time_zone = Some("SYSTEM".into());
    t.results_charset = Some("utf8mb4".into());
    assert_eq!(t.values(), None, "the connection's character set not reported");
    t.connection_charset = Some("utf8mb4".into());
    let v = |t: &Tracked| t.values().map(|v| (v.time_zone, v.charset));
    assert_eq!(v(&t), Some(("SYSTEM".into(), "utf8mb4".into())));
    t.connection_charset = Some("latin1".into());
    assert_eq!(v(&t), Some(("SYSTEM".into(), "latin1".into())));
    t.results_charset = Some("utf8mb3".into());
    assert_eq!(v(&t), Some(("SYSTEM".into(), "utf8mb3".into())));
    t.results_charset = Some("NULL".into());
    assert_eq!(v(&t), Some(("SYSTEM".into(), "binary".into())));
}

/// What the session asks after server code ran replaces what it had; a failed question leaves
/// the values unknown (no fixed zone, no UTF-8), never the old ones.
#[test]
fn asked_values_replace_the_old_and_a_failed_question_forgets_them() {
    let mut t = Tracked::utf8();
    t.set_asked(("NO_BACKSLASH_ESCAPES".into(), "+09:00".into(), "latin1".into(), "utf8mb4".into(), "utf8mb4".into()));
    assert_eq!(t.sql_mode.as_deref(), Some("NO_BACKSLASH_ESCAPES"));
    assert_eq!(t.values().map(|v| (v.time_zone, v.charset)), Some(("+09:00".into(), "latin1".into())));
    t.forget_values();
    assert_eq!(t.values().map(|v| (v.time_zone, v.charset)), Some(("unknown".into(), "unknown".into())));
}

/// The isolation level is known only as the server reported it, by either of its names, and
/// not while the next transaction may run in another.
#[test]
fn the_isolation_level_is_known_only_as_reported() {
    use datarig_core::driver::Isolation;
    let mut t = Tracked::utf8();
    assert_eq!(t.isolation(), None, "nothing reported: not known");
    t.isolation = Some("REPEATABLE-READ".into());
    assert_eq!(t.isolation(), Some(Isolation::RepeatableRead));
    t.isolation = Some("serializable".into());
    assert_eq!(t.isolation(), Some(Isolation::Serializable));
    t.isolation = Some("READ-COMMITTED".into());
    assert_eq!(t.isolation(), Some(Isolation::ReadCommitted));
    t.isolation = Some("READ-UNCOMMITTED".into());
    assert_eq!(t.isolation(), Some(Isolation::ReadUncommitted));
    t.isolation = Some("SNAPSHOT".into());
    assert_eq!(t.isolation(), None, "a level it does not know is not known");
    t.isolation = Some("REPEATABLE-READ".into());
    t.next_once = true;
    assert_eq!(t.isolation(), None, "the next transaction may run in another level");
}

/// The open transaction's level is the one it started in: a session's level set meanwhile is
/// the next one's. Knowledge lost to code of the server's stays lost past a transaction's end,
/// unlike a level set for the next transaction only.
#[test]
fn the_open_transaction_keeps_its_level() {
    use datarig_core::driver::Isolation;
    let mut t = Tracked { isolation: Some("SERIALIZABLE".into()), ..Tracked::utf8() };
    t.transaction_began();
    t.isolation = Some("READ-COMMITTED".into());
    assert_eq!(t.isolation(), Some(Isolation::Serializable), "the open one's");
    assert_eq!(t.next_isolation(), Some(Isolation::ReadCommitted));
    t.transaction_ended();
    assert_eq!(t.isolation(), Some(Isolation::ReadCommitted));
    // Settings for the next transaction only: its level is not known for it, the session's
    // after it (the session clears them as a transaction starts or ends).
    t.next_once = true;
    t.transaction_began();
    t.next_once = false;
    assert_eq!(t.isolation(), None);
    t.transaction_ended();
    assert_eq!(t.isolation(), Some(Isolation::ReadCommitted));
    // Code of the server's ran: not known, past a transaction's end too.
    t.isolation_after_code(false);
    assert_eq!(t.isolation(), None);
    t.transaction_began();
    t.transaction_ended();
    assert_eq!(t.isolation(), None, "only a report brings it back");
    t.isolation_lost = false;
    assert_eq!(t.isolation(), Some(Isolation::ReadCommitted));
    // Inside a transaction: the open one's is not known either.
    t.transaction_began();
    t.isolation_after_code(true);
    assert_eq!(t.isolation(), None);
}

/// Both names of the variable are read: MySQL's (and MariaDB's from 11.1) and older MariaDB's.
#[test]
fn isolation_names_by_server() {
    let named = |g: Greeting| names(&g).isolation_var();
    assert_eq!(named(MYSQL_84), "transaction_isolation");
    assert_eq!(named(Greeting { mariadb: true, handshake: Version::new(10, 11, 6) }), "tx_isolation");
    assert_eq!(named(Greeting { mariadb: true, handshake: Version::new(11, 1, 0) }), "transaction_isolation");
    // A session names its settings as its server's version line says, behind any greeting.
    let named_by = |g: &Greeting, line: &str| {
        let report = crate::engine::judge(g, Some(mysql_async::Value::Bytes(line.as_bytes().to_vec()))).unwrap();
        crate::engine::SessionNames::of(&crate::engine::facts(g, &report, None)).isolation_var()
    };
    let maria_11 = Greeting { mariadb: true, handshake: Version::new(11, 4, 13) };
    assert_eq!(named_by(&maria_11, "11.4.13-MariaDB"), "transaction_isolation");
    assert_eq!(named_by(&maria_11, "11.0.6-MariaDB"), "tx_isolation");
    assert_eq!(named_by(&maria_11, "8.4.6"), "transaction_isolation");
    assert_eq!(named_by(&MYSQL_84, "8.0.40"), "transaction_isolation");
    assert_eq!(named_by(&MYSQL_84, "11.4.13-MariaDB"), "transaction_isolation");
    assert_eq!(named_by(&MYSQL_84, "11.0.6-MariaDB"), "tx_isolation");
    assert_eq!(named_by(&MYSQL_84, "10.11.9-MariaDB-ubu2204"), "tx_isolation");
}

/// Which levels a server's names stand for.
#[test]
fn isolation_levels_by_name() {
    use datarig_core::driver::Isolation;
    for (name, want) in [
        ("REPEATABLE-READ", Some(Isolation::RepeatableRead)),
        ("REPEATABLE READ", Some(Isolation::RepeatableRead)),
        ("read-committed", Some(Isolation::ReadCommitted)),
        ("READ-UNCOMMITTED", Some(Isolation::ReadUncommitted)),
        ("SERIALIZABLE", Some(Isolation::Serializable)),
        ("", None),
        ("READ", None),
        ("SERIALIZABLE READ", None),
    ] {
        assert_eq!(Isolation::from_name(name), want, "{name:?}");
    }
}

/// A killer of connection 7 over `route` (nothing is sent before it is asked to).
fn killer_over(route: Route) -> Killer {
    let opts = mysql_async::Opts::from_url("mysql://datarig@127.0.0.1:1/").unwrap();
    Killer::new(route, opts, 7, Some(token()))
}

#[tokio::test]
async fn a_kill_that_cannot_reach_the_server_is_not_sent() {
    // Nothing listens on port 1: the connection to send the kill on does not open.
    let k = killer_over(Route::new("127.0.0.1", 1, None));
    k.kill_query().await;
    assert_eq!(*k.watch().borrow(), Kill::Failed(KillFailure::NotSent));
    // One that was for a statement that ended meanwhile says nothing.
    k.clear();
    k.kill_query_if(|| false).await;
    assert_eq!(*k.watch().borrow(), Kill::None);
}

#[test]
fn a_kill_of_a_run_before_never_reaches_the_next_one() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let k = killer_over(Route::new("127.0.0.1", 1, None));
    let asked = Arc::new(AtomicBool::new(true));
    let still = {
        let asked = asked.clone();
        move || asked.load(Ordering::SeqCst)
    };
    let refused = Kill::Failed(KillFailure::Refused(1095));
    // The kill of the run that is still on is kept.
    k.record(refused, &still);
    assert_eq!(*k.watch().borrow(), refused);
    // A new run begins (the request is forgotten, then the kills): what the old one's kill
    // answers after that is not kept, whenever it lands.
    asked.store(false, Ordering::SeqCst);
    k.record(refused, &still);
    k.clear();
    k.record(Kill::Taken(Instant::now()), &still);
    assert_eq!(*k.watch().borrow(), Kill::None);
    // The new run's own cancel is.
    asked.store(true, Ordering::SeqCst);
    k.record(refused, &still);
    assert_eq!(*k.watch().borrow(), refused);
}

/// A dialer that hands out the client's end of an in-memory stream, once.
struct OneStream(std::sync::Mutex<Option<tokio::io::DuplexStream>>);

impl datarig_core::transport::Dialer for OneStream {
    fn dial(
        &self,
        _host: &str,
        _port: u16,
    ) -> futures::future::BoxFuture<
        'static,
        Result<datarig_core::transport::BoxedStream, datarig_core::transport::DialError>,
    > {
        let s = self.0.lock().unwrap().take();
        Box::pin(async move {
            s.map(|s| Box::new(s) as datarig_core::transport::BoxedStream)
                .ok_or(datarig_core::transport::DialError::NotOpen)
        })
    }
}

/// A killer of connection 7 whose connection is the far end (the server's) of the result.
fn killer_on_a_fake_server() -> (Killer, tokio::io::DuplexStream) {
    let (client, server) = tokio::io::duplex(1 << 16);
    let cfg = mysql("127.0.0.1");
    let route = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(OneStream(std::sync::Mutex::new(Some(client)))))));
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-k-test", &route);
    (Killer::new(route, opts, 7, Some(token())), server)
}

/// Up to the client's login answer (the handshake response read, fast authentication next).
async fn greet(server: &mut tokio::io::DuplexStream) {
    server.write_all(&server_greeting()).await.unwrap();
    read_packet(server).await.expect("the handshake response");
}

/// Fast authentication done, the login OK.
async fn logged_in(server: &mut tokio::io::DuplexStream) {
    server.write_all(&packet(2, &[1, 3])).await.unwrap();
    server.write_all(&packet(3, &[0, 0, 0, 2, 0, 0, 0])).await.unwrap();
}

/// A text result set of one row, `values` (`None`: `NULL`), as a server answers a `SELECT`.
fn text_row(values: &[Option<&str>]) -> Vec<u8> {
    let mut packets = vec![vec![values.len() as u8]];
    packets.extend(values.iter().map(|_| column("c")));
    let mut row = Vec::new();
    for v in values {
        match v {
            Some(v) => {
                row.push(v.len() as u8);
                row.extend_from_slice(v.as_bytes());
            }
            None => row.push(0xfb),
        }
    }
    packets.push(row);
    // The result set's end (`OK` in place of `EOF`).
    packets.push(vec![0xfe, 0, 0, 0x02, 0, 0, 0]);
    packets.iter().zip(1u8..).flat_map(|(p, seq)| packet(seq, p)).collect()
}

/// The cancel's connection reads whether the server it reached confirms the session (it has
/// connection 7, as the cancel's own connection does on these fake servers): answered so.
async fn confirmed(server: &mut tokio::io::DuplexStream) {
    // A kill sent again is checked under its gate's lock: after another kill's turn.
    let check = read_packet_within(server, KILL_TIMEOUT * 3).await.expect("the check");
    assert!(check.starts_with(b"\x03SELECT CONNECTION_ID(), "), "{:?}", String::from_utf8_lossy(&check));
    server.write_all(&text_row(&[Some("7"), Some("1"), Some("7"), Some("7")])).await.unwrap();
}

/// A kill sent again whose statement answered while its connection opened is never sent: the
/// next packet the server gets is the client's goodbye, never `KILL QUERY`.
#[tokio::test]
async fn a_kill_sent_again_after_its_statement_answered_is_never_sent() {
    let (killer, mut server) = killer_on_a_fake_server();
    let gate = Gate::new();
    killer.try_again(&gate);
    greet(&mut server).await;
    // The statement answers while the kill's login goes on.
    gate.close().await;
    logged_in(&mut server).await;
    let next = read_packet(&mut server).await;
    assert!(
        next.as_deref().is_none_or(|p| p.first() != Some(&3)),
        "{:?}",
        next.map(|p| String::from_utf8_lossy(&p).into_owned())
    );
    assert_eq!(*killer.watch().borrow(), Kill::None);
}

/// Closing the gate waits for a kill being sent to be answered: none sent while the statement
/// ran can land on the session's next statement.
#[tokio::test]
async fn closing_the_gate_waits_for_a_kill_being_sent() {
    let (killer, mut server) = killer_on_a_fake_server();
    let gate = Gate::new();
    killer.try_again(&gate);
    greet(&mut server).await;
    logged_in(&mut server).await;
    confirmed(&mut server).await;
    let sent = read_packet(&mut server).await.expect("the kill");
    assert_eq!(&sent[..], b"\x03KILL QUERY 7");
    let closing = tokio::spawn({
        let gate = gate.clone();
        async move { gate.close().await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!closing.is_finished(), "waits for the kill's answer");
    server.write_all(&packet(1, &[0, 0, 0, 2, 0, 0, 0])).await.unwrap();
    let clean = tokio::time::timeout(std::time::Duration::from_secs(2), closing).await.unwrap().unwrap();
    assert!(clean, "the kill was answered");
    assert!(matches!(*killer.watch().borrow(), Kill::Taken(_)), "taken while the gate was open");
}

/// With no kill being sent, closing the gate waits for nothing.
#[tokio::test]
async fn closing_a_gate_with_no_kill_on_its_way_is_free() {
    let gate = Gate::new();
    let t0 = Instant::now();
    assert!(gate.close().await);
    assert!(t0.elapsed() < std::time::Duration::from_millis(100), "{:?}", t0.elapsed());
}

/// A kill whose answer the server holds back past a couple of seconds is still waited for:
/// the session's next statement goes only once it is answered.
#[tokio::test]
async fn closing_the_gate_waits_for_a_kill_answered_late() {
    let (killer, mut server) = killer_on_a_fake_server();
    let gate = Gate::new();
    killer.try_again(&gate);
    greet(&mut server).await;
    logged_in(&mut server).await;
    confirmed(&mut server).await;
    read_packet(&mut server).await.expect("the kill");
    let t0 = Instant::now();
    let closing = tokio::spawn({
        let gate = gate.clone();
        async move { gate.close().await }
    });
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert!(!closing.is_finished(), "still waits after 3 s");
    server.write_all(&packet(1, &[0, 0, 0, 2, 0, 0, 0])).await.unwrap();
    assert!(closing.await.unwrap(), "answered");
    assert!(t0.elapsed() >= std::time::Duration::from_secs(3));
}

/// A kill the server never answers: closing gives up once a kill may have taken its time
/// ([`KILL_TIMEOUT`]) and says so: the kill may still be carried out later, on whatever the
/// connection runs then.
#[tokio::test]
async fn a_kill_never_answered_leaves_the_gate_unclean() {
    let (killer, mut server) = killer_on_a_fake_server();
    let gate = Gate::new();
    killer.try_again(&gate);
    greet(&mut server).await;
    logged_in(&mut server).await;
    confirmed(&mut server).await;
    read_packet(&mut server).await.expect("the kill");
    let t0 = Instant::now();
    let clean = tokio::time::timeout(KILL_TIMEOUT + std::time::Duration::from_secs(2), gate.close()).await;
    assert_eq!(clean, Ok(false), "{:?}", t0.elapsed());
    assert!(t0.elapsed() < KILL_TIMEOUT + std::time::Duration::from_secs(1), "{:?}", t0.elapsed());
    drop(server);
}

/// A dialer that hands out the client's end of an in-memory stream once, and says when.
struct OneStreamSaid(std::sync::Mutex<Option<tokio::io::DuplexStream>>, Arc<tokio::sync::Notify>);

impl datarig_core::transport::Dialer for OneStreamSaid {
    fn dial(
        &self,
        _host: &str,
        _port: u16,
    ) -> futures::future::BoxFuture<
        'static,
        Result<datarig_core::transport::BoxedStream, datarig_core::transport::DialError>,
    > {
        let s = self.0.lock().unwrap().take();
        self.1.notify_one();
        Box::pin(async move {
            s.map(|s| Box::new(s) as datarig_core::transport::BoxedStream)
                .ok_or(datarig_core::transport::DialError::NotOpen)
        })
    }
}

/// A statement that answers while a kill sent again for it never gets its answer: what the
/// statement answered is the run's (an autocommitted write did commit) and comes back as it
/// is; the connection then runs nothing more, and the session is lost at its next command,
/// saying why.
#[tokio::test]
async fn a_statement_answered_while_its_kill_hangs_is_answered_then_lost() {
    use crate::link::{Link, Next};
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let dialed = Arc::new(tokio::sync::Notify::new());
    let cfg = mysql("127.0.0.1");
    let dialer = OneStreamSaid(std::sync::Mutex::new(Some(client)), dialed.clone());
    let route = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(dialer))));
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-k-test", &route);
    let killer = Killer::new(route, opts, 7, Some(token()));
    killer.record(Kill::Failed(KillFailure::Refused(1095)), || true);
    // The kill's server: the kill sent again (once the session asks again) is read, and never
    // answered.
    let written = Arc::new(tokio::sync::Notify::new());
    let kill_server = tokio::spawn({
        let written = written.clone();
        async move {
            dialed.notified().await;
            greet(&mut server).await;
            logged_in(&mut server).await;
            confirmed(&mut server).await;
            let kill = read_packet(&mut server).await;
            written.notify_one();
            tokio::time::sleep(KILL_TIMEOUT * 2).await;
            kill
        }
    });
    let (client, _session_server) = tokio::io::duplex(1 << 16);
    let (wire, mut stream) = crate::wire::Wire::new(Box::new(client));
    let (_commands, rx) = tokio::sync::mpsc::unbounded_channel();
    let (events, _events) = tokio::sync::mpsc::unbounded_channel();
    let mut link = Link::new(rx, wire);
    link.serving(&events, 1);
    // The statement answers once the kill is on its way.
    let answered = link.guard(Some(&killer), async {
        written.notified().await;
        42
    });
    let answered = tokio::time::timeout(KILL_TIMEOUT * 3, answered).await.expect("the wait ends");
    assert!(matches!(answered, Ok(42)), "the statement's own answer");
    let next = tokio::time::timeout(std::time::Duration::from_secs(1), link.next()).await.expect("at once");
    assert!(matches!(next, Next::Lost(DbError::CancelNotTaken(CancelFailure::StopPending(KILL_TIMEOUT)))));
    assert!(stream.write_all(b"next").await.is_err(), "the connection is cut");
    kill_server.abort();
}

/// A kill that could not be sent keeps why (here the server's port refuses the connection), so
/// the session that gives up on it says why, not just that it could not reach the server.
#[tokio::test]
async fn a_kill_not_sent_keeps_why() {
    let killer = Killer::new(
        Route::new("127.0.0.1", 1, None),
        mysql_async::Opts::from_url("mysql://datarig@127.0.0.1:1/").unwrap(),
        7,
        Some(token()),
    );
    killer.kill_query().await;
    assert_eq!(*killer.watch().borrow(), Kill::Failed(KillFailure::NotSent));
    match killer.not_sent() {
        datarig_core::driver::CancelFailure::NotSent(why) => {
            assert!(matches!(*why, DbError::Connection(_) | DbError::Transport(_)), "{why:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// A column definition of a text column `name` (protocol 41).
fn column(name: &str) -> Vec<u8> {
    let mut p = Vec::new();
    for s in ["def", "shop", "t", "t", name, name] {
        p.push(s.len() as u8);
        p.extend_from_slice(s.as_bytes());
    }
    p.push(0x0c);
    p.extend_from_slice(&255u16.to_le_bytes());
    p.extend_from_slice(&1020u32.to_le_bytes());
    p.push(0xfd);
    p.extend_from_slice(&[0, 0, 0, 0, 0]);
    p
}

/// A procedure's answer that comes in several packets: a result set's head (one column), then
/// its `rows` and the `OK` that ends the call.
fn call_answer(rows: &[&str]) -> (Vec<u8>, Vec<u8>) {
    let mut packets = vec![vec![1], column("v")];
    for r in rows {
        let mut row = vec![r.len() as u8];
        row.extend_from_slice(r.as_bytes());
        packets.push(row);
    }
    // The result set's end (`OK` in place of `EOF`), more results to come; then the call's.
    packets.push(vec![0xfe, 0, 0, 0x0a, 0, 0, 0]);
    packets.push(vec![0, 0, 0, 0x02, 0, 0, 0]);
    let mut wire = packets.iter().zip(1u8..).map(|(p, seq)| packet(seq, p));
    let head = wire.by_ref().take(2).flatten().collect();
    (head, wire.flatten().collect())
}

/// A procedure whose result set comes in several packets answers while a kill sent again for it
/// never gets its answer, its rows only after the session gave up on that answer: its rows and
/// its end are read and are the run's, never cut short; no
/// request follows it on the connection, and the session is lost at its next command, saying
/// that the kill was sent and not answered.
#[tokio::test(start_paused = true)]
async fn a_result_answered_while_its_kill_hangs_is_read_to_its_end_then_the_session_is_lost() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    // The kill's server: the kill sent again is read, and never answered.
    let (kill_client, mut kill_server) = tokio::io::duplex(1 << 16);
    let dialed = Arc::new(tokio::sync::Notify::new());
    let cfg = mysql("127.0.0.1");
    let dialer = OneStreamSaid(std::sync::Mutex::new(Some(kill_client)), dialed.clone());
    let route = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(dialer))));
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-q-test", &route);
    let killer = Killer::new(route, opts.clone(), 7, Some(token()));
    let written = Arc::new(tokio::sync::Notify::new());
    let kills = tokio::spawn({
        let written = written.clone();
        async move {
            dialed.notified().await;
            greet(&mut kill_server).await;
            logged_in(&mut kill_server).await;
            confirmed(&mut kill_server).await;
            let kill = read_packet(&mut kill_server).await;
            written.notify_one();
            tokio::time::sleep(KILL_TIMEOUT * 3).await;
            kill
        }
    });
    // The session's own connection.
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let (wire, stream) = Wire::new(Box::new(client));
    let login = tokio::spawn(Conn::connect_with_stream(opts, Box::new(stream)));
    greet(&mut server).await;
    logged_in(&mut server).await;
    let conn = login.await.unwrap().unwrap();
    let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
    let (events, mut got) = tokio::sync::mpsc::unbounded_channel();
    let session = tokio::spawn(crate::query::query_loop(
        conn,
        crate::link::Link::new(rx, wire),
        killer.clone(),
        Arc::new(datarig_core::driver::CancelMark::default()),
        Arc::new(AtomicBool::new(false)),
        events,
        crate::query::Settings { page_size: 100, read_only: false, read_only_functions: Vec::new() },
        facts_84(),
        Tracked::utf8(),
        None,
        None,
        false,
        None,
    ));
    let call = "CALL shop.zz_rows()";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec![call.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    // The app reads on after the first page: the end of the call is still to come then.
    commands.send(DbCommand::FetchMore { id: 1 }).unwrap();
    let sent = read_packet(&mut server).await.expect("the call");
    assert_eq!(&sent[1..], call.as_bytes());
    // The server refused the user's cancel (the call runs as its definer); the session sends it
    // again, and the call answers once that kill is on its way.
    killer.record(Kill::Failed(KillFailure::Refused(KILL_DENIED)), || true);
    tokio::time::timeout(std::time::Duration::from_secs(30), written.notified()).await.expect("the kill sent again");
    // Its head comes first; the rest only once the session gave up on the kill's answer.
    let (head, tail) = call_answer(&["a", "b", "c"]);
    server.write_all(&head).await.unwrap();
    tokio::time::sleep(KILL_TIMEOUT + std::time::Duration::from_secs(2)).await;
    // (A session that cut its connection reads none of it.)
    let _ = server.write_all(&tail).await;
    // No request follows the call: the connection is closed instead.
    let after = tokio::time::timeout(KILL_TIMEOUT * 2, async {
        let mut buf = [0u8; 64];
        server.read(&mut buf).await.map(|n| buf[..n].to_vec())
    })
    .await
    .expect("the connection ends");
    assert!(after.as_ref().is_ok_and(Vec::is_empty) || after.is_err(), "nothing sent after the call: {after:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    let evs: Vec<DbEvent> = std::iter::from_fn(|| got.try_recv().ok()).collect();
    let page = evs.iter().find_map(|e| match e {
        DbEvent::Page { id: 1, columns: Some(_), rows, more, .. } => Some((rows.clone(), *more)),
        _ => None,
    });
    let rows = page.unwrap_or_else(|| panic!("the call's rows: {evs:?}"));
    let want: Vec<Vec<Option<String>>> = ["a", "b", "c"].iter().map(|v| vec![Some(v.to_string())]).collect();
    assert_eq!(rows.0, want, "{evs:?}");
    let ended = evs.iter().any(|e| matches!(e, DbEvent::Page { id: 1, columns: None, more: false, .. }));
    assert!(rows.1 && ended, "the first page, then the end: {evs:?}");
    assert!(!evs.iter().any(|e| matches!(e, DbEvent::Failed { .. })), "{evs:?}");
    match evs.last() {
        Some(DbEvent::Lost { error: DbError::CancelNotTaken(CancelFailure::StopPending(KILL_TIMEOUT)) }) => {}
        other => panic!("{other:?}"),
    }
    kills.abort();
}

/// A held result (one row a page) whose first page comes while a kill sent again for it never
/// gets its answer: the app asks for the next pages and gets every row and the result's end;
/// no request follows it on the connection, and the session is lost only after the last page,
/// saying that the kill was sent and not answered.
#[tokio::test(start_paused = true)]
async fn a_held_result_answered_while_its_kill_hangs_is_paged_to_its_end_then_the_session_is_lost() {
    held_while_its_kill_hangs(false).await;
}

/// The same held result, closed by the app after its first page: it is stopped without a
/// request on the connection, and the session is lost, saying that the kill was sent and not
/// answered.
#[tokio::test(start_paused = true)]
async fn a_held_result_closed_while_its_kill_hangs_sends_nothing_then_the_session_is_lost() {
    held_while_its_kill_hangs(true).await;
}

/// A held result whose first page comes while a kill sent again for it never gets its answer,
/// then paged to its end (`close`: closed after its first page instead).
async fn held_while_its_kill_hangs(close: bool) {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    // The kill's server: the kill sent again is read, and never answered.
    let (kill_client, mut kill_server) = tokio::io::duplex(1 << 16);
    let dialed = Arc::new(tokio::sync::Notify::new());
    let cfg = mysql("127.0.0.1");
    let dialer = OneStreamSaid(std::sync::Mutex::new(Some(kill_client)), dialed.clone());
    let route = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(dialer))));
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-q-test", &route);
    let killer = Killer::new(route, opts.clone(), 7, Some(token()));
    let written = Arc::new(tokio::sync::Notify::new());
    let kills = tokio::spawn({
        let written = written.clone();
        async move {
            dialed.notified().await;
            greet(&mut kill_server).await;
            logged_in(&mut kill_server).await;
            confirmed(&mut kill_server).await;
            let kill = read_packet(&mut kill_server).await;
            written.notify_one();
            tokio::time::sleep(KILL_TIMEOUT * 3).await;
            kill
        }
    });
    // The session's own connection.
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let (wire, stream) = Wire::new(Box::new(client));
    let login = tokio::spawn(Conn::connect_with_stream(opts, Box::new(stream)));
    greet(&mut server).await;
    logged_in(&mut server).await;
    let conn = login.await.unwrap().unwrap();
    let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
    let (events, mut got) = tokio::sync::mpsc::unbounded_channel();
    let session = tokio::spawn(crate::query::query_loop(
        conn,
        crate::link::Link::new(rx, wire),
        killer.clone(),
        Arc::new(datarig_core::driver::CancelMark::default()),
        Arc::new(AtomicBool::new(false)),
        events,
        crate::query::Settings { page_size: 1, read_only: false, read_only_functions: Vec::new() },
        facts_84(),
        Tracked::utf8(),
        None,
        None,
        false,
        None,
    ));
    let select = "SELECT v FROM shop.zz_rows";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec![select.into()],
            paging: PagingMode::Hold,
            tx: TxRule::Auto,
        })
        .unwrap();
    let sent = read_packet(&mut server).await.expect("the statement");
    assert_eq!(&sent[1..], select.as_bytes());
    // The server refused the user's cancel (the statement runs as another account); the
    // session sends it again, and the statement answers once that kill is on its way.
    killer.record(Kill::Failed(KillFailure::Refused(KILL_DENIED)), || true);
    tokio::time::timeout(std::time::Duration::from_secs(30), written.notified()).await.expect("the kill sent again");
    // Its head and the first page's rows come first; the rest once the first page was shown.
    let values = ["a", "b", "c", "d"];
    let mut packets = vec![vec![1], column("v")];
    for v in values {
        packets.push(vec![1, v.as_bytes()[0]]);
    }
    // The result set's end (`OK` in place of `EOF`), no more results.
    packets.push(vec![0xfe, 0, 0, 0x02, 0, 0, 0]);
    let mut answer = packets.iter().zip(1u8..).map(|(p, seq)| packet(seq, p));
    let head: Vec<u8> = answer.by_ref().take(4).flatten().collect();
    let tail: Vec<u8> = answer.flatten().collect();
    server.write_all(&head).await.unwrap();
    let mut evs = events_until(&mut got, |e| matches!(e, DbEvent::Page { .. } | DbEvent::Lost { .. })).await;
    // (A session that cut its connection reads none of it.)
    let _ = server.write_all(&tail).await;
    if close {
        let _ = commands.send(DbCommand::ClosePortal { id: 1 });
    }
    // The app asks for each next page once the last one came, until the result ended.
    while let Some(DbEvent::Page { more: true, .. }) = evs.last().filter(|_| !close) {
        let _ = commands.send(DbCommand::FetchMore { id: 1 });
        evs.extend(events_until(&mut got, |e| matches!(e, DbEvent::Page { .. } | DbEvent::Lost { .. })).await);
    }
    // No request follows the statement: the connection is closed instead.
    let after = tokio::time::timeout(KILL_TIMEOUT * 2, async {
        let mut buf = [0u8; 64];
        server.read(&mut buf).await.map(|n| buf[..n].to_vec())
    })
    .await
    .expect("the connection ends");
    assert!(after.as_ref().is_ok_and(Vec::is_empty) || after.is_err(), "nothing sent after the statement: {after:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    evs.extend(std::iter::from_fn(|| got.try_recv().ok()));
    let pages: Vec<(Vec<Vec<Option<String>>>, bool)> = evs
        .iter()
        .filter_map(|e| match e {
            DbEvent::Page { id: 1, rows, more, .. } => Some((rows.clone(), *more)),
            _ => None,
        })
        .collect();
    let rows: Vec<Vec<Option<String>>> = pages.iter().flat_map(|p| p.0.clone()).collect();
    let shown = if close { &values[..1] } else { &values[..] };
    let want: Vec<Vec<Option<String>>> = shown.iter().map(|v| vec![Some(v.to_string())]).collect();
    assert_eq!(rows, want, "every row, in its pages: {evs:?}");
    assert!(close || pages.last().is_some_and(|p| !p.1), "the result ended: {evs:?}");
    assert!(!evs.iter().any(|e| matches!(e, DbEvent::Failed { .. })), "{evs:?}");
    let last_page = evs.iter().rposition(|e| matches!(e, DbEvent::Page { .. })).unwrap();
    let lost = evs.iter().position(|e| matches!(e, DbEvent::Lost { .. }));
    assert!(lost.is_some_and(|l| l > last_page), "lost only after the last page: {evs:?}");
    match evs.last() {
        Some(DbEvent::Lost { error: DbError::CancelNotTaken(CancelFailure::StopPending(KILL_TIMEOUT)) }) => {}
        other => panic!("{other:?}"),
    }
    kills.abort();
}

/// A kill written to the server that never gets its answer was sent: it is not one that could
/// not reach the server (it may still be carried out), and is said so.
#[tokio::test]
async fn a_kill_sent_and_never_answered_is_not_taken_for_one_not_sent() {
    let (killer, mut server) = killer_on_a_fake_server();
    let kill_server = tokio::spawn(async move {
        greet(&mut server).await;
        logged_in(&mut server).await;
        confirmed(&mut server).await;
        let kill = read_packet(&mut server).await;
        // Held open past the time the killer waits for the answer.
        tokio::time::sleep(KILL_TIMEOUT + std::time::Duration::from_secs(1)).await;
        kill
    });
    killer.kill_query().await;
    assert_eq!(*killer.watch().borrow(), Kill::Failed(KillFailure::NotAnswered));
    assert!(kill_server.await.unwrap().is_some_and(|p| p == b"\x03KILL QUERY 7"), "it was sent");
}

/// A kill refused at first and sent again, whose second try is never answered, is one not
/// answered (it may still be carried out), not the refusal before it.
#[tokio::test]
async fn a_kill_refused_then_never_answered_is_one_not_answered() {
    let (killer, mut server) = killer_on_a_fake_server();
    let kill_server = tokio::spawn(async move {
        greet(&mut server).await;
        logged_in(&mut server).await;
        confirmed(&mut server).await;
        read_packet(&mut server).await.expect("the kill");
        let mut refused = vec![0xff];
        refused.extend_from_slice(&KILL_DENIED.to_le_bytes());
        refused.extend_from_slice(b"#HY000You are not owner of thread 7");
        server.write_all(&packet(1, &refused)).await.unwrap();
        let again = read_packet(&mut server).await;
        tokio::time::sleep(KILL_TIMEOUT + std::time::Duration::from_secs(1)).await;
        again
    });
    killer.kill_query().await;
    assert_eq!(*killer.watch().borrow(), Kill::Failed(KillFailure::NotAnswered));
    assert!(kill_server.await.unwrap().is_some_and(|p| p == b"\x03KILL QUERY 7"), "sent again");
}

/// A query session of connection 7 on a fake server, and a fake server for its kills that reads
/// the first kill and never answers it.
struct Faked {
    /// The session's server: reads its requests, answers them.
    server: tokio::io::DuplexStream,
    killer: Killer,
    asked: Arc<datarig_core::driver::CancelMark>,
    busy: Arc<AtomicBool>,
    commands: tokio::sync::mpsc::UnboundedSender<datarig_core::driver::DbCommand>,
    events: tokio::sync::mpsc::UnboundedReceiver<datarig_core::driver::DbEvent>,
    session: tokio::task::JoinHandle<()>,
    /// Says once the kill was written.
    written: Arc<tokio::sync::Notify>,
    kills: tokio::task::JoinHandle<Option<Vec<u8>>>,
}

async fn faked() -> Faked {
    faked_with(Tracked::utf8()).await
}

/// [`faked`], its session set up as `tracked` says.
async fn faked_with(tracked: Tracked) -> Faked {
    let (kill_client, mut kill_server) = tokio::io::duplex(1 << 16);
    let dialed = Arc::new(tokio::sync::Notify::new());
    let cfg = mysql("127.0.0.1");
    let dialer = OneStreamSaid(std::sync::Mutex::new(Some(kill_client)), dialed.clone());
    let route = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(dialer))));
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-q-test", &route);
    let killer = Killer::new(route, opts.clone(), 7, Some(token()));
    let written = Arc::new(tokio::sync::Notify::new());
    let kills = tokio::spawn({
        let written = written.clone();
        async move {
            dialed.notified().await;
            greet(&mut kill_server).await;
            logged_in(&mut kill_server).await;
            confirmed(&mut kill_server).await;
            let kill = read_packet(&mut kill_server).await;
            written.notify_one();
            tokio::time::sleep(KILL_TIMEOUT * 6).await;
            kill
        }
    });
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let (wire, stream) = Wire::new(Box::new(client));
    let login = tokio::spawn(Conn::connect_with_stream(opts, Box::new(stream)));
    greet(&mut server).await;
    logged_in(&mut server).await;
    let conn = login.await.unwrap().unwrap();
    let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
    let (asked, busy) = (Arc::new(datarig_core::driver::CancelMark::default()), Arc::new(AtomicBool::new(false)));
    let session = tokio::spawn(crate::query::query_loop(
        conn,
        crate::link::Link::new(rx, wire),
        killer.clone(),
        asked.clone(),
        busy.clone(),
        events_tx,
        crate::query::Settings { page_size: 100, read_only: false, read_only_functions: Vec::new() },
        facts_84(),
        tracked,
        None,
        None,
        false,
        None,
    ));
    Faked { server, killer, asked, busy, commands, events, session, written, kills }
}

/// An `OK` packet (sequence 1) with the server status `status`.
fn ok_packet(status: u16) -> Vec<u8> {
    let [lo, hi] = status.to_le_bytes();
    packet(1, &[0, 0, 0, lo, hi, 0, 0])
}

/// What the client sends next, as text (`None`: it closed the connection instead), waited for
/// past the time a kill may take.
async fn sent_next(server: &mut tokio::io::DuplexStream) -> Option<String> {
    let mut buf = [0u8; 256];
    let read = tokio::time::timeout(KILL_TIMEOUT * 3, server.read(&mut buf)).await;
    match read.expect("the client neither sends nor closes") {
        Ok(n) if n > 0 => Some(String::from_utf8_lossy(&buf[..n]).into_owned()),
        _ => None,
    }
}

/// The user's cancel (as the session's canceller sends it: only while this run's statement is
/// on its way or running) gets its kill written to the server, which never answers it; the
/// statement ends meanwhile. The kill may still be carried out at any time, on whatever the
/// connection runs then: the session's next statement never goes after it; the session is lost
/// instead, saying the kill may still be carried out.
#[tokio::test(start_paused = true)]
async fn a_kill_left_unanswered_by_a_statement_that_ended_never_reaches_the_next_statement() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, killer, asked, busy, commands, mut events, session, written, kills } = faked().await;
    let first = "DELETE FROM shop.t";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec![first.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    let sent = read_packet(&mut server).await.expect("the statement");
    assert_eq!(&sent[1..], first.as_bytes());
    // The user cancels; the kill is written, and the statement answers before the kill does.
    asked.ask(1);
    let cancel = tokio::spawn({
        let (asked, busy) = (asked.clone(), busy.clone());
        async move {
            killer.kill_query_if(move || asked.stands(1) && busy.load(Ordering::SeqCst)).await;
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), written.notified()).await.expect("the kill written");
    server.write_all(&ok_packet(0x0002)).await.unwrap();
    // The user runs the next statement.
    let next = "DELETE FROM shop.u";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 2,
            statements: vec![next.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    let after = sent_next(&mut server).await;
    assert!(after.is_none(), "nothing sent after the first statement: {after:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    let evs: Vec<DbEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(evs.iter().any(|e| matches!(e, DbEvent::Done { id: 1, .. })), "the first statement's answer: {evs:?}");
    assert!(evs.iter().any(|e| matches!(e, DbEvent::Failed { id: 2, .. })), "the second run is answered: {evs:?}");
    match evs.last() {
        Some(DbEvent::Lost { error: DbError::CancelNotTaken(CancelFailure::StopPending(KILL_TIMEOUT)) }) => {}
        other => panic!("{other:?}"),
    }
    cancel.abort();
    kills.abort();
}

/// An `EXPLAIN ANALYZE` (outside the user's transaction: in one of its own, rolled back) whose
/// kill, sent again, never got its answer while the plan came: the rollback is never sent (the
/// connection runs nothing more), and the server rolls the transaction back as the connection
/// ends. The session never says a transaction is open meanwhile: none is left.
#[tokio::test(start_paused = true)]
async fn an_explain_analyze_whose_kill_hangs_never_shows_its_transaction_open() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, killer, commands, mut events, session, written, kills, .. } = faked().await;
    let explain = "EXPLAIN ANALYZE DELETE FROM shop.t";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec![explain.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    // What goes before the plan is answered as the server would (a transaction is open after
    // `START TRANSACTION`).
    let mut in_trans = false;
    loop {
        let sent = read_packet(&mut server).await.expect("a request");
        let text = String::from_utf8_lossy(&sent[1..]).into_owned();
        if text == explain {
            break;
        }
        in_trans |= text == "START TRANSACTION";
        server.write_all(&ok_packet(if in_trans { 0x0003 } else { 0x0002 })).await.unwrap();
    }
    assert!(in_trans, "the plan runs in a transaction of its own");
    // The server refused the user's cancel; the session sends it again, and the plan comes
    // once that kill is on its way, the transaction still open.
    killer.record(Kill::Failed(KillFailure::Refused(KILL_DENIED)), || true);
    tokio::time::timeout(std::time::Duration::from_secs(30), written.notified()).await.expect("the kill sent again");
    let packets = [vec![1], column("EXPLAIN"), b"\x09-> Delete".to_vec(), vec![0xfe, 0, 0, 0x03, 0, 0, 0]];
    let answer: Vec<u8> = packets.iter().zip(1u8..).flat_map(|(p, seq)| packet(seq, p)).collect();
    server.write_all(&answer).await.unwrap();
    let after = sent_next(&mut server).await;
    assert!(after.is_none(), "nothing sent after the plan: {after:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    let evs: Vec<DbEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(evs.iter().any(|e| matches!(e, DbEvent::Page { id: 1, columns: Some(_), .. })), "the plan: {evs:?}");
    assert!(
        !evs.iter().any(|e| matches!(e, DbEvent::TxOpen(true) | DbEvent::Block(true))),
        "no transaction is left open: {evs:?}"
    );
    match evs.last() {
        Some(DbEvent::Lost { error: DbError::CancelNotTaken(CancelFailure::StopPending(KILL_TIMEOUT)) }) => {}
        other => panic!("{other:?}"),
    }
    kills.abort();
}

/// A typed `ANALYZE <write>` (MariaDB's: it runs the statement to measure it) is undone as an
/// `EXPLAIN ANALYZE` is, in every reading: the tables it names asked about first (those the
/// rollback does not reach refuse it), then a transaction of its own, the statement, and the
/// rollback.
#[tokio::test(start_paused = true)]
async fn a_typed_analyze_of_a_write_runs_in_a_transaction_it_rolls_back() {
    use datarig_core::driver::{DbCommand, PagingMode, TxRule};
    let Faked { mut server, commands, session, kills, .. } = faked().await;
    let analyze = "ANALYZE FORMAT=JSON UPDATE shop.t SET a = 1 WHERE id = 1";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec![analyze.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    let mut sent = Vec::new();
    let mut in_trans = false;
    for _ in 0..20 {
        let next = std::time::Duration::from_secs(2);
        let Ok(Some(p)) = tokio::time::timeout(next, read_packet_within(&mut server, next * 30)).await else { break };
        let text = String::from_utf8_lossy(&p[1..]).into_owned();
        in_trans |= text == "START TRANSACTION";
        if text.contains("information_schema.TABLES") {
            // No table the rollback does not reach.
            let packets = [vec![1], column("t"), vec![0xfe, 0, 0, 0x03, 0, 0, 0]];
            let answer: Vec<u8> = packets.iter().zip(1u8..).flat_map(|(p, seq)| packet(seq, p)).collect();
            server.write_all(&answer).await.unwrap();
        } else {
            in_trans &= text != "ROLLBACK";
            server.write_all(&ok_packet(if in_trans { 0x0003 } else { 0x0002 })).await.unwrap();
        }
        sent.push(text);
        if sent.last().is_some_and(|t| t == "ROLLBACK") {
            break;
        }
    }
    let at = |want: &dyn Fn(&str) -> bool| sent.iter().position(|t| want(t));
    let start = at(&|t| t == "START TRANSACTION");
    let asked = at(&|t| t.contains("information_schema.TABLES"));
    let ran = at(&|t| t == analyze);
    let rolled = at(&|t| t == "ROLLBACK");
    assert!(
        matches!((asked, start, ran, rolled), (Some(a), Some(b), Some(c), Some(d)) if a < b && b < c && c < d),
        "{sent:#?}"
    );
    drop(commands);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), session).await;
    kills.abort();
}

/// An Apply of a check and an update on the faked session (`Commit`): its steps and what the
/// session sends, answered by the test.
fn apply_command() -> datarig_core::driver::DbCommand {
    use datarig_core::edit::{Expect, Origin, Step};
    let step = |sql: &str, expect| Step {
        sql: sql.into(),
        expect,
        origin: Origin::Row(0),
        one: false,
        alone: false,
        joins: None,
    };
    datarig_core::driver::DbCommand::ApplyEdits {
        id: 1,
        steps: vec![
            step("SELECT 1 FROM `shop`.`t` WHERE `id` <=> 1 FOR UPDATE NOWAIT", Expect::Rows(1)),
            step("UPDATE `shop`.`t` SET `v` = 'x' WHERE `id` <=> 1", Expect::Affected(1)),
        ],
        tx: datarig_core::driver::ApplyTx::Commit,
    }
}

/// The text of the next request the session sends.
async fn next_request(server: &mut tokio::io::DuplexStream) -> String {
    let sent = read_packet(server).await.expect("a request");
    String::from_utf8_lossy(&sent[1..]).into_owned()
}

/// A check's answer: one row, in a transaction.
fn one_row() -> Vec<u8> {
    let packets = [vec![1], column("1"), b"\x011".to_vec(), vec![0xfe, 0, 0, 0x03, 0, 0, 0]];
    packets.iter().zip(1u8..).flat_map(|(p, seq)| packet(seq, p)).collect()
}

/// Answer the Apply's question whether the session counts notes: it does.
async fn notes_on(server: &mut tokio::io::DuplexStream) {
    assert_eq!(next_request(server).await, "SELECT @@SESSION.sql_notes LIMIT 1");
    server.write_all(&one_row()).await.unwrap();
}

/// The session's events up to the Apply's answer.
async fn until_applied(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<datarig_core::driver::DbEvent>,
) -> Vec<datarig_core::driver::DbEvent> {
    let mut evs = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_secs(30), events.recv()).await {
        let done = matches!(ev, datarig_core::driver::DbEvent::Applied { .. });
        evs.push(ev);
        if done {
            break;
        }
    }
    evs
}

/// The answer of the Apply among `evs`.
fn applied(evs: &[datarig_core::driver::DbEvent]) -> Vec<Result<(), datarig_core::driver::ApplyFailure>> {
    evs.iter()
        .filter_map(|e| match e {
            datarig_core::driver::DbEvent::Applied { id: 1, result } => Some(result.clone().map(|_| ())),
            _ => None,
        })
        .collect()
}

fn cancelled(step: Option<usize>) -> Result<(), datarig_core::driver::ApplyFailure> {
    use datarig_core::driver::{ApplyError, ApplyFailure};
    Err(ApplyFailure { step, why: ApplyError::Db(DbError::Cancelled) })
}

/// A cancel asked for before the first step was sent (while the transaction opened): the step
/// is never sent, the transaction is rolled back, and the Apply answers cancelled.
#[tokio::test(start_paused = true)]
async fn an_apply_cancelled_before_its_first_step_sends_no_step_and_rolls_back() {
    let Faked { mut server, asked, commands, mut events, session, kills, .. } = faked().await;
    commands.send(apply_command()).unwrap();
    notes_on(&mut server).await;
    assert_eq!(next_request(&mut server).await, "START TRANSACTION");
    asked.ask(1);
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    assert_eq!(next_request(&mut server).await, "ROLLBACK AND NO CHAIN NO RELEASE", "no step, no commit");
    server.write_all(&ok_packet(0x0002)).await.unwrap();
    let evs = until_applied(&mut events).await;
    drop(commands);
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    assert_eq!(applied(&evs), [cancelled(Some(0))], "{evs:?}");
    kills.abort();
}

/// A cancel asked for while the last step ran: the transaction is rolled back instead of
/// committed, and the Apply answers cancelled.
#[tokio::test(start_paused = true)]
async fn an_apply_cancelled_after_its_last_step_rolls_back_instead_of_committing() {
    let Faked { mut server, asked, commands, mut events, session, kills, .. } = faked().await;
    commands.send(apply_command()).unwrap();
    notes_on(&mut server).await;
    assert_eq!(next_request(&mut server).await, "START TRANSACTION");
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("SELECT 1 FROM"));
    server.write_all(&one_row()).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("UPDATE"));
    asked.ask(1);
    // One row matched.
    server.write_all(&packet(1, &[0, 1, 0, 0x03, 0, 0, 0])).await.unwrap();
    assert_eq!(next_request(&mut server).await, "ROLLBACK AND NO CHAIN NO RELEASE", "never committed");
    server.write_all(&ok_packet(0x0002)).await.unwrap();
    let evs = until_applied(&mut events).await;
    drop(commands);
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    assert_eq!(applied(&evs), [cancelled(None)], "{evs:?}");
    kills.abort();
}

/// A step whose kill was sent and never answered: the session cuts the connection (nothing more is sent: no commit, and the server rolls the transaction back as
/// the connection ends), and the Apply answers cancelled before the session is lost.
#[tokio::test(start_paused = true)]
async fn an_apply_whose_kill_is_not_taken_answers_before_the_session_is_lost() {
    use datarig_core::driver::DbEvent;
    let Faked { mut server, killer, commands, mut events, session, kills, .. } = faked().await;
    commands.send(apply_command()).unwrap();
    notes_on(&mut server).await;
    assert_eq!(next_request(&mut server).await, "START TRANSACTION");
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("SELECT 1 FROM"));
    // The step never answers, nor does the user's kill.
    killer.record(Kill::Failed(KillFailure::NotAnswered), || true);
    let after = sent_next(&mut server).await;
    assert!(after.is_none(), "nothing sent after the step: {after:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    let evs: Vec<DbEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert_eq!(applied(&evs), [cancelled(Some(0))], "{evs:?}");
    let answer = evs.iter().position(|e| matches!(e, DbEvent::Applied { .. })).unwrap();
    let lost = evs.iter().position(|e| matches!(e, DbEvent::Lost { error: DbError::CancelNotTaken(_) }));
    assert!(lost.is_some_and(|l| l > answer), "answered, then lost: {evs:?}");
    kills.abort();
}

/// A step that gives another count than it must, and the server refuses the rollback after it:
/// the session cuts its connection (nothing more is sent, so no later `COMMIT` can keep the
/// change; the server rolls the transaction back as the connection ends) and is lost after the
/// Apply's answer, saying the changes were not kept.
#[tokio::test(start_paused = true)]
async fn an_apply_whose_rollback_is_refused_cuts_the_connection() {
    use datarig_core::driver::{ApplyError, ApplyFailure, DbEvent};
    let Faked { mut server, commands, mut events, session, kills, .. } = faked().await;
    commands.send(apply_command()).unwrap();
    notes_on(&mut server).await;
    assert_eq!(next_request(&mut server).await, "START TRANSACTION");
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("SELECT 1 FROM"));
    server.write_all(&one_row()).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("UPDATE"));
    // No row matched.
    server.write_all(&packet(1, &[0, 0, 0, 0x03, 0, 0, 0])).await.unwrap();
    assert_eq!(next_request(&mut server).await, "ROLLBACK AND NO CHAIN NO RELEASE");
    let mut refused = vec![0xff];
    refused.extend_from_slice(&1180u16.to_le_bytes());
    refused.extend_from_slice(b"#HY000Got error during ROLLBACK");
    server.write_all(&packet(1, &refused)).await.unwrap();
    // Asked whether a transaction is still open: it is.
    assert_eq!(read_packet(&mut server).await.expect("a ping"), [0x0e]);
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    let after = sent_next(&mut server).await;
    assert!(after.is_none(), "nothing sent after the refused rollback: {after:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), session).await.expect("the session ends").unwrap();
    let evs: Vec<DbEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let count = Err(ApplyFailure { step: Some(1), why: ApplyError::Count { got: 0 } });
    assert_eq!(applied(&evs), [count], "{evs:?}");
    assert!(!evs.iter().any(|e| matches!(e, DbEvent::Block(true) | DbEvent::TxOpen(true))), "{evs:?}");
    assert!(matches!(evs.last(), Some(DbEvent::Lost { error: DbError::ApplyNotUndone })), "{evs:?}");
    kills.abort();
}

/// A step that deadlocks inside the user's transaction: the server rolled all of it back, so
/// going back to the savepoint fails (it went with it). Nothing is kept: the session asks, finds
/// no transaction open, says the server ended it, and goes on (it is not lost).
#[tokio::test(start_paused = true)]
async fn an_apply_whose_step_deadlocks_in_an_open_transaction_keeps_the_session() {
    use datarig_core::driver::{ApplyError, DbCommand, DbEvent, PagingMode, ServerEnd, TxRule};
    let Faked { mut server, commands, mut events, session, kills, .. } = faked().await;
    // The user's transaction is open.
    let open = "INSERT INTO shop.t VALUES (2)";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 9,
            statements: vec![open.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    assert_eq!(next_request(&mut server).await, open);
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    commands.send(apply_command()).unwrap();
    notes_on(&mut server).await;
    assert_eq!(next_request(&mut server).await, "SAVEPOINT datarig_apply");
    server.write_all(&ok_packet(0x0003)).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("SELECT 1 FROM"));
    server.write_all(&one_row()).await.unwrap();
    assert!(next_request(&mut server).await.starts_with("UPDATE"));
    let err = |code: u16, msg: &[u8]| {
        let mut p = vec![0xff];
        p.extend_from_slice(&code.to_le_bytes());
        p.extend_from_slice(msg);
        packet(1, &p)
    };
    server.write_all(&err(1213, b"#40001Deadlock found when trying to get lock")).await.unwrap();
    assert_eq!(next_request(&mut server).await, "ROLLBACK TO SAVEPOINT datarig_apply");
    server.write_all(&err(1305, b"#42000SAVEPOINT datarig_apply does not exist")).await.unwrap();
    // Asked whether a transaction is open (a ping): none.
    for _ in 0..2 {
        let ping = read_packet(&mut server).await.expect("a ping");
        assert_eq!(ping, [0x0e], "COM_PING");
        server.write_all(&ok_packet(0x0002)).await.unwrap();
    }
    let evs = until_applied(&mut events).await;
    let failure = applied(&evs).pop().unwrap().unwrap_err();
    assert_eq!(failure.step, Some(1));
    assert!(matches!(&failure.why, ApplyError::Db(DbError::Server(m)) if m.contains("1213")), "{failure:?}");
    let mut more = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_secs(30), events.recv()).await {
        let done = matches!(ev, DbEvent::Block(false));
        more.push(ev);
        if done {
            break;
        }
    }
    assert!(
        more.iter().any(|e| matches!(e, DbEvent::TxClosedBy { id: 1, how: ServerEnd::RolledBack })),
        "{evs:?} {more:?}"
    );
    assert!(more.iter().any(|e| matches!(e, DbEvent::Block(false))), "{more:?}");
    // The session goes on: the next statement is sent.
    let next = "SELECT 1";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 10,
            statements: vec![next.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    let sent = next_request(&mut server).await;
    assert!(sent.contains("SELECT") || sent.contains("sql_select_limit"), "{sent}");
    drop(commands);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), session).await;
    kills.abort();
}

/// A dialer that hands out the client's ends of in-memory streams, one per dial, in order.
struct Streams(std::sync::Mutex<std::collections::VecDeque<tokio::io::DuplexStream>>);

impl datarig_core::transport::Dialer for Streams {
    fn dial(
        &self,
        _host: &str,
        _port: u16,
    ) -> futures::future::BoxFuture<
        'static,
        Result<datarig_core::transport::BoxedStream, datarig_core::transport::DialError>,
    > {
        let s = self.0.lock().unwrap().pop_front();
        Box::pin(async move {
            s.map(|s| Box::new(s) as datarig_core::transport::BoxedStream)
                .ok_or(datarig_core::transport::DialError::NotOpen)
        })
    }
}

/// A killer of connection 7 whose connections are the far ends (the servers') of `n` streams,
/// in the order they are dialled.
fn killer_on_fake_servers(n: usize) -> (Killer, Vec<tokio::io::DuplexStream>) {
    let (clients, servers): (Vec<_>, Vec<_>) = (0..n).map(|_| tokio::io::duplex(1 << 16)).unzip();
    let cfg = mysql("127.0.0.1");
    let dialer = Streams(std::sync::Mutex::new(clients.into()));
    let route = Route::new(&cfg.host, 3306, Some(DialerRef(Arc::new(dialer))));
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-k-test", &route);
    (Killer::new(route, opts, 7, Some(token())), servers)
}

/// A server for a kill: logs it in, reads the kill and answers it (`answer`) or never does.
fn kill_server(mut server: tokio::io::DuplexStream, answer: bool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        greet(&mut server).await;
        logged_in(&mut server).await;
        confirmed(&mut server).await;
        // Read once it comes (a kill may wait for another's turn).
        let kill = sent_next(&mut server).await.expect("the kill");
        assert!(kill.ends_with("KILL QUERY 7"), "{kill:?}");
        if answer {
            server.write_all(&packet(1, &[0, 0, 0, 2, 0, 0, 0])).await.unwrap();
        }
        tokio::time::sleep(KILL_TIMEOUT * 3).await;
    })
}

/// A kill of the user's given up on unanswered, then another one the server answers: the first
/// may still be carried out, and the second's answer does not say otherwise. The session's
/// statement ends unclean: its connection runs nothing more.
#[tokio::test(start_paused = true)]
async fn a_kill_answered_after_one_given_up_on_leaves_the_session_unclean() {
    let (killer, mut servers) = killer_on_fake_servers(2);
    let second = kill_server(servers.pop().unwrap(), true);
    let first = kill_server(servers.pop().unwrap(), false);
    let busy = AtomicBool::new(true);
    let hangs = tokio::spawn({
        let killer = killer.clone();
        async move { killer.kill_query().await }
    });
    // The second cancel comes while the first waits for its answer, and is sent once that one
    // was given up on.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    killer.kill_query_if(|| true).await;
    assert!(matches!(*killer.watch().borrow(), Kill::Taken(_)), "the second was taken");
    hangs.await.unwrap();
    assert!(!killer.idle(&busy).await, "the first may still be carried out");
    assert!(!busy.load(Ordering::SeqCst));
    first.abort();
    second.abort();
}

/// The same for kills sent again under a request's gate.
#[tokio::test(start_paused = true)]
async fn a_kill_sent_again_and_answered_after_one_given_up_on_leaves_the_gate_unclean() {
    let (killer, mut servers) = killer_on_fake_servers(2);
    let second = kill_server(servers.pop().unwrap(), true);
    let first = kill_server(servers.pop().unwrap(), false);
    let gate = Gate::new();
    killer.try_again(&gate);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    killer.try_again(&gate);
    // Both ran their course: the first given up on, the second answered.
    tokio::time::sleep(KILL_TIMEOUT * 2).await;
    assert!(matches!(*killer.watch().borrow(), Kill::Taken(_)), "the second was taken");
    assert!(!gate.close().await, "the first may still be carried out");
    first.abort();
    second.abort();
}

/// [`server_greeting`] with TLS (`CLIENT_SSL`) offered or not.
fn greeting_with_tls(offered: bool) -> Vec<u8> {
    let mut g = server_greeting();
    // The lower capability flags: after the header (4), the protocol (1), the version, the id
    // (4), the first scramble (8) and its filler (1).
    let at = 4 + 1 + b"8.4.0\0".len() + 4 + 8 + 1;
    if !offered {
        g[at + 1] &= !0x08;
    }
    g
}

/// A route of a profile on another machine with TLS mode `mode`.
fn tls_route(mode: &str) -> (ConnectionConfig, Route) {
    let cfg = ConnectionConfig {
        driver: "mysql".into(),
        host: "db.example".into(),
        user: "u".into(),
        password: "s3cret-Pass-zz".into(),
        sslmode: mode.into(),
        ..Default::default()
    };
    let target = Target::of(&cfg).unwrap();
    let route = target.route(None).unwrap();
    (cfg, route)
}

#[tokio::test]
async fn a_server_without_tls_is_refused_or_gets_a_plain_login_as_the_mode_says() {
    for (mode, refused) in [("REQUIRED", true), ("VERIFY_IDENTITY", true), ("PREFERRED", false)] {
        let (cfg, route) = tls_route(mode);
        let opts = Target::of(&cfg).unwrap().opts(None, "datarig-tls-test", &route);
        let (client, mut server) = tokio::io::duplex(1 << 16);
        let login = tokio::spawn(async move { super::login(&route, Box::new(client), opts).await.1 });
        server.write_all(&greeting_with_tls(false)).await.unwrap();
        let next = read_packet(&mut server).await;
        if refused {
            assert_eq!(next, None, "{mode}: nothing sent");
            let err = login.await.unwrap().expect_err("refused");
            assert_eq!(connect_error(&err).0, DbError::Tls(TlsProblem::Unsupported), "{mode}");
        } else {
            // The handshake response itself (not a 32-byte SSLRequest), without the password.
            let response = next.expect("a plain login");
            assert!(response.len() > 32, "{mode}");
            assert!(!response.windows(14).any(|w| w == b"s3cret-Pass-zz"));
            drop(server);
            assert!(login.await.unwrap().is_err());
        }
    }
}

#[tokio::test]
async fn data_the_server_sent_before_the_tls_handshake_is_refused() {
    let (cfg, route) = tls_route("REQUIRED");
    let opts = Target::of(&cfg).unwrap().opts(None, "datarig-tls-test", &route);
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let login = tokio::spawn(async move { super::login(&route, Box::new(client), opts).await.1 });
    // The greeting and, in the same write, bytes that would be read as if they came over TLS.
    let mut first = greeting_with_tls(true);
    first.extend_from_slice(&packet(1, b"injected"));
    server.write_all(&first).await.unwrap();
    let request = read_packet(&mut server).await.expect("the SSLRequest");
    assert_eq!(request.len(), 32, "an SSLRequest");
    assert!(login.await.unwrap().is_err(), "nothing read before TLS is taken");
}

/// The client's next request as text (its command byte dropped: a query's text, empty for a
/// ping), answered with `answer`.
async fn answered(server: &mut tokio::io::DuplexStream, answer: &[u8]) -> String {
    let sent = read_packet(server).await.expect("a request");
    server.write_all(answer).await.unwrap();
    if sent[0] == 0x0e { String::new() } else { String::from_utf8_lossy(&sent[1..]).into_owned() }
}

/// An `ERR` packet (sequence 1) of server error `code`.
fn err_packet(code: u16, state: &str, message: &str) -> Vec<u8> {
    let mut p = vec![0xff];
    p.extend_from_slice(&code.to_le_bytes());
    p.extend_from_slice(format!("#{state}{message}").as_bytes());
    packet(1, &p)
}

/// The session's events up to and with the first one `end` matches.
async fn events_until(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<datarig_core::driver::DbEvent>,
    end: impl Fn(&datarig_core::driver::DbEvent) -> bool,
) -> Vec<datarig_core::driver::DbEvent> {
    let mut evs = Vec::new();
    loop {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(30), events.recv())
            .await
            .expect("an event")
            .expect("the session runs");
        let done = end(&ev);
        evs.push(ev);
        if done {
            return evs;
        }
    }
}

/// The transaction events among `evs`, in their order.
fn tx_events(evs: &[datarig_core::driver::DbEvent]) -> Vec<String> {
    use datarig_core::driver::DbEvent;
    evs.iter()
        .filter_map(|e| match e {
            DbEvent::ManualBegun { index, .. } => Some(format!("begun {index}")),
            DbEvent::ManualRolledBack { index, .. } => Some(format!("rolled back {index}")),
            DbEvent::Block(b) => Some(format!("block {b}")),
            DbEvent::TxOpen(b) => Some(format!("tx {b}")),
            DbEvent::TxEnded { outcome, .. } => Some(format!("ended {outcome:?}")),
            DbEvent::Autocommit(b) => Some(format!("autocommit {b}")),
            DbEvent::Failed { error, .. } => Some(format!("failed {error:?}")),
            _ => None,
        })
        .collect()
}

/// Manual commit: `START TRANSACTION` goes as a request of its own right before the first
/// flagged statement while no transaction is open (never before one that commits implicitly),
/// and the transaction is said open (`ManualBegun` first) once that statement succeeded. Later
/// flagged statements join it. `EndTx` commits it; with none open it sends nothing. A first
/// write that fails is rolled back at once and the transaction is never said open; a run that
/// fails after its opened transaction was said open rolls it back too. A user's `SET autocommit
/// = 0` is said.
#[tokio::test(start_paused = true)]
async fn manual_commit_opens_a_transaction_right_before_the_first_write_and_ends_it() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, commands, mut events, kills, session, .. } = faked().await;
    let run = |id: u64, statements: &[&str], opens: &[bool]| DbCommand::Execute {
        max_rows: None,
        id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
        paging: PagingMode::NoHold,
        tx: TxRule::Manual { steps: steps(opens), idle_timeout: Some(std::time::Duration::from_secs(60)) },
    };
    let ends = |id: u64| move |e: &DbEvent| matches!(e, DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id);
    let (idle, in_trans, autocommit_off) = (ok_packet(0x0002), ok_packet(0x0003), ok_packet(0x0000));

    // A read, then the first write: the transaction opens right before the write.
    commands.send(run(1, &["SET @a = 1", "INSERT INTO shop.t VALUES (1)"], &[false, true])).unwrap();
    assert_eq!(answered(&mut server, &idle).await, "SET @a = 1");
    assert_eq!(answered(&mut server, &in_trans).await, "START TRANSACTION");
    assert_eq!(answered(&mut server, &in_trans).await, "INSERT INTO shop.t VALUES (1)");
    let evs = events_until(&mut events, ends(1)).await;
    assert_eq!(tx_events(&evs), ["begun 1", "block true", "tx true"], "{evs:?}");
    assert!(matches!(evs.last(), Some(DbEvent::Done { id: 1, .. })), "{evs:?}");
    // The next write joins it: nothing goes before it.
    commands.send(run(2, &["UPDATE shop.t SET a = 2"], &[true])).unwrap();
    assert_eq!(answered(&mut server, &in_trans).await, "UPDATE shop.t SET a = 2");
    assert!(tx_events(&events_until(&mut events, ends(2)).await).is_empty());
    // Committed.
    commands.send(DbCommand::EndTx { id: 3, commit: true }).unwrap();
    assert_eq!(answered(&mut server, &idle).await, "COMMIT AND NO CHAIN NO RELEASE");
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::TxOpen(false))).await;
    assert_eq!(tx_events(&evs), ["ended Committed", "block false", "tx false"], "{evs:?}");
    // None open: nothing is sent. A statement that commits implicitly opens none.
    commands.send(DbCommand::EndTx { id: 4, commit: false }).unwrap();
    commands.send(run(5, &["CREATE TABLE shop.u (a INT)"], &[true])).unwrap();
    assert_eq!(answered(&mut server, &idle).await, "CREATE TABLE shop.u (a INT)");
    let evs = events_until(&mut events, ends(5)).await;
    assert_eq!(tx_events(&evs), ["failed NoTransaction"], "{evs:?}");
    assert!(matches!(evs[0], DbEvent::Failed { id: 4, .. }), "{evs:?}");
    // A first write that fails: the server is asked, the transaction rolled back, never said open.
    commands.send(run(6, &["INSERT INTO shop.t VALUES (1)"], &[true])).unwrap();
    assert_eq!(answered(&mut server, &in_trans).await, "START TRANSACTION");
    let duplicate = err_packet(1062, "23000", "Duplicate entry '1' for key 't.PRIMARY'");
    assert_eq!(answered(&mut server, &duplicate).await, "INSERT INTO shop.t VALUES (1)");
    assert_eq!(answered(&mut server, &in_trans).await, "", "a ping");
    assert_eq!(answered(&mut server, &idle).await, "ROLLBACK AND NO CHAIN NO RELEASE");
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::ManualRolledBack { .. })).await;
    assert_eq!(tx_events(&evs)[1..], ["rolled back 0"], "{evs:?}");
    // The run fails after its transaction was said open: rolled back, and said closed.
    commands.send(run(7, &["INSERT INTO shop.t VALUES (3)", "INSERT INTO shop.t VALUES (1)"], &[true, true])).unwrap();
    assert_eq!(answered(&mut server, &in_trans).await, "START TRANSACTION");
    assert_eq!(answered(&mut server, &in_trans).await, "INSERT INTO shop.t VALUES (3)");
    assert_eq!(answered(&mut server, &duplicate).await, "INSERT INTO shop.t VALUES (1)");
    assert_eq!(answered(&mut server, &in_trans).await, "", "a ping");
    assert_eq!(answered(&mut server, &idle).await, "ROLLBACK AND NO CHAIN NO RELEASE");
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::TxOpen(false))).await;
    let tx = tx_events(&evs);
    assert_eq!(tx[..3], ["begun 0", "block true", "tx true"], "{evs:?}");
    assert!(tx[3].starts_with("failed Server(\"ERROR 1062"), "{evs:?}");
    assert_eq!(tx[4..], ["rolled back 0", "block false", "tx false"], "{evs:?}");
    // The user turns autocommit off: said.
    commands.send(run(8, &["SET autocommit = 0"], &[false])).unwrap();
    assert_eq!(answered(&mut server, &autocommit_off).await, "SET autocommit = 0");
    assert_eq!(tx_events(&events_until(&mut events, ends(8)).await), ["autocommit false"]);
    drop(commands);
    drop(server);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), session).await;
    kills.abort();
}

/// A connection that ends while a `COMMIT` of `EndTx` is on its way: whether it committed is
/// not known (`CommitUnknown`, never `TxEnded`), and the session is lost after it.
#[tokio::test(start_paused = true)]
async fn a_connection_lost_during_a_commit_leaves_its_outcome_unknown() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, commands, mut events, kills, .. } = faked().await;
    let begin = DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec!["BEGIN".into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    };
    commands.send(begin).unwrap();
    assert_eq!(answered(&mut server, &ok_packet(0x0003)).await, "BEGIN");
    events_until(&mut events, |e| matches!(e, DbEvent::Done { id: 1, .. })).await;
    commands.send(DbCommand::EndTx { id: 2, commit: true }).unwrap();
    let sent = read_packet(&mut server).await.expect("the commit");
    assert_eq!(&sent[1..], b"COMMIT AND NO CHAIN NO RELEASE");
    drop(server);
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Lost { .. })).await;
    assert!(
        matches!(
            evs[..],
            [DbEvent::Failed { id: 2, error: DbError::CommitUnknown, cancelled: false }, DbEvent::Lost { .. }]
        ),
        "{evs:?}"
    );
    kills.abort();
}

/// A manual commit run's steps: `true` opens a transaction, `false` runs as it is.
fn steps(opens: &[bool]) -> Vec<datarig_core::driver::TxStep> {
    use datarig_core::driver::TxStep;
    opens.iter().map(|&o| if o { TxStep::Open } else { TxStep::AsIs }).collect()
}

/// A fake query session with run `1` answered (`BEGIN`, a transaction open).
async fn faked_in_transaction() -> Faked {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let mut f = faked().await;
    let begin = DbCommand::Execute {
        max_rows: None,
        id: 1,
        statements: vec!["BEGIN".into()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    };
    f.commands.send(begin).unwrap();
    assert_eq!(answered(&mut f.server, &ok_packet(0x0003)).await, "BEGIN");
    events_until(&mut f.events, |e| matches!(e, DbEvent::Done { id: 1, .. })).await;
    f
}

/// A `COMMIT` the server refuses on a connection that then answers nothing (the ping that asks
/// what it left fails): whether it committed is not known.
#[tokio::test(start_paused = true)]
async fn a_refused_commit_on_a_connection_that_then_ends_is_of_unknown_outcome() {
    use datarig_core::driver::{DbCommand, DbEvent};
    let Faked { mut server, commands, mut events, kills, .. } = faked_in_transaction().await;
    commands.send(DbCommand::EndTx { id: 2, commit: true }).unwrap();
    let refused = err_packet(3101, "HY000", "Plugin instructed the server to rollback the current transaction.");
    assert_eq!(answered(&mut server, &refused).await, "COMMIT AND NO CHAIN NO RELEASE");
    let ping = read_packet(&mut server).await.expect("the ping");
    assert_eq!(ping, [0x0e]);
    drop(server);
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Lost { .. })).await;
    assert!(
        matches!(evs[..], [DbEvent::Failed { id: 2, error: DbError::CommitUnknown, .. }, DbEvent::Lost { .. }]),
        "{evs:?}"
    );
    kills.abort();
}

/// Manual commit, the server's odd answers: `START TRANSACTION` answered without a transaction
/// open (the statement is not sent: run without one it could not be rolled back); a cancel that
/// came while the transaction opened (the statement is not sent, the transaction rolled back);
/// a rollback of a failed first write that the server refuses (the transaction it leaves open
/// is said, as the one opened for manual commit).
#[tokio::test(start_paused = true)]
async fn manual_commit_survives_the_servers_odd_answers() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, commands, mut events, kills, asked, .. } = faked().await;
    let run = |id: u64, sql: &str| DbCommand::Execute {
        max_rows: None,
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::NoHold,
        tx: TxRule::Manual { steps: steps(&[true]), idle_timeout: None },
    };
    let (idle, in_trans) = (ok_packet(0x0002), ok_packet(0x0003));
    // No transaction after START TRANSACTION: refused, the next request is the next run's.
    commands.send(run(1, "INSERT INTO shop.t VALUES (1)")).unwrap();
    assert_eq!(answered(&mut server, &idle).await, "START TRANSACTION");
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { id: 1, .. })).await;
    assert_eq!(tx_events(&evs), ["failed TxNotOpened"], "{evs:?}");
    // Cancelled while the transaction opened.
    commands.send(run(2, "INSERT INTO shop.t VALUES (2)")).unwrap();
    let start = read_packet(&mut server).await.expect("the start");
    assert_eq!(&start[1..], b"START TRANSACTION");
    asked.ask(2);
    server.write_all(&in_trans).await.unwrap();
    assert_eq!(answered(&mut server, &idle).await, "ROLLBACK AND NO CHAIN NO RELEASE", "the insert is never sent");
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::ManualRolledBack { .. })).await;
    assert!(matches!(evs[0], DbEvent::Failed { id: 2, error: DbError::Cancelled, cancelled: true }), "{evs:?}");
    assert_eq!(tx_events(&evs)[1..], ["rolled back 0"], "{evs:?}");
    // A failed first write whose rollback the server refuses: the transaction stays, said open.
    commands.send(run(3, "INSERT INTO shop.t VALUES (1)")).unwrap();
    assert_eq!(answered(&mut server, &in_trans).await, "START TRANSACTION");
    let duplicate = err_packet(1062, "23000", "Duplicate entry '1' for key 't.PRIMARY'");
    assert_eq!(answered(&mut server, &duplicate).await, "INSERT INTO shop.t VALUES (1)");
    assert_eq!(answered(&mut server, &in_trans).await, "", "a ping");
    let refused = err_packet(1180, "HY000", "Got error during ROLLBACK");
    assert_eq!(answered(&mut server, &refused).await, "ROLLBACK AND NO CHAIN NO RELEASE");
    assert_eq!(answered(&mut server, &in_trans).await, "", "a ping");
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::TxOpen(true))).await;
    let tx = tx_events(&evs);
    assert!(tx[0].starts_with("failed Server(\"ERROR 1062"), "{evs:?}");
    assert_eq!(tx[1..], ["begun 0", "block true", "tx true"], "{evs:?}");
    kills.abort();
}

#[test]
fn the_monitor_session_only_reads_waits_a_second_and_reads_whole_lists_in_system_time() {
    let monitor = Settings {
        role: SessionRole::Monitor,
        read_only: false,
        select_limit: None,
        lock_wait: None,
        wait_timeout: None,
    };
    let sql = init_sql(&names(&MYSQL_84), &monitor);
    assert!(
        sql.ends_with(
            ", SESSION lock_wait_timeout = 1, SESSION max_execution_time = 5000, \
             SESSION sql_select_limit = 18446744073709551615, SESSION time_zone = 'SYSTEM', \
             SESSION transaction_read_only = ON"
        ),
        "{sql}"
    );
    assert!(!sql.contains("innodb_lock_wait_timeout"), "{sql}");
}

/// A cancel that lands while the server looks up the definer of a `SQL SECURITY DEFINER`
/// routine ends the statement with error 1449 (the definer "does not exist") instead of 1317:
/// once the server says it took the run's kill, the run ends as cancelled. Without a cancel, or
/// with a kill the server refused, 1449 is the server's error as it is.
#[tokio::test(start_paused = true)]
async fn a_definer_lookup_stopped_by_a_cancel_ends_as_cancelled() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let missing = err_packet(1449, "HY000", "The user specified as a definer ('gone'@'%') does not exist");
    // (cancel asked, what became of its kill, ends as cancelled)
    let cases = [
        (true, Some(Kill::Taken(Instant::now())), true),
        (true, Some(Kill::Failed(KillFailure::Refused(KILL_DENIED))), false),
        (false, None, false),
    ];
    for (cancel, kill, cancelled) in cases {
        let Faked { mut server, killer, asked, commands, mut events, session, kills, .. } = faked().await;
        commands
            .send(DbCommand::Execute {
                max_rows: None,
                id: 1,
                statements: vec!["SELECT shop.definer_fn()".into()],
                paging: PagingMode::NoHold,
                tx: TxRule::Auto,
            })
            .unwrap();
        read_packet(&mut server).await.expect("the statement");
        if cancel {
            asked.ask(1);
        }
        server.write_all(&missing).await.unwrap();
        // The kill's answer comes after the statement's.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        if let Some(k) = kill {
            killer.record(k, || true);
        }
        let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { .. })).await;
        match (cancelled, evs.last()) {
            (true, Some(DbEvent::Failed { id: 1, error: DbError::Cancelled, cancelled: true })) => {}
            (false, Some(DbEvent::Failed { id: 1, error: DbError::Server(m), cancelled: false }))
                if m.contains("1449") => {}
            other => panic!("{cancel} {kill:?}: {other:?}"),
        }
        drop(commands);
        drop(server);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), session).await;
        kills.abort();
    }
}

/// The question asks the session's variable by the server's name for it, and `super_read_only`
/// only of MySQL (MariaDB has none).
#[test]
fn the_read_only_question_names_each_servers_variables() {
    assert_eq!(
        ask_read_only(&names(&MYSQL_84)),
        "SELECT CAST(@@SESSION.transaction_read_only AS CHAR), CAST(@@GLOBAL.super_read_only AS CHAR), \
         CAST(@@GLOBAL.innodb_read_only AS CHAR)"
    );
    assert_eq!(
        ask_read_only(&names(&Greeting { mariadb: true, handshake: Version::new(10, 11, 6) })),
        "SELECT CAST(@@SESSION.tx_read_only AS CHAR), NULL, CAST(@@GLOBAL.innodb_read_only AS CHAR)"
    );
    assert!(
        ask_read_only(&names(&Greeting { mariadb: true, handshake: Version::new(11, 4, 2) }))
            .contains("@@SESSION.transaction_read_only")
    );
}

/// The refusal says what the server reported and what it answered.
#[test]
fn a_session_not_made_read_only_says_what_the_server_said() {
    let a = (Some("0".to_string()), Some("0".to_string()), Some("0".to_string()));
    assert_eq!(
        not_read_only(&names(&MYSQL_84), Some("NO"), &a),
        "the server did not make the session read-only (reported transaction_read_only: NO; \
         asked: transaction_read_only 0, super_read_only 0, innodb_read_only 0)"
    );
    let maria = Greeting { mariadb: true, handshake: Version::new(10, 11, 6) };
    assert_eq!(
        not_read_only(&names(&maria), None, &(Some("0".to_string()), None, None)),
        "the server did not make the session read-only (reported tx_read_only: none; \
         asked: tx_read_only 0, innodb_read_only NULL)"
    );
}

/// Each connection's marker is fresh, and only hex digits (it is written into a statement).
#[test]
fn a_marker_is_32_hex_digits_fresh_per_connection() {
    let (a, b) = (token(), token());
    assert_ne!(a, b);
    for t in [&a, &b] {
        assert_eq!(t.len(), 32, "{t}");
        assert!(is_token(t), "{t}");
    }
    assert!(!is_token("0123456789abcdef0123456789abcdeF"));
    assert!(!is_token("0123456789abcdef0123456789abcde'"));
    assert!(!is_token("0123"));
    // A killer never keeps one that is not.
    let opts = mysql_async::Opts::from_url("mysql://datarig@127.0.0.1:1/").unwrap();
    let k = Killer::new(Route::new("127.0.0.1", 1, None), opts, 7, Some("x' OR 1".into()));
    assert!(k.token.is_none());
}

/// The marker goes with the login, next to the program's name.
#[test]
fn the_marker_is_a_connection_attribute() {
    let route = Route::new("127.0.0.1", 3306, None);
    let opts = Target::of(&mysql("127.0.0.1")).unwrap().opts(None, "datarig-q-test", &route);
    let attrs = marked(&opts, "0123456789abcdef0123456789abcdef").connect_attributes().cloned().unwrap();
    assert_eq!(attrs.get("datarig_session").map(String::as_str), Some("0123456789abcdef0123456789abcdef"));
    assert_eq!(attrs.get("program_name").map(String::as_str), Some("datarig-q-test"));
}

/// A session is confirmed when the server lists its marker on its own id, and that id is the
/// handshake's (its lower 32 bits: MariaDB's ids may have more).
#[test]
fn a_session_is_confirmed_by_its_marker_on_its_own_id() {
    assert!(own_verdict(7, 7, Some(7)));
    assert!(!own_verdict(7, 7, None), "no marker listed (performance_schema off, not readable)");
    assert!(!own_verdict(7, 7, Some(8)), "the marker on another id");
    assert!(!own_verdict(7, 9, Some(9)), "an id of its own from something in between");
    let wide = (1u64 << 32) + 7;
    assert!(own_verdict(7, wide, Some(wide)), "a 64-bit id whose lower 32 bits are the handshake's");
    assert!(!own_verdict(7, wide, Some(7)), "the full ids are compared");
    // MariaDB 10.6 to 11.x list the marker's id as a signed INT, which stops at 2147483647: a
    // larger id never matches it, and the session is not confirmed.
    assert!(!own_verdict(1 << 31, 1 << 31, Some(2_147_483_647)));
    assert_eq!(
        side_verdict(1 << 31, 9, Some((9, 1, Some(2_147_483_647), Some(9)))),
        Err(Unconfirmed::OtherId(Some(2_147_483_647)))
    );
}

/// A cancel's connection sends the kill only when the server it reached lists the session's
/// marker once, on the session's id, and its own marker on its own id, the handshake's.
#[test]
fn a_cancel_is_sent_only_where_the_server_confirms_both_markers() {
    let wide = (1u64 << 32) + 9;
    assert_eq!(side_verdict(7, 9, Some((9, 1, Some(7), Some(9)))), Ok(()));
    assert_eq!(side_verdict(7, 9, Some((wide, 1, Some(7), Some(wide)))), Ok(()), "MariaDB 64-bit id");
    assert_eq!(side_verdict(7, 9, None), Err(Unconfirmed::NoAnswer));
    assert_eq!(side_verdict(7, 9, Some((9, 0, None, Some(9)))), Err(Unconfirmed::Marked(0)), "another server");
    assert_eq!(side_verdict(7, 9, Some((9, 2, Some(7), Some(9)))), Err(Unconfirmed::Marked(2)));
    assert_eq!(side_verdict(7, 9, Some((9, 1, Some(8), Some(9)))), Err(Unconfirmed::OtherId(Some(8))), "other id");
    assert_eq!(side_verdict(wide, 9, Some((9, 1, Some(7), Some(9)))), Err(Unconfirmed::OtherId(Some(7))));
    assert_eq!(side_verdict(7, 9, Some((9, 1, Some(7), None))), Err(Unconfirmed::SideUnmarked));
    assert_eq!(side_verdict(7, 9, Some((9, 1, Some(7), Some(10)))), Err(Unconfirmed::SideUnmarked));
    assert_eq!(side_verdict(7, 9, Some((10, 1, Some(7), Some(10)))), Err(Unconfirmed::SideNotDirect), "not direct");
}

/// A session whose marker was never confirmed is never cancelled from the side: nothing is
/// dialled (nothing listens on port 1, which would say so), and why is said.
#[tokio::test]
async fn a_session_never_confirmed_sends_no_cancel() {
    let opts = mysql_async::Opts::from_url("mysql://datarig@127.0.0.1:1/").unwrap();
    let k = Killer::new(Route::new("127.0.0.1", 1, None), opts, 7, None);
    k.kill_query().await;
    assert_eq!(*k.watch().borrow(), Kill::Failed(KillFailure::NotSent));
    assert_eq!(k.not_sent(), CancelFailure::NotSent(Box::new(DbError::CancelUnconfirmed)));
    assert!(!k.still_there().await);
}

/// A server that does not confirm the session (its marker is listed twice there): the cancel's
/// connection sends no kill, and the kill was not sent, as it could not be confirmed.
#[tokio::test]
async fn a_cancel_the_server_does_not_confirm_is_not_sent() {
    let (killer, mut server) = killer_on_a_fake_server();
    let kill_server = tokio::spawn(async move {
        greet(&mut server).await;
        logged_in(&mut server).await;
        read_packet(&mut server).await.expect("the check");
        server.write_all(&text_row(&[Some("7"), Some("2"), Some("7"), Some("7")])).await.unwrap();
        read_packet(&mut server).await
    });
    killer.kill_query().await;
    assert_eq!(*killer.watch().borrow(), Kill::Failed(KillFailure::NotSent));
    assert_eq!(killer.not_sent(), CancelFailure::NotSent(Box::new(DbError::CancelUnconfirmed)));
    let next = kill_server.await.unwrap();
    assert!(next.as_deref().is_none_or(|p| p.first() != Some(&3)), "no kill: {next:?}");
}

/// The same for whether the statement is still there: not asked, and not there.
#[tokio::test]
async fn a_statement_the_server_does_not_confirm_is_not_still_there() {
    let (killer, mut server) = killer_on_a_fake_server();
    let probe = tokio::spawn(async move {
        greet(&mut server).await;
        logged_in(&mut server).await;
        read_packet(&mut server).await.expect("the check");
        server.write_all(&text_row(&[Some("7"), Some("1"), Some("7"), None])).await.unwrap();
        read_packet(&mut server).await
    });
    assert!(!killer.still_there().await);
    let next = probe.await.unwrap();
    assert!(next.as_deref().is_none_or(|p| p.first() != Some(&3)), "no probe: {next:?}");
}

/// The dev or CI server (`DATARIG_TEST_MYSQL_URL`, MySQL or MariaDB), or `None`: skipped.
fn live_url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MYSQL_URL") {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            let required = std::env::var("DATARIG_REQUIRE_MYSQL").is_ok_and(|v| v == "1");
            assert!(!required, "DATARIG_TEST_MYSQL_URL must be set");
            eprintln!("SKIPPED {test}: set DATARIG_TEST_MYSQL_URL");
            None
        }
    }
}

/// A query session opened on `url` as the driver opens one, its route, and the options its
/// cancel logs in with.
async fn live_session(url: &str) -> (Opened, Route, Opts) {
    let sslmode = std::env::var("DATARIG_TEST_MYSQL_SSLMODE").unwrap_or_else(|_| "DISABLED".into());
    let cfg = ConnectionConfig { driver: "mysql".into(), dsn: Some(url.into()), sslmode, ..Default::default() };
    let target = Target::of(&cfg).unwrap();
    let route = target.route(None).unwrap();
    let settings = Settings {
        role: SessionRole::Query,
        read_only: false,
        select_limit: None,
        lock_wait: None,
        wait_timeout: None,
    };
    let opts = target.opts(None, "datarig-q-zz-marker", &route);
    let opened = open(&route, opts.clone(), settings, &[]).await.map_err(|e| e.0).unwrap();
    (opened, route, opts)
}

/// A cancel never stops another connection's statement: connection B of the same account runs
/// `SELECT SLEEP(3)`; a cancel of session A aimed at B's id (as when the same id names another
/// client's connection on another server behind the same name) finds A's marker on A's id,
/// not B's: nothing is sent, and B's statement runs to its end.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_never_stops_another_connections_statement() {
    let Some(url) = live_url("a_cancel_never_stops_another_connections_statement") else { return };
    let (a, route, opts) = live_session(&url).await;
    assert!(a.token.is_some(), "the dev and CI servers have performance_schema on: A is confirmed");
    let mut b = Conn::new(Opts::from_url(&url).unwrap()).await.unwrap();
    let b_id: u64 = b.query_first("SELECT CONNECTION_ID()").await.unwrap().unwrap();
    assert_ne!(b_id, a.id);
    let sleeping = tokio::spawn(async move {
        let slept = b.query_first::<u64, _>("SELECT SLEEP(3)").await;
        (slept, b)
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let killer = Killer::new(route, opts, b_id, a.token.clone());
    killer.kill_query().await;
    let (slept, b) = sleeping.await.unwrap();
    assert!(matches!(slept, Ok(Some(0))), "B's statement ran to its end: {slept:?}");
    assert_eq!(*killer.watch().borrow(), Kill::Failed(KillFailure::NotSent));
    assert_eq!(killer.not_sent(), CancelFailure::NotSent(Box::new(DbError::CancelUnconfirmed)));
    quit(b).await;
    quit(a.conn).await;
}

/// A cancel whose session marker the server does not know (as on another server) is not sent;
/// the session's own, confirmed, is: it stops the session's statement, and the statement is
/// seen running before that.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_is_sent_only_with_the_marker_the_server_lists_on_the_session() {
    let Some(url) = live_url("a_cancel_is_sent_only_with_the_marker_the_server_lists_on_the_session") else {
        return;
    };
    let (a, route, opts) = live_session(&url).await;
    let (id, mine) = (a.id, a.token.clone());
    assert!(mine.is_some(), "the dev and CI servers have performance_schema on: A is confirmed");
    let mut conn = a.conn;
    let t0 = std::time::Instant::now();
    let sleeping = tokio::spawn(async move {
        let slept = conn.query_first::<u64, _>("SELECT SLEEP(3)").await;
        (slept, conn)
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let unknown = Killer::new(route.clone(), opts.clone(), id, Some(token()));
    assert!(!unknown.still_there().await);
    unknown.kill_query().await;
    assert_eq!(unknown.not_sent(), CancelFailure::NotSent(Box::new(DbError::CancelUnconfirmed)));
    let own = Killer::new(route, opts, id, mine);
    assert!(own.still_there().await, "the session's statement runs");
    own.kill_query().await;
    assert!(matches!(*own.watch().borrow(), Kill::Taken(_)), "{:?}", *own.watch().borrow());
    let (slept, conn) = sleeping.await.unwrap();
    assert!(!matches!(slept, Ok(Some(0))), "stopped: {slept:?}");
    assert!(t0.elapsed() < std::time::Duration::from_millis(2900), "{:?}", t0.elapsed());
    quit(conn).await;
}

/// A cancel asked while the session sets its statement up (here its `sql_select_limit`), when
/// nothing runs for a kill to stop: the statement is never sent, and the run ends cancelled.
#[tokio::test]
async fn a_cancel_while_the_statement_is_set_up_sends_no_statement() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, asked, commands, mut events, session, kills, .. } = faked().await;
    let select = "SELECT v FROM shop.t";
    commands
        .send(DbCommand::Execute {
            max_rows: None,
            id: 1,
            statements: vec![select.into()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
        })
        .unwrap();
    let set = read_packet(&mut server).await.expect("the limit");
    let set = String::from_utf8_lossy(&set[1..]).into_owned();
    assert!(set.starts_with("SET SESSION sql_select_limit"), "{set}");
    // The user cancels while the limit is set: the run is marked, no kill is sent.
    asked.ask(1);
    server.write_all(&ok_packet(0x0002)).await.unwrap();
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { .. })).await;
    assert!(
        matches!(evs.last(), Some(DbEvent::Failed { id: 1, error: DbError::Cancelled, cancelled: true })),
        "{evs:?}"
    );
    let mut buf = [0u8; 256];
    let after = tokio::time::timeout(std::time::Duration::from_millis(500), server.read(&mut buf)).await;
    if let Ok(Ok(n)) = after {
        assert!(!String::from_utf8_lossy(&buf[..n]).contains(select), "the statement was sent");
    }
    drop(commands);
    drop(server);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), session).await;
    kills.abort();
}

/// A marker the server lists on two connections confirms neither (a proxy that copies
/// attributes, a token seen and reused): only one connection with it is the session.
#[test]
fn a_marker_listed_twice_confirms_nothing() {
    let t = "0123456789abcdef0123456789abcdef";
    for sql in [own_sql(t), side_sql(t, t)] {
        assert!(sql.contains(&marked_once(t)), "{sql}");
        assert!(sql.ends_with(" LIMIT 1"), "{sql}");
    }
    assert!(marked_once(t).starts_with("(SELECT IF(COUNT(*) = 1, MIN(PROCESSLIST_ID), NULL) FROM"));
}

/// The same, on the server: two connections carrying one marker read no id for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_marker_on_two_connections_is_not_confirmed_live() {
    let Some(url) = live_url("a_marker_on_two_connections_is_not_confirmed_live") else { return };
    let t = token();
    let opts = marked(&Opts::from_url(&url).unwrap(), &t);
    let mut a = Conn::new(opts.clone()).await.unwrap();
    let (id, marker): (u64, Option<u64>) = a.query_first(own_sql(&t)).await.unwrap().unwrap();
    assert_eq!(marker, Some(id), "one connection with it: its id");
    let b = Conn::new(opts).await.unwrap();
    let (id, marker): (u64, Option<u64>) = a.query_first(own_sql(&t)).await.unwrap().unwrap();
    assert_eq!(marker, None, "two connections with it: none");
    assert!(!own_verdict(low32(id), id, marker));
    quit(a).await;
    quit(b).await;
}

/// What a session's connection knows of its own id as it opened: only the lookup with its
/// marker confirms it is the server's own connection (the server lists the marker on that id and
/// the handshake has its lower 32 bits); an id whose lower 32 bits are not the handshake's says a
/// proxy in between numbers its clients; anything else (an id read alone, a marker not listed or
/// listed on another id, nothing read) leaves it not known, as a proxy may pass the server's id
/// on. The id is the server's answer, else the handshake's.
#[test]
fn the_own_id_is_read_alone_after_a_failed_marker_lookup() {
    let t = || "zz-token".to_string();
    assert_eq!(OWN_ID_SQL, "SELECT CONNECTION_ID() LIMIT 1");
    assert_eq!(own_of(7, t(), OwnRead::Marked(7, Some(7))), (7, Some(t()), Some(true)));
    assert_eq!(own_of(7, t(), OwnRead::Marked(7, None)), (7, None, None));
    assert_eq!(own_of(7, t(), OwnRead::Marked(7, Some(8))), (7, None, None));
    assert_eq!(own_of(7, t(), OwnRead::Marked(9, Some(9))), (9, None, Some(false)));
    assert_eq!(own_of(7, t(), OwnRead::Marked(9, None)), (9, None, Some(false)));
    // MariaDB's ids may pass 32 bits: the handshake has the lower ones.
    let big = (1u64 << 32) | 7;
    assert_eq!(own_of(7, t(), OwnRead::Marked(big, Some(big))), (big, Some(t()), Some(true)));
    assert_eq!(own_of(7, t(), OwnRead::IdOnly(big)), (big, None, None));
    assert_eq!(own_of(7, t(), OwnRead::IdOnly(7)), (7, None, None));
    assert_eq!(own_of(7, t(), OwnRead::IdOnly(9)), (9, None, Some(false)));
    assert_eq!(own_of(7, t(), OwnRead::Unread), (7, None, None));
}

/// The id shown for display only: when the connection read its id and it is the handshake's
/// (lower 32 bits) but the marker did not confirm it. It comes only with a session not
/// confirmed: no marker to stop a statement by (`token` `None`), and facts that do not say the
/// session reaches the server directly.
#[test]
fn the_shown_id_never_confirms_the_session() {
    let t = || "zz-token".to_string();
    let big = (1u64 << 32) | 7;
    for (read, shown) in [
        (OwnRead::Marked(7, Some(7)), false),
        (OwnRead::Marked(7, None), true),
        (OwnRead::Marked(7, Some(8)), true),
        (OwnRead::Marked(9, None), false),
        (OwnRead::IdOnly(7), true),
        (OwnRead::IdOnly(big), true),
        (OwnRead::IdOnly(9), false),
        (OwnRead::Unread, false),
    ] {
        let (_, token, own) = own_of(7, t(), read);
        assert_eq!(shown_of(own, read), shown, "{read:?}");
        if shown {
            // No marker to stop a statement by: the server cancel is not offered either.
            let marker = marker_of(token.as_deref());
            assert_eq!(marker, Fact::No(datarig_core::engine::Why::MarkerUnconfirmed), "{read:?}");
            let g = Greeting { mariadb: true, handshake: Version::new(11, 4, 13) };
            let report = crate::engine::VersionReport::agreeing(&g);
            let f = crate::engine::opened_facts(&g, &report, own, Fact::Known(()), marker);
            assert_eq!(
                f.engine().spec().cancel.server_cancel(&f),
                Fact::No(datarig_core::engine::Why::MarkerUnconfirmed)
            );
            assert_eq!((token, own), (None, None), "{read:?}: never confirmed");
            let g = Greeting { mariadb: true, handshake: Version::new(11, 4, 13) };
            let f = crate::engine::facts(&g, &crate::engine::VersionReport::agreeing(&g), own);
            assert_eq!(f.topology, Fact::Unknown(datarig_core::engine::Why::NotChecked), "{read:?}");
        }
    }
}

/// Whether `performance_schema` is on, from the server's answer: `1`/`ON` on, `0`/`OFF` off,
/// anything else or no answer not known.
#[test]
fn performance_schema_is_read_from_the_servers_answer() {
    use datarig_core::engine::{Feature, Why};
    assert_eq!(PERFORMANCE_SCHEMA_SQL, "SELECT @@GLOBAL.performance_schema LIMIT 1");
    let off = Fact::No(Why::FeatureOff(Feature::PerformanceSchema));
    for (answer, want) in [
        (Some("1"), Fact::Known(())),
        (Some("ON"), Fact::Known(())),
        (Some(" on "), Fact::Known(())),
        (Some("0"), off.clone()),
        (Some("OFF"), off),
        (Some(""), Fact::Unknown(Why::NotChecked)),
        (Some("2"), Fact::Unknown(Why::NotChecked)),
        (None, Fact::Unknown(Why::NotChecked)),
    ] {
        assert_eq!(performance_schema(answer), want, "{answer:?}");
    }
}

/// On a session whose client character set the app does not read, a statement the app wrote that
/// holds a byte outside ASCII (a peek of a table with such a name) is not sent, and says why. On a
/// session in `utf8mb4` the same peek is sent.
#[tokio::test(start_paused = true)]
async fn an_app_statement_outside_ascii_is_not_sent_in_a_foreign_charset() {
    use datarig_core::driver::{DbCommand, DbEvent};
    let peek = |id: u64, sql: &str| DbCommand::Peek { id, sql: sql.to_string(), max_rows: 10 };
    let foreign = Tracked { client_charset: Some("gbk".into()), ..Tracked::utf8() };
    let Faked { mut server, commands, mut events, .. } = faked_with(foreign).await;
    commands.send(peek(1, "SELECT * FROM `shop`.`zz_\u{d45c}`")).unwrap();
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Peeked { .. })).await;
    assert!(
        matches!(
            evs.last(),
            Some(DbEvent::Peeked { id: 1, result: Err(DbError::ForeignCharsetText { reconnect: false }) })
        ),
        "{evs:?}"
    );
    assert!(nothing_sent(&mut server).await, "nothing sent");
    let Faked { mut server, commands, .. } = faked().await;
    commands.send(peek(3, "SELECT * FROM `shop`.`zz_\u{d45c}`")).unwrap();
    assert!(read_packet(&mut server).await.is_some(), "sent in utf8mb4");
}

/// Whether the client sent nothing for a while (nor closed).
async fn nothing_sent(server: &mut tokio::io::DuplexStream) -> bool {
    let mut byte = [0u8; 1];
    tokio::time::timeout(std::time::Duration::from_millis(50), server.read(&mut byte)).await.is_err()
}

/// A run whose procedure switched the session's client character set to one the app does not
/// read (the session asks what the call changed, and the server answers `gbk`) stops there: the
/// statement after it is not sent, and the run says why. Answered `utf8mb4`, the run goes on.
#[tokio::test(start_paused = true)]
async fn a_charset_turned_foreign_during_a_run_stops_it() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    for (client, goes_on) in [("gbk", false), ("utf8mb4", true)] {
        let Faked { mut server, commands, mut events, .. } = faked().await;
        let statements = vec!["CALL zz_p()".to_string(), "SELECT 1".to_string()];
        commands
            .send(DbCommand::Execute {
                max_rows: None,
                id: 1,
                statements,
                paging: PagingMode::NoHold,
                tx: TxRule::Auto,
            })
            .unwrap();
        assert_eq!(answered(&mut server, &ok_packet(0x0002)).await, "CALL zz_p()");
        let values = text_row(&[Some(""), Some("SYSTEM"), Some(client), Some(client), Some(client)]);
        assert_eq!(answered(&mut server, &values).await, crate::session::ASK_VALUES, "{client}");
        if goes_on {
            // The session's page limit may go first.
            let mut sent = answered(&mut server, &ok_packet(0x0002)).await;
            if sent.starts_with("SET SESSION sql_select_limit") {
                sent = answered(&mut server, &ok_packet(0x0002)).await;
            }
            assert_eq!(sent, "SELECT 1");
            continue;
        }
        let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { .. } | DbEvent::Done { .. })).await;
        assert!(
            matches!(evs.last(), Some(DbEvent::Failed { id: 1, error: DbError::CharsetChangedInRun, .. })),
            "{evs:?}"
        );
        assert!(nothing_sent(&mut server).await, "the statement after the call is not sent");
    }
}

/// On a session whose client character set the app does not read, no text that holds a character
/// outside ASCII is sent, a run of the user's included and one the app wrote (a filter on a
/// value of a cell): each fails at once saying why. A run of ASCII alone is sent.
#[tokio::test(start_paused = true)]
async fn a_run_outside_ascii_is_not_sent_in_a_foreign_charset() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let foreign = Tracked { client_charset: Some("gbk".into()), ..Tracked::utf8() };
    let Faked { mut server, commands, mut events, .. } = faked_with(foreign).await;
    let run = |id: u64, sql: &str| DbCommand::Execute {
        max_rows: None,
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::NoHold,
        tx: TxRule::Auto,
    };
    for (id, sql) in [(1, "SELECT '\u{d45c}'"), (2, "SELECT * FROM `shop`.`t` WHERE `v` = '\u{d45c}' LIMIT 501")] {
        commands.send(run(id, sql)).unwrap();
        let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { .. } | DbEvent::Done { .. })).await;
        assert!(
            matches!(evs.last(), Some(DbEvent::Failed { id: i, error: DbError::ForeignCharsetText { reconnect: false }, .. }) if *i == id),
            "{sql}: {evs:?}"
        );
    }
    assert!(nothing_sent(&mut server).await, "nothing sent");
    commands.send(run(3, "SELECT 1")).unwrap();
    assert_eq!(next_request(&mut server).await, "SELECT 1");
}

/// The server's answer to whatever the session asks in [`serve_utf8mb4`]: the session's values
/// and its client character set in `utf8mb4`, an `OK` to anything else.
fn utf8mb4_answer(request: &str) -> Vec<u8> {
    if request == crate::session::ASK_VALUES {
        text_row(&[Some(""), Some("SYSTEM"), Some("utf8mb4"), Some("utf8mb4"), Some("utf8mb4")])
    } else if request == crate::session::ASK_CLIENT_CHARSET {
        text_row(&[Some("utf8mb4")])
    } else {
        ok_packet(0x0002)
    }
}

/// A script as a dump tool writes it (its executable comments that save, set and give back the
/// client's character set, a table in `utf8mb4`), run on a session in `utf8mb4`, runs whole: its
/// character set never leaves one the app reads.
#[tokio::test(start_paused = true)]
async fn a_dump_style_script_runs_whole_in_utf8mb4() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, commands, mut events, .. } = faked().await;
    let script = [
        "/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */",
        "/*!40101 SET NAMES utf8mb4 */",
        "CREATE TABLE `zz_dump` (`id` int NOT NULL, PRIMARY KEY (`id`)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
        "INSERT INTO `zz_dump` VALUES (1)",
        "/*!40101 SET CHARACTER_SET_CLIENT=@OLD_CHARACTER_SET_CLIENT */",
    ];
    let statements = script.iter().map(|s| s.to_string()).collect();
    commands
        .send(DbCommand::Execute { max_rows: None, id: 1, statements, paging: PagingMode::NoHold, tx: TxRule::Auto })
        .unwrap();
    let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let served = tokio::spawn({
        let log = log.clone();
        async move {
            while let Some(p) = read_packet_within(&mut server, std::time::Duration::from_secs(3600)).await {
                let request = String::from_utf8_lossy(&p[1..]).into_owned();
                if server.write_all(&utf8mb4_answer(&request)).await.is_err() {
                    break;
                }
                log.lock().unwrap().push(request);
            }
        }
    });
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { .. } | DbEvent::Done { .. })).await;
    let sent = log.lock().unwrap().clone();
    served.abort();
    assert!(matches!(evs.last(), Some(DbEvent::Done { id: 1, .. })), "{evs:?}: sent {sent:?}");
    for sql in script {
        assert!(sent.iter().any(|s| s == sql), "{sql} sent: {sent:?}");
    }
}

/// A run with `SET NAMES gbk` in its middle, which the server does not report, stops right after
/// it: the session asks its client character set, and the statement after it is not sent.
#[tokio::test(start_paused = true)]
async fn a_switch_in_the_middle_of_a_run_stops_it_right_after() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, commands, mut events, .. } = faked().await;
    let statements = ["SELECT 1", "SET NAMES gbk", "SELECT 2"].map(String::from).to_vec();
    commands
        .send(DbCommand::Execute { max_rows: None, id: 1, statements, paging: PagingMode::NoHold, tx: TxRule::Auto })
        .unwrap();
    assert_eq!(answered(&mut server, &ok_packet(0x0002)).await, "SELECT 1");
    assert_eq!(answered(&mut server, &ok_packet(0x0002)).await, "SET NAMES gbk");
    assert_eq!(answered(&mut server, &text_row(&[Some("gbk")])).await, crate::session::ASK_CLIENT_CHARSET);
    let evs = events_until(&mut events, |e| matches!(e, DbEvent::Failed { .. } | DbEvent::Done { .. })).await;
    assert!(matches!(evs.last(), Some(DbEvent::Failed { id: 1, error: DbError::CharsetChangedInRun, .. })), "{evs:?}");
    assert!(nothing_sent(&mut server).await, "SELECT 2 is not sent");
}

/// A read that names a column such as `names`, on a session in `utf8mb4` whose server reports no
/// change, sends nothing after it: `SELECT FOUND_ROWS()` that follows is the next request, and
/// answers the read's count.
#[tokio::test(start_paused = true)]
async fn a_read_naming_a_charset_word_sends_nothing_after_it() {
    use datarig_core::driver::{DbCommand, DbEvent, PagingMode, TxRule};
    let Faked { mut server, commands, mut events, .. } = faked().await;
    let statements =
        ["SELECT SQL_CALC_FOUND_ROWS names FROM t LIMIT 1", "SELECT FOUND_ROWS()"].map(String::from).to_vec();
    commands
        .send(DbCommand::Execute { max_rows: None, id: 1, statements, paging: PagingMode::NoHold, tx: TxRule::Auto })
        .unwrap();
    let mut sent = Vec::new();
    loop {
        let request = next_request(&mut server).await;
        let answer = if request == "SELECT FOUND_ROWS()" { text_row(&[Some("3")]) } else { ok_packet(0x0002) };
        server.write_all(&answer).await.unwrap();
        let last = request == "SELECT FOUND_ROWS()";
        sent.push(request);
        if last {
            break;
        }
    }
    let evs = events_until(&mut events, |e| {
        matches!(e, DbEvent::Failed { .. } | DbEvent::Page { columns: Some(_), .. } | DbEvent::Done { .. })
    })
    .await;
    assert!(
        !sent.iter().any(|s| s.contains("@@SESSION.character_set_client")),
        "no question between the two: {sent:?}"
    );
    let at = sent.iter().position(|s| s.starts_with("SELECT SQL_CALC_FOUND_ROWS")).expect("the read");
    assert_eq!(
        sent[at + 1..].iter().filter(|s| !s.starts_with("SET SESSION sql_select_limit")).collect::<Vec<_>>(),
        ["SELECT FOUND_ROWS()"],
        "{sent:?}"
    );
    assert!(
        matches!(evs.last(), Some(DbEvent::Page { rows, .. }) if rows == &[vec![Some("3".to_string())]]),
        "{evs:?}"
    );
}

/// Without a confirmed marker the query names the connection by its number only when the server
/// lists it under the one it was greeted with.
#[test]
fn a_connection_is_looked_for_by_its_number_only_when_it_is_its_own() {
    let sql = listed_there(77, 77, Some(77), 1_700_000_000, "UP").expect("its own");
    assert!(sql.contains("WHERE ID = 77 AND") && sql.ends_with("<= 1700000000"), "{sql}");
    assert_eq!(listed_there(77, 77, Some(78), 1, "UP"), None, "another connection ran it");
    assert_eq!(listed_there(77, 77, None, 1, "UP"), None, "not listed");
    assert_eq!(listed_there(5, 77, Some(77), 1, "UP"), None, "a proxy greeted it");
}
