//! A connection that something in the config file concerns which this version does not know
//! (`datarig_core::config::part`) stays closed: whatever way it is opened, nothing is read, run or sent
//! for it, a password command and an SSH tunnel included, and it is said why.

use crate::common;
use common::*;
use datarig_core::config::Config;
use datarig_core::config::part::{Careful, Effect, Unread};
use datarig_core::driver::{DbCommand, DbEvent};
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::ssh::{SshAuth, SshSettings};
use datarig_core::profile::tunnel::TunnelPreset;
use datarig_core::secret::{MemoryStore, SecretStore, SourceKind};
use datarig_i18n::Lang;
use datarig_tui::app::tunnel::{OpenTunnel, TunnelFailure, TunnelRequest, Tunnels};
use datarig_tui::app::{NodeState, Startup, TestState};
use futures::future::BoxFuture;
use ratatui::crossterm::event::KeyCode;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NAME: &str = "local-pg";

/// Headless attempts never reach it: they are recorded in the app.
struct Recorded;

impl Tunnels for Recorded {
    fn open(&self, _: TunnelRequest) -> BoxFuture<'static, Result<Arc<dyn OpenTunnel>, TunnelFailure>> {
        unreachable!("headless attempts are recorded, not made")
    }
}

/// A folder for the file that a password command would leave.
struct Ran(PathBuf);

impl Ran {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-closed-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Ran(dir)
    }
    fn mark(&self) -> PathBuf {
        self.0.join("ran")
    }
}

impl Drop for Ran {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn settings() -> SshSettings {
    SshSettings { enabled: true, host: "hop".into(), user: "u".into(), auth: SshAuth::Agent, ..SshSettings::default() }
}

/// `local-pg` with a password command, in environment `prod`, through tunnel preset `hop`.
fn config(ran: &Ran) -> Config {
    let mut cfg = sample_config(Some(NAME));
    let c = &mut cfg.connections[0];
    c.password_source = Some(SourceKind::Command);
    c.password_command = Some(format!("sh -c 'touch \"{}\"; echo pw'", ran.mark().display()));
    c.policy = Some("prod".into());
    c.tunnel = Some("hop".into());
    cfg.policies.insert("prod", Default::default());
    cfg.tunnels.push(TunnelPreset::new("hop", settings()));
    cfg
}

fn unread(key: &str, effect: Effect) -> Unread {
    Unread { key: key.into(), line: Some(7), value: false, said: None, connection: None, effect }
}

/// The app as it starts, with `effect` in the file.
fn launched(cfg: &Config, effect: Effect, startup: Startup) -> Harness {
    let (mut app, clock) = new_app_with_clock(cfg, Lang::En);
    let store = Arc::new(MemoryStore::new());
    app.set_secret_store(store.clone() as Arc<dyn SecretStore>);
    app.unread = vec![unread("later.key", effect)];
    let driver = FakeDriver::default();
    let h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock };
    let mut h = h.with_fake_driver();
    h.app.set_tunnels(Arc::new(Recorded));
    h.app.launch(startup);
    h
}

/// Nothing went out for the connection.
fn quiet(h: &Harness, ran: &Path, door: &str) {
    assert!(h.driver.sessions.lock().unwrap().is_empty(), "{door}: a session");
    let tunnels = h.app.tunnel_requests.len() + h.app.shared_tunnel_requests.len() + h.app.test_tunnel_requests.len();
    assert_eq!(tunnels, 0, "{door}: a tunnel");
    assert!(!ran.exists(), "{door}: the password command");
}

/// Why it is closed is on the screen.
fn said(h: &mut Harness, door: &str) {
    let screen = h.screen(200, 40);
    assert!(screen.contains("local-pg stays closed"), "{door}: {screen}");
}

type Door = (&'static str, fn(&mut Harness));

/// Every way to open a connection, or to try it.
const DOORS: [Door; 8] = [
    ("Enter in the explorer", |h| {
        h.explore(NAME);
        h.key(KeyCode::Enter);
    }),
    (":conn", |h| h.command("conn local-pg")),
    ("a console", |h| {
        h.explore(NAME);
        h.keys("o");
    }),
    ("a run in a console", |h| {
        h.explore(NAME);
        h.keys("o");
        h.app.conns.entry(h.app.profiles[0].id).error = None;
        h.type_text("i");
        h.type_text("select 1");
        h.key(KeyCode::Esc);
        h.ctrl('e');
    }),
    ("a reconnect", |h| {
        h.explore(NAME);
        h.keys("o");
        h.command("conn.reconnect_current");
    }),
    ("a test in the explorer", |h| {
        h.explore(NAME);
        h.command("conn.test");
    }),
    ("a test in the form", |h| {
        h.explore(NAME);
        // No form opens for a closed one, but one that is open can be made to be.
        let unread = std::mem::take(&mut h.app.unread);
        h.command("conn.edit");
        assert!(h.app.overlays.form().is_some());
        h.app.unread = unread;
        h.command("conn.test");
    }),
    ("a test of the tab's connection", |h| {
        h.explore(NAME);
        h.keys("o");
        h.command("conn.test_current");
    }),
];

#[test]
fn nothing_is_read_run_or_sent_for_a_closed_connection() {
    for (door, open) in DOORS {
        let ran = Ran::new("doors");
        let cfg = config(&ran);
        let mut h = launched(&cfg, Effect::Connection(cfg.connections[0].id), Startup::Normal);
        open(&mut h);
        h.settle();
        quiet(&h, &ran.mark(), door);
        if !door.contains("form") {
            said(&mut h, door);
        }
        assert_ne!(h.app.conns.state(cfg.connections[0].id), NodeState::Connected, "{door}");
        if door.contains("test") {
            let state = h.app.conn_test.as_ref().map(|t| t.state.clone());
            assert!(matches!(&state, Some(TestState::Failed(t)) if t.contains("stays closed")), "{door}: {state:?}");
        }
    }
}

/// Named at the start, it is said why, and no other connection opens in its place.
#[test]
fn a_closed_connection_named_at_the_start_opens_no_other() {
    let ran = Ran::new("start");
    let cfg = config(&ran);
    let mut h = launched(&cfg, Effect::All, Startup::Profile(NAME.into()));
    h.settle();
    quiet(&h, &ran.mark(), "the start");
    said(&mut h, "the start");
    assert!(cfg.connections.iter().all(|c| h.app.conns.state(c.id) != NodeState::Connected));
}

/// What concerns it by its environment, its tunnel and the default rules closes it as well; what
/// concerns others, or only what is shown, does not.
#[test]
fn only_what_concerns_a_connection_closes_it() {
    let other = ConnectionConfig::default().id;
    for (effect, closes) in [
        (Effect::Environment("prod".into()), true),
        (Effect::Tunnel("hop".into()), true),
        (Effect::All, true),
        (Effect::Environment("dev".into()), false),
        (Effect::Tunnel("other".into()), false),
        (Effect::Connection(other), false),
        (Effect::Default, false),
        (Effect::Careful(Careful::Secrets), false),
    ] {
        let ran = Ran::new("concerns");
        let mut h = launched(&config(&ran), effect.clone(), Startup::Normal);
        h.explore(NAME);
        h.key(KeyCode::Enter);
        h.settle();
        let why = h.node_error(NAME);
        assert_eq!(!ran.mark().exists(), closes, "{effect:?}: {why:?}");
        assert_eq!(h.app.shared_tunnel_requests.is_empty(), closes, "{effect:?}");
    }
}

/// Closed while it is connected (its file is read again one day): no further session opens.
#[test]
fn a_connected_one_opens_no_further_session() {
    let mut h = Harness::connected(Lang::En);
    let before = h.driver.sessions.lock().unwrap().len();
    h.app.unread = vec![unread("later.key", Effect::All)];
    h.ctrl('e');
    h.settle();
    assert_eq!(h.driver.sessions.lock().unwrap().len(), before);
    assert!(h.screen(200, 40).contains("stays closed"), "{}", h.screen(200, 40));
}

/// The active tab's results pane as one text: its lines joined at the words, neither the explorer
/// nor the status bar.
fn body(h: &mut Harness, w: u16, height: u16) -> String {
    let screen = h.screen(w, height);
    let lines = screen.lines().take(usize::from(height) - 2).skip(3);
    let lines = lines.filter_map(|l| Some(l.get(l.find("││")? + 6..)?.trim_end_matches('│').trim()));
    lines.filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// A table tab of a connection that is open but may open no more sessions says why in its body, in
/// whole words, and names no key that would not load it. It goes on saying it, and once the reason
/// is gone the key it names loads the table. A tab that has its rows keeps them, and the DDL and the
/// relations, which the open session reads, still come.
#[test]
fn a_new_table_tab_of_an_open_connection_says_why_it_cannot_load() {
    use datarig_i18n::Msg;
    use datarig_tui::app::{Focus, Results};
    let doors: [Door; 2] = [
        ("the explorer", |h| {
            h.goto("users");
            h.key(KeyCode::Enter);
        }),
        ("g d", |h| {
            h.app.tabs.activate(0);
            h.app.focus = Focus::Results;
            h.keys("gd");
        }),
    ];
    for lang in [Lang::En, Lang::Ko] {
        for (door, open) in doors {
            let mut h = crate::flows_follow_key::orders(Some("7"), 1);
            h.app.i18n.set_lang(lang);
            h.app.focus = Focus::Tree;
            h.keys("jjjjl"); // profile -> its database -> analytics -> public -> shop, opened
            let tables = vec!["order_items".into(), "orders".into(), "users".into()];
            let objects = datarig_core::driver::SchemaObjects { tables, ..Default::default() };
            h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
            // One with its rows.
            h.goto("orders");
            h.key(KeyCode::Enter);
            let (cols, rows) = edge_rows();
            let id = h.app.tab().exec.query_id;
            h.tab_db(1, DbEvent::Page { id, columns: Some(cols), rows, more: false, elapsed: Default::default() });
            h.sent();
            let before = h.driver.sessions.lock().unwrap().len();
            h.app.unread = vec![unread("later.key", Effect::All)];
            open(&mut h);
            h.settle();
            assert_eq!(
                (h.app.tabs.len(), crate::flows_follow_key::table_label(&h)),
                (3, "shop.users".into()),
                "{door}"
            );
            assert_eq!(h.driver.sessions.lock().unwrap().len(), before, "{door}: a session");
            let closed = Msg::ConfigClosed { name: NAME.into(), key: "later.key".into(), line: "7".into() };
            let error = h.app.i18n.msg(&closed).to_string();
            let why = h.app.i18n.msg(&Msg::TableRefused { error, run: "Ctrl+E".into() }).to_string();
            h.app.status = None;
            for (w, height) in [(80, 24), (120, 40)] {
                let said = body(&mut h, w, height);
                assert!(said.contains(&why), "{door}, {w}: {said}");
            }
            h.app.focus = Focus::Results;
            h.ctrl('e');
            h.settle();
            let said = body(&mut h, 80, 24);
            assert!(said.contains(&why), "{door}, asked again: {said}");
            h.app.unread.clear();
            h.ctrl('e');
            h.settle();
            assert_eq!(h.driver.sessions.lock().unwrap().len(), before + 1, "{door}: the key it names loads it");
            // The one with its rows.
            h.app.unread = vec![unread("later.key", Effect::All)];
            let orders = |t: &datarig_tui::app::Tab| t.doc.table.as_ref().is_some_and(|t| t.name == "orders");
            let loaded = h.app.tabs.iter().position(orders).unwrap();
            h.app.tabs.activate(loaded);
            assert!(!body(&mut h, 120, 40).contains(&why), "{door}: rows");
            assert!(matches!(h.app.tab().results, Results::Rows(_)), "{door}");
            h.app.focus = Focus::Tree;
            h.keys("D"); // of the table that the explorer is on
            assert!(h.sent().iter().any(|c| matches!(c, DbCommand::LoadDdl { .. })), "{door}: the DDL is asked for");
            h.command("relations shop.users");
            assert!(!body(&mut h, 120, 40).contains(&why), "{door}: the relations");
        }
    }
}

/// A tunnel preset with something unknown is not tried either; another one is.
#[test]
fn a_test_of_a_closed_tunnel_opens_none() {
    for (effect, closed) in [(Effect::Tunnel("hop".into()), true), (Effect::Tunnel("other".into()), false)] {
        let ran = Ran::new("tunnel");
        let mut h = launched(&config(&ran), effect, Startup::Normal);
        // By its row: the connection's names the tunnel as well.
        h.app.focus = datarig_tui::app::Focus::Tree;
        h.app.tunnels_expanded = true;
        let rows = h.app.explorer_rows();
        let i = rows.iter().position(|r| matches!(r.kind, datarig_tui::app::explorer::RowKind::Tunnel(_))).unwrap();
        h.app.explorer.select(&rows, i);
        h.command("conn.test");
        h.settle();
        assert_eq!(h.app.test_tunnel_requests.is_empty(), closed);
        let state = h.app.conn_test.as_ref().map(|t| t.state.clone());
        let says = matches!(&state, Some(TestState::Failed(t)) if t.contains("hop stays closed"));
        assert_eq!(says, closed, "{state:?}");
    }
}

/// The places in the app that reach a server or run a password command. Each of them asks
/// `closed_notice` first, itself or in all that lead there; a new one has to as well, and to be tried
/// above.
#[test]
fn the_ways_to_a_server_are_known() {
    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            match p.is_dir() {
                true => files(&p, out),
                false if p.extension().is_some_and(|x| x == "rs") => out.push(p),
                false => {}
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    files(&src, &mut all);
    let mut found = Vec::new();
    for path in all {
        let name = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("tests.rs") || name.contains("/tests/") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for way in ["driver.connect(", ".ping(", "tunnels.open(", "command::run(", "cmd::run("] {
            let n = text
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .map(|l| l.matches(way).count())
                .sum::<usize>();
            if n > 0 {
                found.push(format!("{name} {way} {n}"));
            }
        }
    }
    found.sort();
    assert_eq!(
        found,
        [
            "app/connection.rs .ping( 2",
            "app/connection.rs command::run( 4",
            "app/connection.rs driver.connect( 1",
            "app/presets.rs tunnels.open( 1",
            "app/tunnel.rs .ping( 1",
            "app/tunnel.rs cmd::run( 1",
            "app/tunnel.rs tunnels.open( 2",
            "app/tunnel/shared.rs tunnels.open( 1",
        ]
    );
}
