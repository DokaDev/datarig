//! A connection string with a password in it: no screen and no line of `errors.log` ever has a piece of
//! that, however it is written, for each engine. What is known for certain, the server and the database,
//! is shown.

use crate::common;
use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbError, DbEvent, Driver, PingError, ServerMessage};
use datarig_core::fault::{Fault, FaultKind};
use datarig_core::profile::session::{Dbms, SessionPreset};
use datarig_core::profile::ssh::SshSettings;
use datarig_core::profile::tunnel::TunnelPreset;
use datarig_core::profile::{ConnectionConfig, dsn};
use datarig_core::transport::{BoxedStream, DialError, Dialer, DialerRef};
use datarig_i18n::Lang;
use datarig_tui::app::TabKind;
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::tabs::TableRef;
use futures::future::BoxFuture;
use ratatui::crossterm::event::KeyCode;
use std::sync::Arc;
use std::time::Duration;

const MARK: &str = "zzMARK";

/// Each with what may be seen of it, when it is certain.
const STRINGS: &[(&str, &str, Option<&str>)] = &[
    ("postgres", "host=srv port=1 user=me password=zzMARK dbname=shop", Some("srv:1")),
    ("postgres", "host=srv user=me passfile='/a zzMARK' dbname=shop", Some("srv")),
    ("postgres", "host=srv user=me password=a zzMARK dbname=shop", None),
    ("postgres", "postgres://me:zzMARK@srv,srv2/shop", Some("srv,srv2")),
    ("postgres", "postgres://me:zz/zzMARK@srv:1/shop", None),
    ("postgres", "postgres://me:1/zzMARK@srv:1/shop", None),
    ("postgres", "postgres://me:1?zzMARK@srv:1/shop", None),
    ("postgres", "postgres://me:a@zzMARK@srv:1/shop?application_name=x", Some("srv:1")),
    ("postgres", "postgres://me:a%zzMARK@srv:1/shop", Some("srv:1")),
    ("postgres", "postgres://me@srv:1/shop?password=zzMARK&application_name=x", Some("srv:1")),
    ("postgres", "postgresql://me@srv:1/shop?sslpassword=zzMARK", Some("srv:1")),
    ("mysql", "mysql://me:zzMARK@srv:1/shop?x=1", Some("srv:1")),
    ("mysql", "mysql://me:zz/zzMARK@srv:1/shop", None),
    ("mariadb", "mariadb://me:zz:zzMARK@srv:1/shop?password=zzMARK", Some("srv:1")),
    ("sqlserver", "sqlserver://sa:zzMARK@srv:1/shop?encrypt=true", Some("srv:1")),
    ("sqlserver", "mssql://sa:zz?zzMARK@srv:1/shop", None),
    ("sqlserver", "sqlserver://srv:1;user=sa;password=zzMARK", None),
    ("sqlserver", "sqlserver://srv:1/shop;password=zzMARK", None),
    ("sqlserver", "jdbc:sqlserver://srv:1;databaseName=shop;user=sa;password=zzMARK", None),
    ("sqlserver", "Server=srv,1;Database=shop;User Id=sa;Password=zzMARK;", None),
    ("sqlserver", "Data Source=srv;User=sa;Pwd=zzMARK", None),
    ("postgres", "jdbc:postgresql://srv:1/shop?user=me&password=zzMARK", Some("srv:1")),
    ("postgres", "host=srv user=me password=x zzMARK=1 dbname=shop", Some("srv")),
    ("sqlserver", "sqlserver:/sa:zzMARK@srv:1/shop?encrypt=true", None),
    ("postgres", "jdbc:postgresql://me:zzMARK@srv:1/shop?x=1", Some("srv:1")),
    ("postgres", "postgre://me:zzMARK@srv:1/shop?x=1", Some("srv:1")),
];

struct Look {
    h: Harness,
    what: String,
}

impl Look {
    /// The screen, at each width, has no piece of the password.
    fn at(&mut self, place: &str) -> String {
        let mut wide = String::new();
        for (w, h) in [(80, 24), (120, 40), (260, 60)] {
            wide = self.h.screen(w, h);
            assert!(!wide.contains(MARK), "{} on {place}, {w}x{h}:\n{wide}", self.what);
        }
        wide
    }

    fn escape(&mut self) {
        while self.h.overlay_kind().is_some() {
            self.h.settle();
            self.h.key(KeyCode::Esc);
            if self.h.overlay_kind() == Some(OverlayKind::Confirm) {
                self.h.settle();
                self.h.keys("y");
            }
        }
    }
}

fn config(driver: &str, dsn: &str) -> Config {
    let of = |name: &str| ConnectionConfig {
        name: name.into(),
        driver: driver.into(),
        dsn: Some(dsn.into()),
        password: "typed".into(),
        ..ConnectionConfig::default()
    };
    let dbms = match driver {
        "postgres" => Dbms::Postgres,
        "sqlserver" => Dbms::SqlServer,
        _ => Dbms::MySql,
    };
    let hop = SshSettings { host: "bastion".into(), user: "me".into(), ..SshSettings::default() };
    Config {
        connections: vec![of("one"), of("two"), ConnectionConfig { tunnel: Some("hop".into()), ..of("via") }],
        tunnels: vec![TunnelPreset::new("hop", hop)],
        sessions: vec![SessionPreset::new("start", dbms, vec!["SET a = 1".into()])],
        ..Config::default()
    }
}

#[test]
fn a_password_in_a_connection_string_is_on_no_screen() {
    for (i, (driver, dsn, certain)) in STRINGS.iter().enumerate() {
        let state = std::env::temp_dir().join(format!("datarig-address-{}-{i}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        let mut h = Harness::with_config(&config(driver, dsn), Lang::En);
        h.app.set_paths(datarig_core::paths::Paths { data: None, state: Some(state.clone()) });
        let mut l = Look { h, what: dsn.to_string() };
        l.at("the start");
        // The lists of connections.
        l.h.command("conn.quick_connect");
        l.at("quick connect");
        l.escape();
        l.h.ctrl('o');
        assert_eq!(l.h.overlay_kind(), Some(OverlayKind::QuickConnect));
        l.at("quick connect");
        l.escape();
        l.h.ctrl('k');
        l.h.type_text("conn ");
        let list = l.at("the command line's connections");
        assert!(list.contains(certain.unwrap_or("(DSN)")), "{dsn}:\n{list}");
        l.escape();
        // The form, and its tests.
        l.h.explore("one");
        l.h.keys("e");
        assert!(l.h.form_open(), "{dsn}");
        l.at("the form");
        for _ in 0..12 {
            l.h.key(KeyCode::Tab);
            l.at("the form, further on");
        }
        l.h.ctrl('t');
        l.at("the form's test");
        l.escape();
        // Connected: its tab, the session's settings, and the Startup SQL's test, which asks for one of two.
        for name in ["one", "two"] {
            l.h.explore(name);
            l.h.key(KeyCode::Enter);
            l.at("connecting");
            l.h.meta_db(name, DbEvent::Connected);
            l.h.db(DbEvent::Schemas(Ok(vec!["shop".into()])));
        }
        let tab = l.at("the tab");
        assert!(tab.contains(certain.unwrap_or("(DSN)")), "{dsn}:\n{tab}");
        l.h.command("session.show");
        assert_eq!(l.h.overlay_kind(), Some(OverlayKind::SessionView), "{dsn}");
        l.at("the session view");
        l.escape();
        let id = l.h.app.session_presets[0].id;
        select(&mut l.h, |k| matches!(k, RowKind::Session(s) if *s == id));
        l.h.keys("t");
        assert_eq!(l.h.overlay_kind(), Some(OverlayKind::Picker), "{dsn}: {}", l.h.screen(120, 40));
        let list = l.at("the Startup SQL's connections");
        assert!(list.contains(certain.unwrap_or("(DSN)")), "{dsn}:\n{list}");
        l.escape();
        // The tunnel that the third one goes through.
        select(&mut l.h, |k| matches!(k, RowKind::Tunnel(_)));
        l.at("the tunnel");
        l.h.keys("t");
        l.at("the tunnel's test");
        l.h.keys("e");
        l.at("the tunnel's form");
        l.escape();
        l.h.command("messages");
        l.at("the messages");
        l.escape();
        l.h.explore("two");
        l.h.keys("d");
        l.at("the question to delete it");
        l.escape();
        let log = std::fs::read_to_string(state.join("errors.log")).unwrap_or_default();
        assert!(!log.contains(MARK), "{dsn}: {log}");
        let _ = std::fs::remove_dir_all(&state);
    }
}

/// Options that an older version saved as a part of the host or the database.
#[test]
fn a_password_in_a_field_of_its_own_is_on_no_screen() {
    for (host, database) in [("srv;user=sa;password=zzMARK", "shop"), ("srv", "shop;Pwd=zzMARK")] {
        let mut cfg = config("sqlserver", "");
        for c in &mut cfg.connections {
            (c.dsn, c.host, c.database) = (None, host.into(), database.into());
        }
        let h = Harness::with_config(&cfg, Lang::En);
        let mut l = Look { h, what: format!("{host} {database}") };
        l.at("the start");
        l.h.ctrl('k');
        l.h.type_text("conn ");
        l.at("the command line's connections");
        l.escape();
        l.h.explore("one");
        l.h.keys("e");
        for _ in 0..12 {
            l.at("the form");
            l.h.key(KeyCode::Tab);
        }
        l.escape();
        l.h.explore("one");
        l.h.key(KeyCode::Enter);
        l.h.meta_db("one", DbEvent::Connected);
        l.at("the tab");
        l.h.command("session.show");
        l.at("the session view");
    }
}

/// An address that was pasted into the field for an SSH server, or for the server.
#[test]
fn an_address_pasted_into_a_servers_field_is_on_no_screen() {
    for text in ["ssh://me:zzMARK@bastion", "jdbc:sqlserver://srv;user=sa;password=zzMARK", "Server=srv;Pwd=zzMARK"] {
        let mut cfg = config("postgres", "");
        cfg.tunnels[0].settings.host = text.into();
        for c in &mut cfg.connections {
            (c.dsn, c.host) = (None, text.into());
        }
        cfg.connections[1].ssh =
            Some(SshSettings { enabled: true, host: text.into(), user: "me".into(), ..SshSettings::default() });
        let h = Harness::with_config(&cfg, Lang::En);
        let mut l = Look { h, what: text.to_string() };
        l.at("the start");
        select(&mut l.h, |k| matches!(k, RowKind::Tunnel(_)));
        l.at("the tunnel");
        l.h.keys("t");
        l.at("the tunnel's test");
        l.escape();
        select(&mut l.h, |k| matches!(k, RowKind::Tunnel(_)));
        l.h.keys("e");
        assert!(l.h.form_open(), "{text}");
        l.at("the tunnel's form");
        l.escape();
        for name in ["one", "two", "via"] {
            l.h.explore(name);
            l.h.keys("e");
            assert!(l.h.form_open(), "{text}");
            for section in ["the form", "its tunnel", "its other settings"] {
                l.at(section);
                l.h.ctrl('n');
            }
            l.escape();
            l.h.explore(name);
            l.h.key(KeyCode::Enter);
            l.at("connecting");
            l.escape();
        }
    }
}

fn select(h: &mut Harness, which: impl Fn(&RowKind) -> bool) {
    h.app.focus = datarig_tui::app::Focus::Tree;
    h.app.tunnels_expanded = true;
    h.app.sessions_expanded = true;
    let rows = h.app.explorer_rows();
    let i = rows.iter().position(|r| which(&r.kind)).expect("the row");
    h.app.explorer.select(&rows, i);
}

/// While it is typed, and in what the form says is wrong with it.
#[test]
fn a_connection_string_typed_in_the_form_shows_no_password() {
    for (_, dsn, _) in STRINGS {
        let h = Harness::with_config(&config("postgres", "host=x"), Lang::En);
        let mut l = Look { h, what: dsn.to_string() };
        l.h.app.focus = datarig_tui::app::Focus::Tree;
        l.h.keys("n");
        assert!(l.h.form_open());
        while l.h.form().focus != datarig_tui::app::profiles::Field::Dsn {
            l.h.key(KeyCode::Tab);
        }
        l.h.ctrl('u');
        for (i, c) in dsn.char_indices() {
            l.h.key(KeyCode::Char(c));
            let screen = l.h.screen(160, 45);
            // Before its last at sign comes such a one reads as a server, or a database, and nothing else.
            if !(dsn.contains(":1/zz") || dsn.contains("@zz")) || !dsn[i + 1..].contains('@') {
                assert!(!screen.contains("zzM"), "{dsn}:\n{screen}");
            }
        }
        l.h.key(KeyCode::Tab);
        l.at("the form after it");
        l.escape();
        // Pasted in the explorer.
        l.h.app.focus = datarig_tui::app::Focus::Tree;
        l.h.event(ratatui::crossterm::event::Event::Paste(dsn.to_string()));
        l.at("a paste");
    }
}

// Addresses at random: no list of forms to forget one in.

const SECRET: &str = "QzXj7Vw9Kp3N";

/// Whether `text` has four characters in a row of [`SECRET`].
fn leaks(text: &str) -> bool {
    let (text, secret) = (text.to_lowercase(), SECRET.to_lowercase());
    (0..=secret.len() - 4).any(|i| text.contains(&secret[i..i + 4]))
}

/// The same addresses in each run, from a number that a failure names.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }

    /// The password: whole or with other characters in it, some of them encoded.
    fn password(&mut self) -> String {
        const BREAKS: [&str; 30] = [
            "@", ":", "/", "?", "#", "&", ";", "=", "%", "'", "\"", "\\", ",", "+", "{", "}", "[", "]", "|", "$", "!",
            " ", "%40", "%2F", "%3f", "%", "://", "=x&", ";a=", "\t",
        ];
        let mut out = self.one(&["", "", "x", "1", "12", "5432", "1/", "1?", "@"]).to_string();
        let mut rest = SECRET;
        for _ in 0..self.below(3) {
            let (piece, after) = rest.split_at(self.below(rest.len() + 1));
            out += piece;
            out += self.one(&BREAKS);
            rest = after;
        }
        out + rest
    }

    fn url(&mut self) -> String {
        const SCHEMES: [&str; 22] = [
            "postgres://",
            "postgresql://",
            "mysql://",
            "mariadb://",
            "sqlserver://",
            "mssql://",
            "POSTGRES://",
            "MySQL://",
            "postgre://",
            "postgres:/",
            "postgres:",
            "postgres//",
            " postgres://",
            "jdbc:postgresql://",
            "jdbc:mysql://",
            "jdbc:sqlserver://",
            "jdbc:postgres://",
            "http://",
            "://",
            "//",
            "odbc:",
            "psql postgres://",
        ];
        // Half of them are right but for the password: those lead furthest.
        let right = self.below(2) == 0;
        let scheme = if right { self.one(&SCHEMES[..6]) } else { self.one(&SCHEMES) };
        let server = if right {
            self.one(&["srv", "srv:1", "10.0.0.1:1"])
        } else {
            self.one(&["srv", "srv:1", "srv:x", "10.0.0.1:1", "[::1]:1", "[::1", "a,b", "a:1,b:2", "", "s%72v"])
        };
        let database = if right { "/shop" } else { self.one(&["", "/", "/shop", "/shop%zz", "/a/b"]) };
        let login = match self.below(4) {
            0 => String::new(),
            _ => format!("{}:{}@", self.one(&["me", "", "m%65", "me@corp"]), self.password()),
        };
        let mut out = format!("{scheme}{login}{server}{database}");
        let mut join = self.one(&["?", ";", "&", "?", "/?"]);
        for _ in 0..self.below(if right { 2 } else { 4 }) {
            out += join;
            out += &self.option(false);
            join = self.one(&["&", ";", "&", "?"]);
        }
        // One without a password says nothing.
        if login.is_empty() {
            out += join;
            out += &self.option(true);
        }
        out
    }

    /// `key=value`, with the password when `secret`.
    fn option(&mut self, secret: bool) -> String {
        const PASSWORDS: [&str; 7] = ["password", "Password", "PWD", "Pwd", "sslpassword", "pass", "passwd"];
        const OTHERS: [&str; 14] = [
            "user=me",
            "User Id=sa",
            "sslmode=require",
            "sslmode=nonsense",
            "sslrootcert=ca.pem",
            "sslcert=/none.pem",
            "application_name=x",
            "nosuch=1",
            "options=-c x=1",
            "port=1",
            "port=x",
            "connect_timeout=x",
            "encrypt=true",
            "alone",
        ];
        if !secret {
            return self.one(&OTHERS).to_string();
        }
        let is = self.one(&["=", "=", "=", " = ", "= "]);
        let (open, close) = [("", ""), ("", ""), ("'", "'"), ("'", ""), ("\"", "\""), ("{", "}")][self.below(6)];
        format!("{}{is}{open}{}{close}", self.one(&PASSWORDS), self.password())
    }

    fn pairs(&mut self) -> String {
        const SERVERS: [&str; 9] = [
            "host=srv",
            "hostaddr=10.0.0.1",
            "host=a,b",
            "Server=srv,1",
            "Data Source=srv",
            "Host=srv",
            "host='srv",
            "host=/tmp",
            "",
        ];
        let join = self.one(&[" ", " ", ";", "; ", "&", "\n", ","]);
        let mut all = vec![self.one(&SERVERS).to_string(), self.option(true)];
        for _ in 0..self.below(4) {
            let at = self.below(all.len() + 1);
            let more = self.option(false);
            all.insert(at, more);
        }
        all.join(join) + self.one(&["", "", ";", " ", "'"])
    }

    fn address(&mut self) -> String {
        if self.below(3) == 0 { self.pairs() } else { self.url() }
    }
}

/// A way to servers that leads nowhere, and says so in the words of a library: with the name.
#[derive(Default)]
struct Nowhere(std::sync::Mutex<Vec<String>>);

impl Dialer for Nowhere {
    fn dial(&self, host: &str, port: u16) -> BoxFuture<'static, Result<BoxedStream, DialError>> {
        self.0.lock().unwrap().push(host.to_string());
        let fault = Fault::new(FaultKind::HostNotFound, format!("no address for {host}:{port}"));
        Box::pin(std::future::ready(Err(DialError::Failed(fault))))
    }
}

fn rounds(few: usize) -> usize {
    std::env::var("DATARIG_ADDRESS_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(few)
}

const ENGINES: [&str; 4] = ["postgres", "mysql", "mariadb", "sqlserver"];

fn driver(name: &str) -> Arc<dyn Driver> {
    match name {
        "postgres" => Arc::new(datarig_driver_postgres::PgDriver),
        "sqlserver" => Arc::new(datarig_driver_mssql::MssqlDriver),
        _ => Arc::new(datarig_driver_mysql::MyDriver),
    }
}

/// What the real drivers say of `c`, and the names that they look up on the way.
async fn said(c: &ConnectionConfig, name: &str) -> (DbError, Vec<String>) {
    let nowhere = Arc::new(Nowhere::default());
    let through = Some(DialerRef(nowhere.clone() as Arc<dyn Dialer>));
    let error = match driver(name).ping(c, Duration::from_secs(5), through).await {
        Err(PingError::Failed(e)) => e,
        other => panic!("{name} {:?}: {other:?}", c.dsn),
    };
    let names = nowhere.0.lock().unwrap().clone();
    (error, names)
}

#[tokio::test]
async fn no_driver_says_or_looks_up_a_piece_of_a_password() {
    // How many were tried, had the password in them, and led to a server's name.
    let mut seen = (0, 0, 0);
    for i in 0..rounds(4000) {
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15 ^ (i as u64 + 1));
        let dsn = dice.address();
        for name in ENGINES {
            let c = ConnectionConfig { driver: name.into(), dsn: Some(dsn.clone()), ..ConnectionConfig::default() };
            // What lists and titles have of it, and the form.
            let mut open = dsn.as_str();
            let mut shown = vec![format!("{:?}", c.endpoint()), c.display_dsn()];
            for (from, to) in dsn::secrets(&dsn).into_iter().rev() {
                shown.push(open.get(to..).unwrap_or_default().to_string());
                open = &open[..from.min(open.len())];
            }
            shown.push(open.to_string());
            assert!(!shown.iter().any(|t| leaks(t)), "{i} {name} {dsn:?}: {shown:?}");
            let (error, names) = said(&c, name).await;
            assert!(!leaks(&format!("{error:?}")), "{i} {name} {dsn:?}: {error:?}");
            assert!(!leaks(&names.join(" ")), "{i} {name} {dsn:?} looks up {names:?}");
            seen = (seen.0 + 1, seen.1 + usize::from(leaks(&dsn)), seen.2 + usize::from(!names.is_empty()));
        }
    }
    assert!(seen.1 * 10 > seen.0 * 9 && seen.2 * 50 > seen.0, "they try too little: {seen:?}");
    println!("{seen:?}");
}

/// Every text of the app, with what the real driver says, and with what a library might: all of the address.
#[tokio::test]
async fn no_screen_and_no_line_of_the_log_has_a_piece_of_a_password() {
    for i in 0..rounds(40) {
        let mut dice = Dice(0xD1B5_4A32_D192_ED03 ^ (i as u64 + 1));
        let dsn = dice.address();
        let name = ENGINES[dice.below(ENGINES.len())];
        // As it is read from a file: an address may become fields there.
        let quoted: String = dsn.chars().map(|c| format!("\\U{:08X}", c as u32)).collect();
        let text = format!(
            "version = 2\n[[connections]]\nname = \"one\"\ndriver = \"{name}\"\npassword_source = \"prompt\"\ndsn = \"{quoted}\"\n"
        );
        let mut cfg = datarig_core::config::parse(&text).unwrap();
        cfg.connections[0].password = SECRET.into();
        let c = cfg.connections[0].clone();
        let (error, _) = said(&c, name).await;
        let library = DbError::Connection(Fault::other(format!("cannot connect with {dsn}")));
        let server = DbError::Server(ServerMessage::from(format!("login {SECRET} failed")));

        let state = std::env::temp_dir().join(format!("datarig-dice-{}-{i}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        let mut h = Harness::with_config(&cfg, Lang::En);
        h.app.set_paths(datarig_core::paths::Paths { data: None, state: Some(state.clone()) });
        let look = |h: &mut Harness, place: &str| {
            for (w, rows) in [(80, 24), (200, 50)] {
                let screen = h.screen(w, rows);
                assert!(!leaks(&screen), "{i} {name} {dsn:?} on {place}:\n{screen}");
            }
        };
        look(&mut h, "the start");
        h.command("conn.quick_connect");
        look(&mut h, "quick connect");
        h.key(KeyCode::Esc);
        // A table tab that has read nothing yet says in its body why the connection does not open.
        h.app.tab_mut().doc.table = Some(TableRef { schema: "shop".into(), name: "users".into() });
        h.app.tab_mut().kind = TabKind::Table;
        let errors = [error, library, server];
        for e in errors.clone() {
            h.explore("one");
            h.key(KeyCode::Enter);
            look(&mut h, "connecting");
            h.meta_db("one", DbEvent::ConnectFailed { error: e.clone(), auth: false });
            look(&mut h, "the failure");
            let screen = h.screen(200, 50);
            assert!(screen.contains("Not loaded: "), "{i} {name} {dsn:?}: the table tab's body\n{screen}");
            h.command("messages");
            look(&mut h, "the messages");
            h.key(KeyCode::Esc);
            h.explore("one");
            h.keys("e");
            look(&mut h, "the form");
            h.ctrl('t');
            // A form that is not complete starts no test.
            if h.app.conn_test.is_some() {
                h.ping(Err(PingError::Failed(e)));
            }
            look(&mut h, "the form's test");
            h.key(KeyCode::Esc);
            h.key(KeyCode::Esc);
        }
        // The server monitor opens a connection of its own, and has a screen of its own.
        h.explore("one");
        h.key(KeyCode::Enter);
        h.meta_db("one", DbEvent::Connected);
        h.driver.monitor.store(true, std::sync::atomic::Ordering::SeqCst);
        h.command("monitor");
        assert!(h.app.tab().kind == TabKind::Monitor, "{i} {name} {dsn:?}: no monitor");
        look(&mut h, "the monitor, opening");
        for e in errors {
            for ev in [DbEvent::ConnectFailed { error: e.clone(), auth: false }, DbEvent::Lost { error: e }] {
                h.monitor_db(ev);
                look(&mut h, "the monitor");
                h.command("monitor.read");
            }
        }
        h.app.focus = datarig_tui::app::Focus::Tree;
        h.event(ratatui::crossterm::event::Event::Paste(dsn.clone()));
        look(&mut h, "a paste");
        let log = std::fs::read_to_string(state.join("errors.log")).unwrap_or_default();
        assert!(!leaks(&log), "{i} {name} {dsn:?}: {log}");
        assert!(log.contains("left out"), "{i} {name} {dsn:?}: the library's words came to the log:\n{log}");
        let _ = std::fs::remove_dir_all(&state);
    }
}

/// The app as it starts with config file `text`, also one that it cannot read.
fn started(dir: &std::path::Path, text: &str) -> Harness {
    let path = dir.join("config.toml");
    std::fs::write(&path, text).unwrap();
    let (cfg, error) = datarig_core::config::load(Some(path));
    let mut app = datarig_tui::app::App::new(&cfg, error, Lang::En);
    app.tips.paused = true;
    app.whats_new_paused = true;
    let clock = FakeClock::new();
    let c = clock.clone();
    app.set_clock(Arc::new(move || c.now()));
    let store = Arc::new(datarig_core::secret::MemoryStore::new());
    app.set_secret_store(store.clone());
    app.set_paths(datarig_core::paths::Paths { data: None, state: Some(dir.join("state")) });
    let driver = FakeDriver::default();
    let mut h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock }.with_fake_driver();
    h.app.launch(datarig_tui::app::Startup::Normal);
    h
}

/// A password, or an address with one, in a line of the config file where it does not belong.
#[test]
fn a_value_in_the_wrong_line_of_the_config_is_on_no_screen_and_not_in_the_log() {
    let dir = std::env::temp_dir().join(format!("datarig-wrong-line-{}", std::process::id()));
    let addresses = [format!("ssh://me:{SECRET}@h"), format!("me:{SECRET}@h"), format!("Server=h;Pwd={SECRET}")];
    let words = ["password_source", "password_env", "password_command", "color", "id", "sslmode", "port"];
    let names = ["tunnel", "policy", "startup", "driver"];
    let hop = |line: &str| format!("[tunnels.hop]\nid = \"7f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02\"\n{line}\n");
    let mut lines: Vec<(String, String)> = Vec::new();
    for key in words {
        lines.push((format!("{key} = \"{SECRET}\""), String::new()));
    }
    lines.push((format!("password = \"\"\npassword_source = \"env\"\npassword_env = \"{SECRET}\""), String::new()));
    lines.push((format!("password_source = \"command\"\npassword_command = \"{SECRET}\""), String::new()));
    lines.push((format!("ssh = {{ enabled = true, host = \"h\", user = \"u\", auth = \"{SECRET}\" }}"), String::new()));
    lines.push((format!("ssh = {{ enabled = true, host = \"h\", user = \"me:{SECRET}\" }}"), String::new()));
    for key in names.iter().chain(&words) {
        lines.extend(addresses.iter().map(|a| (format!("{key} = \"{a}\""), String::new())));
    }
    let through = "tunnel = \"hop\"";
    for line in [
        "user = \"me:PW\"\nhost = \"h\"",
        "user = \"u\"\nhost = \"me:PW@h\"",
        "host = \"h\"\nuser = \"u\"\nauth = \"PW\"",
    ] {
        lines.push((through.into(), hop(&line.replace("PW", SECRET))));
    }
    for (line, tables) in lines {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let has = |key: &str| line.starts_with(key) || line.contains(&format!("\n{key} "));
        let mut text = "version = 2\n\n[[connections]]\nname = \"one\"\nhost = \"h\"\nuser = \"u\"\n".to_string();
        for (key, value) in [("id", "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01"), ("driver", "postgres")] {
            if !has(key) {
                text += &format!("{key} = \"{value}\"\n");
            }
        }
        text += &format!("{line}\n\n{tables}");
        let mut h = started(&dir, &text);
        let look = |h: &mut Harness, place: &str| {
            for (w, rows) in [(80, 24), (200, 50)] {
                let screen = h.screen(w, rows);
                assert!(!leaks(&screen), "{line} {tables} on {place}:\n{screen}");
            }
        };
        look(&mut h, "the start");
        h.key(KeyCode::Esc);
        h.key(KeyCode::Esc);
        h.app.tunnels_expanded = true;
        look(&mut h, "the explorer");
        if h.app.profiles.iter().any(|p| p.name == "one") {
            h.explore("one");
            h.key(KeyCode::Enter);
            look(&mut h, "connecting");
            h.key(KeyCode::Esc);
        }
        h.command("messages");
        look(&mut h, "the messages");
        let log = std::fs::read_to_string(dir.join("state").join("errors.log")).unwrap_or_default();
        assert!(!leaks(&log), "{line} {tables}: {log}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The answer of the command line does not repeat an address that was typed there.
#[test]
fn an_address_on_the_command_line_is_not_repeated() {
    let mut h = Harness::with_config(&config("postgres", "host=x"), Lang::En);
    for before in ["", "conn ", "monitor ", "scripts "] {
        for address in
            [format!("postgres://me:{SECRET}@h/d"), format!("me:{SECRET}@h"), format!("host=h;password={SECRET}")]
        {
            h.command(&format!("{before}{address}"));
            let said = h.cmdline().and_then(|c| c.error.as_ref()).map(|e| e.render(&h.app.i18n).to_string());
            assert!(!leaks(&said.unwrap_or_default()), "{before}{address}");
            while h.app.overlays.command_line_mut().is_some() {
                h.key(KeyCode::Esc);
            }
            h.command("messages");
            assert!(!leaks(&h.screen(200, 50)), "{before}{address}");
            h.key(KeyCode::Esc);
        }
    }
}

/// An address that 0.67.0 read right is still read so: it becomes fields, with an at sign in the password or
/// the user as well.
#[test]
fn an_address_with_a_raw_at_sign_still_connects() {
    for i in 0..rounds(3000) {
        let mut dice = Dice(0xA409_3822_299F_31D0 ^ (i as u64 + 1));
        let (scheme, engine) = [
            ("postgres", "postgres"),
            ("postgresql", "postgres"),
            ("mysql", "mysql"),
            ("mariadb", "mysql"),
            ("sqlserver", "sqlserver"),
            ("mssql", "sqlserver"),
        ][dice.below(6)];
        let user = dice.one(&["app", "app@corp", "me", "a.b", "app%40corp"]);
        let password: String = (0..1 + dice.below(12))
            .map(|_| dice.one(&["a", "Z", "7", "@", "!", "$", "*", "_", "%40", "%2F", "-", ":"]))
            .collect();
        let server = dice.one(&["srv", "127.0.0.1", "db_1.example", "[::1]"]);
        let text = format!("{scheme}://{user}:{password}@{server}:1234/shop");
        let toml = format!("version = 2\n[[connections]]\nname = \"one\"\ndriver = \"{engine}\"\ndsn = \"{text}\"\n");
        let c = datarig_core::config::parse(&toml).unwrap().connections.remove(0);
        let host = server.trim_matches(['[', ']']);
        assert_eq!(
            (c.dsn.as_deref(), c.host.as_str(), c.port, c.database.as_str()),
            (None, host, 1234, "shop"),
            "{text}"
        );
        assert!(!c.misread_address(), "{text}");
    }
}

/// What a database is called is between the user and the database's own server: such a connection opens, and
/// is saved from the form as it was. It is only not shown.
#[test]
fn a_database_with_an_odd_name_still_connects_and_is_saved() {
    for name in ["a;b", "pwd=zzMARK", "shop;Pwd=zzMARK"] {
        let mut cfg = config("sqlserver", "");
        for c in &mut cfg.connections {
            (c.dsn, c.host, c.user, c.database) = (None, "srv".into(), "sa".into(), name.into());
        }
        cfg.path = None;
        assert!(!cfg.connections[0].misread_address(), "{name}");
        let mut h = Harness::with_config(&cfg, Lang::En);
        h.explore("one");
        h.keys("e");
        assert!(h.form_open(), "{name}");
        assert_eq!(h.form().dsn_problem, None, "{name}");
        h.ctrl('s');
        assert!(!h.form_open(), "{name}: not saved\n{}", h.screen(120, 40));
        let saved = h.app.profiles.iter().find(|p| p.name == "one").unwrap();
        assert_eq!((saved.dsn.as_deref(), saved.host.as_str(), saved.database.as_str()), (None, "srv", name));
        // Written in a URL as it has to be, it comes to the same.
        h.explore("one");
        h.keys("e");
        let form = h.screen(120, 40);
        assert!(h.form_open() && !form.contains(MARK), "{form}");
        let encoded = name.replace(';', "%3B").replace('=', "%3D");
        let text = format!(
            "version = 2\n[[connections]]\nname = \"one\"\ndriver = \"sqlserver\"\ndsn = \"sqlserver://sa@srv/{encoded}\"\n"
        );
        let c = datarig_core::config::parse(&text).unwrap().connections.remove(0);
        assert!(!c.misread_address(), "{name}");
        assert_eq!((c.dsn, c.host.as_str(), c.database.as_str()), (None, "srv", name));
    }
}

/// Why a connection failed is told also when the server's words are not: its code, and the common reasons.
#[test]
fn a_reason_is_told_without_the_words_that_are_left_out() {
    let database = |code: Option<&str>, text: &str| {
        DbError::Server(ServerMessage { text: text.into(), code: code.map(Into::into), ..Default::default() })
    };
    for (error, says) in [
        (database(None, "ERROR 1049 (42000): Unknown database 'hunterX9'"), "no such database (ERROR 1049, 42000)"),
        (database(Some("3D000"), "FATAL: database \"hunterX9\" does not exist"), "no such database (SQLSTATE 3D000)"),
        (DbError::AccessDenied("Msg 18456, Level 14, State 1: hunterX9".into()), "refused the login (Msg 18456)"),
        (database(Some("XX000"), "FATAL: hunterX9"), "SQLSTATE XX000"),
        (database(None, "hunterX9"), "the reason is left out"),
        (database(None, "FATAL: nothing of it"), "nothing of it"),
    ] {
        let mut cfg = config("postgres", "");
        for c in &mut cfg.connections {
            (c.dsn, c.password) = (None, "hunterX9".into());
        }
        let mut h = Harness::with_config(&cfg, Lang::En);
        h.explore("one");
        h.key(KeyCode::Enter);
        h.meta_db("one", DbEvent::ConnectFailed { error, auth: false });
        let said = h.node_error("one").unwrap_or_default();
        assert!(said.contains(says) && !said.contains("hunterX9"), "{says}: {said}");
    }
}

/// A port that was pasted with the server: it is said where it belongs, on a small screen as well.
#[tokio::test]
async fn a_port_in_the_host_field_is_told_its_own_field() {
    for (name, host) in
        [("sqlserver", "srv,1433"), ("sqlserver", "srv:1433"), ("postgres", "srv:5432"), ("mysql", "srv:3306")]
    {
        for (lang, says) in [(Lang::En, "The port goes into the Port field"), (Lang::Ko, "포트는 포트 칸에 쓰세요")]
        {
            let mut cfg = config(name, "");
            (cfg.connections[0].dsn, cfg.connections[0].host) = (None, host.into());
            let (error, asked) = said(&cfg.connections[0], name).await;
            assert!(asked.is_empty(), "{host} looks up {asked:?}");
            let mut h = Harness::with_config(&cfg, lang);
            h.explore("one");
            h.key(KeyCode::Enter);
            h.meta_db("one", DbEvent::ConnectFailed { error, auth: false });
            let screen = h.screen(140, 40);
            assert!(screen.contains(says), "{host}:\n{screen}");
        }
    }
}

/// Who is not let in has a connection that may have worked before: it is said how to write the address, as it
/// opens and in the form, and nothing of the address.
#[tokio::test]
async fn a_refused_address_says_how_it_has_to_be_written() {
    for (name, dsn) in [
        ("mysql", "mysql://me:zzMARK@srv/shop@x"),
        ("sqlserver", "sqlserver://me:password=zzMARK@srv/shop"),
        ("postgres", "postgres://me:zzMARK@srv/a@x"),
    ] {
        for (lang, says) in [(Lang::En, "write @ as %40, / as %2F, ? as %3F"), (Lang::Ko, "@는 %40, /는 %2F, ?는 %3F")]
        {
            let cfg = config(name, dsn);
            let (error, asked) = said(&cfg.connections[0], name).await;
            assert!(asked.is_empty(), "{dsn} looks up {asked:?}");
            // Written as it is told, it leads to the server.
            let right = dsn.replace("shop@", "shop%40").replace("/a@", "/a%40").replace("password=", "password%3D");
            let (_, asked) = said(&config(name, &right).connections[0], name).await;
            assert_eq!(asked, ["srv"], "{right}");
            let mut h = Harness::with_config(&cfg, lang);
            h.explore("one");
            h.key(KeyCode::Enter);
            h.meta_db("one", DbEvent::ConnectFailed { error, auth: false });
            let why = h.node_error("one").unwrap_or_default();
            assert!(why.contains(says) && !why.contains(MARK), "{dsn}: {why}");
            h.command("messages");
            let screen = h.screen(260, 40);
            assert!(screen.contains("%2F"), "{dsn}: not in the messages\n{screen}");
            h.key(KeyCode::Esc);
            h.explore("one");
            h.keys("e");
            for (w, rows) in [(80, 24), (120, 40)] {
                let form = h.screen(w, rows);
                assert!(form.contains("%40") && form.contains("%3D") && !form.contains(MARK), "{dsn}, {w}:\n{form}");
            }
        }
    }
}
