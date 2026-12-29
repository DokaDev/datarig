//! A connection string with a password in it: no screen and no line of `errors.log` ever has a piece of
//! that, however it is written, for each engine. What is known for certain, the server and the database,
//! is shown.

use crate::common;
use common::*;
use datarig_core::config::Config;
use datarig_core::driver::DbEvent;
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::session::{Dbms, SessionPreset};
use datarig_core::profile::ssh::SshSettings;
use datarig_core::profile::tunnel::TunnelPreset;
use datarig_i18n::Lang;
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::overlay::OverlayKind;
use ratatui::crossterm::event::KeyCode;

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
