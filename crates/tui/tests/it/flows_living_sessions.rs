//! The explorer's session of a connection is gone, and others are still there: with a transaction open, a statement
//! that runs, an export. However the connection is connected again, and however that ends: nothing but the user's own
//! disconnect closes them (#1368).

use crate::common::*;
use crate::flows_export_tables as tables;
use datarig_core::config::Config;
use datarig_core::driver::{DbError, DbEvent, ServerMessage};
use datarig_core::fault::Fault;
use datarig_i18n::Lang;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::tabs::SessionState;
use datarig_tui::app::{Focus, NodeState};
use ratatui::crossterm::event::KeyCode;
use std::path::{Path, PathBuf};

const NAME: &str = "local-pg";

fn gone() -> DbError {
    DbError::Connection(Fault::other("the server closed the connection"))
}

/// How the attempt goes that connects it again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Attempt {
    Connects,
    Fails,
    /// The server refuses the login, and the user types another password, which it refuses too.
    Refused,
    /// The user stops waiting.
    Cancelled,
    /// The password command fails: nothing is sent.
    NoPassword,
    /// Another program changed the server in the config file: it is not opened.
    FileChanged,
}

/// The connection as it is in a config file of `dir`.
fn from_file(dir: &Path, how: Attempt) -> Config {
    let path = dir.join("config.toml");
    let source = match how {
        Attempt::NoPassword => "password_source = \"command\"\npassword_command = \"/usr/bin/false\"\n",
        _ => "",
    };
    let text = format!(
        "version = 2\n\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01\"\nname = \"{NAME}\"\n\
         driver = \"postgres\"\nhost = \"db\"\nuser = \"u\"\ndatabase = \"datarig\"\n{source}"
    );
    std::fs::write(&path, text).unwrap();
    let (cfg, e) = datarig_core::config::load(Some(path));
    assert!(e.is_none(), "{e:?}");
    cfg
}

/// A console with its transaction open (the server's session 1) and one whose statement runs (2), a third one whose
/// session is lost (3), and the explorer's session (0) lost.
fn left(dir: &Path, how: Attempt) -> Harness {
    let mut h = Harness::connected_with(&from_file(dir, how), Lang::En);
    h.driver.monitor.store(true, std::sync::atomic::Ordering::SeqCst);
    for i in 0..3 {
        if i > 0 {
            h.command("tab.new_console");
        }
        h.app.run(vec![format!("SELECT {i}")]);
        h.tab_db(i, DbEvent::Connected);
    }
    let id = h.app.tabs.iter().next().unwrap().exec.query_id;
    h.tab_db(0, DbEvent::Failed { id, error: "no".into(), cancelled: false });
    h.tab_db(0, DbEvent::TxOpen(true));
    h.meta_db(NAME, DbEvent::Databases(Ok(vec!["datarig".into(), "postgres".into()])));
    h.tab_db(2, DbEvent::Lost { error: gone() });
    h.meta_db(NAME, DbEvent::Lost { error: gone() });
    assert_eq!(h.roles().len(), 4);
    h
}

type Way = (&'static str, fn(&mut Harness));

fn in_the_lost_tab(h: &mut Harness, command: &str) {
    h.app.tabs.activate(2);
    h.app.focus = Focus::Editor;
    h.command(command);
}

/// The ways to connect it again.
const WAYS: [Way; 14] = [
    ("Enter in the explorer", |h| h.key(KeyCode::Enter)),
    ("expand in the explorer", |h| h.keys("l")),
    ("o in the explorer", |h| h.keys("o")),
    ("refresh in the explorer", |h| h.command("explorer.refresh")),
    (":conn", |h| h.command(&format!("conn {NAME}"))),
    (":ddl", |h| in_the_lost_tab(h, "ddl shop.users")),
    (":relations", |h| in_the_lost_tab(h, "relations shop.users")),
    (":use", |h| in_the_lost_tab(h, "use postgres")),
    ("a monitor", |h| h.command("monitor")),
    ("a new console", |h| h.command("tab.new_console")),
    ("quick connect, expanded", |h| {
        h.command("conn.quick_connect");
        h.key(KeyCode::Right);
    }),
    ("quick connect", |h| {
        h.command("conn.quick_connect");
        h.key(KeyCode::Enter);
    }),
    ("a test", |h| h.command("conn.test")),
    ("a run in another tab", |h| {
        h.app.tabs.activate(2);
        h.app.focus = Focus::Editor;
        h.app.run(vec!["SELECT 3".to_string()]);
    }),
];

/// Every session that was asked for and has not answered yet says `ev`.
fn answer(h: &mut Harness, ev: impl Fn() -> DbEvent) {
    let id = h.app.profiles[0].id;
    if h.app.conns.get(id).is_some_and(|c| c.meta.is_some()) && !h.app.conns.is_connected(id) {
        h.meta_db(NAME, ev());
    }
    for i in 0..h.app.tabs.len() {
        if h.app.tabs.iter().nth(i).is_some_and(|t| t.exec.session.is_some() && t.exec.state == SessionState::Opening) {
            h.tab_db(i, ev());
        }
    }
}

fn refused() -> DbEvent {
    let error = DbError::Server(ServerMessage::from("password authentication failed".to_string()));
    DbEvent::ConnectFailed { error, auth: true }
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-living-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn no_way_to_connect_again_closes_a_session_that_is_there() {
    use Attempt::{Cancelled, Connects, Fails, FileChanged, NoPassword, Refused};
    let mut wrong = Vec::new();
    let mut comes_back = Vec::new();
    for how in [Connects, Fails, Refused, Cancelled, NoPassword, FileChanged] {
        for (n, (way, go)) in WAYS.into_iter().enumerate() {
            let dir = scratch(&format!("{how:?}{n}"));
            let mut h = left(&dir, how);
            if how == FileChanged {
                let path = dir.join("config.toml");
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(text.contains("host = \"db\""), "{text}");
                std::fs::write(&path, text.replace("host = \"db\"", "host = \"other\"")).unwrap();
            }
            // Twice: what the first try leaves behind does not close them either.
            for turn in 0..2 {
                h.explore(NAME);
                go(&mut h);
                match how {
                    Connects => answer(&mut h, || DbEvent::Connected),
                    Fails => answer(&mut h, || DbEvent::ConnectFailed { error: gone(), auth: false }),
                    Cancelled => {
                        h.explore(NAME);
                        h.key(KeyCode::Esc);
                    }
                    Refused => {
                        answer(&mut h, refused);
                        if h.overlay_kind() == Some(OverlayKind::Password) {
                            h.seen();
                            h.type_text("typed");
                            h.key(KeyCode::Enter);
                            answer(&mut h, refused);
                        }
                    }
                    NoPassword | FileChanged => {}
                }
                for _ in 0..9 {
                    if h.overlay_kind().is_some() {
                        h.seen();
                        h.key(KeyCode::Esc);
                    }
                }
                assert_eq!(h.overlay_kind(), None, "{way}: {}", h.screen(120, 40));
                let (tx, runs) = (h.app.tabs.iter().next().unwrap(), h.app.tabs.iter().nth(1).unwrap());
                let stays = tx.exec.session.is_some()
                    && tx.exec.tx_open
                    && runs.exec.session.is_some()
                    && runs.exec.running.is_some();
                if !stays || h.session_closed(1) || h.session_closed(2) {
                    wrong.push(format!("{way}, {how:?}, turn {turn}"));
                    break;
                }
            }
            if how == Connects && !h.app.conns.is_connected(h.app.profiles[0].id) {
                comes_back.push(way);
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    assert!(wrong.is_empty(), "{} close it:\n{}", wrong.len(), wrong.join("\n"));
    // These go to a tab, or ask the server by themselves.
    assert_eq!(comes_back, ["refresh in the explorer", ":conn", "a new console", "quick connect", "a test"]);
}

/// The explorer comes back beside the tabs, by a password that is typed for it as well.
#[test]
fn the_explorer_comes_back_beside_the_tab() {
    let dir = scratch("back");
    let mut h = left(&dir, Attempt::Refused);
    h.explore(NAME);
    h.key(KeyCode::Enter);
    h.meta_db(NAME, refused());
    h.seen();
    h.type_text("typed");
    h.key(KeyCode::Enter);
    assert_eq!(h.driver.passwords.lock().unwrap().last().map(String::as_str), Some("typed"));
    h.meta_db(NAME, DbEvent::Connected);
    assert_eq!(h.app.conns.state(h.app.profiles[0].id), NodeState::Connected);
    assert!(!h.session_closed(1) && h.app.tabs.iter().next().unwrap().exec.tx_open);
    // The user's own disconnect closes it, and asks first.
    h.explore(NAME);
    h.command("conn.disconnect");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "{}", h.screen(120, 40));
    assert!(!h.session_closed(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An export of tables that runs works on a session too, however the reconnect ends.
#[test]
fn an_export_that_runs_goes_on() {
    let dir = tables::scratch("living");
    let mut h = Harness::connected(Lang::En);
    let request = tables::request(&h, &dir, &["users"]);
    assert!(h.app.start_tables_export(request).is_ok());
    h.meta_db(NAME, DbEvent::Lost { error: gone() });
    h.explore(NAME);
    h.key(KeyCode::Enter);
    h.meta_db(NAME, DbEvent::ConnectFailed { error: gone(), auth: false });
    assert!(!h.session_closed(1));
    h.key(KeyCode::Enter);
    h.meta_db(NAME, DbEvent::Connected);
    assert!(!h.session_closed(1) && h.app.conns.is_connected(h.app.profiles[0].id));
}
